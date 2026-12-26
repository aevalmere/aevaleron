//! A Gaussian blur as three box blurs, on the small picture. Values are
//! sixteenths of an 8-bit level. Each direction runs its three passes as
//! plain sums and divides once at the end, so a pass is an add and a
//! subtract per cell.

/// The widest box a pass may use: three of them multiply a 12-bit value
/// and the product has to stay inside 32 bits.
const WIDEST: usize = 81;

/// Box widths (odd) whose three passes add up to a Gaussian of `sigma`.
fn boxes(sigma: f32) -> [usize; 3] {
    let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut lo = ideal.floor() as usize;
    if lo % 2 == 0 {
        lo -= 1;
    }
    let lo = lo.clamp(1, WIDEST - 2);
    let hi = lo + 2;
    let l = lo as f32;
    // How many of the three passes use the narrower box.
    let m = ((12.0 * sigma * sigma - 3.0 * l * l - 12.0 * l - 9.0) / (-4.0 * l - 4.0)).round();
    let m = m.clamp(0.0, 3.0) as usize;
    [
        if m > 0 { lo } else { hi },
        if m > 1 { lo } else { hi },
        if m > 2 { lo } else { hi },
    ]
}

/// How many cells of real picture a crop wants around it for this blur:
/// one and a half sigmas. Past that the edge cell repeats, which only the
/// far tail of the blur can tell.
pub fn margin(sigma: f32) -> usize {
    if sigma < 0.3 {
        0
    } else {
        (sigma * 1.5).ceil() as usize
    }
}

/// Buffers a blur reuses from plane to plane.
#[derive(Default)]
pub struct Scratch {
    a: Vec<u32>,
    b: Vec<u32>,
    line: Vec<u32>,
    prefix: Vec<u32>,
    sums: Vec<u32>,
    small: Vec<u16>,
    rows: Vec<u32>,
    places: Vec<(usize, u32)>,
}

/// Blurs one plane in place by `sigma` cells, as `gaussian` does, but a
/// wide blur is worked out on a plane half or a quarter the size and
/// stretched back: nothing that wide can show the difference, and it is a
/// quarter or a sixteenth of the work.
#[cfg(test)]
pub fn soften(plane: &mut [u16], w: usize, h: usize, sigma: f32, s: &mut Scratch) {
    soften_rows(plane, w, h, sigma, 0..h, s);
}

/// `soften`, for a caller that reads only the rows in `keep` afterwards:
/// the whole plane goes into the blur, but stretching the small plane back
/// is most of a wide blur's cost and the rows outside `keep` are there
/// only to feed it. They hold nothing to read when this returns.
pub fn soften_rows(
    plane: &mut [u16],
    w: usize,
    h: usize,
    sigma: f32,
    keep: std::ops::Range<usize>,
    s: &mut Scratch,
) {
    let f: usize = if sigma >= 8.0 {
        4
    } else if sigma >= 3.0 {
        2
    } else {
        1
    };
    if f == 1 || w < 2 * f || h < 2 * f {
        return gaussian(plane, w, h, sigma, s);
    }
    // Shrinking by f and stretching back blur a little by themselves:
    // a box of f cells, then a tent of f cells. Take that off the ask.
    let own = ((f * f) as f32 - 1.0) / 12.0 + (f * f) as f32 / 6.0;
    let rest = (sigma * sigma - own).max(0.0).sqrt() / f as f32;
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut small = std::mem::take(&mut s.small);
    small.clear();
    small.resize(sw * sh, 0);
    for sy in 0..sh {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        s.rows.clear();
        s.rows.resize(sw, 0);
        for y in y0..y1 {
            let row = &plane[y * w..(y + 1) * w];
            for (acc, chunk) in s.rows.iter_mut().zip(row.chunks(f)) {
                *acc += chunk.iter().map(|&v| u32::from(v)).sum::<u32>();
            }
        }
        for (sx, (o, acc)) in small[sy * sw..(sy + 1) * sw]
            .iter_mut()
            .zip(&s.rows)
            .enumerate()
        {
            let n = ((y1 - y0) * (((sx + 1) * f).min(w) - sx * f)) as u32;
            *o = ((*acc + n / 2) / n) as u16;
        }
    }
    gaussian(&mut small, sw, sh, rest, s);
    // Back up, cell centres to cell centres: a small cell's centre sits
    // (f - 1) / 2 cells into its block, so positions come in halves of 1/f.
    let place = |i: usize, len: usize| -> (usize, u32) {
        // 2f * (position in small cells), never under zero.
        let t = (2 * i + 1).saturating_sub(f) as u32;
        let (at, frac) = ((t / (2 * f as u32)) as usize, t % (2 * f as u32));
        if at + 1 >= len {
            (len.saturating_sub(2), 2 * f as u32)
        } else {
            (at, frac)
        }
    };
    let full = 2 * f as u32;
    // f is 2 or 4, so the two weights multiply to a power of two: a shift,
    // where a divide per cell cost as much as the rest of the stretch.
    let shift = (full * full).trailing_zeros();
    debug_assert!((full * full).is_power_of_two());
    let mut xs = std::mem::take(&mut s.places);
    xs.clear();
    xs.extend((0..w).map(|x| place(x, sw)));
    for y in keep.start.min(h)..keep.end.min(h) {
        let (sy, fy) = place(y, sh);
        let (a, b) = (
            &small[sy * sw..(sy + 1) * sw],
            &small[(sy + 1) * sw..(sy + 2) * sw],
        );
        s.rows.clear();
        s.rows.extend(
            a.iter()
                .zip(b)
                .map(|(&a, &b)| u32::from(a) * (full - fy) + u32::from(b) * fy),
        );
        let out = &mut plane[y * w..(y + 1) * w];
        let round = full * full / 2;
        for (o, &(sx, fx)) in out.iter_mut().zip(&xs) {
            let v = s.rows[sx] * (full - fx) + s.rows[sx + 1] * fx;
            *o = ((v + round) >> shift) as u16;
        }
    }
    s.small = small;
    s.places = xs;
}

/// Blurs one plane of `w` x `h` cells in place. Edges repeat.
pub fn gaussian(plane: &mut [u16], w: usize, h: usize, sigma: f32, s: &mut Scratch) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let bx = boxes(sigma);
    let total: u64 = bx.iter().map(|&b| b as u64).product();
    // Divide by the three widths at once, rounding: a multiply by the
    // reciprocal, since a real divide per cell would cost more than the
    // blur itself. With the widest boxes it can land a sixteenth of a
    // level high, which nothing downstream can see.
    let inv = (1u64 << 32).div_ceil(total);
    let half = (total / 2) as u32;
    let norm = |v: u32| -> u32 { ((u64::from(v + half) * inv) >> 32) as u32 };
    let n = w * h;
    s.a.clear();
    s.a.extend(plane.iter().map(|&v| u32::from(v)));
    s.b.clear();
    s.b.resize(n, 0);

    // Across: each row, three times. A window's sum is the difference of
    // two running totals, which may wrap; the difference does not.
    for row in s.a.chunks_exact_mut(w) {
        for width in bx {
            let r = width / 2;
            if r == 0 {
                continue;
            }
            s.line.clear();
            s.line.extend(std::iter::repeat_n(row[0], r));
            s.line.extend_from_slice(row);
            s.line.extend(std::iter::repeat_n(row[w - 1], r));
            s.prefix.clear();
            s.prefix.push(0);
            let mut run = 0u32;
            for &v in &s.line {
                run = run.wrapping_add(v);
                s.prefix.push(run);
            }
            let (lo, hi) = (&s.prefix[..w], &s.prefix[width..width + w]);
            for ((o, a), b) in row.iter_mut().zip(lo).zip(hi) {
                *o = b.wrapping_sub(*a);
            }
        }
        for v in row.iter_mut() {
            *v = norm(*v);
        }
    }

    // Down: a running sum per column, a whole row at a time.
    let (mut src, mut dst) = (&mut s.a, &mut s.b);
    for width in bx {
        let r = width / 2;
        if r == 0 {
            continue;
        }
        let row = |i: isize| i.clamp(0, h as isize - 1) as usize * w;
        s.sums.clear();
        s.sums.resize(w, 0);
        for i in -(r as isize)..=r as isize {
            let o = row(i);
            for (t, v) in s.sums.iter_mut().zip(&src[o..o + w]) {
                *t += *v;
            }
        }
        for y in 0..h {
            dst[y * w..(y + 1) * w].copy_from_slice(&s.sums);
            let (add, sub) = (
                row(y as isize + r as isize + 1),
                row(y as isize - r as isize),
            );
            let (add, sub) = (&src[add..add + w], &src[sub..sub + w]);
            for ((t, a), b) in s.sums.iter_mut().zip(add).zip(sub) {
                *t = t.wrapping_add(*a).wrapping_sub(*b);
            }
        }
        std::mem::swap(&mut src, &mut dst);
    }
    for (o, v) in plane.iter_mut().zip(src.iter()) {
        *o = norm(*v) as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_asked_for_are_the_same_as_in_the_whole_blur() {
        let (w, h) = (97usize, 63usize);
        let mut s = Scratch::default();
        let picture: Vec<u16> = (0..w * h)
            .map(|i| ((i * 2654435761usize) >> 7) as u16 % 4081)
            .collect();
        for sigma in [2.0f32, 4.5, 9.6, 16.0] {
            let (mut whole, mut part) = (picture.clone(), picture.clone());
            soften(&mut whole, w, h, sigma, &mut s);
            soften_rows(&mut part, w, h, sigma, 20..41, &mut s);
            assert_eq!(whole[20 * w..41 * w], part[20 * w..41 * w], "sigma {sigma}");
            // A range past the end is cut to the plane.
            let mut over = picture.clone();
            soften_rows(&mut over, w, h, sigma, 50..h + 9, &mut s);
            assert_eq!(whole[50 * w..], over[50 * w..], "sigma {sigma}");
        }
    }

    #[test]
    fn boxes_match_the_asked_spread() {
        for sigma in [0.6f32, 1.0, 2.0, 3.0, 4.5, 6.4, 9.6, 19.0] {
            let var: f32 = boxes(sigma)
                .iter()
                .map(|&w| ((w * w) as f32 - 1.0) / 12.0)
                .sum();
            let got = var.sqrt();
            assert!((got - sigma).abs() < 0.35, "sigma {sigma} came out {got}");
        }
        // However wide the ask, the sums stay inside 32 bits.
        let widest: u64 = boxes(500.0).iter().map(|&b| b as u64).product();
        assert!(widest * 4080 < u64::from(u32::MAX));
    }

    #[test]
    fn a_flat_plane_stays_flat_and_a_spike_spreads() {
        let (w, h) = (31usize, 17usize);
        let mut s = Scratch::default();
        for sigma in [0.8f32, 3.0, 9.6, 30.0] {
            let mut flat = vec![1600u16; w * h];
            gaussian(&mut flat, w, h, sigma, &mut s);
            assert!(flat.iter().all(|&v| v == 1600), "sigma {sigma}");
        }

        let mut spike = vec![0u16; w * h];
        spike[8 * w + 15] = 4080;
        gaussian(&mut spike, w, h, 2.0, &mut s);
        let total: u32 = spike.iter().map(|&v| u32::from(v)).sum();
        // The light is kept (to rounding) and no longer sits in one cell.
        assert!((3600..=4600).contains(&total), "{total}");
        assert!(spike[8 * w + 15] < 400);
        assert!(spike[8 * w + 17] > 0 && spike[10 * w + 15] > 0);
        // And it spreads the same way across as down.
        assert_eq!(spike[8 * w + 17], spike[10 * w + 15]);
    }

    #[test]
    fn a_wide_blur_at_a_smaller_size_matches_the_full_one() {
        // A hard edge down the middle: the two ways must agree to a few
        // levels (of 255) everywhere.
        let (w, h) = (96usize, 61usize);
        let mut s = Scratch::default();
        for sigma in [3.0f32, 4.5, 6.4, 9.6, 14.0] {
            let edge: Vec<u16> = (0..w * h)
                .map(|i| if i % w < w / 2 { 480 } else { 3600 })
                .collect();
            let (mut full, mut fast) = (edge.clone(), edge.clone());
            gaussian(&mut full, w, h, sigma, &mut s);
            soften(&mut fast, w, h, sigma, &mut s);
            let worst = full
                .iter()
                .zip(&fast)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(
                worst <= 6 * 16,
                "sigma {sigma}: off by {} levels",
                worst / 16
            );
            // Flat stays flat this way too.
            let mut flat = vec![1600u16; w * h];
            soften(&mut flat, w, h, sigma, &mut s);
            assert!(flat.iter().all(|&v| v == 1600), "sigma {sigma}");
        }
    }
}
