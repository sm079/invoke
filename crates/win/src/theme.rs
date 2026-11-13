//! The user's Windows theme: light or dark, transparency, accent colour.

use crate::registry::read_dword;

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

pub fn apps_use_light_theme() -> bool {
    read_dword(PERSONALIZE, "AppsUseLightTheme").map(|v| v != 0).unwrap_or(false)
}

pub fn transparency_enabled() -> bool {
    read_dword(PERSONALIZE, "EnableTransparency").map(|v| v != 0).unwrap_or(true)
}

/// Accent colour as Windows uses it for text and selection on the given
/// background: AccentLight2 on dark, AccentDark1 on light.
pub fn accent(dark: bool) -> Option<(u8, u8, u8)> {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    std::thread::spawn(move || {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let settings = UISettings::new().ok()?;
        let kind = if dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 };
        let c = settings.GetColorValue(kind).ok()?;
        Some((c.R, c.G, c.B))
    })
    .join()
    .ok()
    .flatten()
}
