//! Watching the Claude and ChatGPT desktop apps. Their chats have no hooks,
//! but while a reply is being written they show a Stop button, which
//! Windows accessibility (UI Automation) can see. A chat showing one is
//! treated as a working session, and as done when the button goes. The
//! Claude app also lists its chats in a sidebar and marks the busy ones
//! "Running", so there each chat is a session of its own. Port of
//! Aevalsistant's `Chats.cs`.
//!
//! Nothing here runs while the setting is off. While it is on, one thread
//! sleeps until Windows says another window came to the front (a WinEvent
//! hook, so there is no polling). A chat window is read only after you
//! switch away from it, and then every few seconds until its replies are
//! done, so nothing is read while you are not waiting on a reply. That
//! thread is the only one that ever touches the UI Automation objects.
//!
//! UI Automation is COM. Its interfaces used here are declared by hand, as
//! the rest of this module's Windows calls are: each method table names the
//! methods that are called and counts the ones in between.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::time::Instant;

use parking_lot::Mutex;

use super::native;
use super::sessions::HookEvent;

/// Windows with a reply under way are read again this often.
const READ_MS: u64 = 2_500;
/// After you switch away, before the first read: Chromium builds its
/// accessibility tree on the first request.
const SETTLE_MS: u64 = 500;
/// Before the second look at a window whose first read found nothing.
const RETRY_MS: u64 = 700;

/// What the Stop button is called, in either app.
const STOP_NAMES: [&str; 4] = ["Stop response", "Stop streaming", "Stop generating", "Stop"];

/// The chat app an exe is, by the name people know it by.
pub fn app_of(exe: &str) -> Option<&'static str> {
    if exe.eq_ignore_ascii_case("claude.exe") {
        Some("Claude")
    } else if exe.eq_ignore_ascii_case("chatgpt.exe") {
        Some("ChatGPT")
    } else {
        None
    }
}

/// The window just left, when the one in front changed. `last` follows it.
fn switched(last: &mut i64, front: i64) -> Option<i64> {
    if front == *last {
        return None;
    }
    let left = std::mem::replace(last, front);
    (left != 0).then_some(left)
}

/// The chat a sidebar row of the Claude app stands for, when it is busy. A
/// row reads "<title> Running", sometimes with "Started by Claude from
/// <parent>" in between. Any other row is not busy.
pub fn running_title(row: &str) -> Option<String> {
    let title = row.strip_suffix(" Running")?;
    let title = match title.find(" Started by Claude from ") {
        Some(cut) if cut > 0 => &title[..cut],
        _ => title,
    };
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// The chat that is open, from the Claude window's title: "<title> —
/// Claude". A bare "Claude" has none open.
pub fn open_title(window: &str) -> String {
    let title = window.trim();
    [" \u{2014} Claude", " - Claude"]
        .iter()
        .find_map(|tail| title.strip_suffix(*tail))
        .map(|t| t.trim().to_string())
        .unwrap_or_default()
}

/// One chat with a reply under way.
struct Watch {
    hwnd: i64,
    /// Its title in the Claude app's sidebar; empty when the window is one
    /// session (ChatGPT, or a Claude build without that sidebar).
    tab: String,
    /// How many reads in a row found it not running.
    misses: u8,
}

/// Turns "which chats in this window are writing a reply?" samples into
/// session events. No Windows code, so the rules can be tested anywhere.
#[derive(Default)]
pub struct Tracker {
    /// By session id, so the events of one read come out in a set order.
    watching: BTreeMap<String, Watch>,
}

impl Tracker {
    pub fn is_watching(&self, hwnd: i64) -> bool {
        self.watching.values().any(|w| w.hwnd == hwnd)
    }

    /// Whether any reply is being watched, in any window.
    pub fn any(&self) -> bool {
        !self.watching.is_empty()
    }

    /// The windows with a reply under way, each once.
    pub fn watched(&self) -> Vec<i64> {
        let mut windows: Vec<i64> = self.watching.values().map(|w| w.hwnd).collect();
        windows.sort_unstable();
        windows.dedup();
        windows
    }

    /// "chat:<window>" for a window that is one session, with ":<title>"
    /// after it for one chat of several.
    pub fn session_id(hwnd: i64, tab: &str) -> String {
        if tab.is_empty() {
            format!("chat:{hwnd}")
        } else {
            format!("chat:{hwnd}:{tab}")
        }
    }

    /// One sample of a window that is one session. `generating` is whether
    /// the Stop button shows, or None when the window could not be read.
    pub fn observe(
        &mut self,
        hwnd: i64,
        pid: u32,
        app: &str,
        exists: bool,
        generating: Option<bool>,
        foreground: bool,
    ) -> Option<HookEvent> {
        let running = generating.map(|on| if on { vec![String::new()] } else { Vec::new() });
        let front = foreground.then_some("");
        self.observe_tabs(hwnd, pid, app, exists, running.as_deref(), front)
            .into_iter()
            .next()
    }

    /// One sample of a window. `running` is the chats busy right now (the
    /// empty title for a window that is one session), or None when the
    /// window could not be read. `front` is the chat you are looking at,
    /// or None when the window is not in front.
    pub fn observe_tabs(
        &mut self,
        hwnd: i64,
        pid: u32,
        app: &str,
        exists: bool,
        running: Option<&[String]>,
        front: Option<&str>,
    ) -> Vec<HookEvent> {
        let event = |name: &str, tab: &str| {
            let label = if tab.is_empty() { "Chat" } else { tab };
            HookEvent {
                name: name.to_string(),
                session_id: Tracker::session_id(hwnd, tab),
                agent: "chat".to_string(),
                label: label.to_string(),
                host: app.to_string(),
                hwnd,
                pid,
                ..HookEvent::default()
            }
        };
        let mine: Vec<String> = self
            .watching
            .iter()
            .filter(|(_, w)| w.hwnd == hwnd)
            .map(|(id, _)| id.clone())
            .collect();
        let mut events = Vec::new();
        if !exists {
            for id in mine {
                if let Some(w) = self.watching.remove(&id) {
                    events.push(event("SessionEnd", &w.tab));
                }
            }
            return events;
        }
        let Some(running) = running else {
            return events;
        };
        for tab in running {
            let id = Tracker::session_id(hwnd, tab);
            if let Some(w) = self.watching.get_mut(&id) {
                w.misses = 0;
                continue;
            }
            let watch = Watch {
                hwnd,
                tab: tab.clone(),
                misses: 0,
            };
            self.watching.insert(id, watch);
            events.push(event("UserPromptSubmit", tab));
        }
        for id in mine {
            let Some(w) = self.watching.get_mut(&id) else {
                continue;
            };
            if running.contains(&w.tab) {
                continue;
            }
            // Two misses in a row, so a redraw that drops the sign for a
            // moment does not count.
            w.misses += 1;
            if w.misses < 2 {
                continue;
            }
            let Some(w) = self.watching.remove(&id) else {
                continue;
            };
            // Finished while you were looking at it: nothing to tell you.
            let name = if front == Some(w.tab.as_str()) {
                "Interrupt"
            } else {
                "Stop"
            };
            events.push(event(name, &w.tab));
        }
        events
    }
}

/// A window to read once its time has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Check {
    hwnd: i64,
    at: u64,
    /// A read that finds nothing is tried once more, a moment later.
    retry: bool,
}

/// What is read when: the windows just left, and the next read of the ones
/// with a reply under way. Times are milliseconds handed in by the caller.
/// With nothing planned the thread sleeps until a window is left.
#[derive(Default)]
struct Plan {
    checks: Vec<Check>,
    /// When the watched windows are read next; None while none is watched.
    reread: Option<u64>,
}

impl Plan {
    /// You switched away from `hwnd`: it is read once it has settled.
    fn left(&mut self, hwnd: i64, now: u64) {
        self.checks.retain(|c| c.hwnd != hwnd);
        self.checks.push(Check {
            hwnd,
            at: now + SETTLE_MS,
            retry: true,
        });
    }

    /// The first read found nothing: one more look. A newer plan for the
    /// same window (you came back and left again) stands instead.
    fn again(&mut self, hwnd: i64, now: u64) {
        if self.checks.iter().any(|c| c.hwnd == hwnd) {
            return;
        }
        self.checks.push(Check {
            hwnd,
            at: now + RETRY_MS,
            retry: false,
        });
    }

    /// The checks whose time has come, taken off the plan.
    fn due(&mut self, now: u64) -> Vec<Check> {
        let (due, later): (Vec<Check>, Vec<Check>) = self.checks.iter().partition(|c| c.at <= now);
        self.checks = later;
        due
    }

    /// Whether it is time to read the watched windows again. True once per
    /// round; `keep` sets the next round.
    fn reread_due(&mut self, now: u64) -> bool {
        match self.reread {
            Some(at) if at <= now => {
                self.reread = None;
                true
            }
            _ => false,
        }
    }

    /// Keeps the rounds going while a reply is watched, and ends them when
    /// none is.
    fn keep(&mut self, watching: bool, now: u64) {
        if !watching {
            self.reread = None;
        } else if self.reread.is_none() {
            self.reread = Some(now + READ_MS);
        }
    }

    /// How long until there is something to read; None when nothing is
    /// planned.
    fn wait(&self, now: u64) -> Option<u64> {
        self.checks
            .iter()
            .map(|c| c.at)
            .chain(self.reread)
            .min()
            .map(|at| at.saturating_sub(now))
    }
}

// ----------------------------------------------------------------- watcher

/// Chat watching is wanted.
static ON: AtomicBool = AtomicBool::new(false);
/// The watcher thread is running.
static ALIVE: AtomicBool = AtomicBool::new(false);
/// The watcher thread's id while it waits for windows, so it can be woken;
/// 0 when it is not there.
static THREAD: AtomicU32 = AtomicU32::new(0);
/// Why chat watching stopped by itself; empty when it has not.
static PROBLEM: Mutex<String> = Mutex::new(String::new());

/// Starts or stops watching. Switched off, the thread is woken and ends at
/// once; nothing runs until it is switched on again.
pub fn set(on: bool) {
    if !on {
        ON.store(false, SeqCst);
        wake();
        return;
    }
    PROBLEM.lock().clear();
    ON.store(true, SeqCst);
    if ALIVE.swap(true, SeqCst) {
        // Still there from before it was switched off: it sees the change.
        wake();
        return;
    }
    let started = std::thread::Builder::new()
        .name("agents-chats".into())
        .spawn(run);
    if started.is_err() {
        ALIVE.store(false, SeqCst);
        fail("Windows would not start another thread.");
    }
}

/// Why chat watching stopped by itself, for Settings.
pub fn problem() -> Option<String> {
    let why = PROBLEM.lock().clone();
    (!why.is_empty()).then_some(why)
}

/// Keeps the first reason. False when one was already kept: a problem is
/// said once, however many follow before watching is switched on again.
fn say_once(said: &mut String, why: &str) -> bool {
    if !said.is_empty() {
        return false;
    }
    *said = format!("Chat watching stopped: {why}");
    true
}

/// Chat watching switches itself off and Settings says why.
fn fail(why: &str) {
    ON.store(false, SeqCst);
    if !say_once(&mut PROBLEM.lock(), why) {
        return;
    }
    crate::crash::write("agents-chats", why);
    super::chats_stopped();
}

fn run() {
    loop {
        if crate::crash::guard("agents-chats", watch).is_none() {
            fail("it ran into an error. Turn it off and on to try again.");
        }
        THREAD.store(0, SeqCst);
        ALIVE.store(false, SeqCst);
        // Switched back on in the moment this thread was leaving.
        if !ON.load(SeqCst) || ALIVE.swap(true, SeqCst) {
            return;
        }
    }
}

/// Ends the thread's wait, so it sees that the setting changed.
fn wake() {
    let thread = THREAD.load(SeqCst);
    if thread != 0 {
        // SAFETY: posts an empty message to a thread id; a thread that has
        // gone refuses it, which is fine.
        unsafe {
            PostThreadMessageW(thread, WM_NULL, 0, 0);
        }
    }
}

thread_local! {
    /// The window in front, as the hook last heard it.
    static FRONT: Cell<i64> = const { Cell::new(0) };
    /// The windows left since the watcher last looked.
    static LEFT: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
}

/// Windows calls this on the watcher's own thread, from inside its message
/// pump, each time another window comes to the front.
unsafe extern "system" fn on_foreground(
    _hook: isize,
    _event: u32,
    hwnd: isize,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let mut last = FRONT.get();
    if let Some(left) = switched(&mut last, hwnd as i64) {
        LEFT.with(|list| {
            if let Ok(mut list) = list.try_borrow_mut() {
                list.push(left);
            }
        });
    }
    FRONT.set(last);
}

/// The foreground hook, taken off when dropped.
struct Hook(isize);

impl Hook {
    fn install() -> Option<Hook> {
        // SAFETY: an out-of-context hook: the callback runs on this thread,
        // from its message pump, for as long as the hook is on.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                0,
                on_foreground,
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        (hook != 0).then_some(Hook(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook this thread installed.
        unsafe {
            UnhookWinEvent(self.0);
        }
    }
}

/// Sleeps until a window comes to the front, the setting changes, or
/// `wait` milliseconds pass (None: for as long as it takes), then lets
/// Windows deliver what arrived.
fn sleep_until_news(wait: Option<u64>) {
    let wait = match wait {
        Some(ms) => ms.min(u64::from(INFINITE - 1)) as u32,
        None => INFINITE,
    };
    // SAFETY: waits on this thread's own message queue, then empties it;
    // the hook's callback runs inside PeekMessageW.
    unsafe {
        MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait, QS_ALLINPUT);
        let mut msg: Msg = std::mem::zeroed();
        while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}

fn watch() {
    let Some(uia) = Uia::new() else {
        fail("Windows UI Automation did not load.");
        return;
    };
    FRONT.set(native::foreground());
    LEFT.with(|list| list.borrow_mut().clear());
    let Some(_hook) = Hook::install() else {
        fail("Windows would not say when you switch windows.");
        return;
    };
    // SAFETY: a look at this thread's message queue, which makes sure it
    // has one before its id is given out for `wake` to post to.
    unsafe {
        let mut msg: Msg = std::mem::zeroed();
        PeekMessageW(&mut msg, 0, 0, 0, PM_NOREMOVE);
        THREAD.store(GetCurrentThreadId(), SeqCst);
    }
    let started = Instant::now();
    let clock = || started.elapsed().as_millis() as u64;
    let mut tracker = Tracker::default();
    let mut plan = Plan::default();
    while ON.load(SeqCst) {
        sleep_until_news(plan.wait(clock()));
        if !ON.load(SeqCst) {
            break;
        }
        let left = LEFT.with(|list| std::mem::take(&mut *list.borrow_mut()));
        for hwnd in left {
            // A window with a reply under way is read on its own rounds.
            if !tracker.is_watching(hwnd) && app_of(&native::window_exe(hwnd).1).is_some() {
                plan.left(hwnd, clock());
            }
        }
        for check in plan.due(clock()) {
            if sample(&uia, &mut tracker, check.hwnd, check.retry) == Look::Again {
                plan.again(check.hwnd, clock());
            }
        }
        if plan.reread_due(clock()) {
            for hwnd in tracker.watched() {
                sample(&uia, &mut tracker, hwnd, false);
            }
        }
        plan.keep(tracker.any(), clock());
    }
}

/// What a read of a window came to.
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Done,
    /// Nothing was found on the first look after you left: look once more.
    Again,
}

fn send(events: Vec<HookEvent>) {
    for e in &events {
        super::on_event(e);
    }
}

/// Reads one window and passes on what changed.
fn sample(uia: &Uia, tracker: &mut Tracker, hwnd: i64, retry_if_empty: bool) -> Look {
    // Private apps: a listed chat app's window is not read; to the tracker
    // it is a window that has gone (`privacy.rs`).
    let read = crate::privacy::Read::Window(hwnd as isize);
    let exists = native::is_window(hwnd) && crate::privacy::check(read).is_ok();
    let (pid, exe) = native::window_exe(hwnd);
    let app = if exists { app_of(&exe) } else { None };
    if exists && app.is_none() {
        return Look::Done;
    }
    let watching = tracker.is_watching(hwnd);
    let in_front = native::foreground() == hwnd;
    // The Claude app marks each busy chat in its sidebar, so each is its
    // own session. Other apps, or a Claude build without that sidebar,
    // count as one session per window.
    if exists && app == Some("Claude") {
        let open = open_title(&window_title(hwnd));
        match uia.tabs(hwnd, &open) {
            // The Code view: its sessions report through their own hooks.
            // The tracker is left as it is rather than told they stopped.
            Tabs::Hooks => return Look::Done,
            Tabs::Sidebar(running) => {
                let none = running.as_ref().is_some_and(Vec::is_empty);
                if none && retry_if_empty && !watching {
                    return Look::Again;
                }
                let front = in_front.then_some(open.as_str());
                send(tracker.observe_tabs(hwnd, pid, "Claude", true, running.as_deref(), front));
                return Look::Done;
            }
            Tabs::Window => {}
        }
    }
    if exists && !watching && super::hook_busy(hwnd) {
        return Look::Done;
    }
    let generating = if exists { uia.generating(hwnd) } else { None };
    if generating == Some(false) && retry_if_empty && !watching {
        return Look::Again;
    }
    let app = app.unwrap_or_default();
    if let Some(e) = tracker.observe(hwnd, pid, app, exists, generating, in_front) {
        super::on_event(&e);
    }
    Look::Done
}

fn window_title(hwnd: i64) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: the buffer is as long as the length passed.
    let got = unsafe { GetWindowTextW(hwnd as isize, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..got.clamp(0, buf.len() as i32) as usize])
}

// ----------------------------------------------------------------- Windows

/// A message from the thread's queue (MSG).
#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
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
    fn MsgWaitForMultipleObjects(
        count: u32,
        handles: *const isize,
        wait_all: i32,
        milliseconds: u32,
        wake_mask: u32,
    ) -> u32;
    fn PeekMessageW(msg: *mut Msg, hwnd: isize, first: u32, last: u32, remove: u32) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

const EVENT_SYSTEM_FOREGROUND: u32 = 3;
const WINEVENT_OUTOFCONTEXT: u32 = 0;
const QS_ALLINPUT: u32 = 0x04FF;
const PM_NOREMOVE: u32 = 0;
const PM_REMOVE: u32 = 1;
const WM_NULL: u32 = 0;
const INFINITE: u32 = u32::MAX;

// --------------------------------------------------------------------- COM

type Raw = *mut c_void;

#[repr(C)]
struct Guid {
    a: u32,
    b: u16,
    c: u16,
    d: [u8; 8],
}

/// A VARIANT: its type, then the value in a slot two pointers wide.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: [usize; 2],
}

/// Every COM interface starts with these three.
#[repr(C)]
struct UnknownVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
}

type TwoConditions = unsafe extern "system" fn(Raw, Raw, Raw, *mut Raw) -> i32;
type Find = unsafe extern "system" fn(Raw, i32, Raw, *mut Raw) -> i32;

/// IUIAutomation's method table, as far as CreateOrCondition (slot 28).
#[repr(C)]
struct AutomationVtbl {
    unknown: [usize; 3],
    /// CompareElements, CompareRuntimeIds, GetRootElement.
    slots_3_to_5: [usize; 3],
    element_from_handle: unsafe extern "system" fn(Raw, isize, *mut Raw) -> i32,
    /// ElementFromPoint to CreateFalseCondition.
    slots_7_to_22: [usize; 16],
    create_property_condition: unsafe extern "system" fn(Raw, i32, Variant, *mut Raw) -> i32,
    /// CreatePropertyConditionEx.
    slot_24: usize,
    create_and_condition: TwoConditions,
    /// CreateAndConditionFromArray, CreateAndConditionFromNativeArray.
    slots_26_to_27: [usize; 2],
    create_or_condition: TwoConditions,
}

/// IUIAutomationElement's method table, as far as get_CurrentIsOffscreen
/// (slot 38).
#[repr(C)]
struct ElementVtbl {
    unknown: [usize; 3],
    /// SetFocus, GetRuntimeId.
    slots_3_to_4: [usize; 2],
    find_first: Find,
    find_all: Find,
    /// FindFirstBuildCache, FindAllBuildCache, BuildUpdatedCache.
    slots_7_to_9: [usize; 3],
    current_property_value: unsafe extern "system" fn(Raw, i32, *mut Variant) -> i32,
    /// GetCurrentPropertyValueEx to get_CurrentLocalizedControlType.
    slots_11_to_22: [usize; 12],
    current_name: unsafe extern "system" fn(Raw, *mut *mut u16) -> i32,
    /// get_CurrentAcceleratorKey to get_CurrentItemType.
    slots_24_to_37: [usize; 14],
    is_offscreen: unsafe extern "system" fn(Raw, *mut i32) -> i32,
}

/// IUIAutomationElementArray's method table.
#[repr(C)]
struct ArrayVtbl {
    unknown: [usize; 3],
    length: unsafe extern "system" fn(Raw, *mut i32) -> i32,
    element: unsafe extern "system" fn(Raw, i32, *mut Raw) -> i32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const Guid,
        outer: Raw,
        context: u32,
        interface: *const Guid,
        out: *mut Raw,
    ) -> i32;
}

#[link(name = "oleaut32")]
extern "system" {
    fn SysAllocString(text: *const u16) -> *mut u16;
    fn SysFreeString(text: *mut u16);
    fn SysStringLen(text: *const u16) -> u32;
    fn VariantClear(value: *mut Variant) -> i32;
}

/// CUIAutomation, ff48dba4-60ef-4201-aa87-54103eef594e.
const CLSID_AUTOMATION: Guid = Guid {
    a: 0xff48_dba4,
    b: 0x60ef,
    c: 0x4201,
    d: [0xaa, 0x87, 0x54, 0x10, 0x3e, 0xef, 0x59, 0x4e],
};
/// IUIAutomation, 30cbe57d-d9d0-452a-ab13-7ac5ac4825ee.
const IID_AUTOMATION: Guid = Guid {
    a: 0x30cb_e57d,
    b: 0xd9d0,
    c: 0x452a,
    d: [0xab, 0x13, 0x7a, 0xc5, 0xac, 0x48, 0x25, 0xee],
};
const COINIT_MULTITHREADED: u32 = 0;
const CLSCTX_INPROC_SERVER: u32 = 1;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const UIA_CONTROL_TYPE_PROPERTY: i32 = 30003;
const UIA_NAME_PROPERTY: i32 = 30005;
const UIA_SELECTION_ITEM_IS_SELECTED_PROPERTY: i32 = 30079;
const UIA_BUTTON_CONTROL_TYPE: usize = 50000;
const UIA_HYPERLINK_CONTROL_TYPE: usize = 50005;
const UIA_RADIO_BUTTON_CONTROL_TYPE: usize = 50013;
const TREE_SCOPE_DESCENDANTS: i32 = 4;

/// Lets go of a COM object.
///
/// # Safety
/// `object` is null or a live COM interface pointer this code owns.
unsafe fn release(object: Raw) {
    if object.is_null() {
        return;
    }
    // SAFETY: a COM object starts with a pointer to its method table, whose
    // third entry is Release.
    unsafe {
        let table = *(object as *const *const UnknownVtbl);
        ((*table).release)(object);
    }
}

/// A COM object this code owns, released when dropped.
struct Com(Raw);

impl Com {
    /// What a COM call handed back: the object, when the call succeeded
    /// and gave one.
    fn got(hr: i32, object: Raw) -> Option<Com> {
        (hr >= 0 && !object.is_null()).then_some(Com(object))
    }

    /// The method table of an element.
    ///
    /// # Safety
    /// The object is a live IUIAutomationElement.
    unsafe fn element(&self) -> &ElementVtbl {
        // SAFETY: a COM object starts with a pointer to its method table.
        unsafe { &**(self.0 as *const *const ElementVtbl) }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a COM call that succeeded.
        unsafe { release(self.0) }
    }
}

/// A BSTR, freed when dropped.
struct Bstr(*mut u16);

impl Bstr {
    fn new(text: &str) -> Option<Bstr> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a NUL-terminated string, which the call copies.
        let made = unsafe { SysAllocString(wide.as_ptr()) };
        (!made.is_null()).then_some(Bstr(made))
    }

    fn text(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        // SAFETY: a BSTR knows its own length, in UTF-16 units.
        unsafe {
            let len = SysStringLen(self.0) as usize;
            String::from_utf16_lossy(std::slice::from_raw_parts(self.0, len))
        }
    }
}

impl Drop for Bstr {
    fn drop(&mut self) {
        // SAFETY: allocated by SysAllocString (here or by the call that
        // handed it over) and not freed since; null is a no-op.
        unsafe { SysFreeString(self.0) }
    }
}

/// The window did not answer: it closed mid-read, or its app is busy.
struct Unread;

/// What the Claude app's window says about its chats.
enum Tabs {
    /// No sidebar to go by: the window is one session.
    Window,
    /// The Code view is showing, whose sessions report through hooks.
    Hooks,
    /// The chats marked as running, with the open one when its Stop button
    /// shows. None when the window did not answer this time.
    Sidebar(Option<Vec<String>>),
}

/// The three things looked for, made once: the conditions are plain data,
/// good for every window.
struct Conditions {
    /// A button with one of the Stop button's names.
    stop: Com,
    /// The "Code" choice at the top of the Claude app.
    code: Com,
    /// Any link: the sidebar's rows are links.
    links: Com,
}

/// UI Automation, on the thread that made it. It holds raw pointers, so it
/// cannot be sent to another thread.
struct Uia {
    automation: Raw,
    /// None only while being made or dropped.
    conditions: Option<Conditions>,
}

impl Uia {
    fn new() -> Option<Uia> {
        // SAFETY: COM is started on this thread and, when the object cannot
        // be made, stopped again; the out pointer is valid.
        let mut uia = unsafe {
            if CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED) < 0 {
                return None;
            }
            let mut automation: Raw = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_AUTOMATION,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_AUTOMATION,
                &mut automation,
            );
            if hr < 0 || automation.is_null() {
                CoUninitialize();
                return None;
            }
            Uia {
                automation,
                conditions: None,
            }
        };
        // Dropping `uia` on the way out stops COM again.
        uia.conditions = Some(Conditions {
            stop: uia.stop_button()?,
            code: uia.named(UIA_RADIO_BUTTON_CONTROL_TYPE, "Code")?,
            links: uia.kind(UIA_HYPERLINK_CONTROL_TYPE)?,
        });
        Some(uia)
    }

    fn table(&self) -> &AutomationVtbl {
        // SAFETY: `automation` is a live IUIAutomation, which starts with a
        // pointer to its method table.
        unsafe { &**(self.automation as *const *const AutomationVtbl) }
    }

    /// "This property has this value."
    fn property(&self, id: i32, value: Variant) -> Option<Com> {
        let mut out: Raw = std::ptr::null_mut();
        // SAFETY: slot 23 of a live IUIAutomation; the call copies the value.
        let hr = unsafe {
            (self.table().create_property_condition)(self.automation, id, value, &mut out)
        };
        Com::got(hr, out)
    }

    /// Both conditions (`all`), or either of them.
    fn pair(&self, all: bool, a: &Com, b: &Com) -> Option<Com> {
        let table = self.table();
        let make = if all {
            table.create_and_condition
        } else {
            table.create_or_condition
        };
        let mut out: Raw = std::ptr::null_mut();
        // SAFETY: slot 25 or 28 of a live IUIAutomation, with two live
        // conditions.
        let hr = unsafe { make(self.automation, a.0, b.0, &mut out) };
        Com::got(hr, out)
    }

    /// "It is this kind of control."
    fn kind(&self, control: usize) -> Option<Com> {
        let value = Variant {
            kind: VT_I4,
            reserved: [0; 3],
            value: [control, 0],
        };
        self.property(UIA_CONTROL_TYPE_PROPERTY, value)
    }

    /// "It is called this."
    fn called(&self, name: &str) -> Option<Com> {
        let text = Bstr::new(name)?;
        let value = Variant {
            kind: VT_BSTR,
            reserved: [0; 3],
            value: [text.0 as usize, 0],
        };
        self.property(UIA_NAME_PROPERTY, value)
    }

    /// "It is this kind of control and is called this."
    fn named(&self, control: usize, name: &str) -> Option<Com> {
        self.pair(true, &self.kind(control)?, &self.called(name)?)
    }

    /// A button with one of the Stop button's names.
    fn stop_button(&self) -> Option<Com> {
        let mut names: Option<Com> = None;
        for name in STOP_NAMES {
            let one = self.called(name)?;
            names = Some(match names {
                Some(so_far) => self.pair(false, &so_far, &one)?,
                None => one,
            });
        }
        self.pair(true, &self.kind(UIA_BUTTON_CONTROL_TYPE)?, &names?)
    }

    fn root(&self, hwnd: i64) -> Result<Com, Unread> {
        let mut root: Raw = std::ptr::null_mut();
        // SAFETY: slot 6 of a live IUIAutomation.
        let hr = unsafe {
            (self.table().element_from_handle)(self.automation, hwnd as isize, &mut root)
        };
        Com::got(hr, root).ok_or(Unread)
    }

    /// The first thing under `root` that meets `condition`, if there is one.
    fn first(&self, root: &Com, condition: &Com) -> Result<Option<Com>, Unread> {
        let mut found: Raw = std::ptr::null_mut();
        // SAFETY: `root` is a live IUIAutomationElement; slot 5 is FindFirst.
        let hr = unsafe {
            (root.element().find_first)(root.0, TREE_SCOPE_DESCENDANTS, condition.0, &mut found)
        };
        if hr < 0 {
            return Err(Unread);
        }
        Ok((!found.is_null()).then_some(Com(found)))
    }

    /// The name of everything under `root` that meets `condition`.
    fn names(&self, root: &Com, condition: &Com) -> Result<Vec<String>, Unread> {
        let mut found: Raw = std::ptr::null_mut();
        // SAFETY: `root` is a live IUIAutomationElement; slot 6 is FindAll.
        let hr = unsafe {
            (root.element().find_all)(root.0, TREE_SCOPE_DESCENDANTS, condition.0, &mut found)
        };
        let list = Com::got(hr, found).ok_or(Unread)?;
        let mut names = Vec::new();
        // SAFETY: `list` is a live IUIAutomationElementArray, which starts
        // with a pointer to its method table; each element it hands out is
        // a live IUIAutomationElement, released when its `Com` drops.
        unsafe {
            let table = &**(list.0 as *const *const ArrayVtbl);
            let mut count = 0i32;
            if (table.length)(list.0, &mut count) < 0 {
                return Err(Unread);
            }
            for i in 0..count {
                let mut item: Raw = std::ptr::null_mut();
                let hr = (table.element)(list.0, i, &mut item);
                let Some(item) = Com::got(hr, item) else {
                    continue;
                };
                let mut name: *mut u16 = std::ptr::null_mut();
                // Slot 23 is get_CurrentName; the BSTR is ours to free.
                let hr = (item.element().current_name)(item.0, &mut name);
                let name = Bstr(name);
                if hr >= 0 {
                    names.push(name.text());
                }
            }
        }
        Ok(names)
    }

    /// Whether a choice (a tab, a radio button) is the selected one.
    fn selected(&self, choice: &Com) -> Result<bool, Unread> {
        let mut value = Variant {
            kind: 0,
            reserved: [0; 3],
            value: [0; 2],
        };
        // SAFETY: `choice` is a live IUIAutomationElement; slot 10 is
        // GetCurrentPropertyValue, which fills the VARIANT. It is cleared
        // whatever it came back holding.
        unsafe {
            let hr = (choice.element().current_property_value)(
                choice.0,
                UIA_SELECTION_ITEM_IS_SELECTED_PROPERTY,
                &mut value,
            );
            // A VARIANT_BOOL is 16 bits: all ones for true.
            let on = value.kind == VT_BOOL && (value.value[0] & 0xFFFF) != 0;
            VariantClear(&mut value);
            if hr < 0 {
                return Err(Unread);
            }
            Ok(on)
        }
    }

    /// Whether `root` shows a Stop button.
    fn stop_showing(&self, root: &Com) -> Result<bool, Unread> {
        let Some(conditions) = &self.conditions else {
            return Err(Unread);
        };
        let Some(button) = self.first(root, &conditions.stop)? else {
            return Ok(false);
        };
        let mut offscreen = 0i32;
        // SAFETY: a live IUIAutomationElement; slot 38 is
        // get_CurrentIsOffscreen.
        let hr = unsafe { (button.element().is_offscreen)(button.0, &mut offscreen) };
        if hr < 0 {
            return Err(Unread);
        }
        Ok(offscreen == 0)
    }

    /// Whether the window shows a Stop button; None when it could not be
    /// read (the window closed mid-read, or the app is not answering).
    fn generating(&self, hwnd: i64) -> Option<bool> {
        let root = self.root(hwnd).ok()?;
        self.stop_showing(&root).ok()
    }

    /// What the Claude app's window says about its chats. `open` is the
    /// chat its title names.
    fn tabs(&self, hwnd: i64, open: &str) -> Tabs {
        self.read_tabs(hwnd, open).unwrap_or(Tabs::Sidebar(None))
    }

    fn read_tabs(&self, hwnd: i64, open: &str) -> Result<Tabs, Unread> {
        let conditions = self.conditions.as_ref().ok_or(Unread)?;
        let root = self.root(hwnd)?;
        let Some(code) = self.first(&root, &conditions.code)? else {
            return Ok(Tabs::Window);
        };
        if self.selected(&code)? {
            return Ok(Tabs::Hooks);
        }
        let mut running: Vec<String> = Vec::new();
        for row in self.names(&root, &conditions.links)? {
            if let Some(title) = running_title(&row) {
                if !running.contains(&title) {
                    running.push(title);
                }
            }
        }
        // The open chat may not be marked in the sidebar; its Stop button
        // says it is busy.
        let open_busy = !open.is_empty() && self.stop_showing(&root).unwrap_or(false);
        if open_busy && !running.iter().any(|t| t == open) {
            running.push(open.to_string());
        }
        Ok(Tabs::Sidebar(Some(running)))
    }
}

impl Drop for Uia {
    fn drop(&mut self) {
        // The conditions go first: every object is released before COM is
        // stopped on the thread that started it.
        self.conditions = None;
        // SAFETY: as above; the automation object is ours.
        unsafe {
            release(self.automation);
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::sessions::{CardKind, SessionBook};
    use super::*;
    use std::mem::{offset_of, size_of};

    fn tabs(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn names(events: &[HookEvent]) -> Vec<(&str, &str)> {
        events
            .iter()
            .map(|e| (e.name.as_str(), e.session_id.as_str()))
            .collect()
    }

    #[test]
    fn a_stop_button_starts_a_session_and_two_misses_end_it() {
        let mut t = Tracker::default();
        let idle = t.observe(5, 100, "Claude", true, Some(false), false);
        assert_eq!(idle, None, "an idle window is ignored");
        assert!(!t.any());
        let start = t.observe(5, 100, "Claude", true, Some(true), false);
        let start = start.expect("the Stop button starts a session");
        assert_eq!(start.name, "UserPromptSubmit");
        assert_eq!(start.session_id, "chat:5");
        assert_eq!(
            (start.agent.as_str(), start.label.as_str()),
            ("chat", "Chat")
        );
        assert_eq!(
            (start.host.as_str(), start.hwnd, start.pid),
            ("Claude", 5, 100)
        );
        assert!(t.is_watching(5) && t.any());
        assert_eq!(t.watched(), [5]);
        // Still writing: nothing new to say.
        assert_eq!(t.observe(5, 100, "Claude", true, Some(true), false), None);
        // A read that failed is not a miss, and one miss is not the end.
        assert_eq!(t.observe(5, 100, "Claude", true, None, false), None);
        assert_eq!(t.observe(5, 100, "Claude", true, Some(false), false), None);
        // The button coming back starts the count again.
        assert_eq!(t.observe(5, 100, "Claude", true, Some(true), false), None);
        assert_eq!(t.observe(5, 100, "Claude", true, Some(false), false), None);
        let done = t.observe(5, 100, "Claude", true, Some(false), false);
        assert_eq!(done.map(|e| e.name), Some("Stop".to_string()));
        assert!(!t.is_watching(5));
    }

    #[test]
    fn a_reply_you_watched_finish_or_a_closed_window_shows_no_card() {
        let mut t = Tracker::default();
        t.observe(6, 200, "ChatGPT", true, Some(true), false);
        t.observe(6, 200, "ChatGPT", true, Some(false), true);
        let seen = t.observe(6, 200, "ChatGPT", true, Some(false), true);
        assert_eq!(seen.map(|e| e.name), Some("Interrupt".to_string()));
        t.observe(7, 300, "ChatGPT", true, Some(true), false);
        let closed = t.observe(7, 300, "", false, None, false);
        assert_eq!(closed.map(|e| e.name), Some("SessionEnd".to_string()));
        // A window that was never watched closing says nothing.
        assert_eq!(t.observe(8, 400, "", false, None, false), None);
    }

    #[test]
    fn each_running_chat_in_the_claude_sidebar_is_its_own_session() {
        let mut t = Tracker::default();
        let two = tabs(&["Trip plan", "Tax notes"]);
        let started = t.observe_tabs(9, 1, "Claude", true, Some(&two), None);
        assert_eq!(
            names(&started),
            [
                ("UserPromptSubmit", "chat:9:Trip plan"),
                ("UserPromptSubmit", "chat:9:Tax notes"),
            ]
        );
        assert_eq!(started[0].label, "Trip plan");
        assert_eq!((started[0].host.as_str(), started[0].hwnd), ("Claude", 9));
        // One window, however many chats.
        assert_eq!(t.watched(), [9]);
        // A row named twice in one read is one chat.
        let twice = tabs(&["Trip plan", "Trip plan", "Tax notes"]);
        assert!(t
            .observe_tabs(9, 1, "Claude", true, Some(&twice), None)
            .is_empty());
        // A third chat starts while the first two run.
        let three = tabs(&["Trip plan", "Tax notes", "Recipe"]);
        let more = t.observe_tabs(9, 1, "Claude", true, Some(&three), None);
        assert_eq!(names(&more), [("UserPromptSubmit", "chat:9:Recipe")]);
        // "Tax notes" finishes: two misses, counted for that chat alone.
        let left = tabs(&["Trip plan", "Recipe"]);
        assert!(t
            .observe_tabs(9, 1, "Claude", true, Some(&left), None)
            .is_empty());
        // A read that failed in between is not a miss.
        assert!(t.observe_tabs(9, 1, "Claude", true, None, None).is_empty());
        let done = t.observe_tabs(9, 1, "Claude", true, Some(&left), None);
        assert_eq!(names(&done), [("Stop", "chat:9:Tax notes")]);
        assert_eq!(done[0].label, "Tax notes");
        // "Recipe" finishes while it is the chat you are looking at, and
        // "Trip plan" while you are looking at another: only one is news.
        let none: Vec<String> = Vec::new();
        t.observe_tabs(9, 1, "Claude", true, Some(&none), Some("Recipe"));
        let ended = t.observe_tabs(9, 1, "Claude", true, Some(&none), Some("Recipe"));
        assert_eq!(
            names(&ended),
            [("Interrupt", "chat:9:Recipe"), ("Stop", "chat:9:Trip plan")]
        );
        assert!(!t.any());
        // The window closing ends every chat in it, and only in it.
        t.observe_tabs(9, 1, "Claude", true, Some(&two), None);
        t.observe(10, 2, "ChatGPT", true, Some(true), false);
        let closed = t.observe_tabs(9, 1, "", false, None, None);
        assert_eq!(
            names(&closed),
            [
                ("SessionEnd", "chat:9:Tax notes"),
                ("SessionEnd", "chat:9:Trip plan"),
            ]
        );
        assert_eq!(t.watched(), [10]);
    }

    #[test]
    fn sidebar_rows_and_window_titles_name_the_chat() {
        assert_eq!(
            running_title("Trip plan Running").as_deref(),
            Some("Trip plan")
        );
        assert_eq!(
            running_title("Fix tests Started by Claude from Trip plan Running").as_deref(),
            Some("Fix tests")
        );
        // Not busy, no title, or only the word.
        assert_eq!(running_title("Trip plan"), None);
        assert_eq!(running_title("Running"), None);
        assert_eq!(running_title(" Running"), None);
        assert_eq!(running_title("Trip plan running"), None);
        assert_eq!(running_title(""), None);
        // A chat whose own title starts with the phrase keeps it.
        assert_eq!(
            running_title(" Started by Claude from X Running").as_deref(),
            Some("Started by Claude from X")
        );
        assert_eq!(open_title("Trip plan \u{2014} Claude"), "Trip plan");
        assert_eq!(open_title("  Trip plan - Claude "), "Trip plan");
        assert_eq!(open_title("Claude"), "");
        assert_eq!(open_title("Trip plan \u{2014} ChatGPT"), "");
        assert_eq!(open_title(""), "");
    }

    #[test]
    fn the_card_reads_chat_finished_and_names_the_app() {
        let mut book = SessionBook::default();
        let mut t = Tracker::default();
        let start = t.observe(9, 1, "Claude", true, Some(true), false);
        assert_eq!(book.apply(&start.expect("a start"), 1_000), None);
        assert_eq!(book.busy_count(), 1);
        // The chat watcher leaves a window alone only for a hook session.
        assert!(!book.hook_busy_in(9));
        t.observe(9, 1, "Claude", true, Some(false), false);
        let stop = t.observe(9, 1, "Claude", true, Some(false), false);
        let card = book.apply(&stop.expect("a stop"), 2_000).expect("a card");
        assert_eq!(card.kind, CardKind::Done);
        assert_eq!(card.title, "Chat finished");
        assert_eq!(card.host, "Claude");
        assert_eq!(card.detail, "Ready for your next prompt.");
        assert!(!card.background && !card.wants_snippet);
        assert_eq!(book.busy_count(), 0);
        // A chat from the sidebar is named on its card.
        let one = tabs(&["Trip plan"]);
        let none: Vec<String> = Vec::new();
        let start = t.observe_tabs(9, 1, "Claude", true, Some(&one), None);
        book.apply(&start[0], 3_000);
        t.observe_tabs(9, 1, "Claude", true, Some(&none), None);
        let stop = t.observe_tabs(9, 1, "Claude", true, Some(&none), None);
        let card = book.apply(&stop[0], 4_000).expect("a card");
        assert_eq!(card.title, "Trip plan finished");
        assert!(book.forget_agent("chat"));
        assert!(book.is_empty() && !book.forget_agent("chat"));
    }

    #[test]
    fn only_the_two_chat_apps_count() {
        assert_eq!(app_of("claude.exe"), Some("Claude"));
        assert_eq!(app_of("Claude.exe"), Some("Claude"));
        assert_eq!(app_of("ChatGPT.exe"), Some("ChatGPT"));
        assert_eq!(app_of("Code.exe"), None);
        assert_eq!(app_of(""), None);
    }

    #[test]
    fn leaving_a_window_is_noticed_once() {
        let mut last = 0;
        assert_eq!(switched(&mut last, 10), None, "nothing was in front");
        assert_eq!(switched(&mut last, 10), None, "the same window still is");
        assert_eq!(switched(&mut last, 20), Some(10));
        assert_eq!(switched(&mut last, 0), Some(20));
        assert_eq!(last, 0);
    }

    #[test]
    fn nothing_is_planned_until_a_window_is_left() {
        let mut plan = Plan::default();
        // Idle: no wake-up at all.
        assert_eq!(plan.wait(0), None);
        assert!(plan.due(1_000_000).is_empty() && !plan.reread_due(1_000_000));
        plan.keep(false, 1_000_000);
        assert_eq!(plan.wait(1_000_000), None);
        // You leave a chat window: it is read once it has settled.
        plan.left(5, 10_000);
        assert_eq!(plan.wait(10_000), Some(SETTLE_MS));
        assert!(plan.due(10_000 + SETTLE_MS - 1).is_empty());
        let due = plan.due(10_000 + SETTLE_MS);
        assert_eq!(
            due,
            [Check {
                hwnd: 5,
                at: 10_500,
                retry: true
            }]
        );
        // It showed nothing: one more look, and that one is the last.
        plan.again(5, 10_600);
        assert_eq!(plan.wait(10_600), Some(RETRY_MS));
        let due = plan.due(10_600 + RETRY_MS);
        assert_eq!((due.len(), due[0].retry), (1, false));
        // Still nothing, and nothing is watched: back to sleep.
        plan.keep(false, 11_400);
        assert_eq!(plan.wait(11_400), None);
    }

    #[test]
    fn watched_windows_are_read_every_few_seconds_and_only_while_watched() {
        let mut plan = Plan::default();
        // A reply is under way: the first round is 2.5 s off.
        plan.keep(true, 1_000);
        assert_eq!(plan.wait(1_000), Some(READ_MS));
        assert!(!plan.reread_due(1_000 + READ_MS - 1));
        // Keeping it going does not push the round back.
        plan.keep(true, 2_000);
        assert_eq!(plan.wait(2_000), Some(READ_MS - 1_000));
        assert!(plan.reread_due(1_000 + READ_MS));
        // The round is taken once, and the next is set after it.
        assert!(!plan.reread_due(1_000 + READ_MS));
        plan.keep(true, 3_600);
        assert_eq!(plan.wait(3_600), Some(READ_MS));
        // The reply finished: the rounds stop.
        plan.keep(false, 4_000);
        assert_eq!(plan.wait(4_000), None);
        assert!(!plan.reread_due(100_000));
        // Whichever comes first is what the thread wakes for, and a time
        // already past is no wait at all.
        plan.keep(true, 5_000);
        plan.left(7, 5_100);
        assert_eq!(plan.wait(5_100), Some(SETTLE_MS));
        assert_eq!(plan.wait(9_000), Some(0));
        // Leaving the same window twice plans one read, at the later time.
        plan.left(7, 5_300);
        assert!(plan.due(5_100 + SETTLE_MS).is_empty());
        assert_eq!(plan.due(5_300 + SETTLE_MS).len(), 1);
        // A retry does not replace a newer plan for the window.
        plan.left(7, 6_000);
        plan.again(7, 6_100);
        let due = plan.due(7_000);
        assert_eq!((due.len(), due[0].retry), (1, true));
    }

    #[test]
    fn a_problem_is_said_once_until_watching_is_switched_on_again() {
        let mut said = String::new();
        assert!(say_once(&mut said, "Windows UI Automation did not load."));
        assert_eq!(
            said,
            "Chat watching stopped: Windows UI Automation did not load."
        );
        // A second failure adds nothing and is not announced.
        assert!(!say_once(&mut said, "it ran into an error."));
        assert!(said.ends_with("did not load."));
        // Switching it on clears the reason (`set`), and the next is said.
        said.clear();
        assert!(say_once(&mut said, "it ran into an error."));
    }

    #[test]
    fn the_method_tables_put_each_call_in_its_slot() {
        let slot = size_of::<usize>();
        assert_eq!(offset_of!(UnknownVtbl, release), 2 * slot);
        assert_eq!(offset_of!(AutomationVtbl, element_from_handle), 6 * slot);
        assert_eq!(
            offset_of!(AutomationVtbl, create_property_condition),
            23 * slot
        );
        assert_eq!(offset_of!(AutomationVtbl, create_and_condition), 25 * slot);
        assert_eq!(offset_of!(AutomationVtbl, create_or_condition), 28 * slot);
        assert_eq!(offset_of!(ElementVtbl, find_first), 5 * slot);
        assert_eq!(offset_of!(ElementVtbl, find_all), 6 * slot);
        assert_eq!(offset_of!(ElementVtbl, current_property_value), 10 * slot);
        assert_eq!(offset_of!(ElementVtbl, current_name), 23 * slot);
        assert_eq!(offset_of!(ElementVtbl, is_offscreen), 38 * slot);
        assert_eq!(offset_of!(ArrayVtbl, length), 3 * slot);
        assert_eq!(offset_of!(ArrayVtbl, element), 4 * slot);
        // A VARIANT is 24 bytes on 64-bit Windows, 16 on 32-bit.
        assert_eq!(size_of::<Variant>(), 8 + 2 * slot);
        assert_eq!(size_of::<Guid>(), 16);
        // A MSG is 48 bytes on 64-bit Windows.
        if slot == 8 {
            assert_eq!(size_of::<Msg>(), 48);
        }
    }

    /// The slots and numbers above are written out by hand. The `windows`
    /// crate declares the same interfaces from Microsoft's own metadata, so
    /// the two are held against each other here.
    #[test]
    fn the_hand_written_tables_agree_with_windows_own() {
        use windows::Win32::UI::Accessibility as theirs;
        assert_eq!(
            offset_of!(AutomationVtbl, element_from_handle),
            offset_of!(theirs::IUIAutomation_Vtbl, ElementFromHandle)
        );
        assert_eq!(
            offset_of!(AutomationVtbl, create_property_condition),
            offset_of!(theirs::IUIAutomation_Vtbl, CreatePropertyCondition)
        );
        assert_eq!(
            offset_of!(AutomationVtbl, create_and_condition),
            offset_of!(theirs::IUIAutomation_Vtbl, CreateAndCondition)
        );
        assert_eq!(
            offset_of!(AutomationVtbl, create_or_condition),
            offset_of!(theirs::IUIAutomation_Vtbl, CreateOrCondition)
        );
        assert_eq!(
            offset_of!(ElementVtbl, find_first),
            offset_of!(theirs::IUIAutomationElement_Vtbl, FindFirst)
        );
        assert_eq!(
            offset_of!(ElementVtbl, find_all),
            offset_of!(theirs::IUIAutomationElement_Vtbl, FindAll)
        );
        assert_eq!(
            offset_of!(ElementVtbl, current_property_value),
            offset_of!(theirs::IUIAutomationElement_Vtbl, GetCurrentPropertyValue)
        );
        assert_eq!(
            offset_of!(ElementVtbl, current_name),
            offset_of!(theirs::IUIAutomationElement_Vtbl, CurrentName)
        );
        assert_eq!(
            offset_of!(ElementVtbl, is_offscreen),
            offset_of!(theirs::IUIAutomationElement_Vtbl, CurrentIsOffscreen)
        );
        assert_eq!(
            offset_of!(ArrayVtbl, length),
            offset_of!(theirs::IUIAutomationElementArray_Vtbl, Length)
        );
        assert_eq!(
            offset_of!(ArrayVtbl, element),
            offset_of!(theirs::IUIAutomationElementArray_Vtbl, GetElement)
        );
        assert_eq!(
            UIA_CONTROL_TYPE_PROPERTY,
            theirs::UIA_ControlTypePropertyId.0
        );
        assert_eq!(UIA_NAME_PROPERTY, theirs::UIA_NamePropertyId.0);
        assert_eq!(
            UIA_SELECTION_ITEM_IS_SELECTED_PROPERTY,
            theirs::UIA_SelectionItemIsSelectedPropertyId.0
        );
        assert_eq!(
            UIA_BUTTON_CONTROL_TYPE as i32,
            theirs::UIA_ButtonControlTypeId.0
        );
        assert_eq!(
            UIA_HYPERLINK_CONTROL_TYPE as i32,
            theirs::UIA_HyperlinkControlTypeId.0
        );
        assert_eq!(
            UIA_RADIO_BUTTON_CONTROL_TYPE as i32,
            theirs::UIA_RadioButtonControlTypeId.0
        );
        assert_eq!(TREE_SCOPE_DESCENDANTS, theirs::TreeScope_Descendants.0);
        assert_eq!(EVENT_SYSTEM_FOREGROUND, 3);
    }
}
