//! Pictures to look at: plates laid over two pretend desktops and written
//! as PNGs. Nothing is asserted about the look; a person (or the agent that
//! tunes the numbers in plate.rs) opens the files.
//!
//! They go to the shared build folder on the development PC when it exists,
//! else to the temp folder; AEVAL_GLASS_SHOTS names another place.

use std::path::PathBuf;

use aeval_glass::{render, Backdrop, Behind, Kind, Spec, Tone};

// ------------------------------------------------------------------- png

fn crc32(bytes: &[u8], mut crc: u32) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(data, crc32(kind, 0xFFFF_FFFF)) ^ 0xFFFF_FFFF;
    out.extend_from_slice(&crc.to_be_bytes());
}

/// An RGB PNG with stored (uncompressed) deflate blocks: no dependency, and
/// these files are small.
fn png(width: usize, height: usize, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for row in rgb.chunks_exact(width * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + u32::from(v)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&(b << 16 | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut head = Vec::new();
    head.extend_from_slice(&(width as u32).to_be_bytes());
    head.extend_from_slice(&(height as u32).to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

// ---------------------------------------------------------------- canvas

#[derive(Clone)]
struct Canvas {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

impl Canvas {
    fn new(w: usize, h: usize, c: [u8; 3]) -> Canvas {
        let mut rgb = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            rgb.extend_from_slice(&c);
        }
        Canvas { w, h, rgb }
    }

    fn put(&mut self, x: i32, y: i32, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = (y as usize * self.w + x as usize) * 3;
            self.rgb[i..i + 3].copy_from_slice(&c);
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: [u8; 3]) {
        for py in y.round() as i32..(y + h).round() as i32 {
            for px in x.round() as i32..(x + w).round() as i32 {
                self.put(px, py, c);
            }
        }
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 3]) {
        for py in (cy - r) as i32..=(cy + r) as i32 {
            for px in (cx - r) as i32..=(cx + r) as i32 {
                let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
                if dx * dx + dy * dy <= r * r {
                    self.put(px, py, c);
                }
            }
        }
    }

    /// Top-to-bottom gradient over the whole canvas.
    fn wash(&mut self, top: [u8; 3], bottom: [u8; 3]) {
        for y in 0..self.h {
            let t = y as f32 / (self.h - 1).max(1) as f32;
            let c = [0, 1, 2].map(|i| {
                (f32::from(top[i]) + (f32::from(bottom[i]) - f32::from(top[i])) * t).round() as u8
            });
            for x in 0..self.w {
                self.put(x as i32, y as i32, c);
            }
        }
    }

    /// Diagonal stripes inside a rectangle.
    fn stripes(&mut self, x: f32, y: f32, w: f32, h: f32, step: f32, a: [u8; 3], b: [u8; 3]) {
        for py in y.round() as i32..(y + h).round() as i32 {
            for px in x.round() as i32..(x + w).round() as i32 {
                let v = ((px as f32 + py as f32) / step).floor() as i32;
                self.put(px, py, if v % 2 == 0 { a } else { b });
            }
        }
    }

    /// Lines of little blocks, the way text looks from a distance.
    #[allow(clippy::too_many_arguments)]
    fn words(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        lines: usize,
        size: f32,
        c: [u8; 3],
        rng: &mut Rng,
    ) {
        for line in 0..lines {
            let ly = y + line as f32 * size * 1.9;
            let mut lx = x;
            let end = x + w * (0.55 + (rng.next() % 45) as f32 / 100.0);
            while lx < end {
                let word = size * (1.0 + (rng.next() % 6) as f32);
                self.rect(lx, ly, word.min(end - lx), size, c);
                lx += word + size * 0.8;
            }
        }
    }

    fn rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in self.rgb.chunks_exact(3) {
            out.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        out
    }

    /// A premultiplied plate over the canvas, its top-left at (x, y).
    fn lay(&mut self, plate: &aeval_glass::Plate, x: i32, y: i32) {
        for py in 0..plate.height as i32 {
            for px in 0..plate.width as i32 {
                let (tx, ty) = (x + px, y + py);
                if tx < 0 || ty < 0 || tx as usize >= self.w || ty as usize >= self.h {
                    continue;
                }
                let s = (py as usize * plate.width as usize + px as usize) * 4;
                let d = (ty as usize * self.w + tx as usize) * 3;
                let keep = 255 - u32::from(plate.rgba[s + 3]);
                for ch in 0..3 {
                    let under = u32::from(self.rgb[d + ch]) * keep;
                    self.rgb[d + ch] =
                        (u32::from(plate.rgba[s + ch]) + (under + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    fn crop(&self, x: usize, y: usize, w: usize, h: usize, zoom: usize) -> Canvas {
        let mut out = Canvas::new(w * zoom, h * zoom, [0, 0, 0]);
        for oy in 0..h * zoom {
            for ox in 0..w * zoom {
                let (sx, sy) = (
                    (x + ox / zoom).min(self.w - 1),
                    (y + oy / zoom).min(self.h - 1),
                );
                let s = (sy * self.w + sx) * 3;
                let d = (oy * out.w + ox) * 3;
                out.rgb[d..d + 3].copy_from_slice(&self.rgb[s..s + 3]);
            }
        }
        out
    }

    fn save(&self, dir: &std::path::Path, name: &str) {
        std::fs::write(dir.join(name), png(self.w, self.h, &self.rgb)).expect("write the picture");
    }
}

// -------------------------------------------------------------- desktops

/// The logical size of both desktops.
const DESK: (f32, f32) = (960.0, 640.0);

/// Bright and colourful: a sky, hard-edged colour, stripes, a document with
/// text, a photo-like disc. Sharp shapes cross every surface's edge so the
/// bending at the rim can be seen.
fn bright(s: f32) -> Canvas {
    let mut c = Canvas::new((DESK.0 * s) as usize, (DESK.1 * s) as usize, [0, 0, 0]);
    let mut rng = Rng(0x1234_5677);
    c.wash([86, 164, 255], [255, 196, 140]);
    c.disc(790.0 * s, 110.0 * s, 86.0 * s, [255, 226, 96]);
    c.rect(0.0, 430.0 * s, 960.0 * s, 210.0 * s, [44, 150, 96]);
    c.stripes(
        0.0,
        520.0 * s,
        420.0 * s,
        120.0 * s,
        14.0 * s,
        [36, 120, 80],
        [230, 240, 120],
    );
    // A document window with a title bar and text.
    c.rect(40.0 * s, 60.0 * s, 380.0 * s, 330.0 * s, [255, 255, 255]);
    c.rect(40.0 * s, 60.0 * s, 380.0 * s, 26.0 * s, [44, 62, 92]);
    c.words(
        58.0 * s,
        104.0 * s,
        344.0 * s,
        16,
        7.0 * s,
        [30, 30, 36],
        &mut rng,
    );
    // Hard colour.
    c.rect(450.0 * s, 210.0 * s, 150.0 * s, 150.0 * s, [232, 54, 72]);
    c.rect(560.0 * s, 290.0 * s, 170.0 * s, 170.0 * s, [40, 76, 220]);
    c.disc(690.0 * s, 250.0 * s, 54.0 * s, [255, 120, 20]);
    c.stripes(
        760.0 * s,
        300.0 * s,
        200.0 * s,
        240.0 * s,
        10.0 * s,
        [20, 20, 24],
        [250, 250, 250],
    );
    // A second window: a dark sidebar and coloured rows.
    c.rect(470.0 * s, 20.0 * s, 250.0 * s, 150.0 * s, [248, 248, 252]);
    c.rect(470.0 * s, 20.0 * s, 70.0 * s, 150.0 * s, [58, 44, 110]);
    for i in 0..6 {
        let col = [[232, 54, 72], [40, 160, 220], [250, 180, 40]][i % 3];
        c.rect(
            552.0 * s,
            (34.0 + i as f32 * 22.0) * s,
            150.0 * s,
            10.0 * s,
            col,
        );
    }
    c.words(
        60.0 * s,
        470.0 * s,
        300.0 * s,
        3,
        9.0 * s,
        [255, 255, 255],
        &mut rng,
    );
    c
}

/// Dark: an editor with coloured code, a terminal, one bright window.
fn dark(s: f32) -> Canvas {
    let mut c = Canvas::new((DESK.0 * s) as usize, (DESK.1 * s) as usize, [0, 0, 0]);
    let mut rng = Rng(0x0BAD_5EED);
    c.wash([14, 16, 26], [32, 22, 44]);
    c.rect(20.0 * s, 20.0 * s, 560.0 * s, 600.0 * s, [26, 28, 40]);
    c.rect(20.0 * s, 20.0 * s, 560.0 * s, 28.0 * s, [40, 42, 60]);
    c.rect(20.0 * s, 48.0 * s, 130.0 * s, 572.0 * s, [20, 22, 32]);
    let ink = [
        [198, 160, 246],
        [138, 220, 170],
        [240, 200, 120],
        [130, 170, 255],
        [238, 110, 130],
    ];
    for line in 0..34 {
        let col = ink[(rng.next() % 5) as usize];
        let indent = (rng.next() % 4) as f32 * 18.0;
        c.words(
            (166.0 + indent) * s,
            (62.0 + line as f32 * 16.0) * s,
            360.0 * s,
            1,
            6.0 * s,
            col,
            &mut rng,
        );
    }
    c.words(
        32.0 * s,
        62.0 * s,
        100.0 * s,
        20,
        6.0 * s,
        [110, 116, 140],
        &mut rng,
    );
    // One bright window, so a surface can sit half on dark and half on light.
    c.rect(610.0 * s, 60.0 * s, 330.0 * s, 250.0 * s, [244, 244, 248]);
    c.rect(610.0 * s, 60.0 * s, 330.0 * s, 24.0 * s, [200, 204, 214]);
    c.words(
        628.0 * s,
        100.0 * s,
        290.0 * s,
        9,
        7.0 * s,
        [40, 40, 48],
        &mut rng,
    );
    // A terminal with neon.
    c.rect(610.0 * s, 340.0 * s, 330.0 * s, 280.0 * s, [8, 8, 12]);
    c.words(
        624.0 * s,
        356.0 * s,
        300.0 * s,
        12,
        6.0 * s,
        [80, 250, 150],
        &mut rng,
    );
    c.disc(500.0 * s, 520.0 * s, 46.0 * s, [255, 70, 150]);
    c.rect(200.0 * s, 560.0 * s, 240.0 * s, 8.0 * s, [0, 190, 255]);
    c
}

/// Mid-tone: a teal to violet wallpaper with soft hills, a grey app window
/// with a toolbar, a chart, and a photo. Nothing here is near white or
/// near black, which is where most real desktops sit.
fn mid(s: f32) -> Canvas {
    let mut c = Canvas::new((DESK.0 * s) as usize, (DESK.1 * s) as usize, [0, 0, 0]);
    let mut rng = Rng(0x00A1_1CE5);
    c.wash([52, 128, 142], [112, 84, 150]);
    c.disc(180.0 * s, 700.0 * s, 300.0 * s, [70, 110, 96]);
    c.disc(700.0 * s, 760.0 * s, 330.0 * s, [128, 96, 70]);
    // An app window in mid grey, with a toolbar and a list.
    c.rect(60.0 * s, 50.0 * s, 420.0 * s, 300.0 * s, [150, 154, 162]);
    c.rect(60.0 * s, 50.0 * s, 420.0 * s, 30.0 * s, [108, 114, 128]);
    c.rect(60.0 * s, 80.0 * s, 110.0 * s, 270.0 * s, [128, 132, 142]);
    c.words(
        186.0 * s,
        100.0 * s,
        270.0 * s,
        12,
        7.0 * s,
        [70, 74, 86],
        &mut rng,
    );
    // A chart: bars of hard colour on a mid panel.
    c.rect(520.0 * s, 70.0 * s, 380.0 * s, 230.0 * s, [170, 160, 150]);
    for i in 0..7 {
        let col = [[200, 70, 70], [60, 100, 190], [210, 160, 50]][i % 3];
        let h = 60.0 + ((i * 37) % 110) as f32;
        c.rect(
            (544.0 + i as f32 * 50.0) * s,
            (280.0 - h) * s,
            32.0 * s,
            h * s,
            col,
        );
    }
    // A photo: warm and cool blobs.
    c.rect(560.0 * s, 340.0 * s, 340.0 * s, 240.0 * s, [96, 120, 150]);
    c.disc(650.0 * s, 470.0 * s, 70.0 * s, [190, 130, 90]);
    c.disc(800.0 * s, 420.0 * s, 50.0 * s, [90, 150, 130]);
    c.words(
        80.0 * s,
        420.0 * s,
        380.0 * s,
        6,
        8.0 * s,
        [200, 210, 214],
        &mut rng,
    );
    c
}

// ---------------------------------------------------------------- scenes

struct Surface {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    kind: Kind,
    k: f32,
    opaque: bool,
    /// Lines of pretend text to lay on it.
    lines: usize,
}

/// Lays the surfaces over a desktop, each with a little ink on it so the
/// reading contrast can be judged with the eyes too. `live` false gives
/// the solid tier.
fn compose(desk: &Canvas, s: f32, surfaces: &[Surface], live: bool) -> Canvas {
    let back = Backdrop::from_rgba(&desk.rgba(), desk.w, desk.h, 0, 0);
    let mut out = desk.clone();
    let mut rng = Rng(0x00C0_FFEE);
    for f in surfaces {
        let px = |v: f32| (v * s).round();
        let bleed = if f.opaque { 0 } else { px(24.0) as u32 };
        let spec = Spec {
            width: px(f.w) as u32,
            height: px(f.h) as u32,
            radius: f.radius * s,
            kind: f.kind,
            tone: Tone::Light,
            opaque: f.opaque,
            bleed: [bleed; 4],
            room: [bleed; 4],
            k: f.k,
            scale: s,
        };
        let (x, y) = (px(f.x) as i32, px(f.y) as i32);
        // As the app decides it: from what is behind this surface.
        let (sum, cells) = back.brightness(x, y, spec.width, spec.height);
        let tone = if live {
            Tone::Light.next(sum as f32 / cells.max(1) as f32)
        } else {
            Tone::Light
        };
        let spec = Spec { tone, ..spec };
        let ink = tone.colours();
        let behind = Behind {
            backdrop: &back,
            x,
            y,
        };
        let plate = render(&spec, live.then_some(behind));
        out.lay(&plate, x - bleed as i32, y - bleed as i32);
        if f.lines > 0 {
            let pad = 18.0f32.max(f.radius * 0.6);
            let size = 7.0 * s;
            let top = if f.lines == 1 {
                (f.h * s - size) / 2.0
            } else {
                pad * s
            };
            out.words(
                x as f32 + pad * s,
                y as f32 + top,
                (f.w - 2.0 * pad) * s,
                f.lines.min(1),
                size,
                ink.ink,
                &mut rng,
            );
            if f.lines > 1 {
                out.words(
                    x as f32 + pad * s,
                    y as f32 + top + size * 1.9,
                    (f.w - 2.0 * pad) * s,
                    f.lines - 1,
                    size,
                    if f.lines > 4 { ink.ink } else { ink.label_3 },
                    &mut rng,
                );
            }
        }
    }
    out
}

const KS: [f32; 3] = [0.25, 0.75, 1.0];

/// Bars, cards, a pill and an orb at the three amounts.
fn thin_scene() -> Vec<Surface> {
    let mut v = Vec::new();
    for (i, k) in KS.into_iter().enumerate() {
        let i = i as f32;
        v.push(Surface {
            x: 190.0,
            y: 36.0 + i * 96.0,
            w: 560.0,
            h: 56.0,
            radius: 28.0,
            kind: Kind::Thin,
            k,
            opaque: false,
            lines: 1,
        });
        v.push(Surface {
            x: 40.0 + i * 300.0,
            y: 340.0,
            w: 264.0,
            h: 150.0,
            radius: 16.0,
            kind: Kind::Thin,
            k,
            opaque: false,
            lines: 4,
        });
        v.push(Surface {
            x: 60.0 + i * 300.0,
            y: 540.0,
            w: 168.0,
            h: 44.0,
            radius: 22.0,
            kind: Kind::Thin,
            k,
            opaque: false,
            lines: 1,
        });
        v.push(Surface {
            x: 250.0 + i * 300.0,
            y: 540.0,
            w: 44.0,
            h: 44.0,
            radius: 22.0,
            kind: Kind::Thin,
            k,
            opaque: false,
            lines: 0,
        });
    }
    v
}

/// Reading sheets at the three amounts: shaped on top, opaque (a DWM
/// window's client area) below.
fn thick_scene() -> Vec<Surface> {
    let mut v = Vec::new();
    for (i, k) in KS.into_iter().enumerate() {
        let i = i as f32;
        v.push(Surface {
            x: 30.0 + i * 310.0,
            y: 30.0,
            w: 280.0,
            h: 360.0,
            radius: 28.0,
            kind: Kind::Thick,
            k,
            opaque: false,
            lines: 14,
        });
        v.push(Surface {
            x: 30.0 + i * 310.0,
            y: 430.0,
            w: 280.0,
            h: 180.0,
            radius: 0.0,
            kind: Kind::Thick,
            k,
            opaque: true,
            lines: 7,
        });
    }
    v
}

/// Every stop of the Glass slider but None, left to right.
const STOPS: [f32; 4] = [0.25, 0.5, 0.75, 1.0];

/// A bar, a card, a pill and an orb at each stop.
fn thin_stops() -> Vec<Surface> {
    let mut v = Vec::new();
    for (i, k) in STOPS.into_iter().enumerate() {
        let x = 22.0 + i as f32 * 234.0;
        let thin = |y: f32, w: f32, h: f32, radius: f32, lines: usize| Surface {
            x,
            y,
            w,
            h,
            radius,
            kind: Kind::Thin,
            k,
            opaque: false,
            lines,
        };
        v.push(thin(60.0, 214.0, 56.0, 28.0, 1));
        v.push(thin(190.0, 214.0, 150.0, 16.0, 4));
        v.push(thin(420.0, 150.0, 44.0, 22.0, 1));
        v.push(Surface {
            x: x + 166.0,
            ..thin(420.0, 44.0, 44.0, 22.0, 0)
        });
        v.push(thin(520.0, 214.0, 76.0, 20.0, 2));
    }
    v
}

/// A shaped reading sheet and an opaque window's client area at each stop.
fn thick_stops() -> Vec<Surface> {
    let mut v = Vec::new();
    for (i, k) in STOPS.into_iter().enumerate() {
        let x = 22.0 + i as f32 * 234.0;
        v.push(Surface {
            x,
            y: 30.0,
            w: 214.0,
            h: 330.0,
            radius: 28.0,
            kind: Kind::Thick,
            k,
            opaque: false,
            lines: 12,
        });
        v.push(Surface {
            x,
            y: 400.0,
            w: 214.0,
            h: 210.0,
            radius: 8.0,
            kind: Kind::Thick,
            k,
            opaque: true,
            lines: 8,
        });
    }
    v
}

fn folder() -> PathBuf {
    if let Some(dir) = std::env::var_os("AEVAL_GLASS_SHOTS") {
        return PathBuf::from(dir);
    }
    let shared = PathBuf::from("C:/ct/native");
    if shared.is_dir() {
        shared.join("shots").join("glass")
    } else {
        std::env::temp_dir().join("aeval-glass-shots")
    }
}

#[test]
fn pictures() {
    let dir = folder();
    std::fs::create_dir_all(&dir).expect("make the picture folder");
    for (tag, s) in [("x100", 1.0f32), ("x150", 1.5)] {
        for (name, desk) in [("bright", bright(s)), ("dark", dark(s))] {
            let thin = compose(&desk, s, &thin_scene(), true);
            thin.save(&dir, &format!("{name}-thin-{tag}.png"));
            let thick = compose(&desk, s, &thick_scene(), true);
            thick.save(&dir, &format!("{name}-thick-{tag}.png"));
            // Close-ups, four times: the middle bar's two ends, a card's
            // corner, the pill and the orb.
            let z = |v: f32| (v * s) as usize;
            let (cw, ch) = (z(150.0), z(100.0));
            thin.crop(z(170.0), z(116.0), cw, ch, 4)
                .save(&dir, &format!("{name}-zoom-bar-left-{tag}.png"));
            thin.crop(z(620.0), z(116.0), cw, ch, 4)
                .save(&dir, &format!("{name}-zoom-bar-right-{tag}.png"));
            thin.crop(z(620.0), z(212.0), cw, ch, 4)
                .save(&dir, &format!("{name}-zoom-bar-full-right-{tag}.png"));
            thin.crop(z(320.0), z(320.0), cw, ch, 4)
                .save(&dir, &format!("{name}-zoom-card-{tag}.png"));
            thin.crop(z(340.0), z(520.0), z(240.0), z(84.0), 4)
                .save(&dir, &format!("{name}-zoom-pill-{tag}.png"));
            thick
                .crop(z(320.0), z(10.0), cw, ch, 4)
                .save(&dir, &format!("{name}-zoom-sheet-{tag}.png"));
        }
    }
    // Every stop over a bright, a mid-tone and a dark desktop, with
    // close-ups of the Liquid column: a bar's end, a card's lower corner,
    // a sheet's top corner and an opaque window's lower corner.
    for (tag, s) in [("x100", 1.0f32), ("x150", 1.5)] {
        for (name, desk) in [("bright", bright(s)), ("mid", mid(s)), ("dark", dark(s))] {
            let thin = compose(&desk, s, &thin_stops(), true);
            thin.save(&dir, &format!("stops-{name}-thin-{tag}.png"));
            let thick = compose(&desk, s, &thick_stops(), true);
            thick.save(&dir, &format!("stops-{name}-thick-{tag}.png"));
            let z = |v: f32| (v * s) as usize;
            let (cw, ch) = (z(150.0), z(100.0));
            thin.crop(z(470.0), z(40.0), cw, ch, 4)
                .save(&dir, &format!("stops-{name}-zoom-bar-{tag}.png"));
            thin.crop(z(470.0), z(270.0), cw, ch, 4)
                .save(&dir, &format!("stops-{name}-zoom-card-{tag}.png"));
            thick
                .crop(z(470.0), z(10.0), cw, ch, 4)
                .save(&dir, &format!("stops-{name}-zoom-sheet-{tag}.png"));
            thick
                .crop(z(470.0), z(530.0), cw, ch, 4)
                .save(&dir, &format!("stops-{name}-zoom-window-{tag}.png"));
        }
    }
    let desk = bright(1.0);
    compose(&desk, 1.0, &thin_scene(), false).save(&dir, "solid-thin-x100.png");
    compose(&desk, 1.0, &thick_scene(), false).save(&dir, "solid-thick-x100.png");
    println!("pictures in {}", dir.display());
}
