//! Setup report: inventory-only workspace readiness.

use crate::app::setup_report;

#[test]
fn setup_report_is_inventory_not_operational_readiness() {
    let root = tempfile::tempdir().unwrap();
    let report = setup_report(root.path());
    assert!(!report.contains("no blockers detected"));
    assert!(report.contains("runtime readiness not checked"));
    let file = root.path().join("not-a-workspace");
    std::fs::write(&file, "fixture").unwrap();
    assert!(!setup_report(&file).contains("WORKSPACE  OK"));
}
