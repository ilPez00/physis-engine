//! physis-platform-server binary.
//!
//! v1: single-threaded, one request at a time. Refuses to bind `0.0.0.0`
//! (fleet rule: bind a specific address, never all interfaces).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use physis_config::env::Env;
use physis_platform::{AuthContext, CatalogError, CatalogStore, Tenant, TenantId};
use physis_platform_connectors::{by_source_id, raw_to_entry, ConnectorError};
use physis_platform_server::{handle, Config, Response};

const USAGE: &str = "usage: physis-platform-server --bind <specific-ip:port> --tenant <id> [--role viewer|editor|admin] [--data <file>] [--import-source jsonl|sqlite --import-path <file>]\nSet PHYSIS_PLATFORM_API_KEY; --api-key is also accepted.\nImport flags must be paired; imports require write permission and reject duplicates.\nSQLite metadata requires the default-off sqlite build feature and a stable non-WAL source.\nThe catalog parent must exist. Restart without import flags to retain imported entries.";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn import_arg(args: &[String], name: &str) -> Option<String> {
    if !args.iter().any(|a| a == name) {
        return None;
    }
    arg(args, name)
        .filter(|value| !value.starts_with("--") && !value.trim().is_empty())
        .or_else(|| {
            eprintln!("{name} requires a value");
            std::process::exit(2);
        })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    let Some(bind) = arg(&args, "--bind") else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let bind: SocketAddr = bind.parse().unwrap_or_else(|_| {
        eprintln!("bind must be a numeric IP:port");
        std::process::exit(2);
    });
    if bind.ip().is_unspecified() {
        eprintln!("refusing wildcard bind; pass a specific address");
        std::process::exit(2);
    }
    let Some(api_key) = arg(&args, "--api-key")
        .or_else(|| physis_config::env::system().get("PHYSIS_PLATFORM_API_KEY"))
    else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let Some(tenant) = arg(&args, "--tenant") else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    if api_key.trim().is_empty() || tenant.trim().is_empty() || tenant == "__system__" {
        eprintln!("a non-empty API key and non-system tenant are required");
        std::process::exit(2);
    }
    let role = match arg(&args, "--role").as_deref() {
        Some("viewer") => physis_platform::Role::Viewer,
        Some("editor") | None => physis_platform::Role::Editor,
        Some("admin") => physis_platform::Role::Admin,
        Some(other) => {
            eprintln!("unknown role: {other}");
            std::process::exit(2);
        }
    };
    let import = match (
        import_arg(&args, "--import-source"),
        import_arg(&args, "--import-path"),
    ) {
        (None, None) => None,
        (Some(source), Some(path)) if matches!(source.as_str(), "jsonl" | "sqlite") => {
            Some((source, path))
        }
        (Some(_), Some(_)) => {
            eprintln!("import source must be jsonl or sqlite");
            std::process::exit(2);
        }
        _ => {
            eprintln!("both --import-source and --import-path are required");
            std::process::exit(2);
        }
    };
    let tenant_id = TenantId::new(tenant.clone());
    let auth = AuthContext {
        tenant_id: tenant_id.clone(),
        role,
        actor: "startup-import".into(),
    };
    if import.is_some() {
        physis_platform::auth::require(&auth, physis_platform::Permission::Write).unwrap_or_else(
            |e| {
                eprintln!("import authorization: {e}");
                std::process::exit(1);
            },
        );
    }
    let mut store = match arg(&args, "--data") {
        Some(path) => CatalogStore::with_path(path.into()).unwrap_or_else(|e| {
            eprintln!("open catalog: {e}");
            std::process::exit(1);
        }),
        None => CatalogStore::in_memory(),
    };
    if store.tenants().get(&tenant_id).is_none() {
        store
            .tenants_mut()
            .add(Tenant {
                id: tenant_id.clone(),
                name: tenant.clone(),
                created_at: 0,
            })
            .unwrap_or_else(|e| {
                eprintln!("create tenant: {e}");
                std::process::exit(1);
            });
    }
    if let Some((source, path)) = import {
        let assets = by_source_id(&source)
            .expect("validated import source")
            .discover(&path)
            .unwrap_or_else(|e| {
                // Serde errors can echo source values; never print malformed row contents.
                match e {
                    ConnectorError::Malformed(_) => {
                        eprintln!("import discovery: malformed source metadata")
                    }
                    other => eprintln!("import discovery: {other}"),
                }
                std::process::exit(1);
            });
        let count = assets.len();
        let result = if count == 0 {
            store.flush()
        } else {
            store.register_batch(
                &auth,
                assets
                    .into_iter()
                    .map(|raw| raw_to_entry(&tenant_id, raw))
                    .collect(),
            )
        };
        result.unwrap_or_else(|e| {
            let reason = match e {
                CatalogError::Duplicate(_) => "duplicate entry",
                CatalogError::Invalid(_) => "invalid entry",
                _ => "catalog write refused",
            };
            eprintln!("import publication: {reason}");
            std::process::exit(1);
        });
        eprintln!("imported {count} assets from {source}");
    } else {
        store.flush().unwrap_or_else(|e| {
            eprintln!("persist catalog: {e}");
            std::process::exit(1);
        });
    }
    let cfg = Config {
        api_key,
        tenant,
        role,
    };

    let listener = TcpListener::bind(bind).unwrap_or_else(|e| {
        eprintln!("bind {bind}: {e}");
        std::process::exit(1);
    });
    eprintln!("listening on {bind}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        if stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .is_err()
        {
            continue;
        }
        let request = read_request(&mut BufReader::new(DeadlineReader {
            stream: &mut stream,
            deadline: Instant::now() + Duration::from_secs(5),
        }));
        let resp = match request {
            Ok(request) => handle(
                &cfg,
                &mut store,
                &request.method,
                request.path.split('?').next().unwrap_or("/"),
                Some(&request.body),
                request.api_key.as_deref(),
            ),
            Err(status) => Response {
                status,
                body: "{\"error\":\"invalid HTTP request\"}".into(),
            },
        };
        let body = &resp.body;
        let _ = write!(
            stream,
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            resp.status,
            reason(resp.status),
            body.len(),
            body
        );
    }
}

struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "request deadline",
            ));
        }
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buf)
    }
}

struct Request {
    method: String,
    path: String,
    api_key: Option<String>,
    body: String,
}

// shortcut: one Content-Length request per connection, no chunking/keep-alive;
// use a maintained HTTP server and TLS proxy before exposing beyond a trusted tailnet.
fn read_request(reader: &mut impl BufRead) -> Result<Request, u16> {
    let mut lines = Vec::new();
    {
        let mut limited = reader.by_ref().take(8193);
        let mut total = 0;
        loop {
            let mut line = String::new();
            let n = limited.read_line(&mut line).map_err(|_| 400u16)?;
            total += n;
            if total > 8192 {
                return Err(431);
            }
            if n == 0 || !line.ends_with("\r\n") {
                return Err(400);
            }
            if line == "\r\n" {
                break;
            }
            lines.push(line);
        }
    }
    let first = lines.first().ok_or(400u16)?;
    let parts: Vec<_> = first.split_whitespace().collect();
    if parts.len() != 3
        || !parts[1].starts_with('/')
        || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0")
    {
        return Err(400);
    }
    let mut api_key = None;
    let mut length = None;
    for line in &lines[1..] {
        let (name, value) = line
            .trim_end_matches("\r\n")
            .split_once(':')
            .ok_or(400u16)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(400);
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(400);
        }
        if name.eq_ignore_ascii_case("x-api-key") {
            if api_key.is_some() {
                return Err(400);
            }
            api_key = Some(value.to_string());
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(400);
            }
            let parsed = value.parse::<usize>().map_err(|_| 413u16)?;
            if parsed > 1024 * 1024 {
                return Err(413);
            }
            length = Some(parsed);
        }
    }
    if parts[0] == "POST" && length.is_none() {
        return Err(411);
    }
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body).map_err(|_| 400u16)?;
    Ok(Request {
        method: parts[0].into(),
        path: parts[1].into(),
        api_key,
        body: String::from_utf8(body).map_err(|_| 400u16)?,
    })
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    }
}
