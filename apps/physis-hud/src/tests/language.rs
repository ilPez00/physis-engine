use super::hermetic::{cleanup, test_hud};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn language_loop_is_keyboard_reachable_read_only_and_cached() {
    let mut hud = test_hud();
    let before = hud.rt.snap.observations.len();
    hud.open_input(":language it Socrate è un uomo. Tutti gli uomini sono mortali.");
    crate::event::handle_key(&mut hud, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(hud.tab, 10);
    let (revision, report) = hud.language_report.as_ref().unwrap();
    assert_eq!(*revision, before);
    assert!(report.contains("Mortal(socrates)"));
    assert!(report.contains("grounded=false"));
    assert!(report.contains("premise"));
    assert!(report.contains("substitution"));
    assert_eq!(hud.rt.snap.observations.len(), before);
    assert_eq!(crate::modules::module_to_tab("physis-language"), Some(10));
    cleanup(&hud);
}

#[test]
fn partial_language_inspection_exposes_gaps_without_inference() {
    let hud = test_hud();
    let report = hud
        .language_report_for("en Socrates is human. Some humans are mortal.")
        .unwrap();
    assert!(report.contains("COMPLETE false"));
    assert!(report.contains("GAP"));
    assert!(!report.contains("DERIVED"));
    assert!(hud.language_report_for("en").is_err());
    cleanup(&hud);
}
