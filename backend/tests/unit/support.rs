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

/// The cloud disk `DISK` of the fake launcher, its files with the folder they are in.
#[derive(Default)]
pub struct FakeCloud {
    pub files: Vec<FakeFile>,
    /// Codes the next requests meet, first to last. An empty one lets a request through.
    pub refusals: Vec<&'static str>,
    pub total: Option<u64>,
    pub uploads: usize,
    made: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeFile {
    pub id: String,
    pub parent: String,
    pub name: String,
    pub note: String,
    pub content: Option<String>,
}

pub const DISK: &str = "c-0123456789ab";

/// The value of a parameter in the address of a request line.
fn parameter(line: &str, name: &str) -> Option<String> {
    let query = line.split(' ').nth(1)?.split_once('?')?.1;
    let value = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))?;
    let mut bytes = Vec::new();
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let code = [rest.next()?, rest.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&code).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

impl FakeCloud {
    /// Paths of the files, folders ending in a slash.
    pub fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.files.iter().map(|file| self.path(file)).collect();
        paths.sort();
        paths
    }

    fn path(&self, file: &FakeFile) -> String {
        let above = self.files.iter().find(|folder| folder.id == file.parent);
        let end = if file.content.is_none() { "/" } else { "" };
        format!(
            "{}{}{end}",
            above.map(|folder| self.path(folder)).unwrap_or_default(),
            file.name
        )
    }

    pub fn content(&self, path: &str) -> Option<String> {
        self.files
            .iter()
            .find(|file| self.path(file) == path)
            .and_then(|file| file.content.clone())
    }

    /// Removes a file, or a folder with what it holds, as from the page of the service.
    pub fn remove(&mut self, id: &str) {
        self.files.retain(|file| file.id != id);
        while let Some(orphan) = self
            .files
            .iter()
            .position(|file| !file.parent.is_empty() && !self.has(&file.parent))
        {
            self.files.remove(orphan);
        }
    }

    fn has(&self, id: &str) -> bool {
        self.files.iter().any(|file| file.id == id)
    }

    fn add(&mut self, file: FakeFile) -> serde_json::Value {
        self.made += 1;
        let id = format!("f{}", self.made);
        let shown = serde_json::json!({ "id": id, "name": file.name, "note": file.note });
        self.files.push(FakeFile { id, ..file });
        shown
    }

    fn answer(&mut self, line: &str, body: &str) -> (u16, String) {
        let refusal = if self.refusals.is_empty() {
            ""
        } else {
            self.refusals.remove(0)
        };
        if !refusal.is_empty() {
            return (503, format!(r#"{{"error":"{refusal}"}}"#));
        }
        if line.starts_with("GET /api/cloud ") {
            let disk = serde_json::json!([{ "id": DISK, "name": "Drive", "connected": true }]);
            return (200, disk.to_string());
        }
        assert!(line.contains(&format!(" /api/cloud/{DISK}/")), "{line}");
        let answer = if line.contains("/usage ") {
            let used: usize = self
                .files
                .iter()
                .flat_map(|file| &file.content)
                .map(String::len)
                .sum();
            serde_json::json!({ "account": "a", "used": used, "total": self.total })
        } else if line.contains("/folders ") {
            let asked: serde_json::Value = serde_json::from_str(body).expect("folder");
            let parent = asked["parent"].as_str().unwrap_or_default().to_owned();
            let name = asked["name"].as_str().expect("name").to_owned();
            let found = self
                .files
                .iter()
                .find(|file| file.content.is_none() && file.parent == parent && file.name == name);
            match found {
                Some(found) => serde_json::json!({ "id": found.id, "name": name }),
                None => self.add(FakeFile {
                    parent,
                    name,
                    ..FakeFile::default()
                }),
            }
        } else if line.starts_with("GET ") {
            // One file a page, so every listing has to follow the pages.
            let folder = parameter(line, "folder").expect("folder");
            let page: usize = parameter(line, "page").map_or(0, |page| page.parse().expect("page"));
            let mut inside = self
                .files
                .iter()
                .filter(|file| file.parent == folder)
                .skip(page);
            let files: Vec<_> = inside
                .next()
                .iter()
                .map(|file| serde_json::json!({ "id": file.id, "name": file.name, "note": file.note }))
                .collect();
            let next = inside.next().map(|_| (page + 1).to_string());
            serde_json::json!({ "files": files, "next": next })
        } else if line.starts_with("DELETE ") {
            let path = line.split(' ').nth(1).expect("path");
            let id = path.rsplit('/').next().expect("id");
            if !self.has(id) {
                return (404, r#"{"error":"cloud_missing"}"#.to_owned());
            }
            self.remove(id);
            return (204, String::new());
        } else {
            let of = |name: &str| parameter(line, name).unwrap_or_default();
            assert_eq!(of("size"), body.len().to_string());
            self.uploads += 1;
            let file = FakeFile {
                id: of("replace"),
                parent: of("parent"),
                name: of("name"),
                note: of("note"),
                content: Some(body.to_owned()),
            };
            assert!(self.has(&file.parent), "{line}");
            if file.id.is_empty() {
                self.add(file)
            } else {
                let kept = self
                    .files
                    .iter_mut()
                    .find(|kept| kept.id == file.id)
                    .expect("replaced");
                kept.clone_from(&file);
                serde_json::json!({ "id": file.id, "name": file.name, "note": file.note })
            }
        };
        (200, answer.to_string())
    }
}

/// A launcher socket that answers like the launcher with the encryption engine behind it, and
/// records each request line with its body.
pub fn fake_engine(socket: &Path, engine: Engine) -> Arc<std::sync::Mutex<Vec<String>>> {
    fake_launcher(socket, engine).0
}

type Shared<T> = Arc<std::sync::Mutex<T>>;

/// The same launcher with its cloud disk.
pub fn fake_launcher(socket: &Path, engine: Engine) -> (Shared<Vec<String>>, Shared<FakeCloud>) {
    let cloud = Arc::new(std::sync::Mutex::new(FakeCloud::default()));
    let disk = Arc::clone(&cloud);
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
            let (status, answer) = if line.contains(" /api/cloud") {
                disk.lock().expect("cloud").answer(&line, body)
            } else if line.starts_with("GET /api/cipher ") {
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
    (seen, cloud)
}
