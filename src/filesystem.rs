use std::path::{Path, PathBuf};
use std::time::SystemTime;

use walkdir::WalkDir;

pub const SCAN_BATCH_SIZE: usize = 512;
/// Maximum number of scan batches the UI may lag behind before the scanner
/// blocks, bounding memory use for very large folders.
pub const SCAN_CHANNEL_CAPACITY: usize = 4;

#[derive(Clone, Debug)]
pub struct ImageFile {
    pub relative_path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Default)]
pub struct ScanResult {
    pub images: Vec<ImageFile>,
    pub errors: Vec<String>,
}

#[derive(Debug)]
pub enum ScanEvent {
    Batch(ScanResult),
    Complete,
}

#[cfg(test)]
pub fn scan(root: &Path, recursive: bool) -> ScanResult {
    scan_until_cancelled(root, recursive, || false).unwrap_or_else(|| ScanResult {
        images: Vec::new(),
        errors: vec!["Scan cancelled".to_owned()],
    })
}

#[cfg(test)]
pub fn scan_until_cancelled(
    root: &Path,
    recursive: bool,
    cancelled: impl Fn() -> bool,
) -> Option<ScanResult> {
    let mut result = ScanResult::default();
    let complete =
        scan_in_batches_until_cancelled(root, recursive, SCAN_BATCH_SIZE, cancelled, |event| {
            match event {
                ScanEvent::Batch(batch) => {
                    result.images.extend(batch.images);
                    result.errors.extend(batch.errors);
                    true
                }
                ScanEvent::Complete => true,
            }
        });
    complete.then_some(result)
}

pub fn scan_in_batches_until_cancelled(
    root: &Path,
    recursive: bool,
    batch_size: usize,
    cancelled: impl Fn() -> bool,
    mut emit: impl FnMut(ScanEvent) -> bool,
) -> bool {
    let walker = WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .max_depth(if recursive { usize::MAX } else { 1 });
    let batch_size = batch_size.max(1);
    let mut batch = ScanResult::default();
    let mut entries = 0;
    for entry in walker {
        if cancelled() {
            return false;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                batch.errors.push(error.to_string());
                entries += 1;
                if entries >= batch_size {
                    if !emit(ScanEvent::Batch(std::mem::take(&mut batch))) {
                        return false;
                    }
                    entries = 0;
                }
                continue;
            }
        };
        entries += 1;
        if entry.file_type().is_file() && is_supported(entry.path()) {
            match entry.path().strip_prefix(root) {
                Ok(relative_path) => match entry.metadata() {
                    Ok(metadata) => batch.images.push(ImageFile {
                        relative_path: relative_path.to_owned(),
                        size: metadata.len(),
                        modified: metadata.modified().ok(),
                    }),
                    Err(error) => batch.errors.push(error.to_string()),
                },
                Err(error) => batch.errors.push(error.to_string()),
            }
        }
        if entries >= batch_size {
            if (!batch.images.is_empty() || !batch.errors.is_empty())
                && !emit(ScanEvent::Batch(std::mem::take(&mut batch)))
            {
                return false;
            }
            entries = 0;
        }
    }
    if cancelled() {
        return false;
    }
    if (!batch.images.is_empty() || !batch.errors.is_empty()) && !emit(ScanEvent::Batch(batch)) {
        return false;
    }
    if cancelled() {
        return false;
    }
    emit(ScanEvent::Complete)
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg"
                    | "jpeg"
                    | "jpe"
                    | "jfif"
                    | "png"
                    | "webp"
                    | "gif"
                    | "bmp"
                    | "tif"
                    | "tiff"
                    | "avif"
            )
        })
}

pub fn accessible_folder(path: &Path) -> bool {
    path.is_dir() && std::fs::read_dir(path).is_ok()
}

pub fn fallback_folder(last: Option<&Path>, downloads: Option<&Path>) -> Option<PathBuf> {
    if let Some(last) = last {
        for candidate in last.ancestors().take(4) {
            if accessible_folder(candidate) {
                return Some(candidate.to_owned());
            }
        }
    }
    downloads
        .filter(|path| accessible_folder(path))
        .map(Path::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_respects_recursion_and_ignores_non_images() {
        let root = std::env::temp_dir().join(format!("viewer-scan-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("a.JPG"), []).unwrap();
        std::fs::write(root.join("b.txt"), []).unwrap();
        std::fs::write(root.join("sub").join("c.png"), []).unwrap();
        assert_eq!(scan(&root, false).images.len(), 1);
        assert_eq!(scan(&root, true).images.len(), 2);
        std::fs::remove_file(root.join("a.JPG")).unwrap();
        std::fs::remove_file(root.join("b.txt")).unwrap();
        std::fs::remove_file(root.join("sub").join("c.png")).unwrap();
        std::fs::remove_dir(root.join("sub")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn batched_scan_sends_batches_before_one_complete_marker() {
        let root = PathBuf::from("target").join(format!("viewer-batched-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for index in 0..7 {
            std::fs::write(root.join(format!("{index}.png")), []).unwrap();
        }

        let mut events = Vec::new();
        assert!(scan_in_batches_until_cancelled(
            &root,
            false,
            3,
            || false,
            |event| {
                events.push(event);
                true
            }
        ));
        assert!(matches!(events.last(), Some(ScanEvent::Complete)));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ScanEvent::Complete))
                .count(),
            1
        );
        let image_count: usize = events
            .iter()
            .map(|event| match event {
                ScanEvent::Batch(batch) => {
                    assert!(batch.images.len() <= 3);
                    batch.images.len()
                }
                ScanEvent::Complete => 0,
            })
            .sum();
        assert_eq!(image_count, 7);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn batched_scan_can_be_cancelled_without_a_complete_marker() {
        let root =
            PathBuf::from("target").join(format!("viewer-batched-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for index in 0..5 {
            std::fs::write(root.join(format!("{index}.png")), []).unwrap();
        }

        let cancelled = std::cell::Cell::new(false);
        let mut saw_complete = false;
        assert!(!scan_in_batches_until_cancelled(
            &root,
            false,
            2,
            || cancelled.get(),
            |event| {
                if matches!(event, ScanEvent::Complete) {
                    saw_complete = true;
                } else {
                    cancelled.set(true);
                }
                true
            }
        ));
        assert!(!saw_complete);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fallback_checks_parent_before_downloads() {
        let root = std::env::temp_dir().join(format!("viewer-fallback-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let downloads = root.join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        let missing = root.join("missing").join("child").join("grandchild");
        assert_eq!(
            fallback_folder(None, Some(&downloads)),
            Some(downloads.clone())
        );
        assert_eq!(
            fallback_folder(Some(&root), Some(&downloads)),
            Some(root.clone())
        );
        assert_eq!(
            fallback_folder(Some(&missing), Some(&downloads)),
            Some(root.clone())
        );
        assert_eq!(
            fallback_folder(Some(&missing.join("great-grandchild")), Some(&downloads)),
            Some(downloads.clone())
        );
        assert_eq!(fallback_folder(None, Some(&root.join("missing"))), None);
        std::fs::remove_dir(downloads).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
