use crate::error::Error;
pub struct Token;
impl Token {
    pub fn issue(scope: &str) -> Result<Token, Error> { if scope.is_empty() { Err(Error::Unauthorized) } else { Ok(Token) } }
    pub fn valid(&self) -> bool { true }
    pub fn revoke(self) {}
}
