//! Runs the rules, one run per rule and at most two at a time, shown among the launcher operations.

use crate::{
    files::{
        archive::{self, Archive, Form},
        cloud::{self, CloudCopy, Places, Sealing},
        packer::Packer,
        storage::{self, Storage},
        sync::{Sealer, Sync},
        trash::Trash,
        walk::{Progress, Scope, Stop, TEMPORARY},
    },
    launcher::{cipher::Lock, client::Launcher, cloud::Refusal},
    rules::{
        self,
        filters::{self, Clock},
        ArchiveScope, DuplicateResolution, FileOperation, StoredRule, SyncMode,
    },
    runs::scheduler,
    ApiError,
};
use aes_gcm::Aes256Gcm;
use serde_json::json;
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Notify, Semaphore};

const RUNS_AT_ONCE: usize = 2;
/// Wait before a cloud rule tries again. Shorter than the longest sleep of the scheduler, which
/// would forget the time.
#[cfg(not(test))]
pub const TRY_AGAIN: Duration = Duration::from_secs(10 * 60);
#[cfg(test)]
pub const TRY_AGAIN: Duration = Duration::from_millis(300);
/// Time a comparison with the cloud disk is trusted. Shorter than a day, so the runs of a daily
/// rule always compare.
const CHECKED_FOR_MS: i64 = 20 * 60 * 60 * 1000;
const REPORT: Duration = Duration::from_secs(3);
/// Time given to runs to stop when the app shuts down.
const STOP_WAIT: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 1000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

#[derive(Debug, Clone)]
pub enum Disks {
    Granted,
    #[cfg(test)]
    Fixed(Storage),
}

impl Disks {
    fn storage(&self) -> Result<Storage, String> {
        match self {
            Self::Granted => Storage::from_env(),
            #[cfg(test)]
            Self::Fixed(storage) => Ok(storage.clone()),
        }
    }
}

pub struct Runner {
    database: SqlitePool,
    cipher: Arc<Aes256Gcm>,
    launcher: Launcher,
    disks: Disks,
    /// App state directory, home of the archive symlink folders.
    work: PathBuf,
    seven_zip: String,
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
    permits: Semaphore,
    /// Uploads may take hours, so they never keep the copies on the disks waiting.
    uploads: Semaphore,
    next: Mutex<HashMap<String, i64>>,
    schedule: Notify,
    watch: Notify,
}

impl Runner {
    pub fn new(
        database: SqlitePool,
        cipher: Arc<Aes256Gcm>,
        launcher: Launcher,
        disks: Disks,
        work: PathBuf,
    ) -> Self {
        Self {
            database,
            cipher,
            launcher,
            disks,
            work,
            seven_zip: std::env::var("NAS_BACKUP_7Z").unwrap_or_else(|_| "7z".to_owned()),
            active: Mutex::new(HashMap::new()),
            permits: Semaphore::new(RUNS_AT_ONCE),
            uploads: Semaphore::new(1),
            next: Mutex::new(HashMap::new()),
            schedule: Notify::new(),
            watch: Notify::new(),
        }
    }

    /// Reads the current disks, since the registry changes as disks come and go.
    pub fn storage(&self) -> Result<Storage, String> {
        self.disks.storage()
    }

    #[cfg(test)]
    pub fn with_seven_zip(mut self, program: &str) -> Self {
        program.clone_into(&mut self.seven_zip);
        self
    }

    pub fn database(&self) -> &SqlitePool {
        &self.database
    }

    pub fn launcher(&self) -> &Launcher {
        &self.launcher
    }

    pub fn cipher(&self) -> &Aes256Gcm {
        &self.cipher
    }

    /// The rules running now.
    pub fn running(&self) -> HashSet<String> {
        self.active
            .lock()
            .map(|active| active.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.active
            .lock()
            .is_ok_and(|active| active.contains_key(id))
    }

    pub fn stop(&self, id: &str) -> bool {
        self.active
            .lock()
            .ok()
            .and_then(|active| active.get(id).cloned())
            .map(|cancel| cancel.store(true, Ordering::Relaxed))
            .is_some()
    }

    pub fn next_run(&self, id: &str) -> Option<i64> {
        self.next.lock().ok()?.get(id).copied()
    }

    pub fn set_next(&self, id: &str, at: Option<i64>) {
        if let Ok(mut next) = self.next.lock() {
            match at {
                Some(at) => next.insert(id.to_owned(), at),
                None => next.remove(id),
            };
        }
    }

    pub fn keep_next(&self, ids: &[String]) {
        if let Ok(mut next) = self.next.lock() {
            next.retain(|id, _| ids.contains(id));
        }
    }

    pub fn forget_next(&self) {
        if let Ok(mut next) = self.next.lock() {
            next.clear();
        }
    }

    pub async fn schedule_changed(&self) {
        self.schedule.notified().await;
    }

    pub async fn watch_changed(&self) {
        self.watch.notified().await;
    }

    /// Propagates a rule change to its next run, the scheduler, the watcher and the launcher.
    pub async fn rules_changed(&self, id: Option<&str>) {
        if let Some(id) = id {
            scheduler::refresh(self, id).await;
        }
        self.schedule.notify_one();
        self.watch.notify_one();
        self.declare_background().await;
    }

    pub async fn declare_background(&self) {
        let needed: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM backup_rules WHERE enabled = 1)")
                .fetch_one(&self.database)
                .await
                .unwrap_or(false);
        self.launcher.background(needed).await;
    }

    /// Runs the whole origin or, for a real-time rule, the changed paths. Returns at once, and the
    /// end tells whether a cloud rule has to try again later.
    pub async fn start(
        this: &Arc<Self>,
        id: &str,
        changed: Option<Vec<String>>,
        by_hand: bool,
    ) -> Result<tokio::task::JoinHandle<bool>, ApiError> {
        let stored = rules::load(&this.database, &this.cipher, id)
            .await?
            .ok_or_else(|| ApiError::not_found("No such rule."))?;
        rules::require_passwords(&stored.rule)?;
        rules::folders::require(this, &stored).await?;
        let cancel = {
            let mut active = this
                .active
                .lock()
                .map_err(|_| ApiError::internal("the list of the runs is not readable"))?;
            if active.contains_key(id) {
                return Err(ApiError::conflict("The rule is running already."));
            }
            let cancel = Arc::new(AtomicBool::new(false));
            active.insert(id.to_owned(), Arc::clone(&cancel));
            cancel
        };
        let runner = Arc::clone(this);
        Ok(tokio::spawn(async move {
            let (id, scheduled) = (stored.rule.id.clone(), stored.rule.schedule.is_some());
            let again = runner.run(stored, changed, by_hand, &cancel).await;
            if let Ok(mut active) = runner.active.lock() {
                active.remove(&id);
            }
            if again && scheduled && !by_hand {
                let at = now_ms() + TRY_AGAIN.as_millis() as i64;
                let next = runner.next_run(&id).map_or(at, |next| next.min(at));
                runner.set_next(&id, Some(next));
                runner.schedule.notify_one();
            }
            again
        }))
    }

    /// Waits for any manual run to end, then for its own, and tells whether it has to try again
    /// later.
    pub async fn run_and_wait(this: &Arc<Self>, id: &str, changed: Option<Vec<String>>) -> bool {
        while this.is_running(id) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        match Self::start(this, id, changed, false).await {
            Ok(run) => run.await.unwrap_or(false),
            Err(error) => {
                eprintln!("<4>{id} did not run: {}", error.message);
                false
            }
        }
    }

    /// Stops every run and briefly waits for them to report the interruption.
    pub async fn shutdown(&self) {
        if let Ok(active) = self.active.lock() {
            for cancel in active.values() {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        let deadline = tokio::time::Instant::now() + STOP_WAIT;
        while tokio::time::Instant::now() < deadline
            && self.active.lock().is_ok_and(|active| !active.is_empty())
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn run(
        &self,
        stored: StoredRule,
        changed: Option<Vec<String>>,
        by_hand: bool,
        cancel: &Arc<AtomicBool>,
    ) -> bool {
        let rule = &stored.rule;
        let cloud = rule.folders.cloud.as_deref();
        let _permit = if cloud.is_some() {
            self.uploads.acquire().await
        } else {
            self.permits.acquire().await
        };
        // Without a connection an automatic run ends here, so no failed operation is shown at every
        // attempt.
        if let Some((disk, _)) = cloud.and_then(rules::cloud_target).filter(|_| !by_hand) {
            if let Err(refusal) = self.launcher.cloud_room(disk).await {
                if refusal.passes() {
                    self.close(rule, "failed", Some(&refusal.reason()), 0).await;
                    return true;
                }
            }
        }
        let task = format!("nas-backup-manager-{}-{}", plain_id(&rule.id), now_ms());
        let shown = self
            .launcher
            .start_task(&task, &format!("Backup: {}", rule.name))
            .await;
        let progress = Arc::new(Progress::default());
        let reporter = shown.then(|| {
            let (launcher, task, progress, cancel) = (
                self.launcher.clone(),
                task.clone(),
                Arc::clone(&progress),
                Arc::clone(cancel),
            );
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(REPORT).await;
                    if launcher.cancelled(&task).await {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    launcher
                        .update_task(&task, &json!({ "detail": detail(&progress) }))
                        .await;
                }
            })
        });

        let outcome = match cloud {
            Some(folder) => {
                self.upload(&stored, folder, changed, by_hand, cancel, &progress)
                    .await
            }
            None => {
                self.work(&stored, changed, by_hand, cancel, &progress)
                    .await
            }
        };
        if let Some(reporter) = reporter {
            reporter.abort();
        }
        let errors = progress.errors();
        let (status, message) = match outcome {
            Err(Stop::Interrupted) => ("interrupted", Some("Stopped before the end.".to_owned())),
            Err(Stop::Failed(reason)) => ("failed", Some(reason)),
            Ok(()) if !errors.is_empty() => (
                "failed",
                Some(format!(
                    "{} files were not copied or removed: {}",
                    errors.len(),
                    errors.join("; ")
                )),
            ),
            Ok(()) => ("ok", None),
        };
        let message = message.map(|message| message.chars().take(MAX_MESSAGE).collect::<String>());
        if let Some(reason) = &message {
            eprintln!("<3>backup {} ({}) {status}: {reason}", rule.name, rule.id);
        }
        if shown {
            let state = match status {
                "ok" => "done",
                "interrupted" => "cancelled",
                _ => "failed",
            };
            let detail = message.clone().unwrap_or_else(|| detail(&progress));
            self.launcher
                .update_task(
                    &task,
                    &json!({ "state": state, "detail": detail.chars().take(500).collect::<String>() }),
                )
                .await;
        }
        self.close(rule, status, message.as_deref(), progress.undated_count())
            .await;
        progress.again.load(Ordering::Relaxed)
    }

    async fn close(
        &self,
        rule: &rules::BackupRule,
        status: &str,
        message: Option<&str>,
        undated: usize,
    ) {
        let saved = sqlx::query(
            "UPDATE backup_rules SET last_run_at = ?, last_run_status = ?, last_run_message = ?,
                last_run_undated = ?
             WHERE id = ?",
        )
        .bind(now_ms())
        .bind(status)
        .bind(message)
        .bind(undated as i64)
        .bind(&rule.id)
        .execute(&self.database)
        .await;
        if let Err(error) = saved {
            eprintln!("<3>the outcome of {} was not saved: {error}", rule.id);
        }
    }

    async fn work(
        &self,
        stored: &StoredRule,
        changed: Option<Vec<String>>,
        by_hand: bool,
        cancel: &Arc<AtomicBool>,
        progress: &Progress,
    ) -> Result<(), Stop> {
        let rule = &stored.rule;
        let lock = self.encryption(rule).await?;
        let storage = self.storage().map_err(Stop::Failed)?;
        let origin = origin_of(rule, &storage)?;
        let destination = if rule.same_destination {
            origin.clone()
        } else {
            let path = rule
                .folders
                .destination
                .as_deref()
                .ok_or_else(|| Stop::Failed("the rule has no destination".to_owned()))?;
            storage.resolve(path, true).map_err(Stop::Failed)?
        };
        // Symlinks may make separate paths overlap.
        if !rule.same_destination
            && (storage::nested(&destination.path, &origin.path)
                || storage::nested(&origin.path, &destination.path))
        {
            return Err(Stop::Failed(
                "origin and destination are one inside the other on the disk".to_owned(),
            ));
        }
        let clock = Clock::now().await.map_err(Stop::Failed)?;
        let filters = filters::compile(&rule.filters, &clock).map_err(Stop::Failed)?;
        let configurations = &rule.operation_configurations;
        let rename = configurations.batch_rename.as_ref();
        let resolution = rule
            .duplicate_resolution
            .unwrap_or(DuplicateResolution::Ignore);
        let mirror = rule.sync_mode == SyncMode::Mirror && !rule.same_destination;
        self.network_ready(&rule.id, &origin, &destination, mirror)
            .await?;

        // Network disks have no NAS trash, so removed copies are deleted.
        let trash = (!destination.network).then(|| Trash::new(destination.volume.clone()));
        let links = archive::links_of(&self.work, &rule.id);
        let archive = configurations.archive.as_ref();
        if let Some(options) = archive.filter(|archive| archive.scope == ArchiveScope::Folder) {
            let stamp = stamp().await;
            let archive = Archive {
                seven_zip: &self.seven_zip,
                origin: &origin.path,
                destination: &destination.path,
                links: &links,
                filters: &filters,
                rename,
                options,
                mirror,
                resolution,
                verify: rule.verify_archived_files,
                previous: stored.archive_path.as_deref(),
                fingerprint: stored.archive_fingerprint.as_deref(),
                stamp: &stamp,
                cancel,
                progress,
            };
            let outcome = self
                .archive_folder(
                    rule,
                    &archive,
                    options.part_bytes().filter(|_| mirror),
                    &trash,
                )
                .await;
            let _ = std::fs::remove_dir_all(&links);
            return outcome;
        }

        let removable = self.removable(&rule.id, by_hand).await?;
        let sealer = lock.map(|lock| Sealer::new(&self.launcher, lock));
        let packer = archive.map(|options| Packer {
            seven_zip: &self.seven_zip,
            links: &links,
            options,
            cancel,
        });
        let sync = Sync {
            db: &self.database,
            rule_id: &rule.id,
            origin: &origin.path,
            destination: &destination.path,
            filters: &filters,
            rename,
            mirror,
            resolution,
            verify: rule.verify_archived_files,
            cancel,
            progress,
            trash: trash.as_ref(),
            removable,
            seal: sealer.as_ref(),
            pack: packer.as_ref(),
        };
        let whole = changed.is_none();
        let outcome = sync.run_parts(rule.same_destination, changed).await;
        if packer.is_some() {
            let _ = std::fs::remove_dir_all(&links);
            if outcome.is_ok() && mirror && whole && progress.errors().is_empty() {
                let form = Form::Files;
                self.retire_others(rule, &destination.path, trash.as_ref(), form, progress)
                    .await?;
            }
        }
        if let (Ok(()), Some(sealer)) = (&outcome, &sealer) {
            if let Err(reason) = self.keep_key_file(sealer.lock(), &destination.path).await {
                progress.fail(format!(
                    "the key file was not copied beside the backup: {reason}"
                ));
            }
        }
        outcome
    }

    /// Writes the archive of the whole folder, in independent parts of `limit` bytes for a mirror
    /// with a size.
    async fn archive_folder(
        &self,
        rule: &rules::BackupRule,
        archive: &Archive<'_>,
        limit: Option<u64>,
        trash: &Option<Trash>,
    ) -> Result<(), Stop> {
        let form = if let Some(limit) = limit {
            archive
                .run_in_parts(&self.database, &rule.id, limit, trash.as_ref())
                .await?;
            Form::Parts
        } else {
            let made = archive.run(rule.same_destination).await?;
            if !made.unchanged {
                sqlx::query(
                    "UPDATE backup_rules SET archive_path = ?, archive_fingerprint = ? WHERE id = ?",
                )
                .bind(&made.path)
                .bind(&made.fingerprint)
                .bind(&rule.id)
                .execute(&self.database)
                .await?;
            }
            Form::Whole
        };
        if !archive.mirror {
            return Ok(());
        }
        let (folder, progress) = (archive.destination, archive.progress);
        self.retire_others(rule, folder, trash.as_ref(), form, progress)
            .await
    }

    async fn retire_others(
        &self,
        rule: &rules::BackupRule,
        destination: &std::path::Path,
        trash: Option<&Trash>,
        form: Form,
        progress: &Progress,
    ) -> Result<(), Stop> {
        archive::retire_others(&self.database, &rule.id, destination, trash, form, progress).await
    }

    async fn upload(
        &self,
        stored: &StoredRule,
        folder: &str,
        changed: Option<Vec<String>>,
        by_hand: bool,
        cancel: &Arc<AtomicBool>,
        progress: &Progress,
    ) -> Result<(), Stop> {
        let rule = &stored.rule;
        let (disk, folder) = rules::cloud_target(folder)
            .ok_or_else(|| Stop::Failed("the rule names no cloud disk".to_owned()))?;
        let lock = self.encryption(rule).await?;
        let storage = self.storage().map_err(Stop::Failed)?;
        let origin = origin_of(rule, &storage)?;
        let clock = Clock::now().await.map_err(Stop::Failed)?;
        let filters = filters::compile(&rule.filters, &clock).map_err(Stop::Failed)?;
        let mirror = rule.sync_mode == SyncMode::Mirror;
        self.origin_ready(&rule.id, &origin, mirror).await?;
        let seal = match lock {
            Some(lock) => Some(Sealing {
                lock,
                folder: storage
                    .staging(&origin)
                    .ok_or_else(|| {
                        Stop::Failed("no disk of the NAS can hold the encrypted copies".to_owned())
                    })?
                    .join(format!("{TEMPORARY}cloud-{}", plain_id(&rule.id))),
            }),
            None => None,
        };

        let refused = |refusal: Refusal| {
            if refusal.passes() {
                progress.again.store(true, Ordering::Relaxed);
            }
            Stop::Failed(refusal.reason())
        };
        let room = self.launcher.cloud_room(disk).await.map_err(refused)?;
        let top = cloud::top(&self.launcher, disk, folder)
            .await
            .map_err(refused)?;
        self.same_folder(&rule.id, &top).await?;
        let thorough = changed.is_none() && (by_hand || self.check_due(&rule.id).await?);
        let copy = CloudCopy {
            scope: Scope {
                db: &self.database,
                rule_id: &rule.id,
                origin: &origin.path,
                mirror,
                cancel,
                progress,
                removable: self.removable(&rule.id, by_hand).await?,
            },
            launcher: &self.launcher,
            disk,
            filters: &filters,
            rename: rule.operation_configurations.batch_rename.as_ref(),
            seal,
            thorough,
            places: Places::starting(top, room),
        };
        copy.run(changed).await?;
        if thorough {
            sqlx::query("UPDATE backup_rules SET cloud_checked_at = ? WHERE id = ?")
                .bind(now_ms())
                .bind(&rule.id)
                .execute(&self.database)
                .await?;
        }
        if let Some(seal) = &copy.seal {
            let kept = match self.launcher.key_file(&seal.lock).await {
                Ok(content) => copy.keep_key_file(&content).await,
                Err(reason) => Err(reason),
            };
            if let Err(reason) = kept {
                progress.fail(format!(
                    "the key file was not copied beside the backup: {reason}"
                ));
            }
        }
        Ok(())
    }

    /// Forgets the copies of a rule whose cloud folder is a new one, for example after the old went
    /// to the trash.
    async fn same_folder(&self, rule: &str, folder: &str) -> Result<(), Stop> {
        let mut transaction = self.database.begin().await?;
        let changed = sqlx::query(
            "UPDATE backup_rules SET cloud_folder = ?1 WHERE id = ?2 AND cloud_folder IS NOT ?1",
        )
        .bind(folder)
        .bind(rule)
        .execute(&mut *transaction)
        .await?;
        if changed.rows_affected() > 0 {
            sqlx::query("DELETE FROM rule_files WHERE rule_id = ?")
                .bind(rule)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Tells whether the copies of a cloud rule were not compared with the cloud disk for a day.
    async fn check_due(&self, rule: &str) -> Result<bool, sqlx::Error> {
        let last: Option<i64> =
            sqlx::query_scalar("SELECT cloud_checked_at FROM backup_rules WHERE id = ?")
                .bind(rule)
                .fetch_one(&self.database)
                .await?;
        Ok(last.is_none_or(|last| (now_ms() - last).abs() >= CHECKED_FOR_MS))
    }

    /// Copies a run may remove, any number when started by hand.
    async fn removable(&self, rule: &str, by_hand: bool) -> Result<u64, sqlx::Error> {
        if by_hand {
            Ok(u64::MAX)
        } else {
            self.copies(rule).await.map(removable)
        }
    }

    /// Nothing is copied while the engine is not active, so no readable copy is written.
    async fn encryption(&self, rule: &rules::BackupRule) -> Result<Option<Lock>, Stop> {
        if !rule.operations.contains(&FileOperation::Encrypt) {
            return Ok(None);
        }
        let lock = rule
            .operation_configurations
            .encrypt
            .as_ref()
            .and_then(rules::CryptConfiguration::lock)
            .ok_or_else(|| Stop::Failed("the rule has no encryption key yet".to_owned()))?;
        self.launcher
            .cipher_ready()
            .await
            .map_err(|reason| Stop::Failed(format!("{reason}, so nothing was copied")))?;
        Ok(Some(lock))
    }

    /// Writes the key file of the rule when it changed, so the copies open with the password even
    /// without the NAS. The files of other keys stay for the copies they still open.
    async fn keep_key_file(
        &self,
        lock: &Lock,
        destination: &std::path::Path,
    ) -> Result<(), String> {
        let content = self.launcher.key_file(lock).await?;
        let name = lock.key_file_name();
        let (target, temporary) = (
            destination.join(&name),
            destination.join(format!("{TEMPORARY}{name}")),
        );
        tokio::task::spawn_blocking(move || {
            if std::fs::read_to_string(&target).is_ok_and(|current| current == content) {
                return Ok(());
            }
            std::fs::write(&temporary, content)
                .and_then(|()| std::fs::rename(&temporary, &target))
                .map_err(|error| {
                    let _ = std::fs::remove_file(&temporary);
                    error.to_string()
                })
        })
        .await
        .map_err(|error| error.to_string())?
    }

    async fn copies(&self, rule: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM rule_files WHERE rule_id = ?")
            .bind(rule)
            .fetch_one(&self.database)
            .await
    }

    async fn network_ready(
        &self,
        rule: &str,
        origin: &storage::Folder,
        destination: &storage::Folder,
        mirror: bool,
    ) -> Result<(), Stop> {
        if destination.network {
            storage::holds_files(&destination.volume)
                .await
                .map_err(Stop::Failed)?;
        }
        self.origin_ready(rule, origin, mirror).await
    }

    /// A network origin that looks empty while a mirror holds copies from it is a lost share, so
    /// the run stops.
    async fn origin_ready(
        &self,
        rule: &str,
        origin: &storage::Folder,
        mirror: bool,
    ) -> Result<(), Stop> {
        if !origin.network
            || storage::holds_files(&origin.path)
                .await
                .map_err(Stop::Failed)?
        {
            return Ok(());
        }
        if mirror && self.copies(rule).await? > 0 {
            return Err(Stop::Failed(
                "the network disk shows no file, so nothing was removed from the backup".to_owned(),
            ));
        }
        Ok(())
    }
}

fn origin_of(rule: &rules::BackupRule, storage: &Storage) -> Result<storage::Folder, Stop> {
    let path = rule
        .folders
        .origin
        .as_deref()
        .ok_or_else(|| Stop::Failed("the rule has no origin".to_owned()))?;
    storage.resolve(path, false).map_err(Stop::Failed)
}

fn plain_id(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect()
}

const REMOVABLE_AT_LEAST: u64 = 100;

/// Copies an automatic run may remove, a quarter of the total and at least `REMOVABLE_AT_LEAST`.
pub fn removable(copies: i64) -> u64 {
    (copies.max(0) as u64 / 4).max(REMOVABLE_AT_LEAST)
}

fn detail(progress: &Progress) -> String {
    let copied = progress.copied.load(Ordering::Relaxed);
    let removed = progress.removed.load(Ordering::Relaxed);
    let mut detail = format!("{copied} file");
    if removed > 0 {
        detail.push_str(&format!(", {removed} rimossi"));
    }
    match progress.undated_count() {
        0 => {}
        1 => detail.push_str(", 1 foto senza data non rinominata"),
        undated => detail.push_str(&format!(", {undated} foto senza data non rinominate")),
    }
    detail
}

/// `YYYYMMDD-HHMM` in the NAS local time, for archive names.
async fn stamp() -> String {
    tokio::process::Command::new("date")
        .arg("+%Y%m%d-%H%M")
        .output()
        .await
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|stamp| stamp.len() == 13)
        .unwrap_or_else(|| (now_ms() / 1000).to_string())
}

#[cfg(test)]
#[path = "../../tests/unit/runs/runner.rs"]
mod tests;
