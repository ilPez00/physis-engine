//! Documentation must not drift from the code.
//!
//! Every number in these docs was hand-maintained, and every one of them had
//! drifted: the MCP tool count appeared as 61, 42 and 43 across four files;
//! the crate count as 19 and 20; the HUD tab count as 16 and 20. A number a
//! human maintains is a number that will be wrong again.
//!
//! So the counts are asserted here instead. If a tool is added or a crate is
//! removed, this fails and the docs get fixed as part of the same change.

use std::path::Path;

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    let p = root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Actual declared catalogue, including area-owned definitions and callable
/// deprecated aliases. A text scan of one file silently missed whole areas.
fn mcp_tool_count() -> usize {
    physis_mcp::tools::tools().len()
}

fn count_members(needle: &str) -> usize {
    let manifest = read("Cargo.toml");
    let members = manifest
        .split("members = [")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .unwrap_or_else(|| panic!("could not locate `members = [` in Cargo.toml"));
    members.lines().filter(|l| l.contains(needle)).count()
}

fn hud_tab_count() -> usize {
    let src = read("apps/physis-hud/src/app.rs");
    // `pub(crate) const TABS: [&str; 20] = [`
    let marker = "TABS: [&str; ";
    let at = src
        .find(marker)
        .unwrap_or_else(|| panic!("TABS declaration not found"));
    let rest = &src[at + marker.len()..];
    let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse().expect("tab count is numeric")
}

/// Assert a doc line mentions `expected` next to `label`, so a stale count is
/// caught wherever it appears.
fn assert_states(rel: &str, label: &str, expected: usize) {
    let text = read(rel);
    let hit = text
        .lines()
        .filter(|l| l.contains(label))
        .any(|l| l.contains(&expected.to_string()));
    assert!(
        hit,
        "{rel}: no line mentioning `{label}` also states `{expected}`. \
         Either the count changed or the doc is stale."
    );
}

#[test]
fn the_mcp_tool_count_in_the_docs_matches_the_catalogue() {
    let n = mcp_tool_count();
    assert!(n > 0, "tool scan found nothing — the parser needs updating");
    // `docs/MCP_SURFACE.md` and `docs/CLAIMS_REALITY_MATRIX.md` were added here
    // on 2026-10-05 because they were the two documents that carried a stale
    // count. Both were free to rot: 122b503 added `physis.observe` and bumped
    // the pin 61 -> 62, updating the four files listed here, and the pair below
    // kept saying 61 declared / 59 advertised. The invariant was green the whole
    // time, which is the failure mode this test exists to prevent: a check that
    // only covers the documents it already knew about.
    for rel in [
        "README.md",
        "AGENTS.md",
        "docs/STATUS.md",
        "docs/MCP_SURFACE.md",
        "docs/CLAIMS_REALITY_MATRIX.md",
    ] {
        assert_states(rel, "tools", n);
    }
    assert_states("PLAN.md", "MCP stdio/HTTP server", n);
}

#[test]
fn the_crate_count_in_the_docs_matches_the_workspace() {
    let crates = count_members("crates/");
    let apps = count_members("apps/");
    assert!(crates >= 20, "expected at least 20 crates, found {crates}");
    for rel in ["README.md", "ARCHITECTURE.md"] {
        let text = read(rel);
        assert!(
            text.contains(&format!("{crates} crates + {apps} apps")),
            "{rel}: expected `{crates} crates + {apps} apps`"
        );
    }
}

#[test]
fn the_hud_tab_count_in_the_docs_matches_the_code() {
    let n = hud_tab_count();
    assert!(n >= 20, "expected at least 20 tabs, found {n}");
    assert_states("docs/STATUS.md", "HUD (", n);
}

/// The public giveaway's README is the one document a stranger reads before
/// deciding whether to trust anything else here. It states counts, and this
/// file exists because every hand-maintained count in this repository was
/// wrong at least once. So the two numbers that would rot fastest are asserted
/// against the things that actually produce them.
#[test]
fn the_giveaway_readme_counts_match_the_corpus_and_the_hud() {
    let readme = read("physis-computer/README.md");
    let tour = read("physis-computer/docs/TOUR.md");

    // Count through the interview crate's own loader rather than a second
    // directory walk: if `.prim` discovery changes there, this count follows it
    // instead of disagreeing with the thing the README describes.
    let corpus = physis_interview::Corpus::load_for_tree(&root()).expect("corpus loads");
    let prims = corpus.len();
    assert!(
        prims > 100,
        "corpus loaded {prims} primitives — parser broken?"
    );
    for doc in [&readme, &tour] {
        assert!(
            doc.contains(&format!("{prims} primitive")),
            "physis-computer docs do not state the real primitive count ({prims})"
        );
    }

    let tabs = hud_tab_count();
    assert!(
        readme.contains(&format!("{tabs} panes")),
        "physis-computer README does not state the real pane count ({tabs})"
    );
}

/// The giveaway ships the corpus, because that is what makes `physis quiz`
/// work outside a Physis checkout. If the staging allowlist stops shipping it,
/// the README's central claim is false, so the two are asserted together.
#[test]
fn the_staging_script_ships_the_corpus_the_readme_promises() {
    let script = read("scripts/stage-physis-computer.sh");
    assert!(
        script.contains("\"corpus\""),
        "stage-physis-computer.sh no longer stages corpus/, but the README \
         promises 145 primitives are included"
    );
    // And the gate that keeps the engine private has to still be armed.
    assert!(
        script.contains("no engine source in the staged tree"),
        "the staged-tree IP gate was removed from stage-physis-computer.sh"
    );
}

#[test]
fn readme_does_not_claim_deletions_are_unimplemented() {
    // README said "file deletions do not yet emit tombstone observations"
    // while HALF_WIRED recorded the work complete on 2026-09-29. Both were
    // prose. `mutation_loop.rs` now runs the loop, so the claim is settled by
    // execution rather than by either document.
    let readme = read("README.md");
    assert!(
        !readme.contains("do not yet emit tombstone observations"),
        "README still claims deletion tombstones are unimplemented; \\
         mutation_loop.rs proves they ship"
    );
    assert!(
        readme.contains("mutation_loop.rs"),
        "README should point at the test that proves the claim"
    );
}

#[test]
fn docs_that_claim_a_loop_completes_point_at_a_test() {
    // A doc asserting a behaviour is only trustworthy if something executable
    // backs it. These are the load-bearing loop claims and the invariant that
    // covers each; if a file is renamed this fails rather than going stale.
    let cases = [("tests/invariants/mutation_loop.rs", read("README.md"))];
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    for (test_path, doc) in cases {
        assert!(
            base.join(test_path).exists(),
            "{test_path} is referenced but missing"
        );
        assert!(
            doc.contains(test_path),
            "README does not reference {test_path}"
        );
    }
}

#[test]
fn architecture_no_longer_claims_tombstones_are_unbuilt() {
    // This was factually wrong: tombstones shipped. Assert the correction stays.
    let text = read("ARCHITECTURE.md");
    assert!(
        !text.contains("Deleted-file tombstones remain the mutation-model gap"),
        "ARCHITECTURE.md still claims tombstones are unimplemented; they shipped"
    );
    assert!(
        text.contains("tombstone"),
        "ARCHITECTURE.md should describe how deletion is handled"
    );
}

#[test]
fn architecture_lists_the_crates_the_code_actually_has() {
    let text = read("ARCHITECTURE.md");
    // Crates that exist but were missing from the layer table entirely.
    for crate_name in ["physis-exec", "physis-license"] {
        assert!(
            text.contains(crate_name),
            "ARCHITECTURE.md omits {crate_name}, which is a real workspace member"
        );
    }
    // Roadmap markers on crates that are no longer speculative.
    assert!(
        !text.contains("physis-ontology(road)"),
        "physis-ontology is a real workspace member, not a roadmap item"
    );
}

/// The solve ladder shipped in v1.2.0, and its contract is
/// load-bearing: `--check` must stay repeatable (the ladder's evidence
/// is a list; collapsing it to a single String would silently drop
/// every check but the last), and every report must carry the
/// minimality score. The ten rungs and their parse arms are pinned
/// too, so a new rung cannot ship without its parser arm — a typo
/// must never become a weaker rung than the one named.
#[test]
fn the_solve_ladder_surface_stays_repeatable_and_scored() {
    let cli = read("apps/physis-cli/src/main.rs");
    let solve = read("crates/physis-task/src/solve.rs");

    assert!(
        cli.contains("checks: Vec<String>,"),
        "the solve command's --check is no longer a Vec; the ladder takes many checks"
    );
    assert!(
        solve.contains("pub delta_score: usize"),
        "SolveReport lost delta_score; the minimality signal would rot silently"
    );
    assert!(
        solve.contains("pub enum CheckLevel {"),
        "CheckLevel moved; the ladder's rung order needs re-pinning"
    );
    for level in [
        "Syntax",
        "Static",
        "Types",
        "Lint",
        "Tests",
        "Targeted",
        "Property",
        "Invariant",
        "Model",
        "Formal",
    ] {
        assert!(
            solve.contains(&format!("Self::{level},")),
            "CheckLevel::parse lost its `{level}` arm"
        );
    }
}

/// FEATURE_LEDGER.md's "Current state" line is hand-maintained and
/// summarizes docs/FEATURE_LEDGER.json, the machine source of truth.
/// The two must agree on every count, or the headline number rots.
/// The ledger understates what landed by design (INSPECTED rows whose
/// work arrived), but the totals are still derivable from the rows.
#[test]
fn the_feature_ledger_summary_line_matches_the_json_rows() {
    let json = read("docs/FEATURE_LEDGER.json");
    let rows = |status: &str| {
        json.lines()
            .filter(|l| l.contains(&format!("\"migration_status\": \"{status}\"")))
            .count()
    };
    // The one COMPLETE row carries a parenthesized scope
    // ("COMPLETE (P0.1-P1, ...)"); count by prefix so it cannot hide.
    let complete = json
        .lines()
        .filter(|l| l.contains("\"migration_status\": \"COMPLETE"))
        .count();
    let lost = json
        .lines()
        .filter(|l| l.contains("\"migration_status\": \"LOST"))
        .count();
    let counts = [
        (rows("INSPECTED"), "INSPECTED"),
        (rows("REIMPLEMENTED"), "REIMPLEMENTED"),
        (rows("RESEARCH_INDEXED"), "RESEARCH_INDEXED"),
        (rows("ADAPTED"), "ADAPTED"),
        (rows("EXPERIMENTAL"), "EXPERIMENTAL"),
        (complete, "COMPLETE"),
    ];
    let total: usize = counts.iter().map(|(n, _)| n).sum();
    assert!(total > 0, "no ledger rows parsed — the JSON format changed");

    let doc = read("docs/FEATURE_LEDGER.md");
    // The summary is a wrapped paragraph, not a single line: join
    // it before matching, or "3 RESEARCH_INDEXED" lives on the
    // next line and every count after the wrap reads as missing.
    let mut paragraph = String::new();
    let mut in_paragraph = false;
    for line in doc.lines() {
        if line.contains("Current state") && line.contains("rows):") {
            in_paragraph = true;
        }
        if in_paragraph {
            if line.trim().is_empty() {
                break;
            }
            paragraph.push_str(line.trim());
            paragraph.push(' ');
        }
    }
    assert!(
        !paragraph.is_empty(),
        "FEATURE_LEDGER.md lost its `Current state (… rows)` summary line"
    );
    let line = paragraph.as_str();
    assert!(
        line.contains(&format!("{total} rows")),
        "FEATURE_LEDGER.md says `{line}` but the JSON holds {total} rows"
    );
    for (n, status) in counts {
        assert!(
            line.contains(&format!("{n} {status}")),
            "FEATURE_LEDGER.md says `{line}` but the JSON holds {n} {status} rows"
        );
    }
    assert!(
        lost == 0 && line.contains("0 LOST"),
        "FEATURE_LEDGER.md says `{line}` but the JSON holds {lost} LOST rows; \
         a row may not resolve to LOST without explicit human approval"
    );
}

/// `tasks/todo.md` is the human task board and its checkboxes are the
/// bookkeeping. A card whose own status says the work landed — an
/// "Implemented in `<sha>`" status block, a "**FUR-01 landed**" line,
/// a "**FUR-03 done**" line, an "NAT-01 committed" line — must have
/// its checkbox ticked. An unticked card with a landed status is a
/// lie either way you read it. This caught 30 stale boxes on
/// 2026-10-07: L, NAT and FUR cards whose work had landed while
/// their checkboxes stayed open.
#[test]
fn todo_cards_whose_status_says_implemented_are_checked() {
    let text = read("tasks/todo.md");
    let lines: Vec<&str> = text.lines().collect();
    let triggers = ["implemented", "landed", "committed", "verified"];

    let word_hits = |line: &str| -> bool {
        let words: Vec<String> = line
            .split_whitespace()
            .map(|w| {
                w.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_ascii_lowercase()
            })
            .collect();
        triggers.iter().any(|t| words.iter().any(|w| w == t))
    };

    fn assert_section(id: &str, landed: bool, open: &[&str]) {
        if landed {
            assert!(
                open.is_empty(),
                "todo.md: {id}'s status says it landed, but {} box(es) stayed open, e.g.: {}",
                open.len(),
                open.first().copied().unwrap_or_default()
            );
        }
    }

    // Rule 1 — L-card sections (`## L07 — …`). The header names the
    // card and its Status block carries the verdict, so a trigger word
    // inside the Status block — not the proof prose, which may quote
    // the word without claiming completion — ticks every checkbox in
    // the section.
    let mut section: Option<&str> = None;
    let mut in_status = false;
    let mut landed = false;
    let mut open: Vec<&str> = Vec::new();
    for line in &lines {
        if line.starts_with("## ") {
            if let Some(id) = section {
                assert_section(id, landed, &open);
            }
            let head = line.trim_start_matches("## ");
            let id = head.split(" —").next().unwrap_or_default();
            section = if id.starts_with('L')
                && id.len() > 1
                && id.chars().skip(1).all(|c| c.is_ascii_alphanumeric())
            {
                Some(id)
            } else {
                None
            };
            in_status = false;
            landed = false;
            open.clear();
            continue;
        }
        if section.is_none() {
            continue;
        }
        if line.starts_with("Status") {
            in_status = true;
        } else if in_status && line.trim().is_empty() {
            in_status = false;
        }
        if in_status && word_hits(line) {
            landed = true;
        }
        if line.starts_with("- [ ]") {
            open.push(line);
        }
    }
    if let Some(id) = section {
        assert_section(id, landed, &open);
    }

    // Rule 2 — cards whose checkbox carries an id (`- [ ] FUR-01 …`).
    // Completion evidence is any line other than the checkbox's own:
    // the card's acceptance text may use these words without claiming
    // completion ("HUD beauty, verified rather than asserted"), so
    // outside lines only. The bold `**FUR-03 done**` convention counts
    // as evidence too.
    for (i, line) in lines.iter().enumerate() {
        let Some(id) = checkbox_id(line) else {
            continue;
        };
        if line.starts_with("- [x]") {
            continue;
        }
        let evidence = lines.iter().enumerate().any(|(j, other)| {
            i != j
                && other.contains(id)
                && (word_hits(other) || other.contains(&format!("**{id} done**")))
        });
        assert!(
            !evidence,
            "todo.md: {id} is named as landed by a status line, but its checkbox is open: {line}"
        );
    }
}

/// The id on a todo.md checkbox line, if it has the card shape
/// (`NAT-01`, `FUR-03`, `BIZ-02`). L-cards carry no id on their
/// checkboxes; rule 1 covers them by section instead.
fn checkbox_id(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("- [ ] ")?;
    let id = rest.split_whitespace().next()?;
    let mut parts = id.split('-');
    let prefix = parts.next()?;
    let suffix = parts.next()?;
    if parts.next().is_some()
        || prefix.is_empty()
        || !prefix.chars().all(|c| c.is_ascii_uppercase())
        || !suffix.chars().next().is_some_and(|c| c.is_ascii_digit())
        || !suffix
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
    {
        return None;
    }
    Some(id)
}

/// One version in the one document a stranger reads first. The root README
/// said 1.2.0 while the workspace shipped 1.8.3: nothing checked, so nothing
/// caught it. The workspace version is read from this test crate's own
/// package version, which inherits `[workspace.package].version`.
#[test]
fn the_readme_states_the_workspace_version() {
    let version = env!("CARGO_PKG_VERSION");
    let readme = read("README.md");
    assert!(
        readme.contains(&format!("Release version: **{version}**")),
        "README.md must state `Release version: **{version}**`"
    );
}
