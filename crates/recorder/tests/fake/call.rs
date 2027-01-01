//! The voice server of one channel: the encryption group, and the people in the call, who each are
//! a complete member of it.

use std::collections::{BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::sync::Arc;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
use davey::{DaveSession, ProposalsOperationType};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use super::mls::{self, Proposer};

const VERSION: NonZeroU16 = NonZeroU16::new(1).unwrap();
pub const KEY: [u8; 32] = [42; 32];

/// What the voice server sends to the bot.
#[derive(Debug, Clone)]
pub enum Out {
    Json(Value),
    Binary(u8, Vec<u8>),
    Close(u16),
    /// The connection breaks without a goodbye.
    Break,
}

pub struct Call {
    pub channel: u64,
    /// Whether the call is end-to-end encrypted.
    pub encrypted: bool,
    /// Whether the bot's commits are used instead of the others'.
    pub bot_commits: bool,
    /// Whether the server says who is behind which packets.
    pub names_speakers: bool,
    /// Gives the bot a broken welcome, this many times.
    pub broken_welcomes: u32,
    /// Keeps the bot's welcome back until [`Call::hand_over`].
    pub holds_welcome: bool,
    held: Option<Vec<u8>>,
    /// How often the bot said that it can't use what it was sent.
    pub lost: u32,
    /// People whose sound nobody can decrypt.
    pub garbled: BTreeSet<u64>,
    proposer: Proposer,
    pub people: Vec<Speaker>,
    pub bot: Option<Bot>,
    /// Who waits for somebody to form the group with.
    alone: Option<(u64, Vec<u8>)>,
    steps: VecDeque<Step>,
    running: Option<Running>,
    transition: u16,
    udp: Arc<UdpSocket>,
    nonce: u32,
}

/// The bot's side of the call.
pub struct Bot {
    pub user: u64,
    pub out: mpsc::UnboundedSender<Out>,
    pub address: Option<SocketAddr>,
    /// Whether it got its session description.
    pub ready: bool,
    pub member: bool,
    rejoin: bool,
}

pub struct Speaker {
    pub user: u64,
    pub ssrc: u32,
    session: DaveSession,
    member: bool,
    sequence: u16,
    clock: u32,
    named: bool,
}

#[derive(Debug)]
enum Step {
    Add(u64, Vec<u8>),
    Remove(u64),
}

/// A change of the group that isn't finished.
struct Running {
    joining: Option<u64>,
    /// The transition the bot hasn't answered yet.
    transition: Option<u16>,
}

impl Call {
    pub fn new(channel: u64, udp: Arc<UdpSocket>) -> Self {
        Self {
            channel,
            encrypted: true,
            bot_commits: false,
            names_speakers: true,
            broken_welcomes: 0,
            holds_welcome: false,
            held: None,
            lost: 0,
            garbled: BTreeSet::new(),
            proposer: Proposer::new(channel),
            people: Vec::new(),
            bot: None,
            alone: None,
            steps: VecDeque::new(),
            running: None,
            transition: 0,
            udp,
            nonce: 0,
        }
    }

    /// A new call like this one, in another channel.
    pub fn another(&self, channel: u64) -> Self {
        Self::new(channel, Arc::clone(&self.udp))
    }

    /// The welcome that was kept back reaches the bot.
    pub fn hand_over(&mut self) {
        self.holds_welcome = false;
        if let Some(welcome) = self.held.take() {
            self.to_bot(Out::Binary(30, welcome));
        }
    }

    /// Somebody joins the call.
    pub fn join(&mut self, user: u64, ssrc: u32) {
        let mut session = DaveSession::new(VERSION, user, self.channel, None).unwrap();
        session
            .set_external_sender(&self.proposer.introduction())
            .unwrap();
        let package = session.create_key_package().unwrap();
        self.people.push(Speaker {
            user,
            ssrc,
            session,
            member: false,
            sequence: ssrc as u16,
            clock: ssrc.wrapping_mul(77_777),
            named: false,
        });
        self.to_bot(Out::Json(
            json!({ "op": 11, "d": { "user_ids": [user.to_string()] } }),
        ));
        if self.encrypted {
            self.steps.push_back(Step::Add(user, package));
            self.go_on();
        }
    }

    pub fn leave(&mut self, user: u64) {
        let gone = self
            .people
            .iter()
            .position(|speaker| speaker.user == user)
            .unwrap();
        let member = self.people[gone].member;
        self.people.remove(gone);
        self.to_bot(Out::Json(
            json!({ "op": 13, "d": { "user_id": user.to_string() } }),
        ));
        if member {
            self.steps.push_back(Step::Remove(user));
            self.go_on();
        }
    }

    /// The bot signed in.
    pub fn bot_joins(&mut self, user: u64, out: mpsc::UnboundedSender<Out>) {
        self.bot = Some(Bot {
            user,
            out,
            address: None,
            ready: false,
            member: false,
            rejoin: false,
        });
        self.people.iter_mut().for_each(|speaker| speaker.named = false);
        let users: Vec<String> = self
            .people
            .iter()
            .map(|speaker| speaker.user.to_string())
            .collect();
        self.to_bot(Out::Json(json!({ "op": 11, "d": { "user_ids": users } })));
    }

    pub fn bot_leaves(&mut self) {
        let Some(bot) = self.bot.take() else {
            return;
        };
        if self.alone.as_ref().is_some_and(|(user, _)| *user == bot.user) {
            self.alone = None;
        }
        self.running = None;
        if bot.member {
            self.steps.push_back(Step::Remove(bot.user));
        }
        self.go_on();
    }

    /// The bot chose its protocol.
    pub fn bot_is_ready(&mut self, mode: &str) {
        let version = u8::from(self.encrypted);
        if let Some(bot) = &mut self.bot {
            bot.ready = true;
        }
        self.to_bot(Out::Json(json!({
            "op": 4,
            "d": { "mode": mode, "secret_key": KEY, "dave_protocol_version": version },
        })));
        if self.encrypted {
            self.to_bot(Out::Binary(25, self.proposer.introduction()));
        }
    }

    /// A binary message of the bot.
    pub fn bot_sends(&mut self, op: u8, content: &[u8]) {
        match op {
            26 => {
                let Some(bot) = &mut self.bot else { return };
                let user = bot.user;
                if std::mem::take(&mut bot.rejoin) && std::mem::take(&mut bot.member) {
                    self.steps.push_back(Step::Remove(user));
                }
                self.steps.push_back(Step::Add(user, content.to_vec()));
                self.go_on();
            }
            28 if self.bot_commits && self.running.as_ref().is_some_and(|r| r.transition.is_none()) => {
                let (commit, welcome) = mls::split(content);
                let bot = self.bot.as_ref().unwrap().user;
                self.committed(bot, &commit, welcome);
            }
            _ => {}
        }
    }

    /// The bot is ready for a transition.
    pub fn bot_is_prepared(&mut self, transition: u16) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.transition == Some(transition))
        {
            self.carry_out(transition);
        }
    }

    /// The bot couldn't use what it was sent.
    pub fn bot_is_lost(&mut self) {
        self.lost += 1;
        if let Some(bot) = &mut self.bot {
            bot.rejoin = true;
        }
        if let Some(transition) = self.running.as_ref().and_then(|running| running.transition) {
            self.carry_out(transition);
        }
    }

    fn go_on(&mut self) {
        while self.running.is_none() {
            let Some(step) = self.steps.pop_front() else {
                return;
            };
            match step {
                Step::Add(user, package) => self.add(user, package),
                Step::Remove(user) => self.remove(user),
            }
        }
    }

    fn epoch(&self) -> u64 {
        let member = self.people.iter().find(|speaker| speaker.member);
        member.map_or(0, |speaker| speaker.session.epoch().unwrap().as_u64())
    }

    fn is_bot(&self, user: u64) -> bool {
        self.bot.as_ref().is_some_and(|bot| bot.user == user)
    }

    fn bot_is_member(&self) -> bool {
        self.bot.as_ref().is_some_and(|bot| bot.member)
    }

    fn here(&self) -> Vec<u64> {
        let bot = self.bot.iter().map(|bot| bot.user);
        self.people
            .iter()
            .map(|speaker| speaker.user)
            .chain(bot)
            .collect()
    }

    fn add(&mut self, user: u64, package: Vec<u8>) {
        if !self.here().contains(&user) {
            return;
        }
        self.running = Some(Running {
            joining: Some(user),
            transition: None,
        });
        if self.people.iter().any(|speaker| speaker.member) {
            let proposal = self.proposer.add(self.epoch(), &package);
            self.propose(None, &proposal);
        } else if let Some((first, first_package)) = self.alone.take() {
            // Two people who are both not in a group yet hear of each other. One commit counts.
            let joiner = self.proposer.add(0, &package);
            let other = self.proposer.add(0, &first_package);
            let bot_first = self.is_bot(first);
            if (self.is_bot(user) && self.bot_commits) || bot_first && !self.bot_commits {
                self.running.as_mut().unwrap().joining = Some(first);
                self.propose(Some(first), &joiner);
                self.propose(Some(user), &other);
            } else {
                self.propose(Some(user), &other);
                self.propose(Some(first), &joiner);
            }
        } else {
            self.alone = Some((user, package));
            self.running = None;
        }
    }

    fn remove(&mut self, user: u64) {
        let Some(speaker) = self.people.iter().find(|speaker| speaker.member) else {
            if self.bot_is_member() {
                self.start_over();
            }
            return;
        };
        let leaf = mls::leaf(speaker.session.group().unwrap(), user);
        let proposal = self.proposer.remove(self.epoch(), leaf);
        self.running = Some(Running {
            joining: None,
            transition: None,
        });
        if self.people.iter().filter(|speaker| speaker.member).count() + usize::from(self.bot_is_member())
            == 1
        {
            // Whoever is left alone begins a new group.
            self.running = None;
            let speaker = self.people.iter_mut().find(|speaker| speaker.member).unwrap();
            speaker.member = false;
            speaker
                .session
                .reinit(VERSION, speaker.user, self.channel, None)
                .unwrap();
            self.alone = Some((speaker.user, speaker.session.create_key_package().unwrap()));
            return;
        }
        self.propose(None, &proposal);
    }

    /// The bot is alone in the group and has to begin a new one.
    fn start_over(&mut self) {
        self.bot.as_mut().unwrap().member = false;
        self.to_bot(Out::Json(
            json!({ "op": 24, "d": { "epoch": 1, "protocol_version": 1 } }),
        ));
        self.to_bot(Out::Json(
            json!({ "op": 21, "d": { "transition_id": 0, "protocol_version": 1 } }),
        ));
    }

    /// Sends a proposal to the members, or to one person who isn't a member yet.
    fn propose(&mut self, to: Option<u64>, proposal: &[u8]) {
        let here = self.here();
        let bot_gets_it = match to {
            Some(user) => self.is_bot(user),
            None => self.bot_is_member(),
        };
        if bot_gets_it {
            self.to_bot(Out::Binary(27, [&[0], proposal].concat()));
        }
        let mut chosen = None;
        for speaker in &mut self.people {
            if to.map_or(speaker.member, |user| speaker.user == user) {
                let commit = speaker
                    .session
                    .process_proposals(ProposalsOperationType::APPEND, proposal, Some(&here))
                    .unwrap()
                    .unwrap();
                chosen = Some((speaker.user, commit));
            }
        }
        // Somebody who is joining doesn't decide, unless the other one is the bot and may not.
        let running = self.running.as_ref().unwrap();
        if let Some((user, commit)) = chosen
            && !(self.bot_commits && self.bot_is_here_to_commit())
            && running.transition.is_none()
            && running.joining != Some(user)
        {
            self.committed(user, &commit.commit, commit.welcome);
        }
    }

    fn bot_is_here_to_commit(&self) -> bool {
        let joining = self.running.as_ref().and_then(|running| running.joining);
        self.bot
            .as_ref()
            .is_some_and(|bot| bot.ready && joining != Some(bot.user))
    }

    /// A commit was chosen: everybody gets it, and who joins gets the welcome.
    fn committed(&mut self, committer: u64, commit: &[u8], welcome: Option<Vec<u8>>) {
        self.transition += 1;
        let transition = self.transition;
        let joining = self.running.as_ref().unwrap().joining;
        let version = VERSION.get();
        let mut bot_takes_part = false;
        for speaker in &mut self.people {
            if Some(speaker.user) == joining {
                speaker
                    .session
                    .process_welcome(welcome.as_ref().unwrap(), None)
                    .unwrap();
            } else if speaker.member || speaker.user == committer {
                assert!(speaker.session.process_commit(commit, None).unwrap());
            } else {
                continue;
            }
            speaker.member = true;
            speaker.session.prepare_transition(transition, version).unwrap();
        }
        if let Some(user) = self.bot.as_ref().map(|bot| bot.user) {
            if Some(user) == joining {
                let mut welcome = welcome.unwrap();
                if self.broken_welcomes > 0 {
                    self.broken_welcomes -= 1;
                    let middle = welcome.len() / 2;
                    welcome[middle] ^= 0xff;
                }
                let welcome = [&transition.to_be_bytes()[..], &welcome].concat();
                if self.holds_welcome {
                    self.held = Some(welcome);
                } else {
                    self.to_bot(Out::Binary(30, welcome));
                }
                bot_takes_part = true;
            } else if self.bot_is_member() || user == committer {
                self.to_bot(Out::Binary(29, [&transition.to_be_bytes()[..], commit].concat()));
                bot_takes_part = true;
            }
        }
        if bot_takes_part {
            self.bot.as_mut().unwrap().member = true;
            self.running.as_mut().unwrap().transition = Some(transition);
        } else {
            self.carry_out(transition);
        }
    }

    fn carry_out(&mut self, transition: u16) {
        for speaker in &mut self.people {
            if speaker.member {
                speaker.session.execute_transition(transition).unwrap();
            }
        }
        if self.bot_is_member() {
            self.to_bot(Out::Json(
                json!({ "op": 22, "d": { "transition_id": transition } }),
            ));
        }
        self.running = None;
        self.go_on();
    }

    /// Whether everybody is in the group and nothing is changing.
    pub fn settled(&self) -> bool {
        let bot = self
            .bot
            .as_ref()
            .is_some_and(|bot| bot.ready && (bot.member || !self.encrypted));
        bot && self.running.is_none()
            && self.steps.is_empty()
            && (!self.encrypted || self.people.iter().all(|speaker| speaker.member))
    }

    /// Somebody says 20 ms of something. `pause` is how long they were silent before, in samples.
    pub fn say(&mut self, user: u64, packet: &[u8], pause: u32) {
        let speaker = self
            .people
            .iter_mut()
            .find(|speaker| speaker.user == user)
            .unwrap();
        speaker.sequence = speaker.sequence.wrapping_add(1);
        speaker.clock = speaker.clock.wrapping_add(960 + pause);
        let frame = if self.encrypted {
            match speaker.session.encrypt_opus(packet) {
                Ok(frame) => {
                    let mut frame = frame.into_owned();
                    if self.garbled.contains(&user) {
                        frame.iter_mut().take(20).for_each(|byte| *byte ^= 0x55);
                    }
                    frame
                }
                // Without a key nothing may be sent.
                Err(_) => return,
            }
        } else {
            packet.to_vec()
        };
        let (sequence, clock, ssrc) = (speaker.sequence, speaker.clock, speaker.ssrc);
        let introduce = self.names_speakers && !std::mem::replace(&mut speaker.named, true);
        if introduce {
            self.to_bot(Out::Json(json!({
                "op": 5,
                "d": { "user_id": user.to_string(), "ssrc": ssrc, "speaking": 1 },
            })));
        }
        let Some(address) = self
            .bot
            .as_ref()
            .filter(|bot| bot.ready)
            .and_then(|bot| bot.address)
        else {
            return;
        };
        // With a header extension of one word, as Discord's servers send it.
        let mut datagram = vec![0x90, 120];
        datagram.extend(sequence.to_be_bytes());
        datagram.extend(clock.to_be_bytes());
        datagram.extend(ssrc.to_be_bytes());
        datagram.extend([0xbe, 0xde, 0, 1]);
        self.nonce += 1;
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&self.nonce.to_be_bytes());
        let plain = [&[0x51, 0x80, 0x11, 0x00], &frame[..]].concat();
        let payload = Payload {
            msg: &plain,
            aad: &datagram,
        };
        let sealed = Aes256Gcm::new_from_slice(&KEY)
            .unwrap()
            .encrypt((&nonce).into(), payload)
            .unwrap();
        datagram.extend(sealed);
        datagram.extend(&nonce[..4]);
        let _ = self.udp.try_send_to(&datagram, address);
    }

    pub fn to_bot(&self, out: Out) {
        if let Some(bot) = &self.bot {
            let _ = bot.out.send(out);
        }
    }
}
