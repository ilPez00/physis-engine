//! User shortcuts, shared across projects. Empty binding explicitly disables it.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::hotkeys::{Action, BINDINGS};
use eframe::egui;

const QUICK_VIEW: &str = "global quick view";

pub(crate) struct Keymap {
    pub overrides: BTreeMap<String, String>,
    drafts: BTreeMap<String, String>,
    path: PathBuf,
    pub status: String,
}

fn rows() -> Vec<(&'static str, &'static str)> {
    let mut rows: Vec<_> = BINDINGS
        .iter()
        .map(|(hint, action)| (action.label(), *hint))
        .collect();
    rows.extend(
        crate::hotkeys::DIGIT_BINDINGS
            .iter()
            .map(|(key, index)| (Action::JumpTab(*index).label(), key.name())),
    );
    rows.push((QUICK_VIEW, "Super+Space"));
    rows
}

impl Keymap {
    pub fn load(path: PathBuf) -> Self {
        let (overrides, status) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<BTreeMap<String, String>>(&bytes) {
                Ok(map) => match validate(&map) {
                    Ok(()) => (map, String::new()),
                    Err(e) => (
                        BTreeMap::new(),
                        format!("Invalid shortcuts file; defaults active: {e}"),
                    ),
                },
                Err(e) => (
                    BTreeMap::new(),
                    format!("Cannot parse shortcuts; defaults active: {e}"),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), String::new()),
            Err(e) => (
                BTreeMap::new(),
                format!("Cannot read shortcuts; defaults active: {e}"),
            ),
        };
        Self {
            drafts: overrides.clone(),
            overrides,
            path,
            status,
        }
    }

    pub fn binding<'a>(&'a self, action: Action, default: &'a str) -> &'a str {
        self.overrides
            .get(action.label())
            .map(String::as_str)
            .unwrap_or(default)
    }

    pub fn quick_view(&self) -> &str {
        self.overrides
            .get(QUICK_VIEW)
            .map(String::as_str)
            .unwrap_or("Super+Space")
    }

    /// Returns true after a validated, saved change (global registration refresh).
    pub fn editor(&mut self, ui: &mut egui::Ui) -> bool {
        ui.heading("Keyboard shortcuts");
        ui.label("All projects · Ctrl, Shift, Alt, Super and key name. Empty disables a shortcut.");
        let mut changed = false;
        egui::Grid::new("shortcut-editor")
            .num_columns(2)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for (label, default) in rows() {
                    ui.label(label);
                    let value = self
                        .drafts
                        .entry(label.into())
                        .or_insert_with(|| default.into());
                    ui.add(egui::TextEdit::singleline(value).desired_width(180.0));
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui.button("Apply shortcuts").clicked() {
                match validate(&self.drafts).and_then(|_| save(&self.path, &self.drafts)) {
                    Ok(()) => {
                        self.overrides = self.drafts.clone();
                        self.status = "Shortcuts saved for all projects".into();
                        changed = true;
                    }
                    Err(e) => self.status = e,
                }
            }
            if ui.button("Restore defaults").clicked() {
                match save(&self.path, &BTreeMap::new()) {
                    Ok(()) => {
                        self.drafts.clear();
                        self.overrides.clear();
                        self.status = "Default shortcuts restored".into();
                        changed = true;
                    }
                    Err(e) => self.status = e,
                }
            }
        });
        ui.label(&self.status);
        changed
    }
}

fn save(path: &Path, map: &BTreeMap<String, String>) -> Result<(), String> {
    let write = || -> anyhow::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("no shortcuts directory"))?;
        std::fs::create_dir_all(parent)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(map)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    };
    write().map_err(|e| format!("Shortcuts not applied: {e}"))
}

pub(crate) fn parse(binding: &str) -> Result<Option<egui::KeyboardShortcut>, String> {
    if binding.trim().is_empty() {
        return Ok(None);
    }
    let parts: Vec<_> = binding.trim().split('+').map(str::trim).collect();
    let mut modifiers = egui::Modifiers::NONE;
    for modifier in &parts[..parts.len() - 1] {
        match modifier.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers.ctrl = true,
            "shift" => modifiers.shift = true,
            "alt" => modifiers.alt = true,
            "super" | "meta" | "cmd" | "command" => modifiers.mac_cmd = true,
            _ => return Err(format!("Unknown modifier: {modifier}")),
        }
    }
    let name = parts[parts.len() - 1];
    let key = egui::Key::from_name(name)
        .or_else(|| egui::Key::from_name(&name.to_ascii_uppercase()))
        .ok_or_else(|| {
            format!("Unknown key: {name}. Use names such as Space, Escape, ArrowUp, F1.")
        })?;
    Ok(Some(egui::KeyboardShortcut::new(modifiers, key)))
}

fn validate(map: &BTreeMap<String, String>) -> Result<(), String> {
    let mut seen = Vec::new();
    for (label, default) in rows() {
        let value = map.get(label).map(String::as_str).unwrap_or(default);
        if let Some(shortcut) = parse(value)? {
            if let Some((_, prior)) = seen.iter().find(|(s, _)| *s == shortcut) {
                return Err(format!(
                    "Shortcut conflict: {label} and {prior} use {value}"
                ));
            }
            seen.push((shortcut, label));
        }
    }
    Ok(())
}

pub(crate) fn matches(ui: &egui::Ui, value: &str, text_focus: bool) -> bool {
    let Ok(Some(shortcut)) = parse(value) else {
        return false;
    };
    let m = shortcut.modifiers;
    let function_key = shortcut
        .logical_key
        .name()
        .strip_prefix('F')
        .is_some_and(|s| s.parse::<u8>().is_ok());
    if text_focus && !m.ctrl && !m.alt && !m.mac_cmd && !function_key {
        return false;
    }
    ui.input(|i| {
        i.events.iter().any(|event| {
            matches!(event,
            egui::Event::Key { key, pressed: true, modifiers, .. }
            if *key == shortcut.logical_key && modifiers.ctrl == m.ctrl
                && modifiers.shift == m.shift && modifiers.alt == m.alt
                && modifiers.mac_cmd == m.mac_cmd)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chord_uses_event_modifiers_even_when_released_in_the_same_frame() {
        let ctx = egui::Context::default();
        let mut found = false;
        let mut typed = true;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::ALT,
                    },
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                ],
                ..Default::default()
            },
            |ui| {
                found = matches(ui, "Alt+A", true);
                typed = matches(ui, "A", true);
            },
        );
        output.textures_delta.clear();
        assert!(
            found,
            "key release must not erase the modifier of an earlier key press"
        );
        assert!(!typed, "plain keys still belong to the text field");
    }
    #[test]
    fn conflicts_and_bad_keys_are_rejected_without_changes() {
        assert!(validate(&BTreeMap::new()).is_ok());
        let map = BTreeMap::from([("open activity".into(), "Ctrl+1".into())]);
        assert!(validate(&map).unwrap_err().contains("conflict"));
        assert!(parse("Ctrl+Dragon").is_err());
        assert!(parse("").unwrap().is_none());
    }
    #[test]
    fn shortcuts_persist_and_disabled_bindings_stay_disabled() {
        let path = std::env::temp_dir().join(format!("physis-keymap-{}.json", std::process::id()));
        let map = BTreeMap::from([
            ("open workspace".into(), "Alt+W".into()),
            ("open activity".into(), "".into()),
        ]);
        validate(&map).unwrap();
        save(&path, &map).unwrap();
        let keys = Keymap::load(path.clone());
        assert_eq!(keys.binding(Action::Workspace, "Ctrl+1"), "Alt+W");
        assert_eq!(keys.binding(Action::Activity, "Ctrl+2"), "");
        let _ = std::fs::remove_file(path);
    }
}
