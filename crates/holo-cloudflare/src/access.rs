//! Cloudflare Access: the organization's login domain, applications and
//! their policies, identity providers, and the wildcard backstop.
//!
//! Each answer is reduced to the fields holo checks. Provider configuration
//! is never read, and emails never appear in `Debug` output.

use std::fmt;

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

use crate::client::{ApiError, Client};

/// Where Access applications live: an account, or a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    /// The account with this ID.
    Account(&'a str),
    /// The zone with this ID.
    Zone(&'a str),
}

impl Scope<'_> {
    fn path(self) -> String {
        match self {
            Self::Account(id) => format!("/accounts/{id}"),
            Self::Zone(id) => format!("/zones/{id}"),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Account(_) => "account",
            Self::Zone(_) => "zone",
        }
    }
}

/// One public destination of an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The host pattern and optional path, such as `*.example.com` or
    /// `app.example.com/admin`.
    pub uri: String,
    /// Whether an override makes a path of it public.
    pub public_override: bool,
}

/// An Access application, as far as holo checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// Its ID.
    pub id: String,
    /// Its name, as the dashboard shows it.
    pub name: String,
    /// Its `type`, such as `self_hosted` or `bookmark`.
    pub kind: String,
    /// Its `domain`, the primary hostname and path, which Dockflare also
    /// uses to find an application; empty when it has none.
    pub domain: String,
    /// Its public entries of `destinations`; an older application may
    /// have none and only a `domain`.
    pub destinations: Vec<Destination>,
    /// Whether `OPTIONS` requests pass without a login.
    pub preflight_bypass: bool,
    /// The identity providers it offers; empty means every provider.
    pub allowed_idps: Vec<String>,
    /// Its legacy `self_hosted_domains`, which count only when it has no
    /// `destinations`.
    pub legacy_domains: Vec<String>,
    /// Its `allow_authenticate_via_warp`: `None` follows the organization.
    pub warp: Option<bool>,
}

/// One rule of a policy.
#[derive(Clone, PartialEq, Eq)]
pub enum Rule {
    /// One email address.
    Email(String),
    /// Everyone who logs in.
    Everyone,
    /// A login through the identity provider with this ID.
    LoginMethod(String),
    /// Any other kind of rule, by name, such as `group`.
    Other(String),
}

impl fmt::Debug for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Email(_) => f.write_str("Email(***)"),
            Self::Everyone => f.write_str("Everyone"),
            Self::LoginMethod(id) => write!(f, "LoginMethod({id})"),
            Self::Other(kind) => write!(f, "Other({kind})"),
        }
    }
}

/// A policy of an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Its name.
    pub name: String,
    /// `allow`, `deny`, `non_identity`, `bypass`, or empty when missing.
    pub decision: String,
    /// Its include rules: anyone who matches one is admitted.
    pub include: Vec<Rule>,
    /// Its require rules: everyone admitted must match each one.
    pub require: Vec<Rule>,
    /// Whether it has `exclude` rules.
    pub excluded: bool,
    /// Its order of execution, when the API gives one.
    pub precedence: Option<i64>,
}

impl Policy {
    /// Reads a policy in the API's JSON form, which Dockflare also stores.
    #[must_use]
    pub fn from_json(item: &Value) -> Self {
        Self {
            name: text(item, "name").unwrap_or_default(),
            decision: text(item, "decision").unwrap_or_default(),
            include: rules(item, "include"),
            require: rules(item, "require"),
            excluded: !rules(item, "exclude").is_empty(),
            precedence: item.get("precedence").and_then(Value::as_i64),
        }
    }
}

/// The account's Zero Trust organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization {
    /// Its login domain, such as `team.cloudflareaccess.com`.
    pub auth_domain: String,
    /// Whether a WARP session counts as a login, unless an application
    /// says otherwise.
    pub warp: bool,
}

/// An identity provider: a login method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    /// Its ID, as `allowed_idps` lists it.
    pub id: String,
    /// Its name, as the login page shows it.
    pub name: String,
    /// Its `type`, such as `google` or `onetimepin`.
    pub kind: String,
}

impl Provider {
    /// Its name, or its type when the name is blank, as a one-time PIN
    /// login method's can be.
    #[must_use]
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.kind
        } else {
            &self.name
        }
    }
}

/// The wildcard application holo creates.
pub struct Backstop<'a> {
    /// The public domain; the application covers `*.<domain>`.
    pub domain: &'a str,
    /// The IDs of the identity providers it offers.
    pub providers: &'a [String],
    /// The addresses its one policy admits.
    pub emails: &'a [String],
}

impl Client {
    /// The account's Zero Trust organization.
    ///
    /// # Errors
    ///
    /// Fails when the request fails, or the account has no Zero Trust
    /// organization.
    pub fn organization(&self, account_id: &str) -> Result<Organization> {
        let missing = || {
            anyhow::anyhow!(
                "the Cloudflare account has no Zero Trust organization; set up Cloudflare \
                 Zero Trust for it first"
            )
        };
        let found = self.get(
            &format!("/accounts/{account_id}/access/organizations"),
            "reading the Zero Trust organization",
        );
        let org = match found {
            Err(err)
                if err
                    .downcast_ref::<ApiError>()
                    .is_some_and(|e| e.status == 404) =>
            {
                return Err(missing());
            }
            other => other?,
        };
        let auth_domain = org
            .get("auth_domain")
            .and_then(Value::as_str)
            .filter(|domain| !domain.is_empty())
            .map(str::to_ascii_lowercase)
            .ok_or_else(missing)?;
        Ok(Organization {
            auth_domain,
            warp: org
                .get("allow_authenticate_via_warp")
                .and_then(Value::as_bool)
                == Some(true),
        })
    }

    /// Every Access application of `scope`.
    ///
    /// # Errors
    ///
    /// Fails when a request fails or the list is incomplete.
    pub fn apps(&self, scope: Scope<'_>) -> Result<Vec<App>> {
        let what = format!("listing the Access applications of the {}", scope.name());
        self.list(&format!("{}/access/apps", scope.path()), &what)?
            .iter()
            .map(parse_app)
            .collect::<Result<_>>()
            .with_context(|| format!("invalid answer while {what}"))
    }

    /// Every policy of the application `app_id`, its own and reusable ones.
    ///
    /// # Errors
    ///
    /// Fails when a request fails or the list is incomplete.
    pub fn policies(&self, scope: Scope<'_>, app_id: &str) -> Result<Vec<Policy>> {
        let what = format!(
            "listing the policies of an Access application of the {}",
            scope.name()
        );
        let path = format!("{}/access/apps/{app_id}/policies", scope.path());
        Ok(self
            .list(&path, &what)?
            .iter()
            .map(Policy::from_json)
            .collect())
    }

    /// The account's identity providers.
    ///
    /// # Errors
    ///
    /// Fails when a request fails or the list is incomplete.
    pub fn providers(&self, account_id: &str) -> Result<Vec<Provider>> {
        let what = "listing the login methods";
        let path = format!("/accounts/{account_id}/access/identity_providers");
        self.list(&path, what)?
            .iter()
            .map(|item| {
                Some(Provider {
                    id: text(item, "id")?,
                    name: text(item, "name")?,
                    kind: text(item, "type")?,
                })
            })
            .collect::<Option<_>>()
            .context("a login method has no ID, name or type")
    }

    /// Creates the wildcard backstop application and returns its ID.
    ///
    /// # Errors
    ///
    /// Fails when the request fails.
    pub fn create_backstop(&self, account_id: &str, backstop: &Backstop<'_>) -> Result<String> {
        let created = self.post(
            &format!("/accounts/{account_id}/access/apps"),
            &backstop_body(backstop),
            "creating the wildcard Access application",
        )?;
        created
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("Cloudflare created the application without an ID")
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn parse_app(item: &Value) -> Result<App> {
    let id = text(item, "id").context("an application has no ID")?;
    let destinations = destinations(item)
        .with_context(|| format!("the application `{id}` has a destination holo cannot read"))?;
    Ok(App {
        id,
        name: text(item, "name").unwrap_or_default(),
        kind: text(item, "type").unwrap_or_default(),
        domain: text(item, "domain").unwrap_or_default(),
        destinations,
        preflight_bypass: item
            .get("options_preflight_bypass")
            .and_then(Value::as_bool)
            == Some(true),
        allowed_idps: strings(item.get("allowed_idps")),
        legacy_domains: strings(item.get("self_hosted_domains")),
        warp: item
            .get("allow_authenticate_via_warp")
            .and_then(Value::as_bool),
    })
}

/// Destination types that never name a public hostname.
const NOT_PUBLIC: [&str; 6] = [
    "private",
    "worker",
    "preview_worker",
    "all_workers",
    "all_preview_workers",
    "via_mcp_server_portal",
];

/// The public entries of `destinations`. Fails for an entry that holo
/// cannot classify.
fn destinations(item: &Value) -> Result<Vec<Destination>> {
    let list = item.get("destinations").and_then(Value::as_array);
    let mut public = Vec::new();
    for entry in list.into_iter().flatten() {
        public.extend(public_destination(entry)?);
    }
    Ok(public)
}

fn public_destination(entry: &Value) -> Result<Option<Destination>> {
    let kind = entry
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("public");
    if NOT_PUBLIC.contains(&kind) {
        return Ok(None);
    }
    ensure!(kind == "public", "an unknown destination type `{kind}`");
    let public_override = entry
        .get("overrides")
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter()
                .any(|item| item.get("behavior").and_then(Value::as_str) == Some("public"))
        });
    Ok(Some(Destination {
        uri: text(entry, "uri").context("a public destination has no URI")?,
        public_override,
    }))
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map_or_default(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

/// The rules under `key`. A value that is neither missing, `null` nor a
/// list reads as one rule of no known kind, so every check refuses it.
fn rules(item: &Value, key: &str) -> Vec<Rule> {
    match item.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(rules)) => rules.iter().map(parse_rule).collect(),
        Some(_) => vec![Rule::Other(String::new())],
    }
}

fn parse_rule(rule: &Value) -> Rule {
    let Some((kind, body)) = rule
        .as_object()
        .filter(|map| map.len() == 1)
        .and_then(|map| map.iter().next())
    else {
        return Rule::Other(String::new());
    };
    match kind.as_str() {
        "everyone" => Rule::Everyone,
        "login_method" => body.get("id").and_then(Value::as_str).map_or_else(
            || Rule::Other(kind.clone()),
            |id| Rule::LoginMethod(id.to_owned()),
        ),
        "email" => body.get("email").and_then(Value::as_str).map_or_else(
            || Rule::Other(kind.clone()),
            |email| Rule::Email(email.to_owned()),
        ),
        _ => Rule::Other(kind.clone()),
    }
}

fn backstop_body(backstop: &Backstop<'_>) -> Value {
    let pattern = format!("*.{}", backstop.domain);
    let include: Vec<Value> = backstop
        .emails
        .iter()
        .map(|email| json!({"email": {"email": email}}))
        .collect();
    json!({
        "name": format!("holo backstop {pattern}"),
        "type": "self_hosted",
        "domain": pattern,
        "destinations": [{"type": "public", "uri": pattern}],
        "allowed_idps": backstop.providers,
        "session_duration": "24h",
        "app_launcher_visible": false,
        "policies": [{"name": "holo-owner", "decision": "allow", "include": include}],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};

    fn one_page(items: Value) -> Reply {
        Reply::ok(items).info(json!({"page": 1, "per_page": 100, "total_pages": 1}))
    }

    #[test]
    fn reads_the_login_domain() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/access/organizations",
            Reply::ok(json!({
                "auth_domain": "Team.cloudflareaccess.com",
                "name": "team",
                "allow_authenticate_via_warp": true
            })),
        );
        let org = fake.client().organization("acc-1").unwrap();
        assert_eq!(
            (org.auth_domain.as_str(), org.warp),
            ("team.cloudflareaccess.com", true)
        );

        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/access/organizations",
            Reply::json(404, json!({"success": false})),
        );
        let err = fake.client().organization("acc-1").unwrap_err();
        assert!(
            err.to_string().contains("set up Cloudflare Zero Trust"),
            "{err}"
        );
    }

    #[test]
    fn reads_apps_of_a_zone() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones/z-1/access/apps?page=1&per_page=100",
            one_page(json!([
                {
                    "id": "a1", "name": "wild", "type": "self_hosted",
                    "domain": "*.example.com",
                    "destinations": [
                        {"type": "public", "uri": "*.example.com", "overrides": [{"behavior": "public", "path_pattern": "/api/*"}]},
                        {"type": "private", "hostname": "intra.example.com"}
                    ],
                    "options_preflight_bypass": true,
                    "allowed_idps": ["idp-1"]
                },
                {"id": "a2", "name": "old", "type": "self_hosted", "domain": "dockflare.example.com/admin",
                 "self_hosted_domains": ["dockflare.example.com/admin", "dockflare.example.com/api"],
                 "allow_authenticate_via_warp": false},
                {"id": "a3", "name": "bare", "type": "bookmark", "destinations": [{"uri": "x.example.com"}]}
            ])),
        );
        let apps = fake.client().apps(Scope::Zone("z-1")).unwrap();
        assert_eq!(
            apps[0].destinations,
            [Destination {
                uri: "*.example.com".to_owned(),
                public_override: true
            }]
        );
        assert_eq!(
            (apps[0].preflight_bypass, apps[0].domain.as_str()),
            (true, "*.example.com")
        );
        assert_eq!(apps[0].allowed_idps, ["idp-1"]);
        assert_eq!(apps[1].destinations, []);
        assert_eq!(
            apps[1].legacy_domains,
            ["dockflare.example.com/admin", "dockflare.example.com/api"]
        );
        assert_eq!((apps[0].warp, apps[1].warp), (None, Some(false)));
        assert_eq!(
            (apps[1].preflight_bypass, apps[1].domain.as_str()),
            (false, "dockflare.example.com/admin")
        );
        assert_eq!(
            (apps[2].destinations[0].uri.as_str(), apps[2].kind.as_str()),
            ("x.example.com", "bookmark")
        );
    }

    #[test]
    fn fails_on_a_destination_it_cannot_classify() {
        let fake = Fake::start();
        for destination in [
            json!({"type": "teleport", "uri": "x.example.com"}),
            json!({"type": "public"}),
        ] {
            fake.route(
                "GET",
                "/client/v4/accounts/acc-1/access/apps?page=1&per_page=100",
                one_page(json!([
                    {"id": "a1", "name": "me@example.com", "type": "self_hosted", "destinations": [destination]}
                ])),
            );
            let err = fake.client().apps(Scope::Account("acc-1")).unwrap_err();
            let text = format!("{err:#}");
            assert!(
                text.contains("`a1` has a destination holo cannot read"),
                "{text}"
            );
            assert!(!text.contains("me@example.com"), "{text}");
        }
    }

    #[test]
    fn reads_policies_without_showing_emails() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/access/apps/a1/policies?page=1&per_page=100",
            one_page(json!([
                {"name": "owner", "decision": "allow", "include": [{"email": {"email": "me@example.com"}}, {"everyone": {}}, {"group": {"id": "g"}}]},
                {"name": "odd", "exclude": [{"email": {"email": "x@example.com"}}], "precedence": 2,
                 "require": [{"login_method": {"id": "idp-1"}}, {"login_method": {}}]}
            ])),
        );
        let policies = fake
            .client()
            .policies(Scope::Account("acc-1"), "a1")
            .unwrap();
        assert_eq!(
            policies[0].include,
            [
                Rule::Email("me@example.com".to_owned()),
                Rule::Everyone,
                Rule::Other("group".to_owned())
            ]
        );
        assert_eq!(policies[1].decision, "");
        assert_eq!((policies[0].excluded, policies[1].excluded), (false, true));
        assert_eq!(
            policies[1].require,
            [
                Rule::LoginMethod("idp-1".to_owned()),
                Rule::Other("login_method".to_owned())
            ]
        );
        assert_eq!(policies[0].require.len(), 0);
        assert_eq!(
            (policies[0].precedence, policies[1].precedence),
            (None, Some(2))
        );
        assert!(!format!("{policies:?}").contains("me@example.com"));
    }

    #[test]
    fn reads_rule_lists_of_another_shape_as_unknown() {
        let odd = Policy::from_json(&json!({
            "decision": "allow",
            "include": {"email": {"email": "me@example.com"}},
            "require": {"login_method": {"id": "idp-1"}},
            "exclude": "x"
        }));
        assert_eq!(odd.include, [Rule::Other(String::new())]);
        assert_eq!(odd.require, [Rule::Other(String::new())]);
        assert!(odd.excluded);
    }

    #[test]
    fn reads_rules_with_multiple_keys_as_unknown() {
        let policy = Policy::from_json(&json!({
            "decision": "allow",
            "include": [
                {"email": {"email": "me@example.com"}, "everyone": {}},
                {"everyone": {}, "group": {"id": "g"}}
            ],
            "require": [{"login_method": {"id": "idp-1"}, "unknown": {}}]
        }));
        assert_eq!(
            policy.include,
            [Rule::Other(String::new()), Rule::Other(String::new())]
        );
        assert_eq!(policy.require, [Rule::Other(String::new())]);
    }

    #[test]
    fn reads_providers_without_their_config() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/access/identity_providers?page=1&per_page=100",
            one_page(json!([
                {"id": "idp-1", "name": "Google", "type": "google", "config": {"client_id": "cid", "client_secret": "hunter2-secret"}}
            ])),
        );
        let providers = fake.client().providers("acc-1").unwrap();
        assert_eq!(providers[0].kind, "google");
        assert!(!format!("{providers:?}").contains("hunter2-secret"));
    }

    #[test]
    fn creates_the_backstop_with_an_inline_policy() {
        let fake = Fake::start();
        fake.route(
            "POST",
            "/client/v4/accounts/acc-1/access/apps",
            Reply::ok(json!({"id": "new-1"})),
        );
        let providers = ["idp-1".to_owned()];
        let emails = ["me@example.com".to_owned(), "you@example.com".to_owned()];
        let backstop = Backstop {
            domain: "example.com",
            providers: &providers,
            emails: &emails,
        };
        assert_eq!(
            fake.client().create_backstop("acc-1", &backstop).unwrap(),
            "new-1"
        );
        let seen = &fake.seen()[0];
        assert_eq!(
            (seen.method.as_str(), seen.path.as_str()),
            ("POST", "/client/v4/accounts/acc-1/access/apps")
        );
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(
            body,
            json!({
                "name": "holo backstop *.example.com",
                "type": "self_hosted",
                "domain": "*.example.com",
                "destinations": [{"type": "public", "uri": "*.example.com"}],
                "allowed_idps": ["idp-1"],
                "session_duration": "24h",
                "app_launcher_visible": false,
                "policies": [{"name": "holo-owner", "decision": "allow", "include": [
                    {"email": {"email": "me@example.com"}},
                    {"email": {"email": "you@example.com"}}
                ]}]
            })
        );
    }
}
