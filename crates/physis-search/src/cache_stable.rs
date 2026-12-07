//! Cache-stable prompt prefixes for provider prompt caches.
//!
//! DeepSeek's on-disk context cache only hits when a later request fully
//! matches a persisted prefix unit, so a change anywhere before the new turn
//! re-prefills everything after it. The context compiler emits packet lines in
//! *relevance* order, and relevance can move while the same objects stay
//! selected — so a raw `assembled` packet is not a stable prefix.
//!
//! This module re-renders the same lines in canonical id order and splits the
//! prompt into three zones:
//!
//! ```text
//! stable header   phy/1 + world revision + session   (never rewritten)
//! history         packet lines + model/user turns    (append only)
//! volatile        clock + query                      (strictly last)
//! ```
//!
//! [`SessionPrefix::next_prompt`] returns the prompt and *commits* its volatile
//! bytes into history, so the next call returns a byte-prefix extension of the
//! previous prompt. That is the property the provider cache needs; no caller
//! can accidentally put a clock or a reordered packet in front of it.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use crate::context::CompiledContext;

/// One conversation's cacheable prefix.
#[derive(Debug, Clone)]
pub struct SessionPrefix {
    stable: String,
    history: String,
    /// Exact packet lines already committed, for idempotent re-pushes.
    seen: BTreeSet<String>,
    /// Most recent `@world` marker, so a repeat position is not re-appended.
    last_world: Option<String>,
}

/// Byte accounting for the zones of one prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixStats {
    pub stable_bytes: usize,
    pub history_bytes: usize,
    pub prefix_bytes: usize,
}

impl SessionPrefix {
    /// Start a prefix lineage. `world` is the snapshot revision (or any stable
    /// content address of the world); `session` scopes one conversation.
    /// Both are part of the stable header, so either changing starts a new
    /// lineage rather than reusing a stale one.
    pub fn new(world: &str, session: &str) -> Self {
        let stable = format!("phy/1\nworld:{world}\nsession:{session}\n");
        Self {
            stable,
            history: String::new(),
            seen: BTreeSet::new(),
            last_world: None,
        }
    }

    /// Reopen a persisted lineage: `history` is the exact bytes previously
    /// committed by `push_lines`, `extend_raw` and `next_prompt`. Every line
    /// of it counts as seen, so re-pushing identical bytes stays a no-op.
    pub fn restore(world: &str, session: &str, history: &str) -> Self {
        let mut sp = Self::new(world, session);
        sp.seen = history
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        sp.last_world = history
            .lines()
            .filter_map(|l| l.strip_prefix("@world "))
            .next_back()
            .map(str::to_string);
        sp.history = history.to_string();
        sp
    }

    /// The committed bytes exactly as persisted (stable header excluded).
    pub fn history(&self) -> &str {
        &self.history
    }

    /// Append the selected objects of a compiled packet, in canonical id
    /// order. Relevance order is deliberately discarded: the same selected
    /// set must always render the same bytes, or the prefix is not cacheable.
    /// Re-pushing a line already committed is a no-op.
    pub fn push_packet(&mut self, cc: &CompiledContext) -> usize {
        let mut lines: Vec<String> = cc
            .candidates
            .iter()
            .filter(|c| c.selected)
            .map(|c| format!("[{}] {}: {}", c.kind, c.id, c.label))
            .collect();
        self.push_lines(lines.drain(..))
    }

    /// Append pre-rendered lines (packet lines, or caller-supplied ones), sorted
    /// and deduplicated. Returns how many lines were newly committed.
    pub fn push_lines<I: IntoIterator<Item = String>>(&mut self, lines: I) -> usize {
        let mut fresh: BTreeSet<String> = BTreeSet::new();
        for line in lines {
            if !self.seen.contains(&line) {
                fresh.insert(line);
            }
        }
        if fresh.is_empty() {
            return 0;
        }
        for line in &fresh {
            self.seen.insert(line.clone());
            self.history.push_str(line);
            self.history.push('\n');
        }
        fresh.len()
    }

    /// Append a world-position marker only when it differs from the last one
    /// committed. Append-only like everything else: a moved world extends the
    /// prefix, it never rewrites it. Returns whether the position changed.
    pub fn note_world(&mut self, pos: &str) -> bool {
        if self.last_world.as_deref() == Some(pos) {
            return false;
        }
        self.last_world = Some(pos.to_string());
        self.history.push_str("@world ");
        self.history.push_str(pos);
        self.history.push('\n');
        true
    }

    /// The last world position committed by [`SessionPrefix::note_world`].
    pub fn last_world(&self) -> Option<&str> {
        self.last_world.as_deref()
    }

    /// Append a model or user turn verbatim. The text becomes part of the
    /// cacheable prefix for every later turn, so it must be what was actually
    /// sent or received — never a re-rendering of it.
    pub fn extend_raw(&mut self, text: &str) {
        self.history.push_str(text);
        if !text.ends_with('\n') {
            self.history.push('\n');
        }
    }

    /// The cacheable bytes: stable header followed by committed history.
    /// Contains no clock, no query, and no content from the current turn.
    pub fn prefix_string(&self) -> String {
        let mut out = String::with_capacity(self.stable.len() + self.history.len());
        out.push_str(&self.stable);
        out.push_str(&self.history);
        out
    }

    /// The volatile suffix of one turn: the clock and the query. Public so a
    /// caller can account for it separately from the cacheable prefix.
    pub fn turn_suffix(now: &str, query: &str) -> String {
        format!("--- turn ---\nat:{now}\nquery:{query}\n")
    }

    /// The full prompt for this turn: cacheable prefix, then the volatile
    /// suffix (clock + query). The volatile bytes are committed to history so
    /// the next call starts with exactly this prompt.
    pub fn next_prompt(&mut self, now: &str, query: &str) -> String {
        let volatile = Self::turn_suffix(now, query);
        let mut out = self.prefix_string();
        out.push_str(&volatile);
        self.history.push_str(&volatile);
        out
    }

    /// Content address of the cacheable prefix. Equal hashes mean a later
    /// request can reuse the same provider cache unit.
    pub fn prefix_hash(&self) -> String {
        short_hex(&self.prefix_string())
    }

    /// Prefix lineage: changes only when the stable header changes (world
    /// revision or session), not when content is appended.
    pub fn generation(&self) -> String {
        short_hex(&self.stable)
    }

    pub fn stats(&self) -> PrefixStats {
        PrefixStats {
            stable_bytes: self.stable.len(),
            history_bytes: self.history.len(),
            prefix_bytes: self.stable.len() + self.history.len(),
        }
    }
}

fn short_hex(bytes: &str) -> String {
    let mut h = Sha256::new();
    h.update(bytes.as_bytes());
    let d = h.finalize();
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn later_prompt_extends_the_previous_prompt_byte_for_byte() {
        let mut p = SessionPrefix::new("rev-1", "s1");
        p.push_lines(lines(&["[symbol] b: bee", "[symbol] a: aye"]));
        let t0 = p.next_prompt("10:00", "first question");
        p.extend_raw("first answer");
        p.push_lines(lines(&["[symbol] c: cee"]));
        let t1 = p.next_prompt("10:01", "second question");
        assert!(
            t1.starts_with(&t0),
            "turn 2 must be a byte-prefix extension of turn 1:\n{t0}\n---\n{t1}"
        );
    }

    #[test]
    fn packet_order_does_not_change_the_prefix() {
        let mut a = SessionPrefix::new("rev-1", "s1");
        let mut b = SessionPrefix::new("rev-1", "s1");
        a.push_lines(lines(&["[symbol] a: aye", "[symbol] b: bee"]));
        b.push_lines(lines(&["[symbol] b: bee", "[symbol] a: aye"]));
        assert_eq!(a.prefix_hash(), b.prefix_hash());
        assert_eq!(a.prefix_string(), b.prefix_string());
    }

    #[test]
    fn repushing_the_same_lines_is_idempotent() {
        let mut p = SessionPrefix::new("rev-1", "s1");
        assert_eq!(p.push_lines(lines(&["x", "y"])), 2);
        let before = p.prefix_hash();
        assert_eq!(p.push_lines(lines(&["y", "x"])), 0);
        assert_eq!(p.prefix_hash(), before);
    }

    #[test]
    fn volatile_content_never_precedes_committed_history() {
        let mut p = SessionPrefix::new("rev-1", "s1");
        p.push_lines(lines(&["[symbol] a: aye"]));
        p.next_prompt("SECRET-CLOCK", "SECRET-QUERY");
        // A fresh, uncommitted prompt has no volatile content in its prefix.
        let fresh = SessionPrefix::new("rev-1", "s1");
        assert!(!fresh.prefix_string().contains("SECRET"));
        // After commit it is history, and therefore stable for later turns.
        assert!(p.prefix_string().contains("at:SECRET-CLOCK"));
    }

    #[test]
    fn generation_tracks_the_world_not_the_content() {
        let mut a = SessionPrefix::new("rev-1", "s1");
        let g = a.generation();
        a.push_lines(lines(&["[symbol] a: aye"]));
        assert_eq!(a.generation(), g, "content must not start a new lineage");
        let b = SessionPrefix::new("rev-2", "s1");
        assert_ne!(a.generation(), b.generation());
        let c = SessionPrefix::new("rev-1", "s2");
        assert_ne!(a.generation(), c.generation());
    }

    /// Structural throughput claim, measured without a provider: in a loop
    /// where each turn adds content, how much of each prompt is prefix shared
    /// with the previous one? This is the share a prefix cache can reuse; it
    /// is an accounting figure, not a provider hit rate (only the provider's
    /// usage fields can report that).
    fn shares_over_turns(frame_lines: &[String], turns: usize) -> Vec<f32> {
        let mut p = SessionPrefix::new("rev-1", "s1");
        p.push_lines(frame_lines.iter().cloned());
        let mut prev = p.next_prompt("t0", "start");
        let mut shares = Vec::new();
        for turn in 1..=turns {
            p.extend_raw(&format!("answer {turn}: did the thing"));
            p.push_lines(lines(&[&format!("[symbol] fact{}: new evidence", turn)]));
            let prompt = p.next_prompt(&format!("t{turn}"), &format!("question {turn}"));
            let shared = prompt
                .bytes()
                .zip(prev.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            shares.push(shared as f32 / prompt.len() as f32);
            prev = prompt;
        }
        shares
    }

    #[test]
    fn restore_reproduces_the_same_prefix_and_stays_idempotent() {
        let mut p = SessionPrefix::new("rev-1", "s1");
        p.push_lines(lines(&["[symbol] a: aye"]));
        p.next_prompt("t0", "q0");
        let history = p.history().to_string();
        let hash = p.prefix_hash();
        let mut r = SessionPrefix::restore("rev-1", "s1", &history);
        assert_eq!(r.prefix_hash(), hash);
        assert_eq!(r.push_lines(lines(&["[symbol] a: aye"])), 0);
        assert_eq!(r.prefix_hash(), hash);
    }

    #[test]
    fn with_a_realistic_world_frame_most_of_every_prompt_is_reused() {
        // A ~4 KB stable world frame is the normal case: the compiler selects
        // a full bounded packet, not one line.
        let frame: Vec<String> = (0..60)
            .map(|i| format!("[symbol] crate{i}::item: a world fact of ordinary length"))
            .collect();
        let shares = shares_over_turns(&frame, 10);
        let min = shares.iter().cloned().fold(1.0f32, f32::min);
        assert!(
            min >= 0.90,
            "a large stable frame must keep every turn >=90% prefix-shared; shares={shares:?}"
        );
        assert!(
            shares.last().copied().unwrap() > 0.97,
            "later turns amortize better; shares={shares:?}"
        );
    }

    #[test]
    fn with_no_frame_prefix_share_grows_monotonically() {
        // Degenerate case: a one-line frame. The share rises towards 1 as
        // history dominates; it is not 90% on turn one and the test says so
        // instead of pretending otherwise.
        let shares = shares_over_turns(&lines(&["[symbol] base: stable world fact"]), 10);
        assert!(
            shares.windows(2).all(|w| w[1] >= w[0]),
            "shares must never regress; shares={shares:?}"
        );
        assert!(shares.last().copied().unwrap() >= 0.90, "shares={shares:?}");
    }
}
