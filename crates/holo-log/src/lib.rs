//! How holo shows its messages on stderr.
//!
//! At the default level and with `-q`, each line starts with an icon for its
//! kind: `→` a step that starts, `✓` a step that finished, `·` a note, `!` a
//! warning and `✗` an error. A detail has no icon and is indented. Only the
//! icon is coloured, and only when stderr is a terminal and `NO_COLOR` is
//! unset or empty. `-v` and `-vv` keep the detailed format, with timestamps,
//! targets and level names.
//!
//! Messages pick their kind with [`step!`], [`done!`], [`note!`] and
//! [`detail!`], which log at `info` with a `kind` field. Warnings and errors
//! keep `warn!` and `error!`.

use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::io::{self, IsTerminal as _};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

mod progress;

pub use progress::{Progress, Total};

const STARS: &str = "********";

static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);
static SECRET_SCOPES: Mutex<Vec<(u64, Vec<String>)>> = Mutex::new(Vec::new());

/// RAII guard that removes its registered secrets from log masking on drop.
pub struct SecretMaskGuard {
    id: u64,
}

impl Drop for SecretMaskGuard {
    fn drop(&mut self) {
        if let Ok(mut scopes) = SECRET_SCOPES.lock() {
            scopes.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Registers `secrets` to be redacted across all `holo-log` stderr output,
/// progress lines, and [`mask_text`] calls until the returned guard drops.
#[must_use]
pub fn mask_secrets(secrets: impl IntoIterator<Item = String>) -> SecretMaskGuard {
    let values: Vec<String> = secrets.into_iter().filter(|s| !s.is_empty()).collect();
    let id = NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed);
    if !values.is_empty()
        && let Ok(mut scopes) = SECRET_SCOPES.lock()
    {
        scopes.push((id, values));
    }
    SecretMaskGuard { id }
}

/// Replaces every occurrence of any non-empty secret in `text` with `********`.
/// Overlapping matches are redacted across their full union.
#[must_use]
pub fn mask_in_text(text: &str, secrets: &[&str]) -> String {
    if secrets.is_empty() {
        return text.to_owned();
    }
    let mut masked = String::with_capacity(text.len());
    let mut hidden_until = 0;
    for (start, ch) in text.char_indices() {
        let length = secrets
            .iter()
            .copied()
            .filter(|secret| !secret.is_empty() && text[start..].starts_with(*secret))
            .map(str::len)
            .max()
            .unwrap_or_default();
        if start >= hidden_until {
            if length == 0 {
                masked.push(ch);
            } else {
                masked.push_str(STARS);
            }
        }
        hidden_until = hidden_until.max(start + length);
    }
    masked
}

/// Redacts every currently registered secret in `text`.
#[must_use]
pub fn mask_text(text: &str) -> String {
    mask_text_with(text, &[])
}

/// Invokes `f` with every currently registered secret value without copying
/// them out of the lock.
pub fn with_registered_secrets<R>(f: impl FnOnce(&[&str]) -> R) -> R {
    let Ok(scopes) = SECRET_SCOPES.lock() else {
        return f(&[]);
    };
    if scopes.is_empty() {
        return f(&[]);
    }
    let secrets: Vec<&str> = scopes
        .iter()
        .flat_map(|(_, values)| values.iter().map(String::as_str))
        .collect();
    f(&secrets)
}

/// Redacts every currently registered secret together with `extra` in one
/// union-interval pass, so overlapping secrets never fragment one another.
#[must_use]
pub fn mask_text_with(text: &str, extra: &[&str]) -> String {
    with_registered_secrets(|registered| {
        if registered.is_empty() {
            return mask_in_text(text, extra);
        }
        let mut secrets = Vec::with_capacity(registered.len() + extra.len());
        secrets.extend_from_slice(registered);
        secrets.extend_from_slice(extra);
        mask_in_text(text, &secrets)
    })
}

#[doc(hidden)]
pub mod __private {
    pub use tracing;
}

/// Logs a step that starts, such as `pulling images`. Takes the arguments
/// of `tracing::info!`.
#[macro_export]
macro_rules! step {
    ($($arg:tt)+) => {
        $crate::__private::tracing::event!(
            $crate::__private::tracing::Level::INFO, kind = "step", $($arg)+
        )
    };
}

/// Logs a step that finished, such as `stack is up`.
#[macro_export]
macro_rules! done {
    ($($arg:tt)+) => {
        $crate::__private::tracing::event!(
            $crate::__private::tracing::Level::INFO, kind = "done", $($arg)+
        )
    };
}

/// Logs a note: information, a skipped step, or nothing to do.
#[macro_export]
macro_rules! note {
    ($($arg:tt)+) => {
        $crate::__private::tracing::event!(
            $crate::__private::tracing::Level::INFO, kind = "note", $($arg)+
        )
    };
}

/// Logs a detail of the line before it, such as one item of a list.
#[macro_export]
macro_rules! detail {
    ($($arg:tt)+) => {
        $crate::__private::tracing::event!(
            $crate::__private::tracing::Level::INFO, kind = "detail", $($arg)+
        )
    };
}

/// Sends holo's logs to stderr at `level`: with icons at `info` and below,
/// in the detailed format at `debug` and `trace`.
pub fn init(level: LevelFilter) {
    let colour = colour(io::stderr().is_terminal(), std::env::var_os("NO_COLOR"));
    let builder = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(progress::LogWriter)
        .log_internal_errors(false)
        .with_ansi(colour);
    if level >= LevelFilter::DEBUG {
        builder.init();
    } else {
        builder.event_format(Icons { colour }).init();
    }
}

/// `message` as an error line on stderr at the default level: the icon,
/// coloured when stderr is a terminal and `NO_COLOR` allows it, the
/// message and a newline. For a writer that must bypass the logger.
#[must_use]
pub fn error_line(message: &str) -> String {
    let colour = colour(io::stderr().is_terminal(), std::env::var_os("NO_COLOR"));
    let masked = mask_text(message);
    format!("{}{masked}\n", Mark::Error.prefix(colour))
}

/// Strips a leading log icon and its space from a plain log line, returning
/// `line` unchanged when it does not start with one.
#[must_use]
pub fn strip_icon(line: &str) -> &str {
    Mark::ICONIC
        .into_iter()
        .find_map(|mark| line.strip_prefix(mark.icon().0)?.strip_prefix(' '))
        .unwrap_or(line)
}

/// Whether to colour: only on a terminal, and only when `NO_COLOR` is unset
/// or empty (no-color.org).
#[must_use]
pub fn colour(is_terminal: bool, no_color: Option<OsString>) -> bool {
    is_terminal && no_color.is_none_or(|value| value.is_empty())
}

/// The event format of the default level: an icon, then the message.
#[derive(Debug, Clone, Copy)]
pub struct Icons {
    /// Whether the icon is coloured.
    pub colour: bool,
}

impl<S, N> FormatEvent<S, N> for Icons
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mark = Mark::of(*event.metadata().level(), fields.kind.as_deref());
        writeln!(
            writer,
            "{}{}{}",
            mark.prefix(self.colour),
            fields.message,
            fields.rest
        )
    }
}

/// The kind of message marked at the start of a holo log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A step that starts.
    Step,
    /// A step that finished.
    Done,
    /// An informational message.
    Note,
    /// An indented detail without an icon.
    Detail,
    /// A warning.
    Warning,
    /// An error.
    Error,
}

impl Mark {
    /// Marks that place an icon at the start of a formatted log line.
    const ICONIC: [Self; 5] = [
        Self::Step,
        Self::Done,
        Self::Note,
        Self::Warning,
        Self::Error,
    ];

    /// Reads the mark from the first character of a plain log line.
    /// A line without an icon has no mark.
    #[must_use]
    pub fn from_line(line: &str) -> Option<Self> {
        Self::ICONIC
            .into_iter()
            .find(|mark| line.starts_with(mark.icon().0))
    }

    fn of(level: Level, kind: Option<&str>) -> Self {
        match level {
            Level::ERROR => Self::Error,
            Level::WARN => Self::Warning,
            _ => match kind {
                Some("step") => Self::Step,
                Some("done") => Self::Done,
                Some("detail") => Self::Detail,
                _ => Self::Note,
            },
        }
    }

    /// The icon and the ANSI colour of the mark.
    fn icon(self) -> (&'static str, &'static str) {
        match self {
            Self::Step => ("→", "\x1b[36m"),
            Self::Done => ("✓", "\x1b[32m"),
            Self::Note => ("·", "\x1b[2m"),
            Self::Detail => ("", ""),
            Self::Warning => ("!", "\x1b[33m"),
            Self::Error => ("✗", "\x1b[31m"),
        }
    }

    /// The text before the message: the icon and a space, or the indent of
    /// a detail.
    fn prefix(self, colour: bool) -> String {
        match (self.icon(), colour) {
            (("", _), _) => "    ".to_owned(),
            ((icon, code), true) => format!("{code}{icon}\x1b[0m "),
            ((icon, _), false) => format!("{icon} "),
        }
    }
}

/// The fields of one event: its kind, its message, and any other fields
/// as ` key=value`.
#[derive(Debug, Default)]
struct Fields {
    kind: Option<String>,
    message: String,
    rest: String,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "kind" => self.kind = Some(value.to_owned()),
            "message" => self.message.push_str(value),
            name => {
                let _ = write!(self.rest, " {name}={value:?}");
            }
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        match field.name() {
            "message" => {
                let _ = write!(self.message, "{value:?}");
            }
            name => {
                let _ = write!(self.rest, " {name}={value:?}");
            }
        }
    }
}

/// Wraps a writer so an [`io::ErrorKind::BrokenPipe`] error stops further
/// writes cleanly without failing, while every other I/O error still
/// propagates.
///
/// Use [`stdout`] for user-facing command output so piping to a reader that
/// closes early (such as `head`) writes no broken-pipe error on stderr and
/// preserves the command's own exit code. Internal protocol or child pipes
/// must keep raw writers so broken pipes still surface as errors.
pub struct QuietPipe<W> {
    inner: W,
    closed: bool,
}

impl<W> QuietPipe<W> {
    /// Wraps `inner` so [`io::ErrorKind::BrokenPipe`] turns subsequent writes
    /// and flushes into no-ops.
    #[must_use]
    pub const fn new(inner: W) -> Self {
        Self {
            inner,
            closed: false,
        }
    }
}

impl<W: io::Write> io::Write for QuietPipe<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Ok(buf.len());
        }
        match self.inner.write(buf) {
            Ok(written) => Ok(written),
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(buf.len())
            }
            Err(err) => Err(err),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        match self.inner.flush() {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

/// Locks standard output wrapped in [`QuietPipe`] for user-facing CLI results.
#[must_use]
pub fn stdout() -> QuietPipe<io::StdoutLock<'static>> {
    QuietPipe::new(io::stdout().lock())
}

/// Writes `rows` with every cell except the last of each row padded to the
/// widest padded cell in its column (measured in Unicode scalar values),
/// separated by two spaces.
///
/// # Errors
///
/// Returns any I/O error from `out`.
pub fn write_rows(out: &mut impl io::Write, rows: &[Vec<String>]) -> io::Result<()> {
    let widths = column_widths(rows);
    for row in rows {
        let Some((last, cells)) = row.split_last() else {
            continue;
        };
        for (cell, width) in cells.iter().zip(&widths) {
            write!(out, "{cell:<width$}  ")?;
        }
        writeln!(out, "{last}")?;
    }
    Ok(())
}

/// Widest non-final cell in each column, in Unicode scalar values.
fn column_widths(rows: &[Vec<String>]) -> Vec<usize> {
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        let Some((_, cells)) = row.split_last() else {
            continue;
        };
        for (column, cell) in cells.iter().enumerate() {
            let width = cell.chars().count();
            match widths.get_mut(column) {
                Some(widest) => *widest = (*widest).max(width),
                None => widths.push(width),
            }
        }
    }
    widths
}

/// Formats a byte count in binary units with one decimal, such as
/// `38.2 GiB`, or in bytes below 1 KiB.
#[must_use]
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let bytes = u128::from(bytes);
    let mut unit = 1024_u128;
    let mut names = UNITS.iter().peekable();
    loop {
        let tenths = (bytes * 10 + unit / 2) / unit;
        let name = names.next().copied().unwrap_or("TiB");
        // Rounding up to 1024.0 moves on to the next unit.
        if tenths < 10240 || names.peek().is_none() {
            return format!("{}.{} {name}", tenths / 10, tenths % 10);
        }
        unit *= 1024;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing::{error, warn};

    /// Logs through [`Icons`] into a buffer, and returns what it wrote.
    pub(super) fn logged(colour: bool, log: impl FnOnce()) -> String {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&buffer);
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || Buffer(Arc::clone(&writer)))
            .event_format(Icons { colour })
            .finish();
        tracing::subscriber::with_default(subscriber, log);
        let bytes = buffer.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn every_kind() {
        step!("pulling images");
        done!("stack is up");
        note!("skipping {}", "login");
        detail!("1. run `holo docker up`");
        tracing::event!(Level::INFO, "no kind");
        warn!("keeping the images");
        error!("`docker compose up -d` failed");
    }

    #[test]
    fn each_kind_has_its_icon() {
        assert_eq!(
            logged(false, every_kind),
            "→ pulling images\n\
             ✓ stack is up\n\
             · skipping login\n\
             \x20   1. run `holo docker up`\n\
             · no kind\n\
             ! keeping the images\n\
             ✗ `docker compose up -d` failed\n"
        );
    }

    #[test]
    fn reads_marks_from_formatted_lines() {
        let marks: Vec<_> = logged(false, every_kind)
            .lines()
            .map(Mark::from_line)
            .collect();
        assert_eq!(
            marks,
            [
                Some(Mark::Step),
                Some(Mark::Done),
                Some(Mark::Note),
                None,
                Some(Mark::Note),
                Some(Mark::Warning),
                Some(Mark::Error),
            ]
        );
    }

    #[test]
    fn strips_icons_from_formatted_lines() {
        let output = logged(false, every_kind);
        let stripped: Vec<_> = output.lines().map(strip_icon).collect();
        assert_eq!(
            stripped,
            [
                "pulling images",
                "stack is up",
                "skipping login",
                "    1. run `holo docker up`",
                "no kind",
                "keeping the images",
                "`docker compose up -d` failed",
            ]
        );
        assert_eq!(strip_icon("!no-space"), "!no-space");
        assert_eq!(strip_icon("plain"), "plain");
        assert_eq!(strip_icon(""), "");
    }

    #[test]
    fn colour_paints_only_the_icon() {
        assert_eq!(
            logged(true, every_kind),
            "\x1b[36m→\x1b[0m pulling images\n\
             \x1b[32m✓\x1b[0m stack is up\n\
             \x1b[2m·\x1b[0m skipping login\n\
             \x20   1. run `holo docker up`\n\
             \x1b[2m·\x1b[0m no kind\n\
             \x1b[33m!\x1b[0m keeping the images\n\
             \x1b[31m✗\x1b[0m `docker compose up -d` failed\n"
        );
    }

    #[test]
    fn other_fields_follow_the_message() {
        let text = logged(false, || done!(count = 2, name = "redis", "pulled"));
        assert_eq!(text, "✓ pulled count=2 name=\"redis\"\n");
    }

    #[test]
    fn colour_needs_a_terminal_and_no_no_color() {
        assert!(colour(true, None));
        assert!(colour(true, Some(OsString::new())));
        assert!(!colour(true, Some(OsString::from("1"))));
        assert!(!colour(false, None));
    }

    #[test]
    fn sizes_use_binary_units_with_one_decimal() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1024), "1.0 KiB");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(1024 * 1024 - 1), "1.0 MiB");
        assert_eq!(size(41_016_316_723), "38.2 GiB");
        assert_eq!(size(5 << 40), "5.0 TiB");
        assert_eq!(size(u64::MAX), "16777216.0 TiB");
    }

    #[test]
    fn writes_aligned_rows_without_widening_for_last_cells() {
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect();
        let rows = [
            row(&["holo", "0.1.0", "-> 0.1.1"]),
            row(&["backup", "1.2.0", "up to date"]),
            row(&["café", "broken-and-very-long"]),
        ];
        let mut out = Vec::new();
        write_rows(&mut out, &rows).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "holo    0.1.0  -> 0.1.1\nbackup  1.2.0  up to date\ncafé    broken-and-very-long\n"
        );

        let mut empty = Vec::new();
        write_rows(&mut empty, &[]).unwrap();
        assert_eq!(empty, b"");
    }

    proptest::proptest! {
        #[test]
        fn proptest_overlapping_secrets_cover_the_union_in_either_order(
            left in "[a-z]{1,16}", overlap in "[éλ界]{1,8}", right in "[0-9]{1,16}",
        ) {
            let a = format!("{left}{overlap}");
            let b = format!("{overlap}{right}");
            let text = format!("{left} | {a}{right} | {b} | {right}");
            let expected = format!("{left} | ******** | ******** | {right}");
            assert_eq!(mask_in_text(&text, &[&a, &b]), expected);
            assert_eq!(mask_in_text(&text, &[&b, "", &a]), expected);
        }
    }

    #[test]
    fn mask_secrets_guard_merges_overlapping_secrets_and_cleans_up_on_drop() {
        let token = "holo-log-unit-tok";
        let super_secret = "prefix-holo-log-unit-tok-suffix";
        let sample = format!("path/{super_secret}/x");
        {
            let _guard = mask_secrets([token.to_owned(), super_secret.to_owned()]);
            assert_eq!(mask_text(&sample), "path/********/x");
            assert_eq!(mask_text_with(&sample, &["prefix"]), "path/********/x");
            assert!(error_line(&sample).contains("path/********/x"));
            assert!(!error_line(&sample).contains("prefix"));
            assert!(!error_line(&sample).contains("suffix"));
        }
        assert_eq!(mask_text(&sample), sample);
    }

    #[test]
    fn quiet_pipe_swallows_broken_pipe_and_propagates_other_errors() {
        use io::Write as _;

        struct FaultWriter {
            writes: usize,
            flushes: usize,
            fail_write_at: Option<(usize, io::ErrorKind)>,
            fail_flush: Option<io::ErrorKind>,
            written: Vec<u8>,
        }

        impl io::Write for FaultWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                if let Some((at, kind)) = self.fail_write_at
                    && self.writes == at
                {
                    return Err(io::Error::from(kind));
                }
                self.written.extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                if let Some(kind) = self.fail_flush {
                    return Err(io::Error::from(kind));
                }
                Ok(())
            }
        }

        // BrokenPipe on write stops forwarding further writes and flushes.
        let mut pipe = QuietPipe::new(FaultWriter {
            writes: 0,
            flushes: 0,
            fail_write_at: Some((2, io::ErrorKind::BrokenPipe)),
            fail_flush: Some(io::ErrorKind::PermissionDenied),
            written: Vec::new(),
        });
        pipe.write_all(b"line1\n").unwrap();
        pipe.write_all(b"line2\n").unwrap();
        pipe.write_all(b"line3\n").unwrap();
        pipe.flush().unwrap();
        assert_eq!(pipe.inner.written, b"line1\n");
        assert_eq!(pipe.inner.writes, 2);
        assert_eq!(pipe.inner.flushes, 0);

        // BrokenPipe on flush closes the pipe quietly too.
        let mut flush_pipe = QuietPipe::new(FaultWriter {
            writes: 0,
            flushes: 0,
            fail_write_at: None,
            fail_flush: Some(io::ErrorKind::BrokenPipe),
            written: Vec::new(),
        });
        flush_pipe.flush().unwrap();
        flush_pipe.write_all(b"ignored").unwrap();
        assert_eq!(flush_pipe.inner.writes, 0);

        // Non-BrokenPipe errors on write or flush must still propagate.
        let mut write_err = QuietPipe::new(FaultWriter {
            writes: 0,
            flushes: 0,
            fail_write_at: Some((1, io::ErrorKind::PermissionDenied)),
            fail_flush: None,
            written: Vec::new(),
        });
        assert_eq!(
            write_err.write_all(b"fail").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );

        let mut flush_err = QuietPipe::new(FaultWriter {
            writes: 0,
            flushes: 0,
            fail_write_at: None,
            fail_flush: Some(io::ErrorKind::WriteZero),
            written: Vec::new(),
        });
        assert_eq!(
            flush_err.flush().unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }
}
