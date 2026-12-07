//! Notebook: persistent cells of references into the world — no content
//! blobs, no second store. A cell points at a canonical object id
//! (`file:…`, `symbol:…`) or holds a short freeform note. Pattern and
//! validation style ported from physis-pro `src/notebook.rs` (cells carry
//! references, MAX_CELLS, validate-all-errors-at-once); retargeted from web
//! dashboard widgets at physis-next world objects.
//!
//! Persistence: one JSON file per notebook under
//! `StorePaths::notebooks_dir()` — `<root>/.physis-next/notebooks/<id>.json`,
//! honouring `PHYSIS_STORE_DIR`. The world (observations/relations) stays
//! canonical; the notebook only remembers addresses into it.
//!
//! This is a workspace crate rather than a HUD module so it can be tested and
//! reused without the terminal. It depends on the store for paths and on
//! serde for the cell format — nothing else, and in particular nothing from
//! the HUD.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// RFC3339 timestamp for `updated_at`.
///
/// Owned by this crate rather than borrowed from the HUD: a notebook that
/// needs a clock should not have to depend on a terminal application to get
/// one. The previous `crate::app::now_rfc3339()` was the notebook reaching
/// back into the shell for a timestamp.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// A notebook holds at most this many cells (quarry rule: past it the user
/// has rebuilt the junk drawer the feature exists to replace).
pub const MAX_CELLS: usize = 64;

/// Longest note accepted on a cell. Enforced both when adding a note and by
/// `validate`, so a note that could never be saved is refused at the point the
/// user typed it rather than failing later with a discarded error.
pub const MAX_NOTE_CHARS: usize = 2000;

/// How many transcript entries a notebook keeps. The conversation is a
/// working memory, not an archive.
pub const MAX_ASK_CELLS: usize = 32;

/// A step program is one textbox line of the shipped grammar.
pub const MAX_PROGRAM_CHARS: usize = 4000;

/// One cell: a reference into the world, a short note, or the notebook's goal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cell {
    /// A pinned canonical object.
    Ref {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Fingerprint at pin or explicit refresh; missing means unknown history.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed: Option<String>,
    },
    /// Freeform note (short, human).
    ///
    /// `id` is the cell's own identity, not an address: unlike `Ref`'s
    /// `id` (which names the pinned *target*), a note pins nothing, so
    /// there is no target to name. The id is what makes a note
    /// addressable across text edits, reorder and restart — two notes
    /// with identical text remain two distinct objects. Legacy
    /// notebooks written without it load as `None` and gain a uuid v4
    /// on their next save.
    Note {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        text: String,
    },
    /// A runnable step: a textbox program in the shipped
    /// `Runtime::run_textbox_program` grammar.
    ///
    /// Additive: an old notebook file has no `step` tag and loads unchanged.
    /// A step stores the program text only — no result is cached in the cell,
    /// because a receipt that is not re-run is a claim, not evidence.
    Step {
        program: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// A question and its answer: the notebook's transcript.
    ///
    /// Additive: an old notebook file has no `ask` tag and loads unchanged.
    /// `answer` is the deterministic answer (the machine's own evidence), and
    /// `model_reply` is the optional language surface's view of the same
    /// question. The two are kept apart on purpose: a model's words are a
    /// view, never evidence.
    Ask {
        question: String,
        /// Entity ids the answer rests on.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cite: Vec<String>,
        /// The deterministic answer.
        answer: String,
        /// The optional language surface's answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_reply: Option<String>,
    },
    /// What this notebook is for, optionally pointed at an object and scoped to
    /// part of one.
    ///
    /// Separate from `Note` because it behaves differently: a goal can be
    /// **re-pointed** at another object and **re-scoped**, and a goal with a
    /// target is addressable, so it reports live or stale like a pin does. A
    /// note is neither. Encoding that in the type means the HUD does not have to
    /// remember which is which, and an old notebook file without goals still
    /// loads unchanged.
    Goal {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
}

impl Cell {
    /// The canonical object id this cell addresses, if any.
    ///
    /// A goal counts when it is pointed at something: the point of pointing is
    /// to be able to say whether the target still exists.
    pub fn object_id(&self) -> Option<&str> {
        match self {
            Cell::Ref { id, .. } => Some(id),
            Cell::Note { .. } => None,
            Cell::Step { .. } => None,
            Cell::Ask { .. } => None,
            Cell::Goal { target, .. } => target.as_deref(),
        }
    }
    pub fn observed(&self) -> Option<&str> {
        match self {
            Cell::Ref { observed, .. } => observed.as_deref(),
            _ => None,
        }
    }

    /// The question this cell asks, when it is a transcript entry.
    pub fn question(&self) -> Option<&str> {
        match self {
            Cell::Ask { question, .. } => Some(question),
            _ => None,
        }
    }
}

/// A named, ordered list of cells.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Notebook {
    pub id: String,
    #[serde(default)]
    pub cells: Vec<Cell>,
    /// RFC3339; stamped on save, not in pure code (quarry testability rule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Ids become file names — keep them boring.
pub fn validate_id(id: &str) -> Result<String, String> {
    let t = id.trim();
    if t.is_empty() || t.len() > 48 {
        return Err("notebook id must be 1..48 characters".into());
    }
    if !t
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "notebook id '{t}' may only contain letters, digits, '-' and '_'"
        ));
    }
    Ok(t.to_string())
}

/// Validate all problems at once (quarry rule: one error per round-trip is
/// how ten cells become ten round-trips).
pub fn validate(nb: &Notebook) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if let Err(e) = validate_id(&nb.id) {
        errors.push(e);
    }
    if nb.cells.len() > MAX_CELLS {
        errors.push(format!(
            "a notebook holds at most {MAX_CELLS} cells (got {})",
            nb.cells.len()
        ));
    }
    for (i, cell) in nb.cells.iter().enumerate() {
        match cell {
            Cell::Ref { id, .. } => {
                if id.trim().is_empty() {
                    errors.push(format!("cell {}: empty reference", i + 1));
                }
            }
            Cell::Note { text, .. } => {
                if text.trim().is_empty() {
                    errors.push(format!("cell {}: empty note", i + 1));
                }
                if text.chars().count() > MAX_NOTE_CHARS {
                    errors.push(format!("cell {}: note over {MAX_NOTE_CHARS} chars", i + 1));
                }
            }
            Cell::Step { program, .. } => {
                if program.trim().is_empty() {
                    errors.push(format!("cell {}: empty step program", i + 1));
                }
                if program.chars().count() > MAX_PROGRAM_CHARS {
                    errors.push(format!(
                        "cell {}: step program over {MAX_PROGRAM_CHARS} chars",
                        i + 1
                    ));
                }
            }
            Cell::Ask {
                question,
                answer,
                model_reply,
                ..
            } => {
                if question.trim().is_empty() {
                    errors.push(format!("cell {}: empty question", i + 1));
                }
                if question.chars().count() > MAX_NOTE_CHARS {
                    errors.push(format!(
                        "cell {}: question over {MAX_NOTE_CHARS} chars",
                        i + 1
                    ));
                }
                if answer.trim().is_empty() {
                    errors.push(format!("cell {}: empty answer", i + 1));
                }
                if answer.chars().count() > MAX_NOTE_CHARS {
                    errors.push(format!(
                        "cell {}: answer over {MAX_NOTE_CHARS} chars",
                        i + 1
                    ));
                }
                if model_reply
                    .as_deref()
                    .is_some_and(|m| m.chars().count() > MAX_NOTE_CHARS)
                {
                    errors.push(format!(
                        "cell {}: model reply over {MAX_NOTE_CHARS} chars",
                        i + 1
                    ));
                }
            }
            Cell::Goal {
                text,
                target,
                scope,
            } => {
                if text.trim().is_empty() {
                    errors.push(format!("cell {}: empty goal", i + 1));
                }
                if text.chars().count() > MAX_NOTE_CHARS {
                    errors.push(format!("cell {}: goal over {MAX_NOTE_CHARS} chars", i + 1));
                }
                // A target that is present but blank addresses nothing, and the
                // report would then call it live for an object that cannot exist.
                if target.as_deref().is_some_and(|t| t.trim().is_empty()) {
                    errors.push(format!("cell {}: goal target is blank", i + 1));
                }
                if scope
                    .as_deref()
                    .is_some_and(|s| s.chars().count() > MAX_NOTE_CHARS)
                {
                    errors.push(format!(
                        "cell {}: goal scope over {MAX_NOTE_CHARS} chars",
                        i + 1
                    ));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Where a notebook lives, resolving the store the usual way.
pub fn notebook_path(root: &Path, id: &str) -> PathBuf {
    notebook_path_with(root, &physis_config::env::system(), id)
}

/// Ids of every notebook under `root`'s store dir, sorted, invalid names
/// skipped. The file format is untouched — this only reads directory names.
pub fn list_notebooks(root: &Path) -> Vec<String> {
    list_notebooks_with(root, &physis_config::env::system())
}

/// [`list_notebooks`] under an injected environment (hermetic tests).
pub fn list_notebooks_with(root: &Path, env: &dyn physis_config::env::Env) -> Vec<String> {
    let dir = physis_store::StorePaths::for_tree_with(root, env).notebooks_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            if !e.path().is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let stem = name.strip_suffix(".json")?;
            validate_id(stem).ok()
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Move the cell at `from` to position `to`, shifting the cells in between.
/// Pure over the list: no identity is touched, so an address (a note id, a
/// pinned object) keeps naming the same cell. Bounds-checked.
pub fn reorder(cells: &mut Vec<Cell>, from: usize, to: usize) -> bool {
    if from >= cells.len() || to >= cells.len() {
        return false;
    }
    let cell = cells.remove(from);
    cells.insert(to, cell);
    true
}

/// Where a notebook lives under an injected environment.
///
/// Exists so a hermetic test can redirect the store instead of writing into
/// the tree it is observing — the same reason `StorePaths::for_tree_with`
/// exists.
pub fn notebook_path_with(root: &Path, env: &dyn physis_config::env::Env, id: &str) -> PathBuf {
    physis_store::StorePaths::for_tree_with(root, env)
        .notebooks_dir()
        .join(format!("{id}.json"))
}

/// Where the last notebook selection is remembered, under an injected env.
///
/// One small file beside the notebooks; the HUD writes it on `:nb open` and
/// reads it at startup, so a named notebook survives a restart.
pub fn selection_path_with(root: &Path, env: &dyn physis_config::env::Env) -> PathBuf {
    physis_store::StorePaths::for_tree_with(root, env)
        .notebooks_dir()
        .join(".selected")
}

/// The last notebook selection, or `default` when none was recorded.
///
/// An unreadable file or an id that no longer validates falls back to
/// `default`: a corrupt selection must not make the notebook unreachable.
pub fn last_selection_with(root: &Path, env: &dyn physis_config::env::Env) -> String {
    match std::fs::read_to_string(selection_path_with(root, env)) {
        Ok(id) => validate_id(id.trim()).unwrap_or_else(|_| "default".to_string()),
        Err(_) => "default".to_string(),
    }
}

/// Remember the selection atomically. An invalid id is refused by name —
/// the same rule the notebook file itself follows.
pub fn set_last_selection_with(
    root: &Path,
    env: &dyn physis_config::env::Env,
    id: &str,
) -> anyhow::Result<()> {
    let id = validate_id(id).map_err(|e| anyhow::anyhow!("{e}"))?;
    let path = selection_path_with(root, env);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("physis-tmp");
    std::fs::write(&tmp, &id)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// [`last_selection_with`] under the system environment.
pub fn last_selection(root: &Path) -> String {
    last_selection_with(root, &physis_config::env::system())
}

/// [`set_last_selection_with`] under the system environment.
pub fn set_last_selection(root: &Path, id: &str) -> anyhow::Result<()> {
    set_last_selection_with(root, &physis_config::env::system(), id)
}

impl Notebook {
    /// Load from the canonical location. Missing file = empty default.
    pub fn load(root: &Path, id: &str) -> Self {
        let id = validate_id(id).unwrap_or_else(|_| "default".to_string());
        match std::fs::read_to_string(notebook_path(root, &id)) {
            Ok(txt) => serde_json::from_str(&txt).unwrap_or(Self {
                id,
                cells: vec![],
                updated_at: None,
            }),
            Err(_) => Self {
                id,
                cells: vec![],
                updated_at: None,
            },
        }
    }

    /// Atomic save under an injected environment. See [`notebook_path_with`].
    pub fn save_with(
        &mut self,
        root: &Path,
        env: &dyn physis_config::env::Env,
    ) -> anyhow::Result<()> {
        validate(self).map_err(|es| anyhow::anyhow!("{}", es.join("; ")))?;
        self.assign_note_ids();
        self.updated_at = Some(now_rfc3339());
        let path = notebook_path_with(root, env, &self.id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.physis-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Atomic save (tmp + rename in the same dir).
    ///
    /// Takes `&mut self` to stamp `updated_at`. The field was declared and
    /// serialised but never written by anything, so every notebook on disk had
    /// `updated_at: None` and the field carried no information at all.
    pub fn save(&mut self, root: &Path) -> anyhow::Result<()> {
        validate(self).map_err(|es| anyhow::anyhow!("{}", es.join("; ")))?;
        self.assign_note_ids();
        self.updated_at = Some(now_rfc3339());
        let path = notebook_path(root, &self.id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.physis-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Pin a focused object (no-op when already pinned).
    pub fn pin(&mut self, id: &str) -> bool {
        self.pin_with_baseline(id, None)
    }

    pub fn pin_with_baseline(&mut self, id: &str, baseline: Option<String>) -> bool {
        if self.cells.iter().any(|c| c.object_id() == Some(id)) {
            return false;
        }
        if self.cells.len() >= MAX_CELLS {
            return false;
        }
        self.cells.push(Cell::Ref {
            id: id.to_string(),
            note: None,
            observed: baseline,
        });
        true
    }

    /// Explicitly re-baseline a pinned cell to `observed` (or clear it with
    /// `None`). Preserves the note. Returns false when the id is not pinned.
    ///
    /// This is the only path that clears baseline-unknown — never automatic.
    pub fn set_baseline(&mut self, id: &str, observed: Option<String>) -> bool {
        for cell in &mut self.cells {
            if let Cell::Ref {
                id: cid,
                observed: obs,
                ..
            } = cell
            {
                if cid == id {
                    *obs = observed;
                    return true;
                }
            }
        }
        false
    }

    /// Derived scan: indices of cells that pin `id`. No second graph store —
    /// just a linear walk over the bounded cell list.
    pub fn matching_cells(&self, id: &str) -> Vec<usize> {
        self.cells
            .iter()
            .enumerate()
            .filter(|(_, c)| c.object_id() == Some(id))
            .map(|(i, _)| i)
            .collect()
    }

    /// Append a freeform note to the notebook.
    /// Reached from the textbox via `:nb add <text>`.
    ///
    /// Enforces the same limits `validate` does, so a note that could never be
    /// saved is rejected here rather than building a cell that fails at save
    /// time with the error then discarded.
    /// Add a runnable step. Same refusals as a note, plus the program limit.
    pub fn add_step(&mut self, program: &str) -> bool {
        let p = program.trim();
        if p.is_empty() || p.chars().count() > MAX_PROGRAM_CHARS {
            return false;
        }
        if self.cells.len() >= MAX_CELLS {
            return false;
        }
        self.cells.push(Cell::Step {
            program: p.to_string(),
            note: None,
        });
        true
    }

    /// The step programs, in cell order (the run order).
    pub fn steps(&self) -> Vec<&str> {
        self.cells
            .iter()
            .filter_map(|c| match c {
                Cell::Step { program, .. } => Some(program.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn add_note(&mut self, text: &str) -> bool {
        let t = text.trim();
        if t.is_empty() || t.chars().count() > MAX_NOTE_CHARS {
            return false;
        }
        if self.cells.len() >= MAX_CELLS {
            return false;
        }
        self.cells.push(Cell::Note {
            id: Some(uuid::Uuid::new_v4().to_string()),
            text: t.to_string(),
        });
        true
    }

    /// Append a question and its answer to the transcript.
    ///
    /// The transcript is bounded: at most `MAX_ASK_CELLS` entries are kept, so
    /// a long conversation cannot turn the notebook into a log file. The
    /// oldest entry is dropped first, and the count is reported by the caller.
    pub fn add_ask(
        &mut self,
        question: &str,
        cite: Vec<String>,
        answer: &str,
        model_reply: Option<String>,
    ) -> bool {
        let q = question.trim();
        let a = answer.trim();
        if q.is_empty()
            || a.is_empty()
            || q.chars().count() > MAX_NOTE_CHARS
            || a.chars().count() > MAX_NOTE_CHARS
        {
            return false;
        }
        if model_reply
            .as_deref()
            .is_some_and(|m| m.chars().count() > MAX_NOTE_CHARS)
        {
            return false;
        }
        if self.cells.len() >= MAX_CELLS {
            // Make room by dropping the oldest transcript entry, never a pin.
            if let Some(pos) = self.cells.iter().position(|c| c.question().is_some()) {
                self.cells.remove(pos);
            } else {
                return false;
            }
        }
        self.cells.push(Cell::Ask {
            question: q.to_string(),
            cite,
            answer: a.to_string(),
            model_reply,
        });
        // Keep the transcript bounded even when the notebook itself is not full.
        let asks = self.cells.iter().filter(|c| c.question().is_some()).count();
        if asks > MAX_ASK_CELLS {
            let mut to_drop = asks - MAX_ASK_CELLS;
            let mut i = 0;
            while to_drop > 0 && i < self.cells.len() {
                if self.cells[i].question().is_some() {
                    self.cells.remove(i);
                    to_drop -= 1;
                } else {
                    i += 1;
                }
            }
        }
        true
    }

    /// The transcript entries, oldest first.
    pub fn asks(&self) -> Vec<&Cell> {
        self.cells
            .iter()
            .filter(|c| c.question().is_some())
            .collect()
    }

    /// The goal cell, if this notebook has one.
    pub fn goal(&self) -> Option<&Cell> {
        self.cells.iter().find(|c| matches!(c, Cell::Goal { .. }))
    }

    fn goal_mut(&mut self) -> Option<&mut Cell> {
        self.cells
            .iter_mut()
            .find(|c| matches!(c, Cell::Goal { .. }))
    }

    /// Set the goal's text, creating the cell when the notebook has none.
    /// Reached from the textbox via `:nb goal <text>`.
    ///
    /// Setting the text leaves any existing target and scope alone: re-scoping
    /// a goal is a separate, deliberate act (`:nb point`, `:nb scope`), so
    /// editing the words never silently moves what the goal is about.
    pub fn set_goal(&mut self, text: &str) -> bool {
        let t = text.trim();
        if t.is_empty() || t.chars().count() > MAX_NOTE_CHARS {
            return false;
        }
        match self.goal_mut() {
            Some(Cell::Goal { text, .. }) => {
                *text = t.to_string();
                true
            }
            _ => {
                if self.cells.len() >= MAX_CELLS {
                    return false;
                }
                self.cells.push(Cell::Goal {
                    text: t.to_string(),
                    target: None,
                    scope: None,
                });
                true
            }
        }
    }

    /// Point the goal at a canonical object id, or clear the point with `None`.
    /// Reached from the textbox via `:nb point <id>` / `:nb point -`.
    ///
    /// Rejects a blank id for the same reason `validate` does: a present-but-
    /// blank target would report as live for an object that cannot exist.
    pub fn point_goal(&mut self, id: Option<&str>) -> bool {
        let next = match id {
            None => None,
            Some(t) => {
                let t = t.trim();
                if t.is_empty() {
                    return false;
                }
                Some(t.to_string())
            }
        };
        match self.goal_mut() {
            Some(Cell::Goal { target, .. }) => {
                *target = next;
                true
            }
            _ => false,
        }
    }

    /// Re-scope the goal, or clear the scope with an empty string.
    /// Reached from the textbox via `:nb scope <text>` / `:nb scope -`.
    pub fn scope_goal(&mut self, scope: &str) -> bool {
        let s = scope.trim();
        if s.chars().count() > MAX_NOTE_CHARS {
            return false;
        }
        let next = if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        };
        match self.goal_mut() {
            Some(Cell::Goal { scope, .. }) => {
                *scope = next;
                true
            }
            _ => false,
        }
    }

    /// Attach (or clear) a note on an already-pinned object.
    /// Reached from the textbox via `:nb note <id> [text]`.
    ///
    /// This was `#[allow(dead_code)]` with no caller anywhere, which made it
    /// the only producer of a non-`None` note on a pinned cell — so every
    /// render branch that displays a cell note was unreachable in the shipped
    /// UI. `:nb pin <id> [note]` now routes here.
    pub fn pin_note(&mut self, id: &str, note: &str) -> bool {
        let t = note.trim();
        // Enforced here as well as in `validate`, so an over-long note is
        // refused where the user typed it instead of producing a cell that
        // cannot be saved.
        if t.chars().count() > MAX_NOTE_CHARS {
            return false;
        }
        for cell in &mut self.cells {
            if let Cell::Ref {
                id: cid, note: n, ..
            } = cell
            {
                if cid == id {
                    *n = if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    };
                    return true;
                }
            }
        }
        // Not pinned yet: note it, which pins it with the note attached.
        if self.cells.len() >= MAX_CELLS {
            return false;
        }
        self.cells.push(Cell::Ref {
            id: id.to_string(),
            note: if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            },
            observed: None,
        });
        true
    }

    pub fn remove(&mut self, index: usize) -> Option<Cell> {
        if index < self.cells.len() {
            Some(self.cells.remove(index))
        } else {
            None
        }
    }

    /// The identity of the note cell at `index`, if it is a note
    /// that has one.
    ///
    /// `None` for a `Ref` or `Goal` (those are addressed by their
    /// target through `object_id`), for a note that predates
    /// identity, and for an out-of-range index.
    pub fn note_id(&self, index: usize) -> Option<&str> {
        match self.cells.get(index) {
            Some(Cell::Note { id: Some(id), .. }) => Some(id.as_str()),
            _ => None,
        }
    }

    /// Move the cell at `from` to position `to`, shifting the
    /// cells in between. Bounds-checked; `false` means nothing
    /// moved.
    ///
    /// A move changes position only: the cell's identity travels
    /// with it, so an address (a note id, a pinned object) keeps
    /// naming the same cell.
    pub fn move_cell(&mut self, from: usize, to: usize) -> bool {
        reorder(&mut self.cells, from, to)
    }

    /// Exchange the cells at `a` and `b`. Bounds-checked; `false`
    /// means nothing swapped.
    pub fn swap_cells(&mut self, a: usize, b: usize) -> bool {
        if a >= self.cells.len() || b >= self.cells.len() {
            return false;
        }
        self.cells.swap(a, b);
        true
    }

    /// Give every unkeyed note cell a uuid v4, in place.
    ///
    /// Migration for notebooks written before notes had identity.
    /// The legacy cell loads as `None` and is preserved as-is in
    /// memory — a read does not mutate — and the id is assigned
    /// on the save path, the moment it becomes durable. Assigning
    /// at load instead would invent a different id on every read
    /// that never reaches a save, and `serde_json::from_str`
    /// (which callers and tests use directly) bypasses `load`
    /// entirely, so the presence of an id would depend on which
    /// path parsed the same file.
    fn assign_note_ids(&mut self) {
        for cell in &mut self.cells {
            if let Cell::Note { id, .. } = cell {
                if id.is_none() {
                    *id = Some(uuid::Uuid::new_v4().to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod ask_transcript {
    use super::*;

    /// A notebook written before the transcript existed must load unchanged —
    /// byte for byte — and gain nothing.
    #[test]
    fn notebook_old_file_loads_unchanged() {
        let source = r#"{"id":"old","cells":[{"kind":"ref","id":"file:a.rs","note":"keep","observed":"fnv:123"},{"kind":"note","id":"n1","text":"hi"},{"kind":"step","program":"context file:a.rs"},{"kind":"goal","text":"g","target":"file:b.rs"}]}"#;
        let nb: Notebook = serde_json::from_str(source).unwrap();
        let back = serde_json::to_string(&nb).unwrap();
        let original: serde_json::Value = serde_json::from_str(source).unwrap();
        let roundtrip: serde_json::Value = serde_json::from_str(&back).unwrap();
        assert_eq!(original, roundtrip, "an old file must round-trip unchanged");
        assert_eq!(nb.cells.len(), 4);
    }

    /// The transcript is bounded and keeps the pins: a long conversation
    /// drops the oldest question, never a pin.
    #[test]
    fn transcript_is_bounded_and_keeps_pins() {
        let mut nb = Notebook {
            id: "t".into(),
            ..Default::default()
        };
        assert!(nb.pin("file:a.rs"));
        for i in 0..(MAX_ASK_CELLS + 5) {
            assert!(nb.add_ask(
                &format!("q{i}"),
                vec!["file:a.rs".into()],
                "an answer",
                None
            ));
        }
        assert_eq!(nb.asks().len(), MAX_ASK_CELLS);
        assert!(
            nb.cells.iter().any(|c| c.object_id() == Some("file:a.rs")),
            "a pin is never dropped to make room for a question"
        );
    }

    /// A model reply is kept beside the deterministic answer, never in place
    /// of it.
    #[test]
    fn model_reply_is_optional_and_separate() {
        let mut nb = Notebook {
            id: "t".into(),
            ..Default::default()
        };
        assert!(nb.add_ask(
            "q",
            vec!["file:a.rs".into()],
            "the machine's answer",
            Some("the model's view".into())
        ));
        match &nb.cells[0] {
            Cell::Ask {
                question,
                cite,
                answer,
                model_reply,
            } => {
                assert_eq!(question, "q");
                assert_eq!(cite, &vec!["file:a.rs".to_string()]);
                assert_eq!(answer, "the machine's answer");
                assert_eq!(model_reply.as_deref(), Some("the model's view"));
            }
            other => panic!("expected an Ask cell, got {other:?}"),
        }
        // An empty answer is refused, not stored.
        assert!(!nb.add_ask("q", vec![], "  ", None));
    }
}

#[cfg(test)]
mod historical_baseline_recovery {
    use super::*;
    #[test]
    fn historical_baseline_survives_read_and_write_alongside_goals() {
        let source = r#"{"id":"old","cells":[{"kind":"ref","id":"file:a.rs","note":"keep","observed":"fnv:123"},{"kind":"goal","text":"new goal","target":"file:b.rs"}]}"#;
        let nb: Notebook = serde_json::from_str(source).unwrap();
        let roundtrip = serde_json::to_value(nb).unwrap();
        assert_eq!(
            roundtrip["cells"][0]["observed"], "fnv:123",
            "must not erase stored evidence"
        );
        assert_eq!(roundtrip["cells"][1]["kind"], "goal");
    }
}
