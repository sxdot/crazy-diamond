//! The Settings page's buttons: export/import settings and the download list, update yt-dlp,
//! connect browsers.

use crate::app::app;

fn say(msg: String) {
    let _ = slint::invoke_from_event_loop(move || app().main.set_message(msg.into()));
}

pub fn run(action: &str) {
    let a = app();
    let core = a.core.clone();
    match action {
        "connect-browsers" => crate::browser::connect(),
        "test-sound" => {
            let s = core.settings().sounds;
            let custom = s.custom_file("complete", &s.complete_sound).map(std::path::PathBuf::from);
            crate::sound::play("complete", &s.complete_sound, s.volume, custom);
        }
        "update-ytdlp" => {
            a.main.set_message("Updating yt-dlp…".into());
            a.rt.spawn(async move {
                say(match core.update_ytdlp().await {
                    Ok(v) => format!("yt-dlp: {}", v.get("version").and_then(|v| v.as_str()).unwrap_or("up to date")),
                    Err(e) => format!("Could not update yt-dlp: {e:#}"),
                });
            });
        }
        "export-settings" | "export-list" => {
            let list = action == "export-list";
            let name = if list { "crazy-diamond-downloads.json" } else { "crazy-diamond-settings.json" };
            a.rt.spawn(async move {
                let Some(file) = rfd::AsyncFileDialog::new().set_file_name(name).save_file().await else { return };
                let text = if list { core.export_list() } else { core.export_settings() };
                say(match text.and_then(|t| Ok(std::fs::write(file.path(), t)?)) {
                    Ok(()) => format!("Saved {}", file.path().display()),
                    Err(e) => format!("Could not export: {e:#}"),
                });
            });
        }
        "import-settings" | "import-list" => {
            let list = action == "import-list";
            a.rt.spawn(async move {
                let Some(file) = rfd::AsyncFileDialog::new().pick_file().await else { return };
                let text = match std::fs::read_to_string(file.path()) {
                    Ok(t) => t,
                    Err(e) => return say(format!("Could not read the file: {e}")),
                };
                say(if list {
                    match core.import_list(&text) {
                        Ok(n) => format!("Added {n} downloads"),
                        Err(e) => format!("Could not import: {e:#}"),
                    }
                } else {
                    match core.import_settings(&text) {
                        Ok(_) => "Settings imported".to_string(),
                        Err(e) => format!("Could not import: {e:#}"),
                    }
                });
            });
        }
        _ => {}
    }
}
