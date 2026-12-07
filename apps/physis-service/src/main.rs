//! physis-service binary.
//!
//! One thread, one request at a time, std-only — the same shape as
//! `physis-platform-server`, deliberately. A compatibility surface does not need
//! a runtime; it needs to answer 25 routes and refuse the ones it cannot.
//!
//! Refuses to bind an unspecified address: a surface that names the world is not
//! something to publish on every interface by accident.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

use physis_config::env::{self, Env};
use physis_service::{handle_with, Config, Response};

const USAGE: &str = "usage: physis-service --bind <specific-ip:port> [--data-dir <dir>] [--token <token>] [--scan-root <dir>]\n\
                     (or set PHYSIS_API_TOKEN / PHYSIS_SCAN_ROOT; /health and /api/v1/embedder stay public)\n\
                     --scan-root is the only tree /api/v1/discover will walk";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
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
    let token = arg(&args, "--token")
        .or_else(|| env::system().get("PHYSIS_API_TOKEN"))
        .unwrap_or_default();
    if token.trim().is_empty() {
        eprintln!("refusing to start without a token: every non-public route would be open");
        std::process::exit(2);
    }

    let scan_root = arg(&args, "--scan-root")
        .or_else(|| env::system().get("PHYSIS_SCAN_ROOT"))
        .map(std::path::PathBuf::from);
    // Where the coherence log lives. Named explicitly when the operator wants it
    // off `~/.physis`; absent, the store resolves it from the environment.
    let data_dir = arg(&args, "--data-dir")
        .or_else(|| env::system().get("PHYSIS_DATA_DIR"))
        .filter(|d| !d.trim().is_empty())
        .map(std::path::PathBuf::from);
    // Warm up BEFORE binding.
    //
    // Preparing the classifier is ~1,000 embedder round trips on a cold cache
    // (67 s on omo over the tailnet, measured 2026-11-10). Binding first made
    // the port accept connections that then hung until warm-up finished: a
    // caller with a 5 s timeout saw a hang instead of "the engine is not up
    // yet". Bound second, the same window is connection-refused, which every
    // client in this fleet already handles by degrading.
    println!("{}", physis_service::warm_up());

    let listener = TcpListener::bind(bind).unwrap_or_else(|e| {
        eprintln!("cannot bind {bind}: {e}");
        std::process::exit(1);
    });
    // Announce the address actually bound, not the one requested: with
    // `--bind 127.0.0.1:0` the requested port is 0 and a caller reading the
    // banner would have nowhere to connect. (A loop did exactly that.)
    let bound = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| bind.to_string());
    println!(
        "physis-service on http://{bound} ({} routes; public: /health, /api/v1/embedder)",
        physis_service::routes::ROUTES.len()
    );

    let cfg = Config {
        token,
        scan_root,
        data_dir,
    };
    for stream in listener.incoming() {
        match stream {
            Ok(s) => serve(&cfg, s),
            Err(e) => eprintln!("accept failed: {e}"),
        }
    }
}

fn serve(cfg: &Config, mut stream: TcpStream) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "?".into());
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.trim().is_empty() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let path = target.split('?').next().unwrap_or("").to_string();
    let query = target
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .to_string();

    let mut auth: Option<String> = None;
    let mut tenant: Option<String> = None;
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "authorization" {
                auth = value.strip_prefix("Bearer ").map(|t| t.trim().to_string());
            } else if name == "x-physis-user" {
                // Praxis namespaces per-user state with this header; empty is
                // "no tenant named", which the handler reads as `_default`.
                tenant = Some(value.to_string());
            } else if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
        }
    }

    let mut body = String::new();
    if content_length > 0 {
        // Bounded: a compat surface has no business reading a 1 GiB body.
        let take = content_length.min(1 << 20);
        let mut buf = vec![0u8; take];
        if reader.read_exact(&mut buf).is_ok() {
            body = String::from_utf8_lossy(&buf).into_owned();
        }
    }

    let response = handle_with(
        cfg,
        &method,
        &path,
        &query,
        if body.is_empty() { None } else { Some(&body) },
        auth.as_deref(),
        tenant.as_deref(),
    );
    log(&peer, &method, &path, response.status);
    let _ = write_response(&mut stream, &response);
}

fn write_response(stream: &mut TcpStream, r: &Response) -> std::io::Result<()> {
    for (name, value) in &r.headers {
        let valid_name = !name.is_empty()
            && name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'!' | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'*'
                            | b'+'
                            | b'-'
                            | b'.'
                            | b'^'
                            | b'_'
                            | b'`'
                            | b'|'
                            | b'~'
                    )
            });
        let reserved = matches!(
            name.to_ascii_lowercase().as_str(),
            "content-type" | "content-length" | "connection" | "transfer-encoding"
        );
        let valid_value = value
            .bytes()
            .all(|byte| byte == b'\t' || (byte >= 32 && byte != 127));
        if !valid_name || reserved || !valid_value {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid HTTP response header",
            ));
        }
    }
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        r.status,
        reason(r.status),
        r.content_type,
        r.body.len()
    );
    for (name, value) in &r.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(r.body.as_bytes())?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        503 => "Service Unavailable",
        501 => "Not Implemented",
        _ => "Error",
    }
}

fn log(peer: &str, method: &str, path: &str, status: u16) {
    // Never log the token or the body. A surface that echoes what it was sent is
    // a surface that writes a secret into a log.
    println!("{peer} {method} {path} {status}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wire(response: &Response) -> (std::io::Result<()>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        server
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let result = write_response(&mut server, response);
        drop(server);
        let mut bytes = String::new();
        client.read_to_string(&mut bytes).unwrap();
        (result, bytes)
    }

    #[test]
    fn response_headers_preserve_wire_framing_and_utf8_body_length() {
        let mut response = Response::text(200, "π");
        response
            .headers
            .insert("X-Physis-Provider".to_string(), "openai:model".to_string());
        response
            .headers
            .insert("X-Physis-Cascade-Attempts".to_string(), "2".to_string());
        let (result, bytes) = wire(&response);
        result.unwrap();
        assert_eq!(
            bytes,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 2\r\nConnection: close\r\nX-Physis-Cascade-Attempts: 2\r\nX-Physis-Provider: openai:model\r\n\r\nπ"
        );
    }

    #[test]
    fn response_headers_refuse_invalid_names_and_reserved_framing() {
        for name in [
            "",
            "X-Bad Name",
            "X-Bad:Name",
            "X-Bad\r\nInjected",
            "X-π",
            "content-type",
            "cOnTeNt-LeNgTh",
            "CONNECTION",
            "Transfer-Encoding",
        ] {
            let mut response = Response::text(200, "body");
            response
                .headers
                .insert(name.to_string(), "value".to_string());
            let (result, bytes) = wire(&response);
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
            assert!(bytes.is_empty(), "invalid header {name:?} wrote {bytes:?}");
        }
    }

    #[test]
    fn response_headers_refuse_control_values_before_writing_any_bytes() {
        for byte in (0u8..=31)
            .chain(std::iter::once(127))
            .filter(|b| *b != b'\t')
        {
            let mut response = Response::text(200, "body");
            response
                .headers
                .insert("A-Valid".to_string(), "first".to_string());
            response.headers.insert(
                "X-Physis-Provider".to_string(),
                format!("model{}Injected: value", char::from(byte)),
            );
            let (result, bytes) = wire(&response);
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
            assert!(bytes.is_empty(), "control {byte} wrote {bytes:?}");
        }
    }

    #[test]
    fn response_without_custom_headers_keeps_existing_wire_shape() {
        let response = Response::json(503, serde_json::json!({ "error": "no provider" }));
        let (result, bytes) = wire(&response);
        result.unwrap();
        assert_eq!(
            bytes,
            format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.body.len(), response.body
            )
        );
    }
}
