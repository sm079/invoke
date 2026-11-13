//! `invokew.exe`: the palette, notices and tray icon.

#![windows_subsystem = "windows"]

mod app;
mod notices;
mod view;
mod watch;

slint::include_modules!();

fn main() {
    let open_now = std::env::args().any(|a| a == "--open");
    if !invoke_win::ipc::claim_single_instance() {
        let _ = invoke_win::ipc::send("open");
        return;
    }
    let result = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attrs| {
            use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
            // Notices must never take focus from what you're typing in.
            let notices = attrs.title == "Invoke notices";
            let attrs = attrs.with_skip_taskbar(true).with_resizable(false);
            if notices { attrs.with_active(false) } else { attrs }
        })
        .select()
        .map_err(anyhow::Error::from)
        .and_then(|_| app::run(invoke_core::paths::find_home(), open_now));
    if let Err(e) = result {
        let log = std::env::temp_dir().join("invoke-startup-error.txt");
        let _ = std::fs::write(&log, format!("{e:#}"));
    }
}
