//! Receipts: one row per mutating command the GUI ran, newest first.
//!
//! The GUI's claim is "every action leaves a receipt". The authoritative
//! receipt is the observation log; this pane is the *surface* that shows the
//! commands this window issued, with the revision they ran against, so a user
//! can see what they did without opening the log. It never invents rows: a
//! command that does not mutate the world does not push one.

use std::collections::VecDeque;
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub action: String,
    pub detail: String,
    pub revision: Option<String>,
    pub at: SystemTime,
}

#[derive(Debug, Clone)]
pub struct Receipts {
    rows: VecDeque<Receipt>,
    cap: usize,
}

impl Default for Receipts {
    fn default() -> Self {
        Self::new(100)
    }
}

impl Receipts {
    pub fn new(cap: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    pub fn push(
        &mut self,
        action: impl Into<String>,
        detail: impl Into<String>,
        revision: Option<String>,
    ) {
        self.rows.push_front(Receipt {
            action: action.into(),
            detail: detail.into(),
            revision,
            at: SystemTime::now(),
        });
        while self.rows.len() > self.cap {
            self.rows.pop_back();
        }
    }

    pub fn rows(&self) -> impl Iterator<Item = &Receipt> {
        self.rows.iter()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

impl Receipt {
    /// Human age, capped so a stale receipt does not read as ancient history.
    pub fn age(&self, now: SystemTime) -> String {
        match now.duration_since(self.at) {
            Ok(d) => {
                let s = d.as_secs();
                if s < 60 {
                    format!("{s}s")
                } else if s < 3600 {
                    format!("{}m", s / 60)
                } else {
                    format!("{}h", s / 3600)
                }
            }
            Err(_) => "now".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_and_capped() {
        let mut r = Receipts::new(2);
        r.push("observe", "1", Some("a".into()));
        r.push("host", "2", None);
        r.push("write", "3", Some("b".into()));
        let rows: Vec<&str> = r.rows().map(|x| x.action.as_str()).collect();
        assert_eq!(rows, vec!["write", "host"]); // oldest fell off
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn age_is_bounded_text() {
        let mut r = Receipts::new(4);
        r.push("observe", "", None);
        let now = SystemTime::now();
        let a = r.rows().next().map(|x| x.age(now)).unwrap_or_default();
        assert!(a.ends_with('s') || a == "now");
    }
}
