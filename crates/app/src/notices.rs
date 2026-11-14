//! The notices stack above the taskbar: job progress, results and short
//! confirmations. The window never takes focus.

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crate::{Notice, NoticeWindow};

#[derive(Default, Clone)]
pub struct Meta {
    pub job: Option<u64>,
    pub log: Option<PathBuf>,
    pub action: Option<String>,
}

pub struct Notices {
    pub win: NoticeWindow,
    model: Rc<VecModel<Notice>>,
    meta: RefCell<HashMap<i32, Meta>>,
    timers: RefCell<HashMap<i32, slint::Timer>>,
    hwnd: Cell<isize>,
    next_hud: Cell<i32>,
    glass: Cell<bool>,
}

impl Notices {
    pub fn new(win: NoticeWindow) -> Notices {
        let model = Rc::new(VecModel::default());
        win.set_notices(ModelRc::from(model.clone()));
        Notices {
            win,
            model,
            meta: RefCell::new(HashMap::new()),
            timers: RefCell::new(HashMap::new()),
            hwnd: Cell::new(0),
            next_hud: Cell::new(1_000_000),
            glass: Cell::new(false),
        }
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd.get()
    }

    /// Create and style the window offscreen, so the first notice shows
    /// with its glass and shadow already in place.
    pub fn prepare(&self) {
        if self.hwnd.get() == 0 {
            self.win.window().set_position(slint::PhysicalPosition::new(-32000, -32000));
            if let Some(raw) = self.ensure_window()
                && self.model.row_count() == 0
            {
                invoke_win::window::hide(raw);
            }
        }
    }

    /// Frosted glass, now and for the window once it exists.
    pub fn set_glass(&self, on: bool, dark: bool) {
        self.glass.set(on);
        if self.hwnd.get() != 0 {
            crate::app::set_glass(self.hwnd.get(), on, dark);
        }
    }

    pub fn meta(&self, id: i32) -> Meta {
        self.meta.borrow().get(&id).cloned().unwrap_or_default()
    }

    /// Add or replace a notice. With `ttl` it leaves on its own.
    pub fn upsert(&self, notice: Notice, meta: Meta, ttl: Option<Duration>) {
        let id = notice.id;
        match (0..self.model.row_count()).find(|&i| self.model.row_data(i).is_some_and(|n| n.id == id)) {
            Some(i) => self.model.set_row_data(i, notice),
            None => {
                // Newest at the bottom, next to the taskbar; at most five.
                if self.model.row_count() >= 5
                    && let Some(old) = self.model.row_data(0)
                {
                    self.remove(old.id);
                }
                self.model.push(notice);
            }
        }
        self.meta.borrow_mut().insert(id, meta);
        self.timers.borrow_mut().remove(&id);
        if let Some(ttl) = ttl {
            let timer = slint::Timer::default();
            timer.start(slint::TimerMode::SingleShot, ttl, move || crate::app::with_app(|a| a.notices.remove(id)));
            self.timers.borrow_mut().insert(id, timer);
        }
        self.layout();
    }

    /// A short message, gone after a moment.
    pub fn hud(&self, kind: &str, title: &str, body: &str) {
        let id = self.next_hud.get();
        self.next_hud.set(id + 1);
        let n = Notice {
            id,
            kind: kind.into(),
            title: title.into(),
            body: body.into(),
            progress: -1.0,
            action: "".into(),
            can_stop: false,
            has_log: false,
        };
        let ttl = if kind == "bad" { 8 } else { 2 };
        self.upsert(n, Meta::default(), Some(Duration::from_millis(ttl * 1200)));
    }

    pub fn remove(&self, id: i32) {
        if let Some(i) = (0..self.model.row_count()).find(|&i| self.model.row_data(i).is_some_and(|n| n.id == id)) {
            self.model.remove(i);
        }
        self.meta.borrow_mut().remove(&id);
        self.timers.borrow_mut().remove(&id);
        self.layout();
    }

    fn ensure_window(&self) -> Option<isize> {
        if self.hwnd.get() == 0 {
            self.win.show().ok()?;
            let raw = crate::app::hwnd_of(self.win.window())?;
            invoke_win::window::make_no_activate(raw);
            let dark = crate::app::with_app_ret(|a| a.dark.get()).unwrap_or(true);
            invoke_win::window::style_popup(raw, dark, true);
            crate::app::set_glass(raw, self.glass.get(), dark);
            self.hwnd.set(raw);
        }
        Some(self.hwnd.get())
    }

    fn layout(&self) {
        let Some(raw) = self.ensure_window() else { return };
        if self.model.row_count() == 0 {
            invoke_win::window::hide(raw);
            return;
        }
        // The window's height follows its content after the next layout pass.
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, Duration::from_millis(16), move || {
            crate::app::with_app(|a| a.notices.place());
        });
        self.timers.borrow_mut().insert(-1, timer);
        self.place();
    }

    fn place(&self) {
        let raw = self.hwnd.get();
        if raw == 0 || self.model.row_count() == 0 {
            return;
        }
        let wa = invoke_win::window::work_area(0);
        let size = self.win.window().size();
        let margin = (12.0 * wa.scale) as i32;
        let x = wa.left + wa.width - size.width as i32 - margin;
        let y = wa.top + wa.height - size.height as i32 - margin;
        self.win.window().set_position(slint::PhysicalPosition::new(x, y));
        invoke_win::window::show_no_activate(raw);
    }
}
