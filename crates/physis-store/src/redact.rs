//! Credential-shaped text never enters the append-only log.
//!
//! The log is append-only on purpose: a secret written once is in every future
//! fold, every compiled packet and every `physis read`, and cannot be taken
//! back without breaking the provenance model. So the check belongs at the
//! write, not at a display.
//!
//! The replacement is in place: the credential-shaped run becomes
//! [`MARKER`] and nothing else changes. That keeps a structured body valid
//! JSON (`{"text":"sk-…"}` → `{"text":"<redacted…>"}`), and it means a reader
//! can still tell "nothing was here" from "the store withheld something" by
//! looking for the marker. An appended audit line would have done the first
//! job by breaking the second: the claim and trace readers parse the body, and
//! a plain-text suffix made the whole record unreadable.
//!
//! Shape matching, not entropy: it catches what actually shows up in captured
//! stdout — a token with a known prefix, or `NAME=value` with a credential-ish
//! name. A high-entropy secret carrying neither passes.
//!
//! shortcut: shape-only redaction, upgrade if a real secret ever lands without
//! one of these prefixes.

use physis_kernel::{Event, Observation};

/// What a withheld run is replaced with.
pub const MARKER: &str = "<redacted:credential-shaped>";

/// Prefixes vendors put on credentials so they can be found and revoked.
const PREFIXES: [&str; 6] = ["sk-", "ghp_", "gho_", "AKIA", "xoxb-", "AIza"];

/// Assignment names that carry a credential rather than a value.
const NAMES: [&str; 4] = ["_KEY", "_TOKEN", "_SECRET", "_PASSWORD"];

/// Shortest value worth withholding: a two-character "secret" is a flag or a
/// placeholder, and replacing it costs more than it protects.
const MIN_VALUE: usize = 8;

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Replace runs that follow a known credential prefix.
///
/// The run is consumed whole. An earlier version capped it at 200 characters to
/// avoid swallowing a base64 blob, which left the tail of every long token in
/// the log — the cap protected the scan, not the secret.
fn scrub_prefixed(text: &str, out: &mut String, hits: &mut usize) {
    let mut rest = text;
    while !rest.is_empty() {
        let Some((at, prefix)) = PREFIXES
            .iter()
            .filter_map(|p| rest.find(p).map(|i| (i, *p)))
            .min_by_key(|(i, _)| *i)
        else {
            out.push_str(rest);
            return;
        };
        let after = at + prefix.len();
        let run = rest[after..]
            .char_indices()
            .take_while(|(_, c)| token_char(*c))
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        out.push_str(&rest[..at]);
        if prefix.len() + run >= 20 {
            out.push_str(MARKER);
            *hits += 1;
        } else {
            out.push_str(&rest[at..after + run]);
        }
        rest = &rest[after + run..];
    }
}

/// End of the token starting at `s`, where a quoted value may contain spaces.
///
/// `SERVICE_PASSWORD="a b"` is one token, not three: splitting on whitespace
/// left the words after the space in the log.
fn token_end(s: &str) -> usize {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c.is_whitespace() {
                    return i;
                }
                if c == '"' || c == '\'' {
                    quote = Some(c);
                }
            }
        }
    }
    s.len()
}

/// Value length, ignoring the quotes that may wrap it.
fn value_len(value: &str) -> usize {
    value
        .trim_matches(|c| c == '"' || c == '\'')
        .chars()
        .count()
}

/// Is `name` (possibly wrapped in quotes/braces/commas) a credential-ish
/// assignment name? Case-insensitive on the suffix so JSON keys such as
/// `"api_key"` are caught, not only shell-style `API_KEY`.
fn is_cred_name(name: &str) -> bool {
    let n = name.trim().trim_matches(|c: char| {
        c == '"' || c == '\'' || c == '{' || c == '}' || c == ',' || c == ' '
    });
    NAMES
        .iter()
        .any(|suf| n.to_ascii_uppercase().ends_with(suf))
}

/// Scrub a single assignment token, whether it is `NAME=value` or the JSON
/// colon form `"NAME":"value"`. Returns `Some(scrubbed)` when a credential
/// was withheld, `None` when the token is untouched.
fn scrub_assignment_token(token: &str, hits: &mut usize) -> Option<String> {
    // Shell / env form: NAME=value
    if let Some((name, value)) = token.split_once('=') {
        if is_cred_name(name) && value.trim() != MARKER && value_len(value) >= MIN_VALUE {
            *hits += 1;
            return Some(format!("{name}={MARKER}"));
        }
    }
    // JSON form: "NAME":"value" (possibly with leading { or trailing }/,).
    if let Some(colon) = token.find(':') {
        let name = token[..colon].trim();
        if is_cred_name(name) {
            let after = &token[colon + 1..];
            if let Some(qpos) = after.find(['"', '\'']) {
                let quote = after.as_bytes()[qpos] as char;
                let rest = &after[qpos + 1..];
                if let Some(close) = rest.find(quote) {
                    let value = &rest[..close];
                    if value != MARKER && value.chars().count() >= MIN_VALUE {
                        *hits += 1;
                        let mut out = String::with_capacity(token.len());
                        out.push_str(&token[..colon + 1]);
                        out.push_str(&after[..qpos]);
                        out.push(quote);
                        out.push_str(MARKER);
                        out.push(quote);
                        out.push_str(&rest[close + 1..]);
                        return Some(out);
                    }
                }
            }
        }
    }
    None
}

/// Replace the value of `NAME=credential` and `"NAME":"credential"` assignments.
fn scrub_assignments(line: &str, hits: &mut usize) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let end = token_end(rest);
        let token = &rest[..end];
        match scrub_assignment_token(token, hits) {
            Some(scrubbed) => out.push_str(&scrubbed),
            None => out.push_str(token),
        }
        rest = &rest[end..];
        // Preserve the whitespace run that follows, so lines keep their shape.
        let ws = rest
            .char_indices()
            .take_while(|(_, c)| c.is_whitespace())
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        out.push_str(&rest[..ws]);
        rest = &rest[ws..];
    }
    out
}

fn scrub_text(text: &str, hits: &mut usize) -> String {
    let mut prefixed = String::with_capacity(text.len());
    scrub_prefixed(text, &mut prefixed, hits);
    scrub_assignments(&prefixed, hits)
}

/// Scrub one observation in place. Returns the number of values withheld.
///
/// Every string the row persists is scrubbed, not just the prose: `props` is
/// written to the same append-only log and read back by every later fold and
/// packet, so a credential there is as permanent as one in `body`. The list is
/// explicit rather than a serialized-value walk because a fallback that scrubs
/// "everything" would also rewrite ids a claim cites.
pub fn scrub(obs: &mut Observation) -> usize {
    let mut hits = 0;
    obs.body = scrub_text(&obs.body, &mut hits);
    obs.subject = scrub_text(&obs.subject, &mut hits);
    if let Some(by) = obs.produced_by.as_mut() {
        *by = scrub_text(by, &mut hits);
    }
    for value in obs.props.values_mut() {
        *value = scrub_text(value, &mut hits);
    }
    // The replacement is deterministic and in place, so scrubbing an already
    // scrubbed observation is a no-op rather than a second marker.
    hits
}

/// Scrub one event in place. Returns the number of values withheld.
///
/// Same boundary as [`scrub`], one log over. An event carries ids, a cause, a
/// delta of facts and relations, and provenance naming a source — any of which
/// can hold a shell command or a delegated agent's words.
pub fn scrub_event(ev: &mut Event) -> usize {
    use physis_kernel::delta::Mutation;

    let mut hits = 0;
    ev.cause = scrub_text(&ev.cause, &mut hits);
    ev.actor.0 = scrub_text(&ev.actor.0, &mut hits);
    for mutation in ev.delta.mutations.iter_mut() {
        match mutation {
            Mutation::FactAdded { fact } => {
                fact.predicate = scrub_text(&fact.predicate, &mut hits);
                fact.object = scrub_text(&fact.object, &mut hits);
                if let Some(method) = fact.method.as_mut() {
                    *method = scrub_text(method, &mut hits);
                }
            }
            Mutation::FactRemoved { key } => *key = scrub_text(key, &mut hits),
            Mutation::RelationAdded { relation } => {
                relation.source.0 = scrub_text(&relation.source.0, &mut hits);
                relation.target.0 = scrub_text(&relation.target.0, &mut hits);
            }
            Mutation::RelationRemoved { key } => *key = scrub_text(key, &mut hits),
        }
    }
    if let Some(provenance) = ev.provenance.as_mut() {
        provenance.source = scrub_text(&provenance.source, &mut hits);
        for field in [
            provenance.table.as_mut(),
            provenance.row_key.as_mut(),
            provenance.watermark.as_mut(),
            provenance.model_stamp.as_mut(),
            provenance.ontology_version.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            *field = scrub_text(field, &mut hits);
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_token_never_reaches_the_log() {
        let mut obs = Observation::new("exec", "git config")
            .with_body("url = https://ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8@github.com/x/y");
        let hits = scrub(&mut obs);
        assert_eq!(hits, 1);
        assert!(!obs.body.contains("ghp_"), "body: {}", obs.body);
        assert!(obs.body.contains(MARKER), "body: {}", obs.body);
    }

    #[test]
    fn an_assignment_with_a_secret_name_is_withheld() {
        let mut obs = Observation::new("exec", "env").with_body("OPENAI_API_KEY=abcdefgh12345678");
        assert_eq!(scrub(&mut obs), 1);
        assert!(!obs.body.contains("abcdefgh12345678"), "body: {}", obs.body);
    }

    #[test]
    fn ordinary_text_is_untouched() {
        let body = "test result: ok. 3 passed; 0 failed -- monkey=banana";
        let mut obs = Observation::new("exec", "cargo test").with_body(body);
        assert_eq!(scrub(&mut obs), 0);
        assert_eq!(obs.body, body);
    }

    #[test]
    fn a_subject_carrying_a_key_is_scrubbed_too() {
        let mut obs = Observation::new(
            "exec",
            "curl -H 'Authorization: sk-abcdefghijklmnopqrstuvwx'",
        );
        assert!(scrub(&mut obs) >= 1);
        assert!(!obs.subject.contains("sk-abc"), "subject: {}", obs.subject);
    }

    #[test]
    fn a_long_prefixed_token_is_fully_removed() {
        let mut obs = Observation::new("exec", "stdout")
            .with_body(format!("sk-{}TAIL_SHOULD_NOT_SURVIVE", "a".repeat(230)));
        scrub(&mut obs);
        assert!(
            !obs.body.contains("TAIL_SHOULD_NOT_SURVIVE"),
            "credential suffix survived: {}",
            obs.body
        );
    }

    #[test]
    fn a_quoted_assignment_does_not_leak_the_remaining_words() {
        let mut obs = Observation::new("exec", "stdout")
            .with_body("SERVICE_PASSWORD=\"longpassword PRIVATE_SUFFIX\"");
        scrub(&mut obs);
        assert!(
            !obs.body.contains("PRIVATE_SUFFIX"),
            "quoted credential suffix survived: {}",
            obs.body
        );
    }

    #[test]
    fn scrubbing_twice_preserves_the_body() {
        let mut obs =
            Observation::new("exec", "stdout").with_body("SERVICE_PASSWORD=longpassword123");
        scrub(&mut obs);
        let first = obs.body.clone();
        scrub(&mut obs);
        assert_eq!(
            first, obs.body,
            "a re-append changed an already scrubbed body"
        );
    }

    #[test]
    fn a_structured_body_stays_valid_json() {
        let mut obs = Observation::new("epistemic", "claim:review")
            .with_body(format!("{{\"text\":\"sk-{}\"}}", "a".repeat(30)));
        scrub(&mut obs);
        assert!(
            serde_json::from_str::<serde_json::Value>(&obs.body).is_ok(),
            "structured body was corrupted: {}",
            obs.body
        );
        assert!(!obs.body.contains("sk-"), "body: {}", obs.body);
    }

    /// `props` is written to the same append-only log as `body`, so a secret
    /// that reached it was just as permanent. The body-only scrub passed for
    /// months with this hole open.
    #[test]
    fn a_json_colon_assignment_is_scrubbed_and_stays_valid_json() {
        let mut obs = Observation::new("exec", "stdout")
            .with_body(r#"{"API_KEY":"supersecretvalue12345678","other":"keep"}"#.to_string());
        assert_eq!(scrub(&mut obs), 1);
        assert!(
            !obs.body.contains("supersecretvalue12345678"),
            "body: {}",
            obs.body
        );
        assert!(
            serde_json::from_str::<serde_json::Value>(&obs.body).is_ok(),
            "structured body was corrupted: {}",
            obs.body
        );
        assert!(obs.body.contains("other"), "body: {}", obs.body);
    }

    #[test]
    fn a_property_value_carrying_a_key_is_scrubbed() {
        let mut obs = Observation::new("fs", "file:src/main.rs")
            .prop("kind", "file")
            .prop(
                "fingerprint",
                format!("ghp_{}TAIL_SHOULD_NOT_SURVIVE", "a".repeat(40)),
            );
        assert_eq!(scrub(&mut obs), 1);
        assert!(
            !obs.props["fingerprint"].contains("TAIL_SHOULD_NOT_SURVIVE"),
            "property tail survived: {}",
            obs.props["fingerprint"]
        );
        assert_eq!(
            obs.props["kind"], "file",
            "an unrelated property must not be rewritten"
        );
    }

    #[test]
    fn a_producer_name_carrying_a_key_is_scrubbed() {
        let mut obs =
            Observation::new("exec", "stdout").by(format!("watcher:sk-{}", "b".repeat(30)));
        assert!(scrub(&mut obs) >= 1);
        assert!(!obs.produced_by.as_deref().unwrap().contains("sk-"));
    }

    /// The event log is persistent too, and `cause` is often a command line.
    #[test]
    fn an_event_cause_and_fact_object_are_scrubbed() {
        use physis_kernel::delta::{Delta, Mutation};
        use physis_kernel::fact::Fact;
        use physis_kernel::ids::EntityId;

        let mut event = Event {
            seq: 0,
            at: chrono::Utc::now(),
            actor: physis_kernel::ActorId("agent:opencode".into()),
            cause: "curl -H 'Authorization: Bearer sk-aaaaaaaaaaaaaaaaaaaaaaaa'".into(),
            delta: Delta {
                base_revision: None,
                mutations: vec![Mutation::FactAdded {
                    fact: Fact {
                        subject: EntityId::new("file", "src/lib.rs"),
                        predicate: "OBSERVED".into(),
                        object: format!("sk-{}TAIL_SHOULD_NOT_SURVIVE", "c".repeat(30)),
                        confidence: 1.0,
                        derived_from: Vec::new(),
                        method: None,
                    },
                }],
            },
            evidence: Vec::new(),
            provenance: None,
        };
        assert!(scrub_event(&mut event) >= 2);
        assert!(!event.cause.contains("sk-"));
        let Mutation::FactAdded { fact } = &event.delta.mutations[0] else {
            panic!("mutation shape changed");
        };
        assert!(!fact.object.contains("TAIL_SHOULD_NOT_SURVIVE"));
        assert_eq!(fact.subject.0, "file:src/lib.rs");
    }
}
