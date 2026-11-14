//! `invoke.exe`: run commands from a terminal, check the home folder,
//! manage tools, and talk to the running palette.

mod check;
mod import_ahk;
mod starter;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use invoke_core::input::{Resolution, resolve};
use invoke_core::matcher::{Item, ItemKind, Ranker};
use invoke_core::plan::{Context, Plan, build};
use invoke_core::{Home, history, load, paths};

#[derive(Parser)]
#[command(name = "invoke", version, about = "A command line for Windows that shows you what Enter will do.")]
struct Cli {
    /// Home folder (default: INVOKE_HOME, a `home` folder next to the program, or %APPDATA%\Invoke)
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a command, alias or `> powershell` in this terminal
    Run {
        /// What you'd type in the palette
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        input: Vec<String>,
        /// Don't ask before steps that need confirmation
        #[arg(short, long)]
        yes: bool,
        /// Hand it to the running app instead: it runs as a job with notices
        #[arg(short, long)]
        background: bool,
    },
    /// Show what a command would do, without running it
    Plan {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        input: Vec<String>,
    },
    /// Validate the home folder and check every example
    Check {
        /// Write each example's current plan into its `expect`
        #[arg(long)]
        update: bool,
    },
    /// List commands and aliases
    List,
    /// Create a home folder with starter commands and tools
    Init {
        /// Overwrite files that already exist
        #[arg(long)]
        force: bool,
    },
    /// Convert an AutoHotkey palette config (its `user` folder) into this home folder
    ImportAhk {
        /// The AutoHotkey config folder with settings.ahk, commands.ahk and hotkeys.ahk
        path: PathBuf,
        /// Overwrite invoke.toml and aliases.toml if they exist
        #[arg(long)]
        force: bool,
    },
    /// Manage downloaded tools
    Tools {
        #[command(subcommand)]
        action: ToolsCmd,
    },
    /// Run each tool's version check
    Doctor,
    /// Create terminal shims in home\.bin so commands work by name in any terminal
    Shims {
        /// Also add home\.bin to your user PATH
        #[arg(long)]
        path: bool,
    },
    /// Store or remove secrets in Windows Credential Manager
    Secret {
        #[command(subcommand)]
        action: SecretCmd,
    },
    /// Show the palette of the running app, optionally with text typed in
    Open {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        text: Vec<String>,
    },
    /// Used by terminal shims: runs INVOKE_SHIM_INPUT
    #[command(hide = true)]
    ShimRun,
    /// Show settings, or change one: translucency, theme, which shortcuts are on
    Set {
        /// The setting; leave it out to list them all
        name: Option<String>,
        /// on, off, a percentage or a theme; leave it out to flip an on/off setting
        value: Option<String>,
    },
    /// Ask the running app to reload the home folder
    Reload,
    /// Print the home folder path
    Home,
}

#[derive(Subcommand)]
enum ToolsCmd {
    /// Versions, sources and where each tool is
    List,
    /// Download whatever tools.lock lists, and lock tools that aren't locked yet
    Sync { name: Option<String> },
    /// Download newer releases and update tools.lock
    Update { name: Option<String> },
    /// Go back to the previous version of a tool
    Rollback { name: String },
    /// Add a tool from GitHub releases
    Add {
        name: String,
        /// owner/repo
        #[arg(long)]
        github: String,
        /// Release asset name or glob, e.g. gallery-dl.exe
        #[arg(long)]
        asset: String,
        /// Program inside the download, if it isn't the asset itself
        #[arg(long)]
        exe: Option<String>,
    },
}

#[derive(Subcommand)]
enum SecretCmd {
    /// Store a secret (reads the value from standard input)
    Set { name: String },
    /// Remove a secret
    Delete { name: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home_dir = cli.home.clone().unwrap_or_else(paths::find_home);
    match run(cli, &home_dir) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("invoke: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli, home_dir: &Path) -> Result<i32> {
    match cli.command {
        None => open_palette(""),
        Some(Cmd::Open { text }) => open_palette(&text.join(" ")),
        Some(Cmd::ShimRun) => {
            let input = std::env::var("INVOKE_SHIM_INPUT").map_err(|_| anyhow!("INVOKE_SHIM_INPUT isn't set"))?;
            run_input(home_dir, &input, false)
        }
        Some(Cmd::Reload) => {
            invoke_win::ipc::send("reload").map_err(|e| anyhow!(e))?;
            Ok(0)
        }
        Some(Cmd::Home) => {
            println!("{}", home_dir.display());
            Ok(0)
        }
        Some(Cmd::Run { input, background: true, .. }) => {
            invoke_win::ipc::send(&format!("run {}", input.join(" "))).map_err(|e| anyhow!(e))?;
            Ok(0)
        }
        Some(Cmd::Run { input, yes, .. }) => run_input(home_dir, &input.join(" "), yes),
        Some(Cmd::Plan { input }) => plan_input(home_dir, &input.join(" ")),
        Some(Cmd::Check { update }) => check::check(home_dir, update),
        Some(Cmd::List) => list(home_dir),
        Some(Cmd::Init { force }) => starter::init(home_dir, force).map(|_| 0),
        Some(Cmd::ImportAhk { path, force }) => import_ahk::import(&path, home_dir, force).map(|_| 0),
        Some(Cmd::Tools { action }) => tools(home_dir, action),
        Some(Cmd::Doctor) => doctor(home_dir),
        Some(Cmd::Shims { path }) => shims(home_dir, path),
        Some(Cmd::Secret { action }) => secret(action),
        Some(Cmd::Set { name: None, .. }) => show_settings(home_dir),
        Some(Cmd::Set { name: Some(name), value }) => set(&load_home(home_dir, true)?, &name, value.as_deref().unwrap_or("")),
    }
}

/// Load the home folder, printing problems. Fails only if nothing loads.
pub fn load_home(home_dir: &Path, quiet: bool) -> Result<Home> {
    if !home_dir.is_dir() {
        bail!("No home folder at {}. Create one with “invoke init”, or set INVOKE_HOME.", home_dir.display());
    }
    let r = load(home_dir);
    if !quiet {
        for d in &r.diagnostics {
            eprintln!("warning: {}", d.display_relative(home_dir));
        }
    }
    Ok(r.home)
}

fn context() -> Context {
    Context {
        here: std::env::current_dir().ok(),
        selection: Vec::new(),
        clipboard: arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()),
    }
}

fn items(home: &Home) -> Vec<Item> {
    home.entries
        .iter()
        .map(|e| Item {
            name: e.name.clone(),
            title: e.title.clone(),
            group: e.group.clone(),
            kind: if e.kind == invoke_core::EntryKind::Alias { ItemKind::Alias } else { ItemKind::Command },
        })
        .collect()
}

fn suggestions(home: &Home, word: &str) -> Vec<String> {
    let items = items(home);
    let usage = history::Usage::from_records(&history::load(&home.data_dir()), history::now());
    Ranker::default().rank(word, &items, &usage, None, 3).into_iter().map(|h| items[h.index].name.clone()).collect()
}

enum Planned {
    Plan(Plan),
    Builtin(String, String),
}

fn plan_for(home: &Home, input: &str) -> Result<Planned, i32> {
    let ctx = context();
    match resolve(home, input) {
        Resolution::Empty => {
            eprintln!("Nothing to run.");
            Err(2)
        }
        Resolution::Shell(script) => Ok(Planned::Plan(Plan::shell(home, &ctx, input, &script))),
        Resolution::Builtin { name, arg } => Ok(Planned::Builtin(name, arg)),
        Resolution::Entry { entry, args, input } => match build(home, entry, &args, &ctx, &input) {
            Ok(p) => Ok(Planned::Plan(p)),
            Err(e) => {
                eprintln!("{}: {e}", entry.name);
                Err(2)
            }
        },
        Resolution::Invalid { entry, error } => {
            eprintln!("{}: {error}\nusage: {}", entry.name, entry.usage());
            if let Some(h) = &entry.help {
                eprintln!("{h}");
            }
            Err(2)
        }
        Resolution::Unknown(word) => {
            let close = suggestions(home, &word);
            if close.is_empty() {
                eprintln!("No command or alias called “{word}”.");
            } else {
                eprintln!("No command or alias called “{word}”. Closest: {}.", close.join(", "));
            }
            Err(2)
        }
    }
}

fn run_input(home_dir: &Path, input: &str, yes: bool) -> Result<i32> {
    let home = load_home(home_dir, true)?;
    let plan = match plan_for(&home, input) {
        Ok(Planned::Plan(p)) => p,
        Ok(Planned::Builtin(name, arg)) => return builtin(&home, &name, &arg),
        Err(code) => return Ok(code),
    };
    for q in plan.confirmations() {
        if yes {
            continue;
        }
        eprint!("{q} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cancelled.");
            return Ok(1);
        }
    }
    let runner = invoke_run::Runner::new(home.data_dir(), invoke_win::creds::read, |_| {});
    let code = runner.run_console(&plan);
    if code == 0
        && let Some(n) = plan.done.as_ref().and_then(|d| d.notice.as_ref())
    {
        eprintln!("{n}");
    }
    Ok(code)
}

fn builtin(home: &Home, name: &str, arg: &str) -> Result<i32> {
    match name {
        "invoke.set" if arg.trim().is_empty() => return show_settings(&home.root),
        "invoke.set" => {
            let (name, value) = invoke_core::input::split(arg.trim());
            return set(home, name, value);
        }
        "invoke.config" => invoke_win::launch::open(&home.root.to_string_lossy(), None).map_err(|e| anyhow!(e))?,
        "invoke.logs" => invoke_win::launch::open(&home.data_dir().join("logs").to_string_lossy(), None).map_err(|e| anyhow!(e))?,
        "invoke.reload" => invoke_win::ipc::send("reload").map_err(|e| anyhow!(e))?,
        "invoke.quit" => invoke_win::ipc::send("quit").map_err(|e| anyhow!(e))?,
        other => bail!("{other} only works from the palette or a hotkey"),
    }
    Ok(0)
}

fn plan_input(home_dir: &Path, input: &str) -> Result<i32> {
    let home = load_home(home_dir, true)?;
    match plan_for(&home, input) {
        Ok(Planned::Plan(p)) => {
            println!("{}  ({})", p.title, p.outcome());
            for line in p.describe() {
                println!("  {line}");
            }
            if let Some(d) = &p.done
                && let Some(n) = &d.notice
            {
                println!("  then: “{n}”");
            }
            Ok(0)
        }
        Ok(Planned::Builtin(name, arg)) => {
            println!("built-in {name} {arg}");
            Ok(0)
        }
        Err(code) => Ok(code),
    }
}

fn list(home_dir: &Path) -> Result<i32> {
    let home = load_home(home_dir, false)?;
    let mut groups: indexmap::IndexMap<String, Vec<&invoke_core::Entry>> = indexmap::IndexMap::new();
    for e in &home.entries {
        groups.entry(e.group.clone()).or_default().push(e);
    }
    for (group, entries) in groups {
        println!("{group}");
        for e in entries {
            let left = if e.params.is_empty() { e.name.clone() } else { e.usage() };
            println!("  {left:<34} {}", e.title);
        }
        println!();
    }
    println!("Invoke");
    for (n, t) in invoke_core::model::BUILTINS {
        println!("  {n:<34} {t}");
    }
    Ok(0)
}

fn show_settings(home_dir: &Path) -> Result<i32> {
    let home = load_home(home_dir, false)?;
    let all = invoke_core::settings::all(&home);
    let width = all.iter().map(|s| s.name.chars().count()).max().unwrap_or(0) + 2;
    let mut group = "";
    for s in &all {
        if s.group != group {
            if !group.is_empty() {
                println!();
            }
            println!("{}", s.group);
            group = s.group;
        }
        println!("  {:<width$} {:<14} {}", s.name, s.value, s.detail);
    }
    println!();
    println!("Change one with: invoke set <name> [on|off|value]");
    Ok(0)
}

fn set(home: &Home, name: &str, value: &str) -> Result<i32> {
    let change = invoke_core::settings::apply(home, name, value).map_err(|e| anyhow!(e))?;
    // The running app reloads invoke.toml on its own when it changes.
    println!("{}", change.headline());
    Ok(0)
}

fn open_palette(text: &str) -> Result<i32> {
    let message = if text.is_empty() { "open".to_string() } else { format!("open {text}") };
    if invoke_win::ipc::running() {
        invoke_win::ipc::send(&message).map_err(|e| anyhow!(e))?;
        return Ok(0);
    }
    let exe = std::env::current_exe()?;
    let app = exe.with_file_name("invokew.exe");
    if !app.is_file() {
        bail!("Invoke isn't running and invokew.exe isn't next to invoke.exe");
    }
    std::process::Command::new(&app).arg("--open").spawn().with_context(|| format!("starting {}", app.display()))?;
    Ok(0)
}

fn tools(home_dir: &Path, action: ToolsCmd) -> Result<i32> {
    let home = load_home(home_dir, false)?;
    let mut log = |s: &str| println!("{s}");
    match action {
        ToolsCmd::List => {
            for t in invoke_tools::list(&home) {
                let version = t.version.unwrap_or_else(|| "-".into());
                let place = match t.path {
                    Ok(p) => paths::tilde(&p.to_string_lossy()),
                    Err(e) => format!("⚠ {e}"),
                };
                println!("{:<12} {:<14} {:<34} {}", t.name, version, t.source, place);
            }
        }
        ToolsCmd::Sync { name } => invoke_tools::sync(&home, name.as_deref(), &mut log).map_err(|e| anyhow!(e))?,
        ToolsCmd::Update { name } => invoke_tools::update(&home, name.as_deref(), &mut log).map_err(|e| anyhow!(e))?,
        ToolsCmd::Rollback { name } => invoke_tools::rollback(&home, &name, &mut log).map_err(|e| anyhow!(e))?,
        ToolsCmd::Add { name, github, asset, exe } => {
            invoke_tools::add(&home.root, &name, &github, &asset, exe.as_deref()).map_err(|e| anyhow!(e))?;
            println!("Wrote tools\\{name}.toml");
            let home = load_home(home_dir, false)?;
            invoke_tools::sync(&home, Some(&name), &mut log).map_err(|e| anyhow!(e))?;
        }
    }
    Ok(0)
}

fn doctor(home_dir: &Path) -> Result<i32> {
    let r = load(home_dir);
    let mut problems = r.diagnostics.len();
    for d in &r.diagnostics {
        println!("✗ {}", d.display_relative(home_dir));
    }
    for t in invoke_tools::doctor(&r.home) {
        match t.result {
            Ok(v) => println!("✓ {:<12} {v}", t.name),
            Err(e) => {
                problems += 1;
                println!("✗ {:<12} {e}", t.name);
            }
        }
    }
    Ok(if problems == 0 { 0 } else { 1 })
}

fn shims(home_dir: &Path, add_path: bool) -> Result<i32> {
    let home = load_home(home_dir, false)?;
    let exe = std::env::current_exe()?;
    let shim = exe.with_file_name("invoke-shim.exe");
    if !shim.is_file() {
        bail!("invoke-shim.exe isn't next to invoke.exe");
    }
    let bin = home.bin_dir();
    std::fs::create_dir_all(&bin)?;
    // Remove shims for commands that no longer exist.
    for entry in std::fs::read_dir(&bin)?.flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            let _ = std::fs::remove_file(&p);
        }
    }
    std::fs::write(bin.join("invoke.path"), exe.to_string_lossy().as_bytes())?;
    let mut made = Vec::new();
    for e in &home.entries {
        if e.kind != invoke_core::EntryKind::Command || !e.name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        std::fs::copy(&shim, bin.join(format!("{}.exe", e.name)))?;
        made.push(e.name.clone());
    }
    println!("Created {} shims in {}: {}", made.len(), paths::tilde(&bin.to_string_lossy()), made.join(", "));
    if add_path {
        if invoke_win::registry::add_to_user_path(&bin).map_err(|e| anyhow!(e))? {
            println!("Added it to your user PATH. Open a new terminal to use them.");
        } else {
            println!("It's already on your user PATH.");
        }
    } else {
        println!("Add that folder to PATH (or run “invoke shims --path”) to use them by name.");
    }
    Ok(0)
}

fn secret(action: SecretCmd) -> Result<i32> {
    match action {
        SecretCmd::Set { name } => {
            eprint!("Value for {name}: ");
            let _ = std::io::stderr().flush();
            let mut value = String::new();
            std::io::stdin().lock().read_line(&mut value)?;
            let value = value.trim_end_matches(['\r', '\n']);
            invoke_win::creds::write(&name, value).map_err(|e| anyhow!(e))?;
            eprintln!("Stored “{name}”. Use it as {{secret.{name}}}.");
        }
        SecretCmd::Delete { name } => {
            invoke_win::creds::delete(&name).map_err(|e| anyhow!(e))?;
            eprintln!("Removed “{name}”.");
        }
    }
    Ok(0)
}
