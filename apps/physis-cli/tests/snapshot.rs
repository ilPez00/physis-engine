//! Stage 8: `physis modules` lists live registry + quarry links.

#[test]
fn cli_modules_lists_quarry_links() {
    let bin = env!("CARGO_BIN_EXE_physis");
    let out = std::process::Command::new(bin)
        .arg("modules")
        .arg("--path")
        .arg(".")
        .output()
        .expect("physis CLI should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "modules failed: {txt}");
    assert!(txt.contains("physis-world"), "missing world shell: {txt}");
    assert!(
        txt.contains("physis-core"),
        "missing quarry link for world: {txt}"
    );
}

#[test]
fn cli_agent_dispatches_module_tool() {
    let bin = env!("CARGO_BIN_EXE_physis");
    let out = std::process::Command::new(bin)
        .arg("agent")
        .arg("modules")
        .arg("--path")
        .arg(".")
        .output()
        .expect("physis CLI should run");
    let txt = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "agent dispatch failed: {err}\n{txt}");
    assert!(
        txt.contains("physis-world"),
        "missing world in agent modules: {txt}"
    );
    assert!(
        txt.contains("physis-kernel"),
        "missing kernel in agent modules: {txt}"
    );
}
