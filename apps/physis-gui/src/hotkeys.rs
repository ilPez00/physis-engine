//! Hotkey map — one source for the bindings, the Settings-table render and
//! the keyboard handling in `GuiApp::update`.
//!
//! Same default everywhere: plain-key actions only fire when no widget holds
//! focus (so typing `f` in a text field never toggles the sidebar); Ctrl
//! chords fire anywhere.

use eframe::egui;

/// Every keyboard action the GUI understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Workspace,
    Activity,
    ToggleExecution,
    ShortcutHelp,
    NextTab,
    PrevTab,
    SidebarNext,
    SidebarPrev,
    CommandBox,
    ToggleFocus,
    Observe,
    Search,
    Notebook,
    Editor,
    FileManager,
    Terminal,
    Settings,
    Help,
    NewWindow,
    CloseWindow,
    GraphFocusPrev,
    GraphFocusNext,
    GraphOpen,
    GraphBack,
    /// Jump to the nth visible tab (0-based; digits 1-9 map to JumpTab(0)..JumpTab(8)).
    JumpTab(usize),
}

/// One row of the default layout: `(Action, key hint, fires while a text
/// field has focus)`.
pub(crate) static BINDINGS: [(&str, Action); 24] = [
    ("Ctrl+R", Action::ToggleExecution),
    ("Shift+?", Action::ShortcutHelp),
    ("Ctrl+1", Action::Workspace),
    ("Ctrl+2", Action::Activity),
    ("Ctrl+Tab", Action::NextTab),
    ("Ctrl+Shift+Tab", Action::PrevTab),
    ("J", Action::SidebarNext),
    ("K", Action::SidebarPrev),
    ("Ctrl+K", Action::CommandBox),
    ("F", Action::ToggleFocus),
    ("O", Action::Observe),
    ("/", Action::Search),
    ("Ctrl+B", Action::Notebook),
    ("Ctrl+E", Action::Editor),
    ("Ctrl+F", Action::FileManager),
    ("Ctrl+T", Action::Terminal),
    ("Ctrl+,", Action::Settings),
    ("F1", Action::Help),
    ("Ctrl+N", Action::NewWindow),
    ("Ctrl+W", Action::CloseWindow),
    ("ArrowUp", Action::GraphFocusPrev),
    ("ArrowDown", Action::GraphFocusNext),
    ("Enter", Action::GraphOpen),
    ("B", Action::GraphBack),
];

/// Digit bindings: `1`..`9` jump to the 1st..9th visible tab. These are NOT in
/// `BINDINGS` because the digit key maps to an index, not to a fixed action, so
/// they are handled specially in `fired()`.
pub(crate) static DIGIT_BINDINGS: [(egui::Key, usize); 9] = [
    (egui::Key::Num1, 0),
    (egui::Key::Num2, 1),
    (egui::Key::Num3, 2),
    (egui::Key::Num4, 3),
    (egui::Key::Num5, 4),
    (egui::Key::Num6, 5),
    (egui::Key::Num7, 6),
    (egui::Key::Num8, 7),
    (egui::Key::Num9, 8),
];

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Action::Workspace => "open workspace",
            Action::Activity => "open activity",
            Action::ToggleExecution => "toggle execution drawer",
            Action::ShortcutHelp => "show shortcut map",
            Action::NextTab => "next tab",
            Action::PrevTab => "previous tab",
            Action::SidebarNext => "next sidebar row",
            Action::SidebarPrev => "previous sidebar row",
            Action::CommandBox => "focus command box",
            Action::ToggleFocus => "toggle sidebar focus",
            Action::Observe => "observe now",
            Action::Search => "open search",
            Action::Notebook => "open notebook",
            Action::Editor => "open editor",
            Action::FileManager => "open file manager",
            Action::Terminal => "open terminal",
            Action::Settings => "open settings",
            Action::Help => "open help",
            Action::NewWindow => "open shared quick view",
            Action::CloseWindow => "dismiss quick view or return to paper",
            Action::GraphFocusPrev => "focus the previous graph node",
            Action::GraphFocusNext => "focus the next graph node",
            Action::GraphOpen => "activate sidebar row or open the focused graph node",
            Action::GraphBack => "back to the previous graph root",
            Action::JumpTab(index) => [
                "numbered tool 1",
                "numbered tool 2",
                "numbered tool 3",
                "numbered tool 4",
                "numbered tool 5",
                "numbered tool 6",
                "numbered tool 7",
                "numbered tool 8",
                "numbered tool 9",
            ][index.min(8)],
        }
    }
}

/// Return the action whose key was just pressed, or `None`.
///
/// `text_focus`: a text field (command box, editor buffer, …) holds focus.
/// Plain-key actions are suppressed so typed letters never leak into global
/// shortcuts; Ctrl chords stay live.
pub(crate) fn fired(
    ui: &egui::Ui,
    text_focus: bool,
    keymap: Option<&crate::keymap::Keymap>,
) -> Option<Action> {
    if let Some(keymap) = keymap {
        for (default, action) in BINDINGS {
            if crate::keymap::matches(ui, keymap.binding(action, default), text_focus) {
                return Some(action);
            }
        }
        for (key, index) in DIGIT_BINDINGS {
            let action = Action::JumpTab(index);
            if crate::keymap::matches(ui, keymap.binding(action, key.name()), text_focus) {
                return Some(action);
            }
        }
        return None;
    }
    // Digit keys jump to the 1st..9th visible tab. Plain keys, so they are
    // suppressed while a text field has focus (handled by the `!text_focus`
    // check below).
    if !text_focus && ui.input(|i| i.modifiers == egui::Modifiers::NONE) {
        for (key, index) in DIGIT_BINDINGS {
            if ui.input(|i| i.key_pressed(key)) {
                return Some(Action::JumpTab(index));
            }
        }
    }
    for (hint, action) in BINDINGS {
        if matches(hint, ui) && (action.is_chord() || !text_focus) {
            return Some(action);
        }
    }
    None
}

/// Compact label for a binding hint, in the kbd idiom: `Ctrl+Shift+Tab` →
/// `⌃⇧Tab`. Keeps every binding visible in one legend row.
pub(crate) fn compact(hint: &str) -> String {
    let mut out = String::new();
    for part in hint.split('+') {
        match part {
            "Ctrl" => out.push('⌃'),
            "Shift" => out.push('⇧'),
            "Alt" => out.push('⌥'),
            other => out.push_str(other),
        }
    }
    out
}

impl Action {
    /// True for the bindings that fire even while a text field has focus.
    /// The legend shows only these: the chords are the ones a user can
    /// always reach.
    pub(crate) fn is_chord_public(self) -> bool {
        self.is_chord()
    }

    fn is_chord(self) -> bool {
        !matches!(
            self,
            Action::ToggleFocus
                | Action::Observe
                | Action::Search
                | Action::GraphFocusPrev
                | Action::GraphFocusNext
                | Action::GraphOpen
                | Action::GraphBack
                | Action::JumpTab(_)
                | Action::SidebarNext
                | Action::SidebarPrev
                | Action::ShortcutHelp
        )
    }
}

/// Does the current input state exactly match one binding hint?
fn matches(hint: &str, ui: &egui::Ui) -> bool {
    let with = |key: egui::Key, ctrl: bool, shift: bool| {
        ui.input(|i| {
            i.key_pressed(key)
                && i.modifiers.ctrl == ctrl
                && i.modifiers.shift == shift
                && !i.modifiers.alt
                && !i.modifiers.mac_cmd
        })
    };
    match hint {
        "Ctrl+1" => with(egui::Key::Num1, true, false),
        "Ctrl+2" => with(egui::Key::Num2, true, false),
        "Ctrl+R" => with(egui::Key::R, true, false),
        "Shift+?" => with(egui::Key::Questionmark, false, true),
        "F" => with(egui::Key::F, false, false),
        "O" => with(egui::Key::O, false, false),
        "J" => with(egui::Key::J, false, false),
        "K" => with(egui::Key::K, false, false),
        "/" => with(egui::Key::Slash, false, false),
        "F1" => with(egui::Key::F1, false, false),
        "Ctrl+Tab" => with(egui::Key::Tab, true, false),
        "Ctrl+Shift+Tab" => with(egui::Key::Tab, true, true),
        "Ctrl+K" => with(egui::Key::K, true, false),
        "Ctrl+B" => with(egui::Key::B, true, false),
        "Ctrl+E" => with(egui::Key::E, true, false),
        "Ctrl+F" => with(egui::Key::F, true, false),
        "Ctrl+T" => with(egui::Key::T, true, false),
        "Ctrl+N" => with(egui::Key::N, true, false),
        "Ctrl+W" => with(egui::Key::W, true, false),
        "Ctrl+," => with(egui::Key::Comma, true, false),
        "ArrowUp" => with(egui::Key::ArrowUp, false, false),
        "ArrowDown" => with(egui::Key::ArrowDown, false, false),
        "Enter" => with(egui::Key::Enter, false, false),
        "B" => with(egui::Key::B, false, false),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_action(key: egui::Key, modifiers: egui::Modifiers, text_focus: bool) -> Option<Action> {
        let ctx = egui::Context::default();
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            },
            |ui| action = fired(ui, text_focus, None),
        );
        output.textures_delta.clear();
        action
    }

    #[test]
    fn sidebar_keys_are_advertised_and_dispatch_without_text_focus() {
        for (key, hint) in [(egui::Key::J, "J"), (egui::Key::K, "K")] {
            let action = key_action(key, egui::Modifiers::NONE, false);
            assert!(
                action.is_some(),
                "{hint} must use the shared binding dispatch"
            );
            assert!(BINDINGS
                .iter()
                .any(|(h, a)| *h == hint && Some(*a) == action));
            assert_eq!(key_action(key, egui::Modifiers::NONE, true), None);
            assert_eq!(key_action(key, egui::Modifiers::ALT, false), None);
            assert_eq!(key_action(key, egui::Modifiers::MAC_CMD, false), None);
        }
    }

    #[test]
    fn digit_keys_respect_text_focus_and_modifiers() {
        assert_eq!(
            key_action(egui::Key::Num3, egui::Modifiers::NONE, false),
            Some(Action::JumpTab(2))
        );
        assert_eq!(
            key_action(egui::Key::Num3, egui::Modifiers::NONE, true),
            None
        );
        assert_eq!(
            key_action(egui::Key::Num3, egui::Modifiers::CTRL, false),
            None
        );
    }

    #[test]
    fn a_focused_text_field_keeps_digits_and_sidebar_letters() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut text))
                .request_focus();
        });
        output.textures_delta.clear();
        let mut actions = Vec::new();
        for (key, character) in [
            (egui::Key::Num3, "3"),
            (egui::Key::J, "j"),
            (egui::Key::K, "k"),
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::Text(character.into()),
                    ],
                    ..Default::default()
                },
                |ui| {
                    let focused = ui.memory(|m| m.focused().is_some());
                    actions.push(fired(ui, focused, None));
                    ui.add(egui::TextEdit::singleline(&mut text));
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(text, "3jk");
        assert!(
            actions.iter().all(Option::is_none),
            "typing must not dispatch navigation: {actions:?}"
        );
    }

    /// The legend shows the chords — the bindings that work even while a text
    /// field has focus — and it shows them from this one table, so a binding
    /// cannot be in the app and missing from the legend.
    #[test]
    fn legend_shows_only_chords() {
        let chords: Vec<&str> = BINDINGS
            .iter()
            .filter(|(_, a)| a.is_chord_public())
            .map(|(h, _)| *h)
            .collect();
        assert!(chords.len() >= 6, "the legend needs a few chords");
        assert!(chords.contains(&"Ctrl+K"));
        for h in &chords {
            assert!(!compact(h).is_empty(), "{h} has no legend label");
        }
        // The plain keys are still bound, they are just not in the legend.
        assert!(BINDINGS.iter().any(|(_, a)| *a == Action::Observe));
        assert!(!chords.contains(&"O"));
    }

    #[test]
    fn compact_labels_are_short_and_lossless() {
        assert_eq!(compact("Ctrl+K"), "⌃K");
        assert_eq!(compact("Ctrl+Shift+Tab"), "⌃⇧Tab");
        assert_eq!(compact("F1"), "F1");
        assert_eq!(compact("/"), "/");
        assert_eq!(compact("Ctrl+,"), "⌃,");
    }
}
