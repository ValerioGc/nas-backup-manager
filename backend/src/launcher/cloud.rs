//! Cloud disks of the NAS, reached through the launcher socket with the permission `cloud`. The
//! launcher talks to the service and keeps the credentials, so nothing of them comes here.

use crate::launcher::client::{answer, Answer, Launcher};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fmt::Write as _,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};

/// The launcher asks the service again for a while before it gives up.
const ANSWER_WITHIN: Duration = Duration::from_secs(5 * 60);
/// Interval at which an upload notices a stop.
const POLL: Duration = Duration::from_millis(300);
/// Longest time without progress of an upload, over what the launcher takes for a chunk.
const STALLED: Duration = Duration::from_secs(20 * 60);
/// Bytes of a file handed over at once.
const PIECE: usize = 256 * 1024;

/// A cloud disk as the launcher lists it.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudDisk {
    pub id: String,
    pub name: String,
    /// False once the account no longer lets the NAS in.
    pub connected: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CloudFile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Listing {
    files: Vec<CloudFile>,
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Usage {
    used: u64,
    total: Option<u64>,
}

/// A content to upload into the folder `parent`.
#[derive(Debug, Clone, Copy)]
pub struct Upload<'a> {
    pub content: &'a Path,
    pub parent: &'a str,
    pub name: &'a str,
    pub note: &'a str,
    /// Nanoseconds since the epoch.
    pub modified: i64,
    /// The file that takes the content, keeping its place.
    pub replace: Option<&'a str>,
}

/// Why a request to a cloud disk did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Stopped,
    /// The file on the NAS cannot be read.
    Unreadable(String),
    /// The launcher does not answer, or not as expected.
    Launcher(String),
    /// Code of the launcher.
    Code(String),
}

impl Refusal {
    fn of(status: u16, body: &str) -> Self {
        serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|value| value["error"].as_str().map(str::to_owned))
            .filter(|code| code.starts_with("cloud_"))
            .map_or_else(
                || Self::Launcher(format!("the launcher answered {status}")),
                Self::Code,
            )
    }

    fn code(&self) -> &str {
        match self {
            Self::Code(code) => code,
            _ => "",
        }
    }

    pub fn is_missing(&self) -> bool {
        self.code() == "cloud_missing"
    }

    /// Whether it passes by itself, so the rule can try again later.
    pub fn passes(&self) -> bool {
        matches!(self, Self::Launcher(_)) || matches!(self.code(), "cloud_offline" | "cloud_limit")
    }

    /// Whether it concerns one file only and the others can still be copied.
    pub fn concerns_one_file(&self) -> bool {
        matches!(self, Self::Unreadable(_))
            || matches!(
                self.code(),
                "cloud_incomplete" | "cloud_missing" | "cloud_refused"
            )
    }

    pub fn reason(&self) -> String {
        match self {
            Self::Stopped => "it was stopped".to_owned(),
            Self::Unreadable(error) | Self::Launcher(error) => error.clone(),
            Self::Code(code) => match code.as_str() {
                "cloud_off" => "the cloud disks are not enabled on this NAS",
                "cloud_unknown_disk" => "the cloud disk is not connected to this NAS",
                "cloud_unauthorized" | "cloud_client" => {
                    "the cloud disk has to be connected again in the Disks app"
                }
                "cloud_api_disabled" => "the project on Google Cloud does not allow Google Drive",
                "cloud_full" => "the cloud disk is full",
                "cloud_limit" => "the cloud service has reached its limit of requests",
                "cloud_offline" => "the cloud service cannot be reached",
                "cloud_incomplete" => "the file changed or was damaged while it was uploaded",
                "cloud_missing" => "the file or the folder is no longer on the cloud disk",
                "cloud_refused" => "the cloud service refused it",
                other => other,
            }
            .to_owned(),
        }
    }
}

/// Encodes a value of a query, leaving only the characters no address gives a meaning to.
fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn unreadable(error: std::io::Error) -> Refusal {
    Refusal::Unreadable(error.to_string())
}

async fn stopped(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(POLL).await;
    }
}

impl Launcher {
    async fn ask_cloud(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<String, Refusal> {
        let answer = self
            .request_within(ANSWER_WITHIN, method, path, body)
            .await
            .map_err(Refusal::Launcher)?;
        if answer.status < 300 {
            Ok(answer.body)
        } else {
            Err(Refusal::of(answer.status, &answer.body))
        }
    }

    pub async fn cloud_disks(&self) -> Result<Vec<CloudDisk>, Refusal> {
        read(&self.ask_cloud("GET", "/api/cloud", None).await?)
    }

    /// Bytes still free on the account, `None` when it has no limit.
    pub async fn cloud_room(&self, disk: &str) -> Result<Option<u64>, Refusal> {
        let path = format!("/api/cloud/{}/usage", encoded(disk));
        let usage: Usage = read(&self.ask_cloud("GET", &path, None).await?)?;
        Ok(usage.total.map(|total| total.saturating_sub(usage.used)))
    }

    /// Every file and folder of a folder.
    pub async fn cloud_files(&self, disk: &str, folder: &str) -> Result<Vec<CloudFile>, Refusal> {
        let base = format!(
            "/api/cloud/{}/files?folder={}",
            encoded(disk),
            encoded(folder)
        );
        let (mut files, mut path) = (Vec::new(), base.clone());
        loop {
            let listing: Listing = read(&self.ask_cloud("GET", &path, None).await?)?;
            files.extend(listing.files);
            let Some(next) = listing.next else {
                return Ok(files);
            };
            path = format!("{base}&page={}", encoded(&next));
        }
    }

    /// The folder with that name, made when missing. Without `parent` it is one of the disk.
    pub async fn cloud_folder(
        &self,
        disk: &str,
        parent: Option<&str>,
        name: &str,
    ) -> Result<String, Refusal> {
        let path = format!("/api/cloud/{}/folders", encoded(disk));
        let body = json!({ "parent": parent, "name": name });
        read::<CloudFile>(&self.ask_cloud("POST", &path, Some(&body)).await?).map(|made| made.id)
    }

    /// Moves a file or a folder to the trash of the service. One already gone counts as moved.
    pub async fn cloud_trash(&self, disk: &str, file: &str) -> Result<(), Refusal> {
        let path = format!("/api/cloud/{}/files/{}", encoded(disk), encoded(file));
        match self.ask_cloud("DELETE", &path, None).await {
            Err(refusal) if !refusal.is_missing() => Err(refusal),
            _ => Ok(()),
        }
    }

    /// Sends a file as the body of a request, however long it takes while it goes on. A launcher
    /// that refuses it answers before the end, so its answer is read even after a failed write.
    async fn send_file(&self, path: &str, content: File, size: u64) -> Result<Answer, Refusal> {
        let silent = |_| Refusal::Launcher("the launcher stopped taking the file".to_owned());
        let mut stream = self.connect().await.map_err(Refusal::Launcher)?;
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: nas\r\nConnection: close\r\n\
             Content-Type: application/octet-stream\r\nContent-Length: {size}\r\n\r\n"
        );
        let mut taken = stream.write_all(head.as_bytes()).await;
        let (mut content, mut left) = (content.take(size), size);
        let mut buffer = vec![0; PIECE];
        while taken.is_ok() && left > 0 {
            let read = content.read(&mut buffer).await.map_err(unreadable)?;
            if read == 0 {
                return Err(Refusal::Code("cloud_incomplete".to_owned()));
            }
            left -= read as u64;
            taken = tokio::time::timeout(STALLED, stream.write_all(&buffer[..read]))
                .await
                .map_err(silent)?;
        }
        tokio::time::timeout(STALLED, answer(&mut stream))
            .await
            .map_err(silent)?
            .map_err(Refusal::Launcher)
    }

    /// Uploads a file. A stop closes the connection, and the launcher drops what arrived.
    pub async fn cloud_upload(
        &self,
        disk: &str,
        upload: Upload<'_>,
        cancel: &AtomicBool,
    ) -> Result<CloudFile, Refusal> {
        let content = File::open(upload.content).await.map_err(unreadable)?;
        let size = content.metadata().await.map_err(unreadable)?.len();
        let mut path = format!(
            "/api/cloud/{}/files?parent={}&name={}&size={size}&modified={}&note={}",
            encoded(disk),
            encoded(upload.parent),
            encoded(upload.name),
            upload.modified.div_euclid(1_000_000),
            encoded(upload.note),
        );
        if let Some(replace) = upload.replace {
            let _ = write!(path, "&replace={}", encoded(replace));
        }
        let answer = tokio::select! {
            answer = self.send_file(&path, content, size) => answer?,
            () = stopped(cancel) => return Err(Refusal::Stopped),
        };
        if answer.status < 300 {
            read(&answer.body)
        } else {
            Err(Refusal::of(answer.status, &answer.body))
        }
    }
}

fn read<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|_| {
        Refusal::Launcher("the launcher gave an answer that cannot be read".to_owned())
    })
}

#[cfg(test)]
#[path = "../../tests/unit/launcher/cloud.rs"]
mod tests;
