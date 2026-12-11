//! The Queues and Settings pages of the main window.

use std::collections::HashMap;

use prism_core::model::{Queue, Status};
use prism_core::settings::Settings;
use serde_json::json;
use slint::ComponentHandle;

use crate::app::{app, pick_folder};
use crate::{MainWindow, QueueRow};

pub fn wire(main: &MainWindow) {
    main.on_add_queue(|name| {
        let q = Queue { name: name.trim().to_string(), max_concurrent: 3, ..Queue::default() };
        if let Err(e) = app().core.upsert_queue(q) {
            app().main.set_message(format!("Could not add the queue: {e:#}").into());
        }
    });
    main.on_start_queue(|id| app().core.start_queue(id.as_str()));
    main.on_stop_queue(|id| app().core.stop_queue(id.as_str()));
    main.on_delete_queue(|id| {
        if let Err(e) = app().core.delete_queue(id.as_str()) {
            app().main.set_message(format!("Could not delete the queue: {e:#}").into());
        }
    });
    main.on_set_queue_max(|id, n| {
        let a = app();
        let core = &a.core;
        let Some(mut q) = core.queues().into_iter().find(|q| q.id == id.as_str()) else { return };
        q.max_concurrent = n.clamp(1, 32) as u32;
        if let Err(e) = core.upsert_queue(q) {
            app().main.set_message(format!("Could not change the queue: {e:#}").into());
        }
    });

    main.on_browse_default_dir(|| {
        let weak = app().main.as_weak();
        pick_folder(app().main.get_s_default_dir().to_string(), move |dir| {
            if let Some(w) = weak.upgrade() {
                w.set_s_default_dir(dir.into());
            }
        });
    });
    main.on_save_settings(save_settings);
    main.on_connect_browsers(crate::browser::connect);
}

pub fn load_queues(queues: &[Queue]) {
    let a = app();
    a.list.set_queues(queues);
    // How many unfinished downloads each queue holds.
    let mut counts: HashMap<String, i32> = HashMap::new();
    for item in a.core.bootstrap().items {
        if item.trashed || item.status == Status::Completed {
            continue;
        }
        if let Some(q) = item.queue_id {
            *counts.entry(q).or_default() += 1;
        }
    }
    let rows: Vec<QueueRow> = queues
        .iter()
        .map(|q| QueueRow {
            id: q.id.as_str().into(),
            name: q.name.as_str().into(),
            max: q.max_concurrent as i32,
            running: q.running,
            builtin: q.builtin,
            count: counts.get(&q.id).copied().unwrap_or(0),
        })
        .collect();
    a.queues.set_vec(rows);
}

pub fn load_settings(s: &Settings) {
    let m = &app().main;
    m.set_s_default_dir(s.downloads.default_dir.display().to_string().into());
    m.set_s_connections(s.downloads.default_connections as i32);
    m.set_s_max_simultaneous(s.downloads.max_simultaneous as i32);
    m.set_s_speed_limit_kb((s.downloads.speed_limit / 1024) as i32);
    m.set_s_limiter_on(s.downloads.speed_limiter_enabled);
    m.set_s_close_to_tray(s.general.close_to_tray);
    m.set_s_show_capture_dialog(s.general.show_capture_dialog);
    m.set_s_notifications(s.general.notifications);
}

fn save_settings() {
    let a = app();
    let m = &a.main;
    let patch = json!({
        "downloads": {
            "defaultDir": m.get_s_default_dir().trim(),
            "defaultConnections": m.get_s_connections().clamp(1, 32),
            "maxSimultaneous": m.get_s_max_simultaneous().clamp(1, 32),
            "speedLimit": m.get_s_speed_limit_kb().max(0) as u64 * 1024,
            "speedLimiterEnabled": m.get_s_limiter_on(),
        },
        "general": {
            "closeToTray": m.get_s_close_to_tray(),
            "showCaptureDialog": m.get_s_show_capture_dialog(),
            "notifications": m.get_s_notifications(),
        },
    });
    let msg = match a.core.update_settings(&patch) {
        Ok(_) => "Settings saved".to_string(),
        Err(e) => format!("Could not save settings: {e:#}"),
    };
    m.set_message(msg.into());
}
