//! The palette controller: showing and hiding, turning keystrokes into
//! rows, running plans, hotkeys, reloads and job notices.

use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use invoke_core::history::{self, Usage};
use invoke_core::input::{Resolution, resolve};
use invoke_core::matcher::Ranker;
use invoke_core::model::{StepDef, Theme as ThemeSetting};
use invoke_core::plan::{Context, Plan, PlanError, Step, build};
use invoke_core::{Diagnostic, Home, Mode, ParseError, load};
use invoke_run::{Event as JobEvent, JobInfo, Runner, Status};
use invoke_win::hotkey::{Binding, Event as HotkeyEvent, Service};

use crate::notices::{Meta, Notices};
use crate::view::{Act, View, build_view};
use crate::{Notice, NoticeWindow, PaletteWindow, Theme, Tray};

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

pub fn with_app(f: impl FnOnce(&Rc<App>)) {
    let app = APP.with(|a| a.borrow().clone());
    if let Some(app) = app {
        f(&app);
    }
}

pub fn with_app_ret<T>(f: impl FnOnce(&Rc<App>) -> T) -> Option<T> {
    let app = APP.with(|a| a.borrow().clone());
    app.map(|a| f(&a))
}

/// Run `f` on the UI thread.
fn post(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

pub fn hwnd_of(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let raw = handle.window_handle().ok()?;
    match raw.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Frosted glass behind a window, tinted for the theme. The panel colour
/// (`Theme.panel`) is drawn over it, part transparent.
pub fn set_glass(raw: isize, on: bool, dark: bool) {
    let tint = if dark { (0x20, 0x20, 0x20, 0x30) } else { (0xf3, 0xf3, 0xf3, 0x30) };
    invoke_win::window::acrylic(raw, on.then_some(tint));
}

enum HotAction {
    Palette,
    Input(String),
    Remap,
}

#[derive(Default)]
struct State {
    visible: bool,
    source: isize,
    ctx: Context,
    usage: Usage,
    acts: Vec<Option<Act>>,
    selected: i32,
    history_pos: usize,
    confirm: Option<Plan>,
    drafts: Vec<String>,
    show_preview: bool,
    hwnd: isize,
    capture_seq: u64,
    loaded_at: String,
}

pub struct App {
    ui: PaletteWindow,
    pub notices: Notices,
    tray: Tray,
    home: RefCell<Arc<Home>>,
    diagnostics: RefCell<Vec<Diagnostic>>,
    runner: Runner,
    hotkeys: Service,
    actions: RefCell<Vec<HotAction>>,
    state: RefCell<State>,
    ranker: RefCell<Ranker>,
    pub dark: Cell<bool>,
    reload_timer: slint::Timer,
    watcher: RefCell<Option<crate::watch::Watcher>>,
    /// Glass, dark and the two windows it was last applied to; applying it
    /// again restarts the blur, so it's only done when something changed.
    glass_applied: Cell<(bool, bool, isize, isize)>,
}

pub fn run(home_dir: PathBuf, open_now: bool) -> anyhow::Result<()> {
    if !home_dir.exists() {
        invoke_core::starter::write(&home_dir, false)?;
    }
    invoke_win::crash::install(home_dir.join(".state").join("logs").join("crash.log"));
    let first = load(&home_dir);
    let ui = PaletteWindow::new()?;
    let notices = Notices::new(NoticeWindow::new()?);
    let tray = Tray::new()?;
    let runner = Runner::new(home_dir.join(".state"), invoke_win::creds::read, |e| post(move |a| a.on_job(e)));
    let hotkeys = Service::start(|e| post(move |a| a.on_hotkey(e))).map_err(anyhow::Error::msg)?;

    let app = Rc::new(App {
        ui,
        notices,
        tray,
        home: RefCell::new(Arc::new(first.home.clone())),
        diagnostics: RefCell::new(Vec::new()),
        runner,
        hotkeys,
        actions: RefCell::new(Vec::new()),
        state: RefCell::new(State::default()),
        ranker: RefCell::new(Ranker::default()),
        dark: Cell::new(true),
        reload_timer: slint::Timer::default(),
        watcher: RefCell::new(None),
        glass_applied: Cell::new((false, false, 0, 0)),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    app.wire();
    app.apply_home(first.home, first.diagnostics, true);
    let root = home_dir.clone();
    match crate::watch::watch(&root, || post(|a| a.schedule_reload())) {
        Ok(w) => *app.watcher.borrow_mut() = Some(w),
        Err(e) => app.notices.hud("bad", "Can't watch the home folder", &e.to_string()),
    }
    // Windows exist only once the event loop runs.
    let _ = slint::invoke_from_event_loop(move || {
        with_app(|a| {
            a.prepare_windows();
            if open_now {
                a.show(invoke_win::context::foreground());
            }
        })
    });
    slint::run_event_loop_until_quit()?;
    Ok(())
}

impl App {
    fn home(&self) -> Arc<Home> {
        self.home.borrow().clone()
    }

    // ------------------------------------------------------------ wiring

    fn wire(&self) {
        let ui = &self.ui;
        ui.on_edited(|_| with_app(|a| a.on_edit()));
        ui.on_escape(|| with_app(|a| a.on_escape()));
        ui.on_move(|d| with_app(|a| a.move_selection(d)));
        ui.on_activate(|m| with_app(|a| a.activate(m)));
        ui.on_complete(|| with_app(|a| a.complete()));
        ui.on_toggle_preview(|| {
            with_app(|a| {
                let on = !a.state.borrow().show_preview;
                a.state.borrow_mut().show_preview = on;
                a.ui.set_show_preview(on);
                a.update_selection();
            })
        });
        ui.on_edit_source(|| with_app(|a| a.edit_source()));
        ui.on_restore_draft(|| with_app(|a| a.restore_draft()));
        ui.on_pick(|n| with_app(|a| a.pick(n as usize)));
        ui.on_history(|_| with_app(|a| a.recall_history()));
        ui.on_row_clicked(|i| {
            with_app(|a| {
                a.state.borrow_mut().selected = i;
                a.ui.set_selected(i);
                a.activate(0);
            })
        });
        ui.window().on_winit_window_event(|_, event| {
            if let slint::winit_030::winit::event::WindowEvent::Focused(false) = event {
                with_app(|a| a.on_focus_lost());
            }
            slint::winit_030::EventResult::Propagate
        });

        let n = &self.notices.win;
        n.on_dismiss(|id| with_app(|a| a.notices.remove(id)));
        n.on_stop(|id| {
            with_app(|a| {
                if let Some(job) = a.notices.meta(id).job {
                    a.runner.stop(job);
                }
            })
        });
        n.on_log(|id| {
            with_app(|a| {
                if let Some(log) = a.notices.meta(id).log {
                    a.open_quiet(&log.to_string_lossy());
                }
            })
        });
        n.on_action(|id| {
            with_app(|a| {
                if let Some(target) = a.notices.meta(id).action {
                    a.open_quiet(&target);
                    a.notices.remove(id);
                }
            })
        });

        let t = &self.tray;
        t.on_open(|| with_app(|a| a.show(invoke_win::context::foreground())));
        t.on_open_home(|| with_app(|a| a.open_quiet(&a.home().root.to_string_lossy())));
        t.on_open_logs(|| {
            with_app(|a| {
                let dir = a.runner.log_dir();
                let _ = std::fs::create_dir_all(&dir);
                a.open_quiet(&dir.to_string_lossy());
            })
        });
        t.on_reload(|| with_app(|a| a.reload(true)));
        t.on_toggle_autostart(|| with_app(|a| a.toggle_autostart()));
        t.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
        t.set_autostart(invoke_win::registry::autostart("Invoke").is_some());
    }

    // ------------------------------------------------------- home & theme

    fn apply_theme(&self) {
        let home = self.home();
        let dark = match home.theme {
            ThemeSetting::System => !invoke_win::theme::apps_use_light_theme(),
            ThemeSetting::Dark => true,
            ThemeSetting::Light => false,
        };
        self.dark.set(dark);
        let accent = invoke_win::theme::accent(dark).map(|(r, g, b)| slint::Color::from_rgb_u8(r, g, b));
        for theme in [self.ui.global::<Theme>(), self.notices.win.global::<Theme>()] {
            theme.set_dark(dark);
            if let Some(c) = accent {
                theme.set_accent(c);
            }
        }
    }

    /// Frosted glass for the palette and the notices. While Windows won't
    /// draw blur (transparency effects off, energy saver on) they stay solid
    /// rather than see-through over a flat fill; checked on every show.
    fn apply_glass(&self) {
        let glass = self.home().translucent && invoke_win::theme::blur_available();
        let dark = self.dark.get();
        let raw = self.state.borrow().hwnd;
        let now = (glass, dark, raw, self.notices.hwnd());
        if self.glass_applied.replace(now) == now {
            return;
        }
        for theme in [self.ui.global::<Theme>(), self.notices.win.global::<Theme>()] {
            theme.set_glass(glass);
        }
        self.notices.set_glass(glass, dark);
        if raw != 0 {
            set_glass(raw, glass, dark);
        }
    }

    /// Create and style both windows offscreen at start-up, so the first
    /// time each is seen it already has its corners, glass and shadow.
    fn prepare_windows(&self) {
        self.notices.prepare();
        if self.state.borrow().hwnd == 0 {
            self.ui.window().set_position(slint::PhysicalPosition::new(-32000, -32000));
            if self.ui.show().is_ok() {
                if let Some(raw) = hwnd_of(self.ui.window()) {
                    invoke_win::window::style_popup(raw, self.dark.get(), true);
                    self.state.borrow_mut().hwnd = raw;
                }
                let _ = self.ui.hide();
            }
        }
        self.apply_glass();
    }

    fn apply_home(&self, home: Home, diagnostics: Vec<Diagnostic>, first: bool) {
        let ok = diagnostics.is_empty();
        if ok || first {
            *self.home.borrow_mut() = Arc::new(home);
            let (_, _, _, h, m, _) = invoke_win::local_time();
            self.state.borrow_mut().loaded_at = format!("{h:02}:{m:02}");
        }
        *self.diagnostics.borrow_mut() = diagnostics;
        self.apply_theme();
        self.apply_glass();
        self.register_hotkeys();
        self.tray.set_hotkey(self.home().hotkey.clone().into());
        self.update_banner(!ok && !first);
        if self.state.borrow().visible {
            self.refresh();
        }
    }

    fn update_banner(&self, kept_old: bool) {
        let diags = self.diagnostics.borrow();
        let root = self.home().root.clone();
        match diags.first() {
            None => {
                self.ui.set_banner("".into());
                self.ui.set_banner_detail("".into());
            }
            Some(d) => {
                let more = if diags.len() > 1 { format!("  (+{} more)", diags.len() - 1) } else { String::new() };
                self.ui.set_banner(format!("{}{more}", d.display_relative(&root)).into());
                let detail = if kept_old {
                    format!("Still using the version that loaded at {}. Ctrl+E opens the file.", self.state.borrow().loaded_at)
                } else {
                    "That file was skipped. Ctrl+E opens it.".to_string()
                };
                self.ui.set_banner_detail(detail.into());
            }
        }
    }

    fn register_hotkeys(&self) {
        let home = self.home();
        let mut bindings = Vec::new();
        let mut actions = Vec::new();
        match invoke_win::hotkey::parse(&home.hotkey) {
            Ok(b) => {
                bindings.push(b);
                actions.push(HotAction::Palette);
            }
            Err(e) => self.notices.hud("bad", "Palette hotkey not set", &e),
        }
        for (spec, input) in &home.hotkeys {
            if !home.shortcut_on(input) {
                continue;
            }
            match invoke_win::hotkey::parse(spec) {
                Ok(Binding::AltClick) => {
                    bindings.push(Binding::AltClick);
                    actions.push(HotAction::Remap);
                }
                Ok(b) => {
                    bindings.push(b);
                    actions.push(HotAction::Input(input.clone()));
                }
                Err(e) => self.notices.hud("bad", "Hotkey not set", &e),
            }
        }
        *self.actions.borrow_mut() = actions;
        self.hotkeys.set_bindings(bindings);
    }

    fn schedule_reload(&self) {
        self.reload_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(250), || with_app(|a| a.reload(false)));
    }

    fn reload(&self, announce: bool) {
        let root = self.home().root.clone();
        let r = load(&root);
        let ok = r.ok();
        self.apply_home(r.home, r.diagnostics, false);
        if announce {
            if ok {
                self.notices.hud("ok", "Reloaded", "");
            } else {
                self.notices.hud("bad", "Reloaded with problems", "See the banner in the palette.");
            }
        }
    }

    fn toggle_autostart(&self) {
        let on = invoke_win::registry::autostart("Invoke").is_some();
        let result = if on {
            invoke_win::registry::set_autostart("Invoke", None)
        } else {
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            invoke_win::registry::set_autostart("Invoke", Some(&format!("\"{exe}\"")))
        };
        match result {
            Ok(()) => {
                self.tray.set_autostart(!on);
                self.notices.hud("ok", if on { "Won't start with Windows" } else { "Starts with Windows" }, "");
            }
            Err(e) => self.notices.hud("bad", "Couldn't change start-up", &e),
        }
    }

    // ------------------------------------------------------------ events

    fn on_hotkey(&self, e: HotkeyEvent) {
        match e {
            HotkeyEvent::Hotkey { index, foreground } => {
                let action = match self.actions.borrow().get(index) {
                    Some(HotAction::Palette) => Some(None),
                    Some(HotAction::Input(s)) => Some(Some(s.clone())),
                    _ => None,
                };
                match action {
                    Some(None) => self.show(foreground),
                    Some(Some(input)) => self.run_hotkey_input(&input, foreground),
                    None => {}
                }
            }
            HotkeyEvent::Failed { message, .. } => self.notices.hud("bad", "Hotkey not set", &message),
            HotkeyEvent::Ipc(text) if text == "open" || text.starts_with("open ") => match text.strip_prefix("open ") {
                Some(prefill) => {
                    if !self.state.borrow().visible {
                        self.show(invoke_win::context::foreground());
                    }
                    self.set_query(prefill);
                }
                None => self.show(invoke_win::context::foreground()),
            },
            HotkeyEvent::Ipc(text) if text.starts_with("run ") => {
                self.run_hotkey_input(&text[4..], invoke_win::context::foreground());
            }
            HotkeyEvent::Ipc(text) => match text.trim() {
                "reload" => self.reload(true),
                "quit" => {
                    let _ = slint::quit_event_loop();
                }
                _ => {}
            },
        }
    }

    fn run_hotkey_input(&self, input: &str, foreground: isize) {
        let (name, arg) = invoke_core::input::split(input);
        if invoke_core::model::is_builtin(name) {
            self.builtin(&name.to_lowercase(), arg.trim(), foreground);
            return;
        }
        // Capture the folder of the window in front, then run.
        let input = input.to_string();
        std::thread::spawn(move || {
            let c = invoke_win::context::capture(foreground, Duration::from_millis(300));
            post(move |a| {
                let ctx = Context { here: c.here, selection: c.selection, clipboard: None };
                a.run_input(&input, &ctx, 0);
            });
        });
    }

    fn on_job(&self, e: JobEvent) {
        match e {
            JobEvent::Builtin { name, arg } => {
                let source = self.state.borrow().source;
                self.builtin(&name, &arg, source);
            }
            JobEvent::Changed(info) => self.job_notice(&info),
        }
    }

    fn job_notice(&self, info: &JobInfo) {
        let id = info.id as i32;
        let meta = Meta { job: Some(info.id), log: info.log.clone(), action: info.done.action.as_ref().map(|(_, t)| t.clone()) };
        let elapsed = info.started.elapsed().as_secs();
        let took = if elapsed < 60 { format!("{elapsed} s") } else { format!("{} min {} s", elapsed / 60, elapsed % 60) };
        let last = info.tail.last().map(|l| invoke_core::text::truncate(l.trim(), 90)).unwrap_or_default();
        let mut n = Notice {
            id,
            kind: "run".into(),
            title: info.title.clone().into(),
            body: "".into(),
            progress: -1.0,
            action: "".into(),
            can_stop: false,
            has_log: info.log.is_some(),
        };
        if !info.background {
            match &info.status {
                Status::Failed(m) => {
                    n.kind = "bad".into();
                    n.title = format!("{} failed", info.title).into();
                    n.body = m.clone().into();
                    self.notices.upsert(n, meta, Some(Duration::from_secs(10)));
                }
                Status::Done => {
                    if let Some(text) = &info.done.notice {
                        n.kind = "ok".into();
                        n.title = text.clone().into();
                        n.action = info.done.action.as_ref().map(|(t, _)| t.clone()).unwrap_or_default().into();
                        n.has_log = false;
                        self.notices.upsert(n, meta, Some(Duration::from_secs(6)));
                    }
                }
                _ => {}
            }
            return;
        }
        let ttl = match &info.status {
            Status::Queued => {
                n.body = "Waiting for a free slot".into();
                n.can_stop = true;
                None
            }
            Status::Running => {
                let mut parts = Vec::new();
                if let Some(p) = info.progress {
                    parts.push(format!("{:.0}%", p * 100.0));
                }
                if info.count > 0 {
                    parts.push(format!("{} files", info.count));
                }
                if !last.is_empty() && parts.is_empty() {
                    parts.push(last.clone());
                }
                n.body = parts.join(" · ").into();
                n.progress = info.progress.unwrap_or(-1.0);
                n.can_stop = true;
                None
            }
            Status::Done => {
                n.kind = "ok".into();
                n.title = info.done.notice.clone().unwrap_or_else(|| format!("{} finished", info.title)).into();
                let files = if info.count > 0 { format!("{} files · ", info.count) } else { String::new() };
                n.body = format!("{files}took {took}").into();
                n.action = info.done.action.as_ref().map(|(t, _)| t.clone()).unwrap_or_default().into();
                Some(Duration::from_secs(if n.action.is_empty() { 6 } else { 12 }))
            }
            Status::Failed(m) => {
                n.kind = "bad".into();
                n.title = format!("{} failed", info.title).into();
                n.body = if last.is_empty() { m.clone() } else { format!("{m}\n{last}") }.into();
                None
            }
            Status::Stopped => {
                n.kind = "bad".into();
                n.title = format!("{} stopped", info.title).into();
                Some(Duration::from_secs(4))
            }
        };
        self.notices.upsert(n, meta, ttl);
    }

    // ------------------------------------------------------- show & hide

    fn show(&self, source: isize) {
        let visible = self.state.borrow().visible;
        if visible {
            // Pressing the hotkey again parks what's typed and starts fresh.
            let q = self.ui.get_query().to_string();
            if !q.trim().is_empty() {
                self.state.borrow_mut().drafts.push(q);
                self.ui.set_query("".into());
            }
            self.refresh();
            self.ui.invoke_focus_input();
            return;
        }
        let own = self.state.borrow().hwnd;
        let source = if source == own { self.state.borrow().source } else { source };
        let data = self.home().data_dir();
        {
            let mut st = self.state.borrow_mut();
            st.visible = true;
            st.source = source;
            st.ctx = Context::default();
            st.usage = Usage::from_records(&history::load(&data), history::now());
            st.history_pos = 0;
            st.confirm = None;
            st.capture_seq += 1;
        }
        self.ui.set_confirm("".into());
        self.ui.set_context_label("".into());

        let wa = invoke_win::window::work_area(source);
        let width = (680.0 * wa.scale) as i32;
        let x = wa.left + (wa.width - width) / 2;
        let y = wa.top + (wa.height as f32 * 0.22) as i32;
        self.ui.window().set_position(slint::PhysicalPosition::new(x, y));
        self.refresh();
        // Glass goes on before the window shows, never after.
        self.apply_glass();
        if self.ui.show().is_err() {
            return;
        }
        if let Some(raw) = hwnd_of(self.ui.window()) {
            if self.state.borrow().hwnd != raw {
                invoke_win::window::style_popup(raw, self.dark.get(), true);
                self.state.borrow_mut().hwnd = raw;
                self.apply_glass();
            }
            invoke_win::window::set_topmost(raw);
            invoke_win::window::activate(raw);
        }
        self.ui.invoke_focus_input();

        // Read the source window's folder off the UI thread.
        let seq = self.state.borrow().capture_seq;
        std::thread::spawn(move || {
            let c = invoke_win::context::capture(source, Duration::from_millis(400));
            post(move |a| {
                let mut st = a.state.borrow_mut();
                if st.capture_seq != seq || !st.visible {
                    return;
                }
                st.ctx.here = c.here;
                st.ctx.selection = c.selection;
                drop(st);
                a.refresh();
            });
        });
    }

    fn hide(&self, return_focus: bool) {
        let source = {
            let mut st = self.state.borrow_mut();
            if !st.visible {
                return;
            }
            st.visible = false;
            st.confirm = None;
            st.source
        };
        if return_focus && invoke_win::window::is_window(source) {
            invoke_win::window::activate(source);
        }
        let _ = self.ui.hide();
    }

    fn on_focus_lost(&self) {
        if self.state.borrow().visible {
            self.hide(false);
        }
    }

    // --------------------------------------------------------- the view

    fn on_edit(&self) {
        {
            let mut st = self.state.borrow_mut();
            st.history_pos = 0;
            st.confirm = None;
        }
        self.ui.set_confirm("".into());
        self.refresh();
    }

    fn refresh(&self) {
        let home = self.home();
        let query = self.ui.get_query().to_string();
        self.ui.set_multiline(query.contains('\n'));
        let view: View = {
            let st = self.state.borrow();
            build_view(&home, &query, &st.ctx, &st.usage, &mut self.ranker.borrow_mut())
        };
        let selected = view.first_item();
        self.ui.set_rows(ModelRc::from(Rc::new(VecModel::from(view.rows))));
        self.ui.set_message(view.message.into());
        let (label, drafts) = {
            let mut st = self.state.borrow_mut();
            st.acts = view.acts;
            st.selected = selected;
            let label = match &st.ctx.here {
                Some(h) => h.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| h.to_string_lossy().to_string()),
                None => String::new(),
            };
            let drafts = match st.drafts.len() {
                0 => String::new(),
                1 => "1 draft".into(),
                n => format!("{n} drafts"),
            };
            (label, drafts)
        };
        self.ui.set_context_label(label.into());
        self.ui.set_drafts_label(drafts.into());
        self.ui.set_selected(selected);
        self.update_selection();
    }

    fn selected_act(&self) -> Option<Act> {
        let st = self.state.borrow();
        st.acts.get(st.selected.max(0) as usize).cloned().flatten()
    }

    /// Footer outcome and preview for the selected row.
    fn update_selection(&self) {
        let home = self.home();
        let ctx = self.state.borrow().ctx.clone();
        let mut warn = false;
        let (outcome, preview) = match self.selected_act() {
            None => (String::new(), String::new()),
            Some(Act::Entry { input, .. }) | Some(Act::Recent(input)) => match resolve(&home, &input) {
                Resolution::Entry { entry, args, input } => match build(&home, entry, &args, &ctx, &input) {
                    Ok(p) => {
                        // A missing program matters more than what would happen.
                        let missing = p.steps.iter().find_map(|s| match s {
                            Step::Run(r) => r.program.as_ref().err().cloned(),
                            _ => None,
                        });
                        warn = missing.is_some();
                        (missing.unwrap_or_else(|| p.outcome()), p.describe().join("\n"))
                    }
                    Err(e) => {
                        warn = true;
                        (e.to_string(), String::new())
                    }
                },
                Resolution::Invalid { entry, error } => match error {
                    ParseError::Missing(_) => (format!("Type the rest: {}", entry.usage()), entry.help.clone().unwrap_or_default()),
                    other => (format!("{other}"), String::new()),
                },
                _ => (String::new(), String::new()),
            },
            Some(Act::Pwsh(t)) => {
                let p = Plan::shell(&home, &ctx, &format!("> {t}"), &t);
                (p.outcome(), p.describe().join("\n"))
            }
            Some(Act::Search(t)) => (format!("Search the web for “{}”", invoke_core::text::truncate(&t, 50)), String::new()),
            Some(Act::CreateAlias(n)) => (format!("Add “{n}” to aliases.toml"), String::new()),
            Some(Act::Builtin(n, arg)) if n == "invoke.set" && !arg.is_empty() => {
                let (name, value) = invoke_core::input::split(&arg);
                match invoke_core::settings::change(&home, name, value) {
                    Ok(c) => {
                        let now = invoke_core::settings::all(&home).into_iter().find(|s| s.name == c.name).map(|s| s.value);
                        (format!("{}: {} → {}", c.title, now.as_deref().unwrap_or("off"), c.value), String::new())
                    }
                    Err(e) => {
                        warn = true;
                        (e, String::new())
                    }
                }
            }
            Some(Act::Builtin(n, _)) => {
                (invoke_core::model::BUILTINS.iter().find(|(b, _)| *b == n).map(|(_, t)| t.to_string()).unwrap_or(n), String::new())
            }
        };
        self.ui.set_outcome(outcome.into());
        self.ui.set_outcome_warn(warn);
        self.ui.set_preview(preview.into());
    }

    fn move_selection(&self, delta: i32) {
        let mut st = self.state.borrow_mut();
        let n = st.acts.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = st.selected;
        loop {
            i += delta;
            if i < 0 || i >= n {
                return;
            }
            if st.acts[i as usize].is_some() {
                break;
            }
        }
        st.selected = i;
        drop(st);
        self.ui.set_selected(i);
        self.update_selection();
    }

    fn pick(&self, n: usize) {
        let index = {
            let st = self.state.borrow();
            st.acts.iter().enumerate().filter(|(_, a)| a.is_some()).nth(n.saturating_sub(1)).map(|(i, _)| i as i32)
        };
        if let Some(i) = index {
            self.state.borrow_mut().selected = i;
            self.ui.set_selected(i);
            self.activate(0);
        }
    }

    fn set_query(&self, text: &str) {
        self.ui.set_query(text.into());
        self.ui.invoke_cursor_to_end();
        self.refresh();
    }

    fn complete(&self) {
        if let Some(Act::Entry { name, .. }) = self.selected_act() {
            let home = self.home();
            let takes_args = home.find(&name).is_some_and(|e| !e.params.is_empty());
            let typed = self.ui.get_query().to_string();
            let (word, rest) = invoke_core::input::split(&typed);
            if word.eq_ignore_ascii_case(&name) && !rest.is_empty() {
                return;
            }
            self.set_query(&if takes_args { format!("{name} ") } else { name });
        }
    }

    fn recall_history(&self) {
        let input = {
            let mut st = self.state.borrow_mut();
            let pos = st.history_pos;
            let found = st.usage.recent.get(pos).map(|r| r.input.clone());
            if found.is_some() {
                st.history_pos += 1;
            }
            found
        };
        if let Some(input) = input {
            self.set_query(&input);
        }
    }

    fn restore_draft(&self) {
        let draft = self.state.borrow_mut().drafts.pop();
        if let Some(d) = draft {
            let current = self.ui.get_query().to_string();
            if !current.trim().is_empty() {
                self.state.borrow_mut().drafts.insert(0, current);
            }
            self.set_query(&d);
        }
    }

    fn on_escape(&self) {
        if self.state.borrow_mut().confirm.take().is_some() {
            self.ui.set_confirm("".into());
            return;
        }
        if !self.ui.get_query().is_empty() {
            self.set_query("");
            return;
        }
        self.hide(true);
    }

    fn edit_source(&self) {
        let home = self.home();
        if let Some(d) = self.diagnostics.borrow().first().cloned() {
            self.open_in_editor(&d.file, d.line.unwrap_or(1));
            return;
        }
        if let Some(Act::Entry { name, .. }) = self.selected_act()
            && let Some(e) = home.find(&name)
        {
            self.open_in_editor(&e.file, e.line);
        }
    }

    // ----------------------------------------------------------- running

    fn activate(&self, mode: i32) {
        if let Some(plan) = self.state.borrow_mut().confirm.take() {
            self.ui.set_confirm("".into());
            self.start(plan);
            return;
        }
        let ctx = self.state.borrow().ctx.clone();
        let Some(act) = self.selected_act() else {
            let q = self.ui.get_query().to_string();
            if !q.trim().is_empty() {
                self.run_input(&q, &ctx, mode);
            }
            return;
        };
        match act {
            Act::Entry { name, input } => {
                if mode == 1
                    && input == name
                    && let Some(plan) = self.secondary(&name, &ctx)
                {
                    self.start(plan);
                    return;
                }
                self.run_input(&input, &ctx, mode);
            }
            Act::Recent(input) => self.run_input(&input, &ctx, mode),
            Act::Pwsh(text) => {
                let home = self.home();
                self.start(Plan::shell(&home, &ctx, &format!("> {text}"), &text));
            }
            Act::Search(text) => self.run_input(&format!("g {text}"), &ctx, 0),
            Act::Builtin(name, arg) if name == "invoke.set" => self.palette_set(&arg),
            Act::Builtin(name, arg) => {
                let source = self.state.borrow().source;
                self.hide(true);
                self.builtin(&name, &arg, source);
            }
            Act::CreateAlias(name) => self.create_alias(&name),
        }
    }

    /// Ctrl+Enter: a terminal in an alias's folder, the folder holding an
    /// alias's file, or a command with its background/terminal mode swapped.
    fn secondary(&self, name: &str, ctx: &Context) -> Option<Plan> {
        let home = self.home();
        let entry = home.find(name)?;
        if let Some(Step::Open { target, .. }) = build(&home, entry, &Default::default(), ctx, name).ok()?.steps.first() {
            let p = Path::new(target);
            let dir = if p.is_dir() { p.to_path_buf() } else { p.parent()?.to_path_buf() };
            let here = Context { here: Some(dir), ..ctx.clone() };
            return Some(Plan::shell(&home, &here, &format!("> (terminal in {name})"), ""));
        }
        if entry.steps.iter().any(|s| matches!(s, StepDef::Run { .. })) && entry.params.is_empty() {
            let mut plan = build(&home, entry, &Default::default(), ctx, name).ok()?;
            for s in &mut plan.steps {
                if let Step::Run(r) = s {
                    r.mode = if r.mode == Mode::Terminal { Mode::Job } else { Mode::Terminal };
                }
            }
            return Some(plan);
        }
        None
    }

    fn run_input(&self, input: &str, ctx: &Context, mode: i32) {
        let home = self.home();
        match resolve(&home, input) {
            Resolution::Empty => {}
            Resolution::Shell(script) => self.start(Plan::shell(&home, ctx, input, &script)),
            Resolution::Builtin { name, arg } if name == "invoke.set" => self.palette_set(&arg),
            Resolution::Builtin { name, arg } => {
                let source = self.state.borrow().source;
                self.hide(true);
                self.builtin(&name, &arg, source);
            }
            Resolution::Entry { entry, args, input } => match build(&home, entry, &args, ctx, &input) {
                Ok(mut plan) => {
                    if mode == 1 {
                        for s in &mut plan.steps {
                            if let Step::Run(r) = s {
                                r.mode = if r.mode == Mode::Terminal { Mode::Job } else { Mode::Terminal };
                            }
                        }
                    }
                    self.start(plan)
                }
                Err(PlanError::NeedsHere) => {
                    self.ui.set_message("This command needs a folder: open Invoke from an Explorer window or the Desktop.".into())
                }
                Err(e) => self.ui.set_message(e.to_string().into()),
            },
            Resolution::Invalid { entry, error } => {
                let typed = self.ui.get_query().to_string();
                let (word, rest) = invoke_core::input::split(&typed);
                if matches!(error, ParseError::Missing(_)) && rest.trim().is_empty() {
                    // Picked a command that needs arguments: start typing them.
                    let name = entry.name.clone();
                    if !word.eq_ignore_ascii_case(&name) || !typed.ends_with(' ') {
                        self.set_query(&format!("{name} "));
                    }
                    self.ui.set_message(format!("Usage: {}", entry.usage()).into());
                    self.ui.set_message_icon("return".into());
                } else {
                    self.ui.set_message(format!("{error}. Usage: {}", entry.usage()).into());
                    self.ui.set_message_icon("alert".into());
                }
            }
            Resolution::Unknown(w) => self.ui.set_message(format!("No command or alias called “{w}”.").into()),
        }
    }

    fn start(&self, plan: Plan) {
        let questions: Vec<String> = plan.confirmations().into_iter().map(String::from).collect();
        let visible = self.state.borrow().visible;
        if !questions.is_empty() && self.state.borrow().confirm.is_none() && visible {
            self.ui.set_confirm(questions.join(" ").into());
            self.state.borrow_mut().confirm = Some(plan);
            return;
        }
        self.hide(true);
        self.ui.set_query("".into());
        self.ui.set_message("".into());
        self.runner.start(plan);
    }

    // ---------------------------------------------------------- built-ins

    fn builtin(&self, name: &str, arg: &str, target: isize) {
        let home = self.home();
        match name {
            "invoke.config" => self.open_quiet(&home.root.to_string_lossy()),
            "invoke.reload" => self.reload(true),
            "invoke.logs" | "invoke.jobs" => {
                let dir = self.runner.log_dir();
                let _ = std::fs::create_dir_all(&dir);
                let running: Vec<JobInfo> = self.runner.jobs().into_iter().filter(|j| !j.status.finished()).collect();
                if name == "invoke.jobs" && !running.is_empty() {
                    for j in running {
                        self.job_notice(&j);
                    }
                } else {
                    self.open_quiet(&dir.to_string_lossy());
                }
            }
            "invoke.quit" => {
                let _ = slint::quit_event_loop();
            }
            "invoke.set" if arg.trim().is_empty() => {
                // On a hotkey with nothing after it: show the settings.
                self.show(target);
                self.set_query("invoke.set ");
            }
            "invoke.set" => {
                self.change_setting(arg);
            }
            "window.topmost" => match invoke_win::window::toggle_topmost(target) {
                Some(on) => self.notices.hud(
                    "info",
                    if on { "Always on top" } else { "Not on top" },
                    &invoke_core::text::truncate(&invoke_win::window::title(target), 50),
                ),
                None => self.notices.hud("bad", "No window to change", ""),
            },
            "window.opacity" => {
                let step: i32 = arg.trim().trim_end_matches('%').trim_start_matches('+').parse().unwrap_or(10);
                match invoke_win::window::adjust_opacity(target, step) {
                    Some(p) => self.notices.hud("info", &format!("Opacity {p}%"), ""),
                    None => self.notices.hud("bad", "No window to change", ""),
                }
            }
            "mouse.right-click" => {
                self.notices.hud("info", "Alt+click as right-click", "Turn it on in invoke.toml: \"Alt+LButton\" = \"mouse.right-click\"")
            }
            other => self.notices.hud("bad", "Unknown built-in", other),
        }
    }

    // ---------------------------------------------------------- settings

    /// Write a setting and apply it now rather than waiting for the file
    /// watcher. Returns whether it changed.
    fn change_setting(&self, arg: &str) -> bool {
        let (name, value) = invoke_core::input::split(arg.trim());
        match invoke_core::settings::apply(&self.home(), name, value) {
            Ok(change) => {
                self.reload(false);
                self.notices.hud("info", &change.headline(), "");
                true
            }
            Err(e) => {
                self.notices.hud("bad", "Setting not changed", &e);
                false
            }
        }
    }

    /// Enter on a setting in the palette. The palette stays open so the
    /// change shows at once and the next one is a keypress away.
    fn palette_set(&self, arg: &str) {
        let (name, value) = invoke_core::input::split(arg.trim());
        if name.is_empty() {
            self.set_query("invoke.set ");
            return;
        }
        if !self.change_setting(arg) {
            return;
        }
        // With a value typed out, go back to that setting's row to show it.
        if !value.trim().is_empty() {
            self.set_query(&format!("invoke.set {name}"));
        } else {
            self.refresh();
        }
        self.ui.invoke_focus_input();
    }

    // ----------------------------------------------------------- helpers

    fn open_quiet(&self, target: &str) {
        let target = target.to_string();
        std::thread::spawn(move || {
            if let Err(e) = invoke_win::launch::open(&target, None) {
                post(move |a| a.notices.hud("bad", "Couldn't open", &e));
            }
        });
    }

    fn open_in_editor(&self, file: &Path, line: usize) {
        let home = self.home();
        let code = home.tools.get("code").and_then(|t| invoke_core::tools::resolve(t, &home.lock, &home.root, &home.vars).ok());
        self.hide(false);
        match code {
            Some(exe) => {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new(exe)
                    .arg("-g")
                    .arg(format!("{}:{line}", file.display()))
                    .creation_flags(invoke_win::launch::CREATE_NO_WINDOW)
                    .spawn();
            }
            None => self.open_quiet(&file.to_string_lossy()),
        }
    }

    fn create_alias(&self, name: &str) {
        let home = self.home();
        let path = home.root.join("aliases.toml");
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let line_no = text.lines().count() + 1;
        text.push_str(&format!("{name} = ''   # what “{name}” opens: a folder, file, program or URL\n"));
        match std::fs::write(&path, text) {
            Ok(()) => self.open_in_editor(&path, line_no),
            Err(e) => self.notices.hud("bad", "Couldn't write aliases.toml", &e.to_string()),
        }
    }
}
