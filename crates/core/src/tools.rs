//! Tool manifests (`tools\*.toml`), the lock file and resolving a tool to a
//! program on disk. Downloading lives in the `invoke-tools` crate.

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::model::ArgDef;

#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub file: PathBuf,
    /// File name, a path, or for archives a glob inside the download (`*\bin\ffmpeg.exe`).
    pub exe: String,
    pub source: Source,
    pub update: UpdatePolicy,
    pub needs: Vec<String>,
    pub args: Vec<ArgDef>,
    pub env: Vec<(String, ArgDef)>,
    pub progress: Option<Regex>,
    pub count: Option<Regex>,
    pub parallel: Option<u32>,
    pub version_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    System,
    /// `tag` (a glob) limits which releases count, e.g. `autobuild-*` to skip
    /// a rolling release whose files change under the same tag.
    GitHub {
        repo: String,
        asset: String,
        tag: Option<String>,
    },
    Url {
        url: String,
        sha256: String,
    },
}

impl Source {
    pub fn managed(&self) -> bool {
        !matches!(self, Source::System)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatePolicy {
    #[default]
    Manual,
    Weekly,
    Monthly,
}

impl UpdatePolicy {
    pub fn days(self) -> Option<u64> {
        match self {
            UpdatePolicy::Manual => None,
            UpdatePolicy::Weekly => Some(7),
            UpdatePolicy::Monthly => Some(30),
        }
    }
}

/// `tools.lock`: exact versions of downloaded tools.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lock {
    #[serde(flatten)]
    pub tools: IndexMap<String, LockEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockEntry {
    pub version: String,
    pub asset: String,
    pub sha256: String,
    /// Path of the program inside the version folder.
    pub exe: String,
    /// What `invoke tools rollback` goes back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<LockEntry>>,
    /// Unix time of the last update check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<u64>,
}

impl Lock {
    pub fn read(path: &Path) -> Result<Lock, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| e.message().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Lock::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut text = String::from("# Exact versions of downloaded tools. Written by `invoke tools`; edit with care.\n\n");
        text.push_str(&toml::to_string(self).map_err(std::io::Error::other)?);
        std::fs::write(path, text)
    }
}

/// Folder holding one downloaded version of a tool.
pub fn version_dir(home_root: &Path, tool: &str, version: &str) -> PathBuf {
    home_root.join(".cache").join("tools").join(tool).join(version)
}

/// Find the program for a tool. `Err` explains what's missing.
pub fn resolve(tool: &Tool, lock: &Lock, home_root: &Path, vars: &IndexMap<String, String>) -> Result<PathBuf, String> {
    match &tool.source {
        Source::System => {
            let exe = expand_simple(&tool.exe, home_root, vars);
            if exe.contains('\\') || exe.contains('/') {
                let p = PathBuf::from(&exe);
                if p.is_file() { Ok(p) } else { Err(format!("{} isn't at {}", tool.name, exe)) }
            } else {
                which::which(&exe).map_err(|_| format!("{exe} isn't installed or isn't on PATH"))
            }
        }
        Source::GitHub { .. } | Source::Url { .. } => {
            let Some(entry) = lock.tools.get(&tool.name) else {
                return Err(format!("{} isn't downloaded yet. Run “invoke tools sync”.", tool.name));
            };
            let p = version_dir(home_root, &tool.name, &entry.version).join(&entry.exe);
            if p.is_file() {
                Ok(p)
            } else {
                Err(format!("{} {} is in tools.lock but not downloaded. Run “invoke tools sync”.", tool.name, entry.version))
            }
        }
    }
}

/// Expand `{home}`, `{vars.x}`, `{env.X}` and `~` in a tool's exe path.
fn expand_simple(s: &str, home_root: &Path, vars: &IndexMap<String, String>) -> String {
    let mut out = s.replace("{home}", &home_root.to_string_lossy());
    for (k, v) in vars {
        out = out.replace(&format!("{{vars.{k}}}"), v);
    }
    while let Some(start) = out.find("{env.") {
        let Some(len) = out[start..].find('}') else { break };
        let name = out[start + 5..start + len].to_string();
        let value = std::env::var(&name).unwrap_or_default();
        out.replace_range(start..start + len + 1, &value);
    }
    crate::paths::expand_tilde(&out)
}

/// Resolve a program for running scripts: a declared tool if there is one,
/// otherwise the name on PATH, with Windows PowerShell as the last resort
/// for `.ps1` files.
pub fn resolve_runtime(
    name: &str,
    tools: &IndexMap<String, Tool>,
    lock: &Lock,
    home_root: &Path,
    vars: &IndexMap<String, String>,
) -> Result<PathBuf, String> {
    if let Some(t) = tools.get(name) {
        let found = resolve(t, lock, home_root, vars);
        if found.is_err()
            && name == "pwsh"
            && let Ok(p) = which::which("powershell")
        {
            return Ok(p);
        }
        return found;
    }
    which::which(name)
        .or_else(|e| if name == "pwsh" { which::which("powershell") } else { Err(e) })
        .map_err(|_| format!("{name} isn't installed or isn't on PATH"))
}
