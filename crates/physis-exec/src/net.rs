//! B3 — a minimal read-only scan surface: one line in, one line out.
//!
//! A node can serve its host observations over TCP instead of waiting to be
//! reached by ssh. The surface is deliberately tiny and read-only:
//!
//! ```text
//! client -> "AUTH <token>\n"
//! server -> {"node":"air","observations":[...]}\n   (token ok)
//! server -> "DENY\n"                                (token wrong)
//! ```
//!
//! Plaintext transport is restricted to numeric loopback addresses. Remote
//! scans use SSH; the loopback token must not be passed as a process argument.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use physis_kernel::Observation;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

const MAX_TOKEN_BYTES: usize = 256;
const MAX_PAYLOAD_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanPayload {
    pub node: String,
    pub observations: Vec<Observation>,
}

fn validate_token(token: &str) -> Result<()> {
    anyhow::ensure!(!token.is_empty(), "refused: empty token");
    anyhow::ensure!(
        token.len() <= MAX_TOKEN_BYTES && !token.contains(['\r', '\n']),
        "refused: invalid token"
    );
    Ok(())
}

/// Refuse plaintext connections outside numeric loopback addresses.
pub fn ensure_bind_allowed(bind: &str) -> Result<()> {
    let addr: std::net::SocketAddr = bind.parse().context("expected numeric socket address")?;
    if !addr.ip().is_loopback() {
        bail!("refused: plaintext network protocol is limited to loopback");
    }
    Ok(())
}

/// Validate the bind and open the listener.
pub fn bind_listener(bind: &str) -> Result<TcpListener> {
    ensure_bind_allowed(bind)?;
    TcpListener::bind(bind).with_context(|| format!("bind {bind}"))
}

/// Serve exactly one connection, then return. Used by tests and by
/// `--once`; `serve_forever` loops over it.
pub fn serve_once(
    listener: &TcpListener,
    token: &str,
    node: &str,
    observations: &[Observation],
) -> Result<()> {
    validate_token(token)?;
    if !listener.local_addr()?.ip().is_loopback() {
        bail!("refused: plaintext network protocol is limited to loopback");
    }
    let (mut conn, _peer) = listener.accept().context("accept")?;
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    conn.set_write_timeout(Some(Duration::from_secs(5)))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut line = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        anyhow::ensure!(!remaining.is_zero(), "auth timed out");
        conn.set_read_timeout(Some(remaining))?;
        let mut byte = [0];
        anyhow::ensure!(conn.read(&mut byte)? == 1, "incomplete auth line");
        if byte[0] == b'\n' {
            break;
        }
        anyhow::ensure!(line.len() < MAX_TOKEN_BYTES + 5, "auth line too long");
        line.push(byte[0]);
    }
    let got = line.strip_prefix(b"AUTH ").unwrap_or_default();
    if !bool::from(got.ct_eq(token.as_bytes())) {
        conn.write_all(b"DENY\n")?;
        return Ok(());
    }
    let payload = ScanPayload {
        node: node.to_string(),
        observations: observations.to_vec(),
    };
    let mut body = serde_json::to_string(&payload)?;
    body.push('\n');
    conn.write_all(body.as_bytes())?;
    Ok(())
}

/// Serve until interrupted. Each connection is one request.
pub fn serve_forever(
    listener: TcpListener,
    token: String,
    node: String,
    observations: Vec<Observation>,
) -> Result<()> {
    validate_token(&token)?;
    anyhow::ensure!(
        listener.local_addr()?.ip().is_loopback(),
        "refused: plaintext network protocol is limited to loopback"
    );
    loop {
        if let Err(e) = serve_once(&listener, &token, &node, &observations) {
            eprintln!("physis net: connection failed: {e}");
        }
    }
}

/// Ask a node for its observations. Fails on DENY, timeout, or bad JSON.
pub fn fetch(addr: &str, token: &str) -> Result<ScanPayload> {
    ensure_bind_allowed(addr)?;
    validate_token(token)?;
    let mut conn = TcpStream::connect(addr).with_context(|| format!("connect {addr}"))?;
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    conn.set_write_timeout(Some(Duration::from_secs(5)))?;
    writeln!(conn, "AUTH {token}")?;
    let mut line = String::new();
    {
        let mut reader = BufReader::new(conn.try_clone()?.take(MAX_PAYLOAD_BYTES + 1));
        reader.read_line(&mut line)?;
    }
    anyhow::ensure!(
        line.len() as u64 <= MAX_PAYLOAD_BYTES && line.ends_with('\n'),
        "incomplete or oversized scan payload"
    );
    let line = line.trim();
    if line == "DENY" || line.is_empty() {
        bail!("refused by {addr} (bad or missing token)");
    }
    let payload: ScanPayload = serde_json::from_str(line).context("parse scan payload")?;
    Ok(payload)
}

/// Fetch a fresh server snapshot through authenticated SSH, without a TCP token.
pub fn fetch_ssh(
    runner: &dyn crate::fleet::Runner,
    ssh_bin: &str,
    node: &str,
) -> Result<ScanPayload> {
    let argv = crate::fleet::ssh_argv(
        ssh_bin,
        node,
        &["physis".into(), "net-serve".into(), "--stdio".into()],
    )?;
    let out = runner.run(&argv)?;
    anyhow::ensure!(
        out.status.success(),
        "remote network scan failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    anyhow::ensure!(
        out.stdout.len() as u64 <= MAX_PAYLOAD_BYTES,
        "scan payload exceeds limit"
    );
    let payload: ScanPayload =
        serde_json::from_slice(&out.stdout).context("parse remote scan payload")?;
    anyhow::ensure!(!payload.observations.is_empty(), "empty remote scan");
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn sample() -> Vec<Observation> {
        vec![Observation::new("host", "iface:air:eth0").with_body("iface eth0 state:up")]
    }

    #[test]
    fn wildcard_bind_is_refused() {
        assert!(ensure_bind_allowed("0.0.0.0:8080").is_err());
        assert!(ensure_bind_allowed("[::]:8080").is_err());
        assert!(ensure_bind_allowed(":8080").is_err());
        assert!(ensure_bind_allowed("100.94.69.0:8080").is_err());
        assert!(ensure_bind_allowed("127.0.0.1:0").is_ok());
    }

    #[test]
    fn plaintext_non_loopback_is_refused() {
        assert!(ensure_bind_allowed("100.94.69.0:8080").is_err());
    }

    #[test]
    fn serve_once_rejects_empty_token_before_accepting() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let err = serve_once(&listener, "", "air", &[]).unwrap_err();
        assert!(err.to_string().contains("empty token"));
    }

    #[test]
    fn oversized_auth_line_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = thread::spawn(move || serve_once(&listener, "secret", "air", &[]));
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(format!("AUTH {}\n", "a".repeat(1024)).as_bytes())
            .unwrap();
        assert!(h.join().unwrap().is_err());
    }

    #[test]
    fn empty_token_is_refused() {
        assert!(fetch("127.0.0.1:1", "").is_err());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(serve_forever(l, String::new(), "air".into(), vec![]).is_err());
    }

    #[test]
    fn remote_scan_uses_fleet_ssh_and_parses_payload() {
        use std::os::unix::process::ExitStatusExt;
        struct Fake;
        impl crate::fleet::Runner for Fake {
            fn run(&self, argv: &[String]) -> Result<std::process::Output> {
                assert!(argv.windows(2).any(|a| a == ["net-serve", "--stdio"]));
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: serde_json::to_vec(&ScanPayload {
                        node: "air".into(),
                        observations: sample(),
                    })?,
                    stderr: Vec::new(),
                })
            }
        }
        let payload = fetch_ssh(&Fake, "ssh", "air-ts").unwrap();
        assert_eq!(payload.node, "air");
        assert_eq!(payload.observations.len(), 1);
        assert!(fetch_ssh(&Fake, "ssh", "example.com").is_err());
    }

    #[test]
    fn roundtrip_with_the_right_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let obs = sample();
        let h = thread::spawn(move || {
            serve_once(&listener, "s3cret", "air", &obs).unwrap();
        });
        let got = fetch(&addr.to_string(), "s3cret").unwrap();
        h.join().unwrap();
        assert_eq!(got.node, "air");
        assert_eq!(got.observations.len(), 1);
        assert_eq!(got.observations[0].subject, "iface:air:eth0");
    }

    #[test]
    fn wrong_token_is_denied() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = thread::spawn(move || {
            serve_once(&listener, "s3cret", "air", &[]).unwrap();
        });
        let err = fetch(&addr.to_string(), "wrong").unwrap_err();
        h.join().unwrap();
        assert!(err.to_string().contains("refused"), "{err}");
    }
}
