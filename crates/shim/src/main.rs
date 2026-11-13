//! Terminal shim. `invoke shims` copies this program into `home\.bin` once
//! per command (`fetch.exe`, `dl.exe`, …). It reads its own file name and
//! hands the raw command line to `invoke run`, so typing `fetch alice` in
//! any terminal runs the same definition the palette uses.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCommandLineW() -> *const u16;
    fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
}

/// Everything after the program name, exactly as typed.
fn raw_args() -> String {
    let line = unsafe {
        let p = GetCommandLineW();
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    };
    let rest = if let Some(after) = line.strip_prefix('"') {
        after.split_once('"').map(|(_, r)| r).unwrap_or("")
    } else {
        line.split_once(char::is_whitespace).map(|(_, r)| r).unwrap_or("")
    };
    rest.trim_start().to_string()
}

fn main() -> ExitCode {
    let exe = std::env::current_exe().unwrap_or_default();
    let name = exe.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let bin = exe.parent().map(PathBuf::from).unwrap_or_default();
    let home = bin.parent().map(PathBuf::from).unwrap_or_default();
    let invoke = std::fs::read_to_string(bin.join("invoke.path"))
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_else(|_| PathBuf::from("invoke.exe"));

    // Ctrl+C goes to the command we start; the shim just waits for it.
    unsafe {
        SetConsoleCtrlHandler(None, 1);
    }
    let input = format!("{name} {}", raw_args());
    let status = Command::new(&invoke).arg("shim-run").env("INVOKE_HOME", &home).env("INVOKE_SHIM_INPUT", input.trim_end()).status();
    match status {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("{name}: couldn't start {}: {e}. Run “invoke shims” again.", invoke.display());
            ExitCode::from(1)
        }
    }
}
