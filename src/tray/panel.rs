//! Modeless status window for the existing tray worker. All HWNDs stay on
//! the UI thread. The worker only posts messages to the hidden tray window.

mod menu;
mod paint;
mod view;

use super::{sync, w, winutil, Look, Outcome, Status, ID_COPY, ID_LOG, ID_SETTINGS, ID_SYNC, ID_WEBUI};
use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WIDTH: i32 = 540;
const HEIGHT: i32 = 438;
const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const ID_REPORT: usize = 50;
const ID_THEME: usize = 51;
const ID_ADAPTER: usize = 52;
const ID_AI: usize = 53;
const ID_PROMPT: usize = 54;
const ACTIONS: [(usize, &str); 6] = [
    (ID_SYNC, "Sync now"),
    (ID_COPY, "Copy port"),
    (ID_WEBUI, "Open Web UI"),
    (ID_LOG, "Open log"),
    (ID_SETTINGS, "Edit settings"),
    (ID_THEME, "Light theme"),
];

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static VALUE: RefCell<Option<Status>> = const { RefCell::new(None) };
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static COPIED: Cell<Option<u32>> = const { Cell::new(None) };
    /// AI access as config.json said at the last refresh, for painting the switch.
    static AI_ON: Cell<bool> = const { Cell::new(false) };
    /// The copy button shows a tick for 2 seconds after it copied the AI prompt.
    static PROMPT_COPIED: Cell<bool> = const { Cell::new(false) };
    static TIP: Cell<HWND> = const { Cell::new(null_mut()) };
    /// The theme the tooltip was last given: 0 none yet, 1 dark, 2 Windows' default.
    static TIP_THEME: Cell<u8> = const { Cell::new(0) };
    static HOVER: Cell<HWND> = const { Cell::new(null_mut()) };
    static DPI: Cell<i32> = const { Cell::new(96) };
}

fn px(value: i32) -> i32 {
    (value * DPI.get() + 48) / 96
}

pub fn visible() -> bool {
    let h = WINDOW.get();
    // SAFETY: `h` is this thread's window: WM_NCDESTROY clears it.
    !h.is_null() && unsafe { IsWindowVisible(h) != 0 && IsIconic(h) == 0 }
}

pub fn open(st: Status) -> bool {
    // SAFETY: on the UI thread, and `hwnd` was just created or is still in WINDOW, so it is live.
    unsafe {
        let mut hwnd = WINDOW.get();
        if hwnd.is_null() {
            hwnd = create();
            if hwnd.is_null() {
                return false;
            }
        }
        update(st);
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        focus_first(hwnd);
        true
    }
}

pub fn close() {
    let hwnd = WINDOW.get();
    if !hwnd.is_null() {
        // SAFETY: on the UI thread that owns the window, and WM_NCDESTROY clears WINDOW.
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

pub fn update(st: Status) {
    let hwnd = WINDOW.get();
    if hwnd.is_null() {
        return;
    }
    BUSY.set(false);
    if COPIED.get() != st.proton {
        COPIED.set(None);
    }
    VALUE.replace(Some(st));
    // SAFETY: on the UI thread, and `hwnd` is live while it is in WINDOW.
    unsafe {
        refresh(hwnd);
    }
}

// No RefCell borrow or worker lock may span a Win32 call that sends a message.
fn current() -> Option<Status> {
    VALUE.with_borrow(Clone::clone)
}

unsafe fn focus_first(hwnd: HWND) {
    let first = GetNextDlgTabItem(hwnd, null_mut(), 0);
    if !first.is_null() {
        SetFocus(first);
    }
}

pub fn translate(msg: &MSG) -> bool {
    let h = WINDOW.get();
    if h.is_null() || !(WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
        return false;
    }
    // SAFETY: on the UI thread, `h` is live while it is in WINDOW, and `msg` is the message Windows
    // just handed over.
    unsafe {
        if h != msg.hwnd && IsChild(h, msg.hwnd) == 0 {
            return false;
        }
        if msg.message == WM_KEYDOWN {
            if msg.wParam == VK_ESCAPE as usize {
                ShowWindow(h, SW_HIDE);
                return true;
            }
            if msg.wParam == VK_RETURN as usize {
                if IsChild(h, msg.hwnd) != 0 && IsWindowEnabled(msg.hwnd) != 0 {
                    SendMessageW(msg.hwnd, BM_CLICK, 0, 0);
                }
                return true;
            }
        }
        IsDialogMessageW(h, msg) != 0
    }
}

unsafe fn create() -> HWND {
    let instance = GetModuleHandleW(null());
    let class = w("RFS.PortSync.Status");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        hIcon: winutil::make_icon(Look::InSync, 32),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        ..zeroed()
    };
    RegisterClassW(&wc);
    let h = CreateWindowExW(
        0,
        class.as_ptr(),
        w("Port Sync").as_ptr(),
        STYLE,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        WIDTH,
        HEIGHT,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if h.is_null() {
        return h;
    }
    WINDOW.set(h);
    // Keep the visual and tab order in sync. The prompt has a permanent slot
    // but Windows skips the disabled button until access is on.
    let first = [(ID_REPORT, "Port status"), (ID_ADAPTER, "VPN adapter"), (ID_AI, "AI access"), (ID_PROMPT, prompt_label(false))];
    for (id, label) in first.into_iter().chain(ACTIONS) {
        const SS_OWNERDRAW: u32 = 13;
        let (kind, style) = if id == ID_REPORT { ("STATIC", SS_OWNERDRAW) } else { ("BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32) };
        let disabled = if id == ID_PROMPT { WS_DISABLED } else { 0 };
        let child = CreateWindowExW(
            0,
            w(kind).as_ptr(),
            w(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | disabled | style,
            0,
            0,
            1,
            1,
            h,
            id as HMENU,
            instance,
            null(),
        );
        if child.is_null() {
            DestroyWindow(h);
            return null_mut();
        }
        if id != ID_REPORT {
            SetWindowSubclass(child, Some(track), 1, 0);
        }
    }
    add_tip(h, GetDlgItem(h, ID_PROMPT as i32));
    fit(h, GetDpiForWindow(h), None);
    h
}

/// A tooltip that names the copy button for the pointer. Screen readers read its window text.
unsafe fn add_tip(h: HWND, copy: HWND) {
    use windows_sys::Win32::UI::Controls::*;
    let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES };
    InitCommonControlsEx(&icc);
    let tip = CreateWindowExW(
        WS_EX_TOPMOST,
        TOOLTIPS_CLASSW,
        null(),
        WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        h,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if tip.is_null() {
        return;
    }
    let mut text = w("Copy a setup prompt for your AI app");
    let info = TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: h,
        uId: copy as usize,
        lpszText: text.as_mut_ptr(),
        ..zeroed()
    };
    SendMessageW(tip, TTM_ADDTOOLW, 0, &info as *const TTTOOLINFOW as LPARAM);
    TIP.set(tip);
    TIP_THEME.set(0);
}

unsafe fn fit(hwnd: HWND, dpi: u32, origin: Option<RECT>) {
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..zeroed() };
    let at = match origin {
        Some(ref r) => MonitorFromRect(r, MONITOR_DEFAULTTONEAREST),
        None => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
    };
    if GetMonitorInfoW(at, &mut monitor) == 0 {
        return;
    }
    let r = monitor.rcWork;
    let mut margins: RECT = zeroed();
    AdjustWindowRectExForDpi(&mut margins, STYLE, 0, 0, dpi);
    let dx = margins.right - margins.left;
    let dy = margins.bottom - margins.top;
    let span_x = r.right - r.left;
    let span_y = r.bottom - r.top;
    DPI.set((dpi as i32).min(96 * (span_x - dx) / WIDTH).min(96 * (span_y - dy) / HEIGHT).max(48));
    let width = px(WIDTH) + dx;
    let height = px(HEIGHT) + dy;
    let x = origin.map_or(r.left + (span_x - width) / 2, |o| o.left).clamp(r.left, (r.right - width).max(r.left));
    let y = origin.map_or(r.top + (span_y - height) / 2, |o| o.top).clamp(r.top, (r.bottom - height).max(r.top));
    SetWindowPos(hwnd, null_mut(), x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
    layout(hwnd);
}

unsafe fn layout(hwnd: HWND) {
    MoveWindow(GetDlgItem(hwnd, ID_REPORT as i32), 0, 0, px(WIDTH), px(262), 1);
    // Keep the same three stops when a refresh changes AI access or copy feedback.
    MoveWindow(GetDlgItem(hwnd, ID_ADAPTER as i32), px(22), px(266), px(350) - px(22), px(44), 1);
    MoveWindow(GetDlgItem(hwnd, ID_AI as i32), px(358), px(266), px(468) - px(358), px(44), 1);
    MoveWindow(GetDlgItem(hwnd, ID_PROMPT as i32), px(474), px(266), px(518) - px(474), px(44), 1);
    for (i, (id, _)) in ACTIONS.iter().enumerate() {
        let x = 22 + (i as i32 % 3) * 168;
        let y = 318 + (i as i32 / 3) * 52;
        MoveWindow(GetDlgItem(hwnd, *id as i32), px(x), px(y), px(x + 160) - px(x), px(44), 1);
    }
}

/// The AI access switch's caption.
pub(super) fn ai_label(on: bool) -> &'static str {
    if on {
        "AI access: On"
    } else {
        "AI access: Off"
    }
}

/// The tray's state folder when it isn't the default one, for the AI prompt.
fn custom_state_dir(s: &crate::config::Settings) -> Option<String> {
    (s.state_dir != crate::config::default_state_dir()).then(|| s.state_dir.display().to_string())
}

/// The copy button's name, which screen readers read; the button itself shows an icon.
fn prompt_label(copied: bool) -> &'static str {
    if copied {
        "AI prompt copied"
    } else {
        "Copy AI prompt"
    }
}

/// Sets a control's text only when it changed, so a screen reader isn't told it every cycle.
unsafe fn retitle(child: HWND, text: &str) {
    let text = w(text);
    let mut old = [0u16; 32];
    GetWindowTextW(child, old.as_mut_ptr(), old.len() as i32);
    if !old.starts_with(&text) {
        SetWindowTextW(child, text.as_ptr());
    }
}

fn label(id: usize, default: &'static str, hc: bool) -> &'static str {
    match id {
        ID_THEME if hc => "High contrast",
        ID_THEME if LIGHT.get() => "Dark theme",
        ID_SYNC if BUSY.get() => "Checking…",
        ID_COPY if COPIED.get().is_some() => "Port copied",
        ID_COPY if VALUE.with_borrow(|s| s.as_ref().is_none_or(|st| st.proton.is_none())) => "No port to copy",
        _ => default,
    }
}

unsafe fn refresh(hwnd: HWND) {
    let Some(st) = current() else {
        return;
    };
    let hc = paint::contrast();
    paint::caption(hwnd, hc);
    let report = GetDlgItem(hwnd, ID_REPORT as i32);
    let text = view::Summary::new(&st).spoken();
    SetWindowTextW(report, w(&text).as_ptr());
    InvalidateRect(report, null(), 0);
    let picker = GetDlgItem(hwnd, ID_ADAPTER as i32);
    SetWindowTextW(picker, w(&super::picker::label(&st.settings.adapter)).as_ptr());
    InvalidateRect(picker, null(), 0);
    let switch = GetDlgItem(hwnd, ID_AI as i32);
    let copy = GetDlgItem(hwnd, ID_PROMPT as i32);
    let on = crate::config::mcp_on(&st.settings);
    AI_ON.set(on);
    if !on {
        if GetFocus() == copy {
            SetFocus(switch);
        }
        if PROMPT_COPIED.replace(false) {
            KillTimer(hwnd, 2);
        }
    }
    EnableWindow(copy, i32::from(on));
    retitle(switch, ai_label(on));
    InvalidateRect(switch, null(), 0);
    retitle(copy, if on { prompt_label(PROMPT_COPIED.get()) } else { "Copy AI prompt (AI access off)" });
    InvalidateRect(copy, null(), 0);
    let tip = TIP.get();
    let dark = !hc && !LIGHT.get();
    if !tip.is_null() && TIP_THEME.get() != 2 - u8::from(dark) {
        let theme = w("DarkMode_Explorer");
        windows_sys::Win32::UI::Controls::SetWindowTheme(tip, if dark { theme.as_ptr() } else { null() }, null());
        TIP_THEME.set(2 - u8::from(dark));
    }
    for (id, name) in ACTIONS {
        let child = GetDlgItem(hwnd, id as i32);
        let enabled = match id {
            ID_COPY => st.proton.is_some(),
            ID_SYNC => !BUSY.get(),
            ID_THEME => !hc,
            _ => true,
        };
        if !enabled && child == GetFocus() {
            SetFocus(GetNextDlgTabItem(hwnd, child, 0));
        }
        EnableWindow(child, i32::from(enabled));
        retitle(child, label(id, name, hc));
        InvalidateRect(child, null(), 0);
    }
}

unsafe fn act(hwnd: HWND, id: usize) {
    let Some(st) = current() else {
        return;
    };
    match id {
        ID_THEME => {
            LIGHT.set(!LIGHT.get());
            InvalidateRect(hwnd, null(), 1);
        }
        ID_SYNC => {
            BUSY.set(true);
            super::command(hwnd, id, &st);
        }
        ID_COPY => {
            if let Some(p) = st.proton {
                if winutil::copy_text(hwnd, &p.to_string()) {
                    COPIED.set(Some(p));
                    SetTimer(hwnd, 1, 2000, None);
                } else {
                    super::failed(hwnd, "copy the port");
                }
            }
        }
        ID_WEBUI | ID_LOG | ID_SETTINGS => super::command(hwnd, id, &st),
        ID_ADAPTER => pick(hwnd, &st),
        ID_AI => super::toggle_ai(hwnd),
        ID_PROMPT => {
            let prompt = crate::mcp::setup_prompt(&winutil::exe_path(), custom_state_dir(&st.settings).as_deref());
            if winutil::copy_text(hwnd, &prompt) {
                PROMPT_COPIED.set(true);
                SetTimer(hwnd, 2, 2000, None);
            } else {
                super::failed(hwnd, "copy the AI prompt");
            }
        }
        _ => return,
    }
    refresh(hwnd);
}

/// The adapter menu, opened under the picker so it lines up for mouse and keyboard alike.
/// Its lines are drawn in the window's colours, except under high contrast.
unsafe fn pick(hwnd: HWND, st: &Status) {
    let list = super::picker::items(&crate::platform::adapters(), &st.settings.adapter);
    let hc = paint::contrast();
    let (menu, lines) = menu::build(&list, !hc);
    let brush = if hc { null_mut() } else { CreateSolidBrush(paint::Palette::get(false).panel) };
    if !brush.is_null() {
        let mi = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_STYLE,
            dwStyle: MNS_NOCHECK,
            hbrBack: brush,
            ..zeroed()
        };
        SetMenuInfo(menu, &mi);
    }
    let mut r: RECT = zeroed();
    GetWindowRect(GetDlgItem(hwnd, ID_ADAPTER as i32), &mut r);
    let frame = (!hc).then(|| menu::Frame::set(menu::frame_mode(LIGHT.get(), hc)));
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, r.left, r.bottom, 0, hwnd, null());
    drop(frame);
    DestroyMenu(menu);
    drop(lines);
    if !brush.is_null() {
        DeleteObject(brush);
    }
    if let Some(item) = (cmd as usize).checked_sub(1).and_then(|i| list.get(i)) {
        super::pick_adapter(hwnd, &item.adapter);
    }
}

unsafe extern "system" fn track(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE as MOUSE_LEAVE;
    if msg == WM_MOUSEMOVE && HOVER.get() != h {
        HOVER.set(h);
        let mut e = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
        TrackMouseEvent(&mut e);
        InvalidateRect(h, null(), 0);
    } else if msg == MOUSE_LEAVE || msg == WM_NCDESTROY {
        if HOVER.get() == h {
            HOVER.set(null_mut());
        }
        if msg == MOUSE_LEAVE {
            InvalidateRect(h, null(), 0);
        }
    }
    DefSubclassProc(h, msg, wp, lp)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            paint::background(h, wp as HDC);
            1
        }
        WM_MEASUREITEM if lp != 0 => {
            let m = &mut *(lp as *mut windows_sys::Win32::UI::Controls::MEASUREITEMSTRUCT);
            if m.CtlType == windows_sys::Win32::UI::Controls::ODT_MENU && m.itemData != 0 {
                menu::measure(h, m);
            }
            1
        }
        WM_DRAWITEM if lp != 0 => {
            let item = &*(lp as *const DRAWITEMSTRUCT);
            if item.CtlType == windows_sys::Win32::UI::Controls::ODT_MENU {
                if item.itemData != 0 {
                    menu::draw(item);
                }
            } else if let Some(st) = current() {
                paint::draw(item, &st);
            }
            1
        }
        WM_COMMAND => {
            let id = wp & 0xffff;
            if id == IDCANCEL as usize {
                ShowWindow(h, SW_HIDE);
            } else if wp >> 16 == 0 && lp != 0 && lp as HWND == GetDlgItem(h, id as i32) && IsWindowEnabled(lp as HWND) != 0 {
                act(h, id);
            }
            0
        }
        WM_TIMER if wp == 1 => {
            KillTimer(h, 1);
            COPIED.set(None);
            refresh(h);
            0
        }
        WM_TIMER if wp == 2 => {
            KillTimer(h, 2);
            PROMPT_COPIED.set(false);
            refresh(h);
            0
        }
        WM_DPICHANGED if lp != 0 => {
            fit(h, wp as u32 & 0xffff, Some(*(lp as *const RECT)));
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => {
            let mut r = zeroed();
            if IsIconic(h) == 0 && GetWindowRect(h, &mut r) != 0 {
                fit(h, GetDpiForWindow(h), Some(r));
            }
            InvalidateRect(h, null(), 1);
            refresh(h);
            0
        }
        WM_CLOSE => {
            ShowWindow(h, SW_HIDE);
            0
        }
        WM_NCDESTROY => {
            WINDOW.set(null_mut());
            VALUE.replace(None);
            COPIED.set(None);
            PROMPT_COPIED.set(false);
            AI_ON.set(false);
            TIP.set(null_mut());
            DefWindowProcW(h, msg, wp, lp)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

#[cfg(test)]
#[test]
fn closing_status_keeps_the_tray_session_alive() {
    // Use a hidden window and a synthetic snapshot. No tray, clipboard or VPN access.
    // SAFETY: every window is created, used and destroyed on this thread.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let copy = GetDlgItem(h, ID_COPY as i32);
        let theme = GetDlgItem(h, ID_THEME as i32);
        let status =
            Status { outcome: None, proton: None, qbit: None, rebound: None, checked: String::new(), settings: Default::default() };
        update(status.clone());
        assert_eq!(IsWindowEnabled(copy), 0);
        update(Status { proton: Some(41325), ..status });
        assert_ne!(IsWindowEnabled(copy), 0);
        assert!(GetWindowTextLengthW(GetDlgItem(h, ID_REPORT as i32)) > 32);
        let light = LIGHT.get();
        if IsWindowEnabled(theme) != 0 {
            SendMessageW(theme, BM_CLICK, 0, 0);
            assert_ne!(light, LIGHT.get());
        }
        SendMessageW(h, WM_CLOSE, 0, 0);
        assert_ne!(IsWindow(h), 0);
        assert_eq!(IsWindowVisible(h), 0);
        close();
        assert_eq!(IsWindow(h), 0);
    }
}

#[cfg(test)]
#[test]
fn the_picker_names_the_configured_adapter() {
    // SAFETY: every window is created, used and destroyed on this thread, and `n` units of `buf`
    // were written.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let picker = GetDlgItem(h, ID_ADAPTER as i32);
        assert!(!picker.is_null());
        let text = || {
            let mut buf = [0u16; 64];
            let n = GetWindowTextW(picker, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n as usize])
        };
        let settings = crate::config::Settings { adapter: "ProTUN".into(), ..Default::default() };
        let status = Status { outcome: None, proton: None, qbit: None, rebound: None, checked: String::new(), settings };
        update(status.clone());
        assert_eq!(text(), "VPN adapter: ProTUN");
        let mut settings = status.settings.clone();
        settings.adapter = String::new();
        update(Status { settings, ..status });
        assert_eq!(text(), "VPN adapter: none");
        close();
    }
}

#[cfg(test)]
#[test]
fn the_ai_switch_shows_its_state() {
    // SAFETY: every window is created, used and destroyed on this thread, and `n` units of `buf`
    // were written.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let switch = GetDlgItem(h, ID_AI as i32);
        assert!(!switch.is_null());
        let text = || {
            let mut buf = [0u16; 64];
            let n = GetWindowTextW(switch, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n as usize])
        };
        // The switch shows config.json, not the worker's snapshot, which can lag a click.
        let t = crate::testkit::TempDir::new("panel-ai");
        let settings = crate::config::Settings { state_dir: t.state(), mcp: true, ..Default::default() };
        let status = Status { outcome: None, proton: None, qbit: None, rebound: None, checked: String::new(), settings };
        update(status.clone());
        assert_eq!(text(), "AI access: Off", "config.json doesn't turn it on");
        std::fs::write(t.state().join("config.json"), r#"{"mcp": true}"#).unwrap();
        update(status);
        assert_eq!(text(), "AI access: On");
        assert_eq!(ai_label(false), "AI access: Off");
        close();
    }
}

#[cfg(test)]
unsafe fn client_rect(h: HWND, child: HWND) -> RECT {
    let mut r: RECT = zeroed();
    GetWindowRect(child, &mut r);
    MapWindowPoints(null_mut(), h, (&mut r as *mut RECT).cast(), 2);
    r
}

#[cfg(test)]
unsafe fn text_of(child: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = GetWindowTextW(child, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize])
}

#[cfg(test)]
unsafe fn shown(child: HWND) -> bool {
    GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE != 0
}

#[cfg(test)]
#[test]
fn the_copy_button_has_a_fixed_slot_and_requires_ai_access() {
    // SAFETY: every window is created, used and destroyed on this thread.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let switch = GetDlgItem(h, ID_AI as i32);
        let copy = GetDlgItem(h, ID_PROMPT as i32);
        assert!(!copy.is_null());
        let t = crate::testkit::TempDir::new("panel-copy");
        let settings = crate::config::Settings { state_dir: t.state(), ..Default::default() };
        let status = Status { outcome: None, proton: None, qbit: None, rebound: None, checked: String::new(), settings };
        update(status.clone());
        let bounds = |child| {
            let r = client_rect(h, child);
            (r.left, r.top, r.right, r.bottom)
        };
        assert!(shown(copy));
        assert_eq!(IsWindowEnabled(copy), 0);
        let off = (bounds(switch), bounds(copy));
        assert_eq!(off.0, (px(358), px(266), px(468), px(310)));
        assert_eq!(off.1, (px(474), px(266), px(518), px(310)));
        assert_eq!(GetNextDlgTabItem(h, switch, 0), GetDlgItem(h, ID_SYNC as i32));
        std::fs::write(t.state().join("config.json"), r#"{"mcp": true}"#).unwrap();
        update(status);
        assert!(shown(copy));
        assert_ne!(IsWindowEnabled(copy), 0);
        assert_eq!(GetNextDlgTabItem(h, switch, 0), copy);
        assert_eq!((bounds(switch), bounds(copy)), off);
        assert_eq!(text_of(switch), "AI access: On");
        assert_eq!(text_of(copy), "Copy AI prompt");
        close();
    }
}

#[cfg(test)]
#[test]
fn the_copy_button_keeps_the_grid_at_any_scale() {
    // SAFETY: every window is created, used and destroyed on this thread.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let switch = GetDlgItem(h, ID_AI as i32);
        let copy = GetDlgItem(h, ID_PROMPT as i32);
        for dpi in [72, 96, 120, 144, 168, 192, 240, 288] {
            DPI.set(dpi);
            layout(h);
            let (s, c) = (client_rect(h, switch), client_rect(h, copy));
            assert_eq!(s.left, px(358), "at {dpi} dpi");
            assert_eq!(c.right, px(518), "at {dpi} dpi");
            assert_eq!(c.left - s.right, px(474) - px(468), "at {dpi} dpi");
            assert!(c.right <= px(WIDTH));
        }
        close();
    }
}

#[cfg(test)]
#[test]
fn disabling_the_copy_button_restores_focus_and_clears_feedback() {
    // SAFETY: every window is created, used and destroyed on this thread.
    unsafe {
        let h = create();
        assert!(!h.is_null());
        let switch = GetDlgItem(h, ID_AI as i32);
        let copy = GetDlgItem(h, ID_PROMPT as i32);
        let t = crate::testkit::TempDir::new("panel-focus");
        std::fs::write(t.state().join("config.json"), r#"{"mcp": true}"#).unwrap();
        let settings = crate::config::Settings { state_dir: t.state(), ..Default::default() };
        let status = Status { outcome: None, proton: None, qbit: None, rebound: None, checked: String::new(), settings };
        update(status.clone());
        SetFocus(copy);
        let focused = GetFocus() == copy;
        PROMPT_COPIED.set(true);
        std::fs::write(t.state().join("config.json"), r#"{"mcp": false}"#).unwrap();
        update(status);
        if focused {
            assert_eq!(GetFocus(), switch);
        }
        assert!(shown(copy));
        assert_eq!(IsWindowEnabled(copy), 0);
        assert!(!PROMPT_COPIED.get());
        assert_eq!(text_of(copy), "Copy AI prompt (AI access off)");
        close();
    }
}

#[cfg(test)]
#[test]
fn the_copy_button_says_what_it_did() {
    assert_eq!(prompt_label(false), "Copy AI prompt");
    assert_eq!(prompt_label(true), "AI prompt copied");
}

#[cfg(test)]
#[test]
fn only_a_custom_state_folder_goes_into_the_prompt() {
    let default = crate::config::Settings::default();
    assert_eq!(custom_state_dir(&default), None);
    let custom = crate::config::Settings { state_dir: r"D:\Port Sync Test\state".into(), ..Default::default() };
    assert_eq!(custom_state_dir(&custom).as_deref(), Some(r"D:\Port Sync Test\state"));
}
