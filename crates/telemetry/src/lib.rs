//! Logging setup for every Rustle binary.
//!
//! Three outputs:
//! - console (human readable, for `cargo run`)
//! - a daily rotating JSON log file (for digging into problems afterwards)
//! - an in-memory ring buffer the app shows in its Activity panel
//!
//! Filter with `RUSTLE_LOG`, same syntax as `RUST_LOG`, e.g.
//! `RUSTLE_LOG=debug` or `RUSTLE_LOG=info,rustle_protocol=trace`.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt};

pub const ENV_VAR: &str = "RUSTLE_LOG";
pub const DEFAULT_FILTER: &str = "info,rustle_engine=debug,rustle_protocol=debug,rustle_accounts=debug,rustle_storage=debug,rustle_app=debug,rustle_cli=debug";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub seq: u64,
    pub time: chrono::DateTime<chrono::Local>,
    pub level: Level,
    pub target: String,
    /// Names of the spans this event happened in, outermost first, with their fields.
    pub spans: String,
    pub message: String,
    /// Extra structured fields, as `key=value` pairs.
    pub fields: String,
}

/// A fixed-size buffer of the most recent log events. Cheap to clone.
#[derive(Clone)]
pub struct LogBuffer {
    inner: Arc<Mutex<VecDeque<LogEntry>>>,
    capacity: usize,
    seq: Arc<AtomicU64>,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::with_capacity(capacity))),
            capacity,
            seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn push(&self, mut entry: LogEntry) {
        entry.seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() == self.capacity {
            q.pop_front();
        }
        q.push_back(entry);
    }

    /// Sequence number of the newest entry. Changes whenever something is logged,
    /// so the UI can cheaply check whether it needs to redraw.
    pub fn latest_seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> Vec<LogEntry> {
        let q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        q.iter().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `tracing` layer that copies events into a [`LogBuffer`].
pub struct BufferLayer {
    buffer: LogBuffer,
}

impl BufferLayer {
    pub fn new(buffer: LogBuffer) -> Self {
        Self { buffer }
    }
}

#[derive(Default)]
struct FieldCollector {
    message: String,
    fields: String,
}

impl Visit for FieldCollector {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.fields, "{}={} ", field.name(), value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, "{}={:?} ", field.name(), value);
        }
    }
}

/// Span fields, stored on the span so events can show where they came from.
struct SpanFields(String);

impl<S> Layer<S> for BufferLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &tracing::span::Attributes<'_>, id: &tracing::span::Id, ctx: Context<'_, S>) {
        let mut c = FieldCollector::default();
        attrs.record(&mut c);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(SpanFields(c.fields.trim_end().to_string()));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut c = FieldCollector::default();
        event.record(&mut c);

        let mut spans = String::new();
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope.from_root() {
                if !spans.is_empty() {
                    spans.push_str(" > ");
                }
                spans.push_str(span.name());
                if let Some(f) = span.extensions().get::<SpanFields>()
                    && !f.0.is_empty()
                {
                    let _ = write!(spans, "{{{}}}", f.0);
                }
            }
        }

        self.buffer.push(LogEntry {
            seq: 0,
            time: chrono::Local::now(),
            level: *event.metadata().level(),
            target: event.metadata().target().to_string(),
            spans,
            message: c.message,
            fields: c.fields.trim_end().to_string(),
        });
    }
}

pub struct TelemetryOptions {
    /// Folder for rotating log files. `None` disables file logging.
    pub log_dir: Option<PathBuf>,
    /// File name prefix, e.g. "rustle" gives `rustle.2026-12-12.jsonl`.
    pub file_prefix: String,
    pub console: bool,
    pub buffer_capacity: usize,
}

impl Default for TelemetryOptions {
    fn default() -> Self {
        Self { log_dir: None, file_prefix: "rustle".into(), console: true, buffer_capacity: 2000 }
    }
}

/// Keep this alive for the whole program: dropping it flushes the log file.
pub struct Telemetry {
    pub buffer: LogBuffer,
    pub log_dir: Option<PathBuf>,
    _file_guard: Option<WorkerGuard>,
}

fn filter() -> EnvFilter {
    EnvFilter::try_from_env(ENV_VAR).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER))
}

/// Install the global subscriber. Call once at startup.
pub fn init(opts: TelemetryOptions) -> Telemetry {
    let buffer = LogBuffer::new(opts.buffer_capacity);

    let (file_layer, guard) = match &opts.log_dir {
        Some(dir) => match file_writer(dir, &opts.file_prefix) {
            Ok((writer, guard)) => (
                Some(fmt::layer().json().with_current_span(true).with_span_list(true).with_writer(writer)),
                Some(guard),
            ),
            Err(e) => {
                eprintln!("rustle: could not open log dir {}: {e}", dir.display());
                (None, None)
            }
        },
        None => (None, None),
    };

    let console_layer = opts.console.then(|| fmt::layer().with_target(true).compact().with_writer(std::io::stderr));

    let result = tracing_subscriber::registry()
        .with(filter())
        .with(console_layer)
        .with(file_layer)
        .with(BufferLayer::new(buffer.clone()))
        .try_init();
    if let Err(e) = result {
        eprintln!("rustle: logging already initialised: {e}");
    }

    install_panic_hook();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        log_dir = ?opts.log_dir,
        "telemetry started"
    );

    Telemetry { buffer, log_dir: opts.log_dir, _file_guard: guard }
}

fn file_writer(
    dir: &Path,
    prefix: &str,
) -> std::io::Result<(tracing_appender::non_blocking::NonBlocking, WorkerGuard)> {
    std::fs::create_dir_all(dir)?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(prefix)
        .filename_suffix("jsonl")
        .max_log_files(14)
        .build(dir)
        .map_err(std::io::Error::other)?;
    Ok(tracing_appender::non_blocking(appender))
}

/// Panics go to the log too, so a crash leaves a trace in the log file.
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        tracing::error!(location = ?location, "panic: {payload}");
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::subscriber::with_default;

    #[test]
    fn buffer_drops_oldest_when_full() {
        let buf = LogBuffer::new(3);
        for i in 0..5 {
            buf.push(LogEntry {
                seq: 0,
                time: chrono::Local::now(),
                level: Level::INFO,
                target: "t".into(),
                spans: String::new(),
                message: format!("m{i}"),
                fields: String::new(),
            });
        }
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 3);
        assert_eq!(snap[0].message, "m2");
        assert_eq!(snap[2].message, "m4");
        assert_eq!(buf.latest_seq(), 5);
        assert_eq!(snap[2].seq, 5);
    }

    #[test]
    fn layer_captures_message_fields_and_spans() {
        let buf = LogBuffer::new(10);
        let subscriber = tracing_subscriber::registry().with(BufferLayer::new(buf.clone()));
        with_default(subscriber, || {
            let span = tracing::info_span!("sync", account = 7);
            let _g = span.enter();
            tracing::warn!(folder = "INBOX", count = 3, "fetched headers");
        });
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 1);
        let e = &snap[0];
        assert_eq!(e.level, Level::WARN);
        assert_eq!(e.message, "fetched headers");
        assert!(e.fields.contains("folder=INBOX"), "{}", e.fields);
        assert!(e.fields.contains("count=3"), "{}", e.fields);
        assert_eq!(e.spans, "sync{account=7}");
    }
}
