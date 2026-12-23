use super::*;
use crate::test_support::{fake_engine, Engine, Scratch, RULE_PASSWORD};

#[test]
fn names_the_key_of_a_rule_as_the_launcher_accepts_it() {
    let name = key_name("Rule-With_Uppercase-and-a-very-long-id", 0x1234_5678_9abc);
    assert_eq!(name, "brulewithuppercas123456789abc");
    assert!(valid_key(&name));
    assert!(name.len() <= MAX_KEY);
    assert!(valid_key(&key_name("", i64::MAX)));
    assert!(!valid_key(""));
    assert!(!valid_key("-starts-with-a-dash"));
    assert!(!valid_key("Upper"));
    assert!(!valid_key(&"a".repeat(33)));
}

#[test]
fn reads_the_code_of_a_refusal() {
    assert_eq!(refusal(r#"{"error":"weak_password"}"#), "weak_password");
    assert_eq!(refusal("not json"), "unavailable");
    assert_eq!(
        Lock::Default.key_file(),
        "/api/cipher/keys/default/key-file"
    );
    assert_eq!(
        Lock::Rule("bkey".to_owned()).body(),
        json!({ "kind": "rule", "id": "bkey" })
    );
}

#[test]
fn tells_the_versions_of_the_engine_that_copy_elsewhere() {
    assert!(copies_elsewhere("0.2.0"));
    assert!(copies_elsewhere("v0.2.1"));
    assert!(copies_elsewhere("0.10.0"));
    assert!(copies_elsewhere("1.0.0-rc.1"));
    assert!(!copies_elsewhere("0.1.9"));
    assert!(!copies_elsewhere("0.1"));
    assert!(!copies_elsewhere(""));
    assert!(!copies_elsewhere("unknown"));
}

#[tokio::test]
async fn follows_an_operation_and_asks_the_engine_to_stop_it() {
    let folder = Scratch::new("cipher-client");
    let file = folder.write("a.txt", "a");
    let socket = folder.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let launcher = Launcher::new(Some(socket));

    assert_eq!(launcher.cipher_ready().await, Ok(()));
    let target = folder.path().join("copy/a.txt.gpg");
    std::fs::create_dir_all(folder.path().join("copy")).expect("folder");
    let report = launcher
        .copy(
            &[(file.clone(), target.clone())],
            &Lock::Default,
            &AtomicBool::new(true),
        )
        .await
        .expect("report");
    assert_eq!(report.state, "done");
    assert_eq!(report.written, [target]);
    assert_eq!(std::fs::read_to_string(&file).expect("original"), "a");
    assert!(seen
        .lock()
        .expect("seen")
        .iter()
        .any(|request| request.contains(r#""action":"copy""#)));
    assert!(seen
        .lock()
        .expect("seen")
        .iter()
        .any(|request| request.starts_with("DELETE /api/cipher/jobs/1")));
    assert!(launcher
        .key_file(&Lock::Rule("bkey".to_owned()))
        .await
        .expect("key file")
        .contains("PGP PRIVATE KEY"));

    let offline = Launcher::new(None);
    assert!(offline.cipher_ready().await.is_err());
    assert_eq!(
        offline.create_rule_key("bkey", "password").await,
        Err("unavailable".to_owned())
    );
    assert!(offline
        .copy(
            &[(file.clone(), file)],
            &Lock::Default,
            &AtomicBool::new(false)
        )
        .await
        .is_err());
}

#[tokio::test]
async fn refuses_an_engine_that_cannot_copy_elsewhere() {
    let folder = Scratch::new("cipher-client-old");
    let socket = folder.path().join("launcher.sock");
    fake_engine(
        &socket,
        Engine {
            version: "0.1.0",
            ..Engine::ACTIVE
        },
    );
    let launcher = Launcher::new(Some(socket));
    assert_eq!(
        launcher.cipher_ready().await,
        Err("the encryption engine needs an update to version 0.2.0 or later".to_owned())
    );

    let unknown = Scratch::new("cipher-client-unknown");
    let socket = unknown.path().join("launcher.sock");
    fake_engine(
        &socket,
        Engine {
            version: "",
            ..Engine::ACTIVE
        },
    );
    assert!(Launcher::new(Some(socket)).cipher_ready().await.is_err());
}

#[tokio::test]
async fn removes_the_key_of_a_rule_and_changes_its_password() {
    let folder = Scratch::new("cipher-client-keys");
    let socket = folder.path().join("launcher.sock");
    let seen = fake_engine(&socket, Engine::ACTIVE);
    let launcher = Launcher::new(Some(socket));

    assert_eq!(
        launcher.remove_rule_key("bkey", "wrong password").await,
        Err("wrong_password".to_owned())
    );
    assert_eq!(
        launcher.remove_rule_key("bkey", RULE_PASSWORD).await,
        Ok(())
    );
    assert_eq!(
        launcher
            .change_rule_password("bkey", RULE_PASSWORD, "short")
            .await,
        Err("weak_password".to_owned())
    );
    assert_eq!(
        launcher
            .change_rule_password("bkey", "wrong password", "a long new password")
            .await,
        Err("wrong_password".to_owned())
    );
    assert_eq!(
        launcher
            .change_rule_password("bkey", RULE_PASSWORD, "a long new password")
            .await,
        Ok(())
    );
    {
        let seen = seen.lock().expect("seen");
        assert!(seen
            .iter()
            .any(|request| request.starts_with("DELETE /api/cipher/rules/bkey ")));
        assert!(seen
            .iter()
            .any(|request| request.starts_with("POST /api/cipher/rules/bkey/password ")));
    }

    let offline = Launcher::new(None);
    assert_eq!(
        offline.remove_rule_key("bkey", RULE_PASSWORD).await,
        Err("unavailable".to_owned())
    );
}

#[tokio::test]
async fn says_when_the_engine_refuses_or_is_not_active() {
    let folder = Scratch::new("cipher-client-off");
    let socket = folder.path().join("launcher.sock");
    fake_engine(
        &socket,
        Engine {
            active: false,
            refuse_jobs: true,
            ..Engine::ACTIVE
        },
    );
    let launcher = Launcher::new(Some(socket));
    assert_eq!(
        launcher.cipher_ready().await,
        Err("the encryption engine is not active".to_owned())
    );
    assert_eq!(
        launcher.create_rule_key("bkey", "short").await,
        Err("weak_password".to_owned())
    );
    assert_eq!(
        launcher
            .copy(
                &[(folder.path().join("x"), folder.path().join("x.gpg"))],
                &Lock::Default,
                &AtomicBool::new(false)
            )
            .await,
        Err("not_active".to_owned())
    );
}

#[test]
fn names_each_key_and_its_key_file() {
    assert_eq!(Lock::Default.id(), "default");
    assert_eq!(Lock::Default.key_file_name(), "nas-backup-key.asc");
    let rule = Lock::Rule("bkey".to_owned());
    assert_eq!(rule.id(), "bkey");
    assert_eq!(rule.key_file_name(), "nas-backup-key-bkey.asc");
}
