//! Copies a rule from the NAS to a folder of a cloud disk, through the launcher. The records are
//! the ones of the copies on a disk, with the identifier of each copy on the service.
//!
//! Every copy carries a note with the size, the time and the key of its original. With it a run
//! recognizes the copies already there when the records are lost, instead of uploading them again.
//!
//! An encrypting rule has the engine write the copies in a folder of the NAS, a group at a time,
//! and each one is deleted once uploaded. Nothing readable leaves the NAS, except for files that
//! were already encrypted in the origin and leave as they are.

use crate::{
    files::{
        storage,
        sync::{numbered, sealed_of, SEALED},
        walk::{blocking, join, parent_of, Copied, Entry, Place, Record, Scope, Stop},
    },
    launcher::{
        cipher::{Lock, MAX_BODY},
        client::Launcher,
        cloud::{CloudFile, Refusal, Upload},
    },
    rules::{
        filters::{Facts, Filters},
        rename, BatchRenameConfiguration,
    },
};
use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Mutex, MutexGuard, PoisonError},
};

/// Encrypted copies waiting on the NAS at once, in number and in bytes. A larger file goes alone.
const SEALED_AT_ONCE: usize = 200;
const SEALED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Room left on the disk that holds the encrypted copies until they are uploaded.
const SPARE: u64 = 1024 * 1024 * 1024;

/// Encryption of the copies before they leave the NAS.
pub struct Sealing {
    pub lock: Lock,
    /// Folder of the rule on a disk of the NAS, removed at the end of the run.
    pub folder: PathBuf,
}

/// What a run learns as it goes.
#[derive(Default)]
pub struct Places {
    /// Folders on the cloud disk, by the folder of the origin.
    folders: HashMap<String, String>,
    pending: Vec<Pending>,
    /// Bytes left on the account, `None` when unknown or without a limit.
    room: Option<u64>,
}

/// A copy to upload.
struct Pending {
    folder: String,
    name: String,
    source: PathBuf,
    /// Folder on the cloud disk.
    parent: String,
    /// Name of a readable copy, used when the original is already encrypted.
    plain: String,
    /// Name of the copy, the encrypted one when the rule encrypts.
    wanted: String,
    replace: Option<String>,
    size: i64,
    modified: i64,
}

pub struct CloudCopy<'a> {
    pub scope: Scope<'a>,
    pub launcher: &'a Launcher,
    pub disk: &'a str,
    pub filters: &'a Filters,
    pub rename: Option<&'a BatchRenameConfiguration>,
    pub seal: Option<Sealing>,
    /// Whether every folder is compared with the cloud disk, which finds the copies removed there.
    pub thorough: bool,
    pub places: Mutex<Places>,
}

impl Places {
    /// Starts from the folder of the rule and the room of the account.
    pub fn starting(top: String, room: Option<u64>) -> Mutex<Self> {
        Mutex::new(Self {
            folders: HashMap::from([(String::new(), top)]),
            pending: Vec::new(),
            room,
        })
    }
}

/// The folder of a rule on the cloud disk, made when missing.
pub async fn top(launcher: &Launcher, disk: &str, folder: &str) -> Result<String, Refusal> {
    let mut parent: Option<String> = None;
    for name in folder.split('/').filter(|name| !name.is_empty()) {
        parent = Some(launcher.cloud_folder(disk, parent.as_deref(), name).await?);
    }
    parent.ok_or_else(|| Refusal::Unreadable("the rule names no folder".to_owned()))
}

impl Place for CloudCopy<'_> {
    fn scope(&self) -> Scope<'_> {
        self.scope
    }

    async fn files(
        &self,
        folder: &str,
        entries: &[Entry],
        records: &HashMap<String, Record>,
    ) -> Result<(), Stop> {
        let lock = self.lock();
        let current = |entry: &Entry, facts: &Facts| {
            records.get(&entry.name).is_some_and(|record| {
                record.size == facts.size as i64
                    && record.modified == entry.modified
                    && record.sealed_with.as_deref() == lock
            })
        };
        let wanted: Vec<(&Entry, Facts)> = entries
            .iter()
            .filter_map(|entry| entry.file.map(|facts| (entry, facts)))
            .filter(|(entry, facts)| self.filters.admits(&entry.name, facts))
            .filter(|(entry, facts)| self.thorough || !current(entry, facts))
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let what = format!(
            "{} was not copied",
            self.scope.origin.join(folder).display()
        );
        let (parent, there) = match self.listed(folder).await {
            Ok(listed) => listed,
            Err(refusal) => return self.refused(&refusal, &what),
        };
        let mut names = Names::of(records, &there);
        for (entry, facts) in wanted {
            if self.scope.interrupted() {
                return Err(Stop::Interrupted);
            }
            let kept = records
                .get(&entry.name)
                .and_then(|record| record.cloud.as_deref())
                .filter(|id| there.iter().any(|file| file.id == *id));
            if kept.is_some() && current(entry, &facts) {
                continue;
            }
            let plain = self.rename.map_or_else(
                || entry.name.clone(),
                |rename| rename::renamed(&entry.name, rename),
            );
            let name = if lock.is_some() {
                sealed_of(&plain)
            } else {
                plain.clone()
            };
            let mut copy = Pending {
                folder: folder.to_owned(),
                name: entry.name.clone(),
                source: self.scope.origin.join(join(folder, &entry.name)),
                parent: parent.clone(),
                replace: kept.map(str::to_owned),
                plain,
                wanted: name,
                size: facts.size as i64,
                modified: entry.modified,
            };
            if copy.replace.is_none() {
                if let Some(found) = names.unowned(&there, &copy) {
                    if found.note.as_deref() == Some(&self.note_of(&copy)) {
                        self.record(&copy, found).await?;
                        continue;
                    }
                    copy.replace = Some(found.id.clone());
                }
            }
            names.settle(&mut copy, records.get(&entry.name));
            self.add(copy).await?;
        }
        Ok(())
    }

    async fn discard(&self, record: &Record) -> Result<Result<(), String>, Stop> {
        let Some(id) = &record.cloud else {
            return Ok(Ok(()));
        };
        match self.launcher.cloud_trash(self.disk, id).await {
            Ok(()) => Ok(Ok(())),
            Err(refusal) if refusal.concerns_one_file() => Ok(Err(format!(
                "{} cannot be removed from the cloud disk: {}",
                record.destination,
                refusal.reason()
            ))),
            Err(refusal) => Err(self.stop(&refusal)),
        }
    }

    /// Moves to the trash the folder and those above it, as long as they are gone from the origin
    /// and empty on the cloud disk.
    async fn emptied(&self, folder: &str) -> Result<(), Stop> {
        let mut at = folder;
        while !at.is_empty() && !self.scope.origin.join(at).exists() {
            let removed = async {
                let (id, there) = self.listed(at).await?;
                if there.is_empty() {
                    self.launcher.cloud_trash(self.disk, &id).await?;
                }
                Ok(there.is_empty())
            };
            match removed.await {
                Ok(true) => {
                    self.places().folders.remove(at);
                }
                Ok(false) => break,
                Err(refusal) => {
                    return self.refused(&refusal, &format!("{at} stays on the cloud disk"))
                }
            }
            at = parent_of(at);
        }
        Ok(())
    }
}

/// Names of the copies of a folder, so that two originals never take the same one.
struct Names<'r> {
    owned: HashSet<&'r str>,
    used: HashSet<String>,
}

impl<'r> Names<'r> {
    fn of(records: &'r HashMap<String, Record>, there: &[CloudFile]) -> Self {
        let kept = records.values().filter_map(|record| {
            let id = record.cloud.as_deref()?;
            there
                .iter()
                .any(|file| file.id == id)
                .then_some((id, record))
        });
        let (mut owned, mut used) = (HashSet::new(), HashSet::new());
        for (id, record) in kept {
            owned.insert(id);
            used.insert(last(&record.destination).to_owned());
        }
        Self { owned, used }
    }

    /// The file already on the cloud disk under the name of a copy that no record claims.
    fn unowned<'t>(&self, there: &'t [CloudFile], copy: &Pending) -> Option<&'t CloudFile> {
        let named = |name: &str| {
            there.iter().find(|file| {
                file.name == name
                    && !self.owned.contains(file.id.as_str())
                    && !self.used.contains(name)
            })
        };
        named(&copy.wanted).or_else(|| named(&copy.plain))
    }

    /// Gives a copy a name no other one uses.
    fn settle(&mut self, copy: &mut Pending, record: Option<&Record>) {
        if let Some(record) = record {
            self.used.remove(last(&record.destination));
        }
        if self.used.contains(&copy.wanted) || self.used.contains(&copy.plain) {
            let sealed = copy.wanted != copy.plain;
            let form = |plain: &str| {
                if sealed {
                    sealed_of(plain)
                } else {
                    plain.to_owned()
                }
            };
            copy.plain = numbered(&copy.plain, |plain| {
                !self.used.contains(plain) && !self.used.contains(&form(plain))
            });
            copy.wanted = form(&copy.plain);
        }
        self.used.insert(copy.wanted.clone());
    }
}

/// Last part of a relative path.
fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl CloudCopy<'_> {
    /// Runs the whole origin, or only what a real-time change touched, and leaves no encrypted copy
    /// on the NAS.
    pub async fn run(&self, changed: Option<Vec<String>>) -> Result<(), Stop> {
        let mut outcome = self.changes(changed).await;
        // A run stopped by the cloud disk or by hand has nowhere to send the copies still waiting.
        if !self.scope.interrupted() && !self.scope.progress.again.load(Ordering::Relaxed) {
            outcome = outcome.and(self.flush().await);
        }
        if let Some(seal) = &self.seal {
            let folder = seal.folder.clone();
            blocking(move || std::fs::remove_dir_all(folder))
                .await?
                .ok();
        }
        outcome
    }

    /// Uploads the key file of the rule beside its copies when it changed, so they open with the
    /// password even without the NAS.
    pub async fn keep_key_file(&self, content: &str) -> Result<(), String> {
        let Some(seal) = &self.seal else {
            return Ok(());
        };
        let (parent, there) = self.listed("").await.map_err(|refusal| refusal.reason())?;
        let name = seal.lock.key_file_name();
        let mut hasher = DefaultHasher::new();
        content.hash(&mut hasher);
        let note = format!("key:{:x}", hasher.finish());
        let there = there.iter().find(|file| file.name == name);
        if there.is_some_and(|file| file.note.as_deref() == Some(&note)) {
            return Ok(());
        }
        let (folder, file) = (seal.folder.clone(), seal.folder.join(&name));
        let (target, content) = (file.clone(), content.to_owned());
        blocking(move || {
            std::fs::create_dir_all(folder).and_then(|()| std::fs::write(target, content))
        })
        .await
        .map_err(|_| "the work on the disk stopped".to_owned())?
        .map_err(|error| error.to_string())?;
        let upload = Upload {
            content: &file,
            parent: &parent,
            name: &name,
            note: &note,
            modified: crate::files::walk::nanoseconds(Some(std::time::SystemTime::now())),
            replace: there.map(|file| file.id.as_str()),
        };
        let sent = self
            .launcher
            .cloud_upload(self.disk, upload, self.scope.cancel)
            .await;
        let _ = std::fs::remove_dir_all(&seal.folder);
        sent.map(drop).map_err(|refusal| refusal.reason())
    }

    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> Option<&str> {
        self.seal.as_ref().map(|seal| seal.lock.id())
    }

    fn note_of(&self, copy: &Pending) -> String {
        format!(
            "{}:{}:{}",
            copy.size,
            copy.modified,
            self.lock().unwrap_or_default()
        )
    }

    /// Stops the run for a reason that concerns every file.
    fn stop(&self, refusal: &Refusal) -> Stop {
        if *refusal == Refusal::Stopped {
            return Stop::Interrupted;
        }
        if refusal.passes() {
            self.scope.progress.again.store(true, Ordering::Relaxed);
        }
        Stop::Failed(refusal.reason())
    }

    fn refused(&self, refusal: &Refusal, what: &str) -> Result<(), Stop> {
        if !refusal.concerns_one_file() {
            return Err(self.stop(refusal));
        }
        self.scope
            .progress
            .fail(format!("{what}: {}", refusal.reason()));
        Ok(())
    }

    /// A folder of the origin on the cloud disk, made with those above it when missing.
    async fn folder_id(&self, folder: &str) -> Result<String, Refusal> {
        let (mut missing, mut at) = (Vec::new(), folder);
        let mut id = loop {
            let known = self.places().folders.get(at).cloned();
            if let Some(known) = known {
                break known;
            }
            missing.push(at);
            at = parent_of(at);
        };
        for path in missing.into_iter().rev() {
            id = self
                .launcher
                .cloud_folder(self.disk, Some(&id), last(path))
                .await?;
            self.places().folders.insert(path.to_owned(), id.clone());
        }
        Ok(id)
    }

    async fn listed(&self, folder: &str) -> Result<(String, Vec<CloudFile>), Refusal> {
        let id = self.folder_id(folder).await?;
        let there = self.launcher.cloud_files(self.disk, &id).await?;
        Ok((id, there))
    }

    async fn record(&self, copy: &Pending, file: &CloudFile) -> Result<(), Stop> {
        let copied = Copied {
            destination: &join(&copy.folder, &file.name),
            size: copy.size,
            modified: copy.modified,
            sealed_with: self.lock(),
            cloud: Some(&file.id),
        };
        self.scope.note(&copy.folder, &copy.name, copied).await
    }

    /// Uploads a copy, or keeps it until there are enough for the encryption engine.
    async fn add(&self, copy: Pending) -> Result<(), Stop> {
        if self.seal.is_none() {
            return self.upload(&copy, &copy.source, &copy.wanted).await;
        }
        let full = {
            let mut places = self.places();
            places.pending.push(copy);
            let bytes: u64 = places.pending.iter().map(|copy| copy.size as u64).sum();
            // Both paths of a copy travel in one request to the engine.
            let request: usize = places
                .pending
                .iter()
                .map(|copy| 2 * copy.source.as_os_str().len() + 128)
                .sum();
            places.pending.len() >= SEALED_AT_ONCE
                || bytes >= SEALED_BYTES
                || request + 4096 > MAX_BODY
        };
        if full {
            self.flush().await
        } else {
            Ok(())
        }
    }

    async fn upload(&self, copy: &Pending, content: &Path, name: &str) -> Result<(), Stop> {
        let what = format!("{} was not uploaded", copy.source.display());
        let size = match tokio::fs::metadata(content).await {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                self.scope.progress.fail(format!("{what}: {error}"));
                return Ok(());
            }
        };
        if self.places().room.is_some_and(|room| room < size) {
            return Err(self.stop(&Refusal::Code("cloud_full".to_owned())));
        }
        let upload = Upload {
            content,
            parent: &copy.parent,
            name,
            note: &self.note_of(copy),
            modified: copy.modified,
            replace: copy.replace.as_deref(),
        };
        match self
            .launcher
            .cloud_upload(self.disk, upload, self.scope.cancel)
            .await
        {
            Ok(file) => {
                if let Some(room) = &mut self.places().room {
                    *room = room.saturating_sub(size);
                }
                self.scope.progress.copied.fetch_add(1, Ordering::Relaxed);
                self.record(copy, &file).await
            }
            Err(refusal) => self.refused(&refusal, &what),
        }
    }

    /// Has the engine encrypt the waiting originals into the folder of the rule on the NAS, then
    /// uploads each copy and deletes it.
    async fn flush(&self) -> Result<(), Stop> {
        let batch = std::mem::take(&mut self.places().pending);
        let Some(seal) = self.seal.as_ref().filter(|_| !batch.is_empty()) else {
            return Ok(());
        };
        let folder = seal.folder.clone();
        blocking(move || empty(&folder))
            .await?
            .map_err(|error| Stop::Failed(format!("the copies cannot be encrypted: {error}")))?;
        let bytes: u64 = batch.iter().map(|copy| copy.size as u64).sum();
        if storage::free_bytes(&seal.folder)
            .await
            .is_some_and(|free| free < bytes.saturating_add(SPARE))
        {
            return Err(Stop::Failed(
                "the disk of the NAS has no room to encrypt the copies before the upload"
                    .to_owned(),
            ));
        }
        let copies: Vec<(PathBuf, PathBuf)> = batch
            .iter()
            .enumerate()
            .map(|(index, copy)| {
                let target = seal.folder.join(format!("{index}{SEALED}"));
                (copy.source.clone(), target)
            })
            .collect();
        let report = self
            .launcher
            .copy(&copies, &seal.lock, self.scope.cancel)
            .await
            .map_err(|reason| Stop::Failed(format!("the copies were not encrypted: {reason}")))?;
        for (copy, (source, target)) in batch.iter().zip(&copies) {
            if self.scope.interrupted() {
                return Err(Stop::Interrupted);
            }
            if report.written.contains(target) {
                self.upload(copy, target, &copy.wanted).await?;
                let _ = tokio::fs::remove_file(target).await;
            } else if let Some(failure) = report.failures.iter().find(|one| one.path == *source) {
                self.scope.progress.fail(format!(
                    "{} cannot be encrypted: {}",
                    source.display(),
                    failure.error
                ));
            } else if report.state == "done" {
                self.upload(copy, source, &copy.plain).await?;
            }
        }
        Ok(())
    }
}

/// Makes the folder of the encrypted copies, without those a stopped run left there.
fn empty(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => std::fs::create_dir(folder),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/files/cloud.rs"]
mod tests;
