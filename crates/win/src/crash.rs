//! A crash log for the always-running app. A GUI program that dies on an
//! access violation otherwise leaves nothing behind but an event-log entry.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};

static LOG: OnceLock<PathBuf> = OnceLock::new();
static WRITING: AtomicBool = AtomicBool::new(false);

const ACCESS_VIOLATION: u32 = 0xC000_0005;
const STACK_OVERFLOW: u32 = 0xC000_00FD;

/// Append the thread and a backtrace to `path` when the process hits an
/// access violation or stack overflow.
pub fn install(path: PathBuf) {
    if LOG.set(path).is_ok() {
        unsafe {
            AddVectoredExceptionHandler(1, Some(handler));
        }
    }
}

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let record = unsafe { &*(*info).ExceptionRecord };
    let code = record.ExceptionCode.0 as u32;
    if (code == ACCESS_VIOLATION || code == STACK_OVERFLOW) && !WRITING.swap(true, Ordering::SeqCst) {
        if let Some(path) = LOG.get() {
            let thread = std::thread::current().name().map(str::to_string).unwrap_or_else(|| "unnamed".into());
            let (y, mo, d, h, mi, s) = crate::local_time();
            let trace = if code == STACK_OVERFLOW {
                String::from("(no backtrace for a stack overflow)")
            } else {
                std::backtrace::Backtrace::force_capture().to_string()
            };
            let text = format!(
                "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} exception {code:#010x} at {:?} on thread {thread}\n{trace}\n\n",
                record.ExceptionAddress
            );
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = f.write_all(text.as_bytes());
            }
        }
        WRITING.store(false, Ordering::SeqCst);
    }
    0 // keep searching: the process still ends as it would have
}
