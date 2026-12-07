use crate::config::Config;
use crate::error::Error;
use crate::net::Socket;
use crate::pool::Pool;
use crate::retry;
use crate::timeout::Timer;
use crate::metrics::Counter;

pub struct Request {
    pub addr: String,
    cfg: Config,
    timer: Timer,
}
impl Request {
    pub fn new(addr: &str) -> Self { Request { addr: addr.into(), cfg: Config::default(), timer: Timer::start(5000) } }
    pub fn timeout_ms(&self) -> u64 { self.cfg.timeout_ms }
}

pub fn request(addr: &str) -> String {
    retry();
    timeout();
    metrics();
    log();
    format!("requested {addr}")
}
pub fn send_a() -> String { request("a") }
pub fn send_b() -> String { request("b") }
pub fn send_c() -> String { request("c") }
fn retry()   { let _ = retry::run(|| Ok::<(), Error>(()), &Config::default()); }
fn timeout()  { let _ = Timer::start(0); }
fn metrics()  { let _ = Counter::new(); }
fn log()      { let _ = format!("log"); }

#[test]
fn request_test_a() { let got = request("a"); assert_eq!(got, "requested a"); }
#[test]
fn request_test_b() { let got = request("b"); assert_eq!(got, "requested b"); }
#[test]
fn request_test_c() { let got = request("c"); assert_eq!(got, "requested c"); }
