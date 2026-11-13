//! Running something in Windows Terminal (or a console window).
//!
//! The tab runs a generated PowerShell wrapper that sets the environment
//! and folder itself, because Windows Terminal may hand a new tab to an
//! already-running terminal process whose environment isn't ours. The
//! wrapper uses `-NoExit`, so the tab stays open after the program ends.

use base64::Engine;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use invoke_core::text::{ps_quote, quote_arg};
use invoke_win::launch::CREATE_NEW_CONSOLE;

/// PowerShell 7 if it's installed (it passes arguments to programs
/// correctly), else Windows PowerShell.
pub fn shell_program() -> PathBuf {
    which::which("pwsh").or_else(|_| which::which("powershell")).unwrap_or_else(|_| PathBuf::from("powershell.exe"))
}

/// Base64 of the UTF-16LE text, as `-EncodedCommand` expects.
pub fn encode(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn wrapper(
    program: Option<(&Path, &[String])>,
    script: Option<&str>,
    cwd: &Path,
    env: &[(String, String)],
    env_remove: &[String],
    path_prepend: &[PathBuf],
) -> String {
    let mut s = String::new();
    for k in env_remove {
        s.push_str(&format!("[Environment]::SetEnvironmentVariable({}, $null, 'Process')\n", ps_quote(k)));
    }
    for (k, v) in env {
        s.push_str(&format!("[Environment]::SetEnvironmentVariable({}, {}, 'Process')\n", ps_quote(k), ps_quote(v)));
    }
    if !path_prepend.is_empty() {
        let joined: Vec<String> = path_prepend.iter().map(|p| p.to_string_lossy().to_string()).collect();
        s.push_str(&format!("$env:PATH = {} + ';' + $env:PATH\n", ps_quote(&joined.join(";"))));
    }
    s.push_str(&format!("Set-Location -LiteralPath {}\n", ps_quote(&cwd.to_string_lossy())));
    if let Some((exe, args)) = program {
        s.push('&');
        s.push(' ');
        s.push_str(&ps_quote(&exe.to_string_lossy()));
        for a in args {
            s.push(' ');
            s.push_str(&ps_quote(a));
        }
        s.push('\n');
    }
    if let Some(script) = script {
        s.push_str(script);
        s.push('\n');
    }
    s
}

pub fn launch_terminal(
    program: Option<(&Path, &[String])>,
    script: Option<&str>,
    cwd: &Path,
    env: &[(String, String)],
    env_remove: &[String],
    path_prepend: &[PathBuf],
    data_dir: &Path,
) -> Result<(), String> {
    let shell = shell_program();
    let body = wrapper(program, script, cwd, env, env_remove, path_prepend);
    let encoded = encode(&body);
    // Command lines are limited to 32,767 characters; long scripts go
    // through a file instead.
    let shell_args = if encoded.len() < 24_000 {
        format!("-NoLogo -NoProfile -NoExit -ExecutionPolicy Bypass -EncodedCommand {encoded}")
    } else {
        let dir = data_dir.join("tmp");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(format!(
            "terminal-{}-{}.ps1",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
        ));
        // UTF-8 with a byte-order mark, so Windows PowerShell reads it correctly.
        std::fs::write(&file, format!("\u{feff}{body}")).map_err(|e| e.to_string())?;
        format!("-NoLogo -NoProfile -NoExit -ExecutionPolicy Bypass -File {}", quote_arg(&file.to_string_lossy()))
    };

    if let Ok(wt) = which::which("wt") {
        // Windows Terminal splits its command line on ";" unless escaped.
        let dir = quote_arg(&cwd.to_string_lossy()).replace(';', "\\;");
        Command::new(wt)
            .raw_arg(format!("-d {dir} {} {shell_args}", quote_arg(&shell.to_string_lossy())))
            .current_dir(cwd)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start Windows Terminal: {e}"))
    } else {
        Command::new(&shell)
            .raw_arg(shell_args)
            .current_dir(cwd)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start PowerShell: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_powershell() {
        assert_eq!(encode("echo hi"), "ZQBjAGgAbwAgAGgAaQA=");
    }

    #[test]
    fn wrapper_quotes_everything() {
        let w = wrapper(
            Some((Path::new("C:\\Tools\\claude.cmd"), &["it's".to_string(), "a b".to_string()])),
            None,
            Path::new("D:\\Repos\\x"),
            &[("INVOKE_HERE".into(), "D:\\x".into())],
            &["SECRET_VAR".into()],
            &[],
        );
        assert!(w.contains("SetEnvironmentVariable('SECRET_VAR', $null, 'Process')"));
        assert!(w.contains("Set-Location -LiteralPath 'D:\\Repos\\x'"));
        assert!(w.contains("& 'C:\\Tools\\claude.cmd' 'it''s' 'a b'"));
    }
}
