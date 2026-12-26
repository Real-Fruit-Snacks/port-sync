//! The Windows tray app. A worker thread runs the sync every `interval_sec`, as 2.x's loop
//! did; the icon shows the result, the tooltip and the menu show both ports, and a
//! notification says when the port changes or something needs fixing.

mod panel;
mod picker;

use crate::config::{self, Args, Settings};
use crate::sync::{self, Outcome, Rebound, Syncer};
use crate::winutil::{self, copy_w, w, Look};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateMutexW, OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "RFS.PortSync.Tray";
const WM_TRAY: u32 = WM_APP + 1;
const WM_STATUS: u32 = WM_APP + 2;
/// A second launch asks the running one to say how it's doing.
const WM_SHOW: u32 = WM_APP + 3;
const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

const ID_STATUS: usize = 9;
const ID_SYNC: usize = 10;
const ID_COPY: usize = 11;
const ID_WEBUI: usize = 12;
const ID_LOG: usize = 20;
const ID_SETTINGS: usize = 21;
const ID_STARTUP: usize = 30;
const ID_QUIT: usize = 31;
const ID_MCP: usize = 32;

// ---------------------------------------------------------------------------
// The worker: the sync loop, on its own thread
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Control {
    wake: bool,
    /// "Sync now" was clicked.
    force: bool,
    quit: bool,
    /// An adapter picked in the status window, already saved to config.json.
    picked: Option<String>,
}

#[derive(Clone)]
struct Status {
    checked: String,
    outcome: Option<Outcome>,
    proton: Option<u32>,
    qbit: Option<i64>,
    /// The cycle moved qBittorrent back to the VPN adapter.
    rebound: Option<Rebound>,
    settings: Settings,
}

struct Shared {
    control: Mutex<Control>,
    cv: Condvar,
    status: Mutex<Status>,
}

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn post(msg: u32) {
    let h = HWND_MAIN.load(Ordering::SeqCst) as HWND;
    if !h.is_null() {
        // SAFETY: posting needs no live window: a handle that is gone makes the call fail.
        unsafe {
            PostMessageW(h, msg, 0, 0);
        }
    }
}

fn worker(shared: Arc<Shared>, args: Args) {
    let (settings, problems) = config::resolve(&args);
    let _ = std::fs::create_dir_all(&settings.state_dir);
    let mut s = Syncer::new(settings, false);
    for p in &problems {
        s.log.line(p);
    }
    sync::move_legacy_state(&s.settings, &mut s.log);
    s.log.line(&format!("port-sync {} watching {}", crate::VERSION, s.settings.proton_logs.display()));
    s.started(!args.autostart);
    let mut stamp = config::modified(&s.settings.config_path());
    loop {
        // Taken before the reload: the picker saves config.json first, so a pick taken here is
        // always on disk for the reload below.
        let (force, picked) = {
            let mut c = shared.control.lock().unwrap();
            (std::mem::take(&mut c.force), c.picked.take())
        };
        // config.json edited from the menu (or by hand): pick it up at the next cycle. A pick is
        // always reloaded for, whatever the file's time says, so it is checked against the file.
        let now = config::modified(&s.settings.config_path());
        if now != stamp || picked.is_some() {
            stamp = now;
            let (fresh, problems) = config::resolve(&args);
            for p in &problems {
                s.log.line(p);
            }
            if let Some(line) = settings_change(&s.settings, &fresh) {
                s.log.line(&line);
                s.reconfigure(fresh);
            }
        }
        if force {
            s.sync_now();
        }
        if let Some(name) = picked {
            s.picked(&name);
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.cycle()))
            .unwrap_or_else(|_| Outcome::Problem("error: port-sync hit a bug; it will try again".into()));
        *shared.status.lock().unwrap() = Status {
            checked: crate::clock::time(),
            outcome: Some(outcome),
            proton: s.proton_port,
            qbit: s.qbit_port,
            rebound: s.rebound.clone(),
            settings: s.settings.clone(),
        };
        post(WM_STATUS);

        let mut c = shared.control.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(s.settings.interval_sec);
        while !c.wake && !c.quit {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            c = shared.cv.wait_timeout(c, left).unwrap().0;
        }
        if c.quit {
            return;
        }
        c.wake = false;
    }
}

// ---------------------------------------------------------------------------
// What the icon, tooltip and menu say
// ---------------------------------------------------------------------------

fn trim_tail(m: &str) -> &str {
    m.trim_end_matches(" - waiting").trim_end_matches(" - will retry")
}

fn look(o: &Option<Outcome>) -> Look {
    match o {
        Some(Outcome::InSync { .. }) | Some(Outcome::Updated { .. }) => Look::InSync,
        Some(Outcome::Problem(_)) => Look::Problem,
        _ => Look::Waiting,
    }
}

fn headline(o: &Option<Outcome>) -> String {
    match o {
        None => "Starting".into(),
        Some(Outcome::InSync { port }) => format!("In sync on {}", port),
        Some(Outcome::Updated { to, .. }) => format!("In sync on {}", to),
        Some(Outcome::Waiting(m)) => format!("Waiting: {}", trim_tail(m)),
        Some(Outcome::Problem(m)) => {
            // The first sentence; the log has the rest.
            let first = m.split(". ").next().unwrap_or(m);
            first.trim_end_matches('.').to_string()
        }
    }
}

/// The notification for a change the last cycle made, as (title, body): qBittorrent moved
/// back to the VPN adapter, a new listening port, or both.
fn change_notice(o: &Option<Outcome>, r: &Option<Rebound>) -> Option<(String, String)> {
    let port = match o {
        Some(Outcome::Updated { from, to }) => Some(format!("Proton VPN changed the forwarded port from {} to {}.", from, to)),
        _ => None,
    };
    match (r, o) {
        (Some(r), Some(o)) if o.ok() => {
            let body = match port {
                Some(p) => format!("It was bound to {}. {}", r.from, p),
                None => format!("It was bound to {}.", r.from),
            };
            Some((format!("qBittorrent now uses {}", r.to), body))
        }
        (_, Some(Outcome::Updated { to, .. })) => Some((format!("qBittorrent now listens on {}", to), port?)),
        _ => None,
    }
}

fn ports_line(st: &Status) -> String {
    let p = st.proton.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    let q = st.qbit.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    format!("Proton VPN {}  ·  qBittorrent {}", p, q)
}

// ---------------------------------------------------------------------------
// The tray window
// ---------------------------------------------------------------------------

struct Tray {
    hwnd: HWND,
    shared: Arc<Shared>,
    icons: [HICON; 3],
    look: Look,
    /// The last problem a notification was shown for, so each is shown once.
    told: Option<String>,
    /// "Sync now" was clicked: say what the next cycle found.
    manual: bool,
    /// Started by hand or by the installer (not at sign-in): say it is running.
    greet: bool,
}

// SAFETY: the window and icon handles are only used on the UI thread.
unsafe impl Send for Tray {}

static TRAY: Mutex<Option<Tray>> = Mutex::new(None);

fn with_tray<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.lock().unwrap().as_mut().map(f)
}

fn icon_for(t: &Tray, l: Look) -> HICON {
    t.icons[match l {
        Look::InSync => 0,
        Look::Waiting => 1,
        Look::Problem => 2,
    }]
}

fn nid(t: &Tray) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is numbers, handles and UTF-16 arrays, for which zero is valid.
    let mut n: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = t.hwnd;
    n.uID = 1;
    n
}

fn tooltip(st: &Status) -> String {
    format!("Port Sync · {}\n{}", headline(&st.outcome), ports_line(st))
}

fn add_icon(t: &Tray, tip: &str) {
    let mut n = nid(t);
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = icon_for(t, t.look);
    copy_w(&mut n.szTip, tip);
    // SAFETY: `n` is live, with its size set by `nid` and its text cut to fit by `copy_w`.
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &n);
        n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &n);
    }
}

fn update_icon(t: &mut Tray, l: Look, tip: &str) {
    t.look = l;
    let mut n = nid(t);
    n.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    n.hIcon = icon_for(t, l);
    copy_w(&mut n.szTip, tip);
    // SAFETY: as in `add_icon`.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn notify(t: &Tray, title: &str, body: &str, warning: bool) {
    let mut n = nid(t);
    n.uFlags = NIF_INFO;
    copy_w(&mut n.szInfoTitle, title);
    copy_w(&mut n.szInfo, if body.trim().is_empty() { " " } else { body });
    n.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
    // SAFETY: as in `add_icon`.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn status(t: &Tray) -> Status {
    t.shared.status.lock().unwrap().clone()
}

fn on_status(t: &mut Tray) {
    let st = status(t);
    update_icon(t, look(&st.outcome), &tooltip(&st));
    let allowed = st.settings.notifications;
    let mut said = false;
    match (change_notice(&st.outcome, &st.rebound), &st.outcome) {
        (Some((title, body)), _) => {
            t.told = None;
            if allowed {
                notify(t, &title, &body, false);
                said = true;
            }
        }
        (None, Some(Outcome::InSync { .. })) => t.told = None,
        (None, Some(Outcome::Problem(m))) if t.told.as_deref() != Some(m.as_str()) => {
            t.told = Some(m.clone());
            if allowed {
                notify(t, "Port Sync needs attention", m, true);
                said = true;
            }
        }
        _ => {}
    }
    if (t.manual || t.greet) && !said && !panel::visible() {
        let title = if t.greet { "Port Sync is running" } else { "Port Sync" };
        notify(t, title, &format!("{}.\n{}", headline(&st.outcome), ports_line(&st)), false);
    }
    t.manual = false;
    t.greet = false;
}

/// The log line for a config.json reload, or None when nothing changed.
fn settings_change(old: &config::Settings, new: &config::Settings) -> Option<String> {
    if old == new {
        return None;
    }
    if (config::Settings { mcp: old.mcp, ..new.clone() }) == *old {
        return Some(if new.mcp { "AI access turned on" } else { "AI access turned off" }.to_string());
    }
    let folders = if new.download_folders.is_empty() { "none".to_string() } else { new.download_folders.join(", ") };
    if (config::Settings { download_folders: old.download_folders.clone(), ..new.clone() }) == *old {
        return Some(format!("download folders changed: {}", folders));
    }
    let mut line = format!(
        "settings changed: Web UI {} as {}, adapter '{}', Proton logs {}, every {} s",
        new.qbit_url,
        new.qbit_user,
        new.adapter,
        new.proton_logs.display(),
        new.interval_sec
    );
    if new.mcp != old.mcp {
        line.push_str(if new.mcp { ", AI access on" } else { ", AI access off" });
    }
    if new.download_folders != old.download_folders {
        line.push_str(&format!(", download folders {}", folders));
    }
    Some(line)
}

fn wake(shared: &Shared, force: bool) {
    let mut c = shared.control.lock().unwrap();
    c.wake = true;
    c.force |= force;
    shared.cv.notify_all();
}

fn open_in_notepad(p: &std::path::Path) -> bool {
    if !p.exists() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, "");
    }
    winutil::shell_open("notepad.exe", Some(&format!("\"{}\"", p.display())))
}

fn open_status(hwnd: HWND) {
    if let Some(st) = with_tray(|t| status(t)) {
        if !panel::open(st) {
            show_menu(hwnd);
        }
    }
}

fn show_menu(hwnd: HWND) {
    let Some(st) = with_tray(|t| status(t)) else { return };
    let port = st.proton;
    // SAFETY: runs on the UI thread that owns `hwnd`. Each text outlives the call that copies it,
    // and the menu is destroyed once, after its last use.
    unsafe {
        let m = CreatePopupMenu();
        let add = |id: usize, text: &str, flags: u32| {
            let t = w(text);
            AppendMenuW(m, MF_STRING | flags, id, t.as_ptr());
        };
        let sep = || {
            AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        };
        add(1, &format!("Port Sync {}", crate::VERSION), MF_GRAYED);
        add(2, &headline(&st.outcome), MF_GRAYED);
        add(3, &ports_line(&st), MF_GRAYED);
        sep();
        add(ID_STATUS, "Open status", 0);
        add(ID_SYNC, "Sync now", 0);
        match port {
            Some(p) => add(ID_COPY, &format!("Copy port {}", p), 0),
            None => add(ID_COPY, "Copy port", MF_GRAYED),
        }
        add(ID_WEBUI, "Open qBittorrent Web UI", 0);
        sep();
        add(ID_LOG, "Open log", 0);
        add(ID_SETTINGS, "Edit settings", 0);
        sep();
        add(ID_MCP, "AI access", if config::mcp_on(&st.settings) { MF_CHECKED } else { 0 });
        add(ID_STARTUP, "Start at sign-in", if winutil::startup_enabled() { MF_CHECKED } else { 0 });
        add(ID_QUIT, "Quit", 0);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(m);
        if cmd != 0 {
            command(hwnd, cmd as usize, &st);
        }
    }
}

/// Whether a choice made in the status window or the menu was saved to config.json. When it
/// wasn't, says so, and opens a config.json that isn't valid JSON in Notepad to be fixed.
fn saved(hwnd: HWND, st: &Status, what: &str, result: Result<(), String>) -> bool {
    let Err(e) = result else { return true };
    let invalid = e == "config.json is not valid JSON";
    let text = if invalid {
        format!("Could not save {}: config.json is not valid JSON. Fix it in Notepad, then try again.", what)
    } else {
        format!("Could not save {}: {}.", what, e)
    };
    let (t, c) = (w(&text), w("Port Sync"));
    // SAFETY: both strings are NUL-terminated and live until the box closes.
    unsafe {
        MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
    }
    if invalid {
        open_in_notepad(&st.settings.config_path());
    }
    false
}

/// Saves an adapter picked in the status window and has the worker sync with it at once.
fn pick_adapter(hwnd: HWND, name: &str) {
    let Some(st) = with_tray(|t| status(t)) else { return };
    if saved(hwnd, &st, "the adapter", config::set_key(&st.settings, "adapter", serde_json::json!(name))) {
        with_tray(|t| {
            t.shared.control.lock().unwrap().picked = Some(name.to_string());
            wake(&t.shared, false);
        });
    }
}

/// Turns AI access on or off, from what config.json says now. `--mcp` reads the switch at
/// every call; the status window and the menu read the file too, so they show it at once.
fn toggle_ai(hwnd: HWND) {
    let Some(st) = with_tray(|t| status(t)) else { return };
    if saved(hwnd, &st, "AI access", config::toggle_mcp(&st.settings).map(|_| ())) {
        with_tray(|t| wake(&t.shared, false));
    }
}

fn failed(hwnd: HWND, what: &str) {
    let t = w(&format!("Could not {}.", what));
    let c = w("Port Sync");
    // SAFETY: both strings are NUL-terminated and live until the box closes.
    unsafe {
        MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
    }
}

fn command(hwnd: HWND, id: usize, st: &Status) {
    match id {
        ID_STATUS => open_status(hwnd),
        ID_SYNC => {
            with_tray(|t| {
                t.manual = true;
                wake(&t.shared, true);
            });
        }
        ID_COPY => {
            if let Some(p) = st.proton {
                if !winutil::copy_text(hwnd, &p.to_string()) {
                    failed(hwnd, "copy the port");
                }
            }
        }
        ID_WEBUI => {
            if !winutil::shell_open(&format!("{}/", st.settings.qbit_url), None) {
                failed(hwnd, "open the browser");
            }
        }
        ID_LOG => {
            if !open_in_notepad(&st.settings.sync_log()) {
                failed(hwnd, "open the log");
            }
        }
        ID_SETTINGS => {
            let p = st.settings.config_path();
            if !p.exists() && config::write_default_config(&st.settings).is_err() {
                failed(hwnd, &format!("write {}", p.display()));
                return;
            }
            if !open_in_notepad(&p) {
                failed(hwnd, "open the settings");
            }
        }
        ID_MCP => toggle_ai(hwnd),
        ID_STARTUP => {
            let on = !winutil::startup_enabled();
            if let Err(e) = winutil::set_startup(on) {
                failed(hwnd, &format!("change the sign-in entry (registry error {})", e));
            }
        }
        // SAFETY: posting takes no pointers here.
        ID_QUIT => unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        },
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let tc = TASKBAR_CREATED.load(Ordering::SeqCst);
    if tc != 0 && msg == tc {
        // Explorer restarted: put the icon back.
        with_tray(|t| add_icon(t, &tooltip(&status(t))));
        return 0;
    }
    match msg {
        WM_TRAY => {
            match (lparam as u32) & 0xffff {
                WM_CONTEXTMENU => show_menu(hwnd),
                NIN_SELECT | NIN_KEYSELECT => open_status(hwnd),
                NIN_BALLOONUSERCLICK => {
                    if let Some(st) = with_tray(|t| status(t)) {
                        open_in_notepad(&st.settings.sync_log());
                    }
                }
                _ => {}
            }
            0
        }
        WM_STATUS => {
            with_tray(on_status);
            if let Some(st) = with_tray(|t| status(t)) {
                panel::update(st);
            }
            0
        }
        WM_SHOW => {
            open_status(hwnd);
            0
        }
        WM_CLOSE => {
            panel::close();
            with_tray(|t| {
                let n = nid(t);
                Shell_NotifyIconW(NIM_DELETE, &n);
                let mut c = t.shared.control.lock().unwrap();
                c.quit = true;
                t.shared.cv.notify_all();
            });
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn find_running() -> HWND {
    let class = w(CLASS);
    // SAFETY: the class name is NUL-terminated, and null matches any title.
    unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) }
}

/// `--quit`: close the running tray app and wait for it to exit (the installer replaces the
/// exe next). 0 when none is left running.
pub fn quit_running() -> i32 {
    let hwnd = find_running();
    if hwnd.is_null() {
        println!("[i] Port Sync is not running");
        return 0;
    }
    // SAFETY: `pid` is live, the process handle is checked and closed once, and a window that is
    // already gone only makes the calls fail.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        let gone = if process.is_null() {
            let mut left = 100;
            while left > 0 && !find_running().is_null() {
                std::thread::sleep(Duration::from_millis(100));
                left -= 1;
            }
            left > 0
        } else {
            let r = WaitForSingleObject(process, 10_000) == WAIT_OBJECT_0;
            CloseHandle(process);
            r
        };
        if gone {
            println!("[ok] Port Sync stopped");
            0
        } else {
            eprintln!("[x] Port Sync did not stop within 10 seconds");
            1
        }
    }
}

pub fn run(args: &Args) -> i32 {
    // One tray per user session: a second launch asks the first to show how it's doing.
    let mname = w(r"Local\RFS.PortSync.Tray");
    // SAFETY: the name is NUL-terminated, and null means default security.
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, mname.as_ptr()) };
    // SAFETY: takes nothing. It reads this thread's last error, straight after the call above.
    if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let h = find_running();
        if !h.is_null() {
            // SAFETY: posting needs no live window: a handle that is gone makes the call fail.
            unsafe {
                PostMessageW(h, WM_SHOW, 0, 0);
            }
        }
        return 0;
    }

    let (settings, _) = config::resolve(args);
    let shared = Arc::new(Shared {
        control: Mutex::new(Control::default()),
        cv: Condvar::new(),
        status: Mutex::new(Status { checked: String::new(), outcome: None, proton: None, qbit: None, rebound: None, settings }),
    });

    // SAFETY: the class, title and message structs are live for each call that reads them.
    // `wndproc` has the signature Windows calls, and the window, its messages and the tray's
    // handles stay on this thread.
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = w(CLASS);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let title = w("Port Sync");
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return 1;
        }
        HWND_MAIN.store(hwnd as isize, Ordering::SeqCst);
        let tc = w("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(tc.as_ptr()), Ordering::SeqCst);

        let size = GetSystemMetrics(SM_CXSMICON).max(16) as u32;
        let tray = Tray {
            hwnd,
            shared: Arc::clone(&shared),
            icons: [
                winutil::make_icon(Look::InSync, size),
                winutil::make_icon(Look::Waiting, size),
                winutil::make_icon(Look::Problem, size),
            ],
            look: Look::Waiting,
            told: None,
            manual: false,
            greet: !args.autostart,
        };
        add_icon(&tray, "Port Sync · Starting");
        *TRAY.lock().unwrap() = Some(tray);

        let a = args.clone();
        let s2 = Arc::clone(&shared);
        std::thread::spawn(move || worker(s2, a));

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            if panel::translate(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::Rebound;
    use crate::testkit::{FakeQbit, Style, TempDir};

    fn from_wt0() -> Option<Rebound> {
        Some(Rebound { from: "wt0".into(), to: "ProTUN".into() })
    }

    fn notice(title: &str, body: &str) -> Option<(String, String)> {
        Some((title.into(), body.into()))
    }

    #[test]
    fn notices_name_the_adapter_and_the_port() {
        let moved = Some(Outcome::Updated { from: 42775, to: 46710 });
        assert_eq!(
            change_notice(&Some(Outcome::InSync { port: 46710 }), &from_wt0()),
            notice("qBittorrent now uses ProTUN", "It was bound to wt0.")
        );
        assert_eq!(
            change_notice(&moved, &from_wt0()),
            notice("qBittorrent now uses ProTUN", "It was bound to wt0. Proton VPN changed the forwarded port from 42775 to 46710.")
        );
        assert_eq!(
            change_notice(&moved, &None),
            notice("qBittorrent now listens on 46710", "Proton VPN changed the forwarded port from 42775 to 46710.")
        );
        for quiet in [Outcome::InSync { port: 46710 }, Outcome::Waiting("w".into()), Outcome::Problem("p".into())] {
            assert_eq!(change_notice(&Some(quiet), &None), None);
        }
        assert_eq!(change_notice(&None, &None), None);
    }

    /// The worker on the stand-in, with `user` in config.json. The address and folders are
    /// options, so no reading of config.json can send it anywhere else.
    fn work(q: &FakeQbit, t: &TempDir, user: &str, autostart: bool) -> (Arc<Shared>, config::Settings, std::thread::JoinHandle<()>) {
        std::fs::write(t.logs().join("client-logs.txt"), "Port pair 46710->46710\r\n").unwrap();
        std::fs::write(t.state().join("qbit-pass.txt"), crate::platform::encode_password("p")).unwrap();
        let args = Args {
            state_dir: Some(t.state().display().to_string()),
            qbit_url: Some(q.url.clone()),
            proton_logs: Some(t.logs().display().to_string()),
            adapter: Some(String::new()),
            interval_sec: Some(1),
            autostart,
            ..Default::default()
        };
        let (settings, _) = config::resolve(&args);
        config::set_key(&settings, "qbitUser", serde_json::json!(user)).unwrap();
        let status = Status { checked: String::new(), outcome: None, proton: None, qbit: None, rebound: None, settings: settings.clone() };
        let shared = Arc::new(Shared { control: Default::default(), cv: Condvar::new(), status: Mutex::new(status) });
        let s = Arc::clone(&shared);
        (shared, settings, std::thread::spawn(move || worker(s, args)))
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "waited too long for {}", what);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn quit(shared: &Shared, worker: std::thread::JoinHandle<()>) {
        shared.control.lock().unwrap().quit = true;
        shared.cv.notify_all();
        worker.join().unwrap();
    }

    #[test]
    fn a_refused_login_is_tried_again_on_sync_now_a_start_by_hand_and_a_new_user_name() {
        let q = FakeQbit::start("p", 6881, Style::V5);
        let t = TempDir::new("tray-refused");
        let logins = || q.state.lock().unwrap().logins;
        let (shared, _, thread) = work(&q, &t, "wrong", true);
        until("the first login", || logins() == 1);
        wake(&shared, true);
        until("Sync now", || logins() == 2);
        quit(&shared, thread);

        let (shared, settings, thread) = work(&q, &t, "wrong", false);
        until("a start by hand", || logins() == 3);
        config::set_key(&settings, "qbitUser", serde_json::json!("admin")).unwrap();
        until("the corrected user name", || shared.status.lock().unwrap().outcome.as_ref().is_some_and(Outcome::ok));
        quit(&shared, thread);
        assert_eq!(logins(), 4);
    }

    #[test]
    fn settings_change_line_names_download_folders() {
        let old = config::Settings::default();
        let folders = config::Settings { download_folders: vec![r"E:\Movies".into(), r"E:\TV".into()], ..old.clone() };
        assert_eq!(settings_change(&old, &folders).as_deref(), Some(r"download folders changed: E:\Movies, E:\TV"));
        assert_eq!(settings_change(&folders, &old).as_deref(), Some("download folders changed: none"));
        let both = config::Settings { adapter: "ProTUN".into(), ..folders.clone() };
        let line = settings_change(&old, &both).unwrap();
        assert!(line.starts_with("settings changed: ") && line.ends_with(r", download folders E:\Movies, E:\TV"), "{}", line);
    }

    #[test]
    fn settings_change_line_names_ai_access() {
        let old = config::Settings::default();
        let on = config::Settings { mcp: true, ..old.clone() };
        assert_eq!(settings_change(&old, &on).as_deref(), Some("AI access turned on"));
        assert_eq!(settings_change(&on, &old).as_deref(), Some("AI access turned off"));
        assert_eq!(settings_change(&old, &old), None);
        let other = config::Settings { adapter: "ProTUN".into(), ..old.clone() };
        let line = settings_change(&old, &other).unwrap();
        assert!(line.starts_with("settings changed: Web UI ") && line.contains("adapter 'ProTUN'"), "{}", line);
        let both = config::Settings { mcp: true, ..other };
        let line = settings_change(&old, &both).unwrap();
        assert!(line.starts_with("settings changed: ") && line.ends_with(", AI access on"), "{}", line);
    }
}
