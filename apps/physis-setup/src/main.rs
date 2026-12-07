//! Argument parsing and dispatch. Everything else lives in the library so the
//! pure logic is testable without a terminal.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use physis_config::env::{Env, SystemEnv};
use physis_setup::{desktop, discover, keys, ui};

#[derive(Parser)]
#[command(about = "Physis-next installer, launcher and configurator (TUI)")]
struct Cli {
    /// Workspace root to observe and configure
    #[arg(long, default_value = ".")]
    path: PathBuf,
    /// Print requirements, features and launch surfaces, then exit
    #[arg(long)]
    list: bool,
    /// With --list: machine-readable JSON
    #[arg(long)]
    json: bool,
    /// Launch one surface by id (see --list) without starting the TUI
    #[arg(long)]
    launch: Option<String>,
    /// Write XDG desktop entries (setup TUI + present native GUIs), then exit
    #[arg(long)]
    install_desktop: bool,
    /// Web bind address for a remote client (HOST:PORT), e.g. this host's
    /// tailnet IP when you browse from another machine
    #[arg(long)]
    addr: Option<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = cli.path.canonicalize().unwrap_or(cli.path.clone());
    let env = SystemEnv;

    if let Some(id) = &cli.launch {
        let surf = discover::surfaces(&root, &home(&env), &env)
            .into_iter()
            .find(|s| s.id == *id)
            .ok_or_else(|| anyhow::anyhow!("unknown surface id: {id} (see --list)"))?;
        if !surf.present {
            anyhow::bail!("{}: not built/installed", surf.name);
        }
        let mut argv = surf.command.clone();
        let mut envs: Vec<(String, String)> = vec![];
        if surf.group == discover::Group::Web {
            if let Some(addr) = &cli.addr {
                argv.push("--addr".into());
                argv.push(addr.clone());
            }
            if !discover::display_available(&env) {
                envs.push(("PHYSIS_NO_BROWSER".into(), "1".into()));
            }
            let domain = surf.id.strip_prefix("web:").unwrap_or(&surf.id);
            let bound = cli.addr.clone().unwrap_or_else(|| "127.0.0.1:8787".into());
            println!("open http://{bound}/ui/{domain} on your client");
        }
        let out = ui::run_inherited(&root, &argv, &envs);
        println!("{out}");
        return Ok(());
    }

    if cli.list {
        print_list(&root, cli.json, &env);
        return Ok(());
    }

    if cli.install_desktop {
        let self_bin = std::env::current_exe()?;
        for p in desktop::install(&root, &self_bin, &env)? {
            println!("Wrote {}", p.display());
        }
        return Ok(());
    }

    let mut app = ui::App::load(&root, &env, cli.addr.clone())?;
    ui::run(&mut app)
}

fn home(env: &dyn Env) -> PathBuf {
    env.get_raw("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn print_list(root: &std::path::Path, json: bool, env: &dyn Env) {
    let reqs = discover::requirements(root, env);
    let feats = discover::features(keys::embedder_on(root, env), env);
    let surfs = discover::surfaces(root, &home(env), env);
    let env_text = std::fs::read_to_string(keys::env_path(env)).unwrap_or_default();
    let providers: Vec<_> = std::fs::read_to_string(keys::settings_path(env))
        .map(|s| keys::providers(&s))
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            serde_json::json!({
                "name": p.name, "endpoint": p.endpoint, "model": p.model,
                "key_env": p.key_env, "key_set": keys::env_file_get(&env_text, &p.key_env).is_some()
            })
        })
        .collect();

    if json {
        let doc = serde_json::json!({
            "requirements": reqs.iter().map(|r| serde_json::json!({
                "name": r.name, "present": r.present, "install": r.install, "needs_root": r.needs_root
            })).collect::<Vec<_>>(),
            "features": feats.iter().map(|f| serde_json::json!({
                "name": f.name, "on": f.on, "enable": f.enable
            })).collect::<Vec<_>>(),
            "surfaces": surfs.iter().map(|s| serde_json::json!({
                "id": s.id, "group": s.group.label(), "present": s.present, "command": s.command
            })).collect::<Vec<_>>(),
            "providers": providers,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap());
        return;
    }

    for r in &reqs {
        println!(
            "{:>3}  {:<12} {}",
            if r.present { "✓" } else { "✗" },
            r.name,
            r.desc
        );
    }
    for f in &feats {
        println!(
            "{:>3}  {:<12} {} (enable: {})",
            if f.on { "✓" } else { "·" },
            f.name,
            f.desc,
            f.enable
        );
    }
    for p in &providers {
        println!(
            "{:>3}  {:<12} {} ({})",
            if p["key_set"].as_bool().unwrap_or(false) {
                "✓"
            } else {
                "✗"
            },
            p["key_env"].as_str().unwrap_or(""),
            p["name"].as_str().unwrap_or(""),
            p["model"].as_str().unwrap_or("")
        );
    }
    println!();
    for s in &surfs {
        println!(
            "{:>3}  {:<24} {}",
            if s.present { "✓" } else { "✗" },
            s.id,
            s.command.join(" ")
        );
    }
}
