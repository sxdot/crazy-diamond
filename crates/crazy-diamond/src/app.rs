//! The app's shared state, reachable from any callback on the UI thread.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use prism_core::events::CaptureInfo;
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
    /// The choices shown, in order: what a download picks from.
    pub choices: Vec<serde_json::Value>,
    pub preselected: Option<String>,
    /// The title shown: the probe's, else the page's.
    pub title: String,
    /// A playlist probe's video count; `None` for a single video or a failed probe.
    pub playlist_videos: Option<usize>,
    /// Why the probe failed, as the core reported it.
    pub error: Option<String>,
}

/// The last thing the "Download file" window said about extracting one file from the archive,
/// kept so a language change can say it again without asking the core.
pub enum ZipInfo {
    /// Nothing has been asked of the archive.
    None,
    /// The extraction is under way.
    Loading,
    /// The file was written to this path.
    Saved(PathBuf),
    /// The extraction failed; the text is the core's own wording and is never translated.
    Failed(String),
    /// Listing the archive failed; likewise the core's own wording.
    Raw(String),
}

/// An open "Download file" window, the name it last filled in (kept if the user edited it), and
/// the last probe, whose texts the window shows.
pub struct CaptureState {
    pub window: CaptureWindow,
    pub shown_name: String,
    pub shown_dir: String,
    pub info: CaptureInfo,
    pub zip_info: ZipInfo,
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

/// Bring the main window up (from the tray or a second launch) and give it focus.
pub fn show_main() {
    let a = app();
    if show_main_window(&a.main) {
        focus_main_window();
    }
}

/// Show the window, restoring it first when it is minimized. Returns whether it was on screen
/// already: then `show()` maps nothing new and the compositor has to be asked for focus.
pub fn show_main_window(window: &MainWindow) -> bool {
    let w = window.window();
    let was_open = w.is_visible();
    if w.is_minimized() {
        w.set_minimized(false);
    }
    if let Err(e) = w.show() {
        tracing::warn!("show main window: {e}");
    }
    was_open
}

/// The tray icon's left click: hide the window when it is on screen, bring it back otherwise.
pub fn toggle_main() {
    let a = app();
    if toggle_main_window(&a.main) {
        focus_main_window();
    }
}

/// Hide a window that is on screen and show one that is not; returns true when the window ended up
/// visible though it was open already. Visibility comes from the window itself, so it cannot drift
/// from the window manager: a minimized window counts as off screen, a visible but unfocused one is
/// still on screen and gets hidden.
pub fn toggle_main_window(window: &MainWindow) -> bool {
    let w = window.window();
    if w.is_visible() && !w.is_minimized() {
        if let Err(e) = w.hide() {
            tracing::warn!("hide main window: {e}");
        }
        false
    } else {
        show_main_window(window)
    }
}

/// A window that was hidden is mapped anew and focused by the compositor; one that was open already
/// (off screen, or behind others) needs asking for.
fn focus_main_window() {
    #[cfg(target_os = "linux")]
    crate::raise::focus_main();
}

/// The language changed: rebuild the strings the UI cannot refresh by copying values.
/// Later modules add their own hooks here (list rows, status bar, …).
pub fn retranslate() {
    // A toast is a finished sentence in the old language; drop it first so a message a hook below
    // sets in the new language survives.
    app().main.set_message("".into());
    crate::settings_page::relabel();
    crate::pages::reload_queues();
    crate::pages::retranslate();
    app().list.relocalize();
    crate::tray::reload();
    crate::status_bar();
    crate::actions::retranslate();
    crate::windows::retranslate();
    crate::lists::retranslate();
    crate::models::retranslate();
    crate::grab::retranslate();
    crate::media_tools::retranslate();
    crate::statistics::retranslate();
    crate::mini::retranslate();
    crate::browser::refresh_status();
    crate::plugins::retranslate();
}

#[cfg(test)]
mod tests {
    //! What a headless run can prove: the toggle reads and writes the window's own visibility and
    //! minimized state. The testing backend has no window manager, so raising, focusing and a real
    //! tray click stay manual checks.

    use std::cell::OnceCell;

    use super::*;

    thread_local! {
        static BACKEND: OnceCell<()> = const { OnceCell::new() };
    }

    fn init_backend() {
        BACKEND.with(|cell| {
            cell.get_or_init(|| i_slint_backend_testing::init_no_event_loop());
        });
    }

    fn window() -> MainWindow {
        init_backend();
        MainWindow::new().expect("create main window")
    }

    #[test]
    fn toggle_hides_a_window_that_is_on_screen() {
        let w = window();
        w.show().expect("show main window");
        assert!(w.window().is_visible());
        assert!(!toggle_main_window(&w), "hiding ends up off screen");
        assert!(
            !w.window().is_visible(),
            "a click on a visible window hides it"
        );
    }

    #[test]
    fn toggle_brings_the_window_back() {
        let w = window();
        w.show().expect("show main window");
        toggle_main_window(&w);
        assert!(
            !toggle_main_window(&w),
            "a window that was hidden is mapped, not focused twice"
        );
        assert!(w.window().is_visible(), "the next click shows it again");
        assert!(!w.window().is_minimized());
    }

    #[test]
    fn toggle_restores_a_minimized_window() {
        let w = window();
        w.show().expect("show main window");
        w.window().set_minimized(true);
        assert!(w.window().is_minimized());
        assert!(
            toggle_main_window(&w),
            "an open but minimized window is asked for"
        );
        assert!(!w.window().is_minimized(), "the toggle un-minimizes it");
        assert!(w.window().is_visible());
    }

    #[test]
    fn show_leaves_a_visible_window_visible() {
        let w = window();
        w.show().expect("show main window");
        assert!(
            show_main_window(&w),
            "a visible window was on screen already"
        );
        assert!(w.window().is_visible());
        toggle_main_window(&w);
        assert!(!show_main_window(&w), "a hidden window is mapped anew");
        assert!(w.window().is_visible());
    }
}
