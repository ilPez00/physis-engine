//! `physis compile --lens <scope>` — lens-as-declaration-set MVP
//! (plan §24 item 4).
//!
//! A lens is the set of attention/preference declarations carrying
//! the lens as scope. Compile augments the retrieval query with
//! their terms (retrieval priorities, never evidence) and names the
//! lens + terms in the JSON receipt. Toggling the lens must be able
//! to change the packet; an unknown lens matches nothing and the
//! packet is the unscoped one.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn physis(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn json_of(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("stdout is JSON ({e}): {}", text(out)))
}

#[test]
fn lens_compile_steers_packet_and_names_itself() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let src = path.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("pricing.rs"),
        "pub fn apply_discount(total: i64) -> i64 { total - 10 }\n",
    )
    .unwrap();
    fs::write(
        src.join("invoices.rs"),
        "pub fn issue_invoice(customer: &str) -> String { format!(\"invoice for {customer}\") }\n",
    )
    .unwrap();
    fs::write(
        src.join("budget.rs"),
        "pub fn budget_check(balance: i64) -> bool { balance > 0 }\n",
    )
    .unwrap();
    fs::write(
        path.join("Cargo.toml"),
        "[package]\nname = \"lensfix\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();

    let observed = physis(path, &["observe"]);
    assert!(observed.status.success(), "observe: {}", text(&observed));

    // Attention declaration in scope `demo`: invoice matters here.
    // (RUNS admits the printer->job shape; terms ride source/target.)
    let declared = physis(
        path,
        &[
            "declare",
            "printer:invoice-run",
            "RUNS",
            "job:monthly",
            "--kind",
            "attention",
            "--scope",
            "demo",
        ],
    );
    assert!(declared.status.success(), "declare: {}", text(&declared));

    let unscoped = physis(path, &["--json", "compile", "discount pricing total"]);
    assert!(unscoped.status.success(), "compile: {}", text(&unscoped));
    let unscoped_json = json_of(&unscoped);
    let unscoped_assembled = unscoped_json["assembled"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let lensed = physis(
        path,
        &[
            "--json",
            "compile",
            "discount pricing total",
            "--lens",
            "demo",
        ],
    );
    assert!(lensed.status.success(), "compile --lens: {}", text(&lensed));
    let lensed_json = json_of(&lensed);
    let lens = &lensed_json["lens"];
    assert_eq!(lens["name"], "demo", "{lensed_json}");
    let terms = lens["terms"].as_array().expect("terms array");
    assert!(
        terms.iter().any(|t| t.as_str() == Some("invoice")),
        "terms: {terms:?}"
    );
    assert_eq!(lens["declarations"], 1, "{lensed_json}");
    let lensed_assembled = lensed_json["packet"]["assembled"]
        .as_str()
        .or_else(|| lensed_json["assembled"].as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        lensed_assembled.contains("invoice"),
        "lens packet should steer toward invoices:\n{lensed_assembled}"
    );
    assert_ne!(
        lensed_assembled, unscoped_assembled,
        "toggling the lens must be able to change the packet"
    );
}

#[test]
fn lens_compile_unknown_lens_matches_nothing_and_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let src = path.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("pricing.rs"),
        "pub fn apply_discount(total: i64) -> i64 { total - 10 }\n",
    )
    .unwrap();
    fs::write(
        path.join("Cargo.toml"),
        "[package]\nname = \"lensfix\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    assert!(physis(path, &["observe"]).status.success());

    let unscoped = physis(path, &["--json", "compile", "discount pricing"]);
    let lensed = physis(
        path,
        &["--json", "compile", "discount pricing", "--lens", "nope"],
    );
    assert!(lensed.status.success(), "{}", text(&lensed));
    let lensed_json = json_of(&lensed);
    assert_eq!(lensed_json["lens"]["declarations"], 0, "{lensed_json}");
    assert_eq!(
        lensed_json["packet"]["assembled"],
        json_of(&unscoped)["assembled"],
        "unknown lens must not change the packet"
    );
}
