use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, Vec2};

use crate::config::{Config, FitMode, ViewMode};
use crate::filesystem::{self, ImageFile, ScanResult};
use crate::image_cache::ImageCache;
use crate::sorting::{self, SortMode};
use crate::watcher::{FolderWatcher, Message as WatchMessage};
use crate::zoom::Zoom;

struct ConfigWriter {
    sender: Option<mpsc::Sender<Config>>,
    errors: mpsc::Receiver<String>,
    thread: Option<JoinHandle<()>>,
}

impl ConfigWriter {
    fn new(path: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel::<Config>();
        let (error_sender, errors) = mpsc::channel();
        let thread = thread::spawn(move || {
            while let Ok(mut config) = receiver.recv() {
                for newer in receiver.try_iter() {
                    config = newer;
                }
                if let Err(error) = config.save(&path) {
                    let _ = error_sender.send(error);
                }
            }
        });
        Self {
            sender: Some(sender),
            errors,
            thread: Some(thread),
        }
    }

    fn save(&self, config: Config) -> Result<(), String> {
        self.sender
            .as_ref()
            .ok_or("Configuration writer stopped")?
            .send(config)
            .map_err(|error| format!("Configuration writer stopped: {error}"))
    }
}

impl Drop for ConfigWriter {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("Configuration writer thread failed");
        }
        while let Ok(error) = self.errors.try_recv() {
            eprintln!("{error}");
        }
    }
}

pub struct ViewerApp {
    pub config: Config,
    saved_config: Config,
    writer: Option<ConfigWriter>,
    pub images: Vec<ImageFile>,
    pub selected: usize,
    pub root: Option<PathBuf>,
    pub cache: ImageCache,
    pub dimensions: HashMap<PathBuf, [u32; 2]>,
    pub continuous_zoom: HashMap<PathBuf, Zoom>,
    pub single_zoom: Zoom,
    pub scroll: Vec2,
    pub scroll_max: Vec2,
    pub scroll_to: Option<usize>,
    pub scroll_to_bottom: bool,
    pub scroll_anchor: Option<(PathBuf, f32)>,
    pub last_boundary_time: f64,
    pub zoom_action: Option<(ZoomAction, Option<Pos2>)>,
    pub viewport_rect: egui::Rect,
    pub status: String,
    pub config_error: Option<String>,
    pub startup_error: Option<String>,
    pub scanning: bool,
    pub choose_on_start: bool,
    pub dragging: Option<usize>,
    pub fullscreen: bool,
    watcher: Option<FolderWatcher>,
    watch_pending: Option<Instant>,
    scan_generation: Arc<AtomicU64>,
    scan_sender: mpsc::Sender<(u64, ScanResult)>,
    scan_receiver: mpsc::Receiver<(u64, ScanResult)>,
    scan_thread: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy)]
pub enum ZoomAction {
    In,
    Out,
    Reset,
    Fit(FitMode),
}

impl ViewerApp {
    pub fn new(ctx: &Context) -> Self {
        ctx.options_mut(|options| {
            options.zoom_with_keyboard = false;
            options.input_options.zoom_modifier = egui::Modifiers::CTRL;
        });
        let path = Config::path();
        let (config, writer, config_error) = match path {
            Ok(path) => match Config::load(&path) {
                Ok(config) => (config, Some(ConfigWriter::new(path)), None),
                Err(error) => (Config::default(), None, Some(error)),
            },
            Err(error) => (Config::default(), None, Some(error)),
        };
        let downloads =
            directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_owned));
        let root = filesystem::fallback_folder(config.last_folder.as_deref(), downloads.as_deref());
        let (scan_sender, scan_receiver) = mpsc::channel();
        let mut app = Self {
            saved_config: config.clone(),
            config,
            writer,
            images: Vec::new(),
            selected: 0,
            root,
            cache: ImageCache::new(ctx),
            dimensions: HashMap::new(),
            continuous_zoom: HashMap::new(),
            single_zoom: Zoom::Fit,
            scroll: Vec2::ZERO,
            scroll_max: Vec2::ZERO,
            scroll_to: None,
            scroll_to_bottom: false,
            scroll_anchor: None,
            last_boundary_time: f64::NEG_INFINITY,
            zoom_action: None,
            viewport_rect: egui::Rect::NOTHING,
            status: "Ready".into(),
            config_error,
            startup_error: None,
            scanning: false,
            choose_on_start: false,
            dragging: None,
            fullscreen: false,
            watcher: None,
            watch_pending: None,
            scan_generation: Arc::new(AtomicU64::new(0)),
            scan_sender,
            scan_receiver,
            scan_thread: None,
        };
        if app.root.is_some() {
            app.configure_watcher(ctx);
            app.rescan(ctx);
        } else {
            app.choose_on_start = true;
        }
        app
    }

    pub fn choose_folder(&mut self, ctx: &Context) {
        let mut dialog = rfd::FileDialog::new().set_title("Choose an image folder");
        if let Some(root) = &self.root {
            dialog = dialog.set_directory(root);
        }
        if let Some(folder) = dialog.pick_folder() {
            self.root = Some(folder.clone());
            self.config.last_folder = Some(folder);
            self.images.clear();
            self.dimensions.clear();
            self.selected = 0;
            self.scroll = Vec2::ZERO;
            self.scroll_anchor = None;
            self.continuous_zoom.clear();
            self.single_zoom = Zoom::Fit;
            self.configure_watcher(ctx);
            self.rescan(ctx);
        }
    }

    pub fn rescan(&mut self, ctx: &Context) {
        let Some(root) = self.root.clone() else {
            self.choose_folder(ctx);
            return;
        };
        let generation = self.scan_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let current = Arc::clone(&self.scan_generation);
        let sender = self.scan_sender.clone();
        let recursive = self.config.recursive;
        let ctx = ctx.clone();
        self.scanning = true;
        self.cache.clear();
        self.status = format!("Scanning {}…", root.display());
        let worker = thread::Builder::new()
            .name("image-scan".into())
            .spawn(move || {
                let result = filesystem::scan_until_cancelled(&root, recursive, || {
                    current.load(Ordering::Relaxed) != generation
                });
                if let Some(result) = result {
                    let _ = sender.send((generation, result));
                    ctx.request_repaint();
                }
            });
        match worker {
            Ok(worker) => self.scan_thread = Some(worker),
            Err(error) => {
                self.scanning = false;
                self.status = format!("Could not start folder scan: {error}");
            }
        }
    }

    pub fn poll(&mut self, ctx: &Context) {
        self.cache.poll(ctx);
        while let Ok((generation, result)) = self.scan_receiver.try_recv() {
            if generation != self.scan_generation.load(Ordering::Relaxed) {
                continue;
            }
            let selected_path = self.selected_path().map(Path::to_owned);
            self.images = result.images;
            let present: std::collections::HashSet<&Path> = self
                .images
                .iter()
                .map(|file| file.relative_path.as_path())
                .collect();
            self.dimensions
                .retain(|path, _| present.contains(path.as_path()));
            self.continuous_zoom
                .retain(|path, _| present.contains(path.as_path()));
            self.sort();
            self.selected = selected_path
                .as_deref()
                .and_then(|path| {
                    self.images
                        .iter()
                        .position(|file| file.relative_path == path)
                })
                .unwrap_or(0);
            self.scanning = false;
            self.status = if result.errors.is_empty() {
                format!("{} images found", self.images.len())
            } else {
                format!(
                    "{} images found; {} scan error(s): {}",
                    self.images.len(),
                    result.errors.len(),
                    result.errors[0]
                )
            };
        }
        if self
            .scan_thread
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            && let Some(worker) = self.scan_thread.take()
            && worker.join().is_err()
        {
            self.scanning = false;
            self.status = "Folder scan failed unexpectedly".into();
        }
        if let Some(writer) = &self.writer {
            while let Ok(error) = writer.errors.try_recv() {
                self.config_error = Some(error);
            }
        }
        if let Some(watcher) = &self.watcher {
            loop {
                match watcher.try_recv() {
                    Ok(Some(WatchMessage::Changed)) => self.watch_pending = Some(Instant::now()),
                    Ok(Some(WatchMessage::Ready)) => {
                        self.status = "Watching folder for changes".into()
                    }
                    Ok(Some(WatchMessage::Error(error))) | Err(error) => {
                        self.status = error;
                        break;
                    }
                    Ok(None) => break,
                }
            }
        }
        if let Some(since) = self.watch_pending {
            let delay = Duration::from_millis(600);
            if since.elapsed() >= delay && !self.scanning {
                self.watch_pending = None;
                self.rescan(ctx);
            } else {
                ctx.request_repaint_after(
                    delay
                        .saturating_sub(since.elapsed())
                        .max(Duration::from_millis(100)),
                );
            }
        }
    }

    pub fn configure_watcher(&mut self, ctx: &Context) {
        if !self.config.watch_files || self.root.is_none() {
            self.watcher = None;
            self.watch_pending = None;
            return;
        }
        let watcher = self
            .watcher
            .get_or_insert_with(|| FolderWatcher::new(ctx.clone()));
        let target = self.root.clone().map(|root| (root, self.config.recursive));
        if let Err(error) = watcher.configure(target) {
            self.status = error;
        }
    }

    pub fn persist(&mut self) {
        if self.config != self.saved_config
            && let Some(writer) = &self.writer
        {
            match writer.save(self.config.clone()) {
                Ok(()) => self.saved_config = self.config.clone(),
                Err(error) => self.status = error,
            }
        }
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.images
            .get(self.selected)
            .map(|file| file.relative_path.as_path())
    }

    pub fn sort(&mut self) {
        let selected = self.selected_path().map(Path::to_owned);
        let manual = self
            .root
            .as_ref()
            .and_then(|root| self.config.manual_orders.get(root))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        sorting::sort(&mut self.images, self.config.sort, manual);
        if let Some(path) = selected {
            self.selected = self
                .images
                .iter()
                .position(|file| file.relative_path == path)
                .unwrap_or(0);
        }
    }

    pub fn select(&mut self, index: usize, scroll: bool) {
        if index >= self.images.len() {
            return;
        }
        if index != self.selected && self.config.view == ViewMode::Single {
            if self.config.reset_zoom_on_navigation {
                self.single_zoom = Zoom::Fit;
            }
            self.scroll = Vec2::ZERO;
        }
        self.selected = index;
        if scroll || self.config.view == ViewMode::Single {
            self.scroll_to = Some(index);
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if !self.images.is_empty() {
            let index = self
                .selected
                .saturating_add_signed(delta)
                .min(self.images.len() - 1);
            self.select(index, true);
        }
    }

    pub fn reorder(&mut self, from: usize, to: usize, after: bool) {
        if from >= self.images.len() || to >= self.images.len() || from == to {
            return;
        }
        if self.images[from].relative_path.parent() != self.images[to].relative_path.parent() {
            self.status = "Images can only be moved within their folder".into();
            return;
        }
        let selected = self.selected_path().map(Path::to_owned);
        let item = self.images.remove(from);
        let mut target = to + usize::from(after);
        if from < target {
            target -= 1;
        }
        self.images.insert(target, item);
        if let Some(path) = selected {
            self.selected = self
                .images
                .iter()
                .position(|file| file.relative_path == path)
                .unwrap_or(0);
        }
        if let Some(root) = &self.root {
            self.config.manual_orders.insert(
                root.clone(),
                self.images
                    .iter()
                    .map(|file| file.relative_path.clone())
                    .collect(),
            );
            self.config.sort = SortMode::Manual;
            self.status = "Manual order updated".into();
        }
    }
}

impl eframe::App for ViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if self.choose_on_start {
            self.choose_on_start = false;
            self.choose_folder(&ctx);
        }

        crate::ui::show(self, ui);
        self.persist();
    }
}

#[cfg(test)]
pub(crate) fn test_app(ctx: &Context, paths: &[&str]) -> ViewerApp {
    let config = Config::default();
    let images: Vec<ImageFile> = paths
        .iter()
        .map(|path| ImageFile {
            relative_path: PathBuf::from(path),
            size: 0,
            modified: None,
        })
        .collect();
    let dimensions = images
        .iter()
        .map(|image| (image.relative_path.clone(), [1000, 800]))
        .collect();
    let (scan_sender, scan_receiver) = mpsc::channel();
    ViewerApp {
        saved_config: config.clone(),
        config,
        writer: None,
        images,
        selected: 0,
        root: None,
        cache: ImageCache::new(ctx),
        dimensions,
        continuous_zoom: HashMap::new(),
        single_zoom: Zoom::Fit,
        scroll: Vec2::ZERO,
        scroll_max: Vec2::ZERO,
        scroll_to: None,
        scroll_to_bottom: false,
        scroll_anchor: None,
        last_boundary_time: f64::NEG_INFINITY,
        zoom_action: None,
        viewport_rect: egui::Rect::NOTHING,
        status: String::new(),
        config_error: None,
        startup_error: None,
        scanning: false,
        choose_on_start: false,
        dragging: None,
        fullscreen: false,
        watcher: None,
        watch_pending: None,
        scan_generation: Arc::new(AtomicU64::new(0)),
        scan_sender,
        scan_receiver,
        scan_thread: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_reordering_preserves_selection_and_folder_groups() {
        let ctx = Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png", "sub/c.png"]);
        app.root = Some(PathBuf::from("root"));
        app.select(0, false);
        app.reorder(0, 1, true);
        assert_eq!(app.selected_path(), Some(Path::new("a.png")));
        assert_eq!(app.images[0].relative_path, Path::new("b.png"));
        assert_eq!(app.config.sort, SortMode::Manual);
        assert_eq!(
            app.config.manual_orders[Path::new("root")],
            [
                PathBuf::from("b.png"),
                PathBuf::from("a.png"),
                PathBuf::from("sub/c.png")
            ]
        );
        app.reorder(1, 2, true);
        assert_eq!(app.selected_path(), Some(Path::new("a.png")));
        assert_eq!(app.images[2].relative_path, Path::new("sub/c.png"));
    }

    #[test]
    fn single_image_zoom_can_be_preserved_or_reset_on_navigation() {
        let ctx = Context::default();
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        app.config.view = ViewMode::Single;
        app.single_zoom = Zoom::Scale(2.0);
        app.select(1, false);
        assert_eq!(app.single_zoom, Zoom::Scale(2.0));
        app.config.reset_zoom_on_navigation = true;
        app.select(0, false);
        assert_eq!(app.single_zoom, Zoom::Fit);
    }
}
