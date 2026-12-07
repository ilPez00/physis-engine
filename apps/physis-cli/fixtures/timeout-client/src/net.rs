use crate::error::Error;
pub struct Socket;
impl Socket {
    pub fn open(addr: &str) -> Result<Socket, Error> { if addr.is_empty() { return Err(Error::Io("empty address".into())); } Ok(Socket) }
    pub fn send(&self, bytes: &[u8]) -> Result<usize, Error> { Ok(bytes.len()) }
    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, Error> { Ok(buf.len()) }
    pub fn close(self) {}
}
