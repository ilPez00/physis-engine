//! Local Linux host adapter (H0). Read-only. One more kind of reality in the
//! same world: machine, boot, services, processes, listening sockets.
//!
//! Design law: this is an ADAPTER into the existing substrate, not a second
//! architecture. It emits plain kernel `Observation`s with source `host`,
//! using the same subject grammar the other adapters use:
//!
//! ```text
//! machine:<machine-id>                       body: hostname, kernel (best effort)
//!                                            props lat/lon only when
//!                                            PHYSIS_HOST_LAT + _LON are set
//! boot:<boot-id>                             body: seen-by note
//! service:<m>:<unit>                         body: unit:<unit> state:<active> since:<ts>
//! process:<m>:<boot-id>:<pid>                body: comm:<c> exe:<p|-> cwd:<d|-> ppid:<n> start:<ticks>
//! socket:<m>:<proto>:<addr>:<port>           body: socket <proto> <addr>:<port> state:listen inode:<n>
//! rel|RUNS|machine:<m>|service:<m>:<u>
//! rel|RUNS|machine:<m>|process:<m>:<b>:<pid>
//! rel|OWNS|service:<m>:<u>|process:<m>:<b>:<pid>  (only with cgroup evidence)
//! rel|EXECUTES|process:<m>:<b>:<pid>|file:<abs>   (only when /proc/<pid>/exe resolves)
//! rel|WORKS_IN|process:<m>:<b>:<pid>|dir:<abs>    (only when /proc/<pid>/cwd resolves)
//! rel|LISTENS|process:<m>:<b>:<pid>|socket:<m>:... (only with fd↔/proc/net inode match)
//! ```
//!
//! Identity semantics (rigorous, documented):
//! - PIDs are ephemeral. `process:<m>:<boot-id>:<pid>` is boot-scoped: PID reuse
//!   across boots cannot collide, and reuse within one boot is separated by
//!   the process start time carried in the body (an incarnation is
//!   machine + boot-id + pid + start-time).
//! - H2 lands machine-scoped ids: `service:<m>:<unit>` / `process:<m>:<b>:<pid>`
//!   / `socket:<m>:<proto>:<addr>:<port>` so a local name on host A cannot
//!   collide with the same local name on host B. `machine:<id>` is globally
//!   unique (/etc/machine-id), so only the local-scoped kinds carry the prefix.
//! - Sockets are observations of current listening state, not permanent
//!   entities: the log keeps their history, the world shows the latest state
//!   (a socket no longer seen is `host gone:`-tombstoned like a process).
//! - A vanished `/proc/<pid>` mid-scan is a normal observable condition: the
//!   process is skipped, the census counts it, nothing fails.
//!
//! Everything here degrades honestly: no systemd, no /proc, denied reads —
//! each becomes a named census error or a missing field (`-`), never a
//! fabricated relation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use physis_kernel::Observation;

pub const HOST_SOURCE: &str = "host";

/// Counts and named failures from one host collection pass. Appended to
/// [`Discovered`](crate::Discovered) so product surfaces can report what was
/// seen and what was denied without re-reading /proc.
#[derive(Debug, Default, Clone)]
pub struct HostCensus {
    pub machine: Option<String>,
    pub boot: Option<String>,
    pub services: usize,
    pub processes: usize,
    pub sockets: usize,
    pub ifaces: usize,
    pub routes: usize,
    /// /proc entries that vanished mid-scan or denied a readlink.
    pub inaccessible: usize,
    /// Named, bounded degradation events (systemd absent, /proc/net missing…).
    pub errors: Vec<String>,
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------- pure parsing

/// Parse /etc/machine-id content: nonempty, hex, lowercased.
pub fn parse_machine_id(text: &str) -> Option<String> {
    parse_hex_id(text)
}

/// Parse /proc/sys/kernel/random/boot_id content: nonempty, hex, lowercased.
pub fn parse_boot_id(text: &str) -> Option<String> {
    parse_hex_id(text)
}

fn parse_hex_id(text: &str) -> Option<String> {
    // boot_id arrives as a hyphenated UUID; the canonical form is the plain
    // lowercase hex so identities are byte-stable across both spellings.
    let id: String = text.trim().trim_matches('"').replace('-', "");
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(id.to_ascii_lowercase())
    } else {
        None
    }
}

/// Why a /proc link read failed. Distinguishes "not there" (kernel threads
/// have no exe; a process exited) from "not allowed" (permission denied) —
/// the census counts only the latter plus vanished entries as inaccessible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFailure {
    NotFound,
    PermissionDenied,
    Other,
}

/// Pure classification of a link-read error (unit-testable without root).
pub fn classify_link_failure(err: &std::io::Error) -> LinkFailure {
    match err.kind() {
        std::io::ErrorKind::NotFound => LinkFailure::NotFound,
        std::io::ErrorKind::PermissionDenied => LinkFailure::PermissionDenied,
        _ => LinkFailure::Other,
    }
}

/// Pure: extract a systemd unit name from one /proc/<pid>/cgroup line.
/// Handles cgroup v2 (`0::/system.slice/sshd.service`) and v1
/// (`11:pids:/system.slice/sshd.service`). Returns the unit only when the
/// last path segment ends in `.service` — user slices, scopes and init
/// scope produce None, never a guessed service.
pub fn parse_cgroup_service(line: &str) -> Option<String> {
    let last = line.rsplit('/').next()?;
    if last.ends_with(".service") && last.contains('.') {
        Some(last.to_string())
    } else {
        None
    }
}

/// Pure: one line of `systemctl list-units --type=service --all --no-legend`.
/// Columns: UNIT LOAD ACTIVE SUB DESCRIPTION. Returns (unit, active-state).
pub fn parse_systemctl_line(line: &str) -> Option<(String, String)> {
    let mut cols = line.split_whitespace();
    let unit = cols.next()?;
    if !unit.ends_with(".service") {
        return None;
    }
    // load, then active
    let _load = cols.next()?;
    let active = cols.next()?.to_string();
    Some((unit.to_string(), active))
}

/// Pure: parse `systemctl show <unit> -p ActiveState,ActiveEnterTimestamp`
/// output into (state, since). Missing lines degrade to "-".
pub fn parse_systemctl_show(text: &str) -> (String, String) {
    let mut state = "-".to_string();
    let mut since = "-".to_string();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("ActiveState=") {
            if !v.is_empty() {
                state = v.to_string();
            }
        } else if let Some(v) = line.strip_prefix("ActiveEnterTimestamp=") {
            if !v.is_empty() {
                since = v.to_string();
            }
        }
    }
    (state, since)
}

/// One parsed /proc/net/tcp{,6} row (listening rows only are used by H0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenSocket {
    pub proto: &'static str,
    pub addr: String,
    pub port: u16,
    pub inode: u64,
}

/// Pure: parse one /proc/net/tcp{,6} data line into a ListenSocket when the
/// row is in TCP_LISTEN state (0A). `proto` is "tcp" or "tcp6".
pub fn parse_proc_net_listen(line: &str, proto: &'static str) -> Option<ListenSocket> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    // sl local_address rem_address st ... (trx/tx queue, tr/tm when, inode, ...)
    if cols.len() < 10 || cols[0] == "sl" {
        return None;
    }
    if cols[3] != "0A" {
        return None; // only LISTEN rows are sockets-in-waiting; others are connections
    }
    let (hex_addr, hex_port) = cols[1].split_once(':')?;
    let port = u16::from_str_radix(hex_port, 16).ok()?;
    let addr = decode_proc_net_addr(hex_addr, proto == "tcp6")?;
    let inode = cols[9].parse::<u64>().ok()?;
    Some(ListenSocket {
        proto,
        addr,
        port,
        inode,
    })
}

/// Pure: decode a /proc/net address. IPv4 is one little-endian dword
/// (`0100007F` → 127.0.0.1); IPv6 is four little-endian dwords in reverse
/// dword order. This is the kernel's documented format, not a guess.
pub fn decode_proc_net_addr(hex: &str, v6: bool) -> Option<String> {
    if !v6 {
        let bytes = decode_le_dwords(hex, 4)?;
        Some(format!(
            "{}.{}.{}.{}",
            bytes[0], bytes[1], bytes[2], bytes[3]
        ))
    } else {
        // Four little-endian dwords concatenated in printed order; each
        // decodes to its 4 address octets directly (::1 prints as
        // ...01000000 -> last octet 01). No dword reversal: the kernel
        // prints each u32 in host byte order already.
        let octets: [u8; 16] = decode_le_dwords(hex, 16)?.try_into().ok()?;
        Some(format_v6(&octets))
    }
}

fn decode_le_dwords(hex: &str, n_bytes: usize) -> Option<Vec<u8>> {
    // Each 8 hex chars = one little-endian u32 = 4 bytes; hex is 2 chars/byte.
    if hex.len() != n_bytes * 2 || !hex.len().is_multiple_of(8) {
        return None;
    }
    let mut out = Vec::with_capacity(n_bytes);
    for dword in hex.as_bytes().chunks(8) {
        let raw = std::str::from_utf8(dword).ok()?;
        let val = u32::from_str_radix(raw, 16).ok()?;
        out.extend_from_slice(&val.to_le_bytes());
    }
    Some(out)
}

/// Pure: RFC 5952-ish compressed IPv6 text (no special zero rules beyond
/// longest-run compression; deterministic output is what matters here).
fn format_v6(octets: &[u8; 16]) -> String {
    let groups: Vec<String> = octets
        .chunks(2)
        .map(|p| format!("{:x}", u16::from_be_bytes([p[0], p[1]])))
        .collect();
    // Compress the longest run of zeros (length >= 2).
    let (mut best_start, mut best_len) = (usize::MAX, 0usize);
    let (mut cur_start, mut cur_len) = (0usize, 0usize);
    for (i, g) in groups.iter().enumerate() {
        if g == "0" {
            if cur_len == 0 {
                cur_start = i;
            }
            cur_len += 1;
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_len = 0;
        }
    }
    if best_len < 2 {
        return groups.join(":");
    }
    let head = groups[..best_start].join(":");
    let tail = groups[best_start + best_len..].join(":");
    format!("{head}::{tail}")
}

/// Pure: parse one `socket:[<inode>]` readlink target.
pub fn parse_socket_inode(target: &str) -> Option<u64> {
    let inner = target.strip_prefix("socket:[")?.strip_suffix(']')?;
    inner.parse().ok()
}

// ------------------------------------------------------- network (B0, read-only)

/// One interface from `/sys/class/net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub state: String,
    pub mac: String,
}

/// One IPv4 route row from `/proc/net/route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub iface: String,
    pub dest: String,
    pub gateway: String,
    pub mask: String,
    pub metric: u32,
}

/// Decode a `/proc/net/route` address: four bytes little-endian, hex.
/// `"0100A8C0"` -> `"192.168.0.1"`; the header row yields `None`.
pub fn decode_route_addr(hex: &str) -> Option<String> {
    if hex.len() != 8 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    let b = n.to_le_bytes();
    Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
}

/// Parse one `/proc/net/route` row (IPv4 only; header row rejected).
pub fn parse_proc_net_route(line: &str) -> Option<Route> {
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 8 {
        return None;
    }
    Some(Route {
        iface: f[0].to_string(),
        dest: decode_route_addr(f[1])?,
        gateway: decode_route_addr(f[2])?,
        mask: decode_route_addr(f[7])?,
        metric: f[6].parse().ok()?,
    })
}

/// Read `/sys/class/net`; failures are reported by the caller.
fn collect_ifaces() -> std::io::Result<Vec<Iface>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/sys/class/net")? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        let base = e.path();
        let state = std::fs::read_to_string(base.join("operstate"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".into());
        let mac = std::fs::read_to_string(base.join("address"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "-".into());
        out.push(Iface { name, state, mac });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

// ------------------------------------------------------------- live collection

/// The product of one live host pass: observations to append (deduped later by
/// the store's triple rule) plus the census.
pub struct HostScan {
    pub observations: Vec<Observation>,
    pub census: HostCensus,
}

/// A host's coordinates are configuration, not an observation: the machine
/// cannot read where it is. Both sides must be present, finite, and in range;
/// one side alone is not a position, and a hostname is never looked up.
fn coordinates(lat: Option<&str>, lon: Option<&str>) -> Option<(f64, f64)> {
    let lat: f64 = lat?.trim().parse().ok()?;
    let lon: f64 = lon?.trim().parse().ok()?;
    (lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon))
    .then_some((lat, lon))
}

/// Observe the local Linux host. Read-only: /proc, /etc/machine-id, systemctl.
/// Bounded by what the kernel exposes; every denial is counted, never fatal.
pub fn collect_host() -> HostScan {
    let t0 = Instant::now();
    let mut census = HostCensus::default();
    let mut obs: Vec<Observation> = Vec::new();

    // Machine + boot identity.
    let machine = std::fs::read_to_string("/etc/machine-id")
        .ok()
        .and_then(|t| parse_machine_id(&t));
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .and_then(|t| parse_boot_id(&t));
    let machine = match machine {
        Some(m) => {
            census.machine = Some(m.clone());
            m
        }
        None => {
            census.errors.push("/etc/machine-id unreadable".into());
            "unknown".to_string()
        }
    };
    let boot = match boot {
        Some(b) => {
            census.boot = Some(b.clone());
            b
        }
        None => {
            census.errors.push("boot_id unreadable".into());
            "unknown-boot".to_string()
        }
    };
    let host = hostname();
    let kernel = kernel_release();
    let mut machine_observation = Observation::new(HOST_SOURCE, format!("machine:{machine}"))
        .with_body(format!(
            "host:{} kernel:{}",
            host.clone().unwrap_or_else(|| "-".into()),
            kernel.clone().unwrap_or_else(|| "-".into())
        ))
        .prop("kind", "machine")
        .by("host_scan");
    // Supplied only when known: an absent hostname is a real gap, and a
    // placeholder would hide it.
    if let Some(host) = host {
        machine_observation = machine_observation.prop("host", host);
    }
    if let Some(kernel) = kernel {
        machine_observation = machine_observation.prop("kernel", kernel);
    }
    // Configured, never guessed. Absent or half-set variables add no props at
    // all, so the globe lists the machine as unmapped — which is true.
    let lat_cfg = std::env::var("PHYSIS_HOST_LAT").ok();
    let lon_cfg = std::env::var("PHYSIS_HOST_LON").ok();
    if let Some((lat, lon)) = coordinates(lat_cfg.as_deref(), lon_cfg.as_deref()) {
        machine_observation = machine_observation
            .prop("lat", lat.to_string())
            .prop("lon", lon.to_string())
            .prop("geo_source", "configured");
    }
    obs.push(machine_observation);
    obs.push(
        Observation::new(HOST_SOURCE, format!("boot:{boot}"))
            .with_body(format!("boot of machine:{machine}"))
            .by("host_scan"),
    );

    // Services (systemd; absent is a normal condition).
    let services = collect_services(&machine, &mut census, &mut obs);

    // Processes + socket attribution.
    collect_processes(&machine, &boot, &services, &mut census, &mut obs);

    // Local network truth: interfaces + IPv4 routes (B0, read-only).
    collect_network(&machine, &mut census, &mut obs);

    census.elapsed_ms = t0.elapsed().as_millis() as u64;
    HostScan {
        observations: obs,
        census,
    }
}

fn hostname() -> Option<String> {
    let uts = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let h = uts.trim().to_string();
    (!h.is_empty()).then_some(h)
}

fn kernel_release() -> Option<String> {
    let r = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let k = r.trim().to_string();
    (!k.is_empty()).then_some(k)
}

/// H2 machine-scoping (see module docs): prefix local-scoped object ids with the
/// machine id so federation cannot collide. Only `service`/`process`/`socket`
/// are qualified; `machine:<id>` is already globally unique (/etc/machine-id).
pub fn service_id(machine: &str, unit: &str) -> String {
    format!("service:{machine}:{unit}")
}
pub fn process_id(machine: &str, boot: &str, pid: u32) -> String {
    format!("process:{machine}:{boot}:{pid}")
}
pub fn socket_id(machine: &str, s: &ListenSocket) -> String {
    format!("socket:{machine}:{}:{}:{}", s.proto, s.addr, s.port)
}
/// Network interface identity, machine-scoped like sockets.
pub fn iface_id(machine: &str, name: &str) -> String {
    format!("iface:{machine}:{name}")
}
/// Route identity. Metric is part of the id so two routes on one iface/dest
/// cannot collapse into one entity.
pub fn route_id(machine: &str, r: &Route) -> String {
    format!(
        "route:{machine}:{}:{}:{}:{}:{}",
        r.dest, r.mask, r.gateway, r.iface, r.metric
    )
}

/// Emit `iface:` and `route:` entities plus their relations. Read-only;
/// merges no network state and performs no scanning beyond local procfs.
fn collect_network(machine: &str, census: &mut HostCensus, obs: &mut Vec<Observation>) {
    let ifaces = match collect_ifaces() {
        Ok(ifaces) => {
            obs.push(Observation::new(HOST_SOURCE, "scan:host:ifaces").with_body("complete"));
            ifaces
        }
        Err(_) => {
            census.errors.push("/sys/class/net unreadable".into());
            Vec::new()
        }
    };
    census.ifaces = ifaces.len();
    for i in &ifaces {
        let id = iface_id(machine, &i.name);
        obs.push(
            Observation::new(HOST_SOURCE, id.clone())
                .with_body(format!("iface {} state:{} mac:{}", i.name, i.state, i.mac))
                .by("host_scan"),
        );
        obs.push(
            Observation::new(HOST_SOURCE, format!("rel|ATTACHES|machine:{machine}|{id}"))
                .by("host_scan"),
        );
    }

    let mut routes: Vec<Route> = Vec::new();
    match std::fs::read_to_string("/proc/net/route") {
        Ok(text) => {
            let mut lines = text.lines();
            let mut complete = lines.next().is_some_and(|header| {
                header
                    .split_whitespace()
                    .take(3)
                    .eq(["Iface", "Destination", "Gateway"])
            });
            for line in lines.filter(|line| !line.trim().is_empty()) {
                if let Some(r) = parse_proc_net_route(line) {
                    routes.push(r);
                } else {
                    complete = false;
                }
            }
            if complete {
                obs.push(Observation::new(HOST_SOURCE, "scan:host:routes").with_body("complete"));
            } else {
                census
                    .errors
                    .push("/proc/net/route has malformed rows".into());
            }
        }
        Err(_) => census.errors.push("/proc/net/route unreadable".into()),
    }
    routes.sort_by(|a, b| {
        (a.dest.as_str(), a.iface.as_str()).cmp(&(b.dest.as_str(), b.iface.as_str()))
    });
    census.routes = routes.len();
    for r in &routes {
        let id = route_id(machine, r);
        obs.push(
            Observation::new(HOST_SOURCE, id.clone())
                .with_body(format!(
                    "route {} via {} dev {} mask {} metric {}",
                    r.dest, r.gateway, r.iface, r.mask, r.metric
                ))
                .by("host_scan"),
        );
        obs.push(
            Observation::new(
                HOST_SOURCE,
                format!("rel|ROUTES_THROUGH|{id}|{}", iface_id(machine, &r.iface)),
            )
            .by("host_scan"),
        );
    }
}

/// systemctl list-units + per-unit show for the start timestamp (the
/// incarnation discriminator that lets a restart re-enter the world).
fn collect_services(
    machine: &str,
    census: &mut HostCensus,
    obs: &mut Vec<Observation>,
) -> BTreeMap<String, ()> {
    let mut known = BTreeMap::new();
    let out = Command::new("systemctl")
        .args([
            "list-units",
            "--type=service",
            "--all",
            "--no-legend",
            "--no-pager",
        ])
        .output();
    let Ok(out) = out else {
        census
            .errors
            .push("systemctl not runnable (no systemd?)".into());
        return known;
    };
    if !out.status.success() {
        census
            .errors
            .push(format!("systemctl list-units failed: {}", out.status));
        return known;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let Some((unit, _active)) = parse_systemctl_line(line) else {
            continue;
        };
        let (state, since) = match Command::new("systemctl")
            .args([
                "show",
                &unit,
                "-p",
                "ActiveState,ActiveEnterTimestamp",
                "--no-legend",
            ])
            .output()
        {
            Ok(o) => parse_systemctl_show(&String::from_utf8_lossy(&o.stdout)),
            Err(_) => ("unknown".into(), "-".to_string()),
        };
        obs.push(
            Observation::new(HOST_SOURCE, service_id(machine, &unit))
                // The unit name lives in the body too (not just the id) so
                // body-indexed retrieval (BM25) finds services by name.
                .with_body(format!("unit:{unit} state:{state} since:{since}"))
                .by("host_scan"),
        );
        obs.push(
            Observation::new(
                HOST_SOURCE,
                format!("rel|RUNS|machine:{machine}|{}", service_id(machine, &unit)),
            )
            .by("host_scan"),
        );
        known.insert(unit, ());
        census.services += 1;
    }
    known
}

/// One process read from /proc. `None` = vanished mid-scan (normal).
struct ProcInfo {
    pid: u32,
    comm: String,
    exe: Option<String>,
    cwd: Option<String>,
    ppid: u32,
    start_ticks: u64,
    service: Option<String>,
}

/// Read what Linux exposes about one pid. Purely a directory walk + readlink;
/// every failure is classified, never fatal.
fn read_process(dir: &Path, denied_pid: &str, census: &mut HostCensus) -> Option<ProcInfo> {
    let pid: u32 = dir.file_name()?.to_string_lossy().parse().ok()?;
    // comm is the minimum viable identity; a vanished pid (listed, then gone
    // before the read) has no comm — that is the inaccessible case.
    let comm = match std::fs::read_to_string(dir.join("comm")) {
        Ok(c) => c.trim().to_string(),
        Err(_) => {
            census.inaccessible += 1;
            return None;
        }
    };
    let exe = read_link_classified(&dir.join("exe"), census, denied_pid);
    let cwd = read_link_classified(&dir.join("cwd"), census, denied_pid);
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    // ppid is field 4, starttime field 22 (1-based) of /proc/<pid>/stat.
    // comm may contain spaces and parens; split after the last ')'.
    let rest = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or(&stat);
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After rsplit_once(')'), field 3 (state) is fields[0]; ppid is fields[1];
    // starttime is fields[19].
    let ppid = fields.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let start_ticks = fields.get(19).and_then(|v| v.parse().ok()).unwrap_or(0);
    let service = std::fs::read_to_string(dir.join("cgroup"))
        .ok()
        .and_then(|text| text.lines().find_map(parse_cgroup_service));
    Some(ProcInfo {
        pid,
        comm,
        exe,
        cwd,
        ppid,
        start_ticks,
        service,
    })
}

/// Read a /proc symlink, counting only genuine denials as inaccessible.
/// NotFound is the honest "-" (kernel threads have no exe; nothing to count).
fn read_link_classified(path: &Path, census: &mut HostCensus, denied_pid: &str) -> Option<String> {
    match std::fs::read_link(path) {
        Ok(p) => Some(p.to_string_lossy().to_string()),
        Err(e) => {
            if classify_link_failure(&e) == LinkFailure::PermissionDenied {
                census.inaccessible += 1;
                if denied_pid.is_empty() {
                    // Named once per pass by the caller via census; the pid
                    // itself is attached by read_process' caller.
                }
            }
            None
        }
    }
}

fn collect_processes(
    machine: &str,
    boot: &str,
    services: &BTreeMap<String, ()>,
    census: &mut HostCensus,
    obs: &mut Vec<Observation>,
) {
    // First pass: read every process, build pid -> ProcInfo and inode -> pid.
    let mut procs: Vec<ProcInfo> = Vec::new();
    let mut inode_pid: BTreeMap<u64, u32> = BTreeMap::new();
    let mut fd_failures: usize = 0;
    let entries = match std::fs::read_dir("/proc") {
        Ok(e) => e,
        Err(_) => {
            census.errors.push("/proc unreadable".into());
            return;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        match read_process(&entry.path(), "", census) {
            Some(p) => procs.push(p),
            None => continue, // vanished mid-scan; already counted
        }
    }
    // fd pass: map socket inodes to owning pids (permission is a normal limit).
    for p in &procs {
        let fd_dir = PathBuf::from(format!("/proc/{}/fd", p.pid));
        let Ok(fds) = std::fs::read_dir(&fd_dir) else {
            fd_failures += 1;
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                if let Some(inode) = parse_socket_inode(&target.to_string_lossy()) {
                    inode_pid.insert(inode, p.pid);
                }
            }
        }
    }
    census.inaccessible += fd_failures;

    // Listening sockets from /proc/net/tcp{,6}.
    let mut sockets: Vec<ListenSocket> = Vec::new();
    for (file, proto) in [("/proc/net/tcp", "tcp"), ("/proc/net/tcp6", "tcp6")] {
        let Ok(text) = std::fs::read_to_string(file) else {
            census.errors.push(format!("{file} unreadable"));
            continue;
        };
        for line in text.lines().skip(1) {
            if let Some(s) = parse_proc_net_listen(line, proto) {
                sockets.push(s);
            }
        }
    }

    // Emit process + socket observations and relations.
    for p in &procs {
        let id = process_id(machine, boot, p.pid);
        obs.push(
            Observation::new(HOST_SOURCE, id.clone())
                .with_body(format!(
                    "comm:{} exe:{} cwd:{} ppid:{} start:{}",
                    p.comm,
                    p.exe.as_deref().unwrap_or("-"),
                    p.cwd.as_deref().unwrap_or("-"),
                    p.ppid,
                    p.start_ticks
                ))
                .by("host_scan"),
        );
        obs.push(
            Observation::new(HOST_SOURCE, format!("rel|RUNS|machine:{machine}|{id}"))
                .by("host_scan"),
        );
        if let Some(exe) = &p.exe {
            obs.push(
                Observation::new(HOST_SOURCE, format!("rel|EXECUTES|{id}|file:{exe}"))
                    .by("host_scan"),
            );
        }
        if let Some(cwd) = &p.cwd {
            obs.push(
                Observation::new(HOST_SOURCE, format!("rel|WORKS_IN|{id}|dir:{cwd}"))
                    .by("host_scan"),
            );
        }
        if let Some(unit) = &p.service {
            if services.contains_key(unit) {
                obs.push(
                    Observation::new(
                        HOST_SOURCE,
                        format!("rel|OWNS|{}|{}", service_id(machine, unit), id),
                    )
                    .by("host_scan"),
                );
            }
        }
        census.processes += 1;
    }
    for s in &sockets {
        let id = socket_id(machine, s);
        obs.push(
            Observation::new(HOST_SOURCE, id.clone())
                // Address in the body too, for the same body-index reason.
                .with_body(format!(
                    "socket {} {}:{} state:listen inode:{}",
                    s.proto, s.addr, s.port, s.inode
                ))
                .by("host_scan"),
        );
        if let Some(pid) = inode_pid.get(&s.inode) {
            obs.push(
                Observation::new(
                    HOST_SOURCE,
                    format!("rel|LISTENS|{}|{}", process_id(machine, boot, *pid), id),
                )
                .by("host_scan"),
            );
        }
        census.sockets += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- fixtures for the nine required cases (all pure, machine-free) ----

    #[test]
    fn coordinates_require_both_sides_in_range() {
        assert_eq!(
            coordinates(Some("45.5"), Some("11.25")),
            Some((45.5, 11.25))
        );
        // The southern/western hemisphere is not an error.
        assert_eq!(
            coordinates(Some("-33.86"), Some("-70.66")),
            Some((-33.86, -70.66))
        );
        // Whitespace from a shell/config file is tolerated.
        assert_eq!(coordinates(Some(" 45 "), Some(" 11 ")), Some((45.0, 11.0)));
        // One side alone is not a position, and neither is junk.
        assert_eq!(coordinates(Some("45"), None), None);
        assert_eq!(coordinates(None, Some("11")), None);
        assert_eq!(coordinates(Some("45N"), Some("11")), None);
        // Out of range and non-finite values are refused, not clamped.
        assert_eq!(coordinates(Some("91"), Some("11")), None);
        assert_eq!(coordinates(Some("45"), Some("181")), None);
        assert_eq!(coordinates(Some("NaN"), Some("11")), None);
        assert_eq!(coordinates(Some("45"), Some("inf")), None);
    }

    #[test]
    fn machine_observation_carries_only_configured_coordinates() {
        let base = Observation::new("host", "machine:abc").with_body("host:pansa kernel:6.8");
        let placed = if let Some((lat, lon)) = coordinates(Some("45.5"), Some("11.25")) {
            base.clone()
                .prop("lat", lat.to_string())
                .prop("lon", lon.to_string())
                .prop("geo_source", "configured")
        } else {
            base.clone()
        };
        assert_eq!(placed.get("lat"), Some("45.5"));
        assert_eq!(placed.get("lon"), Some("11.25"));
        assert_eq!(placed.get("geo_source"), Some("configured"));
        assert_eq!(placed.body, base.body, "the dedupe body stays unchanged");
        assert_eq!(base.get("lat"), None);
        assert_eq!(base.get("lon"), None);
    }

    #[test]
    fn machine_and_boot_identity_parse_strictly() {
        assert_eq!(
            parse_machine_id("1f0e3dad99d0dee84f7d7a3b0a2d3f42\n"),
            Some("1f0e3dad99d0dee84f7d7a3b0a2d3f42".into())
        );
        // Non-hex or empty is None — never a fabricated identity.
        assert_eq!(parse_machine_id("not-an-id"), None);
        assert_eq!(parse_machine_id(""), None);
        assert_eq!(
            parse_boot_id("8C7B9330-1A2B-3C4D-5E6F-708192A3B4C5\n"),
            Some("8c7b93301a2b3c4d5e6f708192a3b4c5".into())
        );
    }

    #[test]
    fn cgroup_service_is_only_named_with_real_unit_evidence() {
        // cgroup v2
        assert_eq!(
            parse_cgroup_service("0::/system.slice/sshd.service"),
            Some("sshd.service".into())
        );
        // cgroup v1
        assert_eq!(
            parse_cgroup_service("11:pids:/system.slice/cron.service"),
            Some("cron.service".into())
        );
        // user session, init, plain scope: none of these are services
        assert_eq!(
            parse_cgroup_service("0::/user.slice/user-1000.slice/session-2.scope"),
            None
        );
        assert_eq!(parse_cgroup_service("0::/init.scope"), None);
        assert_eq!(parse_cgroup_service("0::/system.slice/dbus.socket"), None);
    }

    #[test]
    fn systemctl_lines_parse_to_unit_and_state() {
        let line = "sshd.service  loaded active running OpenBSD Secure Shell server";
        assert_eq!(
            parse_systemctl_line(line),
            Some(("sshd.service".into(), "active".into()))
        );
        // masked units are still services, with their own state
        assert_eq!(
            parse_systemctl_line("bad.service masked inactive dead n/a"),
            Some(("bad.service".into(), "inactive".into()))
        );
        assert_eq!(parse_systemctl_line("not-a-unit loaded active"), None);
        assert_eq!(parse_systemctl_line(""), None);
    }

    #[test]
    fn systemctl_show_parses_state_and_since_with_degradation() {
        let text = "ActiveState=active\nActiveEnterTimestamp=Tue 2026-09-29 08:00:01 CEST\n";
        let (state, since) = parse_systemctl_show(text);
        assert_eq!(state, "active");
        assert_eq!(since, "Tue 2026-09-29 08:00:01 CEST");
        // Absent/inactive units print empty values; they degrade to "-", which
        // keeps the observation body stable instead of thrashing the log.
        let (state, since) = parse_systemctl_show("ActiveState=\nActiveEnterTimestamp=\n");
        assert_eq!((state.as_str(), since.as_str()), ("-", "-"));
    }

    #[test]
    fn proc_net_listen_parses_ipv4_and_ipv6_and_skips_connections() {
        // 127.0.0.1:8080 listening, inode 12345
        let v4 = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000000000000000 100 0 0 10 0";
        let s = parse_proc_net_listen(v4, "tcp").expect("v4 listen row");
        assert_eq!(s.addr, "127.0.0.1");
        assert_eq!(s.port, 8080);
        assert_eq!(s.inode, 12345);
        assert_eq!(s.proto, "tcp");
        // [::]:22 listening (all-zeros v6), inode 99
        let v6 = "   1: 00000000000000000000000000000000:0016 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 99 2 0000000000000000 100 0 0 10 0";
        let s6 = parse_proc_net_listen(v6, "tcp6").expect("v6 listen row");
        assert_eq!(s6.addr, "::");
        assert_eq!(s6.port, 22);
        // An ESTABLISHED connection (state 01) is not a listening socket.
        let est = "   2: 0100007F:1F90 0100007F:539E 01 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 20 4 30 10 -1";
        assert_eq!(parse_proc_net_listen(est, "tcp"), None);
        // Header line and garbage degrade to None.
        assert_eq!(
            parse_proc_net_listen("   sl local_address rem_address   st", "tcp"),
            None
        );
        assert_eq!(parse_proc_net_listen("", "tcp"), None);
    }

    #[test]
    fn proc_net_address_decoding_is_the_kernel_format() {
        // One little-endian dword: 0100007F -> 7F.00.00.01 -> 127.0.0.1
        assert_eq!(
            decode_proc_net_addr("0100007F", false).as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(
            decode_proc_net_addr("00000000", false).as_deref(),
            Some("0.0.0.0")
        );
        // v6 all-zero is "::"
        assert_eq!(
            decode_proc_net_addr("00000000000000000000000000000000", true).as_deref(),
            Some("::")
        );
        // ::1 = 16 zero bytes with the last byte 1 -> little-endian last dword
        // 01000000 -> reversed octets end with 00 00 00 01... kernel writes
        // dwords LE, dword order reversed; ::1 is dword[3] = 01000000.
        assert_eq!(
            decode_proc_net_addr("00000000000000000000000001000000", true).as_deref(),
            Some("::1")
        );
        assert_eq!(decode_proc_net_addr("ZZZZ", false), None);
        assert_eq!(decode_proc_net_addr("0100", false), None);
    }

    #[test]
    fn link_failures_distinguish_denied_from_absent() {
        // Pure classification: a missing path is NotFound (honest "-", not an
        // inaccessible count); EACCES-style errors are PermissionDenied.
        assert_eq!(
            classify_link_failure(&std::io::Error::from(std::io::ErrorKind::NotFound)),
            LinkFailure::NotFound
        );
        assert_eq!(
            classify_link_failure(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            LinkFailure::PermissionDenied
        );
        // A genuinely missing file classifies as NotFound, not denied.
        let err = std::fs::read_link("/nonexistent/path/definitely").unwrap_err();
        assert_eq!(classify_link_failure(&err), LinkFailure::NotFound);
    }

    #[test]
    fn socket_inode_targets_parse() {
        assert_eq!(parse_socket_inode("socket:[12345]"), Some(12345));
        assert_eq!(parse_socket_inode("socket:[0]"), Some(0));
        assert_eq!(parse_socket_inode("socket:[nope]"), None);
        assert_eq!(parse_socket_inode("socket:["), None);
        assert_eq!(parse_socket_inode("pipe:[777]"), None);
    }

    #[test]
    fn vanished_pid_is_none_and_counted_not_fatal() {
        // A /proc/<pid> that disappears between listing and reading has no
        // comm; read_process reports None (skipped) and counts one
        // inaccessible entry. Simulated with a nonexistent directory.
        let mut census = HostCensus::default();
        let ghost = Path::new("/proc/99999999");
        assert!(read_process(ghost, "", &mut census).is_none());
        assert_eq!(census.inaccessible, 1);
        assert_eq!(census.processes, 0);
    }

    /// Live dogfood: observes the actual host, prints a census, asserts
    /// nothing machine-specific. Ignored by the default gate; H0 proof runs
    /// it explicitly and records the numbers.
    #[test]
    #[ignore]
    fn dogfood_observe_the_actual_host() {
        let scan = collect_host();
        println!(
            "host census: machine={:?} boot={:?} services={} processes={} sockets={} ifaces={} routes={} inaccessible={} errors={:?} elapsed_ms={}",
            scan.census.machine,
            scan.census.boot,
            scan.census.services,
            scan.census.processes,
            scan.census.sockets,
            scan.census.ifaces,
            scan.census.routes,
            scan.census.inaccessible,
            scan.census.errors,
            scan.census.elapsed_ms,
        );
        // Structural invariants only: identity must exist to be useful, and
        // the scan must not fabricate observations for a missing machine-id.
        if scan.census.machine.is_some() {
            assert!(
                scan.observations
                    .iter()
                    .any(|o| o.subject.starts_with("machine:")),
                "a machine identity must be observed when the id reads"
            );
        }
        // B0: whatever the census counted must have been emitted, and no more.
        assert_eq!(
            scan.observations
                .iter()
                .filter(|o| o.subject.starts_with("iface:"))
                .count(),
            scan.census.ifaces,
            "iface observations must match the census"
        );
        assert_eq!(
            scan.observations
                .iter()
                .filter(|o| o.subject.starts_with("route:"))
                .count(),
            scan.census.routes,
            "route observations must match the census"
        );
        assert!(
            scan.observations.iter().all(|o| o.source.0 == HOST_SOURCE),
            "every host observation carries the host source"
        );
    }

    #[test]
    fn host_ids_are_machine_scoped() {
        // H2: same local name on different machines must not collide; the
        // machine id is globally unique and is what qualifies the local-scoped
        // kinds (service/process/socket).
        let m = "1f0e3dad99d0dee84f7d7a3b0a2d3f42";
        assert_eq!(service_id(m, "networkd"), format!("service:{m}:networkd"));
        assert_eq!(process_id(m, "b00", 42), format!("process:{m}:b00:42"));
        assert_ne!(
            service_id("A", "x"),
            service_id("B", "x"),
            "same local id, different machine"
        );
    }

    #[test]
    fn route_addr_is_little_endian_hex() {
        assert_eq!(
            decode_route_addr("0100A8C0").as_deref(),
            Some("192.168.0.1")
        );
        assert_eq!(decode_route_addr("00000000").as_deref(), Some("0.0.0.0"));
        assert_eq!(
            decode_route_addr("0000FFFF").as_deref(),
            Some("255.255.0.0")
        );
        // header row / garbage must not decode to an address
        assert_eq!(decode_route_addr("Destination"), None);
        assert_eq!(decode_route_addr("xyz"), None);
    }

    #[test]
    fn route_row_parses_and_header_is_rejected() {
        let r =
            parse_proc_net_route("eth0\t0000A8C0\t0100A8C0\t0003\t0\t0\t100\t0000FFFF\t0\t0\t0")
                .expect("sample route row");
        assert_eq!(r.iface, "eth0");
        assert_eq!(r.dest, "192.168.0.0");
        assert_eq!(r.gateway, "192.168.0.1");
        assert_eq!(r.mask, "255.255.0.0");
        assert_eq!(r.metric, 100);
        assert!(parse_proc_net_route(
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask"
        )
        .is_none());
    }

    #[test]
    fn network_ids_keep_distinct_routes_apart() {
        let m = "m";
        assert_eq!(iface_id(m, "eth0"), format!("iface:{m}:eth0"));
        let a = Route {
            iface: "eth0".into(),
            dest: "0.0.0.0".into(),
            gateway: "192.168.0.1".into(),
            mask: "0.0.0.0".into(),
            metric: 100,
        };
        let mut b = a.clone();
        b.metric = 200;
        assert_ne!(route_id(m, &a), route_id(m, &b));
    }
}
