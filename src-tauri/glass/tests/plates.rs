//! The plate's promises: its mask, the contrast under text, sameness from
//! run to run, and how long it takes.

use std::time::Instant;

use aeval_glass::{
    plate_size, render, render_plain_into, render_with, text_inset, wcag, Backdrop, Behind, Kind,
    Plain, Plate, Spec, Workspace, INK, LABEL_3,
};

/// A pretend screen: straight RGBA, opaque.
pub struct Desk {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Desk {
    pub fn flat(w: usize, h: usize, c: [u8; 3]) -> Desk {
        let mut rgba = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
        Desk { w, h, rgba }
    }

    /// Hard-edged blocks of every colour, black and white among them: the
    /// worst a real desktop can put behind text.
    pub fn noisy(w: usize, h: usize, block: usize, seed: u32) -> Desk {
        let mut d = Desk::flat(w, h, [0, 0, 0]);
        let mut s = seed | 1;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        for by in (0..h).step_by(block) {
            for bx in (0..w).step_by(block) {
                let v = next();
                let c = match v % 5 {
                    0 => [0, 0, 0],
                    1 => [255, 255, 255],
                    _ => [(v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8],
                };
                for y in by..(by + block).min(h) {
                    for x in bx..(bx + block).min(w) {
                        let i = (y * w + x) * 4;
                        d.rgba[i..i + 3].copy_from_slice(&c);
                    }
                }
            }
        }
        d
    }

    /// One colour left of `at`, another right of it.
    pub fn split(w: usize, h: usize, at: usize, left: [u8; 3], right: [u8; 3]) -> Desk {
        let mut d = Desk::flat(w, h, left);
        for y in 0..h {
            for x in at..w {
                d.rgba[(y * w + x) * 4..][..3].copy_from_slice(&right);
            }
        }
        d
    }

    pub fn backdrop(&self) -> Backdrop {
        Backdrop::from_rgba(&self.rgba, self.w, self.h, 0, 0)
    }
}

pub fn spec(w: u32, h: u32, radius: f32, kind: Kind, k: f32, scale: f32) -> Spec {
    let b = (20.0 * scale).round() as u32;
    Spec {
        width: w,
        height: h,
        radius,
        kind,
        opaque: false,
        bleed: [b; 4],
        room: [b; 4],
        k,
        scale,
    }
}

fn px(p: &Plate, x: u32, y: u32) -> [u8; 4] {
    let i = (y * p.width + x) as usize * 4;
    [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2], p.rgba[i + 3]]
}

#[test]
fn the_mask_is_the_shape_and_the_bleed_holds_only_shadow() {
    let desk = Desk::flat(400, 300, [255, 255, 255]);
    let back = desk.backdrop();
    for scale in [1.0f32, 1.5] {
        let s = spec(200, 80, 28.0 * scale, Kind::Thin, 0.75, scale);
        let behind = Behind {
            backdrop: &back,
            x: 100,
            y: 100,
        };
        let p = render(&s, Some(behind));
        let b = s.bleed[0];
        assert_eq!((p.width, p.height), (200 + 2 * b, 80 + 2 * b));
        // The centre is solid.
        assert_eq!(px(&p, b + 100, b + 40)[3], 255);
        // The shape's own corner pixel is outside the rounded corner: clear
        // glass there would be a square. Only shadow, so far from solid.
        let corner = px(&p, b, b);
        assert!(corner[3] < 90, "corner alpha {}", corner[3]);
        // The plate's outermost pixels are empty: nothing is cut off.
        for x in 0..p.width {
            assert_eq!(px(&p, x, 0)[3], 0, "top edge at {x}");
            assert_eq!(px(&p, x, p.height - 1)[3], 0, "bottom edge at {x}");
        }
        for y in 0..p.height {
            assert_eq!(px(&p, 0, y)[3], 0, "left edge at {y}");
            assert_eq!(px(&p, p.width - 1, y)[3], 0, "right edge at {y}");
        }
        // Everything in the bleed is shadow: dark, premultiplied, faint.
        let mut strongest = 0u8;
        for y in 0..p.height {
            for x in 0..p.width {
                let inside = x >= b && x < b + 200 && y >= b && y < b + 80;
                if inside {
                    continue;
                }
                let [r, g, bl, a] = px(&p, x, y);
                assert!(r <= a && g <= a && bl <= a, "not premultiplied at {x},{y}");
                assert!(
                    u32::from(r) * 4 <= u32::from(a) + 3,
                    "shadow is not dark at {x},{y}"
                );
                strongest = strongest.max(a);
            }
        }
        assert!(strongest > 8, "no shadow at all ({strongest})");
        assert!(strongest < 110, "the shadow is heavy ({strongest})");
        // Under the shape the shadow is stronger than above it: one light,
        // from above.
        let above = px(&p, b + 100, b - 4)[3];
        let below = px(&p, b + 100, b + 80 + 3)[3];
        assert!(below > above, "below {below} above {above}");
    }
}

#[test]
fn an_opaque_plate_has_no_mask_and_no_bleed() {
    let desk = Desk::noisy(400, 400, 24, 7);
    let back = desk.backdrop();
    let s = Spec {
        opaque: true,
        ..spec(240, 200, 12.0, Kind::Thick, 0.75, 1.5)
    };
    assert_eq!(plate_size(&s), (240, 200));
    let p = render(
        &s,
        Some(Behind {
            backdrop: &back,
            x: 60,
            y: 80,
        }),
    );
    assert_eq!((p.width, p.height), (240, 200));
    assert!(p.rgba.chunks_exact(4).all(|c| c[3] == 255));
}

#[test]
fn a_surface_with_no_room_draws_no_shadow_there() {
    let desk = Desk::flat(400, 300, [30, 40, 60]);
    let back = desk.backdrop();
    let mut s = spec(200, 60, 30.0, Kind::Thin, 0.75, 1.0);
    // The bar today: the window ends at the capsule's sides and top.
    s.room = [0, 0, 0, 20];
    let p = render(
        &s,
        Some(Behind {
            backdrop: &back,
            x: 100,
            y: 100,
        }),
    );
    let b = s.bleed[0];
    for y in 0..p.height {
        assert_eq!(px(&p, b - 1, y)[3], 0, "left of the shape at {y}");
        assert_eq!(px(&p, b + 200, y)[3], 0, "right of the shape at {y}");
    }
    for x in 0..p.width {
        assert_eq!(px(&p, x, b - 1)[3], 0, "above the shape at {x}");
    }
    assert!(
        px(&p, b + 100, b + 60 + 3)[3] > 0,
        "the shadow below is kept"
    );
}

/// How far inside the rounded shape a pixel's centre is (negative: outside).
pub fn depth(s: &Spec, x: u32, y: u32) -> f32 {
    let (w, h) = (s.width as f32, s.height as f32);
    let r = s.radius.clamp(0.0, w.min(h) / 2.0);
    let (px, py) = (x as f32 + 0.5 - w / 2.0, y as f32 + 0.5 - h / 2.0);
    let (qx, qy) = (px.abs() - (w / 2.0 - r), py.abs() - (h / 2.0 - r));
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    -(outside + qx.max(qy).min(0.0) - r)
}

/// Theme.label-2 and Theme.danger: the other two colours text is set in
/// straight on glass.
const LABEL_2: [u8; 3] = [88, 108, 125];
const DANGER: [u8; 3] = [142, 74, 82];
/// The washes a page lays over glass under a hovered, pressed or chosen
/// control (Theme.fill-1..4 and accent-wash): colour and alpha.
const WASHES: [([u8; 3], u8); 5] = [
    ([142, 74, 82], 0x0A),
    ([142, 74, 82], 0x12),
    ([142, 74, 82], 0x1C),
    ([142, 74, 82], 0x2B),
    ([88, 108, 125], 0x1F),
];

/// Every pixel far enough in for text carries every text colour used on
/// bare glass at 4.5:1, and the ink on every wash.
fn check_contrast(name: &str, s: &Spec, p: &Plate) {
    // The layout rule is 12 px from an edge, so that is where the check
    // starts, whatever the engine says its band is.
    let inset = 12.0 * s.scale;
    assert!(
        text_inset(s) <= inset,
        "{name}: the clear band ({}) reaches past 12 px",
        text_inset(s)
    );
    let (bl, bt) = if s.opaque {
        (0, 0)
    } else {
        (s.bleed[0], s.bleed[1])
    };
    let (ink, label) = (wcag::rgb(INK), wcag::rgb(LABEL_3));
    let (label_2, danger) = (wcag::rgb(LABEL_2), wcag::rgb(DANGER));
    let mut worst = (99.0f32, 99.0f32);
    let mut worst_2 = 99.0f32;
    let mut worst_other = 99.0f32;
    let mut worst_wash = 99.0f32;
    let mut checked = 0u32;
    for y in 0..s.height {
        for x in 0..s.width {
            if depth(s, x, y) < inset {
                continue;
            }
            let [r, g, b, a] = px(p, bl + x, bt + y);
            assert_eq!(a, 255, "{name}: a hole at {x},{y}");
            let c = [f32::from(r), f32::from(g), f32::from(b)];
            worst.0 = worst.0.min(wcag::ratio(ink, c));
            worst.1 = worst.1.min(wcag::ratio(label, c));
            worst_2 = worst_2.min(wcag::ratio(label_2, c));
            worst_other = worst_other.min(wcag::ratio(danger, c));
            for (wash, alpha) in WASHES {
                let a = f32::from(alpha) / 255.0;
                let under = [0, 1, 2].map(|i| c[i] + (f32::from(wash[i]) - c[i]) * a);
                worst_wash = worst_wash.min(wcag::ratio(ink, under));
            }
            checked += 1;
        }
    }
    assert!(checked > 1000, "{name}: only {checked} pixels to check");
    assert!(worst.0 >= 4.5, "{name}: ink only reaches {:.2}:1", worst.0);
    assert!(
        worst.1 >= 4.5,
        "{name}: label-3 only reaches {:.2}:1",
        worst.1
    );
    assert!(
        worst_2 >= 4.5,
        "{name}: label-2 only reaches {worst_2:.2}:1"
    );
    assert!(
        worst_other >= 4.5,
        "{name}: danger only reaches {worst_other:.2}:1"
    );
    assert!(
        worst_wash >= 4.5,
        "{name}: ink on a wash only reaches {worst_wash:.2}:1"
    );
}

#[test]
fn text_reads_over_anything() {
    let desks = [
        ("black", Desk::flat(520, 420, [0, 0, 0])),
        ("white", Desk::flat(520, 420, [255, 255, 255])),
        ("noise-4", Desk::noisy(520, 420, 4, 11)),
        ("noise-16", Desk::noisy(520, 420, 16, 23)),
        ("noise-64", Desk::noisy(520, 420, 64, 5)),
        // The mid-tones and the dark colours, where the glass now carries
        // the most of what is behind it.
        ("grey", Desk::flat(520, 420, [128, 128, 128])),
        ("navy", Desk::flat(520, 420, [14, 24, 96])),
        ("red", Desk::flat(520, 420, [200, 30, 40])),
        ("teal", Desk::flat(520, 420, [52, 128, 142])),
        (
            "split",
            Desk::split(520, 420, 240, [6, 6, 10], [255, 255, 255]),
        ),
    ];
    for (dname, desk) in &desks {
        let back = desk.backdrop();
        for kind in [Kind::Thin, Kind::Thick] {
            for k in [0.25f32, 0.5, 0.75, 1.0] {
                for scale in [1.0f32, 1.25, 1.5, 1.75] {
                    let behind = Behind {
                        backdrop: &back,
                        x: 90,
                        y: 70,
                    };
                    let shaped = spec(300, 90, 28.0 * scale, kind, k, scale);
                    let name = format!("{dname} {kind:?} k={k} x{scale}");
                    check_contrast(&name, &shaped, &render(&shaped, Some(behind)));
                    let opaque = Spec {
                        opaque: true,
                        ..spec(320, 260, 12.0, kind, k, scale)
                    };
                    let name = format!("{name} opaque");
                    check_contrast(&name, &opaque, &render(&opaque, Some(behind)));
                }
            }
        }
    }
    // The solid tier too.
    for kind in [Kind::Thin, Kind::Thick] {
        for k in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            for scale in [1.0f32, 1.25, 1.5, 1.75] {
                let s = spec(300, 90, 28.0 * scale, kind, k, scale);
                let name = format!("solid {kind:?} k={k} x{scale}");
                check_contrast(&name, &s, &render(&s, None));
            }
        }
    }
}

fn grey(c: [u8; 4]) -> f32 {
    0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2])
}

/// The rows of the bottom band between the corners, as (depth from the
/// bottom edge, the row's pixels).
fn bottom_band(s: &Spec, p: &Plate) -> Vec<(u32, Vec<[u8; 4]>)> {
    let b = s.bleed[0];
    let x0 = s.radius.ceil() as u32 + 30;
    (0..text_inset(s) as u32)
        .map(|d| {
            let y = b + s.height - 1 - d;
            (d, (x0..s.width - x0).map(|x| px(p, b + x, y)).collect())
        })
        .collect()
}

#[test]
fn a_block_of_colour_behind_is_not_a_streak_on_the_rim() {
    // A royal-blue window under the lower half of a bar: the rim carried
    // it at full strength, a hard blue line along the edge.
    let mut desk = Desk::flat(520, 300, [250, 250, 250]);
    for y in 130..300 {
        for x in 0..520 {
            desk.rgba[(y * 520 + x) * 4..][..3].copy_from_slice(&[40, 76, 220]);
        }
    }
    let back = desk.backdrop();
    for scale in [1.0f32, 1.5] {
        let s = spec(300, 60, 30.0, Kind::Thin, 0.75, scale);
        let behind = Behind {
            backdrop: &back,
            x: 100,
            y: 100,
        };
        let p = render(&s, Some(behind));
        let mut most = 0u8;
        for (_, row) in bottom_band(&s, &p) {
            for c in row {
                most = most.max(c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]));
            }
        }
        assert!(most <= 48, "x{scale}: the rim is {most} levels from grey");
    }
}

#[test]
fn the_rim_has_no_lip_over_a_dark_desktop() {
    // Over black the far rim fell 64 levels and more under the interior,
    // with a 3 px shade on top: a bevel. The edge melts into the desktop
    // now, and a melt is one slope: past its first few pixels it stays
    // close to the interior, and on the way out to the edge it never turns
    // lighter again (a lip is a dark line with lighter glass outside it)
    // and never steps.
    let desk = Desk::flat(520, 300, [12, 14, 22]);
    let back = desk.backdrop();
    for (kind, opaque) in [
        (Kind::Thin, false),
        (Kind::Thick, false),
        (Kind::Thick, true),
    ] {
        for scale in [1.0f32, 1.5] {
            let s = Spec {
                opaque,
                ..spec(300, 120, 20.0 * scale, kind, 0.75, scale)
            };
            let behind = Behind {
                backdrop: &back,
                x: 100,
                y: 100,
            };
            let p = render(&s, Some(behind));
            let b = if opaque { 0 } else { s.bleed[0] };
            let inner = grey(px(&p, b + 150, b + 60));
            let melt = (4.0 * scale).ceil() as u32;
            // The bottom edge, from the edge inwards: the side away from
            // the light, where the bevel was.
            let column: Vec<f32> = (0..text_inset(&s) as u32)
                .map(|d| grey(px(&p, b + 150, b + s.height - 1 - d)))
                .collect();
            let lowest = column[melt as usize..]
                .iter()
                .fold(255.0f32, |lo, v| lo.min(*v));
            // An opaque window's edge is DWM's, so its melt is the
            // gentler one.
            let most = if opaque { 14.0 } else { 26.0 };
            assert!(
                inner - lowest <= most,
                "{kind:?} opaque={opaque} x{scale}: the rim drops {:.0} levels",
                inner - lowest
            );
            // An opaque window is held over its whole edge, the outermost
            // pixel too: it melts (glass_over_a_dark_desktop_is_still_glass
            // asks for 25 levels), and a much deeper slope is a frame.
            if opaque {
                let outer = column.iter().fold(255.0f32, |lo, v| lo.min(*v));
                assert!(
                    inner - outer <= 34.0,
                    "opaque x{scale}: the edge drops {:.0} levels, {column:?}",
                    inner - outer
                );
            }
            for pair in column.windows(2) {
                // (outer, the pixel inside it); two levels for the dither.
                assert!(
                    pair[0] <= pair[1] + 2.0,
                    "{kind:?} opaque={opaque} x{scale}: a lip, {column:?}"
                );
                assert!(
                    pair[1] - pair[0] <= 16.0,
                    "{kind:?} opaque={opaque} x{scale}: a step, {column:?}"
                );
            }
        }
    }
}

fn at(back: &Backdrop) -> Behind<'_> {
    Behind {
        backdrop: back,
        x: 100,
        y: 80,
    }
}

/// The mean colour of a box of the shape, in levels.
fn mean(s: &Spec, p: &Plate, x0: u32, y0: u32, w: u32, h: u32) -> [f32; 3] {
    let b = if s.opaque { 0 } else { s.bleed[0] };
    let mut sum = [0.0f32; 3];
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let c = px(p, b + x, b + y);
            for (t, v) in sum.iter_mut().zip(c) {
                *t += f32::from(v);
            }
        }
    }
    sum.map(|v| v / (w * h) as f32)
}

#[test]
fn glass_over_a_dark_desktop_is_still_glass() {
    // Over a dark desktop every surface was one flat sheet of paper: the
    // scrim and the text floor together left nothing of what was behind.
    // Thin and thick, shaped and opaque, at every stop of the slider.
    let cases = [
        (Kind::Thin, false),
        (Kind::Thick, false),
        (Kind::Thick, true),
    ];
    for (kind, opaque) in cases {
        for k in [0.25f32, 0.5, 0.75, 1.0] {
            let name = format!("{kind:?} opaque={opaque} k={k}");
            let shape = |w: u32, h: u32| Spec {
                opaque,
                ..spec(w, h, 20.0, kind, k, 1.0)
            };

            // Light and shade: a bright window behind one half of the
            // surface is a lighter half of the glass.
            let desk = Desk::split(700, 420, 350, [10, 12, 18], [250, 250, 250]);
            let back = desk.backdrop();
            let s = shape(500, 260);
            let p = render(&s, Some(at(&back)));
            let dark = grey_of(mean(&s, &p, 30, 100, 40, 60));
            let light = grey_of(mean(&s, &p, 430, 100, 40, 60));
            assert!(
                light - dark >= 2.5,
                "{name}: the bright half is {light:.1}, the dark half {dark:.1}"
            );

            // Colour: a navy desktop tints the glass towards blue, and a
            // dark red one towards red.
            // (Paper's red is already 255, so red shows as less blue.)
            for (tint, hot, cold, least) in [
                ([14u8, 24, 96], 2usize, 0usize, 8.0f32),
                ([110, 16, 24], 0, 2, 4.0),
            ] {
                let back = Desk::flat(700, 420, tint).backdrop();
                let c = mean(&s, &render(&s, Some(at(&back))), 200, 100, 100, 60);
                let paper = mean(&s, &render(&s, None), 200, 100, 100, 60);
                let (got, plain) = (c[hot] - c[cold], paper[hot] - paper[cold]);
                assert!(
                    got - plain >= least,
                    "{name}: over {tint:?} the glass is {c:?}, paper is {paper:?}"
                );
            }

            // The edge melts: its outermost pixels sit well under the
            // interior over a dark desktop, on the side away from the
            // light, and are back to it where text starts.
            let back = Desk::flat(700, 420, [12, 14, 22]).backdrop();
            let p = render(&s, Some(at(&back)));
            let b = if opaque { 0 } else { s.bleed[0] };
            let inner = grey(px(&p, b + 250, b + 130));
            let edge = grey(px(&p, b + 250, b + s.height - 1));
            assert!(
                inner - edge >= 25.0,
                "{name}: the edge is {edge:.0}, the interior {inner:.0}"
            );
            let text = grey(px(&p, b + 250, b + s.height - 13));
            assert!(
                (inner - text).abs() <= 3.0,
                "{name}: 12 px in the glass is {text:.0}, the interior {inner:.0}"
            );
            // The rim reads: the one light is on the top edge, so that
            // edge is lighter than the one away from it.
            let lit = grey(px(&p, b + 120, b));
            assert!(
                lit - edge >= 8.0,
                "{name}: the lit edge is {lit:.0}, the far edge {edge:.0}"
            );
        }
    }
}

fn grey_of(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[test]
fn a_chart_behind_a_small_card_is_a_wash_not_bars() {
    // The note card over a report: red and blue bars 40 px wide, 70 px
    // apart, on white. They showed through as bars. Along a line of text
    // the glass may drift in colour, slowly; it may not carry the bars.
    let mut desk = Desk::flat(700, 300, [255, 255, 255]);
    for (n, x0) in (60..640).step_by(70).enumerate() {
        let c = if n % 2 == 0 {
            [232, 54, 72]
        } else {
            [40, 76, 220]
        };
        for y in 60..300 {
            for x in x0..x0 + 40 {
                desk.rgba[(y * 700 + x) * 4..][..3].copy_from_slice(&c);
            }
        }
    }
    let back = desk.backdrop();
    for k in [0.25f32, 0.5, 0.75, 1.0] {
        let s = spec(380, 52, 16.0, Kind::Thin, k, 1.0);
        let p = render(
            &s,
            Some(Behind {
                backdrop: &back,
                x: 160,
                y: 110,
            }),
        );
        let b = s.bleed[0];
        // The steepest change over the width of one bar, on any channel.
        let mut steepest = 0i32;
        for x in 14..380 - 14 - 40 {
            let (a, c) = (px(&p, b + x, b + 30), px(&p, b + x + 40, b + 30));
            for ch in 0..3 {
                steepest = steepest.max((i32::from(a[ch]) - i32::from(c[ch])).abs());
            }
        }
        println!("k={k}: steepest change over a bar's width {steepest}");
        assert!(steepest <= 8, "k={k}: {steepest} levels over 40 px");
    }
}

#[test]
fn a_high_contrast_plate_is_two_colours_and_a_shape() {
    // Windows' high contrast: the person's window colour, flat, with a
    // line of their text colour at the edge. Nothing of the desktop, no
    // light, no shadow.
    let plain = Plain {
        fill: [0, 0, 0],
        line: [255, 255, 0],
    };
    for scale in [1.0f32, 1.5, 2.0] {
        let line = scale.round() as u32;
        for opaque in [false, true] {
            let s = Spec {
                opaque,
                ..spec(200, 80, 16.0 * scale, Kind::Thin, 0.75, scale)
            };
            let (pw, ph) = plate_size(&s);
            let mut rgba = vec![0x5Au8; (pw * ph * 4) as usize];
            render_plain_into(&s, &plain, &mut rgba);
            let p = Plate {
                width: pw,
                height: ph,
                rgba,
                scrim: 1.0,
            };
            let b = if opaque { 0 } else { s.bleed[0] };
            // The middle and everything past the line is the fill.
            assert_eq!(px(&p, b + 100, b + 40), [0, 0, 0, 255], "x{scale}");
            assert_eq!(px(&p, b + 100, b + line), [0, 0, 0, 255], "x{scale}");
            assert_eq!(px(&p, b + line, b + 40), [0, 0, 0, 255], "x{scale}");
            // The line runs along all four sides, a logical pixel wide.
            for d in 0..line {
                assert_eq!(px(&p, b + 100, b + d), [255, 255, 0, 255], "top {d}");
                assert_eq!(px(&p, b + 100, b + 79 - d), [255, 255, 0, 255], "bottom");
                assert_eq!(px(&p, b + d, b + 40), [255, 255, 0, 255], "left {d}");
                assert_eq!(px(&p, b + 199 - d, b + 40), [255, 255, 0, 255], "right");
            }
            // Only those two colours and their blends at the rounded
            // corners; the margin is empty.
            for y in 0..ph {
                for x in 0..pw {
                    let c = px(&p, x, y);
                    let inside = x >= b && x < b + 200 && y >= b && y < b + 80;
                    if !inside {
                        assert_eq!(c, [0; 4], "the margin at {x},{y}");
                        continue;
                    }
                    assert_eq!(c[2], 0, "blue at {x},{y}");
                    assert_eq!(c[0], c[1], "not on the line between the two at {x},{y}");
                    assert!(c[0] <= c[3], "not premultiplied at {x},{y}");
                    if opaque {
                        assert_eq!(c[3], 255, "a hole at {x},{y}");
                    }
                }
            }
            if !opaque {
                assert_eq!(px(&p, b, b)[3], 0, "the corner is cut");
            }
        }
    }
}

#[test]
fn a_kept_workspace_gives_the_same_plates() {
    // The live path renders every plate with one workspace. Whatever it
    // rendered before, the bytes are those of a fresh one.
    let desk = Desk::noisy(700, 420, 12, 99);
    let back = desk.backdrop();
    let specs = [
        spec(420, 84, 42.0, Kind::Thin, 0.75, 1.5),
        Spec {
            opaque: true,
            ..spec(320, 260, 12.0, Kind::Thick, 1.0, 1.0)
        },
        spec(60, 60, 30.0, Kind::Thin, 0.25, 1.25),
        spec(420, 84, 42.0, Kind::Thin, 0.75, 1.5),
    ];
    let mut ws = Workspace::default();
    for (n, s) in specs.iter().enumerate() {
        for live in [true, false, true] {
            let behind = live.then_some(Behind {
                backdrop: &back,
                x: 131 + n as i32 * 7,
                y: 77,
            });
            let fresh = render(s, behind);
            let mut kept = vec![0xA5u8; fresh.rgba.len()];
            let scrim = render_with(&mut ws, s, behind, &mut kept);
            assert_eq!(kept, fresh.rgba, "plate {n}, live {live}");
            assert_eq!(scrim, fresh.scrim);
        }
    }
}

#[test]
fn the_side_bands_run_smoothly_down_a_straight_edge() {
    // The bands along a straight left or right edge are worked out once
    // every four rows and stretched between. Over a desktop that changes
    // slowly, one row of such a band is the next to a level or two: no
    // step every fourth row, and none where the rows beside a corner,
    // worked out pixel by pixel, hand over.
    let mut desk = Desk::flat(700, 560, [0, 0, 0]);
    for y in 0..560 {
        for x in 0..700 {
            let c = [(40 + x / 4) as u8, (30 + y / 3) as u8, (220 - y / 4) as u8];
            desk.rgba[(y * 700 + x) * 4..][..3].copy_from_slice(&c);
        }
    }
    let back = desk.backdrop();
    for (kind, opaque, radius) in [
        (Kind::Thick, true, 0.0f32),
        (Kind::Thick, true, 12.0),
        (Kind::Thin, false, 20.0),
    ] {
        for scale in [1.0f32, 1.5] {
            let s = Spec {
                opaque,
                ..spec(260, 360, radius * scale, kind, 0.75, scale)
            };
            let p = render(
                &s,
                Some(Behind {
                    backdrop: &back,
                    x: 120,
                    y: 90,
                }),
            );
            let b = if opaque { 0 } else { s.bleed[0] };
            let band = text_inset(&s) as u32;
            // Clear of the corners and of the top and bottom bands.
            let top = (radius * scale).ceil().max(2.0 * band as f32) as u32;
            let mut rows = 0;
            for x in (0..band).chain(s.width - band..s.width) {
                for y in top + 1..s.height - top {
                    let (up, here) = (px(&p, b + x, b + y - 1), px(&p, b + x, b + y));
                    assert_eq!(here[3], 255, "a hole at {x},{y}");
                    for ch in 0..3 {
                        assert!(
                            up[ch].abs_diff(here[ch]) <= 3,
                            "{kind:?} opaque={opaque} r={radius} x{scale}: a step at {x},{y}: {up:?} then {here:?}"
                        );
                    }
                    rows += 1;
                }
            }
            assert!(rows > 2000, "only {rows} pixels looked at");
        }
    }
}

#[test]
fn text_behind_puts_no_specks_on_the_rim() {
    // White on black, as a terminal: every letter was a bright blob on the
    // rim. Along a straight edge the rim may wobble a little, no more.
    let desk = Desk::noisy(520, 300, 4, 11);
    let back = desk.backdrop();
    for kind in [Kind::Thin, Kind::Thick] {
        let s = spec(300, 60, 30.0, kind, 0.75, 1.0);
        let behind = Behind {
            backdrop: &back,
            x: 100,
            y: 100,
        };
        let p = render(&s, Some(behind));
        for (d, row) in bottom_band(&s, &p) {
            if d < 4 {
                continue;
            }
            let (lo, hi) = row.iter().fold((255.0f32, 0.0f32), |(lo, hi), c| {
                (lo.min(grey(*c)), hi.max(grey(*c)))
            });
            assert!(
                hi - lo <= 14.0,
                "{kind:?}: row {d} of the rim swings {:.0} levels",
                hi - lo
            );
        }
    }
}

#[test]
fn glass_is_never_lighter_than_paper() {
    // Over a white page a card came out near white: no edge against the
    // page. Its interior is paper now.
    let desk = Desk::flat(400, 300, [255, 255, 255]);
    let back = desk.backdrop();
    for kind in [Kind::Thin, Kind::Thick] {
        let s = spec(200, 120, 16.0, kind, 0.75, 1.0);
        let p = render(
            &s,
            Some(Behind {
                backdrop: &back,
                x: 100,
                y: 90,
            }),
        );
        let b = s.bleed[0];
        // Low on the plate, clear of the sheen at the top-left.
        let c = px(&p, b + 150, b + 90);
        assert!(grey(c) <= 248.5, "{kind:?}: {c:?} is lighter than paper");
    }
}

#[test]
fn the_same_inputs_give_the_same_bytes() {
    let desk = Desk::noisy(700, 300, 12, 99);
    let back = desk.backdrop();
    let s = spec(420, 84, 42.0, Kind::Thin, 0.75, 1.5);
    let behind = Behind {
        backdrop: &back,
        x: 131,
        y: 77,
    };
    let a = render(&s, Some(behind));
    let b = render(&s, Some(behind));
    assert_eq!(a, b);
    // And the same picture a pixel to the side is a different plate: the
    // glass follows what is behind it.
    let c = render(
        &s,
        Some(Behind {
            backdrop: &back,
            x: 151,
            y: 77,
        }),
    );
    assert_ne!(a.rgba, c.rgba);
    assert_eq!(render(&s, None), render(&s, None));
}

#[test]
fn a_grab_that_ends_early_still_fills_the_plate() {
    // The window hangs off the screen: the grab covers half the surface.
    let desk = Desk::noisy(200, 120, 8, 3);
    let back = desk.backdrop();
    let s = spec(300, 90, 20.0, Kind::Thin, 1.0, 1.0);
    let p = render(
        &s,
        Some(Behind {
            backdrop: &back,
            x: 60,
            y: 80,
        }),
    );
    let b = s.bleed[0];
    assert_eq!(px(&p, b + 290, b + 80)[3], 255);
    let empty = Backdrop::from_rgba(&[], 0, 0, 0, 0);
    let q = render(
        &s,
        Some(Behind {
            backdrop: &empty,
            x: 0,
            y: 0,
        }),
    );
    assert_eq!(q, render(&s, None), "an empty grab is the solid tier");
}

#[test]
fn timing() {
    // A bar-sized plate takes under 2 ms on an idle fast core, about 3 ms
    // on a slow core and 5 to 6 ms while the PC is busy; an answer-sized
    // one about twice that. The crate builds at opt-level 3 in every
    // profile, so the numbers printed here are the shipping ones. The
    // milliseconds swing with the load, so the assertion that catches a
    // slower painter is the ratio to the shrink, which swings with it.
    //
    // The shrink is the yardstick for which core the test landed on: the
    // PC these numbers come from has two fast cores and eight slow ones,
    // and while other builds hold the fast ones every reading here is
    // twice as long. The shrink takes 1.0 ms on a fast core and 1.6 ms or
    // more on a slow one.
    let desk = Desk::noisy(1200, 1200, 20, 42);
    let mut back = desk.backdrop();
    let mut shrink = f64::MAX;
    for _ in 0..40 {
        let t = Instant::now();
        back = desk.backdrop();
        shrink = shrink.min(t.elapsed().as_secs_f64() * 1000.0);
    }
    let t = Instant::now();
    let finger = back.fingerprint();
    let hash = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "shrink 1200x1200: {shrink:.2} ms (1.0 on a fast core), fingerprint: {hash:.3} ms ({finger:x})"
    );

    let mut bar = spec(900, 100, 50.0, Kind::Thin, 0.75, 1.5);
    bar.bleed = [0; 4];
    bar.room = [0; 4];
    let bar_shadow = spec(900, 100, 50.0, Kind::Thin, 0.75, 1.5);
    let sheet = Spec {
        opaque: true,
        ..spec(650, 900, 12.0, Kind::Thick, 0.75, 1.5)
    };
    let cases = [
        // (name, plate, ms on an idle fast core, most shrinks). Measured:
        // 1.3, 1.5 and 3.0 shrinks; the bound is twice that and a little,
        // for a reading that moved to a slow core after the yardstick.
        ("thin 900x100, no bleed", bar, 2.0, 3.0),
        ("thin 900x100 + 30 px shadow bleed", bar_shadow, 2.0, 3.5),
        ("thick 650x900 opaque", sheet, 6.0, 7.0),
    ];
    for (name, s, budget, most) in cases {
        let behind = Behind {
            backdrop: &back,
            x: 150,
            y: 140,
        };
        // As the live path renders: one workspace and one plate buffer,
        // kept from plate to plate.
        let (pw, ph) = plate_size(&s);
        let mut out = vec![0u8; pw as usize * ph as usize * 4];
        let mut ws = Workspace::default();
        let mut best = f64::MAX;
        let mut sum = 0u64;
        // The least of many: other work on the PC can only add to a
        // reading, never take from it.
        for _ in 0..240 {
            let t = Instant::now();
            render_with(&mut ws, &s, Some(behind), &mut out);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            sum = sum.wrapping_add(u64::from(out[out.len() / 2]));
        }
        let t = Instant::now();
        let solid = render(&s, None);
        let solid_ms = t.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{name}: live {best:.2} ms, {:.2} shrinks of at most {most} ({budget} ms on an idle fast core), solid {solid_ms:.2} ms [{sum} {}]",
            best / shrink,
            solid.rgba.len()
        );
        assert!(best < budget * 8.0, "{name} took {best:.2} ms");
        assert!(
            best / shrink < most,
            "{name} took {:.2} shrinks ({best:.2} ms, shrink {shrink:.2} ms)",
            best / shrink
        );
    }
}
