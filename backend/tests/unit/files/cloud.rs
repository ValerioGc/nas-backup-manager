//! The runs go through the runner, which prepares the copy as in production.

use super::*;
use crate::{
    rules::{
        self, tests::cloud_rule, BackupRule, CryptConfiguration, FileOperation,
        FileOperationConfigurations, OriginFilter, SyncMode,
    },
    runs::runner::{now_ms, Runner, TRY_AGAIN},
    test_support::{fake_launcher, state_with, Engine, FakeCloud, Scratch},
    AppState,
};
use axum::{
    extract::{Path as UrlPath, State},
    Json,
};
use std::sync::Arc;

struct Bench {
    disks: Scratch,
    state: AppState,
    cloud: Arc<Mutex<FakeCloud>>,
    seen: Arc<Mutex<Vec<String>>>,
}

fn encrypting(rule: BackupRule) -> BackupRule {
    BackupRule {
        operations: vec![FileOperation::Encrypt],
        operation_configurations: FileOperationConfigurations {
            encrypt: Some(CryptConfiguration {
                lock: "default".to_owned(),
                key: None,
                password: String::new(),
                forget: String::new(),
            }),
            ..FileOperationConfigurations::default()
        },
        ..rule
    }
}

impl Bench {
    /// A NAS with some photos and the rule `rule`, which copies them to `Backup/photos`.
    async fn new(shape: impl Fn(BackupRule) -> BackupRule) -> Self {
        let disks = Scratch::new("cloud");
        let (seen, cloud) = fake_launcher(&disks.path().join("launcher.sock"), Engine::ACTIVE);
        disks.write("Photos/a.jpg", "a");
        disks.write("Photos/2026/estate è/b & c.jpg", "bb");
        let socket = Some(disks.path().join("launcher.sock"));
        let state = state_with(disks.path(), socket).await;
        let rule = shape(cloud_rule("rule", "Backup/photos"));
        let _ = rules::create_rule(State(state.clone()), Json(rule))
            .await
            .expect("created");
        Self {
            disks,
            state,
            cloud,
            seen,
        }
    }

    fn cloud(&self) -> MutexGuard<'_, FakeCloud> {
        self.cloud.lock().expect("cloud")
    }

    /// Runs the rule and gives its outcome with the uploads it made.
    async fn run(&self, by_hand: bool) -> (String, usize) {
        let before = self.cloud().uploads;
        Runner::start(&self.state.runner, "rule", None, by_hand)
            .await
            .expect("started")
            .await
            .expect("ended");
        let uploads = self.cloud().uploads - before;
        let views = rules::list_rules(State(self.state.clone()))
            .await
            .expect("listed")
            .0;
        let last = views[0].last_run.clone().expect("a last run");
        (last.message.unwrap_or(last.status), uploads)
    }

    /// Makes the last comparison with the cloud disk too old to be trusted.
    async fn check_again(&self) {
        sqlx::query("UPDATE backup_rules SET cloud_checked_at = 0")
            .execute(self.state.runner.database())
            .await
            .expect("saved");
    }

    fn forget(&self, relative: &str) {
        std::fs::remove_file(self.disks.path().join(relative)).expect("removed");
    }

    /// What the runs left on the NAS for the engine.
    fn leftovers(&self) -> usize {
        std::fs::read_dir(self.disks.path())
            .expect("disk")
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".nas-backup-")
            })
            .count()
    }
}

const ALL: [&str; 6] = [
    "Backup/",
    "Backup/photos/",
    "Backup/photos/2026/",
    "Backup/photos/2026/estate è/",
    "Backup/photos/2026/estate è/b & c.jpg",
    "Backup/photos/a.jpg",
];

#[tokio::test]
async fn uploads_what_is_new_and_follows_what_changes() {
    let bench = Bench::new(|rule| rule).await;
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 2));
    assert_eq!(bench.cloud().paths(), ALL);
    let inside = "Backup/photos/2026/estate è/b & c.jpg";
    assert_eq!(bench.cloud().content(inside).as_deref(), Some("bb"));
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 0));

    let id = bench.cloud().files.last().expect("file").id.clone();
    bench.disks.write("Photos/a.jpg", "changed");
    bench
        .disks
        .write("Photos/2026/estate è/b & c.jpg", "changed too");
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 2));
    assert_eq!(bench.cloud().paths(), ALL);
    assert_eq!(
        bench.cloud().content(inside).as_deref(),
        Some("changed too")
    );
    assert!(bench.cloud().files.iter().any(|file| file.id == id));

    std::fs::remove_dir_all(bench.disks.path().join("Photos/2026")).expect("gone");
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 0));
    assert_eq!(
        bench.cloud().paths(),
        ["Backup/", "Backup/photos/", "Backup/photos/a.jpg"]
    );
}

#[tokio::test]
async fn a_rule_that_only_copies_removes_nothing_and_takes_what_the_filters_admit() {
    let bench = Bench::new(|rule| BackupRule {
        sync_mode: SyncMode::Copy,
        filters: vec![OriginFilter {
            id: 1,
            action: "exclude".to_owned(),
            file_type: ".tmp".to_owned(),
            status: "name".to_owned(),
            operator: None,
            value: "*".to_owned(),
        }],
        ..rule
    })
    .await;
    bench.disks.write("Photos/skip.tmp", "x");
    bench.run(false).await;
    bench.forget("Photos/a.jpg");
    assert_eq!(bench.run(false).await.1, 0);
    assert_eq!(bench.cloud().paths(), ALL);
}

#[tokio::test]
async fn what_leaves_the_nas_is_encrypted_and_nothing_stays_behind() {
    let bench = Bench::new(encrypting).await;
    bench.disks.write("Photos/locked.pgp", "SEALED:already");
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 4));
    let paths = bench.cloud().paths();
    assert_eq!(
        paths[4..],
        [
            "Backup/photos/2026/estate è/b & c.jpg.gpg",
            "Backup/photos/a.jpg.gpg",
            "Backup/photos/locked.pgp",
            "Backup/photos/nas-backup-key.asc",
        ]
    );
    for path in &paths[4..7] {
        let content = bench.cloud().content(path).expect("content");
        assert!(content.starts_with("SEALED:"), "{path} {content}");
    }
    assert_eq!(bench.leftovers(), 0);
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 0));

    bench.disks.write("Photos/refused.jpg", "x");
    let (message, uploads) = bench.run(false).await;
    assert!(message.contains("refused.jpg cannot be encrypted"));
    assert_eq!((uploads, bench.leftovers()), (0, 0));
}

#[tokio::test]
async fn copies_without_a_record_are_recognized_instead_of_uploaded_again() {
    for shape in [|rule| rule, encrypting] {
        let bench = Bench::new(shape).await;
        bench.run(false).await;
        let paths = bench.cloud().paths();
        sqlx::query("DELETE FROM rule_files")
            .execute(&bench.state.database)
            .await
            .expect("forgotten");
        bench.disks.write("Photos/a.jpg", "changed since");
        assert_eq!(bench.run(false).await, ("ok".to_owned(), 1));
        assert_eq!(bench.cloud().paths(), paths);
    }
}

#[tokio::test]
async fn a_copy_removed_from_the_cloud_comes_back() {
    let bench = Bench::new(|rule| rule).await;
    bench.run(false).await;
    let id = |name: &str| {
        let cloud = bench.cloud();
        let file = cloud.files.iter().find(|file| file.name == name);
        file.expect("file").id.clone()
    };
    let file = id("a.jpg");
    bench.cloud().remove(&file);
    assert_eq!(bench.run(false).await.1, 0);
    assert_eq!(bench.run(true).await, ("ok".to_owned(), 1));
    assert_eq!(bench.cloud().paths(), ALL);

    // Once a day an automatic run compares every folder as well.
    let file = id("a.jpg");
    bench.cloud().remove(&file);
    assert_eq!(bench.run(false).await.1, 0);
    bench.check_again().await;
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 1));
    assert_eq!(bench.run(false).await.1, 0);
    assert_eq!(bench.cloud().paths(), ALL);

    // The whole folder is noticed by an automatic run too.
    let folder = id("photos");
    bench.cloud().remove(&folder);
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 2));
    assert_eq!(bench.cloud().paths(), ALL);
}

#[tokio::test]
async fn two_originals_never_share_a_copy() {
    let bench = Bench::new(encrypting).await;
    bench.disks.write("Photos/a.jpg.gpg", "SEALED:other");
    for _ in 0..2 {
        assert_eq!(bench.run(false).await.0, "ok");
        let cloud = bench.cloud();
        let copies = ["Backup/photos/a.jpg.gpg", "Backup/photos/a.jpg (1).gpg"];
        let contents: HashSet<_> = copies.iter().map(|path| cloud.content(path)).collect();
        assert_eq!(contents.len(), 2, "{:?}", cloud.paths());
        assert!(!contents.contains(&None), "{:?}", cloud.paths());
        assert!(contents.contains(&Some("SEALED:other".to_owned())));
    }
}

#[tokio::test]
async fn a_missing_connection_is_tried_again_and_one_bad_file_is_not() {
    let bench = Bench::new(|rule| rule).await;
    bench.cloud().refusals = vec!["cloud_offline"];
    let (message, uploads) = bench.run(false).await;
    assert_eq!(
        (message.as_str(), uploads),
        ("the cloud service cannot be reached", 0)
    );
    let next = bench.state.runner.next_run("rule").expect("next");
    assert!(next <= now_ms() + TRY_AGAIN.as_millis() as i64);
    let shown = |seen: &[String]| seen.iter().any(|line| line.starts_with("POST /api/tasks"));
    assert!(!shown(&bench.seen.lock().expect("seen")));

    // Room asked twice, the two folders of the rule, the listing, then the upload.
    bench.cloud().refusals = vec!["", "", "", "", "", "cloud_incomplete"];
    let (message, uploads) = bench.run(false).await;
    assert!(message.contains("a.jpg was not uploaded"), "{message}");
    assert_eq!(uploads, 1);
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 1));

    bench.cloud().refusals = vec!["cloud_unauthorized"; 4];
    let (message, _) = bench.run(false).await;
    assert!(message.contains("connected again"), "{message}");
}

#[tokio::test]
async fn a_full_account_stops_the_run_before_the_upload() {
    let bench = Bench::new(|rule| rule).await;
    bench.cloud().total = Some(2);
    bench.disks.write("Photos/2026/estate è/b & c.jpg", "three");
    let (message, uploads) = bench.run(false).await;
    assert_eq!((message.as_str(), uploads), ("the cloud disk is full", 1));
}

#[tokio::test]
async fn an_automatic_run_stops_before_a_burst_of_removals() {
    let bench = Bench::new(|rule| rule).await;
    for index in 0..101 {
        bench.disks.write(&format!("Photos/many/{index}"), "");
    }
    bench.run(false).await;
    std::fs::remove_dir_all(bench.disks.path().join("Photos/many")).expect("gone");
    let (message, _) = bench.run(false).await;
    assert!(message.contains("nothing more was removed"), "{message}");
    assert_eq!(bench.cloud().paths().len(), ALL.len() + 102);
    assert_eq!(bench.run(true).await.0, "ok");
    assert_eq!(bench.cloud().paths(), ALL);
}

#[tokio::test]
async fn a_new_folder_starts_the_copies_over() {
    let bench = Bench::new(|rule| rule).await;
    bench.run(false).await;
    let moved = cloud_rule("rule", "Elsewhere");
    let _ = rules::update_rule(
        State(bench.state.clone()),
        UrlPath("rule".to_owned()),
        Json(moved),
    )
    .await
    .expect("moved");
    assert_eq!(bench.run(false).await, ("ok".to_owned(), 2));
    assert_eq!(
        bench.cloud().content("Elsewhere/a.jpg").as_deref(),
        Some("a")
    );
    assert_eq!(
        bench.cloud().content("Backup/photos/a.jpg").as_deref(),
        Some("a")
    );
}

#[tokio::test]
async fn a_rule_without_a_schedule_follows_the_changes_and_waits_for_the_connection() {
    let bench = Bench::new(|rule| BackupRule {
        schedule: None,
        ..rule
    })
    .await;
    bench.cloud().refusals = vec!["cloud_offline"];
    let watcher = tokio::spawn(crate::runs::watcher::run(Arc::clone(&bench.state.runner)));
    let arrives = |path: &'static str| {
        let cloud = Arc::clone(&bench.cloud);
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
            while cloud.lock().expect("cloud").content(path).is_none() {
                assert!(tokio::time::Instant::now() < deadline, "{path} never came");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    };
    arrives("Backup/photos/a.jpg").await;
    while bench.state.runner.is_running("rule") {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    bench.disks.write("Photos/new.jpg", "new");
    arrives("Backup/photos/new.jpg").await;

    // Without any change, a copy removed from the cloud disk still comes back.
    while bench.state.runner.is_running("rule") {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let removed = {
        let cloud = bench.cloud();
        let file = cloud.files.iter().find(|file| file.name == "a.jpg");
        file.expect("file").id.clone()
    };
    bench.cloud().remove(&removed);
    bench.check_again().await;
    arrives("Backup/photos/a.jpg").await;
    watcher.abort();
}
