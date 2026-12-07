//! Shared language operations. Only explicit ingest/withdraw mutate observations.
use crate::Runtime;
use anyhow::{anyhow, bail, Result};
use physis_kernel::Observation;
pub use physis_language::relations;
pub use physis_language::{
    Analysis, Comparison, Formula, Inference, LanguageRecord, SourceLanguage, MAX_PROOF_STEPS,
    MAX_RESPONSE_BYTES,
};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct LanguageReceipt {
    pub record: LanguageRecord,
    pub observations_added: usize,
    pub observation_seq: u64,
    pub world_revision: Option<String>,
}

impl Runtime {
    pub fn language_inspect(&self, source: &str, language: SourceLanguage) -> Result<Analysis> {
        physis_language::inspect(source, language).map_err(|e| anyhow!(e))
    }

    /// Verb lexicon for binary relation sentences: the active ontology's verbs
    /// with their mechanical English phrases. No vocabulary is invented — a
    /// phrase the ontology does not declare is refused by the parser.
    pub fn relation_lexicon(&self) -> Vec<physis_language::relations::VerbPhrase> {
        self.relation_lexicon_for(SourceLanguage::En)
    }

    /// Language-aware lexicon: Italian uses the registered phrase table, which
    /// skips a verb it has no phrase for (refusal, not a made-up translation).
    pub fn relation_lexicon_for(
        &self,
        language: SourceLanguage,
    ) -> Vec<physis_language::relations::VerbPhrase> {
        let ontology = self.ontology();
        ontology
            .relations
            .values()
            .filter_map(|r| {
                let phrase = match language {
                    SourceLanguage::It => {
                        physis_language::relations::italian_phrase(&r.name)?.to_string()
                    }
                    SourceLanguage::En | SourceLanguage::Formal => {
                        physis_language::relations::english_phrase(&r.name)
                    }
                };
                Some(physis_language::relations::VerbPhrase {
                    verb: r.name.clone(),
                    phrase,
                })
            })
            .collect()
    }

    pub fn language_relations_parse(
        &self,
        source: &str,
        language: SourceLanguage,
    ) -> Result<Vec<physis_language::relations::Relation>> {
        physis_language::relations::parse(source, language, &self.relation_lexicon_for(language))
            .map_err(|e| anyhow!(e))
    }

    /// Resolve the names in parsed relations against this world.
    ///
    /// The parser cannot know whether `alpha` names one symbol or three, so
    /// nothing is picked: every candidate is returned and the caller decides.
    /// A canonical id that the world already holds binds to itself.
    /// Document-declared aliases load into the same alias table: a declared
    /// name resolves to its declared ids — unknown / one / ambiguous — never
    /// a pick.
    ///
    /// The label and `::name` scans are linear in the entity count; a caller
    /// binding many sentences should pass ids rather than labels, which hit the
    /// map directly.
    pub fn language_relations_bind(
        &self,
        relations: &[physis_language::relations::Relation],
    ) -> Vec<physis_language::relations::BoundRelation> {
        physis_language::relations::bind(relations, |name| {
            physis_query::engine::name_candidates(&self.snap, name)
        })
    }

    pub fn language_relations_linearize(
        &self,
        relations: &[physis_language::relations::Relation],
        language: SourceLanguage,
    ) -> Result<Vec<String>> {
        let lexicon = self.relation_lexicon_for(language);
        relations
            .iter()
            .map(|relation| {
                physis_language::relations::linearize(relation, language, &lexicon)
                    .map_err(|e| anyhow!(e))
            })
            .collect()
    }

    pub fn language_infer(
        &self,
        source: &str,
        language: SourceLanguage,
        steps: usize,
    ) -> Result<Inference> {
        let analysis = self.language_inspect(source, language)?;
        physis_language::infer(&analysis, steps).map_err(|e| anyhow!(e))
    }

    pub fn language_compare(
        &self,
        source_a: &str,
        language_a: SourceLanguage,
        source_b: &str,
        language_b: SourceLanguage,
    ) -> Result<Comparison> {
        let a = self.language_inspect(source_a, language_a)?;
        let b = self.language_inspect(source_b, language_b)?;
        physis_language::compare(&a, &b).map_err(|e| anyhow!(e))
    }

    pub fn language_linearize(
        &self,
        source: &str,
        source_language: SourceLanguage,
        target_language: SourceLanguage,
    ) -> Result<Vec<String>> {
        let analysis = self.language_inspect(source, source_language)?;
        if !analysis.complete {
            bail!("incomplete semantics cannot be linearized as a complete meaning");
        }
        analysis
            .statements
            .iter()
            .map(|s| {
                physis_language::linearize(&s.formula, target_language).map_err(|e| anyhow!(e))
            })
            .collect()
    }

    pub fn language_record(&self, id: &str) -> Result<LanguageRecord> {
        for observation in self
            .snap
            .observations
            .iter()
            .rev()
            .filter(|o| o.source.0 == "language")
        {
            if observation.subject.strip_prefix("withdraw:") == Some(id) {
                bail!("language source is withdrawn: {id}");
            }
            if observation.subject == id {
                return LanguageRecord::decode(&observation.body).map_err(|e| anyhow!(e));
            }
        }
        bail!("language source not observed: {id}")
    }

    pub fn language_explain(&self, id: &str) -> Result<LanguageRecord> {
        // Inspect an exact source or navigate from a projected proposition/proof.
        if id.starts_with("language-source:") {
            return self.language_record(id);
        }
        let entity = self
            .snap
            .entities
            .get(id)
            .ok_or_else(|| anyhow!("language object not observed: {id}"))?;
        for seq in &entity.evidence {
            if let Some(observation) = self
                .snap
                .observations
                .iter()
                .find(|o| o.seq == *seq && o.source.0 == "language")
            {
                if let Ok(record) = self.language_record(&observation.subject) {
                    return Ok(record);
                }
            }
        }
        bail!("no active language evidence for: {id}")
    }

    pub fn language_ingest(
        &mut self,
        source: &str,
        language: SourceLanguage,
    ) -> Result<LanguageReceipt> {
        let analysis = self.language_inspect(source, language)?;
        let inference = if analysis.complete {
            Some(physis_language::infer(&analysis, MAX_PROOF_STEPS).map_err(|e| anyhow!(e))?)
        } else {
            None
        };
        let record = LanguageRecord {
            analysis,
            inference,
        };
        let body = record.encode().map_err(|e| anyhow!(e))?;
        let appended = physis_store::append_observation_if(
            &self.paths,
            Observation::new("language", &record.analysis.id)
                .with_body(body.clone())
                .by("language_ingest"),
            |existing| {
                if existing.iter().any(|o| {
                    o.source.0 == "language"
                        && o.subject.strip_prefix("withdraw:") == Some(record.analysis.id.as_str())
                }) {
                    bail!(
                        "language source was withdrawn; identical source cannot silently revive it"
                    );
                }
                Ok(!existing.iter().any(|o| {
                    o.source.0 == "language" && o.subject == record.analysis.id && o.body == body
                }))
            },
        )?;
        *self = Self::load(&self.tree)?;
        let observation_seq = self
            .snap
            .observations
            .iter()
            .rev()
            .find(|o| o.source.0 == "language" && o.subject == record.analysis.id && o.body == body)
            .ok_or_else(|| {
                anyhow!("language persistence verification failed: observation missing")
            })?
            .seq;
        Ok(LanguageReceipt {
            record,
            observations_added: usize::from(appended.is_some()),
            observation_seq,
            world_revision: self.snap.revision.clone(),
        })
    }

    pub fn language_withdraw(&mut self, id: &str) -> Result<()> {
        *self = Self::load(&self.tree)?;
        self.language_record(id)?;
        physis_store::append_observation_if(
            &self.paths,
            Observation::new("language", format!("withdraw:{id}"))
                .with_body("explicit source withdrawal; dependent projections no longer active")
                .by("language_withdraw"),
            |rows| {
                Ok(!rows.iter().any(|o| {
                    o.source.0 == "language" && o.subject.strip_prefix("withdraw:") == Some(id)
                }))
            },
        )?;
        *self = Self::load(&self.tree)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kernel verb has exactly one Italian phrase: a missing one refuses
    /// Italian for that verb, a duplicate would make the parse ambiguous.
    #[test]
    fn every_kernel_verb_has_one_italian_phrase() {
        let mut seen = std::collections::BTreeSet::new();
        for verb in physis_kernel::RelationType::ALL {
            let phrase = relations::italian_phrase(verb.as_str())
                .unwrap_or_else(|| panic!("no italian phrase for {}", verb.as_str()));
            assert!(
                seen.insert(phrase),
                "duplicate italian phrase {phrase:?} makes a verb ambiguous"
            );
        }
    }

    #[test]
    fn concurrent_language_ingestion_is_one_linearized_append() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let total = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let barrier = barrier.clone();
                let root = dir.path();
                handles.push(scope.spawn(move || {
                    let mut runtime = Runtime::load(root).unwrap();
                    barrier.wait();
                    runtime
                        .language_ingest(
                            "Human(socrates); forall x: Human(x) -> Mortal(x)",
                            SourceLanguage::Formal,
                        )
                        .unwrap()
                        .observations_added
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .sum::<usize>()
        });
        assert_eq!(total, 1);
        let runtime = Runtime::load(dir.path()).unwrap();
        assert_eq!(runtime.snap.observations.len(), 1);
        assert_eq!(runtime.snap.observations[0].seq, 0);
    }

    #[test]
    fn language_persistence_replays_dedupes_and_withdraws_without_false_grounding() {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = Runtime::load(dir.path()).unwrap();
        let mut stale = Runtime::load(dir.path()).unwrap();
        let source = "Human(socrates); forall x: Human(x) -> Mortal(x)";
        let before = rt.snap.observations.len();
        rt.language_infer(source, SourceLanguage::Formal, MAX_PROOF_STEPS)
            .unwrap();
        assert_eq!(rt.snap.observations.len(), before);
        assert!(!rt.paths.observations().exists());
        let first = rt.language_ingest(source, SourceLanguage::Formal).unwrap();
        assert_eq!(first.observations_added, 1);
        let proof = &first.record.inference.as_ref().unwrap().proofs[0];
        assert!(rt.snap.entities.contains_key(&proof.id));
        let duplicate = stale
            .language_ingest(source, SourceLanguage::Formal)
            .unwrap();
        assert_eq!(duplicate.observations_added, 0);
        assert_eq!(duplicate.observation_seq, first.observation_seq);
        let mut restarted = Runtime::load(dir.path()).unwrap();
        let explanation = restarted.language_explain(&proof.id).unwrap();
        assert!(!explanation.inference.unwrap().grounded);
        assert_eq!(
            restarted
                .language_record(&first.record.analysis.id)
                .unwrap(),
            first.record
        );
        restarted
            .language_withdraw(&first.record.analysis.id)
            .unwrap();
        assert!(!restarted.snap.entities.contains_key(&proof.id));
        assert!(restarted.language_explain(&proof.id).is_err());
        assert!(restarted
            .language_ingest(source, SourceLanguage::Formal)
            .is_err());
        assert_eq!(restarted.snap.observations.len(), before + 2);
    }
}
