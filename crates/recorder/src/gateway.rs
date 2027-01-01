//! Discord's gateway: the connection on which a bot hears what happens on its servers.
//!
//! It is kept open for as long as the bot runs. When it breaks, the session is resumed, so nothing
//! that happened in between is missed.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, interval_at, sleep};
use tracing::{debug, info};

use crate::net::{Message, Net, Socket, random};
use crate::rest::{Rest, RestError, Token};

/// What the bot wants to hear about: its servers with their channels, and who is in which voice
/// channel. Neither needs an approval by Discord.
const INTENTS: u64 = (1 << 0) | (1 << 7);
/// A server with many channels can be a large message.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

/// What the gateway reports.
#[derive(Debug)]
pub(crate) enum Event {
    /// Signed in, with what Discord says about the bot.
    Ready(Value),
    /// The connection is back, and nothing was missed.
    Resumed,
    /// Something happened: its name and its content.
    Happened(String, Value),
    /// The connection is gone, and is being made again.
    Down(String),
    /// Discord refuses the bot for good.
    Refused(Refusal),
}

/// Why Discord refuses the bot for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The token isn't valid (any more).
    Token,
    /// Anything else, with Discord's code. No such code is expected.
    Other(u16),
}

/// A session that can be resumed.
#[derive(Debug)]
struct Session {
    id: String,
    url: String,
    seq: Option<u64>,
}

enum End {
    /// Connect again. The session may be resumed if there still is one.
    Again(String),
    Refused(Refusal),
    /// Nobody listens any more.
    Done,
}

/// Runs until Discord refuses the bot or `events` is closed.
pub(crate) async fn run(
    net: Net,
    token: Token,
    events: mpsc::UnboundedSender<Event>,
    mut commands: mpsc::UnboundedReceiver<Value>,
) {
    let rest = Rest::new(net.clone(), token.clone());
    let mut session: Option<Session> = None;
    let mut failures = 0u32;
    while !events.is_closed() {
        let started = Instant::now();
        let end = connection(&net, &token, &rest, &mut session, &events, &mut commands).await;
        let reason = match end {
            End::Again(reason) => reason,
            End::Refused(refusal) => {
                let _ = events.send(Event::Refused(refusal));
                return;
            }
            End::Done => return,
        };
        if started.elapsed() > Duration::from_secs(60) {
            failures = 0;
        }
        failures += 1;
        if failures > 4 {
            // The address for resuming may be gone for good.
            session = None;
        }
        debug!("the connection to Discord's gateway ended: {reason}");
        let _ = events.send(Event::Down(reason));
        let pause = Duration::from_secs(1 << failures.min(7)).min(LONGEST_PAUSE) / 2;
        let pause = pause + Duration::from_millis(random(1_000));
        tokio::select! {
            () = sleep(pause) => {}
            () = events.closed() => return,
        }
    }
}

/// Connects and waits for Discord's greeting. Returns the address, the connection and how often it
/// wants a sign of life.
async fn open(net: &Net, rest: &Rest, session: Option<&Session>) -> Result<(String, Socket, Duration), End> {
    let url = match session {
        Some(session) => session.url.clone(),
        None => match rest.gateway().await {
            Ok((url, wait)) => {
                if !wait.is_zero() {
                    info!(
                        "Discord lets this bot sign in again in {} minutes",
                        wait.as_secs() / 60 + 1
                    );
                    sleep(wait).await;
                }
                url
            }
            Err(RestError::Token) => return Err(End::Refused(Refusal::Token)),
            Err(err) => return Err(End::Again(err.to_string())),
        },
    };
    let url = format!("{}/?v=10&encoding=json", url.trim_end_matches('/'));
    let socket = net.connect(&url, MAX_MESSAGE).await;
    let mut socket = socket.map_err(|err| End::Again(err.to_string()))?;

    let hello = tokio::time::timeout(Duration::from_secs(15), socket.next()).await;
    let Ok(Message::Json(hello)) = hello else {
        return Err(End::Again("Discord's gateway didn't say hello".to_owned()));
    };
    let beat = hello["d"]["heartbeat_interval"]
        .as_u64()
        .unwrap_or(41_250)
        .max(100);
    Ok((url, socket, Duration::from_millis(beat)))
}

async fn connection(
    net: &Net,
    token: &Token,
    rest: &Rest,
    session: &mut Option<Session>,
    events: &mpsc::UnboundedSender<Event>,
    commands: &mut mpsc::UnboundedReceiver<Value>,
) -> End {
    let opened = tokio::select! {
        biased;
        () = events.closed() => return End::Done,
        opened = open(net, rest, session.as_ref()) => opened,
    };
    let (url, mut socket, beat) = match opened {
        Ok(opened) => opened,
        Err(end) => return end,
    };
    let first = Instant::now() + beat.mul_f64(random(1_000) as f64 / 1_000.0);
    let mut heartbeat = interval_at(first, beat);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut answered = true;

    let greeting = match &*session {
        Some(session) => json!({
            "op": 6,
            "d": { "token": token.expose(), "session_id": session.id, "seq": session.seq },
        }),
        None => json!({
            "op": 2,
            "d": {
                "token": token.expose(),
                "intents": INTENTS,
                "properties": { "os": std::env::consts::OS, "browser": "loreforge", "device": "loreforge" },
            },
        }),
    };
    if let Err(err) = socket.json(&greeting).await {
        return End::Again(err.to_string());
    }
    let mut signed_in = false;

    loop {
        let message = tokio::select! {
            biased;
            () = events.closed() => {
                socket.close(1000).await;
                return End::Done;
            }
            _ = heartbeat.tick() => {
                if !answered {
                    socket.close(4000).await;
                    return End::Again("Discord's gateway stopped answering".to_owned());
                }
                answered = false;
                let seq = session.as_ref().and_then(|session| session.seq);
                if let Err(err) = socket.json(&json!({ "op": 1, "d": seq })).await {
                    return End::Again(err.to_string());
                }
                continue;
            }
            message = socket.next() => message,
            Some(command) = commands.recv(), if signed_in => {
                if let Err(err) = socket.json(&command).await {
                    return End::Again(err.to_string());
                }
                continue;
            }
        };
        let mut message = match message {
            Message::Json(message) => message,
            Message::Binary(_) => continue,
            Message::Closed(code) => {
                return match code {
                    Some(4004) => End::Refused(Refusal::Token),
                    Some(code @ 4010..=4014) => End::Refused(Refusal::Other(code)),
                    Some(code) => {
                        // At 1000 and 1001 a session ends only if it is the bot that says so.
                        if matches!(code, 4007 | 4009) {
                            *session = None;
                        }
                        End::Again(format!("Discord's gateway closed the connection ({code})"))
                    }
                    None => End::Again("the connection to Discord's gateway broke".to_owned()),
                };
            }
        };
        match message["op"].as_u64() {
            Some(0) => {
                let content = message["d"].take();
                let name = message["t"].as_str().unwrap_or_default();
                if name == "READY" {
                    *session = Some(Session {
                        id: content["session_id"].as_str().unwrap_or_default().to_owned(),
                        url: content["resume_gateway_url"].as_str().unwrap_or(&url).to_owned(),
                        seq: None,
                    });
                }
                if let (Some(session), Some(seq)) = (&mut *session, message["s"].as_u64()) {
                    session.seq = Some(seq);
                }
                let event = match name {
                    "READY" => Event::Ready(content),
                    "RESUMED" => Event::Resumed,
                    name => Event::Happened(name.to_owned(), content),
                };
                let begins = matches!(event, Event::Ready(_) | Event::Resumed);
                if events.send(event).is_err() {
                    socket.close(1000).await;
                    return End::Done;
                }
                if begins && !signed_in {
                    signed_in = true;
                    for command in still_wanted(commands) {
                        if let Err(err) = socket.json(&command).await {
                            return End::Again(err.to_string());
                        }
                    }
                }
            }
            Some(1) => {
                let seq = session.as_ref().and_then(|session| session.seq);
                if let Err(err) = socket.json(&json!({ "op": 1, "d": seq })).await {
                    return End::Again(err.to_string());
                }
            }
            Some(7) => {
                socket.close(4000).await;
                return End::Again("Discord asked to connect again".to_owned());
            }
            Some(9) => {
                if message["d"].as_bool() != Some(true) {
                    *session = None;
                }
                socket.close(4000).await;
                return End::Again("Discord ended the session".to_owned());
            }
            Some(11) => answered = true,
            _ => {}
        }
    }
}

/// The commands that piled up while nobody could send them. All of them move the bot between voice
/// channels, and only the last move on each server counts.
fn still_wanted(commands: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    let mut wanted: Vec<Value> = Vec::new();
    while let Ok(command) = commands.try_recv() {
        if command["d"]["channel_id"].is_null() {
            let server = &command["d"]["guild_id"];
            wanted.retain(|before| before["d"]["guild_id"] != *server);
        }
        wanted.push(command);
    }
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_move_on_each_server_is_sent_late() {
        let (sender, mut commands) = mpsc::unbounded_channel();
        let to = |server: u32, channel: Value| json!({ "op": 4, "d": { "guild_id": server.to_string(), "channel_id": channel } });
        for command in [
            to(1, json!("5")),
            to(1, Value::Null),
            to(1, json!("5")),
            to(1, Value::Null),
            to(2, json!("7")),
            to(2, Value::Null),
            to(2, json!("8")),
        ] {
            sender.send(command).unwrap();
        }
        assert_eq!(
            still_wanted(&mut commands),
            [to(1, Value::Null), to(2, Value::Null), to(2, json!("8"))]
        );
    }
}
