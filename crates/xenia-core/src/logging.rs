//! The core's log records, handed to the platform's log (the unified log on Apple platforms)
//! once the app gives a `LogSink`. Before that, and in tests, they go to standard error.

use std::{fmt::Write, sync::Arc, sync::OnceLock};

use tracing::{Event, Level, Subscriber, field::Field};
use tracing_subscriber::{field::Visit, layer::Context, prelude::*};

/// How much a record matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LogLevel {
    Debug,
    Info,
    Warning,
    Error,
}

/// Where the core's log records go. Called from the core's threads; must return quickly.
///
/// `target` names the Rust module ("xenia_xmpp::omemo::messages") and `location` the line that
/// logged ("messages.rs:268"): both safe for anyone to read. `message` may name people, rooms,
/// servers or files (the Matrix SDK's records do, and errors carry addresses), so keep it
/// private.
#[uniffi::export(with_foreign)]
pub trait LogSink: Send + Sync {
    fn log(&self, level: LogLevel, target: String, location: String, message: String);
}

static SINK: OnceLock<Arc<dyn LogSink>> = OnceLock::new();

/// Sends the core's log records to `sink` from now on. Once per process; call it first.
#[uniffi::export]
pub fn set_log_sink(sink: Arc<dyn LogSink>) {
    let _ = SINK.set(sink);
    crate::client::init_tracing();
}

/// Installs the subscriber: the platform's sink when there is one, standard error otherwise.
pub(crate) fn install(filter: tracing_subscriber::EnvFilter) {
    let to_stderr = SINK
        .get()
        .is_none()
        .then(|| tracing_subscriber::fmt::layer().with_ansi(false).with_target(false).with_writer(std::io::stderr));
    let _ = tracing_subscriber::registry().with(filter).with(to_stderr).with(SinkLayer).try_init();
}

struct SinkLayer;

impl<S: Subscriber> tracing_subscriber::Layer<S> for SinkLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let Some(sink) = SINK.get() else { return };
        let metadata = event.metadata();
        let mut text = Text::default();
        event.record(&mut text);
        let file = metadata.file().map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f)).unwrap_or_default();
        let location = format!("{file}:{}", metadata.line().unwrap_or(0));
        sink.log(level_of(*metadata.level()), metadata.target().to_owned(), location, text.0);
    }
}

fn level_of(level: Level) -> LogLevel {
    match level {
        Level::ERROR => LogLevel::Error,
        Level::WARN => LogLevel::Warning,
        Level::INFO => LogLevel::Info,
        Level::DEBUG | Level::TRACE => LogLevel::Debug,
    }
}

/// A record as one line: its message, then its other fields as `name=value`.
#[derive(Default)]
struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, "{}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            self.0.push_str(value);
        } else {
            self.record_debug(field, &value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_as_its_message_then_its_fields() {
        use tracing_subscriber::layer::SubscriberExt;
        #[derive(Default)]
        struct Last(std::sync::Mutex<String>);
        struct Capture(Arc<Last>);
        impl<S: Subscriber> tracing_subscriber::Layer<S> for Capture {
            fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
                let mut text = Text::default();
                event.record(&mut text);
                *self.0.0.lock().expect("lock") = text.0;
            }
        }
        let last = Arc::new(Last::default());
        let subscriber = tracing_subscriber::registry().with(Capture(Arc::clone(&last)));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(device_id = 7, "OMEMO session broken; rebuilding it");
        });
        assert_eq!(*last.0.lock().expect("lock"), "OMEMO session broken; rebuilding it device_id=7");
    }
}
