//! Gives a copy its name, away from the async threads when the dates of the photo have to be read.

use crate::{
    files::walk::{blocking, Progress, Stop},
    rules::{rename, BatchRenameConfiguration},
};
use std::path::PathBuf;

pub async fn name_of(
    rename: Option<&BatchRenameConfiguration>,
    name: &str,
    source: PathBuf,
    progress: &Progress,
) -> Result<String, Stop> {
    let Some(rename) = rename else {
        return Ok(name.to_owned());
    };
    if !rename::needs_dates(rename) {
        return Ok(rename::name_for(name, rename, &source).name);
    }
    let (rename, original, photo) = (rename.clone(), name.to_owned(), source.clone());
    let named = blocking(move || rename::name_for(&original, &rename, &photo)).await?;
    if named.undated {
        progress.undated(source);
    }
    Ok(named.name)
}
