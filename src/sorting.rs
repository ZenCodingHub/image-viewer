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
    index: usize,
    image: &'a ImageFile,
    lower_path: String,
    lower_folder: String,
}

fn natural_lower(a: &str, b: &str) -> Ordering {
    natord::compare(a, b).then_with(|| a.cmp(b))
}

pub fn sort(images: &mut [ImageFile], mode: SortMode, positions: &HashMap<PathBuf, usize>) {
    let mut entries: Vec<SortEntry<'_>> = images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let folder = image.relative_path.parent().unwrap_or(Path::new(""));
            SortEntry {
                index,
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
    // Apply the permutation in place instead of cloning every ImageFile.
    // `order[position]` is the original index that belongs at `position`;
    // each cycle is rotated by swapping consecutive members.
    let order: Vec<usize> = entries.iter().map(|entry| entry.index).collect();
    let mut placed = vec![false; images.len()];
    for start in 0..images.len() {
        if placed[start] {
            continue;
        }
        let mut cycle = vec![start];
        placed[start] = true;
        let mut next = order[start];
        while next != start {
            placed[next] = true;
            cycle.push(next);
            next = order[next];
        }
        for pair in cycle.windows(2) {
            images.swap(pair[0], pair[1]);
        }
    }
}

/// Sort a freshly scanned batch and merge it into an already sorted
/// collection. Both inputs must be sorted with the same [`sort`] call.
pub fn merge_sorted(
    sorted: &mut Vec<ImageFile>,
    mut batch: Vec<ImageFile>,
    mode: SortMode,
    positions: &HashMap<PathBuf, usize>,
) {
    sort(&mut batch, mode, positions);
    let mut merged = Vec::with_capacity(sorted.len() + batch.len());
    let mut batch_start = 0;
    for image in std::mem::take(sorted) {
        while batch_start < batch.len()
            && compare(&batch[batch_start], &image, mode, positions) == Ordering::Less
        {
            merged.push(std::mem::replace(
                &mut batch[batch_start],
                ImageFile {
                    relative_path: PathBuf::new(),
                    size: 0,
                    modified: None,
                },
            ));
            batch_start += 1;
        }
        merged.push(image);
    }
    merged.extend(batch.drain(batch_start..));
    *sorted = merged;
}

/// Compare two images with the same ordering [`sort`] applies.
fn compare(
    a: &ImageFile,
    b: &ImageFile,
    mode: SortMode,
    positions: &HashMap<PathBuf, usize>,
) -> Ordering {
    let folder_a = a.relative_path.parent().unwrap_or(Path::new(""));
    let folder_b = b.relative_path.parent().unwrap_or(Path::new(""));
    let lower_folder_a = folder_a.to_string_lossy().to_lowercase();
    let lower_folder_b = folder_b.to_string_lossy().to_lowercase();
    let lower_path_a = a.relative_path.to_string_lossy().to_lowercase();
    let lower_path_b = b.relative_path.to_string_lossy().to_lowercase();
    natural_lower(&lower_folder_a, &lower_folder_b).then_with(|| match mode {
        SortMode::NameAscending => natural_lower(&lower_path_a, &lower_path_b),
        SortMode::NameDescending => natural_lower(&lower_path_b, &lower_path_a),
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
    fn merge_sorted_interleaves_batches_like_a_full_sort() {
        let positions = HashMap::new();
        let mut sorted: Vec<ImageFile> = Vec::new();
        for batch in [
            vec!["m.png", "a.png"],
            vec!["sub/b.png", "10.png"],
            vec!["z.png", "2.png"],
        ] {
            let batch: Vec<ImageFile> = batch.into_iter().map(item).collect();
            merge_sorted(&mut sorted, batch, SortMode::NameAscending, &positions);
        }
        let mut expected = vec![
            item("2.png"),
            item("10.png"),
            item("a.png"),
            item("m.png"),
            item("sub/b.png"),
            item("z.png"),
        ];
        sort(&mut expected, SortMode::NameAscending, &positions);
        let paths = |files: &[ImageFile]| {
            files
                .iter()
                .map(|file| file.relative_path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&sorted), paths(&expected));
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
