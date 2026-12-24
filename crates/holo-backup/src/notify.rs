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
        let mut response = self
            .http
            .post(&self.endpoint)
            .config()
            .timeout_global(Some(TIMEOUT))
            .build()
            .send_form([
                ("token", self.app.expose()),
                ("user", self.user.expose()),
                ("title", &cut(title, 250)),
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
                published: false,
                upload,
                older_pending: 0,
                removed_local: 0,
                removed_current_local: false,
                removed_remote: 0,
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

pub(crate) struct Summary {
    since: Instant,
    name: String,
    apps: Vec<(String, u64)>,
    failures: Vec<String>,
    bytes: u64,
    published: bool,
    upload: Upload,
    older_pending: usize,
    pub removed_local: usize,
    pub removed_current_local: bool,
    pub removed_remote: usize,
    pub free: Option<u64>,
}

#[derive(PartialEq, Eq)]
enum Upload {
    NoRemote,
    NotStarted,
    Pending,
    Uploaded,
}

impl Upload {
    fn description(&self) -> &'static str {
        match self {
            Self::NoRemote => "not set",
            Self::NotStarted => "not uploaded",
            Self::Pending => "upload failed",
            Self::Uploaded => "uploaded",
        }
    }
}

impl Summary {
    pub(crate) fn record_archives(&mut self, archives: &[Archive]) {
        for archive in archives {
            self.bytes = self.bytes.saturating_add(archive.size);
            match (archive.status, archive.kind) {
                (Status::Complete, Kind::App) => {
                    self.apps.push((archive.name.clone(), archive.size));
                }
                (Status::Failed, Kind::App) => {
                    let stage = archive.failure_stage.unwrap_or("archive");
                    self.failures.push(format!("{} ({stage})", archive.name));
                }
                _ => {}
            }
        }
    }

    pub(crate) fn published(&mut self) {
        self.published = true;
        if self.upload == Upload::NotStarted {
            self.upload = Upload::Pending;
        }
    }

    pub(crate) fn record_local_removal(&mut self, name: &str) {
        self.removed_local += 1;
        if name == self.name {
            self.removed_current_local = true;
        }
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
                &format!("{}, {}", self.apps.len(), size(self.bytes)),
            ),
        ];
        let tail = [
            self.remote(upload).map(|remote| label("Remote", &remote)),
            self.cleanup().map(|cleanup| label("Cleanup", &cleanup)),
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

    /// One row per app, largest first.
    fn app_rows(&self) -> Vec<String> {
        let mut apps = self.apps.iter().collect::<Vec<_>>();
        apps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        apps.iter()
            .map(|(name, bytes)| format!("• {} {}", escape(name), size(*bytes)))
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
        if self.removed_local == 0 {
            return None;
        }
        if !self.removed_current_local {
            return Some(format!(
                "{} local {}",
                self.removed_local,
                runs(self.removed_local)
            ));
        }
        let older = self.removed_local - 1;
        if older == 0 {
            Some("local copy after upload".to_owned())
        } else {
            Some(format!(
                "local copy and {older} older local {}",
                runs(older)
            ))
        }
    }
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

/// Escapes text for Pushover's HTML mode.
fn escape(text: &str) -> String {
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
                ("dockflare".to_owned(), 3 << 10),
                ("a&b".to_owned(), 77 << 20),
            ],
            failures: Vec::new(),
            bytes: (77 << 20) + (3 << 10),
            published: true,
            upload: Upload::Uploaded,
            older_pending: 0,
            removed_local: 1,
            removed_current_local: false,
            removed_remote: 0,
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
             <b>Apps</b> 2, 77.0 MiB\n\
             • a&amp;b 77.0 MiB\n\
             • dockflare 3.0 KiB\n\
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
    fn formats_zero_local_retention_cleanup_wording_and_keeps_older_wording() {
        for (local, current, remote, expected) in [
            (1, true, 0, Some("removed local copy after upload")),
            (
                1,
                true,
                2,
                Some("removed local copy after upload and 2 remote runs"),
            ),
            (2, true, 0, Some("removed local copy and 1 older local run")),
            (
                3,
                true,
                1,
                Some("removed local copy and 2 older local runs and 1 remote run"),
            ),
            (2, false, 1, Some("removed 2 local runs and 1 remote run")),
            (0, false, 0, None),
        ] {
            let mut summary = summary();
            summary.removed_local = local;
            summary.removed_current_local = current;
            summary.removed_remote = remote;
            assert_eq!(summary.cleanup().as_deref(), expected);
        }

        let mut summary = summary();
        summary.removed_local = 0;
        summary.record_local_removal("20261202T060045Z");
        assert!(!summary.removed_current_local);
        assert_eq!(summary.cleanup().as_deref(), Some("removed 1 local run"));
        summary.record_local_removal("20261203T060045Z");
        assert!(summary.removed_current_local);
        assert_eq!(
            summary.cleanup().as_deref(),
            Some("removed local copy and 1 older local run")
        );
    }

    fn long_summary(apps: u64, failures: usize) -> Summary {
        let mut summary = summary();
        summary.apps = (1..=apps)
            .map(|n| (format!("application-{n:02}"), n << 20))
            .collect();
        summary.failures = (0..failures)
            .map(|n| format!("plex{n} (archive)"))
            .collect();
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
        assert!(body.contains("\n<b>Failed</b> plex0 (archive)\n"), "{body}");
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
}
