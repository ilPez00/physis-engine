//! P12: worktree task workflow creates + verifies tasks.

use physis_kernel::Observation;
use physis_query::build_snapshot;

#[test]
fn task_new_creates_worktree_dir() {
    let root = std::env::temp_dir().join(format!("physis-next-task-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    // Initialize a git repo so worktree add works.
    std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init"])
        .output()
        .unwrap();
    std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["config", "user.email", "t@t.t"])
        .output()
        .unwrap();
    std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["config", "user.name", "t"])
        .output()
        .unwrap();
    // Need at least one commit for worktree add.
    std::fs::write(root.join("README.md"), "# t").unwrap();
    std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["add", "-A"])
        .output()
        .unwrap();
    std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["commit", "-m", "init"])
        .output()
        .unwrap();

    let obs = vec![Observation::new("fs", "file:src/lib.rs").by("t")];
    let snap = build_snapshot(&obs, None, None);
    let engine = physis_query::QueryEngine::new(&snap);
    let task = physis_task::new_task(&root, "fix the bug", &engine, 800);
    assert!(task.is_ok(), "new_task failed: {:?}", task.err());
    let task = task.unwrap();
    assert!(task.path.starts_with(&root));
    assert!(task.path.exists());

    // This used to assert `report.passed` for a task whose target was inferred
    // from the prose "fix the bug" and which therefore had no expected tests at
    // all. That passed because an empty list trivially contained no missing test
    // — the reassuring empty green NAT-02 asks to remove. The invariant now
    // asserts both directions: nothing declared cannot pass, and a declared
    // check that exists can.
    let report = physis_task::verify_task(&root, &task, &snap).unwrap();
    assert!(
        !report.passed,
        "a task that declared no checks must not verify as passed: {report:?}"
    );
    assert!(
        report.undeclared_checks,
        "and the report must name the reason: {report:?}"
    );

    // Same goal, now with a declared check that exists in the snapshot.
    let mut declared = physis_task::new_task(&root, "fix the bug", &engine, 800).unwrap();
    declared.declared_checks = vec!["test:task_workflow".into()];
    declared.expected_tests = vec!["test:task_workflow".into()];
    declared.checks_declared = true;
    let ok = {
        let mut snap2 = build_snapshot(
            &[Observation::new("test", "file:tests/invariants/task_workflow.rs").by("t")],
            None,
            None,
        );
        // The verifier only counts entities whose kind is `test`, so register it
        // as one rather than as a plain observation subject.
        snap2.entities.insert(
            "test:task_workflow".to_string(),
            physis_query::Entity {
                id: physis_kernel::EntityId("test:task_workflow".to_string()),
                kind: "test".into(),
                label: "test:task_workflow".into(),
                evidence: vec![],
            },
        );
        physis_task::verify_task(&root, &declared, &snap2).unwrap()
    };
    assert!(
        ok.passed,
        "a declared check that exists must verify: {ok:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
