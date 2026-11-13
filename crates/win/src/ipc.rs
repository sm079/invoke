//! Talking to the running app: one instance per session, and messages from
//! `invoke.exe` delivered with `WM_COPYDATA` to its message-only window.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE, SendMessageW, WM_COPYDATA,
};
use windows::core::{PCWSTR, w};

pub const WINDOW_CLASS: PCWSTR = w!("InvokeMessageWindow");
pub const COPYDATA_MAGIC: usize = 0x494E_564B;

/// True if this process is the first instance. The mutex lives as long as
/// the process.
pub fn claim_single_instance() -> bool {
    unsafe {
        match CreateMutexW(None, true, w!("Local\\InvokePaletteInstance")) {
            Ok(_) => windows::Win32::Foundation::GetLastError() != windows::Win32::Foundation::ERROR_ALREADY_EXISTS,
            Err(_) => false,
        }
    }
}

fn find() -> Option<HWND> {
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, WINDOW_CLASS, PCWSTR::null()).ok() }
}

pub fn running() -> bool {
    find().is_some()
}

/// Send a line to the running app. Lets the app take focus, since the
/// sender is usually the foreground terminal.
pub fn send(text: &str) -> Result<(), String> {
    let hwnd = find().ok_or_else(|| "Invoke isn't running".to_string())?;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let data = COPYDATASTRUCT { dwData: COPYDATA_MAGIC, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
        let r = SendMessageW(hwnd, WM_COPYDATA, Some(WPARAM(0)), Some(LPARAM(&data as *const _ as isize)));
        if r.0 == 1 { Ok(()) } else { Err("Invoke didn't accept the message".into()) }
    }
}
