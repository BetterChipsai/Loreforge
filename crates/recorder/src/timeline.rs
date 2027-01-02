//! Puts what a speaker said at the right place in their track.
//!
//! Discord sends nothing while somebody is silent, so a track made of the packets alone would run
//! ahead of the others. Here every gap is filled with silence: all tracks of a recording begin at
//! the same moment and end at the same moment, and whoever speaks at 1:02:03 speaks there in
//! every track.

use std::io;
use std::time::{Duration, Instant};

use crate::ogg::{OggOpus, Storage};
use crate::opus::{self, SAMPLE_RATE};

/// The time of a recording, in samples since its start. It doesn't follow the computer's clock,
/// which may be set while the recording runs.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    since: Instant,
    before: u64,
}

impl Clock {
    /// Starts at `before` samples: 0, or more for a recording that goes on.
    pub fn starting_at(before: u64) -> Self {
        Self {
            since: Instant::now(),
            before,
        }
    }

    pub fn now(&self) -> u64 {
        self.before + samples(self.since.elapsed())
    }
}

/// A duration in samples.
pub fn samples(duration: Duration) -> u64 {
    (duration.as_nanos() * u128::from(SAMPLE_RATE) / 1_000_000_000) as u64
}

/// Samples in milliseconds.
pub fn millis(samples: u64) -> u64 {
    samples * 1_000 / SAMPLE_RATE
}

/// One packet of sound, in the order it was spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub user: u64,
    /// When it arrived, in samples since the start of the recording, with the network's delays
    /// evened out as far as possible.
    pub at: u64,
    /// Which stream of packets it belongs to. A speaker who reconnects starts a new one.
    pub stream: u64,
    /// The sender's own clock, in samples. It starts anywhere and wraps around.
    pub clock: u32,
    pub packet: Vec<u8>,
}

/// How far the sender's clock and the arrival may be apart while the clock is believed (150 ms).
/// Beyond that the clock stood still during a pause, as with some clients, and the arrival counts.
const NEAR: i64 = 7_200;
/// After this many packets in a row that came while the track was further ahead than [`NEAR`], one
/// of silence is left out.
const AHEAD: u32 = 50;

#[derive(Debug)]
pub struct Track<F> {
    ogg: OggOpus<F>,
    last: Option<Last>,
    spoken: u64,
    /// How many packets in a row came while the track was ahead of them.
    ahead: u32,
}

/// The packet before.
#[derive(Debug)]
struct Last {
    stream: u64,
    clock: u32,
    place: i64,
    length: i64,
}

impl<F: Storage> Track<F> {
    /// `spoken` is what was spoken before, in samples, for a track that goes on.
    pub fn new(ogg: OggOpus<F>, spoken: u64) -> Self {
        Self {
            ogg,
            last: None,
            spoken,
            ahead: 0,
        }
    }

    /// Writes a frame at its place. Something that isn't an Opus packet is left out.
    pub fn add(&mut self, frame: &Frame) -> io::Result<()> {
        let Some(length) = opus::samples(&frame.packet) else {
            return Ok(());
        };
        let written = self.ogg.samples() as i64;
        let mut place = self.place(frame).max(written);
        if self.is_surplus(frame, written) {
            // As if it had been written just before the end.
            place = written - length as i64;
        } else {
            self.silence_until(place as u64)?;
            self.ogg.push(&frame.packet, length)?;
            if !opus::is_silence(&frame.packet) {
                self.spoken += length;
            }
        }
        self.last = Some(Last {
            stream: frame.stream,
            clock: frame.clock,
            place,
            length: length as i64,
        });
        Ok(())
    }

    /// Whether a frame is left out. A microphone that is always open and whose clock runs fast makes
    /// a little more sound than there is time, and without a pause nothing else makes up for it.
    fn is_surplus(&mut self, frame: &Frame, written: i64) -> bool {
        if written - frame.at as i64 <= NEAR {
            self.ahead = 0;
            return false;
        }
        self.ahead += 1;
        let surplus = self.ahead > 2 * AHEAD || (self.ahead > AHEAD && opus::is_silence(&frame.packet));
        if surplus {
            self.ahead = 0;
        }
        surplus
    }

    fn place(&self, frame: &Frame) -> i64 {
        let at = frame.at as i64;
        let Some(last) = self.last.as_ref().filter(|last| last.stream == frame.stream) else {
            return at;
        };
        // The difference of two clocks that wrap around.
        let step = i64::from(frame.clock.wrapping_sub(last.clock) as i32);
        let expected = last.place + step;
        if step <= 0 || (at - expected).abs() > NEAR {
            at
        } else if step > last.length {
            // After a pause there is room to make up for a first packet that had come late.
            expected.min(at)
        } else {
            expected
        }
    }

    /// Fills the track with silence up to `samples`, but for a rest shorter than any packet.
    pub fn silence_until(&mut self, samples: u64) -> io::Result<()> {
        while let Some((packet, length)) = opus::silence(samples.saturating_sub(self.ogg.samples())) {
            self.ogg.push(&packet, length)?;
        }
        Ok(())
    }

    /// Samples in the track so far.
    pub fn samples(&self) -> u64 {
        self.ogg.samples()
    }

    /// Samples in which somebody spoke, so without the silence.
    pub fn spoken(&self) -> u64 {
        self.spoken
    }

    /// Bytes written so far.
    pub fn written(&self) -> u64 {
        self.ogg.written()
    }

    /// Makes the file hold everything up to now.
    pub fn flush(&mut self) -> io::Result<()> {
        self.ogg.flush()
    }

    /// Ends the track at `samples`.
    pub fn finish(mut self, samples: u64) -> io::Result<F> {
        self.silence_until(samples)?;
        self.ogg.finish()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// 20 ms of speech.
    const SPEECH: [u8; 4] = [0x78, 1, 2, 3];
    const STEP: u64 = 960;
    const SECOND: u64 = 48_000;

    struct Written {
        track: Track<Cursor<Vec<u8>>>,
        /// Where each frame of speech was put.
        places: Vec<u64>,
    }

    impl Written {
        fn new() -> Self {
            let ogg = OggOpus::create(Cursor::new(Vec::new()), 1, "", "").unwrap();
            Self {
                track: Track::new(ogg, 0),
                places: Vec::new(),
            }
        }

        fn add(&mut self, stream: u64, at: u64, clock: u32) -> u64 {
            let frame = Frame {
                user: 1,
                at,
                stream,
                clock,
                packet: SPEECH.to_vec(),
            };
            self.track.add(&frame).unwrap();
            self.places.push(self.track.samples() - STEP);
            self.track.samples() - STEP
        }
    }

    #[test]
    fn the_clock_counts_samples() {
        assert_eq!(samples(Duration::from_millis(1_500)), 72_000);
        assert_eq!(millis(72_000), 1_500);
        let clock = Clock::starting_at(SECOND);
        assert!((SECOND..2 * SECOND).contains(&clock.now()));
    }

    #[test]
    fn a_late_speaker_starts_with_silence() {
        let mut written = Written::new();
        assert_eq!(written.add(1, 90 * SECOND, 5), 90 * SECOND);
        assert_eq!(written.track.spoken(), STEP);
    }

    #[test]
    fn jitter_leaves_no_gaps_and_no_drift() {
        let mut written = Written::new();
        for index in 0..500u64 {
            // Up to 60 ms late, in a pattern.
            let late = (index * 7919) % 2_880;
            written.add(1, SECOND + index * STEP + late, (index * STEP) as u32);
        }
        let places = &written.places;
        assert!(places.windows(2).all(|pair| pair[1] - pair[0] == STEP));
        assert_eq!(written.track.spoken(), 500 * STEP);
    }

    #[test]
    fn the_clock_wraps_around() {
        let mut written = Written::new();
        let first = written.add(1, SECOND, u32::MAX - 100);
        let second = written.add(1, SECOND + STEP + 700, (u32::MAX - 100).wrapping_add(960));
        assert_eq!(second - first, STEP);
    }

    #[test]
    fn a_lost_packet_becomes_silence() {
        let mut written = Written::new();
        let first = written.add(1, SECOND, 0);
        // Three packets never arrived.
        let second = written.add(1, SECOND + 4 * STEP + 300, 4 * 960);
        assert_eq!(second - first, 4 * STEP);
    }

    #[test]
    fn a_pause_is_as_long_as_it_was_whether_or_not_the_clock_ran() {
        let mut running = Written::new();
        running.add(1, SECOND, 0);
        assert_eq!(running.add(1, 11 * SECOND + 500, 10 * 48_000), 11 * SECOND);

        let mut standing = Written::new();
        standing.add(1, SECOND, 0);
        // The clock only went on by one packet although ten seconds passed.
        assert_eq!(standing.add(1, 11 * SECOND, 960), 11 * SECOND);
        assert_eq!(
            standing.add(1, 11 * SECOND + STEP + 90, 1_920),
            11 * SECOND + STEP
        );
    }

    #[test]
    fn a_first_packet_that_came_late_is_made_up_for_in_the_next_pause() {
        let mut written = Written::new();
        // 100 ms late.
        written.add(1, SECOND + 4_800, 0);
        let after = written.add(1, 3 * SECOND, 2 * 48_000);
        assert_eq!(after, 3 * SECOND);
    }

    #[test]
    fn a_new_connection_has_a_clock_of_its_own() {
        let mut written = Written::new();
        written.add(1, SECOND, 1_000_000);
        assert_eq!(written.add(2, 5 * SECOND, 1_000_960), 5 * SECOND);
    }

    #[test]
    fn nothing_spoken_is_ever_dropped_or_moved_before_what_is_written() {
        let mut written = Written::new();
        for index in 0..10 {
            // Ten packets that all claim the same moment, each with a clock that jumps back.
            written.add(1, SECOND, 10_000 - index * 960);
        }
        assert_eq!(written.track.samples(), SECOND + 10 * STEP);
    }

    #[test]
    fn a_fast_clock_without_a_pause_stays_in_step() {
        let mut written = Written::new();
        // An hour at 100 ppm.
        for index in 0..180_000u64 {
            written.add(
                1,
                SECOND + index * STEP - index * STEP / 10_000,
                (index * STEP) as u32,
            );
        }
        let end = SECOND + 180_000 * STEP - 180_000 * STEP / 10_000;
        let ahead = written.track.samples() - end;
        assert!(ahead < NEAR as u64 + 2 * STEP, "{ahead}");
        let left_out = 180_000 - written.track.spoken() / STEP;
        assert!((8..=12).contains(&left_out), "{left_out}");
    }

    #[test]
    fn all_tracks_end_together() {
        let mut written = Written::new();
        written.add(1, SECOND + 37, 0);
        let length = 10 * SECOND;
        let bytes = written.track.finish(length).unwrap().into_inner();
        let samples = u64::from_le_bytes(
            bytes[bytes.len() - last_page(&bytes)..][6..14]
                .try_into()
                .unwrap(),
        );
        assert!(length - samples < opus::SHORTEST_SILENCE);
    }

    fn last_page(bytes: &[u8]) -> usize {
        let at = bytes.windows(4).rposition(|four| four == b"OggS").unwrap();
        bytes.len() - at
    }

    #[test]
    fn what_is_no_opus_packet_is_left_out() {
        let mut written = Written::new();
        let frame = Frame {
            user: 1,
            at: SECOND,
            stream: 1,
            clock: 0,
            packet: Vec::new(),
        };
        written.track.add(&frame).unwrap();
        assert_eq!(written.track.samples(), 0);
    }
}
