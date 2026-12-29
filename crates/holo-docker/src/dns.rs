//! The DNS records of direct routes on `holo docker up` and `down`: the
//! gate, the Cloudflare calls in their phases, and the logs. Every error
//! becomes a log line unless the command is interrupted. The rules live in
//! [`crate::dns_plan`].

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use anyhow::Result;
use holo_cloudflare::{ApiError, Client, NewRecord, Record, TOKEN_VAR};
use holo_config::{Config, Key};
use holo_log::{done, note};
use serde_json::Value;
use tracing::{debug, warn};

use crate::dns_plan::{self, Candidate, Facts, Level, Line, Mode, Outcome, Ownership, Phase};
use crate::ingress::{self, Kind, Plan, Services};
use crate::interrupt::Interrupt;
use crate::registry;
use crate::stack::Stack;

/// Routes as `(service, hostname)`.
type Named = Vec<(String, String)>;

/// How long one DNS phase of one stack may take.
const PHASE_DEADLINE: Duration = Duration::from_secs(10);

/// The preferences that the gate passed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Ready {
    stack: String,
    /// The stack's registered name, for hints.
    registered: String,
    domain: String,
    ip: IpAddr,
}

/// Checks whether this command manages the DNS records of `stack`. Without
/// a reason to go on, it logs why and returns `None`: at `info` when
/// `routes` is set (`up` of a stack with direct routes), else at `debug`.
pub(crate) fn gate(
    config: &Config,
    stack: &Stack,
    registered: &str,
    routes: bool,
) -> Option<Ready> {
    match check(config, stack, registered) {
        Ok(ready) => Some(ready),
        Err(line) => {
            let line = match line.level {
                Level::Warn => line,
                _ if routes => Line::note(line.text),
                _ => Line::debug(line.text),
            };
            emit(&line);
            None
        }
    }
}

/// The gate's checks, in order; the name check comes last and warns.
fn check(config: &Config, stack: &Stack, registered: &str) -> Result<Ready, Line> {
    let skip = |reason: &str| {
        Line::debug(format!(
            "not managing the DNS records of direct routes: {reason}; create them by hand"
        ))
    };
    let domain = config
        .get(Key::PublicDomain)
        .ok_or_else(|| skip("public_domain is not set"))?;
    let ip = config
        .get(Key::PublicIp)
        .and_then(|ip| ip.parse::<IpAddr>().ok())
        .ok_or_else(|| skip("public_ip is not set"))?;
    if !holo_cloudflare::has_token(config) {
        return Err(skip(&format!(
            "no {TOKEN_VAR}; store one with `holo env set {TOKEN_VAR}`",
        )));
    }
    let name = stack
        .name()
        .map_err(|_| skip("the stack directory name is not UTF-8"))?;
    if !is_marker_name(&name) {
        return Err(skip(&format!(
            "the stack directory name {name} holds characters other than letters, digits, \
             ., _ and -"
        )));
    }
    if registry::name_clashes(config, stack, &name) {
        return Err(Line::warn(format!(
            "not managing DNS records: another registered stack has the directory name {name}, \
             so their records cannot be told apart"
        )));
    }
    Ok(Ready {
        stack: name,
        registered: registered.to_owned(),
        domain: domain.to_owned(),
        ip,
    })
}

/// Whether `name` may go into a marker.
fn is_marker_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// What `up` knows from the active configuration.
pub(crate) struct Active<'a> {
    pub(crate) plan: &'a Plan,
    pub(crate) services: &'a Services,
}

/// The DNS work of one `up` or `down`, after phase 1.
pub(crate) struct Session {
    client: Client,
    zone: String,
    ready: Ready,
    tunnels: Named,
    listed: BTreeMap<String, Vec<Record>>,
    candidates: Vec<Candidate>,
    interrupt: Interrupt,
}

/// The inputs of phase 1.
pub(crate) struct Start<'a> {
    pub(crate) config: &'a Config,
    pub(crate) stack: &'a Stack,
    pub(crate) ready: Ready,
    /// `docker compose … --profile * config --format json`, parsed.
    pub(crate) kept: Result<Value>,
    /// `None` on `down`.
    pub(crate) active: Option<Active<'a>>,
    pub(crate) interrupt: Interrupt,
}

impl Session {
    /// Phase 1: finds the zone, lists the marked records and picks the
    /// records to delete, creates the missing records of direct routes, and
    /// lists the tunnel routes' names. `None` when holo cannot go on.
    pub(crate) fn start(start: Start<'_>) -> Result<Option<Self>> {
        let interrupt = start.interrupt;
        let kept = match start.kept.and_then(|value| ingress::services(&value)) {
            Ok(services) => Ok(services),
            Err(err) => Err(interrupt.before_recovery(err)?),
        };
        let (direct, tunnels) = start
            .active
            .as_ref()
            .map_or_default(|active| routes(active.plan));
        let has_direct = has_direct_routes(&direct, &kept, start.active.as_ref());
        let mut client = match interrupt.step(|| Client::new(start.config))? {
            Ok(client) => client,
            Err(err) => {
                emit(&Line::warn(format!(
                    "could not manage DNS records: {err:#}"
                )));
                return Ok(None);
            }
        };
        client.set_deadline(Some(Instant::now() + PHASE_DEADLINE));
        let zone = match interrupt.step(|| client.zone_for(&start.ready.domain))? {
            Ok(zone) => zone.id,
            Err(err) => {
                emit(&failure("find the zone of public_domain", &err, has_direct));
                return Ok(None);
            }
        };
        let mut session = Self {
            client,
            zone,
            ready: start.ready,
            tunnels,
            listed: BTreeMap::new(),
            candidates: Vec::new(),
            interrupt,
        };
        // The marked list comes first, so a slow API leaves the creates
        // short of time rather than the deletes.
        let tunnel = tunnel_services(start.active.as_ref());
        let routed = direct.iter().map(|(service, _)| service.clone()).collect();
        let mode = match start.active.as_ref() {
            Some(active) => Mode::Up {
                active_direct: &active.services.direct,
                routed: &routed,
                active: &active.services.all,
                tunnel: &tunnel,
            },
            None => Mode::Down,
        };
        session.candidates = session.pick(&Picking {
            config: start.config,
            stack: start.stack,
            kept: &kept,
            mode,
            has_direct,
        })?;
        for (service, hostname) in &direct {
            session.create(service, hostname)?;
        }
        session.list_tunnels(has_direct)?;
        session.client.set_deadline(None);
        Ok(Some(session))
    }

    fn facts(&self) -> Facts<'_> {
        Facts {
            stack: &self.ready.stack,
            registered: &self.ready.registered,
            domain: &self.ready.domain,
            ip: self.ready.ip,
        }
    }

    /// Creates the record of the direct route of `service`, if it needs one.
    fn create(&self, service: &str, hostname: &str) -> Result<()> {
        let listed = match self
            .interrupt
            .step(|| self.client.records_named(&self.zone, hostname))?
        {
            Ok(listed) => listed,
            Err(err) => {
                emit(&failure(
                    &format!("check the DNS records of {hostname}"),
                    &err,
                    true,
                ));
                return Ok(());
            }
        };
        let decided = dns_plan::create(&self.facts(), service, hostname, &listed);
        decided.lines.iter().for_each(emit);
        let Some(marker) = decided.marker else {
            return Ok(());
        };
        let content = self.ready.ip.to_string();
        let record = NewRecord {
            kind: self.facts().kind(),
            name: hostname,
            content: &content,
            comment: &marker,
        };
        match self
            .interrupt
            .step(|| self.client.create_record(&self.zone, &record))?
        {
            Ok(_) => done!("created DNS record {hostname} for {service}"),
            Err(err) => warn!("{service}: could not create the DNS record {hostname}: {err:#}"),
        }
        Ok(())
    }

    /// Lists the records at each tunnel route's name.
    fn list_tunnels(&mut self, has_direct: bool) -> Result<()> {
        for (_, hostname) in &self.tunnels {
            match self
                .interrupt
                .step(|| self.client.records_named(&self.zone, hostname))?
            {
                Ok(records) => {
                    self.listed.insert(hostname.clone(), records);
                }
                Err(err) => emit(&failure(
                    &format!("check the DNS records of {hostname}"),
                    &err,
                    has_direct,
                )),
            }
        }
        Ok(())
    }

    /// Lists the marked records and picks the ones to delete.
    fn pick(&self, picking: &Picking<'_>) -> Result<Vec<Candidate>> {
        let facts = self.facts();
        let response = self
            .interrupt
            .step(|| self.client.records_commented(&self.zone, &facts.prefix()))?;
        let marked = match response {
            Ok(marked) => marked,
            Err(err) => {
                emit(&failure(
                    "list holo's DNS records",
                    &err,
                    picking.has_direct,
                ));
                return Ok(Vec::new());
            }
        };
        if !marked.iter().any(|record| facts.owner(record).is_some()) {
            return Ok(Vec::new());
        }
        let unfinished = registry::unfinished_services(picking.stack);
        let own = unfinished
            .as_ref()
            .ok_or_else(|| "the stack has no service or cannot be read".to_owned());
        let elsewhere_map = registry::elsewhere_strict(picking.config, picking.stack);
        let elsewhere = elsewhere_map
            .as_ref()
            .map_err(|name| format!("the registered stack {name} cannot be read"));
        let ownership = Ownership {
            kept: picking
                .kept
                .as_ref()
                .map(|kept| &kept.direct)
                .map_err(|err| format!("could not read which services are direct: {err:#}")),
            own,
            elsewhere,
            mode: picking.mode,
        };
        let (picked, lines) = dns_plan::candidates(&facts, &marked, &ownership);
        lines.iter().for_each(emit);
        Ok(picked)
    }

    /// Deletes the candidates of `phase`, each after reading it again, and
    /// reports them; before the start also the tunnel routes they block.
    pub(crate) fn run(&mut self, phase: Phase) -> Result<()> {
        self.interrupt.check()?;
        self.client
            .set_deadline(Some(Instant::now() + PHASE_DEADLINE));
        let due: Vec<Candidate> = self
            .candidates
            .iter()
            .filter(|candidate| candidate.phase == phase)
            .cloned()
            .collect();
        let mut outcomes = Vec::new();
        for candidate in due {
            let outcome = self.delete(&candidate)?;
            outcomes.push((candidate, outcome));
        }
        let tunnels: &[(String, String)] = if phase == Phase::BeforeStart {
            &self.tunnels
        } else {
            &[]
        };
        dns_plan::report(tunnels, &self.listed, &outcomes)
            .iter()
            .for_each(emit);
        self.client.set_deadline(None);
        Ok(())
    }

    /// Reads `candidate` again and deletes it when it still matches.
    fn delete(&self, candidate: &Candidate) -> Result<Outcome> {
        let id = &candidate.record.id;
        let fresh = match self.interrupt.step(|| self.client.record(&self.zone, id))? {
            Ok(Some(fresh)) => fresh,
            Ok(None) => return Ok(Outcome::Gone),
            Err(err) => return Ok(Outcome::Failed(format!("{err:#}"))),
        };
        if !dns_plan::still_matches(&self.facts(), candidate, &fresh) {
            return Ok(Outcome::Changed(fresh));
        }
        let result = self.interrupt.step(|| {
            self.client
                .delete_record(&self.zone, id, &candidate.record.name)
        })?;
        Ok(match result {
            Ok(()) => Outcome::Deleted,
            Err(err) => Outcome::Failed(format!("{err:#}")),
        })
    }
}

/// The inputs of picking the records to delete.
struct Picking<'a> {
    config: &'a Config,
    stack: &'a Stack,
    kept: &'a Result<Services>,
    mode: Mode<'a>,
    has_direct: bool,
}

/// The direct and the tunnel routes of `plan`, as `(service, hostname)`.
fn routes(plan: &Plan) -> (Named, Named) {
    plan.routes()
        .map(|route| (route.kind, (route.service.clone(), route.hostname.clone())))
        .fold(
            (Vec::new(), Vec::new()),
            |(mut direct, mut tunnel), (kind, pair)| {
                if kind == Kind::Direct {
                    direct.push(pair);
                } else {
                    tunnel.push(pair);
                }
                (direct, tunnel)
            },
        )
}

/// The services with a tunnel route or their own `dockflare.*` labels.
fn tunnel_services(active: Option<&Active<'_>>) -> BTreeSet<String> {
    let Some(active) = active else {
        return BTreeSet::new();
    };
    let routed = active
        .plan
        .routes()
        .filter(|route| route.kind != Kind::Direct)
        .map(|route| route.service.clone());
    routed
        .chain(active.services.dockflare.iter().cloned())
        .collect()
}

/// The line for a failed `step`. A 401 or 403 is quiet for a stack without
/// direct services: a token without DNS permissions would warn on every `up`.
fn failure(step: &str, err: &anyhow::Error, has_direct: bool) -> Line {
    let refused = err
        .downcast_ref::<ApiError>()
        .is_some_and(|err| matches!(err.status, 401 | 403));
    let text = format!("could not {step}: {err:#}");
    if refused && !has_direct {
        Line::debug(text)
    } else {
        Line::warn(text)
    }
}

fn has_direct_routes(direct: &Named, kept: &Result<Services>, active: Option<&Active<'_>>) -> bool {
    !direct.is_empty()
        || kept.as_ref().is_ok_and(|kept| !kept.direct.is_empty())
        || active.is_some_and(|active| !active.services.direct.is_empty())
}

fn emit(line: &Line) {
    match line.level {
        Level::Debug => debug!("{}", line.text),
        Level::Note => note!("{}", line.text),
        Level::Done => done!("{}", line.text),
        Level::Warn => warn!("{}", line.text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_names_are_plain() {
        assert!(is_marker_name("media-2.home_lab"));
        assert!(!is_marker_name("media stack"));
        assert!(!is_marker_name("média"));
        assert!(!is_marker_name(""));
    }

    #[test]
    fn refusals_are_quiet_only_without_direct_services() {
        let refused: anyhow::Error = ApiError {
            what: "listing".to_owned(),
            status: 403,
            codes: Vec::new(),
        }
        .into();
        assert_eq!(failure("list", &refused, false).level, Level::Debug);
        assert_eq!(failure("list", &refused, true).level, Level::Warn);
        let timeout = anyhow::anyhow!("the request timed out");
        assert_eq!(failure("list", &timeout, false).level, Level::Warn);
    }

    struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture_info(f: impl FnOnce()) -> String {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = std::sync::Arc::clone(&buf);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::level_filters::LevelFilter::INFO)
            .with_writer(move || LogBuffer(std::sync::Arc::clone(&writer)))
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        String::from_utf8(buf.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn gate_logs_warnings_and_promotes_skips_only_when_routes_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a/media");
        let b = tmp.path().join("b/media");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join(".holo-stack"), "").unwrap();
        std::fs::write(b.join(".holo-stack"), "").unwrap();
        let stack = Stack::open(&a).unwrap();

        let empty_cfg = Config::load_from(tmp.path().join("empty.toml"), |_| None).unwrap();
        let quiet = capture_info(|| {
            assert!(gate(&empty_cfg, &stack, "one", false).is_none());
        });
        assert!(quiet.is_empty(), "{quiet}");
        let noted = capture_info(|| {
            assert!(gate(&empty_cfg, &stack, "one", true).is_none());
        });
        assert!(noted.contains("public_domain is not set"), "{noted}");

        let mut clash = Config::load_from(tmp.path().join("clash.toml"), |_| None).unwrap();
        clash.set(Key::PublicDomain, "example.com").unwrap();
        clash.set(Key::PublicIp, "192.0.2.10").unwrap();
        clash.set_variable(TOKEN_VAR, "tok").unwrap();
        clash.add_stack("two", &b).unwrap();
        let warned = capture_info(|| {
            assert!(gate(&clash, &stack, "one", false).is_none());
        });
        assert!(warned.contains("another registered stack"), "{warned}");
    }

    #[test]
    fn has_direct_routes_checks_planned_kept_and_active_services() {
        let empty_named = Named::new();
        let one_named = Named::from([("app".to_owned(), "app.example.com".to_owned())]);
        let empty_services = Services::default();
        let mut with_direct = Services::default();
        with_direct.direct.insert("app".to_owned());
        let plan = Plan::default();
        let active_empty = Active {
            plan: &plan,
            services: &empty_services,
        };
        let active_direct = Active {
            plan: &plan,
            services: &with_direct,
        };

        assert!(!has_direct_routes(
            &empty_named,
            &Err(anyhow::anyhow!("boom")),
            Some(&active_empty),
        ));
        assert!(has_direct_routes(
            &one_named,
            &Err(anyhow::anyhow!("boom")),
            Some(&active_empty),
        ));
        let mut kept_direct = Services::default();
        kept_direct.direct.insert("app".to_owned());
        assert!(has_direct_routes(&empty_named, &Ok(kept_direct), None));
        assert!(has_direct_routes(
            &empty_named,
            &Err(anyhow::anyhow!("boom")),
            Some(&active_direct),
        ));
    }
}
