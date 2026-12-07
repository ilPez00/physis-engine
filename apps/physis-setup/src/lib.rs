//! physis-setup — TUI installer, launcher and configurator for physis-next.
//!
//! Install tab: requirements + opt-in features + peripherals (status derived,
//! never hand-listed). Configure tab: runtime knobs via `physis-config` and
//! API keys written to `~/.physis/env` (masked, never displayed). Launch tab:
//! discovered GUIs, web domains, CLIs, voice, agents and adjacent projects.

pub mod desktop;
pub mod discover;
pub mod keys;
pub mod ui;
