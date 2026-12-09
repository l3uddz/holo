//! Service container operations: `holo docker ps`, `logs`, `restart`, and `exec`.
//!
//! These commands inspect or act on existing holo-managed containers directly
//! through `docker`, without regenerating Compose files or taking a stack lock.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, IsTerminal as _};
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus};

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use holo_config::Config;
use holo_log::{done, note, step};
use tracing::debug;

use crate::address::{self, Address, Found};
use crate::exec::Cmd;
use crate::interrupt::{self, Interrupt};
use crate::labels::{MANAGED, STACK};
use crate::stack::check_compose_name;
use crate::target::Selected;

const FORMAT: &str = concat!(
    r#"{{.Label "holo.stack"}}{{"\t"}}{{.Label "com.docker.compose.service"}}{{"\t"}}"#,
    r#"{{.Names}}{{"\t"}}{{.State}}{{"\t"}}{{.Status}}"#,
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
}

impl Container {
    fn is_running(&self) -> bool {
        self.state == "running"
    }
}

/// A resolved service target and the Compose service name within it.
struct Target {
    found: Found,
    compose: String,
}

impl Target {
    fn label(&self) -> String {
        if self.compose == self.found.service.name() {
            self.found.id()
        } else {
            format!("{} ({})", self.found.id(), self.compose)
        }
    }
}

/// `holo docker ps [<stack>...]`.
pub(crate) fn ps(config: &Config, selected: &[Selected]) -> Result<()> {
    let containers = list_managed(config, &[], &Interrupt::noop())?;
    let rows = ps_rows(selected, &containers);
    if rows.is_empty() {
        note!("no containers found");
        return Ok(());
    }
    let mut out = io::stdout().lock();
    holo_log::write_rows(&mut out, &rows).context("failed to write to stdout")
}

/// `holo docker logs <service>`.
pub(crate) fn logs(config: &Config, opts: &LogsArgs) -> Result<ExitCode> {
    if let Some(tail) = opts.tail.as_deref() {
        check_tail(tail)?;
    }
    let target = resolve_target(config, &opts.service, opts.compose_service.as_deref())?;
    let containers = service_containers(config, &target, &Interrupt::noop())?;
    let container = single_container(&target, containers, "logs")?;
    let args = logs_args(&container.name, opts);
    debug!("running docker logs on {}", container.name);
    run_passthrough(config, &args, "docker logs")
}

/// `holo docker restart <service>`.
pub(crate) fn restart(config: &Config, opts: &RestartArgs) -> Result<()> {
    let target = resolve_target(config, &opts.service, opts.compose_service.as_deref())?;
    interrupt::run(|interrupt| {
        let containers = service_containers(config, &target, interrupt)?;
        if containers.is_empty() {
            return Err(no_container_error(&target));
        }
        let label = target.label();
        step!("restarting {label}");
        let mut args = vec!["restart".to_owned()];
        args.extend(containers.into_iter().map(|container| container.name));
        Cmd::new("docker", args)
            .interrupt(interrupt)
            .envs(&config.exports())
            .run(target.found.stack.root())?;
        done!("restarted {label}");
        Ok(())
    })
}

/// `holo docker exec <service> -- <command...>`.
pub(crate) fn exec(config: &Config, opts: &ExecArgs) -> Result<ExitCode> {
    ensure!(!opts.command.is_empty(), "holo docker exec needs a command");
    let target = resolve_target(config, &opts.service, opts.compose_service.as_deref())?;
    let containers = service_containers(config, &target, &Interrupt::noop())?;
    let container = single_container(&target, containers, "exec")?;
    if !container.is_running() {
        bail!(
            "container `{}` for `{}` is not running (state: {}); run `holo docker up {}` first",
            container.name,
            target.label(),
            container.state,
            target.found.stack_name
        );
    }
    let tty = !opts.no_tty && io::stdin().is_terminal() && io::stdout().is_terminal();
    let args = exec_args(&container.name, opts, tty);
    // Never log `opts.command`: it may hold secrets passed to the container.
    debug!("running docker exec on {}", container.name);
    run_passthrough(config, &args, "docker exec")
}

fn resolve_target(config: &Config, service: &str, compose_service: Option<&str>) -> Result<Target> {
    if let Some(name) = compose_service {
        check_compose_name(name)?;
    }
    let found = address::find(config, &Address::parse(service)?)?;
    let compose = compose_service
        .unwrap_or_else(|| found.service.name())
        .to_owned();
    Ok(Target { found, compose })
}

fn service_containers(
    config: &Config,
    target: &Target,
    interrupt: &Interrupt,
) -> Result<Vec<Container>> {
    let stack_label = target.found.stack.name()?;
    let filters = [
        format!("{STACK}={stack_label}"),
        format!("com.docker.compose.service={}", target.compose),
    ];
    let mut containers: Vec<Container> = list_managed(config, &filters, interrupt)?
        .into_iter()
        .filter(|container| container.stack == stack_label && container.service == target.compose)
        .collect();
    containers.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(containers)
}

fn single_container(
    target: &Target,
    mut containers: Vec<Container>,
    subcommand: &str,
) -> Result<Container> {
    match containers.len() {
        0 => Err(no_container_error(target)),
        1 => Ok(containers.remove(0)),
        _ => {
            let names: Vec<&str> = containers.iter().map(|c| c.name.as_str()).collect();
            bail!(
                "more than one container found for `{}` ({}); run `docker {subcommand}` with a \
                 container name directly",
                target.label(),
                names.join(", ")
            );
        }
    }
}

fn no_container_error(target: &Target) -> anyhow::Error {
    anyhow::anyhow!(
        "no container found for `{}`; run `holo docker up {}` first",
        target.label(),
        target.found.stack_name
    )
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
        .envs(&config.exports())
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
            })
        })
        .collect()
}

fn ps_rows(selected: &[Selected], containers: &[Container]) -> Vec<Vec<String>> {
    let mut by_stack: BTreeMap<&str, Vec<&Container>> = BTreeMap::new();
    for container in containers {
        by_stack
            .entry(container.stack.as_str())
            .or_default()
            .push(container);
    }
    let several = selected.len() > 1;
    let mut rows = Vec::new();
    for stack in selected {
        let Some(dir) = stack.path().file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(mut list) = by_stack.remove(dir) else {
            continue;
        };
        list.sort_by(|left, right| (&left.service, &left.name).cmp(&(&right.service, &right.name)));
        for container in list {
            let address = if several {
                format!("{}/{}", stack.name, container.service)
            } else {
                container.service.clone()
            };
            rows.push(vec![
                address,
                container.name.clone(),
                container.state.clone(),
                container.status.clone(),
            ]);
        }
    }
    rows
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
    let status = Command::new("docker")
        .args(args)
        .envs(config.exports())
        .status();
    match status {
        Ok(status) => {
            debug!("`{label}` exited with {status}");
            Ok(exit_code(status))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => bail!("`docker` not found on PATH"),
        Err(err) => Err(err).with_context(|| format!("failed to run `{label}`")),
    }
}

fn exit_code(status: ExitStatus) -> ExitCode {
    let code = status
        .code()
        .or_else(|| status.signal().map(|sig| 128 + sig));
    code.and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::target::{self, Order};

    #[test]
    fn format_has_five_fields() {
        assert_eq!(FORMAT.matches(r#"{{"\t"}}"#).count(), 4);
    }

    #[test]
    fn parses_valid_lines_and_skips_malformed_ones() {
        let parsed = parse(concat!(
            "apps\tweb\tweb\trunning\tUp 2 hours (healthy)\n",
            "apps\t\tweb\trunning\tUp\n",
            "apps\tweb\t\trunning\tUp\n",
            "apps\tweb\tweb\trunning\n",
            "apps\tweb\tweb\trunning\tUp\textra\n",
        ));
        assert_eq!(
            parsed,
            vec![Container {
                stack: "apps".into(),
                service: "web".into(),
                name: "web".into(),
                state: "running".into(),
                status: "Up 2 hours (healthy)".into(),
            }]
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
            "my-apps\tweb\tweb\trunning\tUp 1 hour\n",
            "my-apps\tdb\tdb\trunning\tUp 2 hours\n",
            "infra\tcaddy\tcaddy\trunning\tUp 3 hours (healthy)\n",
            "other\tx\tx\trunning\tUp\n",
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
}
