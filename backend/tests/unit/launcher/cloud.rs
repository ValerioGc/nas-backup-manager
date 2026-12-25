use super::*;
use crate::test_support::{fake_launcher, Engine, Scratch, DISK};
use tokio::net::UnixListener;

fn upload(content: &Path) -> Upload<'_> {
    Upload {
        content,
        parent: "p",
        name: "a",
        note: "",
        modified: 0,
        replace: None,
    }
}

#[test]
fn encodes_what_an_address_would_read_as_its_own() {
    assert_eq!(encoded("a-b_c.~9"), "a-b_c.~9");
    assert_eq!(encoded("è & c/d?"), "%C3%A8%20%26%20c%2Fd%3F");
}

#[test]
fn a_refusal_says_what_it_concerns() {
    let of = |code: &str| Refusal::of(503, &format!(r#"{{"error":"{code}"}}"#));
    assert!(of("cloud_offline").passes() && of("cloud_limit").passes());
    assert!(!of("cloud_full").passes() && !of("cloud_full").concerns_one_file());
    assert!(of("cloud_incomplete").concerns_one_file() && of("cloud_missing").is_missing());
    let old = Refusal::of(404, r#"{"error":"not_found"}"#);
    assert!(old.passes());
    assert_eq!(old.reason(), "the launcher answered 404");
    assert_eq!(Refusal::Stopped.reason(), "it was stopped");
    for code in [
        "cloud_off",
        "cloud_unknown_disk",
        "cloud_client",
        "cloud_api_disabled",
        "cloud_limit",
        "cloud_refused",
    ] {
        assert!(!of(code).reason().contains("cloud_"), "{code}");
    }
    assert_eq!(of("cloud_vault").reason(), "cloud_vault");
}

#[tokio::test]
async fn lists_the_disks_and_reads_an_answer_that_makes_no_sense_as_a_failure() {
    let scratch = Scratch::new("cloud-client");
    let socket = scratch.path().join("launcher.sock");
    let _fake = fake_launcher(&socket, Engine::ACTIVE);
    let launcher = Launcher::new(Some(socket));
    let disks = launcher.cloud_disks().await.expect("disks");
    assert_eq!((disks[0].id.as_str(), disks[0].connected), (DISK, true));
    assert!(read::<Vec<CloudDisk>>("{}").expect_err("refused").passes());
    assert!(Launcher::new(None)
        .cloud_disks()
        .await
        .expect_err("none")
        .passes());

    let missing = scratch.path().join("missing");
    let refused = launcher
        .cloud_upload(DISK, upload(&missing), &AtomicBool::new(false))
        .await;
    assert!(refused.expect_err("missing").concerns_one_file());
}

#[tokio::test]
async fn an_upload_ends_early_when_it_is_stopped_or_refused() {
    let scratch = Scratch::new("cloud-upload");
    let content = scratch.write("large", &"x".repeat(4 * 1024 * 1024));
    let socket = scratch.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).expect("socket");
    let launcher = Launcher::new(Some(socket));

    // A launcher that takes nothing.
    let stop = AtomicBool::new(false);
    let (sent, ()) = tokio::join!(
        launcher.cloud_upload(DISK, upload(&content), &stop),
        async {
            let _silent = listener.accept().await.expect("connection");
            stop.store(true, Ordering::Relaxed);
            tokio::time::sleep(2 * POLL).await;
        }
    );
    assert_eq!(sent, Err(Refusal::Stopped));

    // A launcher that answers without reading the file.
    let go = AtomicBool::new(false);
    let (sent, ()) = tokio::join!(launcher.cloud_upload(DISK, upload(&content), &go), async {
        let (mut stream, _) = listener.accept().await.expect("connection");
        let body = r#"{"error":"cloud_full"}"#;
        let answer = format!("HTTP/1.1 507 X\r\nContent-Length: 22\r\n\r\n{body}");
        stream.write_all(answer.as_bytes()).await.expect("answer");
    });
    assert_eq!(sent, Err(Refusal::Code("cloud_full".to_owned())));
}
