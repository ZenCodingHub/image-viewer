use std::path::{Path, PathBuf};
use std::time::SystemTime;

use walkdir::WalkDir;

#[derive(Clone, Debug)]
pub struct ImageFile {
    pub relative_path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub struct ScanResult {
    pub images: Vec<ImageFile>,
    pub errors: Vec<String>,
}

#[cfg(test)]
pub fn scan(root: &Path, recursive: bool) -> ScanResult {
    scan_until_cancelled(root, recursive, || false).unwrap_or_else(|| ScanResult {
        images: Vec::new(),
        errors: vec!["Scan cancelled".to_owned()],
    })
}

pub fn scan_until_cancelled(
    root: &Path,
    recursive: bool,
    cancelled: impl Fn() -> bool,
) -> Option<ScanResult> {
    let walker = WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .max_depth(if recursive { usize::MAX } else { 1 });
    let mut result = ScanResult {
        images: Vec::new(),
        errors: Vec::new(),
    };
    for entry in walker {
        if cancelled() {
            return None;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                result.errors.push(error.to_string());
                continue;
            }
        };
        if !entry.file_type().is_file() || !is_supported(entry.path()) {
            continue;
        }
        let relative_path = match entry.path().strip_prefix(root) {
            Ok(path) => path.to_owned(),
            Err(error) => {
                result.errors.push(error.to_string());
                continue;
            }
        };
        match entry.metadata() {
            Ok(metadata) => result.images.push(ImageFile {
                relative_path,
                size: metadata.len(),
                modified: metadata.modified().ok(),
            }),
            Err(error) => result.errors.push(error.to_string()),
        }
    }
    Some(result)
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
