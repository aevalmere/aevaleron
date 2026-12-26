//! The Win32 calls agent watching needs: the process tree above a hook
//! call, the window that hosts a session, bringing that window to the
//! front, and how long the person has been away. Port of Aevalsistant's
//! `Windows.cs`.
//!
//! The declarations are this module's own, with plain integer handles, so
//! the hook client (which runs on every agent event and must start fast)
//! pulls in nothing else.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

#[repr(C)]
struct LastInput {
    size: u32,
    time: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn CloseHandle(handle: isize) -> i32;
    fn GetProcessTimes(
        process: isize,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn GetExitCodeProcess(process: isize, code: *mut u32) -> i32;
    fn QueryFullProcessImageNameW(
        process: isize,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn AttachConsole(pid: u32) -> i32;
    fn FreeConsole() -> i32;
    fn GetConsoleWindow() -> isize;
    fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    fn GetTickCount() -> u32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: isize,
    ) -> isize;
    fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
    fn SetNamedPipeHandleState(
        pipe: isize,
        mode: *const u32,
        max_count: *const u32,
        timeout: *const u32,
    ) -> i32;
    fn ReadFile(
        file: isize,
        buf: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        file: isize,
        buf: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetLastError() -> u32;
    fn GetStdHandle(which: u32) -> isize;
}

#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
    fn VerQueryValueW(
        block: *const c_void,
        sub: *const u16,
        buffer: *mut *mut c_void,
        len: *mut u32,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn GetAncestor(hwnd: isize, flags: u32) -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, param: isize) -> i32;
    fn GetWindow(hwnd: isize, command: u32) -> isize;
    fn GetWindowTextLengthW(hwnd: isize) -> i32;
    fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
    fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    fn ShowWindow(hwnd: isize, command: i32) -> i32;
    fn GetForegroundWindow() -> isize;
    fn AttachThreadInput(from: u32, to: u32, attach: i32) -> i32;
    fn BringWindowToTop(hwnd: isize) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn SwitchToThisWindow(hwnd: isize, alt_tab: i32);
    fn GetLastInputInfo(info: *mut LastInput) -> i32;
    fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
    fn CloseDesktop(desktop: isize) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(hwnd: isize, attribute: u32, value: *mut c_void, size: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHQueryUserNotificationState(state: *mut i32) -> i32;
}

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(sound: *const u8, module: isize, flags: u32) -> i32;
}

/// SND_ASYNC, SND_NODEFAULT and SND_MEMORY.
const SND_FLAGS: u32 = 0x1 | 0x2 | 0x4;

/// Plays a whole WAV file held in memory and returns at once. A sound
/// still playing from an earlier call is cut off by this one.
pub fn play_wav(wav: &'static [u8]) {
    // SAFETY: the sound is a whole WAV file in memory that is never freed,
    // which an asynchronous play needs it to be.
    unsafe {
        PlaySoundW(wav.as_ptr(), 0, SND_FLAGS);
    }
}

const TH32CS_SNAPPROCESS: u32 = 0x2;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const STILL_ACTIVE: u32 = 259;
const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
const GA_ROOT: u32 = 2;
const GA_ROOTOWNER: u32 = 3;
const GW_OWNER: u32 = 4;
const GWL_EXSTYLE: i32 = -20;
const WS_EX_TOOLWINDOW: isize = 0x80;
const DWMWA_CLOAKED: u32 = 14;
const SW_RESTORE: i32 = 9;

/// The long-lived process of each agent, used to notice when a session's
/// agent has exited. IDE agents (Cursor, Windsurf) run inside the editor's
/// helper processes, which can be short-lived, so they get none and fall
/// back to the inactivity timeout.
fn agent_processes(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => &["claude.exe", "node.exe", "bun.exe"],
        "codex" => &["codex.exe"],
        "gemini" => &["gemini.exe", "node.exe"],
        "copilot" => &["copilot.exe", "node.exe"],
        "cursor" => &["cursor-agent.exe"],
        "opencode" => &["opencode.exe"],
        _ => &[],
    }
}

const ANY_AGENT: [&str; 8] = [
    "claude.exe",
    "node.exe",
    "bun.exe",
    "codex.exe",
    "gemini.exe",
    "copilot.exe",
    "cursor-agent.exe",
    "opencode.exe",
];

/// The walk up the tree stops at the shell and the session's own roots.
const STOP_AT: [&str; 6] = [
    "explorer.exe",
    "services.exe",
    "svchost.exe",
    "wininit.exe",
    "winlogon.exe",
    "userinit.exe",
];

const NAMES: [(&str, &str); 28] = [
    ("code.exe", "VS Code"),
    ("code - insiders.exe", "VS Code Insiders"),
    ("cursor.exe", "Cursor"),
    ("windsurf.exe", "Windsurf"),
    ("zed.exe", "Zed"),
    ("studio64.exe", "Android Studio"),
    ("studio.exe", "Android Studio"),
    ("idea64.exe", "IntelliJ IDEA"),
    ("pycharm64.exe", "PyCharm"),
    ("webstorm64.exe", "WebStorm"),
    ("rider64.exe", "Rider"),
    ("clion64.exe", "CLion"),
    ("goland64.exe", "GoLand"),
    ("phpstorm64.exe", "PhpStorm"),
    ("claude.exe", "Claude"),
    ("chatgpt.exe", "ChatGPT"),
    ("kiro.exe", "Kiro"),
    ("trae.exe", "Trae"),
    ("windowsterminal.exe", "Terminal"),
    ("conhost.exe", "Console"),
    ("openconsole.exe", "Terminal"),
    ("wezterm-gui.exe", "WezTerm"),
    ("alacritty.exe", "Alacritty"),
    ("hyper.exe", "Hyper"),
    ("tabby.exe", "Tabby"),
    ("warp.exe", "Warp"),
    ("mintty.exe", "Git Bash"),
    ("powershell.exe", "PowerShell"),
];

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
}

/// What the hook client learns about where it was called from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub window: i64,
    pub agent_pid: u32,
    pub agent_start: u64,
    pub outer_pid: u32,
    pub outer_start: u64,
    pub host: String,
}

struct Handle(isize);

impl Handle {
    fn process(pid: u32) -> Option<Handle> {
        // SAFETY: a query-only handle, closed on drop.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h == 0 {
            None
        } else {
            Some(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// When the process started, as a FILETIME; 0 when it cannot be read.
pub fn start_time(pid: u32) -> u64 {
    let Some(h) = Handle::process(pid) else {
        return 0;
    };
    let (mut created, mut a, mut b, mut c) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: four valid out pointers of FILETIME's size.
    let ok = unsafe { GetProcessTimes(h.0, &mut created, &mut a, &mut b, &mut c) };
    if ok != 0 {
        created
    } else {
        0
    }
}

pub fn own_pid() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetCurrentProcessId() }
}

/// Whether `pid` still runs and is the process that started at `start`
/// (a recycled pid belongs to some other program).
pub fn is_alive(pid: u32, start: u64) -> bool {
    let Some(h) = Handle::process(pid) else {
        return false;
    };
    let mut code = 0u32;
    // SAFETY: a valid out pointer.
    if unsafe { GetExitCodeProcess(h.0, &mut code) } == 0 || code != STILL_ACTIVE {
        return false;
    }
    let (mut created, mut a, mut b, mut c) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: four valid out pointers.
    let ok = unsafe { GetProcessTimes(h.0, &mut created, &mut a, &mut b, &mut c) };
    start == 0 || ok == 0 || created == start
}

pub fn image_path(pid: u32) -> String {
    let Some(h) = Handle::process(pid) else {
        return String::new();
    };
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    // SAFETY: the buffer is `size` units long.
    let ok = unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..size as usize])
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The name people know an app by: "VS Code" for Code.exe, else the exe's
/// name without its extension.
pub fn label_for(pid: u32, exe_name: Option<&str>) -> String {
    let path = image_path(pid);
    let name = exe_name.unwrap_or_else(|| file_name(&path));
    label_of(name)
}

fn label_of(exe: &str) -> String {
    if let Some((_, known)) = NAMES.iter().find(|(n, _)| same(n, exe)) {
        return (*known).to_string();
    }
    let stem = exe.rsplit_once('.').map_or(exe, |(s, _)| s);
    stem.to_string()
}

/// Every process's parent and name.
fn snapshot() -> (HashMap<u32, u32>, HashMap<u32, String>) {
    let mut parent = HashMap::new();
    let mut name = HashMap::new();
    // SAFETY: a snapshot handle, closed below; the entry is sized as the
    // API asks.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1 || snap == 0 {
            return (parent, name);
        }
        let mut pe: ProcessEntry = std::mem::zeroed();
        pe.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            parent.insert(pe.pid, pe.parent);
            name.insert(pe.pid, from_wide(&pe.exe));
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    (parent, name)
}

/// The processes above `pid`, nearest first. A "parent" that started after
/// its child is some other program that reused the pid of a parent that has
/// exited, and ends the walk; a start time of 0 could not be read.
fn chain_from(
    pid: u32,
    parent: &HashMap<u32, u32>,
    name: &HashMap<u32, String>,
    start: impl Fn(u32) -> u64,
) -> Vec<Proc> {
    let mut chain = Vec::new();
    let mut seen = HashSet::from([pid]);
    let mut cur = pid;
    let mut cur_start = start(pid);
    while chain.len() < 40 {
        let Some(up) = parent.get(&cur).copied().filter(|up| *up != 0) else {
            break;
        };
        let Some(up_name) = name.get(&up) else { break };
        if !seen.insert(up) {
            break;
        }
        let up_start = start(up);
        if up_start != 0 && cur_start != 0 && up_start > cur_start {
            break;
        }
        chain.push(Proc {
            pid: up,
            name: up_name.clone(),
        });
        cur = up;
        cur_start = up_start;
    }
    chain
}

pub fn ancestors(pid: u32) -> Vec<Proc> {
    let (parent, name) = snapshot();
    chain_from(pid, &parent, &name, start_time)
}

/// This session's own agent process (the nearest one of `agent`'s) and the
/// agent process above it, if another agent started this one.
fn agents_in(chain: &[Proc], agent: &str) -> (Option<u32>, Option<u32>) {
    let names = agent_processes(agent);
    let Some(own) = chain
        .iter()
        .position(|p| names.iter().any(|n| same(n, &p.name)))
    else {
        return (None, None);
    };
    let outer = chain[own + 1..]
        .iter()
        .find(|p| ANY_AGENT.iter().any(|n| same(n, &p.name)));
    (Some(chain[own].pid), outer.map(|p| p.pid))
}

fn window_pid(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: a valid out pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn title(hwnd: isize) -> String {
    // SAFETY: the buffer is one longer than the length asked for.
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

unsafe extern "system" fn collect(hwnd: isize, param: isize) -> i32 {
    // SAFETY: `param` is the map `visible_windows` passed, alive for the
    // whole enumeration; the rest are queries.
    unsafe {
        let map = &mut *(param as *mut HashMap<u32, Vec<isize>>);
        if IsWindowVisible(hwnd) == 0
            || GetWindow(hwnd, GW_OWNER) != 0
            || GetWindowTextLengthW(hwnd) == 0
        {
            return 1;
        }
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW != 0 {
            return 1;
        }
        let mut cloaked = 0i32;
        let hr = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut i32).cast(), 4);
        if hr == 0 && cloaked != 0 {
            return 1;
        }
        map.entry(window_pid(hwnd)).or_default().push(hwnd);
    }
    1
}

/// Each process's visible top-level windows, most recently used first.
fn visible_windows() -> HashMap<u32, Vec<isize>> {
    let mut map: HashMap<u32, Vec<isize>> = HashMap::new();
    // SAFETY: the callback only uses the map for the length of this call.
    unsafe {
        EnumWindows(collect, &mut map as *mut _ as isize);
    }
    map
}

/// A classic console window, or the Windows Terminal window that owns the
/// pseudo console. The bool is true for a classic console.
fn console_host_window() -> Option<(isize, bool)> {
    // SAFETY: attaches to the parent's console for two queries and lets go.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return None;
        }
        let h = GetConsoleWindow();
        let found = if h == 0 {
            None
        } else if IsWindowVisible(h) != 0 {
            Some((h, true))
        } else {
            let owner = GetAncestor(h, GA_ROOTOWNER);
            (owner != 0 && owner != h && IsWindowVisible(owner) != 0).then_some((owner, false))
        };
        FreeConsole();
        found
    }
}

/// Runs inside the short-lived `--hook` process, whose ancestors are the
/// hook shell, the agent, and above that whatever app started the agent.
pub fn from_hook_process(project: &str, agent: &str) -> Found {
    let mut found = Found::default();
    let chain = ancestors(own_pid());
    let (own, outer) = agents_in(&chain, agent);
    if let Some(pid) = own {
        found.agent_pid = pid;
        found.agent_start = start_time(pid);
    }
    if let Some(pid) = outer {
        found.outer_pid = pid;
        found.outer_start = start_time(pid);
    }
    if let Some((window, classic)) = console_host_window() {
        found.window = window as i64;
        found.host = if classic {
            "Console".to_string()
        } else {
            label_for(window_pid(window), None)
        };
        return found;
    }
    // Otherwise the nearest ancestor that owns windows: Code.exe,
    // studio64.exe, Claude.exe and so on. With several windows (two VS Code
    // workspaces) the one whose title names the project is preferred.
    let windows = visible_windows();
    for p in &chain {
        if STOP_AT.iter().any(|n| same(n, &p.name)) {
            break;
        }
        let Some(list) = windows.get(&p.pid).filter(|l| !l.is_empty()) else {
            continue;
        };
        let needle = project.to_lowercase();
        let named = list
            .iter()
            .find(|h| !needle.is_empty() && title(**h).to_lowercase().contains(&needle));
        found.window = *named.unwrap_or(&list[0]) as i64;
        found.host = label_for(p.pid, Some(&p.name));
        break;
    }
    found
}

/// The window in front; 0 when there is none.
pub fn foreground() -> i64 {
    // SAFETY: a query.
    unsafe { GetForegroundWindow() as i64 }
}

/// The top-level window `hwnd` belongs to; 0 for none.
pub fn root(hwnd: i64) -> i64 {
    if hwnd == 0 {
        return 0;
    }
    // SAFETY: a query; a stale handle answers 0.
    unsafe { GetAncestor(hwnd as isize, GA_ROOT) as i64 }
}

/// The process that owns `hwnd`, and its exe's file name ("Claude.exe").
pub fn window_exe(hwnd: i64) -> (u32, String) {
    let pid = window_pid(hwnd as isize);
    (pid, file_name(&image_path(pid)).to_string())
}

pub fn is_window(hwnd: i64) -> bool {
    // SAFETY: a query.
    hwnd != 0 && unsafe { IsWindow(hwnd as isize) } != 0
}

/// Brings `hwnd` to the front. False when the window is gone.
pub fn focus(hwnd: i64) -> bool {
    if !is_window(hwnd) {
        return false;
    }
    let h = hwnd as isize;
    // SAFETY: plain window calls on a window that exists; the input queues
    // are detached again before returning.
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let fg_thread = if fg == 0 {
            0
        } else {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        };
        let me = GetCurrentThreadId();
        let attached =
            fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
        BringWindowToTop(h);
        SetForegroundWindow(h);
        if attached {
            AttachThreadInput(me, fg_thread, 0);
        }
        if GetForegroundWindow() != h {
            SwitchToThisWindow(h, 1);
        }
    }
    true
}

/// Milliseconds since the last key or mouse input.
pub fn idle_ms() -> u64 {
    let mut info = LastInput {
        size: std::mem::size_of::<LastInput>() as u32,
        time: 0,
    };
    // SAFETY: a sized out struct.
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return 0;
        }
        u64::from(GetTickCount().wrapping_sub(info.time))
    }
}

/// Whether nobody can see or click this app's windows: the session is
/// locked, or Windows is showing its own secure screen (the sign-in screen
/// or an administrator prompt). The desktop that takes input cannot be
/// opened from this one then.
pub fn locked() -> bool {
    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;
    // SAFETY: no pointers; a handle that opened is closed at once.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if desktop == 0 {
            return true;
        }
        CloseDesktop(desktop);
        false
    }
}

/// Whether Windows says not to interrupt: a presentation, or a full-screen
/// app or game.
pub fn do_not_disturb() -> bool {
    let mut state = 0i32;
    // SAFETY: a valid out pointer.
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    // QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, QUNS_PRESENTATION_MODE.
    hr == 0 && matches!(state, 2..=4)
}

// ------------------------------------------------------------ running apps

/// Every running process: its pid and its exe's file name ("Blender.exe").
pub fn processes() -> Vec<(u32, String)> {
    let (_, name) = snapshot();
    let mut list: Vec<(u32, String)> = name.into_iter().collect();
    list.sort_unstable();
    list
}

/// The processes that have a window you can see.
pub fn windowed_pids() -> HashSet<u32> {
    visible_windows().into_keys().collect()
}

/// The name an exe states for itself in its version details ("Blender"),
/// when it has one. Reads the file, so it is not for the UI thread.
pub fn description(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let file = wide(path);
    let mut ignored = 0u32;
    // SAFETY: `file` is NUL-terminated; the block is as long as the size
    // the API asked for, and every pointer read from it is checked against
    // the length the API reports.
    unsafe {
        let size = GetFileVersionInfoSizeW(file.as_ptr(), &mut ignored);
        if size == 0 || size > (4 << 20) {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        if GetFileVersionInfoW(file.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |sub: &str| -> Option<(*const u16, usize)> {
            let sub = wide(sub);
            let mut at: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            let ok = VerQueryValueW(block.as_ptr().cast(), sub.as_ptr(), &mut at, &mut len);
            (ok != 0 && !at.is_null() && len > 0).then_some((at as *const u16, len as usize))
        };
        // The languages the details come in: pairs of language and code
        // page, then US English as most files have it.
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if let Some((at, bytes)) = query("\\VarFileInfo\\Translation") {
            let pairs = std::slice::from_raw_parts(at, bytes / 2);
            langs.extend(pairs.chunks_exact(2).map(|p| (p[0], p[1])));
        }
        langs.push((0x0409, 0x04b0));
        for (lang, page) in langs {
            let sub = format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription");
            if let Some((at, chars)) = query(&sub) {
                let text = from_wide(std::slice::from_raw_parts(at, chars));
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

// ------------------------------------------------------- the command pipe

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const PIPE_READMODE_MESSAGE: u32 = 2;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_MORE_DATA: u32 = 234;
/// The longest answer a command gets.
const MAX_REPLY: usize = 1 << 20;

const ERROR_ACCESS_DENIED: u32 = 5;

/// Why a command got no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipeError {
    /// Nobody serves the pipe: the app is not running.
    Absent,
    /// The pipe is there, but no answer came in time.
    Silent,
    /// The pipe is there and Windows will not let this process open it:
    /// the app runs with more rights than the agent (as administrator).
    Refused,
    /// The pipe is there but was made by another account on this PC, not
    /// by this person's Aevaleron: nothing is sent to it.
    NotOurs,
}

// ---------------------------------------------------------- whose pipe

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
    fn GetTokenInformation(
        token: isize,
        class: u32,
        info: *mut c_void,
        len: u32,
        needed: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityInfo(
        handle: isize,
        kind: u32,
        info: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn LocalFree(memory: isize) -> isize;
}

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER: u32 = 1;
const SE_KERNEL_OBJECT: u32 = 6;
const OWNER_SECURITY_INFORMATION: u32 = 1;
/// The built-in Administrators group and the system account: what owns a
/// pipe made by this person's Aevaleron when it runs as administrator.
const ADMINS: &str = "S-1-5-32-544";
const SYSTEM: &str = "S-1-5-18";

/// A SID as text ("S-1-5-21-..."). None for a null or broken one.
fn sid_text(sid: *const c_void) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is a SID Windows handed out and still owns; `text`
    // receives a buffer that is freed below.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut text) == 0 || text.is_null() {
            return None;
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as isize);
        Some(out)
    }
}

/// The SID of the Windows account this process runs as, read once.
pub fn own_sid() -> Option<&'static str> {
    static SID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SID.get_or_init(|| {
        let mut token = 0isize;
        // SAFETY: the pseudo handle of this process and an out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = Handle(token);
        // A TOKEN_USER is a pointer to the SID, then its flags, then the
        // SID itself; u64s keep the buffer aligned for the pointer.
        let mut buf = [0u64; 16];
        let mut needed = 0u32;
        let size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: a buffer of `size` bytes and an out length.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_USER,
                buf.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: Windows filled the buffer with a TOKEN_USER, whose first
        // field is the pointer to the SID inside the same buffer.
        let sid = unsafe { *(buf.as_ptr() as *const *const c_void) };
        sid_text(sid)
    })
    .as_deref()
}

/// Who may open the app's two pipes, for `CreateNamedPipe`: this Windows
/// account, the system and administrators, and nobody else on the PC. The
/// label lets an agent that runs with ordinary rights reach an app that
/// was started as administrator, which the default would refuse.
pub struct PipeSecurity {
    descriptor: *mut c_void,
    attributes: SecurityAttributes,
}

#[repr(C)]
struct SecurityAttributes {
    len: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

impl PipeSecurity {
    /// None when the account cannot be read; the pipe is then made with
    /// Windows' defaults.
    pub fn new() -> Option<PipeSecurity> {
        let sid = own_sid()?;
        let rule = format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NW;;;ME)");
        let rule = wide(&rule);
        let mut descriptor: *mut c_void = std::ptr::null_mut();
        // SAFETY: a NUL-terminated rule; the descriptor is freed on drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || descriptor.is_null() {
            return None;
        }
        Some(PipeSecurity {
            descriptor,
            attributes: SecurityAttributes {
                len: std::mem::size_of::<SecurityAttributes>() as u32,
                descriptor,
                inherit: 0,
            },
        })
    }

    /// The SECURITY_ATTRIBUTES to hand to the call that makes the pipe.
    /// Good for as long as this value lives.
    pub fn as_ptr(&mut self) -> *mut c_void {
        (&mut self.attributes as *mut SecurityAttributes).cast()
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: the descriptor Windows allocated in `new`, freed once.
        unsafe {
            LocalFree(self.descriptor as isize);
        }
    }
}

/// Whether the pipe behind `handle` was made by this Windows account (or,
/// for an app started as administrator, by the administrators group or
/// the system). A pipe another account made under the app's name gets
/// nothing. When the owner cannot be read the pipe is taken as ours: the
/// check must never cost a hook that would have worked.
pub fn pipe_is_ours(handle: isize) -> bool {
    let Some(me) = own_sid() else {
        return true;
    };
    let mut owner: *mut c_void = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: an open handle and out pointers; the descriptor that holds
    // the owner is freed below.
    let failed = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if failed != 0 {
        return true;
    }
    let who = sid_text(owner);
    // SAFETY: allocated by GetSecurityInfo above.
    unsafe {
        LocalFree(descriptor as isize);
    }
    who.is_none_or(|who| who == me || who == ADMINS || who == SYSTEM)
}

/// The client end of a message pipe: one message out, one back.
pub struct Pipe(Handle);

impl Pipe {
    /// Opens the pipe `name`. While every instance is taken by another
    /// client it waits, `wait_ms` at most.
    pub fn open(name: &str, wait_ms: u32) -> Result<Pipe, PipeError> {
        let path = wide(name);
        let started = std::time::Instant::now();
        loop {
            // SAFETY: a NUL-terminated name and plain flags; the handle is
            // closed when the `Pipe` drops.
            let h = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                )
            };
            if h != 0 && h != -1 {
                let pipe = Pipe(Handle(h));
                if !pipe_is_ours(h) {
                    return Err(PipeError::NotOurs);
                }
                let mode = PIPE_READMODE_MESSAGE;
                // SAFETY: a valid handle and a pointer to the mode. A pipe
                // that refuses message reads still answers in bytes.
                unsafe {
                    SetNamedPipeHandleState(h, &mode, std::ptr::null(), std::ptr::null());
                }
                return Ok(pipe);
            }
            // SAFETY: no arguments; read right after the failed call.
            let why = unsafe { GetLastError() };
            if why == ERROR_FILE_NOT_FOUND {
                return Err(PipeError::Absent);
            }
            if why == ERROR_ACCESS_DENIED {
                return Err(PipeError::Refused);
            }
            let spent = started.elapsed().as_millis() as u64;
            if why != ERROR_PIPE_BUSY || spent >= u64::from(wait_ms) {
                return Err(PipeError::Silent);
            }
            // SAFETY: a NUL-terminated name. Returns when an instance is
            // free or the time is up; the open is tried again either way.
            unsafe {
                WaitNamedPipeW(path.as_ptr(), wait_ms - spent as u32);
            }
        }
    }

    /// Sends `request` as one message and reads the one that comes back.
    /// Blocks until the other end answers or hangs up.
    pub fn ask(&self, request: &[u8]) -> Option<Vec<u8>> {
        let mut done = 0u32;
        // SAFETY: the buffer is `len` bytes long and `done` is a valid out
        // pointer; the handle is open.
        let sent = unsafe {
            WriteFile(
                self.0 .0,
                request.as_ptr(),
                request.len() as u32,
                &mut done,
                std::ptr::null_mut(),
            )
        };
        if sent == 0 || done as usize != request.len() {
            return None;
        }
        let mut reply = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut got = 0u32;
            // SAFETY: as above, for a read into `chunk`.
            let ok = unsafe {
                ReadFile(
                    self.0 .0,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: no arguments; read right after the call.
            let more = ok == 0 && unsafe { GetLastError() } == ERROR_MORE_DATA;
            reply.extend_from_slice(&chunk[..got as usize]);
            if ok != 0 {
                // The whole message has been read.
                return Some(reply);
            }
            if !more || reply.len() > MAX_REPLY {
                // The other end hung up: what came is the answer, if any.
                return (!reply.is_empty()).then_some(reply);
            }
        }
    }
}

/// Whether this process has somewhere to print: an agent's shell hands
/// down a pipe, while a start from Explorer hands down nothing.
pub fn has_output(error: bool) -> bool {
    // STD_OUTPUT_HANDLE is -11, STD_ERROR_HANDLE -12.
    let which = if error { -12i32 } else { -11i32 } as u32;
    // SAFETY: a query.
    let h = unsafe { GetStdHandle(which) };
    h != 0 && h != -1
}

/// Joins the console of the program that started this one, so a command
/// typed by hand in a terminal can print its answer there. False when
/// there is none.
pub fn attach_parent_console() -> bool {
    // SAFETY: no pointers; fails harmlessly when there is no console or
    // this process already has one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
}

/// The 8.3 short form of `path`, when the volume keeps short names.
pub fn short_path(path: &str) -> Option<String> {
    let long = wide(path);
    let mut buf = [0u16; 1024];
    // SAFETY: both buffers are NUL-terminated or sized as passed.
    let n = unsafe { GetShortPathNameW(long.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    (n > 0 && (n as usize) < buf.len()).then(|| from_wide(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (HashMap<u32, u32>, HashMap<u32, String>) {
        // hook(1) <- bash(2) <- claude(3) <- bash(4) <- node(5) <- Code(6) <- explorer(7)
        let names = [
            "Aevaleron.exe",
            "bash.exe",
            "claude.exe",
            "bash.exe",
            "node.exe",
            "Code.exe",
            "explorer.exe",
        ];
        let mut parent = HashMap::new();
        let mut name = HashMap::new();
        for (i, n) in names.iter().enumerate() {
            let pid = i as u32 + 1;
            parent.insert(pid, pid + 1);
            name.insert(pid, n.to_string());
        }
        parent.insert(7, 0);
        (parent, name)
    }

    #[test]
    fn the_chain_walks_up_and_finds_both_agents() {
        let (parent, name) = tree();
        let chain = chain_from(1, &parent, &name, |_| 0);
        let pids: Vec<u32> = chain.iter().map(|p| p.pid).collect();
        assert_eq!(pids, [2, 3, 4, 5, 6, 7]);
        // The nearest claude is this session's; node above it is the agent
        // that started it.
        assert_eq!(agents_in(&chain, "claude"), (Some(3), Some(5)));
        assert_eq!(agents_in(&chain, "codex"), (None, None));
        assert_eq!(agents_in(&chain, "windsurf"), (None, None));
    }

    #[test]
    fn a_recycled_parent_pid_ends_the_walk() {
        let (parent, name) = tree();
        // Process 4 started after its "child" 3: some other program.
        let start = |pid: u32| {
            if pid == 4 {
                2_000
            } else {
                1_000 - u64::from(pid)
            }
        };
        let chain = chain_from(1, &parent, &name, start);
        let pids: Vec<u32> = chain.iter().map(|p| p.pid).collect();
        assert_eq!(pids, [2, 3]);
        // A loop in the table ends it too.
        let mut looped = parent.clone();
        looped.insert(3, 1);
        assert_eq!(chain_from(1, &looped, &name, |_| 0).len(), 2);
    }

    #[test]
    fn apps_get_the_names_people_use() {
        assert_eq!(label_of("Code.exe"), "VS Code");
        assert_eq!(label_of("WindowsTerminal.exe"), "Terminal");
        assert_eq!(label_of("Obsidian.exe"), "Obsidian");
        assert_eq!(label_of(""), "");
        assert_eq!(file_name("C:\\Program Files\\x\\Code.exe"), "Code.exe");
    }

    #[test]
    fn a_pipe_nobody_serves_is_absent() {
        let name = format!(r"\\.\pipe\aevaleron.test.nobody.{}", own_pid());
        assert_eq!(Pipe::open(&name, 50).err(), Some(PipeError::Absent));
    }

    #[test]
    fn this_process_is_listed_and_describes_itself_or_not() {
        let me = own_pid();
        let list = processes();
        assert!(list.iter().any(|(pid, _)| *pid == me));
        assert!(list.iter().all(|(_, name)| !name.contains('\\')));
        // A test binary has no version details; a missing file has none.
        let _ = description(&image_path(me));
        assert_eq!(description(""), None);
        assert_eq!(description(r"C:\no\such\file.exe"), None);
        // Windows' own shell states its name.
        let explorer = std::env::var("WINDIR")
            .map(|w| format!(r"{w}\explorer.exe"))
            .unwrap_or_default();
        if std::path::Path::new(&explorer).is_file() {
            assert!(description(&explorer).is_some_and(|d| !d.is_empty()));
        }
        let _ = windowed_pids();
    }

    #[test]
    fn this_process_is_alive_and_has_a_start() {
        let me = own_pid();
        let start = start_time(me);
        assert!(start > 0);
        assert!(is_alive(me, start));
        assert!(
            !is_alive(me, start + 1),
            "another start time is another process"
        );
        assert!(image_path(me).to_lowercase().ends_with(".exe"));
        assert!(!is_window(0));
    }

    #[test]
    fn a_pipe_this_account_made_is_ours_and_only_ours_to_open() {
        // The account reads as a SID, and the rule for the pipes builds.
        let me = own_sid().expect("this account's SID");
        assert!(me.starts_with("S-1-"), "{me}");
        assert!(PipeSecurity::new().is_some());
        // A pipe made through the app's own call is found to be ours by
        // the client, and answers as before.
        let name = format!(r"\\.\pipe\aeval-test-native-owner-{}", std::process::id());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut server = crate::agents::cmd::open(&name, true).unwrap();
            let client = {
                let name = name.clone();
                tokio::task::spawn_blocking(move || {
                    let pipe = Pipe::open(&name, 2_000).expect("our own pipe opens");
                    pipe.ask(b"ping")
                })
            };
            server.connect().await.unwrap();
            let mut buf = [0u8; 16];
            let n = server.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"ping");
            server.write_all(b"pong").await.unwrap();
            assert_eq!(client.await.unwrap().as_deref(), Some(&b"pong"[..]));
        });
    }
}
