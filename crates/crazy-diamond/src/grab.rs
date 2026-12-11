//! The Website grabber page: crawl a site, list its files, download the ones picked.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use prism_core::grabber::{FoundFile, GrabberConfig, GrabberEvent, Scope};
use prism_core::manager::StartMode;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::{app, pick_folder};
use crate::rows::bytes;
use crate::{MainWindow, PickRow};

#[derive(Default)]
struct State {
    /// The project on screen (running or opened).
    project: Option<String>,
    files: Vec<FoundFile>,
    checked: Vec<bool>,
    project_ids: Vec<String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static MODEL: Rc<VecModel<PickRow>> = Rc::new(VecModel::default());
}

const SCOPES: [Scope; 4] = [Scope::SameHost, Scope::SameDomain, Scope::SubPath, Scope::Any];

fn detail(f: &FoundFile) -> String {
    let host = crate::rows::host(&f.url);
    match f.size {
        Some(s) => format!("{} · {host}", bytes(s)),
        None => host,
    }
}

fn row(f: &FoundFile, checked: bool) -> PickRow {
    PickRow { checked, name: f.file_name.as_str().into(), detail: detail(f).into() }
}

fn summary() {
    STATE.with(|s| {
        let s = s.borrow();
        let n = s.checked.iter().filter(|c| **c).count();
        app().main.set_g_summary(if s.files.is_empty() { String::new() } else { format!("{n} of {} selected", s.files.len()) }.into());
    });
}

fn show_files(files: Vec<FoundFile>) {
    let rows: Vec<PickRow> = files.iter().map(|f| row(f, true)).collect();
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.checked = vec![true; files.len()];
        s.files = files;
    });
    MODEL.with(|m| m.set_vec(rows));
    summary();
}

pub fn load_projects() {
    let a = app();
    let projects = a.core.grabber_projects();
    let names: Vec<SharedString> = projects.iter().map(|p| SharedString::from(p.name.as_str())).collect();
    STATE.with(|s| s.borrow_mut().project_ids = projects.iter().map(|p| p.id.clone()).collect());
    a.main.set_g_projects(ModelRc::new(VecModel::from(names)));
}

pub fn wire(main: &MainWindow) {
    main.set_g_found(MODEL.with(|m| ModelRc::from(m.clone())));
    load_projects();
    main.on_g_start(|| {
        let a = app();
        let m = &a.main;
        let url = m.get_g_url().trim().to_string();
        let g = a.core.settings().grabber;
        let config = GrabberConfig {
            start_url: url.clone(),
            depth: m.get_g_depth().clamp(0, 10) as u32,
            scope: SCOPES[m.get_g_scope().clamp(0, 3) as usize],
            extensions: m
                .get_g_extensions()
                .split(|c: char| c == ',' || c.is_whitespace())
                .map(|e| e.trim_start_matches('.').to_lowercase())
                .filter(|e| !e.is_empty())
                .collect(),
            include_embedded: m.get_g_embedded(),
            max_pages: g.max_pages,
            concurrency: g.concurrent_requests,
            ..GrabberConfig::default()
        };
        let name = crate::rows::host(&url);
        match a.core.start_grabber(None, if name.is_empty() { url } else { name }, config) {
            Ok(p) => {
                STATE.with(|s| s.borrow_mut().project = Some(p.id.clone()));
                show_files(Vec::new());
                m.set_g_running(true);
                m.set_g_status("Starting…".into());
                load_projects();
                let idx = STATE.with(|s| s.borrow().project_ids.iter().position(|i| *i == p.id));
                m.set_g_project(idx.map(|i| i as i32).unwrap_or(-1));
            }
            Err(e) => m.set_g_status(format!("Could not start: {e:#}").into()),
        }
    });
    main.on_g_stop(|| {
        if let Some(id) = STATE.with(|s| s.borrow().project.clone()) {
            app().core.stop_grabber(&id);
        }
    });
    main.on_g_open_project(|n| {
        let a = app();
        let Some(id) = STATE.with(|s| s.borrow().project_ids.get(n as usize).cloned()) else { return };
        let Some(p) = a.core.grabber_projects().into_iter().find(|p| p.id == id) else { return };
        let files: Vec<FoundFile> = p.results.get("files").and_then(|f| serde_json::from_value(f.clone()).ok()).unwrap_or_default();
        if let Ok(cfg) = serde_json::from_value::<GrabberConfig>(p.config.clone()) {
            let m = &a.main;
            m.set_g_url(cfg.start_url.into());
            m.set_g_depth(cfg.depth as i32);
            m.set_g_scope(SCOPES.iter().position(|s| *s == cfg.scope).unwrap_or(0) as i32);
            m.set_g_extensions(cfg.extensions.join(" ").into());
            m.set_g_embedded(cfg.include_embedded);
        }
        let pages = p.results.get("pages").and_then(|v| v.as_u64()).unwrap_or(0);
        a.main.set_g_status(format!("{pages} pages visited, {} files found", files.len()).into());
        STATE.with(|s| s.borrow_mut().project = Some(id));
        show_files(files);
    });
    main.on_g_delete_project(|| {
        let a = app();
        let Some(id) = STATE.with(|s| s.borrow_mut().project.take()) else { return };
        if let Err(e) = a.core.delete_grabber_project(&id) {
            a.main.set_message(format!("Could not delete: {e:#}").into());
        }
        show_files(Vec::new());
        a.main.set_g_status("".into());
        a.main.set_g_project(-1);
        load_projects();
    });
    main.on_g_toggle(|i, on| {
        STATE.with(|s| {
            if let Some(c) = s.borrow_mut().checked.get_mut(i as usize) {
                *c = on;
            }
        });
        MODEL.with(|m| {
            if let Some(mut r) = m.row_data(i as usize) {
                r.checked = on;
                m.set_row_data(i as usize, r);
            }
        });
        summary();
    });
    main.on_g_all(|on| {
        STATE.with(|s| s.borrow_mut().checked.iter_mut().for_each(|c| *c = on));
        MODEL.with(|m| {
            for i in 0..m.row_count() {
                if let Some(mut r) = m.row_data(i) {
                    r.checked = on;
                    m.set_row_data(i, r);
                }
            }
        });
        summary();
    });
    main.on_g_browse(|| {
        let weak = app().main.as_weak();
        pick_folder(app().main.get_g_folder().to_string(), move |dir| {
            if let Some(w) = weak.upgrade() {
                w.set_g_folder(dir.into());
            }
        });
    });
    main.on_g_download(|now| {
        let a = app();
        let m = &a.main;
        let (id, urls) = STATE.with(|s| {
            let s = s.borrow();
            let urls: Vec<String> = s.files.iter().zip(&s.checked).filter(|(_, c)| **c).map(|(f, _)| f.url.clone()).collect();
            (s.project.clone(), urls)
        });
        let Some(id) = id else { return };
        if urls.is_empty() {
            return;
        }
        let dir = m.get_g_folder().trim().to_string();
        let mode = if now { StartMode::Now } else { StartMode::Later };
        match a.core.download_grabbed(&id, &urls, (!dir.is_empty()).then(|| PathBuf::from(dir)), m.get_g_keep(), mode) {
            Ok(items) => m.set_message(format!("Added {} downloads", items.len()).into()),
            Err(e) => m.set_message(format!("Could not add: {e:#}").into()),
        }
    });
}

/// A grabber event from the core.
pub fn event(project_id: &str, event: GrabberEvent) {
    if STATE.with(|s| s.borrow().project.as_deref() != Some(project_id)) {
        return;
    }
    let m = &app().main;
    match event {
        GrabberEvent::PageVisited { url, pages, queued, .. } => {
            m.set_g_status(format!("{pages} pages visited, {queued} to go · {url}").into());
        }
        GrabberEvent::FileFound { file } => {
            let r = row(&file, true);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.files.push(file);
                s.checked.push(true);
            });
            MODEL.with(|m| m.push(r));
            summary();
        }
        GrabberEvent::PageError { .. } => {}
        GrabberEvent::Finished { pages, files, cancelled } => {
            m.set_g_running(false);
            m.set_g_status(
                format!("{} {pages} pages visited, {files} files found", if cancelled { "Stopped." } else { "Done." }).into(),
            );
            // Sizes are filled in at the end: reload the stored results.
            let id = project_id.to_string();
            if let Some(p) = app().core.grabber_projects().into_iter().find(|p| p.id == id) {
                let list: Vec<FoundFile> = p.results.get("files").and_then(|f| serde_json::from_value(f.clone()).ok()).unwrap_or_default();
                if !list.is_empty() {
                    show_files(list);
                }
            }
        }
    }
}
