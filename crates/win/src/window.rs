//! Window utilities: focus, placement, always-on-top, opacity, DWM styling.

use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hwnd;

pub fn is_window(raw: isize) -> bool {
    raw != 0 && unsafe { IsWindow(Some(hwnd(raw))).as_bool() }
}

pub fn class_name(raw: isize) -> String {
    if raw == 0 {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd(raw), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn title(raw: isize) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd(raw), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Bring a window to the front and give it focus.
pub fn activate(raw: isize) -> bool {
    if !is_window(raw) {
        return false;
    }
    let target = hwnd(raw);
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        if SetForegroundWindow(target).as_bool() {
            return true;
        }
        // Windows refuses focus changes from background processes; borrow
        // the foreground thread's input state for a moment.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = BringWindowToTop(target);
        let ok = SetForegroundWindow(target).as_bool();
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
        ok
    }
}

/// Work area of a monitor in physical pixels, and its scale factor.
#[derive(Debug, Clone, Copy)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

fn work_area_of(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> WorkArea {
    unsafe {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r: RECT = info.rcWork;
        WorkArea { left: r.left, top: r.top, width: r.right - r.left, height: r.bottom - r.top, scale: dx as f32 / 96.0 }
    }
}

/// Work area of the monitor holding `raw`, or the one under the cursor.
pub fn work_area(raw: isize) -> WorkArea {
    unsafe {
        if is_window(raw) && !matches!(class_name(raw).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
            return work_area_of(MonitorFromWindow(hwnd(raw), MONITOR_DEFAULTTONEAREST));
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        work_area_of(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST))
    }
}

/// Toggle always-on-top. Returns the new state.
pub fn toggle_topmost(raw: isize) -> Option<bool> {
    if !is_window(raw) {
        return None;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE) as u32;
        let on = ex & WS_EX_TOPMOST.0 == 0;
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(hwnd(raw), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).ok()?;
        Some(on)
    }
}

/// Lowest opacity, so a window can't vanish entirely (about 12%).
const MIN_ALPHA: i32 = 30;

/// Make a window more (positive) or less opaque by `percent`. Returns the
/// new opacity in percent.
pub fn adjust_opacity(raw: isize, percent: i32) -> Option<u8> {
    if !is_window(raw) {
        return None;
    }
    unsafe {
        let h = hwnd(raw);
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let layered = ex as u32 & WS_EX_LAYERED.0 != 0;
        let mut alpha = 255u8;
        if layered {
            let mut a = 0u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut flags)).is_ok() && flags.0 & LWA_ALPHA.0 != 0 {
                alpha = a;
            }
        }
        let next = next_alpha(alpha as i32, percent);
        if next >= 255 {
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize));
        } else {
            if !layered {
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
            }
            SetLayeredWindowAttributes(h, COLORREF(0), next as u8, LWA_ALPHA).ok()?;
        }
        Some(((next * 100 + 127) / 255) as u8)
    }
}

pub fn next_alpha(current: i32, percent: i32) -> i32 {
    (current + percent * 255 / 100).clamp(MIN_ALPHA, 255)
}

/// Rounded corners and dark title-bar colours for an undecorated popup;
/// `tool` keeps it off the taskbar and Alt+Tab. It appears and disappears
/// at once: DWM draws no backdrop blur or shadow during its fade, so they
/// would pop in a quarter of a second after the window.
pub fn style_popup(raw: isize, dark: bool, tool: bool) {
    unsafe {
        let h = hwnd(raw);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
        let dark_flag: i32 = dark as i32;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_flag as *const _ as _, 4);
        let no_fade: i32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &no_fade as *const _ as _, 4);
        if tool {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize));
        }
    }
}

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    /// Tint as 0xAABBGGRR.
    gradient: u32,
    animation: u32,
}

#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

type SetWindowCompositionAttribute = unsafe extern "system" fn(windows::Win32::Foundation::HWND, *mut CompositionData) -> i32;

/// Frosted glass: an acrylic blur of whatever is behind the window, seen
/// through the parts it draws transparent, with `tint` (r, g, b, alpha) laid
/// over the blur. `None` turns it off.
///
/// This is user32's SetWindowCompositionAttribute, which the shell uses for
/// the same effect but doesn't document. Unlike the documented system
/// backdrop it stays on when the window isn't active (notices never are),
/// and it doesn't need the frame extended into the window, which makes DWM
/// draw caption buttons over a frameless one. Windows draws it solid while
/// transparency effects or energy saver are on.
pub fn acrylic(raw: isize, tint: Option<(u8, u8, u8, u8)>) -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{s, w};
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    if !is_window(raw) {
        return false;
    }
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return false };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return false };
        let set: SetWindowCompositionAttribute = std::mem::transmute(f);
        let mut policy = match tint {
            Some((r, g, b, a)) => AccentPolicy {
                state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                // Use the gradient colour as the tint.
                flags: 2,
                gradient: (a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32,
                animation: 0,
            },
            None => AccentPolicy { state: ACCENT_DISABLED, flags: 0, gradient: 0, animation: 0 },
        };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut _ as *mut core::ffi::c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        set(hwnd(raw), &mut data) != 0
    }
}

/// Never take focus (for notices).
pub fn make_no_activate(raw: isize) {
    unsafe {
        let h = hwnd(raw);
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) as isize);
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

pub fn show_no_activate(raw: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(raw), SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd(raw), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

pub fn hide(raw: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(raw), SW_HIDE);
    }
}

pub fn set_topmost(raw: isize) {
    unsafe {
        let _ = SetWindowPos(hwnd(raw), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_steps() {
        assert_eq!(next_alpha(255, -10), 230);
        assert_eq!(next_alpha(100, 10), 125);
        assert_eq!(next_alpha(240, 10), 255);
        assert_eq!(next_alpha(40, -10), 30);
    }
}
