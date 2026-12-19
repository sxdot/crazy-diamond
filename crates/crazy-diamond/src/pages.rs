//! The Queues page of the main window.

use std::collections::HashMap;

use prism_core::model::{PostAction, Queue, Status};
use slint::{Model, ModelRc, VecModel};
use prism_core::settings::Settings;

use crate::app::app;
use crate::i18n;
use crate::rows::queue_display_name;
use crate::{MainWindow, QueueRow};

pub fn wire(main: &MainWindow) {
    main.on_edit_queue(|id| open_queue(&id));
    main.on_q_toggle_day(|n, on| {
        let m = &app().main;
        let mut days: Vec<bool> = m.get_q_days().iter().collect();
        days.resize(7, false);
        if let Some(d) = days.get_mut(n as usize) {
            *d = on;
        }
        m.set_q_days(ModelRc::new(VecModel::from(days)));
    });
    main.on_start_queue(|id| app().core.start_queue(id.as_str()));
    main.on_stop_queue(|id| app().core.stop_queue(id.as_str()));
    main.on_delete_queue(|id| {
        if let Err(e) = app().core.delete_queue(id.as_str()) {
            let msg = i18n::t_with("Could not delete the queue: {e}", &[("e", format!("{e:#}"))]);
            app().main.set_message(msg.into());
        }
    });
    main.on_set_queue_max(|id, n| {
        let a = app();
        let core = &a.core;
        let Some(mut q) = core.queues().into_iter().find(|q| q.id == id.as_str()) else { return };
        q.max_concurrent = n.clamp(1, 32) as u32;
        if let Err(e) = core.upsert_queue(q) {
            let msg = i18n::t_with("Could not change the queue: {e}", &[("e", format!("{e:#}"))]);
            app().main.set_message(msg.into());
        }
    });
}

const AFTER: [&str; 8] = ["none", "exit", "sleep", "hibernate", "shutdown", "lock", "sound", "command"];

/// Open the queue editor; "" for a new queue.
pub fn open_queue(id: &str) {
    let a = app();
    let m = &a.main;
    let q = a.core.queues().into_iter().find(|q| q.id == id).unwrap_or_else(|| Queue {
        max_concurrent: 3,
        ..Queue::default()
    });
    let s = &q.schedule;
    m.set_q_id(q.id.as_str().into());
    m.set_q_name(q.name.as_str().into());
    m.set_q_max(q.max_concurrent.max(1) as i32);
    m.set_q_limit_kb((q.speed_limit / 1024) as i32);
    m.set_q_scheduled(s.enabled);
    m.set_q_start(s.start_time.clone().unwrap_or_default().into());
    m.set_q_stop(s.stop_time.clone().unwrap_or_default().into());
    m.set_q_once(s.once_date.clone().unwrap_or_default().into());
    let days: Vec<bool> = (1..=7u8).map(|d| s.days.contains(&d)).collect();
    m.set_q_days(ModelRc::new(VecModel::from(days)));
    m.set_q_retry(s.retry_failed);
    m.set_q_wake(s.wake);
    let (after, command) = match &s.on_complete {
        PostAction::None => (0, String::new()),
        PostAction::Exit => (1, String::new()),
        PostAction::Sleep => (2, String::new()),
        PostAction::Hibernate => (3, String::new()),
        PostAction::Shutdown => (4, String::new()),
        PostAction::Lock => (5, String::new()),
        PostAction::Sound => (6, String::new()),
        PostAction::Command(c) => (7, c.clone()),
    };
    m.set_q_after(after);
    m.set_q_command(command.into());
    let next = a.core.next_schedule_runs().into_iter().find(|(qid, _)| *qid == q.id).and_then(|(_, t)| t);
    m.set_q_next(next_start_text(next).into());
    crate::actions::open_queue_dialog();
}

/// The queue editor's "Next start: {t}" line, empty when the queue has no next run.
fn next_start_text(next: Option<String>) -> String {
    next.map(|t| i18n::t_with("Next start: {t}", &[("t", t)])).unwrap_or_default()
}

/// The editor's Save.
pub fn save_queue() {
    let a = app();
    let m = &a.main;
    let id = m.get_q_id().to_string();
    let mut q = a.core.queues().into_iter().find(|q| q.id == id).unwrap_or_default();
    let opt = |s: slint::SharedString| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    q.name = m.get_q_name().trim().to_string();
    q.max_concurrent = m.get_q_max().clamp(1, 32) as u32;
    q.speed_limit = m.get_q_limit_kb().max(0) as u64 * 1024;
    q.schedule.enabled = m.get_q_scheduled();
    q.schedule.start_time = opt(m.get_q_start());
    q.schedule.stop_time = opt(m.get_q_stop());
    q.schedule.once_date = opt(m.get_q_once());
    q.schedule.days = m.get_q_days().iter().enumerate().filter(|(_, on)| *on).map(|(i, _)| i as u8 + 1).collect();
    q.schedule.retry_failed = m.get_q_retry();
    q.schedule.wake = m.get_q_wake();
    q.schedule.on_complete = match AFTER.get(m.get_q_after() as usize).copied().unwrap_or("none") {
        "exit" => PostAction::Exit,
        "sleep" => PostAction::Sleep,
        "hibernate" => PostAction::Hibernate,
        "shutdown" => PostAction::Shutdown,
        "lock" => PostAction::Lock,
        "sound" => PostAction::Sound,
        "command" => PostAction::Command(m.get_q_command().trim().to_string()),
        _ => PostAction::None,
    };
    for t in [&q.schedule.start_time, &q.schedule.stop_time].into_iter().flatten() {
        if !valid_time(t) {
            m.set_message(i18n::t_with("“{t}” is not a time like 02:30", &[("t", t.clone())]).into());
            return;
        }
    }
    if let Err(e) = a.core.upsert_queue(q) {
        m.set_message(i18n::t_with("Could not save the queue: {e}", &[("e", format!("{e:#}"))]).into());
    }
}

fn valid_time(t: &str) -> bool {
    let Some((h, m)) = t.split_once(':') else { return false };
    matches!((h.parse::<u32>(), m.parse::<u32>()), (Ok(h), Ok(m)) if h < 24 && m < 60)
}

/// A schedule in words, for the queue list.
fn schedule_text(s: &prism_core::model::Schedule) -> String {
    if !s.enabled {
        return String::new();
    }
    let mut out = match (&s.start_time, &s.stop_time) {
        (Some(a), Some(b)) => format!("{a}–{b}"),
        (Some(a), None) => i18n::t_with("from {a}", &[("a", a.clone())]),
        _ => i18n::t("scheduled"),
    };
    if let Some(d) = &s.once_date {
        out += &format!(" {}", i18n::t_with("on {d}", &[("d", d.clone())]));
    } else if !s.days.is_empty() && s.days.len() < 7 {
        let names = weekday_names();
        let days: Vec<&str> = s
            .days
            .iter()
            .filter_map(|d| (*d as usize).checked_sub(1).and_then(|i| names.get(i)).map(String::as_str))
            .collect();
        out += &format!(" {}", days.join(" "));
    }
    out
}

/// The weekdays of the schedule line, Monday first, in the current language.
fn weekday_names() -> [String; 7] {
    [
        i18n::t("Mon"),
        i18n::t("Tue"),
        i18n::t("Wed"),
        i18n::t("Thu"),
        i18n::t("Fri"),
        i18n::t("Sat"),
        i18n::t("Sun"),
    ]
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
    a.queues.set_vec(queue_rows(queues, &counts));
}

/// The Queues page's rows, with `counts`: unfinished downloads per queue id.
fn queue_rows(queues: &[Queue], counts: &HashMap<String, i32>) -> Vec<QueueRow> {
    queues
        .iter()
        .map(|q| QueueRow {
            id: q.id.as_str().into(),
            name: queue_display_name(q).into(),
            max: q.max_concurrent as i32,
            running: q.running,
            builtin: q.builtin,
            count: counts.get(&q.id).copied().unwrap_or(0),
            schedule: schedule_text(&q.schedule).into(),
        })
        .collect()
}

/// The language changed: the queue names and their schedules are strings already handed to the
/// UI, so read the queues again and rebuild the rows.
pub fn reload_queues() {
    load_queues(&app().core.queues());
}

/// The language changed while the queue editor is open: its "Next start" line is a plain string
/// handed to the UI, so rebuild it from the current schedule for the queue being edited.
pub fn retranslate() {
    let a = app();
    let m = &a.main;
    if m.get_dialog() != "queue" {
        return;
    }
    let id = m.get_q_id().to_string();
    let next = a.core.next_schedule_runs().into_iter().find(|(qid, _)| *qid == id).and_then(|(_, t)| t);
    m.set_q_next(next_start_text(next).into());
}

pub fn load_settings(s: &Settings) {
    let m = &app().main;
    m.set_s_speed_limit_kb((s.downloads.speed_limit / 1024) as i32);
    m.set_s_limiter_on(s.downloads.speed_limiter_enabled);
    m.set_show_categories(s.appearance.show_categories);
    m.set_menu_opacity(s.appearance.menu_opacity() as f32);
    crate::settings_page::refresh(s);
}

#[cfg(test)]
mod tests {
    use prism_core::model::Schedule;

    use super::*;

    /// The schedule is words in the user's language; the times and the date stay as they are.
    #[test]
    fn schedule_words_follow_current_language() {
        let _guard = crate::i18n::test_lock();
        let from = Schedule { enabled: true, start_time: Some("02:00".into()), ..Schedule::default() };
        let once = Schedule {
            enabled: true,
            start_time: Some("02:00".into()),
            once_date: Some("2026-12-16".into()),
            ..Schedule::default()
        };
        let days = Schedule { enabled: true, days: vec![1, 3], ..Schedule::default() };
        let off = Schedule::default();

        crate::i18n::apply("en");
        assert_eq!(schedule_text(&from), "from 02:00");
        assert_eq!(schedule_text(&once), "from 02:00 on 2026-12-16");
        assert_eq!(schedule_text(&days), "scheduled Mon Wed");
        assert_eq!(schedule_text(&off), "");

        crate::i18n::apply("ru");
        assert_eq!(schedule_text(&from), "с 02:00");
        assert_eq!(schedule_text(&once), "с 02:00 2026-12-16");
        assert_eq!(schedule_text(&days), "по расписанию: Пн Ср");
        assert_eq!(schedule_text(&off), "");

        crate::i18n::apply("en");
        assert_eq!(schedule_text(&from), "from 02:00");
    }

    /// The queue editor's "Next start" line follows the language; no next run is empty.
    #[test]
    fn next_start_text_follows_current_language() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert_eq!(next_start_text(Some("2026-12-17 02:00".into())), "Следующий запуск: 2026-12-17 02:00");
        assert_eq!(next_start_text(None), "");
        crate::i18n::apply("en");
        assert_eq!(next_start_text(Some("2026-12-17 02:00".into())), "Next start: 2026-12-17 02:00");
        assert_eq!(next_start_text(None), "");
    }

    /// The Queues page translates the built-in queue's name (not a user's own "Main queue") and
    /// its schedule, and keeps the counts.
    #[test]
    fn queue_rows_translate_builtin_names_and_schedules() {
        let _guard = crate::i18n::test_lock();
        let main = Queue {
            id: "main".into(),
            name: "Main queue".into(),
            max_concurrent: 3,
            builtin: true,
            schedule: Schedule { enabled: true, start_time: Some("02:00".into()), ..Schedule::default() },
            ..Queue::default()
        };
        let custom = Queue { id: "u".into(), name: "Main queue".into(), builtin: false, ..Queue::default() };
        let counts = HashMap::from([("main".to_string(), 2i32)]);

        crate::i18n::apply("ru");
        let rows = queue_rows(&[main.clone(), custom.clone()], &counts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name.as_str(), "Основная очередь");
        assert_eq!(rows[0].schedule.as_str(), "с 02:00");
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].max, 3);
        assert!(rows[0].builtin);
        assert_eq!(rows[1].name.as_str(), "Main queue");
        assert_eq!(rows[1].schedule.as_str(), "");

        crate::i18n::apply("en");
        let rows = queue_rows(&[main], &counts);
        assert_eq!(rows[0].name.as_str(), "Main queue");
        assert_eq!(rows[0].schedule.as_str(), "from 02:00");
    }
}
