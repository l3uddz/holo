use std::collections::VecDeque;
use std::io::{self, IsTerminal as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;

use crate::Mark;

const REDRAW: Duration = Duration::from_millis(200);
const REPORT: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(10);
const ERASE: &[u8] = b"\r\x1b[2K";

// Progress takes ACTIVE before drawing or logging. The tracing writer only
// needs SCREEN, so a journal update can log while it still owns ACTIVE.
static ACTIVE: Mutex<u64> = Mutex::new(0);
static SCREEN: Mutex<Screen> = Mutex::new(Screen { line: None });

/// The total size of a long step, in bytes.
#[derive(Clone, Copy, Debug)]
pub enum Total {
    /// The step knows its full size.
    Exact(u64),
    /// The step has an estimate of its full size.
    Estimate(u64),
    /// The step has no total to report.
    Unknown,
}

impl Total {
    fn display(self, done: u64) -> Option<(&'static str, u64)> {
        match self {
            Self::Exact(bytes) => Some(("", bytes)),
            Self::Estimate(bytes) if done <= bytes => Some(("~", bytes)),
            _ => None,
        }
    }
}

/// Reports the bytes a long step has handled until this value drops.
/// Starting another step replaces the current progress line.
pub struct Progress(Option<Running>);

struct Running {
    id: u64,
    counts: Arc<Counts>,
    stop: mpsc::Sender<()>,
    reporter: JoinHandle<()>,
}

struct Counts {
    done: AtomicU64,
    total: Mutex<Total>,
}

impl Progress {
    /// Starts a line at the normal log level.
    #[must_use]
    pub fn start(total: Total) -> Self {
        let level = LevelFilter::current();
        if level < LevelFilter::INFO || level >= LevelFilter::DEBUG {
            return Self(None);
        }
        Self(Running::start(total))
    }

    /// Records the number of bytes handled so far.
    pub fn set(&self, done: u64) {
        if let Some(running) = &self.0 {
            running.counts.done.store(done, Ordering::Relaxed);
        }
    }

    /// Updates the total, for a step that learns its size after it starts.
    pub fn set_total(&self, total: Total) {
        if let Some(running) = &self.0
            && let Ok(mut current) = running.counts.total.lock()
        {
            *current = total;
        }
    }
}

impl Running {
    fn start(total: Total) -> Option<Self> {
        let mut active = ACTIVE.lock().ok()?;
        let id = active.wrapping_add(1);
        let counts = Arc::new(Counts {
            done: AtomicU64::new(0),
            total: Mutex::new(total),
        });
        let (stop, receiver) = mpsc::channel();
        let reporter = thread::Builder::new()
            .name("holo-progress".into())
            .spawn({
                let counts = Arc::clone(&counts);
                let start = Instant::now();
                move || report(id, &counts, start, &receiver)
            })
            .ok()?;
        clear();
        *active = id;
        Some(Self {
            id,
            counts,
            stop,
            reporter,
        })
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(running) = self.0.take() {
            let _ = running.stop.send(());
            let _ = running.reporter.join();
            if let Ok(active) = ACTIVE.lock()
                && *active == running.id
            {
                clear();
            }
        }
    }
}

fn report(id: u64, counts: &Counts, start: Instant, stop: &mpsc::Receiver<()>) {
    let terminal = io::stderr().is_terminal();
    let interval = if terminal { REDRAW } else { report_interval() };
    let mut meter = Meter::new(start, interval);
    while stop.recv_timeout(meter.next_sample_in(Instant::now()))
        == Err(mpsc::RecvTimeoutError::Timeout)
    {
        let Ok(active) = ACTIVE.lock() else { break };
        if *active != id {
            break;
        }
        let done = counts.done.load(Ordering::Relaxed);
        let total = counts.total.lock().map_or(Total::Unknown, |total| *total);
        if let Some(text) = meter.sample(Instant::now(), done, total) {
            emit(terminal, &text);
        }
    }
}

fn emit(terminal: bool, text: &str) {
    if terminal {
        draw(text);
    } else {
        crate::detail!("{text}");
    }
}

fn report_interval() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("HOLO_TEST_PROGRESS_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    REPORT
}

struct Meter {
    interval: Duration,
    last_report: Instant,
    samples: VecDeque<(Instant, u64)>,
}

impl Meter {
    fn new(start: Instant, interval: Duration) -> Self {
        Self {
            interval,
            last_report: start,
            samples: VecDeque::from([(start, 0)]),
        }
    }

    fn next_sample_in(&self, now: Instant) -> Duration {
        self.interval
            .saturating_sub(now.duration_since(self.last_report))
            .min(Duration::from_secs(1))
    }

    fn sample(&mut self, now: Instant, done: u64, total: Total) -> Option<String> {
        self.samples.push_back((now, done));
        while self
            .samples
            .get(1)
            .is_some_and(|(time, _)| now.duration_since(*time) >= WINDOW)
        {
            self.samples.pop_front();
        }
        if now.duration_since(self.last_report) < self.interval {
            return None;
        }
        self.last_report = now;
        let (time, bytes) = *self.samples.front()?;
        let elapsed = now.duration_since(time).as_nanos();
        let speed = u128::from(done.saturating_sub(bytes)) * 1_000_000_000;
        let speed = speed.checked_div(elapsed).unwrap_or(0);
        Some(progress_text(
            done,
            total,
            u64::try_from(speed).unwrap_or(u64::MAX),
        ))
    }
}

fn progress_text(done: u64, total: Total, speed: u64) -> String {
    use std::fmt::Write as _;

    let mut line = crate::size(done);
    let total = total.display(done);
    if let Some((prefix, bytes)) = total {
        let _ = write!(line, " of {prefix}{}", crate::size(bytes));
    }
    let _ = write!(line, " · {}/s", crate::size(speed));
    if let Some((_, bytes)) = total
        && done < bytes
        && let Some(seconds) = (bytes - done).checked_div(speed)
    {
        let _ = write!(line, " · about {} left", time_left(seconds));
    }
    line
}

fn time_left(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds / 60) % 60;
    let seconds = seconds % 60;
    if hours == 0 {
        format!("{minutes}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

struct Screen {
    line: Option<String>,
}

impl Screen {
    fn draw(&mut self, out: &mut impl io::Write, line: String) -> io::Result<()> {
        self.line = Some(line);
        self.redraw(out)
    }

    fn redraw(&self, out: &mut impl io::Write) -> io::Result<()> {
        if let Some(line) = &self.line {
            out.write_all(ERASE)?;
            out.write_all(line.as_bytes())?;
        }
        Ok(())
    }

    fn clear(&mut self, out: &mut impl io::Write) -> io::Result<()> {
        if self.line.take().is_some() {
            out.write_all(ERASE)?;
        }
        Ok(())
    }

    fn log(&self, out: &mut impl io::Write, bytes: &[u8]) -> io::Result<()> {
        if self.line.is_some() {
            let _ = out.write_all(ERASE);
        }
        out.write_all(bytes)?;
        let _ = self.redraw(out);
        Ok(())
    }
}

fn draw(text: &str) {
    let stderr = io::stderr();
    let columns = rustix::termios::tcgetwinsize(&stderr)
        .map_or(80, |size| if size.ws_col == 0 { 80 } else { size.ws_col });
    let line = format!("{}{text}", Mark::Detail.prefix(false));
    // Leave the final column empty so the line cannot wrap. A byte limit
    // also leaves room for terminals that show the middle dot as wide.
    let mut end = line.len().min(usize::from(columns).saturating_sub(1));
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    if let Ok(mut screen) = SCREEN.lock() {
        let _ = screen.draw(&mut stderr.lock(), line[..end].to_owned());
    }
}

fn clear() {
    if let Ok(mut screen) = SCREEN.lock() {
        let _ = screen.clear(&mut io::stderr().lock());
    }
}

pub(crate) struct LogWriter;

impl MakeWriter<'_> for LogWriter {
    type Writer = Self;

    fn make_writer(&self) -> Self::Writer {
        Self
    }
}

impl io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        // tracing sends the whole formatted event in one write_all.
        if let Ok(screen) = SCREEN.lock() {
            screen.log(&mut io::stderr().lock(), bytes)
        } else {
            io::stderr().write_all(bytes)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stderr().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_and_time_left_describe_the_bytes_still_to_do() {
        const MIB: u64 = 1024 * 1024;
        let done = 12_728 * MIB;
        let total = 39_097 * MIB;
        let speed = 480 * MIB;
        for (total, speed, expected) in [
            (
                Total::Exact(total),
                speed,
                "12.4 GiB of 38.2 GiB · 480.0 MiB/s · about 0:54 left",
            ),
            (
                Total::Estimate(total),
                speed,
                "12.4 GiB of ~38.2 GiB · 480.0 MiB/s · about 0:54 left",
            ),
            (
                Total::Estimate(done),
                speed,
                "12.4 GiB of ~12.4 GiB · 480.0 MiB/s",
            ),
            (Total::Estimate(done - 1), speed, "12.4 GiB · 480.0 MiB/s"),
            (Total::Unknown, speed, "12.4 GiB · 480.0 MiB/s"),
            (Total::Exact(total), 0, "12.4 GiB of 38.2 GiB · 0 B/s"),
            (
                Total::Exact(done + 3661),
                1,
                "12.4 GiB of 12.4 GiB · 1 B/s · about 1:01:01 left",
            ),
        ] {
            assert_eq!(progress_text(done, total, speed), expected);
        }
    }

    #[test]
    fn terminal_erases_the_line_before_a_log_and_after_the_step() {
        let mut out = Vec::new();
        let mut screen = Screen { line: None };
        screen.draw(&mut out, "    10 B · 5 B/s".into()).unwrap();
        screen.log(&mut out, b"! warning\n").unwrap();
        screen.clear(&mut out).unwrap();
        screen.log(&mut out, "✓ finished\n".as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\r\x1b[2K    10 B · 5 B/s\r\x1b[2K! warning\n\r\x1b[2K    10 B · 5 B/s\r\x1b[2K✓ finished\n"
        );
    }

    #[test]
    fn a_journal_gets_one_detail_per_interval_at_the_recent_speed() {
        let start = Instant::now();
        let mut meter = Meter::new(start, REPORT);
        let output = crate::tests::logged(false, || {
            for seconds in 1_u64..=61 {
                // Go slowly for the first 20 seconds, then double the rate.
                let bytes = 10 * seconds + 10 * seconds.saturating_sub(20);
                if let Some(text) =
                    meter.sample(start + Duration::from_secs(seconds), bytes, Total::Unknown)
                {
                    emit(false, &text);
                }
            }
        });
        assert_eq!(output, "    400 B · 20 B/s\n    1000 B · 20 B/s\n");
    }
}
