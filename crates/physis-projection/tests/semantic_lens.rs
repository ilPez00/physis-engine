//! Vertical slice: one Rust function read through the lens, then verified.
//!
//! This is the end-to-end shape the surfaces expose, built from the same two
//! functions they call. Three claims are asserted, and each is one the feature
//! could otherwise lie about:
//!
//! 1. A lens classifies every incident edge — `shown + excluded == incident`.
//! 2. The role decides the partition, and the excluded rows keep their reasons.
//! 3. `PROVED` appears only when the formal analyzer produced it; a
//!    declaration-only method and a merged id are `UNMODELED` with the reason.

use physis_kernel::{EntityId, ProofStatus, Relation, RelationType, TemporalValidity};
use physis_projection::{verify_symbol, ConceptLens, ExcludeReason, UseRole};
use physis_query::{Entity, Snapshot};

const SOURCE: &str = r#"
trait Masked {
    fn decl(a: u32, b: u32) -> u32;
}

fn tag(secret: u32, public: u32) -> u32 {
    public & 0xff
}
"#;

/// One directory per test: the fixture writes a file the verification leg
/// reads back, and tests run in parallel, so a shared directory would let one
/// test read another's half-written source.
fn fixture(name: &str) -> (Snapshot, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("physis-lens-slice-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), SOURCE).unwrap();

    let mut snap = Snapshot {
        root: Some(dir.clone()),
        ..Snapshot::default()
    };
    let tag = EntityId::new("symbol", "src/lib.rs::tag");
    let decl = EntityId::new("symbol", "src/lib.rs::decl");
    let commit = EntityId::new("commit", "abc1234");
    for e in [
        Entity {
            id: tag.clone(),
            kind: "symbol".into(),
            label: "tag".into(),
            evidence: vec![1],
        },
        Entity {
            id: decl.clone(),
            kind: "symbol".into(),
            label: "decl".into(),
            evidence: vec![2],
        },
        Entity {
            id: commit.clone(),
            kind: "commit".into(),
            label: "abc1234".into(),
            evidence: vec![4],
        },
    ] {
        snap.entities.insert(e.id.0.clone(), e);
    }
    for (source, predicate, target, provenance) in [
        (tag.clone(), RelationType::Calls, decl.clone(), vec![3]),
        (tag.clone(), RelationType::ChangedIn, commit, vec![4]),
        (tag.clone(), RelationType::Produces, decl, vec![]),
    ] {
        snap.edges.push(Relation {
            source,
            predicate,
            target,
            confidence: 1.0,
            provenance,
            derivation: None,
            temporal: TemporalValidity::permanent(),
        });
    }
    (snap, dir)
}

#[test]
fn the_rust_slice_partitions_its_edges_and_never_hides_one() {
    let (snap, _dir) = fixture("partition");
    let tag = snap.entities["symbol:src/lib.rs::tag"].clone();

    for role in UseRole::ALL {
        let lens = ConceptLens::focus(&snap, &tag, role, 0);
        assert_eq!(
            lens.counts.shown + lens.counts.excluded,
            lens.counts.incident,
            "{} dropped an edge",
            role.label()
        );
        assert_eq!(lens.counts.incident, 3);
    }

    // The use the HUD picks for a symbol: what it does when it runs.
    let behaviour = ConceptLens::focus(&snap, &tag, UseRole::Behaviour, 0);
    assert!(behaviour
        .shown
        .iter()
        .any(|r| r.predicate == RelationType::Calls));
    assert_eq!(
        behaviour.excluded_by(ExcludeReason::Irrelevant),
        1,
        "the ChangedIn edge is not behavioural"
    );
    assert_eq!(
        behaviour.excluded_by(ExcludeReason::Unsupported),
        1,
        "an edge with no observation is excluded, never shown"
    );

    // Same world, another use: the history edge moves in, the call moves out.
    let history = ConceptLens::focus(&snap, &tag, UseRole::History, 0);
    assert!(history
        .shown
        .iter()
        .any(|r| r.predicate == RelationType::ChangedIn));
    assert!(!history
        .shown
        .iter()
        .any(|r| r.predicate == RelationType::Calls));
    assert_eq!(history.counts.incident, behaviour.counts.incident);
}

#[test]
fn a_modelled_function_reaches_proved_and_the_receipt_validates() {
    let (snap, _dir) = fixture("proved");
    let v = verify_symbol(&snap, "symbol:src/lib.rs::tag", None);
    assert!(
        v.has_formal_proof(),
        "the analyzer must prove `public & 0xff` independent of the secret: {:?}",
        v.render()
    );
    assert_eq!(v.status, ProofStatus::Proved);
    assert!(v.verification.validate(), "the receipt hash must check out");
    assert_eq!(v.verification.proof_status, ProofStatus::Proved);
    // The proof is about exactly one property, and the legs say which.
    let formal = v.legs.iter().find(|l| l.property == "formal").unwrap();
    assert!(
        formal.detail.contains("noninterference"),
        "{}",
        formal.detail
    );
    assert!(formal.detail.contains("analysis"), "{}", formal.detail);
}

#[test]
fn a_declaration_is_unmodeled_and_never_proved() {
    let (snap, _dir) = fixture("declaration");
    let v = verify_symbol(&snap, "symbol:src/lib.rs::decl", None);
    assert_ne!(v.status, ProofStatus::Proved);
    assert!(!v.has_formal_proof());
    let sig = v.legs.iter().find(|l| l.property == "signature").unwrap();
    assert_eq!(sig.status, ProofStatus::Unmodeled);
    assert!(!sig.detail.is_empty(), "unmodelled always carries a reason");
}

#[test]
fn a_merged_id_is_ambiguous_and_shows_nothing() {
    let (mut snap, _dir) = fixture("merged");
    snap.ambiguous_symbols
        .insert("symbol:src/lib.rs::tag".into());
    let tag = snap.entities["symbol:src/lib.rs::tag"].clone();
    let lens = ConceptLens::focus(&snap, &tag, UseRole::Behaviour, 0);
    assert!(lens.ambiguous_center);
    assert_eq!(lens.counts.shown, 0);
    assert_eq!(
        lens.excluded_by(ExcludeReason::Ambiguous),
        lens.counts.incident
    );
}

/// Loop closure: a lens re-taken after the world grows differs by exactly the
/// new edge. The lens caches nothing, so this is the property that keeps it
/// from disagreeing with the world it reads.
#[test]
fn a_lens_retaken_after_a_write_differs_by_exactly_that_write() {
    let (mut snap, _dir) = fixture("closure");
    let tag = snap.entities["symbol:src/lib.rs::tag"].clone();
    let before = ConceptLens::focus(&snap, &tag, UseRole::Behaviour, 0);

    let extra = Entity {
        id: EntityId::new("symbol", "src/lib.rs::other"),
        kind: "symbol".into(),
        label: "other".into(),
        evidence: vec![9],
    };
    snap.entities.insert(extra.id.0.clone(), extra.clone());
    snap.edges.push(Relation {
        source: tag.id.clone(),
        predicate: RelationType::MayCall,
        target: extra.id.clone(),
        confidence: 1.0,
        provenance: vec![9],
        derivation: None,
        temporal: TemporalValidity::permanent(),
    });

    let after = ConceptLens::focus(&snap, &tag, UseRole::Behaviour, 0);
    assert_eq!(after.counts.incident, before.counts.incident + 1);
    assert_eq!(after.counts.shown, before.counts.shown + 1);
    assert_eq!(after.counts.excluded, before.counts.excluded);
    let row = after
        .shown
        .iter()
        .find(|r| r.other.id == extra.id)
        .expect("the new edge is the row the delta is about");
    assert_eq!(row.evidence, vec![9], "same provenance seq as the write");
}
