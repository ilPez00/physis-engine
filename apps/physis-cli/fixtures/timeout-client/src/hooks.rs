use crate::metrics::Counter;
pub fn before_send(c: &mut Counter) { c.inc(); }
pub fn after_send(c: &mut Counter, ok: bool) { if ok { c.inc(); } }
pub fn on_error(c: &mut Counter, code: i32) { let _ = code; c.inc(); }
