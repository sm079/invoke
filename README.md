# Invoke

A command line for Windows that shows you what Enter will do. Press a hotkey,
type an alias or a command, and Invoke tells you what's about to happen before
it happens: which folder opens, which program runs, with which arguments.

Everything you define lives in one home folder: aliases, commands, the tools
those commands run (with pinned versions), and scripts for anything with
logic. The same definitions work from the palette, from `invoke run` and from
per-command terminal shims.

## Programs

| Program | What it is |
|---|---|
| `invokew.exe` | The app: palette, job notices, tray icon. Runs all day. |
| `invoke.exe` | The command line: run, plan, check, tools, shims, import. |
| `invoke-shim.exe` | Copied into `home\.bin` once per command so `dl …` works in any terminal. |

## Getting started

```
cargo build --release
target\release\invoke.exe init                 # starter home folder, or:
target\release\invoke.exe import-ahk <path to the AutoHotkey palette's user folder>
target\release\invoke.exe check                # validate it
target\release\invoke.exe tools sync           # download yt-dlp, gallery-dl, ffmpeg, uv
target\release\invokew.exe                     # start the app; Alt+C opens the palette
```

The app finds its home folder in this order: `INVOKE_HOME`, a `home` folder
next to the programs or up to three levels above them (so `target\release\`
inside this repository finds `home\`), then `%APPDATA%\Invoke`. `home\` is
git-ignored; it can be its own private repository.

Turn on "Start with Windows" from the tray icon.

## The home folder

```
home\
  invoke.toml        settings, vars, environment cleanup, hotkeys
  aliases.toml       name = target
  commands\          one file per command; subfolders are groups
  tools\             one manifest per program, plus each tool's own config
  tools.lock         pinned versions and SHA-256 (written by invoke tools)
  .cache\ .state\ .bin\   downloads, history and logs, shims (ignored)
```

A command declares its parameters and a straight list of steps:

```toml
# commands/media/dl.toml
title   = "Download audio"
accepts = ["url:example.com", "url:example.com"]   # pasting a link suggests this

[params.urls]
kind = "url"
many = true

[[step]]
run  = "yt-dlp"                                # a tool from tools\yt-dlp.toml
cwd  = '{vars.music}'
args = ["-x", "--audio-format", "m4a", "{urls}"]

[done]
notice = "Saved to {vars.music}"
action = { title = "Open folder", open = '{vars.music}' }
```

Programs start from argument lists, never shell strings, so there's no
quoting to get wrong. Steps can `run`, `script`, `open`, `mkdir`, `write`,
`let`, `copy` and `confirm`; anything with an `if` belongs in a script.

## Settings

There's no settings window. Type `invoke.set` in the palette to list every
setting with its current value; Enter on one flips it, and the palette stays
open so you see the change straight away. Type a value to set it outright:

```
invoke.set translucent          frosted-glass palette and notices, on or off
invoke.set theme dark           system, dark or light
invoke.set hotkeys off          every shortcut in [hotkeys] (not the palette hotkey)
invoke.set window.opacity off   just the shortcuts that run window.opacity
invoke.set mouse.right-click    flip Alt+click as right-click
```

Each shortcut in `[hotkeys]` is switched by what it runs, so the two opacity
keys go on and off together. `invoke set` does the same from a terminal, and
`invoke.set` works as a hotkey target too (`"Ctrl+Alt+H" = "invoke.set hotkeys"`);
those keys stay on when `hotkeys` is off, so one key can bring the rest back.
Changes are written into `invoke.toml` with comments kept, and the app
applies them as soon as the file changes.

## In the palette

| Keys | Action |
|---|---|
| Enter | Run the selected result. A command that needs arguments fills in its name for you. |
| Ctrl+Enter | Secondary action: a terminal in an alias's folder, or a command with background/terminal swapped |
| Shift+Enter | New line (for long notes) |
| Tab | Complete the selected name |
| ↑ ↓ | Move; ↑ in an empty input recalls history |
| Ctrl+P | Show the plan: every step and the exact arguments |
| Ctrl+E | Open the selected command's file (or the file with a config error) |
| Alt+C again | Park what's typed as a draft and start fresh; Ctrl+D brings it back |
| Alt+1…9 | Run the nth result |
| Esc | Clear, then hide |

Background jobs report progress in a notices stack above the taskbar, with
Stop, Show log and the command's follow-up action. Notices never take focus.

## Command line

```
invoke run <input>            run in this terminal (exit code passes through)
invoke run --background <in>  hand it to the app as a job with notices
invoke plan <input>           show what would happen
invoke check [--update]       validate everything and check [[example]] plans
invoke list                   commands and aliases
invoke set [name] [value]     list settings, or change one
invoke open [text]            show the palette, optionally with text typed in
invoke tools list|sync|update|rollback|add
invoke doctor                 run every tool's version check
invoke shims [--path]         per-command launchers in home\.bin
invoke secret set|delete <n>  secrets in Windows Credential Manager, used as {secret.n}
invoke import-ahk <folder>    convert the AutoHotkey palette config
```

## Development

```
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all
```

| Crate | Role |
|---|---|
| `invoke-core` | Home folder model and validation, parameter parser, templates, plans, ranking, history. No Windows APIs. |
| `invoke-win` | Hotkeys and IPC, Explorer context, ShellExecute, Job Objects, window utilities, DWM, theme, credentials, registry. |
| `invoke-run` | Executes plans: processes, jobs, logs, progress, terminal wrapper, per-tool limits. |
| `invoke-tools` | GitHub/URL downloads, SHA-256, `tools.lock`, update, rollback, doctor. |
| `invoke-cli`, `invoke-app`, `invoke-shim` | The three programs. |

## Status

Built and tested: the command model, loader and diagnostics, parser,
templates, plans and examples, ranking with frecency, the runner with jobs,
logs, progress, per-tool limits and Stop, the tool manager (exercised against
real GitHub releases), the CLI, shims, the AutoHotkey importer, and the
palette, notices and tray.

Not built yet, from the proposal:

- Ghost completion, the Ctrl+K actions menu, argument fields and path mode.
- Windows toast notifications for jobs that finish while the palette is hidden.
- Automatic update checks on each tool's `update` schedule (`invoke tools update` is manual).
- An accessibility pass with Narrator, an installer, signing and CI.

Differences from the proposal: history and frecency live in an append-only
`history.jsonl` rather than SQLite; the tray uses Slint's own tray element;
the UI lives in the app crate rather than a separate one.
