//! `invoke init`: a starter home folder, embedded in the program so it
//! works wherever invoke.exe lives.

use anyhow::Result;
use std::path::Path;

macro_rules! starter {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../home.example/", $path)))),*]
    };
}

const FILES: &[(&str, &str)] = starter!(
    "invoke.toml",
    "aliases.toml",
    "commands/dot.toml",
    "commands/c.toml",
    "commands/note.toml",
    "commands/code.toml",
    "commands/g.toml",
    "commands/gs.toml",
    "commands/media/dl.toml",
    "commands/media/igdl.toml",
    "commands/tidy/command.toml",
    "commands/tidy/tidy.ps1",
    "tools/yt-dlp.toml",
    "tools/yt-dlp.conf",
    "tools/gallery-dl.toml",
    "tools/gallery-dl.json",
    "tools/ffmpeg.toml",
    "tools/pwsh.toml",
    "tools/uv.toml",
    "tools/claude.toml",
    "tools/code.toml",
    "tools/git.toml",
    "tools/wt.toml",
);

pub fn init(home: &Path, force: bool) -> Result<()> {
    let mut written = 0;
    let mut skipped = Vec::new();
    for (rel, text) in FILES {
        let path = home.join(rel);
        if path.exists() && !force {
            skipped.push(*rel);
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, text)?;
        written += 1;
    }
    println!("Wrote {written} files to {}.", home.display());
    if !skipped.is_empty() {
        println!("Kept {} existing file(s); use --force to overwrite them.", skipped.len());
    }
    println!("Next: “invoke check”, then “invoke tools sync” to download yt-dlp, gallery-dl, ffmpeg and uv.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_home_loads_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), false).unwrap();
        let r = invoke_core::load(dir.path());
        assert!(r.ok(), "{:#?}", r.diagnostics);
    }
}
