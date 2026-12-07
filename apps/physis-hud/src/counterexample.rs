//! D3 counterexample card (T4): the graph says it still
//! fits, the executed test says it is wrong.
//!
//! A counterexample is the smallest honest refutation: a
//! structural check that PASSES beside a behavioral check
//! that FAILS, with stable links from the failed check to
//! its source, its assertion, the observed wrong value,
//! and the repair action. Links are canonical ids
//! (`file:`, `symbol:`), not line numbers, so they stay
//! valid across edits.

/// One check's verdict.
#[derive(serde::Deserialize, serde::Serialize, Clone)]
pub struct CheckResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// The counterexample card.
#[derive(serde::Deserialize, serde::Serialize, Clone)]
pub struct Counterexample {
    pub task: String,
    pub structural: CheckResult,
    pub behavioral: CheckResult,
    /// Canonical source link (`file:<path>` or
    /// `symbol:<path>::<name>`).
    pub source: String,
    /// The failing assertion, verbatim.
    pub assertion: String,
    /// The value the assertion expected.
    pub expected: String,
    /// The wrong value the run observed.
    pub observed: String,
    /// Repair action: what to change, which check to rerun.
    pub repair: String,
}

impl Counterexample {
    /// Render the card. The verdict line puts both checks
    /// side by side; the body carries the failed check's
    /// stable links. Long lines truncate to `w`.
    pub fn render(&self, w: u16) -> String {
        let w = w.max(40) as usize;
        let mut out = String::new();
        out.push_str("◈ counterexample — the graph says it still fits; the executed test says it is wrong\n\n");
        out.push_str(&format!("task: \"{}\"\n", clip(&self.task, w)));
        out.push_str(&format!(
            "structural {} · behavioral {}\n\n",
            verdict(&self.structural.passed),
            verdict(&self.behavioral.passed)
        ));
        out.push_str(&format!(
            "structural: {} — {}\n",
            clip(&self.structural.name, w),
            verdict(&self.structural.passed)
        ));
        out.push_str(&format!("  {}\n", clip(&self.structural.detail, w)));
        out.push_str(&format!(
            "behavioral: {} — {}\n",
            clip(&self.behavioral.name, w),
            verdict(&self.behavioral.passed)
        ));
        out.push_str(&format!("  source:    {}\n", clip(&self.source, w)));
        out.push_str(&format!("  assertion: {}\n", clip(&self.assertion, w)));
        out.push_str(&format!("  expected:  {}\n", clip(&self.expected, w)));
        out.push_str(&format!("  observed:  {}\n", clip(&self.observed, w)));
        out.push_str(&format!("\nrepair: {}\n", clip(&self.repair, w)));
        out
    }
}

fn verdict(passed: &bool) -> &'static str {
    if *passed {
        "PASS"
    } else {
        "FAIL"
    }
}

fn clip(s: &str, w: usize) -> String {
    let mut out = String::new();
    for line in s.lines() {
        if out.is_empty() {
            out.push_str(&format!("{:width$}", line, width = w));
            let trimmed = out.trim_end().to_string();
            out = trimmed;
        } else {
            out.push_str(&format!(" / {}", line));
        }
    }
    if out.chars().count() > w {
        out.truncate(w);
        out.push('…');
    }
    out
}
