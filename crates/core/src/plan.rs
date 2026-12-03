//! Turning a command plus parsed arguments into a plan: steps with real
//! values, built without touching the system. The preview pane, `invoke
//! plan`, examples and the runner all read the same plan.

use indexmap::IndexMap;
use regex::Regex;
use std::path::{Path, PathBuf};

use crate::model::{ArgDef, Entry, Home, Mode, StepDef};
use crate::params::{Args, ParseError, Value};
use crate::paths::{expand_tilde, tilde};
use crate::template::{Placeholder, Template, apply_filters};
use crate::text::quote_arg;
use crate::tools;

/// Where Invoke was opened from.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub here: Option<PathBuf>,
    pub selection: Vec<PathBuf>,
    pub clipboard: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgPart {
    Text(String),
    Secret(String),
}

/// One program argument. Secrets stay references until the moment a
/// process starts, so plans, logs and history never contain them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg(pub Vec<ArgPart>);

impl Arg {
    pub fn text(s: impl Into<String>) -> Arg {
        Arg(vec![ArgPart::Text(s.into())])
    }

    pub fn display(&self) -> String {
        self.0
            .iter()
            .map(|p| match p {
                ArgPart::Text(t) => t.as_str(),
                ArgPart::Secret(_) => "•••",
            })
            .collect()
    }

    /// Fill in secrets with `lookup`.
    pub fn resolve(&self, lookup: &dyn Fn(&str) -> Result<String, String>) -> Result<String, String> {
        let mut out = String::new();
        for p in &self.0 {
            match p {
                ArgPart::Text(t) => out.push_str(t),
                ArgPart::Secret(name) => out.push_str(&lookup(name)?),
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Clone)]
pub struct RunStep {
    /// "yt-dlp", or "tidy.ps1" for scripts.
    pub label: String,
    /// Tool name, for per-tool limits.
    pub tool: Option<String>,
    pub program: Result<PathBuf, String>,
    /// Arguments every use of the tool gets (or the script runtime's own).
    pub base_args: Vec<Arg>,
    pub args: Vec<Arg>,
    /// `None` means the default folder.
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, Arg)>,
    pub path_prepend: Vec<PathBuf>,
    pub mode: Mode,
    pub progress: Option<Regex>,
    pub count: Option<Regex>,
    pub parallel: Option<u32>,
    /// Parameters as JSON, for scripts (`INVOKE_PARAMS_FILE`).
    pub params_json: Option<String>,
}

impl RunStep {
    pub fn all_args(&self) -> impl Iterator<Item = &Arg> {
        self.base_args.iter().chain(self.args.iter())
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // a plan has a handful of steps
pub enum Step {
    Run(RunStep),
    /// One-off PowerShell from `> …`, run in a terminal.
    Shell {
        script: String,
        cwd: Option<PathBuf>,
    },
    Open {
        target: String,
        verb: Option<String>,
    },
    Mkdir(PathBuf),
    Write {
        path: PathBuf,
        text: String,
        append: bool,
    },
    Copy(String),
    Confirm(String),
    Builtin {
        name: String,
        arg: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Done {
    pub notice: Option<String>,
    pub action: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub title: String,
    pub input: String,
    pub steps: Vec<Step>,
    pub done: Option<Done>,
    /// Variables stripped from every process.
    pub env_remove: Vec<String>,
    /// `INVOKE_*` variables every process gets.
    pub base_env: Vec<(String, String)>,
    pub default_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    NeedsHere,
    Parse(ParseError),
    Template(String),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanError::NeedsHere => write!(f, "Needs a folder: open Invoke from an Explorer window or the Desktop"),
            PlanError::Parse(e) => write!(f, "{e}"),
            PlanError::Template(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PlanError {}

enum Looked {
    Value(Value),
    Absent,
    Secret(String),
}

struct Scope<'a> {
    home: &'a Home,
    args: &'a Args,
    ctx: &'a Context,
    input: &'a str,
    lets: IndexMap<String, String>,
    /// A folder that `latest` found empty; the plan fails on it.
    no_latest: std::cell::RefCell<Option<String>>,
}

impl Scope<'_> {
    fn lookup(&self, ph: &Placeholder) -> Looked {
        let second = || ph.path.get(1).cloned().unwrap_or_default();
        match ph.root() {
            "vars" => self.home.vars.get(&second()).map(|v| Looked::Value(Value::Str(v.clone()))).unwrap_or(Looked::Absent),
            "env" => Looked::Value(Value::Str(std::env::var(second()).unwrap_or_default())),
            "secret" => Looked::Secret(second()),
            "home" => Looked::Value(Value::Str(self.home.root.to_string_lossy().into())),
            "data" => Looked::Value(Value::Str(self.home.data_dir().to_string_lossy().into())),
            "here" => match &self.ctx.here {
                Some(h) => Looked::Value(Value::Str(h.to_string_lossy().into())),
                None => Looked::Absent,
            },
            "selection" => Looked::Value(Value::List(self.ctx.selection.iter().map(|p| p.to_string_lossy().into()).collect())),
            "clipboard" => match &self.ctx.clipboard {
                Some(c) => Looked::Value(Value::Str(c.clone())),
                None => Looked::Absent,
            },
            "input" => Looked::Value(Value::Str(self.input.to_string())),
            name => {
                if let Some(v) = self.lets.get(name) {
                    Looked::Value(Value::Str(v.clone()))
                } else if let Some(v) = self.args.get(name) {
                    Looked::Value(v.clone())
                } else {
                    Looked::Absent
                }
            }
        }
    }

    fn parts(&self, t: &Template) -> Arg {
        let mut parts = Vec::new();
        let mut text = String::new();
        for part in &t.parts {
            match part {
                crate::template::Part::Lit(s) => text.push_str(s),
                crate::template::Part::Var(ph) => match self.lookup(ph) {
                    Looked::Value(v) => {
                        text.push_str(&apply_filters(v, &ph.filters).as_text());
                        if ph.makes_unique() {
                            text = crate::text::unique_path(&expand_tilde(&text));
                        }
                        if ph.takes_latest() {
                            let dir = expand_tilde(&text);
                            match crate::text::newest_file(&dir) {
                                Some(f) => text = f,
                                None => {
                                    self.no_latest.borrow_mut().get_or_insert(dir);
                                }
                            }
                        }
                    }
                    Looked::Absent => {}
                    Looked::Secret(name) => {
                        if !text.is_empty() {
                            parts.push(crate::plan::ArgPart::Text(std::mem::take(&mut text)));
                        }
                        parts.push(ArgPart::Secret(name));
                    }
                },
            }
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(ArgPart::Text(text));
        }
        Arg(parts)
    }

    fn text(&self, t: &Template) -> Result<String, PlanError> {
        let arg = self.parts(t);
        if arg.0.iter().any(|p| matches!(p, ArgPart::Secret(_))) {
            return Err(PlanError::Template(format!("“{}”: secrets can only be used in args and env", t.source)));
        }
        Ok(arg.display())
    }

    fn path(&self, t: &Template) -> Result<PathBuf, PlanError> {
        Ok(PathBuf::from(expand_tilde(&self.text(t)?)))
    }

    /// An argument that is exactly one placeholder expands lists into one
    /// argument per item and disappears when the value is absent.
    fn push_arg(&self, t: &Template, out: &mut Vec<Arg>) {
        if let Some(ph) = t.single_placeholder() {
            match self.lookup(ph) {
                Looked::Absent => {}
                Looked::Secret(n) => out.push(Arg(vec![ArgPart::Secret(n)])),
                Looked::Value(v) => match apply_filters(v, &ph.filters) {
                    Value::List(items) => out.extend(items.into_iter().map(Arg::text)),
                    Value::Bool(true) => out.push(Arg::text("true")),
                    Value::Bool(false) => {}
                    Value::Str(s) => out.push(Arg::text(s)),
                },
            }
        } else {
            out.push(self.parts(t));
        }
    }

    fn truthy(&self, name: &str) -> bool {
        if let Some(v) = self.lets.get(name) {
            return !v.is_empty();
        }
        self.args.get(name).is_some_and(Value::is_truthy)
    }

    fn arg_list(&self, defs: &[ArgDef]) -> Vec<Arg> {
        let mut out = Vec::new();
        for d in defs {
            match d {
                ArgDef::One(t) => self.push_arg(t, &mut out),
                ArgDef::If { cond, then } => {
                    if self.truthy(cond) {
                        for t in then {
                            self.push_arg(t, &mut out);
                        }
                    }
                }
            }
        }
        out
    }

    fn env_list(&self, defs: &[(String, ArgDef)]) -> Vec<(String, Arg)> {
        defs.iter()
            .filter_map(|(k, d)| match d {
                ArgDef::One(t) => Some((k.clone(), self.parts(t))),
                ArgDef::If { .. } => None,
            })
            .collect()
    }

    fn cwd(&self, t: &Option<Template>) -> Result<Option<PathBuf>, PlanError> {
        match t {
            Some(t) => {
                let s = self.text(t)?;
                Ok(if s.trim().is_empty() { None } else { Some(PathBuf::from(expand_tilde(&s))) })
            }
            None => Ok(self.ctx.here.clone()),
        }
    }
}

fn base_env(home: &Home, ctx: &Context, input: &str) -> Vec<(String, String)> {
    let mut env = vec![
        ("INVOKE_HOME".to_string(), home.root.to_string_lossy().to_string()),
        ("INVOKE_DATA".to_string(), home.data_dir().to_string_lossy().to_string()),
        ("INVOKE_INPUT".to_string(), input.to_string()),
        ("INVOKE_HERE".to_string(), ctx.here.as_ref().map(|h| h.to_string_lossy().to_string()).unwrap_or_default()),
        ("INVOKE_SELECTION".to_string(), ctx.selection.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n")),
    ];
    for (k, v) in &home.vars {
        env.push((format!("INVOKE_VAR_{}", k.to_uppercase().replace('-', "_")), v.clone()));
    }
    env
}

fn plan_shell(home: &Home, ctx: &Context, input: &str, script: &str) -> Plan {
    Plan {
        name: ">".into(),
        title: "Run in PowerShell".into(),
        input: input.into(),
        steps: vec![Step::Shell { script: script.into(), cwd: ctx.here.clone() }],
        done: None,
        env_remove: home.env_remove.clone(),
        base_env: base_env(home, ctx, input),
        default_dir: home.default_dir(),
    }
}

impl Plan {
    pub fn shell(home: &Home, ctx: &Context, input: &str, script: &str) -> Plan {
        plan_shell(home, ctx, input, script)
    }

    pub fn builtin(home: &Home, ctx: &Context, name: &str, arg: &str) -> Plan {
        let title = crate::model::BUILTINS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, t)| *t).unwrap_or(name);
        Plan {
            name: name.into(),
            title: title.into(),
            input: format!("{name} {arg}").trim().into(),
            steps: vec![Step::Builtin { name: name.to_lowercase(), arg: arg.into() }],
            done: None,
            env_remove: home.env_remove.clone(),
            base_env: base_env(home, ctx, name),
            default_dir: home.default_dir(),
        }
    }

    /// Confirmation questions, asked before anything runs.
    pub fn confirmations(&self) -> Vec<&str> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                Step::Confirm(q) => Some(q.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Human-readable lines for the preview pane and `invoke plan`.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            match step {
                Step::Run(r) => {
                    let mut head = format!("{n}  run {}  · {}", r.label, r.mode.label());
                    match &r.cwd {
                        Some(c) => head.push_str(&format!(" · in {}", tilde(&c.to_string_lossy()))),
                        None => head.push_str(&format!(" · in {}", tilde(&self.default_dir.to_string_lossy()))),
                    }
                    if let Err(e) = &r.program {
                        head.push_str(&format!("  ⚠ {e}"));
                    }
                    lines.push(head);
                    let script = r.params_json.is_some();
                    if !r.base_args.is_empty() {
                        let from = if script { "how the script is started" } else { "from the tool" };
                        lines.push(format!("     {}   ({from})", join_args(&r.base_args)));
                    }
                    if !r.args.is_empty() {
                        lines.push(format!("     {}", join_args(&r.args)));
                    }
                    if let Some(json) = r.params_json.as_deref().filter(|j| *j != "{}") {
                        lines.push(format!("     parameters {json}"));
                    }
                }
                Step::Shell { script, cwd } => {
                    let dir = cwd.as_ref().unwrap_or(&self.default_dir);
                    lines.push(format!("{n}  powershell · terminal · in {}", tilde(&dir.to_string_lossy())));
                    lines.push(format!("     {script}"));
                }
                Step::Open { target, verb } => match verb {
                    Some(v) => lines.push(format!("{n}  {v} {}", tilde(target))),
                    None => lines.push(format!("{n}  open {}", tilde(target))),
                },
                Step::Mkdir(p) => {
                    let state = if p.exists() { "exists" } else { "new" };
                    lines.push(format!("{n}  mkdir {}  ({state})", tilde(&p.to_string_lossy())));
                }
                Step::Write { path, text, append } => {
                    let verb = if *append { "append" } else { "write" };
                    lines.push(format!("{n}  {verb} {}  ({} lines)", tilde(&path.to_string_lossy()), text.lines().count()));
                }
                Step::Copy(t) => lines.push(format!("{n}  copy “{}”", crate::text::truncate(t, 60))),
                Step::Confirm(q) => lines.push(format!("{n}  ask “{q}”")),
                Step::Builtin { name, arg } => lines.push(format!("{n}  {name} {arg}").trim_end().to_string()),
            }
        }
        lines
    }

    /// Deterministic one-line-per-step form used by examples.
    pub fn signature(&self, home_root: &Path) -> String {
        let root = home_root.to_string_lossy().to_string();
        let norm = |s: &str| -> String {
            let s = if !root.is_empty() && s.len() >= root.len() && s[..root.len()].eq_ignore_ascii_case(&root) {
                format!("{{home}}{}", &s[root.len()..])
            } else {
                s.to_string()
            };
            tilde(&s)
        };
        let mut lines = Vec::new();
        for step in &self.steps {
            lines.push(match step {
                Step::Run(r) => {
                    let args: Vec<String> = r.all_args().map(|a| quote_arg(&norm(&a.display()))).collect();
                    let cwd = r.cwd.as_ref().map(|c| norm(&c.to_string_lossy())).unwrap_or_else(|| "default".into());
                    format!("run {} [{}] cwd={} {}", r.label, r.mode.label(), cwd, args.join(" ")).trim_end().to_string()
                }
                Step::Shell { script, .. } => format!("powershell {script}"),
                Step::Open { target, verb } => {
                    format!("open {}{}", norm(target), verb.as_ref().map(|v| format!(" verb={v}")).unwrap_or_default())
                }
                Step::Mkdir(p) => format!("mkdir {}", norm(&p.to_string_lossy())),
                Step::Write { path, text, append } => {
                    format!(
                        "{} {} ({} chars)",
                        if *append { "append" } else { "write" },
                        norm(&path.to_string_lossy()),
                        text.chars().count()
                    )
                }
                Step::Copy(t) => format!("copy {t}"),
                Step::Confirm(q) => format!("confirm {q}"),
                Step::Builtin { name, arg } => format!("{name} {arg}").trim_end().to_string(),
            });
        }
        lines.join("\n")
    }

    /// One line saying what Enter will do, for the palette footer.
    pub fn outcome(&self) -> String {
        let main = self.steps.iter().find(|s| !matches!(s, Step::Mkdir(_) | Step::Write { .. } | Step::Confirm(_))).or(self.steps.first());
        match main {
            Some(Step::Open { target, verb }) => {
                let shown = tilde(target);
                match verb.as_deref() {
                    Some("edit") => format!("Edit {shown}"),
                    Some(v) => format!("{} {shown}", capitalize(v)),
                    None if Path::new(target).is_dir() => format!("Open {shown} in Explorer"),
                    None => format!("Open {shown}"),
                }
            }
            Some(Step::Run(r)) => {
                let dir = r.cwd.as_ref().unwrap_or(&self.default_dir);
                let where_ = tilde(&dir.to_string_lossy());
                match r.mode {
                    Mode::Job => format!("Run {} in the background, in {where_}", r.label),
                    Mode::Terminal => format!("Run {} in a terminal, in {where_}", r.label),
                    Mode::Detached => format!("Start {}", r.label),
                }
            }
            Some(Step::Shell { cwd, .. }) => {
                let dir = cwd.as_ref().unwrap_or(&self.default_dir);
                format!("Run in PowerShell, in {}", tilde(&dir.to_string_lossy()))
            }
            Some(Step::Copy(_)) => "Copy to the clipboard".into(),
            Some(Step::Builtin { .. }) => self.title.clone(),
            Some(Step::Mkdir(p)) => format!("Create {}", tilde(&p.to_string_lossy())),
            Some(Step::Write { path, .. }) => format!("Write {}", tilde(&path.to_string_lossy())),
            Some(Step::Confirm(q)) => q.clone(),
            None => String::new(),
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn join_args(args: &[Arg]) -> String {
    args.iter().map(|a| quote_arg(&tilde(&a.display()))).collect::<Vec<_>>().join(" ")
}

/// Build the plan for an entry and its parsed arguments.
pub fn build(home: &Home, entry: &Entry, args: &Args, ctx: &Context, input: &str) -> Result<Plan, PlanError> {
    if entry.needs_here && ctx.here.is_none() {
        return Err(PlanError::NeedsHere);
    }
    let mut scope = Scope { home, args, ctx, input, lets: IndexMap::new(), no_latest: Default::default() };
    let mut steps = Vec::new();
    for def in &entry.steps {
        match def {
            StepDef::Let(pairs) => {
                for (k, t) in pairs {
                    let v = scope.text(t)?;
                    scope.lets.insert(k.clone(), v);
                }
            }
            StepDef::Mkdir(t) => steps.push(Step::Mkdir(scope.path(t)?)),
            StepDef::Write { path, text, append } => {
                steps.push(Step::Write { path: scope.path(path)?, text: scope.text(text)?, append: *append })
            }
            StepDef::Open { target, verb } => {
                let raw = scope.text(target)?;
                steps.push(Step::Open { target: expand_tilde(&raw), verb: verb.clone() });
            }
            StepDef::Copy(t) => steps.push(Step::Copy(scope.text(t)?)),
            StepDef::Confirm(t) => steps.push(Step::Confirm(scope.text(t)?)),
            StepDef::Run { tool, args: arg_defs, cwd, env, mode } => {
                let def = &home.tools[tool];
                let mut program = tools::resolve(def, &home.lock, &home.root, &home.vars);
                let mut path_prepend = Vec::new();
                for need in &def.needs {
                    match home.tools.get(need).map(|t| tools::resolve(t, &home.lock, &home.root, &home.vars)) {
                        Some(Ok(p)) => path_prepend.extend(p.parent().map(Path::to_path_buf)),
                        Some(Err(e)) if program.is_ok() => program = Err(format!("{tool} needs {need}: {e}")),
                        _ => {}
                    }
                }
                let mut env_all = scope.env_list(&def.env);
                env_all.extend(scope.env_list(env));
                steps.push(Step::Run(RunStep {
                    label: tool.clone(),
                    tool: Some(tool.clone()),
                    program,
                    base_args: scope.arg_list(&def.args),
                    args: scope.arg_list(arg_defs),
                    cwd: scope.cwd(cwd)?,
                    env: env_all,
                    path_prepend,
                    mode: *mode,
                    progress: def.progress.clone(),
                    count: def.count.clone(),
                    parallel: def.parallel,
                    params_json: None,
                }));
            }
            StepDef::Script { file, cwd, env, mode } => {
                steps.push(Step::Run(script_step(home, entry, args, &scope, file, cwd, env, *mode)?));
            }
        }
    }
    let done = match &entry.done {
        None => None,
        Some(d) => Some(Done {
            notice: d.notice.as_ref().map(|t| scope.text(t)).transpose()?,
            action: match &d.action {
                Some((title, t)) => Some((title.clone(), expand_tilde(&scope.text(t)?))),
                None => None,
            },
        }),
    };
    if let Some(dir) = scope.no_latest.take() {
        return Err(PlanError::Template(format!("No files in {}", tilde(&dir))));
    }
    Ok(Plan {
        name: entry.name.clone(),
        title: entry.title.clone(),
        input: input.to_string(),
        steps,
        done,
        env_remove: home.env_remove.clone(),
        base_env: base_env(home, ctx, input),
        default_dir: home.default_dir(),
    })
}

/// Longest value passed on a script's command line; longer ones are only in
/// `INVOKE_PARAMS_FILE`.
const MAX_INLINE_PARAM: usize = 8000;

#[allow(clippy::too_many_arguments)]
fn script_step(
    home: &Home,
    entry: &Entry,
    args: &Args,
    scope: &Scope,
    file: &Path,
    cwd: &Option<Template>,
    env: &[(String, ArgDef)],
    mode: Mode,
) -> Result<RunStep, PlanError> {
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let file_s = file.to_string_lossy().to_string();
    let label = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| file_s.clone());
    let (program, tool, mut base_args, dash) = match ext.as_str() {
        "ps1" => (
            tools::resolve_runtime(&home.script_ps1, &home.tools, &home.lock, &home.root, &home.vars),
            home.tools.contains_key(&home.script_ps1).then(|| home.script_ps1.clone()),
            vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", &file_s]
                .into_iter()
                .map(Arg::text)
                .collect::<Vec<_>>(),
            "-",
        ),
        "py" => (
            tools::resolve_runtime(&home.script_py, &home.tools, &home.lock, &home.root, &home.vars),
            home.tools.contains_key(&home.script_py).then(|| home.script_py.clone()),
            vec![Arg::text("run"), Arg::text("--script"), Arg::text(&file_s)],
            "--",
        ),
        _ => (Ok(file.to_path_buf()), None, Vec::new(), ""),
    };
    let mut pass = Vec::new();
    if !dash.is_empty() {
        for p in &entry.params {
            let flag = if dash == "-" { format!("-{}", p.name) } else { format!("--{}", p.name.replace('_', "-")) };
            match args.get(&p.name) {
                Some(Value::Bool(true)) => pass.push(Arg::text(flag)),
                Some(Value::Str(s)) if s.len() <= MAX_INLINE_PARAM => {
                    pass.push(Arg::text(flag));
                    pass.push(Arg::text(s.clone()));
                }
                _ => {}
            }
        }
    }
    base_args.extend(pass);
    let tool_def = tool.as_ref().and_then(|t| home.tools.get(t));

    // Scripts can call any declared tool: its path is in INVOKE_TOOL_<NAME>,
    // and downloaded tools come first on PATH, so the pinned version runs.
    let mut env_all = scope.env_list(env);
    let mut path_prepend = Vec::new();
    for (name, t) in &home.tools {
        if let Ok(p) = tools::resolve(t, &home.lock, &home.root, &home.vars) {
            env_all.push((format!("INVOKE_TOOL_{}", name.to_uppercase().replace('-', "_")), Arg::text(p.to_string_lossy())));
            if t.source.managed() {
                path_prepend.extend(p.parent().map(Path::to_path_buf));
            }
        }
    }
    Ok(RunStep {
        label,
        tool,
        program,
        base_args,
        args: Vec::new(),
        cwd: scope.cwd(cwd)?,
        env: env_all,
        path_prepend,
        mode,
        progress: tool_def.and_then(|t| t.progress.clone()),
        count: None,
        parallel: None,
        params_json: Some(serde_json::to_string(args).unwrap_or_else(|_| "{}".into())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Resolution, resolve};

    fn home_with(files: &[(&str, &str)]) -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        for (rel, text) in files {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let r = crate::load(dir.path());
        assert!(r.ok(), "{:?}", r.diagnostics);
        (dir, r.home)
    }

    fn plan(home: &Home, input: &str, ctx: &Context) -> Plan {
        match resolve(home, input) {
            Resolution::Entry { entry, args, input } => build(home, entry, &args, ctx, &input).unwrap(),
            _ => panic!("no entry for {input}"),
        }
    }

    #[test]
    fn fetch_shape() {
        let (dir, home) = home_with(&[
            ("invoke.toml", "[vars]\nmedia = 'C:\\Pics\\IG'\n"),
            ("tools/gallery-dl.toml", "exe = \"cmd\"\nargs = [\"--config\", '{home}\\tools\\gallery-dl.json']\n"),
            (
                "commands/fetch.toml",
                r#"accepts = ["url:example.com"]
[params.targets]
kind = "word"
many = true
expand = "https://www.example.com/{}/"
[params.stories]
kind = "flag"
[params.extra]
kind = "passthrough"
[[step]]
run = "gallery-dl"
cwd = '{vars.media}'
args = ["--destination", '{vars.media}', { if = "stories", then = ["-o", "include=posts,stories"] }, "{extra}", "{targets}", '{secret.cookie}']
"#,
            ),
        ]);
        let p = plan(&home, "fetch alice --stories", &Context::default());
        let sig = p.signature(dir.path());
        assert_eq!(
            sig,
            "run gallery-dl [job] cwd=C:\\Pics\\IG --config {home}\\tools\\gallery-dl.json --destination C:\\Pics\\IG -o include=posts,stories https://www.example.com/alice/ •••"
        );
        // Pasting a link finds the command through `accepts`.
        let p = plan(&home, "https://www.example.com/p/abc/", &Context::default());
        assert_eq!(p.name, "fetch");
        let Step::Run(r) = &p.steps[0] else { panic!() };
        assert_eq!(r.args.last().unwrap().display(), "•••");
        assert_eq!(r.args[r.args.len() - 2].display(), "https://www.example.com/p/abc/");
    }

    #[test]
    fn cc_steps_and_unique_folder() {
        let (dir, home) = home_with(&[
            ("invoke.toml", ""),
            ("tools/claude.toml", "exe = \"cmd\"\n"),
            (
                "commands/note.toml",
                r#"[params.name]
kind = "word"
[params.notes]
kind = "text"
[[step]]
let = { dir = '{data}\{name|filename|unique}' }
[[step]]
mkdir = '{dir}'
[[step]]
write = '{dir}\NOTES.md'
text = '{notes}'
[[step]]
run = "claude"
args = ["Read NOTES.md"]
cwd = '{dir}'
mode = "terminal"
"#,
            ),
        ]);
        std::fs::create_dir_all(home.data_dir().join("atlas")).unwrap();
        let p = plan(&home, "note atlas line one\nline two", &Context::default());
        let sig = p.signature(dir.path());
        assert_eq!(
            sig,
            "mkdir {home}\\.state\\atlas_01\nwrite {home}\\.state\\atlas_01\\NOTES.md (17 chars)\nrun claude [terminal] cwd={home}\\.state\\atlas_01 \"Read NOTES.md\""
        );
        assert!(p.outcome().starts_with("Run claude in a terminal"));
    }

    #[test]
    fn latest_file_in_folder() {
        let (_dir, home) = home_with(&[(
            "commands/last.toml",
            r"[[step]]
let = { shots = '{data}\shots' }
[[step]]
copy = '{shots|latest}'
",
        )]);
        let shots = home.data_dir().join("shots");
        std::fs::create_dir_all(&shots).unwrap();
        let err = build(&home, home.find("last").unwrap(), &Args::new(), &Context::default(), "last").unwrap_err();
        assert!(err.to_string().starts_with("No files in"), "{err}");

        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        for name in ["b.png", "a.png"] {
            std::fs::write(shots.join(name), "").unwrap();
        }
        std::fs::File::options().write(true).open(shots.join("b.png")).unwrap().set_modified(old).unwrap();
        std::fs::create_dir(shots.join("newer-folder")).unwrap();
        let p = plan(&home, "last", &Context::default());
        let Step::Copy(copied) = &p.steps[0] else { panic!() };
        assert_eq!(copied, &shots.join("a.png").to_string_lossy());
    }

    #[test]
    fn needs_here() {
        let (_dir, home) = home_with(&[
            ("tools/code.toml", "exe = \"cmd\"\n"),
            ("commands/code.toml", "needs = [\"here\"]\n[[step]]\nrun = \"code\"\nargs = ['{here}']\nmode = \"detached\"\n"),
        ]);
        let entry = home.find("code").unwrap();
        let err = build(&home, entry, &Args::new(), &Context::default(), "code").unwrap_err();
        assert_eq!(err, PlanError::NeedsHere);
        let ctx = Context { here: Some(PathBuf::from("D:\\Repos\\atlas")), ..Default::default() };
        let p = build(&home, entry, &Args::new(), &ctx, "code").unwrap();
        let Step::Run(r) = &p.steps[0] else { panic!() };
        assert_eq!(r.args[0].display(), "D:\\Repos\\atlas");
        assert_eq!(r.cwd.as_deref(), Some(Path::new("D:\\Repos\\atlas")));
    }

    #[test]
    fn script_params() {
        let (_dir, home) = home_with(&[
            (
                "commands/tidy/command.toml",
                "[params.days]\nkind = \"int\"\ndefault = 30\n[params.dry]\nkind = \"flag\"\n[[step]]\nscript = \"tidy.ps1\"\n",
            ),
            ("commands/tidy/tidy.ps1", "param([int]$Days)\n"),
        ]);
        let p = plan(&home, "tidy 7 --dry", &Context::default());
        let Step::Run(r) = &p.steps[0] else { panic!() };
        let args: Vec<String> = r.base_args.iter().map(Arg::display).collect();
        assert!(args.ends_with(&["-days".to_string(), "7".to_string(), "-dry".to_string()]), "{args:?}");
        assert!(args.contains(&"-NoProfile".to_string()));
        assert_eq!(r.params_json.as_deref(), Some(r#"{"days":"7","dry":true}"#));
    }

    #[test]
    fn scripts_see_tools() {
        let (_dir, home) = home_with(&[
            ("tools/cmd.toml", "exe = \"cmd\"\n"),
            ("tools/missing.toml", "exe = \"definitely-not-installed-xyz\"\n"),
            ("commands/s/command.toml", "[[step]]\nscript = \"s.cmd\"\n"),
            ("commands/s/s.cmd", "@echo off\n"),
        ]);
        let p = plan(&home, "s", &Context::default());
        let Step::Run(r) = &p.steps[0] else { panic!() };
        let names: Vec<&str> = r.env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(names.contains(&"INVOKE_TOOL_CMD"), "{names:?}");
        assert!(!names.contains(&"INVOKE_TOOL_MISSING"), "{names:?}");
        // System tools are already on PATH; only downloaded ones are added.
        assert!(r.path_prepend.is_empty());
    }
}
