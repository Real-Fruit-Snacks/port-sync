//! The VPN adapter drop-down, drawn in the status window's colours. Its lines stay real menu
//! items with their text, so the keyboard and screen readers work as in any Windows menu.

use super::*;
use crate::tray::picker::Item;
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows_sys::Win32::UI::Accessibility::{MSAAMENUINFO, MSAA_MENU_SIG};
use windows_sys::Win32::UI::Controls::{MEASUREITEMSTRUCT, ODS_CHECKED, ODS_SELECTED};
use windows_sys::Win32::UI::HiDpi::GetSystemMetricsForDpi;

/// The menu frame uxtheme draws: as Windows (0), dark (2) or light (3). High contrast keeps
/// Windows' own menu.
pub(super) fn frame_mode(light: bool, hc: bool) -> i32 {
    if hc {
        0
    } else if light {
        3
    } else {
        2
    }
}

/// uxtheme's unnamed menu-mode calls exist with these meanings from Windows 10 1903 on.
pub(super) fn dark_frames(build: u32) -> bool {
    build >= 18362
}

pub(super) fn windows_build() -> u32 {
    let key = w(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let name = w("CurrentBuildNumber");
    let mut buf = [0u16; 16];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: the names are NUL-terminated and `len` is the size of `buf` in bytes.
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if r != 0 {
        return 0;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().parse().unwrap_or(0)
}

type SetMode = unsafe extern "system" fn(i32) -> i32;
type Flush = unsafe extern "system" fn();

/// uxtheme's SetPreferredAppMode (ordinal 135) and FlushMenuThemes (136), when this Windows has them.
fn calls() -> Option<(SetMode, Flush)> {
    static CALLS: OnceLock<Option<(SetMode, Flush)>> = OnceLock::new();
    // SAFETY: uxtheme comes from System32 and stays loaded. From build 18362 on, the only builds
    // that get here, these two ordinals have the signatures of `SetMode` and `Flush`.
    *CALLS.get_or_init(|| unsafe {
        if !dark_frames(windows_build()) {
            return None;
        }
        let module = LoadLibraryExW(w("uxtheme.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module.is_null() {
            return None;
        }
        let set = GetProcAddress(module, 135usize as *const u8)?;
        let flush = GetProcAddress(module, 136usize as *const u8)?;
        Some((
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetMode>(set),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Flush>(flush),
        ))
    })
}

#[cfg(test)]
thread_local! {
    static APPLIED: Cell<Option<i32>> = const { Cell::new(None) };
}

fn apply(mode: i32) {
    #[cfg(test)]
    APPLIED.set(Some(mode));
    if let Some((set, flush)) = calls() {
        // SAFETY: `calls` returns them only on a Windows where they have these signatures.
        unsafe {
            set(mode);
            flush();
        }
    }
}

/// Sets the menu frame for one drop-down. The mode is for the whole process, so dropping the
/// guard puts Windows' default back for the tray menu and the system menu.
pub(super) struct Frame;

impl Frame {
    pub(super) fn set(mode: i32) -> Frame {
        apply(mode);
        Frame
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        apply(0);
    }
}

/// One drawn line. The screen-reader text comes first, where Windows looks for it.
#[repr(C)]
pub(super) struct Line {
    pub(super) msaa: MSAAMENUINFO,
    text: Vec<u16>,
    pub(super) name: String,
    pub(super) state: String,
    pub(super) separator: bool,
}

impl Line {
    fn new(label: &str, separator: bool) -> Box<Line> {
        let (name, state) = label.split_once('\t').unwrap_or((label, ""));
        let mut line = Box::new(Line {
            msaa: MSAAMENUINFO { dwMSAASignature: MSAA_MENU_SIG as u32, cchWText: 0, pszWText: null_mut() },
            text: w(label),
            name: name.to_string(),
            state: state.to_string(),
            separator,
        });
        line.msaa.cchWText = (line.text.len() - 1) as u32;
        line.msaa.pszWText = line.text.as_mut_ptr();
        line
    }
}

/// The adapter menu: ids `1..`, a separator before the last item. Drawn lines carry their
/// `Line` as item data; the lines must outlive the menu.
// Boxed: each line's address is its menu item's data, so adding lines must not move them.
#[allow(clippy::vec_box)]
pub(super) unsafe fn build(list: &[Item], drawn: bool) -> (HMENU, Vec<Box<Line>>) {
    let menu = CreatePopupMenu();
    let mut lines = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let last = i + 1 == list.len();
        if !drawn {
            if last {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            AppendMenuW(menu, MF_STRING | if item.checked { MF_CHECKED } else { 0 }, i + 1, w(&item.label).as_ptr());
            continue;
        }
        if last {
            lines.push(Line::new("", true));
            insert(menu, 0, MFT_OWNERDRAW | MFT_SEPARATOR, 0, lines.last_mut().unwrap());
        }
        lines.push(Line::new(&item.label, false));
        let state = if item.checked { MFS_CHECKED } else { 0 };
        insert(menu, i as u32 + 1, MFT_OWNERDRAW, state, lines.last_mut().unwrap());
    }
    (menu, lines)
}

unsafe fn insert(menu: HMENU, id: u32, kind: u32, state: u32, line: &mut Box<Line>) {
    let mi = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_DATA | MIIM_STRING,
        fType: kind,
        fState: state,
        wID: id,
        dwItemData: &**line as *const Line as usize,
        dwTypeData: line.text.as_mut_ptr(),
        cch: (line.text.len() - 1) as u32,
        ..zeroed()
    };
    InsertMenuItemW(menu, GetMenuItemCount(menu) as u32, 1, &mi);
}

/// A line's size in device pixels, from its measured text: 5 px margins, a 30 px tick column,
/// the name, a 40 px gap and the state, 12 px padding, scaled like the window. Separators are
/// 11 px tall.
pub(super) fn line_size(name_w: i32, state_w: i32, separator: bool) -> (i32, i32) {
    if separator {
        return (0, px(11));
    }
    let state = if state_w > 0 { px(40) + state_w } else { 0 };
    (px(5 + 30) + name_w + state + px(12 + 5), px(30))
}

pub(super) unsafe fn measure(hwnd: HWND, m: &mut MEASUREITEMSTRUCT) {
    let line = &*(m.itemData as *const Line);
    let (width, height) = if line.separator {
        line_size(0, 0, true)
    } else {
        paint::fonts();
        let dc = GetDC(hwnd);
        let name = paint::text_width(dc, &line.name, paint::Face::Body, 14);
        let state = if line.state.is_empty() { 0 } else { paint::text_width(dc, &line.state, paint::Face::Body, 13) };
        ReleaseDC(hwnd, dc);
        line_size(name, state, false)
    };
    // Windows adds a check mark's width to every owner-drawn line, even with MNS_NOCHECK.
    let added = GetSystemMetricsForDpi(SM_CXMENUCHECK, GetDpiForWindow(hwnd)) - 1;
    m.itemWidth = (width - added).max(0) as u32;
    m.itemHeight = height as u32;
}

/// Half of each colour, for a separator quieter than the window's borders.
pub(super) fn blend(a: u32, b: u32) -> u32 {
    let mix = |shift: u32| ((((a >> shift) & 0xFF) + ((b >> shift) & 0xFF)) / 2) << shift;
    mix(0) | mix(8) | mix(16)
}

pub(super) unsafe fn draw(d: &DRAWITEMSTRUCT) {
    let line = &*(d.itemData as *const Line);
    let p = paint::Palette::get(false);
    let (dc, r) = (d.hDC, d.rcItem);
    paint::fill(dc, &r, p.panel);
    if line.separator {
        let y = (r.top + r.bottom) / 2;
        let rule = RECT { left: r.left + px(12), top: y, right: r.right - px(12), bottom: y + px(1).max(1) };
        paint::fill(dc, &rule, blend(p.line, p.panel));
        return;
    }
    if d.itemState & ODS_SELECTED != 0 {
        paint::rounded(dc, RECT { left: r.left + px(5), right: r.right - px(5), ..r }, 4, p.hot);
    }
    if d.itemState & ODS_CHECKED != 0 {
        let (x, y) = (r.left + px(20), (r.top + r.bottom) / 2);
        let tick = [POINT { x: x - px(5), y }, POINT { x: x - px(1), y: y + px(4) }, POINT { x: x + px(6), y: y - px(4) }];
        let pen = CreatePen(PS_SOLID, px(2), p.steel);
        let old = SelectObject(dc, pen);
        Polyline(dc, tick.as_ptr(), tick.len() as i32);
        SelectObject(dc, old);
        DeleteObject(pen);
    }
    paint::fonts();
    SetBkMode(dc, TRANSPARENT as i32);
    let text = RECT { left: r.left + px(35), right: r.right - px(17), ..r };
    paint::text(dc, text, &line.name, paint::Face::Body, 14, p.ink, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
    paint::text(dc, text, &line.state, paint::Face::Body, 13, p.muted, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Adapter;
    use crate::tray::picker;
    use windows_sys::Win32::UI::Accessibility::MSAA_MENU_SIG;
    use windows_sys::Win32::UI::Controls::{MEASUREITEMSTRUCT, ODT_MENU};

    fn items() -> Vec<picker::Item> {
        let up = |name: &str| Adapter { name: name.into(), up: true };
        picker::items(&[up("ProTUN"), up("wt0")], "ProTUN")
    }

    unsafe fn info(menu: HMENU, pos: u32) -> MENUITEMINFOW {
        let mut mi =
            MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_FTYPE | MIIM_STATE | MIIM_DATA | MIIM_ID, ..zeroed() };
        assert_ne!(GetMenuItemInfoW(menu, pos, 1, &mut mi), 0);
        mi
    }

    unsafe fn string(menu: HMENU, pos: u32) -> String {
        let mut buf = [0u16; 128];
        let n = GetMenuStringW(menu, pos, buf.as_mut_ptr(), buf.len() as i32, MF_BYPOSITION);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    #[test]
    fn frame_follows_the_window_theme() {
        assert_eq!(frame_mode(false, false), 2);
        assert_eq!(frame_mode(true, false), 3);
        assert_eq!(frame_mode(false, true), 0);
        assert_eq!(frame_mode(true, true), 0);
    }

    #[test]
    fn dark_frames_need_1903() {
        assert!(!dark_frames(17763));
        assert!(dark_frames(18362));
        assert!(dark_frames(26300));
    }

    #[test]
    fn this_windows_has_a_build_number() {
        assert!(windows_build() >= 10240);
    }

    #[test]
    fn lines_fit_their_text() {
        assert_eq!(line_size(100, 60, false), (252, 30));
        assert_eq!(line_size(100, 0, false), (152, 30));
        assert_eq!(line_size(0, 0, true).1, 11);
    }

    #[test]
    fn drawn_lines_keep_their_text_for_screen_readers() {
        // SAFETY: `lines` outlives the menu, so every item's data points at a live Line, and the
        // menu is destroyed once.
        unsafe {
            let list = items();
            let (menu, lines) = build(&list, true);
            assert_eq!(GetMenuItemCount(menu), 4, "ProTUN, wt0, separator, No adapter");
            assert_eq!(lines.len(), 4);
            for (pos, item) in [(0u32, &list[0]), (1, &list[1]), (3, &list[2])] {
                let mi = info(menu, pos);
                assert_ne!(mi.fType & MFT_OWNERDRAW, 0);
                assert_eq!(mi.fType & MFT_SEPARATOR, 0);
                assert_eq!(string(menu, pos), item.label);
                assert_eq!(mi.fState & MFS_CHECKED != 0, item.checked, "{}", item.label);
                let line = &*(mi.dwItemData as *const Line);
                assert_eq!(line.msaa.dwMSAASignature, MSAA_MENU_SIG as u32);
                let said = std::slice::from_raw_parts(line.msaa.pszWText, line.msaa.cchWText as usize);
                assert_eq!(String::from_utf16_lossy(said), item.label);
            }
            assert_ne!(info(menu, 2).fType & MFT_SEPARATOR, 0);
            assert_ne!(info(menu, 2).fType & MFT_OWNERDRAW, 0);
            DestroyMenu(menu);
        }
    }

    #[test]
    fn high_contrast_menus_are_plain() {
        // SAFETY: the menu is used before it is destroyed.
        unsafe {
            let list = items();
            let (menu, lines) = build(&list, false);
            assert!(lines.is_empty());
            for (pos, item) in [(0u32, &list[0]), (1, &list[1]), (3, &list[2])] {
                let mi = info(menu, pos);
                assert_eq!(mi.fType & MFT_OWNERDRAW, 0);
                assert_eq!(string(menu, pos), item.label);
                assert_eq!(mi.fState & MFS_CHECKED != 0, item.checked);
                assert_eq!(mi.wID as usize, if pos == 3 { 3 } else { pos as usize + 1 });
            }
            assert_ne!(info(menu, 2).fType & MFT_SEPARATOR, 0);
            DestroyMenu(menu);
        }
    }

    #[test]
    fn measured_lines_grow_with_their_names() {
        // SAFETY: the window is live until `close`, and each Line outlives its `measure` call.
        unsafe {
            let h = create();
            assert!(!h.is_null());
            let size = |line: &Line| {
                let mut m: MEASUREITEMSTRUCT = zeroed();
                m.CtlType = ODT_MENU;
                m.itemData = line as *const Line as usize;
                measure(h, &mut m);
                (m.itemWidth as i32, m.itemHeight as i32)
            };
            let (short, short_h) = size(&Line::new("wt0\tconnected", false));
            let (long, long_h) = size(&Line::new("VMware Network Adapter VMnet1\tconnected", false));
            assert_eq!((short_h, long_h), (px(30), px(30)));
            assert!(short > px(52 + 40), "room for margins, tick, gap and text: {short}");
            assert!(long > short + px(100), "{long} vs {short}");
            assert_eq!(size(&Line::new("", true)).1, px(11));
            close();
        }
    }

    #[test]
    fn measured_widths_leave_out_the_check_mark_windows_adds() {
        // SAFETY: the window is live until `close`, `line` outlives `measure`, and the device
        // context is released once.
        unsafe {
            let h = create();
            assert!(!h.is_null());
            let line = Line::new("ProTUN\tconnected", false);
            let mut m: MEASUREITEMSTRUCT = zeroed();
            m.CtlType = ODT_MENU;
            m.itemData = &*line as *const Line as usize;
            measure(h, &mut m);
            let dc = GetDC(h);
            let name = paint::text_width(dc, "ProTUN", paint::Face::Body, 14);
            let state = paint::text_width(dc, "connected", paint::Face::Body, 13);
            ReleaseDC(h, dc);
            let added = GetSystemMetricsForDpi(SM_CXMENUCHECK, GetDpiForWindow(h)) - 1;
            assert!(added > 0);
            assert_eq!(m.itemWidth as i32 + added, line_size(name, state, false).0);
            close();
        }
    }

    #[test]
    fn separators_blend_line_and_panel() {
        assert_eq!(blend(paint::rgb(0x616F81), paint::rgb(0x0E141C)), paint::rgb(0x37414E));
        assert_eq!(blend(paint::rgb(0x76808E), paint::rgb(0xFFFFFF)), paint::rgb(0xBABFC6));
    }

    #[test]
    fn the_frame_guard_puts_the_default_back() {
        {
            let _frame = Frame::set(2);
            assert_eq!(APPLIED.get(), Some(2));
        }
        assert_eq!(APPLIED.get(), Some(0));
    }
}
