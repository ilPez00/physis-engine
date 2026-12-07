//! Print how many edges each `crate:` filter token selects in a real observed
//! repository. Run: cargo run -q -p physis-hud --example crate_lens_probe -- <repo>
//!
//! This exists because a hand-built Relation proves the grammar but not the
//! market: the real question is whether `crate:lib` selects anything in a
//! TypeScript repo, which has no `crates/` directory for `owner_crate` to find.

fn main() {
    let root = std::env::args()
        .nth(1)
        .expect("usage: crate_lens_probe <repo>");
    let snap = physis_runtime::Runtime::load(std::path::Path::new(&root))
        .unwrap_or_else(|e| panic!("load {root}: {e}"))
        .snap;

    let mut dirs: Vec<&str> = snap
        .entities
        .keys()
        .filter_map(|id| {
            let id: &str = id;
            let rest = id.split_once(':').map_or(id, |(_, r)| r);
            let path = rest.split_once("::").map_or(rest, |(p, _)| p);
            path.split_once('/').map(|(d, _)| d)
        })
        .collect();
    dirs.sort_unstable();
    dirs.dedup();

    println!(
        "repo={root} entities={} edges={}",
        snap.entities.len(),
        snap.edges.len()
    );
    println!("top-level dirs seen in ids: {dirs:?}");

    for want in dirs.iter() {
        let token = format!("crate:{want}");
        let n = snap
            .edges
            .iter()
            .filter(|e| crate_matches(want, &e.source.0) || crate_matches(want, &e.target.0))
            .count();
        println!("  {token:<28} selects {n} edge(s)");
    }

    let total = snap.edges.len();
    for token in ["crate:lib", "crate:test", "crate:src", "crate:nope"] {
        let n = snap
            .edges
            .iter()
            .filter(|e| {
                crate_matches(token.trim_start_matches("crate:"), &e.source.0)
                    || crate_matches(token.trim_start_matches("crate:"), &e.target.0)
            })
            .count();
        println!("  {token:<24} selects {n} of {total} edge(s)");
    }
}

/// Copied verbatim from app.rs so the probe measures shipped behaviour. The HUD
/// crate has no public window to drive from an example.
fn crate_matches(dir: &str, id: &str) -> bool {
    let want = dir.trim().trim_end_matches('/');
    if want.is_empty() {
        return false;
    }
    if let Some(owned) = physis_projection::scale::owner_crate(id) {
        if owned == want
            || owned.strip_prefix("crates/") == Some(want)
            || owned.strip_prefix("apps/") == Some(want)
        {
            return true;
        }
    }
    id.split_once(':')
        .map_or(id, |(_, rest)| rest)
        .split_once("::")
        .map_or(id, |(path, _)| path)
        .split_once('/')
        .is_some_and(|(dir, _)| dir == want)
}
