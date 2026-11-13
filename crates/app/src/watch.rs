//! Reload on save: file-system notifications for the home folder, with no
//! polling. Changes under .state, .cache and .bin are ignored.

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use std::path::Path;

pub struct Watcher {
    _inner: RecommendedWatcher,
}

pub fn watch(root: &Path, on_change: impl Fn() + Send + 'static) -> notify::Result<Watcher> {
    let root_owned = root.to_path_buf();
    let mut inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        let relevant = event.paths.iter().any(|p| {
            let rel = p.strip_prefix(&root_owned).unwrap_or(p);
            let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().to_string()).unwrap_or_default();
            !matches!(first.as_str(), ".state" | ".cache" | ".bin" | ".git")
        });
        if relevant {
            on_change();
        }
    })?;
    inner.watch(root, RecursiveMode::Recursive)?;
    Ok(Watcher { _inner: inner })
}
