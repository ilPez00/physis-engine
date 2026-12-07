//! Native language verbs delegate to the same MCP dispatcher; no semantic copy.
use clap::{Args, Subcommand};
use physis_runtime::language::{relations, SourceLanguage};
use physis_runtime::Runtime;
use serde_json::json;
use std::path::Path;

#[derive(Args)]
pub struct Input {
    pub source: String,
    #[arg(long, default_value = "en", value_parser = ["en", "it", "formal"])]
    pub language: String,
}

#[derive(Subcommand)]
pub enum LanguageCmd {
    /// Inspect supported syntax, source spans and explicit semantic gaps.
    Inspect(Input),
    /// Parse the controlled grammar; assertions are not independently grounded.
    Parse(Input),
    /// Normalize under the pinned concept mapping.
    Normalize(Input),
    /// Bounded, conditional Horn inference with replay-checkable proofs.
    Infer {
        #[command(flatten)]
        input: Input,
        #[arg(long, default_value_t = 256, value_parser = clap::value_parser!(u64).range(1..=256))]
        steps: u64,
    },
    /// Compare normalized supported meanings, not arbitrary semantic equivalence.
    Compare {
        source_a: String,
        source_b: String,
        #[arg(long, default_value = "en", value_parser = ["en", "it", "formal"])]
        language_a: String,
        #[arg(long, default_value = "it", value_parser = ["en", "it", "formal"])]
        language_b: String,
    },
    /// Explain an active persisted language source, proposition or proof.
    Explain { id: String },
    /// Parse prose into typed relation triples, or realize triples back into
    /// prose. Lexicon = the active ontology's verbs; unknown phrases refused.
    Relations {
        /// Prose or formal `rel|VERB|a|b` source.
        source: Option<String>,
        #[arg(long, default_value = "en", value_parser = ["en", "it", "formal"])]
        language: String,
        /// JSON array of {"verb","subject","object"} to realize.
        #[arg(long)]
        linearize: Option<String>,
        /// Target language for --linearize (defaults to --language).
        #[arg(long, value_parser = ["en", "it", "formal"])]
        target_language: Option<String>,
        /// Resolve each name against the world and report what it binds to.
        /// Ambiguous names stay ambiguous; nothing is picked.
        #[arg(long)]
        bind: bool,
    },
    /// Realize a supported meaning; requires complete semantics.
    Linearize {
        #[command(flatten)]
        input: Input,
        #[arg(long, value_parser = ["en", "it", "formal"])]
        target_language: String,
    },
    /// Explicitly append validated language evidence to the canonical world.
    Ingest(Input),
    /// Withdraw a source and dependent projections, retaining historical evidence.
    Withdraw { id: String },
}

impl LanguageCmd {
    pub fn run(self, rt: &mut Runtime, root: &Path, json_output: bool) -> anyhow::Result<()> {
        if let Self::Relations {
            source,
            language,
            linearize,
            target_language,
            bind,
        } = self
        {
            return run_relations(
                rt,
                json_output,
                source,
                language,
                linearize,
                target_language,
                bind,
            );
        }
        let (tool, args) = match self {
            Self::Inspect(i) => (
                "physis.language.inspect",
                json!({"source":i.source,"language":i.language}),
            ),
            Self::Parse(i) => (
                "physis.language.parse",
                json!({"source":i.source,"language":i.language}),
            ),
            Self::Normalize(i) => (
                "physis.language.normalize",
                json!({"source":i.source,"language":i.language}),
            ),
            Self::Infer { input: i, steps } => (
                "physis.language.infer",
                json!({"source":i.source,"language":i.language,"steps":steps}),
            ),
            Self::Compare {
                source_a,
                source_b,
                language_a,
                language_b,
            } => (
                "physis.language.compare",
                json!({"source_a":source_a,"source_b":source_b,"language_a":language_a,"language_b":language_b}),
            ),
            Self::Explain { id } => ("physis.language.explain", json!({"id":id})),
            Self::Linearize {
                input: i,
                target_language,
            } => (
                "physis.language.linearize",
                json!({"source":i.source,"language":i.language,"target_language":target_language}),
            ),
            Self::Ingest(i) => (
                "physis.language.ingest",
                json!({"source":i.source,"language":i.language}),
            ),
            Self::Withdraw { id } => ("physis.language.withdraw", json!({"id":id})),
            Self::Relations { .. } => unreachable!("handled before the MCP dispatch"),
        };
        // Reuse the entrypoint's parity seam rather than reaching into another
        // subsystem from this handler. Encode strings as JSON strings so values
        // such as `true` remain source text, not accidental boolean arguments.
        let values: Vec<_> = args
            .as_object()
            .expect("constructed object")
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect();
        let pairs: Vec<_> = values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let outcome = crate::mcp_call(rt, root, tool, &pairs)?;
        crate::report(json_output, outcome);
        Ok(())
    }
}

fn run_relations(
    rt: &Runtime,
    json_output: bool,
    source: Option<String>,
    language: String,
    linearize: Option<String>,
    target_language: Option<String>,
    bind: bool,
) -> anyhow::Result<()> {
    let language = SourceLanguage::parse(&language).map_err(|e| anyhow::anyhow!(e))?;
    if let Some(raw) = linearize {
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&raw)
            .map_err(|e| anyhow::anyhow!("--linearize must be a JSON array: {e}"))?;
        let relations: Vec<relations::Relation> = parsed
            .iter()
            .map(|value| relations::Relation {
                verb: value
                    .get("verb")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                subject: value
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                object: value
                    .get("object")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
        let target = match target_language {
            Some(target) => SourceLanguage::parse(&target).map_err(|e| anyhow::anyhow!(e))?,
            None => language,
        };
        let texts = rt.language_relations_linearize(&relations, target)?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&texts)?);
        } else {
            for text in texts {
                println!("{text}");
            }
        }
        return Ok(());
    }
    let source = source.ok_or_else(|| anyhow::anyhow!("provide a source or --linearize"))?;
    let relations = rt.language_relations_parse(&source, language)?;
    if bind {
        let bound = rt.language_relations_bind(&relations);
        if json_output {
            let rows: Vec<serde_json::Value> = bound
                .iter()
                .map(|b| {
                    let end = |binding: &relations::Binding| match binding {
                        relations::Binding::Resolved(id) => {
                            serde_json::json!({"status": "resolved", "id": id})
                        }
                        relations::Binding::Unknown => serde_json::json!({"status": "unknown"}),
                        relations::Binding::Ambiguous(ids) => {
                            serde_json::json!({"status": "ambiguous", "ids": ids})
                        }
                    };
                    serde_json::json!({
                        "verb": b.relation.verb,
                        "subject": end(&b.subject),
                        "object": end(&b.object),
                        "grounded": b.is_ground(),
                    })
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            for b in &bound {
                let end = |binding: &relations::Binding| match binding {
                    relations::Binding::Resolved(id) => id.clone(),
                    relations::Binding::Unknown => "?unknown".to_string(),
                    relations::Binding::Ambiguous(ids) => {
                        format!("?ambiguous({})", ids.join(" | "))
                    }
                };
                println!(
                    "{} --{}--> {}{}",
                    end(&b.subject),
                    b.relation.verb,
                    end(&b.object),
                    if b.is_ground() {
                        ""
                    } else {
                        "   [not grounded]"
                    }
                );
            }
        }
        return Ok(());
    }
    if json_output {
        let rows: Vec<serde_json::Value> = relations
            .iter()
            .map(|r| serde_json::json!({"verb": r.verb, "subject": r.subject, "object": r.object}))
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        for r in &relations {
            println!("{} --{}--> {}", r.subject, r.verb, r.object);
        }
    }
    Ok(())
}
