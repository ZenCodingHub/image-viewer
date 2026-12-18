use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use notify::{EventKind, RecursiveMode, Watcher};

pub enum Message {
    Changed,
    Ready,
    Error(String),
}

pub struct FolderWatcher {
    commands: Option<mpsc::Sender<Option<(PathBuf, bool)>>>,
    messages: mpsc::Receiver<Message>,
    changed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FolderWatcher {
    pub fn new(ctx: egui::Context) -> Self {
        let (command_sender, command_receiver) = mpsc::channel::<Option<(PathBuf, bool)>>();
        let (message_sender, messages) = mpsc::channel();
        let changed = Arc::new(AtomicBool::new(false));
        let callback_changed = Arc::clone(&changed);
        let thread = thread::spawn(move || {
            let mut active: Option<notify::RecommendedWatcher> = None;
            while let Ok(command) = command_receiver.recv() {
                drop(active.take());
                if let Some((path, recursive)) = command {
                    let sender = message_sender.clone();
                    let changed = Arc::clone(&callback_changed);
                    let callback_ctx = ctx.clone();
                    let watcher = notify::RecommendedWatcher::new(
                        move |event: notify::Result<notify::Event>| match event {
                            Ok(event)
                                if matches!(
                                    event.kind,
                                    EventKind::Create(_)
                                        | EventKind::Modify(_)
                                        | EventKind::Remove(_)
                                ) =>
                            {
                                if !changed.swap(true, Ordering::SeqCst) {
                                    let _ = sender.send(Message::Changed);
                                    callback_ctx.request_repaint();
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                let _ = sender.send(Message::Error(format!(
                                    "Filesystem monitor error: {error}"
                                )));
                                callback_ctx.request_repaint();
                            }
                        },
                        notify::Config::default().with_follow_symlinks(false),
                    );
                    match watcher {
                        Ok(mut watcher) => {
                            let mode = if recursive {
                                RecursiveMode::Recursive
                            } else {
                                RecursiveMode::NonRecursive
                            };
                            match watcher.watch(&path, mode) {
                                Ok(()) => {
                                    active = Some(watcher);
                                    let _ = message_sender.send(Message::Ready);
                                    ctx.request_repaint();
                                }
                                Err(error) => {
                                    let _ = message_sender.send(Message::Error(format!(
                                        "Could not watch {}: {error}",
                                        path.display()
                                    )));
                                    ctx.request_repaint();
                                }
                            }
                        }
                        Err(error) => {
                            let _ = message_sender.send(Message::Error(format!(
                                "Could not start filesystem monitor: {error}"
                            )));
                            ctx.request_repaint();
                        }
                    }
                }
            }
        });
        Self {
            commands: Some(command_sender),
            messages,
            changed,
            thread: Some(thread),
        }
    }

    pub fn configure(&self, path: Option<(PathBuf, bool)>) -> Result<(), String> {
        self.commands
            .as_ref()
            .ok_or("Filesystem monitor stopped")?
            .send(path)
            .map_err(|error| format!("Filesystem monitor stopped: {error}"))
    }

    pub fn try_recv(&self) -> Result<Option<Message>, String> {
        match self.messages.try_recv() {
            Ok(message) => {
                if matches!(message, Message::Changed) {
                    self.changed.store(false, Ordering::SeqCst);
                }
                Ok(Some(message))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("Filesystem monitor stopped".into()),
        }
    }
}

impl Drop for FolderWatcher {
    fn drop(&mut self) {
        self.commands.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("Filesystem monitor thread failed");
        }
    }
}
