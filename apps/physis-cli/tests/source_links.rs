//! Real export route; the provider is isolated so bad evidence is reproducible.
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

fn checked(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_physis"))
}

const SOURCE: &str = "pub fn target() {}\n";
const TARGET: &str = "symbol:src/lib.rs::target";

fn candidate() -> Value {
    json!({"id":"function:fixture-target", "name":"target", "kind":"function",
        "qualified_name":"src/lib.rs::target", "file":"src/lib.rs",
        "start_line":1, "end_line":1, "signature":"pub fn target()",
        "body":SOURCE.trim_end()})
}

struct Fixture {
    root: tempfile::TempDir,
    caller: tempfile::TempDir,
    bin: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let f = Self {
            root: tempfile::tempdir().unwrap(),
            caller: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(f.root.path().join("src")).unwrap();
        std::fs::write(f.root.path().join("src/lib.rs"), SOURCE).unwrap();
        checked(cli().arg("observe").arg(f.root.path()));
        let provider = f.bin.path().join("tokensave");
        std::fs::write(
            &provider,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$LINK_ARGS\"\nprintf '%s\\n' \"$LINK_REPLY\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
        f
    }

    fn export(&self, reply: Value) -> Value {
        self.export_target(reply, TARGET)
    }

    fn export_target(&self, reply: Value, target: &str) -> Value {
        let output = self.caller.path().join("graph.html");
        let path = std::env::join_paths(std::iter::once(self.bin.path().to_path_buf()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        checked(
            cli()
                .current_dir(self.caller.path())
                .args(["export", "--path"])
                .arg(self.root.path())
                .args(["--focus", target, "--code", "--html"])
                .arg(&output)
                .env("PATH", path)
                .env("LINK_ARGS", self.bin.path().join("args"))
                .env("LINK_REPLY", reply.to_string()),
        );
        let html = std::fs::read_to_string(output).unwrap();
        let embedded = html
            .split_once("const DATA=")
            .unwrap()
            .1
            .split_once(";\n")
            .unwrap()
            .0;
        let data: Value = serde_json::from_str(embedded).unwrap();
        data["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == target)
            .unwrap()
            .clone()
    }
}

fn reply(rows: Vec<Value>) -> Value {
    json!({"match_count": rows.len(), "matches": rows})
}

#[test]
fn export_links_an_exact_symbol_from_another_working_directory() {
    let f = Fixture::new();
    let node = f.export(reply(vec![candidate()]));
    assert_eq!(node["source_link"]["status"], "verified");
    assert_eq!(node["source_link"]["from"], TARGET);
    assert_eq!(node["source_link"]["to"], "function:fixture-target");
    assert_eq!(node["source_link"]["predicate"], "physis:maps-to");
    assert_eq!(node["source_link"]["index_freshness"], "unknown");
    assert_eq!(node["code"]["text"], SOURCE.trim_end());
    let args = std::fs::read_to_string(f.bin.path().join("args")).unwrap();
    assert!(
        args.contains("src/lib.rs::target"),
        "qualified identity required: {args}"
    );
    assert!(args.contains("--project\n"));
    assert!(args.contains(f.root.path().to_str().unwrap()));
    // tokensave expands @file in ordinary flag values; JSON keeps identities literal.
    assert!(
        args.contains("--args\n"),
        "identity must be sent as JSON data: {args}"
    );
}

#[test]
fn export_refuses_wrong_file_ambiguous_missing_and_stale_witnesses() {
    let f = Fixture::new();
    let mut wrong = candidate();
    wrong["file"] = json!("other/lib.rs");
    let mut stale = candidate();
    stale["body"] = json!("pub fn target() { panic!() }");
    let mut renamed = candidate();
    renamed["qualified_name"] = json!("src/lib.rs::other");
    let mut moved = candidate();
    moved["start_line"] = json!(2);
    moved["end_line"] = json!(2);
    let mut changed_signature = candidate();
    changed_signature["signature"] = json!("pub fn other()");
    for (rows, status) in [
        (vec![wrong], "identity_mismatch"),
        (vec![candidate(), candidate()], "ambiguous"),
        (vec![], "missing"),
        (vec![stale], "stale"),
        (vec![renamed], "identity_mismatch"),
        (vec![moved], "stale"),
        (vec![changed_signature], "stale"),
    ] {
        let node = f.export(reply(rows));
        assert_eq!(node["source_link"]["status"], status);
        assert!(node.get("code").is_none(), "refusal must not expose source");
        assert!(
            node["source_link"].get("to").is_none(),
            "no fabricated edge"
        );
    }
}

#[test]
fn export_refuses_source_changed_after_observation_even_if_provider_agrees() {
    let f = Fixture::new();
    std::fs::write(f.root.path().join("src/lib.rs"), "pub fn target() { }\n").unwrap();
    let mut current = candidate();
    current["body"] = json!("pub fn target() { }");
    let node = f.export(reply(vec![current]));
    assert_eq!(node["source_link"]["status"], "stale");
    assert!(node.get("code").is_none());
}

#[test]
fn export_refuses_symlink_escape() {
    let f = Fixture::new();
    let outside = f.caller.path().join("outside.rs");
    std::fs::write(&outside, SOURCE).unwrap();
    std::fs::remove_file(f.root.path().join("src/lib.rs")).unwrap();
    std::os::unix::fs::symlink(outside, f.root.path().join("src/lib.rs")).unwrap();
    let node = f.export(reply(vec![candidate()]));
    assert_eq!(node["source_link"]["status"], "unsafe_path");
    assert!(node.get("code").is_none());
}

#[test]
fn export_refuses_invalid_response_and_provider_failure() {
    let f = Fixture::new();
    for response in [
        json!({"unexpected": true}),
        json!({"match_count": 1, "matches": []}),
    ] {
        let invalid = f.export(response);
        assert_eq!(invalid["source_link"]["status"], "invalid_response");
        assert!(invalid.get("code").is_none());
    }
    std::fs::write(f.bin.path().join("tokensave"), "#!/bin/sh\nexit 1\n").unwrap();
    let unavailable = f.export(reply(vec![candidate()]));
    assert_eq!(unavailable["source_link"]["status"], "unavailable");
    assert!(unavailable.get("code").is_none());
}

#[test]
fn export_refuses_an_unobserved_target_or_a_deleted_file() {
    let f = Fixture::new();
    let node = f.export_target(reply(vec![candidate()]), "symbol:src/lib.rs::missing");
    assert_eq!(node["source_link"]["status"], "missing");
    assert!(node.get("code").is_none());
    std::fs::remove_file(f.root.path().join("src/lib.rs")).unwrap();
    let deleted = f.export(reply(vec![candidate()]));
    assert_eq!(deleted["source_link"]["status"], "stale");
    assert!(deleted.get("code").is_none());
}

#[test]
fn verified_source_keeps_the_sixty_line_display_cap() {
    let f = Fixture::new();
    let source = format!("pub fn target() {{\n{}}}\n", "    // body\n".repeat(61));
    std::fs::write(f.root.path().join("src/lib.rs"), &source).unwrap();
    checked(cli().arg("observe").arg(f.root.path()));
    let mut c = candidate();
    c["body"] = json!(source.trim_end());
    c["end_line"] = json!(63);
    let node = f.export(reply(vec![c]));
    assert_eq!(node["source_link"]["status"], "verified");
    assert_eq!(node["code"]["truncated"], true);
    assert_eq!(node["code"]["text"].as_str().unwrap().lines().count(), 60);
}

#[test]
fn source_text_cannot_terminate_the_export_script() {
    let f = Fixture::new();
    let source = "pub fn target() { let _ = \"</script><script>alert(1)</script>\"; }\n";
    std::fs::write(f.root.path().join("src/lib.rs"), source).unwrap();
    checked(cli().arg("observe").arg(f.root.path()));
    let mut c = candidate();
    c["body"] = json!(source.trim_end());
    let node = f.export(reply(vec![c]));
    assert_eq!(node["source_link"]["status"], "verified");
    let html = std::fs::read_to_string(f.caller.path().join("graph.html")).unwrap();
    assert!(!html.contains("</script><script>alert(1)</script>"));
    assert_eq!(node["code"]["text"], source.trim_end());
}
