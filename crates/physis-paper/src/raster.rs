//! Rasterise a page's ink to PNG so a real OCR engine can read it.
//!
//! The strokes stay the authority: this produces a derived bitmap for an
//! external recogniser and never mutates the page.

use image::{ImageBuffer, Rgba};

use crate::{Bbox, Page};

const PAD: u32 = 12;

/// A rendered bitmap plus the mapping back to page coordinates, so OCR boxes
/// can be anchored to the ink they came from.
pub struct Raster {
    pub png: Vec<u8>,
    pub scale: f32,
    pub min_x: f32,
    pub min_y: f32,
}

impl Raster {
    /// Image pixel -> page coordinate.
    pub fn to_page(&self, x: f32, y: f32) -> (f32, f32) {
        (
            (x - PAD as f32) / self.scale + self.min_x,
            (y - PAD as f32) / self.scale + self.min_y,
        )
    }
}

/// Render the page ink as black strokes on white at `scale`.
pub fn render(page: &Page, scale: f32) -> anyhow::Result<Raster> {
    anyhow::ensure!(!page.strokes.is_empty(), "page has no ink to rasterise");
    let bbox = page
        .strokes
        .iter()
        .map(|s| s.bbox())
        .fold(None::<Bbox>, |acc, b| Some(acc.map_or(b, |a| a.union(b))))
        .expect("non-empty");
    let scale = scale.clamp(0.5, 8.0);
    let w = (bbox.width() * scale).ceil() as u32 + PAD * 2;
    let h = (bbox.height() * scale).ceil() as u32 + PAD * 2;
    anyhow::ensure!(w <= 6000 && h <= 6000, "page too large to rasterise");

    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(w, h, Rgba([255, 255, 255, 255]));
    let at = |x: f32, y: f32| {
        (
            (x - bbox.min_x) * scale + PAD as f32,
            (y - bbox.min_y) * scale + PAD as f32,
        )
    };
    for stroke in &page.strokes {
        let radius = (stroke.width * scale * 0.5).max(0.9);
        for pair in stroke.points.windows(2) {
            let (x0, y0) = at(pair[0].x, pair[0].y);
            let (x1, y1) = at(pair[1].x, pair[1].y);
            let steps = ((x1 - x0).hypot(y1 - y0)).max(1.0).ceil() as u32;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                stamp(&mut img, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, radius);
            }
        }
        if stroke.points.len() == 1 {
            let (x, y) = at(stroke.points[0].x, stroke.points[0].y);
            stamp(&mut img, x, y, radius);
        }
    }

    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(Raster {
        png: out,
        scale,
        min_x: bbox.min_x,
        min_y: bbox.min_y,
    })
}

/// PNG bytes only, for callers that do not need the coordinate mapping.
pub fn render_png(page: &Page, scale: f32) -> anyhow::Result<Vec<u8>> {
    Ok(render(page, scale)?.png)
}

fn stamp(img: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, cx: f32, cy: f32, r: f32) {
    let (w, h) = img.dimensions();
    let x0 = (cx - r).floor().max(0.0) as u32;
    let x1 = ((cx + r).ceil() as i64).clamp(0, w as i64 - 1) as u32;
    let y0 = (cy - r).floor().max(0.0) as u32;
    let y1 = ((cy + r).ceil() as i64).clamp(0, h as i64 - 1) as u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            if (x as f32 - cx).hypot(y as f32 - cy) <= r {
                img.put_pixel(x, y, Rgba([16, 16, 20, 255]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_decodable_png_with_ink() {
        let page = crate::demo_page();
        let bytes = render_png(&page, 2.0).expect("png");
        assert_eq!(&bytes[1..4], b"PNG");
        let img = image::load_from_memory(&bytes).expect("decode");
        assert!(img.width() > 100 && img.height() > 20);
        let luma = img.to_luma8();
        let dark = luma.pixels().filter(|p| p.0[0] < 64).count();
        assert!(dark > 200, "expected visible ink, got {dark} dark pixels");
    }

    #[test]
    fn empty_page_is_an_error_not_a_blank_image() {
        let page = Page::default();
        assert!(render_png(&page, 2.0).is_err());
    }
}
