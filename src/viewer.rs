use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::app::{ViewerApp, ZoomAction};
use crate::config::{FitMode, ViewMode};
use crate::image_cache::{Kind, Priority};
use crate::zoom::{Zoom, anchored_offset};

#[derive(Clone)]
struct Entry {
    index: usize,
    rect: Rect,
    fit: f32,
    scale: f32,
}

#[derive(Clone)]
struct Layout {
    entries: Vec<Entry>,
    size: Vec2,
}

#[derive(PartialEq)]
struct LayoutKey {
    viewport: Vec2,
    pixels_per_point: f32,
    view: ViewMode,
    fit: FitMode,
    captions: bool,
    single_zoom: Zoom,
    selected: usize,
}

pub(crate) struct LayoutCache {
    key: LayoutKey,
    layout: std::sync::Arc<Layout>,
}

fn preload_indices(selected: usize, len: usize, radius: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let selected = selected.min(len - 1);
    let mut indices = Vec::with_capacity((radius * 2 + 1).min(len));
    indices.push(selected);
    for distance in 1..=radius {
        if let Some(index) = selected.checked_add(distance).filter(|index| *index < len) {
            indices.push(index);
        }
        if let Some(index) = selected.checked_sub(distance) {
            indices.push(index);
        }
    }
    indices
}

fn preload_requests(selected: usize, len: usize) -> Vec<(usize, Kind, Priority)> {
    let mut requests = Vec::new();
    for index in preload_indices(selected, len, 12) {
        let distance = index.abs_diff(selected);
        if distance <= 2 {
            requests.push((
                index,
                Kind::Full,
                Priority::new(if distance == 0 { 3 } else { 1 }, distance),
            ));
        }
        requests.push((
            index,
            Kind::Thumbnail,
            Priority::new(if distance == 0 { 2 } else { 0 }, distance),
        ));
    }
    requests
}

impl Layout {
    fn visible_range(&self, viewport: Rect) -> std::ops::Range<usize> {
        let start = self
            .entries
            .partition_point(|entry| entry.rect.bottom() < viewport.top());
        let end = self.entries[start..]
            .partition_point(|entry| entry.rect.top() <= viewport.bottom())
            + start;
        start..end
    }
}

fn layout(app: &ViewerApp, viewport: Vec2, pixels_per_point: f32) -> Layout {
    let viewport = viewport.max(vec2(1.0, 1.0));
    let indices = match app.config.view {
        ViewMode::Continuous => 0..app.images.len(),
        ViewMode::Single => {
            app.selected.min(app.images.len())..app.selected.saturating_add(1).min(app.images.len())
        }
    };
    let mut entries = Vec::new();
    let mut y = 16.0;
    let mut width = viewport.x;
    for index in indices {
        let (size, fit, zoom) = image_scale(app, index, viewport, pixels_per_point);
        let scale = zoom.scale(fit);
        let size = size * (scale / pixels_per_point);
        width = width.max(size.x + 32.0);
        entries.push(Entry {
            index,
            rect: Rect::from_min_size(pos2(0.0, y), size),
            fit,
            scale,
        });
        y += size.y + if app.config.captions { 44.0 } else { 24.0 };
    }
    let height = y.max(viewport.y);
    if app.config.view == ViewMode::Single && y < viewport.y {
        let shift = (viewport.y - y) * 0.5;
        for entry in &mut entries {
            entry.rect = entry.rect.translate(vec2(0.0, shift));
        }
    }
    for entry in &mut entries {
        entry.rect = entry
            .rect
            .translate(vec2((width - entry.rect.width()) * 0.5, 0.0));
    }
    Layout {
        entries,
        size: vec2(width, height),
    }
}

fn image_scale(
    app: &ViewerApp,
    index: usize,
    viewport: Vec2,
    pixels_per_point: f32,
) -> (Vec2, f32, Zoom) {
    let file = &app.images[index];
    let original = app
        .dimensions
        .get(&file.relative_path)
        .copied()
        .unwrap_or([800, 600]);
    let size = vec2(original[0].max(1) as f32, original[1].max(1) as f32);
    let available = (viewport.max(vec2(1.0, 1.0))
        - vec2(40.0, if app.config.captions { 68.0 } else { 48.0 }))
    .max(vec2(1.0, 1.0));
    let fit = match app.config.fit {
        FitMode::Screen => (available.x / size.x).min(available.y / size.y),
        FitMode::Width => available.x / size.x,
        FitMode::Height => available.y / size.y,
        FitMode::Original => 1.0 / pixels_per_point,
    } * pixels_per_point;
    let zoom = match app.config.view {
        ViewMode::Continuous => app
            .continuous_zoom
            .get(&file.relative_path)
            .copied()
            .unwrap_or_default(),
        ViewMode::Single => app.single_zoom,
    };
    (size, fit, zoom)
}

fn cached_layout(
    app: &mut ViewerApp,
    viewport: Vec2,
    pixels_per_point: f32,
) -> std::sync::Arc<Layout> {
    let key = LayoutKey {
        viewport,
        pixels_per_point,
        view: app.config.view,
        fit: app.config.fit,
        captions: app.config.captions,
        single_zoom: app.single_zoom,
        selected: if app.config.view == ViewMode::Single {
            app.selected
        } else {
            0
        },
    };
    if let Some(cache) = &app.layout_cache
        && cache.key == key
    {
        return cache.layout.clone();
    }
    let layout = std::sync::Arc::new(layout(app, viewport, pixels_per_point));
    app.layout_cache = Some(LayoutCache {
        key,
        layout: layout.clone(),
    });
    layout
}

pub(crate) fn refresh_layout_images(app: &mut ViewerApp, indices: impl IntoIterator<Item = usize>) {
    let mut indices: Vec<_> = indices.into_iter().collect();
    indices.sort_unstable();
    indices.dedup();
    let Some(mut cache) = app.layout_cache.take() else {
        return;
    };
    if indices.is_empty() {
        app.layout_cache = Some(cache);
        return;
    }
    let expected = LayoutKey {
        viewport: cache.key.viewport,
        pixels_per_point: cache.key.pixels_per_point,
        view: app.config.view,
        fit: app.config.fit,
        captions: app.config.captions,
        single_zoom: app.single_zoom,
        selected: if app.config.view == ViewMode::Single {
            app.selected
        } else {
            0
        },
    };
    if cache.key != expected {
        return;
    }
    let viewport = cache.key.viewport;
    let pixels_per_point = cache.key.pixels_per_point;
    let updates: Vec<_> = indices
        .iter()
        .copied()
        .filter(|index| *index < app.images.len())
        .map(|index| {
            let (size, fit, zoom) = image_scale(app, index, viewport, pixels_per_point);
            (
                index,
                size * (zoom.scale(fit) / pixels_per_point),
                fit,
                zoom.scale(fit),
            )
        })
        .collect();
    // Entries are built in ascending index order, so a single merge walk
    // resolves every position instead of a linear search per image.
    let layout = std::sync::Arc::make_mut(&mut cache.layout);
    let mut updates = updates.into_iter().peekable();
    let mut first = None;
    for (position, entry) in layout.entries.iter_mut().enumerate() {
        while updates
            .peek()
            .is_some_and(|(index, ..)| *index < entry.index)
        {
            updates.next();
        }
        if updates.peek().is_none() {
            break;
        }
        if updates.peek().unwrap().0 != entry.index {
            continue;
        }
        let (_, size, fit, scale) = updates.next().unwrap();
        entry.rect = Rect::from_min_size(entry.rect.min, size);
        entry.fit = fit;
        entry.scale = scale;
        first.get_or_insert(position);
    }
    let Some(first) = first else {
        return;
    };
    let gap = if app.config.captions { 44.0 } else { 24.0 };
    for position in first..layout.entries.len() {
        let top = if position == 0 {
            16.0
        } else {
            layout.entries[position - 1].rect.bottom() + gap
        };
        layout.entries[position].rect.set_top(top);
    }
    let width = layout.entries.iter().fold(viewport.x, |width, entry| {
        width.max(entry.rect.width() + 32.0)
    });
    let content_bottom = layout
        .entries
        .last()
        .map_or(16.0, |entry| entry.rect.bottom() + gap);
    if app.config.view == ViewMode::Single && content_bottom < viewport.y {
        let shift = (viewport.y - content_bottom) * 0.5;
        for entry in &mut layout.entries {
            entry.rect = entry.rect.translate(vec2(0.0, shift));
        }
    }
    for entry in &mut layout.entries {
        let top = entry.rect.top();
        entry.rect.set_left((width - entry.rect.width()) * 0.5);
        entry.rect.set_top(top);
    }
    layout.size = vec2(width, content_bottom.max(viewport.y));
    app.layout_cache = Some(cache);
}

pub fn show(app: &mut ViewerApp, ui: &mut egui::Ui) {
    if app.images.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(60.0);
            ui.heading(if app.scanning {
                "Scanning folder…"
            } else {
                "No images to display"
            });
            ui.label("Choose a folder containing images.");
            if ui.button("Choose folder").clicked() {
                app.choose_folder(ui.ctx());
            }
        });
        return;
    }
    let pointer = ui.input(|input| input.pointer.hover_pos());
    if app.config.view == ViewMode::Single
        && app.viewport_rect.contains(pointer.unwrap_or(Pos2::ZERO))
    {
        let (wheel, now) = ui.input(|input| {
            let wheel: f32 = input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::MouseWheel {
                        delta, modifiers, ..
                    } if !modifiers.ctrl => Some(delta.y),
                    _ => None,
                })
                .sum();
            (wheel, input.time)
        });
        if now - app.last_boundary_time > 0.3 {
            let direction = if wheel < 0.0 && app.scroll.y >= app.scroll_max.y - 2.0 {
                1
            } else if wheel > 0.0 && app.scroll.y <= 2.0 {
                -1
            } else {
                0
            };
            if direction != 0 {
                let old = app.selected;
                app.move_selection(direction);
                if old != app.selected {
                    app.last_boundary_time = now;
                    app.scroll_to_bottom = direction < 0;
                    ui.ctx()
                        .input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
                }
            }
        }
    }
    let viewport_size = ui.available_size().max(vec2(1.0, 1.0));
    let pixels_per_point = ui.ctx().pixels_per_point();
    let mut preload_layout_updates = Vec::new();
    if app.config.view == ViewMode::Single
        && let Some(root) = &app.root
    {
        let selected_path = root.join(&app.images[app.selected].relative_path);
        app.cache.set_selection(Some(&selected_path));
        for (index, kind, priority) in preload_requests(app.selected, app.images.len()) {
            let file = &app.images[index];
            let path = root.join(&file.relative_path);
            let dimensions = app
                .cache
                .get_with_priority(&path, kind, priority)
                .map(|image| image.original_size);
            if index == app.selected
                && let Some(dimensions) = dimensions
                && app
                    .dimensions
                    .insert(file.relative_path.clone(), dimensions)
                    != Some(dimensions)
            {
                preload_layout_updates.push(index);
            }
        }
    }
    refresh_layout_images(app, preload_layout_updates);
    if app.viewport_rect.contains(pointer.unwrap_or(Pos2::ZERO)) {
        let wheel: f32 = ui.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::MouseWheel {
                        delta, modifiers, ..
                    } if modifiers.ctrl => Some(delta.y),
                    _ => None,
                })
                .sum()
        });
        if wheel != 0.0 {
            app.zoom_action = Some((
                if wheel > 0.0 {
                    ZoomAction::In
                } else {
                    ZoomAction::Out
                },
                pointer,
            ));
        }
    }

    let mut override_offset = None;
    if let Some((action, pointer)) = app.zoom_action.take() {
        let previous = cached_layout(app, viewport_size, pixels_per_point);
        let local = pointer
            .filter(|pos| app.viewport_rect.contains(*pos))
            .map(|pos| pos - app.viewport_rect.min)
            .unwrap_or(viewport_size * 0.5)
            .clamp(Vec2::ZERO, viewport_size);
        let point = app.scroll + local;
        let target = pointer
            .and_then(|_| {
                previous
                    .entries
                    .iter()
                    .find(|entry| entry.rect.contains(point.to_pos2()))
            })
            .map(|entry| entry.index)
            .unwrap_or(app.selected);
        if let Some(old) = previous.entries.iter().find(|entry| entry.index == target) {
            app.selected = target;
            let current = match app.config.view {
                ViewMode::Continuous => app
                    .continuous_zoom
                    .get(&app.images[target].relative_path)
                    .copied()
                    .unwrap_or_default(),
                ViewMode::Single => app.single_zoom,
            };
            let zoom = match action {
                ZoomAction::In => current.step(old.fit, true),
                ZoomAction::Out => current.step(old.fit, false),
                ZoomAction::Reset => Zoom::Scale(1.0),
                ZoomAction::Fit(mode) => {
                    if app.config.fit != mode {
                        app.config.fit = mode;
                        app.config_dirty = true;
                    }
                    Zoom::Fit
                }
            };
            match app.config.view {
                ViewMode::Continuous => {
                    app.continuous_zoom
                        .insert(app.images[target].relative_path.clone(), zoom);
                    app.layout_cache = None;
                }
                ViewMode::Single => app.single_zoom = zoom,
            }
            let updated = cached_layout(app, viewport_size, pixels_per_point);
            if let Some(new) = updated.entries.iter().find(|entry| entry.index == target) {
                let ratio = new.scale / old.scale;
                let max = (updated.size - viewport_size).max(Vec2::ZERO);
                override_offset = Some(vec2(
                    anchored_offset(
                        app.scroll.x,
                        local.x,
                        old.rect.left(),
                        new.rect.left(),
                        ratio,
                        max.x,
                    ),
                    anchored_offset(
                        app.scroll.y,
                        local.y,
                        old.rect.top(),
                        new.rect.top(),
                        ratio,
                        max.y,
                    ),
                ));
            }
        }
    }
    let current = cached_layout(app, viewport_size, pixels_per_point);
    if let Some(index) = app.scroll_to.take() {
        if let Some(entry) = current.entries.iter().find(|entry| entry.index == index) {
            let y = if app.scroll_to_bottom {
                (current.size.y - viewport_size.y).max(0.0)
            } else if app.config.view == ViewMode::Single {
                0.0
            } else {
                (entry.rect.top() - 16.0).max(0.0)
            };
            override_offset = Some(vec2(0.0, y));
        }
        app.scroll_to_bottom = false;
    } else if override_offset.is_none()
        && app.config.view == ViewMode::Continuous
        && let Some((path, old_top)) = &app.scroll_anchor
        && let Some(entry) = current
            .entries
            .iter()
            .find(|entry| app.images[entry.index].relative_path == *path)
    {
        let adjustment = entry.rect.top() - old_top;
        if adjustment.abs() > 0.5 {
            override_offset = Some(app.scroll + vec2(0.0, adjustment));
        }
    }
    let mut area = egui::ScrollArea::both()
        .id_salt("main-viewer")
        .scroll_source(egui::scroll_area::ScrollSource::ALL)
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_drag_cursor(egui::CursorIcon::Grabbing)
        .auto_shrink([false, false]);
    if let Some(offset) = override_offset {
        area = area.scroll_offset(offset);
    }
    let root = app.root.clone();
    let output = area.show_viewport(ui, |ui, viewport| {
        let (_, canvas) = ui.allocate_space(current.size);
        let mut clicked = None;
        let mut image_action = None;
        let mut dimensions_changed = Vec::new();
        for entry in &current.entries[current.visible_range(viewport.expand(120.0))] {
            let file = &app.images[entry.index];
            let rect = entry.rect.translate(canvas.min.to_vec2());
            let response = ui.interact(
                rect,
                ui.make_persistent_id(("viewer-image", &file.relative_path)),
                Sense::click(),
            );
            if let Some(root) = &root
                && let Some(action) = crate::ui::image_context_menu(&response)
            {
                image_action = Some((action, root.join(&file.relative_path)));
            }
            if response.clicked() {
                clicked = Some(entry.index);
            }
            ui.painter().rect_filled(rect, 0.0, Color32::from_gray(27));
            if let Some(root) = &root {
                let path = root.join(&file.relative_path);
                if let Some(image) = app.cache.get_with_priority(
                    &path,
                    Kind::Full,
                    Priority::new(
                        if entry.index == app.selected { 3 } else { 2 },
                        entry.index.abs_diff(app.selected),
                    ),
                ) {
                    if app
                        .dimensions
                        .insert(file.relative_path.clone(), image.original_size)
                        != Some(image.original_size)
                    {
                        dimensions_changed.push(entry.index);
                    }
                    let sample = vec2(image.sample_size[0] as f32, image.sample_size[1] as f32);
                    for tile in &image.tiles {
                        let origin = vec2(tile.origin[0] as f32, tile.origin[1] as f32) / sample;
                        let size = vec2(tile.size[0] as f32, tile.size[1] as f32) / sample;
                        let tile_rect = Rect::from_min_size(
                            rect.min + origin * rect.size(),
                            size * rect.size(),
                        );
                        if ui.is_rect_visible(tile_rect) {
                            ui.painter().image(
                                tile.texture.id(),
                                tile_rect,
                                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                    }
                } else {
                    let error = app.cache.error(&path, Kind::Full).map(str::to_owned);
                    let mut preview_shown = false;
                    if let Some(preview) = app.cache.get(&path, Kind::Thumbnail) {
                        if app
                            .dimensions
                            .insert(file.relative_path.clone(), preview.original_size)
                            != Some(preview.original_size)
                        {
                            dimensions_changed.push(entry.index);
                        }
                        if let Some(tile) = preview.tiles.first() {
                            ui.painter().image(
                                tile.texture.id(),
                                rect,
                                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                            preview_shown = true;
                        }
                    }
                    if let Some(error) = error {
                        let label = if preview_shown {
                            format!("Preview only: {error}")
                        } else {
                            format!("Image unavailable: {error}")
                        };
                        let visible = rect.intersect(ui.clip_rect());
                        ui.painter().text(
                            visible.left_top() + vec2(8.0, 8.0),
                            Align2::LEFT_TOP,
                            label,
                            FontId::default(),
                            Color32::LIGHT_RED,
                        );
                    } else {
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            "Loading…",
                            FontId::default(),
                            Color32::LIGHT_GRAY,
                        );
                    }
                }
            }
            if entry.index == app.selected {
                ui.painter().rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.5, Color32::LIGHT_BLUE),
                    StrokeKind::Outside,
                );
            }
            if app.config.captions {
                ui.painter().text(
                    pos2(rect.center().x, rect.bottom() + 6.0),
                    Align2::CENTER_TOP,
                    file.relative_path.to_string_lossy(),
                    FontId::proportional(11.0),
                    ui.visuals().text_color(),
                );
            }
        }
        (clicked, image_action, dimensions_changed)
    });
    app.scroll = output.state.clamped_offset();
    app.scroll_max = (output.content_size - output.inner_rect.size()).max(Vec2::ZERO);
    app.viewport_rect = output.inner_rect;
    let anchor_index = current
        .entries
        .partition_point(|entry| entry.rect.top() < app.scroll.y);
    let next = current.entries.get(anchor_index);
    let previous = anchor_index
        .checked_sub(1)
        .and_then(|index| current.entries.get(index));
    let anchor = match (previous, next) {
        (Some(previous), Some(next)) => {
            if (previous.rect.top() - app.scroll.y).abs() <= (next.rect.top() - app.scroll.y).abs()
            {
                Some(previous)
            } else {
                Some(next)
            }
        }
        (entry, None) | (None, entry) => entry,
    };
    app.scroll_anchor = anchor.map(|entry| {
        (
            app.images[entry.index].relative_path.clone(),
            entry.rect.top(),
        )
    });
    if let Some((action, path)) = output.inner.1 {
        crate::ui::run_image_action(app, action, &path, ui.ctx());
    }
    if let Some(index) = output.inner.0 {
        app.select(index, false);
    } else if app.config.view == ViewMode::Continuous && override_offset.is_none() {
        let center = app.scroll.y + output.inner_rect.height() * 0.5;
        let next = current
            .entries
            .partition_point(|entry| entry.rect.center().y < center);
        let nearest = current.entries.get(next).map_or_else(
            || current.entries.last(),
            |entry| {
                Some(
                    next.checked_sub(1)
                        .and_then(|index| current.entries.get(index))
                        .filter(|previous| {
                            (previous.rect.center().y - center).abs()
                                <= (entry.rect.center().y - center).abs()
                        })
                        .unwrap_or(entry),
                )
            },
        );
        if let Some(entry) = nearest {
            app.selected = entry.index;
        }
    }
    if !output.inner.2.is_empty() {
        drop(current);
        refresh_layout_images(app, output.inner.2);
        ui.ctx().request_repaint();
    }
}

pub fn selected_percentage(
    app: &ViewerApp,
    viewport: Vec2,
    pixels_per_point: f32,
) -> Option<(f32, bool)> {
    app.images.get(app.selected)?;
    let (_, fit, zoom) = image_scale(app, app.selected, viewport, pixels_per_point);
    Some((zoom.scale(fit) * 100.0, zoom == Zoom::Fit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_app;

    fn frame(ctx: &egui::Context, app: &mut ViewerApp, mut events: Vec<egui::Event>, ctrl: bool) {
        events.insert(
            0,
            egui::Event::ModifiersChanged(egui::Modifiers {
                ctrl,
                ..Default::default()
            }),
        );
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| show(app, ui));
        output.textures_delta.clear();
    }

    #[test]
    fn visible_range_only_selects_intersecting_entries() {
        let layout = Layout {
            entries: (0..5)
                .map(|index| Entry {
                    index,
                    rect: Rect::from_min_size(pos2(0.0, index as f32 * 100.0), vec2(50.0, 80.0)),
                    fit: 1.0,
                    scale: 1.0,
                })
                .collect(),
            size: vec2(50.0, 480.0),
        };

        assert_eq!(
            layout.visible_range(Rect::from_min_max(pos2(0.0, 90.0), pos2(50.0, 215.0))),
            1..3
        );
    }

    #[test]
    fn preload_prioritizes_current_then_nearest_neighbors() {
        let indices = preload_indices(30, 80, 12);
        assert_eq!(indices.len(), 25);
        assert_eq!(&indices[..5], &[30, 31, 29, 32, 28]);
        assert_eq!(indices[indices.len() - 2..], [42, 18]);
        assert_eq!(preload_indices(0, 3, 12), [0, 1, 2]);
        let requests = preload_requests(30, 80);
        let full: Vec<_> = requests
            .iter()
            .filter(|(_, kind, _)| *kind == Kind::Full)
            .map(|(index, _, _)| *index)
            .collect();
        let thumbs: Vec<_> = requests
            .iter()
            .filter(|(_, kind, _)| *kind == Kind::Thumbnail)
            .map(|(index, _, _)| *index)
            .collect();
        assert_eq!(full, [30, 31, 29, 32, 28]);
        assert_eq!(thumbs, indices);
    }

    #[test]
    fn selected_percentage_matches_layout_for_all_fit_modes() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        app.selected = 1;
        let viewport = vec2(640.0, 480.0);
        for view in [ViewMode::Single, ViewMode::Continuous] {
            app.config.view = view;
            for fit in [
                FitMode::Screen,
                FitMode::Width,
                FitMode::Height,
                FitMode::Original,
            ] {
                app.config.fit = fit;
                let expected = layout(&app, viewport, 2.0);
                let entry = expected
                    .entries
                    .iter()
                    .find(|entry| entry.index == 1)
                    .unwrap();
                assert_eq!(
                    selected_percentage(&app, viewport, 2.0),
                    Some((entry.scale * 100.0, true))
                );
            }
        }
    }

    #[test]
    fn cached_layout_reuses_results_and_invalidates_on_zoom_and_sort() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["b.png", "a.png"]);
        let viewport = vec2(640.0, 480.0);
        let first = cached_layout(&mut app, viewport, 1.0);
        let reused = cached_layout(&mut app, viewport, 1.0);
        assert!(std::sync::Arc::ptr_eq(&first, &reused));
        app.sort();
        let sorted = cached_layout(&mut app, viewport, 1.0);
        assert!(!std::sync::Arc::ptr_eq(&first, &sorted));
        app.config.fit = FitMode::Width;
        let changed = cached_layout(&mut app, viewport, 1.0);
        assert!(!std::sync::Arc::ptr_eq(&sorted, &changed));
    }

    #[test]
    fn distant_preload_does_not_insert_dimensions() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("viewer-preload-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("d.png");
        image::RgbaImage::new(16, 8).save(&path).unwrap();
        let mut app = test_app(&ctx, &["a.png", "b.png", "c.png", "d.png"]);
        app.config.view = ViewMode::Single;
        app.root = Some(root.clone());
        app.dimensions.clear();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            app.cache.poll(&ctx);
            if app
                .cache
                .get(&path, Kind::Thumbnail)
                .is_some_and(|image| !image.tiles.is_empty())
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        frame(&ctx, &mut app, vec![], false);
        assert!(!app.dimensions.contains_key(std::path::Path::new("d.png")));
        drop(app);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn continuous_zoom_changes_only_selected_image() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        frame(&ctx, &mut app, vec![], false);
        app.select(0, false);
        app.zoom_action = Some((ZoomAction::In, None));
        frame(&ctx, &mut app, vec![], false);
        assert!(matches!(
            app.continuous_zoom.get(std::path::Path::new("a.png")),
            Some(Zoom::Scale(_))
        ));
        assert!(
            !app.continuous_zoom
                .contains_key(std::path::Path::new("b.png"))
        );
    }

    #[test]
    fn primary_drag_pans_in_both_view_modes() {
        for mode in [ViewMode::Single, ViewMode::Continuous] {
            let ctx = egui::Context::default();
            let mut app = test_app(&ctx, &["a.png", "b.png"]);
            app.config.view = mode;
            app.single_zoom = Zoom::Scale(2.0);
            app.continuous_zoom.insert("a.png".into(), Zoom::Scale(2.0));
            frame(&ctx, &mut app, vec![], false);
            let start = app.viewport_rect.center();
            frame(
                &ctx,
                &mut app,
                vec![egui::Event::PointerMoved(start)],
                false,
            );
            frame(
                &ctx,
                &mut app,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton {
                        pos: start,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                false,
            );
            frame(
                &ctx,
                &mut app,
                vec![egui::Event::PointerMoved(start - vec2(80.0, 60.0))],
                false,
            );
            frame(
                &ctx,
                &mut app,
                vec![egui::Event::PointerMoved(start - vec2(120.0, 90.0))],
                false,
            );
            assert!(
                app.scroll.x > 0.0 && app.scroll.y > 0.0,
                "{mode:?}: {:?}",
                app.scroll
            );
            assert!(app.scroll.x <= app.scroll_max.x && app.scroll.y <= app.scroll_max.y);
        }
    }

    #[test]
    fn clicking_an_image_still_selects_it() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        app.continuous_zoom.insert("a.png".into(), Zoom::Scale(0.2));
        app.continuous_zoom.insert("b.png".into(), Zoom::Scale(0.2));
        frame(&ctx, &mut app, vec![], false);
        assert_eq!(app.selected, 1);
        let view = layout(&app, vec2(800.0, 600.0), 1.0);
        let point = app.viewport_rect.min + view.entries[0].rect.center().to_vec2();
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerMoved(point)],
            false,
        );
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut app,
                vec![egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                false,
            );
        }
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn ctrl_wheel_zoom_changes_image_scale_without_changing_gui_scale() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png"]);
        app.config.view = ViewMode::Single;
        frame(&ctx, &mut app, vec![], false);
        let pointer = app.viewport_rect.center();
        let scale = ctx.zoom_factor();
        let modifiers = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, 1.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers,
                },
            ],
            true,
        );
        assert!(matches!(app.single_zoom, Zoom::Scale(_)));
        assert_eq!(ctx.zoom_factor(), scale);
    }

    #[test]
    fn original_size_uses_physical_pixels_on_hidpi_displays() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png"]);
        app.config.view = ViewMode::Single;
        app.single_zoom = Zoom::Scale(1.0);
        let result = layout(&app, vec2(400.0, 300.0), 2.0);
        assert_eq!(result.entries[0].rect.size(), vec2(500.0, 400.0));
        assert_eq!(result.entries[0].scale, 1.0);
    }

    #[test]
    fn wheel_zoom_keeps_point_under_cursor_when_scrollable() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png"]);
        app.config.view = ViewMode::Single;
        app.single_zoom = Zoom::Scale(1.0);
        frame(&ctx, &mut app, vec![], false);
        let pointer = app.viewport_rect.min + vec2(300.0, 200.0);
        let local = pointer - app.viewport_rect.min;
        let viewport = vec2(800.0, 600.0);
        let old = layout(&app, viewport, 1.0);
        let old_point =
            (app.scroll + local - old.entries[0].rect.min.to_vec2()) / old.entries[0].scale;
        let modifiers = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, 1.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers,
                },
            ],
            true,
        );
        let new = layout(&app, viewport, 1.0);
        let new_point =
            (app.scroll + local - new.entries[0].rect.min.to_vec2()) / new.entries[0].scale;
        assert!(
            (old_point - new_point).length() < 2.0,
            "{old_point:?} != {new_point:?}"
        );
    }

    #[test]
    fn scrolling_beyond_single_image_navigates_at_the_boundary() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        app.config.view = ViewMode::Single;
        frame(&ctx, &mut app, vec![], false);
        assert!(app.scroll_max.y <= 2.0, "max scroll: {:?}", app.scroll_max);
        let pointer = app.viewport_rect.center();
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, -1.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            false,
        );
        assert_eq!(app.selected, 1);
    }
}
