//! Crazy Diamond: a Slint front end over `prism-core`. No JavaScript, no web view.

use std::rc::Rc;

use anyhow::Result;
use prism_core::manager::{Core, CoreOptions};
use prism_core::model::DownloadItem;
use slint::{ModelRc, SharedString, VecModel};

slint::include_modules!();

fn to_row(item: &DownloadItem) -> Row {
    let progress = match item.size {
        Some(size) if size > 0 => item.downloaded as f32 / size as f32,
        _ => 0.0,
    };
    Row {
        id: SharedString::from(item.id.as_str()),
        name: SharedString::from(item.file_name.as_str()),
        status: SharedString::from(format!("{:?}", item.status)),
        progress,
    }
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
    let rows = Rc::new(VecModel::from(boot.items.iter().map(to_row).collect::<Vec<_>>()));
    ui.set_rows(ModelRc::from(rows));

    let c = core.clone();
    ui.on_pause_all(move || c.pause_all());
    let c = core.clone();
    ui.on_resume_all(move || c.resume_all());

    ui.run()?;
    rt.block_on(core.shutdown());
    Ok(())
}
