//! Symbol verification: what is actually known about a function.
//!
//! Four reasons this exists instead of one boolean:
//! 1. A declaration is not a body.
//! 2. A body is not a proof.
//! 3. A proof of one property is not a proof of the function.
//! 4. Some properties are simply not modelled, and saying so is the answer.
//!
//! So verification is a *list of legs*, each carrying its own [`ProofStatus`]
//! and the evidence behind it, plus an overall status that is a maximum of
//! evidential rank with `Refuted` taking precedence. `Proved` is reachable only
//! through an actual checker result — never through the scanner, never through
//! the structural graph, never through a model.

use std::path::PathBuf;
use std::process::Command;

use physis_config::env::Env;
use physis_discover::semantic::{analyze_noninterference, NoninterferenceRequest, Verdict};
use physis_kernel::{ProofStatus, Verification};
use physis_query::Snapshot;
use serde::Serialize;

/// One evaluated property of one symbol.
#[derive(Debug, Clone, Serialize)]
pub struct Leg {
    /// What was (or was not) established.
    pub property: &'static str,
    pub status: ProofStatus,
    /// One sentence a reader can quote. Never empty.
    pub detail: String,
    /// Observation seqs this leg rests on.
    pub evidence: Vec<u64>,
}

/// The assembled view of one symbol.
#[derive(Debug, Clone, Serialize)]
pub struct SymbolVerification {
    pub symbol: String,
    /// Aggregate: `Refuted` if anything was refuted, else the strongest
    /// established leg. The legs below say *which* property that is.
    pub status: ProofStatus,
    pub legs: Vec<Leg>,
    /// Kernel verification record, hash-bound to the summary.
    pub verification: Verification,
}

impl SymbolVerification {
    /// Is any leg a proof? Used by the tests that forbid inflation.
    pub fn has_formal_proof(&self) -> bool {
        self.legs
            .iter()
            .any(|l| l.property == "formal" && l.status == ProofStatus::Proved)
    }

    /// Bounded plain-text rendering.
    pub fn render(&self) -> Vec<String> {
        let mut out = vec![format!("{} · {}", self.symbol, status_word(self.status))];
        for leg in &self.legs {
            out.push(format!(
                "  {}: {} — {}",
                leg.property,
                status_word(leg.status),
                leg.detail
            ));
        }
        out
    }
}

pub fn status_word(s: ProofStatus) -> &'static str {
    match s {
        ProofStatus::Observed => "OBSERVED",
        ProofStatus::Tested => "TESTED",
        ProofStatus::Bounded => "BOUNDED",
        ProofStatus::Proved => "PROVED",
        ProofStatus::Refuted => "REFUTED",
        ProofStatus::Unmodeled => "UNMODELED",
        ProofStatus::Unverifiable => "UNVERIFIABLE",
    }
}

/// Is a Lean binary on PATH? Probed once per process; this tree ships no Lean
/// bridge, so the answer only changes the *reason* a leg is unmodelled.
fn lean_present() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(|| {
        Command::new("lean")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

/// Split `symbol:<path>::<name>` into its two halves.
fn split_symbol(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("symbol:")?;
    let (path, name) = rest.split_once("::")?;
    Some((path, name))
}

/// Parameter names of a function whose signature fits the analyzer's model:
/// exactly two named `u32` parameters, no receiver, `u32` return.
///
/// Returns `(first, second)` in declaration order. `None` means "outside the
/// modelled fragment", which is a fact to report, not a failure.
fn modelled_params(source: &str, name: &str) -> Option<(String, String)> {
    let at = source.find(&format!("fn {name}("))?;
    let open = at + format!("fn {name}(").len();
    let close = open + source[open..].find(')')?;
    let args = &source[open..close];
    if args.contains("self") {
        return None;
    }
    let mut names = Vec::new();
    for arg in args.split(',') {
        let (n, ty) = arg.split_once(':')?;
        if ty.trim() != "u32" {
            return None;
        }
        names.push(n.trim().to_string());
    }
    // The return type is part of the model; a missing annotation is not `u32`.
    // A `;` before the body brace is a declaration with no body: nothing to
    // analyse, so it must not reach the modelled fragment.
    let after = &source[close..];
    let ret = after.split('{').next().unwrap_or("").trim();
    if ret.contains(';') || !ret.ends_with("-> u32") {
        return None;
    }
    if names.len() == 2 {
        Some((names[0].clone(), names[1].clone()))
    } else {
        None
    }
}

/// Aggregate the legs.
/// One-line-per-class coverage summary for a file's symbols: how many are
/// tested (carry a test edge), how many are merely observed. Honest at a
/// glance without running a full per-symbol verify recursion.
fn count_statuses(snap: &Snapshot, symbol_ids: &[String]) -> Vec<String> {
    let tested = symbol_ids
        .iter()
        .filter(|id| {
            snap.edges.iter().any(|e| {
                (&e.source.0 == *id || &e.target.0 == *id)
                    && (e.predicate.as_str() == "TESTED_BY"
                        || e.predicate.as_str() == "TESTS"
                        || e.predicate.as_str() == "COVERED_BY")
            })
        })
        .count();
    let mut out = Vec::new();
    if tested > 0 {
        out.push(format!("{tested} tested"));
    }
    let observed = symbol_ids.len() - tested;
    if observed > 0 {
        out.push(format!("{observed} observed"));
    }
    out
}

pub fn overall(legs: &[Leg]) -> ProofStatus {
    if legs.iter().any(|l| l.status == ProofStatus::Refuted) {
        return ProofStatus::Refuted;
    }
    for candidate in [
        ProofStatus::Proved,
        ProofStatus::Tested,
        ProofStatus::Bounded,
        ProofStatus::Observed,
    ] {
        if legs.iter().any(|l| l.status == candidate) {
            return candidate;
        }
    }
    ProofStatus::Unmodeled
}

/// Verify one symbol id against everything this machine can actually check.
/// `submitted` is the statement a human bound to this symbol (resolved by the
/// caller from the observation log); `None` means none was submitted and the
/// lean leg refuses honestly.
pub fn verify_symbol(
    snap: &Snapshot,
    id: &str,
    submitted: Option<&SubmittedLean>,
) -> SymbolVerification {
    let mut legs = Vec::new();
    // A file id is a legitimate verify target: its answer is the aggregate
    // of the symbols it holds, not a refusal. The benchmark cards quoted
    // one-line renders in which a file full of observed symbols answered
    // bare UNMODELED — noise that read as "not part of the world" about
    // exactly the file the packet was pointing at.
    if let Some(path) = id.strip_prefix("file:") {
        if snap.entities.contains_key(id) {
            let mut symbols: Vec<&physis_query::Entity> = snap
                .entities
                .iter()
                .filter(|(eid, e)| {
                    e.kind == "symbol"
                        && eid
                            .strip_prefix("symbol:")
                            .and_then(|rest| rest.split("::").next())
                            .map(|p| p == path)
                            .unwrap_or(false)
                })
                .map(|(_, e)| e)
                .collect();
            symbols.sort_by(|a, b| a.id.0.cmp(&b.id.0));
            let evidence: Vec<u64> = symbols.iter().flat_map(|e| e.evidence.clone()).collect();
            legs.push(Leg {
                property: "world",
                status: ProofStatus::Observed,
                detail: format!("{id} is an observed file"),
                evidence: snap
                    .entities
                    .get(id)
                    .map(|e| e.evidence.clone())
                    .unwrap_or_default(),
            });
            let ids: Vec<String> = symbols.iter().map(|e| e.id.0.clone()).collect();
            let counts = count_statuses(snap, &ids);
            let detail = if symbols.is_empty() {
                format!("{id} holds no observed symbols")
            } else {
                format!(
                    "{} symbol{}: {}",
                    symbols.len(),
                    if symbols.len() == 1 { "" } else { "s" },
                    counts.join(", ")
                )
            };
            legs.push(Leg {
                property: "coverage",
                status: if symbols.is_empty() {
                    ProofStatus::Unmodeled
                } else {
                    ProofStatus::Observed
                },
                detail,
                evidence,
            });
            return finish(id, legs);
        }
    }
    let (path, name) = match split_symbol(id) {
        Some(pair) => pair,
        None => {
            let leg = Leg {
                property: "identity",
                status: ProofStatus::Unmodeled,
                detail: format!("{id} is not a symbol id (`symbol:<path>::<name>`)"),
                evidence: Vec::new(),
            };
            return finish(id, vec![leg]);
        }
    };

    // 1. World: does the thing exist at all, and on what observation?
    let entity = snap.entities.get(id);
    let evidence = entity.map(|e| e.evidence.clone()).unwrap_or_default();
    legs.push(Leg {
        property: "world",
        status: if entity.is_some() {
            ProofStatus::Observed
        } else {
            ProofStatus::Unmodeled
        },
        detail: match entity {
            Some(e) => format!(
                "observed definition `{}` ({} seqs)",
                e.label,
                evidence.len()
            ),
            None => "no definition observed in this world".to_string(),
        },
        evidence: evidence.clone(),
    });

    // 2. Structure: is it connected to anything the world resolved for it?
    let structural: Vec<u64> = snap
        .edges
        .iter()
        .filter(|r| r.source.0 == id || r.target.0 == id)
        .flat_map(|r| r.provenance.iter().copied())
        .collect();
    let merged = snap.ambiguous_symbols.contains(id);
    legs.push(Leg {
        property: "structure",
        status: if merged {
            ProofStatus::Unmodeled
        } else if structural.is_empty() {
            ProofStatus::Observed
        } else {
            ProofStatus::Tested
        },
        detail: if merged {
            "merged id: declaration and implementation share one symbol id, so a \
             structural claim cannot name which definition it is about"
                .to_string()
        } else {
            format!("{} incident edges resolved", structural.len())
        },
        evidence: structural,
    });

    // 3 + 4. Signature and formal result, from the file the symbol lives in.
    let source = snap
        .root
        .as_ref()
        .and_then(|root| std::fs::read_to_string(root.join(path)).ok())
        .filter(|_| !path.contains(".."));
    let mut formal_leg = Leg {
        property: "formal",
        status: ProofStatus::Unmodeled,
        detail: "no checker result".to_string(),
        evidence: Vec::new(),
    };
    // The modelled parameter names, when the symbol is inside the fragment:
    // the lean leg requires a submitted statement to name them, so a proof
    // must at least be written against the signature it claims to prove.
    let mut modelled: Option<(String, String)> = None;
    match source.as_deref() {
        None => legs.push(Leg {
            property: "signature",
            status: ProofStatus::Unmodeled,
            detail: format!("source {path} is not readable from this world root"),
            evidence: Vec::new(),
        }),
        Some(text) => match modelled_params(text, name) {
            None => legs.push(Leg {
                property: "signature",
                status: ProofStatus::Unmodeled,
                detail: "signature is outside the modelled fragment (two named u32 \
                         parameters, u32 return, no receiver)"
                    .to_string(),
                evidence: Vec::new(),
            }),
            Some((secret, public)) => {
                modelled = Some((secret.clone(), public.clone()));
                legs.push(Leg {
                    property: "signature",
                    status: ProofStatus::Bounded,
                    detail: format!("two u32 parameters (`{secret}`, `{public}`) and a u32 return"),
                    evidence: Vec::new(),
                });
                let analysis = analyze_noninterference(NoninterferenceRequest {
                    source_id: path,
                    source: text,
                    target: name,
                    secret_param: &secret,
                    public_param: &public,
                });
                formal_leg = Leg {
                    property: "formal",
                    status: match analysis.verdict {
                        Verdict::Proved => ProofStatus::Proved,
                        Verdict::Violated => ProofStatus::Refuted,
                        Verdict::Unknown => ProofStatus::Unmodeled,
                    },
                    detail: formal_detail(&secret, &public, &analysis),
                    evidence: Vec::new(),
                };
            }
        },
    }
    legs.push(formal_leg);

    // 5. Behaviour: this engine models no transition for a source function.
    legs.push(Leg {
        property: "behaviour",
        status: ProofStatus::Unverifiable,
        detail: "no modelled transition: physis-kernel reports behavioural \
                 comparison as Unknown unless real outcomes are modelled"
            .to_string(),
        evidence: Vec::new(),
    });

    // 6. Lean: apodeixis runs only against a statement submitted for this
    //    symbol. The engine never auto-generates a proof, and a toolchain
    //    smoke check proves `True`, not the symbol — attributing it to the
    //    symbol was the defect the gate caught (a Proved leg on every symbol
    //    wherever a lean binary happened to be installed). With no submission
    //    this leg is Unmodeled either way; the detail says whether a toolchain
    //    exists so the refusal is actionable.
    let (lean_status, lean_detail) = match submitted {
        // Two independent reasons can leave this leg Unmodeled: nobody
        // submitted a statement, or no toolchain could run one. They are not
        // interchangeable — only the first is the operator's next action, and
        // reporting the missing toolchain first told a reader on a Lean-less
        // host to install Lean when the real gap was that nothing had been
        // submitted. State the submission first, then the toolchain when it is
        // also missing, so the refusal names the whole situation.
        None => (
            ProofStatus::Unmodeled,
            if lean_present() {
                "no Lean statement submitted for this symbol; the engine does not \
                 auto-generate proofs (Lean toolchain present)"
                    .to_string()
            } else {
                "no Lean statement submitted for this symbol; the engine does not \
                 auto-generate proofs (and no lean binary on PATH — set LEAN_BIN \
                 or install Lean 4 (elan) to run one once submitted)"
                    .to_string()
            },
        ),
        Some(sub) => verify_submitted_lean(snap, path, source.as_deref(), modelled.as_ref(), sub),
    };
    legs.push(Leg {
        property: "lean",
        status: lean_status,
        detail: lean_detail,
        evidence: Vec::new(),
    });

    finish(id, legs)
}

/// A statement a human submitted for a symbol, as the verify leg sees it:
/// where the file lives relative to the world root and the digest it had at
/// submission time. Resolved by the caller from the observation log, so this
/// crate stays free of cognition/store deps.
#[derive(Debug, Clone, PartialEq)]
pub struct SubmittedLean {
    pub path: String,
    pub digest: String,
    /// Digest of the symbol's source file at submission time. `None` on rows
    /// recorded before source pinning existed; the leg sends those back for
    /// resubmission rather than trusting a statement of unknown vintage.
    pub source_digest: Option<String>,
}

/// Run the submitted statement through the Lean kernel — but only after
/// every pin still holds. A changed statement file is a different object; a
/// changed source file means the statement was written against a different
/// version of the symbol; a statement that does not name the modelled
/// parameters proves nothing about the signature it is bound to. Each
/// failure is `Unverifiable` with the reason — never a pass, never a
/// refutation of the symbol.
fn verify_submitted_lean(
    snap: &Snapshot,
    source_path: &str,
    source: Option<&str>,
    modelled: Option<&(String, String)>,
    sub: &SubmittedLean,
) -> (ProofStatus, String) {
    let Some(root) = snap.root.as_ref() else {
        return (
            ProofStatus::Unverifiable,
            "world has no root; the submitted statement cannot be read".to_string(),
        );
    };
    if sub.path.contains("..") {
        return (
            ProofStatus::Unverifiable,
            format!(
                "submitted statement path {} escapes the world root",
                sub.path
            ),
        );
    }
    let Some(source_digest) = &sub.source_digest else {
        return (
            ProofStatus::Unverifiable,
            "submission predates source pinning; resubmit so the statement is \
             bound to a version of the symbol"
                .to_string(),
        );
    };
    let Ok(bytes) = std::fs::read(root.join(&sub.path)) else {
        return (
            ProofStatus::Unverifiable,
            format!(
                "submitted statement {} is not readable from this world root",
                sub.path
            ),
        );
    };
    let digest = sha256_hex(&bytes);
    if digest != sub.digest {
        return (
            ProofStatus::Unverifiable,
            format!(
                "statement changed since submission (submitted {}, now {}); resubmit",
                &sub.digest[..16.min(sub.digest.len())],
                &digest[..16.min(digest.len())]
            ),
        );
    }
    let Some(text) = source else {
        return (
            ProofStatus::Unverifiable,
            format!(
                "source {source_path} is not readable; the statement cannot be checked against it"
            ),
        );
    };
    let current_source = sha256_hex(text.as_bytes());
    if current_source != *source_digest {
        return (
            ProofStatus::Unverifiable,
            format!(
                "source changed since submission (submitted {}, now {}); resubmit",
                &source_digest[..16.min(source_digest.len())],
                &current_source[..16.min(current_source.len())]
            ),
        );
    }
    let statement = String::from_utf8_lossy(&bytes).into_owned();
    if let Some((secret, public)) = modelled {
        let names = [secret.as_str(), public.as_str()];
        if names.iter().any(|n| !mentions_word(&statement, n)) {
            return (
                ProofStatus::Unverifiable,
                format!(
                    "statement does not name the modelled parameters (`{secret}`, `{public}`); \
                     naming them is necessary, not sufficient"
                ),
            );
        }
    }
    let (status, detail) = verify_lean_snippet(&statement, 10);
    (
        status,
        format!("submitted {}: {detail}", &digest[..16.min(digest.len())]),
    )
}

/// Does `text` mention `word` as a whole identifier? Substring matching is
/// useless here — a one-letter parameter name is contained in "symbol" and
/// "trivial" alike, which would let a statement about nothing pass.
fn mentions_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == word)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

/// Run a Lean 4 snippet against the kernel and classify the result.
/// Exit 0 → `Proved`, non-zero → `Refuted` (with first error as detail),
/// timeout/killed → `Unverifiable`, no binary → `Unmodeled`.
///
/// Its classification contract is unit-tested below.
fn verify_lean_snippet(snippet: &str, timeout_secs: u64) -> (ProofStatus, String) {
    let Some(lean) = lean_exe() else {
        return (
            ProofStatus::Unmodeled,
            "no lean binary on PATH; set LEAN_BIN or install Lean 4 (elan)".to_string(),
        );
    };

    let file = std::env::temp_dir().join(format!("physis-lean-{}.lean", std::process::id()));
    let wrote = std::fs::write(&file, snippet);
    let result = wrote.and_then(|_| {
        Command::new("timeout")
            .arg(timeout_secs.to_string())
            .arg(&lean)
            .arg(&file)
            .output()
            .or_else(|_| Command::new(&lean).arg(&file).output())
    });
    let _ = std::fs::remove_file(&file);

    match result {
        Ok(out) => match out.status.code() {
            Some(0) => (
                ProofStatus::Proved,
                "Lean 4 kernel accepted the snippet".to_string(),
            ),
            Some(code) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let combined = format!("{stdout}\n{stderr}");
                let witness = strip_ansi(&combined)
                    .lines()
                    .find(|l| l.contains("error"))
                    .unwrap_or_else(|| combined.lines().next().unwrap_or(""))
                    .trim()
                    .to_string();
                (
                    ProofStatus::Refuted,
                    format!("Lean 4 exit {code}: {witness}"),
                )
            }
            None => (
                ProofStatus::Unverifiable,
                "Lean 4 timed out or was killed".to_string(),
            ),
        },
        Err(e) => (
            ProofStatus::Unverifiable,
            format!("could not run Lean 4: {e}"),
        ),
    }
}

/// Is a Lean 4 binary on PATH? Probed once per process.
/// `LEAN_BIN` overrides PATH lookup; an explicit invalid path means "not here."
fn lean_exe() -> Option<PathBuf> {
    let env = physis_config::env::system();
    if let Some(p) = env.get("LEAN_BIN") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let path = env.get_raw("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join("lean");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Strip ANSI escape sequences and control chaff so kernel output renders cleanly.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            if c == 'm' {
                in_esc = false;
            }
            continue;
        }
        if c == '\x1b' {
            in_esc = true;
            continue;
        }
        out.push(c);
    }
    out
}

fn formal_detail(
    secret: &str,
    public: &str,
    analysis: &physis_discover::semantic::Analysis,
) -> String {
    let scope =
        format!("noninterference: `{secret}` does not affect the return with `{public}` fixed");
    match analysis.verdict {
        Verdict::Proved => format!(
            "PROVED ({scope}) by {}, analysis {}",
            analysis.analyzer_version, analysis.analysis_id
        ),
        Verdict::Violated => match &analysis.counterexample {
            Some(c) => format!(
                "VIOLATED ({scope}): public={} secret {}→{} gives {}→{}",
                c.public, c.secret_a, c.secret_b, c.output_a, c.output_b
            ),
            None => format!("VIOLATED ({scope})"),
        },
        Verdict::Unknown => format!(
            "UNKNOWN ({scope}): {}",
            analysis
                .reason
                .as_deref()
                .unwrap_or("outside the modelled fragment")
        ),
    }
}

fn finish(id: &str, legs: Vec<Leg>) -> SymbolVerification {
    let status = overall(&legs);
    let mut summary = vec![format!("{id}: {}", status_word(status))];
    summary.extend(
        legs.iter()
            .map(|l| format!("{} {}: {}", l.property, status_word(l.status), l.detail)),
    );
    let mut verification = Verification::from_summary("physis-verify", summary.join("\n"));
    verification.proof_status = status;
    SymbolVerification {
        symbol: id.to_string(),
        status,
        legs,
        verification,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_kernel::{EntityId, TemporalValidity};
    use physis_query::Entity;

    fn world_with(
        path: &str,
        name: &str,
        file: &str,
        source: &str,
    ) -> (Snapshot, std::path::PathBuf) {
        // Unique per call: parallel tests that mutate their world (source
        // edits, statement files) must not share a directory.
        static CALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = CALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "physis-verify-{}-{}-{call}",
            std::process::id(),
            name
        ));
        std::fs::create_dir_all(dir.join(path.rsplit_once('/').map(|(d, _)| d).unwrap_or(".")))
            .ok();
        std::fs::write(dir.join(path), file).unwrap();
        let mut snap = Snapshot {
            root: Some(dir.clone()),
            ..Snapshot::default()
        };
        snap.entities.insert(
            format!("file:{path}"),
            Entity {
                id: EntityId::new("file", path),
                kind: "file".into(),
                label: path.into(),
                evidence: vec![4],
            },
        );
        snap.entities.insert(
            format!("symbol:{path}::{name}"),
            Entity {
                id: EntityId::new("symbol", &format!("{path}::{name}")),
                kind: "symbol".into(),
                label: name.into(),
                evidence: vec![4],
            },
        );
        snap.observations.push(
            physis_kernel::Observation::new("rust", format!("symbol:{path}::{name}"))
                .with_body(source),
        );
        (snap, dir)
    }

    #[test]
    fn a_symbol_that_does_not_exist_is_unmodeled_not_observed() {
        let snap = Snapshot::default();
        let v = verify_symbol(&snap, "symbol:src/lib.rs::ghost", None);
        assert_eq!(v.legs[0].status, ProofStatus::Unmodeled);
        assert_ne!(v.status, ProofStatus::Proved);
        assert!(v.legs[0].detail.contains("no definition observed"));
    }

    #[test]
    fn a_non_symbol_id_is_refused_with_a_reason() {
        let v = verify_symbol(&Snapshot::default(), "package:json", None);
        assert_eq!(v.status, ProofStatus::Unmodeled);
        assert!(v.legs[0].detail.contains("not a symbol id"));
    }

    #[test]
    fn a_file_id_verifies_as_the_aggregate_of_its_symbols_not_a_refusal() {
        // The benchmark cards quoted `physis verify file:X` one-line renders,
        // and a file that holds observed symbols answered bare UNMODELED —
        // noise that read as "not part of the world" about exactly the file
        // the packet was pointing at. A file id is a legitimate verify
        // target: its answer is the aggregate of the symbols it holds.
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "add",
            "fn add(a: u32, b: u32) -> u32 { a + b }\n",
            "",
        );
        let v = verify_symbol(&snap, "file:src/lib.rs", None);
        assert_eq!(v.status, ProofStatus::Observed);
        let coverage = v.legs.iter().find(|l| l.property == "coverage").unwrap();
        assert!(
            coverage.detail.contains("1 symbol"),
            "the aggregate must count the file's symbols: {:?}",
            coverage.detail
        );
        assert_ne!(v.status, ProofStatus::Unmodeled);

        // A file id nothing observes stays honest: observed nothing.
        let ghost = verify_symbol(&Snapshot::default(), "file:src/ghost.rs", None);
        assert_eq!(ghost.status, ProofStatus::Unmodeled);
    }

    /// The inflation guard: structure and observation never add up to a proof.
    #[test]
    fn no_leg_mix_reaches_proved_without_a_checker() {
        let (mut snap, _dir) = world_with(
            "src/lib.rs",
            "add",
            "fn add(a: u32, b: u32) -> u32 { a + b }\n",
            "",
        );
        snap.edges.push(physis_kernel::Relation {
            source: EntityId::new("symbol", "src/lib.rs::add"),
            predicate: physis_kernel::RelationType::Calls,
            target: EntityId::new("symbol", "src/lib.rs::other"),
            confidence: 1.0,
            provenance: vec![4],
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
        let v = verify_symbol(&snap, "symbol:src/lib.rs::add", None);
        assert!(!v.has_formal_proof() || v.status == ProofStatus::Proved);
        // Structure alone is Tested at most.
        let structural = v.legs.iter().find(|l| l.property == "structure").unwrap();
        assert_ne!(structural.status, ProofStatus::Proved);
    }

    #[test]
    fn a_merged_id_is_unmodeled_and_says_why() {
        let (mut snap, _dir) = world_with(
            "src/lib.rs",
            "run",
            "fn run(a: u32, b: u32) -> u32 { a ^ b }\n",
            "",
        );
        snap.ambiguous_symbols
            .insert("symbol:src/lib.rs::run".into());
        let v = verify_symbol(&snap, "symbol:src/lib.rs::run", None);
        let leg = v.legs.iter().find(|l| l.property == "structure").unwrap();
        assert_eq!(leg.status, ProofStatus::Unmodeled);
        assert!(leg.detail.contains("merged id"));
    }

    #[test]
    fn the_lean_leg_is_never_proved_without_a_submitted_statement() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", None);
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unmodeled);
        assert!(!lean.detail.is_empty());
    }

    #[test]
    fn a_signature_outside_the_fragment_is_unmodeled_not_failed() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "join",
            "fn join(a: &str, b: &str) -> String { String::new() }\n",
            "",
        );
        let v = verify_symbol(&snap, "symbol:src/lib.rs::join", None);
        let sig = v.legs.iter().find(|l| l.property == "signature").unwrap();
        assert_eq!(sig.status, ProofStatus::Unmodeled);
        assert!(sig.detail.contains("outside the modelled fragment"));
        assert_ne!(v.status, ProofStatus::Proved);
    }

    /// A real proof leg reaches `Proved` and the summary hash stays valid.
    #[test]
    fn a_modelled_signature_is_bounded_and_a_proof_validates_its_receipt() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "tag",
            "fn tag(public: u32, secret: u32) -> u32 { public & 0xff }\n",
            "",
        );
        let v = verify_symbol(&snap, "symbol:src/lib.rs::tag", None);
        let sig = v.legs.iter().find(|l| l.property == "signature").unwrap();
        assert_eq!(sig.status, ProofStatus::Bounded);
        assert!(v.verification.validate(), "verification hash must verify");
        assert_eq!(v.verification.proof_status, v.status);
        if v.has_formal_proof() {
            assert_eq!(v.status, ProofStatus::Proved);
        }
    }

    #[test]
    fn refuted_dominates_the_aggregate() {
        let legs = vec![
            Leg {
                property: "formal",
                status: ProofStatus::Refuted,
                detail: "counterexample".into(),
                evidence: vec![],
            },
            Leg {
                property: "structure",
                status: ProofStatus::Tested,
                detail: "edges".into(),
                evidence: vec![1],
            },
        ];
        assert_eq!(overall(&legs), ProofStatus::Refuted);
    }

    #[test]
    fn modelled_params_rejects_what_the_analyzer_cannot_read() {
        assert_eq!(
            modelled_params("fn f(a: u32, b: u32) -> u32 { a }", "f"),
            Some(("a".into(), "b".into()))
        );
        assert_eq!(
            modelled_params("fn f(&self, a: u32) -> u32 { a }", "f"),
            None
        );
        assert_eq!(
            modelled_params("fn f(a: u64, b: u32) -> u32 { 0 }", "f"),
            None
        );
        assert_eq!(modelled_params("fn f(a: u32, b: u32) { }", "f"), None);
        // A declaration has no body, so there is nothing for the analyzer to
        // read; `-> u32;` must not pass as `-> u32`.
        assert_eq!(modelled_params("fn f(a: u32, b: u32) -> u32;", "f"), None);
        assert_eq!(
            modelled_params("fn g(a: u32, b: u32) -> u32 { a }", "f"),
            None
        );
    }

    /// `LEAN_BIN` is process-global: every test that touches it holds this
    /// lock, or parallel tests race (the house pattern from physis-config).
    static LEAN_BIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn lean_absent_reports_unmodeled() {
        let _guard = LEAN_BIN_LOCK.lock().unwrap();
        std::env::set_var("LEAN_BIN", "/nonexistent/lean");
        let (status, detail) = verify_lean_snippet("#check True\n", 5);
        assert_eq!(status, ProofStatus::Unmodeled);
        assert!(detail.contains("no lean binary"));
        std::env::remove_var("LEAN_BIN");
    }

    #[test]
    fn lean_exe_respects_lean_bin_override() {
        let _guard = LEAN_BIN_LOCK.lock().unwrap();
        std::env::set_var("LEAN_BIN", "/nonexistent/lean");
        assert!(lean_exe().is_none());
        std::env::remove_var("LEAN_BIN");
    }

    #[test]
    fn strip_ansi_removes_escape_sequences() {
        let out = "\x1b[0m\x1b[31mfile.lean:2:0: error: type mismatch\x1b[0mmore";
        assert_eq!(strip_ansi(out), "file.lean:2:0: error: type mismatchmore");
    }

    #[test]
    fn the_lean_runner_classifies_a_snippet_when_installed() {
        // This tests the runner's classification, not the leg: the leg itself
        // never maps an unsubmitted snippet to a symbol.
        if Command::new("lean").arg("--version").output().is_err() {
            return;
        }
        let (status, _detail) = verify_lean_snippet("#check True\n", 10);
        assert!(
            status == ProofStatus::Proved || status == ProofStatus::Refuted,
            "Lean must give a definite verdict, got {status:?}"
        );
    }

    #[test]
    fn the_lean_leg_names_the_missing_submission_not_a_toolchain_failure() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", None);
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unmodeled);
        assert!(
            lean.detail.contains("no Lean statement submitted"),
            "{:?}",
            lean.detail
        );
    }

    /// The two reasons this leg can be Unmodeled are not interchangeable.
    ///
    /// A host with no Lean toolchain and no submission has exactly one next
    /// action: submit a statement. The leg used to report only "no lean binary
    /// on PATH", which sends a reader to install a toolchain that would still
    /// prove nothing about the symbol — the real gap was never named. This
    /// pins the precedence so the mistake cannot come back on any host, with
    /// or without Lean installed.
    #[test]
    fn the_lean_leg_names_the_missing_submission_before_any_missing_toolchain() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", None);
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();

        assert_eq!(lean.status, ProofStatus::Unmodeled);
        // Whatever else it says, the submission is the fact stated first.
        assert!(
            lean.detail.starts_with("no Lean statement submitted"),
            "the submission gap leads the detail: {:?}",
            lean.detail
        );
        // And the detail is never *only* the toolchain excuse.
        assert_ne!(
            lean.detail, "no lean binary on PATH; set LEAN_BIN or install Lean 4 (elan)",
            "a missing toolchain must not stand in for a missing submission"
        );
    }

    /// A fake lean binary: `LEAN_BIN` pointing at a script that exits with
    /// the given code. Hermetic — the gate never needs a real toolchain.
    fn fake_lean(dir: &std::path::Path, code: i32) {
        let bin = dir.join("fake-lean.sh");
        std::fs::write(&bin, format!("#!/bin/sh\nexit {}\n", code)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("LEAN_BIN", &bin);
    }

    /// Single test fn for the env-mutating phases: `LEAN_BIN` is process-global
    /// and parallel tests would race (the house pattern from physis-config).
    #[test]
    fn a_submitted_statement_gets_the_leg_verdict_the_kernel_gives() {
        let _guard = LEAN_BIN_LOCK.lock().unwrap();

        let (snap, dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let stmt = dir.join("st.lean");
        std::fs::write(
            &stmt,
            "-- physis:symbol symbol:src/lib.rs::id\ndef f (a b : Nat) : Nat := b\ntheorem noninterference : ∀ (a b : Nat), f a b = f 0 b := fun a b => rfl\n",
        )
        .unwrap();
        let digest = sha256_hex(&std::fs::read(&stmt).unwrap());
        let sub = SubmittedLean {
            path: "st.lean".into(),
            digest: digest.clone(),
            source_digest: Some(sha256_hex(b"fn id(a: u32, b: u32) -> u32 { b }\n")),
        };

        // Phase 1: the kernel accepts → Proved, and the detail names the digest.
        fake_lean(&dir, 0);
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", Some(&sub));
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Proved, "{:?}", lean.detail);
        assert!(lean.detail.contains(&digest[..16]), "{:?}", lean.detail);

        // Phase 2: the kernel rejects → Refuted, with the exit as witness.
        fake_lean(&dir, 1);
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", Some(&sub));
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Refuted, "{:?}", lean.detail);

        // Phase 3: the file edited after submission is a different object —
        // stale, never a pass, even though the kernel would accept it.
        std::fs::write(
            &stmt,
            "-- physis:symbol symbol:src/lib.rs::id\ndef f (a b : Nat) : Nat := b\ntheorem other : ∀ (a b : Nat), f a b = f 0 b := fun a b => rfl\n",
        )
        .unwrap();
        fake_lean(&dir, 0);
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", Some(&sub));
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(
            lean.detail.contains("changed since submission"),
            "{:?}",
            lean.detail
        );

        std::env::remove_var("LEAN_BIN");
    }

    #[test]
    fn a_source_change_after_submission_is_stale_even_with_an_untouched_statement() {
        let (snap, dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let stmt = dir.join("st-src.lean");
        std::fs::write(
            &stmt,
            "-- physis:symbol symbol:src/lib.rs::id\ndef f (a b : Nat) : Nat := b\ntheorem ni : ∀ (a b : Nat), f a b = f 0 b := fun a b => rfl\n",
        )
        .unwrap();
        let sub = SubmittedLean {
            path: "st-src.lean".into(),
            digest: sha256_hex(&std::fs::read(&stmt).unwrap()),
            source_digest: Some(sha256_hex(b"fn id(a: u32, b: u32) -> u32 { b }\n")),
        };
        // The symbol's source evolves; the statement file does not.
        std::fs::write(
            dir.join("src/lib.rs"),
            "fn id(a: u32, b: u32) -> u32 { a }\n",
        )
        .unwrap();
        let v = verify_symbol(&snap, "symbol:src/lib.rs::id", Some(&sub));
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(
            lean.detail.contains("source changed since submission"),
            "{:?}",
            lean.detail
        );
    }

    #[test]
    fn a_statement_that_names_no_modelled_parameter_proves_nothing() {
        let (snap, dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let stmt = dir.join("st-params.lean");
        std::fs::write(
            &stmt,
            "-- physis:symbol symbol:src/lib.rs::id\ntheorem t : True := trivial\n",
        )
        .unwrap();
        let v = verify_symbol(
            &snap,
            "symbol:src/lib.rs::id",
            Some(&SubmittedLean {
                path: "st-params.lean".into(),
                digest: sha256_hex(&std::fs::read(&stmt).unwrap()),
                source_digest: Some(sha256_hex(b"fn id(a: u32, b: u32) -> u32 { b }\n")),
            }),
        );
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(
            lean.detail
                .contains("does not name the modelled parameters"),
            "{:?}",
            lean.detail
        );
    }

    #[test]
    fn a_pre_pinning_submission_is_sent_back_for_resubmission() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(
            &snap,
            "symbol:src/lib.rs::id",
            Some(&SubmittedLean {
                path: "st-pre.lean".into(),
                digest: "ab".repeat(32),
                source_digest: None,
            }),
        );
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(
            lean.detail.contains("predates source pinning"),
            "{:?}",
            lean.detail
        );
    }

    #[test]
    fn a_submission_whose_file_vanished_is_unverifiable() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(
            &snap,
            "symbol:src/lib.rs::id",
            Some(&SubmittedLean {
                path: "gone.lean".into(),
                digest: "ab".repeat(32),
                source_digest: Some("ab".repeat(32)),
            }),
        );
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(lean.detail.contains("not readable"), "{:?}", lean.detail);
    }

    #[test]
    fn a_submission_path_that_escapes_the_root_is_refused() {
        let (snap, _dir) = world_with(
            "src/lib.rs",
            "id",
            "fn id(a: u32, b: u32) -> u32 { b }\n",
            "",
        );
        let v = verify_symbol(
            &snap,
            "symbol:src/lib.rs::id",
            Some(&SubmittedLean {
                path: "../outside.lean".into(),
                digest: "ab".repeat(32),
                source_digest: Some("ab".repeat(32)),
            }),
        );
        let lean = v.legs.iter().find(|l| l.property == "lean").unwrap();
        assert_eq!(lean.status, ProofStatus::Unverifiable, "{:?}", lean.detail);
        assert!(lean.detail.contains("escapes"), "{:?}", lean.detail);
    }
}
