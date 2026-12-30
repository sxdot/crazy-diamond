//! The download list model: core items/progress -> Slint rows, with the sidebar's views
//! (all, unfinished, finished, trash, a category, a queue), the search box and the selection.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use prism_core::model::{Category, DownloadItem, Progress, Queue, Status};
use slint::{Model, SharedString, VecModel};

use crate::i18n;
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
    /// id -> the raw status and detail of the last progress tick, so a language change can
    /// re-render an active row's status without waiting for the next tick.
    live: RefCell<HashMap<String, (Status, Option<String>)>>,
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
            live: RefCell::default(),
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
            self.live.borrow_mut().clear();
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

    /// The language changed: re-derive the text of every row and of the sidebar from the items
    /// kept here, then rebuild. The view, the search text and the selection stay as they are.
    /// Every live number and text of a running row survives until its next progress tick replaces
    /// them, so a language change moves nothing but the words.
    pub fn relocalize(&self) {
        {
            let items = self.items.borrow();
            let live = self.live.borrow();
            let mut rows = self.rows.borrow_mut();
            for (id, item) in items.iter() {
                let mut row = self.item_row(item);
                if item.status.is_active() {
                    if let Some(prev) = rows.get(id) {
                        // The stored item only knows its last saved byte count: the bar, the size
                        // text and the detail line come from the last progress tick.
                        row.progress = prev.progress;
                        row.size = prev.size.clone();
                        row.speed = prev.speed.clone();
                        row.eta = prev.eta.clone();
                    }
                    if let Some((status, detail)) = live.get(id) {
                        // `detail` is the engine's own text (for example "Fetching metadata") and
                        // stays as it is; a bare status is re-derived in the new language.
                        row.status =
                            detail.clone().unwrap_or_else(|| status_text(*status)).into();
                    }
                }
                rows.insert(id.clone(), row);
            }
        }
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
            self.live.borrow_mut().remove(&item.id);
        } else {
            let stale = self
                .live
                .borrow()
                .get(&item.id)
                .is_some_and(|(status, _)| *status != item.status);
            if stale {
                self.live.borrow_mut().remove(&item.id);
            }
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
        self.live.borrow_mut().remove(id);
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
        self.live.borrow_mut().insert(p.id.clone(), (p.status, p.detail.clone()));
        let size = p.size;
        row.progress = p.fraction.map(|f| f as f32).unwrap_or_else(|| fraction(p.downloaded, size));
        row.size = size_text(p.downloaded, size).into();
        row.speed = if p.speed > 0 { format!("{}/s", bytes(p.speed)).into() } else { SharedString::new() };
        row.eta = p.eta_secs.map(eta).unwrap_or_default().into();
        row.status = p.detail.clone().unwrap_or_else(|| status_text(p.status)).into();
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
        let side = |key: &str, label: String, count: usize| SideItem {
            key: key.into(),
            label: label.into(),
            count: count as i32,
            running: false,
            builtin: true,
            icon: status_icon(key).into(),
        };
        let status = vec![
            side("all", i18n::t("All downloads"), live.len()),
            side("unfinished", i18n::t("Unfinished"), live.len() - finished),
            side("finished", i18n::t("Finished"), finished),
            side("trash", i18n::t("Trash"), trash),
        ];
        set_if_changed(&self.side_status, status);

        let cats: Vec<SideItem> = self
            .categories
            .borrow()
            .iter()
            .map(|c| SideItem {
                key: format!("cat:{}", c.id).into(),
                label: category_display_name(c).into(),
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
                label: queue_display_name(q).into(),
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
        self.categories.borrow().iter().find(|c| c.id == id).map(category_display_name).unwrap_or_default()
    }

    fn item_row(&self, item: &DownloadItem) -> Row {
        let (can_start, can_pause) = actions(item.status);
        Row {
            id: item.id.as_str().into(),
            name: item.file_name.as_str().into(),
            status: match (&item.status, &item.error) {
                (Status::Failed, Some(e)) => i18n::t_with("Failed: {e}", &[("e", e.clone())]).into(),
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

pub fn status_text(s: Status) -> String {
    match s {
        Status::Idle => i18n::t("Stopped"),
        Status::Queued => i18n::t("Queued"),
        Status::Connecting => i18n::t("Connecting"),
        Status::Downloading => i18n::t("Downloading"),
        Status::Retrying => i18n::t("Retrying"),
        Status::Paused => i18n::t("Paused"),
        Status::Processing => i18n::t("Processing"),
        Status::Completed => i18n::t("Complete"),
        Status::Failed => i18n::t("Failed"),
    }
}

/// A category's name as the sidebar and the rows show it. A built-in category is translated only
/// while it still carries the canonical name (the id and the stored name have to agree); once the
/// user renames it, or when this version does not know the id, the stored name is shown as it is.
/// An empty name stays empty: it is never used as a translation key.
pub fn category_display_name(c: &Category) -> String {
    if !c.builtin {
        return c.name.clone();
    }
    match (c.id.as_str(), c.name.as_str()) {
        ("video", "Video") => i18n::t("Video"),
        ("music", "Music") => i18n::t("Music"),
        ("documents", "Documents") => i18n::t("Documents"),
        ("programs", "Programs") => i18n::t("Programs"),
        ("compressed", "Compressed") => i18n::t("Compressed"),
        ("images", "Images") => i18n::t("Images"),
        ("other", "Other") => i18n::t("Other"),
        _ => c.name.clone(),
    }
}

/// A queue's name as the sidebar and the Queues page show it: the built-in one is translated only
/// while it still carries the canonical name; a queue the user renamed, or one under an id this
/// version does not know, is shown as stored.
pub fn queue_display_name(q: &Queue) -> String {
    if !q.builtin {
        return q.name.clone();
    }
    match (q.id.as_str(), q.name.as_str()) {
        ("main", "Main queue") => i18n::t("Main queue"),
        _ => q.name.clone(),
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

    /// Three rows in list order a, b, c (default view sorts by `added_at` descending).
    fn three_items() -> [DownloadItem; 3] {
        [
            DownloadItem {
                id: "a".into(),
                url: "https://example.com/a.mp4".into(),
                file_name: "a.mp4".into(),
                added_at: 30,
                ..DownloadItem::default()
            },
            DownloadItem {
                id: "b".into(),
                url: "https://example.com/b.mp4".into(),
                file_name: "b.mp4".into(),
                added_at: 20,
                ..DownloadItem::default()
            },
            DownloadItem {
                id: "c".into(),
                url: "https://example.com/c.mp4".into(),
                file_name: "c.mp4".into(),
                added_at: 10,
                ..DownloadItem::default()
            },
        ]
    }

    /// `(row.id, row.selected)` for every visible row, in list order.
    fn selected_flags(list: &List) -> Vec<(String, bool)> {
        (0..list.model().row_count())
            .map(|i| {
                let row = list.model().row_data(i).unwrap();
                (row.id.as_str().to_string(), row.selected)
            })
            .collect()
    }

    #[test]
    fn formats() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(eta(3725), "1h 2m");
        assert_eq!(size_text(5, Some(10)), "5 B / 10 B");
        assert_eq!(fraction(5, Some(10)), 0.5);
        assert_eq!(host("https://example.com/a.zip"), "example.com");
    }

    #[test]
    fn context_selects_an_unselected_row_alone() {
        let list = List::new();
        list.reset(&three_items());
        list.click("a", false, false);
        list.context("b");
        assert_eq!(list.selection(), ["b"]);
        assert_eq!(
            selected_flags(&list),
            [("a".to_string(), false), ("b".to_string(), true), ("c".to_string(), false)]
        );
    }

    #[test]
    fn context_keeps_a_selection_that_holds_the_row() {
        let list = List::new();
        list.reset(&three_items());
        list.click("a", false, false);
        list.click("b", true, false);
        assert_eq!(list.selection(), ["a", "b"]);
        list.context("a");
        assert_eq!(list.selection(), ["a", "b"]);
        assert_eq!(
            selected_flags(&list),
            [("a".to_string(), true), ("b".to_string(), true), ("c".to_string(), false)]
        );
    }

    #[test]
    fn context_replaces_a_selection_that_does_not_hold_the_row() {
        let list = List::new();
        list.reset(&three_items());
        list.click("a", false, false);
        list.click("b", true, false);
        list.context("c");
        assert_eq!(list.selection(), ["c"]);
        assert_eq!(
            selected_flags(&list),
            [("a".to_string(), false), ("b".to_string(), false), ("c".to_string(), true)]
        );
    }

    #[test]
    fn context_on_a_single_selected_row_is_a_no_op() {
        let list = List::new();
        list.reset(&three_items());
        list.click("b", false, false);
        list.context("b");
        assert_eq!(list.selection(), ["b"]);
        assert_eq!(
            selected_flags(&list),
            [("a".to_string(), false), ("b".to_string(), true), ("c".to_string(), false)]
        );
    }

    /// A built-in name is translated only while it is still the canonical one: a rename is the
    /// user's and shows as stored, and a stored name is never used as a translation key.
    #[test]
    fn builtin_names_translate_only_until_renamed() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        let video = Category {
            id: "video".into(),
            name: "Video".into(),
            icon: "cat-video".into(),
            builtin: true,
            ..Category::default()
        };
        let main = Queue { id: "main".into(), name: "Main queue".into(), builtin: true, ..Queue::default() };
        // 1. The canonical built-ins are translated.
        assert_eq!(category_display_name(&video), "Видео");
        assert_eq!(queue_display_name(&main), "Основная очередь");
        // 2. A renamed built-in shows the name the user gave it, under the same id.
        let renamed = Category { name: "Movies".into(), ..video.clone() };
        assert_eq!(category_display_name(&renamed), "Movies");
        let renamed_queue = Queue { name: "Night".into(), ..main.clone() };
        assert_eq!(queue_display_name(&renamed_queue), "Night");
        // 3. An id this version does not know shows the stored name, not a translation key.
        let future = Category { id: "future".into(), ..video.clone() };
        assert_eq!(category_display_name(&future), "Video");
        let future_queue = Queue { id: "future".into(), ..main.clone() };
        assert_eq!(queue_display_name(&future_queue), "Main queue");
        // 4. A user item is never translated, even under the canonical name.
        let custom = Category { id: "x".into(), builtin: false, ..video.clone() };
        assert_eq!(category_display_name(&custom), "Video");
        let custom_queue = Queue { id: "u".into(), builtin: false, ..main.clone() };
        assert_eq!(queue_display_name(&custom_queue), "Main queue");
        // An empty stored name stays empty; it is never passed to `t`.
        let unnamed = Category { name: String::new(), ..video.clone() };
        assert_eq!(category_display_name(&unnamed), "");

        crate::i18n::apply("en");
        assert_eq!(category_display_name(&video), "Video");
        assert_eq!(queue_display_name(&main), "Main queue");
        assert_eq!(category_display_name(&renamed), "Movies");
    }

    /// A language change re-derives every shown string from the items kept in the list: the rows,
    /// the sidebar labels, and nothing else — the live values of a running row stay put, and the
    /// view, the search and the selection survive.
    #[test]
    fn relocalize_refreshes_rows_and_the_sidebar_in_place() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("en");
        let list = List::new();
        let category = Category {
            id: "video".into(),
            name: "Video".into(),
            icon: "cat-video".into(),
            builtin: true,
            ..Category::default()
        };
        let queue = Queue { id: "main".into(), name: "Main queue".into(), builtin: true, ..Queue::default() };
        list.set_categories(&[category]);
        list.set_queues(&[queue]);
        let running = DownloadItem {
            id: "a".into(),
            url: "https://example.com/a.mp4".into(),
            file_name: "a.mp4".into(),
            category: "video".into(),
            queue_id: Some("main".into()),
            status: Status::Downloading,
            added_at: 20,
            ..DownloadItem::default()
        };
        let finished = DownloadItem {
            id: "b".into(),
            url: "https://example.com/aa.mp4".into(),
            file_name: "aa.mp4".into(),
            category: "video".into(),
            queue_id: Some("main".into()),
            status: Status::Completed,
            added_at: 10,
            ..DownloadItem::default()
        };
        // In the view, but not in the search.
        let other = DownloadItem {
            id: "c".into(),
            url: "https://example.com/song.mp3".into(),
            file_name: "song.mp3".into(),
            category: "video".into(),
            status: Status::Completed,
            added_at: 5,
            ..DownloadItem::default()
        };
        list.reset(&[running, finished, other]);
        // A live tick, as the core sends them while a download runs.
        list.progress(&Progress {
            id: "a".into(),
            status: Status::Downloading,
            downloaded: 1024,
            size: Some(4096),
            speed: 2048,
            eta_secs: Some(30),
            ..Progress::default()
        });
        list.set_view("cat:video");
        list.click("a", false, false);
        list.set_search("a.mp4");
        assert_eq!(list.model().row_count(), 2, "the search hides the third item");
        assert_eq!(list.model().row_data(0).unwrap().status.as_str(), "Downloading");
        assert_eq!(list.model().row_data(0).unwrap().category.as_str(), "Video");

        crate::i18n::apply("ru");
        list.relocalize();
        assert_eq!(list.model().row_count(), 2, "relocalize must not duplicate rows or drop the search");
        assert_eq!(list.view(), "cat:video", "the view survives the language change");
        assert_eq!(list.selection(), ["a"], "the selection survives the language change");
        let row = list.model().row_data(0).unwrap();
        assert_eq!(row.name.as_str(), "a.mp4");
        assert_eq!(row.category.as_str(), "Видео");
        assert_eq!(row.progress, 0.25, "a running row keeps its live progress");
        assert_eq!(row.size.as_str(), "1.0 KB / 4.0 KB", "a running row keeps its live size text");
        assert_eq!(row.speed.as_str(), "2.0 KB/s", "a running row keeps its live speed");
        assert_eq!(row.eta.as_str(), "30s", "a running row keeps its live ETA");
        assert_eq!(row.status.as_str(), "Скачивание", "a running row's bare status is translated");
        assert!(row.selected, "the selection survives the language change");
        // A row that is not running is re-derived from its item, status label included.
        assert_eq!(list.model().row_data(1).unwrap().status.as_str(), "Готово");
        assert_eq!(list.side_status.row_data(0).unwrap().label.as_str(), "Все скачивания");
        assert_eq!(list.side_status.row_data(3).unwrap().label.as_str(), "Корзина");
        assert_eq!(list.side_categories.row_data(0).unwrap().label.as_str(), "Видео");
        assert_eq!(list.side_queues.row_data(0).unwrap().label.as_str(), "Основная очередь");

        // Back to English: the same rows, in English again.
        crate::i18n::apply("en");
        list.relocalize();
        assert_eq!(list.model().row_count(), 2);
        assert_eq!(list.model().row_data(0).unwrap().category.as_str(), "Video");
        assert_eq!(list.model().row_data(1).unwrap().status.as_str(), "Complete");
        assert_eq!(list.side_status.row_data(0).unwrap().label.as_str(), "All downloads");
        assert_eq!(list.side_categories.row_data(0).unwrap().label.as_str(), "Video");
        assert_eq!(list.side_queues.row_data(0).unwrap().label.as_str(), "Main queue");
    }

    /// An active row re-rendered after a language change uses the raw status of its last tick, not
    /// the old rendered string; an engine detail of that tick survives as it is.
    #[test]
    fn active_row_relocalizes_status_and_keeps_raw_detail() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        let list = List::new();
        let running = DownloadItem {
            id: "a".into(),
            url: "https://example.com/a.mp4".into(),
            file_name: "a.mp4".into(),
            status: Status::Downloading,
            ..DownloadItem::default()
        };
        list.reset(&[running]);
        list.progress(&Progress {
            id: "a".into(),
            status: Status::Downloading,
            detail: None,
            ..Progress::default()
        });
        list.relocalize();
        assert_eq!(list.model().row_data(0).unwrap().status.as_str(), "Скачивание");

        crate::i18n::apply("en");
        list.relocalize();
        assert_eq!(list.model().row_data(0).unwrap().status.as_str(), "Downloading");

        list.progress(&Progress {
            id: "a".into(),
            status: Status::Downloading,
            detail: Some("Fetching metadata".into()),
            ..Progress::default()
        });
        crate::i18n::apply("ru");
        list.relocalize();
        assert_eq!(
            list.model().row_data(0).unwrap().status.as_str(),
            "Fetching metadata",
            "the engine's detail is data and stays as it is"
        );
        crate::i18n::apply("en");
    }

    /// The status labels follow the language.
    #[test]
    fn status_labels_follow_current_language() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert_eq!(status_text(Status::Downloading), "Скачивание");
        assert_eq!(status_text(Status::Completed), "Готово");
        crate::i18n::apply("en");
        assert_eq!(status_text(Status::Downloading), "Downloading");
        assert_eq!(status_text(Status::Completed), "Complete");
    }

    // ----- the views, the search and what a hidden row keeps --------------------------------

    /// A row with just enough set for the filters: `id`, age and status.
    fn row_item(id: &str, added_at: i64, status: Status) -> DownloadItem {
        DownloadItem {
            id: id.into(),
            url: format!("https://example.com/{id}.mp4"),
            file_name: format!("{id}.mp4"),
            added_at,
            status,
            ..DownloadItem::default()
        }
    }

    /// The ids of the visible rows, in list order.
    fn visible_ids(list: &List) -> Vec<String> {
        (0..list.model().row_count())
            .map(|i| list.model().row_data(i).unwrap().id.as_str().to_string())
            .collect()
    }

    /// Each built-in view shows its own set, and the trash never leaks into the others.
    #[test]
    fn views_filter_rows_by_status_and_trash() {
        let list = List::new();
        let mut trashed = row_item("d", 40, Status::Completed);
        trashed.trashed = true;
        list.reset(&[
            row_item("a", 40, Status::Completed),
            row_item("b", 30, Status::Downloading),
            row_item("c", 20, Status::Idle),
            trashed,
        ]);
        assert_eq!(
            visible_ids(&list),
            ["a", "b", "c"],
            "the default view holds everything but the trash"
        );

        list.set_view("unfinished");
        assert_eq!(visible_ids(&list), ["b", "c"], "a completed row is not unfinished");

        list.set_view("finished");
        assert_eq!(visible_ids(&list), ["a"]);

        list.set_view("trash");
        assert_eq!(visible_ids(&list), ["d"], "the trash view shows the trashed rows only");

        list.set_view("all");
        assert_eq!(visible_ids(&list), ["a", "b", "c"], "trashed rows never come back");
    }

    /// The category and queue views compare ids; a row without a queue joins none.
    #[test]
    fn category_and_queue_views_match_by_id() {
        let list = List::new();
        let mut queued = row_item("a", 30, Status::Downloading);
        queued.category = "video".into();
        queued.queue_id = Some("q1".into());
        let mut other = row_item("b", 20, Status::Idle);
        other.category = "music".into();
        other.queue_id = Some("q2".into());
        let mut loose = row_item("c", 10, Status::Idle);
        loose.category = "video".into();
        list.reset(&[queued, other, loose]);

        list.set_view("cat:video");
        assert_eq!(visible_ids(&list), ["a", "c"], "the category view matches the id");

        list.set_view("queue:q1");
        assert_eq!(visible_ids(&list), ["a"], "only the rows of that queue show up");
    }

    /// The search looks at the file name and the URL, after trimming and folding case.
    #[test]
    fn search_matches_name_and_url_case_insensitively() {
        let list = List::new();
        let mut by_url = row_item("b", 20, Status::Idle);
        by_url.url = "https://Mirror.example/SPECIAL-file.bin".into();
        by_url.file_name = "something.else".into();
        list.reset(&[row_item("a", 30, Status::Idle), by_url, row_item("c", 10, Status::Idle)]);

        list.set_search("  A.MP4  ");
        assert_eq!(visible_ids(&list), ["a"], "the query is trimmed and folded before matching");

        list.set_search("special");
        assert_eq!(visible_ids(&list), ["b"], "the URL is searched as well");

        list.set_search("nope");
        assert!(visible_ids(&list).is_empty(), "no match hides every row");
    }

    /// The search narrows the current view instead of replacing it.
    #[test]
    fn search_narrows_the_current_view() {
        let list = List::new();
        let mut video = row_item("a", 30, Status::Idle);
        video.category = "video".into();
        video.file_name = "report.mp4".into();
        let mut music = row_item("b", 20, Status::Idle);
        music.category = "music".into();
        music.file_name = "report.mp3".into();
        list.reset(&[video, music]);

        list.set_view("cat:video");
        list.set_search("report");
        assert_eq!(visible_ids(&list), ["a"], "the other category stays out of the result");

        list.set_view("trash");
        assert!(visible_ids(&list).is_empty(), "the search still applies inside the trash");
    }

    /// A queue orders by its own `position`; equal positions fall back to the id.
    #[test]
    fn queue_view_sorts_by_position_and_ties_by_id() {
        let list = List::new();
        let mut z = row_item("z", 10, Status::Queued);
        z.queue_id = Some("q1".into());
        z.position = 3;
        let mut y = row_item("y", 40, Status::Queued);
        y.queue_id = Some("q1".into());
        y.position = 2;
        let mut x = row_item("x", 30, Status::Queued);
        x.queue_id = Some("q1".into());
        x.position = 2;
        let mut b = row_item("b", 20, Status::Queued);
        b.queue_id = Some("q1".into());
        b.position = 1;
        list.reset(&[z, y, x, b]);

        assert_eq!(visible_ids(&list), ["y", "x", "b", "z"], "other views order by age");

        list.set_view("queue:q1");
        assert_eq!(
            visible_ids(&list),
            ["b", "x", "y", "z"],
            "the queue orders by position, then by id"
        );
    }

    /// Progress that arrives while a row is hidden is kept, and the speed total sees it too.
    #[test]
    fn progress_of_a_hidden_row_reaches_it_when_it_comes_back() {
        let list = List::new();
        let mut hidden = row_item("a", 30, Status::Downloading);
        hidden.file_name = "hidden.mp4".into();
        let mut shown = row_item("b", 20, Status::Downloading);
        shown.file_name = "visible.mp4".into();
        list.reset(&[hidden, shown]);

        list.set_search("visible");
        assert_eq!(visible_ids(&list), ["b"], "the search hides the running row");

        list.progress(&Progress {
            id: "a".into(),
            status: Status::Downloading,
            downloaded: 500,
            size: Some(1000),
            speed: 1024,
            ..Progress::default()
        });
        list.progress(&Progress {
            id: "b".into(),
            status: Status::Downloading,
            downloaded: 1,
            size: Some(2),
            speed: 512,
            ..Progress::default()
        });
        assert_eq!(list.total_speed(), 1536, "the total adds the hidden download as well");

        list.set_search("");
        let row = list.model().row_data(0).unwrap();
        assert_eq!(row.id.as_str(), "a", "the newest row comes first again");
        assert_eq!(row.progress, 0.5, "the progress that arrived while hidden is kept");
        assert_eq!(row.size.as_str(), "500 B / 1000 B");
        assert_eq!(row.speed.as_str(), "1.0 KB/s");
    }
}
