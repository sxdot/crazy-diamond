//! The Settings page: every setting Prism has, described once in [`SECTIONS`] and drawn by one
//! generic form in Slint. A change is saved at once (like Prism), as a JSON patch.

use std::rc::Rc;

use prism_core::settings::Settings;
use serde_json::{Value, json};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::app::{app, pick_folder};
use crate::i18n;
use crate::{MainWindow, SettingField};

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    /// min, max, and how many stored units make one shown unit (bytes -> KB = 1024).
    Int(i64, i64, i64),
    /// A 0..1 float shown as a percentage.
    Percent,
    Text,
    Secret,
    /// (stored value, label); a stored value that parses as a number is stored as one.
    Choice(&'static [(&'static str, &'static str)]),
    /// A list of strings, one per line in the box (commas also split).
    List,
    Folder,
    /// A button; the path names the action.
    Action,
}

struct Def {
    /// JSON path in the settings ("downloads.defaultConnections"), or the action's name.
    path: &'static str,
    label: &'static str,
    help: &'static str,
    kind: Kind,
}

const fn d(path: &'static str, label: &'static str, help: &'static str, kind: Kind) -> Def {
    Def { path, label, help, kind }
}

use Kind::*;

const ON_OFF_ALL: &[(&str, &str)] = &[("all", "All sites"), ("sites", "Only these sites"), ("off", "Off")];

pub const SECTION_NAMES: &[&str] = &[
    "General",
    "Downloads",
    "Connection",
    "Proxy",
    "Browser",
    "Clipboard",
    "Sounds",
    "Video",
    "Grabber",
    "Antivirus",
    "Hugging Face",
    "Plugins",
    "Automation",
    "Backup",
];

static SECTIONS: &[&[Def]] = &[
    // General
    &[
        d(
            "general.language",
            "Language",
            "Crazy Diamond follows the system's language unless you pick one here.",
            Choice(&[("", "System default"), ("en", "English"), ("ru", "Русский")]),
        ),
        d("general.launchAtStartup", "Start with the computer", "Crazy Diamond starts in the tray when you log in.", Bool),
        d("general.startMinimized", "Start minimized", "Open in the tray without showing the window.", Bool),
        d("general.closeToTray", "Keep running in the tray when the window closes", "", Bool),
        d("general.hideTrayIcon", "Hide the tray icon", "Starting Crazy Diamond again brings the window back.", Bool),
        d("general.notifications", "Show notifications", "When downloads finish or fail.", Bool),
        d("general.showCaptureDialog", "Ask where to save browser downloads", "Shows the “Download file” window.", Bool),
        d("general.skipDialogForCategorized", "…except files that have a category", "They start at once in their category's folder.", Bool),
        d("general.showProgressWindow", "Show a progress window when a download starts", "", Bool),
        d("general.progressWindowInBackgroundOnly", "…only while the main window is closed", "", Bool),
        d("general.showCompletionDialog", "Show a window when a download finishes", "", Bool),
        d("general.completionWindowInBackgroundOnly", "…only while the main window is closed", "", Bool),
        d("general.confirmDelete", "Ask before deleting downloads", "", Bool),
        d("general.useTrash", "Move deleted downloads to the trash", "You can restore them from Trash in the sidebar.", Bool),
        d("general.removeDeletedFiles", "Remove finished downloads whose file is gone", "When you delete the file outside Crazy Diamond.", Bool),
        d("general.removeFinishedAfterDays", "Remove finished downloads after (days, 0 = never)", "Their files stay. Downloads kept with “Keep in list” stay too.", Int(0, 3650, 1)),
        d("appearance.startView", "Open on", "", Choice(&[("all", "All downloads"), ("unfinished", "Unfinished")])),
        d("appearance.showCategories", "Show categories in the sidebar", "", Bool),
        d(
            "appearance.menuOpacity",
            "Menu opacity (%)",
            "How solid right-click menus are; 100 is fully opaque.",
            Percent,
        ),
    ],
    // Downloads
    &[
        d("downloads.defaultDir", "Save files to", "", Folder),
        d("downloads.useCategoryFolders", "Sort into category folders", "Video, Music, Documents… below the folder above.", Bool),
        d("downloads.defaultConnections", "Connections per download", "", Int(1, 32, 1)),
        d("downloads.maxConnections", "Most connections per download", "", Int(1, 32, 1)),
        d("downloads.maxSimultaneous", "Downloads at the same time (0 = no limit)", "The rest wait as queued.", Int(0, 64, 1)),
        d("downloads.conflict", "When the file already exists", "", Choice(&[("ask", "Ask"), ("rename", "Keep both (rename)"), ("overwrite", "Replace it")])),
        d("downloads.maxRetries", "Retries after a connection error", "", Int(0, 100, 1)),
        d("downloads.speedLimiterEnabled", "Limit the total speed", "", Bool),
        d("downloads.speedLimit", "Speed limit (KB/s)", "", Int(0, 10_000_000, 1024)),
        d("downloads.continueOnStart", "Continue unfinished downloads on start", "What was downloading when Crazy Diamond closed.", Bool),
        d("downloads.autoStart", "Start browser downloads at once", "When no dialog is shown for them.", Bool),
        d("downloads.verifyChecksums", "Check checksums when they are known", "", Bool),
        d("downloads.autoExtract", "Extract archives when they finish", "zip, 7z, rar, tar (.gz .xz .zst .bz2), single .gz/.xz/.zst/.bz2 files, .cab and .iso.", Bool),
        d("downloads.extractToFolder", "…into a folder named after the archive", "Otherwise next to it.", Bool),
        d("downloads.deleteAfterExtract", "…then move the archive to the trash", "Only when everything was extracted.", Bool),
        d("downloads.useServerTimestamp", "Give files the server's date", "Instead of the time they were downloaded.", Bool),
    ],
    // Connection
    &[
        d("connection.userAgent", "User agent (empty = a current browser's)", "", Text),
        d("connection.connectTimeoutSecs", "Connect timeout (seconds)", "", Int(1, 600, 1)),
        d("connection.readTimeoutSecs", "Read timeout (seconds)", "", Int(1, 3600, 1)),
        d("connection.httpVersion", "HTTP version", "", Choice(&[("http1", "HTTP/1.1"), ("auto", "Automatic (HTTP/2)"), ("http3", "HTTP/3")])),
        d("connection.maxConnectionsPerHost", "Most connections to one server (0 = no limit)", "Across all downloads.", Int(0, 256, 1)),
        d("connection.torrentTrackers", "Extra torrent trackers", "One per line; added to every torrent.", List),
    ],
    // Proxy
    &[
        d("proxy.mode", "Proxy", "", Choice(&[("none", "None"), ("system", "System settings"), ("http", "HTTP"), ("socks5", "SOCKS5")])),
        d("proxy.address", "Address (host:port)", "", Text),
        d("proxy.username", "User name", "", Text),
        d("proxy.password", "Password", "", Secret),
        d("proxy.bypass", "Don't use the proxy for", "One host per line; * wildcards work.", List),
    ],
    // Browser
    &[
        d("capture.enabled", "Take downloads from the browser", "Needs the Crazy Diamond browser extension.", Bool),
        d("capture.extensions", "File types to take", "One extension per line.", List),
        d("capture.mimeTypes", "Content types to take", "", List),
        d("capture.excludedSites", "Never take downloads from", "One site per line; * wildcards work.", List),
        d("capture.minSizeKb", "Smallest file to take (KB, 0 = any)", "", Int(0, 10_000_000, 1)),
        d("capture.bypassKey", "Hold this key to let the browser download instead", "", Choice(&[("alt", "Alt"), ("ctrl", "Ctrl"), ("shift", "Shift"), ("none", "None")])),
        d("capture.videoButton", "Show a download button on videos", "", Bool),
        d("capture.videoButtonStyle", "Video button", "", Choice(&[("full", "Full"), ("compact", "Compact")])),
        d("capture.videoMinDurationSecs", "Only on videos at least this long (seconds)", "", Int(0, 36000, 1)),
        d("capture.browserSession", "Use the browser's sign-in for", "Cookies for files that need you signed in.", Choice(ON_OFF_ALL)),
        d("capture.sessionSites", "Sites for the sign-in", "", List),
        d("connect-browsers", "Connect browsers", "Points installed browsers at Crazy Diamond's bridge.", Action),
    ],
    // Clipboard
    &[
        d("clipboard.monitor", "Watch the clipboard for download links", "", Bool),
        d("clipboard.ask", "Ask before adding copied links", "", Bool),
    ],
    // Sounds
    &[
        d("sounds.enabled", "Play sounds", "", Bool),
        d("sounds.onComplete", "When a download finishes", "", Bool),
        d("sounds.onFailed", "When a download fails", "", Bool),
        d("sounds.onQueueDone", "When a queue finishes", "", Bool),
        d("sounds.volume", "Volume (%)", "", Percent),
        d("sounds.completeSound", "Finished sound", "", Choice(&[("classic", "Classic"), ("prism", "Prism"), ("cascade", "Cascade"), ("droplet", "Droplet"), ("glide", "Glide"), ("harp", "Harp"), ("kalimba", "Kalimba"), ("music-box", "Music box"), ("pop", "Pop"), ("snap", "Snap"), ("sparkle", "Sparkle"), ("custom", "My own file")])),
        d("sounds.customComplete", "My own finished sound (a .wav file)", "", Text),
        d("sounds.customFailed", "My own failed sound (empty = Prism's)", "", Text),
        d("sounds.customQueue", "My own queue sound (empty = Prism's)", "", Text),
        d("test-sound", "Play the finished sound", "", Action),
    ],
    // Video
    &[
        d("video.preferredHeight", "Preferred quality", "", Choice(&[("0", "Best"), ("2160", "2160p"), ("1440", "1440p"), ("1080", "1080p"), ("720", "720p"), ("480", "480p"), ("360", "360p")])),
        d("video.preferredCodec", "Preferred codec", "", Choice(&[("", "Automatic"), ("av1", "AV1"), ("vp9", "VP9"), ("h264", "H.264")])),
        d("video.container", "Container", "", Choice(&[("mp4", "MP4"), ("mkv", "MKV"), ("webm", "WEBM")])),
        d("video.audioFormat", "Audio format", "", Choice(&[("mp3", "MP3"), ("m4a", "M4A"), ("opus", "OPUS"), ("flac", "FLAC")])),
        d("video.embedSubtitles", "Embed subtitles", "", Bool),
        d("video.writeSubtitles", "Also save subtitle files", "", Bool),
        d("video.subtitleFormat", "Subtitle files", "", Choice(&[("srt", "SRT"), ("original", "Original")])),
        d("video.subtitleLangs", "Subtitle languages", "Comma-separated, e.g. en,de.", Text),
        d("video.autoSubtitles", "Use automatic captions when there are none", "", Bool),
        d("video.embedThumbnail", "Embed the thumbnail", "", Bool),
        d("video.embedMetadata", "Embed title and other details", "", Bool),
        d("video.embedChapters", "Embed chapters", "", Bool),
        d("video.sponsorblock", "SponsorBlock", "Sponsor segments in YouTube videos.", Choice(&[("off", "Off"), ("mark", "Mark as chapters"), ("remove", "Cut out")])),
        d("video.accelerate", "Download plain video files with several connections", "", Bool),
        d("video.cookiesFromBrowser", "Use cookies from", "For sites that need you signed in.", Choice(&[("", "No browser"), ("firefox", "Firefox"), ("chrome", "Chrome"), ("chromium", "Chromium"), ("brave", "Brave"), ("edge", "Edge"), ("opera", "Opera"), ("vivaldi", "Vivaldi")])),
        d("video.fileTemplate", "File name template (yt-dlp)", "", Text),
        d("video.numberPlaylistVideos", "Number playlist videos (01 - Title)", "", Bool),
        d("video.autoUpdate", "Keep yt-dlp up to date", "", Bool),
        d("video.ytdlpPath", "yt-dlp program (empty = the managed one)", "", Text),
        d("video.ffmpegPath", "ffmpeg program (empty = the managed one)", "", Text),
        d("update-ytdlp", "Update yt-dlp now", "", Action),
    ],
    // Grabber
    &[
        d("grabber.defaultDepth", "Follow links this deep", "", Int(0, 10, 1)),
        d("grabber.maxPages", "Most pages to visit", "", Int(1, 100_000, 1)),
        d("grabber.concurrentRequests", "Pages at the same time", "", Int(1, 32, 1)),
        d("grabber.respectRobots", "Respect robots.txt", "", Bool),
    ],
    // Antivirus
    &[
        d("antivirus.enabled", "Scan finished downloads", "", Bool),
        d("antivirus.kind", "Scanner", "", Choice(&[("auto", "Automatic"), ("defender", "Microsoft Defender"), ("clamav", "ClamAV"), ("custom", "Custom")])),
        d("antivirus.command", "Program (custom)", "", Text),
        d("antivirus.args", "Arguments (custom; {file} is the file)", "", Text),
        d("antivirus.extensions", "Only scan these file types (empty = all)", "", List),
    ],
    // Hugging Face
    &[
        d("huggingFace.endpoint", "Server (empty = huggingface.co)", "e.g. https://hf-mirror.com", Text),
        d("huggingFace.token", "Access token", "For gated and private models. Sent only to the server above.", Secret),
        d("huggingFace.folder", "Save models to (empty = Models in the download folder)", "", Folder),
    ],
    // Plugins (the plugins' own settings file, not Prism's: see `crate::plugins`)
    &[
        d("plugins.enabled", "Use link plugins", "Folder, album and file-host links become the files behind them.", Bool),
        d("plugins-accounts", "Plugins and accounts…", "Switch plugins on or off, and add your own accounts or browser cookies for file hosts.", Action),
        d("plugins.autoUpdate", "Update plugins when Crazy Diamond starts", "", Bool),
        d("plugins.updateUrl", "Update address", "An index of plugin rule files. Empty: no updates.", Text),
        d("plugins-update", "Update plugins now", "", Action),
        d("plugins-folder", "Open the plugins folder", "Your own rule files (.toml) there replace the built-in plugins with the same id.", Action),
    ],
    // Automation
    &[d("automation.enabled", "Let AI agents and scripts control Crazy Diamond", "Over the local MCP endpoint.", Bool)],
    // Backup
    &[
        d("export-settings", "Export settings…", "Save your settings to a file.", Action),
        d("import-settings", "Import settings…", "Load settings from a file.", Action),
        d("export-list", "Export download list…", "Save the list of downloads to a file.", Action),
        d("import-list", "Import download list…", "Add downloads from a file (or a text file of links).", Action),
    ],
];

pub struct Page {
    pub model: Rc<VecModel<SettingField>>,
}

impl Page {
    pub fn new() -> Self {
        Self { model: Rc::new(VecModel::default()) }
    }
}

/// Prism's settings with the plugins' under `plugins`, as the page reads them.
fn merged(s: &Settings, plugins: Value) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("plugins".into(), plugins);
    }
    v
}

fn settings_value(s: &Settings) -> Value {
    merged(s, crate::plugins::settings_json())
}

fn lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |v, k| v.get(k))
}

fn patch(path: &str, value: Value) -> Value {
    path.rsplit('.').fold(value, |v, k| json!({ k: v }))
}

fn field(def: &Def, settings: &Value) -> SettingField {
    let v = lookup(settings, def.path).cloned().unwrap_or(Value::Null);
    let mut f = SettingField {
        kind: 0,
        label: i18n::t(def.label).into(),
        help: if def.help.is_empty() { SharedString::new() } else { i18n::t(def.help).into() },
        b: false,
        i: 0,
        min: 0,
        max: 0,
        t: SharedString::new(),
        choices: ModelRc::default(),
        choice: 0,
    };
    match def.kind {
        Bool => f.b = v.as_bool().unwrap_or(false),
        Int(min, max, scale) => {
            f.kind = 1;
            f.min = min as i32;
            f.max = max as i32;
            f.i = (v.as_i64().unwrap_or(0) / scale).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
        Percent => {
            f.kind = 1;
            f.max = 100;
            f.i = (v.as_f64().unwrap_or(0.0) * 100.0).round() as i32;
        }
        Text => {
            f.kind = 2;
            f.t = v.as_str().unwrap_or_default().into();
        }
        Secret => {
            f.kind = 3;
            f.t = v.as_str().unwrap_or_default().into();
        }
        Choice(choices) => {
            f.kind = 4;
            // Only the shown label is translated; the stored value strings stay as they are.
            let labels: Vec<SharedString> = choices.iter().map(|(_, l)| i18n::t(l).into()).collect();
            f.choices = ModelRc::new(VecModel::from(labels));
            let current = match &v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            f.choice = choices.iter().position(|(c, _)| *c == current).unwrap_or(0) as i32;
        }
        List => {
            f.kind = 5;
            let lines: Vec<&str> = v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            f.t = lines.join("\n").into();
        }
        Folder => {
            f.kind = 6;
            f.t = v.as_str().unwrap_or_default().into();
        }
        Action => f.kind = 7,
    }
    f
}

/// The section labels, in the current language, in [`SECTION_NAMES`] order.
fn section_labels() -> Vec<SharedString> {
    SECTION_NAMES.iter().map(|s| i18n::t(s).into()).collect()
}

/// The position of `name` in [`SECTION_NAMES`], or -1 when there is no such section. A pure lookup:
/// never translate the name, and never key UI logic off translated text.
pub fn section_index(name: &str) -> i32 {
    SECTION_NAMES.iter().position(|s| *s == name).map_or(-1, |n| n as i32)
}

/// Show a section (index into [`SECTION_NAMES`]).
pub fn show_section(n: usize) {
    let a = app();
    let settings = settings_value(&a.core.settings());
    let rows: Vec<SettingField> = SECTIONS[n.min(SECTIONS.len() - 1)].iter().map(|d| field(d, &settings)).collect();
    a.settings_page.model.set_vec(rows);
}

/// The language changed: re-label the section list and the section on show, since [`refresh`]
/// only copies values and cannot reach the labels, help texts and choice labels.
pub fn relabel() {
    let a = app();
    let n = a.main.get_settings_section() as usize;
    a.main.set_settings_sections(ModelRc::new(VecModel::from(section_labels())));
    show_section(n);
}

/// Settings changed (here or elsewhere): refresh the shown fields that differ, so a field being
/// typed in keeps its cursor.
pub fn refresh(s: &Settings) {
    let a = app();
    let n = a.main.get_settings_section() as usize;
    let settings = settings_value(s);
    let model = &a.settings_page.model;
    for (i, def) in SECTIONS[n.min(SECTIONS.len() - 1)].iter().enumerate() {
        let new = field(def, &settings);
        if let Some(old) = model.row_data(i)
            && (old.b != new.b || old.i != new.i || old.t != new.t || old.choice != new.choice)
        {
            model.set_row_data(i, new);
        }
    }
}

fn def(index: i32) -> Option<&'static Def> {
    let n = app().main.get_settings_section() as usize;
    SECTIONS.get(n)?.get(index as usize)
}

fn save(path: &str, value: Value) {
    if let Some(key) = path.strip_prefix("plugins.") {
        crate::plugins::save_setting(key, value);
        refresh(&app().core.settings());
        return;
    }
    let a = app();
    if let Err(e) = a.core.update_settings(&patch(path, value.clone())) {
        a.main.set_message(i18n::t_with("Could not save the setting: {e}", &[("e", format!("{e:#}"))]).into());
        return;
    }
    if path == "general.launchAtStartup" {
        crate::autostart::set(value.as_bool().unwrap_or(false));
    }
}

pub fn wire(main: &MainWindow) {
    main.set_settings_sections(ModelRc::new(VecModel::from(section_labels())));
    main.set_settings_fields(ModelRc::from(app().settings_page.model.clone()));
    // The index never changes with the language, so it is set once here and not in `relabel`.
    main.set_settings_browser_section(section_index("Browser"));
    main.on_settings_show(|n| show_section(n as usize));
    main.on_setting_bool(|i, b| {
        if let Some(d) = def(i) {
            save(d.path, json!(b));
        }
    });
    main.on_setting_int(|i, v| {
        let Some(d) = def(i) else { return };
        match d.kind {
            Int(min, max, scale) => save(d.path, json!((v as i64).clamp(min, max) * scale)),
            Percent => save(d.path, json!(v.clamp(0, 100) as f64 / 100.0)),
            _ => {}
        }
    });
    main.on_setting_text(|i, t| {
        let Some(d) = def(i) else { return };
        match d.kind {
            List => {
                let items: Vec<String> = t
                    .split(|c| c == '\n' || c == ',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                save(d.path, json!(items));
            }
            _ => save(d.path, json!(t.to_string())),
        }
    });
    main.on_setting_choice(|i, c| {
        let Some(d) = def(i) else { return };
        let Choice(choices) = d.kind else { return };
        let Some((value, _)) = choices.get(c as usize) else { return };
        let v = match value.parse::<i64>() {
            Ok(n) if !value.is_empty() => json!(n),
            _ => json!(value),
        };
        save(d.path, v);
    });
    main.on_setting_action(|i| {
        let Some(d) = def(i) else { return };
        match d.kind {
            Folder => {
                let start = app().main.get_settings_fields().row_data(i as usize).map(|f| f.t.to_string()).unwrap_or_default();
                let path = d.path;
                pick_folder(start, move |dir| save(path, json!(dir)));
            }
            Action if d.path.starts_with("plugins-") => crate::plugins::action(d.path),
            Action => crate::backup::run(d.path),
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The General section offers the language as a choice, system default first.
    #[test]
    fn language_setting_is_offered() {
        let def = SECTIONS[0].iter().find(|d| d.path == "general.language").expect("language setting");
        let Choice(choices) = def.kind else { panic!("language must be a choice") };
        let codes: Vec<&str> = choices.iter().map(|(c, _)| *c).collect();
        assert_eq!(codes, ["", "en", "ru"]);
        let labels: Vec<&str> = choices.iter().map(|(_, l)| *l).collect();
        assert_eq!(labels, ["System default", "English", "Русский"]);
        // The list is written out for the translation check below; it must stay the runtime's.
        assert_eq!(choices, crate::i18n::LANGUAGES);
    }

    #[test]
    fn menu_opacity_setting_is_offered() {
        let _guard = crate::i18n::test_lock();
        let def = SECTIONS[0]
            .iter()
            .find(|d| d.path == "appearance.menuOpacity")
            .expect("menu opacity setting");
        assert!(matches!(def.kind, Percent));
        let settings = serde_json::to_value(Settings::default()).unwrap();
        let f = field(def, &settings);
        assert_eq!(f.kind, 1);
        assert_eq!(f.i, 85);
        crate::i18n::apply("ru");
        let f = field(def, &settings);
        assert_eq!(f.label.as_str(), "Непрозрачность меню (%)");
        crate::i18n::apply("en");
    }

    /// The browser-status line keys off the section index, not the (translated) label.
    #[test]
    fn browser_section_index_is_language_independent() {
        let _guard = crate::i18n::test_lock();
        let index = section_index("Browser");
        assert!(index >= 0, "Browser must be a settings section");
        assert_eq!(SECTION_NAMES[index as usize], "Browser");
        assert_eq!(section_index("No such section"), -1);
        crate::i18n::apply("ru");
        assert_eq!(section_index("Browser"), index);
        crate::i18n::apply("en");
        assert_eq!(section_index("Browser"), index);
    }

    /// Every heading owns the fields filed under it. A section moved, duplicated, or a field put
    /// under the wrong heading would show the fields — and the browser-status line, which keys off
    /// `section_index("Browser")` — in the wrong card, so it must fail here.
    #[test]
    fn sections_agree_with_section_names() {
        let _guard = crate::i18n::test_lock();
        // The leading path segment (or action name) each heading owns.
        let owned: &[(&str, &[&str])] = &[
            ("General", &["general", "appearance"]),
            ("Downloads", &["downloads"]),
            ("Connection", &["connection"]),
            ("Proxy", &["proxy"]),
            ("Browser", &["capture", "connect-browsers"]),
            ("Clipboard", &["clipboard"]),
            ("Sounds", &["sounds", "test-sound"]),
            ("Video", &["video", "update-ytdlp"]),
            ("Grabber", &["grabber"]),
            ("Antivirus", &["antivirus"]),
            ("Hugging Face", &["huggingFace"]),
            ("Plugins", &["plugins", "plugins-accounts", "plugins-update", "plugins-folder"]),
            ("Automation", &["automation"]),
            ("Backup", &["export-settings", "import-settings", "export-list", "import-list"]),
        ];
        assert_eq!(SECTIONS.len(), SECTION_NAMES.len(), "one slice per heading");
        assert_eq!(owned.len(), SECTION_NAMES.len(), "one table row per heading");
        for (i, name) in SECTION_NAMES.iter().enumerate() {
            let Some((_, prefixes)) = owned.iter().find(|(n, _)| n == name) else {
                panic!("no table row for section {name}")
            };
            assert!(!SECTIONS[i].is_empty(), "section {name} has no fields");
            for d in SECTIONS[i] {
                let head = d.path.split('.').next().unwrap_or_default();
                assert!(prefixes.contains(&head), "section {name} holds {} from another section", d.path);
            }
        }
        // The status line is drawn in the card at `section_index("Browser")`: that card must be
        // the capture fields, not a heading that merely sits at the same place.
        let browser = section_index("Browser");
        assert!(browser >= 0, "Browser must be a settings section");
        assert_eq!(SECTION_NAMES[browser as usize], "Browser");
        assert!(
            SECTIONS[browser as usize].iter().all(|d| d.path.starts_with("capture.") || d.path == "connect-browsers"),
            "the Browser card holds non-browser fields"
        );
        crate::i18n::apply("en");
    }

    /// Labels, help texts and choice labels are translated; the stored values are not.
    #[test]
    fn settings_labels_follow_current_language() {
        let _guard = crate::i18n::test_lock();
        let def = SECTIONS[0].iter().find(|d| d.path == "general.language").expect("language setting");
        let settings = serde_json::to_value(Settings::default()).unwrap();
        crate::i18n::apply("ru");
        let f = field(def, &settings);
        assert_eq!(f.label.as_str(), "Язык");
        assert_eq!(f.choices.row_data(0).unwrap().as_str(), "Системный язык");
        crate::i18n::apply("en");
        let f = field(def, &settings);
        assert_eq!(f.label.as_str(), "Language");
        assert_eq!(f.choices.row_data(0).unwrap().as_str(), "System default");
    }

    /// The gate test in `i18n` cannot see labels passed as variables, so every visible string of
    /// the page is checked against the Russian catalog here: without this the page would silently
    /// half-translate.
    #[test]
    fn every_visible_settings_string_is_translated() {
        let ru: HashMap<String, serde_json::Value> =
            serde_json::from_str(include_str!("../translations/ru.json")).expect("parse ru.json");
        let mut missing = Vec::new();
        let mut check = |text: &str| {
            match ru.get(text) {
                Some(serde_json::Value::String(s)) if !s.is_empty() => {}
                Some(_) => missing.push(format!("{text:?} is not a static non-empty string")),
                None => missing.push(format!("{text:?} is missing from ru.json")),
            }
        };
        for name in SECTION_NAMES {
            check(name);
        }
        // A shared choice table is not a literal inside its `d(...)` call.
        for (_, label) in ON_OFF_ALL {
            check(label);
        }
        for section in SECTIONS {
            for d in section.iter() {
                check(d.label);
                if !d.help.is_empty() {
                    check(d.help);
                }
                if let Choice(choices) = d.kind {
                    for (_, label) in choices {
                        check(label);
                    }
                }
            }
        }
        assert!(missing.is_empty(), "untranslated settings strings:\n{}", missing.join("\n"));
    }

    /// Every path names a real setting, and every choice list holds the current default.
    #[test]
    fn schema_matches_settings() {
        let plugins = serde_json::to_value(crazy_diamond_plugins::PluginSettings::default()).unwrap();
        let settings = merged(&Settings::default(), plugins);
        assert_eq!(SECTIONS.len(), SECTION_NAMES.len());
        for section in SECTIONS {
            for d in section.iter() {
                if matches!(d.kind, Action) {
                    continue;
                }
                let v = lookup(&settings, d.path).unwrap_or_else(|| panic!("no setting {}", d.path));
                if let Choice(choices) = d.kind {
                    let cur = match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        other => panic!("{}: {other}", d.path),
                    };
                    assert!(choices.iter().any(|(c, _)| *c == cur), "{}: default {cur} not offered", d.path);
                }
            }
        }
        assert_eq!(patch("a.b", json!(1)), json!({"a": {"b": 1}}));
    }

    /// The enums' other values are accepted too.
    #[test]
    fn choices_deserialize() {
        for section in SECTIONS {
            for d in section.iter() {
                let Choice(choices) = d.kind else { continue };
                for (value, _) in choices {
                    let v = match value.parse::<i64>() {
                        Ok(n) if !value.is_empty() => json!(n),
                        _ => json!(value),
                    };
                    let mut s = serde_json::to_value(Settings::default()).unwrap();
                    let (head, last) = d.path.rsplit_once('.').unwrap();
                    let obj = head.split('.').fold(&mut s, |s, k| s.get_mut(k).unwrap());
                    obj[last] = v;
                    let back: Settings = serde_json::from_value(s).unwrap_or_else(|e| panic!("{}={value}: {e}", d.path));
                    let again = serde_json::to_value(back).unwrap();
                    assert_eq!(lookup(&again, d.path).unwrap(), &obj_value(value), "{} = {value}", d.path);
                }
            }
        }
    }

    fn obj_value(value: &str) -> Value {
        match value.parse::<i64>() {
            Ok(n) if !value.is_empty() => json!(n),
            _ => json!(value),
        }
    }
}
