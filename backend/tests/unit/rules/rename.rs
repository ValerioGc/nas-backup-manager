use super::*;
use crate::{files::exif::tests::photo, test_support::Scratch};

fn rename(text: &str, position: &str) -> BatchRenameConfiguration {
    BatchRenameConfiguration {
        filename: "example.txt".to_owned(),
        separator: "_".to_owned(),
        prefix: text.to_owned(),
        position: position.to_owned(),
    }
}

fn plain(name: &str, rename: &BatchRenameConfiguration) -> String {
    let named = name_for(name, rename, Path::new("/nonexistent"));
    assert!(!named.undated);
    named.name
}

#[test]
fn adds_the_text_before_the_name_or_before_the_extension() {
    let before = rename(" backup ", "prefix");
    let after = rename("2026", "suffix");
    assert_eq!(plain("report.pdf", &before), "backup_report.pdf");
    assert_eq!(plain("report.pdf", &after), "report_2026.pdf");
    assert_eq!(plain("archive.tar.gz", &after), "archive.tar_2026.gz");
    assert_eq!(plain("README", &after), "README_2026");
    assert_eq!(plain(".profile", &after), ".profile_2026");
}

#[test]
fn never_renames_a_file_twice() {
    let before = rename("backup", "prefix");
    let after = rename("2026", "suffix");
    assert_eq!(plain("backup_report.pdf", &before), "backup_report.pdf");
    assert_eq!(
        plain("backupreport.pdf", &before),
        "backup_backupreport.pdf"
    );
    assert_eq!(plain("report_2026.pdf", &after), "report_2026.pdf");
}

#[test]
fn writes_the_dates_of_a_photo_in_its_name() {
    let folder = Scratch::new("rename-dates");
    let source = folder.path().join("a.jpg");
    std::fs::write(&source, photo()).expect("photo");
    let named = |name: &str, text: &str, position: &str| {
        name_for(name, &rename(text, position), &source).name
    };
    assert_eq!(named("a.jpg", "{date}", "prefix"), "2025-12-27_a.jpg");
    assert_eq!(
        named("a.jpg", "{date}_{time}", "suffix"),
        "a_2025-12-27_18-30-05.jpg"
    );
    assert_eq!(
        named("a.jpg", "NAS {modified-date} {modified-time}", "prefix"),
        "NAS 2026-10-02 09-08-07_a.jpg"
    );
    assert_eq!(
        named("2025-12-27_a.jpg", "{date}", "prefix"),
        "2025-12-27_a.jpg"
    );
}

#[test]
fn a_photo_without_dates_keeps_its_name_and_is_counted() {
    let folder = Scratch::new("rename-undated");
    let source = folder.write("a.jpg", "no dates here");
    let dates = rename("{date}", "prefix");
    assert_eq!(
        name_for("a.jpg", &dates, &source),
        Named {
            name: "a.jpg".to_owned(),
            undated: true
        }
    );
    assert_eq!(
        name_for("notes.pdf", &dates, &source),
        Named::unchanged("notes.pdf"),
        "only photos are counted"
    );
}
