//! A ZIP archive of a recording's tracks, laid out before a byte is sent (ADR-165).
//!
//! The tracks are compressed sound, so they are stored as they are. Their sizes and checksums are
//! known from the recording's sheet, which makes the archive's length known too: the browser can
//! show how far a download is, and nothing is written to the disk for it. Sizes beyond what the
//! original format holds use ZIP64.

use std::collections::HashSet;

/// A file to put into the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub crc32: u32,
}

/// The bytes around the files: each file follows the header of the same index, and `end` comes
/// last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub headers: Vec<Vec<u8>>,
    pub end: Vec<u8>,
    /// The archive's length in bytes.
    pub length: u64,
}

/// What a 32-bit field holds when the real value is in the ZIP64 part.
const BEYOND: u32 = u32::MAX;
/// Bit 11: names are UTF-8.
const UTF_8: u16 = 1 << 11;

/// Lays out an archive of `entries`, all with the time `at` (Unix milliseconds, shown as UTC).
pub fn layout(entries: &[Entry], at: i64) -> Layout {
    let (date, time) = dos_time(at);
    let mut headers = Vec::new();
    let mut directory = Vec::new();
    let mut offset = 0u64;
    for entry in entries {
        let big = entry.size >= u64::from(BEYOND);
        let far = offset >= u64::from(BEYOND);
        let name = entry.name.as_bytes();

        // What the local header and the directory have in common.
        let mut common = Vec::new();
        put16(&mut common, if big || far { 45 } else { 20 });
        put16(&mut common, UTF_8);
        put16(&mut common, 0); // stored
        put16(&mut common, time);
        put16(&mut common, date);
        put32(&mut common, entry.crc32);
        put32(&mut common, short(entry.size));
        put32(&mut common, short(entry.size));
        put16(&mut common, name.len() as u16);

        let mut header = b"PK\x03\x04".to_vec();
        header.extend(&common);
        let extra = zip64(big.then_some([entry.size, entry.size]).into_iter().flatten());
        put16(&mut header, extra.len() as u16);
        header.extend(name);
        header.extend(extra);

        directory.extend(b"PK\x01\x02");
        put16(&mut directory, 45);
        directory.extend(&common);
        let extra = zip64(
            big.then_some([entry.size, entry.size])
                .into_iter()
                .flatten()
                .chain(far.then_some(offset)),
        );
        put16(&mut directory, extra.len() as u16);
        put16(&mut directory, 0); // comment
        put16(&mut directory, 0); // disk
        put16(&mut directory, 0); // internal attributes
        put32(&mut directory, 0); // external attributes
        put32(&mut directory, short(offset));
        directory.extend(name);
        directory.extend(extra);

        offset += header.len() as u64 + entry.size;
        headers.push(header);
    }

    let (count, size) = (entries.len() as u64, directory.len() as u64);
    let mut end = directory;
    if offset >= u64::from(BEYOND) || size >= u64::from(BEYOND) || count >= u64::from(u16::MAX) {
        end.extend(b"PK\x06\x06");
        put64(&mut end, 44);
        put16(&mut end, 45);
        put16(&mut end, 45);
        put32(&mut end, 0);
        put32(&mut end, 0);
        put64(&mut end, count);
        put64(&mut end, count);
        put64(&mut end, size);
        put64(&mut end, offset);
        end.extend(b"PK\x06\x07");
        put32(&mut end, 0);
        put64(&mut end, offset + size);
        put32(&mut end, 1);
    }
    end.extend(b"PK\x05\x06");
    put16(&mut end, 0);
    put16(&mut end, 0);
    put16(&mut end, count.min(u64::from(u16::MAX)) as u16);
    put16(&mut end, count.min(u64::from(u16::MAX)) as u16);
    put32(&mut end, short(size));
    put32(&mut end, short(offset));
    put16(&mut end, 0);
    Layout {
        length: offset + end.len() as u64,
        headers,
        end,
    }
}

/// File names for `people`, in their order: each a name every system can store, none twice.
pub fn file_names<'a>(people: impl Iterator<Item = &'a str>, extension: &str) -> Vec<String> {
    let mut taken = HashSet::new();
    people
        .map(|person| {
            let base = storable(person);
            let mut name = base.clone();
            let mut number = 2;
            while !taken.insert(name.to_lowercase()) {
                name = format!("{base} ({number})");
                number += 1;
            }
            format!("{name}.{extension}")
        })
        .collect()
}

fn storable(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(60)
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    // Windows takes some names for devices, whatever follows a dot.
    let stem = cleaned.split('.').next().unwrap_or_default().trim_end();
    let lower = stem.to_lowercase();
    let device = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.ends_with(|c: char| c.is_ascii_digit()));
    match cleaned {
        "" => "speaker".to_owned(),
        name if device => format!("{stem}_{}", &name[stem.len()..]),
        name => name.to_owned(),
    }
}

fn zip64(values: impl Iterator<Item = u64>) -> Vec<u8> {
    let mut body = Vec::new();
    values.for_each(|value| put64(&mut body, value));
    if body.is_empty() {
        return body;
    }
    let mut extra = Vec::new();
    put16(&mut extra, 1);
    put16(&mut extra, body.len() as u16);
    extra.extend(body);
    extra
}

/// A value's 32-bit field: itself, or the mark that it is in the ZIP64 part.
fn short(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(BEYOND)
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, value: u64) {
    out.extend(value.to_le_bytes());
}

/// The date and the time the way ZIP stores them: from 1980 on, in steps of two seconds.
fn dos_time(at: i64) -> (u16, u16) {
    let at = time::OffsetDateTime::from_unix_timestamp(at.div_euclid(1000))
        .ok()
        .filter(|at| (1980..2108).contains(&at.year()));
    at.map_or((0x21, 0), |at| {
        let date =
            ((at.year() - 1980) as u16) << 9 | u16::from(u8::from(at.month())) << 5 | u16::from(at.day());
        let time = u16::from(at.hour()) << 11 | u16::from(at.minute()) << 5 | (u16::from(at.second()) / 2);
        (date, time)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn entry(name: &str, content: &[u8]) -> Entry {
        Entry {
            name: name.to_owned(),
            size: content.len() as u64,
            crc32: loreforge_recorder::crc32::of(content),
        }
    }

    fn archive(files: &[(&str, &[u8])], at: i64) -> Vec<u8> {
        let entries: Vec<Entry> = files.iter().map(|(name, content)| entry(name, content)).collect();
        let layout = layout(&entries, at);
        let mut bytes = Vec::new();
        for (header, (_, content)) in layout.headers.iter().zip(files) {
            bytes.extend(header);
            bytes.extend(*content);
        }
        bytes.extend(&layout.end);
        assert_eq!(bytes.len() as u64, layout.length);
        bytes
    }

    /// Python's reader checks the structure and every checksum.
    #[test]
    #[cfg(unix)]
    fn another_program_reads_the_archive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.zip");
        // 2027-01-01 19:30:42 UTC.
        let bytes = archive(
            &[
                ("Mira.ogg", b"one"),
                ("Jürgen.ogg", b""),
                ("Sela.ogg", &[7; 70_000]),
            ],
            1_798_831_842_000,
        );
        std::fs::write(&path, bytes).unwrap();
        let script = "import sys, zipfile\n\
                      z = zipfile.ZipFile(sys.argv[1])\n\
                      assert z.testzip() is None\n\
                      for i in z.infolist(): print(i.filename, i.file_size, *i.date_time)";
        let Ok(output) = std::process::Command::new("python3")
            .env("PYTHONIOENCODING", "utf-8")
            .args(["-I", "-c", script])
            .arg(&path)
            .output()
        else {
            eprintln!("skipped: no python3");
            return;
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "Mira.ogg 3 2027 1 1 19 30 42\nJürgen.ogg 0 2027 1 1 19 30 42\nSela.ogg 70000 2027 1 1 19 30 42\n"
        );
    }

    #[test]
    fn sizes_beyond_32_bits_are_in_the_zip64_part() {
        let size = 5 * 1024 * 1024 * 1024;
        let big = |name: &str| Entry {
            name: name.to_owned(),
            size,
            crc32: 1,
        };
        let layout = layout(&[big("a"), big("b")], 0);
        // Header, name, and a ZIP64 part with both sizes.
        assert_eq!(layout.headers[0].len(), 30 + 1 + 20);
        assert_eq!(layout.headers[0][31..35], [1, 0, 16, 0]);
        assert_eq!(layout.headers[0][35..43], size.to_le_bytes());
        // The second file's place doesn't fit either.
        let second = size + layout.headers[0].len() as u64;
        let found = layout.end.windows(8).any(|bytes| bytes == second.to_le_bytes());
        assert!(found);
        assert!(layout.end.windows(4).any(|bytes| bytes == b"PK\x06\x06"));
        assert!(layout.end.windows(4).any(|bytes| bytes == b"PK\x06\x07"));
        let around: usize = layout.headers.iter().map(Vec::len).sum();
        assert_eq!(layout.length, 2 * size + around as u64 + layout.end.len() as u64);
    }

    #[test]
    fn names_can_be_stored_everywhere_and_differ() {
        let names = [
            "Mira",
            "mira",
            "a/b\\c:d",
            "..",
            " ",
            "CON",
            "com1",
            "Aux.Mira",
            "Conrad",
            "Jürgen 🎲",
            "mira (2)",
        ];
        assert_eq!(
            file_names(names.into_iter(), "ogg"),
            [
                "Mira.ogg",
                "mira (2).ogg",
                "a_b_c_d.ogg",
                "speaker.ogg",
                "speaker (2).ogg",
                "CON_.ogg",
                "com1_.ogg",
                "Aux_.Mira.ogg",
                "Conrad.ogg",
                "Jürgen 🎲.ogg",
                "mira (2) (2).ogg"
            ]
        );
    }
}
