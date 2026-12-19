use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Shape, vec2};

use crate::app::test_app;
use crate::config::ViewMode;
use crate::image_cache::Kind;

#[test]
fn loaded_image_is_painted_by_the_native_viewer() {
    let root = std::env::temp_dir().join(format!("viewer-render-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("image.png");
    image::RgbaImage::from_pixel(16, 8, image::Rgba([255, 0, 0, 255]))
        .save(&path)
        .unwrap();
    let ctx = egui::Context::default();
    let mut app = test_app(&ctx, &["image.png"]);
    app.root = Some(root.clone());
    app.config.toolbar = false;
    app.config.sidebar = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    let texture = loop {
        app.cache.poll(&ctx);
        if let Some(image) = app.cache.get(&path, Kind::Full)
            && let Some(tile) = image.tiles.first()
        {
            break tile.texture.id();
        }

        assert!(app.cache.error(&path, Kind::Full).is_none());
        assert!(Instant::now() < deadline, "image load timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        },
        |ui| crate::ui::show(&mut app, ui),
    );
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape, Shape::Mesh(mesh) if mesh.texture_id == texture
    )));
    output.textures_delta.clear();
    drop(app);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn single_view_paints_loaded_images_at_final_position_immediately() {
    let root = std::env::temp_dir().join(format!("viewer-single-position-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let paths = [root.join("wide.png"), root.join("tall.png")];
    image::RgbaImage::new(800, 200).save(&paths[0]).unwrap();
    image::RgbaImage::new(200, 800).save(&paths[1]).unwrap();
    let ctx = egui::Context::default();
    let mut app = test_app(&ctx, &["wide.png", "tall.png"]);
    app.root = Some(root.clone());
    app.config.view = ViewMode::Single;
    app.config.toolbar = false;
    app.config.sidebar = false;
    app.config.status_bar = false;
    app.dimensions.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut textures = Vec::new();
    for path in &paths {
        loop {
            app.cache.poll(&ctx);
            if let Some(tile) = app
                .cache
                .get(path, Kind::Full)
                .and_then(|image| image.tiles.first())
            {
                textures.push(tile.texture.id());
                break;
            }
            assert!(app.cache.error(path, Kind::Full).is_none());
            assert!(Instant::now() < deadline, "image load timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    for (index, texture) in textures.into_iter().enumerate() {
        app.select(index, true);
        let mut positions = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| crate::ui::show(&mut app, ui),
            );
            let rect = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh) if mesh.texture_id == texture => Some(mesh.calc_bounds()),
                    _ => None,
                })
                .expect("image was not painted");
            positions.push(rect);
            output.textures_delta.clear();
        }
        assert_eq!(
            positions[0], positions[1],
            "image moved after its first frame"
        );
        assert!(
            (positions[0].center().y - (app.viewport_rect.center().y - 14.0)).abs() < 1.0,
            "image was not vertically positioned for its caption: {:?}",
            positions[0]
        );
    }
    drop(app);
    for path in paths {
        std::fs::remove_file(path).unwrap();
    }
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn single_view_places_image_correctly_when_decode_finishes_after_loading_frame() {
    let root = std::env::temp_dir().join(format!("viewer-delayed-position-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("wide.png");
    image::RgbaImage::new(800, 200).save(&path).unwrap();
    let ctx = egui::Context::default();
    let mut app = test_app(&ctx, &["wide.png"]);
    app.root = Some(root.clone());
    app.config.view = ViewMode::Single;
    app.config.toolbar = false;
    app.config.sidebar = false;
    app.config.status_bar = false;
    app.dimensions.clear();
    app.select(0, true);
    let input = || egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        ..Default::default()
    };
    let mut loading = ctx.run_ui(input(), |ui| crate::ui::show(&mut app, ui));
    loading.textures_delta.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    let texture = loop {
        app.cache.poll(&ctx);
        if let Some(tile) = app
            .cache
            .get(&path, Kind::Full)
            .and_then(|image| image.tiles.first())
        {
            break tile.texture.id();
        }
        assert!(app.cache.error(&path, Kind::Full).is_none());
        assert!(Instant::now() < deadline, "image load timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut positions = Vec::new();
    for _ in 0..2 {
        let mut output = ctx.run_ui(input(), |ui| crate::ui::show(&mut app, ui));
        positions.push(
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh) if mesh.texture_id == texture => Some(mesh.calc_bounds()),
                    _ => None,
                })
                .expect("image was not painted"),
        );
        output.textures_delta.clear();
    }
    assert_eq!(positions[0], positions[1], "image moved after loading");
    assert!((positions[0].center().y - (app.viewport_rect.center().y - 14.0)).abs() < 1.0);
    drop(app);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
