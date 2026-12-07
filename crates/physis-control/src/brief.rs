//! One deterministic operator brief, shared by the CLI, the HUD and MCP.
//!
//! The priority is one rule everywhere: blocker > failing finding > failing
//! gate > no action. `sessions`/`aos` are read through the same adapters as
//! `control status`; nothing here writes or calls a model.

use std::path::Path;

use serde::Serialize;

use crate::aoe::{read_aoe_sessions, AoeView};
use crate::aos::{default_root, read_aos, AosView};
use crate::lab::{read_lab, Lab};
use crate::{build_status, Status};

#[derive(Debug, Serialize)]
pub struct Brief {
    pub status: Status,
    pub lab: Lab,
    pub aoe: AoeView,
    pub aos: AosView,
    pub next: String,
}

/// The one next-action rule. A record without a session/goal is never used to
/// invent an attribution; the rule only points at the evidence it has.
pub fn next_action(status: &Status, lab: &Lab) -> String {
    if let Some(blocker) = status.blockers.first() {
        return format!("resolve blocker `{blocker}`");
    }
    if let Some(failure) = lab.newest.iter().find(|finding| finding.exit_code != 0) {
        return format!(
            "inspect failing finding `{}` (exit {})",
            failure.id, failure.exit_code
        );
    }
    if status.verdicts.fail > 0 {
        return "inspect the failing gate receipt".to_string();
    }
    "no action recorded".to_string()
}

pub fn build(root: &Path, aoe_bin: &str) -> Brief {
    let status = build_status(root, 8);
    let lab = read_lab(root, 0);
    let aoe = read_aoe_sessions(Path::new(aoe_bin));
    let aos = read_aos(&default_root(&physis_config::env::system()));
    let next = next_action(&status, &lab);
    Brief {
        status,
        lab,
        aoe,
        aos,
        next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(id: &str, exit_code: i32) -> crate::lab::Finding {
        crate::lab::Finding {
            ts: "t".into(),
            id: id.into(),
            exit_code,
            duration_secs: 0.1,
            log: "log".into(),
            summary: "summary".into(),
        }
    }

    #[test]
    fn next_prefers_blocker_then_failure_then_gate() {
        let mut status = Status::default();
        let mut lab = Lab::default();

        status.blockers = vec!["gate-fmt".into()];
        lab.newest = vec![finding("exp-bad", 2)];
        assert_eq!(next_action(&status, &lab), "resolve blocker `gate-fmt`");

        status.blockers.clear();
        assert!(next_action(&status, &lab).contains("exp-bad"));

        lab.newest.clear();
        status.verdicts.fail = 1;
        assert_eq!(
            next_action(&status, &lab),
            "inspect the failing gate receipt"
        );

        status.verdicts.fail = 0;
        assert_eq!(next_action(&status, &lab), "no action recorded");
    }
}
