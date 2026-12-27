//! Reads from the EXIF data of a photo when it was taken and when it was last changed. It follows
//! only the structures that lead there, in JPEG, PNG, WebP, HEIC, AVIF, TIFF and the RAW formats
//! made as a TIFF, and gives no dates for anything it does not understand.

use std::{
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    path::Path,
};

const EXTENSIONS: [&str; 15] = [
    "jpg", "jpeg", "jpe", "heic", "heif", "avif", "png", "webp", "tif", "tiff", "dng", "cr2",
    "nef", "arw", "pef",
];
/// Largest EXIF block or index read in memory.
const MAX_BLOCK: u64 = 4 * 1024 * 1024;
/// Steps through the segments, chunks or entries of a file before giving up.
const MAX_STEPS: usize = 4096;

const MODIFIED: u16 = 0x0132;
const EXIF_FOLDER: u16 = 0x8769;
const TAKEN: u16 = 0x9003;
const DIGITIZED: u16 = 0x9004;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dates {
    pub taken: Option<Moment>,
    pub modified: Option<Moment>,
}

/// A date like `2026-12-27` and a time like `18-30-05`, both valid in a file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    pub date: String,
    pub time: String,
}

impl Moment {
    /// From `2026:12:27 18:30:05`. Cameras without a clock write zeros or spaces.
    fn parse(text: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(text.get(..19)?).ok()?;
        let (date, time) = text.split_once(' ')?;
        let numbers = |text: &str| -> Option<[u32; 3]> {
            let parts: Vec<&str> = text.split(':').collect();
            let digits = |part: &&str| part.bytes().all(|byte| byte.is_ascii_digit());
            if !parts.iter().all(digits) {
                return None;
            }
            let [a, b, c] = parts.as_slice() else {
                return None;
            };
            Some([a.parse().ok()?, b.parse().ok()?, c.parse().ok()?])
        };
        let ([year, month, day], [hour, minute, second]) = (numbers(date)?, numbers(time)?);
        let valid = year > 0
            && (1..=12).contains(&month)
            && (1..=31).contains(&day)
            && hour < 24
            && minute < 60
            && second <= 60;
        valid.then(|| Self {
            date: format!("{year:04}-{month:02}-{day:02}"),
            time: format!("{hour:02}-{minute:02}-{second:02}"),
        })
    }
}

pub fn is_photo(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

/// The dates of a photo, empty when it has none or cannot be read.
pub fn dates(path: &Path) -> Dates {
    File::open(path)
        .ok()
        .and_then(|mut file| read(&mut file))
        .unwrap_or_default()
}

fn read<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let head = bytes_at(file, 0, 12)?;
    match head.as_slice() {
        [0xff, 0xd8, ..] => jpeg(file),
        [0x89, b'P', b'N', b'G', ..] => png(file),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => webp(file),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => heif(file),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => tiff(file),
        _ => None,
    }
}

fn bytes_at<R: Read + Seek>(file: &mut R, offset: u64, length: u64) -> Option<Vec<u8>> {
    if length > MAX_BLOCK {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::new();
    let read = file.take(length).read_to_end(&mut bytes).ok()?;
    (read as u64 == length).then_some(bytes)
}

fn big(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |number, byte| (number << 8) | u64::from(*byte))
}

fn block(bytes: &[u8]) -> Option<Dates> {
    tiff(&mut Cursor::new(
        bytes.strip_prefix(b"Exif\0\0").unwrap_or(bytes),
    ))
}

fn jpeg<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let mut offset = 2;
    for _ in 0..MAX_STEPS {
        let head = bytes_at(file, offset, 4)?;
        if head[0] != 0xff {
            return None;
        }
        // Fill bytes may come before a marker.
        if head[1] == 0xff {
            offset += 1;
            continue;
        }
        let length = big(&head[2..4]);
        match head[1] {
            0xe1 => {
                let content = bytes_at(file, offset + 4, length.checked_sub(2)?)?;
                if content.starts_with(b"Exif\0\0") {
                    return block(&content);
                }
            }
            // The image starts, or the file ends.
            0xda | 0xd9 => return None,
            _ => {}
        }
        offset += 2 + length;
    }
    None
}

fn png<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let mut offset = 8;
    for _ in 0..MAX_STEPS {
        let head = bytes_at(file, offset, 8)?;
        let length = big(&head[..4]);
        match &head[4..] {
            b"eXIf" => return block(&bytes_at(file, offset + 8, length)?),
            b"IEND" => return None,
            _ => offset += 12 + length,
        }
    }
    None
}

fn webp<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let mut offset = 12;
    for _ in 0..MAX_STEPS {
        let head = bytes_at(file, offset, 8)?;
        let length = u64::from(u32::from_le_bytes(head[4..8].try_into().ok()?));
        if &head[..4] == b"EXIF" {
            return block(&bytes_at(file, offset + 8, length)?);
        }
        offset += 8 + length + length % 2;
    }
    None
}

/// The boxes in a range of the file, as type, start of the content and end.
fn boxes<R: Read + Seek>(file: &mut R, start: u64, end: u64) -> Vec<([u8; 4], u64, u64)> {
    let mut found = Vec::new();
    let mut offset = start;
    while offset + 8 <= end && found.len() < MAX_STEPS {
        let Some(head) = bytes_at(file, offset, 8) else {
            break;
        };
        let (mut length, mut content) = (big(&head[..4]), offset + 8);
        if length == 1 {
            let Some(long) = bytes_at(file, content, 8) else {
                break;
            };
            (length, content) = (big(&long), content + 8);
        } else if length == 0 {
            length = end - offset;
        }
        let Some(next) = offset
            .checked_add(length)
            .filter(|next| *next >= content && *next <= end)
        else {
            break;
        };
        found.push(([head[4], head[5], head[6], head[7]], content, next));
        offset = next;
    }
    found
}

/// Reads numbers one after the other, `None` past the end.
struct Numbers<'a>(&'a [u8]);

impl Numbers<'_> {
    fn next(&mut self, size: usize) -> Option<u64> {
        let (number, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(big(number))
    }
}

/// HEIC and AVIF list their items in `iinf` and tell where each one is in `iloc`.
fn heif<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let find = |boxes: Vec<([u8; 4], u64, u64)>, name: &[u8; 4]| {
        boxes.into_iter().find(|(kind, _, _)| kind == name)
    };
    let (_, start, end) = find(boxes(file, 0, end), b"meta")?;
    let inside = boxes(file, start + 4, end);
    let (_, start, stop) = find(inside.clone(), b"iinf")?;
    let wide = bytes_at(file, start, 1)?[0] > 0;
    let first = start + if wide { 8 } else { 6 };
    let mut item = None;
    for (_, start, stop) in boxes(file, first, stop) {
        let entry = bytes_at(file, start, stop - start)?;
        let mut numbers = Numbers(entry.get(4..)?);
        let id = numbers.next(if entry[0] == 2 { 2 } else { 4 })?;
        numbers.next(2)?;
        if numbers.0.starts_with(b"Exif") {
            item = Some(id);
            break;
        }
    }
    let (_, start, stop) = find(inside, b"iloc")?;
    let (offset, length) = located(&bytes_at(file, start, stop - start)?, item?)?;
    let content = bytes_at(file, offset, length)?;
    // The block starts with the distance of its TIFF header.
    let skip = usize::try_from(big(content.get(..4)?)).ok()?;
    block(content.get(4..)?.get(skip..)?)
}

/// Offset and length in the file of an item stored in one piece.
fn located(iloc: &[u8], wanted: u64) -> Option<(u64, u64)> {
    let version = *iloc.first()?;
    let mut numbers = Numbers(iloc.get(4..)?);
    let sizes = numbers.next(2)?;
    let size = |shift: u32| ((sizes >> shift) & 0xf) as usize;
    let (offset_size, length_size, base_size) = (size(12), size(8), size(4));
    let index_size = if version == 0 { 0 } else { size(0) };
    if [offset_size, length_size, base_size, index_size]
        .iter()
        .any(|size| !matches!(size, 0 | 4 | 8))
    {
        return None;
    }
    let id_size = if version < 2 { 2 } else { 4 };
    let count = numbers.next(id_size)?;
    for _ in 0..count {
        let id = numbers.next(id_size)?;
        let method = if version == 0 {
            0
        } else {
            numbers.next(2)? & 0xf
        };
        numbers.next(2)?;
        let base = numbers.next(base_size)?;
        let extents = numbers.next(2)?;
        let mut place = None;
        for _ in 0..extents {
            numbers.next(index_size)?;
            place = Some((numbers.next(offset_size)?, numbers.next(length_size)?));
        }
        if id == wanted {
            let (offset, length) = place.filter(|_| method == 0 && extents == 1)?;
            return Some((base.checked_add(offset)?, length));
        }
    }
    None
}

fn tiff<R: Read + Seek>(file: &mut R) -> Option<Dates> {
    let head = bytes_at(file, 0, 8)?;
    let order = match &head[..4] {
        [b'I', b'I', 42, 0] => Order::Little,
        [b'M', b'M', 0, 42] => Order::Big,
        _ => return None,
    };
    let main = entries(file, order, order.number(&head[4..8]))?;
    let details = main
        .iter()
        .find(|entry| entry.tag == EXIF_FOLDER)
        .and_then(|entry| entries(file, order, order.number(&entry.value)))
        .unwrap_or_default();
    let mut moment = |entries: &[Field], tag: u16| {
        let field = entries.iter().find(|entry| entry.tag == tag)?;
        (field.count >= 19)
            .then(|| bytes_at(file, order.number(&field.value), 19))
            .flatten()
            .and_then(|text| Moment::parse(&text))
    };
    Some(Dates {
        taken: moment(&details, TAKEN).or_else(|| moment(&details, DIGITIZED)),
        modified: moment(&main, MODIFIED),
    })
}

#[derive(Clone, Copy)]
enum Order {
    Little,
    Big,
}

impl Order {
    fn number(self, bytes: &[u8]) -> u64 {
        match self {
            Self::Big => big(bytes),
            Self::Little => bytes
                .iter()
                .rev()
                .fold(0, |number, byte| (number << 8) | u64::from(*byte)),
        }
    }
}

struct Field {
    tag: u16,
    count: u64,
    value: [u8; 4],
}

fn entries<R: Read + Seek>(file: &mut R, order: Order, offset: u64) -> Option<Vec<Field>> {
    let count = order.number(&bytes_at(file, offset, 2)?);
    let bytes = bytes_at(file, offset + 2, count * 12)?;
    let fields = bytes
        .as_chunks::<12>()
        .0
        .iter()
        .map(|entry| Field {
            tag: order.number(&entry[..2]) as u16,
            count: order.number(&entry[4..8]),
            value: [entry[8], entry[9], entry[10], entry[11]],
        })
        .collect();
    Some(fields)
}

#[cfg(test)]
#[path = "../../tests/unit/files/exif.rs"]
pub(crate) mod tests;
