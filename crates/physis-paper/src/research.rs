//! Opt-in online research: Wikipedia search with attribution and a local cache.
//!
//! Offline is the default. Without `online`, a cached answer is returned when it
//! exists and the call abstains otherwise. Every source carries its URL, when it
//! was retrieved, which provider produced it, and its licence, so a sourced fact
//! is always distinguishable from a model suggestion.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub provider: String,
    pub retrieved_at: u64,
    pub license: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Research {
    pub query: String,
    pub sources: Vec<Source>,
    pub retrieved_at: u64,
    #[serde(default)]
    pub from_cache: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path(root: &Path, query: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in query.trim().to_lowercase().bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    root.join(".physis-next")
        .join("research")
        .join(format!("{hash:016x}.json"))
}

fn encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn source(title: String, url: String, extract: String, retrieved_at: u64) -> Source {
    Source {
        title,
        url,
        snippet: extract
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(400)
            .collect(),
        provider: "wikipedia".into(),
        retrieved_at,
        license: "CC BY-SA 4.0".into(),
    }
}

/// `action=opensearch` reply: `[query, [titles...], [descriptions], [urls]]`.
fn parse_opensearch(body: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    value
        .get(1)
        .and_then(|t| t.as_array())
        .map(|titles| {
            titles
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// REST summary reply -> (title, canonical url, extract).
fn parse_summary(body: &str) -> Option<(String, String, String)> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let title = value.get("title")?.as_str()?.to_string();
    let extract = value.get("extract")?.as_str()?.trim().to_string();
    let url = value
        .get("content_urls")
        .and_then(|c| c.get("desktop"))
        .and_then(|d| d.get("page"))
        .and_then(|p| p.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "https://en.wikipedia.org/wiki/{}",
                encode(&title.replace(' ', "_"))
            )
        });
    Some((title, url, extract))
}

#[derive(Deserialize)]
struct ApiReply {
    #[serde(default)]
    query: Option<ApiQuery>,
}

#[derive(Deserialize)]
struct ApiQuery {
    #[serde(default)]
    pages: Vec<ApiPage>,
}

#[derive(Deserialize)]
struct ApiPage {
    #[serde(default)]
    pageid: i64,
    title: String,
    #[serde(default)]
    extract: String,
}

/// Search for sources for `query`.
///
/// `online == false` never touches the network: cached results are returned,
/// otherwise this abstains with a reason.
pub fn search(root: &Path, query: &str, online: bool) -> anyhow::Result<Research> {
    anyhow::ensure!(!query.trim().is_empty(), "no claim to research");
    let cache = cache_path(root, query);
    if !online {
        if let Ok(bytes) = std::fs::read(&cache) {
            let mut hit: Research = serde_json::from_slice(&bytes)?;
            hit.from_cache = true;
            return Ok(hit);
        }
        anyhow::bail!(
            "online research is opt-in and not enabled, and there is no cached answer for this claim"
        );
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout(Duration::from_secs(12))
        .user_agent(
            "physis-next/living-paper (opt-in research; +https://github.com/ilPez00/physis-next)",
        )
        .build();
    let retrieved_at = now();

    // Title matching first: a prose claim maps far better onto article titles
    // than onto full-text hits. Full-text search is the fallback.
    let mut sources = Vec::new();
    let titles = agent
        .get(&format!(
            "https://en.wikipedia.org/w/api.php?action=opensearch&format=json&limit=5&search={}",
            encode(query.trim())
        ))
        .call()
        .ok()
        .and_then(|r| r.into_string().ok())
        .map(|b| parse_opensearch(&b))
        .unwrap_or_default();
    for title in titles {
        if let Ok(reply) = agent
            .get(&format!(
                "https://en.wikipedia.org/api/rest_v1/page/summary/{}",
                encode(&title.replace(' ', "_"))
            ))
            .call()
        {
            if let Ok(body) = reply.into_string() {
                if let Some((title, url, extract)) = parse_summary(&body) {
                    sources.push(source(title, url, extract, retrieved_at));
                }
            }
        }
    }

    if sources.is_empty() {
        let body = agent
            .get(&format!(
                "https://en.wikipedia.org/w/api.php?action=query&format=json&formatversion=2\
                 &generator=search&gsrsearch={}&gsrlimit=5&prop=extracts&exintro=1&explaintext=1\
                 &exsentences=2",
                encode(query.trim())
            ))
            .call()
            .map_err(|e| anyhow::anyhow!("wikipedia request failed: {e}"))?
            .into_string()
            .map_err(|e| anyhow::anyhow!("wikipedia reply unreadable: {e}"))?;
        let reply: ApiReply = serde_json::from_str(&body)?;
        sources = reply
            .query
            .map(|q| q.pages)
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                source(
                    p.title.clone(),
                    format!("https://en.wikipedia.org/?curid={}", p.pageid),
                    p.extract,
                    retrieved_at,
                )
            })
            .collect();
    }
    anyhow::ensure!(
        !sources.is_empty(),
        "wikipedia returned no sources for this claim"
    );
    sources.sort_by(|a, b| a.title.cmp(&b.title));

    let research = Research {
        query: query.trim().to_string(),
        sources,
        retrieved_at,
        from_cache: false,
    };
    if let Some(dir) = cache.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&cache, serde_json::to_vec_pretty(&research)?)?;
    Ok(research)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "physis-research-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn offline_without_cache_abstains_and_says_why() {
        let root = temp_root();
        let err = search(&root, "a small round yellow bottle cap", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("opt-in"), "got: {err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_returns_the_cached_answer() {
        let root = temp_root();
        let research = Research {
            query: "bottle cap".into(),
            sources: vec![Source {
                title: "Bottle cap".into(),
                url: "https://en.wikipedia.org/?curid=1".into(),
                snippet: "A bottle cap seals a bottle.".into(),
                provider: "wikipedia".into(),
                retrieved_at: 1,
                license: "CC BY-SA 4.0".into(),
            }],
            retrieved_at: 1,
            from_cache: false,
        };
        let path = cache_path(&root, "bottle cap");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(&research).unwrap()).unwrap();

        let hit = search(&root, "Bottle Cap", false).expect("cache hit");
        assert!(hit.from_cache);
        assert_eq!(hit.sources[0].title, "Bottle cap");
        assert_eq!(hit.sources[0].license, "CC BY-SA 4.0");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_query_never_hits_the_network() {
        let root = temp_root();
        assert!(search(&root, "   ", true).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_opensearch_titles() {
        let body = r#"["bottle",["Bottle cap","Bottled water"],[],["u1","u2"]]"#;
        assert_eq!(parse_opensearch(body), vec!["Bottle cap", "Bottled water"]);
        assert!(parse_opensearch("not json").is_empty());
    }

    #[test]
    fn parses_summary_with_canonical_url() {
        let body = r#"{"title":"Bottle cap","extract":"  A cap seals a bottle.  ",
            "content_urls":{"desktop":{"page":"https://en.wikipedia.org/wiki/Bottle_cap"}}}"#;
        let (title, url, extract) = parse_summary(body).expect("summary");
        assert_eq!(title, "Bottle cap");
        assert_eq!(url, "https://en.wikipedia.org/wiki/Bottle_cap");
        assert_eq!(extract, "A cap seals a bottle.");
        assert!(parse_summary("{}").is_none());
    }

    #[test]
    fn cache_key_ignores_case_and_padding() {
        let root = Path::new("/tmp/physis-research-key");
        assert_eq!(
            cache_path(root, "  Bottle Cap "),
            cache_path(root, "bottle cap")
        );
    }
}
