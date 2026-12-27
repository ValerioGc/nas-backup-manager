//! Starts 7z, which writes AES-256 encrypted archives and gets the password on standard input,
//! never on the command line. An archive divided by size is made of `name.7z.001`, `name.7z.002`
//! and so on, and 7z cannot update it.

use crate::files::{trash::Trash, walk::Stop};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command};

/// Update switches that add new or changed files and drop removed ones.
const SYNC: &str = "-up0q0r2x2y2z1w2";

/// Whether a name is the one of an archive or of a piece of it.
pub fn is_archive(name: &str) -> bool {
    let archive = match name.rsplit_once('.') {
        Some((archive, piece))
            if piece.len() >= 3 && piece.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            archive
        }
        _ => name,
    };
    archive.ends_with(".7z")
}

fn piece(archive: &Path, number: usize) -> PathBuf {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    archive.with_file_name(format!("{name}.{number:03}"))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The files an archive is made of, in order.
pub fn pieces(archive: &Path) -> Vec<PathBuf> {
    let whole = std::iter::once(archive.to_path_buf()).filter(|path| exists(path));
    let divided = (1..)
        .map(|number| piece(archive, number))
        .take_while(|path| exists(path));
    whole.chain(divided).collect()
}

pub fn is_there(archive: &Path) -> bool {
    exists(archive) || exists(&piece(archive, 1))
}

/// Removes an archive with all its pieces, to the trash when there is one.
pub fn remove(archive: &Path, trash: Option<&Trash>) -> io::Result<()> {
    for path in pieces(archive) {
        match trash {
            Some(trash) => trash.discard(&path)?,
            None => fs::remove_file(path)?,
        }
    }
    Ok(())
}

/// Puts the files of a finished archive under their name and removes those of the one it replaces.
pub fn put_in_place(temporary: &Path, target: &Path) -> io::Result<()> {
    let made = pieces(temporary);
    let mut kept = Vec::with_capacity(made.len());
    for (index, path) in made.iter().enumerate() {
        let place = if made.len() == 1 {
            target.to_path_buf()
        } else {
            piece(target, index + 1)
        };
        fs::rename(path, &place)?;
        kept.push(place);
    }
    for old in pieces(target) {
        if !kept.contains(&old) {
            fs::remove_file(old)?;
        }
    }
    Ok(())
}

pub struct SevenZip<'a> {
    pub program: &'a str,
    pub password: &'a str,
    pub hide_names: bool,
    pub cancel: &'a AtomicBool,
}

impl SevenZip<'_> {
    fn writing(&self, command: &str) -> Vec<String> {
        let mut arguments: Vec<String> =
            [command, "-bd", "-t7z", "-mx=5", "-ms=off", "-mmt=2", "-p"]
                .map(str::to_owned)
                .to_vec();
        if self.hide_names {
            arguments.push("-mhe=on".to_owned());
        }
        arguments
    }

    /// Archives the content of `folder`, in parts of `part` bytes when given.
    pub async fn create(
        &self,
        archive: &Path,
        folder: &Path,
        part: Option<u64>,
    ) -> Result<(), Stop> {
        let mut arguments = self.writing("a");
        if let Some(part) = part {
            arguments.push(format!("-v{part}b"));
        }
        // The password plus the confirmation that p7zip 16.02 asks for.
        self.run(&arguments, archive, 2, Some(folder)).await
    }

    /// Brings an archive in one piece in line with the content of `folder`.
    pub async fn update(&self, archive: &Path, folder: &Path) -> Result<(), Stop> {
        let mut arguments = self.writing("u");
        arguments.push(SYNC.to_owned());
        // One password to open the archive, one for the new content and its confirmation.
        self.run(&arguments, archive, 3, Some(folder)).await
    }

    /// Reads the whole archive back, starting from its first piece.
    pub async fn check(&self, archive: &Path) -> Result<(), Stop> {
        let first = pieces(archive)
            .into_iter()
            .next()
            .ok_or_else(|| Stop::Failed(format!("{} is missing", archive.display())))?;
        self.run(&["t".to_owned(), "-bd".to_owned()], &first, 1, None)
            .await
    }

    /// Writes the password `times` times on standard input. With `folder`, 7z runs from there and
    /// adds its content.
    async fn run(
        &self,
        arguments: &[String],
        archive: &Path,
        times: usize,
        folder: Option<&Path>,
    ) -> Result<(), Stop> {
        let mut command = Command::new(self.program);
        command
            .args(arguments)
            .arg(archive)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(folder) = folder {
            command.current_dir(folder).arg(".");
        }
        let mut child = command.spawn().map_err(|error| {
            Stop::Failed(format!(
                "7-Zip cannot be started ({}): {error}",
                self.program
            ))
        })?;
        if let Some(mut input) = child.stdin.take() {
            let password = format!("{}\n", self.password).repeat(times);
            let _ = input.write_all(password.as_bytes()).await;
        }
        let output = async {
            let output = child.wait_with_output().await;
            output.map_err(|error| Stop::Failed(format!("7-Zip stopped: {error}")))
        };
        tokio::pin!(output);
        let output = loop {
            tokio::select! {
                output = &mut output => break output?,
                () = tokio::time::sleep(Duration::from_millis(500)) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        // Dropping the child kills 7z.
                        return Err(Stop::Interrupted);
                    }
                }
            }
        };
        if output.status.success() {
            return Ok(());
        }
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail
            .lines()
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("no detail");
        Err(Stop::Failed(format!(
            "7-Zip ended with {} on {}: {detail}",
            output.status,
            archive.display()
        )))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/files/seven_zip.rs"]
mod tests;
