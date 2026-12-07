//! Editor module (S9): closes the graph → focus → edit → diff → confirm →
//! canonical write → observe → refresh loop.
//!
//! No editor data store: the buffer/cursor/dirty/confirm fields are UI state,
//! the canonical content lives in the filesystem, and every mutation goes
//! through `Runtime::write_object` — the same path the CLI and MCP use. There
//! is no editor-specific write.
//!
//! Key model: `i` toggles insert mode, so printable keys insert while the
//! global bindings (`q`, tab numbers, `l`, …) keep working outside it. Enter
//! stages a diff preview; a second Enter writes (the 2-Enter confirmation
//! convention the `/agent` handoff already uses). `r` reloads from disk,
//! `d` discards.
//!
//! Optimistic concurrency: the editor remembers the disk hash at open/reload;
//! a save whose file changed underneath is refused with the reload path
//! named, never silently overwritten.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use physis_hud_module::HudModule;

/// FNV-style content hash: stable within a run, no crypto claim.
fn content_hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn read_scoped(root: &Path, rel: &Path) -> Result<String> {
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("path escape refused: {}", rel.display());
    }
    let root = root.canonicalize()?;
    let path = root.join(rel).canonicalize()?;
    if !path.starts_with(&root) {
        bail!("path escape refused: {}", rel.display());
    }
    Ok(std::fs::read_to_string(path)?)
}

/// What the buffer holds. The scope decides which write path the save
/// uses; it never changes how the buffer is edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditScope {
    /// A whole file: `file:<rel>`. The historical behaviour.
    File { rel: PathBuf },
    /// One symbol: `symbol:<rel>::<name>`.
    Symbol { rel: PathBuf, name: String },
}

#[derive(Debug, Clone, Default)]
pub struct Editor {
    /// Canonical id (`file:<rel>` or `symbol:<rel>::<name>`); None when nothing is open.
    pub id: Option<String>,
    /// What the buffer holds: a whole file or one symbol's bytes.
    pub scope: Option<EditScope>,
    /// Disk content at open/reload — the diff baseline.
    pub original: String,
    /// Working buffer.
    pub buffer: String,
    /// Byte offset into `buffer`.
    pub cursor: usize,
    pub dirty: bool,
    /// Insert mode: printable keys insert instead of hitting global bindings.
    pub insert_mode: bool,
    /// Second-Enter confirmation pending.
    pub confirm: bool,
    pub status: String,
    /// Line-set diff preview (deterministic; labelled as a preview, not a
    /// patch).
    pub diff_preview: Option<String>,
    /// Hash of the disk content at open/reload time (stale-write guard).
    loaded_hash: u64,
    /// Bounded undo stack: (buffer, cursor) snapshots pushed before every
    /// mutation. Cleared on save/reload/discard — undoing across a write
    /// would silently diverge the buffer from the baseline it claims to hold.
    undo_stack: Vec<(String, usize)>,
}

/// Undo depth cap. Enough for real editing, small enough that a runaway
/// insert loop cannot grow the process without bound.
const UNDO_CAP: usize = 100;

impl Editor {
    /// Open a canonical `file:<rel>` id from the workspace root. Refuses
    /// non-file ids and any path that escapes the root — the same rules the
    /// canonical write path enforces, applied before a byte is read.
    /// Open a `file:<rel>` id from the workspace root. Refuses
    /// non-file ids and any path that escapes the root — the same rules the
    /// canonical write path enforces, applied before a byte is read.
    pub fn open(root: &Path, id: &str) -> Result<Self> {
        let rel = id.strip_prefix("file:").ok_or_else(|| {
            anyhow::anyhow!("editor opens file objects only; `{id}` is not `file:<rel>`")
        })?;
        if rel.contains("..") {
            bail!("path escape refused: {rel}");
        }
        let content = read_scoped(root, Path::new(rel))
            .map_err(|e| anyhow::anyhow!("cannot read {rel}: {e}"))?;
        let mut ed = Editor::default();
        ed.loaded_hash = content_hash(&content);
        ed.original = content.clone();
        ed.buffer = content;
        ed.cursor = ed.buffer.len();
        ed.id = Some(id.to_string());
        ed.scope = Some(EditScope::File {
            rel: PathBuf::from(rel),
        });
        ed.status = format!("opened {rel} — i to edit, Enter to stage, r reload, d discard");
        Ok(ed)
    }

    /// Open one symbol's bytes: `symbol:<rel>::<name>`. Locates the symbol's
    /// exact byte range in the live file via `physis_discover::symbol_span`
    /// and loads only that span into the buffer. Refuses if the symbol cannot
    /// be located exactly — no fallback to the whole file, no fuzzy match.
    pub fn open_symbol(root: &Path, id: &str) -> Result<Self> {
        let rest = id.strip_prefix("symbol:").ok_or_else(|| {
            anyhow::anyhow!(
                "editor opens symbol objects only; `{id}` is not `symbol:<rel>::<name>`"
            )
        })?;
        let Some((rel, name)) = rest.rsplit_once("::") else {
            bail!("invalid symbol id: `{id}`, expected `symbol:<rel>::<name>`");
        };
        let content = read_scoped(root, Path::new(rel))
            .map_err(|e| anyhow::anyhow!("cannot read {rel}: {e}"))?;
        let span = physis_discover::symbol_span(rel, &content, name)
            .ok_or_else(|| anyhow::anyhow!("symbol `{name}` not found in {rel}"))?;
        let mut ed = Editor::default();
        ed.buffer = content[span.start..span.end].to_string();
        ed.original = ed.buffer.clone();
        ed.cursor = ed.buffer.len();
        ed.id = Some(id.to_string());
        ed.scope = Some(EditScope::Symbol {
            rel: PathBuf::from(rel),
            name: name.to_string(),
        });
        ed.loaded_hash = content_hash(&content);
        ed.status = format!(
            "opened {id} — symbol bytes only ({} bytes), i to edit, Enter to stage, r reload, d discard",
            ed.buffer.len()
        );
        Ok(ed)
    }

    /// Returns the underlying file path for file scope; errors for symbol scope.
    fn rel_or_err(&self) -> Result<&Path> {
        match &self.scope {
            Some(EditScope::File { rel }) => Ok(rel),
            _ => Err(anyhow::anyhow!("no file open")),
        }
    }

    pub fn push_undo(&mut self) {
        self.undo_stack.push((self.buffer.clone(), self.cursor));
        if self.undo_stack.len() > UNDO_CAP {
            self.undo_stack.remove(0);
        }
    }

    /// Undo the last mutation. No-op with an honest status when empty.
    pub fn undo(&mut self) -> String {
        match self.undo_stack.pop() {
            Some((buf, cursor)) => {
                self.buffer = buf;
                self.cursor = cursor.min(self.buffer.len());
                self.dirty = self.buffer != self.original;
                self.confirm = false;
                self.diff_preview = None;
                self.status = format!("undo ({} left)", self.undo_stack.len());
            }
            None => self.status = "nothing to undo".into(),
        }
        self.status.clone()
    }

    /// Insert one character at the cursor.
    pub fn insert_char(&mut self, c: char) {
        self.push_undo();
        if self.cursor > self.buffer.len() {
            self.cursor = self.buffer.len();
        }
        // Defensive: `String::insert` panics on a non-boundary offset. Movement
        // is character-wise so this should not trigger, but a panic while
        // typing is not an acceptable failure mode — snap to the nearest
        // boundary at or before the cursor instead.
        if !self.buffer.is_char_boundary(self.cursor) {
            self.cursor = (0..=self.cursor)
                .rev()
                .find(|i| self.buffer.is_char_boundary(*i))
                .unwrap_or(0);
        }
        self.buffer.insert(self.cursor, c);
        self.cursor += c.len_utf8();
        self.dirty = true;
        self.confirm = false;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 || self.cursor > self.buffer.len() {
            return;
        }
        self.push_undo();
        let prev = self.buffer[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.buffer.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.dirty = true;
        self.confirm = false;
    }

    /// Move the cursor by whole characters, in `direction` (-1 left, +1 right).
    ///
    /// Character-wise rather than byte-wise on purpose: the buffer is UTF-8, and a
    /// byte step can land the cursor inside a code point. `insert_char` would then
    /// panic on `String::insert` with "byte index is not a char boundary".
    pub fn move_cursor_char(&mut self, direction: isize) {
        let len = self.buffer.len();
        let next = if direction < 0 {
            // Start of the previous character.
            self.buffer[..self.cursor]
                .char_indices()
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0)
        } else {
            // Start of the next character, or the end.
            self.buffer[self.cursor..]
                .char_indices()
                .nth(1)
                .map(|(i, _)| self.cursor + i)
                .unwrap_or(len)
        };
        self.cursor = next.min(len);
    }

    /// Move the cursor one line up or down, preserving the column where possible.
    ///
    /// The previous implementation moved by a hardcoded ±80 **bytes**, which is
    /// only a line for a file whose lines happen to be 80 bytes long; on anything
    /// else it landed mid-line, or mid-character.
    pub fn move_line(&mut self, direction: isize) {
        let cursor = self.cursor;
        let (line_start, col) = line_start_and_col(&self.buffer, cursor);

        match direction {
            d if d < 0 => {
                if line_start == 0 {
                    self.cursor = 0;
                    return;
                }
                // Start of the previous line, minus one newline.
                let prev_end = line_start - 1;
                let prev_start = line_start_and_col(&self.buffer, prev_end).0;
                let prev_end_of_line = self.buffer[prev_start..]
                    .find('\n')
                    .map(|i| prev_start + i)
                    .unwrap_or(self.buffer.len());
                self.cursor = offset_for_col(&self.buffer, prev_start, prev_end_of_line, col);
            }
            _ => {
                let line_end = self.buffer[cursor..]
                    .find('\n')
                    .map(|i| cursor + i)
                    .unwrap_or(self.buffer.len());
                if line_end >= self.buffer.len() {
                    self.cursor = self.buffer.len();
                    return;
                }
                let next_start = line_end + 1;
                let next_end = self.buffer[next_start..]
                    .find('\n')
                    .map(|i| next_start + i)
                    .unwrap_or(self.buffer.len());
                self.cursor = offset_for_col(&self.buffer, next_start, next_end, col);
            }
        }

        /// Byte offset of the start of the line containing `pos`, and the column of
        /// `pos` within it (in chars, so multibyte text counts as one column).
        fn line_start_and_col(buffer: &str, pos: usize) -> (usize, usize) {
            let pos = pos.min(buffer.len());
            let start = buffer[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
            (start, buffer[start..pos].chars().count())
        }

        /// Offset within `[start, end]` at char-column `col`, clamped to the line.
        fn offset_for_col(buffer: &str, start: usize, end: usize, col: usize) -> usize {
            buffer[start..end]
                .char_indices()
                .nth(col)
                .map(|(i, _)| start + i)
                .unwrap_or(end)
        }
    }

    /// Line-set diff, deterministic, labelled a preview. Not a patch: it
    /// counts content lines added/removed and shows the first few of each.
    pub fn diff(&self) -> (usize, usize, String) {
        use std::collections::BTreeSet;
        let old: BTreeSet<&str> = self.original.lines().collect();
        let new: BTreeSet<&str> = self.buffer.lines().collect();
        let removed: Vec<&&str> = old.difference(&new).collect();
        let added: Vec<&&str> = new.difference(&old).collect();
        let mut preview = String::new();
        preview.push_str("diff preview (line sets, not a patch)\n");
        for l in added.iter().take(6) {
            preview.push_str(&format!("+ {l}\n"));
        }
        if added.len() > 6 {
            preview.push_str(&format!("+ … {} more added lines\n", added.len() - 6));
        }
        for l in removed.iter().take(6) {
            preview.push_str(&format!("- {l}\n"));
        }
        if removed.len() > 6 {
            preview.push_str(&format!("- … {} more removed lines\n", removed.len() - 6));
        }
        (added.len(), removed.len(), preview)
    }

    /// Discard the buffer, restore the disk baseline. No write.
    pub fn discard(&mut self) -> String {
        self.undo_stack.clear();
        self.buffer = self.original.clone();
        self.cursor = self.buffer.len();
        self.dirty = false;
        self.confirm = false;
        self.diff_preview = None;
        self.status = "discarded edits (buffer = disk baseline)".into();
        self.status.clone()
    }

    /// Reload from disk, discarding buffer edits. The stale-write escape.
    /// For symbol scope, re-locates the symbol's span; if the symbol moved,
    /// reload is refused (no approximate restore).
    pub fn reload(&mut self, root: &Path) -> String {
        match &self.scope {
            Some(EditScope::Symbol { rel, name }) => {
                let content = match read_scoped(root, rel) {
                    Ok(c) => c,
                    Err(e) => {
                        self.status = format!("reload failed: cannot read {}: {e}", rel.display());
                        return self.status.clone();
                    }
                };
                let span = match physis_discover::symbol_span(rel.to_str().unwrap(), &content, name)
                {
                    Some(s) => s,
                    None => {
                        self.status = format!(
                            "reload failed: symbol `{name}` no longer located in {}",
                            rel.display()
                        );
                        return self.status.clone();
                    }
                };
                self.undo_stack.clear();
                self.loaded_hash = content_hash(&content);
                self.original = content[span.start..span.end].to_string();
                self.buffer = self.original.clone();
                self.cursor = self.buffer.len();
                self.dirty = false;
                self.confirm = false;
                self.diff_preview = None;
                self.status = format!("reloaded symbol `{name}` ({} bytes)", self.buffer.len());
            }
            _ => {
                let rel = match self.rel_or_err() {
                    Ok(r) => r.to_path_buf(),
                    Err(e) => {
                        self.status = format!("reload failed: {e}");
                        return self.status.clone();
                    }
                };
                match read_scoped(root, &rel) {
                    Ok(content) => {
                        self.undo_stack.clear();
                        self.loaded_hash = content_hash(&content);
                        self.original = content.clone();
                        self.buffer = content;
                        self.cursor = self.buffer.len();
                        self.dirty = false;
                        self.confirm = false;
                        self.diff_preview = None;
                        self.status = format!(
                            "reloaded {}/{} bytes",
                            self.buffer.len(),
                            self.original.len()
                        );
                    }
                    Err(e) => self.status = format!("reload failed: {e}"),
                }
            }
        }
        self.status.clone()
    }

    /// Enter, step 1: stage the diff. Enter, step 2: write through the
    /// canonical path. Never writes on the first press.
    pub fn stage_or_save(
        &mut self,
        root: &Path,
        rt: &physis_runtime::Runtime,
    ) -> (String, Option<physis_runtime::WriteReceipt>) {
        if !self.dirty {
            self.status = "no changes to save".into();
            return (self.status.clone(), None);
        }
        if !self.confirm {
            let write_path = match &self.scope {
                Some(EditScope::Symbol { .. }) => "Runtime::write_symbol",
                _ => "Runtime::write_object",
            };
            let (added, removed, preview) = self.diff();
            self.diff_preview = Some(preview);
            self.confirm = true;
            self.status = format!(
                "staged: +{added}/-{removed} lines — Enter again to write via {write_path}"
            );
            return (self.status.clone(), None);
        }
        // Optimistic concurrency: refuse if the file changed under us.
        match &self.scope {
            Some(EditScope::Symbol { rel, name }) => {
                let disk = match read_scoped(root, rel) {
                    Ok(d) => d,
                    Err(e) => {
                        self.status = format!("save failed: cannot re-read {}: {e}", rel.display());
                        return (self.status.clone(), None);
                    }
                };
                if content_hash(&disk) != self.loaded_hash {
                    self.confirm = false;
                    self.status =
                        "refused: file changed on disk since open — `r` reload or `d` discard (no silent overwrite)".into();
                    return (self.status.clone(), None);
                }
                let Some(id) = self.id.clone() else {
                    self.status = "save failed: no symbol open".into();
                    return (self.status.clone(), None);
                };
                match rt.write_symbol(&id, &self.buffer) {
                    Ok(receipt) => {
                        self.undo_stack.clear();
                        self.confirm = false;
                        self.diff_preview = None;
                        // Re-read the file so loaded_hash reflects the new file bytes
                        // (the buffer holds symbol bytes, not whole-file bytes).
                        if let Ok(new_disk) = read_scoped(root, rel) {
                            self.loaded_hash = content_hash(&new_disk);
                        }
                        self.original = self.buffer.clone();
                        self.dirty = false;
                        self.status = format!(
                            "wrote symbol `{name}` · {} bytes · +{} symbols / -{} symbols · +{} observations · revision {}",
                            receipt.bytes_written,
                            receipt.added_symbols.len(),
                            receipt.removed_symbols.len(),
                            receipt.observations_added,
                            receipt.new_revision.as_deref().unwrap_or("uncommitted"),
                        );
                        (self.status.clone(), Some(receipt))
                    }
                    Err(e) => {
                        self.confirm = false;
                        self.status = format!("write refused: {e}");
                        (self.status.clone(), None)
                    }
                }
            }
            _ => {
                let rel = match self.rel_or_err() {
                    Ok(r) => r.to_path_buf(),
                    Err(e) => {
                        self.status = format!("save failed: {e}");
                        return (self.status.clone(), None);
                    }
                };
                match read_scoped(root, &rel) {
                    Ok(disk) if content_hash(&disk) != self.loaded_hash => {
                        self.confirm = false;
                        self.status = "refused: file changed on disk since open — `r` reload or `d` discard (no silent overwrite)".into();
                        return (self.status.clone(), None);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        self.status = format!("save failed: cannot re-read {rel:?}: {e}");
                        return (self.status.clone(), None);
                    }
                }
                let Some(id) = self.id.clone() else {
                    self.status = "save failed: no file open".into();
                    return (self.status.clone(), None);
                };
                match rt.write_object(&id, &self.buffer) {
                    Ok(receipt) => {
                        self.undo_stack.clear();
                        self.confirm = false;
                        self.diff_preview = None;
                        self.loaded_hash = content_hash(&self.buffer);
                        self.original = self.buffer.clone();
                        self.dirty = false;
                        self.status = format!(
                            "wrote {} bytes · +{} symbols / -{} symbols · +{} observations · revision {}",
                            receipt.bytes_written,
                            receipt.added_symbols.len(),
                            receipt.removed_symbols.len(),
                            receipt.observations_added,
                            receipt.new_revision.as_deref().unwrap_or("uncommitted"),
                        );
                        (self.status.clone(), Some(receipt))
                    }
                    Err(e) => {
                        self.confirm = false;
                        self.status = format!("write refused: {e}");
                        (self.status.clone(), None)
                    }
                }
            }
        }
    }

    /// Deterministic snapshot of the editor state for tests/docs. No write
    /// can happen here: this method takes `&self` and only reads.
    pub fn report(&self) -> String {
        match (&self.id, &self.scope) {
            (Some(id), Some(EditScope::File { rel })) => {
                let (added, removed, _) = self.diff();
                let open_in: String = self.buffer.lines().next().unwrap_or("").chars().take(60).collect();
                format!(
                    "◈ editor — {id}\n\nFILE      {}\nBYTES     {} (baseline {})\nLINES     {} (baseline {})\nDIRTY     {}\nMODE      {}\nUNDO      {}\nCONFIRM   {}\nDIFF      +{added}/-{removed} lines (preview)\nSTATUS    {}\nFIRST     {open_in}\n",
                    rel.display(),
                    self.buffer.len(),
                    self.original.len(),
                    self.buffer.lines().count(),
                    self.original.lines().count(),
                    self.dirty,
                    if self.insert_mode { "insert" } else { "normal" },
                    self.undo_stack.len(),
                    self.confirm,
                    self.status,
                )
            }
            (Some(id), Some(EditScope::Symbol { rel, name })) => {
                let (added, removed, _) = self.diff();
                let open_in: String = self.buffer.lines().next().unwrap_or("").chars().take(60).collect();
                format!(
                    "◈ editor — {id}\n\nSYMBOL    {}::{name}\nBYTES     {} (baseline {})\nLINES     {} (baseline {})\nDIRTY     {}\nMODE      {}\nUNDO      {}\nCONFIRM   {}\nDIFF      +{added}/-{removed} lines (preview)\nSTATUS    {}\nFIRST     {open_in}\n",
                    rel.display(),
                    self.buffer.len(),
                    self.original.len(),
                    self.buffer.lines().count(),
                    self.original.lines().count(),
                    self.dirty,
                    if self.insert_mode { "insert" } else { "normal" },
                    self.undo_stack.len(),
                    self.confirm,
                    self.status,
                )
            }
            _ => "◈ editor — no file open\n\nfocus a file object and run `:edit` (or open this view)\n".to_string(),
        }
    }
}

impl HudModule<()> for Editor {
    fn id(&self) -> &str {
        "editor"
    }
    fn title(&self) -> &str {
        "Editor"
    }

    fn render(&self, _host: &(), area: Rect, f: &mut Frame) {
        let scope_label = self.scope.as_ref().map(|s| match s {
            EditScope::File { .. } => "file scope",
            EditScope::Symbol { .. } => "symbol scope",
        });
        let title = format!(
            "editor{} · {} · {}",
            self.id
                .as_ref()
                .map(|i| format!(" · {i}"))
                .unwrap_or_default(),
            scope_label.unwrap_or("(none)"),
            if self.dirty { "dirty" } else { "clean" }
        );
        let mut body: Vec<Line> = Vec::new();
        if let Some(id) = self.id.as_deref() {
            body.push(Line::from(format!("scope: {}", id)));
            body.push(Line::from(format!(
                "write path: {}",
                match &self.scope {
                    Some(EditScope::File { rel }) => format!("write_object({})", rel.display()),
                    Some(EditScope::Symbol { rel, name }) => {
                        format!("write_symbol({}::{})", rel.display(), name)
                    }
                    None => "—".to_string(),
                }
            )));
            body.push(Line::from(""));
        }
        if let Some(preview) = &self.diff_preview {
            for l in preview
                .lines()
                .take((area.height as usize).saturating_sub(6))
            {
                body.push(Line::from(l.to_string()));
            }
        } else {
            body.push(Line::from(format!("status: {}", self.status)));
            body.push(Line::from(""));
            for l in self
                .buffer
                .lines()
                .take((area.height as usize).saturating_sub(5))
            {
                body.push(Line::from(l.to_string()));
            }
        }
        body.push(Line::from(ratatui::text::Span::styled(
            if self.insert_mode {
                "-- INSERT --  Esc normal · Enter stage/save"
            } else {
                "-- NORMAL --  i insert · u undo · r reload · d discard · Enter stage/save"
            },
            Style::default().fg(if self.insert_mode {
                ratatui::style::Color::Cyan
            } else {
                ratatui::style::Color::DarkGray
            }),
        )));
        f.render_widget(
            // `Paragraph` does not wrap unless told to, so the key hints were cut
            // at the border on a 60-column terminal ("· E" and nothing after).
            Paragraph::new(body)
                .wrap(ratatui::widgets::Wrap { trim: true })
                .block(Block::default().borders(Borders::ALL).title(title)),
            area,
        );
    }

    fn snapshot(&self, _host: &()) -> Option<String> {
        Some(self.report())
    }

    /// Module-owned keys. Returns true when consumed; false falls through to
    /// the global bindings, so `q`, tab keys and `l` keep working.
    fn handle_key(&mut self, k: KeyEvent) -> bool {
        if self.id.is_none() {
            return false;
        }
        match k.code {
            KeyCode::Esc => {
                self.confirm = false;
                self.insert_mode = false;
                true
            }
            KeyCode::Enter => true, // handled by the caller (needs root + rt)
            KeyCode::Char('i') if !self.insert_mode => {
                self.insert_mode = true;
                true
            }
            KeyCode::Backspace if self.insert_mode => {
                self.backspace();
                true
            }
            KeyCode::Char(c) if self.insert_mode => {
                self.insert_char(c);
                true
            }
            KeyCode::Left => {
                self.move_cursor_char(-1);
                true
            }
            KeyCode::Right => {
                self.move_cursor_char(1);
                true
            }
            KeyCode::Up => {
                self.move_line(-1);
                true
            }
            KeyCode::Down => {
                self.move_line(1);
                true
            }
            KeyCode::Char('d') if !self.insert_mode => {
                self.discard();
                true
            }
            KeyCode::Char('u') if !self.insert_mode => {
                self.undo();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
