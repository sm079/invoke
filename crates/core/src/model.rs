//! The validated home folder. Built by `load`, read by everything else.

use indexmap::IndexMap;
use serde::Deserialize;
use std::path::{Path, PathBuf};

use crate::params::Param;
use crate::template::Template;
use crate::tools::{Lock, Tool};

/// Names reserved for built-in commands.
pub const BUILTINS: &[(&str, &str)] = &[
    ("invoke.config", "Open the Invoke home folder"),
    ("invoke.reload", "Reload commands and tools"),
    ("invoke.jobs", "Running and recent jobs"),
    ("invoke.logs", "Open the job log folder"),
    ("invoke.quit", "Quit Invoke"),
    ("invoke.set", "Change a setting: translucency, theme, which shortcuts are on"),
    ("window.topmost", "Toggle always-on-top for the active window"),
    ("window.opacity", "Change the active window's opacity"),
    ("mouse.right-click", "Alt+click as right-click (hotkey only)"),
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Dark, Theme::Light];

    pub fn name(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Job,
    Terminal,
    Detached,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Job => "job",
            Mode::Terminal => "terminal",
            Mode::Detached => "detached",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Home {
    pub root: PathBuf,
    pub hotkey: String,
    pub theme: Theme,
    pub vars: IndexMap<String, String>,
    pub env_remove: Vec<String>,
    pub script_ps1: String,
    pub script_py: String,
    pub hotkeys: Vec<(String, String)>,
    /// Frosted glass: palette and notices blur what's behind them.
    pub translucent: bool,
    /// `[shortcuts] enabled`: false switches off every `[hotkeys]` entry.
    pub shortcuts_on: bool,
    /// `[shortcuts] off`: hotkey targets that are switched off, lowercase.
    pub shortcuts_off: Vec<String>,
    pub entries: Vec<Entry>,
    pub tools: IndexMap<String, Tool>,
    pub lock: Lock,
}

impl Home {
    pub fn empty(root: &Path) -> Home {
        Home {
            root: root.to_path_buf(),
            hotkey: "Alt+C".into(),
            theme: Theme::System,
            vars: IndexMap::new(),
            env_remove: Vec::new(),
            script_ps1: "pwsh".into(),
            script_py: "uv".into(),
            hotkeys: Vec::new(),
            translucent: false,
            shortcuts_on: true,
            shortcuts_off: Vec::new(),
            entries: Vec::new(),
            tools: IndexMap::new(),
            lock: Lock::default(),
        }
    }

    /// Whether a `[hotkeys]` entry running `input` is switched on. Shortcuts
    /// that change settings ignore the master switch, so a key can turn the
    /// rest back on.
    pub fn shortcut_on(&self, input: &str) -> bool {
        let target = crate::settings::target_of(input);
        if self.shortcuts_off.contains(&target) {
            return false;
        }
        self.shortcuts_on || target == "invoke.set"
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// `home\.state`: history, logs, download archives.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join(".state")
    }

    /// `home\.cache`: downloaded tools.
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(".cache")
    }

    /// `home\.bin`: terminal shims.
    pub fn bin_dir(&self) -> PathBuf {
        self.root.join(".bin")
    }

    /// Where commands run when they have no folder of their own.
    pub fn default_dir(&self) -> PathBuf {
        if let Some(d) = self.vars.get("default_dir") {
            return PathBuf::from(d);
        }
        crate::paths::user_profile().map(|p| p.join("Documents")).unwrap_or_else(|| PathBuf::from("."))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Alias,
    Command,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub title: String,
    pub group: String,
    pub help: Option<String>,
    pub kind: EntryKind,
    /// Manifest file and the line the entry starts on.
    pub file: PathBuf,
    pub line: usize,
    /// Folder of the manifest; scripts are looked up here.
    pub dir: PathBuf,
    pub needs_here: bool,
    pub accepts: Vec<Recognizer>,
    pub params: Vec<Param>,
    pub steps: Vec<StepDef>,
    pub done: Option<DoneDef>,
    pub examples: Vec<Example>,
}

impl Entry {
    pub fn usage(&self) -> String {
        crate::params::usage(&self.name, &self.params)
    }

    /// For aliases: the raw target, for showing in results.
    pub fn alias_target(&self) -> Option<&Template> {
        match (self.kind, self.steps.first()) {
            (EntryKind::Alias, Some(StepDef::Open { target, .. })) => Some(target),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum StepDef {
    Run { tool: String, args: Vec<ArgDef>, cwd: Option<Template>, env: Vec<(String, ArgDef)>, mode: Mode },
    Script { file: PathBuf, cwd: Option<Template>, env: Vec<(String, ArgDef)>, mode: Mode },
    Open { target: Template, verb: Option<String> },
    Mkdir(Template),
    Write { path: Template, text: Template, append: bool },
    Let(Vec<(String, Template)>),
    Copy(Template),
    Confirm(Template),
}

#[derive(Debug, Clone)]
pub enum ArgDef {
    One(Template),
    If { cond: String, then: Vec<Template> },
}

#[derive(Debug, Clone)]
pub struct DoneDef {
    pub notice: Option<Template>,
    pub action: Option<(String, Template)>,
}

#[derive(Debug, Clone)]
pub struct Example {
    pub input: String,
    pub expect: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recognizer {
    UrlHost(String),
    AnyUrl,
    Dir,
    Ext(Vec<String>),
}

impl Recognizer {
    pub fn parse(s: &str) -> Result<Recognizer, String> {
        if let Some(host) = s.strip_prefix("url:") {
            let host = host.trim().to_ascii_lowercase();
            return Ok(if host == "*" { Recognizer::AnyUrl } else { Recognizer::UrlHost(host) });
        }
        if let Some(p) = s.strip_prefix("path:") {
            let p = p.trim();
            if p == "dir" {
                return Ok(Recognizer::Dir);
            }
            let exts: Vec<String> =
                p.split(',').map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect();
            if !exts.is_empty() {
                return Ok(Recognizer::Ext(exts));
            }
        }
        Err(format!("“{s}” isn't a pattern. Use url:<host>, url:*, path:dir or path:.ext"))
    }

    pub fn matches(&self, token: &str) -> bool {
        match self {
            Recognizer::AnyUrl => crate::text::looks_like_url(token),
            Recognizer::UrlHost(host) => {
                crate::text::url_host(token).map(|h| h == *host || h.ends_with(&format!(".{host}"))).unwrap_or(false)
            }
            Recognizer::Dir => Path::new(&crate::paths::expand_tilde(token)).is_dir(),
            Recognizer::Ext(exts) => {
                let p = PathBuf::from(crate::paths::expand_tilde(token));
                p.is_file() && p.extension().map(|e| exts.iter().any(|x| e.to_string_lossy().eq_ignore_ascii_case(x))).unwrap_or(false)
            }
        }
    }
}
