//! Browser integration: the upstream Prism extension talks to `prism-native-host`, which talks
//! to the core's loopback IPC server. We register the host with the browsers and tell it where
//! this app is, so it can start us in the background.

use std::path::PathBuf;

use prism_core::manager::Core;
use prism_native_host::registration::{self, Browser, Locations, RegisterOptions};

use crate::app::app;

/// `prism-native-host`, shipped next to our binary.
const HOST: &str = if cfg!(windows) { "prism-native-host.exe" } else { "prism-native-host" };

fn host_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(HOST)))
        .unwrap_or_else(|| PathBuf::from(HOST))
}

/// Write `<data dir>/app-path`, so the native host launches Crazy Diamond (not upstream's
/// `prism` binary) when a browser sends a link while we're not running.
pub fn remember_app_path(core: &Core) {
    let Ok(exe) = std::env::current_exe() else { return };
    let file = core.data_dir().join(prism_native_host::paths::APP_PATH_FILE_NAME);
    if let Err(e) = std::fs::write(&file, format!("{}\n", exe.display())) {
        tracing::warn!("write {}: {e}", file.display());
    }
}

pub fn connect() {
    let host = host_path();
    let msg = if !host.exists() {
        format!("prism-native-host was not found next to Crazy Diamond ({}).", host.display())
    } else {
        match registration::register(&RegisterOptions::new(&host)) {
            Ok(_) => "Browsers connected.".to_string(),
            Err(e) => format!("Could not connect browsers: {e}"),
        }
    };
    app().main.set_message(msg.into());
    refresh_status();
}

pub fn refresh_status() {
    let host = host_path();
    let list = registration::status(&Browser::ALL, &host, &Locations::default());
    let installed: Vec<_> = list.iter().filter(|b| b.installed).collect();
    let text = if installed.is_empty() {
        "No supported browsers found.".to_string()
    } else {
        installed
            .iter()
            .map(|b| {
                let state = if !b.supported {
                    "not supported (sandboxed)"
                } else if b.registered && b.points_to_this_host {
                    "connected"
                } else if b.registered {
                    "connected to another Prism install"
                } else {
                    "not connected"
                };
                format!("{}: {state}", b.name)
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    app().main.set_browser_status(text.into());
}
