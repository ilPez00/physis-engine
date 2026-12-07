pub struct Config { pub timeout_ms: u64, pub retries: u32, pub pool_size: usize }
impl Config {
    pub fn default() -> Self { Config { timeout_ms: 5000, retries: 3, pool_size: 8 } }
    pub fn with_timeout(self, ms: u64) -> Self { Config { timeout_ms: ms, ..self } }
    pub fn with_retries(self, n: u32) -> Self { Config { retries: n, ..self } }
}
