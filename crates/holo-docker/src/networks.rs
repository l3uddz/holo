//! Per-stack network naming, collision checks, and cross-stack link networks
//! (`holo.networks`), written to `.compose.auto.networks.yml`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Result, bail, ensure};
use holo_config::{Config, Key};
use holo_templates::managed;
use holo_templates::scaffold::Template;
use serde_json::{Map, Value};
use tracing::debug;

use crate::compose::{HEADER, yaml_string as quote};
use crate::files;
use crate::ingress::Net;
use crate::stack::Stack;

/// Generated override file for cross-stack link networks; keep it out of
/// version control.
pub(crate) const FILE: &str = crate::compose::NETWORKS_FILE;

/// Label that attaches a service to one or more cross-stack link networks.
pub(crate) const LABEL: &str = "holo.networks";

/// Compose key of the stack's default network.
const DEFAULT_KEY: &str = "default";

/// Docker label stamping the link name on a holo-managed link network.
pub(crate) const LINK_LABEL: &str = "holo.link";

/// Docker label stamping `tunnel` or `direct` on a holo-managed ingress
/// network.
pub(crate) const INGRESS_LABEL: &str = "holo.ingress.network";

/// The configured prefix for ingress kind `net`.
pub(crate) fn ingress_prefix(config: &Config, net: Net) -> &str {
    let key = match net {
        Net::Tunnel => Key::TunnelNetwork,
        Net::Direct => Key::DirectNetwork,
    };
    config.get(key).unwrap_or_default()
}

/// The default Docker network of registered stack `stack`.
pub(crate) use crate::compose::stack_default;

/// The per-stack ingress Docker network of registered stack `stack`.
pub(crate) fn stack_ingress(config: &Config, stack: &str, net: Net) -> String {
    format!("{}_{stack}", ingress_prefix(config, net))
}

/// The Docker network name of link `name`.
pub(crate) fn link_docker_name(docker_network: &str, name: &str) -> String {
    format!("{docker_network}_link_{name}")
}

/// The Compose key of link `name` in `.compose.auto.networks.yml`.
pub(crate) fn link_compose_key(name: &str) -> String {
    format!("holo_link_{name}")
}

/// Fails if `docker_network`, `tunnel_network`, and `direct_network` are not
/// pairwise distinct.
pub(crate) fn check_distinct_prefixes(config: &Config) -> Result<()> {
    let docker = config.docker_network();
    let tunnel = ingress_prefix(config, Net::Tunnel);
    let direct = ingress_prefix(config, Net::Direct);
    ensure!(
        docker != tunnel && docker != direct && tunnel != direct,
        "docker_network, tunnel_network and direct_network must be distinct \
         (got docker_network={docker}, tunnel_network={tunnel}, direct_network={direct})"
    );
    Ok(())
}

/// Fails when any network derived for registered stack `stack` (its default,
/// tunnel, direct, or `link_names`) collides with another registered stack's
/// derived networks, the link namespace, bare ingress prefixes, or managed
/// template networks.
pub(crate) fn check_collisions(
    config: &Config,
    stack: &str,
    link_names: &BTreeSet<String>,
) -> Result<()> {
    check_distinct_prefixes(config)?;
    let own_stack = stack_networks(config, stack);
    let own_links: Vec<String> = link_names
        .iter()
        .map(|name| link_docker_name(config.docker_network(), name))
        .collect();
    check_reserved_prefixes(config, stack, &own_stack, &own_links)?;
    check_other_stacks(config, stack, &own_stack, &own_links)?;
    check_template_networks(config, stack, &own_stack, &own_links)
}

fn stack_networks(config: &Config, stack: &str) -> [String; 3] {
    [
        stack_default(config, stack),
        stack_ingress(config, stack, Net::Tunnel),
        stack_ingress(config, stack, Net::Direct),
    ]
}

fn check_reserved_prefixes(
    config: &Config,
    stack: &str,
    own_stack: &[String; 3],
    own_links: &[String],
) -> Result<()> {
    let link_prefix = format!("{}_link_", config.docker_network());
    let bare = [
        ingress_prefix(config, Net::Tunnel),
        ingress_prefix(config, Net::Direct),
    ];
    for net in own_stack {
        ensure!(
            !net.starts_with(&link_prefix),
            "stack `{stack}` derives network `{net}`, which collides with the `{link_prefix}*` \
             link network namespace; choose another stack name or prefix"
        );
    }
    for net in own_stack.iter().chain(own_links) {
        ensure!(
            !bare.contains(&net.as_str()),
            "stack `{stack}` derives network `{net}`, which collides with an ingress network \
             prefix; choose another stack name or prefix"
        );
    }
    Ok(())
}

fn check_other_stacks(
    config: &Config,
    stack: &str,
    own_stack: &[String; 3],
    own_links: &[String],
) -> Result<()> {
    for other in config.stacks().keys() {
        if other == stack {
            continue;
        }
        let other_nets = stack_networks(config, other);
        for net in own_stack.iter().chain(own_links) {
            ensure!(
                !other_nets.contains(net),
                "network `{net}` of stack `{stack}` collides with a network of registered stack \
                 `{other}`; rename one stack or change the network prefixes"
            );
        }
    }
    Ok(())
}

fn check_template_networks(
    config: &Config,
    stack: &str,
    own_stack: &[String; 3],
    own_links: &[String],
) -> Result<()> {
    let template_nets = managed_template_networks(config);
    for net in own_stack.iter().chain(own_links) {
        ensure!(
            !template_nets.contains(net),
            "network `{net}` of stack `{stack}` collides with a managed template network; \
             choose another stack name, link name, or prefix"
        );
    }
    check_own_template_networks(config, stack)
}

/// Refuses when any managed template network declared by `stack` itself
/// collides with another registered stack's derived default/tunnel/direct
/// networks.
fn check_own_template_networks(config: &Config, stack: &str) -> Result<()> {
    let Some(path) = config.stacks().get(stack) else {
        return Ok(());
    };
    let mut own_templates = BTreeSet::new();
    collect_stack_template_nets(stack, path, &mut own_templates);
    if own_templates.is_empty() {
        return Ok(());
    }
    for other in config.stacks().keys() {
        if other == stack {
            continue;
        }
        for net in stack_networks(config, other) {
            ensure!(
                !own_templates.contains(&net),
                "managed template network `{net}` of stack `{stack}` collides with a network of \
                 registered stack `{other}`; rename the service, the stack, or the network prefixes"
            );
        }
    }
    Ok(())
}

/// Every fixed Docker network name (`holo_<service>_internal`,
/// `holo_<service>_egress`) declared by managed template files across
/// registered stacks.
fn managed_template_networks(config: &Config) -> BTreeSet<String> {
    let mut nets = BTreeSet::new();
    for (name, path) in config.stacks() {
        collect_stack_template_nets(name, path, &mut nets);
    }
    nets
}

fn collect_stack_template_nets(name: &str, path: &std::path::Path, nets: &mut BTreeSet<String>) {
    let services = match Stack::open(path).and_then(|stack| stack.services()) {
        Ok(services) => services,
        Err(err) => {
            debug!("not checking template networks of stack {name}: {err:#}");
            return;
        }
    };
    for service in services {
        collect_service_template_nets(&service, nets);
    }
}

fn collect_service_template_nets(service: &crate::stack::Service, nets: &mut BTreeSet<String>) {
    let Ok(Some(found)) = managed::inspect(service.dir()) else {
        return;
    };
    let Some((template, _)) = found.header.built_in() else {
        return;
    };
    let svc = &found.header.service;
    nets.insert(format!("holo_{svc}_internal"));
    if matches!(template, Template::Dockflare | Template::Caddy) {
        nets.insert(format!("holo_{svc}_egress"));
    }
}

/// One service wired to one or more cross-stack link networks.
#[derive(Debug, PartialEq, Eq)]
struct Wiring {
    service: String,
    keep_default: bool,
    links: Vec<String>,
}

/// The planned `.compose.auto.networks.yml` override.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Sorted unique link names referenced by at least one wired service.
    pub(crate) links: BTreeSet<String>,
    wirings: Vec<Wiring>,
    /// Warnings (naming services, never label values).
    pub(crate) warnings: Vec<String>,
}

impl Plan {
    /// Whether no service joins a link network, so no file is written.
    pub(crate) fn is_empty(&self) -> bool {
        self.wirings.is_empty()
    }
}

/// Plans `.compose.auto.networks.yml` from `docker compose config --format json`
/// output, checking reserved `holo_link_*` network keys in both `config` and
/// the optional `--no-interpolate` `raw` configuration so inactive profiles are
/// covered too. Fails on an invalid `holo.networks` label value without echoing it.
pub(crate) fn plan(config: &Value, raw: Option<&Value>) -> Result<Plan> {
    let mut plan = Plan::default();
    let services = config.get("services").and_then(Value::as_object);
    for (name, service) in services.into_iter().flatten() {
        let Some(links) = parse_service_links(name, service)? else {
            continue;
        };
        if service.get("network_mode").is_some() {
            plan.warnings.push(format!(
                "{name}: holo cannot attach link networks to a service with network_mode"
            ));
            continue;
        }
        let keep_default = service
            .get("networks")
            .and_then(Value::as_object)
            .is_some_and(|nets| nets.contains_key(DEFAULT_KEY));
        plan.links.extend(links.iter().cloned());
        plan.wirings.push(Wiring {
            service: name.clone(),
            keep_default,
            links: links.into_iter().collect(),
        });
    }
    check_reserved_network_keys(config, &plan.links)?;
    if let Some(raw) = raw {
        check_reserved_network_keys(raw, &plan.links)?;
    }
    Ok(plan)
}

/// Refuses when the stack's own `networks:` map already declares a Compose key
/// (`holo_link_<name>`) that `.compose.auto.networks.yml` would overwrite,
/// which would silently attach unlabeled services on that key to the link
/// network.
fn check_reserved_network_keys(config: &Value, links: &BTreeSet<String>) -> Result<()> {
    let Some(declared) = config.get("networks").and_then(Value::as_object) else {
        return Ok(());
    };
    for link in links {
        let key = link_compose_key(link);
        ensure!(
            !declared.contains_key(&key),
            "this stack already declares network key `{key}`, which holo reserves for \
             `holo.networks: {link}`; rename the stack's network key"
        );
    }
    Ok(())
}

fn parse_service_links(name: &str, service: &Value) -> Result<Option<BTreeSet<String>>> {
    let labels = service.get("labels").and_then(Value::as_object);
    let Some(raw) = label(labels, LABEL) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "none" {
        return Ok(None);
    }
    let mut links = BTreeSet::new();
    for entry in trimmed.split(',') {
        let entry = entry.trim();
        if !is_link_name(entry) {
            bail!(
                "{name}: {LABEL} entries must be 1 to 63 lowercase letters, digits, '_' and '-', \
                 starting with a letter or digit"
            );
        }
        links.insert(entry.to_owned());
    }
    Ok(Some(links))
}

fn label<'a>(labels: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    labels?.get(key)?.as_str()
}

/// Valid link network name: 1 to 63 lowercase ASCII letters, digits, `_` and
/// `-`, starting with a letter or digit.
pub(crate) fn is_link_name(name: &str) -> bool {
    let start = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&name.len())
        && name.starts_with(start)
        && name.chars().all(|c| start(c) || matches!(c, '_' | '-'))
}

fn render(plan: &Plan, docker_network: &str) -> String {
    let mut out = format!("{HEADER}networks:\n");
    for link in &plan.links {
        let _ = write!(
            out,
            "  {}:\n    name: {}\n    external: true\n",
            link_compose_key(link),
            quote(&link_docker_name(docker_network, link))
        );
    }
    out.push_str("services:\n");
    for wiring in &plan.wirings {
        render_wiring(&mut out, wiring);
    }
    out
}

fn render_wiring(out: &mut String, wiring: &Wiring) {
    let _ = writeln!(out, "  {}:", quote(&wiring.service));
    out.push_str("    networks:\n");
    if wiring.keep_default {
        out.push_str("      default: {}\n");
    }
    for link in &wiring.links {
        let _ = writeln!(out, "      {}: {{}}", link_compose_key(link));
    }
}

/// Replaces `.compose.auto.networks.yml` for `plan`, or removes it when empty.
/// Returns whether an existing file was removed because the plan is empty.
pub(crate) fn write(stack: &Stack, plan: &Plan, docker_network: &str) -> Result<bool> {
    if plan.is_empty() {
        return remove(stack);
    }
    files::write_atomic(&stack.root().join(FILE), render(plan, docker_network))?;
    Ok(false)
}

/// Removes an old `.compose.auto.networks.yml`. Returns whether one existed.
pub(crate) fn remove(stack: &Stack) -> Result<bool> {
    files::remove_existing(&stack.root().join(FILE))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use holo_templates::scaffold::{self, Source};

    fn config_with(tmp: &TempDir, stacks: &[&str]) -> Config {
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        for name in stacks {
            let root = tmp.path().join(name);
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join(".holo-stack"), "").unwrap();
            config.add_stack(name, &root).unwrap();
        }
        config
    }

    #[test]
    fn derives_stack_ingress_and_link_names() {
        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["apps"]);
        assert_eq!(stack_default(&config, "apps"), "holo_apps");
        assert_eq!(
            stack_ingress(&config, "apps", Net::Tunnel),
            "holo_tunnel_apps"
        );
        assert_eq!(
            stack_ingress(&config, "apps", Net::Direct),
            "holo_direct_apps"
        );
        assert_eq!(
            link_docker_name(config.docker_network(), "postgres"),
            "holo_link_postgres"
        );
        assert_eq!(link_compose_key("postgres"), "holo_link_postgres");
    }

    #[test]
    fn refuses_equal_network_prefixes() {
        let tmp = TempDir::new().unwrap();
        let mut config = config_with(&tmp, &["apps"]);
        config.set(Key::TunnelNetwork, "holo").unwrap();
        let err = check_collisions(&config, "apps", &BTreeSet::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("must be distinct"), "{err}");

        let tmp = TempDir::new().unwrap();
        let mut config = config_with(&tmp, &["apps"]);
        config.set(Key::TunnelNetwork, "holo_edge").unwrap();
        config.set(Key::DirectNetwork, "holo_edge").unwrap();
        assert!(check_collisions(&config, "apps", &BTreeSet::new()).is_err());
    }

    #[test]
    fn detects_collisions_bidirectionally() {
        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["apps", "tunnel_apps"]);
        for target in ["apps", "tunnel_apps"] {
            let err = check_collisions(&config, target, &BTreeSet::new())
                .unwrap_err()
                .to_string();
            assert!(err.contains("holo_tunnel_apps"), "{target}: {err}");
        }
    }

    #[test]
    fn refuses_link_namespace_bare_prefixes_and_template_collisions() {
        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["link_postgres"]);
        let err = check_collisions(&config, "link_postgres", &BTreeSet::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("holo_link_postgres"), "{err}");

        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["tunnel"]);
        let err = check_collisions(&config, "tunnel", &BTreeSet::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("holo_tunnel"), "{err}");

        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["infra", "dockflare_internal"]);
        let infra = Stack::open(&tmp.path().join("infra")).unwrap();
        scaffold::create(&infra, "dockflare", Source::Template(Template::Dockflare)).unwrap();
        for target in ["dockflare_internal", "infra"] {
            let err = check_collisions(&config, target, &BTreeSet::new())
                .unwrap_err()
                .to_string();
            assert!(err.contains("holo_dockflare_internal"), "{target}: {err}");
        }
    }

    #[test]
    fn refuses_user_declared_holo_link_network_key() {
        let resolved = json!({
            "networks": {"holo_link_postgres": {}},
            "services": {
                "db": {"labels": {"holo.networks": "postgres"}, "networks": {"default": null}},
                "other": {"networks": {"holo_link_postgres": null}}
            }
        });
        let err = plan(&resolved, None).unwrap_err().to_string();
        assert!(err.contains("holo_link_postgres"), "{err}");
    }

    #[test]
    fn refuses_user_declared_holo_link_network_key_in_inactive_profile() {
        let resolved = json!({
            "services": {
                "db": {"labels": {"holo.networks": "postgres"}, "networks": {"default": null}}
            }
        });
        let raw = json!({
            "networks": {"holo_link_postgres": {}},
            "services": {
                "db": {"labels": {"holo.networks": "postgres"}, "networks": {"default": null}},
                "extra": {"profiles": ["debug"], "networks": {"holo_link_postgres": null}}
            }
        });
        let err = plan(&resolved, Some(&raw)).unwrap_err().to_string();
        assert!(err.contains("holo_link_postgres"), "{err}");
    }

    proptest::proptest! {
        #[test]
        fn proptest_link_networks_are_wired_once_per_service_in_name_order(
            links in proptest::collection::btree_set("net-[a-z0-9_-]{1,16}", 1..8),
            default in proptest::bool::ANY,
        ) {
            let names: Vec<_> = links.iter().cloned().collect();
            let listed: Vec<_> = names.iter().rev().chain(&names).map(String::as_str).collect();
            let networks =
                if default { json!({"default": null}) } else { json!({"internal": null}) };
            let config = json!({"services": {"web": {
                "networks": networks,
                "labels": {"holo.networks": listed.join(" , ")}
            }}});
            let planned = plan(&config, None).unwrap();
            assert_eq!(planned.links, links);
            assert_eq!(
                planned.wirings,
                [Wiring { service: "web".into(), keep_default: default, links: names }]
            );
        }
    }

    #[test]
    fn renders_single_and_multiple_links_keeping_default_only_when_present() {
        let resolved = json!({"services": {
            "analytics": {
                "labels": {"holo.networks": "redis, postgres, redis"},
                "networks": {"default": null}
            },
            "db": {
                "labels": {"holo.networks": "postgres"},
                "networks": {"db_internal": null}
            },
            "off": {
                "labels": {"holo.networks": "none"},
                "networks": {"default": null}
            },
            "empty": {
                "labels": {"holo.networks": "   "},
                "networks": {"default": null}
            }
        }});
        let planned = plan(&resolved, None).unwrap();
        assert_eq!(planned.warnings, Vec::<String>::new());
        assert_eq!(
            planned.links,
            BTreeSet::from(["postgres".to_owned(), "redis".to_owned()])
        );
        assert_eq!(
            render(&planned, "holo"),
            format!(
                "{HEADER}networks:\n  holo_link_postgres:\n    name: \"holo_link_postgres\"\n    \
                 external: true\n  holo_link_redis:\n    name: \"holo_link_redis\"\n    \
                 external: true\nservices:\n  \"analytics\":\n    networks:\n      \
                 default: {{}}\n      holo_link_postgres: {{}}\n      holo_link_redis: {{}}\n  \
                 \"db\":\n    networks:\n      holo_link_postgres: {{}}\n"
            )
        );
    }

    #[test]
    fn rejects_invalid_link_names_without_echoing_the_value() {
        for bad in [
            "bad name",
            "Upper",
            "a,,b",
            "a,",
            "-lead",
            "a.b",
            &"a".repeat(64),
        ] {
            let resolved = json!({"services": {
                "web": {"labels": {"holo.networks": bad}, "networks": {"default": null}}
            }});
            let err = plan(&resolved, None).unwrap_err().to_string();
            assert!(
                err.starts_with("web: holo.networks entries must be"),
                "{bad}: {err}"
            );
            assert!(!err.contains(bad), "{bad}: {err}");
        }
    }

    #[test]
    fn warns_and_skips_services_with_network_mode() {
        let resolved = json!({"services": {
            "media": {
                "labels": {"holo.networks": "postgres"},
                "network_mode": "host"
            }
        }});
        let planned = plan(&resolved, None).unwrap();
        assert!(planned.is_empty());
        assert_eq!(planned.warnings.len(), 1);
        assert!(planned.warnings[0].starts_with("media: holo cannot attach link networks"));
    }

    #[test]
    fn writes_escapes_dollar_and_removes_stale_file() {
        let tmp = TempDir::new().unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        let resolved = json!({"services": {
            "web$1": {"labels": {"holo.networks": "db"}, "networks": {"default": null}}
        }});
        let planned = plan(&resolved, None).unwrap();
        assert!(!write(&stack, &planned, "holo$net").unwrap());
        let text = fs::read_to_string(tmp.path().join(FILE)).unwrap();
        assert!(text.contains("name: \"holo$$net_link_db\""), "{text}");
        assert!(text.contains("  \"web$$1\":"), "{text}");

        assert!(write(&stack, &Plan::default(), "holo").unwrap());
        assert!(!tmp.path().join(FILE).exists());
        assert!(!write(&stack, &Plan::default(), "holo").unwrap());
    }
}
