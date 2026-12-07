//! `physis why <object>` — the causal chain for one object, from the event log.
//!
//! Answers the operator's own question ("why does this exist?") with the events
//! that actually changed the object, newest first, and stops with an explicit
//! UNKNOWN where the record ends. It never borrows a neighbouring event to look
//! complete: the whole value of the chain is that a gap in it is visible.
//!
//! The chain is built in `physis_runtime::causal_chain` so this surface names
//! no crate beyond the runtime (`tests/invariants/cost_center.rs`).

use anyhow::Result;

pub fn run(path: &std::path::Path, object: &str, json: bool) -> Result<String> {
    let chain = physis_runtime::causal_chain(path, object)?;

    if json {
        let steps: Vec<serde_json::Value> = chain
            .steps
            .iter()
            .map(|step| {
                serde_json::json!({
                    "seq": step.seq,
                    "at": step.at.to_rfc3339(),
                    "actor": step.actor,
                    "mechanism": step.mechanism,
                    "status": step.status,
                    "cause": step.cause,
                    "evidence": step.evidence,
                })
            })
            .collect();
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "object": chain.object,
            "chain": steps,
            // Denominators: how much was read, and whether the read was short.
            "events": chain.events,
            "log_truncated": chain.log_truncated,
        }))?);
    }

    let mut out = format!("WHY {}\n", chain.object);
    if chain.events == 0 {
        // The distinction that matters: no events exist at all, versus this
        // object having none. Reporting UNKNOWN alone made a fresh checkout
        // look like a world where nothing had ever happened.
        out.push_str(
            "  no events recorded — `observe` writes observations, and causality \
             begins with the first write or delegate run\n",
        );
    }
    if chain.steps.is_empty() {
        out.push_str("  UNKNOWN — no event in the log touches this object\n");
    }
    for step in &chain.steps {
        if step.status == "UNKNOWN" {
            out.push_str("  UNKNOWN — the record ends here; nothing recorded what produced it\n");
            continue;
        }
        out.push_str(&format!(
            "  <- event {:>6}  {}  {}  {}\n",
            step.seq,
            step.at.to_rfc3339(),
            step.actor,
            step.status
        ));
        if !step.cause.is_empty() {
            out.push_str(&format!("       cause:    {}\n", step.cause));
        }
        if !step.evidence.is_empty() {
            out.push_str(&format!("       evidence: {:?}\n", step.evidence));
        }
    }
    out.push_str(&format!("\n{} event(s) read", chain.events));
    if chain.log_truncated {
        out.push_str(" (log tail truncated — the chain may be short)");
    }
    out.push('\n');
    Ok(out)
}
