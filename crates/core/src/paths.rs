//! Locating the home folder and expanding `~`.

use std::path::{Path, PathBuf};

/// The user's profile folder (`%USERPROFILE%`).
pub fn user_profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// Expand a leading `~` to the user's profile folder.
pub fn expand_tilde(s: &str) -> String {
    let Some(profile) = user_profile() else { return s.to_string() };
    let profile = profile.to_string_lossy();
    if s == "~" {
        profile.to_string()
    } else if let Some(rest) = s.strip_prefix("~\\").or_else(|| s.strip_prefix("~/")) {
        format!("{profile}\\{rest}")
    } else {
        s.to_string()
    }
}

/// Replace a leading profile folder with `~` for display.
pub fn tilde(s: &str) -> String {
    let Some(profile) = user_profile() else { return s.to_string() };
    let profile = profile.to_string_lossy();
    if s.len() >= profile.len()
        && s.is_char_boundary(profile.len())
        && s[..profile.len()].eq_ignore_ascii_case(&profile)
    {
        let rest = &s[profile.len()..];
        if rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    s.to_string()
}

fn looks_like_home(dir: &Path) -> bool {
    dir.join("invoke.toml").is_file() || dir.join("aliases.toml").is_file() || dir.join("commands").is_dir()
}

/// Where the home folder is, in order of preference:
/// 1. `INVOKE_HOME`
/// 2. a `home` folder next to the executable, or one or two levels up
///    (covers `target\debug\` and `target\release\` inside the repository)
/// 3. `%APPDATA%\Invoke`
pub fn find_home() -> PathBuf {
    if let Some(env) = std::env::var_os("INVOKE_HOME") {
        return PathBuf::from(env);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..4 {
            let Some(d) = dir else { break };
            let candidate = d.join("home");
            if looks_like_home(&candidate) {
                return candidate;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join("Invoke"))
        .unwrap_or_else(|| PathBuf::from("home"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_round_trip() {
        let Some(profile) = user_profile() else { return };
        let p = profile.join("Music");
        let shown = tilde(&p.to_string_lossy());
        assert_eq!(shown, "~\\Music");
        assert_eq!(expand_tilde(&shown), p.to_string_lossy());
    }
}
