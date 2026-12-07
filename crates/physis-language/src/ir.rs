use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "physis-language/1";
pub const PARSER: &str = "controlled:physis-language/1";
pub const MAPPING: &str = "socrates-human-mortal/1";
pub const MAX_SOURCE_BYTES: usize = 16_384;
pub const MAX_STATEMENTS: usize = 64;
pub const MAX_PROOF_STEPS: usize = 256;
pub const MAX_RESPONSE_BYTES: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    En,
    It,
    Formal,
}

impl SourceLanguage {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "en" | "english" => Ok(Self::En),
            "it" | "italian" => Ok(Self::It),
            "formal" => Ok(Self::Formal),
            _ => Err(format!(
                "unsupported language {value:?}; supported: en, it, formal"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::It => "it",
            Self::Formal => "formal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Term {
    Entity(String),
    Variable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Atom {
    pub predicate: String,
    pub term: Term,
    pub negated: bool,
}

impl Atom {
    pub fn substitute(&self, variable: &str, entity: &str) -> Self {
        let mut atom = self.clone();
        if atom.term == Term::Variable(variable.into()) {
            atom.term = Term::Entity(entity.into());
        }
        atom
    }

    pub fn opposite(&self) -> Self {
        let mut atom = self.clone();
        atom.negated = !atom.negated;
        atom
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Formula {
    Atom {
        atom: Atom,
    },
    ForAll {
        variable: String,
        antecedent: Atom,
        consequent: Atom,
    },
}

impl Formula {
    pub fn normalized(&self) -> Self {
        match self {
            Self::Atom { .. } => self.clone(),
            Self::ForAll {
                variable,
                antecedent,
                consequent,
            } => {
                let rename = |atom: &Atom| {
                    let mut result = atom.clone();
                    if result.term == Term::Variable(variable.clone()) {
                        result.term = Term::Variable("v0".into());
                    }
                    result
                };
                Self::ForAll {
                    variable: "v0".into(),
                    antecedent: rename(antecedent),
                    consequent: rename(consequent),
                }
            }
        }
    }

    pub fn id(&self) -> String {
        let normalized = serde_json::to_string(&self.normalized()).expect("serializable formula");
        identity("proposition", &[SCHEMA, MAPPING, &normalized])
    }

    pub fn validate(&self) -> Result<(), String> {
        let valid_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 80
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        let valid_atom = |atom: &Atom| {
            valid_id(&atom.predicate)
                && match &atom.term {
                    Term::Entity(id) | Term::Variable(id) => valid_id(id),
                }
        };
        match self {
            Self::Atom { atom } if valid_atom(atom) && matches!(atom.term, Term::Entity(_)) => {
                Ok(())
            }
            Self::ForAll {
                variable,
                antecedent,
                consequent,
            } if valid_id(variable)
                && valid_atom(antecedent)
                && valid_atom(consequent)
                && antecedent.term == Term::Variable(variable.clone())
                && consequent.term == Term::Variable(variable.clone()) =>
            {
                Ok(())
            }
            _ => Err("outside supported unary, range-restricted Horn fragment".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementStatus {
    Asserted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statement {
    pub id: String,
    pub span: Span,
    pub formula: Formula,
    pub status: StatementStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub span: Span,
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    pub schema: String,
    pub id: String,
    pub source_hash: String,
    pub source_language: SourceLanguage,
    pub source: String,
    pub parser: String,
    pub concept_mapping: String,
    pub complete: bool,
    pub statements: Vec<Statement>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Analysis {
    pub fn meaning(&self) -> Vec<Formula> {
        let mut values: Vec<_> = self
            .statements
            .iter()
            .map(|s| s.formula.normalized())
            .collect();
        values.sort();
        values.dedup();
        values
    }

    /// Reparse before trusting imported analysis: IDs, spans, versions and formulas
    /// are evidence-bearing contracts, not caller-asserted verification flags.
    pub fn validate(&self) -> Result<(), String> {
        let actual = crate::inspect(&self.source, self.source_language)?;
        if self != &actual {
            return Err("analysis differs from independently reparsed source".into());
        }
        Ok(())
    }

    pub fn render(&self) -> String {
        let mut text = format!(
            "LANGUAGE {}\nSOURCE {}\nPARSER {}\nMAPPING {}\nCOMPLETE {}\nASSERTIONS (not independently grounded)\n",
            self.source_language.label(), self.id, self.parser, self.concept_mapping, self.complete
        );
        for statement in &self.statements {
            text.push_str(&format!(
                "{} [{}..{}] {}\n",
                statement.id,
                statement.span.start,
                statement.span.end,
                display_formula(&statement.formula)
            ));
        }
        for diagnostic in &self.diagnostics {
            text.push_str(&format!(
                "GAP {} [{}..{}]: {}\n",
                diagnostic.code, diagnostic.span.start, diagnostic.span.end, diagnostic.detail
            ));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub id: String,
    pub conclusion: Atom,
    pub premise: String,
    pub rule: String,
    pub substitution: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inference {
    pub analysis: Analysis,
    pub complete: bool,
    pub facts: Vec<Atom>,
    pub proofs: Vec<Proof>,
    pub contradictions: Vec<Atom>,
    pub steps: usize,
    pub step_limit: usize,
    pub reason: String,
    pub grounded: bool,
}

impl Inference {
    pub fn render(&self) -> String {
        let mut text = self.analysis.render();
        text.push_str(&format!(
            "INFERENCE complete={} steps={}/{} grounded=false\n{}\n",
            self.complete, self.steps, self.step_limit, self.reason
        ));
        for proof in &self.proofs {
            text.push_str(&format!(
                "DERIVED {}: {}\n  premise {}\n  rule {}\n  substitution {:?}\n",
                proof.id,
                display_formula(&Formula::Atom {
                    atom: proof.conclusion.clone()
                }),
                proof.premise,
                proof.rule,
                proof.substitution
            ));
        }
        for atom in &self.contradictions {
            text.push_str(&format!(
                "CONTRADICTORY {} (both polarities retained)\n",
                display_formula(&Formula::Atom { atom: atom.clone() })
            ));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonStatus {
    NormalizedEqual,
    Different,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    pub status: ComparisonStatus,
    pub mapping: String,
    pub a: Analysis,
    pub b: Analysis,
    pub only_a: Vec<Formula>,
    pub only_b: Vec<Formula>,
    pub grounded: bool,
}

pub fn identity(kind: &str, parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("{kind}:{:x}", hash.finalize())
}

fn display_formula(formula: &Formula) -> String {
    match crate::linearize(formula, SourceLanguage::Formal) {
        Ok(text) => text,
        Err(error) => format!("UNSUPPORTED FORMULA: {error}"),
    }
}
