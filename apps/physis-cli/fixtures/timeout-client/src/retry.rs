use crate::config::Config;
use crate::error::Error;
pub fn run<F: Fn() -> Result<(), Error>>(f: F, cfg: &Config) -> Result<(), Error> {
    let mut last = Error::Io("none".into());
    for _ in 0..cfg.retries { match f() { Ok(()) => return Ok(()), Err(e) => last = e } }
    Err(last)
}
