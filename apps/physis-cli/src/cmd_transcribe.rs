//! `physis transcribe` — local whisper.cpp over existing audio files, recording
//! the text as ordinary `doc:{rel}::transcript` evidence in this tree's
//! observation log. Same privacy contract as the microphone path: fixed argv,
//! no network, no cloud STT. Store writes live in `physis_interface` so the CLI
//! surface does not reach into the store crate (cost-center ceiling).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use physis_interface::{record_transcript, record_transcript_failure, transcribe_file};
use serde_json::json;

use crate::render::emit;

pub struct Options<'a> {
    pub files: Vec<PathBuf>,
    pub root: &'a Path,
    pub model: Option<&'a Path>,
    /// Record again even when this file already has a transcript observation.
    pub redo: bool,
    pub json_output: bool,
}

pub fn cmd_transcribe(
    Options {
        files,
        root,
        model,
        redo,
        json_output,
    }: Options<'_>,
) -> Result<()> {
    let root = root
        .canonicalize()
        .context("workspace directory not found")?;
    let mut transcribed: Vec<serde_json::Value> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut failed: Vec<serde_json::Value> = Vec::new();
    let mut human = Vec::new();

    for path in &files {
        let abs = match path.canonicalize() {
            Ok(a) => a,
            Err(e) => {
                failed.push(json!({"path": path.display().to_string(), "error": e.to_string()}));
                human.push(format!("FAILED {}: {e}", path.display()));
                continue;
            }
        };
        let rel = abs
            .strip_prefix(&root)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| {
                abs.file_name()
                    .map(|n| n.display().to_string())
                    .unwrap_or_else(|| abs.display().to_string())
            });

        match transcribe_file(&abs, model) {
            Ok((raw, model_label)) => {
                let recorded = record_transcript(&root, &rel, &raw, &model_label, redo)?;
                if recorded.is_empty() {
                    skipped.push(rel.clone());
                    human.push(format!("already recorded: {rel} (use --redo)"));
                } else {
                    let subjects: Vec<&str> = recorded.iter().map(|o| o.subject.as_str()).collect();
                    let first = subjects.first().copied().unwrap_or("");
                    transcribed.push(json!({
                        "path": abs.display().to_string(),
                        "rel": rel,
                        "model": model_label,
                        "subjects": subjects,
                    }));
                    human.push(format!(
                        "transcribed {rel} → {} observation(s), first {first}",
                        recorded.len()
                    ));
                }
            }
            Err(e) => {
                record_transcript_failure(&root, &rel, &e.to_string())?;
                failed.push(json!({"rel": rel, "error": e.to_string()}));
                human.push(format!("FAILED {rel}: {e}"));
            }
        }
    }

    emit(
        json_output,
        &json!({
            "transcribed": transcribed,
            "skipped": skipped,
            "failed": failed,
            "model": model.map(|m| m.display().to_string()),
        }),
        &human.join("\n"),
    );
    // A repeat run that only skipped is a success (idempotent); a run where
    // every file failed is the error case.
    if !transcribed.is_empty() {
        return Ok(());
    }
    if skipped.is_empty() {
        bail!("no file was transcribed");
    }
    Ok(())
}
