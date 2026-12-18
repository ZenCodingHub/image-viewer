use std::cell::Cell;
use std::error::Error;

use egui::{Key, Pos2, Rect, vec2};

use crate::app::test_app;
use crate::config::ViewMode;
use crate::startup::StartupManager;
use crate::zoom::Zoom;

type TestResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

struct FakeStartup(Cell<bool>);

impl StartupManager for FakeStartup {
    fn is_enabled(&self) -> TestResult<bool> {
        Ok(self.0.get())
    }

    fn enable(&self) -> TestResult<()> {
        self.0.set(true);
        Ok(())
    }

    fn disable(&self) -> TestResult<()> {
        self.0.set(false);
        Ok(())
    }
}

#[test]
fn startup_toggle_reports_new_state() {
    let manager = FakeStartup(Cell::new(false));
    assert!(manager.toggle().unwrap());
    assert!(!manager.toggle().unwrap());
}

#[test]
fn ctrl_zero_resets_image_zoom() {
    let ctx = egui::Context::default();
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    let mut app = test_app(&ctx, &["image.png"]);
    app.config.view = ViewMode::Single;
    app.config.toolbar = false;
    app.config.sidebar = false;
    app.single_zoom = Zoom::Scale(2.0);
    let rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: rect,
            ..Default::default()
        },
        |ui| crate::ui::show(&mut app, ui),
    );
    output.textures_delta.clear();
    let modifiers = egui::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: rect,
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key: Key::Num0,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        },
        |ui| crate::ui::show(&mut app, ui),
    );
    output.textures_delta.clear();
    assert_eq!(app.single_zoom, Zoom::Scale(1.0));
}
