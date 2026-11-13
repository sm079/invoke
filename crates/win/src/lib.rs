//! Windows integration: hotkeys and IPC, the Explorer context, opening
//! things, process jobs, window utilities, theme and secrets.
//!
//! Window handles cross thread boundaries as `isize`, since `HWND` holds a
//! raw pointer and isn't `Send`.

#![cfg(windows)]

pub mod context;
pub mod crash;
pub mod creds;
pub mod hotkey;
pub mod ipc;
pub mod launch;
pub mod registry;
pub mod theme;
pub mod window;

use windows::Win32::Foundation::HWND;

pub(crate) fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Run `f` on a fresh thread with COM initialised as a single-threaded
/// apartment, waiting at most `timeout`.
pub(crate) fn with_sta<T: Send + 'static>(timeout: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("invoke-sta".into())
        .spawn(move || unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let out = f();
            if hr.is_ok() {
                CoUninitialize();
            }
            let _ = tx.send(out);
        })
        .ok()?;
    rx.recv_timeout(timeout).ok()
}

/// Local time as (year, month, day, hour, minute, second).
pub fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}
