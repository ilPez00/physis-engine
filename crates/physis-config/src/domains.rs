//! The domain surface: one list, read by every shell.
//!
//! The web UI serves `/ui/<domain>` from hand-written HTML, and the native GUI
//! now shows the same list instead of a second, invented one. A domain appears
//! once here; each shell decides how much of it it can honestly render.
//!
//! `kinds` is the *world* side of a domain: the entity kinds its imports
//! produce. An empty list means "no domain kind is declared yet", which is the
//! truth for most of them — their pages are engines over generic objects, not
//! owners of a type. Filling this in to look complete would be a lie the GUI
//! would then render.

/// What a shell may claim about a domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The page and its tools exist; it is a thin client over the engine.
    Live,
    /// Partner- or licence-gated: the surface exists and refuses to work.
    Refused(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Domain {
    /// Route segment under `/ui/`, also the display name.
    pub name: &'static str,
    pub title: &'static str,
    /// Entity kinds this domain owns in the world. Usually empty.
    pub kinds: &'static [&'static str],
    pub status: Status,
}

pub const DOMAINS: &[Domain] = &[
    domain("workbench", "Workbench", &[], Status::Live),
    domain("world", "World", &[], Status::Live),
    domain("globe", "Globe", &["geo"], Status::Live),
    domain("graph", "Graph", &[], Status::Live),
    domain("evidence", "Evidence", &[], Status::Live),
    domain("industrial", "Industrial", &[], Status::Live),
    domain("osint", "OSINT", &[], Status::Live),
    domain("compliance", "Compliance", &[], Status::Live),
    domain("cyber", "Cyber", &[], Status::Live),
    domain(
        "health",
        "Health",
        &[],
        Status::Refused(
            "partner-gated: no clinical ingestion, consent or patient-access capability is configured",
        ),
    ),
    domain("people", "People", &[], Status::Live),
    domain("ops", "Ops", &[], Status::Live),
    domain("distribution", "Distribution", &[], Status::Live),
    domain("catalogue", "Catalogue", &[], Status::Live),
    domain("plan", "Plan", &[], Status::Live),
    domain("code", "Code", &[], Status::Live),
    domain("docs", "Docs", &[], Status::Live),
    domain("control", "Control", &[], Status::Live),
    domain("settings", "Settings", &[], Status::Live),
];

const fn domain(
    name: &'static str,
    title: &'static str,
    kinds: &'static [&'static str],
    status: Status,
) -> Domain {
    Domain {
        name,
        title,
        kinds,
        status,
    }
}

pub fn by_name(name: &str) -> Option<&'static Domain> {
    DOMAINS.iter().find(|d| d.name == name)
}

#[cfg(test)]
mod tests {
    use super::{by_name, Status, DOMAINS};

    #[test]
    fn every_domain_is_listed_once_and_health_refuses() {
        let mut names: Vec<&str> = DOMAINS.iter().map(|d| d.name).collect();
        names.sort_unstable();
        let mut deduped = names.clone();
        deduped.dedup();
        assert_eq!(names, deduped, "a domain listed twice would render twice");
        assert_eq!(
            by_name("health").map(|d| d.status),
            Some(Status::Refused(
                "partner-gated: no clinical ingestion, consent or patient-access capability is configured"
            ))
        );
        assert_eq!(by_name("globe").map(|d| d.kinds), Some(&["geo"][..]));
        assert!(by_name("nope").is_none());
    }
}
