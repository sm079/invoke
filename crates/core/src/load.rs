//! Loading and validating the home folder.
//!
//! Every file is checked: unknown keys, unknown tools, undefined
//! placeholders, duplicate names. Problems come back as diagnostics with a
//! file and line; broken files are skipped so the rest still loads.

use indexmap::IndexMap;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use toml::Spanned;

use crate::diag::{Diagnostic, humanize_toml_error, line_hint, line_of};
use crate::model::*;
use crate::params::{Param, ParamKind, Value};
use crate::paths::expand_tilde;
use crate::template::Template;
use crate::tools::{Lock, Source, Tool, UpdatePolicy};

pub struct LoadResult {
    pub home: Home,
    pub diagnostics: Vec<Diagnostic>,
}

impl LoadResult {
    pub fn ok(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

// ---------------------------------------------------------------- raw files

fn default_hotkey() -> String {
    "Alt+C".into()
}
fn default_ps1() -> String {
    "pwsh".into()
}
fn default_py() -> String {
    "uv".into()
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SettingsRaw {
    #[serde(default)]
    palette: PaletteRaw,
    #[serde(default)]
    vars: IndexMap<String, String>,
    #[serde(default)]
    env: EnvRaw,
    #[serde(default)]
    scripts: ScriptsRaw,
    #[serde(default)]
    hotkeys: IndexMap<String, String>,
    #[serde(default)]
    shortcuts: ShortcutsRaw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaletteRaw {
    #[serde(default = "default_hotkey")]
    hotkey: String,
    #[serde(default)]
    theme: Theme,
    #[serde(default)]
    translucent: bool,
}

impl Default for PaletteRaw {
    fn default() -> Self {
        PaletteRaw { hotkey: default_hotkey(), theme: Theme::System, translucent: false }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShortcutsRaw {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    off: Vec<String>,
}

impl Default for ShortcutsRaw {
    fn default() -> Self {
        ShortcutsRaw { enabled: true, off: Vec::new() }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct EnvRaw {
    #[serde(default)]
    remove: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptsRaw {
    #[serde(default = "default_ps1")]
    ps1: String,
    #[serde(default = "default_py")]
    py: String,
}

impl Default for ScriptsRaw {
    fn default() -> Self {
        ScriptsRaw { ps1: default_ps1(), py: default_py() }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AliasRaw {
    open: String,
    title: Option<String>,
    verb: Option<String>,
    group: Option<String>,
    help: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandRaw {
    name: Option<String>,
    title: Option<String>,
    group: Option<String>,
    help: Option<String>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    accepts: Vec<String>,
    #[serde(default)]
    params: IndexMap<String, ParamRaw>,
    #[serde(default)]
    step: Vec<Spanned<StepRaw>>,
    done: Option<DoneRaw>,
    #[serde(default)]
    example: Vec<Spanned<ExampleRaw>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamRaw {
    kind: ParamKind,
    #[serde(default)]
    many: bool,
    default: Option<toml::Value>,
    #[serde(default)]
    optional: bool,
    help: Option<String>,
    #[serde(default)]
    named: bool,
    short: Option<String>,
    expand: Option<String>,
    values: Option<Vec<String>>,
    #[serde(default)]
    exists: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepRaw {
    run: Option<String>,
    script: Option<String>,
    open: Option<String>,
    mkdir: Option<String>,
    write: Option<String>,
    #[serde(rename = "let")]
    let_: Option<IndexMap<String, String>>,
    copy: Option<String>,
    confirm: Option<String>,
    #[serde(default)]
    args: Vec<ArgRaw>,
    cwd: Option<String>,
    #[serde(default)]
    env: IndexMap<String, String>,
    mode: Option<Mode>,
    verb: Option<String>,
    text: Option<String>,
    #[serde(default)]
    append: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArgRaw {
    Text(String),
    Cond(CondRaw),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CondRaw {
    #[serde(rename = "if")]
    if_: String,
    then: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoneRaw {
    notice: Option<String>,
    action: Option<ActionRaw>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRaw {
    title: String,
    open: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExampleRaw {
    input: String,
    expect: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolRaw {
    exe: String,
    #[serde(default)]
    source: SourceRaw,
    update: Option<UpdatePolicy>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    args: Vec<ArgRaw>,
    #[serde(default)]
    env: IndexMap<String, String>,
    progress: Option<String>,
    count: Option<String>,
    parallel: Option<u32>,
    version_args: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SourceRaw {
    Name(String),
    GitHub {
        github: String,
        asset: String,
        #[serde(default)]
        tag: Option<String>,
    },
    Url {
        url: String,
        sha256: String,
    },
}

impl Default for SourceRaw {
    fn default() -> Self {
        SourceRaw::Name("system".into())
    }
}

// ------------------------------------------------------------------ helpers

fn read(path: &Path, diags: &mut Vec<Diagnostic>) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Some(t.trim_start_matches('\u{feff}').to_string()),
        Err(e) => {
            diags.push(Diagnostic::new(path, None, format!("Can't read this file: {e}")));
            None
        }
    }
}

fn parse<T: DeserializeOwned>(path: &Path, text: &str, diags: &mut Vec<Diagnostic>) -> Option<T> {
    match toml::from_str::<T>(text) {
        Ok(v) => Some(v),
        Err(e) => {
            let line = e.span().map(|s| line_of(text, s.start));
            diags.push(Diagnostic::new(path, line, humanize_toml_error(e.message())));
            None
        }
    }
}

fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("A name can't be empty.".into());
    }
    if name.chars().any(char::is_whitespace) {
        return Err(format!("“{name}” has a space in it; names are one word."));
    }
    if name.starts_with('>') {
        return Err(format!("“{name}”: names can't start with “>”, which runs PowerShell."));
    }
    if is_builtin(name) {
        return Err(format!("“{name}” is a built-in command."));
    }
    Ok(())
}

/// Names a template may refer to.
struct Scope<'a> {
    vars: &'a IndexMap<String, String>,
    locals: Vec<String>,
    allow_secret: bool,
    allow_context: bool,
}

const CONTEXT_ROOTS: &[&str] = &["here", "selection", "clipboard", "input"];

impl Scope<'_> {
    fn check(&self, t: &Template) -> Result<(), String> {
        for ph in t.placeholders() {
            let root = ph.root();
            let ok = match root {
                "vars" => {
                    if ph.path.len() != 2 || !self.vars.contains_key(&ph.path[1]) {
                        let name = ph.path.get(1).cloned().unwrap_or_default();
                        let hint = suggest(&name, self.vars.keys().map(String::as_str));
                        return Err(format!("“{{{}}}”: there's no var called “{name}” in invoke.toml.{hint}", ph.display()));
                    }
                    true
                }
                "env" => ph.path.len() == 2,
                "secret" => {
                    if !self.allow_secret {
                        return Err(format!("“{{{}}}”: secrets can only be used in args and env.", ph.display()));
                    }
                    ph.path.len() == 2
                }
                "home" | "data" => ph.path.len() == 1,
                r if CONTEXT_ROOTS.contains(&r) => ph.path.len() == 1 && self.allow_context,
                name => ph.path.len() == 1 && self.locals.iter().any(|l| l == name),
            };
            if !ok {
                let mut known: Vec<&str> = self.locals.iter().map(String::as_str).collect();
                known.extend(["vars", "env", "home", "data"]);
                if self.allow_context {
                    known.extend(CONTEXT_ROOTS);
                }
                let hint = suggest(root, known.into_iter());
                return Err(format!("“{{{}}}” isn't defined here.{hint}", ph.display()));
            }
        }
        Ok(())
    }

    fn template(&self, source: &str) -> Result<Template, String> {
        let t = Template::parse(source)?;
        self.check(&t)?;
        Ok(t)
    }

    fn arg(&self, raw: ArgRaw) -> Result<ArgDef, String> {
        match raw {
            ArgRaw::Text(s) => Ok(ArgDef::One(self.template(&s)?)),
            ArgRaw::Cond(c) => {
                if !self.locals.contains(&c.if_) {
                    let hint = suggest(&c.if_, self.locals.iter().map(String::as_str));
                    return Err(format!("“if = \"{}\"”: no parameter called “{}”.{hint}", c.if_, c.if_));
                }
                let then = c.then.iter().map(|s| self.template(s)).collect::<Result<Vec<_>, _>>()?;
                Ok(ArgDef::If { cond: c.if_, then })
            }
        }
    }
}

fn suggest<'a>(name: &str, options: impl Iterator<Item = &'a str>) -> String {
    options
        .map(|o| (strsim::damerau_levenshtein(name, o), o))
        .filter(|(d, _)| *d <= 2)
        .min()
        .map(|(_, o)| format!(" Did you mean “{o}”?"))
        .unwrap_or_default()
}

/// Render a template that may only use `{env.X}`, `{home}` and earlier vars.
fn render_static(t: &Template, root: &Path, vars: &IndexMap<String, String>) -> String {
    let mut out = String::new();
    for part in &t.parts {
        match part {
            crate::template::Part::Lit(s) => out.push_str(s),
            crate::template::Part::Var(ph) => {
                let v = match ph.root() {
                    "home" => root.to_string_lossy().to_string(),
                    "data" => root.join(".state").to_string_lossy().to_string(),
                    "env" => std::env::var(&ph.path[1]).unwrap_or_default(),
                    "vars" => vars.get(&ph.path[1]).cloned().unwrap_or_default(),
                    _ => String::new(),
                };
                out.push_str(&crate::template::apply_filters(Value::Str(v), &ph.filters).as_text());
                if ph.makes_unique() {
                    out = crate::text::unique_path(&expand_tilde(&out));
                }
            }
        }
    }
    out
}

fn group_label(parts: &[String]) -> String {
    if parts.is_empty() {
        return "Commands".into();
    }
    parts
        .iter()
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

// --------------------------------------------------------------------- load

pub fn load(root: &Path) -> LoadResult {
    let mut diags = Vec::new();
    let mut home = Home::empty(root);
    load_settings(root, &mut home, &mut diags);
    load_tools(root, &mut home, &mut diags);
    match Lock::read(&root.join("tools.lock")) {
        Ok(lock) => home.lock = lock,
        Err(e) => diags.push(Diagnostic::new(root.join("tools.lock"), None, humanize_toml_error(&e))),
    }
    load_aliases(root, &mut home, &mut diags);
    let commands = root.join("commands");
    if commands.is_dir() {
        walk_commands(&commands, &[], &mut home, &mut diags);
    }
    check_duplicates(&home, &mut diags);
    LoadResult { home, diagnostics: diags }
}

fn load_settings(root: &Path, home: &mut Home, diags: &mut Vec<Diagnostic>) {
    let path = root.join("invoke.toml");
    if !path.is_file() {
        return;
    }
    let Some(text) = read(&path, diags) else { return };
    let Some(raw) = parse::<SettingsRaw>(&path, &text, diags) else { return };
    home.hotkey = raw.palette.hotkey;
    home.theme = raw.palette.theme;
    home.env_remove = raw.env.remove;
    home.script_ps1 = raw.scripts.ps1;
    home.script_py = raw.scripts.py;
    home.hotkeys = raw.hotkeys.into_iter().collect();
    home.translucent = raw.palette.translucent;
    home.shortcuts_on = raw.shortcuts.enabled;
    home.shortcuts_off = raw.shortcuts.off.iter().map(|s| s.trim().to_lowercase()).collect();

    let mut vars = IndexMap::new();
    for (k, v) in raw.vars {
        let line = line_hint(&text, &format!("{k} ")).or_else(|| line_hint(&text, &format!("{k}=")));
        let scope = Scope { vars: &vars, locals: Vec::new(), allow_secret: false, allow_context: false };
        match scope.template(&v) {
            Ok(t) if t.placeholders().any(|p| p.takes_latest()) => diags.push(Diagnostic::new(
                &path,
                line,
                "“latest” can't be used in [vars]: it would be read once, at load. Use it in a step.",
            )),
            Ok(t) => {
                let rendered = expand_tilde(&render_static(&t, root, &vars));
                vars.insert(k, rendered);
            }
            Err(e) => diags.push(Diagnostic::new(&path, line, e)),
        }
    }
    home.vars = vars;
}

fn load_tools(root: &Path, home: &mut Home, diags: &mut Vec<Diagnostic>) {
    let dir = root.join("tools");
    let Ok(read_dir) = std::fs::read_dir(&dir) else { return };
    let mut files: Vec<PathBuf> = read_dir
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml")))
        .collect();
    files.sort();

    let mut needs: Vec<(String, PathBuf, String)> = Vec::new();
    for path in files {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let Some(text) = read(&path, diags) else { continue };
        let Some(raw) = parse::<ToolRaw>(&path, &text, diags) else { continue };
        let err = |line: Option<usize>, m: String| Diagnostic::new(&path, line, m);

        let source = match raw.source {
            SourceRaw::Name(s) if s == "system" => Source::System,
            SourceRaw::Name(s) => {
                diags.push(err(line_hint(&text, "source"), format!("source = \"{s}\": use \"system\", {{ github = \"owner/repo\", asset = \"…\" }} or {{ url = \"…\", sha256 = \"…\" }}.")));
                continue;
            }
            SourceRaw::GitHub { github, asset, tag } => {
                if !github.contains('/') {
                    diags.push(err(line_hint(&text, "github"), format!("github = \"{github}\" should be \"owner/repo\".")));
                    continue;
                }
                Source::GitHub { repo: github, asset, tag }
            }
            SourceRaw::Url { url, sha256 } => Source::Url { url, sha256 },
        };

        let scope = Scope { vars: &home.vars, locals: Vec::new(), allow_secret: true, allow_context: false };
        let mut args = Vec::new();
        let mut ok = true;
        for a in raw.args {
            match scope.arg(a) {
                Ok(a) => args.push(a),
                Err(e) => {
                    diags.push(err(line_hint(&text, "args"), e));
                    ok = false;
                }
            }
        }
        let mut env = Vec::new();
        for (k, v) in raw.env {
            match scope.template(&v) {
                Ok(t) => env.push((k, ArgDef::One(t))),
                Err(e) => {
                    diags.push(err(line_hint(&text, &k), e));
                    ok = false;
                }
            }
        }
        let progress = match raw.progress.as_deref().map(regex::Regex::new) {
            None => None,
            Some(Ok(r)) => {
                let names: Vec<&str> = r.capture_names().flatten().collect();
                if !names.contains(&"pct") && !(names.contains(&"done") && names.contains(&"total")) {
                    diags.push(err(
                        line_hint(&text, "progress"),
                        "progress needs a (?<pct>…) group, or (?<done>…) and (?<total>…) groups.".into(),
                    ));
                    ok = false;
                }
                Some(r)
            }
            Some(Err(e)) => {
                diags.push(err(line_hint(&text, "progress"), format!("progress isn't a valid regex: {e}")));
                ok = false;
                None
            }
        };
        let count = match raw.count.as_deref().map(regex::Regex::new) {
            None => None,
            Some(Ok(r)) => Some(r),
            Some(Err(e)) => {
                diags.push(err(line_hint(&text, "count"), format!("count isn't a valid regex: {e}")));
                ok = false;
                None
            }
        };
        if raw.parallel == Some(0) {
            diags.push(err(line_hint(&text, "parallel"), "parallel must be at least 1.".into()));
            ok = false;
        }
        if !ok {
            continue;
        }
        for n in &raw.needs {
            needs.push((name.clone(), path.clone(), n.clone()));
        }
        home.tools.insert(
            name.clone(),
            Tool {
                name,
                file: path.clone(),
                exe: raw.exe,
                source,
                update: raw.update.unwrap_or_default(),
                needs: raw.needs,
                args,
                env,
                progress,
                count,
                parallel: raw.parallel,
                version_args: raw.version_args.unwrap_or_else(|| vec!["--version".into()]),
            },
        );
    }
    for (tool, path, need) in needs {
        if !home.tools.contains_key(&need) {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            diags.push(Diagnostic::new(
                &path,
                line_hint(&text, "needs"),
                format!("{tool} needs “{need}”, but there's no tools\\{need}.toml."),
            ));
        }
    }
}

fn load_aliases(root: &Path, home: &mut Home, diags: &mut Vec<Diagnostic>) {
    let path = root.join("aliases.toml");
    if !path.is_file() {
        return;
    }
    let Some(text) = read(&path, diags) else { return };
    let Some(map) = parse::<IndexMap<String, Spanned<toml::Value>>>(&path, &text, diags) else { return };
    for (name, value) in map {
        let line = line_of(&text, value.span().start);
        let err = |m: String| Diagnostic::new(&path, Some(line), m);
        if let Err(e) = valid_name(&name) {
            diags.push(err(e));
            continue;
        }
        let raw = match value.into_inner() {
            toml::Value::String(open) => AliasRaw { open, title: None, verb: None, group: None, help: None },
            toml::Value::Table(t) => match toml::Value::Table(t).try_into::<AliasRaw>() {
                Ok(a) => a,
                Err(e) => {
                    diags.push(err(humanize_toml_error(e.message())));
                    continue;
                }
            },
            _ => {
                diags.push(err(format!("{name}: an alias is a target string, or a table with open = \"…\".")));
                continue;
            }
        };
        let scope = Scope { vars: &home.vars, locals: Vec::new(), allow_secret: false, allow_context: true };
        let target = match scope.template(&raw.open) {
            Ok(t) => t,
            Err(e) => {
                diags.push(err(e));
                continue;
            }
        };
        let title = raw.title.unwrap_or_else(|| default_title(&render_static(&target, root, &home.vars)));
        let needs_here = target.placeholders().any(|p| p.root() == "here");
        home.entries.push(Entry {
            name,
            title,
            group: raw.group.unwrap_or_else(|| "Aliases".into()),
            help: raw.help,
            kind: EntryKind::Alias,
            file: path.clone(),
            line,
            dir: root.to_path_buf(),
            needs_here,
            accepts: Vec::new(),
            params: Vec::new(),
            steps: vec![StepDef::Open { target, verb: raw.verb }],
            done: None,
            examples: Vec::new(),
        });
    }
}

/// A readable title from a target: the folder or file name, or a URL's host.
fn default_title(target: &str) -> String {
    let target = expand_tilde(target);
    if let Some(host) = crate::text::url_host(&target) {
        return host;
    }
    Path::new(target.trim_end_matches(['\\', '/']))
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(target)
}

fn walk_commands(dir: &Path, group: &[String], home: &mut Home, diags: &mut Vec<Diagnostic>) {
    let Ok(read_dir) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = read_dir.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let file_name = path.file_name().unwrap().to_string_lossy().to_string();
        if file_name.starts_with('.') || file_name.starts_with('_') {
            continue;
        }
        if path.is_dir() {
            let manifest = path.join("command.toml");
            if manifest.is_file() {
                load_command(&manifest, &file_name, group, &path, home, diags);
            } else {
                let mut g = group.to_vec();
                g.push(file_name);
                walk_commands(&path, &g, home, diags);
            }
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml")) {
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            load_command(&path, &stem, group, dir, home, diags);
        }
    }
}

fn load_command(path: &Path, default_name: &str, group: &[String], dir: &Path, home: &mut Home, diags: &mut Vec<Diagnostic>) {
    let Some(text) = read(path, diags) else { return };
    let Some(raw) = parse::<CommandRaw>(path, &text, diags) else { return };
    let start = diags.len();
    let err = |line: Option<usize>, m: String| Diagnostic::new(path, line, m);

    let name = raw.name.clone().unwrap_or_else(|| default_name.to_string());
    if let Err(e) = valid_name(&name) {
        diags.push(err(line_hint(&text, "name").or(Some(1)), e));
    }

    // Parameters.
    let mut params = Vec::new();
    for (pname, p) in raw.params {
        let line = line_hint(&text, &format!("params.{pname}"));
        if pname.is_empty() || !pname.chars().all(|c| c.is_alphanumeric() || c == '_') {
            diags.push(err(line, format!("“{pname}”: parameter names use letters, digits and _.")));
            continue;
        }
        if ["vars", "env", "secret", "home", "data", "here", "selection", "clipboard", "input"].contains(&pname.as_str()) {
            diags.push(err(line, format!("“{pname}” is a reserved name; pick another parameter name.")));
            continue;
        }
        let mut param = Param::new(&pname, p.kind);
        param.many = p.many;
        param.optional = p.optional;
        param.help = p.help;
        param.named = p.named;
        param.exists = p.exists;
        param.values = p.values.unwrap_or_default();
        param.expand = p.expand;
        if let Some(s) = p.short {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => param.short = Some(c),
                _ => diags.push(err(line, format!("{pname}: short is one character, like short = \"s\"."))),
            }
        }
        if let Some(d) = p.default {
            param.default = match d {
                toml::Value::String(s) => Some(Value::Str(s)),
                toml::Value::Integer(i) => Some(Value::Str(i.to_string())),
                toml::Value::Boolean(b) => Some(Value::Bool(b)),
                toml::Value::Array(items) => {
                    Some(Value::List(items.into_iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect()))
                }
                other => Some(Value::Str(other.to_string())),
            };
        }
        if param.kind == ParamKind::Choice && param.values.is_empty() {
            diags.push(err(line, format!("{pname}: a choice needs values = [\"…\", \"…\"].")));
        }
        if param.expand.is_some() && !matches!(param.kind, ParamKind::Word | ParamKind::Url) {
            diags.push(err(line, format!("{pname}: expand only works with word and url parameters.")));
        }
        if param.many && matches!(param.kind, ParamKind::Line | ParamKind::Text | ParamKind::Flag | ParamKind::Passthrough) {
            diags.push(err(line, format!("{pname}: many doesn't apply to {:?} parameters.", param.kind).to_lowercase()));
        }
        params.push(param);
    }
    let positional: Vec<&Param> = params.iter().filter(|p| p.positional()).collect();
    for (i, p) in positional.iter().enumerate() {
        let last = i + 1 == positional.len();
        if !last && (p.many || matches!(p.kind, ParamKind::Line | ParamKind::Text)) {
            diags.push(err(
                line_hint(&text, &format!("params.{}", p.name)),
                format!(
                    "{}: a {} parameter takes the rest of the input, so it has to be the last positional one.",
                    p.name,
                    if p.many { "many" } else { "line or text" }
                ),
            ));
        }
    }
    if params.iter().filter(|p| p.kind == ParamKind::Passthrough).count() > 1 {
        diags.push(err(None, "Only one passthrough parameter is allowed.".into()));
    }

    // needs / accepts
    let mut needs_here = false;
    for n in &raw.needs {
        if n == "here" {
            needs_here = true;
        } else {
            diags.push(err(line_hint(&text, "needs"), format!("needs = [\"{n}\"]: the only requirement so far is \"here\".")));
        }
    }
    let mut accepts = Vec::new();
    for a in &raw.accepts {
        match Recognizer::parse(a) {
            Ok(r) => accepts.push(r),
            Err(e) => diags.push(err(line_hint(&text, "accepts"), e)),
        }
    }

    // Steps.
    let mut locals: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
    let mut steps = Vec::new();
    if raw.step.is_empty() {
        diags.push(err(Some(1), "A command needs at least one [[step]].".into()));
    }
    for spanned in raw.step {
        let line = Some(line_of(&text, spanned.span().start));
        let s = spanned.into_inner();
        let actions: Vec<&str> = [
            ("run", s.run.is_some()),
            ("script", s.script.is_some()),
            ("open", s.open.is_some()),
            ("mkdir", s.mkdir.is_some()),
            ("write", s.write.is_some()),
            ("let", s.let_.is_some()),
            ("copy", s.copy.is_some()),
            ("confirm", s.confirm.is_some()),
        ]
        .into_iter()
        .filter(|(_, present)| *present)
        .map(|(n, _)| n)
        .collect();
        if actions.len() != 1 {
            diags.push(err(
                line,
                if actions.is_empty() {
                    "A step needs one of run, script, open, mkdir, write, let, copy or confirm.".into()
                } else {
                    format!("A step does one thing, but this one has {}. Split it into separate [[step]]s.", actions.join(" and "))
                },
            ));
            continue;
        }
        let action = actions[0];
        let process = matches!(action, "run" | "script");
        let mut misplaced = Vec::new();
        if !s.args.is_empty() && action != "run" {
            misplaced.push("args");
        }
        if !process && s.cwd.is_some() {
            misplaced.push("cwd");
        }
        if !process && !s.env.is_empty() {
            misplaced.push("env");
        }
        if !process && s.mode.is_some() {
            misplaced.push("mode");
        }
        if action != "open" && s.verb.is_some() {
            misplaced.push("verb");
        }
        if action != "write" && (s.text.is_some() || s.append) {
            misplaced.push(if s.text.is_some() { "text" } else { "append" });
        }
        if !misplaced.is_empty() {
            diags.push(err(line, format!("{} doesn't apply to a {action} step.", misplaced.join(", "))));
            continue;
        }

        let scope = Scope { vars: &home.vars, locals: locals.clone(), allow_secret: false, allow_context: true };
        let secret_scope = Scope { vars: &home.vars, locals: locals.clone(), allow_secret: true, allow_context: true };
        let built: Result<StepDef, String> = (|| {
            let cwd = s.cwd.as_deref().map(|c| scope.template(c)).transpose()?;
            let env =
                s.env.iter().map(|(k, v)| Ok((k.clone(), ArgDef::One(secret_scope.template(v)?)))).collect::<Result<Vec<_>, String>>()?;
            let mode = s.mode.unwrap_or_default();
            Ok(match action {
                "run" => {
                    let tool = s.run.clone().unwrap();
                    if !home.tools.contains_key(&tool) {
                        let hint = suggest(&tool, home.tools.keys().map(String::as_str));
                        return Err(format!(
                            "There's no tool called “{tool}”.{hint} Add tools\\{tool}.toml (source = \"system\" uses the one on PATH)."
                        ));
                    }
                    let args = s.args.into_iter().map(|a| secret_scope.arg(a)).collect::<Result<Vec<_>, _>>()?;
                    StepDef::Run { tool, args, cwd, env, mode }
                }
                "script" => {
                    let file = dir.join(s.script.as_deref().unwrap());
                    if !file.is_file() {
                        return Err(format!("Script {} isn't there.", file.display()));
                    }
                    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                    if !["ps1", "py", "cmd", "bat", "exe"].contains(&ext.as_str()) {
                        return Err(format!("Scripts can be .ps1, .py, .cmd, .bat or .exe, not .{ext}."));
                    }
                    StepDef::Script { file, cwd, env, mode }
                }
                "open" => StepDef::Open { target: scope.template(s.open.as_deref().unwrap())?, verb: s.verb.clone() },
                "mkdir" => StepDef::Mkdir(scope.template(s.mkdir.as_deref().unwrap())?),
                "write" => {
                    let Some(text) = s.text.as_deref() else {
                        return Err("A write step needs text = \"…\".".into());
                    };
                    StepDef::Write { path: scope.template(s.write.as_deref().unwrap())?, text: scope.template(text)?, append: s.append }
                }
                "let" => {
                    let mut pairs = Vec::new();
                    let mut local_scope = Scope { vars: &home.vars, locals: locals.clone(), allow_secret: false, allow_context: true };
                    for (k, v) in s.let_.clone().unwrap() {
                        pairs.push((k.clone(), local_scope.template(&v)?));
                        local_scope.locals.push(k);
                    }
                    StepDef::Let(pairs)
                }
                "copy" => StepDef::Copy(scope.template(s.copy.as_deref().unwrap())?),
                "confirm" => StepDef::Confirm(scope.template(s.confirm.as_deref().unwrap())?),
                _ => unreachable!(),
            })
        })();
        match built {
            Ok(step) => {
                if let StepDef::Let(pairs) = &step {
                    locals.extend(pairs.iter().map(|(k, _)| k.clone()));
                }
                steps.push(step);
            }
            Err(e) => diags.push(err(line, e)),
        }
    }

    // After it runs.
    let scope = Scope { vars: &home.vars, locals: locals.clone(), allow_secret: false, allow_context: true };
    let done = match raw.done {
        None => None,
        Some(d) => {
            let line = line_hint(&text, "[done]");
            let notice = d.notice.as_deref().map(|n| scope.template(n)).transpose();
            let action = d.action.map(|a| scope.template(&a.open).map(|t| (a.title, t))).transpose();
            match (notice, action) {
                (Ok(notice), Ok(action)) => Some(DoneDef { notice, action }),
                (Err(e), _) | (_, Err(e)) => {
                    diags.push(err(line, e));
                    None
                }
            }
        }
    };

    let examples = raw
        .example
        .into_iter()
        .map(|e| {
            let line = line_of(&text, e.span().start);
            let e = e.into_inner();
            Example { input: e.input, expect: e.expect, line }
        })
        .collect();

    if diags.len() > start {
        return;
    }
    home.entries.push(Entry {
        title: raw.title.unwrap_or_else(|| name.clone()),
        name,
        group: raw.group.unwrap_or_else(|| group_label(group)),
        help: raw.help,
        kind: EntryKind::Command,
        file: path.to_path_buf(),
        line: 1,
        dir: dir.to_path_buf(),
        needs_here,
        accepts,
        params,
        steps,
        done,
        examples,
    });
}

fn check_duplicates(home: &Home, diags: &mut Vec<Diagnostic>) {
    let mut seen: HashMap<String, &Entry> = HashMap::new();
    for e in &home.entries {
        let key = e.name.to_lowercase();
        if let Some(first) = seen.get(&key) {
            let rel = first.file.strip_prefix(&home.root).unwrap_or(&first.file);
            diags.push(Diagnostic::new(
                &e.file,
                Some(e.line),
                format!("“{}” is already defined in {}, line {}.", e.name, rel.display(), first.line),
            ));
        } else {
            seen.insert(key, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn loads_aliases_commands_and_tools() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "invoke.toml", "[vars]\nrepos = 'D:\\Repos'\nmusic = '{vars.repos}\\Music'\n");
        write(root, "aliases.toml", "rp = '{vars.repos}'\ncmo = { open = 'D:\\Apps\\ComfyUI\\output', title = \"ComfyUI output\" }\n");
        write(
            root,
            "tools/yt-dlp.toml",
            "exe = \"yt-dlp.exe\"\nsource = { github = \"yt-dlp/yt-dlp\", asset = \"yt-dlp.exe\" }\nprogress = '(?<pct>[\\d.]+)%'\n",
        );
        write(
            root,
            "commands/media/dl.toml",
            "title = \"Download audio\"\naccepts = [\"url:example.com\"]\n[params.urls]\nkind = \"url\"\nmany = true\n[params.fast]\nkind = \"flag\"\n[[step]]\nrun = \"yt-dlp\"\ncwd = '{vars.music}'\nargs = [\"-x\", { if = \"fast\", then = [\"-f\", \"ba\"] }, \"{urls}\"]\n",
        );
        let r = load(root);
        assert!(r.ok(), "{:?}", r.diagnostics);
        let h = r.home;
        assert_eq!(h.vars["music"], "D:\\Repos\\Music");
        assert_eq!(h.find("rp").unwrap().title, "Repos");
        assert_eq!(h.find("cmo").unwrap().title, "ComfyUI output");
        let dl = h.find("DL").unwrap();
        assert_eq!(dl.group, "Media");
        assert_eq!(dl.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["urls", "fast"]);
        assert_eq!(dl.usage(), "dl <urls...> [--fast]");
    }

    #[test]
    fn reports_typos_with_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "tools/git.toml", "exe = \"git\"\n");
        write(root, "commands/gs.toml", "title = \"Git status\"\n\n[[step]]\nrun = \"git\"\nagrs = [\"status\"]\n");
        write(root, "commands/bad.toml", "[[step]]\nrun = \"gti\"\n");
        write(root, "commands/tpl.toml", "[[step]]\nopen = '{nmae}'\n[params.name]\nkind = \"word\"\n");
        let r = load(root);
        let msgs: Vec<String> = r.diagnostics.iter().map(|d| d.display_relative(root)).collect();
        assert!(msgs.iter().any(|m| m.contains("gs.toml, line 5") && m.contains("Did you mean “args”")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("bad.toml, line") && m.contains("Did you mean “git”")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("tpl.toml") && m.contains("Did you mean “name”")), "{msgs:?}");
        assert!(r.home.find("gs").is_none());
    }

    #[test]
    fn duplicates_and_reserved_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "aliases.toml", "gs = 'C:\\'\n\"window.topmost\" = 'C:\\'\n");
        write(root, "tools/git.toml", "exe = \"git\"\n");
        write(root, "commands/gs.toml", "[[step]]\nrun = \"git\"\n");
        let r = load(root);
        let msgs: Vec<String> = r.diagnostics.iter().map(|d| d.message.clone()).collect();
        assert!(msgs.iter().any(|m| m.contains("already defined in aliases.toml")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("built-in")), "{msgs:?}");
    }

    #[test]
    fn one_action_per_step() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "commands/x.toml", "[[step]]\nmkdir = 'a'\nopen = 'b'\n");
        let r = load(root);
        assert!(r.diagnostics[0].message.contains("open and mkdir"), "{:?}", r.diagnostics);
    }
}
