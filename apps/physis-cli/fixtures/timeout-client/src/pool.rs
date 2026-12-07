use crate::net::Socket;
pub struct Pool { sockets: Vec<Socket> }
impl Pool {
    pub fn new(size: usize) -> Self { Pool { sockets: Vec::with_capacity(size) } }
    pub fn acquire(&mut self) -> Option<Socket> { self.sockets.pop() }
    pub fn release(&mut self, s: Socket) { self.sockets.push(s); }
    pub fn len(&self) -> usize { self.sockets.len() }
}
