//! The T4 gate: a typed ViewSpec rendered over the recorded Veneto retraction,
//! plus one test per refusal the validator must produce.
//!
//! The walkthrough case is the one the campaign's V1b/V1c receipt recorded: a
//! claim resting on one observation, retracted, reported **LOST with the premise
//! seq that held it**. The spec must reproduce that line exactly — a spec that
//! renders the claim LOST *without* its premise is the failure this gate exists
//! to catch, because an unfalsifiable retraction is indistinguishable from an
//! invented one.
//!
//! The three refusal tests are the discriminating ones: a happy-path-only test
//! would also pass if `components` were a plain `Vec<String>` with no registry.

use physis_kernel::{EntityId, Observation, Relation, RelationType, TemporalValidity};
use physis_projection::{
    compile_named, compile_named_with_layout, ClaimRow, ComponentKind, ComponentRegistry, Refusal,
    UseRole, ViewSpec,
};
use physis_query::tms::retraction_analysis;
use physis_query::{Entity, Snapshot};

/// One observation, built through the crate's own serde shape so this test does
/// not need `chrono` as a dev-dependency of the projection crate.
fn obs(seq: u64, subject: &str, body: &str) -> Observation {
    serde_json::from_value(serde_json::json!({
        "seq": seq,
        "at": "2026-11-19T23:11:00Z",
        "source": "test",
        "subject": subject,
        "body": body,
    }))
    .expect("the kernel's Observation deserializes from its own wire shape")
}

/// A world shaped like the Veneto trade fixture, reduced to what the lens reads:
/// one external observation (seq 47) and one derived claim edge that cites it —
/// the `claim:C9 -[DERIVED_FROM]-> ext:eurostat:...` row the receipt recorded.
fn veneto_shaped_world() -> Snapshot {
    let claim = EntityId::new("claim", "C9");
    let trade = EntityId::new("ext", "eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS");
    let mut snap = Snapshot::default();
    for entity in [
        Entity {
            id: claim.clone(),
            kind: "claim".into(),
            label: "Italy exports HS 8481 to the US, 2022".into(),
            evidence: vec![47],
        },
        Entity {
            id: trade.clone(),
            kind: "ext".into(),
            label: "eurostat comext IT/US/8481/2022".into(),
            evidence: vec![47],
        },
    ] {
        snap.entities.insert(entity.id.0.clone(), entity);
    }
    snap.observations = vec![
        obs(
            47,
            "ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS",
            "859322210",
        ),
        obs(48, "claim:C9", "linked to the comext row"),
    ];
    snap.edges = vec![Relation {
        source: claim,
        predicate: RelationType::DerivedFrom,
        target: trade,
        confidence: 0.5,
        provenance: vec![47],
        derivation: Some("casefile link".into()),
        temporal: TemporalValidity::permanent(),
    }];
    snap
}

/// The claim row the walkthrough must render. Asserted as a whole struct so a
/// dropped premise field fails the test instead of printing an empty bracket.
const EXPECTED_LINE: &str = "LOST claim:C9 -[DERIVED_FROM]-> ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS justified by [47]";

#[test]
fn the_spec_renders_the_recorded_retraction_with_its_premise() {
    let snap = veneto_shaped_world();
    let analysis = retraction_analysis(&snap, 47, 47, None);

    // The engine half of the receipt, re-measured here rather than assumed.
    assert_eq!(
        analysis.affected, 1,
        "exactly one derived claim rests on seq 47"
    );
    assert_eq!(analysis.lost.len(), 1);
    assert_eq!(analysis.lost[0].justification, vec![47]);

    let spec = compile_named(
        &snap,
        &analysis,
        "claim:C9",
        UseRole::Evidence,
        &["retraction_inspector"],
        &["inspect", "verify"],
    )
    .expect("the declared inspector over an evidence lens must validate");

    let lines = spec.render();
    assert!(
        lines.iter().any(|l| l == EXPECTED_LINE),
        "the walkthrough must reproduce the recorded line verbatim; got:\n{}",
        lines.join("\n")
    );
    assert_eq!(spec.claims.len(), 1);
    assert_eq!(
        spec.claims[0],
        ClaimRow {
            fate: "lost".into(),
            source: "claim:C9".into(),
            predicate: "DERIVED_FROM".into(),
            target: "ext:eurostat:comext:IT:US:HS8481:VALUE_IN_EUROS".into(),
            justification: vec![47],
        }
    );
    // The lens counts travel with the spec so a renderer cannot present a
    // filtered view as a complete one.
    assert_eq!(spec.shown + spec.excluded, spec.incident);
    assert!(
        spec.incident > 0,
        "the focus has at least one incident edge"
    );
}

#[test]
fn an_unknown_component_refuses_the_whole_spec() {
    let snap = veneto_shaped_world();
    let analysis = retraction_analysis(&snap, 47, 47, None);
    let err = compile_named(
        &snap,
        &analysis,
        "claim:C9",
        UseRole::Evidence,
        // One valid component and one name no registry row backs: the spec must
        // be refused as a whole, never partially rendered.
        &["retraction_inspector", "holographic_globe"],
        &["inspect"],
    )
    .expect_err("an undeclared component must refuse the spec");
    assert_eq!(
        err,
        vec![Refusal::UnknownComponent {
            component: "holographic_globe".into()
        }]
    );
}

#[test]
fn an_action_no_component_offers_is_refused() {
    // `observation_timeline` declares Inspect only. `verify` is a REAL action
    // (it parses) that no component in this spec offers — the discriminating
    // case, because an unparseable name would be refused by the parse arm and
    // the permission check would go untested.
    let spec = ViewSpec {
        focus: "claim:C9".into(),
        role: "evidence".into(),
        layout: "investigation".into(),
        components: vec!["observation_timeline".into()],
        actions: vec!["verify".into()],
        shown: 0,
        excluded: 0,
        incident: 0,
        ambiguous_focus: false,
        claims: Vec::new(),
    };
    let err = spec
        .validate()
        .expect_err("a declared action no component offers must be refused");
    assert!(
        matches!(err.as_slice(), [Refusal::UnpermittedAction { action }] if action == "verify")
    );

    // An unparseable action is refused too, so `execute` cannot slip through by
    // not being a known verb.
    let unknown = ViewSpec {
        actions: vec!["execute".into()],
        ..spec.clone()
    };
    let err = unknown
        .validate()
        .expect_err("an unparseable action is unpermitted by name");
    assert!(
        matches!(err.as_slice(), [Refusal::UnpermittedAction { action }] if action == "execute")
    );

    // Positive control: the same component with its declared action passes, so
    // the refusals above are the action set, not the component.
    let ok = ViewSpec {
        actions: vec!["inspect".into()],
        ..spec
    };
    ok.validate().expect("inspect is declared by the timeline");
}

#[test]
fn a_component_asked_for_a_role_it_cannot_read_is_refused() {
    // `retraction_inspector` reads evidence only: a behaviour lens would grade a
    // claim by the wrong use, so it is a refusal, never a reinterpretation.
    let err = compile_named(
        &veneto_shaped_world(),
        &retraction_analysis(&veneto_shaped_world(), 47, 47, None),
        "claim:C9",
        UseRole::Behaviour,
        &["retraction_inspector"],
        &["inspect"],
    )
    .expect_err("the inspector must refuse a behaviour lens");
    assert_eq!(
        err,
        vec![Refusal::RoleNotDeclared {
            component: "retraction_inspector".into(),
            role: "behaviour".into()
        }]
    );
}

#[test]
fn the_registry_declares_every_component_and_covers_all_five_roles() {
    // A component with no roles would be undrawable; a role no component reads
    // would be a lens the interface cannot show. Both are registry bugs.
    for kind in ComponentKind::ALL {
        assert!(
            ComponentRegistry::declares(kind),
            "{} must be declared",
            kind.label()
        );
        assert!(
            !ComponentRegistry::roles(kind).is_empty(),
            "{} declares no role",
            kind.label()
        );
        assert!(
            !ComponentRegistry::actions(kind).is_empty(),
            "{} declares no action",
            kind.label()
        );
    }
    for role in UseRole::ALL {
        assert!(
            ComponentKind::ALL
                .iter()
                .any(|k| ComponentRegistry::roles(*k).contains(&role)),
            "no component can read role {}",
            role.label()
        );
    }
}

/// W4 round-trip at the engine seam: an edited layout is carried by the
/// compiled spec, and recompiling the stored fields against the world keeps it
/// while the counts and claims are read fresh.
#[test]
fn edited_layout_survives_recompile_from_the_world() {
    let snap = veneto_shaped_world();
    let analysis = retraction_analysis(&snap, 47, 47, None);
    let spec = compile_named_with_layout(
        &snap,
        &analysis,
        "claim:C9",
        UseRole::Evidence,
        &["retraction_inspector"],
        &["inspect"],
        "workbench",
    )
    .expect("edited layout must validate");
    assert_eq!(spec.layout, "workbench");

    let components: Vec<&str> = spec.components.iter().map(String::as_str).collect();
    let actions: Vec<&str> = spec.actions.iter().map(String::as_str).collect();
    let again = compile_named_with_layout(
        &snap,
        &analysis,
        &spec.focus,
        UseRole::Evidence,
        &components,
        &actions,
        &spec.layout,
    )
    .expect("stored fields recompile");
    assert_eq!(again.layout, "workbench");
    assert_eq!(again.claims.len(), spec.claims.len());
    assert!(again
        .render()
        .iter()
        .any(|l| l.contains("layout=workbench")));
}
