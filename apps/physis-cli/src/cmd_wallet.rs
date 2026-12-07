//! Claims wallet: seal a claims file into an artifact carrying the engine's
//! verdicts and receipts, then verify that artifact against the world later.
//!
//! The wallet is a receipt, not a proof: `verify` re-runs the same gate and
//! reports every claim whose verdict moved. A sealed wallet never makes a
//! claim true — it makes the claim's status at seal time auditable.
//!
//! Artifact shape (format 1), deterministic for a given world:
//!
//! ```json
//! {
//!   "wallet": 1,
//!   "world": { "revision": "..." },
//!   "claims": [
//!     { "source": "...", "predicate": "CALLS", "target": "...",
//!       "state": "verified", "detail": "...", "rows": ["... (#7)"] }
//!   ],
//!   "summary": { "verified": 1, "refuted": 0, "no_evidence": 0, "exit": 0 }
//! }
//! ```

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use physis_kernel::RelationType;
use physis_runtime::Runtime;
use serde_json::{json, Value};

use crate::parse_claims;

/// The only wallet format this build reads or writes.
pub const WALLET_FORMAT: u64 = 1;

fn claim_entry(
    engine: &physis_query::QueryEngine<'_>,
    source: &str,
    predicate: &str,
    target: &str,
) -> Result<Value, String> {
    let pred =
        RelationType::parse(predicate).ok_or_else(|| format!("unknown predicate `{predicate}`"))?;
    let check = engine.claim(source, pred, target);
    Ok(json!({
        "source": source,
        "predicate": predicate,
        "target": target,
        "state": check.state,
        "detail": check.detail,
        "rows": check.rows,
    }))
}

fn tally(entries: &[Value]) -> (usize, usize, usize, i32) {
    let state = |v: &Value| v["state"].as_str().unwrap_or("no_evidence").to_string();
    let verified = entries.iter().filter(|e| state(e) == "verified").count();
    let refuted = entries.iter().filter(|e| state(e) == "refuted").count();
    let no_evidence = entries.iter().filter(|e| state(e) == "no_evidence").count();
    let exit = if refuted > 0 {
        1
    } else if no_evidence > 0 {
        2
    } else {
        0
    };
    (verified, refuted, no_evidence, exit)
}

fn default_out(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "claims".into());
    file.with_file_name(format!("{stem}.wallet.json"))
}

/// Gate every claim in `file` and write the sealed wallet to `out`
/// (default: `<stem>.wallet.json` next to the claims file).
pub fn seal_wallet(
    runtime: &Runtime,
    file: &Path,
    out: Option<&Path>,
) -> Result<(PathBuf, Value, i32), String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read claims file {}: {e}", file.display()))?;
    let claims = parse_claims(&text)?;
    let engine = runtime.engine();
    let mut entries = Vec::with_capacity(claims.len());
    for (source, predicate, target) in &claims {
        entries.push(claim_entry(&engine, source, predicate, target)?);
    }
    let (verified, refuted, no_evidence, exit) = tally(&entries);
    let wallet = json!({
        "wallet": WALLET_FORMAT,
        "world": { "revision": runtime.snap.revision.clone() },
        "claims": entries,
        "summary": {
            "verified": verified,
            "refuted": refuted,
            "no_evidence": no_evidence,
            "exit": exit,
        },
    });
    let out_path = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_out(file));
    let mut text = serde_json::to_string_pretty(&wallet).map_err(|e| e.to_string())?;
    text.push('\n');
    std::fs::write(&out_path, text)
        .map_err(|e| format!("cannot write wallet {}: {e}", out_path.display()))?;
    Ok((out_path, wallet, exit))
}

/// What `verify` found: the same numbers the gate would report today, plus the
/// drift against the wallet's recorded verdicts.#[derive(Debug, Clone)]
pub struct Verification {
    pub claims: Vec<Value>,
    pub verified: usize,
    pub refuted: usize,
    pub no_evidence: usize,
    /// Verdict changed since the seal.
    pub drifted: usize,
    /// Verdict held but the cited rows moved (world moved under a true claim).
    pub receipts_moved: usize,
    pub exit: i32,
}

impl Verification {
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        for c in &self.claims {
            let recorded = c["recorded_state"].as_str().unwrap_or("?");
            let current = c["current_state"].as_str().unwrap_or("?");
            let mark = if recorded == current { "=" } else { "!" };
            let _ = writeln!(
                out,
                "{mark} {current} (sealed {recorded}) {} --{}--> {}",
                c["source"].as_str().unwrap_or("?"),
                c["predicate"].as_str().unwrap_or("?"),
                c["target"].as_str().unwrap_or("?"),
            );
        }
        let _ = writeln!(
            out,
            "WALLET {} claim(s): {} verified, {} refuted, {} no evidence · drifted {} · receipts moved {} · exit {}",
            self.claims.len(),
            self.verified,
            self.refuted,
            self.no_evidence,
            self.drifted,
            self.receipts_moved,
            self.exit
        );
        out
    }

    pub fn as_json(&self) -> Value {
        json!({
            "wallet": WALLET_FORMAT,
            "claims": self.claims,
            "summary": {
                "verified": self.verified,
                "refuted": self.refuted,
                "no_evidence": self.no_evidence,
                "drifted": self.drifted,
                "receipts_moved": self.receipts_moved,
                "exit": self.exit,
            },
        })
    }
}

/// Convert a remembered note into claims-file **scaffolding**: the note's raw
/// subject, the verbatim body, and every repo path it cites — with every claim
/// line left as a comment. A prose note says what happened in words; the gate
/// needs a `<source> <PREDICATE> <target>` triple, and turning words into
/// triples is inference. This lane does none of it: it writes no claim on its
/// own and names the seal command a person must run after filling.
pub fn draft_note(runtime: &Runtime, seq: u64, out: &Path) -> Result<String, String> {
    use std::fmt::Write as _;
    let draft = runtime
        .note_draft(seq)
        .ok_or_else(|| format!("no `note:` observation with seq {seq}"))?;
    let mut text = String::with_capacity(draft.body.len() + 512);
    writeln!(
        text,
        "# claims draft from note #{} ({})",
        draft.seq, draft.subject
    )
    .map_err(|e| e.to_string())?;
    writeln!(text, "# note text (verbatim): {}", draft.body).map_err(|e| e.to_string())?;
    writeln!(text, "#").map_err(|e| e.to_string())?;
    writeln!(
        text,
        "# no line below is a claim: this draft writes nothing into the file,"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        text,
        "# because turning a prose note into a triple is inference. Fill each"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        text,
        "# commented line by hand, then run the seal command below."
    )
    .map_err(|e| e.to_string())?;
    writeln!(text, "#").map_err(|e| e.to_string())?;
    if draft.cited.is_empty() {
        writeln!(text, "# cited paths: none (the note named no repo path)")
            .map_err(|e| e.to_string())?;
    } else {
        writeln!(text, "# cited paths:").map_err(|e| e.to_string())?;
        for path in &draft.cited {
            writeln!(
                text,
                "#   file:{path} — fill: <source> <PREDICATE> <symbol-or-file-id>"
            )
            .map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(out, &text)
        .map_err(|e| format!("cannot write claims draft {}: {e}", out.display()))?;
    Ok(text)
}

/// Re-gate a sealed wallet against the world. Refuses a wallet it cannot read:
/// a torn or foreign artifact is `INVALID`, never an empty wallet.
pub fn verify_wallet(runtime: &Runtime, file: &Path) -> Result<Verification, String> {
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("cannot read wallet {}", file.display()))
        .map_err(|e| e.to_string())?;
    let wallet: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid wallet JSON: {e}"))?;
    let format = wallet["wallet"].as_u64().unwrap_or(0);
    if format != WALLET_FORMAT {
        return Err(format!(
            "wallet format {format} is not supported (expected {WALLET_FORMAT})"
        ));
    }
    let recorded = wallet["claims"]
        .as_array()
        .ok_or_else(|| "wallet has no claims array".to_string())?;
    let engine = runtime.engine();
    let mut claims = Vec::with_capacity(recorded.len());
    for entry in recorded {
        let source = entry["source"]
            .as_str()
            .ok_or_else(|| "wallet claim missing `source`".to_string())?;
        let predicate = entry["predicate"]
            .as_str()
            .ok_or_else(|| "wallet claim missing `predicate`".to_string())?;
        let target = entry["target"]
            .as_str()
            .ok_or_else(|| "wallet claim missing `target`".to_string())?;
        let current = claim_entry(&engine, source, predicate, target)?;
        let recorded_state = entry["state"].as_str().unwrap_or("no_evidence");
        let rows_moved = entry["rows"] != current["rows"];
        claims.push(json!({
            "source": source,
            "predicate": predicate,
            "target": target,
            // `state` is the current verdict, same field the sealed wallet
            // uses; `recorded_state` is what the seal said.
            "state": current["state"],
            "recorded_state": recorded_state,
            "current_state": current["state"],
            "drift": recorded_state != current["state"].as_str().unwrap_or("no_evidence"),
            "receipts_moved": rows_moved,
            "detail": current["detail"],
            "rows": current["rows"],
        }));
    }
    let (verified, refuted, no_evidence, exit) = tally(&claims);
    let drifted = claims
        .iter()
        .filter(|c| c["drift"].as_bool().unwrap_or(false))
        .count();
    let receipts_moved = claims
        .iter()
        .filter(|c| c["receipts_moved"].as_bool().unwrap_or(false))
        .count();
    Ok(Verification {
        claims,
        verified,
        refuted,
        no_evidence,
        drifted,
        receipts_moved,
        exit,
    })
}

/// The portfolio read: two sealed wallets in, only what moved out.
#[derive(Debug, Clone)]
pub struct WalletDiff {
    pub claims: Vec<Value>,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub receipts_moved: usize,
    pub exit: i32,
}

fn wallet_claims(file: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read wallet {}: {e}", file.display()))?;
    let wallet: Value = serde_json::from_str(&text)
        .map_err(|e| format!("invalid wallet JSON {}: {e}", file.display()))?;
    if wallet["wallet"].as_u64().unwrap_or(0) != WALLET_FORMAT {
        return Err(format!(
            "wallet format of {} is not supported (expected {WALLET_FORMAT})",
            file.display()
        ));
    }
    Ok(wallet["claims"].as_array().cloned().unwrap_or_default())
}

fn claim_key(v: &Value) -> (String, String, String) {
    (
        v["source"].as_str().unwrap_or("").to_string(),
        v["predicate"].as_str().unwrap_or("").to_string(),
        v["target"].as_str().unwrap_or("").to_string(),
    )
}

/// Compare two sealed wallets by claim key. Verdicts are compared as recorded;
/// no world is loaded and nothing is re-gated here — `verify` does that, and a
/// diff must not silently become a third opinion. Exit mirrors the NEW wallet's
/// gate states (1 refuted, 2 no_evidence, else 0).
pub fn diff_wallets(old: &Path, new: &Path) -> Result<WalletDiff, String> {
    let old_claims = wallet_claims(old)?;
    let new_claims = wallet_claims(new)?;
    let old_map: std::collections::BTreeMap<_, _> = old_claims
        .iter()
        .map(|c| (claim_key(c), c.clone()))
        .collect();
    let new_map: std::collections::BTreeMap<_, _> = new_claims
        .iter()
        .map(|c| (claim_key(c), c.clone()))
        .collect();

    let mut rows = Vec::with_capacity(new_claims.len() + old_claims.len());
    let (mut added, mut changed, mut receipts_moved) = (0usize, 0usize, 0usize);
    for claim in &new_claims {
        let key = claim_key(claim);
        let new_state = claim["state"].as_str().unwrap_or("no_evidence");
        match old_map.get(&key) {
            None => {
                added += 1;
                rows.push(json!({
                    "kind": "added",
                    "source": key.0, "predicate": key.1, "target": key.2,
                    "recorded_state": Value::Null,
                    "state": new_state,
                    "receipts_moved": false,
                }));
            }
            Some(old_claim) => {
                let old_state = old_claim["state"].as_str().unwrap_or("no_evidence");
                let moved = old_claim["rows"] != claim["rows"];
                if old_state != new_state {
                    changed += 1;
                }
                if moved {
                    receipts_moved += 1;
                }
                rows.push(json!({
                    "kind": if old_state == new_state { "same" } else { "changed" },
                    "source": key.0, "predicate": key.1, "target": key.2,
                    "recorded_state": old_state,
                    "state": new_state,
                    "receipts_moved": moved,
                }));
            }
        }
    }
    let mut removed = 0usize;
    for claim in &old_claims {
        let key = claim_key(claim);
        if !new_map.contains_key(&key) {
            removed += 1;
            rows.push(json!({
                "kind": "removed",
                "source": key.0, "predicate": key.1, "target": key.2,
                "recorded_state": claim["state"],
                // For a removed claim the *old* state is the state worth
                // printing; a null here renders as "-" and hides why it went.
                "state": claim["state"],
                "receipts_moved": false,
            }));
        }
    }
    let (_, _, _, exit) = tally(&new_claims);
    Ok(WalletDiff {
        claims: rows,
        added,
        removed,
        changed,
        receipts_moved,
        exit,
    })
}

impl WalletDiff {
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        for c in &self.claims {
            let mark = match c["kind"].as_str().unwrap_or("same") {
                "added" => "+",
                "removed" => "-",
                "changed" => "~",
                _ => "=",
            };
            let state = c["state"].as_str().unwrap_or("-");
            let recorded = c["recorded_state"].as_str().unwrap_or("-");
            if mark == "~" {
                let _ = writeln!(
                    out,
                    "~ {recorded} -> {state}  {} --{}--> {}",
                    c["source"].as_str().unwrap_or("?"),
                    c["predicate"].as_str().unwrap_or("?"),
                    c["target"].as_str().unwrap_or("?"),
                );
            } else if mark == "=" && c["receipts_moved"].as_bool().unwrap_or(false) {
                let _ = writeln!(
                    out,
                    "= {state} (receipts moved)  {} --{}--> {}",
                    c["source"].as_str().unwrap_or("?"),
                    c["predicate"].as_str().unwrap_or("?"),
                    c["target"].as_str().unwrap_or("?"),
                );
            } else {
                let _ = writeln!(
                    out,
                    "{mark} {state}  {} --{}--> {}",
                    c["source"].as_str().unwrap_or("?"),
                    c["predicate"].as_str().unwrap_or("?"),
                    c["target"].as_str().unwrap_or("?"),
                );
            }
        }
        let _ = writeln!(
            out,
            "WALLET DIFF {} claim(s): +{} -{} ~{} · receipts moved {} · exit {}",
            self.claims.len(),
            self.added,
            self.removed,
            self.changed,
            self.receipts_moved,
            self.exit
        );
        out
    }

    pub fn as_json(&self) -> Value {
        json!({
            "wallet": WALLET_FORMAT,
            "claims": self.claims,
            "summary": {
                "added": self.added,
                "removed": self.removed,
                "changed": self.changed,
                "receipts_moved": self.receipts_moved,
                "exit": self.exit,
            },
        })
    }
}
