# invoke

A small launcher for Windows.

![Invoke](assets/screenshot.png)

Aliases, commands and the tools they run all live in one folder of TOML
files. The same commands work from the palette, from `invoke run`, or straight
from a terminal.

## Install

```
pwsh -File scripts\install.ps1
```

That builds it, copies it to `%LOCALAPPDATA%\Programs\Invoke`, sets up a home
folder, downloads the pinned tools and starts it with Windows. Run it again
to update.

If you'd rather do it by hand:

```
cargo build --release
target\release\invoke.exe init
target\release\invokew.exe
```

## Home folder

```
home\
  invoke.toml     settings, vars, hotkeys
  aliases.toml    name = folder, file or URL
  commands\       one file per command
  tools\          programs invoke manages, pinned in tools.lock
```

It's picked up from `INVOKE_HOME`, a `home\` next to the binaries, or
`%APPDATA%\Invoke`.

A command looks like this:

```toml
# commands/c.toml
title = "Open project"

[params.name]
kind = "line"

[[step]]
let = { dir = '{vars.repos}\{name|filename}' }

[[step]]
mkdir = '{dir}'

[[step]]
run  = "code"
args = ['{dir}']
mode = "detached"
```

Steps are plain argument lists, not shell strings. Anything with real logic
goes in a script.

## Keys

| | |
|---|---|
| Enter | run it |
| Ctrl+Enter | the other thing (terminal in the folder, swap background/terminal) |
| Tab | complete |
| Ctrl+P | show the plan |
| Ctrl+E | open the command's file |
| Esc | clear, then hide |

Settings are just more commands: type `invoke.set` to see and flip them.

## CLI

```
invoke run <input>     run it here
invoke plan <input>    show what it would do
invoke check           validate the home folder
invoke tools sync      download pinned tools
invoke shims           put each command on PATH
invoke set             list or change settings
```

## Dev

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

MIT.
