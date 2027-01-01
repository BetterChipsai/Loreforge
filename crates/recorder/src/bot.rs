//! The bot: signed in to Discord for as long as it is switched on, it knows who is in which voice
//! channel, answers its two commands, and runs the recording.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::gateway::{self, Event, Refusal};
use crate::net::Net;
use crate::recording::{self, Beginning, Job, Live, PREFIX, Signal, message, post, unix_now};
use crate::rest::{Application, Interaction, Person, Rest, RestError, Token, id, person};
use crate::store::{Place, Reason, Recording, Store};
use crate::words::{Language, Refused};

/// How long servers may be added after somebody asked for the invitation.
const INVITATION: i64 = 60 * 60 * 1_000;
/// For how long after it was cut off people hear that a recording doesn't go on.
const NEWS: Duration = Duration::from_secs(24 * 60 * 60);
const SERVERS: &str = "servers.json";
/// "Manage server", which may stop any recording.
const MANAGE_SERVER: u64 = 1 << 5;

/// What the bot may do on the way: what the invitation asks for. View channels, send messages,
/// embed links, connect, change its own nickname.
const PERMISSIONS: u64 = (1 << 10) | (1 << 11) | (1 << 14) | (1 << 20) | (1 << 26);

/// Free bytes on the disk of the recordings, if that is known.
pub type FreeSpace = Arc<dyn Fn() -> Option<u64> + Send + Sync>;
/// Whether a recording may begin now.
pub type MayRecord = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// A recording ends when nobody was in the channel for this long.
    pub empty: Duration,
    /// The longest a recording can be.
    pub longest: Duration,
    /// A recording ends when fewer bytes are free on the disk.
    pub min_free: u64,
    /// A recording that was cut off goes on after a restart if it is no older than this.
    pub goes_on: Duration,
    /// How long Discord may take to let the bot into a channel, and its voice server to answer.
    pub answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            empty: Duration::from_secs(2 * 60),
            longest: Duration::from_secs(12 * 60 * 60),
            min_free: 512 * 1024 * 1024,
            goes_on: Duration::from_secs(10 * 60),
            answer: Duration::from_secs(15),
        }
    }
}

pub struct Options {
    pub net: Net,
    pub token: Token,
    pub store: Store,
    pub limits: Limits,
    pub free_space: FreeSpace,
    pub may_record: MayRecord,
}

/// What the bot is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub connection: Connection,
    /// Known once it was signed in.
    pub application: Option<Application>,
    /// Where it is a member, by name.
    pub servers: Vec<Server>,
    /// The last server it was added to without an invitation, and left again.
    pub turned_away: Option<TurnedAway>,
    /// Until when servers may be added, in Unix milliseconds.
    pub inviting_until: Option<i64>,
    pub recording: Option<Live>,
    /// Whether a recording that a restart cut off may still go on.
    pub cut_off: bool,
    /// Why the last recording didn't start.
    pub last_refusal: Option<Refused>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting {
        /// Why it isn't there yet, after a failure.
        problem: Option<String>,
    },
    Online,
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub id: u64,
    pub name: String,
    /// Whether its commands are there. `None` while that isn't known.
    pub commands: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnedAway {
    pub name: String,
    /// Unix time in milliseconds.
    pub at: i64,
}

enum Control {
    Invite,
    Stop,
    Leave(u64),
    Close { finish: bool, done: oneshot::Sender<()> },
}

/// The handle of the bot. Dropping it leaves the bot running until the program ends: use
/// [`Recorder::close`].
#[derive(Debug)]
pub struct Recorder {
    control: mpsc::UnboundedSender<Control>,
    status: watch::Receiver<Status>,
    task: Mutex<Option<JoinHandle<()>>>,
}

/// Who a token belongs to, or why it can't be used.
pub async fn check(net: Net, token: Token) -> Result<Application, RestError> {
    Rest::new(net, token).application().await
}

/// The address at which somebody adds the bot to their server.
pub fn invitation(application: u64) -> String {
    format!(
        "https://discord.com/oauth2/authorize?client_id={application}&scope=bot%20applications.commands\
         &permissions={PERMISSIONS}"
    )
}

impl Recorder {
    /// Signs in and stays signed in. Call it within a Tokio runtime.
    pub fn start(options: Options) -> Self {
        let (control, controls) = mpsc::unbounded_channel();
        let (sender, status) = watch::channel(Status {
            connection: Connection::Connecting { problem: None },
            application: None,
            servers: Vec::new(),
            turned_away: None,
            inviting_until: None,
            recording: None,
            cut_off: false,
            last_refusal: None,
        });
        let task = tokio::spawn(Bot::new(options, sender).run(controls));
        Self {
            control,
            status,
            task: Mutex::new(Some(task)),
        }
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// Tells about every change of the status.
    pub fn watch(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    /// Lets the bot be added to servers for the next hour. Otherwise it leaves a server that isn't
    /// known yet at once: whoever has the invitation could add it to theirs.
    pub fn invite(&self) {
        let _ = self.control.send(Control::Invite);
    }

    /// Ends the recording that runs, if one does.
    pub fn stop(&self) {
        let _ = self.control.send(Control::Stop);
    }

    /// Takes the bot off a server.
    pub fn leave(&self, server: u64) {
        let _ = self.control.send(Control::Leave(server));
    }

    /// Signs out. A recording that runs is ended with `finish`. Without, it goes on if the bot is
    /// started again soon.
    pub async fn close(&self, finish: bool) {
        let (done, closed) = oneshot::channel();
        if self.control.send(Control::Close { finish, done }).is_ok() {
            let _ = closed.await;
        }
        let task = self.task.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

/// A server and what the bot knows of it.
#[derive(Debug, Default)]
struct Guild {
    name: String,
    language: Option<String>,
    channels: HashMap<u64, String>,
    /// Who is in which voice channel.
    voice: HashMap<u64, u64>,
    people: HashMap<u64, Person>,
    /// The bot's own nickname there, without [`PREFIX`].
    nick: Option<String>,
    commands: Option<bool>,
}

impl Guild {
    fn in_channel(&self, channel: u64, me: u64) -> HashMap<u64, Person> {
        self.voice
            .iter()
            .filter(|(user, place)| **place == channel && **user != me)
            .map(|(user, _)| {
                let person = self.people.get(user).cloned().unwrap_or_else(|| Person {
                    name: user.to_string(),
                    bot: false,
                });
                (*user, person)
            })
            .collect()
    }

    fn channel(&self, channel: u64) -> Place {
        Place {
            id: channel,
            name: self.channels.get(&channel).cloned().unwrap_or_default(),
        }
    }
}

/// The recording that runs.
struct Current {
    server: u64,
    channel: u64,
    signals: mpsc::UnboundedSender<Signal>,
    task: JoinHandle<Result<(), Refused>>,
}

struct Bot {
    net: Net,
    token: Token,
    rest: Rest,
    store: Store,
    limits: Limits,
    free_space: FreeSpace,
    may_record: MayRecord,
    status: watch::Sender<Status>,
    me: u64,
    application: u64,
    name: String,
    guilds: BTreeMap<u64, Guild>,
    /// The servers it may be on. `None` until it signed in for the first time.
    allowed: Option<BTreeSet<u64>>,
    /// Unix time in milliseconds.
    inviting_until: Option<i64>,
    /// What Discord answered to the bot's own questions.
    ask: mpsc::UnboundedSender<Answer>,
    answers: mpsc::UnboundedReceiver<Answer>,
    current: Option<Current>,
    live: watch::Sender<Option<Live>>,
    /// A recording that a restart cut off, and until when it may go on.
    cut_off: Option<(Recording, Instant)>,
    /// A recording that was cut off too long ago, as long as nobody in its channel knows.
    over: Option<Recording>,
    to_gateway: Option<mpsc::UnboundedSender<Value>>,
}

enum Answer {
    /// Whether the commands are there on a server.
    Commands(u64, bool),
    Application(Application),
}

/// The servers the bot was invited to, next to the recordings.
#[derive(Serialize, Deserialize)]
struct Invited {
    application: String,
    servers: Vec<String>,
    /// Until when more may be added, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inviting_until: Option<i64>,
}

impl Bot {
    fn new(options: Options, status: watch::Sender<Status>) -> Self {
        let (ask, answers) = mpsc::unbounded_channel();
        Self {
            rest: Rest::new(options.net.clone(), options.token.clone()),
            net: options.net,
            token: options.token,
            store: options.store,
            limits: options.limits,
            free_space: options.free_space,
            may_record: options.may_record,
            status,
            me: 0,
            application: 0,
            name: String::new(),
            guilds: BTreeMap::new(),
            allowed: None,
            inviting_until: None,
            ask,
            answers,
            current: None,
            live: watch::Sender::new(None),
            cut_off: None,
            over: None,
            to_gateway: None,
        }
    }

    async fn run(mut self, mut controls: mpsc::UnboundedReceiver<Control>) {
        let (store, goes_on) = (self.store.clone(), self.limits.goes_on);
        // Before `every_minute` ends what has been waiting for too long.
        let cut_off = tokio::task::spawn_blocking(move || store.cut_off()).await;
        match cut_off.ok().flatten() {
            Some((recording, age)) if age < goes_on => {
                self.cut_off = Some((recording, Instant::now() + (goes_on - age)));
                self.status.send_modify(|status| status.cut_off = true);
            }
            Some((recording, age)) if age < NEWS => self.over = Some(recording),
            _ => {}
        }

        let (events, mut happened) = mpsc::unbounded_channel();
        let (to_gateway, commands) = mpsc::unbounded_channel();
        self.to_gateway = Some(to_gateway);
        let mut gateway = tokio::spawn(gateway::run(
            self.net.clone(),
            self.token.clone(),
            events,
            commands,
        ));
        let mut live = self.live.subscribe();
        let mut minute = tokio::time::interval(Duration::from_secs(60));
        let done = loop {
            tokio::select! {
                control = controls.recv() => match control {
                    Some(Control::Close { finish, done }) => {
                        self.stop(if finish { Signal::Stop(Reason::Stopped) } else { Signal::Pause }).await;
                        break Some(done);
                    }
                    Some(control) => self.control(control),
                    None => {
                        self.stop(Signal::Pause).await;
                        break None;
                    }
                },
                Some(event) = happened.recv() => self.event(event),
                Some(answer) = self.answers.recv() => self.answer(answer),
                _ = live.changed() => {
                    let recording = live.borrow_and_update().clone();
                    self.status.send_modify(|status| status.recording = recording);
                }
                result = finished(&mut self.current) => {
                    self.current = None;
                    self.live.send_replace(None);
                    self.status.send_modify(|status| {
                        status.recording = None;
                        status.last_refusal = result.err();
                    });
                }
                _ = minute.tick() => self.every_minute(),
            }
        };
        // Closes the events, on which the gateway signs out.
        drop(happened);
        self.to_gateway = None;
        if tokio::time::timeout(Duration::from_secs(5), &mut gateway)
            .await
            .is_err()
        {
            // Two bots with one token would answer everything twice.
            gateway.abort();
        }
        if let Some(done) = done {
            let _ = done.send(());
        }
    }

    /// Ends the recording that runs and waits for it.
    async fn stop(&mut self, signal: Signal) {
        if let Some(current) = self.current.take() {
            let _ = current.signals.send(signal);
            if tokio::time::timeout(Duration::from_secs(60), current.task)
                .await
                .is_err()
            {
                // It still does, and nobody else touches its files until then.
                error!("a recording didn't end in time");
            }
        }
        self.status.send_modify(|status| status.recording = None);
    }

    fn control(&mut self, control: Control) {
        match control {
            Control::Invite => {
                self.inviting_until = Some(unix_now() + INVITATION);
                self.status.send_modify(|status| {
                    status.inviting_until = self.inviting_until;
                    status.turned_away = None;
                });
                self.write_invited();
            }
            Control::Stop => self.signal(None, Signal::Stop(Reason::Stopped)),
            Control::Leave(server) => {
                self.forget(server);
                self.leave(server);
            }
            Control::Close { .. } => {}
        }
    }

    fn every_minute(&mut self) {
        if self.inviting_until.is_some() && !self.is_inviting() {
            self.inviting_until = None;
            self.status.send_modify(|status| status.inviting_until = None);
        }
        if let Some((recording, _)) = self.cut_off.take_if(|(_, until)| Instant::now() >= *until) {
            self.status.send_modify(|status| status.cut_off = false);
            self.over = Some(recording);
        }
        // A server may not have let the bot register them, or Discord was busy.
        for (server, guild) in &self.guilds {
            if guild.commands == Some(false) {
                self.register(*server);
            }
        }
        if self.current.is_none() {
            // Ends what a full disk or a restart cut off.
            let (store, patience) = (self.store.clone(), self.limits.goes_on);
            tokio::task::spawn_blocking(move || store.tidy(patience));
        }
    }

    /// Whether the bot may be added to servers now.
    fn is_inviting(&self) -> bool {
        self.inviting_until.is_some_and(|until| unix_now() < until)
    }

    fn answer(&mut self, answer: Answer) {
        match answer {
            Answer::Commands(server, commands) => {
                if let Some(guild) = self.guilds.get_mut(&server) {
                    guild.commands = Some(commands);
                    self.show_servers();
                }
            }
            Answer::Application(application) => self
                .status
                .send_modify(|status| status.application = Some(application)),
        }
    }

    /// Passes something on to the recording, if it is on `server`.
    fn signal(&self, server: Option<u64>, signal: Signal) {
        if let Some(current) = &self.current
            && server.is_none_or(|server| server == current.server)
        {
            let _ = current.signals.send(signal);
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Ready(ready) => self.ready(&ready),
            Event::Resumed => self.online(),
            Event::Down(problem) => {
                self.status.send_modify(|status| {
                    status.connection = Connection::Connecting {
                        problem: Some(problem),
                    };
                });
            }
            Event::Refused(refusal) => {
                error!("Discord refuses the recorder's bot: {refusal:?}");
                self.signal(None, Signal::Stop(Reason::Lost));
                self.status
                    .send_modify(|status| status.connection = Connection::Refused(refusal));
            }
            Event::Happened(name, content) => self.happened(&name, &content),
        }
    }

    fn online(&self) {
        self.status
            .send_modify(|status| status.connection = Connection::Online);
    }

    fn ready(&mut self, ready: &Value) {
        self.me = id(&ready["user"]["id"]).unwrap_or(0);
        self.application = id(&ready["application"]["id"]).unwrap_or(self.me);
        self.name = ready["user"]["username"]
            .as_str()
            .unwrap_or("Loreforge")
            .to_owned();
        let servers: BTreeSet<u64> = ready["guilds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|guild| id(&guild["id"]))
            .collect();
        self.guilds.retain(|server, _| servers.contains(server));
        if self.allowed.is_none() {
            let (allowed, until) = match self.read_invited() {
                Some((invited, until)) => (invited, until),
                None => (servers, None),
            };
            self.allowed = Some(allowed);
            // An hour at most, whatever the computer's clock said then.
            let until = until.filter(|until| *until <= unix_now() + INVITATION);
            self.inviting_until = self.inviting_until.max(until);
            self.write_invited();
            let until = self.inviting_until.filter(|_| self.is_inviting());
            self.status.send_modify(|status| status.inviting_until = until);
        }
        info!(bot = %self.name, "the recorder is signed in to Discord");
        self.status.send_modify(|status| {
            // Discord doesn't say that here. What was known stays until it answers.
            let before = status.application.as_ref();
            let needs_code_grant = before.is_some_and(|before| before.needs_code_grant);
            status.application = Some(Application {
                id: self.application,
                name: self.name.clone(),
                needs_code_grant,
            });
        });
        let (rest, ask) = (self.rest.clone(), self.ask.clone());
        tokio::spawn(async move {
            match rest.application().await {
                Ok(application) => {
                    let _ = ask.send(Answer::Application(application));
                }
                Err(err) => debug!("Discord didn't say how the bot is set up: {err}"),
            }
        });
        // In a new session the bot is in no voice channel.
        self.signal(None, Signal::NewSession);
        self.online();
        self.show_servers();
    }

    fn happened(&mut self, name: &str, content: &Value) {
        match name {
            "GUILD_CREATE" => self.guild(content),
            "GUILD_UPDATE" => {
                if let Some(guild) = id(&content["id"]).and_then(|server| self.guilds.get_mut(&server)) {
                    guild.name = text(&content["name"]);
                    guild.language = content["preferred_locale"].as_str().map(str::to_owned);
                    self.show_servers();
                }
            }
            "GUILD_DELETE" => {
                // Unavailable means an outage at Discord, after which it comes back.
                if content["unavailable"].as_bool() != Some(true)
                    && let Some(server) = id(&content["id"])
                {
                    self.signal(Some(server), Signal::Stop(Reason::Removed));
                    self.forget(server);
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let (Some(server), Some(channel)) = (id(&content["guild_id"]), id(&content["id"]))
                    && let Some(guild) = self.guilds.get_mut(&server)
                {
                    guild.channels.insert(channel, text(&content["name"]));
                }
            }
            "GUILD_MEMBER_UPDATE" => {
                if let (Some(server), Some(user)) = (id(&content["guild_id"]), id(&content["user"]["id"]))
                    && let Some(guild) = self.guilds.get_mut(&server)
                {
                    if user == self.me {
                        let (marked, nick) = own_nick(&content["nick"], &self.name);
                        if !marked {
                            guild.nick = nick;
                        }
                    } else if let Some((user, person)) = person(content) {
                        guild.people.insert(user, person);
                    }
                }
            }
            "VOICE_STATE_UPDATE" => self.moved(content),
            "VOICE_SERVER_UPDATE" => {
                let signal = Signal::Server {
                    token: text(&content["token"]),
                    endpoint: content["endpoint"].as_str().map(str::to_owned),
                };
                self.signal(id(&content["guild_id"]), signal);
            }
            "INTERACTION_CREATE" => self.interaction(content),
            _ => {}
        }
    }

    /// A server, when the bot signs in or is added to it.
    fn guild(&mut self, content: &Value) {
        let Some(server) = id(&content["id"]) else {
            return;
        };
        if content["unavailable"].as_bool() == Some(true) {
            return;
        }
        let name = text(&content["name"]);
        if !self.allowed.get_or_insert_default().contains(&server) {
            if !self.is_inviting() {
                warn!(
                    "the recorder's bot was added to a server without an invitation from Loreforge, and leaves it"
                );
                let turned_away = TurnedAway { name, at: unix_now() };
                self.status
                    .send_modify(|status| status.turned_away = Some(turned_away));
                self.leave(server);
                return;
            }
            self.allowed.get_or_insert_default().insert(server);
            self.write_invited();
        }

        let list = |what: &str| content[what].as_array().cloned().unwrap_or_default();
        let members = list("members");
        let me = members
            .iter()
            .find(|member| id(&member["user"]["id"]) == Some(self.me));
        let (marked, nick) = me.map_or((false, None), |me| own_nick(&me["nick"], &self.name));
        let guild = Guild {
            name,
            language: content["preferred_locale"].as_str().map(str::to_owned),
            channels: list("channels")
                .iter()
                .filter_map(|c| Some((id(&c["id"])?, text(&c["name"]))))
                .collect(),
            voice: list("voice_states")
                .iter()
                .filter_map(|state| Some((id(&state["user_id"])?, id(&state["channel_id"])?)))
                .collect(),
            people: members.iter().filter_map(person).collect(),
            nick,
            commands: None,
        };
        if marked
            && self
                .current
                .as_ref()
                .is_none_or(|current| current.server != server)
        {
            // Left over from a recording that a crash cut off.
            let (rest, nick) = (self.rest.clone(), guild.nick.clone());
            tokio::spawn(async move { rest.rename(server, nick.as_deref()).await });
        }
        self.guilds.insert(server, guild);
        self.show_servers();
        self.register(server);
        self.tell_who_is_there(server);
        self.go_on(server);
    }

    /// Goes on with a recording that a restart cut off, if its people are still there.
    fn go_on(&mut self, server: u64) {
        let Some(guild) = self.guilds.get(&server) else {
            return;
        };
        let somebody_in = |recording: &Recording| {
            let people = guild.in_channel(recording.channel.id, self.me);
            people.values().any(|person| !person.bot)
        };
        if let Some(recording) = self.over.take_if(|recording| recording.server.id == server)
            && somebody_in(&recording)
        {
            let language = Language::of(guild.language.as_deref());
            let text = language.doesnt_go_on(recording.channel.id);
            let (rest, message) = (self.rest.clone(), message(&text, None, language));
            tokio::spawn(async move {
                if let Err(err) = post(&rest, recording.channel.id, recording.told_in, &message).await {
                    debug!("nobody could be told that a recording doesn't go on: {err}");
                }
            });
        }
        let cut_off = self
            .cut_off
            .take_if(|(recording, _)| recording.server.id == server);
        let Some((recording, _)) = cut_off else {
            return;
        };
        let goes_on = self.current.is_none() && somebody_in(&recording);
        if goes_on {
            info!(recording = %recording.id, "a recording goes on after the restart");
            // `Err` while an update is being installed. After that restart it goes on.
            let _ = self.begin(recording, Beginning::GoesOn);
        } else {
            let store = self.store.clone();
            tokio::task::spawn_blocking(move || store.end(recording));
        }
        self.status.send_modify(|status| status.cut_off = false);
    }

    fn register(&self, server: u64) {
        let command = |name: &str, describe: fn(Language) -> &'static str| {
            json!({
                "name": name,
                "type": 1,
                "description": describe(Language::English),
                "description_localizations": { "de": describe(Language::German) },
            })
        };
        let commands = json!([
            command("record", Language::record),
            command("stop", Language::stop_command)
        ]);
        let (rest, application) = (self.rest.clone(), self.application);
        let again = self
            .guilds
            .get(&server)
            .is_some_and(|guild| guild.commands == Some(false));
        let ask = self.ask.clone();
        tokio::spawn(async move {
            let result = rest.set_commands(application, server, &commands).await;
            match &result {
                Err(err) if !again => {
                    warn!("the recorder's commands couldn't be registered on a server: {err}");
                }
                _ => {}
            }
            let _ = ask.send(Answer::Commands(server, result.is_ok()));
        });
    }

    /// Somebody came, went, or changed channels.
    fn moved(&mut self, content: &Value) {
        let Some((server, user)) = id(&content["guild_id"]).zip(id(&content["user_id"])) else {
            return;
        };
        let channel = id(&content["channel_id"]);
        let Some(guild) = self.guilds.get_mut(&server) else {
            return;
        };
        if let Some((user, person)) = person(&content["member"]) {
            guild.people.insert(user, person);
        }
        match channel {
            Some(channel) => guild.voice.insert(user, channel),
            None => guild.voice.remove(&user),
        };
        if user == self.me {
            let signal = Signal::Myself {
                session: text(&content["session_id"]),
                channel: channel.map(|channel| guild.channel(channel)),
            };
            if let (Some(current), Some(channel)) = (&mut self.current, channel)
                && current.server == server
            {
                current.channel = channel;
            }
            self.signal(Some(server), signal);
        }
        self.tell_who_is_there(server);
    }

    fn tell_who_is_there(&self, server: u64) {
        if let Some(current) = self.current.as_ref().filter(|current| current.server == server)
            && let Some(guild) = self.guilds.get(&server)
        {
            self.signal(
                Some(server),
                Signal::People(guild.in_channel(current.channel, self.me)),
            );
        }
    }

    /// Somebody used a command or the button.
    fn interaction(&mut self, content: &Value) {
        let Some(interaction) = interaction(content) else {
            return;
        };
        let server = id(&content["guild_id"]);
        let Some((server, guild)) = server.and_then(|server| Some((server, self.guilds.get(&server)?)))
        else {
            return;
        };
        let Some((user, person)) = person(&content["member"]) else {
            return;
        };
        let language = Language::of(content["locale"].as_str());
        let place = guild.voice.get(&user).copied();
        let button = content["data"]["custom_id"]
            .as_str()
            .and_then(|id| id.strip_prefix("stop:"));
        let refused = match (content["data"]["name"].as_str(), button) {
            (Some("record"), _) => {
                let recording = self.may_begin(place).map(|place| {
                    let recording = Recording {
                        id: Uuid::now_v7(),
                        server: Place {
                            id: server,
                            name: guild.name.clone(),
                        },
                        channel: guild.channel(place),
                        started_at: unix_now(),
                        started_by: person.name,
                        ended_at: None,
                        reason: None,
                        duration_ms: 0,
                        tracks: Vec::new(),
                        told_in: None,
                    };
                    (recording, id(&content["channel_id"]).unwrap_or(place))
                });
                let interaction = interaction.clone();
                let begun = recording.and_then(|(recording, channel)| {
                    self.begin(recording, Beginning::Command { interaction, channel })
                });
                match begun {
                    Ok(()) => return,
                    Err(refused) => {
                        if refused == Refused::Disk {
                            // The host can do something about it, and looks in Loreforge.
                            self.status
                                .send_modify(|status| status.last_refusal = Some(refused));
                        }
                        refused
                    }
                }
            }
            (Some("stop"), _) | (_, Some(_)) => {
                let manages = content["member"]["permissions"]
                    .as_str()
                    .and_then(|bits| bits.parse::<u64>().ok())
                    .is_some_and(|bits| bits & MANAGE_SERVER != 0);
                match &self.current {
                    None => Refused::NotRunning,
                    Some(current) if current.server != server => Refused::NotRunning,
                    Some(_) if button.is_some_and(|button| !self.is_live(button)) => Refused::NotRunning,
                    Some(current) if place != Some(current.channel) && !manages => Refused::Outside,
                    Some(_) => {
                        let text = language.stopped_by(user);
                        self.reply(interaction, message(&text, None, language), false);
                        self.signal(None, Signal::Stop(Reason::Stopped));
                        return;
                    }
                }
            }
            _ => return,
        };
        self.reply(
            interaction,
            message(language.refusal(refused), None, language),
            true,
        );
    }

    fn is_live(&self, recording: &str) -> bool {
        let live = self.live.borrow();
        live.as_ref()
            .is_some_and(|live| live.id.simple().to_string() == recording)
    }

    fn may_begin(&self, place: Option<u64>) -> Result<u64, Refused> {
        let place = place.ok_or(Refused::NotInVoice)?;
        if self.current.is_some() {
            return Err(Refused::Running);
        }
        if !(self.may_record)() {
            return Err(Refused::Busy);
        }
        // Room for a while, not only for a minute.
        if (self.free_space)().is_some_and(|free| free < 2 * self.limits.min_free) {
            return Err(Refused::Disk);
        }
        Ok(place)
    }

    /// Answers with a message, which only the person who asked can see if it is `private`.
    fn reply(&self, interaction: Interaction, mut message: Value, private: bool) {
        if private {
            message["flags"] = json!(64);
        }
        let rest = self.rest.clone();
        tokio::spawn(async move {
            if let Err(err) = rest
                .answer(&interaction, &json!({ "type": 4, "data": message }))
                .await
            {
                debug!("a command couldn't be answered: {err}");
            }
        });
    }

    fn begin(&mut self, recording: Recording, beginning: Beginning) -> Result<(), Refused> {
        let (server, channel) = (recording.server.id, recording.channel.id);
        let (Some(guild), Some(gateway)) = (self.guilds.get(&server), &self.to_gateway) else {
            return Err(Refused::Failed);
        };
        let people = guild.in_channel(channel, self.me);
        // First it is there for all to see, then it asks whether it may be: whoever installs an
        // update does the same the other way round, so that one of the two sees the other.
        let live = Live::joining(&recording, &people);
        self.live.send_replace(Some(live.clone()));
        self.status.send_modify(|status| status.recording = Some(live));
        if !(self.may_record)() {
            self.live.send_replace(None);
            self.status.send_modify(|status| status.recording = None);
            return Err(Refused::Busy);
        }
        let (signals, receiver) = mpsc::unbounded_channel();
        let job = Job {
            net: self.net.clone(),
            rest: self.rest.clone(),
            gateway: gateway.clone(),
            store: self.store.clone(),
            limits: self.limits,
            free_space: Arc::clone(&self.free_space),
            me: self.me,
            name: self.name.clone(),
            nick: guild.nick.clone(),
            recording,
            language: Language::of(guild.language.as_deref()),
            people,
            beginning,
        };
        self.status.send_modify(|status| status.last_refusal = None);
        let task = tokio::spawn(recording::run(job, receiver, self.live.clone()));
        self.current = Some(Current {
            server,
            channel,
            signals,
            task,
        });
        Ok(())
    }

    fn leave(&self, server: u64) {
        let rest = self.rest.clone();
        tokio::spawn(async move {
            if let Err(err) = rest.leave(server).await {
                warn!("the recorder's bot couldn't leave a server: {err}");
            }
        });
    }

    fn forget(&mut self, server: u64) {
        self.signal(Some(server), Signal::Stop(Reason::Removed));
        self.guilds.remove(&server);
        if self
            .allowed
            .as_mut()
            .is_some_and(|allowed| allowed.remove(&server))
        {
            self.write_invited();
        }
        self.show_servers();
    }

    fn show_servers(&self) {
        let mut servers: Vec<Server> = self
            .guilds
            .iter()
            .map(|(id, guild)| Server {
                id: *id,
                name: guild.name.clone(),
                commands: guild.commands,
            })
            .collect();
        servers.sort_by_key(|server| server.name.to_lowercase());
        self.status.send_if_modified(|status| {
            let changed = status.servers != servers;
            status.servers = servers;
            changed
        });
    }

    fn invited_file(&self) -> PathBuf {
        self.store.dir().join(SERVERS)
    }

    /// The servers the bot was invited to, and until when more may be added. `None` if this bot
    /// never ran here.
    fn read_invited(&self) -> Option<(BTreeSet<u64>, Option<i64>)> {
        let bytes = fs::read(self.invited_file()).ok()?;
        let invited: Invited = serde_json::from_slice(&bytes).ok()?;
        let servers = invited.servers.iter().filter_map(|server| server.parse().ok());
        (invited.application == self.application.to_string())
            .then(|| (servers.collect(), invited.inviting_until))
    }

    fn write_invited(&self) {
        if self.allowed.is_none() {
            // Not signed in yet. It is written then.
            return;
        }
        let servers = self.allowed.iter().flatten().map(u64::to_string).collect();
        let invited = Invited {
            application: self.application.to_string(),
            servers,
            inviting_until: self.inviting_until,
        };
        let path = self.invited_file();
        let partial = path.with_extension("partial");
        let write = || -> io::Result<()> {
            self.store.make_dir()?;
            let mut file = fs::File::create(&partial)?;
            file.write_all(&serde_json::to_vec(&invited)?)?;
            file.sync_all()?;
            fs::rename(&partial, &path)
        };
        if let Err(err) = write() {
            warn!("the list of the recorder's servers couldn't be written: {err}");
        }
    }
}

/// The result of the recording that runs, once it has one.
async fn finished(current: &mut Option<Current>) -> Result<(), Refused> {
    match current {
        Some(current) => (&mut current.task).await.unwrap_or_else(|err| {
            error!("a recording ended badly: {err}");
            Err(Refused::Failed)
        }),
        None => std::future::pending().await,
    }
}

fn interaction(content: &Value) -> Option<Interaction> {
    Some(Interaction {
        id: id(&content["id"])?,
        application: id(&content["application_id"])?,
        token: content["token"].as_str()?.to_owned(),
    })
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The bot's own nickname without the mark of a recording, and whether the mark was there. `name`
/// is what it is called without a nickname.
fn own_nick(nick: &Value, name: &str) -> (bool, Option<String>) {
    let Some(nick) = nick.as_str() else {
        return (false, None);
    };
    match nick.strip_prefix(PREFIX) {
        // Discord's limit may have cut the name off.
        Some(rest) => (true, (!name.starts_with(rest)).then(|| rest.to_owned())),
        None => (false, Some(nick.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_invitation_asks_for_what_is_needed() {
        assert_eq!(
            invitation(42),
            "https://discord.com/oauth2/authorize?client_id=42&scope=bot%20applications.commands&permissions=68176896"
        );
    }

    #[test]
    fn the_mark_of_a_recording_is_not_part_of_the_nickname() {
        let scribe = || Some("Scribe".to_owned());
        assert_eq!(own_nick(&Value::Null, "Loreforge"), (false, None));
        assert_eq!(own_nick(&json!("Scribe"), "Loreforge"), (false, scribe()));
        assert_eq!(own_nick(&json!("[REC] Scribe"), "Loreforge"), (true, scribe()));
        assert_eq!(own_nick(&json!("[REC] Lorefo"), "Loreforge"), (true, None));
    }
}
