//! Opening targets the way Explorer would, and Job Objects so a whole
//! process tree can be stopped.

use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub const DETACHED_PROCESS: u32 = 0x0000_0008;

/// Open a file, folder, URL or program with its default (or given) verb.
pub fn open(target: &str, verb: Option<&str>) -> Result<(), String> {
    let target = target.to_string();
    let verb = verb.map(str::to_string);
    crate::with_sta(std::time::Duration::from_secs(30), move || open_sta(&target, verb.as_deref()))
        .unwrap_or_else(|| Err("Opening took too long".into()))
}

fn open_sta(target: &str, verb: Option<&str>) -> Result<(), String> {
    let file = crate::wide(target);
    let verb_w = verb.map(crate::wide);
    let dir = Path::new(target)
        .is_file()
        .then(|| Path::new(target).parent().map(|p| crate::wide(&p.to_string_lossy())))
        .flatten();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb_w.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
        let code = e.code().0 as u32 & 0xFFFF;
        match code {
            2 | 3 => format!("{target} doesn't exist"),
            1155 => format!("No program is set up to open {target}"),
            5 => format!("Access denied opening {target}"),
            1223 => "Cancelled".to_string(),
            _ => format!("Couldn't open {target}: {}", e.message()),
        }
    })
}

/// A Job Object. Processes assigned to it can be ended together.
pub struct Job(HANDLE);

// The handle is only used for assign/terminate, which are thread-safe.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    pub fn new() -> Option<Job> {
        unsafe { CreateJobObjectW(None, PCWSTR::null()).ok().map(Job) }
    }

    /// Assign a process by its raw handle (`Child::as_raw_handle`).
    pub fn assign(&self, process: *mut core::ffi::c_void) -> bool {
        unsafe { AssignProcessToJobObject(self.0, HANDLE(process)).is_ok() }
    }

    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
