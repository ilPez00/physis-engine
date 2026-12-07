use physis_store::StorePaths;
use std::env;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

fn main() {
    let dir = env::args().nth(1).expect("missing dir argument");
    let n: u64 = env::args()
        .nth(2)
        .expect("missing n argument")
        .parse()
        .expect("n must be u64");

    let paths = StorePaths::for_tree(Path::new(&dir));
    let obs_path = paths.observations();

    // This example writes a synthetic log. It used to do so whenever the line
    // count did not match, which silently destroyed a real 565 MB store when a
    // stale `n` was passed. Refuse instead: an existing file this example did
    // not write is somebody's world, and deleting it is a decision, not a
    // benchmark side effect.
    let existing = fs::read_to_string(&obs_path).unwrap_or_default();
    let existing_lines = existing.lines().filter(|l| !l.trim().is_empty()).count() as u64;
    let ours = existing
        .lines()
        .next()
        .is_some_and(|l| l.contains("\"produced_by\":\"load_curve\""));
    if obs_path.exists() && !(ours && existing_lines == n) {
        eprintln!(
            "refusing to overwrite {} ({} lines, synthetic={}) with a {}-line synthetic log; \
             delete it yourself if that is really what you want",
            obs_path.display(),
            existing_lines,
            ours,
            n
        );
        std::process::exit(2);
    }
    let reuse = obs_path.exists();

    if !reuse {
        fs::create_dir_all(obs_path.parent().unwrap_or(Path::new(&dir)))
            .expect("failed to create dir");
        let f = fs::File::create(&obs_path).expect("failed to create observations file");
        let mut writer = BufWriter::new(f);
        for i in 1..=n {
            let body = "x".repeat(120);
            writer.write_all(format!(
                "{{\"seq\":{},\"at\":\"2026-10-23T00:00:00Z\",\"source\":\"rust\",\"subject\":\"synth:{}\",\"body\":\"{}\",\"produced_by\":\"load_curve\"}}\n",
                i, i, body
            ).as_bytes()).expect("failed to write line");
        }
        writer.flush().expect("failed to flush writer");
    }

    let t0 = Instant::now();
    let (obs, torn) = physis_store::load_observations(&obs_path);
    let ms = t0.elapsed().as_millis();

    if obs.len() != n as usize {
        eprintln!("error: expected {} observations, got {}", n, obs.len());
        std::process::exit(1);
    }

    let rss_kb = {
        let c = fs::read_to_string("/proc/self/status").unwrap_or_default();
        c.lines()
            .find(|l| l.starts_with("VmHWM:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("0")
            .parse()
            .unwrap_or(0)
    };

    let file_len = fs::metadata(&obs_path)
        .expect("failed to read metadata")
        .len();
    println!(
        "n={} lines={} bytes={} torn={} load_ms={} rss_kb={}",
        n,
        obs.len(),
        file_len,
        torn,
        ms,
        rss_kb
    );
}
