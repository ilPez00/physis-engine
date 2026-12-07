//! Local OCR bridge: rasterise the ink, hand the bitmap to a real recogniser,
//! and keep the transcript as a separate layer.
//!
//! There is no OCR engine in this repository and no model weights are bundled.
//! The bridge runs an external command that must already be installed
//! (`PHYSIS_OCR_CMD`, default `~/.local/bin/physis-ocr`, the RapidOCR wrapper).
//! When it is missing, OCR **abstains** with a reason instead of guessing.

use std::path::{Path, PathBuf};
use std::process::Command;

use physis_config::env::Env;
use serde::{Deserialize, Serialize};

use crate::{raster, Bbox, Page};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub confidence: f32,
    /// Anchored back into page coordinates.
    pub bbox: Bbox,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcription {
    pub engine: String,
    /// Reading-order text, joined from the words.
    pub text: String,
    pub words: Vec<OcrWord>,
}

#[derive(Deserialize)]
struct EngineReply {
    #[serde(default)]
    engine: String,
    #[serde(default)]
    words: Vec<EngineWord>,
}

#[derive(Deserialize)]
struct EngineWord {
    text: String,
    #[serde(default)]
    confidence: f32,
    #[serde(default)]
    bbox: [f32; 4],
}

/// Resolve the recogniser command: explicit env var, else the installed wrapper.
pub fn engine_command(env: &dyn Env) -> Option<PathBuf> {
    if let Some(cmd) = env.get_raw("PHYSIS_OCR_CMD") {
        let p = PathBuf::from(cmd);
        return p.is_file().then_some(p);
    }
    let home = env.get_raw("HOME")?;
    let p = Path::new(&home).join(".local/bin/physis-ocr");
    p.is_file().then_some(p)
}

/// Engine mode requested by the operator (`PHYSIS_OCR_ENGINE`), if any.
///
/// `auto` is the bridge's own default, so an unset or unknown value simply
/// leaves the choice to the engine.
pub fn engine_mode(env: &dyn Env) -> Option<String> {
    match env.get("PHYSIS_OCR_ENGINE")?.trim() {
        m @ ("handwriting" | "document") => Some(m.to_string()),
        _ => None,
    }
}

/// Run the configured recogniser over the page ink.
///
/// Returns `Err` (abstention) when no engine is installed, when the engine
/// fails, or when it returns nothing readable.
pub fn transcribe(page: &Page, env: &dyn Env) -> anyhow::Result<Transcription> {
    anyhow::ensure!(!page.strokes.is_empty(), "nothing written to read");
    let engine = engine_command(env).ok_or_else(|| {
        anyhow::anyhow!(
            "no OCR engine installed (set PHYSIS_OCR_CMD or install ~/.local/bin/physis-ocr)"
        )
    })?;
    run_with(page, &engine, engine_mode(env).as_deref())
}

/// Run a specific recogniser over the page ink.
pub fn run(page: &Page, engine: &Path) -> anyhow::Result<Transcription> {
    run_with(page, engine, None)
}

/// Run a specific recogniser, asking for a specific engine mode when given.
pub fn run_with(page: &Page, engine: &Path, mode: Option<&str>) -> anyhow::Result<Transcription> {
    anyhow::ensure!(!page.strokes.is_empty(), "nothing written to read");
    let raster = raster::render(page, 2.0)?;

    let tmp = std::env::temp_dir().join(format!(
        "physis-paper-ocr-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&tmp, &raster.png)?;
    let mut cmd = Command::new(engine);
    cmd.arg(&tmp);
    if let Some(mode) = mode {
        cmd.arg("--engine").arg(mode);
    }
    let output = cmd.output();
    let _ = std::fs::remove_file(&tmp);
    let output = output.map_err(|e| anyhow::anyhow!("cannot run {}: {e}", engine.display()))?;
    anyhow::ensure!(
        output.status.success(),
        "{} exited with {}: {}",
        engine.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );

    let reply: EngineReply = serde_json::from_slice(&output.stdout)
        .map_err(|e| anyhow::anyhow!("{} did not return engine JSON: {e}", engine.display()))?;
    let mut words: Vec<OcrWord> = reply
        .words
        .into_iter()
        .filter(|w| !w.text.trim().is_empty())
        .map(|w| {
            let (x0, y0) = raster.to_page(w.bbox[0], w.bbox[1]);
            let (x1, y1) = raster.to_page(w.bbox[2], w.bbox[3]);
            OcrWord {
                text: w.text.trim().to_string(),
                confidence: w.confidence.clamp(0.0, 1.0),
                bbox: Bbox {
                    min_x: x0,
                    min_y: y0,
                    max_x: x1,
                    max_y: y1,
                },
            }
        })
        .collect();
    anyhow::ensure!(!words.is_empty(), "the recogniser found no readable text");
    words.sort_by(|a, b| {
        a.bbox
            .min_y
            .partial_cmp(&b.bbox.min_y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.bbox
                    .min_x
                    .partial_cmp(&b.bbox.min_x)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let text = words
        .iter()
        .map(|w| w.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(Transcription {
        engine: if reply.engine.is_empty() {
            engine
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            reply.engine
        },
        text,
        words,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_dir(script: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "physis-ocr-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake-ocr");
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn parses_engine_json_and_anchors_boxes() {
        let engine = engine_dir(
            "#!/bin/sh\necho '{\"engine\":\"fake-ocr 1\",\"words\":[{\"text\":\"2+2=5\",\"confidence\":0.9,\"bbox\":[12,12,220,120]}]}'\n",
        );
        let page = crate::demo_page();
        let t = run(&page, &engine).expect("transcription");
        assert_eq!(t.engine, "fake-ocr 1");
        assert_eq!(t.text, "2+2=5");
        assert_eq!(t.words.len(), 1);
        assert!(t.words[0].bbox.min_x < 60.0 && t.words[0].bbox.max_x > 60.0);
        let _ = std::fs::remove_dir_all(engine.parent().unwrap());
    }

    #[test]
    fn engine_resolution_uses_the_injected_environment() {
        let dir = std::env::temp_dir().join(format!("physis-ocr-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("engine");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        let env = physis_config::env::from_pairs([
            ("PHYSIS_OCR_CMD", bin.to_str().unwrap()),
            ("HOME", dir.to_str().unwrap()),
        ]);
        assert_eq!(engine_command(&env), Some(bin.clone()));
        let none = physis_config::env::from_pairs([("HOME", "/nonexistent")]);
        assert_eq!(engine_command(&none), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_mode_is_forwarded_to_the_bridge() {
        let seen = std::env::temp_dir().join(format!("physis-ocr-args-{}", std::process::id()));
        let _ = std::fs::remove_file(&seen);
        let engine = engine_dir(&format!(
            "#!/bin/sh\nprintf '%s' \"$*\" > {}\necho '{{\"engine\":\"x\",\"words\":[{{\"text\":\"ok\",\"confidence\":1,\"bbox\":[0,0,1,1]}}]}}'\n",
            seen.display()
        ));
        let page = crate::demo_page();
        run_with(&page, &engine, Some("handwriting")).expect("run");
        let args = std::fs::read_to_string(&seen).unwrap();
        assert!(args.contains("--engine handwriting"), "got args: {args}");
        let _ = std::fs::remove_file(&seen);
        let _ = std::fs::remove_dir_all(engine.parent().unwrap());
    }

    #[test]
    fn engine_mode_comes_from_the_injected_environment() {
        let env = physis_config::env::from_pairs([("PHYSIS_OCR_ENGINE", "handwriting")]);
        assert_eq!(engine_mode(&env).as_deref(), Some("handwriting"));
        let unknown = physis_config::env::from_pairs([("PHYSIS_OCR_ENGINE", "magic")]);
        assert_eq!(engine_mode(&unknown), None);
    }

    #[test]
    fn failing_engine_is_an_abstention() {
        let engine = engine_dir("#!/bin/sh\nexit 3\n");
        let page = crate::demo_page();
        let err = run(&page, &engine).unwrap_err().to_string();
        assert!(err.contains("exit status: 3"), "got: {err}");
        let _ = std::fs::remove_dir_all(engine.parent().unwrap());
    }

    #[test]
    fn empty_engine_reply_is_an_abstention() {
        let engine = engine_dir("#!/bin/sh\necho '{\"words\":[]}'\n");
        let page = crate::demo_page();
        let err = run(&page, &engine).unwrap_err().to_string();
        assert!(err.contains("no readable text"), "got: {err}");
        let _ = std::fs::remove_dir_all(engine.parent().unwrap());
    }
}
