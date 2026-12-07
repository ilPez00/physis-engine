//! Stage 2 — CWD correctness (PH-024/Stage 2 audit).
//! Every filesystem read in the HUD must be rooted at `cli.path`, never the
//! process CWD. Guards the regression where `read_dir("worktrees")` silently
//! walked CWD instead of the workspace root.

#[test]
fn hud_does_not_read_worktrees_from_cwd() {
    let main_src = include_str!("../../apps/physis-hud/src/main.rs");
    let app_src = include_str!("../../apps/physis-hud/src/app.rs");
    assert!(
        !main_src.contains("read_dir(\"worktrees\")"),
        "main.rs still reads 'worktrees' relative to CWD"
    );
    assert!(
        !app_src.contains("read_dir(\"worktrees\")"),
        "app.rs still reads 'worktrees' relative to CWD"
    );
    assert!(
        main_src.contains("read_dir(path.join(\"worktrees\"))")
            || app_src.contains("read_dir(path.join(\"worktrees\"))"),
        "HUD should resolve worktrees under cli.path"
    );
}
