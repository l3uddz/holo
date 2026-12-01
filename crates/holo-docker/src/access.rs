//! `holo docker access`: puts the Dockflare UI route behind Cloudflare
//! Access through the Cloudflare API. It runs the read-only checks, asks
//! before each change, then proves the result. Once the deployment has
//! started, any failure stops the UI and restores `compose.local.yml`.
//!
//! No line names an email in clear, the token, or a `Location` value.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use holo_cloudflare::{Backstop, Client, Policy, Probe, Prober, Provider, Scope, Zone};
use holo_config::{Config, Key};
use holo_log::{done, note, step};
use serde_json::Value;
use tracing::warn;

use crate::access_plan::{
    self, Covered, Policies, Scan, Target, check_group, check_group_id, check_local_labels,
    check_new_backstop, check_resolved, check_rule, check_state_mount, cover, dockflare_app_ready,
    expected_labels, group_applied, mask_email, mask_emails, policy_rules, route_labels, scan,
    select_providers,
};
use crate::address::{self, Address, Found};
use crate::compose;
use crate::deploy::{Deployment, put_back};
use crate::dockflare_state;
use crate::infra;
use crate::interrupt;
use crate::managed;
use crate::overrides::{self, LabelWrite, Restored};
use crate::stack::{Service, Stack};
use crate::target;

/// The template that `holo docker access` supports.
const TEMPLATE: &str = "dockflare";

/// What the user asked for.
pub(crate) struct Options<'a> {
    pub(crate) service: &'a str,
    pub(crate) emails: &'a [String],
    pub(crate) logins: &'a [String],
    pub(crate) group: Option<&'a str>,
    pub(crate) check: bool,
    pub(crate) yes: bool,
}

/// How long the checks wait.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) poll: Duration,
    pub(crate) login: Duration,
    pub(crate) app: Duration,
}

impl Timing {
    const DEFAULT: Self = Self {
        poll: Duration::from_secs(5),
        login: Duration::from_secs(180),
        app: Duration::from_secs(120),
    };
}

/// The run's state once the read-only checks passed.
struct Run<'a> {
    /// The stack's registered name.
    stack_name: String,
    stack: Stack,
    config: &'a Config,
    service: Service,
    providers: Vec<Provider>,
    route: Route,
}

/// The route and its Cloudflare checks, independent of the local deployment.
struct Route {
    client: Client,
    zone: Zone,
    auth_domain: String,
    target: Target,
    scan: Scan,
    group: Option<Group>,
    timing: Timing,
}

/// The Dockflare group of `--group`, as holo read it before any change.
struct Group {
    id: String,
    /// Dockflare's data directory of the service.
    dir: PathBuf,
    /// Its policies, which must not change during the run.
    policies: Vec<Policy>,
}

impl Group {
    fn state(&self, hostname: &str) -> Result<dockflare_state::State> {
        dockflare_state::read(&self.dir.join(dockflare_state::FILE), &self.id, hostname)
    }
}

/// Runs `holo docker access` on the service that `options` names.
pub(crate) fn run(config: &Config, options: &Options<'_>) -> Result<()> {
    let mut run = checks(config, options)?;
    let policies = match &run.route.group {
        Some(group) => Policies::Group(&group.id),
        None => Policies::Custom(&run.providers),
    };
    let labels = route_labels(&run.route.target, policies);
    plan(&run, &labels, options.check)?;
    if options.check {
        return check_only(run, &labels);
    }
    ensure!(
        options.yes || io::stdin().is_terminal(),
        "holo docker access asks before each change; run it in a terminal, or pass --yes"
    );
    let mut answers = Answers {
        yes: options.yes,
        input: Box::new(io::stdin().lock()),
    };
    let created = ensure_backstop(&mut run, &mut answers)?;
    ask_deploy(&mut answers, run.stack.root(), created)?;
    interrupt::run(|| deploy(run, &labels, created))
}

/// What holo changed before the labels, for errors.
fn changed(created: bool) -> &'static str {
    if created {
        "holo created the wildcard Access application and changed nothing else"
    } else {
        "nothing was changed"
    }
}

// Read-only checks.

fn checks<'a>(config: &'a Config, options: &Options<'_>) -> Result<Run<'a>> {
    let emails = access_plan::emails(options.emails)?;
    if let Some(id) = options.group {
        check_group_id(id)?;
    }
    let Found {
        stack_name,
        stack,
        service,
    } = address::find(config, &Address::parse(options.service)?)?;
    ensure!(
        target::is_enabled(stack.root()),
        target::disabled(&stack_name)
    );
    infra::check(&stack_name, &stack)?;
    check_service(&service)?;
    let public_domain = config
        .get(Key::PublicDomain)
        .context("set public_domain first: `holo config set public_domain <domain>`")?;
    let mut target = Target::new(service.name(), public_domain);
    target.emails = emails;
    let client = Client::new(config)?;
    let zone = find_zone(&client, &target.hostname, public_domain)?;
    client.verify(&zone.account_id)?;
    done!("the Cloudflare API token is active");
    let org = client.organization(&zone.account_id)?;
    target.org_warp = org.warp;
    let all = client.providers(&zone.account_id)?;
    let (providers, group) = match options.group {
        Some(id) => {
            let dir = config.data_dir().join(service.name());
            let state =
                dockflare_state::read(&dir.join(dockflare_state::FILE), id, &target.hostname)?;
            let providers = check_group(id, &state.policies, &target.emails, &all)?;
            let group = Group {
                id: id.to_owned(),
                dir,
                policies: state.policies,
            };
            (providers, Some((group, state.rule)))
        }
        None => (select_providers(&all, options.logins)?, None),
    };
    target.providers = providers.iter().map(|p| p.id.clone()).collect();
    target.every_provider = all.iter().all(|p| target.providers.contains(&p.id));
    let (group, rule) = group.unzip();
    let mut run = Run {
        stack_name,
        stack,
        config,
        service,
        providers,
        route: Route {
            client,
            zone,
            auth_domain: org.auth_domain,
            target,
            scan: Scan::default(),
            group,
            timing: Timing::DEFAULT,
        },
    };
    let (covered, listed) = listed(&run.route)?;
    run.route.scan = scan(&covered, &run.route.target)?;
    if run.route.group.is_some() {
        check_rule(
            rule.flatten().as_ref(),
            run.route.scan.exact.as_deref(),
            &listed,
            &run.route.target.hostname,
        )?;
    }
    Ok(run)
}

/// The service must be an enabled, unedited Dockflare template service,
/// with no other Dockflare labels in its `compose.local.yml`.
fn check_service(service: &Service) -> Result<()> {
    ensure!(
        service.is_enabled(),
        "{} is disabled; enable it first",
        service.id()
    );
    let managed = managed::inspect(service.dir())?;
    let is_template = managed.as_ref().is_some_and(|found| {
        found.header.template == TEMPLATE && found.header.service == service.name() && !found.edited
    });
    ensure!(
        is_template,
        "holo docker access works only on an unedited service from the Dockflare template, and {} \
         is not one",
        service.id()
    );
    let local = overrides::local_labels(service)?;
    check_local_labels(local.iter().map(|(key, _)| key.as_str()))
}

fn find_zone(client: &Client, hostname: &str, public_domain: &str) -> Result<Zone> {
    let zone = client.zone_for(hostname)?;
    ensure!(
        zone.name != hostname,
        "{hostname} is a Cloudflare zone of its own; holo docker access needs it inside the \
         zone of {public_domain}"
    );
    ensure!(
        public_domain == zone.name || public_domain.ends_with(&format!(".{}", zone.name)),
        "the zone {} does not hold {public_domain}",
        zone.name
    );
    note!(
        "zone {} (zone ID {}) of the account {}",
        zone.name,
        zone.id,
        zone.account_id
    );
    Ok(zone)
}

/// The Access applications of the account and the zone that cover the
/// route, each once and with its policies.
fn covering(route: &Route) -> Result<Vec<Covered>> {
    Ok(listed(route)?.0)
}

/// [`covering`], and the IDs of every application listed.
fn listed(route: &Route) -> Result<(Vec<Covered>, BTreeSet<String>)> {
    let mut found = Vec::new();
    let mut ids = BTreeSet::new();
    for scope in [
        Scope::Account(&route.zone.account_id),
        Scope::Zone(&route.zone.id),
    ] {
        for app in interrupt::step(|| route.client.apps(scope))?? {
            // Cloudflare lists an account's application in the zone's list
            // too; count each application once.
            if !ids.insert(app.id.clone()) {
                continue;
            }
            let Some(cover) = cover(&app, &route.target) else {
                continue;
            };
            let policies = interrupt::step(|| route.client.policies(scope, &app.id))??;
            found.push(Covered {
                app,
                cover,
                policies,
            });
        }
    }
    Ok((found, ids))
}

/// Logs the changes the run makes, or would make with `--check`.
fn plan(run: &Run<'_>, labels: &[(String, String)], check: bool) -> Result<()> {
    let emails: Vec<String> = run
        .route
        .target
        .emails
        .iter()
        .map(|e| mask_email(e))
        .collect();
    let logins: Vec<String> = run
        .providers
        .iter()
        .map(|p| mask_emails(p.label()))
        .collect();
    note!(
        "the route {} admits {} through {}",
        run.route.target.hostname,
        emails.join(", "),
        logins.join(", ")
    );
    if let Some(group) = &run.route.group {
        note!(
            "the route takes its policy from the Dockflare group `{}`",
            group.id
        );
    }
    plan_apps(run);
    let differ = overrides::labels_differ(&run.service, labels)?;
    if differ {
        note!(
            "plan: set the route's labels in {}/compose.local.yml",
            run.service.id()
        );
    }
    if check && !differ && in_place(&run.route.scan) {
        note!("plan: nothing to change");
    } else {
        note!("plan: deploy the stack, then check the route");
    }
    Ok(())
}

/// Whether the backstop exists and Dockflare's application already
/// matches, so the run creates no application and Dockflare changes none.
fn in_place(scan: &Scan) -> bool {
    scan.backstop.is_some() && scan.exact.is_some() && !scan.pending
}

fn plan_apps(run: &Run<'_>) {
    if let Some(id) = &run.route.scan.backstop {
        warn!(
            "using the existing wildcard Access application {id} for {}",
            run.route.target.wildcard
        );
    } else {
        note!(
            "plan: create a wildcard Access application for {}",
            run.route.target.wildcard
        );
    }
    if run.route.scan.pending {
        note!(
            "Dockflare's Access application for {} does not match yet; Dockflare replaces its \
             policies after the deployment",
            run.route.target.hostname
        );
    } else if run.route.scan.exact.is_some() {
        note!(
            "the existing Access application for {} already matches",
            run.route.target.hostname
        );
    }
}

// --check.

fn check_only(run: Run<'_>, labels: &[(String, String)]) -> Result<()> {
    if !route_on(&overrides::local_labels(&run.service)?)? {
        note!("not verified: the route is off");
        return Ok(());
    }
    if overrides::labels_differ(&run.service, labels)? {
        note!("not verified: the route does not use these Access labels yet");
        return Ok(());
    }
    let hostname = run.route.target.hostname.clone();
    interrupt::wait_for_read_only(move || verify(run.route)).with_context(|| {
        format!(
            "the route may be open; stop the UI with `docker stop {}` and see the steps for \
             stopping the route at once in docs/dockflare.md",
            run.service.name()
        )
    })?;
    done!(
        "verified: {} asks for the Cloudflare Access login",
        hostname
    );
    Ok(())
}

/// Whether the local labels turn the route on. Without the label the
/// template's `true` applies. Only a literal `true` or `false` counts: a
/// value such as `${ENABLE}` may resolve either way.
fn route_on(labels: &[(String, Option<String>)]) -> Result<bool> {
    let Some((_, value)) = labels.iter().find(|(key, _)| key == "dockflare.enable") else {
        return Ok(true);
    };
    match value.as_deref() {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        _ => bail!(
            "holo cannot tell whether the route is on: `dockflare.enable` in compose.local.yml \
             is neither \"true\" nor \"false\"; set it to one of them"
        ),
    }
}

// Confirmations.

struct Answers {
    yes: bool,
    input: Box<dyn BufRead>,
}

impl Answers {
    fn confirm(&mut self, question: &str) -> Result<bool> {
        if self.yes {
            return Ok(true);
        }
        confirm(question, &mut self.input)
    }
}

/// Question 1: may holo create the backstop for `wildcard`?
fn ask_backstop(answers: &mut Answers, wildcard: &str) -> Result<()> {
    let question = format!(
        "create a wildcard Access application for {wildcard}? Every first-level subdomain of {} \
         without an application of its own will then ask for a login",
        &wildcard[2..]
    );
    ensure!(
        answers.confirm(&question)?,
        "stopped at your answer; nothing was changed"
    );
    Ok(())
}

/// Question 2: may holo write the labels and deploy the stack at `root`?
fn ask_deploy(answers: &mut Answers, root: &Path, created: bool) -> Result<()> {
    let question = format!(
        "write the route's labels and deploy the stack at {}?",
        root.display()
    );
    ensure!(
        answers.confirm(&question)?,
        "stopped at your answer; {}",
        changed(created)
    );
    Ok(())
}

/// Asks `question` on stderr and reads one line: only `y` or `yes` confirm.
fn confirm(question: &str, input: &mut dyn BufRead) -> Result<bool> {
    let mut err = io::stderr().lock();
    write!(err, "{question} [y/N] ")?;
    err.flush()?;
    let mut line = String::new();
    input
        .read_line(&mut line)
        .context("failed to read the answer")?;
    let answer = line.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

// Changes.

/// Creates the backstop when it is missing, then reads it back. Returns
/// whether it created one.
fn ensure_backstop(run: &mut Run<'_>, answers: &mut Answers) -> Result<bool> {
    if run.route.scan.backstop.is_some() {
        return Ok(false);
    }
    ask_backstop(answers, &run.route.target.wildcard)?;
    let emails: Vec<String> = run.route.target.emails.iter().cloned().collect();
    let ids: Vec<String> = run.route.target.providers.iter().cloned().collect();
    let backstop = Backstop {
        domain: &run.route.target.wildcard[2..],
        providers: &ids,
        emails: &emails,
    };
    let id = run
        .route
        .client
        .create_backstop(&run.route.zone.account_id, &backstop)
        .context("the wildcard Access application may exist now; check the Access applications")?;
    done!(
        "created the wildcard Access application {id} for {}",
        run.route.target.wildcard
    );
    let read_back = || -> Result<Scan> {
        let covered = covering(&run.route)?;
        let found = scan(&covered, &run.route.target)?;
        check_new_backstop(&found, &covered, &id, &run.route.target)?;
        Ok(found)
    };
    run.route.scan = read_back().context(changed(true))?;
    Ok(true)
}

/// Writes the labels, checks the resolved configuration and the project's
/// folders, deploys and verifies. From the deployment on, a failure stops the UI.
fn deploy(run: Run<'_>, labels: &[(String, String)], created: bool) -> Result<()> {
    interrupt::check()?;
    let write = overrides::write_labels(&run.service, labels).with_context(|| changed(created))?;
    let deployment = Deployment::new(&run.stack_name, &run.stack, run.config);
    let expected = expected_labels(run.service.name(), &run.route.target, labels);
    // A refusal here also puts back the generated files.
    let checked = deployment.generated_files().and_then(|before| {
        pre_deploy_checks(&run, &deployment, &expected)
            .and_then(|checked| {
                interrupt::check()?;
                Ok(checked)
            })
            .map_err(|err| put_back(&before, err))
    });
    let (project, config) = match checked {
        Ok(checked) => checked,
        Err(err) => return Err(restore_after(err, &write)),
    };
    let hostname = run.route.target.hostname.clone();
    let checked = deployment
        .up()
        .and_then(|()| unchanged(&deployment, &config))
        .and_then(|()| interrupt::wait_for_read_only(move || verify(run.route)));
    match checked {
        Ok(()) => {
            done!(
                "verified: {} asks for the Cloudflare Access login",
                hostname
            );
            Ok(())
        }
        Err(err) => {
            let report = interrupt::recover(|| {
                fail_closed(&deployment, &project, run.service.name(), &write)
            });
            Err(interrupt::recovery_report(
                err,
                format!(
                    "{report}; see the steps for stopping the route at once in docs/dockflare.md, \
                     and run `holo docker up {}` once the cause is fixed",
                    run.stack_name
                ),
            ))
        }
    }
}

/// The checks before the deployment: the resolved labels, the state mount
/// of `--group`, and the project's folders. Returns the project and the
/// resolved configuration.
fn pre_deploy_checks(
    run: &Run<'_>,
    deployment: &Deployment<'_>,
    expected: &BTreeMap<String, String>,
) -> Result<(String, Value)> {
    let config = deployment.resolved()?;
    check_resolved(&config, run.service.name(), expected)?;
    if let Some(group) = &run.route.group {
        check_state_mount(&config, run.service.name(), &group.dir)?;
    }
    let project = compose::project_name(&config)?;
    deployment.check_project(&project)?;
    Ok((project, config))
}

/// The configuration after `up` must still be the one holo checked, or the
/// containers may come from files that changed during the deployment.
fn unchanged(deployment: &Deployment<'_>, checked: &Value) -> Result<()> {
    ensure!(
        &deployment.resolved()? == checked,
        "the stack's Compose files changed during the deployment, so holo cannot tell what \
         it started"
    );
    Ok(())
}

/// Undoes the label write after a failure before the deployment.
fn restore_after(err: anyhow::Error, write: &LabelWrite) -> anyhow::Error {
    let report = match write.restore() {
        Ok(Restored::Nothing | Restored::Done) => {
            "holo started nothing, and left compose.local.yml as it was".to_owned()
        }
        Ok(Restored::ChangedSince) => format!(
            "holo started nothing; {} changed during the run, so holo left it",
            write.path().display()
        ),
        Err(restore) => format!(
            "holo started nothing, and could not restore {}: {restore:#}",
            write.path().display()
        ),
    };
    interrupt::recovery_report(err, report)
}

/// Stops the UI, restores the file, and reports what each step confirmed.
fn fail_closed(
    deployment: &Deployment<'_>,
    project: &str,
    name: &str,
    write: &LabelWrite,
) -> String {
    let stopped = deployment.stop_service(project, name);
    let stop = match &stopped {
        Ok(()) => format!("holo stopped the UI ({name})"),
        Err(stop) => {
            format!("the UI may still be running ({stop:#}); stop it with `docker stop {name}`")
        }
    };
    let restore = match write.restore() {
        Ok(Restored::Nothing) => "left compose.local.yml as it was".to_owned(),
        Ok(Restored::Done) => format!("restored {}", write.path().display()),
        Ok(Restored::ChangedSince) => format!(
            "did not restore {}, which changed during the run",
            write.path().display()
        ),
        Err(restore) => format!("could not restore {}: {restore:#}", write.path().display()),
    };
    format!("{stop}, and {restore}")
}

// Verification.

/// The login check, then the application check.
fn verify(mut route: Route) -> Result<()> {
    let prober = Prober::new(&route.target.hostname)?;
    await_login(
        route.timing,
        &route.target.hostname,
        route.scan.pending,
        |timeout| prober.check(&route.auth_domain, timeout),
    )?;
    route
        .client
        .set_deadline(Some(Instant::now() + route.timing.app));
    let hostname = &route.target.hostname;
    let applied = |app: Option<&str>| match &route.group {
        Some(group) => group_ready(group, hostname, app),
        None => Ok(app.is_some()),
    };
    await_app(
        route.timing,
        &route.scan,
        &route.target,
        || covering(&route),
        applied,
    )
}

/// The longest wait for one answer of the route.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Probes the route until it redirects to the Access login. An answer
/// without the login fails at once, unless the route was `public` before
/// the run: then it waits for Dockflare to replace the policies.
fn await_login(
    timing: Timing,
    hostname: &str,
    public: bool,
    mut probe: impl FnMut(Duration) -> Probe,
) -> Result<()> {
    let login = poll(timing.poll, timing.login, |left| {
        let reason = match probe(left.min(PROBE_TIMEOUT)) {
            Probe::Access => return Ok(Some(())),
            Probe::Open(status) if public => format!("it still answers {status} without a login"),
            Probe::Open(status) => {
                bail!("{hostname} answered {status} without the Cloudflare Access login")
            }
            Probe::Retry(reason) => reason,
        };
        step!("waiting for {hostname}: {reason}");
        Ok(None)
    })?;
    login.with_context(|| format!("{hostname} did not ask for the Access login in time"))?;
    done!("{hostname} redirects to the Cloudflare Access login");
    Ok(())
}

/// With `--group`: re-reads the group, which must not have changed, and
/// tells whether Dockflare applied it to the application `app`.
fn group_ready(group: &Group, hostname: &str, app: Option<&str>) -> Result<bool> {
    let state = group.state(hostname)?;
    ensure!(
        policy_rules(&state.policies) == policy_rules(&group.policies),
        "the Dockflare group `{}` changed during the run",
        group.id
    );
    Ok(app.is_some_and(|app| group_applied(state.rule.as_ref(), &group.id, app)))
}

/// Reads the covering applications until Dockflare's matches and
/// `applied` accepts it. A conflict fails at once.
fn await_app(
    timing: Timing,
    before: &Scan,
    target: &Target,
    mut covered: impl FnMut() -> Result<Vec<Covered>>,
    mut applied: impl FnMut(Option<&str>) -> Result<bool>,
) -> Result<()> {
    let found = poll(timing.poll, timing.app, |_| {
        let app = dockflare_app_ready(before, &covered()?, target)?;
        Ok(applied(app.as_deref())?.then_some(()))
    })?;
    found.with_context(|| {
        format!(
            "Dockflare created no matching Access application for {} in time",
            target.hostname
        )
    })?;
    done!(
        "the Access application for {} admits only the given emails",
        target.hostname
    );
    Ok(())
}

/// Calls `step` with the time left, every `every`, until it gives a value,
/// fails, or `budget` runs out, which gives `None`.
pub(crate) fn poll<T>(
    every: Duration,
    budget: Duration,
    mut step: impl FnMut(Duration) -> Result<Option<T>>,
) -> Result<Option<T>> {
    let end = Instant::now() + budget;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        if let Some(value) = interrupt::step(|| step(left))?? {
            return Ok(Some(value));
        }
        thread::sleep(every.min(end.saturating_duration_since(Instant::now())));
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;
    use crate::access_plan::tests::{allow, app, covered, target};

    #[test]
    fn confirms_only_yes() {
        for (answer, expected) in [
            ("y\n", true),
            ("YES\n", true),
            ("n\n", false),
            ("\n", false),
            ("yeah\n", false),
            ("", false),
        ] {
            let mut input = answer.as_bytes();
            assert_eq!(confirm("go?", &mut input).unwrap(), expected, "{answer:?}");
        }
        let mut answers = Answers {
            yes: true,
            input: Box::new(&b""[..]),
        };
        assert!(answers.confirm("go?").unwrap());
    }

    #[test]
    fn polls_until_a_value_or_the_end() {
        let mut calls = 0;
        let found = poll(Duration::ZERO, Duration::from_secs(5), |_| {
            calls += 1;
            Ok((calls == 3).then_some(calls))
        });
        assert_eq!(found.unwrap(), Some(3));

        let none: Option<()> = poll(Duration::ZERO, Duration::ZERO, |_| Ok(Some(()))).unwrap();
        assert_eq!(none, None);
        let timed_out = poll(Duration::from_millis(5), Duration::from_millis(30), |_| {
            Ok(None::<()>)
        });
        assert_eq!(timed_out.unwrap(), None);
        let failed = poll(
            Duration::ZERO,
            Duration::from_secs(5),
            |_| -> Result<Option<()>> { Err(anyhow!("conflict")) },
        );
        assert_eq!(failed.unwrap_err().to_string(), "conflict");
    }

    const ZERO: Timing = Timing {
        poll: Duration::ZERO,
        login: Duration::ZERO,
        app: Duration::ZERO,
    };
    const SOON: Timing = Timing {
        poll: Duration::ZERO,
        login: Duration::from_secs(5),
        app: Duration::from_secs(5),
    };

    fn declining() -> Answers {
        Answers {
            yes: false,
            input: Box::new(&b"n\n"[..]),
        }
    }

    #[test]
    fn stops_at_a_declined_question() {
        let err = ask_backstop(&mut declining(), "*.example.com").unwrap_err();
        assert_eq!(
            err.to_string(),
            "stopped at your answer; nothing was changed"
        );
        let err = ask_deploy(&mut declining(), Path::new("/srv"), true).unwrap_err();
        assert!(
            err.to_string()
                .contains("created the wildcard Access application and changed nothing else"),
            "{err}"
        );
    }

    #[test]
    fn runs_out_of_time() {
        let err = await_login(ZERO, "a.example.com", false, |_| Probe::Access).unwrap_err();
        assert!(err.to_string().contains("in time"), "{err}");
        let err = await_login(SOON, "a.example.com", false, |_| Probe::Open(200)).unwrap_err();
        assert!(err.to_string().contains("answered 200"), "{err}");
        let err = await_app(
            ZERO,
            &Scan::default(),
            &target(),
            || Ok(Vec::new()),
            |app| Ok(app.is_some()),
        )
        .unwrap_err();
        assert!(err.to_string().contains("in time"), "{err}");
    }

    #[test]
    fn waits_for_the_login_of_a_route_that_was_public() {
        let mut answers = vec![Probe::Access, Probe::Open(302), Probe::Open(302)];
        await_login(SOON, "a.example.com", true, |_| answers.pop().unwrap()).unwrap();
        assert_eq!(answers, Vec::new());
        let err = await_login(ZERO, "a.example.com", true, |_| Probe::Open(302)).unwrap_err();
        assert!(err.to_string().contains("in time"), "{err}");
    }

    #[test]
    fn fails_at_once_on_a_conflict() {
        let me = || vec![allow(&["me@example.com"])];
        let path = covered(app("p", &["dockflare.example.com/api"], ""), me());
        let mut calls = 0;
        let result = await_app(
            SOON,
            &Scan::default(),
            &target(),
            || {
                calls += 1;
                Ok(vec![path.clone()])
            },
            |_| Ok(true),
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }

    #[test]
    fn reads_whether_the_route_is_on() {
        let label =
            |value: Option<&str>| vec![("dockflare.enable".to_owned(), value.map(str::to_owned))];
        assert!(route_on(&[]).unwrap());
        assert!(route_on(&label(Some("true"))).unwrap());
        assert!(!route_on(&label(Some("false"))).unwrap());
        for value in [Some("${ENABLE_UI}"), Some("yes"), Some("True"), None] {
            assert!(route_on(&label(value)).is_err(), "{value:?}");
        }
    }

    #[test]
    fn says_what_changed() {
        assert_eq!(changed(false), "nothing was changed");
        assert!(changed(true).contains("created the wildcard Access application"));
    }
}
