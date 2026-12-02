use std::fmt::Write as _;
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
use crate::retention::RemotePlan;
use crate::{Interrupted, Skipped};

const API: &str = "https://api.pushover.net";
const TIMEOUT: Duration = Duration::from_secs(10);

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
        let origin = test_origin()?;
        let http = agent(origin.is_some())?;
        let endpoint = format!("{}/1/messages.json", origin.as_deref().unwrap_or(API));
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
                ("message", &cut(body, 1024)),
                ("priority", priority),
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

fn test_origin() -> Result<Option<String>> {
    #[cfg(debug_assertions)]
    if let Some(origin) = std::env::var_os("HOLO_PUSHOVER_API") {
        return holo_http::test_origin("HOLO_PUSHOVER_API", &origin.to_string_lossy()).map(Some);
    }
    Ok(None)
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
                removed_remote: 0,
                free: None,
            },
        })
    }

    pub(crate) fn start(&mut self, name: &str, apps: &[App]) {
        name.clone_into(&mut self.summary.name);
        let names = apps
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let line = app_count(apps.len());
        let body = if names.is_empty() {
            format!("{name} · {line}")
        } else {
            format!("{name} · {line}: {names}")
        };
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
    apps: Vec<String>,
    failures: Vec<String>,
    bytes: u64,
    published: bool,
    upload: Upload,
    older_pending: usize,
    pub removed_local: usize,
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
            Self::NoRemote => "no remote",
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
                    self.apps
                        .push(format!("{} {}", archive.name, size(archive.size)));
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

    pub(crate) fn record_uploads(&mut self, plan: &RemotePlan<'_>) {
        if plan.uploaded.contains_key(&self.name) {
            self.upload = Upload::Uploaded;
        }
        self.older_pending = plan
            .uploads
            .iter()
            .filter(|run| run.name < self.name && !plan.uploaded.contains_key(&run.name))
            .count();
    }

    fn message(&self, outcome: &Result<ExitCode>) -> (&'static str, String) {
        if let Err(err) = outcome {
            if let Some(skip) = err.downcast_ref::<Skipped>() {
                return ("skipped", skip.to_string());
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
        (action, self.body(Some(self.upload.description())))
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
            format!("{status}\n{}", self.body(upload))
        }
    }

    fn body(&self, upload: Option<&str>) -> String {
        let seconds = self.since.elapsed().as_secs();
        let mut body = format!(
            "{} in {}m {:02}s\n{}, {}",
            self.name,
            seconds / 60,
            seconds % 60,
            app_count(self.apps.len()),
            size(self.bytes)
        );
        if !self.apps.is_empty() {
            let _ = write!(body, ": {}", self.apps.join(", "));
        }
        if !self.failures.is_empty() {
            let _ = write!(body, "\nfailed: {}", self.failures.join(", "));
        }
        if let Some(upload) = upload {
            let _ = write!(body, "\n{upload}");
        }
        self.append_maintenance(&mut body);
        body
    }

    fn append_maintenance(&self, body: &mut String) {
        if self.older_pending > 0 {
            let runs = if self.older_pending == 1 {
                "run is"
            } else {
                "runs are"
            };
            let _ = write!(
                body,
                "\n{} older {runs} not on the remote yet",
                self.older_pending
            );
        }
        let _ = write!(
            body,
            "\nremoved {} local {}, {} remote {}",
            self.removed_local,
            runs(self.removed_local),
            self.removed_remote,
            runs(self.removed_remote)
        );
        if let Some(free) = self.free {
            let _ = write!(body, "\nbackup_dir has {} free", size(free));
        }
    }
}

fn app_count(count: usize) -> String {
    let noun = if count == 1 { "app" } else { "apps" };
    format!("{count} {noun}")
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
