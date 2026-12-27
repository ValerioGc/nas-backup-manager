//! Writes the copies of a rule as an archive for each file.

use crate::{
    files::{
        archive::prepare_links,
        seven_zip::{self, SevenZip},
        trash::Trash,
        walk::{blocking, nanoseconds, Stop, TEMPORARY},
    },
    rules::ArchiveConfiguration,
};
use std::{
    fs, io,
    os::unix::fs::symlink,
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    time::SystemTime,
};

/// Extension of the archive of a file, also written in `sealed_with` for a copy up to date.
pub const PACKED: &str = ".7z";

pub struct Packer<'a> {
    pub seven_zip: &'a str,
    pub links: &'a Path,
    pub options: &'a ArchiveConfiguration,
    pub cancel: &'a Arc<AtomicBool>,
}

impl Packer<'_> {
    /// Archives `source` under `name` in `target`, through a temporary file beside it. The archive
    /// it replaces goes to the trash when there is one.
    pub async fn write(
        &self,
        source: &Path,
        name: &str,
        target: &Path,
        verify: bool,
        trash: Option<&Trash>,
    ) -> Result<(), Stop> {
        let temporary = target.with_file_name(format!(
            "{TEMPORARY}{}-{}.7z",
            std::process::id(),
            nanoseconds(Some(SystemTime::now()))
        ));
        let outcome = async {
            self.link(source, name, target).await?;
            // The names stay encrypted, or the archive would tell the time and size of the file.
            let tool = SevenZip {
                program: self.seven_zip,
                password: &self.options.password,
                hide_names: true,
                cancel: self.cancel,
            };
            tool.create(&temporary, self.links, self.options.part_bytes())
                .await?;
            if verify || self.options.verify_archive {
                tool.check(&temporary).await?;
            }
            let (made, place, trash) = (temporary.clone(), target.to_path_buf(), trash.cloned());
            blocking(move || {
                for piece in seven_zip::pieces(&made) {
                    fs::File::open(piece)?.sync_all()?;
                }
                if let Some(trash) = trash {
                    seven_zip::remove(&place, Some(&trash))?;
                }
                seven_zip::put_in_place(&made, &place)
            })
            .await?
            .map_err(|error| failed(target, "cannot be put in place", &error))
        }
        .await;
        if outcome.is_err() {
            blocking(move || seven_zip::remove(&temporary, None))
                .await?
                .ok();
        }
        outcome
    }

    async fn link(&self, source: &Path, name: &str, target: &Path) -> Result<(), Stop> {
        let (link, links) = (self.links.join(name), self.links.to_path_buf());
        let (original, folder) = (
            source.to_path_buf(),
            target.parent().map(Path::to_path_buf).unwrap_or_default(),
        );
        blocking(move || {
            fs::create_dir_all(folder)?;
            prepare_links(&links)?;
            symlink(original, link)
        })
        .await?
        .map_err(|error| failed(source, "cannot be prepared", &error))
    }
}

fn failed(path: &Path, what: &str, error: &io::Error) -> Stop {
    Stop::Failed(format!("{} {what}: {error}", path.display()))
}
