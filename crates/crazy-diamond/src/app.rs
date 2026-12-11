//! The app's shared state, reachable from any callback on the UI thread.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use prism_core::manager::Core;
use slint::{ComponentHandle, VecModel};

use crate::rows::List;
use crate::{CaptureWindow, DetailsWindow, MainWindow, QueueRow, VideoWindow};

/// An open video window and what its probe found.
pub struct VideoState {
    pub window: VideoWindow,
    pub page_url: String,
    /// The probe's JSON (`kind` video or playlist).
    pub probe: Option<serde_json::Value>,
    /// The choices shown, in order.
    pub choices: Vec<serde_json::Value>,
    pub preselected: Option<String>,
}

/// An open "Download file" window and the name it last filled in (kept if the user edited it).
pub struct CaptureState {
    pub window: CaptureWindow,
    pub shown_name: String,
    pub shown_dir: String,
}

pub struct App {
    pub core: Core,
    pub rt: tokio::runtime::Handle,
    pub main: MainWindow,
    pub list: List,
    pub settings_page: crate::settings_page::Page,
    pub queues: Rc<VecModel<QueueRow>>,
    pub captures: RefCell<HashMap<String, CaptureState>>,
    pub videos: RefCell<HashMap<String, VideoState>>,
    pub details: RefCell<HashMap<String, (DetailsWindow, slint::Timer)>>,
}

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

impl App {
    pub fn install(core: Core, rt: tokio::runtime::Handle, main: MainWindow) -> Rc<App> {
        let app = Rc::new(App {
            core,
            rt,
            main,
            list: List::new(),
            settings_page: crate::settings_page::Page::new(),
            queues: Rc::new(VecModel::default()),
            captures: RefCell::default(),
            videos: RefCell::default(),
            details: RefCell::default(),
        });
        APP.with(|a| a.set(app.clone()).ok().expect("app installed twice"));
        app
    }
}

/// The app; only on the UI thread, after `App::install`.
pub fn app() -> Rc<App> {
    APP.with(|a| a.get().expect("app not installed").clone())
}

/// Run `f` on the UI thread on the next turn of the event loop (e.g. to drop a window from
/// inside one of its own callbacks).
pub fn later(f: impl FnOnce() + 'static) {
    slint::Timer::single_shot(Duration::ZERO, f);
}

/// Ask the desktop for a folder (xdg portal), then hand it to `done` on the UI thread.
pub fn pick_folder(start: String, done: impl FnOnce(String) + Send + 'static) {
    app().rt.spawn(async move {
        let mut dialog = rfd::AsyncFileDialog::new();
        if !start.is_empty() {
            dialog = dialog.set_directory(&start);
        }
        if let Some(dir) = dialog.pick_folder().await {
            let path = dir.path().display().to_string();
            let _ = slint::invoke_from_event_loop(move || done(path));
        }
    });
}

/// Open a folder in the file manager (Explorer on Windows).
pub fn open_folder(path: &std::path::Path) {
    let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
    if let Err(e) = std::process::Command::new(opener).arg(path).spawn() {
        tracing::warn!("{opener} {}: {e}", path.display());
    }
}

/// A desktop notification, when the user has them on.
pub fn notify(summary: &str, body: &str) {
    if !app().core.settings().general.notifications {
        return;
    }
    let (summary, body) = (summary.to_string(), body.to_string());
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Crazy Diamond")
            .summary(&summary)
            .body(&body)
            .icon("folder-download")
            .show();
    });
}

/// Bring the main window up (from the tray or a second launch).
pub fn show_main() {
    let a = app();
    if let Err(e) = a.main.show() {
        tracing::warn!("show main window: {e}");
    }
}
