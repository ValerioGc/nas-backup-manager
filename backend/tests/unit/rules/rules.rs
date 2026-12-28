use super::*;
use crate::test_support::{fake_engine, state, state_with, Engine, Scratch, DISK, RULE_PASSWORD};

fn daily_at(time: &str) -> Option<RuleSchedule> {
    Some(RuleSchedule {
        frequency: Frequency::Daily,
        time: time.to_owned(),
        weekday: None,
        day: None,
        month: None,
    })
}

pub fn scheduled_rule(id: &str) -> BackupRule {
    BackupRule {
        id: id.to_owned(),
        rule_type: "scheduled".to_owned(),
        name: "Photos".to_owned(),
        created_at: "2026-10-07T20:00:00.000Z".to_owned(),
        enabled: true,
        folders: RuleFolders {
            origin: Some("/Photos".to_owned()),
            destination: Some("/Backup/photos".to_owned()),
            cloud: None,
        },
        same_destination: false,
        sync_mode: SyncMode::Mirror,
        schedule: daily_at("02:00"),
        filters: Vec::new(),
        operations: Vec::new(),
        operation_configurations: FileOperationConfigurations::default(),
        duplicate_resolution: Some(DuplicateResolution::Overwrite),
        verify_archived_files: false,
    }
}

pub fn cloud_rule(id: &str, folder: &str) -> BackupRule {
    BackupRule {
        rule_type: "cloud".to_owned(),
        folders: RuleFolders {
            origin: Some("/Photos".to_owned()),
            destination: None,
            cloud: Some(format!("/{DISK}/{folder}")),
        },
        duplicate_resolution: None,
        ..scheduled_rule(id)
    }
}

fn rtl_rule() -> BackupRule {
    BackupRule {
        rule_type: "rtl".to_owned(),
        schedule: None,
        ..scheduled_rule("live")
    }
}

fn archive() -> ArchiveConfiguration {
    ArchiveConfiguration {
        archive_name: "daily".to_owned(),
        password: "archive-secret".to_owned(),
        encrypt_file_info: true,
        verify_archive: true,
        scope: ArchiveScope::Folder,
        max_part_mb: None,
    }
}

fn rename() -> BatchRenameConfiguration {
    BatchRenameConfiguration {
        filename: "example.txt".to_owned(),
        separator: "_".to_owned(),
        prefix: "2026".to_owned(),
        position: "prefix".to_owned(),
    }
}

fn filter(id: i64, action: &str, file_type: &str) -> OriginFilter {
    OriginFilter {
        id,
        action: action.to_owned(),
        file_type: file_type.to_owned(),
        status: "updated".to_owned(),
        operator: Some("before".to_owned()),
        value: "today".to_owned(),
    }
}

async fn listed(state: &AppState) -> Vec<RuleView> {
    list_rules(State(state.clone())).await.expect("listed").0
}

#[tokio::test]
async fn saves_a_rule_with_encrypted_passwords_and_never_shows_them() {
    let state = state().await;
    let rule = BackupRule {
        name: "  Photos of the year ".to_owned(),
        schedule: Some(RuleSchedule {
            frequency: Frequency::Yearly,
            time: "02:30".to_owned(),
            weekday: None,
            day: Some(29),
            month: Some(2),
        }),
        filters: vec![filter(7, "exclude", ".PDF, .docx")],
        operations: vec![FileOperation::Archive, FileOperation::BatchRename],
        operation_configurations: FileOperationConfigurations {
            batch_rename: Some(rename()),
            archive: Some(archive()),
            encrypt: None,
        },
        duplicate_resolution: Some(DuplicateResolution::Copy),
        verify_archived_files: true,
        ..scheduled_rule("saved")
    };

    let (status, Json(answer)) = create_rule(State(state.clone()), Json(rule))
        .await
        .expect("saved");
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(answer.name, "Photos of the year");
    assert_eq!(
        answer.operation_configurations.archive.unwrap().password,
        ""
    );

    let (operation_data, minute): (String, i64) =
        sqlx::query_as("SELECT operation_data, schedule_minute FROM backup_rules")
            .fetch_one(&state.database)
            .await
            .expect("row");
    assert!(!operation_data.contains("archive-secret"));
    assert_eq!(minute, 150);

    let views = listed(&state).await;
    let view = &views[0];
    assert_eq!(view.rule.filters[0].file_type, ".pdf,.docx");
    assert_eq!(view.rule.filters[0].action, "exclude");
    assert_eq!(
        view.rule
            .operation_configurations
            .archive
            .as_ref()
            .unwrap()
            .password,
        ""
    );
    assert_eq!(
        view.rule.duplicate_resolution,
        Some(DuplicateResolution::Copy)
    );
    assert!(view.last_run.is_none());
    assert!(!view.running);
    let shown = serde_json::to_string(view).expect("json");
    assert!(!shown.contains("archive-secret"));
    assert!(shown.contains("\"nextRunAt\""));

    let stored = load(&state.database, &state.secret_cipher, "saved")
        .await
        .expect("loaded")
        .expect("there");
    assert_eq!(
        stored
            .rule
            .operation_configurations
            .archive
            .unwrap()
            .password,
        "archive-secret"
    );
    assert!(load(&state.database, &state.secret_cipher, "none")
        .await
        .expect("loaded")
        .is_none());

    let twice = create_rule(State(state.clone()), Json(scheduled_rule("saved")))
        .await
        .expect_err("taken");
    assert_eq!(twice.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn edits_a_rule_keeping_its_password_and_forgetting_its_copies_when_its_folders_change() {
    let state = state().await;
    let rule = BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("edited")
    };
    let _ = create_rule(State(state.clone()), Json(rule.clone()))
        .await
        .expect("created");
    let remember = || {
        sqlx::query(
            "INSERT INTO rule_files (rule_id, parent, name, destination, size, modified)
             VALUES ('edited', '', 'a', 'a', 1, 1)",
        )
        .execute(&state.database)
    };
    remember().await.expect("a copy");
    let copies = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM rule_files")
            .fetch_one(&state.database)
            .await
            .expect("count")
    };

    let mut renamed = rule.clone();
    renamed.name = "New name".to_owned();
    renamed
        .operation_configurations
        .archive
        .as_mut()
        .unwrap()
        .password = String::new();
    let _ = update_rule(
        State(state.clone()),
        UrlPath("edited".to_owned()),
        Json(renamed.clone()),
    )
    .await
    .expect("edited");
    let stored = load(&state.database, &state.secret_cipher, "edited")
        .await
        .expect("loaded")
        .expect("there");
    assert_eq!(stored.rule.name, "New name");
    assert_eq!(
        stored
            .rule
            .operation_configurations
            .archive
            .unwrap()
            .password,
        "archive-secret"
    );
    assert_eq!(
        copies().await,
        1,
        "same folders: the copies are still its own"
    );

    let written = || async {
        sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT archive_path, archive_fingerprint FROM backup_rules WHERE id = 'edited'",
        )
        .fetch_one(&state.database)
        .await
        .expect("archive")
    };
    let made = "UPDATE backup_rules SET archive_path = 'daily.7z', archive_fingerprint = '1'";
    sqlx::query(made)
        .execute(&state.database)
        .await
        .expect("an archive");
    let mut divided = renamed.clone();
    divided
        .operation_configurations
        .archive
        .as_mut()
        .unwrap()
        .max_part_mb = Some(700);
    let _ = update_rule(
        State(state.clone()),
        UrlPath("edited".to_owned()),
        Json(divided),
    )
    .await
    .expect("divided");
    assert_eq!(copies().await, 1);
    assert_eq!(
        written().await,
        (Some("daily.7z".to_owned()), None),
        "the archive stays of the rule and is written again"
    );

    let mut moved = renamed.clone();
    moved.folders.destination = Some("/Backup/elsewhere".to_owned());
    let _ = update_rule(
        State(state.clone()),
        UrlPath("edited".to_owned()),
        Json(moved),
    )
    .await
    .expect("moved");
    assert_eq!(copies().await, 0);
    assert_eq!(written().await, (None, None));

    let wrong = update_rule(
        State(state.clone()),
        UrlPath("other".to_owned()),
        Json(renamed.clone()),
    )
    .await
    .expect_err("address");
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    let mut ghost = renamed;
    ghost.id = "ghost".to_owned();
    let missing = update_rule(
        State(state.clone()),
        UrlPath("ghost".to_owned()),
        Json(ghost),
    )
    .await
    .expect_err("missing");
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_new_archive_needs_its_password() {
    let state = state().await;
    let mut rule = BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("locked")
    };
    rule.operation_configurations
        .archive
        .as_mut()
        .unwrap()
        .password = String::new();
    let refused = create_rule(State(state), Json(rule))
        .await
        .expect_err("no password");
    assert_eq!(refused.message, "A password is required.");
}

#[tokio::test]
async fn switches_and_removes_a_rule() {
    let state = state().await;
    let _ = create_rule(State(state.clone()), Json(scheduled_rule("switched")))
        .await
        .expect("created");
    let status = switch_rule(
        State(state.clone()),
        UrlPath("switched".to_owned()),
        Json(Switch { enabled: false }),
    )
    .await
    .expect("switched");
    assert_eq!(status, StatusCode::NO_CONTENT);
    let views = listed(&state).await;
    assert!(!views[0].rule.enabled);
    assert_eq!(views[0].next_run_at, None, "a rule turned off does not run");
    switch_rule(
        State(state.clone()),
        UrlPath("switched".to_owned()),
        Json(Switch { enabled: true }),
    )
    .await
    .expect("switched on");
    if crate::runs::scheduler::next_elapse(&["*-*-* 02:00:00".to_owned()])
        .await
        .is_some()
    {
        assert!(listed(&state).await[0].next_run_at.is_some());
    }

    assert_eq!(
        delete_rule(State(state.clone()), UrlPath("switched".to_owned()), None)
            .await
            .expect("removed"),
        StatusCode::NO_CONTENT
    );
    assert!(listed(&state).await.is_empty());
    for missing in [
        delete_rule(State(state.clone()), UrlPath("switched".to_owned()), None)
            .await
            .expect_err("gone"),
        switch_rule(
            State(state.clone()),
            UrlPath("switched".to_owned()),
            Json(Switch { enabled: true }),
        )
        .await
        .expect_err("gone"),
        stop_rule(State(state.clone()), UrlPath("switched".to_owned()))
            .await
            .expect_err("not running"),
        run_rule(State(state.clone()), UrlPath("switched".to_owned()))
            .await
            .expect_err("gone"),
    ] {
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn a_running_rule_is_neither_edited_nor_removed_until_it_stops() {
    let disks = Scratch::new("rules-running");
    disks.write("Photos/a.txt", "a");
    let slow = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/unit/fixtures/slow-7z");
    let mut state = state_with(disks.path(), None).await;
    let runner = crate::runs::runner::Runner::new(
        state.database.clone(),
        std::sync::Arc::clone(&state.secret_cipher),
        crate::launcher::client::Launcher::new(None),
        crate::runs::runner::Disks::Fixed(crate::files::storage::Storage::Root(
            disks.path().to_path_buf(),
        )),
        disks.path().join(".work"),
    )
    .with_seven_zip(slow);
    state.runner = std::sync::Arc::new(runner);
    let rule = BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("busy")
    };
    let _ = create_rule(State(state.clone()), Json(rule.clone()))
        .await
        .expect("created");

    assert_eq!(
        run_rule(State(state.clone()), UrlPath("busy".to_owned()))
            .await
            .expect("started"),
        StatusCode::ACCEPTED
    );
    for refused in [
        run_rule(State(state.clone()), UrlPath("busy".to_owned()))
            .await
            .expect_err("twice"),
        update_rule(State(state.clone()), UrlPath("busy".to_owned()), Json(rule))
            .await
            .expect_err("busy"),
        delete_rule(State(state.clone()), UrlPath("busy".to_owned()), None)
            .await
            .expect_err("busy"),
    ] {
        assert_eq!(refused.status, StatusCode::CONFLICT);
    }
    assert!(listed(&state).await[0].running);
    assert_eq!(
        stop_rule(State(state.clone()), UrlPath("busy".to_owned()))
            .await
            .expect("stopped"),
        StatusCode::ACCEPTED
    );
    for _ in 0..50 {
        if !state.runner.is_running("busy") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let last = listed(&state).await[0]
        .last_run
        .clone()
        .expect("a last run");
    assert_eq!(last.status, "interrupted");
}

#[test]
fn asks_a_schedule_of_scheduled_rules_and_lets_cloud_rules_choose() {
    let unscheduled = BackupRule {
        schedule: None,
        ..scheduled_rule("rule")
    };
    assert!(validate_rule(&unscheduled).is_err());
    assert!(validate_rule(&BackupRule {
        schedule: daily_at("24:00"),
        ..scheduled_rule("rule")
    })
    .is_err());
    assert!(validate_rule(&rtl_rule()).is_ok());
    assert!(validate_rule(&BackupRule {
        schedule: daily_at("02:00"),
        ..rtl_rule()
    })
    .is_err());
    assert!(validate_schedule("cloud", daily_at("2:00").as_ref()).is_err());
    let live = BackupRule {
        schedule: None,
        ..cloud_rule("cloud", "Photos")
    };
    assert!(validate_rule(&live).is_ok() && live.is_real_time());
    assert!(!cloud_rule("cloud", "Photos").is_real_time());
    assert!(!unscheduled.is_real_time());
}

#[test]
fn checks_the_name_the_filters_and_the_choice_on_duplicates() {
    for name in ["", "   ", &"x".repeat(81)] {
        assert!(validate_rule(&BackupRule {
            name: name.to_owned(),
            ..scheduled_rule("rule")
        })
        .is_err());
    }
    assert!(validate_rule(&BackupRule {
        duplicate_resolution: None,
        ..scheduled_rule("rule")
    })
    .is_err());
    let mut wrong = filter(1, "include", "*");
    wrong.status = "size".to_owned();
    assert!(validate_rule(&BackupRule {
        filters: vec![wrong],
        ..scheduled_rule("rule")
    })
    .is_err());
    assert!(validate_rule(&BackupRule {
        filters: vec![filter(1, "include", "*"), filter(2, "exclude", ".tmp")],
        ..scheduled_rule("rule")
    })
    .is_ok());
}

#[test]
fn keeps_operations_and_their_options_together() {
    let options_alone = BackupRule {
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("rule")
    };
    assert!(validate_rule(&options_alone).is_err());
    let operation_alone = BackupRule {
        operations: vec![FileOperation::Archive],
        ..scheduled_rule("rule")
    };
    assert!(validate_rule(&operation_alone).is_err());
    let twice = BackupRule {
        operations: vec![FileOperation::Archive, FileOperation::Archive],
        ..options_alone.clone()
    };
    assert!(validate_rule(&twice).is_err());
    let encrypted = |lock: &str, key: Option<&str>| BackupRule {
        operations: vec![FileOperation::Encrypt],
        operation_configurations: FileOperationConfigurations {
            encrypt: Some(CryptConfiguration {
                lock: lock.to_owned(),
                key: key.map(str::to_owned),
                password: String::new(),
                forget: String::new(),
            }),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("rule")
    };
    assert!(validate_rule(&encrypted("default", None)).is_ok());
    assert!(validate_rule(&encrypted("rule", Some("brule19a2b3c"))).is_ok());
    assert!(validate_rule(&encrypted("other", None)).is_err());
    assert!(validate_rule(&encrypted("rule", Some("Not-Valid"))).is_err());
    let with_archive = BackupRule {
        operations: vec![FileOperation::Encrypt, FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..encrypted("default", None).operation_configurations
        },
        ..scheduled_rule("rule")
    };
    assert_eq!(
        validate_rule(&with_archive).expect_err("archive").message,
        "Encryption works on copies, without an archive and outside the origin."
    );
    for (name, separator, text) in [("a", "+", "x"), ("a", "_", "a/b"), ("", "_", "x")] {
        assert!(validate_rule(&BackupRule {
            operations: vec![FileOperation::BatchRename],
            operation_configurations: FileOperationConfigurations {
                batch_rename: Some(BatchRenameConfiguration {
                    filename: name.to_owned(),
                    separator: separator.to_owned(),
                    prefix: text.to_owned(),
                    position: "prefix".to_owned(),
                }),
                ..FileOperationConfigurations::default()
            },
            ..scheduled_rule("rule")
        })
        .is_err());
    }
    for name in [".hidden", "a/b", ""] {
        let mut bad = archive();
        bad.archive_name = name.to_owned();
        assert!(validate_rule(&BackupRule {
            operations: vec![FileOperation::Archive],
            operation_configurations: FileOperationConfigurations {
                archive: Some(bad),
                ..FileOperationConfigurations::default()
            },
            ..scheduled_rule("rule")
        })
        .is_err());
    }
    let both = BackupRule {
        operations: vec![FileOperation::Archive, FileOperation::BatchRename],
        operation_configurations: FileOperationConfigurations {
            batch_rename: Some(rename()),
            archive: Some(archive()),
            encrypt: None,
        },
        ..scheduled_rule("rule")
    };
    assert!(validate_rule(&both).is_ok());
}

#[test]
fn a_real_time_rule_may_write_into_its_origin_only_with_an_operation() {
    let in_place = BackupRule {
        same_destination: true,
        folders: RuleFolders {
            origin: Some("/Photos".to_owned()),
            ..RuleFolders::default()
        },
        ..rtl_rule()
    };
    assert!(validate_rule(&in_place).is_err(), "nothing to do in place");
    let renaming = BackupRule {
        operations: vec![FileOperation::BatchRename],
        operation_configurations: FileOperationConfigurations {
            batch_rename: Some(rename()),
            ..FileOperationConfigurations::default()
        },
        ..in_place.clone()
    };
    assert!(validate_rule(&renaming).is_ok());
    assert_eq!(
        normalized(renaming).expect("normalized").sync_mode,
        SyncMode::Copy
    );
    assert!(
        validate_rule(&BackupRule {
            folders: rtl_rule().folders,
            ..in_place.clone()
        })
        .is_err(),
        "a destination too"
    );
    assert!(validate_rule(&BackupRule {
        rule_type: "scheduled".to_owned(),
        ..in_place
    })
    .is_err());
}

#[test]
fn requires_the_folders_of_each_backup_type_apart_from_each_other() {
    let folders =
        |origin: Option<&str>, destination: Option<&str>, cloud: Option<&str>| RuleFolders {
            origin: origin.map(str::to_owned),
            destination: destination.map(str::to_owned),
            cloud: cloud.map(str::to_owned),
        };
    let with = |rule_type: &str, folders: RuleFolders, mode: SyncMode| BackupRule {
        rule_type: rule_type.to_owned(),
        folders,
        sync_mode: mode,
        ..scheduled_rule("rule")
    };
    let ok = |rule_type, folders, mode| validate_folders(&with(rule_type, folders, mode)).is_ok();

    assert!(ok(
        "scheduled",
        folders(Some("/Photos"), Some("/Backup/p"), None),
        SyncMode::Mirror
    ));
    assert!(ok(
        "rtl",
        folders(Some("/Photos"), Some("/Backup/p"), None),
        SyncMode::Mirror
    ));
    assert!(ok(
        "cloud",
        folders(Some("/Photos"), None, Some("/c-0123456789ab/Photos")),
        SyncMode::Mirror
    ));
    assert!(ok(
        "scheduled",
        folders(Some("/Photos"), Some("/Backup"), None),
        SyncMode::Copy
    ));
    for (rule_type, folders, mode) in [
        (
            "scheduled",
            folders(Some("/Photos"), None, None),
            SyncMode::Mirror,
        ),
        ("cloud", folders(None, None, None), SyncMode::Mirror),
        (
            "rtl",
            folders(None, Some("/Backup/p"), None),
            SyncMode::Mirror,
        ),
        (
            "rtl",
            folders(Some("/Photos"), Some("Backup"), None),
            SyncMode::Mirror,
        ),
        (
            "rtl",
            folders(Some("/Photos"), Some("/Backup/../etc"), None),
            SyncMode::Mirror,
        ),
        (
            "scheduled",
            folders(Some("/Photos"), Some("/Photos/backup"), None),
            SyncMode::Copy,
        ),
        (
            "scheduled",
            folders(Some("/Backup/p/in"), Some("/Backup/p"), None),
            SyncMode::Copy,
        ),
        (
            "scheduled",
            folders(Some("/Photos"), Some("/Backup"), None),
            SyncMode::Mirror,
        ),
        (
            "cloud",
            folders(Some("/Photos"), None, Some("/c-0123456789ab/")),
            SyncMode::Mirror,
        ),
        (
            "cloud",
            folders(None, None, Some("/c-0123456789ab/Photos")),
            SyncMode::Mirror,
        ),
        (
            "cloud",
            folders(
                Some("/Photos"),
                Some("/Backup/p"),
                Some("/c-0123456789ab/a"),
            ),
            SyncMode::Mirror,
        ),
    ] {
        assert!(
            !ok(rule_type, folders.clone(), mode),
            "{rule_type} {folders:?} {mode:?}"
        );
    }
}

#[tokio::test]
async fn checks_rules_without_saving_them() {
    let root = Scratch::new("check");
    std::fs::create_dir_all(root.path().join("Photos")).expect("origin");
    std::fs::create_dir_all(root.path().join("Backup")).expect("disk");
    let state = state_with(root.path(), None).await;
    let archived = BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(ArchiveConfiguration {
                password: String::new(),
                ..archive()
            }),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("archived")
    };
    let elsewhere = BackupRule {
        folders: RuleFolders {
            origin: Some("/Gone".to_owned()),
            destination: Some("/Missing/photos".to_owned()),
            cloud: None,
        },
        ..scheduled_rule("elsewhere")
    };
    let nameless = BackupRule {
        name: " ".to_owned(),
        ..scheduled_rule("nameless")
    };
    let cloud = cloud_rule("cloud", "Backup");
    let Json(checks) = check_rules(
        State(state.clone()),
        Json(vec![archived, elsewhere, nameless, cloud]),
    )
    .await
    .expect("checked");
    let check = |valid, origin, destination| RuleCheck {
        valid,
        origin,
        destination,
    };
    assert_eq!(
        checks,
        [
            check(true, true, true),
            check(true, false, false),
            check(false, true, true),
            check(true, true, true),
        ]
    );
    assert!(listed(&state).await.is_empty());
}

#[tokio::test]
async fn a_cloud_folder_belongs_to_one_rule() {
    let state = state().await;
    let create = |rule| create_rule(State(state.clone()), Json(rule));
    let _ = create(cloud_rule("one", "Backup/photos"))
        .await
        .expect("created");
    for folder in ["Backup/photos", "Backup", "Backup/photos/2026"] {
        let refused = create(cloud_rule("two", folder)).await.expect_err(folder);
        assert_eq!(refused.status, StatusCode::CONFLICT);
    }
    let _ = create(cloud_rule("two", "Backup/photos 2"))
        .await
        .expect("created");
    let one = cloud_rule("one", "Backup/photos");
    assert!(
        update_rule(State(state.clone()), UrlPath("one".to_owned()), Json(one))
            .await
            .is_ok()
    );

    let archived = BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive()),
            ..FileOperationConfigurations::default()
        },
        ..cloud_rule("three", "Other")
    };
    assert!(validate_rule(&archived).is_err());
    assert_eq!(cloud_target("/c-1/a/b/"), Some(("c-1", "a/b")));
    assert_eq!(cloud_target("//a"), None);
}

#[test]
fn validates_identity_and_type() {
    for rule in [
        BackupRule {
            id: " ".to_owned(),
            ..scheduled_rule("rule")
        },
        BackupRule {
            rule_type: "ftp".to_owned(),
            ..scheduled_rule("rule")
        },
        BackupRule {
            created_at: String::new(),
            ..scheduled_rule("rule")
        },
    ] {
        assert!(validate_rule(&rule).is_err());
    }
    assert_eq!(SyncMode::parse("copy"), SyncMode::Copy);
    assert_eq!(SyncMode::parse("anything"), SyncMode::Mirror);
    assert_eq!(
        DuplicateResolution::parse("ignore"),
        Some(DuplicateResolution::Ignore)
    );
    assert_eq!(DuplicateResolution::parse("x"), None);
}

fn encrypting(id: &str, lock: &str, password: &str) -> BackupRule {
    BackupRule {
        operations: vec![FileOperation::Encrypt],
        operation_configurations: FileOperationConfigurations {
            encrypt: Some(CryptConfiguration {
                lock: lock.to_owned(),
                key: Some("chosen-by-the-page".to_owned()),
                password: password.to_owned(),
                forget: String::new(),
            }),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule(id)
    }
}

#[tokio::test]
async fn an_encrypting_rule_gets_its_key_and_never_keeps_its_password() {
    let disks = Scratch::new("rules-cipher");
    let socket = disks.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let state = state_with(disks.path(), Some(socket)).await;

    let (_, Json(answer)) = create_rule(
        State(state.clone()),
        Json(encrypting("Sealed", "rule", "a long enough password")),
    )
    .await
    .expect("saved");
    let key = answer
        .operation_configurations
        .encrypt
        .and_then(|encrypt| encrypt.key)
        .expect("a key");
    assert!(key.starts_with("bsealed"), "{key}");
    assert!(cipher::valid_key(&key));
    let operation_data: String = sqlx::query_scalar("SELECT operation_data FROM backup_rules")
        .fetch_one(&state.database)
        .await
        .expect("row");
    assert!(!operation_data.contains("a long enough password"));
    assert!(operation_data.contains(&key));
    {
        let seen = seen.lock().expect("seen");
        let created: Vec<&String> = seen
            .iter()
            .filter(|request| request.starts_with("PUT /api/cipher/rules/"))
            .collect();
        assert_eq!(created.len(), 1);
        assert!(created[0].contains(&key));
    }

    let Json(updated) = update_rule(
        State(state.clone()),
        UrlPath("Sealed".to_owned()),
        Json(encrypting("Sealed", "rule", "")),
    )
    .await
    .expect("updated");
    assert_eq!(
        updated
            .operation_configurations
            .encrypt
            .and_then(|encrypt| encrypt.key),
        Some(key)
    );
    let keys = seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|request| request.starts_with("PUT /api/cipher/rules/"))
        .count();
    assert_eq!(keys, 1, "the key of a saved rule stays");

    let (_, Json(default)) = create_rule(
        State(state.clone()),
        Json(encrypting("default", "default", "ignored password")),
    )
    .await
    .expect("default");
    assert_eq!(
        default.operation_configurations.encrypt,
        Some(CryptConfiguration {
            lock: "default".to_owned(),
            key: None,
            password: String::new(),
            forget: String::new(),
        })
    );
}

#[tokio::test]
async fn refuses_an_encrypting_rule_without_a_usable_password_or_engine() {
    let disks = Scratch::new("rules-cipher-refused");
    let socket = disks.path().join("launcher.sock");
    fake_engine(&socket, Engine::ACTIVE);
    let state = state_with(disks.path(), Some(socket)).await;
    let refused = |rule| create_rule(State(state.clone()), Json(rule));

    let missing = refused(encrypting("missing", "rule", ""))
        .await
        .expect_err("missing");
    assert_eq!(
        missing.message,
        "The password of the encryption is required."
    );
    let weak = refused(encrypting("weak", "rule", "short"))
        .await
        .expect_err("weak");
    assert_eq!(
        weak.message,
        "The password of the encryption needs at least 14 characters."
    );
    let offline = state_with(disks.path(), None).await;
    let down = create_rule(
        State(offline),
        Json(encrypting("down", "rule", "a long enough password")),
    )
    .await
    .expect_err("down");
    assert_eq!(down.status, StatusCode::CONFLICT);
    assert_eq!(down.message, "The encryption engine is not active.");
    assert!(listed(&state).await.is_empty());
}

fn key_requests(seen: &std::sync::Mutex<Vec<String>>, method: &str) -> Vec<String> {
    seen.lock()
        .expect("seen")
        .iter()
        .filter(|request| request.starts_with(&format!("{method} /api/cipher/rules/")))
        .cloned()
        .collect()
}

async fn rule_with_key(state: &AppState, id: &str) -> String {
    let (_, Json(saved)) = create_rule(
        State(state.clone()),
        Json(encrypting(id, "rule", "a long enough password")),
    )
    .await
    .expect("saved");
    saved
        .operation_configurations
        .encrypt
        .and_then(|encrypt| encrypt.key)
        .expect("a key")
}

#[tokio::test]
async fn moving_to_the_default_password_removes_the_key_only_with_its_password() {
    let disks = Scratch::new("rules-cipher-forget");
    let socket = disks.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let state = state_with(disks.path(), Some(socket)).await;
    let key = rule_with_key(&state, "Moving").await;
    let moved = |forget: &str| {
        let mut rule = encrypting("Moving", "default", "");
        if let Some(encrypt) = rule.operation_configurations.encrypt.as_mut() {
            encrypt.forget = forget.to_owned();
        }
        update_rule(
            State(state.clone()),
            UrlPath("Moving".to_owned()),
            Json(rule),
        )
    };

    let wrong = moved("wrong password").await.expect_err("wrong");
    assert_eq!(wrong.message, "The password of the encryption is wrong.");
    let stored = load(&state.database, &state.secret_cipher, "Moving")
        .await
        .expect("loaded")
        .expect("rule");
    assert_eq!(rule_key(&stored.rule), Some(key.as_str()));

    let Json(saved) = moved(RULE_PASSWORD).await.expect("moved");
    let encrypt = saved.operation_configurations.encrypt.expect("encrypt");
    assert_eq!((encrypt.lock.as_str(), encrypt.key), ("default", None));
    let removed = key_requests(&seen, "DELETE");
    assert_eq!(removed.len(), 2);
    assert!(removed[1].contains(&key));

    let kept = rule_with_key(&state, "Keeping").await;
    let Json(moved) = update_rule(
        State(state.clone()),
        UrlPath("Keeping".to_owned()),
        Json(encrypting("Keeping", "default", "")),
    )
    .await
    .expect("moved without removing");
    assert_eq!(rule_key(&moved), None);
    assert!(!key_requests(&seen, "DELETE")
        .iter()
        .any(|request| request.contains(&kept)));
}

#[tokio::test]
async fn deleting_a_rule_removes_its_key_when_its_password_comes_along() {
    let disks = Scratch::new("rules-cipher-delete");
    let socket = disks.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let state = state_with(disks.path(), Some(socket)).await;
    let key = rule_with_key(&state, "Deleted").await;
    let deletion = |password: &str| {
        Some(Json(Deletion {
            key_password: password.to_owned(),
        }))
    };

    let wrong = delete_rule(
        State(state.clone()),
        UrlPath("Deleted".to_owned()),
        deletion("wrong password"),
    )
    .await
    .expect_err("wrong");
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert_eq!(listed(&state).await.len(), 1);

    assert_eq!(
        delete_rule(
            State(state.clone()),
            UrlPath("Deleted".to_owned()),
            deletion(RULE_PASSWORD),
        )
        .await
        .expect("deleted"),
        StatusCode::NO_CONTENT
    );
    assert!(listed(&state).await.is_empty());
    assert!(key_requests(&seen, "DELETE")[1].contains(&key));

    let missing = delete_rule(
        State(state.clone()),
        UrlPath("Deleted".to_owned()),
        deletion(RULE_PASSWORD),
    )
    .await
    .expect_err("missing");
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn changes_the_password_of_the_key_of_a_rule() {
    let disks = Scratch::new("rules-cipher-password");
    let socket = disks.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let state = state_with(disks.path(), Some(socket)).await;
    let key = rule_with_key(&state, "Changed").await;
    let change = |id: &str, current: &str, new: &str| {
        change_key_password(
            State(state.clone()),
            UrlPath(id.to_owned()),
            Json(PasswordChange {
                current: current.to_owned(),
                new: new.to_owned(),
            }),
        )
    };

    assert_eq!(
        change("Changed", RULE_PASSWORD, "a long new password")
            .await
            .expect("changed"),
        StatusCode::NO_CONTENT
    );
    assert!(key_requests(&seen, "POST")[0]
        .starts_with(&format!("POST /api/cipher/rules/{key}/password ")));
    let weak = change("Changed", RULE_PASSWORD, "short")
        .await
        .expect_err("weak");
    assert_eq!(
        weak.message,
        "The password of the encryption needs at least 14 characters."
    );
    let wrong = change("Changed", "wrong password", "a long new password")
        .await
        .expect_err("wrong");
    assert_eq!(wrong.message, "The password of the encryption is wrong.");
    let missing = change("Missing", RULE_PASSWORD, "a long new password")
        .await
        .expect_err("missing");
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    let (created, _) = create_rule(
        State(state.clone()),
        Json(encrypting("Default", "default", "")),
    )
    .await
    .expect("default");
    assert_eq!(created, StatusCode::CREATED);
    let keyless = change("Default", RULE_PASSWORD, "a long new password")
        .await
        .expect_err("keyless");
    assert_eq!(keyless.message, "The rule has no password of its own.");
}

#[test]
fn names_the_refusals_of_the_engine_about_keys() {
    assert_eq!(key_refusal("key_not_found").status, StatusCode::CONFLICT);
    assert_eq!(
        key_refusal("unavailable").message,
        "The encryption engine is not active."
    );
    assert_eq!(
        key_refusal("busy").message,
        "The encryption engine refused the key (busy)."
    );
}

#[test]
fn an_archive_is_whole_unless_the_rule_says_otherwise() {
    let saved: ArchiveConfiguration = serde_json::from_value(serde_json::json!({
        "archiveName": "daily",
        "password": "pw",
        "encryptFileInfo": true,
        "verifyArchive": false
    }))
    .expect("a rule saved before");
    assert_eq!(saved.scope, ArchiveScope::Folder);
    assert_eq!(saved.max_part_mb, None);

    let rule = |archive: ArchiveConfiguration| BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive),
            ..FileOperationConfigurations::default()
        },
        ..scheduled_rule("archive")
    };
    let divided = |size| ArchiveConfiguration {
        max_part_mb: Some(size),
        ..archive()
    };
    let each_file = ArchiveConfiguration {
        archive_name: String::new(),
        scope: ArchiveScope::Files,
        ..archive()
    };
    for size in [10, 4000, 1_000_000] {
        validate_rule(&rule(divided(size))).expect("a size");
    }
    for size in [0, 9, 1_000_001, u64::MAX] {
        assert!(validate_rule(&rule(divided(size))).is_err(), "{size}");
    }
    validate_rule(&rule(each_file.clone())).expect("no name needed");
    let in_place = BackupRule {
        rule_type: "rtl".to_owned(),
        schedule: None,
        same_destination: true,
        sync_mode: SyncMode::Copy,
        folders: RuleFolders {
            origin: Some("/Photos".to_owned()),
            destination: None,
            cloud: None,
        },
        ..rule(each_file)
    };
    validate_rule(&in_place).expect("beside the originals");
}

#[test]
fn a_mirror_keeps_its_records_when_only_the_form_of_its_archives_changes() {
    let rule = |archive: ArchiveConfiguration, sync_mode| BackupRule {
        operations: vec![FileOperation::Archive],
        operation_configurations: FileOperationConfigurations {
            archive: Some(archive),
            ..FileOperationConfigurations::default()
        },
        sync_mode,
        ..scheduled_rule("archive")
    };
    let mirror = |archive| rule(archive, SyncMode::Mirror);
    let files = ArchiveConfiguration {
        archive_name: String::new(),
        scope: ArchiveScope::Files,
        ..archive()
    };
    let named = ArchiveConfiguration {
        archive_name: "other".to_owned(),
        ..archive()
    };
    let current = mirror(archive());
    assert_eq!(records_after(&current, &current), Records::Keep);
    assert_eq!(
        records_after(&mirror(files.clone()), &current),
        Records::Keep
    );
    assert_eq!(records_after(&current, &mirror(files)), Records::Keep);
    assert_eq!(records_after(&mirror(named), &current), Records::Forget);
    assert_eq!(
        records_after(&rule(archive(), SyncMode::Copy), &current),
        Records::Forget
    );
    let divided = ArchiveConfiguration {
        max_part_mb: Some(100),
        ..archive()
    };
    assert_eq!(
        records_after(&mirror(divided.clone()), &current),
        Records::Renew
    );
    assert_ne!(recipe(&mirror(divided)), recipe(&current));
}
