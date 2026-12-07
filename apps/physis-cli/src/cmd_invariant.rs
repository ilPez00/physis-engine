//! `physis invariant` — discovered invariants (holdout-gated), not kernel gates.
//!
//! Two verbs, both read-only over the world:
//!
//! - `discover` reruns pattern detection and appends an observation for every
//!   pattern whose holdout backtest passed (`physis_runtime::invariants`);
//! - `list` prints what was stored, with the backtest numbers that admitted it.
//!
//! Kernel invariants (`physis verify`, the MCP `physis.invariants` tool) stay
//! separate: those are PASS/FAIL gates the runtime checks, these are claims that
//! survived a test.

use std::path::PathBuf;

use clap::Subcommand;

use crate::render::emit;

#[derive(Subcommand)]
pub enum InvariantCmd {
    /// Discover invariants from certified patterns, gated on a holdout backtest.
    Discover {
        /// Distinct-value support a series needs before it is a pattern.
        #[arg(long, default_value_t = 3)]
        support: usize,
        /// Tail values held out of the fit and required to obey it.
        #[arg(long, default_value_t = 2)]
        holdout: usize,
        /// Actor stamped on the observations.
        #[arg(long, default_value = "cli")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Re-evaluate every stored invariant against the current log.
    ///
    /// Exit codes, mirroring `gate`: 0 every claim still holds, 1 a claim
    /// broke (citations printed), 2 nothing to check or unverifiable claims —
    /// a vacuous check is not a pass.
    Check {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Retire a stored invariant by appending a withdrawal row (append-only).
    Withdraw {
        /// The claim key, as printed by `list` (`<entity>|<predicate>`).
        key: String,
        /// Why it no longer holds. Recorded with the withdrawal.
        #[arg(long)]
        note: String,
        #[arg(long, default_value = "cli")]
        actor: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// List stored invariants (append-only observation log, source `invariant`).
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn cmd_invariant(cmd: InvariantCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        InvariantCmd::Discover {
            support,
            holdout,
            actor,
            path,
        } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let mut rt = physis_runtime::Runtime::load(&root)?;
            let report = rt.discover_invariants(support, holdout, &actor)?;
            let results = &report.candidates;
            let count = |s: &str| results.iter().filter(|c| c.status == s).count();
            let mut text = format!(
                "INVARIANT DISCOVER (support={support}, holdout={holdout}, actor={actor})\n  selection: {} accepted of {} series examined\n  accepted={} unchanged={} rejected={} unsupported={} total={}\n",
                report.passed,
                report.tested,
                count("accepted"),
                count("unchanged"),
                count("rejected"),
                count("unsupported"),
                results.len()
            );
            if results.is_empty() {
                text.push_str("  (no certified patterns — observe more data or lower --support)\n");
            }
            // A single pass out of many is not a law; say so next to it.
            if report.passed == 1 && report.tested > 1 {
                text.push_str(&format!(
                    "  note: one series of {} — the band is family-scaled, but this is one observation, not a law.\n",
                    report.tested
                ));
            }
            for c in results {
                let seq = c.seq.map(|s| format!(" seq={s}")).unwrap_or_default();
                let reason = c
                    .reason
                    .as_deref()
                    .map(|r| format!(" — {r}"))
                    .unwrap_or_default();
                let backtest = c
                    .backtest
                    .as_ref()
                    .map(|b| format!(" [{}]", b.reason))
                    .unwrap_or_default();
                text.push_str(&format!(
                    "  {} {}{}{}{}\n",
                    c.status, c.key, seq, backtest, reason
                ));
            }
            emit(json, &report, &text);
            Ok(())
        }
        InvariantCmd::Check { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            // No world fold: the check reads logs and never touches the
            // snapshot, which on this repo is the difference between two
            // seconds and twenty.
            let report = physis_runtime::invariants::check_at_root(&root)?;
            let mut text = format!(
                "INVARIANT CHECK ({} rows: {} active)\n",
                report.checked,
                report.checked - report.withdrawn
            );
            for item in &report.items {
                let cited = if item.citations.is_empty() {
                    String::new()
                } else {
                    format!(
                        "  cited: {}",
                        item.citations
                            .iter()
                            .map(|s| format!("#{s}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                text.push_str(&format!(
                    "  {:<12} {} (claim #{}) {}{}\n",
                    item.status.to_uppercase(),
                    item.key,
                    item.claim_seq,
                    item.detail,
                    cited
                ));
            }
            text.push_str(&format!(
                "checked={} passed={} failed={} unverifiable={} withdrawn={}\n",
                report.checked, report.passed, report.failed, report.unverifiable, report.withdrawn
            ));
            if report.checked == 0 {
                text.push_str("no stored invariants — `physis invariant discover` first\n");
            }
            emit(json, &report, &text);
            // UNVERIFIABLE is not a pass: a vacuous check must not exit 0.
            let code = if report.failed > 0 {
                1
            } else if report.unverifiable > 0 || report.passed == 0 {
                2
            } else {
                0
            };
            std::process::exit(code);
        }
        InvariantCmd::Withdraw {
            key,
            note,
            actor,
            path,
        } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let rt = physis_runtime::Runtime::load(&root)?;
            let seq = rt.withdraw_invariant(&key, &note, &actor)?;
            let text = format!(
                "invariant {key} withdrawn at #{seq} ({actor}); history kept, a later `discover` may restate it"
            );
            emit(
                json,
                &serde_json::json!({ "key": key, "withdrawn": true, "seq": seq, "actor": actor }),
                &text,
            );
            Ok(())
        }
        InvariantCmd::List { path } => {
            let root = std::fs::canonicalize(&path).unwrap_or(path);
            let rt = physis_runtime::Runtime::load(&root)?;
            let stored = rt.stored_invariants();
            let mut text = format!("INVARIANTS ({})\n", stored.len());
            for (seq, subject, body, actor) in &stored {
                text.push_str(&format!("  #{seq} {subject} ({actor})\n"));
                for line in body.lines() {
                    text.push_str(&format!("    {line}\n"));
                }
            }
            if stored.is_empty() {
                text.push_str("  (none — run `physis invariant discover`)\n");
            }
            emit(json, &stored, &text);
            Ok(())
        }
    }
}
