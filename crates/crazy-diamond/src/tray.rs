//! Tray icon (StatusNotifierItem over D-Bus, shown natively by KDE Plasma and most panels).

use crate::app::{app, show_main};

struct Tray;

fn on_ui(f: impl FnOnce() + Send + 'static) {
    let _ = slint::invoke_from_event_loop(f);
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "crazy-diamond".into()
    }

    fn title(&self) -> String {
        "Crazy Diamond".into()
    }

    // Drawn from the app's own icon rather than the icon theme, so it shows on dark and light
    // panels alike.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray_icons()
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
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|_| {
                    on_ui(|| {
                        let _ = slint::quit_event_loop();
                    })
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn() {
    if app().core.settings().general.hide_tray_icon {
        return;
    }
    ksni::TrayService::new(Tray).spawn();
}

/// The tray icon at a few sizes, pre-rendered from `ui/icon.svg` as raw RGBA (see `assets/`).
fn tray_icons() -> Vec<ksni::Icon> {
    const SIZES: [(i32, &[u8]); 4] = [
        (22, include_bytes!("../assets/tray-22.rgba")),
        (32, include_bytes!("../assets/tray-32.rgba")),
        (48, include_bytes!("../assets/tray-48.rgba")),
        (64, include_bytes!("../assets/tray-64.rgba")),
    ];
    SIZES.iter().map(|&(size, rgba)| ksni::Icon { width: size, height: size, data: rgba_to_argb(rgba) }).collect()
}

/// StatusNotifierItem wants ARGB32 in network byte order.
fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icons_are_whole() {
        for icon in tray_icons() {
            assert_eq!(icon.data.len() as i32, icon.width * icon.height * 4);
        }
        assert_eq!(rgba_to_argb(&[1, 2, 3, 4]), [4, 1, 2, 3]);
    }
}
