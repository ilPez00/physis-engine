//! The unattended loop's plan file — parsed and validated, never executed here.
//!
//! This module exists for one reason: to make the loop's safety restriction
//! **structural rather than a runtime check**. An unattended agent that can
//! `delete` is the thing the M2 plan (option A) refuses to build, and the
//! cheapest way to guarantee that is to reject a `delete` step when the plan is
//! read — before any loop exists that could act on it.
//!
//! The plan is therefore also a *whitelist*: only the four non-destructive
//! operations parse. A future op added to [`crate::Op`] is not silently
//! permitted here; it is absent, and adding it to this parser is a separate,
//! reviewable change with its own test.
//!
//! Nothing in this module touches the filesystem. It reads a JSON document and
//! answers "is this a plan the loop may run?", with a reason when it is not.

use serde::{Deserialize, Serialize};

/// The four operations the unattended loop may perform. `delete` is not among
/// them and cannot be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopOp {
    Mkdir,
    Write,
    Move,
    Copy,
}

impl LoopOp {
    /// The `act` verb this step drives.
    pub fn verb(self) -> &'static str {
        match self {
            LoopOp::Mkdir => "mkdir",
            LoopOp::Write => "write",
            LoopOp::Move => "move",
            LoopOp::Copy => "copy",
        }
    }
}

/// One step of the loop's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopStep {
    /// The change that triggers this step: a glob relative to the watched root.
    pub when: String,
    /// The operation — one of the four non-destructive verbs.
    #[serde(rename = "do")]
    pub op: LoopOp,
    /// Destination path (write/move/copy); templates like `{stem}` allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Source path for move/copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Content for write (required for `write` at parse time; templates
    /// rendered). Relay semantics are copy/move with a templated `from`;
    /// `write` is for generating content, so a content-less write is not a
    /// step and is refused rather than silently writing an empty file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Verifier predicates (the same grammar `act verify --expect-*` uses).
    #[serde(default)]
    pub expect: Vec<String>,
    /// Whether a failed verification stops the loop. Defaults to true: an
    /// unattended agent that keeps going after a failure is the failure.
    #[serde(default = "default_true")]
    pub stop_on_fail: bool,
}

fn default_true() -> bool {
    true
}

/// A whole plan file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopPlan {
    pub steps: Vec<LoopStep>,
}

/// Why a plan was refused. Each variant names the concrete problem so the
/// operator fixes the plan rather than guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The JSON did not parse.
    Malformed(String),
    /// A step named an operation the loop may not perform (e.g. `delete`).
    ForbiddenOp { index: usize, op: String },
    /// A step is missing a field its operation needs.
    MissingField { index: usize, field: &'static str },
    /// The plan has no steps: a loop with nothing to do is a loop that cannot
    /// be reviewed.
    Empty,
    /// A path in the plan escapes the root, is absolute, or names the reserved
    /// state directory. Execution would refuse it anyway; refusing at parse
    /// time means the operator learns before the loop runs, not after.
    UnsafePath {
        index: usize,
        field: &'static str,
        reason: String,
    },
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanError::Malformed(e) => write!(f, "plan is not valid JSON: {e}"),
            PlanError::ForbiddenOp { index, op } => write!(
                f,
                "step {index} asks for `{op}`, which the unattended loop may not perform \
                 (allowed: mkdir, write, move, copy)"
            ),
            PlanError::MissingField { index, field } => {
                write!(f, "step {index} is missing `{field}`")
            }
            PlanError::Empty => write!(f, "plan has no steps"),
            PlanError::UnsafePath {
                index,
                field,
                reason,
            } => write!(f, "step {index} `{field}` is unsafe: {reason}"),
        }
    }
}

impl std::error::Error for PlanError {}

/// Parse and validate a plan document.
///
/// Validation is deliberately strict in the safe direction: an unknown `do`
/// value fails to deserialize into [`LoopOp`] and is reported as a forbidden
/// operation with its own text, so `"delete"` gets the specific refusal rather
/// than a generic type error.
pub fn parse_plan(json: &str) -> Result<LoopPlan, PlanError> {
    // First, deserialize loosely so an unknown/forbidden op gets a precise
    // message instead of serde's "unknown variant".
    let loose: LoosePlan =
        serde_json::from_str(json).map_err(|e| PlanError::Malformed(e.to_string()))?;
    if loose.steps.is_empty() {
        return Err(PlanError::Empty);
    }

    let mut steps = Vec::with_capacity(loose.steps.len());
    for (index, raw) in loose.steps.into_iter().enumerate() {
        let op = match raw.op.as_str() {
            "mkdir" => LoopOp::Mkdir,
            "write" => LoopOp::Write,
            "move" => LoopOp::Move,
            "copy" => LoopOp::Copy,
            other => {
                return Err(PlanError::ForbiddenOp {
                    index,
                    op: other.to_string(),
                })
            }
        };
        // Per-op required fields, checked here so the executor never sees a
        // step it cannot run.
        match op {
            LoopOp::Mkdir => {
                if raw.to.as_deref().unwrap_or("").is_empty() {
                    return Err(PlanError::MissingField { index, field: "to" });
                }
            }
            LoopOp::Write => {
                if raw.to.as_deref().unwrap_or("").is_empty() {
                    return Err(PlanError::MissingField { index, field: "to" });
                }
                if raw.content.as_deref().unwrap_or("").is_empty() {
                    return Err(PlanError::MissingField {
                        index,
                        field: "content",
                    });
                }
            }
            LoopOp::Move | LoopOp::Copy => {
                if raw.from.as_deref().unwrap_or("").is_empty() {
                    return Err(PlanError::MissingField {
                        index,
                        field: "from",
                    });
                }
                if raw.to.as_deref().unwrap_or("").is_empty() {
                    return Err(PlanError::MissingField { index, field: "to" });
                }
            }
        }
        // Paths are validated at plan time. Templates ({stem}/{ext}) are
        // placeholders, not path text, so they are stripped before checking --
        // a `..` in the template position is still caught, because `..` has no
        // place in a template.
        for (field, value) in [("to", raw.to.as_deref()), ("from", raw.from.as_deref())] {
            if let Some(v) = value {
                check_plan_path(index, field, v)?;
            }
        }
        // `when` is a glob, not a path, but a `..` or rooted pattern in it is
        // dead config: changed paths are root-relative, so such a rule can
        // never fire. Silent dead config is how a loop looks busy while doing
        // nothing, so it is refused like any other unsafe path.
        check_plan_path(index, "when", &raw.when)?;
        steps.push(LoopStep {
            when: raw.when,
            op,
            to: raw.to,
            from: raw.from,
            content: raw.content,
            expect: raw.expect,
            stop_on_fail: raw.stop_on_fail,
        });
    }
    Ok(LoopPlan { steps })
}

/// Refuse a plan path that escapes the root, is absolute, or names the reserved
/// state directory -- the same rules `crate::resolve_in_root` enforces at
/// execution, applied here so the plan is rejected before any loop exists.
///
/// The check mirrors the *static* component rules of `validate_user_path` /
/// `resolve_in_root` deliberately rather than calling them: that helper is
/// private to the crate's lib and returns `anyhow::Error`, while this needs a
/// structured `PlanError`. Identical here means the component rules only —
/// `..`, absolute and rooted paths, and the reserved `.physis-act` directory.
/// `resolve_in_root` additionally refuses symlinks at walk time, which a parse
/// check cannot: the path may not exist yet, so there is nothing to inspect.
/// That refusal still happens at execution, where it belongs.
fn check_plan_path(index: usize, field: &'static str, rel: &str) -> Result<(), PlanError> {
    use std::path::{Component, Path};
    if rel.is_empty() {
        return Err(PlanError::MissingField { index, field });
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(PlanError::UnsafePath {
            index,
            field,
            reason: "absolute paths are refused".to_string(),
        });
    }
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(PlanError::UnsafePath {
                    index,
                    field,
                    reason: "`..` is refused".to_string(),
                })
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(PlanError::UnsafePath {
                    index,
                    field,
                    reason: "rooted paths are refused".to_string(),
                })
            }
            Component::Normal(part) if part == ".physis-act" => {
                return Err(PlanError::UnsafePath {
                    index,
                    field,
                    reason: "the .physis-act state directory is reserved".to_string(),
                })
            }
            _ => {}
        }
    }
    Ok(())
}

/// The loose shape: `do` as a plain string, so a forbidden verb is a value we
/// can name rather than a deserialize failure we cannot.
#[derive(Deserialize)]
struct LoosePlan {
    #[serde(default)]
    steps: Vec<LooseStep>,
}

#[derive(Deserialize)]
struct LooseStep {
    #[serde(default)]
    when: String,
    #[serde(rename = "do")]
    op: String,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    expect: Vec<String>,
    #[serde(default = "default_true")]
    stop_on_fail: bool,
}

/// One step the loop will run this tick, with the file that triggered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStep {
    /// Index into `LoopPlan::steps`, so a caller can correlate with the plan.
    pub step_index: usize,
    /// The changed file (relative to the root) that satisfied `when`.
    pub trigger: String,
    /// The step itself, already validated and rendered for this trigger.
    pub step: LoopStep,
    /// Destination with `{stem}` and `{ext}` substituted from `trigger`.
    pub to: Option<String>,
    /// Source with templates substituted (move/copy only).
    pub from: Option<String>,
    /// Predicates with templates substituted.
    pub expect: Vec<String>,
    /// Content with templates substituted (write only).
    pub content: Option<String>,
}

/// Decide what the loop should do given the files that changed since the last
/// tick.
///
/// Pure: no filesystem, no side effects, no clock. The caller passes the set of
/// changed paths (relative to the root, `/`-separated) and gets back the steps
/// that fire, each already rendered with its triggered file's `{stem}`/`{ext}`.
/// This is where "the agent decides", so a wrong decision must fail here in a
/// unit test rather than in a recording.
///
/// A trigger fires at most one step per matching rule, and every rule that
/// matches fires — plan order is preserved, so a step that depends on an
/// earlier one being planned first stays ordered. There is no priority beyond
/// position, and no rule can fire on a path that `when` does not match.
pub fn tick(plan: &LoopPlan, changed: &[String]) -> Vec<PlannedStep> {
    let mut out = Vec::new();
    for (index, step) in plan.steps.iter().enumerate() {
        for path in changed {
            if !physis_discover::exclude::glob_match(&step.when, path) {
                continue;
            }
            let (stem, ext) = split_stem_ext(path);
            let render = |t: &str| render_template(t, &stem, &ext);
            out.push(PlannedStep {
                step_index: index,
                trigger: path.clone(),
                step: step.clone(),
                to: step.to.as_deref().map(render),
                from: step.from.as_deref().map(render),
                expect: step.expect.iter().map(|e| render(e)).collect(),
                content: step.content.as_deref().map(render),
            });
        }
    }
    out
}

/// `dir/name.rs` -> ("name", "rs"); `name` with no extension -> ("name", "").
fn split_stem_ext(path: &str) -> (String, String) {
    let base = path.rsplit('/').next().unwrap_or(path);
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), ext.to_string()),
        _ => (base.to_string(), String::new()),
    }
}

/// Substitute `{stem}` and `{ext}`. Any other brace text is left as-is, so a
/// literal `{` in a path is not silently eaten — a template the loop does not
/// understand is a plan the operator should see unchanged.
fn render_template(template: &str, stem: &str, ext: &str) -> String {
    template.replace("{stem}", stem).replace("{ext}", ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(steps: &str) -> String {
        format!("{{\"steps\":[{steps}]}}")
    }

    #[test]
    fn a_delete_step_is_refused_at_parse_time() {
        // The load-bearing test: the restriction is structural. A plan that
        // names delete never becomes a LoopPlan at all, so no loop can run it.
        let text = plan(r#"{"when":"a.txt","do":"delete","to":"a.txt"}"#);
        let err = parse_plan(&text).expect_err("delete must be refused");
        assert_eq!(
            err,
            PlanError::ForbiddenOp {
                index: 0,
                op: "delete".to_string()
            }
        );
        assert!(
            err.to_string().contains("may not perform"),
            "the refusal must explain itself: {err}"
        );
    }

    #[test]
    fn an_unknown_or_op_is_refused_with_its_name() {
        let text = plan(r#"{"when":"a.txt","do":"chmod","to":"a.txt"}"#);
        let err = parse_plan(&text).expect_err("unknown op must be refused");
        assert!(matches!(err, PlanError::ForbiddenOp { op, .. } if op == "chmod"));
    }

    #[test]
    fn a_well_formed_plan_round_trips() {
        let text = plan(
            r#"{"when":"inbox/*.json","do":"write","content":"x","to":"outbox/{stem}.md",
                "expect":["PATH_PRESENT outbox/{stem}.md"],"stop_on_fail":true}"#,
        );
        let parsed = parse_plan(&text).expect("well-formed plan parses");
        assert_eq!(parsed.steps.len(), 1);
        assert_eq!(parsed.steps[0].op, LoopOp::Write);
        assert_eq!(parsed.steps[0].op.verb(), "write");
        assert_eq!(parsed.steps[0].when, "inbox/*.json");
        assert!(parsed.steps[0].stop_on_fail);
    }

    #[test]
    fn stop_on_fail_defaults_to_true() {
        // Omitted means stop: an unattended loop that keeps going after a
        // failure is the failure, so the default must be the safe one.
        let text = plan(r#"{"when":"a.txt","do":"write","content":"x","to":"a.txt"}"#);
        let parsed = parse_plan(&text).expect("plan parses");
        assert!(parsed.steps[0].stop_on_fail);
    }

    #[test]
    fn a_move_without_a_source_is_missing_a_field() {
        let text = plan(r#"{"when":"a.txt","do":"move","to":"b.txt"}"#);
        let err = parse_plan(&text).expect_err("move needs a source");
        assert_eq!(
            err,
            PlanError::MissingField {
                index: 0,
                field: "from"
            }
        );
    }

    #[test]
    fn a_traversal_destination_is_refused_at_parse_time() {
        // Execution would refuse `..` anyway (resolve_in_root), but a plan that
        // can never run should not parse as valid: the operator learns at plan
        // time, not at 3am when the loop tries and silently does nothing.
        let text = plan(r#"{"when":"in/*.txt","do":"write","content":"x","to":"../../evil.txt"}"#);
        let err = parse_plan(&text).expect_err("a traversal destination must be refused");
        assert!(
            matches!(err, PlanError::UnsafePath { .. }),
            "want UnsafePath, got {err:?}"
        );
    }

    #[test]
    fn an_absolute_destination_is_refused_at_parse_time() {
        let text = plan(r#"{"when":"in/*.txt","do":"write","content":"x","to":"/etc/passwd"}"#);
        let err = parse_plan(&text).expect_err("an absolute destination must be refused");
        assert!(matches!(err, PlanError::UnsafePath { .. }));
    }

    #[test]
    fn a_source_with_traversal_is_refused_at_parse_time() {
        let text = plan(r#"{"when":"in/*.txt","do":"copy","from":"../../x","to":"out/x"}"#);
        let err = parse_plan(&text).expect_err("a traversal source must be refused");
        assert!(matches!(err, PlanError::UnsafePath { .. }));
    }

    #[test]
    fn the_reserved_state_directory_is_refused_at_parse_time() {
        let text = plan(r#"{"when":"in/*.txt","do":"write","content":"x","to":".physis-act/x"}"#);
        let err = parse_plan(&text).expect_err("the reserved dir must be refused");
        assert!(matches!(err, PlanError::UnsafePath { .. }));
    }

    #[test]
    fn templates_are_allowed_but_a_dotdot_template_path_is_not() {
        // `out/{stem}.md` is fine -- a template is a placeholder, not path text.
        let ok = plan(r#"{"when":"in/*.txt","do":"write","content":"x","to":"out/{stem}.md"}"#);
        assert!(parse_plan(&ok).is_ok(), "a normal template must parse");

        // But a template sitting next to `..` still escalates, so it is refused.
        let bad = plan(r#"{"when":"in/*.txt","do":"write","content":"x","to":"../../{stem}.txt"}"#);
        assert!(matches!(
            parse_plan(&bad),
            Err(PlanError::UnsafePath { .. })
        ));
    }

    #[test]
    fn a_when_with_traversal_is_refused_at_parse_time() {
        // A `..` in `when` can never fire: changed paths are root-relative, so
        // the rule is dead config. Refused rather than left to sit silently in
        // a plan that looks like it does something.
        let text = plan(r#"{"when":"../../out/*.txt","do":"write","content":"x","to":"out/x"}"#);
        let err = parse_plan(&text).expect_err("a traversal `when` must be refused");
        assert!(
            matches!(&err, PlanError::UnsafePath { field, .. } if *field == "when"),
            "the refusal must name `when`, got {err:?}"
        );
    }

    #[test]
    fn a_normal_glob_when_still_parses() {
        // The `when` check must not break the globs plans actually use:
        // `*`, `**` and braces are ordinary components to the path check.
        for when in [
            "inbox/*.json",
            "in/**/*.rs",
            "out/{stem}.md",
            "./inbox/*.txt",
        ] {
            let text = plan(&format!(
                r#"{{"when":"{when}","do":"write","content":"x","to":"out/x"}}"#
            ));
            parse_plan(&text).unwrap_or_else(|e| panic!("`{when}` must still parse, got {e}"));
        }
    }

    #[test]
    fn an_empty_plan_is_refused() {
        let err = parse_plan(r#"{"steps":[]}"#).expect_err("an empty plan is not reviewable");
        assert_eq!(err, PlanError::Empty);
    }

    #[test]
    fn delete_is_refused_however_it_is_spelled() {
        // The whitelist is by exact string and is case-sensitive on purpose:
        // "Delete", "DELETE" and a stray space are all *unknown* ops, not
        // aliases for write. None of them may reach the executor.
        for spelling in ["delete", "Delete", "DELETE"] {
            let text = plan(&format!(r#"{{"when":"a","do":"{spelling}","to":"a"}}"#));
            let err = parse_plan(&text).expect_err("delete, in any casing, must be refused");
            assert!(
                matches!(&err, PlanError::ForbiddenOp { op, .. } if op == spelling),
                "the refusal must name the offending spelling, got {err:?}"
            );
        }
        // A stray space is not a delete, but it is also not a valid op: it is
        // refused as unknown rather than silently trimmed into `write`.
        for spelling in [" write", "write "] {
            let text = plan(&format!(r#"{{"when":"a","do":"{spelling}","to":"a"}}"#));
            let err = parse_plan(&text).expect_err("a padded op is not a valid op");
            assert!(
                matches!(err, PlanError::ForbiddenOp { .. }),
                "padded op must be refused, got {err:?}"
            );
        }
    }

    fn plan_of(json: &str) -> LoopPlan {
        parse_plan(json).expect("test plan parses")
    }

    #[test]
    fn a_write_without_content_is_refused_at_parse_time() {
        // A write that writes nothing is not a step: relay semantics belong
        // to copy/move with a templated `from`, so a content-less write is
        // refused like any other missing field rather than silently writing
        // an empty file (slice-3 decision, recorded in the plan).
        let text = plan(r#"{"when":"in/*.txt","do":"write","to":"out/{stem}.txt"}"#);
        let err = parse_plan(&text).expect_err("content-less write must be refused");
        assert!(
            matches!(
                err,
                PlanError::MissingField {
                    field: "content",
                    ..
                }
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn write_content_templates_render_from_the_trigger() {
        let p = plan_of(&plan(
            r#"{"when":"inbox/*.json","do":"write","content":"from {stem}.{ext}","to":"out/{stem}.md"}"#,
        ));
        let fired = tick(&p, &["inbox/a.json".to_string()]);
        assert_eq!(fired[0].content.as_deref(), Some("from a.json"));
    }

    #[test]
    fn a_tick_fires_only_on_paths_the_when_glob_matches() {
        let p = plan_of(&plan(
            r#"{"when":"inbox/*.json","do":"write","content":"x","to":"outbox/{stem}.md"}"#,
        ));
        let changed = [
            "inbox/a.json".to_string(),
            "inbox/notes.txt".to_string(),
            "other/b.json".to_string(),
        ];
        let fired = tick(&p, &changed);
        assert_eq!(fired.len(), 1, "only the matching file fires: {fired:?}");
        assert_eq!(fired[0].trigger, "inbox/a.json");
        assert_eq!(fired[0].to.as_deref(), Some("outbox/a.md"));
    }

    #[test]
    fn templates_fill_stem_and_extension_from_the_trigger() {
        let p = plan_of(&plan(
            r#"{"when":"in/*.rs","do":"copy","from":"in/{stem}.{ext}","to":"out/{stem}.bak"}"#,
        ));
        let fired = tick(&p, &["in/lib.rs".to_string()]);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].from.as_deref(), Some("in/lib.rs"));
        assert_eq!(fired[0].to.as_deref(), Some("out/lib.bak"));
    }

    #[test]
    fn an_unmatched_tick_plans_nothing() {
        let p = plan_of(&plan(
            r#"{"when":"inbox/*.json","do":"write","content":"x","to":"x"}"#,
        ));
        assert!(tick(&p, &["desk/a.json".to_string()]).is_empty());
    }

    #[test]
    fn every_matching_rule_fires_in_plan_order() {
        // Two rules on the same trigger: both fire, in the order written, so a
        // later step never executes before the earlier one it may depend on.
        let p = plan_of(&plan(
            r#"{"when":"in/*.txt","do":"write","content":"x","to":"one/{stem}"},
               {"when":"in/*.txt","do":"write","content":"x","to":"two/{stem}"}"#,
        ));
        let fired = tick(&p, &["in/a.txt".to_string()]);
        assert_eq!(fired.len(), 2, "both rules fire: {fired:?}");
        assert_eq!(fired[0].step_index, 0);
        assert_eq!(fired[0].to.as_deref(), Some("one/a"));
        assert_eq!(fired[1].step_index, 1);
        assert_eq!(fired[1].to.as_deref(), Some("two/a"));
    }

    #[test]
    fn a_step_below_the_fold_never_fires() {
        // `inbox/*.json` does not match a nested file: the glob is not
        // `**`, and a tick that reached into subdirectories would action files
        // the operator scoped out.
        let p = plan_of(&plan(
            r#"{"when":"inbox/*.json","do":"write","content":"x","to":"x"}"#,
        ));
        assert!(tick(&p, &["inbox/sub/a.json".to_string()]).is_empty());
    }

    #[test]
    fn a_double_star_when_reaches_into_subdirectories() {
        // `**` is the operator's opt-in to recursion; without it a nested file
        // does not fire (see a_step_below_the_fold_never_fires). The two are
        // the same glob engine, differing only by the pattern.
        let p = plan_of(&plan(
            r#"{"when":"in/**/*.json","do":"write","content":"x","to":"out/{stem}"}"#,
        ));
        let fired = tick(&p, &["in/deep/sub/a.json".to_string()]);
        assert_eq!(fired.len(), 1, "** reaches nested files: {fired:?}");
        assert_eq!(fired[0].to.as_deref(), Some("out/a"));
    }

    #[test]
    fn predicates_carry_the_same_template_substitution() {
        let p = plan_of(&plan(
            r#"{"when":"in/*.json","do":"write","content":"x","to":"out/{stem}.md",
                "expect":["PATH_PRESENT out/{stem}.md"]}"#,
        ));
        let fired = tick(&p, &["in/a.json".to_string()]);
        assert_eq!(fired[0].expect, vec!["PATH_PRESENT out/a.md".to_string()]);
    }

    #[test]
    fn malformed_json_is_reported_as_such() {
        let err = parse_plan("{not json").expect_err("bad json is reported");
        assert!(matches!(err, PlanError::Malformed(_)));
    }
}
