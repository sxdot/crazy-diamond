//! Crazy Diamond: a Slint front end over `prism-core`. No JavaScript, no web view.

mod rows;

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::Result;
use prism_core::events::CoreEvent;
use prism_core::manager::{Core, CoreOptions, NewItem, StartMode};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tokio::sync::broadcast::error::RecvError;

slint::include_modules!();

thread_local! {
    /// The list model lives on the UI thread; core events are forwarded here.
    static LIST: RefCell<Option<Rc<rows::List>>> = const { RefCell::new(None) };
}

fn with_list(f: impl FnOnce(&rows::List)) {
    LIST.with(|l| {
        if let Some(list) = l.borrow().as_ref() {
            f(list)
        }
    });
}

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();

    // The core is async; give it its own runtime and keep the UI on the main thread.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;
    // Browser IPC stays off until the native front end handles capture requests.
    let core = rt.block_on(Core::start(CoreOptions { ipc: false, ..CoreOptions::default() }))?;
    let boot = core.bootstrap();

    let ui = MainWindow::new()?;
    ui.set_version(SharedString::from(boot.version.as_str()));
    let model = Rc::new(VecModel::<Row>::default());
    let list = Rc::new(rows::List::new(model.clone()));
    list.reset(&boot.items);
    ui.set_rows(ModelRc::from(model));
    LIST.with(|l| *l.borrow_mut() = Some(list));

    // Core events -> UI thread.
    let mut events = core.subscribe();
    let weak = ui.as_weak();
    let c = core.clone();
    rt.spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(e) => e,
                // Missed some events: reload the whole list.
                Err(RecvError::Lagged(_)) => {
                    let items = c.bootstrap().items;
                    let _ = slint::invoke_from_event_loop(move || with_list(|l| l.reset(&items)));
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || apply(&weak, event));
        }
    });

    let c = core.clone();
    let weak = ui.as_weak();
    ui.on_add_url(move |text| {
        let urls: Vec<NewItem> = text
            .split_whitespace()
            .map(|u| NewItem { url: u.to_string(), ..NewItem::default() })
            .collect();
        if urls.is_empty() {
            return;
        }
        let msg = match c.add_items(urls, StartMode::Now) {
            Ok(added) => format!("Added {}", added.len()),
            Err(e) => format!("Could not add: {e:#}"),
        };
        if let Some(ui) = weak.upgrade() {
            ui.set_message(msg.into());
        }
    });
    let c = core.clone();
    ui.on_start(move |id| c.start_items(&[id.to_string()]));
    let c = core.clone();
    ui.on_pause(move |id| c.pause_items(&[id.to_string()]));
    let c = core.clone();
    let handle = rt.handle().clone();
    let weak = ui.as_weak();
    ui.on_remove(move |id| {
        let c = c.clone();
        let weak = weak.clone();
        // Keeps the file; moves the entry to Prism's trash like upstream's default "Remove".
        handle.spawn(async move {
            if let Err(e) = c.delete_items(&[id.to_string()], false, false).await {
                let msg = format!("Could not remove: {e:#}");
                let _ = weak.upgrade_in_event_loop(move |ui| ui.set_message(msg.into()));
            }
        });
    });
    let c = core.clone();
    ui.on_pause_all(move || c.pause_all());
    let c = core.clone();
    ui.on_resume_all(move || c.resume_all());

    ui.run()?;
    rt.block_on(core.shutdown());
    Ok(())
}

/// Apply one core event on the UI thread.
fn apply(weak: &slint::Weak<MainWindow>, event: CoreEvent) {
    match event {
        CoreEvent::ItemsAdded(items) => with_list(|l| items.iter().for_each(|i| l.upsert(i))),
        CoreEvent::ItemUpdated(item) => with_list(|l| l.upsert(&item)),
        CoreEvent::ItemsRemoved(ids) => with_list(|l| ids.iter().for_each(|id| l.remove(id))),
        CoreEvent::Progress(batch) => with_list(|l| batch.iter().for_each(|p| l.progress(p))),
        CoreEvent::Completed(item) => {
            let msg = format!("Finished {}", item.file_name);
            with_list(|l| l.upsert(&item));
            if let Some(ui) = weak.upgrade() {
                ui.set_message(msg.into());
            }
        }
        CoreEvent::Failed(item) => {
            let msg = format!("Failed {}: {}", item.file_name, item.error.clone().unwrap_or_default());
            with_list(|l| l.upsert(&item));
            if let Some(ui) = weak.upgrade() {
                ui.set_message(msg.into());
            }
        }
        _ => {}
    }
}
