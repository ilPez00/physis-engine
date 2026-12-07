//! Living Paper core: raw ink, local glyph recognition, deterministic
//! arithmetic review, and persistent pages.
//!
//! This is deliberately model-free. The recognizer is a local template matcher
//! over stroke geometry; the reviewer is a small arithmetic parser. That makes
//! the slice real and offline, and it makes its limits explicit: it recognizes
//! a small glyph set, not arbitrary handwriting. The raw strokes are always the
//! authority; recognition is a separate, replaceable interpretation.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod ocr;
pub mod raster;
pub mod research;

pub use ocr::Transcription;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub points: Vec<Point>,
    #[serde(default = "default_width")]
    pub width: f32,
    #[serde(default = "default_color")]
    pub color: [u8; 4],
}

fn default_width() -> f32 {
    2.5
}
fn default_color() -> [u8; 4] {
    [230, 237, 244, 255]
}

impl Stroke {
    pub fn new(points: Vec<Point>) -> Self {
        Self {
            points,
            width: default_width(),
            color: default_color(),
        }
    }

    pub fn bbox(&self) -> Bbox {
        Bbox::of(&self.points)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bbox {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl Bbox {
    pub fn of(points: &[Point]) -> Self {
        if points.is_empty() {
            return Self {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
            };
        }
        let mut b = Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        };
        for p in points {
            b.min_x = b.min_x.min(p.x);
            b.min_y = b.min_y.min(p.y);
            b.max_x = b.max_x.max(p.x);
            b.max_y = b.max_y.max(p.y);
        }
        b
    }

    pub fn width(&self) -> f32 {
        (self.max_x - self.min_x).max(0.0001)
    }
    pub fn height(&self) -> f32 {
        (self.max_y - self.min_y).max(0.0001)
    }
    pub fn center_x(&self) -> f32 {
        (self.min_x + self.max_x) * 0.5
    }
    pub fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Glyph {
    pub label: String,
    pub bbox: Bbox,
    pub confidence: f32,
    pub stroke_ids: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Verdict {
    /// Ink exists; no expression was recognized.
    Observed,
    /// A well-formed equation was parsed and both sides agree.
    Verified { expected: f64, actual: f64 },
    /// A well-formed equation was parsed and the sides disagree.
    Contradicted { expected: f64, actual: f64 },
    /// Recognition or parsing could not justify an answer.
    Unknown { reason: String },
}

impl Verdict {
    pub fn status(&self) -> &'static str {
        match self {
            Verdict::Observed => "OBSERVED",
            Verdict::Verified { .. } => "VERIFIED",
            Verdict::Contradicted { .. } => "CONTRADICTED",
            Verdict::Unknown { .. } => "UNKNOWN",
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Verdict::Contradicted { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub bbox: Bbox,
    pub status: String,
    pub text: String,
    pub correction: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimNote {
    pub text: String,
    /// Retrieved sources, with URL, provider, timestamp and licence.
    #[serde(default)]
    pub citations: Vec<research::Source>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub title: String,
    pub strokes: Vec<Stroke>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub claims: Vec<ClaimNote>,
    /// OCR transcript: a separate layer from the raw strokes and from the
    /// template glyph labels.
    #[serde(default)]
    pub transcription: Option<Transcription>,
    /// Explicit user correction; never overwrites the machine transcription.
    #[serde(default)]
    pub reading_correction: Option<String>,
    #[serde(default)]
    pub draft_claim: Option<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            id: "page-1".into(),
            title: "Living Paper".into(),
            strokes: Vec::new(),
            annotations: Vec::new(),
            claims: Vec::new(),
            transcription: None,
            reading_correction: None,
            draft_claim: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recognition {
    pub glyphs: Vec<Glyph>,
    pub expression: String,
    pub verdict: Verdict,
    pub annotation: Option<Annotation>,
}

/// A glyph template, normalized to 0..1 in both axes.
struct Template {
    label: &'static str,
    strokes: Vec<Vec<Point>>,
}

fn p(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn poly(xs: &[(f32, f32)]) -> Vec<Point> {
    xs.iter().map(|(x, y)| p(*x, *y)).collect()
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<Point> {
    (0..24)
        .map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 24.0;
            p(cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

fn templates() -> Vec<Template> {
    vec![
        Template {
            label: "0",
            strokes: vec![ellipse(0.5, 0.5, 0.32, 0.42)],
        },
        Template {
            label: "1",
            strokes: vec![poly(&[(0.5, 0.12), (0.5, 0.9)])],
        },
        Template {
            label: "2",
            strokes: vec![poly(&[
                (0.2, 0.22),
                (0.32, 0.1),
                (0.55, 0.08),
                (0.72, 0.2),
                (0.68, 0.4),
                (0.2, 0.88),
                (0.82, 0.88),
            ])],
        },
        Template {
            label: "3",
            strokes: vec![poly(&[
                (0.2, 0.1),
                (0.72, 0.1),
                (0.45, 0.44),
                (0.7, 0.45),
                (0.82, 0.62),
                (0.7, 0.86),
                (0.45, 0.92),
                (0.2, 0.86),
            ])],
        },
        Template {
            label: "4",
            strokes: vec![
                poly(&[(0.66, 0.1), (0.18, 0.62), (0.82, 0.62)]),
                poly(&[(0.66, 0.1), (0.66, 0.92)]),
            ],
        },
        Template {
            label: "5",
            strokes: vec![poly(&[
                (0.8, 0.1),
                (0.28, 0.1),
                (0.22, 0.46),
                (0.5, 0.44),
                (0.76, 0.58),
                (0.78, 0.8),
                (0.55, 0.92),
                (0.24, 0.86),
            ])],
        },
        Template {
            label: "6",
            strokes: vec![poly(&[
                (0.72, 0.1),
                (0.42, 0.18),
                (0.22, 0.48),
                (0.24, 0.76),
                (0.48, 0.9),
                (0.72, 0.78),
                (0.72, 0.55),
                (0.48, 0.44),
                (0.24, 0.54),
            ])],
        },
        Template {
            label: "7",
            strokes: vec![poly(&[(0.2, 0.1), (0.82, 0.1), (0.4, 0.9)])],
        },
        Template {
            label: "8",
            strokes: vec![
                ellipse(0.5, 0.28, 0.22, 0.18),
                ellipse(0.5, 0.7, 0.28, 0.22),
            ],
        },
        Template {
            label: "9",
            strokes: vec![poly(&[
                (0.72, 0.4),
                (0.72, 0.18),
                (0.5, 0.08),
                (0.28, 0.2),
                (0.28, 0.42),
                (0.5, 0.52),
                (0.72, 0.4),
                (0.7, 0.7),
                (0.5, 0.9),
                (0.28, 0.84),
            ])],
        },
        Template {
            label: "+",
            strokes: vec![
                poly(&[(0.15, 0.5), (0.85, 0.5)]),
                poly(&[(0.5, 0.15), (0.5, 0.85)]),
            ],
        },
        Template {
            label: "-",
            strokes: vec![poly(&[(0.15, 0.5), (0.85, 0.5)])],
        },
        Template {
            label: "=",
            strokes: vec![
                poly(&[(0.15, 0.38), (0.85, 0.38)]),
                poly(&[(0.15, 0.62), (0.85, 0.62)]),
            ],
        },
        Template {
            label: "*",
            strokes: vec![
                poly(&[(0.2, 0.2), (0.8, 0.8)]),
                poly(&[(0.8, 0.2), (0.2, 0.8)]),
            ],
        },
        Template {
            label: "/",
            strokes: vec![poly(&[(0.75, 0.1), (0.25, 0.9)])],
        },
    ]
}

/// Resample a stroke to `n` points along its arc length.
fn resample(points: &[Point], n: usize) -> Vec<Point> {
    if points.len() < 2 {
        return points.to_vec();
    }
    let mut total = 0.0;
    for w in points.windows(2) {
        total += ((w[1].x - w[0].x).powi(2) + (w[1].y - w[0].y).powi(2)).sqrt();
    }
    if total <= f32::EPSILON {
        return vec![points[0]; n];
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let target = total * i as f32 / (n - 1) as f32;
        let mut acc = 0.0;
        for w in points.windows(2) {
            let seg = ((w[1].x - w[0].x).powi(2) + (w[1].y - w[0].y).powi(2)).sqrt();
            if acc + seg >= target || seg <= f32::EPSILON {
                let t = if seg <= f32::EPSILON {
                    0.0
                } else {
                    (target - acc) / seg
                };
                out.push(p(
                    w[0].x + (w[1].x - w[0].x) * t,
                    w[0].y + (w[1].y - w[0].y) * t,
                ));
                break;
            }
            acc += seg;
        }
        if out.len() <= i {
            out.push(*points.last().unwrap());
        }
    }
    out
}

fn normalize_vecs(strokes: &[Vec<Point>]) -> Vec<Vec<Point>> {
    let all: Vec<Point> = strokes.iter().flat_map(|s| s.iter().copied()).collect();
    let b = Bbox::of(&all);
    let w = b.width();
    let h = b.height();
    strokes
        .iter()
        .map(|s| {
            s.iter()
                .map(|p| Point {
                    x: (p.x - b.min_x) / w,
                    y: (p.y - b.min_y) / h,
                })
                .collect()
        })
        .collect()
}

fn normalize(strokes: &[Stroke]) -> Vec<Vec<Point>> {
    let v: Vec<Vec<Point>> = strokes.iter().map(|s| s.points.clone()).collect();
    normalize_vecs(&v)
}

fn chamfer(a: &[Point], b: &[Point]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 1.0;
    }
    let one = |from: &[Point], to: &[Point]| {
        let mut sum = 0.0;
        for p in from {
            let d = to
                .iter()
                .map(|q| ((p.x - q.x).powi(2) + (p.y - q.y).powi(2)).sqrt())
                .fold(f32::INFINITY, f32::min);
            sum += d;
        }
        sum / from.len() as f32
    };
    (one(a, b) + one(b, a)) * 0.5
}

/// Segment strokes into glyph groups by horizontal overlap/proximity.
fn groups(strokes: &[Stroke]) -> Vec<Vec<usize>> {
    let mut items: Vec<(usize, Bbox)> = strokes
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s.bbox()))
        .collect();
    items.sort_by(|a, b| {
        a.1.center_x()
            .partial_cmp(&b.1.center_x())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, b) in items {
        if let Some(last) = out.last_mut() {
            let lb = last.iter().map(|&j| strokes[j].bbox()).fold(
                Bbox {
                    min_x: f32::INFINITY,
                    min_y: f32::INFINITY,
                    max_x: f32::NEG_INFINITY,
                    max_y: f32::NEG_INFINITY,
                },
                Bbox::union,
            );
            let overlap = (lb.max_x.min(b.max_x) - lb.min_x.max(b.min_x)).max(0.0);
            let gap = (b.min_x - lb.max_x).max(0.0);
            if overlap > 0.0 || gap < 12.0 {
                last.push(i);
                continue;
            }
        }
        out.push(vec![i]);
    }
    out
}

fn match_group(strokes: &[Stroke], group: &[usize]) -> (String, f32) {
    let selected: Vec<Stroke> = group.iter().map(|&i| strokes[i].clone()).collect();
    let norm = normalize(&selected);
    let mut best = ("?".to_string(), 0.0f32);
    for t in templates() {
        if t.strokes.len() != norm.len() {
            continue;
        }
        let tnorm = normalize_vecs(&t.strokes);
        let score = match t.strokes.len() {
            2 => {
                let a = chamfer(&resample(&norm[0], 20), &resample(&tnorm[0], 20))
                    + chamfer(&resample(&norm[1], 20), &resample(&tnorm[1], 20));
                let b = chamfer(&resample(&norm[0], 20), &resample(&tnorm[1], 20))
                    + chamfer(&resample(&norm[1], 20), &resample(&tnorm[0], 20));
                a.min(b) * 0.5
            }
            _ => chamfer(&resample(&norm[0], 20), &resample(&tnorm[0], 20)),
        };
        let ib = Bbox::of(
            &selected
                .iter()
                .flat_map(|s| s.points.iter().copied())
                .collect::<Vec<_>>(),
        );
        let tb = Bbox::of(
            &tnorm
                .iter()
                .flat_map(|s| s.iter().copied())
                .collect::<Vec<_>>(),
        );
        let aspect_penalty = ((ib.width() / ib.height()) - (tb.width() / tb.height()))
            .abs()
            .min(3.0)
            * 0.08;
        // Per-stroke aspect separates two horizontal lines (`=`) from two
        // loops (`8`), which have the same stroke count.
        // Stroke orientation separates a horizontal line from a loop: a
        // horizontal line is ~0, a vertical line ~1, an ellipse ~0.45.
        let orient = |b: Bbox| b.height() / (b.width() + b.height());
        let ia = selected.iter().map(|s| orient(s.bbox())).sum::<f32>() / selected.len() as f32;
        let ta =
            t.strokes.iter().map(|s| orient(Bbox::of(s))).sum::<f32>() / t.strokes.len() as f32;
        let stroke_aspect_penalty = (ia - ta).abs() * 0.4;
        let confidence =
            (1.0 - ((score + aspect_penalty + stroke_aspect_penalty) / 0.45)).clamp(0.0, 1.0);
        if confidence > best.1 {
            best = (t.label.to_string(), confidence);
        }
    }
    best
}

/// Recognize glyphs and verify simple arithmetic equations.
pub fn recognize(strokes: &[Stroke]) -> Recognition {
    if strokes.is_empty() {
        return Recognition {
            glyphs: Vec::new(),
            expression: String::new(),
            verdict: Verdict::Observed,
            annotation: None,
        };
    }
    let mut glyphs = Vec::new();
    for group in groups(strokes) {
        let (label, confidence) = match_group(strokes, &group);
        let bbox = group.iter().map(|&i| strokes[i].bbox()).fold(
            Bbox {
                min_x: f32::INFINITY,
                min_y: f32::INFINITY,
                max_x: f32::NEG_INFINITY,
                max_y: f32::NEG_INFINITY,
            },
            Bbox::union,
        );
        glyphs.push(Glyph {
            label,
            bbox,
            confidence,
            stroke_ids: group,
        });
    }
    let expression: String = glyphs.iter().map(|g| g.label.as_str()).collect();
    let (verdict, annotation) = verify(&glyphs);
    Recognition {
        glyphs,
        expression,
        verdict,
        annotation,
    }
}

fn glyph_number(labels: &[String], start: usize) -> (Option<f64>, usize) {
    let mut s = String::new();
    let mut i = start;
    while i < labels.len() && labels[i].chars().all(|c| c.is_ascii_digit()) {
        s.push_str(&labels[i]);
        i += 1;
    }
    (s.parse::<f64>().ok(), i)
}

fn eval_tokens(labels: &[String]) -> Result<f64, String> {
    let (Some(mut value), mut i) = glyph_number(labels, 0) else {
        return Err("no number".into());
    };
    while i < labels.len() {
        let op = labels[i].as_str();
        if !matches!(op, "+" | "-" | "*" | "/") {
            return Err(format!("unsupported token `{op}`"));
        }
        let (Some(rhs), next) = glyph_number(labels, i + 1) else {
            return Err("missing right operand".into());
        };
        value = match op {
            "+" => value + rhs,
            "-" => value - rhs,
            "*" => value * rhs,
            "/" if rhs != 0.0 => value / rhs,
            "/" => return Err("division by zero".into()),
            _ => unreachable!(),
        };
        i = next;
    }
    Ok(value)
}

fn verify(glyphs: &[Glyph]) -> (Verdict, Option<Annotation>) {
    if glyphs.iter().any(|g| g.label == "?" || g.confidence < 0.3) {
        return (
            Verdict::Unknown {
                reason: "one or more glyphs were not recognized confidently".into(),
            },
            None,
        );
    }
    let labels: Vec<String> = glyphs.iter().map(|g| g.label.clone()).collect();
    let eq = labels.iter().position(|l| l == "=");
    let Some(eq) = eq else {
        return (Verdict::Observed, None);
    };
    let lhs = &labels[..eq];
    let rhs = &labels[eq + 1..];
    let left = match eval_tokens(lhs) {
        Ok(v) => v,
        Err(reason) => return (Verdict::Unknown { reason }, None),
    };
    let right = match eval_tokens(rhs) {
        Ok(v) => v,
        Err(reason) => return (Verdict::Unknown { reason }, None),
    };
    let bbox = glyphs.iter().map(|g| g.bbox).fold(
        Bbox {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        },
        Bbox::union,
    );
    if (left - right).abs() < 1e-9 {
        (
            Verdict::Verified {
                expected: left,
                actual: right,
            },
            Some(Annotation {
                bbox,
                status: "VERIFIED".into(),
                text: format!("{left} = {right}"),
                correction: None,
            }),
        )
    } else {
        (
            Verdict::Contradicted {
                expected: left,
                actual: right,
            },
            Some(Annotation {
                bbox,
                status: "CONTRADICTED".into(),
                text: format!("the right side is {right}, but the left side evaluates to {left}"),
                correction: Some(format!("{left}")),
            }),
        )
    }
}

/// A synthetic, deterministic page fixture used by the demo and tests.
pub fn demo_page() -> Page {
    let mut page = Page::default();
    let mut x = 20.0;
    for label in ["2", "+", "2", "=", "5"] {
        if let Some(t) = templates().into_iter().find(|t| t.label == label) {
            for stroke in t.strokes {
                let pts = stroke
                    .iter()
                    .map(|p| Point {
                        x: p.x * 55.0 + x,
                        y: p.y * 55.0 + 20.0,
                    })
                    .collect();
                page.strokes.push(Stroke::new(pts));
            }
        }
        x += 77.0;
    }
    page.annotations = recognize(&page.strokes).annotation.into_iter().collect();
    page
}

pub fn save_page(root: &Path, page: &Page) -> anyhow::Result<PathBuf> {
    validate_page_id(&page.id)?;
    let dir = root.join(".physis-next").join("paper");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", page.id));
    // Autosave must never truncate the recoverable page on a failed write.
    let bytes = serde_json::to_vec_pretty(page)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let tmp = dir.join(format!(".{}-{}-{nonce}.tmp", page.id, std::process::id()));
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    Ok(path)
}

pub fn load_page(root: &Path, id: &str) -> anyhow::Result<Page> {
    validate_page_id(id)?;
    let path = root
        .join(".physis-next")
        .join("paper")
        .join(format!("{id}.json"));
    let bytes = std::fs::read(path)?;
    let page: Page = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(page.id == id, "page identity does not match its file");
    Ok(page)
}

fn validate_page_id(id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "invalid page id"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ids_cannot_escape_the_store() {
        for id in ["", "../escape", "/tmp/escape", "a/b", ".."] {
            assert!(validate_page_id(id).is_err(), "accepted {id:?}");
        }
        assert!(validate_page_id("page-1").is_ok());
    }

    fn template_strokes(label: &str, dx: f32) -> Vec<Stroke> {
        let t = templates()
            .into_iter()
            .find(|t| t.label == label)
            .expect("template");
        t.strokes
            .iter()
            .map(|s| {
                Stroke::new(
                    s.iter()
                        .map(|p| Point {
                            x: p.x * 100.0 + dx,
                            y: p.y * 100.0,
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn write(labels: &[&str]) -> Vec<Stroke> {
        let mut out = Vec::new();
        for (i, l) in labels.iter().enumerate() {
            out.extend(template_strokes(l, i as f32 * 140.0));
        }
        out
    }

    #[test]
    fn recognizes_and_contradicts_two_plus_two_five() {
        let r = recognize(&write(&["2", "+", "2", "=", "5"]));
        assert_eq!(r.expression, "2+2=5");
        assert!(
            matches!(r.verdict, Verdict::Contradicted { expected, actual } if expected == 4.0 && actual == 5.0)
        );
        let a = r.annotation.expect("annotation");
        assert_eq!(a.status, "CONTRADICTED");
        assert_eq!(a.correction.as_deref(), Some("4"));
    }

    #[test]
    fn recognizes_and_verifies_two_plus_two_four() {
        let r = recognize(&write(&["2", "+", "2", "=", "4"]));
        assert_eq!(r.expression, "2+2=4");
        assert!(
            matches!(r.verdict, Verdict::Verified { expected, actual } if expected == 4.0 && actual == 4.0)
        );
        assert!(!r.verdict.is_error());
    }

    #[test]
    fn unknown_ink_abstains() {
        let r = recognize(&[Stroke::new(vec![p(0.0, 0.0), p(50.0, 50.0), p(10.0, 80.0)])]);
        assert!(matches!(
            r.verdict,
            Verdict::Unknown { .. } | Verdict::Observed
        ));
        assert!(!r.verdict.is_error(), "abstention is not an error claim");
    }

    #[test]
    fn page_roundtrip_preserves_strokes_and_annotations() {
        let dir = std::env::temp_dir().join(format!("physis-paper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = Page {
            strokes: write(&["2", "+", "2", "=", "5"]),
            annotations: vec![Annotation {
                bbox: Bbox {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: 10.0,
                    max_y: 10.0,
                },
                status: "CONTRADICTED".into(),
                text: "x".into(),
                correction: Some("4".into()),
            }],
            ..Default::default()
        };
        let path = save_page(&dir, &page).unwrap();
        assert!(path.exists());
        let back = load_page(&dir, "page-1").unwrap();
        assert_eq!(back.strokes, page.strokes);
        assert_eq!(back.annotations, page.annotations);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
