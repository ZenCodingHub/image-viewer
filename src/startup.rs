use std::error::Error;

type StartupResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub trait StartupManager {
    fn is_enabled(&self) -> StartupResult<bool>;
    fn enable(&self) -> StartupResult<()>;
    fn disable(&self) -> StartupResult<()>;

    fn toggle(&self) -> StartupResult<bool> {
        if self.is_enabled()? {
            self.disable()?;
            Ok(false)
        } else {
            self.enable()?;
            Ok(true)
        }
    }
}

pub struct PlatformStartup;

#[cfg(target_os = "windows")]
mod platform {
    use super::{PlatformStartup, StartupManager, StartupResult};
    use std::io;
    use std::path::Path;
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "ImageViewer";

    struct RegistryEntry<'a> {
        key: &'a str,
        name: &'a str,
    }

    impl RegistryEntry<'_> {
        fn is_enabled(&self) -> StartupResult<bool> {
            let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey(self.key) {
                Ok(key) => key,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            match key.get_raw_value(self.name) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error.into()),
            }
        }

        fn enable(&self, exe: &Path) -> StartupResult<()> {
            let exe = exe.to_str().ok_or("Executable path is not valid Unicode")?;
            let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(self.key)?;
            key.set_value(self.name, &format!("\"{exe}\""))?;
            Ok(())
        }

        fn disable(&self) -> StartupResult<()> {
            let key = match RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey_with_flags(self.key, KEY_QUERY_VALUE | KEY_SET_VALUE)
            {
                Ok(key) => key,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            match key.delete_value(self.name) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            }
        }
    }

    impl StartupManager for PlatformStartup {
        fn is_enabled(&self) -> StartupResult<bool> {
            RegistryEntry {
                key: KEY,
                name: NAME,
            }
            .is_enabled()
        }

        fn enable(&self) -> StartupResult<()> {
            RegistryEntry {
                key: KEY,
                name: NAME,
            }
            .enable(&std::env::current_exe()?)
        }

        fn disable(&self) -> StartupResult<()> {
            RegistryEntry {
                key: KEY,
                name: NAME,
            }
            .disable()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{SystemTime, UNIX_EPOCH};

        struct TestKey(String);

        impl Drop for TestKey {
            fn drop(&mut self) {
                if let Err(error) = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(&self.0)
                    && error.kind() != io::ErrorKind::NotFound
                {
                    eprintln!("Could not remove test registry key: {error}");
                }
            }
        }

        #[test]
        fn registration_is_idempotent_and_quotes_paths_with_spaces() {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = format!(r"Software\ImageViewerTest-{}-{nonce}", std::process::id());
            assert!(matches!(
                RegKey::predef(HKEY_CURRENT_USER).open_subkey(&path),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            ));
            let guard = TestKey(path);
            let entry = RegistryEntry {
                key: &guard.0,
                name: "ImageViewer",
            };
            assert!(!entry.is_enabled().unwrap());
            entry.disable().unwrap();
            let exe = Path::new(r"C:\Program Files\Image Viewer\viewer.exe");
            entry.enable(exe).unwrap();
            entry.enable(exe).unwrap();
            let key = RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey(&guard.0)
                .unwrap();
            let command: String = key.get_value("ImageViewer").unwrap();
            assert_eq!(command, r#""C:\Program Files\Image Viewer\viewer.exe""#);
            assert!(entry.is_enabled().unwrap());
            entry.disable().unwrap();
            entry.disable().unwrap();
            assert!(!entry.is_enabled().unwrap());
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use super::{PlatformStartup, StartupManager, StartupResult};
    use std::path::PathBuf;

    #[cfg(target_os = "linux")]
    fn startup_executable(appimage: Option<std::ffi::OsString>) -> StartupResult<PathBuf> {
        match appimage {
            Some(path) if path.is_empty() => Err("APPIMAGE path is empty".into()),
            Some(path) => Ok(path.into()),
            None => Ok(std::env::current_exe()?),
        }
    }

    fn startup_path() -> StartupResult<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            let dirs =
                directories::BaseDirs::new().ok_or("Could not determine config directory")?;
            Ok(dirs
                .config_dir()
                .join("autostart")
                .join("image-viewer.desktop"))
        }
        #[cfg(target_os = "macos")]
        {
            let dirs = directories::BaseDirs::new().ok_or("Could not determine home directory")?;
            Ok(dirs
                .home_dir()
                .join("Library")
                .join("LaunchAgents")
                .join("org.imageviewer.app.plist"))
        }
    }

    #[cfg(target_os = "linux")]
    fn contents(exe: &std::path::Path) -> StartupResult<String> {
        let path = exe.to_str().ok_or("Executable path is not valid UTF-8")?;
        if path.contains('=') {
            return Err("The executable path cannot contain '=' in an XDG autostart entry".into());
        }
        let quoted = path
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('`', "\\`")
            .replace('$', "\\$")
            .replace('%', "%%");
        let escaped = quoted
            .replace('\\', "\\\\")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Image Viewer\nExec=\"{escaped}\"\nX-GNOME-Autostart-enabled=true\n"
        ))
    }

    #[cfg(target_os = "macos")]
    fn contents(exe: &std::path::Path) -> StartupResult<String> {
        let path = exe.to_str().ok_or("Executable path is not valid UTF-8")?;
        let escaped = path
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>org.imageviewer.app</string><key>ProgramArguments</key><array><string>{escaped}</string></array><key>RunAtLoad</key><true/></dict></plist>\n"
        ))
    }

    impl StartupManager for PlatformStartup {
        fn is_enabled(&self) -> StartupResult<bool> {
            match std::fs::metadata(startup_path()?) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error.into()),
            }
        }

        fn enable(&self) -> StartupResult<()> {
            let path = startup_path()?;
            let parent = path.parent().ok_or("Invalid startup path")?;
            std::fs::create_dir_all(parent)?;
            #[cfg(target_os = "linux")]
            let exe = startup_executable(std::env::var_os("APPIMAGE"))?;
            #[cfg(target_os = "macos")]
            let exe = std::env::current_exe()?;
            std::fs::write(path, contents(&exe)?)?;
            Ok(())
        }

        fn disable(&self) -> StartupResult<()> {
            match std::fs::remove_file(startup_path()?) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            }

            #[cfg(all(test, target_os = "linux"))]
            mod tests {
                use super::*;

                #[test]
                fn startup_uses_appimage_path_instead_of_mounted_executable() {
                    let appimage = PathBuf::from("/home/user/My Image Viewer.AppImage");
                    let exe = startup_executable(Some(appimage.clone().into_os_string())).unwrap();
                    assert_eq!(exe, appimage);
                    assert!(
                        contents(&exe)
                            .unwrap()
                            .contains("Exec=\"/home/user/My Image Viewer.AppImage\"")
                    );
                    assert_eq!(
                        startup_executable(None).unwrap(),
                        std::env::current_exe().unwrap()
                    );
                    assert!(startup_executable(Some(std::ffi::OsString::new())).is_err());
                }
            }
        }
    }
}
