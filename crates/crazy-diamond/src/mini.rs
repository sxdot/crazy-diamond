//! The mini window: total speed and progress, always on top.

use std::cell::RefCell;

use prism_core::model::Status;
use slint::ComponentHandle;

use crate::MiniWindow;
use crate::app::app;

thread_local! {
    static MINI: RefCell<Option<MiniWindow>> = const { RefCell::new(None) };
}

pub fn toggle() {
    let open = MINI.with(|m| m.borrow().is_some());
    if open {
        if let Some(w) = MINI.with(|m| m.borrow_mut().take()) {
            let _ = w.hide();
        }
        return;
    }
    let w = match MiniWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("mini window: {e}"),
    };
    w.on_show_main(crate::app::show_main);
    w.window().on_close_requested(|| {
        crate::app::later(|| MINI.with(|m| *m.borrow_mut() = None));
        slint::CloseRequestResponse::HideWindow
    });
    let _ = w.show();
    MINI.with(|m| *m.borrow_mut() = Some(w));
}

/// Once a second, from the status bar timer.
pub fn update(speed: &str, active: usize) {
    MINI.with(|m| {
        let m = m.borrow();
        let Some(w) = m.as_ref() else { return };
        w.set_speed(speed.into());
        // Overall progress of what is running.
        let (mut done, mut total) = (0u64, 0u64);
        for i in app().core.bootstrap().items.iter().filter(|i| !i.trashed && i.status != Status::Completed) {
            if let Some(s) = i.size {
                done += i.downloaded.min(s);
                total += s;
            }
        }
        w.set_progress(if total > 0 { done as f32 / total as f32 } else { 0.0 });
        w.set_status(match active {
            0 => "Nothing downloading".to_string(),
            1 => "1 downloading".to_string(),
            n => format!("{n} downloading"),
        }.into());
    });
}
