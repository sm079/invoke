//! `invoke init`.

use anyhow::Result;
use std::path::Path;

pub fn init(home: &Path, force: bool) -> Result<()> {
    let (written, kept) = invoke_core::starter::write(home, force)?;
    println!("Wrote {written} files to {}.", home.display());
    if !kept.is_empty() {
        println!("Kept {} existing file(s); use --force to overwrite them.", kept.len());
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
