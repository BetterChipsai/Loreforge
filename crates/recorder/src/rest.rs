//! Discord's HTTP API: the few calls the recorder needs.

use std::time::Duration;

use reqwest::Method;
use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};

use crate::net::Net;

/// Discord asks for the bot's home page and version, in this form.
const USER_AGENT: &str = concat!(
    "DiscordBot (https://github.com/BetterChipsai/Loreforge, ",
    env!("CARGO_PKG_VERSION"),
    ")"
);
const TIMEOUT: Duration = Duration::from_secs(15);
/// The longest wait Discord may ask for before a call is given up.
const LONGEST_WAIT: f64 = 30.0;
const TRIES: u32 = 4;
/// No answer used here comes near this.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// A bot's token: whoever has it is the bot.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token([redacted])")
    }
}

impl Token {
    /// Takes what somebody copied from Discord's page. `None` if it can't be a token.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_matches('"');
        let text = text.strip_prefix("Bot ").unwrap_or(text).trim();
        let parts: Vec<&str> = text.split('.').collect();
        let right = |part: &&str| {
            part.len() >= 6
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        };
        (parts.len() == 3 && parts.iter().all(right) && text.len() <= 200).then(|| Self(text.to_owned()))
    }

    /// The token itself, to store it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Its last four characters, by which its owner knows it again.
    pub fn hint(&self) -> &str {
        &self.0[self.0.len() - 4..]
    }
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RestError {
    #[error("Discord doesn't accept the token")]
    Token,
    /// The bot lacks a permission.
    #[error("Discord doesn't allow that ({0})")]
    Forbidden(u64),
    #[error("Discord knows nothing of it")]
    NotFound,
    #[error("Discord answered with {0}")]
    Status(u16),
    #[error("Discord can't be reached: {0}")]
    Network(String),
}

/// The application a token belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    pub id: u64,
    pub name: String,
    /// "Requires OAuth2 code grant" is on, with which nobody can invite the bot.
    pub needs_code_grant: bool,
}

/// Somebody in a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub bot: bool,
}

#[derive(Debug, Clone)]
pub struct Rest {
    net: Net,
    token: Token,
}

impl Rest {
    pub fn new(net: Net, token: Token) -> Self {
        Self { net, token }
    }

    /// Whose token it is. Also the way to check one.
    pub async fn application(&self) -> Result<Application, RestError> {
        let answer = self.call(Method::GET, "/applications/@me", None).await?;
        let id = id(&answer["id"]).ok_or(RestError::NotFound)?;
        Ok(Application {
            id,
            name: answer["name"].as_str().unwrap_or("Discord bot").to_owned(),
            needs_code_grant: answer["bot_require_code_grant"].as_bool().unwrap_or(false),
        })
    }

    /// The address of the gateway, and how long to wait before signing in there.
    pub(crate) async fn gateway(&self) -> Result<(String, Duration), RestError> {
        let answer = self.call(Method::GET, "/gateway/bot", None).await?;
        let url = answer["url"].as_str().ok_or(RestError::NotFound)?.to_owned();
        let limit = &answer["session_start_limit"];
        let wait = if limit["remaining"].as_u64() == Some(0) {
            limit["reset_after"].as_u64().unwrap_or(60_000)
        } else {
            0
        };
        Ok((url, Duration::from_millis(wait)))
    }

    pub(crate) async fn set_commands(
        &self,
        application: u64,
        server: u64,
        commands: &Value,
    ) -> Result<(), RestError> {
        let path = format!("/applications/{application}/guilds/{server}/commands");
        self.call(Method::PUT, &path, Some(commands)).await.map(drop)
    }

    pub(crate) async fn leave(&self, server: u64) -> Result<(), RestError> {
        self.call(Method::DELETE, &format!("/users/@me/guilds/{server}"), None)
            .await
            .map(drop)
    }

    /// Sets the bot's nickname. `None` gives it its own name back.
    pub(crate) async fn rename(&self, server: u64, nick: Option<&str>) -> Result<(), RestError> {
        let path = format!("/guilds/{server}/members/@me");
        self.call(Method::PATCH, &path, Some(&json!({ "nick": nick })))
            .await
            .map(drop)
    }

    pub(crate) async fn person(&self, server: u64, user: u64) -> Result<Person, RestError> {
        let answer = self
            .call(Method::GET, &format!("/guilds/{server}/members/{user}"), None)
            .await?;
        person(&answer)
            .map(|(_, person)| person)
            .ok_or(RestError::NotFound)
    }

    /// Posts a message and returns its id.
    pub(crate) async fn post(&self, channel: u64, message: &Value) -> Result<u64, RestError> {
        let answer = self
            .call(
                Method::POST,
                &format!("/channels/{channel}/messages"),
                Some(message),
            )
            .await?;
        id(&answer["id"]).ok_or(RestError::NotFound)
    }

    pub(crate) async fn edit(&self, channel: u64, message: u64, to: &Value) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/messages/{message}");
        self.call(Method::PATCH, &path, Some(to)).await.map(drop)
    }

    /// Answers a command or a button. Discord waits three seconds for it.
    pub(crate) async fn answer(&self, interaction: &Interaction, answer: &Value) -> Result<(), RestError> {
        let path = format!("/interactions/{}/{}/callback", interaction.id, interaction.token);
        self.call(Method::POST, &path, Some(answer)).await.map(drop)
    }

    /// Writes the answer that was promised, and returns its id.
    pub(crate) async fn complete(
        &self,
        interaction: &Interaction,
        message: &Value,
    ) -> Result<u64, RestError> {
        let path = format!(
            "/webhooks/{}/{}/messages/@original",
            interaction.application, interaction.token
        );
        let answer = self.call(Method::PATCH, &path, Some(message)).await?;
        id(&answer["id"]).ok_or(RestError::NotFound)
    }

    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, RestError> {
        let mut tries = 0;
        loop {
            tries += 1;
            let wait = match self.once(method.clone(), path, body).await {
                Ok(answer) => return Ok(answer),
                Err((_, Some(wait))) if tries < TRIES => wait,
                Err((err, _)) => return Err(err),
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// One try. An error comes with a wait if another try may help.
    async fn once(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, (RestError, Option<Duration>)> {
        // `without_url`: the address of an interaction holds its token.
        let network = |err: reqwest::Error| {
            let err = err.without_url();
            tracing::debug!("a request to Discord failed: {err:?}");
            (RestError::Network(err.to_string()), Some(Duration::from_secs(1)))
        };
        let mut secret =
            HeaderValue::from_str(&format!("Bot {}", self.token.0)).map_err(|_| (RestError::Token, None))?;
        secret.set_sensitive(true);
        let mut request = self
            .net
            .http
            .request(method, format!("{}{path}", self.net.api))
            .timeout(TIMEOUT)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .header(AUTHORIZATION, secret);
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let mut response = request.send().await.map_err(network)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.parse::<f64>().ok());
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_ANSWER {
                return Err((RestError::Status(status), None));
            }
        }
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        match status {
            200..=299 => Ok(answer),
            401 => Err((RestError::Token, None)),
            403 => Err((RestError::Forbidden(answer["code"].as_u64().unwrap_or(0)), None)),
            404 => Err((RestError::NotFound, None)),
            429 => {
                let wait = answer["retry_after"].as_f64().or(retry_after).unwrap_or(1.0);
                let wait = (0.0..=LONGEST_WAIT)
                    .contains(&wait)
                    .then(|| Duration::from_secs_f64(wait + 0.1));
                Err((RestError::Status(status), wait))
            }
            500..=599 => Err((RestError::Status(status), Some(Duration::from_secs(1)))),
            _ => {
                tracing::debug!(status, %answer, "Discord refused a request");
                Err((RestError::Status(status), None))
            }
        }
    }
}

/// A command or a button somebody used.
#[derive(Clone)]
pub(crate) struct Interaction {
    pub id: u64,
    pub application: u64,
    pub token: String,
}

impl std::fmt::Debug for Interaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interaction")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Discord writes its ids as text, since they don't fit JavaScript's numbers.
pub(crate) fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

/// The person in one of Discord's member objects, by the name their server knows them by.
pub(crate) fn person(member: &Value) -> Option<(u64, Person)> {
    let user = &member["user"];
    let name = [&member["nick"], &user["global_name"], &user["username"]]
        .into_iter()
        .find_map(|name| name.as_str().map(str::trim).filter(|name| !name.is_empty()))?;
    let person = Person {
        name: name.to_owned(),
        bot: user["bot"].as_bool().unwrap_or(false),
    };
    Some((id(&user["id"])?, person))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a real token: three parts of the right form.
    const TOKEN: &str = "a-bot-for-tests.Gabcde.this-is_no-real-token-0123456789";

    #[test]
    fn a_token_is_taken_as_people_copy_it() {
        for text in [
            TOKEN.to_owned(),
            format!(" {TOKEN}\n"),
            format!("Bot {TOKEN}"),
            format!("\"{TOKEN}\""),
        ] {
            let token = Token::parse(&text).unwrap();
            assert_eq!(token.expose(), TOKEN);
            assert_eq!(token.hint(), "6789");
            assert!(!format!("{token:?}").contains("Gabcde"));
        }
        for text in [
            "",
            "abc",
            "a.b.c",
            "123456789012345678",
            &TOKEN[1..26],
            &TOKEN.replace('G', "ä"),
        ] {
            assert_eq!(Token::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_person_is_called_what_the_server_calls_them() {
        let member = |nick: Value, global: Value| json!({ "nick": nick, "user": { "id": "42", "username": "mira_92", "global_name": global } });
        let name = |member: &Value| person(member).unwrap().1.name;
        assert_eq!(
            name(&member(json!("Mira the Bold"), json!("Mira"))),
            "Mira the Bold"
        );
        assert_eq!(name(&member(Value::Null, json!("Mira"))), "Mira");
        assert_eq!(name(&member(json!(" "), Value::Null)), "mira_92");
        assert!(!person(&member(Value::Null, Value::Null)).unwrap().1.bot);
        assert!(person(&json!({})).is_none());
    }
}
