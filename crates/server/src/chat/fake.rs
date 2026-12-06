//! Models for tests (always compiled, like `ReleaseSource::serving`): a scripted one that decides
//! its answers from the request, and one that is never reachable.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::StreamExt;
use serde_json::Value;
use tokio::sync::Notify;

use super::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelStream, ModelToolCall, ModelUsage,
};

/// One step of a scripted round.
#[derive(Debug, Clone)]
pub enum Beat {
    /// A text delta.
    Text(String),
    /// A complete tool call.
    Call {
        name: String,
        args: Value,
    },
    /// Wait until the notify is signalled (to hold a turn open).
    Wait(Arc<Notify>),
    Sleep(Duration),
    /// The stream fails here.
    Fail(ModelError),
    /// The stream ends without `Done`.
    Truncate,
    /// The round ends here, with the model server's count of prompt tokens.
    Finish {
        prompt_tokens: u32,
    },
}

impl Beat {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn call(name: impl Into<String>, args: Value) -> Self {
        Self::Call {
            name: name.into(),
            args,
        }
    }
}

type Script = dyn Fn(&ModelRequest, usize) -> Vec<Beat> + Send + Sync;

/// A model that answers by running a script. The script gets the request and the round of this
/// turn (0 for the first request after the person's message, then one more per tool round) and
/// returns the beats of that round; `Done` follows them unless they fail or truncate.
pub struct ScriptedModel {
    script: Box<Script>,
    requests: Mutex<Vec<ModelRequest>>,
    dropped: Arc<AtomicUsize>,
}

impl std::fmt::Debug for ScriptedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedModel").finish_non_exhaustive()
    }
}

impl ScriptedModel {
    pub fn new(script: impl Fn(&ModelRequest, usize) -> Vec<Beat> + Send + Sync + 'static) -> Self {
        Self {
            script: Box::new(script),
            requests: Mutex::new(Vec::new()),
            dropped: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Calls each of `calls` in the first round, then answers with all the tool results it was
    /// sent, joined. Everything the model saw so ends up in the stream and the transcript, which
    /// is what a leak canary needs to look at.
    pub fn echo_tools(calls: Vec<(String, Value)>) -> Self {
        Self::new(move |request, round| {
            if round == 0 {
                return calls
                    .iter()
                    .map(|(name, args)| Beat::call(name.clone(), args.clone()))
                    .collect();
            }
            let results: Vec<&str> = request
                .messages
                .iter()
                .rev()
                .take_while(|message| !matches!(message, ModelMessage::User(_)))
                .filter_map(|message| match message {
                    ModelMessage::Tool { content, .. } => Some(content.as_str()),
                    _ => None,
                })
                .collect();
            let mut results = results;
            results.reverse();
            vec![Beat::text(results.join("\n---\n"))]
        })
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How many streams were dropped before they ended (a cancelled call).
    pub fn dropped(&self) -> usize {
        self.dropped.load(Ordering::SeqCst)
    }
}

/// The round of a request: the assistant messages after the person's last one.
fn round_of(request: &ModelRequest) -> usize {
    request
        .messages
        .iter()
        .rev()
        .take_while(|message| !matches!(message, ModelMessage::User(_)))
        .filter(|message| matches!(message, ModelMessage::Assistant { .. }))
        .count()
}

/// Counts a stream dropped before it finished.
struct DropWatch {
    dropped: Arc<AtomicUsize>,
    finished: AtomicBool,
}

impl DropWatch {
    fn finish(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }
}

impl Drop for DropWatch {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::SeqCst) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl ChatProvider for ScriptedModel {
    fn stream(&self, request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>> {
        let round = round_of(&request);
        let beats = (self.script)(&request, round);
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        let watch = DropWatch {
            dropped: Arc::clone(&self.dropped),
            finished: AtomicBool::new(false),
        };
        Box::pin(async move {
            let state = (VecDeque::from(beats), watch, false);
            let stream = futures_util::stream::unfold(state, |(mut beats, watch, mut ended)| async move {
                loop {
                    if ended {
                        watch.finish();
                        return None;
                    }
                    let Some(beat) = beats.pop_front() else {
                        ended = true;
                        // `Done` is the end of the round: dropping the stream afterwards is not a cancel.
                        watch.finish();
                        return Some((Ok(ModelEvent::Done { usage: None }), (beats, watch, ended)));
                    };
                    match beat {
                        Beat::Text(text) if text.is_empty() => {}
                        Beat::Text(text) => return Some((Ok(ModelEvent::Text(text)), (beats, watch, ended))),
                        Beat::Call { name, args } => {
                            let call = ModelToolCall {
                                id: None,
                                name,
                                arguments: args,
                            };
                            return Some((Ok(ModelEvent::ToolCall(call)), (beats, watch, ended)));
                        }
                        Beat::Wait(notify) => notify.notified().await,
                        Beat::Sleep(duration) => tokio::time::sleep(duration).await,
                        Beat::Fail(err) => return Some((Err(err), (beats, watch, true))),
                        Beat::Truncate => {
                            watch.finish();
                            return None;
                        }
                        Beat::Finish { prompt_tokens } => {
                            watch.finish();
                            let usage = ModelUsage {
                                prompt_tokens,
                                completion_tokens: 1,
                            };
                            return Some((Ok(ModelEvent::Done { usage: Some(usage) }), (beats, watch, true)));
                        }
                    }
                }
            });
            Ok(stream.boxed())
        })
    }

    fn kind(&self) -> &'static str {
        "scripted"
    }
}

/// The provider of an install without a model: every call fails as unreachable.
#[derive(Debug, Default)]
pub struct Unscripted;

impl ChatProvider for Unscripted {
    fn stream(&self, _request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>> {
        Box::pin(async { Err(ModelError::Unreachable) })
    }

    fn kind(&self) -> &'static str {
        "none"
    }
}
