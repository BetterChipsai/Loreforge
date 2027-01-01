//! One recording, from the command to its end: joins the channel, stays there whatever the network
//! does, tells everybody that they are recorded, and hands what it hears to the [`Writer`].

use std::collections::{HashMap, HashSet};
use std::io;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bot::{FreeSpace, Limits};
use crate::net::Net;
use crate::rest::{Interaction, Person, Rest, RestError};
use crate::store::{Channel, Place, Reason, Recording, Store};
use crate::timeline::{Clock, Frame, millis, samples};
use crate::voice::connection::{self, End, Heard, Ticket};
use crate::words::{Language, Refused};
use crate::writer::{Spoken, Writer};

/// After Discord ended the call: how long to wait for news of why.
const NEWS: Duration = Duration::from_secs(5);
/// How long the bot tries to get back into a call it lost.
const LOST: Duration = Duration::from_secs(10 * 60);
/// Somebody began to speak and nothing was heard for this long: the sound doesn't get here.
const DEAF: Duration = Duration::from_secs(15);
/// How long after a message failed it is tried again.
const TELL_AGAIN: Duration = Duration::from_secs(30);
/// How often new keys are waited for on a new connection while nothing at all can be decrypted.
const UNREADABLE: u32 = 2;
/// Put before the bot's name while it records.
pub(crate) const PREFIX: &str = "[REC] ";

/// What the recording hears from the bot.
#[derive(Debug)]
pub(crate) enum Signal {
    /// Where the bot itself is now.
    Myself { session: String, channel: Option<Place> },
    /// The voice server of the call.
    Server { token: String, endpoint: Option<String> },
    /// Who is in the channel now, without the bot itself.
    People(HashMap<u64, Person>),
    /// Discord began a new session for the bot, and in that one it is in no channel.
    NewSession,
    /// End it.
    Stop(Reason),
    /// Loreforge is about to restart.
    Pause,
}

/// A recording that runs, for the page in Loreforge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub id: Uuid,
    pub server: Place,
    pub channel: Place,
    /// Unix time in milliseconds.
    pub started_at: i64,
    pub state: LiveState,
    /// How many people are in the channel.
    pub people: usize,
    pub tracks: Vec<Spoken>,
}

impl Live {
    /// A recording that is about to begin, with `people` in its channel.
    pub(crate) fn joining(recording: &Recording, people: &HashMap<u64, Person>) -> Self {
        Self {
            id: recording.id,
            server: recording.server.clone(),
            channel: recording.channel.clone(),
            started_at: recording.started_at,
            state: LiveState::Joining,
            people: people.values().filter(|person| !person.bot).count(),
            tracks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    /// The bot is on its way into the channel, or back into it.
    Joining,
    Recording,
    /// The files are being finished.
    Ending,
}

/// What a recording needs.
pub(crate) struct Job {
    pub net: Net,
    pub rest: Rest,
    /// To Discord's gateway.
    pub gateway: mpsc::UnboundedSender<Value>,
    pub store: Store,
    pub limits: Limits,
    pub free_space: FreeSpace,
    pub me: u64,
    /// The bot's name, and its nickname on this server.
    pub name: String,
    pub nick: Option<String>,
    pub recording: Recording,
    pub language: Language,
    pub people: HashMap<u64, Person>,
    pub beginning: Beginning,
}

pub(crate) enum Beginning {
    /// Somebody used the command.
    Command {
        interaction: Interaction,
        /// Where they used it.
        channel: u64,
    },
    /// It was cut off by a restart.
    GoesOn,
}

/// Runs a recording to its end. An error says why it never started.
pub(crate) async fn run(
    job: Job,
    signals: mpsc::UnboundedReceiver<Signal>,
    live: watch::Sender<Option<Live>>,
) -> Result<(), Refused> {
    let result = match Running::start(job, signals, live).await {
        Ok(running) => running.run().await,
        Err(refused) => Err(refused),
    };
    if let Err(refused) = result {
        info!("a recording couldn't start: {refused:?}");
    }
    result
}

struct Running {
    job: Job,
    signals: mpsc::UnboundedReceiver<Signal>,
    live: watch::Sender<Option<Live>>,
    clock: Clock,
    writer: Writer,
    heard: mpsc::UnboundedReceiver<(u32, Heard)>,
    hear: mpsc::UnboundedSender<(u32, Heard)>,
    /// Counts the connections to voice servers.
    number: u32,
    /// Ends the connection in use when it is dropped.
    connection: Option<oneshot::Sender<()>>,
    connected: bool,
    /// When the connection in use, or the one before it, was made.
    connected_at: Option<Instant>,
    /// Whether the bot ever was in the call.
    began: bool,
    ending: bool,
    /// How often the bot left the channel to join again, without an answer so far.
    leaving: u32,
    /// The bot's session in the channel. `None` while it waits for one.
    session: Option<String>,
    voice_server: Option<(String, String)>,
    /// When the bot asked to be let in.
    asked: Option<Instant>,
    /// When to ask again.
    ask_at: Option<Instant>,
    attempts: u32,
    deaf: u32,
    unreadable: u32,
    lost_since: Option<Instant>,
    /// People who know that they are recorded.
    told: HashSet<u64>,
    /// When to tell those again who couldn't be told.
    tell_at: Option<Instant>,
    /// Everybody who was in the channel, also if they left.
    known: HashMap<u64, Person>,
    /// The names the writer knows.
    names: HashMap<u64, String>,
    empty_since: Option<Instant>,
    /// The message with the button, and where it is.
    announcement: Option<(u64, u64)>,
}

/// What a step leads to.
enum Step {
    On,
    End(Reason),
    Pause,
    Fail(Refused),
}

impl Running {
    async fn start(
        job: Job,
        signals: mpsc::UnboundedReceiver<Signal>,
        live: watch::Sender<Option<Live>>,
    ) -> Result<Self, Refused> {
        let recording = &job.recording;
        let goes_on = matches!(job.beginning, Beginning::GoesOn);
        let (store, sheet) = (job.store.clone(), recording.clone());
        let writer = tokio::task::spawn_blocking(move || Writer::start(store, sheet, goes_on)).await;
        let writer = match writer.map_err(io::Error::other).flatten() {
            Ok(writer) => writer,
            Err(err) => {
                warn!("a recording can't be written: {err}");
                if goes_on {
                    let text = job.language.doesnt_go_on(recording.channel.id);
                    job.say(&message(&text, None, job.language)).await;
                } else {
                    job.answer(job.language.refusal(Refused::Failed), false).await;
                }
                live.send_replace(None);
                return Err(Refused::Failed);
            }
        };
        let since = Duration::from_millis(u64::try_from(unix_now() - recording.started_at).unwrap_or(0));
        // The computer's clock may have been set since. What is missing is filled with silence, so
        // there has to be a limit.
        let since = since.min(job.limits.longest + job.limits.goes_on);
        let clock = Clock::starting_at(writer.longest().max(samples(since)));
        let (hear, heard) = mpsc::unbounded_channel();
        let names = recording
            .tracks
            .iter()
            .map(|track| (track.user, track.name.clone()))
            .collect();
        let known = job.people.clone();
        Ok(Self {
            job,
            signals,
            live,
            clock,
            writer,
            heard,
            hear,
            number: 0,
            connection: None,
            connected: false,
            connected_at: None,
            began: false,
            ending: false,
            leaving: 0,
            session: None,
            voice_server: None,
            asked: None,
            ask_at: None,
            attempts: 0,
            deaf: 0,
            unreadable: 0,
            lost_since: None,
            told: HashSet::new(),
            tell_at: None,
            known,
            names,
            empty_since: None,
            announcement: None,
        })
    }

    async fn run(mut self) -> Result<(), Refused> {
        self.join();
        if let Beginning::Command { interaction, .. } = &self.job.beginning {
            // "The bot is thinking": the real answer follows when it is in the channel.
            if let Err(err) = self.job.rest.answer(interaction, &json!({ "type": 5 })).await {
                debug!("a command couldn't be answered: {err}");
            }
        }
        self.show();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let step = tokio::select! {
                biased;
                signal = self.signals.recv() => match signal {
                    Some(signal) => self.signal(signal).await,
                    // The bot is gone without a word.
                    None => Step::Pause,
                },
                Some((number, heard)) = self.heard.recv() => self.hear(number, heard).await,
                _ = tick.tick() => self.tick().await,
            };
            self.show();
            match step {
                Step::On => {}
                Step::End(reason) if self.began => {
                    self.end(reason).await;
                    return Ok(());
                }
                Step::End(reason) => {
                    let goes_on = matches!(self.job.beginning, Beginning::GoesOn);
                    let refused = match reason {
                        _ if goes_on => None,
                        Reason::Disk => Some(Refused::Disk),
                        Reason::Lost => Some(Refused::Failed),
                        _ => None,
                    };
                    return self.give_up(reason, refused).await;
                }
                Step::Fail(refused) => return self.give_up(Reason::Lost, Some(refused)).await,
                Step::Pause => {
                    self.pause().await;
                    return Ok(());
                }
            }
        }
    }

    /// Asks Discord to be let into the channel. Two answers follow on the gateway: the session and
    /// the voice server.
    fn join(&mut self) {
        self.session = None;
        self.voice_server = None;
        self.connection = None;
        self.connected = false;
        self.ask_at = None;
        self.attempts += 1;
        self.asked = Some(Instant::now());
        if self.attempts > 1 || self.number > 0 {
            // Discord gives a new session only to who isn't in the channel.
            self.leaving += 1;
            self.ask_for(None);
        }
        self.ask_for(Some(self.job.recording.channel.id));
    }

    fn ask_for(&self, channel: Option<u64>) {
        let _ = self.job.gateway.send(json!({
            "op": 4,
            "d": {
                "guild_id": self.job.recording.server.id.to_string(),
                "channel_id": channel.map(|channel| channel.to_string()),
                "self_mute": true,
                "self_deaf": false,
            },
        }));
    }

    async fn signal(&mut self, signal: Signal) -> Step {
        match signal {
            Signal::Myself {
                session,
                channel: Some(channel),
            } => {
                if channel.id != self.job.recording.channel.id {
                    // Somebody moved the bot, most likely with everybody else.
                    info!("the recording goes on in another channel");
                    self.job.recording.channel = channel;
                    self.write_place();
                }
                self.session = Some(session);
                self.connect();
                Step::On
            }
            Signal::Myself { channel: None, .. } => {
                if self.session.is_none() || self.leaving > 0 {
                    // Our own leaving, before we join again.
                    self.leaving = self.leaving.saturating_sub(1);
                    Step::On
                } else if self.began {
                    Step::End(Reason::Removed)
                } else {
                    Step::Fail(Refused::NoAnswer)
                }
            }
            Signal::Server { token, endpoint } => {
                // Without an endpoint the server is gone, and a new one will be named.
                self.voice_server = endpoint.map(|endpoint| (token, endpoint));
                self.connect();
                Step::On
            }
            Signal::People(people) => {
                self.known.extend(people.clone());
                self.job.people = people;
                self.people_changed().await;
                Step::On
            }
            Signal::NewSession => {
                info!("Discord began a new session, so the recording joins its channel again");
                self.lost_since.get_or_insert_with(Instant::now);
                self.join();
                Step::On
            }
            Signal::Stop(reason) => Step::End(reason),
            Signal::Pause => Step::Pause,
        }
    }

    /// Connects to the voice server once everything is known. A connection in use is replaced.
    fn connect(&mut self) {
        let Some((token, endpoint)) = self.voice_server.clone() else {
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        // Used up: the next connection needs a new one.
        self.voice_server = None;
        self.ask_at = None;
        self.asked = Some(Instant::now());
        self.connected = false;
        self.number += 1;
        let (stop, stopped) = oneshot::channel();
        self.connection = Some(stop);
        let ticket = Ticket {
            server: self.job.recording.server.id,
            channel: self.job.recording.channel.id,
            me: self.job.me,
            session,
            token,
            endpoint,
        };
        tokio::spawn(connection::run(
            self.job.net.clone(),
            ticket,
            self.clock,
            self.number,
            connection::Patience {
                answer: self.job.limits.answer,
                silence: (self.deaf < 2).then_some(DEAF),
                readable: self.unreadable < UNREADABLE,
            },
            self.hear.clone(),
            stopped,
        ));
    }

    async fn hear(&mut self, number: u32, heard: Heard) -> Step {
        match heard {
            Heard::Frames(frames) => {
                self.write(frames).await;
                Step::On
            }
            // From a connection that was replaced.
            _ if number != self.number => Step::On,
            Heard::Connected => {
                self.connected = true;
                self.connected_at = Some(Instant::now());
                self.asked = None;
                self.leaving = 0;
                self.lost_since = None;
                if !self.began {
                    if !self.announce().await {
                        return Step::Fail(Refused::Failed);
                    }
                    self.began = true;
                    self.people_changed().await;
                }
                Step::On
            }
            Heard::Ended(end) => self.lost(end),
        }
    }

    fn lost(&mut self, end: End) -> Step {
        self.connection = None;
        self.connected = false;
        if end == End::Stopped {
            return Step::On;
        }
        info!("the recording lost its connection: {end:?}");
        if self
            .connected_at
            .take()
            .is_some_and(|at| at.elapsed() > Duration::from_secs(60))
        {
            self.attempts = 0;
        }
        if !self.began && (end == End::NoUdp || self.attempts >= 3) {
            return Step::Fail(if end == End::NoUdp {
                Refused::NoUdp
            } else {
                Refused::Failed
            });
        }
        self.lost_since.get_or_insert_with(Instant::now);
        self.asked = None;
        match end {
            End::Deaf => self.deaf += 1,
            End::Unreadable => self.unreadable += 1,
            _ => {}
        }
        let pause = Duration::from_secs(1 << self.attempts.min(5));
        let pause = match end {
            // Too many requests: Discord asks not to come back at once.
            End::Closed(4021) => Duration::from_secs(30 << self.attempts.min(3)),
            End::Closed(_) => pause.max(NEWS),
            _ => pause,
        };
        self.ask_at = Some(Instant::now() + pause);
        Step::On
    }

    /// Everything that happens by the clock.
    async fn tick(&mut self) -> Step {
        let now = Instant::now();
        if self.writer.progress().borrow().failed {
            return Step::End(Reason::Disk);
        }
        if (self.job.free_space)().is_some_and(|free| free < self.job.limits.min_free) {
            warn!("the recording ends because the disk is almost full");
            return Step::End(Reason::Disk);
        }
        if self.clock.now() > samples(self.job.limits.longest) {
            return Step::End(Reason::TooLong);
        }
        if self.job.people.values().any(|person| !person.bot) {
            self.empty_since = None;
        } else if now - *self.empty_since.get_or_insert(now) > self.job.limits.empty {
            return Step::End(Reason::Empty);
        }
        if self.lost_since.is_some_and(|since| now - since > LOST) {
            return Step::End(Reason::Lost);
        }
        if self.tell_at.take_if(|at| now >= *at).is_some() {
            self.people_changed().await;
        }
        if self.ask_at.is_some_and(|at| now >= at) {
            self.join();
        } else if !self.connected
            && self.connection.is_none()
            && self
                .asked
                .is_some_and(|asked| now - asked > self.job.limits.answer)
        {
            debug!("Discord didn't let the bot into the channel");
            if !self.began && self.attempts >= 2 {
                return Step::Fail(Refused::NoAnswer);
            }
            self.lost_since.get_or_insert(now);
            self.join();
        }
        Step::On
    }

    async fn write(&mut self, frames: Vec<Frame>) {
        let mut wanted = Vec::with_capacity(frames.len());
        for frame in frames {
            if !self.known.contains_key(&frame.user) {
                self.look_up(frame.user).await;
            }
            if let Some(person) = self.known.get(&frame.user) {
                // Music and other bots aren't part of the session.
                if person.bot {
                    continue;
                }
                if self.names.get(&frame.user) != Some(&person.name) {
                    self.writer.name(frame.user, &person.name);
                    self.names.insert(frame.user, person.name.clone());
                }
            }
            wanted.push(frame);
        }
        if !wanted.is_empty() {
            self.writer.frames(wanted);
        }
    }

    /// Asks Discord about somebody it hasn't told us of.
    async fn look_up(&mut self, user: u64) {
        let person = self.job.rest.person(self.job.recording.server.id, user).await;
        let person = person.unwrap_or_else(|err| {
            debug!("somebody in the call has no name: {err}");
            let name = self.names.get(&user).cloned().unwrap_or_else(|| user.to_string());
            Person { name, bot: false }
        });
        self.known.insert(user, person);
    }

    /// Says in the channel that it is recorded. `false` when nobody could be told: then nothing may
    /// be recorded.
    async fn announce(&mut self) -> bool {
        let (language, recording) = (self.job.language, &self.job.recording);
        let voice = recording.channel.id;
        let text = match self.job.beginning {
            Beginning::GoesOn => language.goes_on(voice),
            Beginning::Command { .. } => language.announcement(voice),
        };
        let stop = format!("stop:{}", recording.id.simple());
        let message = message(&text, Some(&stop), language);
        let rest = &self.job.rest;
        match &self.job.beginning {
            Beginning::Command { interaction, channel } => {
                match rest.complete(interaction, &message).await {
                    Ok(id) => self.announcement = Some((*channel, id)),
                    Err(err) => warn!("the recording couldn't be announced: {err}"),
                }
                // Also where everybody in the call sees it.
                if (*channel != voice || self.announcement.is_none())
                    && let Ok(id) = rest.post(voice, &message).await
                {
                    self.announcement.get_or_insert((voice, id));
                }
            }
            Beginning::GoesOn => self.announcement = self.job.say(&message).await,
        }
        let Some((channel, _)) = self.announcement else {
            return false;
        };
        if self.job.recording.told_in.is_none() {
            self.job.recording.told_in = Some(Channel(channel));
            self.write_place();
        }
        self.told = self.job.people.keys().copied().collect();
        rename(&self.job, true).await;
        true
    }

    /// Writes down where the recording is, for a restart.
    fn write_place(&self) {
        let recording = &self.job.recording;
        self.writer.place(&recording.channel, recording.told_in);
    }

    /// Tells everybody who came since that they are being recorded.
    async fn people_changed(&mut self) {
        if !self.began {
            return;
        }
        let new: Vec<u64> = self
            .job
            .people
            .iter()
            .filter(|(user, person)| !person.bot && !self.told.contains(user))
            .map(|(user, _)| *user)
            .collect();
        if new.is_empty() {
            return;
        }
        let mentions: Vec<String> = new.iter().map(|user| format!("<@{user}>")).collect();
        let mut message = message(
            &self.job.language.newcomers(&mentions.join(" ")),
            None,
            self.job.language,
        );
        let users: Vec<String> = new.iter().take(100).map(u64::to_string).collect();
        message["allowed_mentions"] = json!({ "users": users });
        if self.job.say(&message).await.is_some() {
            self.told.extend(&new);
        } else {
            warn!("somebody who joined couldn't be told about the recording yet");
            self.tell_at = Some(Instant::now() + TELL_AGAIN);
        }
    }

    /// Leaves the channel and takes in what was still on its way.
    async fn leave(&mut self) -> u64 {
        let length = self.clock.now();
        if let Some(stop) = self.connection.take() {
            let _ = stop.send(());
            let end = tokio::time::Instant::now() + Duration::from_secs(5);
            while let Ok(Some((number, heard))) = tokio::time::timeout_at(end, self.heard.recv()).await {
                match heard {
                    Heard::Frames(frames) => self.write(frames).await,
                    Heard::Ended(_) if number == self.number => break,
                    _ => {}
                }
            }
        }
        self.ask_for(None);
        length
    }

    async fn end(mut self, reason: Reason) {
        self.ending = true;
        self.show();
        let length = self.leave().await;
        let id = self.job.recording.id;
        let ended = self.writer.finish(reason, length).await;
        let (length, tracks) = match &ended {
            Some(ended) => (ended.duration_ms, ended.tracks.len()),
            None => (millis(length), self.names.len()),
        };
        info!(recording = %id, ?reason, length, tracks, "a recording ended");
        if ended.is_some() && tracks == 0 {
            remove(&self.job.store, id).await;
        }

        let text = self.job.language.ended(reason, length, tracks);
        let message = message(&text, None, self.job.language);
        let edited = match self.announcement {
            Some((channel, id)) => self.job.rest.edit(channel, id, &message).await.is_ok(),
            None => false,
        };
        // The edited message is far up in a long evening's chat. Say it where it is read, too.
        if !edited || length > 10 * 60 * 1_000 {
            self.job.say(&message).await;
        }
        rename(&self.job, false).await;
        self.live.send_replace(None);
    }

    async fn pause(mut self) {
        self.leave().await;
        self.writer.pause().await;
        let (job, language) = (&self.job, self.job.language);
        let new = !self.began && matches!(job.beginning, Beginning::Command { .. });
        if new {
            remove(&job.store, job.recording.id).await;
        }
        self.live.send_replace(None);
        let say = async {
            if new {
                job.answer(language.never_began(), true).await;
            } else if self.began {
                job.say(&message(language.paused(), None, language)).await;
                rename(job, false).await;
            }
        };
        // The process is about to end, so there is no time for a second try.
        let _ = tokio::time::timeout(Duration::from_secs(3), say).await;
    }

    /// It ends before the bot was in the channel. Of a new recording nothing is kept. One that was
    /// on its way back after a restart ends like any other.
    async fn give_up(mut self, reason: Reason, refused: Option<Refused>) -> Result<(), Refused> {
        self.ending = true;
        self.show();
        self.leave().await;
        self.writer.pause().await;
        let (job, language, id) = (&self.job, self.job.language, self.job.recording.id);
        match &job.beginning {
            Beginning::Command { .. } => {
                remove(&job.store, id).await;
                let text = refused.map_or(language.never_began(), |refused| language.refusal(refused));
                job.answer(text, true).await;
            }
            Beginning::GoesOn => {
                let store = job.store.clone();
                let end = move || {
                    let mut recording = store.get(id)?;
                    recording.reason = Some(reason);
                    store.end(recording);
                    store.get(id).filter(|recording| recording.ended_at.is_some())
                };
                if let Ok(Some(ended)) = tokio::task::spawn_blocking(end).await {
                    let text = language.ended(reason, ended.duration_ms, ended.tracks.len());
                    job.say(&message(&text, None, language)).await;
                }
            }
        }
        self.live.send_replace(None);
        refused.map_or(Ok(()), Err)
    }

    /// Brings the page in Loreforge up to date.
    fn show(&self) {
        let live = Live {
            state: if self.ending {
                LiveState::Ending
            } else if self.connected {
                LiveState::Recording
            } else {
                LiveState::Joining
            },
            tracks: self.writer.progress().borrow().tracks.clone(),
            ..Live::joining(&self.job.recording, &self.job.people)
        };
        self.live.send_if_modified(|shown| {
            let changed = shown.as_ref() != Some(&live);
            *shown = Some(live);
            changed
        });
    }
}

/// Shows in the bot's name that it records, so that nobody can miss it.
async fn rename(job: &Job, recording: bool) {
    let name = job.nick.as_ref().unwrap_or(&job.name);
    // Discord allows 32 characters.
    let marked: String = PREFIX.chars().chain(name.chars()).take(32).collect();
    let nick = if recording {
        Some(marked.as_str())
    } else {
        job.nick.as_deref()
    };
    if let Err(err) = job.rest.rename(job.recording.server.id, nick).await {
        debug!("the bot couldn't change its nickname: {err}");
    }
}

impl Job {
    /// Posts where everybody in the call sees it, or else where they were told of the recording.
    /// Returns the channel and the id of the message.
    async fn say(&self, message: &Value) -> Option<(u64, u64)> {
        let recording = &self.recording;
        post(&self.rest, recording.channel.id, recording.told_in, message)
            .await
            .inspect_err(|err| debug!("a message about the recording couldn't be posted: {err}"))
            .ok()
    }

    /// Tells who used the command that nothing came of it. `promised` if they were told to wait.
    async fn answer(&self, text: &str, promised: bool) {
        let Beginning::Command { interaction, .. } = &self.beginning else {
            return;
        };
        let message = message(text, None, self.language);
        let told = if promised {
            self.rest.complete(interaction, &message).await.map(drop)
        } else {
            let answer = json!({ "type": 4, "data": message });
            self.rest.answer(interaction, &answer).await
        };
        if let Err(err) = told {
            debug!("a command couldn't be answered: {err}");
        }
    }
}

/// Posts in the voice channel, or in `told_in` if that isn't possible.
pub(crate) async fn post(
    rest: &Rest,
    voice: u64,
    told_in: Option<Channel>,
    message: &Value,
) -> Result<(u64, u64), RestError> {
    let err = match rest.post(voice, message).await {
        Ok(id) => return Ok((voice, id)),
        Err(err) => err,
    };
    match told_in {
        Some(Channel(channel)) if channel != voice => {
            rest.post(channel, message).await.map(|id| (channel, id))
        }
        _ => Err(err),
    }
}

async fn remove(store: &Store, id: Uuid) {
    let store = store.clone();
    let _ = tokio::task::spawn_blocking(move || store.remove(id)).await;
}

/// A message that mentions nobody, with a button that stops the recording if `stop` is given.
pub(crate) fn message(text: &str, stop: Option<&str>, language: Language) -> Value {
    let buttons = stop.map(|stop| {
        json!({
            "type": 1,
            "components": [{ "type": 2, "style": 4, "label": language.stop(), "custom_id": stop }],
        })
    });
    json!({
        "content": text,
        "components": buttons.into_iter().collect::<Vec<_>>(),
        "allowed_mentions": { "parse": [] },
    })
}

pub(crate) fn unix_now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(now.as_millis()).unwrap_or(i64::MAX)
}
