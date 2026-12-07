//! Opt-in frame-time log for the interface benchmark.
//!
//! No effect unless `PHYSIS_GUI_FRAME_LOG` names a file. Samples are the CPU
//! time spent inside one `GuiApp::ui` call (wall clock, including painting),
//! after a short warmup; the file is rewritten every 120 samples so a killed
//! process still leaves evidence. This is a measurement hook, not a product
//! feature: the normal path is one `if let` per frame and no I/O.

use std::path::PathBuf;

use physis_config::env::Env;

pub struct FrameLog {
    path: PathBuf,
    samples: Vec<f32>,
    seen: u64,
    warmup: u64,
}

impl FrameLog {
    /// Read the opt-in path through the injected environment provider: library
    /// code must not touch process-global state directly.
    pub fn from_env(env: &dyn Env) -> Option<Self> {
        let path = env.get("PHYSIS_GUI_FRAME_LOG")?;
        Some(Self {
            path: path.into(),
            samples: Vec::new(),
            seen: 0,
            warmup: 30,
        })
    }

    pub fn tick(&mut self, dt_secs: f32) {
        self.seen += 1;
        if self.seen <= self.warmup || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        self.samples.push(dt_secs * 1000.0);
        if self.samples.len().is_multiple_of(120) {
            self.flush();
        }
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.seen = 0;
    }

    pub fn flush(&self) {
        if self.samples.is_empty() {
            return;
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        let at = |p: f32| sorted[((n.saturating_sub(1)) as f32 * p).round() as usize];
        let mean = sorted.iter().sum::<f32>() / n as f32;
        let text = format!(
            "samples {n}\nmedian_ms {:.2}\nmean_ms {:.2}\np95_ms {:.2}\nmax_ms {:.2}\nmin_ms {:.2}\n",
            at(0.50),
            mean,
            at(0.95),
            sorted[n - 1],
            sorted[0],
        );
        let _ = std::fs::write(&self.path, text);
    }
}
