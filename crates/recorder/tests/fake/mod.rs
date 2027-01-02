//! A stand-in for Discord on this computer: the HTTP API, the gateway, and a voice server with its
//! encryption group. It answers the way Discord's documentation and its clients say, and keeps a
//! list of what it was asked.

#![allow(dead_code, clippy::unwrap_used, clippy::disallowed_methods)]

pub mod call;
pub mod mls;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State as Shared;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

use call::{Call, Out};

pub const TOKEN: &str = "a-bot-for-tests.Gabcde.this-is_no-real-token-0123456789";
pub const BOT: u64 = 900;
pub const SERVER: u64 = 100;
pub const TABLE: u64 = 201;
pub const TAVERN: u64 = 202;
pub const TEXT: u64 = 203;

#[derive(Clone)]
pub struct Discord {
    pub api: String,
    world: Arc<Mutex<World>>,
}

pub struct World {
    pub token: String,
    pub servers: BTreeMap<u64, Server>,
    gateway: Option<mpsc::UnboundedSender<Gateway>>,
    /// Everything sent on the gateway in this session, to send it again after a resume.
    sent: Vec<Value>,
    gateway_url: String,
    voice_endpoint: String,
    /// Whether the bot may join voice channels.
    pub lets_in: bool,
    /// Whether UDP works.
    pub udp_works: bool,
    /// Whether the bot can write messages.
    pub messages_work: bool,
    /// Channels in which the bot may not write.
    pub silent: BTreeSet<u64>,
    /// Whether the bot can only be invited with a "code grant".
    pub code_grant: bool,
    /// Whether the session on the gateway is gone, so that it can't be resumed.
    gateway_session_lost: bool,
    pub call: Call,
    sessions: u32,
    voice_token: String,
    pub voice_connections: u32,
    pub resumes: u32,
    pub identifies: u32,
    pub requests: Vec<Request>,
    messages: u64,
}

enum Gateway {
    Send(Value),
    Close(u16),
    Break,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Value,
}

pub struct Server {
    pub name: String,
    pub locale: String,
    pub nick: Option<String>,
    /// Name and whether it is a bot, for everybody on the server.
    pub members: BTreeMap<u64, (String, bool)>,
    /// Who is in which voice channel.
    pub voice: BTreeMap<u64, u64>,
}

impl Discord {
    /// A Discord with one server, on which Mira (1), Tobin (2), Sela (3) and a music bot (4) are.
    pub async fn start() -> Self {
        Self::start_at(0).await
    }

    /// The same, with its API on a certain port.
    pub async fn start_at(port: u16) -> Self {
        let http = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let voice = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let api = format!("http://{}/api/v10", http.local_addr().unwrap());
        let members = [
            (1, "Mira", false),
            (2, "Tobin", false),
            (3, "Sela", false),
            (4, "Jukebox", true),
        ];
        let server = Server {
            name: "The table".to_owned(),
            locale: "en-US".to_owned(),
            nick: None,
            members: members
                .into_iter()
                .map(|(user, name, bot)| (user, (name.to_owned(), bot)))
                .collect(),
            voice: BTreeMap::new(),
        };
        let world = World {
            token: TOKEN.to_owned(),
            servers: BTreeMap::from([(SERVER, server)]),
            gateway: None,
            sent: Vec::new(),
            gateway_url: format!("ws://{}", gateway.local_addr().unwrap()),
            voice_endpoint: voice.local_addr().unwrap().to_string(),
            lets_in: true,
            udp_works: true,
            messages_work: true,
            silent: BTreeSet::new(),
            code_grant: false,
            gateway_session_lost: false,
            call: Call::new(TABLE, Arc::clone(&udp)),
            sessions: 0,
            voice_token: String::new(),
            voice_connections: 0,
            resumes: 0,
            identifies: 0,
            requests: Vec::new(),
            messages: 5_000,
        };
        let discord = Self {
            api,
            world: Arc::new(Mutex::new(world)),
        };
        let app = Router::new().fallback(rest).with_state(discord.clone());
        tokio::spawn(async move { axum::serve(http, app).await.unwrap() });
        tokio::spawn(discord.clone().gateways(gateway));
        tokio::spawn(discord.clone().voices(voice, Arc::clone(&udp)));
        tokio::spawn(discord.clone().discovery(udp));
        discord
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    /// Waits until something is so, and fails the test if it never is.
    pub async fn until(&self, what: &str, is: impl Fn(&World) -> bool) {
        for _ in 0..1_500 {
            if is(&self.world()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}. Requests: {:#?}", self.world().requests);
    }

    /// Somebody joins a voice channel.
    pub fn joins(&self, user: u64, channel: u64) {
        let mut world = self.world();
        world
            .servers
            .get_mut(&SERVER)
            .unwrap()
            .voice
            .insert(user, channel);
        let state = world.voice_state(user);
        world.happens("VOICE_STATE_UPDATE", state);
        if channel == world.call.channel {
            let ssrc = 1_000 + user as u32 + 10 * world.sessions;
            world.call.join(user, ssrc);
        }
    }

    pub fn leaves(&self, user: u64) {
        let mut world = self.world();
        let channel = world.servers.get_mut(&SERVER).unwrap().voice.remove(&user);
        let state = world.voice_state(user);
        world.happens("VOICE_STATE_UPDATE", state);
        if channel == Some(world.call.channel) {
            world.call.leave(user);
        }
    }

    /// Somebody moves everybody in the call, the bot too, to another voice channel.
    pub fn moves_everybody(&self, channel: u64) {
        let mut world = self.world();
        let users: Vec<u64> = world.call.people.iter().map(|speaker| speaker.user).collect();
        world.sessions += 1;
        let first = 1_000 + 10 * world.sessions;
        world.call = world.call.another(channel);
        for user in &users {
            world.call.join(*user, first + *user as u32);
        }
        // The bot keeps its session.
        world.sessions -= 1;
        for user in users.into_iter().chain([BOT]) {
            world.server().voice.insert(user, channel);
            let state = world.voice_state(user);
            world.happens("VOICE_STATE_UPDATE", state);
        }
        world.names_voice_server();
    }

    /// Somebody types a command in the text channel.
    pub fn types(&self, user: u64, command: &str) {
        self.interacts(user, json!({ "name": command }), 2);
    }

    /// Somebody presses the button that is under the announcement.
    pub fn presses_stop(&self, user: u64) {
        let button = self.world().button().unwrap();
        self.interacts(user, json!({ "custom_id": button, "component_type": 2 }), 3);
    }

    fn interacts(&self, user: u64, data: Value, kind: u64) {
        let mut world = self.world();
        world.messages += 1;
        let id = world.messages;
        let member = world.member(user);
        let interaction = json!({
            "id": id.to_string(),
            "application_id": "901",
            "type": kind,
            "token": format!("secret-{id}"),
            "guild_id": SERVER.to_string(),
            "channel_id": TEXT.to_string(),
            "locale": "en-US",
            "member": member,
            "data": data,
        });
        world.happens("INTERACTION_CREATE", interaction);
    }

    async fn gateways(self, listener: TcpListener) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(self.clone().gateway(stream));
        }
    }

    async fn gateway(self, stream: TcpStream) {
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let hello = json!({ "op": 10, "d": { "heartbeat_interval": 300 } });
        socket.send(Message::text(hello.to_string())).await.unwrap();
        loop {
            tokio::select! {
                message = receiver.recv() => match message {
                    Some(Gateway::Send(message)) => {
                        if socket.send(Message::text(message.to_string())).await.is_err() {
                            return;
                        }
                    }
                    Some(Gateway::Close(code)) => {
                        let _ = socket.close(Some(CloseFrame { code: code.into(), reason: "".into() })).await;
                        return;
                    }
                    Some(Gateway::Break) | None => return,
                },
                message = socket.next() => {
                    let Some(Ok(Message::Text(text))) = message else { return };
                    let message: Value = serde_json::from_str(&text).unwrap();
                    if !self.world().gateway_hears(&message, &sender) {
                        let refused = CloseFrame { code: 4004.into(), reason: "".into() };
                        let _ = socket.close(Some(refused)).await;
                        return;
                    }
                }
            }
        }
    }

    async fn voices(self, listener: TcpListener, udp: Arc<UdpSocket>) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(self.clone().voice(stream, udp.local_addr().unwrap().port()));
        }
    }

    async fn voice(self, stream: TcpStream, port: u16) {
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let hello = json!({ "op": 8, "d": { "heartbeat_interval": 250.5, "v": 8 } });
        socket.send(Message::text(hello.to_string())).await.unwrap();
        let mut number = 0u16;
        loop {
            tokio::select! {
                message = receiver.recv() => {
                    let message = match message {
                        Some(Out::Json(mut message)) => {
                            number += 1;
                            message["seq"] = json!(number);
                            Message::text(message.to_string())
                        }
                        Some(Out::Binary(op, content)) => {
                            number += 1;
                            Message::binary([&number.to_be_bytes()[..], &[op], &content].concat())
                        }
                        Some(Out::Close(code)) => {
                            let _ = socket.close(Some(CloseFrame { code: code.into(), reason: "".into() })).await;
                            return;
                        }
                        Some(Out::Break) | None => return,
                    };
                    if socket.send(message).await.is_err() {
                        return;
                    }
                }
                message = socket.next() => match message {
                    Some(Ok(Message::Text(text))) => {
                        let message: Value = serde_json::from_str(&text).unwrap();
                        self.world().voice_hears(&message, &sender, port);
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        self.world().call.bot_sends(bytes[0], &bytes[1..]);
                    }
                    _ => return,
                }
            }
        }
    }

    async fn discovery(self, udp: Arc<UdpSocket>) {
        let mut buffer = [0; 2_000];
        loop {
            let (length, from) = udp.recv_from(&mut buffer).await.unwrap();
            if length != 74 || !self.world().udp_works {
                continue;
            }
            let mut answer = buffer[..74].to_vec();
            answer[1] = 2;
            let address = from.ip().to_string();
            answer[8..8 + address.len()].copy_from_slice(address.as_bytes());
            answer[72..].copy_from_slice(&from.port().to_be_bytes());
            if let Some(bot) = &mut self.world().call.bot {
                bot.address = Some(from);
            }
            udp.send_to(&answer, from).await.unwrap();
        }
    }
}

impl World {
    pub fn server(&mut self) -> &mut Server {
        self.servers.get_mut(&SERVER).unwrap()
    }

    fn member(&self, user: u64) -> Value {
        let server = &self.servers[&SERVER];
        if user == BOT {
            return json!({
                "nick": server.nick,
                "user": { "id": BOT.to_string(), "username": "Scribe", "bot": true },
            });
        }
        let (name, bot) = &server.members[&user];
        json!({
            "nick": null,
            "permissions": "0",
            "user": { "id": user.to_string(), "username": name.to_lowercase(), "global_name": name, "bot": bot },
        })
    }

    fn voice_state(&self, user: u64) -> Value {
        let channel = self.servers[&SERVER].voice.get(&user).map(u64::to_string);
        let session = if user == BOT {
            format!("session-{}", self.sessions)
        } else {
            format!("s{user}")
        };
        json!({
            "guild_id": SERVER.to_string(),
            "channel_id": channel,
            "user_id": user.to_string(),
            "session_id": session,
            "member": self.member(user),
        })
    }

    pub fn guild(&self, server: u64) -> Value {
        let guild = &self.servers[&server];
        let states: Vec<Value> = guild
            .voice
            .iter()
            .map(|(user, channel)| json!({ "user_id": user.to_string(), "channel_id": channel.to_string() }))
            .collect();
        let members: Vec<Value> = guild
            .voice
            .keys()
            .chain([&BOT])
            .map(|user| self.member(*user))
            .collect();
        json!({
            "id": server.to_string(),
            "name": guild.name,
            "preferred_locale": guild.locale,
            "channels": [
                { "id": TABLE.to_string(), "name": "The round table", "type": 2 },
                { "id": TAVERN.to_string(), "name": "Tavern", "type": 2 },
                { "id": TEXT.to_string(), "name": "general", "type": 0 },
            ],
            "voice_states": states,
            "members": members,
        })
    }

    /// Something happens, and the bot hears of it on the gateway.
    pub fn happens(&mut self, name: &str, content: Value) {
        let message = json!({ "op": 0, "t": name, "s": self.sent.len() + 1, "d": content });
        self.sent.push(message.clone());
        if let Some(gateway) = &self.gateway {
            let _ = gateway.send(Gateway::Send(message));
        }
    }

    /// The gateway's connection breaks.
    pub fn break_gateway(&mut self) {
        if let Some(gateway) = self.gateway.take() {
            let _ = gateway.send(Gateway::Break);
        }
    }

    /// Discord closes the gateway's connection.
    pub fn close_gateway(&mut self, code: u16) {
        if let Some(gateway) = self.gateway.take() {
            let _ = gateway.send(Gateway::Close(code));
        }
    }

    /// Discord loses the bot's session, and with it the bot is out of its voice channel.
    pub fn lose_gateway_session(&mut self) {
        self.gateway_session_lost = true;
        self.break_gateway();
        self.server().voice.remove(&BOT);
        self.call.to_bot(Out::Close(4006));
        self.call.bot_leaves();
    }

    /// The custom id of the last stop button.
    pub fn button(&self) -> Option<String> {
        self.requests.iter().rev().find_map(|request| {
            let button = &request.body["components"][0]["components"][0]["custom_id"];
            button.as_str().map(str::to_owned)
        })
    }

    /// The texts of the messages the bot wrote or changed.
    pub fn said(&self) -> Vec<String> {
        self.requests
            .iter()
            .filter_map(|request| {
                let text = request.body["content"]
                    .as_str()
                    .or(request.body["data"]["content"].as_str());
                text.map(str::to_owned)
            })
            .collect()
    }

    fn gateway_hears(&mut self, message: &Value, sender: &mpsc::UnboundedSender<Gateway>) -> bool {
        let content = &message["d"];
        match message["op"].as_u64().unwrap() {
            1 => {
                let _ = sender.send(Gateway::Send(json!({ "op": 11 })));
            }
            2 => {
                if content["token"] != self.token.as_str() {
                    return false;
                }
                assert_eq!(content["intents"], 129);
                self.identifies += 1;
                self.gateway = Some(sender.clone());
                self.sent.clear();
                let guilds: Vec<Value> = self
                    .servers
                    .keys()
                    .map(|id| json!({ "id": id.to_string(), "unavailable": true }))
                    .collect();
                let ready = json!({
                    "user": { "id": BOT.to_string(), "username": "Scribe", "bot": true },
                    "application": { "id": "901" },
                    "session_id": "gateway-session",
                    "resume_gateway_url": self.gateway_url,
                    "guilds": guilds,
                });
                self.happens("READY", ready);
                let servers: Vec<u64> = self.servers.keys().copied().collect();
                for server in servers {
                    let guild = self.guild(server);
                    self.happens("GUILD_CREATE", guild);
                }
            }
            6 => {
                assert_eq!(content["session_id"], "gateway-session");
                if std::mem::take(&mut self.gateway_session_lost) {
                    let _ = sender.send(Gateway::Send(json!({ "op": 9, "d": false })));
                    return true;
                }
                self.resumes += 1;
                self.gateway = Some(sender.clone());
                let missed = content["seq"].as_u64().unwrap() as usize;
                for message in &self.sent[missed..] {
                    let _ = sender.send(Gateway::Send(message.clone()));
                }
                self.happens("RESUMED", json!({}));
            }
            4 => self.bot_moves(content),
            _ => {}
        }
        true
    }

    /// The bot wants to be in a channel, or in none.
    fn bot_moves(&mut self, content: &Value) {
        assert_eq!(content["guild_id"], SERVER.to_string());
        let channel: Option<u64> = content["channel_id"].as_str().map(|id| id.parse().unwrap());
        let was_in = self.server().voice.contains_key(&BOT);
        match channel {
            Some(_) if !self.lets_in => {}
            Some(channel) => {
                assert_eq!(
                    (&content["self_mute"], &content["self_deaf"]),
                    (&json!(true), &json!(false))
                );
                if !was_in {
                    self.sessions += 1;
                }
                self.server().voice.insert(BOT, channel);
                let state = self.voice_state(BOT);
                self.happens("VOICE_STATE_UPDATE", state);
                if !was_in {
                    self.names_voice_server();
                }
            }
            None if was_in => self.bot_is_out(),
            None => {}
        }
    }

    /// The bot isn't in the call any more.
    pub fn bot_is_out(&mut self) {
        self.server().voice.remove(&BOT);
        let state = self.voice_state(BOT);
        self.happens("VOICE_STATE_UPDATE", state);
        self.call.bot_leaves();
    }

    /// Tells the bot which voice server to use.
    pub fn names_voice_server(&mut self) {
        self.voice_token = format!("voice-token-{}", self.messages);
        self.messages += 1;
        let server = json!({
            "guild_id": SERVER.to_string(),
            "token": self.voice_token,
            "endpoint": self.voice_endpoint,
        });
        self.happens("VOICE_SERVER_UPDATE", server);
    }

    fn voice_hears(&mut self, message: &Value, sender: &mpsc::UnboundedSender<Out>, port: u16) {
        let content = &message["d"];
        match message["op"].as_u64().unwrap() {
            0 => {
                let session = format!("session-{}", self.sessions);
                if content["session_id"] != session.as_str() || content["token"] != self.voice_token.as_str()
                {
                    let _ = sender.send(Out::Close(4006));
                    return;
                }
                assert_eq!(content["max_dave_protocol_version"], 1);
                assert_eq!(content["user_id"], BOT.to_string());
                self.voice_connections += 1;
                self.call.bot_leaves();
                let _ = sender.send(Out::Json(json!({
                    "op": 2,
                    "d": {
                        "ssrc": 7, "ip": "127.0.0.1", "port": port,
                        "modes": ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"],
                    },
                })));
                self.call.bot_joins(BOT, sender.clone());
            }
            1 => {
                assert_eq!(content["data"]["address"], "127.0.0.1");
                let mode = content["data"]["mode"].as_str().unwrap().to_owned();
                self.call.bot_is_ready(&mode);
            }
            3 => {
                let _ = sender.send(Out::Json(json!({ "op": 6, "d": { "t": content["t"] } })));
            }
            7 => {
                assert!(content["seq_ack"].as_i64().unwrap() > 0);
                self.resumes += 1;
                if let Some(bot) = &mut self.call.bot {
                    bot.out = sender.clone();
                }
                let _ = sender.send(Out::Json(json!({ "op": 9, "d": null })));
            }
            23 => self
                .call
                .bot_is_prepared(content["transition_id"].as_u64().unwrap() as u16),
            31 => self.call.bot_is_lost(),
            op => panic!("the bot sent opcode {op}"),
        }
    }
}

async fn rest(
    Shared(discord): Shared<Discord>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let path = uri.path().strip_prefix("/api/v10").unwrap().to_owned();
    let mut world = discord.world();
    let authorized = headers["authorization"] == format!("Bot {}", world.token).as_str();
    assert!(
        headers["user-agent"]
            .to_str()
            .unwrap()
            .starts_with("DiscordBot (")
    );
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            json!({ "message": "401: Unauthorized", "code": 0 }).to_string(),
        );
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    world.requests.push(Request {
        method: method.to_string(),
        path: path.clone(),
        body: body.clone(),
    });
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let answer = match (method.as_str(), parts.as_slice()) {
        ("GET", ["applications", "@me"]) => {
            json!({ "id": "901", "name": "Scribe", "bot_require_code_grant": world.code_grant })
        }
        ("GET", ["gateway", "bot"]) => json!({
            "url": world.gateway_url,
            "session_start_limit": { "total": 1000, "remaining": 999, "reset_after": 0 },
        }),
        ("PUT", ["applications", "901", "guilds", _, "commands"]) => body,
        ("POST", ["interactions", _, _, "callback"]) => return (StatusCode::NO_CONTENT, String::new()),
        ("PATCH", ["webhooks", "901", _, "messages", "@original"])
        | ("POST", ["channels", _, "messages"])
        | ("PATCH", ["channels", _, "messages", _]) => {
            let silent = matches!(parts[..], ["channels", channel, ..]
                if world.silent.contains(&channel.parse().unwrap()));
            if !world.messages_work || silent {
                world.requests.pop();
                let refused = json!({ "message": "Missing Permissions", "code": 50013 });
                return (StatusCode::FORBIDDEN, refused.to_string());
            }
            world.messages += 1;
            json!({ "id": world.messages.to_string() })
        }
        ("PATCH", ["guilds", _, "members", "@me"]) => {
            let nick = body["nick"].as_str().map(str::to_owned);
            world.server().nick = nick;
            let mut member = world.member(BOT);
            member["guild_id"] = json!(SERVER.to_string());
            world.happens("GUILD_MEMBER_UPDATE", member);
            json!({})
        }
        ("GET", ["guilds", _, "members", user]) => world.member(user.parse().unwrap()),
        ("DELETE", ["users", "@me", "guilds", server]) => {
            let server: u64 = server.parse().unwrap();
            world.servers.remove(&server);
            world.happens("GUILD_DELETE", json!({ "id": server.to_string() }));
            return (StatusCode::NO_CONTENT, String::new());
        }
        other => panic!("the bot asked for {other:?}"),
    };
    (StatusCode::OK, answer.to_string())
}
