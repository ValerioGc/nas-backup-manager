use super::*;
use crate::test_support::Scratch;

/// A TIFF with a date of change in its main folder and one of shooting in the EXIF one.
fn tiff_block(little: bool, changed: &str, taken: Option<(u16, &str)>) -> Vec<u8> {
    let short = |number: u16| {
        if little {
            number.to_le_bytes()
        } else {
            number.to_be_bytes()
        }
    };
    let long = |number: u32| {
        if little {
            number.to_le_bytes()
        } else {
            number.to_be_bytes()
        }
    };
    let field = |tag: u16, kind: u16, count: u32, value: u32| {
        [&short(tag)[..], &short(kind), &long(count), &long(value)].concat()
    };
    let details = 8 + 2 + 2 * 12 + 4;
    let texts = details + 2 + 12 + 4;
    let mut bytes = if little {
        b"II*\0".to_vec()
    } else {
        b"MM\0*".to_vec()
    };
    bytes.extend(long(8));
    bytes.extend(short(2));
    bytes.extend(field(MODIFIED, 2, 20, texts));
    bytes.extend(field(EXIF_FOLDER, 4, 1, details));
    bytes.extend(long(0));
    let (tag, text) = taken.unwrap_or((0x9000, "0232"));
    bytes.extend(short(1));
    bytes.extend(field(tag, 2, 20, texts + 20));
    bytes.extend(long(0));
    for text in [changed, text] {
        let mut text = text.as_bytes().to_vec();
        text.resize(20, 0);
        bytes.extend(text);
    }
    bytes
}

fn moment(date: &str, time: &str) -> Option<Moment> {
    Some(Moment {
        date: date.to_owned(),
        time: time.to_owned(),
    })
}

fn sample() -> (Vec<u8>, Dates) {
    (
        tiff_block(
            true,
            "2026:10:02 09:08:07",
            Some((TAKEN, "2025:12:27 18:30:05")),
        ),
        Dates {
            taken: moment("2025-12-27", "18-30-05"),
            modified: moment("2026-10-02", "09-08-07"),
        },
    )
}

fn of(bytes: Vec<u8>) -> Option<Dates> {
    read(&mut Cursor::new(bytes))
}

fn jpeg_with(block: &[u8]) -> Vec<u8> {
    let mut bytes = b"\xff\xd8\xff\xe0\x00\x04ab".to_vec();
    bytes.extend(b"\xff\xff\xe1");
    bytes.extend(((block.len() + 8) as u16).to_be_bytes());
    bytes.extend(b"Exif\0\0");
    bytes.extend(block);
    bytes.extend(b"\xff\xda\x00\x02");
    bytes
}

fn boxed(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut bytes = ((content.len() + 8) as u32).to_be_bytes().to_vec();
    bytes.extend(name);
    bytes.extend(content);
    bytes
}

/// A HEIC with an image and an EXIF item, whose offsets count from the start of the file.
fn heic_with(block: &[u8], version: u8) -> Vec<u8> {
    let entry = |id: u16, kind: &[u8; 4]| {
        let mut content = vec![2, 0, 0, 0];
        content.extend(id.to_be_bytes());
        content.extend([0, 0]);
        content.extend(kind);
        content.push(0);
        boxed(b"infe", &content)
    };
    let mut iinf = vec![0, 0, 0, 0, 0, 2];
    iinf.extend(entry(1, b"hvc1"));
    iinf.extend(entry(7, b"Exif"));
    let mut item = 6_u32.to_be_bytes().to_vec();
    item.extend(b"Exif\0\0");
    item.extend(block);
    let build = |offset: u32| {
        let mut iloc = vec![version, 0, 0, 0, 0x44, 0x40];
        iloc.extend(2_u16.to_be_bytes());
        for (id, at, length) in [(1_u16, 0, 4), (7, offset, item.len() as u32)] {
            iloc.extend(id.to_be_bytes());
            if version > 0 {
                iloc.extend([0, 0]);
            }
            iloc.extend([0, 0]);
            iloc.extend(0_u32.to_be_bytes());
            iloc.extend(1_u16.to_be_bytes());
            iloc.extend(at.to_be_bytes());
            iloc.extend(length.to_be_bytes());
        }
        let mut meta = vec![0, 0, 0, 0];
        meta.extend(boxed(b"hdlr", b"pict"));
        meta.extend(boxed(b"iinf", &iinf));
        meta.extend(boxed(b"iloc", &iloc));
        let mut file = boxed(b"ftyp", b"heic\0\0\0\0");
        file.extend(boxed(b"meta", &meta));
        file
    };
    let offset = build(0).len() as u32 + 8;
    let mut file = build(offset);
    file.extend(boxed(b"mdat", &item));
    file
}

#[test]
fn reads_the_dates_in_every_format() {
    let (block, dates) = sample();
    assert_eq!(of(block.clone()).as_ref(), Some(&dates));
    assert_eq!(of(jpeg_with(&block)).as_ref(), Some(&dates));
    assert_eq!(of(heic_with(&block, 0)).as_ref(), Some(&dates));
    assert_eq!(of(heic_with(&block, 1)).as_ref(), Some(&dates));

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (name, content) in [(b"IHDR", &[0; 13][..]), (b"eXIf", &block)] {
        png.extend((content.len() as u32).to_be_bytes());
        png.extend(name);
        png.extend(content);
        png.extend([0; 4]);
    }
    assert_eq!(of(png).as_ref(), Some(&dates));

    let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x03\0\0\0abc\0EXIF".to_vec();
    webp.extend((block.len() as u32).to_le_bytes());
    webp.extend(&block);
    assert_eq!(of(webp).as_ref(), Some(&dates));
}

#[test]
fn takes_the_date_of_the_scan_and_refuses_one_that_is_not_a_date() {
    let scanned = tiff_block(
        false,
        "2026:10:02 09:08:07",
        Some((DIGITIZED, "1999:01:31 00:00:00")),
    );
    assert_eq!(
        of(scanned).expect("dates").taken,
        moment("1999-01-31", "00-00-00")
    );
    for text in [
        "0000:00:00 00:00:00",
        "    :  :     :  :  ",
        "2026:13:01 10:00:00",
        "2026:12:01 25:00:00",
        "2026-12-01 10:00:00",
        "../../../../../../..",
    ] {
        let block = tiff_block(true, text, Some((TAKEN, text)));
        assert_eq!(of(block), Some(Dates::default()), "{text}");
    }
    let changed = tiff_block(true, "2026:10:02 09:08:07", None);
    assert_eq!(
        of(changed),
        Some(Dates {
            taken: None,
            modified: moment("2026-10-02", "09-08-07")
        })
    );
}

/// A damaged file gives no dates or the right ones, without ever stopping the run.
#[test]
fn survives_a_damaged_file() {
    let (block, _) = sample();
    for file in [
        block.clone(),
        jpeg_with(&block),
        heic_with(&block, 0),
        heic_with(&block, 1),
    ] {
        for length in 0..file.len() {
            let _ = of(file[..length].to_vec());
        }
        for index in 0..file.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut damaged = file.clone();
                damaged[index] = value;
                let _ = of(damaged);
            }
        }
    }
}

#[test]
fn tells_the_photos_by_their_extension() {
    for name in ["a.jpg", "A.JPEG", "b.HEIC", "c.dng"] {
        assert!(is_photo(name), "{name}");
    }
    for name in ["a.pdf", "jpg", ".jpg", "a.jpg.7z", "movie.mov"] {
        assert!(!is_photo(name), "{name}");
    }
    let folder = Scratch::new("exif");
    let photo = folder.path().join("a.jpg");
    std::fs::write(&photo, jpeg_with(&sample().0)).expect("photo");
    assert_eq!(dates(&photo), sample().1);
    assert_eq!(dates(&folder.path().join("missing.jpg")), Dates::default());
}

/// A photo taken at the end of 2025 and changed in October 2026.
pub fn photo() -> Vec<u8> {
    jpeg_with(&sample().0)
}
