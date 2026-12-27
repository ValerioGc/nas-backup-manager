use super::*;
use crate::{files::exif::tests::photo, rules::ArchiveScope, test_support::Scratch};
use std::time::Duration;

struct Bench {
    origin: Scratch,
    destination: Scratch,
    work: Scratch,
    cancel: Arc<AtomicBool>,
    progress: Progress,
    filters: Filters,
    options: ArchiveConfiguration,
}

impl Bench {
    fn new() -> Self {
        Self {
            origin: Scratch::new("archive-origin"),
            destination: Scratch::new("archive-destination"),
            work: Scratch::new("archive-work"),
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Progress::default(),
            filters: Filters::default(),
            options: ArchiveConfiguration {
                archive_name: "photos".to_owned(),
                password: "s3cret pass".to_owned(),
                encrypt_file_info: true,
                verify_archive: true,
                scope: ArchiveScope::Folder,
                max_part_mb: None,
            },
        }
    }

    fn archive<'a>(&'a self, seven_zip: &'a str, links: &'a Path) -> Archive<'a> {
        Archive {
            seven_zip,
            origin: self.origin.path(),
            destination: self.destination.path(),
            links,
            filters: &self.filters,
            rename: None,
            options: &self.options,
            mirror: true,
            resolution: DuplicateResolution::Overwrite,
            verify: false,
            previous: None,
            fingerprint: None,
            stamp: "20261010-1830",
            cancel: &self.cancel,
            progress: &self.progress,
        }
    }

    fn listing(&self, archive: &str) -> Vec<String> {
        let output = std::process::Command::new("7z")
            .args(["l", "-ba", "-slt"])
            .arg(format!("-p{}", self.options.password))
            .arg(self.destination.path().join(archive))
            .output()
            .expect("7z");
        let mut names: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.strip_prefix("Path = "))
            .map(str::to_owned)
            .filter(|path| !self.origin.path().join(path).is_dir())
            .collect();
        names.sort();
        names
    }
}

fn fake(name: &str) -> String {
    format!(
        "{}/tests/unit/fixtures/{name}-7z",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn has_seven_zip() -> bool {
    std::process::Command::new("7z")
        .arg("i")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[tokio::test]
async fn a_mirror_keeps_one_archive_in_line_with_the_origin() {
    if !has_seven_zip() {
        eprintln!("7z is not installed: the archive is not tried");
        return;
    }
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    bench.origin.write("sub/b.txt", "b");
    let links = links_of(bench.work.path(), "rule/1");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "bak".to_owned(),
        position: "prefix".to_owned(),
    };

    let mut archive = bench.archive("7z", &links);
    archive.rename = Some(&rename);
    archive.verify = true;
    let first = archive.run(false).await.expect("archived");
    assert_eq!(first.path, "photos.7z");
    assert!(!first.unchanged);
    assert_eq!(bench.listing("photos.7z"), ["bak_a.txt", "sub/bak_b.txt"]);
    assert_eq!(bench.progress.copied.load(Ordering::Relaxed), 2);
    let locked = std::process::Command::new("7z")
        .args(["l", "-pwrong"])
        .arg(bench.destination.path().join("photos.7z"))
        .output()
        .expect("7z");
    assert!(!locked.status.success());

    archive.previous = Some(&first.path);
    archive.fingerprint = Some(&first.fingerprint);
    let same = archive.run(false).await.expect("checked");
    assert!(same.unchanged);

    fs::remove_file(bench.origin.path().join("sub/b.txt")).expect("gone");
    bench.origin.write("c.txt", "c");
    let updated = archive.run(false).await.expect("updated");
    assert!(!updated.unchanged);
    assert_eq!(updated.path, "photos.7z");
    assert_eq!(bench.listing("photos.7z"), ["bak_a.txt", "bak_c.txt"]);
}

#[tokio::test]
async fn a_copy_writes_a_new_archive_and_resolves_one_in_the_way() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    let links = links_of(bench.work.path(), "rule");
    let mut archive = bench.archive("7z", &links);
    archive.mirror = false;
    let made = archive.run(false).await.expect("archived");
    assert_eq!(made.path, "photos-20261010-1830.7z");

    archive.resolution = DuplicateResolution::Copy;
    let beside = archive.run(false).await.expect("beside");
    assert_eq!(beside.path, "photos-20261010-1830 (1).7z");

    archive.resolution = DuplicateResolution::Ignore;
    let left = archive.run(false).await.expect_err("left alone");
    assert!(matches!(left, Stop::Failed(reason) if reason.contains("leaves it alone")));

    fs::remove_file(bench.origin.path().join("a.txt")).expect("emptied");
    let empty = archive.run(false).await.expect_err("nothing");
    assert!(matches!(empty, Stop::Failed(reason) if reason.contains("nothing to archive")));
}

/// Bytes 7z cannot compress.
fn noise(bench: &Bench, name: &str, bytes: usize) {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64 ^ bytes as u64;
    let content: Vec<u8> = (0..bytes)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect();
    fs::write(bench.origin.path().join(name), content).expect("noise");
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("folder")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_copy_divides_only_an_archive_over_the_chosen_size() {
    if !has_seven_zip() {
        return;
    }
    let mut bench = Bench::new();
    bench.options.max_part_mb = Some(1);
    bench.origin.write("a.txt", "a");
    let links = links_of(bench.work.path(), "rule");
    let mut archive = bench.archive("7z", &links);
    archive.mirror = false;
    archive.run(false).await.expect("archived");
    assert_eq!(names(bench.destination.path()), ["photos-20261010-1830.7z"]);

    noise(&bench, "big.bin", 1_500_000);
    archive.stamp = "20261010-1930";
    let divided = archive.run(false).await.expect("divided");
    assert_eq!(divided.path, "photos-20261010-1930.7z");
    assert_eq!(
        names(bench.destination.path()),
        [
            "photos-20261010-1830.7z",
            "photos-20261010-1930.7z.001",
            "photos-20261010-1930.7z.002"
        ]
    );
    assert_eq!(
        bench.listing("photos-20261010-1930.7z.001"),
        ["a.txt", "big.bin"]
    );
    archive.previous = Some(&divided.path);
    archive.fingerprint = Some(&divided.fingerprint);
    assert!(archive.run(false).await.expect("checked").unchanged);
}

#[tokio::test]
async fn an_archive_without_a_fingerprint_is_written_again_with_the_new_password() {
    if !has_seven_zip() {
        return;
    }
    let mut bench = Bench::new();
    bench.origin.write("a.txt", "a");
    let links = links_of(bench.work.path(), "rule");
    bench
        .archive("7z", &links)
        .run(false)
        .await
        .expect("archived");
    bench.options.password = "another".to_owned();
    let mut archive = bench.archive("7z", &links);
    archive.previous = Some("photos.7z");
    archive.resolution = DuplicateResolution::Ignore;
    let made = archive.run(false).await.expect("written again");
    assert!(!made.unchanged);
    assert_eq!(names(bench.destination.path()), ["photos.7z"]);
    assert_eq!(bench.listing("photos.7z"), ["a.txt"]);
}

#[tokio::test]
async fn a_divided_archive_in_the_way_counts_as_taken() {
    if !has_seven_zip() {
        return;
    }
    let mut bench = Bench::new();
    bench.options.max_part_mb = Some(1);
    noise(&bench, "big.bin", 1_500_000);
    let links = links_of(bench.work.path(), "rule");
    let mut archive = bench.archive("7z", &links);
    archive.mirror = false;
    let made = archive.run(false).await.expect("archived");
    assert_eq!(made.path, "photos-20261010-1830.7z");
    archive.resolution = DuplicateResolution::Copy;
    let beside = archive.run(false).await.expect("beside");
    assert_eq!(beside.path, "photos-20261010-1830 (1).7z");
    archive.resolution = DuplicateResolution::Ignore;
    assert!(archive.run(false).await.is_err());
    assert_eq!(names(bench.destination.path()).len(), 4);
}

#[tokio::test]
async fn the_password_goes_on_the_input_never_on_the_command_line() {
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    let links = bench.work.path().join("links");
    let recording = fake("recording");
    let made = bench
        .archive(&recording, &links)
        .run(false)
        .await
        .expect("archived by the fake");
    assert_eq!(made.path, "photos.7z");

    let calls = fs::read_to_string(bench.destination.path().join(".calls")).expect("calls");
    assert!(calls.contains("args: a -bd -t7z -mx=5 -ms=off -mmt=2 -p -mhe=on"));
    assert!(calls.contains("args: t -bd"));
    let arguments: Vec<&str> = calls
        .lines()
        .filter(|line| line.starts_with("args:"))
        .collect();
    assert!(arguments.iter().all(|line| !line.contains("s3cret")));
    assert!(calls.lines().any(|line| line == "s3cret pass"));
}

#[tokio::test]
async fn says_why_7z_failed_or_could_not_start() {
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    let links = bench.work.path().join("links");
    let failing = fake("failing");
    let failed = bench
        .archive(&failing, &links)
        .run(false)
        .await
        .expect_err("failed");
    assert!(
        matches!(&failed, Stop::Failed(reason) if reason.contains("disk full")),
        "{failed:?}"
    );
    assert_eq!(
        fs::read_dir(bench.destination.path())
            .expect("folder")
            .count(),
        0,
        "no temporary archive is left"
    );

    let missing = bench
        .archive("/nonexistent/7z", &links)
        .run(false)
        .await
        .expect_err("missing");
    assert!(matches!(missing, Stop::Failed(reason) if reason.contains("cannot be started")));
}

#[tokio::test]
async fn a_stop_kills_7z() {
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    let links = bench.work.path().join("links");
    let slow = fake("slow");
    let cancel = Arc::clone(&bench.cancel);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let stopped = bench.archive(&slow, &links).run(false).await;
    assert_eq!(stopped, Err(Stop::Interrupted));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn links_stand_for_the_files_and_leave_the_archives_out() {
    let bench = Bench::new();
    bench.origin.write("a.txt", "a");
    bench.origin.write("photos.7z", "own archive");
    bench.origin.write("photos-20261010-1830.7z", "own copy");
    bench.origin.write("sub/photos.7z", "not at the top");
    let links = bench.work.path().join("links");
    let cancel = AtomicBool::new(false);
    let taken = |own| collect(bench.origin.path(), &bench.filters, own, &cancel);

    let items = taken(Some("photos")).expect("taken");
    assert_eq!(items.len(), 2);
    assert_eq!(taken(None).expect("all").len(), 4);
    let again = taken(Some("photos")).expect("again");
    assert_eq!(fingerprint_of(&items), fingerprint_of(&again));
    assert_ne!(
        fingerprint_of(&items),
        fingerprint_of(&taken(None).expect("all"))
    );

    let undated = link(bench.origin.path(), &links, &items, None, &cancel).expect("linked");
    assert!(undated.is_empty());
    assert!(fs::symlink_metadata(links.join("a.txt"))
        .expect("link")
        .file_type()
        .is_symlink());
    assert!(!links.join("photos.7z").exists());
    assert!(links.join("sub/photos.7z").exists());

    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        collect(bench.origin.path(), &bench.filters, None, &cancel),
        Err(Stop::Interrupted)
    );
    assert_eq!(
        link(bench.origin.path(), &links, &items, None, &cancel),
        Err(Stop::Interrupted)
    );
    assert!(is_own(".nas-backup-1.7z", "photos"));
    assert!(is_own("photos.7z.tmp", "photos"));
    assert!(is_own("photos.7z.002", "photos"));
    assert!(is_own("photos-20261010-1830.7z.001", "photos"));
    assert!(!is_own("photos-notes.txt", "photos"));
    assert!(links_of(Path::new("/state"), "a/b c").ends_with("links/a_b_c"));
}

#[tokio::test]
async fn names_the_photos_by_their_date_and_counts_those_without() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new();
    fs::write(bench.origin.path().join("a.jpg"), photo()).expect("photo");
    bench.origin.write("b.jpg", "no dates");
    bench.origin.write("c.txt", "not a photo");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "{date}".to_owned(),
        position: "prefix".to_owned(),
    };
    let links = links_of(bench.work.path(), "rule");
    let mut archive = bench.archive("7z", &links);
    archive.rename = Some(&rename);
    archive.run(false).await.expect("archived");
    assert_eq!(
        bench.listing("photos.7z"),
        ["2025-12-27_a.jpg", "b.jpg", "c.txt"]
    );
    assert_eq!(bench.progress.undated_count(), 1);
}
