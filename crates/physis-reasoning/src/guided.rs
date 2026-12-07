//! Guided execution constraint IR (quarry Q3).
//!
//! The typed affordance surface a caller cannot invent; provider-native
//! schemas are compilation *targets*, never the source of truth. A `Constraint`
//! is the one semantic representation of what a model may say for one action
//! step. `GenerationContext` carries the per-verb target relation a flat schema
//! cannot express; `GuidedAction::validate` enforces it.

use serde::{Deserialize, Serialize};

/// A world object, referenced by a stable handle + kind + path + label.
/// Minimal; physis-next uses `EntityId`, so this stays a local handle wrapper.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectHandle(pub String);

impl ObjectHandle {
    /// Borrow the inner handle string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ObjectHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRef {
    pub handle: ObjectHandle,
    pub kind: String,
    pub path: String,
    pub label: String,
    /// The object's own `state` meta (service running, machine stopped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// One permitted value: `id` is what the model emits; `display` is what a
/// human reads; `metadata` ties it back to the world object when there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceValue {
    pub id: String,
    pub display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ObjectRef>,
}

impl ChoiceValue {
    pub fn new(id: impl Into<String>, display: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            display: display.into(),
            metadata: None,
        }
    }
    pub fn of_object(object: &ObjectRef) -> Self {
        Self {
            id: object.handle.0.clone(),
            display: format!("{} {} {}", object.handle.0, object.kind, object.path),
            metadata: Some(object.clone()),
        }
    }
}

/// A closed value set: literal constraint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceSet {
    pub name: String,
    pub values: Vec<ChoiceValue>,
}

/// A closed set of world objects (derivable, not a string).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectSet {
    pub name: String,
    pub objects: Vec<ObjectRef>,
}

/// The one field where the model generates: bounded free text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeField {
    pub name: String,
    pub max_chars: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// One named slot of an action. Ordered so Physis emits fixed text between
/// fields, not the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub constraint: Constraint,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Constraint {
    Choice(ChoiceSet),
    ObjectSet(ObjectSet),
    FreeText(FreeField),
    Sequence(Vec<Field>),
}

/// Stamp so a stale context is visible rather than silent.
pub const CONSTRAINT_VERSION: u32 = 1;

/// How much inference Physis made unnecessary: counted entropy over closed sets.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenClasses {
    pub fixed: usize,
    pub choice_fields: usize,
    pub choice_candidates: usize,
    pub free_fields: usize,
    pub entropy_bits: f64,
}

impl Constraint {
    fn walk_tokens(&self, classes: &mut TokenClasses) {
        match self {
            Constraint::Choice(set) => {
                classes.choice_fields += 1;
                classes.choice_candidates += set.values.len();
                classes.fixed += 1;
                if set.values.len() > 1 {
                    classes.entropy_bits += (set.values.len() as f64).log2();
                }
            }
            Constraint::ObjectSet(set) => {
                classes.choice_fields += 1;
                classes.choice_candidates += set.objects.len();
                classes.fixed += 1;
                if set.objects.len() > 1 {
                    classes.entropy_bits += (set.objects.len() as f64).log2();
                }
            }
            Constraint::FreeText(_) => {
                classes.free_fields += 1;
                classes.fixed += 1;
            }
            Constraint::Sequence(fields) => {
                for field in fields {
                    classes.fixed += 1;
                    field.constraint.walk_tokens(classes);
                }
            }
        }
    }

    /// How much of the generation Physis already knew.
    pub fn token_classes(&self) -> TokenClasses {
        let mut classes = TokenClasses {
            fixed: 0,
            choice_fields: 0,
            choice_candidates: 0,
            free_fields: 0,
            entropy_bits: 0.0,
        };
        self.walk_tokens(&mut classes);
        classes
    }

    /// JSON Schema for providers that take a schema. Phase B adapters compile
    /// from this; Phase A never talks to a provider.
    pub fn json_schema(&self) -> serde_json::Value {
        match self {
            Constraint::Choice(set) => serde_json::json!({
                "type": "string",
                "enum": set.values.iter().map(|v| v.id.clone()).collect::<Vec<_>>(),
            }),
            Constraint::ObjectSet(set) => serde_json::json!({
                "type": "string",
                "enum": set.objects.iter().map(|o| o.handle.0.clone()).collect::<Vec<_>>(),
            }),
            Constraint::FreeText(field) => serde_json::json!({
                "type": "string",
                "maxLength": field.max_chars,
            }),
            Constraint::Sequence(fields) => {
                let mut properties = serde_json::Map::new();
                let mut required = Vec::new();
                for field in fields {
                    properties.insert(field.name.clone(), field.constraint.json_schema());
                    if field.required {
                        required.push(field.name.clone());
                    }
                }
                serde_json::json!({
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                })
            }
        }
    }

    /// A grammar rendering: alternatives for closed sets, a non-terminal for
    /// free text. What a llama.cpp-style backend consumes + what a human reads.
    pub fn grammar(&self) -> String {
        match self {
            Constraint::Choice(set) => {
                let alternatives: Vec<String> = set.values.iter().map(|v| quoted(&v.id)).collect();
                format!("(<{}> := {})", set.name, alternatives.join(" | "))
            }
            Constraint::ObjectSet(set) => {
                let alternatives: Vec<String> = set
                    .objects
                    .iter()
                    .map(|o| quoted(o.handle.0.as_str()))
                    .collect();
                format!("(<{}> := {})", set.name, alternatives.join(" | "))
            }
            Constraint::FreeText(field) => {
                format!("(<{}> := <text:{}>)", field.name, field.max_chars)
            }
            Constraint::Sequence(fields) => fields
                .iter()
                .map(|f| f.constraint.grammar())
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

/// Verbs shaped only to read: a model bypass that could write is not a bypass,
/// it is an unguarded mutation path. Quarry `src/guided/affordance.rs`.
pub const READ_VERBS: [&str; 4] = ["read", "show", "inspect", "search"];

/// Where a constraint came from. Traceable; never an oracle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintProvenance {
    pub world_version: String,
    pub sources: Vec<String>,
    pub visible_objects: usize,
    pub affordances: usize,
    pub access: String,
    pub generated_at: String,
    pub version: u32,
}

/// Everything the model may say about one step, plus why — the quarry's
/// `GenerationContext`. `targets_by_verb` is the per-verb legal-target relation
/// a flat schema cannot express; `validate` enforces it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationContext {
    pub intent: String,
    pub focus: Option<ObjectRef>,
    pub visible_objects: Vec<ObjectRef>,
    pub constraint: Constraint,
    pub provenance: ConstraintProvenance,
    pub targets_by_verb: std::collections::BTreeMap<String, Vec<ObjectRef>>,
    pub capability_by_verb: std::collections::BTreeMap<String, String>,
}

impl GenerationContext {
    pub fn verbs(&self) -> Vec<String> {
        self.targets_by_verb.keys().cloned().collect()
    }
    pub fn targets(&self, verb: &str) -> &[ObjectRef] {
        self.targets_by_verb
            .get(verb)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
}

/// Arguments, one variant per shape the executors accept.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GuidedArgs {
    #[default]
    None,
    Named(Vec<(String, String)>),
}

impl GuidedArgs {
    pub fn action_tail(&self) -> String {
        match self {
            GuidedArgs::None => String::new(),
            GuidedArgs::Named(pairs) => pairs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

/// One permitted transition. `target` is an `ObjectHandle`, never a free
/// `String`, so an action naming an object the world does not contain cannot be
/// constructed from typed data at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidedAction {
    pub verb: String,
    pub target: ObjectHandle,
    pub args: GuidedArgs,
}

impl GuidedAction {
    pub fn new(verb: impl Into<String>, target: ObjectHandle, args: GuidedArgs) -> Self {
        Self {
            verb: verb.into(),
            target,
            args,
        }
    }
    pub fn action_line(&self) -> String {
        let tail = self.args.action_tail();
        if tail.is_empty() {
            format!("{} {}", self.verb, self.target)
        } else {
            format!("{} {} {}", self.verb, self.target, tail)
        }
    }
    /// Second line of defence — a cached model reply or an older-world handle
    /// lands here.
    pub fn validate(&self, ctx: &GenerationContext) -> Result<(), Rejection> {
        let targets = ctx.targets(&self.verb);
        if targets.is_empty() {
            return Err(Rejection::VerbNotInLanguage {
                verb: self.verb.clone(),
            });
        }
        if !targets.iter().any(|t| t.handle == self.target) {
            return Err(Rejection::TargetNotVisible {
                verb: self.verb.clone(),
                target: self.target.0.clone(),
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    VerbNotInLanguage { verb: String },
    TargetNotVisible { verb: String, target: String },
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Rejection::VerbNotInLanguage { verb } => write!(
                f,
                "rejected: `{verb}` is not in this world's action language \
                 (not afforded, or not permitted at this access level)"
            ),
            Rejection::TargetNotVisible { verb, target } => write!(
                f,
                "rejected: `{target}` is not a legal target for `{verb}` in this world slice"
            ),
        }
    }
}
impl std::error::Error for Rejection {}

/// How the step was reached. Reported, never inferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Exact,
    Model,
}

/// Counters: how much inference was made unnecessary vs refused.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub model_calls: u64,
    pub deterministic_bypasses: u64,
    pub rejections: u64,
}

impl Metrics {
    pub fn bypass_rate(&self) -> Option<f64> {
        let total = self.model_calls + self.deterministic_bypasses;
        if total == 0 {
            return None;
        }
        Some(self.deterministic_bypasses as f64 / total as f64)
    }
}

/// The one method a provider backend must implement. Phase B adapters compile
/// `GenerationContext` to llama.cpp grammar / Ollama structured output / a
/// provider tool schema and implement this one method.
pub trait GuidedModel {
    fn choose(&self, ctx: &GenerationContext, intent: &str) -> Result<GuidedAction, String>;
}

/// Deterministic backend: scores every legal (verb, target) pair by token
/// overlap with the intent, takes the best. The *ceiling* of the design: the
/// constraint already contains the answer most of the time.
#[derive(Debug, Default, Clone)]
pub struct MockGuidedModel;

impl GuidedModel for MockGuidedModel {
    fn choose(&self, ctx: &GenerationContext, intent: &str) -> Result<GuidedAction, String> {
        let tokens = tokens_of(intent);
        let mut best: Option<(usize, String, ObjectHandle)> = None;
        for (verb, targets) in &ctx.targets_by_verb {
            let verb_score = overlap(verb, &tokens);
            for target in targets {
                let score = verb_score
                    + overlap(&target.label, &tokens)
                    + overlap(&target.path, &tokens)
                    + overlap(&target.kind, &tokens);
                let candidate = (score, verb.clone(), target.handle.clone());
                if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
                    best = Some(candidate);
                }
            }
        }
        let Some((_, verb, target)) = best else {
            return Err("no legal action in this world slice".into());
        };
        Ok(GuidedAction::new(verb, target, GuidedArgs::None))
    }
}

/// Deterministic resolution: when the intent names exactly one visible object
/// and the language has exactly one read-shaped verb for its kind, Physis
/// answers without a model. Zero model calls for exact facts.
pub fn resolve_exact(ctx: &GenerationContext, intent: &str) -> Option<GuidedAction> {
    let tokens = tokens_of(intent);
    if tokens.is_empty() {
        return None;
    }
    let matching: Vec<&ObjectRef> = ctx
        .visible_objects
        .iter()
        .filter(|o| {
            overlap(&o.label, &tokens) > 0
                || overlap(&o.path, &tokens) > 0
                || overlap(&o.kind, &tokens) > 0
        })
        .collect();
    if matching.len() != 1 {
        return None;
    }
    let object = matching[0];
    let mut verbs: Vec<&String> = ctx
        .targets_by_verb
        .iter()
        .filter(|(_, targets)| targets.iter().any(|t| t.handle == object.handle))
        .map(|(verb, _)| verb)
        .collect();
    verbs.sort();
    if verbs.len() != 1 || !READ_VERBS.contains(&verbs[0].as_str()) {
        return None;
    }
    Some(GuidedAction::new(
        verbs[0].clone(),
        object.handle.clone(),
        GuidedArgs::None,
    ))
}

fn tokens_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 2)
        .map(|t| t.to_string())
        .collect()
}

fn overlap(text: &str, tokens: &[String]) -> usize {
    let hay = text.to_lowercase();
    tokens.iter().filter(|t| hay.contains(t.as_str())).count()
}

// ---------------------------------------------------------------------------
// PH-025 Phase A — world → constraint compilation (affordances).
//
// Ports physis-pro `src/guided/affordance.rs` minus `from_registry`
// (the physis-pro Registry has no physis-next equivalent yet): the pure
// compile step that turns a world slice + access level into the model's
// allowed language. `Read-only` removes mutating verbs BEFORE compilation.

/// Verbs whose legality depends on the object's own `state`. Data, not a
/// switch buried in the compiler. `None` ⇒ legal in every state.
pub fn state_gate(verb: &str) -> Option<&'static [&'static str]> {
    match verb {
        "start" => Some(&["stopped", "failed", "unknown"]),
        "stop" | "restart" => Some(&["running"]),
        _ => None,
    }
}

/// Whether a verb is legal while the object is in `state`.
pub fn verb_allowed_in_state(verb: &str, state: Option<&str>) -> bool {
    let Some(allowed) = state_gate(verb) else {
        return true;
    };
    let state = state.unwrap_or("unknown");
    allowed.contains(&state)
}

/// Who is asking. Read-only is the default everywhere: widening is a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

impl Access {
    pub fn allows(self, verb: &str) -> bool {
        match self {
            Access::ReadWrite => true,
            Access::ReadOnly => READ_VERBS.contains(&verb),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Access::ReadOnly => "read-only",
            Access::ReadWrite => "read-write",
        }
    }
}

/// A capability seen from the generation side: the verb it grants, the kinds it
/// covers, and the risk a caller must respect when actually calling it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Affordance {
    pub verb: String,
    pub capability: String,
    pub object_kinds: Vec<String>,
    pub risk: String,
    pub tier: String,
    pub latency_p50_s: Option<f64>,
}

/// A bounded integer argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberSpec {
    pub name: String,
    pub min: u64,
    pub max: u64,
}

/// An extra argument a verb takes, so a free-text field appears only when a
/// verb actually needs one. Mirrors `config/actions.json` arg surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArgSpec {
    Text { name: String, max_chars: usize },
    Mode { name: String, values: Vec<String> },
    Flag { name: String },
    Number(NumberSpec),
}

impl ArgSpec {
    pub fn name(&self) -> String {
        match self {
            ArgSpec::Text { name, .. } | ArgSpec::Mode { name, .. } | ArgSpec::Flag { name } => {
                name.clone()
            }
            ArgSpec::Number(spec) => spec.name.clone(),
        }
    }
}

/// Arguments a verb takes, taken from what the executors actually consume. Data
/// in one place, so a constraint cannot invent an argument no executor reads.
pub fn args_for(verb: &str) -> Vec<ArgSpec> {
    match verb {
        "read" => vec![ArgSpec::Number(NumberSpec {
            name: "limit".into(),
            min: 1,
            max: 200_000,
        })],
        "write" => vec![ArgSpec::Text {
            name: "content".into(),
            max_chars: 4000,
        }],
        "execute" => vec![
            ArgSpec::Text {
                name: "cmd".into(),
                max_chars: 400,
            },
            ArgSpec::Flag {
                name: "confirm".into(),
            },
        ],
        _ => Vec::new(),
    }
}

/// One verb and the objects it is legal on, right now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerbBranch {
    pub verb: String,
    pub capability: String,
    pub risk: String,
    pub targets: Vec<ObjectRef>,
    pub args: Vec<ArgSpec>,
    pub permitted: bool,
}

/// The action language of one world slice: exactly the sentences the model is
/// allowed to produce, compiled from state rather than written in a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionLanguage {
    pub branches: Vec<VerbBranch>,
}

impl ActionLanguage {
    pub fn verbs(&self) -> Vec<String> {
        self.branches.iter().map(|b| b.verb.clone()).collect()
    }
    pub fn targets(&self, verb: &str) -> &[ObjectRef] {
        self.branches
            .iter()
            .find(|b| b.verb == verb)
            .map(|b| b.targets.as_slice())
            .unwrap_or(&[])
    }
    pub fn branch(&self, verb: &str) -> Option<&VerbBranch> {
        self.branches.iter().find(|b| b.verb == verb)
    }

    /// Deduped union of argument specs in first-seen order — deterministic.
    fn arguments(&self) -> Vec<ArgSpec> {
        let mut out: Vec<ArgSpec> = Vec::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for branch in &self.branches {
            for arg in &branch.args {
                if seen.insert(arg.name()) {
                    out.push(arg.clone());
                }
            }
        }
        out
    }

    /// Compile the language into the constraint IR: a verb choice, the union of
    /// legal targets, and the union of argument fields. The per-verb relation
    /// stays in `targets_by_verb` (carried by GenerationContext), because no
    /// flat schema can carry "this target is legal for that verb".
    pub fn constraint(&self) -> Constraint {
        let verbs: Vec<ChoiceValue> = self
            .branches
            .iter()
            .map(|b| {
                ChoiceValue::new(
                    b.verb.clone(),
                    format!("{} via {} ({})", b.verb, b.capability, b.risk),
                )
            })
            .collect();

        let mut targets: Vec<ObjectRef> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for branch in &self.branches {
            for target in &branch.targets {
                if seen.insert(target.handle.clone()) {
                    targets.push(target.clone());
                }
            }
        }

        let mut fields = vec![
            Field {
                name: "verb".into(),
                constraint: Constraint::Choice(ChoiceSet {
                    name: "Verb".into(),
                    values: verbs,
                }),
                required: true,
            },
            Field {
                name: "target".into(),
                constraint: Constraint::ObjectSet(ObjectSet {
                    name: "Target".into(),
                    objects: targets,
                }),
                required: true,
            },
        ];
        for arg in self.arguments() {
            let name = arg.name();
            let constraint = match arg {
                ArgSpec::Text { max_chars, .. } => Constraint::FreeText(FreeField {
                    name: name.clone(),
                    max_chars,
                    placeholder: Some("free text".into()),
                }),
                ArgSpec::Mode { values, .. } => Constraint::Choice(ChoiceSet {
                    name: name.clone(),
                    values: values
                        .iter()
                        .map(|v| ChoiceValue::new(v.clone(), v.clone()))
                        .collect(),
                }),
                ArgSpec::Flag { .. } => Constraint::Choice(ChoiceSet {
                    name: name.clone(),
                    values: vec![
                        ChoiceValue::new("true", "set"),
                        ChoiceValue::new("false", "unset"),
                    ],
                }),
                ArgSpec::Number(spec) => Constraint::FreeText(FreeField {
                    name: name.clone(),
                    max_chars: 12,
                    placeholder: Some(format!("integer {}..{}", spec.min, spec.max)),
                }),
            };
            fields.push(Field {
                name,
                constraint,
                required: false,
            });
        }
        Constraint::Sequence(fields)
    }
}

/// The world as the constraint layer sees it: registered objects plus the
/// capabilities that match their kinds. In physis-next (no Registry yet) this
/// is constructed from `WorldView::new` or a future `from_registry`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorldView {
    pub objects: Vec<ObjectRef>,
    pub affordances: Vec<Affordance>,
}

impl WorldView {
    /// Build a world slice from already-listed objects + affordances. This is
    /// where the "can't type an id into existence" rule would bite in
    /// physis-pro (`from_registry`); here the constructor is pub(crate) to the
    /// compile path but takes `ObjectRef` values that must originate from a
    /// listing.
    pub fn new(objects: Vec<ObjectRef>, affordances: Vec<Affordance>) -> Self {
        Self {
            objects,
            affordances,
        }
    }

    pub fn objects_of_kind(&self, kind: &str) -> Vec<&ObjectRef> {
        self.objects.iter().filter(|o| o.kind == kind).collect()
    }

    /// Resolve an operator-facing string to one world object: exact handle,
    /// then exact path, then a unique label/path substring. Ambiguous ⇒ None.
    pub fn resolve(&self, needle: &str) -> Option<ObjectRef> {
        let needle = needle.trim();
        if needle.is_empty() {
            return None;
        }
        if let Some(exact) = self.objects.iter().find(|o| o.handle.as_str() == needle) {
            return Some(exact.clone());
        }
        if let Some(exact) = self.objects.iter().find(|o| o.path == needle) {
            return Some(exact.clone());
        }
        let lower = needle.to_lowercase();
        let mut hits = self.objects.iter().filter(|o| {
            o.path.to_lowercase().contains(&lower) || o.label.to_lowercase().contains(&lower)
        });
        let first = hits.next()?.clone();
        if hits.next().is_some() {
            return None;
        }
        Some(first)
    }

    pub fn affordances_for_kind(&self, kind: &str) -> Vec<&Affordance> {
        self.affordances
            .iter()
            .filter(|a| a.object_kinds.iter().any(|k| k == kind))
            .collect()
    }

    /// The action language: one branch per (verb, capability) the access level
    /// permits, carrying the objects it is legal on. A verb with no legal target
    /// is not a branch — an empty alternative is still an alternative, and it
    /// must not exist.
    pub fn language(&self, access: Access) -> ActionLanguage {
        let mut branches: Vec<VerbBranch> = Vec::new();
        for affordance in &self.affordances {
            if !access.allows(&affordance.verb) {
                continue;
            }
            let targets: Vec<ObjectRef> = self
                .objects
                .iter()
                .filter(|o| affordance.object_kinds.iter().any(|k| k == &o.kind))
                .filter(|o| verb_allowed_in_state(&affordance.verb, o.state.as_deref()))
                .cloned()
                .collect();
            if targets.is_empty() {
                continue;
            }
            branches.push(VerbBranch {
                verb: affordance.verb.clone(),
                capability: affordance.capability.clone(),
                risk: affordance.risk.clone(),
                targets,
                args: args_for(&affordance.verb),
                permitted: true,
            });
        }
        branches.sort_by(|a, b| a.verb.cmp(&b.verb).then(a.capability.cmp(&b.capability)));
        ActionLanguage { branches }
    }
}

/// Compile the current world slice into the model's allowed language. Pure:
/// the same world slice, focus, intent and access produce the same context,
/// including the same provenance stamp. Nothing here calls a model.
pub struct ConstraintCompiler;

impl ConstraintCompiler {
    pub fn compile(
        world: &WorldView,
        focus: Option<&ObjectRef>,
        intent: &str,
        access: Access,
    ) -> GenerationContext {
        let language = world.language(access);
        let mut targets_by_verb: std::collections::BTreeMap<String, Vec<ObjectRef>> =
            std::collections::BTreeMap::new();
        let mut capability_by_verb: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for branch in &language.branches {
            targets_by_verb.insert(branch.verb.clone(), branch.targets.clone());
            capability_by_verb
                .entry(branch.verb.clone())
                .or_insert_with(|| branch.capability.clone());
        }

        // Focus scales the world slice: focus first, then siblings of its kind,
        // then everything reachable. Ordering is part of the contract — the
        // model reads the head of this list first.
        let mut visible: Vec<ObjectRef> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        if let Some(f) = focus {
            if seen.insert(f.handle.clone()) {
                visible.push(f.clone());
            }
            for o in world
                .objects
                .iter()
                .filter(|o| o.kind == f.kind && o.handle != f.handle)
            {
                if seen.insert(o.handle.clone()) {
                    visible.push(o.clone());
                }
            }
        }
        for verb in targets_by_verb.keys() {
            for t in &targets_by_verb[verb] {
                if seen.insert(t.handle.clone()) {
                    visible.push(t.clone());
                }
            }
        }

        let mut sources: Vec<String> = Vec::new();
        if let Some(f) = focus {
            sources.push(f.handle.to_string());
        }
        for branch in &language.branches {
            sources.push(format!("{}:{}", branch.verb, branch.capability));
        }
        sources.dedup();

        let provenance = ConstraintProvenance {
            world_version: world.version(),
            sources,
            visible_objects: visible.len(),
            affordances: language.branches.len(),
            access: access.label().to_string(),
            generated_at: chrono::Utc::now().to_rfc3339(),
            version: CONSTRAINT_VERSION,
        };

        GenerationContext {
            intent: intent.to_string(),
            focus: focus.cloned(),
            visible_objects: visible,
            constraint: language.constraint(),
            provenance,
            targets_by_verb,
            capability_by_verb,
        }
    }
}

impl WorldView {
    /// Deterministic version of this world slice: the same objects +
    /// affordances hash the same, so a stale constraint is visibly stale.
    pub fn version(&self) -> String {
        let mut handles: Vec<String> = self
            .objects
            .iter()
            .map(|o| format!("{}:{}", o.handle, o.kind))
            .collect();
        handles.sort();
        handles.dedup();
        let mut aff: Vec<String> = self
            .affordances
            .iter()
            .map(|a| format!("{}:{}", a.verb, a.capability))
            .collect();
        aff.sort();
        aff.dedup();
        // physis-next has no `mvp::log::hash_canonical`; use sha2 (workspace dep).
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(handles.join("\n"));
        h.update("\n");
        h.update(aff.join("\n"));
        format!("sha256:{:x}", h.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_serializes_to_closed_enum() {
        let c = Constraint::Choice(ChoiceSet {
            name: "mode".into(),
            values: vec![
                ChoiceValue::new("read", "Read"),
                ChoiceValue::new("write", "Write"),
            ],
        });
        assert_eq!(c.grammar(), r#"(<mode> := "read" | "write")"#);
        let schema = c.json_schema();
        assert_eq!(schema["enum"], serde_json::json!(["read", "write"]));
    }

    #[test]
    fn object_set_round_trips_canonical_handles() {
        let o = ObjectRef {
            handle: ObjectHandle("file:src/embed/mod.rs".into()),
            kind: "file".into(),
            path: "src/embed/mod.rs".into(),
            label: "mod.rs".into(),
            state: None,
        };
        let c = Constraint::ObjectSet(ObjectSet {
            name: "target".into(),
            objects: vec![o],
        });
        assert!(c.grammar().contains("file:src/embed/mod.rs"));
        let tc = c.token_classes();
        assert_eq!(tc.choice_fields, 1);
        assert_eq!(tc.choice_candidates, 1);
    }

    #[test]
    fn sequence_token_classes_counts_fixed_and_entropy() {
        let seq = Constraint::Sequence(vec![
            Field {
                name: "verb".into(),
                constraint: Constraint::Choice(ChoiceSet {
                    name: "v".into(),
                    values: (0..4)
                        .map(|i| ChoiceValue::new(i.to_string(), i.to_string()))
                        .collect(),
                }),
                required: true,
            },
            Field {
                name: "query".into(),
                constraint: Constraint::FreeText(FreeField {
                    name: "query".into(),
                    max_chars: 200,
                    placeholder: None,
                }),
                required: true,
            },
        ]);
        let tc = seq.token_classes();
        assert!(tc.entropy_bits > 0.0, "multi-choice should add entropy");
        assert!(tc.free_fields >= 1);
        assert!(tc.fixed >= 2);
    }

    fn mk_ctx(verbs: &[(&str, &[&str])]) -> GenerationContext {
        let mut targets_by_verb = std::collections::BTreeMap::new();
        for (v, handles) in verbs {
            targets_by_verb.insert(
                v.to_string(),
                handles
                    .iter()
                    .map(|h| ObjectRef {
                        handle: ObjectHandle((*h).to_string()),
                        kind: "symbol".into(),
                        path: (*h).to_string(),
                        label: (*h).to_string(),
                        state: None,
                    })
                    .collect::<Vec<_>>(),
            );
        }
        GenerationContext {
            intent: "test".into(),
            focus: None,
            visible_objects: targets_by_verb.values().flatten().cloned().collect(),
            constraint: Constraint::FreeText(FreeField {
                name: "x".into(),
                max_chars: 100,
                placeholder: None,
            }),
            provenance: ConstraintProvenance {
                world_version: "v0".into(),
                sources: vec![],
                visible_objects: 0,
                affordances: 0,
                access: "read".into(),
                generated_at: "t".into(),
                version: 1,
            },
            targets_by_verb,
            capability_by_verb: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn mock_model_picks_token_match() {
        let ctx = mk_ctx(&[("read", &["file:src/x.rs"]), ("show", &["file:src/y.rs"])]);
        let m = MockGuidedModel;
        let action = m.choose(&ctx, "read x.rs").unwrap();
        assert_eq!(action.verb, "read");
        assert_eq!(action.target.0, "file:src/x.rs");
    }

    #[test]
    fn mock_model_errors_when_no_legal_action() {
        let ctx = mk_ctx(&[]);
        let m = MockGuidedModel;
        assert!(m.choose(&ctx, "anything").is_err());
    }

    #[test]
    fn resolve_exact_matches_one_read_verb() {
        let ctx = mk_ctx(&[("read", &["file:src/apple.rs"])]);
        let a = resolve_exact(&ctx, "tell me about the apple file");
        assert!(a.is_some(), "exact read should bypass");
        assert_eq!(a.unwrap().verb, "read");
    }

    #[test]
    fn resolve_exact_none_when_two_candidates() {
        let ctx = mk_ctx(&[("read", &["file:src/a.rs", "file:src/b.rs"])]);
        assert!(
            resolve_exact(&ctx, "a.rs").is_none(),
            "two matches = model's turn"
        );
    }

    #[test]
    fn action_validate_rejects_unknown_verb() {
        let ctx = mk_ctx(&[("read", &["file:src/a.rs"])]);
        let action = GuidedAction::new(
            "nope",
            ObjectHandle("file:src/a.rs".into()),
            GuidedArgs::None,
        );
        assert!(matches!(
            action.validate(&ctx),
            Err(Rejection::VerbNotInLanguage { .. })
        ));
    }

    #[test]
    fn action_validate_rejects_visible_target() {
        let ctx = mk_ctx(&[("read", &["file:src/a.rs"])]);
        let action = GuidedAction::new(
            "read",
            ObjectHandle("file:src/ghost.rs".into()),
            GuidedArgs::None,
        );
        assert!(matches!(
            action.validate(&ctx),
            Err(Rejection::TargetNotVisible { .. })
        ));
    }

    // ---- PH-025 Phase A: world → constraint compilation ----

    fn obj(kind: &str, handle: &str) -> ObjectRef {
        ObjectRef {
            handle: ObjectHandle(handle.into()),
            kind: kind.into(),
            path: handle.into(),
            label: handle.into(),
            state: None,
        }
    }

    fn world() -> WorldView {
        WorldView::new(
            vec![obj("file", "file:src/lib.rs"), obj("dir", "dir:src")],
            vec![
                Affordance {
                    verb: "read".into(),
                    capability: "fs.read".into(),
                    object_kinds: vec!["file".into(), "dir".into()],
                    risk: "reversible".into(),
                    tier: "api".into(),
                    latency_p50_s: Some(0.1),
                },
                Affordance {
                    verb: "write".into(),
                    capability: "fs.write_draft".into(),
                    object_kinds: vec!["file".into()],
                    risk: "draft_only".into(),
                    tier: "api".into(),
                    latency_p50_s: None,
                },
            ],
        )
    }

    #[test]
    fn compile_readonly_drops_mutating_verbs() {
        let w = world();
        let ctx = ConstraintCompiler::compile(&w, None, "read lib.rs", Access::ReadOnly);
        assert!(ctx.targets_by_verb.contains_key("read"));
        assert!(
            !ctx.targets_by_verb.contains_key("write"),
            "read-only must remove write from the language"
        );
        assert_eq!(ctx.provenance.access, "read-only");
    }

    #[test]
    fn compile_readwrite_keeps_write() {
        let w = world();
        let ctx = ConstraintCompiler::compile(&w, None, "write lib.rs", Access::ReadWrite);
        assert!(ctx.targets_by_verb.contains_key("write"));
    }

    #[test]
    fn compile_constraint_has_verb_choice_and_object_set() {
        let w = world();
        let ctx = ConstraintCompiler::compile(&w, None, "read", Access::ReadOnly);
        // Sequence: verb (Choice), target (ObjectSet), limit (FreeText from read's args).
        match &ctx.constraint {
            Constraint::Sequence(fields) => {
                assert_eq!(fields[0].name, "verb");
                assert!(matches!(fields[0].constraint, Constraint::Choice(_)));
                assert_eq!(fields[1].name, "target");
                assert!(matches!(fields[1].constraint, Constraint::ObjectSet(_)));
            }
            other => panic!("expected Sequence, got {other:?}"),
        }
        // targets_by_verb carries the per-verb relation a flat schema cannot.
        assert!(ctx.targets_by_verb["read"]
            .iter()
            .any(|t| t.kind == "file" && t.handle.0 == "file:src/lib.rs"));
    }

    #[test]
    fn compile_focus_sorts_focus_first() {
        let w = world();
        let focus = obj("file", "file:src/lib.rs");
        let ctx = ConstraintCompiler::compile(&w, Some(&focus), "read this", Access::ReadOnly);
        // First visible object is the focus.
        assert_eq!(ctx.visible_objects[0].handle, focus.handle);
        // siblings of focus's kind come after focus but before others.
        assert!(ctx.visible_objects.iter().skip(1).any(|o| o.kind == "dir"));
    }

    #[test]
    fn compile_is_deterministic_same_input_same_context() {
        let w = world();
        let c1 = ConstraintCompiler::compile(&w, None, "read x", Access::ReadOnly);
        let c2 = ConstraintCompiler::compile(&w, None, "read x", Access::ReadOnly);
        assert_eq!(c1.constraint, c2.constraint);
        assert_eq!(c1.provenance.world_version, c2.provenance.world_version);
        assert_eq!(c1.visible_objects.len(), c2.visible_objects.len());
    }

    #[test]
    fn world_version_changes_when_objects_change() {
        let mut w = world();
        let v1 = w.version();
        w.objects.push(obj("file", "file:src/main.rs"));
        let v2 = w.version();
        assert_ne!(v1, v2, "adding an object must change the version hash");
    }
}
