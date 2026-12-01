use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use holo_config::{BackupLockHeld, Config, Key};
use holo_http::{Secret, agent, describe};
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
        ensure!(status == 200, "HTTP status {status}");
        let answer = response
            .body_mut()
            .with_config()
            .limit(16 * 1024)
            .read_to_vec()
            .map_err(|err| anyhow!(describe(&err)))?;
        let answer: serde_json::Value =
            serde_json::from_slice(&answer).map_err(|_| anyhow!("invalid API response"))?;
        ensure!(
            answer.get("status").and_then(serde_json::Value::as_u64) == Some(1),
            "Pushover did not accept the message"
        );
        Ok(())
    }

    fn backup(&self, action: &str, body: &str, priority: &str) {
        let title = format!("Backup {action} on {}", self.host);
        if let Err(err) = self.send(&title, body, priority) {
            warn!("could not send the Pushover notification: {err}");
        }
    }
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
        if let Err(err) = notifier.send(&title, "The backup schedule is installed.", "0") {
            warn!("could not send the Pushover test notification: {err}");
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
