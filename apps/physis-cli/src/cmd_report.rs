//! Claims report: evaluate a claims file against the world and write a
//! human-readable Markdown report — the portable evidence capsule a
//! client can read, archive, and re-verify.
//!
//! The report is a record of verdicts at one world revision, not a
//! proof: every verdict is the same judgment `physis gate` makes at
//! run time, and the footer names the exact command that re-checks
//! it. Rendering is deterministic for a given world and claims file
//! (no timestamps, no machine-specific paths beyond what the caller
//! supplied), so two reports over the same inputs diff clean.
//!
//! The Markdown is the human half. Next to it is written a JSON
//! capsule (`<stem>.report.json`) with the same verdicts and the
//! SHA-256 of the Markdown it describes, so a client can archive the
//! pair and check months later that the readable report is the one the
//! capsule was minted for.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use physis_kernel::RelationType;
use physis_runtime::Runtime;
use sha2::{Digest, Sha256};

use crate::parse_claims;

/// Capsule format tag, so a consumer can refuse a version it does not know.
pub const REPORT_FORMAT: &str = "physis-claims-report@1";

/// What a finished run wrote, and the gate-mirroring exit code.
pub struct Report {
    pub report: PathBuf,
    pub capsule: PathBuf,
    pub exit: i32,
}

/// One evaluated claim, as rendered in the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub source: String,
    pub predicate: String,
    pub target: String,
    pub state: String,
    pub detail: String,
    pub rows: Vec<String>,
}

fn default_out(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "claims".into());
    file.with_file_name(format!("{stem}.report.md"))
}

/// The capsule beside a report: same file name, JSON extension.
fn capsule_out(report: &Path) -> PathBuf {
    let stem = report
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "claims.report".into());
    report.with_file_name(format!("{stem}.json"))
}

/// Escape a value for a Markdown table cell: a pipe would end the cell
/// and shift every verdict one column left.
fn cell(value: &str) -> String {
    value.replace('|', "\\|")
}

/// (verified, refuted, no_evidence, exit) — exit mirrors `gate`:
/// 1 if any refuted, else 2 if any no-evidence, else 0.
pub fn tally(entries: &[Entry]) -> (usize, usize, usize, i32) {
    let verified = entries.iter().filter(|e| e.state == "verified").count();
    let refuted = entries.iter().filter(|e| e.state == "refuted").count();
    let no_evidence = entries.iter().filter(|e| e.state == "no_evidence").count();
    let exit = if refuted > 0 {
        1
    } else if no_evidence > 0 {
        2
    } else {
        0
    };
    (verified, refuted, no_evidence, exit)
}

fn verdict_label(state: &str) -> &str {
    match state {
        "verified" => "VERIFIED",
        "refuted" => "REFUTED",
        "no_evidence" => "NO EVIDENCE",
        other => other,
    }
}

/// Render the Markdown report. Pure: same inputs, same output.
pub fn render_markdown(
    engine: &str,
    world_revision: &str,
    claims_file: &Path,
    entries: &[Entry],
) -> String {
    let (verified, refuted, no_evidence, _exit) = tally(entries);
    let mut out = String::new();
    out.push_str("# Physis Claims Report\n\n");
    let _ = writeln!(out, "- Engine: `physis {engine}`");
    let _ = writeln!(out, "- Claims file: `{}`", claims_file.display());
    let _ = writeln!(out, "- World revision: `{world_revision}`");
    let _ = writeln!(
        out,
        "- Claims: {} total · {} verified · {} refuted · {} no evidence",
        entries.len(),
        verified,
        refuted,
        no_evidence
    );
    out.push_str(
        "- Verdicts: `VERIFIED` cited evidence · `REFUTED` counterevidence \
         · `NO EVIDENCE` absence is not refutation\n\n",
    );
    out.push_str("## Summary\n\n| # | Claim | Verdict |\n|---|---|---|\n");
    for (i, e) in entries.iter().enumerate() {
        let _ = writeln!(
            out,
            "| {} | `{} --{}--> {}` | {} |",
            i + 1,
            cell(&e.source),
            cell(&e.predicate),
            cell(&e.target),
            verdict_label(&e.state)
        );
    }
    out.push_str("\n## Claims\n");
    for (i, e) in entries.iter().enumerate() {
        out.push('\n');
        let _ = writeln!(
            out,
            "### {}. `{} --{}--> {}`",
            i + 1,
            e.source,
            e.predicate,
            e.target
        );
        let _ = writeln!(out, "- **Verdict:** {}", verdict_label(&e.state));
        let _ = writeln!(out, "- **Detail:** {}", e.detail);
        if e.rows.is_empty() {
            out.push_str("- **Evidence:** none cited\n");
        } else {
            out.push_str("- **Evidence:**\n");
            for row in &e.rows {
                let _ = writeln!(out, "  - {row}");
            }
        }
    }
    let unknowns: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.state == "no_evidence")
        .collect();
    out.push_str("\n## Unknowns\n\n");
    if unknowns.is_empty() {
        out.push_str("None — every claim was verified or refuted.\n");
    } else {
        out.push_str(
            "These claims could not be established from the available \
             observations. NO EVIDENCE is not a refutation: absence of \
             a cited edge does not prove the claim false, it marks where \
             the evidence ends.\n\n",
        );
        for e in unknowns {
            let _ = writeln!(
                out,
                "- `{} --{}--> {}` — {}",
                e.source, e.predicate, e.target, e.detail
            );
        }
    }
    out.push_str("\n## Re-verify\n\n");
    out.push_str("```bash\n");
    let _ = writeln!(out, "physis observe <world>   # if the world is stale");
    let _ = writeln!(out, "physis gate {} <world>", claims_file.display());
    out.push_str("```\n\n");
    out.push_str(
        "---\nProduced by `physis report` from the claims file above \
         against the stated world revision. A report is a record of \
         verdicts at that revision, not a proof: re-run the gate to \
         re-verify against the current world.\n",
    );
    out
}

/// Evaluate `file` against `runtime`'s world and write the Markdown
/// report to `out` (default: `<stem>.report.md` next to the claims
/// file) plus its JSON capsule. Returns the written paths and the
/// gate-mirroring exit code. Unknown predicates and unreadable files
/// are errors (exit 3 at the CLI layer), matching `gate`.
pub fn write_report(runtime: &Runtime, file: &Path, out: Option<&Path>) -> Result<Report, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read claims file {}: {e}", file.display()))?;
    let claims = parse_claims(&text)?;
    let engine = runtime.engine();
    let mut entries = Vec::with_capacity(claims.len());
    for (source, predicate, target) in &claims {
        let pred = RelationType::parse(predicate)
            .ok_or_else(|| format!("unknown predicate `{predicate}`"))?;
        let check = engine.claim(source, pred, target);
        entries.push(Entry {
            source: source.clone(),
            predicate: predicate.clone(),
            target: target.clone(),
            state: check.state.to_string(),
            detail: check.detail.to_string(),
            rows: check.rows.clone(),
        });
    }
    let (verified, refuted, no_evidence, exit) = tally(&entries);
    let engine = env!("CARGO_PKG_VERSION");
    let revision = runtime.snap.revision.as_deref().unwrap_or("unknown");
    let markdown = render_markdown(engine, revision, file, &entries);
    let out_path = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_out(file));
    std::fs::write(&out_path, &markdown)
        .map_err(|e| format!("cannot write report {}: {e}", out_path.display()))?;

    let mut hasher = Sha256::new();
    hasher.update(markdown.as_bytes());
    let report_sha256 = format!("{:x}", hasher.finalize());
    let capsule_path = capsule_out(&out_path);
    let capsule = serde_json::json!({
        "format": REPORT_FORMAT,
        "engine": engine,
        "world_revision": revision,
        "claims_file": file.display().to_string(),
        "report": out_path.display().to_string(),
        "report_sha256": report_sha256,
        "summary": {
            "total": entries.len(),
            "verified": verified,
            "refuted": refuted,
            "no_evidence": no_evidence,
            "exit": exit,
        },
        "claims": entries.iter().map(|e| serde_json::json!({
            "source": e.source,
            "predicate": e.predicate,
            "target": e.target,
            "state": e.state,
            "detail": e.detail,
            "rows": e.rows,
        })).collect::<Vec<_>>(),
    });
    let capsule_text = serde_json::to_string_pretty(&capsule)
        .map_err(|e| format!("cannot serialize capsule: {e}"))?;
    std::fs::write(&capsule_path, capsule_text + "\n")
        .map_err(|e| format!("cannot write capsule {}: {e}", capsule_path.display()))?;
    Ok(Report {
        report: out_path,
        capsule: capsule_path,
        exit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(state: &str) -> Entry {
        Entry {
            source: "file:a.py".into(),
            predicate: "IMPORTS".into(),
            target: "file:b.py".into(),
            state: state.into(),
            detail: "1 edge(s) with this direction and predicate".into(),
            rows: vec!["file:a.py --IMPORTS--> file:b.py (#8)".into()],
        }
    }

    #[test]
    fn render_is_deterministic_and_complete() {
        let entries = vec![entry("verified"), entry("no_evidence")];
        let a = render_markdown("1.9.1", "rev-1", &PathBuf::from("claims.txt"), &entries);
        let b = render_markdown("1.9.1", "rev-1", &PathBuf::from("claims.txt"), &entries);
        assert_eq!(a, b, "same inputs must render byte-identical reports");
        assert!(a.contains("# Physis Claims Report"));
        assert!(a.contains("- Engine: `physis 1.9.1`"));
        assert!(a.contains("World revision: `rev-1`"));
        assert!(a.contains("1 verified · 0 refuted · 1 no evidence"));
        assert!(a.contains("VERIFIED"));
        assert!(a.contains("NO EVIDENCE"));
        assert!(a.contains("file:a.py --IMPORTS--> file:b.py (#8)"));
        assert!(a.contains("## Unknowns"));
        assert!(a.contains("not a refutation"));
        assert!(a.contains("physis gate claims.txt"));
    }

    #[test]
    fn a_pipe_in_a_claim_cannot_shift_the_verdict_column() {
        let mut e = entry("verified");
        e.source = "file:a|b.py".into();
        let md = render_markdown("1.9.1", "rev-1", &PathBuf::from("c.txt"), &[e]);
        assert!(
            md.contains("`file:a\\|b.py --IMPORTS--> file:b.py`"),
            "{md}"
        );
        // The row still has the two cell separators and no extra one.
        let row = md
            .lines()
            .find(|l| l.starts_with("| 1 |"))
            .expect("summary row");
        assert_eq!(row.matches(" | ").count(), 2, "{row}");
    }

    #[test]
    fn capsule_sits_beside_the_report() {
        assert_eq!(
            capsule_out(Path::new("out/claims.report.md")),
            PathBuf::from("out/claims.report.json")
        );
        assert_eq!(
            capsule_out(Path::new("r.md")),
            PathBuf::from("r.json"),
            "an extensionless stem still yields a sibling"
        );
    }

    #[test]
    fn tally_exit_precedence_matches_gate() {
        assert_eq!(tally(&[entry("verified")]).3, 0);
        assert_eq!(tally(&[entry("verified"), entry("no_evidence")]).3, 2);
        assert_eq!(tally(&[entry("no_evidence"), entry("refuted")]).3, 1);
        assert_eq!(tally(&[]), (0, 0, 0, 0));
    }

    #[test]
    fn empty_claims_render_an_honest_report() {
        let md = render_markdown("1.9.1", "rev-0", &PathBuf::from("c.txt"), &[]);
        assert!(md.contains("0 total · 0 verified · 0 refuted · 0 no evidence"));
        assert!(md.contains("None — every claim was verified or refuted."));
    }
}
