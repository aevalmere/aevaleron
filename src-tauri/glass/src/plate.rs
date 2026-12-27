//! One surface's plate.
//!
//! The work is split by how fast a thing changes across the surface:
//! - smooth things (the blurred backdrop, the scrim, the sheen) are worked
//!   out once per cell of the small picture, and a row of the plate is that
//!   picture stretched: two multiplies a pixel;
//! - along a straight top or bottom edge the band changes only with depth,
//!   so a band row is one row of cells worked out in full, stretched the
//!   same way;
//! - along a straight left or right edge the band changes slowly with the
//!   height, so it is worked out in full once per row of cells and the
//!   pixel rows between are stretched from two of those;
//! - only the corners and the shadow are worked out pixel by pixel, with
//!   the rounded rectangle's distance and normal.

use std::sync::OnceLock;

use crate::shrink::Backdrop;
use crate::{blur, wcag, CELL, PAPER};

/// How much glass a surface is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The bar, trays, pills, cards, menus: a stronger lens, a lighter scrim.
    Thin,
    /// Reading surfaces (answers, Settings, History): frosted, liquid only
    /// at the rim.
    Thick,
}

/// Whether the glass is light with dark words on it, or dark with light
/// ones. A window has one tone at a time, taken from how bright what is
/// behind its surfaces is, and its page wears the same one (Theme.dark).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tone {
    #[default]
    Light,
    Dark,
}

/// The page's colours the glass is measured against, one set a tone. They
/// are the tokens of ui/theme.slint; ui::theme_tests holds the two together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colours {
    /// Theme.label.
    pub ink: [u8; 3],
    /// Theme.label-3, the faintest words set on glass.
    pub label_3: [u8; 3],
    /// Theme.fill-2, the strongest wash those words are set on, and its
    /// alpha.
    pub wash: [u8; 3],
    pub wash_alpha: u8,
}

impl Tone {
    /// Behind glass darker than this the tone turns dark, behind glass
    /// lighter than the other it turns light, in levels of 255. Between the
    /// two it stays what it was, so a picture near the middle that changes
    /// a little does not flip it.
    pub const DARK_UNDER: f32 = 110.0;
    pub const LIGHT_OVER: f32 = 145.0;

    /// The tone for a mean brightness behind the glass, given the last one.
    pub fn next(self, brightness: f32) -> Tone {
        if brightness < Tone::DARK_UNDER {
            Tone::Dark
        } else if brightness > Tone::LIGHT_OVER {
            Tone::Light
        } else {
            self
        }
    }

    pub const fn colours(self) -> Colours {
        match self {
            Tone::Light => Colours {
                ink: [35, 27, 30],
                label_3: [60, 72, 84],
                wash: [142, 74, 82],
                wash_alpha: 0x12,
            },
            Tone::Dark => Colours {
                ink: [251, 247, 240],
                label_3: [210, 217, 226],
                wash: [247, 243, 234],
                wash_alpha: 0x14,
            },
        }
    }
}

/// One surface, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    /// The shape's size.
    pub width: u32,
    pub height: u32,
    /// Corner radius; half the shorter side makes a capsule.
    pub radius: f32,
    pub kind: Kind,
    /// Light or dark glass. The solid tier is paper and takes no notice.
    pub tone: Tone,
    /// An opaque window's plate: every pixel has alpha 255, there is no
    /// mask and no shadow (DWM rounds and shadows the window itself).
    pub opaque: bool,
    /// The margin round the shape that the plate also covers: left, top,
    /// right, bottom. The soft shadow lives there. Zero when opaque.
    pub bleed: [u32; 4],
    /// How much of each margin can be seen (the window may end sooner).
    /// The shadow fades out before that edge rather than being cut by it.
    pub room: [u32; 4],
    /// The liquid amount, 0..1 (Settings' Glass slider).
    pub k: f32,
    /// Device pixels per logical pixel.
    pub scale: f32,
}

/// What is behind the surface: the shrunk grab, and where the shape's
/// top-left pixel sits on the screen.
#[derive(Clone, Copy, Debug)]
pub struct Behind<'a> {
    pub backdrop: &'a Backdrop,
    pub x: i32,
    pub y: i32,
}

/// A rendered plate: premultiplied RGBA8, `width` x `height`, the shape
/// inset by the spec's bleed.
#[derive(Clone, Debug, PartialEq)]
pub struct Plate {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// How milky the glass is, 0 (clear) to 1 (paper).
    pub scrim: f32,
}

/// The plate's size for a spec: the shape plus its bleed.
pub fn plate_size(spec: &Spec) -> (u32, u32) {
    let b = bleed_of(spec);
    (spec.width + b[0] + b[2], spec.height + b[1] + b[3])
}

fn bleed_of(spec: &Spec) -> [u32; 4] {
    if spec.opaque {
        [0; 4]
    } else {
        spec.bleed
    }
}

/// How far in from the shape's edge text is safe, in device pixels: from
/// here on every pixel carries the tone's ink and its faintest label at
/// 4.5:1 or better. Nearer the rim the glass is clearer and may be lighter
/// or darker than that. Never more than 12 logical pixels, the nearest a
/// page sets text to an edge. The lens reaches further in than this, held
/// to the same bounds.
pub fn text_inset(spec: &Spec) -> f32 {
    let look = Look::of(spec);
    look.band.min(look.text).ceil() + 1.0
}

/// How far past the shape's own edge the picture behind still matters, in
/// device pixels: what the lens pulls in and what the blur spreads. A grab
/// that covers the shape and this much round it gives the same plate as a
/// grab of the whole screen would. The shadow's margin needs no grab.
pub fn reach(spec: &Spec) -> u32 {
    let look = Look::of(spec);
    look.pull().ceil() as u32 + 2 + (blur::margin(look.sigma) as u32 + 2) * CELL as u32
}

/// The buffers a render fills and reads between its start and its end: the
/// small pictures, the blur's working planes, a row of cells. The thread
/// that keeps plates current owns one and hands it to every render
/// (`render_with`), so a plate made again costs no allocation once the
/// buffers have grown to the largest surface. What is in it between
/// renders is never read: the same inputs give the same bytes whatever was
/// rendered before.
#[derive(Default)]
pub struct Workspace {
    inner: Vec<Rgb>,
    packed: Vec<u64>,
    edge: Vec<Rgb>,
    raw: [Vec<u16>; 3],
    soft: [Vec<u16>; 3],
    /// The grey round each cell, blurred much wider (see Look::lift).
    around: Vec<u16>,
    cols: Vec<usize>,
    blur: blur::Scratch,
    row: Vec<u64>,
    keys: Vec<u64>,
    fade_x: Vec<f32>,
    fade_y: Vec<f32>,
}

/// Renders the plate for `spec`. `behind` is the live tier; `None` is the
/// solid tier: the same shape, rim and shadow over plain paper.
pub fn render(spec: &Spec, behind: Option<Behind<'_>>) -> Plate {
    let (width, height) = plate_size(spec);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let scrim = render_into(spec, behind, &mut rgba);
    Plate {
        width,
        height,
        rgba,
        scrim,
    }
}

/// Renders into `out` (at least `plate_size` x 4 bytes) and returns the
/// scrim used.
pub fn render_into(spec: &Spec, behind: Option<Behind<'_>>, out: &mut [u8]) -> f32 {
    render_with(&mut Workspace::default(), spec, behind, out)
}

/// `render_into` with the caller's buffers (see `Workspace`).
pub fn render_with(
    ws: &mut Workspace,
    spec: &Spec,
    behind: Option<Behind<'_>>,
    out: &mut [u8],
) -> f32 {
    let (pw, ph) = plate_size(spec);
    let (pw, ph) = (pw as usize, ph as usize);
    assert!(out.len() >= pw * ph * 4, "the plate buffer is too small");
    if pw == 0 || ph == 0 || spec.width == 0 || spec.height == 0 {
        out[..pw * ph * 4].fill(0);
        return 1.0;
    }
    let behind = behind.filter(|b| !b.backdrop.is_empty());
    // With nothing behind it the plate is paper, which is light.
    let tone = if behind.is_some() {
        spec.tone
    } else {
        Tone::Light
    };
    let look = Look::of(&Spec { tone, ..*spec });
    let geo = Geo::of(spec);
    let (cells, scrim) = Cells::build(ws, &look, &geo, behind);
    let mut row = std::mem::take(&mut ws.row);
    let mut keys = std::mem::take(&mut ws.keys);
    let painter = Painter::new(spec, look, geo, cells, ws);
    painter.paint(&mut out[..pw * ph * 4], &mut row, &mut keys);
    ws.row = row;
    ws.keys = keys;
    painter.give_back(ws);
    scrim
}

/// The two colours of a plate with no glass in it (see `render_plain_into`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plain {
    /// The surface.
    pub fill: [u8; 3],
    /// The line just inside its edge.
    pub line: [u8; 3],
}

/// Renders a plate for Windows' high contrast into `out` (at least
/// `plate_size` x 4 bytes): the surface's shape in one flat colour with a
/// line of another just inside its edge, one logical pixel wide. No
/// backdrop, no light and no shadow: a contrast theme asks for plain
/// surfaces whose edges are drawn, in the colours the person chose.
pub fn render_plain_into(spec: &Spec, plain: &Plain, out: &mut [u8]) {
    let (pw, ph) = plate_size(spec);
    let (pw, ph) = (pw as usize, ph as usize);
    assert!(out.len() >= pw * ph * 4, "the plate buffer is too small");
    out[..pw * ph * 4].fill(0);
    if pw == 0 || ph == 0 || spec.width == 0 || spec.height == 0 {
        return;
    }
    let geo = Geo::of(spec);
    let scale = if spec.scale.is_finite() {
        spec.scale.clamp(0.5, 8.0)
    } else {
        1.0
    };
    let lw = scale.round().max(1.0);
    let (fill, line) = (plain.fill.map(f32::from), plain.line.map(f32::from));
    let flat = [plain.fill[0], plain.fill[1], plain.fill[2], 255];
    // Nearer a side than this a pixel may be on the line or in a corner;
    // the rest of a row is the fill and nothing else.
    let near = (geo.r.max(lw) + 1.0).ceil() as usize;
    for j in 0..geo.hi {
        let at = ((j + geo.bt) * geo.pw + geo.bl) * 4;
        let row = &mut out[at..at + geo.wi * 4];
        let plain_row = j >= near && j + near < geo.hi && geo.wi > 2 * near;
        let mut i = 0;
        while i < geo.wi {
            if plain_row && i == near {
                for px in row[near * 4..(geo.wi - near) * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&flat);
                }
                i = geo.wi - near;
                continue;
            }
            let (d, _, _) = geo.sdf(i as f32 + 0.5, j as f32 + 0.5);
            let cover = if spec.opaque {
                1.0
            } else {
                (0.5 - d).clamp(0.0, 1.0)
            };
            if cover > 0.0 {
                let t = (d + lw + 0.5).clamp(0.0, 1.0);
                let px = &mut row[i * 4..i * 4 + 4];
                for c in 0..3 {
                    px[c] = ((fill[c] + (line[c] - fill[c]) * t) * cover + 0.5) as u8;
                }
                px[3] = (cover * 255.0 + 0.5) as u8;
            }
            i += 1;
        }
    }
}

// ------------------------------------------------------------------ look

/// One layer of the outer shadow: the shape moved down by `dy`, grown by
/// `spread` (negative: shrunk) and blurred.
#[derive(Clone, Copy, Debug)]
struct Layer {
    dy: f32,
    spread: f32,
    alpha: f32,
    /// One over the blur's sigma (half the CSS blur radius).
    inv_sigma: f32,
}

/// Every number of the recipe, for one kind, tone, liquid amount and scale.
/// Lengths are device pixels unless they say cells.
#[derive(Clone, Debug)]
struct Look {
    scale: f32,
    tone: Tone,
    /// The lens's depth: how far in from the edge the picture bends.
    band: f32,
    /// How far outward the sample is pushed at the very rim.
    lens: f32,
    /// How much further blue bends than red, as a share of the push: the
    /// faint colour at the rim of thick glass.
    prism: f32,
    /// Past this depth the bounds that hold text are whole.
    text: f32,
    /// Blur of the interior, in cells.
    sigma: f32,
    /// How much of the unblurred picture the rim shows (the rest is the
    /// soft one), so shapes survive there and can be seen to bend.
    clarity: f32,
    sat: f32,
    /// How much further than it is the picture is taken from the grey
    /// round it: a page of code, blurred, is nearly one tone, and this is
    /// what leaves its lines as soft bands.
    lift: f32,
    /// How milky the glass is: the share of plain tint in it.
    milk: f32,
    /// How much colour comes through, against the picture's own.
    chroma: f32,
    /// The least and the most grey the interior spreads the picture over.
    low: f32,
    high: f32,
    /// The bound text needs: in the light tone the least grey (see
    /// floor_of), in the dark one the most linear light (see ceiling_of).
    bound: f32,
    /// How much of the bent picture the rim shows over the interior.
    clear: f32,
    /// A soft white over the whole band, and more of it on the side the
    /// light comes from.
    glow: f32,
    wash: f32,
    /// The light on the rim: how far in it falls off, and its strength at
    /// the top left and at the bottom right. Everywhere else has none.
    spec_w: f32,
    key: f32,
    bounce: f32,
    sheen: f32,
    /// The shade on the side away from the light.
    deep: f32,
    shadow: [Layer; 3],
}

/// The inner shading and the outer shadow: warm, like the ink.
const SHADE: [f32; 3] = [44.0, 32.0, 38.0];

/// What the milk is, in the dark tone: a warm slate a little under the
/// ceiling, so Frosted is a matte pane and not a black one. In the light
/// tone it is paper.
const SMOKE: Rgb = [70.0, 67.0, 66.0, 0.0];

impl Look {
    /// The furthest past the shape's edge the lens looks.
    fn pull(&self) -> f32 {
        self.lens * (1.0 + self.prism)
    }

    fn of(spec: &Spec) -> Look {
        let k = if spec.k.is_finite() {
            spec.k.clamp(0.0, 1.0)
        } else {
            0.75
        };
        let s = if spec.scale.is_finite() {
            spec.scale.clamp(0.5, 8.0)
        } else {
            1.0
        };
        let thin = spec.kind == Kind::Thin;
        let dark = spec.tone == Tone::Dark;
        // The specular term: nothing up to a third, all of it at 1.
        let spc = (1.5 * k - 0.5).clamp(0.0, 1.0);
        let e = k.powf(1.5);
        // The lens has room now, but never so much that the two sides of a
        // small surface meet and leave no pane between them.
        let most = 0.34 * spec.width.min(spec.height) as f32;
        let band = ((4.0 + if thin { 16.0 } else { 14.0 } * e) * s)
            .min(most)
            .round()
            .max(2.0);
        // At Very liquid the windows, colours and shapes behind are plain to
        // see and words are not; every stop below is much softer.
        // The first steps down from it cost little, so that the stop the
        // app starts at (0.75) is still plainly glass.
        let rest = 1.0 - k;
        let sigma_px = if thin {
            11.0 + 32.0 * rest.powf(1.5)
        } else {
            13.0 + 46.0 * rest.powf(1.7)
        } * s
            // Light glass has a page behind it more often than not, and a
            // table's rows must not read as rows of ours.
            * if dark { 1.0 } else { 1.35 };
        let least = if thin { 0.04 } else { 0.08 };
        // The rim is the part that is glass at a glance: it is nearly
        // whole from Liquid on.
        let open = spc.sqrt();
        // On the orb and the chips the rim is most of the surface, and the
        // light on it would be an embossed button.
        let longest = spec.width.max(spec.height) as f32;
        let size = (longest / (200.0 * s)).clamp(0.35, 1.0);
        // Three shadows: contact, key, ambient. No tight one: a 1 px dark
        // edge under the shape is an outline, and surfaces here have none.
        // (dy, blur, spread, alpha) in logical pixels.
        let layers: [(f32, f32, f32, f32); 3] = if thin {
            [
                (0.0, 3.0, 0.0, 0.07),
                (3.0, 7.0, -2.0, 0.11),
                (8.0, 16.0, -8.0, 0.24),
            ]
        } else {
            [
                (0.0, 3.0, 0.0, 0.07),
                (5.0, 12.0, -4.0, 0.11),
                (12.0, 20.0, -12.0, 0.22),
            ]
        };
        let px = |(dy, blur, spread, alpha): (f32, f32, f32, f32)| Layer {
            dy: dy * s,
            spread: spread * s,
            alpha,
            inv_sigma: 1.0 / (blur * s * 0.5).max(0.01),
        };
        let bound = bound_of(spec.tone);
        // An opaque window's edge is DWM's: a shade of our own along it
        // reads as a bevel.
        let edge = if spec.opaque { 0.45 } else { 1.0 };
        Look {
            scale: s,
            tone: spec.tone,
            band,
            lens: band * 1.25 * e,
            prism: 0.16 * spc,
            text: 11.0 * s,
            sigma: sigma_px / CELL as f32,
            clarity: 0.3 + 0.65 * open,
            sat: 1.0
                + match (dark, thin) {
                    (true, true) => 0.5,
                    (true, false) => 0.4,
                    (false, _) => 0.15,
                } * k,
            lift: if dark && !thin { 2.0 } else { 0.0 },
            milk: least + (1.0 - least) * (1.45 * rest.powf(2.4)).min(0.95),
            chroma: if dark { 0.9 } else { 0.42 },
            low: if dark { 12.0 } else { bound.grey },
            high: if dark { bound.grey } else { 249.0 },
            bound: bound.hold,
            clear: 0.4 + 0.58 * open,
            glow: if dark { 0.0 } else { 0.04 },
            wash: if dark {
                0.02 + 0.02 * spc
            } else {
                0.05 + 0.08 * spc
            } * size,
            spec_w: (6.0 + 3.0 * spc) * s,
            key: if dark {
                0.13 + 0.21 * spc
            } else {
                0.4 + 0.45 * spc
            } * edge
                * size,
            bounce: if dark {
                0.03 + 0.12 * spc
            } else {
                0.1 + 0.2 * spc
            } * edge
                * size,
            sheen: if dark {
                0.015 + 0.03 * spc
            } else {
                0.25 + 0.2 * spc
            },
            deep: if dark { 0.25 } else { 0.12 } * spc * edge,
            shadow: layers.map(px),
        }
    }
}

/// A colour's grey: the luma-weighted mean of its channels, in levels.
#[inline(always)]
fn luma(c: Rgb) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The bound the interior keeps so that text reads.
#[derive(Clone, Copy)]
struct Bound {
    /// As a grey, in levels: the light tone's floor, the dark one's
    /// ceiling.
    grey: f32,
    /// What hold() compares with: that grey in the light tone, its linear
    /// light in the dark one.
    hold: f32,
}

/// Worked out from the page's own colours: the faintest label on the wash
/// it may be set on still stands at 4.5:1 against the glass under both.
fn bound_of(tone: Tone) -> Bound {
    static BOUNDS: OnceLock<[Bound; 2]> = OnceLock::new();
    let all = BOUNDS.get_or_init(|| [floor_of(Tone::Light), ceiling_of(Tone::Dark)]);
    match tone {
        Tone::Light => all[0],
        Tone::Dark => all[1],
    }
}

/// The grey whose linear light is this.
fn grey_of(light: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 255.0f32);
    for _ in 0..30 {
        let mid = 0.5 * (lo + hi);
        if wcag::linear(mid) < light {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// The grey the ground may be so that, under the wash, it is this grey.
fn under_wash(grey: f32, c: Colours) -> f32 {
    let a = f32::from(c.wash_alpha) / 255.0;
    let [r, g, b] = wcag::rgb(c.wash);
    (grey - a * luma([r, g, b, 0.0])) / (1.0 - a)
}

/// The least grey (see luma) a light interior pixel may have, whatever its
/// hue.
///
/// Contrast is about linear light, and the sRGB curve bends upward, so a
/// straight line touching it lies under it everywhere. Measured along that
/// line a colour is never brighter than it really is, and the measure is a
/// plain weighted sum of the channels: when every cell of the small picture
/// passes, so does every pixel stretched between them.
fn floor_of(tone: Tone) -> Bound {
    let c = tone.colours();
    // A little over 4.5, and room for the rounding on the way to bytes (a
    // sixteenth here and there, then up to a level in the dither).
    let need = 4.53 * (wcag::luminance(wcag::rgb(c.label_3)) + 0.05) - 0.05;
    let grey = under_wash(grey_of(need), c) + 1.25;
    Bound { grey, hold: grey }
}

/// The most a dark interior pixel may be. Its true linear light is what is
/// held, and the same bend in the curve makes that safe for the pixels
/// stretched between two cells: they are never brighter than the brighter
/// one. Under the wash a grey is the worst hue there is for a given light,
/// so the ceiling worked out for a grey holds for all of them.
fn ceiling_of(tone: Tone) -> Bound {
    let c = tone.colours();
    let need = (wcag::luminance(wcag::rgb(c.label_3)) + 0.05) / 4.53 - 0.05;
    let grey = under_wash(grey_of(need), c) - 1.25;
    Bound {
        grey,
        hold: wcag::linear(grey),
    }
}

/// Linear light by level, each entry that of its upper end.
fn light_table() -> &'static [f32; 257] {
    static TABLE: OnceLock<[f32; 257]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| wcag::linear(i as f32)))
}

/// Keeps a colour inside what text needs. slack 0 is the whole bound, 1 is
/// none (the very rim, where no text sits).
#[inline(always)]
fn hold(c: Rgb, look: &Look, table: &[f32; 257], slack: f32) -> Rgb {
    match look.tone {
        Tone::Light => {
            let floor = look.bound * (1.0 - slack);
            let y = luma(c);
            if y >= floor {
                return c;
            }
            // Towards white, so no channel is cut and the grey is exact.
            mix(c, WHITE4, (floor - y) / (255.0 - y))
        }
        Tone::Dark => {
            let most = look.bound + (1.0 - look.bound) * slack;
            let up = |v: f32| table[(v.clamp(0.0, 255.0) as usize) + 1];
            let light = 0.2126 * up(c[0]) + 0.7152 * up(c[1]) + 0.0722 * up(c[2]);
            if light <= most {
                return c;
            }
            // Light goes with more than the square of a level up here, so
            // the square root of the excess is enough.
            let g = (most / light).sqrt();
            [c[0] * g, c[1] * g, c[2] * g, c[3]]
        }
    }
}

/// The grey at which the dark tone's curve has given away about half of its
/// room: an editor's page, a little lit by its text.
const KNEE: f32 = 60.0;

/// How much wider than the picture's blur the grey round a cell is taken.
const WIDE: f32 = 2.5;

/// Paper's own colour: what it differs from its grey by.
const PAPER_HUE: Rgb = [7.4826, -1.5174, -6.5174, 0.0];

/// What the pane makes of a colour behind it: its grey spread over the
/// room the tone has, its hue kept, then the milk. A bright window behind
/// is a lighter patch, a dark one a darker patch, and both keep their
/// colour.
#[inline(always)]
fn pane(c: Rgb, look: &Look) -> Rgb {
    let y = luma(c);
    let u = (y * (1.0 / 255.0)).clamp(0.0, 1.0);
    let room = look.high - look.low;
    let (t, keep, hue, milk) = match look.tone {
        // The dark end of a dark desktop is where its shapes are, so that
        // end gets most of the room; in the light tone the bright end.
        // Dark: a curve that is steep where an editor's page and its text
        // are, and flat where a white window is.
        Tone::Dark => {
            let t = look.low + room * (y / (y + KNEE)) * ((255.0 + KNEE) / 255.0);
            let keep = look.chroma * (t / y.max(16.0)).clamp(0.55, 1.4);
            (t, keep, 0.25, SMOKE)
        }
        Tone::Light => {
            let t = look.low + room * u * u.sqrt();
            // A faint tint comes through as it is, a strong colour is held
            // back: a wash behind the words, not a patch of it.
            let far = (c[0] - y).abs().max((c[1] - y).abs()).max((c[2] - y).abs());
            (t, look.chroma / (1.0 + far * (1.0 / 60.0)), 0.6, PAPER4)
        }
    };
    let mut d = [
        (c[0] - y) * keep + PAPER_HUE[0] * hue,
        (c[1] - y) * keep + PAPER_HUE[1] * hue,
        (c[2] - y) * keep + PAPER_HUE[2] * hue,
    ];
    // Drawn towards its grey until every channel fits: the grey, which
    // text is measured by, stays what it is.
    let (hi, lo) = (d[0].max(d[1]).max(d[2]), d[0].min(d[1]).min(d[2]));
    let mut g = 1.0f32;
    if hi > 255.0 - t {
        g = (255.0 - t) / hi;
    }
    if -lo * g > t {
        g = t / -lo;
    }
    d = [d[0] * g, d[1] * g, d[2] * g];
    mix([t + d[0], t + d[1], t + d[2], 0.0], milk, look.milk)
}

/// What the rim shows: the picture almost as it is, a little dimmed (dark)
/// or lifted (light) as any glass would, with some of the milk.
#[inline(always)]
fn rim(c: Rgb, look: &Look) -> Rgb {
    let (gain, lift, milk) = match look.tone {
        // Dimmer the brighter it is: a white page under half a dark bar is
        // a glow at its edge, not a white hem round it.
        Tone::Dark => (0.95 / (1.0 + luma(c) * (1.1 / 255.0)), 10.0, SMOKE),
        Tone::Light => (0.56, 110.0, PAPER4),
    };
    let c = [
        c[0] * gain + lift,
        c[1] * gain + lift,
        c[2] * gain + lift,
        0.0,
    ];
    mix(c, milk, look.milk * 0.5)
}

// -------------------------------------------------------------- geometry

struct Geo {
    /// The plate.
    pw: usize,
    ph: usize,
    /// The shape inside it.
    bl: usize,
    bt: usize,
    wi: usize,
    hi: usize,
    w: f32,
    h: f32,
    r: f32,
    room: [f32; 4],
    /// The sheen's line (162 degrees), as its rise per pixel across and
    /// down, in shares of the line's length.
    sheen_dx: f32,
    sheen_dy: f32,
}

impl Geo {
    fn of(spec: &Spec) -> Geo {
        let b = bleed_of(spec);
        let (w, h) = (spec.width as f32, spec.height as f32);
        let r = if spec.radius.is_finite() {
            spec.radius.clamp(0.0, w.min(h) / 2.0)
        } else {
            0.0
        };
        let room = |i: usize| spec.room[i].min(b[i]) as f32;
        Geo {
            pw: (spec.width + b[0] + b[2]) as usize,
            ph: (spec.height + b[1] + b[3]) as usize,
            bl: b[0] as usize,
            bt: b[1] as usize,
            wi: spec.width as usize,
            hi: spec.height as usize,
            w,
            h,
            r,
            room: [room(0), room(1), room(2), room(3)],
            sheen_dx: 0.309_017 / (w * 0.309_017 + h * 0.951_056_5),
            sheen_dy: 0.951_056_5 / (w * 0.309_017 + h * 0.951_056_5),
        }
    }

    /// Signed distance from the rounded rectangle's edge (negative inside)
    /// and the outward normal, at a point in shape coordinates.
    #[inline(always)]
    fn sdf(&self, x: f32, y: f32) -> (f32, f32, f32) {
        let (hx, hy, r) = (self.w * 0.5, self.h * 0.5, self.r);
        let (px, py) = (x - hx, y - hy);
        let (sx, sy) = (
            if px < 0.0 { -1.0 } else { 1.0 },
            if py < 0.0 { -1.0 } else { 1.0 },
        );
        let (qx, qy) = (px.abs() - (hx - r), py.abs() - (hy - r));
        if qx > 0.0 && qy > 0.0 {
            let l = (qx * qx + qy * qy).sqrt();
            (l - r, sx * qx / l, sy * qy / l)
        } else {
            let d = qx.max(qy) - r;
            // Near the diagonal of a square (or barely rounded) corner the
            // normal turns from one edge's to the other's instead of
            // switching: a switch shows as a mitre in everything that is
            // lit by the normal. Away from the diagonal, and beside a
            // rounded corner, it is the edge's own.
            let (a, b) = (-qx, -qy);
            let m = a.min(b);
            if m > 0.0 && (b - a).abs() < m {
                let wx = smooth(0.5 + 0.5 * (b - a) / m);
                let l = (wx * wx + (1.0 - wx) * (1.0 - wx)).sqrt();
                (d, sx * wx / l, sy * (1.0 - wx) / l)
            } else if qx > qy {
                (d, sx, 0.0)
            } else {
                (d, 0.0, sy)
            }
        }
    }
}

// ----------------------------------------------------------------- cells

/// A colour as four lanes (red, green, blue, spare), so the arithmetic on
/// it is one vector operation.
type Rgb = [f32; 4];

const PAPER4: Rgb = [PAPER[0] as f32, PAPER[1] as f32, PAPER[2] as f32, 0.0];
const SHADE4: Rgb = [SHADE[0], SHADE[1], SHADE[2], 0.0];
const WHITE4: Rgb = [255.0, 255.0, 255.0, 0.0];

/// a + (b - a) * t, lane by lane.
#[inline(always)]
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

const LANES: u64 = 0x0000_0FFF_0FFF_0FFF;

#[inline(always)]
fn pack(c: Rgb) -> u64 {
    let q = |v: f32| ((v * 16.0 + 0.5) as u64).min(4080);
    q(c[0]) << 32 | q(c[1]) << 16 | q(c[2])
}

/// The small pictures a plate is stretched from, covering the plate and
/// what the lens can reach beyond it.
struct Cells {
    w: usize,
    h: usize,
    /// Plate pixel (0, 0) sits this many device pixels right of and below
    /// the top-left corner of cell (0, 0).
    ox: i32,
    oy: i32,
    /// The interior, finished: tone, milk, sheen and bound applied.
    inner: Vec<Rgb>,
    /// The same as 12-bit lanes, for the fast rows.
    packed: Vec<u64>,
    /// What the rim shows (see rim), before its light and its bound.
    edge: Vec<Rgb>,
}

impl Cells {
    fn build(
        ws: &mut Workspace,
        look: &Look,
        geo: &Geo,
        behind: Option<Behind<'_>>,
    ) -> (Cells, f32) {
        let cell = CELL as i32;
        let reach = look.pull().ceil() as i32 + 2;
        let margin = match behind {
            Some(_) => blur::margin(look.sigma) as i32,
            None => 0,
        };
        // The shape's top-left, relative to the grab's. The cells cover the
        // shape and what the lens and the blur reach round it, not the
        // shadow's margin: a shadow shows nothing of what is behind.
        let (rx, ry) = match behind {
            Some(b) => (b.x - b.backdrop.x, b.y - b.backdrop.y),
            None => (0, 0),
        };
        let c0x = (rx - reach).div_euclid(cell) - 1 - margin;
        let c0y = (ry - reach).div_euclid(cell) - 1 - margin;
        let c1x = (rx + geo.wi as i32 + reach).div_euclid(cell) + 2 + margin;
        let c1y = (ry + geo.hi as i32 + reach).div_euclid(cell) + 2 + margin;
        let (w, h) = ((c1x - c0x + 1) as usize, (c1y - c0y + 1) as usize);
        // Counted from the plate's first pixel, which the margin puts left
        // of and above the shape's.
        let (ox, oy) = (
            rx - geo.bl as i32 - cell * c0x,
            ry - geo.bt as i32 - cell * c0y,
        );
        let mut cells = Cells {
            w,
            h,
            ox,
            oy,
            inner: std::mem::take(&mut ws.inner),
            packed: std::mem::take(&mut ws.packed),
            edge: std::mem::take(&mut ws.edge),
        };
        cells.inner.clear();
        cells.inner.resize(w * h, [0.0; 4]);
        let scrim = match behind {
            Some(b) => cells.live(ws, look, geo, b.backdrop, c0x, c0y),
            None => {
                cells.solid(look, geo);
                1.0
            }
        };
        cells.packed.clear();
        cells.packed.extend(cells.inner.iter().map(|&c| pack(c)));
        (cells, scrim)
    }

    /// A cell's centre in shape coordinates.
    fn centre(&self, geo: &Geo, cx: usize, cy: usize) -> (f32, f32) {
        let half = (CELL / 2) as i32;
        (
            (cx as i32 * CELL as i32 + half - self.ox - geo.bl as i32) as f32,
            (cy as i32 * CELL as i32 + half - self.oy - geo.bt as i32) as f32,
        )
    }

    /// The solid tier: plain paper, a shade lighter at the top.
    fn solid(&mut self, look: &Look, geo: &Geo) {
        const TOP: Rgb = [255.0, 249.0, 246.0, 0.0];
        for cy in 0..self.h {
            let (x0, ys) = self.centre(geo, 0, cy);
            let t = (ys / geo.h.max(1.0)).clamp(0.0, 1.0);
            let c = mix(TOP, PAPER4, t);
            let row = &mut self.inner[cy * self.w..(cy + 1) * self.w];
            for (cx, p) in row.iter_mut().enumerate() {
                let a = sheen_at(look, geo, x0 + (cx * CELL) as f32, ys);
                *p = mix(c, WHITE4, a);
            }
        }
        self.edge.clear();
        self.edge.extend_from_slice(&self.inner);
    }

    /// The live tier: saturate, blur, tone. Returns how milky it is.
    fn live(
        &mut self,
        ws: &mut Workspace,
        look: &Look,
        geo: &Geo,
        b: &Backdrop,
        c0x: i32,
        c0y: i32,
    ) -> f32 {
        let (w, h) = (self.w, self.h);
        let n = w * h;
        // Saturation first, as CSS saturate() does it: a straight line
        // through each cell's grey, so lifting before the blur gives the
        // same picture as lifting after, and is done once. Whole numbers:
        // 8.8 fixed point in, sixteenths of a level out.
        let sat = (look.sat * 256.0).round() as i32;
        let Workspace {
            raw,
            soft,
            around,
            cols,
            blur: tmp,
            ..
        } = ws;
        for p in raw.iter_mut() {
            p.clear();
            p.resize(n, 0);
        }
        cols.clear();
        cols.extend(
            (0..w).map(|cx| (c0x as isize + cx as isize).clamp(0, b.cols as isize - 1) as usize),
        );
        for cy in 0..h {
            let from = (c0y as isize + cy as isize).clamp(0, b.rows as isize - 1) as usize * b.cols;
            let row = cy * w;
            for (cx, &col) in cols.iter().enumerate() {
                let p = b.rgb[from + col];
                let (r, g, bl) = (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]));
                // Luma in 8.8, the same weights as the recipe.
                let l = 54 * r + 183 * g + 19 * bl;
                let q = |c: i32| -> u16 {
                    let v = l + ((((c << 8) - l) * sat) >> 8);
                    (v.clamp(0, 255 << 8) >> 4) as u16
                };
                raw[0][row + cx] = q(r);
                raw[1][row + cx] = q(g);
                raw[2][row + cx] = q(bl);
            }
        }
        // Only the rows of cells the shape and its lens can reach are read
        // below; the rows the blur's margin added above and under them
        // feed the blur and are not stretched back.
        let reach = look.pull() + CELL as f32;
        let read = {
            let ys = |cy: usize| self.centre(geo, 0, cy).1;
            let first = (0..h).find(|&cy| ys(cy) >= -reach).unwrap_or(h);
            let last = (0..h)
                .rfind(|&cy| ys(cy) <= geo.h + reach)
                .map_or(0, |cy| cy + 1);
            first..last.max(first)
        };
        for (p, from) in soft.iter_mut().zip(raw.iter()) {
            p.clear();
            p.extend_from_slice(from);
            blur::soften_rows(p, w, h, look.sigma, read.clone(), tmp);
        }
        around.clear();
        if look.lift > 0.0 {
            // In the same weights as luma().
            around.extend((0..n).map(|i| {
                let [r, g, b] = [0, 1, 2].map(|c| u32::from(soft[c][i]));
                ((54 * r + 183 * g + 19 * b) >> 8) as u16
            }));
            blur::soften_rows(around, w, h, look.sigma * WIDE, read.clone(), tmp);
        }
        let (raw, soft, around) = (&*raw, &*soft, &*around);
        const SIXTEENTH: f32 = 1.0 / 16.0;
        let at = |planes: &[Vec<u16>; 3], i: usize| -> Rgb {
            [
                f32::from(planes[0][i]) * SIXTEENTH,
                f32::from(planes[1][i]) * SIXTEENTH,
                f32::from(planes[2][i]) * SIXTEENTH,
                0.0,
            ]
        };
        // What the rim shows is nearly sharp: each cell with a little of
        // its eight neighbours, so a hard edge behind the glass comes out
        // soft, not stepped.
        let clear = |i: usize, cx: usize, cy: usize| -> Rgb {
            let (l, r) = (i - usize::from(cx > 0), i + usize::from(cx + 1 < w));
            let (up, dn) = (if cy > 0 { w } else { 0 }, if cy + 1 < h { w } else { 0 });
            let mut out = [0.0f32; 4];
            for (o, p) in out.iter_mut().zip(raw) {
                let v = |i: usize| u32::from(p[i]);
                let sum = 36 * v(i)
                    + 6 * (v(l) + v(r) + v(i - up) + v(i + dn))
                    + v(l - up)
                    + v(r - up)
                    + v(l + dn)
                    + v(r + dn);
                *o = sum as f32 * (1.0 / 1024.0);
            }
            out
        };

        // Which cells are ever read: the interior's are those under the
        // shape (and one beyond, for the stretch); the rim's are those the
        // lens can reach from the band.
        let pad = CELL as f32 * 1.5;
        let deep = look.band + pad;

        let q = look.clarity;
        let table = light_table();
        // The rim shows the desktop's own colour, not the lifted one: the
        // lift is for the interior. At the rim it turned a blue window into
        // a royal-blue line.
        let unlift = 1.0 / look.sat;
        let mut edge = std::mem::take(&mut self.edge);
        edge.clear();
        edge.resize(n, [0.0f32; 4]);
        for cy in 0..h {
            let (x0, ys) = self.centre(geo, 0, cy);
            if ys < -reach || ys > geo.h + reach {
                continue;
            }
            let row_in = ys >= -pad && ys <= geo.h + pad;
            let row_deep = ys >= deep && ys <= geo.h - deep;
            for cx in 0..w {
                let xs = x0 + (cx * CELL) as f32;
                if xs < -reach || xs > geo.w + reach {
                    continue;
                }
                let i = cy * w + cx;
                let s = at(soft, i);
                if !(row_deep && xs >= deep && xs <= geo.w - deep) {
                    let sharp = clear(i, cx, cy);
                    let e = mix(s, sharp, q);
                    let y = luma(e);
                    let own = [
                        y + (e[0] - y) * unlift,
                        y + (e[1] - y) * unlift,
                        y + (e[2] - y) * unlift,
                        0.0,
                    ];
                    edge[i] = rim(own, look);
                }
                if row_in && xs >= -pad && xs <= geo.w + pad {
                    let mut s = s;
                    if look.lift > 0.0 {
                        let y = luma(s);
                        // Small differences only: past a few levels it
                        // levels off, or a white window would have a black
                        // hem. Never under black either.
                        let d = y - f32::from(around[i]) * SIXTEENTH;
                        let up = (look.lift * d / (1.0 + d.abs() * 0.1)).max(-y);
                        s = [s[0] + up, s[1] + up, s[2] + up, 0.0];
                    }
                    let c = mix(pane(s, look), WHITE4, sheen_at(look, geo, xs, ys));
                    self.inner[i] = hold(c, look, table, 0.0);
                }
            }
        }
        self.edge = edge;
        look.milk
    }

    /// A picture's colour at a point given in plate pixels.
    #[inline(always)]
    fn sample(&self, img: &[Rgb], fx: f32, fy: f32) -> Rgb {
        let inv = 1.0 / CELL as f32;
        let u = ((self.ox as f32 + fx) * inv - 0.5).clamp(0.0, (self.w - 1) as f32);
        let v = ((self.oy as f32 + fy) * inv - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (u as usize, v as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (tx, ty) = (u - x0 as f32, v - y0 as f32);
        let top = mix(img[y0 * self.w + x0], img[y0 * self.w + x1], tx);
        let bot = mix(img[y1 * self.w + x0], img[y1 * self.w + x1], tx);
        mix(top, bot, ty)
    }

    /// One column of a picture at a height given in plate pixels.
    fn column(&self, img: &[Rgb], cx: usize, fy: f32) -> Rgb {
        let v = ((self.oy as f32 + fy) / CELL as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let y0 = v as usize;
        let y1 = (y0 + 1).min(self.h - 1);
        mix(img[y0 * self.w + cx], img[y1 * self.w + cx], v - y0 as f32)
    }
}

/// The specular sheen: white from the top-left, gone by 30% of the way
/// along a 162 degree line.
#[inline(always)]
fn sheen_at(look: &Look, geo: &Geo, xs: f32, ys: f32) -> f32 {
    let g = (xs - geo.w * 0.5) * geo.sheen_dx + (ys - geo.h * 0.5) * geo.sheen_dy + 0.5;
    look.sheen * (1.0 - g * (1.0 / 0.3)).clamp(0.0, 1.0)
}

// --------------------------------------------------------------- painter

/// 4 x 4 ordered dither, in sixteenths of a level: smooth ramps keep their
/// slope instead of stepping.
const DITHER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

#[inline(always)]
fn dither(i: usize, j: usize) -> u8 {
    DITHER[(j & 3) << 2 | (i & 3)]
}

#[inline(always)]
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How much of a blurred edge covers a point: the Gaussian's tail, by how
/// many sigmas outside the edge the point is (negative: inside). Half at
/// the edge itself. A table, since the shadow asks four times a pixel.
const COVER_N: usize = 256;
const COVER_SPAN: f32 = 4.0;

fn cover_table() -> &'static [f32; COVER_N + 1] {
    const N: usize = COVER_N;
    const SPAN: f32 = COVER_SPAN;
    static TABLE: OnceLock<[f32; N + 1]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0.0f32; N + 1];
        for (i, v) in t.iter_mut().enumerate() {
            let z = (i as f32 / N as f32 * 2.0 - 1.0) * SPAN;
            let x = z / std::f32::consts::SQRT_2;
            let a = x.abs();
            // Abramowitz and Stegun 7.1.27, good to 5e-4.
            let p = 1.0 + a * (0.278_393 + a * (0.230_389 + a * (0.000_972 + a * 0.078_108)));
            let erfc = 1.0 / (p * p * p * p);
            *v = if x >= 0.0 {
                0.5 * erfc
            } else {
                1.0 - 0.5 * erfc
            };
        }
        // The ends are exact, so far inside is fully covered and far
        // outside not at all.
        t[0] = 1.0;
        t[N] = 0.0;
        t
    })
}

#[inline(always)]
fn covered(table: &[f32; COVER_N + 1], z: f32) -> f32 {
    const HALF: f32 = 0.5 * COVER_N as f32;
    let u = (z * (HALF / COVER_SPAN) + HALF).clamp(0.0, COVER_N as f32 - 0.001);
    let i = u as usize;
    table[i] + (table[i + 1] - table[i]) * (u - i as f32)
}

struct Painter {
    opaque: bool,
    light: &'static [f32; 257],
    look: Look,
    geo: Geo,
    cells: Cells,
    inv: Inv,
    /// How much of the shadow a column and a row keep: it is gone before
    /// the edge of what can be seen, so nothing is cut.
    fade_x: Vec<f32>,
    fade_y: Vec<f32>,
    cover: &'static [f32; COVER_N + 1],
    /// The shadow's left half is its right half, turned: worked out once.
    mirror: bool,
}

/// Reciprocals the per-pixel paths would otherwise divide by.
struct Inv {
    band: f32,
    text: f32,
    spec: f32,
    key: f32,
    bounce: f32,
}

impl Inv {
    fn of(look: &Look, g: &Geo) -> Inv {
        Inv {
            band: 1.0 / look.band,
            text: 1.0 / look.text,
            spec: 1.0 / look.spec_w,
            // How far from its corner each light reaches: a corner's worth
            // of a window, however large the window is.
            key: 1.0 / (260.0 * look.scale).min(1.1 * g.w.max(g.h)),
            bounce: 1.0 / (160.0 * look.scale).min(0.7 * g.w.max(g.h)),
        }
    }
}

impl Painter {
    fn new(spec: &Spec, look: Look, geo: Geo, cells: Cells, ws: &mut Workspace) -> Painter {
        let f = 1.0 / (look.scale * FEATHER);
        let fade = |mut v: Vec<f32>, n: usize, lead: usize, len: f32, before: f32, after: f32| {
            v.clear();
            v.extend((0..n).map(|i| {
                let p = i as f32 + 0.5 - lead as f32;
                smooth((p + before) * f) * smooth((len + after - p) * f)
            }));
            v
        };
        let (fx, fy) = (
            std::mem::take(&mut ws.fade_x),
            std::mem::take(&mut ws.fade_y),
        );
        Painter {
            opaque: spec.opaque,
            light: light_table(),
            inv: Inv::of(&look, &geo),
            fade_x: fade(fx, geo.pw, geo.bl, geo.w, geo.room[0], geo.room[2]),
            fade_y: fade(fy, geo.ph, geo.bt, geo.h, geo.room[1], geo.room[3]),
            cover: cover_table(),
            mirror: !spec.opaque
                && geo.pw - geo.bl - geo.wi == geo.bl
                && geo.room[0] == geo.room[2],
            look,
            geo,
            cells,
        }
    }

    /// The buffers go back to the workspace for the next plate.
    fn give_back(self, ws: &mut Workspace) {
        ws.inner = self.cells.inner;
        ws.packed = self.cells.packed;
        ws.edge = self.cells.edge;
        ws.fade_x = self.fade_x;
        ws.fade_y = self.fade_y;
    }

    fn paint(&self, out: &mut [u8], cells: &mut Vec<u64>, keys: &mut Vec<u64>) {
        let g = &self.geo;
        let (w, band) = (g.wi, self.look.band);
        let bandc = band.ceil() as usize;
        // Left of this, and right of its mirror, a pixel may be nearer a
        // corner or a side than the top or bottom edge.
        // (Twice the band: that far the normal of a square corner is still
        // turning, see `Geo::sdf`.)
        let x0 = g.r.max(2.0 * band).ceil() as usize;
        let straight = if 2 * x0 < w { (x0, w - x0) } else { (0, 0) };
        let middle = if 2 * bandc < w {
            (bandc, w - bandc)
        } else {
            (0, 0)
        };
        cells.clear();
        cells.resize(self.cells.w, 0);
        // Two rows of the side bands (see `side_rows`), and which rows of
        // cells they were worked out at.
        keys.clear();
        keys.resize(4 * bandc, 0);
        let mut held = (i32::MIN, i32::MIN);
        for j in 0..g.ph {
            let row = &mut out[j * g.pw * 4..(j + 1) * g.pw * 4];
            let y_in = j as isize - g.bt as isize;
            if y_in < 0 || y_in >= g.hi as isize {
                self.margin_row(j, row, straight);
                continue;
            }
            let yc = y_in as f32 + 0.5;
            let depth = yc.min(g.h - yc);
            let ((f0, f1), banded) = if depth < band {
                (straight, true)
            } else if depth < x0 as f32 {
                // Beside a corner the interior starts where the band ends,
                // which is sooner than the corner's own width.
                let qy = (yc - g.h * 0.5).abs() - (g.h * 0.5 - g.r);
                let f0 = if qy <= 0.0 {
                    bandc
                } else {
                    let rr = g.r - band;
                    let s = rr * rr - qy * qy;
                    if s <= 0.0 {
                        x0
                    } else {
                        ((g.r - s.sqrt()).ceil() as usize + 1).clamp(bandc, x0)
                    }
                };
                (if 2 * f0 < w { (f0, w - f0) } else { (0, 0) }, false)
            } else {
                (middle, false)
            };
            let (i0, i1) = (g.bl + f0, g.bl + f1);
            // A cell clear of where a corner still turns the normal, both
            // side edges are straight: their bands come from two rows
            // worked out a cell apart, not from every pixel.
            let keyed = !banded && i1 > i0 && depth >= (x0 + CELL) as f32;
            let (b0, b1) = if keyed { (g.bl, g.bl + w) } else { (i0, i1) };
            // Beside the shape there is only shadow, the same both sides.
            let side = if self.mirror { g.bl } else { 0 };
            for i in 0..side {
                self.put_pair(i, j, row);
            }
            for i in side..b0 {
                self.put(i, j, &mut row[i * 4..i * 4 + 4]);
            }
            if keyed {
                self.side_rows(j, keys, &mut held, row);
            }
            if i1 > i0 {
                let lo = ((2 * (self.cells.ox + i0 as i32) - 3) >> 3) as usize;
                let hi = ((2 * (self.cells.ox + i1 as i32 - 1) - 3) >> 3) as usize + 1;
                if banded {
                    self.band_cells(j, yc, depth, &mut cells[lo..=hi], lo);
                } else {
                    self.inner_cells(j, &mut cells[lo..=hi], lo);
                }
                self.stretch(cells, j, i0, i1, row);
            }
            for i in b1..g.pw - side {
                self.put(i, j, &mut row[i * 4..i * 4 + 4]);
            }
        }
    }

    /// The left and right bands of row j, where both edges are straight.
    /// Up and down such an edge the band changes only as the picture
    /// behind and the light do, which is slowly: it is worked out in full
    /// at the height of each row of cells (`side_keys`) and a pixel row is
    /// the two nearest of those, weighed as the interior's rows are. That
    /// is a quarter of the work, and the sides were most of a tall
    /// plate's.
    fn side_rows(&self, j: usize, keys: &mut [u64], held: &mut (i32, i32), row: &mut [u8]) {
        let g = &self.geo;
        let half = keys.len() / 2;
        let n = half / 2;
        let c = 2 * (self.cells.oy + j as i32) - 3;
        let (r, wv) = (c >> 3, (c & 7) as u64);
        if *held != (r, r + 1) {
            if held.1 == r {
                keys.copy_within(half.., 0);
            } else {
                self.side_keys(r, &mut keys[..half]);
            }
            self.side_keys(r + 1, &mut keys[half..]);
            *held = (r, r + 1);
        }
        let (a, b) = keys.split_at(half);
        let right = g.bl + g.wi - n;
        for k in 0..n {
            let v = ((a[k] * (8 - wv) + b[k] * wv) >> 3) & LANES;
            let i = g.bl + k;
            write_lanes(&mut row[i * 4..i * 4 + 4], v, dither(i, j));
            let v = ((a[n + k] * (8 - wv) + b[n + k] * wv) >> 3) & LANES;
            let i = right + k;
            write_lanes(&mut row[i * 4..i * 4 + 4], v, dither(i, j));
        }
    }

    /// Both side bands at the height of the centres of cell row `r`: the
    /// left band's pixels from the edge inwards, then the right band's
    /// from its inner end out to the edge.
    fn side_keys(&self, r: i32, out: &mut [u64]) {
        let g = &self.geo;
        let n = out.len() / 2;
        let fy = (CELL as i32 * r + (CELL / 2) as i32 - self.cells.oy) as f32;
        let y = fy - g.bt as f32;
        let bl = g.bl as f32;
        for k in 0..n {
            let depth = k as f32 + 0.5;
            out[k] = pack(self.inside(bl + depth, fy, depth, y, depth, -1.0, 0.0));
            let (depth, x) = (n as f32 - depth, g.w - (n as f32 - depth));
            out[n + k] = pack(self.inside(bl + x, fy, x, y, depth, 1.0, 0.0));
        }
    }

    /// A row above or below the shape: shadow only. Between the corners it
    /// changes with the height alone, so it is worked out once.
    fn margin_row(&self, j: usize, row: &mut [u8], straight: (usize, usize)) {
        let g = &self.geo;
        let (i0, i1) = (g.bl + straight.0, g.bl + straight.1);
        // The fade towards the window's edge reaches in from the sides.
        let fade = (self.look.scale * FEATHER).ceil() as usize;
        let (i0, i1) = if i1 > i0 + 2 * fade {
            (i0 + fade, i1 - fade)
        } else {
            (0, 0)
        };
        if self.mirror {
            let half = if i1 > i0 { i0 } else { g.pw.div_ceil(2) };
            for i in 0..half {
                self.put_pair(i, j, row);
            }
        } else {
            for i in 0..i0 {
                self.put(i, j, &mut row[i * 4..i * 4 + 4]);
            }
        }
        if i1 > i0 {
            // One value, in the four phases the dither gives it.
            let c = self.pixel(i0, j);
            let mut quad = [0u8; 16];
            for (n, px) in quad.chunks_exact_mut(4).enumerate() {
                store(px, c, dither(i0 + n, j));
            }
            for (n, px) in row[i0 * 4..i1 * 4].chunks_exact_mut(4).enumerate() {
                let at = (n & 3) * 4;
                px.copy_from_slice(&quad[at..at + 4]);
            }
        }
        if !self.mirror {
            for i in i1..g.pw {
                self.put(i, j, &mut row[i * 4..i * 4 + 4]);
            }
        }
    }

    /// A row of the interior, as cells: the finished picture at this
    /// height.
    fn inner_cells(&self, j: usize, out: &mut [u64], lo: usize) {
        let c = 2 * (self.cells.oy + j as i32) - 3;
        let (r, wv) = ((c >> 3) as usize, (c & 7) as u64);
        let w = self.cells.w;
        let a = &self.cells.packed[r * w + lo..r * w + lo + out.len()];
        let b = &self.cells.packed[(r + 1) * w + lo..(r + 1) * w + lo + out.len()];
        for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
            *o = ((a * (8 - wv) + b * wv) >> 3) & LANES;
        }
    }

    /// A row of the top or bottom band, as cells: along a straight edge
    /// the lens, the scrim and the light change only with the depth.
    fn band_cells(&self, j: usize, yc: f32, depth: f32, out: &mut [u64], lo: usize) {
        let g = &self.geo;
        let ny = if yc < g.h * 0.5 { -1.0 } else { 1.0 };
        let t = 1.0 - depth * self.inv.band;
        let fy = j as f32 + 0.5;
        let off = self.look.lens * smooth(t);
        let (x0, _) = self.cells.centre(g, lo, 0);
        for (n, o) in out.iter_mut().enumerate() {
            let cx = lo + n;
            let xs = x0 + (n * CELL) as f32;
            let inner = self.cells.column(&self.cells.inner, cx, fy);
            let edge = self.split(off, |o| {
                self.cells.column(&self.cells.edge, cx, fy + ny * o)
            });
            *o = pack(self.surface(inner, edge, depth, t, 0.0, ny, xs, yc));
        }
    }

    /// Stretches a row of cells over plate pixels i0..i1 of row j.
    fn stretch(&self, cells: &[u64], j: usize, i0: usize, i1: usize, row: &mut [u8]) {
        let ox = self.cells.ox;
        let one = |i: usize, px: &mut [u8]| {
            let c = 2 * (ox + i as i32) - 3;
            let (at, wh) = ((c >> 3) as usize, (c & 7) as u64);
            let v = ((cells[at] * (8 - wh) + cells[at + 1] * wh) >> 3) & LANES;
            write_lanes(px, v, dither(i, j));
        };
        // A pixel's weights repeat every four pixels (one cell), so the
        // body of the row runs a cell pair at a time with fixed weights.
        let head = (i0..i1)
            .find(|&i| (2 * (ox + i as i32) - 3) & 7 == 1)
            .unwrap_or(i1);
        for i in i0..head {
            one(i, &mut row[i * 4..i * 4 + 4]);
        }
        let pairs = (i1 - head) / 4;
        let tail = head + pairs * 4;
        if pairs > 0 {
            let first = ((2 * (ox + head as i32) - 3) >> 3) as usize;
            let d = [
                dither(head, j),
                dither(head + 1, j),
                dither(head + 2, j),
                dither(head + 3, j),
            ];
            let from = &cells[first..first + pairs + 1];
            let to = row[head * 4..tail * 4].chunks_exact_mut(16);
            for (pair, px) in from.windows(2).zip(to) {
                let (a, b) = (pair[0], pair[1]);
                write_lanes(&mut px[0..4], ((a * 7 + b) >> 3) & LANES, d[0]);
                write_lanes(&mut px[4..8], ((a * 5 + b * 3) >> 3) & LANES, d[1]);
                write_lanes(&mut px[8..12], ((a * 3 + b * 5) >> 3) & LANES, d[2]);
                write_lanes(&mut px[12..16], ((a + b * 7) >> 3) & LANES, d[3]);
            }
        }
        for i in tail..i1 {
            one(i, &mut row[i * 4..i * 4 + 4]);
        }
    }

    #[inline(always)]
    fn put(&self, i: usize, j: usize, px: &mut [u8]) {
        store(px, self.pixel(i, j), dither(i, j));
    }

    /// A shadow pixel and the one facing it across the plate.
    #[inline(always)]
    fn put_pair(&self, i: usize, j: usize, row: &mut [u8]) {
        let c = self.pixel(i, j);
        let m = self.geo.pw - 1 - i;
        store(&mut row[i * 4..i * 4 + 4], c, dither(i, j));
        store(&mut row[m * 4..m * 4 + 4], c, dither(m, j));
    }

    /// One pixel the long way: premultiplied colour (0..255) and alpha
    /// (0..1).
    fn pixel(&self, i: usize, j: usize) -> [f32; 4] {
        let g = &self.geo;
        let (fx, fy) = (i as f32 + 0.5, j as f32 + 0.5);
        let (x, y) = (fx - g.bl as f32, fy - g.bt as f32);
        let (d, nx, ny) = g.sdf(x, y);
        if self.opaque {
            let c = self.inside(fx, fy, x, y, (-d).max(0.0), nx, ny);
            return [c[0], c[1], c[2], 1.0];
        }
        if d >= 0.5 {
            let a = self.shadow(i, j, d, ny);
            return [SHADE[0] * a, SHADE[1] * a, SHADE[2] * a, a];
        }
        let c = self.inside(fx, fy, x, y, (-d).max(0.0), nx, ny);
        let cover = (0.5 - d).min(1.0);
        if cover >= 1.0 {
            return [c[0], c[1], c[2], 1.0];
        }
        // The edge pixel: glass over the shadow that shows past it.
        let a = self.shadow(i, j, d, ny) * (1.0 - cover);
        [
            c[0] * cover + SHADE[0] * a,
            c[1] * cover + SHADE[1] * a,
            c[2] * cover + SHADE[2] * a,
            cover + a,
        ]
    }

    /// The glass at a point inside the shape.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn inside(&self, fx: f32, fy: f32, x: f32, y: f32, depth: f32, nx: f32, ny: f32) -> Rgb {
        let inner = self.cells.sample(&self.cells.inner, fx, fy);
        if depth >= self.look.band {
            return inner;
        }
        let t = 1.0 - depth * self.inv.band;
        // The lens: nothing at the band's inner edge, the full push at the
        // rim, along the outward normal. The push levels off over the last
        // pixels, so what they show is moved but not squeezed: a bar behind
        // the edge is still a bar in the rim.
        let off = self.look.lens * smooth(t);
        let edge = self.split(off, |o| {
            self.cells
                .sample(&self.cells.edge, fx + nx * o, fy + ny * o)
        });
        self.surface(inner, edge, depth, t, nx, ny, x, y)
    }

    /// The bent picture at a push, blue bent a little further than red as
    /// glass does it. at samples the picture at a push.
    #[inline(always)]
    fn split(&self, off: f32, at: impl Fn(f32) -> Rgb) -> Rgb {
        let apart = off * self.look.prism;
        // Under a third of a pixel apart nobody can tell.
        if apart < 0.33 {
            return at(off);
        }
        let (near, far) = (at(off - apart), at(off + apart));
        [near[0], 0.5 * (near[1] + far[1]), far[2], 0.0]
    }

    /// The band's colour from its two samples: the clear, bent rim
    /// feathered into the pane, then the light on it.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn surface(
        &self,
        inner: Rgb,
        edge: Rgb,
        depth: f32,
        t: f32,
        nx: f32,
        ny: f32,
        xs: f32,
        ys: f32,
    ) -> Rgb {
        let (lk, inv) = (&self.look, &self.inv);
        let w = smooth(t);
        // How squarely the edge faces the light (top, a little left): 1
        // towards it, -1 away.
        let facing = -(nx * 0.38 + ny * 0.92);
        let c = mix(inner, edge, w * lk.clear);
        let c = mix(c, WHITE4, w * (lk.glow + lk.wash * facing.max(0.0)));
        let c = mix(c, SHADE4, w * t * lk.deep * (-facing).max(0.0));
        // The light on the rim falls off over several pixels: a shine on a
        // rounded edge, never a line along it.
        let f = (1.0 - depth * inv.spec).max(0.0);
        let c = if f > 0.0 {
            mix(c, WHITE4, f * f * self.shine(nx * ny, xs, ys))
        } else {
            c
        };
        let slack = (1.0 - depth * inv.text).max(0.0);
        hold(c, lk, self.light, slack * slack)
    }

    /// The one light on the rim: strongest at the top-left corner, a
    /// bounce at the bottom-right one, nothing between, so it never closes
    /// into an outline.
    #[inline(always)]
    ///
    /// `turn` is the product of the normal's two parts: half on the
    /// diagonal of those two corners, nothing along a straight side, which
    /// gets a third of the light its place would.
    fn shine(&self, turn: f32, xs: f32, ys: f32) -> f32 {
        let (g, lk, inv) = (&self.geo, &self.look, &self.inv);
        let key = (1.0 - (xs * xs + ys * ys).sqrt() * inv.key).max(0.0);
        let (bx, by) = (g.w - xs, g.h - ys);
        let bounce = (1.0 - (bx * bx + by * by).sqrt() * inv.bounce).max(0.0);
        let round = 0.3 + 1.4 * turn.max(0.0);
        (round * (lk.key * key * key + lk.bounce * bounce * bounce)).min(1.0)
    }

    /// The shadow's alpha at a point d outside the shape, where the
    /// outward normal's vertical part is ny. Each layer is the shape moved
    /// down and shrunk a little; to first order that moves its edge by the
    /// offset along the normal, which is exact on straight edges and close
    /// on corners, and needs no second distance.
    #[inline(always)]
    fn shadow(&self, i: usize, j: usize, d: f32, ny: f32) -> f32 {
        let fade = self.fade_x[i] * self.fade_y[j];
        if fade <= 0.0 {
            return 0.0;
        }
        let mut keep = 1.0f32;
        for l in &self.look.shadow {
            let z = (d - ny * l.dy - l.spread) * l.inv_sigma;
            // The tight layers are gone a few pixels out.
            if z < COVER_SPAN {
                keep *= 1.0 - l.alpha * covered(self.cover, z);
            }
        }
        (1.0 - keep) * fade
    }
}

/// One opaque pixel from 12-bit lanes, dithered down to 8 bits.
#[inline(always)]
fn write_lanes(px: &mut [u8], v: u64, d: u8) {
    let v = v + u64::from(d) * 0x0000_0001_0001_0001;
    px[0] = (v >> 36) as u8;
    px[1] = (v >> 20) as u8;
    px[2] = (v >> 4) as u8;
    px[3] = 255;
}

/// The shadow fades over this many logical pixels before the edge of its
/// room.
const FEATHER: f32 = 8.0;

/// Writes one premultiplied pixel, dithered.
#[inline(always)]
fn store(px: &mut [u8], c: [f32; 4], d: u8) {
    let q = |v: f32| -> u32 { (((v.max(0.0) * 16.0 + 0.5) as u32).min(4080) + u32::from(d)) >> 4 };
    if c[3] >= 1.0 {
        px[0] = q(c[0]) as u8;
        px[1] = q(c[1]) as u8;
        px[2] = q(c[2]) as u8;
        px[3] = 255;
    } else if c[3] <= 0.0 {
        px.fill(0);
    } else {
        let a = q(c[3] * 255.0).min(255);
        px[0] = q(c[0]).min(a) as u8;
        px[1] = q(c[1]).min(a) as u8;
        px[2] = q(c[2]).min(a) as u8;
        px[3] = a as u8;
    }
}
