use super::*;
use crate::{
    rules::{
        filters::{compile, Clock},
        ArchiveConfiguration, ArchiveScope, OriginFilter,
    },
    test_support::{database, fake_engine, Engine, Scratch},
};
use std::time::Duration;

struct Bench {
    origin: Scratch,
    destination: Scratch,
    db: SqlitePool,
    cancel: Arc<AtomicBool>,
}

impl Bench {
    async fn new() -> Self {
        let db = database().await;
        sqlx::query(
            "INSERT INTO backup_rules (id, rule_type, created_at, name) VALUES ('rule', 'scheduled', 'x', 'Rule')",
        )
        .execute(&db)
        .await
        .expect("rule");
        Self {
            origin: Scratch::new("sync-origin"),
            destination: Scratch::new("sync-destination"),
            db,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    async fn run(&self) -> (Result<(), Stop>, Progress) {
        self.run_with(None, true).await
    }

    async fn run_with(
        &self,
        rename: Option<&BatchRenameConfiguration>,
        mirror: bool,
    ) -> (Result<(), Stop>, Progress) {
        let filters = Filters::default();
        let progress = Progress::default();
        let outcome = {
            let mut sync = self.sync(&filters, &progress);
            sync.rename = rename;
            sync.mirror = mirror;
            sync.tree("").await
        };
        (outcome, progress)
    }

    fn sync<'a>(&'a self, filters: &'a Filters, progress: &'a Progress) -> Sync<'a> {
        Sync {
            db: &self.db,
            rule_id: "rule",
            origin: self.origin.path(),
            destination: self.destination.path(),
            filters,
            rename: None,
            mirror: true,
            resolution: DuplicateResolution::Overwrite,
            verify: true,
            cancel: &self.cancel,
            progress,
            trash: None,
            removable: u64::MAX,
            seal: None,
            pack: None,
        }
    }

    fn copy(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.destination.path().join(relative)).ok()
    }

    async fn records(&self) -> Vec<(String, String, String)> {
        sqlx::query_as("SELECT parent, name, destination FROM rule_files ORDER BY parent, name")
            .fetch_all(&self.db)
            .await
            .expect("records")
    }
}

impl Bench {
    async fn sealed(&self, socket: &Path, mirror: bool) -> (Result<(), Stop>, Progress) {
        let launcher = Launcher::new(Some(socket.to_path_buf()));
        let sealer = Sealer::new(&launcher, Lock::Default);
        let filters = Filters::default();
        let progress = Progress::default();
        let outcome = {
            let mut sync = self.sync(&filters, &progress);
            sync.mirror = mirror;
            sync.seal = Some(&sealer);
            sync.run_parts(false, None).await
        };
        (outcome, progress)
    }
}

fn copied(progress: &Progress) -> u64 {
    progress.copied.load(Ordering::Relaxed)
}

#[tokio::test]
async fn copies_the_origin_once_and_keeps_its_times() {
    let bench = Bench::new().await;
    let photo = bench.origin.write("Photos/2026/a.jpg", "a");
    bench.origin.write("notes.txt", "notes");
    bench.origin.write(".nas-backup-123.tmp", "half");
    bench.origin.write(".nas-trash/old.jpg", "deleted");
    std::os::unix::fs::symlink("/etc/hostname", bench.origin.path().join("link")).expect("link");

    let (outcome, progress) = bench.run().await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 2);
    assert_eq!(bench.copy("Photos/2026/a.jpg").as_deref(), Some("a"));
    assert_eq!(bench.copy("notes.txt").as_deref(), Some("notes"));
    assert_eq!(bench.copy(".nas-backup-123.tmp"), None);
    assert_eq!(bench.copy(".nas-trash/old.jpg"), None);
    assert_eq!(bench.copy("link"), None);
    let original = fs::metadata(&photo)
        .expect("original")
        .modified()
        .expect("time");
    let copy = fs::metadata(bench.destination.path().join("Photos/2026/a.jpg"))
        .expect("copy")
        .modified()
        .expect("time");
    assert_eq!(original, copy);
    assert_eq!(
        bench.records().await,
        [
            (
                "".to_owned(),
                "notes.txt".to_owned(),
                "notes.txt".to_owned()
            ),
            (
                "Photos/2026".to_owned(),
                "a.jpg".to_owned(),
                "Photos/2026/a.jpg".to_owned()
            ),
        ]
    );

    let (outcome, progress) = bench.run().await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 0);
}

#[tokio::test]
async fn a_mirror_removes_only_the_copies_whose_original_is_gone() {
    let bench = Bench::new().await;
    bench.origin.write("keep.txt", "keep");
    bench.origin.write("old/gone.txt", "gone");
    bench.origin.write("filtered.log", "log");
    bench.destination.write("theirs.txt", "not the rule's");
    assert_eq!(bench.run().await.0, Ok(()));
    assert_eq!(bench.copy("filtered.log").as_deref(), Some("log"));

    fs::remove_dir_all(bench.origin.path().join("old")).expect("gone");
    std::thread::sleep(Duration::from_millis(20));
    bench.origin.write("keep.txt", "changed");
    let filters = compile(
        &[OriginFilter {
            id: 1,
            action: "exclude".to_owned(),
            file_type: "*".to_owned(),
            status: "name".to_owned(),
            operator: None,
            value: "*.log".to_owned(),
        }],
        &Clock {
            today: 0,
            yesterday: 0,
            last_week: 0,
            last_month: 0,
            this_month: 0,
        },
    )
    .expect("filters");
    let progress = Progress::default();
    let outcome = bench.sync(&filters, &progress).tree("").await;

    assert_eq!(outcome, Ok(()));
    assert_eq!(bench.copy("keep.txt").as_deref(), Some("changed"));
    assert_eq!(bench.copy("old/gone.txt"), None);
    assert!(
        !bench.destination.path().join("old").exists(),
        "an emptied folder goes"
    );
    assert_eq!(progress.removed.load(Ordering::Relaxed), 1);
    assert_eq!(bench.copy("filtered.log").as_deref(), Some("log"));
    assert_eq!(bench.copy("theirs.txt").as_deref(), Some("not the rule's"));
}

#[tokio::test]
async fn what_a_mirror_removes_or_replaces_goes_to_the_trash_of_the_disk() {
    let bench = Bench::new().await;
    bench.origin.write("a.txt", "first");
    bench.origin.write("b.txt", "b");
    assert_eq!(bench.run().await.0, Ok(()));
    std::thread::sleep(Duration::from_millis(20));
    bench.origin.write("a.txt", "second");
    fs::remove_file(bench.origin.path().join("b.txt")).expect("gone");

    let trash = Trash::new(bench.destination.path().to_path_buf());
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.trash = Some(&trash);
    assert_eq!(sync.tree("").await, Ok(()));
    assert_eq!(bench.copy("a.txt").as_deref(), Some("second"));
    assert_eq!(bench.copy("b.txt"), None);
    assert_eq!(bench.copy(".nas-trash/a.txt").as_deref(), Some("first"));
    assert_eq!(bench.copy(".nas-trash/b.txt").as_deref(), Some("b"));
}

#[tokio::test]
async fn an_automatic_run_stops_before_a_burst_of_removals() {
    let bench = Bench::new().await;
    for name in ["a.txt", "b.txt", "c.txt"] {
        bench.origin.write(name, name);
    }
    assert_eq!(bench.run().await.0, Ok(()));
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::remove_file(bench.origin.path().join(name)).expect("gone");
    }
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.removable = 2;
    let outcome = sync.tree("").await;
    assert!(matches!(outcome, Err(Stop::Failed(reason)) if reason.contains("more than 2 files")));
    assert_eq!(progress.removed.load(Ordering::Relaxed), 0);
    for name in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(bench.copy(name).as_deref(), Some(name));
    }
    assert_eq!(bench.run().await.0, Ok(()));
    assert_eq!(bench.copy("a.txt"), None);
}

#[tokio::test]
async fn an_identical_file_in_the_destination_is_taken_as_its_copy() {
    let bench = Bench::new().await;
    let original = bench.origin.write("a.txt", "same");
    let copy = bench.destination.write("a.txt", "same");
    let time = fs::metadata(&original)
        .expect("original")
        .modified()
        .expect("time");
    File::options()
        .write(true)
        .open(&copy)
        .expect("copy")
        .set_modified(time)
        .expect("time kept");
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.resolution = DuplicateResolution::Copy;
    assert_eq!(sync.tree("").await, Ok(()));
    assert_eq!(copied(&progress), 0);
    assert!(!bench.destination.path().join("a (1).txt").exists());
    assert_eq!(bench.records().await.len(), 1);
}

#[tokio::test]
async fn the_folders_under_one_are_read_through_the_index() {
    let bench = Bench::new().await;
    bench.origin.write("a/x.txt", "x");
    bench.origin.write("a/b/y.txt", "y");
    bench.origin.write("ab/z.txt", "z");
    assert_eq!(bench.run().await.0, Ok(()));
    let filters = Filters::default();
    let progress = Progress::default();
    let sync = bench.sync(&filters, &progress);
    let mut under_a = sync.scope().parents_under("a").await.expect("parents");
    under_a.sort();
    assert_eq!(under_a, ["a", "a/b"]);
    assert_eq!(
        sync.scope().parents_under("").await.expect("parents").len(),
        3
    );
}

#[tokio::test]
async fn copying_only_never_removes_and_resolves_the_files_in_the_way() {
    let bench = Bench::new().await;
    bench.origin.write("a.txt", "new a");
    bench.origin.write("b.txt", "new b");
    bench.origin.write("c.txt", "new c");
    bench.destination.write("a.txt", "their a");
    bench.destination.write("b.txt", "their b");
    bench.destination.write("c.txt", "their c");

    for (name, resolution) in [
        ("a.txt", DuplicateResolution::Overwrite),
        ("b.txt", DuplicateResolution::Ignore),
        ("c.txt", DuplicateResolution::Copy),
    ] {
        let filters = compile(
            &[OriginFilter {
                id: 1,
                action: "include".to_owned(),
                file_type: "*".to_owned(),
                status: "name".to_owned(),
                operator: None,
                value: name.to_owned(),
            }],
            &Clock {
                today: 0,
                yesterday: 0,
                last_week: 0,
                last_month: 0,
                this_month: 0,
            },
        )
        .expect("filters");
        let progress = Progress::default();
        let mut sync = bench.sync(&filters, &progress);
        sync.mirror = false;
        sync.resolution = resolution;
        assert_eq!(sync.tree("").await, Ok(()));
    }
    assert_eq!(bench.copy("a.txt").as_deref(), Some("new a"));
    assert_eq!(bench.copy("b.txt").as_deref(), Some("their b"));
    assert_eq!(bench.copy("c.txt").as_deref(), Some("their c"));
    assert_eq!(bench.copy("c (1).txt").as_deref(), Some("new c"));

    fs::remove_file(bench.origin.path().join("a.txt")).expect("gone");
    let (outcome, _) = bench.run_with(None, false).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(bench.copy("a.txt").as_deref(), Some("new a"));
}

#[tokio::test]
async fn renames_the_copies_and_follows_a_mirror_of_renamed_files() {
    let bench = Bench::new().await;
    bench.origin.write("docs/report.pdf", "r");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "bak".to_owned(),
        position: "suffix".to_owned(),
    };
    let (outcome, _) = bench.run_with(Some(&rename), true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(bench.copy("docs/report_bak.pdf").as_deref(), Some("r"));

    fs::remove_file(bench.origin.path().join("docs/report.pdf")).expect("gone");
    let (outcome, progress) = bench.run_with(Some(&rename), true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(progress.removed.load(Ordering::Relaxed), 1);
    assert_eq!(bench.copy("docs/report_bak.pdf"), None);
}

#[tokio::test]
async fn a_stopped_run_leaves_no_half_file() {
    let bench = Bench::new().await;
    bench.origin.write("a.txt", "a");
    bench.cancel.store(true, Ordering::Relaxed);
    let (outcome, progress) = bench.run().await;
    assert_eq!(outcome, Err(Stop::Interrupted));
    assert_eq!(copied(&progress), 0);
    assert_eq!(
        fs::read_dir(bench.destination.path())
            .expect("folder")
            .count(),
        0
    );

    let source = bench.origin.write("b.txt", "b");
    let target = bench.destination.path().join("b.txt");
    assert_eq!(
        copy_file(&source, &target, false, &bench.cancel, None),
        Err(Stop::Interrupted)
    );
    assert!(!target.exists());
    bench.cancel.store(false, Ordering::Relaxed);
    let missing = copy_file(
        &bench.origin.path().join("none"),
        &target,
        false,
        &bench.cancel,
        None,
    );
    assert!(matches!(missing, Err(Stop::Failed(reason)) if reason.contains("cannot be read")));
    assert_eq!(
        fs::read_dir(bench.destination.path())
            .expect("folder")
            .count(),
        0
    );
}

#[tokio::test]
async fn follows_the_changes_of_one_folder_and_the_folders_gone_under_it() {
    let bench = Bench::new().await;
    bench.origin.write("top.txt", "top");
    bench.origin.write("a/one.txt", "1");
    bench.origin.write("a/b/two.txt", "2");
    bench.origin.write("a/c/three.txt", "3");
    assert_eq!(bench.run().await.0, Ok(()));

    fs::remove_dir_all(bench.origin.path().join("a/b")).expect("gone");
    bench.origin.write("a/new.txt", "new");
    let filters = Filters::default();
    let progress = Progress::default();
    let sync = bench.sync(&filters, &progress);
    assert_eq!(sync.folder("a").await, Ok(()));
    assert_eq!(sync.folder("not/there").await, Ok(()));

    assert_eq!(bench.copy("a/new.txt").as_deref(), Some("new"));
    assert_eq!(bench.copy("a/b/two.txt"), None);
    assert_eq!(bench.copy("a/c/three.txt").as_deref(), Some("3"));
    assert_eq!(bench.copy("top.txt").as_deref(), Some("top"));
}

#[tokio::test]
async fn never_removes_what_is_under_a_folder_it_cannot_read() {
    let bench = Bench::new().await;
    bench.origin.write("locked/a.txt", "a");
    assert_eq!(bench.run().await.0, Ok(()));
    let locked = bench.origin.path().join("locked");
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("locked");
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocked");
        return;
    }
    let (outcome, progress) = bench.run().await;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocked");
    assert_eq!(outcome, Ok(()));
    assert_eq!(progress.errors().len(), 1);
    assert_eq!(bench.copy("locked/a.txt").as_deref(), Some("a"));
}

#[tokio::test]
async fn renames_in_place_once() {
    let bench = Bench::new().await;
    bench.origin.write("a.txt", "a");
    bench.origin.write("sub/b.txt", "b");
    bench.origin.write("bak_c.txt", "already");
    bench.origin.write("d.txt", "d");
    bench.origin.write("bak_d.txt", "taken");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "bak".to_owned(),
        position: "prefix".to_owned(),
    };
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.destination = bench.origin.path();
    sync.rename = Some(&rename);
    sync.resolution = DuplicateResolution::Copy;
    assert_eq!(sync.rename_in_place("", true).await, Ok(()));
    assert_eq!(sync.rename_in_place("", true).await, Ok(()));

    let mut names: Vec<String> = fs::read_dir(bench.origin.path())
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
    assert_eq!(
        names,
        [
            "bak_a.txt",
            "bak_c.txt",
            "bak_d (1).txt",
            "bak_d.txt",
            "sub"
        ]
    );
    assert!(bench.origin.path().join("sub/bak_b.txt").is_file());
    assert_eq!(progress.copied.load(Ordering::Relaxed), 3);

    let without = bench.sync(&filters, &progress);
    assert!(matches!(
        without.rename_in_place("", true).await,
        Err(Stop::Failed(_))
    ));
}

#[test]
fn names_free_copies() {
    let folder = Scratch::new("sync-names");
    folder.write("report.pdf", "1");
    folder.write("report (1).pdf", "2");
    assert_eq!(free_name(folder.path(), "report.pdf"), "report (2).pdf");
    std::os::unix::fs::symlink(
        folder.path().join("missing"),
        folder.path().join("report (2).pdf"),
    )
    .unwrap();
    assert_eq!(free_name(folder.path(), "report.pdf"), "report (3).pdf");
    assert_eq!(free_name(folder.path(), "README"), "README (1)");
}

#[test]
fn a_copy_that_differs_from_its_original_is_refused() {
    let folder = Scratch::new("sync-compare");
    let cancel = AtomicBool::new(false);
    let one = folder.write("one", "same");
    let two = folder.write("two", "same");
    let three = folder.write("three", "other");
    let four = folder.write("four", "same, longer");
    assert_eq!(same_bytes(&one, &two, &cancel), Ok(true));
    assert_eq!(same_bytes(&one, &three, &cancel), Ok(false));
    assert_eq!(same_bytes(&one, &four, &cancel), Ok(false));
    assert!(same_bytes(&one, &folder.path().join("none"), &cancel).is_err());
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(same_bytes(&one, &two, &cancel), Err(Stop::Interrupted));
}

#[tokio::test]
async fn encrypts_the_copies_and_remembers_their_originals() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine");
    let socket = engine.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("Photos/a.jpg", "a");
    bench.origin.write("notes.txt", "notes");
    bench.origin.write("ready.txt.gpg", "SEALED:ready");

    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 3);
    assert_eq!(bench.copy("Photos/a.jpg.gpg").as_deref(), Some("SEALED:a"));
    assert_eq!(bench.copy("Photos/a.jpg"), None);
    assert_eq!(
        fs::read_to_string(bench.origin.path().join("Photos/a.jpg")).expect("original"),
        "a"
    );
    assert_eq!(bench.copy("ready.txt.gpg").as_deref(), Some("SEALED:ready"));
    let records = bench.records().await;
    assert!(records.contains(&(
        "Photos".to_owned(),
        "a.jpg".to_owned(),
        "Photos/a.jpg.gpg".to_owned()
    )));
    assert!(records.contains(&(
        String::new(),
        "ready.txt.gpg".to_owned(),
        "ready.txt.gpg".to_owned()
    )));
    let jobs = seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|request| {
            request.starts_with("POST /api/cipher/jobs") && request.contains(r#""action":"copy""#)
        })
        .count();
    assert_eq!(jobs, 1);

    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        copied(&progress),
        0,
        "unchanged originals are not copied again"
    );

    std::thread::sleep(Duration::from_millis(20));
    bench.origin.write("Photos/a.jpg", "changed");
    fs::remove_file(bench.origin.path().join("notes.txt")).expect("removed");
    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 1);
    assert_eq!(
        bench.copy("Photos/a.jpg.gpg").as_deref(),
        Some("SEALED:changed")
    );
    assert_eq!(bench.copy("notes.txt.gpg"), None);
    assert_eq!(progress.removed.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn writes_nothing_readable_when_the_engine_does_not_encrypt() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-refused");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("refused.txt", "secret");
    bench.origin.write("kept.txt", "kept");

    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(bench.copy("refused.txt"), None);
    assert_eq!(bench.copy("kept.txt.gpg").as_deref(), Some("SEALED:kept"));
    assert!(progress.errors()[0].ends_with("refused.txt cannot be encrypted: io"));
    assert_eq!(bench.records().await.len(), 1);

    let down = Scratch::new("sync-engine-down");
    let socket = down.path().join("launcher.sock");
    fake_engine(
        &socket,
        Engine {
            active: true,
            refuse_jobs: true,
            ..Engine::ACTIVE
        },
    );
    bench.origin.write("new.txt", "new");
    let (outcome, _) = bench.sealed(&socket, true).await;
    assert_eq!(
        outcome,
        Err(Stop::Failed(
            "the copies were not encrypted: not_active".to_owned()
        ))
    );
    assert_eq!(bench.copy("new.txt"), None);
    assert_eq!(bench.copy("new.txt.gpg"), None);
    assert_eq!(bench.copy("refused.txt"), None);
}

#[tokio::test]
async fn a_copy_beside_an_encrypted_file_takes_a_name_free_in_both_forms() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-names");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("a.txt", "new");
    bench.destination.write("a.txt.gpg", "SEALED:someone else");
    let filters = Filters::default();
    let progress = Progress::default();
    let launcher = Launcher::new(Some(socket));
    let sealer = Sealer::new(&launcher, Lock::Default);
    let mut sync = bench.sync(&filters, &progress);
    sync.mirror = false;
    sync.resolution = DuplicateResolution::Copy;
    sync.seal = Some(&sealer);
    assert_eq!(sync.run_parts(false, None).await, Ok(()));
    assert_eq!(
        bench.copy("a.txt.gpg").as_deref(),
        Some("SEALED:someone else")
    );
    assert_eq!(bench.copy("a (1).txt.gpg").as_deref(), Some("SEALED:new"));

    sync.resolution = DuplicateResolution::Ignore;
    bench.origin.write("b.txt", "b");
    bench.destination.write("b.txt.gpg", "SEALED:other");
    assert_eq!(sync.run_parts(false, None).await, Ok(()));
    assert_eq!(bench.copy("b.txt.gpg").as_deref(), Some("SEALED:other"));
    assert_eq!(bench.copy("b.txt"), None);
}

fn leftovers(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .expect("folder")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(TEMPORARY))
        .collect()
}

#[tokio::test]
async fn an_encrypted_copy_stays_until_its_update_is_encrypted() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-update");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("a.txt", "one");
    assert_eq!(bench.sealed(&socket, true).await.0, Ok(()));
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:one"));

    std::thread::sleep(Duration::from_millis(20));
    bench.origin.write("a.txt", "two");
    let down = Scratch::new("sync-engine-update-down");
    let refusing = down.path().join("launcher.sock");
    fake_engine(
        &refusing,
        Engine {
            active: true,
            refuse_jobs: true,
            ..Engine::ACTIVE
        },
    );
    assert!(bench.sealed(&refusing, true).await.0.is_err());
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:one"));
    assert_eq!(bench.copy("a.txt"), None);
    assert!(leftovers(bench.destination.path()).is_empty());

    let launcher = Launcher::new(Some(socket));
    let sealer = Sealer::new(&launcher, Lock::Default);
    let trash = Trash::new(bench.destination.path().to_path_buf());
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.seal = Some(&sealer);
    sync.trash = Some(&trash);
    assert_eq!(sync.run_parts(false, None).await, Ok(()));
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:two"));
    assert_eq!(
        bench.copy(".nas-trash/a.txt.gpg").as_deref(),
        Some("SEALED:one")
    );
    assert!(leftovers(bench.destination.path()).is_empty());
}

#[tokio::test]
async fn turning_encryption_on_encrypts_the_copies_made_in_clear() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-turned-on");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("a.txt", "a");
    assert_eq!(bench.run().await.0, Ok(()));
    assert_eq!(bench.copy("a.txt").as_deref(), Some("a"));

    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 1);
    assert_eq!(bench.copy("a.txt"), None);
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:a"));
    assert_eq!(
        bench.records().await,
        vec![(String::new(), "a.txt".to_owned(), "a.txt.gpg".to_owned())]
    );
}

#[tokio::test]
async fn a_stop_before_the_engine_keeps_the_previous_copy() {
    let bench = Bench::new().await;
    bench.origin.write("a.txt", "a");
    bench.destination.write("a.txt.gpg", "SEALED:before");
    let launcher = Launcher::new(None);
    let sealer = Sealer::new(&launcher, Lock::Default);
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.seal = Some(&sealer);
    assert_eq!(sync.tree("").await, Ok(()));
    assert_eq!(bench.copy("a.txt"), None);
    bench.cancel.store(true, Ordering::Relaxed);
    assert_eq!(sync.flush().await, Ok(()));
    assert_eq!(bench.copy("a.txt"), None);
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:before"));
    assert!(leftovers(bench.destination.path()).is_empty());
    assert!(bench.records().await.is_empty());
}

#[tokio::test]
async fn a_new_key_writes_the_copies_again_in_place() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-new-key");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("a.txt", "a");
    bench.origin.write("ready.txt.gpg", "SEALED:ready");
    assert_eq!(bench.sealed(&socket, true).await.0, Ok(()));
    let keys = || async {
        sqlx::query_scalar::<_, Option<String>>("SELECT sealed_with FROM rule_files ORDER BY name")
            .fetch_all(&bench.db)
            .await
            .expect("keys")
    };
    assert_eq!(keys().await, vec![Some("default".to_owned()); 2]);

    let launcher = Launcher::new(Some(socket));
    let sealer = Sealer::new(&launcher, Lock::Rule("bkey".to_owned()));
    let trash = Trash::new(bench.destination.path().to_path_buf());
    let filters = Filters::default();
    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.mirror = false;
    sync.resolution = DuplicateResolution::Ignore;
    sync.seal = Some(&sealer);
    sync.trash = Some(&trash);
    assert_eq!(sync.run_parts(false, None).await, Ok(()));
    assert_eq!(copied(&progress), 2);
    assert_eq!(keys().await, vec![Some("bkey".to_owned()); 2]);
    assert_eq!(bench.copy("a.txt.gpg").as_deref(), Some("SEALED:a"));
    assert_eq!(
        bench.copy(".nas-trash/a.txt.gpg").as_deref(),
        Some("SEALED:a")
    );
    assert_eq!(bench.copy("a (1).txt.gpg"), None);
    assert_eq!(bench.copy("ready.txt.gpg").as_deref(), Some("SEALED:ready"));
    assert!(leftovers(bench.destination.path()).is_empty());

    let progress = Progress::default();
    let mut sync = bench.sync(&filters, &progress);
    sync.seal = Some(&sealer);
    assert_eq!(sync.run_parts(false, None).await, Ok(()));
    assert_eq!(copied(&progress), 0, "copies made with the key stay");
}

#[tokio::test]
async fn an_original_encrypted_under_a_plain_name_is_copied_once() {
    let bench = Bench::new().await;
    let engine = Scratch::new("sync-engine-plain-name");
    let socket = engine.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    bench.origin.write("secret.asc", "SEALED:secret");

    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 1);
    assert_eq!(bench.copy("secret.asc").as_deref(), Some("SEALED:secret"));
    assert_eq!(bench.copy("secret.asc.gpg"), None);
    assert_eq!(
        bench.records().await,
        vec![(
            String::new(),
            "secret.asc".to_owned(),
            "secret.asc".to_owned()
        )]
    );
    let (outcome, progress) = bench.sealed(&socket, true).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(copied(&progress), 0);
}

fn each_file(password: &str) -> ArchiveConfiguration {
    ArchiveConfiguration {
        archive_name: String::new(),
        password: password.to_owned(),
        encrypt_file_info: false,
        verify_archive: true,
        scope: ArchiveScope::Files,
        max_part_mb: None,
    }
}

/// Runs a rule that archives each file and returns how many it wrote.
async fn pack(
    bench: &Bench,
    links: &Scratch,
    seven_zip: &str,
    password: &str,
    rename: Option<&BatchRenameConfiguration>,
    resolution: DuplicateResolution,
) -> (Result<(), Stop>, Progress) {
    let options = each_file(password);
    let packer = Packer {
        seven_zip,
        links: links.path(),
        options: &options,
        cancel: &bench.cancel,
    };
    let filters = Filters::default();
    let progress = Progress::default();
    let outcome = {
        let mut sync = bench.sync(&filters, &progress);
        sync.pack = Some(&packer);
        sync.rename = rename;
        sync.resolution = resolution;
        sync.run_parts(false, None).await
    };
    (outcome, progress)
}

/// The content of the only file of an archive, `None` when the password does not open it.
fn unpacked(bench: &Bench, archive: &str, password: &str, name: &str) -> Option<String> {
    let output = std::process::Command::new("7z")
        .args(["x", "-so", "-spd"])
        .arg(format!("-p{password}"))
        .arg("--")
        .arg(bench.destination.path().join(archive))
        .arg(name)
        .output()
        .expect("7z");
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn has_seven_zip() -> bool {
    std::process::Command::new("7z")
        .arg("i")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[tokio::test]
async fn archives_each_file_once_and_again_when_it_or_the_password_changes() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new().await;
    let links = Scratch::new("sync-links");
    bench.origin.write("Photos/a.jpg", "a");
    bench.origin.write("-odd *name?.txt", "odd");
    bench.origin.write("ready.7z", "not encrypted");
    bench
        .destination
        .write("Photos/a.jpg", "a readable copy of someone else");

    let (outcome, progress) = pack(
        &bench,
        &links,
        "7z",
        "one",
        None,
        DuplicateResolution::Overwrite,
    )
    .await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(progress.errors(), Vec::<String>::new());
    assert_eq!(copied(&progress), 3);
    let open =
        |archive: &str, password: &str, name: &str| unpacked(&bench, archive, password, name);
    assert_eq!(
        open("Photos/a.jpg.7z", "one", "a.jpg").as_deref(),
        Some("a")
    );
    assert_eq!(open("Photos/a.jpg.7z", "two", "a.jpg"), None);
    assert_eq!(
        open("-odd *name?.txt.7z", "one", "-odd *name?.txt").as_deref(),
        Some("odd")
    );
    assert_eq!(
        open("ready.7z.7z", "one", "ready.7z").as_deref(),
        Some("not encrypted")
    );
    assert_eq!(
        bench.copy("Photos/a.jpg").as_deref(),
        Some("a readable copy of someone else")
    );

    let (_, again) = pack(
        &bench,
        &links,
        "7z",
        "one",
        None,
        DuplicateResolution::Overwrite,
    )
    .await;
    assert_eq!(copied(&again), 0);

    sqlx::query("UPDATE rule_files SET sealed_with = NULL")
        .execute(&bench.db)
        .await
        .expect("renewed");
    let (_, renewed) = pack(
        &bench,
        &links,
        "7z",
        "two",
        None,
        DuplicateResolution::Overwrite,
    )
    .await;
    assert_eq!(copied(&renewed), 3);
    assert_eq!(
        open("Photos/a.jpg.7z", "two", "a.jpg").as_deref(),
        Some("a")
    );

    fs::remove_file(bench.origin.path().join("ready.7z")).expect("gone");
    let (outcome, _) = pack(
        &bench,
        &links,
        "7z",
        "two",
        None,
        DuplicateResolution::Overwrite,
    )
    .await;
    assert_eq!(outcome, Ok(()));
    assert!(!bench.destination.path().join("ready.7z.7z").exists());
}

#[tokio::test]
async fn an_archive_of_a_file_takes_the_new_name_and_never_replaces_another_by_itself() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new().await;
    let links = Scratch::new("sync-links");
    bench.origin.write("a.txt", "a");
    bench.destination.write("bak_a.txt.7z", "someone else");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "bak".to_owned(),
        position: "prefix".to_owned(),
    };

    let (_, left) = pack(
        &bench,
        &links,
        "7z",
        "one",
        Some(&rename),
        DuplicateResolution::Ignore,
    )
    .await;
    assert_eq!(copied(&left), 0);

    let (outcome, _) = pack(
        &bench,
        &links,
        "7z",
        "one",
        Some(&rename),
        DuplicateResolution::Copy,
    )
    .await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(bench.copy("bak_a.txt.7z").as_deref(), Some("someone else"));
    assert_eq!(
        unpacked(&bench, "bak_a (1).txt.7z", "one", "bak_a.txt").as_deref(),
        Some("a")
    );
}

#[tokio::test]
async fn an_archive_that_fails_leaves_the_previous_one_and_no_temporary_file() {
    let bench = Bench::new().await;
    let links = Scratch::new("sync-links");
    bench.origin.write("a.txt", "a");
    bench.destination.write("a.txt.7z", "previous");
    let failing = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/unit/fixtures/failing-7z"
    );
    let (outcome, progress) = pack(
        &bench,
        &links,
        failing,
        "one",
        None,
        DuplicateResolution::Overwrite,
    )
    .await;
    assert_eq!(outcome, Ok(()));
    assert!(progress.errors()[0].contains("disk full"));
    assert_eq!(bench.copy("a.txt.7z").as_deref(), Some("previous"));
    assert_eq!(
        fs::read_dir(bench.destination.path())
            .expect("folder")
            .count(),
        1
    );
    assert_eq!(bench.records().await, Vec::new());
}

#[tokio::test]
async fn divides_the_archive_of_a_large_file_and_removes_every_piece() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new().await;
    let links = Scratch::new("sync-links");
    let mut seed = 1_u64;
    let noise: Vec<u8> = (0..2_500_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect();
    fs::create_dir_all(bench.origin.path().join("Video")).expect("folder");
    fs::write(bench.origin.path().join("Video/a.mkv"), noise).expect("video");
    let options = ArchiveConfiguration {
        max_part_mb: Some(1),
        ..each_file("one")
    };
    let packer = Packer {
        seven_zip: "7z",
        links: links.path(),
        options: &options,
        cancel: &bench.cancel,
    };
    let filters = Filters::default();
    let run = || async {
        let progress = Progress::default();
        let mut sync = bench.sync(&filters, &progress);
        sync.pack = Some(&packer);
        assert_eq!(sync.run_parts(false, None).await, Ok(()));
        copied(&progress)
    };
    assert_eq!(run().await, 1);
    let piece = |number: usize| {
        bench
            .destination
            .path()
            .join(format!("Video/a.mkv.7z.00{number}"))
    };
    assert!(piece(1).is_file() && piece(2).is_file() && piece(3).is_file());
    assert_eq!(run().await, 0);

    fs::remove_file(bench.origin.path().join("Video/a.mkv")).expect("gone");
    run().await;
    assert!(!piece(1).exists() && !piece(2).exists() && !piece(3).exists());
}

#[tokio::test]
async fn archives_each_file_beside_its_original_without_archiving_the_archives() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new().await;
    let links = Scratch::new("sync-links");
    bench.origin.write("sub/a.txt", "a");
    let options = each_file("one");
    let packer = Packer {
        seven_zip: "7z",
        links: links.path(),
        options: &options,
        cancel: &bench.cancel,
    };
    let filters = Filters::default();
    for expected in [1, 0] {
        let progress = Progress::default();
        let mut sync = bench.sync(&filters, &progress);
        sync.destination = bench.origin.path();
        sync.mirror = false;
        sync.pack = Some(&packer);
        assert_eq!(sync.run_parts(true, None).await, Ok(()));
        assert_eq!(copied(&progress), expected);
    }
    let sub = bench.origin.path().join("sub");
    assert!(sub.join("a.txt").is_file());
    assert!(sub.join("a.txt.7z").is_file());
    assert!(!sub.join("a.txt.7z.7z").exists());
}

#[tokio::test]
async fn renames_the_dated_photos_in_place_and_counts_the_others() {
    let bench = Bench::new().await;
    fs::write(
        bench.origin.path().join("a.jpg"),
        crate::files::exif::tests::photo(),
    )
    .expect("photo");
    bench.origin.write("b.jpg", "no dates");
    let rename = BatchRenameConfiguration {
        filename: "x".to_owned(),
        separator: "_".to_owned(),
        prefix: "{date}".to_owned(),
        position: "prefix".to_owned(),
    };
    let filters = Filters::default();
    for expected in [1, 0] {
        let progress = Progress::default();
        let mut sync = bench.sync(&filters, &progress);
        sync.destination = bench.origin.path();
        sync.rename = Some(&rename);
        assert_eq!(sync.run_parts(true, None).await, Ok(()));
        assert_eq!(copied(&progress), expected);
        assert_eq!(progress.undated_count(), 1);
    }
    assert!(bench.origin.path().join("2025-12-27_a.jpg").is_file());
    assert!(bench.origin.path().join("b.jpg").is_file());
}
