//! Writes a recording to disk, on a thread of its own: a slow disk must not hold up the sound that
//! arrives.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use tracing::{error, warn};

use crate::ogg::OggOpus;
use crate::opus::SHORTEST_SILENCE;
use crate::store::{Channel, InUse, Place, Reason, Recording, Store, Track};
use crate::timeline::{self, Frame, millis, samples};

/// How often everything is written out, and so what a crash costs at most.
const FLUSH: Duration = Duration::from_secs(1);
/// How often the sheet is brought up to date while nothing else changes it.
const SHEET: Duration = Duration::from_secs(60);

enum Command {
    Name(u64, String),
    /// Where it is now, and where everybody was told.
    Place(Place, Option<Channel>),
    Frames(Vec<Frame>),
    Finish {
        reason: Reason,
        /// The length of the recording in samples.
        length: u64,
        done: oneshot::Sender<Option<Recording>>,
    },
}

/// The handle of the thread. Dropped without [`Writer::finish`], the recording stays open on disk,
/// to go on with later.
#[derive(Debug)]
pub(crate) struct Writer {
    commands: mpsc::Sender<Command>,
    /// How long each person has spoken, in milliseconds, or an error that ended the recording.
    progress: tokio::sync::watch::Receiver<Progress>,
    longest: u64,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Progress {
    pub tracks: Vec<Spoken>,
    pub failed: bool,
}

/// Somebody who has a track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    pub user: u64,
    pub name: String,
    pub spoken_ms: u64,
}

impl Writer {
    /// Begins a new recording, or goes on with one that was cut off.
    pub fn start(store: Store, recording: Recording, goes_on: bool) -> io::Result<Self> {
        let mut writing = Writing {
            names: BTreeMap::new(),
            tracks: BTreeMap::new(),
            _in_use: store.hold(recording.id),
            store,
            recording,
        };
        if goes_on {
            for track in &writing.recording.tracks {
                let spoken = samples(Duration::from_millis(track.spoken_ms));
                // Who has no usable file gets a new one, and everybody else's goes on.
                let Some(ogg) = writing.store.rescue(writing.recording.id, track.user)? else {
                    continue;
                };
                writing
                    .tracks
                    .insert(track.user, timeline::Track::new(ogg, spoken));
                writing.names.insert(track.user, track.name.clone());
            }
        } else {
            writing.store.begin(&writing.recording)?;
        }
        let longest = writing
            .tracks
            .values()
            .map(timeline::Track::samples)
            .max()
            .unwrap_or(0);
        let (commands, receiver) = mpsc::channel();
        let (sender, progress) = tokio::sync::watch::channel(Progress::default());
        let thread = std::thread::Builder::new()
            .name("recorder-writer".to_owned())
            .spawn(move || writing.run(&receiver, &sender))?;
        Ok(Self {
            commands,
            progress,
            longest,
            thread: Some(thread),
        })
    }

    /// The length of the longest track at the start, in samples.
    pub fn longest(&self) -> u64 {
        self.longest
    }

    /// What the person is called. Comes before their first frame.
    pub fn name(&self, user: u64, name: &str) {
        let _ = self.commands.send(Command::Name(user, name.to_owned()));
    }

    /// Writes down that the recording is in another channel, or where everybody was told of it.
    pub fn place(&self, channel: &Place, told_in: Option<Channel>) {
        let _ = self.commands.send(Command::Place(channel.clone(), told_in));
    }

    pub fn frames(&self, frames: Vec<Frame>) {
        let _ = self.commands.send(Command::Frames(frames));
    }

    pub fn progress(&self) -> tokio::sync::watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// Ends the recording at `length` samples. `None` if it couldn't be written.
    pub async fn finish(self, reason: Reason, length: u64) -> Option<Recording> {
        let (done, finished) = oneshot::channel();
        let _ = self.commands.send(Command::Finish { reason, length, done });
        finished.await.ok().flatten()
    }

    /// Writes everything out and leaves the recording open, to go on with after a restart.
    pub async fn pause(mut self) {
        let thread = self.thread.take();
        drop(self);
        if let Some(thread) = thread {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

struct Writing {
    store: Store,
    recording: Recording,
    names: BTreeMap<u64, String>,
    tracks: BTreeMap<u64, timeline::Track<File>>,
    _in_use: InUse,
}

impl Writing {
    fn run(mut self, commands: &mpsc::Receiver<Command>, progress: &tokio::sync::watch::Sender<Progress>) {
        let mut flushed = Instant::now();
        let mut saved = Instant::now();
        loop {
            let result = match commands.recv_timeout(FLUSH) {
                Ok(Command::Name(user, name)) => {
                    self.names.insert(user, name);
                    Ok(())
                }
                Ok(Command::Place(channel, told_in)) => {
                    self.recording.channel = channel;
                    self.recording.told_in = told_in;
                    self.save()
                }
                Ok(Command::Frames(frames)) => frames.iter().try_for_each(|frame| self.add(frame)),
                Ok(Command::Finish { reason, length, done }) => {
                    let _ = done.send(self.finish(reason, length));
                    return;
                }
                Err(RecvTimeoutError::Timeout) => Ok(()),
                Err(RecvTimeoutError::Disconnected) => {
                    if let Err(err) = self.flush().and_then(|()| self.save()) {
                        warn!("the last second of a recording couldn't be written: {err}");
                    }
                    return;
                }
            };
            let result = result.and_then(|()| {
                if flushed.elapsed() < FLUSH {
                    return Ok(());
                }
                flushed = Instant::now();
                self.flush()?;
                let tracks = self.spoken();
                progress.send_modify(|progress| progress.tracks = tracks);
                if saved.elapsed() >= SHEET {
                    saved = Instant::now();
                    self.save()?;
                }
                Ok(())
            });
            if let Err(err) = result
                && !progress.borrow().failed
            {
                // The recording is ended by whoever watches. What is on disk is kept.
                error!(recording = %self.recording.id, "a recording can't be written: {err}");
                progress.send_modify(|progress| progress.failed = true);
            }
        }
    }

    fn add(&mut self, frame: &Frame) -> io::Result<()> {
        if !self.tracks.contains_key(&frame.user) {
            let name = self
                .names
                .entry(frame.user)
                .or_insert_with(|| frame.user.to_string())
                .clone();
            let file = self.store.create_track(self.recording.id, frame.user)?;
            let serial = frame.user as u32 ^ (frame.user >> 32) as u32;
            let title = format!("{} ({})", self.recording.channel.name, self.recording.server.name);
            let ogg = OggOpus::create(file, serial, &title, &name)?;
            self.tracks.insert(frame.user, timeline::Track::new(ogg, 0));
            self.save()?;
        }
        match self.tracks.get_mut(&frame.user) {
            Some(track) => track.add(frame),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tracks.values_mut().try_for_each(timeline::Track::flush)
    }

    fn spoken(&self) -> Vec<Spoken> {
        let spoken = self.tracks.iter().map(|(user, track)| Spoken {
            user: *user,
            name: self.names.get(user).cloned().unwrap_or_default(),
            spoken_ms: millis(track.spoken()),
        });
        spoken.collect()
    }

    fn save(&mut self) -> io::Result<()> {
        self.recording.tracks = self
            .spoken()
            .into_iter()
            .map(|spoken| Track {
                user: spoken.user,
                name: spoken.name,
                size: 0,
                crc32: 0,
                spoken_ms: spoken.spoken_ms,
            })
            .collect();
        self.store.save(&self.recording)
    }

    fn finish(mut self, reason: Reason, length: u64) -> Option<Recording> {
        let id = self.recording.id;
        // A track may already be a little longer than the recording.
        let longest = self
            .tracks
            .values()
            .map(timeline::Track::samples)
            .max()
            .unwrap_or(0);
        // In steps of the shortest silence there is, so that every track can be exactly as long.
        let length = (length - length % SHORTEST_SILENCE).max(longest);
        // If the rest fails, the recording is known to have been stopped, and doesn't go on.
        self.recording.reason = Some(reason);
        if let Err(err) = self.save() {
            warn!(recording = %id, "the end of a recording couldn't be written down yet: {err}");
        }
        let spoken = self.spoken();
        let mut tracks = Vec::new();
        for ((user, track), spoken) in std::mem::take(&mut self.tracks).into_iter().zip(spoken) {
            let sheet = Track {
                user,
                name: spoken.name,
                size: 0,
                crc32: 0,
                spoken_ms: spoken.spoken_ms,
            };
            let ended = track
                .finish(length)
                .and_then(|file| self.store.measured(id, sheet, &file));
            match ended {
                Ok(track) => tracks.push(track),
                Err(err) => {
                    // `Store::tidy` tries again, when there may be room.
                    error!(recording = %id, track = user, "a track couldn't be ended: {err}");
                    return None;
                }
            }
        }
        self.recording.tracks = tracks;
        self.recording.duration_ms = millis(length);
        self.recording.ended_at = Some(self.recording.started_at + self.recording.duration_ms as i64);
        match self.store.save(&self.recording) {
            Ok(()) => Some(self.recording),
            Err(err) => {
                error!(recording = %id, "a recording couldn't be ended: {err}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Folder;
    use uuid::Uuid;

    const SECOND: u64 = 48_000;

    fn recording() -> Recording {
        let place = |id, name: &str| Place {
            id,
            name: name.to_owned(),
        };
        Recording {
            id: Uuid::now_v7(),
            server: place(1, "The table"),
            channel: place(2, "Voice"),
            started_at: 1_000_000,
            started_by: "Mira".to_owned(),
            ended_at: None,
            reason: None,
            duration_ms: 0,
            tracks: Vec::new(),
            told_in: None,
        }
    }

    fn frame(user: u64, at: u64) -> Frame {
        Frame {
            user,
            at,
            stream: user,
            clock: at as u32,
            packet: vec![0x78, 1, 2, 3],
        }
    }

    #[tokio::test]
    async fn every_speaker_gets_a_track_of_the_same_length() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let writer = Writer::start(store.clone(), recording(), false).unwrap();
        writer.name(7, "Mira");
        writer.name(8, "Tobin");
        writer.name(9, "Sela, who never speaks");
        writer.frames(vec![
            frame(7, SECOND),
            frame(8, 2 * SECOND),
            frame(7, SECOND + 960),
        ]);
        let ended = writer.finish(Reason::Stopped, 10 * SECOND).await.unwrap();

        assert_eq!(store.list(), std::slice::from_ref(&ended));
        assert_eq!(ended.duration_ms, 10_000);
        assert_eq!(ended.ended_at, Some(1_010_000));
        assert_eq!(ended.reason, Some(Reason::Stopped));
        let tracks: Vec<_> = ended
            .tracks
            .iter()
            .map(|t| (t.user, t.name.as_str(), t.spoken_ms))
            .collect();
        assert_eq!(tracks, [(7, "Mira", 40), (8, "Tobin", 20)]);
        for track in &ended.tracks {
            assert_eq!(store.reopen(ended.id, track.user).unwrap().samples(), 10 * SECOND);
        }
    }

    #[tokio::test]
    async fn a_recording_goes_on_after_a_restart() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let writer = Writer::start(store.clone(), recording(), false).unwrap();
        writer.name(7, "Mira");
        writer.frames(vec![frame(7, SECOND)]);
        let moved = Place {
            id: 3,
            name: "Upstairs".to_owned(),
        };
        writer.place(&moved, Some(Channel(5)));
        // Somebody else's file that a power cut left empty.
        writer.name(9, "Sela");
        writer.frames(vec![frame(9, SECOND)]);
        assert!(store.cut_off().is_none(), "it isn't cut off while it is written");
        writer.pause().await;
        let (cut_off, _) = store.cut_off().unwrap();
        assert_eq!((&cut_off.channel, cut_off.told_in), (&moved, Some(Channel(5))));
        std::fs::write(store.track(cut_off.id, 9), b"").unwrap();

        let (cut_off, age) = store.cut_off().unwrap();
        assert!(age < Duration::from_secs(60));
        assert_eq!(cut_off.tracks[0].spoken_ms, 20);
        let writer = Writer::start(store.clone(), cut_off, true).unwrap();
        writer.frames(vec![frame(7, 5 * SECOND)]);
        writer.name(8, "Tobin");
        writer.frames(vec![frame(8, 6 * SECOND)]);
        writer.name(9, "Sela");
        writer.frames(vec![frame(9, 6 * SECOND)]);
        let ended = writer.finish(Reason::Empty, 7 * SECOND).await.unwrap();
        let tracks: Vec<_> = ended
            .tracks
            .iter()
            .map(|t| (t.name.as_str(), t.spoken_ms))
            .collect();
        assert_eq!(tracks, [("Mira", 40), ("Tobin", 20), ("Sela", 20)]);
        assert_eq!(ended.duration_ms, 7_000);
    }

    #[tokio::test]
    async fn a_disk_that_cant_be_written_is_reported() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let recording = recording();
        let writer = Writer::start(store.clone(), recording.clone(), false).unwrap();
        store.remove(recording.id).unwrap();
        writer.frames(vec![frame(7, SECOND)]);
        let mut progress = writer.progress();
        let failed = progress.wait_for(|progress| progress.failed);
        tokio::time::timeout(Duration::from_secs(10), failed)
            .await
            .unwrap()
            .unwrap();
        assert!(writer.finish(Reason::Disk, SECOND).await.is_none());
    }
}
