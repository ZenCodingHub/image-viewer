use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Shape, vec2};

use crate::app::test_app;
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
