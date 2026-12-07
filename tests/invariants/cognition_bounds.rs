//! WO-2: bounds that keep physis-kernel model-free and physis-cognition a pure
//! decision layer with the declared default dependency surface.

const COGNITION_ALLOWED_DEPS: &[&str] = &["physis-kernel", "serde", "serde_json", "anyhow"];
const COGNITION_FORBIDDEN_DEPS: &[&str] = &[
    "candle-core",
    "candle-nn",
    "candle-transformers",
    "tokenizers",
    "hf-hub",
    "tch",
    "reqwest",
    "tokio",
    "ndarray",
];

#[test]
fn kernel_does_not_depend_on_cognition() {
    let manifest = format!(
        "{}/../crates/physis-kernel/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&manifest).expect("kernel manifest readable");
    assert!(
        !text.contains("physis-cognition"),
        "physis-kernel must not depend on physis-cognition"
    );
}

#[test]
fn cognition_default_deps_are_kernel_only() {
    let manifest = format!(
        "{}/../crates/physis-cognition/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&manifest).expect("cognition manifest readable");

    // Walk the [dependencies] section only — model crates may live behind
    // [features] + optional deps (added in WO-3/WO-4), but never in the
    // default dependency set. Optional deps (`optional = true`) are skipped
    // here because they are not part of the default build; only the plain
    // default deps are checked against the allow-list / forbidden-list.
    let mut in_deps = false;
    let mut found = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if in_deps
            && !t.is_empty()
            && !t.starts_with('#')
            && !t.starts_with('[')
            && !t.contains("optional")
        {
            if let Some(name) = t.split('=').next() {
                let name = name.trim();
                if !name.is_empty() {
                    found.push(name);
                    assert!(
                        COGNITION_ALLOWED_DEPS.contains(&name),
                        "physis-cognition default dep `{name}` not in allow-list {COGNITION_ALLOWED_DEPS:?}"
                    );
                    for f in COGNITION_FORBIDDEN_DEPS {
                        assert!(name != *f, "forbidden default dep in physis-cognition: {f}");
                    }
                }
            }
        }
    }

    assert!(
        found.iter().any(|d| COGNITION_ALLOWED_DEPS.contains(d)),
        "physis-cognition must declare at least the allow-listed default deps"
    );
}

#[test]
fn decision_rejects_empty_backend_label() {
    use physis_cognition::Decision;

    let bad = Decision {
        selected: None,
        probabilities: Vec::new(),
        confidence: 0.0,
        backend: String::new(),
        latency_ms: 0,
    };
    assert!(
        bad.validate().is_err(),
        "Decision with empty backend label must be rejected"
    );

    let good = Decision {
        selected: Some("restart k3s".into()),
        probabilities: vec![("restart k3s".into(), 1.0)],
        confidence: 1.0,
        backend: "deterministic:transitions".into(),
        latency_ms: 0,
    };
    assert!(good.validate().is_ok());
}
