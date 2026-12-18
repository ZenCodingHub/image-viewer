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

fn natural_path(a: &Path, b: &Path) -> Ordering {
    let lower_a = a.to_string_lossy().to_lowercase();
    let lower_b = b.to_string_lossy().to_lowercase();
    natord::compare(&lower_a, &lower_b)
        .then_with(|| lower_a.cmp(&lower_b))
        .then_with(|| a.cmp(b))
}

pub fn sort(images: &mut [ImageFile], mode: SortMode, manual: &[PathBuf]) {
    let positions: HashMap<&Path, usize> = manual
        .iter()
        .enumerate()
        .map(|(index, path)| (path.as_path(), index))
        .collect();
    images.sort_by(|a, b| {
        let folder_a = a.relative_path.parent().unwrap_or(Path::new(""));
        let folder_b = b.relative_path.parent().unwrap_or(Path::new(""));
        natural_path(folder_a, folder_b)
            .then_with(|| match mode {
                SortMode::NameAscending => natural_path(&a.relative_path, &b.relative_path),
                SortMode::NameDescending => natural_path(&b.relative_path, &a.relative_path),
                SortMode::DateAscending => a.modified.cmp(&b.modified),
                SortMode::DateDescending => b.modified.cmp(&a.modified),
                SortMode::SizeDescending => b.size.cmp(&a.size),
                SortMode::Manual => positions
                    .get(a.relative_path.as_path())
                    .copied()
                    .unwrap_or(usize::MAX)
                    .cmp(
                        &positions
                            .get(b.relative_path.as_path())
                            .copied()
                            .unwrap_or(usize::MAX),
                    ),
            })
            .then_with(|| natural_path(&a.relative_path, &b.relative_path))
    });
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
        sort(&mut files, SortMode::NameAscending, &[]);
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
            &[PathBuf::from("sub/a.png"), PathBuf::from("b.png")],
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
