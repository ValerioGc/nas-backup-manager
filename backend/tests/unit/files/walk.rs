use super::*;
use crate::test_support::Scratch;

#[test]
fn finds_the_folders_a_change_touches() {
    let origin = Scratch::new("sync-affected");
    origin.write("a/b/file.txt", "x");
    let changed = |paths: &[&str]| {
        affected(
            origin.path(),
            &paths
                .iter()
                .map(|path| (*path).to_owned())
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(changed(&[""]), None);
    assert_eq!(
        changed(&["a/b/file.txt", "a/gone.txt", "top.txt", "a/b", "a"]),
        Some((vec!["a".to_owned()], vec!["".to_owned()]))
    );
    assert_eq!(
        changed(&["a/b", "a/b/file.txt", "x/y.txt"]),
        Some((vec!["a/b".to_owned()], vec!["x".to_owned()]))
    );
    assert_eq!(
        relative_to(Path::new("/srv/a"), Path::new("/srv/a/b/c.txt")).as_deref(),
        Some("b/c.txt")
    );
    assert_eq!(relative_to(Path::new("/srv/a"), Path::new("/srv/b")), None);
}

#[test]
fn names_paths() {
    assert_eq!(join("", "a"), "a");
    assert_eq!(join("a", "b"), "a/b");
    assert!(under("", "anything"));
    assert!(under("a", "a/b"));
    assert!(!under("a", "ab"));
    assert_eq!(top_under("a", "a/b/c"), "a/b");
    assert_eq!(top_under("", "x/y"), "x");
}
