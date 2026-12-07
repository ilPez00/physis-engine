//! Keys and settings: `~/.physis/settings.json` providers (read-only) and the
//! `~/.physis/env` KEY=VALUE file (write). Secret values are accepted masked
//! and never echoed back by the TUI; this module returns counts, not values.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use physis_config::env::Env;
use physis_config::RuntimeConfig;

/// One provider row parsed from settings.json. The key *name* is shown; the
/// key *value* lives only in the env file / process env.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub name: String,
    pub endpoint: String,
    pub model: String,
    pub key_env: String,
}

#[derive(Deserialize, Default)]
struct SettingsDoc {
    #[serde(default)]
    providers: std::collections::BTreeMap<String, ProviderRaw>,
}

#[derive(Deserialize, Default)]
struct ProviderRaw {
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    key_env: String,
}

/// Parse providers from settings.json text; tolerant of absent/malformed docs.
pub fn providers(settings_json: &str) -> Vec<Provider> {
    let doc: SettingsDoc = serde_json::from_str(settings_json).unwrap_or_default();
    doc.providers
        .into_iter()
        .map(|(name, p)| Provider {
            name,
            endpoint: p.endpoint,
            model: p.model,
            key_env: p.key_env,
        })
        .collect()
}

pub fn settings_path(env: &dyn Env) -> PathBuf {
    home(env).join(".physis/settings.json")
}

pub fn env_path(env: &dyn Env) -> PathBuf {
    home(env).join(".physis/env")
}

pub fn config_path(root: &Path) -> PathBuf {
    RuntimeConfig::path_for(root)
}

fn home(env: &dyn Env) -> PathBuf {
    env.get_raw("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Read one KEY's value from env-file text. Returns whether it is set, plus
/// the value only for the caller that needs to write it back — the TUI never
/// displays it.
pub fn env_file_get(env_text: &str, key: &str) -> Option<String> {
    for line in env_text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Upsert one KEY=VALUE line in env-file text, preserving all other lines,
/// their order and comments. Appends at the end when absent.
pub fn env_file_set(env_text: &mut String, key: &str, value: &str) {
    let mut replaced = false;
    let mut out: Vec<String> = Vec::new();
    for line in env_text.lines() {
        let trimmed = line.trim_start();
        if !replaced && !trimmed.starts_with('#') {
            if let Some((k, _)) = line.split_once('=') {
                if k.trim() == key {
                    out.push(format!("{key}={value}"));
                    replaced = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if !replaced {
        out.push(format!("{key}={value}"));
    }
    out.push(String::new()); // trailing newline
    *env_text = out.join("\n");
}

/// Write the env file with 0600 (it holds secrets).
pub fn save_env_file(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Whether one boolean config knob is currently on for this workspace.
pub fn config_flag_on(key: &str) -> bool {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cfg = RuntimeConfig::load(Some(&config_path(&root)));
    cfg.rows().into_iter().any(|(k, kind, value, _)| {
        k == key && kind == physis_config::RowKind::Bool && value == "true"
    })
}

/// Embedder state from the machine's own report: `physis-hud --setup` prints
/// `EMBEDDER  OFF` when the quarry feature is not linked. Returns false when
/// the report cannot be read (absence is never treated as presence).
pub fn embedder_on(root: &Path, env: &dyn Env) -> bool {
    let hud = crate::discover::find_bin(root, "physis-hud", env);
    let Some(hud) = hud else { return false };
    std::process::Command::new(hud)
        .arg("--setup")
        .output()
        .map(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            !text.contains("EMBEDDER  OFF")
        })
        .unwrap_or(false)
}

/// Load the runtime config for a workspace root plus its baseline (what is on
/// disk now) so `save_dirty` writes only what the user changed.
pub fn load_runtime(root: &Path) -> (RuntimeConfig, RuntimeConfig) {
    let path = config_path(root);
    let baseline = RuntimeConfig::load(Some(&path));
    (baseline.clone(), baseline)
}

/// Actor-token map for HTTP serving: `<root>/.physis-next/actors.json`.
pub fn actors_path(root: &Path) -> PathBuf {
    root.join(".physis-next/actors.json")
}

/// Number of tokens in an actors.json document (0 when absent/invalid).
pub fn actors_count(text: &str) -> usize {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text)
        .map(|m| m.len())
        .unwrap_or(0)
}

/// 32 hex chars from /dev/urandom (no external dependency, no PRNG reuse).
fn random_token() -> anyhow::Result<String> {
    use std::io::Read;
    let mut buf = [0u8; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Add one actor token to `<root>/.physis-next/actors.json`, preserving
/// existing entries. The file is written 0600; the token is returned only to
/// be written, never logged.
pub fn provision_actor(root: &Path, actor: &str, clearance: &str) -> anyhow::Result<String> {
    let path = actors_path(root);
    let mut doc: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let token = random_token()?;
    doc.insert(
        token.clone(),
        serde_json::json!({ "actor": actor, "clearance": clearance }),
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str = r#"{"version": 1, "providers": {"jev": {"endpoint": "https://opencode.ai/zen", "model": "jev-1.13-free", "key_env": "JEV_API_KEY", "transport": "zen"}}}"#;

    #[test]
    fn providers_parse_key_env() {
        let ps = providers(SETTINGS);
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].name, "jev");
        assert_eq!(ps[0].key_env, "JEV_API_KEY");
        assert_eq!(ps[0].model, "jev-1.13-free");
    }

    #[test]
    fn providers_tolerate_garbage() {
        assert!(providers("not json").is_empty());
        assert!(providers("{}").is_empty());
    }

    #[test]
    fn env_file_get_roundtrip() {
        let env = "# comment\nFOO=1\nBAR=hello world\n";
        assert_eq!(env_file_get(env, "BAR"), Some("hello world".into()));
        assert_eq!(env_file_get(env, "BAZ"), None);
        assert_eq!(env_file_get(env, "FOO"), Some("1".into()));
    }

    #[test]
    fn env_file_set_upserts_preserving_order_and_comments() {
        let mut env = "# token file\nA=1\nB=2\n".to_string();
        env_file_set(&mut env, "B", "nine");
        assert_eq!(env, "# token file\nA=1\nB=nine\n");
        env_file_set(&mut env, "C", "3");
        assert_eq!(env, "# token file\nA=1\nB=nine\nC=3\n");
        // A line that merely contains the key as a substring is not touched.
        let mut env2 = "AB=1\n".to_string();
        env_file_set(&mut env2, "A", "x");
        assert_eq!(env2, "AB=1\nA=x\n");
    }

    #[test]
    fn config_flag_on_unknown_key_is_false() {
        assert!(!config_flag_on("no_such_key"));
    }

    #[test]
    fn actors_count_counts_entries_only() {
        assert_eq!(actors_count(""), 0);
        assert_eq!(actors_count("not json"), 0);
        assert_eq!(actors_count(r#"{"tok": {"actor": "air"}}"#), 1);
    }

    #[test]
    fn provision_actor_adds_entry_without_losing_existing() {
        let dir = std::env::temp_dir().join(format!("physis-setup-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".physis-next")).unwrap();
        std::fs::write(
            dir.join(".physis-next/actors.json"),
            r#"{"existing": {"actor": "a", "clearance": "public"}}"#,
        )
        .unwrap();
        let t1 = provision_actor(&dir, "air", "internal").unwrap();
        let t2 = provision_actor(&dir, "air", "internal").unwrap();
        assert_ne!(t1, t2);
        let text = std::fs::read_to_string(dir.join(".physis-next/actors.json")).unwrap();
        assert_eq!(actors_count(&text), 3);
        assert!(text.contains("existing"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
