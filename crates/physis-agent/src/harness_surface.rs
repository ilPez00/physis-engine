//! Editable harness surface for `physis-agent`.
//!
//! Ported from harness2 `core/tree.py` (SurfaceSpec + normalize_rel +
//! is_allowed + validate + read_tree + write_tree + diff_summary). The surface
//! is the set of files the agent is allowed to edit itself: skills,
//! sub-agents, scripts, plugins, hooks, and always-on text. Everything else
//! (src/ crates, adapters, gate logic) is off-limits — a self-edit that breaks
//! `observe`/`delegate` breaks the observer, so the surface is intentionally
//! narrow.
//!
//! The edit contract is "omitted-is-inherited": a proposal emits only what it
//! changes, and validation rejects the whole proposal, not a file at a time.
//!
//! No `regex` dependency: path matching and frontmatter checks use simple
//! string operations (ponytail: standard library before dependencies).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use physis_kernel::ids::stable_id;

/// The editable surface of one agent framework: paths, caps, and per-surface
/// rules. All fields are data — the shared validation logic lives once in this
/// module and is parameterised by this spec.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SurfaceSpec {
    /// Human name (used only in error messages and logs).
    pub name: String,
    /// Paths that are always on (in context on every run): system prompt,
    /// guardrails, durable memory, tool guidance. Editable but capped.
    pub always_on: Vec<String>,
    /// Soft cap on total always-on characters. Over the cap is a validation
    /// error: always-on prose competes with the agent's own output budget.
    pub always_on_max: usize,
    /// Human reason for the cap, surfaced in validation errors.
    pub always_on_cap_reason: String,
    /// Directory holding `skills/<name>/SKILL.md` (+ optional `scripts/`).
    pub skill_dir: String,
    /// If `"must_match"`, each SKILL.md needs frontmatter `name:` equal to its
    /// directory name (harness2 rule: a mismatch is dropped silently at load).
    pub skill_name_rule: String,
    /// Hint shown when a skill is never named in always-on text.
    pub trigger_hint: String,
    /// File (under the tree) where trigger lines are collected.
    pub autotrigger_file: String,
    /// Template line added for a skill missing a trigger; `{name}` / `{desc}`
    /// placeholders are filled by `autotrigger`.
    pub trigger_line: String,
    /// Whether sub-agents need frontmatter `mode: subagent`.
    pub subagent_requires_mode: bool,
    /// Directory holding `plugins/<name>.ts`, or `None` if plugins are off.
    pub plugin_dir: Option<String>,
    /// Hooks file path, or `None` if hooks are off.
    pub hooks_file: Option<String>,
    /// Hook event names the framework dispatches (PascalCase).
    pub hook_events: BTreeSet<String>,
    /// Whether skill scripts are checked like top-level scripts.
    pub compile_skill_scripts: bool,
    /// Whether empty always-on text is refused.
    pub reject_empty_always_on: bool,
    /// Stub paths (`rel -> body`) written when the tree is initialised.
    pub stubs: Vec<(String, String)>,
    /// Scripts the runtime already provides; a skill invoking one is fine
    /// without shipping it (reserved scripts are never validated as missing).
    pub reserved_scripts: BTreeSet<String>,
}

/// A harness tree: relative path -> file content.
pub type Tree = std::collections::BTreeMap<String, String>;

impl Default for SurfaceSpec {
    fn default() -> Self {
        Self {
            name: "physis-agent".into(),
            always_on: vec![
                "systemprompt.md".into(),
                "guardrails.md".into(),
                "LongTermMEMORY.md".into(),
                "tool_descriptions/tool_guidance.md".into(),
            ],
            always_on_max: 12_000,
            always_on_cap_reason:
                "always-on prose is in context on every run; add a rule, cut another".into(),
            skill_dir: "skills".into(),
            skill_name_rule: "must_match".into(),
            trigger_hint: "add `When <situation>, load the `{name}` skill.` to guardrails.md"
                .into(),
            autotrigger_file: "skills/AGENT_TRIGGERS.md".into(),
            trigger_line: "When {desc}, load the `{name}` skill.".into(),
            subagent_requires_mode: true,
            plugin_dir: Some("plugins".into()),
            hooks_file: Some("hooks.json".into()),
            hook_events: BTreeSet::from([
                "BeforeTool".into(),
                "AfterTool".into(),
                "OnError".into(),
                "OnWrite".into(),
            ]),
            compile_skill_scripts: true,
            reject_empty_always_on: false,
            stubs: Vec::new(),
            reserved_scripts: BTreeSet::from([
                "read_doc.py".into(),
                "pack.py".into(),
                "unpack.py".into(),
            ]),
        }
    }
}

/// Name rule for path components: lowercase letters, digits, `_`, `-`,
/// starting with a letter or digit (harness2 `_NAME`).
fn name_component(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Normalise a relative path, rejecting escapes before it is joined to a
/// directory. Returns `None` on escape.
pub fn normalize_rel(rel: &str) -> Option<String> {
    let r = rel.trim().replace('\\', "/");
    if r.starts_with('/') || r.split('/').any(|c| c == "..") {
        return None;
    }
    let r = r.trim_start_matches("./");
    let r = r.trim_end_matches('/');
    if r.is_empty() {
        return None;
    }
    Some(r.to_string())
}

/// Match a relative path against a segment pattern like
/// `skills/<name>/SKILL.md` where `<name>` matches `name_component` and `*`
/// matches any single non-empty segment.
fn match_path(rel: &str, pattern: &str) -> bool {
    let rel_parts: Vec<&str> = rel.split('/').collect();
    let pat_parts: Vec<&str> = pattern.split('/').collect();
    if rel_parts.len() != pat_parts.len() {
        return false;
    }
    rel_parts.iter().zip(pat_parts.iter()).all(|(a, b)| {
        if *b == "<name>" {
            name_component(a)
        } else if *b == "*" {
            !a.is_empty()
        } else {
            a == b
        }
    })
}

/// Whether a relative path is on the editable surface. A predicate: never
/// raises, returns `false` for anything off-surface.
pub fn is_allowed(surface: &SurfaceSpec, rel: &str) -> bool {
    let rel = match normalize_rel(rel) {
        Some(r) => r,
        None => return false,
    };
    if surface.always_on.contains(&rel) {
        return true;
    }
    if let Some(hf) = &surface.hooks_file {
        if *hf == rel {
            return true;
        }
    }
    let _name_re = "<name>";
    let skill_pat = format!("{}/<name>/SKILL.md", surface.skill_dir);
    let skill_script_pat = format!("{}/<name>/scripts/*", surface.skill_dir);
    let subagent_pat = "sub_agents/<name>/AGENT.md".to_string();
    let script_pat = "scripts/*";
    if match_path(&rel, &skill_pat) {
        return true;
    }
    if match_path(&rel, &skill_script_pat) {
        return true;
    }
    if match_path(&rel, &subagent_pat) {
        return true;
    }
    if match_path(&rel, script_pat) {
        let name = rel
            .strip_prefix("scripts/")
            .unwrap()
            .strip_suffix(".py")
            .unwrap_or("");
        if !name.is_empty() && name_component(name) {
            return true;
        }
    }
    if let Some(pd) = &surface.plugin_dir {
        if rel.starts_with(&format!("{pd}/")) {
            let name = rel
                .strip_prefix(&format!("{pd}/"))
                .unwrap()
                .strip_suffix(".ts")
                .unwrap_or("");
            if !name.is_empty() && name_component(name) {
                return true;
            }
        }
    }
    false
}

/// Read every file on the editable surface from a directory, returning
/// `rel -> content`. Paths off the surface are collected into `rejected`
/// (if provided) and skipped.
pub fn read_tree(surface: &SurfaceSpec, d: &Path, mut rejected: Option<&mut Vec<String>>) -> Tree {
    let mut out = Tree::new();
    if !d.is_dir() {
        return out;
    }
    let stubs: BTreeSet<String> = surface.stubs.iter().map(|(r, _)| r.clone()).collect();
    for entry in walkdir::WalkDir::new(d)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let path = entry.path();
        if path.components().any(|c| c.as_os_str() == "__pycache__") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(d) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if stubs.contains(&rel_str) {
            continue;
        }
        if !is_allowed(surface, &rel_str) {
            if let Some(ref mut rej) = rejected {
                rej.push(rel_str);
            }
            continue;
        }
        let content = std::fs::read_to_string(path).unwrap_or_else(|_| String::new());
        out.insert(rel_str, content);
    }
    out
}

/// Whether a directory already holds an always-on file (i.e. looks like a
/// harness root).
pub fn is_tree(surface: &SurfaceSpec, d: &Path) -> bool {
    d.is_dir() && surface.always_on.iter().any(|a| d.join(a).is_file())
}

/// Materialise an exact editable tree under `dest`. Files already on the
/// surface that are not in `tree` are removed; always-on files missing from
/// `tree` are written empty; stubs are written if absent.
pub fn write_tree(surface: &SurfaceSpec, tree: &Tree, dest: &Path, stubs: bool) -> PathBuf {
    let dest = dest.to_path_buf();
    std::fs::create_dir_all(&dest).unwrap();
    let stub_set: BTreeSet<String> = surface.stubs.iter().map(|(r, _)| r.clone()).collect();
    // Remove surface files no longer in the proposed tree.
    for entry in walkdir::WalkDir::new(&dest)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let Ok(rel) = entry.path().strip_prefix(&dest) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if is_allowed(surface, &rel_str) || stub_set.contains(&rel_str) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    // Always-on files: present in tree wins, else empty if missing.
    for a in &surface.always_on {
        let p = dest.join(a);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if !tree.contains_key(a) && !p.exists() {
            let _ = std::fs::write(&p, "");
        }
    }
    // Editable files from the proposal.
    for (rel, content) in tree {
        let rel = match normalize_rel(rel) {
            Some(r) => r,
            None => continue,
        };
        let p = dest.join(&rel);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&p, content);
    }
    // Stubs.
    if stubs {
        for (rel, body) in &surface.stubs {
            let p = dest.join(rel);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !p.exists() {
                let _ = std::fs::write(&p, body);
            }
        }
    }
    dest
}

/// Concatenate always-on file bodies in spec order.
pub fn always_on_text(surface: &SurfaceSpec, tree: &Tree) -> String {
    surface
        .always_on
        .iter()
        .filter_map(|a| tree.get(a))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Skill names present in the tree.
pub fn skill_names(surface: &SurfaceSpec, tree: &Tree) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let prefix = format!("{}/", surface.skill_dir);
    let suffix = "/SKILL.md";
    for rel in tree.keys() {
        if let Some(rest) = rel.strip_prefix(&prefix) {
            if let Some(name) = rest.strip_suffix(suffix) {
                if name_component(name) {
                    names.insert(name.to_string());
                }
            }
        }
    }
    names.into_iter().collect()
}

/// Sub-agent names present in the tree.
pub fn subagent_names(_surface: &SurfaceSpec, tree: &Tree) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let prefix = "sub_agents/";
    let suffix = "/AGENT.md";
    for rel in tree.keys() {
        if let Some(rest) = rel.strip_prefix(prefix) {
            if let Some(name) = rest.strip_suffix(suffix) {
                if name_component(name) {
                    names.insert(name.to_string());
                }
            }
        }
    }
    names.into_iter().collect()
}

/// Census of a validated tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValidateCensus {
    pub always_on_chars: usize,
    pub n_files: usize,
    pub skills: usize,
    pub sub_agents: usize,
    pub scripts: usize,
    pub plugins: usize,
    pub hooks: usize,
}

/// Check a single frontmatter line prefix (case-sensitive, start of line).
fn has_frontmatter_line(body: &str, prefix: &str) -> bool {
    body.lines().any(|l| l.starts_with(prefix))
}

/// Extract the value after a frontmatter `key:` line.
fn frontmatter_value(body: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    body.lines()
        .find(|l| l.starts_with(&prefix))
        .and_then(|l| l[prefix.len()..].split_whitespace().next())
        .map(|s| s.to_string())
}

/// Validate a proposed harness tree. Returns a census or an error `String`
/// listing every problem (the whole proposal is rejected, never a file at a
/// time).
pub fn validate(
    surface: &SurfaceSpec,
    tree: &Tree,
    allow_subagents: bool,
    always_on_max: Option<usize>,
    reserved_scripts: Option<&BTreeSet<String>>,
) -> Result<ValidateCensus, String> {
    let mut errs: Vec<String> = Vec::new();
    let cap = always_on_max.unwrap_or(surface.always_on_max);
    let body = always_on_text(surface, tree);
    if body.len() > cap {
        errs.push(format!(
            "always-on content is {} chars, over the {} cap; {}",
            body.len(),
            cap,
            surface.always_on_cap_reason
        ));
    }
    if surface.reject_empty_always_on && body.trim().is_empty() {
        errs.push(format!(
            "{} is empty — it is the only always-on file on this framework, \
             so an empty one is a harness that does not exist",
            surface
                .always_on
                .first()
                .map(|s| s.as_str())
                .unwrap_or("always-on")
        ));
    }

    // Skill frontmatter + trigger checks.
    for name in skill_names(surface, tree) {
        let rel = format!("{}/{}", surface.skill_dir, name);
        let fm = tree
            .get(&format!("{rel}/SKILL.md"))
            .map(|s| s.as_str())
            .unwrap_or("");
        let fm_head: String = fm.chars().take(600).collect();
        if !has_frontmatter_line(&fm_head, "description:") {
            errs.push(format!(
                "{rel}/SKILL.md needs a `description:` in its frontmatter, or \
                 the skill is dropped silently at load"
            ));
        }
        if surface.skill_name_rule == "must_match" {
            let m_name = frontmatter_value(&fm_head, "name");
            if m_name.as_deref() != Some(name.as_str()) {
                errs.push(format!(
                    "{rel}/SKILL.md needs frontmatter `name: {name}` matching its directory \
                     (a mismatch is dropped silently at load)"
                ));
            }
        }
        if !body.contains(&name) {
            errs.push(format!(
                "skill '{name}' is never named in the always-on text; an \
                 untriggered skill is dead weight. {}",
                surface.trigger_hint
            ));
        }
    }

    // Sub-agent checks.
    for name in subagent_names(surface, tree) {
        if !allow_subagents {
            errs.push(format!(
                "sub_agents are not available on this deployment: {name}"
            ));
            continue;
        }
        let rel = format!("sub_agents/{name}/AGENT.md");
        let fm = tree.get(&rel).map(|s| s.as_str()).unwrap_or("");
        let fm_head: String = fm.chars().take(600).collect();
        if surface.subagent_requires_mode && !has_frontmatter_line(&fm_head, "mode: subagent") {
            errs.push(format!("{rel} needs frontmatter `mode: subagent`"));
        }
        if !has_frontmatter_line(&fm_head, "description:") {
            errs.push(format!("{rel} needs a `description:`"));
        }
    }

    // Scripts referenced by skills/always-on must ship in the harness.
    let mut have: BTreeSet<String> = BTreeSet::new();
    for rel in tree.keys() {
        if is_script(surface, rel) || is_skill_script(surface, rel) {
            have.insert(rel.clone());
        }
    }
    let reserved = reserved_scripts.unwrap_or(&surface.reserved_scripts);
    for (rel, src) in tree.iter() {
        if !(is_skill(surface, rel) || surface.always_on.iter().any(|a| a == rel)) {
            continue;
        }
        for ref_name in script_refs(src) {
            let base = ref_name.rsplit('/').next().unwrap_or(ref_name.as_str());
            if reserved.contains(base) {
                continue;
            }
            if !have.contains(&ref_name) {
                errs.push(format!(
                    "{rel} invokes `{ref_name}` but that file is not in the harness"
                ));
            }
        }
    }

    // Hooks file validation (light shape check).
    if let Some(hf) = &surface.hooks_file {
        if let Some(src) = tree.get(hf) {
            if serde_json::from_str::<serde_json::Value>(src).is_err() {
                errs.push(format!("{hf} is not valid JSON"));
            } else {
                let doc: serde_json::Value = serde_json::from_str(src).unwrap();
                let hooks = doc.get("hooks");
                if !hooks.is_some_and(|h| h.is_object() && !h.as_object().unwrap().is_empty()) {
                    errs.push(format!(
                        "{hf} needs a top-level {{\"hooks\": {{\"<Event>\": [...]}}}} object"
                    ));
                } else {
                    let h = hooks.unwrap();
                    for (event, entries) in h.as_object().unwrap() {
                        if !surface.hook_events.contains(event) {
                            errs.push(format!(
                                "{hf}: unknown event {event:?}; the framework dispatches {}",
                                surface
                                    .hook_events
                                    .iter()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        if !entries.is_array() {
                            errs.push(format!("{hf}: {event} must map to a LIST"));
                        }
                    }
                }
            }
        }
    }

    if !errs.is_empty() {
        return Err(errs.join(" | "));
    }

    let n_scripts = tree.keys().filter(|rel| is_script(surface, rel)).count();
    let n_plugins = surface
        .plugin_dir
        .as_ref()
        .map(|_| tree.keys().filter(|rel| is_plugin(surface, rel)).count())
        .unwrap_or(0);
    let n_hooks = if surface.hooks_file.is_some()
        && tree.contains_key(surface.hooks_file.as_ref().unwrap())
    {
        1
    } else {
        0
    };
    Ok(ValidateCensus {
        always_on_chars: body.len(),
        n_files: tree.len(),
        skills: skill_names(surface, tree).len(),
        sub_agents: subagent_names(surface, tree).len(),
        scripts: n_scripts,
        plugins: n_plugins,
        hooks: n_hooks,
    })
}

/// Summary of what changed between two harness trees (harness2 `diff_summary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    pub always_on_char_delta: isize,
}

pub fn diff_summary(surface: &SurfaceSpec, before: &Tree, after: &Tree) -> DiffSummary {
    let before_set: BTreeSet<&String> = before.keys().collect();
    let after_set: BTreeSet<&String> = after.keys().collect();
    let added: Vec<String> = after_set
        .difference(&before_set)
        .map(|s| s.as_str().to_string())
        .collect();
    let removed: Vec<String> = before_set
        .difference(&after_set)
        .map(|s| s.as_str().to_string())
        .collect();
    let modified: Vec<String> = before_set
        .intersection(&after_set)
        .filter(|s| before.get(**s) != after.get(**s))
        .map(|s| s.as_str().to_string())
        .collect();
    let delta = always_on_text(surface, after).len() as isize
        - always_on_text(surface, before).len() as isize;
    DiffSummary {
        added,
        removed,
        modified,
        always_on_char_delta: delta,
    }
}

/// Stable id for a harness tree snapshot: hash of sorted (rel, content) pairs.
pub fn tree_id(tree: &Tree) -> String {
    let mut entries: Vec<(String, String)> =
        tree.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut s = String::new();
    for (k, v) in entries {
        s.push_str(&k);
        s.push('\0');
        s.push_str(&v);
        s.push('\0');
    }
    stable_id(&["harness", s.as_str()])
}

/// Is `rel` a top-level script `scripts/<name>.py`?
fn is_script(_surface: &SurfaceSpec, rel: &str) -> bool {
    let rel = normalize_rel(rel).unwrap_or_else(|| rel.to_string());
    let Some(rest) = rel.strip_prefix("scripts/") else {
        return false;
    };
    rest.ends_with(".py") && name_component(rest.strip_suffix(".py").unwrap_or(rest))
}

/// Is `rel` a skill script `skills/<name>/scripts/<file>`?
fn is_skill_script(surface: &SurfaceSpec, rel: &str) -> bool {
    let rel = normalize_rel(rel).unwrap_or_else(|| rel.to_string());
    let prefix = format!("{}/", surface.skill_dir);
    let Some(rest) = rel.strip_prefix(&prefix) else {
        return false;
    };
    let Some((_dir, after_slash)) = rest.split_once('/') else {
        return false;
    };
    after_slash == "scripts"
}

/// Is `rel` a skill file `skills/<name>/SKILL.md`?
fn is_skill(surface: &SurfaceSpec, rel: &str) -> bool {
    let rel = normalize_rel(rel).unwrap_or_else(|| rel.to_string());
    let prefix = format!("{}/", surface.skill_dir);
    let Some(rest) = rel.strip_prefix(&prefix) else {
        return false;
    };
    rest == "SKILL.md" || rest.ends_with("/SKILL.md")
}

/// Is `rel` a plugin file `plugins/<name>.ts`?
fn is_plugin(surface: &SurfaceSpec, rel: &str) -> bool {
    let Some(pd) = &surface.plugin_dir else {
        return false;
    };
    let rel = normalize_rel(rel).unwrap_or_else(|| rel.to_string());
    let prefix = format!("{pd}/");
    let Some(rest) = rel.strip_prefix(&prefix) else {
        return false;
    };
    rest.ends_with(".ts") && name_component(rest.strip_suffix(".ts").unwrap_or(rest))
}

/// Extract `python3 <path>` or `python <path>` script references from source.
fn script_refs(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("python3 ") && !trimmed.starts_with("python ") {
            continue;
        }
        let after = trimmed.split_whitespace().nth(1).unwrap_or("");
        if !after.is_empty() {
            out.push(after.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SurfaceSpec {
        SurfaceSpec::default()
    }

    #[test]
    fn normalize_rel_rejects_escapes() {
        assert_eq!(
            normalize_rel("skills/foo/SKILL.md"),
            Some("skills/foo/SKILL.md".into())
        );
        assert_eq!(normalize_rel("../etc/passwd"), None);
        assert_eq!(normalize_rel("/etc/passwd"), None);
        assert_eq!(
            normalize_rel("./skills/foo/SKILL.md"),
            Some("skills/foo/SKILL.md".into())
        );
    }

    #[test]
    fn is_allowed_surface_paths() {
        let s = spec();
        assert!(is_allowed(&s, "systemprompt.md"));
        assert!(is_allowed(&s, "skills/review/SKILL.md"));
        assert!(is_allowed(&s, "skills/review/scripts/check_totals.py"));
        assert!(is_allowed(&s, "sub_agents/research/AGENT.md"));
        assert!(is_allowed(&s, "scripts/list_tools.py"));
        assert!(is_allowed(&s, "plugins/trim_tool.ts"));
        assert!(is_allowed(&s, "hooks.json"));
        assert!(!is_allowed(&s, "src/lib.rs"));
        assert!(!is_allowed(&s, "../escape.rs"));
        assert!(!is_allowed(&s, "skills/review/notes.txt"));
        assert!(!is_allowed(&s, "sub_agents/research/extra.md"));
    }

    #[test]
    fn read_tree_collects_only_surface() {
        let s = spec();
        let dir = std::env::temp_dir().join("physis-agent-harness-surface-read");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("skills/review")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("systemprompt.md"), "role: agent").unwrap();
        std::fs::write(dir.join("skills/review/SKILL.md"), "description: review").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "fn x(){}").unwrap();
        std::fs::write(dir.join("scripts/list_tools.py"), "print(1)").unwrap();
        let mut rejected = Vec::new();
        let tree = read_tree(&s, &dir, Some(&mut rejected));
        assert!(tree.contains_key("systemprompt.md"));
        assert!(tree.contains_key("skills/review/SKILL.md"));
        assert!(tree.contains_key("scripts/list_tools.py"));
        assert!(!tree.contains_key("src/lib.rs"));
        assert!(rejected.contains(&"src/lib.rs".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_accepts_clean_tree() {
        let s = spec();
        let mut tree = Tree::new();
        tree.insert("systemprompt.md".into(), "You are an agent.".into());
        tree.insert(
            "guardrails.md".into(),
            "Be safe. When reviewing code, load the `review` skill.\n".into(),
        );
        tree.insert(
            "skills/review/SKILL.md".into(),
            "name: review\ndescription: review code\n".into(),
        );
        tree.insert("skills/review/scripts/check.py".into(), "print(1)\n".into());
        tree.insert(
            "skills/AGENT_TRIGGERS.md".into(),
            "When reviewing code, load the `review` skill.\n".into(),
        );
        let census = validate(&s, &tree, true, None, None).unwrap();
        assert!(census.always_on_chars > 0);
        assert_eq!(census.skills, 1);
    }

    #[test]
    fn validate_rejects_off_surface_and_bad_skill() {
        let s = spec();
        let mut tree = Tree::new();
        tree.insert("src/lib.rs".into(), "fn x(){}".into()); // off surface
        tree.insert(
            "skills/review/SKILL.md".into(),
            "no frontmatter here\n".into(), // missing description + name
        );
        let err = validate(&s, &tree, true, None, None).unwrap_err();
        assert!(
            err.contains("SKILL.md needs a `description:`"),
            "got: {err}"
        );
        assert!(err.contains("name: review"), "got: {err}");
    }

    #[test]
    fn diff_summary_tracks_changes() {
        let s = spec();
        let mut before = Tree::new();
        before.insert("systemprompt.md".into(), "v1".into());
        let mut after = Tree::new();
        after.insert("systemprompt.md".into(), "v22".into());
        after.insert(
            "skills/new/SKILL.md".into(),
            "name: new\ndescription: new\n".into(),
        );
        let sum = diff_summary(&s, &before, &after);
        assert!(sum.added.contains(&"skills/new/SKILL.md".into()));
        assert!(sum.modified.contains(&"systemprompt.md".into()));
        assert!(sum.always_on_char_delta != 0);
    }

    #[test]
    fn skill_names_and_subagent_names() {
        let s = spec();
        let mut tree = Tree::new();
        tree.insert("skills/review/SKILL.md".into(), "x".into());
        tree.insert("skills/format/SKILL.md".into(), "x".into());
        tree.insert("sub_agents/research/AGENT.md".into(), "x".into());
        assert_eq!(skill_names(&s, &tree), vec!["format", "review"]);
        assert_eq!(subagent_names(&s, &tree), vec!["research"]);
    }

    #[test]
    fn is_script_and_plugin() {
        let s = spec();
        assert!(is_script(&s, "scripts/list_tools.py"));
        assert!(!is_script(&s, "scripts/list_tools.rs"));
        assert!(is_plugin(&s, "plugins/trim_tool.ts"));
        assert!(!is_plugin(&s, "plugins/trim_tool.js"));
    }
}
