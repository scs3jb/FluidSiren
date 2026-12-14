//! Tray icons, drawn in code so their colours are the same under every icon
//! theme and tray host (theme icon names vary, and some bars lack them).
//!
//! Each icon is a few signed-distance shapes in a 64×64 design space, rendered
//! anti-aliased with a darker outline so it reads on light and dark bars.

use std::sync::OnceLock;

/// What the tray icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// Green down arrow: downloading the speech model.
    Download,
    /// Faded microphone: loading the speech model from disk.
    LoadingMic,
    /// Microphone: ready to dictate.
    Mic,
    /// Red circle: recording.
    Recording,
    /// Blue circle: transcribing.
    Transcribing,
    /// Microphone struck through in red: the speech model could not be loaded.
    Unavailable,
}

/// Pixel sizes offered to the tray host; it picks the closest to its slot.
const SIZES: [i32; 6] = [16, 22, 24, 32, 48, 64];

/// The icon at every size in [`SIZES`], rendered once and then cached.
pub fn pixmaps(glyph: Glyph) -> Vec<ksni::Icon> {
    static CACHE: [OnceLock<Vec<ksni::Icon>>; 6] = [const { OnceLock::new() }; 6];
    CACHE[glyph as usize]
        .get_or_init(|| SIZES.iter().map(|&size| render(glyph, size)).collect())
        .clone()
}

type Rgb = [f32; 3];

const fn rgb(hex: u32) -> Rgb {
    [
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

const GREEN: (Rgb, Rgb) = (rgb(0x43a047), rgb(0x1b5e20));
const RED: (Rgb, Rgb) = (rgb(0xe53935), rgb(0x8e1b18));
const BLUE: (Rgb, Rgb) = (rgb(0x1e88e5), rgb(0x0d47a1));
const MIC: (Rgb, Rgb) = (rgb(0xeceff1), rgb(0x263238));
/// Outline width in design units (64 = full icon).
const OUTLINE: f32 = 2.5;

/// One filled shape: its signed distance (negative inside), fill and outline
/// colours, and opacity.
struct Layer {
    sdf: fn(f32, f32) -> f32,
    colors: (Rgb, Rgb),
    alpha: f32,
}

fn layers(glyph: Glyph) -> Vec<Layer> {
    let layer = |sdf, colors, alpha| Layer { sdf, colors, alpha };
    match glyph {
        Glyph::Download => vec![layer(arrow, GREEN, 1.0)],
        Glyph::LoadingMic => vec![layer(mic, MIC, 0.45)],
        Glyph::Mic => vec![layer(mic, MIC, 1.0)],
        Glyph::Recording => vec![layer(dot, RED, 1.0)],
        Glyph::Transcribing => vec![layer(dot, BLUE, 1.0)],
        Glyph::Unavailable => vec![layer(mic, MIC, 0.6), layer(slash, RED, 1.0)],
    }
}

/// Render `glyph` as `size`×`size` ARGB32 (network byte order, straight alpha).
fn render(glyph: Glyph, size: i32) -> ksni::Icon {
    let layers = layers(glyph);
    let scale = 64.0 / size as f32; // design units per pixel
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (x, y) = ((px as f32 + 0.5) * scale, (py as f32 + 0.5) * scale);
            // Composite layers bottom-up in premultiplied RGBA.
            let mut out = [0.0f32; 4];
            for l in &layers {
                let d = (l.sdf)(x, y) / scale; // distance in pixels
                let fill = coverage(d);
                let shape = coverage(d - OUTLINE / scale); // fill + outline
                // The layer's own colour: outline, with the fill over it.
                let (inner, rim) = l.colors;
                let mut layer = [0.0f32; 3];
                for c in 0..3 {
                    layer[c] = inner[c] * fill + rim[c] * (shape - fill).max(0.0);
                }
                // Fade the whole layer once, then composite it over what's below.
                let a = shape * l.alpha;
                for c in 0..3 {
                    out[c] = layer[c] * l.alpha + out[c] * (1.0 - a);
                }
                out[3] = a + out[3] * (1.0 - a);
            }
            let a = out[3];
            let straight = |c: f32| if a > 0.0 { c / a } else { 0.0 };
            data.extend([
                to_byte(a),
                to_byte(straight(out[0])),
                to_byte(straight(out[1])),
                to_byte(straight(out[2])),
            ]);
        }
    }
    ksni::Icon {
        width: size,
        height: size,
        data,
    }
}

/// Pixel coverage from a signed distance in pixels (a 1-pixel soft edge).
fn coverage(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

// ── Shapes (64×64 design space, y down) ─────────────────────────────────────

fn dot(x: f32, y: f32) -> f32 {
    circle(x, y, 32.0, 32.0, 20.0)
}

fn arrow(x: f32, y: f32) -> f32 {
    const POINTS: [(f32, f32); 7] = [
        (25.0, 8.0),
        (39.0, 8.0),
        (39.0, 31.0),
        (52.0, 31.0),
        (32.0, 55.0),
        (12.0, 31.0),
        (25.0, 31.0),
    ];
    polygon(x, y, &POINTS)
}

fn mic(x: f32, y: f32) -> f32 {
    // Capsule head.
    let head = segment(x, y, (32.0, 15.0), (32.0, 29.0)) - 8.5;
    // U-shaped holder around the lower half of the head.
    let holder = (segment(x, y, (32.0, 23.0), (32.0, 30.0)) - 15.0)
        .abs()
        .max(23.0 - y)
        - 2.0;
    let stem = rect(x, y, (32.0, 50.5), (2.0, 4.5));
    let base = rect(x, y, (32.0, 56.0), (10.0, 2.0)) - 0.5;
    head.min(holder).min(stem).min(base)
}

fn slash(x: f32, y: f32) -> f32 {
    segment(x, y, (13.0, 51.0), (51.0, 13.0)) - 3.0
}

fn circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (x - cx).hypot(y - cy) - r
}

/// Distance to the segment `a`–`b`.
fn segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (px, py, bx, by) = (x - a.0, y - a.1, b.0 - a.0, b.1 - a.1);
    let h = ((px * bx + py * by) / (bx * bx + by * by)).clamp(0.0, 1.0);
    (px - bx * h).hypot(py - by * h)
}

/// Signed distance to an axis-aligned box with `center` and `half` extents.
fn rect(x: f32, y: f32, center: (f32, f32), half: (f32, f32)) -> f32 {
    let dx = (x - center.0).abs() - half.0;
    let dy = (y - center.1).abs() - half.1;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)
}

/// Signed distance to a simple (possibly concave) polygon.
fn polygon(x: f32, y: f32, v: &[(f32, f32)]) -> f32 {
    let mut d = f32::MAX;
    let mut inside = false;
    let mut j = v.len() - 1;
    for i in 0..v.len() {
        d = d.min(segment(x, y, v[j], v[i]));
        let ((xi, yi), (xj, yj)) = (v[i], v[j]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    if inside {
        -d
    } else {
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &ksni::Icon, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        icon.data[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn every_size_has_argb_data_for_each_pixel() {
        for glyph in [
            Glyph::Download,
            Glyph::LoadingMic,
            Glyph::Mic,
            Glyph::Recording,
            Glyph::Transcribing,
            Glyph::Unavailable,
        ] {
            let icons = pixmaps(glyph);
            assert_eq!(icons.len(), SIZES.len());
            for icon in icons {
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            }
        }
    }

    #[test]
    fn icons_have_their_colours_and_clear_corners() {
        let center = |glyph| pixel(&render(glyph, 64), 32, 32);
        assert_eq!(center(Glyph::Recording), [255, 0xe5, 0x39, 0x35]);
        assert_eq!(center(Glyph::Transcribing), [255, 0x1e, 0x88, 0xe5]);
        // Arrow shaft (above the centre) is green.
        assert_eq!(pixel(&render(Glyph::Download, 64), 32, 20), [255, 0x43, 0xa0, 0x47]);
        // Mic head is opaque when ready and faded while loading.
        assert_eq!(pixel(&render(Glyph::Mic, 64), 32, 20)[0], 255);
        assert!(pixel(&render(Glyph::LoadingMic, 64), 32, 20)[0] < 128);
        for glyph in [Glyph::Mic, Glyph::Recording, Glyph::Download] {
            assert_eq!(pixel(&render(glyph, 64), 0, 0)[0], 0, "{glyph:?} corner");
        }
    }
}
