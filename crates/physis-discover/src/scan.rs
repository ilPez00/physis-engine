//! Deterministic tree scanner. Bounded, offline, no models.

use std::path::{Path, PathBuf};
use std::process::Command;

use physis_config::env::Env;
use physis_kernel::Observation;

use crate::activity::ActivityCensus;
use crate::exclude::Excludes;
use crate::host::HostCensus;

/// Scan knobs. Defaults keep the first run fast on big trees.
#[derive(Debug, Clone)]
pub struct DiscoverConfig {
    pub max_files: usize,
    pub max_bytes_per_file: u64,
    pub git_log_limit: usize,
    /// Include the local Linux host in the world (H0 adapter). Default off:
    /// plain repo observes stay repo-only, `physis host` opts in.
    pub host: bool,
    /// Include the local desktop session in the world (activity adapter,
    /// metadata only). Default off: opt in via `physis activity` or
    /// `DiscoverConfig::activity`. See docs/ACTIVITY_CONTRACT.md.
    pub activity: bool,
    /// Extract doc comments into lower-grade `doc:` observations that project to
    /// `document:` entities — knowledge ingested from source, ranked below
    /// hand-authored corpus primitives. Off by default so the canonical scan
    /// (and the HUD `graph.txt` golden that locks it) stays byte-stable; opt in
    /// when you want to derive primitives from code.
    pub doc_comments: bool,
    /// Carry the file BODY into the world: code and text files are chunked
    /// into `document:<path>::L<line>` observations so the semantic lane can
    /// embed what the code DOES (string literals, error messages, behavior
    /// notes) — text that neither symbol names nor `///` comments carry.
    /// Off by default: the canonical golden stays byte-stable unless opted in.
    pub content: bool,
    /// Chunk any UTF-8 text file that no parser owns, not just `.md/.txt/.rst`
    /// and source doc comments. On by default so `observe` and `watch` make
    /// arbitrary files (JSON, YAML, logs, configs) searchable and navigable.
    pub all_text: bool,
    /// `--exclude <glob>` patterns (repeatable). Each is matched against
    /// every walked entry: a name-only glob (`recordings`, `*.mp3`) matches
    /// an entry's basename, a path glob (`state/tokensave.db`,
    /// `**/__pycache__`) matches its whole relative path. Purely subtractive
    /// — the lever for project-specific dirs the fixed denylist cannot know.
    /// See [`crate::exclude`]. Empty by default.
    pub excludes: Vec<String>,
    /// Absolute paths pruned from the walk with their whole subtrees,
    /// matched component-wise (`Path::starts_with`, so `/a/store` never
    /// matches `/a/storefront`). This is how the store keeps itself out of
    /// the world it observes: when the resolved store root sits inside the
    /// scanned tree — `PHYSIS_STORE_DIR` redirected inward, as tests and
    /// benchmark fixtures do — the runtime adds it here, because the
    /// name-based denylist only knows `.physis-next` and a store under any
    /// other name would otherwise enter the world as `dir:store`-shaped
    /// self-inclusion noise. Empty by default: a plain observe of a tree
    /// whose store is the default `<root>/.physis-next` needs no entry.
    pub exclude_paths: Vec<std::path::PathBuf>,
    /// What the previous scan of this tree saw (`ScanState`). When supplied, a
    /// file whose size and mtime are unchanged is **not read or parsed**: the
    /// scan reports it in [`Discovered::skipped`] instead. `None` is a full
    /// scan. The caller owns the state and must invalidate it when the config
    /// changes, because `doc_comments`/`excludes` change what a skipped file
    /// would have produced.
    pub previous: Option<ScanState>,
    /// Retain content-addressed copies of text-candidate bodies in the
    /// store's `blobs/` archive so deleted files stay readable (`read` and
    /// `as-of` fall back to them). `None` disables retention entirely.
    /// Default: 1 MiB per file, 2 GiB per store, refuse-not-evict when full.
    pub blobs: Option<BlobCaps>,
}

/// Caps for content-addressed blob retention (see [`DiscoverConfig::blobs`]).
#[derive(Debug, Clone, Copy)]
pub struct BlobCaps {
    /// Bodies larger than this are recorded metadata-only (no blob).
    pub per_file_bytes: usize,
    /// Total bytes the `blobs/` archive may occupy. When reached, the scan
    /// keeps working and counts refusals in [`Discovered::blobs_skipped`].
    pub store_bytes: usize,
}

impl Default for BlobCaps {
    fn default() -> Self {
        Self {
            per_file_bytes: 1_048_576,
            store_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// `<rel path>` → `(bytes, mtime in nanoseconds)`. Small enough to persist next
/// to the log and enough to decide "this file cannot have changed".
pub type ScanState = std::collections::BTreeMap<String, (u64, i64)>;

impl Default for DiscoverConfig {
    fn default() -> Self {
        Self {
            // Raised 4000 -> 8000 (2026-11-15, measured): this repo's
            // tracked tree is 4643 files and the demo worktree observe
            // truncated at the old cap, which then made every canonical
            // write refuse (a truncated scan cannot verify coverage). The
            // cap bounds runaway walks, it is not an invariant; the
            // truncated -> refuse rule is unchanged and still tested.
            max_files: 8_000,
            max_bytes_per_file: 200_000,
            git_log_limit: 30,
            host: false,
            activity: false,
            doc_comments: false,
            content: false,
            all_text: true,
            excludes: Vec::new(),
            exclude_paths: Vec::new(),
            previous: None,
            blobs: Some(BlobCaps {
                per_file_bytes: 1_048_576,
                store_bytes: 2 * 1024 * 1024 * 1024,
            }),
        }
    }
}

/// Everything one scan pass found.
#[derive(Debug, Default)]
pub struct Discovered {
    pub observations: Vec<Observation>,
    pub files: usize,
    pub dirs: usize,
    pub rust_files: usize,
    /// Files parsed with a tree-sitter grammar (TypeScript, Python). Kept
    /// separate from `files` because "seen on disk" and "structurally parsed"
    /// are different claims, and a summary that conflates them would report
    /// coverage the scan did not produce.
    pub parsed_files: usize,
    /// Per-language parsed file counts, keyed by observation source
    /// (`typescript`, `python`). Lets a coverage report state per language
    /// instead of one aggregate a buyer cannot act on.
    pub code_files_by_language: std::collections::BTreeMap<&'static str, usize>,
    pub truncated: bool,
    /// Paths (`file:<rel>`) this pass did not read because their size and mtime
    /// matched the previous scan. They exist; their facts are already in the
    /// log. A caller must treat them as present-but-unread: not deleted, and
    /// not evidence that their symbols are gone.
    pub skipped: Vec<String>,
    /// Files this pass skipped.
    pub skipped_files: usize,
    /// Text bodies not retained in the `blobs/` archive because the store cap
    /// was reached. The scan itself is unaffected; the count is reported so
    /// the operator knows content after this point may be unrecoverable.
    pub blobs_skipped: usize,
    /// File names this pass refused to read because they look like credentials
    /// (`.env`, `*.pem`, `id_rsa`, …). Kept out of `state` too, so a later pass
    /// cannot report them as disappeared. The names stay in this transient
    /// report: an operator needs to see what was left out, and a published world
    /// should not carry the path of a secret file.
    pub refused: Vec<String>,
    /// Count of `refused`; also excluded from `files`.
    pub refused_files: usize,
    /// `(relative file, reason)` from downstream interpreters. Unlike credential
    /// refusals, these files may have been read as generic documents.
    pub interpretation_refusals: Vec<(String, String)>,
    /// State for the next pass. Always complete for every file this walk saw,
    /// skipped or read.
    pub state: ScanState,
    /// Present only when `DiscoverConfig::host` ran: what the host pass saw
    /// and what it could not see (inaccessible entries, named errors, latency).
    pub host: Option<HostCensus>,
    /// Present only when `DiscoverConfig::activity` ran: what the activity pass
    /// saw and what it could not see (inaccessible entries, named errors,
    /// latency).
    pub activity: Option<ActivityCensus>,
}

/// Stable 64-bit FNV-1a: deterministic across runs and Rust versions, which
/// `DefaultHasher` is not. Persisted observation bodies need the stability,
/// not the collision resistance — this gate asks "did it change", not "is it
/// authentic".
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The content fingerprint as stored in `fs` observation bodies
/// (`bytes:<n> fnv:<hash>`). Public so other world-layer crates (freshness
/// checks) compute the identical fingerprint instead of duplicating the hash.
pub fn content_fingerprint(bytes: &[u8]) -> String {
    format!("fnv:{:016x}", fnv1a64(bytes))
}
/// Directories never walked: VCS internals, build output, dependency
/// trees and tool state.
///
/// The list is a denylist by NAME, so any new cache or bundle directory dropped
/// in a checkout gets indexed by default — which is why the common tool-state
/// names are all listed here: the Python caches (`__pycache__`,
/// `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.hypothesis`, `.nox`,
/// `.tox`, `.eggs`), the JS/TS build caches (`.next`, `.parcel-cache`,
/// `.turbo`, `.gradle`, `.terraform`, `.cache`), virtual environments
/// (`.venv`, `venv`), and the agent token store (`.tokensave`, whose
/// `tokensave.db` is a binary SQLite database that cannot be meaningfully
/// retrieved and only dilutes ranking). `.physis-bundle` is the measured
/// case: it held 506 MB / 1,859 files of *other* repos' doc copies and agent
/// chat exports, none of it physis-next source, and indexing it made every
/// `physis search` cost ~245 s instead of ~1 s (see
/// docs/plans/2026-10-02-research-loop-dumb-agents.md §0j). When one shows
/// up, add it here rather than wondering why the tool got slow. `.physis-act`
/// holds action history and stashed user files, not project source. A
/// project-specific directory with a name nobody listed (`recordings/`, a
/// dataset, a bespoke build output) is not coverable by a name list — use
/// `--exclude` for those.
/// Prune `target` only when Cargo owns it: a directory named `target` sits
/// beside the manifest that generates it. A same-named source directory deeper
/// in another tree (Ansible's `_util/target/sanity/`) has no sibling
/// `Cargo.toml` and is walked. Shared with the watcher's tree fingerprint so a
/// file discovery indexes cannot be invisible to change detection.
pub fn is_build_output_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "target")
        && path
            .parent()
            .is_some_and(|p| p.join("Cargo.toml").is_file())
}

/// File names whose *content* must never enter the world, matched on the name
/// alone so a `.env` or key file is refused in any directory.
///
/// Deliberately narrow: exact names, dot-prefixed env variants, and key/cert
/// extensions. A heuristic ("looks secret") is not used, because a false
/// refusal hides a document the operator asked to import and a false accept
/// publishes a credential.
pub fn is_credential_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        ".env"
            | ".netrc"
            | ".pgpass"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | "credentials"
    ) {
        return true;
    }
    if lower.starts_with(".env.") {
        return true;
    }
    matches!(
        lower.rsplit_once('.').map(|(_, ext)| ext),
        Some("pem" | "key" | "p12" | "pfx" | "jks" | "keystore" | "kdbx" | "ppk")
    )
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            // `target` is NOT pruned by name: Ansible keeps real source under
            // `test/lib/_util/target/sanity/`. Use `is_cargo_build_target`,
            // which prunes it only where a manifest marks it as build output.
            // A run receipt may carry its own build tree under a
            // dot-prefixed `.target` (research/product/runs/*/.target): the
            // name does not match `target`, and a full cargo build inside one
            // spends the whole file budget before the walk reaches `crates/`.
            | ".target"
            | "node_modules"
            | ".venv"
            | "venv"
            | "dist"
            | "build"
            | ".physis-next"
            | ".physis-act"
            | ".physis-bundle"
            | "worktrees"
            // Python tool state.
            | "__pycache__"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".hypothesis"
            | ".nox"
            | ".tox"
            | ".eggs"
            // Agent token store: a binary SQLite database.
            | ".tokensave"
            // JS/TS/JVM/Terraform build caches.
            | ".next"
            | ".parcel-cache"
            | ".turbo"
            | ".gradle"
            | ".terraform"
            | ".cache"
    )
}

/// Directories never walked, identified by content rather than by name.
///
/// `skip_dir` matches a bare NAME, so it cannot express "a directory that is
/// itself a checkout". Any directory holding a `.git` entry is a *separate*
/// checkout of some repository — the benchmark harness's per-run worktrees
/// (`research/product/runs/<task>-<arm>-<rev>/`), a `git clone` someone left
/// under `corpus/`, a vendored fixture. Walking one indexes a duplicate of
/// everything below it: `research/product/runs/FUR-05-A-6bce46a/` held a full
/// checkout of this repo, so the world gained a second `physis-config` and
/// `physis-runtime` and self-observation degraded from a unique resolution to
/// an ambiguity. Self-measured numbers were untrustworthy while it existed.
///
/// The root checkout is never reached by this rule because the walk starts at
/// depth 0, and `.git` is skipped as a *name* by `skip_dir` before any
/// parent's contents are examined.
fn is_nested_checkout(path: &Path) -> bool {
    path.join(".git").exists()
}

/// The `name` field of a `package.json`, without pulling in a JSON parser for
/// one string. Returns `None` for a manifest with no name (a private script
/// manifest) rather than inventing one.
fn parse_json_name(text: &str) -> Option<String> {
    let key = "\"name\"";
    let at = text.find(key)?;
    let rest = &text[at + key.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let name = &rest[..end];
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn parse_package_name(cargo_toml: &str) -> Option<(String, String)> {
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut in_pkg = false;
    for line in cargo_toml.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_pkg = t == "[package]";
            continue;
        }
        if !in_pkg || t.starts_with('#') || t.is_empty() {
            continue;
        }
        if let Some(v) = t.strip_prefix("name") {
            name = v
                .split('=')
                .nth(1)
                .map(|s| s.trim().trim_matches('"').to_string());
        } else if let Some(v) = t.strip_prefix("version") {
            version = v
                .split('=')
                .nth(1)
                .map(|s| s.trim().trim_matches('"').to_string());
        }
        if name.is_some() && version.is_some() {
            break;
        }
    }
    name.map(|n| (n, version.unwrap_or_default()))
}

/// Return the effective import name and source file for a package library
/// target. Invalid or unresolved manifest forms deliberately abstain.
fn parse_library_target(
    cargo_toml: &str,
    manifest_dir: &Path,
    max_source_bytes: u64,
) -> Option<Option<(String, String, String)>> {
    use toml_edit::{DocumentMut, Value};

    fn field<'a>(table: &'a toml_edit::Item, key: &str) -> Option<&'a Value> {
        if let Some(table) = table.as_table() {
            table.get(key)?.as_value()
        } else {
            table.as_value()?.as_inline_table()?.get(key)
        }
    }

    let document = cargo_toml.parse::<DocumentMut>().ok()?;
    let package = document.get("package")?;
    let package_name = field(package, "name")?.as_str()?;
    let auto_lib = match field(package, "autolib") {
        Some(value) => value.as_bool()?,
        None => true,
    };
    let lib = document.get("lib");
    if lib.is_none() && !auto_lib {
        return Some(None);
    }
    if lib.is_some_and(|lib| {
        lib.as_table().is_none() && lib.as_value().and_then(Value::as_inline_table).is_none()
    }) {
        return None;
    }
    if let Some(lib) = lib {
        if let Some(proc_macro) = field(lib, "proc-macro") {
            if proc_macro.as_bool()? {
                return Some(None);
            }
        }
        if let Some(crate_types) = field(lib, "crate-type") {
            let crate_types = crate_types.as_array()?;
            let mut rust_library = false;
            for crate_type in crate_types {
                let crate_type = crate_type.as_str()?;
                if crate_type == "proc-macro" {
                    return Some(None);
                }
                rust_library |= matches!(crate_type, "lib" | "rlib" | "dylib");
            }
            if !rust_library {
                return Some(None);
            }
        }
    }
    let crate_name = match lib.and_then(|lib| field(lib, "name")) {
        Some(value) => value.as_str()?.to_string(),
        None => package_name.to_string(),
    }
    .replace('-', "_");
    if crate_name.is_empty() {
        return None;
    }
    let relative_path = match lib.and_then(|lib| field(lib, "path")) {
        Some(value) => value.as_str()?,
        None => "src/lib.rs",
    };
    let relative = Path::new(relative_path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return None;
    }
    let source = manifest_dir.join(relative);
    if !source.is_file() {
        return if lib.is_some() || field(package, "autolib").is_some() && !auto_lib {
            None
        } else {
            Some(None)
        };
    }
    let metadata = std::fs::metadata(&source).ok()?;
    if metadata.len() > max_source_bytes {
        return None;
    }
    let source_bytes = std::fs::read(&source).ok()?;
    Some(Some((
        crate_name,
        relative.to_string_lossy().into_owned(),
        content_fingerprint(&source_bytes),
    )))
}

/// Read explicit Cargo `[[test]]` source paths. These paths prove which
/// package owns a test source even when a nested manifest exists below
/// `tests/`; implicit target discovery is intentionally not inferred here.
fn parse_explicit_test_targets(cargo_toml: &str) -> Option<Vec<String>> {
    use toml_edit::DocumentMut;

    let document = cargo_toml.parse::<DocumentMut>().ok()?;
    let Some(item) = document.get("test") else {
        return Some(Vec::new());
    };
    let targets = item.as_array_of_tables()?;
    let mut paths = Vec::new();
    for target in targets.iter() {
        let path = target
            .get("path")
            .and_then(toml_edit::Item::as_value)
            .and_then(toml_edit::Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                target
                    .get("name")
                    .and_then(toml_edit::Item::as_value)
                    .and_then(toml_edit::Value::as_str)
                    .map(|name| format!("tests/{name}.rs"))
            })?;
        let relative = Path::new(&path);
        if relative.is_absolute()
            || relative.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::Prefix(_)
                )
            })
            || path.contains('\\')
        {
            return None;
        }
        paths.push(path);
    }
    paths.sort();
    paths.dedup();
    Some(paths)
}

/// Is this table header a list of dependency *names*?
///
/// Cargo puts dependencies in five shapes, and only the first was handled:
/// `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`,
/// `[workspace.dependencies]`, and platform-gated
/// `[target.'cfg(unix)'.dependencies]`. Ignoring the rest is why "which crates
/// depend on X" under-counted on tokio: `tests-build`, `tests-integration`,
/// `stress-test` and `tokio-macros` all reach `tokio-util` through
/// dev-dependencies, and none of them appeared.
///
/// The nested form `[dependencies.foo]` is deliberately excluded: its body is
/// one dependency's spec (`version`, `features`), not more names.
fn is_dependency_table(header: &str) -> bool {
    let inner = header.trim_start_matches('[').trim_end_matches(']');
    matches!(
        inner.rsplit('.').next().unwrap_or(""),
        "dependencies" | "dev-dependencies" | "build-dependencies"
    )
}

fn parse_dependencies(cargo_toml: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in cargo_toml.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = is_dependency_table(t);
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(k) = t.split('=').next() {
            // `cargo-util.workspace = true` declares the dependency
            // `cargo-util`; keeping the dotted key produced an edge named
            // `cargo-util.workspace`, which matches no package, so the
            // dependent vanished from every blast radius (measured on
            // rust-lang/cargo: cargo-util-terminal was the missing seventh).
            let k = k.trim();
            let k = k.split('.').next().unwrap_or(k).trim();
            if !k.is_empty() {
                deps.push(k.to_string());
            }
        }
    }
    deps
}

/// A line defines a function when, after any number of visibility
/// qualifiers and modifiers (`pub`, `pub(crate)`, `pub(super)`,
/// `async`, `const`, `unsafe`, `extern "C"`), it reaches `fn`.
/// Returns the text after `fn ` — the signature — so the name is
/// parsed exactly as for the plain `fn` form. Lines that strip down
/// to anything else (`pub struct`, `unsafe impl`, …) yield `None`.
fn fn_signature(line: &str) -> Option<&str> {
    let mut rest = line;
    let mut after_extern = false;
    loop {
        let token = rest.split_whitespace().next()?;
        let skip = if matches!(token, "pub" | "async" | "const" | "unsafe" | "extern") {
            after_extern = token == "extern";
            token.len()
        } else if token.starts_with("pub(") {
            // `pub(crate)`, `pub(super)`, `pub(in path::mod)`: the
            // closing paren is the first one, the path never nests.
            rest.find(')')? + 1
        } else if after_extern && token.starts_with('"') && token.ends_with('"') {
            // `extern "C"` ABI string
            token.len()
        } else {
            return rest.strip_prefix("fn ");
        };
        rest = rest[skip..].trim_start();
    }
}

/// Lightweight Rust symbol scan: modules, items, tests. Line-based on
/// purpose — full AST parsing is a projection, not the slice.
fn rust_symbols(_path: &Path, text: &str, capped: &str) -> Vec<Observation> {
    let rel = capped.to_string();
    let mut out = Vec::new();
    // Symbol definitions (file DEFINES symbol) + defs list for call edges.
    let mut defs: Vec<(usize, String)> = Vec::new(); // (lineno, fn name)
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let lineno = i + 1;
        if line.starts_with("mod ") {
            let name = line
                .trim_start_matches("mod ")
                .split([';', '{', ' '])
                .next()
                .unwrap_or("?");
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:mod {name}"))
                    .with_body(format!("module {name}"))
                    .by("scan_rust"),
            );
        } else if let Some(rest) = fn_signature(line) {
            let name = rest.split(['(', '<', ' ']).next().unwrap_or("?");
            defs.push((lineno, name.to_string()));
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:fn {name}"))
                    .with_body(format!("function {name}"))
                    .by("scan_rust"),
            );
        } else if line.starts_with("pub struct ") || line.starts_with("struct ") {
            let rest = line
                .trim_start_matches("pub ")
                .trim_start_matches("struct ");
            let name = rest.split(['<', ' ', '(', '{']).next().unwrap_or("?");
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:struct {name}"))
                    .with_body(format!("struct {name}"))
                    .by("scan_rust"),
            );
        } else if line.starts_with("pub enum ") || line.starts_with("enum ") {
            let rest = line.trim_start_matches("pub ").trim_start_matches("enum ");
            let name = rest.split(['<', ' ', '{', '\t']).next().unwrap_or("?");
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:enum {name}"))
                    .with_body(format!("enum {name}"))
                    .by("scan_rust"),
            );
        } else if line.starts_with("pub trait ") || line.starts_with("trait ") {
            let rest = line.trim_start_matches("pub ").trim_start_matches("trait ");
            let name = rest.split(['<', ' ', '{']).next().unwrap_or("?");
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:trait {name}"))
                    .with_body(format!("trait {name}"))
                    .by("scan_rust"),
            );
        } else if line == "#[test]" {
            // Look ahead for the function definition, skipping stacked
            // attributes like #[should_panic] that sit between #[test]
            // and the fn line.
            let mut fn_name: Option<String> = None;
            for (_, ahead_raw) in text.lines().enumerate().skip(i + 1) {
                let ahead = ahead_raw.trim();
                if ahead.starts_with("#[") {
                    continue;
                }
                if let Some(rest) = fn_signature(ahead) {
                    fn_name = Some(
                        rest.split(['(', '<', ' '])
                            .next()
                            .unwrap_or("?")
                            .to_string(),
                    );
                }
                break;
            }
            let name = fn_name.as_deref().unwrap_or("");
            out.push(
                Observation::new("rust", format!("{rel}#{lineno}:test {name}"))
                    .with_body("test attribute")
                    .by("scan_rust"),
            );
        } else if line.starts_with("use ") {
            // rel|IMPORTS|{file}|{module} — file imports module path.
            for imp in parse_use_seg(line) {
                out.push(
                    Observation::new("rust", format!("rel|IMPORTS|{rel}|{imp}"))
                        .with_body(format!("file imports {imp}"))
                        .by("scan_rust"),
                );
            }
        } else if let Some((trait_, ty)) = parse_impl_for(line) {
            out.push(
                Observation::new("rust", format!("rel|IMPLEMENTS|{ty}|{trait_}"))
                    .with_body(format!("{ty} implements {trait_}"))
                    .by("scan_rust"),
            );
        }
    }
    // Parse call expressions, not strings/comments or method-looking text.
    // Failed parses and unresolved calls supply no edge; coverage stays partial.
    out.extend(rust_calls(text, &rel, &defs));
    out
}

/// End line of one Rust function declaration, inclusive.
///
/// Used by source expansion to stop at the declaration body without counting
/// braces inside comments or literals. `None` means parsing failed, the
/// declaration was not found uniquely, or its span has no source location.
pub fn rust_function_end_line(text: &str, name: &str, declaration_line: usize) -> Option<usize> {
    use syn::spanned::Spanned;
    use syn::visit::Visit;

    struct FunctionEnds<'a> {
        name: &'a str,
        declaration_line: usize,
        ends: Vec<usize>,
    }

    impl FunctionEnds<'_> {
        fn record(&mut self, ident: &syn::Ident, end_line: usize) {
            if ident == self.name && ident.span().start().line == self.declaration_line {
                self.ends.push(end_line);
            }
        }
    }

    impl<'ast> Visit<'ast> for FunctionEnds<'_> {
        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            self.record(&item.sig.ident, item.block.span().end().line);
            syn::visit::visit_item_fn(self, item);
        }

        fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
            self.record(&item.sig.ident, item.block.span().end().line);
            syn::visit::visit_impl_item_fn(self, item);
        }

        fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
            let end_line = item
                .default
                .as_ref()
                .map(|block| block.span().end().line)
                .unwrap_or_else(|| item.span().end().line);
            self.record(&item.sig.ident, end_line);
            syn::visit::visit_trait_item_fn(self, item);
        }

        fn visit_foreign_item_fn(&mut self, item: &'ast syn::ForeignItemFn) {
            self.record(&item.sig.ident, item.span().end().line);
            syn::visit::visit_foreign_item_fn(self, item);
        }
    }

    let file = syn::parse_file(text).ok()?;
    let mut functions = FunctionEnds {
        name,
        declaration_line,
        ends: Vec::new(),
    };
    functions.visit_file(&file);
    match functions.ends.as_slice() {
        [end_line] if *end_line >= declaration_line => Some(*end_line),
        _ => None,
    }
}

/// Doc-comment extraction for the Rust line scanner.
///
/// Scans for outer (`///`) and inner (`//!`) Rust line doc comments and emits one
/// `doc:{rel}::{lineno}` observation per contiguous run of the same kind. These
/// project to `document:` entities (see `physis_query::engine`) — a lower grade
/// than `symbol:`, so doc-derived knowledge is retrievable but never promoted to
/// a definition. Outer and inner doc runs are never merged. Block docs
/// (`/** */`) are a Phase 2 target.
///
/// Only invoked when `DiscoverConfig::doc_comments` opts in; the default scan is
/// unchanged, keeping the HUD `graph.txt` golden byte-stable.
pub fn rust_docs(rel: &str, text: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if let Some((first, kind)) = strip_rust_line_doc(lines[i]) {
            // One observation per contiguous run of the same doc-comment kind,
            // keyed by the run's start line so a moved block is a fresh fact,
            // not a rename.
            let start = i + 1;
            let mut acc = vec![first];
            i += 1;
            while i < lines.len() {
                match strip_rust_line_doc(lines[i]) {
                    Some((content, k)) if k == kind => {
                        acc.push(content);
                        i += 1;
                    }
                    _ => break,
                }
            }
            let body = acc.join("\n");
            out.push(
                Observation::new("doc", format!("doc:{rel}::{start}"))
                    .with_body(body)
                    .by("scan_rust_docs"),
            );
        } else {
            i += 1;
        }
    }
    out
}

/// Strip one Rust line doc comment into `(content, kind)`, or `None` for plain
/// comments (`//`, `////`) and non-comments. `kind` distinguishes outer (`///`)
/// from inner (`//!`) so the two are never merged into a single block.
/// `////`/`//!!` are regular divider comments, not documentation.
fn strip_rust_line_doc(line: &str) -> Option<(String, u8)> {
    let line = line.trim();
    let (rest, kind) = line
        .strip_prefix("///")
        .map(|r| (r, 0u8))
        .or_else(|| line.strip_prefix("//!").map(|r| (r, 1u8)))?;
    if rest.starts_with('/') {
        return None; // `////` / `//!!` are plain comments, not docs.
    }
    let content = rest.strip_prefix(' ').unwrap_or(rest).to_string();
    Some((content, kind))
}

/// Extensions treated as natural-language text for doc ingestion.
const TEXT_EXTS: &[&str] = &["md", "mdx", "txt", "rst"];

/// True when `rel` is a natural-language text file we can derive `doc:`
/// primitives from (Markdown, reStructuredText, plain text).
pub fn is_text_document(rel: &str) -> bool {
    rel.rsplit_once('.')
        .map(|(_, ext)| TEXT_EXTS.contains(&ext))
        .unwrap_or(false)
}

/// Extensions treated as audio: observed as receipts, transcribed on demand.
const AUDIO_EXTS: &[&str] = &["wav", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wma"];

/// True when `rel` is an audio file. Audio carries no text, so observe emits an
/// honest `doc-unparsed:` receipt; `physis transcribe` turns it into evidence.
pub fn is_audio(rel: &str) -> bool {
    rel.rsplit_once('.')
        .map(|(_, ext)| AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Extensions for shell scripts. Indexed as searchable text (no grammar).
const SHELL_EXTS: &[&str] = &["sh", "bash"];

/// True when `rel` is a shell script. No tree-sitter grammar in this crate,
/// so the text path (paragraphs, no symbols) is what a `.sh` file gets.
pub fn is_shell_script(rel: &str) -> bool {
    rel.rsplit_once('.')
        .map(|(_, ext)| SHELL_EXTS.contains(&ext))
        .unwrap_or(false)
}

/// Heuristic: UTF-8 decodes but the bytes are binary. A NUL is decisive; a
/// high control-character ratio catches compressed or image payloads that
/// happen to decode.
fn looks_like_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let mut control = 0usize;
    let mut total = 0usize;
    for c in text.chars().take(8192) {
        total += 1;
        if c == '\0' {
            return false;
        }
        if c.is_control() && c != '\n' && c != '\r' && c != '\t' {
            control += 1;
        }
    }
    total > 0 && control * 20 <= total
}

/// Paragraph extraction for natural-language text files.
///
/// Splits on blank-line boundaries and emits one `doc:{rel}::{lineno}`
/// observation per paragraph — prose-derived knowledge projected to a
/// `document:` entity, the same lower grade as a source-comment fact. Invoked
/// for natural-language files and, when `DiscoverConfig::all_text` is on, for
/// any UTF-8 text file no parser owns.
pub fn text_docs(rel: &str, text: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim().is_empty() {
            i += 1;
            continue;
        }
        // A Markdown heading is its own retrieval unit (`::h{line}`): it names
        // the section the following paragraphs belong to, and a chunker can
        // carry that title without re-reading the prose.
        if let Some(title) = heading_text(lines[i]) {
            let line_no = i + 1;
            out.push(
                Observation::new("doc", format!("doc:{rel}::h{line_no}"))
                    .with_body(title)
                    .by("scan_text_docs"),
            );
            i += 1;
            continue;
        }
        // One paragraph = a contiguous run of non-blank lines, keyed by its
        // start line so a rewritten paragraph is a fresh fact, not a rename.
        let start = i + 1;
        let mut para = Vec::new();
        while i < lines.len() && !lines[i].trim().is_empty() && heading_text(lines[i]).is_none() {
            para.push(lines[i].trim_end().to_string());
            i += 1;
        }
        let body = para.join("\n");
        out.push(
            Observation::new("doc", format!("doc:{rel}::{start}"))
                .with_body(body)
                .by("scan_text_docs"),
        );
    }
    out
}

/// Body chunks for the content lane: one `document:<rel>::L<line>`
/// observation per run of lines, ~400 chars per chunk, capped per file so a
/// huge file cannot flood the world. This is the lane that lets a question
/// reach text the code only carries as a string literal ("retired notes
/// stop being current but remain in the append-only log") — the behavior
/// prose that neither symbol names nor `///` comments contain. 512 chunks
/// × ~400 chars = ~200 KB of body text per file: full coverage under the
/// scanner's own `max_bytes_per_file` cap, so the cap never silently cuts
/// a readable file's tail — the measured memory-tool prose the benchmark
/// asked about sits at line 2916 of its file, which a 24-cap world never
/// reached.
/// Byte ceiling for the line-based symbol pass. Deliberately larger than
/// `max_bytes_per_file`: an ordinary source file that happens to pass 200 KB
/// (this repo has several) must still be addressable by the names it declares,
/// while the body lanes stay bounded. Past this ceiling the file is skipped as
/// a whole — partial symbol coverage would be worse than none, because a
/// missing name is indistinguishable from an undeclared one.
pub const SYMBOL_SCAN_BYTES: u64 = 1_048_576;

const CONTENT_CHUNK_CHARS: usize = 400;
pub const CONTENT_CHUNKS_PER_FILE: usize = 512;

pub fn content_chunks(rel: &str, text: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start_line = 1usize;
    let mut line_no = 0usize;
    let mut count = 0usize;
    for line in text.lines() {
        line_no += 1;
        if line.trim().is_empty() && cur.is_empty() {
            continue;
        }
        if cur.is_empty() {
            start_line = line_no;
        }
        cur.push_str(line.trim_end());
        cur.push('\n');
        if cur.len() >= CONTENT_CHUNK_CHARS {
            if count < CONTENT_CHUNKS_PER_FILE {
                out.push(
                    Observation::new("doc", format!("document:{rel}::L{start_line}"))
                        .with_body(cur.trim_end().to_string())
                        .by("scan_content"),
                );
            }
            count += 1;
            cur.clear();
        }
    }
    if !cur.trim().is_empty() && count < CONTENT_CHUNKS_PER_FILE {
        out.push(
            Observation::new("doc", format!("document:{rel}::L{start_line}"))
                .with_body(cur.trim_end().to_string())
                .by("scan_content"),
        );
    }
    out
}

/// Markdown ATX heading (`#`..`######` + space) → title text.
fn heading_text(line: &str) -> Option<String> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
        let title = line[hashes..].trim();
        if !title.is_empty() {
            return Some(title.to_string());
        }
    }
    None
}

/// 1-based source line of a node, for the candidate record. Falls back to 0
/// when the span carries no line (a verbatim/token-only fragment), which is
/// recorded as a missing line rather than invented.
fn loc<T: syn::spanned::Spanned>(node: &T) -> At {
    At {
        line: node.span().start().line,
    }
}

struct At {
    line: usize,
}

/// One call site the parser saw, with everything world-level resolution needs
/// to decide it. The scanner cannot decide it: a bare callee may be defined in
/// any file of the workspace, and a method name means nothing without knowing
/// what owns it. So the scanner records the evidence and the world resolves it.
struct CallSite {
    /// Last path segment: the name to bind.
    name: String,
    /// `Some(Type)` for `Type::method()`, `Some(mod)` for `mod::fn()`,
    /// `None` for an unqualified call.
    qualifier: Option<String>,
    /// `Some(self)`/`Some(Self)` for a self-receiver; the impl owner is
    /// resolved here in the scanner, which is the only place that sees it.
    owner: Option<String>,
    /// Receiver text for a method call, verbatim (`s`, `&self`, `Vec::new()`).
    receiver: String,
    /// `true` when the name is a free function or an associated call, `false`
    /// for `receiver.method()`.
    path_call: bool,
    line: usize,
}

/// Render a receiver expression back to the text the source wrote, for the
/// candidate record. Structural cases only; anything else is reported as
/// `<expr>` so a reviewer can see it was not silently dropped.
fn expr_text(e: &syn::Expr) -> String {
    match e {
        syn::Expr::Path(p) => p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        syn::Expr::Field(f) => format!(
            "{}.{}",
            expr_text(&f.base),
            match &f.member {
                syn::Member::Named(i) => i.to_string(),
                syn::Member::Unnamed(_) => "*".to_string(),
            }
        ),
        syn::Expr::MethodCall(m) => format!("{}.{}()", expr_text(&m.receiver), m.method),
        syn::Expr::Call(c) => format!("{}()", expr_text(&c.func)),
        syn::Expr::Reference(r) => format!("&{}", expr_text(&r.expr)),
        syn::Expr::Paren(p) => expr_text(&p.expr),
        syn::Expr::Index(i) => format!("{}[]", expr_text(&i.expr)),
        syn::Expr::Unary(u) => match &*u.expr {
            syn::Expr::Path(p) if matches!(u.op, syn::UnOp::Deref(_)) => {
                let last = p.path.segments.last().map(|s| s.ident.to_string());
                format!("*{}", last.unwrap_or_default())
            }
            other => expr_text(other),
        },
        _ => "<expr>".to_string(),
    }
}

/// The type a receiver expression names, when the source states it
/// syntactically. Deliberately shallow: parameter types (`poll(g: &Gauge)`) and
/// `let` bindings from a path constructor (`let s = Shape::new(3)`). Anything
/// needing data-flow analysis — field-access chains, `match` bindings,
/// generic instantiation — returns `None` and the call stays an unresolved
/// candidate. That is the plan's stated residual, and it is the reason
/// UNKNOWN is preferred over WRONG.
fn receiver_type(
    bindings: &std::collections::BTreeMap<String, String>,
    recv: &syn::Expr,
) -> Option<String> {
    match recv {
        syn::Expr::Path(p) if p.qself.is_none() => {
            let first = p.path.segments.first()?.ident.to_string();
            match first.as_str() {
                // `self`/`Self` bind through the impl owner, not a binding.
                "self" | "Self" => None,
                _ => bindings.get(&first).cloned(),
            }
        }
        syn::Expr::Reference(r) => receiver_type(bindings, &r.expr),
        syn::Expr::Paren(p) => receiver_type(bindings, &p.expr),
        // `(*g).read()` — dereferencing is exactly how the receiver becomes the
        // thing the parameter type named.
        syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
            receiver_type(bindings, &u.expr)
        }
        _ => None,
    }
}

/// Last segment of a type path (`Gauge`, `dyn Measurable` → `Measurable`),
/// seeing through references and parentheses.
fn path_type_name(t: &syn::Type) -> Option<String> {
    match t {
        syn::Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
        syn::Type::Reference(r) => path_type_name(&r.elem),
        syn::Type::Paren(p) => path_type_name(&p.elem),
        // `&dyn Mover` is a reference to a trait object: the
        // principal trait bound is the type a dispatch site names.
        // Without this arm a `dyn` receiver recorded no type at
        // all, and its method calls resolved as bare unique names.
        syn::Type::TraitObject(t) => t
            .bounds
            .iter()
            .filter_map(|b| {
                if let syn::TypeParamBound::Trait(pb) = b {
                    pb.path.segments.last().map(|s| s.ident.to_string())
                } else {
                    None
                }
            })
            .next(),
        _ => None,
    }
}

/// Syntactic call evidence.
///
/// The scanner emits two things:
///
/// * `rel|CALLS|{file}::{caller}|{callee}` — a direct edge the scanner itself is
///   certain about, exactly as before. These observations are unchanged, so the
///   world keeps resolving them the way it always has.
/// * `rel|MAY_CALL|{file}::{caller}|{name}` — an unresolved call site, with a
///   JSON body carrying the method/function kind, receiver text, qualifier, impl
///   owner, line, language and provenance. The world's fold resolves these
///   against every entity in the workspace and emits `CALLS` (unique), `MAY_CALL`
///   to each real candidate (ambiguous), or nothing (impossible).
///
/// Dropping unresolved call sites instead — which is what this did before
/// 2026-10-07 — made `physis.delta.affected` report zero callers for anything
/// called across a file boundary, and the licensed N=32 benchmark measured
/// caller recall 0.132 for exactly that reason.
fn rust_calls(text: &str, rel: &str, _defs: &[(usize, String)]) -> Vec<Observation> {
    use std::collections::{BTreeMap, BTreeSet};
    use syn::visit::Visit;
    let Ok(file) = syn::parse_file(text) else {
        return vec![];
    };
    // Definitions straight from the parse, not from the line scanner. The line
    // scanner misses `impl A { pub fn n(..) .. }` written on one line, which let
    // a duplicated name look unique and produced a wrong edge. Identity of the
    // emitted definition observations is untouched; only this count is honest.
    let mut ast_defs: Vec<String> = vec![];
    struct Defs<'a>(&'a mut Vec<String>);
    impl<'ast> Visit<'ast> for Defs<'_> {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            self.0.push(f.sig.ident.to_string());
            syn::visit::visit_item_fn(self, f);
        }
        fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
            self.0.push(f.sig.ident.to_string());
            syn::visit::visit_impl_item_fn(self, f);
        }
    }
    Defs(&mut ast_defs).visit_file(&file);
    // Trait names in this file. A call whose receiver or qualifier
    // names a trait is dynamic dispatch: the callee depends on which
    // impl sits behind the reference, so no amount of local name
    // uniqueness makes the site certain.
    let mut trait_names: BTreeSet<String> = BTreeSet::new();
    struct TraitNames<'a>(&'a mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for TraitNames<'_> {
        fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
            self.0.insert(t.ident.to_string());
            syn::visit::visit_item_trait(self, t);
        }
    }
    TraitNames(&mut trait_names).visit_file(&file);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for name in &ast_defs {
        *counts.entry(name.clone()).or_insert(0) += 1;
    }
    let unique: BTreeSet<String> = counts
        .iter()
        .filter(|(_, n)| **n == 1)
        .map(|(name, _)| name.clone())
        .collect();
    // The OWNED_BY census and the call walk are the same parse, so they run
    // over one `syn::File`.

    /// Local bindings that carry a syntactically stated type, plus the
    /// `self`-receiver owner of the enclosing impl block.
    struct Env {
        bound: BTreeSet<String>,
        types: BTreeMap<String, String>,
        owner: Option<String>,
    }
    struct Collect<'e> {
        env: &'e mut Env,
        found: Vec<CallSite>,
    }
    impl<'ast> Visit<'ast> for Collect<'_> {
        fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {} // nested fns attribute to themselves
        fn visit_local(&mut self, l: &'ast syn::Local) {
            // `let s = crate::shapes::Shape::new(3);` — the constructor path
            // names the type. This is what resolves `s.area()` in the corpus.
            if let syn::Pat::Ident(pat) = &l.pat {
                if let Some(init) = &l.init {
                    if let syn::Expr::Call(c) = &*init.expr {
                        if let syn::Expr::Path(p) = &*c.func {
                            if p.path.segments.len() >= 2 {
                                let ty =
                                    p.path.segments[p.path.segments.len() - 2].ident.to_string();
                                self.env.types.insert(pat.ident.to_string(), ty);
                            }
                        }
                    }
                }
            }
            syn::visit::visit_local(self, l);
        }
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            let at = loc(call);
            if let syn::Expr::Path(path) = call.func.as_ref() {
                if path.qself.is_none() {
                    let parts: Vec<String> = path
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .collect();
                    if let (1, Some(name)) = (parts.len(), parts.first()) {
                        if !self.env.bound.contains(name) {
                            self.found.push(CallSite {
                                name: name.clone(),
                                qualifier: None,
                                owner: None,
                                receiver: name.clone(),
                                path_call: true,
                                line: at.line,
                            });
                        }
                    } else if let Some((name, rest)) = parts.split_last() {
                        // `Type::m` / `mod::fn` — carry the qualifier so the
                        // world can look for a type, a module or a crate.
                        let qualifier = if rest.len() == 1 {
                            Some(rest[0].clone())
                        } else {
                            rest.last().cloned()
                        };
                        if parts[0] == "crate" || parts[0] == "self" || parts[0] == "super" {
                            if let Some(m) = self.env.owner.clone() {
                                self.found.push(CallSite {
                                    name: name.clone(),
                                    qualifier: Some(m.clone()),
                                    owner: Some(m),
                                    receiver: parts.join("::"),
                                    path_call: true,
                                    line: at.line,
                                });
                                syn::visit::visit_expr_call(self, call);
                                return;
                            }
                        }
                        if !self.env.bound.contains(name) {
                            self.found.push(CallSite {
                                name: name.clone(),
                                qualifier,
                                owner: None,
                                receiver: parts.join("::"),
                                path_call: true,
                                line: at.line,
                            });
                        }
                    }
                }
            }
            syn::visit::visit_expr_call(self, call);
        }
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            let at = loc(call);
            let method = call.method.to_string();
            let receiver = expr_text(&call.receiver);
            let is_self = matches!(
                receiver.as_str(),
                "self" | "Self" | "&self" | "&mut self" | "&Self" | "&mut Self"
            );
            // `receiver_type` is the syntactic type of the receiver when the
            // source states one. `dyn` receivers yield None by construction:
            // their bindings were never recorded, so dispatch stays unresolved.
            let rty = receiver_type(&self.env.types, &call.receiver);
            // NO shadow guard here, unlike a path call. A method name is
            // resolved against the receiver's type, not the value namespace, so
            // `let area = s.area();` does not make `s.area()` ambiguous — and
            // applying the path-call guard here silently deleted exactly the
            // calls worth resolving.
            {
                self.found.push(CallSite {
                    name: method.clone(),
                    qualifier: rty.clone(),
                    owner: if is_self { self.env.owner.clone() } else { rty },
                    receiver,
                    path_call: false,
                    line: at.line,
                });
            }
            syn::visit::visit_expr_method_call(self, call);
        }
        /// syn never descends into a macro's token stream, so a call written
        /// inside a macro argument was invisible: `assert!(f(x))` produced no
        /// call site at all, and the world reported the caller as absent
        /// (measured 2026-11-05: 2 of 13 live callers of `append_observations`,
        /// one of them an `assert!` in a test). Re-parse the tokens as a
        /// comma-separated expression list and visit them with this same
        /// visitor; macros whose tokens are not expressions (custom DSLs,
        /// `lazy_static!`-style item bodies) still abstain rather than guess.
        ///
        /// shortcut: tokens that parse as expressions but are never executed
        /// (`quote!`-style code emitters) can contribute candidates. No such
        /// macro exists in this workspace; revisit if one is added.
        fn visit_expr_macro(&mut self, m: &'ast syn::ExprMacro) {
            self.macro_arg_calls(&m.mac);
        }
        /// `assert!(f(x));` as a statement is `Stmt::Macro`, not `Expr::Macro`;
        /// the same re-parse applies.
        fn visit_stmt_macro(&mut self, m: &'ast syn::StmtMacro) {
            self.macro_arg_calls(&m.mac);
        }
    }
    impl Collect<'_> {
        fn macro_arg_calls(&mut self, mac: &syn::Macro) {
            use syn::parse::Parser as _;
            let parsed = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
                .parse2(mac.tokens.clone());
            if let Ok(exprs) = parsed {
                for expr in &exprs {
                    syn::visit::visit_expr(self, expr);
                }
            }
        }
    }

    struct Functions<'a> {
        rel: &'a str,
        unique: &'a BTreeSet<String>,
        traits: &'a BTreeSet<String>,
        out: Vec<Observation>,
    }
    impl Functions<'_> {
        /// Emit the certain direct edges plus one candidate per call site.
        fn record(&mut self, caller: &str, owner: Option<&str>, sites: Vec<CallSite>) {
            let mut emitted: BTreeSet<String> = BTreeSet::new();
            for site in sites {
                if site.name == caller {
                    continue;
                }
                // Certainty the scanner can establish alone: a qualified call, or
                // a bare name this file defines exactly once. Unchanged from the
                // pre-2026-10-07 behaviour, so existing edges are preserved —
                // except that a TRAIT never counts as certainty, in either
                // position: `Mover::m` and `mover.m()` where `mover: &dyn Mover`
                // name no single impl, so they publish as candidates the world
                // resolves (the candidate carries the trait name, and the world
                // publishes a labelled MAY_CALL for it).
                let direct = match (&site.qualifier, site.path_call) {
                    (Some(q), true) => !self.traits.contains(q),
                    (Some(q), false) => {
                        !self.traits.contains(q) && self.unique.contains(&site.name)
                    }
                    (None, true) | (None, false) => self.unique.contains(&site.name),
                };
                if direct {
                    // The direct CALLS key keeps the identity it has always had:
                    // the bare name for a method call, and the qualified path for
                    // a path call. The resolved type travels in the MAY_CALL
                    // candidate body instead, so adding receiver typing did not
                    // move any existing observation key.
                    let callee = match (&site.qualifier, site.path_call) {
                        (Some(q), true) => format!("{q}::{}", site.name),
                        _ => site.name.clone(),
                    };
                    if emitted.insert(callee.clone()) {
                        self.out.push(
                            Observation::new(
                                "rust",
                                format!("rel|CALLS|{}::{caller}|{callee}", self.rel),
                            )
                            .with_body(format!("{}::{caller} calls {callee}", self.rel))
                            .by("scan_rust"),
                        );
                    }
                }
                // The candidate carries the evidence the world needs. `owner` is
                // the impl's self type for a self-receiver; a `dyn` receiver
                // resolves to None and stays unresolved by design.
                let body = serde_json::json!({
                    "kind": if site.path_call { "path" } else { "method" },
                    "name": site.name,
                    "qualifier": site.qualifier,
                    "owner": site.owner.clone().or_else(|| owner.map(|o| o.to_string())),
                    "receiver": site.receiver,
                    "line": site.line,
                    "language": "rust",
                    "provenance": "scan_rust",
                    "status": "unresolved",
                });
                self.out.push(
                    Observation::new(
                        "rust",
                        format!("rel|MAY_CALL|{}::{caller}|{}", self.rel, site.name),
                    )
                    .with_body(body.to_string())
                    .by("scan_rust"),
                );
            }
        }
        fn body(&mut self, sig: &syn::Signature, block: &syn::Block, owner: Option<&str>) {
            let caller = sig.ident.to_string();
            let mut env = Env {
                bound: BTreeSet::new(),
                types: BTreeMap::new(),
                owner: owner.map(|o| o.to_string()),
            };
            // Parameter types: `poll(g: &Gauge)` is what resolves `g.read()`.
            // A `dyn Trait` parameter is recorded as unresolved instead.
            struct Params<'a> {
                env: &'a mut Env,
            }
            impl<'ast> Visit<'ast> for Params<'_> {
                fn visit_fn_arg(&mut self, arg: &'ast syn::FnArg) {
                    if let syn::FnArg::Typed(t) = arg {
                        if let syn::Pat::Ident(pat) = &*t.pat {
                            let name = pat.ident.to_string();
                            // `&dyn Trait` records the TRAIT name, not the
                            // concrete type: `measurable.measure()` binds to the
                            // trait's method, and if the workspace has several
                            // impls of that trait the result is ambiguous and
                            // stays a labelled candidate rather than a guess.
                            if let Some(ty) = path_type_name(&t.ty) {
                                self.env.types.insert(name, ty);
                            }
                        }
                    }
                    syn::visit::visit_fn_arg(self, arg);
                }
            }
            Params { env: &mut env }.visit_signature(sig);
            struct Bindings(BTreeSet<String>);
            impl<'ast> Visit<'ast> for Bindings {
                fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
                    self.0.insert(p.ident.to_string());
                    syn::visit::visit_pat_ident(self, p);
                }
            }
            let mut bound = Bindings(BTreeSet::new());
            bound.visit_signature(sig);
            bound.visit_block(block);
            env.bound = bound.0;
            let mut collect = Collect {
                env: &mut env,
                found: vec![],
            };
            collect.visit_block(block);
            self.record(&caller, owner, collect.found);
        }
    }
    impl<'ast> Visit<'ast> for Functions<'_> {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            self.body(&f.sig, &f.block, None);
        }
        /// The enclosing impl's self type is the only thing that makes
        /// `self.m()` resolvable, so it is read here and threaded down. A trait
        /// impl binds on the concrete type (`impl Measurable for Shape`), which
        /// is what lets `self.area()` inside `measure` reach `Shape::area`.
        fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
            // `self_ty` is the concrete type in both `impl Type` and
            // `impl Trait for Type`, which is exactly what owns the methods.
            let owner = match &*i.self_ty {
                syn::Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
                _ => None,
            };
            for it in &i.items {
                if let syn::ImplItem::Fn(f) = it {
                    self.body(&f.sig, &f.block, owner.as_deref());
                }
            }
        }
    }
    let mut functions = Functions {
        rel,
        unique: &unique,
        traits: &trait_names,
        out: vec![],
    };
    functions.visit_file(&file);
    // `impl Type { fn m }` → `OWNED_BY`, for every inherent impl in the file.
    // World-level call resolution reads these to bind `Type::m` and `self.m()`
    // to a real definition without re-parsing anything.
    let mut owns = Owns { rel, out: vec![] };
    owns.visit_file(&file);
    functions.out.extend(owns.out);
    // Names this one file defines more than once. The world id is
    // `symbol:{file}::{name}` — no scope, no line — so the derivation merges
    // them; recording the collision here, from the parse, is what lets a reader
    // know the merge happened instead of trusting a caller set that may belong
    // to two different functions. Emitted as its own observation so it survives
    // in the log and shows up in `changes`.
    for (name, n) in counts.iter().filter(|(_, n)| **n > 1) {
        functions.out.push(
            Observation::new("rust", format!("ambiguous:{rel}::{name}"))
                .with_body(format!(
                    "{n} definitions in this file share the name `{name}`; \
                     symbol:{rel}::{name} is a merge of them"
                ))
                .by("scan_rust"),
        );
    }
    functions.out.push(
        Observation::new("rust", format!("relations-scanned:{rel}"))
            .with_body(content_fingerprint(text.as_bytes()))
            .by("scan_rust"),
    );
    functions.out
}

/// `rel|OWNED_BY|{file}|{Type}::{method}` for every inherent-impl method.
struct Owns<'a> {
    rel: &'a str,
    out: Vec<Observation>,
}
impl<'ast> syn::visit::Visit<'ast> for Owns<'_> {
    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        // An inherent impl owns its methods under the concrete type. A trait
        // impl owns them under the TRAIT: that is the binding a `&dyn Trait`
        // receiver needs, and when several impls exist the method name resolves
        // to more than one definition and stays an honest candidate.
        let owner = match i.trait_.as_ref() {
            Some((_, path, _)) => path.segments.last().map(|s| s.ident.to_string()),
            None => match &*i.self_ty {
                syn::Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
                _ => None,
            },
        };
        if let Some(ty) = owner {
            for it in &i.items {
                if let syn::ImplItem::Fn(f) = it {
                    self.out.push(
                        Observation::new(
                            "rust",
                            format!("rel|OWNED_BY|{}|{}::{}", self.rel, ty, f.sig.ident),
                        )
                        .with_body(format!("{ty} owns {}", f.sig.ident))
                        .by("scan_rust"),
                    );
                }
            }
        }
        syn::visit::visit_item_impl(self, i);
    }
}

fn parse_use_seg(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let rest = line.trim_start_matches("use ").trim_end_matches(';').trim();
    if rest.is_empty() {
        return out;
    }
    // Brace form first (comma-split would shred it): `prefix::{a, b}`.
    if let Some((prefix, braced)) = rest.split_once("::{") {
        let Some(inner) = braced.strip_suffix('}') else {
            return out;
        };
        if inner.contains('{') || inner.contains('}') {
            return out;
        } // nested: skip
        for item in inner.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            // `self` alone imports the prefix itself; `as` renames don't
            // change the imported path.
            let item = item.split_whitespace().next().unwrap_or("");
            if item.is_empty() {
                continue;
            }
            if item == "self" {
                out.push(prefix.trim().to_string());
            } else {
                out.push(format!("{}::{item}", prefix.trim()));
            }
        }
        return out;
    }
    for part in rest.split(',') {
        let p = part.trim();
        if !p.is_empty() && !p.contains('{') && !p.contains('}') {
            out.push(p.to_string());
        }
    }
    out
}

/// `impl Trait for Type` → (Trait, Type).
fn parse_impl_for(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    let p = t.strip_prefix("impl ")?;
    let after = p.split_once(" for ")?;
    let trait_ = after
        .0
        .trim()
        .split(['<', ' '])
        .next()
        .filter(|s| !s.is_empty())?
        .to_string();
    let ty = after
        .1
        .split(['<', ' ', '{', '('])
        .next()
        .filter(|s| !s.is_empty())?
        .to_string();
    Some((trait_, ty))
}

/// Git invocation for a repository we are observing.
///
/// The `safe.directory` trust entry is scoped to this single call through git's
/// environment config, and is never written to the user's global config:
/// observing a checkout owned by another user (CI runner, container, read-only
/// mirror) must not require weakening git security for every repository on the
/// machine.
fn git_for(repo: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(repo);
    c.env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "safe.directory")
        .env("GIT_CONFIG_VALUE_0", repo.to_string_lossy().to_string());
    c
}

fn git_observations(repo: &Path, limit: usize) -> Vec<Observation> {
    let mut out = Vec::new();
    let Ok(prefix) = git_for(repo).args(["rev-parse", "--show-prefix"]).output() else {
        return out;
    };
    if !prefix.status.success() {
        return out;
    }
    let mut log = git_for(repo);
    log.args(["log", &format!("-{limit}"), "--format=%H%x1f%aI%x1f%s"]);
    if !prefix.stdout.is_empty() && prefix.stdout != b"\n" {
        log.args(["--", "."]);
    }
    let log = log.output();
    let Ok(log) = log else { return out };
    if !log.status.success() {
        return out;
    }
    let text = String::from_utf8_lossy(&log.stdout).to_string();
    let mut rows: Vec<(String, chrono::DateTime<chrono::Utc>, String)> = Vec::new();
    for line in text.lines() {
        let mut f = line.split('\u{1f}');
        let (Some(h), Some(t), Some(s)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let Ok(at) = chrono::DateTime::parse_from_rfc3339(t) else {
            continue;
        };
        rows.push((h.to_string(), at.with_timezone(&chrono::Utc), s.to_string()));
    }
    for (i, (hash, at, subject)) in rows.iter().enumerate() {
        let dur = rows
            .get(i + 1)
            .map(|(_, prev, _)| (*at - *prev).num_milliseconds().max(0) as u64);
        let mut o = Observation::new("git", hash.clone())
            .with_body(subject.clone())
            .by("scan_git");
        o.at = *at;
        o.duration_ms = dur;
        out.push(o);
    }
    out.reverse();
    let branch = git_for(repo).args(["branch", "--show-current"]).output();
    if let Ok(b) = branch {
        if b.status.success() {
            let name = String::from_utf8_lossy(&b.stdout).trim().to_string();
            if !name.is_empty() {
                out.push(Observation::new("git", format!("branch:{name}")).by("scan_git"));
            }
        }
    }
    let status = git_for(repo)
        .args(["status", "--porcelain", "--", "."])
        .output();
    if let Ok(s) = status {
        if s.status.success() {
            for line in String::from_utf8_lossy(&s.stdout).lines().take(200) {
                if line.trim().is_empty() {
                    continue;
                }
                out.push(Observation::new("git", format!("worktree:{line}")).by("scan_git"));
            }
        }
    }
    out
}

/// `file --CHANGED_IN--> commit` edges: one subprocess per log, parsing
/// name-only output so files link to their last-modifying commit. Ties the
/// source graph to history (Stage 3 target edge set).
fn git_changed_in(repo: &Path, limit: usize) -> Vec<Observation> {
    let mut out = Vec::new();
    // One subprocess over ALL branches (--all). The record separator (`%x1e`)
    // prefixes each commit header, so a merge with no changed files cannot bleed
    // into the next commit: such a merge emits no `--name-only` lines and
    // therefore no blank line before the next header, and a blank-line split
    // read that next hash as a changed file
    // (`file:<next-hash> --CHANGED_IN--> commit:<merge>`). Newest-first; we
    // reverse so the oldest commit's files land earliest in the observation seq
    // (stable ordering for the ledger).
    let res = git_for(repo)
        .args([
            "log",
            "--all",
            &format!("-{limit}"),
            "--name-only",
            "--relative",
            "--pretty=format:%x1e%H",
            "--",
            ".",
        ])
        .output();
    let Ok(res) = res else { return out };
    if !res.status.success() {
        return out;
    };
    let text = String::from_utf8_lossy(&res.stdout);
    let blocks: Vec<&str> = text.split('\x1e').collect();
    for block in blocks.iter().rev() {
        let mut lines = block.lines();
        let Some(hash) = lines.next() else { continue };
        let hash = hash.trim();
        if hash.is_empty() || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue; // not a commit header; malformed record
        }
        for line in lines {
            let f = line.trim();
            if f.is_empty() {
                continue;
            }
            out.push(
                Observation::new("rust", format!("rel|CHANGED_IN|{f}|{hash}"))
                    .with_body(format!("file {f} changed in commit {hash}"))
                    .by("scan_git"),
            );
        }
    }
    out
}

/// Resolve cross-crate `use` targets to owning packages (D1).
///
/// The walk emits `rel|IMPORTS|{file}|{module}` with raw module paths
/// (`physis_query::X`, `crate::y`, `std::…`). The scale lift needs crate
/// endpoints, but a module path is not a file path — so this post-pass maps
/// first segments to workspace packages:
/// - `crate`/`self`/`super` → the importing file's own package (intra-crate;
///   skipped — the lift excludes self-edges anyway).
/// - `{crate_name}` → the workspace package whose name lowercases to it
///   (`physis-query` ↔ `physis_query`). Emitted only when it DIFFERS from
///   the importer's package: `rel|IMPORTS_CRATE|{file}|{pkg}`.
/// - anything else (std, external crates, unresolvable) → skipped, reported
///   by absence, never guessed.
///
/// Package locations come from the walk's own `package:` observations
/// (`version:{ver} at {cargo_toml_rel}`); file ownership is the nearest
/// ancestor Cargo.toml dir (longest-prefix match).
fn resolve_import_crates(observations: &[Observation]) -> Vec<Observation> {
    // dir → package name, from `package:{pkg}` / body `version:{ver} at {rel}`.
    let mut pkg_dirs: Vec<(String, String)> = Vec::new(); // (dir, pkg)
    for o in observations {
        let Some(pkg) = o.subject.strip_prefix("package:") else {
            continue;
        };
        let Some(at) = o.body.strip_prefix("version:") else {
            continue;
        };
        let Some(rel) = at.split_once(" at ").map(|(_, r)| r.trim()) else {
            continue;
        };
        let dir = rel.strip_suffix("/Cargo.toml").unwrap_or("").to_string();
        pkg_dirs.push((dir, pkg.to_string()));
    }
    if pkg_dirs.is_empty() {
        return Vec::new();
    }
    // Crate import name: package name with `-` → `_` (Rust path rules).
    let module_of = |pkg: &str| pkg.replace('-', "_");
    let owner_of = |file: &str| -> Option<String> {
        pkg_dirs
            .iter()
            .filter(|(dir, _)| {
                dir.is_empty() || file == dir.as_str() || file.starts_with(&format!("{dir}/"))
            })
            .max_by_key(|(dir, _)| dir.len())
            .map(|(_, pkg)| pkg.clone())
    };
    let mut out = Vec::new();
    for o in observations {
        let Some(rest) = o.subject.strip_prefix("rel|IMPORTS|") else {
            continue;
        };
        let Some((file, module)) = rest.split_once('|') else {
            continue;
        };
        let seg = module.split("::").next().unwrap_or("");
        if seg.is_empty() {
            continue;
        }
        let owner = owner_of(file);
        let target_pkg = if matches!(seg, "crate" | "self" | "super") {
            None // intra-crate by construction — the lift excludes self-edges
        } else {
            pkg_dirs
                .iter()
                .map(|(_, p)| p)
                .find(|p| module_of(p) == seg)
                .cloned()
        };
        let (Some(owner), Some(target)) = (owner, target_pkg) else {
            continue;
        };
        if owner == target {
            continue;
        } // same crate, no cross-crate fact
        out.push(
            Observation::new("rust", format!("rel|IMPORTS_CRATE|{file}|{target}"))
                .with_body(format!(
                    "file {file} uses crate {target} (imported {module})"
                ))
                .by("scan_resolve"),
        );
    }
    out
}
/// TypeScript/JavaScript module specifiers, resolved against the files the
/// walk actually saw.
///
/// The ES module grammar writes a specifier (`./util`, `../shared/x`,
/// `react`), which is not an id and joins with nothing: left alone it became
/// `symbol:./util`, a phantom entity that inflated the graph and made every
/// import unanswerable. This pass turns each specifier into the thing it
/// names:
///
/// - `./util` → the file it resolves to (`src/util.ts`, `src/util/index.ts`, …)
///   via `rel|IMPORTS_FILE|{file}|{target}`, matching Node's resolution order.
///   A relative specifier that resolves to no observed file is DROPPED, and
///   its absence is the report — guessing a target is how a phantom returns.
/// - `react`, `@scope/pkg`, `pkg/sub` → the package name via
///   `rel|IMPORTS_PKG|{file}|{package}` (the engine creates the `package:`
///   entity, the same way `IMPORTS_CRATE` does for Rust).
/// - bindings (`import { helper } from "./util"`) are re-targeted to the
///   resolved file/package so call resolution can bind a bare call to the
///   module the file actually imported it from: `rel|IMPORTS_NAME|{file}|…`.
///   A binding whose module did not resolve is dropped with it — an
///   unresolved import must not silently widen a call's scope.
///
/// The raw `rel|IMPORTS|{file}|{specifier}` observation is removed for these
/// files: the resolved forms replace it, and keeping both would leave the
/// phantom entity in place while pretending to have fixed it.
///
/// Non-relative specifiers are tried against the tree's own `tsconfig.json` /
/// `jsconfig.json` (`compilerOptions.paths`, then `baseUrl`) before falling
/// back to a package: a Next.js repo writes `@/lib/orders` for `lib/orders.ts`,
/// and reading that as the package `@/lib` was a phantom, not an abstention.
///
/// Go is handled by [`resolve_go_packages`] and python submodules by the
/// `from pkg import sub` branch below; both feed the same namespace-binding
/// contract so a dotted callee (`pkg.Fn`) can resolve.
fn resolve_module_specifiers(observations: &mut Vec<Observation>, root: &Path) {
    // Every file the walk saw, for relative resolution.
    let files: std::collections::BTreeSet<String> = observations
        .iter()
        .filter_map(|o| o.subject.strip_prefix("file:").map(str::to_string))
        .collect();
    if files.is_empty() {
        return;
    }
    // Path aliases, read from the config files the walk already saw: a nested
    // `web/tsconfig.json` applies to `web/**` and not to the rest of the tree.
    let ts_configs = ts_configs(root, &files);
    let mut resolved: Vec<Observation> = Vec::new();
    let mut drop_subjects: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    // (file, specifier) → resolved target, filled from the import edges so the
    // bindings can be re-pointed without re-parsing the source.
    let mut module_target: std::collections::BTreeMap<(String, String), String> =
        std::collections::BTreeMap::new();

    let ts_imports: Vec<(String, String)> = observations
        .iter()
        .filter(|o| o.source.0 == "typescript")
        .filter_map(|o| {
            let rest = o.subject.strip_prefix("rel|IMPORTS|")?;
            let (file, spec) = rest.split_once('|')?;
            Some((file.to_string(), spec.to_string()))
        })
        .collect();

    for (file, spec) in ts_imports {
        drop_subjects.insert(format!("rel|IMPORTS|{file}|{spec}"));
        // (target, whether the target is a file in this tree). A path alias
        // resolves to a FILE even though the specifier does not start with
        // `.`, which is exactly the case that used to become `package:@/lib`.
        let resolution: Option<(String, bool)> =
            if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
                resolve_relative(&files, &file, &spec).map(|f| (f, true))
            } else if let Some(hit) = resolve_ts_alias(&ts_configs, &files, &file, &spec) {
                Some((hit, true))
            } else {
                // A bare specifier names a package (the first path segment, or the
                // first two for a scope), never a file in this tree.
                Some((package_of(&spec), false))
            };
        let Some((target, is_file)) = resolution else {
            // Unresolved relative import: no edge, and no binding scope either.
            continue;
        };
        module_target.insert((file.clone(), spec.clone()), target.clone());
        let subject = if is_file {
            format!("rel|IMPORTS_FILE|{file}|{target}")
        } else {
            format!("rel|IMPORTS_PKG|{file}|{target}")
        };
        resolved.push(
            Observation::new("typescript", subject)
                .with_body(format!("file imports {target} (from {spec})"))
                .by("scan_resolve"),
        );
    }

    for o in observations.iter() {
        if o.source.0 != "typescript" {
            continue;
        }
        let Some(rest) = o.subject.strip_prefix("rel|IMPORTS_NAME|") else {
            continue;
        };
        // Subject shape: `{file}|{module}::{local}` — split the `|` first, or
        // the module stays glued to the file and every lookup misses.
        let Some((file, tail)) = rest.split_once('|') else {
            continue;
        };
        let Some((_module_in_subject, local)) = tail.rsplit_once("::") else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<serde_json::Value>(&o.body) else {
            continue;
        };
        let Some(module) = meta.get("module").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(target) = module_target.get(&(file.to_string(), module.to_string())) else {
            drop_subjects.insert(o.subject.clone());
            continue;
        };
        let mut repointed = meta.clone();
        repointed["resolved"] = serde_json::Value::String(target.clone());
        drop_subjects.insert(o.subject.clone());
        resolved.push(
            Observation::new(
                "typescript",
                format!("rel|IMPORTS_NAME|{file}|{target}::{local}"),
            )
            .with_body(repointed.to_string())
            .by("scan_resolve"),
        );
    }

    // Python imports: the same phantom rule as TS. Every raw
    // `rel|IMPORTS|{file}|{module}` the scanner emitted used to survive to
    // the fold, whose IMPORTS arm minted a `symbol:<module>` entity that
    // joined with nothing — for stdlib, third-party AND in-tree modules
    // (docs/plans/2026-11-18-python-import-resolution.md). Resolve to a
    // file in the tree, else name a package; the raw specifier is dropped
    // either way, because keeping it keeps the phantom.
    let python_imports: Vec<(String, String)> = observations
        .iter()
        .filter(|o| o.source.0 == "python")
        .filter_map(|o| {
            let rest = o.subject.strip_prefix("rel|IMPORTS|")?;
            let (file, module) = rest.split_once('|')?;
            Some((file.to_string(), module.to_string()))
        })
        .collect();
    let mut py_module_target: std::collections::BTreeMap<(String, String), String> =
        std::collections::BTreeMap::new();
    for (file, module) in python_imports {
        drop_subjects.insert(format!("rel|IMPORTS|{file}|{module}"));
        if let Some(target) = resolve_python_module(&files, &file, &module) {
            py_module_target.insert((file.clone(), module.clone()), target.clone());
            resolved.push(
                Observation::new("python", format!("rel|IMPORTS_FILE|{file}|{target}"))
                    .with_body(format!("file imports {target} (from {module})"))
                    .by("scan_resolve"),
            );
        } else if !module.starts_with('.') {
            // Absolute and not in the tree: the top-level segment names a
            // package, the same contract as a TS bare specifier. A relative
            // miss is dropped entirely — guessing a target is how a phantom
            // returns.
            let package = module.split('.').next().unwrap_or(&module).to_string();
            py_module_target.insert((file.clone(), module.clone()), package.clone());
            resolved.push(
                Observation::new("python", format!("rel|IMPORTS_PKG|{file}|{package}"))
                    .with_body(format!("file imports {package} (from {module})"))
                    .by("scan_resolve"),
            );
        }
    }
    // Python import bindings re-point to the resolved target, the same rule
    // as the TS pass: a binding whose module did not resolve is dropped with
    // it, and a package target stays a package (the fold's
    // `resolve_imported` then correctly finds no workspace callee).
    for o in observations.iter() {
        if o.source.0 != "python" {
            continue;
        }
        let Some(rest) = o.subject.strip_prefix("rel|IMPORTS_NAME|") else {
            continue;
        };
        let Some((file, rest)) = rest.split_once('|') else {
            continue;
        };
        let Some((module, local)) = rest.split_once("::") else {
            continue;
        };
        let Some(meta) = serde_json::from_str::<serde_json::Value>(&o.body).ok() else {
            continue;
        };
        // `from pkg import sub` where `sub` is a MODULE (`from app.routes import
        // orders`, `app/routes/orders.py`): the binding names a module object, so
        // it resolves to the submodule's file and becomes a namespace binding,
        // not a name inside `pkg`. A same-named attribute in an `__init__.py`
        // would be the other reading; the tree has files, not attributes, and a
        // submodule is the claim this scan can actually cite.
        if meta.get("kind").and_then(|v| v.as_str()) == Some("named") {
            let dotted = format!("{module}.{local}");
            if let Some(hit) = resolve_python_submodule(&files, file, &dotted) {
                drop_subjects.insert(o.subject.clone());
                resolved.push(
                    Observation::new("python", format!("rel|IMPORTS_FILE|{file}|{hit}"))
                        .with_body(format!("file imports {hit} (from {module})"))
                        .by("scan_resolve"),
                );
                let mut repointed = meta.clone();
                repointed["resolved"] = serde_json::Value::String(hit.clone());
                repointed["exported"] = serde_json::Value::String("*".into());
                repointed["kind"] = serde_json::Value::String("namespace".into());
                resolved.push(
                    Observation::new("python", format!("rel|IMPORTS_NAME|{file}|{hit}::{local}"))
                        .with_body(repointed.to_string())
                        .by("scan_resolve"),
                );
                continue;
            }
        }
        let Some(target) = py_module_target.get(&(file.to_string(), module.to_string())) else {
            drop_subjects.insert(o.subject.clone());
            continue;
        };
        let mut repointed = meta.clone();
        repointed["resolved"] = serde_json::Value::String(target.clone());
        drop_subjects.insert(o.subject.clone());
        resolved.push(
            Observation::new(
                "python",
                format!("rel|IMPORTS_NAME|{file}|{target}::{local}"),
            )
            .with_body(repointed.to_string())
            .by("scan_resolve"),
        );
    }

    resolve_go_packages(
        observations,
        root,
        &files,
        &mut resolved,
        &mut drop_subjects,
    );

    observations.retain(|o| !drop_subjects.contains(&o.subject));
    observations.extend(resolved);
}

/// Go: an import names a PACKAGE, and a package is a directory.
///
/// `import "acme/shop/internal/orders"` in a module declared `module
/// acme/shop` (read from the `go.mod` the walk saw) is the directory
/// `internal/orders`, so the fact recorded is
/// `file --IMPORTS--> package:internal/orders` — the true relation. A file->file
/// edge would have to pick one of the package's files and would then claim the
/// importer names that file, which Go's syntax never says. External and
/// standard-library paths name packages that are not in the tree and get the
/// same edge shape, like a TS bare specifier.
///
/// The binding (`IMPORTS_NAME`, `exported: "*"`) carries the same target plus
/// `"package_dir": true`, which is what lets a dotted callee (`orders.Handle()`)
/// resolve to the definition in that directory. The raw
/// `rel|IMPORTS|{file}|{path}` observation is dropped: left in place it minted
/// `symbol:acme/shop/…`, a phantom that joined with nothing.
fn resolve_go_packages(
    observations: &[Observation],
    root: &Path,
    files: &std::collections::BTreeSet<String>,
    resolved: &mut Vec<Observation>,
    drop_subjects: &mut std::collections::BTreeSet<String>,
) {
    // (directory, module path) from every go.mod the walk saw.
    let mut modules: Vec<(String, String)> = Vec::new();
    for rel in files {
        if rel.rsplit('/').next().unwrap_or(rel) != "go.mod" {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(rel)) else {
            continue;
        };
        let Some(module) = text.lines().find_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("module ")
                .or_else(|| line.strip_prefix("module\t"))?;
            let module = rest.trim().trim_matches('"');
            (!module.is_empty()).then(|| module.to_string())
        }) else {
            continue;
        };
        let dir = rel
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        modules.push((dir, module));
    }
    modules.sort();

    // (file, import path) → (package id, the directory that implements it when
    // the package is in the tree)
    let mut targets: std::collections::BTreeMap<(String, String), (String, Option<String>)> =
        std::collections::BTreeMap::new();
    let raw: Vec<(String, String)> = observations
        .iter()
        .filter(|o| o.source.0 == "go")
        .filter_map(|o| {
            let rest = o.subject.strip_prefix("rel|IMPORTS|")?;
            let (file, path) = rest.split_once('|')?;
            Some((file.to_string(), path.to_string()))
        })
        .collect();
    for (file, path) in raw {
        drop_subjects.insert(format!("rel|IMPORTS|{file}|{path}"));
        let owner = modules
            .iter()
            .filter(|(dir, _)| {
                dir.is_empty() || file == dir.as_str() || file.starts_with(&format!("{dir}/"))
            })
            .max_by_key(|(dir, _)| dir.len());
        let mut in_tree = None;
        if let Some((dir, module)) = owner {
            let rest = if path == module.as_str() {
                Some("")
            } else {
                path.strip_prefix(&format!("{module}/"))
            };
            if let Some(rest) = rest {
                let pkg_dir = [dir.as_str(), rest]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("/");
                // A package exists only if the walk saw a file in it.
                let prefix = if pkg_dir.is_empty() {
                    String::new()
                } else {
                    format!("{pkg_dir}/")
                };
                let has_go = files.iter().any(|f| {
                    f.ends_with(".go")
                        && f.strip_prefix(&prefix)
                            .is_some_and(|tail| !tail.contains('/'))
                });
                if has_go {
                    // The module root has no directory name to use; the module
                    // path is the package's identity in the world, and `""` is
                    // the directory a caller's symbols must match against.
                    let id = if pkg_dir.is_empty() {
                        module.clone()
                    } else {
                        pkg_dir.clone()
                    };
                    in_tree = Some((id, pkg_dir.clone()));
                }
            }
        }
        let (target, dir) = match in_tree {
            Some((id, dir)) => (id, Some(dir)),
            // Outside this module: the import path is the package's identity,
            // and no directory in this tree implements it.
            None => (path.clone(), None),
        };
        targets.insert((file.clone(), path.clone()), (target.clone(), dir));
        resolved.push(
            Observation::new("go", format!("rel|IMPORTS_PKG|{file}|{target}"))
                .with_body(format!("file imports package {target} (from {path})"))
                .by("scan_resolve"),
        );
    }

    for o in observations.iter() {
        if o.source.0 != "go" {
            continue;
        }
        let Some(rest) = o.subject.strip_prefix("rel|IMPORTS_NAME|") else {
            continue;
        };
        let Some((file, tail)) = rest.split_once('|') else {
            continue;
        };
        let Some((path, local)) = tail.rsplit_once("::") else {
            continue;
        };
        let Some(meta) = serde_json::from_str::<serde_json::Value>(&o.body).ok() else {
            continue;
        };
        drop_subjects.insert(o.subject.clone());
        let Some((target, dir)) = targets.get(&(file.to_string(), path.to_string())) else {
            continue;
        };
        let mut repointed = meta.clone();
        repointed["resolved"] = serde_json::Value::String(target.clone());
        repointed["package_dir"] = match dir {
            Some(dir) => serde_json::Value::String(dir.clone()),
            None => serde_json::Value::Null,
        };
        resolved.push(
            Observation::new("go", format!("rel|IMPORTS_NAME|{file}|{target}::{local}"))
                .with_body(repointed.to_string())
                .by("scan_resolve"),
        );
    }
}

/// A `tsconfig.json` / `jsconfig.json`, reduced to the two fields that resolve a
/// non-relative import to a file in this tree.
struct TsConfig {
    /// Directory the config lives in (relative, `""` at the tree root).
    dir: String,
    /// Directory `paths` targets are joined against: `baseUrl` when declared,
    /// else the config's own directory.
    base: String,
    /// `compilerOptions.paths`, pattern → replacement targets.
    paths: Vec<(String, Vec<String>)>,
    /// `baseUrl` was declared, so a non-relative specifier is also tried as a
    /// path below it (TypeScript resolves `baseUrl` before `node_modules`).
    has_base_url: bool,
}

fn is_ts_config_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    stem == "tsconfig"
        || stem == "jsconfig"
        || stem
            .strip_prefix("tsconfig.")
            .is_some_and(|s| !s.is_empty())
        || stem
            .strip_prefix("jsconfig.")
            .is_some_and(|s| !s.is_empty())
}

/// Read every tsconfig/jsconfig the walk saw. A config that declares neither
/// `paths` nor `baseUrl` resolves nothing and is skipped.
fn ts_configs(root: &Path, files: &std::collections::BTreeSet<String>) -> Vec<TsConfig> {
    let mut out = Vec::new();
    for rel in files {
        if !is_ts_config_name(rel.rsplit('/').next().unwrap_or(rel)) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(rel)) else {
            continue;
        };
        // tsconfig is JSONC: comments and trailing commas are legal and common.
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&jsonc(&text)) else {
            continue;
        };
        let Some(opts) = value.get("compilerOptions") else {
            continue;
        };
        let dir = rel
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        let base_url = opts.get("baseUrl").and_then(|b| b.as_str());
        let base = match base_url {
            Some(b) => join_path(&dir, b),
            None => dir.clone(),
        };
        let mut paths = Vec::new();
        if let Some(map) = opts.get("paths").and_then(|p| p.as_object()) {
            for (pattern, targets) in map {
                let targets: Vec<String> = targets
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.as_str())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if !targets.is_empty() {
                    paths.push((pattern.clone(), targets));
                }
            }
            // Serde's map order is not the file's. Longest pattern first is the
            // order TypeScript's own "most specific prefix" rule picks anyway.
            paths.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        }
        if paths.is_empty() && base_url.is_none() {
            continue;
        }
        out.push(TsConfig {
            dir,
            base,
            paths,
            has_base_url: base_url.is_some(),
        });
    }
    out
}

/// JSON with the two things tsconfig allows and `serde_json` does not:
/// `//` / `/* */` comments and trailing commas.
fn jsonc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut in_str = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        if c == ',' {
            // Defer the comma: if the next non-space character closes the
            // object/array, it was a trailing comma.
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if !matches!(chars.get(j), Some('}') | Some(']')) {
                out.push(',');
            }
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.into_iter().collect()
}

/// `dir` + `spec` with `.`/`..` folded, no filesystem access (`files` is the
/// authority on what exists).
fn join_path(dir: &str, spec: &str) -> String {
    let mut stack: Vec<&str> = if spec.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

/// Resolve a non-relative specifier through the nearest tsconfig/jsconfig.
///
/// `paths` patterns are tried longest-first (TypeScript's most-specific rule);
/// a pattern only resolves if a target exists as a file, else `None` is
/// returned and the caller falls back to reading the specifier as a package —
/// an alias that names nothing is not a licence to guess a file.
fn resolve_ts_alias(
    configs: &[TsConfig],
    files: &std::collections::BTreeSet<String>,
    importer: &str,
    spec: &str,
) -> Option<String> {
    if spec.starts_with('.') || configs.is_empty() {
        return None;
    }
    let importer_dir = importer.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    // The nearest config whose directory contains the importer, which is how a
    // monorepo's `web/tsconfig.json` stops applying outside `web/`.
    let config = configs
        .iter()
        .filter(|c| {
            c.dir.is_empty()
                || importer_dir == c.dir
                || importer_dir.starts_with(&format!("{}/", c.dir))
        })
        .max_by_key(|c| c.dir.len())?;
    for (pattern, targets) in &config.paths {
        let Some(wildcard) = alias_wildcard(pattern, spec) else {
            continue;
        };
        for target in targets {
            let substituted = match target.split_once('*') {
                Some((pre, post)) => format!("{pre}{wildcard}{post}"),
                None => target.clone(),
            };
            if let Some(file) = resolve_path(files, &join_path(&config.base, &substituted)) {
                return Some(file);
            }
        }
    }
    if config.has_base_url {
        return resolve_path(files, &join_path(&config.base, spec));
    }
    None
}

/// The text a `paths` pattern's `*` captures, or `Some("")` for an exact
/// pattern. `None` when the specifier does not match the pattern.
fn alias_wildcard(pattern: &str, spec: &str) -> Option<String> {
    match pattern.split_once('*') {
        Some((pre, post)) => spec
            .strip_prefix(pre)
            .and_then(|rest| rest.strip_suffix(post))
            .map(str::to_string),
        None => (pattern == spec).then(String::new),
    }
}

/// Resolve a python module specifier to a file in the tree, or `None`.
///
/// Relative (`.`-prefixed, as tree-sitter reports `from .x import y`):
/// the base is the importing file's directory, one level up per extra
/// dot; there is no root fallback — a miss is a miss, never a guess.
/// Absolute: the importer's directory first, then the tree root
/// (python's `sys.path[0]`-then-cwd reality), because unlike Node a
/// python bare import commonly names the project's own module.
/// Dotted paths try the deepest existing prefix first.
fn resolve_python_module(
    files: &std::collections::BTreeSet<String>,
    importer: &str,
    module: &str,
) -> Option<String> {
    let dir = importer.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if let Some(rest) = module.strip_prefix('.') {
        let level = module.len() - rest.len();
        let mut stack: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        for _ in 1..level {
            stack.pop()?; // `..` past the root: no such module
        }
        let base = stack.join("/");
        py_module_file(files, &base, rest)
    } else if let Some(hit) = py_module_file(files, dir, module) {
        Some(hit)
    } else {
        py_module_file(files, "", module)
    }
}

/// `a.b.c` under `base`, matched EXACTLY: `<module>.py` or
/// `<module>/__init__.py`, never a shallower prefix.
///
/// [`py_module_file`] accepts the deepest existing prefix, which is right for
/// an import statement (`import a.b.c` still loads a) but wrong for deciding
/// whether `from pkg import name` named a SUBMODULE: prefix-matching made
/// `from app.db import query` “resolve” `app.db.query` to `app/db.py`, turning
/// a name binding into a namespace one and losing the call.
fn resolve_python_submodule(
    files: &std::collections::BTreeSet<String>,
    importer: &str,
    dotted: &str,
) -> Option<String> {
    let dir = importer.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if let Some(rest) = dotted.strip_prefix('.') {
        let level = dotted.len() - rest.len();
        let mut stack: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        for _ in 1..level {
            stack.pop()?; // `..` past the root: no such module
        }
        return py_exact_module_file(files, &stack.join("/"), rest);
    }
    py_exact_module_file(files, dir, dotted).or_else(|| py_exact_module_file(files, "", dotted))
}

fn py_exact_module_file(
    files: &std::collections::BTreeSet<String>,
    base: &str,
    module: &str,
) -> Option<String> {
    let segs: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return None;
    }
    let path = segs.join("/");
    let joined = if base.is_empty() {
        path
    } else {
        format!("{base}/{path}")
    };
    [format!("{joined}.py"), format!("{joined}/__init__.py")]
        .into_iter()
        .find(|c| files.contains(c))
}

/// `a.b.c` under `base`: for each prefix length, deepest first, accept
/// `<prefix>.py` or `<prefix>/__init__.py`. An empty module names the
/// package directory itself (`from . import x`).
fn py_module_file(
    files: &std::collections::BTreeSet<String>,
    base: &str,
    module: &str,
) -> Option<String> {
    let segs: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        let init = if base.is_empty() {
            "__init__.py".to_string()
        } else {
            format!("{base}/__init__.py")
        };
        return files.contains(&init).then_some(init);
    }
    for k in (1..=segs.len()).rev() {
        let prefix = segs[..k].join("/");
        let joined = if base.is_empty() {
            prefix
        } else {
            format!("{base}/{prefix}")
        };
        let file = format!("{joined}.py");
        if files.contains(&file) {
            return Some(file);
        }
        let init = format!("{joined}/__init__.py");
        if files.contains(&init) {
            return Some(init);
        }
    }
    None
}

/// The package a bare specifier names: `react` → `react`, `lodash/fp` →
/// `lodash`, `@scope/pkg/x` → `@scope/pkg`.
fn package_of(spec: &str) -> String {
    let mut segs = spec.split('/');
    let first = segs.next().unwrap_or(spec);
    if first.starts_with('@') {
        match segs.next() {
            Some(second) => format!("{first}/{second}"),
            None => first.to_string(),
        }
    } else {
        first.to_string()
    }
}

/// Resolve a relative specifier against the importing file, in Node's order:
/// the exact path, the extensionless path with each source extension, then a
/// directory index. Returns a path that exists in `files`, or `None`.
fn resolve_relative(
    files: &std::collections::BTreeSet<String>,
    importer: &str,
    spec: &str,
) -> Option<String> {
    let base = importer.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    // Join, then normalize `.`/`..` segments without touching the filesystem:
    // the file list is the authority, so a `..` that escapes the tree simply
    // resolves to nothing.
    let mut stack: Vec<&str> = Vec::new();
    if !base.is_empty() {
        stack.extend(base.split('/').filter(|s| !s.is_empty()));
    }
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop()?; // escaping the root: no such file
            }
            other => stack.push(other),
        }
    }
    resolve_path(files, &stack.join("/"))
}

/// A tree-relative path (already joined) → the file it names, in Node's order:
/// the exact path, the extensionless path with each source extension, then a
/// directory index. `None` when nothing by that name was observed.
fn resolve_path(files: &std::collections::BTreeSet<String>, joined: &str) -> Option<String> {
    const EXTS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
    if joined.is_empty() {
        return None;
    }
    let mut candidates = vec![joined.to_string()];
    for ext in EXTS {
        candidates.push(format!("{joined}.{ext}"));
    }
    for ext in EXTS {
        candidates.push(format!("{joined}/index.{ext}"));
    }
    candidates.into_iter().find(|c| files.contains(c))
}

/// Discover a tree. Deterministic: same tree, same observations (modulo
/// timestamps on fs entries, which carry mtime only in the body).
pub fn discover_tree(root: &Path, cfg: &DiscoverConfig) -> Discovered {
    discover_tree_with_blobs(root, cfg, None)
}

/// [`discover_tree`] with content-addressed blob retention: when `blobs_dir`
/// is `Some`, every text-candidate body within the configured caps is written
/// once to `<blobs>/<fnv-hex>` so `read`/`as-of` can still serve it after the
/// file is deleted. Dedup is by fnv — unchanged content costs nothing.
pub fn discover_tree_with_blobs(
    root: &Path,
    cfg: &DiscoverConfig,
    blobs_dir: Option<&Path>,
) -> Discovered {
    let mut d = Discovered::default();
    // Total bytes already in the archive, sized once per scan so the store
    // cap is enforced without rescanning the dir per file.
    let mut blob_bytes_used: u64 = match (cfg.blobs.as_ref(), blobs_dir) {
        (Some(_), Some(dir)) => std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| e.metadata().ok())
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
                    .sum::<u64>()
            })
            .unwrap_or(0),
        _ => 0,
    };
    // H0: the local host is part of the same world when asked for. Its
    // observations flow through the identical append + dedupe + snapshot path.
    if cfg.host {
        let scan = crate::host::collect_host();
        d.host = Some(scan.census);
        d.observations.extend(scan.observations);
    }
    // H1: the local desktop session is part of the same world when asked for.
    if cfg.activity {
        let scan = crate::activity::collect_activity();
        d.activity = Some(scan.census);
        d.observations.extend(scan.observations);
    }
    let root = root.to_path_buf();
    let excludes = Excludes::new(&cfg.excludes);
    let walker = walkdir::WalkDir::new(&root).follow_links(false).into_iter();
    let mut files_seen = 0usize;
    for entry in walker.filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        if skip_dir(&e.file_name().to_string_lossy())
            || is_build_output_dir(e.path())
            || is_nested_checkout(e.path())
        {
            return false;
        }
        // Absolute-path exclusions (the store keeping itself out of the
        // world, see `DiscoverConfig::exclude_paths`): component-wise
        // prefix match, so `/a/store` never catches `/a/storefront`. A
        // matching directory is pruned with its whole subtree.
        if cfg
            .exclude_paths
            .iter()
            .any(|excluded| e.path().starts_with(excluded))
        {
            return false;
        }
        if excludes.is_empty() {
            return true;
        }
        // `--exclude` globs: a name glob matches the basename, a
        // path glob the whole relative path. A matching directory is
        // pruned with its whole subtree.
        let rel = e.path().strip_prefix(&root).unwrap_or(e.path());
        let rel = rel.to_string_lossy();
        !excludes.skip(&rel, &e.file_name().to_string_lossy())
    }) {
        let Ok(entry) = entry else { continue };
        let path = entry.path().to_path_buf();
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        if entry.file_type().is_dir() {
            if entry.depth() > 0 {
                d.dirs += 1;
                d.observations
                    .push(Observation::new("fs", format!("dir:{rel}")).by("scan_fs"));
            }
            continue;
        }
        if entry.file_type().is_symlink() {
            files_seen += 1;
            if files_seen > cfg.max_files {
                d.truncated = true;
                break;
            }
            d.interpretation_refusals
                .push((rel, "symbolic links are not followed".into()));
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if is_credential_name(&entry.file_name().to_string_lossy()) {
            // Refused files still consume the walk budget, so a directory of
            // keys cannot make one scan unbounded.
            if d.refused_files >= cfg.max_files {
                d.truncated = true;
                break;
            }
            d.refused.push(rel.clone());
            d.refused_files += 1;
            continue;
        }
        files_seen += 1;
        if files_seen > cfg.max_files {
            d.truncated = true;
            break;
        }
        d.files += 1;
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mtime_ns = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        d.state.insert(rel.clone(), (size, mtime_ns));
        // Read-side incrementality: a file whose size and mtime match the last
        // scan cannot have changed content, so it is neither read nor parsed.
        // It is reported as skipped, never as absent — the caller's liveness
        // passes already have to distinguish "not read" from "gone".
        // Coverage is a property of the tree, not of what this pass read: a
        // skipped file is still a Rust file, and a report that said otherwise
        // would quietly shrink every language count.
        let is_rust = path.extension().and_then(|e| e.to_str()) == Some("rs");
        let source_lang = if is_rust {
            None
        } else {
            crate::lang::language_of(&rel)
        };
        if is_rust {
            d.rust_files += 1;
        } else if let Some(lang) = source_lang {
            d.parsed_files += 1;
            *d.code_files_by_language.entry(lang.source()).or_insert(0) += 1;
        }
        if cfg
            .previous
            .as_ref()
            .is_some_and(|prev| prev.get(&rel).is_some_and(|seen| *seen == (size, mtime_ns)))
        {
            d.skipped.push(format!("file:{rel}"));
            d.skipped_files += 1;
            continue;
        }
        // Content hash in the body, not just the size: the store's change
        // gate dedupes by (source, subject, body), so a size-only body makes
        // a same-size edit invisible to the world — the watcher fires, the
        // observe runs, and nothing is appended. fnv-1a is stable across Rust
        // versions (unlike DefaultHasher), which matters because the body is
        // persisted. Files over the read cap stay size-only and say so.
        //
        // The size is checked BEFORE the read: reading first and checking
        // afterwards made every scan pay the full size of every file in the
        // tree. A 550 MB pack in the workspace turned one scan into minutes
        // (the cap is 200 KB, so the file was never going to be hashed).
        let (body, fingerprint) = if size <= cfg.max_bytes_per_file {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    // Same value the body already carries, so the typed fact
                    // costs no second hash.
                    let fingerprint = content_fingerprint(&bytes);
                    // Blob retention (design: content persistence after
                    // deletion). Text candidates only — binaries stay
                    // metadata-only. Dedup by fnv; never evict; count
                    // store-cap refusals instead of failing the scan.
                    if let (Some(caps), Some(blobs_dir)) = (cfg.blobs.as_ref(), blobs_dir) {
                        if bytes.len() <= caps.per_file_bytes && std::str::from_utf8(&bytes).is_ok()
                        {
                            let hex = format!("{:016x}", fnv1a64(&bytes));
                            let target = blobs_dir.join(&hex);
                            if !target.exists() {
                                let used = blob_bytes_used + bytes.len() as u64;
                                if used <= caps.store_bytes as u64 {
                                    if std::fs::create_dir_all(blobs_dir).is_ok()
                                        && std::fs::write(&target, &bytes).is_ok()
                                    {
                                        blob_bytes_used = used;
                                    }
                                } else {
                                    d.blobs_skipped += 1;
                                }
                            }
                        }
                    }
                    (format!("bytes:{size} {fingerprint}"), Some(fingerprint))
                }
                Err(_) => (format!("bytes:{size}"), None),
            }
        } else {
            (format!("bytes:{size}"), None)
        };
        // Declared, not guessed: `prop_gaps` reads the kind from here, and the
        // three facts are what `physis:file` declares (minus the structural
        // four). An oversized file supplies no fingerprint because it was never
        // read — the gap is then true.
        let mut file_observation = Observation::new("fs", format!("file:{rel}"))
            .with_body(body)
            .prop("kind", "file")
            .prop("path", rel.to_string())
            .prop("bytes", size.to_string())
            .by("scan_fs");
        if let Some(fingerprint) = fingerprint {
            file_observation = file_observation.prop("fingerprint", fingerprint);
        }
        d.observations.push(file_observation);
        let name = entry.file_name().to_string_lossy().to_string();
        // npm manifests record the package directory the same way Cargo does:
        // without it a `package:` entity is a name with no location, and every
        // file in a monorepo collapses into the top-level directory.
        if name == "package.json" && size <= cfg.max_bytes_per_file {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some(pkg) = parse_json_name(&text) {
                    if !pkg.starts_with('@') || pkg.contains('/') {
                        d.observations.push(
                            Observation::new("npm", format!("package:{pkg}"))
                                .with_body(format!("at {rel}"))
                                .by("scan_npm"),
                        );
                    }
                }
            }
        }
        if name == "Cargo.toml" && size <= cfg.max_bytes_per_file {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some((pkg, ver)) = parse_package_name(&text) {
                    d.observations.push(
                        Observation::new("cargo", format!("package:{pkg}"))
                            .with_body(format!("version:{ver} at {rel}"))
                            .by("scan_cargo"),
                    );
                    for dep in parse_dependencies(&text) {
                        d.observations.push(
                            Observation::new("cargo", format!("dep:{pkg}->{dep}"))
                                .with_body(format!("{pkg} depends on {dep}"))
                                .by("scan_cargo"),
                        );
                    }
                }
                let fingerprint = content_fingerprint(text.as_bytes());
                let target = match parse_library_target(
                    &text,
                    path.parent().unwrap_or(&root),
                    cfg.max_bytes_per_file,
                ) {
                    Some(Some((lib_name, lib_path, library_fingerprint))) => {
                        format!("manifest:{fingerprint} library:{library_fingerprint} name:{lib_name} path:{lib_path}")
                    }
                    Some(None) => format!("manifest:{fingerprint} none"),
                    None => format!("manifest:{fingerprint} unknown"),
                };
                d.observations.push(
                    Observation::new("cargo", format!("lib-target:{rel}"))
                        .with_body(target)
                        .by("scan_cargo"),
                );
                let explicit_tests = match parse_explicit_test_targets(&text) {
                    Some(paths) => format!(
                        "manifest:{fingerprint} paths:{}",
                        serde_json::to_string(&paths).expect("test target paths serialize")
                    ),
                    None => format!("manifest:{fingerprint} unknown"),
                };
                d.observations.push(
                    Observation::new("cargo", format!("test-targets:{rel}"))
                        .with_body(explicit_tests)
                        .by("scan_cargo"),
                );
            }
        }
        if is_rust {
            // Symbol extraction gets its own cap. It shared the body cap, so a
            // file over `max_bytes_per_file` contributed NO symbols at all —
            // silently, because the file entity still exists while every name
            // inside it is unaddressable: `scan.rs` (206 KB) and `engine.rs`
            // (430 KB) of this tree answered no "where is X defined" question
            // (measured 2026-12-07, D0 c02/c03/c06/c07/c09). A line pass over
            // source is the cheap half of the scan; the chunk and doc-comment
            // lanes, which are what a cap actually protects against, keep the
            // tighter one unchanged.
            if size <= SYMBOL_SCAN_BYTES {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    d.observations.extend(rust_symbols(&path, &text, &rel));
                    if cfg.doc_comments && size <= cfg.max_bytes_per_file {
                        // Doc-derived primitives are a separate, lower-grade
                        // projection keyed by comment text; opt in via config.
                        d.observations.extend(rust_docs(&rel, &text));
                    }
                    if cfg.content && size <= cfg.max_bytes_per_file {
                        d.observations.extend(content_chunks(&rel, &text));
                    }
                }
            }
        } else if let Some(lang) = source_lang {
            // TypeScript and Python take the tree-sitter path. Same subject
            // grammar as Rust, so nothing downstream learns a new shape; the
            // `source` names the real grammar rather than borrowing "rust".
            if size <= cfg.max_bytes_per_file {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    d.observations
                        .extend(crate::lang::symbols(lang, &rel, &text));
                    if cfg.doc_comments {
                        d.observations.extend(crate::lang::docs(lang, &rel, &text));
                    }
                    if cfg.content {
                        d.observations.extend(content_chunks(&rel, &text));
                    }
                }
            }
        } else if cfg.doc_comments && is_text_document(&rel) {
            // Natural-language text files (.md/.txt/.rst): derive one `doc:`
            // primitive per paragraph — the same lower-grade `document:`
            // projection as source comments.
            if size <= cfg.max_bytes_per_file {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    d.observations.extend(text_docs(&rel, &text));
                }
            }
        } else if cfg.doc_comments && crate::document::is_pdf(&rel) {
            // PDFs go through the external `pdftotext`, so they stay behind the
            // same opt-in as prose: the default observe runs no subprocess. A
            // PDF with no readable text layer or no extractor yields one
            // `doc-unparsed:` receipt instead of an empty document.
            d.observations
                .extend(crate::document::pdf_passages(&rel, &path));
        } else if cfg.doc_comments && crate::email::is_email(&rel) {
            // Emails decode in-crate: headers, transfer encodings and
            // attachment names become ordinary `doc:` observations.
            d.observations
                .extend(crate::email::email_passages(&rel, &path));
        } else if cfg.doc_comments && crate::office::is_office(&rel) {
            // Office docs and spreadsheets go through the external `soffice`,
            // behind the same opt-in as PDFs.
            d.observations
                .extend(crate::office::office_passages(&rel, &path));
        } else if cfg.doc_comments && is_audio(&rel) {
            // Audio is not knowledge until something transcribes it. Observe
            // never calls whisper (it must stay off-model); one receipt marks
            // the file and points at the verb that adds the evidence.
            d.observations.push(
                Observation::new("doc-unparsed", format!("doc-unparsed:{rel}"))
                    .with_body(format!(
                        "audio file; evidence comes from `physis transcribe {}` (not run during observe)",
                        path.canonicalize()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|_| rel.to_string())
                    ))
                    .by("scan_audio"),
            );
        } else if is_shell_script(&rel) {
            // Shell scripts (.sh/.bash): no tree-sitter grammar here, so no
            // symbol projection. But a shell file is code, and this repo's
            // own harness is bash — gating its text behind `doc_comments`
            // (default off) would leave every script invisible to search.
            // Index the paragraphs unconditionally, same `doc:` grade as a
            // text file: searchable text, no fabricated structure.
            if size <= cfg.max_bytes_per_file {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    d.observations.extend(text_docs(&rel, &text));
                }
            }
        } else if cfg.all_text
            && !crate::email::is_email(&rel)
            && !crate::office::is_office(&rel)
            && !is_audio(&rel)
            && size <= cfg.max_bytes_per_file
        {
            // Arbitrary UTF-8 text: JSON, YAML, TOML, logs, configs, and any
            // extension no parser owns. Chunked as searchable `doc:` text so
            // the graph can navigate inside the file, not just to it. Raw .eml
            // is excluded — quoted-printable/base64 bodies would be chunked as
            // garbage before the real decoder ever saw them. Office extensions
            // are excluded too: .rtf is valid UTF-8 but its control words are
            // markup, and the office converter owns that file unconditionally.
            // Audio is excluded for the same ownership reason: a text file
            // named `.mp3` must never masquerade as prose beside its receipt.
            if let Ok(text) = std::fs::read_to_string(&path) {
                if looks_like_text(&text) {
                    d.observations.extend(text_docs(&rel, &text));
                }
            }
        }
    }
    d.observations
        .extend(git_observations(&root, cfg.git_log_limit));
    d.observations
        .extend(git_changed_in(&root, cfg.git_log_limit));
    d.observations.extend(harness_adapters());
    d.observations
        .extend(resolve_import_crates(&d.observations));
    resolve_module_specifiers(&mut d.observations, &root);
    d.observations.push(
        Observation::new("scan", "summary")
            .with_body(format!(
                "files:{} dirs:{} rust:{} parsed:{} truncated:{}",
                d.files, d.dirs, d.rust_files, d.parsed_files, d.truncated
            ))
            .by("scan_summary"),
    );
    d
}

/// Stage P16 — emit `adapter:` observations for harness binaries found on PATH
/// so the federation graph links physis-next to its external model harnesses.
/// Each observation records presence (available/degraded) + a delegation hint.
fn harness_adapters() -> Vec<Observation> {
    let mut out = Vec::new();
    for (id, bin, caps) in [
        ("jev-review", "jev_review", "scalar-feedback,review-loop"),
        ("hermes", "hermes", "orchestration,memory,skills"),
        ("opencode", "opencode", "coding,refactor,build-agent"),
    ] {
        let present = command_exists(bin);
        out.push(
            Observation::new("harness", format!("adapter:{id}"))
                .with_body(format!(
                    "status:{} command:{} capabilities:{}",
                    if present { "available" } else { "degraded" },
                    bin,
                    caps
                ))
                .by("scan_harness"),
        );
    }
    out
}

fn command_exists(bin: &str) -> bool {
    physis_config::env::system()
        .get_raw("PATH")
        .map(|p| std::env::split_paths(&p).any(|dir| dir.join(bin).exists()))
        .unwrap_or(false)
}

/// Stable entity id for a relative path.
pub fn file_entity(root: &Path, rel: &std::path::Path) -> (String, PathBuf) {
    let r = rel.to_string_lossy().to_string();
    let _ = root;
    (format!("file:{r}"), PathBuf::from(r))
}

#[cfg(test)]
mod tests {
    use super::{parse_explicit_test_targets, parse_library_target};

    #[test]
    fn explicit_cargo_test_targets_are_parsed_without_guessing_implicit_files() {
        assert_eq!(
            parse_explicit_test_targets(
                "[package]\nname='pkg'\nversion='0.1.0'\n[[test]]\nname='integration'\npath='tests/integration.rs'\n"
            ),
            Some(vec!["tests/integration.rs".into()])
        );
        assert_eq!(
            parse_explicit_test_targets(
                "[package]\nname='pkg'\nversion='0.1.0'\n[[test]]\nname='integration'\n"
            ),
            Some(vec!["tests/integration.rs".into()])
        );
        assert_eq!(
            parse_explicit_test_targets("[package]\nname='pkg'\nversion='0.1.0'\n"),
            Some(Vec::new()),
            "implicit targets are not asserted by this observation"
        );
        assert_eq!(
            parse_explicit_test_targets(
                "[package]\nname='pkg'\nversion='0.1.0'\n[[test]]\nname='bad'\npath='../outside.rs'\n"
            ),
            None,
            "paths escaping package root abstain"
        );
    }

    #[test]
    fn cargo_library_target_uses_effective_alias_and_path() {
        let root =
            std::env::temp_dir().join(format!("physis-cargo-lib-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/custom.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn default_target() {}\n").unwrap();
        let custom_fingerprint = content_fingerprint(b"pub fn f() {}\n");
        let default_fingerprint = content_fingerprint(b"pub fn default_target() {}\n");
        let manifest = r#"
[package]
name = "my-log"
version = "0.1.0"

[lib]
name = "actual_alias"
path = "src/custom.rs"
"#;
        assert_eq!(
            parse_library_target(manifest, &root, 1024),
            Some(Some((
                "actual_alias".into(),
                "src/custom.rs".into(),
                custom_fingerprint.clone(),
            )))
        );
        assert_eq!(
            parse_library_target(
                "[package]\nname=\"my-log\"\nversion=\"0.1.0\"\n[lib] # supported comment\nname=\"actual_alias\"\npath=\"src/custom.rs\"\n",
                &root,
                1024,
            ),
            Some(Some((
                "actual_alias".into(),
                "src/custom.rs".into(),
                custom_fingerprint.clone(),
            )))
        );
        for header in ["[ lib ]", "[\"lib\"]"] {
            let manifest = format!(
                "[package]\nname=\"my-log\"\nversion=\"0.1.0\"\n{header}\nname=\"actual_alias\"\npath=\"src/custom.rs\"\n"
            );
            assert_eq!(
                parse_library_target(&manifest, &root, 1024),
                Some(Some((
                    "actual_alias".into(),
                    "src/custom.rs".into(),
                    custom_fingerprint.clone(),
                )))
            );
        }
        assert_eq!(
            parse_library_target(
                "lib = { name = \"actual_alias\", path = \"src/custom.rs\" }\n[package]\nname=\"my-log\"\nversion=\"0.1.0\"\n",
                &root,
                1024,
            ),
            Some(Some((
                "actual_alias".into(),
                "src/custom.rs".into(),
                custom_fingerprint.clone(),
            )))
        );
        assert_eq!(
            parse_library_target(
                "[package]\nname=\"my-log\"\nversion=\"0.1.0\"\ndescription = \"\"\"\n[lib]\nname=\"fake_alias\"\npath=\"src/custom.rs\"\n\"\"\"\n",
                &root,
                1024,
            ),
            Some(Some((
                "my_log".into(),
                "src/lib.rs".into(),
                default_fingerprint,
            ))),
            "table-looking lines inside a multiline string are not a Cargo target"
        );
        assert_eq!(
            parse_library_target(
                "[package]\nname=\"my-log\"\nversion=\"0.1.0\"\n[lib]\nname=\"actual_alias\"\npath={ workspace = true }\n",
                &root,
                1024,
            ),
            None,
            "unrecognized manifest syntax must abstain"
        );
        assert_eq!(
            parse_library_target(
                "[package]\nname=\"my-log\"\nversion=\"0.1.0\"\n[lib]\ncrate-type=[\"cdylib\"]\npath=\"src/custom.rs\"\n",
                &root,
                1024,
            ),
            Some(None),
            "a native-only target is not an importable Rust crate"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn binary_only_package_has_no_library_target() {
        let root =
            std::env::temp_dir().join(format!("physis-cargo-bin-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        let manifest = "[package]\nname = \"my-log\"\nversion = \"0.1.0\"\n";
        assert_eq!(parse_library_target(manifest, &root, 1024), Some(None));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cargo_scan_emits_provenance_bearing_library_target() {
        let root = std::env::temp_dir().join(format!(
            "physis-cargo-scan-lib-target-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname=\"pkg-name\"\nversion=\"0.1.0\"\n[lib]\nname=\"actual_crate\"\npath=\"src/custom.rs\"\n[[test]]\nname=\"integration\"\npath=\"tests/integration.rs\"\n",
        )
        .unwrap();
        std::fs::write(root.join("src/custom.rs"), "pub fn exported() {}\n").unwrap();

        let discovered = super::discover_tree(&root, &super::DiscoverConfig::default());
        assert!(discovered.observations.iter().any(|observation| {
            observation.source.0 == "cargo"
                && observation.subject == "lib-target:Cargo.toml"
                && observation.body
                    == format!(
                        "manifest:{} library:{} name:actual_crate path:src/custom.rs",
                        content_fingerprint(
                            b"[package]\nname=\"pkg-name\"\nversion=\"0.1.0\"\n[lib]\nname=\"actual_crate\"\npath=\"src/custom.rs\"\n[[test]]\nname=\"integration\"\npath=\"tests/integration.rs\"\n"
                        ),
                        content_fingerprint(b"pub fn exported() {}\n")
                    )
                && observation.produced_by.as_deref() == Some("scan_cargo")
        }));
        assert!(discovered.observations.iter().any(|observation| {
            observation.source.0 == "cargo"
                && observation.subject == "test-targets:Cargo.toml"
                && observation.body
                    == format!(
                        "manifest:{} paths:[\"tests/integration.rs\"]",
                        content_fingerprint(
                            b"[package]\nname=\"pkg-name\"\nversion=\"0.1.0\"\n[lib]\nname=\"actual_crate\"\npath=\"src/custom.rs\"\n[[test]]\nname=\"integration\"\npath=\"tests/integration.rs\"\n"
                        )
                    )
                && observation.produced_by.as_deref() == Some("scan_cargo")
        }));
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname=\"pkg-name\"\nversion=\"0.1.0\"\n[lib]\npath={ workspace = true }\n",
        )
        .unwrap();
        let unsupported = super::discover_tree(&root, &super::DiscoverConfig::default());
        assert!(unsupported.observations.iter().any(|observation| {
            observation.subject == "lib-target:Cargo.toml"
                && observation.body.starts_with("manifest:fnv:")
                && observation.body.ends_with(" unknown")
                && observation.produced_by.as_deref() == Some("scan_cargo")
        }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn module_specifiers_resolve_to_files_and_packages() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!(
            "physis-modres-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src/lib")).unwrap();
        std::fs::write(dir.join("package.json"), "{\"name\":\"f\"}").unwrap();
        let mut f = std::fs::File::create(dir.join("src/util.ts")).unwrap();
        writeln!(f, "export function helper() {{}}").unwrap();
        let mut f = std::fs::File::create(dir.join("src/lib/index.ts")).unwrap();
        writeln!(f, "export function localFn() {{}}").unwrap();
        let mut f = std::fs::File::create(dir.join("src/app.ts")).unwrap();
        writeln!(
            f,
            "import {{ helper }} from \"./util\";\nimport {{ localFn }} from \"./lib\";\nimport {{ useState }} from \"react\";\nexport function caller() {{ helper(); localFn(); useState(); }}"
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|src/app.ts|src/util.ts"),
            "extensionless relative import must resolve to the file: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|src/app.ts|src/lib/index.ts"),
            "a directory import resolves to its index file: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_PKG|src/app.ts|react"),
            "a bare specifier names a package: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_NAME|src/app.ts|src/util.ts::helper"),
            "the binding is re-pointed at the resolved module: {subjects:?}"
        );
        // The raw specifier is gone: keeping it would keep the phantom entity.
        assert!(
            !subjects
                .iter()
                .any(|s| s.starts_with("rel|IMPORTS|src/app.ts|./")),
            "raw specifier must not survive resolution: {subjects:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python_imports_resolve_to_files_and_packages_not_phantom_symbols() {
        // Red-first for the python-import-resolution plan
        // (docs/plans/2026-11-18-python-import-resolution.md): python
        // imports were never resolved, so every module name survived as a
        // raw `rel|IMPORTS` and the fold minted a phantom `symbol:<module>`
        // entity — for stdlib (`json`), third-party (`numpy`) AND in-tree
        // modules (`leaderboard`), degrading the world model the context
        // packets are built from.
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!(
            "physis-pyres-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        let mut f = std::fs::File::create(dir.join("leaderboard.py")).unwrap();
        writeln!(f, "def ranked(items):\n    return items").unwrap();
        let mut f = std::fs::File::create(dir.join("pkg/__init__.py")).unwrap();
        write!(f, "").unwrap();
        let mut f = std::fs::File::create(dir.join("pkg/helpers.py")).unwrap();
        writeln!(f, "def assist():\n    return 1").unwrap();
        let mut f = std::fs::File::create(dir.join("pkg/app.py")).unwrap();
        writeln!(
            f,
            "import json\nimport numpy\nfrom leaderboard import ranked\nfrom .helpers import assist\nfrom . import missing_module\n\ndef run():\n    return ranked(assist())"
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        // In-tree absolute import resolves to the file (python-specific:
        // bare imports commonly name the project's own module).
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|pkg/app.py|leaderboard.py"),
            "in-tree absolute import must resolve to its file: {subjects:?}"
        );
        // In-tree relative import resolves to the sibling file.
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|pkg/app.py|pkg/helpers.py"),
            "relative import must resolve to the sibling file: {subjects:?}"
        );
        // stdlib/third-party bare names become packages, never symbols.
        assert!(
            subjects.contains(&"rel|IMPORTS_PKG|pkg/app.py|json"),
            "stdlib import must name a package: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_PKG|pkg/app.py|numpy"),
            "third-party import must name a package: {subjects:?}"
        );
        // The raw specifiers are gone: keeping them keeps the phantoms.
        assert!(
            !subjects
                .iter()
                .any(|s| s.starts_with("rel|IMPORTS|pkg/app.py|")),
            "raw python import must not survive resolution: {subjects:?}"
        );
        // A relative import that resolves to nothing is dropped, not guessed.
        assert!(
            !subjects
                .iter()
                .any(|s| s.starts_with("rel|IMPORTS_FILE|pkg/app.py|missing")),
            "unresolved relative import must be absent: {subjects:?}"
        );
        // Import BINDINGS: python `from X import y` now records one, and
        // scan_resolve re-points it at the resolved target so bare-call
        // resolution is import-driven rather than workspace-unique.
        assert!(
            subjects.contains(&"rel|IMPORTS_NAME|pkg/app.py|leaderboard.py::ranked"),
            "binding must be re-pointed at the resolved file: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_NAME|pkg/app.py|pkg/helpers.py::assist"),
            "relative binding must be re-pointed too: {subjects:?}"
        );
        // A stdlib import binds a NAMESPACE (`import json` → the module
        // object), whose target is a package: no workspace callee, no guess.
        let json = d
            .observations
            .iter()
            .find(|o| o.subject == "rel|IMPORTS_NAME|pkg/app.py|json::json")
            .expect("a plain import binds its module name");
        let meta: serde_json::Value = serde_json::from_str(&json.body).unwrap();
        assert_eq!(meta["exported"], "*", "a module import binds a namespace");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Next.js repo writes `@/lib/orders` for `lib/orders.ts`; the alias is
    /// declared in `tsconfig.json` under `compilerOptions.paths`. Before this,
    /// the specifier was read as the package `@/lib` and the file edge (and
    /// the call binding behind it) silently vanished.
    #[test]
    fn tsconfig_path_aliases_resolve_to_files() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!(
            "physis-tsalias-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::create_dir_all(dir.join("app")).unwrap();
        // JSONC: comments and a trailing comma, both legal in a tsconfig.
        std::fs::write(
            dir.join("tsconfig.json"),
            "{\n  // base of the alias map\n  \"compilerOptions\": {\n    \"baseUrl\": \".\",\n    \"paths\": {\n      \"@/*\": [\"./*\"], // the Next.js default\n      \"~lib/*\": [\"./lib/*\"],\n    },\n  },\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("lib/orders.ts"),
            "export function listOrders() {}\n",
        )
        .unwrap();
        let mut f = std::fs::File::create(dir.join("app/page.tsx")).unwrap();
        writeln!(
            f,
            "import {{ listOrders }} from \"@/lib/orders\";\nimport {{ ghost }} from \"@/lib/ghost\";\nexport default function Page() {{ return listOrders(); }}"
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|app/page.tsx|lib/orders.ts"),
            "an aliased specifier must resolve to the file it names: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_NAME|app/page.tsx|lib/orders.ts::listOrders"),
            "and the binding must be re-pointed, or the call cannot resolve: {subjects:?}"
        );
        assert!(
            !subjects.iter().any(|s| s.starts_with("rel|IMPORTS|")),
            "the raw specifier must not survive resolution: {subjects:?}"
        );
        // An alias that names nothing resolves to nothing — never to a guess.
        assert!(
            !subjects
                .iter()
                .any(|s| s.starts_with("rel|IMPORTS_FILE|app/page.tsx|lib/ghost")),
            "a missing aliased target must not be invented: {subjects:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `tsconfig` that declares no `paths` still resolves `baseUrl`-relative
    /// specifiers, the same way TypeScript does.
    #[test]
    fn tsconfig_base_url_resolves_bare_specifiers() {
        let dir = std::env::temp_dir().join(format!(
            "physis-tsbase-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src/shared")).unwrap();
        std::fs::write(
            dir.join("tsconfig.json"),
            "{\"compilerOptions\":{\"baseUrl\":\"./src\"}}",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/shared/money.ts"),
            "export function fmt() {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/view.ts"),
            "import { fmt } from \"shared/money\";\nexport function view() { fmt(); }\n",
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|src/view.ts|src/shared/money.ts"),
            "baseUrl resolves a non-relative specifier to a file: {subjects:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Go imports a PACKAGE, and a package is a directory resolved against the
    /// module path in `go.mod`. The fact is `file --IMPORTS--> package:<dir>`,
    /// and the binding carries the directory so `orders.Handle()` can bind.
    #[test]
    fn go_package_imports_resolve_against_the_module_path() {
        let dir = std::env::temp_dir().join(format!(
            "physis-gores-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("cmd/server")).unwrap();
        std::fs::create_dir_all(dir.join("internal/orders")).unwrap();
        std::fs::write(dir.join("go.mod"), "module acme/shop\n\ngo 1.21\n").unwrap();
        std::fs::write(
            dir.join("internal/orders/handler.go"),
            "package orders\n\nfunc Handle() int { return 1 }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("cmd/server/main.go"),
            "package main\n\nimport (\n\t\"fmt\"\n\t\"acme/shop/internal/orders\"\n)\n\nfunc main() {\n\torders.Handle()\n\tfmt.Println(\"x\")\n}\n",
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subjects.contains(&"rel|IMPORTS_PKG|cmd/server/main.go|internal/orders"),
            "an in-module Go import names the package directory: {subjects:?}"
        );
        assert!(
            subjects.contains(&"rel|IMPORTS_PKG|cmd/server/main.go|fmt"),
            "a standard-library import names a package outside the tree: {subjects:?}"
        );
        assert!(
            !subjects.iter().any(|s| s.starts_with("rel|IMPORTS|")),
            "the raw import path must not survive as a phantom symbol: {subjects:?}"
        );
        let binding = d
            .observations
            .iter()
            .find(|o| o.subject == "rel|IMPORTS_NAME|cmd/server/main.go|internal/orders::orders")
            .expect("the package alias must be recorded as a namespace binding");
        let meta: serde_json::Value = serde_json::from_str(&binding.body).unwrap();
        assert_eq!(meta["exported"], "*", "a package binds a namespace");
        assert_eq!(
            meta["package_dir"], "internal/orders",
            "the binding must carry the directory the package lives in"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `from pkg import sub` where `sub` is a module binds a module object, so
    /// it resolves to the submodule's file as a namespace binding — the other
    /// reading (a name inside `pkg`) is what used to lose `orders.get_orders()`.
    #[test]
    fn python_from_package_import_submodule_binds_a_namespace() {
        let dir = std::env::temp_dir().join(format!(
            "physis-pysub-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("app/routes")).unwrap();
        std::fs::write(
            dir.join("app/routes/orders.py"),
            "def get_orders(token):\n    return []\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("app/main.py"),
            "from app.routes import orders\n\ndef app():\n    return orders.get_orders(\"t\")\n",
        )
        .unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            subjects.contains(&"rel|IMPORTS_FILE|app/main.py|app/routes/orders.py"),
            "the submodule must resolve to its file: {subjects:?}"
        );
        let binding = d
            .observations
            .iter()
            .find(|o| o.subject == "rel|IMPORTS_NAME|app/main.py|app/routes/orders.py::orders")
            .expect("the submodule binding must point at the submodule file");
        let meta: serde_json::Value = serde_json::from_str(&binding.body).unwrap();
        assert_eq!(meta["exported"], "*");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unresolved_relative_import_is_absent_not_guessed() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!(
            "physis-modres-miss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut f = std::fs::File::create(dir.join("src/app.ts")).unwrap();
        writeln!(f, "import {{ ghost }} from \"./ghost\";").unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let subjects: Vec<&str> = d.observations.iter().map(|o| o.subject.as_str()).collect();
        assert!(
            !subjects.iter().any(|s| s.starts_with("rel|IMPORTS")),
            "a module that does not exist resolves to nothing, never to a guess: {subjects:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_function_calls_are_not_strings_or_shadowed_values() {
        let code = r#"
pub fn item() {}
pub fn caller() { item(); }
pub fn decoy() {
    let text = "item()";
    // item();
    /* item(); */
}
pub fn shadowed() { let item = || {}; item(); }
"#;
        let calls: Vec<_> = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs")
            .into_iter()
            .filter(|o| o.subject.starts_with("rel|CALLS|"))
            .map(|o| o.subject)
            .collect();
        assert_eq!(calls, vec!["rel|CALLS|src/lib.rs::caller|item"]);
    }

    /// A visibility qualifier or a modifier must not hide a
    /// definition: `pub(crate) fn`, `pub(super) fn`, `async fn`,
    /// `const fn`, `unsafe fn` and their combinations define symbols
    /// too, and the `{rel}#{lineno}:fn {name}` ids are what
    /// `symbol:` queries resolve against. Skipping them made e.g.
    /// `symbol:crates/physis-query/src/lib.rs::strip_root_tag`
    /// (a `pub(crate) fn`) unresolvable.
    #[test]
    fn qualified_and_modified_fns_are_indexed_as_definitions() {
        let code = r#"
pub(crate) fn crate_only() {}
pub(super) fn parent_only() {}
async fn sleeper() {}
const fn constant() {}
unsafe fn raw() {}
pub async fn public_sleeper() {}
pub const fn public_constant() {}
pub(crate) async unsafe fn kitchen_sink() {}
"#;
        let defs: Vec<_> = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs")
            .into_iter()
            .filter(|o| o.subject.starts_with("src/lib.rs#") && o.subject.contains(":fn "))
            .map(|o| o.subject)
            .collect();
        assert_eq!(
            defs,
            vec![
                "src/lib.rs#2:fn crate_only",
                "src/lib.rs#3:fn parent_only",
                "src/lib.rs#4:fn sleeper",
                "src/lib.rs#5:fn constant",
                "src/lib.rs#6:fn raw",
                "src/lib.rs#7:fn public_sleeper",
                "src/lib.rs#8:fn public_constant",
                "src/lib.rs#9:fn kitchen_sink",
            ]
        );
    }

    /// A method call is `Expr::MethodCall`, so the path-call visitor never saw
    /// it and `impact` reported no callers for the most common call shape in
    /// Rust. The licensed N=32 benchmark measured caller recall 0.121 because
    /// of it, and `physis-config::save_dirty` — genuinely called from
    /// `physis-mcp`'s `tools/areas/workspace.rs` — reported zero.
    ///
    /// The old behaviour was deliberate: a bare `object.item()` cannot say which
    /// type the receiver is, so recording it could invent an edge. The rule is
    /// narrowed rather than dropped — record the method name only when this file
    /// defines that name exactly once, which is what `known` holds.
    #[test]
    fn a_method_call_is_recorded_when_this_file_defines_its_name_once() {
        let code = r#"
pub fn save_dirty() {}
pub fn caller(cfg: &Cfg) { cfg.save_dirty(); }
"#;
        let calls: Vec<_> = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs")
            .into_iter()
            .filter(|o| o.subject.starts_with("rel|CALLS|"))
            .map(|o| o.subject)
            .collect();
        assert_eq!(
            calls,
            vec!["rel|CALLS|src/lib.rs::caller|save_dirty"],
            "the cross-crate caller shape that measured as zero"
        );
    }

    #[test]
    fn an_ambiguous_method_name_in_this_file_still_supplies_no_edge() {
        // Two definitions of `dimension` in this file: a free function and an
        // `impl` method. `obj.dimension()` cannot say which one is meant, so no
        // edge is the honest answer.
        let code = r#"
pub fn dimension() -> usize {
    1
}
pub struct A;
impl A {
    pub fn dimension(&self) -> usize {
        2
    }
}
pub fn caller(a: &A) {
    a.dimension();
}
"#;
        let calls: Vec<_> = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs")
            .into_iter()
            .filter(|o| o.subject.starts_with("rel|CALLS|"))
            .map(|o| o.subject)
            .collect();
        assert_eq!(calls, Vec::<String>::new(), "ambiguous name, no edge");
    }

    /// A local binding shadows a **path** call and must not shadow a **method**
    /// call, and the distinction is the whole point of this test.
    ///
    /// `save_dirty()` is a value-namespace lookup: a local `let save_dirty`
    /// genuinely takes precedence, so recording a call to the free function
    /// would be wrong. `other.save_dirty()` is a method lookup on the receiver's
    /// type, which no local variable can shadow — suppressing it deleted real
    /// calls, which is how `main` ended up with zero CALLS edges in the frozen
    /// benchmark corpus.
    ///
    /// This test previously asserted that BOTH forms are suppressed. That claim
    /// is false about Rust, and it was the mechanism behind the measured caller
    /// recall of 0.132.
    #[test]
    fn a_local_binding_shadows_a_path_call_but_not_a_method_call() {
        let code = r#"
pub fn save_dirty() {}
pub fn caller() {
    let save_dirty = || {};
    save_dirty();
    other.save_dirty();
}
"#;
        let obs = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs");
        let calls: Vec<_> = obs
            .iter()
            .filter(|o| o.subject.starts_with("rel|CALLS|"))
            .map(|o| o.subject.clone())
            .collect();
        assert_eq!(
            calls,
            vec!["rel|CALLS|src/lib.rs::caller|save_dirty"],
            "exactly one edge: the method call. The bare path call is shadowed \
             by the local binding and must contribute nothing."
        );
        // The shadowed path call is still recorded as a candidate, so the call
        // site itself stays visible in the log rather than vanishing.
        assert!(
            obs.iter()
                .any(|o| o.subject == "rel|MAY_CALL|src/lib.rs::caller|save_dirty"),
            "the call site must remain in the log as an unresolved candidate"
        );
    }

    /// A call written inside a macro argument is still a call.
    ///
    /// syn's visitor does not descend into macro token streams, so
    /// `assert!(helper())` and `println!("{}", other())` produced no call site
    /// at all — the world reported the caller as absent. Measured 2026-11-05:
    /// one of the two live callers the world missed for `append_observations`
    /// was `assert!(append_observations(…))` in a test.
    #[test]
    fn a_call_inside_a_macro_argument_is_a_call_site() {
        let code = r#"
pub fn helper() -> bool { true }
pub fn other() {}
pub fn caller() {
    assert!(helper());
    println!("{}", other());
}
"#;
        let obs = rust_symbols(std::path::Path::new("src/lib.rs"), code, "src/lib.rs");
        let calls: Vec<_> = obs
            .iter()
            .filter(|o| o.subject.starts_with("rel|CALLS|"))
            .map(|o| o.subject.clone())
            .collect();
        assert!(
            calls.contains(&"rel|CALLS|src/lib.rs::caller|helper".to_string()),
            "a call in assert! must be an edge: {calls:?}"
        );
        assert!(
            calls.contains(&"rel|CALLS|src/lib.rs::caller|other".to_string()),
            "a call in println! must be an edge: {calls:?}"
        );
    }
    use super::*;

    /// The skip list is a name denylist, so a cache or bundle directory that
    /// nobody added here gets walked by default. That is not hypothetical:
    /// `.physis-bundle` (506 MB of other repos' docs and agent chat exports)
    /// was indexed until it was measured and added. This test is the tripwire
    /// for the next one — it asserts the *categories*, so adding an entry is
    /// deliberate, and asserts ordinary source dirs are NOT skipped, so the
    /// list cannot grow into a blanket "ignore everything" and quietly starve
    /// the graph.
    #[test]
    fn skip_dir_covers_tool_state_but_not_source() {
        for tool_state in [
            ".git",
            ".target",
            "node_modules",
            ".venv",
            "venv",
            "dist",
            "build",
            ".physis-next",
            ".physis-act",
            ".physis-bundle",
            "worktrees",
            "__pycache__",
            ".pytest_cache",
            ".mypy_cache",
            ".ruff_cache",
            ".hypothesis",
            ".nox",
            ".tox",
            ".eggs",
            ".tokensave",
            ".next",
            ".parcel-cache",
            ".turbo",
            ".gradle",
            ".terraform",
            ".cache",
        ] {
            assert!(skip_dir(tool_state), "{tool_state} must be skipped");
        }
        for source in [
            "crates", "apps", "tests", "docs", "corpus", "scripts", "research", "target",
        ] {
            assert!(!skip_dir(source), "{source} is source and must be walked");
        }
    }

    /// `target` is a Cargo build directory only when it sits beside a
    /// manifest. Ansible keeps real Python under `_util/target/sanity/`;
    /// pruning by basename alone silently deleted that source from the world
    /// and every structural answer over it (measured 2026-11-02).
    #[test]
    fn nested_target_named_source_directory_is_walked() {
        let root = std::env::temp_dir().join(format!(
            "physis-discover-target-name-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::create_dir_all(root.join("test/lib/_util/target/sanity")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"fixture\"\n").unwrap();
        std::fs::write(
            root.join("target/debug/generated.rs"),
            "pub fn generated() {}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("test/lib/_util/target/sanity/importer.py"),
            "def sanity_import():\n    return True\n",
        )
        .unwrap();

        let discovered = discover_tree(&root, &DiscoverConfig::default());
        let subjects: Vec<&str> = discovered
            .observations
            .iter()
            .map(|o| o.subject.as_str())
            .collect();
        assert!(
            subjects.contains(&"file:test/lib/_util/target/sanity/importer.py"),
            "source under a non-build `target` directory must be observed: {subjects:?}"
        );
        assert!(
            !subjects.contains(&"file:target/debug/generated.rs"),
            "a Cargo build target beside its manifest must stay pruned: {subjects:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn action_stash_is_not_indexed_beside_live_source() {
        let root = std::env::temp_dir().join(format!(
            "physis-discover-action-stash-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".physis-act/stash")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join(".physis-act/stash/old.rs"),
            "pub fn obsolete() {}\npub fn old_caller() { obsolete(); }\n",
        )
        .unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn live() {}\n").unwrap();

        let discovered = discover_tree(&root, &DiscoverConfig::default());
        assert_eq!(discovered.files, 1);
        assert_eq!(discovered.rust_files, 1);
        assert!(discovered
            .observations
            .iter()
            .any(|o| o.subject == "src/lib.rs#1:fn live"));
        assert!(discovered.observations.iter().all(|o| {
            !o.subject.contains(".physis-act")
                && !o.body.contains(".physis-act")
                && !o
                    .produced_by
                    .as_deref()
                    .unwrap_or_default()
                    .contains(".physis-act")
        }));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A directory holding `.git` is a separate checkout and must never be
    /// walked, because its contents duplicate the repository that holds it.
    /// The case is measured, not hypothetical: the benchmark harness writes
    /// its per-run worktrees into `research/product/runs/`, and one of them
    /// put a second `physis-config` / `physis-runtime` into the world and
    /// turned a unique call resolution into an ambiguity.
    #[test]
    fn a_nested_checkout_is_never_walked() {
        let root = std::env::temp_dir().join(format!(
            "physis-discover-nested-checkout-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let nested = root.join("research/product/runs/FUR-05-A-abc1234");
        std::fs::create_dir_all(nested.join("crates")).unwrap();
        // A linked worktree records `.git` as a FILE; a clone uses a
        // directory. Both must be recognised, or the rule only covers one
        // of the two tools that create nested checkouts.
        std::fs::write(nested.join(".git"), "gitdir: /elsewhere/.git/worktrees/x").unwrap();
        assert!(
            is_nested_checkout(&nested),
            "a worktree (.git as file) must not be walked"
        );
        std::fs::remove_file(nested.join(".git")).unwrap();
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        assert!(
            is_nested_checkout(&nested),
            "a clone (.git as dir) must not be walked"
        );

        // The directory that CONTAINS source is not a checkout.
        let source = root.join("crates");
        std::fs::create_dir_all(&source).unwrap();
        assert!(
            !is_nested_checkout(&source),
            "crates is source, not a checkout"
        );
        // Nor is the root we were asked to scan: the walk starts at depth 0
        // and never tests it, so this asserts the rule stays depth-guarded
        // rather than firing on the caller's own repository.
        assert!(
            !is_nested_checkout(&root.join("no-such-dir")),
            "a missing directory is not a checkout"
        );

        // End to end, because a correct predicate the walk never calls is the
        // exact defect this fixes: the measured failure was a duplicate
        // `physis-config` in the world, not a missing helper. The nested
        // checkout must hold a real source file, or there is nothing for the
        // walk to index and the assertion cannot fail.
        std::fs::create_dir_all(nested.join("crates")).unwrap();
        std::fs::write(nested.join("crates/duplicated.rs"), "fn dup() {}\n").unwrap();
        // And a real source file beside it, so "walked nothing" is
        // distinguishable from "excluded the right thing".
        std::fs::create_dir_all(root.join("crates")).unwrap();
        std::fs::write(root.join("crates/real.rs"), "fn f() {}\n").unwrap();

        let walked: Vec<String> = discover_tree(&root, &DiscoverConfig::default())
            .observations
            .iter()
            .map(|o| o.subject.clone())
            .collect();
        assert!(
            walked.iter().any(|s| s == "file:crates/real.rs"),
            "real source must still be walked: {walked:?}"
        );
        assert!(
            !walked.iter().any(|s| s.contains("duplicated.rs")),
            "a source file inside the nested checkout was indexed: {walked:?}"
        );
        assert!(
            !walked
                .iter()
                .any(|s| s.contains("research/product/runs/FUR-05-A-abc1234")),
            "the walk entered the nested checkout: {walked:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `--exclude` is the lever for a project-specific directory the
    /// fixed denylist cannot know — the measured case is a Python
    /// checkout whose gitignored `recordings/` tree entered the world
    /// as 1964 mp3 files. A name glob prunes the whole subtree; a
    /// file-shape glob drops just the matching files; a path glob
    /// excludes exactly one path. Source beside the excluded tree must
    /// still be walked, or the lever would starve the graph.
    #[test]
    fn exclude_globs_prune_project_specific_paths() {
        let root =
            std::env::temp_dir().join(format!("physis-discover-exclude-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("recordings/nested")).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("recordings/track.mp3"), "mp3\n").unwrap();
        std::fs::write(root.join("recordings/nested/track.flac"), "flac\n").unwrap();
        std::fs::write(root.join("state/tokensave.db"), "sqlite\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

        let subjects = |cfg: &DiscoverConfig| -> Vec<String> {
            discover_tree(&root, cfg)
                .observations
                .iter()
                .filter(|o| o.source.0 == "fs")
                .map(|o| o.subject.clone())
                .collect()
        };

        // Default: nothing excluded, the mp3 is indexed (the bug).
        assert!(
            subjects(&DiscoverConfig::default())
                .iter()
                .any(|s| s == "file:recordings/track.mp3"),
            "default must still see the excluded tree"
        );

        // A name glob prunes the whole `recordings/` subtree.
        let cfg = DiscoverConfig {
            excludes: vec!["recordings".to_string()],
            ..Default::default()
        };
        let walked = subjects(&cfg);
        assert!(
            walked.iter().any(|s| s == "file:src/lib.rs"),
            "source beside the excluded tree must be walked: {walked:?}"
        );
        assert!(
            !walked.iter().any(|s| s.contains("recordings")),
            "a name glob prunes the whole subtree: {walked:?}"
        );

        // A file-shape glob drops just the matching files.
        let cfg = DiscoverConfig {
            excludes: vec!["*.mp3".to_string()],
            ..Default::default()
        };
        let walked = subjects(&cfg);
        assert!(
            !walked.iter().any(|s| s.ends_with(".mp3")),
            "a star glob drops the matching files: {walked:?}"
        );
        assert!(
            walked
                .iter()
                .any(|s| s == "file:recordings/nested/track.flac"),
            "a star glob must not drop sibling files: {walked:?}"
        );

        // A path glob excludes exactly one path.
        let cfg = DiscoverConfig {
            excludes: vec!["state/tokensave.db".to_string()],
            ..Default::default()
        };
        let walked = subjects(&cfg);
        assert!(
            !walked.iter().any(|s| s == "file:state/tokensave.db"),
            "a path glob excludes exactly one file: {walked:?}"
        );
        assert!(
            walked.iter().any(|s| s == "file:recordings/track.mp3"),
            "a path glob must not exclude anything else: {walked:?}"
        );

        // `**` matches at any depth.
        let cfg = DiscoverConfig {
            excludes: vec!["**/nested".to_string()],
            ..Default::default()
        };
        let walked = subjects(&cfg);
        assert!(
            !walked.iter().any(|s| s.contains("recordings/nested")),
            "a double-star glob prunes at any depth: {walked:?}"
        );
        assert!(
            walked.iter().any(|s| s == "file:recordings/track.mp3"),
            "a double-star glob must not prune the parent: {walked:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    fn obs(subject: &str, body: &str) -> Observation {
        Observation::new("cargo", subject).with_body(body)
    }

    #[test]
    fn use_braces_expand_one_level() {
        assert_eq!(parse_use_seg("use a::b::c;"), vec!["a::b::c"]);
        assert_eq!(
            parse_use_seg("use physis_kernel::{Observation, EntityId};"),
            vec!["physis_kernel::Observation", "physis_kernel::EntityId"]
        );
        assert_eq!(parse_use_seg("use a::{self};"), vec!["a"]);
        assert_eq!(parse_use_seg("use a::{self, b as c};"), vec!["a", "a::b"]);
        // Nested braces: unexpanded, never guessed.
        assert!(parse_use_seg("use a::{b::{c, d}};").is_empty());
        assert!(parse_use_seg("use ;").is_empty());
    }

    #[test]
    fn import_crates_resolve_cross_crate_only() {
        let observations = vec![
            obs(
                "package:physis-search",
                "version:0.1.0 at crates/physis-search/Cargo.toml",
            ),
            obs(
                "package:physis-projection",
                "version:0.1.0 at crates/physis-projection/Cargo.toml",
            ),
            Observation::new(
                "rust",
                "rel|IMPORTS|crates/physis-search/src/context.rs|physis_projection::embed::cosine",
            ),
            Observation::new(
                "rust",
                "rel|IMPORTS|crates/physis-search/src/context.rs|crate::other",
            ),
            Observation::new(
                "rust",
                "rel|IMPORTS|crates/physis-search/src/context.rs|std::collections::BTreeMap",
            ),
            Observation::new(
                "rust",
                "rel|IMPORTS|crates/physis-search/src/context.rs|physis_search::other",
            ),
        ];
        let resolved = resolve_import_crates(&observations);
        // cross-crate (search → projection) resolved…
        assert!(
            resolved.iter().any(|o| o.subject
                == "rel|IMPORTS_CRATE|crates/physis-search/src/context.rs|physis-projection"),
            "cross-crate import missed: {:?}",
            resolved.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
        assert_eq!(
            resolved.len(),
            1,
            "only the cross-crate fact resolves: {:?}",
            resolved.iter().map(|o| &o.subject).collect::<Vec<_>>()
        );
        // …with provenance naming the raw module path.
        assert!(resolved[0]
            .body
            .contains("physis_projection::embed::cosine"));
        assert_eq!(resolved[0].produced_by.as_deref(), Some("scan_resolve"));
    }

    #[test]
    fn import_crates_empty_without_packages() {
        let observations = vec![Observation::new(
            "rust",
            "rel|IMPORTS|some/file.rs|physis_query::X",
        )];
        assert!(resolve_import_crates(&observations).is_empty());
    }
}

#[cfg(test)]
mod hash_tests {
    use super::*;

    #[test]
    fn file_body_carries_a_content_hash_and_moves_on_same_size_edits() {
        let dir = std::env::temp_dir().join(format!("physis-discover-hash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "aaaa\n").unwrap();
        let cfg = DiscoverConfig::default();
        let first = discover_tree(&dir, &cfg);
        let body1 = first
            .observations
            .iter()
            .find(|o| o.source.0 == "fs" && o.subject == "file:src/a.txt")
            .map(|o| o.body.clone())
            .expect("file observation");

        // Same size, different content: the body MUST move, or the store's
        // dedupe would swallow the edit (the bug this hash exists to close).
        std::fs::write(dir.join("src/a.txt"), "bbbb\n").unwrap();
        let second = discover_tree(&dir, &cfg);
        let body2 = second
            .observations
            .iter()
            .find(|o| o.source.0 == "fs" && o.subject == "file:src/a.txt")
            .map(|o| o.body.clone())
            .expect("file observation");
        assert!(body1.starts_with("bytes:5"), "size still reported: {body1}");
        assert_ne!(body1, body2, "same-size content edit must change the body");

        // Unchanged content reproduces the body exactly (dedupe still works).
        let third = discover_tree(&dir, &cfg);
        let body3 = third
            .observations
            .iter()
            .find(|o| o.source.0 == "fs" && o.subject == "file:src/a.txt")
            .map(|o| o.body.clone())
            .unwrap();
        assert_eq!(
            body2, body3,
            "unchanged content must reproduce the body byte-for-byte"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod noncode_tests {
    use super::*;

    #[test]
    fn audio_ext_detection_is_not_a_guess() {
        assert!(is_audio("rec/voice-01.m4a"));
        assert!(is_audio("rec/VOICE.WAV"));
        assert!(is_audio("a.opus"));
        assert!(!is_audio("rec/notepad.txt"));
        assert!(!is_audio("wav"));
        assert!(!is_audio("a/mp3"));
    }

    #[test]
    fn audio_files_get_one_honest_receipt_pointing_at_transcribe() {
        let dir = std::env::temp_dir().join(format!("physis-scan-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rec")).unwrap();
        std::fs::write(dir.join("rec/note.m4a"), b"\x00\x01audio bytes").unwrap();
        let cfg = DiscoverConfig {
            doc_comments: true,
            ..Default::default()
        };
        let d = discover_tree(&dir, &cfg);
        let receipts: Vec<&physis_kernel::Observation> = d
            .observations
            .iter()
            .filter(|o| o.subject == "doc-unparsed:rec/note.m4a")
            .collect();
        assert_eq!(receipts.len(), 1, "exactly one audio receipt: {receipts:?}");
        assert!(
            receipts[0].body.contains("physis transcribe"),
            "receipt must name the verb: {}",
            receipts[0].body
        );
        assert_eq!(receipts[0].produced_by.as_deref(), Some("scan_audio"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn owned_binary_types_never_fall_back_to_plain_text() {
        let dir = std::env::temp_dir().join(format!("physis-scan-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::create_dir_all(dir.join("vo")).unwrap();
        // Both are valid UTF-8: without the ownership guard the all_text
        // fallback would chunk control words / text bytes as if they were prose.
        std::fs::write(
            dir.join("docs/memo.rtf"),
            "{\\rtf1\\ansi memo body words}\n",
        )
        .unwrap();
        std::fs::write(dir.join("vo/fake.mp3"), "not really audio\n").unwrap();
        let d = discover_tree(&dir, &DiscoverConfig::default());
        let prose: Vec<&String> = d
            .observations
            .iter()
            .map(|o| &o.subject)
            .filter(|s| s.starts_with("doc:docs/memo.rtf") || s.starts_with("doc:vo/fake.mp3"))
            .collect();
        assert!(
            prose.is_empty(),
            "owned types must never be chunked as prose: {prose:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn email_gates_on_doc_comments_like_pdfs() {
        let dir = std::env::temp_dir().join(format!("physis-scan-email-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mail")).unwrap();
        std::fs::write(
            dir.join("mail/note.eml"),
            "Subject: prog\n\nmeeting notes one\n",
        )
        .unwrap();
        // Default observe (doc_comments off): nothing appears at all.
        let plain = discover_tree(&dir, &DiscoverConfig::default());
        assert!(
            !plain
                .observations
                .iter()
                .any(|o| o.subject.starts_with("doc:") || o.subject.starts_with("doc-unparsed:")),
            "default observe must not decode any mail"
        );
        // Opt-in: the mail becomes headers + body passages.
        let cfg = DiscoverConfig {
            doc_comments: true,
            ..Default::default()
        };
        let d = discover_tree(&dir, &cfg);
        let subs: Vec<String> = d
            .observations
            .iter()
            .filter(|o| o.subject.starts_with("doc:mail/note.eml"))
            .map(|o| o.subject.clone())
            .collect();
        assert!(
            subs.iter().any(|s| s.ends_with("::headers")),
            "headers anchor expected, got {subs:?}"
        );
        assert!(
            subs.iter().any(|s| s.ends_with("::p1.1")),
            "body passage expected, got {subs:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod doc_tests {
    use super::*;

    #[test]
    fn rust_docs_extracts_line_doc_comments_skips_plain() {
        let code = "/// The widget frobs the thing.\n\
//! Module doc for the crate.\n\
// plain comment, not a fact\n\
pub fn widget() {}\n\
/// Second docstring lives on the next def.\n\
pub fn thing() {}\n";
        let docs = rust_docs("src/lib.rs", code);
        let subjects: Vec<&str> = docs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            &[
                "doc:src/lib.rs::1",
                "doc:src/lib.rs::2",
                "doc:src/lib.rs::5"
            ],
            "each doc block emits one observation keyed by its start line"
        );
        // Plain `//` comments are withheld: no false document primitives.
        assert!(
            !subjects.iter().any(|s| s.contains("plain")),
            "plain comments must not become document primitives: {subjects:?}"
        );
        assert_eq!(docs[0].body, "The widget frobs the thing.");
        assert_eq!(docs[1].body, "Module doc for the crate.");
        assert_eq!(docs[2].body, "Second docstring lives on the next def.");
    }

    #[test]
    fn rust_docs_does_not_emit_for_plain_or_divider_comments() {
        let code = "//// a divider\n// a plain note\npub fn f() {}\n";
        let docs = rust_docs("src/lib.rs", code);
        assert!(
            docs.is_empty(),
            "plain and divider comments emit nothing: {docs:?}"
        );
    }

    #[test]
    fn text_docs_splits_paragraphs_keyed_by_start_line() {
        let md = "# Title\n\nFirst paragraph.\nContinues here.\n\nSecond paragraph.\n";
        let docs = text_docs("README.md", md);
        let subjects: Vec<&str> = docs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            &["doc:README.md::h1", "doc:README.md::3", "doc:README.md::6"],
            "heading gets a section anchor, paragraphs keep start lines"
        );
        assert_eq!(docs[0].body, "Title");
        assert_eq!(docs[1].body, "First paragraph.\nContinues here.");
        assert_eq!(docs[2].body, "Second paragraph.");
    }

    #[test]
    fn markdown_headings_are_section_anchors_not_prose() {
        let md = "intro line\n## Scope\nbody under scope\n### Deep\nmore\n";
        let docs = text_docs("doc/plan.md", md);
        let subjects: Vec<&str> = docs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            vec![
                "doc:doc/plan.md::1",
                "doc:doc/plan.md::h2",
                "doc:doc/plan.md::3",
                "doc:doc/plan.md::h4",
                "doc:doc/plan.md::5"
            ]
        );
        assert_eq!(docs[0].body, "intro line");
        assert_eq!(docs[1].body, "Scope");
        assert_eq!(docs[2].body, "body under scope");
        assert_eq!(docs[3].body, "Deep", "heading is its own retrieval unit");
        assert_eq!(docs[4].body, "more");
    }

    #[test]
    fn hash_without_space_is_not_a_heading() {
        // `#notatag`, `#######` and a bare `#` are not ATX headings.
        let docs = text_docs("n.md", "#notatag\n####### seven\n#\n");
        assert_eq!(docs.len(), 1);
        assert!(docs[0].subject.ends_with("::1"));
        assert!(docs[0].body.contains("#notatag"));
    }

    #[test]
    fn text_docs_emits_nothing_for_blank_only_input() {
        let docs = text_docs("notes.txt", "\n\n  \n\t\n");
        assert!(
            docs.is_empty(),
            "blank input yields no doc primitives: {docs:?}"
        );
    }
}

#[cfg(test)]
mod git_tests {
    use super::*;

    #[test]
    fn git_history_and_status_stay_within_the_observed_subdirectory() {
        let dir = std::env::temp_dir().join(format!(
            "physis-git-scope-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args([
                    "-c",
                    "user.name=physis-test",
                    "-c",
                    "user.email=physis-test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        std::fs::create_dir(dir.join("scope")).unwrap();
        std::fs::create_dir(dir.join("private")).unwrap();
        std::fs::write(dir.join("scope/inside.rs"), "pub fn inside() {}\n").unwrap();
        std::fs::write(dir.join("private/outside.txt"), "private\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "shared commit"]);
        std::fs::write(dir.join("private/outside.txt"), "changed\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "outside-only commit"]);
        git(&["commit", "--allow-empty", "-qm", "empty root commit"]);
        std::fs::write(dir.join("private/untracked.txt"), "private\n").unwrap();
        std::fs::write(dir.join("scope/visible.txt"), "visible\n").unwrap();

        let scope = dir.join("scope");
        let history = git_observations(&scope, 50);
        assert!(history.iter().any(|o| o.body == "shared commit"));
        assert!(!history.iter().any(|o| o.body == "outside-only commit"));
        assert!(!history.iter().any(|o| o.body == "empty root commit"));
        assert!(git_observations(&dir, 50)
            .iter()
            .any(|o| o.body == "empty root commit"));
        assert!(!history.iter().any(|o| o.subject.contains("private")));
        assert!(history.iter().any(|o| o.subject.contains("visible.txt")));
        let edges = git_changed_in(&scope, 50);
        assert!(
            edges
                .iter()
                .any(|o| o.subject.starts_with("rel|CHANGED_IN|inside.rs|")),
            "{edges:?}"
        );
        assert!(
            !edges.iter().any(|o| o.subject.contains("outside.txt")),
            "{edges:?}"
        );
        assert!(git_changed_in(&dir, 50)
            .iter()
            .any(|o| o.subject.contains("private/outside.txt")));
        git(&["mv", "private/outside.txt", "scope/moved.txt"]);
        let renamed = git_observations(&scope, 50);
        assert!(
            !renamed.iter().any(|o| o.subject.contains("private")),
            "{renamed:?}"
        );
        git(&["add", "."]);
        git(&["commit", "-qm", "move into scope"]);
        let moved_edges = git_changed_in(&scope, 50);
        assert!(
            moved_edges.iter().any(|o| o.subject.contains("moved.txt")),
            "{moved_edges:?}"
        );
        assert!(
            !moved_edges.iter().any(|o| o.subject.contains("private")),
            "{moved_edges:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A merge commit that changed no files emits no `--name-only` lines, so
    /// with `--pretty=format:%H` the next commit's header follows the merge
    /// hash with a single newline and no blank line between them. Splitting the
    /// log on blank lines then read that next hash as a changed file, growing
    /// the world with `file:<next-commit-hash> --CHANGED_IN--> commit:<merge>`.
    /// physis-next's own store carried four of these and a second checkout
    /// three (`file:32845a… --CHANGED_IN--> commit:9e9538d…`).
    #[test]
    fn a_merge_commit_never_emits_a_commit_hash_as_a_changed_file() {
        let dir = std::env::temp_dir().join(format!("physis-git-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args([
                    "-c",
                    "user.name=physis-test",
                    "-c",
                    "user.email=physis-test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        for (file, message) in [("a.txt", "one"), ("c.txt", "three")] {
            std::fs::write(dir.join(file), file).unwrap();
            git(&["add", "."]);
            git(&["commit", "-qm", message]);
        }
        git(&["checkout", "-qb", "side"]);
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "two"]);
        git(&["checkout", "-q", "main"]);
        git(&["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        let merge_hash = git(&["rev-parse", "HEAD"]);
        // The next commit after the merge is the one whose hash was misread.
        std::fs::write(dir.join("d.txt"), "d").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "four"]);

        let observations = git_changed_in(&dir, 50);
        for o in &observations {
            let file = o.subject.split('|').nth(2).unwrap_or_default();
            assert!(
                !(file.len() == 40 && file.chars().all(|c| c.is_ascii_hexdigit())),
                "a commit hash was read as a changed file: {}",
                o.subject
            );
        }
        assert!(
            !observations
                .iter()
                .any(|o| o.subject.ends_with(&merge_hash)),
            "a clean merge changed no files and must have no CHANGED_IN edge"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod ambiguous_tests {
    use crate::{discover_tree, DiscoverConfig};

    fn subjects(root: &std::path::Path) -> Vec<String> {
        discover_tree(root, &DiscoverConfig::default())
            .observations
            .iter()
            .map(|o| o.subject.clone())
            .collect()
    }

    /// Two `fn new()` in two impls of one file share the world id
    /// `symbol:src/lib.rs::new` — no scope, no line. The scanner must record
    /// the collision from its own parse so the fold can mark the merge; the
    /// caller set of that id is a union, and a reader has to be able to see it.
    #[test]
    fn a_duplicated_name_in_one_rust_file_is_recorded_as_a_merge() {
        let root = std::env::temp_dir().join(format!("physis-ambiguous-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub struct A;\npub struct B;\nimpl A { pub fn new() -> Self { A } }\nimpl B { pub fn new() -> Self { B } }\npub fn unique() {}\n",
        )
        .unwrap();
        let s = subjects(&root);
        assert!(
            s.iter().any(|x| x == "ambiguous:src/lib.rs::new"),
            "two `new`s in one file must be recorded as a merge: {s:?}"
        );
        assert!(
            !s.iter().any(|x| x == "ambiguous:src/lib.rs::unique"),
            "a name defined once is not a collision"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The same collapse exists for the tree-sitter languages, because the id
    /// is built the same way. One shared signal, not a Rust-only one.
    #[test]
    fn a_duplicated_name_in_one_typescript_file_is_recorded_as_a_merge() {
        let root = std::env::temp_dir().join(format!("physis-ambiguous-ts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/a.ts"),
            "export function build(): void {}\nclass A { build(): void {} }\nfunction other(): void {}\n",
        )
        .unwrap();
        let s = subjects(&root);
        assert!(
            s.iter().any(|x| x == "ambiguous:src/a.ts::build"),
            "two `build`s in one file must be recorded as a merge: {s:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arbitrary_text_files_are_chunked_by_default() {
        let root = std::env::temp_dir().join(format!("physis-all-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("config.yaml"),
            "alpha: 1\nbeta: 2\n\nsecond paragraph\n",
        )
        .unwrap();
        let found = super::discover_tree(&root, &super::DiscoverConfig::default());
        let docs: Vec<&str> = found
            .observations
            .iter()
            .filter(|o| o.source.0 == "doc")
            .map(|o| o.subject.as_str())
            .collect();
        assert!(
            docs.iter().any(|s| s.contains("config.yaml")),
            "an arbitrary text file must be chunked by default: {docs:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- blob retention (spec: content persistence after deletion) ---

    fn blob_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("physis-blobs-{tag}-{}", std::process::id()))
    }

    #[test]
    fn text_bodies_are_retained_as_content_addressed_blobs() {
        let root = std::env::temp_dir().join(format!("physis-blob-scan-{}", std::process::id()));
        let blobs = blob_dir("retain");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "alpha body\n").unwrap();
        std::fs::write(root.join("b.txt"), "beta body\n").unwrap();

        let found =
            super::discover_tree_with_blobs(&root, &super::DiscoverConfig::default(), Some(&blobs));
        assert_eq!(found.blobs_skipped, 0);
        let fa = std::fs::read(blobs.join(format!("{:016x}", super::fnv1a64(b"alpha body\n"))))
            .expect("blob for a.txt");
        let fb = std::fs::read(blobs.join(format!("{:016x}", super::fnv1a64(b"beta body\n"))))
            .expect("blob for b.txt");
        assert_eq!(fa, b"alpha body\n");
        assert_eq!(fb, b"beta body\n");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    #[test]
    fn blobs_are_deduplicated_by_content() {
        let root = std::env::temp_dir().join(format!("physis-blob-dedup-{}", std::process::id()));
        let blobs = blob_dir("dedup");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "same body\n").unwrap();
        std::fs::write(root.join("b.txt"), "same body\n").unwrap();

        super::discover_tree_with_blobs(&root, &super::DiscoverConfig::default(), Some(&blobs));
        assert_eq!(
            std::fs::read_dir(&blobs).unwrap().count(),
            1,
            "identical content is stored once"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    #[test]
    fn binary_bodies_are_never_retained() {
        let root = std::env::temp_dir().join(format!("physis-blob-bin-{}", std::process::id()));
        let blobs = blob_dir("bin");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("blob.bin"), b"\x00\x01\xff\xfe not text").unwrap();

        let found =
            super::discover_tree_with_blobs(&root, &super::DiscoverConfig::default(), Some(&blobs));
        assert_eq!(
            found.blobs_skipped, 0,
            "binaries are metadata-only, not refusals"
        );
        assert!(
            !blobs.exists() || std::fs::read_dir(&blobs).unwrap().count() == 0,
            "a binary payload must never be retained"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    #[test]
    fn oversized_text_bodies_are_metadata_only_without_counting_as_refusals() {
        let root = std::env::temp_dir().join(format!("physis-blob-cap-{}", std::process::id()));
        let blobs = blob_dir("cap");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("big.txt"), "x".repeat(64)).unwrap();

        let cfg = super::DiscoverConfig {
            blobs: Some(super::BlobCaps {
                per_file_bytes: 8,
                store_bytes: 2 * 1024 * 1024 * 1024,
            }),
            ..Default::default()
        };
        let found = super::discover_tree_with_blobs(&root, &cfg, Some(&blobs));
        assert_eq!(found.blobs_skipped, 0, "per-file oversize is not a refusal");
        assert!(
            !blobs.exists() || std::fs::read_dir(&blobs).unwrap().count() == 0,
            "an oversized body is not retained"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    #[test]
    fn a_full_blob_store_is_reported_and_never_fails_the_scan() {
        let root = std::env::temp_dir().join(format!("physis-blob-full-{}", std::process::id()));
        let blobs = blob_dir("full");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "x".repeat(100)).unwrap();

        let cfg = super::DiscoverConfig {
            blobs: Some(super::BlobCaps {
                per_file_bytes: 1024,
                store_bytes: 50,
            }),
            ..Default::default()
        };
        let found = super::discover_tree_with_blobs(&root, &cfg, Some(&blobs));
        assert_eq!(found.blobs_skipped, 1, "the refusal is counted, not fatal");
        assert_eq!(found.files, 1, "the scan itself is unaffected");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    #[test]
    fn binary_payloads_are_not_chunked() {
        let root = std::env::temp_dir().join(format!("physis-all-text-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("blob.yaml"), b"\0\0\0not text").unwrap();
        let found = super::discover_tree(&root, &super::DiscoverConfig::default());
        let docs = found
            .observations
            .iter()
            .filter(|o| o.source.0 == "doc")
            .count();
        assert_eq!(docs, 0, "a binary payload must not become document text");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The read-side prefilter: a file whose size and mtime did not move is
    /// reported as skipped and never parsed. A touched file comes back.
    #[test]
    fn an_unchanged_file_is_skipped_and_a_touched_one_is_reread() {
        let dir = std::env::temp_dir().join(format!("physis-discover-incr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.join("src/keep.rs"), "fn keep() {}\n").unwrap();

        let first = discover_tree(&dir, &DiscoverConfig::default());
        assert!(
            first.skipped.is_empty(),
            "a first scan has nothing to compare against"
        );
        assert_eq!(first.state.len(), 2, "state covers every file walked");

        let with_previous = |state: crate::ScanState| DiscoverConfig {
            previous: Some(state),
            ..Default::default()
        };
        let second = discover_tree(&dir, &with_previous(first.state.clone()));
        assert_eq!(second.skipped_files, 2, "every file is unchanged");
        assert!(second.skipped.iter().any(|p| p == "file:src/keep.rs"));
        assert!(
            second.observations.iter().all(|o| o.source.0 != "rust"),
            "a skipped file is not parsed"
        );

        std::fs::write(dir.join("src/lib.rs"), "fn a() {}\nfn b() { a(); }\n").unwrap();
        let third = discover_tree(&dir, &with_previous(second.state.clone()));
        assert_eq!(third.skipped, vec!["file:src/keep.rs".to_string()]);
        assert!(
            third
                .observations
                .iter()
                .any(|o| o.source.0 == "rust" && o.subject.starts_with("src/lib.rs#")),
            "the touched file is read again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A credential-like name is refused before any read: no `fs` observation,
    /// no fingerprint, and not in the next pass's state (so it cannot be
    /// reported as deleted later).
    #[test]
    fn credential_names_are_refused_before_read() {
        let dir =
            std::env::temp_dir().join(format!("physis-refuse-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        for name in [".env", ".env.local", "id_rsa", "server.pem", "store.p12"] {
            std::fs::write(dir.join(name), b"SECRET=1\n").unwrap();
        }
        std::fs::write(dir.join("config/notes.txt"), b"ordinary\n").unwrap();
        std::fs::write(dir.join("config/credentials"), b"token\n").unwrap();

        let found = discover_tree(&dir, &DiscoverConfig::default());
        assert_eq!(found.refused_files, 6);
        let mut refused = found.refused.clone();
        refused.sort();
        assert_eq!(
            refused,
            vec![
                ".env",
                ".env.local",
                "config/credentials",
                "id_rsa",
                "server.pem",
                "store.p12",
            ]
        );
        assert!(
            found
                .observations
                .iter()
                .all(|o| !o.subject.contains(".env")
                    && !o.subject.contains("id_rsa")
                    && !o.subject.contains(".pem")
                    && !o.subject.contains(".p12")
                    && !o.subject.contains("credentials")),
            "a refused file leaves no observation, not even its size"
        );
        assert!(found.state.keys().all(|rel| rel == "config/notes.txt"));
        assert_eq!(found.files, 1);

        // A later pass must not call the refused files gone.
        let again = discover_tree(
            &dir,
            &DiscoverConfig {
                previous: Some(found.state.clone()),
                ..DiscoverConfig::default()
            },
        );
        assert!(again.refused.iter().all(|p| found.refused.contains(p)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
