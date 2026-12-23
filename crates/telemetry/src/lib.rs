//! Logging setup for every Rustle binary.
//!
//! Three outputs:
//! - console (human readable, for `cargo run`)
//! - a daily rotating JSON log file (for digging into problems afterwards)
//! - an in-memory ring buffer the app shows in its Activity panel
//!
//! Mail addresses never go out in full: every output shows `j***@example.com` (see [`mask_addresses`]).
//!
//! [`bundle`] packs the recent logs into a zip for a bug report, scrubbed by [`scrub`].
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

pub mod bundle;
pub mod scrub;

pub const ENV_VAR: &str = "RUSTLE_LOG";
pub const DEFAULT_FILTER: &str = "info,rustle_engine=debug,rustle_protocol=debug,rustle_accounts=debug,rustle_storage=debug,rustle_app=debug,rustle_cli=debug";

fn local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn domain_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-')
}

/// Hide who a mail address belongs to: `jan.peeters@example.com` becomes `j***@example.com`.
/// Also masks `%40` URL-encoded addresses. Text without an address comes back without a copy.
pub fn mask_addresses(text: &str) -> std::borrow::Cow<'_, str> {
    let masked = mask_with_sep(text, "@");
    if masked.contains("%40") {
        match mask_with_sep(&masked, "%40") {
            std::borrow::Cow::Owned(s) => std::borrow::Cow::Owned(s),
            std::borrow::Cow::Borrowed(_) => masked,
        }
    } else {
        masked
    }
}

fn mask_with_sep<'a>(text: &'a str, sep: &str) -> std::borrow::Cow<'a, str> {
    if !text.contains(sep) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut rest = text;
    while let Some(at) = rest.find(sep) {
        let before = &rest[..at];
        let after = &rest[at + sep.len()..];
        let local_start = before.char_indices().rev().take_while(|(_, c)| local_char(*c)).last().map(|(i, _)| i);
        let domain_len: usize = after.chars().take_while(|c| domain_char(*c)).map(char::len_utf8).sum();
        let domain = after[..domain_len].trim_end_matches(['.', '-']);
        match local_start {
            Some(start) if domain.contains('.') && !domain.starts_with('.') => {
                out.push_str(&before[..start]);
                out.extend(before[start..].chars().next());
                out.push_str("***");
                out.push_str(sep);
                out.push_str(domain);
                rest = &after[domain.len()..];
                changed = true;
            }
            _ => {
                out.push_str(before);
                out.push_str(sep);
                rest = after;
            }
        }
    }
    if !changed {
        return std::borrow::Cow::Borrowed(text);
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// Where a server's bytes start in an error text, and what follows the closing quote.
/// The read buffer goes first: it holds mail, which can look like the other two.
const SERVER_TEXT: [(&str, &str); 3] = [
    // async-imap quotes everything it had read when it cannot read an answer.
    (" during parsing of ", ""),
    // The words of a refusal (`Some("…")`): servers repeat folder names there.
    ("info: Some(", ")"),
    ("information: Some(", ")"),
];

/// Blank what a mail server sent and an error repeats. A leading code such as
/// `[NONEXISTENT]` stays. Also finds the text after it was escaped for a quoted field
/// or for JSON.
pub fn mask_server_text(text: &str) -> std::borrow::Cow<'_, str> {
    let mut out = cut_byte_list(text);
    for (start, follows) in SERVER_TEXT {
        if let std::borrow::Cow::Owned(cut) = cut_quoted(&out, start, follows) {
            out = std::borrow::Cow::Owned(cut);
        }
    }
    out
}

/// The same bytes written as numbers (`input: [42, 32, …]`).
fn cut_byte_list(text: &str) -> std::borrow::Cow<'_, str> {
    const START: &str = "input: [";
    if !text.contains(START) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(START) {
        let (before, after) = rest.split_at(at + START.len());
        out.push_str(before);
        rest = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == ',' || c == ' ');
        if rest.len() < after.len() {
            out.push_str("[removed]");
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// Blank the quoted text after each `start`, whose closing quote is followed by `follows`.
fn cut_quoted<'a>(text: &'a str, start: &str, follows: &str) -> std::borrow::Cow<'a, str> {
    if !text.contains(start) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(start) {
        let (before, after) = rest.split_at(at + start.len());
        out.push_str(before);
        let slashes = after.len() - after.trim_start_matches('\\').len();
        let Some(said) = after[slashes..].strip_prefix('"') else {
            rest = after;
            continue;
        };
        out.push_str(&after[..slashes + 1]);
        if let Some(code) = said.strip_prefix('[').and_then(|s| s.split_once(']')).map(|(code, _)| code)
            && code.len() <= 40
            && code.chars().all(|c| c.is_ascii_uppercase() || c == '-')
        {
            out.push_str(&format!("[{code}] "));
        }
        out.push_str("[removed]");
        // The closing quote has as many backslashes as the opening one, plus whole escaped
        // backslashes of the text itself. Without one (a cut line) everything goes.
        let closes = |i: usize| {
            let run = said[..i].len() - said[..i].trim_end_matches('\\').len();
            run % (2 * (slashes + 1)) == slashes && said[i + 1..].starts_with(follows)
        };
        match said.match_indices('"').map(|(i, _)| i).find(|i| closes(*i)) {
            Some(end) => rest = &said[end - slashes..],
            None => rest = "",
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// Everything that never reaches a log: mail addresses and the server's own words.
fn mask(text: &str) -> std::borrow::Cow<'_, str> {
    match mask_server_text(text) {
        std::borrow::Cow::Borrowed(text) => mask_addresses(text),
        std::borrow::Cow::Owned(cut) => std::borrow::Cow::Owned(mask_addresses(&cut).into_owned()),
    }
}

/// Wraps where log lines go (the console, the log file) and masks each line.
#[derive(Clone)]
pub struct Masked<M>(pub M);

pub struct MaskedWriter<W>(W);

impl<W: std::io::Write> std::io::Write for MaskedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // A log line arrives whole, in one call. Bytes that are not text pass as they are.
        match std::str::from_utf8(buf) {
            Ok(text) => self.0.write_all(mask(text).as_bytes())?,
            Err(_) => self.0.write_all(buf)?,
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl<'a, M: fmt::MakeWriter<'a>> fmt::MakeWriter<'a> for Masked<M> {
    type Writer = MaskedWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        MaskedWriter(self.0.make_writer())
    }
}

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
        if self.capacity == 0 {
            return;
        }
        for text in [&mut entry.spans, &mut entry.message, &mut entry.fields] {
            if let std::borrow::Cow::Owned(masked) = mask(text) {
                *text = masked;
            }
        }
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

    /// The newest `max` entries that `keep` accepts (oldest-to-newest), how many it
    /// accepts in all, and how many are buffered. Only the returned ones are cloned.
    /// `keep` runs while the buffer is locked, so it must not log.
    pub fn matching(&self, max: usize, mut keep: impl FnMut(&LogEntry) -> bool) -> (Vec<LogEntry>, usize, usize) {
        let q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut found = 0;
        for entry in q.iter().rev() {
            if keep(entry) {
                found += 1;
                if out.len() < max {
                    out.push(entry.clone());
                }
            }
        }
        out.reverse();
        (out, found, q.len())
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
        } else if value.is_empty()
            || value.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '}' | ',' | '=' | ')' | ']' | '\\'))
        {
            let _ = write!(self.fields, "{}={value:?} ", field.name());
        } else {
            let _ = write!(self.fields, "{}={} ", field.name(), value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            // `%value` arrives here too, unquoted: quote it like a string, so the scrubber
            // sees the whole value and not only its first word.
            self.record_str(field, &format!("{value:?}"));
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

    fn on_record(&self, id: &tracing::span::Id, values: &tracing::span::Record<'_>, ctx: Context<'_, S>) {
        let mut c = FieldCollector::default();
        values.record(&mut c);
        let extra = c.fields.trim_end();
        if extra.is_empty() {
            return;
        }
        if let Some(span) = ctx.span(id) {
            let mut ext = span.extensions_mut();
            if let Some(fields) = ext.get_mut::<SpanFields>() {
                if !fields.0.is_empty() {
                    fields.0.push(' ');
                }
                fields.0.push_str(extra);
            } else {
                ext.insert(SpanFields(extra.to_string()));
            }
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

/// Crates that log what goes over the wire: IMAP commands (with the password or
/// the sign-in token), SMTP commands and whole mails. Their logs are capped here,
/// whatever `RUSTLE_LOG` asks for.
const WIRE_LOGGERS: &[(&str, &str)] = &[
    ("async_imap", "off"),
    ("imap_proto", "off"),
    ("lettre", "info"),
    ("hyper", "info"),
    ("hyper_util", "info"),
    ("h2", "info"),
    ("reqwest", "info"),
    ("rustls", "info"),
];

/// A hard cap on [`WIRE_LOGGERS`], next to the `RUSTLE_LOG` filter. Both must let an
/// event through. Needed because a span directive (`rustle_engine[sync]=trace`)
/// turns on every event inside that span, whatever its target.
fn wire_cap() -> tracing_subscriber::filter::Targets {
    WIRE_LOGGERS.iter().fold(
        tracing_subscriber::filter::Targets::new().with_default(tracing::level_filters::LevelFilter::TRACE),
        |targets, (name, level)| {
            targets.with_target(*name, level.parse().unwrap_or(tracing::level_filters::LevelFilter::OFF))
        },
    )
}

fn filter() -> EnvFilter {
    let wanted = std::env::var(ENV_VAR).ok();
    EnvFilter::try_new(filter_spec(wanted.as_deref())).unwrap_or_else(|_| EnvFilter::new(filter_spec(None)))
}

/// `RUSTLE_LOG` (or the default) without its directives for [`WIRE_LOGGERS`],
/// then the caps for those crates.
fn filter_spec(wanted: Option<&str>) -> String {
    let wanted = wanted.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_FILTER);
    let is_wire = |directive: &str| {
        let target = directive.split(['=', '[']).next().unwrap_or("").trim();
        WIRE_LOGGERS
            .iter()
            .any(|(name, _)| target == *name || target.strip_prefix(name).is_some_and(|rest| rest.starts_with("::")))
    };
    wanted
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty() && !is_wire(d))
        .map(str::to_string)
        .chain(WIRE_LOGGERS.iter().map(|(name, level)| format!("{name}={level}")))
        .collect::<Vec<_>>()
        .join(",")
}

/// Install the global subscriber. Call once at startup.
#[expect(clippy::print_stderr, reason = "when logging cannot start, stderr is the only place left to say so")]
pub fn init(opts: TelemetryOptions) -> Telemetry {
    let buffer = LogBuffer::new(opts.buffer_capacity);

    let (file_layer, guard) = match &opts.log_dir {
        Some(dir) => match file_writer(dir, &opts.file_prefix) {
            Ok((writer, guard)) => (
                Some(fmt::layer().json().with_current_span(true).with_span_list(true).with_writer(Masked(writer))),
                Some(guard),
            ),
            Err(e) => {
                eprintln!("rustle: could not open log dir {}: {e}", dir.display());
                (None, None)
            }
        },
        None => (None, None),
    };

    let console_layer =
        opts.console.then(|| fmt::layer().with_target(true).compact().with_writer(Masked(std::io::stderr)));

    let result = tracing_subscriber::registry()
        .with(filter())
        .with(wire_cap())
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
        log_dir = opts.log_dir.as_ref().map(|d| tracing::field::display(d.display())),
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

    /// Security review finding 7: `RUSTLE_LOG=trace` wrote the IMAP password, the
    /// sign-in token and whole mails into the plain-text log through async-imap.
    #[test]
    fn wire_logs_stay_off_whatever_rustle_log_says() {
        let caps =
            "async_imap=off,imap_proto=off,lettre=info,hyper=info,hyper_util=info,h2=info,reqwest=info,rustls=info";
        assert_eq!(filter_spec(Some("trace")), format!("trace,{caps}"));
        assert_eq!(
            filter_spec(Some(
                "info, async_imap::imap_stream=trace,async_imap=trace,lettre[x]=debug,rustle_protocol=trace"
            )),
            format!("info,rustle_protocol=trace,{caps}")
        );
        assert_eq!(filter_spec(Some("async_imapx=trace")), format!("async_imapx=trace,{caps}"), "another crate");
        assert_eq!(filter_spec(None), format!("{DEFAULT_FILTER},{caps}"));
        assert_eq!(filter_spec(Some("  ")), format!("{DEFAULT_FILTER},{caps}"));
        for spec in [None, Some("trace"), Some("debug,async_imap=trace")] {
            assert!(EnvFilter::try_new(filter_spec(spec)).is_ok(), "{spec:?}");
        }
    }

    /// Review finding on the fix above: a span directive turned on every event in
    /// the span, async-imap's included. The cap layer stops them anyway.
    #[test]
    fn a_span_directive_does_not_turn_wire_logs_back_on() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Count(Arc<AtomicUsize>);
        impl<S: tracing::Subscriber> Layer<S> for Count {
            fn on_event(&self, _: &tracing::Event<'_>, _: Context<'_, S>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::try_new(filter_spec(Some("info,rustle_engine[sync]=trace"))).unwrap())
            .with(wire_cap())
            .with(Count(seen.clone()));
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(target: "rustle_engine", "sync");
            let _in = span.enter();
            tracing::trace!(target: "async_imap::imap_stream", "wire line");
            tracing::trace!(target: "imap_proto::parser", "wire line");
            tracing::debug!(target: "lettre::transport", "wire line");
            assert_eq!(seen.load(Ordering::SeqCst), 0, "no wire log may get through");
            tracing::trace!(target: "rustle_engine::sync", "our own trace line");
        });
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the span directive still works for Rustle's own logs");
        assert!(!wire_cap().would_enable("async_imap", &tracing::Level::ERROR));
        assert!(!wire_cap().would_enable("lettre::smtp", &tracing::Level::DEBUG));
        assert!(wire_cap().would_enable("rustle_engine", &tracing::Level::TRACE));
    }

    use super::*;
    use tracing::subscriber::with_default;

    #[test]
    fn addresses_are_masked_and_everything_else_is_left_alone() {
        assert_eq!(mask_addresses("jan.peeters@example.com"), "j***@example.com");
        assert_eq!(
            mask_addresses("sync email=jan@mail.example.be username=\"an+shop@example.org\" done"),
            "sync email=j***@mail.example.be username=\"a***@example.org\" done"
        );
        assert_eq!(
            mask_addresses("mail to <x@example.com>, y_z@example.co.uk."),
            "mail to <x***@example.com>, y***@example.co.uk."
        );
        assert_eq!(mask_addresses("élise@example.com"), "é***@example.com");
        // Not addresses: nothing in front, nothing behind, or no dot in what follows.
        for plain in
            ["no address here", "@home", "a @ b", "user@localhost", "price@", "x@.com", "folder=[Gmail]/Alle e-mail"]
        {
            assert!(matches!(mask_addresses(plain), std::borrow::Cow::Borrowed(_)), "{plain} must stay as it is");
        }
        assert_eq!(mask_addresses("a@b.c@d.e"), "a***@b.c@d.e", "odd text does not panic");
    }

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// First real test: the log file showed every account's full address on each sync line.
    #[test]
    fn the_log_file_the_console_and_the_activity_panel_never_show_a_full_address() {
        let lines = Lines::default();
        let out = lines.clone();
        let buffer = LogBuffer::new(10);
        let subscriber = tracing_subscriber::registry()
            .with(fmt::layer().json().with_span_list(true).with_writer(Masked(move || out.clone())))
            .with(BufferLayer::new(buffer.clone()));
        with_default(subscriber, || {
            let span = tracing::info_span!("sync", account = 1, email = %"jan.peeters@example.com");
            let _in = span.enter();
            tracing::info!(username = "jan.peeters@example.com", "logged in as jan.peeters@example.com");
        });
        let written = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        assert!(written.contains("j***@example.com"), "{written}");
        assert!(!written.contains("peeters"), "the file has no full address: {written}");
        let entry = &buffer.snapshot()[0];
        let shown = format!("{} {} {}", entry.spans, entry.message, entry.fields);
        assert!(shown.contains("j***@example.com") && !shown.contains("peeters"), "{shown}");
    }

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

    #[test]
    fn layer_captures_recorded_span_fields_and_masks_addresses() {
        let buf = LogBuffer::new(10);
        let subscriber = tracing_subscriber::registry().with(BufferLayer::new(buf.clone()));
        with_default(subscriber, || {
            let span =
                tracing::info_span!("batch", account = 3, count = tracing::field::Empty, email = tracing::field::Empty);
            let _g = span.enter();
            tracing::Span::current().record("count", 42);
            tracing::Span::current().record("email", "jan.peeters@example.com");
            tracing::info!("done");
        });
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 1);
        assert!(snap[0].spans.contains("count=42"), "{}", snap[0].spans);
        assert!(snap[0].spans.contains("j***@example.com") && !snap[0].spans.contains("peeters"), "{}", snap[0].spans);
    }

    #[test]
    fn multi_word_buffer_fields_are_quoted_and_fully_scrubbed() {
        let buf = LogBuffer::new(10);
        let subscriber = tracing_subscriber::registry().with(BufferLayer::new(buf.clone()));
        with_default(subscriber, || {
            tracing::info!(subject = "Top Secret Invoice 42", calendar = "Family Holidays", "loaded");
            let name = String::from("Medical Appointments");
            tracing::info!(calendar = %name, "loaded");
        });
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 2);
        let line = format!("{} {} {}", snap[0].message, snap[0].fields, snap[1].fields);
        let scrubbed = crate::scrub::Scrubber::new().scrub(&line);
        assert!(
            !scrubbed.contains("Secret")
                && !scrubbed.contains("Invoice")
                && !scrubbed.contains("Holidays")
                && !scrubbed.contains("Appointments"),
            "multi-word sensitive values must not leak: raw={line} scrubbed={scrubbed}"
        );
    }

    #[test]
    fn matching_returns_the_newest_matches_and_both_counts() {
        let buf = LogBuffer::new(10);
        for i in 0..7 {
            buf.push(LogEntry {
                seq: 0,
                time: chrono::Local::now(),
                level: Level::INFO,
                target: "test".into(),
                spans: String::new(),
                message: format!("msg {i}"),
                fields: String::new(),
            });
        }
        let (newest, found, total) = buf.matching(3, |_| true);
        assert_eq!((found, total), (7, 7));
        let msgs: Vec<&str> = newest.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(msgs, vec!["msg 4", "msg 5", "msg 6"]);
        let (some, found, total) = buf.matching(2, |e| e.message.as_str() < "msg 4");
        assert_eq!((found, total), (4, 7));
        let msgs: Vec<&str> = some.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(msgs, vec!["msg 2", "msg 3"]);
    }

    #[test]
    fn what_the_server_said_never_reaches_a_log() {
        let errors = [async_error("Mailbox Secret Plans is full"), async_error(r#"No folder "Secret Plans") (here\"#)];
        for said in errors {
            let debug = format!("{said:?}");
            for line in [said.clone(), debug.clone(), format!("{debug:?}")] {
                let masked = mask_server_text(&line);
                assert!(!masked.contains("Secret") && !masked.contains("Plans"), "{masked}");
                assert!(masked.contains("[removed]") && masked.contains("code: None"), "{masked}");
            }
        }
        let kept = mask_server_text(r#"NO: code: None, info: Some("[TRYCREATE] no Secret here") (attempt 2)"#);
        assert_eq!(kept, r#"NO: code: None, info: Some("[TRYCREATE] [removed]") (attempt 2)"#);
        let cut = mask_server_text(r#"code: None, info: Some("Secret Pl"#);
        assert_eq!(cut, r#"code: None, info: Some("[removed]"#);
    }

    /// SEC-1: select and examine word a refusal as `information: Some(..)`.
    #[test]
    fn a_refused_folder_command_keeps_the_servers_words_out() {
        let said = Some("Mailbox 'Secret Plans' not found");
        let error = format!("IMAP: no response: outcome: Outcome {{ code: None, information: {said:?} }}");
        for line in [error.clone(), format!("error={error:?} folder=1")] {
            let masked = mask_server_text(&line);
            assert!(!masked.contains("Secret") && !masked.contains("Plans"), "{masked}");
            assert!(masked.contains("information: Some(") && masked.contains("[removed]"), "{masked}");
        }
    }

    /// SEC-1: log files written by 0.4.0 hold async-imap's whole read buffer, as text and
    /// as numbers. The support bundle must not take either along.
    #[test]
    fn an_old_line_with_the_whole_read_buffer_is_cut() {
        let buffer = "* 1 FETCH (UID 1 ENVELOPE (\"Salary talk\" ((\"Jan Peeters\" NIL)) \\ info: Some(\"x) oops\r\n";
        let numbers = format!("{:?}", buffer.as_bytes());
        let error =
            format!("IMAP: io: Error(Error {{ input: {numbers}, code: TakeWhile1 }}) during parsing of {buffer:?}");
        let private = |text: &str| ["Salary", "Peeters", "83, 97, 108"].iter().any(|p| text.contains(p));
        // As on screen, as a quoted field, inside a JSON log line, and quoted twice there.
        let quoted = format!("error={error:?} account=1");
        let json = format!("{{\"error\":{error:?},\"account\":1}}");
        let twice = format!("{{\"fields\":{quoted:?},\"account\":1}}");
        for line in [error.clone(), quoted, json, twice] {
            let masked = mask_server_text(&line);
            assert!(private(&line) && !private(&masked), "{masked}");
            assert!(masked.contains("code: TakeWhile1") && masked.contains("[removed]"), "{masked}");
            if line.contains("account") {
                assert!(masked.contains("account"), "what follows the error stays: {masked}");
            }
            let bundled = crate::scrub::Scrubber::new().scrub(&line);
            assert!(!private(&bundled), "{bundled}");
        }
        // A line cut off in the numbers or in the text.
        for cut in [&error[..error.find("83, 97").unwrap() + 20], &error[..error.find("Peeters").unwrap() + 9]] {
            let masked = mask_server_text(cut);
            assert!(!private(&masked), "{masked}");
        }
    }

    /// The shape async-imap gives a refused command.
    fn async_error(info: &str) -> String {
        format!("code: None, info: {:?}", Some(info))
    }
}
