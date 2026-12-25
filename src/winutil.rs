//! Small Win32 helpers for the tray: wide strings, the Run key, the clipboard, opening
//! things, and the status icons.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{LoadIconW, LoadImageW, HICON, IDI_APPLICATION, IMAGE_ICON, LR_SHARED, SW_SHOWNORMAL};

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy into a fixed-size UTF-16 field (NOTIFYICONDATAW's), cut to fit, NUL-terminated.
pub fn copy_w(dst: &mut [u16], s: &str) {
    let v: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..v.len()].copy_from_slice(&v);
    dst[v.len()] = 0;
}

pub fn shell_open(target: &str, args: Option<&str>) -> bool {
    let op = w("open");
    let t = w(target);
    let a = args.map(w);
    // SAFETY: every string is NUL-terminated and lives until the call returns, and null is allowed
    // for the rest.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            t.as_ptr(),
            a.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    r as isize > 32
}

// ---------------------------------------------------------------------------
// Start at sign-in: HKCU\Software\Microsoft\Windows\CurrentVersion\Run, no admin rights needed
// ---------------------------------------------------------------------------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "port-sync";

pub fn exe_path() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

pub fn startup_enabled() -> bool {
    let key = w(RUN_KEY);
    let val = w(RUN_VALUE);
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: the names are NUL-terminated and `len` is the size of `buf` in bytes.
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if r != 0 {
        return false;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
    !s.is_empty() && s.to_lowercase().contains(&exe_path().to_lowercase())
}

/// Ok, or the registry error code.
pub fn set_startup(enable: bool) -> Result<(), u32> {
    let key = w(RUN_KEY);
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: the key name is NUL-terminated, `h` is live and null is allowed for the rest.
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut h,
            std::ptr::null_mut(),
        )
    };
    if r != 0 {
        return Err(r);
    }
    let val = w(RUN_VALUE);
    // SAFETY: `h` was just opened for writing values, the strings are NUL-terminated, and the
    // length is that of `data` in bytes.
    let res = unsafe {
        if enable {
            let data = w(&format!("\"{}\" --autostart", exe_path()));
            RegSetValueExW(h, val.as_ptr(), 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32)
        } else {
            match RegDeleteValueW(h, val.as_ptr()) {
                2 => 0, // not there: already off
                e => e,
            }
        }
    };
    // SAFETY: `h` was opened above and is closed once.
    unsafe {
        RegCloseKey(h);
    }
    if res == 0 {
        Ok(())
    } else {
        Err(res)
    }
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

pub fn copy_text(hwnd: HWND, text: &str) -> bool {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    let data = w(text);
    // SAFETY: the clipboard is closed on every path after it opens. `mem` holds `data.len()` units
    // and is locked while they are copied. Windows owns it once SetClipboardData succeeds, so it is
    // freed only when that failed.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        EmptyClipboard();
        let bytes = data.len() * 2;
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        let mut ok = false;
        if !mem.is_null() {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                GlobalUnlock(mem);
                ok = !SetClipboardData(CF_UNICODETEXT as u32, mem).is_null();
            }
            if !ok {
                GlobalFree(mem);
            }
        }
        CloseClipboard();
        ok
    }
}

// ---------------------------------------------------------------------------
// Tray and window icons. The handles belong to Windows (LR_SHARED).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    InSync = 1,
    Waiting = 2,
    Problem = 3,
}

pub fn make_icon(look: Look, size: u32) -> HICON {
    // SAFETY: the icon is named by its resource number in this exe, and a shared icon is never
    // freed here.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let image = LoadImageW(module, look as usize as *const u16, IMAGE_ICON, size as i32, size as i32, LR_SHARED);
        if image.is_null() {
            LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
        } else {
            image
        }
    }
}
