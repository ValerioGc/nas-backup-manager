//! Batch rename, a text added before the name or the extension. A name already carrying it is left
//! alone, so a file is never renamed twice.
//!
//! The text may hold the dates of a photo, as `{date}` and `{time}` for when it was taken and
//! `{modified-date}` and `{modified-time}` for when it was last changed.

use crate::{
    files::exif::{self, Dates},
    rules::BatchRenameConfiguration,
};
use std::path::Path;

/// The extension keeps its dot. A name like `.profile` has no extension.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

const PLACEHOLDERS: [&str; 4] = ["{date}", "{time}", "{modified-date}", "{modified-time}"];

/// Name of a copy, and whether it stays the original one because the photo has no dates.
#[derive(Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub undated: bool,
}

impl Named {
    pub fn unchanged(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            undated: false,
        }
    }
}

pub fn needs_dates(rename: &BatchRenameConfiguration) -> bool {
    PLACEHOLDERS
        .iter()
        .any(|placeholder| rename.prefix.contains(placeholder))
}

/// The text with its dates, `None` when one of them is missing.
fn dated(text: &str, dates: &Dates) -> Option<String> {
    let (taken, modified) = (dates.taken.as_ref(), dates.modified.as_ref());
    let values = [
        taken.map(|moment| &moment.date),
        taken.map(|moment| &moment.time),
        modified.map(|moment| &moment.date),
        modified.map(|moment| &moment.time),
    ];
    let mut text = text.to_owned();
    for (placeholder, value) in PLACEHOLDERS.iter().zip(values) {
        if text.contains(placeholder) {
            text = text.replace(placeholder, value?);
        }
    }
    Some(text)
}

/// The name of the copy of `source`, whose dates are read only when the text needs them. A file
/// that is not a photo then keeps its name, and so does a photo without them.
pub fn name_for(name: &str, rename: &BatchRenameConfiguration, source: &Path) -> Named {
    let text = rename.prefix.trim();
    let text = if !needs_dates(rename) {
        Some(text.to_owned())
    } else if exif::is_photo(name) {
        dated(text, &exif::dates(source))
    } else {
        return Named::unchanged(name);
    };
    Named {
        undated: text.is_none(),
        name: text.map_or_else(|| name.to_owned(), |text| renamed(name, rename, &text)),
    }
}

fn renamed(name: &str, rename: &BatchRenameConfiguration, text: &str) -> String {
    let separator = &rename.separator;
    let (stem, extension) = split(name);
    if rename.position == "prefix" {
        let added = format!("{text}{separator}");
        if name.starts_with(&added) {
            return name.to_owned();
        }
        format!("{added}{name}")
    } else {
        let added = format!("{separator}{text}");
        if stem.ends_with(&added) {
            return name.to_owned();
        }
        format!("{stem}{added}{extension}")
    }
}

#[cfg(test)]
#[path = "../../tests/unit/rules/rename.rs"]
mod tests;
