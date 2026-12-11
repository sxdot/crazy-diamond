//! The main list's actions: selection, the toolbar, the right-click menus and their dialogs.

use std::cell::RefCell;
use std::path::PathBuf;

use prism_core::manager::ItemPatch;
use prism_core::model::{Category, DownloadItem, Status};
use slint::ComponentHandle;

use crate::MainWindow;
use crate::app::{app, open_folder, pick_folder};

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
        act(&action, ids, &arg);
    });
    main.on_selection(|action| {
        let ids = app().list.selection();
        if !ids.is_empty() {
            act(&action, ids, "");
        }
    });
    main.on_toggle_limiter(|| {
        if let Err(e) = app().core.toggle_speed_limiter() {
            say(format!("Could not change the speed limiter: {e:#}"));
        }
    });
    main.on_empty_trash(|| {
        let a = app();
        let core = a.core.clone();
        a.rt.spawn(async move {
            if let Err(e) = core.empty_trash().await {
                let msg = format!("Could not empty the trash: {e:#}");
                let _ = slint::invoke_from_event_loop(move || say(msg));
            }
        });
    });
    main.on_side_menu(|action, key| {
        let a = app();
        if let Some(id) = key.strip_prefix("cat:") {
            let Some(cat) = a.list.categories().into_iter().find(|c| c.id == id) else { return };
            match action.as_str() {
                "edit-category" => open_category(Some(cat)),
                "open-category-folder" => {
                    let dir = cat.save_dir.unwrap_or_else(|| a.core.settings().downloads.default_dir.clone());
                    open_folder(&dir);
                }
                "delete-category" => delete_category(&cat.id),
                _ => {}
            }
        } else if let Some(id) = key.strip_prefix("queue:") {
            match action.as_str() {
                "start-queue" => a.core.start_queue(id),
                "stop-queue" => a.core.stop_queue(id),
                "delete-queue" => {
                    if let Err(e) = a.core.delete_queue(id) {
                        say(format!("Could not delete the queue: {e:#}"));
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
        say("Cancelled");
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
}

/// After the list or selection changes: the toolbar's count.
pub fn refresh_selection() {
    let a = app();
    a.main.set_selected_count(a.list.selection().len() as i32);
}

fn view_title(key: &str) -> String {
    let a = app();
    match key {
        "all" => "All downloads".into(),
        "unfinished" => "Unfinished".into(),
        "finished" => "Finished".into(),
        "trash" => "Trash".into(),
        k => {
            if let Some(id) = k.strip_prefix("cat:") {
                a.list.categories().into_iter().find(|c| c.id == id).map(|c| c.name).unwrap_or_default()
            } else if let Some(id) = k.strip_prefix("queue:") {
                a.core.queues().into_iter().find(|q| q.id == id).map(|q| q.name).unwrap_or_default()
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

fn act(action: &str, ids: Vec<String>, arg: &str) {
    let a = app();
    let core = a.core.clone();
    let one = if ids.len() == 1 { a.list.item(&ids[0]) } else { None };
    match action {
        "open" => {
            for i in items(&ids).iter().filter(|i| i.status == Status::Completed).take(5) {
                open_file(i);
            }
        }
        "reveal" => {
            if let Some(i) = items(&ids).first() {
                reveal(i);
            }
        }
        "resume" => core.start_items(&ids),
        "pause" => core.pause_items(&ids),
        "toggle" => {
            let list = items(&ids);
            if list.iter().any(|i| crate::rows::actions(i.status).1) {
                core.pause_items(&ids);
            } else {
                core.start_items(&ids);
            }
        }
        "redownload" => {
            let on_disk = items(&ids).iter().any(|i| i.status == Status::Completed && i.path().exists());
            if on_disk {
                let m = &a.main;
                m.set_d_text(
                    format!(
                        "Starting over replaces the finished file{} on disk.",
                        if ids.len() > 1 { "s" } else { "" }
                    )
                    .into(),
                );
                set_pending(Pending::Redownload(ids));
                m.set_dialog("redownload".into());
            } else {
                redownload(&ids);
            }
        }
        "refresh-url" => {
            if let Some(i) = one {
                a.main.set_p_url(i.url.as_str().into());
                set_pending(Pending::RefreshUrl(i.id));
                a.main.set_dialog("refresh-url".into());
            }
        }
        "speed-limit" => {
            let list = items(&ids);
            let current = list.first().map(|i| i.speed_limit).unwrap_or(0);
            a.main.set_p_limit_kb((current / 1024) as i32);
            a.main.set_d_text(
                if list.len() == 1 {
                    format!("Limit the speed of {}.", list[0].file_name)
                } else {
                    format!("Limit the speed of each of these {} downloads.", list.len())
                }
                .into(),
            );
            set_pending(Pending::SpeedLimit(ids));
            a.main.set_dialog("speed-limit".into());
        }
        "move-folder" => {
            let start = items(&ids).first().map(|i| i.save_dir.display().to_string()).unwrap_or_default();
            pick_folder(start, move |dir| {
                let (moved, failed) = app().core.move_to_folder(&ids, &PathBuf::from(&dir));
                say(if failed > 0 {
                    format!("Moved {moved}, {failed} could not be moved (pause running downloads first)")
                } else {
                    format!("Moved {moved} to {dir}")
                });
            });
        }
        "category" => {
            let cat = arg.strip_prefix("cat:").unwrap_or(arg).to_string();
            for id in &ids {
                let patch = ItemPatch { category: Some(cat.clone()), ..ItemPatch::default() };
                if let Err(e) = core.update_item(id, patch) {
                    say(format!("Could not change the category: {e:#}"));
                }
            }
        }
        "queue" => {
            let q = arg.strip_prefix("queue:").map(str::to_string).filter(|q| !q.is_empty());
            core.assign_to_queue(&ids, q);
        }
        "queue-up" => core.move_in_queue(&ids, -1),
        "queue-down" => core.move_in_queue(&ids, 1),
        "copy" => {
            let text = items(&ids).iter().map(|i| i.url.clone()).collect::<Vec<_>>().join("\n");
            copy_text(text, if ids.len() > 1 { "Links copied" } else { "Link copied" });
        }
        "details" => {
            if let Some(i) = one {
                crate::windows::open_details(i.id);
            }
        }
        "pin" => {
            let all = items(&ids).iter().all(|i| i.pinned);
            core.set_pinned(&ids, !all);
        }
        "properties" => {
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
        "delete" | "delete-files" | "delete-permanent" => {
            let permanent = action == "delete-permanent";
            let list = items(&ids);
            let what = if list.len() == 1 { format!("“{}”", list[0].file_name) } else { format!("{} downloads", list.len()) };
            let text = if permanent {
                format!("Remove {what} from the list for good.")
            } else if core.settings().general.use_trash {
                format!("Move {what} to the trash. You can restore them from there.")
            } else {
                format!("Remove {what} from the list.")
            };
            let m = &a.main;
            // A plain Delete with confirmation turned off skips the dialog.
            if action == "delete" && !core.settings().general.confirm_delete {
                return delete(ids, false, false);
            }
            m.set_d_text(text.into());
            m.set_d_with_files(action == "delete-files");
            m.set_d_permanent(permanent);
            set_pending(Pending::Delete { ids, permanent });
            m.set_dialog("delete".into());
        }
        "restore" => core.restore_items(&ids),
        "extract" => {
            let d = core.settings().downloads;
            for i in items(&ids).iter().filter(|i| i.status == Status::Completed) {
                if crate::extract::kind_of(&i.file_name).is_some() {
                    crate::extract::run(i.path(), d.extract_to_folder, false);
                }
            }
        }
        "tools" => {
            let paths = items(&ids).iter().filter(|i| i.status == Status::Completed).map(|i| i.path()).collect();
            crate::media_tools::open_with(paths);
        }
        _ => tracing::warn!("unknown action {action}"),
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
                Ok(_) => say("Saved"),
                Err(e) => say(format!("Could not save: {e:#}")),
            }
        }
        Pending::RefreshUrl(id) => {
            let patch = ItemPatch { url: Some(m.get_p_url().trim().to_string()), ..ItemPatch::default() };
            match core.update_item(&id, patch) {
                Ok(_) => say("Address updated"),
                Err(e) => say(format!("Could not change the address: {e:#}")),
            }
        }
        Pending::SpeedLimit(ids) => {
            let limit = m.get_p_limit_kb().max(0) as u64 * 1024;
            for id in ids {
                let patch = ItemPatch { speed_limit: Some(limit), ..ItemPatch::default() };
                if let Err(e) = core.update_item(&id, patch) {
                    say(format!("Could not set the limit: {e:#}"));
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
                Err(e) => say(format!("Could not save the category: {e:#}")),
            }
        }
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
        Err(e) => say(format!("Could not delete the category: {e:#}")),
    }
}

fn delete(ids: Vec<String>, with_files: bool, permanent: bool) {
    let a = app();
    let core = a.core.clone();
    a.rt.spawn(async move {
        if let Err(e) = core.delete_items(&ids, with_files, permanent).await {
            let msg = format!("Could not delete: {e:#}");
            let _ = slint::invoke_from_event_loop(move || say(msg));
        }
    });
}

fn redownload(ids: &[String]) {
    let core = app().core.clone();
    for id in ids {
        if let Err(e) = core.redownload(id) {
            say(format!("Could not download again: {e:#}"));
        }
    }
}

pub fn copy_text(text: String, done: &'static str) {
    // arboard talks to the display server; keep it off the UI thread.
    std::thread::spawn(move || {
        let result = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
        let msg = match result {
            Ok(()) => done.to_string(),
            Err(e) => format!("Could not copy: {e}"),
        };
        let _ = slint::invoke_from_event_loop(move || say(msg));
    });
}

/// Open a finished file with the desktop's default app.
pub fn open_file(item: &DownloadItem) {
    let path = item.path();
    if !path.exists() {
        return say(format!("{} is no longer on disk", item.file_name));
    }
    let result = if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "start", ""]).arg(&path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(&path).spawn()
    };
    if let Err(e) = result {
        say(format!("Could not open the file: {e}"));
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

/// A queue's "when finished" action is about to run: say so, with a way to stop it.
pub fn post_action_pending(action: &prism_core::model::PostAction, seconds: u32) {
    use prism_core::model::PostAction;
    let what = match action {
        PostAction::Exit => "Crazy Diamond quits",
        PostAction::Sleep => "The computer goes to sleep",
        PostAction::Hibernate => "The computer hibernates",
        PostAction::Shutdown => "The computer shuts down",
        PostAction::Lock => "The screen locks",
        PostAction::Command(_) => "The command runs",
        PostAction::Sound | PostAction::None => return,
    };
    let m = &app().main;
    m.set_d_text(format!("{what} in {seconds} seconds, because the queue finished.").into());
    crate::app::notify("Queue finished", &format!("{what} in {seconds} seconds"));
    set_pending(Pending::None);
    m.set_dialog("post-action".into());
    crate::app::show_main();
}
