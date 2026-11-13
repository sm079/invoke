//! Global hotkeys, the Alt+click remap and IPC, all on one thread with a
//! message-only window. `RegisterHotKey` needs a thread that pumps messages,
//! and Slint's event loop doesn't surface thread messages, so this thread
//! owns them and reports through a callback.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::ipc::{COPYDATA_MAGIC, WINDOW_CLASS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Key(Hotkey),
    /// Alt+left click sends a right click.
    AltClick,
}

/// Parse "Ctrl+Win+=", "Alt+C", "Ctrl+Space", "Alt+LButton".
pub fn parse(spec: &str) -> Result<Binding, String> {
    let parts: Vec<&str> = if spec.ends_with("++") {
        let mut v: Vec<&str> = spec[..spec.len() - 2].split('+').collect();
        v.push("+");
        v
    } else {
        spec.split('+').collect()
    };
    let (key, mods) = parts.split_last().ok_or_else(|| format!("“{spec}” isn't a hotkey"))?;
    let mut modifiers = 0u32;
    for m in mods {
        modifiers |= match m.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL.0,
            "alt" => MOD_ALT.0,
            "shift" => MOD_SHIFT.0,
            "win" | "super" => MOD_WIN.0,
            other => return Err(format!("“{other}” in “{spec}” isn't a modifier. Use Ctrl, Alt, Shift or Win.")),
        };
    }
    let key = key.trim();
    if key.eq_ignore_ascii_case("LButton") {
        if modifiers == MOD_ALT.0 {
            return Ok(Binding::AltClick);
        }
        return Err(format!("“{spec}”: Alt+LButton is the only mouse binding."));
    }
    let vk = key_code(key).ok_or_else(|| format!("“{key}” in “{spec}” isn't a key name"))?;
    if modifiers == 0 {
        return Err(format!("“{spec}” needs at least one of Ctrl, Alt, Shift or Win."));
    }
    Ok(Binding::Key(Hotkey { modifiers, vk, text: spec.to_string() }))
}

fn key_code(key: &str) -> Option<u32> {
    let upper = key.to_ascii_uppercase();
    if upper.len() == 1 {
        let c = upper.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
        return Some(match c {
            '=' | '+' => 0xBB,
            '-' | '_' => 0xBD,
            ',' => 0xBC,
            '.' => 0xBE,
            '/' => 0xBF,
            ';' => 0xBA,
            '`' => 0xC0,
            '[' => 0xDB,
            '\\' => 0xDC,
            ']' => 0xDD,
            '\'' => 0xDE,
            _ => return None,
        });
    }
    if let Some(n) = upper.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x70 + n - 1);
        }
    }
    Some(match upper.as_str() {
        "SPACE" => 0x20,
        "ENTER" | "RETURN" => 0x0D,
        "TAB" => 0x09,
        "ESC" | "ESCAPE" => 0x1B,
        "BACKSPACE" => 0x08,
        "DELETE" | "DEL" => 0x2E,
        "INSERT" | "INS" => 0x2D,
        "HOME" => 0x24,
        "END" => 0x23,
        "PGUP" | "PAGEUP" => 0x21,
        "PGDN" | "PAGEDOWN" => 0x22,
        "UP" => 0x26,
        "DOWN" => 0x28,
        "LEFT" => 0x25,
        "RIGHT" => 0x27,
        "PAUSE" => 0x13,
        "PRINTSCREEN" => 0x2C,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub enum Event {
    /// Binding index, and the window that was in front when it fired.
    Hotkey { index: usize, foreground: isize },
    /// A binding couldn't be registered (usually: another program has it).
    Failed { index: usize, message: String },
    /// Text sent by `invoke.exe` through `WM_COPYDATA`.
    Ipc(String),
}

type Callback = Box<dyn Fn(Event) + Send>;

static CALLBACK: Mutex<Option<Callback>> = Mutex::new(None);
static PENDING: Mutex<Vec<Binding>> = Mutex::new(Vec::new());
static REMAP: AtomicBool = AtomicBool::new(false);
static REMAPPING: AtomicBool = AtomicBool::new(false);
static HOOK: AtomicIsize = AtomicIsize::new(0);
const WM_APPLY: u32 = WM_APP + 1;

fn emit(e: Event) {
    if let Ok(cb) = CALLBACK.lock() {
        if let Some(cb) = cb.as_ref() {
            cb(e);
        }
    }
}

pub struct Service {
    hwnd: isize,
}

impl Service {
    /// Start the hotkey thread. `on_event` runs on that thread.
    pub fn start(on_event: impl Fn(Event) + Send + 'static) -> Result<Service, String> {
        *CALLBACK.lock().unwrap() = Some(Box::new(on_event));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("invoke-hotkeys".into())
            .spawn(move || unsafe { run(tx) })
            .map_err(|e| e.to_string())?;
        let hwnd = rx.recv().map_err(|e| e.to_string())??;
        Ok(Service { hwnd })
    }

    /// Replace all bindings. Indexes in events refer to this list.
    pub fn set_bindings(&self, bindings: Vec<Binding>) {
        *PENDING.lock().unwrap() = bindings;
        unsafe {
            let _ = PostMessageW(Some(crate::hwnd(self.hwnd)), WM_APPLY, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn run(tx: std::sync::mpsc::Sender<Result<isize, String>>) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            let _ = tx.send(Err("GetModuleHandleW failed".into()));
            return;
        };
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: module.into(), lpszClassName: WINDOW_CLASS, ..Default::default() };
        RegisterClassW(&class);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS,
            w!("Invoke"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(Err(e.message()));
                return;
            }
        };
        let _ = tx.send(Ok(hwnd.0 as isize));
        let _ = GetCurrentThreadId();

        let mut registered = 0usize;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            match msg.message {
                WM_HOTKEY => {
                    let foreground = GetForegroundWindow().0 as isize;
                    emit(Event::Hotkey { index: msg.wParam.0, foreground });
                }
                WM_APPLY => registered = apply(hwnd, registered),
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

unsafe fn apply(hwnd: HWND, registered: usize) -> usize {
    unsafe {
        for id in 0..registered {
            let _ = UnregisterHotKey(Some(hwnd), id as i32);
        }
        let bindings = PENDING.lock().unwrap().clone();
        let mut wants_remap = false;
        for (i, b) in bindings.iter().enumerate() {
            match b {
                Binding::Key(k) => {
                    let mods = HOT_KEY_MODIFIERS(k.modifiers | MOD_NOREPEAT.0);
                    if let Err(e) = RegisterHotKey(Some(hwnd), i as i32, mods, k.vk) {
                        let message = if e.code().0 as u32 == 0x8007_0581 {
                            format!("{} is already used by another program", k.text)
                        } else {
                            format!("{}: {}", k.text, e.message())
                        };
                        emit(Event::Failed { index: i, message });
                    }
                }
                Binding::AltClick => wants_remap = true,
            }
        }
        set_remap(wants_remap);
        bindings.len()
    }
}

fn set_remap(on: bool) {
    REMAP.store(on, Ordering::SeqCst);
    let current = HOOK.load(Ordering::SeqCst);
    unsafe {
        if on && current == 0 {
            if let Ok(module) = GetModuleHandleW(None) {
                if let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module.into()), 0) {
                    HOOK.store(h.0 as isize, Ordering::SeqCst);
                }
            }
        } else if !on && current != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(current as *mut core::ffi::c_void));
            HOOK.store(0, Ordering::SeqCst);
        }
    }
}

fn send_mouse(flags: MOUSE_EVENT_FLAGS) {
    let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

/// An unassigned key, pressed while Alt is down so that releasing Alt
/// doesn't open the active window's menu bar.
fn send_mask_key() {
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() },
        },
    };
    unsafe {
        SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 && REMAP.load(Ordering::Relaxed) {
            let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let injected = info.flags & LLMHF_INJECTED != 0;
            if !injected {
                match wparam.0 as u32 {
                    WM_LBUTTONDOWN if GetAsyncKeyState(VK_MENU.0 as i32) < 0 => {
                        REMAPPING.store(true, Ordering::Relaxed);
                        send_mask_key();
                        send_mouse(MOUSEEVENTF_RIGHTDOWN);
                        return LRESULT(1);
                    }
                    WM_LBUTTONUP if REMAPPING.swap(false, Ordering::Relaxed) => {
                        send_mouse(MOUSEEVENTF_RIGHTUP);
                        return LRESULT(1);
                    }
                    _ => {}
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_COPYDATA {
            let data = &*(lparam.0 as *const COPYDATASTRUCT);
            if data.dwData == COPYDATA_MAGIC && !data.lpData.is_null() {
                let bytes = std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize);
                emit(Event::Ipc(String::from_utf8_lossy(bytes).into_owned()));
                return LRESULT(1);
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hotkeys() {
        let Binding::Key(k) = parse("Alt+C").unwrap() else { panic!() };
        assert_eq!((k.modifiers, k.vk), (MOD_ALT.0, 'C' as u32));
        let Binding::Key(k) = parse("Ctrl+Win+=").unwrap() else { panic!() };
        assert_eq!((k.modifiers, k.vk), (MOD_CONTROL.0 | MOD_WIN.0, 0xBB));
        let Binding::Key(k) = parse("ctrl+space").unwrap() else { panic!() };
        assert_eq!(k.vk, 0x20);
        assert_eq!(parse("Alt+LButton").unwrap(), Binding::AltClick);
        assert!(parse("C").is_err());
        assert!(parse("Hyper+C").is_err());
        assert!(parse("Ctrl+Nope").is_err());
    }
}
