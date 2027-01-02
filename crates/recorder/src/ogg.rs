//! Opus packets in an Ogg file (RFC 3533, RFC 7845): the format browsers, VLC and FFmpeg play.
//!
//! The packets are stored as Discord sent them, so nothing is decoded or encoded and no quality is
//! lost. A file is readable up to its last complete page at any moment, so a crash costs at most the
//! last second, and [`OggOpus::reopen`] goes on with a file that was cut off.

use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};

/// Pages are written at the latest after this many samples of sound (one second).
const PAGE_SAMPLES: u64 = 48_000;
/// A page holds at most this many lacing values.
const MAX_SEGMENTS: usize = 255;
const HEADER: usize = 27;
/// Where the flags of a page are.
const FLAGS: usize = 5;
const FIRST: u8 = 0x02;
const LAST: u8 = 0x04;

/// What a track is written to.
pub trait Storage: Read + Write + Seek {
    /// Shortens it to `length` bytes.
    fn cut(&mut self, length: u64) -> io::Result<()>;
}

impl Storage for File {
    fn cut(&mut self, length: u64) -> io::Result<()> {
        self.set_len(length)
    }
}

impl Storage for Cursor<Vec<u8>> {
    fn cut(&mut self, length: u64) -> io::Result<()> {
        self.get_mut()
            .truncate(usize::try_from(length).unwrap_or(usize::MAX));
        Ok(())
    }
}

/// The writer of one file.
#[derive(Debug)]
pub struct OggOpus<F> {
    file: F,
    serial: u32,
    page: u32,
    /// Samples in all packets so far, those of the open page included.
    samples: u64,
    /// Samples at the start of the open page.
    page_start: u64,
    lacing: Vec<u8>,
    data: Vec<u8>,
    written: u64,
}

impl<F: Storage> OggOpus<F> {
    /// Starts a file with its two headers. `title` and `artist` are what players show.
    pub fn create(file: F, serial: u32, title: &str, artist: &str) -> io::Result<Self> {
        let mut ogg = Self::new(file, serial);
        // Version 1, two channels, nothing to skip at the start, 48 kHz, no gain, one stream.
        let mut head = b"OpusHead\x01\x02\0\0".to_vec();
        head.extend(48_000u32.to_le_bytes());
        head.extend([0, 0, 0]);
        ogg.put(&head, 0);
        ogg.write_page(FIRST)?;
        let mut tags = b"OpusTags".to_vec();
        tags.extend(field("Loreforge"));
        tags.extend(2u32.to_le_bytes());
        tags.extend(field(&format!("TITLE={title}")));
        tags.extend(field(&format!("ARTIST={artist}")));
        ogg.put(&tags, 0);
        ogg.write_page(0)?;
        Ok(ogg)
    }

    fn new(file: F, serial: u32) -> Self {
        Self {
            file,
            serial,
            page: 0,
            samples: 0,
            page_start: 0,
            lacing: Vec::with_capacity(MAX_SEGMENTS),
            data: Vec::new(),
            written: 0,
        }
    }

    /// Goes on with a file that was cut off, or finished too early. What follows its last complete
    /// page is removed. A file that doesn't even have its headers is `InvalidData`.
    ///
    /// The pages are followed from the start of the file. Searching for the last one from its end
    /// would be quicker, but a speaker can put what looks like a page into a packet.
    pub fn reopen(mut file: F) -> io::Result<Self> {
        file.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::with_capacity(256 * 1024, &mut file);
        let mut end = 0;
        let mut bytes = Vec::new();
        let mut last: Option<(Page, Vec<u8>)> = None;
        while next_page(&mut reader, &mut bytes)? {
            let Some(page) = Page::read(&bytes) else { break };
            let (serial, number) = last.as_ref().map_or((page.serial, 0), |(before, _)| {
                (before.serial, before.number.wrapping_add(1))
            });
            if (page.serial, page.number) != (serial, number) {
                break;
            }
            end += page.length as u64;
            last = Some((page, std::mem::take(&mut bytes)));
        }
        let Some((page, mut bytes)) = last.filter(|(page, _)| page.number > 0) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "it holds no sound"));
        };
        file.cut(end)?;
        if bytes[FLAGS] & LAST != 0 {
            // Nothing may follow a page that says it is the last.
            bytes[FLAGS] &= !LAST;
            sign(&mut bytes);
            file.seek(SeekFrom::Start(end - page.length as u64))?;
            file.write_all(&bytes)?;
        }
        file.seek(SeekFrom::Start(end))?;
        let mut ogg = Self::new(file, page.serial);
        ogg.page = page.number.wrapping_add(1);
        ogg.samples = page.samples;
        ogg.page_start = page.samples;
        ogg.written = end;
        Ok(ogg)
    }

    /// Samples in the file so far: its length.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Bytes written so far.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Adds a packet of `samples`.
    pub fn push(&mut self, packet: &[u8], samples: u64) -> io::Result<()> {
        if self.lacing.len() + packet.len() / 255 + 1 > MAX_SEGMENTS {
            self.write_page(0)?;
        }
        self.put(packet, samples);
        if self.samples - self.page_start >= PAGE_SAMPLES {
            self.write_page(0)?;
        }
        Ok(())
    }

    /// Writes the open page, so that the file holds everything up to now.
    pub fn flush(&mut self) -> io::Result<()> {
        if !self.lacing.is_empty() {
            self.write_page(0)?;
        }
        self.file.flush()
    }

    /// Writes the last page and returns the file.
    pub fn finish(mut self) -> io::Result<F> {
        self.write_page(LAST)?;
        self.file.flush()?;
        Ok(self.file)
    }

    fn put(&mut self, packet: &[u8], samples: u64) {
        self.lacing.extend(std::iter::repeat_n(255, packet.len() / 255));
        self.lacing.push((packet.len() % 255) as u8);
        self.data.extend_from_slice(packet);
        self.samples += samples;
    }

    fn write_page(&mut self, flags: u8) -> io::Result<()> {
        let mut page = Vec::with_capacity(HEADER + self.lacing.len() + self.data.len());
        page.extend(b"OggS\0");
        page.push(flags);
        page.extend(self.samples.to_le_bytes());
        page.extend(self.serial.to_le_bytes());
        page.extend(self.page.to_le_bytes());
        page.extend([0; 4]);
        page.push(self.lacing.len() as u8);
        page.extend(&self.lacing);
        page.extend(&self.data);
        sign(&mut page);
        if let Err(err) = self.file.write_all(&page) {
            // Half a page may be there. The next try writes it again, in the same place.
            let _ = self.file.cut(self.written);
            let _ = self.file.seek(SeekFrom::Start(self.written));
            return Err(err);
        }
        self.written += page.len() as u64;
        self.page = self.page.wrapping_add(1);
        self.page_start = self.samples;
        self.lacing.clear();
        self.data.clear();
        Ok(())
    }
}

fn field(text: &str) -> Vec<u8> {
    let mut field = (text.len() as u32).to_le_bytes().to_vec();
    field.extend(text.as_bytes());
    field
}

/// The parts of a page's header that a reopened file needs.
struct Page {
    samples: u64,
    serial: u32,
    number: u32,
    length: usize,
}

impl Page {
    /// The page at the start of `bytes`, if it is complete and undamaged.
    fn read(bytes: &[u8]) -> Option<Self> {
        let segments = usize::from(*bytes.get(HEADER - 1)?);
        let lacing = bytes.get(HEADER..HEADER + segments)?;
        let length = HEADER + segments + lacing.iter().map(|size| usize::from(*size)).sum::<usize>();
        let mut page = bytes.get(..length)?.to_vec();
        let sum = u32::from_le_bytes(page[22..26].try_into().ok()?);
        page[22..26].fill(0);
        (checksum(&page) == sum).then_some(())?;
        Some(Self {
            samples: u64::from_le_bytes(page[6..14].try_into().ok()?),
            serial: u32::from_le_bytes(page[14..18].try_into().ok()?),
            number: u32::from_le_bytes(page[18..22].try_into().ok()?),
            length,
        })
    }
}

/// Reads the next page into `bytes`, whatever its checksum says. `false` at the end of the file, and
/// where no complete page follows.
fn next_page(reader: &mut impl Read, bytes: &mut Vec<u8>) -> io::Result<bool> {
    bytes.clear();
    let mut take = |bytes: &mut Vec<u8>, length: usize| -> io::Result<bool> {
        let read = reader.by_ref().take(length as u64).read_to_end(bytes)?;
        Ok(read == length)
    };
    if !take(bytes, HEADER)? || !bytes.starts_with(b"OggS") {
        return Ok(false);
    }
    let segments = usize::from(bytes[HEADER - 1]);
    if !take(bytes, segments)? {
        return Ok(false);
    }
    let length = bytes[HEADER..].iter().map(|size| usize::from(*size)).sum();
    take(bytes, length)
}

/// Writes the checksum of a page into it.
fn sign(page: &mut [u8]) {
    page[22..26].fill(0);
    let sum = checksum(page);
    page[22..26].copy_from_slice(&sum.to_le_bytes());
}

/// Ogg's checksum: CRC-32 with the polynomial 04C11DB7, most significant bit first.
fn checksum(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut index = 0;
        while index < 256 {
            let mut value = (index as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 0x8000_0000 == 0 {
                    value << 1
                } else {
                    (value << 1) ^ 0x04c1_1db7
                };
                bit += 1;
            }
            table[index] = value;
            index += 1;
        }
        table
    };
    bytes.iter().fold(0, |sum, byte| {
        (sum << 8) ^ TABLE[usize::from((sum >> 24) as u8 ^ byte)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus;

    const SILENCE: [u8; 3] = [0xf8, 0xff, 0xfe];

    /// Every page of a file, each with its flags and data.
    fn pages(mut bytes: &[u8]) -> Vec<(u8, Page, Vec<u8>)> {
        let mut pages = Vec::new();
        while !bytes.is_empty() {
            let page = Page::read(bytes).expect("a complete page");
            let segments = usize::from(bytes[26]);
            let data = bytes[HEADER + segments..page.length].to_vec();
            let (flags, length) = (bytes[FLAGS], page.length);
            pages.push((flags, page, data));
            bytes = &bytes[length..];
        }
        pages
    }

    #[test]
    fn a_file_has_headers_pages_of_a_second_and_an_end() {
        let mut ogg = OggOpus::create(Cursor::new(Vec::new()), 7, "Session 12", "Mira").unwrap();
        for _ in 0..120 {
            ogg.push(&SILENCE, 960).unwrap();
        }
        assert_eq!(ogg.samples(), 120 * 960);
        let bytes = ogg.finish().unwrap().into_inner();
        let pages = pages(&bytes);
        assert_eq!(pages.len(), 5);
        assert_eq!(pages[0].2[..8], *b"OpusHead");
        assert_eq!(pages[0].2.len(), 19);
        assert!(pages[1].2.ends_with(b"ARTIST=Mira"));
        assert_eq!(
            pages.iter().map(|page| page.0).collect::<Vec<_>>(),
            [FIRST, 0, 0, 0, LAST]
        );
        assert_eq!(
            pages.iter().map(|page| page.1.samples).collect::<Vec<_>>(),
            [0, 0, 48_000, 96_000, 115_200]
        );
        assert!(
            pages
                .iter()
                .enumerate()
                .all(|(number, page)| page.1.number == number as u32)
        );
        assert!(pages.iter().all(|page| page.1.serial == 7));
    }

    #[test]
    fn large_packets_are_split_into_segments() {
        let mut ogg = OggOpus::create(Cursor::new(Vec::new()), 1, "", "").unwrap();
        // 255 and 510 bytes need a closing segment of their own.
        for length in [254, 255, 510, 1_200] {
            ogg.push(&vec![0xfc; length], 960).unwrap();
        }
        for _ in 0..40 {
            ogg.push(&vec![0xfc; 2_000], 120).unwrap();
        }
        let bytes = ogg.finish().unwrap().into_inner();
        let pages = pages(&bytes);
        assert_eq!(
            pages[2..].iter().map(|page| page.2.len()).sum::<usize>(),
            2_219 + 80_000
        );
        assert_eq!(pages.len(), 4, "331 segments don't fit on one page");
    }

    #[test]
    fn a_file_that_was_cut_off_goes_on_after_its_last_whole_page() {
        let mut ogg = OggOpus::create(Cursor::new(Vec::new()), 9, "", "").unwrap();
        for _ in 0..125 {
            ogg.push(&SILENCE, 960).unwrap();
        }
        let whole = ogg.written();
        ogg.flush().unwrap();
        let mut bytes = ogg.file.into_inner();
        // The last page lost its end, as after a power cut.
        bytes.truncate(whole as usize + 40);
        let mut ogg = OggOpus::reopen(Cursor::new(bytes)).unwrap();
        assert_eq!(ogg.samples(), 96_000);
        assert_eq!(ogg.written(), whole);
        ogg.push(&SILENCE, 960).unwrap();
        let bytes = ogg.finish().unwrap().into_inner();
        let pages = pages(&bytes);
        assert_eq!(pages.last().unwrap().1.samples, 96_960);
        assert!(
            pages
                .iter()
                .enumerate()
                .all(|(number, page)| page.1.number == number as u32)
        );
    }

    #[test]
    fn a_file_without_sound_is_an_error() {
        let begun = OggOpus::create(Cursor::new(Vec::new()), 1, "", "").unwrap();
        let begun = begun.file.into_inner();
        // Only the first of the two headers.
        let half = begun[..Page::read(&begun).unwrap().length].to_vec();
        for bytes in [b"OggS but not really".to_vec(), Vec::new(), half] {
            let err = OggOpus::reopen(Cursor::new(bytes)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(OggOpus::reopen(Cursor::new(begun)).unwrap().samples(), 0);
    }

    #[test]
    fn a_page_inside_a_packet_is_not_taken_for_the_last_one() {
        let mut trap = OggOpus::new(Cursor::new(Vec::new()), 9);
        (trap.page, trap.samples) = (3, 1_000_000_000_000_000);
        trap.write_page(0).unwrap();
        let mut packet = vec![0xfc];
        packet.extend(trap.file.into_inner());

        let mut ogg = OggOpus::create(Cursor::new(Vec::new()), 9, "", "").unwrap();
        ogg.push(&packet, 960).unwrap();
        ogg.flush().unwrap();
        let (bytes, whole) = (ogg.file.into_inner(), ogg.written);
        let ogg = OggOpus::reopen(Cursor::new(bytes)).unwrap();
        assert_eq!((ogg.samples(), ogg.written()), (960, whole));
    }

    #[test]
    fn a_finished_file_can_go_on() {
        let mut ogg = OggOpus::create(Cursor::new(Vec::new()), 9, "", "").unwrap();
        ogg.push(&SILENCE, 960).unwrap();
        let bytes = ogg.finish().unwrap().into_inner();
        let mut ogg = OggOpus::reopen(Cursor::new(bytes)).unwrap();
        ogg.push(&SILENCE, 960).unwrap();
        let bytes = ogg.finish().unwrap().into_inner();
        let flags: Vec<u8> = pages(&bytes).iter().map(|page| page.0).collect();
        assert_eq!(flags, [FIRST, 0, 0, LAST]);
    }

    /// Takes `room` more bytes, then none until there is more room.
    struct Full {
        file: Cursor<Vec<u8>>,
        room: usize,
    }

    impl Read for Full {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.file.read(buffer)
        }
    }

    impl Seek for Full {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.room == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let written = self.file.write(&bytes[..bytes.len().min(self.room)])?;
            self.room -= written;
            Ok(written)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Storage for Full {
        fn cut(&mut self, length: u64) -> io::Result<()> {
            self.file.cut(length)
        }
    }

    #[test]
    fn a_page_that_was_half_written_is_written_again() {
        let file = Full {
            file: Cursor::new(Vec::new()),
            room: 200,
        };
        let mut ogg = OggOpus::create(file, 1, "", "").unwrap();
        ogg.push(&[0xfc; 500], 960).unwrap();
        assert!(ogg.flush().is_err());
        assert_eq!(ogg.file.file.get_ref().len() as u64, ogg.written());
        ogg.file.room = usize::MAX;
        ogg.flush().unwrap();
        let bytes = ogg.finish().unwrap().file.into_inner();
        assert_eq!(pages(&bytes).len(), 4);
    }

    #[test]
    fn silence_is_a_valid_packet() {
        assert_eq!(opus::samples(&SILENCE), Some(960));
    }
}
