//! Freebuff threads. Freebuff has no hooks, but its desktop app keeps each
//! project's threads in a SQLite file, with a `turn_state` of "idle" or
//! "running". While Freebuff is open those files are read every few seconds,
//! read-only, and only the ones written since the last look; each thread
//! that is running is a working session. Port of Aevalsistant's
//! `Freebuff.cs`.
//!
//! What it costs follows what there is to see: nothing while the setting is
//! off, a look for the folder once a minute on a PC that never had Freebuff,
//! a look for its process every ten seconds while it is closed, and a file
//! time per project every three seconds while it is open. The database is
//! opened only when one of its two files changed.
//!
//! SQLite is the copy that ships with Windows (winsqlite3.dll), loaded when
//! a database first has to be read, so nothing is added to the app and
//! nothing is loaded on a PC without Freebuff.

use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use parking_lot::{Condvar, Mutex};

use super::sessions::HookEvent;

/// Between looks while Freebuff is open.
const OPEN_MS: u64 = 3_000;
/// Between looks for its process while it is closed. Once a minute, as
/// the agents' own quiet look: each one reads the whole process list, and
/// a thread started in Freebuff's first minute is picked up by the next.
const CLOSED_MS: u64 = 60_000;
/// Between looks for its folder on a PC that has none: installing it is
/// rare, and the next look or the next start finds it.
const ABSENT_MS: u64 = 10 * 60_000;
/// How long a read waits on a database Freebuff is writing.
const BUSY_MS: i32 = 500;
/// A thread's title on a card, at most.
const TITLE_CHARS: usize = 60;

const QUERY: &str = "select id, title, project_path, turn_state, ifnull(last_turn_outcome,'') from threads where sidebar_archived_at is null";

/// One Freebuff thread as its project database stores it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub title: String,
    /// The project's folder.
    pub folder: String,
    /// "running" while a turn is under way.
    pub state: String,
    /// How the last turn ended: "error", "stopped", or anything else.
    pub outcome: String,
}

/// The title as a card shows it: 60 characters at most.
fn label(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "Freebuff".to_string();
    }
    if title.chars().count() <= TITLE_CHARS {
        return title.to_string();
    }
    let cut: String = title.chars().take(TITLE_CHARS - 3).collect();
    format!("{}...", cut.trim_end())
}

/// Turns Freebuff's thread rows into session events, one session per
/// thread. No Windows code, so the rules can be tested anywhere.
#[derive(Default)]
pub struct Tracker {
    /// The threads with a turn under way.
    running: BTreeSet<String>,
}

impl Tracker {
    pub fn session_id(thread: &str) -> String {
        format!("freebuff:{thread}")
    }

    fn end(thread: &str) -> HookEvent {
        HookEvent {
            name: "SessionEnd".to_string(),
            session_id: Tracker::session_id(thread),
            agent: "freebuff".to_string(),
            ..HookEvent::default()
        }
    }

    /// One look. `threads` is every thread Freebuff has, or None when they
    /// could not be read this time; `open` is whether Freebuff is running.
    pub fn observe(
        &mut self,
        threads: Option<&[Thread]>,
        open: bool,
        hwnd: i64,
        pid: u32,
    ) -> Vec<HookEvent> {
        if !open {
            // Freebuff closed: whatever it was doing has ended with it.
            let ended = std::mem::take(&mut self.running);
            return ended.iter().map(|id| Tracker::end(id.as_str())).collect();
        }
        let Some(threads) = threads else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for t in threads {
            let name = if t.state == "running" {
                if !self.running.insert(t.id.clone()) {
                    continue;
                }
                "UserPromptSubmit"
            } else if self.running.remove(&t.id) {
                match t.outcome.as_str() {
                    "error" => "StopFailure",
                    // Stopped by hand: you were there, so no card.
                    "stopped" => "Interrupt",
                    _ => "Stop",
                }
            } else {
                continue;
            };
            events.push(HookEvent {
                name: name.to_string(),
                session_id: Tracker::session_id(&t.id),
                agent: "freebuff".to_string(),
                host: "Freebuff".to_string(),
                label: label(&t.title),
                cwd: t.folder.clone(),
                hwnd,
                pid,
                ..HookEvent::default()
            });
        }
        // A thread deleted (or archived) while it ran.
        let gone: Vec<String> = self
            .running
            .iter()
            .filter(|id| !threads.iter().any(|t| &t.id == *id))
            .cloned()
            .collect();
        for id in gone {
            self.running.remove(&id);
            events.push(Tracker::end(&id));
        }
        events
    }
}

// ------------------------------------------------------------------ reading

/// When a file was last written, and how long it was then.
type Written = Option<(SystemTime, u64)>;

/// What tells one state of a project's database from the next: its own
/// write time and length, and its write-ahead log's, which is where a
/// running Freebuff puts new rows first.
type Stamp = (Written, Written);

fn stamp(db: &Path) -> Stamp {
    let written = |p: &Path| -> Written {
        let meta = std::fs::metadata(p).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    };
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    (written(db), written(Path::new(&wal)))
}

/// What each database held when it was last read, and its stamp then.
#[derive(Default)]
struct Cache {
    files: HashMap<PathBuf, (Stamp, Vec<Thread>)>,
}

impl Cache {
    /// Every thread under `projects`. A database is read (`read`) only
    /// when it was written since the last look. One that cannot be read
    /// (locked, mid-write, or broken for good) keeps the rows it had at
    /// its last good read and is tried again at the next look: it never
    /// stops the others from being read, and its threads are not taken
    /// for finished.
    fn read_all(
        &mut self,
        projects: &Path,
        read: &dyn Fn(&Path) -> Option<Vec<Thread>>,
    ) -> Option<Vec<Thread>> {
        let mut dirs: Vec<PathBuf> = match std::fs::read_dir(projects) {
            Ok(list) => list.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
            Err(_) => Vec::new(),
        };
        dirs.sort();
        let mut all = Vec::new();
        let mut seen = Vec::new();
        for dir in dirs {
            let db = dir.join("desktop-v2.db");
            if !db.is_file() {
                continue;
            }
            let now = stamp(&db);
            let fresh = self.files.get(&db).is_some_and(|(at, _)| *at == now);
            if !fresh {
                // On a failed read the old stamp stays, so the next look
                // reads it again.
                if let Some(rows) = read(&db) {
                    self.files.insert(db.clone(), (now, rows));
                }
            }
            if let Some((_, rows)) = self.files.get(&db) {
                all.extend(rows.iter().cloned());
            }
            seen.push(db);
        }
        // A project that was removed.
        self.files.retain(|db, _| seen.contains(db));
        Some(all)
    }
}

/// Freebuff's window and the process that owns it, while Freebuff runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct App {
    /// 0 when it has no window to jump to.
    pub hwnd: i64,
    pub pid: u32,
}

/// The tracker and what it last read. One look at a time (`look`), with
/// Windows and SQLite handed in, so the rules can be tested without either.
#[derive(Default)]
struct Watcher {
    tracker: Tracker,
    cache: Cache,
}

impl Watcher {
    /// One look: the events it calls for, and how long until the next.
    /// `app` is asked only when the folder is there, and a database is read
    /// only when Freebuff is running.
    fn look(
        &mut self,
        projects: &Path,
        app: &dyn Fn() -> Option<App>,
        read: &dyn Fn(&Path) -> Option<Vec<Thread>>,
    ) -> (Vec<HookEvent>, u64) {
        if !projects.is_dir() {
            self.cache = Cache::default();
            return (self.tracker.observe(None, false, 0, 0), ABSENT_MS);
        }
        let Some(app) = app() else {
            self.cache = Cache::default();
            return (self.tracker.observe(None, false, 0, 0), CLOSED_MS);
        };
        let threads = self.cache.read_all(projects, read);
        let events = self
            .tracker
            .observe(threads.as_deref(), true, app.hwnd, app.pid);
        (events, OPEN_MS)
    }

    /// Watching ended: every session it started ends.
    fn stop(&mut self) -> Vec<HookEvent> {
        self.cache = Cache::default();
        self.tracker.observe(None, false, 0, 0)
    }
}

// ------------------------------------------------------------------ SQLite

type Db = *mut c_void;
type Stmt = *mut c_void;

/// The eight calls a read takes, from winsqlite3.dll.
struct Sqlite {
    open_v2: unsafe extern "system" fn(*const u8, *mut Db, i32, *const u8) -> i32,
    busy_timeout: unsafe extern "system" fn(Db, i32) -> i32,
    prepare_v2: unsafe extern "system" fn(Db, *const u8, i32, *mut Stmt, *mut *const u8) -> i32,
    step: unsafe extern "system" fn(Stmt) -> i32,
    column_text: unsafe extern "system" fn(Stmt, i32) -> *const u8,
    column_bytes: unsafe extern "system" fn(Stmt, i32) -> i32,
    finalize: unsafe extern "system" fn(Stmt) -> i32,
    close: unsafe extern "system" fn(Db) -> i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: isize, flags: u32) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, param: isize) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetWindow(hwnd: isize, command: u32) -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
}

/// Only the copy in System32 is loaded, never one beside the exe.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
const SQLITE_OK: i32 = 0;
const SQLITE_ROW: i32 = 100;
const SQLITE_DONE: i32 = 101;
const SQLITE_OPEN_READONLY: i32 = 1;
const TH32CS_SNAPPROCESS: u32 = 0x2;
const GW_OWNER: u32 = 4;

/// One entry of the process list (PROCESSENTRY32W).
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

/// One export of winsqlite3.dll. `name` ends in a NUL.
///
/// # Safety
/// `T` is the function pointer type of that export.
unsafe fn export<T: Copy>(module: isize, name: &[u8]) -> Option<T> {
    debug_assert!(name.ends_with(&[0]));
    debug_assert_eq!(size_of::<T>(), size_of::<*const c_void>());
    // SAFETY: a loaded module and a NUL-terminated name; the caller says
    // what the export is.
    unsafe {
        let found = GetProcAddress(module, name.as_ptr());
        (!found.is_null()).then(|| std::mem::transmute_copy::<*const c_void, T>(&found))
    }
}

fn load_sqlite() -> Option<Sqlite> {
    let name: Vec<u16> = "winsqlite3.dll\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated name; each export is given the type SQLite
    // documents for it. The library stays loaded for the life of the app.
    unsafe {
        let module = LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module == 0 {
            return None;
        }
        Some(Sqlite {
            open_v2: export(module, b"sqlite3_open_v2\0")?,
            busy_timeout: export(module, b"sqlite3_busy_timeout\0")?,
            prepare_v2: export(module, b"sqlite3_prepare_v2\0")?,
            step: export(module, b"sqlite3_step\0")?,
            column_text: export(module, b"sqlite3_column_text\0")?,
            column_bytes: export(module, b"sqlite3_column_bytes\0")?,
            finalize: export(module, b"sqlite3_finalize\0")?,
            close: export(module, b"sqlite3_close\0")?,
        })
    }
}

/// Windows' SQLite, loaded the first time a database has to be read. None
/// on a Windows that does not ship it.
fn sqlite() -> Option<&'static Sqlite> {
    static LOADED: OnceLock<Option<Sqlite>> = OnceLock::new();
    LOADED.get_or_init(load_sqlite).as_ref()
}

fn c_string(text: &str) -> Vec<u8> {
    text.bytes().chain(std::iter::once(0)).collect()
}

/// A database connection, closed when dropped.
struct Open<'a>(&'a Sqlite, Db);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle sqlite3_open_v2 gave, closed once. SQLite
        // closes a null handle as a no-op.
        unsafe {
            (self.0.close)(self.1);
        }
    }
}

/// A prepared statement, finalized when dropped.
struct Prepared<'a>(&'a Sqlite, Stmt);

impl Drop for Prepared<'_> {
    fn drop(&mut self) {
        // SAFETY: the statement sqlite3_prepare_v2 gave, finalized once.
        unsafe {
            (self.0.finalize)(self.1);
        }
    }
}

impl Prepared<'_> {
    /// A text column of the row the statement is on.
    fn text(&self, column: i32) -> String {
        // SAFETY: the statement is on a row; SQLite owns the text until the
        // next step, and says how many bytes it is.
        unsafe {
            let at = (self.0.column_text)(self.1, column);
            if at.is_null() {
                return String::new();
            }
            let len = (self.0.column_bytes)(self.1, column).max(0) as usize;
            String::from_utf8_lossy(std::slice::from_raw_parts(at, len)).into_owned()
        }
    }
}

/// The threads in one project database, opened read-only. None when it
/// could not be read (locked, mid-write, or not the layout expected).
fn threads_in(db: &Path) -> Option<Vec<Thread>> {
    let api = sqlite()?;
    let path = c_string(&db.to_string_lossy());
    let sql = c_string(QUERY);
    let mut handle: Db = std::ptr::null_mut();
    // SAFETY: NUL-terminated UTF-8 strings and valid out pointers; the
    // connection and the statement are released by their guards.
    unsafe {
        let rc = (api.open_v2)(
            path.as_ptr(),
            &mut handle,
            SQLITE_OPEN_READONLY,
            std::ptr::null(),
        );
        // SQLite hands back a handle even when the open fails; it is closed
        // either way.
        let open = Open(api, handle);
        if rc != SQLITE_OK {
            return None;
        }
        (api.busy_timeout)(open.1, BUSY_MS);
        let mut stmt: Stmt = std::ptr::null_mut();
        let rc = (api.prepare_v2)(open.1, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut());
        if rc != SQLITE_OK {
            return None;
        }
        let row = Prepared(api, stmt);
        let mut rows = Vec::new();
        loop {
            match (api.step)(row.1) {
                SQLITE_ROW => rows.push(Thread {
                    id: row.text(0),
                    title: row.text(1),
                    folder: row.text(2),
                    state: row.text(3),
                    outcome: row.text(4),
                }),
                SQLITE_DONE => return Some(rows),
                _ => return None,
            }
        }
    }
}

// ----------------------------------------------------------------- Windows

/// The ids of the processes whose exe is called `exe` ("Freebuff.exe"),
/// whatever its case.
fn pids_named(exe: &str) -> Vec<u32> {
    let mut found = Vec::new();
    // SAFETY: a snapshot handle, closed below; the entry is sized as the
    // API asks.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1 || snap == 0 {
            return found;
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut more = Process32FirstW(snap, &mut entry);
        while more != 0 {
            let end = entry.exe.iter().position(|c| *c == 0).unwrap_or(260);
            let name = String::from_utf16_lossy(&entry.exe[..end]);
            if name.eq_ignore_ascii_case(exe) {
                found.push(entry.pid);
            }
            more = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    found
}

/// What `first_window` is looking for, and what it found.
struct Search<'a> {
    pids: &'a [u32],
    found: Option<App>,
}

unsafe extern "system" fn first_window(hwnd: isize, param: isize) -> i32 {
    // SAFETY: `param` is the search `window_of` passed, alive for the whole
    // enumeration; the rest are queries.
    unsafe {
        let search = &mut *(param as *mut Search);
        if IsWindowVisible(hwnd) == 0 || GetWindow(hwnd, GW_OWNER) != 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if !search.pids.contains(&pid) {
            return 1;
        }
        search.found = Some(App {
            hwnd: hwnd as i64,
            pid,
        });
    }
    // Found: stop looking.
    0
}

/// The first window you can see that one of `pids` owns.
fn window_of(pids: &[u32]) -> Option<App> {
    let mut search = Search { pids, found: None };
    // SAFETY: the callback only uses the search for the length of this call.
    unsafe {
        EnumWindows(first_window, &mut search as *mut Search as isize);
    }
    search.found
}

/// Freebuff, when it is running: its window, or no window when it only has
/// background processes.
fn running_app() -> Option<App> {
    let pids = pids_named("Freebuff.exe");
    if pids.is_empty() {
        return None;
    }
    Some(window_of(&pids).unwrap_or_default())
}

/// Where Freebuff keeps its projects, under the profile folder `home`.
pub fn projects_in(home: &Path) -> PathBuf {
    home.join(".config")
        .join("freebuff-desktop")
        .join("projects")
}

// ----------------------------------------------------------------- watcher

/// Watching is wanted.
static ON: AtomicBool = AtomicBool::new(false);
/// The watcher thread is running.
static ALIVE: AtomicBool = AtomicBool::new(false);
/// Wakes the thread from its wait when the setting changes.
static CHANGED: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Starts or stops watching, as the setting says. Switched off, the thread
/// ends at once and the sessions it started end with it.
pub fn set(on: bool) {
    if ON.swap(on, SeqCst) == on {
        return;
    }
    if !on {
        let _held = CHANGED.0.lock();
        CHANGED.1.notify_all();
        return;
    }
    if ALIVE.swap(true, SeqCst) {
        return;
    }
    let started = std::thread::Builder::new()
        .name("agents-freebuff".into())
        .spawn(run);
    if started.is_err() {
        ALIVE.store(false, SeqCst);
    }
}

fn run() {
    loop {
        // A panic is logged; watching carries on from a clean slate when it
        // is next switched on.
        let _ = crate::crash::guard("agents-freebuff", watch);
        ALIVE.store(false, SeqCst);
        // Switched back on in the moment this thread was leaving.
        if !ON.load(SeqCst) || ALIVE.swap(true, SeqCst) {
            return;
        }
    }
}

fn send(events: Vec<HookEvent>) {
    for e in &events {
        super::on_event(e);
    }
}

fn watch() {
    let Some(home) = super::guide::home() else {
        ON.store(false, SeqCst);
        return;
    };
    let projects = projects_in(&home);
    let mut watcher = Watcher::default();
    while ON.load(SeqCst) {
        let (events, wait) = watcher.look(&projects, &running_app, &threads_in);
        send(events);
        let mut held = CHANGED.0.lock();
        if ON.load(SeqCst) {
            CHANGED.1.wait_for(&mut held, Duration::from_millis(wait));
        }
    }
    send(watcher.stop());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn thread(id: &str, title: &str, state: &str, outcome: &str) -> Thread {
        Thread {
            id: id.into(),
            title: title.into(),
            folder: format!("C:\\code\\{id}"),
            state: state.into(),
            outcome: outcome.into(),
        }
    }

    fn names(events: &[HookEvent]) -> Vec<(&str, &str)> {
        events
            .iter()
            .map(|e| (e.name.as_str(), e.session_id.as_str()))
            .collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aeval-freebuff-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_running_thread_is_a_session_and_its_outcome_ends_it() {
        let mut t = Tracker::default();
        let idle = [thread("a", "Fix the build", "idle", "")];
        assert!(t.observe(Some(&idle), true, 7, 70).is_empty());
        let busy = [
            thread("a", "  Fix the build  ", "running", ""),
            thread("b", "", "running", ""),
            thread("c", "Docs", "running", ""),
        ];
        let started = t.observe(Some(&busy), true, 7, 70);
        assert_eq!(
            names(&started),
            [
                ("UserPromptSubmit", "freebuff:a"),
                ("UserPromptSubmit", "freebuff:b"),
                ("UserPromptSubmit", "freebuff:c"),
            ]
        );
        let a = &started[0];
        assert_eq!(
            (a.agent.as_str(), a.host.as_str()),
            ("freebuff", "Freebuff")
        );
        assert_eq!(
            (a.label.as_str(), a.cwd.as_str()),
            ("Fix the build", "C:\\code\\a")
        );
        assert_eq!((a.hwnd, a.pid), (7, 70));
        assert_eq!(started[1].label, "Freebuff", "a thread with no title yet");
        // Still running: nothing new. A look that could not read: nothing.
        assert!(t.observe(Some(&busy), true, 7, 70).is_empty());
        assert!(t.observe(None, true, 7, 70).is_empty());
        // Each way a turn ends.
        let ended = [
            thread("a", "Fix the build", "idle", "completed"),
            thread("b", "", "idle", "error"),
            thread("c", "Docs", "idle", "stopped"),
        ];
        let done = t.observe(Some(&ended), true, 7, 70);
        assert_eq!(
            names(&done),
            [
                ("Stop", "freebuff:a"),
                ("StopFailure", "freebuff:b"),
                ("Interrupt", "freebuff:c"),
            ]
        );
        assert!(t.observe(Some(&ended), true, 7, 70).is_empty());
        assert!(
            t.observe(None, false, 0, 0).is_empty(),
            "nothing left running"
        );
    }

    #[test]
    fn a_deleted_thread_or_a_closed_app_ends_its_sessions() {
        let mut t = Tracker::default();
        let busy = [
            thread("a", "One", "running", ""),
            thread("b", "Two", "running", ""),
        ];
        t.observe(Some(&busy), true, 1, 2);
        // Thread a was deleted while it ran.
        let gone = t.observe(Some(&busy[1..]), true, 1, 2);
        assert_eq!(names(&gone), [("SessionEnd", "freebuff:a")]);
        assert_eq!(gone[0].agent, "freebuff");
        // Freebuff closed: the rest end, once.
        let closed = t.observe(None, false, 0, 0);
        assert_eq!(names(&closed), [("SessionEnd", "freebuff:b")]);
        assert!(t.observe(None, false, 0, 0).is_empty());
    }

    #[test]
    fn long_titles_are_cut_to_fit_a_card() {
        assert_eq!(label("Short"), "Short");
        let exact = "x".repeat(60);
        assert_eq!(label(&exact), exact);
        let long = format!("{} tail that does not fit", "word ".repeat(12));
        let cut = label(&long);
        assert!(cut.ends_with("...") && cut.chars().count() <= 60);
        assert!(!cut.contains(" ..."), "no space before the dots");
        // Counted in characters, not bytes.
        let wide = "\u{e9}".repeat(61);
        assert_eq!(label(&wide).chars().count(), 60);
        assert_eq!(label("   "), "Freebuff");
    }

    #[test]
    fn the_card_names_the_thread_and_freebuff() {
        use super::super::sessions::{CardKind, SessionBook};
        let mut book = SessionBook::default();
        let mut t = Tracker::default();
        let start = t.observe(
            Some(&[thread("a", "Fix the build", "running", "")]),
            true,
            7,
            0,
        );
        assert_eq!(book.apply(&start[0], 1_000), None);
        assert_eq!(book.busy_count(), 1);
        let stop = t.observe(
            Some(&[thread("a", "Fix the build", "idle", "completed")]),
            true,
            7,
            0,
        );
        let card = book.apply(&stop[0], 2_000).expect("a card");
        assert_eq!(card.kind, CardKind::Done);
        assert_eq!(card.title, "Fix the build finished");
        assert_eq!(card.host, "Freebuff");
        assert_eq!(book.busy_count(), 0);
    }

    #[test]
    fn a_database_is_read_only_when_it_was_written() {
        let projects = scratch("cache");
        let one = projects.join("one");
        let two = projects.join("two");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::create_dir_all(projects.join("empty")).unwrap();
        std::fs::write(one.join("desktop-v2.db"), "1").unwrap();
        std::fs::write(two.join("desktop-v2.db"), "2").unwrap();
        let reads = RefCell::new(Vec::<String>::new());
        let read = |db: &Path| {
            let project = db
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            reads.borrow_mut().push(project.clone());
            Some(vec![thread(&project, &project, "idle", "")])
        };
        let mut cache = Cache::default();
        let all = cache.read_all(&projects, &read).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(*reads.borrow(), ["one", "two"]);
        // Nothing written since: nothing is opened, the rows are the same.
        let again = cache.read_all(&projects, &read).unwrap();
        assert_eq!(again, all);
        assert_eq!(reads.borrow().len(), 2);
        // Freebuff writes new rows to the write-ahead log first.
        std::fs::write(two.join("desktop-v2.db-wal"), "wal").unwrap();
        cache.read_all(&projects, &read).unwrap();
        assert_eq!(*reads.borrow(), ["one", "two", "two"]);
        // A database that is locked: the rows from its last good read
        // stand in, the other project is still answered, and it is read
        // again on the next look.
        std::fs::write(one.join("desktop-v2.db-wal"), "wal").unwrap();
        let locked = |_: &Path| None;
        assert_eq!(cache.read_all(&projects, &locked), Some(all.clone()));
        cache.read_all(&projects, &read).unwrap();
        assert_eq!(reads.borrow().last().map(String::as_str), Some("one"));
        // One that never opens (a changed schema) does not hide the rest.
        let broken = projects.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("desktop-v2.db"), "x").unwrap();
        let picky =
            |db: &Path| (!db.starts_with(&broken)).then(|| vec![thread("ok", "ok", "idle", "")]);
        std::fs::write(one.join("desktop-v2.db-wal"), "wal 2").unwrap();
        let some = cache.read_all(&projects, &picky).unwrap();
        assert_eq!(
            some.len(),
            2,
            "both readable projects, without the broken one"
        );
        std::fs::remove_dir_all(&broken).unwrap();
        // A project that was removed is forgotten.
        std::fs::remove_dir_all(&two).unwrap();
        let left = cache.read_all(&projects, &read).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(cache.files.len(), 1);
        let _ = std::fs::remove_dir_all(&projects);
    }

    #[test]
    fn nothing_is_read_without_the_folder_or_the_app() {
        let home = scratch("look");
        let projects = projects_in(&home);
        assert!(projects.ends_with(".config\\freebuff-desktop\\projects"));
        let asked = Cell::new(0);
        let reads = Cell::new(0);
        let state = RefCell::new("running");
        let open = Cell::new(false);
        let app = || {
            asked.set(asked.get() + 1);
            open.get().then_some(App { hwnd: 9, pid: 90 })
        };
        let read = |_: &Path| {
            reads.set(reads.get() + 1);
            Some(vec![thread(
                "a",
                "Fix the build",
                *state.borrow(),
                "completed",
            )])
        };
        let mut w = Watcher::default();
        // No folder: Freebuff was never on this PC. Its process is not even
        // looked for, and the next look is a minute away.
        assert_eq!(w.look(&projects, &app, &read), (Vec::new(), ABSENT_MS));
        assert_eq!((asked.get(), reads.get()), (0, 0));
        // The folder is there but Freebuff is closed: no database is read.
        let project = projects.join("p1");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("desktop-v2.db"), "db").unwrap();
        assert_eq!(w.look(&projects, &app, &read), (Vec::new(), CLOSED_MS));
        assert_eq!((asked.get(), reads.get()), (1, 0));
        // Freebuff opens with a thread running.
        open.set(true);
        let (events, wait) = w.look(&projects, &app, &read);
        assert_eq!(wait, OPEN_MS);
        assert_eq!(names(&events), [("UserPromptSubmit", "freebuff:a")]);
        assert_eq!((events[0].hwnd, events[0].pid), (9, 90));
        assert_eq!(reads.get(), 1);
        // The file has not changed: it is not opened again.
        assert_eq!(w.look(&projects, &app, &read), (Vec::new(), OPEN_MS));
        assert_eq!(reads.get(), 1);
        // The turn ends and the log is written.
        *state.borrow_mut() = "idle";
        std::fs::write(project.join("desktop-v2.db-wal"), "wal").unwrap();
        let (events, _) = w.look(&projects, &app, &read);
        assert_eq!(names(&events), [("Stop", "freebuff:a")]);
        assert_eq!(reads.get(), 2);
        // Running again, then Freebuff is closed: the session ends, and
        // what was read is forgotten with it.
        *state.borrow_mut() = "running";
        std::fs::write(project.join("desktop-v2.db-wal"), "wal 2").unwrap();
        w.look(&projects, &app, &read);
        open.set(false);
        let (events, wait) = w.look(&projects, &app, &read);
        assert_eq!(names(&events), [("SessionEnd", "freebuff:a")]);
        assert_eq!(wait, CLOSED_MS);
        assert!(w.cache.files.is_empty());
        // Switched off while a thread runs: the same.
        open.set(true);
        w.look(&projects, &app, &read);
        assert_eq!(names(&w.stop()), [("SessionEnd", "freebuff:a")]);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Runs `sql` on a database, made if it is not there, with the same
    /// SQLite the watcher reads with.
    fn run_sql(db: &Path, sql: &str) {
        type Exec = unsafe extern "system" fn(
            Db,
            *const u8,
            *const c_void,
            *const c_void,
            *mut *mut u8,
        ) -> i32;
        let api = sqlite().expect("checked by the caller");
        let name: Vec<u16> = "winsqlite3.dll\0".encode_utf16().collect();
        let path = c_string(&db.to_string_lossy());
        let sql = c_string(sql);
        // SAFETY: as in `threads_in`; sqlite3_exec with no callback.
        unsafe {
            let module = LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32);
            let exec: Exec = export(module, b"sqlite3_exec\0").expect("sqlite3_exec");
            let mut handle: Db = std::ptr::null_mut();
            // SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE.
            let rc = (api.open_v2)(path.as_ptr(), &mut handle, 2 | 4, std::ptr::null());
            let open = Open(api, handle);
            assert_eq!(rc, SQLITE_OK, "open");
            let rc = exec(
                open.1,
                sql.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
            assert_eq!(rc, SQLITE_OK, "exec");
        }
    }

    #[test]
    fn threads_are_read_from_a_real_database() {
        if sqlite().is_none() {
            // A Windows without winsqlite3.dll: there is nothing to read
            // with, here or in the app.
            eprintln!("skipped: this Windows does not ship winsqlite3.dll");
            return;
        }
        let dir = scratch("sqlite");
        let db = dir.join("desktop-v2.db");
        // The columns Freebuff's desktop app keeps, as far as they are read.
        run_sql(
            &db,
            "create table threads (id text primary key, title text, project_path text, \
             turn_state text, last_turn_outcome text, sidebar_archived_at integer);\
             insert into threads values ('t1', 'Fix the build', 'C:\\code\\app', 'running', null, null);\
             insert into threads values ('t2', 'Caf\u{e9} menu', 'C:\\code\\site', 'idle', 'error', null);\
             insert into threads values ('t3', 'Old one', 'C:\\code\\old', 'running', null, 1700000000);",
        );
        let rows = threads_in(&db).expect("the database reads");
        assert_eq!(rows.len(), 2, "an archived thread is left out");
        assert_eq!(
            rows[0],
            Thread {
                id: "t1".into(),
                title: "Fix the build".into(),
                folder: "C:\\code\\app".into(),
                state: "running".into(),
                outcome: String::new(),
            }
        );
        assert_eq!(rows[1].title, "Caf\u{e9} menu");
        assert_eq!(rows[1].outcome, "error");
        // Reading changes nothing on disk: the file opens read-only.
        let before = std::fs::metadata(&db).unwrap().modified().unwrap();
        threads_in(&db).unwrap();
        assert_eq!(std::fs::metadata(&db).unwrap().modified().unwrap(), before);
        // Not a database, a database without the table, and no file at all.
        let junk = dir.join("junk.db");
        std::fs::write(&junk, "this is not sqlite").unwrap();
        assert_eq!(threads_in(&junk), None);
        let other = dir.join("other.db");
        run_sql(&other, "create table notes (id text);");
        assert_eq!(threads_in(&other), None);
        assert_eq!(threads_in(&dir.join("missing.db")), None);
        assert!(
            !dir.join("missing.db").exists(),
            "a read never makes a file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_process_entry_is_the_size_windows_expects() {
        // PROCESSENTRY32W is 568 bytes on 64-bit Windows, 556 on 32-bit.
        let expected = if size_of::<usize>() == 8 { 568 } else { 556 };
        assert_eq!(size_of::<ProcessEntry>(), expected);
        // The process list reads right: this test's own process is in it
        // under its own name, and a name nothing has is not.
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy().into_owned();
        assert!(pids_named(&me).contains(&std::process::id()));
        assert!(pids_named("no-such-app-aevaleron.exe").is_empty());
    }
}
