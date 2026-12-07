//! The primitive object: fields, typed accessors, content hash, depth render.
//!
//! A primitive, a recipe and a quiz item are **the same shape** (`id`, `kind`,
//! `title`, then fields) so retrieval, caching and the graph treat them
//! uniformly. What differs is which fields carry knowledge:
//!
//! | kind | extra fields that matter |
//! |---|---|
//! | `kubernetes` / `rust` / `design` | `commands`, `minimal_example`, `failure_modes` |
//! | `recipe` | `flow`, `compose`, `properties` |
//! | `quiz` | `track`, `question`, `expects`, `misuse`, `follow_ups` |
//!
//! Depth gating is the token-discipline contract: name → invariant → 30s
//! answer is the default payload; `2m` answers, examples, sources and `deep`
//! notes are only rendered at [`Depth::Deep`].

use std::collections::BTreeMap;

use physis_kernel::stable_id;

use crate::format::{parse_fields, Field, ParseError};

/// How much of a primitive to render. Default retrieval uses [`Depth::Short`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Depth {
    /// `id — title`
    Name,
    /// + the one-line invariant.
    Invariant,
    /// + 30-second answer, when-to-use, first command. **Default.**
    Short,
    /// Everything: 2-minute answer, all commands with intents, example,
    /// failure modes, misuse, follow-ups, edges, sources, deep notes.
    Deep,
}

impl Depth {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "name" => Some(Depth::Name),
            "invariant" => Some(Depth::Invariant),
            "short" | "30s" => Some(Depth::Short),
            "deep" | "2m" | "full" => Some(Depth::Deep),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Depth::Name => "name",
            Depth::Invariant => "invariant",
            Depth::Short => "30s",
            Depth::Deep => "deep",
        }
    }
}

/// A command (or edge) with the reason it exists. The spec's rule is "do not
/// merely copy commands": `=> <intent>` carries the diagnostic question or the
/// composition reason. A missing intent renders as a bare command — never as
/// an invented one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Command {
    pub cmd: String,
    pub intent: String,
}

/// Split `"thing => why"` into its parts.
pub fn split_intent(s: &str) -> (String, String) {
    match s.split_once(" => ") {
        Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
        None => (s.trim().to_string(), String::new()),
    }
}

/// One atomic piece of technical knowledge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Primitive {
    pub id: String,
    pub kind: String,
    pub title: String,
    /// Corpus-relative source file — provenance that costs nothing in the
    /// default payload (it is only printed at [`Depth::Deep`]).
    pub source: String,
    pub fields: BTreeMap<String, Field>,
}

impl Primitive {
    /// Build from parsed fields; `source` is the corpus-relative path.
    pub fn from_fields(
        source: impl Into<String>,
        fields: BTreeMap<String, Field>,
    ) -> Result<Self, String> {
        let id = fields
            .get("id")
            .and_then(Field::scalar)
            .ok_or_else(|| "missing `id`".to_string())?
            .to_string();
        let kind = fields
            .get("kind")
            .and_then(Field::scalar)
            .ok_or_else(|| format!("{id}: missing `kind`"))?
            .to_string();
        let title = fields
            .get("title")
            .and_then(Field::scalar)
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        Ok(Self {
            id,
            kind,
            title,
            source: source.into(),
            fields,
        })
    }

    /// Parse one `.prim` document body.
    pub fn parse(source: impl Into<String>, text: &str) -> Result<Self, ParseError> {
        let fields = parse_fields(text)?;
        Self::from_fields(source, fields).map_err(|message| ParseError { line: 0, message })
    }

    // ---- field accessors (each field retrievable on its own) -------------

    pub fn get(&self, key: &str) -> Option<&Field> {
        self.fields.get(key)
    }
    pub fn text(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Field::scalar)
    }
    pub fn block(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Field::block)
    }
    pub fn list(&self, key: &str) -> &[String] {
        self.fields.get(key).map(Field::items).unwrap_or(&[])
    }
    /// Comma-separated scalar as a list (`tags: a, b, c`).
    pub fn csv(&self, key: &str) -> Vec<&str> {
        self.text(key)
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }
    /// A field written either as a list or as a comma scalar; both are
    /// accepted so authors pick whichever reads better per field.
    pub fn multi(&self, key: &str) -> Vec<String> {
        let list = self.list(key);
        if !list.is_empty() {
            return list.to_vec();
        }
        self.csv(key).iter().map(|s| s.to_string()).collect()
    }

    pub fn invariant(&self) -> &str {
        self.block("invariant")
            .or_else(|| self.text("invariant"))
            .unwrap_or("")
    }
    pub fn answer_30s(&self) -> &str {
        self.block("answer_30s")
            .or_else(|| self.text("answer_30s"))
            .unwrap_or("")
    }
    pub fn answer_2m(&self) -> &str {
        self.block("answer_2m")
            .or_else(|| self.text("answer_2m"))
            .unwrap_or("")
    }
    pub fn aliases(&self) -> Vec<String> {
        self.multi("aliases")
    }
    pub fn tags(&self) -> Vec<String> {
        self.multi("tags")
    }
    pub fn questions(&self) -> Vec<String> {
        let list = self.multi("questions");
        if !list.is_empty() {
            return list;
        }
        // Singular `question:` (all recipes, several prims and quiz items) is
        // the same field, not a different one. Without this fallback those
        // questions are dead in retrieval while `to_question` still reads
        // them — the schema would promise what the index cannot see.
        match self.text("question") {
            Some(q) if !q.trim().is_empty() => vec![q.trim().to_string()],
            _ => Vec::new(),
        }
    }
    pub fn when_to_use(&self) -> Vec<String> {
        self.multi("when_to_use")
    }
    pub fn avoid_when(&self) -> Vec<String> {
        self.multi("avoid_when")
    }
    pub fn failure_modes(&self) -> Vec<String> {
        self.multi("failure_modes")
    }
    pub fn follow_ups(&self) -> Vec<String> {
        self.multi("follow_ups")
    }
    pub fn misuse(&self) -> Vec<Command> {
        self.multi("misuse")
            .iter()
            .map(|s| split_intent(s))
            .map(into_command)
            .collect()
    }
    pub fn sources(&self) -> Vec<String> {
        self.multi("sources")
    }
    /// Undirected concept edge.
    pub fn related(&self) -> Vec<String> {
        self.multi("related")
    }
    /// Directed composition edge: recipe → primitive, with the reason.
    pub fn compose(&self) -> Vec<Command> {
        self.multi("compose")
            .iter()
            .map(|s| split_intent(s))
            .map(into_command)
            .collect()
    }
    pub fn properties(&self) -> Vec<String> {
        self.multi("properties")
    }
    pub fn commands(&self) -> Vec<Command> {
        self.multi("commands")
            .iter()
            .map(|s| split_intent(s))
            .map(into_command)
            .collect()
    }

    pub fn is_recipe(&self) -> bool {
        self.kind == "recipe"
    }
    pub fn is_quiz(&self) -> bool {
        self.kind == "quiz"
    }
    /// Retrievable knowledge (recipes are compositions, quiz items are
    /// questions): only these take part in primitive retrieval.
    pub fn is_primitive(&self) -> bool {
        !self.is_recipe() && !self.is_quiz()
    }

    /// Short label used in composed answers: the last dotted segment keeps
    /// lines readable (`k8s.deployment.rolling-update` → `rolling-update`).
    pub fn short(&self) -> &str {
        self.id.rsplit('.').next().unwrap_or(&self.id)
    }

    /// Content hash over the canonical field text, in field order. Two
    /// primitives with the same hash are the same knowledge, so nothing needs
    /// regenerating or re-embedding; one byte of edit changes the hash and the
    /// dependent cache entries invalidate.
    pub fn content_hash(&self) -> String {
        let owned: Vec<String> = self
            .fields
            .iter()
            .flat_map(|(k, v)| match v {
                Field::Scalar(s) => vec![format!("{k}={s}")],
                Field::List(items) => vec![format!("{k}=[{}]", items.join("|"))],
                Field::Block(b) => vec![format!("{k}={}", b.replace('\n', " "))],
            })
            .collect();
        let mut parts: Vec<&str> = vec![self.id.as_str(), self.kind.as_str(), self.title.as_str()];
        parts.extend(owned.iter().map(String::as_str));
        stable_id(&parts)
    }

    /// Text ranked by retrieval. Deliberately excludes `commands`,
    /// `minimal_example`, `deep` and `sources`: those are deep payload, not
    /// concept text — ranking on them would drag a whole page into context.
    pub fn search_text(&self) -> String {
        let mut parts: Vec<String> = vec![self.title.clone()];
        parts.extend(self.aliases());
        parts.extend(self.tags());
        parts.extend(self.questions());
        if !self.invariant().is_empty() {
            parts.push(self.invariant().to_string());
        }
        parts.extend(self.when_to_use());
        parts.extend(self.avoid_when());
        parts.extend(self.failure_modes());
        parts.push(self.id.replace('.', " "));
        parts.join("\n")
    }

    /// Tokens the primitive would cost at a given depth (heuristic counter).
    pub fn tokens(&self, depth: Depth) -> usize {
        physis_query::budget::count_tokens(&self.render(depth))
    }

    /// Render at the requested depth. The only place deep material can enter a
    /// payload: every other surface defaults to [`Depth::Short`].
    pub fn render(&self, depth: Depth) -> String {
        let mut out = format!("{} — {}", self.id, self.title);
        if depth == Depth::Name {
            return out;
        }
        if !self.invariant().is_empty() {
            out.push_str(&format!("\n  invariant: {}", one_line(self.invariant())));
        }
        if depth == Depth::Invariant {
            return out;
        }
        if !self.answer_30s().is_empty() {
            out.push_str(&format!("\n  {}", one_line(self.answer_30s())));
        }
        let when = self.when_to_use();
        if !when.is_empty() {
            let shown: Vec<String> = when.iter().take(2).cloned().collect();
            out.push_str(&format!("\n  use when: {}", shown.join("; ")));
        }
        if depth == Depth::Short {
            return out;
        }
        if !self.answer_2m().is_empty() {
            out.push_str(&format!("\n  2m: {}", indent_rest(self.answer_2m())));
        }
        let cmds = self.commands();
        if !cmds.is_empty() {
            out.push_str("\n  commands:");
            for c in &cmds {
                if c.intent.is_empty() {
                    out.push_str(&format!("\n    - {}", c.cmd));
                } else {
                    out.push_str(&format!("\n    - {} => {}", c.cmd, c.intent));
                }
            }
        }
        let when_all = self.when_to_use();
        if when_all.len() > 2 {
            out.push_str(&format!("\n  also use when: {}", when_all[2..].join("; ")));
        }
        let avoid = self.avoid_when();
        if !avoid.is_empty() {
            out.push_str(&format!("\n  avoid when: {}", avoid.join("; ")));
        }
        if let Some(ex) = self.block("minimal_example") {
            out.push_str("\n  minimal_example: |");
            for l in ex.split('\n') {
                out.push_str(&format!("\n    {l}"));
            }
        }
        let fm = self.failure_modes();
        if !fm.is_empty() {
            out.push_str(&format!("\n  failure modes: {}", fm.join("; ")));
        }
        let misuse = self.misuse();
        if !misuse.is_empty() {
            out.push_str("\n  misuse:");
            for m in &misuse {
                out.push_str(&format!("\n    - {} => {}", m.cmd, m.intent));
            }
        }
        let fu = self.follow_ups();
        if !fu.is_empty() {
            out.push_str("\n  follow-ups:");
            for q in &fu {
                out.push_str(&format!("\n    ? {q}"));
            }
        }
        let related = self.related();
        if !related.is_empty() {
            out.push_str(&format!("\n  related: {}", related.join(", ")));
        }
        let compose = self.compose();
        if !compose.is_empty() {
            out.push_str("\n  composes:");
            for c in &compose {
                out.push_str(&format!("\n    + {} => {}", c.cmd, c.intent));
            }
        }
        let props = self.properties();
        if !props.is_empty() {
            out.push_str(&format!("\n  properties: {}", props.join("; ")));
        }
        if let Some(flow) = self.block("flow") {
            out.push_str("\n  flow: |");
            for l in flow.split('\n') {
                out.push_str(&format!("\n    {l}"));
            }
        }
        if let Some(deep) = self.block("deep") {
            out.push_str(&format!("\n  deep: {}", indent_rest(deep)));
        }
        let sources = self.sources();
        if !sources.is_empty() {
            out.push_str("\n  sources:");
            for s in &sources {
                out.push_str(&format!("\n    - {s}"));
            }
        }
        out.push_str(&format!(
            "\n  (source {} · hash {} · depth {})",
            self.source,
            self.content_hash(),
            depth.label()
        ));
        out
    }
}

fn into_command((cmd, intent): (String, String)) -> Command {
    Command { cmd, intent }
}

/// Collapse a multi-line field to one line for the compact depths.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Indent continuation lines of a block so multi-line answers stay readable.
fn indent_rest(s: &str) -> String {
    let mut lines = s.split('\n');
    let mut out = lines.next().unwrap_or("").trim().to_string();
    for l in lines {
        out.push_str(&format!("\n     {}", l.trim()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prim(text: &str) -> Primitive {
        Primitive::parse("corpus/test.prim", text).expect("parses")
    }

    const SAMPLE: &str = "\
id: k8s.deployment.rolling-update
kind: kubernetes
title: Rolling update
aliases: rolling deployment, rollout
tags: deployment, availability
commands:
  - kubectl rollout status deployment/api => is the new ReplicaSet healthy yet?
invariant: |
  Maintain enough healthy replicas while replacing the old ReplicaSet.
when_to_use:
  - stateless services
answer_30s: Deploy by replacing pods gradually behind a readiness gate.
answer_2m: |
  Deployment owns a ReplicaSet...
  Surge and unavailability bounds keep capacity.
failure_modes:
  - bad readiness probe
related:
  - k8s.readiness-probe
sources:
  - https://kubernetes.io/docs/concepts/workloads/controllers/deployment/
";

    #[test]
    fn fields_are_independently_retrievable() {
        let p = prim(SAMPLE);
        assert_eq!(
            p.invariant(),
            "Maintain enough healthy replicas while replacing the old ReplicaSet."
        );
        assert_eq!(p.commands()[0].intent, "is the new ReplicaSet healthy yet?");
        assert_eq!(p.aliases(), ["rolling deployment", "rollout"]);
        assert_eq!(p.tags(), ["deployment", "availability"]);
        assert_eq!(p.related(), ["k8s.readiness-probe"]);
        assert!(p.is_primitive());
    }

    #[test]
    fn content_hash_changes_only_when_content_changes() {
        let a = prim(SAMPLE);
        let b = prim(SAMPLE);
        assert_eq!(a.content_hash(), b.content_hash());
        let c = prim(&SAMPLE.replace("gradually", "gradually and safely"));
        assert_ne!(a.content_hash(), c.content_hash());
    }

    #[test]
    fn default_depth_stays_cheap_and_deep_is_not_default() {
        let p = prim(SAMPLE);
        let short = p.render(Depth::Short);
        let deep = p.render(Depth::Deep);
        assert!(short.contains("Maintain enough healthy replicas"));
        assert!(
            !short.contains("kubectl rollout status"),
            "commands are deep payload"
        );
        assert!(!short.contains("https://"), "sources are deep payload");
        assert!(deep.contains("kubectl rollout status deployment/api"));
        assert!(deep.contains("https://kubernetes.io/"));
        assert!(p.tokens(Depth::Short) < p.tokens(Depth::Deep));
    }

    #[test]
    fn search_text_excludes_deep_payload_but_keeps_concepts() {
        let t = prim(SAMPLE).search_text();
        assert!(t.contains("rolling deployment"));
        assert!(t.contains("bad readiness probe"));
        assert!(!t.contains("kubectl rollout status"));
    }

    #[test]
    fn command_without_intent_is_not_given_a_fabricated_one() {
        let p = prim("id: a.b\nkind: rust\ncommands:\n  - cargo test\n");
        let c = &p.commands()[0];
        assert_eq!(c.cmd, "cargo test");
        assert!(c.intent.is_empty(), "no invented intent");
    }

    #[test]
    fn missing_id_or_kind_is_reported_not_ignored() {
        assert!(Primitive::parse("x.prim", "title: nope\n").is_err());
        assert!(Primitive::parse("x.prim", "id: a\n").is_err());
    }

    #[test]
    fn depth_parse_accepts_documented_aliases() {
        assert_eq!(Depth::parse("30s"), Some(Depth::Short));
        assert_eq!(Depth::parse("2m"), Some(Depth::Deep));
        assert_eq!(Depth::parse("nope"), None);
    }
}
