use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::sorting::SortMode;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Continuous,
    Single,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitMode {
    #[default]
    Screen,
    Width,
    Height,
    Original,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub last_folder: Option<PathBuf>,
    pub open_previous_folder: bool,
    pub recursive: bool,
    pub watch_files: bool,
    pub sort: SortMode,
    pub manual_orders: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub view: ViewMode,
    pub fit: FitMode,
    pub theme: ThemeMode,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub toolbar: bool,
    pub status_bar: bool,
    pub thumbnail_size: f32,
    pub captions: bool,
    pub reset_zoom_on_navigation: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            last_folder: None,
            open_previous_folder: false,
            recursive: true,
            watch_files: false,
            sort: SortMode::default(),
            manual_orders: BTreeMap::new(),
            view: ViewMode::default(),
            fit: FitMode::default(),
            theme: ThemeMode::default(),
            sidebar: true,
            sidebar_width: 230.0,
            toolbar: true,
            status_bar: true,
            thumbnail_size: 72.0,
            captions: true,
            reset_zoom_on_navigation: false,
        }
    }
}

impl Config {
    pub fn path() -> Result<PathBuf, String> {
        directories::ProjectDirs::from("", "", "ImageViewer")
            .map(|dirs| dirs.config_dir().join("config.toml"))
            .ok_or_else(|| "Could not determine the configuration directory".to_owned())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("Could not read configuration: {error}")),
        };
        let config: Self = toml::from_str(&text)
            .map_err(|error| format!("Could not parse configuration: {error}"))?;
        if config.version != 1 {
            return Err(format!(
                "Unsupported configuration version: {}",
                config.version
            ));
        }
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let parent = path.parent().ok_or("Invalid configuration path")?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create configuration directory: {error}"))?;
        let text = toml::to_string_pretty(self)
            .map_err(|error| format!("Could not serialize configuration: {error}"))?;
        let temporary = parent.join(format!(
            ".config-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| format!("Could not create temporary configuration: {error}"))?;
        let result = (|| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)
        })();
        if result.is_err()
            && let Err(error) = std::fs::remove_file(&temporary)
        {
            eprintln!("Could not remove temporary configuration file: {error}");
        }
        result.map_err(|error| format!("Could not save configuration: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_round_trip_keeps_relative_order() {
        let mut config = Config::default();
        config.manual_orders.insert(
            PathBuf::from("folder"),
            vec![PathBuf::from("sub").join("image.png")],
        );
        let text = toml::to_string(&config).unwrap();
        let decoded: Config = toml::from_str(&text).unwrap();
        assert_eq!(decoded.manual_orders, config.manual_orders);
        assert_eq!(decoded.version, 1);
    }

    #[test]
    fn saving_replaces_previous_configuration() {
        let root = std::env::temp_dir().join(format!("viewer-config-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("config.toml");
        let mut config = Config::default();
        config.save(&path).unwrap();
        config.sidebar = false;
        config.save(&path).unwrap();
        assert!(!Config::load(&path).unwrap().sidebar);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
