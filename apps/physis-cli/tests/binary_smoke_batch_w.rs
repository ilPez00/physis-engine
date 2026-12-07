//! Batch W, slice 1 of the G2 coverage plan: world-writing verbs proven against
//! scratch worlds, `tempfile::TempDir` as the stated teardown.
//!
//! Every asserted string was read from the binary first; the probes are
//! `research/loops/results/g2-coverage/probe-w-slice1.txt`. Host-dependent
//! values (transaction ids, revisions, sha256 digests, observation counts) are
//! never pinned — the assertions check the shape and the named artifact.
//!
//! Batch-W verbs deliberately absent here, with the reason measured in the
//! probes: `act-verify` needs a recorded route plan; `computer` and `demo` run
//! bundled fixtures end to end; `quiz` needs the interview corpus; `route`
//! needs company distribution stores; `release` and `gate` drive whole
//! pipelines. They stay in batch W and are named, not faked.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run_in(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn run_stdin(args: &[&str], input: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the built physis binary must be spawnable");
    child
        .stdin
        .as_mut()
        .expect("stdin must be piped")
        .write_all(input.as_bytes())
        .expect("the write verbs read stdin");
    child.wait_with_output().expect("the child must finish")
}

fn run_cwd(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("the built physis binary must be spawnable")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// One plain-text file observed once; the world lives in the TempDir, so the
/// teardown drops every write this test caused.
fn world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), "alpha bravo\n").unwrap();
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

/// A rust world with two symbols, for `write-symbol`.
fn rust_world() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub fn alpha() -> u32 { 41 }\npub fn gamma() -> u32 { alpha() }\n",
    )
    .unwrap();
    let o = run_in(&["observe", "--json", dir.path().to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    dir
}

fn must_succeed(o: &Output, what: &str) {
    assert!(
        o.status.success(),
        "`physis {what}` must exit 0: {}",
        err(o)
    );
}

#[test]
fn write_replaces_the_file_and_the_world_answers_for_the_new_content() {
    let w = world();
    let o = run_stdin(
        &["write", "file:a.txt", "--path", w.path().to_str().unwrap()],
        "bravo charlie delta\n",
    );
    must_succeed(&o, "write file:a.txt");
    let receipt = out(&o);
    assert!(
        receipt.contains("wrote file:a.txt") && receipt.contains("revision "),
        "the WriteReceipt must name the object and the new revision: {receipt}"
    );
    let o = run_in(&["query", "bravo", "--path", w.path().to_str().unwrap()]);
    must_succeed(&o, "query bravo");
    assert!(
        out(&o).contains("document:a.txt"),
        "after the write the world must answer for the new content"
    );
}

#[test]
fn write_refuses_a_stale_expected_hash_and_accepts_the_current_one() {
    let w = world();
    let path = w.path().to_str().unwrap().to_string();
    let before = std::fs::read_to_string(w.path().join("a.txt")).unwrap();

    // Wrong token: refused, nothing written.
    let stale = run_stdin(
        &[
            "write",
            "file:a.txt",
            "--path",
            &path,
            "--expected-hash",
            "deadbeef",
        ],
        "uniform sierra tango\n",
    );
    assert!(
        !stale.status.success(),
        "a wrong token must refuse: {}",
        out(&stale)
    );
    assert!(
        err(&stale).contains("no write performed"),
        "the refusal must say no write happened: {}",
        err(&stale)
    );
    assert_eq!(
        std::fs::read_to_string(w.path().join("a.txt")).unwrap(),
        before,
        "the file is unchanged after a refused write"
    );

    // The token the read surface reports is the one this verb accepts.
    let got = run_in(&[
        "mcp",
        "physis.object.get",
        "--arg",
        "id=file:a.txt",
        "--json",
        "--path",
        &path,
    ]);
    must_succeed(&got, "mcp physis.object.get");
    let seen = out(&got)
        .split("\"hash\": \"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .expect("object.get reports the hash")
        .to_string();
    let ok = run_stdin(
        &[
            "write",
            "file:a.txt",
            "--path",
            &path,
            "--expected-hash",
            &seen,
        ],
        "uniform sierra tango\n",
    );
    must_succeed(&ok, "write --expected-hash <reported>");
    assert!(
        std::fs::read_to_string(w.path().join("a.txt"))
            .unwrap()
            .contains("uniform sierra tango"),
        "the accepted token wrote the new bytes"
    );
}

#[test]
fn write_symbol_refuses_a_stale_file_hash_and_accepts_the_current_one() {
    let w = rust_world();
    let path = w.path().to_str().unwrap().to_string();
    let before = std::fs::read_to_string(w.path().join("lib.rs")).unwrap();

    let stale = run_stdin(
        &[
            "write-symbol",
            "symbol:lib.rs::alpha",
            "--path",
            &path,
            "--expected-hash",
            "deadbeef",
        ],
        "pub fn alpha() -> u32 { 42 }\n",
    );
    assert!(
        !stale.status.success(),
        "a stale token must refuse: {}",
        out(&stale)
    );
    assert!(
        err(&stale).contains("no write performed"),
        "the refusal must say no write happened: {}",
        err(&stale)
    );
    assert_eq!(
        std::fs::read_to_string(w.path().join("lib.rs")).unwrap(),
        before,
        "a refused symbol write leaves the file byte-identical"
    );

    let got = run_in(&[
        "mcp",
        "physis.object.get",
        "--arg",
        "id=file:lib.rs",
        "--json",
        "--path",
        &path,
    ]);
    must_succeed(&got, "mcp physis.object.get");
    let seen = out(&got)
        .split("\"hash\": \"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .expect("object.get reports the hash")
        .to_string();
    let ok = run_stdin(
        &[
            "write-symbol",
            "symbol:lib.rs::alpha",
            "--path",
            &path,
            "--expected-hash",
            &seen,
        ],
        "pub fn alpha() -> u32 { 42 }\n",
    );
    must_succeed(&ok, "write-symbol --expected-hash <reported>");
    let bytes = std::fs::read_to_string(w.path().join("lib.rs")).unwrap();
    assert!(
        bytes.contains("pub fn alpha() -> u32 { 42 }")
            && bytes.contains("pub fn gamma() -> u32 { alpha() }"),
        "only the symbol's bytes changed: {bytes}"
    );
}

#[test]
fn write_symbol_replaces_one_symbols_bytes_leaving_the_rest_byte_identical() {
    let w = rust_world();
    let o = run_stdin(
        &[
            "write-symbol",
            "symbol:lib.rs::alpha",
            "--path",
            w.path().to_str().unwrap(),
        ],
        "pub fn alpha() -> u32 { 42 }\n",
    );
    must_succeed(&o, "write-symbol symbol:lib.rs::alpha");
    let receipt = out(&o);
    assert!(
        receipt.contains("wrote symbol") && receipt.contains("revision "),
        "the receipt must name the symbol write and the new revision: {receipt}"
    );
    let bytes = std::fs::read_to_string(w.path().join("lib.rs")).unwrap();
    assert!(
        bytes.contains("pub fn alpha() -> u32 { 42 }"),
        "alpha must carry the new body: {bytes}"
    );
    assert!(
        bytes.contains("pub fn gamma() -> u32 { alpha() }"),
        "gamma's line must stay byte-identical: {bytes}"
    );
}

#[test]
fn remember_records_an_outcome_observation() {
    let w = world();
    let o = run_in(&[
        "remember",
        "--actor",
        "parent",
        "slice-4 probe note",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    must_succeed(&o, "remember");
    assert!(
        out(&o).contains("recorded observation #"),
        "remember must report the observation it recorded: {}",
        out(&o)
    );
}

#[test]
fn claim_verifies_a_cited_edge() {
    let w = world();
    let o = run_in(&[
        "claim",
        "file:a.txt",
        "DEFINES",
        "document:a.txt::1",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    must_succeed(&o, "claim file:a.txt DEFINES document:a.txt::1");
    let text = out(&o);
    assert!(
        text.contains("VERIFIED"),
        "an edge observe recorded must verify: {text}"
    );
}

#[test]
fn claim_answers_no_evidence_for_an_unknown_endpoint() {
    let w = world();
    let o = run_in(&[
        "claim",
        "file:a.txt",
        "CALLS",
        "file:zzz",
        "--path",
        w.path().to_str().unwrap(),
    ]);
    assert_eq!(
        o.status.code(),
        Some(2),
        "the contract is exit 2 for no evidence, not a crash or a lie: {}{}",
        out(&o),
        err(&o)
    );
    assert!(
        out(&o).contains("NO_EVIDENCE"),
        "the no-evidence verdict must be stated: {}",
        out(&o)
    );
}

#[test]
fn why_names_the_write_that_produced_the_object() {
    let w = world();
    let o = run_stdin(
        &["write", "file:a.txt", "--path", w.path().to_str().unwrap()],
        "bravo charlie delta\n",
    );
    must_succeed(&o, "write file:a.txt");
    let o = run_in(&["why", "file:a.txt", "--path", w.path().to_str().unwrap()]);
    must_succeed(&o, "why file:a.txt");
    let text = out(&o);
    assert!(
        text.contains("agent:physis.write_object"),
        "after a write, why must name the write event as the cause: {text}"
    );
    assert!(
        text.contains("UNKNOWN") || text.contains("cause:"),
        "why must show its causal chain, gaps included: {text}"
    );
}

/// `wiki` reads the world through `--path` but writes `docs/wiki` relative to
/// the WORKING DIRECTORY (same family as `lineage`) — the test pins that
/// shape: pages land in the cwd, the world itself stays untouched.
#[test]
fn wiki_writes_its_pages_into_the_working_directory_not_the_world() {
    let w = world();
    let cwd = tempfile::tempdir().expect("temp dir");
    let o = run_cwd(cwd.path(), &["wiki", "--path", w.path().to_str().unwrap()]);
    must_succeed(&o, "wiki");
    assert!(
        out(&o).contains("docs/wiki"),
        "wiki must say where it wrote: {}",
        out(&o)
    );
    assert!(
        cwd.path().join("docs/wiki/index.md").is_file(),
        "the wiki pages must land in the working directory"
    );
    assert!(
        !w.path().join("docs/wiki").exists(),
        "the world must not receive the pages: wiki writes cwd-relative"
    );
}

#[test]
fn bind_writes_the_domain_bindings_next_to_the_world() {
    let w = world();
    let o = run_in(&["bind", w.path().to_str().unwrap()]);
    must_succeed(&o, "bind");
    assert!(
        out(&o).contains("bindings written"),
        "bind must say where it wrote: {}",
        out(&o)
    );
    let domain = w.path().join(".physis/domain");
    assert!(
        domain.join("physis.d.ts").is_file() && domain.join("manifest.json").is_file(),
        "bind must write the declared pair physis.d.ts + manifest.json"
    );
}

#[test]
fn primitive_lists_builtin_primitives() {
    let w = world();
    let o = run_in(&["primitive", "list", "--path", w.path().to_str().unwrap()]);
    must_succeed(&o, "primitive list");
    let text = out(&o);
    assert!(
        text.contains("PRIMITIVES") && text.contains("abstain") && text.contains("calc"),
        "the builtin set must be listed: {text}"
    );
}

#[test]
fn packet_writes_an_offline_verifiable_audit_packet() {
    let w = world();
    let outdir = tempfile::tempdir().expect("temp dir");
    let o = run_in(&[
        "packet",
        "--out",
        outdir.path().to_str().unwrap(),
        "--path",
        w.path().to_str().unwrap(),
    ]);
    must_succeed(&o, "packet");
    let text = out(&o);
    assert!(
        text.contains("packet written") && text.contains("sha256 "),
        "the packet receipt must name the digest: {text}"
    );
    assert!(
        outdir.path().join("manifest.json").is_file()
            && outdir.path().join("observations.jsonl").is_file(),
        "the packet must carry its manifest and its observation window"
    );
}

#[test]
fn dig_refuses_when_no_backup_snapshot_exists() {
    let w = world();
    let o = run_in(&["dig", w.path().to_str().unwrap(), "--at", "1"]);
    assert_eq!(
        o.status.code(),
        Some(2),
        "dig must refuse with a typed error, not succeed or crash: {}{}",
        out(&o),
        err(&o)
    );
    let text = format!("{}{}", out(&o), err(&o));
    assert!(
        text.contains("no snapshot dir"),
        "the refusal must name the missing snapshot dir: {text}"
    );
}
