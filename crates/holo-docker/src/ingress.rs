//! Routes: turns a service's `holo.ingress` and `holo.port` labels into the
//! labels of a route and a per-stack ingress network, written to a generated
//! override file, `.compose.auto.ingress.yml`, that Compose loads last.
//!
//! - `public` and `private` are tunnel routes: Dockflare labels and the
//!   stack's tunnel network (`<tunnel_network>_<stack>`).
//! - `direct` is a route through Caddy: `holo.caddy` labels, which the
//!   template's caddy-docker-proxy reads, `caddy_ingress_network`, and the
//!   stack's direct network (`<direct_network>_<stack>`).
//!
//! A container labelled `holo.ingress.controller: tunnel` or `direct`, such
//! as cloudflared or Caddy, joins every discovered per-stack ingress network
//! of that kind (plus its own stack's when routed) without a route.
//!
//! Planning is a pure function of the resolved configuration and the
//! [`Settings`], so every rule is testable without `docker`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};

use anyhow::{Context as _, Result};
use serde_json::{Map, Value};

use crate::compose::{HEADER, yaml_string as quote};
use crate::files;
use crate::networks;
use crate::stack::{Stack, is_dns_label};

/// Generated override file; keep it out of version control.
pub(crate) const FILE: &str = ".compose.auto.ingress.yml";

/// Label that asks for a route: `public`, `private`, `direct` or `none`.
const INTENT: &str = "holo.ingress";

/// Label with the container port of the route.
const PORT: &str = "holo.port";

/// Label holo stamps on a routed container with its public hostname.
const HOSTNAME: &str = "holo.ingress.hostname";

/// Label that marks a container serving routes, such as cloudflared.
pub(crate) const CONTROLLER: &str = "holo.ingress.controller";

/// Prefix of the labels Dockflare reads.
const DOCKFLARE: &str = "dockflare.";

/// Label prefix that the Caddy template gives caddy-docker-proxy, in
/// `CADDY_DOCKER_LABEL_PREFIX`.
const CADDY: &str = "holo.caddy";

/// Label that makes caddy-docker-proxy look for a container's upstreams on
/// that network only, whatever its prefix.
const CADDY_INGRESS_NETWORK: &str = "caddy_ingress_network";

/// Compose key of the stack's default network.
const DEFAULT_KEY: &str = "default";

/// A network that holo attaches routed services and controllers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Net {
    /// `tunnel_network`, for tunnel routes and cloudflared.
    Tunnel,
    /// `direct_network`, for direct routes and Caddy.
    Direct,
}

impl Net {
    /// Both networks, in the order `up` creates them and checks for their
    /// controllers.
    pub(crate) const ALL: [Self; 2] = [Self::Tunnel, Self::Direct];

    /// Its Compose key in the generated file.
    fn key(self) -> &'static str {
        match self {
            Self::Tunnel => "holo_tunnel",
            Self::Direct => "holo_direct",
        }
    }

    /// Its name, which is also the [`CONTROLLER`] value of the containers
    /// that serve its routes.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Tunnel => "tunnel",
            Self::Direct => "direct",
        }
    }

    /// Index in `[Tunnel, Direct]` arrays.
    const fn index(self) -> usize {
        match self {
            Self::Tunnel => 0,
            Self::Direct => 1,
        }
    }

    fn from_controller(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|net| net.as_str() == value)
    }
}

/// An existing managed per-stack ingress network discovered for a registered
/// stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ControllerNet {
    pub(crate) stack: String,
    pub(crate) name: String,
}

/// Discovered existing managed per-stack ingress networks of registered
/// stacks, grouped by kind and ordered by stack name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ControllerNetworks {
    pub(crate) tunnel: Vec<ControllerNet>,
    pub(crate) direct: Vec<ControllerNet>,
}

impl ControllerNetworks {
    fn for_kind(&self, net: Net) -> &[ControllerNet] {
        match net {
            Net::Tunnel => &self.tunnel,
            Net::Direct => &self.direct,
        }
    }
}

/// Host preferences and stack facts that routes depend on.
pub(crate) struct Settings<'a> {
    pub(crate) domain: Option<&'a str>,
    pub(crate) lan_ip: Option<&'a str>,
    /// Derived tunnel network for this stack (`<tunnel_network>_<stack>`).
    pub(crate) tunnel_network: &'a str,
    /// Derived direct network for this stack (`<direct_network>_<stack>`).
    pub(crate) direct_network: &'a str,
    pub(crate) public_group: &'a str,
    pub(crate) private_group: &'a str,
    /// Service names that another registered stack also uses.
    pub(crate) taken: &'a BTreeSet<String>,
    /// Existing per-stack ingress networks of registered stacks for controllers.
    pub(crate) controller_networks: &'a ControllerNetworks,
}

impl Settings<'_> {
    /// The derived Docker network name of `net` for this stack.
    pub(crate) fn network(&self, net: Net) -> &str {
        match net {
            Net::Tunnel => self.tunnel_network,
            Net::Direct => self.direct_network,
        }
    }
}

/// Who can reach a route, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Public,
    Private,
    Direct,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Direct => "direct",
        }
    }

    /// The network its routes use.
    pub(crate) fn net(self) -> Net {
        match self {
            Self::Public | Self::Private => Net::Tunnel,
            Self::Direct => Net::Direct,
        }
    }

    /// Whether `key` is one of the service's own route labels of this kind,
    /// which make holo write none of its own.
    fn is_own_label(self, key: &str) -> bool {
        match self.net() {
            Net::Tunnel => key.starts_with(DOCKFLARE),
            Net::Direct => is_caddy_label(key),
        }
    }
}

/// Whether caddy-docker-proxy reads `key` with holo's prefix: its matcher is
/// `^holo\.caddy(_\d+)?(\.|$)`.
fn is_caddy_label(key: &str) -> bool {
    let Some(rest) = key.strip_prefix(CADDY) else {
        return false;
    };
    let rest = match rest.strip_prefix('_') {
        Some(suffix) => {
            let digits = suffix.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return false;
            }
            &suffix[digits..]
        }
        None => rest,
    };
    rest.is_empty() || rest.starts_with('.')
}

/// A route holo wires for one service.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) service: String,
    pub(crate) kind: Kind,
    pub(crate) hostname: String,
    /// The labels holo writes, in order.
    labels: Vec<(&'static str, String)>,
    /// Whether Caddy finds the upstreams itself, with `{{upstreams}}`.
    upstreams: bool,
}

/// What holo adds to one service: networks, extra labels (such as
/// `caddy_ingress_network` for a service with own `holo.caddy*` labels),
/// and a route unless the service sets its own route labels.
#[derive(Debug, PartialEq, Eq)]
struct Wiring {
    service: String,
    networks: Vec<String>,
    extra_labels: Vec<(&'static str, String)>,
    route: Option<Route>,
}

impl Wiring {
    fn is_empty(&self) -> bool {
        self.networks.is_empty() && self.extra_labels.is_empty() && self.route.is_none()
    }
}

/// The planned ingress file and what to tell the user about it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    wirings: Vec<Wiring>,
    /// External networks declared in `.compose.auto.ingress.yml` as
    /// `(compose_key, docker_name)`, ordered tunnel before direct.
    declared: Vec<(String, String)>,
    /// Whether non-controller services in this stack join this stack's own
    /// ingress network for `[Tunnel, Direct]`.
    own_networks: [bool; 2],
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

    /// Whether a non-controller service in this stack joins this stack's own
    /// ingress network for `net`, so `up` must create it and attach
    /// controllers to it.
    pub(crate) fn uses_own(&self, net: Net) -> bool {
        self.own_networks[net.index()]
    }

    /// The routes the plan wires.
    pub(crate) fn routes(&self) -> impl Iterator<Item = &Route> {
        self.wirings
            .iter()
            .filter_map(|wiring| wiring.route.as_ref())
    }

    /// Whether the plan wires a route on `net`.
    pub(crate) fn routes_on(&self, net: Net) -> bool {
        self.routes().any(|route| route.kind.net() == net)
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

/// The services of a resolved configuration, as the DNS records of direct
/// routes need them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Services {
    /// Every service name.
    pub(crate) all: BTreeSet<String>,
    /// The services whose `holo.ingress` is `direct`, whatever holo does
    /// with their route.
    pub(crate) direct: BTreeSet<String>,
    /// The services with their own `dockflare.*` labels.
    pub(crate) dockflare: BTreeSet<String>,
}

/// Reads [`Services`] from `docker compose config --format json` output.
///
/// # Errors
///
/// Fails when `services` is missing or is not an object: then holo cannot
/// tell which services are direct.
pub(crate) fn services(config: &Value) -> Result<Services> {
    let entries = config
        .get("services")
        .and_then(Value::as_object)
        .context("the configuration has no services object")?;
    let mut found = Services::default();
    for (name, service) in entries {
        let labels = service.get("labels").and_then(Value::as_object);
        found.all.insert(name.clone());
        if label(labels, INTENT) == Some("direct") {
            found.direct.insert(name.clone());
        }
        if labels.is_some_and(|labels| labels.keys().any(|key| key.starts_with(DOCKFLARE))) {
            found.dockflare.insert(name.clone());
        }
    }
    Ok(found)
}

/// The ingress controller kinds declared by services in `config` that do not
/// set `network_mode`.
pub(crate) fn controller_kinds(config: &Value) -> Vec<Net> {
    let mut found = [false; 2];
    let services = config.get("services").and_then(Value::as_object);
    for (_, service) in services.into_iter().flatten() {
        if let Some(net) = controller_kind(service)
            && service.get("network_mode").is_none()
        {
            found[net.index()] = true;
        }
    }
    Net::ALL
        .into_iter()
        .filter(|net| found[net.index()])
        .collect()
}

fn controller_kind(service: &Value) -> Option<Net> {
    let labels = service.get("labels").and_then(Value::as_object);
    label(labels, CONTROLLER).and_then(Net::from_controller)
}

/// Plans the ingress file from `docker compose config --format json` output.
pub(crate) fn plan(config: &Value, settings: &Settings<'_>) -> Plan {
    let mut plan = Plan::default();
    let mut controllers = Vec::new();
    let services = config.get("services").and_then(Value::as_object);
    for (name, service) in services.into_iter().flatten() {
        if let Some(net) = controller_kind(service) {
            if service.get("network_mode").is_none() {
                controllers.push((name.as_str(), service, net));
            }
            continue;
        }
        apply_service(&mut plan, name, service, settings);
    }
    for (name, service) in services.into_iter().flatten() {
        if let Some(warning) = unreached_dockflare_route(name, service, &controllers) {
            plan.warnings.push(warning);
        }
    }
    wire_controllers(&mut plan, &controllers, settings);
    plan.wirings.sort_by(|a, b| a.service.cmp(&b.service));
    plan
}

fn apply_service(plan: &mut Plan, name: &str, service: &Value, settings: &Settings<'_>) {
    match plan_service(name, service, settings) {
        Ok((wiring, own_net)) => {
            if let Some(net) = own_net {
                plan.own_networks[net.index()] = true;
            }
            if let Some(warning) = upstream_warning(&wiring, service, settings) {
                plan.warnings.push(warning);
            }
            if !wiring.is_empty() {
                plan.wirings.push(wiring);
            }
        }
        Err(Skip::Silent) => {}
        Err(Skip::Warn(message)) => plan.warnings.push(message),
        Err(Skip::NoDomain) => plan.needs_domain = true,
    }
}

/// A warning for a service that enables its own Dockflare route without
/// `holo.ingress`: holo then joins it to no tunnel network, so cloudflared
/// reaches it only over a network of this stack that a tunnel controller
/// shares, such as the managed Dockflare UI over `<name>_egress`, or over a
/// link network, which a controller in any stack may join.
fn unreached_dockflare_route(
    name: &str,
    service: &Value,
    controllers: &[(&str, &Value, Net)],
) -> Option<String> {
    let labels = service.get("labels").and_then(Value::as_object);
    if label(labels, INTENT).is_some()
        || label(labels, "dockflare.enable") != Some("true")
        || controller_kind(service).is_some()
        || service.get("network_mode").is_some()
        || label(labels, networks::LABEL).is_some_and(|links| !matches!(links.trim(), "" | "none"))
    {
        return None;
    }
    let keys = network_keys(service);
    let reached = controllers.iter().any(|(_, controller, net)| {
        *net == Net::Tunnel
            && network_keys(controller).any(|key| keys.clone().any(|own| own == key))
    });
    (!reached).then(|| {
        format!(
            "{name}: dockflare.enable is set without {INTENT}, so holo joins it to no tunnel \
             network and cloudflared cannot reach it by name; set {INTENT} to public or private"
        )
    })
}

fn network_keys(service: &Value) -> impl Iterator<Item = &str> + Clone {
    service
        .get("networks")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|networks| networks.keys().map(String::as_str))
}

/// Declares networks for `plan` and adds controller wirings, deduplicating
/// discovered networks against this stack's own ingress network by Docker name.
fn wire_controllers(plan: &mut Plan, controllers: &[(&str, &Value, Net)], settings: &Settings<'_>) {
    let mut keys: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    for net in Net::ALL {
        let has_controller = controllers.iter().any(|(_, _, kind)| *kind == net);
        keys[net.index()] = declare_net(plan, net, has_controller, settings);
    }
    for (name, service, net) in controllers {
        let extra = &keys[net.index()];
        if extra.is_empty() {
            continue;
        }
        let mut networks = Vec::new();
        if uses_default(service) {
            networks.push(DEFAULT_KEY.to_owned());
        }
        networks.extend(extra.iter().cloned());
        plan.wirings.push(Wiring {
            service: (*name).to_owned(),
            networks,
            extra_labels: Vec::new(),
            route: None,
        });
    }
}

fn declare_net(
    plan: &mut Plan,
    net: Net,
    has_controller: bool,
    settings: &Settings<'_>,
) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen_names = BTreeSet::new();
    if plan.uses_own(net) {
        let own_name = settings.network(net);
        plan.declared
            .push((net.key().to_owned(), own_name.to_owned()));
        keys.push(net.key().to_owned());
        seen_names.insert(own_name);
    }
    if !has_controller {
        return keys;
    }
    for cn in settings.controller_networks.for_kind(net) {
        if seen_names.insert(cn.name.as_str()) {
            let key = format!("{}_{}", net.key(), cn.stack);
            plan.declared.push((key.clone(), cn.name.clone()));
            keys.push(key);
        }
    }
    keys
}

/// A warning for a direct route whose service carries
/// [`CADDY_INGRESS_NETWORK`]: Caddy then looks for its upstreams on that
/// network only, so the route may find none.
fn upstream_warning(wiring: &Wiring, service: &Value, settings: &Settings<'_>) -> Option<String> {
    // Only `{{upstreams}}` reads the label; a host-mode route names its
    // address itself.
    let upstreams = wiring.route.as_ref().is_some_and(|route| route.upstreams);
    let labels = service.get("labels").and_then(Value::as_object);
    let other = label(labels, CADDY_INGRESS_NETWORK)
        .is_some_and(|network| network != settings.direct_network);
    (upstreams && other).then(|| {
        format!(
            "{}: {CADDY_INGRESS_NETWORK} names another network than this stack's direct network, \
             so Caddy looks for the service only there and may find no upstream; remove the label",
            wiring.service
        )
    })
}

/// The checks of one non-controller service, in the order the spec gives them.
fn plan_service(
    name: &str,
    service: &Value,
    settings: &Settings<'_>,
) -> Result<(Wiring, Option<Net>), Skip> {
    let labels = service.get("labels").and_then(Value::as_object);
    let kind = kind(name, labels)?;
    let host_mode = host_mode(name, service)?;
    let own_net = (!host_mode).then_some(kind.net());
    let networks = own_net.map_or_else(Vec::new, |net| service_networks(service, net));
    let stamp_caddy_net =
        kind == Kind::Direct && !host_mode && label(labels, CADDY_INGRESS_NETWORK).is_none();

    if labels.is_some_and(|labels| labels.keys().any(|key| kind.is_own_label(key))) {
        let extra_labels = stamp_caddy_net
            .then(|| (CADDY_INGRESS_NETWORK, settings.direct_network.to_owned()))
            .into_iter()
            .collect();
        return Ok((
            Wiring {
                service: name.to_owned(),
                networks,
                extra_labels,
                route: None,
            },
            own_net,
        ));
    }
    if settings.taken.contains(name) {
        return Err(Skip::Silent);
    }
    let domain = settings.domain.ok_or(Skip::NoDomain)?;
    let port = port(name, labels)?;
    if !is_dns_label(name) {
        return Err(Skip::Warn(format!(
            "{name}: the service name is not a valid hostname label; no route"
        )));
    }
    let hostname = format!("{name}.{domain}");
    let labels = route_labels(name, service, kind, &hostname, port, host_mode, settings)?;
    let wiring = Wiring {
        service: name.to_owned(),
        networks,
        extra_labels: Vec::new(),
        route: Some(Route {
            service: name.to_owned(),
            kind,
            hostname,
            labels,
            upstreams: kind == Kind::Direct && !host_mode,
        }),
    };
    Ok((wiring, own_net))
}

/// The labels of a route that passed every check.
fn route_labels(
    name: &str,
    service: &Value,
    kind: Kind,
    hostname: &str,
    port: u16,
    host_mode: bool,
    settings: &Settings<'_>,
) -> Result<Vec<(&'static str, String)>, Skip> {
    let lan_ip = if host_mode {
        Some(settings.lan_ip.ok_or_else(|| {
            Skip::Warn(format!(
                "{name}: a host-mode service needs lan_ip; run holo config set lan_ip <ip>; \
                 no route"
            ))
        })?)
    } else {
        None
    };
    let mut labels = match kind {
        Kind::Public | Kind::Private => {
            let target = lan_ip.unwrap_or_else(|| tunnel_target(name, service));
            let group = if kind == Kind::Public {
                settings.public_group
            } else {
                settings.private_group
            };
            vec![
                ("dockflare.enable", "true".to_owned()),
                ("dockflare.hostname", hostname.to_owned()),
                (
                    "dockflare.service",
                    format!("http://{}", socket(target, port)),
                ),
                ("dockflare.access.groups", group.to_owned()),
            ]
        }
        Kind::Direct => {
            let upstream = lan_ip.map_or_else(
                || format!("{{{{upstreams {port}}}}}"),
                |ip| socket(ip, port),
            );
            let mut direct = vec![
                (CADDY, hostname.to_owned()),
                ("holo.caddy.reverse_proxy", upstream),
            ];
            let svc_labels = service.get("labels").and_then(Value::as_object);
            if !host_mode && label(svc_labels, CADDY_INGRESS_NETWORK).is_none() {
                direct.push((CADDY_INGRESS_NETWORK, settings.direct_network.to_owned()));
            }
            direct
        }
    };
    labels.push((HOSTNAME, hostname.to_owned()));
    Ok(labels)
}

/// `ip:port`, with an IPv6 address in brackets.
fn socket(ip: &str, port: u16) -> String {
    ip.parse::<IpAddr>().map_or_else(
        |_| format!("{ip}:{port}"),
        |ip| SocketAddr::new(ip, port).to_string(),
    )
}

fn label<'a>(labels: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    labels?.get(key)?.as_str()
}

fn kind(name: &str, labels: Option<&Map<String, Value>>) -> Result<Kind, Skip> {
    match label(labels, INTENT) {
        None | Some("none") => Err(Skip::Silent),
        Some("public") => Ok(Kind::Public),
        Some("private") => Ok(Kind::Private),
        Some("direct") => Ok(Kind::Direct),
        Some(_) => Err(Skip::Warn(format!(
            "{name}: {INTENT} must be public, private, direct or none; no route"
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
            "{name}: holo cannot route a service with this network_mode; no route"
        ))),
    }
}

fn uses_default(service: &Value) -> bool {
    service
        .get("networks")
        .and_then(Value::as_object)
        .is_some_and(|networks| networks.contains_key(DEFAULT_KEY))
}

/// Networks to add so a non-controller service joins `net` and keeps the
/// default network it already uses.
fn service_networks(service: &Value, net: Net) -> Vec<String> {
    if uses_default(service) {
        vec![DEFAULT_KEY.to_owned(), net.key().to_owned()]
    } else {
        vec![net.key().to_owned()]
    }
}

fn port(name: &str, labels: Option<&Map<String, Value>>) -> Result<u16, Skip> {
    label(labels, PORT)
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .ok_or_else(|| {
            Skip::Warn(format!(
                "{name}: {PORT} must be a port from 1 to 65535; no route"
            ))
        })
}

/// The address cloudflared uses on the tunnel network: the service's own
/// hostname, else its Compose service name.
fn tunnel_target<'a>(name: &'a str, service: &'a Value) -> &'a str {
    service
        .get("hostname")
        .and_then(Value::as_str)
        .filter(|hostname| !hostname.is_empty())
        .unwrap_or(name)
}

/// Renders the ingress file. Every name and value is quoted, with `$`
/// escaped, so Compose substitutes nothing.
fn render(plan: &Plan) -> String {
    let mut out = HEADER.to_owned();
    if !plan.declared.is_empty() {
        out.push_str("networks:\n");
    }
    for (key, name) in &plan.declared {
        // Writing to a `String` cannot fail.
        let _ = write!(
            out,
            "  {key}:\n    name: {}\n    external: true\n",
            quote(name)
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
    let labels = wiring
        .route
        .as_ref()
        .map_or(wiring.extra_labels.as_slice(), |route| {
            route.labels.as_slice()
        });
    if !labels.is_empty() {
        out.push_str("    labels:\n");
        for (key, value) in labels {
            let _ = writeln!(out, "      {key}: {}", quote(value));
        }
    }
}

/// Replaces the ingress file for `plan`. An empty plan removes it.
/// Returns whether it removed an existing file because the plan is empty.
pub(crate) fn write(stack: &Stack, plan: &Plan) -> Result<bool> {
    if plan.is_empty() {
        return remove(stack);
    }
    files::write_atomic(&stack.root().join(FILE), render(plan))?;
    Ok(false)
}

/// Removes old ingress after an empty plan, failed resolution, or `down`.
/// Returns whether there was a file.
pub(crate) fn remove(stack: &Stack) -> Result<bool> {
    files::remove_existing(&stack.root().join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_direct_services_whatever_their_route() {
        let config = json!({"services": {
            "bad-port": {"labels": {"holo.ingress": "direct", "holo.port": "http"}},
            "own-caddy": {"labels": {"holo.ingress": "direct", "holo.caddy": "x.example.com"}},
            "controller": {"labels": {"holo.ingress": "direct", "holo.ingress.controller": "direct"}},
            "other-mode": {"labels": {"holo.ingress": "direct"}, "network_mode": "service:x"},
            "Not_A_Label": {"labels": {"holo.ingress": "direct"}},
            "public": {"labels": {"holo.ingress": "public", "holo.port": "80"}},
            "own-tunnel": {"labels": {"dockflare.hostname": "t.example.com"}},
            "plain": {}
        }});
        let found = services(&config).unwrap();
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_owned())
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(
            found.direct,
            names(&[
                "Not_A_Label",
                "bad-port",
                "controller",
                "other-mode",
                "own-caddy"
            ])
        );
        assert_eq!(found.dockflare, names(&["own-tunnel"]));
        assert_eq!(found.all.len(), 8);
    }

    #[test]
    fn needs_a_services_object() {
        assert!(services(&json!({})).is_err());
        assert!(services(&json!({"services": []})).is_err());
        assert_eq!(
            services(&json!({"services": {}})).unwrap(),
            Services::default()
        );
    }

    struct Fixture {
        domain: Option<&'static str>,
        lan_ip: Option<&'static str>,
        tunnel_network: &'static str,
        direct_network: &'static str,
        taken: BTreeSet<String>,
        controller_networks: ControllerNetworks,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                domain: Some("example.com"),
                lan_ip: None,
                tunnel_network: "holo_tunnel_apps",
                direct_network: "holo_direct_apps",
                taken: BTreeSet::new(),
                controller_networks: ControllerNetworks::default(),
            }
        }

        fn with_controller_nets(
            mut self,
            tunnel: &[(&str, &str)],
            direct: &[(&str, &str)],
        ) -> Self {
            self.controller_networks = ControllerNetworks {
                tunnel: tunnel
                    .iter()
                    .map(|(stack, name)| ControllerNet {
                        stack: (*stack).to_owned(),
                        name: (*name).to_owned(),
                    })
                    .collect(),
                direct: direct
                    .iter()
                    .map(|(stack, name)| ControllerNet {
                        stack: (*stack).to_owned(),
                        name: (*name).to_owned(),
                    })
                    .collect(),
            };
            self
        }

        fn settings(&self) -> Settings<'_> {
            Settings {
                domain: self.domain,
                lan_ip: self.lan_ip,
                tunnel_network: self.tunnel_network,
                direct_network: self.direct_network,
                public_group: "public-default-bypass",
                private_group: "authenticated-sso",
                taken: &self.taken,
                controller_networks: &self.controller_networks,
            }
        }

        fn plan(&self, services: &Value) -> Plan {
            plan(&json!({ "services": services }), &self.settings())
        }

        fn render(&self, services: &Value) -> String {
            render(&self.plan(services))
        }
    }

    impl Route {
        fn label(&self, key: &str) -> Option<&str> {
            self.labels
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.as_str())
        }
    }

    fn public_web() -> Value {
        json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "8080"},
            "networks": {"default": null}
        }})
    }

    #[test]
    fn renders_a_public_route_on_the_stack_tunnel_network() {
        assert_eq!(
            Fixture::new().render(&public_web()),
            format!(
                "{HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel_apps\"\n    external: true\n\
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
        assert_eq!(
            route.label("dockflare.service"),
            Some("http://admin.internal:9000")
        );
        assert_eq!(
            route.label("dockflare.access.groups"),
            Some("authenticated-sso")
        );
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
            "funnel": {"labels": {"holo.ingress": "funnel", "holo.port": "80"}},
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
        assert!(plan.warnings[1].starts_with("funnel: holo.ingress must be"));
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
        assert!(plan.uses_own(Net::Tunnel));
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
        let plan = fx.plan(&services);
        assert!(!plan.uses_own(Net::Tunnel));
        let out = fx.render(&services);
        assert!(out.contains("dockflare.service: \"http://192.0.2.10:32400\""));
        assert!(!out.contains("networks:"));
    }

    #[test]
    fn host_mode_tunnel_routes_bracket_ipv6_addresses() {
        let mut fx = Fixture::new();
        fx.lan_ip = Some("2001:db8::10");
        let out = fx.render(&json!({"media": {
            "labels": {"holo.ingress": "private", "holo.port": "32400"},
            "network_mode": "host"
        }}));

        assert!(out.contains("dockflare.service: \"http://[2001:db8::10]:32400\""));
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
            "labels": {"holo.ingress": "funnel"}, "network_mode": "service:vpn"
        }}));
        assert!(plan.warnings[0].contains("holo.ingress must be"));
        // The missing domain wins over a missing port.
        let plan = fx.plan(&json!({"y": {"labels": {"holo.ingress": "public"}}}));
        assert!(plan.warnings.is_empty() && plan.needs_domain);
    }

    #[test]
    fn values_are_quoted_and_planning_is_stable() {
        let mut fx = Fixture::new();
        fx.tunnel_network = "tun$net_apps";
        let services = json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "80"},
            "hostname": "web$x", "networks": {"default": null}
        }});
        let out = fx.render(&services);
        assert!(out.contains("name: \"tun$$net_apps\""));
        assert!(out.contains("dockflare.service: \"http://web$$x:80\""));
        assert_eq!(out, fx.render(&services));
    }

    #[test]
    fn writes_nothing_for_an_empty_plan_and_removes_stale_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        let fx = Fixture::new();

        write(&stack, &Plan::default()).unwrap();
        assert!(!tmp.path().join(FILE).exists());

        write(&stack, &fx.plan(&public_web())).unwrap();
        assert!(tmp.path().join(FILE).is_file());

        remove(&stack).unwrap();
        remove(&stack).unwrap();
        assert!(!tmp.path().join(FILE).exists());
    }

    fn controller_with(extra: &Value) -> Value {
        let mut service = json!({
            "labels": {"holo.ingress.controller": "tunnel"},
            "networks": {"dockflare_egress": null}
        });
        for (key, value) in extra.as_object().unwrap() {
            service[key] = value.clone();
        }
        json!({ "cloudflared": service })
    }

    #[test]
    fn fresh_controller_with_no_discovered_networks_writes_nothing() {
        let fx = Fixture::new();
        let services = controller_with(&json!({}));
        let plan = fx.plan(&services);
        assert!(plan.is_empty());
        assert!(!plan.uses_own(Net::Tunnel));
    }

    #[test]
    fn controllers_join_discovered_tunnel_networks_without_a_route() {
        let fx = Fixture::new().with_controller_nets(
            &[("apps", "holo_tunnel_apps"), ("media", "holo_tunnel_media")],
            &[],
        );
        let services = controller_with(&json!({}));
        let plan = fx.plan(&services);
        assert!(!plan.uses_own(Net::Tunnel));
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(
            fx.render(&services),
            format!(
                "{HEADER}networks:\n  holo_tunnel_apps:\n    name: \"holo_tunnel_apps\"\n    \
                 external: true\n  holo_tunnel_media:\n    name: \"holo_tunnel_media\"\n    \
                 external: true\nservices:\n  \"cloudflared\":\n    networks:\n      \
                 holo_tunnel_apps: {{}}\n      holo_tunnel_media: {{}}\n"
            )
        );
    }

    #[test]
    fn controller_keeps_default_only_when_it_already_uses_default() {
        let fx = Fixture::new().with_controller_nets(&[("apps", "holo_tunnel_apps")], &[]);
        let on_default = controller_with(&json!({"networks": {"default": null}}));
        let out = fx.render(&on_default);
        assert!(out.contains("    networks:\n      default: {}\n      holo_tunnel_apps: {}\n"));

        let own = controller_with(&json!({"networks": {"backend": null}}));
        let out = fx.render(&own);
        assert!(out.contains("    networks:\n      holo_tunnel_apps: {}\n"));
        assert!(!out.contains("default: {}"));
    }

    #[test]
    fn controller_and_routed_service_in_same_stack_deduplicate_own_network() {
        let mut fx = Fixture::new().with_controller_nets(
            &[("apps", "holo_tunnel_apps"), ("infra", "holo_tunnel_infra")],
            &[],
        );
        fx.tunnel_network = "holo_tunnel_infra";
        let services = json!({
            "cloudflared": {
                "labels": {"holo.ingress.controller": "tunnel"},
                "networks": {"dockflare_egress": null}
            },
            "tool": {
                "labels": {"holo.ingress": "private", "holo.port": "8080"},
                "networks": {"default": null}
            }
        });
        let plan = fx.plan(&services);
        assert!(plan.uses_own(Net::Tunnel));
        let out = fx.render(&services);
        assert_eq!(out.matches("holo_tunnel_infra").count(), 1, "{out}");
        assert!(
            out.contains("  holo_tunnel:\n    name: \"holo_tunnel_infra\""),
            "{out}"
        );
        assert!(
            out.contains("  holo_tunnel_apps:\n    name: \"holo_tunnel_apps\""),
            "{out}"
        );
        assert!(
            out.contains(
                "  \"cloudflared\":\n    networks:\n      holo_tunnel: {}\n      \
                 holo_tunnel_apps: {}\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("  \"tool\":\n    networks:\n      default: {}\n      holo_tunnel: {}\n"),
            "{out}"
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
                "networks": {"dockflare_egress": null}
            }
        });
        let fx = Fixture::new().with_controller_nets(&[("apps", "holo_tunnel_apps")], &[]);
        let plan = fx.plan(&services);
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(plan.warnings, Vec::<String>::new());
        assert_eq!(
            fx.render(&services),
            format!(
                "{HEADER}networks:\n  holo_tunnel_apps:\n    name: \"holo_tunnel_apps\"\n    \
                 external: true\nservices:\n  \"dockflare-cloudflared\":\n    networks:\n      \
                 holo_tunnel_apps: {{}}\n"
            )
        );
    }

    /// cloudflared shares no network with a service that sets its own
    /// Dockflare route without `holo.ingress`, so holo warns.
    #[test]
    fn own_route_labels_that_no_controller_reaches_warn() {
        let fx = Fixture::new();
        let own = |extra: &[(&str, &str)]| {
            let mut labels = json!({
                "dockflare.enable": "true",
                "dockflare.hostname": "web.example.com",
                "dockflare.service": "http://web:80"
            });
            for (key, value) in extra {
                labels[*key] = json!(value);
            }
            json!({"web": {"labels": labels, "networks": {"default": null}}})
        };
        let plan = fx.plan(&own(&[]));
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
        assert!(plan.warnings[0].starts_with("web: dockflare.enable is set without holo.ingress"));
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(
            fx.plan(&own(&[("holo.networks", "none")])).warnings.len(),
            1
        );
        for quiet in [
            [("holo.ingress", "none")],
            [("dockflare.enable", "false")],
            [("holo.networks", "ui")],
        ] {
            assert_eq!(
                fx.plan(&own(&quiet)).warnings,
                Vec::<String>::new(),
                "{quiet:?}"
            );
        }
    }

    #[test]
    fn controllers_get_no_route_whatever_their_labels() {
        let mut fx = Fixture::new().with_controller_nets(&[("apps", "holo_tunnel_apps")], &[]);
        fx.domain = None;
        let services = controller_with(&json!({"labels": {
            "holo.ingress.controller": "tunnel", "holo.ingress": "public", "holo.port": "80"
        }}));
        let plan = fx.plan(&services);
        assert!(!plan.is_empty());
        assert_eq!(plan.routes().count(), 0);
        assert!(plan.warnings.is_empty() && !plan.needs_domain);
        assert!(!fx.render(&services).contains("labels:"));
    }

    #[test]
    fn controllers_with_a_network_mode_get_nothing_silently() {
        let fx = Fixture::new().with_controller_nets(&[("apps", "holo_tunnel_apps")], &[]);
        for mode in ["host", "service:vpn"] {
            let services = controller_with(&json!({"network_mode": mode}));
            assert_eq!(fx.plan(&services), Plan::default(), "{mode}");
            assert_eq!(controller_kinds(&json!({"services": services})), Vec::new());
        }
    }

    #[test]
    fn other_controller_values_are_ignored() {
        let fx = Fixture::new().with_controller_nets(&[("apps", "holo_tunnel_apps")], &[]);
        let plan = fx.plan(&json!({"proxy": {
            "labels": {"holo.ingress.controller": "caddy"},
            "networks": {"default": null}
        }}));
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn lists_declared_controller_kinds() {
        let config = json!({"services": {
            "caddy": {"labels": {"holo.ingress.controller": "direct"}},
            "cloudflared": {"labels": {"holo.ingress.controller": "tunnel"}},
            "host_caddy": {"labels": {"holo.ingress.controller": "direct"}, "network_mode": "host"}
        }});
        assert_eq!(controller_kinds(&config), vec![Net::Tunnel, Net::Direct]);
    }

    fn direct_media(extra: &Value) -> Value {
        let mut service = json!({
            "labels": {"holo.ingress": "direct", "holo.port": "32400"},
            "networks": {"default": null}
        });
        for (key, value) in extra.as_object().unwrap() {
            service[key] = value.clone();
        }
        json!({ "media": service })
    }

    #[test]
    fn renders_a_direct_route_on_the_stack_direct_network() {
        let fx = Fixture::new();
        let plan = fx.plan(&direct_media(&json!({})));
        assert!(plan.uses_own(Net::Direct) && !plan.uses_own(Net::Tunnel));
        assert!(plan.routes_on(Net::Direct) && !plan.routes_on(Net::Tunnel));
        assert_eq!(
            fx.render(&direct_media(&json!({}))),
            format!(
                "{HEADER}networks:\n  holo_direct:\n    name: \"holo_direct_apps\"\n    external: true\n\
                 services:\n  \"media\":\n    networks:\n      default: {{}}\n      holo_direct: {{}}\n    \
                 labels:\n      holo.caddy: \"media.example.com\"\n      \
                 holo.caddy.reverse_proxy: \"{{{{upstreams 32400}}}}\"\n      \
                 caddy_ingress_network: \"holo_direct_apps\"\n      \
                 holo.ingress.hostname: \"media.example.com\"\n"
            )
        );
    }

    #[test]
    fn direct_routes_follow_the_network_rules() {
        let own = direct_media(&json!({"networks": {"backend": null}}));
        let out = Fixture::new().render(&own);
        assert!(out.contains("    networks:\n      holo_direct: {}\n    labels:"));
        assert!(!out.contains("default: {}"));
    }

    #[test]
    fn direct_host_mode_targets_a_socket_address() {
        let host = direct_media(&json!({"network_mode": "host"}));
        let mut fx = Fixture::new();
        assert!(fx.plan(&host).warnings[0].contains("needs lan_ip"));
        for (ip, upstream) in [
            ("192.0.2.10", "192.0.2.10:32400"),
            ("2001:db8::10", "[2001:db8::10]:32400"),
        ] {
            fx.lan_ip = Some(ip);
            let plan = fx.plan(&host);
            assert!(!plan.uses_own(Net::Direct));
            let route = plan.routes().next().unwrap();
            assert_eq!(route.label("holo.caddy.reverse_proxy"), Some(upstream));
            assert_eq!(route.label(CADDY_INGRESS_NETWORK), None);
            let out = fx.render(&host);
            assert!(!out.contains("networks:"));
            assert!(!out.contains(CADDY_INGRESS_NETWORK));
        }
    }

    #[test]
    fn own_caddy_labels_get_the_direct_network_and_caddy_ingress_network() {
        let mut fx = Fixture::new();
        fx.domain = None;
        for key in [
            "holo.caddy",
            "holo.caddy.",
            "holo.caddy_0",
            "holo.caddy.reverse_proxy",
            "holo.caddy_12.tls",
        ] {
            let services = direct_media(&json!({"labels": {"holo.ingress": "direct", key: "x"}}));
            let plan = fx.plan(&services);
            assert!(plan.uses_own(Net::Direct), "{key}");
            assert_eq!(plan.routes().count(), 0, "{key}");
            assert!(plan.warnings.is_empty() && !plan.needs_domain, "{key}");
            let out = fx.render(&services);
            assert!(
                out.contains("caddy_ingress_network: \"holo_direct_apps\""),
                "{key}: {out}"
            );
            assert!(!out.contains("holo.ingress.hostname"), "{key}: {out}");
        }
        // When the service already sets caddy_ingress_network, holo leaves it alone.
        let explicit = direct_media(&json!({"labels": {
            "holo.ingress": "direct", "holo.caddy": "media.example.org",
            "caddy_ingress_network": "custom"
        }}));
        let out = fx.render(&explicit);
        assert!(out.contains("holo_direct: {}"));
        assert!(!out.contains("labels:"), "{out}");
    }

    #[test]
    fn other_labels_cancel_no_route() {
        let fx = Fixture::new();
        for key in [
            "caddy",
            "caddy.reverse_proxy",
            "caddy_ingress_network",
            "holo.caddyfile",
            "holo.caddy_",
            "holo.caddy_x",
            "holo.caddy_1x",
            "holo.caddy_1_2",
            "dockflare.hostname",
        ] {
            let services = direct_media(&json!({"labels": {
                "holo.ingress": "direct", "holo.port": "32400", key: "x"
            }}));
            assert_eq!(fx.plan(&services).routes().count(), 1, "{key}");
        }
        // Caddy labels do not count for a tunnel route either.
        let plan = fx.plan(&json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "80", "holo.caddy_0": "(snippet)"},
            "networks": {"default": null}
        }}));
        assert_eq!(plan.routes().next().unwrap().kind, Kind::Public);
    }

    #[test]
    fn direct_controllers_join_discovered_direct_networks() {
        let fx = Fixture::new().with_controller_nets(&[], &[("media", "holo_direct_media")]);
        let services = json!({"caddy": {
            "labels": {"holo.ingress.controller": "direct", "holo.ingress": "public"},
            "networks": {"caddy_internal": null, "caddy_egress": null}
        }});
        let plan = fx.plan(&services);
        assert!(!plan.uses_own(Net::Direct) && !plan.uses_own(Net::Tunnel));
        assert_eq!(plan.routes().count(), 0);
        assert!(
            fx.render(&services)
                .ends_with("  \"caddy\":\n    networks:\n      holo_direct_media: {}\n")
        );
    }

    #[test]
    fn both_kinds_declare_both_networks() {
        let mut services = direct_media(&json!({}));
        services["web"] = public_web()["web"].clone();
        let fx = Fixture::new();
        let plan = fx.plan(&services);
        assert!(plan.routes_on(Net::Tunnel) && plan.routes_on(Net::Direct));
        let out = fx.render(&services);
        assert!(out.starts_with(&format!(
            "{HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel_apps\"\n    external: true\n  \
             holo_direct:\n    name: \"holo_direct_apps\"\n    external: true\nservices:\n"
        )));
    }

    #[test]
    fn direct_routes_share_the_route_checks() {
        // A name another stack uses gets no route, as for tunnel routes.
        let mut fx = Fixture::new();
        fx.taken.insert("media".to_owned());
        assert_eq!(fx.plan(&direct_media(&json!({}))), Plan::default());
        // Without public_domain the stack reports it once and wires nothing.
        let mut fx = Fixture::new();
        fx.domain = None;
        let plan = fx.plan(&direct_media(&json!({})));
        assert!(plan.is_empty() && plan.warnings.is_empty() && plan.needs_domain);
    }

    #[test]
    fn warns_about_a_caddy_ingress_network_on_a_direct_route() {
        let fx = Fixture::new();
        let services = direct_media(&json!({"labels": {
            "holo.ingress": "direct", "holo.port": "32400", "caddy_ingress_network": "lan-only"
        }}));
        let plan = fx.plan(&services);
        assert_eq!(plan.routes().count(), 1);
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].starts_with("media: caddy_ingress_network names another network"));
        assert!(!plan.warnings[0].contains("lan-only"));
        // Does not overwrite the user's caddy_ingress_network label.
        assert!(!fx.render(&services).contains(CADDY_INGRESS_NETWORK));
        // Naming this stack's direct network, or a host-mode route, is fine.
        let named = direct_media(&json!({"labels": {
            "holo.ingress": "direct", "holo.port": "32400",
            "caddy_ingress_network": "holo_direct_apps"
        }}));
        assert_eq!(fx.plan(&named).warnings, Vec::<String>::new());
        let mut host = Fixture::new();
        host.lan_ip = Some("192.0.2.10");
        let services = direct_media(&json!({"network_mode": "host", "labels": {
            "holo.ingress": "direct", "holo.port": "32400", "caddy_ingress_network": "lan-only"
        }}));
        assert_eq!(host.plan(&services).warnings, Vec::<String>::new());
        // A tunnel route does not care.
        let plan = fx.plan(&json!({"web": {
            "labels": {"holo.ingress": "public", "holo.port": "80", "caddy_ingress_network": "x"},
            "networks": {"default": null}
        }}));
        assert_eq!(plan.warnings, Vec::<String>::new());
    }

    #[test]
    fn own_caddy_labels_need_no_ingress_network_warning() {
        let plan = Fixture::new().plan(&direct_media(&json!({"labels": {
            "holo.ingress": "direct", "holo.caddy": "media.example.org",
            "caddy_ingress_network": "lan-only"
        }})));
        assert_eq!(plan.routes().count(), 0);
        assert_eq!(plan.warnings, Vec::<String>::new());
    }
}
