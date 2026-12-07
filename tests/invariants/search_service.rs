//! Stage 4: unified SearchService.

use physis_kernel::Observation;
use physis_query::build_snapshot;
use physis_search::{SearchMode, SearchRequest, SearchService};

#[test]
fn search_exact_matches_entity_id() {
    let obs = vec![
        Observation::new("fs", "file:src/alpha.rs").by("t"),
        Observation::new("rust", "src/alpha.rs#0:struct Alpha").by("t"),
        Observation::new("rust", "src/alpha.rs#0:fn alpha").by("t"),
    ];
    let snap = build_snapshot(&obs, None, None);
    let svc = SearchService::new(&snap);

    let r = svc.search(&SearchRequest::new("symbol:src/alpha.rs::Alpha").mode(SearchMode::Exact));
    let ids: Vec<&str> = r.iter().map(|x| x.entity_id.as_str()).collect();
    assert!(
        ids.contains(&"symbol:src/alpha.rs::Alpha"),
        "expected struct Alpha entity, got {ids:?}"
    );
}

#[test]
fn search_substring_returns_relevant_ids() {
    let obs = vec![
        Observation::new("fs", "file:src/alpha.rs").by("t"),
        Observation::new("rust", "src/alpha.rs#0:struct Alpha").by("t"),
        Observation::new("fs", "file:src/beta.rs").by("t"),
    ];
    let snap = build_snapshot(&obs, None, None);
    let svc = SearchService::new(&snap);
    let got: Vec<String> = svc
        .search(
            &SearchRequest::new("alpha")
                .mode(SearchMode::Substring)
                .limit(20),
        )
        .into_iter()
        .map(|r| r.entity_id)
        .collect();
    assert!(got.iter().any(|id| id.contains("alpha")), "{got:?}");
}

#[test]
fn search_exact_is_case_sensitive_no_lowercase_collision() {
    // Regression: `fn alpha` and `struct Alpha` both lowercase to
    // "symbol:src/alpha.rs::alpha"; exact mode must not conflate them.
    let obs = vec![
        Observation::new("rust", "src/alpha.rs#0:fn alpha").by("t"),
        Observation::new("rust", "src/alpha.rs#0:struct Alpha").by("t"),
    ];
    let snap = build_snapshot(&obs, None, None);
    let svc = SearchService::new(&snap);
    let r = svc.search(&SearchRequest::new("symbol:src/alpha.rs::Alpha").mode(SearchMode::Exact));
    let symbols: Vec<_> = r
        .iter()
        .filter(|x| x.entity_id.starts_with("symbol:"))
        .collect();
    assert!(
        !symbols.is_empty() && symbols.iter().all(|x| x.entity_id.ends_with("::Alpha")),
        "exact mode returned a lowercase collision: {r:?}"
    );
    // A containing `file:` companion is chunk navigation, not a collision: the
    // feature landed after this invariant and must only ever name the file the
    // matched symbols live in.
    for f in r.iter().filter(|x| x.entity_id.starts_with("file:")) {
        assert!(
            f.entity_id == "file:src/alpha.rs"
                && symbols.iter().all(|s| s.entity_id.contains("src/alpha.rs")),
            "companion file must be the containing file of a matched symbol: {r:?}"
        );
    }
    let r2 = svc.search(&SearchRequest::new("symbol:src/alpha.rs::alpha").mode(SearchMode::Exact));
    let symbols2: Vec<_> = r2
        .iter()
        .filter(|x| x.entity_id.starts_with("symbol:"))
        .collect();
    assert!(
        !symbols2.is_empty() && symbols2.iter().all(|x| x.entity_id.ends_with("::alpha")),
        "exact mode leaked uppercase into lowercase query: {r2:?}"
    );
}

#[test]
fn search_auto_falls_back_to_substring_for_symbol() {
    let obs = vec![Observation::new("rust", "src/gamma.rs#0:fn gamma_user").by("t")];
    let snap = build_snapshot(&obs, None, None);
    let svc = SearchService::new(&snap);
    // exact miss → substring hit.
    let r = svc.search(&SearchRequest::new("gamma_user"));
    assert!(
        r.iter().any(|x| x.entity_id.contains("gamma_user")),
        "{:?}",
        r
    );
}
