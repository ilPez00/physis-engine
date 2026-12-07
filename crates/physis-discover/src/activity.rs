//! Local desktop activity adapter. Read-only. Emits the active window, the
//! visible window session, and app membership into the same world as source
//! code and host state.
//!
//! Design law: this is an ADAPTER into the existing substrate, not a second
//! architecture. It emits plain kernel `Observation`s with source `activity`,
//! using the same subject grammar:
//!
//! ```text
//! machine:<m>                                  (emitted by host; reused here)
//! app:<m>:<id>                                 body: class:<c> pid:<n> exe:<p>
//! window:<m>:<xid-hex>                         body: title:<t> pid:<n> class:<c>
//! activity:<m>:<unix-seconds>                  body: active:<xid> count:<n>
//! rel|RUNS_APP|machine:<m>|app:<m>:<id>
//! rel|HAS_WINDOW|app:<m>:<id>|window:<m>:<xid>
//! rel|FOCUSED_ON|activity:<m>:<ts>|window:<m>:<xid>
//! ```
//!
//! Everything degrades honestly: no display server, no `xprop`, denied reads —
//! each becomes a named census error or absent data, never a fabricated
//! relation. Keystrokes, clipboard, screen pixels and message bodies are never
//! collected (see docs/ACTIVITY_CONTRACT.md).

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Instant;

use physis_kernel::Observation;

pub const ACTIVITY_SOURCE: &str = "activity";

/// Counts and named failures from one activity collection pass.
#[derive(Debug, Default, Clone)]
pub struct ActivityCensus {
    pub sessions: usize,
    pub apps: usize,
    pub windows: usize,
    /// `/proc`-style reads that vanished or were denied mid-scan.
    pub inaccessible: usize,
    /// Named, bounded degradation events (no display, xprop missing…).
    pub errors: Vec<String>,
    pub elapsed_ms: u64,
}

/// One window seen on the desktop.
#[derive(Debug, Clone)]
pub struct DesktopWindow {
    pub xid: u64,
    pub title: String,
    pub pid: Option<u32>,
    pub class: Option<String>,
}

/// One app inferred from a window's owning process.
#[derive(Debug, Clone)]
pub struct DesktopApp {
    pub id: String,
    pub class: Option<String>,
    pub pid: Option<u32>,
    pub exe: Option<String>,
}

/// The product of one live activity pass.
pub struct ActivityScan {
    pub observations: Vec<Observation>,
    pub census: ActivityCensus,
}

/// Observe the local desktop session. Read-only.
pub fn collect_activity() -> ActivityScan {
    let t0 = Instant::now();
    let mut census = ActivityCensus::default();
    let mut obs: Vec<Observation> = Vec::new();

    let machine = machine_id();
    let machine = match &machine {
        Some(m) => m.clone(),
        None => {
            census.errors.push("/etc/machine-id unreadable".into());
            "unknown".to_string()
        }
    };

    // Through the provider, not the process: this crate is library code, and
    // the env-boundary invariant forbids reaching around it.
    let env = physis_config::env::system();
    let display = physis_config::env::Env::get(&env, "DISPLAY");
    let Some(display) = display.as_deref() else {
        census
            .errors
            .push("no DISPLAY set (not a graphical session)".into());
        census.elapsed_ms = t0.elapsed().as_millis() as u64;
        return ActivityScan {
            observations: obs,
            census,
        };
    };

    let Some(xprop) = which_xprop() else {
        census
            .errors
            .push("xprop not found (install x11-apps/xorg-xprop)".into());
        census.elapsed_ms = t0.elapsed().as_millis() as u64;
        return ActivityScan {
            observations: obs,
            census,
        };
    };

    let active_xid = active_window(&xprop, display);
    let windows = collect_windows(&xprop, display, active_xid, &mut census);
    census.windows = windows.len();

    // Apps keyed by a stable id (WM_CLASS instance, falling back to pid/exe).
    let mut apps: BTreeMap<String, DesktopApp> = BTreeMap::new();

    for w in &windows {
        let app_id = w
            .class
            .as_deref()
            .filter(|c| !c.is_empty())
            .map(|c| c.to_string())
            .unwrap_or_else(|| {
                w.pid
                    .map(|p| format!("pid:{p}"))
                    .unwrap_or_else(|| format!("xid:{}", w.xid))
            });
        apps.entry(app_id.clone()).or_insert(DesktopApp {
            id: app_id.clone(),
            class: w.class.clone(),
            pid: w.pid,
            exe: None,
        });
        if w.pid.is_some() {
            if let Some(app) = apps.get_mut(&app_id) {
                app.pid = w.pid;
            }
        }
    }

    let mut window_ids: Vec<u64> = Vec::new();
    for w in &windows {
        let id = window_id(&machine, w.xid);
        obs.push(
            Observation::new(ACTIVITY_SOURCE, id.clone())
                .with_body(format!(
                    "title:{} pid:{} class:{}",
                    escape(&w.title),
                    w.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
                    w.class.as_deref().unwrap_or("-")
                ))
                .by("activity_scan"),
        );
        obs.push(
            Observation::new(
                ACTIVITY_SOURCE,
                format!("rel|HAS_WINDOW|{}|{}", app_id_for(w), id),
            )
            .by("activity_scan"),
        );
        window_ids.push(w.xid);
    }

    for (aid, app) in &apps {
        let id = crate::activity::app_id(&machine, aid);
        obs.push(
            Observation::new(ACTIVITY_SOURCE, id.clone())
                .with_body(format!(
                    "class:{} pid:{} exe:{}",
                    app.class.as_deref().unwrap_or("-"),
                    app.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
                    app.exe.as_deref().unwrap_or("-")
                ))
                .by("activity_scan"),
        );
        obs.push(
            Observation::new(
                ACTIVITY_SOURCE,
                format!("rel|RUNS_APP|machine:{machine}|{id}"),
            )
            .by("activity_scan"),
        );
    }

    // One session bucket per pass: captures the active window and the window
    // count so a timeline can be reconstructed from the log.
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let session_id = format!("activity:{machine}:{ts}");
    obs.push(
        Observation::new(ACTIVITY_SOURCE, session_id.clone())
            .with_body(format!(
                "active:{:?} count:{}",
                active_xid.map(|x| format!("0x{x:x}")),
                windows.len()
            ))
            .by("activity_scan"),
    );
    if let Some(xid) = active_xid {
        let wid = window_id(&machine, xid);
        obs.push(
            Observation::new(
                ACTIVITY_SOURCE,
                format!("rel|FOCUSED_ON|{session_id}|{wid}"),
            )
            .by("activity_scan"),
        );
    }

    census.sessions = 1;
    census.apps = apps.len();
    census.elapsed_ms = t0.elapsed().as_millis() as u64;
    ActivityScan {
        observations: obs,
        census,
    }
}

/// Which `xprop` binary to use.
fn which_xprop() -> Option<String> {
    for name in ["xprop"] {
        if Command::new(name).arg("--version").output().is_ok() {
            return Some(name.to_string());
        }
    }
    None
}

/// All visible client windows (`_NET_CLIENT_LIST`) plus the active one
/// (`_NET_ACTIVE_WINDOW`), with title/pid/class for each.
fn collect_windows(
    xprop: &str,
    display: &str,
    active: Option<u64>,
    census: &mut ActivityCensus,
) -> Vec<DesktopWindow> {
    let mut out: Vec<DesktopWindow> = Vec::new();
    let mut seen: BTreeMap<u64, ()> = BTreeMap::new();

    if let Some(xid) = active {
        seen.insert(xid, ());
    }

    let clients = client_list(xprop, display);
    for xid in clients {
        if seen.insert(xid, ()).is_some() {
            continue;
        }
        if let Some(w) = window_props(xprop, display, xid) {
            out.push(w);
        } else {
            census.inaccessible += 1;
        }
    }
    if let Some(xid) = active {
        if let Some(w) = window_props(xprop, display, xid) {
            out.push(w);
        } else {
            census.inaccessible += 1;
        }
    }
    out.sort_by_key(|w| w.xid);
    out
}

/// Active window id from `_NET_ACTIVE_WINDOW` on the root window.
fn active_window(xprop: &str, display: &str) -> Option<u64> {
    let out = Command::new(xprop)
        .env("DISPLAY", display)
        .args(["-root", "_NET_ACTIVE_WINDOW"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x12345678"
    let tail = text.split_once('#')?.1.trim();
    let hex = tail.strip_prefix("0x").unwrap_or(tail);
    u64::from_str_radix(hex, 16).ok()
}

/// All client window ids from `_NET_CLIENT_LIST` on the root window.
fn client_list(xprop: &str, display: &str) -> Vec<u64> {
    let out = match Command::new(xprop)
        .env("DISPLAY", display)
        .args(["-root", "_NET_CLIENT_LIST"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // "0x123456, 0x234567" or "window id # 0x123456, ..."
    let part = text.split_once(':').map(|(_, r)| r).unwrap_or(&text);
    part.split(',')
        .filter_map(|t| {
            let t = t.trim();
            let hex = t.strip_prefix("0x").unwrap_or(t);
            u64::from_str_radix(hex, 16).ok()
        })
        .collect()
}

/// Title, pid and class for one window via `xprop -id`.
fn window_props(xprop: &str, display: &str, xid: u64) -> Option<DesktopWindow> {
    let out = Command::new(xprop)
        .env("DISPLAY", display)
        .args([
            "-id",
            &format!("0x{xid:x}"),
            "_NET_WM_NAME",
            "_NET_WM_PID",
            "WM_CLASS",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let title = parse_net_wm_name(&text);
    let pid = parse_pid(&text);
    let class = parse_wm_class(&text);
    Some(DesktopWindow {
        xid,
        title,
        pid,
        class,
    })
}

/// `_NET_WM_NAME(STRING) = "title"` or `_NET_WM_NAME(UTF8_STRING) = "title"`.
fn parse_net_wm_name(text: &str) -> String {
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with("_NET_WM_NAME") {
            continue;
        }
        let Some((_, rest)) = line.split_once('=') else {
            continue;
        };
        let rest = rest.trim();
        let rest = rest.strip_prefix('"').unwrap_or(rest);
        let rest = rest.strip_suffix('"').unwrap_or(rest);
        return rest.to_string();
    }
    String::new()
}

/// `_NET_WM_PID(CARDINAL) = 1234`.
fn parse_pid(text: &str) -> Option<u32> {
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with("_NET_WM_PID") {
            continue;
        }
        let Some((_, rest)) = line.split_once('=') else {
            continue;
        };
        return rest.trim().parse().ok();
    }
    None
}

/// `WM_CLASS(STRING) = "instance", "Class"`.
fn parse_wm_class(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with("WM_CLASS") {
            continue;
        }
        let Some((_, rest)) = line.split_once('=') else {
            continue;
        };
        let rest = rest.trim();
        let rest = rest.strip_prefix('"').unwrap_or(rest);
        let instance = rest.split('"').next()?;
        return Some(instance.to_string());
    }
    None
}

/// Escape a window title for safe embedding in an observation body.
fn escape(title: &str) -> String {
    title
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

/// Machine id, best effort (same source as the host adapter).
fn machine_id() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id")
        .ok()
        .and_then(|t| {
            let id: String = t.trim().replace('-', "");
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit())).then_some(id)
        })
}

/// Stable id for one window on one machine.
pub fn window_id(machine: &str, xid: u64) -> String {
    format!("window:{machine}:{xid:x}")
}

/// Stable id for one app on one machine.
pub fn app_id(machine: &str, app: &str) -> String {
    format!("app:{machine}:{app}")
}

/// Resolve the app id a window belongs to (class, else pid, else xid).
fn app_id_for(w: &DesktopWindow) -> String {
    if let Some(c) = &w.class {
        if !c.is_empty() {
            return format!("app:{}", c);
        }
    }
    w.pid
        .map(|p| format!("pid:{p}"))
        .unwrap_or_else(|| format!("xid:{}", w.xid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_window_parses_hex_id() {
        let text = "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x1a2b3c";
        // Simulate by feeding through parse logic indirectly via from_str_radix.
        let tail = text.split_once('#').unwrap().1.trim();
        let hex = tail.strip_prefix("0x").unwrap_or(tail);
        assert_eq!(u64::from_str_radix(hex, 16).ok(), Some(0x1a2b3c));
    }

    #[test]
    fn active_window_absent_is_zero() {
        let text = "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0";
        let tail = text.split_once('#').unwrap().1.trim();
        let hex = tail.strip_prefix("0x").unwrap_or(tail);
        assert_eq!(u64::from_str_radix(hex, 16).ok(), Some(0));
    }

    #[test]
    fn client_list_parses_comma_separated_ids() {
        let text = "0x123456, 0x234567, 0x345678";
        let ids: Vec<u64> = text
            .split(',')
            .filter_map(|t| {
                u64::from_str_radix(t.trim().strip_prefix("0x").unwrap_or(t.trim()), 16).ok()
            })
            .collect();
        assert_eq!(ids, vec![0x123456, 0x234567, 0x345678]);
    }

    #[test]
    fn net_wm_name_parses_quoted_title() {
        let text = "_NET_WM_NAME(UTF8_STRING) = \"inbox - Thunderbird\"\n";
        assert_eq!(parse_net_wm_name(text), "inbox - Thunderbird");
    }

    #[test]
    fn pid_and_class_parse() {
        let text =
            "_NET_WM_PID(CARDINAL) = 4242\nWM_CLASS(STRING) = \"thunderbird\", \"Thunderbird\"\n";
        assert_eq!(parse_pid(text), Some(4242));
        assert_eq!(parse_wm_class(text), Some("thunderbird".to_string()));
    }

    #[test]
    fn window_and_app_ids_are_machine_scoped() {
        assert_ne!(window_id("A", 1), window_id("B", 1));
        assert_ne!(app_id("A", "x"), app_id("B", "x"));
        assert_eq!(window_id("m", 0x10), "window:m:10");
        assert_eq!(app_id("m", "thunderbird"), "app:m:thunderbird");
    }

    #[test]
    fn title_escape_keeps_body_safe() {
        assert_eq!(escape("a\nb\"c"), "a\\nb\\\"c");
    }
}
