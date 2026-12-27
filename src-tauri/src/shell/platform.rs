//! Slint on plain Win32: every page window is a window of ours, created
//! here with the styles the window manager wants from the start (tool
//! window, topmost, no activation, hidden), drawn by Slint's software
//! renderer and put on screen with GDI.
//!
//! Two kinds of window:
//! - opaque: an ordinary popup with a thick frame, so DWM gives it rounded
//!   corners and its shadow (Settings, History, the answer windows, cards);
//! - layered: per-pixel alpha through UpdateLayeredWindow, for what has to
//!   be see-through (the bar and its menus, the orb, the area picker, the
//!   lens, the pointer, the voice pill). A fully transparent pixel takes no
//!   clicks, so their margins fall through to the app underneath. A pixel
//!   that holds only a glass plate's soft shadow (ui::glass::only_shadow)
//!   must not take one either, and that needs more than a hit-test answer:
//!   see "the shadow and the mouse" below.
//!
//! Glass (src/ui/glass.rs) hears from here when a window shows, hides,
//! moves, changes size or scale, or goes: its plates follow.
//!
//! The event loop sleeps in MsgWaitForMultipleObjectsEx until a message, a
//! Slint timer, or a closure posted from another thread (`post`) is due:
//! with nothing on screen changing, the UI thread uses no CPU.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use slint::platform::software_renderer::{RepaintBufferType, SoftwareRenderer};
use slint::platform::{
    Clipboard, EventLoopProxy, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{EventLoopError, LogicalPosition, LogicalSize, PlatformError};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, GetDC, ReleaseDC, ScreenToClient, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, MapVirtualKeyW, ReleaseCapture, SetCapture, SetFocus,
    TrackMouseEvent, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetSystemMetrics, GetWindowLongPtrW, IsWindow, IsWindowVisible, IsZoomed, LoadCursorW,
    LoadImageW, MsgWaitForMultipleObjectsEx, PeekMessageW, PostMessageW, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindowIndirect, HICON, IDC_ARROW, IMAGE_ICON, LR_DEFAULTCOLOR,
    MSG, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SYSTEM_METRICS_INDEX,
    UPDATELAYEREDWINDOWINFO, WNDCLASSEXW,
};

/// The pixel a window is drawn in, and the frame's drawing: both live in
/// the small crate `raster`, which builds at full speed (see its docs).
pub use aeval_raster::Bgra;

use super::Result as ShellResult;

// Messages, styles and keys as numbers: the values are fixed by Windows,
// and a number cannot move between windows-sys modules.
mod c {
    pub const WM_DESTROY: u32 = 0x0002;
    pub const WM_MOVE: u32 = 0x0003;
    pub const WM_SIZE: u32 = 0x0005;
    pub const WM_SETFOCUS: u32 = 0x0007;
    pub const WM_KILLFOCUS: u32 = 0x0008;
    pub const WM_PAINT: u32 = 0x000F;
    pub const WM_CLOSE: u32 = 0x0010;
    pub const WM_ERASEBKGND: u32 = 0x0014;
    pub const WM_SYSCOLORCHANGE: u32 = 0x0015;
    pub const WM_SHOWWINDOW: u32 = 0x0018;
    pub const WM_SETTINGCHANGE: u32 = 0x001A;
    pub const WM_MOUSEACTIVATE: u32 = 0x0021;
    pub const WM_NCCALCSIZE: u32 = 0x0083;
    pub const WM_NCHITTEST: u32 = 0x0084;
    pub const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    pub const WM_KEYDOWN: u32 = 0x0100;
    pub const WM_KEYUP: u32 = 0x0101;
    pub const WM_CHAR: u32 = 0x0102;
    pub const WM_SYSKEYDOWN: u32 = 0x0104;
    pub const WM_SYSKEYUP: u32 = 0x0105;
    pub const WM_SYSCHAR: u32 = 0x0106;
    pub const WM_MOUSEMOVE: u32 = 0x0200;
    pub const WM_LBUTTONDOWN: u32 = 0x0201;
    pub const WM_LBUTTONUP: u32 = 0x0202;
    pub const WM_RBUTTONDOWN: u32 = 0x0204;
    pub const WM_RBUTTONUP: u32 = 0x0205;
    pub const WM_MBUTTONDOWN: u32 = 0x0207;
    pub const WM_MBUTTONUP: u32 = 0x0208;
    pub const WM_MOUSEWHEEL: u32 = 0x020A;
    pub const WM_MOUSEHWHEEL: u32 = 0x020E;
    pub const WM_MOUSELEAVE: u32 = 0x02A3;
    pub const WM_DPICHANGED: u32 = 0x02E0;
    pub const WM_THEMECHANGED: u32 = 0x031A;
    pub const WM_QUIT: u32 = 0x0012;
    pub const WM_APP: u32 = 0x8000;

    pub const WS_POPUP: u32 = 0x8000_0000;
    pub const WS_THICKFRAME: u32 = 0x0004_0000;
    pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
    pub const WS_CLIPCHILDREN: u32 = 0x0200_0000;
    pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
    pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    pub const WS_EX_LAYERED: u32 = 0x0008_0000;
    pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    pub const GWL_EXSTYLE: i32 = -20;

    pub const HTCLIENT: isize = 1;
    pub const HTTRANSPARENT: isize = -1;
    pub const HTCAPTION: usize = 2;
    pub const MA_NOACTIVATE: isize = 3;

    pub const SW_HIDE: i32 = 0;
    pub const SW_MAXIMIZE: i32 = 3;
    pub const SW_RESTORE: i32 = 9;

    pub const SWP_NOZORDER: u32 = 0x0004;
    pub const SWP_NOACTIVATE: u32 = 0x0010;

    pub const PM_REMOVE: u32 = 0x0001;
    pub const QS_ALLINPUT: u32 = 0x04FF;
    pub const MWMO_INPUTAVAILABLE: u32 = 0x0004;
    pub const INFINITE: u32 = 0xFFFF_FFFF;
    pub const ULW_ALPHA: u32 = 0x0000_0002;
    pub const TME_LEAVE: u32 = 0x0000_0002;
    pub const MAPVK_VK_TO_CHAR: u32 = 2;
    pub const SRCCOPY: u32 = 0x00CC_0020;

    pub const VK_BACK: u16 = 0x08;
    pub const VK_TAB: u16 = 0x09;
    pub const VK_RETURN: u16 = 0x0D;
    pub const VK_SHIFT: u16 = 0x10;
    pub const VK_CONTROL: u16 = 0x11;
    pub const VK_MENU: u16 = 0x12;
    pub const VK_PAUSE: u16 = 0x13;
    pub const VK_CAPITAL: u16 = 0x14;
    pub const VK_ESCAPE: u16 = 0x1B;
    pub const VK_PRIOR: u16 = 0x21;
    pub const VK_NEXT: u16 = 0x22;
    pub const VK_END: u16 = 0x23;
    pub const VK_HOME: u16 = 0x24;
    pub const VK_LEFT: u16 = 0x25;
    pub const VK_UP: u16 = 0x26;
    pub const VK_RIGHT: u16 = 0x27;
    pub const VK_DOWN: u16 = 0x28;
    pub const VK_INSERT: u16 = 0x2D;
    pub const VK_DELETE: u16 = 0x2E;
    pub const VK_LWIN: u16 = 0x5B;
    pub const VK_RWIN: u16 = 0x5C;
    pub const VK_APPS: u16 = 0x5D;
    pub const VK_F1: u16 = 0x70;
    pub const VK_F24: u16 = 0x87;
    pub const VK_SCROLL: u16 = 0x91;
}

/// Our wake-up message on the hidden message window.
const WM_WAKE: u32 = c::WM_APP + 1;

fn hw(x: isize) -> HWND {
    x as HWND
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ------------------------------------------------------------ threading

static UI_THREAD: AtomicU32 = AtomicU32::new(0);
static MSG_HWND: AtomicIsize = AtomicIsize::new(0);
static WOKEN: AtomicBool = AtomicBool::new(false);
static EXIT: AtomicBool = AtomicBool::new(false);
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

type Task = Box<dyn FnOnce() + Send>;

fn queue() -> &'static Mutex<VecDeque<Task>> {
    static Q: OnceLock<Mutex<VecDeque<Task>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

pub fn is_ui_thread() -> bool {
    let t = UI_THREAD.load(Ordering::SeqCst);
    // SAFETY: no arguments.
    t != 0 && t == unsafe { GetCurrentThreadId() }
}

/// Queues `f` for the UI thread, in order, and wakes it.
pub fn post(f: Task) -> ShellResult<()> {
    queue().lock().push_back(f);
    wake();
    Ok(())
}

fn wake() {
    if WOKEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let h = MSG_HWND.load(Ordering::SeqCst);
    if h != 0 {
        // SAFETY: posting to our own message window.
        unsafe { PostMessageW(hw(h), WM_WAKE, 0, 0) };
    }
}

fn drain_queue() {
    WOKEN.store(false, Ordering::SeqCst);
    // One batch at a time, so a task that posts more cannot starve input.
    let batch: Vec<Task> = queue().lock().drain(..).collect();
    for task in batch {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)).is_err() {
            eprintln!("[aevaleron] a UI task panicked");
        }
    }
}

/// Ends the loop; `run` returns `code`.
pub fn request_exit(code: i32) {
    EXIT_CODE.store(code, Ordering::SeqCst);
    EXIT.store(true, Ordering::SeqCst);
    wake();
}

struct Proxy;

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> std::result::Result<(), EventLoopError> {
        request_exit(0);
        Ok(())
    }

    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> std::result::Result<(), EventLoopError> {
        let _ = post(event);
        Ok(())
    }
}

// --------------------------------------------------------------- specs

/// How the next window is made. Set around a page's construction with
/// `create_with`.
#[derive(Clone, Debug)]
pub struct Spec {
    pub label: String,
    /// Per-pixel alpha (see the module docs); else opaque with DWM corners.
    pub layered: bool,
    /// Physical pixels.
    pub rect: (i32, i32, i32, i32),
    pub maximizable: bool,
    /// Clicks never activate it.
    pub no_activate: bool,
    pub title: String,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            label: String::new(),
            layered: true,
            rect: (0, 0, 1, 1),
            maximizable: false,
            no_activate: false,
            title: "Aevaleron".into(),
        }
    }
}

thread_local! {
    static NEXT: RefCell<Option<Spec>> = const { RefCell::new(None) };
    static WINS: RefCell<HashMap<isize, Weak<Win>>> = RefCell::new(HashMap::new());
    static LAST: RefCell<Option<Rc<Win>>> = const { RefCell::new(None) };
    static DISPATCHING: Cell<bool> = const { Cell::new(false) };
    static PENDING: RefCell<VecDeque<(isize, WindowEvent)>> = const { RefCell::new(VecDeque::new()) };
}

/// Builds a page with `make` (a Slint component's `new`), its window made
/// from `spec`. Returns what `make` returned and the window's HWND.
pub fn create_with<T>(spec: Spec, make: impl FnOnce() -> T) -> (T, isize) {
    NEXT.with(|n| *n.borrow_mut() = Some(spec));
    let out = make();
    NEXT.with(|n| *n.borrow_mut() = None);
    let hwnd = LAST
        .with(|l| l.borrow_mut().take())
        .map(|w| w.hwnd.get())
        .unwrap_or(0);
    (out, hwnd)
}

// ------------------------------------------------------------ the window

/// A 32-bit top-down DIB section and its memory DC.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Surface> {
        // SAFETY: GDI calls with valid arguments; failures return null.
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(std::ptr::null_mut(), screen);
            if dc.is_null() {
                return None;
            }
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, 0, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Surface {
                dc,
                bmp,
                old,
                bits: bits as *mut u32,
                w,
                h,
            })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: the objects this surface created.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// Information about a key press, for a page's key hook.
#[derive(Clone, Debug)]
pub struct KeyPress {
    pub vk: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub repeat: bool,
    /// The unshifted character the key types, lowercase, if any.
    pub ch: Option<char>,
}

pub type KeyHook = Rc<dyn Fn(&KeyPress) -> bool>;

pub struct Win {
    window: slint::Window,
    renderer: SoftwareRenderer,
    hwnd: Cell<isize>,
    label: String,
    layered: bool,
    size: Cell<slint::PhysicalSize>,
    scale: Cell<f32>,
    dirty: Cell<bool>,
    /// The next frame repaints and presents the whole surface: a new DIB
    /// holds nothing yet, and a layered window's first update must cover
    /// all of it. Every other frame repaints and presents only what changed.
    full_next: Cell<bool>,
    surface: RefCell<Option<Surface>>,
    tracking: Cell<bool>,
    buttons: Cell<u8>,
    last_pos: Cell<LogicalPosition>,
    surrogate: Cell<u16>,
    skip_char: Cell<bool>,
    key_hook: RefCell<Option<KeyHook>>,
    background: Cell<u32>,
    /// The mouse passes through the whole window right now, because the
    /// pointer is over a pixel that is only shadow (see "the shadow and
    /// the mouse").
    through: Cell<bool>,
}

impl WindowAdapter for Win {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> slint::PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn slint::platform::Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.dirty.set(true);
        wake();
    }

    // Showing and hiding belong to the window manager (windows/flags.rs),
    // which works on the HWND; Slint's own show() only records the wish.
    fn set_visible(&self, _visible: bool) -> std::result::Result<(), PlatformError> {
        Ok(())
    }

    fn position(&self) -> Option<slint::PhysicalPosition> {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: our window, a valid out pointer.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hw(self.hwnd.get()), &mut r)
        };
        Some(slint::PhysicalPosition::new(r.left, r.top))
    }

    fn set_position(&self, position: slint::WindowPosition) {
        let p = position.to_physical(self.scale.get());
        // SAFETY: our window.
        unsafe {
            SetWindowPos(
                hw(self.hwnd.get()),
                std::ptr::null_mut(),
                p.x,
                p.y,
                0,
                0,
                0x0001 | c::SWP_NOZORDER | c::SWP_NOACTIVATE,
            )
        };
    }

    fn set_size(&self, size: slint::WindowSize) {
        let s = size.to_physical(self.scale.get());
        // SAFETY: our window.
        unsafe {
            SetWindowPos(
                hw(self.hwnd.get()),
                std::ptr::null_mut(),
                0,
                0,
                s.width as i32,
                s.height as i32,
                0x0002 | c::SWP_NOZORDER | c::SWP_NOACTIVATE,
            )
        };
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        let h = self.hwnd.get();
        WINS.with(|w| {
            if let Ok(mut m) = w.try_borrow_mut() {
                m.remove(&h);
            }
        });
        super::forget_label(&self.label, h);
        // SAFETY: IsWindow accepts any value; DestroyWindow on our own.
        unsafe {
            if IsWindow(hw(h)) != 0 {
                DestroyWindow(hw(h));
            }
        }
    }
}

fn class_name() -> &'static [u16] {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| wide("AevaleronWindow"))
}

/// The number winresource gives the icon build.rs embeds.
const ICON_ID: usize = 1;

/// The exe's icon at a system size. The class carries it, so every window of
/// ours has it wherever Windows shows a window's icon. Never freed: the class
/// lives as long as the process.
fn app_icon(width: SYSTEM_METRICS_INDEX, height: SYSTEM_METRICS_INDEX) -> HICON {
    // SAFETY: a resource id in place of a name, from our own module.
    unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            ICON_ID as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(width),
            GetSystemMetrics(height),
            LR_DEFAULTCOLOR,
        )
    }
}

fn register_classes() {
    // SAFETY: registering window classes with our own procedures.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = inst;
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        wc.hIcon = app_icon(SM_CXICON, SM_CYICON);
        wc.hIconSm = app_icon(SM_CXSMICON, SM_CYSMICON);
        wc.lpszClassName = class_name().as_ptr();
        RegisterClassExW(&wc);

        let msg_class = wide("AevaleronMessages");
        let mut mc: WNDCLASSEXW = std::mem::zeroed();
        mc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        mc.lpfnWndProc = Some(msgproc);
        mc.hInstance = inst;
        mc.lpszClassName = msg_class.as_ptr();
        RegisterClassExW(&mc);
        // HWND_MESSAGE: a window that only receives posted messages.
        let hwnd = CreateWindowExW(
            0,
            msg_class.as_ptr(),
            msg_class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            -3isize as HWND,
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        MSG_HWND.store(hwnd as isize, Ordering::SeqCst);
    }
}

fn create_adapter() -> std::result::Result<Rc<Win>, PlatformError> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let spec = NEXT.with(|n| n.borrow().clone()).unwrap_or_else(|| Spec {
        label: format!("slint-{}", SEQ.fetch_add(1, Ordering::SeqCst)),
        ..Spec::default()
    });
    let mut ex = c::WS_EX_TOPMOST | c::WS_EX_TOOLWINDOW;
    if spec.layered {
        ex |= c::WS_EX_LAYERED;
    }
    if spec.no_activate {
        ex |= c::WS_EX_NOACTIVATE;
    }
    let mut style = c::WS_POPUP | c::WS_CLIPCHILDREN;
    if !spec.layered {
        // The frame is what DWM rounds and shadows; WM_NCCALCSIZE hides it.
        style |= c::WS_THICKFRAME;
    }
    if spec.maximizable {
        style |= c::WS_MAXIMIZEBOX;
    }
    let title = wide(&spec.title);
    let (x, y, w, h) = spec.rect;
    // SAFETY: our registered class; the window starts hidden.
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            class_name().as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            w.max(1),
            h.max(1),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    } as isize;
    if hwnd == 0 {
        return Err(PlatformError::Other("CreateWindowExW failed".into()));
    }
    if !spec.layered {
        dwm_frame(hwnd);
    }
    let scale = dpi_scale(hwnd);
    let size = client_size(hwnd);
    let win = Rc::new_cyclic(|weak: &Weak<Win>| {
        let adapter: Weak<dyn WindowAdapter> = weak.clone();
        Win {
            window: slint::Window::new(adapter),
            // The DIB keeps the last frame, so Slint repaints only what
            // changed: a pointer gliding over a display-sized overlay costs
            // its own few pixels, not the whole screen, every frame.
            renderer: SoftwareRenderer::new_with_repaint_buffer_type(
                RepaintBufferType::ReusedBuffer,
            ),
            hwnd: Cell::new(hwnd),
            label: spec.label.clone(),
            layered: spec.layered,
            size: Cell::new(size),
            scale: Cell::new(scale),
            dirty: Cell::new(true),
            full_next: Cell::new(true),
            surface: RefCell::new(None),
            tracking: Cell::new(false),
            buttons: Cell::new(0),
            last_pos: Cell::new(LogicalPosition::new(0.0, 0.0)),
            surrogate: Cell::new(0),
            skip_char: Cell::new(false),
            key_hook: RefCell::new(None),
            background: Cell::new(super::sys::theme_background()),
            through: Cell::new(false),
        }
    });
    WINS.with(|m| m.borrow_mut().insert(hwnd, Rc::downgrade(&win)));
    LAST.with(|l| *l.borrow_mut() = Some(win.clone()));
    super::register_label(&spec.label, hwnd);
    // The first scale and size, once the component that owns this window
    // exists.
    let _ = post(Box::new(move || {
        if let Some(w) = find(hwnd) {
            let s = w.scale.get();
            w.dispatch(WindowEvent::ScaleFactorChanged { scale_factor: s });
            let sz = w.size.get();
            w.dispatch(WindowEvent::Resized {
                size: LogicalSize::new(sz.width as f32 / s, sz.height as f32 / s),
            });
            w.dirty.set(true);
        }
    }));
    Ok(win)
}

/// Windows 11 rounds and shadows the opaque windows. Its border line is
/// turned off (sys::frame_border): a surface is set apart by its shadow,
/// not by an outline. The frame is light, to match the paper pages.
fn dwm_frame(hwnd: isize) {
    let round: i32 = 2; // DWMWCP_ROUND
    let border: u32 = super::sys::frame_border();
    let dark: i32 = 0;
    // SAFETY: attributes with their documented sizes; unsupported ones
    // (Windows 10) fail harmlessly.
    unsafe {
        DwmSetWindowAttribute(hw(hwnd), 33, &round as *const i32 as *const _, 4);
        DwmSetWindowAttribute(hw(hwnd), 34, &border as *const u32 as *const _, 4);
        DwmSetWindowAttribute(hw(hwnd), 20, &dark as *const i32 as *const _, 4);
    }
}

fn dpi_scale(hwnd: isize) -> f32 {
    if let Some(s) = crate::windows::screen::forced_scale() {
        return s as f32;
    }
    // SAFETY: our window.
    let dpi = unsafe { GetDpiForWindow(hw(hwnd)) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

fn client_size(hwnd: isize) -> slint::PhysicalSize {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: our window, a valid out pointer.
    unsafe { GetClientRect(hw(hwnd), &mut r) };
    slint::PhysicalSize::new(
        (r.right - r.left).max(0) as u32,
        (r.bottom - r.top).max(0) as u32,
    )
}

fn find(hwnd: isize) -> Option<Rc<Win>> {
    WINS.with(|m| m.try_borrow().ok()?.get(&hwnd)?.upgrade())
}

/// Whether this is one of the shell's windows, on the UI thread: its
/// hit test (see "the shadow and the mouse") is then the one to ask.
pub fn owns(hwnd: isize) -> bool {
    find(hwnd).is_some()
}

fn all_windows() -> Vec<Rc<Win>> {
    WINS.with(|m| {
        m.try_borrow()
            .map(|m| m.values().filter_map(Weak::upgrade).collect())
            .unwrap_or_default()
    })
}

impl Win {
    /// Slint events never nest: one that arrives while another is being
    /// handled (a SetWindowPos inside a callback sends WM_SIZE at once)
    /// waits for it to finish.
    fn dispatch(&self, e: WindowEvent) {
        if DISPATCHING.with(Cell::get) {
            PENDING.with(|p| p.borrow_mut().push_back((self.hwnd.get(), e)));
            return;
        }
        DISPATCHING.with(|d| d.set(true));
        self.window.dispatch_event(e);
        loop {
            let next = PENDING.with(|p| p.borrow_mut().pop_front());
            let Some((h, e)) = next else {
                break;
            };
            if let Some(w) = find(h) {
                w.window.dispatch_event(e);
            }
        }
        DISPATCHING.with(|d| d.set(false));
    }

    fn logical(&self, lparam: LPARAM) -> LogicalPosition {
        let x = (lparam & 0xFFFF) as i16 as f32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
        let s = self.scale.get();
        LogicalPosition::new(x / s, y / s)
    }

    fn visible(&self) -> bool {
        // SAFETY: IsWindowVisible accepts any value.
        unsafe { IsWindowVisible(hw(self.hwnd.get())) != 0 }
    }

    /// Draws and presents when something changed.
    fn render(&self) {
        let animating = self.window.has_active_animations();
        if !(self.dirty.get() || animating) || !self.visible() {
            return;
        }
        let hwnd = self.hwnd.get();
        let size = client_size(hwnd);
        if size != self.size.get() {
            self.resized(size);
        }
        let (w, h) = (size.width as usize, size.height as usize);
        if w == 0 || h == 0 {
            return;
        }
        self.dirty.set(false);
        let mut surf = self.surface.borrow_mut();
        if surf.as_ref().map(|s| (s.w, s.h)) != Some((w as i32, h as i32)) {
            *surf = Surface::new(w as i32, h as i32);
            self.full_next.set(true);
        }
        let Some(s) = surf.as_ref() else {
            return;
        };
        let full = self.full_next.replace(false);
        if full {
            // A fresh DIB: paint all of it once, then go back to repainting
            // only what changed.
            self.renderer
                .set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        }
        // Slint draws straight into the DIB the OS reads: one frame in
        // memory per window, not two, and no copy.
        // SAFETY: the DIB holds w*h 32-bit pixels, and Bgra is one u32.
        let out = unsafe { std::slice::from_raw_parts_mut(s.bits.cast::<Bgra>(), w * h) };
        let began = Instant::now();
        let region = aeval_raster::render(&self.renderer, out, w);
        frames::note(began.elapsed());
        if full {
            self.renderer
                .set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
        }
        // A resize from another thread since the size was read: draw again
        // at the new size rather than put the old one back.
        if client_size(hwnd) != size {
            self.dirty.set(true);
            self.full_next.set(true);
            return;
        }
        // What to hand the OS: the whole surface, or the box round what
        // was repainted (nothing at all when nothing changed).
        let rect = if full {
            RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            }
        } else {
            let o = region.bounding_box_origin();
            let z = region.bounding_box_size();
            if z.width == 0 || z.height == 0 {
                return;
            }
            RECT {
                left: o.x.max(0),
                top: o.y.max(0),
                right: (o.x + z.width as i32).min(w as i32),
                bottom: (o.y + z.height as i32).min(h as i32),
            }
        };
        if self.layered {
            let sz = SIZE {
                cx: w as i32,
                cy: h as i32,
            };
            let origin = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: 1,
            };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: std::ptr::null_mut(),
                pptDst: std::ptr::null(),
                psize: &sz,
                hdcSrc: s.dc,
                pptSrc: &origin,
                crKey: 0,
                pblend: &blend,
                dwFlags: c::ULW_ALPHA,
                prcDirty: &rect,
            };
            // SAFETY: a layered window of ours, a DC holding a w*h DIB, and
            // a dirty rectangle inside it.
            let ok = unsafe { UpdateLayeredWindowIndirect(hw(hwnd), &info) };
            if ok == 0 {
                // Refused (a first update that was not whole): the next
                // frame sends everything.
                self.dirty.set(true);
                self.full_next.set(true);
            } else if full {
                // A window that has just appeared (or changed size) may
                // have put its shadow under a pointer that is not moving.
                drop(surf);
                self.settle_pointer();
            }
        } else {
            let (x, y) = (rect.left, rect.top);
            let (rw, rh) = (rect.right - rect.left, rect.bottom - rect.top);
            // SAFETY: our window's DC, released at once.
            unsafe {
                let dc = GetDC(hw(hwnd));
                BitBlt(dc, x, y, rw, rh, s.dc, x, y, c::SRCCOPY);
                ReleaseDC(hw(hwnd), dc);
            }
        }
    }

    fn resized(&self, size: slint::PhysicalSize) {
        self.size.set(size);
        let s = self.scale.get();
        self.dispatch(WindowEvent::Resized {
            size: LogicalSize::new(size.width as f32 / s, size.height as f32 / s),
        });
        self.dirty.set(true);
    }

    /// What this window shows under a point of the screen.
    fn under(&self, mut pt: POINT) -> Under {
        let hwnd = self.hwnd.get();
        let screen = pt;
        // SAFETY: our window, a valid point.
        unsafe { ScreenToClient(hw(hwnd), &mut pt) };
        let Ok(surf) = self.surface.try_borrow() else {
            return Under::Solid;
        };
        let Some(s) = surf.as_ref() else {
            return Under::Outside;
        };
        if pt.x < 0 || pt.y < 0 || pt.x >= s.w || pt.y >= s.h {
            return Under::Outside;
        }
        // SAFETY: the DIB holds w*h pixels and the point is inside it.
        let pixel = unsafe { *s.bits.add(pt.y as usize * s.w as usize + pt.x as usize) };
        if pixel >> 24 == 0 {
            Under::Clear
        } else if crate::ui::glass::only_shadow(hwnd, pt.x, pt.y, pixel) {
            // A window's resize band lies in its shadow (windows/flags.rs).
            // Passed through, the band could never be reached from outside:
            // the window would hear nothing from the mouse there.
            if crate::windows::flags::on_resize_band(hwnd, screen.x, screen.y) {
                Under::Solid
            } else {
                Under::Shadow
            }
        } else {
            Under::Solid
        }
    }

    /// Lets the mouse through the whole window, or takes it back.
    fn pass(&self, on: bool) {
        if self.through.get() == on {
            return;
        }
        let hwnd = hw(self.hwnd.get());
        // SAFETY: our window's extended style, read and written whole.
        let ex = unsafe { GetWindowLongPtrW(hwnd, c::GWL_EXSTYLE) } as u32;
        if on {
            if ex & c::WS_EX_TRANSPARENT != 0 {
                // Click-through already, for its own reason (the pointer's
                // window, windows/flags.rs): that owner keeps the bit.
                return;
            }
            // SAFETY: as above.
            unsafe {
                SetWindowLongPtrW(hwnd, c::GWL_EXSTYLE, (ex | c::WS_EX_TRANSPARENT) as isize)
            };
            self.through.set(true);
            watch_pointer();
        } else {
            self.through.set(false);
            // Whoever else wants the whole window click-through (the
            // pointer's window and the agents card through buddy.rs, a
            // window flagged in windows/flags.rs) keeps the bit.
            let kept = owner_through(self.hwnd.get())
                || crate::windows::flags::is_click_through(&self.label);
            if !kept {
                // SAFETY: as above.
                unsafe {
                    SetWindowLongPtrW(hwnd, c::GWL_EXSTYLE, (ex & !c::WS_EX_TRANSPARENT) as isize)
                };
            }
        }
    }

    /// Puts the click-through bit back when the shadow wants it and
    /// something else cleared it meanwhile (an owner taking the mouse back
    /// for its own reason does not know about the shadow).
    fn hold_through(&self) {
        let hwnd = hw(self.hwnd.get());
        // SAFETY: our window's extended style, read and written whole.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, c::GWL_EXSTYLE) as u32;
            if ex & c::WS_EX_TRANSPARENT == 0 {
                SetWindowLongPtrW(hwnd, c::GWL_EXSTYLE, (ex | c::WS_EX_TRANSPARENT) as isize);
            }
        }
    }

    /// Looks at where the pointer is now and lets the mouse through, or
    /// not, to match.
    fn settle_pointer(&self) {
        if !self.layered {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: a valid out pointer.
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return;
        }
        self.pass(passes(self.under(pt), self.buttons.get() != 0));
    }

    /// Frees the pixels of a hidden window; showing it draws them again.
    fn release(&self) {
        self.pass(false);
        *self.surface.borrow_mut() = None;
        self.dirty.set(true);
        self.full_next.set(true);
    }

    fn paint(&self) {
        let hwnd = hw(self.hwnd.get());
        // SAFETY: WM_PAINT handling on our own window.
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let surf = self.surface.borrow();
            match surf.as_ref() {
                Some(s) if !self.layered => {
                    BitBlt(dc, 0, 0, s.w, s.h, s.dc, 0, 0, c::SRCCOPY);
                }
                None if !self.layered => {
                    let brush = CreateSolidBrush(self.background.get());
                    FillRect(dc, &ps.rcPaint, brush);
                    DeleteObject(brush);
                    self.dirty.set(true);
                    wake();
                }
                _ => {}
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn release_modifiers(&self) {
        for k in [Key::Shift, Key::Control, Key::Alt, Key::Meta] {
            self.dispatch(WindowEvent::KeyReleased { text: k.into() });
        }
    }

    fn key_down(&self, vk: u16, lparam: LPARAM, sys: bool) -> bool {
        let repeat = lparam & (1 << 30) != 0;
        let down = |k: u16| {
            // SAFETY: reads the thread's key state.
            unsafe { GetKeyState(i32::from(k)) < 0 }
        };
        let ctrl = down(c::VK_CONTROL);
        let alt = down(c::VK_MENU);
        let shift = down(c::VK_SHIFT);
        let meta = down(c::VK_LWIN) || down(c::VK_RWIN);
        // SAFETY: a pure table lookup.
        let mapped = unsafe { MapVirtualKeyW(u32::from(vk), c::MAPVK_VK_TO_CHAR) };
        let ch = char::from_u32(mapped & 0x7FFF_FFFF)
            .filter(|c| !c.is_control())
            .map(|c| c.to_ascii_lowercase());
        self.skip_char.set(false);
        let hook = self.key_hook.borrow().clone();
        if let Some(hook) = hook {
            let press = KeyPress {
                vk,
                ctrl,
                alt,
                shift,
                meta,
                repeat,
                ch,
            };
            if hook(&press) {
                self.skip_char.set(true);
                return true;
            }
        }
        if let Some(k) = special(vk, shift) {
            let text: slint::SharedString = k.into();
            self.dispatch(if repeat {
                WindowEvent::KeyPressRepeated { text }
            } else {
                WindowEvent::KeyPressed { text }
            });
            // Alt+F4 still reaches DefWindowProc and closes as before.
            return !(sys && vk == 0x73);
        }
        // With Ctrl or Alt (not both: that is AltGr typing) the character
        // never arrives as WM_CHAR, so it goes from here.
        if ctrl != alt {
            if let Some(ch) = ch {
                let text: slint::SharedString = ch.to_string().into();
                self.dispatch(WindowEvent::KeyPressed { text: text.clone() });
                self.dispatch(WindowEvent::KeyReleased { text });
                self.skip_char.set(true);
                return true;
            }
        }
        false
    }

    fn key_up(&self, vk: u16) {
        // SAFETY: as in key_down.
        let shift = unsafe { GetKeyState(i32::from(c::VK_SHIFT)) < 0 };
        if let Some(k) = special(vk, shift) {
            self.dispatch(WindowEvent::KeyReleased { text: k.into() });
        }
    }

    fn char_in(&self, unit: u16) {
        if self.skip_char.replace(false) {
            return;
        }
        let ch = if (0xD800..0xDC00).contains(&unit) {
            self.surrogate.set(unit);
            return;
        } else if (0xDC00..0xE000).contains(&unit) {
            let hi = self.surrogate.replace(0);
            char::decode_utf16([hi, unit]).next().and_then(|r| r.ok())
        } else {
            char::from_u32(u32::from(unit))
        };
        let Some(ch) = ch.filter(|c| !c.is_control()) else {
            return;
        };
        let text: slint::SharedString = ch.to_string().into();
        self.dispatch(WindowEvent::KeyPressed { text: text.clone() });
        self.dispatch(WindowEvent::KeyReleased { text });
    }

    fn button(&self, button: PointerEventButton, down: bool, lparam: LPARAM) {
        let position = self.logical(lparam);
        self.last_pos.set(position);
        let bit = match button {
            PointerEventButton::Left => 1,
            PointerEventButton::Right => 2,
            _ => 4,
        };
        let hwnd = hw(self.hwnd.get());
        if down {
            if self.buttons.get() == 0 {
                // SAFETY: our window takes the mouse while a button is held.
                unsafe { SetCapture(hwnd) };
            }
            self.buttons.set(self.buttons.get() | bit);
            self.dispatch(WindowEvent::PointerPressed { position, button });
        } else {
            self.buttons.set(self.buttons.get() & !bit);
            if self.buttons.get() == 0 {
                // SAFETY: releasing our own capture.
                unsafe { ReleaseCapture() };
            }
            self.dispatch(WindowEvent::PointerReleased { position, button });
        }
    }
}

fn special(vk: u16, shift: bool) -> Option<Key> {
    Some(match vk {
        c::VK_BACK => Key::Backspace,
        c::VK_TAB if shift => Key::Backtab,
        c::VK_TAB => Key::Tab,
        c::VK_RETURN => Key::Return,
        c::VK_ESCAPE => Key::Escape,
        c::VK_DELETE => Key::Delete,
        c::VK_SHIFT => Key::Shift,
        c::VK_CONTROL => Key::Control,
        c::VK_MENU => Key::Alt,
        c::VK_CAPITAL => Key::CapsLock,
        c::VK_LWIN | c::VK_RWIN => Key::Meta,
        c::VK_LEFT => Key::LeftArrow,
        c::VK_RIGHT => Key::RightArrow,
        c::VK_UP => Key::UpArrow,
        c::VK_DOWN => Key::DownArrow,
        c::VK_HOME => Key::Home,
        c::VK_END => Key::End,
        c::VK_PRIOR => Key::PageUp,
        c::VK_NEXT => Key::PageDown,
        c::VK_INSERT => Key::Insert,
        c::VK_PAUSE => Key::Pause,
        c::VK_SCROLL => Key::ScrollLock,
        c::VK_APPS => Key::Menu,
        f @ c::VK_F1..=c::VK_F24 => FKEYS[(f - c::VK_F1) as usize],
        _ => return None,
    })
}

const FKEYS: [Key; 24] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
    Key::F13,
    Key::F14,
    Key::F15,
    Key::F16,
    Key::F17,
    Key::F18,
    Key::F19,
    Key::F20,
    Key::F21,
    Key::F22,
    Key::F23,
    Key::F24,
];

unsafe extern "system" fn msgproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_WAKE {
        drain_queue();
        render_dirty();
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd as isize;
    if msg == c::WM_NCCALCSIZE && wp != 0 {
        // The client area is the whole window: no visible frame. A
        // maximized window would hang its frame off the screen, so it
        // keeps that much inside.
        if IsZoomed(hwnd) != 0 {
            let p = lp as *mut RECT;
            let inset = (8.0 * dpi_scale(key)) as i32;
            (*p).left += inset;
            (*p).top += inset;
            (*p).right -= inset;
            (*p).bottom -= inset;
        }
        return 0;
    }
    let Some(w) = find(key) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        c::WM_NCHITTEST => {
            // A glass plate's soft shadow must not eat a click: see "the
            // shadow and the mouse". The answer here covers a window of
            // ours underneath; the switch covers every other program.
            if w.layered {
                let pt = POINT {
                    x: (lp & 0xFFFF) as i16 as i32,
                    y: ((lp >> 16) & 0xFFFF) as i16 as i32,
                };
                let through = passes(w.under(pt), w.buttons.get() != 0);
                w.pass(through);
                if through {
                    return c::HTTRANSPARENT;
                }
            }
            return c::HTCLIENT;
        }
        c::WM_ERASEBKGND => return 1,
        c::WM_PAINT => {
            w.paint();
            return 0;
        }
        c::WM_MOUSEACTIVATE => {
            let ex = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, -20);
            if ex as u32 & c::WS_EX_NOACTIVATE != 0 {
                return c::MA_NOACTIVATE;
            }
        }
        c::WM_SHOWWINDOW => {
            if wp != 0 {
                w.dirty.set(true);
                wake();
            } else {
                w.release();
            }
            crate::ui::glass::window_shown(key, wp != 0);
            shown_changed(&w, wp != 0);
        }
        c::WM_SIZE => {
            let size = slint::PhysicalSize::new((lp & 0xFFFF) as u32, ((lp >> 16) & 0xFFFF) as u32);
            if size != w.size.get() {
                w.resized(size);
                wake();
            }
            crate::ui::glass::window_resized(key);
            super::window_event(
                &w.label,
                key,
                super::WindowEvent::Resized(super::PhysicalSize::new(size.width, size.height)),
            );
        }
        c::WM_MOVE => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            crate::ui::glass::window_moved(key);
            super::window_event(
                &w.label,
                key,
                super::WindowEvent::Moved(super::PhysicalPosition::new(x, y)),
            );
        }
        c::WM_DPICHANGED => {
            let scale = ((wp >> 16) & 0xFFFF) as f32 / 96.0;
            w.scale.set(scale);
            w.dispatch(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            let r = &*(lp as *const RECT);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                c::SWP_NOZORDER | c::SWP_NOACTIVATE,
            );
            w.dirty.set(true);
            crate::ui::glass::window_resized(key);
            super::window_event(
                &w.label,
                key,
                super::WindowEvent::ScaleFactorChanged {
                    scale_factor: f64::from(scale),
                },
            );
            return 0;
        }
        c::WM_SETFOCUS => {
            w.dispatch(WindowEvent::WindowActiveChanged(true));
            super::window_event(&w.label, key, super::WindowEvent::Focused(true));
        }
        c::WM_KILLFOCUS => {
            w.release_modifiers();
            w.dispatch(WindowEvent::WindowActiveChanged(false));
            super::window_event(&w.label, key, super::WindowEvent::Focused(false));
        }
        c::WM_SETTINGCHANGE => {
            super::sys::settings_changed(lp);
        }
        c::WM_SYSCOLORCHANGE | c::WM_THEMECHANGED => {
            super::sys::colours_changed();
        }
        c::WM_MOUSEMOVE => {
            if !w.tracking.get() {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: c::TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut t);
                w.tracking.set(true);
            }
            let position = w.logical(lp);
            w.last_pos.set(position);
            w.dispatch(WindowEvent::PointerMoved { position });
            return 0;
        }
        c::WM_MOUSELEAVE => {
            w.tracking.set(false);
            w.dispatch(WindowEvent::PointerExited);
            return 0;
        }
        c::WM_LBUTTONDOWN => {
            w.button(PointerEventButton::Left, true, lp);
            return 0;
        }
        c::WM_LBUTTONUP => {
            w.button(PointerEventButton::Left, false, lp);
            return 0;
        }
        c::WM_RBUTTONDOWN => {
            w.button(PointerEventButton::Right, true, lp);
            return 0;
        }
        c::WM_RBUTTONUP => {
            w.button(PointerEventButton::Right, false, lp);
            return 0;
        }
        c::WM_MBUTTONDOWN => {
            w.button(PointerEventButton::Middle, true, lp);
            return 0;
        }
        c::WM_MBUTTONUP => {
            w.button(PointerEventButton::Middle, false, lp);
            return 0;
        }
        c::WM_MOUSEWHEEL | c::WM_MOUSEHWHEEL => {
            let mut pt = POINT {
                x: (lp & 0xFFFF) as i16 as i32,
                y: ((lp >> 16) & 0xFFFF) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            let s = w.scale.get();
            let position = LogicalPosition::new(pt.x as f32 / s, pt.y as f32 / s);
            let delta = ((wp >> 16) & 0xFFFF) as i16 as f32 / 120.0 * 60.0;
            let (dx, dy) = if msg == c::WM_MOUSEWHEEL {
                (0.0, delta)
            } else {
                (-delta, 0.0)
            };
            w.dispatch(WindowEvent::PointerScrolled {
                position,
                delta_x: dx,
                delta_y: dy,
            });
            return 0;
        }
        c::WM_KEYDOWN | c::WM_SYSKEYDOWN => {
            if w.key_down(wp as u16, lp, msg == c::WM_SYSKEYDOWN) {
                return 0;
            }
        }
        c::WM_KEYUP | c::WM_SYSKEYUP => {
            w.key_up(wp as u16);
        }
        c::WM_CHAR => {
            w.char_in(wp as u16);
            return 0;
        }
        c::WM_SYSCHAR => return 0,
        c::WM_CLOSE => {
            DestroyWindow(hwnd);
            return 0;
        }
        c::WM_DESTROY => {
            note_through(key, false);
            shown_changed(&w, false);
            crate::ui::glass::window_gone(key);
            super::forget_label(&w.label, key);
            super::window_event(&w.label, key, super::WindowEvent::Destroyed);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn render_dirty() {
    for w in all_windows() {
        w.render();
    }
}

// ------------------------------------------------ the shadow and the mouse
//
// Windows decides which window a click belongs to before any of our code
// runs: a layered window owns every pixel whose alpha is not zero. From
// WM_NCHITTEST we can answer HTTRANSPARENT, but that only hands the click
// on to a window underneath that belongs to this same thread. Over another
// program's window the click is lost. The one switch that passes the mouse
// to another process is WS_EX_TRANSPARENT, and it is for the whole window.
//
// So the moment the pointer is found over a pixel that is only shadow (by
// the hit test Windows sends for every mouse move, or by a look at the
// pointer after a window's first frame), the window is switched to let the
// mouse through. It then hears nothing from the mouse, so a timer watches
// the pointer and takes the switch off as soon as the pointer leaves the
// shadow, for the glass or for anywhere else. The timer runs only while a
// window is in that state: a pointer parked on a shadow costs one
// GetCursorPos per tick, and nothing runs otherwise.

/// What a layered window shows under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Under {
    /// Not over the window, or the window holds no pixels.
    Outside,
    /// A fully clear pixel: Windows passes the mouse by itself.
    Clear,
    /// Only a glass plate's soft shadow.
    Shadow,
    /// Something a person can press.
    Solid,
}

/// The windows whose owner wants the whole window click-through for a
/// reason of its own (`note_through`). The click-through bit has three
/// writers: the shadow watch here, buddy::pass_mouse and windows::flags.
/// Each still writes the bit itself; this is how the watch knows, when the
/// pointer leaves a shadow, that the bit is not its to clear.
fn owners() -> &'static Mutex<std::collections::HashSet<isize>> {
    static O: OnceLock<Mutex<std::collections::HashSet<isize>>> = OnceLock::new();
    O.get_or_init(Default::default)
}

/// An owner says it wants window `hwnd` click-through (`on`), or no
/// longer. Any thread. It still sets or clears the bit itself.
pub fn note_through(hwnd: isize, on: bool) {
    if on {
        owners().lock().insert(hwnd);
    } else {
        owners().lock().remove(&hwnd);
    }
}

fn owner_through(hwnd: isize) -> bool {
    owners().lock().contains(&hwnd)
}

/// Whether the mouse should go through the window: over shadow, and not in
/// the middle of a press that began on the window.
fn passes(under: Under, held: bool) -> bool {
    under == Under::Shadow && !held
}

/// How often the pointer is looked at while a window lets the mouse through.
const WATCH: Duration = Duration::from_millis(30);

thread_local! {
    static WATCHER: slint::Timer = slint::Timer::default();
    static KEEPER: slint::Timer = slint::Timer::default();
    static KEEP: RefCell<Option<Kept>> = const { RefCell::new(None) };
    /// The foreground hook of the `while_shown` job (0: not installed),
    /// and the passes still to run after the last change.
    static KEEP_HOOK: Cell<isize> = const { Cell::new(0) };
    static KEEP_LEFT: Cell<u8> = const { Cell::new(0) };
}

/// The `while_shown` job: how long after its first pass the second one
/// runs, and what.
type Kept = (Duration, Rc<dyn Fn()>);

fn watch_pointer() {
    WATCHER.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, WATCH, watch_tick);
        }
    });
}

fn watch_tick() {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: a valid out pointer.
    let known = unsafe { GetCursorPos(&mut pt) } != 0;
    let mut any = false;
    for w in all_windows() {
        if !w.through.get() {
            continue;
        }
        if known && w.visible() && passes(w.under(pt), false) {
            w.hold_through();
            any = true;
        } else {
            w.pass(false);
        }
    }
    if !any {
        WATCHER.with(slint::Timer::stop);
    }
}

// ----------------------------------------------------- shown and hidden

static ON_SHOWN: OnceLock<fn(&str, bool)> = OnceLock::new();

/// Tells `f` when a page window is shown or hidden, by label, on the UI
/// thread. Set once at start.
pub fn on_shown(f: fn(&str, bool)) {
    let _ = ON_SHOWN.set(f);
}

/// Runs `f` when the order of the windows on screen may have changed,
/// while at least one page window is on screen, and not at all while none
/// is (LIFE-19's "back on top" pass has nothing to do then). On the UI
/// thread.
///
/// Windows takes a window's place on top away when another app comes to
/// the front, so that is the moment to put it back: `f` runs a moment
/// after the foreground window changes, and once more `every` later for an
/// app that settles slowly. It used to run every `every` for as long as
/// any window was shown, which woke the PC every four seconds all night
/// under a card nobody was there to see.
pub fn while_shown(every: Duration, f: impl Fn() + 'static) {
    KEEP.with(|k| *k.borrow_mut() = Some((every, Rc::new(f))));
    keeper_sync(0, false);
}

/// How long after the foreground window changes the first pass runs: the
/// app coming to the front has taken its place by then, and a burst of
/// changes (Alt+Tab held down) is one pass.
const KEEP_SETTLE: Duration = Duration::from_millis(250);

/// The passes that follow one change of the foreground window.
const KEEP_PASSES: u8 = 2;

/// In place of the hook's handle when Windows gave none: the job runs on a
/// plain repeating timer then.
const KEEP_POLLING: isize = -1;

/// After a pass with `left` passes still owed (this one among them): how
/// many are owed now, and how long until the next, if there is one.
fn keeper_after(left: u8, every: Duration) -> (u8, Option<Duration>) {
    let left = left.saturating_sub(1);
    (left, (left > 0).then_some(every))
}

type WinEventProc = unsafe extern "system" fn(isize, u32, isize, i32, i32, u32, u32);

#[link(name = "user32")]
extern "system" {
    fn SetWinEventHook(
        first: u32,
        last: u32,
        module: isize,
        callback: WinEventProc,
        process: u32,
        thread: u32,
        flags: u32,
    ) -> isize;
    fn UnhookWinEvent(hook: isize) -> i32;
}

/// EVENT_SYSTEM_FOREGROUND: the foreground window changed.
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;

/// The foreground window changed (the hook's callback: an out-of-context
/// hook, so this runs on the UI thread, from its message loop).
unsafe extern "system" fn keeper_foreground(
    _hook: isize,
    _event: u32,
    _hwnd: isize,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    keeper_poke();
}

/// The order of the windows may have changed: the job runs soon, and once
/// more after that. A second change before the first pass moves it back.
fn keeper_poke() {
    if KEEP.with(|k| k.try_borrow().map(|k| k.is_none()).unwrap_or(true)) {
        return;
    }
    KEEP_LEFT.with(|l| l.set(KEEP_PASSES));
    KEEPER.with(|t| t.start(slint::TimerMode::SingleShot, KEEP_SETTLE, keeper_pass));
}

fn keeper_pass() {
    let job = KEEP.with(|k| k.try_borrow().ok().and_then(|k| k.clone()));
    let Some((every, f)) = job else {
        return;
    };
    f();
    // Another app at the front is another picture behind the glass.
    crate::backdrop::glance();
    let (left, next) = keeper_after(KEEP_LEFT.with(Cell::get), every);
    KEEP_LEFT.with(|l| l.set(left));
    if let Some(wait) = next {
        KEEPER.with(|t| t.start(slint::TimerMode::SingleShot, wait, keeper_pass));
    }
}

/// Starts or stops the `while_shown` job. `changing` is a window whose
/// visibility is about to become `shown` (Windows says so before it does
/// it); 0 for none. While a window is shown the foreground hook is on, and
/// a window that has just been shown is one more reason for a pass; with
/// none shown the hook is off and nothing is left to wake the thread.
fn keeper_sync(changing: isize, shown: bool) {
    let any = all_windows().iter().any(|w| {
        if w.hwnd.get() == changing {
            shown
        } else {
            w.visible()
        }
    });
    if KEEP.with(|k| k.try_borrow().map(|k| k.is_none()).unwrap_or(true)) {
        return;
    }
    let hook = KEEP_HOOK.with(Cell::get);
    match (any, hook != 0) {
        (true, false) => {
            // SAFETY: an out-of-context hook on this thread, which runs a
            // message loop for as long as the app does; taken off below
            // when the last window hides. Flags 0x0002: not for this
            // process's own windows, which never push ours down.
            let h = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    0,
                    keeper_foreground,
                    0,
                    0,
                    0x0002,
                )
            };
            if h == 0 {
                // No hook to be had: the old way, a pass every `every`.
                let job = KEEP.with(|k| k.try_borrow().ok().and_then(|k| k.clone()));
                if let Some((every, f)) = job {
                    KEEP_HOOK.with(|k| k.set(KEEP_POLLING));
                    KEEPER.with(|t| t.start(slint::TimerMode::Repeated, every, move || f()));
                }
                return;
            }
            KEEP_HOOK.with(|k| k.set(h));
            keeper_poke();
        }
        (false, true) => {
            if hook != KEEP_POLLING {
                // SAFETY: the hook this thread installed.
                unsafe { UnhookWinEvent(hook) };
            }
            KEEP_HOOK.with(|k| k.set(0));
            KEEP_LEFT.with(|l| l.set(0));
            KEEPER.with(slint::Timer::stop);
        }
        (true, true) if shown && changing != 0 && hook != KEEP_POLLING => keeper_poke(),
        _ => {}
    }
}

fn shown_changed(w: &Win, shown: bool) {
    keeper_sync(w.hwnd.get(), shown);
    if let Some(f) = ON_SHOWN.get() {
        f(&w.label, shown);
    }
}

// ---------------------------------------------------------- frame times

/// How long drawing a frame takes, for the smoke run's `frameP95Ms`: a
/// count per quarter millisecond, kept for the life of the process. Two
/// clock reads and one add a frame.
pub mod frames {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    /// Quarter milliseconds up to 40 ms; the last holds everything longer.
    const SLOTS: usize = 161;
    const SLOT_US: u128 = 250;

    static COUNTS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
    static WORST_US: AtomicU32 = AtomicU32::new(0);

    pub(super) fn note(took: Duration) {
        let us = took.as_micros();
        let slot = ((us / SLOT_US) as usize).min(SLOTS - 1);
        COUNTS[slot].fetch_add(1, Ordering::Relaxed);
        WORST_US.fetch_max(us.min(u128::from(u32::MAX)) as u32, Ordering::Relaxed);
    }

    /// The upper edge, in ms, of the slot that holds the `share` of the
    /// frames (0.95 for p95); None when there are no frames.
    pub fn percentile(counts: &[u32], share: f64) -> Option<f64> {
        let total: u64 = counts.iter().map(|&c| u64::from(c)).sum();
        if total == 0 {
            return None;
        }
        let want = ((total as f64) * share).ceil().max(1.0) as u64;
        let mut seen = 0u64;
        for (i, &c) in counts.iter().enumerate() {
            seen += u64::from(c);
            if seen >= want {
                return Some((i + 1) as f64 * SLOT_US as f64 / 1000.0);
            }
        }
        None
    }

    /// Frames drawn so far, their 95th percentile and the slowest, in ms.
    pub fn stats() -> (u64, Option<f64>, f64) {
        let counts: Vec<u32> = COUNTS.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        let total = counts.iter().map(|&c| u64::from(c)).sum();
        let worst = f64::from(WORST_US.load(Ordering::Relaxed)) / 1000.0;
        (total, percentile(&counts, 0.95), worst)
    }
}

// ------------------------------------------------------------ helpers

/// Brings a window forward and gives it the keyboard.
pub fn focus_window(hwnd: isize) {
    // SAFETY: our window, on the UI thread.
    unsafe {
        SetForegroundWindow(hw(hwnd));
        SetFocus(hw(hwnd));
    }
}

pub fn destroy_window(hwnd: isize) {
    // SAFETY: DestroyWindow on the thread that made it.
    unsafe {
        if IsWindow(hw(hwnd)) != 0 {
            DestroyWindow(hw(hwnd));
        }
    }
}

/// A page's own key handling, before Slint sees the key (the bar's Enter,
/// arrows and chords). True from the hook means the key is taken.
pub fn set_key_hook(hwnd: isize, hook: KeyHook) {
    if let Some(w) = find(hwnd) {
        *w.key_hook.borrow_mut() = Some(hook);
    }
}

/// Moves the window with the mouse, as a title bar does. Called from a
/// pointer press; the move runs once the press has been handled.
pub fn begin_drag(hwnd: isize) {
    let _ = post(Box::new(move || {
        // SAFETY: our window; the system runs its move loop and returns.
        unsafe {
            ReleaseCapture();
            SendMessageW(hw(hwnd), c::WM_NCLBUTTONDOWN, c::HTCAPTION, 0);
        }
        if let Some(w) = find(hwnd) {
            w.buttons.set(0);
            let position = w.last_pos.get();
            w.dispatch(WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            });
        }
    }));
}

pub fn toggle_maximize(hwnd: isize) {
    // SAFETY: our window.
    unsafe {
        let cmd = if IsZoomed(hw(hwnd)) != 0 {
            c::SW_RESTORE
        } else {
            c::SW_MAXIMIZE
        };
        ShowWindow(hw(hwnd), cmd);
    }
}

pub fn hide_window(hwnd: isize) {
    // SAFETY: our window.
    unsafe { ShowWindow(hw(hwnd), c::SW_HIDE) };
}

/// Every page window's background follows the theme; opaque frames too.
pub fn theme_changed() {
    let bg = super::sys::theme_background();
    for w in all_windows() {
        w.background.set(bg);
        if !w.layered {
            dwm_frame(w.hwnd.get());
        }
    }
}

/// The pixels of a window as drawn last, RGBA, for screenshots (CI).
pub fn snapshot(hwnd: isize) -> Option<(u32, u32, Vec<u8>)> {
    let w = find(hwnd)?;
    let img = w.window.take_snapshot().ok()?;
    let (width, height) = (img.width(), img.height());
    let bytes = img.as_bytes().to_vec();
    Some((width, height, bytes))
}

/// A window's scale: device pixels per logical pixel.
pub fn scale_of(hwnd: isize) -> f32 {
    find(hwnd).map_or(1.0, |w| w.scale.get())
}

/// A window's client area, in device pixels.
pub fn client_px(hwnd: isize) -> (u32, u32) {
    let s = client_size(hwnd);
    (s.width, s.height)
}

pub fn is_visible(hwnd: isize) -> bool {
    // SAFETY: IsWindowVisible accepts any value.
    unsafe { IsWindowVisible(hw(hwnd)) != 0 }
}

/// Where a window's client area starts on the screen, in device pixels;
/// None when the window is gone. Safe from any thread.
pub fn client_origin(hwnd: isize) -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: IsWindow accepts any value; a valid out pointer.
    unsafe {
        if IsWindow(hw(hwnd)) == 0 || ClientToScreen(hw(hwnd), &mut pt) == 0 {
            return None;
        }
    }
    Some((pt.x, pt.y))
}

/// Whether this window is drawn with per-pixel alpha.
pub fn is_layered(hwnd: isize) -> bool {
    find(hwnd).is_some_and(|w| w.layered)
}

// ---------------------------------------------------------- platform

struct Plat {
    start: Instant,
}

impl Platform for Plat {
    fn create_window_adapter(&self) -> std::result::Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w: Rc<dyn WindowAdapter> = create_adapter()?;
        Ok(w)
    }

    fn run_event_loop(&self) -> std::result::Result<(), PlatformError> {
        run_loop();
        Ok(())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy))
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }

    fn click_interval(&self) -> Duration {
        // SAFETY: reads a setting.
        Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if matches!(clipboard, Clipboard::DefaultClipboard) {
            super::sys::clipboard_write(text);
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        if matches!(clipboard, Clipboard::DefaultClipboard) {
            super::sys::clipboard_read()
        } else {
            None
        }
    }
}

/// Sets up the UI thread: call once, first, on the thread that will run
/// `run_loop`.
pub fn init() {
    // SAFETY: no arguments.
    UI_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    super::sys::dpi_aware();
    register_classes();
    let _ = slint::platform::set_platform(Box::new(Plat {
        start: Instant::now(),
    }));
}

/// The UI thread's loop, until `request_exit`. Returns the exit code.
pub fn run_loop() -> i32 {
    loop {
        slint::platform::update_timers_and_animations();
        drain_queue();
        // Slint's `changed` handlers run inside update_timers_and_animations:
        // once for what the tasks just set, and again after drawing, for
        // the ones that read a size the layout only worked out then. What
        // they change is drawn before the loop sleeps (a page reports its
        // height that way), a few rounds at most so nothing can spin.
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            render_dirty();
            slint::platform::update_timers_and_animations();
            if !all_windows().iter().any(|w| w.dirty.get() && w.visible()) {
                break;
            }
        }
        if EXIT.load(Ordering::SeqCst) {
            return EXIT_CODE.load(Ordering::SeqCst);
        }
        let animating = all_windows()
            .iter()
            .any(|w| w.visible() && w.window.has_active_animations());
        let timeout = if animating {
            16
        } else {
            match slint::platform::duration_until_next_timer_update() {
                Some(d) => d.as_millis().min(u128::from(u32::MAX - 1)) as u32,
                None => c::INFINITE,
            }
        };
        if !queue().lock().is_empty() {
            continue;
        }
        // SAFETY: waits for input or the timeout; no handles.
        unsafe {
            MsgWaitForMultipleObjectsEx(
                0,
                std::ptr::null(),
                timeout,
                c::QS_ALLINPUT,
                c::MWMO_INPUTAVAILABLE,
            )
        };
        // SAFETY: the standard pump, on the UI thread.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, c::PM_REMOVE) != 0 {
                if msg.message == c::WM_QUIT {
                    EXIT.store(true, Ordering::SeqCst);
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod pixel_tests {
    use super::*;
    use slint::platform::software_renderer::{PremultipliedRgbaColor, TargetPixel};

    /// Without the resource the windows would quietly get Windows' own icon.
    #[test]
    fn the_exe_carries_the_window_icon() {
        assert!(!app_icon(SM_CXICON, SM_CYICON).is_null());
        assert!(!app_icon(SM_CXSMICON, SM_CYSMICON).is_null());
    }

    #[test]
    fn only_a_shadow_under_a_free_pointer_lets_the_mouse_through() {
        assert!(passes(Under::Shadow, false));
        // A press that began on the glass keeps the window, wherever the
        // pointer is dragged.
        assert!(!passes(Under::Shadow, true));
        for under in [Under::Outside, Under::Clear, Under::Solid] {
            assert!(!passes(under, false), "{under:?}");
        }
    }

    #[test]
    fn an_owner_that_wants_the_mouse_through_is_remembered_until_it_says_otherwise() {
        // The shadow watch cleared the bit under the agents card when the
        // pointer left the card's shadow, though the card had asked for
        // click-through: the watch asks this before it clears.
        let hwnd = 0x7A11_0001;
        assert!(!owner_through(hwnd));
        note_through(hwnd, true);
        assert!(owner_through(hwnd));
        assert!(!owner_through(hwnd + 1));
        note_through(hwnd, false);
        assert!(!owner_through(hwnd));
    }

    #[test]
    fn a_change_of_foreground_window_is_two_passes_and_then_rest() {
        // The "back on top" pass ran every four seconds for as long as a
        // window was shown. It runs after a change of foreground window
        // now: once when the change has settled, once more `every` later,
        // and then not again until the next change.
        let every = Duration::from_secs(4);
        assert!(KEEP_SETTLE < every);
        let (left, next) = keeper_after(KEEP_PASSES, every);
        assert_eq!((left, next), (1, Some(every)));
        let (left, next) = keeper_after(left, every);
        assert_eq!((left, next), (0, None));
        // A pass with nothing owed (the timer of a job that was stopped)
        // asks for nothing more.
        assert_eq!(keeper_after(0, every), (0, None));
    }

    #[test]
    fn the_frame_percentile_is_the_slot_most_frames_fit_under() {
        assert_eq!(frames::percentile(&[0; 8], 0.95), None);
        // Nineteen quick frames and one slow one: p95 is still quick.
        let mut counts = [0u32; 8];
        counts[1] = 19;
        counts[6] = 1;
        assert_eq!(frames::percentile(&counts, 0.95), Some(0.5));
        assert_eq!(frames::percentile(&counts, 1.0), Some(1.75));
        // One frame is its own percentile.
        counts = [0; 8];
        counts[3] = 1;
        assert_eq!(frames::percentile(&counts, 0.95), Some(1.0));
    }

    #[test]
    fn bgra_blends_premultiplied() {
        let mut p = Bgra::background();
        p.blend(PremultipliedRgbaColor {
            red: 128,
            green: 64,
            blue: 32,
            alpha: 128,
        });
        assert_eq!(p, Bgra(0x8080_4020));
        let mut q = Bgra::from_rgb(255, 255, 255);
        q.blend(PremultipliedRgbaColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 255,
        });
        assert_eq!(q, Bgra(0xFF00_0000));
        let mut r = Bgra::from_rgb(200, 100, 50);
        r.blend(PremultipliedRgbaColor::default());
        assert_eq!(r, Bgra::from_rgb(200, 100, 50));
    }

    #[test]
    fn the_shifted_blend_is_the_divided_one() {
        // The blend without a division gives what the division gave, for
        // every destination byte and every alpha.
        for alpha in 0..=255u8 {
            for dst in 0..=255u32 {
                let keep = u32::from(255 - alpha);
                let want = ((dst * keep + 127) / 255 + u32::from(alpha)).min(255);
                let mut p = Bgra(dst << 24 | dst << 16 | dst << 8 | dst);
                p.blend(PremultipliedRgbaColor {
                    red: alpha,
                    green: alpha,
                    blue: alpha,
                    alpha,
                });
                assert_eq!(
                    p,
                    Bgra(want << 24 | want << 16 | want << 8 | want),
                    "{dst} {alpha}"
                );
            }
        }
    }
}
