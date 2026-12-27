use super::*;
use crate::{
    files::{
        archive::links_of,
        walk::{list, Progress},
    },
    rules::{filters::Filters, ArchiveConfiguration, ArchiveScope, DuplicateResolution},
    test_support::{database, Scratch},
};
use std::sync::{atomic::AtomicBool, Arc};

const KB: u64 = 1000;

fn item(name: &str, size: u64) -> Item {
    Item {
        folder: String::new(),
        name: name.to_owned(),
        size,
        modified: 1,
    }
}

fn recorded(parts: &[(&str, &[(&str, i64)])]) -> BTreeMap<String, Vec<Recorded>> {
    parts
        .iter()
        .map(|(part, files)| {
            let files = files
                .iter()
                .map(|(path, size)| Recorded {
                    path: (*path).to_owned(),
                    size: *size,
                    modified: 1,
                })
                .collect();
            ((*part).to_owned(), files)
        })
        .collect()
}

/// The parts as `name: files`, with a star on the ones to write.
fn shared(items: &[Item], before: &BTreeMap<String, Vec<Recorded>>, taken: &[&str]) -> Vec<String> {
    share(
        items,
        before,
        100 * KB,
        |number| format!("p{number}"),
        |name| taken.contains(&name),
    )
    .into_iter()
    .map(|(name, part)| {
        let mut files: Vec<&str> = part.items.iter().map(|i| items[*i].name.as_str()).collect();
        files.sort_unstable();
        let star = if part.changed { "*" } else { "" };
        format!("{name}{star}: {}", files.join(" "))
    })
    .collect()
}

#[test]
fn fills_the_parts_and_leaves_alone_a_number_already_used_by_others() {
    let items = [item("a", 60 * KB), item("b", 60 * KB), item("c", 30 * KB)];
    assert_eq!(shared(&items, &recorded(&[]), &[]), ["p1*: a c", "p2*: b"]);
    assert_eq!(
        shared(&items, &recorded(&[]), &["p1"]),
        ["p2*: a c", "p3*: b"]
    );
    let large = [item("large", 500 * KB), item("a", 10 * KB)];
    assert_eq!(
        shared(&large, &recorded(&[]), &[]),
        ["p1*: large", "p2*: a"]
    );
}

#[test]
fn touches_only_the_parts_of_the_changed_files() {
    let before = recorded(&[
        ("p1", &[("a", 60_000), ("b", 30_000)]),
        ("p2", &[("c", 90_000)]),
        ("p3", &[("d", 50_000)]),
    ]);
    let (a, b, c, d) = (
        item("a", 60 * KB),
        item("b", 30 * KB),
        item("c", 90 * KB),
        item("d", 50 * KB),
    );
    let all = [a.clone(), b.clone(), c.clone(), d.clone()];
    assert_eq!(shared(&all, &before, &[]), ["p1: a b", "p2: c", "p3: d"]);

    let added = [
        a.clone(),
        b.clone(),
        c.clone(),
        d.clone(),
        item("e", 20 * KB),
    ];
    assert_eq!(
        shared(&added, &before, &[]),
        ["p1: a b", "p2: c", "p3*: d e"]
    );

    let removed = [a.clone(), c.clone(), d.clone()];
    assert_eq!(shared(&removed, &before, &[]), ["p1*: a", "p2: c", "p3: d"]);

    // A file that no longer fits moves, and both parts are written.
    let grown = [a, item("b", 45 * KB), c, d];
    assert_eq!(
        shared(&grown, &before, &[]),
        ["p1*: a", "p2: c", "p3*: b d"]
    );
}

#[test]
fn shares_again_the_files_of_the_parts_to_renew() {
    let before = recorded(&[
        ("p1", &[("a", STALE)]),
        ("p2", &[("b", STALE)]),
        ("p3", &[("c", 90_000)]),
    ]);
    let items = [item("a", 10 * KB), item("b", 10 * KB), item("c", 90 * KB)];
    assert_eq!(
        shared(&items, &before, &["p1", "p2", "p3"]),
        ["p1*: a b", "p3: c"]
    );
}

struct Bench {
    origin: Scratch,
    destination: Scratch,
    work: Scratch,
    db: SqlitePool,
    options: ArchiveConfiguration,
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
            origin: Scratch::new("parts-origin"),
            destination: Scratch::new("parts-destination"),
            work: Scratch::new("parts-work"),
            db,
            options: ArchiveConfiguration {
                archive_name: "photos".to_owned(),
                password: "one".to_owned(),
                encrypt_file_info: true,
                verify_archive: true,
                scope: ArchiveScope::Folder,
                max_part_mb: None,
            },
        }
    }

    /// Runs with parts of 100 KB and returns how many files it wrote.
    async fn run(&self, seven_zip: &str) -> Result<(bool, u64), Stop> {
        let (filters, progress) = (Filters::default(), Progress::default());
        let links = links_of(self.work.path(), "rule");
        let cancel = Arc::new(AtomicBool::new(false));
        let archive = Archive {
            seven_zip,
            origin: self.origin.path(),
            destination: self.destination.path(),
            links: &links,
            filters: &filters,
            rename: None,
            options: &self.options,
            mirror: true,
            resolution: DuplicateResolution::Overwrite,
            verify: false,
            previous: None,
            fingerprint: None,
            stamp: "20261010-1830",
            cancel: &cancel,
            progress: &progress,
        };
        let changed = archive
            .run_in_parts(&self.db, "rule", 100 * KB, None)
            .await?;
        Ok((changed, progress.copied.load(Ordering::Relaxed)))
    }

    /// Writes bytes 7z cannot compress.
    fn noise(&self, name: &str, kilobytes: u64) {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64 ^ name.len() as u64;
        let content: Vec<u8> = (0..kilobytes * KB)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        std::fs::write(self.origin.path().join(name), content).expect("noise");
    }

    fn files(&self) -> Vec<String> {
        list(self.destination.path())
            .expect("destination")
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    }

    fn holds(&self, archive: &str) -> Option<Vec<String>> {
        let output = std::process::Command::new("7z")
            .args(["l", "-ba", "-slt"])
            .arg(format!("-p{}", self.options.password))
            .arg(self.destination.path().join(archive))
            .output()
            .expect("7z");
        output.status.success().then(|| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.strip_prefix("Path = "))
                .map(str::to_owned)
                .collect()
        })
    }
}

fn has_seven_zip() -> bool {
    std::process::Command::new("7z")
        .arg("i")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[tokio::test]
async fn each_part_opens_by_itself_and_only_the_changed_ones_are_written() {
    if !has_seven_zip() {
        return;
    }
    let mut bench = Bench::new().await;
    for name in ["a", "bb", "ccc"] {
        bench.noise(name, 60);
    }
    assert_eq!(bench.run("7z").await, Ok((true, 3)));
    let parts = ["photos-001.7z", "photos-002.7z", "photos-003.7z"];
    assert_eq!(bench.files(), parts);
    for name in parts {
        assert_eq!(bench.holds(name).expect("opens").len(), 1);
        let size = std::fs::metadata(bench.destination.path().join(name))
            .expect("part")
            .len();
        assert!(size <= 100 * KB, "{size}");
    }
    assert_eq!(bench.run("7z").await, Ok((false, 0)));

    let untouched = |name: &str| {
        std::fs::metadata(bench.destination.path().join(name))
            .and_then(|metadata| metadata.modified())
            .expect("time")
    };
    let before = (untouched(parts[1]), untouched(parts[2]));
    bench.noise("dddd", 30);
    assert_eq!(bench.run("7z").await, Ok((true, 2)));
    assert_eq!((untouched(parts[1]), untouched(parts[2])), before);
    assert_eq!(bench.holds(parts[0]).expect("opens").len(), 2);

    // A part left without files goes, one deleted by hand comes back.
    let alone = bench.holds(parts[1]).expect("opens");
    std::fs::remove_file(bench.origin.path().join(&alone[0])).expect("gone");
    std::fs::remove_file(bench.destination.path().join(parts[2])).expect("deleted");
    assert_eq!(bench.run("7z").await, Ok((true, 1)));
    assert_eq!(bench.files(), [parts[0], parts[2]]);

    bench.options.password = "two".to_owned();
    sqlx::query("UPDATE archive_files SET size = -1")
        .execute(&bench.db)
        .await
        .expect("renewed");
    assert_eq!(bench.run("7z").await, Ok((true, 3)));
    for name in bench.files() {
        assert!(bench.holds(&name).is_some(), "{name}");
    }
}

#[tokio::test]
async fn a_file_larger_than_a_part_is_divided_in_pieces() {
    if !has_seven_zip() {
        return;
    }
    let bench = Bench::new().await;
    bench.noise("large", 250);
    bench.noise("a", 20);
    assert_eq!(bench.run("7z").await, Ok((true, 2)));
    assert_eq!(
        bench.files(),
        [
            "photos-001.7z",
            "photos-002.7z.001",
            "photos-002.7z.002",
            "photos-002.7z.003"
        ]
    );
    assert_eq!(bench.run("7z").await, Ok((false, 0)));
    bench.noise("large", 50);
    assert_eq!(bench.run("7z").await, Ok((true, 1)));
    assert_eq!(bench.files(), ["photos-001.7z", "photos-002.7z"]);
}

#[tokio::test]
async fn a_failed_part_stays_to_be_written() {
    let bench = Bench::new().await;
    bench.noise("a", 20);
    let failing = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/unit/fixtures/failing-7z"
    );
    assert!(bench.run(failing).await.is_err());
    assert!(bench.files().is_empty());
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM archive_files")
        .fetch_one(&bench.db)
        .await
        .expect("count");
    assert_eq!(kept, 0);
}
