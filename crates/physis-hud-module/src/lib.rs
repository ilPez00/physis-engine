//! The module seam: a view that owns its own state and draws itself.
//!
//! # Why this is generic
//!
//! `HudModule` used to take `&Hud` in every method, which meant any module
//! implementing it had to depend on the whole application — the editor took a
//! `&Hud` purely to satisfy this signature and never read a field of it. That
//! coupling is what kept the editor from being its own crate.
//!
//! The host is now a generic parameter, so a module can be rendered by
//! whatever holds it. `physis-hud` instantiates it with `Hud`; the editor
//! crate instantiates it with `()` because it genuinely needs nothing.
//!
//! `HudModule::render`'s host argument is optional context, not a
//! requirement: implementations are expected to ignore it unless they need
//! application state to draw.

use crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::Frame;

/// A view that owns its own state and draws itself into a frame.
///
/// `H` is the host: whatever owns the module and passes itself in. Implementors
/// that need no application state use `()`.
pub trait HudModule<H = ()> {
    /// Stable module id. Matched against the registry and `TAB_TO_MODULE`.
    fn id(&self) -> &str;

    /// Human-readable tab title.
    fn title(&self) -> &str;

    /// Draw into `area`. `host` is context, not a requirement — ignore it when
    /// the module is self-contained.
    fn render(&self, host: &H, area: Rect, f: &mut Frame) {
        let _ = (host, area, f);
    }

    /// Text form for `--snapshot`. No dispatcher calls this today; it exists
    /// so a module can expose a snapshot without the shell growing knowledge
    /// of its internals.
    #[allow(dead_code)]
    fn snapshot(&self, host: &H) -> Option<String> {
        let _ = host;
        None
    }

    /// Module-owned keys. `true` = consumed; `false` falls through to the
    /// global bindings, so quitting and navigation keep working.
    fn handle_key(&mut self, k: KeyEvent) -> bool {
        let _ = k;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    struct Probe;

    impl HudModule<()> for Probe {
        fn id(&self) -> &str {
            "probe"
        }
        fn title(&self) -> &str {
            "Probe"
        }
        fn render(&self, _host: &(), _area: Rect, _f: &mut Frame) {}
        fn snapshot(&self, _host: &()) -> Option<String> {
            Some("probe snapshot".into())
        }
    }

    /// The default render must not require a host: this is the property that
    /// let the editor implement the trait with `()`.
    #[test]
    fn the_default_implementations_need_no_host() {
        struct Bare;
        impl HudModule<()> for Bare {
            fn id(&self) -> &str {
                "bare"
            }
            fn title(&self) -> &str {
                "Bare"
            }
        }

        let backend = TestBackend::new(20, 5);
        let mut term = Terminal::new(backend).expect("terminal");
        // Both defaults, exercised through a `()` host.
        let r = term.draw(|f| {
            Bare.render(&(), f.size(), f);
            let _ = Bare.snapshot(&());
        });
        assert!(r.is_ok(), "default render must be a no-op, not a failure");
    }

    #[test]
    fn a_module_can_implement_the_trait_with_no_application_state() {
        let p = Probe;
        assert_eq!(p.id(), "probe");
        assert_eq!(p.title(), "Probe");
        assert_eq!(p.snapshot(&()), Some("probe snapshot".into()));
    }

    #[test]
    fn the_default_handle_key_consumes_nothing() {
        // Falling through is what keeps the global bindings (quit, tab
        // switching) alive while a module has the keyboard.
        struct Quiet;
        impl HudModule<()> for Quiet {
            fn id(&self) -> &str {
                "quiet"
            }
            fn title(&self) -> &str {
                "Quiet"
            }
        }
        let mut q = Quiet;
        let k = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        assert!(
            !q.handle_key(k),
            "the default must not consume keys, or global bindings die"
        );
    }

    /// The trait is generic over the host, so the same module can be rendered
    /// by different hosts without a second implementation.
    #[test]
    fn one_implementation_serves_two_hosts() {
        struct HostA;
        struct HostB;

        struct Shared;
        impl HudModule<HostA> for Shared {
            fn id(&self) -> &str {
                "shared"
            }
            fn title(&self) -> &str {
                "Shared"
            }
        }
        impl HudModule<HostB> for Shared {
            fn id(&self) -> &str {
                "shared"
            }
            fn title(&self) -> &str {
                "Shared"
            }
        }

        let s = Shared;
        assert_eq!(HudModule::<HostA>::id(&s), "shared");
        assert_eq!(HudModule::<HostB>::id(&s), "shared");
    }
}
