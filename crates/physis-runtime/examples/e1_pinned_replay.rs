//! Operator-run E1 engine control. Requires the frozen Git object, not a
//! provider. Normal workspace tests need not fetch extra history for it.

use std::path::Path;
use std::process::Command;

use physis_cognition::reflex::{
    compile_from_resolution, Abstain, Action, Case, Expected, Query, QueryKind, ReflexTree,
    ReplayOutcome, ResolutionRecord, WorldView,
};
use physis_config::env::MapEnv;
use physis_runtime::{reflex_world::SnapshotWorld, Runtime};

const BASE: &str = "ee4efbc3b0f8463cfd9b8f41696a79ffbb6d3bb2";
const FILE: &str = "crates/physis-runtime/src/reflex_world.rs";
const SYMBOL: &str = "SymbolIndex";

fn main() -> anyhow::Result<()> {
    let out = std::env::args_os()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: e1_pinned_replay <new-receipt-dir>"))?;
    let out = Path::new(&out);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = |args: &[&str]| -> anyhow::Result<Vec<u8>> {
        let output = Command::new("git").current_dir(&repo).args(args).output()?;
        anyhow::ensure!(
            output.status.success(),
            "frozen Git input unavailable: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output.stdout)
    };
    let source = git(&["show", &format!("{BASE}:{FILE}")])?;
    let reference = git(&[
        "grep",
        "-l",
        "^pub struct SymbolIndex {",
        BASE,
        "--",
        "*.rs",
    ])?;
    let expected = format!("{FILE}\n");
    assert_eq!(reference, format!("{BASE}:{expected}").into_bytes());

    let tree = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let file = tree.path().join(FILE);
    std::fs::create_dir_all(file.parent().unwrap())?;
    std::fs::write(&file, &source)?;
    let env = MapEnv::new().with("PHYSIS_STORE_DIR", store.path().to_str().unwrap());
    let observe = || -> anyhow::Result<SnapshotWorld> {
        let (rt, _) = Runtime::observe_with_env(tree.path(), &Default::default(), &env)?;
        Ok(SnapshotWorld::of(&rt))
    };
    let world = observe()?;
    let query = Query::new(QueryKind::ResolveSymbol, SYMBOL.to_string());
    let training_value = world.file_for_symbol(SYMBOL).expect("symbol observed");
    let record = ResolutionRecord {
        query: query.clone(),
        value: training_value.clone(),
        world_revision: world.revision(),
        action: Action::ResolveSymbolToFile {
            symbol: SYMBOL.into(),
        },
    };
    let mut reflex = ReflexTree::new();
    reflex
        .promote(
            compile_from_resolution(&record, "E1 pinned replay engine control")
                .map_err(|failure| anyhow::anyhow!("compile refused: {failure:?}"))?,
            &[Case {
                query: query.clone(),
                expected: Expected::Value(training_value),
            }],
            &world,
        )
        .map_err(|failure| anyhow::anyhow!("promotion refused: {failure:?}"))?;
    let ReplayOutcome::Solved {
        value,
        procedure_id,
        procedure_version,
    } = reflex.try_replay_recorded(&query, &world)
    else {
        anyhow::bail!("pinned symbol did not solve");
    };
    let answer = format!("{value}\n");
    assert_eq!(answer, expected);
    let receipt = reflex.receipts().back().expect("solved receipt").clone();
    assert_eq!(receipt.procedure_id, procedure_id);
    assert_eq!(receipt.procedure_version, procedure_version);
    assert_eq!(receipt.world_revision, world.revision());
    assert!(receipt.world_revision.is_some());
    assert_eq!(receipt.matched_trigger, "ResolveSymbol:SymbolIndex");
    assert_eq!(receipt.abstain, None);
    assert_eq!(receipt.model_calls, 0);

    let miss = Query::new(QueryKind::ResolveSymbol, "AbsentE1Symbol".to_string());
    assert!(matches!(
        reflex.try_replay_recorded(&miss, &world),
        ReplayOutcome::Abstained {
            reason: Abstain::TriggerMiss,
            ..
        }
    ));
    std::fs::write(
        &file,
        [source, b"\n// E1 stale subject control\n".to_vec()].concat(),
    )?;
    let changed = observe()?;
    assert!(matches!(
        reflex.try_replay_recorded(&query, &changed),
        ReplayOutcome::Abstained {
            reason: Abstain::RevisionChanged { .. },
            ..
        }
    ));

    // Refuse an existing output directory rather than overwriting a run.
    std::fs::create_dir(out)?;
    std::fs::write(out.join("expected.txt"), expected)?;
    std::fs::write(out.join("replay.txt"), answer)?;
    std::fs::write(
        out.join("receipt.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "verdict": "PASS",
            "scope": "provider-free engine control only",
            "base": BASE,
            "procedure_id": receipt.procedure_id,
            "procedure_version": receipt.procedure_version,
            "world_revision": receipt.world_revision,
            "matched_trigger": receipt.matched_trigger,
            "model_calls": receipt.model_calls,
            "controls": ["TriggerMiss", "RevisionChanged"],
            "n2_session": null
        }))?,
    )?;
    println!(
        "Pinned engine replay PASS; N2 is not measured. {}",
        out.display()
    );
    Ok(())
}
