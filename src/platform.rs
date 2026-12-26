//! What the sync needs from the OS: the Web UI password and whether the VPN adapter is up.
//!
//! On Windows the password file is what 2.x's installer wrote, `ConvertFrom-SecureString`
//! output: the password as UTF-16, encrypted with DPAPI to the Windows account, in hex. Only
//! that account can read it. Elsewhere (the tests against qbittorrent-nox on Linux) the file
//! holds the password as plain text.

use std::path::Path;

pub fn password_missing(path: &Path) -> String {
    format!("password file missing: {}", path.display())
}

pub fn password_unreadable(path: &Path) -> String {
    format!(
        "can't decrypt {} (it only opens for the Windows account that created it; re-run the installer as this account)",
        path.display()
    )
}

/// The Web UI password, or the message for the log when there is none to use.
pub fn read_password(path: &Path) -> Result<String, String> {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).trim().trim_start_matches('\u{feff}').trim().to_string(),
        Err(_) => return Err(password_missing(path)),
    };
    decode_password(&text).ok_or_else(|| password_unreadable(path))
}

#[cfg(windows)]
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(windows)]
fn decode_password(text: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let blob = hex_decode(text)?;
    let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `input` covers `blob`, which outlives the call and is only read, and `out` is live.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 || out.pbData.is_null() {
        return None;
    }
    // SAFETY: on success `out` describes a buffer Windows allocated, and it is freed only below.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: the same buffer, still allocated. The borrow above ended with `to_vec`, and nothing
    // uses it after.
    unsafe {
        // Wipe the plain text before giving the buffer back.
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(out.pbData.cast());
    }
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
    String::from_utf16(&units).ok()
}

#[cfg(not(windows))]
fn decode_password(text: &str) -> Option<String> {
    Some(text.to_string())
}

/// What `ConvertTo-SecureString $p -AsPlainText -Force | ConvertFrom-SecureString` writes.
#[cfg(all(windows, test))]
pub fn encode_password(plain: &str) -> String {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let bytes: Vec<u8> = plain.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let input = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `input` covers `bytes`, which outlives the call and is only read, and `out` is live.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    assert!(ok != 0, "CryptProtectData failed");
    // SAFETY: on success `out` describes a buffer Windows allocated, and it is freed only below.
    let blob = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
    let hex: String = blob.iter().map(|b| format!("{:02x}", b)).collect();
    // SAFETY: LocalAlloc'd by Windows for this call, and not used after this.
    unsafe {
        LocalFree(out.pbData.cast());
    }
    hex
}

#[cfg(all(not(windows), test))]
pub fn encode_password(plain: &str) -> String {
    plain.to_string()
}

/// How long this PC has been running. Fast startup doesn't start it from zero.
#[cfg(windows)]
pub fn uptime() -> std::time::Duration {
    // SAFETY: takes nothing and can't fail.
    std::time::Duration::from_millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
}

/// Only the tray asks, and that is for Windows only.
#[cfg(not(windows))]
pub fn uptime() -> std::time::Duration {
    std::time::Duration::MAX
}

/// A network adapter by its Windows name (as `Get-NetAdapter -Name` shows it), and whether it
/// is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Adapter {
    pub name: String,
    pub up: bool,
}

/// Is the adapter with this name (as `Get-NetAdapter -Name` matches it) up? An empty name
/// skips the check.
pub fn adapter_up(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let want = name.to_lowercase();
    adapters().iter().any(|a| a.up && a.name.to_lowercase() == want)
}

/// The adapters Windows knows, loopback left out, in Windows' order.
#[cfg(windows)]
pub fn adapters() -> Vec<Adapter> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 32 * 1024;
    for _ in 0..4 {
        // u64 elements keep the buffer aligned for the structs inside it.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        // SAFETY: `buf` is live, aligned for the structs and holds at least `size` bytes.
        let r = unsafe { GetAdaptersAddresses(AF_UNSPEC as u32, flags, std::ptr::null(), first, &mut size) };
        if r == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if r != NO_ERROR {
            return Vec::new();
        }
        let mut list = Vec::new();
        let mut p = first;
        while !p.is_null() {
            // SAFETY: Windows links entries inside `buf`, which outlives the loop, and ends the
            // list with null.
            let a = unsafe { &*p };
            if !a.FriendlyName.is_null() && a.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                let mut n = 0;
                // SAFETY: FriendlyName is NUL-terminated, inside `buf`, and `n` stops at the NUL.
                while unsafe { *a.FriendlyName.add(n) } != 0 {
                    n += 1;
                }
                // SAFETY: the `n` units before the NUL were just read above.
                let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(a.FriendlyName, n) });
                list.push(Adapter { name, up: a.OperStatus == IfOperStatusUp });
            }
            p = a.Next;
        }
        return list;
    }
    Vec::new()
}

/// Linux (tests only): /sys/class/net, loopback left out.
#[cfg(not(windows))]
pub fn adapters() -> Vec<Adapter> {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else { return Vec::new() };
    let mut list: Vec<Adapter> = dir
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "lo")
        .map(|name| {
            let state = std::fs::read_to_string(Path::new("/sys/class/net").join(&name).join("operstate")).unwrap_or_default();
            Adapter { up: state.trim() == "up", name }
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}
