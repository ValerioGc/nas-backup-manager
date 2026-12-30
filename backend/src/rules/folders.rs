//! Folders and disks a rule finds on this NAS. An imported rule that misses one stays off until
//! the folder is there or another one is chosen.

use super::{
    cloud_target, is_folder_path, required_folders, separate_folders, BackupRule, StoredRule,
};
use crate::{files::storage::Storage, runs::runner::Runner, ApiError};
use std::{sync::Arc, time::Duration};

/// Time the disks have to answer, so that a dead network disk never holds the list.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// Takes out of an imported rule the folders no NAS could use.
pub fn drop_unusable(rule: &mut BackupRule) {
    let required = required_folders(rule);
    let mode = rule.sync_mode;
    let folders = &mut rule.folders;
    for (kind, path) in [
        ("origin", &mut folders.origin),
        ("destination", &mut folders.destination),
        ("cloud", &mut folders.cloud),
    ] {
        let usable = required.contains(&kind)
            && path.as_deref().is_some_and(|path| {
                is_folder_path(path) && (kind != "cloud" || cloud_target(path).is_some())
            });
        if !usable {
            *path = None;
        }
    }
    if separate_folders(folders, mode).is_err() {
        folders.destination = None;
    }
}

fn disk_of(path: &str) -> Option<&str> {
    path.split('/').find(|part| !part.is_empty())
}

fn on_the_disks(storage: &Storage, kind: &str, path: &str) -> bool {
    // A run creates the destination, so only its disk is needed.
    let path = if kind == "destination" {
        disk_of(path)
    } else {
        Some(path)
    };
    path.is_some_and(|path| storage.resolve(path, false).is_ok())
}

/// The kinds of folder each rule needs and does not find.
pub async fn missing(runner: &Arc<Runner>, rules: Vec<BackupRule>) -> Vec<Vec<&'static str>> {
    let cloud = if rules.iter().any(|rule| rule.folders.cloud.is_some()) {
        runner.launcher().cloud_disks().await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let wanted: Vec<_> = rules
        .iter()
        .map(|rule| (required_folders(rule), rule.folders.clone()))
        .collect();
    let nothing_found: Vec<Vec<&'static str>> = wanted
        .iter()
        .map(|(required, _)| required.to_vec())
        .collect();
    let reader = Arc::clone(runner);
    let search = tokio::task::spawn_blocking(move || {
        let storage = reader.storage();
        let found = |kind: &str, path: &str| match kind {
            "cloud" => {
                cloud_target(path).is_some_and(|(id, _)| cloud.iter().any(|disk| disk.id == id))
            }
            _ => storage
                .as_ref()
                .is_ok_and(|storage| on_the_disks(storage, kind, path)),
        };
        wanted
            .into_iter()
            .map(|(required, folders)| {
                required
                    .iter()
                    .copied()
                    .filter(|kind| {
                        let path = match *kind {
                            "origin" => &folders.origin,
                            "destination" => &folders.destination,
                            _ => &folders.cloud,
                        };
                        !path.as_deref().is_some_and(|path| found(kind, path))
                    })
                    .collect()
            })
            .collect()
    });
    match tokio::time::timeout(ANSWER_WITHIN, search).await {
        Ok(Ok(missing)) => missing,
        _ => nothing_found,
    }
}

pub async fn any_missing(runner: &Arc<Runner>, rule: &BackupRule) -> bool {
    missing(runner, vec![rule.clone()])
        .await
        .iter()
        .any(|kinds| !kinds.is_empty())
}

/// Refuses a rule imported without its folders while they are still missing.
pub async fn require(runner: &Arc<Runner>, stored: &StoredRule) -> Result<(), ApiError> {
    if stored.folders_missing && any_missing(runner, &stored.rule).await {
        return Err(ApiError::bad_request(
            "A folder or a disk of the rule is not available.",
        ));
    }
    Ok(())
}
