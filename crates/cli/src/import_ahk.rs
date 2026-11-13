//! `invoke import-ahk`: convert the AutoHotkey palette's `user` folder
//! (settings.ahk, commands.ahk, hotkeys.ahk) into invoke.toml and
//! aliases.toml. Commands with AutoHotkey handlers can't be converted
//! mechanically; they're listed for porting by hand.

use anyhow::{Result, bail};
use indexmap::IndexMap;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Default, Debug)]
pub struct Imported {
    pub hotkey: Option<String>,
    pub vars: IndexMap<String, String>,
    pub env_remove: Vec<String>,
    pub hotkeys: Vec<(String, String)>,
    pub aliases: Vec<Alias>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alias {
    pub name: String,
    pub target: String,
    pub verb: Option<String>,
    pub title: Option<String>,
    pub group: Option<String>,
}

pub fn import(src: &Path, home: &Path, force: bool) -> Result<()> {
    let read = |name: &str| std::fs::read_to_string(src.join(name)).unwrap_or_default();
    let (settings, commands, hotkeys) = (read("settings.ahk"), read("commands.ahk"), read("hotkeys.ahk"));
    if settings.is_empty() && commands.is_empty() && hotkeys.is_empty() {
        bail!("No settings.ahk, commands.ahk or hotkeys.ahk in {}", src.display());
    }
    let mut out = Imported::default();
    parse_settings(&settings, &mut out);
    parse_commands(&commands, &mut out);
    parse_hotkeys(&hotkeys, &mut out);

    let invoke_toml = home.join("invoke.toml");
    let aliases_toml = home.join("aliases.toml");
    for p in [&invoke_toml, &aliases_toml] {
        if p.exists() && !force {
            bail!("{} already exists; use --force to replace it", p.display());
        }
    }
    std::fs::create_dir_all(home)?;
    std::fs::write(&invoke_toml, render_settings(&out))?;
    std::fs::write(&aliases_toml, render_aliases(&out))?;
    println!(
        "Wrote {} ({} vars, {} hotkeys) and {} ({} aliases).",
        invoke_toml.display(),
        out.vars.len(),
        out.hotkeys.len(),
        aliases_toml.display(),
        out.aliases.len()
    );
    for n in &out.notes {
        println!("note: {n}");
    }
    Ok(())
}

// ------------------------------------------------------------- AHK lexing

/// Remove a `;` comment that isn't inside a string.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_ws = true;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ';' && prev_ws => return line[..i].trim_end(),
            None => {}
        }
        prev_ws = c.is_whitespace();
    }
    line.trim_end()
}

/// Split at commas that aren't inside quotes or parentheses.
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    cur.push(c);
                }
                ',' if depth == 0 => out.push(std::mem::take(&mut cur).trim().to_string()),
                _ => cur.push(c),
            },
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '`' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Escape braces so text survives as an Invoke template.
fn lit(s: &str) -> String {
    s.replace('{', "{{").replace('}', "}}")
}

const STARTUP: &str = r"{env.APPDATA}\Microsoft\Windows\Start Menu\Programs\Startup";

/// Evaluate an AutoHotkey string expression into an Invoke template.
/// Handles literals, concatenation, variables, `EnvGet`, `QuoteArg` and the
/// common `A_` folders.
pub fn eval(expr: &str, vars: &IndexMap<String, String>) -> Result<String, String> {
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let mut out = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() || c == '.' && chars.get(i + 1).is_some_and(|n| n.is_whitespace()) {
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let start = i + 1;
            let mut j = start;
            while j < chars.len() && !(chars[j] == c && chars[j - 1] != '`') {
                j += 1;
            }
            if j >= chars.len() {
                return Err(format!("unclosed string in {expr}"));
            }
            out.push_str(&lit(&unescape(&chars[start..j].iter().collect::<String>())));
            i = j + 1;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            if chars.get(i) == Some(&'(') {
                let mut depth = 0;
                let open = i;
                while i < chars.len() {
                    match chars[i] {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                let inner: String = chars[open + 1..i.min(chars.len())].iter().collect();
                i += 1;
                match ident.as_str() {
                    "EnvGet" => {
                        let name = inner.trim().trim_matches(['"', '\'']);
                        if name.eq_ignore_ascii_case("USERPROFILE") {
                            out.push('~');
                        } else {
                            out.push_str(&format!("{{env.{name}}}"));
                        }
                    }
                    "QuoteArg" => out.push_str(&eval(&inner, vars)?),
                    other => return Err(format!("{other}() can't be converted")),
                }
                continue;
            }
            match ident.as_str() {
                "A_MyDocuments" => out.push_str("~\\Documents"),
                "A_Desktop" => out.push_str("~\\Desktop"),
                "A_AppData" => out.push_str("{env.APPDATA}"),
                "A_Startup" => out.push_str(STARTUP),
                "A_Temp" => out.push_str("{env.TEMP}"),
                "A_ScriptDir" | "A_LineFile" => return Err(format!("{ident} refers to the AutoHotkey script itself")),
                v => match vars.keys().find(|k| k.eq_ignore_ascii_case(&snake(v))) {
                    Some(k) => out.push_str(&format!("{{vars.{k}}}")),
                    None => return Err(format!("unknown variable {v}")),
                },
            }
            continue;
        }
        return Err(format!("can't convert “{}”", chars[i..].iter().collect::<String>()));
    }
    Ok(out)
}

/// ProjectsDir → projects_dir, VSCode → vs_code.
pub fn snake(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push('_');
            }
        }
        out.extend(c.to_lowercase());
    }
    out
}

// ---------------------------------------------------------------- parsing

fn parse_settings(text: &str, out: &mut Imported) {
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let line = strip_comment(raw);
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Shell.DefaultDir :=") {
            match eval(v.trim(), &out.vars) {
                Ok(e) => {
                    out.vars.insert("default_dir".into(), e);
                }
                Err(e) => out.notes.push(format!("Shell.DefaultDir: {e}")),
            }
        } else if t.starts_with("Shell.Exe :=") && t.contains("pwsh") {
            out.notes.push("Shell.Exe was pwsh; [scripts] ps1 = \"pwsh\" is already the default.".into());
        } else if t.starts_with("for ") && t.contains(" in [") {
            // for name in ["A", "B", ...] EnvSet(name)
            let mut block = t.to_string();
            while !block.contains(']') {
                match lines.next() {
                    Some(l) => block.push_str(strip_comment(l)),
                    None => break,
                }
            }
            let after = &block[block.find('[').unwrap() + 1..];
            let inner = &after[..after.find(']').unwrap_or(after.len())];
            let names: Vec<String> = split_args(inner).iter().map(|s| s.trim_matches(['"', '\'']).to_string()).collect();
            let follows = block.contains("EnvSet") || lines.clone().next().is_some_and(|l| l.contains("EnvSet"));
            if follows {
                out.env_remove.extend(names);
            }
        } else if let Some(rest) = t.strip_prefix("global Settings := {") {
            let mut block = rest.to_string();
            while !block.contains('}') {
                match lines.next() {
                    Some(l) => {
                        block.push(',');
                        block.push_str(strip_comment(l));
                    }
                    None => break,
                }
            }
            let inner = &block[..block.find('}').unwrap_or(block.len())];
            for pair in split_args(inner) {
                let Some((k, v)) = pair.split_once(':') else { continue };
                let key = snake(k.trim());
                if key.is_empty() {
                    continue;
                }
                match eval(v.trim(), &out.vars) {
                    Ok(e) => {
                        out.vars.insert(key, e);
                    }
                    Err(e) => out.notes.push(format!("Settings.{}: {e}", k.trim())),
                }
            }
        }
    }
}

fn parse_commands(text: &str, out: &mut Imported) {
    let mut group: Option<String> = None;
    let mut commands = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        if let Some(c) = trimmed.strip_prefix(';') {
            let c = c.trim();
            if !c.is_empty() && c.len() < 40 && !c.starts_with('-') && !c.contains("  ") && !c.contains('(') {
                group = Some(c.to_string());
            }
            continue;
        }
        let line = strip_comment(raw);
        // Top-level variable: comfy := "…"
        if !raw.starts_with(char::is_whitespace)
            && let Some((name, value)) = line.split_once(":=")
        {
            let name = name.trim();
            if name.chars().all(|c| c.is_alphanumeric() || c == '_') && !name.is_empty() {
                match eval(value.trim(), &out.vars) {
                    Ok(e) => {
                        out.vars.insert(snake(name), e);
                    }
                    Err(e) => out.notes.push(format!("{name}: {e}")),
                }
                continue;
            }
        }
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Aliases.Add(") {
            let inner = rest.strip_suffix(')').unwrap_or(rest);
            let args = split_args(inner);
            if args.len() != 2 {
                out.notes.push(format!("Skipped: {t}"));
                continue;
            }
            let name = args[0].trim_matches(['"', '\'']).to_string();
            if args[1].contains("A_LineFile") || args[1].contains("A_ScriptDir") {
                out.aliases.push(Alias {
                    name,
                    target: "{home}".into(),
                    verb: None,
                    title: Some("Invoke home".into()),
                    group: group.clone(),
                });
                out.notes
                    .push("An alias that edited the AutoHotkey config now opens the Invoke home folder (built-in: invoke.config).".into());
                continue;
            }
            match eval(&args[1], &out.vars) {
                Ok(target) => {
                    let (verb, target) = match target.strip_prefix('*') {
                        Some(rest) => {
                            let (v, t) = rest.split_once(' ').unwrap_or((rest, ""));
                            (Some(v.to_string()), t.trim().trim_matches('"').to_string())
                        }
                        None => (None, target),
                    };
                    out.aliases.push(Alias { name, target, verb, title: None, group: group.clone() });
                }
                Err(e) => out.notes.push(format!("Alias {name}: {e}")),
            }
        } else if let Some(rest) = t.strip_prefix("Commands.Add(") {
            let pattern = split_args(rest).first().cloned().unwrap_or_default();
            commands.push(pattern.trim_matches(['"', '\'']).to_string());
        }
    }
    if !commands.is_empty() {
        out.notes.push(format!(
            "{} regex commands have AutoHotkey handlers and need porting to commands\\*.toml by hand: {}",
            commands.len(),
            commands.join("  ")
        ));
    }
}

fn parse_hotkeys(text: &str, out: &mut Imported) {
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        let Some((keys, action)) = line.split_once("::") else { continue };
        let Some(spec) = ahk_hotkey(keys.trim()) else {
            out.notes.push(format!("Hotkey {keys}: can't convert"));
            continue;
        };
        let action = action.trim();
        if action.starts_with("OpenPalette") {
            out.hotkey = Some(spec);
        } else if action.starts_with("ToggleAlwaysOnTop") {
            out.hotkeys.push((spec, "window.topmost".into()));
        } else if let Some(arg) = action.strip_prefix("AdjustTransparency(") {
            let n: f32 = arg.trim_end_matches(')').trim().parse().unwrap_or(25.0);
            let pct = (n * 100.0 / 255.0).round() as i32;
            out.hotkeys.push((spec, format!("window.opacity {pct:+}%")));
        } else if action == "RButton" && spec == "Alt+LButton" {
            out.hotkeys.push((spec, "mouse.right-click".into()));
        } else {
            out.notes.push(format!("Hotkey {keys}::{action} has no built-in equivalent"));
        }
    }
}

/// `^#=` → `Ctrl+Win+=`, `!c` → `Alt+C`.
fn ahk_hotkey(keys: &str) -> Option<String> {
    let mut mods = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        let m = match c {
            '^' => "Ctrl",
            '!' => "Alt",
            '+' => "Shift",
            '#' => "Win",
            '*' | '~' | '$' | '<' | '>' => "",
            _ => break,
        };
        if !m.is_empty() && !mods.contains(&m) {
            mods.push(m);
        }
        rest = &rest[c.len_utf8()..];
        if rest.is_empty() {
            // The last character was the key itself, e.g. "^+".
            rest = &keys[keys.len() - c.len_utf8()..];
            mods.pop();
            break;
        }
    }
    if rest.is_empty() {
        return None;
    }
    let key = if rest.chars().count() == 1 { rest.to_uppercase() } else { rest.to_string() };
    let mut order: Vec<&str> = ["Ctrl", "Alt", "Shift", "Win"].into_iter().filter(|m| mods.contains(m)).collect();
    order.push(&key);
    Some(order.join("+"))
}

// --------------------------------------------------------------- rendering

fn toml_str(s: &str) -> String {
    if !s.contains('\'') && !s.contains('\n') {
        format!("'{s}'")
    } else {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
    }
}

fn render_settings(out: &Imported) -> String {
    let mut s = String::from("# Imported from an AutoHotkey palette config.\n\n[palette]\n");
    let _ = writeln!(s, "hotkey = \"{}\"", out.hotkey.as_deref().unwrap_or("Alt+C"));
    s.push_str("\n[vars]\n");
    let width = out.vars.keys().map(String::len).max().unwrap_or(0);
    for (k, v) in &out.vars {
        let _ = writeln!(s, "{k:<width$} = {}", toml_str(v));
    }
    if !out.env_remove.is_empty() {
        s.push_str("\n[env]\n# Stripped from every process Invoke starts.\nremove = [\n");
        for n in &out.env_remove {
            let _ = writeln!(s, "  \"{n}\",");
        }
        s.push_str("]\n");
    }
    if !out.hotkeys.is_empty() {
        s.push_str("\n[hotkeys]\n");
        for (k, v) in &out.hotkeys {
            let _ = writeln!(s, "\"{k}\" = \"{v}\"");
        }
    }
    s
}

fn render_aliases(out: &Imported) -> String {
    let mut s = String::from(
        "# Imported from an AutoHotkey palette config. A string is the target; a\n# table can add a title, a verb (\"edit\", \"runas\") or a group.\n",
    );
    let mut current: Option<&str> = None;
    let width = out.aliases.iter().map(|a| a.name.len()).max().unwrap_or(0);
    for a in &out.aliases {
        if a.group.as_deref() != current {
            current = a.group.as_deref();
            let _ = writeln!(s, "\n# {}", current.unwrap_or("Aliases"));
        }
        let name =
            if a.name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') { a.name.clone() } else { format!("\"{}\"", a.name) };
        let mut fields = vec![format!("open = {}", toml_str(&a.target))];
        if let Some(t) = &a.title {
            fields.push(format!("title = \"{t}\""));
        }
        if let Some(v) = &a.verb {
            fields.push(format!("verb = \"{v}\""));
        }
        if let Some(g) = &a.group {
            fields.push(format!("group = \"{g}\""));
        }
        let _ = writeln!(s, "{name:<width$} = {{ {} }}", fields.join(", "));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_expressions() {
        let mut vars = IndexMap::new();
        vars.insert("comfy".to_string(), "D:\\Apps\\ComfyUI".to_string());
        assert_eq!(eval(r#"comfy "\output""#, &vars).unwrap(), r"{vars.comfy}\output");
        assert_eq!(eval(r#"EnvGet("USERPROFILE") "\Pictures""#, &vars).unwrap(), r"~\Pictures");
        assert_eq!(eval(r#"A_AppData "\x.txt""#, &vars).unwrap(), r"{env.APPDATA}\x.txt");
        assert_eq!(eval(r#""*edit " QuoteArg("C:\a b")"#, &vars).unwrap(), r"*edit C:\a b");
        assert!(eval("Unknown", &vars).is_err());
    }

    #[test]
    fn converts_hotkeys_and_names() {
        assert_eq!(ahk_hotkey("!c").as_deref(), Some("Alt+C"));
        assert_eq!(ahk_hotkey("^#=").as_deref(), Some("Ctrl+Win+="));
        assert_eq!(ahk_hotkey("^Space").as_deref(), Some("Ctrl+Space"));
        assert_eq!(ahk_hotkey("!LButton").as_deref(), Some("Alt+LButton"));
        assert_eq!(snake("ProjectsDir"), "projects_dir");
        assert_eq!(snake("VSCode"), "vs_code");
    }

    #[test]
    fn imports_a_config() {
        let mut out = Imported::default();
        parse_settings(
            "Shell.DefaultDir := \"D:\\Files\"\nfor name in [\"A\", \"B\",\n    \"C\"]\n    EnvSet(name)\nglobal Settings := {\n    ProjectsDir: \"D:\\Repos\",   ; where c creates\n    VSCode:      \"code\"\n}\n",
            &mut out,
        );
        parse_commands(
            "Commands.Add(\"^\\.$\", (m, ctx) => Shell.OpenTerminal(ctx.here))\n\n; Folders\nAliases.Add(\"rp\",  \"D:\\Repos\")\n\n; ComfyUI\ncomfy := \"D:\\Apps\\ComfyUI\"\nAliases.Add(\"cmo\", comfy \"\\output\")\nAliases.Add(\"cmd\", \"*edit \" QuoteArg(A_LineFile))\n",
            &mut out,
        );
        parse_hotkeys("!c::OpenPalette()   ; palette\n^#-::AdjustTransparency(-25)\n!LButton::RButton\n", &mut out);
        assert_eq!(out.vars["default_dir"], "D:\\Files");
        assert_eq!(out.vars["projects_dir"], "D:\\Repos");
        assert_eq!(out.env_remove, vec!["A", "B", "C"]);
        assert_eq!(
            out.aliases[0],
            Alias { name: "rp".into(), target: "D:\\Repos".into(), verb: None, title: None, group: Some("Folders".into()) }
        );
        assert_eq!(out.aliases[1].target, "{vars.comfy}\\output");
        assert_eq!(out.aliases[1].group.as_deref(), Some("ComfyUI"));
        assert_eq!(out.aliases[2].target, "{home}");
        assert_eq!(out.hotkey.as_deref(), Some("Alt+C"));
        assert_eq!(
            out.hotkeys,
            vec![
                ("Ctrl+Win+-".to_string(), "window.opacity -10%".to_string()),
                ("Alt+LButton".to_string(), "mouse.right-click".to_string())
            ]
        );
        assert!(out.notes.iter().any(|n| n.contains("1 regex commands")));

        // The result loads as a home folder.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("invoke.toml"), render_settings(&out)).unwrap();
        std::fs::write(dir.path().join("aliases.toml"), render_aliases(&out)).unwrap();
        let r = invoke_core::load(dir.path());
        assert!(r.ok(), "{:?}\n{}", r.diagnostics, render_aliases(&out));
        assert_eq!(r.home.find("cmo").unwrap().group, "ComfyUI");
    }
}
