//! The rules for the DNS records of direct routes, as pure functions of the
//! records Cloudflare listed and what holo knows about the stack.
//!
//! - holo creates a record for a direct route only when no `CNAME` and no
//!   record of its own type holds the name;
//! - it deletes only a DNS-only `A` or `AAAA` record whose comment is this
//!   stack's exact marker, for a service that is no longer direct, named
//!   `<service>.<public_domain>`, that points at `public_ip`;
//! - it never changes a record.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::IpAddr;

use holo_cloudflare::Record;

use crate::stack::is_dns_label;

/// Cloudflare's limit on a comment on the Free plan.
const COMMENT_LIMIT: usize = 100;

/// The fix for a record that blocks Dockflare's `CNAME`.
const DOCKFLARE_FIX: &str = "restart it or start a reconciliation in Dockflare";

/// How loud a line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Debug,
    /// Information, such as a record that holo keeps.
    Note,
    /// A finished change, such as a deleted record.
    Done,
    Warn,
}

/// A log line for the runner to emit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) level: Level,
    pub(crate) text: String,
}

impl Line {
    pub(crate) fn debug(text: String) -> Self {
        Self {
            level: Level::Debug,
            text,
        }
    }

    pub(crate) fn note(text: String) -> Self {
        Self {
            level: Level::Note,
            text,
        }
    }

    pub(crate) fn done(text: String) -> Self {
        Self {
            level: Level::Done,
            text,
        }
    }

    pub(crate) fn warn(text: String) -> Self {
        Self {
            level: Level::Warn,
            text,
        }
    }
}

/// What every rule needs: the marker's stack name, `public_domain`, and
/// `public_ip`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts<'a> {
    /// The stack's directory name, which the markers hold.
    pub(crate) stack: &'a str,
    /// The stack's registered name, for hints.
    pub(crate) registered: &'a str,
    pub(crate) domain: &'a str,
    pub(crate) ip: IpAddr,
}

impl Facts<'_> {
    /// The comment of the record of `service`.
    pub(crate) fn marker(&self, service: &str) -> String {
        format!("{}{service}", self.prefix())
    }

    /// The start of every marker of this stack.
    pub(crate) fn prefix(&self) -> String {
        format!("holo: stack={} service=", self.stack)
    }

    /// `A` for an IPv4 `public_ip`, `AAAA` for an IPv6 one.
    pub(crate) fn kind(&self) -> &'static str {
        if self.ip.is_ipv4() { "A" } else { "AAAA" }
    }

    fn hostname(&self, service: &str) -> String {
        format!("{service}.{}", self.domain)
    }

    /// Whether `record` is of holo's type and points at `public_ip`.
    fn points_here(&self, record: &Record) -> bool {
        record.kind == self.kind() && same_ip(&record.content, self.ip)
    }

    /// The service of `record` when its comment is exactly this stack's
    /// marker for a service name that is a DNS label.
    pub(crate) fn owner(&self, record: &Record) -> Option<String> {
        let comment = record.comment.as_deref()?;
        let service = comment.strip_prefix(&self.prefix())?;
        is_dns_label(service).then(|| service.to_owned())
    }

    /// Rules 4 to 6: a DNS-only `A` or `AAAA` record named after `service`
    /// that points at `public_ip`.
    fn deletable_shape(&self, record: &Record, service: &str) -> bool {
        is_address(record)
            && record.proxied == Some(false)
            && same_name(&record.name, &self.hostname(service))
            && same_ip(&record.content, self.ip)
    }
}

fn is_address(record: &Record) -> bool {
    matches!(record.kind.as_str(), "A" | "AAAA")
}

fn same_name(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn same_ip(content: &str, ip: IpAddr) -> bool {
    content.parse::<IpAddr>().is_ok_and(|parsed| parsed == ip)
}

/// What holo decided for the name of one direct route.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Create {
    /// The comment of the record to create, if holo creates one.
    pub(crate) marker: Option<String>,
    pub(crate) lines: Vec<Line>,
}

/// Decides the record of the direct route of `service` at `hostname`, from
/// the records Cloudflare listed at that name.
pub(crate) fn create(
    facts: &Facts<'_>,
    service: &str,
    hostname: &str,
    listed: &[Record],
) -> Create {
    let mut lines = Vec::new();
    let (counting, other): (Vec<&Record>, Vec<&Record>) = listed
        .iter()
        .filter(|record| same_name(&record.name, hostname))
        .partition(|record| record.kind == "CNAME" || record.kind == facts.kind());
    for record in other {
        lines.push(Line::debug(format!(
            "{service}: the {} record {hostname} does not decide where the route points",
            record.kind
        )));
    }
    if let Some(here) = counting.iter().find(|record| facts.points_here(record)) {
        lines.extend(pointing_here(service, hostname, here, &counting));
        return Create {
            marker: None,
            lines,
        };
    }
    if !counting.is_empty() {
        lines.extend(
            counting
                .iter()
                .map(|record| elsewhere(service, hostname, record, facts.registered)),
        );
        return Create {
            marker: None,
            lines,
        };
    }
    let marker = facts.marker(service);
    if marker.chars().count() > COMMENT_LIMIT {
        lines.push(Line::warn(format!(
            "{service}: the DNS record comment `{marker}` is longer than {COMMENT_LIMIT} \
             characters, so holo creates no record for {hostname}; create it by hand"
        )));
        return Create {
            marker: None,
            lines,
        };
    }
    Create {
        marker: Some(marker),
        lines,
    }
}

/// The lines for a name that already points here through `here`.
fn pointing_here(service: &str, hostname: &str, here: &Record, counting: &[&Record]) -> Vec<Line> {
    let mut lines = vec![Line::debug(format!(
        "DNS record {hostname} points at this host"
    ))];
    if here.proxied != Some(false) {
        let state = if here.proxied == Some(true) {
            "is proxied"
        } else {
            "may be proxied, as Cloudflare did not say"
        };
        lines.push(Line::warn(format!(
            "{service}: the DNS record {hostname} {state}; a direct route needs a DNS-only record"
        )));
    }
    for record in counting.iter().filter(|record| record.id != here.id) {
        lines.push(Line::warn(format!(
            "{service}: {hostname} also has a {} record that points elsewhere, so the route \
             may not reach this host",
            record.kind
        )));
    }
    lines
}

/// The warning for a record at a direct route's name that points elsewhere.
fn elsewhere(service: &str, hostname: &str, record: &Record, registered: &str) -> Line {
    let mut text = format!(
        "{service}: {hostname} points elsewhere (a {} record), so the direct route may not \
         reach this host; holo leaves the record",
        record.kind
    );
    if record.kind == "CNAME"
        && record
            .content
            .to_ascii_lowercase()
            .ends_with(".cfargotunnel.com")
    {
        // Writing to a String cannot fail.
        let _ = write!(
            text,
            "; if it is Dockflare's record from a tunnel route, delete the rule in Dockflare or \
             wait for its grace period, then run `holo docker up {registered}` again"
        );
    }
    Line::warn(text)
}

/// When holo deletes a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// After `pull`, right before `up -d`: the service is in the active
    /// configuration, so Dockflare may want the name when it starts.
    BeforeStart,
    /// After `up -d`, or after `down`.
    AfterStart,
}

/// A record that holo deletes, once it reads it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) record: Record,
    pub(crate) service: String,
    pub(crate) phase: Phase,
    /// Whether the service has a tunnel route or its own `dockflare.*`
    /// labels, so the Dockflare fix applies.
    pub(crate) tunnel: bool,
}

/// Whether this run is `holo docker up` (with active-configuration sets) or
/// `holo docker down`.
#[derive(Clone, Copy)]
pub(crate) enum Mode<'a> {
    Up {
        /// The services labelled `holo.ingress: direct` in the active
        /// configuration.
        active_direct: &'a BTreeSet<String>,
        /// The services with a direct route in this run.
        routed: &'a BTreeSet<String>,
        /// The services in the active configuration.
        active: &'a BTreeSet<String>,
        /// The services with a tunnel route or their own `dockflare.*` labels.
        tunnel: &'a BTreeSet<String>,
    },
    Down,
}

impl Mode<'_> {
    fn is_active(&self, service: &str) -> bool {
        match self {
            Self::Up { active, .. } => active.contains(service),
            Self::Down => false,
        }
    }

    fn is_tunnel(&self, service: &str) -> bool {
        match self {
            Self::Up { tunnel, .. } => tunnel.contains(service),
            Self::Down => false,
        }
    }

    fn is_active_or_routed_direct(&self, service: &str) -> bool {
        match self {
            Self::Up {
                active_direct,
                routed,
                ..
            } => routed.contains(service) || active_direct.contains(service),
            Self::Down => false,
        }
    }
}

/// What holo knows about ownership, each `Err` holding why it cannot tell.
pub(crate) struct Ownership<'a> {
    /// The services labelled `holo.ingress: direct` with every profile.
    pub(crate) kept: Result<&'a BTreeSet<String>, String>,
    /// The stack's own directories in its root that hold no
    /// `compose.yml`, such as one being restored, when the stack itself
    /// could be read strictly.
    pub(crate) own: Result<&'a BTreeSet<String>, String>,
    /// Service directory names of the other registered stacks, each with
    /// its stack's directory name.
    pub(crate) elsewhere: Result<&'a BTreeMap<String, String>, String>,
    /// Whether this run is `up` or `down`, plus `up`'s active sets.
    pub(crate) mode: Mode<'a>,
}

/// The records to delete, from the records listed by this stack's marker.
pub(crate) fn candidates(
    facts: &Facts<'_>,
    marked: &[Record],
    ownership: &Ownership<'_>,
) -> (Vec<Candidate>, Vec<Line>) {
    let mut lines = Vec::new();
    let found = unneeded(facts, marked, ownership, &mut lines);
    if let Some(reason) = cannot_tell(ownership) {
        lines.push(not_deleting(reason, found.is_empty()));
        return (Vec::new(), lines);
    }
    // Without the read of every profile, only a service in the active
    // configuration on `up` is known: its labels are the same with every profile.
    let (known, unknown): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|(_, service)| ownership.kept.is_ok() || ownership.mode.is_active(service));
    if let Err(reason) = &ownership.kept {
        let warn = !unknown.is_empty();
        let text = match ownership.mode {
            Mode::Up { .. } => {
                format!("{reason}; only services of the active configuration were checked")
            }
            Mode::Down => reason.clone(),
        };
        lines.push(not_deleting(&text, !warn));
    }
    let picked = known
        .into_iter()
        .filter_map(|(record, service)| pick(record, service, ownership, &mut lines))
        .collect();
    (picked, lines)
}

/// The marked records, with their services, that this stack no longer
/// needs.
fn unneeded<'r>(
    facts: &Facts<'_>,
    marked: &'r [Record],
    ownership: &Ownership<'_>,
    lines: &mut Vec<Line>,
) -> Vec<(&'r Record, String)> {
    let mut found = Vec::new();
    for record in marked {
        let Some(service) = facts.owner(record) else {
            continue;
        };
        if !facts.deletable_shape(record, &service) {
            lines.push(Line::debug(format!(
                "keeping DNS record {} of {service}: it is not a DNS-only record that points at \
                 this host",
                record.name
            )));
        } else if unfinished(&service, ownership) {
            lines.push(Line::note(format!(
                "keeping DNS record {} of {service}: its service directory has no compose.yml",
                record.name
            )));
        } else if !still_direct(&service, ownership) {
            found.push((record, service));
        }
    }
    found
}

/// Whether the stack has a directory for `service` without its
/// `compose.yml`.
fn unfinished(service: &str, ownership: &Ownership<'_>) -> bool {
    ownership
        .own
        .as_ref()
        .is_ok_and(|dirs| dirs.contains(service))
}

/// Whether `service` is direct, or wired as a direct route in this run.
fn still_direct(service: &str, ownership: &Ownership<'_>) -> bool {
    ownership.mode.is_active_or_routed_direct(service)
        || ownership
            .kept
            .as_ref()
            .is_ok_and(|kept| kept.contains(service))
}

/// Why holo cannot tell which records it may delete, if it cannot.
fn cannot_tell<'o>(ownership: &'o Ownership<'_>) -> Option<&'o str> {
    if let Err(reason) = &ownership.own {
        return Some(reason);
    }
    ownership.elsewhere.as_ref().err().map(String::as_str)
}

/// The line for records holo does not delete for `reason`: a warning when
/// some would have been deleted.
fn not_deleting(reason: &str, none: bool) -> Line {
    Line {
        level: if none { Level::Debug } else { Level::Warn },
        text: format!("not deleting DNS records: {reason}"),
    }
}

/// The candidate for `record`, unless another registered stack has the
/// service (rule 3).
fn pick(
    record: &Record,
    service: String,
    ownership: &Ownership<'_>,
    lines: &mut Vec<Line>,
) -> Option<Candidate> {
    let other = ownership
        .elsewhere
        .as_ref()
        .ok()
        .and_then(|names| names.get(&service));
    if let Some(other) = other {
        lines.push(Line::note(format!(
            "keeping DNS record {} of {service}: the registered stack {other} has a service \
             directory {service}; delete the record by hand if it is not a direct route there",
            record.name
        )));
        return None;
    }
    let phase = if ownership.mode.is_active(&service) {
        Phase::BeforeStart
    } else {
        Phase::AfterStart
    };
    Some(Candidate {
        tunnel: ownership.mode.is_tunnel(&service),
        record: record.clone(),
        service,
        phase,
    })
}

/// Whether `fresh`, the record read again by ID, may still be deleted: the
/// same comment and name as listed, and still DNS-only at `public_ip`.
pub(crate) fn still_matches(facts: &Facts<'_>, candidate: &Candidate, fresh: &Record) -> bool {
    fresh.comment == candidate.record.comment
        && fresh.name == candidate.record.name
        && facts.deletable_shape(fresh, &candidate.service)
}

/// What happened to a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Deleted,
    /// The read again found no record.
    Gone,
    /// The read again found a changed record, which stays.
    Changed(Record),
    /// The read again or the delete failed, with the error.
    Failed(String),
}

/// The line for a deleted record.
pub(crate) fn deleted_line(candidate: &Candidate) -> Line {
    let mut text = format!(
        "deleted DNS record {} of {}, which is no longer a direct route",
        candidate.record.name, candidate.service
    );
    if candidate.phase == Phase::BeforeStart && candidate.tunnel {
        let _ = write!(
            text,
            "; if {} is not recreated, {DOCKFLARE_FIX}",
            candidate.service
        );
    }
    Line::done(text)
}

/// The lines for the outcomes of one phase, and the blocked-tunnel warnings
/// for the tunnel routes `(service, hostname)`, from the records listed at
/// their names (absent when the list failed) and the outcomes, joined by
/// record ID with the latest look winning.
pub(crate) fn report(
    tunnels: &[(String, String)],
    listed: &BTreeMap<String, Vec<Record>>,
    outcomes: &[(Candidate, Outcome)],
) -> Vec<Line> {
    let blockers = blockers(tunnels, listed, outcomes);
    let blocked: BTreeSet<&str> = blockers
        .iter()
        .map(|(_, record)| record.id.as_str())
        .collect();
    let mut lines: Vec<Line> = outcomes
        .iter()
        .map(|(candidate, outcome)| outcome_line(candidate, outcome, &blocked))
        .collect();
    lines.extend(
        blockers
            .iter()
            .map(|(service, record)| blocked_line(service, record)),
    );
    lines
}

/// The line for one outcome. A failure names the Dockflare fix unless the
/// blocked-tunnel warning gives it.
fn outcome_line(candidate: &Candidate, outcome: &Outcome, blocked: &BTreeSet<&str>) -> Line {
    let (name, service) = (&candidate.record.name, &candidate.service);
    match outcome {
        Outcome::Deleted => deleted_line(candidate),
        Outcome::Gone => Line::debug(format!("DNS record {name} of {service} is already gone")),
        Outcome::Changed(_) => Line::note(format!(
            "keeping DNS record {name} of {service}: it changed since holo listed it"
        )),
        Outcome::Failed(err) => {
            let mut text = format!("could not delete the DNS record {name} of {service}: {err}");
            if candidate.tunnel && !blocked.contains(candidate.record.id.as_str()) {
                let _ = write!(
                    text,
                    "; Dockflare cannot create its record while this one exists: delete it, \
                     then {DOCKFLARE_FIX} for {service}"
                );
            }
            Line::warn(text)
        }
    }
}

/// The address records that may still hold a tunnel route's name, by the
/// latest look at each, with the service of the route.
fn blockers(
    tunnels: &[(String, String)],
    listed: &BTreeMap<String, Vec<Record>>,
    outcomes: &[(Candidate, Outcome)],
) -> Vec<(String, Record)> {
    let mut latest: BTreeMap<String, Record> = BTreeMap::new();
    for records in listed.values() {
        for record in records {
            latest.insert(record.id.clone(), record.clone());
        }
    }
    for (candidate, outcome) in outcomes {
        let id = candidate.record.id.clone();
        match outcome {
            Outcome::Deleted | Outcome::Gone => {
                latest.remove(&id);
            }
            Outcome::Changed(fresh) => {
                latest.insert(id, fresh.clone());
            }
            Outcome::Failed(_) => {
                latest.entry(id).or_insert_with(|| candidate.record.clone());
            }
        }
    }
    let mut found = Vec::new();
    for (service, hostname) in tunnels {
        for record in latest.values() {
            if is_address(record) && same_name(&record.name, hostname) {
                found.push((service.clone(), record.clone()));
            }
        }
    }
    found
}

fn blocked_line(service: &str, record: &Record) -> Line {
    Line::warn(format!(
        "{service}: the {} record {} blocks Dockflare's CNAME for the tunnel route; delete it, \
         then {DOCKFLARE_FIX} for {service}",
        record.kind, record.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: &str = "203.0.113.7";

    fn facts() -> Facts<'static> {
        Facts {
            stack: "media",
            registered: "media",
            domain: "example.com",
            ip: IP.parse().unwrap(),
        }
    }

    fn record(id: &str, kind: &str, name: &str, content: &str, comment: Option<&str>) -> Record {
        Record {
            id: id.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            content: content.to_owned(),
            proxied: Some(false),
            comment: comment.map(str::to_owned),
        }
    }

    fn marked(id: &str, service: &str) -> Record {
        record(
            id,
            "A",
            &format!("{service}.example.com"),
            IP,
            Some(&format!("holo: stack=media service={service}")),
        )
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn texts(lines: &[Line], level: Level) -> Vec<&str> {
        lines
            .iter()
            .filter(|line| line.level == level)
            .map(|line| line.text.as_str())
            .collect()
    }

    #[test]
    fn creates_a_marked_record_when_no_record_counts() {
        let txt = record("t", "TXT", "plex.example.com", "v=x", None);
        let other_family = record("b", "AAAA", "plex.example.com", "2001:db8::1", None);
        let made = create(&facts(), "plex", "plex.example.com", &[txt, other_family]);
        assert_eq!(
            made.marker.as_deref(),
            Some("holo: stack=media service=plex")
        );
        assert_eq!(
            texts(&made.lines, Level::Warn),
            Vec::<&str>::new(),
            "{:?}",
            made.lines
        );
    }

    #[test]
    fn keeps_a_record_that_points_here() {
        let by_hand = record("h", "A", "PLEX.example.com", IP, None);
        let made = create(
            &facts(),
            "plex",
            "plex.example.com",
            std::slice::from_ref(&by_hand),
        );
        assert_eq!(made.marker, None);
        assert_eq!(texts(&made.lines, Level::Warn), Vec::<&str>::new());

        let proxied = Record {
            proxied: Some(true),
            ..by_hand
        };
        let made = create(&facts(), "plex", "plex.example.com", &[proxied]);
        assert!(texts(&made.lines, Level::Warn)[0].contains("DNS-only"));
    }

    #[test]
    fn warns_about_names_that_point_elsewhere() {
        let old = record("o", "A", "plex.example.com", "192.0.2.10", None);
        let made = create(&facts(), "plex", "plex.example.com", &[old]);
        assert_eq!(made.marker, None);
        let warned = texts(&made.lines, Level::Warn);
        assert!(warned[0].contains("points elsewhere"), "{warned:?}");
        assert!(!warned[0].contains("Dockflare"), "{warned:?}");

        let tunnel = record(
            "c",
            "CNAME",
            "plex.example.com",
            "abc.CFARGOTUNNEL.com",
            None,
        );
        // The hint names the registered stack, not the directory.
        let registered = Facts {
            registered: "home",
            ..facts()
        };
        let made = create(&registered, "plex", "plex.example.com", &[tunnel]);
        let warned = texts(&made.lines, Level::Warn);
        assert!(warned[0].contains("grace period"), "{warned:?}");
        assert!(
            warned[0].contains("then run `holo docker up home` again"),
            "{warned:?}"
        );

        let other = record("c", "CNAME", "plex.example.com", "other.example.net", None);
        let made = create(&facts(), "plex", "plex.example.com", &[other]);
        assert!(!texts(&made.lines, Level::Warn)[0].contains("Dockflare"));
    }

    #[test]
    fn warns_about_a_second_record_beside_one_that_points_here() {
        let here = record("h", "A", "plex.example.com", IP, None);
        let old = record("o", "A", "plex.example.com", "192.0.2.10", None);
        let made = create(&facts(), "plex", "plex.example.com", &[here, old]);
        assert_eq!(made.marker, None);
        assert!(texts(&made.lines, Level::Warn)[0].contains("also has"));
    }

    #[test]
    fn uses_the_type_of_public_ip() {
        let v6 = Facts {
            ip: "2001:db8::7".parse().unwrap(),
            ..facts()
        };
        assert_eq!(v6.kind(), "AAAA");
        let a = record("a", "A", "plex.example.com", "192.0.2.10", None);
        let made = create(&v6, "plex", "plex.example.com", &[a]);
        assert!(made.marker.is_some());
        let spelled = record(
            "s",
            "AAAA",
            "plex.example.com",
            "2001:0db8:0:0:0:0:0:7",
            None,
        );
        assert_eq!(
            create(&v6, "plex", "plex.example.com", &[spelled]).marker,
            None
        );
    }

    #[test]
    fn refuses_a_marker_over_the_limit() {
        let long = "s".repeat(90);
        let facts = Facts {
            stack: &long,
            ..facts()
        };
        let made = create(&facts, "plex", "plex.example.com", &[]);
        assert_eq!(made.marker, None);
        assert!(texts(&made.lines, Level::Warn)[0].contains("longer than 100"));
    }

    struct Own {
        kept: BTreeSet<String>,
        active_direct: BTreeSet<String>,
        unfinished: BTreeSet<String>,
        elsewhere: BTreeMap<String, String>,
        routed: BTreeSet<String>,
        active: BTreeSet<String>,
        tunnel: BTreeSet<String>,
    }

    impl Own {
        fn new() -> Self {
            Self {
                kept: set(&["jelly"]),
                active_direct: BTreeSet::new(),
                unfinished: BTreeSet::new(),
                elsewhere: BTreeMap::new(),
                routed: BTreeSet::new(),
                active: BTreeSet::new(),
                tunnel: BTreeSet::new(),
            }
        }

        fn ownership(&self) -> Ownership<'_> {
            Ownership {
                kept: Ok(&self.kept),
                own: Ok(&self.unfinished),
                elsewhere: Ok(&self.elsewhere),
                mode: Mode::Up {
                    active_direct: &self.active_direct,
                    routed: &self.routed,
                    active: &self.active,
                    tunnel: &self.tunnel,
                },
            }
        }

        fn down(&self) -> Ownership<'_> {
            Ownership {
                kept: Ok(&self.kept),
                own: Ok(&self.unfinished),
                elsewhere: Ok(&self.elsewhere),
                mode: Mode::Down,
            }
        }
    }

    #[test]
    fn deletes_only_this_stacks_records_for_services_no_longer_direct() {
        let own = Own::new();
        let records = [
            marked("1", "plex"),
            marked("2", "jelly"),
            record(
                "3",
                "A",
                "plex.example.com",
                IP,
                Some("HOLO: stack=media service=plex"),
            ),
            record(
                "4",
                "A",
                "x.example.com",
                IP,
                Some("holo: stack=media2 service=x"),
            ),
            record(
                "5",
                "A",
                "bad.example.com",
                IP,
                Some("holo: stack=media service=Bad_Name"),
            ),
        ];
        let (picked, _) = candidates(&facts(), &records, &own.ownership());
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].service, "plex");
        assert_eq!(picked[0].phase, Phase::AfterStart);
    }

    #[test]
    fn keeps_records_of_another_shape() {
        let own = Own::new();
        let mut proxied = marked("1", "plex");
        proxied.proxied = Some(true);
        let mut unknown = marked("2", "old");
        unknown.proxied = None;
        let mut renamed = marked("3", "tv");
        renamed.name = "other.example.com".to_owned();
        let mut elsewhere = marked("4", "web");
        elsewhere.content = "192.0.2.10".to_owned();
        let mut cname = marked("5", "app");
        cname.kind = "CNAME".to_owned();
        let (picked, lines) = candidates(
            &facts(),
            &[proxied, unknown, renamed, elsewhere, cname],
            &own.ownership(),
        );
        assert_eq!(picked, Vec::new());
        assert_eq!(texts(&lines, Level::Debug).len(), 5);
    }

    #[test]
    fn keeps_a_record_of_a_service_routed_in_this_run() {
        let mut own = Own::new();
        own.routed = set(&["plex"]);
        let (picked, _) = candidates(&facts(), &[marked("1", "plex")], &own.ownership());
        assert_eq!(picked, Vec::new());
    }

    #[test]
    fn keeps_a_record_of_a_service_in_another_stack() {
        let mut own = Own::new();
        own.elsewhere = BTreeMap::from([("plex".to_owned(), "tools".to_owned())]);
        let (picked, lines) = candidates(&facts(), &[marked("1", "plex")], &own.ownership());
        assert_eq!(picked, Vec::new());
        assert!(texts(&lines, Level::Note)[0].contains("registered stack tools"));
    }

    #[test]
    fn deletes_nothing_when_it_cannot_tell() {
        let own = Own::new();
        for broken in 0..3 {
            let mut ownership = own.ownership();
            match broken {
                0 => ownership.kept = Err("could not read which services are direct".to_owned()),
                1 => ownership.own = Err("the stack has no service".to_owned()),
                _ => ownership.elsewhere = Err("the registered stack b cannot be read".to_owned()),
            }
            let (picked, lines) = candidates(&facts(), &[marked("1", "plex")], &ownership);
            assert_eq!(picked, Vec::new());
            assert_eq!(texts(&lines, Level::Warn).len(), 1, "{lines:?}");
            let (_, quiet) = candidates(&facts(), &[], &ownership);
            assert_eq!(texts(&quiet, Level::Warn), Vec::<&str>::new());
            assert_eq!(texts(&quiet, Level::Debug).len(), 1);
        }
    }

    #[test]
    fn without_every_profile_checks_only_active_services() {
        let mut own = Own::new();
        own.active = set(&["plex", "jelly"]);
        own.active_direct = set(&["jelly"]);
        let mut ownership = own.ownership();
        ownership.kept = Err("could not read which services are direct".to_owned());
        let records = [
            marked("1", "plex"),
            marked("2", "jelly"),
            marked("3", "old"),
        ];
        let (picked, lines) = candidates(&facts(), &records, &ownership);
        let ids: Vec<&str> = picked.iter().map(|c| c.record.id.as_str()).collect();
        assert_eq!(ids, ["1"]);
        assert_eq!(picked[0].phase, Phase::BeforeStart);
        let warned = texts(&lines, Level::Warn);
        assert_eq!(warned.len(), 1, "{lines:?}");
        assert!(warned[0].contains("only services of the active configuration"));
    }

    #[test]
    fn up_with_all_profiles_inactive_warns_about_active_configuration_not_down() {
        let own = Own::new();
        let mut ownership = own.ownership();
        ownership.kept = Err("could not read which services are direct".to_owned());
        let (picked, lines) = candidates(&facts(), &[marked("1", "plex")], &ownership);
        assert_eq!(picked, Vec::new());
        let warned = texts(&lines, Level::Warn);
        assert_eq!(warned.len(), 1, "{lines:?}");
        assert!(
            warned[0].contains("only services of the active configuration"),
            "{warned:?}"
        );
    }

    #[test]
    fn down_without_every_profile_warns_only_for_deletable_records() {
        let mut own = Own::new();
        let mut ownership = own.down();
        ownership.kept = Err("could not read which services are direct".to_owned());
        let (picked, lines) = candidates(&facts(), &[marked("1", "plex")], &ownership);
        assert_eq!(picked, Vec::new());
        let warned = texts(&lines, Level::Warn);
        assert_eq!(warned.len(), 1, "{lines:?}");
        assert!(
            !warned[0].contains("only services of the active configuration"),
            "{warned:?}"
        );

        // An unfinished service is already kept with a note, not a deletable candidate.
        own.unfinished = set(&["plex"]);
        let mut ownership = own.down();
        ownership.kept = Err("could not read which services are direct".to_owned());
        let (_, lines) = candidates(&facts(), &[marked("1", "plex")], &ownership);
        assert_eq!(texts(&lines, Level::Warn), Vec::<&str>::new());
        assert_eq!(texts(&lines, Level::Note).len(), 1);

        let (_, quiet) = candidates(&facts(), &[], &ownership);
        assert_eq!(texts(&quiet, Level::Warn), Vec::<&str>::new());
    }

    #[test]
    fn keeps_the_record_of_a_directory_without_its_file() {
        let mut own = Own::new();
        own.unfinished = set(&["plex"]);
        let (picked, lines) = candidates(&facts(), &[marked("1", "plex")], &own.ownership());
        assert_eq!(picked, Vec::new());
        assert!(texts(&lines, Level::Note)[0].contains("has no compose.yml"));
    }

    #[test]
    fn deletes_active_services_before_the_start() {
        let mut own = Own::new();
        own.active = set(&["plex"]);
        own.tunnel = set(&["plex"]);
        let (picked, _) = candidates(&facts(), &[marked("1", "plex")], &own.ownership());
        assert_eq!(picked[0].phase, Phase::BeforeStart);
        assert!(deleted_line(&picked[0]).text.contains("reconciliation"));

        own.tunnel = BTreeSet::new();
        let (picked, _) = candidates(&facts(), &[marked("1", "plex")], &own.ownership());
        assert!(!deleted_line(&picked[0]).text.contains("Dockflare"));
    }

    fn candidate(service: &str, tunnel: bool) -> Candidate {
        Candidate {
            record: marked("1", service),
            service: service.to_owned(),
            phase: Phase::BeforeStart,
            tunnel,
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_dns_deletion_requires_the_exact_stack_marker_on_both_reads(
            stack in "[a-z]{1,12}", service in "app-[a-z0-9]{1,20}",
        ) {
            let facts = Facts { stack: &stack, ..facts() };
            let mut listed = marked("1", &service);
            listed.comment = Some(format!("holo: stack={stack} service={service}"));
            let mut other = listed.clone();
            other.id = "2".into();
            other.comment = Some(format!("holo: stack={stack}-old service={service}"));

            let records = [other.clone(), listed.clone()];
            let (picked, _) = candidates(&facts, &records, &Own::new().down());
            assert_eq!(picked.len(), 1);
            assert_eq!(picked[0].record.id, "1");
            assert!(still_matches(&facts, &picked[0], &listed));
            listed.comment = other.comment;
            assert!(!still_matches(&facts, &picked[0], &listed));
        }
    }

    #[test]
    fn checks_the_record_again_before_the_delete() {
        let listed = candidate("old", false);
        assert!(still_matches(&facts(), &listed, &listed.record));
        let mut given = marked("1", "plex");
        given.id = "1".to_owned();
        assert!(!still_matches(&facts(), &listed, &given));
        let mut proxied = listed.record.clone();
        proxied.proxied = Some(true);
        assert!(!still_matches(&facts(), &listed, &proxied));
    }

    fn tunnel_routes() -> Vec<(String, String)> {
        vec![("plex".to_owned(), "plex.example.com".to_owned())]
    }

    #[test]
    fn warns_once_about_a_confirmed_blocker() {
        let failed = (
            candidate("plex", true),
            Outcome::Failed("refused".to_owned()),
        );
        let listed = BTreeMap::from([("plex.example.com".to_owned(), vec![marked("1", "plex")])]);
        let lines = report(&tunnel_routes(), &listed, std::slice::from_ref(&failed));
        let warned = texts(&lines, Level::Warn);
        assert_eq!(warned.len(), 2);
        assert!(!warned[0].contains("Dockflare cannot"), "{warned:?}");
        assert!(warned[1].contains("blocks Dockflare"), "{warned:?}");

        // The list of the tunnel name failed, but the candidate is known.
        let lines = report(&tunnel_routes(), &BTreeMap::new(), &[failed]);
        assert_eq!(texts(&lines, Level::Warn).len(), 2);
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.text.contains("reconciliation"))
                .count(),
            1
        );
    }

    #[test]
    fn gives_the_fix_in_the_delete_warning_without_a_confirmed_blocker() {
        let mut own_labels = candidate("plex", true);
        own_labels.record.name = "plex.example.com".to_owned();
        let failed = (own_labels, Outcome::Failed("timed out".to_owned()));
        let lines = report(&[], &BTreeMap::new(), &[failed]);
        let warned = texts(&lines, Level::Warn);
        assert_eq!(warned.len(), 1);
        assert!(warned[0].contains("Dockflare cannot"), "{warned:?}");

        let none = (
            candidate("plex", false),
            Outcome::Failed("refused".to_owned()),
        );
        let lines = report(&[], &BTreeMap::new(), &[none]);
        assert!(!texts(&lines, Level::Warn)[0].contains("Dockflare"));
    }

    #[test]
    fn judges_blockers_by_the_latest_look() {
        let listed =
            || BTreeMap::from([("plex.example.com".to_owned(), vec![marked("1", "plex")])]);
        let gone = (candidate("plex", true), Outcome::Gone);
        assert_eq!(
            texts(&report(&tunnel_routes(), &listed(), &[gone]), Level::Warn),
            Vec::<&str>::new()
        );

        let mut renamed = marked("1", "plex");
        renamed.name = "old-plex.example.com".to_owned();
        let moved = (candidate("plex", true), Outcome::Changed(renamed));
        assert_eq!(
            texts(&report(&tunnel_routes(), &listed(), &[moved]), Level::Warn),
            Vec::<&str>::new()
        );

        let mut proxied = marked("1", "plex");
        proxied.proxied = Some(true);
        let changed = (candidate("plex", true), Outcome::Changed(proxied));
        let warned = report(&tunnel_routes(), &listed(), &[changed]);
        assert!(texts(&warned, Level::Warn)[0].contains("blocks Dockflare"));

        let mut retyped = marked("1", "plex");
        retyped.kind = "AAAA".to_owned();
        let changed = (candidate("plex", true), Outcome::Changed(retyped));
        assert_eq!(
            texts(
                &report(&tunnel_routes(), &listed(), &[changed]),
                Level::Warn
            )
            .len(),
            1
        );

        let mut txt = marked("1", "plex");
        txt.kind = "TXT".to_owned();
        let changed = (candidate("plex", true), Outcome::Changed(txt));
        let lines = report(&tunnel_routes(), &listed(), &[changed]);
        assert_eq!(texts(&lines, Level::Warn), Vec::<&str>::new());
    }

    #[test]
    fn warns_about_a_record_made_by_hand_at_a_tunnel_name() {
        let by_hand = record("9", "A", "plex.example.com", "192.0.2.10", None);
        let listed = BTreeMap::from([("plex.example.com".to_owned(), vec![by_hand])]);
        let lines = report(&tunnel_routes(), &listed, &[]);
        assert!(texts(&lines, Level::Warn)[0].contains("blocks Dockflare"));
    }

    #[test]
    fn create_enforces_exact_comment_limit_and_pointing_here_distinguishes_proxy_states() {
        let ip: IpAddr = "192.0.2.10".parse().unwrap();
        let facts = Facts {
            stack: "s",
            registered: "s",
            domain: "example.com",
            ip,
        };
        let base_len = facts.marker("").chars().count();
        let exact_service = "a".repeat(COMMENT_LIMIT - base_len);
        let over_service = "a".repeat(COMMENT_LIMIT - base_len + 1);

        let exact = create(&facts, &exact_service, "a.example.com", &[]);
        assert!(exact.marker.is_some());
        assert_eq!(texts(&exact.lines, Level::Warn), Vec::<&str>::new());

        let over = create(&facts, &over_service, "a.example.com", &[]);
        assert!(over.marker.is_none());
        assert!(texts(&over.lines, Level::Warn)[0].contains("longer than"));

        let mut proxied_true = record("1", "A", "a.example.com", "192.0.2.10", None);
        proxied_true.proxied = Some(true);
        let true_lines = pointing_here("web", "a.example.com", &proxied_true, &[]);
        assert!(texts(&true_lines, Level::Warn)[0].contains("is proxied"));

        let mut proxied_none = record("2", "A", "a.example.com", "192.0.2.10", None);
        proxied_none.proxied = None;
        let none_lines = pointing_here("web", "a.example.com", &proxied_none, &[]);
        assert!(texts(&none_lines, Level::Warn)[0].contains("may be proxied"));
    }
}
