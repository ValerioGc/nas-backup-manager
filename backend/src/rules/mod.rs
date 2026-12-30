//! Backup rules with their model, validation and storage. Passwords are stored encrypted and never
//! go back to the browser. The one of an encrypting rule is never stored, it only closes the key
//! the engine creates.

pub mod filters;
pub mod folders;
pub mod rename;
pub mod schedule;
pub mod secrets;
pub mod transfer;

use crate::{
    launcher::{cipher, client::Launcher},
    runs::runner::{now_ms, Runner},
    ApiError, AppState,
};
use aes_gcm::Aes256Gcm;
use axum::{
    extract::{Path as UrlPath, State},
    http::StatusCode,
    Json,
};
use schedule::{Frequency, RuleSchedule};
use secrets::{decrypt_secret, encrypt_secret};
use serde::{Deserialize, Serialize};
use sqlx::{sqlite::SqliteRow, Row, SqlitePool};
use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    hash::{Hash, Hasher},
    path::{Component, Path},
};

const MAX_NAME: usize = 80;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRule {
    pub id: String,
    #[serde(rename = "type")]
    pub rule_type: String,
    #[serde(default)]
    pub name: String,
    pub created_at: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub folders: RuleFolders,
    /// Real-time rule that writes into the folder it watches.
    #[serde(default)]
    pub same_destination: bool,
    #[serde(default)]
    pub sync_mode: SyncMode,
    #[serde(default)]
    pub schedule: Option<RuleSchedule>,
    pub filters: Vec<OriginFilter>,
    #[serde(default)]
    pub operations: Vec<FileOperation>,
    #[serde(default)]
    pub operation_configurations: FileOperationConfigurations,
    #[serde(default)]
    pub duplicate_resolution: Option<DuplicateResolution>,
    #[serde(default)]
    pub verify_archived_files: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuleFolders {
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub destination: Option<String>,
    /// Cloud disk and folder in it, as `/c-0123456789ab/Photos`.
    #[serde(default)]
    pub cloud: Option<String>,
}

impl BackupRule {
    pub fn is_real_time(&self) -> bool {
        self.schedule.is_none() && matches!(self.rule_type.as_str(), "rtl" | "cloud")
    }
}

pub fn cloud_target(path: &str) -> Option<(&str, &str)> {
    let (disk, folder) = path.strip_prefix('/')?.split_once('/')?;
    let folder = folder.trim_matches('/');
    (!disk.is_empty() && !folder.is_empty()).then_some((disk, folder))
}

/// Whether the destination mirrors the origin, deletions included, or only receives copies.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SyncMode {
    #[default]
    Mirror,
    Copy,
}

impl SyncMode {
    pub fn id(self) -> &'static str {
        match self {
            Self::Mirror => "mirror",
            Self::Copy => "copy",
        }
    }

    fn parse(id: &str) -> Self {
        if id == "copy" {
            Self::Copy
        } else {
            Self::Mirror
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FileOperation {
    BatchRename,
    Archive,
    Encrypt,
}

/// What to do with a destination file the rule did not create.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DuplicateResolution {
    Overwrite,
    Ignore,
    Copy,
}

impl DuplicateResolution {
    fn id(self) -> &'static str {
        match self {
            Self::Overwrite => "overwrite",
            Self::Ignore => "ignore",
            Self::Copy => "copy",
        }
    }

    fn parse(id: &str) -> Option<Self> {
        [Self::Overwrite, Self::Ignore, Self::Copy]
            .into_iter()
            .find(|resolution| resolution.id() == id)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileOperationConfigurations {
    #[serde(default)]
    pub batch_rename: Option<BatchRenameConfiguration>,
    #[serde(default)]
    pub archive: Option<ArchiveConfiguration>,
    #[serde(default)]
    pub encrypt: Option<CryptConfiguration>,
}

impl FileOperationConfigurations {
    fn passwords(&self) -> impl Iterator<Item = &String> {
        self.archive.iter().map(|archive| &archive.password)
    }

    fn passwords_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.archive.iter_mut().map(|archive| &mut archive.password)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BatchRenameConfiguration {
    /// Preview sample only, never used to rename.
    pub filename: String,
    pub separator: String,
    pub prefix: String,
    pub position: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveConfiguration {
    pub archive_name: String,
    pub password: String,
    pub encrypt_file_info: bool,
    pub verify_archive: bool,
    #[serde(default)]
    pub scope: ArchiveScope,
    /// Decimal megabytes over which the archive is divided, `None` for an archive never divided.
    #[serde(default)]
    pub max_part_mb: Option<u64>,
}

impl ArchiveConfiguration {
    pub fn part_bytes(&self) -> Option<u64> {
        self.max_part_mb.map(|size| size * 1_000_000)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveScope {
    /// One archive with the whole folder.
    #[default]
    Folder,
    /// An archive for each file.
    Files,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CryptConfiguration {
    /// `default` for the default password of the NAS, `rule` for a password of the rule.
    pub lock: String,
    /// Key of the rule in the engine, set by the backend once the key exists.
    #[serde(default)]
    pub key: Option<String>,
    /// Password of a new key of the rule, read once and never stored or sent back.
    #[serde(default, skip_serializing)]
    pub password: String,
    /// Sent to remove the key of the rule when it moves to the default password. Never stored or
    /// sent back.
    #[serde(default, skip_serializing)]
    pub forget: String,
}

impl CryptConfiguration {
    /// Who opens the copies, `None` while the key of the rule does not exist.
    pub fn lock(&self) -> Option<cipher::Lock> {
        match (self.lock.as_str(), &self.key) {
            ("default", _) => Some(cipher::Lock::Default),
            (_, Some(key)) => Some(cipher::Lock::Rule(key.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredOperationData {
    #[serde(default)]
    pub operations: Vec<FileOperation>,
    #[serde(default)]
    pub operation_configurations: FileOperationConfigurations,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OriginFilter {
    pub id: i64,
    #[serde(default = "include")]
    pub action: String,
    pub file_type: String,
    pub status: String,
    pub operator: Option<String>,
    pub value: String,
}

fn include() -> String {
    "include".to_owned()
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    /// Unix milliseconds.
    pub at: i64,
    /// `ok`, `failed` or `interrupted`.
    pub status: String,
    pub message: Option<String>,
    /// Photos not renamed because they have no dates.
    pub undated: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleView {
    #[serde(flatten)]
    pub rule: BackupRule,
    pub last_run: Option<LastRun>,
    /// Unix milliseconds, `None` for a rule that is real-time, disabled or not scheduled yet.
    pub next_run_at: Option<i64>,
    pub running: bool,
    /// Imported without its password, it stays off until the password is entered.
    pub missing_password: bool,
    /// Imported without these folders, it stays off until they are there or others are chosen.
    pub missing_folders: Vec<&'static str>,
}

#[derive(Clone, Debug)]
pub struct StoredRule {
    pub rule: BackupRule,
    pub archive_path: Option<String>,
    pub archive_fingerprint: Option<String>,
    /// The import did not find its folders on this NAS.
    pub folders_missing: bool,
}

/// Rule columns shared by every query that reads a rule.
macro_rules! columns {
    () => {
        "id, rule_type, name, created_at, enabled, operation_data, origin_path,
         destination_path, cloud_path, same_destination, sync_mode, schedule_frequency,
         schedule_minute, schedule_weekday, schedule_day, schedule_month, duplicate_resolution,
         verify_archived, last_run_at, last_run_status, last_run_message, last_run_undated,
         archive_path, archive_fingerprint, folders_missing"
    };
}

fn origin_filter(row: &SqliteRow) -> Result<OriginFilter, sqlx::Error> {
    Ok(OriginFilter {
        id: row.try_get("filter_id")?,
        action: row.try_get("action")?,
        file_type: row.try_get("file_type")?,
        status: row.try_get("status")?,
        operator: row.try_get("operator")?,
        value: row.try_get("value")?,
    })
}

async fn filters_of(
    db: &SqlitePool,
    id: Option<&str>,
) -> Result<HashMap<String, Vec<OriginFilter>>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT rule_id, filter_id, action, file_type, status, operator, value
         FROM origin_filters WHERE ?1 IS NULL OR rule_id = ?1 ORDER BY rule_id, position",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let mut filters: HashMap<String, Vec<OriginFilter>> = HashMap::new();
    for row in rows {
        filters
            .entry(row.try_get("rule_id")?)
            .or_default()
            .push(origin_filter(&row)?);
    }
    Ok(filters)
}

fn stored_rule(
    row: &SqliteRow,
    filters: &mut HashMap<String, Vec<OriginFilter>>,
    cipher: &Aes256Gcm,
) -> Result<(StoredRule, Option<LastRun>), ApiError> {
    let get = |error: sqlx::Error| ApiError::internal(error);
    let id: String = row.try_get("id").map_err(get)?;
    let operation_data: String = row.try_get("operation_data").map_err(get)?;
    let operation_data = decrypt_operation_data(&operation_data, cipher)?;
    let resolution: Option<String> = row.try_get("duplicate_resolution").map_err(get)?;
    let sync_mode: String = row.try_get("sync_mode").map_err(get)?;
    let last_at: Option<i64> = row.try_get("last_run_at").map_err(get)?;
    let last_status: Option<String> = row.try_get("last_run_status").map_err(get)?;
    let last_run = last_at.zip(last_status).map(|(at, status)| LastRun {
        at,
        status,
        message: row.try_get("last_run_message").ok().flatten(),
        undated: row.try_get("last_run_undated").unwrap_or_default(),
    });
    let rule = BackupRule {
        rule_type: row.try_get("rule_type").map_err(get)?,
        name: row.try_get("name").map_err(get)?,
        created_at: row.try_get("created_at").map_err(get)?,
        enabled: row.try_get("enabled").map_err(get)?,
        folders: RuleFolders {
            origin: row.try_get("origin_path").map_err(get)?,
            destination: row.try_get("destination_path").map_err(get)?,
            cloud: row.try_get("cloud_path").map_err(get)?,
        },
        same_destination: row.try_get("same_destination").map_err(get)?,
        sync_mode: SyncMode::parse(&sync_mode),
        schedule: stored_schedule(row).map_err(get)?,
        filters: filters.remove(&id).unwrap_or_default(),
        operations: operation_data.operations,
        operation_configurations: operation_data.operation_configurations,
        duplicate_resolution: resolution.as_deref().and_then(DuplicateResolution::parse),
        verify_archived_files: row.try_get("verify_archived").map_err(get)?,
        id,
    };
    Ok((
        StoredRule {
            rule,
            archive_path: row.try_get("archive_path").map_err(get)?,
            archive_fingerprint: row.try_get("archive_fingerprint").map_err(get)?,
            folders_missing: row.try_get("folders_missing").map_err(get)?,
        },
        last_run,
    ))
}

pub async fn load(
    db: &SqlitePool,
    cipher: &Aes256Gcm,
    id: &str,
) -> Result<Option<StoredRule>, ApiError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM backup_rules WHERE id = ?"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(ApiError::internal)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut filters = filters_of(db, Some(id)).await.map_err(ApiError::internal)?;
    stored_rule(&row, &mut filters, cipher).map(|(stored, _)| Some(stored))
}

pub async fn load_all(
    db: &SqlitePool,
    cipher: &Aes256Gcm,
) -> Result<Vec<(StoredRule, Option<LastRun>)>, ApiError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM backup_rules ORDER BY created_at, id"
    ))
    .fetch_all(db)
    .await
    .map_err(ApiError::internal)?;
    let mut filters = filters_of(db, None).await.map_err(ApiError::internal)?;
    rows.iter()
        .map(|row| stored_rule(row, &mut filters, cipher))
        .collect()
}

/// `None` for real-time rules and those saved before schedules existed.
fn stored_schedule(row: &SqliteRow) -> Result<Option<RuleSchedule>, sqlx::Error> {
    let frequency: Option<String> = row.try_get("schedule_frequency")?;
    let minute: Option<u16> = row.try_get("schedule_minute")?;
    let (Some(frequency), Some(minute)) = (frequency.as_deref().and_then(Frequency::parse), minute)
    else {
        return Ok(None);
    };
    Ok(Some(RuleSchedule {
        frequency,
        time: schedule::time_of(minute),
        weekday: row.try_get("schedule_weekday")?,
        day: row.try_get("schedule_day")?,
        month: row.try_get("schedule_month")?,
    }))
}

pub fn without_passwords(mut rule: BackupRule) -> BackupRule {
    rule.operation_configurations
        .passwords_mut()
        .for_each(String::clear);
    rule
}

pub async fn list_rules(State(state): State<AppState>) -> Result<Json<Vec<RuleView>>, ApiError> {
    // Read before the outcomes, or a run ending in between would look as if it never ran.
    let running = state.runner.running();
    let rules = load_all(&state.database, &state.secret_cipher).await?;
    let unsure = rules
        .iter()
        .filter(|(stored, _)| stored.folders_missing)
        .map(|(stored, _)| stored.rule.clone())
        .collect();
    let mut missing = folders::missing(&state.runner, unsure).await.into_iter();
    let mut views = Vec::with_capacity(rules.len());
    for (stored, last_run) in rules {
        let missing_folders = if stored.folders_missing {
            missing.next().unwrap_or_default()
        } else {
            Vec::new()
        };
        let id = stored.rule.id.clone();
        views.push(RuleView {
            next_run_at: state.runner.next_run(&id),
            running: running.contains(&id),
            missing_password: missing_password(&stored.rule),
            missing_folders,
            rule: without_passwords(stored.rule),
            last_run,
        });
    }
    Ok(Json(views))
}

pub async fn create_rule(
    State(state): State<AppState>,
    Json(rule): Json<BackupRule>,
) -> Result<(StatusCode, Json<BackupRule>), ApiError> {
    let mut rule = normalized(rule)?;
    validate_rule(&rule)?;
    if load(&state.database, &state.secret_cipher, &rule.id)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict("A rule with this id exists already."));
    }
    require_passwords(&rule)?;
    own_cloud_folder(&state.database, &rule).await?;
    prepare_key(state.runner.launcher(), &mut rule, None).await?;
    save(
        &state.database,
        &state.secret_cipher,
        &rule,
        Records::Keep,
        false,
    )
    .await?;
    state.runner.rules_changed(Some(&rule.id)).await;
    Ok((StatusCode::CREATED, Json(without_passwords(rule))))
}

/// What a rule about to be imported finds on this NAS.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RuleCheck {
    pub valid: bool,
    /// Folders the NAS does not have, without which the rule comes in turned off.
    pub missing: Vec<&'static str>,
}

/// Checks rules without saving them. Their passwords are not asked for.
pub async fn check_rules(
    State(state): State<AppState>,
    Json(mut rules): Json<Vec<BackupRule>>,
) -> Json<Vec<RuleCheck>> {
    rules.iter_mut().for_each(folders::drop_unusable);
    let missing = folders::missing(&state.runner, rules.clone()).await;
    Json(
        rules
            .into_iter()
            .zip(missing)
            .map(|(rule, missing)| RuleCheck {
                valid: normalized(rule).is_ok_and(|rule| validate_settings(&rule).is_ok()),
                missing,
            })
            .collect(),
    )
}

pub async fn update_rule(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(rule): Json<BackupRule>,
) -> Result<Json<BackupRule>, ApiError> {
    if rule.id != id {
        return Err(ApiError::bad_request(
            "The rule id does not match the address.",
        ));
    }
    let mut rule = normalized(rule)?;
    validate_rule(&rule)?;
    let current = load(&state.database, &state.secret_cipher, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such rule."))?;
    if state.runner.is_running(&id) {
        return Err(ApiError::conflict("The rule is running, stop it first."));
    }
    keep_passwords(&mut rule, &current.rule);
    require_passwords(&rule)?;
    own_cloud_folder(&state.database, &rule).await?;
    prepare_key(state.runner.launcher(), &mut rule, Some(&current.rule)).await?;
    // After a change of origin, destination or sync mode the previous copies no longer belong to
    // the rule and stay where they are.
    let records = records_after(&rule, &current.rule);
    let missing = current.folders_missing && folders::any_missing(&state.runner, &rule).await;
    rule.enabled &= !missing;
    save(
        &state.database,
        &state.secret_cipher,
        &rule,
        records,
        missing,
    )
    .await?;
    state.runner.rules_changed(Some(&id)).await;
    Ok(Json(without_passwords(rule)))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deletion {
    #[serde(default)]
    pub key_password: String,
}

fn rule_key(rule: &BackupRule) -> Option<&str> {
    rule.operation_configurations
        .encrypt
        .as_ref()
        .filter(|encrypt| encrypt.lock == "rule")
        .and_then(|encrypt| encrypt.key.as_deref())
}

/// Removes the key of a rule from the engine. A key already gone counts as removed.
async fn remove_key(launcher: &Launcher, key: &str, password: &str) -> Result<(), ApiError> {
    match launcher.remove_rule_key(key, password).await {
        Err(code) if code != "key_not_found" => Err(key_refusal(&code)),
        _ => Ok(()),
    }
}

/// Deletes a rule, and first the key of the rule when its password comes with the request.
pub async fn delete_rule(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    deletion: Option<Json<Deletion>>,
) -> Result<StatusCode, ApiError> {
    if state.runner.is_running(&id) {
        return Err(ApiError::conflict("The rule is running, stop it first."));
    }
    let Json(deletion) = deletion.unwrap_or_default();
    if !deletion.key_password.is_empty() {
        let current = load(&state.database, &state.secret_cipher, &id)
            .await?
            .ok_or_else(|| ApiError::not_found("No such rule."))?;
        if let Some(key) = rule_key(&current.rule) {
            remove_key(state.runner.launcher(), key, &deletion.key_password).await?;
        }
    }
    let deleted = sqlx::query("DELETE FROM backup_rules WHERE id = ?")
        .bind(&id)
        .execute(&state.database)
        .await
        .map_err(ApiError::internal)?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("No such rule."));
    }
    state.runner.rules_changed(Some(&id)).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct PasswordChange {
    pub current: String,
    pub new: String,
}

/// The key stays the same, so the copies already written open with the new password.
pub async fn change_key_password(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(change): Json<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    let current = load(&state.database, &state.secret_cipher, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such rule."))?;
    let key = rule_key(&current.rule)
        .ok_or_else(|| ApiError::bad_request("The rule has no password of its own."))?;
    state
        .runner
        .launcher()
        .change_rule_password(key, &change.current, &change.new)
        .await
        .map_err(|code| key_refusal(&code))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct Switch {
    pub enabled: bool,
}

pub async fn switch_rule(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(switch): Json<Switch>,
) -> Result<StatusCode, ApiError> {
    if switch.enabled {
        let stored = load(&state.database, &state.secret_cipher, &id)
            .await?
            .ok_or_else(|| ApiError::not_found("No such rule."))?;
        if missing_password(&stored.rule) {
            return Err(ApiError::bad_request("A password is required."));
        }
        folders::require(&state.runner, &stored).await?;
    }
    let switched = sqlx::query(
        "UPDATE backup_rules SET enabled = ?1, folders_missing = folders_missing AND NOT ?1
         WHERE id = ?2",
    )
    .bind(switch.enabled)
    .bind(&id)
    .execute(&state.database)
    .await
    .map_err(ApiError::internal)?;
    if switched.rows_affected() == 0 {
        return Err(ApiError::not_found("No such rule."));
    }
    state.runner.rules_changed(Some(&id)).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn run_rule(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    Runner::start(&state.runner, &id, None, true).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn stop_rule(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    if state.runner.stop(&id) {
        Ok(StatusCode::ACCEPTED)
    } else {
        Err(ApiError::not_found("The rule is not running."))
    }
}

/// Trims the name, gives the extensions one form and turns the mirror off for a rule writing into
/// its origin.
fn normalized(mut rule: BackupRule) -> Result<BackupRule, ApiError> {
    rule.name = rule.name.trim().to_owned();
    for filter in &mut rule.filters {
        filter.file_type =
            filters::normalize_extensions(&filter.file_type).map_err(ApiError::bad_request)?;
    }
    if rule.same_destination {
        rule.sync_mode = SyncMode::Copy;
    }
    Ok(rule)
}

/// Refuses a cloud folder inside or around the one of another rule, where each would take the
/// copies of the other as its own.
async fn own_cloud_folder(db: &SqlitePool, rule: &BackupRule) -> Result<(), ApiError> {
    let Some(folder) = &rule.folders.cloud else {
        return Ok(());
    };
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT cloud_path FROM backup_rules WHERE cloud_path IS NOT NULL AND id <> ?",
    )
    .bind(&rule.id)
    .fetch_all(db)
    .await
    .map_err(ApiError::internal)?;
    let folder = Path::new(folder);
    if others
        .iter()
        .map(Path::new)
        .any(|other| other.starts_with(folder) || folder.starts_with(other))
    {
        return Err(ApiError::conflict(
            "Another backup already uses this folder of the cloud disk.",
        ));
    }
    Ok(())
}

/// What happens to the records of a rule when it is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Records {
    Keep,
    /// The archives stay of the rule and are written again at the next run.
    Renew,
    Forget,
}

/// When these fields change the records are forgotten. An archive for each file has no name, so
/// `named` leaves it out.
fn layout(rule: &BackupRule, named: bool) -> String {
    let configurations = &rule.operation_configurations;
    serde_json::json!([
        rule.folders,
        rule.same_destination,
        rule.sync_mode,
        rule.operations,
        configurations.batch_rename,
        configurations
            .archive
            .as_ref()
            .filter(|_| named)
            .map(|archive| &archive.archive_name),
    ])
    .to_string()
}

/// Changes with anything that asks a real-time rule to go through its whole origin again.
pub fn recipe(rule: &BackupRule) -> String {
    let archive = &rule.operation_configurations.archive;
    let mut hasher = DefaultHasher::new();
    (layout(rule, true), serde_json::json!(archive).to_string()).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn records_after(rule: &BackupRule, current: &BackupRule) -> Records {
    let archive = |rule: &BackupRule| rule.operation_configurations.archive.clone();
    let (Some(after), Some(before)) = (archive(rule), archive(current)) else {
        return if layout(rule, true) == layout(current, true) {
            Records::Keep
        } else {
            Records::Forget
        };
    };
    // A mirror keeps its archives in the previous form until those in the new one are complete.
    let named = after.scope == before.scope && after.scope == ArchiveScope::Folder;
    if layout(rule, named) != layout(current, named) {
        return Records::Forget;
    }
    let same = after.password == before.password
        && after.encrypt_file_info == before.encrypt_file_info
        && after.max_part_mb == before.max_part_mb;
    if same {
        Records::Keep
    } else {
        Records::Renew
    }
}

fn keep_passwords(rule: &mut BackupRule, current: &BackupRule) {
    let saved = &current.operation_configurations;
    let configurations = &mut rule.operation_configurations;
    if let (Some(archive), Some(before)) = (&mut configurations.archive, &saved.archive) {
        if archive.password.is_empty() {
            archive.password.clone_from(&before.password);
        }
    }
}

fn key_refusal(code: &str) -> ApiError {
    match code {
        "weak_password" => {
            ApiError::bad_request("The password of the encryption needs at least 14 characters.")
        }
        "wrong_password" => ApiError::bad_request("The password of the encryption is wrong."),
        "key_not_found" => ApiError::conflict("The key of the rule does not exist."),
        "not_active" | "unavailable" => ApiError::conflict("The encryption engine is not active."),
        _ => ApiError::conflict(format!("The encryption engine refused the key ({code}).")),
    }
}

/// Gives an encrypting rule the key that opens its copies, created with the password it sent when
/// missing. A rule moving to the default password removes its own key when the password of that key
/// comes along.
pub async fn prepare_key(
    launcher: &Launcher,
    rule: &mut BackupRule,
    current: Option<&BackupRule>,
) -> Result<(), ApiError> {
    let id = rule.id.clone();
    let Some(encrypt) = rule.operation_configurations.encrypt.as_mut() else {
        return Ok(());
    };
    let password = std::mem::take(&mut encrypt.password);
    let forget = std::mem::take(&mut encrypt.forget);
    encrypt.key = None;
    let saved = current.and_then(rule_key).map(str::to_owned);
    if encrypt.lock != "rule" {
        if let Some(key) = saved.filter(|_| !forget.is_empty()) {
            remove_key(launcher, &key, &forget).await?;
        }
        return Ok(());
    }
    if let Some(key) = saved {
        encrypt.key = Some(key);
        return Ok(());
    }
    if password.is_empty() {
        return Err(ApiError::bad_request(
            "The password of the encryption is required.",
        ));
    }
    let key = cipher::key_name(&id, now_ms());
    launcher
        .create_rule_key(&key, &password)
        .await
        .map_err(|code| key_refusal(&code))?;
    encrypt.key = Some(key);
    Ok(())
}

/// Whether a rule lacks the password of its archives or the key of its encryption.
pub fn missing_password(rule: &BackupRule) -> bool {
    let configurations = &rule.operation_configurations;
    configurations.passwords().any(String::is_empty)
        || configurations
            .encrypt
            .as_ref()
            .is_some_and(|encrypt| encrypt.lock().is_none())
}

pub fn require_passwords(rule: &BackupRule) -> Result<(), ApiError> {
    if rule
        .operation_configurations
        .passwords()
        .any(String::is_empty)
    {
        return Err(ApiError::bad_request("A password is required."));
    }
    Ok(())
}

async fn save(
    db: &SqlitePool,
    cipher: &Aes256Gcm,
    rule: &BackupRule,
    records: Records,
    folders_missing: bool,
) -> Result<(), ApiError> {
    let operation_data = encrypt_operation_data(rule, cipher)?;
    let schedule = rule.schedule.as_ref();
    let mut transaction = db.begin().await.map_err(ApiError::internal)?;

    sqlx::query(
        "INSERT INTO backup_rules
         (id, rule_type, name, created_at, enabled, operation_data, origin_path, destination_path,
          cloud_path, same_destination, sync_mode, schedule_frequency, schedule_minute,
          schedule_weekday, schedule_day, schedule_month, duplicate_resolution, verify_archived,
          folders_missing)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
             rule_type = excluded.rule_type,
             name = excluded.name,
             enabled = excluded.enabled,
             operation_data = excluded.operation_data,
             origin_path = excluded.origin_path,
             destination_path = excluded.destination_path,
             cloud_path = excluded.cloud_path,
             same_destination = excluded.same_destination,
             sync_mode = excluded.sync_mode,
             schedule_frequency = excluded.schedule_frequency,
             schedule_minute = excluded.schedule_minute,
             schedule_weekday = excluded.schedule_weekday,
             schedule_day = excluded.schedule_day,
             schedule_month = excluded.schedule_month,
             duplicate_resolution = excluded.duplicate_resolution,
             verify_archived = excluded.verify_archived,
             folders_missing = excluded.folders_missing",
    )
    .bind(&rule.id)
    .bind(&rule.rule_type)
    .bind(&rule.name)
    .bind(&rule.created_at)
    .bind(rule.enabled)
    .bind(operation_data)
    .bind(&rule.folders.origin)
    .bind(&rule.folders.destination)
    .bind(&rule.folders.cloud)
    .bind(rule.same_destination)
    .bind(rule.sync_mode.id())
    .bind(schedule.map(|schedule| schedule.frequency.id()))
    .bind(schedule.and_then(|schedule| schedule::minute_of(&schedule.time)))
    .bind(schedule.and_then(|schedule| schedule.weekday))
    .bind(schedule.and_then(|schedule| schedule.day))
    .bind(schedule.and_then(|schedule| schedule.month))
    .bind(rule.duplicate_resolution.map(DuplicateResolution::id))
    .bind(rule.verify_archived_files)
    .bind(folders_missing)
    .execute(&mut *transaction)
    .await
    .map_err(ApiError::internal)?;
    let changes: &[&'static str] = match records {
        Records::Keep => &[],
        Records::Renew => &[
            "UPDATE rule_files SET sealed_with = NULL WHERE rule_id = ?",
            "UPDATE archive_files SET size = -1 WHERE rule_id = ?",
            "UPDATE backup_rules SET archive_fingerprint = NULL WHERE id = ?",
        ],
        Records::Forget => &[
            "DELETE FROM rule_files WHERE rule_id = ?",
            "DELETE FROM archive_files WHERE rule_id = ?",
            "UPDATE backup_rules SET archive_path = NULL, archive_fingerprint = NULL WHERE id = ?",
        ],
    };
    for change in changes {
        sqlx::query(*change)
            .bind(&rule.id)
            .execute(&mut *transaction)
            .await
            .map_err(ApiError::internal)?;
    }
    sqlx::query("DELETE FROM origin_filters WHERE rule_id = ?")
        .bind(&rule.id)
        .execute(&mut *transaction)
        .await
        .map_err(ApiError::internal)?;

    for (position, filter) in rule.filters.iter().enumerate() {
        sqlx::query(
            "INSERT INTO origin_filters
             (rule_id, position, filter_id, action, file_type, status, operator, value)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&rule.id)
        .bind(position as i64)
        .bind(filter.id)
        .bind(&filter.action)
        .bind(&filter.file_type)
        .bind(&filter.status)
        .bind(&filter.operator)
        .bind(&filter.value)
        .execute(&mut *transaction)
        .await
        .map_err(ApiError::internal)?;
    }

    transaction.commit().await.map_err(ApiError::internal)
}

pub fn validate_rule(rule: &BackupRule) -> Result<(), ApiError> {
    validate_settings(rule)?;
    validate_folders(rule)
}

/// Everything of a rule but its folders.
fn validate_settings(rule: &BackupRule) -> Result<(), ApiError> {
    if rule.id.trim().is_empty() || rule.id.len() > 128 {
        return Err(ApiError::bad_request(
            "Rule id must contain 1 to 128 characters.",
        ));
    }
    if !matches!(rule.rule_type.as_str(), "scheduled" | "cloud" | "rtl") {
        return Err(ApiError::bad_request("Unknown backup rule type."));
    }
    if rule.name.trim().is_empty() || rule.name.chars().count() > MAX_NAME {
        return Err(ApiError::bad_request(
            "The name of the rule must contain 1 to 80 characters.",
        ));
    }
    if rule.created_at.trim().is_empty() || rule.created_at.len() > 64 {
        return Err(ApiError::bad_request("Rule creation date is invalid."));
    }
    if rule.same_destination && rule.rule_type != "rtl" {
        return Err(ApiError::bad_request(
            "Only a real-time backup writes into its own origin.",
        ));
    }
    validate_schedule(&rule.rule_type, rule.schedule.as_ref())?;
    validate_operations(rule)?;
    if rule.rule_type != "cloud" && rule.duplicate_resolution.is_none() {
        return Err(ApiError::bad_request(
            "Choose what to do with a file the destination holds already.",
        ));
    }
    for filter in &rule.filters {
        filters::validate(filter).map_err(ApiError::bad_request)?;
    }
    Ok(())
}

/// Real-time rules take no schedule and the scheduled ones require one. A cloud rule without a
/// schedule follows the changes.
pub fn validate_schedule(rule_type: &str, schedule: Option<&RuleSchedule>) -> Result<(), ApiError> {
    match (rule_type, schedule) {
        ("rtl", Some(_)) => Err(ApiError::bad_request("A real-time backup has no schedule.")),
        ("rtl" | "cloud", None) => Ok(()),
        (_, None) => Err(ApiError::bad_request("The schedule is required.")),
        (_, Some(schedule)) => schedule.validate().map_err(ApiError::bad_request),
    }
}

fn validate_operations(rule: &BackupRule) -> Result<(), ApiError> {
    for (index, operation) in rule.operations.iter().enumerate() {
        if rule.operations[..index].contains(operation) {
            return Err(ApiError::bad_request("Duplicate file operation."));
        }
    }
    if rule.operations.contains(&FileOperation::Encrypt)
        && (rule.operations.contains(&FileOperation::Archive) || rule.same_destination)
    {
        return Err(ApiError::bad_request(
            "Encryption works on copies, without an archive and outside the origin.",
        ));
    }
    if rule.rule_type == "cloud" && rule.operations.contains(&FileOperation::Archive) {
        return Err(ApiError::bad_request(
            "A cloud backup uploads the files one by one, without an archive.",
        ));
    }
    let configurations = &rule.operation_configurations;
    for (operation, configured, name) in [
        (
            FileOperation::BatchRename,
            configurations.batch_rename.is_some(),
            "Batch rename",
        ),
        (
            FileOperation::Archive,
            configurations.archive.is_some(),
            "Archive",
        ),
        (
            FileOperation::Encrypt,
            configurations.encrypt.is_some(),
            "Encryption",
        ),
    ] {
        if configured != rule.operations.contains(&operation) {
            return Err(ApiError::bad_request(format!(
                "{name} options require the operation to be selected, and the reverse."
            )));
        }
    }
    if rule.same_destination && rule.operations.is_empty() {
        return Err(ApiError::bad_request(
            "A backup into its own origin needs a rename or an archive.",
        ));
    }
    validate_operation_options(configurations)
}

/// Decimal megabytes a part of an archive can take, up to 1 TB.
const PART_MB: std::ops::RangeInclusive<u64> = 10..=1_000_000;

fn validate_operation_options(
    configurations: &FileOperationConfigurations,
) -> Result<(), ApiError> {
    if let Some(rename) = &configurations.batch_rename {
        let text = rename.prefix.trim();
        if rename.filename.trim().is_empty()
            || rename.filename.len() > 255
            || text.is_empty()
            || text.len() > 255
            || text.contains(['/', '\0'])
            || !matches!(rename.separator.as_str(), "-" | "_")
            || !matches!(rename.position.as_str(), "prefix" | "suffix")
        {
            return Err(ApiError::bad_request("Batch rename options are invalid."));
        }
    }
    if let Some(archive) = &configurations.archive {
        let name = archive.archive_name.trim();
        let whole = archive.scope == ArchiveScope::Folder;
        if (whole && name.is_empty())
            || name.len() > 200
            || name.starts_with('.')
            || name.contains(['/', '\0', '\\'])
            || archive.password.len() > 4096
            || archive
                .max_part_mb
                .is_some_and(|size| !PART_MB.contains(&size))
        {
            return Err(ApiError::bad_request("Archive options are invalid."));
        }
    }
    if let Some(encrypt) = &configurations.encrypt {
        if !matches!(encrypt.lock.as_str(), "default" | "rule")
            || encrypt.password.len() > 1024
            || encrypt
                .key
                .as_deref()
                .is_some_and(|key| !cipher::valid_key(key))
        {
            return Err(ApiError::bad_request("Encryption options are invalid."));
        }
    }
    Ok(())
}

/// The kinds of folder a rule works on.
fn required_folders(rule: &BackupRule) -> &'static [&'static str] {
    match (rule.rule_type.as_str(), rule.same_destination) {
        ("scheduled", _) | ("rtl", false) => &["origin", "destination"],
        ("rtl", true) => &["origin"],
        _ => &["origin", "cloud"],
    }
}

/// Absolute paths without `..` or NUL. Origin and destination never contain each other, and a
/// mirror never targets a whole disk.
pub fn validate_folders(rule: &BackupRule) -> Result<(), ApiError> {
    let folders = &rule.folders;
    let required = required_folders(rule);
    for (kind, path) in [
        ("origin", &folders.origin),
        ("destination", &folders.destination),
        ("cloud", &folders.cloud),
    ] {
        match path {
            Some(_) if !required.contains(&kind) => {
                return Err(ApiError::bad_request(format!(
                    "This backup type has no {kind} folder."
                )))
            }
            Some(path) if !is_folder_path(path) => {
                return Err(ApiError::bad_request(format!(
                    "The {kind} folder is not a valid path."
                )))
            }
            None if required.contains(&kind) => {
                return Err(ApiError::bad_request(format!(
                    "The {kind} folder is required."
                )))
            }
            _ => {}
        }
    }
    if folders
        .cloud
        .as_deref()
        .is_some_and(|path| cloud_target(path).is_none())
    {
        return Err(ApiError::bad_request(
            "A cloud backup needs a cloud disk and a folder in it.",
        ));
    }
    separate_folders(folders, rule.sync_mode)
}

fn separate_folders(folders: &RuleFolders, mode: SyncMode) -> Result<(), ApiError> {
    if let (Some(origin), Some(destination)) = (&folders.origin, &folders.destination) {
        let (origin, destination) = (Path::new(origin), Path::new(destination));
        if destination.starts_with(origin) || origin.starts_with(destination) {
            return Err(ApiError::bad_request(
                "Origin and destination cannot be one inside the other.",
            ));
        }
        let depth = destination
            .components()
            .filter(|component| matches!(component, Component::Normal(_)))
            .count();
        if mode == SyncMode::Mirror && depth < 2 {
            return Err(ApiError::bad_request(
                "A mirror cannot use a whole disk as its destination, choose a folder in it.",
            ));
        }
    }
    Ok(())
}

fn is_folder_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 4096
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|component| !matches!(component, Component::ParentDir))
}

fn encrypt_operation_data(rule: &BackupRule, cipher: &Aes256Gcm) -> Result<String, ApiError> {
    let mut data = StoredOperationData {
        operations: rule.operations.clone(),
        operation_configurations: rule.operation_configurations.clone(),
    };
    for password in data.operation_configurations.passwords_mut() {
        *password = encrypt_secret(password, cipher)?;
    }
    serde_json::to_string(&data).map_err(ApiError::internal)
}

fn decrypt_operation_data(
    serialized: &str,
    cipher: &Aes256Gcm,
) -> Result<StoredOperationData, ApiError> {
    let mut data: StoredOperationData =
        serde_json::from_str(serialized).map_err(ApiError::internal)?;
    for password in data.operation_configurations.passwords_mut() {
        *password = decrypt_secret(password, cipher)?;
    }
    Ok(data)
}

#[cfg(test)]
#[path = "../../tests/unit/rules/rules.rs"]
pub(crate) mod tests;
