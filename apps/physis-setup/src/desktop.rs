//! XDG desktop entries for the setup TUI and the native surfaces that are
//! actually built. Same convention as `scripts/launch-gui.py::install_desktop`:
//! `$XDG_DATA_HOME/applications/physis-<slug>.desktop`, Desktop Entry quoting
//! (not shell quoting), `%` escaped.

use std::path::Path;

use physis_config::env::Env;

/// Desktop-Entry quoting: backslash-escape the reserved characters and `%`.
pub fn quote(value: &str) -> String {
    let mut v = value.replace('%', "%%");
    for c in ['\\', '"', '`', '$'] {
        v = v.replace(c, &format!("\\{c}"));
    }
    format!("\"{v}\"")
}

/// One entry's text (pure, tested).
pub fn entry_text(name: &str, exec: &str, terminal: bool) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={}\nTerminal={}\nCategories=Development;Utility;\n",
        quote(exec),
        terminal
    )
}

/// App dir: `$XDG_DATA_HOME/applications` (default `~/.local/share`).
pub fn app_dir(env: &dyn Env) -> std::path::PathBuf {
    let data = env
        .get_raw("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            env.get_raw("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("/"))
                .join(".local/share")
        });
    data.join("applications")
}

/// Write entries for physis-setup plus every present native surface.
/// Returns the written paths.
pub fn install(root: &Path, bin: &Path, env: &dyn Env) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let dir = app_dir(env);
    std::fs::create_dir_all(&dir)?;
    let mut entries = vec![(
        "physis-setup",
        "Physis Setup",
        format!("{} --path {}", bin.display(), root.display()),
        true,
    )];
    for s in crate::discover::native_surfaces(root, env) {
        if s.present {
            entries.push((
                Box::leak(s.id.clone().into_boxed_str()),
                Box::leak(s.name.clone().into_boxed_str()),
                s.command.join(" "),
                s.id == "physis-hud" || s.id == "aion",
            ));
        }
    }
    let mut written = Vec::new();
    for (slug, name, exec, terminal) in entries {
        let p = dir.join(format!("{slug}.desktop"));
        std::fs::write(&p, entry_text(name, &exec, terminal))?;
        written.push(p);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_escapes_reserved_and_percent() {
        assert_eq!(quote("a\"b$c`d\\e%f"), "\"a\\\"b\\$c\\`d\\\\e%%f\"");
    }

    #[test]
    fn entry_text_shape() {
        let t = entry_text("Physis HUD", "/usr/bin/physis-hud", true);
        assert!(t.starts_with("[Desktop Entry]\n"));
        assert!(t.contains("Name=Physis HUD\n"));
        assert!(t.contains("Exec=\"/usr/bin/physis-hud\"\n"));
        assert!(t.contains("Terminal=true\n"));
    }
}
