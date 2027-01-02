//! From the packets of a call to the frames of its speakers: sorts them, evens out the network's
//! delays, finds out who sent them and decrypts them.
//!
//! Nobody is listening live, so everything waits for half a second here. That puts packets that
//! overtook each other back in order, and lets a packet that came late be placed by those after it.
//! Packets are decrypted as soon as possible, since the keys of who leaves are gone at once. Those
//! whose key isn't there yet wait longer: keys change whenever somebody joins or leaves, and the
//! sound can be faster than the news of it.

use std::collections::{BTreeMap, HashMap};

use super::rtp::Packet;
use crate::opus::{self, SAMPLE_RATE};
use crate::timeline::Frame;

/// How long every packet waits for those it overtook.
pub const DELAY: u64 = SAMPLE_RATE / 2;
/// How long a packet waits for its key.
const KEY_WAIT: u64 = 3 * SAMPLE_RATE;
/// How long a packet waits until it is known who sent it.
const NAME_WAIT: u64 = 10 * SAMPLE_RATE;
/// How many packets of one speaker may wait.
const MAX_WAITING: usize = 1_000;
/// How many unknown senders are kept apart.
const MAX_SPEAKERS: usize = 200;
/// A jump in the packets' numbers that can't be loss: the sender began anew.
const JUMP: i64 = 3_000;
/// The most one packet's clock can be ahead of the one before without a pause between them: 60 ms.
const STEP: i64 = 2_880;
/// So many packets in a row that can't be decrypted are no coincidence (0.8 seconds of speech).
const TROUBLE: u32 = 40;

/// The keys of the end-to-end encryption.
pub trait Keys {
    /// Goes up when a packet that couldn't be opened is worth another try.
    fn revision(&self) -> u64;
    /// Whether new keys are on their way.
    fn changing(&self) -> bool;
    /// The sound in a packet of `user`.
    fn open(&mut self, user: u64, frame: &[u8]) -> Option<Vec<u8>>;
    /// Who sent a packet, found out by whose key opens it, and the sound in it.
    fn who(&mut self, frame: &[u8]) -> Option<(u64, Vec<u8>)>;
}

#[derive(Debug, Default)]
pub struct Receiver {
    speakers: BTreeMap<u32, Speaker>,
    /// Whose packets are whose, as Discord says.
    names: HashMap<u32, u64>,
    streams: u64,
    /// Whether anybody's sound was decrypted since the last attempt to get new keys.
    heard: bool,
    /// The same since the connection began.
    ever_heard: bool,
}

/// One sender of packets.
#[derive(Debug)]
struct Speaker {
    user: Option<u64>,
    stream: u64,
    /// The newest number, counted on beyond 16 bits.
    newest: u64,
    /// Everything before this number was passed on or given up.
    next: u64,
    waiting: BTreeMap<u64, Waiting>,
    /// Packets in a row that couldn't be decrypted.
    failures: u32,
    /// New keys were asked for because of this speaker alone. They won't help.
    hopeless: bool,
    gone: bool,
}

#[derive(Debug)]
struct Waiting {
    arrived: u64,
    stream: u64,
    clock: u32,
    payload: Vec<u8>,
    state: State,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    New,
    /// Couldn't be opened with the keys of this revision.
    Closed(u64),
    Open,
}

impl Receiver {
    /// `connection` counts the connections of a recording, so that no two share a stream.
    pub fn new(connection: u32) -> Self {
        Self {
            streams: u64::from(connection) << 32,
            ..Self::default()
        }
    }

    /// Discord says that `ssrc` is `user`.
    pub fn name(&mut self, ssrc: u32, user: u64) {
        self.names.insert(ssrc, user);
        let Some(speaker) = self.speakers.get_mut(&ssrc) else {
            return;
        };
        speaker.gone = false;
        if speaker.user != Some(user) {
            if speaker.user.is_some() {
                // The number was given to somebody else. What waits belongs to the one before.
                speaker.waiting.clear();
                self.streams += 1;
                speaker.stream = self.streams;
            }
            speaker.user = Some(user);
            speaker.failures = 0;
            speaker.hopeless = false;
            for waiting in speaker.waiting.values_mut() {
                waiting.state = State::New;
            }
        }
    }

    /// `user` left the call.
    pub fn left(&mut self, user: u64) {
        self.names.retain(|_, name| *name != user);
        for speaker in self.speakers.values_mut() {
            speaker.gone |= speaker.user == Some(user);
        }
    }

    /// Takes a packet that arrived at `now`, in samples since the start of the recording.
    pub fn take(&mut self, packet: Packet, now: u64) {
        if !self.speakers.contains_key(&packet.ssrc) {
            if self.speakers.len() >= MAX_SPEAKERS {
                return;
            }
            self.streams += 1;
            let first = (1 << 32) + u64::from(packet.sequence);
            let speaker = Speaker {
                user: self.names.get(&packet.ssrc).copied(),
                stream: self.streams,
                newest: first,
                // A packet that was overtaken by the first one still counts.
                next: first - 100,
                waiting: BTreeMap::new(),
                failures: 0,
                hopeless: false,
                gone: false,
            };
            self.speakers.insert(packet.ssrc, speaker);
        }
        let Some(speaker) = self.speakers.get_mut(&packet.ssrc) else {
            return;
        };
        let step = i64::from(packet.sequence.wrapping_sub(speaker.newest as u16) as i16);
        let number = if step.abs() > JUMP {
            self.streams += 1;
            speaker.stream = self.streams;
            // After everything before, and still with the packet's own number in the lower half.
            (speaker.newest & !0xffff) + (2 << 16) + u64::from(packet.sequence)
        } else {
            speaker.newest.saturating_add_signed(step)
        };
        if number < speaker.next || speaker.waiting.contains_key(&number) {
            return;
        }
        speaker.newest = speaker.newest.max(number);
        if speaker.waiting.len() >= MAX_WAITING
            && let Some((dropped, _)) = speaker.waiting.pop_first()
        {
            speaker.next = dropped + 1;
        }
        speaker.waiting.insert(
            number,
            Waiting {
                arrived: now,
                stream: speaker.stream,
                clock: packet.clock,
                payload: packet.payload,
                state: State::New,
            },
        );
    }

    /// Decrypts what can be decrypted. Call it before the keys change, too.
    pub fn open(&mut self, keys: &mut impl Keys) {
        for speaker in self.speakers.values_mut() {
            self.heard |= speaker.open(keys);
        }
        self.ever_heard |= self.heard;
    }

    /// The frames that are complete at `now`, each speaker's in the order they spoke.
    pub fn frames(&mut self, now: u64, keys: &mut impl Keys) -> Vec<Frame> {
        self.open(keys);
        let frames = self
            .speakers
            .values_mut()
            .flat_map(|speaker| speaker.take_open(now, DELAY))
            .collect();
        self.speakers
            .retain(|_, speaker| !(speaker.gone && speaker.waiting.is_empty()));
        frames
    }

    /// Everything that can be opened, without waiting any longer.
    pub fn finish(mut self, keys: &mut impl Keys) -> Vec<Frame> {
        self.open(keys);
        let mut frames = Vec::new();
        for speaker in self.speakers.values_mut() {
            speaker.waiting.retain(|_, waiting| waiting.state == State::Open);
            frames.extend(speaker.take_open(u64::MAX, 0));
        }
        frames
    }

    /// Whether somebody speaks whose sound can't be decrypted, and new keys may help. Says so once
    /// per [`TROUBLE`] packets.
    ///
    /// As long as the others can be decrypted, the keys here are right, and the fault is that
    /// speaker's. One attempt is made for them, and then the others aren't disturbed any more.
    pub fn trouble(&mut self) -> bool {
        let mut trouble = false;
        for speaker in self.speakers.values_mut() {
            if speaker.failures < TROUBLE {
                continue;
            }
            speaker.failures = 0;
            if self.heard && speaker.hopeless {
                continue;
            }
            speaker.hopeless |= self.heard;
            trouble = true;
        }
        trouble
    }

    /// Whether anybody's sound was decrypted since the last [`Self::new_keys`].
    pub fn heard(&self) -> bool {
        self.heard
    }

    /// Whether anybody's sound was decrypted on this connection.
    pub fn ever_heard(&self) -> bool {
        self.ever_heard
    }

    /// New keys were asked for.
    pub fn new_keys(&mut self) {
        self.heard = false;
    }
}

impl Speaker {
    /// Whether any sound was decrypted.
    fn open(&mut self, keys: &mut impl Keys) -> bool {
        let revision = keys.revision();
        let changing = keys.changing();
        let mut heard = false;
        for waiting in self.waiting.values_mut() {
            if waiting.state == State::Open || waiting.state == State::Closed(revision) {
                continue;
            }
            // Silence is often sent without encryption, so it proves nothing.
            let silence = opus::is_silence(&waiting.payload);
            let opened = match self.user {
                Some(user) => keys.open(user, &waiting.payload),
                None if silence => None,
                None => keys.who(&waiting.payload).map(|(user, packet)| {
                    self.user = Some(user);
                    packet
                }),
            };
            match opened {
                Some(packet) => {
                    waiting.payload = packet;
                    waiting.state = State::Open;
                    if !silence {
                        self.failures = 0;
                        self.hopeless = false;
                        heard = true;
                    }
                }
                None => {
                    if waiting.state == State::New && self.user.is_some() && !changing {
                        self.failures += 1;
                    }
                    waiting.state = State::Closed(revision);
                }
            }
        }
        heard
    }

    /// Takes the packets from the front that are open, and drops those that waited too long.
    fn take_open(&mut self, now: u64, delay: u64) -> Vec<Frame> {
        let patience = if self.user.is_some() { KEY_WAIT } else { NAME_WAIT };
        let mut frames = Vec::new();
        while let Some(first) = self.waiting.first_entry() {
            let age = now.saturating_sub(first.get().arrived);
            let open = first.get().state == State::Open;
            if (open && age < delay) || (!open && age < patience) {
                break;
            }
            let number = *first.key();
            let at = self.evened_out(number);
            let Some(waiting) = self.waiting.remove(&number) else {
                break;
            };
            self.next = number + 1;
            if let Some(user) = self.user.filter(|_| open) {
                frames.push(Frame {
                    user,
                    at,
                    stream: waiting.stream,
                    clock: waiting.clock,
                    packet: waiting.payload,
                });
            }
        }
        frames
    }

    /// When packet `number` would have arrived without the network's delays: no later than any
    /// packet that was spoken right after it allows.
    fn evened_out(&self, number: u64) -> u64 {
        let mut packets = self.waiting.range(number..);
        let Some((mut before, first)) = packets.next() else {
            return 0;
        };
        let mut at = first.arrived;
        let mut clock = first.clock;
        let mut since = 0;
        for (number, waiting) in packets {
            let step = i64::from(waiting.clock.wrapping_sub(clock) as i32);
            let most = STEP * (number - before) as i64;
            if waiting.stream != first.stream || step <= 0 || step > most {
                break;
            }
            since += step as u64;
            at = at.min(waiting.arrived.saturating_sub(since));
            (before, clock) = (number, waiting.clock);
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = SAMPLE_RATE / 1_000;

    /// Every packet is `[user, epoch, text]`, and can be opened in the epochs listed here.
    #[derive(Default)]
    struct Epochs {
        epochs: Vec<u8>,
        revision: u64,
        changing: bool,
    }

    impl Epochs {
        fn add(&mut self, epoch: u8) {
            self.epochs.push(epoch);
            self.revision += 1;
        }
    }

    impl Keys for Epochs {
        fn revision(&self) -> u64 {
            self.revision
        }

        fn changing(&self) -> bool {
            self.changing
        }

        fn open(&mut self, user: u64, frame: &[u8]) -> Option<Vec<u8>> {
            if opus::is_silence(frame) {
                return Some(frame.to_vec());
            }
            (u64::from(frame[0]) == user && self.epochs.contains(&frame[1])).then(|| frame[2..].to_vec())
        }

        fn who(&mut self, frame: &[u8]) -> Option<(u64, Vec<u8>)> {
            // Epoch 0 stands for sound without encryption, which could be anybody's.
            let user = u64::from(frame[0]);
            self.open(user, frame)
                .filter(|_| frame[1] != 0)
                .map(|packet| (user, packet))
        }
    }

    fn keys() -> Epochs {
        Epochs {
            epochs: vec![1],
            ..Epochs::default()
        }
    }

    /// The packet with this number of a speaker whose clock started at 0.
    fn packet(ssrc: u32, number: u16, payload: &[u8]) -> Packet {
        Packet {
            sequence: number,
            clock: u32::from(number) * 960,
            ssrc,
            payload: payload.to_vec(),
        }
    }

    fn texts(frames: &[Frame]) -> Vec<(u64, String)> {
        frames
            .iter()
            .map(|frame| (frame.user, String::from_utf8_lossy(&frame.packet).into_owned()))
            .collect()
    }

    fn said(user: u64, text: &[&str]) -> Vec<(u64, String)> {
        text.iter().map(|text| (user, (*text).to_owned())).collect()
    }

    #[test]
    fn packets_come_out_in_order_and_once() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        for (number, text) in [
            (2, b"\x07\x01b"),
            (1, b"\x07\x01a"),
            (2, b"\x07\x01b"),
            (3, b"\x07\x01c"),
        ] {
            receiver.take(packet(100, number, text), 10);
        }
        assert!(receiver.frames(10 + DELAY - 1, &mut keys()).is_empty());
        let frames = receiver.frames(10 + DELAY, &mut keys());
        assert_eq!(texts(&frames), said(7, &["a", "b", "c"]));
        // Too late: its place was passed.
        receiver.take(packet(100, 0, b"\x07\x01z"), 20);
        assert!(receiver.finish(&mut keys()).is_empty());
    }

    #[test]
    fn the_numbers_wrap_around() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        for (number, text) in [(65_535, b"\x07\x01a"), (0, b"\x07\x01b"), (1, b"\x07\x01c")] {
            receiver.take(packet(100, number, text), 10);
        }
        assert_eq!(texts(&receiver.finish(&mut keys())), said(7, &["a", "b", "c"]));
    }

    #[test]
    fn a_sender_that_begins_anew_gets_a_new_stream() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        receiver.take(packet(100, 50_000, b"\x07\x01a"), 10);
        receiver.take(packet(100, 20, b"\x07\x01b"), 20);
        receiver.take(packet(100, 21, b"\x07\x01c"), 30);
        let frames = receiver.finish(&mut keys());
        assert_eq!(texts(&frames), said(7, &["a", "b", "c"]));
        assert_ne!(frames[0].stream, frames[1].stream);
        assert_eq!(frames[1].stream, frames[2].stream);
    }

    #[test]
    fn a_late_packet_is_placed_by_those_after_it() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        // The first was held up for 80 ms, the second for 60, and then it flows.
        for (number, late) in [(0, 80), (1, 60), (2, 40), (3, 20), (4, 0), (5, 0)] {
            let sent = 1_000 + 20 * u64::from(number);
            receiver.take(packet(100, number, b"\x07\x01a"), (sent + late) * MS);
        }
        let frames = receiver.finish(&mut keys());
        let places: Vec<u64> = frames.iter().map(|frame| frame.at / MS).collect();
        assert_eq!(places, [1_000, 1_020, 1_040, 1_060, 1_080, 1_100]);
    }

    #[test]
    fn a_pause_is_not_evened_out() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        receiver.take(packet(100, 0, b"\x07\x01a"), 1_000 * MS);
        // The clock went on by a whole second between two packets that arrived together.
        let mut after = packet(100, 1, b"\x07\x01b");
        after.clock = 48_000;
        receiver.take(after, 1_010 * MS);
        let frames = receiver.finish(&mut keys());
        assert_eq!(frames[0].at, 1_000 * MS);
        assert_eq!(frames[1].at, 1_010 * MS);
    }

    #[test]
    fn a_packet_waits_for_its_key() {
        let mut receiver = Receiver::new(0);
        let mut keys = keys();
        receiver.name(100, 7);
        receiver.take(packet(100, 1, b"\x07\x02a"), 0);
        receiver.take(packet(100, 2, b"\x07\x02b"), 0);
        assert!(receiver.frames(DELAY, &mut keys).is_empty());
        keys.add(2);
        assert_eq!(
            texts(&receiver.frames(DELAY + 1, &mut keys)),
            said(7, &["a", "b"])
        );

        // But not forever, and what comes after it isn't lost.
        receiver.take(packet(100, 3, b"\x07\x09x"), 0);
        receiver.take(packet(100, 4, b"\x07\x02c"), 0);
        assert!(receiver.frames(KEY_WAIT - 1, &mut keys).is_empty());
        assert_eq!(texts(&receiver.frames(KEY_WAIT, &mut keys)), said(7, &["c"]));
    }

    #[test]
    fn a_speaker_is_known_by_their_key_or_by_what_discord_says() {
        let mut receiver = Receiver::new(0);
        let mut keys = keys();
        keys.add(0);
        receiver.take(packet(200, 1, b"\x08\x01a"), 0);
        receiver.take(packet(300, 1, b"\x07\x00b"), 0);
        receiver.take(packet(400, 1, &[0xf8, 0xff, 0xfe]), 0);
        assert_eq!(texts(&receiver.frames(DELAY, &mut keys)), said(8, &["a"]));
        // 300 is named later, and its sound is still there.
        receiver.name(300, 7);
        assert_eq!(texts(&receiver.frames(DELAY + 1, &mut keys)), said(7, &["b"]));
        // Nobody ever says who 400 was.
        assert!(receiver.frames(NAME_WAIT, &mut keys).is_empty());
        assert!(receiver.speakers[&400].waiting.is_empty());
    }

    #[test]
    fn who_leaves_is_heard_to_the_end() {
        let mut receiver = Receiver::new(0);
        receiver.name(100, 7);
        receiver.take(packet(100, 1, b"\x07\x01a"), 0);
        receiver.left(7);
        assert_eq!(texts(&receiver.frames(DELAY, &mut keys())), said(7, &["a"]));
        assert!(receiver.speakers.is_empty());
        // And may come back under another number.
        receiver.name(101, 7);
        receiver.take(packet(101, 1, b"\x07\x01b"), DELAY);
        let frames = receiver.frames(2 * DELAY, &mut keys());
        assert_eq!(texts(&frames), said(7, &["b"]));
        assert_eq!(frames[0].stream, 2);
    }

    #[test]
    fn many_packets_without_a_key_are_trouble_but_not_while_keys_change() {
        let mut receiver = Receiver::new(0);
        let mut keys = keys();
        receiver.name(100, 7);
        for number in 0..TROUBLE as u16 {
            assert!(!receiver.trouble());
            receiver.take(packet(100, number, b"\x07\x05x"), 0);
            receiver.frames(DELAY, &mut keys);
        }
        assert!(receiver.trouble());
        assert!(!receiver.trouble(), "said once");

        keys.changing = true;
        for number in 100..200 {
            receiver.take(packet(100, number, b"\x07\x05x"), 0);
        }
        receiver.frames(DELAY, &mut keys);
        assert!(!receiver.trouble());
    }

    #[test]
    fn nobody_can_fill_the_memory() {
        let mut receiver = Receiver::new(0);
        for ssrc in 0..1_000 {
            receiver.take(packet(ssrc, 1, b"\x07\x05x"), 0);
        }
        assert_eq!(receiver.speakers.len(), MAX_SPEAKERS);
        for number in 0..5_000 {
            receiver.take(packet(1, number, b"\x07\x05x"), 0);
        }
        assert_eq!(receiver.speakers[&1].waiting.len(), MAX_WAITING);
    }
}
