//! Binary entry point. Thin: parse args, build eframe native options, run GuiApp.
//! Everything else lives in the library so it is testable without the window.

use anyhow::Result;
use clap::Parser;

use physis_config::env::{self, Env};
use physis_gui::{
    session::{Request, Session, Start},
    Cli, GuiApp,
};

fn main() -> Result<()> {
    let mut cli = Cli::parse();
    cli.path = cli.path.canonicalize()?;
    anyhow::ensure!(cli.path.is_dir(), "project path must be a directory");
    let environment = env::system();
    let base = environment
        .get_raw("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            environment
                .get_raw("HOME")
                .map(|home| std::path::PathBuf::from(home).join(".cache"))
        })
        .ok_or_else(|| {
            anyhow::anyhow!("XDG_RUNTIME_DIR or HOME is required for desktop session ownership")
        })?;
    let request = Request {
        path: cli.path.clone(),
        view: if cli.paper {
            Some("Paper".into())
        } else if cli.field {
            Some("Field".into())
        } else if cli.field_world {
            Some("World".into())
        } else {
            None
        },
        overlay: cli.overlay,
        pin: cli.pin,
        watch: cli.watch,
        workbench: cli.workbench,
        select: cli.select.clone(),
    };
    let session = match Session::start(base.join("physis-desktop"), request)? {
        Start::Forwarded => return Ok(()),
        Start::Owner(session) => session,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1250.0, 820.0])
            .with_min_inner_size([700.0, 450.0])
            .with_title("Physis"),
        ..Default::default()
    };
    eframe::run_native(
        "physis-next",
        options,
        Box::new(move |cc| {
            let mut app = GuiApp::new(cc, &cli);
            app.attach_session(session, cc.egui_ctx.clone());
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
