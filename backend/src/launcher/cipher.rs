//! Encryption engine of the NAS, reached through the launcher socket with the permission `cipher`.
//! A rule encrypts its copies with the default key of the NAS or with a key of its own, created
//! once from the password of the rule, which is never stored. The engine writes each encrypted
//! copy straight from its original, so nothing is ever written in clear on the destination.

use crate::launcher::client::Launcher;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Interval between two readings of an operation of the engine.
const POLL: Duration = Duration::from_millis(500);
/// Body of a request the launcher accepts, which refuses more than 32 KiB.
pub const MAX_BODY: usize = 30 * 1024;
/// Longest name of the key of a rule the launcher accepts.
const MAX_KEY: usize = 32;
/// First version of the engine that writes encrypted copies elsewhere.
const ENGINE_VERSION: (u64, u64, u64) = (0, 2, 0);

/// Who opens the copies of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lock {
    Default,
    Rule(String),
}

impl Lock {
    /// Name of the key, as the copies record it.
    pub fn id(&self) -> &str {
        match self {
            Self::Default => "default",
            Self::Rule(key) => key,
        }
    }

    /// Name of the key file in the destination, one for each key so that a key file never takes
    /// the place of another still needed by older copies.
    pub fn key_file_name(&self) -> String {
        match self {
            Self::Default => "nas-backup-key.asc".to_owned(),
            Self::Rule(key) => format!("nas-backup-key-{key}.asc"),
        }
    }

    fn body(&self) -> Value {
        match self {
            Self::Default => json!({ "kind": "default" }),
            Self::Rule(key) => json!({ "kind": "rule", "id": key }),
        }
    }

    fn key_file(&self) -> String {
        match self {
            Self::Default => "/api/cipher/keys/default/key-file".to_owned(),
            Self::Rule(key) => format!("/api/cipher/rules/{key}/key-file"),
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub error: String,
}

/// The part of a report of the engine a run reads.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub id: u64,
    pub state: String,
    #[serde(default)]
    pub written: Vec<PathBuf>,
    #[serde(default)]
    pub failures: Vec<Failure>,
}

#[derive(Debug, Deserialize)]
struct Status {
    #[serde(default)]
    running: bool,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    version: Option<String>,
}

/// Whether a version of the engine writes encrypted copies elsewhere.
pub fn copies_elsewhere(version: &str) -> bool {
    let mut parts = version
        .trim_start_matches('v')
        .split(['.', '-', '+'])
        .map(|part| part.parse::<u64>().ok());
    let mut next = || parts.next().flatten().unwrap_or(0);
    (next(), next(), next()) >= ENGINE_VERSION
}

/// Code of a refusal, as the engine or the launcher wrote it.
fn refusal(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "unavailable".to_owned())
}

/// A valid name for the key of a rule, from its id and the time it is created.
pub fn key_name(rule: &str, at: i64) -> String {
    let stem: String = rule
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(16)
        .collect();
    let mut name = format!("b{stem}{at:x}");
    name.truncate(MAX_KEY);
    name
}

/// Whether a key name stored with a rule is one the launcher accepts.
pub fn valid_key(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_KEY
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

impl Launcher {
    /// Whether the engine is installed, running and has its keys.
    pub async fn cipher_ready(&self) -> Result<(), String> {
        let answer = self.request("GET", "/api/cipher", None).await?;
        let status: Status = serde_json::from_str(&answer.body)
            .map_err(|_| "the launcher does not know the encryption engine".to_owned())?;
        if answer.status != 200 || !status.running || !status.active {
            return Err("the encryption engine is not active".to_owned());
        }
        if !status.version.as_deref().is_some_and(copies_elsewhere) {
            return Err(
                "the encryption engine needs an update to version 0.2.0 or later".to_owned(),
            );
        }
        Ok(())
    }

    /// Sends a request about a key. Returns the code of a refusal.
    async fn about_key(&self, method: &str, path: &str, body: &Value) -> Result<(), String> {
        let answer = self
            .request(method, path, Some(body))
            .await
            .map_err(|_| "unavailable".to_owned())?;
        if answer.status < 300 {
            Ok(())
        } else {
            Err(refusal(&answer.body))
        }
    }

    /// Creates the key of a rule, closed with its password. Returns the code of a refusal.
    pub async fn create_rule_key(&self, key: &str, password: &str) -> Result<(), String> {
        let body = json!({ "password": password });
        self.about_key("PUT", &format!("/api/cipher/rules/{key}"), &body)
            .await
    }

    /// Removes the key of a rule once its password is confirmed. Returns the code of a refusal.
    pub async fn remove_rule_key(&self, key: &str, password: &str) -> Result<(), String> {
        let body = json!({ "password": password });
        self.about_key("DELETE", &format!("/api/cipher/rules/{key}"), &body)
            .await
    }

    /// Changes the password of the key of a rule. Returns the code of a refusal.
    pub async fn change_rule_password(
        &self,
        key: &str,
        current: &str,
        new: &str,
    ) -> Result<(), String> {
        let body = json!({ "current": current, "new": new });
        self.about_key("POST", &format!("/api/cipher/rules/{key}/password"), &body)
            .await
    }

    /// The key file that opens the copies of a rule with its password, armored for GnuPG.
    pub async fn key_file(&self, lock: &Lock) -> Result<String, String> {
        let answer = self.request("GET", &lock.key_file(), None).await?;
        if answer.status == 200 {
            Ok(answer.body)
        } else {
            Err(refusal(&answer.body))
        }
    }

    async fn report(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Report, String> {
        let answer = self.request(method, path, body).await?;
        if !(200..300).contains(&answer.status) {
            return Err(refusal(&answer.body));
        }
        serde_json::from_str(&answer.body)
            .map_err(|_| "the encryption engine gave a report that cannot be read".to_owned())
    }

    /// Writes the encrypted copy of each original at its target and waits for the end. A stop asks
    /// the engine to stop, and the copies done so far stay done.
    pub async fn copy(
        &self,
        copies: &[(PathBuf, PathBuf)],
        lock: &Lock,
        cancel: &AtomicBool,
    ) -> Result<Report, String> {
        let copies: Vec<Value> = copies
            .iter()
            .map(|(from, to)| json!({ "from": from, "to": to }))
            .collect();
        let request = json!({ "action": "copy", "copies": copies, "lock": lock.body() });
        let mut report = self
            .report("POST", "/api/cipher/jobs", Some(&request))
            .await?;
        let mut stopping = false;
        while report.state == "running" {
            tokio::time::sleep(POLL).await;
            if cancel.load(Ordering::Relaxed) && !stopping {
                stopping = true;
                let _ = self
                    .request("DELETE", &format!("/api/cipher/jobs/{}", report.id), None)
                    .await;
            }
            report = self
                .report("GET", &format!("/api/cipher/jobs/{}", report.id), None)
                .await?;
        }
        Ok(report)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/launcher/cipher.rs"]
mod tests;
