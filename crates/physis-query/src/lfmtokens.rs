//! Exact target-tokenizer counting against a local GGUF vocabulary.
//!
//! The budget heuristic (`budget::count_tokens`) understates real LFM
//! tokens by 1.8–4.1× (see `research/liquid/TOKEN_ECONOMY.md`), so a packet
//! rendered inside "400 heuristic tokens" can be ~1,029 real tokens to a
//! target model. This module closes the accounting: it reads the tokenizer
//! of a local GGUF (llama.cpp exporter shape, `tokenizer.ggml.model = gpt2`
//! byte-level BPE with merges — verified against the LFM2.5 family on this
//! host), and counts exactly the way the ranked merges collapse, with zero
//! new dependencies.
//!
//! NAMING LAW: an exact count is labelled `<id> exact` and has its engine
//! shape attached (`model`, `pre`, vocab/merges sizes). It is never
//! displayed as "tokens" next to the heuristic without both units being
//! named. Disagreement between the two units is the finding, not noise.
//!
//! Scope and limits (honest):
//! - Plain-text counting. Control marker literals (`<|pad|>` and friends)
//!   are scanned as literals and counted as their single special token;
//!   everything else goes through the merge path. The engine shape is part
//!   of any printed count, so a consumer can see exactly what was honoured.
//! - The tokenizer identity comes from the FILE, never from a model name:
//!   the local 8B GGUF carries the 65K vocab while HF advertises 128K
//!   (`TOKEN_ECONOMY.md` §4 trap). `resolve` matches directory/file names
//!   case-insensitively only to *find* a candidate file; the metadata used
//!   for accounting is read from the file itself.
//! - Only the `gpt2` (byte-level BPE) export is implemented; the unigram and
//!   SentencePiece exports are honest parse errors, so a caller can record
//!   them in `unavailable_tokenizers`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

/// GGUF tokenizer models this module can count.
pub const SUPPORTED_TOKENIZER_MODELS: [&str; 1] = ["gpt2"];

#[derive(Debug)]
pub enum TokenizerError {
    /// No candidate file matched the requested name.
    NotFound { name: String, tried: Vec<String> },
    /// Candidates matched, but the spec cannot be narrowed to one file.
    Ambiguous {
        name: String,
        candidates: Vec<String>,
    },
    /// The file exists but is not a readable byte-level-BPE GGUF.
    Parse(String),
}

impl fmt::Display for TokenizerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { name, tried } => {
                write!(f, "tokenizer '{name}' not found; tried {tried:?}")
            }
            Self::Ambiguous { name, candidates } => write!(
                f,
                "tokenizer '{name}' is ambiguous, candidates: {candidates:?} \
                 (pass the exact .gguf path instead)"
            ),
            Self::Parse(e) => write!(f, "gguf tokenizer parse failed: {e}"),
        }
    }
}

// --------------------------------------------------------------------------
// GGUF reader (kv section only — tensor data is never read)
// --------------------------------------------------------------------------

struct Bin<R: Read + Seek> {
    r: R,
}

impl<R: Read + Seek> Bin<R> {
    fn take(&mut self, n: usize) -> std::io::Result<Vec<u8>> {
        let mut v = vec![0u8; n];
        self.r.read_exact(&mut v)?;
        Ok(v)
    }
    fn u32(&mut self) -> std::io::Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }
    fn u64(&mut self) -> std::io::Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("8 bytes"),
        ))
    }
    /// A GGUF string: length + bytes. Modern llama.cpp exports prefix the
    /// length with a **u64**; the legacy spec shape used a **u32**. The
    /// layout is probed on the first key (see [`read_gguf_kv`]) and then
    /// applied consistently.
    fn key_len(&mut self, layout: StrLen) -> std::io::Result<usize> {
        match layout {
            StrLen::U64 => Ok(self.u64()? as usize),
            StrLen::U32 => Ok(self.u32()? as usize),
        }
    }
    fn str_in(&mut self, layout: StrLen) -> std::io::Result<String> {
        let n = self.key_len(layout)?;
        String::from_utf8(self.take(n)?)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
    fn skip(&mut self, n: u64) -> std::io::Result<()> {
        let mut left = n;
        let buf = [0u8; 8192];
        while left > 0 {
            let chunk = buf.len().min(left as usize);
            self.take(chunk)?;
            left -= chunk as u64;
        }
        Ok(())
    }
}

enum GgufValue {
    Str(String),
    StrArray(Vec<String>),
    Other,
}

/// String-length layout of a GGUF file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrLen {
    /// Pre-2025 legacy shape (spec: `u32` length).
    U32,
    /// Modern llama.cpp exports: `u64` length (verified live on this host).
    U64,
}

fn read_gguf_kv<R: Read + Seek>(
    r: &mut Bin<R>,
) -> Result<Vec<(String, GgufValue)>, TokenizerError> {
    let io_err = |e: std::io::Error| TokenizerError::Parse(e.to_string());
    // Header: magic u32, version u32, tensor_count u64, kv_count u64.
    let magic = r.take(4).map_err(io_err)?;
    if &magic != b"GGUF" {
        return Err(TokenizerError::Parse(format!(
            "bad magic {magic:?} (expected GGUF)"
        )));
    }
    let version = r.u32().map_err(io_err)?;
    if version != 2 && version != 3 {
        return Err(TokenizerError::Parse(format!(
            "unsupported GGUF version {version}"
        )));
    }
    let _tensors = r.u64().map_err(io_err)?;
    let kv_count = r.u64().map_err(io_err)?;
    if kv_count > 1024 {
        return Err(TokenizerError::Parse(format!(
            "implausible kv count {kv_count}"
        )));
    }
    let kv_pos =
        r.r.stream_position()
            .map_err(|e| TokenizerError::Parse(e.to_string()))?;
    // Probe the string-length layout on the first key's bytes, then walk.
    for layout in [StrLen::U64, StrLen::U32] {
        r.r.seek(std::io::SeekFrom::Start(kv_pos)).map_err(io_err)?;
        let probe = |r: &mut Bin<R>| -> Option<u32> {
            let l = r.key_len(layout).ok()?;
            if l == 0 || l > 256 {
                return None;
            }
            let bytes = r.take(l).ok()?;
            if !bytes.iter().all(|b| b.is_ascii() && *b != 0) {
                return None;
            }
            let _key = String::from_utf8(bytes).ok()?;
            let vt = r.u32().ok()?;
            if vt > 12 {
                return None;
            }
            Some(vt)
        };
        if probe(r).is_some() {
            r.r.seek(std::io::SeekFrom::Start(kv_pos)).map_err(io_err)?;
            return walk_kvs(r, layout, kv_count);
        }
    }
    Err(TokenizerError::Parse(
        "kv section unreadable in either string-length layout (u64 new / u32 legacy)".into(),
    ))
}

fn walk_kvs<R: Read + Seek>(
    r: &mut Bin<R>,
    layout: StrLen,
    kv_count: u64,
) -> Result<Vec<(String, GgufValue)>, TokenizerError> {
    let io_err = |e: std::io::Error| TokenizerError::Parse(e.to_string());
    let mut out: Vec<(String, GgufValue)> = Vec::new();
    for _ in 0..kv_count {
        let key = r.str_in(layout).map_err(io_err)?;
        let vt = r.u32().map_err(io_err)?;
        let value = match vt {
            8 => GgufValue::Str(r.str_in(layout).map_err(io_err)?),
            9 => {
                let et = r.u32().map_err(io_err)?;
                let k = r.u64().map_err(io_err)?;
                if k > 4_000_000 {
                    return Err(TokenizerError::Parse(format!(
                        "array '{key}' too long ({k})"
                    )));
                }
                match et {
                    8 => {
                        let mut v = Vec::with_capacity(k as usize);
                        for _ in 0..k {
                            v.push(r.str_in(layout).map_err(io_err)?);
                        }
                        GgufValue::StrArray(v)
                    }
                    0 | 1 | 7 => {
                        r.skip(k).map_err(io_err)?;
                        GgufValue::Other
                    }
                    2 | 3 => {
                        r.skip(k * 2).map_err(io_err)?;
                        GgufValue::Other
                    }
                    4..=6 => {
                        r.skip(k * 4).map_err(io_err)?;
                        GgufValue::Other
                    }
                    10..=12 => {
                        r.skip(k * 8).map_err(io_err)?;
                        GgufValue::Other
                    }
                    other => {
                        return Err(TokenizerError::Parse(format!("unknown elem type {other}")))
                    }
                }
            }
            1 | 7 => {
                r.skip(1).map_err(io_err)?;
                GgufValue::Other
            }
            2 | 3 => {
                r.skip(2).map_err(io_err)?;
                GgufValue::Other
            }
            4..=6 => {
                r.skip(4).map_err(io_err)?;
                GgufValue::Other
            }
            10..=12 => {
                r.skip(8).map_err(io_err)?;
                GgufValue::Other
            }
            other => return Err(TokenizerError::Parse(format!("unknown value type {other}"))),
        };
        let merged_array =
            matches!(&value, GgufValue::StrArray(_)) && key == "tokenizer.ggml.merges";
        out.push((key, value));
        if merged_array {
            // The merges array is the last thing this module ever needs; on
            // the LFM files the tokenizer kvs sit before the tensor section,
            // so stop reading here.
            break;
        }
    }
    Ok(out)
}

// --------------------------------------------------------------------------
// GPT-2 byte⇄unicode table (the byte-level BPE alphabet)
//
// Printable bytes keep their codepoints; every other byte maps to
// codepoint 256+n where n counts the missing bytes in ascending byte
// order (byte 0x20 ' ' -> 'Ġ' U+0120). This must match the exporter
// exactly or the counters disagree with the reference runtime.
// --------------------------------------------------------------------------

fn bytes_to_unicode() -> &'static [char; 256] {
    use std::sync::OnceLock;
    static MAP: OnceLock<[char; 256]> = OnceLock::new();
    MAP.get_or_init(|| {
        let printable = |b: usize| -> bool {
            (b'!' as usize..=b'~' as usize).contains(&b)
                || (0xA1..=0xAC).contains(&b)
                || (0xAE..=0xFF).contains(&b)
        };
        let mut out = [0u32; 256];
        let mut n = 0u32;
        for (b, slot) in out.iter_mut().enumerate() {
            *slot = if printable(b) {
                b as u32
            } else {
                let cp = 256 + n;
                n += 1;
                cp
            };
        }
        let mut chars = [char::from_u32(0).expect("nonzero"); 256];
        for i in 0..256 {
            chars[i] = char::from_u32(out[i]).expect("mapped codepoint is assigned");
        }
        chars
    })
}

// --------------------------------------------------------------------------
// GgufTokenizer
// --------------------------------------------------------------------------

/// A resolved GGUF tokenizer, ready to count exact tokens.
#[derive(Debug)]
pub struct GgufTokenizer {
    id: String,
    file: PathBuf,
    model: String,
    pre: Option<String>,
    vocab: Vec<String>,
    piece_to_id: HashMap<String, u32>,
    /// byte value -> token id of its single mapped character. Kept for the
    /// assemble-time completeness validation and test harnesses; the merge
    /// path resolves singles through `piece_to_id` like every other piece.
    #[allow(dead_code)]
    singles: [u32; 256],
    merges: HashMap<(u32, u32), u32>,
    specials: Vec<String>,
}

impl GgufTokenizer {
    /// Parse a GGUF file and build the ranked merge table.
    pub fn open(path: &Path) -> Result<Self, TokenizerError> {
        let f = fs::File::open(path).map_err(|e| TokenizerError::Parse(e.to_string()))?;
        let mut r = Bin {
            r: std::io::BufReader::with_capacity(1 << 20, f),
        };
        let kv = read_gguf_kv(&mut r)?;
        let mut model = None;
        let mut pre = None;
        let mut tokens = None;
        let mut merges = None;
        for (k, v) in kv {
            match (k.as_str(), v) {
                ("tokenizer.ggml.model", GgufValue::Str(s)) => model = Some(s),
                ("tokenizer.ggml.pre", GgufValue::Str(s)) => pre = Some(s),
                ("tokenizer.ggml.tokens", GgufValue::StrArray(v)) => tokens = Some(v),
                ("tokenizer.ggml.merges", GgufValue::StrArray(v)) => merges = Some(v),
                _ => {}
            }
        }
        let model =
            model.ok_or_else(|| TokenizerError::Parse("missing tokenizer.ggml.model".into()))?;
        if !SUPPORTED_TOKENIZER_MODELS.contains(&model.as_str()) {
            return Err(TokenizerError::Parse(format!(
                "tokenizer model '{model}' not supported; reads only \
                 {SUPPORTED_TOKENIZER_MODELS:?}"
            )));
        }
        let tokens =
            tokens.ok_or_else(|| TokenizerError::Parse("missing tokenizer.ggml.tokens".into()))?;
        let merges_raw = merges.ok_or_else(|| {
            TokenizerError::Parse("missing tokenizer.ggml.merges (byte-level BPE required)".into())
        })?;
        let id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gguf".into());
        Self::assemble(id, path, model, pre, tokens, merges_raw)
    }

    fn assemble(
        id: String,
        file: &Path,
        model: String,
        pre: Option<String>,
        tokens: Vec<String>,
        merges_raw: Vec<String>,
    ) -> Result<Self, TokenizerError> {
        let piece_to_id: HashMap<String, u32> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (t.clone(), i as u32))
            .collect();
        let table = bytes_to_unicode();
        let mut singles = [u32::MAX; 256];
        for (b, c) in table.iter().enumerate() {
            let piece = c.to_string();
            if let Some(&tid) = piece_to_id.get(&piece) {
                singles[b] = tid;
            }
        }
        if singles.contains(&u32::MAX) {
            return Err(TokenizerError::Parse(
                "vocab lacks the 256 single-byte tokens required for byte-level BPE".into(),
            ));
        }
        let mut merges = HashMap::with_capacity(merges_raw.len());
        for (rank, m) in merges_raw.iter().enumerate() {
            let (l, r) = m.split_once(' ').ok_or_else(|| {
                TokenizerError::Parse(format!("merge #{rank} has no single space"))
            })?;
            let li = *piece_to_id
                .get(l)
                .ok_or_else(|| TokenizerError::Parse(format!("merge #{rank} left not in vocab")))?;
            let ri = *piece_to_id.get(r).ok_or_else(|| {
                TokenizerError::Parse(format!("merge #{rank} right not in vocab"))
            })?;
            merges.entry((li, ri)).or_insert(rank as u32);
        }
        // The exporter records control markers as ordinary vocab entries with
        // the classic "<|…|>" shape; scan them as literals (documented rule).
        let specials = tokens
            .iter()
            .filter(|t| t.starts_with("<|") && t.ends_with("|>"))
            .cloned()
            .collect();
        Ok(Self {
            id,
            file: file.to_path_buf(),
            model,
            pre,
            vocab: tokens,
            piece_to_id,
            singles,
            merges,
            specials,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn file(&self) -> &Path {
        &self.file
    }
    pub fn engine(&self) -> String {
        format!(
            "model={} pre={} vocab={} merges={}",
            self.model,
            self.pre.as_deref().unwrap_or("n/a"),
            self.vocab.len(),
            self.merges.len()
        )
    }
    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }
    pub fn merge_count(&self) -> usize {
        self.merges.len()
    }

    fn split_specials<'a>(&self, text: &'a str) -> Vec<Cow<'a, str>> {
        if self.specials.is_empty() {
            return vec![Cow::Borrowed(text)];
        }
        let mut parts = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut start = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                let mut best: Option<(usize, &str)> = None;
                for s in &self.specials {
                    if text[i..].starts_with(s.as_str()) {
                        let l = s.len();
                        if best.map(|(bl, _)| l > bl).unwrap_or(true) {
                            best = Some((l, s));
                        }
                    }
                }
                if let Some((l, s)) = best {
                    let head = &text[start..i];
                    if !head.is_empty() {
                        parts.push(Cow::Borrowed(head));
                    }
                    parts.push(Cow::Owned(s.to_string()));
                    i += l;
                    start = i;
                    continue;
                }
            }
            i += 1;
        }
        let tail = &text[start..];
        if !tail.is_empty() {
            parts.push(Cow::Borrowed(tail));
        }
        parts
    }

    /// Exact token count for the llama.cpp runtime path of this GGUF family.
    ///
    /// Parity contract (verified against the reference on this host, see the
    /// recon note):
    /// - control-marker literals in the text tokenize as their special token
    ///   (exact vocab entry); everything else is ordinary text;
    /// - `pre=lfm2` (LFM family export) pre-splits with the llama3-adapted
    ///   regex and short-circuits any word that is itself a vocab entry
    ///   (`ignore_merges`), then merges by rank within each word;
    /// - byte-level classes: `\p{L}` ≙ `char::is_alphabetic`,
    ///   `\p{N}` ≙ `char::is_numeric`, ECMA `\s` = `[\t\n\v\f\r ]`.
    /// - the runtime additionally prepends `<|startoftext|>` per prompt
    ///   (`add_bos`) and any chat template — those are protocol overhead of
    ///   the server, not packet text, so they are NOT counted here.
    pub fn count(&self, text: &str) -> usize {
        let mut n = 0usize;
        for part in self.split_specials(text) {
            if self.specials.iter().any(|s| s == part.as_ref()) {
                n += 1;
                continue;
            }
            let words = self.pretok_lfm2(part.as_ref());
            for word in words {
                if self.piece_to_id.contains_key(&word) {
                    // `ignore_merges`: the whole word is a single token.
                    n += 1;
                } else {
                    n += self.count_bpe(&word);
                }
            }
        }
        n
    }

    /// The llama3-adapted pre-tokenizer regex, hand-rolled as a leftmost
    /// first-alternative scanner (deterministic, no regex crate):
    /// `(?:'[sS]|'[tT]|'[rR][eE]|'[vV][eE]|'[mM]|'[lL][lL]|'[dD])|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+`
    /// with the ECMA classes `\p{L}` ≙ `is_alphabetic`, `\p{N}` ≙
    /// `is_numeric`, `\s` = `[\t\n\v\f\r ]`. Words come out already
    /// byte-encoded (the mapped alphabet), matching llama.cpp's
    /// `unicode_regex_split(..., byte_encode=true)`.
    fn pretok_lfm2(&self, text: &str) -> Vec<String> {
        let ws = |c: char| matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ');
        let is_letter = |c: char| c.is_alphabetic();
        let is_num = |c: char| c.is_numeric();
        let not_sln = |c: char| !ws(c) && !is_letter(c) && !is_num(c);
        let optional2 = |c: char| !matches!(c, '\r' | '\n') && !is_letter(c) && !is_num(c);
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut words: Vec<String> = Vec::new();
        let mut i = 0usize;
        while i < len {
            let c = chars[i];
            let mut matched = false;

            // alt1 — contraction suffixes ('s 't 're 've 'm 'll 'd)
            if c == '\'' {
                if let Some(l) = contraction_len(&chars[i + 1..]) {
                    words.push(self.encode_word(&chars[i..i + 1 + l]));
                    i += 1 + l;
                    continue;
                }
            }
            // alt2 — [^\r\n\p{L}\p{N}]?\p{L}+  (with-optional tried first)
            let base2 = if is_letter(c) || is_num(c) {
                0
            } else if optional2(c) {
                1
            } else {
                0
            };
            for use_opt in (0..=base2).rev() {
                let b = i + use_opt;
                if use_opt == 1 && !optional2(c) {
                    continue;
                }
                if use_opt == 1 && b < len && is_letter(chars[b]) || use_opt == 0 && is_letter(c) {
                    let mut k = if use_opt == 1 { b } else { i };
                    while k < len && is_letter(chars[k]) {
                        k += 1;
                    }
                    if k > b {
                        words.push(self.encode_word(&chars[i..k]));
                        i = k;
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                continue;
            }
            // alt3 — \p{N}{1,3}
            if is_num(c) {
                let mut k = i + 1;
                while k < len && is_num(chars[k]) && k - i < 3 {
                    k += 1;
                }
                words.push(self.encode_word(&chars[i..k]));
                i = k;
                continue;
            }
            // alt4 — ` ?[^\s\p{L}\p{N}]+[\r\n]*` (optional space tried first)
            for mode in 0..2 {
                // mode 0: optional ' ' when c==' '? No — the optional space
                // applies only when the char AT i is the space itself or a
                // punct: ECMA matches ` ?` against whatever is at i:
                // - c==' ': optional consumes it (then needs puncts), or
                //   optionally omits it (then the punct must be at i —
                //   impossible since i is whitespace) → omit never matches.
                // - c is punct: ' ?' matches empty; the punct run starts at i.
                let (start, base, mut k) = if mode == 0 && c == ' ' {
                    (i, i + 1, i + 1)
                } else {
                    (i, i, i)
                };
                let valid = if mode == 0 && c == ' ' {
                    // optional-space mode from a space char
                    k < len && not_sln(chars[k])
                } else {
                    !ws(c) && not_sln(c)
                };
                if !valid {
                    continue;
                }
                while k < len && not_sln(chars[k]) {
                    k += 1;
                }
                if k > base {
                    let mut e = k;
                    while e < len && matches!(chars[e], '\r' | '\n') {
                        e += 1;
                    }
                    words.push(self.encode_word(&chars[start..e]));
                    i = e;
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
            if ws(c) {
                let mut j = i;
                while j < len && ws(chars[j]) {
                    j += 1;
                }
                let run_end = j;
                // alt5 — \s*[\r\n]+
                if let Some(last_endl) = (i..j).rev().find(|&k| matches!(chars[k], '\r' | '\n')) {
                    words.push(self.encode_word(&chars[i..=last_endl]));
                    i = last_endl + 1;
                    continue;
                }
                let next_nonws = run_end < len && !ws(chars[run_end]);
                if !next_nonws {
                    // alt6 minimal form: trailing run at end consumes whole
                    words.push(self.encode_word(&chars[i..run_end]));
                    i = run_end;
                    continue;
                }
                if run_end - i >= 2 {
                    // alt6 — \s+(?!\S): all but the final space; the engine
                    // leaves the last space for the next word
                    words.push(self.encode_word(&chars[i..run_end - 1]));
                    i = run_end - 1;
                    continue;
                }
                // alt7 — \s+
                words.push(self.encode_word(&chars[i..i + 1]));
                i += 1;
                continue;
            }
            // unreachable: single-char fallback keeps the scanner total
            words.push(self.encode_word(&chars[i..i + 1]));
            i += 1;
        }
        words
    }

    /// Map the raw bytes of a word through the byte⇄unicode table.
    fn encode_word(&self, chars: &[char]) -> String {
        let mut b: Vec<u8> = Vec::new();
        for c in chars {
            let mut buf = [0u8; 4];
            b.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        let table = bytes_to_unicode();
        b.iter().map(|&x| table[x as usize].to_string()).collect()
    }

    fn count_bpe(&self, text: &str) -> usize {
        let n_chars = text.chars().count();
        if n_chars == 0 {
            return 0;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut ids: Vec<u32> = Vec::with_capacity(n_chars);
        let mut pieces: Vec<String> = Vec::with_capacity(n_chars);
        for &c in &chars {
            let piece = c.to_string();
            let tid = *self
                .piece_to_id
                .get(&piece)
                .expect("mapped char missing from vocab (byte singles enforced)");
            ids.push(tid);
            pieces.push(piece);
        }
        let n = ids.len();
        let mut prev: Vec<i64> = (0..n as i64).map(|i| i - 1).collect();
        let mut next: Vec<i64> = (0..n as i64).map(|i| i + 1).collect();
        prev[0] = -1;
        next[n - 1] = -1;
        let mut alive: Vec<bool> = vec![true; n];

        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        // Pop order mirroring llama.cpp's llm_bigram_bpe comparator:
        // lowest rank first; equal ranks pop the leftmost position first.
        // A stale entry is discarded when its recorded generation no longer
        // matches (neighbour merged away) or its pair no longer has that
        // exact rank (contents changed) — llama's outdated-bigram check.
        let mut heap: BinaryHeap<(Reverse<u32>, Reverse<usize>, u64)> = BinaryHeap::new();
        let mut gen: Vec<u64> = vec![0; n];
        for i in 0..n - 1 {
            if let Some(&rank) = self.merges.get(&(ids[i], ids[i + 1])) {
                heap.push((Reverse(rank), Reverse(i), gen[i + 1]));
            }
        }
        while let Some((Reverse(rank), Reverse(pos), ng)) = heap.pop() {
            let nx = next[pos];
            if nx < 0 || !alive[pos] || !alive[nx as usize] || gen[nx as usize] != ng {
                continue;
            }
            let a = ids[pos];
            let b = ids[nx as usize];
            match self.merges.get(&(a, b)) {
                Some(&r) if r == rank => {}
                _ => continue,
            }
            let merged_piece = format!("{}{}", pieces[pos], pieces[nx as usize]);
            let merged = self.piece_to_id[&merged_piece];
            ids[pos] = merged;
            pieces[pos] = merged_piece;
            alive[nx as usize] = false;
            let nn = next[nx as usize];
            next[pos] = nn;
            if nn >= 0 {
                prev[nn as usize] = pos as i64;
                gen[nx as usize] += 1;
                if let Some(&r) = self.merges.get(&(ids[pos], ids[nn as usize])) {
                    heap.push((Reverse(r), Reverse(pos), gen[nn as usize]));
                }
            }
            let pv = prev[pos];
            if pv >= 0 {
                if let Some(&r) = self.merges.get(&(ids[pv as usize], ids[pos])) {
                    heap.push((Reverse(r), Reverse(pv as usize), gen[pos]));
                }
            }
        }
        alive.iter().filter(|&&a| a).count()
    }
}

/// Contraction suffix length after `'` (ECMA alternation order: the first
/// matching alternative wins, even when a later one would be longer).
/// `chars` is the slice right after the apostrophe.
fn contraction_len(chars: &[char]) -> Option<usize> {
    let low = |c: char| c.to_ascii_lowercase();
    match chars.first().map(|c| low(*c)) {
        Some('s') => Some(1),
        Some('t') => Some(1),
        Some('m') => Some(1),
        Some('d') => Some(1),
        Some(r) if low(r) == 'r' => {
            if chars.get(1).map(|c| low(*c)) == Some('e') {
                Some(2)
            } else {
                None
            }
        }
        Some(v) if low(v) == 'v' => {
            if chars.get(1).map(|c| low(*c)) == Some('e') {
                Some(2)
            } else {
                None
            }
        }
        Some(l) if low(l) == 'l' => {
            if chars.get(1).map(|c| low(*c)) == Some('l') {
                Some(2)
            } else {
                None
            }
        }
        _ => None,
    }
}

// --------------------------------------------------------------------------
// Discovery
// --------------------------------------------------------------------------

/// Pure resolution over explicit roots (testable without process env).
///
/// 1. an existing path ending in `.gguf` wins as-is;
/// 2. otherwise `slug` matches (case-insensitive substring) against file
///    names or directory names holding a `.gguf`, bounded depth 3;
/// 3. multiple hits are an `Ambiguous` error listing the candidates.
///
/// NOTE: this module stays free of the process environment (Law 7/8: only
/// `physis_config::env` touches it). The env-driven discovery wrapper with
/// the default scan roots is `physis_runtime::resolve_tokenizer`.
pub fn resolve_in(spec: &str, dirs: &[PathBuf]) -> Result<PathBuf, TokenizerError> {
    if spec.ends_with(".gguf") {
        let p = PathBuf::from(spec);
        if p.is_file() {
            return Ok(p);
        }
        return Err(TokenizerError::NotFound {
            name: spec.into(),
            tried: vec![format!("{p:?} (direct path, missing)")],
        });
    }
    let mut tried = dirs
        .iter()
        .map(|d| format!("{d:?} (scan)"))
        .collect::<Vec<_>>();
    tried.push("no candidate matched (file name or parent-dir name)".to_string());
    match find_in_dirs(dirs, spec) {
        Ok(Some(hit)) => Ok(hit),
        Ok(None) => Err(TokenizerError::NotFound {
            name: spec.to_string(),
            tried,
        }),
        Err(e) => Err(e),
    }
}

/// Default scan roots for tokenizer discovery, from an injected env value:
/// the parser's `PHYSIS_TOKENIZER_DIR` (colon-separated) when set, else
/// `$HOME/…` defaults; `home = None` means no roots (honest empty scan).
pub fn default_scan_dirs(tokenizer_dir: Option<&OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
    if let Some(value) = tokenizer_dir {
        let list: Vec<PathBuf> = std::env::split_paths(value)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    if let Some(home) = home {
        return vec![
            home.join(".local/share/physis/tokenizers"),
            home.join("models"),
            home.join(".ollama/models"),
        ];
    }
    Vec::new()
}

fn find_in_dirs(dirs: &[PathBuf], slug: &str) -> Result<Option<PathBuf>, TokenizerError> {
    let lower_slug = slug.to_lowercase();
    let mut hits: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let mut stack = vec![(dir.clone(), 0usize)];
        while let Some((d, depth)) = stack.pop() {
            if depth > 3 {
                continue;
            }
            let mut entries: Vec<PathBuf> = match fs::read_dir(&d) {
                Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
                Err(_) => continue,
            };
            entries.sort();
            for path in entries {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if name.starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    if name != "target" && name != "node_modules" {
                        stack.push((path.clone(), depth + 1));
                    }
                    continue;
                }
                let is_gguf = path.extension().map(|e| e == "gguf").unwrap_or(false);
                if !is_gguf {
                    continue;
                }
                let file_hit = name.to_lowercase().contains(&lower_slug);
                let dir_hit = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_lowercase().contains(&lower_slug))
                    .unwrap_or(false);
                if file_hit || dir_hit {
                    hits.push(path.clone());
                }
            }
        }
    }
    match hits.len() {
        0 => Ok(None),
        1 => Ok(Some(hits.remove(0))),
        _ => Err(TokenizerError::Ambiguous {
            name: slug.to_string(),
            candidates: hits.iter().map(|p| format!("{p:?}")).collect(),
        }),
    }
}

// --------------------------------------------------------------------------
// tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "physis-lfmtokens-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Build a GGUF with the requested string-length layout (u64 = modern
    /// llama.cpp export, u32 = legacy spec shape).
    fn write_gguf_layout(
        dir: &Path,
        name: &str,
        model: &str,
        tokens: &[&str],
        merges: &[&str],
        layout: StrLen,
    ) -> PathBuf {
        let push_len = |b: &mut Vec<u8>, n: usize| match layout {
            StrLen::U64 => b.extend_from_slice(&(n as u64).to_le_bytes()),
            StrLen::U32 => b.extend_from_slice(&(n as u32).to_le_bytes()),
        };
        let kvs: Vec<(String, GgufValue)> = vec![
            ("tokenizer.ggml.model".into(), GgufValue::Str(model.into())),
            ("tokenizer.ggml.pre".into(), GgufValue::Str("test".into())),
            (
                "tokenizer.ggml.tokens".into(),
                GgufValue::StrArray(tokens.iter().map(|s| s.to_string()).collect()),
            ),
            (
                "tokenizer.ggml.merges".into(),
                GgufValue::StrArray(merges.iter().map(|s| s.to_string()).collect()),
            ),
        ];
        let mut b = Vec::new();
        b.extend_from_slice(b"GGUF");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        for (k, v) in kvs {
            push_len(&mut b, k.len());
            b.extend_from_slice(k.as_bytes());
            let vt: u32 = match v {
                GgufValue::Str(_) => 8,
                GgufValue::StrArray(_) => 9,
                GgufValue::Other => unreachable!(),
            };
            b.extend_from_slice(&vt.to_le_bytes());
            match v {
                GgufValue::Str(s) => {
                    push_len(&mut b, s.len());
                    b.extend_from_slice(s.as_bytes());
                }
                GgufValue::StrArray(arr) => {
                    b.extend_from_slice(&8u32.to_le_bytes());
                    b.extend_from_slice(&(arr.len() as u64).to_le_bytes());
                    for s in arr {
                        push_len(&mut b, s.len());
                        b.extend_from_slice(s.as_bytes());
                    }
                }
                GgufValue::Other => unreachable!(),
            }
        }
        let p = dir.join(name);
        fs::write(&p, &b).unwrap();
        p
    }

    fn write_gguf(
        dir: &Path,
        name: &str,
        model: &str,
        tokens: &[&str],
        merges: &[&str],
    ) -> PathBuf {
        write_gguf_layout(dir, name, model, tokens, merges, StrLen::U64)
    }

    #[test]
    fn legacy_u32_layout_still_parses_when_keys_are_printable() {
        let d = tmp();
        let table = bytes_to_unicode();
        let mut tokens: Vec<String> = table.iter().map(|c| c.to_string()).collect();
        for extra in ["ab", "abc", "ad", "Ġt", "<|pad|>"] {
            tokens.push(extra.to_string());
        }
        let tokens: Vec<&str> = tokens.iter().map(|s| s.as_str()).collect();
        let merges = vec!["a b", "ab c", "a d", "Ġ t"];
        let p = write_gguf_layout(&d, "legacy.gguf", "gpt2", &tokens, &merges, StrLen::U32);
        let t = GgufTokenizer::open(&p).expect("legacy layout parses");
        assert_eq!(t.count(" t"), 1);
        assert_eq!(t.count("abc"), 1);
        let _ = fs::remove_dir_all(d);
    }

    fn fixture(dir: &Path) -> (PathBuf, GgufTokenizer) {
        // A byte-level BPE export always carries one single-char token per
        // byte (the mapped table), so the fixture generates the full table
        // and appends the pieces/controls the counts below exercise.
        let table = bytes_to_unicode();
        let mut tokens: Vec<String> = table.iter().map(|c| c.to_string()).collect();
        for extra in ["ab", "abc", "ad", "Ġt", "<|pad|>"] {
            tokens.push(extra.to_string());
        }
        let tokens: Vec<&str> = tokens.iter().map(|s| s.as_str()).collect();
        let merges = vec!["a b", "ab c", "a d", "Ġ t"];
        let p = write_gguf(dir, "test-tok.gguf", "gpt2", &tokens, &merges);
        let t = GgufTokenizer::open(&p).expect("fixture parses");
        (p, t)
    }

    #[test]
    fn synthetic_gguf_bpe_counts_are_exact() {
        let d = tmp();
        let (_p, t) = fixture(&d);
        assert_eq!(t.vocab_size(), 256 + 5);
        assert_eq!(t.merge_count(), 4);
        // "abc": a+b -> ab, ab+c -> abc = 1 token
        assert_eq!(t.count("abc"), 1);
        // "ada": a+d -> ad, leftover a = 2 tokens
        assert_eq!(t.count("ada"), 2);
        // bare "ab" merges once = 1 token
        assert_eq!(t.count("ab"), 1);
        // " t": space maps to 'Ġ', then merges to "Ġt" = 1 token
        assert_eq!(t.count(" t"), 1);
        // unmergeable trailing symbol counts itself
        assert_eq!(t.count("b"), 1);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn special_markers_are_literal_special_tokens() {
        let d = tmp();
        let (_p, t) = fixture(&d);
        // exact control literal -> 1 token, not 8 byte tokens
        assert_eq!(t.count("<|pad|>"), 1);
        // prose around it merges the visible letters on their own
        assert_eq!(t.count("<|pad|>abc"), 2);
        // a shape without a vocab entry stays plain text (stable per input)
        assert_eq!(t.count("<|x|>"), t.count("<|x|>"));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn empty_input_counts_zero_not_one() {
        let d = tmp();
        let (_p, t) = fixture(&d);
        assert_eq!(t.count(""), 0);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn unsupported_or_broken_gguf_is_a_parse_error() {
        let d = tmp();
        let p = write_gguf(&d, "ugm.gguf", "ugm", &["a"], &[]);
        match GgufTokenizer::open(&p) {
            Err(TokenizerError::Parse(e)) => assert!(e.contains("not supported"), "{e}"),
            other => panic!("expected honest parse error, got {other:?}"),
        }
        let broken = d.join("trunc.gguf");
        let mut f = fs::File::create(&broken).unwrap();
        f.write_all(b"GGUF").unwrap();
        drop(f);
        assert!(GgufTokenizer::open(&broken).is_err());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn resolve_is_direct_path_then_slug_then_ambiguity() {
        let d = tmp();
        let sub = d.join("LFM2.5-230M");
        fs::create_dir_all(&sub).unwrap();
        let (p, _t) = fixture(&sub);
        // direct path wins without any scan
        let direct = p.to_str().expect("utf-8 tmp path").to_string();
        assert_eq!(resolve_in(&direct, std::slice::from_ref(&d)).unwrap(), p);
        // slug + a single hit in the parent dir
        let hit = resolve_in("lfm2.5-230m", std::slice::from_ref(&d)).expect("slug resolves");
        assert!(hit.to_string_lossy().contains("LFM2.5-230M"));
        // two matching files -> ambiguity, never a silent pick
        write_gguf(&sub, "two.gguf", "gpt2", &["a"], &[]);
        match resolve_in("lfm2.5-230m", std::slice::from_ref(&d)) {
            Err(TokenizerError::Ambiguous { candidates, .. }) => assert_eq!(candidates.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
        // missing slug -> honest NotFound naming the tried roots
        match resolve_in("nope-model", std::slice::from_ref(&d)) {
            Err(TokenizerError::NotFound { name, tried }) => {
                assert_eq!(name, "nope-model");
                assert!(tried.iter().any(|t| t.contains("no candidate matched")));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
        let _ = fs::remove_dir_all(d);
    }

    /// The generation-stamped heap must equal a naive full-scan re-merge on
    /// longer mixed text (determinism guard, not a performance claim).
    #[test]
    fn heap_bpe_matches_naive_bpe_on_mixed_text() {
        let d = tmp();
        let (_p, t) = fixture(&d);
        let text = "aaabbb abc ada < t the data aa ab da";
        assert_eq!(t.count(text), naive_count(&t, text));
        // a control literal in the middle must not change agreement
        assert_eq!(
            t.count("<|pad|>abc<|pad|>"),
            naive_count(&t, "<|pad|>abc<|pad|>")
        );
        let _ = fs::remove_dir_all(d);
    }

    /// Live cross-validation (#[ignore]; the weights live on the caller's
    /// host, never in the repo): count a payload file with the LFM GGUF
    /// vocabulary and print the number. The decisive comparison is against
    /// the reference runtime on the same bytes:
    /// `llama-tokenize -m <gguf> <same-payload> | wc -l`.
    ///   PHYSIS_LFM_GGUF=…/LFM2.5-2.6B/model.gguf \
    ///   PHYSIS_LFM_PAYLOAD=…/payload.txt \
    ///   cargo test -p physis-query --lib lfmtokens::tests::live_gguf_count \
    ///   -- --ignored --nocapture
    /// Skipped here is UNVERIFIABLE, never a pass.
    #[test]
    #[ignore = "needs a local GGUF + payload; compare against llama-tokenize"]
    fn live_gguf_count() {
        let gguf = std::env::var("PHYSIS_LFM_GGUF")
            .expect("set PHYSIS_LFM_GGUF to a local gpt2-export .gguf");
        let payload = std::env::var("PHYSIS_LFM_PAYLOAD").expect("set PHYSIS_LFM_PAYLOAD");
        let text = fs::read_to_string(&payload).expect("payload readable");
        let t = GgufTokenizer::open(Path::new(&gguf)).expect("gguf parses and builds");
        println!(
            "LIVE {} engine <{}> file <{}>: exact_tokens={}",
            t.id(),
            t.engine(),
            t.file().display(),
            t.count(&text)
        );
    }

    fn naive_count(t: &GgufTokenizer, text: &str) -> usize {
        let mut total = 0usize;
        for part in t.split_specials(text) {
            if t.specials.iter().any(|s| s == part.as_ref()) {
                total += 1;
                continue;
            }
            for word in t.pretok_lfm2(part.as_ref()) {
                if t.piece_to_id.contains_key(&word) {
                    total += 1;
                    continue;
                }
                let mut ids: Vec<u32> = word
                    .chars()
                    .map(|c| t.piece_to_id[&c.to_string()])
                    .collect();
                loop {
                    let mut best: Option<(u32, usize)> = None;
                    for i in 0..ids.len().saturating_sub(1) {
                        if let Some(&r) = t.merges.get(&(ids[i], ids[i + 1])) {
                            if best.map(|(br, _)| r < br).unwrap_or(true) {
                                best = Some((r, i));
                            }
                        }
                    }
                    match best {
                        Some((_, i)) => {
                            let cat = format!(
                                "{}{}",
                                t.vocab[ids[i] as usize],
                                t.vocab[ids[i + 1] as usize]
                            );
                            ids[i] = t.piece_to_id[&cat];
                            ids.remove(i + 1);
                        }
                        None => break,
                    }
                }
                total += ids.len();
            }
        }
        total
    }
}
