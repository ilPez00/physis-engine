pub struct Timer;
impl Timer { pub fn start(ms: u64) -> Self { let _ = ms; Timer } pub fn expired(&self) -> bool { false } }
