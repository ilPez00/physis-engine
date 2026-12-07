//! `:help` must do what the UI promises. The overview NEXT line and the
//! magic hint both advertise `:help`; the parser must accept it and open
//! the help view (tab 12), not answer `unknown verb`.

use crate::app::Hud;

mod help_verb_tests {
    use super::Hud;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-hud-help-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn enter() -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    #[test]
    fn help_verb_opens_the_help_view_advertised_by_the_ui() {
        let root = temp_dir("verb");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        hud.tab = 0;
        hud.search_query = ":help".into();
        assert!(crate::event::handle_key(&mut hud, enter()));
        assert_eq!(hud.tab, 12, ":help must open the help view (tab 12)");
        assert!(
            !hud.magic_status
                .as_deref()
                .unwrap_or("")
                .contains("unknown verb"),
            ":help must not be rejected as unknown, got: {:?}",
            hud.magic_status
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

// Esc-as-quit: found on the Air test lab by scripted VNC input — pressing
// Esc outside any input closed the whole app (EXIT=0), twice, while every
// convention makes Esc a cancel/back key and the HUD only documents
// `q quit`. Esc must never be the quit key.

mod esc_tests {
    use super::Hud;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("physis-hud-esc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn esc_never_quits_the_app() {
        let root = temp_dir("noquit");
        let mut hud = Hud::load(&root, String::new()).unwrap();
        // No input open, no running agent, no tab-local editor: Esc used to
        // fall through to the quit branch and end the session.
        assert!(
            crate::event::handle_key(&mut hud, key(KeyCode::Esc)),
            "Esc must be consumed (no-op or cancel), never quit the app"
        );
        assert!(
            hud.magic_status.is_some(),
            "Esc outside any editable context should say what it did"
        );
        // The documented quit key stays the only quit key.
        assert!(
            !crate::event::handle_key(&mut hud, key(KeyCode::Char('q'))),
            "q remains the quit key"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
