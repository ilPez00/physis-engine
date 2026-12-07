//! Thin binary: parse args, print the snapshot or run one language line, or
//! open the eframe window. The shell and the language pipeline live in the
//! library so both are testable without a display.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use physis_overlay::{panel_text, run_language, snapshot, LanguageOutcome, OverlayShell};
#[derive(Parser)]
#[command(
    name = "physis-overlay",
    version,
    about = "The modal hotkey overlay over the world (plan docs/plans/2026-11-06-physis-overlay-build-plan.md)."
)]
struct Cli {
    /// World root to open (a bare checkout is fine for the snapshot).
    #[arg(long, default_value = ".")]
    path: PathBuf,

    /// Print the deterministic store-free snapshot and exit.
    #[arg(long)]
    snapshot: bool,

    /// Run one typed line through `physis jarvis --json` and exit with its
    /// status (text mode; no window). The CLI is the parser.
    #[arg(long)]
    exec: Option<String>,

    /// Forward the CLI's `--apply` for `--exec` (the window always shows the
    /// dry run first; scripts and the gate need the applied form too).
    #[arg(long)]
    apply: bool,

    /// Print the semantic canvas after the snapshot: concept kinds, then
    /// files, then symbols, all read from the fold (no invented nodes).
    #[arg(long)]
    canvas: bool,

    /// Canvas detail-row cap; anything beyond is labelled as truncated.
    #[arg(long, default_value_t = 200)]
    canvas_cap: usize,

    /// Print the memory pane for this query (remembered outcomes with the
    /// embedder that actually ranked and stale citations from `--verify`).
    #[arg(long)]
    memory: Option<String>,

    /// Recall row cap for `--memory`.
    #[arg(long, default_value_t = 5)]
    memory_limit: usize,

    /// Print the claims pane for this claims file: verified | refuted |
    /// no_evidence verdicts and the gate's own exit code.
    #[arg(long)]
    claims: Option<PathBuf>,

    /// With `--exec --apply`: observe the changed tree and print the canvas
    /// delta the first time (the CLI's own observe summary is the receipt).
    #[arg(long)]
    observe: bool,

    /// Run the federate pane: query TARGET across the `--root` directories
    /// (repeatable, at least two). Prints per-root tags and the cross-root row
    /// count — the CLI's own federated answer, not a re-derivation.
    #[arg(long)]
    federate: Option<String>,

    /// A root for `--federate` (repeatable; the world root is passed automatically).
    #[arg(long)]
    root: Vec<PathBuf>,

    /// Federated store for `--federate` (default: a cache dir under the system
    /// temp dir; pass one to keep the warm world).
    #[arg(long)]
    federate_store: Option<PathBuf>,

    /// File cap per root for `--federate`.
    #[arg(long, default_value_t = 4000)]
    federate_max_files: usize,

    /// The `physis` binary to delegate commands to. Default: a sibling of this
    /// executable when present, else `physis` on PATH.
    #[arg(long)]
    physis: Option<PathBuf>,
}

fn resolve_physis(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(bin) = explicit {
        return bin;
    }
    if let Ok(me) = std::env::current_exe() {
        let sibling = me.parent().map(|d| d.join("physis"));
        if let Some(sibling) = sibling {
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("physis")
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let bin = resolve_physis(cli.physis.clone());
    if let Some(line) = cli.exec.as_deref() {
        // The snapshot header states the world; the EXEC block is the receipt.
        print!("{}", snapshot(&cli.path));
        print!("\nEXEC {line}\n");
        // A --observe run must capture the pre-apply canvas BEFORE the plan
        // touches the tree, or the "delta" would be zero by construction.
        let before = if cli.observe {
            physis_overlay::canvas(&cli.path, cli.canvas_cap).ok()
        } else {
            None
        };
        let outcome = physis_overlay::run_language_apply(&bin, &cli.path, line, cli.apply);
        print!("{}", outcome.render());
        if let (true, Some(before)) = (cli.observe, before) {
            if outcome.route == "sort-apply" {
                match physis_overlay::observe_after_apply(&bin, &cli.path, &before, cli.canvas_cap)
                {
                    Ok(re) => print!("{}", re.render()),
                    Err(e) => {
                        eprintln!("observe: {e}");
                        std::process::exit(2);
                    }
                }
            }
        }
        std::process::exit(outcome.exit);
    }
    if cli.snapshot {
        print!("{}", snapshot(&cli.path));
        if cli.canvas {
            match physis_overlay::canvas(&cli.path, cli.canvas_cap) {
                Ok(canvas) => print!("{}", canvas.render()),
                Err(e) => {
                    eprintln!("canvas: {e}");
                    std::process::exit(2);
                }
            }
        }
        if let Some(query) = cli.memory.as_deref() {
            match physis_overlay::memory_pane(&bin, &cli.path, query, cli.memory_limit) {
                Ok(pane) => print!("{}", pane.render()),
                Err(e) => {
                    eprintln!("memory: {e}");
                    std::process::exit(2);
                }
            }
        }
        if let Some(file) = cli.claims.as_deref() {
            match physis_overlay::claims_pane(&bin, &cli.path, file) {
                Ok(pane) => {
                    print!("{}", pane.render());
                    if pane.exit != 0 {
                        std::process::exit(pane.exit);
                    }
                }
                Err(e) => {
                    eprintln!("claims: {e}");
                    std::process::exit(3);
                }
            }
        }
        if let Some(target) = cli.federate.as_deref() {
            let store = cli
                .federate_store
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("physis-federate-overlay"));
            let mut roots = vec![cli.path.clone()];
            roots.extend(cli.root.iter().cloned());
            match physis_overlay::federate_pane(
                &bin,
                &store,
                target,
                &roots,
                cli.federate_max_files,
            ) {
                Ok(pane) => print!("{}", pane.render()),
                Err(e) => {
                    eprintln!("federate: {e}");
                    std::process::exit(2);
                }
            }
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([760.0, 480.0])
            .with_min_inner_size([420.0, 240.0])
            .with_title("physis-overlay")
            .with_transparent(true)
            .with_decorations(false)
            .with_always_on_top()
            // A normal above-state window that asks the window manager not to
            // activate it: focus routing stays with the window manager.
            .with_active(false),
        ..Default::default()
    };
    eframe::run_native(
        "physis-overlay",
        options,
        Box::new(move |_cc| {
            let canvas =
                physis_overlay::canvas(&cli.path, cli.canvas_cap).map_err(|e| e.to_string());
            Ok(Box::new(OverlayApp {
                shell: OverlayShell::default(),
                root: cli.path.clone(),
                physis: bin,
                input: String::new(),
                last: None,
                armed: None,
                canvas,
                canvas_cap: cli.canvas_cap,
                pane: Pane::Canvas,
                memory_query: String::new(),
                memory: None,
                claims_path: String::new(),
                claims: None,
                fed_target: String::new(),
                fed_root2: String::new(),
                federate: None,
                observed: None,
            }))
        }),
    )?;
    Ok(())
}

/// The window: overlay shell + the P2 language box + the P3 canvas panel. The
/// canvas is the fold's own rows; a load failure is printed, never hidden.
struct OverlayApp {
    shell: OverlayShell,
    root: PathBuf,
    physis: PathBuf,
    input: String,
    last: Option<LanguageOutcome>,
    /// A previewed dry run waiting for APPLY (Enter on empty input or the
    /// button). Nothing runs with `--apply` that was not shown first.
    armed: Option<String>,
    canvas: std::result::Result<physis_overlay::Canvas, String>,
    canvas_cap: usize,
    pane: Pane,
    memory_query: String,
    memory: Option<std::result::Result<physis_overlay::MemoryPane, String>>,
    claims_path: String,
    claims: Option<std::result::Result<physis_overlay::ClaimsPane, String>>,
    fed_target: String,
    fed_root2: String,
    federate: Option<std::result::Result<physis_overlay::FederatePane, String>>,
    /// The last post-apply observe receipt and canvas delta.
    observed: Option<String>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Pane {
    Canvas,
    Memory,
    Claims,
    Federate,
}

impl eframe::App for OverlayApp {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shell.poll();
        if self.shell.is_visible() {
            ui.heading("physis overlay");
            ui.strong("Super+Space toggles · Esc dismisses");
            if let Some(err) = self.shell.registration_error() {
                ui.colored_label(
                    eframe::egui::Color32::YELLOW,
                    format!("hotkey not registered: {err} (opening summoned instead)"),
                );
            }
            ui.separator();
            let edit = eframe::egui::TextEdit::singleline(&mut self.input)
                .hint_text("assert device | is_a | equipment · verify … · organize Inbox");
            let resp = ui.add(edit);
            // Enter in a singleline TextEdit surrenders focus; pair it with the
            // key event so a click-away never submits.
            let submitted =
                resp.lost_focus() && ctx.input(|i| i.key_pressed(eframe::egui::Key::Enter));
            ui.label(format!("root: {}", self.root.display()));
            if submitted && !self.input.trim().is_empty() {
                let line = self.input.trim().to_string();
                let outcome = run_language(&self.physis, &self.root, &line);
                // Only a dry run the CLI itself produced can arm APPLY.
                self.armed = (outcome.route == "sort-preview").then(|| line.clone());
                self.last = Some(outcome);
            }
            let enter_applies = ctx.input(|i| i.key_pressed(eframe::egui::Key::Enter))
                && self.input.trim().is_empty()
                && self.armed.is_some();
            let button_applies = self.armed.is_some()
                && ui
                    .button("APPLY — run the previewed plan (dry run shown below)")
                    .clicked();
            if enter_applies || button_applies {
                if let Some(line) = self.armed.take() {
                    // P6: the pre-apply canvas must be captured before the plan
                    // touches the tree, then observe reloads the world and the
                    // delta is shown once.
                    let before = self.canvas.as_ref().ok().cloned();
                    let applied =
                        physis_overlay::run_language_apply(&self.physis, &self.root, &line, true);
                    if applied.route == "sort-apply" {
                        if let Some(before) = before {
                            match physis_overlay::observe_after_apply(
                                &self.physis,
                                &self.root,
                                &before,
                                self.canvas_cap,
                            ) {
                                Ok(re) => {
                                    self.observed = Some(re.render());
                                    self.canvas = Ok(re.canvas);
                                }
                                Err(e) => self.observed = Some(format!("observe failed: {e}")),
                            }
                        }
                    }
                    self.last = Some(applied);
                }
            }
            if let Some(outcome) = &self.last {
                ui.separator();
                for line in outcome.render().lines() {
                    ui.monospace(line);
                }
                if let Some(delta) = &self.observed {
                    ui.separator();
                    for line in delta.lines() {
                        ui.monospace(line);
                    }
                }
            } else {
                ui.separator();
                for line in panel_text() {
                    ui.label(line);
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.pane, Pane::Canvas, "canvas");
                ui.selectable_value(&mut self.pane, Pane::Memory, "memory");
                ui.selectable_value(&mut self.pane, Pane::Claims, "claims");
                ui.selectable_value(&mut self.pane, Pane::Federate, "federate");
            });
            ui.separator();
            match self.pane {
                Pane::Canvas => {
                    eframe::egui::ScrollArea::vertical().max_height(220.0).show(
                        ui,
                        |ui| match &self.canvas {
                            Ok(canvas) => {
                                ui.strong(format!(
                                    "semantic canvas · revision {} · {} objects",
                                    canvas.revision, canvas.total
                                ));
                                for (kind, n) in &canvas.kinds {
                                    ui.monospace(format!("KIND {kind} {n}"));
                                }
                                for row in &canvas.rows {
                                    ui.monospace(format!("{} {}", row.kind.to_uppercase(), row.id));
                                }
                                if canvas.truncated {
                                    ui.monospace(format!(
                                        "truncated=true ({} beyond budget)",
                                        canvas.beyond
                                    ));
                                }
                            }
                            Err(e) => {
                                ui.colored_label(
                                    eframe::egui::Color32::YELLOW,
                                    format!("canvas unavailable: {e}"),
                                );
                            }
                        },
                    );
                }
                Pane::Memory => {
                    let resp = ui.add(
                        eframe::egui::TextEdit::singleline(&mut self.memory_query)
                            .hint_text("recall query (runs `physis memory --verify`)"),
                    );
                    if resp.lost_focus() && ctx.input(|i| i.key_pressed(eframe::egui::Key::Enter)) {
                        let query = self.memory_query.trim().to_string();
                        self.memory = Some(
                            physis_overlay::memory_pane(&self.physis, &self.root, &query, 5)
                                .map_err(|e| e.to_string()),
                        );
                    }
                    eframe::egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| match &self.memory {
                            Some(Ok(pane)) => {
                                for line in pane.render().lines() {
                                    ui.monospace(line);
                                }
                            }
                            Some(Err(e)) => {
                                ui.colored_label(
                                    eframe::egui::Color32::YELLOW,
                                    format!("memory unavailable: {e}"),
                                );
                            }
                            None => {
                                ui.label("Enter a query: rows carry #seq, the ranking embedder and stale citations.");
                            }
                        });
                }
                Pane::Claims => {
                    let resp = ui.add(
                        eframe::egui::TextEdit::singleline(&mut self.claims_path)
                            .hint_text("claims file path (runs `physis gate --json`)"),
                    );
                    if resp.lost_focus() && ctx.input(|i| i.key_pressed(eframe::egui::Key::Enter)) {
                        let file = PathBuf::from(self.claims_path.trim());
                        self.claims = Some(
                            physis_overlay::claims_pane(&self.physis, &self.root, &file)
                                .map_err(|e| e.to_string()),
                        );
                    }
                    eframe::egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| match &self.claims {
                            Some(Ok(pane)) => {
                                for line in pane.render().lines() {
                                    ui.monospace(line);
                                }
                            }
                            Some(Err(e)) => {
                                ui.colored_label(
                                    eframe::egui::Color32::YELLOW,
                                    format!("claims unavailable: {e}"),
                                );
                            }
                            None => {
                                ui.label("Enter a claims file: verdicts are verified | refuted | no_evidence, with the gate's exit code.");
                            }
                        });
                }
                Pane::Federate => {
                    let enter = ctx.input(|i| i.key_pressed(eframe::egui::Key::Enter));
                    let target = ui.add(
                        eframe::egui::TextEdit::singleline(&mut self.fed_target)
                            .hint_text("target id (r0: prefix, e.g. symbol:r0:src/lib.rs::main)"),
                    );
                    let second = ui.add(
                        eframe::egui::TextEdit::singleline(&mut self.fed_root2)
                            .hint_text("second root (absolute path)"),
                    );
                    if enter && (target.lost_focus() || second.lost_focus()) {
                        let store = std::env::temp_dir().join("physis-federate-overlay");
                        let roots = [self.root.clone(), PathBuf::from(self.fed_root2.trim())];
                        self.federate = Some(
                            physis_overlay::federate_pane(
                                &self.physis,
                                &store,
                                self.fed_target.trim(),
                                &roots,
                                4000,
                            )
                            .map_err(|e| e.to_string()),
                        );
                    }
                    eframe::egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| match &self.federate {
                            Some(Ok(pane)) => {
                                for line in pane.render().lines() {
                                    ui.monospace(line);
                                }
                            }
                            Some(Err(e)) => {
                                ui.colored_label(
                                    eframe::egui::Color32::YELLOW,
                                    format!("federate unavailable: {e}"),
                                );
                            }
                            None => {
                                ui.label("Enter a target and a second root: the union answers with r0:/r1: tags and a cross_root_rows count.");
                            }
                        });
                }
            }
            if ctx.input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
                self.armed = None;
                self.shell.dismiss();
            }
        }
        // Hidden-but-listening: the hotkey channel turns the shell back
        // visible on the next poll.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}
