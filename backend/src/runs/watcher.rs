//! Runs real-time rules once the changes settle. Network disks and origins inotify cannot watch are
//! read again every ten minutes.

use crate::{
    files::{
        archive,
        seven_zip::is_archive,
        trash::TRASH,
        walk::{self, TEMPORARY},
    },
    rules::{self, ArchiveScope},
    runs::runner::{Runner, TRY_AGAIN},
};
use notify::{
    event::{EventKind, Flag},
    Event, RecursiveMode, Watcher,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};

#[cfg(not(test))]
const SETTLE: Duration = Duration::from_secs(5);
#[cfg(test)]
const SETTLE: Duration = Duration::from_millis(300);
const LONGEST: Duration = Duration::from_secs(60);
/// Longer for a cloud rule, where few uploads are better than many.
#[cfg(not(test))]
const CLOUD_SETTLE: Duration = Duration::from_secs(2 * 60);
#[cfg(test)]
const CLOUD_SETTLE: Duration = SETTLE;
const CLOUD_LONGEST: Duration = Duration::from_secs(15 * 60);
/// Longest time without a run on the whole origin, which finds the copies removed from the cloud
/// disk.
#[cfg(not(test))]
const CLOUD_CHECK: Duration = Duration::from_secs(24 * 60 * 60);
#[cfg(test)]
const CLOUD_CHECK: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_secs(10 * 60);
const RETRY: Duration = Duration::from_secs(60);

/// Maximum pending changes before the whole origin is read again.
const QUEUE: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Watched {
    origin: String,
    own: Option<Own>,
    cloud: bool,
    /// Another value starts the rule again from its whole origin.
    recipe: String,
}

/// Archives an in-place rule writes in its own origin.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Own {
    /// The archive of the folder, with its name.
    Folder(String),
    /// One beside each file.
    Files,
}

enum Change {
    Paths(Vec<String>),
    Everything,
}

async fn wanted(runner: &Runner) -> HashMap<String, Watched> {
    let Ok(rules) = rules::load_all(runner.database(), runner.cipher()).await else {
        return HashMap::new();
    };
    rules
        .into_iter()
        .map(|(stored, _)| stored.rule)
        .filter(|rule| rule.enabled && rule.is_real_time())
        .filter_map(|rule| {
            let own = rule
                .same_destination
                .then(|| {
                    rule.operation_configurations
                        .archive
                        .as_ref()
                        .map(|archive| match archive.scope {
                            ArchiveScope::Folder => {
                                Own::Folder(archive.archive_name.trim().to_owned())
                            }
                            ArchiveScope::Files => Own::Files,
                        })
                })
                .flatten();
            let recipe = rules::recipe(&rule);
            Some((
                rule.id,
                Watched {
                    recipe,
                    origin: rule.folders.origin?,
                    own,
                    cloud: rule.folders.cloud.is_some(),
                },
            ))
        })
        .collect()
}

pub async fn run(runner: Arc<Runner>) {
    let mut watching: HashMap<String, (Watched, JoinHandle<()>)> = HashMap::new();
    loop {
        let wanted = wanted(&runner).await;
        watching.retain(|id, (watched, task)| {
            let keep = wanted.get(id) == Some(watched);
            if !keep {
                task.abort();
            }
            keep
        });
        for (id, watched) in wanted {
            if let std::collections::hash_map::Entry::Vacant(place) = watching.entry(id) {
                let task = tokio::spawn(follow(
                    Arc::clone(&runner),
                    place.key().clone(),
                    watched.clone(),
                ));
                place.insert((watched, task));
            }
        }
        runner.watch_changed().await;
    }
}

/// Tells whether a changed path comes from the rule itself, its temporary files or its archive.
fn ignored(relative: &str, own: Option<&Own>) -> bool {
    relative
        .split('/')
        .any(|part| part.starts_with(TEMPORARY) || part.starts_with(TRASH))
        || match own {
            Some(Own::Folder(archive)) => {
                !relative.contains('/') && archive::is_own(relative, archive)
            }
            Some(Own::Files) => is_archive(relative),
            None => false,
        }
}

/// Waits until the origin of the rule is available, retrying while its disk is missing.
async fn wait_for_origin(runner: &Runner, id: &str, origin: &str) -> (PathBuf, bool) {
    loop {
        match runner
            .storage()
            .and_then(|storage| storage.resolve(origin, false))
        {
            Ok(folder) => break (folder.path, folder.network),
            Err(reason) => {
                eprintln!("<4>{id} waits for its origin: {reason}");
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

async fn follow(runner: Arc<Runner>, id: String, watched: Watched) {
    let (origin, network) = wait_for_origin(&runner, &id, &watched.origin).await;
    let (sender, mut changes) = mpsc::channel::<Change>(QUEUE);
    let overflowed = Arc::new(AtomicBool::new(false));
    let watcher = if network {
        Err("a network disk tells nothing of the changes of other computers".to_owned())
    } else {
        watch(
            &origin,
            watched.own.clone(),
            sender,
            Arc::clone(&overflowed),
        )
        .await
    };
    if let Err(reason) = &watcher {
        eprintln!("<4>{id} cannot watch {}: {reason}", origin.display());
    }
    // Full run first, for changes made while nobody watched.
    let mut again = Runner::run_and_wait(&runner, &id, None).await;
    let Ok(_watcher) = watcher else {
        loop {
            tokio::time::sleep(POLL).await;
            Runner::run_and_wait(&runner, &id, None).await;
        }
    };
    let (settle, longest) = if watched.cloud {
        (CLOUD_SETTLE, CLOUD_LONGEST)
    } else {
        (SETTLE, LONGEST)
    };
    let mut check = Instant::now() + CLOUD_CHECK;
    loop {
        // A run the cloud disk stopped starts over on the whole origin, changes included.
        while again {
            tokio::time::sleep(TRY_AGAIN).await;
            while changes.try_recv().is_ok() {}
            again = Runner::run_and_wait(&runner, &id, None).await;
        }
        let first = if watched.cloud {
            tokio::time::timeout_at(check, changes.recv())
                .await
                .unwrap_or(Some(Change::Everything))
        } else {
            changes.recv().await
        };
        let Some(first) = first else {
            return;
        };
        let mut paths: HashSet<String> = HashSet::new();
        let mut everything = false;
        let mut take = |change: Change| match change {
            Change::Paths(changed) => paths.extend(changed),
            Change::Everything => everything = true,
        };
        take(first);
        let deadline = Instant::now() + longest;
        loop {
            let quiet = (Instant::now() + settle).min(deadline);
            match tokio::time::timeout_at(quiet, changes.recv()).await {
                Ok(Some(change)) => take(change),
                Ok(None) => return,
                Err(_) => break,
            }
        }
        everything |= overflowed.swap(false, Ordering::Relaxed);
        everything |= watched.cloud && Instant::now() >= check;
        if everything {
            check = Instant::now() + CLOUD_CHECK;
        }
        let changed = (!everything).then(|| paths.into_iter().collect());
        again = Runner::run_and_wait(&runner, &id, changed).await;
    }
}

/// Inotify watch of an origin, reporting changes as paths relative to it.
async fn watch(
    origin: &Path,
    own: Option<Own>,
    sender: mpsc::Sender<Change>,
    overflowed: Arc<AtomicBool>,
) -> Result<notify::RecommendedWatcher, String> {
    let root = origin.to_path_buf();
    let handler = move |event: notify::Result<Event>| {
        let change = match event {
            Ok(event) if event.need_rescan() || event.flag() == Some(Flag::Rescan) => {
                Change::Everything
            }
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
            Ok(event) => {
                let paths: Vec<String> = event
                    .paths
                    .iter()
                    .filter_map(|path| walk::relative_to(&root, path))
                    .filter(|relative| !ignored(relative, own.as_ref()))
                    .collect();
                if paths.is_empty() {
                    return;
                }
                Change::Paths(paths)
            }
            Err(_) => Change::Everything,
        };
        // With a full queue the paths are lost and the next run reads the whole origin.
        if let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(change) {
            overflowed.store(true, Ordering::Relaxed);
        }
    };
    let path: PathBuf = origin.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut watcher =
            notify::recommended_watcher(handler).map_err(|error| error.to_string())?;
        watcher
            .watch(&path, RecursiveMode::Recursive)
            .map_err(|error| error.to_string())?;
        Ok(watcher)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "../../tests/unit/runs/watcher.rs"]
mod tests;
