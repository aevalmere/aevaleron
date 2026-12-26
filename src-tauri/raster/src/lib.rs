//! Drawing a frame, at full speed.
//!
//! Slint's software renderer is generic over the pixel it writes, so its
//! inner loops (fills, gradients, rounded corners, glyphs, pictures, each
//! ending in a blend into our pixel) are compiled where the pixel type is
//! named, with that crate's settings. The app builds for size
//! (opt-level "s"), which is right for nearly all of it and wrong for
//! these loops: they run once per pixel per frame. This crate names the
//! pixel and makes the one call, and builds at opt-level 3 in every
//! profile (the parent Cargo.toml), so the loops do too.
//!
//! Nothing else belongs here: the window, the DIB and the presenting stay
//! in the app (src/shell/platform.rs).

#![forbid(unsafe_code)]

use slint::platform::software_renderer::{
    PhysicalRegion, PremultipliedRgbaColor, SoftwareRenderer, TargetPixel,
};

/// One pixel as the DIB holds it: premultiplied alpha, 0xAARRGGBB, which is
/// what UpdateLayeredWindow and BitBlt read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct Bgra(pub u32);

impl TargetPixel for Bgra {
    #[inline]
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        // The two ends are most of what a page draws (solid fills, the
        // inside of a glass plate, the empty margin round one): no
        // arithmetic for them.
        if c.alpha == 255 {
            self.0 = 0xFF00_0000
                | (u32::from(c.red) << 16)
                | (u32::from(c.green) << 8)
                | u32::from(c.blue);
            return;
        }
        if c.alpha == 0 && c.red == 0 && c.green == 0 && c.blue == 0 {
            return;
        }
        let v = self.0;
        let keep = u32::from(255 - c.alpha);
        // x * keep / 255, rounded to nearest (halves up), with a shift in
        // place of each division: exact for every byte pair.
        let ch = |shift: u32, add: u8| -> u32 {
            let t = ((v >> shift) & 0xFF) * keep + 128;
            (((t + (t >> 8)) >> 8) + u32::from(add)).min(255) << shift
        };
        self.0 = ch(24, c.alpha) | ch(16, c.red) | ch(8, c.green) | ch(0, c.blue);
    }

    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Bgra(0xFF00_0000 | (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
    }

    /// Clear: a layered window's empty pixels let clicks through.
    fn background() -> Self {
        Bgra(0)
    }
}

/// Draws what changed since the last frame into `out` (rows of `stride`
/// pixels) and returns the region it repainted. This is the renderer's own
/// `render`; calling it from here is what compiles its loops in this crate.
pub fn render(renderer: &SoftwareRenderer, out: &mut [Bgra], stride: usize) -> PhysicalRegion {
    renderer.render(out, stride)
}
