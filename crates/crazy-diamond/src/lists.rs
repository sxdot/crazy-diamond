//! The batch window (several links at once) and the torrent window (pick a torrent's files).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use prism_core::events::{BatchEntry, BatchInfo};
use prism_core::manager::{BatchDecision, StartMode};
use prism_torrent::{TorrentMeta, TorrentSource};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::{app, later, pick_folder};
use crate::rows::bytes;
use crate::{BatchWindow, PickRow, TorrentWindow};

fn say(msg: String) {
    app().main.set_message(msg.into());
}

// ---------------------------------------------------------------- batch

struct Batch {
    window: BatchWindow,
    info: BatchInfo,
    /// Ticked per entry (all entries, in order).
    checked: Vec<bool>,
    /// Entry index of each shown row.
    shown: Vec<usize>,
    model: Rc<VecModel<PickRow>>,
    /// The queue ids, in the order of the window's queue list.
    queue_ids: Vec<String>,
}

thread_local! {
    static BATCHES: RefCell<HashMap<String, Batch>> = RefCell::default();
}

fn with_batch<R>(id: &str, f: impl FnOnce(&mut Batch) -> R) -> Option<R> {
    BATCHES.with(|b| b.borrow_mut().get_mut(id).map(f))
}

fn entry_detail(e: &BatchEntry) -> String {
    let host = crate::rows::host(&e.url);
    match e.size {
        Some(s) => format!("{} · {host}", bytes(s)),
        None => host,
    }
}

fn refill(b: &mut Batch) {
    let filter = b.window.get_filter().to_lowercase();
    b.shown = (0..b.info.entries.len())
        .filter(|&i| {
            let e = &b.info.entries[i];
            filter.is_empty() || e.file_name.to_lowercase().contains(&filter) || e.url.to_lowercase().contains(&filter)
        })
        .collect();
    let rows: Vec<PickRow> = b
        .shown
        .iter()
        .map(|&i| {
            let e = &b.info.entries[i];
            PickRow { checked: b.checked[i], name: e.file_name.as_str().into(), detail: entry_detail(e).into() }
        })
        .collect();
    b.model.set_vec(rows);
    summary(b);
}

fn summary(b: &Batch) {
    let n = b.checked.iter().filter(|c| **c).count();
    let size: u64 = b.info.entries.iter().zip(&b.checked).filter(|(_, c)| **c).filter_map(|(e, _)| e.size).sum();
    let size = if size > 0 { format!(" · {}", bytes(size)) } else { String::new() };
    b.window.set_summary(format!("{n} of {} selected{size}", b.info.entries.len()).into());
}

pub fn open_batch(info: BatchInfo) {
    let id = info.id.clone();
    if BATCHES.with(|b| b.borrow().contains_key(&id)) {
        return;
    }
    let w = match BatchWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("batch window: {e}"),
    };
    let a = app();
    w.set_heading(if info.title.is_empty() { "Download links".into() } else { info.title.as_str().into() });
    let queues = a.core.queues();
    w.set_queues(ModelRc::new(VecModel::from(
        queues.iter().map(|q| SharedString::from(q.name.as_str())).collect::<Vec<_>>(),
    )));
    let model = Rc::new(VecModel::default());
    w.set_rows(ModelRc::from(model.clone()));

    let i = id.clone();
    w.on_toggle(move |row, on| {
        with_batch(&i, |b| {
            if let Some(&e) = b.shown.get(row as usize) {
                b.checked[e] = on;
                if let Some(mut r) = b.model.row_data(row as usize) {
                    r.checked = on;
                    b.model.set_row_data(row as usize, r);
                }
                summary(b);
            }
        });
    });
    let i = id.clone();
    w.on_all(move |on| {
        with_batch(&i, |b| {
            for &e in &b.shown {
                b.checked[e] = on;
            }
            refill(b);
        });
    });
    let i = id.clone();
    w.on_filter_changed(move |_| {
        with_batch(&i, refill);
    });
    let i = id.clone();
    w.on_start(move || confirm_batch(&i, Some(StartMode::Now)));
    let i = id.clone();
    w.on_later(move || confirm_batch(&i, Some(StartMode::Later)));
    let i = id.clone();
    w.on_to_queue(move || confirm_batch(&i, None));
    let i = id.clone();
    w.on_cancel(move || close_batch(&i));
    let weak = w.as_weak();
    w.on_browse(move || {
        let Some(w) = weak.upgrade() else { return };
        let weak = weak.clone();
        pick_folder(w.get_folder().to_string(), move |dir| {
            if let Some(w) = weak.upgrade() {
                w.set_folder(dir.into());
            }
        });
    });
    let i = id.clone();
    w.window().on_close_requested(move || {
        let i = i.clone();
        later(move || close_batch(&i));
        slint::CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        return tracing::error!("show batch window: {e}");
    }
    let checked = vec![true; info.entries.len()];
    let mut b = Batch {
        window: w,
        info,
        checked,
        shown: Vec::new(),
        model,
        queue_ids: queues.into_iter().map(|q| q.id).collect(),
    };
    refill(&mut b);
    BATCHES.with(|x| x.borrow_mut().insert(id, b));
}

fn confirm_batch(id: &str, mode: Option<StartMode>) {
    let Some((decision, n)) = with_batch(id, |b| {
        let urls: Vec<String> = b
            .info
            .entries
            .iter()
            .zip(&b.checked)
            .filter(|(_, c)| **c)
            .map(|(e, _)| e.url.clone())
            .collect();
        let mode = mode.unwrap_or_else(|| {
            let q = b.queue_ids.get(b.window.get_queue() as usize).cloned().unwrap_or_default();
            StartMode::Queue(q)
        });
        let dir = b.window.get_folder().trim().to_string();
        let n = urls.len();
        (
            BatchDecision {
                id: b.info.id.clone(),
                urls,
                save_dir: (!dir.is_empty()).then(|| PathBuf::from(dir)),
                mode,
                names: HashMap::new(),
            },
            n,
        )
    }) else {
        return;
    };
    if n == 0 {
        return;
    }
    match app().core.confirm_batch(decision) {
        Ok(items) => say(format!("Added {} downloads", items.len())),
        Err(e) => say(format!("Could not add the links: {e:#}")),
    }
    close_batch(id);
}

fn close_batch(id: &str) {
    if let Some(b) = BATCHES.with(|x| x.borrow_mut().remove(id)) {
        let _ = b.window.hide();
    }
}

/// "Batch download…": links pasted as text, or one pattern like `https://x/img[001-100].jpg`.
pub fn batch_from_text(text: &str) {
    let a = app();
    let text = text.trim();
    let one_line = !text.contains('\n') && !text.contains(' ');
    if one_line && text.contains('[') {
        match a.core.batch_from_pattern(text) {
            Ok(_) => {} // BatchRequested opens the window
            Err(e) => say(format!("Could not read the pattern: {e:#}")),
        }
        return;
    }
    let entries: Vec<BatchEntry> = text
        .split(|c: char| c.is_whitespace() || c == '"' || c == '<' || c == '>')
        .map(|t| t.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')')))
        .filter(|t| ["http://", "https://", "ftp://", "magnet:?"].iter().any(|p| t.starts_with(p)))
        .map(|u| BatchEntry { url: u.to_string(), ..BatchEntry::default() })
        .collect();
    if entries.is_empty() {
        return say("No links found in that text".into());
    }
    a.core.open_batch("Download links".into(), None, entries);
}

// ---------------------------------------------------------------- torrent

struct Torrent {
    window: TorrentWindow,
    source: TorrentSource,
    meta: Option<TorrentMeta>,
    checked: Vec<bool>,
    model: Rc<VecModel<PickRow>>,
}

thread_local! {
    static TORRENTS: RefCell<HashMap<u64, Torrent>> = RefCell::default();
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn with_torrent<R>(id: u64, f: impl FnOnce(&mut Torrent) -> R) -> Option<R> {
    TORRENTS.with(|t| t.borrow_mut().get_mut(&id).map(f))
}

fn torrent_summary(t: &Torrent) {
    let Some(meta) = &t.meta else { return };
    let n = t.checked.iter().filter(|c| **c).count();
    let size: u64 = meta.files.iter().zip(&t.checked).filter(|(_, c)| **c).map(|(f, _)| f.size).sum();
    t.window.set_summary(format!("{n} of {} files · {}", meta.files.len(), bytes(size)).into());
}

/// Open the torrent window for a magnet link or the path of a .torrent file.
pub fn open_torrent(source_text: &str) {
    let source = if source_text.starts_with("magnet:") {
        TorrentSource::Url(source_text.to_string())
    } else if source_text.starts_with("http://") || source_text.starts_with("https://") {
        TorrentSource::Url(source_text.to_string())
    } else {
        let path = source_text.strip_prefix("file://").unwrap_or(source_text);
        match std::fs::read(path) {
            Ok(b) => TorrentSource::File(b),
            Err(e) => return say(format!("Could not read {path}: {e}")),
        }
    };
    let w = match TorrentWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("torrent window: {e}"),
    };
    let id = NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let a = app();
    w.set_loading(true);
    w.set_folder(a.core.settings().downloads.default_dir.display().to_string().into());
    let model = Rc::new(VecModel::default());
    w.set_rows(ModelRc::from(model.clone()));
    w.on_toggle(move |row, on| {
        with_torrent(id, |t| {
            if let Some(c) = t.checked.get_mut(row as usize) {
                *c = on;
            }
            if let Some(mut r) = t.model.row_data(row as usize) {
                r.checked = on;
                t.model.set_row_data(row as usize, r);
            }
            torrent_summary(t);
        });
    });
    w.on_all(move |on| {
        with_torrent(id, |t| {
            t.checked.iter_mut().for_each(|c| *c = on);
            for i in 0..t.model.row_count() {
                if let Some(mut r) = t.model.row_data(i) {
                    r.checked = on;
                    t.model.set_row_data(i, r);
                }
            }
            torrent_summary(t);
        });
    });
    w.on_start(move || confirm_torrent(id, StartMode::Now));
    w.on_later(move || confirm_torrent(id, StartMode::Later));
    w.on_cancel(move || close_torrent(id));
    let weak = w.as_weak();
    w.on_browse(move || {
        let Some(w) = weak.upgrade() else { return };
        let weak = weak.clone();
        pick_folder(w.get_folder().to_string(), move |dir| {
            if let Some(w) = weak.upgrade() {
                w.set_folder(dir.into());
            }
        });
    });
    w.window().on_close_requested(move || {
        later(move || close_torrent(id));
        slint::CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        return tracing::error!("show torrent window: {e}");
    }
    TORRENTS.with(|t| {
        t.borrow_mut().insert(id, Torrent { window: w, source: source.clone(), meta: None, checked: Vec::new(), model })
    });

    // Fetch the file list (a magnet needs the swarm for that).
    let core = a.core.clone();
    a.rt.spawn(async move {
        let result = core.inspect_torrent(source).await;
        let _ = slint::invoke_from_event_loop(move || {
            with_torrent(id, |t| {
                t.window.set_loading(false);
                match result {
                    Ok(meta) => {
                        t.window.set_name(meta.name.as_str().into());
                        let rows: Vec<PickRow> = meta
                            .files
                            .iter()
                            .map(|f| PickRow { checked: true, name: f.path.as_str().into(), detail: bytes(f.size).into() })
                            .collect();
                        t.checked = vec![true; rows.len()];
                        t.model.set_vec(rows);
                        t.meta = Some(meta);
                        torrent_summary(t);
                    }
                    Err(e) => t.window.set_info(format!("Could not read the torrent: {e:#}").into()),
                }
            });
        });
    });
}

fn confirm_torrent(id: u64, mode: StartMode) {
    let Some(result) = with_torrent(id, |t| {
        let meta = t.meta.as_ref()?;
        let picked: Vec<usize> =
            meta.files.iter().zip(&t.checked).filter(|(_, c)| **c).map(|(f, _)| f.index).collect();
        if picked.is_empty() {
            return None;
        }
        let only = (picked.len() < meta.files.len()).then_some(picked);
        let dir = t.window.get_folder().trim().to_string();
        Some(app().core.add_torrent(
            t.source.clone(),
            meta.name.clone(),
            Some(meta.total_size),
            only,
            (!dir.is_empty()).then(|| PathBuf::from(dir)),
            None,
            mode,
        ))
    })
    .flatten() else {
        return;
    };
    match result {
        Ok(item) => say(format!("Added {}", item.file_name)),
        Err(e) => say(format!("Could not add the torrent: {e:#}")),
    }
    close_torrent(id);
}

fn close_torrent(id: u64) {
    if let Some(t) = TORRENTS.with(|x| x.borrow_mut().remove(&id)) {
        let _ = t.window.hide();
    }
}

/// "Add torrent…": pick a .torrent file.
pub fn pick_torrent_file() {
    let a = app();
    a.rt.spawn(async move {
        let Some(file) = rfd::AsyncFileDialog::new().add_filter("Torrent", &["torrent"]).pick_file().await else {
            return;
        };
        let path = file.path().display().to_string();
        let _ = slint::invoke_from_event_loop(move || open_torrent(&path));
    });
}

// ---------------------------------------------------------------- download complete

thread_local! {
    static COMPLETE: RefCell<Vec<crate::CompleteWindow>> = RefCell::default();
}

/// Whether the main window is on screen (not hidden in the tray, not minimized).
pub fn main_in_view() -> bool {
    let a = app();
    a.main.window().is_visible() && !a.main.window().is_minimized()
}

/// The "Download complete" window, when the user has it on.
pub fn completed(item: &prism_core::model::DownloadItem) {
    let g = app().core.settings().general;
    if !g.show_completion_dialog || (g.completion_window_in_background_only && main_in_view()) {
        return;
    }
    let w = match crate::CompleteWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("complete window: {e}"),
    };
    let path = item.path();
    w.set_name(item.file_name.as_str().into());
    w.set_path(path.display().to_string().into());
    let size = item.size.unwrap_or(item.downloaded);
    let took = item.finished_at.zip(item.last_try_at).map(|(b, a)| (b - a).max(0) as u64 / 1000);
    let info = match took {
        Some(t) if t > 0 => format!("{} · finished in {} · average {}/s", bytes(size), crate::rows::eta(t), bytes(size / t)),
        _ => bytes(size),
    };
    w.set_info(info.into());
    w.set_is_zip(path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")));
    let id = item.id.clone();
    let weak = w.as_weak();
    let close = move || {
        if let Some(w) = weak.upgrade() {
            if w.get_dont_show() {
                let _ = app().core.update_settings(&serde_json::json!({"general": {"showCompletionDialog": false}}));
            }
            let _ = w.hide();
            later(move || COMPLETE.with(|c| c.borrow_mut().retain(|x| x.window().is_visible())));
        }
    };
    let (c1, c2, c3, c4) = (close.clone(), close.clone(), close.clone(), close.clone());
    let i = id.clone();
    w.on_open(move || {
        if let Some(item) = app().list.item(&i) {
            crate::actions::open_file(&item);
        }
        c1();
    });
    let i = id.clone();
    w.on_reveal(move || {
        if let Some(item) = app().list.item(&i) {
            crate::actions::reveal(&item);
        }
        c2();
    });
    let p = path.clone();
    w.on_extract(move || {
        let p = p.clone();
        app().rt.spawn_blocking(move || {
            let msg = match prism_core::unzip::extract_zip(&p) {
                Ok(dir) => {
                    crate::app::open_folder(&dir);
                    format!("Extracted to {}", dir.display())
                }
                Err(e) => format!("Could not extract: {e:#}"),
            };
            let _ = slint::invoke_from_event_loop(move || say(msg));
        });
        c3();
    });
    let p = path.display().to_string();
    w.on_copy_path(move || crate::actions::copy_text(p.clone(), "Path copied"));
    w.on_close(move || c4());
    let c5 = close;
    w.window().on_close_requested(move || {
        c5();
        slint::CloseRequestResponse::HideWindow
    });
    if w.show().is_ok() {
        COMPLETE.with(|c| c.borrow_mut().push(w));
    }
}
