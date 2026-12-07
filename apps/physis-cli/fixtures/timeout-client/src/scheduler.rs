use crate::net::Socket;
pub struct Job { id: u64 }
impl Job {
    pub fn schedule(id: u64, sock: Socket) -> Job { let _ = sock; Job { id } }
    pub fn run(&self) -> bool { true }
    pub fn cancel(&mut self) { self.id = 0; }
}
