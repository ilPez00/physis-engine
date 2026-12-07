//! chroma — the colour machine.
//!
//! Grounding: Goethe's *Theory of Colours* — a colour is known by its *relations*
//! on the wheel, not by its wavelength. The primitive is a relation between two
//! saturated hues: complement, analogous, triad, or clash.
//!
//! The noise is the muddy near-grey: it has no place on the wheel and is
//! rejected, as [`crate::euclid`] refuses the circle.

use physis_kernel::Observation;

use crate::{mean_coherence, primitive, Coherence};

/// An RGB colour (0–255 per channel).
#[derive(Debug, Clone, Copy)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// A saturated hue: angle on the wheel (0–360°) and chroma (0–1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hue {
    pub deg: f32,
    pub chroma: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// ~180° apart.
    Complement,
    /// ~0–30° apart.
    Analogous,
    /// ~120° apart.
    Triad,
    /// None of the above — unresolved.
    Clash,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Complement => "complement",
            Kind::Analogous => "analogous",
            Kind::Triad => "triad",
            Kind::Clash => "clash",
        }
    }

    pub fn coherence(self) -> Coherence {
        if self == Kind::Clash {
            -1
        } else {
            1
        }
    }
}

/// A pairwise colour relation, by index into the perceived colour list.
#[derive(Debug, Clone, PartialEq)]
pub struct Relation {
    pub a: usize,
    pub b: usize,
    pub kind: Kind,
}

/// HSV-style hue extraction: chroma is `(max − min) / max`, so a grey has none.
pub fn to_hue(c: Color) -> Hue {
    let (r, g, b) = (c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let chroma = if max > 0.0 { d / max } else { 0.0 };
    let deg = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    Hue {
        deg: (deg + 360.0) % 360.0,
        chroma,
    }
}

/// Smallest angular distance between two hues (0–180°).
pub fn arc(a: f32, b: f32) -> f32 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 {
        360.0 - d
    } else {
        d
    }
}

/// Reduce colours to saturated hues, dropping the near-grey below `min_chroma`.
pub fn detect_hues(colors: &[Color], min_chroma: f32) -> Vec<(usize, Hue)> {
    colors
        .iter()
        .enumerate()
        .map(|(i, &c)| (i, to_hue(c)))
        .filter(|(_, h)| h.chroma >= min_chroma)
        .collect()
}

/// Classify two hues by their arc, within `tol` degrees.
pub fn relation_kind(a: Hue, b: Hue, tol: f32) -> Kind {
    let d = arc(a.deg, b.deg);
    if (d - 180.0).abs() <= tol {
        Kind::Complement
    } else if d <= 30.0 + tol {
        Kind::Analogous
    } else if (d - 120.0).abs() <= tol {
        Kind::Triad
    } else {
        Kind::Clash
    }
}

/// All pairwise relations among the saturated hues of `colors`.
pub fn detect_relations(colors: &[Color], min_chroma: f32, tol: f32) -> Vec<Relation> {
    let hues = detect_hues(colors, min_chroma);
    let mut out = Vec::new();
    for i in 0..hues.len() {
        for j in (i + 1)..hues.len() {
            out.push(Relation {
                a: hues[i].0,
                b: hues[j].0,
                kind: relation_kind(hues[i].1, hues[j].1, tol),
            });
        }
    }
    out
}

/// The palette's resolved relations.
pub fn harmonies(relations: &[Relation]) -> Vec<&Relation> {
    relations.iter().filter(|r| r.kind != Kind::Clash).collect()
}

/// The unresolved relations — the clash a dream would surface.
pub fn clashes(relations: &[Relation]) -> Vec<&Relation> {
    relations.iter().filter(|r| r.kind == Kind::Clash).collect()
}

/// One observation per relation.
pub fn observations(relations: &[Relation]) -> Vec<Observation> {
    relations
        .iter()
        .map(|r| {
            primitive(
                "chroma",
                "relation",
                &format!("{}_{}", r.a, r.b),
                r.kind.coherence(),
                format!("colour relation: {} <{}> {}", r.a, r.kind.label(), r.b),
            )
        })
        .collect()
}

/// Elaborate: mean relation coherence.
pub fn reduce(relations: &[Relation]) -> f32 {
    mean_coherence(relations.iter().map(|r| r.kind.coherence()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color {
        r: 230,
        g: 20,
        b: 20,
    };
    const CYAN: Color = Color {
        r: 20,
        g: 230,
        b: 230,
    };
    const ORANGE: Color = Color {
        r: 230,
        g: 140,
        b: 20,
    };
    const GREY: Color = Color {
        r: 128,
        g: 128,
        b: 128,
    };

    #[test]
    fn grey_is_rejected_and_the_complement_is_found() {
        assert_eq!(
            detect_hues(&[RED, CYAN, GREY], 0.2).len(),
            2,
            "grey dropped"
        );
        let rels = detect_relations(&[RED, CYAN], 0.2, 20.0);
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].kind, Kind::Complement);
        assert_eq!(reduce(&rels), 1.0);
    }

    #[test]
    fn analogous_resolves_and_clash_does_not() {
        let rels = detect_relations(&[RED, ORANGE], 0.2, 20.0);
        assert_eq!(rels[0].kind, Kind::Analogous);
        assert_eq!(harmonies(&rels).len(), 1);
        assert!(clashes(&rels).is_empty());

        // 90° from red: neither analogous, triad, nor complement.
        let chartreuse = Color {
            r: 128,
            g: 255,
            b: 0,
        };
        let clashing = detect_relations(&[RED, chartreuse], 0.2, 20.0);
        assert_eq!(clashing[0].kind, Kind::Clash);
        assert_eq!(observations(&clashing)[0].get("coherence"), Some("-1"));
    }
}
