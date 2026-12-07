//! physis-overlay, phase 1 (plan `docs/plans/2026-11-06-physis-overlay-build-plan.md`):
//! the summon/dismiss shell, snapshot-tested and store-free. Later phases wire
//! the language box (P2), the semantic canvas (P3), the consequence preview
//! (P4) and the memory/claims panes (P5) onto this same frame.
//!
//! The state machine is pure and unit-testable. The hotkey is a platform
//! binding that can be unavailable: registration failure is reported, never
//! fatal — the overlay opens summoned, so a missing hotkey cannot make the
//! feature unreachable. Same contract as `physis-gui`'s `OverlayShell`, which
//! this app replaces at cutover (P7).

use std::path::{Path, PathBuf};

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Whether the overlay is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayState {
    Hidden,
    Visible,
}

impl OverlayState {
    pub fn toggled(self) -> Self {
        match self {
            Self::Hidden => Self::Visible,
            Self::Visible => Self::Hidden,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "dismissed",
            Self::Visible => "summoned",
        }
    }
}

/// Summon/dismiss state machine plus the global `Super+Space` registration.
pub struct OverlayShell {
    state: OverlayState,
    hotkey: Option<HotKey>,
    /// Kept alive for the process lifetime: dropping the manager unregisters
    /// every hotkey it owns.
    _manager: Option<GlobalHotKeyManager>,
    registration_error: Option<String>,
}

impl Default for OverlayShell {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayShell {
    /// Register `Super+Space` and start visible. On any platform failure the
    /// error is stored and surfaced in the UI and the snapshot.
    pub fn new() -> Self {
        let (manager, hotkey, registration_error) = match GlobalHotKeyManager::new() {
            Ok(manager) => {
                let hotkey = HotKey::new(Some(Modifiers::META), Code::Space);
                match manager.register(hotkey) {
                    Ok(()) => (Some(manager), Some(hotkey), None),
                    Err(e) => (Some(manager), None, Some(e.to_string())),
                }
            }
            Err(e) => (None, None, Some(e.to_string())),
        };
        Self {
            state: OverlayState::Visible,
            hotkey,
            _manager: manager,
            registration_error,
        }
    }

    /// The hotkey that is registered, if any.
    pub fn hotkey(&self) -> Option<HotKey> {
        self.hotkey
    }

    /// Why `Super+Space` is not live, if it is not.
    pub fn registration_error(&self) -> Option<&str> {
        self.registration_error.as_deref()
    }

    pub fn state(&self) -> OverlayState {
        self.state
    }

    pub fn is_visible(&self) -> bool {
        self.state == OverlayState::Visible
    }

    pub fn show(&mut self) {
        self.state = OverlayState::Visible;
    }

    pub fn dismiss(&mut self) {
        self.state = OverlayState::Hidden;
    }

    /// `true` when the key is the overlay's dismiss key.
    pub fn on_key(&mut self, key: egui::Key) -> bool {
        if key == egui::Key::Escape {
            self.dismiss();
            return true;
        }
        false
    }

    /// Drain the global hotkey channel; a press of our hotkey toggles.
    /// Returns the state it settled on when a toggle happened.
    pub fn poll(&mut self) -> Option<OverlayState> {
        let hotkey_id = self.hotkey.map(|h| h.id());
        let mut toggled = None;
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if Some(event.id) == hotkey_id && event.state == HotKeyState::Pressed {
                self.state = self.state.toggled();
                toggled = Some(self.state);
            }
        }
        toggled
    }
}

/// Every lane the P1 window must NOT pretend is wired: the overlay states its
/// phases honestly in both the window and the snapshot.
pub fn panel_text() -> Vec<&'static str> {
    vec![
        "command box: phase 2 (rides `physis jarvis` verbatim)",
        "semantic canvas: phase 3 (world graph grouped by concept)",
        "PREVIEW -> APPLY: phase 4 (the consequence preview)",
        "memory / claims panes: phase 5 (delivered; multi-root world list NOT MEASURED)",
    ]
}

/// One zoom level of the semantic canvas: the world's concept kinds at the top,
/// files mid, symbols under them — every row an id that exists in the fold, so
/// the canvas cannot draw an edge or node the world does not carry.
#[derive(Debug, Clone)]
pub struct Canvas {
    pub revision: String,
    pub total: usize,
    pub kinds: Vec<(String, usize)>,
    pub rows: Vec<CanvasRow>,
    pub truncated: bool,
    pub beyond: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasRow {
    pub kind: &'static str,
    pub id: String,
}

/// Read the fold and lay it out deterministically (BTreeMap input, count-desc
/// then id-asc ordering). `cap` bounds the detail rows; anything past it is
/// reported as `truncated=true (N beyond budget)`, never dropped silently.
pub fn canvas(root: &Path, cap: usize) -> anyhow::Result<Canvas> {
    let rt = physis_runtime::Runtime::load(root)?;
    let snap = &rt.snap;
    let kind_of = |id: &str| -> &'static str {
        match id.split_once(':').map(|(k, _)| k) {
            Some("file") => "file",
            Some("symbol") => "symbol",
            Some("doc") => "doc",
            Some("dir") => "dir",
            Some("test") => "test",
            _ => "other",
        }
    };
    let mut counts: std::collections::BTreeMap<&'static str, usize> = Default::default();
    let mut files: Vec<String> = Vec::new();
    let mut symbols: Vec<String> = Vec::new();
    let mut docs: Vec<String> = Vec::new();
    for id in snap.entities.keys() {
        *counts.entry(kind_of(id)).or_default() += 1;
        match kind_of(id) {
            "file" => files.push(id.clone()),
            "symbol" => symbols.push(id.clone()),
            "doc" => docs.push(id.clone()),
            _ => {}
        }
    }
    let total = snap.entities.len();
    let mut kinds: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(k, n)| (k.to_string(), n))
        .collect();
    kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    // Detail rows: files first, then symbols, then docs — stable id order at
    // every level. Sections are filled until the global cap is reached.
    let mut rows = Vec::with_capacity(cap);
    for (kind, ids) in [("file", &files), ("symbol", &symbols), ("doc", &docs)] {
        for id in ids {
            if rows.len() >= cap {
                break;
            }
            rows.push(CanvasRow {
                kind,
                id: id.clone(),
            });
        }
    }
    let beyond = (files.len() + symbols.len() + docs.len()).saturating_sub(rows.len());
    Ok(Canvas {
        revision: snap
            .revision
            .clone()
            .unwrap_or_else(|| "unversioned".into()),
        total,
        kinds,
        rows,
        truncated: beyond > 0,
        beyond,
    })
}

impl Canvas {
    /// Fixed text: same fold, same bytes.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "CANVAS revision {} · {} objects\n",
            self.revision, self.total
        ));
        for (kind, n) in &self.kinds {
            out.push_str(&format!("KIND {kind} {n}\n"));
        }
        for row in &self.rows {
            out.push_str(&format!("{} {}\n", row.kind.to_uppercase(), row.id));
        }
        if self.truncated {
            out.push_str(&format!("truncated=true ({} beyond budget)\n", self.beyond));
        }
        out
    }
}

/// The memory pane: remembered outcomes exactly as `physis memory --json`
/// returns them, with the embedder that actually ranked (`semantic` is the
/// CLI's own field, so a degraded leg says so) and citation staleness from the
/// CLI's `--verify` pass.
#[derive(Debug, Clone)]
pub struct MemoryPane {
    pub embedder: String,
    pub semantic: bool,
    pub rows: Vec<MemoryRow>,
}

#[derive(Debug, Clone)]
pub struct MemoryRow {
    pub seq: u64,
    pub actor: String,
    pub outcome: String,
    pub age_days: u64,
    pub stale: Vec<String>,
    pub text: String,
}

/// The claims pane: the same three-state gate the CLI exposes, verbatim.
#[derive(Debug, Clone)]
pub struct ClaimsPane {
    pub verdicts: Vec<ClaimVerdict>,
    pub verified: usize,
    pub refuted: usize,
    pub no_evidence: usize,
    pub exit: i32,
}

#[derive(Debug, Clone)]
pub struct ClaimVerdict {
    pub claim: String,
    pub state: String,
    pub detail: String,
    pub rows: Vec<String>,
}

fn json_of(out: &std::process::Output) -> anyhow::Result<serde_json::Value> {
    serde_json::from_slice(&out.stdout).map_err(|e| {
        anyhow::anyhow!(
            "the CLI answered no JSON (exit {:?}): {e}; stderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })
}

pub fn memory_pane(
    bin: &Path,
    root: &Path,
    query: &str,
    limit: usize,
) -> anyhow::Result<MemoryPane> {
    let out = std::process::Command::new(bin)
        .arg("memory")
        .arg(query)
        .arg("--path")
        .arg(root)
        .arg("--verify")
        .arg("--limit")
        .arg(limit.to_string())
        .arg("--json")
        .output()?;
    let raw = json_of(&out)?;
    let rows = raw["notes"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|n| MemoryRow {
                    seq: n["seq"].as_u64().unwrap_or(0),
                    actor: n["actor"].as_str().unwrap_or("?").to_string(),
                    outcome: n["outcome"].as_str().unwrap_or("?").to_string(),
                    age_days: n["age_days"].as_u64().unwrap_or(0),
                    stale: n["stale"]
                        .as_array()
                        .map(|s| {
                            s.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                    text: n["text"].as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(MemoryPane {
        embedder: raw["embedder"].as_str().unwrap_or("?").to_string(),
        semantic: raw["semantic"].as_bool().unwrap_or(false),
        rows,
    })
}

pub fn claims_pane(bin: &Path, root: &Path, file: &Path) -> anyhow::Result<ClaimsPane> {
    let out = std::process::Command::new(bin)
        .arg("gate")
        .arg(file)
        .arg("--path")
        .arg(root)
        .arg("--json")
        .output()?;
    let raw = json_of(&out)?;
    let verdicts = raw["claims"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| ClaimVerdict {
                    claim: c["claim"].as_str().unwrap_or("?").to_string(),
                    state: c["state"].as_str().unwrap_or("no_evidence").to_string(),
                    detail: c["detail"].as_str().unwrap_or("").to_string(),
                    rows: c["rows"]
                        .as_array()
                        .map(|r| {
                            r.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ClaimsPane {
        verdicts,
        verified: raw["verified"].as_u64().unwrap_or(0) as usize,
        refuted: raw["refuted"].as_u64().unwrap_or(0) as usize,
        no_evidence: raw["no_evidence"].as_u64().unwrap_or(0) as usize,
        exit: out.status.code().unwrap_or(-1),
    })
}

impl MemoryPane {
    pub fn render(&self) -> String {
        let mut out = format!(
            "MEMORY · embedder {} · semantic:{} · {} note(s)\n",
            self.embedder,
            self.semantic,
            self.rows.len()
        );
        if self.rows.is_empty() {
            out.push_str("no remembered outcomes match\n");
        }
        for row in &self.rows {
            out.push_str(&format!(
                "#{} {} {} · {}d ago\n  {}\n",
                row.seq, row.outcome, row.actor, row.age_days, row.text
            ));
            if !row.stale.is_empty() {
                out.push_str(&format!("  stale: {}\n", row.stale.join(", ")));
            }
        }
        out
    }
}

impl ClaimsPane {
    pub fn render(&self) -> String {
        let mut out = format!(
            "CLAIMS · {} claim(s): {} verified, {} refuted, {} no evidence · exit {}\n",
            self.verdicts.len(),
            self.verified,
            self.refuted,
            self.no_evidence,
            self.exit
        );
        for v in &self.verdicts {
            out.push_str(&format!("{}  {}\n", v.state, v.claim));
            if !v.detail.is_empty() {
                out.push_str(&format!("  {}\n", v.detail));
            }
            for row in &v.rows {
                out.push_str(&format!("  {row}\n"));
            }
        }
        out
    }
}

/// The post-apply loop: observe the tree the plan just changed, then reload the
/// canvas. The observe line is the CLI's own summary, so the receipt for "what
/// changed" is the same observation the world folds.
#[derive(Debug, Clone)]
pub struct Reobserved {
    pub observe_line: String,
    pub before_total: usize,
    pub before_revision: String,
    pub canvas: Canvas,
}

/// Run `physis observe <root>` (incremental by contract) and reload the canvas
/// against the pre-apply one.
pub fn observe_after_apply(
    bin: &Path,
    root: &Path,
    before: &Canvas,
    cap: usize,
) -> anyhow::Result<Reobserved> {
    let out = std::process::Command::new(bin)
        .arg("observe")
        .arg(root)
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "observe failed (exit {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let observe_line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let canvas = canvas(root, cap)?;
    Ok(Reobserved {
        observe_line,
        before_total: before.total,
        before_revision: before.revision.clone(),
        canvas,
    })
}

impl Reobserved {
    pub fn render(&self) -> String {
        format!(
            "OBSERVED {}\nCANVAS delta: {} object(s) (was {}) · revision {} -> {}\n",
            self.observe_line,
            self.canvas.total,
            self.before_total,
            self.before_revision,
            self.canvas.revision
        )
    }
}

/// The federate pane: one query across several roots, with the root tags the
/// federated world assigns (`r0:`, `r1:`). The isolation number is computed
/// from the engine's own rows: a root-0 answer citing an `r1:` endpoint is a
/// cross-root edge. `physis federate` is the only multi-root surface today, so
/// this pane is it — nothing is invented about a "world list".
#[derive(Debug, Clone)]
pub struct FederatePane {
    pub target: String,
    pub edge: String,
    pub roots: Vec<String>,
    pub count: usize,
    pub incoming: Vec<String>,
    pub outgoing: Vec<String>,
    /// Rows whose endpoints carry another root's tag.
    pub cross_root: usize,
}

fn root_tag(target: &str) -> Option<usize> {
    let at = target.find(":r")?;
    let rest = &target[at + 2..];
    let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse().ok()
}

pub fn federate_pane(
    bin: &Path,
    store: &Path,
    target: &str,
    roots: &[PathBuf],
    max_files: usize,
) -> anyhow::Result<FederatePane> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("federate")
        .arg(target)
        .arg("--in")
        .arg("CALLS")
        .arg("--max-files")
        .arg(max_files.to_string())
        .arg("--store")
        .arg(store)
        .arg("--json");
    for root in roots {
        cmd.arg("--root").arg(root);
    }
    let out = cmd.output()?;
    let raw = json_of(&out)?;
    let incoming: Vec<String> = raw["incoming"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let outgoing: Vec<String> = raw["outgoing"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let own = root_tag(target);
    let cross_root = incoming
        .iter()
        .chain(outgoing.iter())
        .filter(|row| (0..roots.len()).any(|i| Some(i) != own && row.contains(&format!(":r{i}:"))))
        .count();
    Ok(FederatePane {
        target: target.to_string(),
        edge: raw["edge"].as_str().unwrap_or("CALLS").to_string(),
        roots: raw["roots"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        count: raw["count"].as_u64().unwrap_or(0) as usize,
        incoming,
        outgoing,
        cross_root,
    })
}

impl FederatePane {
    pub fn render(&self) -> String {
        let mut out = format!(
            "FEDERATE {} --{}-- across {} root(s)\n",
            self.target,
            self.edge,
            self.roots.len()
        );
        for (i, root) in self.roots.iter().enumerate() {
            out.push_str(&format!("  r{i} {root}\n"));
        }
        out.push_str(&format!("EDGES {}\n", self.count));
        for row in self.incoming.iter().chain(self.outgoing.iter()) {
            out.push_str(&format!("  {row}\n"));
        }
        out.push_str(&format!("cross_root_rows={}\n", self.cross_root));
        out
    }
}

/// One typed line's outcome. The route tag is derived from the CLI's own JSON
/// shape (which keys the `physis jarvis --json` response carries), never from
/// parsing the words here: the CLI is the parser, and a shape it does not emit
/// stays `unrouted` instead of being guessed at.
#[derive(Debug, Clone)]
pub struct LanguageOutcome {
    pub route: &'static str,
    pub exit: i32,
    pub detail: String,
    pub raw: serde_json::Value,
}

impl LanguageOutcome {
    pub fn render(&self) -> String {
        format!(
            "ROUTE {} · exit {}\n{}\n",
            self.route, self.exit, self.detail
        )
    }
}

fn count(v: &serde_json::Value) -> usize {
    v.as_array().map(|a| a.len()).unwrap_or(0)
}

fn plan_rows(plan: &serde_json::Value) -> String {
    plan.as_array()
        .map(|a| {
            a.iter()
                .map(|e| {
                    format!(
                        "- {}: {} -> {}",
                        e["category"].as_str().unwrap_or("?"),
                        e["from"].as_str().unwrap_or("?"),
                        e["to"].as_str().unwrap_or("?"),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The route vocabulary P2 can name. `no-match` is the CLI's own
/// `{"verdict":"unknown","intent":"search"}` answer — nothing executed.
fn route_of(v: &serde_json::Value) -> &'static str {
    let Some(obj) = v.as_object() else {
        return "unrouted";
    };
    let has = |k: &str| obj.contains_key(k);
    if has("seq") && has("claim") {
        return "assert";
    }
    if has("receipt") {
        return "verify";
    }
    if obj.get("verdict").and_then(|x| x.as_str()) == Some("unknown") {
        return match obj.get("intent").and_then(|x| x.as_str()) {
            Some("search") => "no-match",
            _ => "declined",
        };
    }
    if has("help") {
        return "help";
    }
    if has("categories") {
        return "ontology";
    }
    if has("transcript") {
        return "hear";
    }
    // Apply carries the plan too, so it must be recognized before preview.
    if has("moved") || has("applied") {
        return "sort-apply";
    }
    if has("plan") {
        return "sort-preview";
    }
    if obj.get("intent").and_then(|x| x.as_str()) == Some("search") {
        return "world";
    }
    "unrouted"
}

/// Run one typed line through `physis jarvis --json` (the tested CLI verbatim:
/// no parser here, no LLM). Spawn failure is reported, never treated as a
/// result — `unavailable` is not an outcome the machine can claim.
pub fn run_language(bin: &Path, root: &Path, text: &str) -> LanguageOutcome {
    run_language_apply(bin, root, text, false)
}

/// As [`run_language`], with the CLI's `--apply` flag forwarded verbatim: the
/// dry run and the applied run are the same command twice, not two renderings.
pub fn run_language_apply(bin: &Path, root: &Path, text: &str, apply: bool) -> LanguageOutcome {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("jarvis")
        .arg(text)
        .arg("--path")
        .arg(root)
        .arg("--json");
    if apply {
        cmd.arg("--apply");
    }
    let out = cmd.output();
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            return LanguageOutcome {
                route: "unavailable",
                exit: 127,
                detail: format!("physis jarvis could not run ({}): {e}", bin.display()),
                raw: serde_json::Value::Null,
            }
        }
    };
    let exit = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr)
        .trim()
        .replace('\n', " ");
    let raw: serde_json::Value =
        serde_json::from_str(stdout.trim()).unwrap_or(serde_json::Value::Null);
    let route = if raw.is_null() {
        "refused"
    } else {
        route_of(&raw)
    };
    let detail = match route {
        "assert" => format!(
            "RECORDED observation #{} · {} · {} (a recorded assertion, not evidence)",
            raw["seq"],
            raw["claim"]["predicate"].as_str().unwrap_or("?"),
            raw["epistemic_status"].as_str().unwrap_or("unknown"),
        ),
        "verify" => {
            let r = &raw["receipt"];
            format!(
                "VERDICT {} · {} · +{} -{} derived {}\nwarning: {}",
                r["verdict"].as_str().unwrap_or("unknown"),
                r["category"].as_str().unwrap_or("?"),
                count(&r["positive_evidence"]),
                count(&r["negative_evidence"]),
                count(&r["derived_from"]),
                r["warning"].as_str().unwrap_or(""),
            )
        }
        "no-match" => "no deterministic route or world match. Nothing executed.".to_string(),
        "sort-preview" => {
            format!(
                "PREVIEW {} move(s) — dry run, nothing moved\n{}",
                if apply {
                    raw["moved"].as_u64().unwrap_or(0)
                } else {
                    raw["moves"].as_u64().unwrap_or(0)
                },
                plan_rows(&raw["plan"]),
            )
        }
        "sort-apply" => format!(
            "APPLIED {} move(s) — the preview is now the world\n{}",
            raw["moved"].as_u64().unwrap_or(0),
            plan_rows(&raw["plan"]),
        ),
        "refused" => format!("REFUSED · the CLI answered nothing (exit {exit}); stderr: {stderr}"),
        "declined" => format!(
            "verdict {} · no action taken",
            raw["verdict"].as_str().unwrap_or("unknown")
        ),
        "help" => raw["help"].as_str().unwrap_or("").to_string(),
        "ontology" => raw["categories"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .unwrap_or_default(),
        "unrouted" if raw.is_null() => {
            format!("no JSON from the CLI (exit {exit}); stderr: {stderr}")
        }
        _ => format!("response: {raw}"),
    };
    LanguageOutcome {
        route,
        exit,
        detail,
        raw,
    }
}

/// Deterministic, store-free snapshot (the HUD `--snapshot` pattern): names
/// the state machine and the phase lane of every surface. No store load, no
/// embedder probe, no clock, no display — and no process-env read (the
/// platform line is a fixed statement, so the bytes do not vary by session).
pub fn snapshot(root: &Path) -> String {
    let root = root.display();
    format!(
        "physis-overlay {}\n\
         root: {root}\n\
         state: hidden -> visible -> hidden (Super+Space toggles, Esc dismisses)\n\
         current state: {}\n\
         always-on-top: X11 via _NET_WM_STATE_ABOVE; under Wayland the WM may keep the overlay below (a hint, not a promise)\n\
         hotkey: Super+Space; registration failure is reported, never fatal\n\
         {}\n",
        env!("CARGO_PKG_VERSION"),
        OverlayState::Visible.label(),
        panel_text().join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_machine_toggles_and_escape_dismisses() {
        let mut shell = OverlayShell {
            state: OverlayState::Hidden,
            hotkey: None,
            _manager: None,
            registration_error: None,
        };
        assert_eq!(shell.state().label(), "dismissed");
        shell.show();
        assert!(shell.is_visible());
        assert_eq!(shell.state().label(), "summoned");
        assert!(shell.on_key(egui::Key::Escape));
        assert_eq!(shell.state(), OverlayState::Hidden);
        assert_eq!(OverlayState::Visible.toggled(), OverlayState::Hidden);
    }

    #[test]
    fn snapshot_is_deterministic_and_names_every_lane() {
        let a = snapshot(Path::new("/bare/checkout"));
        let b = snapshot(Path::new("/bare/checkout"));
        assert_eq!(a, b, "snapshot must be byte-stable for the same root");
        assert!(a.contains("root: /bare/checkout"), "{a}");
        assert!(a.contains("hidden -> visible -> hidden"), "{a}");
        for lane in [
            "command box: phase 2",
            "semantic canvas: phase 3",
            "PREVIEW -> APPLY: phase 4",
            "memory / claims panes: phase 5 (delivered; multi-root world list NOT MEASURED)",
        ] {
            assert!(a.contains(lane), "missing `{lane}`: {a}");
        }
    }

    /// The route tags come from the CLI's JSON shape, pinned here against the
    /// exact documents `physis jarvis --json` emitted on a scratch world
    /// (2026-11-06). A shape the CLI does not emit stays `unrouted`.
    #[test]
    fn routes_are_derived_from_the_cli_json_shape_only() {
        let assert_json: serde_json::Value = serde_json::from_str(
            r#"{"claim":{"at":null,"negated":false,"object":"equipment","predicate":"is_a",
               "source":"user:jarvis","subject":"device"},
               "epistemic_status":"assertion_not_verified","seq":0}"#,
        )
        .unwrap();
        let outcome = LanguageOutcome {
            route: route_of(&assert_json),
            exit: 0,
            detail: String::new(),
            raw: assert_json,
        };
        assert_eq!(outcome.route, "assert");

        let verify_json: serde_json::Value = serde_json::from_str(
            r#"{"claim":{"object":"equipment","predicate":"is_a","subject":"device"},
               "receipt":{"category":"substance/relation","derived_from":[],
               "negative_evidence":[],"positive_evidence":[0],"verdict":"supported",
               "warning":"Evidence reports asserted/derived support, not objective certification; unknown is not false."}}"#,
        )
        .unwrap();
        assert_eq!(route_of(&verify_json), "verify");
        let rendered = LanguageOutcome {
            route: "verify",
            exit: 0,
            detail: format!(
                "VERDICT {} · {} · +{} -{} derived {}",
                verify_json["receipt"]["verdict"].as_str().unwrap(),
                verify_json["receipt"]["category"].as_str().unwrap(),
                count(&verify_json["receipt"]["positive_evidence"]),
                count(&verify_json["receipt"]["negative_evidence"]),
                count(&verify_json["receipt"]["derived_from"]),
            ),
            raw: verify_json,
        }
        .render();
        assert!(
            rendered.contains("VERDICT supported · substance/relation · +1 -0"),
            "{rendered}"
        );

        // A dry run and its applied form share the plan; the route tells them
        // apart and the render never calls a preview "applied".
        let preview: serde_json::Value = serde_json::from_str(
            r#"{"moves":3,"plan":[{"category":"Documents","from":"/w/Inbox/notes.txt",
               "to":"/w/Inbox/Sorted/Documents/notes.txt"}],"preview":true}"#,
        )
        .unwrap();
        assert_eq!(route_of(&preview), "sort-preview");
        let applied: serde_json::Value = serde_json::from_str(
            r#"{"moved":3,"plan":[{"category":"Documents","from":"/w/Inbox/notes.txt",
               "to":"/w/Inbox/Sorted/Documents/notes.txt"}]}"#,
        )
        .unwrap();
        assert_eq!(route_of(&applied), "sort-apply");

        let no_match: serde_json::Value =
            serde_json::from_str(r#"{"changed":false,"intent":"search","verdict":"unknown"}"#)
                .unwrap();
        assert_eq!(route_of(&no_match), "no-match");
        assert_eq!(route_of(&serde_json::Value::Null), "unrouted");
        // A shape nobody recognizes is not guessed into an action.
        assert_eq!(
            route_of(&serde_json::json!({"something":"new"})),
            "unrouted"
        );
    }
}
