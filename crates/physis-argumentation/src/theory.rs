use pickaxe_rs::io::simple::{
    RulePreference as PickaxeRulePreference, SimpleContrariness, SimpleDefeasibleRule,
    SimplePremise, SimpleStrictRule, SimpleTheory,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A premise kind in ASPIC+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PremiseKind {
    /// Axiom (Kn) — cannot be attacked.
    Axiom,
    /// Ordinary premise (Kp) — can be undermined.
    Ordinary,
}

/// A contrariness relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContrarinessRelation {
    /// Symmetric contradictory: a and -a attack each other.
    Contradictory,
    /// Asymmetric contrary: attacker is a contrary of target.
    Contrary,
}

/// A single premise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Premise {
    pub formula: String,
    pub kind: PremiseKind,
}

/// A strict rule: antecedents → consequent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrictRule {
    pub id: String,
    pub antecedents: Vec<String>,
    pub consequent: String,
}

/// A defeasible rule: antecedents ⇒ consequent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefeasibleRule {
    pub id: String,
    pub antecedents: Vec<String>,
    pub consequent: String,
    /// Optional name formula for undercut attacks.
    pub name: Option<String>,
}

/// A contrariness pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContrarinessPair {
    pub target: String,
    pub attacker: String,
    pub relation: ContrarinessRelation,
}

/// A pairwise rule preference: superior > inferior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePreference {
    pub superior: String,
    pub inferior: String,
}

/// An ASPIC+ theory built from string formulas.
///
/// Build using the fluent builder methods, then pass to `evaluate()`,
/// `argue()`, `why_not()`, or `what_changes_if()`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Theory {
    pub premises: Vec<Premise>,
    pub strict_rules: Vec<StrictRule>,
    pub defeasible_rules: Vec<DefeasibleRule>,
    pub contrariness: Vec<ContrarinessPair>,
    pub rule_preferences: Vec<RulePreference>,
    pub classical_negation: bool,
}

impl Theory {
    /// Create a new empty theory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an ordinary premise.
    pub fn ordinary_premise(mut self, formula: impl Into<String>) -> Self {
        self.premises.push(Premise {
            formula: formula.into(),
            kind: PremiseKind::Ordinary,
        });
        self
    }

    /// Add an axiom premise.
    pub fn axiom(mut self, formula: impl Into<String>) -> Self {
        self.premises.push(Premise {
            formula: formula.into(),
            kind: PremiseKind::Axiom,
        });
        self
    }

    /// Add a strict rule.
    pub fn strict_rule(
        mut self,
        id: impl Into<String>,
        antecedents: Vec<String>,
        consequent: impl Into<String>,
    ) -> Self {
        self.strict_rules.push(StrictRule {
            id: id.into(),
            antecedents,
            consequent: consequent.into(),
        });
        self
    }

    /// Add a defeasible rule.
    pub fn defeasible_rule(
        mut self,
        id: impl Into<String>,
        antecedents: Vec<String>,
        consequent: impl Into<String>,
    ) -> Self {
        self.defeasible_rules.push(DefeasibleRule {
            id: id.into(),
            antecedents,
            consequent: consequent.into(),
            name: None,
        });
        self
    }

    /// Add a named defeasible rule (name can be undercut).
    pub fn named_defeasible_rule(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        antecedents: Vec<String>,
        consequent: impl Into<String>,
    ) -> Self {
        self.defeasible_rules.push(DefeasibleRule {
            id: id.into(),
            antecedents,
            consequent: consequent.into(),
            name: Some(name.into()),
        });
        self
    }

    /// Add an asymmetric contrary relation (attacker is a contrary of target).
    pub fn contrary(mut self, target: impl Into<String>, attacker: impl Into<String>) -> Self {
        self.contrariness.push(ContrarinessPair {
            target: target.into(),
            attacker: attacker.into(),
            relation: ContrarinessRelation::Contrary,
        });
        self
    }

    /// Add a symmetric contradictory relation.
    pub fn contradictory(mut self, a: impl Into<String>, b: impl Into<String>) -> Self {
        let a = a.into();
        let b = b.into();
        self.contrariness.push(ContrarinessPair {
            target: a.clone(),
            attacker: b.clone(),
            relation: ContrarinessRelation::Contradictory,
        });
        self.contrariness.push(ContrarinessPair {
            target: b,
            attacker: a,
            relation: ContrarinessRelation::Contradictory,
        });
        self
    }

    /// Add a rule preference: superior > inferior.
    pub fn rule_preference(
        mut self,
        superior: impl Into<String>,
        inferior: impl Into<String>,
    ) -> Self {
        self.rule_preferences.push(RulePreference {
            superior: superior.into(),
            inferior: inferior.into(),
        });
        self
    }

    /// Enable classical negation mode (p and -p are automatically contradictory).
    pub fn classical_negation(mut self, on: bool) -> Self {
        self.classical_negation = on;
        self
    }

    /// Convert to the pickaxe-rs SimpleTheory format.
    pub(crate) fn to_pickaxe(&self) -> SimpleTheory {
        SimpleTheory {
            premises: self
                .premises
                .iter()
                .map(|p| SimplePremise {
                    formula: p.formula.clone(),
                    kind: match p.kind {
                        PremiseKind::Axiom => "axiom".to_string(),
                        PremiseKind::Ordinary => "ordinary".to_string(),
                    },
                })
                .collect(),
            strict_rules: self
                .strict_rules
                .iter()
                .map(|r| SimpleStrictRule {
                    id: r.id.clone(),
                    antecedents: r.antecedents.clone(),
                    consequent: r.consequent.clone(),
                })
                .collect(),
            defeasible_rules: self
                .defeasible_rules
                .iter()
                .map(|r| SimpleDefeasibleRule {
                    id: r.id.clone(),
                    antecedents: r.antecedents.clone(),
                    consequent: r.consequent.clone(),
                    name: r.name.clone(),
                })
                .collect(),
            contrariness: self
                .contrariness
                .iter()
                .map(|c| SimpleContrariness {
                    target: c.target.clone(),
                    attacker: c.attacker.clone(),
                    relation: match c.relation {
                        ContrarinessRelation::Contradictory => "contradictory".to_string(),
                        ContrarinessRelation::Contrary => "contrary".to_string(),
                    },
                })
                .collect(),
            rule_preferences: self
                .rule_preferences
                .iter()
                .map(|r| PickaxeRulePreference {
                    superior: r.superior.clone(),
                    inferior: r.inferior.clone(),
                })
                .collect(),
            classical_negation: self.classical_negation,
        }
    }

    /// Get all conclusion strings appearing in this theory (from rules and premises).
    pub fn all_conclusions(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for p in &self.premises {
            set.insert(p.formula.clone());
        }
        for r in &self.strict_rules {
            set.insert(r.consequent.clone());
        }
        for r in &self.defeasible_rules {
            set.insert(r.consequent.clone());
            if let Some(n) = &r.name {
                set.insert(n.clone());
            }
        }
        for c in &self.contrariness {
            set.insert(c.target.clone());
            set.insert(c.attacker.clone());
        }
        set
    }
}
