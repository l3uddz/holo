//! The decisions of `holo docker access`, as pure functions: which emails
//! and login methods, which Access applications cover the route and whether
//! they are safe, the route's labels, and the checks of the Compose labels.
//!
//! Errors name applications, destinations and labels, never an email in
//! clear.

use std::collections::{BTreeMap, BTreeSet};

use std::path::Path;

use anyhow::{Result, bail, ensure};
use holo_cloudflare::{App, Policy, Provider, Rule};

use crate::dockflare_state::RouteRule;
use serde_json::Value;

/// The labels that `holo docker access` writes.
pub(crate) const ROUTE_LABELS: [&str; 5] = [
    "dockflare.enable",
    "dockflare.access.groups",
    "dockflare.access.policy",
    "dockflare.access.custom_rules",
    "dockflare.access.allowed_idps",
];

/// The port of Dockflare's web UI.
const UI_PORT: u64 = 5000;

/// Where Dockflare keeps its data inside the container.
const DATA_TARGET: &str = "/app/data";

/// What the run protects and for whom.
#[derive(Debug)]
pub(crate) struct Target {
    /// `<service>.<public_domain>`.
    pub(crate) hostname: String,
    /// `*.<public_domain>`.
    pub(crate) wildcard: String,
    /// The given addresses, in lower case.
    pub(crate) emails: BTreeSet<String>,
    /// The chosen providers' IDs.
    pub(crate) providers: BTreeSet<String>,
    /// Whether every provider of the account is chosen.
    pub(crate) every_provider: bool,
    /// Whether the organization counts a WARP session as a login.
    pub(crate) org_warp: bool,
}

impl Target {
    pub(crate) fn new(service: &str, public_domain: &str) -> Self {
        Self {
            hostname: format!("{service}.{public_domain}"),
            wildcard: format!("*.{public_domain}"),
            emails: BTreeSet::new(),
            providers: BTreeSet::new(),
            every_provider: false,
            org_warp: false,
        }
    }
}

// Emails.

/// The addresses of `--email`, validated and in lower case.
pub(crate) fn emails(given: &[String]) -> Result<BTreeSet<String>> {
    ensure!(!given.is_empty(), "`--email` is required: who may log in");
    given
        .iter()
        .map(|email| {
            ensure!(
                is_email(email),
                "an `--email` is not a plain email address (letters, digits and . _ % + - \
                 before the @, and a domain)"
            );
            Ok(email.to_ascii_lowercase())
        })
        .collect()
}

fn is_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._%+-".contains(&byte));
    let label = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    local_ok && domain.contains('.') && domain.split('.').all(label)
}

/// `me@example.com` as `m***@example.com`.
pub(crate) fn mask_email(email: &str) -> String {
    let (local, domain) = email.split_once('@').unwrap_or((email, ""));
    let first = local.chars().next().map_or_default(String::from);
    format!("{first}***@{domain}")
}

/// `text` with every email address in it masked, for names that come from
/// Cloudflare or the user, such as a login method named after an address.
pub(crate) fn mask_emails(text: &str) -> String {
    let in_address = |c: char| c.is_ascii_alphanumeric() || "._%+-@".contains(c);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(in_address) {
        out.push_str(&rest[..start]);
        let word = &rest[start..];
        let end = word.find(|c: char| !in_address(c)).unwrap_or(word.len());
        let token = &word[..end];
        if token.contains('@') {
            out.push_str(&mask_email(token));
        } else {
            out.push_str(token);
        }
        rest = &word[end..];
    }
    out.push_str(rest);
    out
}

// Login methods.

/// The providers that `--login` names, by name or type, or all of them.
pub(crate) fn select_providers(all: &[Provider], logins: &[String]) -> Result<Vec<Provider>> {
    ensure!(
        !all.is_empty(),
        "the Cloudflare account has no login method; add one in Cloudflare Zero Trust \
         (Settings, Authentication), such as One-time PIN"
    );
    if logins.is_empty() {
        return Ok(all.to_vec());
    }
    logins
        .iter()
        .map(|login| one_provider(all, login))
        .collect()
}

fn one_provider(all: &[Provider], login: &str) -> Result<Provider> {
    let matches: Vec<&Provider> = all
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(login) || p.kind.eq_ignore_ascii_case(login))
        .collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        found => {
            let names: Vec<String> = all
                .iter()
                .map(|p| mask_emails(&format!("`{}` ({})", p.name, p.kind)))
                .collect();
            let how = if found.is_empty() {
                "no"
            } else {
                "more than one"
            };
            bail!(
                "`--login {}` matches {how} login method; the account has {}",
                mask_emails(login),
                names.join(", ")
            )
        }
    }
}

// Dockflare groups.

/// Dockflare's own groups, which holo never uses for the UI route.
const SYSTEM_GROUPS: [&str; 2] = ["public-default-bypass", "authenticated-default"];

/// `--group` names a group the user made: lowercase letters, digits and
/// `-`, as Dockflare's UI allows.
pub(crate) fn check_group_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
        "`--group` takes a Dockflare group ID: lowercase letters, digits and -"
    );
    ensure!(
        !SYSTEM_GROUPS.contains(&id),
        "`{id}` is one of Dockflare's own groups; make a group with your emails in Dockflare's \
         UI (Access Policies) and pass its ID"
    );
    Ok(())
}

/// Checks the group's policies, as Dockflare will apply them, and returns
/// the login methods they choose: the ones they require, or every one.
pub(crate) fn check_group(
    group: &str,
    policies: &[Policy],
    emails: &BTreeSet<String>,
    all: &[Provider],
) -> Result<Vec<Provider>> {
    let ids: BTreeSet<String> = all.iter().map(|p| p.id.clone()).collect();
    let what = format!("the Dockflare group `{group}`");
    ensure!(
        !policies.is_empty(),
        "{what} has no policy that allows anyone"
    );
    for policy in policies {
        check_group_policy(&what, policy, &ids)?;
    }
    ensure!(
        admits_exactly(policies, emails, &ids),
        "{what} admits other people than exactly the given emails; change it in Dockflare's UI"
    );
    let required: BTreeSet<&String> = policies
        .iter()
        .flat_map(|policy| &policy.require)
        .filter_map(|rule| match rule {
            Rule::LoginMethod(id) => Some(id),
            _ => None,
        })
        .collect();
    if required.is_empty() {
        return select_providers(all, &[]);
    }
    Ok(all
        .iter()
        .filter(|p| required.contains(&p.id))
        .cloned()
        .collect())
}

fn check_group_policy(what: &str, policy: &Policy, ids: &BTreeSet<String>) -> Result<()> {
    let decision = policy.decision.as_str();
    ensure!(
        decision == "allow",
        "{what} has a policy with {}; holo supports only groups that allow the given emails",
        known(decision, &DECISIONS, "decision")
    );
    if let Some(rule) = policy
        .include
        .iter()
        .find(|rule| !matches!(rule, Rule::Email(_)))
    {
        bail!(
            "{what} includes {}; holo supports only email addresses there",
            kind(rule)
        );
    }
    ensure!(
        !policy.excluded,
        "{what} has exclude rules; holo supports only groups without them"
    );
    ensure!(
        policy.require.len() <= 1,
        "{what} requires two login methods in one policy, so nobody could log in; choose one"
    );
    if let Some(rule) = policy.require.first() {
        ensure!(
            matches!(rule, Rule::LoginMethod(id) if ids.contains(id)),
            "{what} requires {}, which is not a login method of this account",
            kind(rule)
        );
    }
    Ok(())
}

/// Decisions and rule kinds that may be named in an error. Any other value
/// comes from a file or an API and may hold anything, so it is not shown.
const DECISIONS: [&str; 5] = ["allow", "deny", "bypass", "non_identity", "block"];
const RULE_KINDS: [&str; 12] = [
    "email",
    "email_domain",
    "email_list",
    "everyone",
    "group",
    "ip",
    "ip_list",
    "geo",
    "login_method",
    "service_token",
    "any_valid_service_token",
    "device_posture",
];

/// "the decision \`bypass\`" for a known value, else "an unknown decision".
fn known(value: &str, names: &[&str], what: &str) -> String {
    if names.contains(&value) {
        format!("the {what} `{value}`")
    } else {
        format!("an unknown {what}")
    }
}

fn kind(rule: &Rule) -> String {
    match rule {
        Rule::Email(_) => known("email", &RULE_KINDS, "rule"),
        Rule::Everyone => known("everyone", &RULE_KINDS, "rule"),
        Rule::LoginMethod(_) => known("login_method", &RULE_KINDS, "rule"),
        Rule::Other(kind) => known(kind, &RULE_KINDS, "rule"),
    }
}

/// The route's rule in Dockflare's state must take its policy from the
/// labels, and any application it names must be `exact`, the one holo
/// accepted, or none that exists: Dockflare updates that application.
pub(crate) fn check_rule(
    rule: Option<&RouteRule>,
    exact: Option<&str>,
    listed: &BTreeSet<String>,
    hostname: &str,
) -> Result<()> {
    let Some(rule) = rule else {
        return Ok(());
    };
    ensure!(
        !rule.ui_override,
        "the policy of {hostname} was set in Dockflare's UI, so Dockflare ignores its labels; \
         revert it to the labels in Dockflare's UI first"
    );
    if let Some(id) = rule.app_id.as_deref() {
        ensure!(
            exact == Some(id) || !listed.contains(id),
            "Dockflare's rule for {hostname} names the Access application {id}, which does not \
             cover {hostname}; Dockflare would change it, so fix the rule in Dockflare first"
        );
    }
    Ok(())
}

/// Whether Dockflare applied the group `group` to the application `app_id`.
pub(crate) fn group_applied(rule: Option<&RouteRule>, group: &str, app_id: &str) -> bool {
    rule.is_some_and(|rule| {
        rule.policy_type == "group"
            && rule.groups == [group]
            && rule.app_id.as_deref() == Some(app_id)
            && !rule.ui_override
    })
}

/// The parts of the group's policies that decide who gets in, without
/// names that Dockflare may rewrite.
pub(crate) fn policy_rules(policies: &[Policy]) -> Vec<(&str, &[Rule], &[Rule], bool)> {
    policies
        .iter()
        .map(|p| {
            (
                p.decision.as_str(),
                p.include.as_slice(),
                p.require.as_slice(),
                p.excluded,
            )
        })
        .collect()
}

// Classification.

/// How an application covers the route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Cover {
    /// The hostname itself.
    Exact,
    /// `*.<public_domain>`.
    Backstop,
    /// Both the hostname and the wildcard, which holo does not support.
    Both,
    /// Another wildcard pattern that matches the hostname.
    OtherWildcard,
    /// A path of the hostname or of the wildcard.
    Path,
}

/// The host patterns and paths that count for `app`: its public
/// destinations, its `domain`, and without destinations its legacy domains.
pub(crate) fn patterns(app: &App) -> Vec<&str> {
    let mut all: Vec<&str> = app.destinations.iter().map(|d| d.uri.as_str()).collect();
    if !app.domain.is_empty() {
        all.push(&app.domain);
    }
    if app.destinations.is_empty() {
        all.extend(app.legacy_domains.iter().map(String::as_str));
    }
    all
}

/// How `app` covers the route, if at all. Bookmarks cover nothing.
pub(crate) fn cover(app: &App, target: &Target) -> Option<Cover> {
    if app.kind == "bookmark" {
        return None;
    }
    let covers: BTreeSet<Cover> = patterns(app)
        .into_iter()
        .filter_map(|pattern| cover_of(pattern, target))
        .collect();
    let strongest = covers.last().copied()?;
    if strongest == Cover::Backstop && covers.contains(&Cover::Exact) {
        return Some(Cover::Both);
    }
    Some(strongest)
}

fn cover_of(pattern: &str, target: &Target) -> Option<Cover> {
    let (host, path) = pattern.split_once('/').unwrap_or((pattern, ""));
    let host = host.to_ascii_lowercase();
    let with_path = !path.is_empty();
    if host == target.hostname || host == target.wildcard {
        return Some(match (with_path, host == target.hostname) {
            (true, _) => Cover::Path,
            (false, true) => Cover::Exact,
            (false, false) => Cover::Backstop,
        });
    }
    if !host.contains('*') || !glob(&host, &target.hostname) {
        return None;
    }
    Some(if with_path {
        Cover::Path
    } else {
        Cover::OtherWildcard
    })
}

/// Whether `pattern` matches `host`, where `*` matches characters other
/// than a dot.
fn glob(pattern: &str, host: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == host,
        Some((head, tail)) => {
            let Some(rest) = host.strip_prefix(head) else {
                return false;
            };
            (0..=rest.len())
                .take_while(|&end| !rest[..end].contains('.'))
                .any(|end| glob(tail, &rest[end..]))
        }
    }
}

// Policies.

/// Some policy allows, and every one is either:
/// - an `allow` that includes only email rules, excludes nothing, and
///   requires at most one login method, which is one of `providers`;
/// - a `deny` that includes only everyone, after every `allow` by
///   precedence, which each policy must then have.
///
/// The addresses of the `allow` policies are exactly `emails`.
pub(crate) fn admits_exactly(
    policies: &[Policy],
    emails: &BTreeSet<String>,
    providers: &BTreeSet<String>,
) -> bool {
    let (allows, denies): (Vec<&Policy>, Vec<&Policy>) = policies
        .iter()
        .partition(|policy| policy.decision == "allow");
    let mut seen = BTreeSet::new();
    for policy in &allows {
        if !exact_allow(policy, providers) {
            return false;
        }
        seen.extend(policy.include.iter().filter_map(|rule| match rule {
            Rule::Email(email) => Some(email.to_ascii_lowercase()),
            _ => None,
        }));
    }
    !allows.is_empty()
        && denies.iter().all(|policy| deny_everyone(policy))
        && denies_last(&allows, &denies)
        && &seen == emails
}

/// [`admits_exactly`] without `require` rules or `deny` policies: the
/// form of a backstop that holo created.
fn admits_exactly_strict(policies: &[Policy], emails: &BTreeSet<String>) -> bool {
    policies
        .iter()
        .all(|policy| policy.decision == "allow" && policy.require.is_empty())
        && admits_exactly(policies, emails, &BTreeSet::new())
}

fn exact_allow(policy: &Policy, providers: &BTreeSet<String>) -> bool {
    let login = |rule: &Rule| matches!(rule, Rule::LoginMethod(id) if providers.contains(id));
    !policy.excluded
        && !policy.include.is_empty()
        && policy
            .include
            .iter()
            .all(|rule| matches!(rule, Rule::Email(_)))
        && policy.require.len() <= 1
        && policy.require.iter().all(login)
}

fn deny_everyone(policy: &Policy) -> bool {
    policy.decision == "deny"
        && policy.include == [Rule::Everyone]
        && policy.require.is_empty()
        && !policy.excluded
}

/// Each deny runs after every allow. Without denies the order does not
/// matter; with them, every policy needs a precedence.
fn denies_last(allows: &[&Policy], denies: &[&Policy]) -> bool {
    if denies.is_empty() {
        return true;
    }
    let order = |list: &[&Policy]| -> Option<Vec<i64>> {
        list.iter().map(|policy| policy.precedence).collect()
    };
    match (order(allows), order(denies)) {
        (Some(allows), Some(denies)) => allows
            .iter()
            .all(|allow| denies.iter().all(|deny| allow < deny)),
        _ => false,
    }
}

/// Some policy allows, every one allows or denies, and each allow includes
/// only email rules for addresses in `emails`. Exclude and require rules
/// only narrow, so they are ignored.
pub(crate) fn admits_only(policies: &[Policy], emails: &BTreeSet<String>) -> bool {
    let allows = |policy: &Policy| {
        !policy.include.is_empty()
            && policy.include.iter().all(
                |rule| matches!(rule, Rule::Email(email) if emails.contains(&email.to_ascii_lowercase())),
            )
    };
    policies.iter().any(|policy| policy.decision == "allow")
        && policies
            .iter()
            .all(|policy| match policy.decision.as_str() {
                "allow" => allows(policy),
                "deny" => true,
                _ => false,
            })
}

// Applications.

/// A covering application with its policies.
#[derive(Debug, Clone)]
pub(crate) struct Covered {
    pub(crate) app: App,
    pub(crate) cover: Cover,
    pub(crate) policies: Vec<Policy>,
}

/// What a scan found, by application ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Scan {
    pub(crate) backstop: Option<String>,
    pub(crate) exact: Option<String>,
    /// The exact application is Dockflare's own and does not match yet,
    /// such as the public one of the template's route. Dockflare replaces
    /// its policies once the route's labels change.
    pub(crate) pending: bool,
}

/// Applies every stop rule, and returns the backstop and the exact
/// application. Fails naming the application that stops the setup.
pub(crate) fn scan(covered: &[Covered], target: &Target) -> Result<Scan> {
    for item in covered {
        check_cover(item)?;
        check_common(&item.app, target)?;
    }
    let backstop = only_one(covered, Cover::Backstop, &target.wildcard)?;
    if let Some(item) = backstop {
        check_backstop(item, target)?;
    }
    let exact = only_one(covered, Cover::Exact, &target.hostname)?;
    let pending = exact.map_or(Ok(false), |item| pending_exact(item, target))?;
    Ok(Scan {
        backstop: backstop.map(|item| item.app.id.clone()),
        exact: exact.map(|item| item.app.id.clone()),
        pending,
    })
}

fn name(app: &App) -> String {
    format!("the Access application `{}`", mask_emails(&app.name))
}

fn check_cover(item: &Covered) -> Result<()> {
    let what = name(&item.app);
    let list = patterns(&item.app).join(", ");
    match item.cover {
        Cover::Path => bail!(
            "{what} covers a path of the route ({list}); holo supports no path application \
             there, so remove it first"
        ),
        Cover::OtherWildcard => {
            bail!("{what} covers the route through another wildcard ({list}); remove it first")
        }
        Cover::Both => {
            bail!("{what} covers both the route and the wildcard ({list}); remove it first")
        }
        Cover::Exact | Cover::Backstop => Ok(()),
    }
}

fn check_common(app: &App, target: &Target) -> Result<()> {
    let what = name(app);
    ensure!(
        app.kind == "self_hosted",
        "{what} covers the route but is of type `{}`, not self-hosted; remove it first",
        app.kind
    );
    ensure!(
        !app.destinations.iter().any(|d| d.public_override),
        "{what} makes a path public with a destination override; remove the override first"
    );
    ensure!(
        !app.preflight_bypass,
        "{what} lets OPTIONS requests through without a login; turn that off first"
    );
    ensure!(
        !app.warp.unwrap_or(target.org_warp),
        "{what} accepts a WARP session as a login; turn that off first"
    );
    Ok(())
}

fn only_one<'a>(covered: &'a [Covered], cover: Cover, host: &str) -> Result<Option<&'a Covered>> {
    let found: Vec<&Covered> = covered.iter().filter(|item| item.cover == cover).collect();
    if let [first, second, ..] = found.as_slice() {
        bail!(
            "{} and {} both cover {host}; keep one",
            name(&first.app),
            name(&second.app)
        );
    }
    Ok(found.first().copied())
}

fn same_providers(app: &App, target: &Target) -> bool {
    app.allowed_idps.iter().cloned().collect::<BTreeSet<_>>() == target.providers
}

/// The application for the hostname offers only chosen login methods: a
/// subset of them, or every one (an empty list) while all are chosen. And
/// it offers each login method that one of its `allow` policies requires.
pub(crate) fn offers(item: &Covered, target: &Target) -> bool {
    let offered: BTreeSet<&String> = item.app.allowed_idps.iter().collect();
    let required_offered = item
        .policies
        .iter()
        .filter(|policy| policy.decision == "allow")
        .flat_map(|policy| &policy.require)
        .all(|rule| match rule {
            Rule::LoginMethod(id) => offered.is_empty() || offered.contains(id),
            _ => true,
        });
    only_chosen(&item.app, target) && required_offered
}

/// The application offers only chosen login methods: a non-empty subset of
/// them, or every one (an empty list) while all are chosen.
fn only_chosen(app: &App, target: &Target) -> bool {
    if app.allowed_idps.is_empty() {
        target.every_provider
    } else {
        app.allowed_idps
            .iter()
            .all(|id| target.providers.contains(id))
    }
}

fn check_backstop(item: &Covered, target: &Target) -> Result<()> {
    let what = name(&item.app);
    ensure!(
        admits_only(&item.policies, &target.emails),
        "{what} for {} lets in visitors other than the given emails, or without a login; \
         fix its policies or delete it first",
        target.wildcard
    );
    ensure!(
        only_chosen(&item.app, target),
        "{what} for {} offers login methods other than the chosen ones; change them or \
         delete it first",
        target.wildcard
    );
    Ok(())
}

/// An exact application must already be what the run makes.
/// Checks the exact application. Gives `true` for Dockflare's own
/// application of the route that does not match yet, which Dockflare
/// replaces from the new labels; any other mismatch fails.
fn pending_exact(item: &Covered, target: &Target) -> Result<bool> {
    let Err(err) = check_exact(item, target) else {
        return Ok(false);
    };
    let app = &item.app;
    if only_host(app, target) && app.name == format!("DockFlare-{}", target.hostname) {
        return Ok(true);
    }
    Err(err)
}

/// The application covers the route's hostname and nothing else.
fn only_host(app: &App, target: &Target) -> bool {
    app.destinations.len() == 1
        && app.destinations[0]
            .uri
            .eq_ignore_ascii_case(&target.hostname)
        && app.domain.eq_ignore_ascii_case(&target.hostname)
}

fn check_exact(item: &Covered, target: &Target) -> Result<()> {
    let app = &item.app;
    let reason = if !only_host(app, target) {
        "has destinations other than the route"
    } else if !offers(item, target) {
        "offers other login methods than the chosen ones, or not one that a policy requires"
    } else if !admits_exactly(&item.policies, &target.emails, &target.providers) {
        "admits other people than exactly the given emails"
    } else {
        return Ok(());
    };
    bail!(
        "{} for {} {reason}; holo changes no existing application, so delete it first",
        name(app),
        target.hostname
    )
}

/// The checks of a new backstop: it is the one candidate, with the
/// returned ID, and exactly what holo asked for.
pub(crate) fn check_new_backstop(
    found: &Scan,
    covered: &[Covered],
    id: &str,
    target: &Target,
) -> Result<()> {
    let item = covered
        .iter()
        .find(|item| item.app.id == id && found.backstop.as_deref() == Some(id));
    let Some(item) = item else {
        bail!(
            "the new wildcard application {id} is missing from Cloudflare's list; it may exist, so check the Access applications"
        );
    };
    let app = &item.app;
    let exact = app.destinations.len() == 1
        && app.destinations[0]
            .uri
            .eq_ignore_ascii_case(&target.wildcard)
        && app.domain.eq_ignore_ascii_case(&target.wildcard);
    ensure!(
        exact
            && same_providers(app, target)
            && admits_exactly_strict(&item.policies, &target.emails),
        "the new wildcard application {id} differs from what holo created; check it in the \
         Access applications"
    );
    Ok(())
}

/// After the deployment: the expected application's ID once it is there
/// and matches, `None` while it is missing, an error on any conflict.
/// `before` is the scan from before the deployment.
pub(crate) fn dockflare_app_ready(
    before: &Scan,
    covered: &[Covered],
    target: &Target,
) -> Result<Option<String>> {
    let now = scan(covered, target)?;
    if now.pending {
        // Only an application that was pending before the run may still
        // wait for Dockflare; a new one that does not match is a conflict.
        if !before.pending {
            let item = covered
                .iter()
                .find(|item| Some(&item.app.id) == now.exact.as_ref());
            if let Some(item) = item {
                check_exact(item, target)?;
            }
        }
        return Ok(None);
    }
    let Some(id) = now.exact else {
        return Ok(None);
    };
    if let (Some(expected), false) = (&before.exact, before.pending) {
        ensure!(
            &id == expected,
            "another Access application now covers {}; expected the one checked before",
            target.hostname
        );
        return Ok(Some(id));
    }
    let app = covered
        .iter()
        .find(|item| item.app.id == id)
        .map(|item| &item.app);
    let expected_name = format!("DockFlare-{}", target.hostname);
    ensure!(
        app.is_some_and(|app| app.name == expected_name),
        "an Access application that Dockflare did not name covers {}",
        target.hostname
    );
    Ok(Some(id))
}

// Labels.

/// Where the route's policy comes from.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Policies<'a> {
    /// A custom rule for the given emails, offering these providers.
    Custom(&'a [Provider]),
    /// The Dockflare group with this ID.
    Group(&'a str),
}

/// The five route labels, in the order of [`ROUTE_LABELS`].
pub(crate) fn route_labels(target: &Target, policies: Policies<'_>) -> Vec<(String, String)> {
    let values = match policies {
        Policies::Custom(providers) => {
            let include: Vec<String> = target
                .emails
                .iter()
                .map(|email| format!(r#"{{"email":{{"email":{}}}}}"#, Value::from(email.as_str())))
                .collect();
            let rules = format!(
                r#"[{{"name":"holo-owner","decision":"allow","include":[{}]}}]"#,
                include.join(",")
            );
            let ids: Vec<&str> = providers.iter().map(|p| p.id.as_str()).collect();
            [
                "true".to_owned(),
                String::new(),
                "custom".to_owned(),
                rules,
                ids.join(","),
            ]
        }
        Policies::Group(id) => [
            "true".to_owned(),
            id.to_owned(),
            String::new(),
            String::new(),
            String::new(),
        ],
    };
    ROUTE_LABELS
        .iter()
        .map(|key| (*key).to_owned())
        .zip(values)
        .collect()
}

/// Fails when a local label is a `dockflare.*` label other than the five.
pub(crate) fn check_local_labels<'a>(keys: impl IntoIterator<Item = &'a str>) -> Result<()> {
    for key in keys {
        ensure!(
            !key.starts_with("dockflare.") || ROUTE_LABELS.contains(&key),
            "compose.local.yml sets `{key}`; holo docker access supports only the template's \
             route, so remove it first"
        );
    }
    Ok(())
}

/// The labels the service must resolve to: the template's, with the five
/// applied.
pub(crate) fn expected_labels(
    service: &str,
    target: &Target,
    route: &[(String, String)],
) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        ("dockflare.hostname".to_owned(), target.hostname.clone()),
        (
            "dockflare.service".to_owned(),
            format!("http://{service}:{UI_PORT}"),
        ),
    ]);
    labels.extend(route.iter().cloned());
    labels
}

/// Checks the resolved Compose configuration: the service's Dockflare
/// labels, its published UI port, and that no other service routes to it.
pub(crate) fn check_resolved(
    config: &Value,
    service: &str,
    expected: &BTreeMap<String, String>,
) -> Result<()> {
    let services = config.get("services").and_then(Value::as_object);
    let Some(own) = services.and_then(|all| all.get(service)) else {
        bail!("the resolved configuration has no service `{service}`");
    };
    check_own_labels(own, service, expected)?;
    check_ports(own, service)?;
    let names = names(own, service);
    for (other, value) in services.into_iter().flatten() {
        if other != service {
            check_other(other, value, &names)?;
        }
    }
    Ok(())
}

fn dockflare_labels(service: &Value) -> BTreeMap<String, String> {
    service
        .get("labels")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.starts_with("dockflare."))
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_owned()))
        .collect()
}

fn check_own_labels(own: &Value, service: &str, expected: &BTreeMap<String, String>) -> Result<()> {
    let actual = dockflare_labels(own);
    let differ = actual
        .keys()
        .chain(expected.keys())
        .find(|key| actual.get(*key) != expected.get(*key));
    if let Some(key) = differ {
        bail!(
            "the resolved `{service}` service has an unexpected `{key}` label; holo docker \
             access supports only the template's route, so remove it from the stack's files"
        );
    }
    Ok(())
}

/// With `--group`: the service keeps its state in `dir`, bound to
/// `/app/data`, at the default path, so holo read the state Dockflare uses.
pub(crate) fn check_state_mount(config: &Value, service: &str, dir: &Path) -> Result<()> {
    let own = config.get("services").and_then(|all| all.get(service));
    let env = own.and_then(|own| own.get("environment"));
    ensure!(
        env.and_then(|env| env.get("STATE_FILE_PATH")).is_none(),
        "the `{service}` service sets STATE_FILE_PATH; holo docker access --group reads \
         Dockflare's state only at its default path, so remove it first"
    );
    let volumes: Vec<&Value> = own
        .and_then(|own| own.get("volumes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|volume| {
            volume
                .get("target")
                .and_then(Value::as_str)
                .is_some_and(in_data)
        })
        .collect();
    let source = match volumes.as_slice() {
        [only]
            if only.get("type").and_then(Value::as_str) == Some("bind")
                && only.get("target").and_then(Value::as_str) == Some(DATA_TARGET) =>
        {
            only.get("source").and_then(Value::as_str)
        }
        _ => None,
    };
    ensure!(
        source.is_some_and(|source| Path::new(source) == dir),
        "the `{service}` service does not bind {} to {DATA_TARGET} alone, where holo reads \
         Dockflare's state; keep the template's volume, and mount nothing else there",
        dir.display()
    );
    let tmpfs = own.and_then(|own| own.get("tmpfs"));
    let tmpfs_paths: Vec<&str> = match tmpfs {
        Some(Value::String(path)) => vec![path.as_str()],
        Some(Value::Array(paths)) => paths.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let shadowed = tmpfs_paths
        .iter()
        .any(|path| in_data(path.split(':').next().unwrap_or(path)))
        || own.is_some_and(|own| own.get("volumes_from").is_some());
    ensure!(
        !shadowed,
        "the `{service}` service mounts more over {DATA_TARGET}, so Dockflare may read another \
         state than holo; remove that mount first"
    );
    Ok(())
}

/// Whether a container path is Dockflare's data directory or inside it.
fn in_data(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    path == DATA_TARGET || path.starts_with(&format!("{DATA_TARGET}/"))
}

fn check_ports(own: &Value, service: &str) -> Result<()> {
    let ports = own.get("ports").and_then(Value::as_array);
    for port in ports.into_iter().flatten() {
        if port.get("target").and_then(Value::as_u64) != Some(UI_PORT) {
            continue;
        }
        let host = port
            .get("host_ip")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0.0");
        ensure!(
            host == "127.0.0.1",
            "the `{service}` service publishes port {UI_PORT} on {host}; publish it only on \
             127.0.0.1"
        );
    }
    Ok(())
}

/// The names other containers reach the service by: its name, container
/// name and network aliases.
fn names(own: &Value, service: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::from([service.to_owned()]);
    if let Some(name) = own.get("container_name").and_then(Value::as_str) {
        names.insert(name.to_owned());
    }
    let networks = own.get("networks").and_then(Value::as_object);
    for network in networks.into_iter().flatten().map(|(_, value)| value) {
        let aliases = network.get("aliases").and_then(Value::as_array);
        names.extend(
            aliases
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    names
}

fn check_other(other: &str, value: &Value, names: &BTreeSet<String>) -> Result<()> {
    let names: BTreeSet<String> = names.iter().map(|name| dns_name(name)).collect();
    for (key, label) in dockflare_labels(value) {
        let routes = url_hosts(&label).any(|host| names.contains(&host));
        ensure!(
            !routes,
            "the service `{other}` routes to the Dockflare UI with its `{key}` label; remove \
             that route first"
        );
    }
    Ok(())
}

/// The host of each URL in `text`, after `//`: without user info or port,
/// in Docker's DNS form.
fn url_hosts(text: &str) -> impl Iterator<Item = String> + '_ {
    text.match_indices("//").map(move |(at, _)| {
        let rest = &text[at + 2..];
        let authority = rest
            .split(['/', '?', '#', '"', '\'', ' ', ',', ']', '}'])
            .next()
            .unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = host.split(':').next().unwrap_or_default();
        dns_name(host)
    })
}

/// A name as Docker's DNS compares it: without a trailing dot, ignoring
/// ASCII case.
fn dns_name(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
pub(crate) mod tests {
    use holo_cloudflare::Destination;
    use serde_json::json;

    use super::*;

    const HOST: &str = "dockflare.example.com";
    const WILD: &str = "*.example.com";

    pub(crate) fn target() -> Target {
        let mut target = Target::new("dockflare", "example.com");
        target.emails = BTreeSet::from(["me@example.com".to_owned()]);
        target.providers = BTreeSet::from(["idp-1".to_owned()]);
        target
    }

    pub(crate) fn app(name: &str, uris: &[&str], domain: &str) -> App {
        App {
            id: format!("id-{name}"),
            name: name.to_owned(),
            kind: "self_hosted".to_owned(),
            domain: domain.to_owned(),
            destinations: uris
                .iter()
                .map(|uri| Destination {
                    uri: (*uri).to_owned(),
                    public_override: false,
                })
                .collect(),
            preflight_bypass: false,
            allowed_idps: vec!["idp-1".to_owned()],
            legacy_domains: Vec::new(),
            warp: None,
        }
    }

    pub(crate) fn allow(emails: &[&str]) -> Policy {
        Policy {
            name: "p".to_owned(),
            decision: "allow".to_owned(),
            include: emails
                .iter()
                .map(|e| Rule::Email((*e).to_owned()))
                .collect(),
            require: Vec::new(),
            excluded: false,
            precedence: None,
        }
    }

    /// A `deny` policy that includes everyone, as Dockflare adds it.
    pub(crate) fn deny_all(precedence: Option<i64>) -> Policy {
        Policy {
            decision: "deny".to_owned(),
            include: vec![Rule::Everyone],
            precedence,
            ..allow(&[])
        }
    }

    pub(crate) fn covered(app: App, policies: Vec<Policy>) -> Covered {
        let cover = cover(&app, &target()).unwrap();
        Covered {
            app,
            cover,
            policies,
        }
    }

    fn error(result: Result<Scan>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn validates_and_masks_emails() {
        let given = [
            "Me@Example.com".to_owned(),
            "a.b+c@mail.example.org".to_owned(),
        ];
        let found = emails(&given).unwrap();
        assert!(found.contains("me@example.com"));
        for bad in [
            "a$b@example.com",
            "me@example",
            "me example@example.com",
            "@example.com",
            "mé@example.com",
            "\"a\"@example.com",
        ] {
            let err = emails(&[bad.to_owned()]).unwrap_err().to_string();
            assert!(!err.contains(bad), "{err}");
        }
        assert!(
            emails(&[])
                .unwrap_err()
                .to_string()
                .contains("`--email` is required")
        );
        assert_eq!(mask_email("me@example.com"), "m***@example.com");
        assert_eq!(
            mask_emails("`me@example.com` (google), you@example.org's"),
            "`m***@example.com` (google), y***@example.org's"
        );
        assert_eq!(mask_emails("plain name"), "plain name");
    }

    #[test]
    fn selects_login_methods() {
        let all = [
            Provider {
                id: "g".to_owned(),
                name: "Google".to_owned(),
                kind: "google".to_owned(),
            },
            Provider {
                id: "o".to_owned(),
                name: "One-time PIN".to_owned(),
                kind: "onetimepin".to_owned(),
            },
            Provider {
                id: "g2".to_owned(),
                name: "Work".to_owned(),
                kind: "google".to_owned(),
            },
        ];
        assert_eq!(select_providers(&all, &[]).unwrap().len(), 3);
        assert_eq!(
            select_providers(&all, &["one-time pin".to_owned()]).unwrap()[0].id,
            "o"
        );
        assert_eq!(
            select_providers(&all, &["WORK".to_owned()]).unwrap()[0].id,
            "g2"
        );
        let err = select_providers(&all, &["google".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("more than one") && err.contains("`Work` (google)"),
            "{err}"
        );
        let err = select_providers(&all, &["github".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches no login method"), "{err}");
        assert!(
            select_providers(&[], &[])
                .unwrap_err()
                .to_string()
                .contains("no login method")
        );
    }

    #[test]
    fn classifies_destinations() {
        let t = target();
        let cases = [
            (HOST, Some(Cover::Exact)),
            ("DockFlare.Example.com/", Some(Cover::Exact)),
            ("dockflare.example.com/admin", Some(Cover::Path)),
            (WILD, Some(Cover::Backstop)),
            ("*.example.com/api", Some(Cover::Path)),
            ("dock*.example.com", Some(Cover::OtherWildcard)),
            ("*flare.example.com/x", Some(Cover::Path)),
            ("*.*.com", Some(Cover::OtherWildcard)),
            ("other.example.com", None),
            ("*.other.example.com", None),
            ("*.com", None),
        ];
        for (uri, expected) in cases {
            assert_eq!(cover(&app("a", &[uri], ""), &t), expected, "{uri}");
        }
        assert_eq!(cover(&app("a", &[HOST, WILD], ""), &t), Some(Cover::Both));
        let mut bookmark = app("b", &[HOST], "");
        bookmark.kind = "bookmark".to_owned();
        assert_eq!(cover(&bookmark, &t), None);
    }

    #[test]
    fn counts_the_domain_and_legacy_domains() {
        let t = target();
        assert_eq!(
            cover(&app("a", &["other.example.com"], HOST), &t),
            Some(Cover::Exact)
        );
        let mut legacy = app("a", &[], "other.example.com");
        legacy.legacy_domains = vec![
            "other.example.com".to_owned(),
            "dockflare.example.com/api".to_owned(),
        ];
        assert_eq!(cover(&legacy, &t), Some(Cover::Path));
        let mut ignored = app("a", &["other.example.com"], "");
        ignored.legacy_domains = vec![HOST.to_owned()];
        assert_eq!(cover(&ignored, &t), None);
    }

    #[test]
    fn tests_policies_exactly() {
        let t = target();
        let exactly = |policies: &[Policy]| admits_exactly(policies, &t.emails, &t.providers);
        assert!(exactly(&[allow(&["ME@example.com"])]));
        assert!(!exactly(&[allow(&["me@example.com", "you@example.com"])]));
        assert!(!exactly(&[allow(&[])]));
        assert!(!exactly(&[]));
        let mut excluded = allow(&["me@example.com"]);
        excluded.excluded = true;
        assert!(!exactly(&[excluded]));
        let mut group = allow(&["me@example.com"]);
        group.include.push(Rule::Other("group".to_owned()));
        assert!(!exactly(&[group]));
        let mut deny = allow(&["me@example.com"]);
        deny.decision = "deny".to_owned();
        assert!(!exactly(&[allow(&["me@example.com"]), deny]));
    }

    fn login(ids: &[&str], precedence: Option<i64>) -> Policy {
        Policy {
            require: ids
                .iter()
                .map(|id| Rule::LoginMethod((*id).to_owned()))
                .collect(),
            precedence,
            ..allow(&["me@example.com"])
        }
    }

    #[test]
    fn tests_the_policies_of_a_dockflare_group() {
        let t = target();
        let exactly = |policies: &[Policy]| admits_exactly(policies, &t.emails, &t.providers);
        assert!(exactly(&[login(&["idp-1"], None)]));
        assert!(exactly(&[login(&["idp-1"], Some(1)), deny_all(Some(2))]));
        assert!(exactly(&[login(&[], Some(1)), deny_all(Some(2))]));
        // A login method that was not chosen, or two at once (Cloudflare
        // ANDs them, so nobody could log in).
        assert!(!exactly(&[login(&["idp-2"], None)]));
        assert!(!exactly(&[login(&["idp-1", "idp-1"], None)]));
        let mut other = login(&["idp-1"], None);
        other.require.push(Rule::Other("geo".to_owned()));
        assert!(!exactly(&[other]));
    }

    #[test]
    fn needs_each_deny_after_every_allow() {
        let t = target();
        let exactly = |policies: &[Policy]| admits_exactly(policies, &t.emails, &t.providers);
        // A deny that runs first, or whose order is unknown.
        assert!(!exactly(&[login(&["idp-1"], Some(2)), deny_all(Some(1))]));
        assert!(!exactly(&[login(&["idp-1"], None), deny_all(Some(2))]));
        assert!(!exactly(&[login(&["idp-1"], Some(1)), deny_all(None)]));
        // A deny with another rule, or denies alone.
        let mut narrow_deny = deny_all(Some(2));
        narrow_deny.require = vec![Rule::LoginMethod("idp-1".to_owned())];
        assert!(!exactly(&[login(&["idp-1"], Some(1)), narrow_deny]));
        assert!(!exactly(&[deny_all(Some(1))]));
    }

    #[test]
    fn keeps_the_new_backstop_strict() {
        let t = target();
        assert!(!admits_exactly_strict(
            &[login(&["idp-1"], None)],
            &t.emails
        ));
        assert!(!admits_exactly_strict(
            &[login(&[], Some(1)), deny_all(Some(2))],
            &t.emails
        ));
        assert!(admits_exactly_strict(
            &[allow(&["me@example.com"])],
            &t.emails
        ));
    }

    #[test]
    fn checks_the_login_methods_an_application_offers() {
        let mut t = target();
        t.providers = BTreeSet::from(["idp-1".to_owned(), "idp-2".to_owned()]);
        let with = |idps: &[&str], policies: Vec<Policy>| {
            let mut found = app("d", &[HOST], HOST);
            found.allowed_idps = idps.iter().map(|id| (*id).to_owned()).collect();
            covered(found, policies)
        };
        let me = || vec![allow(&["me@example.com"])];
        assert!(offers(&with(&["idp-1"], me()), &t));
        assert!(offers(&with(&["idp-1", "idp-2"], me()), &t));
        assert!(!offers(&with(&["idp-1", "idp-3"], me()), &t));
        assert!(!offers(&with(&[], me()), &t));
        t.every_provider = true;
        assert!(offers(&with(&[], me()), &t));
        let requires = |id: &str| {
            vec![Policy {
                require: vec![Rule::LoginMethod(id.to_owned())],
                ..allow(&["me@example.com"])
            }]
        };
        assert!(offers(&with(&["idp-2"], requires("idp-2")), &t));
        assert!(offers(&with(&[], requires("idp-2")), &t));
        assert!(!offers(&with(&["idp-1"], requires("idp-2")), &t));
    }

    #[test]
    fn tests_policies_only() {
        let emails = target().emails;
        let with = |decision: &str, include: Vec<Rule>| Policy {
            name: "p".to_owned(),
            decision: decision.to_owned(),
            include,
            require: vec![Rule::Other("x".to_owned())],
            excluded: true,
            precedence: None,
        };
        let me = || vec![Rule::Email("me@example.com".to_owned())];
        assert!(admits_only(&[with("allow", me())], &emails));
        assert!(admits_only(
            &[with("allow", me()), with("deny", vec![Rule::Everyone])],
            &emails
        ));
        for policies in [
            vec![with("bypass", me())],
            vec![with("non_identity", me())],
            vec![with("", me())],
            vec![with("allow", vec![Rule::Everyone])],
            vec![with("allow", vec![Rule::Other("group".to_owned())])],
            vec![with("allow", Vec::new())],
            vec![with(
                "allow",
                vec![Rule::Email("you@example.com".to_owned())],
            )],
            vec![with("deny", me())],
            Vec::new(),
        ] {
            assert!(!admits_only(&policies, &emails), "{policies:?}");
        }
    }

    #[test]
    fn stops_at_unsafe_applications() {
        let t = target();
        let me = || vec![allow(&["me@example.com"])];
        let err = error(scan(
            &[covered(app("p", &["dockflare.example.com/a"], ""), me())],
            &t,
        ));
        assert!(err.contains("`p` covers a path"), "{err}");
        let err = error(scan(
            &[covered(app("w", &["dock*.example.com"], ""), me())],
            &t,
        ));
        assert!(
            err.contains("`w` covers the route through another wildcard")
                && err.contains("dock*.example.com"),
            "{err}"
        );
        let mut ssh = app("s", &[HOST], HOST);
        ssh.kind = "ssh".to_owned();
        assert!(error(scan(&[covered(ssh, me())], &t)).contains("of type `ssh`"));
        let mut public = app("o", &[WILD], WILD);
        public.destinations[0].public_override = true;
        assert!(error(scan(&[covered(public, me())], &t)).contains("makes a path public"));
        let mut options = app("o", &[WILD], WILD);
        options.preflight_bypass = true;
        assert!(error(scan(&[covered(options, me())], &t)).contains("OPTIONS"));
        let two = [
            covered(app("a", &[WILD], WILD), me()),
            covered(app("b", &[WILD], WILD), me()),
        ];
        assert!(error(scan(&two, &t)).contains("`a` and the Access application `b` both cover"));
        let two = [
            covered(app("a", &[HOST], HOST), me()),
            covered(app("b", &[HOST], HOST), me()),
        ];
        assert!(error(scan(&two, &t)).contains("both cover dockflare.example.com"));
    }

    #[test]
    fn stops_at_warp_logins() {
        let me = || vec![allow(&["me@example.com"])];
        let mut t = target();
        let mut warp = app("w", &[WILD], WILD);
        warp.warp = Some(true);
        assert!(error(scan(&[covered(warp, me())], &t)).contains("WARP"));
        t.org_warp = true;
        assert!(error(scan(&[covered(app("w", &[WILD], WILD), me())], &t)).contains("WARP"));
        let mut off = app("w", &[WILD], WILD);
        off.warp = Some(false);
        assert!(scan(&[covered(off, me())], &t).is_ok());
    }

    #[test]
    fn accepts_a_safe_backstop() {
        let t = target();
        let found = scan(
            &[covered(
                app("w", &[WILD], WILD),
                vec![allow(&["me@example.com"])],
            )],
            &t,
        )
        .unwrap();
        assert_eq!(
            found,
            Scan {
                backstop: Some("id-w".to_owned()),
                exact: None,
                pending: false,
            }
        );

        let err = error(scan(
            &[covered(
                app("w", &[WILD], WILD),
                vec![allow(&["you@example.com"])],
            )],
            &t,
        ));
        assert!(
            err.contains("other than the given emails") && !err.contains("you@"),
            "{err}"
        );
        for idps in [vec![], vec!["idp-1".to_owned(), "idp-2".to_owned()]] {
            let mut every = app("w", &[WILD], WILD);
            every.allowed_idps = idps;
            let err = error(scan(
                &[covered(every, vec![allow(&["me@example.com"])])],
                &t,
            ));
            assert!(err.contains("other than the chosen ones"), "{err}");
        }
    }

    /// An empty `allowed_idps` offers every login method, which is safe
    /// only while every login method is chosen.
    #[test]
    fn accepts_a_backstop_with_every_login_method_while_all_are_chosen() {
        let mut t = target();
        let every = || {
            let mut found = app("w", &[WILD], WILD);
            found.allowed_idps = Vec::new();
            covered(found, vec![allow(&["me@example.com"])])
        };
        assert!(error(scan(&[every()], &t)).contains("other than the chosen ones"));
        t.every_provider = true;
        assert_eq!(
            scan(&[every()], &t).unwrap().backstop.as_deref(),
            Some("id-w")
        );
    }

    #[test]
    fn accepts_only_a_matching_exact_application() {
        let t = target();
        let me = || vec![allow(&["me@example.com"])];
        let found = scan(&[covered(app("d", &[HOST], HOST), me())], &t).unwrap();
        assert_eq!(found.exact.as_deref(), Some("id-d"));

        let mut second = app("d", &[HOST, "other.example.com"], HOST);
        second.id = "x".to_owned();
        assert!(
            error(scan(&[covered(second, me())], &t)).contains("destinations other than the route")
        );
        assert!(
            error(scan(
                &[covered(app("d", &[HOST], "other.example.com"), me())],
                &t
            ))
            .contains("destinations other")
        );
        let mut other_idps = app("d", &[HOST], HOST);
        other_idps.allowed_idps = vec!["idp-2".to_owned()];
        assert!(error(scan(&[covered(other_idps, me())], &t)).contains("other login methods"));
        let extra = vec![allow(&["me@example.com", "you@example.com"])];
        let err = error(scan(&[covered(app("d", &[HOST], HOST), extra)], &t));
        assert!(
            err.contains("delete it first") && !err.contains("you@"),
            "{err}"
        );
        let mut more = t;
        more.emails.insert("you@example.com".to_owned());
        assert!(
            error(scan(&[covered(app("d", &[HOST], HOST), me())], &more))
                .contains("admits other people")
        );
    }

    #[test]
    fn reads_back_the_new_backstop() {
        let t = target();
        let me = || vec![allow(&["me@example.com"])];
        let good = [covered(app("new", &[WILD], WILD), me())];
        let found = scan(&good, &t).unwrap();
        check_new_backstop(&found, &good, "id-new", &t).unwrap();
        assert!(
            check_new_backstop(&found, &good, "id-other", &t)
                .unwrap_err()
                .to_string()
                .contains("may exist")
        );

        let mut idps = app("new", &[WILD], WILD);
        idps.allowed_idps = vec!["idp-1".to_owned(), "idp-1".to_owned()];
        let list = [covered(
            idps,
            vec![allow(&["me@example.com", "me@example.com"])],
        )];
        check_new_backstop(&scan(&list, &t).unwrap(), &list, "id-new", &t).unwrap();
        let list = [covered(app("new", &[WILD, "x.example.com"], WILD), me())];
        assert!(
            check_new_backstop(&scan(&list, &t).unwrap(), &list, "id-new", &t)
                .unwrap_err()
                .to_string()
                .contains("differs")
        );
    }

    /// Dockflare's public application of the template's route.
    fn public_dockflare(name: &str, uris: &[&str]) -> Covered {
        let mut found = app(name, uris, HOST);
        found.allowed_idps = Vec::new();
        let bypass = Policy {
            decision: "bypass".to_owned(),
            include: vec![Rule::Everyone],
            ..allow(&[])
        };
        covered(found, vec![bypass])
    }

    #[test]
    fn waits_for_dockflare_to_replace_its_public_application() {
        let t = target();
        let public = public_dockflare(&format!("DockFlare-{HOST}"), &[HOST]);
        let found = scan(std::slice::from_ref(&public), &t).unwrap();
        assert!(found.pending, "{found:?}");
        assert_eq!(found.exact, Some(format!("id-DockFlare-{HOST}")));
        assert_eq!(
            dockflare_app_ready(&found, std::slice::from_ref(&public), &t).unwrap(),
            None
        );
        // A public application that appears only after the deployment is a
        // conflict at once.
        assert!(
            dockflare_app_ready(&Scan::default(), std::slice::from_ref(&public), &t)
                .unwrap_err()
                .to_string()
                .contains("delete it first")
        );
        let replaced = covered(
            app(&format!("DockFlare-{HOST}"), &[HOST], HOST),
            vec![allow(&["me@example.com"])],
        );
        assert_eq!(
            dockflare_app_ready(&found, &[replaced], &t).unwrap(),
            Some(format!("id-DockFlare-{HOST}"))
        );
    }

    #[test]
    fn refuses_other_public_applications_of_the_route() {
        let t = target();
        let other = public_dockflare("mine", &[HOST]);
        assert!(error(scan(&[other], &t)).contains("holo changes no existing application"));
        let wider = public_dockflare(&format!("DockFlare-{HOST}"), &[HOST, "x.example.com"]);
        assert!(error(scan(&[wider], &t)).contains("destinations other than the route"));
    }

    #[test]
    fn waits_for_dockflares_application() {
        let t = target();
        let me = || vec![allow(&["me@example.com"])];
        let backstop = covered(app("w", &[WILD], WILD), me());
        let none = Scan::default();
        assert_eq!(
            dockflare_app_ready(&none, std::slice::from_ref(&backstop), &t).unwrap(),
            None
        );
        let dockflare = covered(app(&format!("DockFlare-{HOST}"), &[HOST], HOST), me());
        assert_eq!(
            dockflare_app_ready(&none, &[backstop.clone(), dockflare.clone()], &t).unwrap(),
            Some(format!("id-DockFlare-{HOST}"))
        );
        let stranger = covered(app("mine", &[HOST], HOST), me());
        assert!(
            dockflare_app_ready(&none, std::slice::from_ref(&stranger), &t)
                .unwrap_err()
                .to_string()
                .contains("did not name")
        );

        let before = Scan {
            backstop: None,
            exact: Some("id-mine".to_owned()),
            pending: false,
        };
        assert_eq!(
            dockflare_app_ready(&before, &[stranger], &t)
                .unwrap()
                .as_deref(),
            Some("id-mine")
        );
        assert!(
            dockflare_app_ready(&before, &[dockflare], &t)
                .unwrap_err()
                .to_string()
                .contains("expected the one")
        );
        let conflict = covered(app("p", &["dockflare.example.com/api"], ""), me());
        assert!(dockflare_app_ready(&none, &[backstop, conflict], &t).is_err());
    }

    #[test]
    fn builds_the_route_labels() {
        let mut t = target();
        t.emails.insert("you@example.com".to_owned());
        let providers = [
            Provider {
                id: "idp-1".to_owned(),
                name: "Google".to_owned(),
                kind: "google".to_owned(),
            },
            Provider {
                id: "idp-2".to_owned(),
                name: "PIN".to_owned(),
                kind: "onetimepin".to_owned(),
            },
        ];
        let labels = route_labels(&t, Policies::Custom(&providers));
        assert_eq!(
            labels,
            [
                ("dockflare.enable".to_owned(), "true".to_owned()),
                ("dockflare.access.groups".to_owned(), String::new()),
                ("dockflare.access.policy".to_owned(), "custom".to_owned()),
                (
                    "dockflare.access.custom_rules".to_owned(),
                    r#"[{"name":"holo-owner","decision":"allow","include":[{"email":{"email":"me@example.com"}},{"email":{"email":"you@example.com"}}]}]"#.to_owned()
                ),
                ("dockflare.access.allowed_idps".to_owned(), "idp-1,idp-2".to_owned()),
            ]
        );
    }

    fn providers() -> Vec<Provider> {
        ["google", "onetimepin"]
            .iter()
            .enumerate()
            .map(|(i, kind)| Provider {
                id: format!("idp-{}", i + 1),
                name: (*kind).to_owned(),
                kind: (*kind).to_owned(),
            })
            .collect()
    }

    fn ids(found: &[Provider]) -> Vec<&str> {
        found.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn checks_the_group_id() {
        check_group_id("sso").unwrap();
        check_group_id("home-sso-2").unwrap();
        for bad in ["", "SSO", "a,b", "a b", "${X}", "a_b"] {
            assert!(check_group_id(bad).is_err(), "{bad}");
        }
        for system in SYSTEM_GROUPS {
            let err = check_group_id(system).unwrap_err().to_string();
            assert!(err.contains("Dockflare's own groups"), "{err}");
        }
    }

    #[test]
    fn chooses_the_login_methods_of_a_group() {
        let t = target();
        let all = providers();
        let found = check_group("sso", &[allow(&["me@example.com"])], &t.emails, &all).unwrap();
        assert_eq!(ids(&found), ["idp-1", "idp-2"]);
        let found = check_group("sso", &[login(&["idp-2"], None)], &t.emails, &all).unwrap();
        assert_eq!(ids(&found), ["idp-2"]);
        let both = [login(&["idp-1"], Some(1)), login(&["idp-2"], Some(2))];
        assert_eq!(
            ids(&check_group("sso", &both, &t.emails, &all).unwrap()),
            ["idp-1", "idp-2"]
        );
    }

    #[test]
    fn refuses_groups_that_admit_others() {
        let t = target();
        let all = providers();
        let refused = |policies: &[Policy]| {
            format!(
                "{:#}",
                check_group("sso", policies, &t.emails, &all).unwrap_err()
            )
        };
        let mut bypass = allow(&["me@example.com"]);
        bypass.decision = "bypass".to_owned();
        assert!(refused(&[bypass]).contains("the decision `bypass`"));
        let err = refused(&[allow(&["me@example.com", "you@example.com"])]);
        assert!(
            err.contains("other people") && !err.contains("you@"),
            "{err}"
        );
        let mut domain = allow(&["me@example.com"]);
        domain.include.push(Rule::Other("email_domain".to_owned()));
        assert!(refused(&[domain]).contains("the rule `email_domain`"));
        let mut excluded = allow(&["me@example.com"]);
        excluded.excluded = true;
        assert!(refused(&[excluded]).contains("exclude"));
        assert!(refused(&[login(&["idp-9"], None)]).contains("not a login method"));
        assert!(refused(&[login(&["idp-1", "idp-2"], None)]).contains("two login methods"));
        assert!(refused(&[]).contains("no policy"));
    }

    #[test]
    fn names_no_unknown_value_from_a_group() {
        let t = target();
        let refused = |policy: Policy| {
            let err = check_group("sso", &[policy], &t.emails, &providers()).unwrap_err();
            format!("{err:#}")
        };
        let mut odd = allow(&["me@example.com"]);
        odd.decision = "you@example.com".to_owned();
        let err = refused(odd);
        assert!(
            err.contains("an unknown decision") && !err.contains("you@"),
            "{err}"
        );
        let mut odd = allow(&["me@example.com"]);
        odd.include.push(Rule::Other("you@example.com".to_owned()));
        let err = refused(odd);
        assert!(
            err.contains("an unknown rule") && !err.contains("you@"),
            "{err}"
        );
    }

    #[test]
    fn checks_dockflares_rule_for_the_route() {
        let listed = BTreeSet::from(["app-1".to_owned(), "app-wiki".to_owned()]);
        let rule = |app: Option<&str>, ui_override| RouteRule {
            policy_type: "custom".to_owned(),
            groups: Vec::new(),
            app_id: app.map(str::to_owned),
            ui_override,
        };
        let check = |found: &RouteRule, exact| check_rule(Some(found), exact, &listed, HOST);
        check_rule(None, None, &listed, HOST).unwrap();
        check(&rule(None, false), None).unwrap();
        check(&rule(Some("app-1"), false), Some("app-1")).unwrap();
        check(&rule(Some("gone"), false), None).unwrap();
        let err = check(&rule(Some("app-wiki"), false), Some("app-1")).unwrap_err();
        assert!(err.to_string().contains("app-wiki"), "{err}");
        assert!(check(&rule(Some("app-1"), false), None).is_err());
        let err = check(&rule(None, true), None).unwrap_err();
        assert!(err.to_string().contains("Dockflare's UI"), "{err}");
    }

    #[test]
    fn tells_when_dockflare_applied_the_group() {
        let applied = RouteRule {
            policy_type: "group".to_owned(),
            groups: vec!["sso".to_owned()],
            app_id: Some("app-1".to_owned()),
            ui_override: false,
        };
        assert!(group_applied(Some(&applied), "sso", "app-1"));
        assert!(!group_applied(None, "sso", "app-1"));
        assert!(!group_applied(Some(&applied), "sso", "app-2"));
        assert!(!group_applied(Some(&applied), "other", "app-1"));
        let custom = RouteRule {
            policy_type: "custom".to_owned(),
            ..applied.clone()
        };
        assert!(!group_applied(Some(&custom), "sso", "app-1"));
        let two = RouteRule {
            groups: vec!["sso".to_owned(), "x".to_owned()],
            ..applied.clone()
        };
        assert!(!group_applied(Some(&two), "sso", "app-1"));
        let overridden = RouteRule {
            ui_override: true,
            ..applied
        };
        assert!(!group_applied(Some(&overridden), "sso", "app-1"));
    }

    #[test]
    fn compares_group_policies_without_names() {
        let mut renamed = allow(&["me@example.com"]);
        renamed.name = "Allow defined users".to_owned();
        assert_eq!(
            policy_rules(&[allow(&["me@example.com"])]),
            policy_rules(&[renamed])
        );
        assert_ne!(
            policy_rules(&[allow(&["me@example.com"])]),
            policy_rules(&[allow(&["me@example.com", "you@example.com"])])
        );
    }

    #[test]
    fn builds_the_group_labels() {
        let labels = route_labels(&target(), Policies::Group("sso"));
        let values: Vec<&str> = labels.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(values, ["true", "sso", "", "", ""]);
        let keys: Vec<&str> = labels.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ROUTE_LABELS);
    }

    #[test]
    fn checks_local_labels() {
        check_local_labels([
            "dockflare.enable",
            "dockflare.access.policy",
            "traefik.enable",
        ])
        .unwrap();
        for key in [
            "dockflare.hostname",
            "dockflare.0.hostname",
            "dockflare.access.group",
        ] {
            let err = check_local_labels([key]).unwrap_err().to_string();
            assert!(err.contains(&format!("`{key}`")), "{err}");
        }
    }

    fn resolved(own_labels: Value, others: &Value) -> Value {
        let mut services = json!({
            "dockflare": {
                "container_name": "dockflare",
                "labels": {},
                "networks": {"default": {"aliases": ["ui"]}},
                "ports": [{"target": 5000, "host_ip": "127.0.0.1", "published": "5000"}]
            }
        });
        services["dockflare"]["labels"] = own_labels;
        for (name, value) in others.as_object().unwrap() {
            services[name] = value.clone();
        }
        json!({"services": services})
    }

    fn expected() -> BTreeMap<String, String> {
        let t = target();
        let providers = [Provider {
            id: "idp-1".to_owned(),
            name: "G".to_owned(),
            kind: "google".to_owned(),
        }];
        expected_labels(
            "dockflare",
            &t,
            &route_labels(&t, Policies::Custom(&providers)),
        )
    }

    fn labels_value(extra: &[(&str, &str)]) -> Value {
        let mut labels = serde_json::Map::new();
        for (key, value) in expected() {
            labels.insert(key, Value::from(value));
        }
        labels.insert("holo.stack".to_owned(), Value::from("x"));
        for (key, value) in extra {
            labels.insert((*key).to_owned(), Value::from(*value));
        }
        Value::Object(labels)
    }

    #[test]
    fn checks_the_resolved_labels() {
        let ok = resolved(
            labels_value(&[]),
            &json!({"redis": {"labels": {"dockflare.service": "http://redis:6379"}}}),
        );
        check_resolved(&ok, "dockflare", &expected()).unwrap();

        let extra = resolved(
            labels_value(&[("dockflare.0.hostname", "admin.example.com")]),
            &json!({}),
        );
        let err = check_resolved(&extra, "dockflare", &expected())
            .unwrap_err()
            .to_string();
        assert!(err.contains("`dockflare.0.hostname`"), "{err}");

        let mut missing = labels_value(&[]);
        missing
            .as_object_mut()
            .unwrap()
            .remove("dockflare.access.allowed_idps");
        assert!(check_resolved(&resolved(missing, &json!({})), "dockflare", &expected()).is_err());
        assert!(check_resolved(&json!({"services": {}}), "dockflare", &expected()).is_err());
    }

    #[test]
    fn finds_other_routes_to_the_ui() {
        for target_url in [
            "http://ui:5000",
            "http://dockflare:5000",
            "https://dockflare/",
            "http://dockflare",
            "http://UI:5000",
            "http://Dockflare.:5000/",
            "http://user@ui:5000",
            r#"[{"service":"http://ui:5000"}]"#,
        ] {
            let other = json!({"side": {"labels": {"dockflare.service": target_url}}});
            let err = check_resolved(
                &resolved(labels_value(&[]), &other),
                "dockflare",
                &expected(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("`side`") && err.contains("`dockflare.service`"),
                "{target_url}: {err}"
            );
        }
        let near = json!({"side": {"labels": {
            "dockflare.service": "http://dockflare-redis:6379",
            "dockflare.hostname": "uix.example.com",
        }}});
        check_resolved(
            &resolved(labels_value(&[]), &near),
            "dockflare",
            &expected(),
        )
        .unwrap();
    }

    #[test]
    fn checks_the_state_mount() {
        let dir = Path::new("/srv/data/dockflare");
        let with = |volumes: Value, environment: Value| json!({"services": {"dockflare": {"volumes": volumes, "environment": environment}}});
        let bind =
            |source: &str| json!([{"type": "bind", "source": source, "target": "/app/data"}]);
        let ok = with(bind("/srv/data/dockflare"), json!({"TZ": "UTC"}));
        check_state_mount(&ok, "dockflare", dir).unwrap();
        let mut tmpfs = ok.clone();
        tmpfs["services"]["dockflare"]["tmpfs"] = json!(["/app/data/x:size=1m"]);
        let err = check_state_mount(&tmpfs, "dockflare", dir).unwrap_err();
        assert!(err.to_string().contains("mounts more"), "{err}");
        tmpfs["services"]["dockflare"]["tmpfs"] = json!(["/tmp"]);
        check_state_mount(&tmpfs, "dockflare", dir).unwrap();
        let mut from = ok.clone();
        from["services"]["dockflare"]["volumes_from"] = json!(["other"]);
        assert!(check_state_mount(&from, "dockflare", dir).is_err());
        for (config, part) in [
            (with(bind("/srv/other"), json!({})), "does not bind"),
            (
                with(
                    json!([{"type": "volume", "source": "x", "target": "/app/data"}]),
                    json!({}),
                ),
                "does not bind",
            ),
            (with(json!([]), json!({})), "does not bind"),
            (
                with(
                    bind("/srv/data/dockflare"),
                    json!({"STATE_FILE_PATH": "/x"}),
                ),
                "STATE_FILE_PATH",
            ),
            (json!({"services": {}}), "does not bind"),
            (
                with(
                    json!([
                        {"type": "bind", "source": "/srv/data/dockflare", "target": "/app/data"},
                        {"type": "bind", "source": "/tmp/other.json", "target": "/app/data/state.json"}
                    ]),
                    json!({}),
                ),
                "does not bind",
            ),
        ] {
            let err = check_state_mount(&config, "dockflare", dir).unwrap_err();
            assert!(err.to_string().contains(part), "{err}");
        }
    }

    #[test]
    fn checks_the_published_ui_port() {
        for host in [Some("0.0.0.0"), Some("192.0.2.1"), None] {
            let mut config = resolved(labels_value(&[]), &json!({}));
            let port = &mut config["services"]["dockflare"]["ports"][0];
            match host {
                Some(host) => port["host_ip"] = Value::from(host),
                None => {
                    port.as_object_mut().unwrap().remove("host_ip");
                }
            }
            let err = check_resolved(&config, "dockflare", &expected())
                .unwrap_err()
                .to_string();
            assert!(err.contains("publishes port 5000"), "{err}");
        }
    }
}
