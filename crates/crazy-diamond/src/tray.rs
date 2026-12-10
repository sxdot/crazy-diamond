//! Tray icon. Linux: a StatusNotifierItem over D-Bus (shown natively by KDE Plasma and most
//! panels). Windows: a notification-area icon. Both offer the same menu.

use crate::app::app;

fn on_ui(f: impl FnOnce() + Send + 'static) {
    let _ = slint::invoke_from_event_loop(f);
}

fn quit() {
    on_ui(|| {
        let _ = slint::quit_event_loop();
    });
}

pub fn spawn() {
    if app().core.settings().general.hide_tray_icon {
        return;
    }
    platform::spawn();
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{on_ui, quit, rgba_to_argb, tray_icons};
    use crate::app::{app, show_main};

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

        fn activate(&mut self, _x: i32, _y: i32) {
            on_ui(show_main);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            vec![
                StandardItem {
                    label: "Show Crazy Diamond".into(),
                    activate: Box::new(|_| on_ui(show_main)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Resume all".into(),
                    activate: Box::new(|_| on_ui(|| app().core.resume_all())),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Pause all".into(),
                    activate: Box::new(|_| on_ui(|| app().core.pause_all())),
                    ..Default::default()
                }
                .into(),
                ksni::MenuItem::Separator,
                StandardItem { label: "Quit".into(), activate: Box::new(|_| quit()), ..Default::default() }.into(),
            ]
        }
    }

    pub fn spawn() {
        ksni::TrayService::new(Tray).spawn();
    }
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;

    use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{on_ui, quit, tray_icons};
    use crate::app::{app, show_main};

    thread_local! {
        // The icon goes away when dropped, so keep it for the life of the app (UI thread).
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    pub fn spawn() {
        if let Err(e) = build() {
            tracing::warn!("tray icon: {e}");
        }
    }

    fn build() -> anyhow::Result<()> {
        let show = MenuItem::new("Show Crazy Diamond", true, None);
        let resume = MenuItem::new("Resume all", true, None);
        let pause = MenuItem::new("Pause all", true, None);
        let exit = MenuItem::new("Quit", true, None);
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
                on_ui(show_main);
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
}
