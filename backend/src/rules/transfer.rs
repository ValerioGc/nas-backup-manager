//! The rules in the configuration of the NAS, which the launcher exports and imports. Passwords and
//! keys stay out, so a rule that needs one the NAS does not have comes in turned off. So does a rule
//! whose folders are not on the NAS.

use super::{
    folders, keep_passwords, load, load_all, missing_password, normalized, own_cloud_folder,
    prepare_key, records_after, require_passwords, rule_key, save, validate_settings,
    without_passwords, BackupRule, Records,
};
use crate::{launcher::client::Launcher, ApiError, AppState};
use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The same format of the files of the application.
const FORMAT: &str = "nas-backup-rules";
const VERSION: u32 = 1;
const MAX_RULES: usize = 200;

#[derive(Debug, Deserialize, Serialize)]
pub struct RulesFile {
    format: String,
    version: u32,
    rules: Vec<Value>,
}

/// The names of the rules, by what happened to them.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Imported {
    pub imported: Vec<String>,
    /// Imported but off until their password is entered.
    pub incomplete: Vec<String>,
    /// Imported but off until their folders are there.
    pub misplaced: Vec<String>,
    pub refused: Vec<String>,
}

fn without_secrets(rule: BackupRule) -> BackupRule {
    let mut rule = without_passwords(rule);
    if let Some(encrypt) = &mut rule.operation_configurations.encrypt {
        encrypt.key = None;
        encrypt.password.clear();
        encrypt.forget.clear();
    }
    rule
}

pub async fn export_rules(State(state): State<AppState>) -> Result<Json<RulesFile>, ApiError> {
    let rules = load_all(&state.database, &state.secret_cipher)
        .await?
        .into_iter()
        .map(|(stored, _)| serde_json::to_value(without_secrets(stored.rule)))
        .collect::<Result<_, _>>()
        .map_err(ApiError::internal)?;
    Ok(Json(RulesFile {
        format: FORMAT.to_owned(),
        version: VERSION,
        rules,
    }))
}

/// The rule of the NAS that one of the file stands for, by id or, once made again, by its content.
async fn counterpart(state: &AppState, rule: &BackupRule) -> Result<Option<BackupRule>, ApiError> {
    if let Some(found) = load(&state.database, &state.secret_cipher, &rule.id).await? {
        return Ok(Some(found.rule));
    }
    Ok(load_all(&state.database, &state.secret_cipher)
        .await?
        .into_iter()
        .map(|(stored, _)| stored.rule)
        .find(|other| {
            other.name == rule.name
                && other.rule_type == rule.rule_type
                && other.folders == rule.folders
        }))
}

/// The rule of a file, checked and without the folders no NAS could use.
fn placed(rule: BackupRule) -> Result<BackupRule, ApiError> {
    let mut rule = normalized(rule)?;
    folders::drop_unusable(&mut rule);
    validate_settings(&rule)?;
    Ok(rule)
}

/// What keeps off a rule just imported.
struct Lacking {
    password: bool,
    folders: bool,
}

async fn import_rule(state: &AppState, rule: BackupRule) -> Result<Lacking, ApiError> {
    let mut rule = without_secrets(placed(rule)?);
    let current = counterpart(state, &rule).await?;
    if let Some(current) = &current {
        rule.id.clone_from(&current.id);
        if state.runner.is_running(&rule.id) {
            return Err(ApiError::conflict("The rule is running, stop it first."));
        }
        keep_passwords(&mut rule, current);
        if let Some(encrypt) = &mut rule.operation_configurations.encrypt {
            if encrypt.lock == "rule" {
                encrypt.key = rule_key(current).map(str::to_owned);
            }
        }
    }
    own_cloud_folder(&state.database, &rule).await?;
    let lacking = Lacking {
        password: missing_password(&rule),
        folders: folders::any_missing(&state.runner, &rule).await,
    };
    rule.enabled &= !lacking.password && !lacking.folders;
    let records = current
        .as_ref()
        .map_or(Records::Keep, |current| records_after(&rule, current));
    save(
        &state.database,
        &state.secret_cipher,
        &rule,
        records,
        lacking.folders,
    )
    .await?;
    state.runner.rules_changed(Some(&rule.id)).await;
    Ok(lacking)
}

async fn warn_misplaced(launcher: &Launcher, names: &[String]) {
    if !names.is_empty() {
        launcher
            .notify(
                "Regole di backup disattivate",
                &format!("Cartelle o dischi non disponibili. {}.", names.join(", ")),
                "warning",
            )
            .await;
    }
}

/// Saves a rule chosen in the application and tells whether its folders are missing.
async fn add_rule(state: &AppState, rule: BackupRule) -> Result<bool, ApiError> {
    let mut rule = placed(rule)?;
    if load(&state.database, &state.secret_cipher, &rule.id)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict("A rule with this id exists already."));
    }
    require_passwords(&rule)?;
    own_cloud_folder(&state.database, &rule).await?;
    let missing = folders::any_missing(&state.runner, &rule).await;
    rule.enabled &= !missing;
    prepare_key(state.runner.launcher(), &mut rule, None).await?;
    save(
        &state.database,
        &state.secret_cipher,
        &rule,
        Records::Keep,
        missing,
    )
    .await?;
    state.runner.rules_changed(Some(&rule.id)).await;
    Ok(missing)
}

/// Adds rules of a file as new ones. Answers for each the reason it was refused, if it was.
pub async fn add_rules(
    State(state): State<AppState>,
    Json(rules): Json<Vec<BackupRule>>,
) -> Result<Json<Vec<Option<String>>>, ApiError> {
    if rules.len() > MAX_RULES {
        return Err(ApiError::bad_request("Too many backup rules."));
    }
    let mut reasons = Vec::with_capacity(rules.len());
    let mut misplaced = Vec::new();
    for rule in rules {
        let name = rule.name.clone();
        reasons.push(match add_rule(&state, rule).await {
            Ok(missing) => {
                misplaced.extend(missing.then_some(name));
                None
            }
            Err(error) => Some(error.message),
        });
    }
    warn_misplaced(state.runner.launcher(), &misplaced).await;
    Ok(Json(reasons))
}

/// Adds the rules of the file and updates those already on the NAS. The others stay.
pub async fn import_rules(
    State(state): State<AppState>,
    Json(file): Json<RulesFile>,
) -> Result<Json<Imported>, ApiError> {
    if file.format != FORMAT || file.version != VERSION || file.rules.len() > MAX_RULES {
        return Err(ApiError::bad_request("Not a list of backup rules."));
    }
    let mut outcome = Imported::default();
    for value in file.rules {
        let name: String = value["name"]
            .as_str()
            .unwrap_or("?")
            .chars()
            .take(super::MAX_NAME)
            .collect();
        let saved = match serde_json::from_value(value) {
            Ok(rule) => import_rule(&state, rule).await,
            Err(error) => Err(ApiError::bad_request(error.to_string())),
        };
        match saved {
            Ok(lacking) => {
                if lacking.password {
                    outcome.incomplete.push(name.clone());
                }
                if lacking.folders {
                    outcome.misplaced.push(name.clone());
                }
                if !lacking.password && !lacking.folders {
                    outcome.imported.push(name);
                }
            }
            Err(error) => {
                eprintln!("<4>the rule {name} was not imported: {}", error.message);
                outcome.refused.push(name);
            }
        }
    }
    let launcher = state.runner.launcher();
    if !outcome.incomplete.is_empty() {
        launcher
            .notify(
                "Regole di backup da completare",
                &format!(
                    "Password mancante, regole importate ma disattivate. {}.",
                    outcome.incomplete.join(", ")
                ),
                "warning",
            )
            .await;
    }
    warn_misplaced(launcher, &outcome.misplaced).await;
    if !outcome.refused.is_empty() {
        launcher
            .notify(
                "Regole di backup non importate",
                &format!("{}.", outcome.refused.join(", ")),
                "warning",
            )
            .await;
    }
    Ok(Json(outcome))
}

#[cfg(test)]
#[path = "../../tests/unit/rules/transfer.rs"]
mod tests;
