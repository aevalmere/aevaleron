//! The grab, a quarter the size: every later step works on this.

use crate::CELL;

/// What is behind a window, shrunk four times with a box filter. A cell is
/// the average of the 4 x 4 device pixels under it (fewer at the right and
/// bottom edges of a grab whose size is not a multiple of four).
#[derive(Clone, Debug, Default)]
pub struct Backdrop {
    /// Where the grab's top-left pixel sits on the screen, in device pixels.
    pub x: i32,
    pub y: i32,
    /// Cells across and down.
    pub cols: usize,
    pub rows: usize,
    pub(crate) rgb: Vec<[u8; 3]>,
    /// A row of sums, kept so a backdrop filled again allocates nothing.
    acc: Vec<[u32; 3]>,
}

impl PartialEq for Backdrop {
    fn eq(&self, other: &Backdrop) -> bool {
        (self.x, self.y, self.cols, self.rows) == (other.x, other.y, other.cols, other.rows)
            && self.rgb == other.rgb
    }
}

impl Eq for Backdrop {}

impl Backdrop {
    /// From a top-down BGRA grab (GDI's order), `width` x `height` device
    /// pixels, whose top-left pixel is at (`x`, `y`) on the screen.
    pub fn from_bgra(bgra: &[u8], width: usize, height: usize, x: i32, y: i32) -> Backdrop {
        let mut b = Backdrop::default();
        b.shrink(bgra, width, height, width * 4, x, y, [2, 1, 0]);
        b
    }

    /// Fills this backdrop again from a BGRA grab whose rows are `stride`
    /// bytes apart (a grab kept in a buffer wider than itself). The live
    /// loop keeps one backdrop and fills it on every look, so a look
    /// allocates nothing once it has grown.
    pub fn refill_bgra(
        &mut self,
        bgra: &[u8],
        width: usize,
        height: usize,
        stride: usize,
        x: i32,
        y: i32,
    ) {
        self.shrink(bgra, width, height, stride, x, y, [2, 1, 0]);
    }

    /// The same from RGBA (a pretend desktop in tests and screenshots).
    pub fn from_rgba(rgba: &[u8], width: usize, height: usize, x: i32, y: i32) -> Backdrop {
        let mut b = Backdrop::default();
        b.shrink(rgba, width, height, width * 4, x, y, [0, 1, 2]);
        b
    }

    /// Changes when the picture does: the live loop renders plates again
    /// only when this differs from the last grab's. The two lowest bits of
    /// each channel are left out: a change that small (video noise, a
    /// dithered gradient) cannot be seen through the blur and the scrim,
    /// and it would otherwise make every plate again on every look.
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (self.cols as u64) << 32 ^ self.rows as u64;
        for p in &self.rgb {
            let v = u64::from(p[0] >> 2) << 16 | u64::from(p[1] >> 2) << 8 | u64::from(p[2] >> 2);
            h = (h ^ v).wrapping_mul(0x0000_0100_0000_01b3);
            h ^= h >> 29;
        }
        h
    }

    /// The cell at (`cx`, `cy`); outside the grab, the nearest one inside.
    #[cfg(test)]
    pub(crate) fn cell(&self, cx: isize, cy: isize) -> [u8; 3] {
        let x = cx.clamp(0, self.cols as isize - 1) as usize;
        let y = cy.clamp(0, self.rows as isize - 1) as usize;
        self.rgb[y * self.cols + x]
    }

    /// The sum of the greys of the cells under a rect given in screen
    /// pixels, and how many cells that is: what the tone is decided from.
    /// Zero cells where the rect is off the grab.
    pub fn brightness(&self, x: i32, y: i32, width: u32, height: u32) -> (u64, u64) {
        let span = |from: i32, len: u32, cells: usize| {
            let cell = |v: i64| v.div_euclid(CELL as i64).clamp(0, cells as i64) as usize;
            let from = i64::from(from);
            cell(from)..cell(from + i64::from(len) + CELL as i64 - 1)
        };
        let xs = span(x.saturating_sub(self.x), width, self.cols);
        let ys = span(y.saturating_sub(self.y), height, self.rows);
        let mut sum = 0u64;
        for cy in ys.clone() {
            for p in &self.rgb[cy * self.cols..][xs.clone()] {
                sum += (54 * u64::from(p[0]) + 183 * u64::from(p[1]) + 19 * u64::from(p[2])) >> 8;
            }
        }
        (sum, (xs.len() * ys.len()) as u64)
    }

    pub fn is_empty(&self) -> bool {
        self.cols == 0 || self.rows == 0
    }
}

impl Backdrop {
    #[allow(clippy::too_many_arguments)]
    fn shrink(
        &mut self,
        px: &[u8],
        width: usize,
        height: usize,
        stride: usize,
        x: i32,
        y: i32,
        order: [usize; 3],
    ) {
        let stride = stride.max(width * 4).max(1);
        // The rows the buffer really holds: the last one may end at its
        // last pixel, short of a whole stride.
        let held = if width == 0 || px.len() < width * 4 {
            0
        } else {
            (px.len() - width * 4) / stride + 1
        };
        let height = height.min(held);
        let cols = width.div_ceil(CELL);
        let rows = height.div_ceil(CELL);
        (self.x, self.y) = (x, y);
        self.rgb.clear();
        if cols == 0 || rows == 0 {
            (self.cols, self.rows) = (0, 0);
            return;
        }
        (self.cols, self.rows) = (cols, rows);
        self.rgb.resize(cols * rows, [0u8; 3]);
        let full = width / CELL;
        let rest = width - full * CELL;
        let [ir, ig, ib] = order;
        let acc = &mut self.acc;
        acc.clear();
        acc.resize(cols, [0u32; 3]);
        for cy in 0..rows {
            acc.fill([0; 3]);
            let y0 = cy * CELL;
            let y1 = (y0 + CELL).min(height);
            for sy in y0..y1 {
                let row = &px[sy * stride..sy * stride + width * 4];
                for (a, quad) in acc.iter_mut().zip(row.chunks_exact(CELL * 4)) {
                    a[0] += u32::from(quad[ir])
                        + u32::from(quad[4 + ir])
                        + u32::from(quad[8 + ir])
                        + u32::from(quad[12 + ir]);
                    a[1] += u32::from(quad[ig])
                        + u32::from(quad[4 + ig])
                        + u32::from(quad[8 + ig])
                        + u32::from(quad[12 + ig]);
                    a[2] += u32::from(quad[ib])
                        + u32::from(quad[4 + ib])
                        + u32::from(quad[8 + ib])
                        + u32::from(quad[12 + ib]);
                }
                if rest > 0 {
                    let a = &mut acc[full];
                    for p in row[full * CELL * 4..].chunks_exact(4) {
                        a[0] += u32::from(p[ir]);
                        a[1] += u32::from(p[ig]);
                        a[2] += u32::from(p[ib]);
                    }
                }
            }
            let lines = (y1 - y0) as u32;
            let out = &mut self.rgb[cy * cols..(cy + 1) * cols];
            for (cx, (o, a)) in out.iter_mut().zip(acc.iter()).enumerate() {
                let n = lines * if cx < full { CELL as u32 } else { rest as u32 };
                *o = [
                    ((a[0] + n / 2) / n) as u8,
                    ((a[1] + n / 2) / n) as u8,
                    ((a[2] + n / 2) / n) as u8,
                ];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_the_average_of_its_pixels() {
        // 6 x 5: one full cell, one two pixels wide, and a second row one
        // pixel tall.
        let (w, h) = (6usize, 5usize);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                px[i] = if x < 4 { 40 } else { 200 }; // blue in BGRA
                px[i + 1] = 100;
                px[i + 2] = if y < 4 { 0 } else { 255 }; // red
                px[i + 3] = 255;
            }
        }
        let b = Backdrop::from_bgra(&px, w, h, 10, 20);
        assert_eq!((b.cols, b.rows, b.x, b.y), (2, 2, 10, 20));
        assert_eq!(b.cell(0, 0), [0, 100, 40]);
        assert_eq!(b.cell(1, 0), [0, 100, 200]);
        assert_eq!(b.cell(0, 1), [255, 100, 40]);
        // Outside the grab: the nearest cell.
        assert_eq!(b.cell(-3, 9), [255, 100, 40]);
    }

    #[test]
    fn a_backdrop_filled_again_from_a_wider_buffer_is_the_same_backdrop() {
        // The live loop grabs into a kept buffer that may be wider and
        // taller than the grab, and fills one kept backdrop from it.
        let (w, h, wide) = (37usize, 22usize, 64usize);
        let tight: Vec<u8> = (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect();
        let mut loose = vec![0xEEu8; wide * 4 * (h - 1) + w * 4];
        for y in 0..h {
            loose[y * wide * 4..y * wide * 4 + w * 4]
                .copy_from_slice(&tight[y * w * 4..(y + 1) * w * 4]);
        }
        let fresh = Backdrop::from_bgra(&tight, w, h, 3, 4);
        // Filled first with something larger, then with this.
        let mut kept = Backdrop::from_bgra(&vec![9u8; 90 * 80 * 4], 90, 80, 0, 0);
        kept.refill_bgra(&loose, w, h, wide * 4, 3, 4);
        assert_eq!(kept, fresh);
        assert_eq!(kept.fingerprint(), fresh.fingerprint());
        // Nothing to read is an empty backdrop, not a panic.
        kept.refill_bgra(&[], 10, 10, 40, 0, 0);
        assert!(kept.is_empty());
    }

    #[test]
    fn the_fingerprint_follows_the_picture() {
        let mut px = vec![90u8; 64 * 64 * 4];
        let a = Backdrop::from_rgba(&px, 64, 64, 0, 0);
        assert_eq!(
            a.fingerprint(),
            Backdrop::from_rgba(&px, 64, 64, 5, 5).fingerprint()
        );
        px[4 * (64 * 30 + 30)] = 255;
        assert_ne!(
            a.fingerprint(),
            Backdrop::from_rgba(&px, 64, 64, 0, 0).fingerprint()
        );
        // Noise of a level or two is not a change (90 and 91 share their
        // upper six bits).
        let noisy = vec![91u8; 64 * 64 * 4];
        assert_eq!(
            a.fingerprint(),
            Backdrop::from_rgba(&noisy, 64, 64, 0, 0).fingerprint()
        );
    }
}
