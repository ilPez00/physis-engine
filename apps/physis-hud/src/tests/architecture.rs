//! The Architecture pane's report: memoized per world revision, never stale.

use crate::app::Hud;

mod architecture_tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-hud-arch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        physis_runtime::Runtime::observe(&dir, &physis_discover::DiscoverConfig::default())
            .unwrap();
        dir
    }

    /// The cache exists because the pane renders every frame (`frame_budget`
    /// fails without it). The risk a cache introduces is staleness, so this
    /// proves the report follows the world: a new file and one autorefresh
    /// must move the counts the pane shows.
    #[test]
    fn the_architecture_report_follows_the_world() {
        let root = fixture("follows");
        let mut hud = Hud::load(&root, String::new()).expect("fixture loads");
        let before = hud.architecture().observations;

        std::fs::write(root.join("src/second.rs"), "pub fn second() {}\n").unwrap();
        let status = hud.autorefresh();
        assert!(
            status.is_some(),
            "the tree moved, so autorefresh re-observed"
        );

        let after = hud.architecture().observations;
        assert!(
            after > before,
            "architecture must follow the world: before {before}, after {after}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
