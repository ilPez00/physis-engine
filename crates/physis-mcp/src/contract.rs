//! Declared response contracts for the MCP surface.
//!
//! Requests are strict: unknown keys are rejected before dispatch. Responses are
//! the opposite by design — a consumer must tolerate fields it does not know,
//! or the engine could never add one without breaking every host. Conjure's
//! RFC 004 states the asymmetry: "clients must tolerate extra fields in a
//! server response."
//!
//! A tool absent from this table has no declared contract. `describe` reports
//! `outputSchema` only where one exists, so silence is never read as parity.
//!
//! One table feeds both the advertisement and the test, so the two cannot
//! drift apart.

use serde_json::{json, Map, Value};

/// (tool, required response keys with their JSON type).
const CONTRACTS: &[(&str, &[(&str, &str)])] = &[
    (
        "physis.search",
        &[
            ("query", "string"),
            ("method", "string"),
            ("representation", "string"),
            ("hits", "array"),
            ("truncated", "boolean"),
        ],
    ),
    (
        "physis.provider.list",
        &[("providers", "array"), ("certified", "boolean")],
    ),
    (
        "physis.assistant.ask",
        &[
            ("subject", "string"),
            ("answer", "string"),
            ("provider", "string"),
            ("model", "string"),
            ("cited_seqs", "array"),
            ("supplied_seqs", "array"),
            ("tokens", "integer"),
            ("budget", "integer"),
            ("certified", "boolean"),
            ("committed", "boolean"),
        ],
    ),
    (
        "physis.globe.project",
        &[
            ("features", "array"),
            ("unmapped", "integer"),
            ("withheld", "integer"),
            ("relations", "array"),
            ("truncated", "boolean"),
            ("certified", "boolean"),
        ],
    ),
    (
        "physis.globe.map",
        &[
            ("proposal", "object"),
            ("committed", "boolean"),
            ("executable", "boolean"),
            ("certified", "boolean"),
        ],
    ),
];

/// JSON Schema for a declared response, or `None` when the tool declares none.
///
/// `additionalProperties: true` is deliberate: this schema constrains the
/// present, it does not forbid additions.
pub fn output_schema(name: &str) -> Option<Value> {
    let (_, required) = CONTRACTS.iter().find(|(tool, _)| *tool == name)?;
    let mut properties = Map::new();
    for (key, kind) in required.iter() {
        properties.insert((*key).to_string(), json!({ "type": kind }));
    }
    let required: Vec<&str> = required.iter().map(|(key, _)| *key).collect();
    Some(json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": true,
    }))
}

/// Every tool that declares a response contract.
pub fn declared() -> impl Iterator<Item = &'static str> {
    CONTRACTS.iter().map(|(tool, _)| *tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_schema_requires_the_keys_it_names() {
        let schema = output_schema("physis.search").expect("search declares a contract");
        let required = schema["required"].as_array().unwrap();
        assert!(required.iter().any(|k| k == "hits"));
        assert_eq!(
            schema["properties"]["hits"]["type"], "array",
            "the advertised type must be the declared one"
        );
        assert_eq!(
            schema["additionalProperties"],
            json!(true),
            "a newer engine may add fields; the contract must permit it"
        );
    }

    #[test]
    fn an_undeclared_tool_says_nothing_rather_than_guessing() {
        assert!(output_schema("physis.not_a_tool").is_none());
        assert!(output_schema("physis.remember").is_none());
    }
}
