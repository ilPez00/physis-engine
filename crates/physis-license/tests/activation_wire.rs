//! Wire-level test for the Lemon Squeezy activation path.
//!
//! `tests/lemon.rs` mocks the `HttpPost` seam, which proves the parsing and the
//! id checks but proves nothing about the transport: the real `ureq` call, a real
//! socket, real status codes, real headers and a real body were never exercised.
//! That is why "activate is UNVERIFIED" was the honest label.
//!
//! This file removes the mock. It starts a real HTTP server on a real port, and
//! the backend talks to it over a real socket through the real `UreqHttp`. The
//! only substitution is the URL, which `RehomingHttp` rewrites from the
//! hardcoded production constant to the local server — the production constant
//! itself is asserted, so this test cannot quietly start passing against a
//! different endpoint.
//!
//! What this does NOT prove: that Lemon Squeezy's real API returns these bodies.
//! A local server can only prove our side of the conversation.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use physis_license::backend::{LemonSqueezyBackend, LicenseBackend, LsConfig};
use physis_license::{HttpPost, UreqHttp};

/// The production endpoint must stay what it is; if someone repoints the
/// activation URL, this fails loudly instead of testing a moved target.
const REAL_ACTIVATE_URL: &str = "https://api.lemonsqueezy.com/v1/licenses/activate";

/// A real HTTP server on a real port. Reads the request, replies with `status`
/// and `body`. Records what it received so the test can assert on the wire.
struct FakeServer {
    port: u16,
    seen_body: std::sync::Arc<std::sync::Mutex<String>>,
    seen_path: std::sync::Arc<std::sync::Mutex<String>>,
    seen_content_type: std::sync::Arc<std::sync::Mutex<String>>,
}

impl FakeServer {
    fn start(status: u16, body: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();

        let seen_body = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_path = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_ct = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

        // One accept loop, recording all three fields. Threads outlive the test;
        // each test gets its own ephemeral port so a late write cannot cross-talk.
        {
            let seen_body = seen_body.clone();
            let seen_path = seen_path.clone();
            let seen_ct = seen_ct.clone();
            let body = body.to_owned();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { continue };
                    let (got_body, path, ct) = read_request(&mut s);
                    *seen_body.lock().expect("body lock") = got_body;
                    *seen_path.lock().expect("path lock") = path;
                    *seen_ct.lock().expect("ct lock") = ct;
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                }
            });
        }

        Self {
            port,
            seen_body,
            seen_path,
            seen_content_type: seen_ct,
        }
    }

    fn wait_for_request(&self) {
        // The request is written before the response, so once a body is recorded
        // the assertion cannot race the server thread.
        for _ in 0..200 {
            if !self.seen_body.lock().expect("body lock").is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Read one HTTP request off the socket and pull out body, path and content-type.
fn read_request(s: &mut TcpStream) -> (String, String, String) {
    let mut reader = BufReader::new(s.try_clone().expect("clone stream"));

    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .expect("read request line");
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_owned();

    let mut content_type = String::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).expect("read header") == 0 {
            break;
        }
        let t = line.trim_end();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-type") {
                content_type = v.trim().to_owned();
            }
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).expect("read body");
    }
    (
        String::from_utf8_lossy(&body).to_string(),
        path,
        content_type,
    )
}

/// Redirects the hardcoded production URL to the local fake, keeping the real
/// transport. Nothing else is substituted — this is ureq over a real socket.
struct RehomingHttp {
    port: u16,
}

impl HttpPost for RehomingHttp {
    fn post_json(
        &self,
        url: &str,
        body: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), String> {
        assert_eq!(
            url, REAL_ACTIVATE_URL,
            "activation must still target the production endpoint; this test rewrites \
             that exact URL, so a moved target must fail the test rather than pass it"
        );
        UreqHttp.post_json(
            &format!("http://127.0.0.1:{}{}", self.port, "/v1/licenses/activate"),
            body,
            headers,
        )
    }
}

fn backend(port: u16) -> LemonSqueezyBackend {
    LemonSqueezyBackend {
        http: Box::new(RehomingHttp { port }),
        config: LsConfig {
            product_id: 1,
            store_id: 1,
            variant_id: None,
        },
    }
}

fn ls_body(
    product_id: u64,
    store_id: u64,
    activated: bool,
    status: &str,
    usage: u64,
    limit: u64,
) -> String {
    serde_json::json!({
        "activated": activated,
        "error": if activated { serde_json::Value::Null } else { serde_json::json!("The license key is invalid.") },
        "license_key": { "status": status, "activation_usage": usage, "activation_limit": limit },
        "meta": { "product_id": product_id, "store_id": store_id, "variant_id": 2 },
    })
    .to_string()
}

#[test]
fn the_production_activate_url_is_still_lemonsqueezy() {
    // Guards the rewrite assumption in RehomingHttp itself.
    assert_eq!(physis_license::backend::LS_ACTIVATE_URL, REAL_ACTIVATE_URL);
}

#[test]
fn activation_succeeds_over_a_real_socket() {
    let body = ls_body(1, 1, true, "active", 1, 10);
    let srv = FakeServer::start(200, &body);

    let lic = backend(srv.port)
        .activate("real-key-abcd")
        .expect("activation should succeed");

    assert_eq!(lic.source, physis_license::LicenseSource::LemonSqueezy);
    assert!(lic.entitlement.perpetual);
    assert_eq!(lic.entitlement.major_version, physis_license::MAJOR_VERSION);

    // What actually went over the wire.
    srv.wait_for_request();
    let sent = srv.seen_body.lock().expect("body lock").clone();
    let v: serde_json::Value = serde_json::from_str(&sent).expect("request body is JSON");
    assert_eq!(
        v["license_key"], "real-key-abcd",
        "the trimmed key must be sent"
    );
    assert!(
        v["instance_name"].as_str().expect("instance_name").len() > 3,
        "a machine fingerprint must be sent so the provider can count activations"
    );
    assert_eq!(
        srv.seen_path.lock().expect("path lock").clone(),
        "/v1/licenses/activate"
    );
    assert!(
        srv.seen_content_type
            .lock()
            .expect("ct lock")
            .contains("application/json"),
        "ureq must set the JSON content type"
    );
}

#[test]
fn a_key_for_another_product_is_refused_over_a_real_socket() {
    // The critical security property: a valid response for someone else's product
    // must not unlock Physis. This now runs through the real transport.
    let srv = FakeServer::start(200, &ls_body(999, 999, true, "active", 1, 10));

    let err = backend(srv.port)
        .activate("someone-elses-key")
        .expect_err("must refuse");
    assert!(err.contains("different product"), "unhelpful error: {err}");
}

#[test]
fn a_not_found_status_surfaces_as_a_key_error_not_a_parse_error() {
    let srv = FakeServer::start(404, r#"{"errors":{"detail":"Not found"}}"#);

    let err = backend(srv.port)
        .activate("nope")
        .expect_err("404 must fail");
    assert!(err.contains("not found"), "unhelpful error: {err}");
    assert!(
        !err.contains("malformed"),
        "a 404 is not a parse failure: {err}"
    );
}

#[test]
fn an_already_activated_limit_is_read_from_the_wire() {
    let srv = FakeServer::start(200, &ls_body(1, 1, true, "active", 10, 10));

    let lic = backend(srv.port)
        .activate("at-the-limit")
        .expect("still activates");
    let act = lic.activation.expect("activation recorded");
    assert_eq!(act.activation_usage, 10);
    assert_eq!(act.activation_limit, 10);
    assert!(
        act.last_validated_at.is_some(),
        "activation must be timestamped"
    );
}

#[test]
fn a_disabled_license_is_refused() {
    let srv = FakeServer::start(200, &ls_body(1, 1, true, "disabled", 1, 10));

    let err = backend(srv.port)
        .activate("disabled-key")
        .expect_err("must refuse");
    assert!(err.contains("disabled"), "unhelpful error: {err}");
}

#[test]
fn a_non_json_body_from_the_provider_is_a_clean_error() {
    // An HTML error page from a proxy must not be reported as a licence problem.
    let srv = FakeServer::start(200, "<html>502 Bad Gateway</html>");

    let err = backend(srv.port).activate("key").expect_err("must fail");
    assert!(err.contains("malformed"), "unhelpful error: {err}");
}

#[test]
fn a_dead_port_reports_a_transport_error_not_a_panic() {
    // Bind then drop, so the port is almost certainly closed.
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };

    let err = backend(port)
        .activate("key")
        .expect_err("unreachable host must fail");
    assert!(
        !err.is_empty(),
        "an error message is required for the CLI to print"
    );
}
