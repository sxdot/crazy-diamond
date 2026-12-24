//! The main list's actions: selection, the toolbar, the right-click menus and their dialogs.

use std::cell::RefCell;
use std::path::PathBuf;

use prism_core::manager::ItemPatch;
use prism_core::model::{Category, DownloadItem, PostAction, Queue, Status};
use slint::ComponentHandle;

use crate::{MainWindow, RowMenuAction, SelectionAction, SideMenuAction};
use crate::app::{app, open_folder, pick_folder};
use crate::i18n;
use crate::rows::{category_display_name, queue_display_name};

/// What the open dialog acts on.
#[derive(Default)]
enum Pending {
    #[default]
    None,
    Delete { ids: Vec<String>, permanent: bool },
    Redownload(Vec<String>),
    Properties(String),
    RefreshUrl(String),
    SpeedLimit(Vec<String>),
    Category,
    Queue,
    /// The "when the queue finishes" prompt: kept so its text can be rebuilt on a language change.
    PostAction { action: PostAction, seconds: u32 },
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::default();
}

fn set_pending(p: Pending) {
    PENDING.with(|x| *x.borrow_mut() = p);
}

fn take_pending() -> Pending {
    PENDING.with(|x| std::mem::take(&mut *x.borrow_mut()))
}

fn say(msg: impl Into<String>) {
    app().main.set_message(msg.into().into());
}

pub fn wire(main: &MainWindow) {
    main.on_set_view(|key| {
        let a = app();
        a.list.set_view(&key);
        a.main.set_view(key.clone());
        a.main.set_view_title(view_title(&key).into());
        refresh_selection();
    });
    main.on_search_changed(|text| {
        app().list.set_search(&text);
        refresh_selection();
    });
    main.on_row_click(|id, ctrl, shift| {
        app().list.click(&id, ctrl, shift);
        refresh_selection();
    });
    main.on_row_context(|id| {
        app().list.context(&id);
        refresh_selection();
    });
    main.on_select_all(|| {
        app().list.select_all();
        refresh_selection();
    });
    main.on_row_activate(|id| {
        let Some(item) = app().list.item(&id) else { return };
        if item.status == Status::Completed {
            open_file(&item);
        } else {
            crate::windows::open_details(id.to_string());
        }
    });
    main.on_row_menu(|id, action, arg| {
        let a = app();
        // A menu on a selected row acts on the whole selection; on another row, on that row.
        let ids = {
            let sel = a.list.selection();
            if sel.iter().any(|s| *s == id.as_str()) { sel } else { vec![id.to_string()] }
        };
        act(action, ids, &arg);
    });
    main.on_selection(|action| {
        let ids = app().list.selection();
        if !ids.is_empty() {
            act(row_action(action), ids, "");
        }
    });
    main.on_toggle_limiter(|| {
        if let Err(e) = app().core.toggle_speed_limiter() {
            say(i18n::t_with("Could not change the speed limiter: {e}", &[("e", format!("{e:#}"))]));
        }
    });
    main.on_empty_trash(|| {
        let a = app();
        let core = a.core.clone();
        a.rt.spawn(async move {
            if let Err(e) = core.empty_trash().await {
                let msg = i18n::t_with("Could not empty the trash: {e}", &[("e", format!("{e:#}"))]);
                let _ = slint::invoke_from_event_loop(move || say(msg));
            }
        });
    });
    main.on_side_menu(|action, key| {
        let a = app();
        if let Some(id) = key.strip_prefix("cat:") {
            let Some(cat) = a.list.categories().into_iter().find(|c| c.id == id) else { return };
            match action {
                SideMenuAction::EditCategory => open_category(Some(cat)),
                SideMenuAction::OpenCategoryFolder => {
                    let dir = cat.save_dir.unwrap_or_else(|| a.core.settings().downloads.default_dir.clone());
                    open_folder(&dir);
                }
                SideMenuAction::DeleteCategory => delete_category(&cat.id),
                _ => {}
            }
        } else if let Some(id) = key.strip_prefix("queue:") {
            match action {
                SideMenuAction::StartQueue => a.core.start_queue(id),
                SideMenuAction::StopQueue => a.core.stop_queue(id),
                SideMenuAction::DeleteQueue => {
                    if let Err(e) = a.core.delete_queue(id) {
                        say(i18n::t_with("Could not delete the queue: {e}", &[("e", format!("{e:#}"))]));
                    }
                }
                _ => {}
            }
        }
    });
    main.on_new_category(|| open_category(None));
    main.on_open_torrent(crate::lists::pick_torrent_file);
    main.on_batch_from_text(|t| crate::lists::batch_from_text(&t));
    main.on_cancel_post_action(|| {
        app().core.cancel_post_action();
        set_pending(Pending::None);
        say(i18n::t("Cancelled"));
    });
    main.on_dialog_ok(dialog_ok);
    main.on_dialog_browse(|| {
        let a = app();
        let m = &a.main;
        let category = m.get_dialog() == "category";
        let start = if category { m.get_c_folder() } else { m.get_p_folder() };
        let weak = m.as_weak();
        pick_folder(start.to_string(), move |dir| {
            if let Some(w) = weak.upgrade() {
                if category { w.set_c_folder(dir.into()) } else { w.set_p_folder(dir.into()) }
            }
        });
    });
    main.on_dialog_delete_category(|| {
        let id = app().main.get_c_id().to_string();
        app().main.set_dialog("".into());
        delete_category(&id);
    });
    // The title of the view the window opens on. `view-title` has an English default and no
    // callback runs when the start view is the default one, so it is filled here, once the app
    // (and its language) exists.
    main.set_view_title(view_title(&main.get_view()).into());
}

/// After the list or selection changes: the toolbar's count.
pub fn refresh_selection() {
    let a = app();
    a.main.set_selected_count(a.list.selection().len() as i32);
}

fn view_title(key: &str) -> String {
    let a = app();
    view_title_for(key, &a.list.categories(), &a.core.queues())
}

/// The title of a sidebar view. The built-in statuses are translated every time; a category or a
/// queue is shown the way the sidebar shows it, so a built-in name translates only until it is
/// renamed and a user's own name never does.
fn view_title_for(key: &str, categories: &[Category], queues: &[Queue]) -> String {
    match key {
        "all" => i18n::t("All downloads"),
        "unfinished" => i18n::t("Unfinished"),
        "finished" => i18n::t("Finished"),
        "trash" => i18n::t("Trash"),
        k => {
            if let Some(id) = k.strip_prefix("cat:") {
                categories.iter().find(|c| c.id == id).map(category_display_name).unwrap_or_default()
            } else if let Some(id) = k.strip_prefix("queue:") {
                queues.iter().find(|q| q.id == id).map(queue_display_name).unwrap_or_default()
            } else {
                String::new()
            }
        }
    }
}

fn items(ids: &[String]) -> Vec<DownloadItem> {
    let a = app();
    ids.iter().filter_map(|i| a.list.item(i)).collect()
}

/// The object of the delete prompt: one quoted file name, or a counted "3 downloads".
fn delete_what(list: &[DownloadItem]) -> String {
    match list {
        [one] => format!("“{}”", one.file_name),
        many => i18n::tn("{count} downloads", many.len() as i64, &[]),
    }
}

/// The delete prompt itself. `what` is already a finished phrase (a quoted name or a counted one),
/// so the translation leaves it as it is.
fn delete_text(what: &str, permanent: bool, use_trash: bool) -> String {
    if permanent {
        i18n::t_with("Remove {what} from the list for good.", &[("what", what.to_string())])
    } else if use_trash {
        i18n::t_with(
            "Move {what} to the trash. You can restore them from there.",
            &[("what", what.to_string())],
        )
    } else {
        i18n::t_with("Remove {what} from the list.", &[("what", what.to_string())])
    }
}

/// The speed-limit prompt: the one file's name, or how many downloads the limit applies to.
fn speed_limit_text(list: &[DownloadItem]) -> String {
    match list {
        [one] => i18n::t_with("Limit the speed of {name}.", &[("name", one.file_name.clone())]),
        many => i18n::tn("Limit the speed of each of these {count} downloads.", many.len() as i64, &[]),
    }
}

/// The full paths of the finished downloads among `list`, one per line; `None` when none has
/// finished, since an unfinished download has no file at its final path yet.
fn finished_paths(list: &[DownloadItem]) -> Option<String> {
    let paths: Vec<String> =
        list.iter().filter(|i| i.status == Status::Completed).map(|i| i.path().display().to_string()).collect();
    (!paths.is_empty()).then(|| paths.join("\n"))
}

/// The "download again" warning: one finished file, or several.
fn redownload_text(count: usize) -> String {
    i18n::tn("Starting over replaces the finished file on disk.", count as i64, &[])
}

fn row_action(action: SelectionAction) -> RowMenuAction {
    match action {
        SelectionAction::Open => RowMenuAction::Open,
        SelectionAction::Toggle => RowMenuAction::Toggle,
        SelectionAction::Copy => RowMenuAction::Copy,
        SelectionAction::Resume => RowMenuAction::Resume,
        SelectionAction::Pause => RowMenuAction::Pause,
        SelectionAction::Restore => RowMenuAction::Restore,
        SelectionAction::Delete => RowMenuAction::Delete,
        SelectionAction::DeletePermanently => RowMenuAction::DeletePermanently,
        SelectionAction::Properties => RowMenuAction::Properties,
    }
}

fn act(action: RowMenuAction, ids: Vec<String>, arg: &str) {
    let a = app();
    let core = a.core.clone();
    let one = if ids.len() == 1 { a.list.item(&ids[0]) } else { None };
    match action {
        RowMenuAction::Open => {
            for i in items(&ids).iter().filter(|i| i.status == Status::Completed).take(5) {
                open_file(i);
            }
        }
        RowMenuAction::Reveal => {
            if let Some(i) = items(&ids).first() {
                reveal(i);
            }
        }
        RowMenuAction::Resume => core.start_items(&ids),
        RowMenuAction::Pause => core.pause_items(&ids),
        RowMenuAction::Toggle => {
            let list = items(&ids);
            if list.iter().any(|i| crate::rows::actions(i.status).1) {
                core.pause_items(&ids);
            } else {
                core.start_items(&ids);
            }
        }
        RowMenuAction::Redownload => {
            let list = items(&ids);
            let on_disk = list.iter().any(|i| i.status == Status::Completed && i.path().exists());
            if on_disk {
                let m = &a.main;
                m.set_d_text(redownload_text(ids.len()).into());
                set_pending(Pending::Redownload(ids));
                m.set_dialog("redownload".into());
            } else {
                redownload(&ids);
            }
        }
        RowMenuAction::RefreshUrl => {
            if let Some(i) = one {
                a.main.set_p_url(i.url.as_str().into());
                set_pending(Pending::RefreshUrl(i.id));
                a.main.set_dialog("refresh-url".into());
            }
        }
        RowMenuAction::SpeedLimit => {
            let list = items(&ids);
            let current = list.first().map(|i| i.speed_limit).unwrap_or(0);
            a.main.set_p_limit_kb((current / 1024) as i32);
            a.main.set_d_text(speed_limit_text(&list).into());
            set_pending(Pending::SpeedLimit(ids));
            a.main.set_dialog("speed-limit".into());
        }
        RowMenuAction::MoveFolder => {
            let start = items(&ids).first().map(|i| i.save_dir.display().to_string()).unwrap_or_default();
            pick_folder(start, move |dir| {
                let (moved, failed) = app().core.move_to_folder(&ids, &PathBuf::from(&dir));
                say(if failed > 0 {
                    i18n::t_with(
                        "Moved {moved}, {failed} could not be moved (pause running downloads first)",
                        &[("moved", moved.to_string()), ("failed", failed.to_string())],
                    )
                } else {
                    i18n::t_with("Moved {moved} to {dir}", &[("moved", moved.to_string()), ("dir", dir)])
                });
            });
        }
        RowMenuAction::Category => {
            let cat = arg.strip_prefix("cat:").unwrap_or(arg).to_string();
            for id in &ids {
                let patch = ItemPatch { category: Some(cat.clone()), ..ItemPatch::default() };
                if let Err(e) = core.update_item(id, patch) {
                    say(i18n::t_with("Could not change the category: {e}", &[("e", format!("{e:#}"))]));
                }
            }
        }
        RowMenuAction::Queue => {
            let q = arg.strip_prefix("queue:").map(str::to_string).filter(|q| !q.is_empty());
            core.assign_to_queue(&ids, q);
        }
        RowMenuAction::QueueUp => core.move_in_queue(&ids, -1),
        RowMenuAction::QueueDown => core.move_in_queue(&ids, 1),
        RowMenuAction::Copy => {
            let text = items(&ids).iter().map(|i| i.url.clone()).collect::<Vec<_>>().join("\n");
            let done = i18n::t(if ids.len() > 1 { "Links copied" } else { "Link copied" });
            copy_text(text, done);
        }
        RowMenuAction::CopyPath => {
            let list = items(&ids);
            if let Some(text) = finished_paths(&list) {
                let count = list.iter().filter(|i| i.status == Status::Completed).count();
                copy_text(text, i18n::t(if count > 1 { "File paths copied" } else { "File path copied" }));
            }
        }
        RowMenuAction::Details => {
            if let Some(i) = one {
                crate::windows::open_details(i.id);
            }
        }
        RowMenuAction::Pin => {
            let all = items(&ids).iter().all(|i| i.pinned);
            core.set_pinned(&ids, !all);
        }
        RowMenuAction::Properties => {
            if let Some(i) = one {
                let m = &a.main;
                m.set_p_name(i.file_name.as_str().into());
                m.set_p_folder(i.save_dir.display().to_string().into());
                m.set_p_url(i.url.as_str().into());
                m.set_p_description(i.description.as_str().into());
                m.set_p_checksum(i.checksum.clone().unwrap_or_default().into());
                m.set_p_connections(i.connections.max(1) as i32);
                m.set_p_limit_kb((i.speed_limit / 1024) as i32);
                set_pending(Pending::Properties(i.id));
                m.set_dialog("properties".into());
            }
        }
        RowMenuAction::Delete | RowMenuAction::DeleteFiles | RowMenuAction::DeletePermanently => {
            let permanent = matches!(action, RowMenuAction::DeletePermanently);
            // A plain Delete with confirmation turned off skips the dialog.
            if matches!(action, RowMenuAction::Delete) && !core.settings().general.confirm_delete {
                return delete(ids, false, false);
            }
            let what = delete_what(&items(&ids));
            let m = &a.main;
            m.set_d_text(delete_text(&what, permanent, core.settings().general.use_trash).into());
            m.set_d_with_files(matches!(action, RowMenuAction::DeleteFiles));
            m.set_d_permanent(permanent);
            set_pending(Pending::Delete { ids, permanent });
            m.set_dialog("delete".into());
        }
        RowMenuAction::Restore => core.restore_items(&ids),
        RowMenuAction::Extract => {
            let d = core.settings().downloads;
            for i in items(&ids).iter().filter(|i| i.status == Status::Completed) {
                if crate::extract::kind_of(&i.file_name).is_some() {
                    crate::extract::run(i.path(), d.extract_to_folder, false);
                }
            }
        }
        RowMenuAction::Tools => {
            let paths = items(&ids).iter().filter(|i| i.status == Status::Completed).map(|i| i.path()).collect();
            crate::media_tools::open_with(paths);
        }
    }
}

fn dialog_ok() {
    let a = app();
    let m = &a.main;
    let core = a.core.clone();
    m.set_dialog("".into());
    match take_pending() {
        Pending::None => {}
        Pending::Delete { ids, permanent } => delete(ids, m.get_d_with_files(), permanent),
        Pending::Redownload(ids) => redownload(&ids),
        Pending::Properties(id) => {
            let Some(item) = a.list.item(&id) else { return };
            let name = m.get_p_name().trim().to_string();
            let folder = PathBuf::from(m.get_p_folder().trim());
            let url = m.get_p_url().trim().to_string();
            let checksum = m.get_p_checksum().trim().to_string();
            let patch = ItemPatch {
                file_name: (name != item.file_name && !name.is_empty()).then_some(name),
                save_dir: (folder != item.save_dir && !folder.as_os_str().is_empty()).then_some(folder),
                description: Some(m.get_p_description().to_string()),
                url: (url != item.url && !url.is_empty()).then_some(url),
                connections: Some(m.get_p_connections().clamp(1, 32) as u8),
                speed_limit: Some(m.get_p_limit_kb().max(0) as u64 * 1024),
                checksum: Some((!checksum.is_empty()).then_some(checksum)),
                ..ItemPatch::default()
            };
            match core.update_item(&id, patch) {
                Ok(_) => say(i18n::t("Saved")),
                Err(e) => say(i18n::t_with("Could not save: {e}", &[("e", format!("{e:#}"))])),
            }
        }
        Pending::RefreshUrl(id) => {
            let patch = ItemPatch { url: Some(m.get_p_url().trim().to_string()), ..ItemPatch::default() };
            match core.update_item(&id, patch) {
                Ok(_) => say(i18n::t("Address updated")),
                Err(e) => say(i18n::t_with("Could not change the address: {e}", &[("e", format!("{e:#}"))])),
            }
        }
        Pending::SpeedLimit(ids) => {
            let limit = m.get_p_limit_kb().max(0) as u64 * 1024;
            for id in ids {
                let patch = ItemPatch { speed_limit: Some(limit), ..ItemPatch::default() };
                if let Err(e) = core.update_item(&id, patch) {
                    say(i18n::t_with("Could not set the limit: {e}", &[("e", format!("{e:#}"))]));
                }
            }
        }
        Pending::Queue => crate::pages::save_queue(),
        Pending::Category => {
            let id = m.get_c_id().to_string();
            let mut cat = a.list.categories().into_iter().find(|c| c.id == id).unwrap_or_default();
            cat.name = m.get_c_name().trim().to_string();
            cat.extensions = m
                .get_c_extensions()
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|e| !e.is_empty())
                .map(str::to_string)
                .collect();
            let dir = m.get_c_folder().trim().to_string();
            cat.save_dir = (!dir.is_empty()).then(|| PathBuf::from(dir));
            match core.upsert_category(cat) {
                Ok(cats) => app().list.set_categories(&cats),
                Err(e) => say(i18n::t_with("Could not save the category: {e}", &[("e", format!("{e:#}"))])),
            }
        }
        Pending::PostAction { .. } => {}
    }
}

pub fn open_queue_dialog() {
    set_pending(Pending::Queue);
    app().main.set_dialog("queue".into());
}

fn open_category(cat: Option<Category>) {
    let m = &app().main;
    let c = cat.unwrap_or_default();
    m.set_c_id(c.id.as_str().into());
    m.set_c_name(c.name.as_str().into());
    m.set_c_extensions(c.extensions.join(" ").into());
    m.set_c_folder(c.save_dir.map(|d| d.display().to_string()).unwrap_or_default().into());
    m.set_c_builtin(c.builtin);
    set_pending(Pending::Category);
    m.set_dialog("category".into());
}

fn delete_category(id: &str) {
    let a = app();
    match a.core.delete_category(id) {
        Ok(cats) => {
            a.list.set_categories(&cats);
            if a.list.view() == format!("cat:{id}") {
                a.main.invoke_set_view("all".into());
            }
        }
        Err(e) => say(i18n::t_with("Could not delete the category: {e}", &[("e", format!("{e:#}"))])),
    }
}

fn delete(ids: Vec<String>, with_files: bool, permanent: bool) {
    let a = app();
    let core = a.core.clone();
    a.rt.spawn(async move {
        if let Err(e) = core.delete_items(&ids, with_files, permanent).await {
            let msg = i18n::t_with("Could not delete: {e}", &[("e", format!("{e:#}"))]);
            let _ = slint::invoke_from_event_loop(move || say(msg));
        }
    });
}

fn redownload(ids: &[String]) {
    let core = app().core.clone();
    for id in ids {
        if let Err(e) = core.redownload(id) {
            say(i18n::t_with("Could not download again: {e}", &[("e", format!("{e:#}"))]));
        }
    }
}

/// Copy `text` to the clipboard, then report `done` (already translated) or the failure.
pub fn copy_text(text: String, done: impl Into<String>) {
    let done = done.into();
    if clipboard_thread().send((text, done)).is_err() {
        say(i18n::t_with("Could not copy: {e}", &[("e", "the clipboard is unavailable".to_string())]));
    }
}

type CopyJob = (String, String);

/// One thread owns the app's clipboard for as long as the app runs. On Linux the copied text
/// lives in the process that copied it: through X11 (and Xwayland) arboard serves it only while
/// a `Clipboard` is alive, and dropping the last one hands it to a clipboard manager if there is
/// one, which many Wayland desktops lack. A `Clipboard` made per copy and dropped straight away
/// therefore left the clipboard unchanged. On Wayland arboard uses the data-control protocol
/// when the compositor offers it. The thread also keeps arboard's display-server calls off the
/// UI thread.
fn clipboard_thread() -> &'static std::sync::mpsc::Sender<CopyJob> {
    static SENDER: std::sync::OnceLock<std::sync::mpsc::Sender<CopyJob>> = std::sync::OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<CopyJob>();
        let spawned = std::thread::Builder::new().name("crazy-diamond-clipboard".into()).spawn(move || {
            let mut clipboard: Option<arboard::Clipboard> = None;
            for (text, done) in rx {
                if clipboard.is_none() {
                    clipboard = arboard::Clipboard::new().map_err(|e| tracing::warn!("clipboard unavailable: {e}")).ok();
                }
                let result = match clipboard.as_mut() {
                    Some(c) => c.set_text(text).map_err(|e| e.to_string()),
                    None => Err("no clipboard".to_string()),
                };
                let msg = match result {
                    Ok(()) => done,
                    Err(e) => {
                        // Start over with a fresh connection next time.
                        clipboard = None;
                        i18n::t_with("Could not copy: {e}", &[("e", e)])
                    }
                };
                let _ = slint::invoke_from_event_loop(move || say(msg));
            }
        });
        if let Err(e) = spawned {
            tracing::error!("could not start the clipboard thread: {e}");
        }
        tx
    })
}

/// Open a finished file with the desktop's default app.
pub fn open_file(item: &DownloadItem) {
    let path = item.path();
    if !path.exists() {
        return say(i18n::t_with("{name} is no longer on disk", &[("name", item.file_name.clone())]));
    }
    let result = if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "start", ""]).arg(&path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(&path).spawn()
    };
    if let Err(e) = result {
        say(i18n::t_with("Could not open the file: {e}", &[("e", e.to_string())]));
    }
}

/// Show a file in its folder (selected, where the file manager can do that).
pub fn reveal(item: &DownloadItem) {
    let path = item.path();
    if cfg!(windows) && path.exists() {
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
        return;
    }
    if !cfg!(windows) && path.exists() {
        // The FileManager1 D-Bus interface selects the file in Dolphin, Nautilus, Nemo, ...
        let uri = url::Url::from_file_path(&path).map(|u| u.to_string()).unwrap_or_default();
        let ok = std::process::Command::new("dbus-send")
            .args([
                "--session",
                "--dest=org.freedesktop.FileManager1",
                "--type=method_call",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
            ])
            .arg(format!("array:string:{uri}"))
            .arg("string:")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return;
        }
    }
    open_folder(&item.save_dir);
}

/// What the queue's "when finished" action does, in words. Empty for the actions that never prompt.
fn post_action_what(action: &PostAction) -> String {
    match action {
        PostAction::Exit => i18n::t("Crazy Diamond quits"),
        PostAction::Sleep => i18n::t("The computer goes to sleep"),
        PostAction::Hibernate => i18n::t("The computer hibernates"),
        PostAction::Shutdown => i18n::t("The computer shuts down"),
        PostAction::Lock => i18n::t("The screen locks"),
        PostAction::Command(_) => i18n::t("The command runs"),
        PostAction::Sound | PostAction::None => String::new(),
    }
}

/// The prompt's sentence, with the seconds counted in the user's language.
fn post_action_text(action: &PostAction, seconds: u32) -> String {
    i18n::tn(
        "{what} in {count} seconds, because the queue finished.",
        seconds as i64,
        &[("what", post_action_what(action))],
    )
}

/// The same, for the desktop notification.
fn post_action_notice(action: &PostAction, seconds: u32) -> String {
    i18n::tn("{what} in {count} seconds", seconds as i64, &[("what", post_action_what(action))])
}

/// A queue's "when finished" action is about to run: say so, with a way to stop it.
pub fn post_action_pending(action: &PostAction, seconds: u32) {
    if matches!(action, PostAction::Sound | PostAction::None) {
        return;
    }
    let m = &app().main;
    m.set_d_text(post_action_text(action, seconds).into());
    crate::app::notify(&i18n::t("Queue finished"), &post_action_notice(action, seconds));
    set_pending(Pending::PostAction { action: action.clone(), seconds });
    m.set_dialog("post-action".into());
    crate::app::show_main();
}

/// The sentence of an open dialog, rebuilt from what it acts on. `None` for the dialogs whose text is
/// not a plain sentence (properties, the queue and category editors) and for nothing pending.
fn dialog_text(pending: &Pending, list: &[DownloadItem], use_trash: bool) -> Option<String> {
    match pending {
        Pending::Delete { permanent, .. } => Some(delete_text(&delete_what(list), *permanent, use_trash)),
        Pending::Redownload(ids) => Some(redownload_text(ids.len())),
        Pending::SpeedLimit(_) => Some(speed_limit_text(list)),
        Pending::PostAction { action, seconds } => Some(post_action_text(action, *seconds)),
        _ => None,
    }
}

/// The language changed: the window title and the text of a dialog that is still open are plain
/// strings handed to the UI, so re-derive them. A dialog that is not open is left alone.
pub fn retranslate() {
    let a = app();
    let m = &a.main;
    m.set_view_title(view_title(&m.get_view()).into());
    if m.get_dialog().is_empty() {
        return;
    }
    let use_trash = a.core.settings().general.use_trash;
    // Build the text inside the borrow and write the property after it ends: a callback that
    // re-entered `set_pending` would otherwise hit a double borrow of `PENDING`.
    let text = PENDING.with(|slot| {
        let pending = slot.borrow();
        let list = match &*pending {
            Pending::Delete { ids, .. } | Pending::Redownload(ids) | Pending::SpeedLimit(ids) => items(ids),
            _ => Vec::new(),
        };
        dialog_text(&pending, &list, use_trash)
    });
    if let Some(text) = text {
        m.set_d_text(text.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, name: &str) -> DownloadItem {
        DownloadItem { id: id.into(), file_name: name.into(), ..DownloadItem::default() }
    }

    fn category(name: &str) -> Category {
        Category { id: "video".into(), name: name.into(), builtin: true, ..Category::default() }
    }

    fn queue(name: &str) -> Queue {
        Queue { id: "main".into(), name: name.into(), builtin: true, ..Queue::default() }
    }

    /// "Copy file path" copies the full path of each finished download, one per line, and
    /// skips downloads that have not finished.
    #[test]
    fn finished_paths_skip_unfinished_downloads() {
        let mut a = item("a", "one.zip");
        a.save_dir = PathBuf::from("/home/me/Downloads");
        a.status = Status::Completed;
        let mut b = item("b", "two.iso");
        b.save_dir = PathBuf::from("/srv/files");
        b.status = Status::Completed;
        let mut c = item("c", "three.mkv");
        c.save_dir = PathBuf::from("/home/me/Videos");
        c.status = Status::Downloading;
        let one = PathBuf::from("/home/me/Downloads").join("one.zip").display().to_string();
        let two = PathBuf::from("/srv/files").join("two.iso").display().to_string();
        assert_eq!(finished_paths(&[a.clone()]), Some(one.clone()));
        assert_eq!(finished_paths(&[a, c.clone(), b]), Some(format!("{one}\n{two}")));
        assert_eq!(finished_paths(&[c]), None);
        assert_eq!(finished_paths(&[]), None);
    }

    #[test]
    fn selection_actions_map_to_the_same_row_actions() {
        assert!(matches!(row_action(SelectionAction::Open), RowMenuAction::Open));
        assert!(matches!(row_action(SelectionAction::Toggle), RowMenuAction::Toggle));
        assert!(matches!(row_action(SelectionAction::Copy), RowMenuAction::Copy));
        assert!(matches!(row_action(SelectionAction::Resume), RowMenuAction::Resume));
        assert!(matches!(row_action(SelectionAction::Pause), RowMenuAction::Pause));
        assert!(matches!(row_action(SelectionAction::Restore), RowMenuAction::Restore));
        assert!(matches!(row_action(SelectionAction::Delete), RowMenuAction::Delete));
        assert!(matches!(row_action(SelectionAction::DeletePermanently), RowMenuAction::DeletePermanently));
        assert!(matches!(row_action(SelectionAction::Properties), RowMenuAction::Properties));
    }

    /// The four sidebar statuses are words of the current language.
    #[test]
    fn view_titles_follow_the_language() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert_eq!(view_title_for("all", &[], &[]), "Все скачивания");
        assert_eq!(view_title_for("unfinished", &[], &[]), "Незавершённые");
        assert_eq!(view_title_for("finished", &[], &[]), "Завершено");
        assert_eq!(view_title_for("trash", &[], &[]), "Корзина");
        assert_eq!(view_title_for("elsewhere", &[], &[]), "");
        crate::i18n::apply("en");
        assert_eq!(view_title_for("all", &[], &[]), "All downloads");
        assert_eq!(view_title_for("unfinished", &[], &[]), "Unfinished");
        assert_eq!(view_title_for("finished", &[], &[]), "Finished");
        assert_eq!(view_title_for("trash", &[], &[]), "Trash");
        assert_eq!(view_title_for("elsewhere", &[], &[]), "");
    }

    /// The window opens on the default view ("all"), and `actions::wire` fills its title from
    /// `view_title_for`. Slint's own default is the English "All downloads", so a Russian start
    /// must not rely on a callback that only fires for non-default views.
    #[test]
    fn startup_view_title_follows_the_language() {
        let _guard = crate::i18n::test_lock();
        let list = crate::rows::List::new();
        assert_eq!(list.view(), "all", "the default start view");
        crate::i18n::apply("ru");
        assert_eq!(view_title_for(&list.view(), &[], &[]), "Все скачивания");
        crate::i18n::apply("en");
        assert_eq!(view_title_for(&list.view(), &[], &[]), "All downloads");
    }

    /// A category or queue view shows the name the sidebar shows: the built-in name is translated
    /// only while it is untouched, a renamed one and a user's own are not.
    #[test]
    fn category_and_queue_titles_translate_only_until_renamed() {
        let _guard = crate::i18n::test_lock();
        let video = category("Video");
        let renamed = category("Movies");
        let main = queue("Main queue");
        let night = queue("Night");
        crate::i18n::apply("ru");
        assert_eq!(view_title_for("cat:video", &[video.clone()], &[]), "Видео");
        assert_eq!(view_title_for("cat:video", &[renamed.clone()], &[]), "Movies");
        assert_eq!(view_title_for("queue:main", &[], &[main.clone()]), "Основная очередь");
        assert_eq!(view_title_for("queue:main", &[], &[night.clone()]), "Night");
        assert_eq!(view_title_for("cat:gone", &[video.clone()], &[]), "");
        crate::i18n::apply("en");
        assert_eq!(view_title_for("cat:video", &[video, renamed], &[]), "Video");
        assert_eq!(view_title_for("queue:main", &[], &[main, night]), "Main queue");
        assert_eq!(view_title_for("queue:gone", &[], &[]), "");
    }

    /// The delete prompt: a quoted file name or a counted phrase, and the wording that matches the
    /// permanent flag and the live "move to the trash" setting.
    #[test]
    fn delete_prompt_follows_the_language_and_the_trash_setting() {
        let _guard = crate::i18n::test_lock();
        let one = vec![item("a", "a.txt")];
        let three = vec![item("a", "a.txt"), item("b", "b.txt"), item("c", "c.txt")];
        let five = vec![
            item("a", "a.txt"),
            item("b", "b.txt"),
            item("c", "c.txt"),
            item("d", "d.txt"),
            item("e", "e.txt"),
        ];

        crate::i18n::apply("ru");
        let what = delete_what(&one);
        assert_eq!(what, "“a.txt”");
        assert_eq!(delete_text(&what, true, false), "Удалить “a.txt” из списка навсегда.");
        assert_eq!(
            delete_text(&what, false, true),
            "Переместить “a.txt” в корзину. Оттуда это можно восстановить."
        );
        assert_eq!(delete_text(&what, false, false), "Удалить “a.txt” из списка.");
        assert_eq!(delete_what(&three), "3 скачивания");
        assert_eq!(delete_what(&five), "5 скачиваний");
        assert_eq!(delete_text("2 скачивания", true, false), "Удалить 2 скачивания из списка навсегда.");

        crate::i18n::apply("en");
        assert_eq!(delete_text(&what, true, false), "Remove “a.txt” from the list for good.");
        assert_eq!(
            delete_text(&what, false, true),
            "Move “a.txt” to the trash. You can restore them from there."
        );
        assert_eq!(delete_text(&what, false, false), "Remove “a.txt” from the list.");
        assert_eq!(delete_what(&three), "3 downloads");
        assert_eq!(delete_what(&five), "5 downloads");
        assert_eq!(delete_text("2 downloads", true, false), "Remove 2 downloads from the list for good.");
    }

    /// The speed-limit prompt names the one file, or says how many downloads the limit covers.
    #[test]
    fn speed_limit_prompt_names_the_file_or_counts_the_selection() {
        let _guard = crate::i18n::test_lock();
        let one = vec![item("a", "a.txt")];
        let two = vec![item("a", "a.txt"), item("b", "b.txt")];
        crate::i18n::apply("ru");
        assert_eq!(speed_limit_text(&one), "Ограничить скорость для a.txt.");
        assert_eq!(speed_limit_text(&two), "Ограничить скорость каждого из выбранных скачиваний (2).");
        crate::i18n::apply("en");
        assert_eq!(speed_limit_text(&one), "Limit the speed of a.txt.");
        assert_eq!(speed_limit_text(&two), "Limit the speed of each of these 2 downloads.");
    }

    /// The post-action prompt and its notification: what happens, and the seconds counted in the
    /// user's language.
    #[test]
    fn post_action_prompt_and_notice_count_the_seconds() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert_eq!(post_action_what(&PostAction::Exit), "Crazy Diamond завершает работу");
        assert_eq!(
            post_action_text(&PostAction::Shutdown, 1),
            "Компьютер выключается через 1 секунду, потому что очередь завершена."
        );
        assert_eq!(
            post_action_text(&PostAction::Shutdown, 2),
            "Компьютер выключается через 2 секунды, потому что очередь завершена."
        );
        assert_eq!(
            post_action_text(&PostAction::Shutdown, 5),
            "Компьютер выключается через 5 секунд, потому что очередь завершена."
        );
        assert_eq!(
            post_action_notice(&PostAction::Sleep, 5),
            "Компьютер уходит в спящий режим через 5 секунд"
        );
        assert!(post_action_what(&PostAction::None).is_empty());
        assert!(post_action_what(&PostAction::Sound).is_empty());

        crate::i18n::apply("en");
        assert_eq!(
            post_action_text(&PostAction::Lock, 1),
            "The screen locks in 1 seconds, because the queue finished."
        );
        assert_eq!(
            post_action_text(&PostAction::Command("rm -rf /tmp/x".into()), 30),
            "The command runs in 30 seconds, because the queue finished."
        );
        assert_eq!(post_action_notice(&PostAction::Hibernate, 5), "The computer hibernates in 5 seconds");
        // English keeps the plural for one second, as the source did; Russian still says «секунду».
        assert_eq!(post_action_notice(&PostAction::Shutdown, 1), "The computer shuts down in 1 seconds");
    }

    /// A language change rebuilds the sentence of a dialog that is still open from the state it was
    /// opened with, and leaves every other dialog alone.
    ///
    /// `retranslate()` itself only reads the window (`get_dialog`/`get_view`) and writes `d-text`
    /// back, which needs a live Slint window; this drives the pure helper it calls, with the same
    /// stored `Pending` values. Manual check: open a delete/speed-limit/post-action dialog, switch
    /// Settings → General → Language, and the dialog's text changes language in place.
    #[test]
    fn language_switch_rebuilds_an_open_dialog() {
        let _guard = crate::i18n::test_lock();
        let one = vec![item("a", "a.txt")];
        let two = vec![item("a", "a.txt"), item("b", "b.txt")];
        let delete = Pending::Delete { ids: vec!["a".into()], permanent: false };
        let limit = Pending::SpeedLimit(vec!["a".into(), "b".into()]);
        let again = Pending::Redownload(vec!["a".into()]);
        let after = Pending::PostAction { action: PostAction::Shutdown, seconds: 5 };

        crate::i18n::apply("ru");
        assert_eq!(
            dialog_text(&delete, &one, true).as_deref(),
            Some("Переместить “a.txt” в корзину. Оттуда это можно восстановить.")
        );
        // The live setting is read again, so it changes the wording on a language change too.
        assert_eq!(dialog_text(&delete, &one, false).as_deref(), Some("Удалить “a.txt” из списка."));
        assert_eq!(
            dialog_text(&limit, &two, false).as_deref(),
            Some("Ограничить скорость каждого из выбранных скачиваний (2).")
        );
        assert_eq!(
            dialog_text(&again, &one, false).as_deref(),
            Some("Новый запуск заменит готовый файл на диске.")
        );
        assert_eq!(
            dialog_text(&after, &[], false).as_deref(),
            Some("Компьютер выключается через 5 секунд, потому что очередь завершена.")
        );

        crate::i18n::apply("en");
        assert_eq!(
            dialog_text(&delete, &one, true).as_deref(),
            Some("Move “a.txt” to the trash. You can restore them from there.")
        );
        assert_eq!(dialog_text(&delete, &one, false).as_deref(), Some("Remove “a.txt” from the list."));
        assert_eq!(
            dialog_text(&limit, &two, false).as_deref(),
            Some("Limit the speed of each of these 2 downloads.")
        );
        assert_eq!(
            dialog_text(&again, &one, false).as_deref(),
            Some("Starting over replaces the finished file on disk.")
        );
        assert_eq!(
            dialog_text(&after, &[], false).as_deref(),
            Some("The computer shuts down in 5 seconds, because the queue finished.")
        );
        // A dialog whose text is not a sentence, and nothing pending, are left untouched.
        assert!(dialog_text(&Pending::Properties("a".into()), &one, false).is_none());
        assert!(dialog_text(&Pending::None, &one, false).is_none());
    }
}
