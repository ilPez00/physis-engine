//! Self-update for the shipped binaries.
//!
//! Policy, in order of importance:
//!   1. `physis serve` never checks: it speaks a protocol on stdin/stdout and a
//!      prompt or a stalled request would corrupt it.
//!   2. Non-interactive invocations never prompt and never block. The check is
//!      skipped when stdin is not a terminal, so scripts, MCP clients and CI are
//!      untouched.
//!   3. Interactive launches ask at most once a day (a small cache under
//!      `$XDG_CACHE_HOME/physis`), and the answer is always the user's.
//!   4. Every byte is verified: the download must match the sha256 published in
//!      `SHA256SUMS.txt` before the binary is replaced, and the previous binary
//!      is kept as `<name>.backup-<sha8>`.
//!
//! The manifest is the same file the site serves and the release ritual already
//! updates, so there is no second source of truth to drift.
//!
//! Testing hooks (documented, not for production): `PHYSIS_UPDATE_MANIFEST`
//! points at a file instead of the URL, and `update --target <path>` installs to
//! that path instead of the running executable.

use physis_config::env::{self, Env};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANIFEST_URL: &str = "https://praxisweb.xyz/downloads/SHA256SUMS.txt";
const DOWNLOADS: &str = "https://praxisweb.xyz/downloads";
const CHECK_TTL_SECS: u64 = 24 * 60 * 60;
const SUFFIX: &str = "-linux-x86_64.tar.gz";

/// One published Linux release of the CLI bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn numeric(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

/// `(numeric components, has a pre-release suffix)` — `1.8.4-rc1` carries a
/// suffix, `1.8.4` does not.
fn split_version(v: &str) -> (Vec<u64>, bool) {
    let end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let (num, rest) = v.split_at(end);
    (numeric(num), !rest.is_empty())
}

/// True when `a` is a newer release than `b`. Numeric components decide first
/// (missing components count as zero); a pre-release suffix only breaks a tie,
/// where the release beats the pre-release.
pub fn version_gt(a: &str, b: &str) -> bool {
    let (mut x, x_pre) = split_version(a);
    let (mut y, y_pre) = split_version(b);
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    match x.cmp(&y) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !x_pre && y_pre,
    }
}

/// Pick the newest `physis-<ver>-linux-x86_64.tar.gz` entry. Windows and
/// `physis-context-*` archives are deliberately ignored: this updater replaces
/// the running Linux binary and nothing else.
pub fn parse_manifest(text: &str) -> Option<Release> {
    let mut best: Option<Release> = None;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(hash), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Some(ver) = name
            .strip_prefix("physis-")
            .and_then(|r| r.strip_suffix(SUFFIX))
        else {
            continue;
        };
        if !ver.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        if best.as_ref().is_none_or(|b| version_gt(ver, &b.version)) {
            best = Some(Release {
                version: ver.to_string(),
                url: format!("{DOWNLOADS}/{name}"),
                sha256: hash.to_string(),
            });
        }
    }
    best
}

fn cache_path() -> PathBuf {
    let base = env::system()
        .get_raw("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            env::system()
                .get_raw("HOME")
                .map(|h| PathBuf::from(h).join(".cache"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("physis").join("update-check.txt")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_cache() -> Option<(String, u64)> {
    let body = std::fs::read_to_string(cache_path()).ok()?;
    let mut parts = body.split_whitespace();
    let ver = parts.next()?.to_string();
    let at: u64 = parts.next()?.parse().ok()?;
    Some((ver, at))
}

fn write_cache(version: &str) {
    let path = cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, format!("{version} {}\n", now_secs()));
}

fn cache_is_fresh(at: u64) -> bool {
    now_secs().saturating_sub(at) < CHECK_TTL_SECS
}

fn manifest_source() -> String {
    env::system().get_or("PHYSIS_UPDATE_MANIFEST", MANIFEST_URL)
}

fn read_manifest() -> anyhow::Result<String> {
    let src = manifest_source();
    if src.starts_with("http://") || src.starts_with("https://") {
        let agent = ureq::builder().timeout(Duration::from_secs(8)).build();
        Ok(agent.get(&src).call()?.into_string()?)
    } else {
        Ok(std::fs::read_to_string(&src)?)
    }
}

fn fetch_bytes(url: &str) -> anyhow::Result<Vec<u8>> {
    if url.starts_with("http://") || url.starts_with("https://") {
        let agent = ureq::builder().timeout(Duration::from_secs(120)).build();
        let mut buf = Vec::new();
        agent.get(url).call()?.into_reader().read_to_end(&mut buf)?;
        Ok(buf)
    } else {
        // Local path: only reachable through the documented test hook where the
        // manifest itself is a local file.
        Ok(std::fs::read(url)?)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

/// Replace `target` with the extracted binary, keeping a checksum-named backup.
fn install_to(rel: &Release, target: &Path) -> anyhow::Result<PathBuf> {
    let tmp = std::env::temp_dir().join(format!("physis-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;

    let bytes = fetch_bytes(&rel.url)?;
    let got = sha256_hex(&bytes);
    if got != rel.sha256 {
        anyhow::bail!(
            "checksum mismatch for {}: manifest {}, download {}",
            rel.url,
            rel.sha256,
            got
        );
    }
    let archive = tmp.join("release.tar.gz");
    std::fs::write(&archive, &bytes)?;

    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&tmp)
        .status()?;
    if !status.success() {
        anyhow::bail!("tar failed on the downloaded archive");
    }

    // Layout: <dir>/physis (the bundle root is version-named).
    let mut found: Option<PathBuf> = None;
    for entry in std::fs::read_dir(&tmp)? {
        let p = entry?.path();
        if p.is_dir() {
            let candidate = p.join("physis");
            if candidate.is_file() {
                found = Some(candidate);
                break;
            }
        }
    }
    let new_bin = found.ok_or_else(|| anyhow::anyhow!("archive has no physis binary"))?;

    let backup = target.with_file_name(format!(
        "{}.backup-{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("physis"),
        &got[..8]
    ));
    if target.exists() && !backup.exists() {
        std::fs::copy(target, &backup)?;
    }
    let staged = target.with_file_name(format!(
        "{}.new-{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("physis"),
        std::process::id()
    ));
    std::fs::copy(&new_bin, &staged)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&staged, target)?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(backup)
}

fn running_binary() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(std::fs::canonicalize(&exe).unwrap_or(exe))
}

/// Perform the update (or only report, with `check_only`). Never prompts.
pub fn run(check_only: bool, target: Option<PathBuf>) -> anyhow::Result<()> {
    let src = manifest_source();
    let manifest = read_manifest()?;
    let mut rel = parse_manifest(&manifest)
        .ok_or_else(|| anyhow::anyhow!("no linux release in the manifest"))?;
    // Test hook: a local manifest resolves its archive beside itself instead of
    // on the download host.
    if !src.starts_with("http://") && !src.starts_with("https://") {
        let name = rel
            .url
            .rsplit('/')
            .next()
            .unwrap_or("release.tar.gz")
            .to_string();
        rel.url = Path::new(&src)
            .parent()
            .unwrap_or(Path::new("."))
            .join(name)
            .display()
            .to_string();
    }
    let current = current_version();
    if !version_gt(&rel.version, current) {
        println!("physis {current} is current (latest {})", rel.version);
        write_cache(&rel.version);
        return Ok(());
    }
    println!(
        "physis {current} -> {} available (sha256 {}…)",
        rel.version,
        &rel.sha256[..8]
    );
    if check_only {
        return Ok(());
    }
    if !(cfg!(target_os = "linux") && cfg!(target_arch = "x86_64")) {
        anyhow::bail!(
            "automatic update is Linux x86_64 only; download {} instead",
            rel.url
        );
    }
    let target = match target {
        Some(t) => t,
        None => running_binary()?,
    };
    let backup = install_to(&rel, &target)?;
    println!(
        "updated {} to physis {} (backup kept at {})",
        target.display(),
        rel.version,
        backup.display()
    );
    write_cache(&rel.version);
    Ok(())
}

/// Interactive launch check: at most once a day, silent on any failure, asks
/// before doing anything. Returns without touching stdout.
pub fn maybe_prompt() {
    if env::system().get_raw("PHYSIS_NO_UPDATE_CHECK").is_some() {
        return;
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return;
    }
    let latest = match read_cache() {
        Some((ver, at)) if cache_is_fresh(at) => ver,
        _ => match read_manifest().ok().and_then(|m| parse_manifest(&m)) {
            Some(rel) => {
                write_cache(&rel.version);
                rel.version
            }
            None => return,
        },
    };
    if !version_gt(&latest, current_version()) {
        return;
    }
    eprintln!("physis {}: update {} available.", current_version(), latest);
    eprint!("Update now? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return;
    }
    let yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !yes {
        eprintln!("(kept {})", current_version());
        return;
    }
    if let Err(e) = run(false, None) {
        eprintln!("update failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "\
9160e7c85daefa1588ef52bb26c7825fb286991420f3bf9d905c263059ffc796  physis-1.4.0-linux-x86_64.tar.gz
0c6106c0cc0fa05744480be11fc43fed8e18fafa29d0487b58488a83d798b331  physis-1.8.1-windows-x86_64.zip
5c7af5c543b6cd9182baab5b02d6a68b5ea2d018f1b5c0743f96c0989ff208c6  physis-1.8.1-linux-x86_64.tar.gz
b34d6f90fd1b24667e49b9108edea18e0d1a9007dcf4bc8297162cd15c18a486  physis-context-9.9.9-linux-x86_64.tar.gz
87949ba4b2ab16784d4c422c2c53d1892fe9f2ee9dce76cd7ccb69468ab707b0  physis-1.8.4-linux-x86_64.tar.gz
";

    #[test]
    fn picks_newest_linux_bundle_and_ignores_other_artifacts() {
        let rel = parse_manifest(MANIFEST).expect("a release");
        assert_eq!(rel.version, "1.8.4");
        assert!(rel.url.ends_with("/physis-1.8.4-linux-x86_64.tar.gz"));
        assert!(rel.sha256.starts_with("87949ba4"));
    }

    #[test]
    fn version_order_is_numeric_not_lexical() {
        assert!(version_gt("1.10.0", "1.9.9"));
        assert!(version_gt("1.8.4", "1.8.4-rc1"));
        assert!(!version_gt("1.8.4", "1.8.4"));
        assert!(!version_gt("1.8.3", "1.8.4"));
        assert!(version_gt("2.0", "1.99.99"));
    }

    #[test]
    fn rejects_malformed_manifest_lines() {
        let junk = "not-a-hash physis-9.0.0-linux-x86_64.tar.gz\n";
        assert!(parse_manifest(junk).is_none());
    }

    #[test]
    fn install_verifies_checksum_and_keeps_backup() {
        use std::os::unix::fs::PermissionsExt;
        // Build a tiny tarball shaped like the real release.
        let root = std::env::temp_dir().join(format!("physis-upd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pkg = root.join("physis-9.9.9-linux-x86_64");
        std::fs::create_dir_all(&pkg).unwrap();
        let fake = pkg.join("physis");
        std::fs::write(&fake, b"#!/bin/sh\necho 9.9.9\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let archive = root.join("release.tar.gz");
        let st = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&root)
            .arg("physis-9.9.9-linux-x86_64")
            .status()
            .unwrap();
        assert!(st.success());
        let bytes = std::fs::read(&archive).unwrap();
        let rel = Release {
            version: "9.9.9".into(),
            url: archive.display().to_string(),
            sha256: sha256_hex(&bytes),
        };

        let target = root.join("physis");
        std::fs::write(&target, b"#!/bin/sh\necho 1.8.4\n").unwrap();

        let backup = install_to(&rel, &target).unwrap();
        assert!(backup.exists(), "previous binary must be kept");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "#!/bin/sh\necho 9.9.9\n"
        );

        // A wrong checksum must abort before touching the target.
        let bad = Release {
            sha256: "0".repeat(64),
            ..rel
        };
        assert!(install_to(&bad, &target).is_err());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "#!/bin/sh\necho 9.9.9\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
