//! The dispatch frame: one JSON request in, one JSON answer out.
//!
//! The reducers in this crate take typed input and return typed output. A
//! surface — HTTP, CLI, MCP — takes *untyped* input and has to say something
//! useful when it is wrong. This module is that seam, and it is deliberately the
//! only place that knows wire shapes: the domain modules stay free of serde
//! naming decisions, and a renamed field cannot quietly change what a client
//! parses without a test here failing.
//!
//! Two rules that come from the captured pro surface (see
//! `apps/physis-service/tests/fixtures/captured/`):
//!
//! - **Unknown machine is an error that names the roster.** A caller who asked
//!   for a machine and got `{}` back has no way to tell "nothing perceived" from
//!   "no such machine".
//! - **A machine with an engine-side reduce is refused here, by name.** `chronos`,
//!   `euclid` and `empedocles` have a second half in the retired engine that
//!   registers what they perceive into the coherence graph. This crate has no
//!   graph, so pretending the pure half is the whole answer would lose a write
//!   the caller asked for.
//!
//! Every answer is built with `json!` rather than a derive, because the field
//! names here are a *compatibility contract*, not a description of the types.

use serde::Deserialize;
use serde_json::{json, Value};

/// What a caller sees when it asked a machine for its graph half. One line, no
/// source indentation: this string reaches a rendered page, not a log.
pub const GRAPH_HALF_NOTE: &str = "not_written: this machine also registers its primitives into the coherence graph (docs/plans/2026-11-10-praxis-engine-b-concepts-first.md#b2); this surface ran the pure half only";

/// Machines whose retired implementation had a second, graph-writing half.
/// Naming them is the honest alternative to silently doing half the work.
pub const REDUCERS: &[&str] = &["chronos", "euclid", "empedocles"];

#[derive(Deserialize)]
struct ChronosIn {
    events: Vec<ChronosEvent>,
    #[serde(default)]
    tolerance: Option<f64>,
}
#[derive(Deserialize)]
struct ChronosEvent {
    label: String,
    at: chrono::DateTime<chrono::Utc>,
}

#[derive(Deserialize)]
struct ToposIn {
    waypoints: Vec<ToposWaypoint>,
    #[serde(default = "half_km")]
    radius_km: f64,
    #[serde(default = "two")]
    min_visits: usize,
    #[serde(default = "thirty")]
    stale_days: i64,
}
#[derive(Deserialize)]
struct ToposWaypoint {
    lat: f64,
    lng: f64,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Deserialize)]
struct HarmonyIn {
    notes: Vec<i32>,
    #[serde(default = "four")]
    motif_len: usize,
}

#[derive(Deserialize)]
struct PolisIn {
    interactions: Vec<PolisInteraction>,
    #[serde(default)]
    min_strength: f32,
    #[serde(default = "one")]
    min_reciprocity: f32,
    #[serde(default = "third")]
    max_reciprocity: f32,
}
#[derive(Deserialize)]
struct PolisInteraction {
    from: String,
    to: String,
    weight: f32,
}

#[derive(Deserialize)]
struct SomaIn {
    sessions: Vec<SomaSession>,
    #[serde(default = "seven")]
    window: usize,
}
#[derive(Deserialize)]
struct SomaSession {
    day: u32,
    activity: String,
    load: f32,
    recovery: f32,
}

#[derive(Deserialize)]
struct ElenchusIn {
    statements: Vec<ElenchusStatement>,
}
#[derive(Deserialize)]
struct ElenchusStatement {
    id: String,
    kind: String,
    text: String,
    #[serde(default)]
    target: Option<String>,
}

#[derive(Deserialize)]
struct LexIn {
    clauses: Vec<LexClause>,
    #[serde(default)]
    failed: Vec<String>,
}
#[derive(Deserialize)]
struct LexClause {
    id: String,
    kind: String,
    text: String,
    #[serde(default)]
    requires: Vec<String>,
}

#[derive(Deserialize)]
struct EmpedoclesIn {
    readings: Vec<EmpedoclesReading>,
    #[serde(default = "five")]
    threshold: f32,
    #[serde(default)]
    series: Vec<f32>,
}
#[derive(Deserialize)]
struct EmpedoclesReading {
    metric: String,
    value: f32,
    baseline: f32,
}

#[derive(Deserialize)]
struct EuclidIn {
    primitives: Vec<EuclidPrimitive>,
    #[serde(default = "ninetysix")]
    circularity_limit: f32,
    #[serde(default)]
    near: f32,
}
#[derive(Deserialize)]
struct EuclidPrimitive {
    vertices: u32,
    #[serde(default)]
    circularity: f32,
    #[serde(default = "one_f32")]
    aspect_ratio: f32,
    #[serde(default)]
    color: (u8, u8, u8),
    #[serde(default)]
    texture: f32,
    #[serde(default = "zero_bbox")]
    bbox: (f64, f64, f64, f64),
}

#[derive(Deserialize)]
struct TechneIn {
    files: Vec<TechneFile>,
    #[serde(default)]
    impact_target: Option<String>,
}
#[derive(Deserialize)]
struct TechneFile {
    path: String,
    #[serde(default)]
    lines: Vec<String>,
}

#[derive(Deserialize)]
struct ReachIn {
    reaches: Vec<Reach>,
    #[serde(default)]
    min_intensity: f32,
    #[serde(default)]
    min_ascent: f32,
    #[serde(default)]
    max_ascent: f32,
    #[serde(default)]
    min_balance: f32,
}
#[derive(Deserialize)]
struct Reach {
    subject: String,
    object: String,
    weight: f32,
}

#[derive(Deserialize)]
struct PlutosIn {
    transactions: Vec<PlutosTransaction>,
    #[serde(default = "two")]
    min_count: usize,
    #[serde(default)]
    min_total: f32,
}
#[derive(Deserialize)]
struct PlutosTransaction {
    from: String,
    to: String,
    amount: f32,
}

#[derive(Deserialize)]
struct KrisisIn {
    choices: Vec<KrisisChoice>,
}
#[derive(Deserialize)]
struct KrisisChoice {
    over: String,
    under: String,
}

#[derive(Deserialize)]
struct PathosIn {
    episodes: Vec<PathosEpisode>,
    #[serde(default = "two")]
    min_count: usize,
    #[serde(default = "tenth")]
    flat: f32,
}
#[derive(Deserialize)]
struct PathosEpisode {
    trigger: String,
    valence: f32,
    arousal: f32,
}

#[derive(Deserialize)]
struct ChromaIn {
    colors: Vec<ChromaColor>,
    #[serde(default = "tenth")]
    min_chroma: f32,
    #[serde(default = "twenty")]
    tol: f32,
}
#[derive(Deserialize)]
struct ChromaColor {
    r: u8,
    g: u8,
    b: u8,
}

#[derive(Deserialize)]
struct KinesisIn {
    gestures: Vec<KinesisGesture>,
    #[serde(default = "one_f32")]
    min_move: f32,
    #[serde(default)]
    min_net: f32,
    #[serde(default = "half")]
    drop: f32,
}
#[derive(Deserialize)]
struct KinesisGesture {
    label: String,
    points: Vec<KinesisPoint>,
}
#[derive(Deserialize)]
struct KinesisPoint {
    x: f32,
    y: f32,
}

#[derive(Deserialize)]
struct OeeIn {
    machine_id: String,
    shift_length_secs: f32,
    ideal_cycle_time_secs: f32,
    #[serde(default)]
    stops: Vec<OeeStop>,
    #[serde(default)]
    good: u64,
    #[serde(default)]
    scrap: u64,
}
#[derive(Deserialize)]
struct OeeStop {
    reason: String,
    duration_secs: f32,
}

fn half_km() -> f64 {
    0.5
}
fn half() -> f32 {
    0.5
}
fn two() -> usize {
    2
}
fn four() -> usize {
    4
}
fn seven() -> usize {
    7
}
fn twenty() -> f32 {
    20.0
}
fn thirty() -> i64 {
    30
}
fn third() -> f32 {
    0.34
}
fn tenth() -> f32 {
    0.1
}
fn five() -> f32 {
    5.0
}
fn one() -> f32 {
    1.0
}
fn one_f32() -> f32 {
    1.0
}
fn ninetysix() -> f32 {
    0.95
}
fn zero_bbox() -> (f64, f64, f64, f64) {
    (0.0, 0.0, 0.0, 0.0)
}

/// Parse `input`, run machine `name`, answer with the wire shape.
///
/// `Err` is a message meant for the caller verbatim: bad input names the field,
/// unknown machines list the roster.
///
/// A machine that also has an engine-side reduce answers here with the pure
/// half **and** says so, because a caller asked for a write and is getting a
/// reading. Silence would be the one thing this surface must not do.
pub fn run(name: &str, input: &Value) -> Result<Value, String> {
    let mut out = run_pure(name, input)?;
    if REDUCERS.contains(&name) {
        if let Some(map) = out.as_object_mut() {
            map.insert("engine_side_reduce".into(), json!(GRAPH_HALF_NOTE));
        }
    }
    Ok(out)
}

fn run_pure(name: &str, input: &Value) -> Result<Value, String> {
    let parsed = |e: serde_json::Error| format!("invalid input for {name}: {e}");
    // A surface may pass an explicit `now` so a run is reproducible; absent one,
    // the wall clock is used and the answer is about today, not about "then".
    let now: chrono::DateTime<chrono::Utc> = input
        .get("now")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_else(chrono::Utc::now);

    match name {
        "chronos" => {
            let i: ChronosIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let events: Vec<super::chronos::TimedEvent> = i
                .events
                .into_iter()
                .map(|e| super::chronos::TimedEvent {
                    label: e.label,
                    at: e.at,
                })
                .collect();
            let rhythms = super::chronos::detect_rhythms(&events);
            let tolerance = i.tolerance.unwrap_or(1.0);
            Ok(json!({
                "rhythms": rhythms.iter().map(|r| json!({
                    "label": r.label,
                    "period_days": r.period_days,
                    "count": r.count,
                    "last": r.last,
                    "next_due": r.next_due,
                    "confidence": r.confidence,
                })).collect::<Vec<_>>(),
                "slipping": super::chronos::slipping(&rhythms, now, tolerance)
                    .into_iter().map(|r| r.label.clone()).collect::<Vec<_>>(),
                "upcoming": super::chronos::upcoming(&rhythms, now, 7)
                    .into_iter().map(|r| r.label.clone()).collect::<Vec<_>>(),
            }))
        }
        "topos" => {
            let i: ToposIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let waypoints: Vec<super::topos::Waypoint> = i
                .waypoints
                .into_iter()
                .map(|w| super::topos::Waypoint {
                    lat: w.lat,
                    lng: w.lng,
                    label: w.label,
                    at: w.at,
                })
                .collect();
            let places = super::topos::detect_places(&waypoints, i.radius_km, i.min_visits);
            let place_json = |p: &super::topos::Place| {
                json!({
                    "label": p.label,
                    "lat": p.lat,
                    "lng": p.lng,
                    "visits": p.visits,
                    "radius_km": p.radius_km,
                    "last": p.last,
                })
            };
            Ok(json!({
                "places": places.iter().map(place_json).collect::<Vec<_>>(),
                "fading": super::topos::fading(&places, now, i.stale_days)
                    .into_iter().map(place_json).collect::<Vec<_>>(),
            }))
        }
        "harmony" => {
            let i: HarmonyIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let intervals = super::harmony::intervals(&i.notes);
            let motifs = super::harmony::motifs(&i.notes, i.motif_len);
            Ok(json!({
                "intervals": intervals,
                "motifs": motifs.iter().map(|(run, count)| json!({
                    "run": run, "count": count,
                })).collect::<Vec<_>>(),
            }))
        }
        "polis" => {
            let i: PolisIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let interactions: Vec<super::polis::Interaction> = i
                .interactions
                .into_iter()
                .map(|x| super::polis::Interaction {
                    from: x.from,
                    to: x.to,
                    weight: x.weight,
                })
                .collect();
            let ties = super::polis::ties(&interactions);
            let tie_json = |t: &super::polis::Tie| {
                json!({
                    "a": t.a, "b": t.b,
                    "strength": t.strength, "reciprocity": t.reciprocity,
                })
            };
            Ok(json!({
                "ties": ties.iter().map(tie_json).collect::<Vec<_>>(),
                "strengthening": super::polis::strengthening(&ties, i.min_strength, i.min_reciprocity)
                    .into_iter().map(tie_json).collect::<Vec<_>>(),
                "fading": super::polis::fading(&ties, i.max_reciprocity)
                    .into_iter().map(tie_json).collect::<Vec<_>>(),
            }))
        }
        "soma" => {
            let i: SomaIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let sessions: Vec<super::soma::Session> = i
                .sessions
                .into_iter()
                .map(|s| super::soma::Session {
                    day: s.day,
                    activity: s.activity,
                    load: s.load,
                    recovery: s.recovery,
                })
                .collect();
            Ok(json!({
                "drift": super::soma::drift(&sessions, i.window),
                "sessions": sessions.iter().map(|s| json!({
                    "day": s.day,
                    "activity": s.activity,
                    "status": soma_status(super::soma::classify(s)),
                })).collect::<Vec<_>>(),
            }))
        }
        "elenchus" => {
            let i: ElenchusIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let mut statements = Vec::new();
            for s in i.statements {
                let kind = match s.kind.to_lowercase().as_str() {
                    "claim" => super::elenchus::Kind::Claim,
                    "warrant" => super::elenchus::Kind::Warrant,
                    "rebuttal" => super::elenchus::Kind::Rebuttal,
                    other => {
                        return Err(format!(
                            "unknown statement kind '{other}': claim, warrant or rebuttal"
                        ))
                    }
                };
                statements.push(super::elenchus::Statement {
                    id: s.id,
                    kind,
                    text: s.text,
                    target: s.target,
                });
            }
            let standings = super::elenchus::evaluate(&statements);
            Ok(json!({
                "standings": standings.iter().map(|(claim, standing)| json!({
                    "claim": claim,
                    "standing": standing_label(*standing),
                })).collect::<Vec<_>>(),
                "unsupported": super::elenchus::unsupported_claims(&statements),
                "contested": super::elenchus::contested_claims(&statements),
            }))
        }
        "lex" => {
            let i: LexIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let mut clauses = Vec::new();
            for c in i.clauses {
                let kind = match c.kind.to_lowercase().as_str() {
                    "obligation" => super::lex::Kind::Obligation,
                    "right" => super::lex::Kind::Right,
                    "condition" => super::lex::Kind::Condition,
                    other => {
                        return Err(format!(
                            "unknown clause kind '{other}': obligation, right or condition"
                        ))
                    }
                };
                clauses.push(super::lex::Clause {
                    id: c.id,
                    kind,
                    text: c.text,
                    requires: c.requires,
                });
            }
            Ok(json!({
                "unconditional_obligations": super::lex::unconditional_obligations(&clauses),
                "breach_paths": super::lex::breach_paths(&clauses, &i.failed),
                "dangling_conditions": super::lex::dangling_conditions(&clauses),
            }))
        }
        "empedocles" => {
            let i: EmpedoclesIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let readings: Vec<super::empedocles::Reading> = i
                .readings
                .into_iter()
                .map(|r| super::empedocles::Reading {
                    metric: r.metric,
                    value: r.value,
                    baseline: r.baseline,
                })
                .collect();
            Ok(json!({
                "readings": readings.iter().map(|r| json!({
                    "metric": r.metric,
                    "element": element_label(r.element()),
                    "deviation": super::empedocles::Reading::deviation(r),
                    "status": if matches!(super::empedocles::classify(r, i.threshold), super::empedocles::Status::Anomaly) { "anomaly" } else { "stable" },
                })).collect::<Vec<_>>(),
                "trend": super::empedocles::trend(&i.series),
            }))
        }
        "euclid" => {
            let i: EuclidIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let primitives: Vec<super::euclid::Primitive> = i
                .primitives
                .into_iter()
                .map(|p| super::euclid::Primitive {
                    vertices: p.vertices,
                    circularity: p.circularity,
                    aspect_ratio: p.aspect_ratio,
                    color: p.color,
                    texture: p.texture,
                    bbox: (
                        p.bbox.0 as f32,
                        p.bbox.1 as f32,
                        p.bbox.2 as f32,
                        p.bbox.3 as f32,
                    ),
                })
                .collect();
            Ok(json!({
                "primitives": primitives.iter().map(|p| json!({
                    "shape": super::euclid::classify_by_vertices(p.vertices),
                    "hash": super::euclid::compute_hash(p),
                    "coherence": super::euclid::classify(p, i.circularity_limit).coherence(),
                    "status": if matches!(super::euclid::classify(p, i.circularity_limit), super::euclid::Status::Noise) { "noise" } else { "form" },
                })).collect::<Vec<_>>(),
                "relations": super::euclid::compositions(&primitives, i.circularity_limit, i.near)
                    .iter()
                    .map(|(a, b, rel)| json!({ "a": a, "b": b, "kind": euclid_relation(*rel) }))
                    .collect::<Vec<_>>(),
            }))
        }
        "techne" => {
            let i: TechneIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let files: Vec<super::techne::SourceFile> = i
                .files
                .into_iter()
                .map(|f| super::techne::SourceFile {
                    path: f.path,
                    lines: f.lines,
                })
                .collect();
            let edges = super::techne::dependency_edges(&files);
            let impact = i
                .impact_target
                .as_deref()
                .map(|t| super::techne::impact_of(&edges, t))
                .unwrap_or_default();
            Ok(json!({
                "capabilities": super::techne::classify_capabilities(&files).iter().map(|c| json!({
                    "name": c.name, "files": c.files,
                })).collect::<Vec<_>>(),
                "dependencies": edges.iter().map(|(a, b)| json!({
                    "from": a, "to": b,
                })).collect::<Vec<_>>(),
                "impact": impact,
            }))
        }
        "erosp" => {
            let i: ReachIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let reaches: Vec<super::erosp::Reach> = i
                .reaches
                .iter()
                .map(|r| super::erosp::Reach {
                    subject: r.subject.clone(),
                    object: r.object.clone(),
                    weight: r.weight,
                })
                .collect();
            let longings = super::erosp::detect_longings(&reaches);
            let longing_json = |l: &super::erosp::Longing| {
                json!({
                    "subject": l.subject, "object": l.object,
                    "penia": l.penia, "poros": l.poros,
                    "intensity": l.intensity, "ascent": l.ascent,
                })
            };
            Ok(json!({
                "longings": longings.iter().map(longing_json).collect::<Vec<_>>(),
                "ascending": super::erosp::ascending(&longings, i.min_intensity, i.min_ascent)
                    .into_iter().map(longing_json).collect::<Vec<_>>(),
                "hopeless": super::erosp::hopeless(&longings, i.max_ascent)
                    .into_iter().map(longing_json).collect::<Vec<_>>(),
            }))
        }
        "erosa" => {
            let i: ReachIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let reaches: Vec<super::erosp::Reach> = i
                .reaches
                .iter()
                .map(|r| super::erosp::Reach {
                    subject: r.subject.clone(),
                    object: r.object.clone(),
                    weight: r.weight,
                })
                .collect();
            let conquests = super::erosa::detect_conquests(&reaches);
            let conquest_json = |c: &super::erosa::Conquest| {
                json!({
                    "subject": c.subject, "object": c.object,
                    "aphrodite": c.aphrodite, "ares": c.ares,
                    "rivals": c.rivals, "balance": c.balance,
                })
            };
            Ok(json!({
                "conquests": conquests.iter().map(conquest_json).collect::<Vec<_>>(),
                "passionate": super::erosa::passionate(&conquests, i.min_balance)
                    .into_iter().map(conquest_json).collect::<Vec<_>>(),
                "jealous": super::erosa::jealous(&conquests)
                    .into_iter().map(conquest_json).collect::<Vec<_>>(),
            }))
        }
        "plutos" => {
            let i: PlutosIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let txns: Vec<super::plutos::Transaction> = i
                .transactions
                .into_iter()
                .map(|t| super::plutos::Transaction {
                    from: t.from,
                    to: t.to,
                    amount: t.amount,
                })
                .collect();
            let flows = super::plutos::detect_flows(&txns, i.min_count);
            let balances = super::plutos::balances(&flows);
            Ok(json!({
                "flows": flows.iter().map(|f| json!({
                    "from": f.from, "to": f.to,
                    "total": f.total, "count": f.count, "mean": f.mean,
                })).collect::<Vec<_>>(),
                "drains": super::plutos::drains(&flows, i.min_total).into_iter().map(|f| json!({
                    "from": f.from, "to": f.to, "total": f.total,
                })).collect::<Vec<_>>(),
                "balances": balances.iter().map(|b| json!({
                    "party": b.party, "inflow": b.inflow,
                    "outflow": b.outflow, "net": b.net,
                })).collect::<Vec<_>>(),
                "breaches": super::plutos::breaches(&balances).into_iter().map(|b| json!({
                    "party": b.party, "net": b.net,
                })).collect::<Vec<_>>(),
            }))
        }
        "krisis" => {
            let i: KrisisIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let choices: Vec<super::krisis::Choice> = i
                .choices
                .into_iter()
                .map(|c| super::krisis::Choice {
                    over: c.over,
                    under: c.under,
                })
                .collect();
            let prefs = super::krisis::detect_preferences(&choices);
            Ok(json!({
                "preferences": prefs.iter().map(|p| json!({
                    "over": p.over, "under": p.under, "margin": p.margin,
                })).collect::<Vec<_>>(),
                "ranking": super::krisis::ranking(&prefs).iter().map(|r| json!({
                    "option": r.option, "score": r.score,
                })).collect::<Vec<_>>(),
                "cycles": super::krisis::cycles(&prefs),
            }))
        }
        "pathos" => {
            let i: PathosIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let episodes: Vec<super::pathos::Episode> = i
                .episodes
                .into_iter()
                .map(|e| super::pathos::Episode {
                    trigger: e.trigger,
                    valence: e.valence,
                    arousal: e.arousal,
                })
                .collect();
            let affects = super::pathos::detect_affects(&episodes, i.min_count, i.flat);
            let affect_json = |a: &super::pathos::Affect| {
                json!({
                    "trigger": a.trigger, "valence": a.valence,
                    "arousal": a.arousal, "count": a.count,
                })
            };
            Ok(json!({
                "affects": affects.iter().map(affect_json).collect::<Vec<_>>(),
                "amplifiers": super::pathos::amplifiers(&affects, 0.6).into_iter().map(affect_json).collect::<Vec<_>>(),
                "soothers": super::pathos::soothers(&affects, 0.4).into_iter().map(affect_json).collect::<Vec<_>>(),
            }))
        }
        "chroma" => {
            let i: ChromaIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let colors: Vec<super::chroma::Color> = i
                .colors
                .into_iter()
                .map(|c| super::chroma::Color {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                })
                .collect();
            let relations = super::chroma::detect_relations(&colors, i.min_chroma, i.tol);
            let rel_json =
                |r: &super::chroma::Relation| json!({ "a": r.a, "b": r.b, "kind": r.kind.label() });
            Ok(json!({
                "relations": relations.iter().map(rel_json).collect::<Vec<_>>(),
                "harmonies": super::chroma::harmonies(&relations).iter().map(|r| rel_json(r)).collect::<Vec<_>>(),
                "clashes": super::chroma::clashes(&relations).iter().map(|r| rel_json(r)).collect::<Vec<_>>(),
            }))
        }
        "kinesis" => {
            let i: KinesisIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let gestures: Vec<super::kinesis::Gesture> = i
                .gestures
                .into_iter()
                .map(|g| super::kinesis::Gesture {
                    label: g.label,
                    points: g
                        .points
                        .into_iter()
                        .map(|p| super::kinesis::Point { x: p.x, y: p.y })
                        .collect(),
                })
                .collect();
            let motions = super::kinesis::detect_motions(&gestures, i.min_move);
            let motion_json = |m: &super::kinesis::Motion| {
                json!({
                    "label": m.label, "path": m.path, "net": m.net,
                    "straightness": m.straightness, "moves": m.moves,
                })
            };
            Ok(json!({
                "motions": motions.iter().map(motion_json).collect::<Vec<_>>(),
                "reaches": super::kinesis::reaches(&motions, i.min_net)
                    .into_iter().map(motion_json).collect::<Vec<_>>(),
                "degrading": super::kinesis::degrading(&motions, i.drop),
            }))
        }
        "oee" => {
            let i: OeeIn = serde_json::from_value(input.clone()).map_err(parsed)?;
            let mut shift =
                super::oee::Shift::new(i.machine_id, i.shift_length_secs, i.ideal_cycle_time_secs);
            for s in i.stops {
                let reason = match s.reason.to_lowercase().as_str() {
                    "breakdown" => super::oee::StopReason::Breakdown,
                    "setup_adjustment" | "setup" => super::oee::StopReason::SetupAdjustment,
                    "minor_stop" | "minor" => super::oee::StopReason::MinorStop,
                    "reduced_speed" => super::oee::StopReason::ReducedSpeed,
                    "planned_stop" | "planned" => super::oee::StopReason::PlannedStop,
                    other => {
                        return Err(format!(
                            "unknown stop reason '{other}': breakdown, setup_adjustment, \
                             minor_stop, reduced_speed or planned_stop"
                        ))
                    }
                };
                shift.record_stop(reason, s.duration_secs);
            }
            shift.record_production(i.good, i.scrap);
            let r = shift.compute();
            Ok(json!({
                "machine_id": r.machine_id,
                "availability": r.availability,
                "performance": r.performance,
                "quality": r.quality,
                "oee": r.oee,
                "planned_production_time_secs": r.planned_production_time_secs,
                "run_time_secs": r.run_time_secs,
                "availability_loss_secs": r.availability_loss_secs,
                "quality_loss_parts": r.quality_loss_parts,
                "world_class": r.world_class(),
                "coherence": r.coherence(),
                "losses": r.losses.iter().map(|l| json!({
                    "reason": l.reason.label(),
                    "factor": loss_factor(l.factor),
                    "duration_secs": l.duration_secs,
                })).collect::<Vec<_>>(),
            }))
        }
        "semiotic_grid" => Err(
            "semiotic_grid is not dispatched as a machine: it is the coordinate system, \
             not a reducer. Use GET /api/v1/semiotic/grid."
                .to_string(),
        ),
        other => {
            let known: Vec<&str> = super::CATALOG
                .iter()
                .map(|m| m.name)
                .filter(|n| *n != "semiotic_grid")
                .collect();
            Err(format!(
                "unknown machine '{other}' — known: {}",
                known.join(", ")
            ))
        }
    }
}

fn loss_factor(f: super::oee::LossFactor) -> &'static str {
    match f {
        super::oee::LossFactor::Availability => "availability",
        super::oee::LossFactor::Performance => "performance",
        super::oee::LossFactor::Quality => "quality",
        super::oee::LossFactor::None => "none",
    }
}

fn euclid_relation(r: super::euclid::Relation) -> &'static str {
    match r {
        super::euclid::Relation::Contained => "contained",
        super::euclid::Relation::Near => "near",
        super::euclid::Relation::Disjoint => "disjoint",
    }
}

fn soma_status(s: super::soma::Status) -> &'static str {
    match s {
        super::soma::Status::Effort => "effort",
        super::soma::Status::Recovery => "recovery",
        super::soma::Status::Overreaching => "overreaching",
    }
}

fn standing_label(s: super::elenchus::Standing) -> &'static str {
    match s {
        super::elenchus::Standing::Supported => "supported",
        super::elenchus::Standing::Unsupported => "unsupported",
        super::elenchus::Standing::Contested => "contested",
    }
}

fn element_label(e: super::empedocles::Element) -> &'static str {
    match e {
        super::empedocles::Element::Earth => "earth",
        super::empedocles::Element::Air => "air",
        super::empedocles::Element::Fire => "fire",
        super::empedocles::Element::Water => "water",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!(
            "{}/../../apps/physis-service/tests/fixtures/captured/machine-{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).expect("captured fixture");
        serde_json::from_str(&text).expect("fixture json")
    }

    /// Every captured machine answers with the same top-level keys the retired
    /// engine did. The values are allowed to differ (they are a different
    /// implementation); the shape is the contract a client parses.
    #[test]
    fn every_captured_machine_answers_the_same_top_level_keys() {
        let names = [
            "chronos",
            "topos",
            "harmony",
            "polis",
            "soma",
            "elenchus",
            "lex",
            "empedocles",
            "euclid",
            "techne",
            "erosp",
            "erosa",
            "plutos",
            "krisis",
            "pathos",
            "chroma",
            "kinesis",
        ];
        for name in names {
            let f = fixture(name);
            let out = run(name, &f["input"]).unwrap_or_else(|e| panic!("{name}: {e}"));
            let expected: Vec<&String> = f["output"].as_object().expect("object").keys().collect();
            let got = out.as_object().expect("object");
            for key in expected {
                assert!(
                    got.contains_key(key.as_str()),
                    "{name}: missing top-level key '{key}' (got {:?})",
                    got.keys().collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn chronos_keeps_a_rhythm_and_reports_it_slipping() {
        let out = run(
            "chronos",
            &json!({"events": [
                {"label": "oil check", "at": "2026-08-01T08:00:00Z"},
                {"label": "oil check", "at": "2026-08-08T08:05:00Z"},
                {"label": "oil check", "at": "2026-08-15T07:55:00Z"}
            ], "now": "2026-08-30T00:00:00Z", "tolerance": 0.5}),
        )
        .expect("runs");
        assert_eq!(out["rhythms"][0]["label"], "oil check");
        assert_eq!(out["rhythms"][0]["count"], 3);
        assert_eq!(out["slipping"][0], "oil check");
    }

    #[test]
    fn an_unknown_machine_names_the_roster_instead_of_answering_emptily() {
        let e = run("nope", &json!({})).unwrap_err();
        assert!(e.contains("unknown machine 'nope'"), "{e}");
        assert!(e.contains("chronos"), "roster must be listed: {e}");
    }

    #[test]
    fn a_machine_with_a_graph_half_says_so_instead_of_doing_half_the_work() {
        let out = run(
            "euclid",
            &json!({"primitives": [{"vertices": 4, "circularity": 0.9,
                                    "color": [200,200,200], "bbox": [0,0,10,10]}]}),
        )
        .expect("the pure half still runs");
        let note = out["engine_side_reduce"].as_str().expect("a note");
        assert!(note.contains("coherence graph"), "{note}");
        // A machine without a graph half must not sprout the field.
        let plain = run("harmony", &json!({"notes": [60, 64]})).expect("runs");
        assert!(plain.get("engine_side_reduce").is_none());
    }

    #[test]
    fn bad_input_names_the_field_that_failed() {
        let e = run("harmony", &json!({})).unwrap_err();
        assert!(e.contains("invalid input for harmony"), "{e}");
        assert!(e.contains("notes"), "{e}");
    }

    #[test]
    fn oee_charges_each_stop_to_its_factor_and_excludes_planned_stops() {
        let out = run(
            "oee",
            &json!({
                "machine_id": "press-1",
                "shift_length_secs": 28800.0,
                "ideal_cycle_time_secs": 1.0,
                "stops": [
                    {"reason": "breakdown", "duration_secs": 1800.0},
                    {"reason": "planned_stop", "duration_secs": 3600.0}
                ],
                "good": 20000,
                "scrap": 200
            }),
        )
        .expect("runs");
        assert_eq!(out["machine_id"], "press-1");
        // Planned production time excludes the planned stop, so availability is
        // measured against the shift minus it.
        assert_eq!(out["planned_production_time_secs"], 25200.0);
        assert!(out["losses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["reason"] == "Breakdown" && l["factor"] == "availability"));
        assert!(out["quality"].as_f64().unwrap() < 1.0);
    }

    #[test]
    fn an_unknown_stop_reason_is_refused_with_the_list() {
        let e = run(
            "oee",
            &json!({"machine_id": "m", "shift_length_secs": 3600.0,
                    "ideal_cycle_time_secs": 1.0,
                    "stops": [{"reason": "nap", "duration_secs": 5.0}]}),
        )
        .unwrap_err();
        assert!(e.contains("unknown stop reason 'nap'"), "{e}");
        assert!(e.contains("breakdown"), "{e}");
    }

    #[test]
    fn the_grid_is_not_dispatchable_and_says_where_to_go() {
        let e = run("semiotic_grid", &json!({})).unwrap_err();
        assert!(e.contains("/api/v1/semiotic/grid"), "{e}");
    }

    #[test]
    fn krisis_ranks_without_forcing_a_cycle() {
        let out = run(
            "krisis",
            &json!({"choices": [
                {"over": "tea", "under": "coffee"},
                {"over": "coffee", "under": "water"},
                {"over": "water", "under": "tea"}
            ]}),
        )
        .expect("runs");
        assert_eq!(out["cycles"].as_array().map(|a| a.len()), Some(1));
        assert!(out["ranking"].as_array().is_some());
    }
}
