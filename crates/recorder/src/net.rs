//! How the recorder reaches Discord: HTTPS through the caller's `reqwest` client, and WebSockets on
//! the caller's TLS settings. Nothing here trusts a certificate the caller doesn't.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use rustls::pki_types::ServerName;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Raw;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use url::Url;

/// Discord's API. Everything else is found through it.
pub const API: &str = "https://discord.com/api/v10";
const CONNECT: Duration = Duration::from_secs(15);
const SEND: Duration = Duration::from_secs(10);

/// The ways out.
#[derive(Clone)]
pub struct Net {
    pub(crate) http: reqwest::Client,
    tls: TlsConnector,
    pub(crate) api: String,
    /// A stand-in for Discord on this computer, which speaks without TLS.
    local: bool,
}

impl std::fmt::Debug for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Net")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

/// Why a connection failed. Never holds an address, which may contain a secret.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct Broken(pub(crate) String);

impl Broken {
    fn new(text: impl std::fmt::Display) -> Self {
        Self(text.to_string())
    }
}

impl Net {
    /// `api` is [`API`]. An `http://` address is a stand-in for Discord, whose WebSockets then don't
    /// use TLS either.
    pub fn new(http: reqwest::Client, tls: Arc<rustls::ClientConfig>, api: &str) -> Self {
        Self {
            http,
            tls: TlsConnector::from(tls),
            api: api.trim_end_matches('/').to_owned(),
            local: api.starts_with("http://"),
        }
    }

    /// The address of a voice server.
    pub(crate) fn voice_url(&self, endpoint: &str) -> String {
        let scheme = if self.local { "ws" } else { "wss" };
        format!("{scheme}://{endpoint}/?v=8")
    }

    /// Opens a WebSocket that takes messages of at most `max` bytes.
    pub(crate) async fn connect(&self, url: &str, max: usize) -> Result<Socket, Broken> {
        timeout(CONNECT, self.open(url, max))
            .await
            .map_err(|_| Broken::new("Discord didn't answer in time"))?
    }

    async fn open(&self, url: &str, max: usize) -> Result<Socket, Broken> {
        let url = Url::parse(url).map_err(|_| Broken::new("Discord named an address that isn't one"))?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let secure = match url.scheme() {
            "wss" => true,
            "ws" if self.local => false,
            _ => return Err(Broken::new("Discord named an address without encryption")),
        };
        let port = url.port().unwrap_or(if secure { 443 } else { 80 });
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(Broken::new)?;
        let _ = tcp.set_nodelay(true);
        let stream: Box<dyn Stream> = if secure {
            let name = ServerName::try_from(host).map_err(Broken::new)?;
            Box::new(self.tls.connect(name, tcp).await.map_err(Broken::new)?)
        } else {
            Box::new(tcp)
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(max))
            .max_frame_size(Some(max));
        let (socket, _) = tokio_tungstenite::client_async_with_config(url.as_str(), stream, Some(config))
            .await
            .map_err(Broken::new)?;
        Ok(Socket(socket))
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub(crate) struct Socket(WebSocketStream<Box<dyn Stream>>);

/// What arrives on a WebSocket.
#[derive(Debug)]
pub(crate) enum Message {
    Json(Value),
    Binary(Vec<u8>),
    /// It is closed, with the code the other side gave.
    Closed(Option<u16>),
}

impl Socket {
    /// The next message. May be dropped and called again at any time.
    pub async fn next(&mut self) -> Message {
        loop {
            match self.0.next().await {
                Some(Ok(Raw::Text(text))) => match serde_json::from_str(&text) {
                    Ok(value) => return Message::Json(value),
                    Err(err) => tracing::debug!("Discord sent something that isn't JSON: {err}"),
                },
                Some(Ok(Raw::Binary(bytes))) => return Message::Binary(bytes.to_vec()),
                Some(Ok(Raw::Close(frame))) => return Message::Closed(frame.map(|frame| frame.code.into())),
                Some(Ok(_)) => {}
                Some(Err(err)) => {
                    tracing::debug!("a connection to Discord broke: {err}");
                    return Message::Closed(None);
                }
                None => return Message::Closed(None),
            }
        }
    }

    pub async fn json(&mut self, value: &Value) -> Result<(), Broken> {
        self.send(Raw::text(value.to_string())).await
    }

    pub async fn binary(&mut self, bytes: Vec<u8>) -> Result<(), Broken> {
        self.send(Raw::binary(bytes)).await
    }

    async fn send(&mut self, message: Raw) -> Result<(), Broken> {
        timeout(SEND, self.0.send(message))
            .await
            .map_err(|_| Broken::new("Discord took too long to read"))?
            .map_err(Broken::new)
    }

    /// Says goodbye with a code. Discord ends a session at 1000, and keeps it at others.
    pub async fn close(&mut self, code: u16) {
        let frame = CloseFrame {
            code: CloseCode::from(code),
            reason: "".into(),
        };
        let _ = timeout(Duration::from_secs(2), self.0.close(Some(frame))).await;
    }
}

/// A random number below `limit`, to keep many clients from doing something at the same moment.
pub(crate) fn random(limit: u64) -> u64 {
    let mut bytes = [0; 8];
    // Without randomness nothing is spread out, and nothing else depends on it.
    let _ = getrandom::fill(&mut bytes);
    u64::from_le_bytes(bytes) % limit.max(1)
}
