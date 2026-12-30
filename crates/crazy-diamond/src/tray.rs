//! Tray icon. Linux: a StatusNotifierItem over D-Bus (shown natively by KDE Plasma and most
//! panels). Windows: a notification-area icon. Both offer the same menu.

use crate::app::app;
use crate::i18n;

fn on_ui(f: impl FnOnce() + Send + 'static) {
    let _ = slint::invoke_from_event_loop(f);
}

fn quit() {
    on_ui(|| {
        let _ = slint::quit_event_loop();
    });
}

/// The menu's four labels, in the current language: show, resume all, pause all, quit.
fn menu_labels() -> [String; 4] {
    [i18n::t("Show Crazy Diamond"), i18n::t("Resume all"), i18n::t("Pause all"), i18n::t("Quit")]
}

pub fn spawn() {
    if app().core.settings().general.hide_tray_icon {
        return;
    }
    platform::spawn();
}

/// The language changed: re-read the menu. A tray that was never spawned (hidden, or a session
/// without one) has nothing to refresh.
pub fn reload() {
    platform::reload();
}

#[cfg(target_os = "linux")]
mod platform {
    use std::cell::RefCell;

    use super::{menu_labels, on_ui, quit, rgba_to_argb, tray_icons};
    use crate::app::{app, show_main, toggle_main};

    thread_local! {
        // The running tray service (UI thread), so the menu can be re-read after a language change.
        static TRAY: RefCell<Option<ksni::Handle<Tray>>> = const { RefCell::new(None) };
    }

    struct Tray;

    impl ksni::Tray for Tray {
        fn id(&self) -> String {
            "crazy-diamond".into()
        }

        fn title(&self) -> String {
            "Crazy Diamond".into()
        }

        // Drawn from the app's own icon rather than the icon theme, so it shows on dark and
        // light panels alike. StatusNotifierItem wants ARGB32 in network byte order.
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            tray_icons()
                .into_iter()
                .map(|(size, rgba)| ksni::Icon { width: size, height: size, data: rgba_to_argb(&rgba) })
                .collect()
        }

        /// A left click: the menu item below still shows the window unconditionally, this
        /// toggles it, which is what the tray icon of a download manager is expected to do.
        fn activate(&mut self, _x: i32, _y: i32) {
            on_ui(toggle_main);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            let labels = menu_labels();
            vec![
                StandardItem {
                    label: labels[0].clone(),
                    activate: Box::new(|_| on_ui(show_main)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: labels[1].clone(),
                    activate: Box::new(|_| on_ui(|| app().core.resume_all())),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: labels[2].clone(),
                    activate: Box::new(|_| on_ui(|| app().core.pause_all())),
                    ..Default::default()
                }
                .into(),
                ksni::MenuItem::Separator,
                StandardItem { label: labels[3].clone(), activate: Box::new(|_| quit()), ..Default::default() }.into(),
            ]
        }
    }

    pub fn spawn() {
        let service = ksni::TrayService::new(Tray);
        // Keep the handle so a language change updates this tray instead of spawning another one.
        TRAY.with(|t| *t.borrow_mut() = Some(service.handle()));
        service.spawn();
    }

    pub fn reload() {
        TRAY.with(|t| {
            if let Some(handle) = t.borrow().as_ref() {
                handle.update(|_| {});
            }
        });
    }

    /// Test-only: whether a tray is running in this process.
    #[cfg(test)]
    pub fn tray_spawned() -> bool {
        TRAY.with(|t| t.borrow().is_some())
    }
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;

    use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{menu_labels, on_ui, quit, tray_icons};
    use crate::app::{app, show_main, toggle_main};

    thread_local! {
        // The icon goes away when dropped, so keep it for the life of the app (UI thread).
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    pub fn spawn() {
        if let Err(e) = build() {
            tracing::warn!("tray icon: {e}");
        }
    }

    /// The menu labels are baked into the native menu items, so rebuild the icon. Nothing to do
    /// when the tray was never spawned.
    pub fn reload() {
        let Some(_) = TRAY.with(|t| t.borrow_mut().take()) else { return };
        if let Err(e) = build() {
            tracing::warn!("tray icon: {e}");
        }
    }

    /// Test-only: whether a tray icon is running in this process.
    #[cfg(test)]
    pub fn tray_spawned() -> bool {
        TRAY.with(|t| t.borrow().is_some())
    }

    fn build() -> anyhow::Result<()> {
        let labels = menu_labels();
        let show = MenuItem::new(&labels[0], true, None);
        let resume = MenuItem::new(&labels[1], true, None);
        let pause = MenuItem::new(&labels[2], true, None);
        let exit = MenuItem::new(&labels[3], true, None);
        let menu = Menu::new();
        let separator = PredefinedMenuItem::separator();
        menu.append_items(&[&show as &dyn IsMenuItem, &resume, &pause, &separator, &exit])?;

        let (size, rgba) = tray_icons().into_iter().find(|(s, _)| *s == 32).expect("32 px tray icon");
        let tray = TrayIconBuilder::new()
            .with_tooltip("Crazy Diamond")
            .with_icon(Icon::from_rgba(rgba, size as u32, size as u32)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        TRAY.with(|t| *t.borrow_mut() = Some(tray));

        let (show, resume, pause, exit) = (show.id().clone(), resume.id().clone(), pause.id().clone(), exit.id().clone());
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            if e.id == show {
                on_ui(show_main);
            } else if e.id == resume {
                on_ui(|| app().core.resume_all());
            } else if e.id == pause {
                on_ui(|| app().core.pause_all());
            } else if e.id == exit {
                quit();
            }
        }));
        TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                on_ui(toggle_main);
            }
        }));
        Ok(())
    }
}

/// The tray icon at a few sizes, pre-rendered from `ui/icon.svg` as raw RGBA (see `assets/`).
fn tray_icons() -> Vec<(i32, Vec<u8>)> {
    const SIZES: [(i32, &[u8]); 4] = [
        (22, include_bytes!("../assets/tray-22.rgba")),
        (32, include_bytes!("../assets/tray-32.rgba")),
        (48, include_bytes!("../assets/tray-48.rgba")),
        (64, include_bytes!("../assets/tray-64.rgba")),
    ];
    SIZES.iter().map(|&(size, rgba)| (size, rgba.to_vec())).collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icons_are_whole() {
        for (size, rgba) in tray_icons() {
            assert_eq!(rgba.len() as i32, size * size * 4);
        }
        assert_eq!(rgba_to_argb(&[1, 2, 3, 4]), [4, 1, 2, 3]);
    }

    /// The menu is words too: it follows the language, and "Crazy Diamond" stays as it is.
    #[test]
    fn tray_menu_follows_current_language() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert_eq!(menu_labels(), ["Показать Crazy Diamond", "Продолжить все", "Приостановить все", "Выйти"]);
        crate::i18n::apply("en");
        assert_eq!(menu_labels(), ["Show Crazy Diamond", "Resume all", "Pause all", "Quit"]);
    }

    /// A tray that was never spawned (hidden in the settings, or no tray in the session) has
    /// nothing to refresh, and must not start one.
    #[test]
    fn reload_without_a_tray_is_a_no_op() {
        let _guard = crate::i18n::test_lock();
        crate::i18n::apply("ru");
        assert!(!platform::tray_spawned(), "this test process starts no tray of its own");
        reload();
        assert!(!platform::tray_spawned(), "a language change must not start a tray");
        crate::i18n::apply("en");
    }
}
