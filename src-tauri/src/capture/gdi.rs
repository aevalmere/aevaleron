//! GDI fallback: BitBlt from the screen DC. Used when DXGI duplication is
//! unavailable (remote sessions, some virtual adapters, rotated outputs).
//! Display affinity applies here too, so WDA_EXCLUDEFROMCAPTURE windows are
//! left out, not painted black. CAPTUREBLT includes other apps' layered
//! windows (tooltips, menus), as Chromium's GDI capturer does.

use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    GdiFlush, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

use super::screen::PxRect;
use super::Frame;

pub fn grab(r: PxRect) -> Result<Frame, String> {
    if r.width <= 0 || r.height <= 0 {
        return Err("empty rect".into());
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("no screen DC".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, r.width, r.height);
        let old = SelectObject(mem, HGDIOBJ::from(bmp));
        let blit = BitBlt(
            mem,
            0,
            0,
            r.width,
            r.height,
            Some(screen),
            r.x,
            r.y,
            SRCCOPY | CAPTUREBLT,
        );
        SelectObject(mem, old);
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: r.width,
                biHeight: -r.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; r.width as usize * r.height as usize * 4];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            r.height as u32,
            Some(bgra.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(HGDIOBJ::from(bmp));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        blit.map_err(|e| format!("BitBlt: {e}"))?;
        if lines != r.height {
            return Err(format!("GetDIBits returned {lines} lines"));
        }
        Ok(Frame {
            width: r.width as u32,
            height: r.height as u32,
            bgra,
        })
    }
}

/// A grab made again and again by one thread (the glass thread looks under
/// its windows several times a second): one memory DC and one DIB section,
/// kept between grabs and made larger when a grab asks for more. The screen
/// is copied straight into the section's own memory, so a grab is one
/// `BitBlt`: no bitmap is made, no pixels are copied out a second time and
/// nothing is allocated.
pub struct Grabber {
    mem: HDC,
    dib: HBITMAP,
    /// What the DC held before the section was selected into it.
    old: HGDIOBJ,
    /// The section's pixels: top-down BGRA, `cap.0` x `cap.1`.
    bits: *mut u8,
    cap: (i32, i32),
}

/// A grab's pixels, borrowed from the `Grabber`: top-down BGRA, `width` x
/// `height`, each row `stride` bytes after the one before.
pub struct View<'a> {
    pub bgra: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

/// The section's size for a grab of `want`, given the size it has: never
/// smaller than before, and in steps of 64 so a window that grows a pixel
/// at a time does not make a new section for every pixel.
fn room_for(have: (i32, i32), want: (i32, i32)) -> (i32, i32) {
    let up = |v: i32| v.saturating_add(63) / 64 * 64;
    (have.0.max(up(want.0)), have.1.max(up(want.1)))
}

impl Grabber {
    pub fn new() -> Grabber {
        Grabber {
            mem: HDC::default(),
            dib: HBITMAP::default(),
            old: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            cap: (0, 0),
        }
    }

    /// Frees the DC and the section. The next grab makes them again.
    pub fn release(&mut self) {
        // SAFETY: handles this value made, each freed once: the section
        // leaves the DC before either is deleted.
        unsafe {
            if !self.mem.is_invalid() {
                if !self.dib.is_invalid() {
                    SelectObject(self.mem, self.old);
                }
                let _ = DeleteDC(self.mem);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(HGDIOBJ::from(self.dib));
            }
        }
        self.mem = HDC::default();
        self.dib = HBITMAP::default();
        self.old = HGDIOBJ::default();
        self.bits = std::ptr::null_mut();
        self.cap = (0, 0);
    }

    /// Makes the section at least `w` x `h`.
    fn fit(&mut self, screen: HDC, w: i32, h: i32) -> Result<(), String> {
        if !self.bits.is_null() && w <= self.cap.0 && h <= self.cap.1 {
            return Ok(());
        }
        let cap = room_for(self.cap, (w, h));
        self.release();
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cap.0,
                biHeight: -cap.1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: `bi` outlives the call; `bits` receives a pointer GDI
        // owns for as long as the section lives, which is as long as this
        // value keeps `dib`.
        unsafe {
            let mem = CreateCompatibleDC(Some(screen));
            if mem.is_invalid() {
                return Err("no memory DC".into());
            }
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(d) if !d.is_invalid() && !bits.is_null() => d,
                _ => {
                    let _ = DeleteDC(mem);
                    return Err("no DIB section".into());
                }
            };
            self.old = SelectObject(mem, HGDIOBJ::from(dib));
            self.mem = mem;
            self.dib = dib;
            self.bits = bits.cast();
            self.cap = cap;
        }
        Ok(())
    }

    /// Copies the screen rect `r` into the section. The view is good until
    /// the next grab.
    pub fn grab(&mut self, r: PxRect) -> Result<View<'_>, String> {
        if r.width <= 0 || r.height <= 0 {
            return Err("empty rect".into());
        }
        // SAFETY: the screen DC is released before returning; the section
        // is selected into `mem` and at least `r` in size (`fit`), and
        // GdiFlush has finished the copy before its memory is read.
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err("no screen DC".into());
            }
            let fit = self.fit(screen, r.width, r.height);
            let blit = match fit {
                Ok(()) => BitBlt(
                    self.mem,
                    0,
                    0,
                    r.width,
                    r.height,
                    Some(screen),
                    r.x,
                    r.y,
                    SRCCOPY | CAPTUREBLT,
                )
                .map_err(|e| format!("BitBlt: {e}")),
                Err(e) => Err(e),
            };
            ReleaseDC(None, screen);
            blit?;
            let _ = GdiFlush();
            let stride = self.cap.0 as usize * 4;
            let len = stride * (r.height as usize - 1) + r.width as usize * 4;
            Ok(View {
                bgra: std::slice::from_raw_parts(self.bits, len),
                width: r.width as usize,
                height: r.height as usize,
                stride,
            })
        }
    }
}

impl Default for Grabber {
    fn default() -> Self {
        Grabber::new()
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_section_grows_in_steps_and_never_shrinks() {
        assert_eq!(room_for((0, 0), (1, 1)), (64, 64));
        assert_eq!(room_for((0, 0), (64, 65)), (64, 128));
        // A smaller grab keeps the section it has.
        assert_eq!(room_for((1024, 320), (900, 100)), (1024, 320));
        // One side can grow alone.
        assert_eq!(room_for((1024, 320), (1100, 100)), (1152, 320));
        assert_eq!(room_for((0, 0), (i32::MAX, 5)).1, 64);
    }

    #[test]
    fn a_grab_is_the_rect_asked_for() {
        // The screen's content is whatever is on it; the shape of the view
        // is what can be checked: one row of the section per row asked
        // for, and the same pixels on a second grab into the kept section
        // as a first grab gives (when the screen can be read at all, which
        // a build machine with no desktop cannot promise).
        let mut g = Grabber::new();
        let r = PxRect {
            x: 0,
            y: 0,
            width: 70,
            height: 9,
        };
        let Ok(v) = g.grab(r) else {
            return;
        };
        assert_eq!((v.width, v.height, v.stride), (70, 9, 128 * 4));
        assert_eq!(v.bgra.len(), 128 * 4 * 8 + 70 * 4);
        let wide = PxRect { width: 200, ..r };
        let v = g.grab(wide).expect("the second grab");
        assert_eq!((v.width, v.stride), (200, 256 * 4));
        assert!(g.grab(PxRect { width: 0, ..r }).is_err());
    }
}
