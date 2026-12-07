//! One ontology world inspector and shared natural-language HUD command parser.
use std::process::Command;

#[test]
fn natural_language_reaches_hud_routes() {
    use physis_hud::textbox::{parse, Command as C};
    assert_eq!(
        parse("Check whether A is a B"),
        C::Verb {
            verb: "verify".into(),
            target: Some("A is a B".into()),
        }
    );
    assert_eq!(
        parse("Organize folder Inbox"),
        C::Verb {
            verb: "sort".into(),
            target: Some("Inbox".into()),
        }
    );
    assert_eq!(
        parse("Tell me about service"),
        C::Verb {
            verb: "ask".into(),
            target: Some("service".into()),
        }
    );
}
#[test]
fn one_ontology_inspector_has_epistemic_categories() {
    let d = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_physis-hud"))
        .args(["--snapshot", "--view=ontology", "--path"])
        .arg(d.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("ARISTOTELIAN CATEGORIES"), "{text}");
    assert!(
        text.contains("Assertions are not certified truth"),
        "{text}"
    );
}
