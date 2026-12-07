//! `physis fixture` — failed runs as replayable cases.
//!
//! A fixture is what `solve` writes when a run does not succeed: the recipe it
//! stated (act + ladder) and the verdict the ladder derived. `replay` re-runs
//! that recipe in a fresh worktree and says whether the failure still happens.
//! Nothing here re-authors the case — a replay that had to guess at the act
//! would be testing the guess, not the failure.

use std::path::{Path, PathBuf};

use crate::render::emit;

#[derive(clap::Subcommand)]
pub enum FixtureCmd {
    /// List recorded failures, newest first, one row per distinct recipe.
    List {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only cases whose target is exactly this path.
        #[arg(long)]
        target: Option<String>,
    },
    /// Show one recorded failure: its recipe, its expected verdict and how
    /// often it has been recorded.
    Show {
        /// The fixture id, with or without the `fixture:` prefix.
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Re-run a recorded case and report whether the failure reproduces.
    Replay {
        /// The fixture id, with or without the `fixture:` prefix.
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

pub fn cmd_fixture(cmd: FixtureCmd, json: bool) -> anyhow::Result<()> {
    match cmd {
        FixtureCmd::List {
            path,
            limit,
            target,
        } => {
            let mut cases = load_cases(&path);
            if let Some(t) = target {
                cases.retain(|c| c.fixture.constraint.target == t);
            }
            cases.sort_by_key(|c| c.fixture.recorded_ms);
            cases.reverse();
            cases.truncate(limit);
            let rows: Vec<String> = cases
                .iter()
                .map(|c| {
                    format!(
                        "fixture:{}  {}  x{}  expected={:?}/{}  target={}  rev={}\n",
                        c.fixture.id,
                        c.fixture.constraint.intent,
                        c.times,
                        c.fixture.expected_verdict,
                        or_dash(&c.fixture.expected_check),
                        c.fixture.constraint.target,
                        c.fixture.revision,
                    )
                })
                .collect();
            let text = if rows.is_empty() {
                "no fixtures recorded (a fixture is written when a solve run does not succeed)\n"
                    .to_string()
            } else {
                rows.concat()
            };
            let payload: Vec<serde_json::Value> = cases
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "id": c.fixture.id,
                        "intent": c.fixture.constraint.intent,
                        "target": c.fixture.constraint.target,
                        "expected_verdict": c.fixture.expected_verdict,
                        "expected_check": c.fixture.expected_check,
                        "revision": c.fixture.revision,
                        "trace_id": c.fixture.trace_id,
                        "times": c.times,
                    })
                })
                .collect();
            emit(json, &payload, &text);
        }
        FixtureCmd::Show { id, path } => {
            let case = newest(&path, &id)?;
            let c = &case.fixture;
            let mut text = format!(
                "fixture:{}\n  intent:  {}\n  target:  {}\n  desired: {}\n  act:     {}\n  recorded {}x, at revision {}\n  expected: {:?} / {}\n  trace:   {}\n  ladder:\n",
                c.id,
                c.constraint.intent,
                c.constraint.target,
                c.constraint.desired_state,
                c.constraint.execute.join(" "),
                case.times,
                c.revision,
                c.expected_verdict,
                or_dash(&c.expected_check),
                c.trace_id,
            );
            for k in &c.constraint.checks {
                text.push_str(&format!(
                    "    [{}] {} -> {}\n",
                    k.level,
                    k.name,
                    k.command.join(" ")
                ));
            }
            emit(json, c, &text);
        }
        FixtureCmd::Replay { id, path } => {
            let case = newest(&path, &id)?;
            let rt = physis_runtime::Runtime::load(&path).map_err(|e| {
                anyhow::anyhow!(
                    "cannot open {} to replay (the case needs the tree it was recorded from): {e}",
                    path.display()
                )
            })?;
            let engine = physis_query::QueryEngine::new(&rt.snap);
            let out = physis_task::fixture::replay(&case.fixture, &path, &engine)?;
            let text = format!(
                "fixture:{}  {}\n  expected: {:?} / {}\n  actual:   {:?} / {}\n  replay trace: {}\n  replay wall: {} ms\n",
                case.fixture.id,
                out.label(),
                out.expected_verdict,
                or_dash(&out.expected_check),
                out.actual_verdict,
                or_dash(&out.actual_check),
                out.trace_id,
                out.elapsed_ms,
            );
            let payload = serde_json::json!({
                "id": case.fixture.id,
                "reproduced": out.reproduced(),
                "expected_verdict": out.expected_verdict,
                "expected_check": out.expected_check,
                "actual_verdict": out.actual_verdict,
                "actual_check": out.actual_check,
                "trace_id": out.trace_id,
                "elapsed_ms": out.elapsed_ms,
            });
            emit(json, &payload, &text);
        }
    }
    Ok(())
}

/// Newest fixture for `id`, with the count of how often that recipe failed.
fn newest(tree: &Path, id: &str) -> anyhow::Result<physis_task::fixture::FixtureCase> {
    physis_task::fixture::find(&observations(tree), id)
        .ok_or_else(|| anyhow::anyhow!("no fixture `{id}` in {}", tree.display()))
}

fn load_cases(tree: &Path) -> Vec<physis_task::fixture::FixtureCase> {
    physis_task::fixture::cases(&observations(tree))
}

fn observations(tree: &Path) -> Vec<physis_kernel::Observation> {
    let paths = physis_store::StorePaths::for_tree(tree);
    physis_store::load_observations(&paths.observations()).0
}

/// An empty expected label means "no check produced one" — print that as a
/// dash rather than as nothing, so a blank column is never mistaken for a
/// missing row.
fn or_dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}
