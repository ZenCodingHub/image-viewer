use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::{GenericImageView, ImageDecoder};

const WORKERS: usize = 2;
const QUEUE_SIZE: usize = 32;
const THUMB_LIMIT: usize = 256;
const FULL_LIMIT: usize = 48;
const THUMB_BYTES: usize = 24 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const FULL_BYTES: usize = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Kind {
    Thumbnail,
    Full,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    kind: Kind,
}

struct Job {
    key: Key,
    generation: u64,
    max_side: u32,
    priority: Priority,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority {
    class: u8,
    distance: std::cmp::Reverse<usize>,
}

impl Priority {
    pub fn new(class: u8, distance: usize) -> Self {
        Self {
            class,
            distance: std::cmp::Reverse(distance),
        }
    }
}

#[derive(Default)]
struct JobQueue {
    pending: HashMap<Key, Job>,
    closed: bool,
}

impl JobQueue {
    fn push(&mut self, job: Job) -> Option<Key> {
        if let Some(old) = self.pending.get_mut(&job.key) {
            old.priority = old.priority.max(job.priority);
            return None;
        }
        let mut removed = None;
        if self.pending.len() >= QUEUE_SIZE {
            let Some((key, priority)) = self
                .pending
                .iter()
                .min_by_key(|(_, job)| job.priority)
                .map(|(key, job)| (key.clone(), job.priority))
            else {
                return Some(job.key);
            };
            if priority >= job.priority {
                return Some(job.key);
            }
            self.pending.remove(&key);
            removed = Some(key);
        }
        self.pending.insert(job.key.clone(), job);
        removed
    }

    fn pop(&mut self) -> Option<Job> {
        let key = self
            .pending
            .iter()
            .max_by_key(|(_, job)| job.priority)?
            .0
            .clone();
        self.pending.remove(&key)
    }
}

struct Decoded {
    tiles: VecDeque<DecodedTile>,
    original_size: [u32; 2],
    sample_size: [u32; 2],
}

struct DecodedTile {
    pixels: ColorImage,
    origin: [u32; 2],
    size: [u32; 2],
}

struct Upload {
    key: Key,
    tiles: VecDeque<DecodedTile>,
}

struct Finished {
    job: Job,
    image: Result<Decoded, String>,
}

pub struct CachedImage {
    pub tiles: Vec<CachedTile>,
    pub original_size: [u32; 2],
    pub sample_size: [u32; 2],
    bytes: usize,
    used: u64,
}

pub struct CachedTile {
    pub texture: TextureHandle,
    pub origin: [u32; 2],
    pub size: [u32; 2],
}

pub struct ImageCache {
    jobs: Arc<(Mutex<JobQueue>, Condvar)>,
    results: mpsc::Receiver<Finished>,
    generation: Arc<AtomicU64>,
    pending: HashSet<Key>,
    images: HashMap<Key, CachedImage>,
    errors: HashMap<Key, String>,
    uploads: VecDeque<Upload>,
    clock: u64,
    max_texture_side: u32,
    selection: Option<PathBuf>,
    thumb_count: usize,
    thumb_bytes: usize,
    full_count: usize,
    full_bytes: usize,
    workers_stopped: bool,
}

impl ImageCache {
    pub fn new(ctx: &Context) -> Self {
        let jobs = Arc::new((Mutex::new(JobQueue::default()), Condvar::new()));
        let (sender, results) = mpsc::sync_channel::<Finished>(WORKERS);
        let generation = Arc::new(AtomicU64::new(0));
        for _ in 0..WORKERS {
            let receiver = Arc::clone(&jobs);
            let sender = sender.clone();
            let generation = Arc::clone(&generation);
            let ctx = ctx.clone();
            thread::spawn(move || {
                loop {
                    let job = {
                        let (lock, ready) = &*receiver;
                        let mut queue = lock.lock().expect("image queue poisoned");
                        loop {
                            if queue.closed {
                                return;
                            }
                            if let Some(job) = queue.pop() {
                                break job;
                            }
                            queue = ready.wait(queue).expect("image queue poisoned");
                        }
                    };
                    if generation.load(Ordering::Relaxed) != job.generation {
                        continue;
                    }
                    let image = decode(&job.key.path, job.key.kind, job.max_side);
                    if generation.load(Ordering::Relaxed) != job.generation {
                        continue;
                    }
                    if sender.send(Finished { job, image }).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            jobs,
            results,
            generation,
            pending: HashSet::new(),
            images: HashMap::new(),
            errors: HashMap::new(),
            uploads: VecDeque::new(),
            clock: 0,
            max_texture_side: 2048,
            selection: None,
            thumb_count: 0,
            thumb_bytes: 0,
            full_count: 0,
            full_bytes: 0,
            workers_stopped: false,
        }
    }

    pub fn clear(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.jobs
            .0
            .lock()
            .expect("image queue poisoned")
            .pending
            .clear();
        self.pending.clear();
        self.images.clear();
        self.errors.clear();
        self.uploads.clear();
        self.selection = None;
        self.thumb_count = 0;
        self.thumb_bytes = 0;
        self.full_count = 0;
        self.full_bytes = 0;
    }

    pub fn set_selection(&mut self, path: Option<&Path>) {
        if self.selection.as_deref() == path {
            return;
        }
        self.selection = path.map(Path::to_owned);
        let mut queue = self.jobs.0.lock().expect("image queue poisoned");
        for key in queue.pending.keys() {
            self.pending.remove(key);
        }
        queue.pending.clear();
    }

    pub fn poll(&mut self, ctx: &Context) {
        let max_side = ctx.input(|input| input.max_texture_side).clamp(1, 4096) as u32;
        if self.max_texture_side != max_side {
            self.clear();
            self.max_texture_side = max_side;
        }
        while self.uploads.len() < WORKERS {
            let finished = match self.results.try_recv() {
                Ok(finished) => finished,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !self.workers_stopped {
                        tracing::error!("image workers stopped unexpectedly");
                        self.workers_stopped = true;
                        for key in self.pending.drain() {
                            self.errors.insert(key, "Image workers stopped".into());
                        }
                        self.jobs
                            .0
                            .lock()
                            .expect("image queue poisoned")
                            .pending
                            .clear();
                    }
                    break;
                }
            };
            if finished.job.generation != self.generation.load(Ordering::Relaxed) {
                continue;
            }
            let key = finished.job.key;
            match finished.image {
                Ok(decoded) => {
                    self.clock = self.clock.wrapping_add(1);
                    self.images.insert(
                        key.clone(),
                        CachedImage {
                            tiles: Vec::new(),
                            original_size: decoded.original_size,
                            sample_size: decoded.sample_size,
                            bytes: 0,
                            used: self.clock,
                        },
                    );
                    match key.kind {
                        Kind::Thumbnail => self.thumb_count += 1,
                        Kind::Full => self.full_count += 1,
                    }
                    self.evict(key.kind, &key);
                    self.uploads.push_back(Upload {
                        key,
                        tiles: decoded.tiles,
                    });
                }
                Err(error) => {
                    tracing::warn!(path = %key.path.display(), %error, "image decode failed");
                    self.pending.remove(&key);
                    self.errors.insert(key, error);
                }
            }
        }
        let mut uploaded = 0;
        while uploaded < 16 * 1024 * 1024 {
            let Some(mut upload) = self.uploads.pop_front() else {
                break;
            };
            if !self.images.contains_key(&upload.key) {
                self.pending.remove(&upload.key);
                continue;
            }
            let Some(tile) = upload.tiles.pop_front() else {
                self.pending.remove(&upload.key);
                continue;
            };
            let bytes = tile.pixels.pixels().len() * 4;
            let texture = ctx.load_texture(
                format!(
                    "{}:{:?}:{:?}",
                    upload.key.path.display(),
                    upload.key.kind,
                    tile.origin
                ),
                tile.pixels,
                TextureOptions::LINEAR,
            );
            self.clock = self.clock.wrapping_add(1);
            if let Some(image) = self.images.get_mut(&upload.key) {
                image.bytes += bytes;
                image.used = self.clock;
                image.tiles.push(CachedTile {
                    texture,
                    origin: tile.origin,
                    size: tile.size,
                });
            }
            match upload.key.kind {
                Kind::Thumbnail => self.thumb_bytes += bytes,
                Kind::Full => self.full_bytes += bytes,
            }
            uploaded += bytes;
            self.evict(upload.key.kind, &upload.key);
            if upload.tiles.is_empty() {
                self.pending.remove(&upload.key);
            } else {
                self.uploads.push_back(upload);
            }
        }
        if !self.uploads.is_empty() {
            ctx.request_repaint();
        }
    }

    fn evict(&mut self, kind: Kind, protected: &Key) {
        let (max_count, max_bytes) = match kind {
            Kind::Thumbnail => (THUMB_LIMIT, THUMB_BYTES),
            Kind::Full => (FULL_LIMIT, FULL_BYTES),
        };
        loop {
            let (count, bytes) = match kind {
                Kind::Thumbnail => (self.thumb_count, self.thumb_bytes),
                Kind::Full => (self.full_count, self.full_bytes),
            };
            if count <= max_count && bytes <= max_bytes {
                break;
            }
            let mut oldest: Option<(Key, u64)> = None;
            for (key, image) in &self.images {
                if key.kind == kind
                    && key != protected
                    && oldest.as_ref().is_none_or(|(_, used)| image.used < *used)
                {
                    oldest = Some((key.clone(), image.used));
                }
            }
            if let Some((key, _)) = oldest {
                if let Some(image) = self.images.remove(&key) {
                    match kind {
                        Kind::Thumbnail => {
                            self.thumb_count -= 1;
                            self.thumb_bytes -= image.bytes;
                        }
                        Kind::Full => {
                            self.full_count -= 1;
                            self.full_bytes -= image.bytes;
                        }
                    }
                }
            } else {
                break;
            }
        }
    }

    pub fn get(&mut self, path: &Path, kind: Kind) -> Option<&CachedImage> {
        self.get_with_priority(path, kind, Priority::new(2, 0))
    }

    pub fn get_with_priority(
        &mut self,
        path: &Path,
        kind: Kind,
        priority: Priority,
    ) -> Option<&CachedImage> {
        let key = Key {
            path: path.to_owned(),
            kind,
        };
        self.clock = self.clock.wrapping_add(1);
        if let Some(image) = self.images.get_mut(&key) {
            image.used = self.clock;
        } else if !self.errors.contains_key(&key) {
            if self.workers_stopped {
                self.errors
                    .insert(key.clone(), "Image workers stopped".into());
                return None;
            }
            let mut queue = self.jobs.0.lock().expect("image queue poisoned");
            if self.pending.contains(&key) {
                if let Some(job) = queue.pending.get_mut(&key) {
                    job.priority = job.priority.max(priority);
                }
                return None;
            }
            let job = Job {
                key: key.clone(),
                generation: self.generation.load(Ordering::Relaxed),
                max_side: self.max_texture_side,
                priority,
            };
            let removed = queue.push(job);
            if let Some(removed) = &removed {
                self.pending.remove(removed);
            }
            if removed.as_ref() != Some(&key) {
                self.pending.insert(key.clone());
                self.jobs.1.notify_one();
            }
        }
        self.images.get(&key)
    }

    pub fn error(&self, path: &Path, kind: Kind) -> Option<&str> {
        self.errors
            .get(&Key {
                path: path.to_owned(),
                kind,
            })
            .map(String::as_str)
    }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        let mut queue = self.jobs.0.lock().expect("image queue poisoned");
        queue.closed = true;
        self.jobs.1.notify_all();
    }
}

fn decode(path: &Path, kind: Kind, max_side: u32) -> Result<Decoded, String> {
    let (image, [width, height]) = load_image(path, kind, max_side)?;
    let (sample_width, sample_height) = image.dimensions();
    let image = match kind {
        Kind::Thumbnail => {
            let limit = 256.min(max_side);
            if sample_width > limit || sample_height > limit {
                image.thumbnail(limit, limit)
            } else {
                image
            }
        }
        Kind::Full => image,
    };
    let rgba = image.into_rgba8();
    let sample_size = [rgba.width(), rgba.height()];
    let side = max_side.clamp(1, 1024);
    let mut tiles = VecDeque::new();
    if rgba.width() <= side && rgba.height() <= side {
        tiles.push_back(DecodedTile {
            pixels: ColorImage::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                rgba.as_raw(),
            ),
            origin: [0, 0],
            size: sample_size,
        });
        return Ok(Decoded {
            tiles,
            original_size: [width, height],
            sample_size,
        });
    }
    for y in (0..rgba.height()).step_by(side as usize) {
        for x in (0..rgba.width()).step_by(side as usize) {
            let tile_width = side.min(rgba.width() - x);
            let tile_height = side.min(rgba.height() - y);
            let mut pixels = Vec::with_capacity(tile_width as usize * tile_height as usize * 4);
            for row in y..y + tile_height {
                let start = ((row * rgba.width() + x) * 4) as usize;
                pixels.extend_from_slice(&rgba.as_raw()[start..start + tile_width as usize * 4]);
            }
            tiles.push_back(DecodedTile {
                pixels: ColorImage::from_rgba_unmultiplied(
                    [tile_width as usize, tile_height as usize],
                    &pixels,
                ),
                origin: [x, y],
                size: [tile_width, tile_height],
            });
        }
    }
    Ok(Decoded {
        tiles,
        original_size: [width, height],
        sample_size,
    })
}

pub fn decode_clipboard_image(path: &Path) -> Result<image::RgbaImage, String> {
    load_image(path, Kind::Full, 256).map(|(image, _)| image.into_rgba8())
}

fn load_image(
    path: &Path,
    kind: Kind,
    max_side: u32,
) -> Result<(image::DynamicImage, [u32; 2]), String> {
    let mut reader = image::ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    reader.limits(limits.clone());
    if kind == Kind::Thumbnail && reader.format() == Some(image::ImageFormat::Jpeg) {
        return decode_jpeg_thumbnail(reader.into_inner(), limits, 256.min(max_side).max(1));
    }
    let image = if reader.format() == Some(image::ImageFormat::Avif) {
        decode_avif(reader.into_inner())?
    } else {
        let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
        let (width, height) = decoder.dimensions();
        if kind == Kind::Full && u64::from(width) * u64::from(height) * 4 > MAX_IMAGE_BYTES as u64 {
            return Err("Image exceeds the 128 MiB full-resolution cache limit".into());
        }
        limits
            .reserve(decoder.total_bytes())
            .map_err(|error| error.to_string())?;
        decoder
            .set_limits(limits)
            .map_err(|error| error.to_string())?;
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?
    };
    let (width, height) = image.dimensions();
    if kind == Kind::Full && u64::from(width) * u64::from(height) * 4 > MAX_IMAGE_BYTES as u64 {
        return Err("Image exceeds the 128 MiB full-resolution cache limit".into());
    }
    Ok((image, [width, height]))
}

fn decode_jpeg_thumbnail(
    mut reader: impl Read,
    mut limits: image::Limits,
    target: u32,
) -> Result<(image::DynamicImage, [u32; 2]), String> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    use zune_jpeg::{JpegDecoder, JpegScale};

    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(32_768)
        .set_max_height(32_768)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes.as_slice()), options);
    decoder
        .decode_headers()
        .map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions().ok_or("JPEG dimensions unavailable")?;
    limits
        .check_dimensions(width as u32, height as u32)
        .map_err(|error| error.to_string())?;
    let fallback_limits = limits.clone();
    let channels = if decoder.input_colorspace() == Some(ColorSpace::Luma) {
        1
    } else {
        3
    };
    limits
        .reserve((width as u64) * (height as u64) * channels)
        .map_err(|error| error.to_string())?;
    let largest = width.max(height);
    let scale = if largest >= target as usize * 8 {
        Some(JpegScale::Eighth)
    } else if largest >= target as usize * 4 {
        Some(JpegScale::Quarter)
    } else if largest >= target as usize * 2 {
        Some(JpegScale::Half)
    } else {
        None
    };
    if let Some(scale) = scale
        && let Some((scaled_width, scaled_height)) = decoder.scaled_dimensions(scale)
    {
        let length = decoder
            .scaled_output_buffer_size(scale)
            .ok_or("JPEG thumbnail is too large")?;
        let mut pixels = vec![0; length];
        decoder
            .decode_scaled_into(scale, &mut pixels)
            .map_err(|error| error.to_string())?;
        let image = image::RgbImage::from_raw(scaled_width as u32, scaled_height as u32, pixels)
            .ok_or("Invalid JPEG thumbnail data")?;
        return Ok((
            image::DynamicImage::ImageRgb8(image),
            [width as u32, height as u32],
        ));
    }
    let mut fallback =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    fallback.limits(fallback_limits);
    let image = fallback.decode().map_err(|error| error.to_string())?;
    Ok((image, [width as u32, height as u32]))
}

fn decode_avif(reader: impl Read) -> Result<image::DynamicImage, String> {
    const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
    let mut bytes = Vec::new();
    reader
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("AVIF file exceeds the 128 MiB input limit".into());
    }

    let threads = std::thread::available_parallelism()
        .map(|count| (count.get() / WORKERS).clamp(1, 4) as u32)
        .unwrap_or(1);
    let config = zenavif::DecoderConfig::new()
        .threads(threads)
        .frame_size_limit(32_000_000)
        .prefer_8bit(true);
    let decoded = zenavif::decode_with(&bytes, &config, &zenavif::Unstoppable)
        .map_err(|error| error.to_string())?;
    let layout = decoded.format().layout();
    let mut rgba = Vec::with_capacity(decoded.width() as usize * decoded.height() as usize * 4);
    for y in 0..decoded.height() {
        let row = decoded.row(y);
        match layout {
            zenpixels::SampleLayout::RGBA8 => rgba.extend_from_slice(row),
            zenpixels::SampleLayout::RGB8 => {
                for pixel in row.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
                }
            }
            zenpixels::SampleLayout::GRAY8 => {
                for &gray in row {
                    rgba.extend_from_slice(&[gray, gray, gray, 255]);
                }
            }
            zenpixels::SampleLayout::GRAYA8 => {
                for pixel in row.as_chunks::<2>().0 {
                    rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
                }
            }
            _ => return Err(format!("Unsupported AVIF pixel layout: {layout:?}")),
        }
    }
    image::RgbaImage::from_raw(decoded.width(), decoded.height(), rgba)
        .map(image::DynamicImage::ImageRgba8)
        .ok_or_else(|| "Invalid AVIF pixel data".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    use std::time::{Duration, Instant};

    fn queued_job(name: &str, class: u8, distance: usize) -> Job {
        Job {
            key: Key {
                path: name.into(),
                kind: Kind::Thumbnail,
            },
            generation: 0,
            max_side: 1024,
            priority: Priority::new(class, distance),
        }
    }

    #[test]
    fn queue_prioritizes_deduplicates_and_replaces_lower_priority_jobs() {
        let mut queue = JobQueue::default();
        for index in 0..QUEUE_SIZE {
            assert!(
                queue
                    .push(queued_job(&index.to_string(), 0, index))
                    .is_none()
            );
        }
        queue.push(queued_job("10", 2, 1));
        assert_eq!(queue.pending.len(), QUEUE_SIZE);
        assert_eq!(queue.pop().unwrap().key.path, Path::new("10"));
        queue.push(queued_job("selected", 3, 0));
        assert_eq!(queue.pop().unwrap().key.path, Path::new("selected"));
        queue.push(queued_job("extra", 0, 1000));
        let displaced = queue.push(queued_job("visible", 2, 2)).unwrap();
        assert_eq!(displaced.path, Path::new("extra"));
        assert_eq!(
            queue.push(queued_job("far", 0, 1000)).unwrap().path,
            Path::new("far")
        );
        assert_eq!(queue.pop().unwrap().key.path, Path::new("visible"));
    }

    #[test]
    fn selection_change_cancels_queued_jobs_but_not_running_jobs() {
        let ctx = Context::default();
        let mut cache = ImageCache::new(&ctx);
        let queue_handle = Arc::clone(&cache.jobs);
        let mut queue = queue_handle.0.lock().unwrap();
        let queued = queued_job("old", 0, 0);
        let running = queued_job("running", 1, 0);
        cache.pending.insert(queued.key.clone());
        cache.pending.insert(running.key.clone());
        queue.push(queued);
        drop(queue);
        cache.set_selection(Some(Path::new("new")));
        assert!(queue_handle.0.lock().unwrap().pending.is_empty());
        assert!(!cache.pending.contains(&Key {
            path: "old".into(),
            kind: Kind::Thumbnail
        }));
        assert!(cache.pending.contains(&running.key));
    }

    #[test]
    fn eviction_accounts_for_bytes_and_respects_protected_image() {
        let ctx = Context::default();
        let mut cache = ImageCache::new(&ctx);
        let old = Key {
            path: "old".into(),
            kind: Kind::Thumbnail,
        };
        let new = Key {
            path: "new".into(),
            kind: Kind::Thumbnail,
        };
        for (key, used, bytes) in [(&old, 1, THUMB_BYTES), (&new, 2, 4)] {
            cache.images.insert(
                key.clone(),
                CachedImage {
                    tiles: Vec::new(),
                    original_size: [1, 1],
                    sample_size: [1, 1],
                    bytes,
                    used,
                },
            );
        }
        cache.thumb_count = 2;
        cache.thumb_bytes = THUMB_BYTES + 4;
        cache.evict(Kind::Thumbnail, &new);
        assert!(!cache.images.contains_key(&old));
        assert!(cache.images.contains_key(&new));
        assert_eq!((cache.thumb_count, cache.thumb_bytes), (1, 4));
        cache.clear();
        assert_eq!((cache.thumb_count, cache.thumb_bytes), (0, 0));
    }

    #[test]
    fn full_resolution_is_split_into_tiles_without_losing_edges() {
        let root = std::env::temp_dir().join(format!("viewer-tiles-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("wide.png");
        let mut pixels = image::RgbaImage::new(2200, 2);
        pixels.put_pixel(2199, 1, image::Rgba([255, 0, 0, 255]));
        pixels.save(&path).unwrap();
        let decoded = decode(&path, Kind::Full, 1024).unwrap();
        assert_eq!(decoded.original_size, [2200, 2]);
        assert_eq!(decoded.sample_size, [2200, 2]);
        assert_eq!(decoded.tiles.len(), 3);
        assert_eq!(decoded.tiles[2].origin, [2048, 0]);
        assert_eq!(decoded.tiles[2].size, [152, 2]);
        assert_eq!(decoded.tiles[2].pixels.pixels().last().unwrap().r(), 255);
        let clipboard = decode_clipboard_image(&path).unwrap();
        assert_eq!(clipboard.dimensions(), (2200, 2));
        assert_eq!(clipboard.get_pixel(2199, 1).0, [255, 0, 0, 255]);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn single_tile_preserves_transparency() {
        let root = std::env::temp_dir().join(format!("viewer-single-tile-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("image.png");
        image::RgbaImage::from_pixel(2, 1, image::Rgba([200, 80, 40, 128]))
            .save(&path)
            .unwrap();
        let decoded = decode(&path, Kind::Full, 1024).unwrap();
        assert_eq!(decoded.tiles.len(), 1);
        assert_eq!(
            decoded.tiles[0].pixels.pixels()[0],
            egui::Color32::from_rgba_unmultiplied(200, 80, 40, 128)
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn jpeg_thumbnail_uses_scaled_decode_and_keeps_original_dimensions() {
        let root = std::env::temp_dir().join(format!("viewer-jpeg-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("large.jpg");
        image::RgbImage::from_pixel(2048, 1024, image::Rgb([180, 90, 30]))
            .save(&path)
            .unwrap();
        let (image, original) = load_image(&path, Kind::Thumbnail, 1024).unwrap();
        assert_eq!(original, [2048, 1024]);
        assert_eq!(image.dimensions(), (256, 128));
        let decoded = decode(&path, Kind::Thumbnail, 1024).unwrap();
        assert_eq!(decoded.original_size, [2048, 1024]);
        assert_eq!(decoded.sample_size, [256, 128]);
        let pixel = decoded.tiles[0].pixels.pixels()[0];
        assert!(pixel.r() > pixel.g() && pixel.g() > pixel.b());
        std::fs::remove_file(path).unwrap();
        let gray = root.join("gray.jpg");
        image::GrayImage::from_pixel(2048, 1024, image::Luma([128]))
            .save(&gray)
            .unwrap();
        let (image, original) = load_image(&gray, Kind::Thumbnail, 1024).unwrap();
        assert_eq!(original, [2048, 1024]);
        assert_eq!(image.dimensions(), (256, 128));
        assert_eq!(image.to_rgb8().get_pixel(0, 0).0, [128, 128, 128]);
        std::fs::remove_file(gray).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn oversized_image_is_rejected_before_full_decode() {
        let root = std::env::temp_dir().join(format!("viewer-oversized-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("large.png");
        let mut bmp = vec![0_u8; 54];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[10..14].copy_from_slice(&54_u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40_u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&8192_i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&4097_i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1_u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24_u16.to_le_bytes());
        std::fs::write(&path, bmp).unwrap();
        assert!(
            decode(&path, Kind::Full, 1024)
                .err()
                .unwrap()
                .contains("128 MiB full-resolution cache limit")
        );
        assert!(
            decode_clipboard_image(&path)
                .err()
                .unwrap()
                .contains("128 MiB full-resolution cache limit")
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn full_decode_error_shows_labeled_thumbnail_preview() {
        let root = std::env::temp_dir().join(format!("viewer-preview-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("image.png");
        image::RgbaImage::from_pixel(16, 8, image::Rgba([255, 0, 0, 255]))
            .save(&path)
            .unwrap();
        let ctx = Context::default();
        let mut app = crate::app::test_app(&ctx, &["image.png"]);
        app.root = Some(root.clone());
        app.config.toolbar = false;
        app.config.sidebar = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        let texture = loop {
            app.cache.poll(&ctx);
            if let Some(image) = app.cache.get(&path, Kind::Thumbnail)
                && let Some(tile) = image.tiles.first()
            {
                break tile.texture.id();
            }
            assert!(Instant::now() < deadline, "thumbnail load timed out");
            std::thread::sleep(Duration::from_millis(10));
        };
        app.cache.errors.insert(
            Key {
                path: path.clone(),
                kind: Kind::Full,
            },
            "full decode failed".into(),
        );
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| crate::ui::show(&mut app, ui),
        );
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Mesh(mesh) if mesh.texture_id == texture
        )));
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Text(text) if text.galley.job.text == "Preview only: full decode failed"
        )));
        output.textures_delta.clear();
        drop(app);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn avif_decodes_and_preserves_source_dimensions() {
        let root = std::env::temp_dir().join(format!("viewer-avif-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("image.avif");
        let mut encoded = Vec::new();
        let pixels = vec![128_u8; 16 * 8 * 4];
        image::codecs::avif::AvifEncoder::new(&mut encoded)
            .write_image(&pixels, 16, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, encoded).unwrap();
        let decoded = decode(&path, Kind::Thumbnail, 4096).unwrap();
        assert_eq!(decoded.original_size, [16, 8]);
        assert_eq!(decoded.tiles[0].pixels.resolution(), [16, 8]);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn background_cache_decodes_and_reloads_after_invalidation() {
        let root = std::env::temp_dir().join(format!("viewer-cache-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("image.png");
        image::RgbaImage::new(400, 200).save(&path).unwrap();
        let ctx = Context::default();
        let mut cache = ImageCache::new(&ctx);
        for generation in 0..2 {
            if generation == 1 {
                cache.clear();
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                cache.poll(&ctx);
                if let Some(image) = cache.get(&path, Kind::Thumbnail)
                    && let Some(tile) = image.tiles.first()
                {
                    assert_eq!(image.original_size, [400, 200]);
                    assert_eq!(tile.texture.resolution(), [256, 128]);
                    break;
                }
                assert!(cache.error(&path, Kind::Thumbnail).is_none());
                assert!(Instant::now() < deadline, "background image load timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
