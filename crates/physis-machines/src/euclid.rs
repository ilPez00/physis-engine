//! euclid — the geometric machine.
//!
//! Perceive closed forms; reduce each to a **geometric primitive** keyed by
//! vertex count; elaborate by composing primitives into spatial relations
//! (contained, near, disjoint).
//!
//! Coherence maps directly: a clean polygon is a form; a blob too round to be a
//! conclusion is noise and is rejected. *Primitives are conclusions, not
//! axioms.*

use physis_kernel::Observation;

use crate::{mean_coherence, primitive, Coherence};

/// Axis-aligned bounding box: `(x, y, w, h)`.
pub type BBox = (f32, f32, f32, f32);

/// A recognised closed form, already extracted upstream.
#[derive(Debug, Clone)]
pub struct Primitive {
    pub vertices: u32,
    pub circularity: f32,
    pub aspect_ratio: f32,
    pub color: (u8, u8, u8),
    pub texture: f32,
    pub bbox: BBox,
}

/// The shape a vertex count names.
pub fn classify_by_vertices(n: u32) -> String {
    match n {
        2 => "line".into(),
        3 => "triangle".into(),
        4 => "quad".into(),
        5 => "pentagon".into(),
        6 => "hexagon".into(),
        other => format!("n{other}"),
    }
}

/// A form too circular to be a polygon is rejected.
pub fn reject_circle(circularity: f32, limit: f32) -> bool {
    circularity > limit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// A clean conclusion.
    Form,
    /// Too round to be a primitive — rejected.
    Noise,
}

impl Status {
    pub fn coherence(self) -> Coherence {
        match self {
            Status::Form => 1,
            Status::Noise => -1,
        }
    }
}

/// Classify a primitive against the circularity limit.
pub fn classify(p: &Primitive, circularity_limit: f32) -> Status {
    if reject_circle(p.circularity, circularity_limit) {
        Status::Noise
    } else {
        Status::Form
    }
}

/// Stable identity binning: shape plus coarse aspect, angle, colour and texture,
/// so the same form recurring in a frame lands on the same id.
pub fn compute_hash(p: &Primitive) -> String {
    let aspect_bin = (p.aspect_ratio * 4.0) as i32;
    let angle_bin = (p.circularity * 3.0) as i32;
    let (r, g, b) = p.color;
    let tex_bin = (p.texture / 100.0).min(3.0) as i32;
    format!(
        "{}_r{aspect_bin}_a{angle_bin}_c{r:02x}{g:02x}{b:02x}_t{tex_bin}",
        classify_by_vertices(p.vertices)
    )
}

/// Spatial relation between two primitives (bbox subset; vertex and edge
/// sharing need raw coordinates and stay upstream).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Contained,
    Near,
    Disjoint,
}

fn contains(a: &BBox, b: &BBox) -> bool {
    // is `a` inside `b`?
    a.0 >= b.0 && a.1 >= b.1 && (a.0 + a.2) <= (b.0 + b.2) && (a.1 + a.3) <= (b.1 + b.3)
}

fn centroid(b: &BBox) -> (f32, f32) {
    (b.0 + b.2 / 2.0, b.1 + b.3 / 2.0)
}

/// Relate two primitives; `near` is the centroid-distance threshold.
pub fn relation(p1: &Primitive, p2: &Primitive, near: f32) -> Relation {
    if contains(&p1.bbox, &p2.bbox) || contains(&p2.bbox, &p1.bbox) {
        return Relation::Contained;
    }
    let (c1, c2) = (centroid(&p1.bbox), centroid(&p2.bbox));
    let dist = ((c1.0 - c2.0).powi(2) + (c1.1 - c2.1).powi(2)).sqrt();
    if dist <= near {
        Relation::Near
    } else {
        Relation::Disjoint
    }
}

/// Every pair of clean forms and the relation between them.
pub fn compositions(
    primitives: &[Primitive],
    limit: f32,
    near: f32,
) -> Vec<(String, String, Relation)> {
    let forms: Vec<&Primitive> = primitives
        .iter()
        .filter(|p| classify(p, limit) == Status::Form)
        .collect();
    let mut out = Vec::new();
    for i in 0..forms.len() {
        for j in (i + 1)..forms.len() {
            out.push((
                compute_hash(forms[i]),
                compute_hash(forms[j]),
                relation(forms[i], forms[j], near),
            ));
        }
    }
    out
}

/// One observation per perceived form — noise included and marked, so the
/// rejection is visible in the log instead of silently absent.
pub fn observations(primitives: &[Primitive], limit: f32) -> Vec<Observation> {
    primitives
        .iter()
        .map(|p| {
            let status = classify(p, limit);
            primitive(
                "euclid",
                "form",
                &compute_hash(p),
                status.coherence(),
                format!(
                    "{} (vertices {}, circularity {:.2}, {status:?})",
                    classify_by_vertices(p.vertices),
                    p.vertices,
                    p.circularity
                ),
            )
        })
        .collect()
}

/// Elaborate: per-form coherence, plus one point per composed relation,
/// normalised by the number of primitives seen (noise included).
pub fn reduce(primitives: &[Primitive], limit: f32, near: f32) -> f32 {
    if primitives.is_empty() {
        return 0.0;
    }
    let base = mean_coherence(primitives.iter().map(|p| classify(p, limit).coherence()));
    let composed = compositions(primitives, limit, near)
        .iter()
        .filter(|(_, _, r)| *r != Relation::Disjoint)
        .count() as f32;
    base + composed / primitives.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prim(vertices: u32, circularity: f32, bbox: BBox) -> Primitive {
        Primitive {
            vertices,
            circularity,
            aspect_ratio: 1.0,
            color: (2, 2, 2),
            texture: 0.0,
            bbox,
        }
    }

    #[test]
    fn a_circle_is_noise_and_a_polygon_is_a_form() {
        let tri = prim(3, 0.2, (0.0, 0.0, 10.0, 10.0));
        let circle = prim(40, 0.95, (0.0, 0.0, 10.0, 10.0));
        assert_eq!(classify(&tri, 0.8), Status::Form);
        assert_eq!(classify(&circle, 0.8), Status::Noise);
        assert_eq!(classify_by_vertices(5), "pentagon");
        assert_eq!(classify_by_vertices(9), "n9");
        let obs = observations(&[tri, circle], 0.8);
        assert_eq!(obs[0].get("coherence"), Some("1"));
        assert_eq!(obs[1].get("coherence"), Some("-1"));
    }

    #[test]
    fn composition_and_reduction_follow_the_forms() {
        let a = prim(3, 0.2, (0.0, 0.0, 10.0, 10.0));
        let b = prim(4, 0.2, (20.0, 0.0, 10.0, 10.0));
        let c = prim(4, 0.2, (5.0, 5.0, 2.0, 2.0)); // inside a
        let rels = compositions(&[a.clone(), b.clone(), c.clone()], 0.8, 5.0);
        assert!(rels.iter().any(|(_, _, r)| *r == Relation::Contained));
        assert!(rels.iter().any(|(_, _, r)| *r == Relation::Disjoint));
        assert!(reduce(&[a, b, c], 0.8, 5.0) > 1.0);
    }
}
