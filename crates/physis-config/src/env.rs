//! Environment access as an injectable value.
//!
//! Library code used to call `std::env::var` directly, which made the process
//! environment an invisible, process-wide input: two components in one process
//! could not hold different configurations, and every test that needed to
//! exercise a non-default setting had to mutate the real environment and
//! serialise behind a mutex.
//!
//! [`Env`] makes the environment an ordinary dependency. Production code takes
//! [`Env::system`]; tests take [`Env::from_map`], which touches nothing global
//! and needs no lock.

use std::collections::HashMap;
use std::ffi::OsString;

/// A source of environment variables.
pub trait Env {
    /// Raw lookup. `None` when the variable is unset or (per [`Env::get`])
    /// empty.
    fn get_raw(&self, key: &str) -> Option<OsString>;

    /// Lookup as UTF-8, treating a blank value as unset.
    ///
    /// Every `PHYSIS_*` override in this workspace follows the rule "set but
    /// empty means unset", so an exported-but-empty variable cannot silently
    /// select a backend or a path.
    fn get(&self, key: &str) -> Option<String> {
        self.get_raw(key).and_then(|v| {
            let s = v.to_str()?.to_string();
            if s.trim().is_empty() {
                None
            } else {
                Some(s)
            }
        })
    }

    /// Lookup with a fallback.
    fn get_or<'a>(&'a self, key: &str, default: &'a str) -> String {
        self.get(key).unwrap_or_else(|| default.to_string())
    }

    /// Whether a variable is set to a non-blank value.
    fn is_set(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

/// The real process environment. The only implementation allowed to touch
/// process-global state; every other crate goes through this trait.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemEnv;

impl Env for SystemEnv {
    fn get_raw(&self, key: &str) -> Option<OsString> {
        std::env::var_os(key)
    }
}

/// A fixed set of variables, for tests and hermetic defaults.
#[derive(Debug, Clone, Default)]
pub struct MapEnv {
    vars: HashMap<String, OsString>,
}

impl MapEnv {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder-style insertion.
    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.vars.insert(key.to_string(), OsString::from(value));
        self
    }
}

impl FromIterator<(String, OsString)> for MapEnv {
    fn from_iter<T: IntoIterator<Item = (String, OsString)>>(iter: T) -> Self {
        Self {
            vars: iter.into_iter().collect(),
        }
    }
}

impl Env for MapEnv {
    fn get_raw(&self, key: &str) -> Option<OsString> {
        self.vars.get(key).cloned()
    }
}

/// Convenience constructor: the process environment.
pub fn system() -> SystemEnv {
    SystemEnv
}

/// The process environment with explicit overrides.
///
/// Entrypoints that must choose a value (a CLI flag such as `--branch`) build
/// one of these instead of mutating process state: the override is visible to
/// everything that receives the `Env` and to nothing else. This file is the
/// one place allowed to touch the process environment.
pub struct SystemWithOverrides {
    overrides: std::collections::HashMap<String, OsString>,
}

impl Env for SystemWithOverrides {
    fn get_raw(&self, key: &str) -> Option<OsString> {
        self.overrides
            .get(key)
            .cloned()
            .or_else(|| std::env::var_os(key))
    }
}

/// Convenience constructor: the system environment plus the given overrides.
pub fn system_with<K, V, I>(pairs: I) -> SystemWithOverrides
where
    K: Into<String>,
    V: Into<String>,
    I: IntoIterator<Item = (K, V)>,
{
    SystemWithOverrides {
        overrides: pairs
            .into_iter()
            .map(|(k, v)| (k.into(), OsString::from(v.into())))
            .collect(),
    }
}

/// Convenience constructor: a map from `(&str, &str)` pairs.
pub fn from_pairs<K, V, I>(pairs: I) -> MapEnv
where
    K: Into<String>,
    V: Into<String>,
    I: IntoIterator<Item = (K, V)>,
{
    MapEnv {
        vars: pairs
            .into_iter()
            .map(|(k, v)| (k.into(), OsString::from(v.into())))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_values_read_as_unset() {
        let e = from_pairs([("A", ""), ("B", "   "), ("C", "x")]);
        assert_eq!(e.get("A"), None);
        assert_eq!(e.get("B"), None);
        assert_eq!(e.get("C").as_deref(), Some("x"));
        assert!(!e.is_set("A"));
        assert!(e.is_set("C"));
    }

    #[test]
    fn missing_keys_are_none_and_fall_back() {
        let e = from_pairs([("A", "1")]);
        assert_eq!(e.get("MISSING"), None);
        assert_eq!(e.get_or("MISSING", "fallback"), "fallback");
        assert_eq!(e.get_or("A", "fallback"), "1");
    }

    #[test]
    fn map_env_never_reads_the_process_environment() {
        // A variable set in the real process must not leak into a MapEnv.
        // A name unique to this test: the process environment is global, so a
        // sibling test using the same variable can remove it between the set
        // and the assert below.
        std::env::set_var("PHYSIS_ENV_BOUNDS_PROBE_MAP", "leaked");
        let e = from_pairs::<&str, &str, _>([]);
        assert_eq!(e.get("PHYSIS_ENV_BOUNDS_PROBE_MAP"), None);
        std::env::remove_var("PHYSIS_ENV_BOUNDS_PROBE_MAP");
    }

    #[test]
    fn system_env_sees_the_process_environment() {
        std::env::set_var("PHYSIS_ENV_BOUNDS_PROBE_SYSTEM", "seen");
        assert_eq!(
            system().get("PHYSIS_ENV_BOUNDS_PROBE_SYSTEM").as_deref(),
            Some("seen")
        );
        std::env::remove_var("PHYSIS_ENV_BOUNDS_PROBE_SYSTEM");
    }
}
