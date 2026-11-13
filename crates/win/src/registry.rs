//! Registry: start with Windows, theme settings, known folders.

use std::path::PathBuf;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RRF_RT_ANY, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::HSTRING;

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn read_dword(subkey: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as _),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(value)
}

pub fn read_string(subkey: &str, name: &str) -> Option<String> {
    let mut size = 0u32;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    unsafe {
        let r = RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(subkey), &HSTRING::from(name), flags, None, None, Some(&mut size));
        if r != ERROR_SUCCESS || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            &HSTRING::from(name),
            flags,
            None,
            Some(buf.as_mut_ptr() as _),
            Some(&mut size),
        );
        if r != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

pub fn autostart(name: &str) -> Option<String> {
    let _ = RRF_RT_ANY;
    read_string(RUN, name)
}

/// Set (`Some(command)`) or remove (`None`) a start-with-Windows entry.
pub fn set_autostart(name: &str, command: Option<&str>) -> Result<(), String> {
    unsafe {
        let r = match command {
            Some(cmd) => {
                let data: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(RUN),
                    &HSTRING::from(name),
                    REG_SZ.0,
                    Some(data.as_ptr() as _),
                    (data.len() * 2) as u32,
                )
            }
            None => {
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN), &HSTRING::from(name));
                if r.0 == 2 { ERROR_SUCCESS } else { r }
            }
        };
        if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("Registry error {}", r.0)) }
    }
}

/// The Desktop folder, honouring redirection.
pub fn known_folder_desktop() -> Option<PathBuf> {
    let shell = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
    read_string(shell, "Desktop")
        .map(|s| expand_env(&s))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop")))
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                out.push_str(&std::env::var(name).unwrap_or_else(|_| format!("%{name}%")));
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}
