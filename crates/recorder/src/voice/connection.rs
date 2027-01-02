//! One connection to a voice server: the WebSocket on which the server says who is there and which
//! keys are in use, and the UDP socket on which the sound arrives.
//!
//! It only listens. A WebSocket that breaks is resumed while the sound goes on arriving. Everything
//! else that goes wrong ends the connection, and the recording asks Discord for a new one.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use super::dave::{self, Answer, Dave};
use super::receive::Receiver;
use super::rtp::{self, Cipher};
use crate::net::{Message, Net, Socket};
use crate::rest::id;
use crate::timeline::{Clock, Frame};

/// No message of a voice server comes near this.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;
const TICK: Duration = Duration::from_millis(100);
/// Keeps the way through a router open.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// Packets that wait while the WebSocket is being resumed: a minute of ten people speaking at once.
const WAITING_PACKETS: usize = 30_000;

/// What is needed to sign in to a voice server.
#[derive(Clone)]
pub(crate) struct Ticket {
    pub server: u64,
    pub channel: u64,
    pub me: u64,
    pub session: String,
    pub token: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Patience {
    /// How long signing in and resuming may take.
    pub answer: Duration,
    /// How long somebody may speak without being heard before the connection ends with
    /// [`End::Deaf`]. `None` for as long as they like.
    pub silence: Option<Duration>,
    /// Whether the connection ends with [`End::Unreadable`] when nobody can be decrypted on it.
    pub readable: bool,
}

/// What a connection reports, together with its number.
#[derive(Debug)]
pub(crate) enum Heard {
    /// Signed in: from now on everything spoken arrives.
    Connected,
    Frames(Vec<Frame>),
    /// It is over, and nothing more will come.
    Ended(End),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum End {
    /// Asked for.
    Stopped,
    /// The server ended the call: it was moved, or the bot was removed from the channel.
    Closed(u16),
    /// Nothing comes back over UDP.
    NoUdp,
    /// Somebody speaks, and no sound arrives.
    Deaf,
    /// Sound arrives, and nothing of it could ever be decrypted.
    Unreadable,
    /// Anything else. Another connection may work.
    Broken(String),
}

/// Runs until `stop` is used or dropped, or the connection ends. `number` counts the connections of
/// the recording.
pub(crate) async fn run(
    net: Net,
    ticket: Ticket,
    clock: Clock,
    number: u32,
    patience: Patience,
    out: mpsc::UnboundedSender<(u32, Heard)>,
    stop: oneshot::Receiver<()>,
) {
    let mut stop = stop;
    let call = tokio::select! {
        biased;
        _ = &mut stop => Err(End::Stopped),
        call = Call::open(net, ticket, clock, number, patience, out.clone()) => call,
    };
    let end = match call {
        Ok(mut call) => {
            let end = call.run(&mut stop).await;
            // What arrived while the WebSocket was being resumed still waits.
            let _ = call.take_in().await;
            let receiver = std::mem::take(&mut call.receiver);
            if let Some(dave) = &mut call.dave {
                let _ = out.send((number, Heard::Frames(receiver.finish(dave))));
            }
            call.socket.close(1000).await;
            end
        }
        Err(end) => end,
    };
    debug!("the connection to the voice server ended: {end:?}");
    let _ = out.send((number, Heard::Ended(end)));
}

struct Call {
    net: Net,
    ticket: Ticket,
    clock: Clock,
    number: u32,
    out: mpsc::UnboundedSender<(u32, Heard)>,
    socket: Socket,
    /// The number of the last message that had one.
    seq: Option<u16>,
    started: Instant,
    beat: Option<Beat>,
    /// Signing in or resuming, since when.
    unfinished: Option<Instant>,
    resuming: bool,
    /// The WebSocket broke and can be resumed.
    interrupted: bool,
    media: Option<Media>,
    cipher: Option<Cipher>,
    dave: Option<Dave>,
    connected: HashSet<u64>,
    receiver: Receiver,
    /// Speakers that were announced and not heard yet.
    announced: HashMap<u32, Instant>,
    patience: Patience,
    key_attempts: u32,
    last_key_attempt: Option<Instant>,
}

struct Beat {
    every: Duration,
    next: Instant,
    answered: bool,
}

/// The UDP socket, and the task that reads it.
struct Media {
    socket: Arc<UdpSocket>,
    packets: mpsc::Receiver<(u64, Vec<u8>)>,
    reader: JoinHandle<()>,
    ssrc: u32,
    mode: &'static str,
    /// Whether the own address is known.
    discovered: bool,
    next_send: Instant,
    counter: u64,
}

impl Drop for Media {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Call {
    async fn open(
        net: Net,
        ticket: Ticket,
        clock: Clock,
        number: u32,
        patience: Patience,
        out: mpsc::UnboundedSender<(u32, Heard)>,
    ) -> Result<Self, End> {
        let mut socket = net
            .connect(&net.voice_url(&ticket.endpoint), MAX_MESSAGE)
            .await
            .map_err(|err| End::Broken(err.to_string()))?;
        let identify = json!({
            "op": 0,
            "d": {
                "server_id": ticket.server.to_string(),
                "user_id": ticket.me.to_string(),
                "session_id": ticket.session,
                "token": ticket.token,
                "max_dave_protocol_version": dave::VERSION,
            },
        });
        socket
            .json(&identify)
            .await
            .map_err(|err| End::Broken(err.to_string()))?;
        Ok(Self {
            net,
            ticket,
            clock,
            number,
            out,
            socket,
            seq: None,
            started: Instant::now(),
            beat: None,
            unfinished: Some(Instant::now()),
            resuming: false,
            interrupted: false,
            media: None,
            cipher: None,
            dave: None,
            connected: HashSet::new(),
            receiver: Receiver::new(number),
            announced: HashMap::new(),
            patience,
            key_attempts: 0,
            last_key_attempt: None,
        })
    }

    async fn run(&mut self, stop: &mut oneshot::Receiver<()>) -> End {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // In this order: new keys are taken in before the sound that needs them.
            let step = tokio::select! {
                biased;
                _ = &mut *stop => return End::Stopped,
                message = self.socket.next() => self.message(message).await,
                _ = tick.tick() => self.tick().await,
                Some((arrived, packet)) = next_packet(&mut self.media) => self.packet(arrived, &packet).await,
            };
            if let Err(end) = step {
                return end;
            }
            if std::mem::take(&mut self.interrupted) {
                let resumed = tokio::select! {
                    biased;
                    _ = &mut *stop => return End::Stopped,
                    resumed = self.resume() => resumed,
                };
                if let Err(end) = resumed {
                    return end;
                }
            }
            if self.out.is_closed() {
                return End::Stopped;
            }
        }
    }

    async fn message(&mut self, message: Message) -> Result<(), End> {
        match message {
            Message::Json(message) => {
                self.seq = message["seq"].as_u64().map(|seq| seq as u16).or(self.seq);
                self.json(&message).await
            }
            Message::Binary(bytes) => {
                let Some((seq, [op, payload @ ..])) = bytes.split_first_chunk::<2>() else {
                    return Ok(());
                };
                self.seq = Some(u16::from_be_bytes(*seq));
                self.binary(*op, payload).await
            }
            Message::Closed(code) => self.closed(code),
        }
    }

    fn closed(&mut self, code: Option<u16>) -> Result<(), End> {
        debug!(?code, "the voice server closed the connection");
        let resumable = code.is_none_or(|code| code < 4000 || code == 4015);
        if self.cipher.is_none() || self.resuming || !resumable {
            return Err(match code {
                Some(code @ (4014 | 4021 | 4022)) => End::Closed(code),
                Some(code) => End::Broken(format!("the voice server closed the connection ({code})")),
                None => End::Broken("the connection to the voice server broke".to_owned()),
            });
        }
        self.interrupted = true;
        Ok(())
    }

    /// Connects again and goes on. Meanwhile the sound waits in the channel of [`Media`].
    async fn resume(&mut self) -> Result<(), End> {
        let broken = |err: crate::net::Broken| End::Broken(err.to_string());
        let url = self.net.voice_url(&self.ticket.endpoint);
        self.socket = self.net.connect(&url, MAX_MESSAGE).await.map_err(broken)?;
        let resume = json!({
            "op": 7,
            "d": {
                "server_id": self.ticket.server.to_string(),
                "session_id": self.ticket.session,
                "token": self.ticket.token,
                "seq_ack": self.seq.map_or(-1, i64::from),
            },
        });
        self.socket.json(&resume).await.map_err(broken)?;
        self.beat = None;
        self.resuming = true;
        self.unfinished = Some(Instant::now());
        Ok(())
    }

    async fn json(&mut self, message: &Value) -> Result<(), End> {
        let content = &message["d"];
        let transition = content["transition_id"].as_u64().unwrap_or(0) as u16;
        let version = content["protocol_version"].as_u64().unwrap_or(0) as u16;
        if matches!(message["op"].as_u64(), Some(21 | 22 | 24)) {
            self.take_in().await?;
        }
        match message["op"].as_u64() {
            // Hello.
            Some(8) => {
                let every = content["heartbeat_interval"]
                    .as_f64()
                    .unwrap_or(13_750.0)
                    .clamp(100.0, 120_000.0);
                let every = Duration::from_secs_f64(every / 1_000.0);
                self.beat = Some(Beat {
                    every,
                    next: Instant::now() + every / 2,
                    answered: true,
                });
            }
            Some(6) => {
                if let Some(beat) = &mut self.beat {
                    beat.answered = true;
                }
            }
            // Ready: where the sound comes from.
            Some(2) => self.media = Some(Media::open(content, self.clock).await?),
            // Session description: the keys of the transport.
            Some(4) => self.described(content).await?,
            // Resumed.
            Some(9) => {
                self.resuming = false;
                self.unfinished = None;
            }
            // Somebody speaks.
            Some(5) => {
                if let (Some(user), Some(ssrc)) = (id(&content["user_id"]), content["ssrc"].as_u64()) {
                    let ssrc = ssrc as u32;
                    self.receiver.name(ssrc, user);
                    if content["speaking"].as_u64().unwrap_or(0) & 1 == 1 {
                        self.announced.entry(ssrc).or_insert_with(Instant::now);
                    }
                }
            }
            // Which streams somebody has.
            Some(12) => {
                if let (Some(user), Some(ssrc @ 1..)) =
                    (id(&content["user_id"]), content["audio_ssrc"].as_u64())
                {
                    self.receiver.name(ssrc as u32, user);
                }
            }
            // Who came, and who went.
            Some(11) => {
                let users = content["user_ids"].as_array();
                self.connected.extend(users.into_iter().flatten().filter_map(id));
            }
            Some(13) => {
                if let Some(user) = id(&content["user_id"]) {
                    self.connected.remove(&user);
                    self.announced.clear();
                    self.receiver.left(user);
                }
            }
            // The end-to-end encryption.
            Some(21) => {
                let answers = self
                    .dave
                    .as_mut()
                    .map(|dave| dave.prepare_transition(transition, version));
                self.answer(answers).await?;
            }
            Some(22) => {
                if let Some(dave) = &mut self.dave {
                    dave.execute_transition(transition);
                }
            }
            Some(24) => {
                let epoch = content["epoch"].as_u64().unwrap_or(0);
                let answers = self.dave.as_mut().map(|dave| dave.prepare_epoch(epoch, version));
                self.answer(answers).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Decrypts everything that is here already, before the keys change: those of somebody who
    /// left are gone afterwards, and their last words may still be waiting.
    async fn take_in(&mut self) -> Result<(), End> {
        while let Some((arrived, packet)) = self
            .media
            .as_mut()
            .and_then(|media| media.packets.try_recv().ok())
        {
            self.packet(arrived, &packet).await?;
        }
        if let Some(dave) = &mut self.dave {
            self.receiver.open(dave);
        }
        Ok(())
    }

    async fn binary(&mut self, op: u8, payload: &[u8]) -> Result<(), End> {
        if matches!(op, 29 | 30) {
            self.take_in().await?;
        }
        let Some(dave) = &mut self.dave else {
            return Ok(());
        };
        let answers = match op {
            25 => {
                dave.external_sender(payload);
                Vec::new()
            }
            27 => dave.proposals(payload, &self.connected),
            29 => dave.commit(payload),
            30 => dave.welcome(payload),
            _ => Vec::new(),
        };
        self.answer(Some(answers)).await
    }

    async fn answer(&mut self, answers: Option<Vec<Answer>>) -> Result<(), End> {
        for answer in answers.into_iter().flatten() {
            let sent = match answer {
                Answer::KeyPackage(package) => self.socket.binary([vec![26], package].concat()).await,
                Answer::CommitWelcome(commit) => self.socket.binary([vec![28], commit].concat()).await,
                Answer::Ready(transition) => {
                    self.socket
                        .json(&json!({ "op": 23, "d": { "transition_id": transition } }))
                        .await
                }
                Answer::Invalid(transition) => {
                    self.socket
                        .json(&json!({ "op": 31, "d": { "transition_id": transition } }))
                        .await
                }
            };
            if sent.is_err() {
                // The socket reports that it is closed, and is then resumed.
                break;
            }
        }
        Ok(())
    }

    async fn described(&mut self, content: &Value) -> Result<(), End> {
        let mode = content["mode"].as_str().unwrap_or_default();
        let key: Vec<u8> = content["secret_key"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|byte| byte.as_u64()?.try_into().ok())
            .collect();
        let cipher = Cipher::new(mode, &key).ok_or_else(|| {
            End::Broken("the voice server chose an encryption this bot doesn't know".to_owned())
        })?;
        self.cipher = Some(cipher);
        self.unfinished = None;
        if self.dave.is_none() {
            let version = content["dave_protocol_version"].as_u64().unwrap_or(0) as u16;
            debug!(version, mode, "signed in to the voice server");
            let (dave, answers) = Dave::start(version, self.ticket.me, self.ticket.channel);
            self.dave = Some(dave);
            self.answer(Some(answers)).await?;
            let _ = self.out.send((self.number, Heard::Connected));
        }
        Ok(())
    }

    async fn packet(&mut self, arrived: u64, datagram: &[u8]) -> Result<(), End> {
        let Some(media) = &mut self.media else {
            return Ok(());
        };
        if !media.discovered {
            if let Some((address, port)) = rtp::discovered(datagram) {
                media.discovered = true;
                let select = json!({
                    "op": 1,
                    "d": {
                        "protocol": "udp",
                        "data": { "address": address, "port": port, "mode": media.mode },
                    },
                });
                self.socket
                    .json(&select)
                    .await
                    .map_err(|err| End::Broken(err.to_string()))?;
            }
            return Ok(());
        }
        if let Some(packet) = self.cipher.as_ref().and_then(|cipher| cipher.open(datagram)) {
            self.announced.clear();
            self.receiver.take(packet, arrived);
        }
        Ok(())
    }

    /// Everything that happens by the clock.
    async fn tick(&mut self) -> Result<(), End> {
        let now = Instant::now();
        if self
            .unfinished
            .is_some_and(|since| now - since > self.patience.answer)
        {
            let unheard = self.media.as_ref().is_some_and(|media| !media.discovered);
            return Err(if unheard {
                End::NoUdp
            } else {
                End::Broken("the voice server took too long to answer".to_owned())
            });
        }
        if let Some(media) = &mut self.media {
            media.tick(now).await;
        }
        if let Some(beat) = &mut self.beat
            && now >= beat.next
        {
            if !beat.answered {
                debug!("the voice server stopped answering");
                self.socket.close(4000).await;
                return self.closed(None);
            }
            beat.answered = false;
            beat.next = now + beat.every;
            let beat = json!({
                "op": 3,
                "d": {
                    "t": self.started.elapsed().as_millis() as u64,
                    "seq_ack": self.seq.map_or(-1, i64::from),
                },
            });
            // A failure shows as a closed socket.
            let _ = self.socket.json(&beat).await;
        }

        let Some(dave) = &mut self.dave else {
            return Ok(());
        };
        let frames = self.receiver.frames(self.clock.now(), dave);
        if !frames.is_empty() {
            let _ = self.out.send((self.number, Heard::Frames(frames)));
        }
        // The pause between two attempts doubles with each that changed nothing.
        let pause = self.patience.answer * (1 << self.key_attempts.saturating_sub(1).min(5));
        if self.receiver.trouble() && self.last_key_attempt.is_none_or(|last| now - last > pause) {
            if self.receiver.heard() {
                self.key_attempts = 0;
            }
            if self.key_attempts >= 2 && self.patience.readable && !self.receiver.ever_heard() {
                return Err(End::Unreadable);
            }
            self.key_attempts += 1;
            self.last_key_attempt = Some(now);
            warn!("the sound of somebody in the call can't be decrypted, asking for new keys");
            self.receiver.new_keys();
            let answers = dave.recover();
            self.answer(Some(answers)).await?;
        }
        if let Some(silence) = self.patience.silence
            && !self.resuming
            && self.announced.values().any(|since| now - *since > silence)
        {
            return Err(End::Deaf);
        }
        Ok(())
    }
}

impl Media {
    async fn open(ready: &Value, clock: Clock) -> Result<Self, End> {
        let wrong = || End::Broken("the voice server's greeting is incomplete".to_owned());
        let ip: IpAddr = ready["ip"]
            .as_str()
            .and_then(|ip| ip.parse().ok())
            .ok_or_else(wrong)?;
        let port: u16 = ready["port"]
            .as_u64()
            .and_then(|port| port.try_into().ok())
            .ok_or_else(wrong)?;
        let ssrc = ready["ssrc"].as_u64().ok_or_else(wrong)? as u32;
        let offered = ready["modes"].as_array().ok_or_else(wrong)?;
        let mode = rtp::MODES
            .into_iter()
            .find(|mode| offered.iter().any(|offer| offer == mode))
            .ok_or_else(|| End::Broken("the voice server offers no encryption this bot knows".to_owned()))?;

        let own: SocketAddr = match ip {
            IpAddr::V4(_) => ([0, 0, 0, 0], 0).into(),
            IpAddr::V6(_) => ([0u16; 8], 0).into(),
        };
        let broken = |err: std::io::Error| End::Broken(err.to_string());
        let socket = Arc::new(UdpSocket::bind(own).await.map_err(broken)?);
        socket.connect((ip, port)).await.map_err(broken)?;
        let (sender, packets) = mpsc::channel(WAITING_PACKETS);
        let reading = Arc::clone(&socket);
        let reader = tokio::spawn(async move {
            let mut buffer = vec![0; 4_096];
            loop {
                match reading.recv(&mut buffer).await {
                    Ok(length) => {
                        // Full only if nobody took any for a minute.
                        let _ = sender.try_send((clock.now(), buffer[..length].to_vec()));
                    }
                    // Such as a report that an earlier packet wasn't delivered.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        Ok(Self {
            socket,
            packets,
            reader,
            ssrc,
            mode,
            discovered: false,
            next_send: Instant::now(),
            counter: 0,
        })
    }

    async fn tick(&mut self, now: Instant) {
        if now < self.next_send {
            return;
        }
        if self.discovered {
            self.next_send = now + KEEP_ALIVE;
            let _ = self.socket.send(&self.counter.to_le_bytes()).await;
            self.counter += 1;
        } else {
            self.next_send = now + Duration::from_secs(1);
            let _ = self.socket.send(&rtp::discovery(self.ssrc)).await;
        }
    }
}

async fn next_packet(media: &mut Option<Media>) -> Option<(u64, Vec<u8>)> {
    match media {
        Some(media) => media.packets.recv().await,
        None => std::future::pending().await,
    }
}
