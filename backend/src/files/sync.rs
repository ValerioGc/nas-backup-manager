//! Copies a rule from origin to destination one folder at a time, recording each copy in
//! `rule_files`. A mirror removes only recorded copies whose original is gone, through the disk
//! trash, and an automatic run that would remove more than `removable` copies stops first.
//!
//! An encrypting rule hands its files to the encryption engine in groups, which writes each copy
//! as `name.gpg` straight from its original, so nothing readable is ever written in the backup.
//! The record keeps the size and time of the original, so an unchanged file is not copied again
//! although its encrypted copy differs, and the key that encrypted the copy, so a copy made in
//! clear or with another key is written again in place. A file already encrypted in the origin is
//! copied as it is.

use crate::{
    files::{
        storage,
        trash::{Trash, TRASH},
    },
    launcher::{
        cipher::{Lock, MAX_BODY},
        client::Launcher,
    },
    rules::{
        filters::{Facts, Filters},
        rename, BatchRenameConfiguration, DuplicateResolution,
    },
};
use sqlx::{Row, SqlitePool};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Prefix of the temporary files written by the rule, never taken from the origin.
pub const TEMPORARY: &str = ".nas-backup-";
/// Copy chunk size, so a stop is noticed within one chunk.
const CHUNK: u64 = 64 * 1024 * 1024;
const MAX_ERRORS: usize = 20;
/// Extension the engine gives to the files it encrypts.
pub const SEALED: &str = ".gpg";
/// Copies handed to the engine at once.
const SEALED_AT_ONCE: usize = 500;

/// Progress of a run, read by the launcher operation while it runs.
#[derive(Debug, Default)]
pub struct Progress {
    pub copied: AtomicU64,
    pub removed: AtomicU64,
    errors: Mutex<Vec<String>>,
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

pub struct Sync<'a> {
    pub db: &'a SqlitePool,
    pub rule_id: &'a str,
    pub origin: &'a Path,
    pub destination: &'a Path,
    pub filters: &'a Filters,
    pub rename: Option<&'a BatchRenameConfiguration>,
    pub mirror: bool,
    pub resolution: DuplicateResolution,
    pub verify: bool,
    pub cancel: &'a Arc<AtomicBool>,
    pub progress: &'a Progress,
    /// Trash of the destination disk, `None` on a network disk where copies are deleted.
    pub trash: Option<&'a Trash>,
    /// Copies the run may remove before it stops.
    pub removable: u64,
    /// Encryption of the copies, `None` when they stay readable.
    pub seal: Option<&'a Sealer<'a>>,
}

/// Encryption of the copies of a run, gathered until they fill one request to the engine.
pub struct Sealer<'a> {
    launcher: &'a Launcher,
    lock: Lock,
    pending: Mutex<Vec<Pending>>,
}

/// An original waiting for the engine.
#[derive(Debug, Clone)]
struct Pending {
    folder: String,
    name: String,
    source: PathBuf,
    /// Destination path of a readable copy, used when the original is already encrypted.
    plain: String,
    /// Destination path of the encrypted copy.
    sealed: String,
    /// Whether a readable copy left by the rule at `plain` goes once the encrypted one is written.
    replaces_plain: bool,
    size: i64,
    modified: i64,
}

impl<'a> Sealer<'a> {
    pub fn new(launcher: &'a Launcher, lock: Lock) -> Self {
        Self {
            launcher,
            lock,
            pending: Mutex::new(Vec::new()),
        }
    }

    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Adds a copy and tells whether the group is full.
    fn add(&self, copy: Pending, destination: &Path) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.push(copy);
        let bytes: usize = pending
            .iter()
            .map(|copy| {
                copy.source.as_os_str().len()
                    + destination.join(&copy.sealed).as_os_str().len()
                    + 32
            })
            .sum();
        pending.len() >= SEALED_AT_ONCE || bytes + 1024 > MAX_BODY
    }

    fn take(&self) -> Vec<Pending> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *pending)
    }
}

/// An original ready for the engine, with both paths as the engine resolves them.
struct Ready {
    copy: Pending,
    source: PathBuf,
    target: PathBuf,
    /// The encrypted copy it replaces, set aside under a temporary name, and its own path.
    previous: Option<(PathBuf, PathBuf)>,
}

/// A copy written, by the destination path it was recorded with.
struct Written {
    ready: Ready,
    destination: String,
}

/// Copies ready for the engine, and what kept the others.
struct Prepared {
    ready: Vec<Ready>,
    errors: Vec<String>,
}

/// Whether a name carries the extension the engine gives, which it compares exactly.
fn is_sealed(name: &str) -> bool {
    name.ends_with(SEALED)
}

/// Destination path of the encrypted copy of a file copied to `plain`.
fn sealed_of(plain: &str) -> String {
    if is_sealed(plain) {
        plain.to_owned()
    } else {
        format!("{plain}{SEALED}")
    }
}

/// A path with its folder resolved as the engine resolves it.
fn resolved(path: &Path) -> Option<PathBuf> {
    let folder = fs::canonicalize(path.parent()?).ok()?;
    Some(folder.join(path.file_name()?))
}

/// Creates the folder of each encrypted copy, resolves both paths as the engine does, and sets
/// aside the encrypted copy it replaces, which the engine never overwrites. That copy comes back
/// if the new one is not written.
fn prepare(destination: &Path, batch: Vec<Pending>) -> Prepared {
    let mut prepared = Prepared {
        ready: Vec::new(),
        errors: Vec::new(),
    };
    for (index, copy) in batch.into_iter().enumerate() {
        let sealed = destination.join(&copy.sealed);
        if let Some(folder) = sealed.parent() {
            if let Err(error) = fs::create_dir_all(folder) {
                prepared.errors.push(format!(
                    "{} cannot get its folder: {error}",
                    sealed.display()
                ));
                continue;
            }
        }
        let (Some(source), Some(target)) = (resolved(&copy.source), resolved(&sealed)) else {
            prepared.errors.push(format!(
                "{} cannot be encrypted: invalid_path",
                copy.source.display()
            ));
            continue;
        };
        let mut previous = None;
        if fs::symlink_metadata(&sealed).is_ok() {
            let aside = sealed.with_file_name(format!(
                "{TEMPORARY}{}-{}-{index}.previous",
                std::process::id(),
                nanoseconds(Some(SystemTime::now()))
            ));
            if let Err(error) = fs::rename(&sealed, &aside) {
                prepared
                    .errors
                    .push(format!("{} cannot be replaced: {error}", sealed.display()));
                continue;
            }
            previous = Some((aside, sealed));
        }
        prepared.ready.push(Ready {
            copy,
            source,
            target,
            previous,
        });
    }
    prepared
}

/// Puts back the encrypted copy that a copy not written was meant to replace.
fn restore(ready: &Ready) -> Option<String> {
    let (aside, sealed) = ready.previous.as_ref()?;
    fs::rename(aside, sealed)
        .err()
        .map(|error| format!("{} cannot be put back: {error}", sealed.display()))
}

fn discard(path: &Path, place: &Path, trash: Option<&Trash>) -> io::Result<()> {
    match trash {
        Some(trash) => trash.discard_as(path, place),
        None => fs::remove_file(path),
    }
}

/// Moves to the trash the encrypted copy that a new copy replaced, and the readable copy the rule
/// had left under the plain name.
fn retire(written: &Written, destination: &Path, trash: Option<&Trash>) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some((aside, sealed)) = &written.ready.previous {
        if let Err(error) = discard(aside, sealed, trash) {
            errors.push(format!("{} cannot be replaced: {error}", sealed.display()));
        }
    }
    let copy = &written.ready.copy;
    let plain = destination.join(&copy.plain);
    if copy.replaces_plain
        && written.destination != copy.plain
        && fs::symlink_metadata(&plain).is_ok()
    {
        if let Err(error) = discard(&plain, &plain, trash) {
            errors.push(format!("{} cannot be removed: {error}", plain.display()));
        }
    }
    errors
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    /// The copy is up to date or the rule leaves the file alone.
    Skip,
    /// The destination file at this path is already its copy and only gets recorded.
    Adopt(String),
    /// Copied to this destination path.
    Copy(String),
}

/// A copy as its record keeps it.
struct Copied<'a> {
    destination: &'a str,
    size: i64,
    modified: i64,
    sealed_with: Option<&'a str>,
}

impl<'a> Copied<'a> {
    fn readable(destination: &'a str, facts: &Facts, modified: i64) -> Self {
        Self {
            destination,
            size: facts.size as i64,
            modified,
            sealed_with: None,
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
struct Record {
    destination: String,
    size: i64,
    modified: i64,
    /// Key that encrypted the copy, `None` for a readable copy.
    sealed_with: Option<String>,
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

fn nanoseconds(time: Option<SystemTime>) -> i64 {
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
fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// First free numbered name beside a taken one, like `report (1).pdf`. A dangling link counts as
/// taken, so it is never replaced.
pub fn free_name(folder: &Path, name: &str) -> String {
    free_name_beside(folder, name, false)
}

/// Free numbered name that is also free once encrypted, when `sealed`.
fn free_name_beside(folder: &Path, name: &str, sealed: bool) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let free = |candidate: &str| fs::symlink_metadata(folder.join(candidate)).is_err();
    (1..)
        .map(|number| format!("{stem} ({number}){extension}"))
        .find(|candidate| free(candidate) && (!sealed || free(&format!("{candidate}{SEALED}"))))
        .unwrap_or_else(|| name.to_owned())
}

fn failure(source: &Path, what: &str, error: io::Error) -> Stop {
    Stop::Failed(format!("{} {what}: {error}", source.display()))
}

/// Copies the original into a temporary file, keeping its permissions and time.
fn write_temporary(source: &Path, temporary: &Path, cancel: &AtomicBool) -> Result<(), Stop> {
    let failed = |what: &str, error: io::Error| failure(source, what, error);
    let mut input = File::open(source).map_err(|error| failed("cannot be read", error))?;
    let metadata = input
        .metadata()
        .map_err(|error| failed("cannot be read", error))?;
    let mut output = File::create(temporary).map_err(|error| failed("cannot be written", error))?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        let copied = io::copy(&mut (&mut input).take(CHUNK), &mut output)
            .map_err(|error| failed("cannot be copied", error))?;
        if copied < CHUNK {
            break;
        }
    }
    output
        .set_permissions(metadata.permissions())
        .map_err(|error| failed("cannot keep its permissions", error))?;
    if let Ok(modified) = metadata.modified() {
        output
            .set_modified(modified)
            .map_err(|error| failed("cannot keep its time", error))?;
    }
    output
        .sync_all()
        .map_err(|error| failed("cannot be written", error))?;
    Ok(())
}

/// Copies a file into place through a temporary file beside the target, with the time and
/// permissions of the original and an optional comparison, then renames it over the target.
pub fn copy_file(
    source: &Path,
    target: &Path,
    verify: bool,
    cancel: &AtomicBool,
    trash: Option<&Trash>,
) -> Result<(), Stop> {
    let failed = |what: &str, error: io::Error| failure(source, what, error);
    let folder = target
        .parent()
        .ok_or_else(|| Stop::Failed(format!("{} has no folder", target.display())))?;
    fs::create_dir_all(folder).map_err(|error| failed("cannot get its folder", error))?;
    let temporary = folder.join(format!(
        "{TEMPORARY}{}-{}.tmp",
        std::process::id(),
        nanoseconds(Some(SystemTime::now()))
    ));
    let outcome = (|| {
        write_temporary(source, &temporary, cancel)?;
        if verify && !same_bytes(source, &temporary, cancel)? {
            return Err(Stop::Failed(format!(
                "{} differs from its copy",
                source.display()
            )));
        }
        if let Some(trash) = trash {
            if fs::symlink_metadata(target).is_ok() {
                trash
                    .discard(target)
                    .map_err(|error| failed("cannot keep the copy it replaces", error))?;
            }
        }
        fs::rename(&temporary, target).map_err(|error| failed("cannot be put in place", error))?;
        // Sync the folder so the rename survives a power cut.
        if let Ok(directory) = File::open(folder) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

/// Tells whether the file at `path` matches an original of that size and time.
fn same_file(path: &Path, facts: &Facts, modified: i64) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == facts.size
            && nanoseconds(metadata.modified().ok()) == modified
    })
}

fn same_bytes(left: &Path, right: &Path, cancel: &AtomicBool) -> Result<bool, Stop> {
    let open = |path: &Path| {
        File::open(path).map_err(|error| Stop::Failed(format!("{}: {error}", path.display())))
    };
    let (mut left, mut right) = (open(left)?, open(right)?);
    let (mut a, mut b) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        let read = |file: &mut File, buffer: &mut [u8]| -> Result<usize, Stop> {
            let mut filled = 0;
            while filled < buffer.len() {
                match file.read(&mut buffer[filled..]) {
                    Ok(0) => break,
                    Ok(read) => filled += read,
                    Err(error) => return Err(Stop::Failed(format!("comparison: {error}"))),
                }
            }
            Ok(filled)
        };
        let (got_a, got_b) = (read(&mut left, &mut a)?, read(&mut right, &mut b)?);
        if got_a != got_b || a[..got_a] != b[..got_b] {
            return Ok(false);
        }
        if got_a == 0 {
            return Ok(true);
        }
    }
}

/// Removes a copy, through the trash when available, and then the folders it leaves empty up to the
/// destination.
fn remove_copy(destination: &Path, relative: &str, trash: Option<&Trash>) -> io::Result<()> {
    let path = destination.join(relative);
    let removed = match trash {
        Some(trash) if fs::symlink_metadata(&path).is_ok() => trash.discard(&path),
        _ => fs::remove_file(&path),
    };
    match removed {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut folder = path.parent();
    while let Some(current) = folder {
        if current == destination || !current.starts_with(destination) {
            break;
        }
        if fs::remove_dir(current).is_err() {
            break;
        }
        folder = current.parent();
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Stop> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Stop::Failed(format!("the work on the disk stopped: {error}")))
}

impl Sync<'_> {
    fn interrupted(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    async fn records(&self, parent: &str) -> Result<HashMap<String, Record>, Stop> {
        let rows = sqlx::query(
            "SELECT name, destination, size, modified, sealed_with FROM rule_files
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
                },
            );
        }
        Ok(records)
    }

    /// Runs the whole origin, or only the trees and folders affected by a real-time change. The
    /// copies still waiting for the engine are encrypted, or removed, whatever the outcome.
    pub async fn run_parts(
        &self,
        in_place: bool,
        changed: Option<Vec<String>>,
    ) -> Result<(), Stop> {
        let outcome = self.parts(in_place, changed).await;
        let sealed = self.flush().await;
        outcome.and(sealed)
    }

    async fn parts(&self, in_place: bool, changed: Option<Vec<String>>) -> Result<(), Stop> {
        let (trees, folders) = changed
            .and_then(|changed| affected(self.origin, &changed))
            .unwrap_or_else(|| (vec![String::new()], Vec::new()));
        for tree in trees {
            if in_place {
                self.rename_in_place(&tree, true).await?;
            } else {
                self.tree(&tree).await?;
            }
        }
        for folder in folders {
            if in_place {
                self.rename_in_place(&folder, false).await?;
            } else {
                self.folder(&folder).await?;
            }
        }
        Ok(())
    }

    /// Syncs the whole origin, or the `root` folder with everything under it.
    pub async fn tree(&self, root: &str) -> Result<(), Stop> {
        let mut visited: HashSet<String> = HashSet::new();
        let mut unreadable: Vec<String> = Vec::new();
        let mut pending = vec![root.to_owned()];
        while let Some(folder) = pending.pop() {
            if self.interrupted() {
                return Err(Stop::Interrupted);
            }
            let path = self.origin.join(&folder);
            let entries = match blocking(move || list(&path)).await? {
                Ok(entries) => entries,
                Err(error) => {
                    self.progress.fail(format!(
                        "{} cannot be read: {error}",
                        self.origin.join(&folder).display()
                    ));
                    unreadable.push(folder);
                    continue;
                }
            };
            for entry in entries.iter().filter(|entry| entry.file.is_none()) {
                pending.push(join(&folder, &entry.name));
            }
            self.files(&folder, &entries).await?;
            visited.insert(folder);
        }
        if self.mirror {
            self.sweep(root, &visited, &unreadable).await?;
        }
        Ok(())
    }

    /// Syncs one origin folder and the records of vanished folders under it.
    pub async fn folder(&self, folder: &str) -> Result<(), Stop> {
        let path = self.origin.join(folder);
        let entries = match blocking(move || list(&path)).await? {
            Ok(entries) => entries,
            // Gone, the parent handles it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(Stop::Failed(format!(
                    "{} cannot be read: {error}",
                    self.origin.join(folder).display()
                )))
            }
        };
        self.files(folder, &entries).await?;
        if self.mirror {
            let present: HashSet<String> = entries
                .iter()
                .filter(|entry| entry.file.is_none())
                .map(|entry| join(folder, &entry.name))
                .collect();
            let mut visited = HashSet::from([folder.to_owned()]);
            // Folders under an existing one count as seen, only those whose top is gone are swept.
            for parent in self.parents_under(folder).await? {
                let top = top_under(folder, &parent);
                if present.contains(&top) {
                    visited.insert(parent);
                }
            }
            self.sweep(folder, &visited, &[]).await?;
        }
        Ok(())
    }

    /// Folders with copies under `root`, read through the index. The range from `root/` to `root0`,
    /// the character after the slash, covers exactly the folders under it.
    async fn parents_under(&self, root: &str) -> Result<Vec<String>, Stop> {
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

    /// Removes recorded copies under `root` that were not seen, but never under a folder that could
    /// not be read.
    async fn sweep(
        &self,
        root: &str,
        visited: &HashSet<String>,
        unreadable: &[String],
    ) -> Result<(), Stop> {
        for parent in self.parents_under(root).await? {
            if visited.contains(&parent) || unreadable.iter().any(|folder| under(folder, &parent)) {
                continue;
            }
            let records = self.records(&parent).await?;
            let names: Vec<String> = records.keys().cloned().collect();
            self.remove(&parent, &names, &records).await?;
        }
        Ok(())
    }

    async fn remove(
        &self,
        parent: &str,
        names: &[String],
        records: &HashMap<String, Record>,
    ) -> Result<(), Stop> {
        let removed = self.progress.removed.load(Ordering::Relaxed);
        if removed.saturating_add(names.len() as u64) > self.removable {
            return Err(Stop::Failed(format!(
                "more than {} files are gone from the origin, so nothing more was removed from \
                 the backup. Check the origin, then run the rule by hand to remove them",
                self.removable
            )));
        }
        let mut gone = Vec::new();
        for name in names {
            let Some(record) = records.get(name) else {
                continue;
            };
            let destination = self.destination.to_path_buf();
            let relative = record.destination.clone();
            let trash = self.trash.cloned();
            match blocking(move || remove_copy(&destination, &relative, trash.as_ref())).await? {
                Ok(()) => {
                    self.progress.removed.fetch_add(1, Ordering::Relaxed);
                    gone.push(name.clone());
                }
                Err(error) => self.progress.fail(format!(
                    "{} cannot be removed: {error}",
                    self.destination.join(&record.destination).display()
                )),
            }
        }
        let mut transaction = self.db.begin().await?;
        for name in gone {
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

    /// Path written in clear for a recorded copy, the encrypted name without its extension.
    fn plain_of<'r>(&self, destination: &'r str, name: &str) -> &'r str {
        if self.seal.is_none() || is_sealed(name) {
            return destination;
        }
        destination.strip_suffix(SEALED).unwrap_or(destination)
    }

    /// Whether a destination path is taken, in clear or, for an encrypting rule, encrypted.
    fn taken(&self, relative: &str) -> bool {
        self.destination.join(relative).exists()
            || (self.seal.is_some()
                && self
                    .destination
                    .join(format!("{relative}{SEALED}"))
                    .exists())
    }

    /// Plans an origin file. It keeps an unchanged copy, adopts an identical file, updates a
    /// mirror's own copy or resolves a name conflict. An encrypting rule never adopts, since an
    /// encrypted file cannot be compared with its original, and writes again in place the copies
    /// it made in clear or with another key.
    fn plan(&self, folder: &str, entry: &Entry, facts: &Facts, record: Option<&Record>) -> Plan {
        let name = self.rename.map_or_else(
            || entry.name.clone(),
            |rename| rename::renamed(&entry.name, rename),
        );
        let unchanged = record.filter(|record| {
            record.size == facts.size as i64
                && record.modified == entry.modified
                && self.destination.join(&record.destination).exists()
        });
        if let Some(record) = unchanged {
            let lock = self.seal.map(|seal| seal.lock.id());
            if lock.is_none() || record.sealed_with.as_deref() == lock {
                return Plan::Skip;
            }
            return Plan::Copy(self.plain_of(&record.destination, &name).to_owned());
        }
        let wanted = join(folder, &name);
        // A copy made before a crash or by hand, with the same size and time, is adopted.
        if self.seal.is_none()
            && record.is_none()
            && same_file(&self.destination.join(&wanted), facts, entry.modified)
        {
            return Plan::Adopt(wanted);
        }
        // A mirror updates its own copy in place, other conflicts follow the rule.
        match record {
            Some(record) if self.mirror => {
                Plan::Copy(self.plain_of(&record.destination, &name).to_owned())
            }
            _ if self.taken(&wanted) => match self.resolution {
                DuplicateResolution::Overwrite => Plan::Copy(wanted),
                DuplicateResolution::Ignore => Plan::Skip,
                DuplicateResolution::Copy => Plan::Copy(join(
                    folder,
                    &free_name_beside(&self.destination.join(folder), &name, self.seal.is_some()),
                )),
            },
            _ => Plan::Copy(wanted),
        }
    }

    /// Records a copy at once, so a crash right after loses nothing.
    async fn note(&self, folder: &str, name: &str, copy: Copied<'_>) -> Result<(), Stop> {
        sqlx::query(
            "INSERT INTO rule_files (rule_id, parent, name, destination, size, modified, sealed_with)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (rule_id, parent, name) DO UPDATE SET
                destination = excluded.destination, size = excluded.size,
                modified = excluded.modified, sealed_with = excluded.sealed_with",
        )
        .bind(self.rule_id)
        .bind(folder)
        .bind(name)
        .bind(copy.destination)
        .bind(copy.size)
        .bind(copy.modified)
        .bind(copy.sealed_with)
        .execute(self.db)
        .await?;
        Ok(())
    }

    /// Syncs the files of one folder, copying new or changed ones and removing copies of those
    /// gone.
    async fn files(&self, folder: &str, entries: &[Entry]) -> Result<(), Stop> {
        let records = self.records(folder).await?;
        for entry in entries {
            if self.interrupted() {
                break;
            }
            let Some(facts) = entry.file else {
                continue;
            };
            if !self.filters.admits(&entry.name, &facts) {
                continue;
            }
            let record = records.get(&entry.name);
            let relative = match self.plan(folder, entry, &facts, record) {
                Plan::Skip => continue,
                Plan::Adopt(relative) => {
                    let copy = Copied::readable(&relative, &facts, entry.modified);
                    self.note(folder, &entry.name, copy).await?;
                    continue;
                }
                Plan::Copy(relative) => relative,
            };
            let source = self.origin.join(join(folder, &entry.name));
            if let Some(seal) = self.seal {
                let sealed = sealed_of(&relative);
                let copy = Pending {
                    folder: folder.to_owned(),
                    name: entry.name.clone(),
                    source,
                    replaces_plain: record.is_some_and(|record| record.destination == relative),
                    plain: relative,
                    sealed,
                    size: facts.size as i64,
                    modified: entry.modified,
                };
                if seal.add(copy, self.destination) {
                    self.flush().await?;
                }
                continue;
            }
            let target = self.destination.join(&relative);
            let (verify, cancel, trash) =
                (self.verify, Arc::clone(self.cancel), self.trash.cloned());
            match blocking(move || copy_file(&source, &target, verify, &cancel, trash.as_ref()))
                .await?
            {
                Ok(()) => {
                    self.progress.copied.fetch_add(1, Ordering::Relaxed);
                    let copy = Copied::readable(&relative, &facts, entry.modified);
                    self.note(folder, &entry.name, copy).await?;
                }
                Err(Stop::Interrupted) => break,
                Err(Stop::Failed(error)) => self.progress.fail(error),
            }
        }
        if self.interrupted() {
            return Err(Stop::Interrupted);
        }
        if self.mirror {
            self.remove_missing(folder, entries, &records).await?;
        }
        Ok(())
    }

    /// Hands the waiting originals to the engine and records the copies it wrote. An original the
    /// engine finds already encrypted is copied as it is. A copy not written leaves the previous
    /// one in place.
    async fn flush(&self) -> Result<(), Stop> {
        let Some(seal) = self.seal else {
            return Ok(());
        };
        let batch = seal.take();
        if batch.is_empty() {
            return Ok(());
        }
        let destination = self.destination.to_path_buf();
        let prepared = blocking(move || prepare(&destination, batch)).await?;
        prepared
            .errors
            .into_iter()
            .for_each(|error| self.progress.fail(error));
        if prepared.ready.is_empty() {
            return Ok(());
        }
        if self.interrupted() {
            return self.settle(Vec::new(), prepared.ready).await;
        }
        let copies: Vec<(PathBuf, PathBuf)> = prepared
            .ready
            .iter()
            .map(|ready| (ready.source.clone(), ready.target.clone()))
            .collect();
        let report = match seal.launcher.copy(&copies, &seal.lock, self.cancel).await {
            Ok(report) => report,
            Err(reason) => {
                self.settle(Vec::new(), prepared.ready).await?;
                return Err(Stop::Failed(format!(
                    "the copies were not encrypted: {reason}"
                )));
            }
        };
        let (mut written, mut missed) = (Vec::new(), Vec::new());
        for ready in prepared.ready {
            let failure = report
                .failures
                .iter()
                .find(|failure| failure.path == ready.source);
            if report.written.contains(&ready.target) {
                let destination = ready.copy.sealed.clone();
                written.push(Written { ready, destination });
            } else if let Some(failure) = failure {
                self.progress.fail(format!(
                    "{} cannot be encrypted: {}",
                    ready.copy.source.display(),
                    failure.error
                ));
                missed.push(ready);
            } else if report.state == "done" {
                match self.copy_as_it_is(&ready.copy).await? {
                    Ok(()) => {
                        let destination = ready.copy.plain.clone();
                        written.push(Written { ready, destination });
                    }
                    Err(error) => {
                        self.progress.fail(error);
                        missed.push(ready);
                    }
                }
            } else {
                missed.push(ready);
            }
        }
        for copy in &written {
            self.progress.copied.fetch_add(1, Ordering::Relaxed);
            let pending = &copy.ready.copy;
            let copied = Copied {
                destination: &copy.destination,
                size: pending.size,
                modified: pending.modified,
                sealed_with: Some(seal.lock.id()),
            };
            self.note(&pending.folder, &pending.name, copied).await?;
        }
        self.settle(written, missed).await
    }

    /// Copies an original the engine found already encrypted under its plain name.
    async fn copy_as_it_is(&self, copy: &Pending) -> Result<Result<(), String>, Stop> {
        let (source, target) = (copy.source.clone(), self.destination.join(&copy.plain));
        let (verify, cancel, trash) = (self.verify, Arc::clone(self.cancel), self.trash.cloned());
        let copied =
            blocking(move || copy_file(&source, &target, verify, &cancel, trash.as_ref())).await?;
        Ok(match copied {
            Ok(()) => Ok(()),
            Err(Stop::Interrupted) => Err(format!(
                "{} was not copied before the stop",
                copy.source.display()
            )),
            Err(Stop::Failed(error)) => Err(error),
        })
    }

    /// Retires the copies the written ones replaced, and puts back those that copies not written
    /// were meant to replace.
    async fn settle(&self, written: Vec<Written>, missed: Vec<Ready>) -> Result<(), Stop> {
        let (destination, trash) = (self.destination.to_path_buf(), self.trash.cloned());
        let errors = blocking(move || {
            let retired = written
                .iter()
                .flat_map(|copy| retire(copy, &destination, trash.as_ref()));
            let restored = missed.iter().filter_map(restore);
            retired.chain(restored).collect::<Vec<_>>()
        })
        .await?;
        errors
            .into_iter()
            .for_each(|error| self.progress.fail(error));
        Ok(())
    }

    async fn remove_missing(
        &self,
        folder: &str,
        entries: &[Entry],
        records: &HashMap<String, Record>,
    ) -> Result<(), Stop> {
        let present: HashSet<&str> = entries
            .iter()
            .filter(|entry| entry.file.is_some())
            .map(|entry| entry.name.as_str())
            .collect();
        let gone: Vec<String> = records
            .keys()
            .filter(|name| !present.contains(name.as_str()))
            .cloned()
            .collect();
        if !gone.is_empty() {
            self.remove(folder, &gone, records).await?;
        }
        Ok(())
    }

    async fn rename_file(
        &self,
        folder: &str,
        entry: &Entry,
        facts: &Facts,
        rename: &BatchRenameConfiguration,
    ) -> Result<(), Stop> {
        if rename::carries(&entry.name, rename) || !self.filters.admits(&entry.name, facts) {
            return Ok(());
        }
        let directory = self.origin.join(folder);
        let mut name = rename::renamed(&entry.name, rename);
        if directory.join(&name).exists() {
            match self.resolution {
                DuplicateResolution::Overwrite => {}
                DuplicateResolution::Ignore => return Ok(()),
                DuplicateResolution::Copy => name = free_name(&directory, &name),
            }
        }
        let (from, to) = (directory.join(&entry.name), directory.join(&name));
        match blocking(move || fs::rename(&from, &to)).await? {
            Ok(()) => {
                self.progress.copied.fetch_add(1, Ordering::Relaxed);
            }
            Err(error) => self.progress.fail(format!(
                "{} cannot be renamed: {error}",
                directory.join(&entry.name).display()
            )),
        }
        Ok(())
    }

    /// Renames in place the origin files the rule takes under `root`.
    pub async fn rename_in_place(&self, root: &str, recursive: bool) -> Result<(), Stop> {
        let rename = self
            .rename
            .ok_or_else(|| Stop::Failed("there is nothing to rename".to_owned()))?;
        let mut pending = vec![root.to_owned()];
        while let Some(folder) = pending.pop() {
            if self.interrupted() {
                return Err(Stop::Interrupted);
            }
            let path = self.origin.join(&folder);
            let entries = match blocking(move || list(&path)).await? {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    self.progress.fail(format!(
                        "{} cannot be read: {error}",
                        self.origin.join(&folder).display()
                    ));
                    continue;
                }
            };
            for entry in &entries {
                let Some(facts) = entry.file else {
                    if recursive {
                        pending.push(join(&folder, &entry.name));
                    }
                    continue;
                };
                self.rename_file(&folder, entry, &facts, rename).await?;
            }
        }
        Ok(())
    }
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
#[path = "../../tests/unit/files/sync.rs"]
mod tests;
