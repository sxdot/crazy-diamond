//! Secondary windows: "Download file", details, and "Download video"; plus the main window's
//! download-list callbacks that open them.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use prism_core::events::{CaptureInfo, VideoCapture};
use prism_core::manager::{CaptureDecision, NewItem, StartMode, VideoDecision, VideoEntry};
use prism_core::model::Status;
use prism_core::settings::ConflictAction;
use serde_json::{Value, json};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{CaptureState, VideoState, app, later, open_folder, pick_folder};
use crate::rows;
use crate::{CaptureWindow, DetailsWindow, MainWindow, Segment, VideoChoice, VideoWindow};

// ---------------------------------------------------------------- main window list

pub fn wire_main(main: &MainWindow) {
    main.on_add_url(|text| {
        let a = app();
        let links: Vec<&str> = text.split_whitespace().collect();
        if links.len() > 1 {
            return crate::lists::batch_from_text(&text);
        }
        let Some(url) = links.first() else { return };
        if url.starts_with("magnet:") || url.to_ascii_lowercase().ends_with(".torrent") {
            return crate::lists::open_torrent(url);
        }
        // Opens the "Download file" window through CaptureRequested (or adds it directly when
        // the user turned that window off).
        a.core.capture(NewItem { url: url.to_string(), ..NewItem::default() }, Default::default());
    });
    main.on_add_video(|text| {
        let a = app();
        for url in text.split_whitespace() {
            a.core.open_video(url.to_string(), None, Vec::new(), None);
        }
    });
    main.on_start(|id| app().core.start_items(&[id.to_string()]));
    main.on_pause(|id| app().core.pause_items(&[id.to_string()]));
    main.on_pause_all(|| app().core.pause_all());
    main.on_resume_all(|| app().core.resume_all());
    main.window().on_close_requested(|| {
        if !app().core.settings().general.close_to_tray {
            let _ = slint::quit_event_loop();
        }
        CloseRequestResponse::HideWindow
    });
}

// ---------------------------------------------------------------- "Download file"

pub fn open_capture(info: CaptureInfo) {
    let a = app();
    if a.captures.borrow().contains_key(&info.id) {
        return update_capture(info);
    }
    let w = match CaptureWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("capture window: {e}"),
    };
    let id = info.id.clone();
    w.set_url(info.url.as_str().into());
    w.set_file_name(info.file_name.as_str().into());
    w.set_folder(info.save_dir.display().to_string().into());
    fill_capture(&w, &info);

    let i = id.clone();
    w.on_start(move || confirm_capture(&i, StartMode::Now));
    let i = id.clone();
    w.on_later(move || confirm_capture(&i, StartMode::Later));
    let i = id.clone();
    w.on_cancel(move || close_capture(&i, true));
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
    let weak = w.as_weak();
    w.set_is_zip(info.file_name.to_ascii_lowercase().ends_with(".zip"));
    let zi = id.clone();
    let zweak = w.as_weak();
    w.on_look_inside(move || {
        let Some(w) = zweak.upgrade() else { return };
        w.set_zip_open(true);
        w.set_zip_loading(true);
        let (core, i, weak) = (app().core.clone(), zi.clone(), zweak.clone());
        app().rt.spawn(async move {
            let r = core.zip_contents(&i).await;
            let _ = weak.upgrade_in_event_loop(move |w| {
                w.set_zip_loading(false);
                match r {
                    Ok(files) => {
                        let rows: Vec<crate::ZipRow> = files
                            .iter()
                            .map(|f| crate::ZipRow {
                                index: f.index as i32,
                                path: f.path.as_str().into(),
                                size: rows::bytes(f.size).into(),
                                can_get: f.extractable && !f.encrypted,
                            })
                            .collect();
                        w.set_zip_files(ModelRc::new(VecModel::from(rows)));
                    }
                    Err(e) => w.set_zip_info(e.to_string().into()),
                }
            });
        });
    });
    let zi = id.clone();
    let zweak = w.as_weak();
    w.on_get_file(move |index| {
        let Some(w) = zweak.upgrade() else { return };
        let dir = std::path::PathBuf::from(w.get_folder().trim());
        w.set_zip_info("Getting the file…".into());
        let (core, i, weak) = (app().core.clone(), zi.clone(), zweak.clone());
        app().rt.spawn(async move {
            let r = core.extract_zip_file(&i, index as u32, &dir).await;
            let _ = weak.upgrade_in_event_loop(move |w| {
                w.set_zip_info(match r {
                    Ok(p) => format!("Saved {}", p.display()),
                    Err(e) => format!("Could not get the file: {e}"),
                }.into());
            });
        });
    });
    w.on_retry_auth(move || {
        let Some(w) = weak.upgrade() else { return };
        let user = w.get_username().to_string();
        let pass = w.get_password().to_string();
        app().core.reprobe_capture(&i, Some(user), Some(pass));
    });
    let i = id.clone();
    w.window().on_close_requested(move || {
        close_capture(&i, true);
        CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        tracing::error!("show capture window: {e}");
    }
    a.captures.borrow_mut().insert(
        id,
        CaptureState {
            window: w,
            shown_name: info.file_name.clone(),
            shown_dir: info.save_dir.display().to_string(),
        },
    );
}

pub fn update_capture(info: CaptureInfo) {
    let a = app();
    let mut captures = a.captures.borrow_mut();
    let Some(st) = captures.get_mut(&info.id) else { return };
    let w = &st.window;
    // The server's answer renames the file / moves it to its category's folder, unless the
    // user already typed something else.
    if w.get_file_name() == st.shown_name.as_str() {
        w.set_file_name(info.file_name.as_str().into());
        st.shown_name = info.file_name.clone();
    }
    let dir = info.save_dir.display().to_string();
    if w.get_folder() == st.shown_dir.as_str() {
        w.set_folder(dir.as_str().into());
        st.shown_dir = dir;
    }
    fill_capture(w, &info);
}

fn fill_capture(w: &CaptureWindow, info: &CaptureInfo) {
    let mut size = match info.size {
        Some(s) => rows::bytes(s),
        None => "Size unknown".into(),
    };
    if info.resumable == Some(false) {
        size.push_str(" · can't be resumed");
    }
    if let Some(other) = &info.already {
        let _ = other;
        size.push_str(" · already in your list");
    }
    w.set_size_text(size.into());
    w.set_info(info.probe_error.clone().unwrap_or_default().into());
    w.set_probing(info.probing);
    w.set_needs_auth(info.needs_auth);
    w.set_exists(info.exists);
}

fn confirm_capture(id: &str, mode: StartMode) {
    let a = app();
    let decision = {
        let captures = a.captures.borrow();
        let Some(st) = captures.get(id) else { return };
        let w = &st.window;
        let name = w.get_file_name().trim().to_string();
        let dir = w.get_folder().trim().to_string();
        let user = w.get_username().to_string();
        let pass = w.get_password().to_string();
        CaptureDecision {
            id: id.to_string(),
            file_name: (!name.is_empty()).then_some(name),
            save_dir: (!dir.is_empty()).then(|| PathBuf::from(dir)),
            mode,
            username: (!user.is_empty()).then_some(user),
            password: (!pass.is_empty()).then_some(pass),
            conflict: w.get_exists().then_some(ConflictAction::Rename),
            ..CaptureDecision::default()
        }
    };
    match a.core.confirm_capture(decision) {
        Ok(_) => close_capture(id, false),
        Err(e) => {
            if let Some(st) = a.captures.borrow().get(id) {
                st.window.set_info(format!("{e:#}").into());
            }
        }
    }
}

fn close_capture(id: &str, cancel: bool) {
    let a = app();
    if cancel {
        a.core.cancel_capture(id);
    }
    if let Some(st) = a.captures.borrow_mut().remove(id) {
        let _ = st.window.hide();
        later(move || drop(st));
    }
}

// ---------------------------------------------------------------- details

pub fn open_details(id: String) {
    let a = app();
    if let Some((w, _)) = a.details.borrow().get(&id) {
        let _ = w.show();
        return;
    }
    let w = match DetailsWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("details window: {e}"),
    };
    let i = id.clone();
    w.on_start(move || app().core.start_items(&[i.clone()]));
    let i = id.clone();
    w.on_pause(move || app().core.pause_items(&[i.clone()]));
    let i = id.clone();
    w.on_open_folder(move || {
        if let Some(item) = app().core.item(&i) {
            open_folder(&item.save_dir);
        }
    });
    let i = id.clone();
    w.on_close(move || close_details(&i));
    let i = id.clone();
    w.window().on_close_requested(move || {
        close_details(&i);
        CloseRequestResponse::HideWindow
    });

    refresh_details(&w, &id);
    let timer = slint::Timer::default();
    let weak = w.as_weak();
    let i = id.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
        if let Some(w) = weak.upgrade() {
            refresh_details(&w, &i);
        }
    });
    if let Err(e) = w.show() {
        tracing::error!("show details window: {e}");
    }
    a.details.borrow_mut().insert(id, (w, timer));
}

fn close_details(id: &str) {
    if let Some(entry) = app().details.borrow_mut().remove(id) {
        let _ = entry.0.hide();
        later(move || drop(entry));
    }
}

fn refresh_details(w: &DetailsWindow, id: &str) {
    let Some(d) = app().core.item_details(id) else {
        return close_details(id);
    };
    let item = &d.item;
    let p = d.progress.as_ref();
    let status = p.map(|p| p.status).unwrap_or(item.status);
    let downloaded = p.map(|p| p.downloaded).unwrap_or(item.downloaded);
    let size = p.and_then(|p| p.size).or(item.size);
    let speed = p.map(|p| p.speed).unwrap_or(0);

    w.set_name(item.file_name.as_str().into());
    w.set_url(item.final_url.as_deref().unwrap_or(&item.url).into());
    w.set_folder(item.save_dir.display().to_string().into());
    w.set_status(
        p.and_then(|p| p.detail.clone())
            .unwrap_or_else(|| rows::status_text(status).to_string())
            .into(),
    );
    w.set_size_text(rows::size_text(downloaded, size).into());
    w.set_speed_text(if speed > 0 { format!("{}/s", rows::bytes(speed)) } else { "–".into() }.into());
    w.set_eta_text(p.and_then(|p| p.eta_secs).map(rows::eta).unwrap_or_else(|| "–".into()).into());
    w.set_connections_text(match &d.torrent {
        Some(t) => format!("{} peers", t.peers.len()),
        None => p.map(|p| p.connections).unwrap_or(0).to_string(),
    }.into());
    w.set_progress(match (status, p.and_then(|p| p.fraction)) {
        (Status::Completed, _) => 1.0,
        (_, Some(f)) => f as f32,
        _ => rows::fraction(downloaded, size),
    });
    w.set_tone(rows::tone(status));
    let (can_start, can_pause) = rows::actions(status);
    w.set_can_start(can_start);
    w.set_can_pause(can_pause);
    w.set_error(item.error.clone().unwrap_or_default().into());

    // Segments as fractions of the file.
    let total = size
        .or_else(|| d.segments.iter().map(|s| s.end).max())
        .filter(|t| *t > 0)
        .unwrap_or(1) as f32;
    let segments: Vec<Segment> = d
        .segments
        .iter()
        .map(|s| {
            let span = s.end.saturating_sub(s.start).max(1) as f32;
            Segment {
                start: s.start as f32 / total,
                span: span / total,
                done: (s.pos.saturating_sub(s.start) as f32 / span).clamp(0.0, 1.0),
                active: s.speed > 0,
            }
        })
        .collect();
    w.set_segments(ModelRc::from(Rc::new(VecModel::from(segments))));

    w.set_is_torrent(d.torrent.is_some());
    if let Some(t) = &d.torrent {
        match &t.pieces {
            Some(p) => {
                w.set_pieces(ModelRc::new(VecModel::from(p.map.clone())));
                w.set_pieces_text(format!("{} of {}", p.done, p.total).into());
            }
            None => w.set_pieces_text("Getting the torrent's details…".into()),
        }
        let peers: Vec<crate::PeerRow> = t
            .peers
            .iter()
            .map(|p| crate::PeerRow {
                address: p.address.as_str().into(),
                client: p.client.clone().unwrap_or_default().into(),
                speed: if p.speed > 0 { format!("{}/s", rows::bytes(p.speed)) } else { String::new() }.into(),
                downloaded: rows::bytes(p.downloaded).into(),
            })
            .collect();
        w.set_peers(ModelRc::new(VecModel::from(peers)));
    }

    let (graph, max) = speed_graph(&d.speed_history, w.get_graph_aspect());
    w.set_graph(graph.into());
    w.set_graph_max(if max > 0 { format!("{}/s", rows::bytes(max)) } else { String::new() }.into());
}

/// SVG path of a speed history in a 100 x 100 box, and the highest speed in it.
/// `aspect` is the graph area's width / height: the path is drawn `100 * aspect` wide so it
/// fills the area.
fn speed_graph(history: &[u64], aspect: f32) -> (String, u64) {
    let width = 100.0 * f64::from(aspect.max(0.1));
    let max = history.iter().copied().max().unwrap_or(0);
    if history.len() < 2 || max == 0 {
        return (format!("M 0 100 L {width:.2} 100"), max);
    }
    let step = width / (history.len() - 1) as f64;
    let mut path = String::new();
    for (i, v) in history.iter().enumerate() {
        let x = i as f64 * step;
        let y = 100.0 - (*v as f64 / max as f64) * 95.0;
        path.push_str(&format!("{} {x:.2} {y:.2} ", if i == 0 { "M" } else { "L" }));
    }
    (path, max)
}

// ---------------------------------------------------------------- "Download video"

/// The picks offered for a playlist (the same for every video in it), as upstream does.
fn playlist_choices() -> Vec<Value> {
    let v = |id: &str, label: &str, sub: &str, height: u32| {
        json!({"id": id, "kind": "video", "label": label, "subLabel": sub, "height": height})
    };
    let a = |id: &str, label: &str, sub: &str, fmt: &str| {
        json!({"id": id, "kind": "audio", "label": label, "subLabel": sub, "audioFormat": fmt})
    };
    let mut best = v("best", "Best available", "Highest resolution per video", 0);
    best.as_object_mut().map(|o| o.remove("height"));
    vec![
        best,
        v("v1080", "1080p", "or the closest below", 1080),
        v("v720", "720p", "smaller files", 720),
        v("v480", "480p", "smaller files", 480),
        v("v360", "360p", "smaller files", 360),
        a("a-mp3", "MP3", "320 kbps", "mp3"),
        a("a-m4a", "M4A", "", "m4a"),
        a("a-opus", "Opus", "", "opus"),
        a("a-flac", "FLAC", "", "flac"),
    ]
}

pub fn open_video(v: VideoCapture) {
    let a = app();
    if let Some(st) = a.videos.borrow().get(&v.id) {
        let _ = st.window.show();
        return;
    }
    let w = match VideoWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("video window: {e}"),
    };
    w.set_page_url(v.page_url.as_str().into());
    w.set_video_title(v.title.clone().unwrap_or_default().into());
    w.set_loading(true);

    let id = v.id.clone();
    let i = id.clone();
    w.on_download(move || download_video(&i));
    let i = id.clone();
    w.on_cancel(move || close_video(&i));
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
        close_video(&i);
        CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        tracing::error!("show video window: {e}");
    }

    // yt-dlp takes a few seconds; the window shows a spinner meanwhile.
    let core = a.core.clone();
    let page = v.page_url.clone();
    let i = id.clone();
    a.rt.spawn(async move {
        let result = core.probe_video_for_window(&page).await.map_err(|e| format!("{e:#}"));
        let _ = slint::invoke_from_event_loop(move || video_probed(&i, result));
    });

    a.videos.borrow_mut().insert(
        id,
        VideoState {
            window: w,
            page_url: v.page_url,
            probe: None,
            choices: Vec::new(),
            preselected: v.preselected,
        },
    );
}

fn video_probed(id: &str, result: Result<Value, String>) {
    let a = app();
    let mut videos = a.videos.borrow_mut();
    let Some(st) = videos.get_mut(id) else { return };
    let w = &st.window;
    w.set_loading(false);
    let probe = match result {
        Ok(p) => p,
        Err(e) => return w.set_info(format!("Could not read this video: {e}").into()),
    };
    let title = probe.get("title").and_then(Value::as_str).unwrap_or_default();
    if !title.is_empty() {
        w.set_video_title(title.into());
    }
    let choices = if probe.get("kind").and_then(Value::as_str) == Some("playlist") {
        let n = probe.get("entries").and_then(Value::as_array).map_or(0, Vec::len);
        w.set_info(SharedString::new());
        w.set_video_title(format!("{title} ({n} videos)").into());
        playlist_choices()
    } else {
        probe.get("choices").and_then(Value::as_array).cloned().unwrap_or_default()
    };
    let shown: Vec<VideoChoice> = choices
        .iter()
        .map(|c| VideoChoice {
            id: c.get("id").and_then(Value::as_str).unwrap_or_default().into(),
            label: c.get("label").and_then(Value::as_str).unwrap_or_default().into(),
            sub: c.get("subLabel").and_then(Value::as_str).unwrap_or_default().into(),
        })
        .collect();
    let pre = st
        .preselected
        .as_deref()
        .and_then(|p| shown.iter().position(|c| c.id == p))
        .unwrap_or(0);
    w.set_selected(if shown.is_empty() { -1 } else { pre as i32 });
    w.set_choices(ModelRc::from(Rc::new(VecModel::from(shown))));
    st.choices = choices;
    st.probe = Some(probe);
}

fn download_video(id: &str) {
    let a = app();
    let decision = {
        let videos = a.videos.borrow();
        let Some(st) = videos.get(id) else { return };
        let w = &st.window;
        let Some(probe) = &st.probe else { return };
        let Some(choice) = usize::try_from(w.get_selected()).ok().and_then(|i| st.choices.get(i)) else {
            return;
        };
        let audio = choice.get("audioFormat").cloned().unwrap_or_else(|| json!("mp3"));
        let entries = probe
            .get("entries")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .enumerate()
                    .filter_map(|(i, e)| {
                        Some(VideoEntry {
                            url: e.get("url")?.as_str()?.to_string(),
                            title: e.get("title").and_then(Value::as_str).map(str::to_string),
                            index: Some(i as u32 + 1),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let name = w.get_file_name().trim().to_string();
        let dir = w.get_folder().trim().to_string();
        VideoDecision {
            capture_id: id.to_string(),
            page_url: st.page_url.clone(),
            choice: choice.clone(),
            options: json!({"container": "mp4", "audioFormat": audio}),
            save_dir: (!dir.is_empty()).then(|| PathBuf::from(dir)),
            title: probe.get("title").and_then(Value::as_str).map(str::to_string),
            thumbnail: probe.get("thumbnail").and_then(Value::as_str).map(str::to_string),
            duration: probe.get("duration").and_then(Value::as_f64),
            entries,
            mode: StartMode::Now,
            file_name: (!name.is_empty()).then_some(name),
            ..VideoDecision::default()
        }
    };
    match a.core.confirm_video(decision) {
        Ok(items) => {
            a.main.set_message(format!("Added {} video download(s)", items.len()).into());
            close_video(id);
        }
        Err(e) => {
            if let Some(st) = a.videos.borrow().get(id) {
                st.window.set_info(format!("{e:#}").into());
            }
        }
    }
}

fn close_video(id: &str) {
    let a = app();
    a.core.cancel_video(id);
    if let Some(st) = a.videos.borrow_mut().remove(id) {
        let _ = st.window.hide();
        later(move || drop(st));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_path() {
        assert_eq!(speed_graph(&[], 1.0).0, "M 0 100 L 100.00 100");
        let (path, max) = speed_graph(&[0, 10], 1.0);
        assert_eq!(max, 10);
        assert_eq!(path.trim(), "M 0.00 100.00 L 100.00 5.00");
    }

    #[test]
    fn playlist_picks() {
        let picks = playlist_choices();
        assert_eq!(picks[0]["id"], "best");
        assert!(picks[0].get("height").is_none());
        assert_eq!(picks[5]["audioFormat"], "mp3");
    }
}
