#[derive(Debug)]
pub enum Error { Timeout, Io(String), RetryExhausted, Unauthorized }
impl Error {
    pub fn is_retryable(&self) -> bool { matches!(self, Error::Timeout | Error::Io(_)) }
    pub fn describe(&self) -> &'static str { match self { Error::Timeout => "deadline exceeded", Error::Unauthorized => "unauthorized", _ => "error" } }
    pub fn code(&self) -> i32 { match self { Error::Timeout => 408, Error::Unauthorized => 401, _ => 500 } }
}
