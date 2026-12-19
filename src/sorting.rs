use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::filesystem::ImageFile;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortMode {
    #[default]
    NameAscending,
    NameDescending,
    DateAscending,
    DateDescending,
    SizeDescending,
    Manual,
}

impl SortMode {
    pub const ALL: [Self; 6] = [
        Self::NameAscending,
        Self::NameDescending,
        Self::DateAscending,
        Self::DateDescending,
        Self::SizeDescending,
        Self::Manual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::NameAscending => "Name (A–Z)",
            Self::NameDescending => "Name (Z–A)",
            Self::DateAscending => "Date (oldest)",
            Self::DateDescending => "Date (newest)",
            Self::SizeDescending => "Largest first",
            Self::Manual => "Manual",
        }
    }
}

struct SortEntry<'a> {
    image: &'a ImageFile,
    lower_path: String,
    lower_folder: String,
}

fn natural_lower(a: &str, b: &str) -> Ordering {
    natord::compare(a, b)
        .then_with(|| a.cmp(b))
}

pub fn sort(images: &mut [ImageFile], mode: SortMode, positions: &HashMap<PathBuf, usize>) {
    let mut entries: Vec<SortEntry<'_>> = images
        .iter()
        .map(|image| {
            let folder = image
                .relative_path
                .parent()
                .unwrap_or(Path::new(""));
            SortEntry {
                image,
                lower_path: image.relative_path.to_string_lossy().to_lowercase(),
                lower_folder: folder.to_string_lossy().to_lowercase(),
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        natural_lower(&a.lower_folder, &b.lower_folder)
            .then_with(|| match mode {
                SortMode::NameAscending => natural_lower(&a.lower_path, &b.lower_path),
                SortMode::NameDescending => natural_lower(&b.lower_path, &a.lower_path),
                SortMode::DateAscending => a.image.modified.cmp(&b.image.modified),
                SortMode::DateDescending => b.image.modified.cmp(&a.image.modified),
                SortMode::SizeDescending => b.image.size.cmp(&a.image.size),
                SortMode::Manual => positions
                    .get(a.image.relative_path.as_path())
                    .copied()
                    .unwrap_or(usize::MAX)
                    .cmp(
                        &positions
                            .get(b.image.relative_path.as_path())
                            .copied()
                            .unwrap_or(usize::MAX),
                    ),
            })
            .then_with(|| natural_lower(&a.lower_path, &b.lower_path))
    });
    let sorted: Vec<ImageFile> = entries.into_iter().map(|entry| entry.image.clone()).collect();
    for (destination, source) in images.iter_mut().zip(sorted) {
        *destination = source;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str) -> ImageFile {
        ImageFile {
            relative_path: path.into(),
            size: 0,
            modified: None,
        }
    }

    #[test]
    fn groups_root_first_and_sorts_naturally() {
        let mut files = vec![
            item("sub/b.png"),
            item("10.png"),
            item("2.png"),
            item("sub/a.png"),
        ];
        sort(&mut files, SortMode::NameAscending, &HashMap::new());
        let paths: Vec<_> = files.iter().map(|f| f.relative_path.as_path()).collect();
        assert_eq!(
            paths,
            vec![
                Path::new("2.png"),
                Path::new("10.png"),
                Path::new("sub/a.png"),
                Path::new("sub/b.png")
            ]
        );
    }

    #[test]
    fn manual_order_is_relative_and_keeps_groups() {
        let mut files = vec![item("sub/a.png"), item("a.png"), item("b.png")];
        sort(
            &mut files,
            SortMode::Manual,
            &[(PathBuf::from("sub/a.png"), 0), (PathBuf::from("b.png"), 1)]
                .into_iter()
                .collect(),
        );
        let paths: Vec<_> = files.iter().map(|f| f.relative_path.as_path()).collect();
        assert_eq!(
            paths,
            vec![
                Path::new("b.png"),
                Path::new("a.png"),
                Path::new("sub/a.png")
            ]
        );
    }
}
