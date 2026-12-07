//! Symbol-span writes: the invariant that a symbol write touches only its
//! symbol, and that it goes through the canonical path.
//!
//! The world knows a file defines `symbol:<rel>::<name>`; a write that
//! replaced the whole file to change one function would be a write path the
//! operator cannot trust. These tests pin the narrow behaviour: the bytes
//! around the symbol are byte-identical, the rest of the world is re-observed
//! the same way a file write re-observes it, and a symbol that cannot be
//! located exactly is refused without touching the file.

use physis_runtime::Runtime;

use std::path::Path;

/// A runtime over a temporary tree with one Rust file in it.
fn fixture() -> (tempfile::TempDir, Runtime) {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = dir.path().join("tree");
    std::fs::create_dir_all(tree.join("src")).expect("src dir");
    let rt = Runtime::observe(&tree, &physis_discover::DiscoverConfig::default())
        .expect("observe")
        .0;
    (dir, rt)
}

const SRC: &str = "pub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    2\n}\n\npub fn gamma() -> u8 {\n    3\n}\n";

fn write_src(tree: &Path, content: &str) {
    std::fs::write(tree.join("src/lib.rs"), content).expect("write src");
}

#[test]
fn a_symbol_write_leaves_the_bytes_around_the_symbol_untouched() {
    let (_dir, rt) = fixture();
    write_src(&rt.tree, SRC);

    let span = physis_discover::symbol_span("src/lib.rs", SRC, "beta").expect("beta is locatable");
    let (prefix, suffix) = (&SRC[..span.start], &SRC[span.end..]);

    rt.write_symbol(
        "symbol:src/lib.rs::beta",
        "pub fn beta() -> u8 {\n    42\n}\n",
    )
    .expect("write_symbol");

    let after = std::fs::read_to_string(rt.tree.join("src/lib.rs")).expect("read back");
    assert!(
        after.starts_with(prefix),
        "the bytes before the symbol changed"
    );
    assert!(
        after.ends_with(suffix),
        "the bytes after the symbol changed"
    );
    assert!(after.contains("42"), "the symbol itself did not change");
    assert!(after.contains("pub fn alpha"), "alpha must survive");
    assert!(after.contains("pub fn gamma"), "gamma must survive");
}

#[test]
fn a_symbol_write_re_observed_the_world_like_a_file_write() {
    let (_dir, rt) = fixture();
    write_src(&rt.tree, SRC);

    let receipt = rt
        .write_symbol(
            "symbol:src/lib.rs::beta",
            "pub fn beta() -> u8 {\n    42\n}\n",
        )
        .expect("write_symbol");

    assert!(receipt.observations_added > 0, "the write must re-observe");
    // The write is recorded with the same provenance a file write has.
    let (obs, _) = physis_store::load_observations(&rt.paths.observations());
    assert!(
        obs.iter()
            .any(|o| o.source.0 == "world" && o.subject == "write|src/lib.rs"),
        "the write must be in the log with its provenance"
    );
}

#[test]
fn a_symbol_that_cannot_be_located_exactly_is_refused_without_writing() {
    let (_dir, rt) = fixture();
    write_src(&rt.tree, SRC);

    let refused = rt.write_symbol("symbol:src/lib.rs::not_here", "pub fn not_here() {}");
    assert!(refused.is_err(), "an unknown symbol must be refused");
    assert_eq!(
        std::fs::read_to_string(rt.tree.join("src/lib.rs")).expect("read back"),
        SRC,
        "a refused write must not change the file"
    );
}

#[test]
fn an_unparsable_file_is_refused_without_writing() {
    let (_dir, rt) = fixture();
    let broken = "pub fn alpha( {\n";
    write_src(&rt.tree, broken);

    let refused = rt.write_symbol("symbol:src/lib.rs::alpha", "pub fn alpha() {}");
    assert!(refused.is_err(), "an unparsable file must be refused");
    assert_eq!(
        std::fs::read_to_string(rt.tree.join("src/lib.rs")).expect("read back"),
        broken,
        "a refused write must not change the file"
    );
}

#[test]
fn a_symbol_write_cannot_escape_the_tree() {
    let (_dir, rt) = fixture();
    write_src(&rt.tree, SRC);
    assert!(
        rt.write_symbol("symbol:../escape.rs::alpha", "x").is_err(),
        "a path escape must be refused"
    );
    assert!(!rt.tree.parent().unwrap().join("escape.rs").exists());
}
