//! Jarvis input and bounded epistemic projection over the ONE Physis observation log.
//! Claims are assertions with provenance, not certified truths. No model required.
use anyhow::{bail, Context, Result};
use physis_kernel::Observation;
use physis_store::env::{self, Env};
use physis_store::{append_observation, append_observation_if, load_observations, StorePaths};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Predicate {
    IsA,
    PartOf,
    LocatedAt,
    Within,
    Before,
    Causes,
    Quality,
    Quantity,
    Position,
    State,
    ActsOn,
    AffectedBy,
    Possesses,
}
impl Predicate {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "is_a" | "isa" | "type" => Some(Self::IsA),
            "part_of" | "part" => Some(Self::PartOf),
            "located_at" | "at" | "in" => Some(Self::LocatedAt),
            "within" | "inside" => Some(Self::Within),
            "before" | "precedes" => Some(Self::Before),
            "causes" | "cause" => Some(Self::Causes),
            "quality" | "has_quality" => Some(Self::Quality),
            "quantity" | "has_quantity" => Some(Self::Quantity),
            "position" => Some(Self::Position),
            "state" => Some(Self::State),
            "acts_on" => Some(Self::ActsOn),
            "affected_by" => Some(Self::AffectedBy),
            "possesses" | "has" => Some(Self::Possesses),
            _ => None,
        }
    }
    pub fn category(self) -> &'static str {
        match self {
            Self::IsA | Self::PartOf => "substance/relation",
            Self::LocatedAt | Self::Within => "place",
            Self::Before => "time",
            Self::Causes | Self::ActsOn => "action",
            Self::AffectedBy => "passion",
            Self::Quality => "quality",
            Self::Quantity => "quantity",
            Self::Position => "position",
            Self::State => "state",
            Self::Possesses => "having",
        }
    }
    fn transitive(self) -> bool {
        matches!(self, Self::IsA | Self::PartOf | Self::Before | Self::Within)
    }
}
pub const ARISTOTELIAN_CATEGORIES: [&str; 10] = [
    "substance",
    "quantity",
    "quality",
    "relation",
    "place",
    "time",
    "position",
    "state",
    "action",
    "passion",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Claim {
    pub subject: String,
    pub predicate: Predicate,
    pub object: String,
    #[serde(default)]
    pub negated: bool,
    /// Named origin; "user" is an assertion, not an independent sensor.
    pub source: String,
    /// Optional ISO8601 validity label. We NEVER derive across different labels.
    #[serde(default)]
    pub at: Option<String>,
}
impl Claim {
    pub fn statement(&self) -> String {
        format!(
            "{}{} {:?} {}",
            if self.negated { "NOT " } else { "" },
            self.subject,
            self.predicate,
            self.object
        )
    }

    fn valid(&self) -> Result<()> {
        for s in [&self.subject, &self.object, &self.source] {
            if s.trim().is_empty() || s.len() > 512 || s.contains('\n') || s.contains('\r') {
                bail!("empty, multiline or overlong claim field");
            }
        }
        if let Some(at) = &self.at {
            if at.len() > 64 || at.contains('\n') {
                bail!("invalid time label")
            }
        }
        if self.subject == self.object
            && matches!(self.predicate, Predicate::Before | Predicate::PartOf)
            && !self.negated
        {
            bail!("strict before/part-of relation cannot be reflexive");
        }
        Ok(())
    }
    fn same_atom(&self, other: &Claim) -> bool {
        self.subject == other.subject
            && self.predicate == other.predicate
            && self.object == other.object
            && self.at == other.at
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Supported,
    Refuted,
    Contradictory,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Receipt {
    pub verdict: Verdict,
    pub positive_evidence: Vec<u64>,
    pub negative_evidence: Vec<u64>,
    /// A proof path carries the seq IDs of all supporting observations.
    pub derived_from: Vec<Vec<u64>>,
    pub category: &'static str,
    pub warning: &'static str,
}

pub fn record(root: &Path, claim: &Claim) -> Result<u64> {
    claim.valid()?;
    let paths = StorePaths::for_tree(root);
    let text = serde_json::to_string(claim)?;
    let receipt = append_observation(
        &paths,
        Observation::new(
            "epistemic",
            format!("claim:{}:{}", claim.subject, claim.object),
        )
        .with_body(text)
        .by("jarvis-interface"),
    )?;
    Ok(receipt.seq)
}

pub fn load(root: &Path) -> Vec<(u64, Claim)> {
    let paths = StorePaths::for_tree(root);
    let (observations, _) = load_observations(&paths.observations());
    observations
        .into_iter()
        .filter(|o| o.source.0 == "epistemic")
        .filter_map(|o| {
            serde_json::from_str::<Claim>(&o.body)
                .ok()
                .map(|c| (o.seq, c))
        })
        .collect()
}

fn evidence_path(query: &Claim, facts: &[(u64, Claim)]) -> Option<Vec<u64>> {
    if query.negated || !query.predicate.transitive() || query.subject == query.object {
        return None;
    }
    let mut queue: VecDeque<(String, Vec<u64>)> = VecDeque::new();
    queue.push_back((query.subject.clone(), Vec::new()));
    let mut seen = BTreeSet::new();
    seen.insert(query.subject.clone());
    // Bounded by the number of unique facts; no recursive explosion.
    while let Some((node, trail)) = queue.pop_front() {
        for (seq, fact) in facts {
            if fact.negated
                || fact.predicate != query.predicate
                || fact.at != query.at
                || fact.subject != node
            {
                continue;
            }
            let mut next = trail.clone();
            next.push(*seq);
            if fact.object == query.object {
                return Some(next);
            }
            if seen.insert(fact.object.clone()) && seen.len() <= 4096 {
                queue.push_back((fact.object.clone(), next));
            }
        }
    }
    None
}

/// A located_at fact followed by zero or more within facts has a valid
/// spatial containment proof. No distance/causation is inferred.
fn spatial_path(query: &Claim, facts: &[(u64, Claim)]) -> Option<Vec<u64>> {
    if query.predicate != Predicate::LocatedAt {
        return None;
    }
    for (seq, fact) in facts {
        if fact.negated
            || fact.predicate != Predicate::LocatedAt
            || fact.subject != query.subject
            || fact.at != query.at
        {
            continue;
        }
        let region = Claim {
            subject: fact.object.clone(),
            predicate: Predicate::Within,
            object: query.object.clone(),
            negated: false,
            source: query.source.clone(),
            at: query.at.clone(),
        };
        if let Some(mut leg) = evidence_path(&region, facts) {
            let mut path = vec![*seq];
            path.append(&mut leg);
            return Some(path);
        }
    }
    None
}

pub fn verify(root: &Path, claim: &Claim) -> Receipt {
    let facts = load(root);
    verify_facts(claim, &facts)
}

pub fn verify_facts(claim: &Claim, facts: &[(u64, Claim)]) -> Receipt {
    let mut pos = Vec::new();
    let mut neg = Vec::new();
    for (seq, fact) in facts {
        if fact.same_atom(claim) {
            if fact.negated {
                neg.push(*seq)
            } else {
                pos.push(*seq)
            }
        }
    }
    let mut derived = Vec::new();
    // Query polarity must not change how the underlying fact is established.
    let positive_query = Claim {
        negated: false,
        ..claim.clone()
    };

    if let Some(path) = evidence_path(&positive_query, facts) {
        if path.len() > 1 {
            derived.push(path.clone());
        }
        pos.extend(path);
    }
    if let Some(path) = spatial_path(&positive_query, facts) {
        derived.push(path.clone());
        pos.extend(path);
    }
    // A strict precedence/part relation cannot hold in BOTH directions.
    // Do NOT use this rule for causality: causal influence is not a total order.
    if matches!(claim.predicate, Predicate::Before | Predicate::PartOf) {
        let inverse = Claim {
            subject: claim.object.clone(),
            object: claim.subject.clone(),
            negated: false,
            ..claim.clone()
        };
        if let Some(path) = evidence_path(&inverse, facts) {
            neg.extend(path);
        }
    }
    // Asking whether NOT P flips the evidence; it does not magically
    // produce negation through closed-world absence.
    if claim.negated {
        std::mem::swap(&mut pos, &mut neg);
    }
    pos.sort_unstable();
    pos.dedup();
    neg.sort_unstable();
    neg.dedup();
    let verdict = match (!pos.is_empty(), !neg.is_empty()) {
        (true, true) => Verdict::Contradictory,
        (true, false) => Verdict::Supported,
        (false, true) => Verdict::Refuted,
        (false, false) => Verdict::Unknown,
    };
    Receipt {
        verdict, positive_evidence: pos, negative_evidence: neg,
        derived_from: derived, category: claim.predicate.category(),
        warning: "Evidence reports asserted/derived support, not objective certification; unknown is not false.",
    }
}

/// Only unambiguous templates; language is NOT silently treated as a fact.
pub fn parse_atom(input: &str, source: &str) -> Result<Claim> {
    let text = input.trim();
    let stripped = text.strip_prefix("not ").unwrap_or(text);
    let negated = stripped != text;
    let parts: Vec<&str> = stripped.split('|').map(str::trim).collect();
    let at = if parts.len() == 4 {
        Some(
            parts[3]
                .strip_prefix('@')
                .context("fourth field must start with @ (time label)")?
                .to_string(),
        )
    } else {
        None
    };
    let (subject, predicate, object) = if parts.len() == 3 || parts.len() == 4 {
        (
            parts[0],
            Predicate::parse(parts[1]).context("unknown predicate")?,
            parts[2],
        )
    } else {
        let patterns = [
            (" is a part of ", Predicate::PartOf),
            (" is part of ", Predicate::PartOf),
            (" is a ", Predicate::IsA),
            (" is before ", Predicate::Before),
            (" precedes ", Predicate::Before),
            (" causes ", Predicate::Causes),
            (" is located at ", Predicate::LocatedAt),
            (" is at ", Predicate::LocatedAt),
            (" is within ", Predicate::Within),
        ];
        let match_ = patterns
            .iter()
            .find_map(|(phrase, p)| stripped.split_once(phrase).map(|(a, b)| (a, *p, b)));
        match_.context("ambiguous input: use subject | predicate | object")?
    };
    let claim = Claim {
        subject: subject.trim().to_owned(),
        predicate,
        object: object.trim().to_owned(),
        negated,
        source: source.to_owned(),
        at,
    };
    claim.valid()?;
    Ok(claim)
}

#[derive(Debug, Clone, Serialize)]
pub struct SortMove {
    pub from: PathBuf,
    pub to: PathBuf,
    pub category: &'static str,
}
fn file_category(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" | "py" | "js" | "ts" | "tsx" | "c" | "h" | "cpp" | "go" | "java" | "sh" => "Code",
        "md" | "txt" | "pdf" | "odt" | "doc" | "docx" | "rtf" => "Documents",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" => "Images",
        "mp4" | "webm" | "mov" | "mkv" => "Video",
        "mp3" | "wav" | "flac" | "ogg" => "Audio",
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" => "Archives",
        "csv" | "json" | "jsonl" | "toml" | "yaml" | "yml" | "xml" | "sqlite" | "db" => "Data",
        _ => "Unclassified",
    }
}

/// One level only. No hidden files, symlinks, overwrites or code-tree-wide moves.
pub fn sort_plan(root: &Path, folder: &Path) -> Result<Vec<SortMove>> {
    let root = root.canonicalize().context("workspace root")?;
    let folder = folder.canonicalize().context("sort directory")?;
    if !folder.starts_with(&root) || folder == root {
        bail!("sorting requires an explicit subdirectory INSIDE the workspace, not its root");
    }
    if folder.join(".git").exists() || folder.join("Cargo.toml").exists() {
        bail!("refusing to sort a code repository directory");
    }
    // Refuse redirected output trees, including dangling symlinks.
    let sorted = folder.join("Sorted");
    if let Ok(meta) = std::fs::symlink_metadata(&sorted) {
        if !meta.is_dir() || meta.file_type().is_symlink() {
            bail!("Sorted must be a real directory, never a symlink")
        }
    }
    let mut moves = Vec::new();
    for (idx, entry) in std::fs::read_dir(&folder)?.enumerate() {
        if idx >= 500 {
            bail!("more than 500 files; divide the folder first")
        }
        let entry = entry?;
        let p = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || !entry.file_type()?.is_file() {
            continue;
        }
        if moves.len() >= 500 {
            bail!("plan exceeds 500 files")
        }
        let category = file_category(&p);
        if category == "Unclassified" {
            continue;
        }
        let category_dir = sorted.join(category);
        if let Ok(meta) = std::fs::symlink_metadata(&category_dir) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                bail!("refusing a redirected category directory")
            }
        }
        let to = category_dir.join(name);
        if std::fs::symlink_metadata(&to).is_ok() {
            continue;
        }
        moves.push(SortMove {
            from: p,
            to,
            category,
        });
    }
    moves.sort_by(|a, b| a.from.cmp(&b.from));
    Ok(moves)
}

pub fn apply_sort(root: &Path, plan: &[SortMove]) -> Result<usize> {
    let root = root.canonicalize()?;
    let engine = physis_act::ActEngine::new(&root);
    let mut n = 0;
    for m in plan {
        // Revalidate exact destination shape and symlink components at apply.
        // Race-free confinement eventually needs openat2/dirfd on Linux.
        let folder = m.from.parent().context("missing source parent")?;
        let sorted = folder.join("Sorted");
        let category_dir = sorted.join(m.category);
        if m.to.parent() != Some(category_dir.as_path()) {
            bail!("sort destination differs from the preview policy")
        }
        for dir in [&sorted, &category_dir] {
            if let Ok(md) = std::fs::symlink_metadata(dir) {
                if md.file_type().is_symlink() || !md.is_dir() {
                    bail!("unsafe destination path: {}", dir.display())
                }
            }
        }
        if std::fs::symlink_metadata(&m.to).is_ok() {
            bail!("target appeared since preview: {}", m.to.display())
        }
        if !std::fs::symlink_metadata(&m.from)?.file_type().is_file() {
            bail!("source changed: {}", m.from.display())
        }
        let relative = |path: &Path| -> Result<String> {
            Ok(path
                .strip_prefix(&root)
                .context("sort path escaped workspace")?
                .to_str()
                .context("sort path is not UTF-8")?
                .to_string())
        };
        engine.execute(
            &physis_act::Op::Move {
                from: relative(&m.from)?,
                to: relative(&m.to)?,
            },
            true,
            None,
        )?;
        n += 1;
    }
    Ok(n)
}
/// One existing file to text, through the same local whisper.cpp settings as the
/// microphone path: `--model`/`PHYSIS_WHISPER_MODEL`, `PHYSIS_WHISPER_BIN`.
/// Non-wav input is converted with ffmpeg when present (whisper reads 16 kHz
/// mono wav natively). Returns the trimmed transcript. Never touches the
/// network.
pub fn transcribe_file(file: &Path, model: Option<&Path>) -> Result<(String, String)> {
    let env = env::system();
    let model = match model.map(PathBuf::from) {
        Some(m) => m,
        None => match env.get_raw("PHYSIS_WHISPER_MODEL").map(PathBuf::from) {
            Some(m) => m,
            None => {
                // Conventional locations, so a model on disk is enough: the
                // error below lists them when none exists.
                let home = env.get("HOME").unwrap_or_default();
                let candidates: Vec<PathBuf> = [
                    "models/whisper/ggml-base.en.bin",
                    "models/whisper/ggml-tiny.en.bin",
                    "models/ggml-base.en.bin",
                    "models/ggml-tiny.en.bin",
                ]
                .iter()
                .filter(|_| !home.is_empty())
                .map(|rel| PathBuf::from(&home).join(rel))
                .collect();
                candidates
                    .iter()
                    .find(|p| p.is_file())
                    .cloned()
                    .with_context(|| {
                        format!(
                            "offline transcription needs --model <ggml-model.bin> or PHYSIS_WHISPER_MODEL \
                             (whisper.cpp); also looked in: {}",
                            candidates
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?
            }
        },
    };
    if !model.is_file() {
        bail!("whisper model does not exist: {}", model.display())
    }
    let bin = env::system()
        .get_raw("PHYSIS_WHISPER_BIN")
        .unwrap_or_else(|| "whisper-cli".into());
    let file = file.canonicalize().context("audio file does not exist")?;
    if !file.is_file() {
        bail!("not a file: {}", file.display())
    }

    let tmp = tempfile::tempdir().context("cannot create transcription working dir")?;
    let input: std::path::PathBuf = match file.extension().and_then(|e| e.to_str()) {
        Some("wav") | Some("wave") => file.to_path_buf(),
        _ => {
            let wav = tmp.path().join("input.wav");
            let s = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-i"])
                .arg(&file)
                .args(["-ac", "1", "-ar", "16000"])
                .arg(&wav)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .context(
                    "whisper reads .wav natively; transcribing other audio needs ffmpeg installed",
                );
            match s {
                Ok(s) if s.success() => wav,
                Ok(s) => bail!(
                    "ffmpeg exited {} converting {}",
                    s.code().unwrap_or(-1),
                    file.display()
                ),
                Err(e) => return Err(e),
            }
        }
    };

    // Same shape as the microphone path: fixed argv, no shell, output file.
    let prefix = tmp.path().join("transcript");
    let s = std::process::Command::new(bin)
        .arg("-m")
        .arg(&model)
        .arg("-f")
        .arg(&input)
        .arg("-otxt")
        .arg("-of")
        .arg(&prefix)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .status()
        .context("whisper-cli unavailable: install whisper.cpp or set PHYSIS_WHISPER_BIN")?;
    if !s.success() {
        bail!("whisper-cli failed with exit {}", s.code().unwrap_or(-1))
    }
    let text = std::fs::read_to_string(prefix.with_extension("txt"))
        .context("whisper-cli wrote no transcript file")?;
    let text = text.trim().to_string();
    if text.is_empty() {
        bail!("transcription yielded no text")
    }
    // The model name is part of the evidence: an ASR result from `base.en` is
    // not the same claim as a verbatim document, and consumers can see which
    // model produced it.
    let label = model
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "whisper".to_string());
    Ok((text, label))
}

/// Hard cap on a recorded transcript: one long recording must not flood the
/// observation log (same policy as the ingestors' document caps).
pub const MAX_TRANSCRIPT_CHARS: usize = 400_000;

/// Record a transcript as ordinary evidence in the tree's observation log.
///
/// Stamped whisper output (`[00:00:02.000 --> …]`) becomes one observation per
/// segment keyed `doc:{rel}::t{start_secs}` so a citation can name a moment;
/// unstamped output stays one `doc:{rel}::transcript` observation. The model
/// name rides in `produced_by` (`transcribe:ggml-base.en.bin`) — an ASR result
/// must never look like a verbatim document.
///
/// Idempotent: already-recorded subjects are skipped unless `redo`. Returns the
/// appended observations (empty when everything was already present).
pub fn record_transcript(
    root: &Path,
    rel: &str,
    raw: &str,
    model_label: &str,
    redo: bool,
) -> Result<Vec<Observation>> {
    let store = writable_store(root)?;
    let produced_by = format!("transcribe:{model_label}");
    let segments = transcript_segments(raw);
    let units: Vec<(String, String)> = if segments.is_empty() {
        vec![(format!("doc:{rel}::transcript"), transcript_text(raw))]
    } else {
        segments
            .into_iter()
            .map(|(secs, text)| (format!("doc:{rel}::t{secs}"), text))
            .collect()
    };

    let mut recorded = Vec::new();
    for (subject, text) in units {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let body: String = text.chars().take(MAX_TRANSCRIPT_CHARS).collect();
        let obs = Observation::new("doc", subject.clone())
            .with_body(body)
            .by(&produced_by);
        if let Some(obs) = append_observation_if(&store, obs, |existing| {
            Ok(redo || !existing.iter().any(|o| o.subject == subject))
        })? {
            recorded.push(obs);
        }
    }
    Ok(recorded)
}

/// Parse whisper-cli txt segments: `[HH:MM:SS.mmm --> HH:MM:SS.mmm]  text`.
/// Returns (start_seconds, text) per segment; empty when the output carries no
/// stamps (plain transcript mode).
pub fn transcript_segments(raw: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let stamp = &line[1..close];
        let Some(start) = stamp.split("-->").next() else {
            continue;
        };
        let Some(secs) = clock_seconds(start.trim()) else {
            continue;
        };
        let text = line[close + 1..].trim();
        if !text.is_empty() {
            out.push((secs, text.to_string()));
        }
    }
    out
}

/// `HH:MM:SS.mmm` / `MM:SS.mmm` → whole seconds.
fn clock_seconds(stamp: &str) -> Option<u64> {
    let mut secs = 0u64;
    let parts: Vec<&str> = stamp.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    for part in parts {
        let whole = part.split('.').next().unwrap_or("0");
        secs = secs
            .checked_mul(60)?
            .checked_add(whole.parse::<u64>().ok()?)?;
    }
    Some(secs)
}

/// Record a failed transcription as one honest `doc-unparsed:` receipt. Same
/// subject never lands twice: a repeat failure adds no new information.
pub fn record_transcript_failure(root: &Path, rel: &str, reason: &str) -> Result<()> {
    let store = writable_store(root)?;
    let subject = format!("doc-unparsed:{rel}");
    let obs = Observation::new("doc-unparsed", subject.clone())
        .with_body(format!("transcription failed: {reason}"))
        .by("transcribe");
    append_observation_if(&store, obs, |existing| {
        Ok(!existing.iter().any(|o| o.subject == subject))
    })?;
    Ok(())
}

fn writable_store(root: &Path) -> Result<StorePaths> {
    let root = root
        .canonicalize()
        .context("workspace directory not found")?;
    let store = StorePaths::for_tree(&root);
    std::fs::create_dir_all(&store.root).context("cannot create store directory")?;
    Ok(store)
}

/// whisper-cli's txt output carries `[00:00:00 …] text` stamps; keep the text
/// lines only, so the evidence reads as prose.
pub fn transcript_text(raw: &str) -> String {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        let line = match line.starts_with('[') {
            true => match line.find(']') {
                Some(i) => line[i + 1..].trim(),
                None => line,
            },
            false => line,
        };
        if !line.is_empty() {
            out.push(line);
        }
    }
    out.join("\n")
}

/// Local microphone to text; returns a transcript to the same interpreter as typing.
pub fn transcribe_local(model: Option<&Path>, seconds: u8) -> Result<String> {
    if !(1..=20).contains(&seconds) {
        bail!("duration must be between 1 and 20 seconds");
    }
    let model = model
        .map(PathBuf::from)
        .or_else(|| {
            env::system()
                .get_raw("PHYSIS_WHISPER_MODEL")
                .map(PathBuf::from)
        })
        .context(
            "offline voice needs --model <ggml-model.bin> or PHYSIS_WHISPER_MODEL (whisper.cpp)",
        )?;
    if !model.is_file() {
        bail!("whisper model does not exist: {}", model.display())
    }
    let bin = env::system()
        .get_raw("PHYSIS_WHISPER_BIN")
        .unwrap_or_else(|| "whisper-cli".into());
    let dir = tempfile::tempdir()?;
    let wav = dir.path().join("capture.wav");
    let prefix = dir.path().join("transcript");
    // Fixed argument vector, never a shell. No remote service or network.
    let result = (|| -> Result<String> {
        let s = std::process::Command::new("arecord")
            .args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-d"])
            .arg(seconds.to_string())
            .arg(&wav)
            .status()
            .context("arecord unavailable: install alsa-utils and select a microphone")?;
        if !s.success() {
            bail!("arecord failed: {s}")
        }
        let s = std::process::Command::new(bin)
            .arg("-m")
            .arg(&model)
            .arg("-f")
            .arg(&wav)
            .arg("-otxt")
            .arg("-of")
            .arg(&prefix)
            .status()
            .context("whisper-cli unavailable: install whisper.cpp or set PHYSIS_WHISPER_BIN")?;
        if !s.success() {
            bail!("local STT failed: {s}")
        }
        let line = std::fs::read_to_string(prefix.with_extension("txt"))?;
        let line = line.trim().to_string();
        if line.is_empty() {
            bail!("microphone yielded no transcription")
        }
        Ok(line)
    })();
    // Audio is local and ephemeral; clean up even when STT fails.
    drop(dir);
    result
}

/// Deterministic indexed-by-scan relation lookup. Result references original
/// observation sequence numbers; every row remains an assertion, not reality.
pub fn related_claims(root: &Path, object: &str, limit: usize) -> Vec<(u64, Claim)> {
    load(root)
        .into_iter()
        .filter(|(_, c)| c.subject == object || c.object == object)
        .take(limit.min(100))
        .collect()
}

/// Conservative natural-language routing: shared by CLI, voice and HUD.
/// Never infer an assertion, mutation or action from an ambiguous question.
/// This is a closed, inspectable grammar, not an LLM pretending to know intent.
pub fn route_natural(input: &str) -> Option<(&'static str, String)> {
    let line = input.trim();
    let lowered = line.to_lowercase();
    for (phrase, action) in [
        ("is it true that ", "verify"),
        ("check whether ", "verify"),
        ("verify that ", "verify"),
        ("verifica se ", "verify"),
        ("remember that ", "assert"),
        ("record that ", "assert"),
        ("ricorda che ", "assert"),
        ("organize folder ", "sort"),
        ("organize directory ", "sort"),
        ("sort files in ", "sort"),
        ("organizza cartella ", "sort"),
        ("explain ", "ask"),
        ("tell me about ", "ask"),
        ("what do you know about ", "ask"),
        ("spiegami ", "ask"),
        ("search for ", "ask"),
        ("find ", "ask"),
        ("cerca ", "ask"),
        ("where is ", "where"),
        ("where was ", "where"),
        ("dove si trova ", "where"),
        ("what caused ", "causes"),
        ("what causes ", "causes"),
        ("what happened before ", "when"),
        ("when was ", "when"),
        ("show relations of ", "relations"),
        ("relations of ", "relations"),
        ("summarize context for ", "context"),
        ("context for ", "context"),
        ("show dependencies of ", "deps"),
        ("what depends on ", "deps"),
        ("show tests for ", "tests"),
        ("tests for ", "tests"),
        ("history of ", "history"),
    ] {
        if lowered.starts_with(phrase) {
            let remainder = line[phrase.len()..].trim();
            if !remainder.is_empty() {
                return Some((action, remainder.to_string()));
            }
        }
    }
    match lowered.as_str() {
        "show ontology" | "show categories" | "what categories exist" => {
            Some(("categories", String::new()))
        }
        "show world" | "show the world" | "world status" => Some(("world", String::new())),
        "hardware status" | "show hardware" | "show cpu" | "mostra hardware" => {
            Some(("hardware", String::new()))
        }
        "help me" | "what can you do" => Some(("help", String::new())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn voice_rejects_unbounded_recording_before_opening_microphone() {
        for seconds in [0, 21, 255] {
            let error = super::transcribe_local(None, seconds)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("duration must be between 1 and 20 seconds"),
                "{error}"
            );
        }
    }
    use super::*;

    #[test]
    fn transcript_text_strips_segment_stamps() {
        let raw = "[00:00:00.000 --> 00:00:02.000]   And so my fellow\n\
                   [00:00:02.000 --> 00:00:04.000]   Americans\n";
        assert_eq!(transcript_text(raw), "And so my fellow\nAmericans");
        assert_eq!(transcript_text("plain line\n"), "plain line");
    }

    #[test]
    fn timestamped_transcript_becomes_one_observation_per_segment() {
        let dir = std::env::temp_dir().join(format!("physis-rec-seg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let raw = "[00:00:00.000 --> 00:00:02.000]   And so my fellow\n\
                   [00:00:02.000 --> 00:00:04.000]   Americans\n";
        let obs = record_transcript(&dir, "rec/jfk.wav", raw, "ggml-base.en.bin", false).unwrap();
        assert_eq!(obs.len(), 2, "one observation per segment");
        let subjects: Vec<&str> = obs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            vec!["doc:rec/jfk.wav::t0", "doc:rec/jfk.wav::t2"],
            "citation anchor carries the moment"
        );
        assert_eq!(obs[0].body, "And so my fellow");
        assert_eq!(
            obs[0].produced_by.as_deref(),
            Some("transcribe:ggml-base.en.bin"),
            "the model name is part of the claim"
        );
        // Same segments again: nothing new.
        let again = record_transcript(&dir, "rec/jfk.wav", raw, "ggml-base.en.bin", false).unwrap();
        assert!(again.is_empty(), "same segments must not double-record");
        // --redo appends revisions.
        let redo = record_transcript(&dir, "rec/jfk.wav", raw, "ggml-base.en.bin", true).unwrap();
        assert_eq!(redo.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unstamped_transcript_stays_one_document_observation() {
        let dir = std::env::temp_dir().join(format!("physis-rec-plain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let obs =
            record_transcript(&dir, "rec/note.m4a", "hello evidence\n", "m.bin", false).unwrap();
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].subject, "doc:rec/note.m4a::transcript");
        assert_eq!(obs[0].body, "hello evidence");
        let again =
            record_transcript(&dir, "rec/note.m4a", "hello evidence\n", "m.bin", false).unwrap();
        assert!(again.is_empty(), "same subject must not land twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcript_segments_parse_clock_stamps() {
        assert_eq!(
            transcript_segments("[01:02:05.500 --> 01:02:07.000]  hi there"),
            vec![(3725, "hi there".to_string())]
        );
        assert_eq!(
            transcript_segments("[00:07.000 --> 00:09.000] x"),
            vec![(7, "x".to_string())]
        );
        assert!(transcript_segments("no stamps here").is_empty());
        assert!(transcript_segments("[bad --> stamp] x").is_empty());
    }

    #[test]
    fn record_transcript_failure_is_one_receipt() {
        let dir = std::env::temp_dir().join(format!("physis-rec-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        record_transcript_failure(&dir, "rec/b.m4a", "no model").unwrap();
        record_transcript_failure(&dir, "rec/b.m4a", "no model").unwrap();
        let counted = load_observations(&StorePaths::for_tree(&dir).observations())
            .0
            .iter()
            .filter(|o| o.subject == "doc-unparsed:rec/b.m4a")
            .count();
        assert_eq!(counted, 1, "repeat failure must stay one receipt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spoken_and_typed_forms_have_one_intent() {
        assert_eq!(
            route_natural("Is it true that A is a B"),
            Some(("verify", "A is a B".into()))
        );
        assert_eq!(
            route_natural("Organize folder Inbox"),
            Some(("sort", "Inbox".into()))
        );
        assert_eq!(
            route_natural("Explain why A depends on B"),
            Some(("ask", "why A depends on B".into()))
        );
        assert_eq!(
            route_natural("Where is camera"),
            Some(("where", "camera".into()))
        );
        assert_eq!(
            route_natural("Ricorda che A is a B"),
            Some(("assert", "A is a B".into()))
        );
        assert!(route_natural("A is a B").is_none());
    }
    #[test]
    fn aristotle_has_ten() {
        assert_eq!(ARISTOTELIAN_CATEGORIES.len(), 10);
    }
    #[test]
    fn transitivity_keeps_evidence() {
        let a = parse_atom("A | is_a | B", "user").unwrap();
        let b = parse_atom("B | is_a | C", "user").unwrap();
        let q = parse_atom("A | is_a | C", "user").unwrap();
        let r = verify_facts(&q, &[(3, a), (7, b)]);
        assert_eq!(r.verdict, Verdict::Supported);
        assert_eq!(r.derived_from, vec![vec![3, 7]]);
    }
    #[test]
    fn causal_does_not_transitively_infer() {
        let a = parse_atom("A causes B", "user").unwrap();
        let b = parse_atom("B causes C", "user").unwrap();
        let q = parse_atom("A causes C", "user").unwrap();
        assert_eq!(
            verify_facts(&q, &[(1, a), (2, b)]).verdict,
            Verdict::Unknown
        );
    }
    #[test]
    fn spatial_containment_chain_is_proved_but_not_invented() {
        let located = parse_atom("camera | located_at | room", "user").unwrap();
        let nested = parse_atom("room | within | laboratory", "user").unwrap();
        let query = parse_atom("camera | located_at | laboratory", "user").unwrap();
        let r = verify_facts(&query, &[(11, located), (12, nested)]);
        assert_eq!(r.verdict, Verdict::Supported);
        assert_eq!(r.derived_from, vec![vec![11, 12]]);
        assert_eq!(verify_facts(&query, &[]).verdict, Verdict::Unknown);
    }
    #[test]
    fn negation_queries_and_temporal_separation() {
        let fact = parse_atom("not fan | state | running | @2026-10-09", "user").unwrap();
        let query = parse_atom("fan | state | running | @2026-10-09", "user").unwrap();
        let negquery = parse_atom("not fan | state | running | @2026-10-09", "user").unwrap();
        assert_eq!(
            verify_facts(&query, &[(8, fact.clone())]).verdict,
            Verdict::Refuted
        );
        assert_eq!(
            verify_facts(&negquery, &[(8, fact.clone())]).verdict,
            Verdict::Supported
        );
        let other = parse_atom("fan | state | running | @2026-10-10", "user").unwrap();
        assert_eq!(verify_facts(&other, &[(8, fact)]).verdict, Verdict::Unknown);
    }

    #[test]
    fn contradiction_not_certified_truth() {
        let q = parse_atom("A is before B", "user").unwrap();
        let inverse = parse_atom("B is before A", "user").unwrap();
        assert_eq!(
            verify_facts(&q, &[(1, q.clone()), (2, inverse)]).verdict,
            Verdict::Contradictory
        );
        assert_eq!(verify_facts(&q, &[]).verdict, Verdict::Unknown);
    }
    #[test]
    fn durable_append_only() {
        let d = tempfile::tempdir().unwrap();
        let c = parse_atom("lens | part_of | camera", "user").unwrap();
        record(d.path(), &c).unwrap();
        assert_eq!(verify(d.path(), &c).verdict, Verdict::Supported);
        assert_eq!(load(d.path()).len(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn sorter_refuses_symlink_escape() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inbox = d.path().join("Inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("one.pdf"), "file").unwrap();
        symlink(outside.path(), inbox.join("Sorted")).unwrap();
        assert!(sort_plan(d.path(), &inbox).is_err());
        assert!(!outside.path().join("Documents/one.pdf").exists());
    }
    #[test]
    fn sorter_never_touches_root_or_unknown() {
        let d = tempfile::tempdir().unwrap();
        assert!(sort_plan(d.path(), d.path()).is_err());
        let inbox = d.path().join("inbox");
        std::fs::create_dir(&inbox).unwrap();
        std::fs::write(inbox.join("a.pdf"), "x").unwrap();
        std::fs::write(inbox.join("noext"), "x").unwrap();
        let plan = sort_plan(d.path(), &inbox).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(apply_sort(d.path(), &plan).unwrap(), 1);
        assert!(inbox.join("Sorted/Documents/a.pdf").exists());
        assert!(inbox.join("noext").exists());
        let history = physis_act::ActEngine::new(d.path()).history().unwrap();
        assert!(
            history
                .iter()
                .any(|tx| matches!(&tx.op, physis_act::Op::Move { .. })),
            "sort must retain a canonical undoable action receipt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn sorter_refuses_a_parent_redirected_after_preview() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inbox = root.path().join("Inbox");
        std::fs::create_dir(&inbox).unwrap();
        std::fs::write(inbox.join("one.pdf"), "original").unwrap();
        std::fs::write(outside.path().join("one.pdf"), "outside").unwrap();
        let plan = sort_plan(root.path(), &inbox).unwrap();
        std::fs::rename(&inbox, root.path().join("Original")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &inbox).unwrap();
        assert!(apply_sort(root.path(), &plan).is_err());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("one.pdf")).unwrap(),
            "outside"
        );
        assert!(!outside.path().join("Sorted").exists());
    }
}
