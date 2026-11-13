//! `invoke check`: validate the home folder and every `[[example]]`.

use anyhow::Result;
use std::path::Path;

use invoke_core::input::{Resolution, resolve};
use invoke_core::plan::{Context, build};
use invoke_core::{Home, load};

pub fn check(home_dir: &Path, update: bool) -> Result<i32> {
    let r = load(home_dir);
    let home = &r.home;
    let mut problems = 0;
    for d in &r.diagnostics {
        println!("✗ {}", d.display_relative(home_dir));
        problems += 1;
    }

    let mut checked = 0;
    let mut updated = 0;
    for entry in &home.entries {
        if entry.examples.is_empty() {
            continue;
        }
        let mut new_expects: Vec<Option<String>> = Vec::new();
        for ex in &entry.examples {
            checked += 1;
            let rel = entry.file.strip_prefix(home_dir).unwrap_or(&entry.file).display().to_string();
            let sig = match signature(home, &ex.input) {
                Ok(s) => s,
                Err(e) => {
                    println!("✗ {rel}, line {}: example “{}”: {e}", ex.line, first_line(&ex.input));
                    problems += 1;
                    new_expects.push(ex.expect.clone());
                    continue;
                }
            };
            match &ex.expect {
                Some(expect) if normalize(expect) == normalize(&sig) => new_expects.push(Some(expect.clone())),
                Some(expect) if !update => {
                    problems += 1;
                    println!("✗ {rel}, line {}: example “{}” plans differently now", ex.line, first_line(&ex.input));
                    for l in diff(expect, &sig) {
                        println!("    {l}");
                    }
                    new_expects.push(Some(expect.clone()));
                }
                _ => new_expects.push(Some(sig)),
            }
        }
        let changed = entry
            .examples
            .iter()
            .zip(&new_expects)
            .any(|(e, n)| e.expect.as_ref().map(|x| normalize(x)) != n.as_ref().map(|x| normalize(x)));
        if update && changed {
            write_expects(&entry.file, &new_expects)?;
            updated += 1;
        }
    }

    if problems == 0 {
        println!("✓ {} entries, {} tools, {} examples", home.entries.len(), home.tools.len(), checked);
    }
    if updated > 0 {
        println!("Updated examples in {updated} file(s).");
    }
    let missing_expect = home.entries.iter().flat_map(|e| &e.examples).filter(|e| e.expect.is_none()).count();
    if missing_expect > 0 && !update {
        println!("{missing_expect} example(s) have no expect yet; “invoke check --update” records them.");
    }
    Ok(if problems == 0 { 0 } else { 1 })
}

fn signature(home: &Home, input: &str) -> Result<String, String> {
    let ctx = Context { here: Some(home.root.join("example-folder")), ..Default::default() };
    match resolve(home, input) {
        Resolution::Entry { entry, args, input } => {
            build(home, entry, &args, &ctx, &input).map(|p| p.signature(&home.root)).map_err(|e| e.to_string())
        }
        Resolution::Invalid { error, .. } => Err(error.to_string()),
        Resolution::Unknown(w) => Err(format!("no command called {w}")),
        _ => Err("not a command".into()),
    }
}

fn normalize(s: &str) -> String {
    s.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

fn diff(old: &str, new: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (old_n, new_n) = (normalize(old), normalize(new));
    let old: Vec<&str> = old_n.lines().collect();
    let new: Vec<&str> = new_n.lines().collect();
    for l in &old {
        if !new.contains(l) {
            out.push(format!("- {l}"));
        }
    }
    for l in &new {
        if !old.contains(l) {
            out.push(format!("+ {l}"));
        }
    }
    out
}

/// Rewrite the `expect` of each `[[example]]`, keeping everything else.
fn write_expects(file: &Path, expects: &[Option<String>]) -> Result<()> {
    let text = std::fs::read_to_string(file)?;
    let mut doc: toml_edit::DocumentMut = text.parse()?;
    if let Some(arr) = doc.get_mut("example").and_then(|i| i.as_array_of_tables_mut()) {
        for (table, expect) in arr.iter_mut().zip(expects) {
            if let Some(e) = expect {
                let mut v = toml_edit::Value::from(format!("\n{}\n", normalize(e)));
                // Multi-line literal strings keep backslashes readable.
                if !e.contains("'''") {
                    let repr = format!("'''\n{}\n'''", normalize(e));
                    if let Ok(parsed) = repr.parse::<toml_edit::Value>() {
                        v = parsed;
                    }
                }
                table.insert("expect", toml_edit::Item::Value(v));
            }
        }
    }
    std::fs::write(file, doc.to_string())?;
    Ok(())
}
