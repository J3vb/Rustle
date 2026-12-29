//! A support bundle: one zip with the recent logs, the app and Windows version and the
//! settings, for a bug report. Everything in it goes through [`Scrubber`] first.
//!
//! What never goes in: passwords, sign-in tokens, mail, the key of the encrypted mail
//! store, the database, the account list. None of those is read here at all.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::LogEntry;
use crate::scrub::{Blanked, Scrubber};

/// How many days of log files go in (one file a day).
pub const DAYS: usize = 3;
/// The most of one log file that goes in: its last part, the newest lines.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// What the bundle holds, as shown before it is made.
pub const WHAT_GOES_IN: &[&str] = &[
    "Rustle's log of the last 3 days (what it did, warnings and errors)",
    "The newest lines of the Activity panel",
    "Rustle's version, the Windows version and the kind of PC (64-bit, ARM)",
    "Your Settings choices (text size, colours, sync time and so on)",
];

/// What never goes in, as shown before it is made.
pub const LEFT_OUT: &[&str] = &[
    "Passwords, sign-in tokens and the key of your encrypted mail",
    "Mail, attachments, contacts and calendar events",
    "Mail addresses, server names and IP addresses: each becomes [address 1], [server 1], [ip 1]",
    "Your Windows user name and computer name",
];

/// A log file that will go in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// The last crash of the phone app, written by the app itself next to its logs.
pub const CRASH_FILE: &str = "crash.txt";

/// Which app the bundle is from.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Desktop,
    Phone,
}

impl Kind {
    fn log_prefix(self) -> &'static str {
        match self {
            Self::Desktop => "rustle",
            Self::Phone => "rustle-android",
        }
    }
}

/// What goes into a bundle. Only text that is safe to scrub: no store, no key.
#[derive(Debug, Default)]
pub struct BundleParts {
    pub kind: Kind,
    pub log_dir: Option<PathBuf>,
    /// Lines for `system.txt`, like ("Rustle", "0.1.0").
    pub about: Vec<(String, String)>,
    /// The settings file as JSON.
    pub settings_json: Option<String>,
    pub activity: Vec<LogEntry>,
    /// Words to blank wherever they show up: the Windows user and computer name.
    pub names: Vec<String>,
}

/// What was written, to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub files: Vec<String>,
    pub blanked: Blanked,
    pub bytes: u64,
}

/// Today's log and the two preceding days. The daily tracing appender rolls at UTC midnight.
pub fn recent_logs(dir: &Path) -> Vec<LogFile> {
    recent_logs_on(dir, Kind::Desktop, chrono::Utc::now().date_naive())
}

fn recent_logs_on(dir: &Path, kind: Kind, today: chrono::NaiveDate) -> Vec<LogFile> {
    (0..DAYS)
        .filter_map(|age| {
            let day = today.checked_sub_days(chrono::Days::new(age as u64))?;
            let name = format!("{}.{day}.jsonl", kind.log_prefix());
            let path = dir.join(&name);
            // Do not follow symlinks inside the log directory.
            let meta = std::fs::symlink_metadata(&path).ok()?;
            meta.is_file().then_some(LogFile { path, name, bytes: meta.len() })
        })
        .collect()
}

/// A name for the zip: `rustle-support-2026-12-17-0413.zip`.
pub fn file_name(now: chrono::DateTime<chrono::Local>) -> String {
    format!("rustle-support-{}.zip", now.format("%Y-%m-%d-%H%M"))
}

/// Make the bundle at `dest`. It is written to a fresh temporary file next to it
/// first and only then gets its name, so a half-made bundle never sits there looking whole.
pub fn write(parts: &BundleParts, dest: &Path) -> std::io::Result<Summary> {
    save(parts, dest, true)
}

/// For a name changed after the file picker closed, no replacement was authorized.
pub fn write_new(parts: &BundleParts, dest: &Path) -> std::io::Result<Summary> {
    save(parts, dest, false)
}

fn save(parts: &BundleParts, dest: &Path, replace: bool) -> std::io::Result<Summary> {
    let _span = tracing::info_span!("support_bundle").entered();
    let temp = tempfile::NamedTempFile::new_in(dest.parent().unwrap_or(Path::new(".")))?;
    let (file, path) = temp.into_parts();
    let summary = write_zip(parts, file)?;
    if replace {
        path.persist(dest).map_err(|e| e.error)?;
    } else {
        path.persist_noclobber(dest).map_err(|e| e.error)?;
    }
    tracing::info!(files = summary.files.len(), bytes = summary.bytes, "support bundle made");
    Ok(summary)
}

fn write_zip(parts: &BundleParts, file: std::fs::File) -> std::io::Result<Summary> {
    let mut scrubber = Scrubber::new().with_names(parts.names.iter().cloned());
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut files = Vec::new();
    let mut add = |zip: &mut zip::ZipWriter<std::fs::File>, name: &str, text: &str| -> std::io::Result<()> {
        zip.start_file(name, options).map_err(std::io::Error::other)?;
        zip.write_all(text.as_bytes())?;
        files.push(name.to_string());
        Ok(())
    };

    let today = chrono::Utc::now().date_naive();
    let logs = parts.log_dir.as_deref().map(|dir| recent_logs_on(dir, parts.kind, today)).unwrap_or_default();
    for log in &logs {
        let text = match tail(&log.path, MAX_LOG_BYTES) {
            Ok(text) => text,
            Err(e) => {
                tracing::warn!(error = %e, "a log file could not be read; left out");
                continue;
            }
        };
        let clean = scrub_lines(&mut scrubber, &text);
        add(&mut zip, &format!("logs/{}", log.name), &clean)?;
    }

    if let Some(dir) = parts.log_dir.as_deref() {
        let path = dir.join(CRASH_FILE);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            match tail(&path, MAX_LOG_BYTES) {
                Ok(text) => add(&mut zip, CRASH_FILE, &scrub_lines(&mut scrubber, &text))?,
                Err(e) => tracing::warn!(error = %e, "the crash file could not be read; left out"),
            }
        }
    }

    let activity: String = parts.activity.iter().map(activity_line).collect();
    // The phone has no Activity panel.
    if parts.kind == Kind::Desktop {
        add(&mut zip, "activity.txt", &scrub_lines(&mut scrubber, &activity))?;
    }

    if let Some(settings) = &parts.settings_json {
        add(&mut zip, "settings.json", &scrubber.scrub(settings))?;
    }

    let mut system = String::new();
    for (key, value) in &parts.about {
        system.push_str(&format!("{key}: {value}\n"));
    }
    let system = scrubber.scrub(&system);
    let blanked = scrubber.blanked.clone();
    add(&mut zip, "system.txt", &system)?;
    add(&mut zip, "README.txt", &readme(parts.kind, &blanked))?;

    let file = zip.finish().map_err(std::io::Error::other)?;
    file.sync_all()?;
    let bytes = file.metadata()?.len();
    Ok(Summary { files, blanked, bytes })
}

/// Activity panel lines as the bundle holds them, for the clipboard: the same
/// layout, with the same things blanked.
pub fn scrubbed_activity(entries: &[LogEntry], names: impl IntoIterator<Item = String>) -> String {
    let text: String = entries.iter().map(activity_line).collect();
    scrub_lines(&mut Scrubber::new().with_names(names), &text)
}

fn scrub_lines(scrubber: &mut Scrubber, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        out.push_str(&scrubber.scrub(line));
        out.push('\n');
    }
    out
}

/// The last `max` bytes of a file, from the start of a line.
fn tail(path: &Path, max: u64) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let cut = len > max;
    // One byte more than asked: when it is a line end, the part starts right at a line.
    if cut {
        file.seek(SeekFrom::Start(len - max - 1))?;
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if cut {
        match text.find('\n') {
            Some(newline) => {
                text.drain(..=newline);
            }
            None => {
                text = "[log line longer than limit omitted]\n".into();
            }
        }
    }
    Ok(text)
}

fn activity_line(e: &LogEntry) -> String {
    let mut line = format!("{} {:5} {}", e.time.format("%Y-%m-%d %H:%M:%S%.3f"), e.level, e.target);
    for part in [&e.spans, &e.message, &e.fields] {
        if !part.is_empty() {
            line.push(' ');
            line.push_str(part);
        }
    }
    line.push('\n');
    line
}

const PHONE_GOES_IN: &[&str] = &[
    "Rustle's log of the last 3 days (what it did, warnings and errors)",
    "The last crash of the app, when there was one",
    "Rustle's version, the Android version and the model of the phone",
];

const PHONE_LEFT_OUT: &[&str] = &[
    "Passwords, sign-in tokens and the key of your encrypted mail",
    "Mail and attachments",
    "Mail addresses, server names and IP addresses: each becomes [address 1], [server 1], [ip 1]",
];

fn readme(kind: Kind, blanked: &Blanked) -> String {
    let (goes_in, left_out) = match kind {
        Kind::Desktop => (WHAT_GOES_IN, LEFT_OUT),
        Kind::Phone => (PHONE_GOES_IN, PHONE_LEFT_OUT),
    };
    let mut text = String::from(
        "Rustle support bundle\n\
         =====================\n\n\
         Made to send with a bug report.\n\n\
         What is in it:\n",
    );
    for line in goes_in {
        text.push_str(&format!("- {line}\n"));
    }
    text.push_str("\nWhat is never in it:\n");
    for line in left_out {
        text.push_str(&format!("- {line}\n"));
    }
    text.push_str(&format!(
        "\nBlanked in this bundle: {} addresses, {} server names, {} IP addresses, {} secrets, \
         {} bits of mail text, {} user names.\n\n\
         Logs are in logs/*.jsonl, one JSON line per event.\n",
        blanked.addresses,
        blanked.servers,
        blanked.ip_addresses,
        blanked.secrets,
        blanked.mail_text,
        blanked.user_names
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_zip(path: &Path) -> Vec<(String, String)> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut f = zip.by_index(i).unwrap();
                let mut text = String::new();
                f.read_to_string(&mut text).unwrap();
                (f.name().unwrap().to_string(), text)
            })
            .collect()
    }

    fn entry(message: &str) -> LogEntry {
        LogEntry {
            seq: 1,
            time: chrono::Local::now(),
            level: tracing::Level::WARN,
            target: "rustle_engine::sync".into(),
            spans: "sync{account=1 email=j***@firma.be}".into(),
            message: message.into(),
            fields: "host=imap.firma.be".into(),
        }
    }

    #[test]
    fn activity_redacts_whole_fields_with_closing_delimiters() {
        use tracing_subscriber::prelude::*;

        let buffer = crate::LogBuffer::new(4);
        let subscriber = tracing_subscriber::registry().with(crate::BufferLayer::new(buffer.clone()));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                subject = "Re:(Urgent)Invoice",
                filename = "tax(2025)return.pdf",
                location = "Room[B]204",
                calendar = r"Work\Private",
                "meeting saved"
            );
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("support.zip");
        let parts = BundleParts { activity: buffer.snapshot(), ..Default::default() };
        write(&parts, &dest).unwrap();
        let (_, activity) = read_zip(&dest).into_iter().find(|(name, _)| name == "activity.txt").unwrap();
        assert!(activity.contains("meeting saved"));
        for suffix in ["Invoice", "return.pdf", "]204", "Private"] {
            assert!(!activity.contains(suffix), "{activity}");
        }
        assert_eq!(activity.matches("[removed]").count(), 4);
    }

    #[test]
    fn a_phone_bundle_holds_its_own_logs_and_its_last_crash() {
        let dir = tempfile::tempdir().unwrap();
        let today = chrono::Utc::now().date_naive();
        std::fs::write(dir.path().join(format!("rustle-android.{today}.jsonl")), "from the phone\n").unwrap();
        std::fs::write(dir.path().join(CRASH_FILE), "IllegalState for anna@example.org\n").unwrap();
        let dest = dir.path().join("support.zip");
        let parts = BundleParts { kind: Kind::Phone, log_dir: Some(dir.path().into()), ..Default::default() };
        write(&parts, &dest).unwrap();
        let files = read_zip(&dest);
        assert!(files.iter().any(|(name, text)| name.starts_with("logs/rustle-android.") && text.contains("phone")));
        let (_, crash) = files.iter().find(|(name, _)| name == CRASH_FILE).unwrap();
        assert!(crash.contains("IllegalState") && !crash.contains("anna@example.org"), "{crash}");
    }

    #[test]
    fn missing_days_are_never_filled_with_old_or_future_logs() {
        let dir = tempfile::tempdir().unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        for date in ["2027-01-02", "2026-12-30", "2026-12-29", "2026-12-10", "bad"] {
            std::fs::write(dir.path().join(format!("rustle.{date}.jsonl")), "line").unwrap();
        }
        let logs = recent_logs_on(dir.path(), Kind::Desktop, today);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].name, "rustle.2026-12-30.jsonl");
    }

    #[test]
    fn the_bundle_holds_logs_settings_and_system_and_nothing_secret() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let today = chrono::Utc::now().date_naive();
        let day = |age| today - chrono::Days::new(age);
        for day in [day(4), day(3), day(2), day(1)] {
            std::fs::write(logs.join(format!("rustle.{day}.jsonl")), format!("{{\"day\":\"{day}\"}}\n")).unwrap();
        }
        std::fs::write(
            logs.join(format!("rustle.{today}.jsonl")),
            r#"{"fields":{"message":"logged in","username":"jan@firma.be","password":"hunter2"},"spans":[{"name":"sync","host":"imap.firma.be"}]}
{"fields":{"message":"event","subject":"Salary talk","peer":"81.82.83.84"},"db":"C:\\Users\\Jeroen\\AppData\\Local\\Rustle\\data\\rustle.db"}
"#,
        )
        .unwrap();
        std::fs::write(logs.join("notes.txt"), "not a log").unwrap();
        let parts = BundleParts {
            kind: Kind::Desktop,
            log_dir: Some(logs),
            about: vec![("Rustle".into(), "0.1.0".into()), ("Computer".into(), "JEROEN-PC".into())],
            settings_json: Some(r#"{"text_size":"large","font":"OpenDyslexic"}"#.into()),
            activity: vec![entry("token refreshed access_token=ya29.secret")],
            names: vec!["Jeroen".into(), "JEROEN-PC".into()],
        };
        let dest = dir.path().join("out").join("bundle.zip");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let summary = write(&parts, &dest).unwrap();
        assert!(!dir.path().join("out/bundle.zip.part").exists(), "the half-made file is gone");
        let files = read_zip(&dest);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        let expected = [0, 1, 2].map(|age| format!("logs/rustle.{}.jsonl", day(age)));
        assert_eq!(&names[..3], &expected);
        assert_eq!(&names[3..], ["activity.txt", "settings.json", "system.txt", "README.txt"]);
        assert_eq!(summary.files, names);
        let all: String = files.iter().map(|(_, t)| t.as_str()).collect();
        for gone in ["hunter2", "jan@", "firma.be", "Salary", "81.82.83.84", "Jeroen", "JEROEN-PC", "ya29"] {
            assert!(!all.contains(gone), "{gone} must not be in the bundle:\n{all}");
        }
        for kept in [
            "[address 1]@[server 1]",
            "[server 2]",
            "[ip 1]",
            "Users\\\\[user]\\\\AppData",
            "OpenDyslexic",
            "Rustle: 0.1.0",
        ] {
            assert!(all.contains(kept), "{kept} must be in the bundle:\n{all}");
        }
        assert!(summary.blanked.secrets >= 2 && summary.blanked.mail_text == 1, "{:?}", summary.blanked);
        let readme = &files.iter().find(|(n, _)| n == "README.txt").unwrap().1;
        assert!(readme.contains("Passwords, sign-in tokens"), "{readme}");
    }

    #[test]
    fn a_big_log_gives_its_newest_lines_from_a_line_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rustle.2026-12-17.jsonl");
        let lines: String = (0..100).map(|i| format!("line {i:03}\n")).collect();
        std::fs::write(&path, &lines).unwrap();
        assert_eq!(tail(&path, 27).unwrap(), "line 097\nline 098\nline 099\n", "a cut right at a line start");
        assert_eq!(tail(&path, 25).unwrap(), "line 098\nline 099\n", "a cut inside a line drops that line");
        assert_eq!(tail(&path, 10_000).unwrap(), lines);
    }

    #[test]
    fn without_logs_the_bundle_is_still_made() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("b.zip");
        let parts = BundleParts { log_dir: Some(dir.path().join("nothing-here")), ..Default::default() };
        let summary = write(&parts, &dest).unwrap();
        assert_eq!(summary.files, ["activity.txt", "system.txt", "README.txt"]);
    }

    #[test]
    fn a_bundle_that_cannot_be_written_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("no-such-folder").join("b.zip");
        assert!(write(&BundleParts::default(), &dest).is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn the_name_says_when_it_was_made() {
        use chrono::TimeZone;
        let when = chrono::Local.with_ymd_and_hms(2026, 12, 17, 4, 13, 0).unwrap();
        assert_eq!(file_name(when), "rustle-support-2026-12-17-0413.zip");
    }
}
