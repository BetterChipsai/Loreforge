//! The recordings on disk.
//!
//! Each has a folder of its own, named by its id, with one Ogg Opus file per speaker and
//! `session.json`, which says what they are. A recording that is running has no end in it.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use crate::ogg::OggOpus;
use crate::timeline::millis;

const SHEET: &str = "session.json";
const PARTIAL: &str = "session.json.partial";
/// A recording that is being removed.
const REMOVED: &str = "removed-";
/// The end of the name of a track that can't be used. Somebody may still rescue it by hand.
const DAMAGED: &str = "ogg.damaged";
/// A sheet lists a few dozen people at most.
const MAX_SHEET: u64 = 1024 * 1024;

/// A recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    pub id: Uuid,
    pub server: Place,
    pub channel: Place,
    /// Unix time in milliseconds.
    pub started_at: i64,
    /// Who used the command.
    pub started_by: String,
    /// `None` while it runs.
    pub ended_at: Option<i64>,
    /// `None` while it runs. It is written first: with a reason and no end, the recording was
    /// stopped and its files couldn't be finished yet.
    pub reason: Option<Reason>,
    /// How long every track is. 0 while it runs.
    pub duration_ms: u64,
    pub tracks: Vec<Track>,
    /// The channel in which everybody was told about it, for when the bot may not write in the
    /// voice channel itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_in: Option<Channel>,
}

/// The id of a channel on Discord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel(#[serde(with = "as_text")] pub u64);

/// A server or a channel on Discord.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    #[serde(with = "as_text")]
    pub id: u64,
    pub name: String,
}

/// What one person said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// The person's id on Discord.
    #[serde(with = "as_text")]
    pub user: u64,
    /// The name they had on the server.
    pub name: String,
    /// Bytes. 0 while the recording runs, like the checksum.
    pub size: u64,
    /// CRC-32, as in ZIP archives.
    pub crc32: u32,
    /// How long they spoke, without the silence.
    pub spoken_ms: u64,
}

impl Track {
    /// The name of its file.
    pub fn file(&self) -> String {
        format!("{}.ogg", self.user)
    }
}

/// Why a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Somebody stopped it.
    Stopped,
    /// Nobody was in the channel any more.
    Empty,
    /// It reached the longest time there is.
    TooLong,
    /// The disk was almost full, or couldn't be written.
    Disk,
    /// The bot was removed from the channel or the server.
    Removed,
    /// The connection to Discord couldn't be made again.
    Lost,
    /// Loreforge was stopped while it ran.
    Interrupted,
}

mod as_text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(id: &u64, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&id.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
        String::deserialize(from)?.parse().map_err(D::Error::custom)
    }
}

/// The folder of the recordings. Every call reads or writes files, so make them where that may
/// take a moment.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    /// The recordings that are being written. Every clone of the store knows them.
    in_use: Arc<Mutex<HashSet<Uuid>>>,
}

/// Keeps a recording from being ended by anybody else for as long as it is written.
#[derive(Debug)]
pub(crate) struct InUse {
    store: Store,
    id: Uuid,
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.store.in_use().remove(&self.id);
    }
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            in_use: Arc::default(),
        }
    }

    fn in_use(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.in_use.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a recording for writing.
    pub(crate) fn hold(&self, id: Uuid) -> InUse {
        self.in_use().insert(id);
        InUse {
            store: self.clone(),
            id,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// All recordings, the newest first. One that can't be read is left out and logged.
    pub fn list(&self) -> Vec<Recording> {
        let mut recordings: Vec<Recording> = match fs::read_dir(&self.dir) {
            Ok(entries) => entries
                .flatten()
                .filter_map(|entry| {
                    let id = Uuid::try_parse(entry.file_name().to_str()?).ok()?;
                    self.get(id)
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        recordings.sort_by_key(|recording| std::cmp::Reverse((recording.started_at, recording.id)));
        recordings
    }

    pub fn get(&self, id: Uuid) -> Option<Recording> {
        let path = self.folder(id).join(SHEET);
        let read = || -> io::Result<Recording> {
            let mut text = String::new();
            File::open(&path)?.take(MAX_SHEET).read_to_string(&mut text)?;
            let recording: Recording = serde_json::from_str(&text)?;
            if recording.id == id {
                Ok(recording)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "it describes another recording",
                ))
            }
        };
        match read() {
            Ok(recording) => Some(recording),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    warn!(recording = %id, "a recording can't be read: {err}");
                }
                None
            }
        }
    }

    /// Opens the sound of `user` in a recording.
    pub fn open(&self, id: Uuid, user: u64) -> io::Result<File> {
        File::open(self.track(id, user))
    }

    /// Removes a recording. `false` if there is none.
    pub fn remove(&self, id: Uuid) -> io::Result<bool> {
        let gone = self.dir.join(format!("{REMOVED}{}", id.simple()));
        // First out of the way, so that half a recording is never listed.
        match fs::rename(self.folder(id), &gone) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        }
        if let Err(err) = fs::remove_dir_all(&gone) {
            warn!(recording = %id, "a removed recording still takes up space until the next start: {err}");
        }
        Ok(true)
    }

    /// Ends the recordings that were cut off, and clears away what was being removed. A recording
    /// that was cut off within `patience` is left as it is, for the recorder to go on with, and so
    /// is one that is being written.
    pub fn tidy(&self, patience: Duration) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(REMOVED) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        for recording in self.unfinished() {
            // One that was stopped has nothing to wait for.
            if recording.reason.is_some() || self.age(&recording) >= patience {
                self.end(recording);
            }
        }
    }

    /// Recordings without an end that nobody is writing, the newest first.
    fn unfinished(&self) -> Vec<Recording> {
        let mut recordings = self.list();
        // Read after the list: a recording that began in between isn't in it.
        let in_use = self.in_use();
        recordings.retain(|recording| recording.ended_at.is_none() && !in_use.contains(&recording.id));
        recordings
    }

    /// The newest recording that was cut off, and how long ago that was. One that somebody stopped
    /// wasn't.
    pub(crate) fn cut_off(&self) -> Option<(Recording, Duration)> {
        let mut recordings = self.unfinished().into_iter();
        let recording = recordings.find(|recording| recording.reason.is_none())?;
        let age = self.age(&recording);
        Some((recording, age))
    }

    /// How long ago something was last written to a recording.
    fn age(&self, recording: &Recording) -> Duration {
        let written = |path: PathBuf| fs::metadata(path).and_then(|meta| meta.modified()).ok();
        let folder = self.folder(recording.id);
        let newest = recording
            .tracks
            .iter()
            .filter_map(|track| written(self.track(recording.id, track.user)))
            .chain(written(folder.join(SHEET)))
            .max();
        newest
            .and_then(|newest| SystemTime::now().duration_since(newest).ok())
            .unwrap_or_default()
    }

    /// Ends a recording that was cut off: every file gets a proper end, all at the same length. If
    /// that fails, it stays without an end, and [`Store::tidy`] tries again. One in which nobody
    /// spoke is removed.
    pub(crate) fn end(&self, mut recording: Recording) {
        let id = recording.id;
        let _in_use = self.hold(id);
        recording.reason.get_or_insert(Reason::Interrupted);
        let result = self.finish_files(&mut recording).and_then(|()| {
            if recording.tracks.is_empty() && !self.has_damaged(id) {
                self.remove(id).map(drop)
            } else {
                self.save(&recording)
            }
        });
        if let Err(err) = result {
            warn!(recording = %id, "a recording that was cut off can't be ended yet: {err}");
        }
    }

    fn finish_files(&self, recording: &mut Recording) -> io::Result<()> {
        let id = recording.id;
        let mut files = Vec::new();
        for track in std::mem::take(&mut recording.tracks) {
            if let Some(ogg) = self.rescue(id, track.user)? {
                files.push((track, ogg));
            }
        }
        let length = files.iter().map(|(_, ogg)| ogg.samples()).max().unwrap_or(0);
        for (track, ogg) in files {
            let spoken = track.spoken_ms * crate::opus::SAMPLE_RATE / 1_000;
            let file = crate::timeline::Track::new(ogg, spoken).finish(length)?;
            recording.tracks.push(self.measured(id, track, &file)?);
        }
        recording.duration_ms = millis(length);
        recording.ended_at = Some(recording.started_at + recording.duration_ms as i64);
        Ok(())
    }

    /// Opens a track to go on with. `None` if nothing in it can be used: then the recording does
    /// without it, and a damaged file is put aside.
    pub(crate) fn rescue(&self, id: Uuid, user: u64) -> io::Result<Option<OggOpus<File>>> {
        match self.reopen(id, user) {
            Ok(ogg) => Ok(Some(ogg)),
            Err(err) if matches!(err.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => {
                warn!(recording = %id, track = user, "a track can't be read and is left out: {err}");
                let track = self.track(id, user);
                let aside = match fs::metadata(&track) {
                    Ok(file) if file.len() == 0 => fs::remove_file(&track),
                    Ok(_) => fs::rename(&track, track.with_extension(DAMAGED)),
                    Err(err) => Err(err),
                };
                match aside {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                    _ => Ok(None),
                }
            }
            Err(err) => Err(err),
        }
    }

    fn has_damaged(&self, id: Uuid) -> bool {
        fs::read_dir(self.folder(id)).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(DAMAGED))
        })
    }

    /// Writes down the size and the checksum of a finished track.
    pub(crate) fn measured(&self, id: Uuid, mut track: Track, file: &File) -> io::Result<Track> {
        file.sync_all()?;
        let mut file = self.open(id, track.user)?;
        let mut crc = crate::crc32::Crc32::new();
        let mut buffer = vec![0; 256 * 1024];
        track.size = 0;
        loop {
            let length = file.read(&mut buffer)?;
            if length == 0 {
                break;
            }
            crc.update(&buffer[..length]);
            track.size += length as u64;
        }
        track.crc32 = crc.value();
        Ok(track)
    }

    /// Makes the folder of all recordings, if it isn't there.
    pub(crate) fn make_dir(&self) -> io::Result<()> {
        private_dir().recursive(true).create(&self.dir)
    }

    /// Makes the folder of a new recording and its sheet.
    pub(crate) fn begin(&self, recording: &Recording) -> io::Result<()> {
        self.make_dir()?;
        private_dir().create(self.folder(recording.id))?;
        self.save(recording)
    }

    /// Writes the sheet: to the side first, so there is always a whole one.
    pub(crate) fn save(&self, recording: &Recording) -> io::Result<()> {
        let folder = self.folder(recording.id);
        let partial = folder.join(PARTIAL);
        let _ = fs::remove_file(&partial);
        let mut file = private_file().write(true).create_new(true).open(&partial)?;
        file.write_all(&serde_json::to_vec_pretty(recording)?)?;
        // Without this, a power cut could leave an empty sheet behind.
        file.sync_all()?;
        drop(file);
        fs::rename(&partial, folder.join(SHEET))
    }

    pub(crate) fn create_track(&self, id: Uuid, user: u64) -> io::Result<File> {
        private_file()
            .read(true)
            .write(true)
            .create_new(true)
            .open(self.track(id, user))
    }

    pub(crate) fn reopen(&self, id: Uuid, user: u64) -> io::Result<OggOpus<File>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.track(id, user))?;
        OggOpus::reopen(file)
    }

    fn folder(&self, id: Uuid) -> PathBuf {
        self.dir.join(id.simple().to_string())
    }

    pub(crate) fn track(&self, id: Uuid, user: u64) -> PathBuf {
        self.folder(id).join(format!("{user}.ogg"))
    }
}

/// Only the account Loreforge runs as may look inside.
fn private_dir() -> DirBuilder {
    #[allow(unused_mut)]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
}

fn private_file() -> OpenOptions {
    #[allow(unused_mut)]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::timeline;

    /// A folder that is removed at the end of the test.
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new() -> Self {
            let path = std::env::temp_dir().join(format!("loreforge-recorder-{}", Uuid::now_v7()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn recording(started_at: i64, users: &[u64]) -> Recording {
        Recording {
            id: Uuid::now_v7(),
            server: Place {
                id: 1,
                name: "The table".to_owned(),
            },
            channel: Place {
                id: 2,
                name: "Voice".to_owned(),
            },
            started_at,
            started_by: "Mira".to_owned(),
            ended_at: None,
            reason: None,
            duration_ms: 0,
            tracks: users
                .iter()
                .map(|user| Track {
                    user: *user,
                    name: format!("Player {user}"),
                    size: 0,
                    crc32: 0,
                    spoken_ms: 20,
                })
                .collect(),
            told_in: None,
        }
    }

    /// Begins a recording whose tracks hold `seconds` of silence, and leaves it unfinished.
    fn begun(store: &Store, started_at: i64, tracks: &[(u64, u64)]) -> Recording {
        let users: Vec<u64> = tracks.iter().map(|(user, _)| *user).collect();
        let recording = recording(started_at, &users);
        store.begin(&recording).unwrap();
        for (user, seconds) in tracks {
            let file = store.create_track(recording.id, *user).unwrap();
            let ogg = OggOpus::create(file, 1, "", "").unwrap();
            let mut track = timeline::Track::new(ogg, 0);
            track.silence_until(seconds * 48_000).unwrap();
            track.flush().unwrap();
        }
        recording
    }

    #[test]
    fn recordings_are_listed_the_newest_first() {
        let folder = Folder::new();
        let store = Store::new(folder.0.join("recordings"));
        assert!(store.list().is_empty());
        let first = begun(&store, 1_000, &[(7, 1)]);
        let second = begun(&store, 2_000, &[]);
        fs::create_dir(folder.0.join("recordings/something-else")).unwrap();
        fs::create_dir(store.folder(Uuid::now_v7())).unwrap();
        assert_eq!(store.list(), [second.clone(), first.clone()]);
        assert_eq!(store.get(first.id), Some(first.clone()));
        assert_eq!(store.get(Uuid::now_v7()), None);
        assert!(store.open(first.id, 7).is_ok());
        assert!(store.open(first.id, 8).is_err());

        assert!(store.remove(first.id).unwrap());
        assert!(!store.remove(first.id).unwrap());
        assert_eq!(store.list(), [second]);
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_on_the_computer_can_listen() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = Folder::new();
        let store = Store::new(folder.0.join("recordings"));
        let recording = begun(&store, 1_000, &[(7, 1)]);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(store.dir()), 0o700);
        assert_eq!(mode(&store.folder(recording.id)), 0o700);
        assert_eq!(mode(&store.track(recording.id, 7)), 0o600);
        assert_eq!(mode(&store.folder(recording.id).join(SHEET)), 0o600);
    }

    #[test]
    fn a_recording_that_was_cut_off_gets_an_end() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let recording = begun(&store, 1_000, &[(7, 3), (8, 5)]);
        // A crash in the middle of a page.
        let mut file = OpenOptions::new()
            .append(true)
            .open(store.track(recording.id, 7))
            .unwrap();
        file.write_all(b"OggS\0half a page").unwrap();
        drop(file);
        fs::create_dir(folder.0.join("removed-1")).unwrap();

        store.tidy(Duration::from_secs(600));
        assert_eq!(store.get(recording.id).unwrap().ended_at, None, "still young");
        assert_eq!(store.cut_off().unwrap().0.id, recording.id);

        store.tidy(Duration::ZERO);
        let ended = store.get(recording.id).unwrap();
        assert_eq!(ended.duration_ms, 5_000);
        assert_eq!(ended.ended_at, Some(6_000));
        assert_eq!(ended.reason, Some(Reason::Interrupted));
        for track in &ended.tracks {
            let bytes = fs::read(store.track(recording.id, track.user)).unwrap();
            assert_eq!(track.size, bytes.len() as u64);
            assert_eq!(track.crc32, crate::crc32::of(&bytes));
            assert_eq!(track.spoken_ms, 20);
            assert_eq!(
                store.reopen(recording.id, track.user).unwrap().samples(),
                5 * 48_000
            );
        }
        assert!(store.cut_off().is_none());
        assert!(!folder.0.join("removed-1").exists());
    }

    #[test]
    fn what_cant_be_finished_yet_is_tried_again() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let mut recording = begun(&store, 1_000, &[(7, 3), (8, 5)]);
        recording.reason = Some(Reason::Stopped);
        store.save(&recording).unwrap();
        // Something is in the way that isn't the file's own fault.
        let (track, aside) = (store.track(recording.id, 7), folder.0.join("aside"));
        fs::rename(&track, &aside).unwrap();
        fs::create_dir(&track).unwrap();
        store.tidy(Duration::from_secs(600));
        assert_eq!(store.get(recording.id), Some(recording.clone()), "nobody is lost");
        assert!(store.cut_off().is_none(), "it was stopped, so it doesn't go on");

        fs::remove_dir(&track).unwrap();
        fs::rename(&aside, &track).unwrap();
        // Whoever writes it is left alone.
        let in_use = store.hold(recording.id);
        store.clone().tidy(Duration::ZERO);
        assert_eq!(store.get(recording.id).unwrap().ended_at, None);
        drop(in_use);

        store.tidy(Duration::from_secs(600));
        let ended = store.get(recording.id).unwrap();
        assert_eq!(ended.reason, Some(Reason::Stopped));
        assert_eq!((ended.ended_at, ended.tracks.len()), (Some(6_000), 2));
    }

    #[test]
    fn a_damaged_track_is_put_aside_and_an_empty_recording_removed() {
        let folder = Folder::new();
        let store = Store::new(&folder.0);
        let damaged = begun(&store, 1_000, &[(7, 3), (8, 5), (9, 1)]);
        fs::write(store.track(damaged.id, 7), b"not a page").unwrap();
        fs::remove_file(store.track(damaged.id, 9)).unwrap();
        let empty = begun(&store, 2_000, &[]);
        // A power cut right after the first word.
        let begun = begun(&store, 3_000, &[(7, 0)]);
        fs::write(store.track(begun.id, 7), b"").unwrap();
        store.tidy(Duration::ZERO);
        let ended = store.get(damaged.id).unwrap();
        assert_eq!(ended.tracks.iter().map(|t| t.user).collect::<Vec<_>>(), [8]);
        assert_eq!(ended.duration_ms, 5_000);
        assert!(store.folder(damaged.id).join("7.ogg.damaged").exists());
        assert!(!store.folder(empty.id).exists());
        assert!(!store.folder(begun.id).exists());
    }

    #[test]
    fn a_sheet_can_be_read_again() {
        let mut full = recording(1_798_761_600_000, &[u64::MAX]);
        full.told_in = Some(Channel(u64::MAX - 1));
        full.ended_at = Some(1_798_772_400_000);
        full.reason = Some(Reason::TooLong);
        let text = serde_json::to_string(&full).unwrap();
        assert!(
            text.contains("\"18446744073709551615\"")
                && text.contains("\"told_in\":\"18446744073709551614\"")
                && text.contains("\"too_long\""),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Recording>(&text).unwrap(), full);
    }
}
