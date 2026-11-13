//! Which folder (and which selected files) the source window shows: the
//! active tab of an Explorer window, or the Desktop.

use std::path::PathBuf;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, IDispatch, IServiceProvider};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IFolderView, IFolderView2, IShellBrowser, IShellItem, IShellWindows, SID_STopLevelBrowser,
    SIGDN_FILESYSPATH, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GA_ROOT, GetAncestor};
use windows::core::{Interface, PCWSTR, w};

#[derive(Debug, Clone, Default)]
pub struct Captured {
    pub hwnd: isize,
    pub here: Option<PathBuf>,
    pub selection: Vec<PathBuf>,
}

pub fn foreground() -> isize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize }
}

/// Folder and selection of `hwnd`. Gives up after `timeout` so a busy
/// Explorer can't hold up the palette.
pub fn capture(hwnd: isize, timeout: Duration) -> Captured {
    let class = crate::window::class_name(hwnd);
    let kind = match class.as_str() {
        "CabinetWClass" | "ExploreWClass" => Kind::Explorer,
        "Progman" | "WorkerW" => Kind::Desktop,
        _ => return Captured { hwnd, ..Default::default() },
    };
    let result = crate::with_sta(timeout, move || unsafe { capture_sta(hwnd, kind) });
    let (here, selection) = result.flatten().unwrap_or_default();
    let here = here.or_else(|| match kind {
        Kind::Desktop => desktop_dir(),
        Kind::Explorer => None,
    });
    Captured { hwnd, here, selection }
}

#[derive(Clone, Copy)]
enum Kind {
    Explorer,
    Desktop,
}

fn desktop_dir() -> Option<PathBuf> {
    crate::registry::known_folder_desktop()
}

fn variant_i32(v: i32) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = v;
    }
    var
}

unsafe fn browser_of(disp: &IDispatch) -> Option<IShellBrowser> {
    unsafe {
        let sp: IServiceProvider = disp.cast().ok()?;
        sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser).ok()
    }
}

unsafe fn display_path(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

unsafe fn folder_and_selection(browser: &IShellBrowser) -> Option<(Option<PathBuf>, Vec<PathBuf>)> {
    unsafe {
        let view = browser.QueryActiveShellView().ok()?;
        let fv: IFolderView = view.cast().ok()?;
        let folder = fv.GetFolder::<IShellItem>().ok().and_then(|i| display_path(&i)).filter(|p| p.is_dir());
        let mut selection = Vec::new();
        if let Ok(fv2) = view.cast::<IFolderView2>() {
            if let Ok(items) = fv2.GetSelection(false) {
                let n = items.GetCount().unwrap_or(0);
                for i in 0..n.min(500) {
                    if let Ok(item) = items.GetItemAt(i) {
                        selection.extend(display_path(&item));
                    }
                }
            }
        }
        Some((folder, selection))
    }
}

unsafe fn capture_sta(hwnd: isize, kind: Kind) -> Option<(Option<PathBuf>, Vec<PathBuf>)> {
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        match kind {
            Kind::Desktop => {
                let mut found = 0i32;
                let disp = windows
                    .FindWindowSW(&variant_i32(CSIDL_DESKTOP as i32), &VARIANT::default(), SWC_DESKTOP, &mut found, SWFO_NEEDDISPATCH)
                    .ok()?;
                folder_and_selection(&browser_of(&disp)?)
            }
            Kind::Explorer => {
                let target = crate::hwnd(hwnd);
                // Windows 11 tabs share the top-level window; the first
                // ShellTabWindowClass child is the tab being shown.
                let active_tab: Option<HWND> = FindWindowExW(Some(target), None, w!("ShellTabWindowClass"), PCWSTR::null()).ok();
                let mut candidates = Vec::new();
                let count = windows.Count().unwrap_or(0);
                for i in 0..count {
                    let Ok(disp) = windows.Item(&variant_i32(i)) else { continue };
                    let Some(browser) = browser_of(&disp) else { continue };
                    let Ok(tab) = browser.GetWindow() else { continue };
                    if GetAncestor(tab, GA_ROOT) == target || tab == target {
                        candidates.push((tab, browser));
                    }
                }
                let chosen = match active_tab {
                    Some(active) => candidates.iter().position(|(tab, _)| *tab == active).unwrap_or(0),
                    None => 0,
                };
                let (_, browser) = candidates.get(chosen)?;
                folder_and_selection(browser)
            }
        }
    }
}
