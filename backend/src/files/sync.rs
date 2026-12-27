//! Copies a rule one folder at a time, recording each copy in `rule_files`. A mirror moves the
//! copies whose original is gone to the disk trash.
//!
//! An encrypting rule hands its files to the encryption engine in groups, which writes each
//! `name.gpg` straight from the original. The record keeps size and time of the original and the
//! key of the copy, so an unchanged file is not copied again, and a copy in clear or with another
//! key is. A file already encrypted in the origin is copied as it is.
//!
//! A rule that archives each file writes `name.7z` in the same way, one file at a time.

use crate::{
    files::{
        archive::remove_archive,
        naming,
        packer::{Packer, PACKED},
        seven_zip::{is_archive, is_there},
        trash::Trash,
        walk::{
            blocking, join, list, nanoseconds, parts, Copied, Entry, Place, Progress, Record,
            Scope, Stop, TEMPORARY,
        },
    },
    launcher::{
        cipher::{Lock, MAX_BODY},
        client::Launcher,
    },
    rules::{
        filters::{Facts, Filters},
        BatchRenameConfiguration, DuplicateResolution,
    },
};
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::SystemTime,
};

/// Copy chunk size, so a stop is noticed within one chunk.
const CHUNK: u64 = 64 * 1024 * 1024;
pub const SEALED: &str = ".gpg";
/// Copies handed to the engine at once.
const SEALED_AT_ONCE: usize = 500;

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
    /// Archives each copy on its own, never together with `seal`.
    pub pack: Option<&'a Packer<'a>>,
}

/// Encryption of the copies of a run, gathered until they fill one request to the engine.
pub struct Sealer<'a> {
    launcher: &'a Launcher,
    lock: Lock,
    pending: Mutex<Vec<Pending>>,
}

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

struct Ready {
    copy: Pending,
    source: PathBuf,
    target: PathBuf,
    /// The encrypted copy it replaces, set aside under a temporary name, and its own path.
    previous: Option<(PathBuf, PathBuf)>,
}

struct Written {
    ready: Ready,
    destination: String,
}

struct Prepared {
    ready: Vec<Ready>,
    errors: Vec<String>,
}

/// Whether a name carries the extension the engine gives, which it compares exactly.
fn is_sealed(name: &str) -> bool {
    name.ends_with(SEALED)
}

pub fn sealed_of(plain: &str) -> String {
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

/// Resolves the paths as the engine does and sets aside the encrypted copy to replace, which the
/// engine never overwrites. It comes back if the new one is not written.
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

/// Moves to the trash the encrypted copy replaced and the readable one left under the plain name.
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
    Copy(String),
}

/// Like `report (1).pdf`. A dangling link counts as taken, so it is never replaced.
pub fn free_name(folder: &Path, name: &str) -> String {
    free_name_beside(folder, name, false)
}

fn free_name_beside(folder: &Path, name: &str, sealed: bool) -> String {
    let free = |candidate: &str| fs::symlink_metadata(folder.join(candidate)).is_err();
    numbered(name, |candidate| {
        free(candidate) && (!sealed || free(&format!("{candidate}{SEALED}")))
    })
}

/// First numbered name that is `free`, with the number before the extension.
pub fn numbered(name: &str, free: impl Fn(&str) -> bool) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    (1..)
        .map(|number| format!("{stem} ({number}){extension}"))
        .find(|candidate| free(candidate))
        .unwrap_or_else(|| name.to_owned())
}

fn failure(source: &Path, what: &str, error: io::Error) -> Stop {
    Stop::Failed(format!("{} {what}: {error}", source.display()))
}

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

/// Copies through a temporary file beside the target, renamed over it at the end, with an optional
/// comparison.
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

/// Uses the trash when available, then removes the folders left empty up to the destination.
pub fn remove_copy(destination: &Path, relative: &str, trash: Option<&Trash>) -> io::Result<()> {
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

impl Place for Sync<'_> {
    fn scope(&self) -> Scope<'_> {
        Scope {
            db: self.db,
            rule_id: self.rule_id,
            origin: self.origin,
            mirror: self.mirror,
            cancel: self.cancel,
            progress: self.progress,
            removable: self.removable,
        }
    }

    async fn files(
        &self,
        folder: &str,
        entries: &[Entry],
        records: &HashMap<String, Record>,
    ) -> Result<(), Stop> {
        for entry in entries {
            if self.scope().interrupted() {
                break;
            }
            let Some(facts) = entry.file else {
                continue;
            };
            // Among its originals the rule cannot tell its archives from others, so it takes none.
            let archived = self.pack.is_some() && self.in_place() && is_archive(&entry.name);
            if archived || !self.filters.admits(&entry.name, &facts) {
                continue;
            }
            let record = records.get(&entry.name);
            let relative = match self.plan(folder, entry, &facts, record).await? {
                Plan::Skip => continue,
                Plan::Adopt(relative) => {
                    let copy = Copied::readable(&relative, &facts, entry.modified);
                    self.scope().note(folder, &entry.name, copy).await?;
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
            if let Some(pack) = self.pack {
                let relative = format!("{relative}{PACKED}");
                let target = self.destination.join(&relative);
                let name = self.name_of(folder, entry).await?;
                match pack
                    .write(&source, &name, &target, self.verify, self.trash)
                    .await
                {
                    Ok(()) => {
                        self.progress.copied.fetch_add(1, Ordering::Relaxed);
                        let copy = Copied {
                            sealed_with: Some(PACKED),
                            ..Copied::readable(&relative, &facts, entry.modified)
                        };
                        self.scope().note(folder, &entry.name, copy).await?;
                    }
                    Err(Stop::Interrupted) => break,
                    Err(Stop::Failed(error)) => self.progress.fail(error),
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
                    self.scope().note(folder, &entry.name, copy).await?;
                }
                Err(Stop::Interrupted) => break,
                Err(Stop::Failed(error)) => self.progress.fail(error),
            }
        }
        if self.scope().interrupted() {
            return Err(Stop::Interrupted);
        }
        Ok(())
    }

    async fn discard(&self, record: &Record) -> Result<Result<(), String>, Stop> {
        let destination = self.destination.to_path_buf();
        let relative = record.destination.clone();
        let (trash, packed) = (self.trash.cloned(), self.pack.is_some());
        let removed = blocking(move || {
            if packed {
                remove_archive(&destination, &relative, trash.as_ref())
            } else {
                remove_copy(&destination, &relative, trash.as_ref())
            }
        })
        .await?;
        Ok(removed.map_err(|error| {
            format!(
                "{} cannot be removed: {error}",
                self.destination.join(&record.destination).display()
            )
        }))
    }
}

impl Sync<'_> {
    /// Runs the whole origin, or only what a real-time change touched. The copies waiting for the
    /// engine are always encrypted or removed at the end.
    pub async fn run_parts(
        &self,
        in_place: bool,
        changed: Option<Vec<String>>,
    ) -> Result<(), Stop> {
        let outcome = if in_place && self.pack.is_none() {
            self.rename_parts(changed).await
        } else {
            self.changes(changed).await
        };
        let sealed = self.flush().await;
        outcome.and(sealed)
    }

    async fn rename_parts(&self, changed: Option<Vec<String>>) -> Result<(), Stop> {
        let (trees, folders) = parts(self.origin, changed);
        for tree in trees {
            self.rename_in_place(&tree, true).await?;
        }
        for folder in folders {
            self.rename_in_place(&folder, false).await?;
        }
        Ok(())
    }

    fn in_place(&self) -> bool {
        self.origin == self.destination
    }

    async fn name_of(&self, folder: &str, entry: &Entry) -> Result<String, Stop> {
        let source = self.origin.join(join(folder, &entry.name));
        naming::name_of(self.rename, &entry.name, source, self.progress).await
    }

    fn is_copied(&self, destination: &str) -> bool {
        let path = self.destination.join(destination);
        if self.pack.is_some() {
            is_there(&path)
        } else {
            path.exists()
        }
    }

    /// What `sealed_with` holds for a copy up to date, `None` when the copies stay readable.
    fn mark(&self) -> Option<&str> {
        self.pack
            .map(|_| PACKED)
            .or_else(|| self.seal.map(|seal| seal.lock.id()))
    }

    fn plain_of<'r>(&self, destination: &'r str, name: &str) -> &'r str {
        if self.pack.is_some() {
            return destination.strip_suffix(PACKED).unwrap_or(destination);
        }
        if self.seal.is_none() || is_sealed(name) {
            return destination;
        }
        destination.strip_suffix(SEALED).unwrap_or(destination)
    }

    /// Whether a destination path is taken, in clear or, for an encrypting rule, encrypted. A rule
    /// that archives each file only looks at the archives.
    fn taken(&self, relative: &str) -> bool {
        if self.pack.is_some() {
            return self.is_copied(&format!("{relative}{PACKED}"));
        }
        self.destination.join(relative).exists()
            || (self.seal.is_some()
                && self
                    .destination
                    .join(format!("{relative}{SEALED}"))
                    .exists())
    }

    /// Keeps an unchanged copy, adopts an identical file, updates the copy of a mirror or resolves
    /// a name conflict. An encrypting rule never adopts, since an encrypted file cannot be compared
    /// with its original, and neither does one that archives each file.
    async fn plan(
        &self,
        folder: &str,
        entry: &Entry,
        facts: &Facts,
        record: Option<&Record>,
    ) -> Result<Plan, Stop> {
        let again = |record: &Record| {
            Plan::Copy(self.plain_of(&record.destination, &entry.name).to_owned())
        };
        let unchanged = record.filter(|record| {
            record.size == facts.size as i64
                && record.modified == entry.modified
                && self.is_copied(&record.destination)
        });
        if let Some(record) = unchanged {
            let mark = self.mark();
            if mark.is_none() || record.sealed_with.as_deref() == mark {
                return Ok(Plan::Skip);
            }
            return Ok(again(record));
        }
        // A mirror updates its own copy in place, other conflicts follow the rule.
        if let Some(record) = record.filter(|_| self.mirror) {
            return Ok(again(record));
        }
        let name = self.name_of(folder, entry).await?;
        let wanted = join(folder, &name);
        // A copy made before a crash or by hand, with the same size and time, is adopted.
        if self.mark().is_none()
            && record.is_none()
            && same_file(&self.destination.join(&wanted), facts, entry.modified)
        {
            return Ok(Plan::Adopt(wanted));
        }
        if !self.taken(&wanted) {
            return Ok(Plan::Copy(wanted));
        }
        Ok(match self.resolution {
            DuplicateResolution::Overwrite => Plan::Copy(wanted),
            DuplicateResolution::Ignore => Plan::Skip,
            DuplicateResolution::Copy => {
                let beside = self.destination.join(folder);
                let free = if self.pack.is_some() {
                    numbered(&name, |name| {
                        !is_there(&beside.join(format!("{name}{PACKED}")))
                    })
                } else {
                    free_name_beside(&beside, &name, self.seal.is_some())
                };
                Plan::Copy(join(folder, &free))
            }
        })
    }

    /// Hands the waiting originals to the engine and records the copies it wrote. A copy not
    /// written leaves the previous one in place.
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
        if self.scope().interrupted() {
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
                cloud: None,
            };
            self.scope()
                .note(&pending.folder, &pending.name, copied)
                .await?;
        }
        self.settle(written, missed).await
    }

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

    /// Retires the replaced copies, and puts back those whose replacement was not written.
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

    async fn rename_file(&self, folder: &str, entry: &Entry, facts: &Facts) -> Result<(), Stop> {
        if !self.filters.admits(&entry.name, facts) {
            return Ok(());
        }
        let mut name = self.name_of(folder, entry).await?;
        if name == entry.name {
            return Ok(());
        }
        let directory = self.origin.join(folder);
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
        if self.rename.is_none() {
            return Err(Stop::Failed("there is nothing to rename".to_owned()));
        }
        let mut pending = vec![root.to_owned()];
        while let Some(folder) = pending.pop() {
            if self.scope().interrupted() {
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
                self.rename_file(&folder, entry, &facts).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/files/sync.rs"]
mod tests;
