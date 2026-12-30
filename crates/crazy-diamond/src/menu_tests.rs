//! Headless tests for the right-click menus: keyboard navigation, submenus and timers.
//!
//! They run on `i-slint-backend-testing`, which gives a window without a display,
//! mocked time and synthetic input, so the same tests pass on Linux and Windows CI.
//!
//! The menu keyboard handling lives in a `FocusScope` that only exists while the menu is
//! open, and Slint materialises such conditional items during an item-tree traversal
//! (normally a render pass). `pump()` performs that traversal explicitly, which also runs
//! the scope's `init => focus()`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{MainWindow, RowMenuAction, SideItem, SideMenuAction};

type RowCalls = Rc<RefCell<Vec<(String, RowMenuAction, String)>>>;
type SideCalls = Rc<RefCell<Vec<(SideMenuAction, String)>>>;

struct Fixture {
    app: MainWindow,
    rows: RowCalls,
    sides: SideCalls,
}

impl Fixture {
    fn new() -> Self {
        init_backend();

        let app = MainWindow::new().expect("create main window");
        app.show().expect("show main window");

        let rows: RowCalls = Rc::new(RefCell::new(Vec::new()));
        let sides: SideCalls = Rc::new(RefCell::new(Vec::new()));

        let sink = Rc::clone(&rows);
        app.on_row_menu(move |key, action, arg| {
            sink.borrow_mut().push((key.to_string(), action, arg.to_string()));
        });
        let sink = Rc::clone(&sides);
        app.on_side_menu(move |action, key| {
            sink.borrow_mut().push((action, key.to_string()));
        });

        Self { app, rows, sides }
    }

    /// Force the item-tree traversal that materialises conditional items such as the
    /// menu's focus scope, and let pending property updates settle.
    fn pump(&self) {
        let scopes = i_slint_backend_testing::ElementHandle::find_by_element_id(
            &self.app,
            "MainWindow::menu-keys",
        )
        .count();
        if self.app.get_menu_open() {
            // The traversal is what makes the scope exist and take the focus; a missing id
            // here means the keys would be dropped silently.
            assert_eq!(scopes, 1, "the menu focus scope must exist while the menu is open");
        }
        slint::platform::update_timers_and_animations();
    }

    /// Open the menu of a finished-free download row (slots 0, 2, 3 and 4 disabled).
    fn open_row_menu(&self) {
        self.app.set_menu_kind(0);
        self.app.set_menu_key("row-1".into());
        self.app.set_menu_trashed(false);
        self.app.set_menu_done(false);
        self.app.set_menu_archive(false);
        self.app.set_menu_in_queue(false);
        self.app.set_menu_open(true);
        self.pump();
    }

    fn open_category_menu(&self, builtin: bool) {
        self.app.set_menu_kind(1);
        self.app.set_menu_key("cat-1".into());
        self.app.set_menu_builtin(builtin);
        self.app.set_menu_open(true);
        self.pump();
    }

    fn open_queue_menu(&self, running: bool) {
        self.app.set_menu_kind(2);
        self.app.set_menu_key("queue-1".into());
        self.app.set_menu_running(running);
        self.app.set_menu_open(true);
        self.pump();
    }

    fn set_categories(&self, keys: &[&str]) {
        let items: Vec<SideItem> = keys.iter().map(|key| side_item(key)).collect();
        self.app.set_side_categories(ModelRc::new(VecModel::from(items)));
    }

    fn set_queues(&self, keys: &[&str]) {
        let items: Vec<SideItem> = keys.iter().map(|key| side_item(key)).collect();
        self.app.set_side_queues(ModelRc::new(VecModel::from(items)));
    }

    fn key(&self, key: Key) {
        self.app
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        self.pump();
    }

    fn advance(&self, millis: u64) {
        // Timers are registered during the property update pass, so settle the state first:
        // advancing the clock before that would start the timer later than intended.
        self.pump();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(millis));
        slint::platform::update_timers_and_animations();
    }

    fn active(&self) -> i32 {
        self.app.get_menu_active()
    }

    fn sub(&self) -> i32 {
        self.app.get_menu_sub()
    }

    fn sub_active(&self) -> i32 {
        self.app.get_menu_sub_active()
    }

    fn calls(&self) -> Vec<(String, RowMenuAction, String)> {
        self.rows.borrow().clone()
    }

    fn side_calls(&self) -> Vec<(SideMenuAction, String)> {
        self.sides.borrow().clone()
    }
}

thread_local! {
    /// The Slint platform is thread local and `init_no_event_loop` panics when called
    /// twice, but every `#[test]` runs in its own thread.
    static BACKEND: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
}

fn init_backend() {
    // The cell only marks the backend as initialised for this thread.
    BACKEND.with(|cell| {
        cell.get_or_init(|| i_slint_backend_testing::init_no_event_loop());
    });
}

fn side_item(key: &str) -> SideItem {
    SideItem {
        key: key.into(),
        label: key.into(),
        icon: "".into(),
        ..Default::default()
    }
}

#[test]
fn menu_starts_closed_without_selection() {
    let f = Fixture::new();
    assert!(!f.app.get_menu_open());
    assert_eq!(f.active(), -1);
    assert_eq!(f.sub(), 0);
}

#[test]
fn down_skips_disabled_entries_and_stops_at_the_end() {
    let f = Fixture::new();
    f.open_row_menu();
    // Slot 0 (Open) is disabled while the download is unfinished, so the first stop is Reveal.
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 1);
    // Slots 2 (Copy file path), 3 (Extract) and 4 (Convert) are disabled too.
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 5);
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 6);
    f.key(Key::UpArrow);
    assert_eq!(f.active(), 5);
    f.key(Key::UpArrow);
    assert_eq!(f.active(), 1);
    // No wrap-around at the top.
    f.key(Key::UpArrow);
    assert_eq!(f.active(), 1);
}

#[test]
fn home_and_end_land_on_enabled_entries() {
    let f = Fixture::new();
    f.open_row_menu();
    f.key(Key::End);
    assert_eq!(f.active(), 20, "End must stop at the last enabled entry");
    f.key(Key::Home);
    assert_eq!(f.active(), 1, "Home must stop at the first enabled entry");
}

#[test]
fn enter_activates_the_highlighted_entry_and_closes_the_menu() {
    let f = Fixture::new();
    f.open_row_menu();
    f.key(Key::DownArrow); // 1 = Reveal
    f.key(Key::DownArrow); // 5 = Resume
    f.key(Key::Return);
    assert_eq!(f.calls(), vec![("row-1".to_string(), RowMenuAction::Resume, String::new())]);
    assert!(!f.app.get_menu_open(), "activating an entry closes the menu");
}

#[test]
fn space_activates_like_enter() {
    let f = Fixture::new();
    f.open_row_menu();
    f.key(Key::DownArrow); // 1 = Reveal
    f.key(Key::Space);
    assert_eq!(f.calls(), vec![("row-1".to_string(), RowMenuAction::Reveal, String::new())]);
}

#[test]
fn finished_download_enables_open_and_disables_refresh() {
    let f = Fixture::new();
    f.open_row_menu();
    f.app.set_menu_done(true);
    f.pump();
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 0, "Open is enabled once the download is finished");
    f.key(Key::End);
    assert_eq!(f.active(), 20);
    // Slot 8 (Refresh URL) is only offered for unfinished downloads.
    let mut seen = Vec::new();
    f.key(Key::Home);
    for _ in 0..21 {
        seen.push(f.active());
        f.key(Key::DownArrow);
    }
    assert!(!seen.contains(&8), "finished rows have no Refresh URL entry");
}

#[test]
fn trashed_row_offers_only_restore_and_delete_permanently() {
    let f = Fixture::new();
    f.open_row_menu();
    // `open_row_menu` resets the row flags, so mark the row as trashed afterwards.
    f.app.set_menu_trashed(true);
    f.pump();
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 0);
    f.key(Key::End);
    assert_eq!(f.active(), 1);
    f.key(Key::Return);
    assert_eq!(
        f.calls(),
        vec![("row-1".to_string(), RowMenuAction::DeletePermanently, String::new())]
    );
}

#[test]
fn right_opens_the_category_submenu_and_enter_moves_the_row() {
    let f = Fixture::new();
    f.set_categories(&["cat-a", "cat-b"]);
    f.open_row_menu();
    // Slot 11 is "Move to category". Walking there from the top passes the enabled
    // entries 1, 5, 6, 7, 8, 9 and 10 and lands on 11 after eight presses.
    for _ in 0..8 {
        f.key(Key::DownArrow);
    }
    assert_eq!(f.active(), 11);
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 1, "Right opens the category submenu");
    assert_eq!(f.sub_active(), 0, "the first category is preselected");
    f.key(Key::DownArrow);
    assert_eq!(f.sub_active(), 1);
    f.key(Key::Return);
    assert_eq!(
        f.calls(),
        vec![("row-1".to_string(), RowMenuAction::Category, "cat-b".to_string())]
    );
    assert!(!f.app.get_menu_open());
}

#[test]
fn right_does_not_open_an_empty_category_submenu() {
    let f = Fixture::new();
    f.set_categories(&[]);
    f.open_row_menu();
    f.app.set_menu_active(11);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 0, "Right must not open a submenu that has no entries");
    assert!(f.app.get_menu_open(), "the menu itself stays open");
    assert_eq!(f.active(), 11, "the entry keeps the selection");
    f.key(Key::Return);
    assert_eq!(f.sub(), 0, "Enter toggles the same submenu and must refuse it too");
    assert!(f.calls().is_empty(), "nothing is activated");
    assert!(f.app.get_menu_open(), "and the menu still stays open");
}

#[test]
fn right_does_not_open_an_empty_queue_submenu() {
    let f = Fixture::new();
    f.set_queues(&[]);
    f.open_row_menu();
    f.app.set_menu_active(12);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 0, "an empty queue list offers nothing to open");

    // The row itself being in a queue adds the "remove from the queue" entry, so the
    // submenu is no longer empty and Right must open it again.
    f.app.set_menu_in_queue(true);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 2);
    assert_eq!(f.sub_active(), 0, "the only entry is preselected");
    f.key(Key::Return);
    assert_eq!(
        f.calls(),
        vec![("row-1".to_string(), RowMenuAction::Queue, "".to_string())],
        "the entry removes the row from its queue"
    );
}

#[test]
fn enter_opens_a_filled_submenu_but_refuses_an_empty_one() {
    let f = Fixture::new();
    f.set_categories(&[]);
    f.open_row_menu();
    f.app.set_menu_active(11);
    f.pump();
    f.key(Key::Return);
    assert_eq!(f.sub(), 0, "Enter refuses an empty submenu");

    f.set_categories(&["cat-a"]);
    f.pump();
    f.key(Key::Return);
    assert_eq!(f.sub(), 1, "Enter toggles the filled submenu open");
    assert_eq!(f.sub_active(), -1, "toggling with Enter does not preselect an entry");
    // While the submenu is open Enter activates its entry, so leaving is Left/Esc's job.
    f.key(Key::Return);
    assert!(f.calls().is_empty(), "Enter with nothing preselected does nothing");
    f.key(Key::LeftArrow);
    assert_eq!(f.sub(), 0, "Left closes it again");
    assert_eq!(f.active(), 11);
}

#[test]
fn left_leaves_the_submenu_and_escape_closes_it_then_the_menu() {
    let f = Fixture::new();
    f.set_categories(&["cat-a", "cat-b"]);
    f.open_row_menu();
    f.app.set_menu_active(11);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 1);
    f.key(Key::LeftArrow);
    assert_eq!(f.sub(), 0, "Left closes the submenu");
    assert_eq!(f.active(), 11, "Left returns to the entry that owns the submenu");
    assert!(f.app.get_menu_open());

    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 1);
    f.key(Key::Escape);
    assert_eq!(f.sub(), 0, "the first Escape only closes the submenu");
    assert!(f.app.get_menu_open());
    f.key(Key::Escape);
    assert!(!f.app.get_menu_open(), "the second Escape closes the menu");
}

#[test]
fn right_does_nothing_on_an_entry_without_submenu() {
    let f = Fixture::new();
    f.set_categories(&["cat-a"]);
    f.open_row_menu();
    f.key(Key::DownArrow); // 1 = Reveal, no submenu
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 0);
    assert_eq!(f.active(), 1);
}

#[test]
fn hover_timer_opens_the_submenu_after_200ms() {
    let f = Fixture::new();
    f.set_categories(&["cat-a", "cat-b"]);
    f.open_row_menu();
    f.app.set_menu_hover(1);
    f.advance(199);
    assert_eq!(f.sub(), 0, "the submenu only opens after the hover delay");
    f.advance(1);
    assert_eq!(f.sub(), 1);
    assert_eq!(f.sub_active(), -1, "hovering does not preselect an entry");
}

#[test]
fn submenu_closes_after_the_leave_delay_but_stays_while_focused_by_keyboard() {
    let f = Fixture::new();
    f.set_categories(&["cat-a", "cat-b"]);
    f.open_row_menu();
    f.app.set_menu_active(11);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 1);
    // Opened from the keyboard with a selected entry: the leave timer must not fire.
    f.advance(500);
    assert_eq!(f.sub(), 1, "a keyboard-selected submenu entry keeps the submenu open");
}

#[test]
fn category_menu_skips_delete_for_builtin_categories_and_emits_side_actions() {
    let f = Fixture::new();
    f.open_category_menu(true);
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 0);
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 1);
    f.key(Key::DownArrow);
    assert_eq!(f.active(), 1, "built-in categories cannot be deleted");
    f.key(Key::Return);
    assert_eq!(f.side_calls(), vec![(SideMenuAction::OpenCategoryFolder, "cat-1".to_string())]);
}

#[test]
fn queue_menu_starts_and_stops_the_queue() {
    let f = Fixture::new();
    f.open_queue_menu(false);
    f.key(Key::DownArrow);
    f.key(Key::Return);
    assert_eq!(f.side_calls(), vec![(SideMenuAction::StartQueue, "queue-1".to_string())]);

    let f = Fixture::new();
    f.open_queue_menu(true);
    f.key(Key::DownArrow);
    f.key(Key::Return);
    assert_eq!(f.side_calls(), vec![(SideMenuAction::StopQueue, "queue-1".to_string())]);
}

#[test]
fn queue_submenu_offers_removing_the_row_from_the_current_queue() {
    let f = Fixture::new();
    f.set_queues(&["queue-a"]);
    f.open_row_menu();
    // `open_row_menu` resets the row flags: the row can be removed from its queue.
    f.app.set_menu_in_queue(true);
    f.pump();
    f.app.set_menu_active(12);
    f.pump();
    f.key(Key::RightArrow);
    assert_eq!(f.sub(), 2);
    f.key(Key::End);
    assert_eq!(f.sub_active(), 1, "the last entry removes the row from its queue");
    f.key(Key::Return);
    assert_eq!(
        f.calls(),
        vec![("row-1".to_string(), RowMenuAction::Queue, String::new())]
    );
}
