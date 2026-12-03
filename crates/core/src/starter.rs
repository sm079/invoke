//! The starter home folder, embedded so `invoke init` and the first run of
//! the app work wherever the programs live.

use std::path::Path;

macro_rules! starter {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../home.example/", $path)))),*]
    };
}

pub const FILES: &[(&str, &str)] = starter!(
    "invoke.toml",
    "aliases.toml",
    "commands/scp.toml",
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

/// Write the starter files. Returns how many were written and which
/// existing files were kept.
pub fn write(home: &Path, force: bool) -> std::io::Result<(usize, Vec<&'static str>)> {
    let mut written = 0;
    let mut kept = Vec::new();
    for (rel, text) in FILES {
        let path = home.join(rel);
        if path.exists() && !force {
            kept.push(*rel);
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, text)?;
        written += 1;
    }
    Ok((written, kept))
}
