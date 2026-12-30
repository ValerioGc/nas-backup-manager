use super::*;
use crate::{
    rules::{
        list_rules, switch_rule, tests::scheduled_rule, update_rule, ArchiveConfiguration,
        ArchiveScope, CryptConfiguration, FileOperation, Switch,
    },
    runs::runner::Runner,
    test_support::{fake_engine, state, state_with, Engine, Scratch, RULE_PASSWORD},
};
use axum::extract::Path;

fn archived(id: &str) -> BackupRule {
    let mut rule = scheduled_rule(id);
    rule.name = "Archive".to_owned();
    rule.operations = vec![FileOperation::Archive];
    rule.operation_configurations.archive = Some(ArchiveConfiguration {
        archive_name: "daily".to_owned(),
        password: "archive-secret".to_owned(),
        encrypt_file_info: true,
        verify_archive: true,
        scope: ArchiveScope::Folder,
        max_part_mb: None,
    });
    rule
}

fn encrypted(id: &str) -> BackupRule {
    let mut rule = scheduled_rule(id);
    rule.name = "Sealed".to_owned();
    rule.operations = vec![FileOperation::Encrypt];
    rule.operation_configurations.encrypt = Some(CryptConfiguration {
        lock: "rule".to_owned(),
        key: Some("rule-key-1".to_owned()),
        password: String::new(),
        forget: String::new(),
    });
    rule
}

async fn keep(state: &AppState, rule: &BackupRule) {
    save(&state.database, &state.secret_cipher, rule, Records::Keep)
        .await
        .expect("saved");
}

async fn exported(state: &AppState) -> RulesFile {
    export_rules(State(state.clone())).await.expect("export").0
}

async fn imported(state: &AppState, file: RulesFile) -> Imported {
    import_rules(State(state.clone()), Json(file))
        .await
        .expect("import")
        .0
}

async fn stored(state: &AppState, id: &str) -> BackupRule {
    load(&state.database, &state.secret_cipher, id)
        .await
        .expect("read")
        .expect("rule")
        .rule
}

#[tokio::test]
async fn the_rules_reach_another_nas_with_their_state_and_without_secrets() {
    let source = state().await;
    let mut off = scheduled_rule("off");
    off.name = "Off".to_owned();
    off.enabled = false;
    for rule in [&scheduled_rule("on"), &off, &archived("a"), &encrypted("e")] {
        keep(&source, rule).await;
    }
    let file = exported(&source).await;
    let text = serde_json::to_string(&file).expect("json");
    assert!(!text.contains("archive-secret") && !text.contains("rule-key-1"));

    let scratch = Scratch::new("transfer");
    let socket = scratch.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let target = state_with(scratch.path(), Some(socket)).await;
    let outcome = imported(&target, file).await;
    assert_eq!(outcome.imported.len(), 2);
    assert_eq!(outcome.incomplete.len(), 2);
    assert!(outcome.refused.is_empty());
    assert!(stored(&target, "on").await.enabled);
    assert!(!stored(&target, "off").await.enabled);
    let notices = seen.lock().expect("seen").join("\n");
    assert!(notices.contains("Regole di backup da completare"));

    // Without its password a rule is off, and neither the switch nor a run starts it.
    let views = list_rules(State(target.clone())).await.expect("list").0;
    for id in ["a", "e"] {
        let view = views.iter().find(|view| view.rule.id == id).expect("view");
        assert!(view.missing_password && !view.rule.enabled);
        let switched = switch_rule(
            State(target.clone()),
            Path(id.to_owned()),
            Json(Switch { enabled: true }),
        )
        .await;
        assert!(switched.is_err());
    }
    assert!(Runner::start(&target.runner, "a", None, true)
        .await
        .is_err());

    // The password entered from the form completes it.
    let mut sealed = stored(&target, "e").await;
    sealed.enabled = true;
    if let Some(encrypt) = &mut sealed.operation_configurations.encrypt {
        RULE_PASSWORD.clone_into(&mut encrypt.password);
    }
    let _ = update_rule(State(target.clone()), Path("e".to_owned()), Json(sealed))
        .await
        .expect("completed");
    let sealed = stored(&target, "e").await;
    assert!(sealed.enabled && !missing_password(&sealed));
}

#[tokio::test]
async fn an_import_on_the_same_nas_updates_the_rules_and_keeps_their_passwords() {
    let state = state().await;
    keep(&state, &archived("a")).await;
    keep(&state, &encrypted("e")).await;
    let file = exported(&state).await;

    let mut changed = archived("a");
    changed.name = "Renamed".to_owned();
    changed.enabled = false;
    keep(&state, &changed).await;
    // Made again by hand, so under another id.
    sqlx::query("UPDATE backup_rules SET id = 'again' WHERE id = 'e'")
        .execute(&state.database)
        .await
        .expect("renamed");
    let mut other = scheduled_rule("other");
    other.name = "Other".to_owned();
    keep(&state, &other).await;

    let outcome = imported(&state, file).await;
    assert_eq!(outcome.imported.len(), 2, "{outcome:?}");
    let rule = stored(&state, "a").await;
    assert_eq!((rule.name.as_str(), rule.enabled), ("Archive", true));
    let archive = rule.operation_configurations.archive.expect("archive");
    assert_eq!(archive.password, "archive-secret");
    assert_eq!(rule_key(&stored(&state, "again").await), Some("rule-key-1"));
    let rules = load_all(&state.database, &state.secret_cipher)
        .await
        .expect("rules");
    assert_eq!(rules.len(), 3);
}

#[tokio::test]
async fn a_wrong_rule_is_left_out_and_a_wrong_file_changes_nothing() {
    let state = state().await;
    let mut wrong = scheduled_rule("wrong");
    wrong.name = "Wrong".to_owned();
    wrong.schedule = None;
    let file = RulesFile {
        format: FORMAT.to_owned(),
        version: VERSION,
        rules: vec![
            serde_json::to_value(scheduled_rule("right")).expect("rule"),
            serde_json::to_value(wrong).expect("rule"),
            serde_json::json!({ "hello": "world" }),
        ],
    };
    let outcome = imported(&state, file).await;
    assert_eq!(outcome.imported, ["Photos"]);
    assert_eq!(outcome.refused, ["Wrong", "?"]);

    let newer = RulesFile {
        format: FORMAT.to_owned(),
        version: VERSION + 1,
        rules: Vec::new(),
    };
    assert!(import_rules(State(state), Json(newer)).await.is_err());
}
