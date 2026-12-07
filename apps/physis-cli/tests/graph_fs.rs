use serde_json::Value;
use std::process::Command;

fn physis(args: &[&str]) -> std::process::Output {
    let out = Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "physis {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn json(args: &[&str]) -> Value {
    serde_json::from_slice(&physis(args).stdout).unwrap()
}

#[test]
fn ls_and_tree_navigate_the_graph_as_a_file_manager() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.txt"), "alpha\n\nbeta\n").unwrap();
    std::fs::write(dir.path().join("README.md"), "read me\n").unwrap();
    let root = dir.path().to_str().unwrap();

    physis(&["observe", root]);

    let ls = json(&["--json", "ls", "src", "--path", root]);
    assert!(
        ls["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == "src/a.txt"),
        "ls must name the file: {ls}"
    );

    let inside = json(&["--json", "ls", "file:src/a.txt", "--path", root]);
    assert!(
        inside["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| { e["path"].as_str().unwrap_or("").starts_with("src/a.txt::") }),
        "ls on a file must show its chunks: {inside}"
    );

    let tree = json(&["--json", "tree", "--path", root, "--depth", "2"]);
    let paths: Vec<&str> = tree["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["path"].as_str())
        .collect();
    assert!(
        paths.contains(&"src/a.txt"),
        "tree must walk into src: {paths:?}"
    );
    assert!(
        paths.contains(&"README.md"),
        "tree must list root files: {paths:?}"
    );
}
