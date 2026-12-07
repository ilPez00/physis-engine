//! Library surface of the physis CLI: the pieces other tests and tools
//! reuse without shelling out to the binary.

pub mod biography;
pub mod cmd_declare;
pub mod cmd_flow;
pub mod dig;
pub mod export_relate;
pub mod loop_model;

use physis_runtime::Runtime;

/// Gather the world facts `dig` joins on: the last `fs` row for the path
/// (its sequence and recorded byte size) and the tombstone, if the file is
/// gone. Respects nothing else — the caller applies `--at` by pre-filtering
/// or by loading an as-of world.
pub fn dig_world_fact(rt: &Runtime, rel: &str) -> dig::WorldFact {
    let fs_row = rt
        .snap
        .observations
        .iter()
        .rev()
        .find(|o| o.source.0 == "fs" && o.subject == format!("file:{rel}"));
    let tombstone = rt
        .snap
        .observations
        .iter()
        .rev()
        .find(|o| o.source.0 == "fs" && o.subject == format!("removed:file:{rel}"));
    dig::WorldFact {
        last_seen_seq: fs_row.map(|o| o.seq),
        size: fs_row.and_then(|o| {
            o.body
                .split_whitespace()
                .find_map(|tok| tok.strip_prefix("bytes:"))
                .and_then(|n| n.parse::<u64>().ok())
        }),
        tombstone_seq: tombstone.map(|o| o.seq),
    }
}
