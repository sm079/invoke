//! The user's Windows theme: light or dark, transparency, accent colour.
//! Everything comes from the registry; no WinRT, so no COM apartment to
//! keep alive between calls.

use crate::registry::{read_binary, read_dword};

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const ACCENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent";

pub fn apps_use_light_theme() -> bool {
    read_dword(PERSONALIZE, "AppsUseLightTheme").map(|v| v != 0).unwrap_or(false)
}

pub fn transparency_enabled() -> bool {
    read_dword(PERSONALIZE, "EnableTransparency").map(|v| v != 0).unwrap_or(true)
}

/// Accent colour as Windows uses it for text and selection on the given
/// background: AccentLight2 on dark, AccentDark1 on light.
///
/// `AccentPalette` holds eight RGBA colours: Light3, Light2, Light1, the
/// accent itself, Dark1, Dark2, Dark3, and one more.
pub fn accent(dark: bool) -> Option<(u8, u8, u8)> {
    let palette = read_binary(ACCENT, "AccentPalette")?;
    let index = if dark { 1 } else { 4 };
    let c = palette.get(index * 4..index * 4 + 3)?;
    Some((c[0], c[1], c[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_is_stable_across_calls() {
        // Reading it repeatedly from different threads must not fault.
        let first = accent(true);
        for _ in 0..4 {
            assert_eq!(std::thread::spawn(|| accent(true)).join().unwrap(), first);
        }
    }
}
