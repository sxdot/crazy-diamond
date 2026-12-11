//! The download list model: core items/progress -> Slint rows, with the sidebar's views
//! (all, unfinished, finished, trash, a category, a queue), the search box and the selection.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use prism_core::model::{Category, DownloadItem, Progress, Queue, Status};
use slint::{Model, SharedString, VecModel};

use crate::{Row, SideItem};

pub struct List {
    model: Rc<VecModel<Row>>,
    pub side_status: Rc<VecModel<SideItem>>,
    pub side_categories: Rc<VecModel<SideItem>>,
    pub side_queues: Rc<VecModel<SideItem>>,
    items: RefCell<HashMap<String, DownloadItem>>,
    /// The latest row for every item, shown or not.
    rows: RefCell<HashMap<String, Row>>,
    /// Shown ids, in order, and id -> row index.
    order: RefCell<Vec<String>>,
    index: RefCell<HashMap<String, usize>>,
    /// id -> last reported speed, for the total in the status bar.
    speeds: RefCell<HashMap<String, u64>>,
    view: RefCell<String>,
    search: RefCell<String>,
    selected: RefCell<HashSet<String>>,
    anchor: RefCell<Option<String>>,
    categories: RefCell<Vec<Category>>,
    queues: RefCell<Vec<Queue>>,
}

impl List {
    pub fn new() -> Self {
        Self {
            model: Rc::new(VecModel::default()),
            side_status: Rc::new(VecModel::default()),
            side_categories: Rc::new(VecModel::default()),
            side_queues: Rc::new(VecModel::default()),
            items: RefCell::default(),
            rows: RefCell::default(),
            order: RefCell::default(),
            index: RefCell::default(),
            speeds: RefCell::default(),
            view: RefCell::new("all".into()),
            search: RefCell::default(),
            selected: RefCell::default(),
            anchor: RefCell::default(),
            categories: RefCell::default(),
            queues: RefCell::default(),
        }
    }

    pub fn model(&self) -> Rc<VecModel<Row>> {
        self.model.clone()
    }

    pub fn reset(&self, items: &[DownloadItem]) {
        {
            let mut map = self.items.borrow_mut();
            let mut rows = self.rows.borrow_mut();
            map.clear();
            rows.clear();
            for i in items {
                rows.insert(i.id.clone(), self.item_row(i));
                map.insert(i.id.clone(), i.clone());
            }
        }
        self.rebuild();
    }

    pub fn set_categories(&self, cats: &[Category]) {
        *self.categories.borrow_mut() = cats.to_vec();
        // Category names show in rows.
        let items: Vec<DownloadItem> = self.items.borrow().values().cloned().collect();
        {
            let mut rows = self.rows.borrow_mut();
            for i in &items {
                if let Some(r) = rows.get_mut(&i.id) {
                    r.category = self.category_name(&i.category).into();
                }
            }
        }
        self.rebuild();
    }

    pub fn set_queues(&self, qs: &[Queue]) {
        *self.queues.borrow_mut() = qs.to_vec();
        self.rebuild();
    }

    pub fn categories(&self) -> Vec<Category> {
        self.categories.borrow().clone()
    }

    pub fn item(&self, id: &str) -> Option<DownloadItem> {
        self.items.borrow().get(id).cloned()
    }

    pub fn upsert(&self, item: &DownloadItem) {
        if !matches!(item.status, Status::Downloading | Status::Connecting | Status::Retrying) {
            self.speeds.borrow_mut().remove(&item.id);
        }
        let old = self.items.borrow_mut().insert(item.id.clone(), item.clone());
        let mut row = self.item_row(item);
        // Keep live numbers until the next progress tick replaces them.
        if let Some(prev) = self.rows.borrow().get(&item.id)
            && item.status.is_active()
        {
            row.speed = prev.speed.clone();
            row.eta = prev.eta.clone();
        }
        self.rows.borrow_mut().insert(item.id.clone(), row.clone());
        // Rebuild when the item may move between views; otherwise just refresh its row.
        let moved = old.as_ref().is_none_or(|o| {
            o.trashed != item.trashed
                || o.category != item.category
                || o.queue_id != item.queue_id
                || (o.status == Status::Completed) != (item.status == Status::Completed)
                || o.file_name != item.file_name
        });
        if moved {
            self.rebuild();
        } else {
            self.refresh_row(&item.id, row);
        }
    }

    pub fn remove(&self, id: &str) {
        self.speeds.borrow_mut().remove(id);
        self.items.borrow_mut().remove(id);
        self.rows.borrow_mut().remove(id);
        self.selected.borrow_mut().remove(id);
        self.rebuild();
    }

    /// Sum of the speeds of running downloads.
    pub fn total_speed(&self) -> u64 {
        self.speeds.borrow().values().sum()
    }

    pub fn active_count(&self) -> usize {
        self.items.borrow().values().filter(|i| !i.trashed && i.status.is_active()).count()
    }

    pub fn progress(&self, p: &Progress) {
        if p.speed > 0 {
            self.speeds.borrow_mut().insert(p.id.clone(), p.speed);
        } else {
            self.speeds.borrow_mut().remove(&p.id);
        }
        let Some(mut row) = self.rows.borrow().get(&p.id).cloned() else { return };
        let size = p.size;
        row.progress = p.fraction.map(|f| f as f32).unwrap_or_else(|| fraction(p.downloaded, size));
        row.size = size_text(p.downloaded, size).into();
        row.speed = if p.speed > 0 { format!("{}/s", bytes(p.speed)).into() } else { SharedString::new() };
        row.eta = p.eta_secs.map(eta).unwrap_or_default().into();
        row.status = p.detail.clone().unwrap_or_else(|| status_text(p.status).into()).into();
        (row.can_start, row.can_pause) = actions(p.status);
        row.tone = tone(p.status);
        self.rows.borrow_mut().insert(p.id.clone(), row.clone());
        self.refresh_row(&p.id, row);
    }

    // ----- view, search, selection --------------------------------------------------------

    pub fn view(&self) -> String {
        self.view.borrow().clone()
    }

    pub fn set_view(&self, view: &str) {
        *self.view.borrow_mut() = view.to_string();
        self.selected.borrow_mut().clear();
        *self.anchor.borrow_mut() = None;
        self.rebuild();
    }

    pub fn set_search(&self, text: &str) {
        *self.search.borrow_mut() = text.trim().to_lowercase();
        self.rebuild();
    }

    /// A click on a row: plain selects it alone, `ctrl` toggles it, `shift` selects the range
    /// from the last plainly clicked row.
    pub fn click(&self, id: &str, ctrl: bool, shift: bool) {
        {
            let mut sel = self.selected.borrow_mut();
            let order = self.order.borrow();
            let anchor = self.anchor.borrow().clone();
            if shift && let Some(a) = anchor {
                let (Some(x), Some(y)) =
                    (order.iter().position(|i| *i == a), order.iter().position(|i| i == id))
                else {
                    return;
                };
                if !ctrl {
                    sel.clear();
                }
                for i in &order[x.min(y)..=x.max(y)] {
                    sel.insert(i.clone());
                }
            } else if ctrl {
                if !sel.remove(id) {
                    sel.insert(id.to_string());
                }
                *self.anchor.borrow_mut() = Some(id.to_string());
            } else {
                sel.clear();
                sel.insert(id.to_string());
                *self.anchor.borrow_mut() = Some(id.to_string());
            }
        }
        self.paint_selection();
    }

    /// A right-click: keeps a selection that holds the row, else selects the row alone.
    pub fn context(&self, id: &str) {
        if !self.selected.borrow().contains(id) {
            self.click(id, false, false);
        }
    }

    pub fn select_all(&self) {
        *self.selected.borrow_mut() = self.order.borrow().iter().cloned().collect();
        self.paint_selection();
    }

    /// The selected ids, in list order.
    pub fn selection(&self) -> Vec<String> {
        let sel = self.selected.borrow();
        self.order.borrow().iter().filter(|i| sel.contains(*i)).cloned().collect()
    }

    pub fn selected_items(&self) -> Vec<DownloadItem> {
        let items = self.items.borrow();
        self.selection().iter().filter_map(|i| items.get(i).cloned()).collect()
    }

    fn paint_selection(&self) {
        let sel = self.selected.borrow();
        for (i, mut row) in self.model.iter().enumerate() {
            let want = sel.contains(row.id.as_str());
            if row.selected != want {
                row.selected = want;
                self.model.set_row_data(i, row);
            }
        }
    }

    // ----- building ------------------------------------------------------------------------

    fn shows(&self, item: &DownloadItem) -> bool {
        let view = self.view.borrow();
        let in_view = match view.as_str() {
            "trash" => item.trashed,
            _ if item.trashed => false,
            "all" => true,
            "unfinished" => item.status != Status::Completed,
            "finished" => item.status == Status::Completed,
            v => {
                if let Some(c) = v.strip_prefix("cat:") {
                    item.category == c
                } else if let Some(q) = v.strip_prefix("queue:") {
                    item.queue_id.as_deref() == Some(q)
                } else {
                    true
                }
            }
        };
        let search = self.search.borrow();
        in_view
            && (search.is_empty()
                || item.file_name.to_lowercase().contains(search.as_str())
                || item.url.to_lowercase().contains(search.as_str()))
    }

    fn rebuild(&self) {
        let items = self.items.borrow();
        let mut shown: Vec<&DownloadItem> = items.values().filter(|i| self.shows(i)).collect();
        let in_queue = self.view.borrow().starts_with("queue:");
        if in_queue {
            shown.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
        } else {
            shown.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.id.cmp(&b.id)));
        }
        let mut sel = self.selected.borrow_mut();
        let ids: HashSet<&str> = shown.iter().map(|i| i.id.as_str()).collect();
        sel.retain(|i| ids.contains(i.as_str()));
        let rows = self.rows.borrow();
        let vec: Vec<Row> = shown
            .iter()
            .filter_map(|i| rows.get(&i.id).cloned())
            .map(|mut r| {
                r.selected = sel.contains(r.id.as_str());
                r
            })
            .collect();
        *self.order.borrow_mut() = shown.iter().map(|i| i.id.clone()).collect();
        let mut index = self.index.borrow_mut();
        index.clear();
        for (n, id) in self.order.borrow().iter().enumerate() {
            index.insert(id.clone(), n);
        }
        drop((index, rows, sel));
        self.model.set_vec(vec);
        self.counts(&items);
    }

    fn refresh_row(&self, id: &str, mut row: Row) {
        let at = self.index.borrow().get(id).copied();
        if let Some(i) = at {
            row.selected = self.selected.borrow().contains(id);
            self.model.set_row_data(i, row);
        }
    }

    fn counts(&self, items: &HashMap<String, DownloadItem>) {
        let live: Vec<&DownloadItem> = items.values().filter(|i| !i.trashed).collect();
        let finished = live.iter().filter(|i| i.status == Status::Completed).count();
        let trash = items.len() - live.len();
        let side = |key: &str, label: &str, count: usize| SideItem {
            key: key.into(),
            label: label.into(),
            count: count as i32,
            running: false,
            builtin: true,
            icon: status_icon(key).into(),
        };
        let status = vec![
            side("all", "All downloads", live.len()),
            side("unfinished", "Unfinished", live.len() - finished),
            side("finished", "Finished", finished),
            side("trash", "Trash", trash),
        ];
        set_if_changed(&self.side_status, status);

        let cats: Vec<SideItem> = self
            .categories
            .borrow()
            .iter()
            .map(|c| SideItem {
                key: format!("cat:{}", c.id).into(),
                label: c.name.as_str().into(),
                count: live.iter().filter(|i| i.category == c.id).count() as i32,
                running: false,
                builtin: c.builtin,
                icon: category_icon(&c.icon).into(),
            })
            .collect();
        set_if_changed(&self.side_categories, cats);

        let queues: Vec<SideItem> = self
            .queues
            .borrow()
            .iter()
            .map(|q| SideItem {
                key: format!("queue:{}", q.id).into(),
                label: q.name.as_str().into(),
                count: live
                    .iter()
                    .filter(|i| i.queue_id.as_deref() == Some(q.id.as_str()) && i.status != Status::Completed)
                    .count() as i32,
                running: q.running,
                builtin: q.builtin,
                icon: "\u{f0cb}".into(),
            })
            .collect();
        set_if_changed(&self.side_queues, queues);
    }

    fn category_name(&self, id: &str) -> String {
        self.categories.borrow().iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_default()
    }

    fn item_row(&self, item: &DownloadItem) -> Row {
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
            selected: false,
            done: item.status == Status::Completed,
            trashed: item.trashed,
            in_queue: item.queue_id.is_some(),
            pinned: item.pinned,
            category: self.category_name(&item.category).into(),
            host: host(&item.url).into(),
            archive: crate::extract::kind_of(&item.file_name).is_some(),
        }
    }
}

/// Nerd Font (Font Awesome) glyphs for the sidebar.
fn status_icon(key: &str) -> &'static str {
    match key {
        "unfinished" => "\u{f252}",
        "finished" => "\u{f00c}",
        "trash" => "\u{f1f8}",
        _ => "\u{f019}",
    }
}

fn category_icon(icon: &str) -> &'static str {
    match icon.trim_start_matches("cat-") {
        "video" => "\u{f03d}",
        "music" => "\u{f001}",
        "documents" => "\u{f15c}",
        "compressed" => "\u{f1c6}",
        "programs" => "\u{f2d0}",
        "images" | "pictures" => "\u{f03e}",
        _ => "\u{f15b}",
    }
}

fn set_if_changed(model: &VecModel<SideItem>, new: Vec<SideItem>) {
    let same = model.row_count() == new.len() && model.iter().zip(&new).all(|(a, b)| a == *b);
    if !same {
        model.set_vec(new);
    }
}

pub fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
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
        assert_eq!(host("https://example.com/a.zip"), "example.com");
    }
}
