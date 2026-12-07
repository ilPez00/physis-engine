//! physis-gui — the native GUI surface.
//!
//! A client of the runtime APIs, like physis-hud and physis-cli: it opens the
//! world through `physis_runtime::Runtime` and renders it with egui/eframe.
//! The same data, a different chrome.

use std::path::PathBuf;

pub mod agent;
pub mod app;
pub mod canvas;
pub mod command;
pub mod engine;
pub mod frame_log;
pub mod graph;
pub mod highlight;
pub mod hotkeys;
pub mod intent;
mod keymap;
pub mod navigator;
pub mod overlay;
pub mod palette;
pub mod persist;
pub mod pty;
pub mod receipts;
pub mod semantics;
pub mod session;
mod shell;
pub mod theme;
pub mod views;
pub mod workspace;
pub mod world;

pub use app::GuiApp;
pub use command::{Command, CommandOutcome};
pub use overlay::{OverlayApp, OverlayShell, OverlayState};

/// CLI arguments for the GUI.
#[derive(clap::Parser, Debug, Clone)]
#[command(name = "physis-gui", version, about = "Physis-next native GUI")]
pub struct Cli {
    /// Tree to open as the world (default: $HOME).
    #[arg(long, default_value = ".")]
    pub path: PathBuf,

    /// Show a borderless, always-on-top quick view of the shared workspace.
    /// Its global shortcut is configurable in Settings, independently of app shortcuts.
    #[arg(long)]
    pub overlay: bool,

    /// With `--overlay`: re-observe the world every N seconds (default 5 when
    /// the flag is given without a value) and pulse the nodes a delta touched.
    #[arg(long, value_name = "SECS", num_args = 0..=1, default_missing_value = "5")]
    pub watch: Option<u64>,

    /// With `--overlay`: pin the overlay so Esc cannot dismiss it (Super+Space
    /// still toggles). Makes the machine impossible to accidentally close.
    #[arg(long)]
    pub pin: bool,

    /// Open the semantic Field tab directly (advanced mode).
    #[arg(long)]
    pub field: bool,

    /// Open the World canvas with the activation overlay enabled.
    #[arg(long)]
    pub field_world: bool,

    /// Open the Living Paper tab.
    #[arg(long)]
    pub paper: bool,

    /// Select a canonical object id after the world loads (shared ?object link).
    #[arg(long, value_name = "ID")]
    pub select: Option<String>,

    /// Open the workbench shell: a horizontal ribbon over the existing views,
    /// with the selection-bound packet dock. Additive; no default changes.
    #[arg(long)]
    pub workbench: bool,

    /// Mount a saved workspace document (`workspace:<id>`) at launch: the W4
    /// gate, so a pane tree edited and saved in the workbench is what this GUI
    /// opens. Opens the Lens tab; a missing or refused document is reported
    /// there, never replaced by a made-up layout.
    #[arg(long, value_name = "ID")]
    pub workspace: Option<String>,
}

#[cfg(test)]
mod tests_demo1;

#[cfg(test)]
mod tests {
    use physis_runtime::Runtime;

    /// Loading a tree must never crash, even when it has never been observed
    /// (the snapshot is then empty). The GUI must render an empty world
    /// honestly rather than fail to open.
    #[test]
    fn load_never_crashes_on_unobserved_tree() {
        // Hermetic: the shared temp dir is never empty (/tmp/opencode exists),
        // so loading it is an ambient-state assertion. Use a private empty dir.
        let root = std::env::temp_dir().join(format!("physis-gui-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create empty dir");
        let rt = Runtime::load(&root).expect("empty dir loads");
        assert_eq!(rt.snap.observations.len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod object_link_tests {
    use super::Cli;
    use clap::Parser;

    #[test]
    fn object_link_flag_parses_a_canonical_id() {
        let cli = Cli::try_parse_from(["physis-gui", "--select", "file:main.py"]).unwrap();
        assert_eq!(cli.select.as_deref(), Some("file:main.py"));
    }

    #[test]
    fn object_link_flag_is_optional() {
        let cli = Cli::try_parse_from(["physis-gui"]).unwrap();
        assert_eq!(cli.select, None);
    }
}
