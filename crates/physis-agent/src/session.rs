//! Durable, event-sourced agent session.
//!
//! An agent session is a first-class object rather than a conversation: a goal,
//! the world revision it started from, the cards it was scoped to, the worker
//! and worktree that ran them, the actions and receipts that prove what
//! happened, the review verdict, and the world delta observed after it ended.
//!
//! The canonical observation log is the store. One `session:<id>` subject
//! carries one JSON event per observation, so the record is append-only and
//! every field a session claims has a seq behind it. Nothing is certified
//! truth: the session is evidence, and a receipt is only as good as the command
//! it names.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use physis_store::{append_observation, load_observations, StorePaths};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Observation source for session events. A session event is never confused
/// with a file/git observation by a `--source` filter.
pub const SESSION_SOURCE: &str = "agent-session";

/// Subject prefix for one session's event stream.
pub const SESSION_PREFIX: &str = "session:";

/// Cap on the subjects carried by a finish event. The count is exact; the list
/// is a bounded sample and says so.
pub const MAX_DELTA_SUBJECTS: usize = 100;

/// Three-valued verdict. A skipped check is `Unverifiable`, never a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    Pass,
    Fail,
    Unverifiable,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Unverifiable => "UNVERIFIABLE",
        }
    }
}

/// One event in a session's append-only stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    Started {
        goal: String,
        actor: String,
        /// Workspace root the session was opened against.
        root: String,
        /// World revision at start, as the caller measured it.
        base_revision: String,
        /// Canonical id of the context packet the session opened with, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_packet: Option<String>,
    },
    Card {
        id: String,
        title: String,
        /// Command that decides the card; an empty gate is not a card.
        gate: String,
        #[serde(default)]
        files: Vec<String>,
    },
    Worker {
        id: String,
        /// Registered adapter id, never a raw executable path.
        adapter: String,
        worktree: String,
        branch: String,
        /// Process id of the running harness, when one was bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        /// Host the harness runs on, so a session is not assumed local.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        /// Session id the harness itself reports, for reattachment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        native_session: Option<String>,
    },
    Action {
        tool: String,
        summary: String,
        /// Observation the action itself left behind, when it left one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observation_seq: Option<u64>,
        /// The harness's own id for the call, when the action came from a
        /// streamed harness event rather than a human. Two actions with the same
        /// `call_id` are the same call replayed, not two calls.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    Receipt {
        card: String,
        verdict: Verdict,
        /// Exact command the verdict came from.
        command: String,
        /// sha256 of the captured output; the excerpt below is bounded.
        output_sha256: String,
        #[serde(default)]
        output_excerpt: String,
    },
    Review {
        verdict: Verdict,
        by: String,
        #[serde(default)]
        note: String,
    },
    /// A resume point recorded by Physis itself, independent of the harness.
    ///
    /// `native_session` above is the *harness's* handle: it expires when the
    /// harness forgets it, and a different machine cannot use it. A checkpoint
    /// is what this record can always answer on its own — the worktree, the
    /// branch, the world revision at that moment, the tool calls made so far,
    /// and a one-line note of what was in flight. `session resume` reads the
    /// last one; nothing about reattachment then depends on a live pid.
    Checkpoint {
        /// World revision when the checkpoint was taken.
        revision: String,
        /// Worktree the session holds, absolute.
        worktree: String,
        branch: String,
        /// Tool calls recorded before this point, so a resumer knows what was
        /// already done without replaying the stream.
        actions: u64,
        /// Free text: what was in flight, or what to do next.
        #[serde(default)]
        note: String,
    },
    Finished {
        /// World revision after the session, as the caller measured it.
        revision: String,
        /// Observations this session can be shown to have caused: an action
        /// cited their seq, or their producer names this session. Never
        /// "everything appended while I was running" — see `unattributed`.
        observations: u64,
        /// Bounded sample of their subjects; the count above is exact.
        subjects: Vec<String>,
        /// Seq of every counted observation, so the delta can be re-checked
        /// without trusting the count. Absent in events written before
        /// 2026-12-01, where it folds as empty.
        #[serde(default)]
        cited: Vec<u64>,
        /// Non-session observations appended during the session that nothing
        /// attributes to it. Reported, never claimed.
        #[serde(default)]
        unattributed: u64,
    },
}

impl SessionEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            SessionEvent::Started { .. } => "started",
            SessionEvent::Card { .. } => "card",
            SessionEvent::Worker { .. } => "worker",
            SessionEvent::Action { .. } => "action",
            SessionEvent::Receipt { .. } => "receipt",
            SessionEvent::Review { .. } => "review",
            SessionEvent::Checkpoint { .. } => "checkpoint",
            SessionEvent::Finished { .. } => "finished",
        }
    }
}

/// One event with the seq that records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedEvent {
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub event: SessionEvent,
}

/// A card as folded from the stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub gate: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worker {
    pub id: String,
    pub adapter: String,
    pub worktree: String,
    pub branch: String,
    pub pid: Option<u32>,
    pub host: Option<String>,
    pub native_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub tool: String,
    pub summary: String,
    pub observation_seq: Option<u64>,
    /// Harness call id, when this action came from a streamed tool event.
    #[serde(default)]
    pub call_id: Option<String>,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub card: String,
    pub verdict: Verdict,
    pub command: String,
    pub output_sha256: String,
    pub output_excerpt: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub verdict: Verdict,
    pub by: String,
    pub note: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finished {
    pub revision: String,
    pub observations: u64,
    pub subjects: Vec<String>,
    pub cited: Vec<u64>,
    pub unattributed: u64,
    pub seq: u64,
}

/// The folded session. Built only from recorded events, never from a caller's
/// summary of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub goal: String,
    pub actor: String,
    pub root: String,
    pub base_revision: String,
    pub context_packet: Option<String>,
    pub started_at: DateTime<Utc>,
    pub start_seq: u64,
    pub events: Vec<RecordedEvent>,
    pub cards: Vec<Card>,
    pub workers: Vec<Worker>,
    pub actions: Vec<Action>,
    pub receipts: Vec<Receipt>,
    pub review: Option<Review>,
    /// Resume points in the order they were taken; `resume` reads the last.
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    pub finished: Option<Finished>,
}

/// One folded checkpoint: the last one answers "where does this resume".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub revision: String,
    pub worktree: String,
    pub branch: String,
    pub actions: u64,
    pub note: String,
    pub seq: u64,
}

impl SessionRecord {
    pub fn is_finished(&self) -> bool {
        self.finished.is_some()
    }

    /// Receipts that say PASS. A finish requires at least one.
    pub fn passes(&self) -> usize {
        self.receipts
            .iter()
            .filter(|r| r.verdict == Verdict::Pass)
            .count()
    }

    /// The most recent resume point, if the session has one.
    pub fn latest_checkpoint(&self) -> Option<&Checkpoint> {
        self.checkpoints.last()
    }
}

/// A short list row for `session list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub goal: String,
    pub actor: String,
    pub started_at: DateTime<Utc>,
    pub cards: usize,
    pub receipts: usize,
    pub passes: usize,
    pub finished: bool,
}

fn subject(id: &str) -> String {
    format!("{SESSION_PREFIX}{id}")
}

/// Validate and normalise a session id. Reuses the lineage rule, so a session
/// id is safe as a store key and as a CLI argument.
pub fn validate_id(id: &str) -> Result<String> {
    physis_runtime::session_prefix::sanitize_session(id)
        .map(str::to_string)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn event_observation(id: &str, event: &SessionEvent) -> Result<Observation> {
    let body = serde_json::to_string(event).context("session event is not JSON-serializable")?;
    let obs = Observation::new(SESSION_SOURCE, subject(id))
        .with_body(body)
        .prop("event", event.kind())
        .prop("session_id", id);
    Ok(obs)
}

/// Open a session. Refuses a duplicate id instead of appending a second
/// `started` event, so a re-run cannot silently fork one session's evidence.
pub fn start_session(
    paths: &StorePaths,
    id: &str,
    goal: &str,
    actor: &str,
    root: &str,
    base_revision: &str,
    context_packet: Option<&str>,
) -> Result<SessionRecord> {
    let id = validate_id(id)?;
    if goal.trim().is_empty() {
        bail!("session goal is required");
    }
    if actor.trim().is_empty() {
        bail!("session actor is required");
    }
    if load_session(paths, &id)?.is_some() {
        bail!("session `{id}` already exists; use a new id or `session show {id}`");
    }
    let event = SessionEvent::Started {
        goal: goal.to_string(),
        actor: actor.to_string(),
        root: root.to_string(),
        base_revision: base_revision.to_string(),
        context_packet: context_packet.map(str::to_string),
    };
    let saved = append_observation(paths, event_observation(&id, &event)?)
        .with_context(|| format!("cannot append start of session `{id}`"))?;
    let mut record = empty_record(&id, saved.at, saved.seq, &event);
    record.events.push(RecordedEvent {
        seq: saved.seq,
        at: saved.at,
        event,
    });
    Ok(record)
}

fn empty_record(id: &str, at: DateTime<Utc>, seq: u64, event: &SessionEvent) -> SessionRecord {
    let (goal, actor, root, base_revision, context_packet) = match event {
        SessionEvent::Started {
            goal,
            actor,
            root,
            base_revision,
            context_packet,
        } => (
            goal.clone(),
            actor.clone(),
            root.clone(),
            base_revision.clone(),
            context_packet.clone(),
        ),
        _ => unreachable!("empty_record is only built from Started"),
    };
    SessionRecord {
        id: id.to_string(),
        goal,
        actor,
        root,
        base_revision,
        context_packet,
        started_at: at,
        start_seq: seq,
        events: Vec::new(),
        cards: Vec::new(),
        workers: Vec::new(),
        actions: Vec::new(),
        receipts: Vec::new(),
        review: None,
        checkpoints: Vec::new(),
        finished: None,
    }
}

/// Append one non-terminal event to an open session.
pub fn append_event(paths: &StorePaths, id: &str, event: SessionEvent) -> Result<SessionRecord> {
    let id = validate_id(id)?;
    if matches!(event, SessionEvent::Started { .. }) {
        bail!("a session has exactly one started event");
    }
    if matches!(event, SessionEvent::Finished { .. }) {
        bail!("finish a session with `finish_session`, which computes the delta");
    }
    let mut record =
        load_session(paths, &id)?.ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
    if record.is_finished() {
        bail!("session `{id}` is already finished");
    }
    validate_event(&record, &event)?;
    let saved = append_observation(paths, event_observation(&id, &event)?)
        .with_context(|| format!("cannot append {} to session `{id}`", event.kind()))?;
    let recorded = RecordedEvent {
        seq: saved.seq,
        at: saved.at,
        event,
    };
    apply(&mut record, &recorded)?;
    record.events.push(recorded);
    Ok(record)
}

fn validate_event(record: &SessionRecord, event: &SessionEvent) -> Result<()> {
    match event {
        SessionEvent::Card {
            id, title, gate, ..
        } => {
            if id.trim().is_empty() || title.trim().is_empty() {
                bail!("card id and title are required");
            }
            if gate.trim().is_empty() {
                bail!("card `{id}` has no gate: a card without a check is a wish");
            }
            if record.cards.iter().any(|c| c.id == *id) {
                bail!("card `{id}` already exists in this session");
            }
        }
        SessionEvent::Worker { id, adapter, .. } => {
            if id.trim().is_empty() || adapter.trim().is_empty() {
                bail!("worker id and adapter are required");
            }
            if record.workers.iter().any(|w| w.id == *id) {
                bail!("worker `{id}` already exists in this session");
            }
        }
        SessionEvent::Receipt { card, command, .. } => {
            if !record.cards.iter().any(|c| c.id == *card) {
                bail!("receipt names unknown card `{card}`; record the card first");
            }
            if command.trim().is_empty() {
                bail!(
                    "receipt for `{card}` names no command; a verdict without one is unverifiable"
                );
            }
        }
        SessionEvent::Action { tool, call_id, .. } => {
            if tool.trim().is_empty() {
                bail!("action names no tool");
            }
            // A replayed stream reports the same call again. Recording it twice
            // would make the action count depend on how a harness retries, so
            // an already-recorded call id is refused rather than duplicated.
            if let Some(call) = call_id {
                if record
                    .actions
                    .iter()
                    .any(|a| a.call_id.as_deref() == Some(call.as_str()))
                {
                    bail!("call `{call}` is already recorded in this session");
                }
            }
        }
        SessionEvent::Review { by, .. } => {
            if by.trim().is_empty() {
                bail!("review names no reviewer");
            }
            if record.review.is_some() {
                bail!("this session already has a review");
            }
        }
        SessionEvent::Checkpoint {
            revision, worktree, ..
        } => {
            if revision.trim().is_empty() {
                bail!("checkpoint names no world revision; it cannot anchor a resume");
            }
            if worktree.trim().is_empty() {
                bail!("checkpoint names no worktree; it cannot anchor a resume");
            }
            if record.is_finished() {
                bail!("this session is finished; a checkpoint on it means nothing");
            }
        }
        SessionEvent::Started { .. } | SessionEvent::Finished { .. } => {
            unreachable!("rejected above")
        }
    }
    Ok(())
}

fn apply(record: &mut SessionRecord, recorded: &RecordedEvent) -> Result<()> {
    match &recorded.event {
        SessionEvent::Started { .. } => bail!("duplicate started event"),
        SessionEvent::Card {
            id,
            title,
            gate,
            files,
        } => record.cards.push(Card {
            id: id.clone(),
            title: title.clone(),
            gate: gate.clone(),
            files: files.clone(),
        }),
        SessionEvent::Worker {
            id,
            adapter,
            worktree,
            branch,
            pid,
            host,
            native_session,
        } => record.workers.push(Worker {
            id: id.clone(),
            adapter: adapter.clone(),
            worktree: worktree.clone(),
            branch: branch.clone(),
            pid: *pid,
            host: host.clone(),
            native_session: native_session.clone(),
        }),
        SessionEvent::Action {
            tool,
            summary,
            observation_seq,
            call_id,
        } => record.actions.push(Action {
            tool: tool.clone(),
            summary: summary.clone(),
            observation_seq: *observation_seq,
            call_id: call_id.clone(),
            seq: recorded.seq,
        }),
        SessionEvent::Receipt {
            card,
            verdict,
            command,
            output_sha256,
            output_excerpt,
        } => record.receipts.push(Receipt {
            card: card.clone(),
            verdict: *verdict,
            command: command.clone(),
            output_sha256: output_sha256.clone(),
            output_excerpt: output_excerpt.clone(),
            seq: recorded.seq,
        }),
        SessionEvent::Review { verdict, by, note } => {
            record.review = Some(Review {
                verdict: *verdict,
                by: by.clone(),
                note: note.clone(),
                seq: recorded.seq,
            })
        }
        SessionEvent::Checkpoint {
            revision,
            worktree,
            branch,
            actions,
            note,
        } => record.checkpoints.push(Checkpoint {
            revision: revision.clone(),
            worktree: worktree.clone(),
            branch: branch.clone(),
            actions: *actions,
            note: note.clone(),
            seq: recorded.seq,
        }),
        SessionEvent::Finished {
            revision,
            observations,
            subjects,
            cited,
            unattributed,
        } => {
            record.finished = Some(Finished {
                revision: revision.clone(),
                observations: *observations,
                subjects: subjects.clone(),
                cited: cited.clone(),
                unattributed: *unattributed,
                seq: recorded.seq,
            })
        }
    }
    Ok(())
}

/// Finish an open session when it has evidence: a PASS receipt, a PASS review,
/// and no FAIL receipt left standing. The world delta is computed from the log,
/// never accepted from the caller.
pub fn finish_session(paths: &StorePaths, id: &str, revision: &str) -> Result<SessionRecord> {
    let id = validate_id(id)?;
    let mut record =
        load_session(paths, &id)?.ok_or_else(|| anyhow::anyhow!("unknown session `{id}`"))?;
    if record.is_finished() {
        bail!("session `{id}` is already finished");
    }
    if record.passes() == 0 {
        bail!("session `{id}` has no PASS receipt; record the gate's verdict first");
    }
    let failures = record
        .receipts
        .iter()
        .filter(|r| r.verdict != Verdict::Pass)
        .count();
    if failures > 0 {
        bail!("session `{id}` has {failures} non-PASS receipt(s); finish only a clean session");
    }
    match &record.review {
        Some(review) if review.verdict == Verdict::Pass => {}
        Some(review) => bail!(
            "session `{id}` review is {}; a non-PASS review cannot finish it",
            review.verdict.as_str()
        ),
        None => bail!("session `{id}` has no review; finish requires the verifier's verdict"),
    }
    // Attribution, not proximity. An observation belongs to this session only
    // when an action cites its seq, or when the writer stamped this session on
    // it. "Appended after I started" is not evidence: a watcher, a build or a
    // second agent can append at any time, and folding that in would let a
    // session claim work it never did.
    let (all, _truncated) = load_observations(&paths.observations());
    let mut cited: Vec<u64> = Vec::new();
    for action in &record.actions {
        let Some(seq) = action.observation_seq else {
            continue;
        };
        let found = all.iter().find(|obs| obs.seq == seq).ok_or_else(|| {
            anyhow::anyhow!(
                "action `{}` cites observation #{seq}, which is not in the log; \
                     the citation is unverifiable, so the session cannot finish",
                action.tool
            )
        })?;
        if seq <= record.start_seq {
            bail!(
                "action `{}` cites observation #{seq}, which predates the session start \
                 (start seq {}); a delta cannot include it",
                action.tool,
                record.start_seq
            );
        }
        if found.source.0 == SESSION_SOURCE {
            bail!(
                "action `{}` cites session bookkeeping #{seq}; cite the world observation \
                 the action produced, not the session event",
                action.tool
            );
        }
        if !cited.contains(&seq) {
            cited.push(seq);
        }
    }
    for obs in &all {
        if obs.seq <= record.start_seq || obs.source.0 == SESSION_SOURCE || cited.contains(&obs.seq)
        {
            continue;
        }
        let stamped = obs
            .get("physis_session_id")
            .map(|v| v == id)
            .unwrap_or(false);
        if stamped {
            cited.push(obs.seq);
        }
    }
    cited.sort_unstable();
    let mut subjects: Vec<String> = Vec::new();
    let mut unattributed = 0u64;
    for obs in &all {
        if obs.seq <= record.start_seq || obs.source.0 == SESSION_SOURCE {
            continue;
        }
        if !cited.contains(&obs.seq) {
            unattributed += 1;
            continue;
        }
        if subjects.len() < MAX_DELTA_SUBJECTS && !subjects.contains(&obs.subject) {
            subjects.push(obs.subject.clone());
        }
    }
    let event = SessionEvent::Finished {
        revision: revision.to_string(),
        observations: cited.len() as u64,
        subjects,
        cited: cited.clone(),
        unattributed,
    };
    let saved = append_observation(paths, event_observation(&id, &event)?)
        .with_context(|| format!("cannot append finish of session `{id}`"))?;
    let recorded = RecordedEvent {
        seq: saved.seq,
        at: saved.at,
        event,
    };
    apply(&mut record, &recorded)?;
    record.events.push(recorded);
    Ok(record)
}

/// Fold one session from the log. `None` means no event for that id; a corrupt
/// event is an error naming its seq, never a silently skipped row.
pub fn load_session(paths: &StorePaths, id: &str) -> Result<Option<SessionRecord>> {
    let id = validate_id(id)?;
    let target = subject(&id);
    let (all, _truncated) = load_observations(&paths.observations());
    let mut events: Vec<RecordedEvent> = Vec::new();
    for obs in &all {
        if obs.subject != target {
            continue;
        }
        let event: SessionEvent = serde_json::from_str(&obs.body).with_context(|| {
            format!(
                "session `{id}` event at seq {} is not a session event: {}",
                obs.seq, obs.body
            )
        })?;
        events.push(RecordedEvent {
            seq: obs.seq,
            at: obs.at,
            event,
        });
    }
    if events.is_empty() {
        return Ok(None);
    }
    events.sort_by_key(|e| e.seq);
    let first = match &events[0].event {
        SessionEvent::Started { .. } => &events[0],
        other => bail!(
            "session `{id}` first event is {}, not started",
            other.kind()
        ),
    };
    let mut record = empty_record(&id, first.at, first.seq, &first.event);
    for recorded in events.iter().skip(1) {
        apply(&mut record, recorded)?;
    }
    record.events = events;
    Ok(Some(record))
}

/// Every session, newest first. Parses the log once for all sessions.
pub fn list_sessions(paths: &StorePaths) -> Result<Vec<SessionSummary>> {
    let (all, _truncated) = load_observations(&paths.observations());
    let mut by_id: std::collections::BTreeMap<String, Vec<RecordedEvent>> =
        std::collections::BTreeMap::new();
    for obs in &all {
        let Some(id) = obs.subject.strip_prefix(SESSION_PREFIX) else {
            continue;
        };
        if obs.source.0 != SESSION_SOURCE {
            continue;
        }
        let event: SessionEvent = serde_json::from_str(&obs.body).with_context(|| {
            format!(
                "session `{id}` event at seq {} is not a session event: {}",
                obs.seq, obs.body
            )
        })?;
        by_id
            .entry(id.to_string())
            .or_default()
            .push(RecordedEvent {
                seq: obs.seq,
                at: obs.at,
                event,
            });
    }
    let mut out = Vec::with_capacity(by_id.len());
    for (id, mut events) in by_id {
        events.sort_by_key(|e| e.seq);
        let first = match events.first() {
            Some(e) if matches!(e.event, SessionEvent::Started { .. }) => e,
            _ => bail!("session `{id}` has no started event"),
        };
        let mut record = empty_record(&id, first.at, first.seq, &first.event);
        for recorded in events.iter().skip(1) {
            apply(&mut record, recorded)?;
        }
        out.push(SessionSummary {
            id: record.id.clone(),
            goal: record.goal.clone(),
            actor: record.actor.clone(),
            started_at: record.started_at,
            cards: record.cards.len(),
            receipts: record.receipts.len(),
            passes: record.passes(),
            finished: record.is_finished(),
        });
    }
    // Newest first. `sort_by_key` with `Reverse`, not a comparator closure:
    // clippy flags the closure and the gate runs with -D warnings.
    out.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    Ok(out)
}

/// sha256 of a receipt's captured output. The excerpt kept in the event is
/// capped by the caller; the digest is over the bytes the caller hashed.
pub fn output_digest(output: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(output);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &tempfile::TempDir) -> StorePaths {
        StorePaths::new(dir.path().join("store"))
    }

    fn start(paths: &StorePaths) -> SessionRecord {
        start_session(
            paths,
            "s1",
            "make one session work",
            "tester",
            "/tmp/world",
            "rev-1",
            Some("ctx:1"),
        )
        .unwrap()
    }

    fn pass_receipt(paths: &StorePaths) {
        append_event(
            paths,
            "s1",
            SessionEvent::Card {
                id: "c1".into(),
                title: "add the record".into(),
                gate: "cargo test -p physis-agent".into(),
                files: vec!["crates/physis-agent/src/session.rs".into()],
            },
        )
        .unwrap();
        append_event(
            paths,
            "s1",
            SessionEvent::Receipt {
                card: "c1".into(),
                verdict: Verdict::Pass,
                command: "cargo test -p physis-agent".into(),
                output_sha256: output_digest(b"ok"),
                output_excerpt: "ok".into(),
            },
        )
        .unwrap();
        append_event(
            paths,
            "s1",
            SessionEvent::Review {
                verdict: Verdict::Pass,
                by: "reviewer".into(),
                note: "gate re-run".into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn fold_carries_every_claimed_field_and_the_delta() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        let started = start(&p);
        assert_eq!(started.base_revision, "rev-1");
        assert_eq!(started.context_packet.as_deref(), Some("ctx:1"));

        pass_receipt(&p);
        append_event(
            &p,
            "s1",
            SessionEvent::Worker {
                id: "w1".into(),
                adapter: "free-agent".into(),
                worktree: "/tmp/wt".into(),
                branch: "feat/s1".into(),
                pid: Some(4242),
                host: Some("pansa".into()),
                native_session: Some("ses_abc".into()),
            },
        )
        .unwrap();
        // The observation the action produced, cited by seq: the only thing a
        // session may claim.
        let produced = append_observation(
            &p,
            Observation::new("test", "file:a.rs").with_body("changed"),
        )
        .unwrap();
        // And a subshell row must stay out of it.
        append_observation(
            &p,
            Observation::new(SESSION_SOURCE, "session:other").with_body("{}"),
        )
        .unwrap();
        append_event(
            &p,
            "s1",
            SessionEvent::Action {
                tool: "physis.act".into(),
                summary: "wrote the record".into(),
                observation_seq: Some(produced.seq),
                call_id: None,
            },
        )
        .unwrap();

        let done = finish_session(&p, "s1", "rev-2").unwrap();
        assert!(done.is_finished());
        let fin = done.finished.as_ref().unwrap();
        assert_eq!(fin.revision, "rev-2");
        assert_eq!(fin.observations, 1, "the cited observation counts");
        assert_eq!(fin.cited, vec![produced.seq]);
        assert_eq!(fin.unattributed, 0);
        assert_eq!(fin.subjects, vec!["file:a.rs".to_string()]);
        assert_eq!(done.cards.len(), 1);
        assert_eq!(done.workers.len(), 1);
        assert_eq!(done.workers[0].pid, Some(4242));
        assert_eq!(done.workers[0].host.as_deref(), Some("pansa"));
        assert_eq!(done.workers[0].native_session.as_deref(), Some("ses_abc"));
        assert_eq!(done.actions.len(), 1);
        assert_eq!(done.receipts.len(), 1);
        assert_eq!(done.passes(), 1);
        assert_eq!(done.review.as_ref().unwrap().by, "reviewer");

        let loaded = load_session(&p, "s1").unwrap().unwrap();
        assert_eq!(loaded, done, "fold from the log equals the write path");
    }

    /// The defect this module used to have: proximity counted as ownership.
    #[test]
    fn an_unrelated_observation_is_never_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        append_observation(&p, Observation::new("fs", "file:untouched.rs")).unwrap();
        let done = finish_session(&p, "s1", "rev-2").unwrap();
        let fin = done.finished.as_ref().unwrap();
        assert_eq!(fin.observations, 0, "no action cites it, so it is not ours");
        assert!(fin.cited.is_empty());
        assert_eq!(fin.unattributed, 1, "but the log says it happened");
        assert!(fin.subjects.is_empty());
    }

    #[test]
    fn a_worker_stamped_observation_is_claimed_without_a_citation() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        let obs = append_observation(
            &p,
            Observation::new("write", "file:b.rs").prop("physis_session_id", "s1"),
        )
        .unwrap();
        append_observation(
            &p,
            Observation::new("write", "file:c.rs").prop("physis_session_id", "s2"),
        )
        .unwrap();
        let fin = finish_session(&p, "s1", "rev-2").unwrap().finished.unwrap();
        assert_eq!(fin.cited, vec![obs.seq]);
        assert_eq!(fin.observations, 1);
        assert_eq!(fin.unattributed, 1, "s2's write is not ours");
    }

    #[test]
    fn a_citation_appearing_twice_is_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        let obs = append_observation(&p, Observation::new("fs", "file:d.rs")).unwrap();
        for _ in 0..2 {
            append_event(
                &p,
                "s1",
                SessionEvent::Action {
                    tool: "physis.act".into(),
                    summary: "wrote d".into(),
                    observation_seq: Some(obs.seq),
                    call_id: None,
                },
            )
            .unwrap();
        }
        let fin = finish_session(&p, "s1", "rev-2").unwrap().finished.unwrap();
        assert_eq!(fin.cited, vec![obs.seq]);
        assert_eq!(fin.observations, 1);
    }

    #[test]
    fn two_concurrent_sessions_claim_only_their_own_work() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        start_session(
            &p,
            "s2",
            "other goal",
            "tester",
            "/tmp/world",
            "rev-1",
            None,
        )
        .unwrap();
        let mine = append_observation(&p, Observation::new("fs", "file:mine.rs")).unwrap();
        let theirs = append_observation(
            &p,
            Observation::new("fs", "file:theirs.rs").prop("physis_session_id", "s2"),
        )
        .unwrap();
        for (id, seq) in [("s1", mine.seq), ("s2", theirs.seq)] {
            append_event(
                &p,
                id,
                SessionEvent::Action {
                    tool: "physis.act".into(),
                    summary: "write".into(),
                    observation_seq: Some(seq),
                    call_id: None,
                },
            )
            .unwrap();
        }
        // Finish both: each needs its own receipt and review.
        for id in ["s1", "s2"] {
            append_event(
                &p,
                id,
                SessionEvent::Card {
                    id: "c1".into(),
                    title: "t".into(),
                    gate: "true".into(),
                    files: vec![],
                },
            )
            .unwrap();
            append_event(
                &p,
                id,
                SessionEvent::Receipt {
                    card: "c1".into(),
                    verdict: Verdict::Pass,
                    command: "true".into(),
                    output_sha256: output_digest(b"ok"),
                    output_excerpt: "ok".into(),
                },
            )
            .unwrap();
            append_event(
                &p,
                id,
                SessionEvent::Review {
                    verdict: Verdict::Pass,
                    by: "reviewer".into(),
                    note: "".into(),
                },
            )
            .unwrap();
        }
        let one = finish_session(&p, "s1", "rev-2").unwrap();
        let two = finish_session(&p, "s2", "rev-2").unwrap();
        assert_eq!(one.finished.unwrap().cited, vec![mine.seq]);
        assert_eq!(two.finished.unwrap().cited, vec![theirs.seq]);
    }

    #[test]
    fn an_unverifiable_citation_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        append_event(
            &p,
            "s1",
            SessionEvent::Action {
                tool: "physis.act".into(),
                summary: "wrote".into(),
                observation_seq: Some(999),
                call_id: None,
            },
        )
        .unwrap();
        let err = finish_session(&p, "s1", "rev-2").unwrap_err().to_string();
        assert!(err.contains("not in the log"), "{err}");
    }

    #[test]
    fn a_citation_before_the_session_started_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        let started = start(&p);
        pass_receipt(&p);
        append_event(
            &p,
            "s1",
            SessionEvent::Action {
                tool: "physis.act".into(),
                summary: "cited the start".into(),
                observation_seq: Some(started.start_seq),
                call_id: None,
            },
        )
        .unwrap();
        let err = finish_session(&p, "s1", "rev-2").unwrap_err().to_string();
        assert!(err.contains("predates the session start"), "{err}");
    }

    /// A checkpoint is what the record can answer without the harness: worktree,
    /// branch, revision, and how much was already done.
    #[test]
    fn a_checkpoint_records_where_the_work_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        append_event(
            &p,
            "s1",
            SessionEvent::Action {
                tool: "bash".into(),
                summary: "echo hello > made.txt [completed]".into(),
                observation_seq: None,
                call_id: Some("call-1".into()),
            },
        )
        .unwrap();
        append_event(
            &p,
            "s1",
            SessionEvent::Checkpoint {
                revision: "rev-3".into(),
                worktree: "/tmp/wt".into(),
                branch: "feat/s1".into(),
                actions: 1,
                note: "half way".into(),
            },
        )
        .unwrap();
        let record = load_session(&p, "s1").unwrap().unwrap();
        let cp = record.latest_checkpoint().expect("a checkpoint must fold");
        assert_eq!(cp.revision, "rev-3");
        assert_eq!(cp.worktree, "/tmp/wt");
        assert_eq!(cp.branch, "feat/s1");
        assert_eq!(cp.actions, 1);
        assert_eq!(cp.note, "half way");
        assert_eq!(record.actions[0].call_id.as_deref(), Some("call-1"));
    }

    #[test]
    fn a_later_checkpoint_supersedes_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        for (rev, actions) in [("rev-2", 0u64), ("rev-3", 4u64)] {
            append_event(
                &p,
                "s1",
                SessionEvent::Checkpoint {
                    revision: rev.into(),
                    worktree: "/tmp/wt".into(),
                    branch: "b".into(),
                    actions,
                    note: String::new(),
                },
            )
            .unwrap();
        }
        let record = load_session(&p, "s1").unwrap().unwrap();
        assert_eq!(record.checkpoints.len(), 2);
        let cp = record.latest_checkpoint().unwrap();
        assert_eq!(cp.revision, "rev-3");
        assert_eq!(cp.actions, 4, "the latest is what a resumer reads");
    }

    #[test]
    fn a_checkpoint_that_anchors_nothing_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        for (revision, worktree) in [("", "/tmp/wt"), ("rev-2", "")] {
            let err = append_event(
                &p,
                "s1",
                SessionEvent::Checkpoint {
                    revision: revision.into(),
                    worktree: worktree.into(),
                    branch: "b".into(),
                    actions: 0,
                    note: String::new(),
                },
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("cannot anchor a resume"), "{err}");
        }
        // And a finished session cannot gain one: it would mean nothing.
        finish_session(&p, "s1", "rev-2").unwrap();
        let err = append_event(
            &p,
            "s1",
            SessionEvent::Checkpoint {
                revision: "rev-2".into(),
                worktree: "/tmp/wt".into(),
                branch: "b".into(),
                actions: 0,
                note: String::new(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("finished"), "{err}");
    }

    /// A replayed stream reports the same call twice. Counting it twice would
    /// make the action count depend on how the harness retried.
    #[test]
    fn a_replayed_call_id_is_refused_rather_than_counted_twice() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        let action = |seq: Option<u64>| SessionEvent::Action {
            tool: "bash".into(),
            summary: "echo hi".into(),
            observation_seq: seq,
            call_id: Some("call-7".into()),
        };
        append_event(&p, "s1", action(None)).unwrap();
        let err = append_event(&p, "s1", action(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("already recorded"), "{err}");
        // An action without a call id is a human note, not a replay: allowed.
        append_event(
            &p,
            "s1",
            SessionEvent::Action {
                tool: "note".into(),
                summary: "looked at it".into(),
                observation_seq: None,
                call_id: None,
            },
        )
        .unwrap();
        let record = load_session(&p, "s1").unwrap().unwrap();
        assert_eq!(record.actions.len(), 2, "one call plus one human note");
    }

    #[test]
    fn a_finish_event_written_before_attribution_still_folds() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        // The pre-2026-12-01 shape: no `cited`, no `unattributed`.
        let body =
            r#"{"event":"finished","revision":"rev-2","observations":4,"subjects":["file:a.rs"]}"#;
        append_observation(
            &p,
            Observation::new(SESSION_SOURCE, "session:s1").with_body(body),
        )
        .unwrap();
        let loaded = load_session(&p, "s1").unwrap().unwrap();
        let fin = loaded.finished.expect("old finish still folds");
        assert_eq!(fin.observations, 4);
        assert_eq!(fin.subjects, vec!["file:a.rs".to_string()]);
        assert!(fin.cited.is_empty());
        assert_eq!(fin.unattributed, 0);
    }

    #[test]
    fn finish_refuses_without_pass_receipt_or_review() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        let err = finish_session(&p, "s1", "rev-2").unwrap_err().to_string();
        assert!(err.contains("no PASS receipt"), "{err}");

        append_event(
            &p,
            "s1",
            SessionEvent::Card {
                id: "c1".into(),
                title: "t".into(),
                gate: "true".into(),
                files: vec![],
            },
        )
        .unwrap();
        append_event(
            &p,
            "s1",
            SessionEvent::Receipt {
                card: "c1".into(),
                verdict: Verdict::Fail,
                command: "false".into(),
                output_sha256: output_digest(b""),
                output_excerpt: String::new(),
            },
        )
        .unwrap();
        let err = finish_session(&p, "s1", "rev-2").unwrap_err().to_string();
        assert!(err.contains("no PASS receipt"), "{err}");

        append_event(
            &p,
            "s1",
            SessionEvent::Receipt {
                card: "c1".into(),
                verdict: Verdict::Pass,
                command: "true".into(),
                output_sha256: output_digest(b""),
                output_excerpt: String::new(),
            },
        )
        .unwrap();
        let err = finish_session(&p, "s1", "rev-2").unwrap_err().to_string();
        assert!(err.contains("non-PASS receipt"), "{err}");

        // Remove the failing row from consideration by starting a clean session?
        // No: the log is append-only, so a clean session is a new id.
        let err = start_session(&p, "s1", "again", "tester", "/tmp", "rev-1", None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("already exists"), "{err}");
    }

    #[test]
    fn a_card_without_a_gate_or_a_receipt_for_an_unknown_card_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        let err = append_event(
            &p,
            "s1",
            SessionEvent::Card {
                id: "c1".into(),
                title: "t".into(),
                gate: "  ".into(),
                files: vec![],
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("no gate"), "{err}");

        let err = append_event(
            &p,
            "s1",
            SessionEvent::Receipt {
                card: "missing".into(),
                verdict: Verdict::Pass,
                command: "true".into(),
                output_sha256: output_digest(b""),
                output_excerpt: String::new(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown card"), "{err}");

        let err = append_event(
            &p,
            "s1",
            SessionEvent::Receipt {
                card: "c1".into(),
                verdict: Verdict::Pass,
                command: "  ".into(),
                output_sha256: output_digest(b""),
                output_excerpt: String::new(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown card"), "{err}");
    }

    #[test]
    fn a_corrupt_event_is_an_error_naming_its_seq() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        append_observation(
            &p,
            Observation::new(SESSION_SOURCE, "session:s1").with_body("not json"),
        )
        .unwrap();
        let err = load_session(&p, "s1").unwrap_err().to_string();
        assert!(err.contains("seq 1"), "{err}");
        assert!(err.contains("not a session event"), "{err}");
    }

    #[test]
    fn list_reports_each_session_and_its_evidence_counts() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        start(&p);
        pass_receipt(&p);
        start_session(&p, "s2", "second goal", "tester", "/tmp", "rev-9", None).unwrap();
        let rows = list_sessions(&p).unwrap();
        assert_eq!(rows.len(), 2);
        let s1 = rows.iter().find(|r| r.id == "s1").unwrap();
        assert_eq!(s1.cards, 1);
        assert_eq!(s1.receipts, 1);
        assert_eq!(s1.passes, 1);
        assert!(!s1.finished);
    }
}
