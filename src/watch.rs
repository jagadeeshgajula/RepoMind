use anyhow::{Context, Result};
use notify::{
    Event, EventHandler, EventKind, PollWatcher, RecursiveMode, Watcher, event::ModifyKind,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{Engine, source};

const MERGE_WINDOW: Duration = Duration::from_millis(100);
const CHECK_INTERVAL: Duration = Duration::from_millis(250);
const RECOVERY_INTERVAL: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_secs(2);

pub struct WatchService {
    engine: Arc<Mutex<Engine>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WatchService {
    pub fn start(mut engine: Engine) -> Result<Self> {
        let root = engine.root().to_owned();
        let (events, inbox) = mpsc::sync_channel(256);
        let rescan = Arc::new(AtomicBool::new(false));
        let mut watcher = watch_root(&root, {
            let rescan = Arc::clone(&rescan);
            move |event: notify::Result<Event>| {
                if event.as_ref().is_ok_and(|event| {
                    matches!(event.kind, EventKind::Access(_)) && !event.need_rescan()
                }) {
                    return;
                }
                if events.try_send(event).is_err() {
                    rescan.store(true, Ordering::Release);
                }
            }
        })?;
        let mut git = GitLayout::read(&root);
        let mut watches = BTreeSet::new();
        git.configure(watcher.as_mut(), &root, &mut watches);
        let indexed = engine.refresh()?;
        tracing::info!(
            changed = indexed.changed,
            unchanged = indexed.unchanged,
            removed = indexed.removed,
            "initial worktree indexing complete"
        );
        let engine = Arc::new(Mutex::new(engine));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Some(thread::Builder::new().name("repomind-watch".into()).spawn({
            let stop = Arc::clone(&stop);
            let engine = Arc::clone(&engine);
            move || {
                let mut last_scan = Instant::now();
                while !stop.load(Ordering::Acquire) {
                    let mut work = Batch::default();
                    match inbox.recv_timeout(CHECK_INTERVAL) {
                        Ok(event) => {
                            work.observe(event, &root, &git);
                            merge(&inbox, &mut work, &root, &git);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    work.full |= rescan.swap(false, Ordering::AcqRel) || last_scan.elapsed() >= RECOVERY_INTERVAL;
                    if work.full || !work.paths.is_empty() {
                        let Ok(mut engine) = engine.lock() else { break };
                        let result = if work.full {
                            git = GitLayout::read(&root);
                            git.configure(watcher.as_mut(), &root, &mut watches);
                            last_scan = Instant::now();
                            engine.refresh()
                        } else {
                            engine.refresh_paths(&work.paths)
                        };
                        match result {
                            Ok(report) => tracing::debug!(changed = report.changed, removed = report.removed,
                                full = work.full, "worktree indexing complete"),
                            Err(_) => tracing::warn!("worktree refresh failed; stale entries will be checked at retrieval"),
                        }
                    }
                }
            }
        })?);
        Ok(Self {
            engine,
            stop,
            worker,
        })
    }

    pub fn engine(&self) -> Result<MutexGuard<'_, Engine>> {
        self.engine
            .lock()
            .map_err(|_| anyhow::anyhow!("repository engine unavailable"))
    }
}

fn watch_root(root: &Path, handler: impl EventHandler + Clone) -> Result<Box<dyn Watcher + Send>> {
    let native = notify::recommended_watcher(handler.clone()).and_then(|mut watcher| {
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(watcher)
    });
    if let Ok(watcher) = native {
        return Ok(Box::new(watcher));
    }
    tracing::warn!("native worktree watching unavailable; using polling");
    let mut watcher = PollWatcher::new(
        handler,
        notify::Config::default().with_poll_interval(POLL_INTERVAL),
    )?;
    watcher
        .watch(root, RecursiveMode::Recursive)
        .context("watch worktree root")?;
    Ok(Box::new(watcher))
}

impl Drop for WatchService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct Batch {
    paths: BTreeSet<String>,
    full: bool,
}

impl Batch {
    fn observe(&mut self, event: notify::Result<Event>, root: &Path, git: &GitLayout) {
        let Ok(event) = event else {
            self.full = true;
            return;
        };
        if event.need_rescan() {
            self.full = true;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if event.paths.is_empty() {
            self.full = true;
        }
        for path in event.paths {
            if git.metadata_changed(root, &path) {
                self.full = true;
                continue;
            }
            if path
                .strip_prefix(root)
                .is_ok_and(|path| path.components().any(|part| part.as_os_str() == ".git"))
            {
                continue;
            }
            let Some(key) = source::key(root, &path) else {
                self.full |= path == root || !path.starts_with(root) && !git.contains(&path);
                continue;
            };
            let policy_change = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, ".gitignore" | ".ignore" | ".repomindignore"));
            if policy_change
                || path.is_dir()
                || matches!(
                    event.kind,
                    EventKind::Any
                        | EventKind::Other
                        | EventKind::Remove(_)
                        | EventKind::Modify(ModifyKind::Any | ModifyKind::Name(_))
                )
            {
                self.full = true;
            } else {
                self.paths.insert(key);
            }
        }
    }
}

fn merge(inbox: &Receiver<notify::Result<Event>>, batch: &mut Batch, root: &Path, git: &GitLayout) {
    let deadline = Instant::now() + MERGE_WINDOW;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = inbox.recv_timeout(remaining) else {
            break;
        };
        batch.observe(event, root, git);
    }
}

#[derive(Default)]
struct GitLayout {
    directory: Option<PathBuf>,
    common: Option<PathBuf>,
}

impl GitLayout {
    fn read(root: &Path) -> Self {
        let marker = root.join(".git");
        let directory = if marker.is_dir() {
            marker.canonicalize().ok()
        } else {
            source::small_text(&marker)
                .and_then(|text| {
                    root.join(text.trim().strip_prefix("gitdir: ")?.trim())
                        .canonicalize()
                        .ok()
                })
                .filter(|path| path.is_dir())
        };
        let common = directory
            .as_ref()
            .and_then(|dir| {
                dir.join(source::small_text(&dir.join("commondir"))?.trim())
                    .canonicalize()
                    .ok()
            })
            .filter(|path| path.is_dir());
        Self { directory, common }
    }

    fn configure(
        &self,
        watcher: &mut dyn Watcher,
        root: &Path,
        registered: &mut BTreeSet<PathBuf>,
    ) {
        let mut desired = BTreeSet::new();
        if let Some(dir) = self.directory.as_ref().filter(|dir| !dir.starts_with(root)) {
            desired.insert((dir.clone(), true));
        }
        if let Some(common) = self.common.as_ref().filter(|common| {
            !common.starts_with(root)
                && !self
                    .directory
                    .as_ref()
                    .is_some_and(|dir| common.starts_with(dir))
        }) {
            desired.insert((common.clone(), false));
            for directory in ["refs", "info"] {
                let path = common.join(directory);
                if path.is_dir() {
                    desired.insert((path, true));
                }
            }
        }
        let obsolete = registered
            .iter()
            .filter(|path| !desired.iter().any(|(item, _)| item == *path))
            .cloned()
            .collect::<Vec<_>>();
        for path in obsolete {
            let _ = watcher.unwatch(&path);
            registered.remove(&path);
        }
        for (path, recursive) in desired {
            if !registered.contains(&path) {
                let mode = if recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                if watcher.watch(&path, mode).is_ok() {
                    registered.insert(path);
                } else {
                    tracing::warn!(
                        "Git metadata watch unavailable; using filesystem events and recovery scans"
                    );
                }
            }
        }
    }

    fn contains(&self, path: &Path) -> bool {
        [&self.directory, &self.common]
            .into_iter()
            .flatten()
            .any(|base| path.starts_with(base))
    }

    fn metadata_changed(&self, root: &Path, path: &Path) -> bool {
        if path == root.join(".git") {
            return true;
        }
        if path.file_name().is_some_and(|name| name == ".git") && path.starts_with(root) {
            return true;
        }
        [&self.directory, &self.common]
            .into_iter()
            .flatten()
            .any(|base| {
                path.strip_prefix(base).is_ok_and(|relative| {
                    let first = relative.iter().next().and_then(|name| name.to_str());
                    matches!(
                        first,
                        None | Some(
                            "HEAD"
                                | "FETCH_HEAD"
                                | "ORIG_HEAD"
                                | "index"
                                | "packed-refs"
                                | "refs"
                                | "logs"
                                | "info"
                                | "config"
                                | "config.worktree"
                                | "commondir"
                        )
                    ) && !path
                        .extension()
                        .is_some_and(|extension| extension == "lock")
                })
            })
    }
}
