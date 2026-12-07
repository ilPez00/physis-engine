//! `ontology-check --pack` is the human gate before an adapter ingests a
//! contract, so both directions get a test: a valid pack prints the pinned
//! hash, an unknown format exits non-zero and says why.

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .output()
        .expect("run physis")
}

#[test]
fn ontology_check_pack_pins_or_refuses_by_name() {
    let dir = std::env::temp_dir().join(format!("physis-check-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");

    let pack = dir.join("pack.json");
    std::fs::write(
        &pack,
        r#"{"format":"physis-pack@1","id":"check-test","version":"1",
            "entities":[{"id":"x:thing","name":"Thing","props":["name"]}],
            "relations":[]}"#,
    )
    .expect("pack");

    let ok = run(&[
        "ontology-check",
        dir.to_str().unwrap(),
        "--pack",
        pack.to_str().unwrap(),
    ]);
    let out = String::from_utf8_lossy(&ok.stdout);
    assert!(ok.status.success(), "valid pack must pass: {out}");
    assert!(out.contains("pack check-test@1 sha256 "), "{out}");

    let bad = dir.join("bad.json");
    std::fs::write(&bad, r#"{"format":"x@9","id":"bad"}"#).expect("bad pack");
    let refused = run(&[
        "ontology-check",
        dir.to_str().unwrap(),
        "--pack",
        bad.to_str().unwrap(),
    ]);
    assert!(
        !refused.status.success(),
        "unknown format must exit non-zero"
    );
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(err.contains("unsupported format"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}
