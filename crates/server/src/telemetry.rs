use std::io::IsTerminal;

use tracing::{Level, Metadata};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{FilterFn, filter_fn};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::config::LogFormat;

/// Installs the global tracing subscriber with the `RUST_LOG` directives validated by `Config`.
/// The server logs to stdout; other commands log to stderr, so their output (a backup streamed to
/// stdout, a printed link) stays clean.
pub fn init(format: LogFormat, filter: &str, to_stderr: bool) {
    let filter = chosen(filter);
    // Colour only on a terminal, so `docker logs` and log files stay free of escape codes.
    let terminal = if to_stderr {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    };
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(terminal)
        .with_writer(move || -> Box<dyn std::io::Write> {
            if to_stderr {
                Box::new(std::io::stderr())
            } else {
                Box::new(std::io::stdout())
            }
        });
    let result = match format {
        LogFormat::Pretty => builder.finish().with(harmless()).try_init(),
        LogFormat::Json => builder.json().finish().with(harmless()).try_init(),
    };
    // A subscriber may already be installed (e.g. in tests); that is fine.
    let _ = result;
}

fn chosen(directives: &str) -> EnvFilter {
    // davey (Discord's call encryption) warns of every packet it can't decrypt, which is usual for a
    // moment when somebody joins a call. What the directives say about it comes later, so it wins.
    EnvFilter::try_new(format!("davey=error,{directives}")).unwrap_or_else(|_| EnvFilter::new("info"))
}

/// Keeps out what may not be logged whatever the directives say: at its trace level, tungstenite
/// writes out whole messages, and the first one to Discord holds the bot's token.
fn harmless() -> FilterFn {
    fn is(metadata: &Metadata<'_>) -> bool {
        let sockets = ["tungstenite", "tokio_tungstenite"];
        *metadata.level() != Level::TRACE || !sockets.iter().any(|name| metadata.target().starts_with(name))
    }
    filter_fn(is)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_bots_token_is_never_logged() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(chosen("trace,tungstenite=trace"))
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish()
            .with(harmless());
        tracing::subscriber::with_default(subscriber, || {
            tracing::trace!(target: "tungstenite::protocol", "Sending frame: a-secret");
            tracing::trace!(target: "tokio_tungstenite", "a-secret");
            tracing::debug!(target: "tungstenite::handshake::client", "Client handshake done.");
            tracing::trace!(target: "loreforge_recorder", "anything else");
        });
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(!text.contains("a-secret"), "{text}");
        assert!(
            text.contains("handshake done") && text.contains("anything else"),
            "{text}"
        );
    }
}
