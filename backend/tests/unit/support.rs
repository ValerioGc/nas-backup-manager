use crate::{
    files::storage::Storage,
    launcher::client::Launcher,
    runs::runner::{Disks, Runner},
    AppState, MIGRATOR,
};
use aes_gcm::{Aes256Gcm, KeyInit};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    SqlitePool,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub fn unique_temp(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "nas-backup-{name}-{}-{nonce}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let path = unique_temp(name);
        std::fs::create_dir_all(&path).expect("scratch folder");
        Self(path.canonicalize().expect("scratch path"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(&path, content).expect("file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub async fn database() -> SqlitePool {
    let options = "sqlite::memory:"
        .parse::<SqliteConnectOptions>()
        .expect("valid in-memory SQLite URL")
        .foreign_keys(true);
    let database = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open in-memory database");
    MIGRATOR.run(&database).await.expect("apply migrations");
    database
}

pub fn cipher() -> Arc<Aes256Gcm> {
    Arc::new(Aes256Gcm::new_from_slice(&[0; 32]).expect("valid test encryption key"))
}

pub async fn state_with(root: &Path, socket: Option<PathBuf>) -> AppState {
    let database = database().await;
    let secret_cipher = cipher();
    let runner = Arc::new(Runner::new(
        database.clone(),
        Arc::clone(&secret_cipher),
        Launcher::new(socket),
        Disks::Fixed(Storage::Root(root.to_path_buf())),
        root.join(".work"),
    ));
    AppState {
        ui_dir: PathBuf::new(),
        database,
        secret_cipher,
        runner,
    }
}

pub async fn state() -> AppState {
    state_with(&std::env::temp_dir(), None).await
}

/// How the fake encryption engine behaves.
#[derive(Clone, Copy)]
pub struct Engine {
    pub active: bool,
    pub refuse_jobs: bool,
    pub version: &'static str,
}

impl Engine {
    pub const ACTIVE: Self = Self {
        active: true,
        refuse_jobs: false,
        version: "0.2.0",
    };
}

/// Password of the keys of rules the fake engine accepts.
pub const RULE_PASSWORD: &str = "rule password 2026";

/// Writes the sealed copy of a file the way the engine does, leaving the original alone, and skips
/// a file already sealed. A file named `refused` fails.
fn fake_copy(
    copy: &serde_json::Value,
    written: &mut Vec<String>,
    failures: &mut Vec<serde_json::Value>,
) {
    let (from, to) = (
        copy["from"].as_str().unwrap_or_default(),
        copy["to"].as_str().unwrap_or_default(),
    );
    let content = std::fs::read_to_string(from).unwrap_or_default();
    if from.contains("refused") {
        failures.push(serde_json::json!({ "path": from, "error": "io" }));
    } else if Path::new(to).exists() {
        failures.push(serde_json::json!({ "path": from, "error": "already_exists" }));
    } else if !content.starts_with("SEALED:") {
        std::fs::write(to, format!("SEALED:{content}")).expect("sealed");
        written.push(to.to_owned());
    }
}

/// Answer of the fake engine about the key of a rule.
fn about_key(line: &str, body: &str) -> (u16, String) {
    let request: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let field = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
    let wrong = (403, r#"{"error":"wrong_password"}"#.to_owned());
    if line.starts_with("DELETE ") {
        return if field("password") == RULE_PASSWORD {
            (204, String::new())
        } else {
            wrong
        };
    }
    if field("current") != RULE_PASSWORD {
        wrong
    } else if field("new").len() < 14 {
        (400, r#"{"error":"weak_password"}"#.to_owned())
    } else {
        (204, String::new())
    }
}

/// A launcher socket that answers like the launcher with the encryption engine behind it, and
/// records each request line with its body.
pub fn fake_engine(socket: &Path, engine: Engine) -> Arc<std::sync::Mutex<Vec<String>>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::UnixListener::bind(socket).expect("socket");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    let report = Arc::new(std::sync::Mutex::new(String::new()));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut buffer = [0; 16384];
            loop {
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                raw.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .and_then(|length| length.parse::<usize>().ok())
                        .unwrap_or(0);
                    body.len() >= length
                });
                if read == 0 || complete {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&raw).into_owned();
            let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
            let line = head.lines().next().unwrap_or_default().to_owned();
            kept.lock().expect("seen").push(format!("{line} {body}"));
            let (status, answer) = if line.starts_with("GET /api/cipher ") {
                let version = if engine.version.is_empty() {
                    String::new()
                } else {
                    format!(r#","version":"{}""#, engine.version)
                };
                (
                    200,
                    format!(r#"{{"running":true,"active":{}{version}}}"#, engine.active),
                )
            } else if line.starts_with("DELETE /api/cipher/rules/")
                || (line.starts_with("POST /api/cipher/rules/") && line.contains("/password "))
            {
                about_key(&line, body)
            } else if line.starts_with("PUT /api/cipher/rules/") {
                let password: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                if password["password"].as_str().unwrap_or_default().len() < 14 {
                    (400, r#"{"error":"weak_password"}"#.to_owned())
                } else {
                    (201, String::new())
                }
            } else if line.contains("/key-file ") {
                (
                    200,
                    "-----BEGIN PGP PRIVATE KEY BLOCK-----\nkey\n".to_owned(),
                )
            } else if line.starts_with("POST /api/cipher/jobs ") && engine.refuse_jobs {
                (409, r#"{"error":"not_active"}"#.to_owned())
            } else if line.starts_with("POST /api/cipher/jobs ") {
                let request: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                let (mut written, mut failures) = (Vec::new(), Vec::new());
                for copy in request["copies"].as_array().into_iter().flatten() {
                    fake_copy(copy, &mut written, &mut failures);
                }
                let done = serde_json::json!({
                    "id": 1, "state": "done", "written": written, "failures": failures,
                });
                *report.lock().expect("report") = done.to_string();
                (202, r#"{"id":1,"state":"running"}"#.to_owned())
            } else if line.starts_with("GET /api/cipher/jobs/") {
                (200, report.lock().expect("report").clone())
            } else if line.starts_with("DELETE /api/cipher/jobs/") {
                (204, String::new())
            } else {
                (200, "{}".to_owned())
            };
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    seen
}
