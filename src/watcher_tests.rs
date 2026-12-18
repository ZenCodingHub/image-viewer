use std::time::{Duration, Instant};

use crate::watcher::{FolderWatcher, Message};

#[test]
fn reports_changes_in_a_watched_folder() {
    let root = std::env::temp_dir().join(format!("viewer-watch-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let watcher = FolderWatcher::new(egui::Context::default());
    watcher.configure(Some((root.clone(), false))).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match watcher.try_recv().unwrap() {
            Some(Message::Ready) => break,
            Some(Message::Error(error)) => panic!("{error}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "watcher did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let path = root.join("image.png");
    std::fs::write(&path, b"test").unwrap();
    loop {
        match watcher.try_recv().unwrap() {
            Some(Message::Changed) => break,
            Some(Message::Error(error)) => panic!("{error}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "watcher did not report a change");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(watcher);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
