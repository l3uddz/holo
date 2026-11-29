//! Tunnel routes: turns a service's `holo.ingress` and `holo.port` labels
//! into Dockflare labels and a tunnel network, written to a generated
//! override file, `compose.auto.ingress.yml`, that Compose loads last. A
//! container labelled `holo.ingress.controller: tunnel`, such as cloudflared,
//! joins the tunnel network without a route.
//!
//! Planning is a pure function of the resolved configuration and the
//! [`Settings`], so every rule is testable without `docker`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;

use anyhow::{Context as _, Result};
use serde_json::{Map, Value};

use crate::compose::{HEADER, yaml_string as quote};
use crate::files;
use crate::stack::{Stack, is_dns_label};

/// Generated override file; keep it out of version control.
pub(crate) const FILE: &str = "compose.auto.ingress.yml";

/// Label that asks for a route: `public`, `private` or `none`.
const INTENT: &str = "holo.ingress";

/// Label with the container port of the route.
const PORT: &str = "holo.port";

/// Label holo stamps on a routed container with its public hostname.
const HOSTNAME: &str = "holo.ingress.hostname";

/// Label that marks a container serving tunnel routes, such as cloudflared.
pub(crate) const CONTROLLER: &str = "holo.ingress.controller";

/// The [`CONTROLLER`] value of a tunnel controller.
pub(crate) const TUNNEL_CONTROLLER: &str = "tunnel";

/// Prefix of the labels Dockflare reads.
const DOCKFLARE: &str = "dockflare.";

/// Compose key of the tunnel network in the generated file.
const TUNNEL_KEY: &str = "holo_tunnel";

/// Compose key of the stack's default network.
const DEFAULT_KEY: &str = "default";

/// Host preferences and stack facts that routes depend on.
pub(crate) struct Settings<'a> {
    pub(crate) domain: Option<&'a str>,
    pub(crate) lan_ip: Option<&'a str>,
    pub(crate) docker_network: &'a str,
    pub(crate) tunnel_network: &'a str,
    pub(crate) public_group: &'a str,
    pub(crate) private_group: &'a str,
    /// Service names that another registered stack also uses.
    pub(crate) taken: &'a BTreeSet<String>,
}

/// Who can reach a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Public,
    Private,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

/// A route holo wires for one service.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) service: String,
    pub(crate) kind: Kind,
    pub(crate) hostname: String,
    target: String,
    group: String,
}

/// What holo adds to one service: networks, and a route unless the service
/// sets its own Dockflare labels.
#[derive(Debug, PartialEq, Eq)]
struct Wiring {
    service: String,
    networks: Vec<&'static str>,
    route: Option<Route>,
}

/// The planned ingress file and what to tell the user about it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    wirings: Vec<Wiring>,
    /// Problems to warn about, naming services but no label values.
    pub(crate) warnings: Vec<String>,
    /// Whether a route was skipped because `public_domain` is unset.
    pub(crate) needs_domain: bool,
}

impl Plan {
    /// Whether the plan adds nothing, so no file is written.
    pub(crate) fn is_empty(&self) -> bool {
        self.wirings.is_empty()
    }

    /// Whether a service joins the tunnel network, so `up` must create it.
    pub(crate) fn uses_tunnel_network(&self) -> bool {
        self.wirings
            .iter()
            .any(|wiring| wiring.networks.contains(&TUNNEL_KEY))
    }

    /// The routes the plan wires.
    pub(crate) fn routes(&self) -> impl Iterator<Item = &Route> {
        self.wirings
            .iter()
            .filter_map(|wiring| wiring.route.as_ref())
    }
}

/// Why a service gets nothing from holo.
enum Skip {
    /// No route was asked for, or another message already covers it.
    Silent,
    /// A problem the user should fix.
    Warn(String),
    /// `public_domain` is unset; reported once per stack.
    NoDomain,
}

/// Plans the ingress file from `docker compose config --format json` output.
pub(crate) fn plan(config: &Value, settings: &Settings<'_>) -> Plan {
    let mut plan = Plan::default();
    let services = config.get("services").and_then(Value::as_object);
    for (name, service) in services.into_iter().flatten() {
        match plan_service(name, service, settings) {
            Ok(wiring) if wiring.networks.is_empty() && wiring.route.is_none() => {}
            Ok(wiring) => plan.wirings.push(wiring),
            Err(Skip::Silent) => {}
            Err(Skip::Warn(message)) => plan.warnings.push(message),
            Err(Skip::NoDomain) => plan.needs_domain = true,
        }
    }
    plan
}

/// The checks of one service, in the order the spec gives them.
fn plan_service(name: &str, service: &Value, settings: &Settings<'_>) -> Result<Wiring, Skip> {
    let labels = service.get("labels").and_then(Value::as_object);
    if label(labels, CONTROLLER) == Some(TUNNEL_CONTROLLER) {
        return Ok(controller(name, service, settings));
    }
    let kind = kind(name, labels)?;
    let host_mode = host_mode(name, service)?;
    let networks = if host_mode {
        Vec::new()
    } else {
        networks(service, settings)
    };
    let wiring = |route| Wiring {
        service: name.to_owned(),
        networks: networks.clone(),
        route,
    };

    if labels.is_some_and(|labels| labels.keys().any(|key| key.starts_with(DOCKFLARE))) {
        return Ok(wiring(None));
    }
    if settings.taken.contains(name) {
        return Err(Skip::Silent);
    }
    let domain = settings.domain.ok_or(Skip::NoDomain)?;
    let port = port(name, labels)?;
    if !is_dns_label(name) {
        return Err(Skip::Warn(format!(
            "{name}: the service name is not a valid hostname label; no tunnel route"
        )));
    }
    let target = target(name, service, host_mode, settings)?;

    Ok(wiring(Some(Route {
        service: name.to_owned(),
        kind,
        hostname: format!("{name}.{domain}"),
        target: format!("http://{target}:{port}"),
        group: match kind {
            Kind::Public => settings.public_group,
            Kind::Private => settings.private_group,
        }
        .to_owned(),
    })))
}

/// A tunnel controller joins the tunnel network and gets no route, whatever
/// its other labels. With any `network_mode` it gets nothing, silently.
fn controller(name: &str, service: &Value, settings: &Settings<'_>) -> Wiring {
    let networks = if service.get("network_mode").is_some() {
        Vec::new()
    } else {
        networks(service, settings)
    };
    Wiring {
        service: name.to_owned(),
        networks,
        route: None,
    }
}

fn label<'a>(labels: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    labels?.get(key)?.as_str()
}

fn kind(name: &str, labels: Option<&Map<String, Value>>) -> Result<Kind, Skip> {
    match label(labels, INTENT) {
        None | Some("none") => Err(Skip::Silent),
        Some("public") => Ok(Kind::Public),
        Some("private") => Ok(Kind::Private),
        Some(_) => Err(Skip::Warn(format!(
            "{name}: {INTENT} must be public, private or none; no tunnel route"
        ))),
    }
}

/// Whether the service uses the host's network. Other network modes share
/// a namespace holo cannot address.
fn host_mode(name: &str, service: &Value) -> Result<bool, Skip> {
    match service.get("network_mode").and_then(Value::as_str) {
        None => Ok(false),
        Some("host") => Ok(true),
        Some(_) => Err(Skip::Warn(format!(
            "{name}: holo cannot route a service with this network_mode; no tunnel route"
        ))),
    }
}

/// Networks to add so the service joins the tunnel network and keeps the
/// default network it already uses. When the tunnel network is the stack's
/// own network, it is the `default` key.
fn networks(service: &Value, settings: &Settings<'_>) -> Vec<&'static str> {
    let on_default = service
        .get("networks")
        .and_then(Value::as_object)
        .is_some_and(|networks| networks.contains_key(DEFAULT_KEY));
    match (
        settings.tunnel_network == settings.docker_network,
        on_default,
    ) {
        (true, true) => Vec::new(),
        (true, false) => vec![DEFAULT_KEY],
        (false, true) => vec![DEFAULT_KEY, TUNNEL_KEY],
        (false, false) => vec![TUNNEL_KEY],
    }
}

fn port(name: &str, labels: Option<&Map<String, Value>>) -> Result<u16, Skip> {
    label(labels, PORT)
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .ok_or_else(|| {
            Skip::Warn(format!(
                "{name}: {PORT} must be a port from 1 to 65535; no tunnel route"
            ))
        })
}

/// The address cloudflared uses: the host's `lan_ip` in host mode, else the
/// service's own hostname, else its Compose service name.
fn target<'a>(
    name: &'a str,
    service: &'a Value,
    host_mode: bool,
    settings: &Settings<'a>,
) -> Result<&'a str, Skip> {
    if host_mode {
        return settings.lan_ip.ok_or_else(|| {
            Skip::Warn(format!(
                "{name}: a host-mode service needs lan_ip; run holo config set lan_ip <ip>; \
                 no tunnel route"
            ))
        });
    }
    Ok(service
        .get("hostname")
        .and_then(Value::as_str)
        .filter(|hostname| !hostname.is_empty())
        .unwrap_or(name))
}

/// Renders the ingress file. Every name and value is quoted, with `$`
/// escaped, so Compose substitutes nothing.
fn render(plan: &Plan, settings: &Settings<'_>) -> String {
    let mut out = HEADER.to_owned();
    if plan.uses_tunnel_network() {
        let _ = write!(
            out,
            "networks:\n  {TUNNEL_KEY}:\n    name: {}\n    external: true\n",
            quote(settings.tunnel_network)
        );
    }
    out.push_str("services:\n");
    for wiring in &plan.wirings {
        render_wiring(&mut out, wiring);
    }
    out
}

fn render_wiring(out: &mut String, wiring: &Wiring) {
    // Writing to a `String` cannot fail.
    let _ = writeln!(out, "  {}:", quote(&wiring.service));
    if !wiring.networks.is_empty() {
        out.push_str("    networks:\n");
        for network in &wiring.networks {
            let _ = writeln!(out, "      {network}: {{}}");
        }
    }
    if let Some(route) = &wiring.route {
        out.push_str("    labels:\n");
        for (key, value) in [
            ("dockflare.enable", "true"),
            ("dockflare.hostname", route.hostname.as_str()),
            ("dockflare.service", route.target.as_str()),
            ("dockflare.access.groups", route.group.as_str()),
            (HOSTNAME, route.hostname.as_str()),
        ] {
            let _ = writeln!(out, "      {key}: {}", quote(value));
        }
    }
}

/// Writes the ingress file for `plan`. An empty plan writes nothing.
pub(crate) fn write(stack: &Stack, plan: &Plan, settings: &Settings<'_>) -> Result<()> {
    if plan.is_empty() {
        return Ok(());
    }
    files::write_atomic(&stack.root().join(FILE), &render(plan, settings))
}

/// Removes the ingress file, so holo never reads its own earlier labels and
/// networks as the service's own.
pub(crate) fn remove(stack: &Stack) -> Result<()> {
    let path = stack.root().join(FILE);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            Err(err).with_context(|| format!("failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture {
        domain: Option<&'static str>,
        lan_ip: Option<&'static str>,
        tunnel_network: &'static str,
        taken: BTreeSet<String>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                domain: Some("example.com"),
                lan_ip: None,
                tunnel_network: "holo_tunnel",
                taken: BTreeSet::new(),
            }
        }

        fn settings(&self) -> Settings<'_> {
            Settings {
                domain: self.domain,
                lan_ip: self.lan_ip,
                docker_network: "holo",
                tunnel_network: self.tunnel_network,
                public_group: "public-default-bypass",
                private_group: "authenticated-sso",
                taken: &self.taken,
            }
        }

        fn plan(&self, services: &Value) -> Plan {
            plan(&json!({ "services": services }), &self.settings())
        }

        fn render(&self, services: &Value) -> String {
            render(&self.plan(services), &self.settings())
        }
    }

    fn public_web() -> Value {
        json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "8080"},
            "networks": {"default": null}
        }})
    }

    #[test]
    fn renders_a_public_route_on_the_tunnel_network() {
        assert_eq!(
            Fixture::new().render(&public_web()),
            format!(
                "{HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel\"\n    external: true\n\
                 services:\n  \"web\":\n    networks:\n      default: {{}}\n      holo_tunnel: {{}}\n    \
                 labels:\n      dockflare.enable: \"true\"\n      \
                 dockflare.hostname: \"web.example.com\"\n      \
                 dockflare.service: \"http://web:8080\"\n      \
                 dockflare.access.groups: \"public-default-bypass\"\n      \
                 holo.ingress.hostname: \"web.example.com\"\n"
            )
        );
    }

    #[test]
    fn private_routes_use_the_private_group_and_the_service_hostname() {
        let plan = Fixture::new().plan(&json!({"admin": {
            "labels": {"holo.ingress": "private", "holo.port": "9000"},
            "hostname": "admin.internal",
            "networks": {"default": null}
        }}));
        let route = plan.routes().next().unwrap();
        assert_eq!(route.kind, Kind::Private);
        assert_eq!(route.hostname, "admin.example.com");
        assert_eq!(route.target, "http://admin.internal:9000");
        assert_eq!(route.group, "authenticated-sso");
    }

    #[test]
    fn none_and_missing_intent_add_nothing_silently() {
        let plan = Fixture::new().plan(&json!({
            "off": {"labels": {"holo.ingress": "none", "holo.port": "80"}},
            "plain": {"labels": {"tier": "web"}},
            "bare": {}
        }));
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn invalid_intent_port_and_name_warn_without_values() {
        let plan = Fixture::new().plan(&json!({
            "direct": {"labels": {"holo.ingress": "direct", "holo.port": "80"}},
            "noport": {"labels": {"holo.ingress": "public"}},
            "zero": {"labels": {"holo.ingress": "public", "holo.port": "0"}},
            "big": {"labels": {"holo.ingress": "public", "holo.port": "65536"}},
            "signed": {"labels": {"holo.ingress": "public", "holo.port": "+80"}},
            "web_ui": {"labels": {"holo.ingress": "public", "holo.port": "80"}}
        }));
        assert!(plan.is_empty());
        assert_eq!(plan.warnings.len(), 6, "{:?}", plan.warnings);
        // Services come in name order; no warning repeats a label value.
        assert!(plan.warnings.iter().all(|w| !w.contains("65536")));
        assert!(plan.warnings[0].starts_with("big: holo.port"));
        assert!(plan.warnings[1].starts_with("direct: holo.ingress must be"));
        assert!(plan.warnings[4].starts_with("web_ui: the service name"));
        assert!(plan.warnings[5].starts_with("zero: holo.port"));
    }

    #[test]
    fn own_dockflare_labels_get_the_network_only() {
        let mut fx = Fixture::new();
        fx.domain = None;
        let services = json!({"feed": {
            "labels": {"holo.ingress": "public", "dockflare.0.hostname": "feed.example.com"},
            "networks": {"default": null}
        }});
        let out = fx.render(&services);
        assert!(
            out.contains("  \"feed\":\n    networks:\n      default: {}\n      holo_tunnel: {}\n")
        );
        assert!(!out.contains("labels:"));
        let plan = fx.plan(&services);
        assert!(plan.warnings.is_empty() && !plan.needs_domain);
    }

    #[test]
    fn keeps_own_networks_without_adding_default() {
        let out = Fixture::new().render(&json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "80"},
            "networks": {"backend": null}
        }}));
        assert!(out.contains("    networks:\n      holo_tunnel: {}\n    labels:"));
        assert!(!out.contains("default: {}"));
    }

    #[test]
    fn tunnel_on_the_stack_network_uses_the_default_key() {
        let mut fx = Fixture::new();
        fx.tunnel_network = "holo";
        let services = json!({
            "web": {"labels": {"holo.ingress": "public", "holo.port": "80"},
                    "networks": {"default": null}},
            "api": {"labels": {"holo.ingress": "public", "holo.port": "80"},
                    "networks": {"backend": null}}
        });
        let plan = fx.plan(&services);
        assert!(!plan.uses_tunnel_network());
        let out = fx.render(&services);
        assert!(!out.contains("holo_tunnel"));
        assert!(out.contains("  \"api\":\n    networks:\n      default: {}\n    labels:"));
        assert!(out.contains("  \"web\":\n    labels:"));
    }

    #[test]
    fn host_mode_targets_lan_ip_or_warns() {
        let services = json!({"media": {
            "labels": {"holo.ingress": "private", "holo.port": "32400"},
            "network_mode": "host"
        }});
        let mut fx = Fixture::new();
        let plan = fx.plan(&services);
        assert!(plan.is_empty());
        assert!(plan.warnings[0].contains("needs lan_ip"));

        fx.lan_ip = Some("192.0.2.10");
        let out = fx.render(&services);
        assert!(out.contains("dockflare.service: \"http://192.0.2.10:32400\""));
        assert!(!out.contains("networks:"));
    }

    #[test]
    fn other_network_modes_warn() {
        let plan = Fixture::new().plan(&json!({"app": {
            "labels": {"holo.ingress": "public", "holo.port": "80"},
            "network_mode": "service:vpn"
        }}));
        assert!(plan.is_empty());
        assert!(plan.warnings[0].contains("network_mode"));
        assert!(!plan.warnings[0].contains("vpn"));
    }

    #[test]
    fn duplicate_names_get_no_route() {
        let mut fx = Fixture::new();
        fx.taken.insert("web".to_owned());
        let plan = fx.plan(&public_web());
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn unset_domain_is_reported_once_per_stack() {
        let mut fx = Fixture::new();
        fx.domain = None;
        let plan = fx.plan(&json!({
            "a": {"labels": {"holo.ingress": "public", "holo.port": "80"}},
            "b": {"labels": {"holo.ingress": "private", "holo.port": "80"}}
        }));
        assert!(plan.is_empty() && plan.warnings.is_empty() && plan.needs_domain);
    }

    #[test]
    fn checks_run_in_order() {
        let mut fx = Fixture::new();
        fx.domain = None;
        // An unknown value wins over the network mode and the missing domain.
        let plan = fx.plan(&json!({"x": {
            "labels": {"holo.ingress": "direct"}, "network_mode": "service:vpn"
        }}));
        assert!(plan.warnings[0].contains("holo.ingress must be"));
        // The missing domain wins over a missing port.
        let plan = fx.plan(&json!({"y": {"labels": {"holo.ingress": "public"}}}));
        assert!(plan.warnings.is_empty() && plan.needs_domain);
    }

    #[test]
    fn values_are_quoted_and_planning_is_stable() {
        let mut fx = Fixture::new();
        fx.tunnel_network = "tun$net";
        let services = json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "80"},
            "hostname": "web$x", "networks": {"default": null}
        }});
        let out = fx.render(&services);
        assert!(out.contains("name: \"tun$$net\""));
        assert!(out.contains("dockflare.service: \"http://web$$x:80\""));
        assert_eq!(out, fx.render(&services));
    }

    #[test]
    fn writes_nothing_for_an_empty_plan_and_removes_stale_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        let fx = Fixture::new();

        write(&stack, &Plan::default(), &fx.settings()).unwrap();
        assert!(!tmp.path().join(FILE).exists());

        write(&stack, &fx.plan(&public_web()), &fx.settings()).unwrap();
        assert!(tmp.path().join(FILE).is_file());

        remove(&stack).unwrap();
        remove(&stack).unwrap();
        assert!(!tmp.path().join(FILE).exists());
    }

    fn controller_with(extra: &Value) -> Value {
        let mut service = json!({
            "labels": {"holo.ingress.controller": "tunnel"},
            "networks": {"default": null}
        });
        for (key, value) in extra.as_object().unwrap() {
            service[key] = value.clone();
        }
        json!({ "cloudflared": service })
    }

    #[test]
    fn controllers_join_the_tunnel_network_without_a_route() {
        let fx = Fixture::new();
        let services = controller_with(&json!({}));
        let plan = fx.plan(&services);
        assert!(plan.uses_tunnel_network());
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(
            fx.render(&services),
            format!(
                "{HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel\"\n    external: true\n\
                 services:\n  \"cloudflared\":\n    networks:\n      default: {{}}\n      \
                 holo_tunnel: {{}}\n"
            )
        );
    }

    #[test]
    fn controllers_follow_the_network_rules() {
        let own = controller_with(&json!({"networks": {"backend": null}}));
        let out = Fixture::new().render(&own);
        assert!(out.contains("    networks:\n      holo_tunnel: {}\n"));
        assert!(!out.contains("default: {}"));

        // On the stack's own network a controller on default needs nothing.
        let mut fx = Fixture::new();
        fx.tunnel_network = "holo";
        assert_eq!(fx.plan(&controller_with(&json!({}))), Plan::default());
        assert!(
            fx.render(&own)
                .contains("    networks:\n      default: {}\n")
        );
    }

    /// The Dockflare template's own UI route: holo must leave it alone, so
    /// Dockflare never joins the tunnel network.
    #[test]
    fn own_route_labels_without_an_intent_get_nothing() {
        let services = json!({
            "dockflare": {
                "labels": {
                    "dockflare.enable": "true",
                    "dockflare.hostname": "dockflare.example.com",
                    "dockflare.service": "http://dockflare:5000",
                    "dockflare.access.groups": "authenticated-default"
                },
                "networks": {"dockflare_internal": null, "dockflare_egress": null}
            },
            "dockflare-cloudflared": {
                "labels": {"holo.ingress.controller": "tunnel"},
                "networks": {"default": null, "dockflare_egress": null}
            }
        });
        let fx = Fixture::new();
        let plan = fx.plan(&services);
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(
            fx.render(&services),
            format!(
                "{HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel\"\n    external: true\n\
                 services:\n  \"dockflare-cloudflared\":\n    networks:\n      default: {{}}\n      \
                 holo_tunnel: {{}}\n"
            )
        );
    }

    #[test]
    fn controllers_get_no_route_whatever_their_labels() {
        let mut fx = Fixture::new();
        fx.domain = None;
        let services = controller_with(&json!({"labels": {
            "holo.ingress.controller": "tunnel", "holo.ingress": "public", "holo.port": "80"
        }}));
        let plan = fx.plan(&services);
        assert!(plan.uses_tunnel_network());
        assert_eq!(plan.routes().count(), 0);
        assert!(plan.warnings.is_empty() && !plan.needs_domain);
        assert!(!fx.render(&services).contains("labels:"));
    }

    #[test]
    fn controllers_with_a_network_mode_get_nothing_silently() {
        for mode in ["host", "service:vpn"] {
            let plan = Fixture::new().plan(&controller_with(&json!({"network_mode": mode})));
            assert_eq!(plan, Plan::default(), "{mode}");
        }
    }

    #[test]
    fn other_controller_values_are_ignored() {
        let plan = Fixture::new().plan(&json!({"proxy": {
            "labels": {"holo.ingress.controller": "caddy"},
            "networks": {"default": null}
        }}));
        assert_eq!(plan, Plan::default());
    }
}
