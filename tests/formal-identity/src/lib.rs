pub fn baseline(x: u8) -> u8 { x.wrapping_add(0) }
pub fn candidate(x: u8) -> u8 { x }
pub fn invalid(x: u8) -> u8 { x.wrapping_add(1) }
