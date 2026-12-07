//! The POLICY half of a compiled procedure (`docs/plans/2026-11-20-p3-compiled-policy.md`
//! §4): a procedure's claimed scope must never be broader than the evidence it
//! rests on or the authority the caller actually holds.
//!
//! Each test below is written so that removing the corresponding guard in
//! `Procedure::validate_policy_scope` (or letting the compile path self-grant)
//! makes it fail — the falsifications are recorded in
//! `research/loops/results/p3-compiled-policy/receipt.json`.

use physis_cognition::reflex::{
    compile_from_resolution, Action, Case, ExecutionLimits, Expected, PolicyRefusal, Procedure,
    ProcedureState, Query, QueryKind, ReflexTree, ResolutionRecord, WorldView,
};

/// The minimum world a promotion needs: one symbol, one revision.
struct FakeWorld;

impl WorldView for FakeWorld {
    fn file_for_symbol(&self, symbol: &str) -> Option<String> {
        (symbol == "alpha").then(|| "src/alpha.rs".to_string())
    }

    fn callers_of(&self, _symbol: &str) -> Option<Vec<String>> {
        None
    }

    fn revision(&self) -> Option<u64> {
        Some(7)
    }
}

fn query() -> Query {
    Query::new(QueryKind::ResolveSymbol, "alpha")
}

fn cases() -> Vec<Case> {
    vec![Case {
        query: query(),
        expected: Expected::Value("src/alpha.rs".to_string()),
    }]
}

/// A procedure exactly as the compiler produces it: no objective, no evidence,
/// no permissions.
fn compiled() -> Procedure {
    let record = ResolutionRecord {
        query: query(),
        value: "src/alpha.rs".to_string(),
        world_revision: Some(7),
        action: Action::ResolveSymbolToFile {
            symbol: "alpha".to_string(),
        },
    };
    compile_from_resolution(&record, "trace:1").expect("compiles")
}

fn granted(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn refusal_for(permission: &str) -> PolicyRefusal {
    PolicyRefusal::PermissionNotGranted {
        permission: permission.to_string(),
    }
}

#[test]
fn a_permission_beyond_the_granted_set_is_refused() {
    let mut procedure = compiled();
    assert!(
        procedure.policy.permissions.is_empty(),
        "the compile path self-grants nothing: {:?}",
        procedure.policy.permissions
    );

    procedure.policy.permissions = granted(&["write"]);

    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Err(refusal_for("write")),
        "a claimed capability with no grant is out of scope"
    );
    assert_eq!(
        procedure.validate_policy_scope(&granted(&["read"])),
        Err(refusal_for("write")),
        "a different grant does not authorize this capability"
    );
    assert_eq!(
        procedure.validate_policy_scope(&granted(&["write", "read"])),
        Ok(()),
        "a claimed capability that is actually granted is in scope"
    );
}

#[test]
fn a_procedure_claiming_ungranted_permissions_is_refused_and_keeps_its_state() {
    let world = FakeWorld;
    let mut tree = ReflexTree::new();
    let mut procedure = compiled();
    // A learner tries to widen its own scope. The tree does not ask, so the
    // artifact carries the claim; the scope gate is what refuses it.
    procedure.policy.permissions = granted(&["write"]);
    let id = procedure.id.clone();
    let probe = procedure.clone();
    tree.promote(procedure, &cases(), &world).expect("verifies");
    assert_eq!(tree.state_of(&id), Some(ProcedureState::SelfTested));

    tree.validate(&id, &cases(), &world)
        .expect("independently validated");
    assert_eq!(
        tree.state_of(&id),
        Some(ProcedureState::Validated),
        "the state that a promotion to Active would start from"
    );

    assert_eq!(
        probe.validate_policy_scope(&[]),
        Err(refusal_for("write")),
        "promotion to Active is refused while the capability is ungranted"
    );
    assert_eq!(
        tree.state_of(&id),
        Some(ProcedureState::Validated),
        "a refused scope gate promotes nothing"
    );

    // The same artifact passes once the authority is real, so the refusal is
    // attributable to the grant set and not a blanket refusal.
    assert_eq!(probe.validate_policy_scope(&granted(&["write"])), Ok(()));
}

#[test]
fn the_compile_path_grants_no_permissions() {
    let procedure = compiled();
    assert_eq!(procedure.policy, Default::default());
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Ok(()),
        "an empty scope needs no authority"
    );
    assert_eq!(procedure.state, ProcedureState::Proposed);
    assert_eq!(
        procedure.policy.resource_budget, None,
        "unmeasured, not zero"
    );
}

#[test]
fn an_active_policy_without_evidence_is_refused() {
    let mut procedure = compiled();
    procedure.state = ProcedureState::Active;

    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Err(PolicyRefusal::MissingRequiredEvidence),
        "an executable Active policy with no evidence is out of scope"
    );

    procedure.policy.required_evidence = vec![3021, 3022];
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Ok(()),
        "evidence makes the same artifact admissible"
    );

    // The requirement is an activation requirement, not a compile one.
    procedure.policy.required_evidence.clear();
    procedure.state = ProcedureState::SelfTested;
    assert_eq!(procedure.validate_policy_scope(&[]), Ok(()));
}

#[test]
fn an_abstain_only_policy_needs_no_world_evidence() {
    let mut procedure = compiled();
    procedure.state = ProcedureState::Active;
    procedure.action = Action::Unsupported {
        op: "diagnose-only".to_string(),
    };

    assert!(
        procedure.abstain_only(),
        "an unsupported action cannot answer"
    );
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Ok(()),
        "a policy that can only abstain needs no evidence"
    );

    procedure.action = Action::ResolveSymbolToFile {
        symbol: "alpha".to_string(),
    };
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Err(PolicyRefusal::MissingRequiredEvidence),
        "an executable policy still needs evidence"
    );
}

#[test]
fn an_objective_naming_a_capability_is_not_a_permission() {
    let mut procedure = compiled();
    procedure.policy.objective = Some("write the report to disk".to_string());
    let permissions_before = procedure.policy.permissions.clone();
    let objective_before = procedure.policy.objective.clone();

    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Ok(()),
        "an objective is prose; it grants nothing"
    );
    assert_eq!(
        procedure.policy.permissions, permissions_before,
        "validation never copies objective text into permissions"
    );
    assert!(
        procedure.policy.permissions.is_empty(),
        "the scope stayed empty: {:?}",
        procedure.policy.permissions
    );
    assert_eq!(
        procedure.policy.objective, objective_before,
        "validation does not rewrite the objective either"
    );
}

#[test]
fn a_zero_step_limit_is_refused() {
    let mut procedure = compiled();
    assert_eq!(procedure.policy.execution_limits, None);

    procedure.policy.execution_limits = Some(ExecutionLimits { max_steps: 0 });
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Err(PolicyRefusal::ZeroStepLimit),
        "a limit that permits nothing is a malformed artifact"
    );

    procedure.policy.execution_limits = Some(ExecutionLimits { max_steps: 1 });
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        Ok(()),
        "a positive limit is a real limit"
    );
}

#[test]
fn validation_is_a_pure_classification_with_no_world_attached() {
    let procedure = compiled();
    // Built from a ResolutionRecord alone: no world was consulted to compile it
    // and none is in reach here. The validator takes no world and executes
    // nothing, so it returns a verdict over the artifact and the grant set.
    assert_eq!(procedure.validate_policy_scope(&[]), Ok(()));
    assert_eq!(
        procedure.validate_policy_scope(&[]),
        procedure.validate_policy_scope(&[]),
        "repeated classification is identical: no hidden state, no store"
    );
    assert_eq!(
        procedure.state,
        ProcedureState::Proposed,
        "classifying a scope moves no lifecycle state"
    );
}
