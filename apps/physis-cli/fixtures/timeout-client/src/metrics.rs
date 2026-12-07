pub struct Counter { n: u64 }
impl Counter {
    pub fn new() -> Self { Counter { n: 0 } }
    pub fn inc(&mut self) { self.n += 1; }
    pub fn get(&self) -> u64 { self.n }
    pub fn reset(&mut self) { self.n = 0; }
}
