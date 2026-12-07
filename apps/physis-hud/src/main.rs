//! Binary entry point. Everything else lives in the library (`physis_hud`),
//! so the modules are testable and reusable without going through the TUI.
//!
//! This file only parses arguments and dispatches; it declares no modules of
//! its own, because a second copy compiled into the binary would mean the
//! tests exercised something the shipped binary never runs.

use anyhow::Result;
use clap::Parser;

use physis_hud::app::{modules_snapshot, settings_snapshot, setup_report};
use physis_hud::{interview_view, Cli};

fn main() -> Result<()> {
    let cli = Cli::parse();
    // Store-free snapshots (no workspace load needed).
    if cli.snapshot && cli.view == "modules" {
        print!("{}", modules_snapshot());
        return Ok(());
    }
    if cli.snapshot && cli.view == "settings" {
        print!("{}", settings_snapshot(&cli.path));
        return Ok(());
    }
    // Interview corpus snapshots are store-free: they read the `.prim` corpus
    // only, so `--snapshot --view=cheat:rust` works in a bare checkout and is
    // cheap in CI. Formats: `interview`, `cheat[:track]`, `prim:<id>`,
    // `q:<question>`, `arch:<problem>`, `quiz:<track>`.
    if cli.snapshot {
        if let Some(view) = interview_view(&cli.path, &cli.view) {
            match view {
                Ok(text) => {
                    print!("{text}");
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("interview view: {e}");
                    std::process::exit(2);
                }
            }
        }
    }
    if cli.setup {
        print!("{}", setup_report(&cli.path));
        return Ok(());
    }
    let mut hud = physis_hud::Hud::load_with_select(&cli.path, cli.query, cli.select)?;
    hud.set_workbench(cli.workbench);
    if cli.snapshot {
        hud.snapshot(&cli.view)?;
        return Ok(());
    }
    hud.run()
}
