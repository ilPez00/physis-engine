//! The shared object link (`--select <canonical id>`) for the HUD.
//!
//! Two properties matter and both are cheap to break: the flag must parse, and
//! a link that names an id the world does not hold must resolve to nothing
//! rather than to a near-match. The selection is a claim about a real object;
//! guessing would turn a dead link into a plausible-looking wrong one.

use crate::app::resolve_link_focus;
use crate::Cli;
use clap::Parser;

#[test]
fn hud_object_link_flag_parses() {
    let cli = Cli::try_parse_from(["physis-hud", "--select", "file:main.py"]).unwrap();
    assert_eq!(cli.select.as_deref(), Some("file:main.py"));
}

#[test]
fn hud_object_link_resolves_only_existing_ids() {
    let ids = vec![
        "file:main.py".to_string(),
        "symbol:main.py::main".to_string(),
    ];
    assert_eq!(
        resolve_link_focus(Some("file:main.py".into()), &ids),
        Some("file:main.py".into())
    );
    assert_eq!(
        resolve_link_focus(Some("file:missing.rs".into()), &ids),
        None
    );
    assert_eq!(resolve_link_focus(None, &ids), None);
}
