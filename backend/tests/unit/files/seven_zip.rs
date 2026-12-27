use super::*;
use crate::test_support::Scratch;

fn names(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn the_pieces_of_an_archive_keep_their_order_past_a_thousand() {
    let folder = Scratch::new("pieces");
    for number in 1..=1002 {
        folder.write(&format!("a.7z.{number:03}"), "");
    }
    for name in ["a.7z.old", "b.7z", "b.7z.002"] {
        folder.write(name, "");
    }
    let found = names(&pieces(&folder.path().join("a.7z")));
    assert_eq!(found.len(), 1002);
    assert_eq!(found[998..1000], ["a.7z.999", "a.7z.1000"]);
    assert_eq!(names(&pieces(&folder.path().join("b.7z"))), ["b.7z"]);
    assert!(is_there(&folder.path().join("a.7z")));
    assert!(!is_there(&folder.path().join("c.7z")));
}

#[test]
fn a_new_archive_leaves_nothing_of_the_one_it_replaces() {
    let folder = Scratch::new("in-place");
    let target = folder.path().join("a.7z");
    let made = folder.path().join("made.7z");
    folder.write("a.7z", "old");
    folder.write("made.7z.001", "1");
    folder.write("made.7z.002", "2");
    put_in_place(&made, &target).expect("divided");
    assert_eq!(names(&pieces(&target)), ["a.7z.001", "a.7z.002"]);

    folder.write("made.7z.001", "one");
    put_in_place(&made, &target).expect("whole");
    assert_eq!(names(&pieces(&target)), ["a.7z"]);
    assert_eq!(fs::read_to_string(&target).expect("content"), "one");

    remove(&target, None).expect("removed");
    assert!(!is_there(&target));
}

#[test]
fn knows_the_names_of_archives() {
    for name in ["a.7z", "a.7z.001", "a.7z.1000", "sub/a.jpg.7z"] {
        assert!(is_archive(name), "{name}");
    }
    for name in ["a.7z.01", "a.7z.old", "a.zip", "a.001", "7z"] {
        assert!(!is_archive(name), "{name}");
    }
}
