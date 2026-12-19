#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod filesystem;
mod image_cache;
#[cfg(test)]
mod render_tests;
mod sorting;
mod startup;
#[cfg(test)]
mod tests;
mod ui;
mod viewer;
mod watcher;
#[cfg(test)]
mod watcher_tests;
mod zoom;

use startup::{PlatformStartup, StartupManager};

#[cfg(windows)]
const ICON: &[u8] = include_bytes!("..\\imgs\\icon.png");
#[cfg(not(windows))]
const ICON: &[u8] = include_bytes!("../imgs/icon.png");

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(process_id: u32) -> i32;
}

fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        let _ = AttachConsole(u32::MAX);
    }
}

fn main() {
    attach_parent_console();
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--on-startup-toggle")
    {
        match PlatformStartup.toggle() {
            Ok(enabled) => {
                println!("Startup {}", if enabled { "enabled" } else { "disabled" });
            }
            Err(error) => {
                eprintln!("Could not toggle startup: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 800.0])
        .with_min_inner_size([480.0, 320.0]);

    match image::load_from_memory(ICON) {
        Ok(image) => {
            let rgba = image.into_rgba8();

            viewport = viewport.with_icon(egui::IconData {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            });
        }
        Err(error) => {
            eprintln!("Could not load application icon: {error}");
        }
    }

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport,
        ..Default::default()
    };

    if let Err(error) = eframe::run_native(
        "Image Viewer",
        options,
        Box::new(|creation| Ok(Box::new(app::ViewerApp::new(&creation.egui_ctx)))),
    ) {
        eprintln!("Could not start image viewer: {error}");
        std::process::exit(1);
    }
}
