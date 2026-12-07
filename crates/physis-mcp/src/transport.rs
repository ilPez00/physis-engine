//! NDJSON stdio transport (generic over reader/writer so tests drive the real
//! loop without a pipe). One JSON-RPC message per line; notifications silent;
//! parse errors answered with -32700 (id null).

use std::io::Write;
use std::io::{BufRead, Read};

use physis_config::env::Env;
use serde_json::{json, Value};

use crate::protocol::Server;

pub fn serve_streams(
    reader: impl BufRead,
    mut writer: impl Write,
    server: &mut Server,
) -> anyhow::Result<()> {
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => server.handle(&msg),
            Err(e) => Some(json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": format!("parse error: {e}")}
            })),
        };
        if let Some(resp) = response {
            writeln!(writer, "{}", serde_json::to_string(&resp)?)?;
            writer.flush()?;
        }
        // Drain tool-queued notifications in FIFO order so a client learns about
        // resource-set changes in the order they happened. (`outbox.pop()` was
        // LIFO, reversing anything queued more than once per request.)
        for notif in crate::protocol::drain_outbox(server) {
            writeln!(writer, "{}", serde_json::to_string(&notif)?)?;
        }
        writer.flush()?;
    }
    Ok(())
}

/// Real stdio server (the default transport).
pub fn serve(root: &std::path::Path) -> anyhow::Result<()> {
    serve_with_env(root, &physis_config::env::system())
}

/// As [`serve`], with the store redirect decided by the caller's `Env`.
pub fn serve_with_env(
    root: &std::path::Path,
    env: &dyn physis_config::env::Env,
) -> anyhow::Result<()> {
    serve_with_options(root, env, &crate::tools::ToolOptions::default())
}

/// As [`serve_with_env`], with per-process tool options
/// (`physis serve --relate-store <path>`).
pub fn serve_with_options(
    root: &std::path::Path,
    env: &dyn physis_config::env::Env,
    options: &crate::tools::ToolOptions,
) -> anyhow::Result<()> {
    use std::io::{stdin, stdout};
    let mut server = Server::load_with_env(root, env)?.with_options(options.clone());
    serve_streams(stdin().lock(), stdout().lock(), &mut server)
}

/// Domain slugs share names with `apps/physis-ui/<slug>/index.html`, embedded
/// at build time. One list, both readers: the `/` index page and [`ui_page`].
const UI_DOMAINS: &[(&str, &str)] = &[
    (
        "workbench",
        include_str!("../../../apps/physis-ui/workbench/index.html"),
    ),
    (
        "world",
        include_str!("../../../apps/physis-ui/world/index.html"),
    ),
    (
        "globe",
        include_str!("../../../apps/physis-ui/globe/index.html"),
    ),
    (
        "evidence",
        include_str!("../../../apps/physis-ui/evidence/index.html"),
    ),
    (
        "industrial",
        include_str!("../../../apps/physis-ui/industrial/index.html"),
    ),
    (
        "osint",
        include_str!("../../../apps/physis-ui/osint/index.html"),
    ),
    (
        "compliance",
        include_str!("../../../apps/physis-ui/compliance/index.html"),
    ),
    (
        "cyber",
        include_str!("../../../apps/physis-ui/cyber/index.html"),
    ),
    (
        "health",
        include_str!("../../../apps/physis-ui/health/index.html"),
    ),
    (
        "distribution",
        include_str!("../../../apps/physis-ui/distribution/index.html"),
    ),
    (
        "ops",
        include_str!("../../../apps/physis-ui/ops/index.html"),
    ),
    (
        "people",
        include_str!("../../../apps/physis-ui/people/index.html"),
    ),
    (
        "catalogue",
        include_str!("../../../apps/physis-ui/catalogue/index.html"),
    ),
    (
        "plan",
        include_str!("../../../apps/physis-ui/plan/index.html"),
    ),
    (
        "docs",
        include_str!("../../../apps/physis-ui/docs/index.html"),
    ),
    (
        "settings",
        include_str!("../../../apps/physis-ui/settings/index.html"),
    ),
    (
        "graph",
        include_str!("../../../apps/physis-ui/graph/index.html"),
    ),
    (
        "code",
        include_str!("../../../apps/physis-ui/code/index.html"),
    ),
    (
        "control",
        include_str!("../../../apps/physis-ui/control/index.html"),
    ),
];

/// Constant-time-ish byte equality: length leak is accepted, per-byte timing
/// is not. A local single-token gate, not an authentication system.
fn token_matches(given: &str, expected: &str) -> bool {
    let (a, b) = (given.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Shared UI assets (navigation strip, tooltips) served at /ui/shared/<name>.
const UI_SHARED: &[(&str, &str)] = &[(
    "nav.js",
    include_str!("../../../apps/physis-ui/shared/nav.js"),
)];

/// The path a request target names, without its query string.
///
/// `/ui/<domain>` and `/ui/shared/<name>` are matched on the path alone, so a
/// deep link (`/ui/world?asof=500&full=1`) and a cache-busted asset
/// (`?v=2`) must reach the same handler instead of 404ing on the query.
fn request_path(target: &str) -> &str {
    target.split('?').next().unwrap_or("")
}

#[cfg(test)]
mod request_path_tests {
    use super::request_path;

    #[test]
    fn strips_the_query_string() {
        assert_eq!(request_path("/ui/world?asof=500&full=1"), "/ui/world");
        assert_eq!(request_path("/ui/shared/nav.js?v=2"), "/ui/shared/nav.js");
        assert_eq!(request_path("/ui/world"), "/ui/world");
        assert_eq!(request_path("/"), "/");
        assert_eq!(request_path(""), "");
    }

    /// The control page is a client of tools that must exist: a page naming a
    /// tool the catalogue does not define would render an error box forever.
    #[test]
    fn the_control_page_calls_tools_that_exist() {
        let page = super::UI_DOMAINS
            .iter()
            .find(|(domain, _)| *domain == "control")
            .expect("control is a served domain")
            .1;
        let catalogue = crate::tools::tools();
        let names: Vec<&str> = catalogue.iter().map(|d| d.name).collect();
        for tool in [
            "physis.control.brief",
            "physis.control.lab",
            "physis.control.fleet",
            "physis.control.explain",
        ] {
            assert!(page.contains(tool), "the page calls {tool}");
            assert!(names.contains(&tool), "{tool} is in the catalogue");
        }
        assert!(
            page.contains("/ui/shared/nav.js"),
            "the page loads the nav strip"
        );
        // Deep links and per-view state must survive a reload or a pasted link.
        for key in ["state.select", "state.filter", "state.sortKey", "pushUrl"] {
            assert!(page.contains(key), "the page carries {key} in the URL");
        }
    }
}

/// Shared asset lookup; `None` for anything not in the table.
fn shared_asset(path: &str) -> Option<&'static str> {
    let name = path.strip_prefix("/ui/shared/")?;
    UI_SHARED
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, body)| *body)
}

/// `GET /ui/<domain>` → the page's bytes, as a thin client over the engine.
///
/// The UI is **not** baked into the release loop: when a UI tree on disk
/// carries `<domain>/index.html`, that file is served read-per-request, so a
/// page edit is live on browser refresh with no rebuild. The embedded copy
/// (`UI_DOMAINS`) is the fallback when no disk tree exists.
/// `PHYSIS_UI_DIR` names the disk tree explicitly (a workspace that is not
/// the served world's root); otherwise `<root>/apps/physis-ui` is used.
fn ui_page_bytes(path: &str, root: &std::path::Path) -> Option<Vec<u8>> {
    let domain = path.strip_prefix("/ui/")?.trim_end_matches('/');
    let embedded = UI_DOMAINS.iter().find(|(d, _)| *d == domain)?;
    let configured = physis_config::env::system().get_or("PHYSIS_UI_DIR", "");
    let disk = if configured.is_empty() {
        root.join("apps/physis-ui")
    } else {
        std::path::PathBuf::from(configured)
    };
    if let Ok(b) = std::fs::read(disk.join(domain).join("index.html")) {
        return Some(b);
    }
    Some(embedded.1.as_bytes().to_vec())
}

// Minimal HTTP transport (P1). `POST /mcp` accepts one JSON-RPC request and
// returns the response plus any queued notifications as a single NDJSON body.
// No HTTP framework dependency — raw TcpListener. Bind address is
// `PHYSIS_HOST:PHYSIS_PORT` (default `127.0.0.1:0` = ephemeral; never `0.0.0.0`
// — see fleet rules). The per-domain UI pages are embedded via `UI_DOMAINS`,
// so `GET /ui/<d>` serves them same-origin: one process is both API and UI host.
thread_local! {
    /// Identity for the request currently being handled on this connection
    /// thread (set by the HTTP auth layer; read by audit paths).
    static ACTOR: std::cell::RefCell<Option<(String, u8)>> = const { std::cell::RefCell::new(None) };
    static PARTIAL_WORLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The authenticated actor (name, clearance rank) for the current request.
pub(crate) fn current_actor() -> Option<(String, u8)> {
    ACTOR.with(|c| c.borrow().clone())
}

pub(crate) fn partial_world() -> bool {
    PARTIAL_WORLD.get()
}

#[cfg(test)]
pub(crate) fn with_test_actor<R>(rank: u8, call: impl FnOnce() -> R) -> R {
    struct Restore(Option<(String, u8)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTOR.with(|actor| *actor.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(ACTOR.with(|actor| actor.replace(Some(("test-actor".into(), rank)))));
    call()
}

/// Rank a clearance level; unknown → internal.
pub(crate) fn clearance_rank(level: &str) -> u8 {
    match level.to_ascii_lowercase().as_str() {
        "public" => 0,
        "internal" => 1,
        "restricted" => 2,
        "secret" => 3,
        _ => 1,
    }
}

pub(crate) fn level_for_rank(rank: u8) -> &'static str {
    match rank {
        0 => "public",
        2 => "restricted",
        3 => "secret",
        _ => "internal",
    }
}

/// Actor tokens from `<root>/.physis-next/actors.json`:
/// `{ "<token>": { "actor": "alice", "clearance": "internal" } }`.
/// When the file exists, every MCP POST needs a matching bearer token and the
/// caller's clearance argument is capped to the actor's level.
/// Whether this bind address may serve without configured actor tokens.
///
/// Loopback is the documented local-only default, so it stays open to the same
/// user. Any other address is a network a stranger can reach, and the caller's
/// clearance cannot be capped for an identity nobody configured — so the
/// server refuses to start instead of serving those callers. Pinned to
/// `serve_http_with_options`; no fallback path binds around it.
fn require_boundary_for_bind(
    bind: std::net::SocketAddr,
    authenticated: bool,
) -> anyhow::Result<()> {
    if bind.ip().is_loopback() || authenticated {
        return Ok(());
    }
    anyhow::bail!(
        "refusing an unauthenticated non-loopback bind ({bind}): remote callers would reach \
         the MCP surface with no boundary. Configure the workspace's actors.json \
         (token -> actor, clearance), or bind 127.0.0.1 and terminate TLS/auth in front of it"
    )
}

fn load_actors(root: &std::path::Path) -> Option<std::collections::HashMap<String, (String, u8)>> {
    let path = root.join(".physis-next").join("actors.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let map: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let mut out = std::collections::HashMap::new();
    for (token, v) in map.as_object()? {
        let actor = v
            .get("actor")
            .and_then(|a| a.as_str())
            .unwrap_or("actor")
            .to_string();
        let level = v
            .get("clearance")
            .and_then(|a| a.as_str())
            .unwrap_or("internal");
        out.insert(token.clone(), (actor, clearance_rank(level)));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn store_stamp(root: &std::path::Path, env: &dyn Env) -> (u64, u64) {
    let path = physis_store::StorePaths::for_tree_with(root, env).observations();
    match std::fs::metadata(&path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            (m.len(), mtime)
        }
        Err(_) => (0, 0),
    }
}

/// The `seq` of the last complete record in the log, read from a bounded tail.
///
/// `None` is the honest answer for a torn/oversized final line or any I/O
/// error: a caller must reload rather than guess that the snapshot is current.
fn last_log_seq(path: &std::path::Path) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    const TAIL: u64 = 64 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf).ok()?;
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let value: Value = serde_json::from_str(line).ok()?;
    value.get("seq")?.as_u64()
}

/// Decide what to keep in the HTTP cache after one handled request.
///
/// A write changes the stamp, and the old code cached the *pre-write* stamp,
/// so the next read always re-read the log and rebuilt the runtime. The
/// snapshot is reusable only when this request itself appended rows (the
/// snapshot grew) and the log's last row is exactly the row the snapshot ends
/// with. A foreign append in between leaves the log ahead of the snapshot, and
/// a handler that wrote without mirroring leaves the snapshot unchanged; both
/// fall back to a reload.
fn cache_after_request(
    root: &std::path::Path,
    env: &dyn Env,
    stamp_before: (u64, u64),
    snap_before: usize,
    server: Server,
) -> Option<((u64, u64), Server)> {
    let stamp_after = store_stamp(root, env);
    if stamp_after == stamp_before {
        return Some((stamp_before, server));
    }
    let grew = server.rt.snap.observations.len() > snap_before;
    let snap_last = server.rt.snap.observations.last().map(|o| o.seq);
    let log_last = last_log_seq(&physis_store::StorePaths::for_tree_with(root, env).observations());
    if grew && snap_last.is_some() && snap_last == log_last {
        return Some((stamp_after, server));
    }
    None
}

pub(crate) fn recorded_class_rank(class: &str) -> u8 {
    physis_kernel::observation::recorded_class_rank(class)
}

/// shortcut: whole-world HTTP admission outside the classified feed, until
/// source files and derived reads preserve permissions.
pub(crate) fn required_http_clearance(runtime: &physis_runtime::Runtime) -> u8 {
    runtime
        .snap
        .observations
        .iter()
        .filter_map(|o| o.props.get("class"))
        .map(|class| recorded_class_rank(class))
        .max()
        .unwrap_or(0)
}

/// One read decision for every surface: is this object above the requesting
/// actor's clearance? Consults the folded class table, so a copy of a
/// classified record answers the same as the record. An actor that names no
/// clearance is `internal` (rank 1), matching `clearance_allows`; a stdio caller
/// with no actor is unfiltered and answers `false`.
pub(crate) fn above_actor_clearance(rt: &physis_runtime::Runtime, id: &str) -> bool {
    let Some((_, rank)) = current_actor() else {
        return false;
    };
    rt.snap.class_of(id).is_some_and(|class| class > rank)
}

/// Tools a below-world actor may call at all. Each one decides per object from
/// the folded class table, so opening it here does not open its content: an
/// under-cleared actor sees the public and internal part of the world and is
/// told nothing about the rest. Everything else stays 403. `physis.context.set`
/// belongs with `physis.context`: it decides per object (and refuses a
/// withheld member outright), so a below-world actor must not lose the set
/// form of a read the single form already allows.
pub(crate) fn partial_read_tool(tool: &str) -> bool {
    matches!(
        tool,
        "physis.changes"
            | "physis.search"
            | "physis.find"
            | "physis.subject"
            | "physis.object.get"
            | "physis.object.list"
            | "physis.object.relations"
            | "physis.values"
            | "physis.impact"
            | "physis.context"
            | "physis.context.set"
            | "physis.pack"
            | "physis.dependencies"
            | "physis.context_stats"
            // Opened so a surface can explain the refusal instead of showing
            // "HTTP 403": the answer is the caller's own clearance plus the
            // list of tools, and the handler reports no world-derived fact
            // when the world is above the caller (see `actions.here`). Measured
            // 2026-12-07: with this tool 403'd, the workbench panel answered
            // "read error: Engine HTTP 403" and its `permitted` column was
            // unreachable outside the unit test.
            | "physis.actions.here"
    )
}

/// Tools whose `inputSchema` declares `clearance`, so the HTTP layer may cap
/// it. A tool that decides per object from the folded class table takes the
/// actor's rank from the request instead, and must not gain an argument its
/// schema does not declare: `physis.context` answered "unexpected argument:
/// clearance" the moment a below-world actor was allowed to call it.
fn accepts_clearance(tool: &str) -> bool {
    matches!(tool, "physis.changes" | "physis.context_stats")
}

fn load_http_server(
    root: &std::path::Path,
    env: &dyn Env,
    options: &crate::tools::ToolOptions,
) -> anyhow::Result<((u64, u64), Server)> {
    let stamp = store_stamp(root, env);
    let paths = physis_store::StorePaths::for_tree_with(root, env);
    let rows = physis_store::log::load_observations_strict(&paths.observations())?;
    let server = Server {
        rt: physis_runtime::Runtime::load_from_with_env(root, Some(rows), env)?,
        root: root.to_path_buf(),
        outbox: Vec::new(),
        ledger: crate::ledger::UsageLedger::new(),
        options: options.clone(),
    };
    anyhow::ensure!(
        stamp == store_stamp(root, env),
        "authorization state changed while loading"
    );
    Ok((stamp, server))
}

/// Largest request body the listener will allocate, and how long it will wait
/// for one request's bytes. Both are socket-level bounds: the identity gate
/// runs after the body is read, so an unbounded read is a network exposure
/// independent of authentication.
const MAX_REQUEST_BODY: usize = 1 << 20;
const MAX_REQUEST_HEAD: u64 = 32 << 10;
const REQUEST_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const TOO_LARGE: &str =
    "HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

fn read_request_head(
    reader: &mut impl BufRead,
) -> Option<(String, std::collections::HashMap<String, String>)> {
    let mut head = reader.take(MAX_REQUEST_HEAD);
    let mut request_line = String::new();
    head.read_line(&mut request_line).ok()?;
    if !request_line.ends_with('\n') || request_line.trim().is_empty() {
        return None;
    }
    let mut headers = std::collections::HashMap::new();
    let mut line = String::new();
    loop {
        line.clear();
        head.read_line(&mut line).ok()?;
        if matches!(line.as_str(), "\r\n" | "\n") {
            return Some((request_line, headers));
        }
        // EOF, timeout, or an exhausted head budget is not a complete request.
        if !line.ends_with('\n') {
            return None;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
}

pub fn serve_http(root: &std::path::Path, addr: &str) -> anyhow::Result<()> {
    serve_http_with_env(root, addr, &physis_config::env::system())
}

/// As [`serve_http`], with the store redirect decided by the caller's `Env`.
pub fn serve_http_with_env(
    root: &std::path::Path,
    addr: &str,
    env: &dyn physis_config::env::Env,
) -> anyhow::Result<()> {
    serve_http_with_options(root, addr, env, &crate::tools::ToolOptions::default())
}

/// As [`serve_http_with_env`], with per-process tool options
/// (`physis serve --relate-store <path>`).
pub fn serve_http_with_options(
    root: &std::path::Path,
    addr: &str,
    env: &dyn physis_config::env::Env,
    options: &crate::tools::ToolOptions,
) -> anyhow::Result<()> {
    let bind: std::net::SocketAddr = addr
        .parse()
        .map_err(|e| anyhow::anyhow!("bad bind address {addr}: {e}"))?;
    if bind.ip().is_unspecified() {
        anyhow::bail!(
            "the HTTP server may not bind every interface; pass 127.0.0.1:<port> (loopback), \
             or a specific interface address you have verified"
        );
    }
    // Fail closed: an unreadable world must not silently disable the gate.
    let paths = physis_store::StorePaths::for_tree_with(root, env);
    // Initialize only a genuinely new store; a missing log in an existing store
    // is lost authorization state, not an empty world.
    if !paths.root.exists() {
        paths.ensure()?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(paths.observations())?;
    }
    let initial = load_http_server(root, env, options)?;
    let actors = load_actors(root);
    // Measured 2026-11-21: this listener accepted a specific non-loopback
    // address with no token configured, so every POST was open to the network
    // the host sits on. A non-loopback bind is a remote trust boundary now:
    // without configured actor tokens it refuses to start rather than serving.
    require_boundary_for_bind(bind, actors.is_some())?;
    if required_http_clearance(&initial.1.rt) > 0 && actors.is_none() {
        anyhow::bail!(
            "this world holds classified observations and no actor tokens are \
             configured; over HTTP a caller can simply ask for `restricted` clearance, so \
             serving it would expose those rows with no boundary. Configure \
             {} (token -> actor, clearance), or serve over stdio only",
            ".physis-next/actors.json"
        );
    }
    let listener = std::net::TcpListener::bind(bind)?;
    eprintln!("physis-mcp HTTP listening on {}", listener.local_addr()?);
    if let Some(a) = &actors {
        eprintln!(
            "physis-mcp: {} actor token(s) configured (clearance capped per actor)",
            a.len()
        );
    }
    let mut cache: Option<((u64, u64), Server)> = Some(initial);
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        // Request I/O errors belong to the connection, not the accept loop.
        if stream.set_read_timeout(Some(REQUEST_READ_TIMEOUT)).is_err() {
            continue;
        }
        let Ok(read_stream) = stream.try_clone() else {
            continue;
        };
        let mut reader = std::io::BufReader::new(read_stream);
        let Some((req_line, headers)) = read_request_head(&mut reader) else {
            continue;
        };
        let method = req_line.split_whitespace().next().unwrap_or("").to_string();
        // POST carries JSON-RPC; the landing page is GET / only. Any other
        // method is not a JSON-RPC call and must not be answered with HTML —
        // and `/ui/...` must reach the UI handlers below, not the landing page.
        let early_path = req_line.split_whitespace().nth(1).unwrap_or("");
        if is_landing_route(&method, early_path) {
            let page = computer_page(root);
            let _ = stream.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()).as_bytes());
            continue;
        }
        if method != "POST" && !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS") {
            let _ = stream.write_all(
                b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        }
        // Read exactly Content-Length bytes for the body.
        let cl: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if cl > MAX_REQUEST_BODY {
            let _ = stream.write_all(TOO_LARGE.as_bytes());
            continue;
        }
        let mut body = vec![0u8; cl];
        if reader.read_exact(&mut body).is_err() {
            continue;
        }
        // Browser UIs (file:// or any origin) must reach the loopback engine,
        // so every response carries a permissive CORS header. The listener is
        // loopback-only (never 0.0.0.0 — fleet rules), so `*` is not a network
        // exposure.
        const CORS: &str = "Access-Control-Allow-Origin: *\r\n\
             Access-Control-Allow-Methods: POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type\r\n";
        let method = req_line.split_whitespace().next().unwrap_or("");
        if method == "OPTIONS" {
            let _ = stream.write_all(
                format!(
                "HTTP/1.1 204 No Content\r\n{CORS}Content-Length: 0\r\nConnection: close\r\n\r\n"
            )
                .as_bytes(),
            );
            continue;
        }
        // Identity gate: `<world>/.physis-next/actors.json` maps bearer tokens
        // to (actor, clearance); when present every MCP POST must match, and
        // the caller's clearance is capped to that actor's level. Falls back to
        // the single PHYSIS_TOKEN gate, then to the open loopback default.
        let mut actor_ctx: Option<(String, u8)> = None;
        if method != "GET" && method != "HEAD" {
            let given = headers.get("authorization").map(|v| v.trim()).unwrap_or("");
            let given = given
                .strip_prefix("Bearer ")
                .or_else(|| given.strip_prefix("bearer "))
                .unwrap_or(given);
            let auth_fail = if let Some(map) = &actors {
                match map.get(given) {
                    Some((name, rank)) => {
                        actor_ctx = Some((name.clone(), *rank));
                        None
                    }
                    None => Some("physis: unknown bearer token (see .physis-next/actors.json)"),
                }
            } else {
                let expected = physis_config::env::system().get_or("PHYSIS_TOKEN", "");
                if !expected.is_empty() && !token_matches(given, &expected) {
                    Some("physis: bearer token required or wrong")
                } else {
                    None
                }
            };
            if let Some(body) = auth_fail {
                let _ = stream.write_all(
                    format!(
                    "HTTP/1.1 401 Unauthorized\r\n{CORS}Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                )
                    .as_bytes(),
                );
                continue;
            }
        }
        let http_path = request_path(req_line.split_whitespace().nth(1).unwrap_or("")).to_string();
        // The per-domain UI pages ship inside the binary, so the engine serves
        // them same-origin: one `physis serve --http` process is both API and
        // UI host.
        if method == "GET" || method == "HEAD" {
            if let Some(asset) = shared_asset(&http_path) {
                let _ = stream.write_all(
                    format!(
                    "HTTP/1.1 200 OK\r\n{CORS}Content-Type: application/javascript; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    asset.len(), asset
                )
                    .as_bytes(),
                );
                continue;
            }
            if let Some(page) = ui_page_bytes(&http_path, root) {
                let _ = stream.write_all(
                    format!(
                    "HTTP/1.1 200 OK\r\n{CORS}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    page.len(), String::from_utf8_lossy(&page)
                )
                    .as_bytes(),
                );
                continue;
            }
            let (code, body) = if http_path == "/" || http_path == "/ui" {
                let mut list = String::from(
                    "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Physis</title></head>\n<body style=\"font-family:system-ui,sans-serif;background:#020617;color:#F8FAFC;padding:16px\">\n<h1 style=\"font-family:ui-monospace,monospace;color:#38BDF8;font-size:1.25rem;margin:0 0 8px\">Physis</h1>\n<p style=\"color:#94A3B8;margin:0 0 12px\">POST JSON-RPC to <code>/mcp</code> · per-domain UIs:</p>\n<ul style=\"line-height:1.8\">",
                );
                for (d, _) in UI_DOMAINS {
                    list.push_str(&format!(
                        "<li><a style=\"color:#7DD3FC\" href=\"/ui/{d}\">{d}</a></li>"
                    ));
                }
                list.push_str("</ul>\n</body></html>\n");
                (200, list)
            } else {
                (
                    404,
                    "not found: try /ui/<domain> or POST /mcp\n".to_string(),
                )
            };
            let _ = stream.write_all(
                format!(
                "HTTP/1.1 {code} {}\r\n{CORS}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                if code == 200 { "OK" } else { "Not Found" },
                body.len(),
                body
            )
                .as_bytes(),
            );
            continue;
        }
        // Only the MCP path pays for loading the world: a page view or
        // preflight must not trigger a snapshot load (this is what keeps
        // `GET /ui/…` instant on a huge world). Read-only bursts reuse the
        // loaded server. A store write changes the stamp; if this server made
        // that write and mirrored it into its snapshot, the cache is re-keyed
        // instead of dropped, so the next read does not rebuild the world.
        let stamp = store_stamp(root, env);
        let readable = std::fs::File::open(paths.observations()).and_then(|file| {
            if file.metadata()?.is_file() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "authorization log is not a regular file",
                ))
            }
        });
        let loaded = readable
            .map_err(anyhow::Error::from)
            .and_then(|()| match cache.take() {
                Some((s, srv)) if s == stamp => Ok((s, srv)),
                _ => load_http_server(root, env, options),
            });
        let (stamp, mut server) = match loaded {
            Ok(loaded) => loaded,
            Err(_) => {
                let body = "physis: authorization state unavailable\n";
                let _ = stream.write_all(format!(
                    "HTTP/1.1 503 Service Unavailable\r\n{CORS}Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()).as_bytes());
                continue;
            }
        };
        // Captured before dispatch: a write that this request mirrors into
        // `rt.snap` is the only reason the snapshot is allowed to grow.
        let snap_before = server.rt.snap.observations.len();
        let mut req = serde_json::from_slice::<Value>(&body).ok();
        let below_world_rank =
            required_http_clearance(&server.rt) > actor_ctx.as_ref().map_or(0, |(_, rank)| *rank);
        // Only this audited handler can serve a partial world. No fallback to
        // full-runtime tools, raw resources, or writes for under-cleared actors.
        let partial_world = below_world_rank
            && actor_ctx.is_some()
            && req.as_ref().is_some_and(|m| {
                m.get("method").and_then(Value::as_str) == Some("tools/call")
                    && m.pointer("/params/name")
                        .and_then(Value::as_str)
                        .is_some_and(partial_read_tool)
            });
        if below_world_rank && !partial_world {
            let status = if actor_ctx.is_some() {
                "403 Forbidden"
            } else {
                "401 Unauthorized"
            };
            let body = "physis: actor clearance does not cover this world\n";
            let _ = stream.write_all(format!(
                "HTTP/1.1 {status}\r\n{CORS}Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()).as_bytes());
            cache = Some((stamp, server));
            continue;
        }
        // Least privilege: a caller cannot ask for more clearance than its
        // actor token grants. Tools that accept `clearance` get the cap
        // applied whether or not the request supplied one.
        if let Some((_, rank)) = actor_ctx.as_ref() {
            if let Some(m) = req.as_mut() {
                let tool = m
                    .get("params")
                    .and_then(|p| p.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(args) = m
                    .get_mut("params")
                    .and_then(|p| p.get_mut("arguments"))
                    .and_then(|a| a.as_object_mut())
                {
                    if accepts_clearance(&tool) {
                        let current = args
                            .get("clearance")
                            .and_then(|c| c.as_str())
                            .map(clearance_rank);
                        let level = level_for_rank(*rank);
                        if current.map(|c| c > *rank).unwrap_or(true) {
                            args.insert("clearance".to_string(), json!(level));
                        }
                    }
                }
            }
        }
        let resp = {
            ACTOR.with(|c| *c.borrow_mut() = actor_ctx.clone());
            PARTIAL_WORLD.set(partial_world);
            let r = match req {
                Some(m) => server.handle(&m),
                None => Some(
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}),
                ),
            };
            PARTIAL_WORLD.set(false);
            ACTOR.with(|c| *c.borrow_mut() = None);
            r
        };
        let mut out = String::new();
        if let Some(r) = resp {
            out.push_str(&serde_json::to_string(&r).unwrap_or_default());
            out.push('\n');
        }
        for n in crate::protocol::drain_outbox(&mut server) {
            out.push_str(&serde_json::to_string(&n).unwrap_or_default());
            out.push('\n');
        }
        let body = out;
        let _ = stream.write_all(format!(
            "HTTP/1.1 200 OK\r\n{CORS}Content-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body).as_bytes());
        cache = cache_after_request(root, env, stamp, snap_before, server);
    }
    Ok(())
}

/// Only `GET /` (and its aliases) is the landing page. Everything else under
/// `/ui/` is a served page or asset, and a non-GET method is not HTML.
fn is_landing_route(method: &str, path: &str) -> bool {
    matches!(method, "GET" | "HEAD") && matches!(path, "/" | "/index.html" | "")
}

/// The browser read-surface served at GET /: a single self-contained page
/// calling the same JSON-RPC surface as agents, with no build step and no
/// third-party asset. `${ROOT}` names the observed directory in prose.
fn computer_page(root: &std::path::Path) -> String {
    const PAGE: &str = include_str!("../computer.html");
    PAGE.replace("${VERSION}", env!("CARGO_PKG_VERSION"))
        .replace("${ROOT}", &root.display().to_string())
}

#[cfg(test)]
mod http_tests {
    use super::*;

    #[test]
    fn request_head_drops_an_io_failure_and_accepts_the_next_connection() {
        struct ReadFailure;
        impl Read for ReadFailure {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::TimedOut.into())
            }
        }

        let prefix = std::io::Cursor::new(b"GET /ui/world HTTP/1.1\r\n");
        let mut interrupted = std::io::BufReader::new(prefix.chain(ReadFailure));
        assert!(read_request_head(&mut interrupted).is_none());

        let mut next = std::io::Cursor::new(b"GET /ui/world HTTP/1.1\r\nHost: local\r\n\r\n");
        let (line, headers) = read_request_head(&mut next).expect("next request remains usable");
        assert_eq!(line.trim_end(), "GET /ui/world HTTP/1.1");
        assert_eq!(headers.get("host").map(String::as_str), Some("local"));
    }

    #[test]
    fn request_head_requires_a_complete_terminator_within_the_budget() {
        let mut incomplete = std::io::Cursor::new(b"GET / HTTP/1.1\r\nHost: local\r\n");
        assert!(read_request_head(&mut incomplete).is_none());

        let mut bounded = std::io::Cursor::new(b"GET / HTTP/1.1\r\n\r\nbody");
        assert!(read_request_head(&mut bounded).is_some());
        let mut body = String::new();
        bounded.read_to_string(&mut body).unwrap();
        assert_eq!(body, "body");

        let padded = format!(
            "GET / HTTP/1.1\r\nX-Test: {}\r\n\r\n",
            "x".repeat(64 * 1024)
        );
        assert!(read_request_head(&mut std::io::Cursor::new(padded)).is_none());
    }

    #[test]
    fn whole_world_admission_uses_highest_class_and_refuses_unknown_classes() {
        let root = tempfile::tempdir().unwrap();
        let mut runtime =
            physis_runtime::Runtime::load_with_env(root.path(), &physis_config::env::MapEnv::new())
                .unwrap();
        assert_eq!(required_http_clearance(&runtime), 0);
        for (class, expected) in [
            ("restricted", 2),
            ("public", 2),
            ("SECRET", 3),
            ("typo", u8::MAX),
        ] {
            std::sync::Arc::make_mut(&mut runtime.snap)
                .observations
                .push(
                    physis_kernel::Observation::new("test", "file:company.csv")
                        .prop("class", class),
                );
            assert_eq!(required_http_clearance(&runtime), expected, "{class}");
        }
    }

    /// The listener's socket-level bounds. A single-threaded accept loop that
    /// reads whatever `Content-Length` says is a denial of service before any
    /// identity check; these are the numbers the loop enforces.
    /// The release gate: a non-loopback bind is a remote trust boundary.
    #[test]
    fn a_remote_bind_requires_configured_actors() {
        let loopback: std::net::SocketAddr = "127.0.0.1:8787".parse().unwrap();
        let tailnet: std::net::SocketAddr = "100.65.59.18:8787".parse().unwrap();
        assert!(
            require_boundary_for_bind(loopback, false).is_ok(),
            "a loopback bind with no tokens is the documented local default"
        );
        assert!(
            require_boundary_for_bind(tailnet, true).is_ok(),
            "authenticated actors make a remote bind servable"
        );
        let refused = require_boundary_for_bind(tailnet, false)
            .expect_err("an unauthenticated non-loopback bind must refuse");
        assert!(
            refused.to_string().contains("actors.json"),
            "the refusal must name the fix: {refused}"
        );
        assert!(
            refused.to_string().contains("100.65.59.18"),
            "the refusal must name the address: {refused}"
        );
    }

    #[test]
    fn request_bounds_are_finite_and_small_enough_to_enforce() {
        // Read through a binding so the assertions are runtime checks on the
        // constants rather than compile-time constants clippy can fold away.
        let body_cap = std::hint::black_box(MAX_REQUEST_BODY);
        let read_timeout = std::hint::black_box(REQUEST_READ_TIMEOUT);
        assert!(
            body_cap > 0 && body_cap <= 16 << 20,
            "body cap {body_cap} is not a usable bound"
        );
        assert!(
            read_timeout > std::time::Duration::ZERO
                && read_timeout <= std::time::Duration::from_secs(120),
            "read timeout {read_timeout:?} is not a usable bound"
        );
    }

    #[test]
    fn http_cache_stamp_honors_store_and_branch_overrides() {
        let root = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".physis-next/branches/company")).unwrap();
        std::fs::write(root.path().join(".physis-next/observations.jsonl"), "base").unwrap();
        std::fs::write(store.path().join("observations.jsonl"), "redirected").unwrap();
        std::fs::write(
            root.path()
                .join(".physis-next/branches/company/observations.jsonl"),
            "branch",
        )
        .unwrap();
        let empty = physis_config::env::MapEnv::new();
        let redirected = empty
            .clone()
            .with("PHYSIS_STORE_DIR", store.path().to_str().unwrap());
        let branch = empty.clone().with("PHYSIS_BRANCH", "company");
        assert_eq!(store_stamp(root.path(), &empty).0, 4);
        assert_eq!(store_stamp(root.path(), &redirected).0, 10);
        assert_eq!(store_stamp(root.path(), &branch).0, 6);
    }

    /// One list, two shells: the served pages and the shipped domain registry
    /// must name the same domains, or the native GUI would advertise a page
    /// that 404s (or hide one that exists).
    #[test]
    fn served_pages_match_the_domain_registry() {
        let mut served: Vec<&str> = UI_DOMAINS.iter().map(|(name, _)| *name).collect();
        let mut listed: Vec<&str> = physis_config::domains::DOMAINS
            .iter()
            .map(|d| d.name)
            .collect();
        served.sort_unstable();
        listed.sort_unstable();
        assert_eq!(served, listed);
    }

    #[test]
    fn landing_route_is_only_the_root() {
        assert!(is_landing_route("GET", "/"));
        assert!(is_landing_route("HEAD", "/index.html"));
        assert!(!is_landing_route("GET", "/ui/world"));
        assert!(!is_landing_route("GET", "/ui/shared/nav.js"));
        assert!(!is_landing_route("POST", "/"));
        assert!(!is_landing_route("PUT", "/"));
    }

    #[test]
    fn computer_page_embeds_version_and_root() {
        let page = computer_page(std::path::Path::new("/tmp/somewhere"));
        assert!(page.contains(env!("CARGO_PKG_VERSION")));
        assert!(page.contains("/tmp/somewhere"));
        assert!(
            !page.contains("${"),
            "unsubstituted interpolation marker remains"
        );
    }

    fn loaded(root: &std::path::Path, env: &dyn Env) -> (Server, (u64, u64)) {
        // Create the log the way `serve` does before the first request.
        let paths = physis_store::StorePaths::for_tree_with(root, env);
        if !paths.root.exists() {
            paths.ensure().expect("the world directory is creatable");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(paths.observations())
                .expect("a new world starts with an empty log");
        }
        let (stamp, server) = load_http_server(root, env, &crate::tools::ToolOptions::default())
            .expect("a freshly created world is loadable");
        (server, stamp)
    }

    fn call(server: &mut Server, name: &str, arguments: Value) -> Value {
        server
            .handle(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }))
            .expect("a tools/call is answered")
    }

    #[test]
    fn a_read_keeps_the_loaded_server() {
        let root = tempfile::tempdir().unwrap();
        let env = physis_config::env::MapEnv::new();
        let (mut server, stamp) = loaded(root.path(), &env);
        let before = server.rt.snap.observations.len();
        let _ = call(&mut server, "tools/list", json!({}));
        let (kept_stamp, kept) = cache_after_request(root.path(), &env, stamp, before, server)
            .expect("no write: the server stays cached");
        assert_eq!(kept_stamp, stamp);
        assert_eq!(kept.rt.snap.observations.len(), before);
    }

    #[test]
    fn remember_is_cached_under_the_post_write_stamp() {
        let root = tempfile::tempdir().unwrap();
        let env = physis_config::env::MapEnv::new();
        let (mut server, stamp) = loaded(root.path(), &env);
        let before = server.rt.snap.observations.len();
        let recorded = call(
            &mut server,
            "physis.remember",
            json!({"text": "claim: pct renamed across five callers",
                   "actor": "test", "outcome": "success"}),
        );
        assert!(
            recorded.to_string().contains("recorded observation"),
            "{recorded}"
        );
        assert!(server.rt.snap.observations.len() > before);
        let (after, mut kept) = cache_after_request(root.path(), &env, stamp, before, server)
            .expect("the request's own mirrored append is reusable");
        assert_ne!(after, stamp, "the append changed the store stamp");
        // The next read is served by the same snapshot: the note is visible
        // without going through `load_http_server` again.
        let changes = call(
            &mut kept,
            "physis.changes",
            json!({"since_seq": 0, "limit": 50, "include_bodies": true}),
        );
        assert!(
            changes
                .to_string()
                .contains("claim: pct renamed across five callers"),
            "{changes}"
        );
    }

    #[test]
    fn a_foreign_append_forces_the_next_request_to_reload() {
        let root = tempfile::tempdir().unwrap();
        let env = physis_config::env::MapEnv::new();
        let (server, stamp) = loaded(root.path(), &env);
        let before = server.rt.snap.observations.len();
        let paths = physis_store::StorePaths::for_tree_with(root.path(), &env);
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("foreign", "note:elsewhere").with_body("other writer"),
        )
        .expect("the store accepts an append");
        assert!(
            cache_after_request(root.path(), &env, stamp, before, server).is_none(),
            "a row the snapshot cannot see must drop the cache"
        );
    }

    #[test]
    fn an_unmirrored_append_forces_the_next_request_to_reload() {
        let root = tempfile::tempdir().unwrap();
        let env = physis_config::env::MapEnv::new();
        let (mut server, stamp) = loaded(root.path(), &env);
        let before = server.rt.snap.observations.len();
        let paths = physis_store::StorePaths::for_tree_with(root.path(), &env);
        physis_store::append_observation(
            &paths,
            physis_kernel::Observation::new("foreign", "note:elsewhere").with_body("other writer"),
        )
        .expect("the store accepts an append");
        // Grow the snapshot so only the last-seq check can refuse.
        let mut fake = physis_kernel::Observation::new("test", "note:fake");
        fake.seq = 999_999;
        std::sync::Arc::make_mut(&mut server.rt.snap)
            .observations
            .push(fake);
        assert!(
            cache_after_request(root.path(), &env, stamp, before, server).is_none(),
            "the snapshot must end with the log's last row to be reusable"
        );
    }

    #[test]
    fn a_torn_tail_is_not_a_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("observations.jsonl");
        std::fs::write(&log, "{\"seq\":7,\"subject\":\"a\"}\n").unwrap();
        assert_eq!(last_log_seq(&log), Some(7));
        std::fs::write(
            &log,
            "{\"seq\":7,\"subject\":\"a\"}\n{\"seq\":8,\"subject\":\"b\"",
        )
        .unwrap();
        assert_eq!(last_log_seq(&log), None);
        std::fs::write(&log, "").unwrap();
        assert_eq!(last_log_seq(&log), None);
    }
}

#[cfg(test)]
mod investigation_tests {
    use super::*;

    #[test]
    fn authenticated_actor_caps_new_projection_and_mapping_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = physis_runtime::Runtime::load(root.path()).unwrap();
        let mut public = physis_kernel::Observation::new("test", "file:a").prop("class", "public");
        public.seq = 1;
        let mut secret = physis_kernel::Observation::new("test", "file:b").prop("class", "secret");
        secret.seq = 2;
        std::sync::Arc::make_mut(&mut rt.snap)
            .observations
            .extend([public, secret]);
        ACTOR.with(|c| *c.borrow_mut() = Some(("public-test-actor".into(), 0)));
        let projected = crate::tools::call(
            &mut rt,
            root.path(),
            "physis.globe.project",
            &json!({"clearance":"secret"}),
        );
        let proposal = crate::tools::call(
            &mut rt,
            root.path(),
            "physis.globe.map",
            &json!({"subject":"file:a","target":"file:b","predicate":"IMPORTS","evidence":[1],"clearance":"secret"}),
        );
        let invalid = crate::tools::call(
            &mut rt,
            root.path(),
            "physis.globe.project",
            &json!({"clearance":"typo"}),
        );
        ACTOR.with(|c| *c.borrow_mut() = None);
        assert!(!projected.is_error, "{projected:?}");
        assert_eq!(
            projected.structured["features"].as_array().unwrap().len(),
            1
        );
        assert_eq!(projected.structured["withheld"], 1);
        assert!(proposal.is_error);
        assert!(invalid.is_error);
    }
}
