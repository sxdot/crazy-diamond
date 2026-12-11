//! Crazy Diamond: a native download manager for Linux and Windows. A Slint front end over
//! Prism's `prism-core`; no JavaScript, no web view.

// Release builds on Windows open no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod app;
mod autostart;
mod backup;
mod browser;
mod pages;
mod rows;
mod settings_page;
mod sound;
mod lists;
mod grab;
mod media_tools;
mod models;
mod mini;
mod extract;
mod statistics;
mod tray;
mod windows;

use std::time::Duration;

use anyhow::Result;
use prism_core::events::CoreEvent;
use prism_core::manager::{Core, CoreOptions};
use prism_core::model::Status;
use slint::{ComponentHandle, ModelRc, SharedString};
use tokio::sync::broadcast::error::RecvError;

use crate::app::{App, app};

slint::include_modules!();

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();
    // The browser's native host starts us with --background: tray only, no window.
    let background = std::env::args().any(|a| a == "--background");

    // The core is async; give it its own runtime and keep the UI on the main thread.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;
    let core = rt.block_on(Core::start(CoreOptions::default()))?;
    browser::remember_app_path(&core);
    let boot = core.bootstrap();

    let main = MainWindow::new()?;
    main.set_version(SharedString::from(boot.version.as_str()));
    let state = App::install(core.clone(), rt.handle().clone(), main);
    state.list.set_categories(&boot.categories);
    state.list.reset(&boot.items);
    state.main.set_rows(ModelRc::from(state.list.model()));
    state.main.set_side_status(ModelRc::from(state.list.side_status.clone()));
    state.main.set_side_categories(ModelRc::from(state.list.side_categories.clone()));
    state.main.set_side_queues(ModelRc::from(state.list.side_queues.clone()));
    state.main.set_queues(ModelRc::from(state.queues.clone()));
    pages::load_queues(&boot.queues);
    settings_page::wire(&state.main);
    settings_page::show_section(0);
    pages::load_settings(&boot.settings);
    browser::refresh_status();
    pages::wire(&state.main);
    windows::wire_main(&state.main);
    actions::wire(&state.main);
    statistics::wire(&state.main);
    grab::wire(&state.main);
    media_tools::wire(&state.main);
    state.main.on_open_models(|| models::open(""));
    state.main.on_toggle_mini(mini::toggle);
    // Open on the list the user picked.
    if boot.settings.appearance.start_view == "unfinished" {
        state.main.invoke_set_view("unfinished".into());
    }

    // Browser requests that arrived before the window existed.
    for c in boot.captures {
        windows::open_capture(c);
    }

    // Core events -> UI thread.
    let mut events = core.subscribe();
    let c = core.clone();
    rt.spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(e) => e,
                // Missed some events: reload the whole list.
                Err(RecvError::Lagged(_)) => {
                    let items = c.bootstrap().items;
                    let _ = slint::invoke_from_event_loop(move || app().list.reset(&items));
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            let _ = slint::invoke_from_event_loop(move || apply(event));
        }
    });

    // Status bar, once a second: running downloads, total speed, free space.
    let status_timer = slint::Timer::default();
    status_timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), status_bar);
    status_bar();

    tray::spawn();
    if !background {
        state.main.show()?;
    }
    slint::run_event_loop_until_quit()?;

    rt.block_on(core.shutdown());
    Ok(())
}

fn status_bar() {
    let a = app();
    let total = a.list.total_speed();
    let text = if total > 0 { format!("↓ {}/s", rows::bytes(total)) } else { String::new() };
    a.main.set_total_speed(text.clone().into());
    let active = a.list.active_count();
    a.main.set_status_text(
        match active {
            0 => "Nothing downloading".to_string(),
            1 => "1 downloading".to_string(),
            n => format!("{n} downloading"),
        }
        .into(),
    );
    let dir = a.core.settings().downloads.default_dir.clone();
    let free = prism_core::platform::available_space(&dir)
        .map(|b| format!("{} free", rows::bytes(b)))
        .unwrap_or_default();
    a.main.set_free_space(free.into());
    mini::update(&text, active);
}

/// Apply one core event on the UI thread.
fn apply(event: CoreEvent) {
    apply_inner(event);
    actions::refresh_selection();
}

fn apply_inner(event: CoreEvent) {
    let a = app();
    match event {
        CoreEvent::CategoriesChanged(cats) => a.list.set_categories(&cats),
        CoreEvent::ItemsAdded(items) => items.iter().for_each(|i| a.list.upsert(i)),
        CoreEvent::ItemUpdated(item) => {
            // A download that just started: the progress window, when the user has it on.
            let was_active = a.list.item(&item.id).is_some_and(|i| i.status.is_active());
            if !was_active && matches!(item.status, Status::Connecting | Status::Downloading) {
                let g = a.core.settings().general;
                if g.show_progress_window && !(g.progress_window_in_background_only && lists::main_in_view()) {
                    windows::open_details(item.id.clone());
                }
            }
            a.list.upsert(&item);
        }
        CoreEvent::ItemsRemoved(ids) => ids.iter().for_each(|id| a.list.remove(id)),
        CoreEvent::Progress(batch) => batch.iter().for_each(|p| a.list.progress(p)),
        CoreEvent::QueuesChanged(qs) => pages::load_queues(&qs),
        CoreEvent::SettingsChanged(s) => pages::load_settings(&s),
        CoreEvent::CaptureRequested(c) => windows::open_capture(c),
        CoreEvent::CaptureUpdated(c) => windows::update_capture(c),
        CoreEvent::VideoRequested(v) => windows::open_video(v),
        CoreEvent::Completed(item) => {
            a.list.upsert(&item);
            a.main.set_message(format!("Finished {}", item.file_name).into());
            app::notify("Download finished", &item.file_name);
            lists::completed(&item);
            extract::on_completed(&item);
        }
        CoreEvent::Failed(item) => {
            let why = item.error.clone().unwrap_or_default();
            a.list.upsert(&item);
            a.main.set_message(format!("Failed {}: {why}", item.file_name).into());
            app::notify("Download failed", &format!("{}\n{why}", item.file_name));
        }
        CoreEvent::QueueFinished { name, .. } => {
            a.main.set_message(format!("Queue {name} finished").into());
        }
        CoreEvent::BatchRequested(info) => lists::open_batch(info),
        CoreEvent::Grabber { project_id, event } => grab::event(&project_id, event),
        CoreEvent::MediaJob(_) => media_tools::refresh_jobs(),
        CoreEvent::OpenModel { source } => models::open(&source),
        CoreEvent::OpenTorrent { source } => lists::open_torrent(&source),
        CoreEvent::PlaySound { kind } => {
            let s = a.core.settings().sounds;
            if s.enabled {
                let custom = s.custom_file(&kind, &s.complete_sound).map(std::path::PathBuf::from);
                sound::play(&kind, &s.complete_sound, s.volume, custom);
            }
        }
        CoreEvent::Notify { title, body } => app::notify(&title, &body),
        CoreEvent::LeftToBrowser { host } => {
            a.main.set_message(format!("{host} only lets the browser download this file; it carries on there").into());
        }
        CoreEvent::ClipboardUrls(urls) => clipboard_urls(urls),
        CoreEvent::PostActionPending { action, seconds } => actions::post_action_pending(&action, seconds),
        CoreEvent::ShowMain => app::show_main(),
        CoreEvent::ExitRequested => {
            let _ = slint::quit_event_loop();
        }
        _ => {}
    }
}

/// Links copied to the clipboard, with the clipboard watcher on.
fn clipboard_urls(urls: Vec<String>) {
    let a = app();
    let settings = a.core.settings();
    if !settings.clipboard.monitor || urls.is_empty() {
        return;
    }
    if !settings.clipboard.ask {
        // Quietly into the list, with a notification instead of a window.
        match a.core.add_copied_links(&urls) {
            Ok(items) if !items.is_empty() => {
                let mut names: Vec<&str> = items.iter().take(3).map(|i| i.file_name.as_str()).collect();
                if items.len() > 3 {
                    names.push("…");
                }
                app::notify("Added to the list", &names.join("\n"));
            }
            Ok(_) => {}
            Err(e) => tracing::error!("could not add the copied links: {e:#}"),
        }
    } else if urls.len() == 1 {
        a.core.capture(
            prism_core::manager::NewItem { url: urls[0].clone(), ..Default::default() },
            prism_core::events::CaptureSource::Clipboard,
        );
    } else {
        let entries = urls
            .into_iter()
            .map(|url| prism_core::events::BatchEntry { url, ..Default::default() })
            .collect();
        a.core.open_batch("Links from clipboard".into(), None, entries);
    }
}
