//! Read-only stack, service, template and container facts for the terminal UI.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context as _;
use holo_config::Config;
use holo_sys::process::CancelHandle;
use holo_templates::managed::{self, Action};

use crate::stack::Service;
use crate::target::{self, Order, Selected};

/// How to register the first stack.
pub const EMPTY_HINT: &str = target::NO_STACKS;

/// A snapshot of all registered stacks.
#[derive(Debug, Default)]
pub struct Overview {
    /// Stacks in the order of `holo docker ls`.
    pub stacks: Vec<StackOverview>,
    /// Whether the Docker query succeeded.
    pub docker_available: bool,
}

/// A registered stack, including one whose directory cannot be read.
#[derive(Debug)]
pub struct StackOverview {
    /// The name in the registry.
    pub name: String,
    /// The registered directory.
    pub path: PathBuf,
    /// Whether the stack is enabled.
    pub enabled: bool,
    /// Why the stack files could not be read.
    pub issue: Option<StackIssue>,
    /// Directory and Compose service rows in name order.
    pub rows: Vec<ServiceRow>,
}

/// An error with a registered stack's directory.
#[derive(Debug)]
pub enum StackIssue {
    /// The path does not exist.
    Missing(String),
    /// The directory or its services could not be read.
    Unreadable(String),
}

/// One service directory or a Compose service with containers only.
#[derive(Debug)]
pub struct ServiceRow {
    /// The service directory or Compose service name.
    pub name: String,
    /// File facts, absent on a container-only row.
    pub directory: Option<Directory>,
    /// State of the containers of this Compose service.
    pub containers: Option<Containers>,
}

/// Facts from a service directory.
#[derive(Debug)]
pub struct Directory {
    /// Whether the directory has no disabled marker.
    pub enabled: bool,
    /// Whether a local Compose override exists.
    pub local: bool,
    /// Managed template details, when recognised by its header.
    pub template: Option<Template>,
}

/// Facts from a managed template file.
#[derive(Debug)]
pub struct Template {
    /// The template recorded in the header.
    pub name: String,
    /// The version recorded in the header.
    pub version: String,
    /// A newer version that can replace this file without force.
    pub update: Option<String>,
    /// Whether the file body differs from its recorded checksum.
    pub edited: bool,
}

/// Summary of all containers of a Compose service.
#[derive(Debug, Clone)]
pub struct Containers {
    /// The worst state of these containers.
    pub state: ContainerState,
    /// Number of containers in the running state, including unhealthy ones.
    pub running: usize,
    /// Total number of containers in every state.
    pub total: usize,
    /// Ingress data from a container with a hostname.
    pub route: Option<Route>,
}

/// The ingress labels of a container with a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The ingress kind.
    pub kind: String,
    /// The hostname of the route.
    pub hostname: String,
}

/// Container state, in increasing order of severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerState {
    /// Running and healthy.
    Healthy,
    /// Running without a reported health check.
    Running,
    /// The health check is starting.
    Starting,
    /// Created and never started.
    Created,
    /// Paused.
    Paused,
    /// Exited.
    Exited,
    /// Restarting.
    Restarting,
    /// Docker reported another state.
    Unknown,
    /// Running and unhealthy.
    Unhealthy,
}

const FORMAT: &str = concat!(
    r#"{{.Label "holo.stack"}}{{"\t"}}{{.Label "com.docker.compose.service"}}{{"\t"}}"#,
    r#"{{.State}}{{"\t"}}{{.Status}}{{"\t"}}"#,
    r#"{{.Label "holo.ingress"}}{{"\t"}}{{.Label "holo.ingress.hostname"}}{{"\t"}}"#,
    r#"{{.Label "dockflare.enable"}}{{"\t"}}{{.Label "dockflare.hostname"}}"#,
);

type Services = BTreeMap<String, Containers>;
type Projects = BTreeMap<String, Services>;

/// Reads registered stacks and runs one host-wide Docker query. Errors are
/// part of the snapshot so that the caller can still show the available facts.
#[must_use]
pub fn overview(config: &Config) -> Overview {
    overview_cancellable(config, &CancelHandle::new())
}

/// Like [`overview`], but runs `docker ps` under `cancel` so a TUI exit or
/// restart stops and reaps any in-flight Docker probe without orphaning it.
#[must_use]
pub fn overview_cancellable(config: &Config, cancel: &CancelHandle) -> Overview {
    let ps = docker_ps(config, cancel);
    let projects = ps.as_deref().map_or_default(parse);
    Overview {
        stacks: target::select(config, &[], Order::InfraFirst)
            .unwrap_or_default()
            .iter()
            .map(|stack| read_stack(stack, &projects))
            .collect(),
        docker_available: ps.is_some(),
    }
}

fn docker_ps(config: &Config, cancel: &CancelHandle) -> Option<String> {
    let mut command = Command::new("docker");
    command
        .current_dir(Path::new("/"))
        .args([
            "ps",
            "-a",
            "--filter",
            "label=holo.managed=true",
            "--format",
            FORMAT,
        ])
        .envs(config.preference_exports());
    let output = cancel.output(&mut command).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

fn read_stack(selected: &Selected, projects: &Projects) -> StackOverview {
    let path = selected.path();
    let (services, issue) = match read_services(selected) {
        Ok(services) => (services, None),
        Err(issue) => (Vec::new(), Some(issue)),
    };
    let containers = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| projects.get(name));
    StackOverview {
        name: selected.name.clone(),
        path: path.to_owned(),
        enabled: selected.is_enabled(),
        issue,
        rows: join(services, containers),
    }
}

fn read_services(selected: &Selected) -> Result<Vec<Service>, StackIssue> {
    let path = selected.path();
    match fs::metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(StackIssue::Missing(format!(
                "{} is missing",
                path.display()
            )));
        }
        meta => {
            meta.with_context(|| format!("cannot read {}", path.display()))
                .map_err(|err| StackIssue::Unreadable(format!("{err:#}")))?;
        }
    }
    let stack = selected
        .open()
        .map_err(|err| StackIssue::Unreadable(format!("{err:#}")))?;
    let services = stack
        .services_strictly()
        .map_err(|err| StackIssue::Unreadable(format!("{err:#}")))?;
    if services.is_empty() && !stack.is_stack() {
        return Err(StackIssue::Unreadable(format!(
            "{} is not a stack: it has no service, no compose.yml and no .holo-stack",
            path.display()
        )));
    }
    Ok(services)
}

fn join(services: Vec<Service>, containers: Option<&Services>) -> Vec<ServiceRow> {
    let mut rows = BTreeMap::new();
    for service in services {
        let name = service.id();
        rows.insert(
            name,
            (
                Some(Directory {
                    enabled: service.is_enabled(),
                    local: service.local_path().is_some(),
                    template: template(&service),
                }),
                None,
            ),
        );
    }
    if let Some(containers) = containers {
        for (name, summary) in containers {
            rows.entry(name.clone()).or_default().1 = Some(summary.clone());
        }
    }
    rows.into_iter()
        .map(|(name, (directory, containers))| ServiceRow {
            name,
            directory,
            containers,
        })
        .collect()
}

fn template(service: &Service) -> Option<Template> {
    let file = managed::inspect(service.dir()).ok()??;
    let update = match managed::plan(&file.header, file.edited) {
        Action::Update { to, .. } => Some(to.to_string()),
        _ => None,
    };
    Some(Template {
        version: file.header.version(),
        name: file.header.template,
        update,
        edited: file.edited,
    })
}

fn parse(output: &str) -> Projects {
    let mut projects = Projects::new();
    for line in output.lines() {
        let mut fields = line.split('\t');
        let [
            Some(project),
            Some(service),
            Some(state),
            Some(status),
            Some(kind),
            Some(hostname),
            Some(dockflare_enabled),
            Some(dockflare_hostname),
            None,
        ] = std::array::from_fn(|_| fields.next())
        else {
            continue;
        };
        if project.is_empty() || service.is_empty() {
            continue;
        }
        let state_label = container_state(state, status);
        let route = container_route(kind, hostname, dockflare_enabled, dockflare_hostname);
        projects
            .entry(project.to_owned())
            .or_default()
            .entry(service.to_owned())
            .and_modify(|summary| {
                summary.state = summary.state.max(state_label);
                summary.running += usize::from(state == "running");
                summary.total += 1;
                if summary.route.is_none() {
                    summary.route.clone_from(&route);
                }
            })
            .or_insert(Containers {
                state: state_label,
                running: usize::from(state == "running"),
                total: 1,
                route,
            });
    }
    projects
}

fn container_route(
    kind: &str,
    hostname: &str,
    dockflare_enabled: &str,
    dockflare_hostname: &str,
) -> Option<Route> {
    let (kind, hostname) = if !hostname.is_empty() {
        (kind, hostname)
    } else if dockflare_enabled == "true" && !dockflare_hostname.is_empty() {
        ("tunnel", dockflare_hostname)
    } else {
        return None;
    };
    Some(Route {
        kind: kind.to_owned(),
        hostname: hostname.to_owned(),
    })
}

fn container_state(state: &str, status: &str) -> ContainerState {
    use ContainerState::{
        Created, Exited, Healthy, Paused, Restarting, Running, Starting, Unhealthy, Unknown,
    };
    match state {
        "running" if status.contains("(unhealthy)") => Unhealthy,
        "running" if status.contains("(health: starting)") => Starting,
        "running" if status.contains("(healthy)") => Healthy,
        "running" => Running,
        "restarting" => Restarting,
        "exited" => Exited,
        "created" => Created,
        "paused" => Paused,
        _ => Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use holo_templates::scaffold::Template as Builtin;
    use tempfile::TempDir;

    #[test]
    fn parses_only_fixed_fields_and_keeps_the_worst_replica_state() {
        let projects = parse(concat!(
            "media\tplex\trunning\tUp (healthy)\tdirect\tplex.example.com\t\t\n",
            "media\tplex\texited\tExited (1)\t\t\t\t\n",
            "media\tplex\trunning\tUp (unhealthy)\t\t\t\t\n",
            "media\tstarting\trunning\tUp (health: starting)\tprivate\t\t\t\n",
            "media\tmissing\trunning\tUp\t\t\ttrue\n",
            "media\textra\trunning\tUp\t\t\ttrue\textra.example.com\tmore\n",
            "media\t\trunning\tUp\t\t\t\t\n",
        ));
        let media = &projects["media"];
        let plex = &media["plex"];
        assert_eq!(plex.state, ContainerState::Unhealthy);
        assert_eq!((plex.running, plex.total), (2, 3));
        assert_eq!(
            plex.route,
            Some(Route {
                kind: "direct".into(),
                hostname: "plex.example.com".into()
            })
        );
        assert_eq!(media["starting"].state, ContainerState::Starting);
        assert_eq!(media["starting"].route, None);
        assert_eq!(media.len(), 2);
    }

    #[test]
    fn asks_docker_for_the_fields_that_parse_reads() {
        // Eight fields, so seven tabs; the last two are Dockflare's labels.
        assert_eq!(FORMAT.matches(r#"{{"\t"}}"#).count(), 7);
        assert!(
            FORMAT.ends_with(
                r#"{{.Label "dockflare.enable"}}{{"\t"}}{{.Label "dockflare.hostname"}}"#
            )
        );
    }

    #[test]
    fn parses_an_enabled_dockflare_route() {
        let projects = parse("infra\tdockflare\trunning\tUp\t\t\ttrue\tdockflare.example.com\n");
        assert_eq!(
            projects["infra"]["dockflare"].route,
            Some(Route {
                kind: "tunnel".into(),
                hostname: "dockflare.example.com".into(),
            })
        );
    }

    #[test]
    fn prefers_a_holo_route_to_a_dockflare_route() {
        for kind in ["public", "private", "direct"] {
            let projects = parse(&format!(
                "media\tplex\trunning\tUp\t{kind}\tplex.example.com\ttrue\ttunnel.example.com\n"
            ));
            assert_eq!(
                projects["media"]["plex"].route,
                Some(Route {
                    kind: kind.into(),
                    hostname: "plex.example.com".into(),
                })
            );
        }
    }

    #[test]
    fn ignores_dockflare_routes_without_explicit_enable_or_hostname() {
        for (enabled, hostname) in [
            ("false", "dockflare.example.com"),
            ("", "dockflare.example.com"),
            ("True", "dockflare.example.com"),
            ("true", ""),
        ] {
            let projects = parse(&format!(
                "infra\tdockflare\trunning\tUp\t\t\t{enabled}\t{hostname}\n"
            ));
            assert_eq!(projects["infra"]["dockflare"].route, None);
        }
    }

    #[test]
    fn joins_by_directory_name_and_keeps_sorted_helper_rows() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("media");
        let svc = root.join("plex");
        fs::create_dir_all(&svc).unwrap();
        fs::write(svc.join("compose.yml"), "").unwrap();
        let stack = registered(&tmp, "apps", &root);
        let projects = parse(concat!(
            "media\tplex\trunning\tUp (healthy)\t\t\t\t\n",
            "media\ta-helper\texited\tExited (1)\t\t\t\t\n",
            "apps\tnot-this-project\tcreated\tCreated\t\t\t\t\n",
        ));
        let stack = read_stack(&stack, &projects);
        let [helper, plex] = stack.rows.as_slice() else {
            panic!("expected exactly two rows");
        };
        assert_eq!(helper.name, "a-helper");
        assert!(helper.directory.is_none());
        assert_eq!(plex.name, "plex");
        assert_eq!(
            plex.containers.as_ref().unwrap().state,
            ContainerState::Healthy
        );
    }

    #[test]
    fn reads_disabled_markers_local_override_and_managed_header_without_writes() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("infra");
        let svc = root.join("caddy");
        fs::create_dir_all(&svc).unwrap();
        let compose = svc.join("compose.yml");
        let current = Builtin::Caddy.version();
        let older = current - 1;
        let managed = managed::managed(Builtin::Caddy, "caddy").unwrap().replacen(
            &format!("version={current}"),
            &format!("version={older}"),
            1,
        );
        fs::write(&compose, &managed).unwrap();
        fs::write(root.join(".disabled"), "").unwrap();
        fs::write(svc.join(".disabled"), "").unwrap();
        fs::write(svc.join("compose.local.yml"), "").unwrap();
        let selected = registered(&tmp, "infra", &root);
        let view = read_stack(&selected, &Projects::new());
        assert!(!view.enabled);
        let directory = view.rows[0].directory.as_ref().unwrap();
        assert_eq!((directory.enabled, directory.local), (false, true));
        let template = directory.template.as_ref().unwrap();
        assert_eq!(
            (template.name.as_str(), &template.version),
            ("caddy", &older.to_string())
        );
        assert_eq!(
            (&template.update, template.edited),
            (&Some(current.to_string()), false)
        );
        assert_eq!(fs::read_to_string(&compose).unwrap(), managed);
        assert!(!root.join(".compose.auto.yml").exists());

        fs::write(&compose, format!("{managed}\n# edited\n")).unwrap();
        let view = read_stack(&selected, &Projects::new());
        let template = view.rows[0]
            .directory
            .as_ref()
            .unwrap()
            .template
            .as_ref()
            .unwrap();
        assert_eq!((&template.update, template.edited), (&None, true));
    }

    #[test]
    fn preserves_a_missing_registration() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("gone");
        let stack = read_stack(&registered(&tmp, "media", &root), &Projects::new());
        assert_eq!(stack.name, "media");
        assert_eq!(stack.path, root);
        assert!(matches!(stack.issue, Some(StackIssue::Missing(_))));
        assert!(stack.rows.is_empty());
    }

    #[test]
    fn flags_an_unmarked_empty_directory_as_unreadable_and_accepts_marked() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("unmounted");
        fs::create_dir(&root).unwrap();
        let selected = registered(&tmp, "media", &root);

        let unmarked = read_stack(&selected, &Projects::new());
        assert!(
            matches!(unmarked.issue, Some(StackIssue::Unreadable(ref msg)) if msg.contains("is not a stack")),
            "{:?}",
            unmarked.issue
        );

        fs::write(root.join(".holo-stack"), "").unwrap();
        let marked = read_stack(&selected, &Projects::new());
        assert!(marked.issue.is_none(), "{:?}", marked.issue);
        assert!(marked.rows.is_empty());
    }

    #[test]
    fn container_state_maps_all_states_and_counts_multiple_running_replicas() {
        let cases = [
            ("running", "Up (unhealthy)", ContainerState::Unhealthy),
            ("running", "Up (health: starting)", ContainerState::Starting),
            ("running", "Up (healthy)", ContainerState::Healthy),
            ("running", "Up 2 hours", ContainerState::Running),
            ("restarting", "Restarting", ContainerState::Restarting),
            ("exited", "Exited (0)", ContainerState::Exited),
            ("created", "Created", ContainerState::Created),
            ("paused", "Paused", ContainerState::Paused),
            ("dead", "Dead", ContainerState::Unknown),
        ];
        for (state, status, expected) in cases {
            assert_eq!(container_state(state, status), expected, "{state}/{status}");
        }

        let projects = parse(concat!(
            "media\tapi\trunning\tUp 1 hour\t\t\t\t\n",
            "media\tapi\trunning\tUp 2 hours\t\t\t\t\n",
        ));
        let api = &projects["media"]["api"];
        assert_eq!((api.running, api.total), (2, 2));
    }

    #[test]
    fn overview_returns_stacks_from_isolated_docker_and_read_services_flags_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        const BIN_ENV: &str = "HOLO_TEST_OVERVIEW_BIN";
        const TEST: &str = "overview::tests::overview_returns_stacks_from_isolated_docker_and_read_services_flags_errors";
        let Some(bin_dir) = std::env::var_os(BIN_ENV) else {
            let tmp = TempDir::new().unwrap();
            let bin = tmp.path().join("bin");
            fs::create_dir(&bin).unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--test-threads=1"])
                .env(BIN_ENV, &bin)
                .env(
                    "PATH",
                    std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                        .unwrap(),
                )
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "overview probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let tmp = TempDir::new().unwrap();
        let stack_dir = tmp.path().join("media");
        fs::create_dir(&stack_dir).unwrap();
        fs::write(stack_dir.join(".holo-stack"), "").unwrap();
        let docker = PathBuf::from(bin_dir).join("docker");
        fs::write(
            &docker,
            "#!/bin/sh\nprintf 'media\\tweb\\trunning\\tUp 1 minute\\t\\t\\t\\t\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();

        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config.add_stack("media", &stack_dir).unwrap();

        let view = overview(&config);
        assert!(view.docker_available);
        assert_eq!(view.stacks.len(), 1);
        assert_eq!(view.stacks[0].name, "media");
        assert_eq!(
            view.stacks[0].rows[0].containers.as_ref().unwrap().running,
            1
        );

        let blocker = tmp.path().join("blocker");
        let broken = blocker.join("stack");
        fs::create_dir_all(&broken).unwrap();
        let selected = registered(&tmp, "broken", &broken);
        fs::remove_dir_all(&blocker).unwrap();
        fs::write(&blocker, "").unwrap();
        assert!(matches!(
            read_services(&selected),
            Err(StackIssue::Unreadable(_))
        ));
    }

    fn registered(tmp: &TempDir, name: &str, path: &Path) -> Selected {
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config.add_stack(name, path).unwrap();
        target::select(&config, &[], Order::InfraFirst)
            .unwrap()
            .remove(0)
    }
}
