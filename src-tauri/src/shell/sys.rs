//! What the Tauri plugins did, in plain Win32: the clipboard, opening a
//! link in the browser, the system theme, DPI awareness.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::LPARAM;
use windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SystemParametersInfoW};

/// The clipboard's text, if it holds any.
pub fn clipboard_read() -> Option<String> {
    crate::voice::insert::clipboard_text()
}

pub fn clipboard_write(text: &str) -> bool {
    crate::voice::insert::set_clipboard_text(text).is_ok()
}

/// Opens `url` with the default handler (the browser for http and https).
pub fn open_url(url: &str) -> bool {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated strings that outlive the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    // Values above 32 mean success.
    r as isize > 32
}

/// Opens a folder in Explorer.
pub fn open_path(path: &std::path::Path) -> bool {
    open_url(&path.to_string_lossy())
}

/// Per-monitor DPI awareness (v2), as Tauri set it.
pub fn dpi_aware() {
    // SAFETY: a process-wide setting, made once before any window exists.
    // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 is -4.
    unsafe { SetProcessDpiAwarenessContext(-4isize as _) };
}

static DARK: AtomicBool = AtomicBool::new(false);
static READ: AtomicBool = AtomicBool::new(false);

fn read_dark() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    let key = winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    match key.and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme")) {
        Ok(v) => v == 0,
        Err(_) => false,
    }
}

/// Whether Windows is set to dark mode for apps.
pub fn dark_mode() -> bool {
    if !READ.swap(true, Ordering::SeqCst) {
        DARK.store(read_dark(), Ordering::SeqCst);
    }
    DARK.load(Ordering::SeqCst)
}

/// The window background behind every page before it draws (COLORREF,
/// 0x00BBGGRR): Aevalsistant's paper #FFF6F1, whatever Windows' theme
/// (the pages are paper too, ui::dark).
pub fn theme_background() -> u32 {
    0x00F1_F6FF
}

/// The colour of the line DWM draws around every opaque window:
/// DWMWA_COLOR_NONE, no line at all. The window's shadow and its rounded
/// corners are edge enough, and nothing in the app is outlined.
pub fn frame_border() -> u32 {
    0xFFFF_FFFE
}

/// Whether Windows' high contrast is on. Glass is plain paper then.
pub fn high_contrast() -> bool {
    // HIGHCONTRASTW, spelled out so no further bindings are needed.
    #[repr(C)]
    struct HighContrast {
        size: u32,
        flags: u32,
        scheme: *mut u16,
    }
    let mut hc = HighContrast {
        size: std::mem::size_of::<HighContrast>() as u32,
        flags: 0,
        scheme: std::ptr::null_mut(),
    };
    // SAFETY: SPI_GETHIGHCONTRAST (0x42) fills a HIGHCONTRASTW of the size
    // it is told; nothing is kept after the call.
    let ok =
        unsafe { SystemParametersInfoW(0x0042, hc.size, (&mut hc as *mut HighContrast).cast(), 0) };
    // HCF_HIGHCONTRASTON
    ok != 0 && hc.flags & 1 != 0
}

/// The colours of Windows' contrast theme, each as red, green, blue. While
/// high contrast is on these are what every surface, text and selection
/// is drawn in: the person picked them to be able to read the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contrast {
    /// COLOR_WINDOW and COLOR_WINDOWTEXT: a surface and the text on it.
    pub window: [u8; 3],
    pub text: [u8; 3],
    /// COLOR_HIGHLIGHT and COLOR_HIGHLIGHTTEXT: what is chosen, and the
    /// text on that.
    pub highlight: [u8; 3],
    pub highlight_text: [u8; 3],
    /// COLOR_GRAYTEXT: what cannot be used now.
    pub dim: [u8; 3],
    /// COLOR_HOTLIGHT: a link.
    pub link: [u8; 3],
    /// COLOR_BTNFACE and COLOR_BTNTEXT: a control and its label.
    pub button: [u8; 3],
    pub button_text: [u8; 3],
}

impl Default for Contrast {
    /// Windows' own "Night sky" theme, for where the system cannot be
    /// asked (tests).
    fn default() -> Contrast {
        Contrast {
            window: [0, 0, 0],
            text: [255, 255, 255],
            highlight: [215, 106, 255],
            highlight_text: [0, 0, 0],
            dim: [166, 166, 166],
            link: [128, 128, 255],
            button: [0, 0, 0],
            button_text: [255, 238, 50],
        }
    }
}

impl Contrast {
    /// A glass surface under this theme: the window colour, with a line
    /// of the text colour at its edge.
    pub fn plain(&self) -> aeval_glass::Plain {
        aeval_glass::Plain {
            fill: self.window,
            line: self.text,
        }
    }
}

/// A COLORREF (0x00BBGGRR) as red, green, blue.
fn colorref(c: u32) -> [u8; 3] {
    [c as u8, (c >> 8) as u8, (c >> 16) as u8]
}

/// The contrast theme's colours as Windows has them now. They are the
/// plain system colours, which a contrast theme sets; with high contrast
/// off they are the ordinary ones and nothing here reads them.
pub fn contrast_colours() -> Contrast {
    // Spelled out so no further bindings are needed.
    #[link(name = "user32")]
    extern "system" {
        fn GetSysColor(index: i32) -> u32;
    }
    // SAFETY: reads a system colour by its documented index; an index
    // Windows does not know gives 0.
    let c = |index: i32| colorref(unsafe { GetSysColor(index) });
    Contrast {
        window: c(5),
        text: c(8),
        highlight: c(13),
        highlight_text: c(14),
        dim: c(17),
        link: c(26),
        button: c(15),
        button_text: c(18),
    }
}

/// Every screen together, in device pixels: x, y, width, height.
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    // SAFETY: reads four system metrics (SM_XVIRTUALSCREEN and the three
    // after it).
    unsafe {
        (
            GetSystemMetrics(76),
            GetSystemMetrics(77),
            GetSystemMetrics(78).max(1),
            GetSystemMetrics(79).max(1),
        )
    }
}

/// Who hears that the theme changed (ui::theme).
pub type ThemeHook = fn(bool);

static THEME_HOOK: OnceLock<ThemeHook> = OnceLock::new();

pub fn on_theme_change(f: ThemeHook) {
    let _ = THEME_HOOK.set(f);
    // What "Show animations" is at the start, so the first change is news.
    REDUCED.store(
        u8::from(crate::windows::motion::reduced()),
        Ordering::SeqCst,
    );
}

/// "Show animations in Windows", as last read: 0 on, 1 off (reduced
/// motion), 2 not read yet.
static REDUCED: AtomicU8 = AtomicU8::new(2);

/// Whether a remembered setting (0 or 1, 2 for not read yet) differs from
/// what it is `now`, remembering the new value. The first reading is not
/// a change: every page read the setting itself when it was built.
fn news(kept: &AtomicU8, now: bool) -> bool {
    let was = kept.swap(u8::from(now), Ordering::SeqCst);
    was != 2 && was != u8::from(now)
}

/// WM_SYSCOLORCHANGE and WM_THEMECHANGED, and the first look of every
/// WM_SETTINGCHANGE: high contrast went on or off, or one contrast theme
/// gave way to another. The system colours can change after the last
/// WM_SETTINGCHANGE of a theme switch, so they are read again on each of
/// these; the plates and the pages are told only when something differs.
pub fn colours_changed() {
    if crate::backdrop::note_high_contrast(high_contrast()) {
        crate::backdrop::refresh();
        if let Some(f) = THEME_HOOK.get().copied() {
            f(DARK.load(Ordering::SeqCst));
        }
    }
}

/// WM_SETTINGCHANGE. Every top-level window gets one for each setting
/// that changes, so this runs many times for one change: each part acts
/// only when the value it cares about really differs from the last one
/// read. "ImmersiveColorSet" means light or dark may have changed.
pub fn settings_changed(lparam: LPARAM) {
    // The work area may have moved (the taskbar): the next question about
    // the displays reads them again instead of trusting the last second.
    crate::windows::screen::invalidate();
    // High contrast went on or off: the glass tier follows. (This one
    // arrives with no name, so it is looked at first.)
    // The pages take the contrast theme's colours with it, so they hear
    // it as a theme change.
    colours_changed();
    // "Show animations" changed: the pages that are already up (the bar,
    // the cards, the pill) hear it now, not at their next theme change.
    if news(&REDUCED, crate::windows::motion::reduced()) {
        if let Some(f) = THEME_HOOK.get().copied() {
            f(DARK.load(Ordering::SeqCst));
        }
    }
    if lparam == 0 {
        return;
    }
    let p = lparam as *const u16;
    let mut name = Vec::new();
    // SAFETY: the system passes a NUL-terminated string; at most 64 units
    // are read.
    unsafe {
        for i in 0..64 {
            let u = *p.add(i);
            if u == 0 {
                break;
            }
            name.push(u);
        }
    }
    if String::from_utf16_lossy(&name) != "ImmersiveColorSet" {
        return;
    }
    let now = read_dark();
    if DARK.swap(now, Ordering::SeqCst) == now {
        return;
    }
    super::platform::theme_changed();
    if let Some(f) = THEME_HOOK.get().copied() {
        f(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colorref_is_blue_green_red() {
        assert_eq!(colorref(0x00F1_F6FF), [0xFF, 0xF6, 0xF1]);
        assert_eq!(colorref(0xFF00_00FF), [0xFF, 0, 0]);
    }

    #[test]
    fn a_contrast_surface_is_the_window_colour_edged_in_the_text_colour() {
        let c = Contrast::default();
        let p = c.plain();
        assert_eq!((p.fill, p.line), (c.window, c.text));
        // The system's colours can be read on any PC, in any theme.
        let now = contrast_colours();
        assert_eq!(now, contrast_colours());
    }

    #[test]
    fn a_setting_is_news_only_when_it_differs_from_the_last_reading() {
        let kept = AtomicU8::new(2);
        // The first reading is not a change.
        assert!(!news(&kept, true));
        // The same broadcast reaching five more windows is not either.
        for _ in 0..5 {
            assert!(!news(&kept, true));
        }
        assert!(news(&kept, false));
        assert!(!news(&kept, false));
        assert!(news(&kept, true));
    }
}
