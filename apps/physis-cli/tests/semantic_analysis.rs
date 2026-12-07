use std::process::Command;

fn analyze(source: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lib.rs");
    std::fs::write(&file, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args([
            "analyze",
            "--file",
            file.to_str().unwrap(),
            "--target",
            "publish",
            "--property",
            "noninterference",
            "--secret",
            "secret",
            "--public",
            "public",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "analyze exits successfully: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn cli_reports_a_witness_and_abstains_outside_the_supported_fragment() {
    let violated = analyze(
        "pub fn publish(secret: u32, public: u32) -> u32 {\n            public.wrapping_add(7) ^ (secret & 1)\n        }",
    );
    assert_eq!(violated["verdict"], "VIOLATED");
    assert_eq!(violated["counterexample"]["public"], 0);
    assert_eq!(violated["counterexample"]["secret_a"], 0);
    assert_eq!(violated["counterexample"]["secret_b"], 1);
    assert_eq!(violated["counterexample"]["output_a"], 7);
    assert_eq!(violated["counterexample"]["output_b"], 6);

    let unknown = analyze(
        "pub fn publish(secret: u32, public: u32) -> u32 {\n            if secret == 0 { public } else { public }\n        }",
    );
    assert_eq!(unknown["verdict"], "UNKNOWN");
    assert!(unknown["reason"].as_str().unwrap().contains("control flow"));
}
