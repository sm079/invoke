//! Settings changed by command rather than a settings window:
//! `invoke.set <name> [value]` in the palette or on a hotkey, and
//! `invoke set` in a terminal.
//!
//! Every setting lives in invoke.toml. Changes are written back with
//! `toml_edit`, so comments and layout survive, and the running app picks
//! them up like any other edit.

use indexmap::IndexMap;
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

use crate::input::split;
use crate::model::{BUILTINS, Home, Theme};

pub const APPEARANCE: &str = "Appearance";
pub const SHORTCUTS: &str = "Shortcuts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// on or off; no value flips it.
    Toggle,
    /// One of a list; no value moves to the next.
    Choice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub name: String,
    pub title: String,
    /// What it covers: the values it takes, or the keys of a shortcut.
    pub detail: String,
    pub group: &'static str,
    pub kind: Kind,
    /// The current value as shown: "on", "off", "dark".
    pub value: String,
}

/// A change worked out against the loaded settings, ready to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub title: String,
    /// The new value as shown.
    pub value: String,
    edit: Edit,
}

impl Change {
    /// "Translucent: on", "Window opacity keys: off".
    pub fn headline(&self) -> String {
        format!("{}: {}", self.title, self.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Edit {
    Translucent(bool),
    Theme(Theme),
    Hotkeys(bool),
    Shortcut { target: String, on: bool },
}

/// The command name a hotkey runs: `window.opacity +10%` → `window.opacity`.
pub fn target_of(input: &str) -> String {
    split(input).0.to_lowercase()
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Hotkey targets in the order they first appear, with their keys.
fn shortcut_keys(home: &Home) -> IndexMap<String, Vec<String>> {
    let mut targets: IndexMap<String, Vec<String>> = IndexMap::new();
    for (spec, input) in &home.hotkeys {
        targets.entry(target_of(input)).or_default().push(spec.clone());
    }
    targets
}

fn shortcut_title(home: &Home, target: &str) -> String {
    match target {
        "window.opacity" => "Window opacity keys".into(),
        "window.topmost" => "Always-on-top key".into(),
        "mouse.right-click" => "Alt+click as right-click".into(),
        "invoke.set" => "Settings keys".into(),
        _ => home
            .find(target)
            .map(|e| e.title.clone())
            .or_else(|| BUILTINS.iter().find(|(n, _)| *n == target).map(|(_, t)| t.to_string()))
            .unwrap_or_else(|| target.to_string()),
    }
}

/// Every setting with its current value: appearance first, then the master
/// shortcut switch and one entry per thing a hotkey runs.
pub fn all(home: &Home) -> Vec<Setting> {
    let mut out = vec![
        Setting {
            name: "translucent".into(),
            title: "Translucent".into(),
            detail: "Frosted glass: palette and notices blur what's behind them".into(),
            group: APPEARANCE,
            kind: Kind::Toggle,
            value: on_off(home.translucent).into(),
        },
        Setting {
            name: "theme".into(),
            title: "Theme".into(),
            detail: "system, dark or light".into(),
            group: APPEARANCE,
            kind: Kind::Choice,
            value: home.theme.name().into(),
        },
        Setting {
            name: "hotkeys".into(),
            title: "All shortcuts".into(),
            detail: "Everything in [hotkeys]; the palette hotkey always stays on".into(),
            group: SHORTCUTS,
            kind: Kind::Toggle,
            value: on_off(home.shortcuts_on).into(),
        },
    ];
    for (target, keys) in shortcut_keys(home) {
        if out.iter().any(|s| s.name == target) {
            continue;
        }
        out.push(Setting {
            title: shortcut_title(home, &target),
            detail: keys.join(" · "),
            group: SHORTCUTS,
            kind: Kind::Toggle,
            value: on_off(!home.shortcuts_off.contains(&target)).into(),
            name: target,
        });
    }
    out
}

fn parse_bool(value: &str, current: bool) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "toggle" => Some(!current),
        "on" | "true" | "yes" | "1" | "enable" | "enabled" => Some(true),
        "off" | "false" | "no" | "0" | "disable" | "disabled" => Some(false),
        _ => None,
    }
}

/// Work out what `invoke.set <name> <value>` would do, without writing.
/// No value flips an on/off setting and moves the theme to the next one.
pub fn change(home: &Home, name: &str, value: &str) -> Result<Change, String> {
    let name = name.trim().to_lowercase();
    let value = value.trim();
    let settings = all(home);
    let setting = match settings.iter().find(|s| s.name == name) {
        Some(s) => s.clone(),
        // Still listed as off but no longer bound: let it be cleared.
        None if home.shortcuts_off.contains(&name) => Setting {
            title: shortcut_title(home, &name),
            detail: String::new(),
            group: SHORTCUTS,
            kind: Kind::Toggle,
            value: "off".into(),
            name: name.clone(),
        },
        None => return Err(unknown(home, &name, &settings)),
    };
    let edit = match setting.kind {
        Kind::Choice => {
            let theme = if value.is_empty() {
                let i = Theme::ALL.iter().position(|t| *t == home.theme).unwrap_or(0);
                Theme::ALL[(i + 1) % Theme::ALL.len()]
            } else {
                *Theme::ALL
                    .iter()
                    .find(|t| t.name().eq_ignore_ascii_case(value))
                    .ok_or_else(|| format!("theme is system, dark or light, not “{value}”"))?
            };
            Edit::Theme(theme)
        }
        Kind::Toggle => {
            let current = setting.value == "on";
            let on = parse_bool(value, current).ok_or_else(|| format!("{name} is on or off, not “{value}”"))?;
            match name.as_str() {
                "translucent" => Edit::Translucent(on),
                "hotkeys" => Edit::Hotkeys(on),
                _ => Edit::Shortcut { target: name.clone(), on },
            }
        }
    };
    let shown = match &edit {
        Edit::Theme(t) => t.name().to_string(),
        Edit::Translucent(on) | Edit::Hotkeys(on) | Edit::Shortcut { on, .. } => on_off(*on).to_string(),
    };
    Ok(Change { name: setting.name, title: setting.title, value: shown, edit })
}

fn unknown(home: &Home, name: &str, settings: &[Setting]) -> String {
    let names: Vec<&str> = settings.iter().map(|s| s.name.as_str()).collect();
    let runnable = crate::model::is_builtin(name) || home.find(name).is_some();
    if runnable {
        format!("No shortcut in [hotkeys] runs {name}, so there's nothing to switch. Settings: {}", names.join(", "))
    } else {
        format!("No setting called “{name}”. Settings: {}", names.join(", "))
    }
}

/// Write a change into invoke.toml, keeping everything else as it was.
pub fn write(root: &Path, change: &Change) -> Result<(), String> {
    let path = root.join("invoke.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Couldn't read invoke.toml: {e}")),
    };
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        format!("invoke.toml has an error, so it wasn't changed: {}", e.message().lines().next().unwrap_or_default())
    })?;
    edit(&mut doc, &change.edit)?;
    // Write beside it and swap, so the app never reloads half a file.
    let tmp = root.join("invoke.toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| format!("Couldn't write invoke.toml: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't write invoke.toml: {e}")
    })
}

/// Work out a change and write it.
pub fn apply(home: &Home, name: &str, value: &str) -> Result<Change, String> {
    let c = change(home, name, value)?;
    write(&home.root, &c)?;
    Ok(c)
}

fn edit(doc: &mut DocumentMut, edit: &Edit) -> Result<(), String> {
    match edit {
        Edit::Translucent(on) => put(section(doc, "palette")?, "translucent", Value::from(*on)),
        Edit::Theme(t) => put(section(doc, "palette")?, "theme", Value::from(t.name())),
        Edit::Hotkeys(on) => put(section(doc, "shortcuts")?, "enabled", Value::from(*on)),
        Edit::Shortcut { target, on } => {
            let shortcuts = section(doc, "shortcuts")?;
            let mut off: Vec<String> = shortcuts
                .get("off")
                .and_then(Item::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            off.retain(|o| !o.trim().eq_ignore_ascii_case(target));
            if !on {
                off.push(target.clone());
            }
            put(shortcuts, "off", Value::Array(Array::from_iter(off)));
        }
    }
    Ok(())
}

/// A top-level table, created at the end of the file if it's missing.
fn section<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut dyn TableLike, String> {
    if doc.get(name).is_none() {
        let mut table = Table::new();
        if !doc.is_empty() {
            table.decor_mut().set_prefix("\n");
        }
        doc.insert(name, Item::Table(table));
    }
    doc[name].as_table_like_mut().ok_or_else(|| format!("“{name}” in invoke.toml isn't a table"))
}

/// Set a value, keeping the spacing and comment around the old one, with
/// the comment in the same column when the value's width changes.
fn put(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        let mut decor = old.decor().clone();
        if let Some(suffix) = decor.suffix().and_then(|s| s.as_str()).map(str::to_string) {
            let comment = suffix.trim_start_matches(' ');
            let pad = suffix.len() - comment.len();
            if pad > 0 && comment.starts_with('#') {
                let width = |v: &Value| {
                    let mut bare = v.clone();
                    bare.decor_mut().clear();
                    bare.to_string().chars().count() as isize
                };
                let pad = (pad as isize + width(old) - width(&value)).max(1) as usize;
                decor.set_suffix(format!("{}{comment}", " ".repeat(pad)));
            }
        }
        *value.decor_mut() = decor;
    }
    table.insert(key, Item::Value(value));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(text: &str) -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("invoke.toml"), text).unwrap();
        let r = crate::load(dir.path());
        assert!(r.ok(), "{:?}", r.diagnostics);
        (dir, r.home)
    }

    const CONFIG: &str = r#"# Settings
[palette]
hotkey = "Alt+C"   # opens the palette

[hotkeys]
"Ctrl+Space" = "window.topmost"
"Ctrl+Win+=" = "window.opacity +10%"
"Ctrl+Win+-" = "window.opacity -10%"
"Alt+LButton" = "mouse.right-click"
"#;

    fn reload(dir: &tempfile::TempDir) -> Home {
        let r = crate::load(dir.path());
        assert!(r.ok(), "{:?}", r.diagnostics);
        r.home
    }

    #[test]
    fn lists_appearance_and_each_shortcut_once() {
        let (_d, home) = home_with(CONFIG);
        let names: Vec<String> = all(&home).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["translucent", "theme", "hotkeys", "window.topmost", "window.opacity", "mouse.right-click"]);
        let opacity = all(&home).into_iter().find(|s| s.name == "window.opacity").unwrap();
        assert_eq!(opacity.detail, "Ctrl+Win+= · Ctrl+Win+-");
        assert_eq!(opacity.value, "on");
    }

    #[test]
    fn translucency_toggles() {
        let (dir, home) = home_with(CONFIG);
        assert_eq!(apply(&home, "translucent", "").unwrap().value, "on");
        let home = reload(&dir);
        assert!(home.translucent);
        assert_eq!(apply(&home, "Translucent", "off").unwrap().value, "off");
        let home = reload(&dir);
        assert!(!home.translucent);
        assert_eq!(apply(&home, "translucent", "yes").unwrap().value, "on");
        assert!(change(&home, "translucent", "70").is_err());
        assert!(change(&home, "translucent", "maybe").is_err());
    }

    #[test]
    fn edits_keep_comments_and_layout() {
        let (dir, home) = home_with(CONFIG);
        apply(&home, "translucent", "on").unwrap();
        let text = std::fs::read_to_string(dir.path().join("invoke.toml")).unwrap();
        assert!(text.starts_with("# Settings\n[palette]\nhotkey = \"Alt+C\"   # opens the palette\ntranslucent = true\n"), "{text}");
        assert!(text.contains("\"Alt+LButton\" = \"mouse.right-click\""));
        assert!(!dir.path().join("invoke.toml.tmp").exists());

        // Changing a value keeps its comment, in the same column.
        std::fs::write(dir.path().join("invoke.toml"), text.replace("translucent = true", "translucent = true   # frosted")).unwrap();
        apply(&reload(&dir), "translucent", "off").unwrap();
        let text = std::fs::read_to_string(dir.path().join("invoke.toml")).unwrap();
        assert!(text.contains("translucent = false  # frosted\n"), "{text}");
        apply(&reload(&dir), "translucent", "on").unwrap();
        let text = std::fs::read_to_string(dir.path().join("invoke.toml")).unwrap();
        assert!(text.contains("translucent = true   # frosted\n"), "{text}");
    }

    #[test]
    fn shortcuts_switch_off_and_back_on() {
        let (dir, home) = home_with(CONFIG);
        assert!(home.shortcut_on("window.opacity +10%"));
        assert_eq!(apply(&home, "window.opacity", "").unwrap().value, "off");
        let home = reload(&dir);
        assert!(!home.shortcut_on("window.opacity +10%"));
        assert!(!home.shortcut_on("Window.Opacity -10%"));
        assert!(home.shortcut_on("window.topmost"));

        apply(&home, "mouse.right-click", "off").unwrap();
        let home = reload(&dir);
        assert_eq!(home.shortcuts_off, ["window.opacity", "mouse.right-click"]);
        let text = std::fs::read_to_string(dir.path().join("invoke.toml")).unwrap();
        assert!(text.ends_with("\n[shortcuts]\noff = [\"window.opacity\", \"mouse.right-click\"]\n"), "{text}");

        apply(&home, "window.opacity", "on").unwrap();
        let home = reload(&dir);
        assert_eq!(home.shortcuts_off, ["mouse.right-click"]);
        assert!(home.shortcut_on("window.opacity +10%"));
    }

    #[test]
    fn master_switch_spares_settings_keys() {
        let (dir, home) = home_with(&format!("{CONFIG}\"Ctrl+Alt+H\" = \"invoke.set hotkeys\"\n"));
        assert_eq!(apply(&home, "hotkeys", "off").unwrap().value, "off");
        let home = reload(&dir);
        assert!(!home.shortcuts_on);
        assert!(!home.shortcut_on("window.topmost"));
        assert!(home.shortcut_on("invoke.set hotkeys"));
        apply(&home, "hotkeys", "").unwrap();
        assert!(reload(&dir).shortcut_on("window.topmost"));
    }

    #[test]
    fn theme_cycles_or_takes_a_name() {
        let (dir, home) = home_with(CONFIG);
        assert_eq!(apply(&home, "theme", "").unwrap().value, "dark");
        let home = reload(&dir);
        assert_eq!(home.theme, Theme::Dark);
        assert_eq!(apply(&home, "theme", "Light").unwrap().value, "light");
        assert!(change(&home, "theme", "blue").is_err());
    }

    #[test]
    fn unknown_names_say_what_exists() {
        let (_d, home) = home_with(CONFIG);
        let e = change(&home, "transparent", "").unwrap_err();
        assert!(e.contains("No setting called “transparent”") && e.contains("window.opacity"), "{e}");
        let e = change(&home, "invoke.quit", "off").unwrap_err();
        assert!(e.contains("No shortcut in [hotkeys] runs invoke.quit"), "{e}");
        assert!(change(&home, "window.opacity", "sometimes").is_err());
    }

    #[test]
    fn a_stale_off_entry_can_be_cleared() {
        let (dir, home) = home_with("[shortcuts]\noff = [\"gone\"]\n");
        apply(&home, "gone", "on").unwrap();
        assert!(reload(&dir).shortcuts_off.is_empty());
    }

    #[test]
    fn creates_invoke_toml_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::load(dir.path()).home;
        apply(&home, "theme", "dark").unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("invoke.toml")).unwrap(), "[palette]\ntheme = \"dark\"\n");
    }
}
