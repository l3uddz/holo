use std::collections::BTreeSet;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use holo_config::{BackupLockHeld, Config, Key};
use holo_http::{Secret, agent, describe};
use holo_log::done;
use serde_json::Value;
use tracing::warn;
use ureq::Agent;

use crate::apps::App;
use crate::manifest::{self, Archive, Kind, Status};
use crate::overview::size;
use crate::{Interrupted, Skipped};

const API: &str = "https://api.pushover.net";
const API_VAR: &str = "HOLO_PUSHOVER_API";
const TIMEOUT: Duration = Duration::from_secs(10);
/// The longest message body Pushover takes, in characters.
const BODY_LIMIT: usize = 1024;

struct Notifier {
    http: Agent,
    endpoint: String,
    app: Secret,
    user: Secret,
    host: String,
}

impl Notifier {
    fn from_config(config: &Config) -> Option<Self> {
        if config.get(Key::BackupNotify) != Some("pushover") {
            return None;
        }
        let (Some((app, _)), Some((user, _))) = (
            config.variable("PUSHOVER_APP_TOKEN"),
            config.variable("PUSHOVER_USER_KEY"),
        ) else {
            warn!(
                "backup_notify is pushover, but PUSHOVER_APP_TOKEN or PUSHOVER_USER_KEY is not set; set them with holo env set"
            );
            return None;
        };
        match Self::new(
            config,
            Secret::new(app.to_owned()),
            Secret::new(user.to_owned()),
        ) {
            Ok(notifier) => Some(notifier),
            Err(err) => {
                warn!("could not send the Pushover notification: {err}");
                None
            }
        }
    }

    fn new(config: &Config, app: Secret, user: Secret) -> Result<Self> {
        let (origin, is_test) =
            holo_http::api_origin(API, API_VAR, |name| std::env::var(name).ok())?;
        let http = agent(is_test)?;
        let endpoint = format!("{origin}/1/messages.json");
        let host = manifest::host_name(config).unwrap_or_else(|_| "unknown host".to_owned());
        Ok(Self {
            http,
            endpoint,
            app,
            user,
            host,
        })
    }

    fn send(&self, title: &str, body: &str, priority: &str) -> Result<()> {
        // A response can echo credentials in its headers. Log only the
        // sanitized outcome, even when ureq's trace logging is enabled.
        tracing::dispatcher::with_default(&tracing::Dispatch::none(), || {
            self.request(title, body, priority)
        })
    }

    fn request(&self, title: &str, body: &str, priority: &str) -> Result<()> {
        let title = holo_log::mask_text(title);
        let mut response = self
            .http
            .post(&self.endpoint)
            .config()
            .timeout_global(Some(TIMEOUT))
            .build()
            .send_form([
                ("token", self.app.expose()),
                ("user", self.user.expose()),
                ("title", &cut(&title, 250)),
                ("message", &cut_markup(body, BODY_LIMIT)),
                ("priority", priority),
                ("html", "1"),
            ])
            .map_err(|err| anyhow!(describe(&err)))?;
        let status = response.status().as_u16();
        let answer = response
            .body_mut()
            .with_config()
            .limit(16 * 1024)
            .read_to_vec();
        if status != 200 {
            let detail = answer
                .ok()
                .and_then(|body| self.rejection_text(&body))
                .map_or_else(String::new, |text| format!(": {text}"));
            return Err(anyhow!("HTTP status {status}{detail}"));
        }
        let answer = answer.map_err(|err| anyhow!(describe(&err)))?;
        let answer: Value =
            serde_json::from_slice(&answer).map_err(|_| anyhow!("invalid API response"))?;
        ensure!(
            answer.get("status").and_then(Value::as_u64) == Some(1),
            "Pushover did not accept the message"
        );
        Ok(())
    }

    fn rejection_text(&self, body: &[u8]) -> Option<String> {
        let answer: Value = serde_json::from_slice(body).ok()?;
        let errors = answer["errors"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let masked = mask_response_text(
            &errors,
            &[self.app.expose(), self.user.expose(), &self.endpoint],
        );
        let text = masked.trim();
        (!text.is_empty()).then(|| cut(text, 200))
    }

    fn backup(&self, action: &str, body: &str, priority: &str) {
        let title = format!("Backup {action} on {}", self.host);
        if let Err(err) = self.send(&title, body, priority) {
            warn!("could not send the Pushover notification: {err}");
        }
    }
}

fn mask_response_text(text: &str, secrets: &[&str]) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut hidden_until = 0;
    // Look for matches even inside a redacted span so overlaps stay hidden.
    for (start, ch) in text.char_indices() {
        let length = secrets
            .iter()
            .copied()
            .filter(|secret| text[start..].starts_with(*secret))
            .map(str::len)
            .max()
            .unwrap_or_default();
        if start >= hidden_until {
            if length == 0 {
                masked.push(ch);
            } else {
                masked.push_str("***");
            }
        }
        hidden_until = hidden_until.max(start + length);
    }
    masked.replace(char::is_control, " ")
}

fn cut(text: &str, limit: usize) -> String {
    let mut tail = text.char_indices().skip(limit - 1);
    if let Some((end, _)) = tail.next()
        && tail.next().is_some()
    {
        return format!("{}…", &text[..end]);
    }
    text.to_owned()
}

/// Cuts a message, and drops a tag, entity or bold label that the cut split,
/// so Pushover can still read the HTML.
fn cut_markup(text: &str, limit: usize) -> String {
    let cut = cut(text, limit);
    let Some(kept) = cut.strip_suffix('…') else {
        return cut;
    };
    let end = [("<", ">"), ("&", ";"), ("<b>", "</b>")]
        .into_iter()
        .filter_map(|(open, close)| {
            let start = kept.rfind(open)?;
            (!kept[start..].contains(close)).then_some(start)
        })
        .min()
        .unwrap_or(kept.len());
    format!("{}…", &kept[..end])
}

pub(crate) fn send_test(config: &Config) {
    if let Some(notifier) = Notifier::from_config(config) {
        let title = format!("holo notifications work on {}", notifier.host);
        match notifier.send(&title, "The backup schedule is installed.", "0") {
            Ok(()) => done!("sent a Pushover test notification"),
            Err(err) => warn!("could not send the Pushover test notification: {err}"),
        }
    }
}

pub(crate) struct Notification {
    notifier: Notifier,
    pub summary: Summary,
}

impl Notification {
    pub(crate) fn scheduled(config: &Config) -> Option<Self> {
        let notifier = Notifier::from_config(config)?;
        let direct = crate::repo::keep_local_count(config).unwrap_or(1) == 0;
        let upload = if config.get(Key::BackupRemote).is_some() {
            Upload::NotStarted
        } else {
            Upload::NoRemote
        };
        Some(Self {
            notifier,
            summary: Summary {
                since: Instant::now(),
                name: String::new(),
                apps: Vec::new(),
                failures: Vec::new(),
                bytes: 0,
                total_bytes: 0,
                published: false,
                direct,
                upload,
                older_pending: 0,
                removed_local: 0,
                removed_remote: 0,
                verify: Vec::new(),
                verify_interrupted: false,
                free: None,
            },
        })
    }

    pub(crate) fn start(&mut self, name: &str, apps: &[App]) {
        name.clone_into(&mut self.summary.name);
        let names = apps
            .iter()
            .map(|app| escape(&app.name))
            .collect::<Vec<_>>()
            .join(", ");
        let count = apps.len();
        let apps = if names.is_empty() {
            count.to_string()
        } else {
            format!("{count}: {names}")
        };
        let body = [label("Run", &run_time(name)), label("Apps", &apps)].join("\n");
        self.notifier.backup("started", &body, "0");
    }

    pub(crate) fn finish(&self, outcome: &Result<ExitCode>) {
        let (action, body) = self.summary.message(outcome);
        let priority = if action == "finished" { "0" } else { "1" };
        self.notifier.backup(action, &body, priority);
    }
}

/// Repository scope for one scheduled verification result in Pushover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerifyScope {
    Local,
    Remote,
}

impl VerifyScope {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VerifyOutcome {
    scope: VerifyScope,
    passed: bool,
    mode: String,
}

pub(crate) struct Summary {
    since: Instant,
    name: String,
    apps: Vec<(String, u64, u64)>,
    failures: Vec<String>,
    bytes: u64,
    total_bytes: u64,
    published: bool,
    direct: bool,
    upload: Upload,
    older_pending: usize,
    pub removed_local: usize,
    pub removed_remote: usize,
    verify: Vec<VerifyOutcome>,
    pub verify_interrupted: bool,
    pub free: Option<u64>,
}

#[derive(PartialEq, Eq)]
enum Upload {
    NoRemote,
    NotStarted,
    Pending,
    Uploaded,
    Direct,
}

impl Upload {
    fn description(&self) -> &'static str {
        match self {
            Self::NoRemote => "not set",
            Self::NotStarted => "not uploaded",
            Self::Pending => "upload failed",
            Self::Uploaded => "uploaded",
            Self::Direct => "direct",
        }
    }
}

impl Summary {
    pub(crate) fn record_archives(&mut self, archives: &[Archive]) {
        for archive in archives {
            self.bytes = self.bytes.saturating_add(archive.size);
            self.total_bytes = self.total_bytes.saturating_add(archive.bytes_read);
            match (archive.status, archive.kind) {
                (Status::Complete, Kind::App) => {
                    self.apps
                        .push((archive.name.clone(), archive.size, archive.bytes_read));
                }
                (Status::Failed, Kind::App) => {
                    let stage = archive.failure_stage.unwrap_or("backup");
                    self.failures.push(format!("{} ({stage})", archive.name));
                }
                _ => {}
            }
        }
    }

    pub(crate) fn published(&mut self) {
        self.published = true;
        if self.upload == Upload::NotStarted {
            self.upload = if self.direct {
                Upload::Direct
            } else {
                Upload::Pending
            };
        }
    }

    pub(crate) fn record_local_removal(&mut self, _name: &str) {
        self.removed_local += 1;
    }

    pub(crate) fn record_remote_sync(
        &mut self,
        uploaded_times: &BTreeSet<String>,
        planned_uploads: &[String],
    ) {
        if uploaded_times.contains(&self.name) {
            self.upload = Upload::Uploaded;
        }
        self.older_pending = planned_uploads
            .iter()
            .filter(|run| {
                run.as_str() < self.name.as_str() && !uploaded_times.contains(run.as_str())
            })
            .count();
    }

    pub(crate) fn record_verify(
        &mut self,
        scope: VerifyScope,
        passed: bool,
        mode: impl Into<String>,
    ) {
        self.verify.push(VerifyOutcome {
            scope,
            passed,
            mode: mode.into(),
        });
    }

    #[cfg(test)]
    pub(crate) fn for_test(name: &str) -> Self {
        Self {
            since: Instant::now(),
            name: name.to_owned(),
            apps: Vec::new(),
            failures: Vec::new(),
            bytes: 0,
            total_bytes: 0,
            published: true,
            direct: false,
            upload: Upload::Pending,
            older_pending: 0,
            removed_local: 0,
            removed_remote: 0,
            verify: Vec::new(),
            verify_interrupted: false,
            free: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn sync_state_for_test(&self) -> (&'static str, usize) {
        (self.upload.description(), self.older_pending)
    }

    #[cfg(test)]
    pub(crate) fn verify_outcomes_for_test(&self) -> Vec<(VerifyScope, bool, &str)> {
        self.verify
            .iter()
            .map(|v| (v.scope, v.passed, v.mode.as_str()))
            .collect()
    }

    fn message(&self, outcome: &Result<ExitCode>) -> (&'static str, String) {
        if let Err(err) = outcome {
            if let Some(skip) = err.downcast_ref::<Skipped>() {
                return ("skipped", escape(&skip.to_string()));
            }
            if err.is::<Interrupted>() {
                return ("interrupted", self.interrupted());
            }
            if self.name.is_empty() {
                let reason = if err.is::<BackupLockHeld>() {
                    "another backup command holds the lock"
                } else {
                    "planning failed"
                };
                return ("failed", reason.to_owned());
            }
        }
        let action = if matches!(outcome, Ok(code) if *code == ExitCode::SUCCESS) {
            "finished"
        } else {
            "failed"
        };
        (
            action,
            self.body(Some(self.upload.description()), BODY_LIMIT),
        )
    }

    fn interrupted(&self) -> String {
        let (status, upload) = if !self.published {
            ("the run was not saved", Some(self.upload.description()))
        } else if self.upload == Upload::Pending {
            ("the run was saved; the upload was interrupted", None)
        } else if self.verify_interrupted {
            (
                "the run was saved; verification was interrupted",
                Some(self.upload.description()),
            )
        } else {
            ("the run was saved", Some(self.upload.description()))
        };
        if self.name.is_empty() {
            status.to_owned()
        } else {
            let limit = BODY_LIMIT.saturating_sub(chars(status) + 1);
            format!("{status}\n{}", self.body(upload, limit))
        }
    }

    /// The lines of a summary in at most `limit` characters. Every labelled
    /// line stays; the app rows and the failure list shrink to fit.
    fn body(&self, upload: Option<&str>, limit: usize) -> String {
        let took = duration(self.since.elapsed().as_secs());
        let head = [
            label("Run", &format!("{}, took {took}", run_time(&self.name))),
            label(
                "Apps",
                &format!(
                    "{}, added {}, {} total",
                    self.apps.len(),
                    size(self.bytes),
                    size(self.total_bytes)
                ),
            ),
        ];
        let tail = [
            self.remote(upload).map(|remote| label("Remote", &remote)),
            self.cleanup().map(|cleanup| label("Cleanup", &cleanup)),
            self.verify_line().map(|verify| label("Verify", &verify)),
            self.free
                .map(|free| label("Free in backup_dir", &size(free))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let fixed = head.iter().chain(&tail).map(|line| chars(line) + 1).sum();
        let mut room = limit.saturating_sub(fixed);
        let rows = self.app_rows();
        let reserve = if rows.is_empty() {
            0
        } else {
            chars(&more_apps(rows.len())) + 1
        };
        let failed = self.failed_line(room.saturating_sub(reserve));
        room = room.saturating_sub(failed.as_ref().map_or(0, |line| chars(line) + 1));
        let mut lines = head.to_vec();
        if !rows.is_empty() {
            lines.push(fit(&rows, "\n", room.saturating_sub(1), more_apps));
        }
        lines.extend(failed);
        lines.extend(tail);
        lines.join("\n")
    }

    /// One row per app, largest total size first.
    fn app_rows(&self) -> Vec<String> {
        let mut apps = self.apps.iter().collect::<Vec<_>>();
        apps.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        apps.iter()
            .map(|(name, added, total)| {
                format!(
                    "• {} (added {}, {} total)",
                    escape(name),
                    size(*added),
                    size(*total)
                )
            })
            .collect()
    }

    fn failed_line(&self, room: usize) -> Option<String> {
        if self.failures.is_empty() {
            return None;
        }
        let failures = self.failures.iter().map(|f| escape(f)).collect::<Vec<_>>();
        let prefix = chars(&label("Failed", ""));
        let text = fit(&failures, ", ", room.saturating_sub(prefix), |rest| {
            format!("… {rest} more")
        });
        Some(label("Failed", &text))
    }

    fn remote(&self, upload: Option<&str>) -> Option<String> {
        let older = (self.older_pending > 0).then(|| {
            let runs = if self.older_pending == 1 {
                "run is"
            } else {
                "runs are"
            };
            format!("{} older {runs} not on the remote yet", self.older_pending)
        });
        match (upload, older) {
            (Some(upload), Some(older)) => Some(format!("{upload}; {older}")),
            (upload, older) => upload.map(str::to_owned).or(older),
        }
    }

    fn cleanup(&self) -> Option<String> {
        let local = self.local_cleanup();
        let remote = (self.removed_remote > 0).then(|| {
            format!(
                "{} remote {}",
                self.removed_remote,
                runs(self.removed_remote)
            )
        });
        let parts: Vec<_> = [local, remote].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| format!("removed {}", parts.join(" and ")))
    }

    fn local_cleanup(&self) -> Option<String> {
        (self.removed_local > 0)
            .then(|| format!("{} local {}", self.removed_local, runs(self.removed_local)))
    }

    fn verify_line(&self) -> Option<String> {
        if self.verify.is_empty() {
            return None;
        }
        let single_repo = self.direct || self.upload == Upload::NoRemote;
        if single_repo && let [only] = self.verify.as_slice() {
            let status = if only.passed { "passed" } else { "failed" };
            return Some(format!("{status} ({})", format_verify_mode(&only.mode)));
        }
        if let [first, second] = self.verify.as_slice()
            && first.passed
            && second.passed
            && first.mode == second.mode
            && first.scope != second.scope
        {
            return Some(format!(
                "local and remote passed ({})",
                format_verify_mode(&first.mode)
            ));
        }
        let parts: Vec<String> = self
            .verify
            .iter()
            .map(|entry| {
                let status = if entry.passed { "passed" } else { "failed" };
                format!(
                    "{} {status} ({})",
                    entry.scope.as_str(),
                    format_verify_mode(&entry.mode)
                )
            })
            .collect();
        Some(parts.join("; "))
    }
}

const MAX_VERIFY_MODE_CHARS: usize = 32;

/// Bounds a verification mode label before Pushover HTML assembly so an
/// arbitrarily long fractional percentage cannot push later repository statuses
/// or `Free in backup_dir` past `BODY_LIMIT`.
fn format_verify_mode(mode: &str) -> String {
    let masked = holo_log::mask_text(mode);
    let bounded = if chars(&masked) <= MAX_VERIFY_MODE_CHARS {
        masked
    } else {
        let prefix: String = masked.chars().take(MAX_VERIFY_MODE_CHARS - 1).collect();
        format!("{prefix}…")
    };
    escape_html(&bounded)
}

/// Joins whole items that fit in `room` characters, and names the rest
/// with `more` when they do not all fit.
fn fit(items: &[String], separator: &str, room: usize, more: impl Fn(usize) -> String) -> String {
    let all = items.join(separator);
    if chars(&all) <= room {
        return all;
    }
    let step = chars(separator);
    let marker = chars(&more(items.len()));
    let mut used = 0;
    let kept = items
        .iter()
        .take_while(|item| {
            used += chars(item) + step;
            used + marker <= room
        })
        .count();
    let mut shown = items[..kept].to_vec();
    shown.push(more(items.len() - kept));
    shown.join(separator)
}

fn more_apps(rest: usize) -> String {
    let noun = if rest == 1 { "app" } else { "apps" };
    format!("• … {rest} more {noun}")
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// One line of a message, with its label in bold for Pushover's HTML mode.
fn label(name: &str, value: &str) -> String {
    format!("<b>{name}</b> {value}")
}

/// Masks registered secrets and escapes text for Pushover's HTML mode so
/// secrets containing `&`, `<`, or `>` are redacted before HTML encoding.
fn escape(text: &str) -> String {
    escape_html(&holo_log::mask_text(text))
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The time of a run from its name, such as `2026-12-03 06:00 UTC`.
fn run_time(name: &str) -> String {
    if !manifest::is_timestamp(name.as_bytes()) {
        return escape(name);
    }
    format!(
        "{}-{}-{} {}:{} UTC",
        &name[..4],
        &name[4..6],
        &name[6..8],
        &name[9..11],
        &name[11..13]
    )
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

fn runs(count: usize) -> &'static str {
    if count == 1 { "run" } else { "runs" }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    const APP: &str = "fake-app-token";
    const USER: &str = "token-fake-user";

    fn summary() -> Summary {
        Summary {
            since: Instant::now(),
            name: "20261203T060045Z".to_owned(),
            apps: vec![
                ("dockflare".to_owned(), 0, 3 << 10),
                ("a&b".to_owned(), 12 << 20, 77 << 20),
            ],
            failures: Vec::new(),
            bytes: 12 << 20,
            total_bytes: (77 << 20) + (3 << 10),
            published: true,
            direct: false,
            upload: Upload::Uploaded,
            older_pending: 0,
            removed_local: 1,
            removed_remote: 0,
            verify: Vec::new(),
            verify_interrupted: false,
            free: Some(59 << 30),
        }
    }

    #[test]
    fn writes_one_labelled_line_per_fact_and_leaves_out_zero_counts() {
        let (action, body) = summary().message(&Ok(ExitCode::SUCCESS));
        assert_eq!(action, "finished");
        assert_eq!(
            body,
            "<b>Run</b> 2026-12-03 06:00 UTC, took 0s\n\
             <b>Apps</b> 2, added 12.0 MiB, 77.0 MiB total\n\
             • a&amp;b (added 12.0 MiB, 77.0 MiB total)\n\
             • dockflare (added 0 B, 3.0 KiB total)\n\
             <b>Remote</b> uploaded\n\
             <b>Cleanup</b> removed 1 local run\n\
             <b>Free in backup_dir</b> 59.0 GiB"
        );
    }

    #[test]
    fn joins_older_uploads_to_the_remote_line_and_drops_an_empty_cleanup() {
        let mut summary = summary();
        summary.older_pending = 2;
        summary.removed_local = 0;
        summary.free = None;
        let (_, body) = summary.message(&Ok(ExitCode::SUCCESS));
        assert!(
            body.ends_with("\n<b>Remote</b> uploaded; 2 older runs are not on the remote yet"),
            "{body}"
        );
        assert!(!body.contains("Cleanup"), "{body}");
    }

    #[test]
    fn formats_direct_remote_summary_without_local_free_space() {
        let mut summary = summary();
        summary.direct = true;
        summary.upload = Upload::NotStarted;
        summary.removed_local = 0;
        summary.removed_remote = 1;
        summary.free = None;
        summary.published();
        let (action, body) = summary.message(&Ok(ExitCode::SUCCESS));
        assert_eq!(action, "finished");
        assert!(body.contains("\n<b>Remote</b> direct\n"), "{body}");
        assert!(
            body.contains("\n<b>Cleanup</b> removed 1 remote run"),
            "{body}"
        );
        assert!(!body.contains("Free in backup_dir"), "{body}");
    }

    fn long_summary(apps: u64, failures: usize) -> Summary {
        let mut summary = summary();
        summary.apps = (1..=apps)
            .map(|n| (format!("application-{n:02}"), n << 10, n << 20))
            .collect();
        summary.failures = (0..failures).map(|n| format!("plex{n} (backup)")).collect();
        summary.older_pending = 2;
        summary
    }

    fn assert_fits(body: &str, limit: usize) {
        assert!(chars(body) <= limit, "{} characters", chars(body));
        assert_eq!(cut_markup(body, BODY_LIMIT), body);
        for line in [
            "\n<b>Remote</b> uploaded; 2 older runs are not on the remote yet",
            "\n<b>Cleanup</b> removed 1 local run",
            "\n<b>Free in backup_dir</b> 59.0 GiB",
        ] {
            assert!(body.contains(line), "{line}: {body}");
        }
    }

    #[test]
    fn keeps_every_labelled_line_and_the_largest_apps_in_a_long_summary() {
        let (_, body) = long_summary(60, 1).message(&Err(anyhow!("app failed")));
        assert_fits(&body, BODY_LIMIT);
        assert!(body.contains("\n<b>Failed</b> plex0 (backup)\n"), "{body}");
        let rows = body
            .lines()
            .filter_map(|line| line.strip_prefix("• application-"))
            .map(|row| row.split_once(' ').unwrap().0.parse::<u64>().unwrap())
            .collect::<Vec<_>>();
        let more = body
            .lines()
            .find_map(|line| line.strip_prefix("• … "))
            .and_then(|line| line.strip_suffix(" more apps"))
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert_eq!(
            rows,
            (60 - rows.len() as u64 + 1..=60).rev().collect::<Vec<_>>()
        );
        assert_eq!(rows.len() as u64 + more, 60);
    }

    #[test]
    fn ends_a_long_failure_list_with_a_count() {
        let (_, body) = long_summary(3, 200).message(&Err(anyhow!("apps failed")));
        assert_fits(&body, BODY_LIMIT);
        let failed = body
            .lines()
            .find(|line| line.starts_with("<b>Failed</b> "))
            .unwrap();
        assert!(failed.ends_with(" more"), "{failed}");
        assert!(failed.contains(", … "), "{failed}");
    }

    #[test]
    fn fits_an_interrupted_summary_with_its_status_line() {
        let mut summary = long_summary(60, 1);
        summary.published = false;
        let body = summary.interrupted();
        assert!(
            body.starts_with("the run was not saved\n<b>Run</b> "),
            "{body}"
        );
        assert_fits(&body, BODY_LIMIT);
    }

    #[test]
    fn shows_durations_and_run_times_for_people() {
        for (seconds, text) in [(21, "21s"), (65, "1m 05s"), (3_725, "1h 02m")] {
            assert_eq!(duration(seconds), text);
        }
        assert_eq!(run_time("20261203T060045Z"), "2026-12-03 06:00 UTC");
        assert_eq!(run_time("<odd>"), "&lt;odd&gt;");
    }

    proptest::proptest! {
        #[test]
        fn proptest_truncated_notifications_keep_the_longest_complete_html_prefix(
            tokens in proptest::collection::vec(
                proptest::sample::select(&["a", "é", "🚀", "&amp;", "&lt;", "&gt;", "<b>Run</b>"]),
                1..40,
            ),
            limit in 1usize..80,
        ) {
            let message = tokens.concat();
            let result = cut_markup(&message, limit);
            if message.chars().count() <= limit {
                assert_eq!(result, message);
            } else {
                let kept = result.strip_suffix('…').unwrap();
                assert!(result.chars().count() <= limit);
                let mut prefix = String::new();
                for token in tokens {
                    if prefix == kept {
                        assert!(prefix.chars().count() + token.chars().count() >= limit);
                        break;
                    }
                    prefix.push_str(token);
                }
                assert_eq!(kept, prefix);
            }
        }
    }

    #[test]
    fn cuts_a_message_without_leaving_a_split_tag_entity_or_label() {
        for (text, limit, cut) in [
            ("ab<b>Run</b> x", 5, "ab…"),
            ("abcd<b>Run</b> x", 9, "abcd…"),
            ("abc&amp;d e f g", 6, "abc…"),
            ("<b>A</b> bc<b>Remote</b> uploaded", 13, "<b>A</b> bc…"),
        ] {
            assert_eq!(cut_markup(text, limit), cut, "{text}");
        }
        assert_eq!(cut_markup("<b>A</b> b", 1024), "<b>A</b> b");
    }

    #[test]
    fn reports_only_readable_pushover_errors_and_masks_credentials() {
        let echoed = serde_json::json!({
            "errors": [format!("invalid {APP}"), 42, format!("invalid {USER}"), "fake-app-token-fake-user"]
        });
        for (body, expected) in [
            (
                r#"{"errors":["application token is invalid"]}"#.to_owned(),
                "HTTP status 400: application token is invalid",
            ),
            (
                echoed.to_string(),
                "HTTP status 400: invalid ***; invalid ***; ***",
            ),
            ("bad response".to_owned(), "HTTP status 400"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let notifier = Notifier {
                http: agent(true).unwrap(),
                endpoint: format!("http://{}/1/messages.json", listener.local_addr().unwrap()),
                app: Secret::new(APP.to_owned()),
                user: Secret::new(USER.to_owned()),
                host: "example".to_owned(),
            };
            let server = thread::spawn(move || reject(&listener, &body));
            let err = notifier
                .send("test title", "test message", "0")
                .unwrap_err();
            assert_eq!(err.to_string(), expected);
            server.join().unwrap();
        }
    }

    #[test]
    fn masks_secrets_with_html_special_chars_before_escaping() {
        let secret = "sec&<tok>99";
        let _guard = holo_log::mask_secrets([secret.to_owned()]);
        let mut s = summary();
        s.apps = vec![(format!("ok-{secret}"), 10, 20)];
        s.failures = vec![format!("bad-{secret} (backup)")];
        let body = s.body(Some("uploaded"), BODY_LIMIT);
        assert!(!body.contains(secret), "{body}");
        assert!(!body.contains("sec&amp;"), "{body}");
        assert!(!body.contains("tok&gt;"), "{body}");
        assert!(body.contains("ok-********"), "{body}");
        assert!(body.contains("bad-******** (backup)"), "{body}");
    }

    #[test]
    fn formats_verify_line_across_modes_and_dual_repo_outcomes() {
        for mode in [
            "slice 1/20",
            "structure only",
            "all data",
            "5% data",
            "500M data",
        ] {
            let mut s = summary();
            s.direct = true;
            s.upload = Upload::Direct;
            s.free = None;
            s.record_verify(VerifyScope::Remote, true, mode);
            let (action, body) = s.message(&Ok(ExitCode::SUCCESS));
            assert_eq!(action, "finished");
            assert!(
                body.contains(&format!("\n<b>Verify</b> passed ({mode})")),
                "{body}"
            );
        }

        let mut both_ok = summary();
        both_ok.record_verify(VerifyScope::Local, true, "slice 2/20");
        both_ok.record_verify(VerifyScope::Remote, true, "slice 2/20");
        let (_, both_body) = both_ok.message(&Ok(ExitCode::SUCCESS));
        assert!(
            both_body.contains("\n<b>Verify</b> local and remote passed (slice 2/20)\n"),
            "{both_body}"
        );

        let mut mixed = summary();
        mixed.record_verify(VerifyScope::Local, true, "slice 2/20");
        mixed.record_verify(VerifyScope::Remote, false, "slice 2/20");
        let (action, mixed_body) = mixed.message(&Ok(ExitCode::FAILURE));
        assert_eq!(action, "failed");
        assert!(
            mixed_body.contains(
                "\n<b>Verify</b> local passed (slice 2/20); remote failed (slice 2/20)\n"
            ),
            "{mixed_body}"
        );
    }

    #[test]
    fn keeps_verify_line_on_interruption_and_sixty_app_truncation() {
        let mut intr = summary();
        intr.record_verify(VerifyScope::Local, true, "slice 2/20");
        intr.verify_interrupted = true;
        let intr_body = intr.interrupted();
        assert!(
            intr_body.starts_with("the run was saved; verification was interrupted\n"),
            "{intr_body}"
        );
        assert!(
            intr_body.contains("\n<b>Verify</b> local passed (slice 2/20)\n"),
            "{intr_body}"
        );

        let mut long_ok = long_summary(60, 0);
        long_ok.direct = true;
        long_ok.upload = Upload::Direct;
        long_ok.removed_local = 0;
        long_ok.removed_remote = 1;
        long_ok.free = None;
        long_ok.record_verify(VerifyScope::Remote, true, "slice 1/20");
        let (action, long_body) = long_ok.message(&Ok(ExitCode::SUCCESS));
        assert_eq!(action, "finished");
        assert!(
            chars(&long_body) <= BODY_LIMIT,
            "{} chars",
            chars(&long_body)
        );
        assert!(
            long_body.contains("\n<b>Cleanup</b> removed 1 remote run\n"),
            "{long_body}"
        );
        assert!(
            long_body.contains("\n<b>Verify</b> passed (slice 1/20)"),
            "{long_body}"
        );
        assert!(long_body.contains("• … "), "{long_body}");
    }

    #[test]
    fn bounds_long_verify_mode_labels_across_all_branches() {
        let huge_mode = format!("5.{}% data", "0".repeat(900));

        let mut single = summary();
        single.direct = true;
        single.upload = Upload::Direct;
        single.record_verify(VerifyScope::Remote, true, huge_mode.clone());
        let (_, single_body) = single.message(&Ok(ExitCode::SUCCESS));
        assert!(chars(&single_body) <= BODY_LIMIT);
        assert!(
            single_body.contains("<b>Verify</b> passed (5.000")
                && single_body.contains("…)\n<b>Free in backup_dir</b> "),
            "{single_body}"
        );

        let mut both_ok = summary();
        both_ok.record_verify(VerifyScope::Local, true, huge_mode.clone());
        both_ok.record_verify(VerifyScope::Remote, true, huge_mode.clone());
        let (_, both_body) = both_ok.message(&Ok(ExitCode::SUCCESS));
        assert!(chars(&both_body) <= BODY_LIMIT);
        assert!(
            both_body.contains("<b>Verify</b> local and remote passed (5.000")
                && both_body.contains("…)\n<b>Free in backup_dir</b> "),
            "{both_body}"
        );

        let mut mixed = summary();
        mixed.record_verify(VerifyScope::Local, true, huge_mode.clone());
        mixed.record_verify(VerifyScope::Remote, false, huge_mode);
        let (action, mixed_body) = mixed.message(&Ok(ExitCode::from(1)));
        assert_eq!(action, "failed");
        assert!(chars(&mixed_body) <= BODY_LIMIT);
        assert!(
            mixed_body.contains("<b>Verify</b> local passed (5.000")
                && mixed_body.contains("…); remote failed (5.000")
                && mixed_body.contains("\n<b>Free in backup_dir</b> "),
            "{mixed_body}"
        );
    }

    fn reject(listener: &TcpListener, body: &str) {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        for line in reader.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        std::io::copy(&mut reader.by_ref().take(length), &mut std::io::sink()).unwrap();
        write!(
            reader.into_inner(),
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    #[cfg(debug_assertions)]
    fn accept_tcp_bounded(
        listener: &TcpListener,
        stop: &std::sync::atomic::AtomicBool,
        deadline: Instant,
    ) -> Option<std::net::TcpStream> {
        use std::sync::atomic::Ordering;

        loop {
            match listener.accept() {
                Ok((stream, _)) => return Some(stream),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    }

    #[cfg(debug_assertions)]
    fn accept_and_reply(
        listener: &TcpListener,
        stop: &std::sync::atomic::AtomicBool,
        deadline: Instant,
        status: &str,
        body: &str,
    ) -> Option<String> {
        let stream = accept_tcp_bounded(listener, stop, deadline)?;
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut length = 0u64;
        for line in reader.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut req_body = Vec::new();
        reader
            .by_ref()
            .take(length)
            .read_to_end(&mut req_body)
            .unwrap();
        write!(
            reader.into_inner(),
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        Some(String::from_utf8(req_body).unwrap())
    }

    #[test]
    fn summary_recorders_track_archives_removals_and_remote_sync() {
        let mut s = summary();
        s.apps.clear();
        s.failures.clear();
        s.bytes = 0;
        s.total_bytes = 0;
        s.removed_local = 0;
        s.upload = Upload::Pending;

        let mut ok_app = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        ok_app.size = 100;
        ok_app.bytes_read = 200;
        let mut bad_app = Archive::new(Kind::App, "radarr".into(), Some("media".into()), "live");
        bad_app.status = Status::Failed;
        bad_app.failure_stage = Some("snapshot");
        let cfg_arch = Archive::new(Kind::Config, "holo".into(), None, "live");
        s.record_archives(&[ok_app, bad_app, cfg_arch]);
        assert_eq!(s.apps, vec![("plex".to_owned(), 100, 200)]);
        assert_eq!(s.failures, vec!["radarr (snapshot)".to_owned()]);
        assert_eq!((s.bytes, s.total_bytes), (100, 200));

        s.record_local_removal("old1");
        s.record_local_removal("old2");
        assert_eq!(s.removed_local, 2);

        let uploaded =
            BTreeSet::from(["20261203T060045Z".to_owned(), "20261201T060045Z".to_owned()]);
        let planned = vec![
            "20261201T060045Z".to_owned(),
            "20261202T060045Z".to_owned(),
            "20261203T060045Z".to_owned(),
            "20261204T060045Z".to_owned(),
        ];
        s.record_remote_sync(&uploaded, &planned);
        assert!(s.upload == Upload::Uploaded);
        assert_eq!(s.older_pending, 1);

        // Current run itself must not be counted as an older pending run when not uploaded.
        s.upload = Upload::Pending;
        s.older_pending = 99;
        let only_oldest = BTreeSet::from(["20261201T060045Z".to_owned()]);
        s.record_remote_sync(&only_oldest, &planned);
        assert!(s.upload == Upload::Pending);
        assert_eq!(s.older_pending, 1);
    }

    #[test]
    fn cut_format_verify_mode_and_fit_enforce_exact_boundaries() {
        assert_eq!(cut("abcdef", 5), "abcd…");
        assert_eq!(cut("abcde", 5), "abcde");
        let exact_32 = "x".repeat(MAX_VERIFY_MODE_CHARS);
        assert_eq!(format_verify_mode(&exact_32), exact_32);
        let over_32 = "x".repeat(MAX_VERIFY_MODE_CHARS + 1);
        assert_eq!(
            format_verify_mode(&over_32),
            format!("{}…", "x".repeat(MAX_VERIFY_MODE_CHARS - 1))
        );

        let items = vec!["aa".to_owned(), "bb".to_owned(), "cc".to_owned()];
        assert_eq!(fit(&items, ", ", 10, |n| format!("+{n}")), "aa, bb, cc");
        assert_eq!(fit(&items, ", ", 8, |n| format!("+{n}")), "aa, +2");
        let three = vec!["aaa".to_owned(), "bbb".to_owned(), "ccc".to_owned()];
        assert_eq!(fit(&three, "\n", 7, |n| format!("+{n}")), "aaa\n+2");
    }

    #[test]
    fn summary_body_and_interrupted_stay_within_exact_body_limit() {
        let mut s = long_summary(40, 25);
        s.published = false;
        let intr = s.interrupted();
        assert!(chars(&intr) <= BODY_LIMIT, "{} chars", chars(&intr));

        // Exact-limit body check for fixed-line and failed-line newline accounting.
        let mut exact = summary();
        exact.apps = vec![
            ("alpha-app".into(), 1024, 4096),
            ("beta-app".into(), 1024, 2048),
        ];
        exact.failures = vec!["fail-one".into()];
        let full = exact.body(Some("uploaded"), BODY_LIMIT);
        let limit = chars(&full);
        let trimmed = exact.body(Some("uploaded"), limit);
        assert!(
            chars(&trimmed) <= limit && trimmed.contains("• … 1 more app"),
            "expected truncation at exact limit {limit} ({} chars):\n{trimmed}",
            chars(&trimmed)
        );

        // Exact-limit reserve check for `more_apps` newline accounting before failed_line.
        let mut res_sum = summary();
        res_sum.apps = (1..=3)
            .map(|i| (format!("very-long-app-name-{i}-{}", "x".repeat(60)), 10, 20))
            .collect();
        res_sum.failures = vec!["f-one".into(), "f-two".into()];
        let full_fail_line = format!(
            "<b>Failed</b> {}, {}",
            res_sum.failures[0], res_sum.failures[1]
        );
        let min_with_both_fails = {
            let mut probe = summary();
            probe.apps.clear();
            probe.failures.clone_from(&res_sum.failures);
            let base = chars(&probe.body(Some("uploaded"), BODY_LIMIT));
            let reserve_line = chars(&more_apps(res_sum.apps.len())) + 1;
            base + reserve_line
        };
        let fail_limit = min_with_both_fails - 1;
        let fail_trimmed = res_sum.body(Some("uploaded"), fail_limit);
        assert!(
            chars(&fail_trimmed) <= fail_limit && !fail_trimmed.contains(&full_fail_line),
            "reserve undercounted ({} > {fail_limit}):\n{fail_trimmed}",
            chars(&fail_trimmed)
        );

        // Exact BODY_LIMIT boundary for interrupted() status + '\n' accounting.
        let mut intr_exact = summary();
        intr_exact.published = false;
        intr_exact.failures.clear();
        intr_exact.apps = vec![("a".into(), 1024, 4096), ("beta".into(), 1024, 2048)];
        let base_len = chars(&intr_exact.interrupted());
        let pad_len = BODY_LIMIT - base_len;
        intr_exact.apps[0].0 = "a".repeat(1 + pad_len);
        let intr_bounded = intr_exact.interrupted();
        assert!(
            chars(&intr_bounded) <= BODY_LIMIT && intr_bounded.contains("• … 1 more app"),
            "interrupted did not reserve status newline ({} chars):\n{intr_bounded}",
            chars(&intr_bounded)
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn notifier_and_notification_send_over_http_and_respect_config() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        const PROBE_ENV: &str = "HOLO_TEST_NOTIFY_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let dir = crate::test_support::clean_tempdir();
            run_notify_probe(&dir.path().canonicalize().unwrap());
            return;
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = thread::spawn(move || serve_notify_requests(&listener, &server_stop));
        let stop_guard = crate::test_support::StopOnDrop(stop);

        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "notify::tests::notifier_and_notification_send_over_http_and_respect_config",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(API_VAR, format!("http://{addr}"))
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        drop(stop_guard);
        let bodies = server.join().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(bodies.len(), 5, "expected 5 HTTP requests, got {bodies:?}");
        for (idx, needles) in [
            (0, vec!["Backup+started", "priority=0"]),
            (1, vec!["Backup+finished", "priority=0"]),
            (2, vec!["Backup+failed", "priority=1"]),
            (3, vec!["holo+notifications+work"]),
        ] {
            for needle in needles {
                assert!(bodies[idx].contains(needle), "{}", bodies[idx]);
            }
        }
    }

    #[cfg(debug_assertions)]
    fn serve_notify_requests(
        listener: &TcpListener,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut bodies = Vec::new();
        for _ in 0..4 {
            let Some(req) = accept_and_reply(listener, stop, deadline, "200 OK", r#"{"status":1}"#)
            else {
                return bodies;
            };
            bodies.push(req);
        }
        let big_json = format!(r#"{{"status":1,"pad":"{}"}}"#, "p".repeat(2048));
        if let Some(req) = accept_and_reply(listener, stop, deadline, "200 OK", &big_json) {
            bodies.push(req);
        }
        bodies
    }

    #[cfg(debug_assertions)]
    fn run_notify_probe(root: &std::path::Path) {
        let off_cfg = Config::load_from(root.join("off.toml"), |_| None).unwrap();
        assert!(Notifier::from_config(&off_cfg).is_none());
        assert!(Notification::scheduled(&off_cfg).is_none());

        std::fs::write(
            root.join("env.toml"),
            format!("PUSHOVER_APP_TOKEN = \"{APP}\"\nPUSHOVER_USER_KEY = \"{USER}\"\n"),
        )
        .unwrap();
        let cfg_on = Config::load_from(root.join("config.toml"), |name| match name {
            "HOLO_BACKUP_NOTIFY" => Some("pushover".to_owned()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("0".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("box".to_owned()),
            _ => None,
        })
        .unwrap();
        let mut notif = Notification::scheduled(&cfg_on).unwrap();
        assert!(notif.summary.direct);
        notif.start("20261203T060045Z", &[]);
        notif.finish(&Ok(ExitCode::SUCCESS));
        notif.finish(&Ok(ExitCode::FAILURE));
        send_test(&cfg_on);

        let notifier = Notifier::from_config(&cfg_on).unwrap();
        notifier.send("big", "body", "0").unwrap();
    }
}
