//! Project validated language evidence into the existing world; no second graph.
use super::{edge, entity, Snapshot};
use physis_kernel::{EntityId, Observation, RelationType};
use physis_language::{linearize, Formula, LanguageRecord, SourceLanguage};

fn add(snap: &mut Snapshot, id: &str, label: &str, seq: u64) -> EntityId {
    let (kind, key) = id.split_once(':').expect("validated language identity");
    entity(kind, key, label, seq, &mut snap.entities);
    EntityId(id.into())
}

pub(super) fn project(observation: &Observation, snap: &mut Snapshot) {
    let Ok(record) = LanguageRecord::decode(&observation.body) else {
        return;
    };
    if observation.subject != record.analysis.id {
        return;
    }
    let seq = observation.seq;
    let source = add(
        snap,
        &record.analysis.id,
        &format!(
            "{} · {} · complete={} · asserted, not grounded",
            record.analysis.source_language.label(),
            record.analysis.parser,
            record.analysis.complete
        ),
        seq,
    );
    for statement in &record.analysis.statements {
        let label = format!(
            "asserted: {}",
            linearize(&statement.formula, SourceLanguage::Formal)
                .expect("validated supported formula")
        );
        let proposition = add(snap, &statement.id, &label, seq);
        edge(
            &mut snap.edges,
            source.clone(),
            RelationType::Contains,
            proposition,
            seq,
        );
    }
    if let Some(inference) = record.inference {
        for proof in inference.proofs {
            let formula = Formula::Atom {
                atom: proof.conclusion,
            };
            let conclusion = add(
                snap,
                &formula.id(),
                &format!(
                    "derived under asserted premises: {}",
                    linearize(&formula, SourceLanguage::Formal).expect("validated ground fact")
                ),
                seq,
            );
            let proof_id = add(
                snap,
                &proof.id,
                "checked Horn derivation · not physical grounding",
                seq,
            );
            edge(
                &mut snap.edges,
                source.clone(),
                RelationType::Contains,
                proof_id.clone(),
                seq,
            );
            edge(
                &mut snap.edges,
                proof_id.clone(),
                RelationType::Produces,
                conclusion,
                seq,
            );
            edge(
                &mut snap.edges,
                proof_id.clone(),
                RelationType::DerivedFrom,
                EntityId(proof.premise),
                seq,
            );
            edge(
                &mut snap.edges,
                proof_id,
                RelationType::DerivedFrom,
                EntityId(proof.rule),
                seq,
            );
        }
        for atom in inference.contradictions {
            let positive = Formula::Atom { atom: atom.clone() }.id();
            let negative = Formula::Atom {
                atom: atom.opposite(),
            }
            .id();
            edge(
                &mut snap.edges,
                EntityId(positive),
                RelationType::Contradicts,
                EntityId(negative),
                seq,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_language::{infer, inspect, MAX_PROOF_STEPS};

    #[test]
    fn language_provenance_is_checked_shared_and_withdrawable() {
        let analysis = inspect(
            "Human(socrates); forall x: Human(x) -> Mortal(x)",
            SourceLanguage::Formal,
        )
        .unwrap();
        let inference = infer(&analysis, MAX_PROOF_STEPS).unwrap();
        let proof_id = inference.proofs[0].id.clone();
        let source_id = analysis.id.clone();
        let record = LanguageRecord {
            analysis,
            inference: Some(inference),
        };
        let mut observation =
            Observation::new("language", &source_id).with_body(record.encode().unwrap());
        observation.seq = 4;
        let snapshot = super::super::build_snapshot(&[observation.clone()], None, None);
        assert!(snapshot.entities.contains_key(&proof_id));
        assert_eq!(
            snapshot
                .edges
                .iter()
                .filter(|e| e.source.0 == proof_id && e.predicate == RelationType::DerivedFrom)
                .count(),
            2
        );
        assert!(snapshot.edges.iter().all(|e| e.provenance == vec![4]));
        let withdrawal = Observation::new("language", format!("withdraw:{source_id}"));
        let empty = super::super::build_snapshot(&[observation.clone(), withdrawal], None, None);
        assert!(!empty.entities.contains_key(&proof_id));
        assert!(empty.entities.is_empty());
        let mut forged = record;
        forged.inference.as_mut().unwrap().grounded = true;
        observation.body = serde_json::to_string(&forged).unwrap();
        assert!(super::super::build_snapshot(&[observation], None, None)
            .entities
            .is_empty());
    }
}
