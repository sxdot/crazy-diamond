//! The Statistics page: totals, the last 30 days, sites and categories.

use slint::{ModelRc, VecModel};

use crate::app::app;
use crate::rows::bytes;
use crate::{MainWindow, StatBar};

pub fn wire(main: &MainWindow) {
    main.on_show_statistics(load);
    main.on_clear_statistics(|| {
        if let Err(e) = app().core.clear_statistics() {
            app().main.set_message(format!("Could not clear the statistics: {e:#}").into());
        }
        load();
    });
}

fn bars(totals: impl Iterator<Item = (String, u64, u64)>) -> ModelRc<StatBar> {
    let list: Vec<(String, u64, u64)> = totals.collect();
    let most = list.iter().map(|t| t.2).max().unwrap_or(0).max(1);
    let rows: Vec<StatBar> = list
        .into_iter()
        .map(|(label, files, b)| StatBar {
            label: label.into(),
            value: format!("{} · {files} files", bytes(b)).into(),
            fraction: b as f32 / most as f32,
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

pub fn load() {
    let a = app();
    let m = &a.main;
    let stats = match a.core.statistics() {
        Ok(s) => s,
        Err(e) => return m.set_message(format!("Could not read the statistics: {e:#}").into()),
    };
    m.set_st_total_bytes(bytes(stats.total.bytes).into());
    m.set_st_total_files(stats.total.files.to_string().into());
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let t = stats.days.iter().find(|d| d.key == today);
    m.set_st_today(t.map(|d| bytes(d.bytes)).unwrap_or_else(|| "0 B".into()).into());

    // The last 30 days, empty ones too.
    let days = (0..30).rev().map(|ago| {
        let day = (chrono::Local::now() - chrono::Duration::days(ago)).format("%Y-%m-%d").to_string();
        let d = stats.days.iter().find(|d| d.key == day);
        (day, d.map(|d| d.files).unwrap_or(0), d.map(|d| d.bytes).unwrap_or(0))
    });
    m.set_st_days(bars(days));
    m.set_st_hosts(bars(stats.hosts.iter().map(|h| {
        let name = if h.key.is_empty() { "Other".to_string() } else { h.key.clone() };
        (name, h.files, h.bytes)
    })));
    let cats = a.list.categories();
    m.set_st_categories(bars(stats.categories.iter().map(|c| {
        let name = cats.iter().find(|x| x.id == c.key).map(|x| x.name.clone()).unwrap_or_else(|| c.key.clone());
        (name, c.files, c.bytes)
    })));
}
