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

    fn icon_name(&self) -> String {
        "folder-download".into()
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
