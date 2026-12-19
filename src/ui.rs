use std::path::Path;

use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::app::{ViewerApp, ZoomAction};
use crate::config::{Config, FitMode, ThemeMode, ViewMode};
use crate::image_cache::{Kind, Priority};
use crate::sorting::SortMode;
use crate::startup::{PlatformStartup, StartupManager};
use crate::viewer;

pub fn show(app: &mut ViewerApp, ui: &mut egui::Ui) {
    shortcuts(app, ui.ctx());
    let selected = app.root.as_ref().and_then(|root| {
        app.images
            .get(app.selected)
            .map(|file| root.join(&file.relative_path))
    });
    app.cache.set_selection(selected.as_deref());
    if let Some(path) = &selected {
        app.cache
            .get_with_priority(path, Kind::Full, Priority::new(3, 0));
    }
    if let Some(error) = &app.config_error {
        egui::Panel::top("config-error").show(ui, |ui| {
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("{error}. Preferences will not be saved."),
            );
        });
    }
    if let Some(error) = &app.operation_error {
        let mut dismiss = false;
        egui::Panel::top("operation-error").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(Color32::LIGHT_RED, error);
                dismiss = ui.button("Dismiss").clicked();
            });
        });
        if dismiss {
            app.operation_error = None;
        }
    }
    if app.config.toolbar {
        egui::Panel::top("toolbar").show(ui, |ui| toolbar(app, ui));
    }
    if app.config.status_bar {
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(app.selected_path().map_or_else(
                    || "No image selected".to_owned(),
                    |path| path.display().to_string(),
                ));
                ui.separator();
                ui.label(if app.images.is_empty() {
                    "0 / 0".into()
                } else {
                    format!("{} / {}", app.selected + 1, app.images.len())
                });
                ui.separator();
                ui.label(&app.status);
            });
        });
    }
    if app.config.sidebar {
        let panel = egui::Panel::left("thumbnails")
            .default_size(app.config.sidebar_width)
            .size_range(120.0..=500.0)
            .show(ui, |ui| sidebar(app, ui));
        let width = panel.response.rect.width();
        if app.config.sidebar_width != width {
            app.config.sidebar_width = width;
            app.config_dirty = true;
        }
    }
    egui::CentralPanel::default().show(ui, |ui| viewer::show(app, ui));
}

fn shortcuts(app: &mut ViewerApp, ctx: &egui::Context) {
    if ctx.text_edit_focused() {
        return;
    }
    let (ctrl, keys) = ctx.input(|input| {
        (
            input.modifiers.ctrl,
            [
                Key::Plus,
                Key::Equals,
                Key::Minus,
                Key::Num0,
                Key::ArrowLeft,
                Key::A,
                Key::ArrowRight,
                Key::D,
                Key::Home,
                Key::End,
                Key::F2,
                Key::F3,
                Key::F11,
                Key::Escape,
                Key::F,
            ]
            .map(|key| input.key_pressed(key)),
        )
    });
    if ctrl {
        if keys[0] || keys[1] {
            app.zoom_action = Some((ZoomAction::In, None));
        } else if keys[2] {
            app.zoom_action = Some((ZoomAction::Out, None));
        } else if keys[3] {
            app.zoom_action = Some((ZoomAction::Reset, None));
        }
        return;
    }
    if keys[4] || keys[5] {
        app.move_selection(-1);
    } else if keys[6] || keys[7] {
        app.move_selection(1);
    } else if keys[8] {
        app.select(0, true);
    } else if keys[9] && !app.images.is_empty() {
        app.select(app.images.len() - 1, true);
    }
    if keys[10] {
        app.config.toolbar = !app.config.toolbar;
        app.config_dirty = true;
    }
    if keys[11] {
        app.config.sidebar = !app.config.sidebar;
        app.config_dirty = true;
    }
    if keys[12] || (keys[13] && app.fullscreen) {
        app.fullscreen = !app.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(app.fullscreen));
    }
    if keys[14] {
        app.zoom_action = Some((ZoomAction::Fit(FitMode::Screen), None));
    }
}

fn toolbar(app: &mut ViewerApp, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        if ui.button("Open folder").clicked() {
            app.choose_folder(ui.ctx());
        }
        if ui.button("Rescan").clicked() {
            app.rescan(ui.ctx());
        }
        ui.separator();
        if navigation_button(ui, false)
            .on_hover_text("Previous (A / Left)")
            .clicked()
        {
            app.move_selection(-1);
        }
        if navigation_button(ui, true)
            .on_hover_text("Next (D / Right)")
            .clicked()
        {
            app.move_selection(1);
        }
        ui.separator();
        if ui.button("−").on_hover_text("Zoom out (Ctrl+-)").clicked() {
            app.zoom_action = Some((ZoomAction::Out, None));
        }
        let viewport = app.viewport_rect.size().max(vec2(1.0, 1.0));
        let zoom = viewer::selected_percentage(app, viewport, ui.ctx().pixels_per_point())
            .map(|(percent, fit)| format!("{}{:0.0}%", if fit { "Fit " } else { "" }, percent))
            .unwrap_or_else(|| "Fit".to_owned());
        ui.label(zoom);
        if ui.button("+").on_hover_text("Zoom in (Ctrl++)").clicked() {
            app.zoom_action = Some((ZoomAction::In, None));
        }
        if ui
            .button("100%")
            .on_hover_text("Reset zoom (Ctrl+0)")
            .clicked()
        {
            app.zoom_action = Some((ZoomAction::Reset, None));
        }
        if ui
            .button("Fit")
            .on_hover_text("Fit to screen (F)")
            .clicked()
        {
            app.zoom_action = Some((ZoomAction::Fit(FitMode::Screen), None));
        }
        ui.separator();
        let mut fit = app.config.fit;
        egui::ComboBox::from_id_salt("fit")
            .selected_text(fit_label(fit))
            .show_ui(ui, |ui| {
                for mode in [
                    FitMode::Screen,
                    FitMode::Width,
                    FitMode::Height,
                    FitMode::Original,
                ] {
                    ui.selectable_value(&mut fit, mode, fit_label(mode));
                }
            });
        if fit != app.config.fit {
            if app.images.is_empty() {
                app.config.fit = fit;
                app.config_dirty = true;
            } else {
                app.zoom_action = Some((ZoomAction::Fit(fit), None));
            }
        }
        let old_view = app.config.view;
        egui::ComboBox::from_id_salt("view")
            .selected_text(view_label(app.config.view))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut app.config.view, ViewMode::Continuous, "Continuous");
                ui.selectable_value(&mut app.config.view, ViewMode::Single, "Single image");
            });
        if app.config.view != old_view {
            app.config_dirty = true;
            app.scroll_to = Some(app.selected);
        }
        let old_theme = app.config.theme;
        egui::ComboBox::from_id_salt("theme")
            .selected_text(theme_label(app.config.theme))
            .show_ui(ui, |ui| {
                for theme in [ThemeMode::Auto, ThemeMode::Light, ThemeMode::Dark] {
                    ui.selectable_value(&mut app.config.theme, theme, theme_label(theme));
                }
            });
        if old_theme != app.config.theme {
            app.config_dirty = true;
            ui.ctx().set_theme(app.config.theme);
        }
        let old_sort = app.config.sort;
        egui::ComboBox::from_id_salt("sort")
            .selected_text(app.config.sort.label())
            .show_ui(ui, |ui| {
                for mode in SortMode::ALL {
                    ui.selectable_value(&mut app.config.sort, mode, mode.label());
                }
            });
        if old_sort != app.config.sort {
            app.config_dirty = true;
            app.sort();
            app.scroll_to = Some(app.selected);
        }
        let recursive = app.config.recursive;
        ui.checkbox(&mut app.config.recursive, "Subfolders");
        if recursive != app.config.recursive {
            app.config_dirty = true;
            app.configure_watcher(ui.ctx());
            app.rescan(ui.ctx());
        }
        egui::menu::MenuButton::new("View options")
            .config(
                egui::menu::MenuConfig::default()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            )
            .ui(ui, |ui| {
                if ui
                    .add_enabled(app.root.is_some(), egui::Button::new("Open current folder"))
                    .clicked()
                    && let Some(root) = app.root.clone()
                {
                    app.open_folder(root, false, ui.ctx());
                }
                app.config_dirty |= ui
                    .checkbox(
                        &mut app.config.open_previous_folder,
                        "Open previous folder on launch",
                    )
                    .changed();
                if ui.button("Open config folder").clicked() {
                    match Config::path().and_then(|path| {
                        path.parent()
                            .map(Path::to_owned)
                            .ok_or_else(|| "Invalid configuration path".to_owned())
                    }) {
                        Ok(path) => app.open_folder(path, true, ui.ctx()),
                        Err(error) => app.operation_error = Some(error),
                    }
                }
                startup_option(ui, &PlatformStartup, &mut app.startup_error);
                let watching = app.config.watch_files;
                ui.checkbox(&mut app.config.watch_files, "Watch folder for changes");
                if watching != app.config.watch_files {
                    app.config_dirty = true;
                    app.configure_watcher(ui.ctx());
                }
                app.config_dirty |= ui
                    .checkbox(&mut app.config.sidebar, "Thumbnail sidebar (F3)")
                    .changed();
                app.config_dirty |= ui
                    .checkbox(&mut app.config.status_bar, "Status bar")
                    .changed();
                app.config_dirty |= ui
                    .checkbox(&mut app.config.captions, "Image captions")
                    .changed();
                app.config_dirty |= ui
                    .checkbox(
                        &mut app.config.reset_zoom_on_navigation,
                        "Reset zoom on new image",
                    )
                    .changed();
                app.config_dirty |= ui
                    .add(
                        egui::Slider::new(&mut app.config.thumbnail_size, 48.0..=160.0)
                            .text("Thumbnail size"),
                    )
                    .changed();
                if ui.button("Toggle fullscreen (F11)").clicked() {
                    app.fullscreen = !app.fullscreen;
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(app.fullscreen));
                }
                if ui.button("Hide toolbar (F2 to restore)").clicked() {
                    app.config.toolbar = false;
                    app.config_dirty = true;
                    ui.close();
                }
            });
    });
}

pub(crate) enum ImageAction {
    CopyImage,
    CopyPath,
    OpenFolder,
}

pub(crate) fn image_context_menu(response: &egui::Response) -> Option<ImageAction> {
    let mut action = None;
    response.context_menu(|ui| {
        if ui.button("Copy image").clicked() {
            action = Some(ImageAction::CopyImage);
            ui.close();
        }
        if ui.button("Copy image path").clicked() {
            action = Some(ImageAction::CopyPath);
            ui.close();
        }
        if ui.button("Open image folder").clicked() {
            action = Some(ImageAction::OpenFolder);
            ui.close();
        }
    });
    action
}

pub(crate) fn run_image_action(
    app: &mut ViewerApp,
    action: ImageAction,
    path: &Path,
    ctx: &egui::Context,
) {
    match action {
        ImageAction::CopyImage => app.copy_image(path.to_owned(), ctx),
        ImageAction::CopyPath => app.copy_path(path),
        ImageAction::OpenFolder => match path.parent() {
            Some(folder) => app.open_folder(folder.to_owned(), false, ctx),
            None => app.operation_error = Some("Image has no parent folder".into()),
        },
    }
}

fn startup_option(ui: &mut egui::Ui, manager: &impl StartupManager, error: &mut Option<String>) {
    match manager.is_enabled() {
        Ok(mut enabled) => {
            if ui.checkbox(&mut enabled, "Start at login").changed() {
                let result = if enabled {
                    manager.enable()
                } else {
                    manager.disable()
                };
                *error = result
                    .err()
                    .map(|error| format!("Could not change startup setting: {error}"));
            }
        }
        Err(read_error) => {
            ui.label("Start at login unavailable");
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("Could not read startup setting: {read_error}"),
            );
            return;
        }
    }
    if let Some(error) = error {
        ui.colored_label(Color32::LIGHT_RED, error.as_str());
    }
}

fn navigation_button(ui: &mut egui::Ui, next: bool) -> egui::Response {
    let response = ui.add(egui::Button::new("").min_size(vec2(28.0, 22.0)));
    let label = if next { "Next image" } else { "Previous image" };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Button, ui.is_enabled(), label)
    });
    let direction = if next { 1.0 } else { -1.0 };
    let center = response.rect.center();
    let tip = center + vec2(6.0 * direction, 0.0);
    let stroke = ui.style().interact(&response).fg_stroke;
    ui.painter()
        .line_segment([center - vec2(6.0 * direction, 0.0), tip], stroke);
    ui.painter()
        .line_segment([tip - vec2(4.0 * direction, 4.0), tip], stroke);
    ui.painter()
        .line_segment([tip - vec2(4.0 * direction, -4.0), tip], stroke);
    response
}

fn fit_label(fit: FitMode) -> &'static str {
    match fit {
        FitMode::Screen => "Fit screen",
        FitMode::Width => "Fit width",
        FitMode::Height => "Fit height",
        FitMode::Original => "Original size",
    }
}

fn view_label(view: ViewMode) -> &'static str {
    match view {
        ViewMode::Continuous => "Continuous",
        ViewMode::Single => "Single image",
    }
}

fn theme_label(theme: ThemeMode) -> &'static str {
    match theme {
        ThemeMode::Auto => "Auto",
        ThemeMode::Light => "Light",
        ThemeMode::Dark => "Dark",
    }
}

impl From<ThemeMode> for egui::ThemePreference {
    fn from(theme: ThemeMode) -> Self {
        match theme {
            ThemeMode::Auto => Self::System,
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
        }
    }
}

fn sidebar(app: &mut ViewerApp, ui: &mut egui::Ui) {
    let mut clicked = None;
    let mut started = None;
    let mut drop_target = None;
    let mut image_action = None;
    let root = app.root.clone();
    let width = ui.available_width().max(1.0);
    let thumb_size = app.config.thumbnail_size.min((width - 65.0).max(32.0));
    let row_height = thumb_size + 10.0;
    let row_step = row_height + ui.spacing().item_spacing.y;
    let folder_starts = &app.sidebar_folder_starts;
    let groups = folder_starts.len();
    let content_height = app.images.len() as f32 * row_step + groups as f32 * 24.0;
    let heading_color = ui.visuals().strong_text_color();
    let text_color = ui.visuals().text_color();
    let selected_color = ui.visuals().selection.bg_fill;
    let hovered_color = ui.visuals().widgets.hovered.weak_bg_fill;
    let row_color = ui.visuals().faint_bg_color;
    let thumb_color = ui.visuals().extreme_bg_color;
    let selected_stroke = ui.visuals().selection.stroke;
    let mut layout_updates = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("thumb-list")
        .show_viewport(ui, |ui, viewport| {
            let (_, canvas) = ui.allocate_space(vec2(width, content_height));
            let row_top = |index: usize| {
                index as f32 * row_step + app.sidebar_prefix_groups[index] as f32 * 24.0
            };
            let mut low = 0;
            let mut high = app.images.len();
            while low < high {
                let middle = low + (high - low) / 2;
                if row_top(middle) + row_height < viewport.top() - 120.0 {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            for index in low..app.images.len() {
                let y = row_top(index);
                if y - 24.0 > viewport.bottom() + 120.0 {
                    break;
                }
                let file = &app.images[index];
                let folder = file.relative_path.parent().unwrap_or(Path::new(""));
                if index == 0
                    || app.sidebar_prefix_groups[index] != app.sidebar_prefix_groups[index - 1]
                {
                    let heading_top = y - 24.0;
                    if heading_top + 24.0 >= viewport.top() && heading_top <= viewport.bottom() {
                        ui.painter().text(
                            canvas.min + vec2(5.0, heading_top + 14.0),
                            Align2::LEFT_CENTER,
                            if folder.as_os_str().is_empty() {
                                "Main folder".into()
                            } else {
                                folder.display().to_string()
                            },
                            FontId::proportional(12.0),
                            heading_color,
                        );
                    }
                }
                let local = Rect::from_min_size(pos2(0.0, y), vec2(width, row_height));
                if !local.intersects(viewport.expand(120.0)) {
                    continue;
                }
                let rect = local.translate(canvas.min.to_vec2());
                let response = ui.interact(
                    rect,
                    ui.make_persistent_id(("thumbnail", &file.relative_path)),
                    Sense::click_and_drag(),
                );
                if let Some(root) = &root
                    && let Some(action) = image_context_menu(&response)
                {
                    image_action = Some((action, root.join(&file.relative_path)));
                }
                if response.clicked() {
                    clicked = Some(index);
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    started = Some(index);
                }
                let mut insertion_y = None;
                if app.dragging.is_some() && response.contains_pointer() {
                    let after = ui
                        .input(|input| input.pointer.interact_pos())
                        .is_some_and(|point| point.y > rect.center().y);
                    drop_target = Some((index, after));
                    insertion_y = Some(if after { rect.bottom() } else { rect.top() });
                }
                let animated_index = ui.ctx().animate_value_with_time(
                    ui.make_persistent_id(("thumbnail-position", &file.relative_path)),
                    index as f32,
                    0.16,
                );
                let paint_rect =
                    rect.translate(vec2(0.0, (animated_index - index as f32) * row_step));
                let color = if index == app.selected {
                    selected_color
                } else if response.hovered() {
                    hovered_color
                } else {
                    row_color
                };
                ui.painter().rect_filled(paint_rect.shrink(1.0), 5.0, color);
                let thumb =
                    Rect::from_min_size(paint_rect.min + vec2(5.0, 5.0), Vec2::splat(thumb_size));
                ui.painter().rect_filled(thumb, 3.0, thumb_color);
                if let Some(root) = &root {
                    let path = root.join(&file.relative_path);
                    if let Some(image) = app.cache.get_with_priority(
                        &path,
                        Kind::Thumbnail,
                        Priority::new(2, index.abs_diff(app.selected)),
                    ) {
                        if app
                            .dimensions
                            .insert(file.relative_path.clone(), image.original_size)
                            != Some(image.original_size)
                        {
                            layout_updates.push(index);
                        }
                        let size =
                            vec2(image.original_size[0] as f32, image.original_size[1] as f32);
                        let scale = (thumb.width() / size.x).min(thumb.height() / size.y);
                        let image_rect = Rect::from_center_size(thumb.center(), size * scale);
                        if let Some(tile) = image.tiles.first() {
                            ui.painter().image(
                                tile.texture.id(),
                                image_rect,
                                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                    } else if let Some(error) = app.cache.error(&path, Kind::Thumbnail) {
                        ui.painter().text(
                            thumb.center(),
                            Align2::CENTER_CENTER,
                            "!",
                            FontId::proportional(20.0),
                            Color32::LIGHT_RED,
                        );
                        response.clone().on_hover_text(error);
                    }
                }
                let name = file
                    .relative_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                ui.painter().text(
                    pos2(thumb.right() + 8.0, paint_rect.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(12.0),
                    text_color,
                );
                if index == app.selected {
                    ui.painter().rect_stroke(
                        paint_rect.shrink(1.0),
                        5.0,
                        selected_stroke,
                        StrokeKind::Inside,
                    );
                }
                if let Some(y) = insertion_y {
                    ui.painter().line_segment(
                        [pos2(rect.left(), y), pos2(rect.right(), y)],
                        Stroke::new(2.0, Color32::LIGHT_BLUE),
                    );
                }
            }
        });
    viewer::refresh_layout_images(app, layout_updates);
    if let Some((action, path)) = image_action {
        run_image_action(app, action, &path, ui.ctx());
    }
    if let Some(index) = clicked {
        app.select(index, true);
    }
    if let Some(index) = started {
        app.dragging = Some(index);
    }
    if let Some(from) = app.dragging {
        let (position, released) =
            ui.input(|input| (input.pointer.hover_pos(), input.pointer.any_released()));
        if released {
            if let Some((to, after)) = drop_target {
                app.reorder(from, to, after);
            }
            app.dragging = None;
        } else if let (Some(position), Some(file)) = (position, app.images.get(from)) {
            let texture = root
                .as_ref()
                .and_then(|root| {
                    app.cache
                        .get(&root.join(&file.relative_path), Kind::Thumbnail)
                })
                .and_then(|image| image.tiles.first())
                .map(|tile| (tile.texture.id(), tile.texture.resolution_vec2()));
            egui::Area::new(egui::Id::unique("drag-preview"))
                .order(egui::Order::Tooltip)
                .fixed_pos(position + vec2(12.0, 12.0))
                .interactable(false)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some((id, size)) = texture {
                                let scale = (60.0 / size.x).min(60.0 / size.y);
                                ui.image((id, size * scale));
                            }
                            ui.label(
                                file.relative_path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy(),
                            );
                        });
                    });
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn app_frame(
        ctx: &egui::Context,
        app: &mut ViewerApp,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                events,
                ..Default::default()
            },
            |ui| show(app, ui),
        )
    }

    fn text_position(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(shape) if shape.galley.job.text == text => {
                Some(shape.pos + vec2(4.0, 4.0))
            }
            _ => None,
        })
    }

    fn click(
        ctx: &egui::Context,
        app: &mut ViewerApp,
        pos: Pos2,
        button: egui::PointerButton,
    ) -> egui::FullOutput {
        let mut output = app_frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
        output.textures_delta.clear();
        let mut output = app_frame(
            ctx,
            app,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        output.textures_delta.clear();
        app_frame(
            ctx,
            app,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    }

    #[test]
    fn view_options_stays_open_after_changing_settings() {
        let ctx = egui::Context::default();
        let mut app = crate::app::test_app(&ctx, &["image.png"]);
        app.config.sidebar = false;
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let menu = text_position(&output, "View options").unwrap();
        output.textures_delta.clear();
        let mut output = click(&ctx, &mut app, menu, egui::PointerButton::Primary);
        output.textures_delta.clear();
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let captions = text_position(&output, "Image captions").unwrap();
        assert!(text_position(&output, "Open current folder").is_some());
        assert!(text_position(&output, "Open previous folder on launch").is_some());
        assert!(text_position(&output, "Open config folder").is_some());
        output.textures_delta.clear();
        let previous = app.config.captions;
        assert!(!app.config_dirty);
        let mut output = click(&ctx, &mut app, captions, egui::PointerButton::Primary);
        assert_ne!(app.config.captions, previous);
        assert!(app.config_dirty);
        assert!(text_position(&output, "Image captions").is_some());
        output.textures_delta.clear();
        let mut output = click(
            &ctx,
            &mut app,
            pos2(1350.0, 850.0),
            egui::PointerButton::Primary,
        );
        output.textures_delta.clear();
        let mut output = app_frame(&ctx, &mut app, vec![]);
        assert!(text_position(&output, "Image captions").is_none());
        output.textures_delta.clear();
    }

    #[test]
    fn view_options_opens_current_root_instead_of_choosing_folder() {
        let ctx = egui::Context::default();
        let mut app = crate::app::test_app(&ctx, &[]);
        let root = std::env::temp_dir().join(format!(
            "viewer-current-folder-missing-{}",
            std::process::id()
        ));
        assert!(!root.exists());
        app.root = Some(root.clone());
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let menu = text_position(&output, "View options").unwrap();
        output.textures_delta.clear();
        let mut output = click(&ctx, &mut app, menu, egui::PointerButton::Primary);
        output.textures_delta.clear();
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let open = text_position(&output, "Open current folder").unwrap();
        output.textures_delta.clear();
        let mut output = click(&ctx, &mut app, open, egui::PointerButton::Primary);
        output.textures_delta.clear();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.operation_error.is_none() {
            app.poll(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "folder operation timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            app.operation_error
                .as_ref()
                .unwrap()
                .contains(&root.display().to_string())
        );
    }

    #[test]
    fn right_click_image_or_thumbnail_shows_image_actions() {
        for sidebar in [false, true] {
            let ctx = egui::Context::default();
            let mut app = crate::app::test_app(&ctx, &["image.png"]);
            app.root = Some(std::env::temp_dir().join("viewer-context-test-missing"));
            app.config.sidebar = sidebar;
            app.config.status_bar = false;
            app.config.captions = false;
            app.config.view = ViewMode::Single;
            let mut output = app_frame(&ctx, &mut app, vec![]);
            let pos = if sidebar {
                text_position(&output, "image.png").unwrap()
            } else {
                app.viewport_rect.center()
            };
            output.textures_delta.clear();
            let mut output = click(&ctx, &mut app, pos, egui::PointerButton::Secondary);
            output.textures_delta.clear();
            let mut output = app_frame(&ctx, &mut app, vec![]);
            for label in ["Copy image", "Copy image path", "Open image folder"] {
                assert!(
                    text_position(&output, label).is_some(),
                    "{label}, sidebar={sidebar}"
                );
            }
            output.textures_delta.clear();
        }
    }

    #[test]
    fn image_menu_targets_the_right_clicked_thumbnail() {
        let ctx = egui::Context::default();
        let mut app = crate::app::test_app(&ctx, &["first.png", "sub\\second.png"]);
        let root =
            std::env::temp_dir().join(format!("viewer-context-missing-{}", std::process::id()));
        assert!(!root.exists());
        app.root = Some(root.clone());
        app.config.status_bar = false;
        app.config.captions = false;
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let pos = text_position(&output, "second.png").unwrap();
        output.textures_delta.clear();
        let mut output = click(&ctx, &mut app, pos, egui::PointerButton::Secondary);
        output.textures_delta.clear();
        let mut output = app_frame(&ctx, &mut app, vec![]);
        let open = text_position(&output, "Open image folder").unwrap();
        output.textures_delta.clear();
        let mut output = click(&ctx, &mut app, open, egui::PointerButton::Primary);
        output.textures_delta.clear();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.operation_error.is_none() {
            app.poll(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "folder operation timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            app.operation_error
                .as_ref()
                .unwrap()
                .contains(&root.join("sub").display().to_string())
        );
    }

    #[derive(Default)]
    struct FakeStartup {
        enabled: Cell<bool>,
        fail_read: Cell<bool>,
        fail_write: Cell<bool>,
    }

    impl StartupManager for FakeStartup {
        fn is_enabled(&self) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
            if self.fail_read.get() {
                return Err("read failed".into());
            }
            Ok(self.enabled.get())
        }

        fn enable(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            if self.fail_write.get() {
                return Err("write failed".into());
            }
            self.enabled.set(true);
            Ok(())
        }

        fn disable(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            if self.fail_write.get() {
                return Err("write failed".into());
            }
            self.enabled.set(false);
            Ok(())
        }
    }

    fn startup_frame(
        ctx: &egui::Context,
        manager: &FakeStartup,
        error: &mut Option<String>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| startup_option(ui, manager, error),
        )
    }

    #[test]
    fn startup_option_reflects_state_and_reports_errors() {
        let ctx = egui::Context::default();
        let manager = FakeStartup::default();
        let mut error = None;
        let mut output = startup_frame(&ctx, &manager, &mut error, vec![]);
        let position = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "Start at login" => {
                    Some(text.pos + vec2(4.0, 4.0))
                }
                _ => None,
            })
            .unwrap();
        output.textures_delta.clear();
        for expected in [true, false, false] {
            if !expected && !manager.enabled.get() {
                manager.fail_write.set(true);
            }
            let mut output = startup_frame(
                &ctx,
                &manager,
                &mut error,
                vec![egui::Event::PointerMoved(position)],
            );
            output.textures_delta.clear();
            for pressed in [true, false] {
                let mut output = startup_frame(
                    &ctx,
                    &manager,
                    &mut error,
                    vec![egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
                output.textures_delta.clear();
            }
            assert_eq!(manager.enabled.get(), expected);
        }
        assert!(error.as_deref().unwrap().contains("write failed"));
        manager.fail_read.set(true);
        let mut output = startup_frame(&ctx, &manager, &mut error, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Text(text) if text.galley.job.text.contains("read failed")
        )));
        output.textures_delta.clear();
    }

    #[test]
    fn navigation_buttons_draw_directional_arrows_and_remain_clickable() {
        for next in [false, true] {
            let ctx = egui::Context::default();
            let mut rect = Rect::NOTHING;
            let mut clicked = false;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                rect = navigation_button(ui, next).rect;
            });
            let lines: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::LineSegment { points, .. } => Some(*points),
                    _ => None,
                })
                .collect();
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[0][1], lines[1][1]);
            assert_eq!(lines[0][1], lines[2][1]);
            assert_eq!(lines[0][1].x > lines[0][0].x, next);
            output.textures_delta.clear();

            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        events: vec![
                            egui::Event::PointerMoved(rect.center()),
                            egui::Event::PointerButton {
                                pos: rect.center(),
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| clicked = navigation_button(ui, next).clicked(),
                );
                output.textures_delta.clear();
            }
            assert!(clicked);
        }
    }
}
