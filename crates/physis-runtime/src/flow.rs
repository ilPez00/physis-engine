//! `physis flow` — the approve→execute→verify flow (M5).
//!
//! A proposal records the intent (op, target, content sha256, token). Approval
//! is explicit (`--yes` at the CLI, or an explicit confirm in the GUI), refuses
//! to execute when the source content changed since propose (TOCTOU honesty),
//! and executes via `physis_act::ActEngine`. Verify compares the target file's
//! current hash against the claimed content and never guesses. All state lives
//! in the store dir under `proposals/` as append-only event history.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use physis_act::{ActEngine, Op};
use physis_store::StorePaths;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlowEvent {
    pub kind: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proposal {
    pub token: String,
    pub op: String,
    pub target_path: String,
    pub content_file: String,
    pub content_sha256: String,
    pub timestamp: String,
    pub status: String,
    pub events: Vec<FlowEvent>,
    /// Who proposed. `None` when the surface could not authenticate the
    /// caller — shown as unknown, never filled with a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposer: Option<String>,
    /// Why the change was proposed (free text from the proposing surface).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The evaluated scenario this proposal belongs to (see
    /// `physis-steer`'s `scenario_id`), so an approval can be traced back to
    /// the branch that justified it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<u64>,
    /// The world the proposal was made against. `None` when the proposing
    /// surface could not read the snapshot — absence is shown, never guessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<WorldStamp>,
    /// Predicted starting point: what the target looked like before approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<TargetState>,
}

/// A cheap identity for the world a decision was made against: how many
/// observations it held and the newest seq. Not a digest of every byte — the
/// point is to notice that evidence moved, not to re-hash a 237 MB log.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorldStamp {
    pub observations: u64,
    pub last_seq: u64,
}

/// The target as it stood when the proposal was made. `existed` is recorded so
/// "the file was not there" is a fact, not an inference from a missing hash.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetState {
    pub existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Who proposed, why, against which branch, and against which world.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProposalMeta<'a> {
    pub proposer: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub scenario: Option<u64>,
    pub world: Option<WorldStamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposeResult {
    pub token: String,
    pub preview: String,
    pub world_delta: String,
    pub proposal_path: PathBuf,
    pub before: Option<TargetState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveResult {
    pub executed: bool,
    pub status: String,
    pub message: String,
    pub scenario: Option<u64>,
    /// `Some(true)` when the world moved between proposal and approval.
    /// `None` when either side could not be read, which is not the same fact.
    pub world_moved: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    pub verdict: String,
    pub claimed_sha256: String,
    pub current_sha256: Option<String>,
    pub reason: Option<String>,
    /// What the proposal expected to find, and what change it produced.
    pub before: Option<TargetState>,
    pub change: Option<String>,
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn random_token() -> String {
    let mut h = Sha256::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    h.update(now.as_nanos().to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    // Mix in stack address entropy so rapid successive calls differ.
    let marker: u8 = 0;
    h.update((&marker as *const u8 as usize).to_le_bytes());
    let digest = format!("{:x}", h.finalize());
    digest[..8].to_string()
}

pub fn proposals_dir(world: &Path) -> PathBuf {
    StorePaths::for_tree(world).root.join("proposals")
}

pub fn proposal_path(world: &Path, token: &str) -> PathBuf {
    proposals_dir(world).join(format!("{token}.json"))
}

pub fn read_proposal(world: &Path, token: &str) -> Result<Proposal> {
    let path = proposal_path(world, token);
    let text = fs::read_to_string(&path)
        .with_context(|| format!("cannot read proposal {}: {}", token, path.display()))?;
    let p: Proposal =
        serde_json::from_str(&text).with_context(|| format!("cannot parse proposal {}", token))?;
    Ok(p)
}

/// List all proposals in the store's proposals dir, sorted newest-first by
/// proposal timestamp then token (deterministic). Missing/invalid files are
/// skipped so one bad entry does not hide the rest.
pub fn list_proposals(world: &Path) -> Result<Vec<Proposal>> {
    let dir = proposals_dir(world);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let p: Proposal = match serde_json::from_str(&text) {
            Ok(p) => p,
            Err(_) => continue,
        };
        out.push(p);
    }
    out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.token.cmp(&a.token)));
    Ok(out)
}

fn write_proposal(world: &Path, proposal: &Proposal) -> Result<PathBuf> {
    let dir = proposals_dir(world);
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = proposal_path(world, &proposal.token);
    let mut text = serde_json::to_string_pretty(proposal)?;
    text.push('\n');
    // Write atomically-ish to avoid torn files; content preserves all events.
    let tmp = dir.join(format!(".{}.tmp", proposal.token));
    {
        let mut f =
            fs::File::create(&tmp).with_context(|| format!("cannot create {}", tmp.display()))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path).with_context(|| format!("cannot write proposal {}", path.display()))?;
    Ok(path)
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn read_content_and_hash(content_file: &Path) -> Result<(String, String)> {
    let content = fs::read_to_string(content_file)
        .with_context(|| format!("cannot read content file {}", content_file.display()))?;
    let hash = sha256_hex(content.as_bytes());
    Ok((content, hash))
}

fn preview_text(world: &Path, op: &Op) -> String {
    let engine = ActEngine::new(world);
    match engine.preview(op) {
        Ok(p) => {
            let mut out = p.description.clone();
            if !p.ok() {
                out.push_str(&format!(" [BLOCKED: {}]", p.blockers.join("; ")));
            } else {
                out.push_str(" [ok]");
            }
            out
        }
        Err(_) => op.describe(),
    }
}

pub fn propose(
    op_name: &str,
    target_path: &str,
    content_file: &Path,
    world: &Path,
) -> Result<ProposeResult> {
    let abs_content = absolutize(content_file);
    let (content, _) = read_content_and_hash(&abs_content)?;
    build_proposal(
        op_name,
        target_path,
        &content,
        &abs_content.display().to_string(),
        world,
        ProposalMeta::default(),
    )
}

/// Propose a change the caller already holds in memory (the MCP surface's
/// path: an agent has the bytes, not a file). The bytes are stored beside the
/// proposal, so approval re-reads and re-hashes exactly what was proposed
/// instead of depending on a path that may vanish or change under it.
pub fn propose_inline(
    op_name: &str,
    target_path: &str,
    content: &str,
    world: &Path,
    meta: ProposalMeta<'_>,
) -> Result<ProposeResult> {
    build_proposal(op_name, target_path, content, "", world, meta)
}

fn build_proposal(
    op_name: &str,
    target_path: &str,
    content: &str,
    content_file: &str,
    world: &Path,
    meta: ProposalMeta<'_>,
) -> Result<ProposeResult> {
    let ProposalMeta {
        proposer,
        reason,
        scenario,
        world: world_stamp,
    } = meta;
    if op_name != "write-file" {
        bail!("unsupported op `{op_name}` (only `write-file` is supported)");
    }
    let content_sha256 = sha256_hex(content.as_bytes());
    let op = Op::WriteFile {
        path: target_path.to_string(),
        content: content.to_string(),
    };
    let token = random_token();
    // An inline proposal has no caller file: keep the exact bytes it proposed.
    let content_file = if content_file.is_empty() {
        let dir = proposals_dir(world);
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join(format!("{token}.content"));
        fs::write(&path, content.as_bytes())
            .with_context(|| format!("cannot store proposed content {}", path.display()))?;
        path.display().to_string()
    } else {
        content_file.to_string()
    };
    let timestamp = now_rfc3339();
    let preview = preview_text(world, &op);
    let target = world.join(target_path);
    let before = if target.exists() {
        Some(TargetState {
            existed: true,
            sha256: fs::read(&target).ok().map(|b| sha256_hex(&b)),
        })
    } else {
        Some(TargetState {
            existed: false,
            sha256: None,
        })
    };
    let world_delta = "unknown until execution".to_string();
    let proposal = Proposal {
        token: token.clone(),
        op: "write-file".to_string(),
        target_path: target_path.to_string(),
        content_file,
        content_sha256: content_sha256.clone(),
        timestamp: timestamp.clone(),
        status: "proposed".to_string(),
        proposer: proposer.map(|p| p.to_string()),
        reason: reason.map(|r| r.to_string()),
        scenario,
        world: world_stamp,
        before: before.clone(),
        events: vec![FlowEvent {
            kind: "proposed".to_string(),
            timestamp,
            detail: Some(format!(
                "proposed write-file to {target_path}{}{}{}{}",
                proposer.map(|p| format!(" by {p}")).unwrap_or_default(),
                reason.map(|r| format!(" because {r}")).unwrap_or_default(),
                scenario
                    .map(|sc| format!(" scenario:{sc}"))
                    .unwrap_or_default(),
                world_stamp
                    .map(|w| format!(
                        " against {} observation(s), last seq {}",
                        w.observations, w.last_seq
                    ))
                    .unwrap_or_default(),
            )),
            content_sha256: Some(content_sha256),
            target_sha256: None,
            verdict: None,
            reason: None,
        }],
    };
    let proposal_path = write_proposal(world, &proposal)?;
    Ok(ProposeResult {
        token,
        preview,
        world_delta,
        proposal_path,
        before,
    })
}

/// What the approver will accept. `require_unchanged` turns a moved world into
/// a refusal instead of a note in the result.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApprovalGuard {
    pub require_unchanged: bool,
    pub current: Option<WorldStamp>,
}

pub fn approve(token: &str, world: &Path, yes: bool, actor: Option<&str>) -> Result<ApproveResult> {
    approve_with(token, world, yes, actor, ApprovalGuard::default())
}

/// Approval with an optional evidence check. `current` is the world as the
/// approver sees it; when `require_unchanged` is set and the proposal recorded
/// a world, a moved world refuses instead of executing a decision the evidence
/// no longer supports.
pub fn approve_with(
    token: &str,
    world: &Path,
    yes: bool,
    actor: Option<&str>,
    guard: ApprovalGuard,
) -> Result<ApproveResult> {
    // The actor is recorded durably in two places: the act transaction and
    // the proposal event history. `None` stays `None` — surfaces show the
    // absence, they do not invent a name.

    let mut proposal = read_proposal(world, token)?;

    let world_moved = match (proposal.world, guard.current) {
        (Some(then), Some(now)) => Some(then != now),
        _ => None,
    };
    if guard.require_unchanged && world_moved == Some(true) {
        let then = proposal.world.expect("checked above");
        let now = guard.current.expect("checked above");
        return Err(anyhow!(
            "evidence moved since {token} was proposed: {} observation(s) then (last seq {}), {} now (last seq {}); re-propose against the current world or approve without require_unchanged",
            then.observations,
            then.last_seq,
            now.observations,
            now.last_seq
        ));
    }

    // Always re-read the content file and check sha (TOCTOU honesty), even when
    // only displaying the proposal without --yes.
    let content_path = PathBuf::from(&proposal.content_file);
    let (content, current_sha) = read_content_and_hash(&content_path).map_err(|e| {
        anyhow!(
            "cannot re-read content file for proposal {token} ({}): {e}",
            content_path.display()
        )
    })?;
    if current_sha != proposal.content_sha256 {
        return Err(anyhow!(
            "content file changed since propose for {token}: sha256 mismatch (proposal {}, current {})",
            proposal.content_sha256,
            current_sha
        ));
    }

    if !yes {
        let mut msg = format!(
            "proposal {token} [{}]\n  op: {}\n  target: {}\n  content_file: {}\n  content_sha256: {}\n  proposed_at: {}\nproposal only: pass --yes to execute",
            proposal.status,
            proposal.op,
            proposal.target_path,
            proposal.content_file,
            proposal.content_sha256,
            proposal.timestamp,
        );
        // Include event history summary for transparency.
        msg.push_str(&format!("\n  events: {}", proposal.events.len()));
        return Ok(ApproveResult {
            executed: false,
            status: proposal.status.clone(),
            message: msg,
            scenario: proposal.scenario,
            world_moved,
        });
    }

    let op = Op::WriteFile {
        path: proposal.target_path.clone(),
        content,
    };
    let engine = ActEngine::new(world);
    let receipt = engine
        .execute(&op, false, actor)
        .with_context(|| format!("failed to execute proposal {token}"))?;

    let ts = now_rfc3339();
    proposal.events.push(FlowEvent {
        kind: "executed".to_string(),
        timestamp: ts,
        detail: Some(format!(
            "executed by {} (transaction {}, verified={})",
            actor.unwrap_or("an unnamed caller"),
            receipt.transaction.id,
            receipt.verified
        )),
        content_sha256: Some(proposal.content_sha256.clone()),
        target_sha256: Some(proposal.content_sha256.clone()),
        verdict: None,
        reason: None,
    });
    proposal.status = "executed".to_string();
    write_proposal(world, &proposal)?;

    Ok(ApproveResult {
        executed: true,
        status: "executed".to_string(),
        message: format!(
            "approved and executed proposal {token}: {} (transaction {})",
            receipt.transaction.description, receipt.transaction.id
        ),
        scenario: proposal.scenario,
        world_moved,
    })
}

pub fn verify(token: &str, world: &Path) -> Result<VerifyResult> {
    let mut proposal = read_proposal(world, token)?;
    let target = world.join(&proposal.target_path);
    let (verdict, current_sha256, reason) = if !target.exists() {
        (
            "DIVERGED".to_string(),
            None,
            Some("file absent".to_string()),
        )
    } else {
        let bytes = fs::read(&target)
            .with_context(|| format!("cannot read target file {}", target.display()))?;
        let current = sha256_hex(&bytes);
        if current == proposal.content_sha256 {
            ("MATCH".to_string(), Some(current), None)
        } else {
            ("DIVERGED".to_string(), Some(current), None)
        }
    };

    let ts = now_rfc3339();
    proposal.events.push(FlowEvent {
        kind: "verified".to_string(),
        timestamp: ts,
        detail: Some(format!("verify reported {verdict}")),
        content_sha256: Some(proposal.content_sha256.clone()),
        target_sha256: current_sha256.clone(),
        verdict: Some(verdict.clone()),
        reason: reason.clone(),
    });
    proposal.status = "verified".to_string();
    write_proposal(world, &proposal)?;

    // Predicted vs observed: the proposal recorded where it started; the file
    // says where it ended. `change` names the difference, and never guesses when
    // the starting point was not recorded.
    let change = proposal.before.as_ref().map(|before| {
        match (&before.existed, &current_sha256) {
            (false, Some(_)) => "created",
            (true, Some(now)) if before.sha256.as_deref() == Some(now.as_str()) => "unchanged",
            (true, Some(_)) => "modified",
            (false, None) => "absent",
            (true, None) => "deleted",
        }
        .to_string()
    });

    Ok(VerifyResult {
        verdict,
        claimed_sha256: proposal.content_sha256,
        current_sha256,
        reason,
        before: proposal.before,
        change,
    })
}

pub fn format_verify(res: &VerifyResult) -> String {
    match (&res.current_sha256, &res.reason) {
        (None, Some(reason)) => format!(
            "{}: {} (claimed {}, current absent)",
            res.verdict, reason, res.claimed_sha256
        ),
        (Some(current), None) => format!(
            "{} (claimed {}, current {})",
            res.verdict, res.claimed_sha256, current
        ),
        (Some(current), Some(reason)) => format!(
            "{}: {} (claimed {}, current {})",
            res.verdict, reason, res.claimed_sha256, current
        ),
        (None, None) => format!(
            "{} (claimed {}, current absent)",
            res.verdict, res.claimed_sha256
        ),
    }
}

/// Human-readable age for a proposal timestamp (RFC3339).
pub fn format_age(timestamp: &str) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(timestamp) else {
        return timestamp.to_string();
    };
    let now = Utc::now();
    let secs = (now - t.with_timezone(&Utc)).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_world(name: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("physis-flow-rt-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp world");
        dir
    }

    fn write_temp_file(dir: &Path, name: &str, content: &str) -> PathBuf {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, content).expect("write temp file");
        p
    }

    fn read_proposal_json(world: &Path, token: &str) -> serde_json::Value {
        let path = proposal_path(world, token);
        let text = fs::read_to_string(&path).expect("read proposal");
        serde_json::from_str(&text).expect("parse proposal json")
    }

    #[test]
    fn propose_writes_proposal_with_token_and_sha256() {
        let world = temp_world("propose");
        let content_file = write_temp_file(&world, "input.txt", "hello flow");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        assert_eq!(res.token.len(), 8);
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["token"], res.token);
        assert_eq!(p["content_sha256"], sha256_hex(b"hello flow"));
        assert_eq!(p["target_path"], "target.txt");
        assert_eq!(p["op"], "write-file");
        assert_eq!(p["status"], "proposed");
        assert!(p["events"].is_array());
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_without_yes_does_not_execute() {
        let world = temp_world("approve-no-yes");
        let content_file = write_temp_file(&world, "input.txt", "content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let target = world.join("target.txt");
        assert!(!target.exists());
        let out = approve(&res.token, &world, false, None).expect("approve without yes ok");
        assert!(!out.executed);
        assert!(!target.exists(), "file must remain unchanged without --yes");
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["status"], "proposed");
        assert_eq!(p["events"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_with_yes_executes_and_marks_executed() {
        let world = temp_world("approve-yes");
        let content_file = write_temp_file(&world, "input.txt", "executed content");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        let out = approve(&res.token, &world, true, None).expect("approve with yes");
        assert!(out.executed);
        let target = world.join("target.txt");
        assert!(target.exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), "executed content");
        let p = read_proposal_json(&world, &res.token);
        assert_eq!(p["status"], "executed");
        let events = p["events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            2,
            "history must keep proposed + executed events"
        );
        assert_eq!(events[0]["kind"], "proposed");
        assert_eq!(events[1]["kind"], "executed");
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn verify_reports_match_after_execution() {
        let world = temp_world("verify-match");
        let content_file = write_temp_file(&world, "input.txt", "verify me");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        approve(&res.token, &world, true, None).expect("approve");
        let v = verify(&res.token, &world).expect("verify");
        assert_eq!(v.verdict, "MATCH");
        assert_eq!(v.claimed_sha256, sha256_hex(b"verify me"));
        assert_eq!(
            v.current_sha256.as_deref(),
            Some(sha256_hex(b"verify me").as_str())
        );
        let text = format_verify(&v);
        assert!(text.contains("MATCH"));
        assert!(text.contains(&v.claimed_sha256));
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn verify_reports_diverged_when_file_modified() {
        let world = temp_world("verify-diverged");
        let content_file = write_temp_file(&world, "input.txt", "original");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        approve(&res.token, &world, true, None).expect("approve");
        fs::write(world.join("target.txt"), "tampered").expect("tamper");
        let v = verify(&res.token, &world).expect("verify");
        assert_eq!(v.verdict, "DIVERGED");
        assert_eq!(v.claimed_sha256, sha256_hex(b"original"));
        assert_eq!(
            v.current_sha256.as_deref(),
            Some(sha256_hex(b"tampered").as_str())
        );
        let text = format_verify(&v);
        assert!(text.contains("DIVERGED"));
        assert!(
            text.contains(&v.claimed_sha256),
            "both hashes shown: claimed"
        );
        assert!(
            text.contains(v.current_sha256.as_ref().unwrap()),
            "both hashes shown: current"
        );
        let _ = fs::remove_dir_all(&world);
    }

    #[test]
    fn approve_refuses_when_content_file_changed_since_propose() {
        let world = temp_world("toctou");
        let content_file = write_temp_file(&world, "input.txt", "original");
        let res =
            propose("write-file", "target.txt", &content_file, &world).expect("propose succeeds");
        fs::write(&content_file, "changed").expect("modify content file");
        let err = approve(&res.token, &world, true, None).expect_err("must refuse on sha mismatch");
        let msg = err.to_string();
        assert!(
            msg.contains("sha256 mismatch") || msg.contains("changed since propose"),
            "{msg}"
        );
        assert!(
            !world.join("target.txt").exists(),
            "must not execute on mismatch"
        );
        let _ = fs::remove_dir_all(&world);
    }
}
