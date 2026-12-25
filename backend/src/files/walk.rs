//! Reads the origin of a rule folder by folder and keeps the records of its copies, whatever place
//! they go to. A mirror removes only recorded copies whose original is gone, and an automatic run
//! that would remove more than `removable` copies stops first.

use crate::{
    files::{storage, trash::TRASH},
    rules::filters::Facts,
};
use sqlx::{Row, SqlitePool};
use std::{
    collections::{HashMap, HashSet},
    fs,
    future::Future,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Prefix of the temporary files written by the rule, never taken from the origin.
pub const TEMPORARY: &str = ".nas-backup-";
const MAX_ERRORS: usize = 20;

/// Progress of a run, read by the launcher operation while it runs.
#[derive(Debug, Default)]
pub struct Progress {
    pub copied: AtomicU64,
    pub removed: AtomicU64,
    errors: Mutex<Vec<String>>,
    /// Whether the run stopped for something that passes by itself, such as a missing connection.
    pub again: AtomicBool,
}

impl Progress {
    pub fn fail(&self, error: String) {
        eprintln!("<4>{error}");
        if let Ok(mut errors) = self.errors.lock() {
            if errors.len() < MAX_ERRORS {
                errors.push(error);
            }
        }
    }

    pub fn errors(&self) -> Vec<String> {
        self.errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Interrupted,
    Failed(String),
}

impl From<sqlx::Error> for Stop {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(format!(
            "the list of the copied files is not available: {error}"
        ))
    }
}

/// A copy as its record keeps it.
pub struct Copied<'a> {
    pub destination: &'a str,
    pub size: i64,
    pub modified: i64,
    pub sealed_with: Option<&'a str>,
    /// The copy on the cloud disk, `None` for one on a disk of the NAS.
    pub cloud: Option<&'a str>,
}

impl<'a> Copied<'a> {
    pub fn readable(destination: &'a str, facts: &Facts, modified: i64) -> Self {
        Self {
            destination,
            size: facts.size as i64,
            modified,
            sealed_with: None,
            cloud: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// `None` for a folder.
    pub file: Option<Facts>,
    /// Nanoseconds since the epoch, as compared with the records.
    pub modified: i64,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub destination: String,
    pub size: i64,
    pub modified: i64,
    /// Key that encrypted the copy, `None` for a readable copy.
    pub sealed_with: Option<String>,
    /// The copy on the cloud disk.
    pub cloud: Option<String>,
}

/// Lists the files and folders of a folder by name, skipping links, the temporary files of the rule
/// and the disk trash.
pub fn list(folder: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(TEMPORARY) || name.starts_with(TRASH) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            entries.push(Entry {
                name,
                file: None,
                modified: 0,
            });
        } else if kind.is_file() {
            let metadata = entry.metadata()?;
            entries.push(Entry {
                name,
                file: Some(Facts::of(&metadata)),
                modified: nanoseconds(metadata.modified().ok()),
            });
        }
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

pub fn nanoseconds(time: Option<SystemTime>) -> i64 {
    time.and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            duration.as_nanos().min(i64::MAX as u128) as i64
        })
}

/// Joins `parent` and `name`, or returns `name` at the top.
pub fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

/// Parent of a relative path, empty at the top.
pub fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stop> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Stop::Failed(format!("the work on the disk stopped: {error}")))
}

/// The part of a run every place needs.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub db: &'a SqlitePool,
    pub rule_id: &'a str,
    pub origin: &'a Path,
    pub mirror: bool,
    pub cancel: &'a AtomicBool,
    pub progress: &'a Progress,
    /// Copies the run may remove before it stops.
    pub removable: u64,
}

impl Scope<'_> {
    pub fn interrupted(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub async fn records(&self, parent: &str) -> Result<HashMap<String, Record>, Stop> {
        let rows = sqlx::query(
            "SELECT name, destination, size, modified, sealed_with, cloud_id FROM rule_files
             WHERE rule_id = ? AND parent = ?",
        )
        .bind(self.rule_id)
        .bind(parent)
        .fetch_all(self.db)
        .await?;
        let mut records = HashMap::with_capacity(rows.len());
        for row in rows {
            records.insert(
                row.try_get("name")?,
                Record {
                    destination: row.try_get("destination")?,
                    size: row.try_get("size")?,
                    modified: row.try_get("modified")?,
                    sealed_with: row.try_get("sealed_with")?,
                    cloud: row.try_get("cloud_id")?,
                },
            );
        }
        Ok(records)
    }

    /// Folders with copies under `root`, read through the index. The range from `root/` to `root0`,
    /// the character after the slash, covers exactly the folders under it.
    pub async fn parents_under(&self, root: &str) -> Result<Vec<String>, Stop> {
        let parents: Vec<String> = if root.is_empty() {
            sqlx::query_scalar("SELECT DISTINCT parent FROM rule_files WHERE rule_id = ?")
                .bind(self.rule_id)
                .fetch_all(self.db)
                .await?
        } else {
            sqlx::query_scalar(
                "SELECT DISTINCT parent FROM rule_files
                 WHERE rule_id = ? AND (parent = ? OR (parent >= ? AND parent < ?))",
            )
            .bind(self.rule_id)
            .bind(root)
            .bind(format!("{root}/"))
            .bind(format!("{root}0"))
            .fetch_all(self.db)
            .await?
        };
        Ok(parents
            .into_iter()
            .filter(|parent| under(root, parent))
            .collect())
    }

    /// Records a copy at once, so a crash right after loses nothing.
    pub async fn note(&self, folder: &str, name: &str, copy: Copied<'_>) -> Result<(), Stop> {
        sqlx::query(
            "INSERT INTO rule_files (rule_id, parent, name, destination, size, modified, sealed_with, cloud_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (rule_id, parent, name) DO UPDATE SET
                destination = excluded.destination, size = excluded.size,
                modified = excluded.modified, sealed_with = excluded.sealed_with,
                cloud_id = excluded.cloud_id",
        )
        .bind(self.rule_id)
        .bind(folder)
        .bind(name)
        .bind(copy.destination)
        .bind(copy.size)
        .bind(copy.modified)
        .bind(copy.sealed_with)
        .bind(copy.cloud)
        .execute(self.db)
        .await?;
        Ok(())
    }

    async fn forget(&self, parent: &str, names: &[String]) -> Result<(), Stop> {
        let mut transaction = self.db.begin().await?;
        for name in names {
            sqlx::query("DELETE FROM rule_files WHERE rule_id = ? AND parent = ? AND name = ?")
                .bind(self.rule_id)
                .bind(parent)
                .bind(name)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// A place that takes the copies of a rule.
pub trait Place: Sync {
    fn scope(&self) -> Scope<'_>;

    /// Copies the files of one folder that are new or differ from their record.
    fn files(
        &self,
        folder: &str,
        entries: &[Entry],
        records: &HashMap<String, Record>,
    ) -> impl Future<Output = Result<(), Stop>> + Send;

    /// Removes a copy. The inner error concerns that copy only.
    fn discard(
        &self,
        record: &Record,
    ) -> impl Future<Output = Result<Result<(), String>, Stop>> + Send;

    /// Called once every copy of a folder gone from the origin was removed.
    fn emptied(&self, _folder: &str) -> impl Future<Output = Result<(), Stop>> + Send {
        async { Ok(()) }
    }

    /// Runs the whole origin, or only the trees and folders affected by a real-time change.
    fn changes(
        &self,
        changed: Option<Vec<String>>,
    ) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let (trees, folders) = parts(self.scope().origin, changed);
            for tree in trees {
                self.tree(&tree).await?;
            }
            for folder in folders {
                self.folder(&folder).await?;
            }
            Ok(())
        }
    }

    /// Copies the whole origin, or the `root` folder with everything under it.
    fn tree(&self, root: &str) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let scope = self.scope();
            let mut visited: HashSet<String> = HashSet::new();
            let mut unreadable: Vec<String> = Vec::new();
            let mut pending = vec![root.to_owned()];
            while let Some(folder) = pending.pop() {
                if scope.interrupted() {
                    return Err(Stop::Interrupted);
                }
                let path = scope.origin.join(&folder);
                let entries = match blocking(move || list(&path)).await? {
                    Ok(entries) => entries,
                    Err(error) => {
                        scope.progress.fail(format!(
                            "{} cannot be read: {error}",
                            scope.origin.join(&folder).display()
                        ));
                        unreadable.push(folder);
                        continue;
                    }
                };
                for entry in entries.iter().filter(|entry| entry.file.is_none()) {
                    pending.push(join(&folder, &entry.name));
                }
                self.take(&folder, &entries).await?;
                visited.insert(folder);
            }
            if scope.mirror {
                self.sweep(root, &visited, &unreadable).await?;
            }
            Ok(())
        }
    }

    /// Copies one origin folder and follows the vanished folders under it.
    fn folder(&self, folder: &str) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let scope = self.scope();
            let path = scope.origin.join(folder);
            let entries = match blocking(move || list(&path)).await? {
                Ok(entries) => entries,
                // Gone, the parent handles it.
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => {
                    return Err(Stop::Failed(format!(
                        "{} cannot be read: {error}",
                        scope.origin.join(folder).display()
                    )))
                }
            };
            self.take(folder, &entries).await?;
            if scope.mirror {
                let present: HashSet<String> = entries
                    .iter()
                    .filter(|entry| entry.file.is_none())
                    .map(|entry| join(folder, &entry.name))
                    .collect();
                let mut visited = HashSet::from([folder.to_owned()]);
                // Folders under an existing one count as seen, only those whose top is gone are
                // swept.
                for parent in scope.parents_under(folder).await? {
                    let top = top_under(folder, &parent);
                    if present.contains(&top) {
                        visited.insert(parent);
                    }
                }
                self.sweep(folder, &visited, &[]).await?;
            }
            Ok(())
        }
    }

    /// Copies the files of a folder, then a mirror removes the copies of those gone.
    fn take(
        &self,
        folder: &str,
        entries: &[Entry],
    ) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let scope = self.scope();
            let records = scope.records(folder).await?;
            self.files(folder, entries, &records).await?;
            if !scope.mirror {
                return Ok(());
            }
            let present: HashSet<&str> = entries
                .iter()
                .filter(|entry| entry.file.is_some())
                .map(|entry| entry.name.as_str())
                .collect();
            let gone: Vec<(String, Record)> = records
                .into_iter()
                .filter(|(name, _)| !present.contains(name.as_str()))
                .collect();
            if gone.is_empty() {
                return Ok(());
            }
            self.remove(folder, gone).await
        }
    }

    /// Removes recorded copies under `root` that were not seen, but never under a folder that could
    /// not be read. The deepest folders go first, so a folder left empty can go after them.
    fn sweep(
        &self,
        root: &str,
        visited: &HashSet<String>,
        unreadable: &[String],
    ) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let scope = self.scope();
            let mut parents = scope.parents_under(root).await?;
            parents.sort_by_key(|parent| std::cmp::Reverse(parent.matches('/').count()));
            for parent in parents {
                if visited.contains(&parent)
                    || unreadable.iter().any(|folder| under(folder, &parent))
                {
                    continue;
                }
                let records = scope.records(&parent).await?;
                self.remove(&parent, records.into_iter().collect()).await?;
                self.emptied(&parent).await?;
            }
            Ok(())
        }
    }

    fn remove(
        &self,
        parent: &str,
        copies: Vec<(String, Record)>,
    ) -> impl Future<Output = Result<(), Stop>> + Send {
        async move {
            let scope = self.scope();
            let removed = scope.progress.removed.load(Ordering::Relaxed);
            if removed.saturating_add(copies.len() as u64) > scope.removable {
                return Err(Stop::Failed(format!(
                    "more than {} files are gone from the origin, so nothing more was removed \
                     from the backup. Check the origin, then run the rule by hand to remove them",
                    scope.removable
                )));
            }
            let (mut gone, mut stopped) = (Vec::new(), None);
            for (name, record) in copies {
                match self.discard(&record).await {
                    Ok(Ok(())) => {
                        scope.progress.removed.fetch_add(1, Ordering::Relaxed);
                        gone.push(name);
                    }
                    Ok(Err(error)) => scope.progress.fail(error),
                    Err(stop) => {
                        stopped = Some(stop);
                        break;
                    }
                }
            }
            scope.forget(parent, &gone).await?;
            stopped.map_or(Ok(()), Err)
        }
    }
}

/// The trees and folders a run reads, the whole origin when nothing says what changed.
pub fn parts(origin: &Path, changed: Option<Vec<String>>) -> (Vec<String>, Vec<String>) {
    changed
        .and_then(|changed| affected(origin, &changed))
        .unwrap_or_else(|| (vec![String::new()], Vec::new()))
}

/// Tells whether a relative folder is `root` or under it.
pub fn under(root: &str, folder: &str) -> bool {
    root.is_empty() || folder == root || folder.starts_with(&format!("{root}/"))
}

/// Child of `root` that holds `folder`, like `a/b` under `a` for `a/b/c`.
fn top_under(root: &str, folder: &str) -> String {
    let rest = if root.is_empty() {
        folder
    } else {
        folder.strip_prefix(&format!("{root}/")).unwrap_or(folder)
    };
    let first = rest.split('/').next().unwrap_or(rest);
    join(root, first)
}

/// Folders to rescan for a set of changed origin paths. A changed folder is rescanned whole and a
/// file through its folder. Returns `None` when the whole origin must be read again.
pub fn affected(origin: &Path, changed: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let mut trees: Vec<String> = Vec::new();
    let mut folders: Vec<String> = Vec::new();
    for path in changed {
        if path.is_empty() {
            return None;
        }
        if origin.join(path).is_dir() {
            trees.push(path.clone());
        } else {
            folders.push(parent_of(path).to_owned());
        }
    }
    trees.sort();
    trees.dedup();
    // A tree under another is read with it.
    let mut kept: Vec<String> = Vec::new();
    for tree in trees {
        if !kept.iter().any(|outer| under(outer, &tree)) {
            kept.push(tree);
        }
    }
    folders.sort();
    folders.dedup();
    folders.retain(|folder| !kept.iter().any(|tree| under(tree, folder)));
    Some((kept, folders))
}

pub fn relative_to(folder: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(folder).ok().map(storage::relative)
}

#[cfg(test)]
#[path = "../../tests/unit/files/walk.rs"]
mod tests;
