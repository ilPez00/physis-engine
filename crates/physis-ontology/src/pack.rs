//! `physis-pack@1` loader: a domain contract as data, hash-pinned at load.
//!
//! The pack is the unit a human approves (entities, relations, props, boundary
//! examples, thresholds, adapter column map). The file's sha256 is returned with
//! the ontology so every ingested observation can cite the exact contract.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::Ontology;

#[derive(Debug, Clone, Deserialize)]
pub struct PackFile {
    pub format: String,
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub entities: Vec<PackEntity>,
    #[serde(default)]
    pub relations: Vec<PackRelation>,
    /// Producer entity kind -> declared entity id. Empty = no mapping declared
    /// (the pack is provenance only).
    #[serde(default)]
    pub kinds: BTreeMap<String, String>,
    #[serde(default)]
    pub thresholds: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub columns: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackEntity {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub props: Vec<String>,
    #[serde(default)]
    pub boundary_examples: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackRelation {
    pub id: String,
    pub name: String,
    pub from: String,
    pub to: String,
    #[serde(default = "default_cardinality")]
    pub cardinality: String,
    #[serde(default)]
    pub boundary_examples: Vec<String>,
}

fn default_cardinality() -> String {
    "n".to_string()
}

#[derive(Debug, Clone)]
pub struct LoadedPack {
    pub ontology: Ontology,
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub columns: BTreeMap<String, String>,
    pub thresholds: BTreeMap<String, serde_json::Value>,
    pub kinds: BTreeMap<String, String>,
}

/// Load and validate a `physis-pack@1` file. Refuses an unknown format by name
/// and any schema defect `Ontology::problems` reports; a partial contract is
/// never returned.
pub fn load_pack(path: &Path) -> Result<LoadedPack, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).map_err(|e| format!("pack {}: {e}", path.display()))?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let file: PackFile = serde_json::from_slice(&bytes)
        .map_err(|e| format!("pack {} is not valid JSON: {e}", path.display()))?;
    if file.format != "physis-pack@1" {
        return Err(format!(
            "pack {}: unsupported format {:?} (expected physis-pack@1)",
            path.display(),
            file.format
        ));
    }
    if file.id.is_empty() {
        return Err(format!("pack {}: id is required", path.display()));
    }
    let mut ontology = Ontology::new(format!("physis-pack:{}", file.id));
    for e in &file.entities {
        ontology = ontology.entity(e.id.clone(), e.name.clone(), e.props.clone(), "entity");
    }
    for r in &file.relations {
        ontology = ontology.relation(
            r.id.clone(),
            r.name.clone(),
            r.from.clone(),
            r.to.clone(),
            r.cardinality.clone(),
        );
    }
    let ontology = ontology.finalize();
    // A kind mapped to an entity the pack does not declare is a contract that
    // cannot be satisfied; refuse it by name rather than accept a dead mapping.
    for (kind, entity) in &file.kinds {
        if !ontology.entities.contains_key(entity) {
            return Err(format!(
                "pack {}: kind {kind:?} maps to {entity:?}, which the pack does not declare",
                path.display()
            ));
        }
    }
    let problems = ontology.problems();
    if !problems.is_empty() {
        return Err(format!(
            "pack {} has {} schema problem(s), first: {}",
            path.display(),
            problems.len(),
            problems[0]
        ));
    }
    Ok(LoadedPack {
        ontology,
        id: file.id,
        version: file.version,
        sha256,
        columns: file.columns,
        thresholds: file.thresholds,
        kinds: file.kinds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_pack_loads_and_is_hash_pinned() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/distribution-example.json");
        let pack = load_pack(&path).expect("example pack must load");
        assert_eq!(pack.id, "eglo-veneto");
        assert_eq!(pack.sha256.len(), 64);
        assert!(pack.ontology.entities.contains_key("dist:store"));
        assert!(pack.columns.contains_key("store_id"));
        assert_eq!(
            pack.kinds.get("store").map(String::as_str),
            Some("dist:store")
        );
    }

    #[test]
    fn unknown_format_is_refused_by_name() {
        let dir = std::env::temp_dir().join(format!("physis-pack-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bad.json");
        std::fs::write(
            &p,
            r#"{"format":"x@9","id":"bad","entities":[],"relations":[]}"#,
        )
        .unwrap();
        let err = load_pack(&p).unwrap_err();
        assert!(err.contains("unsupported format"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kind_mapping_to_undeclared_entity_is_refused_by_name() {
        let dir = std::env::temp_dir().join(format!("physis-pack-kinds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("kinds.json");
        std::fs::write(
            &p,
            r#"{"format":"physis-pack@1","id":"k","version":"1","entities":[],
                "relations":[],"kinds":{"store":"dist:store"}}"#,
        )
        .unwrap();
        let err = load_pack(&p).unwrap_err();
        assert!(err.contains("kind \"store\" maps to"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
