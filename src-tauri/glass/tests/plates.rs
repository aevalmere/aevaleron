//! The plate's promises: its mask, the contrast under text, sameness from
//! run to run, and how long it takes.

use std::time::Instant;

use aeval_glass::{
    plate_size, render, render_plain_into, render_with, text_inset, wcag, Backdrop, Behind, Kind,
    Plain, Plate, Spec, Tone, Workspace,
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

    /// An editor in its dark theme: lines of code 20 px apart, each indented
    /// and as long as code lines are, a few of them empty.
    pub fn code(w: usize, h: usize) -> Desk {
        let mut d = Desk::flat(w, h, [30, 30, 30]);
        let inks = [
            [212, 212, 212],
            [106, 153, 85],
            [86, 156, 214],
            [206, 145, 120],
        ];
        for (n, top) in (4..h.saturating_sub(12)).step_by(20).enumerate() {
            if n % 7 == 5 {
                continue;
            }
            let from = 12 + 32 * [0, 1, 1, 2, 3, 2, 1, 0][n % 8];
            let to = (from + 90 + (n * 137) % 330).min(w);
            for x in from..to {
                // Letters 8 px wide with strokes about 1.5 px thick, and a
                // space every so often.
                if (x / 8) % 6 == 5 {
                    continue;
                }
                for y in top..top + 11 {
                    let stroke = x % 8 == 1 || x % 8 == 5 || ((y - top) % 5 == 0 && x % 8 < 6);
                    if stroke {
                        d.rgba[(y * w + x) * 4..][..3].copy_from_slice(&inks[(n + x / 96) % 4]);
                    }
                }
            }
        }
        d
    }

    /// Black and white bars, each `wide` pixels, upright or lying.
    pub fn bars(w: usize, h: usize, wide: usize, upright: bool) -> Desk {
        let mut d = Desk::flat(w, h, [255, 255, 255]);
        for y in 0..h {
            for x in 0..w {
                if (if upright { x } else { y } / wide) % 2 == 0 {
                    d.rgba[(y * w + x) * 4..][..3].copy_from_slice(&[0, 0, 0]);
                }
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
        tone: Tone::Light,
        opaque: false,
        bleed: [b; 4],
        room: [b; 4],
        k,
        scale,
    }
}

/// The spec in the tone the app would give it here: the mean of what is
/// behind the shape decides.
fn toned(s: Spec, b: Behind<'_>) -> Spec {
    let (sum, cells) = b.backdrop.brightness(b.x, b.y, s.width, s.height);
    Spec {
        tone: s.tone.next(sum as f32 / cells.max(1) as f32),
        ..s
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

/// The other colours words are set in straight on glass (Theme.label-2 and
/// Theme.danger), then the washes a page lays over glass under a hovered,
/// pressed or chosen control (Theme.fill-1..4 and accent-wash) as colour and
/// alpha. The first two washes also carry the faint labels.
type Words = ([u8; 3], [u8; 3], [([u8; 3], u8); 5]);

fn words(tone: Tone) -> Words {
    match tone {
        Tone::Light => (
            [52, 64, 75],
            [110, 42, 52],
            [
                ([142, 74, 82], 0x0A),
                ([142, 74, 82], 0x12),
                ([142, 74, 82], 0x1C),
                ([142, 74, 82], 0x2B),
                ([88, 108, 125], 0x1F),
            ],
        ),
        Tone::Dark => (
            [220, 227, 235],
            [255, 205, 209],
            [
                ([247, 243, 234], 0x0D),
                ([247, 243, 234], 0x14),
                ([247, 243, 234], 0x24),
                ([247, 243, 234], 0x33),
                ([169, 198, 228], 0x2E),
            ],
        ),
    }
}

/// Every pixel far enough in for text carries every text colour of the
/// plate's tone at 4.5:1, on bare glass and on the quiet washes, and the ink
/// on every wash.
fn check_contrast(name: &str, tone: Tone, s: &Spec, p: &Plate) {
    // The layout rule is 12 px from an edge, so that is where the check
    // starts, whatever the engine says its band is.
    let inset = 12.0 * s.scale;
    assert!(
        text_inset(s) <= inset,
        "{name}: text is only safe from {} px",
        text_inset(s)
    );
    let (bl, bt) = if s.opaque {
        (0, 0)
    } else {
        (s.bleed[0], s.bleed[1])
    };
    let (label_2, danger, washes) = words(tone);
    let ink = wcag::rgb(tone.colours().ink);
    let faint = [
        ("label-3", wcag::rgb(tone.colours().label_3)),
        ("label-2", wcag::rgb(label_2)),
        ("danger", wcag::rgb(danger)),
    ];
    // Only the lightest and the darkest pixel of the text area can be the
    // worst for a wash of any colour, but hue counts too: look at all.
    let mut worst: Vec<(String, f32)> = Vec::new();
    let mut note = |what: &str, r: f32| match worst.iter_mut().find(|(n, _)| n == what) {
        Some((_, w)) => *w = w.min(r),
        None => worst.push((what.into(), r)),
    };
    let mut seen = std::collections::HashSet::new();
    let mut checked = 0u32;
    for y in 0..s.height {
        for x in 0..s.width {
            if depth(s, x, y) < inset {
                continue;
            }
            let [r, g, b, a] = px(p, bl + x, bt + y);
            assert_eq!(a, 255, "{name}: a hole at {x},{y}");
            checked += 1;
            if !seen.insert([r, g, b]) {
                continue;
            }
            let c = [f32::from(r), f32::from(g), f32::from(b)];
            note("ink", wcag::ratio(ink, c));
            for (n, f) in faint {
                note(n, wcag::ratio(f, c));
            }
            for (i, (wash, alpha)) in washes.into_iter().enumerate() {
                let a = f32::from(alpha) / 255.0;
                let under = [0, 1, 2].map(|i| c[i] + (f32::from(wash[i]) - c[i]) * a);
                note("ink on a wash", wcag::ratio(ink, under));
                if i < 2 {
                    for (_, f) in faint {
                        note("a faint label on a quiet wash", wcag::ratio(f, under));
                    }
                }
            }
        }
    }
    assert!(checked > 1000, "{name}: only {checked} pixels to check");
    for (what, r) in worst {
        assert!(r >= 4.5, "{name}: {what} only reaches {r:.2}:1");
    }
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
                    // Either tone over anything: the tone is held for a
                    // moment, and between its two thresholds it is whatever
                    // it was.
                    for tone in [Tone::Light, Tone::Dark] {
                        let shaped = Spec {
                            tone,
                            ..spec(300, 90, 28.0 * scale, kind, k, scale)
                        };
                        let name = format!("{dname} {tone:?} {kind:?} k={k} x{scale}");
                        check_contrast(&name, tone, &shaped, &render(&shaped, Some(behind)));
                        let opaque = Spec {
                            opaque: true,
                            tone,
                            ..spec(320, 260, 12.0, kind, k, scale)
                        };
                        let name = format!("{name} opaque");
                        check_contrast(&name, tone, &opaque, &render(&opaque, Some(behind)));
                    }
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
                check_contrast(&name, Tone::Light, &s, &render(&s, None));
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
    // A royal-blue window under the lower half of a bar. The clear rim
    // shows it, bent, and it comes up over several pixels: no hard line of
    // it along the edge, and never stronger than the window itself.
    let mut desk = Desk::flat(520, 300, [250, 250, 250]);
    for y in 130..300 {
        for x in 0..520 {
            desk.rgba[(y * 520 + x) * 4..][..3].copy_from_slice(&[40, 76, 220]);
        }
    }
    let back = desk.backdrop();
    let colour =
        |c: &[u8; 4]| i32::from(c[0].max(c[1]).max(c[2])) - i32::from(c[0].min(c[1]).min(c[2]));
    for tone in [Tone::Light, Tone::Dark] {
        for scale in [1.0f32, 1.5] {
            let s = Spec {
                tone,
                ..spec(300, 60, 30.0, Kind::Thin, 1.0, scale)
            };
            let behind = Behind {
                backdrop: &back,
                x: 100,
                y: 100,
            };
            let p = render(&s, Some(behind));
            let rows = bottom_band(&s, &p);
            let mut last: Option<i32> = None;
            for (d, row) in &rows {
                let here = row.iter().map(colour).max().unwrap();
                assert!(
                    here <= 130,
                    "{tone:?} x{scale}: row {d} is {here} levels from grey"
                );
                if let Some(last) = last {
                    assert!(
                        (here - last).abs() <= 24,
                        "{tone:?} x{scale}: a streak at row {d}: {last} then {here}"
                    );
                }
                last = Some(here);
            }
        }
    }
}

#[test]
fn the_rim_is_a_slope_and_not_a_line() {
    // No surface has an outline. From the edge inwards the glass changes
    // over many pixels, on all four sides, in both tones: no step from one
    // pixel to the next, and nothing one pixel wide that stands out from
    // both its neighbours.
    for desk in [
        [12u8, 14, 22],
        [30, 30, 30],
        [128, 128, 128],
        [255, 255, 255],
    ] {
        let back = Desk::flat(520, 300, desk).backdrop();
        for (kind, opaque) in [
            (Kind::Thin, false),
            (Kind::Thick, false),
            (Kind::Thick, true),
        ] {
            for k in [0.25f32, 0.75, 1.0] {
                for scale in [1.0f32, 1.5] {
                    let behind = Behind {
                        backdrop: &back,
                        x: 100,
                        y: 100,
                    };
                    let s = Spec {
                        opaque,
                        ..spec(300, 120, 20.0 * scale, kind, k, scale)
                    };
                    let s = toned(s, behind);
                    let p = render(&s, Some(behind));
                    let b = if opaque { 0 } else { s.bleed[0] };
                    let sides: [&dyn Fn(u32) -> [u8; 4]; 4] = [
                        &|d| px(&p, b + 150, b + s.height - 1 - d),
                        &|d| px(&p, b + 150, b + d),
                        &|d| px(&p, b + d, b + 60),
                        &|d| px(&p, b + s.width - 1 - d, b + 60),
                    ];
                    for (n, side) in sides.iter().enumerate() {
                        let run: Vec<f32> = (0..30).map(|d| grey(side(d))).collect();
                        for w in run.windows(3) {
                            let name = format!(
                                "{desk:?} {:?} {kind:?} opaque={opaque} k={k} x{scale} side {n}",
                                s.tone
                            );
                            assert!((w[0] - w[1]).abs() <= 18.0, "{name}: a step, {run:?}");
                            let line = (w[1] - w[0].max(w[2])).max(w[0].min(w[2]) - w[1]);
                            assert!(line <= 3.0, "{name}: a line, {run:?}");
                        }
                    }
                }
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

/// Thin and thick, shaped and opaque.
const CASES: [(Kind, bool); 3] = [
    (Kind::Thin, false),
    (Kind::Thick, false),
    (Kind::Thick, true),
];

#[test]
fn the_glass_takes_the_light_of_the_desktop() {
    // It was one sheet of near-white paper whatever it sat on. Over a dark
    // desktop it is dark glass and over a bright one light glass, at every
    // stop of the slider.
    for (kind, opaque) in CASES {
        for k in [0.25f32, 0.5, 0.75, 1.0] {
            let inside = |c: [u8; 3]| {
                let back = Desk::flat(700, 420, c).backdrop();
                let s = Spec {
                    opaque,
                    ..spec(500, 260, 20.0, kind, k, 1.0)
                };
                let s = toned(s, at(&back));
                grey_of(mean(&s, &render(&s, Some(at(&back))), 200, 100, 100, 60))
            };
            let (night, day) = (inside([24, 26, 34]), inside([244, 244, 248]));
            assert!(
                night <= 90.0 && day >= 200.0,
                "{kind:?} opaque={opaque} k={k}: {night:.0} over dark, {day:.0} over bright"
            );
        }
    }
}

#[test]
fn a_shape_behind_very_liquid_glass_can_be_seen() {
    // Half of what is behind is a window, the other half the desktop. In
    // either tone the two halves of the glass are plainly two.
    for (tone, one, other) in [
        (Tone::Dark, [12u8, 14, 20], [235u8, 235, 240]),
        (Tone::Dark, [30, 30, 30], [180, 180, 190]),
        (Tone::Light, [250, 250, 250], [60, 64, 80]),
        (Tone::Light, [255, 255, 255], [150, 150, 160]),
    ] {
        let back = Desk::split(700, 420, 350, one, other).backdrop();
        for (kind, opaque) in CASES {
            let s = Spec {
                tone,
                opaque,
                ..spec(500, 260, 20.0, kind, 1.0, 1.0)
            };
            let p = render(&s, Some(at(&back)));
            let a = grey_of(mean(&s, &p, 40, 100, 60, 60));
            let b = grey_of(mean(&s, &p, 400, 100, 60, 60));
            let least = if kind == Kind::Thin { 25.0 } else { 20.0 };
            assert!(
                (a - b).abs() >= least,
                "{tone:?} {kind:?} opaque={opaque} {one:?} | {other:?}: {a:.0} and {b:.0}"
            );
        }
    }
}

#[test]
fn code_behind_a_reading_window_can_be_seen() {
    // Over a dark editor, at the stop the app starts at, an answer window
    // was one flat charcoal: 0.5 levels of spread across it. The lines of
    // code are soft bands now.
    let back = Desk::code(900, 760).backdrop();
    for k in [0.75f32, 1.0] {
        for scale in [1.0f32, 1.5] {
            let s = Spec {
                opaque: true,
                ..spec(420, 600, 0.0, Kind::Thick, k, scale)
            };
            let s = toned(s, at(&back));
            assert_eq!(s.tone, Tone::Dark);
            let p = render(&s, Some(at(&back)));
            // Clear of the rim, whose light is not the picture's.
            let greys: Vec<f32> = (40..s.height - 40)
                .flat_map(|y| (40..s.width - 40).map(move |x| (x, y)))
                .map(|(x, y)| grey(px(&p, x, y)))
                .collect();
            let n = greys.len() as f32;
            let mean = greys.iter().sum::<f32>() / n;
            let spread = (greys.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n).sqrt();
            println!("k={k} x{scale}: code spreads {spread:.1} round {mean:.0}");
            assert!(spread >= 4.0, "k={k} x{scale}: {spread:.1} levels");
        }
    }
}

#[test]
fn a_straight_edge_has_no_pale_border() {
    // Over a flat dark desktop the rim was a grey bevel all the way round:
    // 60 levels up at the edge and back down within 12 px. Away from the
    // lit corner the edge is now the glass's own step up and little more.
    for desk in [[12u8, 14, 22], [30, 30, 30], [46, 46, 48]] {
        let back = Desk::flat(900, 700, desk).backdrop();
        let ground = grey([desk[0], desk[1], desk[2], 255]);
        // The bar, a card, an answer window; then the orb, where the rim is
        // most of the surface.
        for (w, h, r, kind, opaque) in [
            (600u32, 56u32, 28.0f32, Kind::Thin, false),
            (380, 120, 16.0, Kind::Thin, false),
            (420, 480, 0.0, Kind::Thick, true),
            (56, 56, 28.0, Kind::Thin, false),
        ] {
            for k in [0.25f32, 0.5, 0.75, 1.0] {
                let s = Spec {
                    opaque,
                    ..spec(w, h, r, kind, k, 1.0)
                };
                let s = toned(s, at(&back));
                let p = render(&s, Some(at(&back)));
                let b = if opaque { 0 } else { s.bleed[0] };
                let sides: [(&str, &dyn Fn(u32) -> [u8; 4]); 4] = [
                    ("top", &|d| px(&p, b + w / 2, b + d)),
                    ("bottom", &|d| px(&p, b + w / 2, b + h - 1 - d)),
                    ("left", &|d| px(&p, b + d, b + h / 2)),
                    ("right", &|d| px(&p, b + w - 1 - d, b + h / 2)),
                ];
                for (name, side) in sides {
                    // The bar's ends are round: no straight side there.
                    if h == 56 && w > h && (name == "left" || name == "right") {
                        continue;
                    }
                    let run: Vec<f32> = (0..24).map(|d| grey(side(d))).collect();
                    let name = format!("{desk:?} {w}x{h} {kind:?} k={k} {name}");
                    let most = run[..12].iter().copied().fold(0.0, f32::max);
                    // Frosted is a milky pane: its step is the pane's own.
                    let pane = run[22].max(ground);
                    assert!(most - pane <= 14.0, "{name}: a pale rim, {run:?}");
                    if k >= 0.75 {
                        assert!(most - ground <= 25.0, "{name}: a border, {run:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn bars_behind_the_edge_show_in_the_rim() {
    // At the stop the app starts at. A barcode stopped dead at the tray's
    // edge: flat glass to the last pixel, then black and white. In the
    // outer few pixels the bars run on into the glass.
    for upright in [true, false] {
        for wide in [6usize, 12] {
            let back = Desk::bars(700, 420, wide, upright).backdrop();
            for tone in [Tone::Light, Tone::Dark] {
                for kind in [Kind::Thin, Kind::Thick] {
                    let s = Spec {
                        tone,
                        ..spec(500, 160, 20.0, kind, 0.75, 1.0)
                    };
                    let p = render(&s, Some(at(&back)));
                    let b = s.bleed[0];
                    // Along the edge the bars cross: the bottom one for
                    // upright bars, the right one for lying ones. The
                    // least of the swings from bar to bar.
                    let line: Vec<f32> = if upright {
                        (200..300)
                            .map(|x| grey(px(&p, b + x, b + s.height - 4)))
                            .collect()
                    } else {
                        (30..130)
                            .map(|y| grey(px(&p, b + s.width - 4, b + y)))
                            .collect()
                    };
                    let least = line
                        .windows(2 * wide)
                        .map(|w| {
                            let hi = w.iter().copied().fold(0.0f32, f32::max);
                            hi - w.iter().copied().fold(255.0f32, f32::min)
                        })
                        .fold(255.0f32, f32::min);
                    println!("{wide} px upright={upright} {tone:?} {kind:?}: {least:.0} levels");
                    let most = if wide == 6 { 12.0 } else { 25.0 };
                    assert!(
                        least >= most,
                        "{wide} px upright={upright} {tone:?} {kind:?}: {least:.0} levels"
                    );
                }
            }
        }
    }
}

#[test]
fn colour_behind_comes_through() {
    for (kind, opaque) in CASES {
        for (tint, hot, cold) in [
            ([14u8, 24, 96], 2usize, 0usize),
            ([110, 16, 24], 0, 2),
            ([232, 54, 72], 0, 2),
            ([90, 160, 250], 2, 0),
        ] {
            let back = Desk::flat(700, 420, tint).backdrop();
            // More of it the more liquid the glass is.
            let mut last = 0.0f32;
            let mut last_tone = Tone::Light;
            for k in [0.25f32, 0.5, 0.75, 1.0] {
                let s = Spec {
                    opaque,
                    ..spec(500, 260, 20.0, kind, k, 1.0)
                };
                let s = toned(s, at(&back));
                last_tone = s.tone;
                let c = mean(&s, &render(&s, Some(at(&back))), 200, 100, 100, 60);
                let got = c[hot] - c[cold];
                assert!(
                    got > last + 1.0 || k == 0.25,
                    "{kind:?} opaque={opaque} {tint:?} k={k}: {got:.0} after {last:.0}"
                );
                last = got;
            }
            // Light glass holds strong colour back, so that it stays a wash
            // behind the words and never a patch that competes with them.
            let (least, most) = match last_tone {
                Tone::Dark => (25.0, 255.0),
                Tone::Light => (12.0, 40.0),
            };
            assert!(
                last >= least && last <= most,
                "{kind:?} opaque={opaque} {tint:?}: {last:.0}"
            );
        }
    }
}

#[test]
fn the_edge_bends_what_is_behind_it() {
    // A line on the desktop crosses under the bottom edge of the glass at a
    // slant. Through flat glass it would run on straight; near the rim it
    // is found where the lens moved it.
    let mut desk = Desk::flat(700, 420, [20, 20, 24]);
    for y in 0..420usize {
        for x in 0..700usize {
            if (150 + y).abs_diff(x) < 8 {
                desk.rgba[(y * 700 + x) * 4..][..3].copy_from_slice(&[250, 250, 250]);
            }
        }
    }
    let back = desk.backdrop();
    let s = Spec {
        tone: Tone::Dark,
        ..spec(500, 160, 20.0, Kind::Thin, 1.0, 1.0)
    };
    let p = render(&s, Some(at(&back)));
    let b = s.bleed[0];
    // Where the line is brightest in a row, against where it truly is.
    let shift = |d: u32| {
        let y = s.height - 1 - d;
        let true_x = (150 + 80 + y) as i32 - 100;
        let brightest = (60..440)
            .max_by_key(|&x| {
                let row = (x - 6..=x + 6).map(|x| grey(px(&p, b + x, b + y)));
                (row.sum::<f32>() * 16.0) as i32
            })
            .unwrap();
        brightest as i32 - true_x
    };
    assert!(shift(1) >= 12, "at the rim it moved {} px", shift(1));
    assert!(shift(8) < shift(1), "{} then {}", shift(8), shift(1));
    assert!(shift(40).abs() <= 4, "past the lens it moved {}", shift(40));
}

#[test]
fn the_light_is_at_the_top_left() {
    for (tone, desk) in [(Tone::Dark, [12u8, 14, 22]), (Tone::Light, [150, 160, 175])] {
        let back = Desk::flat(700, 420, desk).backdrop();
        for (kind, opaque) in CASES {
            for k in [0.5f32, 0.75, 1.0] {
                let s = Spec {
                    tone,
                    opaque,
                    ..spec(500, 260, 20.0, kind, k, 1.0)
                };
                let p = render(&s, Some(at(&back)));
                let b = if opaque { 0 } else { s.bleed[0] };
                let lit = grey(px(&p, b + 60, b + 1));
                let far = grey(px(&p, b + 200, b + s.height - 2));
                assert!(
                    lit - far >= 6.0,
                    "{tone:?} {kind:?} opaque={opaque} k={k}: lit {lit:.0}, far {far:.0}"
                );
            }
        }
    }
}

#[test]
fn the_tone_turns_only_on_a_real_change() {
    // Up and down round the middle, by less than the gap: never a flip.
    let mut tone = Tone::Light.next(40.0);
    assert_eq!(tone, Tone::Dark);
    for v in [100.0, 128.0, 140.0, 112.0, 144.0, 126.0, 130.0] {
        tone = tone.next(v);
        assert_eq!(tone, Tone::Dark, "at {v}");
    }
    tone = tone.next(180.0);
    assert_eq!(tone, Tone::Light);
    for v in [144.0, 128.0, 111.0, 150.0, 126.0, 130.0] {
        tone = tone.next(v);
        assert_eq!(tone, Tone::Light, "at {v}");
    }
    assert_eq!(tone.next(109.0), Tone::Dark);
}

fn grey_of(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[test]
fn a_chart_is_a_wash_through_frosted_glass_and_bars_through_liquid() {
    // The note card over a report: red and blue bars 40 px wide, 70 px
    // apart, on white. The stops of the slider are told apart by this: at
    // Frosted the bars are a wash, at Very liquid they are bars, and every
    // stop between shows more of them than the one before.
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
    let mut last = 0i32;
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
        if k == 0.25 {
            assert!(steepest <= 14, "k={k}: {steepest} levels over 40 px");
        } else {
            assert!(steepest * 10 >= last * 13, "k={k}: {steepest} after {last}");
        }
        last = steepest;
    }
    assert!(
        last >= 30,
        "Very liquid shows only {last} levels of the bars"
    );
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
    // rim. The outer pixels are clear glass now and show the picture on
    // purpose, bent. What must stay is that it calms down on the way in:
    // gone by the depth where words start, and over a page of code nothing
    // that stands out as a speck of its own anywhere past the first pixels.
    let noise = Desk::noisy(520, 300, 4, 11).backdrop();
    let code = Desk::code(520, 300).backdrop();
    for kind in [Kind::Thin, Kind::Thick] {
        for (name, back, from, most) in [("noise", &noise, 10, 22.0), ("code", &code, 4, 40.0)] {
            let s = Spec {
                tone: Tone::Dark,
                ..spec(300, 60, 30.0, kind, 0.75, 1.0)
            };
            let behind = Behind {
                backdrop: back,
                x: 100,
                y: 100,
            };
            let p = render(&s, Some(behind));
            for (d, row) in bottom_band(&s, &p) {
                let (lo, hi) = row.iter().fold((255.0f32, 0.0f32), |(lo, hi), c| {
                    (lo.min(grey(*c)), hi.max(grey(*c)))
                });
                println!("{name} {kind:?} row {d}: {:.0}", hi - lo);
                if d >= from {
                    assert!(
                        hi - lo <= most,
                        "{name} {kind:?}: row {d} of the rim swings {:.0} levels",
                        hi - lo
                    );
                }
            }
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
        assert!(grey(c) <= 250.0, "{kind:?}: {c:?} is lighter than paper");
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
