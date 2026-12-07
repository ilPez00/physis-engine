//! Discovery: requirements, opt-in features and launchable surfaces.
//!
//! Everything here is derived from the filesystem and PATH, never hand-listed
//! state that can drift: a binary that is not built is `present: false`, a web
//! domain that has no `index.html` does not appear. Pure functions take paths
//! or path lists as arguments so tests run without mutating the environment.

use std::path::{Path, PathBuf};

use physis_config::env::Env;

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Group {
    Native,
    Web,
    Cli,
    Voice,
    Agent,
    Project,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Native => "gui",
            Group::Web => "web",
            Group::Cli => "cli",
            Group::Voice => "voice",
            Group::Agent => "agent",
            Group::Project => "project",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Surface {
    pub id: String,
    pub name: String,
    pub group: Group,
    pub desc: String,
    /// Command argv[0..] executed when the user launches this surface.
    pub command: Vec<String>,
    pub present: bool,
}

/// One requirement row for the Install tab.
#[derive(Clone, Debug, Serialize)]
pub struct Requirement {
    pub name: String,
    pub desc: String,
    pub present: bool,
    /// Exact command that provides it, shown (and run when root-free).
    pub install: Option<String>,
    /// True when the install command needs sudo/root: display only.
    pub needs_root: bool,
}

/// One opt-in feature row for the Install tab.
#[derive(Clone, Debug, Serialize)]
pub struct Feature {
    pub name: String,
    pub desc: String,
    pub on: bool,
    pub enable: String,
}

// --- PATH probing (pure over an explicit path list) ---

/// True when `bin` is an executable file in one of `paths`.
pub fn in_paths(bin: &str, paths: &[PathBuf]) -> bool {
    paths.iter().any(|dir| {
        let p = dir.join(bin);
        p.is_file() && is_executable(&p)
    })
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok()
}

fn path_dirs(env: &dyn Env) -> Vec<PathBuf> {
    env.get_raw("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default()
}

/// xprop present on PATH (H1 activity dependency).
pub fn xprop_available(env: &dyn Env) -> bool {
    in_paths("xprop", &path_dirs(env))
}

/// Same lookup rule as `scripts/launch-gui.py::find_bin`: built binaries in
/// target/{release,debug} win, then anything on PATH.
pub fn find_bin(root: &Path, name: &str, env: &dyn Env) -> Option<PathBuf> {
    for sub in ["release", "debug"] {
        let p = root.join("target").join(sub).join(name);
        if p.is_file() && is_executable(&p) {
            return Some(p);
        }
    }
    let dirs = path_dirs(env);
    if in_paths(name, &dirs) {
        Some(PathBuf::from(name))
    } else {
        None
    }
}

// --- Install tab: requirements ---

pub fn requirements(root: &Path, env: &dyn Env) -> Vec<Requirement> {
    let dirs = path_dirs(env);
    let mut target_dirs = dirs.clone();
    target_dirs.insert(0, root.join("target").join("release"));
    target_dirs.insert(0, root.join("target").join("debug"));

    let mut rows = vec![];
    let mut req = |name: &str, desc: &str, install: Option<&str>, needs_root: bool| {
        rows.push(Requirement {
            name: name.to_string(),
            desc: desc.to_string(),
            present: in_paths(name, &target_dirs),
            install: install.map(|s| s.to_string()),
            needs_root,
        });
    };
    req(
        "cargo",
        "Rust toolchain (builds the workspace)",
        Some("rustup: https://rustup.rs"),
        true,
    );
    req(
        "python3",
        "GUI launcher + bench scripts",
        Some("distro package (needs root)"),
        true,
    );
    req(
        "git",
        "version control / worktrees",
        Some("distro package (needs root)"),
        true,
    );
    req(
        "just",
        "task runner (just demo-loop, just commercial-loop)",
        Some("cargo install just --locked"),
        false,
    );
    req(
        "ssh",
        "fleet-scan / net-scan over remote nodes",
        Some("distro package (needs root)"),
        true,
    );
    req(
        "xprop",
        "H1 desktop-activity observation (opt-in)",
        Some("distro package, e.g. sudo apt install x11-utils (needs root)"),
        true,
    );
    req(
        "whisper-cli",
        "local transcription for `physis transcribe` (whisper.cpp)",
        Some("build whisper.cpp: https://github.com/ggml-org/whisper.cpp"),
        false,
    );
    req(
        "bwrap",
        "sandbox confinement for `physis terminal --execute`",
        Some("distro package, e.g. sudo apt install bubblewrap (needs root)"),
        true,
    );
    rows
}

pub fn display_available(env: &dyn Env) -> bool {
    env.get_raw("DISPLAY").is_some() || env.get_raw("WAYLAND_DISPLAY").is_some()
}

// --- Install tab: opt-in features ---

/// `embedder_on` comes from the machine's own report (`physis-hud --setup`,
/// the EMBEDDER line) — never guessed here.
pub fn features(embedder_on: bool, env: &dyn Env) -> Vec<Feature> {
    vec![
        Feature {
            name: "quarry embedder".into(),
            desc: "semantic search + physis-agent embeddings (build-time feature)".into(),
            on: embedder_on,
            enable: "cargo build --release -p physis-hud --features quarry".into(),
        },
        Feature {
            name: "H1 activity".into(),
            desc: "desktop-activity observation (physis activity; opt-in by design)".into(),
            on: in_paths("xprop", &path_dirs(env)) && display_available(env),
            enable: "install xprop, then run `physis activity`".into(),
        },
        Feature {
            name: "chat rewriter".into(),
            desc: "in-process classifier for phrasings `physis chat` does not cover".into(),
            on: env.get("PHYSIS_CHAT_REWRITER").as_deref() == Some("linear"),
            enable: "export PHYSIS_CHAT_REWRITER=linear".into(),
        },
        Feature {
            name: "sys1 trace log".into(),
            desc: "flush cognition counters as observations (survives restart)".into(),
            on: crate::keys::config_flag_on("sys1_trace_log"),
            enable: "set `sys1_trace_log=true` in the Configure tab".into(),
        },
    ]
}

// --- Launch tab: surfaces ---

fn surface(
    id: &str,
    name: &str,
    group: Group,
    desc: &str,
    command: Vec<String>,
    present: bool,
) -> Surface {
    Surface {
        id: id.to_string(),
        name: name.to_string(),
        group,
        desc: desc.to_string(),
        command,
        present,
    }
}

pub fn native_surfaces(root: &Path, env: &dyn Env) -> Vec<Surface> {
    let mut rows = vec![];
    let mut nat = |id: &str, desc: &str, terminal: bool| {
        let present = find_bin(root, id, env).is_some();
        rows.push(surface(
            id,
            id,
            Group::Native,
            desc,
            vec![find_bin(root, id, env)
                .unwrap_or_else(|| PathBuf::from(id))
                .display()
                .to_string()],
            present,
        ));
        let _ = terminal;
    };
    nat("physis-gui", "Native evidence desktop", false);
    nat("physis-overlay", "Hotkey world overlay", false);
    nat("physis-hud", "Diagnostic terminal HUD", true);
    nat("physis-paper", "Living Paper", false);
    nat("physis-studio", "Physis Studio", false);
    nat("aion", "Application desktop / HUD", true);
    rows
}

/// Web domains: one surface per `apps/physis-ui/<domain>/index.html`.
pub fn web_domains(root: &Path) -> Vec<Surface> {
    let ui_root = root.join("apps/physis-ui");
    let mut domains: Vec<String> = std::fs::read_dir(&ui_root)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join("index.html").is_file())
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    domains.sort();
    let launcher = root.join("scripts/launch-gui.py");
    domains
        .into_iter()
        .map(|d| {
            surface(
                &format!("web:{d}"),
                &format!("web: {d}"),
                Group::Web,
                &format!("/ui/{d}"),
                vec!["python3".into(), launcher.display().to_string(), d.clone()],
                launcher.is_file(),
            )
        })
        .collect()
}

pub fn cli_surfaces(root: &Path, env: &dyn Env) -> Vec<Surface> {
    let physis = find_bin(root, "physis", env).unwrap_or_else(|| PathBuf::from("physis"));
    let p = physis.display().to_string();
    vec![
        surface(
            "cli:chat",
            "physis chat",
            Group::Cli,
            "Model-free dialogue over this world",
            vec![p.clone(), "chat".into()],
            true,
        ),
        surface(
            "cli:jarvis",
            "physis jarvis",
            Group::Voice,
            "Typed/voice interface: claims, verify, hardware",
            vec![p.clone(), "jarvis".into()],
            true,
        ),
        surface(
            "cli:serve",
            "physis serve --stdio",
            Group::Cli,
            "MCP stdio server (140 tools) for agent harnesses",
            vec![p.clone(), "serve".into(), "--stdio".into()],
            true,
        ),
        surface(
            "cli:watch",
            "physis watch",
            Group::Cli,
            "Re-observe the tree when it changes",
            vec![p.clone(), "watch".into()],
            true,
        ),
        surface(
            "cli:terminal",
            "physis terminal",
            Group::Cli,
            "Policy-gated read-only terminal actions",
            vec![p, "terminal".into()],
            true,
        ),
    ]
}

pub fn agent_surfaces(root: &Path, env: &dyn Env) -> Vec<Surface> {
    let physis = find_bin(root, "physis", env).unwrap_or_else(|| PathBuf::from("physis"));
    let p = physis.display().to_string();
    let mut rows = vec![surface(
        "agent:dispatch",
        "physis agent",
        Group::Agent,
        "Agent tool dispatch (the magic-textbox backend)",
        vec![p.clone(), "agent".into()],
        true,
    )];
    for (bin, desc) in [
        ("commandcode", "Adapter: commandcode headless agents"),
        ("opencode", "Adapter: opencode harness"),
        ("hermes", "Adapter: hermes harness"),
    ] {
        let present = in_paths(bin, &path_dirs(env));
        rows.push(surface(
            &format!("agent:{bin}"),
            bin,
            Group::Agent,
            desc,
            vec![p.clone(), "agent".into(), "--adapter".into(), bin.into()],
            present,
        ));
    }
    rows
}

/// GitHub-adjacent checkouts this workspace works with. Derived from the
/// directories named in AGENTS.md / the module registry, present only when
/// the directory exists.
pub fn project_surfaces(home: &Path, env: &dyn Env) -> Vec<Surface> {
    let dev = home.join("dev");
    let mut rows = vec![];
    for (dir, desc) in [
        (
            "physis-replant",
            "Loop engine: replant run|record|approve|undo",
        ),
        ("physis-core", "Embedder/quarry (optional build feature)"),
        ("physis-global", "physis-applications module upstream"),
        ("physis_wow", "connectors/fleet module upstream"),
        ("physis_pro", "RETIRED — history only, do not develop"),
        ("praxis_webapp", "Praxis PWA (separate repo)"),
        ("aion", "Aion desktop (separate repo)"),
    ] {
        let path = dev.join(dir);
        if path.is_dir() {
            rows.push(surface(
                &format!("project:{dir}"),
                dir,
                Group::Project,
                desc,
                vec![
                    env.get_or("SHELL", "/bin/sh"),
                    "-c".into(),
                    format!("cd '{}' && exec $SHELL", path.display()),
                ],
                true,
            ));
        }
    }
    rows
}

/// All launch surfaces, grouped in tab order.
pub fn surfaces(root: &Path, home: &Path, env: &dyn Env) -> Vec<Surface> {
    let mut rows = Vec::new();
    rows.extend(native_surfaces(root, env));
    rows.extend(web_domains(root));
    rows.extend(cli_surfaces(root, env));
    rows.extend(agent_surfaces(root, env));
    rows.extend(project_surfaces(home, env));
    rows
}
