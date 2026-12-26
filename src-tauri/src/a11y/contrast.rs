//! Windows' contrast themes ("high contrast"). When one is on, the pages
//! stop being warm paper: the Theme tokens take the colours the person
//! chose in Windows (window, text, highlight, disabled text, links), the
//! shadows go and controls get a one-pixel edge.
//!
//! Windows is read in one place, shell::sys, and remembered by backdrop
//! (backdrop::contrast), which also turns the glass plates into plain
//! plates of the window colour. This file is the other half: the same
//! colours into the Theme tokens, whenever a page is themed
//! (ui::apply_theme). A change in Windows reaches the pages as a theme
//! change (shell::sys::settings_changed), so nothing here listens.

use std::sync::Mutex;

use slint::ComponentHandle;

use crate::shell::sys::Contrast;
use crate::ui::Theme;

/// The colours of a contrast theme, each 0xRRGGBB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub window: u32,
    pub text: u32,
    pub highlight: u32,
    pub highlight_text: u32,
    pub gray: u32,
    pub link: u32,
}

impl Palette {
    /// Windows' "Night sky", for pictures and tests.
    pub const NIGHT_SKY: Palette = Palette {
        window: 0x000000,
        text: 0xFFFFFF,
        highlight: 0xD6B4FD,
        highlight_text: 0x2B2B2B,
        gray: 0xA6A6A6,
        link: 0x8080FF,
    };

    /// Windows' "Desert": a light one.
    pub const DESERT: Palette = Palette {
        window: 0xFFFAEF,
        text: 0x3D3D3D,
        highlight: 0x903909,
        highlight_text: 0xFFF5E3,
        gray: 0x676767,
        link: 0x1C5E75,
    };

    /// The same colours as the glass is given (ui::glass, the plates).
    pub fn for_glass(&self) -> Contrast {
        let c = |rgb: u32| [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
        Contrast {
            window: c(self.window),
            text: c(self.text),
            highlight: c(self.highlight),
            highlight_text: c(self.highlight_text),
            dim: c(self.gray),
            link: c(self.link),
            button: c(self.window),
            button_text: c(self.text),
        }
    }
}

impl From<Contrast> for Palette {
    fn from(c: Contrast) -> Palette {
        let rgb = |c: [u8; 3]| (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
        Palette {
            window: rgb(c.window),
            text: rgb(c.text),
            highlight: rgb(c.highlight),
            highlight_text: rgb(c.highlight_text),
            gray: rgb(c.dim),
            link: rgb(c.link),
        }
    }
}

/// 0xRRGGBB as a Slint colour.
pub fn color(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// What a test or a picture says the palette is: Some(None) for "off
/// whatever this PC is set to", Some(Some(p)) for a palette.
static FORCED: Mutex<Option<Option<Palette>>> = Mutex::new(None);

/// Sets the palette whatever Windows says (None: follow Windows again).
pub fn force(p: Option<Option<Palette>>) {
    *FORCED.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// Windows' own palette, when a contrast theme is on. Tests never read
/// the PC they run on (and other tests switch backdrop's copy on and off).
fn system() -> Option<Palette> {
    if cfg!(test) {
        return None;
    }
    crate::backdrop::contrast().map(Palette::from)
}

/// The palette in force: None for the app's own paper.
pub fn palette() -> Option<Palette> {
    let forced = *FORCED.lock().unwrap_or_else(|e| e.into_inner());
    forced.unwrap_or_else(system)
}

/// Themes one component for the palette in force. Part of
/// ui::apply_theme, so every page gets it when it is made and whenever it
/// is re-themed.
pub fn apply<T: ComponentHandle>(c: &T)
where
    for<'a> Theme<'a>: slint::Global<'a, T>,
{
    let p = palette();
    let t = c.global::<Theme>();
    if let Some(p) = p {
        t.set_hc_window(color(p.window));
        t.set_hc_text(color(p.text));
        t.set_hc_highlight(color(p.highlight));
        t.set_hc_highlight_text(color(p.highlight_text));
        t.set_hc_gray(color(p.gray));
        t.set_hc_link(color(p.link));
    }
    t.set_high_contrast(p.is_some());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_palette_and_the_glass_colours_are_the_same_colours() {
        let c = color(0x903909);
        assert_eq!((c.red(), c.green(), c.blue()), (0x90, 0x39, 0x09));
        for p in [Palette::NIGHT_SKY, Palette::DESERT] {
            let glass = p.for_glass();
            assert_eq!(Palette::from(glass), p);
            // A glass plate is the window colour edged in the text colour.
            assert_eq!(glass.plain().fill, glass.window);
            assert_eq!(glass.plain().line, glass.text);
        }
        let system = Palette::from(Contrast::default());
        assert_eq!((system.window, system.text), (0x000000, 0xFFFFFF));
    }

    /// WCAG contrast of two 0xRRGGBB colours.
    fn contrast(a: u32, b: u32) -> f32 {
        fn lum(c: u32) -> f32 {
            let ch = |v: u32| {
                let v = (v & 0xFF) as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c >> 16) + 0.7152 * ch(c >> 8) + 0.0722 * ch(c)
        }
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn the_sample_palettes_are_real_contrast_themes() {
        for p in [Palette::NIGHT_SKY, Palette::DESERT] {
            assert!(contrast(p.text, p.window) >= 7.0, "{p:?}");
            assert!(contrast(p.highlight_text, p.highlight) >= 4.5, "{p:?}");
            assert!(contrast(p.highlight, p.window) >= 3.0, "{p:?}");
            assert!(contrast(p.link, p.window) >= 4.5, "{p:?}");
        }
    }

    #[test]
    fn a_forced_palette_wins_and_none_follows_the_system() {
        // Tests never read this PC: with nothing forced there is none.
        force(None);
        assert_eq!(palette(), None);
        force(Some(Some(Palette::DESERT)));
        assert_eq!(palette(), Some(Palette::DESERT));
        force(Some(None));
        assert_eq!(palette(), None);
        force(None);
    }
}
