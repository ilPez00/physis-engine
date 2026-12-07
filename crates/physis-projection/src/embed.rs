//! Embedder stack: deterministic baseline, memoization, semantic self-test,
//! feature-gated model backends, and the honest selection cascade.
//!
//! Salvage provenance: `physis-core@HEAD src/embed.rs` (VectorEmbed contract,
//! RandomProjectionEmbedder, MemoEmbedder, semantic_self_test with lexically
//! disjoint probes, select() cascade with honest labels). Adapted to
//! physis-next's `Embed` trait (crates/physis-projection/src/lib.rs) — same
//! contract: same input → same vector, L2-normalized.
//!
//! Degradation rule: the cascade always returns *something* (the zero-model
//! baseline) and always names what it returned. A lexical hasher must never
//! be able to pass for a semantic model — that is what the disjoint probes
//! are for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use physis_config::env::Env;

pub use crate::Embed;
use crate::{SEMANTIC_PROBES, SEMANTIC_PROBE_MARGIN};

/// Cosine similarity of two (assumed unit-length or not) vectors. 0.0 when
/// either is empty or dims mismatch — never a panic.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}

// --- deterministic baseline (physis-core RandomProjectionEmbedder) ----------

fn hash_ngrams(text: &str, n: usize) -> Vec<u64> {
    use sha2::{Digest, Sha256};
    let padded = format!(" {text} ");
    let chars: Vec<char> = padded.chars().collect();
    (0..chars.len().saturating_sub(n - 1))
        .map(|i| {
            let gram: String = chars[i..i + n].iter().collect();
            let mut h = Sha256::new();
            h.update(gram.as_bytes());
            u64::from_le_bytes(h.finalize()[..8].try_into().unwrap())
        })
        .collect()
}

fn random_vector(dim: usize, seed: u64) -> Vec<f32> {
    // Deterministic Box-Muller from a SplitMix64 counter — no rand dep.
    let mut out = Vec::with_capacity(dim);
    let mut state = seed.wrapping_add(0x9E3779B97F4A7C15);
    let mut next_uniform = move || {
        state = state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    };
    while out.len() < dim {
        let u1 = next_uniform().max(1e-12);
        let u2 = next_uniform();
        let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
        out.push(z as f32);
    }
    let norm: f32 = out.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
    out.iter_mut().for_each(|x| *x /= norm);
    out
}

/// Deterministic random-projection embedder (feature-hashing + seeded
/// Gaussian basis). Same input → same vector; zero model files; cosine
/// between related texts is meaningful but coarser than a trained model.
/// Fails [`semantic_self_test`] on purpose — the probes are lexically
/// disjoint and no feature hasher can clear them.
pub struct RandomProjectionEmbedder {
    dim: usize,
    seed: u64,
    basis: Mutex<HashMap<u64, Vec<f32>>>,
}

impl RandomProjectionEmbedder {
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            seed: 42,
            basis: Mutex::new(HashMap::new()),
        }
    }

    fn get_basis(&self, key: u64) -> Vec<f32> {
        self.basis
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| random_vector(self.dim, key ^ self.seed))
            .clone()
    }
}

impl Embed for RandomProjectionEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let lower = text.to_lowercase();
        let mut vec = vec![0.0f32; self.dim];
        for h in hash_ngrams(&lower, 1) {
            let basis = self.get_basis(h);
            for (i, val) in basis.iter().enumerate() {
                vec[i] += val;
            }
        }
        for h in hash_ngrams(&lower, 2) {
            let basis = self.get_basis(h ^ 0xFFFF);
            for (i, val) in basis.iter().enumerate() {
                vec[i] += val * 0.5;
            }
        }
        let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
        vec.iter_mut().for_each(|x| *x /= norm);
        vec
    }
    fn dimension(&self) -> usize {
        self.dim
    }
}

/// Memoize `embed` by exact text for the lifetime of one process. The
/// compiler re-embeds the same corpus texts across legs; at ~18 ms/embed
/// that was ~14 s of pure repetition per command in physis-core.
///
/// ponytail: unbounded map, one process, corpus-sized. Add an LRU bound if a
/// long-lived server ever wraps its embedder in this.
pub struct MemoEmbedder {
    inner: Box<dyn Embed>,
    memo: Mutex<HashMap<String, Vec<f32>>>,
}

impl MemoEmbedder {
    pub fn new(inner: Box<dyn Embed>) -> Self {
        Self {
            inner,
            memo: Mutex::new(HashMap::new()),
        }
    }
    pub fn memo_len(&self) -> usize {
        self.memo.lock().unwrap().len()
    }
}

impl Embed for MemoEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        if let Some(v) = self.memo.lock().unwrap().get(text) {
            return v.clone();
        }
        let v = self.inner.embed(text);
        self.memo
            .lock()
            .unwrap()
            .insert(text.to_string(), v.clone());
        v
    }
    fn dimension(&self) -> usize {
        self.inner.dimension()
    }
}

/// Persist `embed` across processes: one file per caller-supplied model tag
/// and exact text. Full SHA-256 hashes of both form the slot key. The tag is
/// a caller-managed configuration key, not proof of remote model identity: a
/// mutable alias or changed endpoint under the same tag can still reuse stale
/// vectors, so callers must change the tag when that configuration changes.
/// Each slot stores its emitted payload length and SHA-256 checksum, so
/// truncated, corrupt, and legacy raw-f32 slots recompute. Writes are atomic (tmp + rename);
/// Concurrent writers may duplicate work or leave a corrupt slot, which
/// checksum validation treats as a cache miss.
/// Directory creation failure degrades to pass-through (the embed still
/// returns; nothing is cached).
///
/// The filename deliberately does NOT carry a dimension. A backend can report
/// one width and emit another (the `HttpEmbed` client is told a `dim` at
/// construction, but the served model decides the real width), so a name built
/// from the *reported* dimension wrote a 1024-wide model's vectors under a
/// `768` name and then rejected every one of them on read — the cache never
/// hit. The cache therefore stores emitted width in each slot; it cannot
/// establish that a remote model behind an unchanged caller tag stayed fixed.
///
/// ponytail: one file per text, no index, no eviction. Prune by mtime
/// (`find dir -mtime +30 -delete`) when disk matters.
pub struct DiskMemoEmbedder {
    inner: Box<dyn Embed>,
    dir: std::path::PathBuf,
    tag: String,
}

const DISK_SLOT_MAGIC: &[u8; 8] = b"PHYSVEC1";
const DISK_SLOT_HEADER_LEN: usize = 8 + 8 + 32;

impl DiskMemoEmbedder {
    pub fn new(inner: Box<dyn Embed>, dir: std::path::PathBuf, tag: impl Into<String>) -> Self {
        Self {
            inner,
            dir,
            tag: tag.into(),
        }
    }

    fn slot(&self, text: &str) -> std::path::PathBuf {
        use sha2::{Digest, Sha256};
        let tag_hash = Sha256::digest(self.tag.as_bytes());
        let text_hash = Sha256::digest(text.as_bytes());
        // Keep caller tag identity without putting arbitrary tag bytes into
        // a path component. Full digests avoid lossy tag normalization and
        // the old 64-bit text-key truncation.
        self.dir.join(format!("{:x}_{:x}.f32", tag_hash, text_hash))
    }

    /// Read only complete, checksummed vectors written by this cache format.
    fn read_slot(&self, path: &std::path::Path) -> Option<Vec<f32>> {
        use sha2::{Digest, Sha256};

        let bytes = std::fs::read(path).ok()?;
        if bytes.get(..8)? != DISK_SLOT_MAGIC {
            return None;
        }
        let payload_len = u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?);
        let payload = bytes.get(DISK_SLOT_HEADER_LEN..)?;
        if payload_len != u64::try_from(payload.len()).ok()?
            || payload.is_empty()
            || payload.len() % 4 != 0
            || bytes.get(16..DISK_SLOT_HEADER_LEN)? != Sha256::digest(payload).as_slice()
        {
            return None;
        }
        let (chunks, _) = payload.as_chunks::<4>();
        Some(chunks.iter().map(|c| f32::from_le_bytes(*c)).collect())
    }

    /// Cached file count (for tests / status reporting).
    pub fn disk_len(&self) -> usize {
        std::fs::read_dir(&self.dir).map(|d| d.count()).unwrap_or(0)
    }
}

impl Embed for DiskMemoEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let slot = self.slot(text);
        if let Some(v) = self.read_slot(&slot) {
            return v;
        }
        let v = self.inner.embed(text);
        if !v.is_empty() {
            use std::io::Write;
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
            // Best effort: a cache write must never fail the embed.
            if std::fs::create_dir_all(&self.dir).is_ok() {
                // Exclusive, per-writer files prevent shared-temp races and symlink writes.
                let tmp = slot.with_extension(format!(
                    "{}-{}.tmp",
                    std::process::id(),
                    NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
                ));
                let payload: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
                if let Ok(payload_len) = u64::try_from(payload.len()) {
                    use sha2::{Digest, Sha256};

                    let checksum = Sha256::digest(&payload);
                    let mut bytes = Vec::with_capacity(DISK_SLOT_HEADER_LEN + payload.len());
                    bytes.extend_from_slice(DISK_SLOT_MAGIC);
                    bytes.extend_from_slice(&payload_len.to_le_bytes());
                    bytes.extend_from_slice(&checksum);
                    bytes.extend_from_slice(&payload);
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&tmp)
                    {
                        let written = file.write_all(&bytes).is_ok();
                        drop(file);
                        if written {
                            let _ = std::fs::rename(&tmp, &slot);
                        }
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
        }
        v
    }
    fn dimension(&self) -> usize {
        self.inner.dimension()
    }
}

// --- semantic self-test ------------------------------------------------------

/// For EVERY lexically disjoint related pair, the pair must clearly out-score
/// its distractor and all vectors must be finite. A model that loads but
/// emits garbage fails; so does any purely lexical hasher — that is the point.
pub fn semantic_self_test(e: &dyn Embed) -> bool {
    let finite = |v: &[f32]| !v.is_empty() && v.iter().all(|x| x.is_finite());
    for (a_text, b_text, d_text) in SEMANTIC_PROBES {
        let (a, b, d) = (e.embed(a_text), e.embed(b_text), e.embed(d_text));
        if !(finite(&a) && finite(&b) && finite(&d)) {
            return false;
        }
        if cosine(&a, &b) <= cosine(&a, &d) + SEMANTIC_PROBE_MARGIN {
            return false;
        }
    }
    true
}

// --- local embedder factory (WO-3) ------------------------------------------------
//
// `physis-cognition` owns the candle `LocalEmbedder` (behind its `embed-local`
// feature) and implements `physis_projection::Embed` for it. This crate cannot
// depend on `physis-cognition` (that would be a cycle: cognition → projection),
// so the concrete construction is inverted: the caller that owns both crates —
// `physis-runtime` — builds a `LocalEmbedder` and passes the factory to
// `select_with_cache` as a parameter.
//
// This used to be a process-global `Mutex<Option<..>>` written on every
// `Runtime::load`, which meant two runtimes with different `sys1_backend`
// values in one process silently overwrote each other. Passing the factory by
// value removes that shared state entirely; each runtime resolves its own.

/// Factory that constructs a boxed local embedder on demand. Supplied by the
/// caller (see the note above); factored out of the inline type to satisfy
/// clippy `type_complexity`.
pub type LocalEmbedderFactory = Box<dyn Fn() -> Box<dyn Embed> + Send + Sync>;

// --- model backends (feature-gated; zero-dep raw HTTP) ------------------------

#[cfg(any(feature = "embed-http", feature = "llm-http"))]
pub mod http {
    use super::*;
    #[allow(unused_imports)]
    use std::io::{Read, Write};
    use std::time::Duration;

    /// One embedding model served over HTTP. `endpoint` is the full URL;
    /// `flavor` picks the request/response shape. Timeouts are hard (a hung
    /// model server must degrade, not wedge the compiler).
    pub struct HttpEmbed {
        pub endpoint: String,
        pub model: String,
        pub dim: usize,
        pub flavor: Flavor,
        pub timeout: Duration,
        pub auth: Option<String>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Flavor {
        /// POST {model, prompt} → {embedding: [..]} (ollama /api/embeddings)
        Ollama,
        /// POST {model, input} → {data: [{embedding: [..]}]} (OpenAI-compatible)
        OpenAI,
    }

    impl HttpEmbed {
        pub(crate) fn post(&self, body: &str) -> Result<String, String> {
            post_json(&self.endpoint, body, self.timeout(), self.auth.as_deref())
        }
    }

    /// Trait alias for readable+writable streams (Rust doesn't allow `dyn Read + Write`).
    trait ReadWrite: std::io::Read + std::io::Write {}
    impl<T: std::io::Read + std::io::Write> ReadWrite for T {}

    /// Connect to `endpoint` (http:// or https://), returning a readable+writable stream.
    fn connect(endpoint: &str, timeout: Duration) -> Result<Box<dyn ReadWrite>, String> {
        use native_tls::TlsConnector;
        use std::net::TcpStream;
        let (scheme, rest) = if let Some(rest) = endpoint.strip_prefix("https://") {
            ("https", rest)
        } else if let Some(rest) = endpoint.strip_prefix("http://") {
            ("http", rest)
        } else {
            return Err(format!("unsupported scheme: {endpoint}"));
        };
        let host = rest.split('/').next().unwrap_or(rest);
        let addr = if host.contains(':') {
            host.to_string()
        } else {
            format!("{}:{}", host, if scheme == "https" { 443 } else { 80 })
        };
        let tcp = TcpStream::connect(&addr).map_err(|e| format!("connect {addr}: {e}"))?;
        tcp.set_read_timeout(Some(timeout)).ok();
        tcp.set_write_timeout(Some(timeout)).ok();
        if scheme == "http" {
            Ok(Box::new(tcp))
        } else {
            let host_no_port = host.split(':').next().unwrap_or(host);
            let connector = TlsConnector::new().map_err(|e| format!("tls: {e}"))?;
            let tls = connector
                .connect(host_no_port, tcp)
                .map_err(|e| format!("tls connect: {e}"))?;
            Ok(Box::new(tls))
        }
    }

    /// One-shot HTTP GET, same contract as [`post_json`].
    /// Used for cheap availability probes (ollama `/api/tags`) that must not
    /// cost a model load.
    #[cfg(feature = "llm-http")]
    pub fn get_json(endpoint: &str, timeout: Duration) -> Result<String, String> {
        let (host, path) = endpoint
            .strip_prefix("http://")
            .or_else(|| endpoint.strip_prefix("https://"))
            .ok_or("only http(s):// endpoints supported")?
            .split_once('/')
            .map(|(h, p)| (h.to_string(), format!("/{}", p)))
            .unwrap_or_else(|| (endpoint.to_string(), "/".into()));
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            path, host
        );
        let mut stream = connect(endpoint, timeout)?;
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        let mut buf = Vec::new();
        stream
            .read_to_end(&mut buf)
            .map_err(|e| format!("read: {e}"))?;
        let raw = String::from_utf8_lossy(&buf).to_string();
        let (head, body) = raw
            .split_once("\r\n\r\n")
            .ok_or("malformed HTTP response")?;
        let code = head
            .lines()
            .next()
            .and_then(|s| s.split_whitespace().nth(1))
            .unwrap_or("");
        if !code.starts_with('2') {
            return Err(format!("http {code}"));
        }
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            let mut out = String::new();
            let mut rest = body;
            while let Some(sz_end) = rest.find("\r\n") {
                let size = usize::from_str_radix(rest[..sz_end].trim(), 16)
                    .map_err(|_| "bad chunk size")?;
                if size == 0 {
                    break;
                }
                let start = sz_end + 2;
                if rest.len() < start + size {
                    break;
                }
                out.push_str(&rest[start..start + size]);
                rest = &rest[start + size + 2..];
            }
            return Ok(out);
        }
        Ok(body.to_string())
    }

    /// One-shot HTTP POST of a JSON body (http:// or https:// via native-tls).
    /// Hard timeouts so a hung model server degrades instead of wedging the caller.
    ///
    /// Shared by every model backend in this module (`HttpEmbed`, `HttpChat`):
    /// one HTTP path means one place where chunked responses, auth headers and
    /// timeout behaviour are handled and tested.
    pub fn post_json(
        endpoint: &str,
        body: &str,
        timeout: Duration,
        auth: Option<&str>,
    ) -> Result<String, String> {
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(a) = auth {
            headers.push(("Authorization".into(), format!("Bearer {a}")));
        }
        post_json_with(endpoint, body, timeout, &headers)
    }

    /// As [`post_json`], with caller-supplied headers. Providers do not share
    /// one auth scheme: OpenAI-compatible endpoints take `Authorization:
    /// Bearer`, Anthropic takes `x-api-key` + `anthropic-version`, Gemini
    /// carries the key in the query string. Header names are fixed here (never
    /// model output), and values are built only from a resolved key.
    pub fn post_json_with(
        endpoint: &str,
        body: &str,
        timeout: Duration,
        headers: &[(String, String)],
    ) -> Result<String, String> {
        let (host, path) = endpoint
            .strip_prefix("http://")
            .or_else(|| endpoint.strip_prefix("https://"))
            .ok_or("only http(s):// endpoints supported")?
            .split_once('/')
            .map(|(h, p)| (h.to_string(), format!("/{}", p)))
            .unwrap_or_else(|| (endpoint.to_string(), "/".into()));
        // The query string stays on `endpoint` for connect(); the request line
        // needs host+path only.
        let mut req = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            path,
            host,
            body.len()
        );
        for (name, value) in headers {
            req.push_str(&format!("{name}: {value}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        let mut stream = connect(endpoint, timeout)?;
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        let mut buf = Vec::new();
        stream
            .read_to_end(&mut buf)
            .map_err(|e| format!("read: {e}"))?;
        let raw = String::from_utf8_lossy(&buf).to_string();
        let (head, body) = raw
            .split_once("\r\n\r\n")
            .ok_or("malformed HTTP response")?;
        if let Some(status) = head.lines().next() {
            // Surface HTTP errors instead of parsing an error page as a result.
            let code = status.split_whitespace().nth(1).unwrap_or("");
            if code.starts_with('4') || code.starts_with('5') {
                return Err(format!(
                    "http {}: {}",
                    code,
                    body.trim().chars().take(200).collect::<String>()
                ));
            }
        }
        // Minimal de-chunking: ollama replies with Transfer-Encoding: chunked
        // even under Connection: close. A chunked body starts with
        // <hex-size>\r\n.
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
            || body
                .chars()
                .next()
                .map(|c| c.is_ascii_hexdigit())
                .unwrap_or(false)
        {
            let mut out = String::new();
            let mut rest = body;
            while let Some(sz_end) = rest.find("\r\n") {
                let size = usize::from_str_radix(rest[..sz_end].trim(), 16)
                    .map_err(|_| "bad chunk size")?;
                if size == 0 {
                    break;
                }
                let start = sz_end + 2;
                if rest.len() < start + size {
                    break;
                }
                out.push_str(&rest[start..start + size]);
                rest = &rest[start + size + 2..];
            }
            return Ok(out);
        }
        Ok(body.to_string())
    }

    /// One chat model served over HTTP, for callers that need a judgement
    /// rather than a vector (the interview quiz grader). Same raw-HTTP,
    /// hard-timeout, one-shot contract as [`HttpEmbed`].
    #[cfg(feature = "llm-http")]
    #[derive(Debug, Clone)]
    pub struct HttpChat {
        pub endpoint: String,
        pub model: String,
        pub flavor: ChatFlavor,
        pub timeout: Duration,
        pub auth: Option<String>,
        /// Upper bound on generated tokens (keeps a chatty model cheap).
        pub max_tokens: u32,
        pub temperature: f32,
    }

    /// What a chat backend can take besides text. Declared per flavour, and
    /// per preset in the resolver: a model that cannot see must never be sent
    /// a picture and then blamed for answering badly.
    #[cfg(feature = "llm-http")]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum MediaKind {
        Image,
        Audio,
    }

    /// One attachment, base64-encoded (wire-ready; the caller has already
    /// checked size). `mime` decides the flavour-specific block.
    #[cfg(feature = "llm-http")]
    #[derive(Clone, Debug)]
    pub struct MediaPart {
        pub kind: MediaKind,
        pub mime: String,
        pub data_b64: String,
    }

    #[cfg(feature = "llm-http")]
    impl ChatFlavor {
        /// Whether this wire protocol can carry the given kind at all.
        /// Model support is a separate, declared flag on the preset.
        pub fn wire_supports(self, kind: MediaKind) -> bool {
            match (self, kind) {
                (ChatFlavor::OpenAI, MediaKind::Image) => true,
                (ChatFlavor::OpenAI, MediaKind::Audio) => true,
                (ChatFlavor::Anthropic, MediaKind::Image) => true,
                (ChatFlavor::Anthropic, MediaKind::Audio) => false,
                (ChatFlavor::Gemini, _) => true,
                (ChatFlavor::Ollama, MediaKind::Image) => true,
                (ChatFlavor::Ollama, MediaKind::Audio) => false,
            }
        }
    }

    /// Request/response shape of a chat backend.
    #[cfg(feature = "llm-http")]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ChatFlavor {
        /// POST {model, messages, stream:false} → {message:{content}} (ollama /api/chat)
        Ollama,
        /// POST {model, messages, max_tokens} → {choices:[{message:{content}}]}
        OpenAI,
        /// POST {model, max_tokens, system, messages} with `x-api-key` +
        /// `anthropic-version` → {content:[{type:"text",text}]}
        Anthropic,
        /// POST {system_instruction, contents, generationConfig} to
        /// `…/models/<model>:generateContent?key=…` →
        /// {candidates:[{content:{parts:[{text}]}}]}
        Gemini,
    }

    #[cfg(feature = "llm-http")]
    impl HttpChat {
        /// Timeout override from the environment (`PHYSIS_LLM_TIMEOUT_SECS`).
        fn timeout(&self) -> Duration {
            physis_config::env::system()
                .get("PHYSIS_LLM_TIMEOUT_SECS")
                .and_then(|v| v.trim().parse().ok())
                .map(Duration::from_secs)
                .unwrap_or(self.timeout)
        }

        /// Request body for this flavor. Message roles are `system` / `user`
        /// only: the callers in this workspace never need multi-turn history,
        /// and a bounded prompt is what keeps the cost predictable.
        ///
        /// Thinking models get `think` from `PHYSIS_LLM_THINK` per call
        /// (`0|false|off` disables the trace): the trace lands in a separate
        /// response field we discard, and thinking models spend the token
        /// budget reasoning instead of answering — machine-readable callers
        /// (grade: single JSON object) otherwise get prose with no JSON.
        pub fn body(&self, system: &str, user: &str) -> String {
            let think = !matches!(
                physis_config::env::system()
                    .get("PHYSIS_LLM_THINK")
                    .map(|v| v.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("0") | Some("false") | Some("off") | Some("no")
            );
            let messages = serde_json::json!([
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ]);
            match self.flavor {
                ChatFlavor::Ollama => {
                    let mut options = serde_json::json!({
                        "temperature": self.temperature,
                        "num_predict": self.max_tokens,
                    });
                    // The served context window. Ollama defaults to
                    // a small num_ctx (4096 on many models), which a
                    // bounded-but-large prompt — a whole source file —
                    // exceeds. `PHYSIS_LLM_NUM_CTX` raises it.
                    if let Some(num_ctx) = physis_config::env::system()
                        .get("PHYSIS_LLM_NUM_CTX")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                    {
                        options["num_ctx"] = serde_json::json!(num_ctx);
                    }
                    serde_json::json!({
                        "model": self.model,
                        "messages": messages,
                        "stream": false,
                        "think": think,
                        "options": options,
                    })
                    .to_string()
                }
                ChatFlavor::OpenAI => {
                    let mut body = serde_json::json!({
                        "model": self.model,
                        "messages": messages,
                        "max_tokens": self.max_tokens,
                        "temperature": self.temperature,
                    });
                    // Same thinking control as the Ollama flavor,
                    // through the unified `reasoning` parameter the
                    // OpenAI-compatible routers (OpenRouter and its
                    // proxies) accept: a thinking model otherwise
                    // spends the whole token budget reasoning and
                    // never answers.
                    if !think {
                        body["reasoning"] = serde_json::json!({"effort": "none"});
                    }
                    body.to_string()
                }
                ChatFlavor::Anthropic => serde_json::json!({
                    "model": self.model,
                    "max_tokens": self.max_tokens,
                    "temperature": self.temperature,
                    // Anthropic takes the system prompt out of `messages`.
                    "system": system,
                    "messages": [{"role": "user", "content": user}],
                })
                .to_string(),
                ChatFlavor::Gemini => serde_json::json!({
                    "system_instruction": {"parts": [{"text": system}]},
                    "contents": [{"role": "user", "parts": [{"text": user}]}],
                    "generationConfig": {
                        "maxOutputTokens": self.max_tokens,
                        "temperature": self.temperature,
                    },
                })
                .to_string(),
            }
        }

        /// Request body with attachments. Text-only calls keep using
        /// [`Self::body`]; a call with media must place each part where that
        /// flavour expects it, and refuse a kind the wire cannot carry instead
        /// of sending it as text.
        pub fn body_media(
            &self,
            system: &str,
            user: &str,
            media: &[MediaPart],
        ) -> Result<String, String> {
            if media.is_empty() {
                return Ok(self.body(system, user));
            }
            for part in media {
                if !self.flavor.wire_supports(part.kind) {
                    return Err(format!("{:?} cannot carry {:?}", self.flavor, part.kind));
                }
            }
            let think = !matches!(
                physis_config::env::system()
                    .get("PHYSIS_LLM_THINK")
                    .map(|v| v.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("0") | Some("false") | Some("off") | Some("no")
            );
            let body = match self.flavor {
                ChatFlavor::OpenAI => {
                    let mut content: Vec<serde_json::Value> =
                        vec![serde_json::json!({"type": "text", "text": user})];
                    for part in media {
                        match part.kind {
                            MediaKind::Image => content.push(serde_json::json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:{};base64,{}", part.mime, part.data_b64)}
                            })),
                            MediaKind::Audio => {
                                let format = Self::audio_format(&part.mime)?;
                                content.push(serde_json::json!({
                                    "type": "input_audio",
                                    "input_audio": {"data": part.data_b64, "format": format}
                                }));
                            }
                        }
                    }
                    let mut body = serde_json::json!({
                        "model": self.model,
                        "messages": [
                            {"role": "system", "content": system},
                            {"role": "user", "content": content}
                        ],
                        "max_tokens": self.max_tokens,
                        "temperature": self.temperature,
                    });
                    if !think {
                        body["reasoning"] = serde_json::json!({"effort": "none"});
                    }
                    body
                }
                ChatFlavor::Anthropic => {
                    let mut blocks: Vec<serde_json::Value> =
                        vec![serde_json::json!({"type": "text", "text": user})];
                    for part in media {
                        blocks.push(serde_json::json!({
                            "type": "image",
                            "source": {"type": "base64", "media_type": part.mime, "data": part.data_b64}
                        }));
                    }
                    serde_json::json!({
                        "model": self.model,
                        "max_tokens": self.max_tokens,
                        "temperature": self.temperature,
                        "system": system,
                        "messages": [{"role": "user", "content": blocks}],
                    })
                }
                ChatFlavor::Gemini => {
                    let mut parts: Vec<serde_json::Value> = vec![serde_json::json!({"text": user})];
                    for part in media {
                        parts.push(serde_json::json!({
                            "inline_data": {"mime_type": part.mime, "data": part.data_b64}
                        }));
                    }
                    serde_json::json!({
                        "system_instruction": {"parts": [{"text": system}]},
                        "contents": [{"role": "user", "parts": parts}],
                        "generationConfig": {
                            "maxOutputTokens": self.max_tokens,
                            "temperature": self.temperature,
                        },
                    })
                }
                ChatFlavor::Ollama => {
                    let images: Vec<&str> = media
                        .iter()
                        .filter(|p| p.kind == MediaKind::Image)
                        .map(|p| p.data_b64.as_str())
                        .collect();
                    serde_json::json!({
                        "model": self.model,
                        "messages": [
                            {"role": "system", "content": system},
                            {"role": "user", "content": user, "images": images}
                        ],
                        "stream": false,
                        "think": think,
                    })
                }
            };
            Ok(body.to_string())
        }

        /// One chat call with attachments. Same auth path as [`Self::chat`].
        pub fn chat_media(
            &self,
            system: &str,
            user: &str,
            media: &[MediaPart],
        ) -> Result<String, String> {
            let body = self.body_media(system, user, media)?;
            match self.flavor {
                ChatFlavor::Anthropic | ChatFlavor::Gemini => {
                    let headers = self.auth_headers();
                    if headers.is_empty() {
                        return Err(format!(
                            "{} chat requires a key",
                            if matches!(self.flavor, ChatFlavor::Anthropic) {
                                "anthropic"
                            } else {
                                "gemini"
                            }
                        ));
                    }
                    let raw = post_json_with(&self.endpoint, &body, self.timeout(), &headers)?;
                    Self::parse_reply(self.flavor, &raw)
                }
                _ => {
                    let raw =
                        post_json(&self.endpoint, &body, self.timeout(), self.auth.as_deref())?;
                    Self::parse_reply(self.flavor, &raw)
                }
            }
        }

        /// OpenAI's chat API names audio by container, not MIME type. Anything
        /// else is refused rather than guessed.
        #[cfg(feature = "llm-http")]
        fn audio_format(mime: &str) -> Result<&'static str, String> {
            match mime.split(';').next().unwrap_or("").trim() {
                "audio/wav" | "audio/x-wav" | "audio/wave" => Ok("wav"),
                "audio/mpeg" | "audio/mp3" => Ok("mp3"),
                other => Err(format!(
                    "openai chat accepts wav or mp3 audio, not {other:?}"
                )),
            }
        }

        /// Extract the assistant text from a response body for this flavor.
        /// Pure, so the shapes are unit-tested without a server.
        pub fn parse_reply(flavor: ChatFlavor, body: &str) -> Result<String, String> {
            let v: serde_json::Value =
                serde_json::from_str(body).map_err(|e| format!("bad JSON from model: {e}"))?;
            if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
                return Err(format!("model error: {err}"));
            }
            let text = match flavor {
                ChatFlavor::Ollama => v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_str()),
                ChatFlavor::OpenAI => v
                    .get("choices")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("message"))
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_str()),
                ChatFlavor::Anthropic => {
                    v.get("content")
                        .and_then(|c| c.as_array())
                        .and_then(|blocks| {
                            blocks.iter().find_map(|b| {
                                (b.get("type").and_then(|t| t.as_str()) == Some("text"))
                                    .then(|| b.get("text").and_then(|t| t.as_str()))
                                    .flatten()
                            })
                        })
                }
                ChatFlavor::Gemini => v
                    .get("candidates")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("content"))
                    .and_then(|c| c.get("parts"))
                    .and_then(|p| p.get(0))
                    .and_then(|p| p.get("text"))
                    .and_then(|t| t.as_str()),
            };
            match text {
                Some(t) if !t.trim().is_empty() => Ok(t.to_string()),
                _ => Err("model returned no content".to_string()),
            }
        }

        /// Auth headers for flavors that do not use bearer auth. Public so the
        /// wire contract is testable without a server, and so no caller can
        /// quietly re-invent a key-in-URL variant.
        pub fn auth_headers(&self) -> Vec<(String, String)> {
            let Some(key) = self.auth.as_ref() else {
                return Vec::new();
            };
            match self.flavor {
                ChatFlavor::Anthropic => vec![
                    ("x-api-key".to_string(), key.clone()),
                    ("anthropic-version".to_string(), "2023-06-01".to_string()),
                ],
                ChatFlavor::Gemini => vec![("x-goog-api-key".to_string(), key.clone())],
                // Bearer-for flavors are handled by `post_json`'s auth
                // parameter; an empty list here is honest, not a fallback.
                ChatFlavor::OpenAI | ChatFlavor::Ollama => Vec::new(),
            }
        }

        /// One attempt. Errors are returned, never swallowed: a caller that
        /// asked a model a question must be able to say why it got no answer.
        pub fn chat(&self, system: &str, user: &str) -> Result<String, String> {
            let body = self.body(system, user);
            match self.flavor {
                ChatFlavor::Anthropic | ChatFlavor::Gemini => {
                    let headers = self.auth_headers();
                    if headers.is_empty() {
                        return Err(format!(
                            "{} chat requires a key",
                            if matches!(self.flavor, ChatFlavor::Anthropic) {
                                "anthropic"
                            } else {
                                "gemini"
                            }
                        ));
                    }
                    let raw = post_json_with(&self.endpoint, &body, self.timeout(), &headers)?;
                    Self::parse_reply(self.flavor, &raw)
                }
                _ => {
                    let raw =
                        post_json(&self.endpoint, &body, self.timeout(), self.auth.as_deref())?;
                    Self::parse_reply(self.flavor, &raw)
                }
            }
        }
    }

    impl HttpEmbed {
        fn timeout(&self) -> Duration {
            physis_config::env::system()
                .get("PHYSIS_EMBED_TIMEOUT_SECS")
                .and_then(|v| v.trim().parse().ok())
                .map(Duration::from_secs)
                .unwrap_or(self.timeout)
        }

        /// One attempt. Empty result = failure (never trusted by callers).
        fn embed_once(&self, text: &str) -> Vec<f32> {
            let body = match self.flavor {
                Flavor::Ollama => format!(
                    r#"{{"model":"{}","prompt":{}}}"#,
                    self.model,
                    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
                ),
                Flavor::OpenAI => format!(
                    r#"{{"model":"{}","input":{}}}"#,
                    self.model,
                    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
                ),
            };
            let resp = match self.post(&body) {
                Ok(r) => r,
                Err(_) => return vec![], // honest empty → caller labels degradation
            };
            let v: serde_json::Value = serde_json::from_str(&resp).unwrap_or_default();
            let emb = match self.flavor {
                Flavor::Ollama => v.get("embedding").and_then(|e| e.as_array()),
                Flavor::OpenAI => v
                    .get("data")
                    .and_then(|d| d.get(0))
                    .and_then(|d| d.get("embedding"))
                    .and_then(|e| e.as_array()),
            };
            let Some(arr) = emb else { return vec![] };
            let mut out: Vec<f32> = arr
                .iter()
                .filter_map(|x| x.as_f64().map(|f| f as f32))
                .collect();
            let norm: f32 = out.iter().map(|x| x * x).sum::<f32>().sqrt();
            if norm > 0.0 {
                for x in &mut out {
                    *x /= norm;
                }
            }
            out
        }
    }

    impl Embed for HttpEmbed {
        fn embed(&self, text: &str) -> Vec<f32> {
            // One retry: a cold model load can exceed the timeout on the
            // first call and then serve fine. Empty result is never trusted.
            let first = self.embed_once(text);
            if first.is_empty() {
                self.embed_once(text)
            } else {
                first
            }
        }
        fn dimension(&self) -> usize {
            self.dim
        }
    }
}

// --- selection cascade --------------------------------------------------------

/// Which embedder [`select`] chose. Returned alongside so every caller can
/// *report* what it is running on instead of assuming. `semantic: false` for
/// the lexical baseline — it cannot pass the disjoint probes by construction.
pub struct Selected {
    pub embedder: Box<dyn Embed>,
    pub label: &'static str,
    pub semantic: bool,
}

impl std::fmt::Debug for Selected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selected")
            .field("label", &self.label)
            .field("semantic", &self.semantic)
            .field("dimension", &self.embedder.dimension())
            .finish()
    }
}

/// Resolve an embedder, newest-honest-first:
/// 1. `PHYSIS_EMBEDDER=none|random-projection|rp` — explicit offline override.
/// 2. `PHYSIS_EMBEDDER=local|embedding` — the registered local embedder
///    factory (WO-3: `physis-runtime` installs a candle `LocalEmbedder`
///    when `physis-cognition`'s `embed-local` feature is compiled in and
///    the config requests it). Must pass the disjoint probes; a model that
///    loads yet emits noise is skipped, not trusted.
/// 3. `PHYSIS_OLLAMA_URL` (default `http://127.0.0.1:11434`) +
///    `PHYSIS_EMBED_MODEL` (default `nomic-embed-text:latest`) — must answer
///    AND pass the disjoint probes; a server that responds with garbage is
///    skipped, not trusted.
/// 3. `PHYSIS_OPENAI_URL` + `PHYSIS_OPENAI_KEY` — OpenAI-compatible.
/// 4. Random projection, labelled `"random-projection"` — the supported
///    offline mode (deterministic, model-free, coarser).
///
/// Never returns an error: absence of a model is a labelled degradation,
/// not a failure.
pub fn select(dim: usize) -> Selected {
    let cache = physis_config::env::system()
        .get("PHYSIS_EMBED_CACHE_DIR")
        .map(PathBuf::from);
    select_with_cache(dim, cache.as_deref(), None)
}

/// As [`select`], with an explicit disk-cache dir for model backends
/// (`None` = process-local memo only) and an optional local-embedder factory.
/// The dir is namespaced per model tag by the cache itself; callers pass one
/// shared dir (e.g. the workspace `embed-cache`).
///
/// `local_factory` is how the caller that owns both this crate and
/// `physis-cognition` inverts that dependency: it constructs the embedder and
/// hands the factory over as a value, so two runtimes with different backends
/// can coexist in one process. `None` means no local embedder is available and
/// a `local`/`embedding` override degrades to the labelled baseline.
#[cfg_attr(not(feature = "embed-http"), allow(unused_variables))]
pub fn select_with_cache(
    dim: usize,
    cache_dir: Option<&Path>,
    local_factory: Option<&LocalEmbedderFactory>,
) -> Selected {
    select_with_cache_env(dim, cache_dir, local_factory, &physis_config::env::system())
}

/// As [`select_with_cache`], with the environment supplied by the caller.
///
/// Backend selection reads `PHYSIS_EMBEDDER`, `PHYSIS_OPENAI_*`,
/// `PHYSIS_OLLAMA_URL` and `PHYSIS_EMBED_MODEL`. Injecting the environment is
/// what lets two embedder selections in one process target different providers
/// instead of racing over process-global variables.
#[cfg_attr(not(feature = "embed-http"), allow(unused_variables))]
pub fn select_with_cache_env(
    dim: usize,
    cache_dir: Option<&Path>,
    local_factory: Option<&LocalEmbedderFactory>,
    env: &dyn physis_config::env::Env,
) -> Selected {
    let override_ = env.get("PHYSIS_EMBEDDER").unwrap_or_default();
    let ov = override_.trim().to_ascii_lowercase();
    if matches!(
        ov.as_str(),
        "none" | "random-projection" | "random_projection" | "rp"
    ) {
        return Selected {
            embedder: Box::new(RandomProjectionEmbedder::new(dim)),
            label: "random-projection",
            semantic: false,
        };
    }

    // WO-3 local embedder: `PHYSIS_EMBEDDER=local|embedding` selects the
    // factory supplied by the caller. Absent one — the default when
    // `embed-local` is not compiled or the runtime wired nothing — this
    // degrades to the labelled random-projection baseline, so feature-off
    // behaviour is byte-identical.
    if matches!(ov.as_str(), "local" | "embedding") {
        if let Some(factory) = local_factory {
            let memo: Box<dyn Embed> = Box::new(MemoEmbedder::new(factory()));
            let wrapped: Box<dyn Embed> = match cache_dir {
                Some(dir) => Box::new(DiskMemoEmbedder::new(
                    memo,
                    dir.to_path_buf(),
                    "embed:bge-small",
                )),
                None => memo,
            };
            // Self-test the wrapped backend (cache layers pass through): the local
            // embedder must clear the lexically-disjoint probes or it is skipped.
            if semantic_self_test(&*wrapped) {
                return Selected {
                    embedder: wrapped,
                    label: "embed:bge-small",
                    semantic: true,
                };
            }
        }
        // An explicit `local`/`embedding` request that cannot be satisfied
        // degrades to the labelled baseline — never to a different backend.
        // With `embed-http` compiled by default, falling through here used to
        // jump to Ollama and label the result `ollama` (caught by
        // `local_embedder_seam`, 2026-11-06).
        return Selected {
            embedder: Box::new(RandomProjectionEmbedder::new(dim)),
            label: "random-projection",
            semantic: false,
        };
    }

    #[cfg(feature = "embed-http")]
    {
        // Layering, inner-first: process memo (µs) → disk memo (ms) → HTTP.
        let wrap = |tag: String, e: Box<dyn Embed>| -> Box<dyn Embed> {
            let memo: Box<dyn Embed> = Box::new(MemoEmbedder::new(e));
            match cache_dir {
                Some(dir) => Box::new(DiskMemoEmbedder::new(memo, dir.to_path_buf(), tag)),
                None => memo,
            }
        };
        // OpenAI-compatible first when a key is present (explicit choice).
        if let (Some(url), Some(key)) = (env.get("PHYSIS_OPENAI_URL"), env.get("PHYSIS_OPENAI_KEY"))
        {
            let model = env.get_or("PHYSIS_OPENAI_MODEL", "text-embedding-3-small");
            let e = http::HttpEmbed {
                endpoint: format!("{}/embeddings", url.trim_end_matches('/')),
                model,
                dim,
                flavor: http::Flavor::OpenAI,
                timeout: std::time::Duration::from_secs(10),
                auth: Some(key),
            };
            // Self-test the WRAPPED backend (memo layers pass through, so
            // this both validates the model and warms the cache): repeat
            // processes then hit disk instead of re-paying 9 embeds/start.
            let wrapped = wrap(format!("openai:{}", e.model), Box::new(e));
            if semantic_self_test(&*wrapped) {
                return Selected {
                    embedder: wrapped,
                    label: "openai-compatible",
                    semantic: true,
                };
            }
        }
        let url = env.get_or("PHYSIS_OLLAMA_URL", "http://127.0.0.1:11434");
        let model = env.get_or("PHYSIS_EMBED_MODEL", "nomic-embed-text:latest");
        let e = http::HttpEmbed {
            endpoint: format!("{}/api/embeddings", url.trim_end_matches('/')),
            model: model.clone(),
            dim,
            flavor: http::Flavor::Ollama,
            timeout: std::time::Duration::from_secs(10),
            auth: None,
        };
        // Same: wrap first, test the wrapped backend (cache-warming).
        let wrapped = wrap(format!("ollama:{}", e.model), Box::new(e));
        if semantic_self_test(&*wrapped) {
            return Selected {
                embedder: wrapped,
                label: "ollama",
                semantic: true,
            };
        }
    }

    Selected {
        embedder: Box::new(RandomProjectionEmbedder::new(dim)),
        label: "random-projection",
        semantic: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e() -> RandomProjectionEmbedder {
        RandomProjectionEmbedder::new(384)
    }

    // `select_with_cache` reads the process-global `PHYSIS_EMBEDDER` env var and
    // the local-embedder factory hook is process-global too. Only the tests
    // below mutate these, but Cargo's default parallel test runner races
    // `std::env::set_var` across threads (a documented data race for env). This
    // lock serializes exactly the env-mutating tests so none observes a
    // half-written override from a sibling thread. No other test reads
    // `PHYSIS_EMBEDDER`, so the guard is scoped tightly and stays dependency-free.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn deterministic_and_unit_length() {
        let e = e();
        let a = e.embed("hello world");
        let b = e.embed("hello world");
        assert_eq!(a, b, "same input must give same vector");
        let n: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-4, "not unit length: {n}");
    }

    #[test]
    fn related_texts_closer_than_unrelated() {
        let e = e();
        let a = e.embed("spindle motor overheated and tripped");
        let b = e.embed("thermal fault shut down the drive");
        let d = e.embed("invoice payment terms net thirty days");
        assert!(
            cosine(&a, &b) > cosine(&a, &d),
            "LSH baseline must co-score related texts"
        );
    }

    #[test]
    fn random_projection_fails_the_semantic_probe() {
        // The disjoint probes must reject the lexical hasher — that is the
        // whole honesty mechanism. If this ever passes, the probes broke.
        assert!(!semantic_self_test(&e()));
    }

    /// Local TCP-listener harness for `HttpEmbed::post`. No network, no
    /// model: one connection, one canned response, then close.
    #[cfg(feature = "embed-http")]
    mod http_tests {
        use super::http::{Flavor, HttpEmbed};
        use super::Embed;
        use std::io::Write;
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        /// Serve `reply` once; return the port. Panics the test (not the
        /// server) if the listener misbehaves — test-only code.
        fn serve_once(reply: Vec<u8>, hold: Option<Duration>) -> u16 {
            let ln = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let port = ln.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (mut s, _) = ln.accept().expect("accept");
                if let Some(d) = hold {
                    std::thread::sleep(d);
                    return;
                }
                let mut buf = [0u8; 4096];
                use std::io::Read;
                let _ = s.read(&mut buf); // consume the request, ignore content
                let _ = s.write_all(&reply);
            });
            port
        }

        fn client(port: u16) -> HttpEmbed {
            HttpEmbed {
                endpoint: format!("http://127.0.0.1:{port}/api/embeddings"),
                model: "probe".into(),
                dim: 768,
                flavor: Flavor::Ollama,
                timeout: Duration::from_millis(800),
                auth: None,
            }
        }

        #[test]
        fn valid_ollama_shape_returns_normalized_vector() {
            let body = r#"{"embedding":[3.0,4.0]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes();
            let v = client(serve_once(reply, None)).embed("x");
            assert_eq!(v.len(), 2);
            let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((n - 1.0).abs() < 1e-5, "must be unit length, got {n}");
            assert!((v[0] - 0.6).abs() < 1e-5 && (v[1] - 0.8).abs() < 1e-5);
        }

        #[test]
        fn valid_chunked_response_dechunks() {
            let body = r#"{"embedding":[1.0,0.0]}"#;
            let chunked = format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len());
            let reply = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunked}")
                .into_bytes();
            let v = client(serve_once(reply, None)).embed("x");
            assert_eq!(v.len(), 2, "chunked body must de-chunk, got {v:?}");
            assert!((v[0] - 1.0).abs() < 1e-5);
        }

        #[test]
        fn garbage_bytes_yield_empty_never_trusted() {
            let v = client(serve_once(b"this is not http at all".to_vec(), None)).embed("x");
            assert!(v.is_empty(), "garbage must degrade to empty, got {v:?}");
        }

        #[test]
        fn truncated_chunked_body_yields_empty() {
            // Declares 200 bytes, delivers 5, then the socket closes.
            let reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nc8\r\n{\"emb".to_vec();
            let v = client(serve_once(reply, None)).embed("x");
            assert!(
                v.is_empty(),
                "truncated chunk must degrade to empty, got {v:?}"
            );
        }

        #[test]
        fn empty_200_yields_empty() {
            let reply =
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
            let v = client(serve_once(reply, None)).embed("x");
            assert!(v.is_empty());
        }

        #[test]
        fn wrong_json_shape_yields_empty() {
            let body = r#"{"nope":[1.0,2.0]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes();
            let v = client(serve_once(reply, None)).embed("x");
            assert!(
                v.is_empty(),
                "missing embedding field must degrade to empty"
            );
        }

        #[test]
        fn hanging_server_hits_timeout_and_yields_empty() {
            // embed() retries once on empty, so worst case ~2x timeout.
            let port = serve_once(vec![], Some(Duration::from_secs(30)));
            // Use a short client timeout; guard against an env override
            // stretching it (CI hermeticity over speed here).
            if std::env::var("PHYSIS_EMBED_TIMEOUT_SECS").is_ok() {
                eprintln!("skipping hang test: PHYSIS_EMBED_TIMEOUT_SECS overrides client timeout");
                return;
            }
            let t = Instant::now();
            let v = client(port).embed("x");
            assert!(v.is_empty(), "hung server must degrade to empty");
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "hung server must fail fast-ish, took {:?}",
                t.elapsed()
            );
        }
    }

    #[test]
    fn memo_returns_same_and_grows() {
        let m = MemoEmbedder::new(Box::new(e()));
        let a = m.embed("alpha");
        let b = m.embed("alpha");
        assert_eq!(a, b);
        assert_eq!(m.memo_len(), 1);
    }

    /// Counting fake backend for disk-memo tests (no network, no model).
    struct Counting {
        calls: Mutex<usize>,
        dim: usize,
    }
    impl Embed for Counting {
        fn embed(&self, text: &str) -> Vec<f32> {
            *self.calls.lock().unwrap() += 1;
            let n: f32 = text.len() as f32;
            vec![n, n + 1.0, n + 2.0]
        }
        fn dimension(&self) -> usize {
            self.dim
        }
    }

    fn tmpdir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("physis-diskmemo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[cfg(unix)]
    #[test]
    fn disk_memo_never_overwrites_a_shared_temp_symlink_target() {
        let dir = tmpdir("temp-symlink");
        std::fs::create_dir_all(&dir).unwrap();
        let unrelated = dir.join("unrelated.txt");
        std::fs::write(&unrelated, "preserve").unwrap();
        let memo = DiskMemoEmbedder::new(
            Box::new(Counting {
                calls: Mutex::new(0),
                dim: 3,
            }),
            dir.clone(),
            "tag",
        );
        std::os::unix::fs::symlink(&unrelated, memo.slot("hello").with_extension("tmp")).unwrap();
        let vector = memo.embed("hello");
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"preserve");
        assert_eq!(memo.read_slot(&memo.slot("hello")), Some(vector.clone()));
        assert!(
            std::fs::symlink_metadata(memo.slot("hello").with_extension("tmp"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(memo.embed("hello"), vector);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disk_memo_caches_across_instances() {
        let dir = tmpdir("persist");
        let a = DiskMemoEmbedder::new(
            Box::new(Counting {
                calls: Mutex::new(0),
                dim: 3,
            }),
            dir.clone(),
            "tag",
        );
        let v1 = a.embed("hello");
        assert_eq!(a.disk_len(), 1);
        let v2 = a.embed("hello"); // process hit (same instance)
        assert_eq!(v1, v2);
        // Fresh instance over the same dir: must hit disk, zero backend calls.
        let b_calls = std::sync::Arc::new(Mutex::new(0usize));
        struct Probe {
            calls: std::sync::Arc<Mutex<usize>>,
        }
        impl Embed for Probe {
            fn embed(&self, text: &str) -> Vec<f32> {
                *self.calls.lock().unwrap() += 1;
                vec![text.len() as f32, 0.0, 0.0]
            }
            fn dimension(&self) -> usize {
                3
            }
        }
        let b = DiskMemoEmbedder::new(
            Box::new(Probe {
                calls: b_calls.clone(),
            }),
            dir.clone(),
            "tag",
        );
        let v3 = b.embed("hello");
        assert_eq!(v1, v3, "disk hit must return the stored vector");
        assert_eq!(
            *b_calls.lock().unwrap(),
            0,
            "disk hit must not call the backend"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_memo_namespaces_by_tag_and_ignores_corruption() {
        let dir = tmpdir("ns");
        let mk = |tag: &str| {
            DiskMemoEmbedder::new(
                Box::new(Counting {
                    calls: Mutex::new(0),
                    dim: 3,
                }),
                dir.clone(),
                tag,
            )
        };
        let a = mk("model-a");
        let b = mk("model-b");
        a.embed("same text");
        b.embed("same text");
        assert_eq!(a.disk_len(), 2, "different tags must not share slots");
        // Corrupt one slot: recompute, never trust.
        let slot = a.slot("same text");
        std::fs::write(&slot, b"garbage!!").unwrap();
        let v = a.embed("same text");
        assert_eq!(
            v,
            vec![9.0, 10.0, 11.0],
            "corrupt slot must recompute, got {v:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_memo_ragged_file_recomputes() {
        let dir = tmpdir("ragged");
        let a = DiskMemoEmbedder::new(
            Box::new(Counting {
                calls: Mutex::new(0),
                dim: 3,
            }),
            dir.clone(),
            "t",
        );
        let slot = a.slot("x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&slot, vec![0u8; 5]).unwrap(); // not a whole number of f32s
        let v = a.embed("x");
        assert_eq!(v.len(), 3, "ragged file must recompute, got {v:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_memo_truncated_and_corrupt_slots_recompute() {
        let dir = tmpdir("whole-float-truncation");
        let a = DiskMemoEmbedder::new(
            Box::new(Counting {
                calls: Mutex::new(0),
                dim: 3,
            }),
            dir.clone(),
            "t",
        );
        let expected = a.embed("x");
        let slot = a.slot("x");
        let mut bytes = std::fs::read(&slot).unwrap();
        bytes.truncate(bytes.len() - 4);
        std::fs::write(&slot, bytes).unwrap();

        let actual = a.embed("x");
        assert_eq!(
            actual, expected,
            "truncated slot must recompute, got {actual:?}"
        );

        let mut bytes = std::fs::read(&slot).unwrap();
        bytes[DISK_SLOT_HEADER_LEN] ^= 1;
        std::fs::write(&slot, bytes).unwrap();
        let actual = a.embed("x");
        assert_eq!(
            actual, expected,
            "corrupt slot must recompute, got {actual:?}"
        );

        let legacy: Vec<u8> = [9.0f32, 8.0]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        std::fs::write(&slot, legacy).unwrap();
        let actual = a.embed("x");
        assert_eq!(
            actual, expected,
            "legacy raw-f32 slot must recompute, got {actual:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_memo_preserves_model_tag_identity_and_full_text_key() {
        struct Fixed {
            calls: std::sync::Arc<Mutex<usize>>,
            value: f32,
        }
        impl Embed for Fixed {
            fn embed(&self, _text: &str) -> Vec<f32> {
                *self.calls.lock().unwrap() += 1;
                vec![self.value, self.value + 1.0, self.value + 2.0]
            }
            fn dimension(&self) -> usize {
                3
            }
        }

        let dir = tmpdir("tag-identity");
        let first_calls = std::sync::Arc::new(Mutex::new(0));
        let second_calls = std::sync::Arc::new(Mutex::new(0));
        let first = DiskMemoEmbedder::new(
            Box::new(Fixed {
                calls: first_calls.clone(),
                value: 1.0,
            }),
            dir.clone(),
            "model:a",
        );
        let second = DiskMemoEmbedder::new(
            Box::new(Fixed {
                calls: second_calls.clone(),
                value: 4.0,
            }),
            dir.clone(),
            "model/a",
        );

        let first_vector = first.embed("same text");
        let second_vector = second.embed("same text");
        assert_ne!(
            first_vector, second_vector,
            "distinct model tags must not share vectors"
        );
        assert_eq!(
            *second_calls.lock().unwrap(),
            1,
            "tag collision must call its own backend"
        );
        assert_eq!(second.embed("same text"), second_vector);
        assert_eq!(
            *second_calls.lock().unwrap(),
            1,
            "same tag/text must hit cache"
        );

        let other_text = second.embed("different text");
        assert_eq!(
            other_text, second_vector,
            "the fixture backend is text-independent"
        );
        assert_eq!(
            *second_calls.lock().unwrap(),
            2,
            "different text must use a different slot"
        );
        assert_eq!(*first_calls.lock().unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression for the reported-width-vs-emitted-width cache bug: a backend
    /// told `dim = 768` (the runtime's `DEFAULT_EMBED_DIM`) that actually emits
    /// 1024-wide vectors (e.g. `lfm2.5-embedding` behind the HTTP leg) must
    /// still cache — the second read must hit, not recompute.
    #[test]
    fn disk_memo_caches_when_emitted_width_differs_from_reported_dim() {
        /// Reports one dimension, emits another — exactly the ollama case.
        struct Liar {
            reported: usize,
            emitted: usize,
            calls: Mutex<usize>,
        }
        impl Embed for Liar {
            fn embed(&self, _text: &str) -> Vec<f32> {
                *self.calls.lock().unwrap() += 1;
                let mut v = vec![0.0f32; self.emitted];
                v[0] = 1.0;
                v
            }
            fn dimension(&self) -> usize {
                self.reported
            }
        }
        let dir = tmpdir("width-mismatch");
        let calls = std::sync::Arc::new(Mutex::new(0usize));
        struct Shared {
            inner: std::sync::Arc<Mutex<usize>>,
        }
        impl Embed for Shared {
            fn embed(&self, _text: &str) -> Vec<f32> {
                *self.inner.lock().unwrap() += 1;
                let mut v = vec![0.0f32; 1024];
                v[0] = 1.0;
                v
            }
            fn dimension(&self) -> usize {
                768 // lies about the width, like HttpEmbed{dim} vs the model
            }
        }
        // Write with the "liar" backend.
        let a = DiskMemoEmbedder::new(
            Box::new(Liar {
                reported: 768,
                emitted: 1024,
                calls: Mutex::new(0),
            }),
            dir.clone(),
            "ollama:model",
        );
        let v1 = a.embed("hello");
        assert_eq!(v1.len(), 1024, "backend emits 1024 despite reporting 768");
        assert_eq!(a.disk_len(), 1, "the write must land on disk");
        // Fresh instance over the same dir must HIT, not recompute.
        let b = DiskMemoEmbedder::new(
            Box::new(Shared {
                inner: calls.clone(),
            }),
            dir.clone(),
            "ollama:model",
        );
        let v2 = b.embed("hello");
        assert_eq!(v2, v1, "cache hit must return the stored 1024-wide vector");
        assert_eq!(
            *calls.lock().unwrap(),
            0,
            "second read must hit the cache, not call the backend"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cosine_honest_on_mismatch() {
        assert_eq!(cosine(&[], &[1.0]), 0.0);
        assert_eq!(cosine(&[1.0, 0.0], &[1.0, 0.0]), 1.0);
    }

    #[test]
    fn select_never_fails_and_labels() {
        let _lock = ENV_LOCK.lock().unwrap();
        // With no override and (likely) no server reachable in CI, select
        // must still return the labelled baseline.
        std::env::set_var("PHYSIS_EMBEDDER", "rp");
        let s = select(384);
        assert_eq!(s.label, "random-projection");
        assert!(!s.semantic);
        assert_eq!(s.embedder.dimension(), 384);
        std::env::remove_var("PHYSIS_EMBEDDER");
    }

    /// Stub embedder that passes `semantic_self_test` by construction: every
    /// related probe text maps to the same unit basis vector (cosine 1.0) and
    /// every distractor to an orthogonal one (cosine 0.0), clearing the
    /// `SEMANTIC_PROBE_MARGIN` (0.05) with no weights or network.
    #[derive(Clone, Copy)]
    struct SelfTestStubEmbed {
        dim: usize,
    }
    impl Embed for SelfTestStubEmbed {
        fn embed(&self, text: &str) -> Vec<f32> {
            let mut v = vec![0.0f32; self.dim.max(2)];
            // Related probes share axis 0; distractors share axis 1.
            let axis = match text {
                "car"
                | "automobile"
                | "dog"
                | "puppy"
                | "spindle motor overheated and tripped"
                | "thermal fault shut down the drive" => 0,
                "banana" | "spreadsheet" | "invoice payment terms net thirty days" => 1,
                _ => 0,
            };
            v[axis] = 1.0;
            v
        }
        fn dimension(&self) -> usize {
            self.dim.max(2)
        }
    }

    #[test]
    fn local_embedder_seam() {
        let _lock = ENV_LOCK.lock().unwrap();

        // Branch 1: override "local" with no factory must degrade to the
        // labelled random-projection baseline (feature-off byte-identical).
        std::env::set_var("PHYSIS_EMBEDDER", "local");
        let s = select_with_cache(384, None, None);
        assert_eq!(
            s.label, "random-projection",
            "absent local factory must degrade"
        );
        assert!(!s.semantic);

        // Branch 2: supply a self-test-passing stub factory -> selected &
        // wrapped through the memo/cache pipeline. Passed by value, so there is
        // no global to register or clean up.
        let factory: LocalEmbedderFactory = Box::new(|| Box::new(SelfTestStubEmbed { dim: 2 }));
        let s = select_with_cache(2, None, Some(&factory));
        assert_eq!(
            s.label, "embed:bge-small",
            "local embedder must be selected"
        );
        assert!(s.semantic, "stub passed self-test -> semantic");
        assert_eq!(s.embedder.dimension(), 2);

        std::env::remove_var("PHYSIS_EMBEDDER");
    }
}

/// Live ollama test (`#[ignore]`d — needs a reachable model server):
/// cargo test -p physis-projection --lib -- --ignored --nocapture live_ollama
#[test]
#[ignore]
fn live_ollama_passes_semantic_probe_and_selects() {
    let s = select(768);
    println!(
        "selected: label={} semantic={} dim={}",
        s.label,
        s.semantic,
        s.embedder.dimension()
    );
    assert_eq!(s.label, "ollama", "expected live ollama; got {}", s.label);
    assert!(s.semantic);
    assert!(semantic_self_test(s.embedder.as_ref()));
}

#[cfg(all(test, feature = "llm-http"))]
mod chat_tests {
    // `PHYSIS_LLM_THINK` is process-wide, and cargo runs these tests on
    // parallel threads. Any test that writes it, or asserts on a body it
    // controls, must hold this lock or the value can flip mid-test.
    static THINK_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_think_env() -> std::sync::MutexGuard<'static, ()> {
        THINK_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    use super::http::{ChatFlavor, HttpChat};
    use std::time::Duration;

    fn chat(flavor: ChatFlavor) -> HttpChat {
        HttpChat {
            endpoint: "http://127.0.0.1:1/api/chat".into(),
            model: "m".into(),
            flavor,
            timeout: Duration::from_millis(50),
            auth: None,
            max_tokens: 64,
            temperature: 0.0,
        }
    }

    fn media(kind: super::http::MediaKind, mime: &str) -> super::http::MediaPart {
        super::http::MediaPart {
            kind,
            mime: mime.into(),
            data_b64: "aGVsbG8=".into(),
        }
    }

    #[test]
    fn media_bodies_place_attachments_where_each_wire_reads_them() {
        use super::http::MediaKind;
        let png = media(MediaKind::Image, "image/png");
        let openai = chat(ChatFlavor::OpenAI)
            .body_media("s", "u", std::slice::from_ref(&png))
            .expect("openai image");
        assert!(openai.contains("image_url"), "{openai}");
        assert!(openai.contains("data:image/png;base64,"), "{openai}");
        let anthropic = chat(ChatFlavor::Anthropic)
            .body_media("s", "u", std::slice::from_ref(&png))
            .expect("anthropic image");
        assert!(anthropic.contains("media_type"), "{anthropic}");
        let gemini = chat(ChatFlavor::Gemini)
            .body_media("s", "u", std::slice::from_ref(&png))
            .expect("gemini image");
        assert!(gemini.contains("inline_data"), "{gemini}");
        let ollama = chat(ChatFlavor::Ollama)
            .body_media("s", "u", std::slice::from_ref(&png))
            .expect("ollama image");
        assert!(ollama.contains("\"images\""), "{ollama}");
    }

    #[test]
    fn audio_is_refused_on_wires_that_cannot_carry_it() {
        use super::http::MediaKind;
        let wav = media(MediaKind::Audio, "audio/wav");
        assert!(chat(ChatFlavor::OpenAI)
            .body_media("s", "u", std::slice::from_ref(&wav))
            .expect("openai carries wav")
            .contains("input_audio"));
        assert!(chat(ChatFlavor::Gemini)
            .body_media("s", "u", std::slice::from_ref(&wav))
            .is_ok());
        for flavor in [ChatFlavor::Anthropic, ChatFlavor::Ollama] {
            let err = chat(flavor)
                .body_media("s", "u", std::slice::from_ref(&wav))
                .unwrap_err();
            assert!(err.contains("cannot carry"), "{flavor:?}: {err}");
        }
        // OpenAI's chat API only names wav/mp3; anything else is refused.
        let ogg = media(MediaKind::Audio, "audio/ogg");
        let err = chat(ChatFlavor::OpenAI)
            .body_media("s", "u", std::slice::from_ref(&ogg))
            .unwrap_err();
        assert!(err.contains("wav or mp3"), "{err}");
    }

    #[test]
    fn text_only_body_is_unchanged_by_the_media_path() {
        let _guard = lock_think_env();
        let plain = chat(ChatFlavor::OpenAI).body("s", "u");
        let via_media = chat(ChatFlavor::OpenAI)
            .body_media("s", "u", &[])
            .expect("empty media");
        assert_eq!(plain, via_media);
    }

    #[test]
    fn body_shape_per_flavor_and_quotes_are_escaped() {
        let ollama = chat(ChatFlavor::Ollama).body("sys", "say \"hi\"");
        let v: serde_json::Value = serde_json::from_str(&ollama).expect("valid JSON body");
        assert_eq!(v["stream"], serde_json::json!(false));
        assert_eq!(v["messages"][0]["role"], serde_json::json!("system"));
        assert_eq!(v["messages"][1]["content"], serde_json::json!("say \"hi\""));
        assert_eq!(v["options"]["num_predict"], serde_json::json!(64));
        let openai = chat(ChatFlavor::OpenAI).body("sys", "u");
        let v: serde_json::Value = serde_json::from_str(&openai).expect("valid JSON body");
        assert_eq!(v["max_tokens"], serde_json::json!(64));
        assert!(
            v.get("stream").is_none(),
            "OpenAI flavor does not send `stream`"
        );
    }

    #[test]
    fn think_flag_defaults_on_and_env_disables() {
        let _guard = lock_think_env();
        std::env::remove_var("PHYSIS_LLM_THINK");
        let v: serde_json::Value =
            serde_json::from_str(&chat(ChatFlavor::Ollama).body("s", "u")).unwrap();
        assert_eq!(v["think"], serde_json::json!(true));
        for off in ["0", "false", "off", "no", "OFF"] {
            std::env::set_var("PHYSIS_LLM_THINK", off);
            let v: serde_json::Value =
                serde_json::from_str(&chat(ChatFlavor::Ollama).body("s", "u")).unwrap();
            assert_eq!(v["think"], serde_json::json!(false), "off value {off}");
        }
        std::env::remove_var("PHYSIS_LLM_THINK");
    }

    #[test]
    fn parse_reply_reads_both_shapes_and_reports_failures() {
        let ollama = r#"{"message":{"role":"assistant","content":"hello"}}"#;
        assert_eq!(
            HttpChat::parse_reply(ChatFlavor::Ollama, ollama).unwrap(),
            "hello"
        );
        let openai = r#"{"choices":[{"message":{"content":"hi"}}]}"#;
        assert_eq!(
            HttpChat::parse_reply(ChatFlavor::OpenAI, openai).unwrap(),
            "hi"
        );

        assert!(HttpChat::parse_reply(ChatFlavor::Ollama, "not json").is_err());
        assert!(
            HttpChat::parse_reply(ChatFlavor::Ollama, r#"{"message":{"content":"  "}}"#).is_err()
        );
        assert!(
            HttpChat::parse_reply(ChatFlavor::Ollama, r#"{"error":"model not found"}"#)
                .unwrap_err()
                .contains("model not found")
        );
        assert!(HttpChat::parse_reply(ChatFlavor::OpenAI, r#"{"choices":[]}"#).is_err());
    }

    #[test]
    fn anthropic_and_gemini_shapes_are_wire_correct() {
        let a: serde_json::Value =
            serde_json::from_str(&chat(ChatFlavor::Anthropic).body("sys", "u")).unwrap();
        assert_eq!(a["system"], serde_json::json!("sys"));
        assert_eq!(a["messages"][0]["role"], serde_json::json!("user"));
        assert_eq!(a["max_tokens"], serde_json::json!(64));
        let g: serde_json::Value =
            serde_json::from_str(&chat(ChatFlavor::Gemini).body("s", "u")).unwrap();
        assert_eq!(
            g["system_instruction"]["parts"][0]["text"],
            serde_json::json!("s")
        );
        assert_eq!(g["contents"][0]["parts"][0]["text"], serde_json::json!("u"));
        assert_eq!(
            g["generationConfig"]["maxOutputTokens"],
            serde_json::json!(64)
        );

        assert_eq!(
            HttpChat::parse_reply(
                ChatFlavor::Anthropic,
                r#"{"content":[{"type":"text","text":"ok"}]}"#
            )
            .unwrap(),
            "ok"
        );
        assert_eq!(
            HttpChat::parse_reply(
                ChatFlavor::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"text":"ok"}]}}]}"#
            )
            .unwrap(),
            "ok"
        );
        assert!(HttpChat::parse_reply(
            ChatFlavor::Anthropic,
            r#"{"content":[{"type":"tool_use"}]}"#
        )
        .is_err());
        assert!(HttpChat::parse_reply(ChatFlavor::Gemini, r#"{"candidates":[]}"#).is_err());
    }

    #[test]
    fn native_auth_never_travels_in_the_url() {
        let mut gemini = chat(ChatFlavor::Gemini);
        gemini.auth = Some("secret-key".into());
        gemini.endpoint = "https://example.com/v1beta/models/m:generateContent".into();
        let headers = gemini.auth_headers();
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "x-goog-api-key" && v == "secret-key"),
            "{headers:?}"
        );
        assert!(
            !gemini.endpoint.contains("key="),
            "the endpoint must not carry a key: {}",
            gemini.endpoint
        );

        let mut anthropic = chat(ChatFlavor::Anthropic);
        anthropic.auth = Some("secret-key".into());
        let headers = anthropic.auth_headers();
        assert!(headers.iter().any(|(k, _)| k == "x-api-key"), "{headers:?}");
        assert!(
            headers.iter().any(|(k, _)| k == "anthropic-version"),
            "{headers:?}"
        );
        // OpenAI/Ollama use bearer auth inside post_json; no duplicate header.
        assert!(chat(ChatFlavor::OpenAI).auth_headers().is_empty());
    }

    #[test]
    fn an_unreachable_endpoint_errors_instead_of_hanging() {
        let err = chat(ChatFlavor::Ollama).chat("s", "u").unwrap_err();
        assert!(err.contains("connect") || err.contains("refused"), "{err}");
    }
}
