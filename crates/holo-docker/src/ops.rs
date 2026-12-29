//! Service container operations: `holo docker ps`, `logs`, `restart`, and `exec`.
//!
//! These commands inspect or act on existing holo-managed containers directly
//! through `docker`, without regenerating Compose files or taking a stack lock.

use std::io::{self, ErrorKind, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use holo_config::Config;
use holo_log::{done, note, step};
use holo_sys::process::exit_code;
use holo_sys::signals::ConditionalDefaults;
use tracing::debug;

use crate::address::{self, Address, Found, Lookup};
use crate::exec::Cmd;
use crate::interrupt::{self, Interrupt};
use crate::labels::{MANAGED, STACK};
use crate::stack::{check_compose_name, is_compose_name};
use crate::target::{self, Order, Selected};

const FORMAT: &str = concat!(
    r#"{{.Label "holo.stack"}}{{"\t"}}{{.Label "com.docker.compose.service"}}{{"\t"}}"#,
    r#"{{.Names}}{{"\t"}}{{.State}}{{"\t"}}{{.Status}}{{"\t"}}"#,
    r#"{{.Label "com.docker.compose.project.working_dir"}}"#,
);

/// Arguments for `holo docker logs`.
#[derive(Debug, Args)]
pub(crate) struct LogsArgs {
    /// Service: `name` or `stack/name`
    service: String,
    /// Target a Compose service of the directory, such as a template's
    /// helper service (default: the service's name)
    #[arg(long = "compose-service", value_name = "NAME")]
    compose_service: Option<String>,
    /// Follow log output
    #[arg(short = 'f', long)]
    follow: bool,
    /// Number of lines to show from the end of the logs (or `all`)
    #[arg(long, value_name = "N")]
    tail: Option<String>,
    /// Show logs since a timestamp or relative duration (e.g. `10m`)
    #[arg(long, value_name = "TIME")]
    since: Option<String>,
    /// Show timestamps on each log line
    #[arg(short = 't', long)]
    timestamps: bool,
}

/// Arguments for `holo docker restart`.
#[derive(Debug, Args)]
pub(crate) struct RestartArgs {
    /// Service: `name` or `stack/name`
    service: String,
    /// Target a Compose service of the directory, such as a template's
    /// helper service (default: the service's name)
    #[arg(long = "compose-service", value_name = "NAME")]
    compose_service: Option<String>,
}

/// Arguments for `holo docker exec`.
#[derive(Debug, Args)]
pub(crate) struct ExecArgs {
    /// Service: `name` or `stack/name`
    service: String,
    /// Target a Compose service of the directory, such as a template's
    /// helper service (default: the service's name)
    #[arg(long = "compose-service", value_name = "NAME")]
    compose_service: Option<String>,
    /// Username or UID (`<name|uid>[:<group|gid>]`)
    #[arg(short = 'u', long, value_name = "USER")]
    user: Option<String>,
    /// Working directory inside the container
    #[arg(short = 'w', long, value_name = "DIR")]
    workdir: Option<String>,
    /// Do not allocate a pseudo-TTY
    #[arg(short = 'T', long = "no-tty")]
    no_tty: bool,
    /// Command and arguments to run in the container
    #[arg(
        required = true,
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "COMMAND"
    )]
    command: Vec<String>,
}

/// One holo-managed container returned by `docker ps -a`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Container {
    stack: String,
    service: String,
    name: String,
    state: String,
    status: String,
    working_dir: Option<PathBuf>,
}

impl Container {
    fn is_running(&self) -> bool {
        self.state == "running"
    }
}

/// A resolved service or helper container target and its matching containers.
struct ResolvedTarget {
    stack_name: String,
    stack_root: PathBuf,
    label: String,
    containers: Vec<Container>,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
struct PsEntry {
    stack: String,
    service: String,
    address: String,
    container: String,
    state: String,
    status: String,
}

/// `holo docker ps [<stack>...]`.
pub(crate) fn ps(config: &Config, selected: &[Selected], json: bool) -> Result<()> {
    let containers = list_managed(config, &[], &Interrupt::noop())?;
    let entries = ps_entries(selected, &containers);
    let mut out = holo_log::stdout();
    if json {
        serde_json::to_writer_pretty(&mut out, &entries)
            .context("failed to write JSON to stdout")?;
        writeln!(out)?;
        return Ok(());
    }
    if entries.is_empty() {
        note!("no containers found");
        return Ok(());
    }
    let rows = ps_rows_from(&entries, selected.len() > 1);
    holo_log::write_rows(&mut out, &rows).context("failed to write to stdout")
}

/// `holo docker logs <service>`.
pub(crate) fn logs(config: &Config, opts: &LogsArgs) -> Result<ExitCode> {
    if let Some(tail) = opts.tail.as_deref() {
        check_tail(tail)?;
    }
    let resolved = resolve_containers(
        config,
        &opts.service,
        opts.compose_service.as_deref(),
        &Interrupt::noop(),
    )?;
    let container = single_container(resolved, "logs")?;
    let args = logs_args(&container.name, opts);
    debug!("running docker logs on {}", container.name);
    run_passthrough(config, &args, "docker logs")
}

/// `holo docker restart <service>`.
pub(crate) fn restart(config: &Config, opts: &RestartArgs) -> Result<()> {
    interrupt::run(|interrupt| {
        let resolved = resolve_containers(
            config,
            &opts.service,
            opts.compose_service.as_deref(),
            interrupt,
        )?;
        if resolved.containers.is_empty() {
            return Err(no_container_error(&resolved.label, &resolved.stack_name));
        }
        step!("restarting {}", resolved.label);
        let mut args = vec!["restart".to_owned()];
        args.extend(
            resolved
                .containers
                .into_iter()
                .map(|container| container.name),
        );
        Cmd::new("docker", args)
            .interrupt(interrupt)
            .envs(&config.preference_exports())
            .run(&resolved.stack_root)?;
        done!("restarted {}", resolved.label);
        Ok(())
    })
}

/// `holo docker exec <service> -- <command...>`.
pub(crate) fn exec(config: &Config, opts: &ExecArgs) -> Result<ExitCode> {
    ensure!(!opts.command.is_empty(), "holo docker exec needs a command");
    let resolved = resolve_containers(
        config,
        &opts.service,
        opts.compose_service.as_deref(),
        &Interrupt::noop(),
    )?;
    let (label, stack_name) = (resolved.label.clone(), resolved.stack_name.clone());
    let container = single_container(resolved, "exec")?;
    if !container.is_running() {
        bail!(
            "container `{}` for `{label}` is not running (state: {}); run `holo docker up \
             {stack_name}` first",
            container.name,
            container.state,
        );
    }
    let tty = exec_tty(
        opts.no_tty,
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
    );
    let args = exec_args(&container.name, opts, tty);
    // Never log `opts.command`: it may hold secrets passed to the container.
    debug!("running docker exec on {}", container.name);
    run_passthrough(config, &args, "docker exec")
}

fn resolve_containers(
    config: &Config,
    service: &str,
    compose_service: Option<&str>,
    interrupt: &Interrupt,
) -> Result<ResolvedTarget> {
    if let Some(name) = compose_service {
        check_compose_name(name)?;
    }
    let address = Address::parse(service)?;
    match address::lookup(config, &address)? {
        Lookup::Found(found) => resolve_found(config, &address, found, compose_service, interrupt),
        Lookup::Missing(err) if compose_service.is_none() && is_compose_name(address.name) => {
            resolve_helper(config, &address, err, interrupt)
        }
        Lookup::Missing(err) => Err(err),
    }
}

fn resolve_found(
    config: &Config,
    address: &Address<'_>,
    found: Found,
    compose_service: Option<&str>,
    interrupt: &Interrupt,
) -> Result<ResolvedTarget> {
    let compose = compose_service.unwrap_or_else(|| found.service.name());
    let label = if compose == found.service.name() {
        found.id()
    } else {
        format!("{} ({compose})", found.id())
    };
    let stack_label = found.stack.name()?;
    let containers = if address.stack.is_none() && compose_service.is_none() {
        containers_without_collision(config, address, &found, compose, interrupt)?
    } else {
        service_containers(config, found.stack.root(), &stack_label, compose, interrupt)?
    };
    Ok(ResolvedTarget {
        stack_name: found.stack_name,
        stack_root: found.stack.root().to_owned(),
        label,
        containers,
    })
}

/// Lists containers for `found` and refuses an unqualified name when another
/// registered stack also runs a helper container with the same Compose service
/// name.
fn containers_without_collision(
    config: &Config,
    address: &Address<'_>,
    found: &Found,
    compose: &str,
    interrupt: &Interrupt,
) -> Result<Vec<Container>> {
    let stacks = target::select(config, &[], Order::InfraFirst)?;
    let filter = [format!("com.docker.compose.service={compose}")];
    let containers = list_managed(config, &filter, interrupt)?;
    let matches = matching_stacks(&stacks, compose, &containers);
    if matches
        .iter()
        .any(|target| target.stack_name != found.stack_name)
    {
        let ordered: Vec<String> = stacks
            .iter()
            .filter(|stack| {
                stack.name == found.stack_name
                    || matches.iter().any(|target| target.stack_name == stack.name)
            })
            .map(|stack| format!("{}/{compose}", stack.name))
            .collect();
        bail!(
            "`{}` is ambiguous: use one of {}",
            address.text,
            ordered.join(", ")
        );
    }
    Ok(matches
        .into_iter()
        .find(|target| target.stack_name == found.stack_name)
        .map_or_default(|target| target.containers))
}

/// Falls back to matching a live managed helper container (such as
/// `dockflare-cloudflared`, printed by `holo docker ps`) when no service
/// directory has that name.
fn resolve_helper(
    config: &Config,
    address: &Address<'_>,
    not_found: anyhow::Error,
    interrupt: &Interrupt,
) -> Result<ResolvedTarget> {
    let stacks = match address.stack {
        Some(name) => target::select(config, &[name.to_owned()], Order::InfraFirst)?,
        None => target::select(config, &[], Order::InfraFirst)?,
    };
    let filter = [format!("com.docker.compose.service={}", address.name)];
    let containers = list_managed(config, &filter, interrupt)?;
    let mut matches = matching_stacks(&stacks, address.name, &containers);
    match matches.len() {
        0 => Err(not_found),
        1 => Ok(matches.remove(0)),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|target| target.label.as_str()).collect();
            bail!(
                "`{}` is ambiguous: use one of {}",
                address.text,
                ids.join(", ")
            );
        }
    }
}

fn matching_stacks(
    stacks: &[Selected],
    compose: &str,
    containers: &[Container],
) -> Vec<ResolvedTarget> {
    let mut matched = Vec::new();
    for stack in stacks {
        let mut list: Vec<Container> = containers
            .iter()
            .filter(|container| {
                container.service == compose && matches_stack(container, stack.path())
            })
            .cloned()
            .collect();
        if list.is_empty() {
            continue;
        }
        list.sort_by(|left, right| left.name.cmp(&right.name));
        let root = if stack.path().is_dir() {
            stack.path().to_owned()
        } else {
            PathBuf::from(".")
        };
        matched.push(ResolvedTarget {
            label: format!("{}/{compose}", stack.name),
            stack_name: stack.name.clone(),
            stack_root: root,
            containers: list,
        });
    }
    matched
}

fn service_containers(
    config: &Config,
    stack_root: &Path,
    stack_label: &str,
    compose: &str,
    interrupt: &Interrupt,
) -> Result<Vec<Container>> {
    let filters = [
        format!("{STACK}={stack_label}"),
        format!("com.docker.compose.service={compose}"),
    ];
    let mut containers: Vec<Container> = list_managed(config, &filters, interrupt)?
        .into_iter()
        .filter(|container| {
            container.stack == stack_label
                && container.service == compose
                && !is_other_folder(container.working_dir.as_deref(), stack_root)
        })
        .collect();
    containers.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(containers)
}

fn matches_stack(container: &Container, stack_path: &Path) -> bool {
    let Some(dir) = stack_path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    container.stack == dir && !is_other_folder(container.working_dir.as_deref(), stack_path)
}

/// Whether `working_dir` names another existing (or unreadable) folder outside
/// `stack_path`. Mirrors `project::another_folder`: an absent label or a
/// vanished folder (for example after moving a stack) does not exclude the
/// container.
fn is_other_folder(working_dir: Option<&Path>, stack_path: &Path) -> bool {
    let Some(working_dir) = working_dir else {
        return false;
    };
    match (stack_path.canonicalize(), working_dir.canonicalize()) {
        (Ok(own), Ok(folder)) => !folder.starts_with(&own),
        (_, Err(err)) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            false
        }
        (Ok(_), Err(_)) => true,
        (Err(_), Ok(folder)) => folder != stack_path,
        (Err(_), Err(_)) => false,
    }
}

fn single_container(mut resolved: ResolvedTarget, subcommand: &str) -> Result<Container> {
    match resolved.containers.len() {
        0 => Err(no_container_error(&resolved.label, &resolved.stack_name)),
        1 => Ok(resolved.containers.remove(0)),
        _ => {
            let names: Vec<&str> = resolved
                .containers
                .iter()
                .map(|c| c.name.as_str())
                .collect();
            bail!(
                "more than one container found for `{}` ({}); run `docker {subcommand}` with a \
                 container name directly",
                resolved.label,
                names.join(", ")
            );
        }
    }
}

fn no_container_error(label: &str, stack_name: &str) -> anyhow::Error {
    anyhow::anyhow!("no container found for `{label}`; run `holo docker up {stack_name}` first")
}

fn list_managed(
    config: &Config,
    extra_filters: &[String],
    interrupt: &Interrupt,
) -> Result<Vec<Container>> {
    let mut args = vec![
        "ps".to_owned(),
        "-a".to_owned(),
        "--filter".to_owned(),
        format!("label={MANAGED}=true"),
    ];
    for label in extra_filters {
        args.push("--filter".to_owned());
        args.push(format!("label={label}"));
    }
    args.push("--format".to_owned());
    args.push(FORMAT.to_owned());
    let out = Cmd::new("docker", args)
        .interrupt(interrupt)
        .envs(&config.preference_exports())
        .output(Path::new("."))?;
    Ok(parse(&out))
}

fn parse(output: &str) -> Vec<Container> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let [
                Some(stack),
                Some(service),
                Some(name),
                Some(state),
                Some(status),
                Some(working_dir),
                None,
            ] = std::array::from_fn(|_| fields.next())
            else {
                return None;
            };
            if stack.is_empty() || service.is_empty() || name.is_empty() {
                return None;
            }
            Some(Container {
                stack: stack.to_owned(),
                service: service.to_owned(),
                name: name.to_owned(),
                state: state.to_owned(),
                status: status.to_owned(),
                working_dir: (!working_dir.is_empty()).then(|| PathBuf::from(working_dir)),
            })
        })
        .collect()
}

fn ps_entries(selected: &[Selected], containers: &[Container]) -> Vec<PsEntry> {
    let mut entries = Vec::new();
    for stack in selected {
        let mut list: Vec<&Container> = containers
            .iter()
            .filter(|container| matches_stack(container, stack.path()))
            .collect();
        if list.is_empty() {
            continue;
        }
        list.sort_by(|left, right| (&left.service, &left.name).cmp(&(&right.service, &right.name)));
        for container in list {
            entries.push(PsEntry {
                stack: stack.name.clone(),
                service: container.service.clone(),
                address: format!("{}/{}", stack.name, container.service),
                container: container.name.clone(),
                state: container.state.clone(),
                status: container.status.clone(),
            });
        }
    }
    entries
}

fn ps_rows_from(entries: &[PsEntry], several: bool) -> Vec<Vec<String>> {
    entries
        .iter()
        .map(|entry| {
            let label = if several {
                entry.address.clone()
            } else {
                entry.service.clone()
            };
            vec![
                label,
                entry.container.clone(),
                entry.state.clone(),
                entry.status.clone(),
            ]
        })
        .collect()
}

#[cfg(test)]
fn ps_rows(selected: &[Selected], containers: &[Container]) -> Vec<Vec<String>> {
    ps_rows_from(&ps_entries(selected, containers), selected.len() > 1)
}

fn check_tail(tail: &str) -> Result<()> {
    ensure!(
        tail == "all" || (!tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())),
        "--tail must be `all` or a non-negative number"
    );
    Ok(())
}

fn logs_args(container: &str, opts: &LogsArgs) -> Vec<String> {
    let mut args = vec!["logs".to_owned()];
    if opts.follow {
        args.push("-f".to_owned());
    }
    if opts.timestamps {
        args.push("-t".to_owned());
    }
    if let Some(tail) = opts.tail.as_deref() {
        args.push(format!("--tail={tail}"));
    }
    if let Some(since) = opts.since.as_deref() {
        args.push(format!("--since={since}"));
    }
    args.push(container.to_owned());
    args
}

fn exec_tty(no_tty: bool, stdin_tty: bool, stdout_tty: bool) -> bool {
    !no_tty && stdin_tty && stdout_tty
}

fn exec_args(container: &str, opts: &ExecArgs, tty: bool) -> Vec<String> {
    let mut args = vec!["exec".to_owned(), "-i".to_owned()];
    if tty {
        args.push("-t".to_owned());
    }
    if let Some(user) = opts.user.as_deref() {
        args.push(format!("--user={user}"));
    }
    if let Some(workdir) = opts.workdir.as_deref() {
        args.push(format!("--workdir={workdir}"));
    }
    args.push(container.to_owned());
    args.extend(opts.command.iter().cloned());
    args
}

fn run_passthrough(config: &Config, args: &[String], label: &str) -> Result<ExitCode> {
    let status = {
        let _signals = ConditionalDefaults::for_foreground_child()?;
        Command::new("docker")
            .args(args)
            .envs(config.preference_exports())
            .status()
    };
    match status {
        Ok(status) => {
            debug!("`{label}` exited with {status}");
            Ok(exit_code(status))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => bail!("`docker` not found on PATH"),
        Err(err) => Err(err).with_context(|| format!("failed to run `{label}`")),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::target::{self, Order};

    #[test]
    fn format_has_six_fields() {
        assert_eq!(FORMAT.matches(r#"{{"\t"}}"#).count(), 5);
    }

    #[test]
    fn parses_valid_lines_and_skips_malformed_ones() {
        let parsed = parse(concat!(
            "apps\tweb\tweb\trunning\tUp 2 hours (healthy)\t/srv/apps\n",
            "apps\tdb\tdb\trunning\tUp 1 hour\t\n",
            "apps\t\tweb\trunning\tUp\t\n",
            "apps\tweb\t\trunning\tUp\t\n",
            "apps\tweb\tweb\trunning\tUp\n",
            "apps\tweb\tweb\trunning\tUp\t/srv/apps\textra\n",
        ));
        assert_eq!(
            parsed,
            vec![
                Container {
                    stack: "apps".into(),
                    service: "web".into(),
                    name: "web".into(),
                    state: "running".into(),
                    status: "Up 2 hours (healthy)".into(),
                    working_dir: Some(PathBuf::from("/srv/apps")),
                },
                Container {
                    stack: "apps".into(),
                    service: "db".into(),
                    name: "db".into(),
                    state: "running".into(),
                    status: "Up 1 hour".into(),
                    working_dir: None,
                },
            ]
        );
    }

    #[test]
    fn ps_rows_follow_selected_stack_order_and_sort_within_stack() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config
            .add_stack("infra", &tmp.path().join("infra"))
            .unwrap();
        config
            .add_stack("apps", &tmp.path().join("my-apps"))
            .unwrap();
        let containers = parse(concat!(
            "my-apps\tweb\tweb\trunning\tUp 1 hour\t\n",
            "my-apps\tdb\tdb\trunning\tUp 2 hours\t\n",
            "infra\tcaddy\tcaddy\trunning\tUp 3 hours (healthy)\t\n",
            "other\tx\tx\trunning\tUp\t\n",
        ));

        let all = target::select(&config, &[], Order::InfraFirst).unwrap();
        assert_eq!(
            ps_rows(&all, &containers),
            vec![
                vec!["infra/caddy", "caddy", "running", "Up 3 hours (healthy)"],
                vec!["apps/db", "db", "running", "Up 2 hours"],
                vec!["apps/web", "web", "running", "Up 1 hour"],
            ]
        );

        let one = target::select(&config, &["apps".into()], Order::InfraFirst).unwrap();
        assert_eq!(
            ps_rows(&one, &containers),
            vec![
                vec!["db", "db", "running", "Up 2 hours"],
                vec!["web", "web", "running", "Up 1 hour"],
            ]
        );
    }

    #[test]
    fn ps_excludes_existing_foreign_working_dir_and_keeps_moved_stack() {
        let tmp = TempDir::new().unwrap();
        let current = tmp.path().join("srv/apps");
        let foreign = tmp.path().join("other/apps");
        let moved = tmp.path().join("gone/apps");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();

        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config.add_stack("apps", &current).unwrap();
        let selected = target::select(&config, &["apps".into()], Order::InfraFirst).unwrap();

        let output = format!(
            "apps\tweb\tcurrent-web\trunning\tUp\t{}\n\
             apps\tweb\tforeign-web\trunning\tUp\t{}\n\
             apps\tdb\tmoved-db\trunning\tUp\t{}\n",
            current.display(),
            foreign.display(),
            moved.display(),
        );
        let containers = parse(&output);
        assert_eq!(
            ps_rows(&selected, &containers),
            vec![
                vec!["db", "moved-db", "running", "Up"],
                vec!["web", "current-web", "running", "Up"],
            ]
        );
    }

    #[test]
    fn validates_tail_argument() {
        for ok in ["all", "0", "50", "1000"] {
            assert!(check_tail(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-1", "ten", "10m", "ALL"] {
            assert!(check_tail(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn builds_logs_args_with_flag_value_equals() {
        let opts = LogsArgs {
            service: "web".into(),
            compose_service: None,
            follow: true,
            tail: Some("100".into()),
            since: Some("10m".into()),
            timestamps: true,
        };
        assert_eq!(
            logs_args("web", &opts),
            ["logs", "-f", "-t", "--tail=100", "--since=10m", "web"]
        );
    }

    #[test]
    fn builds_exec_args_for_tty_and_non_tty() {
        let opts = ExecArgs {
            service: "web".into(),
            compose_service: None,
            user: Some("root".into()),
            workdir: Some("/app".into()),
            no_tty: false,
            command: vec!["sh".into(), "-c".into(), "echo hi".into()],
        };
        assert_eq!(
            exec_args("web", &opts, true),
            [
                "exec",
                "-i",
                "-t",
                "--user=root",
                "--workdir=/app",
                "web",
                "sh",
                "-c",
                "echo hi"
            ]
        );
        assert_eq!(
            exec_args("web", &opts, false),
            [
                "exec",
                "-i",
                "--user=root",
                "--workdir=/app",
                "web",
                "sh",
                "-c",
                "echo hi"
            ]
        );
    }

    #[test]
    fn exec_tty_requires_both_streams_to_be_terminals_unless_disabled() {
        assert!(exec_tty(false, true, true));
        assert!(!exec_tty(true, true, true));
        assert!(!exec_tty(false, false, true));
        assert!(!exec_tty(false, true, false));
    }

    #[test]
    fn is_other_folder_handles_non_not_found_and_missing_stack_root() {
        let tmp = TempDir::new().unwrap();
        let existing = tmp.path().join("apps");
        std::fs::create_dir(&existing).unwrap();
        let too_long = tmp.path().join("x".repeat(256));
        assert!(is_other_folder(Some(&too_long), &existing));

        let missing = tmp.path().join("gone");
        assert!(is_other_folder(Some(&existing), &missing));
    }

    #[test]
    fn resolve_containers_checks_helper_fallback_and_stack_collisions() {
        use std::os::unix::fs::PermissionsExt as _;

        const BIN_ENV: &str = "HOLO_TEST_OPS_RESOLVE_BIN";
        const TEST: &str =
            "ops::tests::resolve_containers_checks_helper_fallback_and_stack_collisions";
        let Some(bin_dir) = std::env::var_os(BIN_ENV) else {
            let tmp = TempDir::new().unwrap();
            let bin = tmp.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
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
                "ops probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let tmp = TempDir::new().unwrap();
        let infra = tmp.path().join("infra");
        let apps = tmp.path().join("apps");
        let media = tmp.path().join("media");
        for dir in [&infra, &apps, &media] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(".holo-stack"), "").unwrap();
        }
        std::fs::create_dir_all(apps.join("web")).unwrap();
        std::fs::write(apps.join("web/compose.yml"), "services: {}\n").unwrap();

        let bin = PathBuf::from(bin_dir);
        std::fs::write(
            bin.join("ps.out"),
            format!(
                "apps\tweb\tapps-web\trunning\tUp\t{apps}\n\
                 apps\tworker\tapps-worker\trunning\tUp\t{apps}\n\
                 apps\tbad$name\tapps-bad\trunning\tUp\t{apps}\n\
                 media\tweb\tmedia-web\trunning\tUp\t{media}\n",
                apps = apps.display(),
                media = media.display()
            ),
        )
        .unwrap();
        let docker = bin.join("docker");
        std::fs::write(
            &docker,
            "#!/bin/sh\nexec cat \"$HOLO_TEST_OPS_RESOLVE_BIN/ps.out\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config.add_stack("infra", &infra).unwrap();
        config.add_stack("apps", &apps).unwrap();
        config.add_stack("media", &media).unwrap();
        let noop = Interrupt::noop();

        // Non-compose name or explicit --compose-service skips helper fallback even when matching
        // containers exist in `docker ps`.
        assert!(resolve_containers(&config, "bad$name", None, &noop).is_err());
        let explicit = resolve_containers(&config, "worker", Some("web"), &noop)
            .err()
            .unwrap();
        assert!(explicit.to_string().contains("no service"), "{explicit:#}");

        // Qualified address skips cross-stack collision check.
        let qualified = resolve_containers(&config, "apps/web", None, &noop).unwrap();
        assert_eq!(qualified.containers.len(), 1);
        assert_eq!(qualified.containers[0].name, "apps-web");

        // Unqualified address lists only the owning and colliding stacks, not `infra`.
        let ambiguous = resolve_containers(&config, "web", None, &noop)
            .err()
            .unwrap()
            .to_string();
        assert_eq!(
            ambiguous,
            "`web` is ambiguous: use one of apps/web, media/web"
        );
    }

    #[test]
    fn run_passthrough_distinguishes_missing_docker_from_exec_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        const MODE_ENV: &str = "HOLO_TEST_OPS_PASSTHROUGH";
        const TEST: &str =
            "ops::tests::run_passthrough_distinguishes_missing_docker_from_exec_errors";
        match std::env::var(MODE_ENV).as_deref() {
            Ok("missing") => {
                let tmp = TempDir::new().unwrap();
                let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
                let err = run_passthrough(&config, &[], "docker exec")
                    .unwrap_err()
                    .to_string();
                assert!(err.contains("not found on PATH"), "{err}");
            }
            Ok("eacces") => {
                let tmp = TempDir::new().unwrap();
                let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
                let bin = PathBuf::from(std::env::var_os("PATH").unwrap());
                let docker = bin.join("docker");
                std::fs::write(&docker, "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o644)).unwrap();
                let err = run_passthrough(&config, &[], "docker exec")
                    .unwrap_err()
                    .to_string();
                assert!(
                    err.contains("failed to run") && !err.contains("not found on PATH"),
                    "{err}"
                );
            }
            _ => {
                for mode in ["missing", "eacces"] {
                    let tmp = TempDir::new().unwrap();
                    let output = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", TEST, "--test-threads=1"])
                        .env(MODE_ENV, mode)
                        .env("PATH", tmp.path())
                        .output()
                        .unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains("1 passed"),
                        "passthrough probe {mode} failed: {stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
        }
    }
}
