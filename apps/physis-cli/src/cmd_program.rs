use std::io::Read;
use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Subcommand;
use physis_discover::DiscoverConfig;
use physis_runtime::program::ProgramArtifact;

use crate::render::emit;

#[derive(Subcommand)]
pub enum ProgramCmd {
    /// Compile instruction once and emit executable JSON IR.
    Compile {
        instruction: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Validate a stored IR artifact against current runtime policy and world.
    Check {
        file: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Validate, then replay stored IR through native read-only primitives.
    Run {
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn cmd_program(cmd: ProgramCmd, json: bool) -> Result<()> {
    match cmd {
        ProgramCmd::Compile { instruction, path } => {
            let (rt, found) = physis_runtime::Runtime::observe(&path, &DiscoverConfig::default())?;
            let artifact = ProgramArtifact::compile(&instruction, &rt)?;
            if artifact.world_binding.is_some() && found.truncated {
                bail!("discovery incomplete; cannot bind program to this world");
            }
            let output = artifact.to_json()?;
            if json {
                println!("{output}");
            } else {
                print!("{output}");
            }
        }
        ProgramCmd::Check { file, path } => {
            let artifact = read_artifact(&file)?;
            let rt = fresh_runtime(&path, artifact.world_binding.is_some())?;
            artifact.validate(&rt, path.to_str().unwrap_or("."))?;
            emit(
                json,
                &serde_json::json!({"checks_passed":true,"steps":artifact.program.steps.len(),"model_calls":0,"interpretation":"structural checks passed; not proof"}),
                "program checks passed; native; not proof; model_calls=0\n",
            )
        }
        ProgramCmd::Run {
            file,
            dry_run,
            path,
        } => {
            let artifact = read_artifact(&file)?;
            let rt = fresh_runtime(&path, artifact.world_binding.is_some())?;
            artifact.validate(&rt, path.to_str().unwrap_or("."))?;
            if dry_run {
                emit(
                    json,
                    &serde_json::json!({"checks_passed":true,"dry_run":true,"steps":artifact.program.steps,"model_calls":0,"interpretation":"validated stored IR; no model calls; not proof"}),
                    "program checks passed; dry-run; native plan only; not proof; model_calls=0\n",
                )
            } else {
                let outcomes = artifact.execute(&rt, path.to_str().unwrap_or("."))?;
                let mut text =
                    String::from("native read-only outcomes; observed, not proof; model_calls=0\n");
                for (index, outcome) in outcomes.iter().enumerate() {
                    let id = &artifact.program.steps[index].primitive_id;
                    text.push_str(&format!("{}: {} [{}]\n", index + 1, id, outcome.backend));
                    for value in &outcome.values {
                        text.push_str(&format!("  value: {value}\n"));
                    }
                    for note in &outcome.notes {
                        text.push_str(&format!("  note: {note}\n"));
                    }
                }
                emit(
                    json,
                    &serde_json::json!({"status":"observed","backend":"native","model_calls":0,"interpretation":"stored IR replay; observed outcomes; not proof","outcomes":outcomes}),
                    &text,
                )
            }
        }
    }
    Ok(())
}

fn read_artifact(path: &std::path::Path) -> Result<ProgramArtifact> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        bail!("IR input must be a regular non-symlink file");
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take((physis_runtime::program::MAX_IR_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ProgramArtifact::from_json(&bytes)
}

fn fresh_runtime(path: &std::path::Path, graph: bool) -> Result<physis_runtime::Runtime> {
    if graph {
        let (rt, found) = physis_runtime::Runtime::observe(path, &DiscoverConfig::default())?;
        if found.truncated {
            bail!("discovery incomplete; cannot validate graph program");
        }
        Ok(rt)
    } else {
        Ok(physis_runtime::Runtime::load(path)?)
    }
}
