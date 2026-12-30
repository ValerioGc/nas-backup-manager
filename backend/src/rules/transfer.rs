//! The rules in the configuration of the NAS, which the launcher exports and imports. Passwords and
//! keys stay out, so a rule that needs one the NAS does not have comes in turned off.

use super::{
    keep_passwords, load, load_all, missing_password, normalized, own_cloud_folder, records_after,
    rule_key, save, validate_rule, without_passwords, BackupRule, Records,
};
use crate::{ApiError, AppState};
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

/// Saves a rule and tells whether it is complete.
async fn import_rule(state: &AppState, rule: BackupRule) -> Result<bool, ApiError> {
    let mut rule = without_secrets(normalized(rule)?);
    validate_rule(&rule)?;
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
    let complete = !missing_password(&rule);
    rule.enabled &= complete;
    let records = current
        .as_ref()
        .map_or(Records::Keep, |current| records_after(&rule, current));
    save(&state.database, &state.secret_cipher, &rule, records).await?;
    state.runner.rules_changed(Some(&rule.id)).await;
    Ok(complete)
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
            Ok(true) => outcome.imported.push(name),
            Ok(false) => outcome.incomplete.push(name),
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
