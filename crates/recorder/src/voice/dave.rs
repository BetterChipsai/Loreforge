//! Discord's end-to-end encryption of voice calls (DAVE, <https://daveprotocol.com>), which every
//! voice channel requires since March 2026. The bot is a member of the call's encryption group like
//! every other client.
//!
//! [`davey`] does the cryptography. This file is the order of events around it: which message of the
//! voice gateway leads to which step and which answer. It follows Discord's own libdave and the
//! `@discordjs/voice` client.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use davey::{DaveSession, MediaType, ProposalsOperationType};
use tracing::debug;

use super::receive::Keys;
use crate::opus;

/// The newest version of the protocol this client speaks, sent when it signs in to a call.
pub const VERSION: u16 = davey::DAVE_PROTOCOL_VERSION;
/// How long unencrypted sound is still accepted after a call became encrypted, in seconds.
const UPGRADE_GRACE: u32 = 10;
/// How long a transition takes at most.
const PATIENCE: Duration = Duration::from_secs(10);
/// The two bytes every encrypted frame ends with.
const MARKER: [u8; 2] = [0xfa, 0xfa];

/// What to send to the voice gateway.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Opcode 26.
    KeyPackage(Vec<u8>),
    /// Opcode 28.
    CommitWelcome(Vec<u8>),
    /// Opcode 23.
    Ready(u16),
    /// Opcode 31.
    Invalid(u16),
}

pub struct Dave {
    me: u64,
    channel: u64,
    /// The protocol version in use. 0: the call isn't end-to-end encrypted.
    version: u16,
    session: Option<DaveSession>,
    /// Transitions that were announced and not carried out yet, with the version each leads to.
    pending: HashMap<u16, u16>,
    /// A key package was sent, and the group hasn't taken this client in yet.
    awaiting: bool,
    /// The same, after the group was asked to take it in anew.
    recovering: bool,
    /// When the last of all this began.
    announced: Instant,
    /// The last transition that was carried out.
    last_transition: Option<u16>,
    downgraded: bool,
    /// Goes up whenever keys may have changed, so a frame that couldn't be decrypted is worth
    /// another try.
    revision: u64,
}

impl std::fmt::Debug for Dave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dave")
            .field("version", &self.version)
            .field("pending", &self.pending)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Dave {
    /// Starts with the version the gateway chose for the call.
    pub fn start(version: u16, me: u64, channel: u64) -> (Self, Vec<Answer>) {
        let mut dave = Self {
            me,
            channel,
            version,
            session: None,
            pending: HashMap::new(),
            awaiting: false,
            recovering: false,
            announced: Instant::now(),
            last_transition: None,
            downgraded: version == 0,
            revision: 0,
        };
        let answers = dave.restart();
        (dave, answers)
    }

    /// Whether the call is end-to-end encrypted at the moment.
    pub fn encrypted(&self) -> bool {
        self.version != 0 && !self.downgraded
    }

    /// Opcode 24. Epoch 1 means a new group.
    pub fn prepare_epoch(&mut self, epoch: u64, version: u16) -> Vec<Answer> {
        if epoch != 1 {
            return Vec::new();
        }
        self.version = version;
        self.recovering = false;
        self.restart()
    }

    /// Opcode 25.
    pub fn external_sender(&mut self, payload: &[u8]) {
        self.with_session("external sender", |session| session.set_external_sender(payload));
    }

    /// Opcode 27. `connected` are the users in the call.
    pub fn proposals(&mut self, payload: &[u8], connected: &HashSet<u64>) -> Vec<Answer> {
        let Some((kind, proposals)) = payload.split_first() else {
            return Vec::new();
        };
        let kind = match kind {
            0 => ProposalsOperationType::APPEND,
            1 => ProposalsOperationType::REVOKE,
            _ => return Vec::new(),
        };
        let expected: Vec<u64> = connected.iter().copied().chain([self.me]).collect();
        let commit = self.with_session("proposals", |session| {
            session.process_proposals(kind, proposals, Some(&expected))
        });
        match commit.flatten() {
            Some(commit) => {
                let welcome = commit.welcome.unwrap_or_default();
                vec![Answer::CommitWelcome([commit.commit, welcome].concat())]
            }
            None => Vec::new(),
        }
    }

    /// Opcode 29: a commit, which changes the group.
    pub fn commit(&mut self, payload: &[u8]) -> Vec<Answer> {
        self.change("commit", payload, |session, commit| {
            session.process_commit(commit, None)
        })
    }

    /// Opcode 30: a welcome, which makes this client a member.
    pub fn welcome(&mut self, payload: &[u8]) -> Vec<Answer> {
        self.change("welcome", payload, |session, welcome| {
            session.process_welcome(welcome, None).map(|()| true)
        })
    }

    fn change<E: std::fmt::Display>(
        &mut self,
        what: &str,
        payload: &[u8],
        step: impl FnOnce(&mut DaveSession, &[u8]) -> Result<bool, E>,
    ) -> Vec<Answer> {
        let Some((transition, message)) = payload.split_first_chunk::<2>() else {
            return Vec::new();
        };
        let transition = u16::from_be_bytes(*transition);
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        let result = match step(session, message) {
            Ok(false) => return Vec::new(),
            Ok(true) => session
                .prepare_transition(transition, session.protocol_version().get())
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        self.revision += 1;
        match result {
            Ok(()) if transition == 0 => {
                self.taken_in(0);
                Vec::new()
            }
            Ok(()) => {
                self.awaiting = false;
                self.recovering = false;
                self.pending.insert(transition, self.version);
                self.announced = Instant::now();
                vec![Answer::Ready(transition)]
            }
            Err(err) => {
                debug!(
                    transition,
                    "the {what} can't be used, asking for a new one: {err}"
                );
                self.recover_from(transition)
            }
        }
    }

    /// Opcode 21.
    pub fn prepare_transition(&mut self, transition: u16, version: u16) -> Vec<Answer> {
        self.pending.insert(transition, version);
        self.announced = Instant::now();
        self.revision += 1;
        if let Some(session) = &mut self.session {
            if let Err(err) = session.prepare_transition(transition, version) {
                debug!(transition, "a transition can't be prepared: {err}");
                return Vec::new();
            }
            if version == 0 {
                session.set_passthrough_mode(true, None);
            }
        }
        if transition == 0 {
            self.execute_transition(0);
            return Vec::new();
        }
        vec![Answer::Ready(transition)]
    }

    /// Opcode 22.
    pub fn execute_transition(&mut self, transition: u16) {
        let Some(version) = self.pending.remove(&transition) else {
            return;
        };
        self.revision += 1;
        if transition != 0
            && let Some(session) = &mut self.session
            && let Err(err) = session.execute_transition(transition)
        {
            debug!(transition, "a transition can't be carried out: {err}");
        }
        self.version = version;
        if version == 0 {
            self.downgraded = true;
        } else if self.downgraded && transition != 0 {
            self.downgraded = false;
            if let Some(session) = &mut self.session {
                session.set_passthrough_mode(false, Some(UPGRADE_GRACE));
            }
        }
        self.taken_in(transition);
    }

    fn taken_in(&mut self, transition: u16) {
        self.awaiting = false;
        self.recovering = false;
        self.last_transition = Some(transition);
    }

    /// Asks the gateway to put this client into the group anew, for when sound can't be decrypted.
    pub fn recover(&mut self) -> Vec<Answer> {
        match self.last_transition {
            Some(transition) => self.recover_from(transition),
            // It was never in the group, so there is nothing to take back.
            None => self.restart(),
        }
    }

    /// Nothing while that is under way already: the answer to the key package before would find
    /// only the one after it, and so on.
    fn recover_from(&mut self, transition: u16) -> Vec<Answer> {
        if self.recovering && self.announced.elapsed() < PATIENCE {
            return Vec::new();
        }
        self.recovering = true;
        let mut answers = vec![Answer::Invalid(transition)];
        answers.extend(self.restart());
        answers
    }

    /// Begins with a new group: a new key package for the gateway.
    fn restart(&mut self) -> Vec<Answer> {
        self.pending.clear();
        self.revision += 1;
        self.announced = Instant::now();
        self.awaiting = self.version != 0;
        let Some(version) = NonZeroU16::new(self.version) else {
            self.recovering = false;
            if let Some(session) = &mut self.session {
                let _ = session.reset();
                session.set_passthrough_mode(true, None);
            }
            return Vec::new();
        };
        let result = match &mut self.session {
            Some(session) => session
                .reinit(version, self.me, self.channel, None)
                .map_err(|err| err.to_string()),
            None => match DaveSession::new(version, self.me, self.channel, None) {
                Ok(session) => {
                    self.session = Some(session);
                    Ok(())
                }
                Err(err) => Err(err.to_string()),
            },
        };
        if let Err(err) = result {
            debug!("the end-to-end encryption can't start: {err}");
            return Vec::new();
        }
        let downgraded = self.downgraded;
        let package = self.with_session("key package", |session| {
            if downgraded {
                // Until the transition is carried out, the others still send without encryption.
                session.set_passthrough_mode(true, None);
            }
            session.create_key_package()
        });
        package.map(Answer::KeyPackage).into_iter().collect()
    }

    fn with_session<T, E: std::fmt::Display>(
        &mut self,
        what: &str,
        step: impl FnOnce(&mut DaveSession) -> Result<T, E>,
    ) -> Option<T> {
        match step(self.session.as_mut()?) {
            Ok(value) => Some(value),
            Err(err) => {
                debug!("the {what} of the end-to-end encryption can't be used: {err}");
                None
            }
        }
    }
}

impl Keys for Dave {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn changing(&self) -> bool {
        // One that never ends doesn't excuse silence forever.
        (self.awaiting || !self.pending.is_empty()) && self.announced.elapsed() < PATIENCE
    }

    fn open(&mut self, user: u64, frame: &[u8]) -> Option<Vec<u8>> {
        // Discord's servers make up the silence of a muted speaker, unencrypted.
        if opus::is_silence(frame) {
            return Some(frame.to_vec());
        }
        let encrypted = self.encrypted();
        match &mut self.session {
            Some(session) if session.is_ready() && (encrypted || session.can_passthrough(user)) => {
                session.decrypt(user, MediaType::AUDIO, frame).ok()
            }
            _ => (!encrypted && !frame.ends_with(&MARKER)).then(|| frame.to_vec()),
        }
    }

    fn who(&mut self, frame: &[u8]) -> Option<(u64, Vec<u8>)> {
        if !frame.ends_with(&MARKER) {
            return None;
        }
        let session = self.session.as_mut()?;
        let members = session.get_user_ids()?;
        members
            .into_iter()
            .filter(|user| *user != self.me)
            .find_map(|user| {
                let packet = session.decrypt(user, MediaType::AUDIO, frame).ok()?;
                // As long as it was, it wasn't decrypted but only passed on.
                (packet.len() < frame.len()).then_some((user, packet))
            })
    }
}
