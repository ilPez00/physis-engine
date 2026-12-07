//! The ingest orchestration: fetch (or replay) → parse → emit → receipt,
//! with the two markers that make re-ingestion honest:
//!
//! - `last-fetch/<key>.json` — when the live feed was last fetched and what
//!   it hashed to; enforces the declared cadence (refuse-and-name, with
//!   `--from-cache` as the always-available replay path). One marker per
//!   **request**, keyed by its URL, not one per layer: `worldbank/macro`
//!   fetched for POL must not refuse SRB, which is the same layer's cadence
//!   spent on a different question. The pre-2026-11-18 single
//!   `last-fetch.json` is still read, but only when its recorded URL is the
//!   one being requested — otherwise it would refuse a request it never
//!   made;
//! - `last-ingest/<key>.json` — the hash of the last payload that was fully
//!   processed **for that request**; a byte-identical re-fetch appends
//!   nothing, the same rule `physis observe` follows on unchanged trees.
//!
//! Markers live in the ingest cache under the tree's `.physis-next/`
//! directory (gitignored, loop-owned, never evidence — the evidence is the
//! log and the receipt).

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use physis_store::{append_observations, load_observations, StorePaths};
use serde::{Deserialize, Serialize};

use crate::celestrak;
use crate::comtrade;
use crate::crossref;
use crate::edgar;
use crate::eurostat;
use crate::fetch::{self, FetchLimits, FetchResult};
use crate::fx;
use crate::gdacs;
use crate::gleif;
use crate::openfda;
use crate::pubmed;
use crate::receipt::IngestReceipt;
use crate::registry::{self, LayerSpec};
use crate::swpc;
use crate::usgs;
use crate::weather;
use crate::worldbank;

#[derive(Debug, Serialize, Deserialize)]
struct LastFetch {
    at: String,
    sha256: String,
    url: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LastIngest {
    sha256: String,
}

/// Where the fetch marker for one request lives. The URL *is* the request
/// identity: same URL, same cadence clock; different URL, different clock.
fn fetch_marker_path(cache_dir: &Path, url: &str) -> std::path::PathBuf {
    let key = fetch::sha256_hex(url.as_bytes());
    cache_dir
        .join("last-fetch")
        .join(format!("{}.json", &key[..16]))
}

/// A bounded, human-sized label for a URL, so a refusal can name the request
/// that is rate-limited instead of only its layer.
fn request_label(url: &str) -> String {
    const MAX: usize = 80;
    if url.chars().count() <= MAX {
        return url.to_string();
    }
    let head: String = url.chars().take(MAX - 1).collect();
    format!("{head}…")
}

/// The marker that governs this request: its own, else the legacy per-layer
/// marker *if that marker recorded this same URL*.
fn last_fetch_for(cache_dir: &Path, url: &str) -> Option<LastFetch> {
    if let Some(marker) = read_marker::<LastFetch>(&fetch_marker_path(cache_dir, url)) {
        return Some(marker);
    }
    let legacy: Option<LastFetch> = read_marker(&cache_dir.join("last-fetch.json"));
    legacy.filter(|l| l.url == url)
}

/// Cadence gate: refuse an early *live* re-fetch of this request by naming
/// the declared minimum; replay and dry-run are always free.
fn check_cadence(
    spec: &LayerSpec,
    cache_dir: &Path,
    url: &str,
    now: DateTime<Utc>,
    is_live: bool,
) -> Result<(), String> {
    if !is_live {
        return Ok(());
    }
    if let Some(last) = last_fetch_for(cache_dir, url) {
        if let Ok(last_at) = DateTime::parse_from_rfc3339(&last.at) {
            let elapsed = now.signed_duration_since(last_at).num_seconds().max(0) as u64;
            if elapsed < spec.min_refetch_secs {
                return Err(format!(
                    "cadence: last live fetch of {} was {elapsed}s ago, the declared minimum for {}/{} is {}s; use --from-cache to replay the pinned payload",
                    request_label(url),
                    spec.provider,
                    spec.layer,
                    spec.min_refetch_secs
                ));
            }
        }
        // An unparseable marker timestamp is never a reason to fetch early:
        // it is rewritten on this run's success.
    }
    Ok(())
}

fn write_fetch_marker(
    cache_dir: &Path,
    url: &str,
    payload: &FetchResult,
    now: DateTime<Utc>,
) -> Result<(), String> {
    write_marker(
        &fetch_marker_path(cache_dir, url),
        &LastFetch {
            at: now.to_rfc3339(),
            sha256: payload.sha256.clone(),
            url: payload.url.clone(),
        },
    )
}

/// Payload idempotence is per request for the same reason cadence is: the
/// hash of the last SRB payload says nothing about whether POL's bytes have
/// been processed, and a per-layer marker made a country switch re-append the
/// previous country's rows.
fn ingest_marker_path(cache_dir: &Path, url: &str) -> std::path::PathBuf {
    let key = fetch::sha256_hex(url.as_bytes());
    cache_dir
        .join("last-ingest")
        .join(format!("{}.json", &key[..16]))
}

/// The payload hash already processed for this request: its own marker, else
/// the legacy per-layer marker *if that marker's fetch was this same URL*.
fn last_ingest_for(cache_dir: &Path, url: &str) -> Option<LastIngest> {
    if let Some(marker) = read_marker::<LastIngest>(&ingest_marker_path(cache_dir, url)) {
        return Some(marker);
    }
    let legacy_fetch: Option<LastFetch> = read_marker(&cache_dir.join("last-fetch.json"));
    let same_request = legacy_fetch.is_some_and(|l| l.url == url);
    same_request
        .then(|| read_marker::<LastIngest>(&cache_dir.join("last-ingest.json")))
        .flatten()
}

fn write_ingest_marker(cache_dir: &Path, url: &str, sha256: &str) -> Result<(), String> {
    write_marker(
        &ingest_marker_path(cache_dir, url),
        &LastIngest {
            sha256: sha256.to_string(),
        },
    )
}

fn read_marker<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_marker<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let json =
        serde_json::to_string_pretty(value).map_err(|e| format!("cannot encode marker: {e}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create marker dir {parent:?}: {e}"))?;
    }
    std::fs::write(path, json).map_err(|e| format!("cannot write marker {path:?}: {e}"))
}

/// Ingest the USGS earthquake feed into the tree's observation log.
///
/// `cache_dir` is this source's own directory under
/// `<tree>/.physis-next/ingest-cache/`. `dry_run` touches nothing but the
/// terminal: no append, no marker writes.
pub fn ingest_usgs(
    paths: &StorePaths,
    url_override: Option<&str>,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(usgs::PROVIDER, usgs::LAYER)
        .ok_or("layer usgs/quakes is not declared in the registry")?;
    let url = url_override.unwrap_or(usgs::DEFAULT_URL);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let (rows, counts) = usgs::to_rows(
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?,
                next_seq_of(existing),
                now,
                "physis ingest usgs",
            )?;
            Ok((rows, counts.parsed, usgs::refusal_map(&counts)))
        },
    )
}

/// Ingest GDACS disaster events for one event type.
#[allow(clippy::too_many_arguments)]
pub fn ingest_gdacs(
    paths: &StorePaths,
    eventtype: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(gdacs::PROVIDER, gdacs::LAYER)
        .ok_or("layer gdacs/events is not declared in the registry")?;
    let url = gdacs::DEFAULT_URL.replace("{eventtype}", eventtype);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (events, refused_count, refused_polygon) = gdacs::parse_events(text)?;
            let (rows, already, refused_identity) =
                gdacs::to_rows(&events, existing, now, "physis ingest gdacs")?;
            let parsed = events.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("no-id-or-geometry".to_string(), refused_count);
            }
            if refused_polygon > 0 {
                refused.insert("polygon-no-single-position".to_string(), refused_polygon);
            }
            if refused_identity > 0 {
                refused.insert("identity-refused".to_string(), refused_identity);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest CelesTrak TLE element sets for one group.
pub fn ingest_celestrak(
    paths: &StorePaths,
    group: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(celestrak::PROVIDER, celestrak::LAYER)
        .ok_or("layer celestrak/sats is not declared in the registry")?;
    let url = celestrak::DEFAULT_URL.replace("{group}", group);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (sets, refused_count) = celestrak::parse_tles(text)?;
            let (rows, already) =
                celestrak::to_rows(&sets, group, existing, now, "physis ingest celestrak");
            let parsed = sets.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("malformed-group".to_string(), refused_count);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest one Eurostat SDMX-JSON cube slice.
pub fn ingest_eurostat(
    paths: &StorePaths,
    dataset: &str,
    filter: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(eurostat::PROVIDER, eurostat::LAYER)
        .ok_or("layer eurostat/stats is not declared in the registry")?;
    let url = eurostat::DEFAULT_URL
        .replace("{dataset}", dataset)
        .replace("{filter}", filter);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (cells, refused_count) = eurostat::parse_cube(text, dataset)?;
            let (rows, already) =
                eurostat::to_rows(&cells, existing, now, "physis ingest eurostat");
            let parsed = cells.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("null-or-undecodable".to_string(), refused_count);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// One Comtrade question: which reporter(s), which commodity, which year,
/// which flow, and optionally which partners.
pub struct TradeQuery<'a> {
    /// Comma-separated M49 reporter codes (`616`, or `616,703,705`).
    pub reporters: &'a str,
    /// HS commodity code (`842240`).
    pub code: &'a str,
    /// One period, as the source writes it (`2024`).
    pub period: &'a str,
    /// `M` imports, `X` exports.
    pub flow: &'a str,
    /// Comma-separated partner codes; `None` is the source's default partner.
    pub partner: Option<&'a str>,
}

/// Ingest one Comtrade trade query.
pub fn ingest_comtrade(
    paths: &StorePaths,
    query: TradeQuery<'_>,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(comtrade::PROVIDER, comtrade::LAYER)
        .ok_or("layer comtrade/trade is not declared in the registry")?;
    for (label, value) in [
        ("--reporter", query.reporters),
        ("--code", query.code),
        ("--year", query.period),
        ("--flow", query.flow),
    ] {
        if value.trim().is_empty() {
            return Err(format!(
                "{label} must not be empty: it is part of the request"
            ));
        }
    }
    let partner = query
        .partner
        .map(|p| format!("&partnerCode={p}"))
        .unwrap_or_default();
    let url = comtrade::DEFAULT_URL
        .replace("{reporters}", query.reporters)
        .replace("{period}", query.period)
        .replace("{code}", query.code)
        .replace("{flow}", query.flow)
        .replace("{partner}", &partner);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let trade = comtrade::parse_trade(text)?;
            // A response at the preview cap is truncated silently, and a
            // partial screen reads exactly like a complete one. Refuse it by
            // name rather than append the rows that happened to fit.
            if trade.capped {
                let returned = trade.cells.len() + trade.refused.values().sum::<usize>();
                return Err(format!(
                    "UN Comtrade preview returned {returned} rows, its per-call cap: the response is \
                     truncated and the payload does not say which reporters are missing, so it cannot \
                     be treated as a complete screen. Narrow the query (`--partner 0` for World totals, \
                     or one reporter per call) and re-run; nothing was appended."
                ));
            }
            let (cells, mut refused) = (trade.cells, trade.refused);
            let (rows, already) =
                comtrade::to_rows(&cells, existing, now, "physis ingest comtrade");
            let parsed = cells.len() + refused.values().sum::<usize>();
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest the Comtrade M49 area reference (codes → names, ISO2/ISO3).
pub fn ingest_areas(
    paths: &StorePaths,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(comtrade::PROVIDER, comtrade::AREAS_LAYER)
        .ok_or("layer comtrade/areas is not declared in the registry")?;
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: comtrade::AREAS_URL,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let areas = comtrade::parse_areas(text)?;
            let (rows, already) =
                comtrade::areas_to_rows(&areas, existing, now, "physis ingest comtrade areas");
            let mut refused = BTreeMap::new();
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, areas.len(), refused))
        },
    )
}

/// Ingest the HS commodity nomenclature (code → description, parent, depth).
pub fn ingest_hs(
    paths: &StorePaths,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(comtrade::PROVIDER, comtrade::HS_LAYER)
        .ok_or("layer comtrade/hs is not declared in the registry")?;
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: comtrade::HS_URL,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let items = comtrade::parse_commodities(text)?;
            let (rows, already) =
                comtrade::commodities_to_rows(&items, existing, now, "physis ingest comtrade hs");
            let mut refused = BTreeMap::new();
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, items.len(), refused))
        },
    )
}

/// Ingest GLEIF legal entities matching a legal name, optionally restricted
/// to one jurisdiction.
#[allow(clippy::too_many_arguments)]
pub fn ingest_gleif(
    paths: &StorePaths,
    name: &str,
    jurisdiction: Option<&str>,
    limit: u32,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(gleif::PROVIDER, gleif::LAYER)
        .ok_or("layer gleif/entities is not declared in the registry")?;
    if name.trim().is_empty() {
        return Err("--name must not be empty: it is the search the receipt certifies".to_string());
    }
    let jur = jurisdiction
        .map(|j| format!("&filter%5Bentity.jurisdiction%5D={j}"))
        .unwrap_or_default();
    let url = gleif::DEFAULT_URL
        .replace("{name}", &urlencoding_lite(name))
        .replace("{limit}", &limit.max(1).to_string())
        .replace("{jurisdiction}", &jur);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (entities, refused) = gleif::parse_entities(text)?;
            let (rows, already) = gleif::to_rows(&entities, existing, now, "physis ingest gleif");
            let parsed = entities.len() + refused.values().sum::<usize>();
            let mut refused = refused;
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest openFDA drug labels matching a search.
pub fn ingest_openfda(
    paths: &StorePaths,
    search: &str,
    limit: u32,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(openfda::PROVIDER, openfda::LAYER)
        .ok_or("layer openfda/drug is not declared in the registry")?;
    let url = openfda::DEFAULT_URL
        .replace("{limit}", &limit.to_string())
        .replace("{search}", &urlencoding_lite(search));
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (labels, refused_count) = openfda::parse_labels(text)?;
            let (rows, already) = openfda::to_rows(&labels, existing, now, "physis ingest openfda");
            let parsed = labels.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("no-set-id".to_string(), refused_count);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest NOAA SWPC space-weather samples for one product.
pub fn ingest_swpc(
    paths: &StorePaths,
    product: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(swpc::PROVIDER, swpc::LAYER)
        .ok_or("layer swpc/space is not declared in the registry")?;
    let url = format!("https://services.swpc.noaa.gov/products/{product}.json");
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (samples, refused_count) = swpc::parse_kp(text)?;
            let (rows, already) =
                swpc::to_rows(&samples, product, existing, now, "physis ingest swpc");
            let parsed = samples.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("non-numeric-kp".to_string(), refused_count);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest Crossref works matching a query.
pub fn ingest_crossref(
    paths: &StorePaths,
    query: &str,
    rows_wanted: u32,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(crossref::PROVIDER, crossref::LAYER)
        .ok_or("layer crossref/works is not declared in the registry")?;
    let url = crossref::DEFAULT_URL
        .replace("{rows}", &rows_wanted.to_string())
        .replace("{query}", &urlencoding_lite(query));
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (works, refused_count) = crossref::parse_works(text)?;
            let (rows, already) =
                crossref::to_rows(&works, existing, now, "physis ingest crossref");
            let parsed = works.len();
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("no-doi".to_string(), refused_count);
            }
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest PubMed citation ids for a query term.
pub fn ingest_pubmed(
    paths: &StorePaths,
    term: &str,
    retmax: u32,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(pubmed::PROVIDER, pubmed::LAYER)
        .ok_or("layer pubmed/citations is not declared in the registry")?;
    let url = pubmed::DEFAULT_URL
        .replace("{retmax}", &retmax.to_string())
        .replace("{term}", &urlencoding_lite(term));
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let hits = pubmed::parse_search(text, term)?;
            let (rows, already) = pubmed::to_rows(&hits, existing, now, "physis ingest pubmed");
            let parsed = hits.len();
            let mut refused = BTreeMap::new();
            if already > 0 {
                refused.insert("already-present".to_string(), already);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Minimal percent-encoding for query components (the characters a URL
/// cannot carry verbatim). Deliberately tiny: no dependency, the two call
/// sites encode search terms only.
fn urlencoding_lite(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'+' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Ingest one SEC EDGAR XBRL company concept (CIK + us-gaap tag).
pub fn ingest_edgar(
    paths: &StorePaths,
    cik: u64,
    tag: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(edgar::PROVIDER, edgar::LAYER)
        .ok_or("layer sec-edgar/company is not declared in the registry")?;
    let url = edgar::url_for(cik, tag);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (facts, refused_count) = edgar::parse_concept(text)?;
            let rows = edgar::to_rows(
                &facts,
                next_seq_of(existing),
                now,
                "physis ingest sec-edgar",
            );
            let parsed = rows.len() + refused_count;
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("incomplete-fact".to_string(), refused_count);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest ECB reference rates (via Frankfurter) for one base and a symbol list.
pub fn ingest_fx(
    paths: &StorePaths,
    base: &str,
    symbols: &str,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(fx::PROVIDER, fx::LAYER)
        .ok_or("layer ecb-fx/fx is not declared in the registry")?;
    let url = fx::DEFAULT_URL
        .replace("{base}", base)
        .replace("{symbols}", symbols);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (rates, refused_count) = fx::parse_rates(text)?;
            let rows = fx::to_rows(&rates, next_seq_of(existing), now, "physis ingest ecb-fx");
            let parsed = rows.len() + refused_count;
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("non-numeric-rate".to_string(), refused_count);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Which World Bank series to ingest.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroQuery<'a> {
    pub country: &'a str,
    pub indicator: &'a str,
    pub per_page: u32,
}

/// Ingest a World Bank macro indicator series for one country.
pub fn ingest_macro(
    paths: &StorePaths,
    query: MacroQuery<'_>,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(worldbank::PROVIDER, worldbank::LAYER)
        .ok_or("layer worldbank/macro is not declared in the registry")?;
    let url = worldbank::DEFAULT_URL
        .replace("{country}", query.country)
        .replace("{indicator}", query.indicator)
        .replace("{per_page}", &query.per_page.to_string());
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let (points, refused_count) = worldbank::parse_series(text)?;
            let rows = worldbank::to_rows(
                &points,
                next_seq_of(existing),
                now,
                "physis ingest worldbank",
            );
            let parsed = rows.len() + refused_count;
            let mut refused = BTreeMap::new();
            if refused_count > 0 {
                refused.insert("null-value".to_string(), refused_count);
            }
            Ok((rows, parsed, refused))
        },
    )
}

/// Ingest a current-conditions weather reading for one location.
pub fn ingest_weather(
    paths: &StorePaths,
    lat: f64,
    lon: f64,
    from_cache: Option<&Path>,
    cache_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<IngestReceipt, String> {
    let spec: &LayerSpec = registry::lookup(weather::PROVIDER, weather::LAYER)
        .ok_or("layer open-meteo/weather is not declared in the registry")?;
    let url = weather::url_for(lat, lon);
    ingest_inner(
        IngestRun {
            paths,
            spec,
            url: &url,
            from_cache,
            cache_dir,
            dry_run,
            now,
        },
        |payload, existing, now| {
            let text =
                std::str::from_utf8(&payload.bytes).map_err(|_| "payload is not valid UTF-8")?;
            let reading = weather::parse_current(text)?;
            let row = weather::to_row(
                &reading,
                lat,
                lon,
                next_seq_of(existing),
                now,
                "physis ingest open-meteo",
            );
            Ok((vec![row], 1, BTreeMap::new()))
        },
    )
}

/// One ingest run's fixed inputs, bundled to keep the orchestration's
/// signature honest (the emit closure is the only adapter-specific part).
struct IngestRun<'a> {
    paths: &'a StorePaths,
    spec: &'a LayerSpec,
    url: &'a str,
    from_cache: Option<&'a Path>,
    cache_dir: &'a Path,
    dry_run: bool,
    now: DateTime<Utc>,
}

/// The next sequence the store will assign, from the loaded log prefix.
pub fn next_seq_of(existing: &[Observation]) -> u64 {
    existing
        .last()
        .map(|o| o.seq.saturating_add(1))
        .unwrap_or(0)
}

/// The shared orchestration: cadence → fetch/replay → idempotence → parse →
/// append → markers → receipt. The adapter-specific part is the `emit`
/// closure: payload bytes + the existing log slice in (so an adapter can
/// dedupe its rows against what the log already holds, before sequence
/// assignment), rows + parsed count + refusal buckets out.
fn ingest_inner(
    run: IngestRun<'_>,
    emit: impl Fn(
        &FetchResult,
        &[Observation],
        DateTime<Utc>,
    ) -> Result<(Vec<Observation>, usize, BTreeMap<String, usize>), String>,
) -> Result<IngestReceipt, String> {
    let IngestRun {
        paths,
        spec,
        url,
        from_cache,
        cache_dir,
        dry_run,
        now,
    } = run;
    let is_live = from_cache.is_none() && !dry_run;
    check_cadence(spec, cache_dir, url, now, is_live)?;
    let last_fetch: Option<LastFetch> = last_fetch_for(cache_dir, url);

    let payload: FetchResult = match from_cache {
        Some(path) => {
            let recorded_url = last_fetch.as_ref().map(|l| l.url.as_str()).unwrap_or(url);
            fetch::from_cache(path, recorded_url, now)?
        }
        None => fetch::fetch(url, &FetchLimits::new(spec.max_bytes), cache_dir, now)?,
    };

    // Payload-level idempotence: a byte-identical feed has nothing new.
    let last_ingest: Option<LastIngest> = last_ingest_for(cache_dir, url);
    let unchanged = last_ingest
        .as_ref()
        .is_some_and(|l| l.sha256 == payload.sha256);

    // Parse always runs: the receipt's counts are evidence even for an
    // unchanged or dry-run payload, and parsing the pinned bytes is what
    // proves replay determinism. A torn tail is crash evidence: the ingest
    // refuses to append onto a torn log.
    let (existing, truncated) = load_observations(&paths.observations());
    if truncated {
        return Err(
            "observation log has a torn tail; ingest refused without deleting evidence".to_string(),
        );
    }
    let (rows, parsed, refused) = emit(&payload, &existing, now)?;

    let mut wrote_log = false;
    // Unchanged is not a refusal: the receipt's `unchanged` field carries it,
    // and the summary says so. Refused buckets are only real validation
    // refusals.
    if !unchanged && !dry_run && !rows.is_empty() {
        append_observations(paths, rows.iter().cloned())
            .map_err(|e| format!("append failed: {e}"))?;
        wrote_log = true;
    }

    // Markers: only real side-effecting runs write them.
    if !dry_run {
        if payload.from_cache {
            // Replay updates the ingest marker only if it appended.
            if wrote_log {
                write_ingest_marker(cache_dir, url, &payload.sha256)?;
            }
        } else {
            write_fetch_marker(cache_dir, url, &payload, now)?;
            // Pin the payload hash only when the payload was FULLY
            // handled: rows appended, or nothing refused. A run that
            // refused records without appending must NOT pin the hash —
            // otherwise a fixed parser could never re-ingest those same
            // bytes ("unchanged" would hide them forever). Found live on
            // the first GDACS run: every Point was identity-refused by a
            // bug, the hash was pinned anyway, and the corrected parser
            // was then locked out.
            let refused_total: usize = refused.values().sum();
            if !unchanged && (wrote_log || refused_total == 0) {
                write_ingest_marker(cache_dir, url, &payload.sha256)?;
            }
        }
    }

    Ok(IngestReceipt {
        provider: spec.provider.to_string(),
        layer: spec.layer.to_string(),
        url: payload.url,
        from_cache: payload.from_cache,
        dry_run: run.dry_run,
        bytes: payload.bytes.len(),
        sha256: payload.sha256,
        parsed,
        accepted: if wrote_log { rows.len() } else { 0 },
        refused,
        at: now.to_rfc3339(),
        wrote_log,
        unchanged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use physis_store::load_observations;

    const FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","id":"us6001abc","geometry":{"type":"Point","coordinates":[12.35,45.67,10.0]},
         "properties":{"mag":4.2,"place":"10 km NE of Verona","time":1700000000000}}
    ]}"#;

    struct TempTree(std::path::PathBuf);
    impl TempTree {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("physis-ingest-test-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn paths(&self) -> StorePaths {
            StorePaths::for_tree(&self.0)
        }
        fn cache(&self) -> std::path::PathBuf {
            self.0.join(".physis-next/ingest-cache/usgs")
        }
    }
    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pin_fixture(tree: &TempTree, tag: &str) -> std::path::PathBuf {
        let dir = tree.cache();
        std::fs::create_dir_all(&dir).unwrap();
        let sha = fetch::sha256_hex(FIXTURE.as_bytes());
        let path = dir.join(format!("{sha}.{tag}"));
        std::fs::write(&path, FIXTURE).unwrap();
        path
    }

    fn count_rows(tree: &TempTree) -> usize {
        let (rows, _) = load_observations(&tree.paths().observations());
        rows.len()
    }

    #[test]
    fn replay_appends_rows_then_is_unchanged() {
        let tree = TempTree::new("replay");
        let pinned = pin_fixture(&tree, "replay");
        let now = Utc::now();

        let first = ingest_usgs(
            &tree.paths(),
            None,
            Some(&pinned),
            &tree.cache(),
            false,
            now,
        )
        .unwrap();
        assert!(first.wrote_log);
        assert!(!first.unchanged);
        assert_eq!(first.accepted, 1);
        assert_eq!(count_rows(&tree), 1);

        let second = ingest_usgs(
            &tree.paths(),
            None,
            Some(&pinned),
            &tree.cache(),
            false,
            now,
        )
        .unwrap();
        assert!(second.unchanged);
        assert!(!second.wrote_log);
        assert_eq!(second.accepted, 0);
        assert!(
            second.refused.is_empty(),
            "unchanged is not a refusal: {:?}",
            second.refused
        );
        assert_eq!(
            count_rows(&tree),
            1,
            "a byte-identical payload must not append"
        );
    }

    #[test]
    fn dry_run_touches_nothing() {
        let tree = TempTree::new("dry");
        let pinned = pin_fixture(&tree, "dry");
        let now = Utc::now();
        let receipt =
            ingest_usgs(&tree.paths(), None, Some(&pinned), &tree.cache(), true, now).unwrap();
        assert!(!receipt.wrote_log);
        assert_eq!(receipt.accepted, 0);
        assert_eq!(count_rows(&tree), 0, "dry-run must not append");
        assert!(
            !tree.cache().join("last-ingest.json").exists(),
            "dry-run must not write markers"
        );
        assert!(
            !tree.cache().join("last-fetch").exists(),
            "dry-run must not write a fetch marker"
        );
        assert!(
            !tree.cache().join("last-ingest").exists(),
            "dry-run must not write an ingest marker"
        );
    }

    #[test]
    fn seqs_continue_from_the_existing_log() {
        let tree = TempTree::new("seqs");
        let pinned = pin_fixture(&tree, "seqs");
        let now = Utc::now();
        ingest_usgs(
            &tree.paths(),
            None,
            Some(&pinned),
            &tree.cache(),
            false,
            now,
        )
        .unwrap();
        let (rows, _) = load_observations(&tree.paths().observations());
        assert_eq!(
            rows[0].seq, 0,
            "empty log starts at 0 like observation_prefix"
        );
        let body: physis_geo::GeoObservation = serde_json::from_str(&rows[0].body).unwrap();
        assert_eq!(body.seq, 0, "body seq matches its carrying row");
    }

    #[test]
    fn weather_replay_appends_a_typed_reading_row() {
        let tree = TempTree::new("weather");
        let dir = tree.cache();
        std::fs::create_dir_all(&dir).unwrap();
        let payload = r#"{"latitude":45.449,"longitude":10.975,
            "current_units":{"temperature_2m":"°C","wind_speed_10m":"km/h"},
            "current":{"time":"2026-11-15T08:30","temperature_2m":9.1,"wind_speed_10m":6.2}}"#;
        let sha = fetch::sha256_hex(payload.as_bytes());
        let pinned = dir.join(format!("{sha}.body"));
        std::fs::write(&pinned, payload).unwrap();
        let now = Utc::now();

        let first =
            ingest_weather(&tree.paths(), 45.44, 10.99, Some(&pinned), &dir, false, now).unwrap();
        assert!(first.wrote_log);
        assert_eq!(first.accepted, 1);

        let (rows, _) = load_observations(&tree.paths().observations());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "ext:open-meteo:weather:45.4400,10.9900");
        assert_eq!(rows[0].props["temperature_2m"], "9.1");
        assert_eq!(rows[0].props["units_temperature"], "°C");

        // A byte-identical replay is unchanged, the same rule as geo.
        let second =
            ingest_weather(&tree.paths(), 45.44, 10.99, Some(&pinned), &dir, false, now).unwrap();
        assert!(second.unchanged);
        assert_eq!(count_rows(&tree), 1);
    }
    /// The World Bank URL for one country, built the way `ingest_macro` does.
    fn macro_url(country: &str) -> String {
        worldbank::DEFAULT_URL
            .replace("{country}", country)
            .replace("{indicator}", "TG.VAL.TOTL.GD.ZS")
            .replace("{per_page}", "60")
    }

    #[test]
    fn cadence_is_per_request_not_per_layer() {
        // Found live 2026-11-18: POL ingested, then SRB refused for 86 400 s
        // because the marker was keyed on the layer, not on the request.
        let tree = TempTree::new("cadence-request");
        let dir = tree.cache();
        std::fs::create_dir_all(&dir).unwrap();
        let spec = registry::lookup("worldbank", "macro").unwrap();
        let now = Utc::now();
        let (pol, srb) = (macro_url("POL"), macro_url("SRB"));
        write_marker(
            &fetch_marker_path(&dir, &pol),
            &LastFetch {
                at: now.to_rfc3339(),
                sha256: "x".into(),
                url: pol.clone(),
            },
        )
        .unwrap();

        let err = check_cadence(spec, &dir, &pol, now, true).unwrap_err();
        assert!(err.contains("cadence"), "{err}");
        assert!(err.contains("POL"), "the refusal names the request: {err}");
        // A different country is a different request; its clock is its own.
        check_cadence(spec, &dir, &srb, now, true).expect("SRB must not inherit POL's cadence");
    }

    #[test]
    fn payload_idempotence_is_per_request_not_per_layer() {
        // Same class as the cadence defect: SRB's hash is not evidence about
        // POL's bytes, and a per-layer marker made a country switch re-append
        // the previous country's rows.
        let tree = TempTree::new("ingest-request");
        let dir = tree.cache();
        std::fs::create_dir_all(&dir).unwrap();
        let (pol, srb) = (macro_url("POL"), macro_url("SRB"));
        write_ingest_marker(&dir, &pol, "pol-sha").unwrap();

        assert_eq!(
            last_ingest_for(&dir, &pol).map(|l| l.sha256),
            Some("pol-sha".to_string())
        );
        assert!(
            last_ingest_for(&dir, &srb).is_none(),
            "SRB must not inherit POL's processed hash"
        );
    }

    #[test]
    fn legacy_layer_marker_only_governs_the_url_it_recorded() {
        // The pre-2026-11-18 single marker must not refuse a request it never
        // made, and must keep refusing the one it did.
        let tree = TempTree::new("cadence-legacy");
        let dir = tree.cache();
        std::fs::create_dir_all(&dir).unwrap();
        let spec = registry::lookup("worldbank", "macro").unwrap();
        let now = Utc::now();
        let (pol, srb) = (macro_url("POL"), macro_url("SRB"));
        write_marker(
            &dir.join("last-fetch.json"),
            &LastFetch {
                at: now.to_rfc3339(),
                sha256: "x".into(),
                url: pol.clone(),
            },
        )
        .unwrap();

        check_cadence(spec, &dir, &pol, now, true).expect_err("legacy marker still guards POL");
        check_cadence(spec, &dir, &srb, now, true).expect("legacy marker says nothing about SRB");
    }

    #[test]
    fn cadence_refuses_early_live_refetch_but_allows_replay() {
        let tree = TempTree::new("cadence");
        let pinned = pin_fixture(&tree, "cadence");
        let now = Utc::now();
        // Seed the last-fetch marker as if a live fetch just happened.
        std::fs::create_dir_all(tree.cache()).unwrap();
        write_marker(
            &tree.cache().join("last-fetch.json"),
            &LastFetch {
                at: now.to_rfc3339(),
                sha256: "x".into(),
                url: usgs::DEFAULT_URL.into(),
            },
        )
        .unwrap();
        let err = ingest_usgs(&tree.paths(), None, None, &tree.cache(), false, now).unwrap_err();
        assert!(err.contains("cadence"), "{err}");
        assert!(err.contains("--from-cache"), "{err}");
        // Replay is still allowed.
        let replay = ingest_usgs(
            &tree.paths(),
            None,
            Some(&pinned),
            &tree.cache(),
            false,
            now,
        )
        .unwrap();
        assert!(replay.from_cache);
    }
}
