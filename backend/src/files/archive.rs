//! 7z archive of the whole folder of a rule, which 7z reads through a folder of symlinks.
//!
//! In copy every run writes a new archive, divided by 7z when it is over the size chosen in the
//! rule. A mirror keeps a single archive updated, not solid so 7z can change it in place, or the
//! independent parts of `parts.rs` when the rule gives a size.

use crate::{
    files::{
        packer::PACKED,
        seven_zip::{self, is_archive, is_there, SevenZip},
        sync::{numbered, remove_copy},
        trash::Trash,
        walk::{blocking, join, list, Progress, Stop, TEMPORARY},
    },
    rules::{
        filters::Filters,
        rename::{self, Named},
        ArchiveConfiguration, BatchRenameConfiguration, DuplicateResolution,
    },
};
use sqlx::SqlitePool;
use std::{
    collections::{hash_map::DefaultHasher, HashSet},
    fs,
    hash::{Hash, Hasher},
    io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub struct Archive<'a> {
    pub seven_zip: &'a str,
    pub origin: &'a Path,
    pub destination: &'a Path,
    pub links: &'a Path,
    pub filters: &'a Filters,
    pub rename: Option<&'a BatchRenameConfiguration>,
    pub options: &'a ArchiveConfiguration,
    pub mirror: bool,
    pub resolution: DuplicateResolution,
    pub verify: bool,
    pub previous: Option<&'a str>,
    /// `None` for a previous archive to write again, as after a change of its password.
    pub fingerprint: Option<&'a str>,
    pub stamp: &'a str,
    pub cancel: &'a Arc<AtomicBool>,
    pub progress: &'a Progress,
}

/// Archive left by a run, relative to the destination, with the fingerprint of its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub path: String,
    pub fingerprint: String,
    pub unchanged: bool,
}

/// A file of the origin that goes in the archive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Item {
    pub folder: String,
    pub name: String,
    pub size: u64,
    pub modified: i64,
}

impl Item {
    pub fn path(&self) -> String {
        join(&self.folder, &self.name)
    }
}

/// Whether a name at the origin root comes from the rule itself. An in-place rule never takes it as
/// a source file.
pub fn is_own(name: &str, archive: &str) -> bool {
    name.starts_with(TEMPORARY)
        || name.starts_with(&format!("{archive}.7z"))
        || (name.starts_with(&format!("{archive}-")) && is_archive(name))
}

pub fn prepare_links(links: &Path) -> io::Result<()> {
    match fs::remove_dir_all(links) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(links)
}

fn unprepared(what: &Path, error: &io::Error) -> Stop {
    Stop::Failed(format!("{} cannot be prepared: {error}", what.display()))
}

/// The files the rule takes from its origin. `own` is the archive of an in-place rule.
pub fn collect(
    origin: &Path,
    filters: &Filters,
    own: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<Item>, Stop> {
    let mut items = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(folder) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        let path = origin.join(&folder);
        for entry in list(&path).map_err(|error| unprepared(&path, &error))? {
            if folder.is_empty() && own.is_some_and(|archive| is_own(&entry.name, archive)) {
                continue;
            }
            match entry.file {
                None => pending.push(join(&folder, &entry.name)),
                Some(facts) if filters.admits(&entry.name, &facts) => items.push(Item {
                    folder: folder.clone(),
                    name: entry.name,
                    size: facts.size,
                    modified: entry.modified,
                }),
                Some(_) => {}
            }
        }
    }
    Ok(items)
}

/// Changes with the paths, sizes and times of the files.
fn fingerprint_of(items: &[Item]) -> String {
    let mut hasher = DefaultHasher::new();
    items.hash(&mut hasher);
    format!("{}:{:016x}", items.len(), hasher.finish())
}

/// Fills the symlink folder with the names the files have in the archive, and returns the photos
/// without the dates to be renamed with.
fn link(
    origin: &Path,
    links: &Path,
    items: &[Item],
    rename: Option<&BatchRenameConfiguration>,
    cancel: &AtomicBool,
) -> Result<Vec<PathBuf>, Stop> {
    prepare_links(links).map_err(|error| unprepared(links, &error))?;
    let mut undated = Vec::new();
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        let source = origin.join(item.path());
        let named = match rename {
            None => Named::unchanged(&item.name),
            Some(rename) => rename::name_for(&item.name, rename, &source),
        };
        if named.undated {
            undated.push(source.clone());
        }
        let place = links.join(&item.folder).join(named.name);
        if let Some(parent) = place.parent() {
            fs::create_dir_all(parent).map_err(|error| unprepared(parent, &error))?;
        }
        symlink(source, &place).map_err(|error| unprepared(&place, &error))?;
    }
    Ok(undated)
}

impl Archive<'_> {
    pub async fn collect(&self, own: Option<&str>) -> Result<Vec<Item>, Stop> {
        let (origin, filters, own, cancel) = (
            self.origin.to_path_buf(),
            self.filters.clone(),
            own.map(str::to_owned),
            Arc::clone(self.cancel),
        );
        blocking(move || collect(&origin, &filters, own.as_deref(), &cancel)).await?
    }

    pub async fn link(&self, items: Vec<Item>) -> Result<(), Stop> {
        let (origin, links, rename, cancel) = (
            self.origin.to_path_buf(),
            self.links.to_path_buf(),
            self.rename.cloned(),
            Arc::clone(self.cancel),
        );
        let undated =
            blocking(move || link(&origin, &links, &items, rename.as_ref(), &cancel)).await??;
        for photo in undated {
            self.progress.undated(photo);
        }
        Ok(())
    }

    pub async fn run(&self, same_folder: bool) -> Result<Made, Stop> {
        let name = self.options.archive_name.trim();
        let items = self.collect(same_folder.then_some(name)).await?;
        let (count, fingerprint) = (items.len(), fingerprint_of(&items));
        let previous = self
            .previous
            .filter(|path| is_there(&self.destination.join(path)));
        if let (Some(previous), Some(before)) = (previous, self.fingerprint) {
            if before == fingerprint {
                return Ok(Made {
                    path: previous.to_owned(),
                    fingerprint,
                    unchanged: true,
                });
            }
        }
        if count == 0 && !self.mirror {
            return Err(Stop::Failed("there is nothing to archive".to_owned()));
        }
        self.link(items).await?;

        let path = match previous {
            Some(previous) if self.mirror => {
                let archive = self.destination.join(previous);
                if self.fingerprint.is_some() && archive.is_file() {
                    self.tool().update(&archive, self.links).await?;
                } else {
                    self.create(&archive, None).await?;
                }
                previous.to_owned()
            }
            _ => {
                let path = self.free_path()?;
                let part = self.options.part_bytes().filter(|_| !self.mirror);
                self.create(&self.destination.join(&path), part).await?;
                path
            }
        };
        if self.verify || self.options.verify_archive {
            self.tool().check(&self.destination.join(&path)).await?;
        }
        self.progress
            .copied
            .fetch_add(count as u64, Ordering::Relaxed);
        Ok(Made {
            path,
            fingerprint,
            unchanged: false,
        })
    }

    /// The name of a new archive, once the one in the way is resolved as the rule says.
    fn free_path(&self) -> Result<String, Stop> {
        let name = self.options.archive_name.trim();
        let wanted = if self.mirror {
            format!("{name}{PACKED}")
        } else {
            format!("{name}-{}{PACKED}", self.stamp)
        };
        let taken = |name: &str| is_there(&self.destination.join(name));
        if !taken(&wanted) {
            return Ok(wanted);
        }
        match self.resolution {
            DuplicateResolution::Overwrite => Ok(wanted),
            DuplicateResolution::Copy => Ok(numbered(&wanted, |name| !taken(name))),
            DuplicateResolution::Ignore => Err(Stop::Failed(format!(
                "{wanted} is already in the destination and the rule leaves it alone"
            ))),
        }
    }

    pub fn tool(&self) -> SevenZip<'_> {
        SevenZip {
            program: self.seven_zip,
            password: &self.options.password,
            hide_names: self.options.encrypt_file_info,
            cancel: self.cancel,
        }
    }

    /// Writes the linked files through a temporary archive, divided in pieces of `part` bytes when
    /// given.
    pub async fn create(&self, target: &Path, part: Option<u64>) -> Result<(), Stop> {
        let temporary = target.with_file_name(format!("{TEMPORARY}{}.7z", std::process::id()));
        let clean = || {
            let temporary = temporary.clone();
            blocking(move || seven_zip::remove(&temporary, None))
        };
        clean().await?.ok();
        let outcome = async {
            self.tool().create(&temporary, self.links, part).await?;
            let (made, place) = (temporary.clone(), target.to_path_buf());
            blocking(move || seven_zip::put_in_place(&made, &place))
                .await?
                .map_err(|error| {
                    Stop::Failed(format!(
                        "{} cannot be put in place: {error}",
                        target.display()
                    ))
                })
        }
        .await;
        if outcome.is_err() {
            clean().await?.ok();
        }
        outcome
    }
}

/// How a mirror archives its folder now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Whole,
    Parts,
    Files,
}

/// Removes what the mirror wrote in another form before the rule was edited. It is called once
/// the archives in the current form are complete.
pub async fn retire_others(
    db: &SqlitePool,
    rule_id: &str,
    destination: &Path,
    trash: Option<&Trash>,
    form: Form,
    progress: &Progress,
) -> Result<(), Stop> {
    let others = [
        (
            Form::Whole,
            "SELECT archive_path FROM backup_rules WHERE id = ? AND archive_path IS NOT NULL",
            "UPDATE backup_rules SET archive_path = NULL, archive_fingerprint = NULL WHERE id = ?",
        ),
        (
            Form::Parts,
            "SELECT DISTINCT part FROM archive_files WHERE rule_id = ?",
            "DELETE FROM archive_files WHERE rule_id = ?",
        ),
        (
            Form::Files,
            "SELECT destination FROM rule_files WHERE rule_id = ?",
            "DELETE FROM rule_files WHERE rule_id = ?",
        ),
    ];
    let mut current: HashSet<String> = HashSet::new();
    for (_, find, _) in others.iter().filter(|(other, _, _)| *other == form) {
        current.extend(
            sqlx::query_scalar::<_, String>(*find)
                .bind(rule_id)
                .fetch_all(db)
                .await?,
        );
    }
    for (_, find, forget) in others.into_iter().filter(|(other, _, _)| *other != form) {
        let mut old: Vec<String> = sqlx::query_scalar(find).bind(rule_id).fetch_all(db).await?;
        if old.is_empty() {
            continue;
        }
        // A new archive may have taken the name of a previous one.
        old.retain(|archive| !current.contains(archive));
        let (folder, trash) = (destination.to_path_buf(), trash.cloned());
        let removed = blocking(move || {
            old.iter()
                .try_for_each(|archive| remove_archive(&folder, archive, trash.as_ref()))
        })
        .await?;
        match removed {
            Ok(()) => {
                sqlx::query(forget).bind(rule_id).execute(db).await?;
            }
            Err(error) => {
                progress.fail(format!("the previous archives cannot be removed: {error}"));
            }
        }
    }
    Ok(())
}

/// Removes an archive with its pieces, and the folders it leaves empty.
pub fn remove_archive(destination: &Path, relative: &str, trash: Option<&Trash>) -> io::Result<()> {
    let pieces = seven_zip::pieces(&destination.join(relative));
    for piece in pieces {
        if let Ok(relative) = piece.strip_prefix(destination) {
            remove_copy(destination, &relative.to_string_lossy(), trash)?;
        }
    }
    Ok(())
}

pub fn links_of(work: &Path, rule_id: &str) -> PathBuf {
    let safe: String = rule_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    work.join("links").join(safe)
}

#[cfg(test)]
#[path = "../../tests/unit/files/archive.rs"]
mod tests;
