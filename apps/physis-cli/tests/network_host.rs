use std::process::Command;

#[test]
fn host_json_reports_network_census() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["host", root.path().to_str().unwrap(), "--json"])
        .env("PHYSIS_STORE_DIR", root.path().join("store"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["ifaces"].is_u64());
    assert!(json["routes"].is_u64());
}

#[test]
fn net_server_stdio_emits_a_fresh_snapshot_without_a_token_argument() {
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["net-serve", "--stdio"])
        .env_remove("PHYSIS_NET_TOKEN")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["observations"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty()));
}

#[cfg(unix)]
#[test]
fn manage_returns_failure_when_ssh_fails() {
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["manage", "air-ts", "--unit", "ssh"])
        .env("SSH_BIN", "/bin/false")
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[cfg(unix)]
#[test]
fn manage_requires_explicit_approval_and_records_receipt() {
    let root = tempfile::tempdir().unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_physis"));
        cmd.current_dir(root.path())
            .env("SSH_BIN", "/bin/true")
            .env("PHYSIS_STORE_DIR", root.path().join("store"));
        cmd
    };
    let denied = command()
        .args(["manage", "air-ts", "--unit", "ssh", "--verb", "restart"])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    let allowed = command()
        .args([
            "manage", "air-ts", "--unit", "ssh", "--verb", "restart", "--apply", "--json",
        ])
        .output()
        .unwrap();
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&allowed.stdout).unwrap();
    assert!(json["receipt_id"].is_string());
}

#[cfg(unix)]
#[test]
fn fleet_scan_writes_namespaced_observations_and_a_receipt() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("fake-ssh");
    std::fs::write(&script, "#!/bin/sh\nexec /bin/cat \"$FAKE_SCAN_FILE\"\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let observations = [
        physis_kernel::Observation::new("host", "machine:abc"),
        physis_kernel::Observation::new("host", "iface:abc:eth0").with_body("state:up"),
        physis_kernel::Observation::new("host", "rel|ATTACHES|machine:abc|iface:abc:eth0"),
    ];
    let fixture = root.path().join("scan.jsonl");
    std::fs::write(
        &fixture,
        observations
            .iter()
            .map(|o| format!("{}\n", serde_json::to_string(o).unwrap()))
            .collect::<String>(),
    )
    .unwrap();
    let store = root.path().join("store");
    let output = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(["fleet-scan", "air-ts", "--json"])
        .current_dir(root.path())
        .env("SSH_BIN", script)
        .env("FAKE_SCAN_FILE", fixture)
        .env("PHYSIS_STORE_DIR", &store)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["node"], "air");
    assert!(json["receipt"].as_str().unwrap().starts_with("scan:air:"));
    let (rows, truncated) = physis_store::load_observations(&store.join("observations.jsonl"));
    assert!(!truncated);
    assert!(rows
        .iter()
        .any(|o| o.source.0 == "host-remote:air" && o.subject == "iface:air:eth0"));
}
