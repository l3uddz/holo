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
const MIN_TIME_LEFT_WINDOW: Duration = Duration::from_secs(3);
const ERASE: &[u8] = b"\r\x1b[2K";

// Progress takes ACTIVE before drawing or logging. The tracing writer only
// needs SCREEN, so a journal update can log while it still owns ACTIVE.
static ACTIVE: Mutex<Active> = Mutex::new(Active::new());
static SCREEN: Mutex<Screen> = Mutex::new(Screen::new());

struct Active {
    next_id: u64,
    steps: Vec<u64>,
}

impl Active {
    const fn new() -> Self {
        Self {
            next_id: 0,
            steps: Vec::new(),
        }
    }

    fn finish(&mut self, id: u64, clear_screen: impl FnOnce()) {
        // A log can redraw the cached line before the next progress sample.
        if self.steps.first() == Some(&id) || self.steps.len() == 2 {
            clear_screen();
        }
        self.steps.retain(|&step| step != id);
    }

    fn line(&self, id: u64, label: &str, text: String, terminal: bool) -> Option<String> {
        if terminal && self.steps.first() != Some(&id) {
            return None;
        }
        if self.steps.len() > 1 {
            Some(format!("{label}: {text}"))
        } else {
            Some(text)
        }
    }
}

/// The total size of a long step, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
/// A terminal shows the oldest step still running.
pub struct Progress(Option<Running>);

struct Running {
    step: Arc<Step>,
    shutdown: mpsc::Sender<()>,
    reporter: JoinHandle<()>,
}

struct Step {
    id: u64,
    label: String,
    done: AtomicU64,
    total: Mutex<Total>,
}

impl Progress {
    /// Starts reporting at the normal log level, with a label for overlapping steps.
    #[must_use]
    pub fn start(label: &str, total: Total) -> Self {
        let level = LevelFilter::current();
        if level < LevelFilter::INFO || level >= LevelFilter::DEBUG {
            return Self(None);
        }
        Self(Running::start(label, total))
    }

    /// Records the number of bytes handled so far.
    pub fn set(&self, done: u64) {
        if let Some(running) = &self.0 {
            running.step.done.store(done, Ordering::Relaxed);
        }
    }

    /// Updates the total, for a step that learns its size after it starts.
    pub fn set_total(&self, total: Total) {
        if let Some(running) = &self.0
            && let Ok(mut current) = running.step.total.lock()
        {
            *current = total;
        }
    }
}

impl Running {
    fn start(label: &str, total: Total) -> Option<Self> {
        let mut active = ACTIVE.lock().ok()?;
        let id = active.next_id;
        let step = Arc::new(Step {
            id,
            label: label.to_owned(),
            done: AtomicU64::new(0),
            total: Mutex::new(total),
        });
        let (shutdown, receiver) = mpsc::channel();
        let reporter = thread::Builder::new()
            .name("holo-progress".into())
            .spawn({
                let step = Arc::clone(&step);
                let start = Instant::now();
                move || report(&step, start, &receiver)
            })
            .ok()?;
        active.next_id = id.wrapping_add(1);
        active.steps.push(id);
        Some(Self {
            step,
            shutdown,
            reporter,
        })
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let Some(running) = self.0.take() else { return };
        let _ = running.shutdown.send(());
        let _ = running.reporter.join();
        if let Ok(mut active) = ACTIVE.lock() {
            active.finish(running.step.id, clear);
        }
    }
}

fn report(step: &Step, start: Instant, shutdown: &mpsc::Receiver<()>) {
    let terminal = io::stderr().is_terminal();
    let interval = if terminal { REDRAW } else { report_interval() };
    let mut meter = Meter::new(start, interval);
    while shutdown.recv_timeout(meter.next_sample_in(Instant::now()))
        == Err(mpsc::RecvTimeoutError::Timeout)
    {
        let done = step.done.load(Ordering::Relaxed);
        let total = step.total.lock().map_or(Total::Unknown, |total| *total);
        if let Some(text) = meter.sample(Instant::now(), done, total)
            && let Ok(active) = ACTIVE.lock()
            && let Some(text) = active.line(step.id, &step.label, text, terminal)
        {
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
        let elapsed = now.duration_since(time);
        let speed = u128::from(done.saturating_sub(bytes)) * 1_000_000_000;
        let speed = speed.checked_div(elapsed.as_nanos()).unwrap_or(0);
        Some(progress_text(
            done,
            total,
            u64::try_from(speed).unwrap_or(u64::MAX),
            elapsed,
        ))
    }
}

fn progress_text(done: u64, total: Total, speed: u64, elapsed: Duration) -> String {
    use std::fmt::Write as _;

    let mut line = crate::size(done);
    let total = total.display(done);
    if let Some((prefix, bytes)) = total {
        let _ = write!(line, " of {prefix}{}", crate::size(bytes));
    }
    let _ = write!(line, " · {}/s", crate::size(speed));
    if elapsed >= MIN_TIME_LEFT_WINDOW
        && let Some((_, bytes)) = total
        && let Some(left) = bytes.checked_sub(done)
        && speed > 0
        && left >= speed
    {
        let _ = write!(line, " · about {} left", time_left(left.div_ceil(speed)));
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
    last_draw: Option<Instant>,
}

impl Screen {
    const fn new() -> Self {
        Self {
            line: None,
            last_draw: None,
        }
    }

    fn draw(&mut self, out: &mut impl io::Write, line: String, now: Instant) -> io::Result<()> {
        if self
            .last_draw
            .is_some_and(|last| now.duration_since(last) < REDRAW)
        {
            return Ok(());
        }
        self.last_draw = Some(now);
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

fn fit_line(text: &str, columns: u16) -> String {
    let columns = if columns == 0 { 80 } else { columns };
    let masked = crate::mask_text(text);
    let line = format!("{}{masked}", Mark::Detail.prefix(false));
    // Leave the final column empty so the line cannot wrap. A byte limit
    // also leaves room for terminals that show the middle dot as wide.
    let end = line.floor_char_boundary(line.len().min(usize::from(columns).saturating_sub(1)));
    line[..end].to_owned()
}

fn draw(text: &str) {
    let stderr = io::stderr();
    let columns = rustix::termios::tcgetwinsize(&stderr).map_or(80, |size| size.ws_col);
    let line = fit_line(text, columns);
    if let Ok(mut screen) = SCREEN.lock() {
        let _ = screen.draw(&mut stderr.lock(), line, Instant::now());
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
        let masked_buf;
        let out_bytes = if let Ok(text) = std::str::from_utf8(bytes) {
            masked_buf = crate::mask_text(text);
            masked_buf.as_bytes()
        } else {
            masked_buf = crate::mask_text(&String::from_utf8_lossy(bytes));
            masked_buf.as_bytes()
        };
        if let Ok(screen) = SCREEN.lock() {
            screen.log(&mut io::stderr().lock(), out_bytes)
        } else {
            io::stderr().write_all(out_bytes)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Stderr is unbuffered, so flush is a no-op.
        Ok(())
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
                "12.4 GiB of 38.2 GiB · 480.0 MiB/s · about 0:55 left",
            ),
            (
                Total::Estimate(total),
                speed,
                "12.4 GiB of ~38.2 GiB · 480.0 MiB/s · about 0:55 left",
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
            (
                Total::Exact(done + 3721),
                1,
                "12.4 GiB of 12.4 GiB · 1 B/s · about 1:02:01 left",
            ),
        ] {
            assert_eq!(progress_text(done, total, speed, WINDOW), expected);
        }
    }

    #[test]
    fn time_left_appears_after_three_seconds_of_samples() {
        let start = Instant::now();
        let mut meter = Meter::new(start, Duration::from_secs(1));
        let total = Total::Exact(100);
        assert_eq!(
            meter
                .sample(start + Duration::from_secs(2), 20, total)
                .as_deref(),
            Some("20 B of 100 B · 10 B/s")
        );
        assert_eq!(
            meter
                .sample(start + Duration::from_secs(3), 30, total)
                .as_deref(),
            Some("30 B of 100 B · 10 B/s · about 0:07 left")
        );
    }

    #[test]
    fn time_left_rounds_up_to_a_whole_second() {
        assert_eq!(
            progress_text(81, Total::Exact(100), 10, WINDOW),
            "81 B of 100 B · 10 B/s · about 0:02 left"
        );
        assert_eq!(
            progress_text(90, Total::Exact(100), 10, WINDOW),
            "90 B of 100 B · 10 B/s · about 0:01 left"
        );
    }

    #[test]
    fn time_left_disappears_when_less_than_one_second_remains() {
        assert_eq!(
            progress_text(91, Total::Exact(100), 10, WINDOW),
            "91 B of 100 B · 10 B/s"
        );
    }

    #[test]
    fn terminal_erases_the_line_before_a_log_and_after_the_step() {
        let mut out = Vec::new();
        let mut screen = Screen::new();
        screen
            .draw(&mut out, "    10 B · 5 B/s".into(), Instant::now())
            .unwrap();
        screen.log(&mut out, b"! warning\n").unwrap();
        screen.clear(&mut out).unwrap();
        screen.log(&mut out, "✓ finished\n".as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\r\x1b[2K    10 B · 5 B/s\r\x1b[2K! warning\n\r\x1b[2K    10 B · 5 B/s\r\x1b[2K✓ finished\n"
        );
    }

    #[test]
    fn terminal_follows_the_oldest_step_and_clears_after_the_last() {
        let now = Instant::now();
        let mut active = Active::new();
        let mut screen = Screen::new();
        let mut out = Vec::new();
        active.steps.push(0);
        let line = active.line(0, "alpha", "10 B".into(), true).unwrap();
        screen.draw(&mut out, line, now).unwrap();

        active.steps.push(1);
        let now = now + REDRAW;
        assert!(active.line(1, "beta", "2 B".into(), true).is_none());
        let line = active.line(0, "alpha", "20 B".into(), true).unwrap();
        screen.draw(&mut out, line, now).unwrap();

        active.finish(0, || screen.clear(&mut out).unwrap());
        assert_eq!(out, b"\r\x1b[2K10 B\r\x1b[2Kalpha: 20 B\r\x1b[2K");
        let line = active.line(1, "beta", "3 B".into(), true).unwrap();
        screen.draw(&mut out, line, now).unwrap();
        let line = active.line(1, "beta", "4 B".into(), true).unwrap();
        screen.draw(&mut out, line, now + REDRAW).unwrap();
        active.finish(1, || screen.clear(&mut out).unwrap());
        assert_eq!(
            out,
            b"\r\x1b[2K10 B\r\x1b[2Kalpha: 20 B\r\x1b[2K\r\x1b[2K4 B\r\x1b[2K"
        );
    }

    #[test]
    fn terminal_does_not_redraw_the_label_when_the_newer_step_finishes() {
        let now = Instant::now();
        let mut active = Active::new();
        let mut screen = Screen::new();
        let mut out = Vec::new();
        active.steps.extend([0, 1]);
        let line = active.line(0, "alpha", "20 B".into(), true).unwrap();
        screen.draw(&mut out, line, now).unwrap();

        active.finish(1, || screen.clear(&mut out).unwrap());
        screen
            .log(&mut out, "✓ archived beta\n".as_bytes())
            .unwrap();
        let line = active.line(0, "alpha", "30 B".into(), true).unwrap();
        screen.draw(&mut out, line, now + REDRAW).unwrap();

        assert_eq!(
            out,
            "\r\x1b[2Kalpha: 20 B\r\x1b[2K✓ archived beta\n\r\x1b[2K30 B".as_bytes()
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

    #[test]
    fn a_journal_reports_each_running_step_with_its_label_during_overlap() {
        let start = Instant::now();
        let mut active = Active::new();
        active.steps.extend([0, 1]);
        let mut alpha = Meter::new(start, REPORT);
        let mut beta = Meter::new(start, REPORT);
        let output = crate::tests::logged(false, || {
            let now = start + REPORT;
            let first = alpha.sample(now, 600, Total::Unknown).unwrap();
            let second = beta.sample(now, 300, Total::Unknown).unwrap();
            emit(false, &active.line(0, "alpha", first, false).unwrap());
            emit(false, &active.line(1, "beta", second, false).unwrap());
            active.finish(1, || {});
            let now = now + REPORT;
            let first = alpha.sample(now, 1200, Total::Unknown).unwrap();
            emit(false, &active.line(0, "alpha", first, false).unwrap());
        });
        assert_eq!(
            output,
            "    alpha: 600 B · 20 B/s\n    beta: 300 B · 10 B/s\n    1.2 KiB · 20 B/s\n"
        );
    }

    #[test]
    fn next_sample_in_caps_wait_at_one_second_and_tracks_remaining_interval() {
        let start = Instant::now();
        let long = Meter::new(start, Duration::from_secs(30));
        assert_eq!(long.next_sample_in(start), Duration::from_secs(1));

        let short = Meter::new(start, Duration::from_millis(200));
        assert_eq!(
            short.next_sample_in(start + Duration::from_millis(50)),
            Duration::from_millis(150)
        );
    }

    #[test]
    fn fit_line_uses_default_width_and_truncates_at_utf8_boundary() {
        let wide = fit_line(&"a".repeat(90), 0);
        assert_eq!(wide.len(), 79);
        assert_eq!(fit_line("10 B · 5 B/s", 11), "    10 B ");
    }

    #[test]
    fn progress_starts_only_at_info_level() {
        let output = spawn_probe("levels").output().unwrap();
        assert!(
            output.status.success(),
            "status={:?}\nstderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn spawn_probe(mode: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "progress::tests::child_progress_probe",
            "--ignored",
            "--nocapture",
        ])
        .env("HOLO_PROGRESS_CHILD", mode)
        .env_remove("HOLO_TEST_PROGRESS_MS");
        cmd
    }

    fn run_until_marker(
        mut child: std::process::Child,
        mut reader: impl io::Read + Send + 'static,
        marker: &str,
        timeout: Duration,
    ) -> String {
        let stdin = child.stdin.take();
        let (tx, rx) = mpsc::channel();
        let reader_thread = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let _ = tx.send(buf[..n].to_vec());
            }
        });

        let mut raw = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut saw_marker = false;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(chunk) = rx.recv_timeout(left) else {
                break;
            };
            raw.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&raw).contains(marker) {
                saw_marker = true;
                break;
            }
        }
        // Closing stdin unblocks the child so it drops `Progress` and exits.
        drop(stdin);
        let status = child.wait().unwrap();
        for chunk in rx {
            raw.extend_from_slice(&chunk);
        }
        reader_thread.join().unwrap();
        let text = String::from_utf8_lossy(&raw).into_owned();
        assert!(status.success(), "child failed ({status}): {text:?}");
        assert!(saw_marker, "timed out waiting for {marker:?} in {text:?}");
        text
    }

    #[test]
    fn progress_reports_journal_updates_and_interval_env_in_child() {
        let zero = spawn_probe("interval")
            .env("HOLO_TEST_PROGRESS_MS", "0")
            .output()
            .unwrap();
        assert!(zero.status.success());
        let zero_out = String::from_utf8(zero.stdout).unwrap();
        assert!(zero_out.contains("INTERVAL=30000\n"), "{zero_out}");

        let one = spawn_probe("interval")
            .env("HOLO_TEST_PROGRESS_MS", "1")
            .output()
            .unwrap();
        assert!(one.status.success());
        let one_out = String::from_utf8(one.stdout).unwrap();
        #[cfg(debug_assertions)]
        {
            assert!(one_out.contains("INTERVAL=1\n"), "{one_out}");

            let mut child = spawn_probe("journal")
                .env("HOLO_TEST_PROGRESS_MS", "20")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let stderr_pipe = child.stderr.take().unwrap();
            let stderr = run_until_marker(
                child,
                stderr_pipe,
                "2.0 KiB of 4.0 KiB",
                Duration::from_secs(3),
            );
            assert!(stderr.contains("direct-write\n"), "{stderr}");
        }
        #[cfg(not(debug_assertions))]
        {
            assert!(one_out.contains("INTERVAL=30000\n"), "{one_out}");

            let direct = spawn_probe("write").output().unwrap();
            assert!(direct.status.success(), "{:?}", direct.status);
            let stderr = String::from_utf8(direct.stderr).unwrap();
            assert!(stderr.contains("direct-write\n"), "{stderr}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn progress_draws_and_clears_terminal_line_in_child() {
        use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};
        use rustix::termios::{Winsize, tcsetwinsize};

        let master =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
        unlockpt(&master).unwrap();
        let slave = ioctl_tiocgptpeer(
            &master,
            OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
        )
        .unwrap();
        tcsetwinsize(
            &slave,
            Winsize {
                ws_row: 24,
                ws_col: 80,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .unwrap();
        let master = std::fs::File::from(master);
        let slave = std::fs::File::from(slave);

        let child = spawn_probe("terminal")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(slave)
            .spawn()
            .unwrap();
        let text = run_until_marker(
            child,
            master,
            "\r\x1b[2K    2.0 KiB of 4.0 KiB",
            Duration::from_secs(3),
        );
        assert!(text.ends_with("\r\x1b[2K"), "{text:?}");
    }

    fn run_level_probe() {
        for (level, expected) in [
            (LevelFilter::WARN, false),
            (LevelFilter::INFO, true),
            (LevelFilter::DEBUG, false),
        ] {
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_writer(io::sink)
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                let progress = Progress::start("copy", Total::Unknown);
                assert_eq!(progress.0.is_some(), expected, "{level}");
            });
        }
    }

    #[test]
    #[ignore = "helper run in a child process by progress tests"]
    fn child_progress_probe() {
        use std::io::{Read as _, Write as _};

        match std::env::var("HOLO_PROGRESS_CHILD").as_deref() {
            Ok("levels") => run_level_probe(),
            Ok("interval") => {
                println!("INTERVAL={}", report_interval().as_millis());
            }
            Ok("write") => {
                let written = LogWriter.write(b"direct-write\n").unwrap();
                assert_eq!(written, 13);
            }
            Ok("journal") => {
                crate::init(LevelFilter::INFO);
                let progress = Progress::start("copy", Total::Unknown);
                progress.set(2048);
                progress.set_total(Total::Exact(4096));
                let _ = io::stdin().read_to_end(&mut Vec::new());
                drop(progress);
                let written = LogWriter.write(b"direct-write\n").unwrap();
                assert_eq!(written, 13);
            }
            Ok("terminal") => {
                crate::init(LevelFilter::INFO);
                let progress = Progress::start("copy", Total::Exact(4096));
                progress.set(2048);
                let _ = io::stdin().read_to_end(&mut Vec::new());
                drop(progress);
            }
            other => panic!("unexpected HOLO_PROGRESS_CHILD={other:?}"),
        }
    }
}
