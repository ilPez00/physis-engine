use physis_kernel::attention::AttentionScanner;

#[test]
fn zero_time_and_zero_observation_budgets_do_not_discover() {
    let evidence = vec!["obs:1".to_string()];
    let mut scanner = AttentionScanner::new();
    scanner.budget.max_duration_ms = 0;
    assert!(scanner
        .discover(&evidence, &evidence, &[], &[], &[])
        .is_empty());
    scanner.budget.max_duration_ms = 100;
    scanner.budget.max_observations = 0;
    assert!(scanner.discover(&[], &evidence, &[], &[], &[]).is_empty());
}

#[test]
fn missing_evidence_and_repeated_scans_do_not_invent_or_duplicate_proposals() {
    let evidence = vec!["obs:1".to_string()];
    let mut scanner = AttentionScanner::new();
    assert!(scanner.discover(&[], &evidence, &[], &[], &[]).is_empty());
    assert_eq!(
        scanner.discover(&evidence, &evidence, &[], &[], &[]).len(),
        1
    );
    assert!(scanner
        .discover(&evidence, &evidence, &[], &[], &[])
        .is_empty());
    assert_eq!(scanner.proposals.len(), 1);
}
