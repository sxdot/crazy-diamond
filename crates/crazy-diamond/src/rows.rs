//! The download list model: core items/progress -> Slint rows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use prism_core::model::{DownloadItem, Progress, Status};
use slint::{Model, SharedString, VecModel};

use crate::Row;

pub struct List {
    model: Rc<VecModel<Row>>,
    /// id -> row index.
    index: RefCell<HashMap<String, usize>>,
    /// id -> last reported speed, for the total in the sidebar.
    speeds: RefCell<HashMap<String, u64>>,
}

impl List {
    pub fn new(model: Rc<VecModel<Row>>) -> Self {
        Self { model, index: RefCell::new(HashMap::new()), speeds: RefCell::new(HashMap::new()) }
    }

    pub fn model(&self) -> Rc<VecModel<Row>> {
        self.model.clone()
    }

    pub fn reset(&self, items: &[DownloadItem]) {
        let rows: Vec<Row> = items.iter().filter(|i| !i.trashed).map(item_row).collect();
        self.model.set_vec(rows);
        self.reindex();
    }

    pub fn upsert(&self, item: &DownloadItem) {
        if !matches!(item.status, Status::Downloading | Status::Connecting | Status::Retrying) {
            self.speeds.borrow_mut().remove(&item.id);
        }
        if item.trashed {
            return self.remove(&item.id);
        }
        let at = self.index.borrow().get(&item.id).copied();
        match at {
            Some(i) => self.model.set_row_data(i, item_row(item)),
            None => {
                self.model.push(item_row(item));
                self.index.borrow_mut().insert(item.id.clone(), self.model.row_count() - 1);
            }
        }
    }

    pub fn remove(&self, id: &str) {
        self.speeds.borrow_mut().remove(id);
        let at = self.index.borrow().get(id).copied();
        if let Some(i) = at {
            self.model.remove(i);
            self.reindex();
        }
    }

    /// Sum of the speeds of running downloads.
    pub fn total_speed(&self) -> u64 {
        self.speeds.borrow().values().sum()
    }

    pub fn progress(&self, p: &Progress) {
        if p.speed > 0 {
            self.speeds.borrow_mut().insert(p.id.clone(), p.speed);
        } else {
            self.speeds.borrow_mut().remove(&p.id);
        }
        let at = self.index.borrow().get(&p.id).copied();
        let Some(i) = at else { return };
        let Some(mut row) = self.model.row_data(i) else { return };
        let size = p.size;
        row.progress = p.fraction.map(|f| f as f32).unwrap_or_else(|| fraction(p.downloaded, size));
        row.size = size_text(p.downloaded, size).into();
        row.speed = if p.speed > 0 { format!("{}/s", bytes(p.speed)).into() } else { SharedString::new() };
        row.eta = p.eta_secs.map(eta).unwrap_or_default().into();
        row.status = p.detail.clone().unwrap_or_else(|| status_text(p.status).into()).into();
        (row.can_start, row.can_pause) = actions(p.status);
        row.tone = tone(p.status);
        self.model.set_row_data(i, row);
    }

    fn reindex(&self) {
        let mut index = self.index.borrow_mut();
        index.clear();
        for (i, row) in self.model.iter().enumerate() {
            index.insert(row.id.to_string(), i);
        }
    }
}

fn item_row(item: &DownloadItem) -> Row {
    let (can_start, can_pause) = actions(item.status);
    Row {
        id: item.id.as_str().into(),
        name: item.file_name.as_str().into(),
        status: match (&item.status, &item.error) {
            (Status::Failed, Some(e)) => format!("Failed: {e}").into(),
            (s, _) => status_text(*s).into(),
        },
        progress: if item.status == Status::Completed { 1.0 } else { fraction(item.downloaded, item.size) },
        size: size_text(item.downloaded, item.size).into(),
        speed: SharedString::new(),
        eta: SharedString::new(),
        can_start,
        can_pause,
        tone: tone(item.status),
    }
}

pub fn tone(s: Status) -> i32 {
    match s {
        Status::Completed => 1,
        Status::Failed => 2,
        Status::Idle | Status::Paused => 3,
        _ => 0,
    }
}

pub fn actions(s: Status) -> (bool, bool) {
    match s {
        Status::Idle | Status::Paused | Status::Failed => (true, false),
        Status::Queued | Status::Connecting | Status::Downloading | Status::Retrying => (false, true),
        Status::Processing | Status::Completed => (false, false),
    }
}

pub fn status_text(s: Status) -> &'static str {
    match s {
        Status::Idle => "Stopped",
        Status::Queued => "Queued",
        Status::Connecting => "Connecting",
        Status::Downloading => "Downloading",
        Status::Retrying => "Retrying",
        Status::Paused => "Paused",
        Status::Processing => "Processing",
        Status::Completed => "Complete",
        Status::Failed => "Failed",
    }
}

pub fn fraction(done: u64, size: Option<u64>) -> f32 {
    match size {
        Some(s) if s > 0 => (done as f64 / s as f64).clamp(0.0, 1.0) as f32,
        _ => 0.0,
    }
}

pub fn size_text(done: u64, size: Option<u64>) -> String {
    match size {
        Some(s) if done >= s => bytes(s),
        Some(s) => format!("{} / {}", bytes(done), bytes(s)),
        None if done > 0 => bytes(done),
        None => String::new(),
    }
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

pub fn eta(secs: u64) -> String {
    match secs {
        s if s >= 3600 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s if s >= 60 => format!("{}m {}s", s / 60, s % 60),
        s => format!("{s}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(eta(3725), "1h 2m");
        assert_eq!(size_text(5, Some(10)), "5 B / 10 B");
        assert_eq!(fraction(5, Some(10)), 0.5);
    }
}
