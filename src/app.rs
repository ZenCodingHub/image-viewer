use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, Vec2};

use crate::config::{Config, FitMode, ViewMode};
use crate::filesystem::{self, ImageFile, ScanEvent};
use crate::image_cache::{self, ImageCache};
use crate::sorting::{self, SortMode};
use crate::watcher::{FolderWatcher, Message as WatchMessage};
use crate::zoom::Zoom;

type CopyResult = (Option<arboard::Clipboard>, Result<(), String>);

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
    pub(crate) config_dirty: bool,
    writer: Option<ConfigWriter>,
    pub images: Vec<ImageFile>,
    pub(crate) sidebar_folder_starts: Vec<usize>,
    pub(crate) sidebar_prefix_groups: Vec<usize>,
    pub(crate) layout_cache: Option<crate::viewer::LayoutCache>,
    manual_ranks: HashMap<PathBuf, usize>,
    manual_ranks_root: Option<PathBuf>,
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
    pub operation_error: Option<String>,
    pub scanning: bool,
    pub dragging: Option<usize>,
    pub fullscreen: bool,
    watcher: Option<FolderWatcher>,
    watch_pending: Option<Instant>,
    scan_generation: Arc<AtomicU64>,
    scan_sender: mpsc::SyncSender<(u64, ScanEvent)>,
    scan_receiver: mpsc::Receiver<(u64, ScanEvent)>,
    scan_thread: Option<JoinHandle<()>>,
    retired_scan_threads: Vec<JoinHandle<()>>,
    scan_errors: Vec<String>,
    scan_selection: Option<PathBuf>,
    scan_replaced_images: bool,
    clipboard: Option<arboard::Clipboard>,
    copy_receiver: Option<mpsc::Receiver<CopyResult>>,
    open_receiver: Option<mpsc::Receiver<Result<(), String>>>,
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
        Self::from_config(ctx, config, writer, config_error)
    }

    fn from_config(
        ctx: &Context,
        config: Config,
        writer: Option<ConfigWriter>,
        config_error: Option<String>,
    ) -> Self {
        let (scan_sender, scan_receiver) = mpsc::sync_channel(filesystem::SCAN_CHANNEL_CAPACITY);
        let mut app = Self {
            config_dirty: false,
            config,
            writer,
            images: Vec::new(),
            sidebar_folder_starts: Vec::new(),
            sidebar_prefix_groups: Vec::new(),
            layout_cache: None,
            manual_ranks: HashMap::new(),
            manual_ranks_root: None,
            selected: 0,
            root: None,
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
            operation_error: None,
            scanning: false,
            dragging: None,
            fullscreen: false,
            watcher: None,
            watch_pending: None,
            scan_generation: Arc::new(AtomicU64::new(0)),
            scan_sender,
            scan_receiver,
            scan_thread: None,
            retired_scan_threads: Vec::new(),
            scan_errors: Vec::new(),
            scan_selection: None,
            scan_replaced_images: false,
            clipboard: None,
            copy_receiver: None,
            open_receiver: None,
        };
        ctx.set_theme(app.config.theme);
        if app.config.open_previous_folder
            && let Some(folder) = app
                .config
                .last_folder
                .clone()
                .filter(|folder| filesystem::accessible_folder(folder))
        {
            app.open_image_folder(folder, ctx);
        }
        app
    }

    pub fn choose_folder(&mut self, ctx: &Context) {
        let mut dialog = rfd::FileDialog::new().set_title("Choose an image folder");
        let downloads =
            directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_owned));
        let previous = self.root.as_deref().or(self.config.last_folder.as_deref());
        if let Some(folder) = filesystem::fallback_folder(previous, downloads.as_deref()) {
            dialog = dialog.set_directory(folder);
        }
        if let Some(folder) = dialog.pick_folder() {
            self.open_image_folder(folder, ctx);
        }
    }

    pub fn open_image_folder(&mut self, folder: PathBuf, ctx: &Context) {
        self.root = Some(folder.clone());
        if self.config.last_folder.as_ref() != Some(&folder) {
            self.config.last_folder = Some(folder);
            self.config_dirty = true;
        }
        self.images.clear();
        self.sidebar_folder_starts.clear();
        self.sidebar_prefix_groups.clear();
        self.layout_cache = None;
        self.manual_ranks_root = None;
        self.manual_ranks.clear();
        self.dimensions.clear();
        self.selected = 0;
        self.scroll = Vec2::ZERO;
        self.scroll_anchor = None;
        self.continuous_zoom.clear();
        self.single_zoom = Zoom::Fit;
        self.configure_watcher(ctx);
        self.rescan(ctx);
    }

    pub fn rescan(&mut self, ctx: &Context) {
        let Some(root) = self.root.clone() else {
            self.choose_folder(ctx);
            return;
        };
        let generation = self.scan_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let current = Arc::clone(&self.scan_generation);
        let sender = self.scan_sender.clone();
        let recursive = self.config.recursive;
        let ctx = ctx.clone();
        self.scan_selection = self.selected_path().map(Path::to_owned);
        self.scan_errors.clear();
        self.scan_replaced_images = false;
        self.scanning = true;
        self.cache.clear();
        self.status = format!("Scanning {}…", root.display());
        let worker = thread::Builder::new()
            .name("image-scan".into())
            .spawn(move || {
                filesystem::scan_in_batches_until_cancelled(
                    &root,
                    recursive,
                    filesystem::SCAN_BATCH_SIZE,
                    || current.load(Ordering::Acquire) != generation,
                    |event| {
                        let sent = sender.send((generation, event)).is_ok();
                        ctx.request_repaint();
                        sent
                    },
                );
            });
        match worker {
            Ok(worker) => {
                // The previous scan is cancelled by the generation bump; keep
                // its handle so it can be joined instead of detached.
                if let Some(previous) = self.scan_thread.replace(worker) {
                    self.retired_scan_threads.push(previous);
                }
            }
            Err(error) => {
                self.scanning = false;
                self.status = format!("Could not start folder scan: {error}");
            }
        }
    }

    pub fn poll(&mut self, ctx: &Context) {
        self.cache.poll(ctx);
        if let Some(receiver) = &self.copy_receiver {
            match receiver.try_recv() {
                Ok((clipboard, result)) => {
                    self.copy_receiver = None;
                    self.clipboard = clipboard;
                    match result {
                        Ok(()) => self.status = "Image copied to clipboard".into(),
                        Err(error) => {
                            self.operation_error = Some(format!("Could not copy image: {error}"))
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.copy_receiver = None;
                    self.operation_error = Some("Image copy worker stopped unexpectedly".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(receiver) = &self.open_receiver {
            match receiver.try_recv() {
                Ok(result) => {
                    self.open_receiver = None;
                    if let Err(error) = result {
                        self.operation_error = Some(error);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.open_receiver = None;
                    self.operation_error = Some("Folder opener stopped unexpectedly".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        while let Ok((generation, event)) = self.scan_receiver.try_recv() {
            if generation != self.scan_generation.load(Ordering::Acquire) {
                continue;
            }
            match event {
                ScanEvent::Batch(batch) => {
                    self.scan_errors.extend(batch.errors);
                    if !batch.images.is_empty() {
                        if !self.scan_replaced_images {
                            self.images.clear();
                            self.scan_replaced_images = true;
                        }
                        if self.scan_replaced_images {
                            // Merge the sorted batch into the sorted collection
                            // instead of re-sorting everything per batch.
                            sorting::merge_sorted(
                                &mut self.images,
                                batch.images,
                                self.config.sort,
                                &self.manual_ranks,
                            );
                            self.layout_cache = None;
                        } else {
                            self.images = batch.images;
                            self.sort();
                        }
                        self.rebuild_sidebar_folder_starts();
                        self.restore_scan_selection();
                    }
                    self.status = format!(
                        "{} images found; scanning…",
                        if self.scan_replaced_images {
                            self.images.len()
                        } else {
                            0
                        }
                    );
                }
                ScanEvent::Complete => {
                    if !self.scan_replaced_images {
                        self.images.clear();
                        self.sort();
                    }
                    let present: std::collections::HashSet<&Path> = self
                        .images
                        .iter()
                        .map(|file| file.relative_path.as_path())
                        .collect();
                    self.dimensions
                        .retain(|path, _| present.contains(path.as_path()));
                    self.continuous_zoom
                        .retain(|path, _| present.contains(path.as_path()));
                    self.rebuild_sidebar_folder_starts();
                    self.restore_scan_selection();
                    self.scanning = false;
                    self.status = if self.scan_errors.is_empty() {
                        format!("{} images found", self.images.len())
                    } else {
                        format!(
                            "{} images found; {} scan error(s): {}",
                            self.images.len(),
                            self.scan_errors.len(),
                            self.scan_errors[0]
                        )
                    };
                }
            }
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
        let mut retired = 0;
        while retired < self.retired_scan_threads.len() {
            let finished = self.retired_scan_threads[retired].is_finished();
            if finished {
                let worker = self.retired_scan_threads.remove(retired);
                if worker.join().is_err() {
                    eprintln!("Retired folder scan thread failed");
                }
            } else {
                retired += 1;
            }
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
        if self.config_dirty
            && let Some(writer) = &self.writer
        {
            match writer.save(self.config.clone()) {
                Ok(()) => self.config_dirty = false,
                Err(error) => self.status = error,
            }
        }
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.images
            .get(self.selected)
            .map(|file| file.relative_path.as_path())
    }

    fn restore_scan_selection(&mut self) {
        if let Some(index) = self.scan_selection.as_deref().and_then(|path| {
            self.images
                .iter()
                .position(|file| file.relative_path == path)
        }) {
            self.selected = index;
        } else if self.images.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.images.len() - 1);
        }
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|error| error.to_string())?);
        }
        self.clipboard
            .as_mut()
            .ok_or_else(|| "Clipboard unavailable".into())
    }

    pub fn copy_path(&mut self, path: &Path) {
        if self.copy_receiver.is_some() {
            self.operation_error = Some("An image copy is already in progress".into());
            return;
        }
        let result = std::path::absolute(path)
            .map_err(|error| error.to_string())
            .and_then(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "Path is not valid Unicode".into())
            })
            .and_then(|path| {
                self.clipboard()?
                    .set_text(path)
                    .map_err(|error| error.to_string())
            });
        match result {
            Ok(()) => self.status = "Image path copied to clipboard".into(),
            Err(error) => self.operation_error = Some(format!("Could not copy path: {error}")),
        }
    }

    pub fn copy_image(&mut self, path: PathBuf, ctx: &Context) {
        if self.copy_receiver.is_some() {
            self.operation_error = Some("An image copy is already in progress".into());
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let mut clipboard = self.clipboard.take();
        match thread::Builder::new()
            .name("image-copy".into())
            .spawn(move || {
                let result = (|| {
                    let image = image_cache::decode_clipboard_image(&path)?;
                    if clipboard.is_none() {
                        clipboard =
                            Some(arboard::Clipboard::new().map_err(|error| error.to_string())?);
                    }
                    let data = arboard::ImageData {
                        width: image.width() as usize,
                        height: image.height() as usize,
                        bytes: std::borrow::Cow::Owned(image.into_raw()),
                    };
                    clipboard
                        .as_mut()
                        .ok_or("Clipboard unavailable")?
                        .set_image(data)
                        .map_err(|error| error.to_string())
                })();
                let _ = sender.send((clipboard, result));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.copy_receiver = Some(receiver);
                self.status = "Copying image…".into();
            }
            Err(error) => {
                self.operation_error = Some(format!("Could not start image copy: {error}"))
            }
        }
    }

    pub fn open_folder(&mut self, path: PathBuf, create: bool, ctx: &Context) {
        if self.open_receiver.is_some() {
            self.operation_error = Some("A folder is already opening".into());
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("open-folder".into())
            .spawn(move || {
                let result = (|| {
                    if create {
                        std::fs::create_dir_all(&path).map_err(|error| error.to_string())?;
                    }
                    if !path.is_dir() {
                        return Err(format!("Folder does not exist: {}", path.display()));
                    }
                    open::that_detached(&path).map_err(|error| error.to_string())
                })()
                .map_err(|error| format!("Could not open folder: {error}"));
                let _ = sender.send(result);
                ctx.request_repaint();
            }) {
            Ok(_) => self.open_receiver = Some(receiver),
            Err(error) => {
                self.operation_error = Some(format!("Could not start folder opener: {error}"))
            }
        }
    }

    pub fn sort(&mut self) {
        self.layout_cache = None;
        let selected = self.selected_path().map(Path::to_owned);
        if self.config.sort == SortMode::Manual && self.manual_ranks_root != self.root {
            self.manual_ranks.clear();
            if let Some(root) = &self.root {
                if let Some(manual) = self.config.manual_orders.get(root) {
                    self.manual_ranks.extend(
                        manual
                            .iter()
                            .cloned()
                            .enumerate()
                            .map(|(index, path)| (path, index)),
                    );
                }
                self.manual_ranks_root = Some(root.clone());
            }
        }
        sorting::sort(&mut self.images, self.config.sort, &self.manual_ranks);
        if let Some(path) = selected {
            self.selected = self
                .images
                .iter()
                .position(|file| file.relative_path == path)
                .unwrap_or(0);
        }
        self.rebuild_sidebar_folder_starts();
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
        if self.scanning {
            self.scan_selection = self
                .images
                .get(index)
                .map(|file| file.relative_path.clone());
        }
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
        self.layout_cache = None;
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
            self.config_dirty = true;
            self.manual_ranks_root = None;
            self.status = "Manual order updated".into();
        }
        self.rebuild_sidebar_folder_starts();
    }

    fn rebuild_sidebar_folder_starts(&mut self) {
        self.sidebar_folder_starts.clear();
        self.sidebar_prefix_groups.clear();
        for index in 0..self.images.len() {
            let folder = self.images[index]
                .relative_path
                .parent()
                .unwrap_or(Path::new(""));
            let starts_group = index == 0
                || self.images[index - 1]
                    .relative_path
                    .parent()
                    .unwrap_or(Path::new(""))
                    != folder;
            if starts_group {
                self.sidebar_folder_starts.push(index);
            }
            self.sidebar_prefix_groups
                .push(self.sidebar_folder_starts.len());
        }
    }
}

impl eframe::App for ViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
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
    let (scan_sender, scan_receiver) = mpsc::sync_channel(filesystem::SCAN_CHANNEL_CAPACITY);
    let mut app = ViewerApp {
        config_dirty: false,
        config,
        writer: None,
        images,
        sidebar_folder_starts: Vec::new(),
        sidebar_prefix_groups: Vec::new(),
        layout_cache: None,
        manual_ranks: HashMap::new(),
        manual_ranks_root: None,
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
        operation_error: None,
        scanning: false,
        dragging: None,
        fullscreen: false,
        watcher: None,
        watch_pending: None,
        scan_generation: Arc::new(AtomicU64::new(0)),
        scan_sender,
        scan_receiver,
        scan_thread: None,
        retired_scan_threads: Vec::new(),
        scan_errors: Vec::new(),
        scan_selection: None,
        scan_replaced_images: false,
        clipboard: None,
        copy_receiver: None,
        open_receiver: None,
    };
    app.rebuild_sidebar_folder_starts();
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_opens_a_saved_folder_and_starts_watching() {
        let ctx = Context::default();
        let config = Config {
            last_folder: Some(std::env::temp_dir()),
            open_previous_folder: true,
            watch_files: true,
            ..Config::default()
        };
        let app = ViewerApp::from_config(&ctx, config, None, None);
        assert_eq!(app.root.as_deref(), Some(std::env::temp_dir().as_path()));
        assert!(app.scanning);
        assert!(app.watcher.is_some());
    }

    #[test]
    fn startup_keeps_saved_folder_as_picker_location_when_restore_is_disabled() {
        let ctx = Context::default();
        let config = Config {
            last_folder: Some(std::env::temp_dir()),
            open_previous_folder: false,
            ..Config::default()
        };
        let app = ViewerApp::from_config(&ctx, config, None, None);
        assert!(app.root.is_none());
        assert!(app.images.is_empty());
        assert!(!app.scanning);
        assert_eq!(
            app.config.last_folder.as_deref(),
            Some(std::env::temp_dir().as_path())
        );
    }

    #[test]
    fn copying_missing_image_reports_background_error() {
        let ctx = Context::default();
        let mut app = test_app(&ctx, &[]);
        let path =
            std::env::temp_dir().join(format!("viewer-copy-missing-{}.png", std::process::id()));
        assert!(!path.exists());
        app.copy_image(path, &ctx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.operation_error.is_none() {
            app.poll(&ctx);
            assert!(Instant::now() < deadline, "image copy timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            app.operation_error
                .as_ref()
                .unwrap()
                .contains("Could not copy image")
        );
        assert!(app.copy_receiver.is_none());
    }

    #[test]
    fn scan_batches_sort_incrementally_and_finish_only_on_complete() {
        let ctx = Context::default();
        let mut app = test_app(&ctx, &["b.png", "old.png"]);
        let generation = 4;
        app.scan_generation.store(generation, Ordering::Relaxed);
        app.scanning = true;
        app.scan_selection = Some(PathBuf::from("b.png"));
        app.scan_sender
            .send((
                generation,
                ScanEvent::Batch(crate::filesystem::ScanResult {
                    images: vec![
                        ImageFile {
                            relative_path: PathBuf::from("z.png"),
                            size: 0,
                            modified: None,
                        },
                        ImageFile {
                            relative_path: PathBuf::from("b.png"),
                            size: 0,
                            modified: None,
                        },
                    ],
                    errors: vec!["unreadable entry".into()],
                }),
            ))
            .unwrap();
        app.poll(&ctx);

        assert!(app.scanning);
        assert_eq!(
            app.images
                .iter()
                .map(|image| image.relative_path.as_path())
                .collect::<Vec<_>>(),
            [Path::new("b.png"), Path::new("z.png")]
        );
        assert_eq!(app.selected_path(), Some(Path::new("b.png")));

        app.scan_sender
            .send((
                generation,
                ScanEvent::Batch(crate::filesystem::ScanResult {
                    images: vec![ImageFile {
                        relative_path: PathBuf::from("a.png"),
                        size: 0,
                        modified: None,
                    }],
                    errors: Vec::new(),
                }),
            ))
            .unwrap();
        app.poll(&ctx);
        assert!(app.scanning);
        assert_eq!(app.selected, 1);
        assert_eq!(app.selected_path(), Some(Path::new("b.png")));

        app.scan_sender
            .send((
                generation - 1,
                ScanEvent::Batch(crate::filesystem::ScanResult {
                    images: vec![ImageFile {
                        relative_path: PathBuf::from("stale.png"),
                        size: 0,
                        modified: None,
                    }],
                    errors: vec!["stale error".into()],
                }),
            ))
            .unwrap();
        app.scan_sender
            .send((generation - 1, ScanEvent::Complete))
            .unwrap();
        app.poll(&ctx);
        assert!(app.scanning);
        assert_eq!(app.images.len(), 3);
        assert!(!app.status.contains("stale error"));

        app.scan_sender
            .send((generation, ScanEvent::Complete))
            .unwrap();
        app.poll(&ctx);
        assert!(!app.scanning);
        assert_eq!(app.images.len(), 3);
        assert!(app.status.contains("unreadable entry"));
        // Sidebar group metadata must stay aligned with the merged images.
        assert_eq!(app.sidebar_prefix_groups.len(), app.images.len());
        assert_eq!(app.sidebar_folder_starts.first(), Some(&0));
    }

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
    fn manual_reorder_marks_config_dirty_and_persists_it() {
        let ctx = Context::default();
        let root = std::env::temp_dir().join(format!("viewer-dirty-config-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("config.toml");
        let mut app = test_app(&ctx, &["a.png", "b.png"]);
        app.root = Some(PathBuf::from("images"));
        app.writer = Some(ConfigWriter::new(path.clone()));
        app.reorder(0, 1, true);
        assert!(app.config_dirty);
        app.persist();
        assert!(!app.config_dirty);
        drop(app);
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.sort, SortMode::Manual);
        assert_eq!(
            saved.manual_orders[Path::new("images")],
            [PathBuf::from("b.png"), PathBuf::from("a.png")]
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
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
