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
            // Both windows are first shown offscreen at start-up, to be
            // styled before anyone sees them; that mustn't take focus.
            // Later the palette activates itself and notices never do.
            attrs.with_skip_taskbar(true).with_resizable(false).with_active(false)
        })
        .select()
        .map_err(anyhow::Error::from)
        .and_then(|_| app::run(invoke_core::paths::find_home(), open_now));
    if let Err(e) = result {
        let log = std::env::temp_dir().join("invoke-startup-error.txt");
        let _ = std::fs::write(&log, format!("{e:#}"));
    }
}
