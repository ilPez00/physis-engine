//! Law 6/7/8: the kernel stays dependency-free. Fail the build if a
//! model, web, UI, DB, or embedding crate leaks into physis-kernel.

const FORBIDDEN: &[&str] = &[
    "ort",
    "tokenizers",
    "axum",
    "tokio",
    "reqwest",
    "ratatui",
    "crossterm",
    "rusqlite",
    "tokio-postgres",
    "sled",
    "rmcp",
    "notify",
    "pyo3",
    "rumqttc",
    "tokio-modbus",
    "image",
    "memmap2",
    "ndarray",
];

const ALLOWED: &[&str] = &["serde", "serde_json", "chrono", "sha2", "thiserror"];

// Additional forbidden deps for kernel: reasoning/model/projection crates
const KERNEL_FORBIDDEN_REASONING: &[&str] = &[
    "physis-reasoning",
    "physis-delta",
    "physis-projection",
    "physis-query",
    "physis-store",
    "physis-discover",
    "physis-runtime",
    "physis-agent",
    "physis-task",
];

#[test]
fn kernel_has_no_model_web_ui_or_db_dependencies() {
    let manifest = format!(
        "{}/../crates/physis-kernel/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&manifest).expect("kernel manifest readable");
    for dep in FORBIDDEN {
        assert!(
            !text.contains(&format!("{dep} =")) && !text.contains(&format!("{dep}=")),
            "forbidden dep in kernel: {dep}"
        );
    }
    // Every dependency section entry must be in the allow-list.
    let mut in_deps = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if in_deps && !t.is_empty() && !t.starts_with('#') && !t.starts_with('[') {
            if let Some(name) = t.split(['=', ' ']).next() {
                let name = name.trim();
                if !name.is_empty() {
                    assert!(
                        ALLOWED.contains(&name),
                        "unexpected kernel dep: {name} (allow-list: {ALLOWED:?})"
                    );
                }
            }
        }
    }
}

#[test]
fn kernel_has_no_reasoning_model_or_projection_dependencies() {
    let manifest = format!(
        "{}/../crates/physis-kernel/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&manifest).expect("kernel manifest readable");
    for dep in KERNEL_FORBIDDEN_REASONING {
        assert!(
            !text.contains(&format!("{dep} =")) && !text.contains(&format!("{dep}=")),
            "forbidden kernel dep: {dep}"
        );
    }
}

#[test]
fn main_builds_without_optional_adapters() {
    // Proven by construction: adapters/ holds no workspace members and no
    // crate depends on anything under adapters/ or applications/.
    let workspace = format!("{}/../Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&workspace).expect("workspace manifest readable");
    assert!(
        !text.contains("adapters/"),
        "adapters must not be workspace members"
    );
    assert!(
        !text.contains("applications/"),
        "applications must not be workspace members"
    );
}
