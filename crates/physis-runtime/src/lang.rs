//! Tier-3 language-surface scorer — the "gutted" LM of impossibLLM.
//!
//! Charter: `docs/plans/2026-10-20-impossibllm-rescope.md` (role table). The
//! model is NOT a brain and NOT a router: it is the cascade's final
//! escalation, and its only capacity is choosing among the provided
//! candidates. The machine discipline around it:
//!
//! - one strict round-trip per decision over the *already-compiled* state
//!   packet (description/refs/metrics + candidate ids); no repository text
//!   is ever sent;
//! - the reply must contain, as its last `VERDICT:` line,
//!   `VERDICT:<option-id> P:<0..100>`; a missing, unparsable,
//!   out-of-range, or non-candidate verdict is an abstain (`Ok(None)`),
//!   never an answer (the NEG #5 rule for `research/liquid/`'s delegate:
//!   never grade prose);
//! - `lang_backend = "tiny"` (config), the `llm` feature, and a resolvable
//!   provider are three independent gates; OFF means byte-identical to a
//!   build without this module;
//! - the provider table is `physis_interview::llm::resolve_chat_provider`
//!   (one implementation, no drift with `physis llm ask`);
//! - the near-certitude the model expresses is its own `P:` claim, carried
//!   labelled in every decision (`backend = "lang:<provider:model>"`), so
//!   the cascade thresholds (`sys1_accept` / `sys1_escalate`) apply to a
//!   self-reported number the same way they do for Tier-2;
//! - telemetry: a `lang:` backend is not `deterministic:`-prefixed, so it
//!   lands in `generated_ops` (the honest bucket for anything model-mediated).
//!
//! Not wired here (charter keeps them dead or experimental): routing
//! (killed by R1), free-text generation into canonical state (Law 21),
//! delegate execution (EXPERIMENTAL until the L4 arms), score/check roles
//! (the tiny arm only selects; unconditional scoring would be generation).

use std::time::Instant;

use physis_cognition::{
    Capability, Criterion, Decision, DecisionEngine, OptionCandidate, Proposition, State,
};
// The provider table lives in physis-interview (one implementation; the
// scorer wraps it rather than re-implementing it) and the chat transport in
// physis-projection's gated http module (plain data, Send + Sync).
use physis_interview::resolve_chat_provider;
use physis_projection::embed::http::HttpChat;

/// Engine id (stable, model-independent: the model rides in the backend
/// label of every decision).
pub const SCORER_ENGINE_ID: &str = "lang:tiny";

/// Params-class for an external scoring call: the cascade's cost model
/// distinguishes deterministic (0) from local params classes (33, 135…);
/// the language surface is priced above any local tier.
pub const SCORER_COST_CLASS: u8 = 255;

/// System prompt: the contract is one line of grammar, nothing else.
const SCORER_SYSTEM: &str = "You are a decision scorer inside a deterministic system. \
You never invent options, never write code, never explain. \
Pick exactly one candidate id from the list the user gives you. \
Output strictly one final line: `VERDICT:<id> P:<0..100>` \
where P is your confidence in the pick (a whole number). \
Nothing after that line.";

/// A resolved Tier-3 scorer. Owns only the chat config (`HttpChat` is plain
/// data: `Send + Sync`, and `chat()` takes `&self`), so the engine trait's
/// `Send + Sync` bound holds without interior mutability.
pub struct LlmScorer {
    chat: Option<HttpChat>,
    label: String,
}

impl LlmScorer {
    /// Resolve through the process environment (`physis llm`'s table).
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_provider(&physis_config::env::system())
    }

    /// Resolve through an injected [`Env`] (testable, no process env).
    pub fn from_env_provider(env: &impl physis_config::env::Env) -> Result<Self, String> {
        let (chat, label) = resolve_chat_provider(&|k: &str| env.get(k));
        Ok(Self { chat, label })
    }

    /// Loaded ⇔ a chat backend was resolved. Same honest construct as the
    /// other engines' `is_loaded()`: the cascade skips an unloaded scorer.
    pub fn is_loaded(&self) -> bool {
        self.chat.is_some()
    }

    /// Provider label, e.g. `ollama:gemma4:e2b` (never empty; `off` when
    /// nothing resolved).
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Build the strict scorer prompt for one decision. Pure.
pub fn scorer_user(state: &State, options: &[OptionCandidate]) -> String {
    let mut s = String::new();
    s.push_str("STATE: ");
    s.push_str(state.description.trim());
    if !state.refs.is_empty() {
        s.push_str("\nREFS: ");
        s.push_str(state.refs.join(", ").as_str());
    }
    if !state.metrics.is_empty() {
        let mut pairs = state.metrics.iter().collect::<Vec<_>>();
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        let rendered = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str("\nMETRICS: ");
        s.push_str(rendered.as_str());
    }
    s.push_str("\nCANDIDATES (pick exactly one id — the bracketed `id`, never a number):\n");
    for o in options.iter() {
        s.push_str(&format!("- [{}] — {}\n", o.id, o.semantic_description));
        if !o.tags.is_empty() {
            s.push_str(&format!("   tags: {}\n", o.tags.join(", ")));
        }
    }
    s.push_str(
        "Reply with one final line only: `VERDICT:<id> P:<0..100>` where <id> is an exact \
bracketed id from above (never a position number).\n",
    );
    s
}

/// Parse the model reply. Strict, deterministic:
/// the LAST line containing `VERDICT:` must parse as `<id> P:<0..100>`;
/// the id must be one of the provided candidates; P must be a whole number
/// in 0..=100. Anything else ⇒ `None` (abstain — never free text, never a
/// guess).
pub fn parse_verdict(reply: &str, options: &[OptionCandidate]) -> Option<(String, f32)> {
    let verdict_line = reply.lines().rev().find(|line| line.contains("VERDICT:"))?;
    let after = verdict_line
        .rsplit_once("VERDICT:")
        .map(|(_, rest)| rest.trim())
        .unwrap_or("");
    let (id_part, p_part) = match after.split_once('P') {
        Some((id, p)) => (id.trim(), p.trim()),
        None => (after.trim(), ""),
    };
    let conf_raw = p_part
        .strip_prefix(':')
        .unwrap_or(p_part)
        .trim_end_matches('%')
        .trim();
    let conf_u: u32 = conf_raw.parse().ok()?;
    if conf_u > 100 {
        return None;
    }
    let id_raw = id_part.trim();
    // Tolerate the recorded-but-stable wrappers (brackets from the prompt's
    // own id notation, or quotes); the INNER text must match exactly.
    let id_stripped = id_raw
        .strip_prefix('[')
        .unwrap_or(id_raw)
        .strip_suffix(']')
        .unwrap_or(id_raw)
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    let id = id_stripped.to_string();
    if !options.iter().any(|o| o.id == id) {
        return None;
    }
    Some((id, conf_u as f32 / 100.0))
}

impl DecisionEngine for LlmScorer {
    fn id(&self) -> &'static str {
        SCORER_ENGINE_ID
    }

    fn cost_class(&self) -> u8 {
        SCORER_COST_CLASS
    }

    fn capabilities(&self) -> &'static [Capability] {
        const CAPS: &[Capability] = &[Capability::Choose];
        CAPS
    }

    fn choose(
        &self,
        state: &State,
        options: &[OptionCandidate],
    ) -> anyhow::Result<Option<Decision>> {
        let Some(chat) = &self.chat else {
            return Ok(None);
        };
        let t0 = Instant::now();
        let reply = match chat.chat(SCORER_SYSTEM, &scorer_user(state, options)) {
            Ok(reply) => reply,
            // Transport/timeout/provider errors are abstentions: the
            // cascade continues, the decision is not an answer.
            Err(_) => return Ok(None),
        };
        let Some((id, confidence)) = parse_verdict(&reply, options) else {
            return Ok(None);
        };
        let decision = Decision {
            selected: Some(id.clone()),
            // Receipt completeness: every candidate appears; the model's
            // own confidence rides on the selected one only.
            probabilities: options
                .iter()
                .map(|o| (o.id.clone(), if o.id == id { confidence } else { 0.0 }))
                .collect(),
            confidence,
            backend: format!("lang:{}", self.label),
            latency_ms: t0.elapsed().as_millis(),
        };
        decision.validate()?;
        Ok(Some(decision))
    }

    fn score(&self, _state: &State, _criterion: &Criterion) -> anyhow::Result<Option<f32>> {
        // The tiny scorer selects among candidates; unconditional scoring
        // of arbitrary criteria would be model generation. Charter: this
        // role slot does not exist (yet), so the engine abstains.
        Ok(None)
    }

    fn check(&self, _state: &State, _proposition: &Proposition) -> anyhow::Result<Option<f32>> {
        Ok(None)
    }
}

#[cfg(test)]
impl LlmScorer {
    fn raw_reply(&self, state: &State, options: &[OptionCandidate]) -> Option<String> {
        self.chat
            .as_ref()?
            .chat(SCORER_SYSTEM, &scorer_user(state, options))
            .ok()
    }
}

// --------------------------------------------------------------------------
// tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Vec<OptionCandidate> {
        vec![
            OptionCandidate {
                id: "restart k3s".into(),
                semantic_description: "Restart the k3s service".into(),
                tags: vec![],
            },
            OptionCandidate {
                id: "redeploy k3s".into(),
                semantic_description: "Redeploy the k3s service from its manifest".into(),
                tags: vec![],
            },
        ]
    }

    fn state() -> State {
        State {
            description: "the k3s pod is flapping".into(),
            refs: vec!["service:k3s".into()],
            metrics: [].into(),
        }
    }

    fn scorer_from_pairs(pairs: &[(&str, String)]) -> LlmScorer {
        let env =
            physis_config::env::from_pairs(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())));
        LlmScorer::from_env_provider(&env).expect("constructible")
    }

    fn mock_env(port: u16) -> Vec<(&'static str, String)> {
        vec![
            ("PHYSIS_LLM_URL", format!("http://127.0.0.1:{port}")),
            ("PHYSIS_LLM_KEY", "test-key".to_string()),
            ("PHYSIS_LLM_MODEL", "mock-scorer".to_string()),
        ]
    }

    /// Run a one-shot HTTP mock on a local port; returns the port. The
    /// client (`post_json`) sends `Connection: close`, so the server reads
    /// to EOF and answers once — deterministic, no race.
    fn spawn_mock(content: String) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = String::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(i) = request.find("Content-Length: ") {
                    let head_end = request.find("\r\n\r\n").map(|p| p + 4).unwrap_or(0);
                    if let Some(len) = request[i + "Content-Length: ".len()..]
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                    {
                        if request.len() >= head_end + len {
                            break;
                        }
                    }
                }
            }
            assert!(
                request.contains("CANDIDATES (pick exactly one id"),
                "the scorer packet must reach the provider, not a repo dump: {request}"
            );
            assert!(request.contains("[restart k3s]"));
            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": content,
                    }
                }]
            })
            .to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });
        port
    }

    #[test]
    fn parse_verdict_is_strict_and_option_bounded() {
        let options = opts();
        assert_eq!(
            parse_verdict("VERDICT:restart k3s P:80", &options),
            Some(("restart k3s".into(), 0.80))
        );
        assert_eq!(
            parse_verdict("Thinking about it…\nVERDICT:redeploy k3s P:95", &options),
            Some(("redeploy k3s".into(), 0.95))
        );
        // non-candidate id ⇒ abstain
        assert_eq!(parse_verdict("VERDICT:delete node P:90", &options), None);
        // no P ⇒ abstain (an unverifiable self-claim is not confidence)
        assert_eq!(parse_verdict("VERDICT:restart k3s", &options), None);
        // out-of-range / non-numeric / no verdict at all ⇒ abstain
        assert_eq!(parse_verdict("VERDICT:restart k3s P:130", &options), None);
        assert_eq!(parse_verdict("VERDICT:restart k3s P:high", &options), None);
        assert_eq!(
            parse_verdict("I would probably pick restart.", &options),
            None
        );
    }

    #[test]
    fn the_prompt_contains_state_and_candidates_but_never_a_repo_dump() {
        let p = scorer_user(&state(), &opts());
        assert!(p.contains("STATE: the k3s pod is flapping"));
        assert!(p.contains("REFS: service:k3s"));
        assert!(p.contains("- [restart k3s] — Restart the k3s service"));
        assert!(p.contains("- [redeploy k3s] — Redeploy the k3s service from its manifest"));
        assert!(p.contains("VERDICT:<id> P:<0..100>"));
        // The session's ids and their definitions ride in the packet, in
        // stable sorted shape; nothing ledger-ish or file-ish is present.
        assert!(!p.contains("physis"));
    }

    #[test]
    fn provider_off_constructs_and_abstains_without_a_socket() {
        let scorer = scorer_from_pairs(&[("PHYSIS_LLM", "off".to_string())]);
        assert!(!scorer.is_loaded());
        assert_eq!(scorer.label(), "off");
        assert_eq!(scorer.id(), "lang:tiny");
        assert_eq!(scorer.cost_class(), 255);
        assert_eq!(scorer.choose(&state(), &opts()).ok().flatten(), None);
        static_assert_send_sync::<LlmScorer>();
    }

    fn static_assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn mock_provider_produces_a_labelled_decision() {
        let port = spawn_mock("The last line:\nVERDICT:restart k3s P:80".to_string());
        let scorer = scorer_from_pairs(&mock_env(port));
        assert!(scorer.is_loaded());
        let decision = scorer
            .choose(&state(), &opts())
            .expect("choose runs")
            .expect("the mock decided");
        assert_eq!(decision.selected.as_deref(), Some("restart k3s"));
        assert_eq!(decision.backend, "lang:openai:mock-scorer");
        assert!((decision.confidence - 0.80).abs() < 1e-6);
        assert!(
            !decision.probabilities.iter().all(|(_, p)| *p > 0.0),
            "non-selected candidates ride at 0.0"
        );
    }

    #[test]
    fn mock_prose_is_an_abstain_not_an_answer() {
        // FAILP: a model that answers prose without the contract must not
        // become a decision (the NEG #5 rule from research/liquid).
        let port = spawn_mock("I would probably restart k3s.".to_string());
        let scorer = scorer_from_pairs(&mock_env(port));
        assert_eq!(
            scorer.choose(&state(), &opts()).ok().flatten(),
            None,
            "prose without the contract is an abstain"
        );
    }

    #[test]
    fn mock_transport_error_is_an_abstain() {
        // A port with nothing listening: the transport error must produce
        // an abstain (the cascade continues), not a panic.
        let scorer = scorer_from_pairs(&mock_env(1));
        assert_eq!(scorer.choose(&state(), &opts()).ok().flatten(), None);
    }

    /// Live: requires a reachable provider (`PHYSIS_LLM_LIVE=1`); skipped
    /// with a printed reason otherwise — skipped ≠ tied.
    #[test]
    #[ignore = "needs a live provider; run with PHYSIS_LLM_LIVE=1"]
    fn live_tiny_scorer_chooses_a_candidate() {
        let scorer = LlmScorer::from_env().expect("system env");
        if !scorer.is_loaded() {
            println!("SKIP live: no provider resolved (UNVERIFIABLE, not a pass)");
            return;
        }
        let decision = scorer
            .choose(&state(), &opts())
            .expect("live round-trip runs");
        match decision {
            None => {
                let raw = scorer.raw_reply(&state(), &opts()).unwrap_or_default();
                println!(
                    "LIVE abstained: the reply did not parse to the VERDICT contract. raw:\n{raw}"
                );
            }
            Some(d) => {
                let selected = d.selected.clone().unwrap_or_default();
                println!(
                    "LIVE lang backend <{}> selected <{}> p <{}>",
                    d.backend, selected, d.confidence
                );
            }
        }
    }
}
