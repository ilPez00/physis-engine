//! Validated ontology publication through the existing Act transaction path.
//! This persists schema definitions, not classification-rule changes.

use anyhow::Context;
use physis_kernel::Observation;
pub use physis_ontology::{studio::StudioSession, Ontology};
use serde::Serialize;

use crate::Runtime;

const PATH: &str = ".physis/ontology.json";
const MAX_SCHEMA_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct OntologyPromotion {
    pub action_id: String,
    pub before_hash: String,
    pub after_hash: String,
    pub verified: bool,
}

impl Runtime {
    /// Promote only against the exact expected live schema. Preview and execute
    /// use Act's guarded target identity, so a concurrent disk edit is refused.
    pub fn promote_ontology(
        &self,
        draft: &Ontology,
        expected_hash: &str,
    ) -> anyhow::Result<OntologyPromotion> {
        let mut session = StudioSession {
            ontology: draft.clone(),
            previous: None,
            is_draft: false,
            validation_errors: vec![],
            validation_warnings: vec![],
            includes_legacy_grid: false,
            comparison_lines: vec![],
        };
        session.validate();
        anyhow::ensure!(
            session.validation_errors.is_empty(),
            "invalid ontology: {}",
            session.validation_errors.join("; ")
        );
        let draft = draft.clone().finalize();
        let content = serde_json::to_string_pretty(&draft)?;
        anyhow::ensure!(
            content.len() <= MAX_SCHEMA_BYTES,
            "ontology exceeds 1 MiB budget"
        );
        let engine = physis_act::ActEngine::new(&self.tree);
        let preview = engine.preview(&physis_act::Op::WriteFile {
            path: PATH.into(),
            content,
        })?;
        anyhow::ensure!(
            preview.ok(),
            "ontology preview refused: {}",
            preview.blockers.join("; ")
        );
        let entry = preview
            .entries
            .first()
            .context("ontology preview has no target")?;
        let before = if entry.exists {
            // Act has already refused symlink targets. It checks the pinned
            // identity again immediately before mutation.
            let file =
                std::fs::File::open(self.tree.join(PATH)).context("cannot read live ontology")?;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(file, (MAX_SCHEMA_BYTES + 1) as u64),
                &mut bytes,
            )?;
            anyhow::ensure!(
                bytes.len() <= MAX_SCHEMA_BYTES,
                "live ontology exceeds 1 MiB budget"
            );
            serde_json::from_slice::<Ontology>(&bytes)
                .context("live ontology is invalid; refusing overwrite")?
                .finalize()
        } else {
            Ontology::canonical()
        };
        anyhow::ensure!(
            before.hash == expected_hash,
            "live ontology changed since draft was opened"
        );
        let receipt = engine.execute_preview(&preview, false, None)?;
        let id = receipt.transaction.id.clone();
        anyhow::ensure!(
            receipt.verified,
            "PARTIAL: ontology action {id} was not verified"
        );
        physis_store::append_observation(&self.paths, Observation::new("ontology", "ontology:promotion")
            .with_body(serde_json::json!({"action_id":id,"before_hash":before.hash,"after_hash":draft.hash}).to_string())
            .by("runtime:ontology-promotion"))
            .with_context(|| format!("PARTIAL: ontology action {id} succeeded but observation append failed"))?;
        Ok(OntologyPromotion {
            action_id: id,
            before_hash: before.hash,
            after_hash: draft.hash,
            verified: true,
        })
    }

    /// Rollback only a recorded ontology write; Act enforces its post-state guard.
    pub fn rollback_ontology(&self, action_id: &str) -> anyhow::Result<physis_act::Transaction> {
        let (observations, truncated) = physis_store::load_observations(&self.paths.observations());
        anyhow::ensure!(
            !truncated,
            "ontology promotion history is truncated; rollback refused"
        );
        let recorded = observations.iter().any(|observation| {
            observation.source.0 == "ontology"
                && observation.subject == "ontology:promotion"
                && serde_json::from_str::<serde_json::Value>(&observation.body)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("action_id")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                    })
                    .as_deref()
                    == Some(action_id)
        });
        anyhow::ensure!(recorded, "no recorded ontology promotion for this action");
        let engine = physis_act::ActEngine::new(&self.tree);
        let history = engine.history()?;
        let target = history
            .iter()
            .find(|tx| tx.id == action_id)
            .context("ontology action not found")?;
        anyhow::ensure!(
            matches!(&target.op, physis_act::Op::WriteFile { path, .. } if path == PATH),
            "action is not an ontology promotion"
        );
        // `undo` returns the original transaction; the reversal is the
        // separate append-only history entry identified by `undo_of`.
        engine.undo(Some(action_id))?;
        let undo = engine
            .history()?
            .into_iter()
            .find(|tx| tx.undo_of.as_deref() == Some(action_id))
            .context("PARTIAL: ontology was reversed but reversal receipt is missing")?;
        let id = undo.id.clone();
        physis_store::append_observation(
            &self.paths,
            Observation::new("ontology", "ontology:rollback")
                .with_body(serde_json::json!({"action_id":id,"undo_of":action_id}).to_string())
                .by("runtime:ontology-rollback"),
        )
        .with_context(|| {
            format!(
                "PARTIAL: ontology rollback action {id} succeeded but observation append failed"
            )
        })?;
        Ok(undo)
    }
}
