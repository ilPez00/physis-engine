//! The TUI: three tabs (Install / Configure / Launch), one selection per tab,
//! a masked input line for secrets, and launch actions that suspend the TUI,
//! run the command with inherited stdio, and resume.

use std::path::{Path, PathBuf};

use physis_config::env::Env;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::Terminal;

use crate::discover::{self, Feature, Group, Requirement, Surface};
use crate::keys::{self, Provider};
use physis_config::{RowKind, RuntimeConfig};

pub struct Periph {
    pub name: String,
    pub desc: String,
    pub ok: bool,
    pub note: String,
}

enum Row {
    Req(usize),
    Feat(usize),
    Periph(usize),
    Knob(usize),
    Key(usize),
    Actors,
    Surf(usize),
}

enum Mode {
    Normal,
    Edit {
        masked: bool,
        prompt: String,
        target: EditTarget,
    },
}

enum EditTarget {
    Knob(String),
    KeyEnv(String),
}

pub struct App {
    root: PathBuf,
    tab: usize,
    sel: [usize; 3],
    mode: Mode,
    input: String,
    message: String,
    show_help: bool,

    reqs: Vec<Requirement>,
    feats: Vec<Feature>,
    periphs: Vec<Periph>,

    runtime: RuntimeConfig,
    baseline: RuntimeConfig,
    config_path: PathBuf,
    knobs: Vec<(&'static str, RowKind, String, &'static str)>,

    providers: Vec<Provider>,
    env_text: String,
    env_path: PathBuf,
    actors_path: PathBuf,
    actors_count: usize,

    surfs: Vec<Surface>,
    /// Web bind address for a remote client (e.g. the tailnet IP of this
    /// host when the operator's desktop is a separate machine). None = the
    /// launcher's own loopback default.
    addr: Option<String>,
    headless: bool,
}

impl App {
    pub fn load(root: &Path, env: &dyn Env, addr: Option<String>) -> anyhow::Result<Self> {
        let (runtime, baseline) = keys::load_runtime(root);
        let config_path = keys::config_path(root);
        let knobs = runtime.rows();

        let env_path = keys::env_path(env);
        let env_text = std::fs::read_to_string(&env_path).unwrap_or_default();
        let providers = std::fs::read_to_string(keys::settings_path(env))
            .map(|s| keys::providers(&s))
            .unwrap_or_default();
        let actors_path = keys::actors_path(root);
        let actors_count = std::fs::read_to_string(&actors_path)
            .map(|s| keys::actors_count(&s))
            .unwrap_or(0);

        let periphs = vec![
            Periph {
                name: "H0 host scan".into(),
                desc: "machine, boot, services, sockets into this world".into(),
                ok: discover::find_bin(root, "physis", env).is_some(),
                note: "run: physis host".into(),
            },
            Periph {
                name: "H1 activity".into(),
                desc: "desktop windows (opt-in; needs xprop + a display server)".into(),
                ok: discover::xprop_available(env) && discover::display_available(env),
                note: "run: physis activity".into(),
            },
            Periph {
                name: "audio input".into(),
                desc: "microphone for `physis transcribe` (local whisper.cpp)".into(),
                ok: Path::new("/dev/snd").exists(),
                note: "run: physis transcribe <files...>".into(),
            },
        ];

        Ok(Self {
            root: root.to_path_buf(),
            tab: 0,
            sel: [0; 3],
            mode: Mode::Normal,
            input: String::new(),
            message: String::new(),
            show_help: false,
            reqs: discover::requirements(root, env),
            feats: discover::features(keys::embedder_on(root, env), env),
            periphs,
            runtime,
            baseline,
            config_path,
            knobs,
            providers,
            env_text,
            env_path,
            actors_path,
            actors_count,
            surfs: discover::surfaces(root, &home(env), env),
            addr,
            headless: !discover::display_available(env),
        })
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = vec![];
        match self.tab {
            0 => {
                rows.extend((0..self.reqs.len()).map(Row::Req));
                rows.extend((0..self.feats.len()).map(Row::Feat));
                rows.extend((0..self.periphs.len()).map(Row::Periph));
            }
            1 => {
                rows.extend((0..self.knobs.len()).map(Row::Knob));
                rows.extend((0..self.providers.len()).map(Row::Key));
                rows.push(Row::Actors);
            }
            _ => rows.extend((0..self.surfs.len()).map(Row::Surf)),
        }
        rows
    }

    fn key_is_set(&self, p: &Provider) -> bool {
        keys::env_file_get(&self.env_text, &p.key_env).is_some()
    }

    // --- actions ---

    fn activate(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.sel[self.tab]) else {
            return;
        };
        match row {
            Row::Req(i) => {
                let r = &self.reqs[*i];
                self.message = match &r.install {
                    Some(cmd) if r.present => format!("{}: installed", r.name),
                    Some(cmd) if r.needs_root => {
                        format!("{} needs root — run yourself: {cmd}", r.name)
                    }
                    Some(cmd) => format!("Enter again with 'r' to run: {cmd}"),
                    None => format!("{}: no known provider", r.name),
                };
            }
            Row::Feat(i) => {
                let f = &self.feats[*i];
                self.message = if f.on {
                    format!("{}: on", f.name)
                } else {
                    format!("enable: {}", f.enable)
                };
            }
            Row::Periph(i) => {
                let p = &self.periphs[*i];
                self.message = format!("{} — {}", p.name, p.note);
            }
            Row::Knob(i) => {
                let (key, kind, value, env) = self.knobs[*i].clone();
                self.mode = Mode::Edit {
                    masked: false,
                    prompt: format!("{key} [{kind:?}] = "),
                    target: EditTarget::Knob(key.to_string()),
                };
                self.input = value;
                let _ = env;
            }
            Row::Key(i) => {
                let p = self.providers[*i].clone();
                self.mode = Mode::Edit {
                    masked: true,
                    prompt: format!("{} (input hidden, Enter to save): ", p.key_env),
                    target: EditTarget::KeyEnv(p.key_env),
                };
                self.input.clear();
            }
            Row::Actors => {
                // Conservative default: a fresh token for the remote client,
                // capped at `internal` so classified rows stay unexposed over
                // HTTP. The token is written to the file, never displayed.
                match keys::provision_actor(&self.root, "air", "internal") {
                    Ok(_) => {
                        self.actors_count = std::fs::read_to_string(&self.actors_path)
                            .map(|s| keys::actors_count(&s))
                            .unwrap_or(self.actors_count);
                        self.message = format!(
                            "token written to {} (actor air, clearance internal — value not shown)",
                            self.actors_path.display()
                        );
                    }
                    Err(e) => self.message = format!("provision failed: {e}"),
                }
            }
            Row::Surf(i) => {
                let s = self.surfs[*i].clone();
                if !s.present {
                    self.message = format!("{}: not built/installed — see the Install tab", s.name);
                    return;
                }
                self.launch(&s);
            }
        }
    }

    fn run_install_command(&mut self) {
        let rows = self.rows();
        let Some(Row::Req(i)) = rows.get(self.sel[self.tab]) else {
            return;
        };
        let r = &self.reqs[*i];
        if r.present || r.needs_root || r.install.is_none() {
            self.message = if r.needs_root {
                format!("{} needs root; run it yourself", r.name)
            } else {
                format!("{}: nothing to run", r.name)
            };
            return;
        }
        let cmd = r.install.clone().unwrap();
        self.message = run_inherited(&self.root, &shell_argv(&cmd), &[]);
    }

    fn launch(&mut self, s: &Surface) {
        let mut argv = s.command.clone();
        let mut envs: Vec<(String, String)> = vec![];
        if s.group == Group::Web {
            // Remote client (no local display): bind the tailnet endpoint and
            // never try to open a browser on this headless host — the URL is
            // printed instead and opened on the client.
            if let Some(addr) = &self.addr {
                argv.push("--addr".into());
                argv.push(addr.clone());
            }
            if self.headless {
                envs.push(("PHYSIS_NO_BROWSER".into(), "1".into()));
            }
        }
        let outcome = run_inherited(&self.root, &argv, &envs);
        self.message = match self.web_url(s) {
            Some(url) => format!("{outcome} — open {url} on your client"),
            None => outcome,
        };
    }

    /// The URL a remote client opens for a web-domain surface, when one is
    /// determinate (explicit --addr, or the launcher's loopback default).
    fn web_url(&self, s: &Surface) -> Option<String> {
        if s.group != Group::Web {
            return None;
        }
        let domain = s.id.strip_prefix("web:")?;
        let addr = self.addr.clone().unwrap_or_else(|| "127.0.0.1:8787".into());
        Some(format!("http://{addr}/ui/{domain}"))
    }

    fn commit_edit(&mut self) {
        let Mode::Edit { masked, target, .. } = &self.mode else {
            return;
        };
        let value = self.input.clone();
        match target {
            EditTarget::Knob(key) => {
                let key = key.clone();
                match self.runtime.set(&key, &value) {
                    Ok(()) => {
                        self.knobs = self.runtime.rows();
                        self.message = format!("{key} = {value} (unsaved — press 's' to write)");
                    }
                    Err(e) => self.message = format!("rejected: {e}"),
                }
            }
            EditTarget::KeyEnv(env_key) => {
                let env_key = env_key.clone();
                keys::env_file_set(&mut self.env_text, &env_key, &value);
                match keys::save_env_file(&self.env_path, &self.env_text) {
                    Ok(()) => {
                        self.message = format!("{env_key} written to {}", self.env_path.display())
                    }
                    Err(e) => self.message = format!("write failed: {e}"),
                }
            }
        }
        let _ = masked;
        self.input.clear();
        self.mode = Mode::Normal;
    }

    fn save_config(&mut self) {
        match self.runtime.save_dirty(&self.config_path, &self.baseline) {
            Ok(changed) if changed.is_empty() => self.message = "no changes to save".into(),
            Ok(changed) => {
                self.baseline = self.runtime.clone();
                self.message = format!(
                    "saved {}: {}",
                    self.config_path.display(),
                    changed.join(", ")
                )
            }
            Err(e) => self.message = format!("save failed: {e}"),
        }
    }

    // --- event handling ---

    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        // true = keep running, false = quit
        if let Mode::Edit { .. } = self.mode {
            match key.code {
                KeyCode::Esc => {
                    self.input.clear();
                    self.mode = Mode::Normal;
                }
                KeyCode::Enter => self.commit_edit(),
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Char(c) => self.input.push(c),
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Char('q') => return false,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return false,
            KeyCode::Tab | KeyCode::Char('1'..='3') => {
                self.tab = match key.code {
                    KeyCode::Tab => (self.tab + 1) % 3,
                    KeyCode::Char(c) => (c as u8 - b'1') as usize,
                    _ => self.tab,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let n = self.rows().len();
                if n > 0 {
                    self.sel[self.tab] = (self.sel[self.tab] + 1).min(n - 1);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.sel[self.tab] = self.sel[self.tab].saturating_sub(1);
            }
            KeyCode::Enter => self.activate(),
            KeyCode::Char('r') => self.run_install_command(),
            KeyCode::Char('s') if self.tab == 1 => self.save_config(),
            KeyCode::Char('?') => self.show_help = !self.show_help,
            _ => {}
        }
        true
    }

    // --- rendering ---

    pub fn draw(
        &mut self,
        t: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    ) -> std::io::Result<()> {
        t.draw(|f| {
            let [head, body, foot] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(if self.show_help { 6 } else { 2 }),
            ])
            .areas(f.size());

            let mut tab_spans = vec![
                Span::styled(" physis-setup ", Style::new().bold()),
                Span::raw("  "),
            ];
            for i in 0..3 {
                let names = ["Install", "Configure", "Launch"];
                let s = format!(" {} {} ", i + 1, names[i]);
                tab_spans.push(if i == self.tab {
                    Span::styled(s, Style::new().bold().reversed())
                } else {
                    Span::raw(s)
                });
            }
            f.render_widget(Paragraph::new(Line::from(tab_spans)), head);

            let list = List::new(self.items())
                .block(Block::new().borders(Borders::ALL).title(self.tab_title()))
                .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
            let mut st = ListState::default();
            st.select(Some(self.sel[self.tab]));
            f.render_stateful_widget(list, body, &mut st);

            let edit_line = match &self.mode {
                Mode::Edit { masked, prompt, .. } => {
                    let shown = if *masked { "*".repeat(self.input.len()) } else { self.input.clone() };
                    format!("{prompt}{shown}▏")
                }
                Mode::Normal => String::new(),
            };
            let help = if self.show_help {
                "Tab/1-3 tabs · ↑↓/jk move · Enter activate · r run install cmd · s save config · ? help · q quit"
            } else {
                "Enter activate · ? help · q quit"
            };
            let foot_lines = vec![
                Line::from(self.message.clone()),
                Line::from(format!("{help} {edit_line}")),
            ];
            f.render_widget(Paragraph::new(foot_lines), foot);
        })?;
        Ok(())
    }

    fn tab_title(&self) -> String {
        match self.tab {
            0 => " Install — requirements, opt-in features, peripherals ".into(),
            1 => format!(
                " Configure — {} knobs ({}) + {} API keys ({}) ",
                self.knobs.len(),
                self.config_path.display(),
                self.providers.len(),
                self.env_path.display()
            ),
            _ => {
                let hint = if self.headless {
                    match &self.addr {
                        Some(a) => format!(" — client opens http://{a}/ui/<domain>"),
                        None => {
                            " — headless: pass --addr <tailnet-ip>:8787 for a remote client".into()
                        }
                    }
                } else {
                    String::new()
                };
                format!(" Launch — GUIs, web domains, CLIs, voice, agents, projects{hint} ")
            }
        }
    }

    fn items(&self) -> Vec<ListItem<'_>> {
        let mark = |on: bool| if on { "✓" } else { "✗" };
        self.rows()
            .into_iter()
            .map(|row| {
                let (glyph, name, desc) = match row {
                    Row::Req(i) => {
                        let r = &self.reqs[i];
                        (mark(r.present), r.name.clone(), r.desc.clone())
                    }
                    Row::Feat(i) => {
                        let f = &self.feats[i];
                        (mark(f.on), f.name.clone(), f.desc.clone())
                    }
                    Row::Periph(i) => {
                        let p = &self.periphs[i];
                        (
                            mark(p.ok),
                            p.name.clone(),
                            format!("{} — {}", p.desc, p.note),
                        )
                    }
                    Row::Knob(i) => {
                        let (k, kind, v, env) = &self.knobs[i];
                        ("·", k.to_string(), format!("{v}  [{kind:?}] {env}"))
                    }
                    Row::Key(i) => {
                        let p = &self.providers[i];
                        let set = self.key_is_set(p);
                        (
                            mark(set),
                            p.key_env.clone(),
                            format!("{} · {} ({})", p.name, p.model, p.endpoint),
                        )
                    }
                    Row::Actors => (
                        mark(self.actors_count > 0),
                        "actors.json".to_string(),
                        format!(
                            "{} token(s) — Enter: provision a token for the remote client (internal)",
                            self.actors_count
                        ),
                    ),
                    Row::Surf(i) => {
                        let s = &self.surfs[i];
                        let cmd = s.command.join(" ");
                        (
                            mark(s.present),
                            format!("[{}] {}", s.group.label(), s.name),
                            format!("{} — {}", s.desc, cmd),
                        )
                    }
                };
                ListItem::new(Line::from(vec![
                    Span::raw(glyph),
                    Span::raw(" "),
                    Span::styled(name, Style::new().add_modifier(Modifier::BOLD)),
                    Span::raw("  "),
                    Span::raw(desc),
                ]))
            })
            .collect()
    }
}

fn home(env: &dyn Env) -> PathBuf {
    env.get_raw("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn shell_argv(cmd: &str) -> Vec<String> {
    vec!["sh".into(), "-c".into(), cmd.into()]
}

/// Suspend the TUI, run a command with inherited stdio, resume. Returns a
/// one-line outcome for the message bar.
pub fn run_inherited(root: &Path, argv: &[String], envs: &[(String, String)]) -> String {
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .envs(envs.iter().map(|(k, v)| (k, v)))
        .current_dir(root)
        .status();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen);
    let _ = crossterm::terminal::enable_raw_mode();
    match status {
        Ok(st) if st.success() => format!("{} — ok", argv.join(" ")),
        Ok(st) => format!("{} — exited with {st}", argv.join(" ")),
        Err(e) => format!("{} — failed to start: {e}", argv.join(" ")),
    }
}

/// Terminal setup/teardown around `App::draw` + `on_key`.
pub fn run(app: &mut App) -> anyhow::Result<()> {
    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut t = Terminal::new(backend)?;
    t.clear()?;
    loop {
        app.draw(&mut t)?;
        if crossterm::event::poll(std::time::Duration::from_millis(200))? {
            if let Event::Key(key) = crossterm::event::read()? {
                if key.kind == crossterm::event::KeyEventKind::Press && !app.on_key(key) {
                    break;
                }
            }
        }
    }
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(t.backend_mut(), crossterm::terminal::LeaveAlternateScreen)?;
    Ok(())
}
