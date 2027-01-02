//! The whole recorder against a stand-in for Discord (`fake`): somebody types `/record`, people
//! speak, and the files on disk hold what they said at the time they said it.

#![allow(clippy::unwrap_used)]

mod fake;

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use fake::call::Out;
use fake::{BOT, Discord, SERVER, TABLE, TAVERN, TEXT};
use loreforge_recorder::{
    Connection, Limits, LiveState, Net, Options, Reason, Recorder, Recording, Refusal, Refused, Store, Token,
    opus,
};
use serde_json::json;

const MIRA: u64 = 1;
const TOBIN: u64 = 2;
const SELA: u64 = 3;
const JUKEBOX: u64 = 4;

/// A recorder and the folder it writes to.
struct Table {
    discord: Discord,
    recorder: Option<Recorder>,
    store: Store,
    folder: PathBuf,
    limits: Limits,
    free: Arc<AtomicU64>,
    may_record: Arc<AtomicBool>,
}

impl Drop for Table {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn net(discord: &Discord) -> Net {
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    #[allow(clippy::disallowed_methods)]
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(tls.clone())
        .no_proxy()
        .build()
        .unwrap();
    Net::new(http, Arc::new(tls), &discord.api)
}

impl Table {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    /// Everything is set up, and the bot is online.
    async fn with(change: impl FnOnce(&mut Limits)) -> Self {
        let mut limits = Limits {
            empty: Duration::from_secs(60),
            answer: Duration::from_secs(3),
            ..Limits::default()
        };
        change(&mut limits);
        let folder = std::env::temp_dir().join(format!("loreforge-recorder-{}", uuid::Uuid::now_v7()));
        let mut table = Self {
            discord: Discord::start().await,
            recorder: None,
            store: Store::new(folder.join("recordings")),
            folder,
            limits,
            free: Arc::new(AtomicU64::new(u64::MAX)),
            may_record: Arc::new(AtomicBool::new(true)),
        };
        table.start();
        table.online().await;
        table
    }

    fn start(&mut self) {
        let free = Arc::clone(&self.free);
        let may_record = Arc::clone(&self.may_record);
        self.recorder = Some(Recorder::start(Options {
            net: net(&self.discord),
            token: Token::parse(fake::TOKEN).unwrap(),
            store: self.store.clone(),
            limits: self.limits,
            free_space: Arc::new(move || Some(free.load(Ordering::SeqCst))),
            may_record: Arc::new(move || may_record.load(Ordering::SeqCst)),
        }));
    }

    fn recorder(&self) -> &Recorder {
        self.recorder.as_ref().unwrap()
    }

    async fn online(&self) {
        self.status("the bot is online", |status| {
            status.connection == Connection::Online
                && status.servers.iter().any(|server| server.commands == Some(true))
        })
        .await;
    }

    async fn status(&self, what: &str, is: impl FnMut(&loreforge_recorder::Status) -> bool) {
        let mut status = self.recorder().watch();
        let reached = tokio::time::timeout(Duration::from_secs(15), status.wait_for(is))
            .await
            .is_ok();
        assert!(reached, "never happened: {what}. {:#?}", self.recorder().status());
    }

    /// Mira and Tobin are in the channel, and Mira starts the recording.
    async fn recording(&self) {
        for user in [MIRA, TOBIN] {
            self.discord.joins(user, TABLE);
        }
        self.discord.types(MIRA, "record");
        self.settled().await;
        self.runs().await;
    }

    async fn runs(&self) {
        self.status("the recording runs", |status| {
            status
                .recording
                .as_ref()
                .is_some_and(|live| live.state == LiveState::Recording)
        })
        .await;
    }

    /// The bot wrote something with `text` in it.
    async fn says(&self, text: &str) {
        self.discord
            .until(text, |world| world.said().iter().any(|said| said.contains(text)))
            .await;
    }

    async fn settled(&self) {
        self.discord
            .until("everybody has the keys", |world| world.call.settled())
            .await;
    }

    /// The people say so many packets, all at once.
    async fn talk(&self, users: &[u64], from: u8, packets: u8) {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        for number in from..from + packets {
            tick.tick().await;
            for user in users {
                self.discord.world().call.say(*user, &speech(*user, number), 0);
            }
        }
    }

    /// Waits for the end of the recording and returns it.
    async fn ended(&self) -> Recording {
        self.status("the recording ended", |status| status.recording.is_none())
            .await;
        let recording = self.store.list().into_iter().next().unwrap();
        assert!(recording.ended_at.is_some(), "{recording:#?}");
        recording
    }

    /// Waits until a recording that was cut off has its end, and returns it.
    async fn interrupted(&self) -> Recording {
        for _ in 0..500 {
            let recording = self.store.list().remove(0);
            if recording.ended_at.is_some() {
                assert_eq!(recording.reason, Some(Reason::Interrupted));
                return recording;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it never ended: {:#?}", self.store.list());
    }

    async fn stopped(&self) -> Recording {
        self.written().await;
        self.discord.types(MIRA, "stop");
        self.ended().await
    }

    /// What was said last is on its way.
    async fn written(&self) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    /// What somebody said, each packet with the sample at which it stands in the file.
    fn heard(&self, recording: &Recording, user: u64) -> Vec<(u64, u8)> {
        let mut bytes = Vec::new();
        self.store
            .open(recording.id, user)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        let mut at = 0;
        let mut heard = Vec::new();
        for packet in packets(&bytes).iter().skip(2) {
            if packet.len() > 3 {
                assert_eq!(packet, &speech(user, packet[2]));
                heard.push((at, packet[2]));
            }
            at += opus::samples(packet).unwrap();
        }
        assert_eq!(
            at * 1_000 / 48_000,
            recording.duration_ms,
            "every track is as long as the recording"
        );
        heard
    }

    fn numbers(&self, recording: &Recording, user: u64) -> Vec<u8> {
        self.heard(recording, user)
            .iter()
            .map(|(_, number)| *number)
            .collect()
    }
}

/// A packet of 20 ms that says whose it is and which. Long enough for the end-to-end encryption.
fn speech(user: u64, number: u8) -> Vec<u8> {
    let mut packet = vec![0x78, user as u8, number];
    packet.extend((0..60).map(|n| n ^ number));
    packet
}

/// The packets in an Ogg file.
fn packets(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = vec![Vec::new()];
    while !bytes.is_empty() {
        assert_eq!(&bytes[..4], b"OggS");
        let segments = usize::from(bytes[26]);
        let (lacing, mut data) = bytes[27..].split_at(segments);
        for length in lacing {
            let (segment, rest) = data.split_at(usize::from(*length));
            packets.last_mut().unwrap().extend(segment);
            if *length < 255 {
                packets.push(Vec::new());
            }
            data = rest;
        }
        bytes = data;
    }
    packets.pop();
    packets
}

fn all(from: u8, to: u8) -> Vec<u8> {
    (from..to).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_recorded_one_file_per_person() {
    let table = Table::new().await;
    let begun = Instant::now();
    table.recording().await;
    table.talk(&[MIRA], 0, 50).await;
    table.talk(&[MIRA, TOBIN], 50, 50).await;
    let recording = table.stopped().await;
    let took = begun.elapsed();

    assert_eq!(recording.reason, Some(Reason::Stopped));
    assert_eq!(
        (recording.server.id, recording.server.name.as_str()),
        (SERVER, "The table")
    );
    assert_eq!(
        (recording.channel.id, recording.channel.name.as_str()),
        (TABLE, "The round table")
    );
    assert_eq!(recording.started_by, "Mira");
    assert!(u128::from(recording.duration_ms) < took.as_millis());
    let names: Vec<_> = recording
        .tracks
        .iter()
        .map(|track| (track.user, track.name.as_str()))
        .collect();
    assert_eq!(names, [(MIRA, "Mira"), (TOBIN, "Tobin")]);
    assert_eq!(recording.tracks[0].spoken_ms, 2_000);
    assert_eq!(recording.tracks[1].spoken_ms, 1_000);

    let mira = table.heard(&recording, MIRA);
    let tobin = table.heard(&recording, TOBIN);
    assert_eq!(
        mira.iter().map(|(_, number)| *number).collect::<Vec<_>>(),
        all(0, 100)
    );
    assert_eq!(
        tobin.iter().map(|(_, number)| *number).collect::<Vec<_>>(),
        all(50, 100)
    );
    // What was said without a pause stands without a gap.
    assert!(
        mira.windows(2).all(|pair| pair[1].0 - pair[0].0 == 960),
        "{mira:?}"
    );
    // What was said at the same time stands at the same place, give or take 40 ms.
    let (together, _) = mira[50];
    assert!(
        together.abs_diff(tobin[0].0) < 48 * 40,
        "{together} and {}",
        tobin[0].0
    );

    let world = table.discord.world();
    let said = world.said();
    assert!(
        said.iter().any(|text| text.contains("**Recording <#201>**")),
        "{said:#?}"
    );
    assert!(
        said.iter()
            .any(|text| text.contains("<@1> stopped the recording.")),
        "{said:#?}"
    );
    assert!(
        said.iter()
            .any(|text| text.contains("The recording ended") && text.contains("(2 files)")),
        "{said:#?}"
    );
    // The announcement is in the channel of the command and in that of the call.
    let posted: Vec<_> = world
        .requests
        .iter()
        .filter(|r| r.path == format!("/channels/{TABLE}/messages"))
        .collect();
    assert_eq!(posted.len(), 1, "{posted:#?}");
    let nicks: Vec<_> = world
        .requests
        .iter()
        .filter(|r| r.path.ends_with("/members/@me"))
        .map(|r| r.body["nick"].clone())
        .collect();
    assert_eq!(nicks, [json!("[REC] Scribe"), json!(null)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_may_be_the_one_who_changes_the_keys() {
    let table = Table::new().await;
    table.discord.world().call.bot_commits = true;
    table.discord.joins(MIRA, TABLE);
    table.discord.types(MIRA, "record");
    table.settled().await;
    table.talk(&[MIRA], 0, 10).await;
    table.discord.joins(TOBIN, TABLE);
    table.settled().await;
    table.talk(&[MIRA, TOBIN], 10, 10).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
    assert_eq!(table.numbers(&recording, TOBIN), all(10, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn people_come_and_go() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA, TOBIN], 0, 20).await;
    table.discord.joins(SELA, TABLE);
    table.talk(&[MIRA, TOBIN], 20, 20).await;
    table.settled().await;
    table.talk(&[MIRA, SELA], 40, 20).await;
    table.discord.leaves(TOBIN);
    table.talk(&[MIRA, SELA], 60, 20).await;
    table.settled().await;
    table.discord.joins(TOBIN, TABLE);
    table.settled().await;
    table.talk(&[MIRA, TOBIN, SELA], 80, 20).await;
    let recording = table.stopped().await;

    assert_eq!(table.numbers(&recording, MIRA), all(0, 100));
    assert_eq!(
        table.numbers(&recording, TOBIN),
        [all(0, 40), all(80, 100)].concat()
    );
    assert_eq!(table.numbers(&recording, SELA), all(40, 100));
    // Whoever comes later is told, once.
    let world = table.discord.world();
    let told: Vec<_> = world
        .said()
        .into_iter()
        .filter(|text| text.contains("is being recorded."))
        .collect();
    assert_eq!(
        told.iter().filter(|text| text.starts_with("<@3> ")).count(),
        1,
        "{told:#?}"
    );
    assert!(!told.iter().any(|text| text.starts_with("<@2> ")), "{told:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_end_to_end_encryption_is_recorded_too() {
    let table = Table::new().await;
    table.discord.world().call.encrypted = false;
    table.recording().await;
    table.talk(&[MIRA, TOBIN], 0, 20).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
    assert_eq!(table.numbers(&recording, TOBIN), all(0, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn whose_sound_it_is_shows_in_the_keys() {
    let table = Table::new().await;
    table.discord.world().call.names_speakers = false;
    table.recording().await;
    table.talk(&[MIRA, TOBIN], 0, 20).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
    assert_eq!(table.numbers(&recording, TOBIN), all(0, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_connection_loses_nothing() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.discord.world().call.to_bot(Out::Break);
    table.discord.world().break_gateway();
    table.talk(&[MIRA], 20, 80).await;
    table
        .discord
        .until("both connections are back", |world| world.resumes == 2)
        .await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 100));
    let world = table.discord.world();
    assert_eq!((world.voice_connections, world.identifies), (1, 1));
}

/// Discord does this every few hours.
#[tokio::test(flavor = "multi_thread")]
async fn a_goodbye_of_the_gateway_changes_nothing() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.discord.world().close_gateway(1001);
    table.talk(&[MIRA], 20, 80).await;
    table
        .discord
        .until("the gateway is back", |world| world.resumes == 1)
        .await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 100));
    let world = table.discord.world();
    assert_eq!((world.voice_connections, world.identifies), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_session_brings_the_bot_back_into_the_call() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.discord.world().lose_gateway_session();
    table
        .discord
        .until("the bot is back", |world| {
            world.identifies == 2 && world.voice_connections == 2
        })
        .await;
    table.settled().await;
    table.runs().await;
    table.talk(&[MIRA, TOBIN], 20, 20).await;
    let recording = table.stopped().await;
    assert_eq!(recording.reason, Some(Reason::Stopped));
    assert_eq!(table.numbers(&recording, MIRA), all(0, 40));
    assert_eq!(table.numbers(&recording, TOBIN), all(20, 40));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_discord_ended_is_joined_again() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    table.discord.world().call.to_bot(Out::Close(4006));
    table
        .discord
        .until("the bot is back", |world| world.voice_connections == 2)
        .await;
    table.settled().await;
    table.talk(&[MIRA, TOBIN], 20, 20).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 40));
    assert_eq!(table.numbers(&recording, TOBIN), all(20, 40));
    let heard = table.heard(&recording, MIRA);
    assert!(
        heard[20].0 - heard[19].0 > 48_000,
        "the time without a connection is silence: {heard:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_can_move_to_another_server() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    table.discord.world().names_voice_server();
    table
        .discord
        .until("the bot moved", |world| world.voice_connections == 2)
        .await;
    table.settled().await;
    table.talk(&[MIRA], 20, 20).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 40));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_welcome_is_asked_for_again() {
    let table = Table::new().await;
    table.discord.world().call.broken_welcomes = 1;
    table.recording().await;
    table.talk(&[MIRA, TOBIN], 0, 20).await;
    let recording = table.stopped().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
    assert_eq!(table.numbers(&recording, TOBIN), all(0, 20));
}

/// However long somebody can't be decrypted, everybody else is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn one_voice_that_cant_be_decrypted_doesnt_cut_off_the_others() {
    let table = Table::with(|limits| limits.answer = Duration::from_secs(1)).await;
    table.discord.world().call.garbled.insert(TOBIN);
    table.recording().await;
    table.talk(&[MIRA, TOBIN], 0, 250).await;
    let recording = table.stopped().await;
    // New keys cost a moment, in which the bot is out of the encryption.
    let heard = table.numbers(&recording, MIRA);
    assert!(
        heard.starts_with(&all(0, 20)) && heard.ends_with(&all(100, 250)),
        "{heard:?}"
    );
    assert_eq!(recording.tracks.len(), 1);
    let world = table.discord.world();
    assert_eq!(world.voice_connections, 1);
    assert_eq!(world.call.lost, 1, "new keys were asked for, once");
}

/// It takes a while until the others let the bot into the encryption, and they speak meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_welcome_is_waited_for() {
    let table = Table::new().await;
    table.discord.world().call.holds_welcome = true;
    for user in [MIRA, TOBIN] {
        table.discord.joins(user, TABLE);
    }
    table.discord.types(MIRA, "record");
    table.runs().await;
    table.talk(&[MIRA, TOBIN], 0, 100).await;
    table.discord.world().call.hand_over();
    table.settled().await;
    table.talk(&[MIRA, TOBIN], 100, 20).await;
    let recording = table.stopped().await;
    for user in [MIRA, TOBIN] {
        assert!(table.numbers(&recording, user).ends_with(&all(100, 120)));
    }
    let world = table.discord.world();
    assert_eq!((world.call.lost, world.voice_connections), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn music_is_not_recorded() {
    let table = Table::new().await;
    table.discord.joins(JUKEBOX, TABLE);
    table.recording().await;
    table.talk(&[MIRA, JUKEBOX], 0, 20).await;
    let recording = table.stopped().await;
    assert_eq!(recording.tracks.len(), 1);
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_button_stops_it_but_only_from_inside() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 5).await;
    table.discord.joins(SELA, TAVERN);
    table.discord.presses_stop(SELA);
    table
        .discord
        .until("Sela is refused", |world| {
            world.said().iter().any(|text| text.starts_with("Only people in"))
        })
        .await;
    assert!(table.recorder().status().recording.is_some());
    table.discord.presses_stop(TOBIN);
    assert_eq!(table.ended().await.reason, Some(Reason::Stopped));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_when_nobody_is_left() {
    let table = Table::with(|limits| limits.empty = Duration::from_secs(1)).await;
    table.recording().await;
    table.talk(&[MIRA], 0, 5).await;
    table.discord.leaves(MIRA);
    table.discord.leaves(TOBIN);
    assert_eq!(table.ended().await.reason, Some(Reason::Empty));
    assert!(!table.discord.world().server().voice.contains_key(&BOT));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_when_it_is_too_long() {
    let table = Table::with(|limits| limits.longest = Duration::from_secs(3)).await;
    table.recording().await;
    table.talk(&[MIRA], 0, 5).await;
    assert_eq!(table.ended().await.reason, Some(Reason::TooLong));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_when_the_disk_is_full() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 5).await;
    table.free.store(1_000, Ordering::SeqCst);
    assert_eq!(table.ended().await.reason, Some(Reason::Disk));
    // And then there is no beginning either. The DM can read why in Loreforge.
    table.discord.types(MIRA, "record");
    table.says("isn't enough space").await;
    assert_eq!(table.recorder().status().last_refusal, Some(Refused::Disk));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_can_be_stopped_before_it_began() {
    let table = Table::new().await;
    table.discord.world().udp_works = false;
    table.discord.joins(MIRA, TABLE);
    table.discord.types(MIRA, "record");
    table.discord.types(MIRA, "stop");
    table.says("stopped before it began").await;
    table
        .status("it is over", |status| status.recording.is_none())
        .await;
    assert_eq!(table.recorder().status().last_refusal, None);
    assert!(table.store.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_when_the_bot_is_thrown_out() {
    let table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 5).await;
    {
        let mut world = table.discord.world();
        world.call.to_bot(Out::Close(4014));
        world.bot_is_out();
    }
    assert_eq!(table.ended().await.reason, Some(Reason::Removed));
}

#[tokio::test(flavor = "multi_thread")]
async fn where_nobody_speaks_nothing_is_kept() {
    let table = Table::new().await;
    table.recording().await;
    table.discord.types(TOBIN, "stop");
    table
        .status("the recording ended", |status| status.recording.is_none())
        .await;
    assert!(table.store.list().is_empty());
    table
        .discord
        .until("the bot says so", |world| {
            world.said().iter().any(|text| text.contains("nothing was kept"))
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_on_after_a_restart() {
    let mut table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(false).await;
    let paused = table.store.list().remove(0);
    assert_eq!(paused.ended_at, None);
    assert!(!table.discord.world().server().voice.contains_key(&BOT));

    table.start();
    table.online().await;
    table
        .status("it runs again", |status| {
            status
                .recording
                .as_ref()
                .is_some_and(|live| live.state == LiveState::Recording)
        })
        .await;
    table.settled().await;
    table.talk(&[MIRA, TOBIN], 20, 20).await;
    let recording = table.stopped().await;
    assert_eq!(recording.id, paused.id);
    assert_eq!(table.numbers(&recording, MIRA), all(0, 40));
    assert_eq!(table.numbers(&recording, TOBIN), all(20, 40));
    let heard = table.heard(&recording, MIRA);
    let gap = heard[20].0 - heard[19].0;
    assert!(gap > 4_800, "the restart is silence: {gap}");
    let world = table.discord.world();
    let said = world.said();
    assert!(
        said.iter().any(|text| text.contains("Loreforge is restarting")),
        "{said:#?}"
    );
    assert!(said.iter().any(|text| text.contains("goes on.**")), "{said:#?}");
    drop(world);
    assert_eq!(table.discord.world().server().nick, None);
}

/// The bot was moved with everybody else, and may not write in any voice channel.
#[tokio::test(flavor = "multi_thread")]
async fn it_goes_on_where_it_was_last() {
    let mut table = Table::new().await;
    table.discord.world().silent = [TABLE, TAVERN].into();
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.discord.moves_everybody(TAVERN);
    table
        .status("it is in the tavern", |status| {
            let live = status.recording.as_ref();
            live.is_some_and(|live| live.channel.id == TAVERN && live.state == LiveState::Recording)
        })
        .await;
    table.settled().await;
    table.talk(&[MIRA], 20, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(false).await;
    table.discord.world().requests.clear();

    table.start();
    table.online().await;
    table.runs().await;
    table.settled().await;
    table.talk(&[MIRA, TOBIN], 40, 20).await;
    let recording = table.stopped().await;
    assert_eq!(recording.channel.name, "Tavern");
    assert_eq!(table.numbers(&recording, MIRA), all(0, 60));
    assert_eq!(table.numbers(&recording, TOBIN), all(40, 60));
    table.says("The recording of <#202> goes on.").await;
    let world = table.discord.world();
    let in_text = format!("/channels/{TEXT}/messages");
    assert!(world.requests.iter().any(|request| request.path == in_text));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_that_took_too_long_is_told() {
    let mut table = Table::with(|limits| limits.goes_on = Duration::ZERO).await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(false).await;
    table.start();
    table.online().await;
    table.says("doesn't go on").await;
    let recording = table.interrupted().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
    assert!(table.recorder().status().recording.is_none());
}

/// An update that is being installed will restart Loreforge once more.
#[tokio::test(flavor = "multi_thread")]
async fn it_waits_for_an_update() {
    let mut table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(false).await;
    table.may_record.store(false, Ordering::SeqCst);
    table.start();
    table.online().await;
    table
        .status("it was thought about", |status| !status.cut_off)
        .await;
    assert!(table.recorder().status().recording.is_none());
    assert_eq!(table.store.list()[0].ended_at, None);
    table.recorder.take().unwrap().close(false).await;

    table.may_record.store(true, Ordering::SeqCst);
    table.start();
    table.online().await;
    table.runs().await;
    table.settled().await;
    table.talk(&[MIRA], 20, 20).await;
    assert_eq!(table.numbers(&table.stopped().await, MIRA), all(0, 40));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_everybody_left_ends_it() {
    let mut table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(false).await;
    table.discord.leaves(MIRA);
    table.discord.leaves(TOBIN);
    table.start();
    table.online().await;
    let recording = table.interrupted().await;
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_for_good_ends_the_recording() {
    let mut table = Table::new().await;
    table.recording().await;
    table.talk(&[MIRA], 0, 20).await;
    table.written().await;
    table.recorder.take().unwrap().close(true).await;
    let recording = table.store.list().remove(0);
    assert_eq!(recording.reason, Some(Reason::Stopped));
    assert_eq!(table.numbers(&recording, MIRA), all(0, 20));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cant_be_done_is_explained() {
    let table = Table::new().await;
    let says = async |what: &str| {
        table
            .discord
            .until(what, |world| world.said().iter().any(|text| text.contains(what)))
            .await;
        table.discord.world().requests.clear();
    };
    table.discord.types(MIRA, "stop");
    says("Nothing is being recorded").await;
    table.discord.types(MIRA, "record");
    says("Join a voice channel first").await;
    table.discord.joins(MIRA, TABLE);
    table.may_record.store(false, Ordering::SeqCst);
    table.discord.types(MIRA, "record");
    says("being updated").await;
    table.may_record.store(true, Ordering::SeqCst);

    table.discord.world().udp_works = false;
    table.discord.types(MIRA, "record");
    table.discord.types(MIRA, "record");
    says("already running").await;
    says("must be able to send and receive UDP").await;
    table
        .status("it says why", |status| {
            status.last_refusal == Some(Refused::NoUdp)
        })
        .await;
    assert!(table.store.list().is_empty());
}

/// Nobody is recorded who couldn't know.
#[tokio::test(flavor = "multi_thread")]
async fn without_an_announcement_nothing_is_recorded() {
    let table = Table::new().await;
    table.discord.joins(MIRA, TABLE);
    table.discord.world().messages_work = false;
    table.discord.types(MIRA, "record");
    table
        .status("it gives up", |status| {
            status.last_refusal == Some(Refused::Failed) && status.recording.is_none()
        })
        .await;
    assert!(table.store.list().is_empty());
    table
        .discord
        .until("the bot has left the channel", |world| world.call.bot.is_none())
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channel_that_doesnt_let_the_bot_in() {
    let table = Table::new().await;
    table.discord.world().lets_in = false;
    table.discord.joins(MIRA, TABLE);
    table.discord.types(MIRA, "record");
    table
        .discord
        .until("it is explained", |world| {
            world.said().iter().any(|text| text.contains("couldn't join"))
        })
        .await;
    assert!(table.store.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused() {
    let table = Table::new().await;
    assert_eq!(table.recorder().status().application.unwrap().name, "Scribe");
    // With this setting nobody can add the bot, and the DM has to know.
    table.discord.world().code_grant = true;
    table.discord.world().lose_gateway_session();
    table
        .status("the setting is known", |status| {
            status
                .application
                .as_ref()
                .is_some_and(|app| app.needs_code_grant)
        })
        .await;
    table.discord.world().token = "another".to_owned();
    let token = Token::parse(fake::TOKEN).unwrap();
    let refused = loreforge_recorder::check(net(&table.discord), token)
        .await
        .unwrap_err();
    assert_eq!(refused, loreforge_recorder::RestError::Token);
    let mut other = Table {
        discord: table.discord.clone(),
        recorder: None,
        store: table.store.clone(),
        folder: table.folder.clone(),
        limits: table.limits,
        free: Arc::clone(&table.free),
        may_record: Arc::clone(&table.may_record),
    };
    other.start();
    other
        .status("it is refused", |status| {
            status.connection == Connection::Refused(Refusal::Token)
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_invited_servers_keep_the_bot() {
    let mut table = Table::new().await;
    let add = |discord: &Discord, id: u64, name: &str| {
        let mut world = discord.world();
        let server = fake::Server {
            name: name.to_owned(),
            locale: "de".to_owned(),
            nick: None,
            members: std::collections::BTreeMap::new(),
            voice: std::collections::BTreeMap::new(),
        };
        world.servers.insert(id, server);
        let guild = world.guild(id);
        world.happens("GUILD_CREATE", guild);
    };
    add(&table.discord, 300, "Strangers");
    table
        .status("the strangers are turned away", |status| {
            status
                .turned_away
                .as_ref()
                .is_some_and(|away| away.name == "Strangers")
        })
        .await;
    table
        .discord
        .until("the bot left", |world| !world.servers.contains_key(&300))
        .await;

    table.recorder().invite();
    table
        .status("the invitation is open", |status| status.inviting_until.is_some())
        .await;
    add(&table.discord, 400, "Second group");
    let both = |status: &loreforge_recorder::Status| {
        let names: Vec<_> = status.servers.iter().map(|server| server.name.as_str()).collect();
        names == ["Second group", "The table"]
    };
    table.status("the second server is there", both).await;

    // It is remembered, and so is the open invitation.
    let until = table.recorder().status().inviting_until;
    table.recorder.take().unwrap().close(true).await;
    table.start();
    table.status("both servers are there", both).await;
    assert_eq!(table.recorder().status().inviting_until, until);
    table.recorder().leave(400);
    table
        .status("one is left", |status| status.servers.len() == 1)
        .await;
    table
        .discord
        .until("the bot left", |world| !world.servers.contains_key(&400))
        .await;
    let _ = TEXT;
}
