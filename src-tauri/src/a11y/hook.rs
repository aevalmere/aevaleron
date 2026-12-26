//! Where a page window meets UI Automation: the window's messages are
//! watched (a subclass, so shell::platform stays as it is), WM_GETOBJECT
//! is answered with the window's provider, and the copy the providers read
//! is rebuilt on the UI thread when a reader asks or the page changes.
//!
//! Cost when no screen reader runs: one extra function on the way to the
//! window procedure. No copy is ever made, no timer runs and nothing is
//! allocated per message until WM_GETOBJECT first arrives for the window.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use slint::private_unstable_api::re_exports as sp;
use windows::core::BSTR;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility as uia;
use windows::Win32::UI::Accessibility::IRawElementProviderSimple;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use crate::shell::platform;

use super::provider::{Provider, Shared, Sink};
use super::tree::{diff, Change, Rect, Tree};
use super::walk::{self, Action, Ids};

/// How old a copy may be before a reader's next question has it remade.
const FRESH: Duration = Duration::from_millis(100);
/// How long a reader's question waits for the UI thread to remake it.
const WAIT: Duration = Duration::from_millis(150);
/// After a wait that ran out (the UI thread is busy), how long questions
/// are answered from the old copy without waiting again.
const BUSY: Duration = Duration::from_millis(500);
/// How long after the page changed its copy is remade, so a burst of
/// changes (an answer streaming in) makes one copy, not one a token.
const SETTLE_MS: u32 = 120;

/// Our subclass id and our timer id on a page window ("a11y").
const SUBCLASS: usize = 0xA11;
const TIMER: usize = 0x0A11_0001;

/// The message a reader's thread posts to have the copy remade.
fn refresh_message() -> u32 {
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| {
        let name: Vec<u16> = "aevaleron.a11y.refresh\0".encode_utf16().collect();
        // SAFETY: a NUL-terminated name.
        match unsafe { wm::RegisterWindowMessageW(name.as_ptr()) } {
            0 => wm::WM_APP + 0x2A11,
            m => m,
        }
    })
}

/// When the copy was last made, for the reader's thread to wait on.
struct Clock {
    made: Option<Instant>,
    round: u64,
    /// No waiting until then: the UI thread did not answer last time.
    busy_until: Option<Instant>,
}

/// The real window behind a set of providers.
struct WindowSink {
    hwnd: isize,
    clock: Mutex<Clock>,
    tick: Condvar,
    asked: AtomicBool,
}

impl WindowSink {
    fn stamp(&self) {
        let mut c = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        c.made = Some(Instant::now());
        c.round += 1;
        c.busy_until = None;
        self.asked.store(false, Ordering::SeqCst);
        self.tick.notify_all();
    }
}

impl Sink for WindowSink {
    fn refresh(&self) {
        let round = {
            let c = self.clock.lock().unwrap_or_else(|e| e.into_inner());
            if c.made.is_some_and(|m| m.elapsed() < FRESH) {
                return;
            }
            if c.busy_until.is_some_and(|u| Instant::now() < u) {
                return;
            }
            c.round
        };
        if platform::is_ui_thread() {
            remake(self.hwnd, false);
            return;
        }
        if !self.asked.swap(true, Ordering::SeqCst) {
            // SAFETY: posting to our own window; a window that has gone
            // makes the call fail, and the wait below runs out.
            unsafe { wm::PostMessageW(self.hwnd as _, refresh_message(), 0, 0) };
        }
        let c = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut c, timed_out) = self
            .tick
            .wait_timeout_while(c, WAIT, |c| c.round == round)
            .unwrap_or_else(|e| e.into_inner());
        if timed_out.timed_out() {
            c.busy_until = Some(Instant::now() + BUSY);
        }
    }

    fn act(&self, id: i32, action: Action) {
        let hwnd = self.hwnd;
        let _ = platform::post(Box::new(move || act_here(hwnd, id, &action)));
    }

    fn origin(&self) -> (f64, f64) {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: a valid out pointer; a window that has gone leaves it 0.
        let _ = unsafe { ClientToScreen(HWND(self.hwnd as _), &mut p) };
        (f64::from(p.x), f64::from(p.y))
    }

    fn host(&self) -> Option<IRawElementProviderSimple> {
        // SAFETY: any value is accepted; a dead handle fails.
        unsafe { uia::UiaHostProviderFromHwnd(HWND(self.hwnd as _)) }.ok()
    }
}

/// What the UI thread keeps for a page window.
struct Ui {
    adapter: Weak<dyn sp::WindowAdapter>,
    shared: Arc<Shared>,
    sink: Arc<WindowSink>,
    ids: Ids,
    items: HashMap<i32, sp::ItemWeak>,
    /// A reader has asked for this window: changes are worth telling.
    served: bool,
    /// The settle timer is running.
    timer: bool,
}

/// The sink is shared by the providers (through Shared) and by the UI
/// thread's record of the window.
struct SinkRef(Arc<WindowSink>);

impl Sink for SinkRef {
    fn refresh(&self) {
        self.0.refresh();
    }

    fn act(&self, id: i32, action: Action) {
        self.0.act(id, action);
    }

    fn origin(&self) -> (f64, f64) {
        self.0.origin()
    }

    fn host(&self) -> Option<IRawElementProviderSimple> {
        self.0.host()
    }
}

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, Ui>> = RefCell::new(HashMap::new());
    /// How many of our windows' messages are being handled right now, one
    /// inside the other. A copy is only made at depth 0: deeper, Slint may
    /// be in the middle of a callback and must not be read.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// A copy is being made, or its changes are being told.
    static MAKING: Cell<bool> = const { Cell::new(false) };
}

/// Every window with a provider, for threads that are not the UI thread.
fn registry() -> &'static Mutex<HashMap<isize, Arc<Shared>>> {
    static R: OnceLock<Mutex<HashMap<isize, Arc<Shared>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn shared_of(hwnd: isize) -> Option<Arc<Shared>> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hwnd)
        .cloned()
}

fn listening() -> bool {
    // SAFETY: no arguments.
    unsafe { uia::UiaClientsAreListening() }.as_bool()
}

fn title_of(hwnd: isize) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: the buffer and its length; a dead handle returns 0.
    let n = unsafe { wm::GetWindowTextW(hwnd as _, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn has_keyboard(hwnd: isize) -> bool {
    // SAFETY: no arguments; the UI thread asks about its own focus.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() as isize == hwnd }
}

/// Gives a page window its provider. Called once, when the page is made
/// (ui::create), on the UI thread.
pub fn attach(hwnd: isize, window: &slint::Window) {
    if hwnd == 0 || WINDOWS.with(|w| w.borrow().contains_key(&hwnd)) {
        return;
    }
    let adapter: Rc<dyn sp::WindowAdapter> = sp::WindowInner::from_pub(window).window_adapter();
    let sink = Arc::new(WindowSink {
        hwnd,
        clock: Mutex::new(Clock {
            made: None,
            round: 0,
            busy_until: None,
        }),
        tick: Condvar::new(),
        asked: AtomicBool::new(false),
    });
    let shared = Shared::new(
        Tree::new(&title_of(hwnd), Rect::default()),
        Box::new(SinkRef(sink.clone())),
    );
    // SAFETY: our own window, on its thread; the procedure is a plain
    // function that lives as long as the program.
    let ok = unsafe { SetWindowSubclass(hwnd as _, Some(subclass), SUBCLASS, 0) };
    if ok == 0 {
        return;
    }
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd, shared.clone());
    WINDOWS.with(|w| {
        w.borrow_mut().insert(
            hwnd,
            Ui {
                adapter: Rc::downgrade(&adapter),
                shared,
                sink,
                ids: Ids::default(),
                items: HashMap::new(),
                served: false,
                timer: false,
            },
        );
    });
}

/// The window is going: readers are told its nodes are gone.
fn detach(hwnd: isize) {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
    let Some(ui) = WINDOWS.with(|w| w.borrow_mut().remove(&hwnd)) else {
        return;
    };
    if !ui.served {
        return;
    }
    let root = Provider::simple(&ui.shared, 0);
    // SAFETY: the documented goodbye: a null provider releases what UI
    // Automation holds for the window, then our root is disconnected.
    unsafe {
        let _ = uia::UiaReturnRawElementProvider(
            HWND(hwnd as _),
            WPARAM(0),
            LPARAM(0),
            None::<&IRawElementProviderSimple>,
        );
        let _ = uia::UiaDisconnectProvider(&root);
    }
}

/// Makes a new copy of the page in a window and puts it in place. With
/// tell, a reader hears what changed since the last one. False when this
/// is not a moment to read the page (see DEPTH).
fn remake(hwnd: isize, tell: bool) -> bool {
    if DEPTH.with(Cell::get) > 0 || MAKING.with(Cell::get) {
        return false;
    }
    // The window's record leaves the map while the page is read: reading
    // runs the page's own bindings, which must find the map free.
    let Some(mut ui) = WINDOWS.with(|w| w.borrow_mut().remove(&hwnd)) else {
        return false;
    };
    MAKING.with(|m| m.set(true));
    let built = ui.adapter.upgrade().and_then(|adapter| {
        let title = title_of(hwnd);
        let active = has_keyboard(hwnd);
        let ids = &mut ui.ids;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            walk::build(adapter.window(), &title, active, ids)
        }))
        .ok()
    });
    let mut changes = Vec::new();
    if let Some(built) = built {
        ui.items = built.items;
        let old = ui.shared.swap(built.tree);
        if tell && ui.served {
            changes = diff(&old, &ui.shared.peek());
        }
    }
    ui.sink.stamp();
    let shared = ui.shared.clone();
    WINDOWS.with(|w| w.borrow_mut().insert(hwnd, ui));
    if !changes.is_empty() && listening() {
        raise(&shared, &changes);
    }
    MAKING.with(|m| m.set(false));
    true
}

/// Tells UI Automation what changed. Each event names the node it is
/// about; a reader then asks that node for the new value.
fn raise(shared: &Arc<Shared>, changes: &[Change]) {
    let tree = shared.peek();
    let empty = VARIANT::default();
    for change in changes {
        // SAFETY: calls into UI Automation with live providers and
        // variants; failures (no listener for that event) are not ours.
        unsafe {
            match change {
                Change::Structure => {
                    let _ = uia::UiaRaiseStructureChangedEvent(
                        &Provider::simple(shared, 0),
                        uia::StructureChangeType_ChildrenInvalidated,
                        std::ptr::null_mut(),
                        0,
                    );
                }
                Change::Focus(id) => {
                    let _ = uia::UiaRaiseAutomationEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_AutomationFocusChangedEventId,
                    );
                }
                Change::Name(id) => {
                    let Some(n) = tree.get(*id) else { continue };
                    let _ = uia::UiaRaiseAutomationPropertyChangedEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_NamePropertyId,
                        &empty,
                        &VARIANT::from(BSTR::from(n.spoken_name())),
                    );
                }
                Change::Value(id) => {
                    let Some(n) = tree.get(*id) else { continue };
                    let (property, value) = match n.number {
                        Some(v) if n.has_range() => {
                            (uia::UIA_RangeValueValuePropertyId, VARIANT::from(v))
                        }
                        _ => (
                            uia::UIA_ValueValuePropertyId,
                            VARIANT::from(BSTR::from(n.value.as_deref().unwrap_or(""))),
                        ),
                    };
                    let _ = uia::UiaRaiseAutomationPropertyChangedEvent(
                        &Provider::simple(shared, *id),
                        property,
                        &empty,
                        &value,
                    );
                }
                Change::Toggle(id) => {
                    let Some(n) = tree.get(*id) else { continue };
                    let state = if n.checked == Some(true) {
                        uia::ToggleState_On
                    } else {
                        uia::ToggleState_Off
                    };
                    let _ = uia::UiaRaiseAutomationPropertyChangedEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_ToggleToggleStatePropertyId,
                        &empty,
                        &VARIANT::from(state.0),
                    );
                }
                Change::Expand(id) => {
                    let Some(n) = tree.get(*id) else { continue };
                    let state = if n.expanded == Some(true) {
                        uia::ExpandCollapseState_Expanded
                    } else {
                        uia::ExpandCollapseState_Collapsed
                    };
                    let _ = uia::UiaRaiseAutomationPropertyChangedEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_ExpandCollapseExpandCollapseStatePropertyId,
                        &empty,
                        &VARIANT::from(state.0),
                    );
                }
                Change::Selected(id) => {
                    let _ = uia::UiaRaiseAutomationEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_SelectionItem_ElementSelectedEventId,
                    );
                }
                Change::Enabled(id) => {
                    let Some(n) = tree.get(*id) else { continue };
                    let _ = uia::UiaRaiseAutomationPropertyChangedEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_IsEnabledPropertyId,
                        &empty,
                        &VARIANT::from(n.enabled),
                    );
                }
                Change::Live(id) => {
                    let _ = uia::UiaRaiseAutomationEvent(
                        &Provider::simple(shared, *id),
                        uia::UIA_LiveRegionChangedEventId,
                    );
                }
            }
        }
    }
}

/// UI thread: a reader's request reaches the page.
fn act_here(hwnd: isize, id: i32, action: &Action) {
    let found = WINDOWS.with(|w| {
        let w = w.borrow();
        let ui = w.get(&hwnd)?;
        let adapter = ui.adapter.upgrade()?;
        // Node 0 is the window: focusing it gives the window the keyboard.
        let item = match id {
            0 => None,
            _ => Some(ui.items.get(&id)?.upgrade()?),
        };
        Some((adapter, item))
    });
    let Some((adapter, item)) = found else {
        return;
    };
    if *action == Action::Focus {
        platform::focus_window(hwnd);
    }
    if let Some(item) = item {
        walk::perform(adapter.window(), &item, action);
    }
    touch(hwnd);
}

/// The page in this window may have changed: if a reader is following it,
/// a new copy is made once things settle, and the reader hears what
/// changed. Free when no reader ever asked for the window.
pub fn touch(hwnd: isize) {
    let arm = WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        let Some(ui) = w.get_mut(&hwnd) else {
            return false;
        };
        if !ui.served || ui.timer {
            return false;
        }
        ui.timer = true;
        true
    });
    if !arm {
        return;
    }
    if !listening() {
        WINDOWS.with(|w| {
            if let Some(ui) = w.borrow_mut().get_mut(&hwnd) {
                ui.timer = false;
            }
        });
        return;
    }
    // SAFETY: a timer on our own window, with no callback: it arrives as
    // WM_TIMER and the subclass takes it.
    unsafe { wm::SetTimer(hwnd as _, TIMER, SETTLE_MS, None) };
}

/// The settle timer rang.
fn settled(hwnd: isize) {
    // SAFETY: our own timer on our own window.
    unsafe { wm::KillTimer(hwnd as _, TIMER) };
    WINDOWS.with(|w| {
        if let Some(ui) = w.borrow_mut().get_mut(&hwnd) {
            ui.timer = false;
        }
    });
    if !remake(hwnd, true) {
        // Not a moment to read the page: try again shortly.
        touch(hwnd);
    }
}

/// The window's provider, for WM_GETOBJECT; and from now on the window is
/// followed.
fn root_for(hwnd: isize) -> Option<IRawElementProviderSimple> {
    let shared = WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        let ui = w.get_mut(&hwnd)?;
        ui.served = true;
        Some(ui.shared.clone())
    })?;
    remake(hwnd, false);
    Some(Provider::simple(&shared, 0))
}

unsafe extern "system" fn subclass(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    _id: usize,
    _data: usize,
) -> isize {
    let h = hwnd as isize;
    match msg {
        // The low 32 bits name the object asked for; a 64-bit LPARAM may
        // carry other bits above them.
        wm::WM_GETOBJECT if lp as i32 == uia::UiaRootObjectId => {
            if let Some(root) = root_for(h) {
                // SAFETY: the message's own arguments and a live provider.
                return unsafe {
                    uia::UiaReturnRawElementProvider(HWND(hwnd), WPARAM(wp), LPARAM(lp), &root).0
                };
            }
        }
        wm::WM_TIMER if wp == TIMER => {
            settled(h);
            return 0;
        }
        wm::WM_NCDESTROY => {
            detach(h);
            // SAFETY: removing the subclass we set, then the next handler.
            return unsafe {
                RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS);
                DefSubclassProc(hwnd, msg, wp, lp)
            };
        }
        m if m == refresh_message() => {
            if !remake(h, true) {
                // Not now: the reader's wait runs out and it reads the old
                // copy; the next question asks again.
                WINDOWS.with(|w| {
                    if let Some(ui) = w.borrow().get(&h) {
                        ui.sink.asked.store(false, Ordering::SeqCst);
                    }
                });
            }
            return 0;
        }
        _ => {}
    }
    DEPTH.with(|d| d.set(d.get() + 1));
    // SAFETY: handing the message on, as a subclass must.
    let r = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    match msg {
        wm::WM_KEYUP
        | wm::WM_SYSKEYUP
        | wm::WM_CHAR
        | wm::WM_LBUTTONUP
        | wm::WM_RBUTTONUP
        | wm::WM_MBUTTONUP
        | wm::WM_MOUSEWHEEL
        | wm::WM_MOUSEHWHEEL
        | wm::WM_SETFOCUS
        | wm::WM_KILLFOCUS
        | wm::WM_SIZE
        | wm::WM_SHOWWINDOW => touch(h),
        _ => {}
    }
    r
}

/// Speaks words through a window's own provider, when the window has one
/// a reader has asked for. False when it does not: the caller may then
/// use the provider Windows makes for any window.
pub fn say(hwnd: isize, text: &str, assertive: bool) -> bool {
    if !listening() {
        return false;
    }
    let served = WINDOWS.with(|w| w.borrow().get(&hwnd).is_some_and(|ui| ui.served));
    let Some(shared) = shared_of(hwnd).filter(|_| served) else {
        return false;
    };
    let processing = if assertive {
        uia::NotificationProcessing_ImportantAll
    } else {
        uia::NotificationProcessing_All
    };
    // SAFETY: a live provider and two strings that outlive the call.
    unsafe {
        uia::UiaRaiseNotificationEvent(
            &Provider::simple(&shared, 0),
            uia::NotificationKind_Other,
            processing,
            &BSTR::from(text),
            &BSTR::from("aevaleron.announce"),
        )
    }
    .is_ok()
}

/// The copy of a window as it is right now (made now, on the UI thread),
/// for the page pictures and the tests.
pub fn copy_now(hwnd: isize) -> Option<Arc<Tree>> {
    if !platform::is_ui_thread() {
        return None;
    }
    remake(hwnd, false);
    WINDOWS.with(|w| w.borrow().get(&hwnd).map(|ui| ui.shared.peek()))
}

/// The provider of a window's node, for tests that talk to it directly.
#[cfg(test)]
pub fn provider_for(hwnd: isize, id: i32) -> Option<IRawElementProviderSimple> {
    shared_of(hwnd).map(|s| Provider::simple(&s, id))
}

/// Whether a reader has asked for the window.
#[cfg(test)]
pub fn served(hwnd: isize) -> bool {
    WINDOWS.with(|w| w.borrow().get(&hwnd).is_some_and(|ui| ui.served))
}
