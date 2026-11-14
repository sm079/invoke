//! Turning the home folder and what's typed into rows for the palette.

use indexmap::IndexMap;
use std::path::Path;

use invoke_core::history::Usage;
use invoke_core::input::{Resolution, recognizers, resolve, split};
use invoke_core::matcher::{Item, ItemKind, Ranker};
use invoke_core::model::{BUILTINS, EntryKind, StepDef};
use invoke_core::plan::{Context, Step, build};
use invoke_core::settings::{self, Setting};
use invoke_core::{Args, Entry, Home, Mode};

use crate::Row;

/// What Enter does on a row.
#[derive(Debug, Clone)]
pub enum Act {
    /// Run an entry. `input` is the full typed input when it was matched
    /// exactly, otherwise just the name.
    Entry {
        name: String,
        input: String,
    },
    Recent(String),
    Pwsh(String),
    Builtin(String, String),
    Search(String),
    CreateAlias(String),
}

#[derive(Default)]
pub struct View {
    pub rows: Vec<Row>,
    pub acts: Vec<Option<Act>>,
    pub message: String,
}

impl View {
    fn header(&mut self, title: &str) {
        self.rows.push(Row { header: true, title: title.into(), ..Default::default() });
        self.acts.push(None);
    }

    fn item(&mut self, row: Row, act: Act) {
        self.rows.push(row);
        self.acts.push(Some(act));
    }

    pub fn first_item(&self) -> i32 {
        self.acts.iter().position(Option::is_some).map(|i| i as i32).unwrap_or(-1)
    }
}

pub fn items(home: &Home) -> Vec<Item> {
    let mut items: Vec<Item> = home
        .entries
        .iter()
        .map(|e| Item {
            name: e.name.clone(),
            title: e.title.clone(),
            group: e.group.clone(),
            kind: if e.kind == EntryKind::Alias { ItemKind::Alias } else { ItemKind::Command },
        })
        .collect();
    items.extend(BUILTINS.iter().filter(|(n, _)| *n != "mouse.right-click").map(|(n, t)| Item {
        name: n.to_string(),
        title: t.to_string(),
        group: "Invoke".into(),
        kind: ItemKind::Builtin,
    }));
    items
}

fn key_parts(name: &str, matched: &[usize]) -> (String, String) {
    let prefix = matched.iter().enumerate().take_while(|(i, m)| *i == **m).count();
    let split = name.char_indices().nth(prefix).map(|(i, _)| i).unwrap_or(name.len());
    (name[..split].to_string(), name[split..].to_string())
}

/// What an alias opens, and how to show it.
fn alias_target(home: &Home, entry: &Entry, ctx: &Context) -> Option<String> {
    let plan = build(home, entry, &Args::new(), ctx, &entry.name).ok()?;
    plan.steps.iter().find_map(|s| match s {
        Step::Open { target, .. } => Some(target.clone()),
        _ => None,
    })
}

fn target_kind(target: &str) -> (&'static str, &'static str) {
    if invoke_core::text::looks_like_url(target) {
        return ("web", "Link");
    }
    let p = Path::new(target);
    if p.is_dir() {
        return ("folder", "Folder");
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let is_path = target.contains(['\\', '/', ':']);
    match ext.as_str() {
        _ if is_path && !p.exists() => ("alert", "Not found"),
        "exe" | "bat" | "cmd" | "lnk" | "msc" => ("app", "App"),
        "" if !p.exists() => ("app", "Program"),
        _ => ("file", "File"),
    }
}

fn command_icon(entry: &Entry) -> &'static str {
    for s in &entry.steps {
        match s {
            StepDef::Script { .. } => return "code",
            StepDef::Run { mode: Mode::Detached, .. } => return "app",
            StepDef::Run { mode: Mode::Terminal, .. } => return "term",
            StepDef::Run { mode: Mode::Job, .. } => return if entry.group.to_lowercase().contains("media") { "music" } else { "bolt" },
            StepDef::Open { target, .. } if target.source.contains("://") => return "web",
            _ => {}
        }
    }
    "bolt"
}

pub fn entry_row(home: &Home, entry: &Entry, ctx: &Context, matched: &[usize], big: bool) -> Row {
    let (key_hl, key_rest) = key_parts(&entry.name, matched);
    let (icon, detail, meta) = match entry.kind {
        EntryKind::Alias => match alias_target(home, entry, ctx) {
            Some(t) => {
                let (icon, meta) = target_kind(&t);
                (icon, invoke_core::paths::tilde(&t), meta.to_string())
            }
            None => ("folder", "Needs a folder".to_string(), String::new()),
        },
        EntryKind::Command => {
            let detail = if !entry.params.is_empty() { entry.usage() } else { entry.help.clone().unwrap_or_default() };
            (command_icon(entry), detail, String::new())
        }
    };
    Row {
        header: false,
        big,
        title: entry.title.clone().into(),
        detail: detail.into(),
        meta: meta.into(),
        running: false,
        key_hl: key_hl.into(),
        key_rest: key_rest.into(),
        icon: icon.into(),
    }
}

fn builtin_row(name: &str, title: &str, matched: &[usize]) -> Row {
    let (hl, rest) = key_parts(name, matched);
    let icon = if name.starts_with("window.") { "window" } else { "gear" };
    Row {
        title: title.into(),
        detail: "Built in".into(),
        key_hl: hl.into(),
        key_rest: rest.into(),
        icon: icon.into(),
        ..Default::default()
    }
}

fn ago(t: u64) -> String {
    let s = invoke_core::history::now().saturating_sub(t);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

pub fn build_view(home: &Home, query: &str, ctx: &Context, usage: &Usage, ranker: &mut Ranker) -> View {
    let mut view = View::default();
    let trimmed = query.trim();

    if trimmed.is_empty() {
        if let Some(here) = &ctx.here {
            let name = here.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| here.to_string_lossy().to_string());
            let mut local: Vec<&Entry> = home.entries.iter().filter(|e| e.needs_here || e.name == ".").collect();
            local.sort_by(|a, b| usage.score(&b.name).partial_cmp(&usage.score(&a.name)).unwrap_or(std::cmp::Ordering::Equal));
            if !local.is_empty() {
                view.header(&format!("In {name}"));
                for e in local.into_iter().take(4) {
                    let row = entry_row(home, e, ctx, &[], false);
                    view.item(row, Act::Entry { name: e.name.clone(), input: e.name.clone() });
                }
            }
        }
        let recent: Vec<_> = usage.recent.iter().filter(|r| home.find(&r.name).is_some()).take(5).collect();
        if !recent.is_empty() {
            view.header("Recent");
            for r in recent {
                let entry = home.find(&r.name).unwrap();
                let mut row = entry_row(home, entry, ctx, &[], false);
                let args = split(&r.input).1.trim();
                let shown = if args.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", invoke_core::text::truncate(&invoke_core::text::collapse_whitespace(args), 60))
                };
                row.detail = format!("{shown}{}", ago(r.t)).into();
                if r.ok == Some(false) {
                    row.meta = "failed".into();
                }
                view.item(row, Act::Recent(r.input.clone()));
            }
        }
        if view.rows.is_empty() {
            let mut all: Vec<&Entry> = home.entries.iter().collect();
            all.sort_by(|a, b| a.group.cmp(&b.group).then(a.name.cmp(&b.name)));
            view.header("Commands");
            for e in all.into_iter().take(8) {
                let row = entry_row(home, e, ctx, &[], false);
                view.item(row, Act::Entry { name: e.name.clone(), input: e.name.clone() });
            }
        }
        return view;
    }

    if let Some(script) = trimmed.strip_prefix('>') {
        let dir = ctx.here.as_ref().map(|h| invoke_core::paths::tilde(&h.to_string_lossy())).unwrap_or_else(|| "the default folder".into());
        view.header("PowerShell");
        let row = Row {
            title: "Run in PowerShell".into(),
            detail: format!("{} · in {dir}", script.trim()).into(),
            icon: "term".into(),
            key_hl: ">".into(),
            ..Default::default()
        };
        view.item(row, Act::Pwsh(script.trim().to_string()));
        return view;
    }

    let (first, after) = split(trimmed);
    if first.eq_ignore_ascii_case("invoke.set") {
        return settings_view(home, after);
    }

    let items = items(home);
    let here = ctx.here.as_ref().map(|h| h.to_string_lossy().to_string());
    let hits = ranker.rank(trimmed, &items, usage, here.as_deref(), 8);
    let (word, rest) = split(trimmed);

    if hits.is_empty() {
        if let Some(entry) = recognizers(home, trimmed).into_iter().next() {
            view.header("For this link");
            let row = entry_row(home, entry, ctx, &[], true);
            view.item(row, Act::Entry { name: entry.name.clone(), input: format!("{} {trimmed}", entry.name) });
            return view;
        }
        view.message = format!("No command or alias called “{word}”.");
        let text = trimmed.to_string();
        view.header(&format!("Use “{}” anyway", invoke_core::text::truncate(&text, 40)));
        if home.find("g").is_some() {
            view.item(
                Row {
                    title: "Search the web".into(),
                    detail: format!("g {text}").into(),
                    icon: "web".into(),
                    key_hl: "g".into(),
                    ..Default::default()
                },
                Act::Search(text.clone()),
            );
        }
        let dir = here.as_deref().map(invoke_core::paths::tilde).unwrap_or_else(|| "the default folder".into());
        view.item(
            Row {
                title: "Run in PowerShell".into(),
                detail: format!("{text} · in {dir}").into(),
                icon: "term".into(),
                key_hl: ">".into(),
                ..Default::default()
            },
            Act::Pwsh(text.clone()),
        );
        if rest.trim().is_empty() && !word.contains(['\\', '/', ':']) {
            view.item(
                Row {
                    title: format!("Create alias “{word}”…").into(),
                    detail: "Adds it to aliases.toml and opens the file".into(),
                    icon: "plus".into(),
                    ..Default::default()
                },
                Act::CreateAlias(word.to_string()),
            );
        }
        return view;
    }

    // Exact match first, then the rest grouped in order of first appearance.
    let mut groups: IndexMap<String, Vec<&invoke_core::matcher::Hit>> = IndexMap::new();
    for hit in &hits {
        if hit.exact {
            continue;
        }
        groups.entry(items[hit.index].group.clone()).or_default().push(hit);
    }
    if let Some(hit) = hits.iter().find(|h| h.exact) {
        view.header("Best match");
        push_hit(home, &mut view, &items[hit.index], hit, ctx, true, Some(trimmed));
        if !rest.trim().is_empty()
            && let Resolution::Invalid { error, entry } = resolve(home, trimmed)
        {
            view.message = format!("{error}. Usage: {}", entry.usage());
        }
    }
    for (group, hits) in groups {
        view.header(&group);
        for hit in hits {
            push_hit(home, &mut view, &items[hit.index], hit, ctx, false, None);
        }
    }
    view
}

fn push_hit(home: &Home, view: &mut View, item: &Item, hit: &invoke_core::matcher::Hit, ctx: &Context, big: bool, typed: Option<&str>) {
    match item.kind {
        ItemKind::Builtin => {
            let arg = typed.map(|t| split(t).1.trim().to_string()).unwrap_or_default();
            view.item(builtin_row(&item.name, &item.title, &hit.indices), Act::Builtin(item.name.clone(), arg));
        }
        _ => {
            let Some(entry) = home.find(&item.name) else { return };
            let row = entry_row(home, entry, ctx, &hit.indices, big);
            let input = typed.map(str::to_string).unwrap_or_else(|| entry.name.clone());
            view.item(row, Act::Entry { name: entry.name.clone(), input });
        }
    }
}

fn setting_row(s: &Setting, typed: &str) -> Row {
    let typed = typed.to_lowercase();
    let (hl, rest) = if !typed.is_empty() && s.name.starts_with(&typed) { s.name.split_at(typed.len()) } else { ("", s.name.as_str()) };
    let icon = match s.name.as_str() {
        "translucent" => "layers",
        n if n.starts_with("window.") => "window",
        _ => "gear",
    };
    Row {
        title: s.title.clone().into(),
        detail: s.detail.clone().into(),
        meta: s.value.clone().into(),
        key_hl: hl.into(),
        key_rest: rest.into(),
        icon: icon.into(),
        ..Default::default()
    }
}

/// `invoke.set …`: every setting with its value, narrowed by what's typed.
/// Enter flips the selected one; a typed value shows exactly what it sets.
pub fn settings_view(home: &Home, rest: &str) -> View {
    let mut view = View::default();
    let (name, value) = split(rest.trim());
    let all = settings::all(home);
    let set = |name: &str, value: &str| Act::Builtin("invoke.set".into(), format!("{name} {value}").trim().to_string());

    if !value.trim().is_empty() {
        let current = all.iter().find(|s| s.name.eq_ignore_ascii_case(name));
        match settings::change(home, name, value) {
            Ok(c) => {
                view.header("Change");
                let mut row = setting_row(current.unwrap_or(&all[0]), name);
                row.detail = format!("Enter sets it to {}", c.value).into();
                view.item(row, set(&c.name, value.trim()));
            }
            Err(e) => {
                view.message = e;
                if let Some(s) = current {
                    view.header(s.group);
                    view.item(setting_row(s, name), set(&s.name, ""));
                }
            }
        }
        return view;
    }

    let filter = name.to_lowercase();
    let mut group = "";
    for s in all.iter().filter(|s| s.name.contains(&filter) || s.title.to_lowercase().contains(&filter)) {
        if s.group != group {
            view.header(s.group);
            group = s.group;
        }
        view.item(setting_row(s, &filter), set(&s.name, ""));
    }
    if view.rows.is_empty() {
        view.message = format!("No setting matches “{name}”.");
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("invoke.toml"),
            "[palette]\ntranslucent = true\n\
             [hotkeys]\n\"Ctrl+Win+=\" = \"window.opacity +10%\"\n\"Alt+LButton\" = \"mouse.right-click\"\n\
             [shortcuts]\noff = [\"mouse.right-click\"]\n",
        )
        .unwrap();
        let r = invoke_core::load(dir.path());
        assert!(r.ok(), "{:?}", r.diagnostics);
        (dir, r.home)
    }

    fn titles(v: &View) -> Vec<String> {
        v.rows.iter().map(|r| if r.header { format!("# {}", r.title) } else { format!("{} = {}", r.title, r.meta) }).collect()
    }

    #[test]
    fn lists_settings_with_values() {
        let (_d, home) = home();
        let v = build_view(&home, "invoke.set ", &Context::default(), &Usage::default(), &mut Ranker::default());
        assert_eq!(
            titles(&v),
            [
                "# Appearance",
                "Translucent = on",
                "Theme = system",
                "# Shortcuts",
                "All shortcuts = on",
                "Window opacity keys = on",
                "Alt+click as right-click = off",
            ]
        );
        let Some(Act::Builtin(name, arg)) = &v.acts[1] else { panic!() };
        assert_eq!((name.as_str(), arg.as_str()), ("invoke.set", "translucent"));
    }

    #[test]
    fn narrows_by_name_or_title_and_previews_a_value() {
        let (_d, home) = home();
        let v = build_view(&home, "invoke.set click", &Context::default(), &Usage::default(), &mut Ranker::default());
        assert_eq!(titles(&v), ["# Shortcuts", "Alt+click as right-click = off"]);

        let v = build_view(&home, "invoke.set translucent off", &Context::default(), &Usage::default(), &mut Ranker::default());
        assert_eq!(v.rows[1].detail.as_str(), "Enter sets it to off");
        let Some(Act::Builtin(_, arg)) = &v.acts[1] else { panic!() };
        assert_eq!(arg, "translucent off");

        let v = build_view(&home, "invoke.set translucent 50", &Context::default(), &Usage::default(), &mut Ranker::default());
        assert!(v.message.contains("on or off"), "{}", v.message);
    }
}
