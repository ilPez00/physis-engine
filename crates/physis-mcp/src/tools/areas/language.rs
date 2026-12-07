//! Language organs share runtime behavior; read tools never append evidence.
use crate::schema::{Access, ErrorCode, ToolOutcome};
use crate::tools::{s, ToolDef};
use physis_runtime::{
    language::{SourceLanguage, MAX_PROOF_STEPS, MAX_RESPONSE_BYTES},
    Runtime,
};
use serde_json::{json, Value};

const OPERATIONS: &[(&str, &str)] = &[
    ("inspect", "Inspect a controlled English/Italian/formal source, spans and explicit semantic gaps; no LLM, grounding, persistence or execution."),
    ("parse", "Parse the supported unary grammar with source provenance; unsupported syntax remains incomplete."),
    ("normalize", "Normalize supported propositions under an explicit versioned concept map; retains source identity and ambiguity."),
    ("compare", "Compare complete normalized formula sets under the declared mapping, not arbitrary semantic equivalence; partial parses remain unresolved."),
    ("infer", "Bounded Horn inference with replay-checkable premise/rule/substitution evidence. Conclusions are conditional, not independently grounded."),
    ("explain", "Read an active persisted language source/proposition/proof and its exact premises; never promotes assertions to physical truth."),
    ("linearize", "Realize the admitted formula fragment in English, Italian or formal syntax; rejects incomplete or unsupported meanings."),
    ("ingest", "Explicitly append validated language analysis and conditional proofs to the canonical observation log; identical ingestion is idempotent."),
    ("withdraw", "Explicitly withdraw a language source and its dependent projections; retains append-only evidence and cannot silently revive identical input."),
];

pub fn definitions() -> Vec<ToolDef> {
    OPERATIONS.iter().map(|(operation, description)| {
        let name = match *operation {
            "inspect" => "physis.language.inspect", "parse" => "physis.language.parse",
            "normalize" => "physis.language.normalize", "compare" => "physis.language.compare",
            "infer" => "physis.language.infer", "explain" => "physis.language.explain",
            "linearize" => "physis.language.linearize", "ingest" => "physis.language.ingest",
            "withdraw" => "physis.language.withdraw", _ => unreachable!(),
        };
        let language = json!({"type":"string", "enum":["en","it","formal"]});
        let mut properties = serde_json::Map::new();
        let required = if matches!(*operation, "explain" | "withdraw") {
            properties.insert("id".into(), json!({"type":"string"}));
            vec!["id"]
        } else if *operation == "compare" {
            properties.insert("source_a".into(), json!({"type":"string"}));
            properties.insert("source_b".into(), json!({"type":"string"}));
            properties.insert("language_a".into(), language.clone());
            properties.insert("language_b".into(), language.clone());
            vec!["source_a", "source_b", "language_a", "language_b"]
        } else {
            properties.insert("source".into(), json!({"type":"string"}));
            properties.insert("language".into(), language.clone());
            if *operation == "infer" {
                properties.insert("steps".into(), json!({"type":"integer", "minimum":1, "maximum":MAX_PROOF_STEPS}));
            }
            if *operation == "linearize" { properties.insert("target_language".into(), language); }
            if *operation == "linearize" { vec!["source", "language", "target_language"] }
            else { vec!["source", "language"] }
        };
        ToolDef { name, description, area:"language",
            access: if matches!(*operation, "ingest" | "withdraw") { Access::Mutating } else { Access::ReadOnly },
            schema: json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}) }
    }).collect()
}

pub fn handles(name: &str) -> bool {
    // The nine names are quoted here rather than
    // derived from OPERATIONS at match time: every
    // other area declares its dispatch arms as quoted
    // names in this fn, and the research-loop card
    // static/mcp-def-has-dispatch-arm reads exactly
    // that as its dispatch authority. A prefix-strip
    // here made the card read the bare area prefix
    // as a routable-but-undeclared name. Keep in
    // sync with OPERATIONS: the catalogue test in
    // tests.rs fails if a definition gains no arm,
    // and the card fails if an arm names no
    // definition.
    matches!(
        name,
        "physis.language.inspect"
            | "physis.language.parse"
            | "physis.language.normalize"
            | "physis.language.compare"
            | "physis.language.infer"
            | "physis.language.explain"
            | "physis.language.linearize"
            | "physis.language.ingest"
            | "physis.language.withdraw"
    )
}

fn encode<T: serde::Serialize>(value: &T, text: String) -> anyhow::Result<ToolOutcome> {
    let serialized = serde_json::to_vec(value)?;
    if serialized.len() > MAX_RESPONSE_BYTES {
        anyhow::bail!("language response exceeds byte budget");
    }
    Ok(ToolOutcome::ok(serde_json::from_slice(&serialized)?, text))
}

fn run(rt: &mut Runtime, name: &str, args: &Value) -> anyhow::Result<ToolOutcome> {
    let language = |key| SourceLanguage::parse(&s(args, key)).map_err(anyhow::Error::msg);
    match name.strip_prefix("physis.language.").unwrap_or("") {
        "inspect" | "parse" => {
            let analysis = rt.language_inspect(&s(args, "source"), language("language")?)?;
            let text = analysis.render();
            encode(&analysis, text)
        }
        "normalize" => {
            let analysis = rt.language_inspect(&s(args, "source"), language("language")?)?;
            let text = analysis.render();
            encode(
                &json!({"normalized":analysis.meaning(), "analysis":analysis, "grounded":false}),
                text,
            )
        }
        "compare" => {
            let comparison = rt.language_compare(
                &s(args, "source_a"),
                language("language_a")?,
                &s(args, "source_b"),
                language("language_b")?,
            )?;
            let text = format!(
                "COMPARE {:?} · mapping {} · grounded=false\nonly_a={} only_b={}",
                comparison.status,
                comparison.mapping,
                comparison.only_a.len(),
                comparison.only_b.len()
            );
            encode(&comparison, text)
        }
        "infer" => {
            let steps = args
                .get("steps")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_PROOF_STEPS as u64) as usize;
            let inference = rt.language_infer(&s(args, "source"), language("language")?, steps)?;
            let text = inference.render();
            encode(&inference, text)
        }
        "explain" => {
            let record = rt.language_explain(&s(args, "id"))?;
            let text = record.render();
            encode(&record, text)
        }
        "linearize" => {
            let lines = rt.language_linearize(
                &s(args, "source"),
                language("language")?,
                language("target_language")?,
            )?;
            encode(
                &json!({"lines":lines, "language":s(args,"target_language"), "grounded":false}),
                lines.join("; "),
            )
        }
        "ingest" => {
            let receipt = rt.language_ingest(&s(args, "source"), language("language")?)?;
            let text = format!(
                "INGEST {} · added={} · observation={}\n{}",
                receipt.record.analysis.id,
                receipt.observations_added,
                receipt.observation_seq,
                receipt.record.render()
            );
            encode(&receipt, text)
        }
        "withdraw" => {
            let id = s(args, "id");
            rt.language_withdraw(&id)?;
            encode(
                &json!({"id":id, "withdrawn":true, "history_retained":true}),
                format!("WITHDRAW {id} · history retained"),
            )
        }
        _ => anyhow::bail!("unknown language operation"),
    }
}

pub fn dispatch(rt: &mut Runtime, name: &str, args: &Value) -> ToolOutcome {
    match run(rt, name, args) {
        Ok(outcome) => outcome,
        Err(error) => {
            let io_error = error.chain().any(|e| e.is::<std::io::Error>());
            let code = if io_error {
                ErrorCode::Environment
            } else if matches!(name, "physis.language.explain" | "physis.language.withdraw") {
                ErrorCode::NotFound
            } else {
                ErrorCode::InvalidArgument
            };
            ToolOutcome::err_code(code, format!("{error:#}"), None)
        }
    }
}
