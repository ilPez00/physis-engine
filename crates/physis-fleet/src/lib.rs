//! The fleet: configured aion nodes, read from `<root>/.physis/aion-nodes.json`,
//! and probed over the same std-only HTTP the MCP bridge used.
//!
//! This crate is the shared home for that logic so the HUD, the MCP bridge and
//! the desktop read one config and one client instead of three. It is
//! deliberately dependency-free beyond serde: the fleet feature must not pull a
//! new HTTP stack into the offline product.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Default aion node port.
pub const DEFAULT_PORT: u16 = 8765;
/// How long a probe waits.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// One configured remote aion node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AionNode {
    pub id: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// Where the node list lives under a world root.
pub fn nodes_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join(".physis").join("aion-nodes.json")
}

/// Parse a node list. A malformed file is an error, never a silent empty list:
/// "no nodes" and "a broken file" are different truths.
pub fn parse_nodes(json: &str) -> Result<Vec<AionNode>, String> {
    let nodes: Vec<AionNode> = serde_json::from_str(json)
        .map_err(|e| format!("aion-nodes.json is not a node list: {e}"))?;
    for node in &nodes {
        if node.id.trim().is_empty() {
            return Err("aion-nodes.json has a node without an id".into());
        }
        if node.host.trim().is_empty() {
            return Err(format!("aion node '{}' has no host", node.id));
        }
    }
    Ok(nodes)
}

/// Load the configured nodes. Missing file means none configured (an honest
/// empty fleet); a malformed file reports why.
pub fn load_nodes(root: &std::path::Path) -> Result<Vec<AionNode>, String> {
    match std::fs::read_to_string(nodes_path(root)) {
        Ok(text) => parse_nodes(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("aion-nodes.json unreadable: {e}")),
    }
}

/// `host:port`, with any scheme prefix stripped.
pub fn addr_of(node: &AionNode) -> String {
    let host = node
        .host
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    format!("{host}:{}", node.port)
}

/// What a probe learned about one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub node: String,
    /// `ok` when `/status` answered 200; otherwise the failure, verbatim.
    pub state: String,
    pub hostname: Option<String>,
    /// Running task ids, when the node reports them.
    pub tasks: Vec<String>,
}

impl Status {
    /// Live means the node answered: a 200 with a non-JSON body still counts,
    /// and the state string says so.
    pub fn is_live(&self) -> bool {
        self.state.starts_with("ok")
    }
}

/// Parse a `/status` body into a [`Status`] (pure).
pub fn parse_status(node: &str, body: &str) -> Status {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(v) => {
            let hostname = v
                .get("hostname")
                .and_then(|h| h.as_str())
                .map(str::to_string);
            let tasks: Vec<String> = v
                .get("tasks")
                .and_then(|t| t.as_array())
                .map(|rows| {
                    rows.iter()
                        .filter_map(|r| {
                            r.as_str().map(str::to_string).or_else(|| {
                                r.get("id").and_then(|id| id.as_str()).map(str::to_string)
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Status {
                node: node.to_string(),
                state: "ok".into(),
                hostname,
                tasks,
            }
        }
        Err(_) => Status {
            node: node.to_string(),
            state: "ok (non-JSON body)".into(),
            hostname: None,
            tasks: Vec::new(),
        },
    }
}

/// GET /status for one node. Fail-closed: an unreachable node is a state, not
/// a panic.
pub fn probe(node: &AionNode) -> Status {
    let (status, body) = match http_json(&addr_of(node), "GET", &node.token, "/status", None) {
        Ok(pair) => pair,
        Err(e) => {
            return Status {
                node: node.id.clone(),
                state: e,
                hostname: None,
                tasks: Vec::new(),
            };
        }
    };
    if status == 200 {
        parse_status(&node.id, &body)
    } else {
        Status {
            node: node.id.clone(),
            state: format!("HTTP {status}"),
            hostname: None,
            tasks: Vec::new(),
        }
    }
}

/// A minimal HTTP/1.1 client: connect, write one request, read to EOF. Returns
/// `(status_code, body)`.
pub fn http_json(
    addr: &str,
    method: &str,
    token: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    use std::io::{Read, Write};
    let mut parts = addr.split(':');
    let host = parts.next().unwrap_or("127.0.0.1");
    let port: u16 = parts
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let sock = format!("{host}:{port}")
        .parse::<std::net::SocketAddr>()
        .map_err(|e| format!("bad addr: {e}"))?;
    let Some(mut stream) = std::net::TcpStream::connect_timeout(&sock, TIMEOUT).ok() else {
        return Err(format!("connect to aion {addr} refused/unreachable"));
    };
    stream.set_read_timeout(Some(TIMEOUT)).ok();
    stream.set_write_timeout(Some(TIMEOUT)).ok();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nx-aion-token: {token}\r\nContent-Type: application/json\r\nAccept: application/json\r\n"
    );
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n\r\n{}", b.len(), b));
    } else {
        req.push_str("\r\n");
    }
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    let mut buf = Vec::new();
    stream
        .read_to_end(&mut buf)
        .map_err(|e| format!("read failed: {e}"))?;
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|l| {
            l.split_whitespace()
                .nth(1)
                .and_then(|c| c.parse::<u16>().ok())
        })
        .unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parses_and_refuses_broken_files() {
        let ok = parse_nodes(
            r#"[{"id":"omo","host":"omo-ts"},{"id":"pansa","host":"http://pansa-ts","port":8766,"token":"t"}]"#,
        )
        .expect("valid list");
        assert_eq!(ok[0].port, DEFAULT_PORT, "port defaults to 8765");
        assert_eq!(ok[1].port, 8766);
        assert_eq!(addr_of(&ok[1]), "pansa-ts:8766", "scheme stripped");

        assert!(parse_nodes("not json").is_err(), "malformed is an error");
        assert!(
            parse_nodes(r#"[{"id":"","host":"x"}]"#).is_err(),
            "id required"
        );
        assert!(
            parse_nodes(r#"[{"id":"x","host":""}]"#).is_err(),
            "host required"
        );
    }

    #[test]
    fn missing_file_is_an_empty_fleet_not_an_error() {
        let root = std::env::temp_dir().join(format!("physis-fleet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(load_nodes(&root).expect("missing is fine"), Vec::new());
        std::fs::create_dir_all(root.join(".physis")).unwrap();
        std::fs::write(nodes_path(&root), r#"[{"id":"omo","host":"omo-ts"}]"#).unwrap();
        let nodes = load_nodes(&root).expect("valid");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].id, "omo");
        std::fs::write(nodes_path(&root), "{broken").unwrap();
        assert!(load_nodes(&root).is_err(), "a broken file is reported");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_body_parses_honestly() {
        let s = parse_status("omo", r#"{"hostname":"omo","tasks":["t1",{"id":"t2"}]}"#);
        assert!(s.is_live());
        assert_eq!(s.hostname.as_deref(), Some("omo"));
        assert_eq!(s.tasks, vec!["t1".to_string(), "t2".to_string()]);
        let plain = parse_status("omo", "ok");
        assert!(
            plain.is_live(),
            "a non-JSON body still means the node answered"
        );
        assert!(plain.tasks.is_empty());
    }

    #[test]
    fn probe_reads_a_live_node() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"hostname":"fake-aion","tasks":["t-1"]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let node = AionNode {
            id: "fake".into(),
            host: "127.0.0.1".into(),
            port,
            token: String::new(),
        };
        let status = probe(&node);
        assert!(
            status.is_live(),
            "probe must read a live node: {}",
            status.state
        );
        assert_eq!(status.hostname.as_deref(), Some("fake-aion"));
        assert_eq!(status.tasks, vec!["t-1".to_string()]);
        let _ = server.join();
    }

    #[test]
    fn unreachable_node_is_a_state_not_a_panic() {
        // Port 1 on loopback: nothing listens, so the probe must return a state.
        let node = AionNode {
            id: "ghost".into(),
            host: "127.0.0.1".into(),
            port: 1,
            token: String::new(),
        };
        let s = probe(&node);
        assert!(!s.is_live());
        assert!(!s.state.is_empty());
    }
}
