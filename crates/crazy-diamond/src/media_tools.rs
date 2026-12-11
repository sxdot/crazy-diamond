//! The Media tools page: convert, make smaller, zip.

use std::cell::RefCell;
use std::path::PathBuf;

use prism_core::media::{JobState, MediaJob, MediaOp, MediaRequest, Quality, Target};
use slint::{ModelRc, SharedString, VecModel};

use crate::app::app;
use crate::rows::bytes;
use crate::{JobRow, MainWindow};

const TARGETS: [(Target, &str); 11] = [
    (Target::Mp4, "MP4 video"),
    (Target::Webm, "WebM video"),
    (Target::Gif, "GIF"),
    (Target::Mp3, "MP3"),
    (Target::M4a, "M4A"),
    (Target::Wav, "WAV"),
    (Target::Flac, "FLAC"),
    (Target::Ogg, "OGG"),
    (Target::Jpg, "JPG"),
    (Target::Png, "PNG"),
    (Target::Webp, "WebP"),
];
const PRESETS: [(&str, u64); 3] = [("Discord", 20), ("E-mail", 25), ("WhatsApp", 16)];

thread_local! {
    static FILES: RefCell<Vec<PathBuf>> = RefCell::default();
}

fn show_files() {
    let names: Vec<SharedString> = FILES.with(|f| f.borrow().iter().map(|p| p.display().to_string().into()).collect());
    app().main.set_t_files(ModelRc::new(VecModel::from(names)));
}

/// Open the page with these files (from the list's right-click menu).
pub fn open_with(paths: Vec<PathBuf>) {
    FILES.with(|f| *f.borrow_mut() = paths);
    show_files();
    app().main.set_page(5);
}

fn job_row(j: &MediaJob) -> JobRow {
    let what = match &j.op {
        MediaOp::Convert { target, .. } => format!("to {}", target.ext().to_uppercase()),
        MediaOp::Shrink { label, .. } => format!("smaller ({label})"),
        MediaOp::Zip => "ZIP".to_string(),
    };
    let status = match j.state {
        JobState::Queued => "Waiting".to_string(),
        JobState::Preparing => "Getting ready…".to_string(),
        JobState::Running => format!("Working · {}%", (j.progress.unwrap_or(0.0) * 100.0).round()),
        JobState::Done => match j.after {
            Some(a) => format!("Done · {} → {}", bytes(j.before), bytes(a)),
            None => "Done".to_string(),
        },
        JobState::Failed => match j.problem {
            Some(p) => format!("Failed: {}", problem_text(p)),
            None => format!("Failed{}", j.detail.as_ref().map(|d| format!(": {d}")).unwrap_or_default()),
        },
        JobState::Cancelled => "Cancelled".to_string(),
    };
    JobRow {
        id: j.id.as_str().into(),
        name: format!("{} · {what}", j.name).into(),
        status: status.into(),
        progress: if j.state == JobState::Done { 1.0 } else { j.progress.unwrap_or(0.0) as f32 },
        tone: match j.state {
            JobState::Failed => 2,
            JobState::Cancelled => 3,
            _ => 0,
        },
        running: !j.state.finished(),
        done: j.state == JobState::Done,
    }
}

fn problem_text(p: prism_core::media::MediaProblem) -> &'static str {
    use prism_core::media::MediaProblem::*;
    match p {
        Unreadable => "the file can't be read",
        Heic => "this HEIC photo needs a newer ffmpeg",
        NoAudio => "the video has no sound",
        TooLong => "too long for that size",
        AlreadySmall => "it is already under that size",
        OverTarget => "still over the size after a second try",
        #[allow(unreachable_patterns)]
        _ => "ffmpeg could not do it",
    }
}

pub fn refresh_jobs() {
    let a = app();
    let mut jobs = a.core.media_jobs();
    jobs.sort_by(|x, y| y.created_at.cmp(&x.created_at));
    let rows: Vec<JobRow> = jobs.iter().map(job_row).collect();
    a.main.set_t_jobs(ModelRc::new(VecModel::from(rows)));
}

pub fn wire(main: &MainWindow) {
    main.set_t_targets(ModelRc::new(VecModel::from(
        TARGETS.iter().map(|(_, n)| SharedString::from(*n)).collect::<Vec<_>>(),
    )));
    refresh_jobs();
    main.on_t_add_files(|| {
        app().rt.spawn(async move {
            let Some(files) = rfd::AsyncFileDialog::new().pick_files().await else { return };
            let paths: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
            let _ = slint::invoke_from_event_loop(move || {
                FILES.with(|f| f.borrow_mut().extend(paths));
                show_files();
            });
        });
    });
    main.on_t_clear_files(|| {
        FILES.with(|f| f.borrow_mut().clear());
        show_files();
    });
    main.on_t_mode_changed(|| {});
    main.on_t_run(|| {
        let a = app();
        let m = &a.main;
        let paths = FILES.with(|f| f.borrow().clone());
        if paths.is_empty() {
            return;
        }
        let req = match m.get_t_mode() {
            0 => MediaRequest::Convert {
                paths,
                target: TARGETS[m.get_t_target().clamp(0, 10) as usize].0,
                quality: if m.get_t_high() { Quality::High } else { Quality::Standard },
            },
            1 => {
                let (label, mb) = match PRESETS.get(m.get_t_preset() as usize) {
                    Some((l, mb)) => (l.to_string(), *mb),
                    None => ("smaller".to_string(), m.get_t_custom_mb().max(1) as u64),
                };
                MediaRequest::Shrink { paths, target_bytes: mb * 1024 * 1024, label }
            }
            _ => MediaRequest::Zip { paths },
        };
        match a.core.media_start(req) {
            Ok(_) => {
                FILES.with(|f| f.borrow_mut().clear());
                show_files();
                refresh_jobs();
            }
            Err(e) => m.set_message(format!("Could not start: {e:#}").into()),
        }
    });
    main.on_t_cancel_job(|id| app().core.media_cancel(&id));
    main.on_t_reveal_job(|id| {
        let a = app();
        if let Some(out) = a.core.media_jobs().into_iter().find(|j| j.id == id.as_str()).and_then(|j| j.output)
            && let Some(dir) = out.parent()
        {
            crate::app::open_folder(dir);
        }
    });
    main.on_t_clear_jobs(|| {
        app().core.media_clear();
        refresh_jobs();
    });
}
