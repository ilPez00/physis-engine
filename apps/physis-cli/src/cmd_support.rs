//! `physis support <subject>` — read-side support fold (V-9 smallest slice).
//!
//! Reports the subject's current claim (latest statement on it) and, for
//! each premise seq in its `provenance`, whether that premise has moved:
//! superseded by a later different-body row on the premise's subject,
//! withdrawn by a retraction record, or transitively invalidated through
//! its own premises. Pure read: writes nothing, exits 0 (an unbacked or
//! unknown subject is a report, UNVERIFIABLE, not an error).

use std::path::PathBuf;

use anyhow::Context as _;
use anyhow::Result;
use physis_config::env::Env;
use physis_kernel::observation::Observation;
use physis_runtime::support::support_report_scoped;
use physis_store::StorePaths;

pub fn cmd_support(
    subject: String,
    path: PathBuf,
    json: bool,
    env: &dyn Env,
    set: Option<String>,
) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let report = support_report_scoped(&rt.snap, &subject, set.as_deref());
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("SUPPORT {subject}");
    if let Some(name) = &report.assumption_set {
        println!("  assumption set: {name} (known: {})", report.set_known);
    }
    match &report.current {
        None => println!("  no claims observed for this subject"),
        Some(c) => {
            println!("  claim seq={} subject={}", c.seq, c.subject);
            for p in &c.premises {
                let p_subject = if p.subject.is_empty() {
                    "<missing>"
                } else {
                    &p.subject
                };
                if report.assumption_set.is_some() {
                    println!(
                        "  premise seq={} {p_subject} moved={} outside_set={} ({})",
                        p.seq, p.moved, p.outside_set, p.reason
                    );
                } else {
                    println!(
                        "  premise seq={} {p_subject} moved={} ({})",
                        p.seq, p.moved, p.reason
                    );
                }
            }
        }
    }
    println!("VERDICT {}", report.verdict.as_str());
    Ok(())
}

/// `physis assume <name> --members <csv>` — declare a named assumption
/// set: the premise seqs that are live under `support --set <name>`.
/// Appends one observation (source `assumption-set`, subject
/// `assumption-set:<name>`, `members` prop as CSV); re-declaring a
/// name supersedes the member list (latest row wins in the fold).
pub fn cmd_assume(
    name: String,
    members: String,
    path: PathBuf,
    env: &dyn Env,
) -> Result<()> {
    anyhow::ensure!(
        !name.trim().is_empty(),
        "assumption set name is required"
    );
    anyhow::ensure!(
        !name.chars().any(char::is_whitespace),
        "assumption set name must not contain whitespace"
    );
    let mut seqs: Vec<u64> = Vec::new();
    for tok in members.split(',') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        let seq: u64 = tok.parse().with_context(|| format!("invalid member seq '{tok}'"))?;
        if !seqs.contains(&seq) {
            seqs.push(seq);
        }
    }
    let normalized = seqs
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let paths = StorePaths::for_tree_with(&path, env);
    let obs = Observation::new("assumption-set", format!("assumption-set:{name}"))
        .with_body(format!("assumption set {name}"))
        .prop("members", normalized.clone())
        .prop("kind", "assumption-set");
    let saved =
        physis_store::append_observation(&paths, obs).context("cannot record assumption set")?;
    println!("ASSUMED {name} seq={} members={normalized}", saved.seq);
    Ok(())
}
