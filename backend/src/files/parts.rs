//! The archive of a mirror divided in independent parts, `name-001.7z`, `name-002.7z` and so on.
//! Each one is a complete archive that opens by itself, so a change writes again only the parts of
//! the files it touches, and 7z updates them in place.
//!
//! A file stays in its part while it fits there. The size of a part is counted on its files before
//! compression, so a part is never over the chosen size. A file larger than a part has one of its
//! own, which 7z divides in pieces.

use crate::files::{
    archive::{remove_archive, Archive, Item},
    packer::PACKED,
    seven_zip::is_there,
    trash::Trash,
    walk::{blocking, Stop},
};
use sqlx::{Row, SqlitePool};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::Ordering,
};

/// Bytes a file can take more than its own in an archive, for its name, padding and headers.
const OVERHEAD: u64 = 1024;
/// Size of the records of a part to write again as a whole.
const STALE: i64 = -1;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    path: String,
    size: i64,
    modified: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Part {
    /// Positions of its files among those of the origin.
    items: Vec<usize>,
    used: u64,
    /// Whether its archive does not hold exactly these files.
    changed: bool,
    /// Whether its archive can be updated instead of written from the start.
    known: bool,
}

fn space(item: &Item) -> u64 {
    item.size + item.size / 1000 + OVERHEAD
}

/// Shares the files among the parts, keeping each one where it is recorded.
fn share(
    items: &[Item],
    recorded: &BTreeMap<String, Vec<Recorded>>,
    limit: u64,
    name_of: impl Fn(usize) -> String,
    taken: impl Fn(&str) -> bool,
) -> BTreeMap<String, Part> {
    let places: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.path(), index))
        .collect();
    let mut parts: BTreeMap<String, Part> = BTreeMap::new();
    let mut placed: HashSet<usize> = HashSet::new();
    let mut grown: Vec<(&String, usize)> = Vec::new();
    for (name, files) in recorded {
        if files.iter().any(|file| file.size == STALE) {
            continue;
        }
        let part = parts.entry(name.clone()).or_default();
        part.known = true;
        for file in files {
            let index = places
                .get(&file.path)
                .copied()
                .filter(|index| placed.insert(*index));
            let Some(index) = index else {
                part.changed = true;
                continue;
            };
            let item = &items[index];
            if item.size as i64 == file.size && item.modified == file.modified {
                part.items.push(index);
                part.used += space(item);
            } else {
                part.changed = true;
                grown.push((name, index));
            }
        }
    }
    let mut loose: Vec<usize> = Vec::new();
    for (name, index) in grown {
        let need = space(&items[index]);
        match parts.get_mut(name) {
            Some(part) if part.items.is_empty() || part.used + need <= limit => {
                part.items.push(index);
                part.used += need;
            }
            _ => loose.push(index),
        }
    }
    loose.extend((0..items.len()).filter(|index| !placed.contains(index)));

    let mut number = 1;
    for index in loose {
        let need = space(&items[index]);
        let room = parts
            .values_mut()
            .find(|part| part.items.is_empty() || part.used + need <= limit);
        if let Some(part) = room {
            part.items.push(index);
            part.used += need;
            part.changed = true;
            continue;
        }
        // A number whose archive is not of the rule is left alone.
        let name = loop {
            let name = name_of(number);
            number += 1;
            if !parts.contains_key(&name) && (recorded.contains_key(&name) || !taken(&name)) {
                break name;
            }
        };
        parts.insert(
            name,
            Part {
                items: vec![index],
                used: need,
                changed: true,
                known: false,
            },
        );
    }
    parts
}

impl Archive<'_> {
    /// Brings the parts in line with the origin and tells whether anything changed.
    pub async fn run_in_parts(
        &self,
        db: &SqlitePool,
        rule_id: &str,
        limit: u64,
        trash: Option<&Trash>,
    ) -> Result<bool, Stop> {
        let items = self.collect(None).await?;
        let recorded = records(db, rule_id).await?;
        let name = self.options.archive_name.trim();
        let mut parts = share(
            &items,
            &recorded,
            limit,
            |number| format!("{name}-{number:03}{PACKED}"),
            |name| is_there(&self.destination.join(name)),
        );
        for (name, part) in &mut parts {
            part.changed |= !is_there(&self.destination.join(name));
        }
        let mut changed = false;
        for (name, part) in &parts {
            if part.items.is_empty() || !part.changed {
                continue;
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err(Stop::Interrupted);
            }
            let files: Vec<Item> = part
                .items
                .iter()
                .map(|index| items[*index].clone())
                .collect();
            self.write_part(name, part, &files, limit).await?;
            record(db, rule_id, name, &files).await?;
            changed = true;
        }
        for name in recorded.keys() {
            if parts.get(name).is_some_and(|part| !part.items.is_empty()) {
                continue;
            }
            let (folder, archive, trash) =
                (self.destination.to_path_buf(), name.clone(), trash.cloned());
            blocking(move || remove_archive(&folder, &archive, trash.as_ref()))
                .await?
                .map_err(|error| Stop::Failed(format!("{name} cannot be removed: {error}")))?;
            record(db, rule_id, name, &[]).await?;
            changed = true;
        }
        Ok(changed)
    }

    async fn write_part(
        &self,
        name: &str,
        part: &Part,
        files: &[Item],
        limit: u64,
    ) -> Result<(), Stop> {
        let archive = self.destination.join(name);
        self.link(files.to_vec()).await?;
        if part.known && part.used <= limit && archive.is_file() {
            self.tool().update(&archive, self.links).await?;
        } else {
            self.create(&archive, Some(limit)).await?;
        }
        if self.verify || self.options.verify_archive {
            self.tool().check(&archive).await?;
        }
        self.progress
            .copied
            .fetch_add(files.len() as u64, Ordering::Relaxed);
        Ok(())
    }
}

async fn records(db: &SqlitePool, rule_id: &str) -> Result<BTreeMap<String, Vec<Recorded>>, Stop> {
    let rows = sqlx::query(
        "SELECT part, path, size, modified FROM archive_files WHERE rule_id = ? ORDER BY part, path",
    )
    .bind(rule_id)
    .fetch_all(db)
    .await?;
    let mut parts: BTreeMap<String, Vec<Recorded>> = BTreeMap::new();
    for row in rows {
        parts
            .entry(row.try_get("part")?)
            .or_default()
            .push(Recorded {
                path: row.try_get("path")?,
                size: row.try_get("size")?,
                modified: row.try_get("modified")?,
            });
    }
    Ok(parts)
}

/// Writes down the files of a part as soon as its archive is complete, so an interrupted run
/// starts again from the parts still to write.
async fn record(db: &SqlitePool, rule_id: &str, part: &str, files: &[Item]) -> Result<(), Stop> {
    let mut transaction = db.begin().await?;
    sqlx::query("DELETE FROM archive_files WHERE rule_id = ? AND part = ?")
        .bind(rule_id)
        .bind(part)
        .execute(&mut *transaction)
        .await?;
    for file in files {
        sqlx::query(
            "INSERT INTO archive_files (rule_id, part, path, size, modified) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(rule_id)
        .bind(part)
        .bind(file.path())
        .bind(file.size as i64)
        .bind(file.modified)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/files/parts.rs"]
mod tests;
