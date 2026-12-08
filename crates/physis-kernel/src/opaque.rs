//! Denotation-free handles over entity ids (Semantic ABI spine).
//!
//! A handle is `Ω-<48-bit sha256 prefix>` of the entity id (salted
//! when a non-empty salt is given) — deterministic and
//! storage-free: derivation by any holder of the id produces the
//! same handle, so no handle table needs to ship or persist.
//! Empty salt is the canonical form `physis opaque mint` uses;
//! bench protocols derive deranged handle spaces by salting.

use sha2::{Digest, Sha256};

/// The handle for `entity` under `salt` (`""` = canonical).
pub fn handle_of(entity: &str, salt: &str) -> String {
    let input = if salt.is_empty() {
        entity.to_string()
    } else {
        format!("{salt}:{entity}")
    };
    let digest = Sha256::digest(input.as_bytes());
    let hex: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("Ω-{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_handle_is_stable_and_salt_changes_it() {
        let a = handle_of("symbol:a.py::helper", "");
        assert_eq!(a, handle_of("symbol:a.py::helper", ""));
        assert!(a.starts_with("Ω-"));
        assert_ne!(a, handle_of("symbol:a.py::helper", "derange42"));
        assert_ne!(a, handle_of("symbol:a.py::other", ""));
    }
}
