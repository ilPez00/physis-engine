//! `physis package import|export` — cognitive packages (design:
//! `docs/plans/2026-12-07-cognitive-packages.md`).
//!
//! A package is a portable JSON bundle of the shipped primitives:
//! assumption sets (`assume` rows) and kind/scope declarations
//! (`declare` rows, plus optional per-declaration `usage` flags).
//! Import validates the whole manifest atomically (typed refusals
//! listed, nothing written on any refusal) and replays through the
//! existing row shapes tagged `package=<name>@<version>` with
//! source `cognitive-package`. Export reads those props back from
//! the snapshot. Packages are claims, never evidence: support,
//! admission, and lens semantics are unchanged by importing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use physis_config::env::Env;
use physis_kernel::observation::Observation;
use serde::Deserialize;

use crate::cmd_declare;

const SOURCE: &str = "cognitive-package";

/// Cognitive-package subcommands (clap wiring lives in `main.rs`).
#[derive(clap::Subcommand)]
pub enum PackageCmd {
    /// Import a cognitive-package manifest atomically: every item is
    /// validated first (set member seqs exist, declarations pass the
    /// declare gates); any refusal applies nothing. Rows land tagged
    /// `package=<name>@<version>`. Exit 2 on refusal.
    Import {
        file: PathBuf,
        /// Validate and report only; write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Export a previously imported package (latest version unless
    /// `--version` pins one) as a manifest JSON file. Read-only.
    Export {
        name: String,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        out: PathBuf,
    },
    /// List imported cognitive packages (name, versions, counts at
    /// the latest version). Read-only.
    List,
    /// Echo a package's manifest from the snapshot to stdout
    /// (latest version unless `--version` pins one). Read-only.
    Show {
        name: String,
        #[arg(long)]
        version: Option<String>,
    },
    /// Capability graph over imported packages: provided
    /// capability ids and any unresolved requires. Read-only.
    Caps,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    format: String,
    version: u64,
    name: String,
    package_version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    assumption_sets: Vec<ManifestSet>,
    #[serde(default)]
    declarations: Vec<ManifestDecl>,
    /// Capability ids this package provides (manifest v1 additive;
    /// absent = provides nothing, pre-caps manifests stay valid).
    #[serde(default)]
    provides: Vec<String>,
    /// Capability ids this package requires; import refuses when a
    /// requirement is provided by no held or incoming package.
    #[serde(default)]
    requires: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ManifestSet {
    name: String,
    #[serde(default)]
    members: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ManifestDecl {
    source: String,
    predicate: String,
    target: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    usage: BTreeMap<String, bool>,
    #[serde(default)]
    valid_from: Option<String>,
    #[serde(default)]
    valid_until: Option<String>,
    #[serde(default)]
    actor: Option<String>,
}

fn refuse(json: bool, title: &str, items: &[String]) -> ! {
    if json {
        println!(
            "{}",
            serde_json::json!({"state": "refused", "detail": title, "refusals": items})
        );
    } else {
        eprintln!("REFUSED: {title}");
        for item in items {
            eprintln!("  - {item}");
        }
    }
    std::process::exit(2);
}

fn ver_key(v: &str) -> Vec<u64> {
    v.split('.')
        .map(|p| p.trim().parse::<u64>().unwrap_or(0))
        .collect()
}

fn parse_member_seq(v: &serde_json::Value) -> Option<u64> {
    match v {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Normalize capability ids: trimmed, non-empty identifiers,
/// deduped + sorted. Invalid entries become import refusals.
fn norm_caps(ids: &[String], field: &str, refusals: &mut Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in ids {
        let id = raw.trim();
        if id.is_empty() || id.chars().any(char::is_whitespace) {
            refusals.push(format!("{field} capability id {raw:?} is invalid"));
            continue;
        }
        if !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    }
    out.sort();
    out
}

/// Capabilities provided by already-imported packages (from
/// `package-manifest` observations' `cap-provides` prop).
fn held_provides(snap: &physis_query::Snapshot) -> std::collections::BTreeSet<String> {
    let mut held = std::collections::BTreeSet::new();
    for obs in &snap.observations {
        if obs.props.get("kind").map(|p| p.as_str()) == Some("package-manifest") {
            if let Some(csv) = obs.props.get("cap-provides") {
                for cap in csv.split(',').filter(|s| !s.is_empty()) {
                    held.insert(cap.to_string());
                }
            }
        }
    }
    held
}

pub fn cmd_package_import(
    file: PathBuf,
    dry_run: bool,
    path: PathBuf,
    json: bool,
    env: &dyn Env,
) -> Result<()> {
    let raw = std::fs::read_to_string(&file)
        .with_context(|| format!("cannot read manifest {}", file.display()))?;
    let manifest: Manifest = match serde_json::from_str(&raw) {
        Ok(m) => m,
        Err(e) => refuse(json, &format!("invalid manifest: {e}"), &[]),
    };
    let name = manifest.name.trim().to_string();
    let version = manifest.package_version.trim().to_string();
    let mut refusals: Vec<String> = Vec::new();
    if manifest.format != "physis-cognitive-package" {
        refusals.push(format!(
            "format is {:?}, expected \"physis-cognitive-package\"",
            manifest.format
        ));
    }
    if manifest.version != 1 {
        refusals.push(format!(
            "version {} is not supported (expected 1)",
            manifest.version
        ));
    }
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        refusals.push(format!(
            "package name {:?} is empty or contains whitespace",
            manifest.name
        ));
    }
    if version.is_empty() || version.chars().any(char::is_whitespace) {
        refusals.push("package_version is empty or contains whitespace".to_string());
    }
    let tag = format!("{name}@{version}");

    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;

    // Capability resolution: every requirement must be provided by
    // an already-imported package or by this incoming manifest.
    let provides = norm_caps(&manifest.provides, "provides", &mut refusals);
    let requires = norm_caps(&manifest.requires, "requires", &mut refusals);
    {
        let held = held_provides(snap);
        for req in &requires {
            if !held.contains(req) && !provides.iter().any(|p| p == req) {
                refusals.push(format!(
                    "requires capability {req} which no held or incoming package provides"
                ));
            }
        }
    }

    let already = snap
        .observations
        .iter()
        .any(|o| o.props.get("package").map(|p| p.as_str()) == Some(tag.as_str()));
    if already {
        refusals.push(format!("{tag} already imported (re-import of the same version is refused; import a new version to supersede)"));
    }

    // Validate sets: members must be existing seqs; names unique.
    let mut sets: Vec<(String, Vec<u64>)> = Vec::new();
    let mut seen_sets: Vec<String> = Vec::new();
    for set in &manifest.assumption_sets {
        let sname = set.name.trim().to_string();
        if sname.is_empty() || sname.chars().any(char::is_whitespace) {
            refusals.push(format!("assumption set name {:?} is invalid", set.name));
            continue;
        }
        if seen_sets.contains(&sname) {
            refusals.push(format!(
                "assumption set {sname} declared twice in the manifest"
            ));
            continue;
        }
        seen_sets.push(sname.clone());
        let mut seqs: Vec<u64> = Vec::new();
        for member in &set.members {
            match parse_member_seq(member) {
                Some(seq) => {
                    if !snap.observations.iter().any(|o| o.seq == seq) {
                        refusals.push(format!(
                            "assumption set {sname}: member seq {seq} does not exist in this world"
                        ));
                    } else if !seqs.contains(&seq) {
                        seqs.push(seq);
                    }
                }
                None => refusals.push(format!(
                    "assumption set {sname}: member {member} is not a seq"
                )),
            }
        }
        sets.push((sname, seqs));
    }

    // Validate declarations through the declare verb's own gates.
    let mut decls: Vec<(cmd_declare::Declaration, BTreeMap<String, bool>)> = Vec::new();
    let mut seen_triples: Vec<(String, String, String)> = Vec::new();
    for md in &manifest.declarations {
        let d = match cmd_declare::validate(
            &md.source,
            &md.predicate,
            &md.target,
            md.valid_from.as_deref(),
            md.valid_until.as_deref(),
            md.actor.as_deref(),
            md.kind.as_deref(),
            md.scope.as_deref(),
        ) {
            Ok(d) => d,
            Err(detail) => {
                refusals.push(format!(
                    "{} {} {}: {detail}",
                    md.source, md.predicate, md.target
                ));
                continue;
            }
        };
        let triple = (
            d.source.clone(),
            d.predicate.as_str().to_string(),
            d.target.clone(),
        );
        if seen_triples.contains(&triple) {
            refusals.push(format!(
                "declaration {} {} {} listed twice",
                triple.0, triple.1, triple.2
            ));
            continue;
        }
        seen_triples.push(triple);
        if !d.predicate.allows_lane(&d.source, &d.target) {
            refusals.push(format!(
                "lane refusal: {} has no measured lane for {} -> {}",
                d.predicate.as_str(),
                d.source,
                d.target
            ));
            continue;
        }
        let dup = snap.edges.iter().any(|e| {
            e.source.0 == d.source && e.predicate == d.predicate && e.target.0 == d.target
        });
        if dup {
            refusals.push(format!(
                "already declared: {} {} {} already has an edge in this world",
                d.source,
                d.predicate.as_str(),
                d.target
            ));
            continue;
        }
        decls.push((d, md.usage.clone()));
    }

    if !refusals.is_empty() {
        refuse(
            json,
            &format!("import of {tag} refused ({})", refusals.len()),
            &refusals,
        );
    }

    if dry_run {
        if json {
            println!(
                "{}",
                serde_json::json!({"state": "dry-run", "package": tag, "sets": sets.len(), "declarations": decls.len()})
            );
        } else {
            println!("DRY-RUN {tag}: would apply {} assumption set(s), {} declaration(s); nothing written", sets.len(), decls.len());
        }
        return Ok(());
    }

    for (sname, seqs) in &sets {
        let normalized = seqs
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let obs = Observation::new(SOURCE, format!("assumption-set:{sname}"))
            .with_body(format!("assumption set {sname} (package {tag})"))
            .prop("members", normalized)
            .prop("kind", "assumption-set")
            .prop("package", tag.clone());
        physis_store::append_observation(&rt.paths, obs)
            .with_context(|| format!("cannot record assumption set {sname}"))?;
    }
    if !provides.is_empty() || !requires.is_empty() {
        let mut obs = Observation::new(SOURCE, format!("package-manifest:{tag}"))
            .with_body(format!("capability manifest (package {tag})"))
            .prop("kind", "package-manifest")
            .prop("package", tag.clone());
        if !provides.is_empty() {
            obs.props
                .insert("cap-provides".to_string(), provides.join(","));
        }
        if !requires.is_empty() {
            obs.props
                .insert("cap-requires".to_string(), requires.join(","));
        }
        physis_store::append_observation(&rt.paths, obs)
            .with_context(|| format!("cannot record capability manifest for {tag}"))?;
    }
    for (d, usage) in &decls {
        let mut obs = cmd_declare::observation(d);
        obs.source = physis_kernel::observation::ObservationSource(SOURCE.to_string());
        obs.produced_by = Some("physis package import".to_string());
        obs.props.insert("package".to_string(), tag.clone());
        for (k, v) in usage {
            obs.props.insert(format!("usage-{k}"), v.to_string());
        }
        physis_store::append_observation(&rt.paths, obs)
            .with_context(|| format!("cannot record declaration for package {tag}"))?;
    }

    if json {
        println!(
            "{}",
            serde_json::json!({"state": "imported", "package": tag, "sets": sets.len(), "declarations": decls.len(), "description": manifest.description})
        );
    } else {
        println!(
            "IMPORTED {tag}: {} assumption set(s), {} declaration(s) applied",
            sets.len(),
            decls.len()
        );
    }
    Ok(())
}

fn versions_of(snap: &physis_query::Snapshot, name: &str) -> Vec<String> {
    let prefix = format!("{}@", name.trim());
    let mut versions: Vec<String> = Vec::new();
    for obs in &snap.observations {
        if let Some(tag) = obs.props.get("package") {
            if let Some(v) = tag.strip_prefix(&prefix) {
                if !versions.iter().any(|x| x == v) {
                    versions.push(v.to_string());
                }
            }
        }
    }
    versions
}

fn collect_manifest(
    snap: &physis_query::Snapshot,
    tag: &str,
    name: &str,
    chosen: &str,
) -> serde_json::Value {
    let mut sets_json: Vec<serde_json::Value> = Vec::new();
    let mut decls_json: Vec<serde_json::Value> = Vec::new();
    for obs in &snap.observations {
        if obs.props.get("package").map(|p| p.as_str()) != Some(tag) {
            continue;
        }
        if let Some(sname) = obs.subject.strip_prefix("assumption-set:") {
            let members: Vec<serde_json::Value> = obs
                .props
                .get("members")
                .map(|csv| {
                    csv.split(',')
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| serde_json::Value::String(s.trim().to_string()))
                        .collect()
                })
                .unwrap_or_default();
            sets_json.push(serde_json::json!({"name": sname, "members": members}));
        } else if obs.subject.starts_with("rel|") {
            let parts: Vec<&str> = obs.subject.split('|').collect();
            if parts.len() != 4 {
                continue;
            }
            let mut entry = serde_json::json!({
                "source": parts[2],
                "predicate": parts[1],
                "target": parts[3],
            });
            if let Some(kind) = obs.props.get("decl-kind") {
                entry["kind"] = serde_json::Value::String(kind.clone());
            }
            if let Some(scope) = obs.props.get("scope") {
                entry["scope"] = serde_json::Value::String(scope.clone());
            }
            if let Some(actor) = obs.props.get("actor") {
                entry["actor"] = serde_json::Value::String(actor.clone());
            }
            let mut usage = serde_json::Map::new();
            for (k, v) in &obs.props {
                if let Some(flag) = k.strip_prefix("usage-") {
                    let val = match v.as_str() {
                        "true" => serde_json::Value::Bool(true),
                        "false" => serde_json::Value::Bool(false),
                        other => serde_json::Value::String(other.to_string()),
                    };
                    usage.insert(flag.to_string(), val);
                }
            }
            if !usage.is_empty() {
                entry["usage"] = serde_json::Value::Object(usage);
            }
            if !obs.body.trim().is_empty() {
                if let Ok(body) =
                    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&obs.body)
                {
                    for key in ["valid_from", "valid_until"] {
                        if let Some(v) = body.get(key) {
                            entry[key] = v.clone();
                        }
                    }
                }
            }
            decls_json.push(entry);
        }
    }
    // Latest set row per name wins (supersession), matching the fold.
    let mut set_by_name: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for s in sets_json {
        set_by_name.insert(s["name"].as_str().unwrap_or("").to_string(), s);
    }
    // Capability manifest row (latest wins), round-tripped when held.
    let mut caps: Option<serde_json::Value> = None;
    for obs in &snap.observations {
        if obs.props.get("kind").map(|p| p.as_str()) == Some("package-manifest")
            && obs.props.get("package").map(|p| p.as_str()) == Some(tag)
        {
            let mut entry = serde_json::Map::new();
            for (prop, field) in [("cap-provides", "provides"), ("cap-requires", "requires")] {
                if let Some(csv) = obs.props.get(prop) {
                    let ids: Vec<serde_json::Value> = csv
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| serde_json::Value::String(s.to_string()))
                        .collect();
                    entry.insert(field.to_string(), serde_json::Value::Array(ids));
                }
            }
            caps = Some(serde_json::Value::Object(entry));
        }
    }
    let mut out = serde_json::json!({
        "format": "physis-cognitive-package",
        "version": 1,
        "name": name.trim(),
        "package_version": chosen,
        "assumption_sets": set_by_name.values().cloned().collect::<Vec<_>>(),
        "declarations": decls_json,
    });
    if let Some(caps) = caps {
        if let (Some(obj), Some(c)) = (out.as_object_mut(), caps.as_object()) {
            for (k, v) in c {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

pub fn cmd_package_export(
    name: String,
    version: Option<String>,
    out: PathBuf,
    path: PathBuf,
    json_flag: bool,
    env: &dyn Env,
) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;
    let versions = versions_of(snap, &name);
    if versions.is_empty() {
        refuse(
            json_flag,
            &format!("no package named {name} in this world"),
            &[],
        );
    }
    let chosen = match version {
        Some(v) => {
            if !versions.contains(&v) {
                refuse(
                    json_flag,
                    &format!(
                        "package {name} has no version {v} (have {})",
                        versions.join(", ")
                    ),
                    &[],
                );
            }
            v
        }
        None => versions
            .iter()
            .max_by(|a, b| ver_key(a).cmp(&ver_key(b)))
            .expect("versions non-empty")
            .clone(),
    };
    let tag = format!("{}@{}", name.trim(), chosen);

    let manifest = collect_manifest(snap, &tag, &name, &chosen);
    let text = serde_json::to_string_pretty(&manifest)?;
    std::fs::write(&out, text)
        .with_context(|| format!("cannot write export to {}", out.display()))?;
    if json_flag {
        println!(
            "{}",
            serde_json::json!({"state": "exported", "package": tag, "out": out.display().to_string()})
        );
    } else {
        println!("EXPORTED {tag} -> {}", out.display());
    }
    Ok(())
}

/// `physis package list` — imported packages grouped by name, counts
/// at the latest version. Read-only.
pub fn cmd_package_list(path: PathBuf, json: bool, env: &dyn Env) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;
    struct Counts {
        sets: BTreeSet<String>,
        decls: usize,
        min: u64,
        max: u64,
    }
    let mut by_name: BTreeMap<String, BTreeMap<String, Counts>> = BTreeMap::new();
    for obs in &snap.observations {
        let Some(tag) = obs.props.get("package") else {
            continue;
        };
        let Some((name, ver)) = tag.rsplit_once('@') else {
            continue;
        };
        let c = by_name
            .entry(name.to_string())
            .or_default()
            .entry(ver.to_string())
            .or_insert(Counts {
                sets: BTreeSet::new(),
                decls: 0,
                min: u64::MAX,
                max: 0,
            });
        if let Some(sname) = obs.subject.strip_prefix("assumption-set:") {
            c.sets.insert(sname.to_string());
        } else if obs.subject.starts_with("rel|") {
            c.decls += 1;
        }
        c.min = c.min.min(obs.seq);
        c.max = c.max.max(obs.seq);
    }
    let mut entries: Vec<serde_json::Value> = Vec::new();
    for (name, versions) in &by_name {
        let latest = versions
            .keys()
            .max_by(|a, b| ver_key(a).cmp(&ver_key(b)))
            .expect("non-empty");
        let c = &versions[latest];
        let mut sorted: Vec<String> = versions.keys().cloned().collect();
        sorted.sort_by(|a, b| ver_key(a).cmp(&ver_key(b)));
        entries.push(serde_json::json!({
            "name": name,
            "latest": latest,
            "versions": sorted,
            "sets": c.sets.len(),
            "declarations": c.decls,
            "seqs": [c.min, c.max],
        }));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"packages": entries}))?
        );
    } else if entries.is_empty() {
        println!("no cognitive packages imported");
    } else {
        for e in &entries {
            println!(
                "{}@{} sets={} declarations={} seqs={}..{} versions={}",
                e["name"].as_str().unwrap_or(""),
                e["latest"].as_str().unwrap_or(""),
                e["sets"],
                e["declarations"],
                e["seqs"][0],
                e["seqs"][1],
                e["versions"]
                    .as_array()
                    .map(|a| a
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default(),
            );
        }
    }
    Ok(())
}

/// `physis package show <name>` — manifest echo from the snapshot.
/// Read-only; unknown name/version refuses (exit 2).
pub fn cmd_package_show(
    name: String,
    version: Option<String>,
    path: PathBuf,
    json_flag: bool,
    env: &dyn Env,
) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;
    let versions = versions_of(snap, &name);
    if versions.is_empty() {
        refuse(
            json_flag,
            &format!("no package named {name} in this world"),
            &[],
        );
    }
    let chosen = match version {
        Some(v) => {
            if !versions.contains(&v) {
                refuse(
                    json_flag,
                    &format!(
                        "package {name} has no version {v} (have {})",
                        versions.join(", ")
                    ),
                    &[],
                );
            }
            v
        }
        None => versions
            .iter()
            .max_by(|a, b| ver_key(a).cmp(&ver_key(b)))
            .expect("versions non-empty")
            .clone(),
    };
    let tag = format!("{}@{}", name.trim(), chosen);
    let manifest = collect_manifest(snap, &tag, &name, &chosen);
    println!("{}", serde_json::to_string_pretty(&manifest)?);
    Ok(())
}

/// `physis package caps` — capability graph over imported
/// packages: provided ids (with offering tags) and unresolved
/// requires. Read-only; claims never promoted by listing.
pub fn cmd_package_caps(path: PathBuf, json: bool, env: &dyn Env) -> Result<()> {
    let rt = physis_runtime::Runtime::load_with_env(&path, env)?;
    let snap = &rt.snap;
    let mut provided: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut required: Vec<(String, String)> = Vec::new();
    for obs in &snap.observations {
        if obs.props.get("kind").map(|p| p.as_str()) != Some("package-manifest") {
            continue;
        }
        let Some(tag) = obs.props.get("package") else {
            continue;
        };
        if let Some(csv) = obs.props.get("cap-provides") {
            for cap in csv.split(',').filter(|s| !s.is_empty()) {
                let tags = provided.entry(cap.to_string()).or_default();
                if !tags.iter().any(|t| t == tag) {
                    tags.push(tag.clone());
                }
            }
        }
        if let Some(csv) = obs.props.get("cap-requires") {
            for cap in csv.split(',').filter(|s| !s.is_empty()) {
                required.push((cap.to_string(), tag.clone()));
            }
        }
    }
    let unresolved: Vec<&(String, String)> = required
        .iter()
        .filter(|(cap, _)| !provided.contains_key(cap))
        .collect();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "provided": provided.iter().map(|(cap, tags)| serde_json::json!({"capability": cap, "packages": tags})).collect::<Vec<_>>(),
                "unresolved": unresolved.iter().map(|(cap, tag)| serde_json::json!({"capability": cap, "required_by": tag})).collect::<Vec<_>>(),
            })
        );
    } else {
        for (cap, tags) in &provided {
            println!("cap {cap}: provided by {}", tags.join(", "));
        }
        for (cap, tag) in &unresolved {
            println!("UNRESOLVED {cap}: required by {tag}");
        }
        println!(
            "{} provided, {} unresolved",
            provided.len(),
            unresolved.len()
        );
    }
    Ok(())
}
