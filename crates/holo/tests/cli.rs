//! End-to-end tests of the `holo` binary. `docker` and plugins are replaced by
//! shell scripts on `PATH`, so no Docker daemon is needed.
#![cfg(unix)]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use common::{Sandbox, path_with};
use predicates::prelude::*;

/// The listing of the networks holo made, which ends every `up` and `down`.
macro_rules! sweep {
    () => {
        "network ls --filter label=holo.managed=true --format {{.Name}}\t{{.Label \"holo.stack\"}}\t{{.Label \"holo.ingress.network\"}}\t{{.Label \"holo.link\"}}\n"
    };
}

/// Fake `docker`: logs its arguments and `HOLO_*` environment, records
/// `login` stdin, remembers created networks, prints a layer's progress
/// and `Pulled` on `pull`,
/// lists no containers of the project, and answers
/// `compose config --format json` with the project `stack`, a resolved
/// secret, a diagnostic quoting it, and one bind mount inside and one
/// outside the data directory, whose convention warning a label turns off. Its service's image is the test's `image`,
/// or `ghcr.io/owner/app:v1`. The project's folder listing prints the
/// test's `project-containers`, or fails when `project-ps-fails` exists.
/// For service listing, it records the directory and uses `service-list` if
/// present. With `terminate-inspect`, `terminate-listing`, `terminate-pull`
/// or `terminate-up`, it
/// sends SIGTERM to holo during that step. With `usage-after-signal`, `pull`
/// sends SIGTERM to holo, waits for holo to forward it, then prints a
/// Compose line and the Docker CLI's usage text. With `flood-pull`, `pull`
/// writes 200,000 bytes, records each SIGTERM and never ends. It answers
/// the listing of managed networks with `managed-networks`, fails it when
/// `managed-ls-fails` exists, answers `ps -a --format {{.Networks}}` with
/// `container-networks`, and fails `network rm` when `network-rm-fails`
/// exists.
const FAKE_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
env_snapshot=$(env | grep -E '^(HOLO_|TUNNEL_TOKEN=|GHCR_TOKEN=)' | grep -v '^HOLO_TEST_DIR=' | sort)
case "$*" in
  compose*--no-interpolate*)
    printf '=== %s ===\n%s\n' "$*" "$env_snapshot" >> "$HOLO_TEST_DIR/non-interpolating.env" ;;
  compose*)
    printf '%s\n' "$env_snapshot" > "$HOLO_TEST_DIR/docker.env" ;;
  *)
    printf '=== %s ===\n%s\n' "$*" "$env_snapshot" >> "$HOLO_TEST_DIR/non-interpolating.env" ;;
esac
case "$*" in
  "context inspect"*)
    [ -e "$HOLO_TEST_DIR/terminate-inspect" ] && { kill -s TERM "$PPID"; exit 1; }
    [ -e "$HOLO_TEST_DIR/inspect-fails" ] && exit 1; cat "$HOLO_TEST_DIR/endpoint" 2>/dev/null || true ;;
  login*) cat > "$HOLO_TEST_DIR/login.stdin" ;;
  "network ls --filter label=holo.managed=true "*)
    [ -e "$HOLO_TEST_DIR/managed-ls-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/managed-networks" 2>/dev/null; true ;;
  "network ls"*) cat "$HOLO_TEST_DIR/networks" 2>/dev/null; echo bridge ;;
  "network create"*)
    for name; do :; done
    echo "$name" >> "$HOLO_TEST_DIR/networks"
    if [ -e "$HOLO_TEST_DIR/network-create-race" ]; then
      echo "Error response from daemon: network with name $name already exists" >&2
      exit 1
    fi ;;
  "network rm "*) [ -e "$HOLO_TEST_DIR/network-rm-fails" ] && exit 1; true ;;
  "ps -a --format {{.Networks}}") cat "$HOLO_TEST_DIR/container-networks" 2>/dev/null; true ;;
  "ps -a -q --no-trunc"*) true ;;
  "ps -a --no-trunc"*)
    [ -e "$HOLO_TEST_DIR/project-ps-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/project-containers" 2>/dev/null; true ;;
  *" pull")
    [ -e "$HOLO_TEST_DIR/hangup-pull" ] && kill -s HUP "$PPID"
    [ -e "$HOLO_TEST_DIR/terminate-pull" ] && { kill -s TERM "$PPID"; exit 1; }
    if [ -e "$HOLO_TEST_DIR/flood-pull" ]; then
      trap 'printf "TERM\n" >> "$HOLO_TEST_DIR/docker-signals"' TERM
      printf '%s\n' "$$" > "$HOLO_TEST_DIR/docker-pid"
      head -c 200000 /dev/zero | tr '\0' 'x'
      while :; do sleep 0.02; done
    fi
    if [ -e "$HOLO_TEST_DIR/usage-after-signal" ]; then
      trap 'got=1' TERM
      kill -s TERM "$PPID"
      while [ -z "$got" ]; do sleep 0.02; done
      printf "Image busybox:1.36 Interrupted\nunknown shorthand flag: 'f' in -f\n\nUsage:  docker [OPTIONS] COMMAND [ARG...]\n\nRun 'docker --help' for more information\n"
      exit 125
    fi
    printf ' 7eaa652d74a4 Downloading 1.081MB\nPulled\n' ;;
  *" up -d --remove-orphans")
    [ -e "$HOLO_TEST_DIR/terminate-up" ] && { kill -s TERM "$PPID"; exit 1; }
    true ;;
  *" down --remove-orphans")
    [ -e "$HOLO_TEST_DIR/down-fails" ] && exit 1
    true ;;
  *"config --services"*)
    pwd > "$HOLO_TEST_DIR/listing-directory"
    if [ -e "$HOLO_TEST_DIR/slow-listing" ]; then
      trap 'printf "INT\n" >> "$HOLO_TEST_DIR/docker-signals"' INT
      trap 'printf "TERM\n" >> "$HOLO_TEST_DIR/docker-signals"' TERM
      trap 'printf "HUP\n" >> "$HOLO_TEST_DIR/docker-signals"' HUP
      printf '%s\n' "$$" > "$HOLO_TEST_DIR/docker-pid"
      printf 'listing ready\n' > "$HOLO_TEST_DIR/listing-ready"
      while [ ! -e "$HOLO_TEST_DIR/release-listing" ]; do sleep 0.02; done
      exit 1
    fi
    if [ -e "$HOLO_TEST_DIR/terminate-listing" ]; then
      kill -s TERM "$PPID"
      exit 1
    fi
    if [ -e "$HOLO_TEST_DIR/service-list" ]; then
      cat "$HOLO_TEST_DIR/service-list"
    else
      printf 'cloudflared\nredis\n'
    fi ;;
  *"config --quiet")
    if [ -e "$HOLO_TEST_DIR/bad-env" ]; then
      printf 'failed to read %s/.env: line 2: unterminated quoted value "env-s3cret\n' "$PWD" >&2
      printf 'second-line-s3cret\n' >&2
      exit 1
    fi ;;
  *"config --format json"*)
    image=$(cat "$HOLO_TEST_DIR/image" 2>/dev/null || echo ghcr.io/owner/app:v1)
    printf '{"name":"stack","services":{"a":{"image":"%s","user":"1000:1000","labels":{"holo.check.mounts":"false"},"environment":{"TOKEN":"json-s3cret"},"volumes":[{"type":"bind","source":"%s/a"},{"type":"bind","source":"%s/outside"}]}}}' "$image" "$HOLO_DATA_DIR" "$HOLO_TEST_DIR"
    echo "diagnostic json-s3cret" >&2 ;;
esac
"#;

/// Fake `docker` whose `pull` and service listing fail; it prints no config,
/// so labels and host checks are skipped.
const FAILING_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in
  *pull*) exit 7 ;;
  *"config --services"*) exit 1 ;;
esac
"#;

/// Fake `docker` like [`FAKE_DOCKER`], but `compose config --format json`
/// prints the test's `resolved.json`, so tests choose the services' labels,
/// and `--no-interpolate` prints its `raw.json`.
/// If the command includes the labels file, it uses
/// `resolved-with-labels.json` when that fixture exists. With
/// `terminate-route-inspection`, it sends SIGTERM before returning that JSON.
/// `ps` prints the test's `controllers`, or fails when `ps-fails` exists;
/// it lists no containers of the project for the image step, and the
/// folder listing as [`FAKE_DOCKER`] does. `--no-env-resolution` prints
/// `unresolved.json`, or fails without it. `up -d` replaces
/// `attach-controllers` with `attach-after-up` when that exists, as a
/// recreated controller would, and then fails when `up-fails` exists.
const INGRESS_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in
  *"config --no-env-resolution --format json"*) cat "$HOLO_TEST_DIR/unresolved.json" || exit 1 ;;
  "context inspect"*) [ -e "$HOLO_TEST_DIR/inspect-fails" ] && exit 1; cat "$HOLO_TEST_DIR/endpoint" 2>/dev/null || true ;;
  "ps -a -q --no-trunc"*) true ;;
  "ps -a --no-trunc"*)
    [ -e "$HOLO_TEST_DIR/project-ps-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/project-containers" 2>/dev/null; true ;;
  "ps -a --filter label=holo.ingress.controller="*)
    [ -e "$HOLO_TEST_DIR/ps-fails" ] && exit 1
    if [ -e "$HOLO_TEST_DIR/attach-controllers" ]; then
      cat "$HOLO_TEST_DIR/attach-controllers"
    else
      cat "$HOLO_TEST_DIR/controllers" 2>/dev/null || true
    fi ;;
  ps*) [ -e "$HOLO_TEST_DIR/ps-fails" ] && exit 1; cat "$HOLO_TEST_DIR/controllers" 2>/dev/null || true ;;
  "network ls --filter"*"=tunnel"*)
    [ -e "$HOLO_TEST_DIR/network-ls-fails" ] && exit 1
    [ -e "$HOLO_TEST_DIR/controller-ls-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/tunnel-networks" 2>/dev/null || true ;;
  "network ls --filter"*"=direct"*)
    [ -e "$HOLO_TEST_DIR/network-ls-fails" ] && exit 1
    [ -e "$HOLO_TEST_DIR/controller-ls-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/direct-networks" 2>/dev/null || true ;;
  "network ls"*)
    [ -e "$HOLO_TEST_DIR/network-ls-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/networks" 2>/dev/null; echo bridge ;;
  "network create"*)
    for name; do :; done
    echo "$name" >> "$HOLO_TEST_DIR/networks"
    if [ -e "$HOLO_TEST_DIR/network-create-race" ]; then
      echo "Error response from daemon: network with name $name already exists" >&2
      exit 1
    fi ;;
  "network connect"*) [ -e "$HOLO_TEST_DIR/connect-fails" ] && exit 1; true ;;
  *" up -d "*)
    if [ -e "$HOLO_TEST_DIR/attach-after-up" ]; then
      mv "$HOLO_TEST_DIR/attach-after-up" "$HOLO_TEST_DIR/attach-controllers"
    fi
    [ -e "$HOLO_TEST_DIR/up-fails" ] && exit 1; true ;;
  *"config --services"*) printf 'cloudflared\nredis\n' ;;
  *"config --no-interpolate --format json"*) cat "$HOLO_TEST_DIR/raw.json" 2>/dev/null || true ;;
  *" -f .compose.auto.labels.yml "*"config --format json"*)
    if [ -e "$HOLO_TEST_DIR/terminate-route-inspection" ]; then
      kill -s TERM "$PPID"
      exit 1
    fi
    if [ -e "$HOLO_TEST_DIR/resolved-with-labels.json" ]; then
      cat "$HOLO_TEST_DIR/resolved-with-labels.json"
    else
      cat "$HOLO_TEST_DIR/resolved.json"
    fi ;;
  *"config --format json"*) cat "$HOLO_TEST_DIR/resolved.json" ;;
esac
"#;

/// Fake `docker` like [`INGRESS_DOCKER`], whose `config --quiet` fails when
/// the test asks: always with `fail-config`, on the runs whose numbers
/// `fail-quiet` lists (counted in `quiet-count`), and after rewriting the
/// file named in `rewrite-local`. With `terminate-validation`, it sends
/// SIGTERM to holo during validation. When `redis/compose.local.yml` holds
/// a broken `${`, it fails with Compose's interpolation error, which quotes
/// the value.
const OVERRIDE_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in
  "context inspect"*) cat "$HOLO_TEST_DIR/endpoint" 2>/dev/null || true ;;
  "network ls"*) cat "$HOLO_TEST_DIR/networks" 2>/dev/null; echo bridge ;;
  *"config --services"*) printf 'redis\n' ;;
  *"config --format json"*) cat "$HOLO_TEST_DIR/resolved.json" ;;
  *"config --quiet"*)
    if [ -e "$HOLO_TEST_DIR/terminate-validation" ]; then
      kill -s TERM "$PPID"
      exit 1
    fi
    if [ -e "$HOLO_TEST_DIR/rewrite-local" ]; then
      printf 'theirs\n' > "$(cat "$HOLO_TEST_DIR/rewrite-local")"
      exit 1
    fi
    if grep -q 's3cr3t-\${' redis/compose.local.yml 2>/dev/null; then
      printf 'invalid interpolation format for services.redis.environment.TOKEN.\nYou may need to escape any $ with another $.\ns3cr3t-${\n' >&2
      exit 1
    fi
    n=$(( $(cat "$HOLO_TEST_DIR/quiet-count" 2>/dev/null || echo 0) + 1 ))
    echo "$n" > "$HOLO_TEST_DIR/quiet-count"
    if [ -e "$HOLO_TEST_DIR/fail-config" ] || grep -qx "$n" "$HOLO_TEST_DIR/fail-quiet" 2>/dev/null; then
      echo "invalid compose project" >&2
      exit 1
    fi ;;
esac
"#;

/// Fake editor: logs its name and arguments, then does what the test's
/// `editor-mode` says with its last argument, the file: `append` or
/// `rename` the test's `editor-text`, `delete` the file, replace it with a
/// `dangle`-ing link, `retarget` the link of its directory to the test's
/// `elsewhere`, or `fail`. With no
/// mode it quits without saving.
/// The signal tests also ask it to signal the process group or its parent.
const FAKE_EDITOR: &str = r#"#!/bin/sh
for file; do :; done
echo "$(basename "$0") $*" >> "$HOLO_TEST_DIR/editor.log"
case "$(cat "$HOLO_TEST_DIR/editor-mode" 2>/dev/null)" in
  append) cat "$HOLO_TEST_DIR/editor-text" >> "$file" ;;
  rename) cp "$file" "$file.new" && cat "$HOLO_TEST_DIR/editor-text" >> "$file.new" && mv "$file.new" "$file" ;;
  delete) rm "$file" ;;
  dangle) rm "$file" && ln -s "$HOLO_TEST_DIR/missing.yml" "$file" ;;
  retarget) ln -sfn "$HOLO_TEST_DIR/elsewhere" "$(dirname "$file")" ;;
  fail) exit 1 ;;
  hangup) kill -s HUP 0 ;;
  terminal-key)
    trap 'echo handled > "$HOLO_TEST_DIR/editor-signal"' INT QUIT
    kill -s "$HOLO_TEST_EDITOR_SIGNAL" 0
    cat "$HOLO_TEST_DIR/editor-text" >> "$file"
    ;;
  terminate)
    cat "$HOLO_TEST_DIR/editor-text" >> "$file"
    trap 'echo forwarded > "$HOLO_TEST_DIR/editor-signal"; exit 0' TERM
    kill -s TERM "$PPID"
    for attempt in 1 2 3 4 5; do sleep 0.2; done
    exit 1
    ;;
  wait-signal)
    cat "$HOLO_TEST_DIR/editor-text" >> "$file"
    trap 'echo forwarded-TERM > "$HOLO_TEST_DIR/editor-signal"; exit 0' TERM
    trap 'echo forwarded-HUP > "$HOLO_TEST_DIR/editor-signal"; exit 0' HUP
    printf '%s\n' "$$" > "$HOLO_TEST_DIR/editor.pid"
    for attempt in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do sleep 0.1; done
    exit 1
    ;;
esac
"#;

/// First line of every generated `.compose.auto.yml`.
const AUTO_HEADER: &str =
    "# Generated by holo. Do not edit; run `holo docker config` to refresh.\n";

/// Fake `docker` that cannot reach a daemon.
const NO_DAEMON_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
echo "Cannot connect to the Docker daemon" >&2
exit 1
"#;

/// Fake `docker` whose `pull` prints `first`, waits for the test's `go`
/// file (30 seconds at most), then prints `second` on stderr. Every other
/// command goes to [`FAKE_DOCKER`].
const SLOW_PULL_DOCKER: &str = r#"#!/bin/sh
case "$*" in
  *" pull")
    echo "$*" >> "$HOLO_TEST_DIR/docker.log"
    echo first
    i=0
    while [ ! -e "$HOLO_TEST_DIR/go" ] && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
    echo second >&2 ;;
  *) exec "$(dirname "$0")/../default/docker" "$@" ;;
esac
"#;

const SLOW_PANE_DOCKER: &str = r#"#!/bin/sh
case "$*" in
  ps*"{{.Names}}"*) printf 'stack\tredis\tredis\trunning\tUp\t\n' ;;
  *"config --quiet"|"restart redis")
    trap '' INT TERM HUP
    printf '%s %s\n' "$PPID" "$$" > "$HOLO_TEST_DIR/pane-group"
    exec sleep 30 ;;
  *) exec "$(dirname "$0")/../default/docker" "$@" ;;
esac
"#;

/// A foreground plugin or Docker client that handles a terminal signal.
const FOREGROUND_CHILD: &str = r#"#!/bin/sh
case "$1" in
  ps) printf 'stack\tredis\tredis\trunning\tUp\t\n'; exit 0 ;;
  logs) code=0 ;;
  *) code=7 ;;
esac
if [ -n "$HOLO_TEST_IGNORED" ]; then
  kill -s "$HOLO_TEST_IGNORED" 0 || exit 2
  echo survived
fi
trap 'echo cleaned; exit "$code"' INT QUIT
kill -s "$HOLO_TEST_SIGNAL" 0
exit 1
"#;

/// Fake `docker` for `ps`, `logs`, `restart`, and `exec`.
const OPS_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
env_snapshot=$(env | grep -E '^(HOLO_|TUNNEL_TOKEN=|GHCR_TOKEN=)' | grep -v '^HOLO_TEST_DIR=' | sort)
printf '=== %s ===\n%s\n' "$*" "$env_snapshot" >> "$HOLO_TEST_DIR/non-interpolating.env"
case "$1" in
  ps)
    [ -e "$HOLO_TEST_DIR/ps-fails" ] && { echo "daemon down" >&2; exit 1; }
    cat "$HOLO_TEST_DIR/ps-output" 2>/dev/null || true ;;
  logs)
    cat "$HOLO_TEST_DIR/logs-out" 2>/dev/null || true
    cat "$HOLO_TEST_DIR/logs-err" >&2 2>/dev/null || true
    exit "$(cat "$HOLO_TEST_DIR/logs-exit" 2>/dev/null || echo 0)" ;;
  restart)
    [ -e "$HOLO_TEST_DIR/restart-fails" ] && { echo "restart failed" >&2; exit 1; }
    shift
    printf '%s\n' "$@" ;;
  exec)
    cat "$HOLO_TEST_DIR/exec-out" 2>/dev/null || true
    cat "$HOLO_TEST_DIR/exec-err" >&2 2>/dev/null || true
    exit "$(cat "$HOLO_TEST_DIR/exec-exit" 2>/dev/null || echo 0)" ;;
esac
"#;

/// `PATH` directories of fake programs, by name.
const BINS: &[(&str, &[(&str, &str)])] = &[
    (
        "default",
        &[
            ("docker", FAKE_DOCKER),
            ("holo-hello", "#!/bin/sh\necho \"hello $*\"\nexit 3\n"),
            ("holo-killed", "#!/bin/sh\nkill -TERM $$\n"),
            ("holo-token", "#!/bin/sh\necho \"token=$TUNNEL_TOKEN\"\n"),
            (
                "holo-vars",
                "#!/bin/sh\necho \"$HOLO_LOG $HOLO_HOSTNAME $HOLO_DATA_DIR\"\n",
            ),
        ],
    ),
    ("failing-pull", &[("docker", FAILING_DOCKER)]),
    ("ingress", &[("docker", INGRESS_DOCKER)]),
    ("no-daemon", &[("docker", NO_DAEMON_DOCKER)]),
    ("slow-pull", &[("docker", SLOW_PULL_DOCKER)]),
    ("slow-pane", &[("docker", SLOW_PANE_DOCKER)]),
    (
        "foreground",
        &[
            ("docker", FOREGROUND_CHILD),
            ("holo-trap", FOREGROUND_CHILD),
        ],
    ),
    ("ops", &[("docker", OPS_DOCKER)]),
    (
        "probe-id",
        &[
            ("docker", FAKE_DOCKER),
            (
                "id",
                "#!/bin/sh\nenv | grep -E '^(HOLO_|TUNNEL_TOKEN=|GHCR_TOKEN=)' | grep -v '^HOLO_TEST_DIR=' | sort > \"$HOLO_TEST_DIR/id.env\"\necho probed-user\n",
            ),
        ],
    ),
    (
        "override",
        &[
            ("docker", OVERRIDE_DOCKER),
            ("fake-editor", FAKE_EDITOR),
            ("fake-visual", FAKE_EDITOR),
        ],
    ),
];

/// Writes every fake program once per test process, before any test can
/// spawn a process, into a directory unique to that process. Writing
/// executables while other threads or processes fork can make exec fail with
/// ETXTBSY ("Text file busy"), because a forked child briefly holds the open
/// file.
fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let root = common::process_bin_root("holo-cli-bins");
        for (bin, programs) in BINS {
            let dir = root.join(bin);
            for (name, contents) in *programs {
                common::write_executable(&dir.join(name), contents);
            }
        }
        write_managed(&root.join("managed"));
        root
    })
}

/// A data directory with the managed plugins `hello`, which shadows the
/// `holo-hello` of the default fake programs, and `broken`, which has no
/// `release.toml`.
fn write_managed(data: &Path) {
    let plugins = data.join("holo/plugins");
    for (name, record) in [
        (
            "hello",
            Some("repo = \"example/holo-hello\"\nversion = \"1.0.0\"\n"),
        ),
        ("broken", None),
    ] {
        let dir = plugins.join(name);
        common::write_executable(
            &dir.join(format!("holo-{name}")),
            "#!/bin/sh\necho \"managed $*\"\n",
        );
        if let Some(record) = record {
            fs::write(dir.join("release.toml"), record).unwrap();
        }
    }
}

struct Fixture {
    sandbox: Sandbox,
    bin: &'static str,
}

impl Fixture {
    /// A stack with `core/redis`, `core/cloudflared`, a disabled `app/plex`,
    /// and no base `compose.yml`, registered as `stack`.
    fn new() -> Self {
        let fixture = Self::unregistered();
        fixture.register("stack");
        fixture
    }

    /// [`Fixture::new`] without registering `stack`.
    fn unregistered() -> Self {
        let fixture = Self {
            sandbox: Sandbox::new(),
            bin: "default",
        };
        fs::create_dir_all(fixture.path("elsewhere")).unwrap();
        for service in ["redis", "cloudflared", "plex"] {
            fixture.write(&format!("stack/{service}/compose.yml"), "services: {}\n");
        }
        fixture.write("stack/plex/.disabled", "");
        fixture
    }

    /// Registers the directory `name` under the same name by writing the
    /// config file, as `holo stack add` would.
    fn register(&self, name: &str) {
        let path = self.path(name);
        let mut config = self.sandbox.read_or_empty("config.toml");
        if !config.contains("[stacks]") {
            config.push_str("[stacks]\n");
        }
        let config = format!("{config}{name} = \"{}\"\n", path.display());
        self.write("config.toml", &config);
    }

    /// Uses another directory of fake programs from [`BINS`].
    fn with_bin(mut self, bin: &'static str) -> Self {
        self.bin = bin;
        self
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.sandbox.path(relative)
    }

    fn write(&self, relative: &str, contents: &str) {
        self.sandbox.write(relative, contents);
    }

    fn read(&self, relative: &str) -> String {
        self.sandbox.read(relative)
    }

    /// `holo` run from an empty folder outside every stack, in a clean
    /// environment: the fake programs and system directories on `PATH`, and
    /// a fixture config file.
    fn holo(&self) -> Command {
        Command::from_std(self.std_holo())
    }

    /// [`Fixture::holo`] as a standard command, which can be spawned.
    fn std_holo(&self) -> std::process::Command {
        let mut cmd = self.sandbox.std_holo(&[&bins().join(self.bin)]);
        cmd.current_dir(self.path("elsewhere"))
            .env("HOLO_TEST_DIR", self.sandbox.root());
        cmd
    }

    /// [`Fixture::holo`] started by `sh` with `umask`, so only that process
    /// gets it.
    fn holo_with_umask(&self, umask: &str) -> Command {
        Command::from_std(self.holo_after(&format!("umask {umask}")))
    }

    /// Apply shell settings just to the process about to run holo.
    fn holo_after(&self, setup: &str) -> std::process::Command {
        let holo = self.std_holo();
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c")
            .arg(format!("{setup} && exec \"$0\" \"$@\""))
            .arg(holo.get_program())
            .current_dir(holo.get_current_dir().unwrap())
            .env_clear()
            .envs(
                holo.get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            );
        cmd
    }

    /// Starts `holo` with `args` and `stdin`, its stderr in a file.
    fn spawn(&self, args: &[&str], stdin: &str) -> Running {
        let stderr = self.path(&format!("stderr-{}", args.join("-").replace('/', "_")));
        let mut child = self
            .std_holo()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        Running { child, stderr }
    }

    /// Holds the lock of the config file, as another holo command would,
    /// until the returned file is dropped.
    fn hold_lock(&self) -> fs::File {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path(".config.toml.lock"))
            .unwrap();
        file.lock().unwrap();
        file
    }

    /// Runs `commands` (arguments and stdin) at the same time: starts them
    /// all while holding the lock, waits until each says that it waits for
    /// it, then releases it. Returns whether each succeeded, and its stderr.
    fn run_together(&self, commands: &[(&[&str], &str)]) -> Vec<(bool, String)> {
        let lock = self.hold_lock();
        let mut running: Vec<Running> = commands
            .iter()
            .map(|(args, stdin)| self.spawn(args, stdin))
            .collect();
        let deadline = Instant::now() + CHILD_TIMEOUT;
        for command in &running {
            command.wait_for(WAITING, deadline);
        }
        drop(lock);
        running
            .iter_mut()
            .map(|command| command.finish(deadline))
            .collect()
    }

    /// Stores `value` as `name` with `holo env set`, the value on stdin.
    fn store(&self, name: &str, value: &str) {
        self.holo()
            .args(["env", "set", name])
            .write_stdin(value)
            .assert()
            .success();
    }

    fn set(&self, key: &str, value: &str) {
        self.holo()
            .args(["config", "set", key, value])
            .assert()
            .success();
    }
}

/// How long a test waits for a holo command it started.
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// The line of a holo command that waits for the lock.
const WAITING: &str = "waiting for another holo command to finish changing";

/// A started holo command, killed when dropped, so a failed test never
/// leaves it running.
struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    /// Waits until the command's stderr contains `text`.
    fn wait_for(&self, text: &str, deadline: Instant) {
        while !self.stderr().contains(text) {
            assert!(
                Instant::now() < deadline,
                "holo never logged `{text}`: {}",
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until the command ends; returns whether it succeeded, and its
    /// stderr.
    fn finish(&mut self, deadline: Instant) -> (bool, String) {
        (self.exit_status(deadline).success(), self.stderr())
    }

    fn exit_status(&mut self, deadline: Instant) -> std::process::ExitStatus {
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "holo did not finish: {}",
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Fails unless every command succeeded.
fn assert_all_succeeded(results: &[(bool, String)]) {
    for (success, stderr) in results {
        assert!(success, "{stderr}");
    }
}

#[test]
fn help_lists_docker_and_plugins() {
    Fixture::new()
        .holo()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("docker"))
        .stdout(predicate::str::contains("holo-<name>"));
}

#[test]
fn help_lists_tui() {
    Fixture::new()
        .holo()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("  tui "));
}

#[test]
fn stack_enable_and_disable_refuse_a_folder_that_is_no_stack() {
    let fx = Fixture::unregistered();
    fs::create_dir_all(fx.path("media")).unwrap();
    fx.register("media");
    for command in ["disable", "enable"] {
        fx.holo()
            .args(["stack", command, "media"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("is not a stack"))
            .stderr(predicate::str::contains("holo stack rm media"));
    }
    assert!(!fx.path("media/.disabled").exists());
}

#[test]
fn stack_disable_long_help_names_the_infra_effect() {
    let fx = Fixture::new();
    let note = "Disabling `infra` also keeps `holo docker up` from starting or";
    fx.holo()
        .args(["stack", "disable", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(note))
        .stdout(predicate::str::contains(
            "the tunnel, the proxy and autoheal",
        ));
    fx.holo()
        .args(["stack", "disable", "-h"])
        .assert()
        .success()
        .stdout(predicate::str::contains(note).not());
}

#[test]
fn tui_help_describes_command_access_without_requiring_a_terminal() {
    let fx = Fixture::new();
    fx.holo()
        .args(["tui", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "View stacks and run holo commands in a terminal UI",
        ))
        .stderr("");
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn tui_without_a_terminal_runs_neither_docker_nor_a_plugin() {
    let fx = Fixture::new();
    common::write_executable(&fx.path("bin/holo-tui"), "#!/bin/sh\necho 'plugin ran'\n");
    fx.holo()
        .env(
            "PATH",
            format!(
                "{}:{}",
                fx.path("bin").display(),
                path_with(&bins().join(fx.bin))
            ),
        )
        .arg("tui")
        .assert()
        .code(1)
        .stdout("")
        .stderr("✗ holo tui requires a terminal on stdin and stdout\n");
    assert!(!fx.path("docker.log").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn tui_enables_mouse_capture_and_turns_it_off_on_quit() {
    let fx = Fixture::new();
    let (mut master, slave, mut command) = start_tui_pty(&fx, false);
    let deadline = Instant::now() + CHILD_TIMEOUT;
    // Wait for the overview so the first stack row is ready to receive input.
    let output = read_pty_until(&mut master, b"SERVICE", deadline);
    let capture_on = b"\x1b[?1000h";
    assert!(
        output
            .windows(capture_on.len())
            .any(|bytes| bytes == capture_on)
    );
    // An SGR right-button press on the first stack row (one-based coordinates).
    master.write_all(b"\x1b[<2;2;3M").unwrap();
    // The selected item renders as one highlighted line in the terminal diff.
    read_pty_until(
        &mut master,
        b"Check (c)  holo docker config stack",
        deadline,
    );
    master.write_all(b"q").unwrap();
    // Keep the slave open until after reading the last terminal codes.
    let output = read_pty_until(&mut master, b"\x1b[?1049l", deadline);
    drop(slave);
    let (success, stderr) = command.finish(deadline);
    assert!(success, "{stderr}");
    let capture_off = b"\x1b[?1000l";
    assert!(
        output
            .windows(capture_off.len())
            .any(|bytes| bytes == capture_off)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn tui_shows_the_infra_helper_and_route_at_120_columns() {
    let fx = Fixture::unregistered().with_bin("ingress");
    fx.write("infra/dockflare/compose.yml", "services: {}\n");
    fx.write(
        "holo-check-1234567890/example/compose.yml",
        "services: {}\n",
    );
    fx.register("infra");
    fx.register("holo-check-1234567890");
    fx.write(
        "controllers",
        concat!(
            "infra\tdockflare-socket-proxy\trunning\tUp (healthy)\t\t\t\t\n",
            "infra\tdockflare-cloudflared\trunning\tUp (healthy)\t\t\t\t\n",
            "infra\tdockflare\trunning\tUp (healthy)\t\t\ttrue\tdockflare.example.com\n",
        ),
    );

    let (mut master, slave, mut tui) = start_tui_pty_with_stderr(&fx, false, 120, |_| {
        fs::File::create(fx.path("tui-stderr")).unwrap().into()
    });
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let output = read_pty_until(&mut master, b"dockflare-socket-proxy", deadline);
    let output = String::from_utf8_lossy(&output);
    assert!(output.contains("dockflare-cloudflared"), "{output}");
    assert!(output.contains("tunnel dockflare.example.com"), "{output}");

    master.write_all(b"q").unwrap();
    read_pty_until(&mut master, b"\x1b[?1049l", deadline);
    drop(slave);
    let (success, stderr) = tui.finish(deadline);
    assert!(success, "{stderr}");
}

#[cfg(target_os = "linux")]
const TUI_EXIT_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(target_os = "linux")]
#[test]
fn tui_hangup_exits_on_the_main_screen() {
    // Issue #143. Without a controlling terminal, closing the master sends no SIGHUP.
    for controlling in [true, false] {
        let fx = Fixture::new();
        let (mut master, _slave, mut tui) = start_tui_pty(&fx, controlling);
        read_pty_until(&mut master, b"SERVICE", Instant::now() + CHILD_TIMEOUT);

        drop(master);
        assert_tui_shutdown(&mut tui, Instant::now() + TUI_EXIT_TIMEOUT);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tui_hangup_exits_in_a_dialog() {
    let fx = Fixture::new();
    // Lose stderr too, as when all three streams share an SSH terminal.
    let (mut master, _slave, mut tui) =
        start_tui_pty_with_stderr(&fx, false, 80, |slave| slave.try_clone().unwrap().into());
    let deadline = Instant::now() + CHILD_TIMEOUT;
    read_pty_until(&mut master, b"SERVICE", deadline);
    master.write_all(b"?").unwrap();
    read_pty_until(&mut master, b"Help", deadline);

    drop(master);
    tui.finish(Instant::now() + TUI_EXIT_TIMEOUT);
    assert_eq!(tui.child.try_wait().unwrap().unwrap().code(), Some(1));
}

#[cfg(target_os = "linux")]
#[test]
fn tui_hangup_exits_at_the_handoff_return_prompt() {
    for controlling in [true, false] {
        let fx = Fixture::new();
        let (mut master, _slave, mut tui) = start_tui_pty(&fx, controlling);
        let deadline = Instant::now() + CHILD_TIMEOUT;
        read_pty_until(&mut master, b"SERVICE", deadline);
        master.write_all(b":env get\r").unwrap();
        read_pty_until(&mut master, b"Usage: holo env get", deadline);
        master.write_all(b"EXAMPLE\r").unwrap();
        read_pty_until(&mut master, b"Press Enter to return to holo tui", deadline);

        drop(master);
        assert_tui_shutdown(&mut tui, Instant::now() + TUI_EXIT_TIMEOUT);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tui_hangup_stops_the_pane_process_group() {
    for (controlling, action) in [
        (true, SlowPane::Config),
        (false, SlowPane::Config),
        (true, SlowPane::Restart),
    ] {
        let fx = Fixture::new().with_bin("slow-pane");
        let (mut master, _slave, mut tui) = start_tui_pty(&fx, controlling);
        let groups = start_slow_tui_pane(&fx, &mut master, action);

        drop(master);
        let deadline = Instant::now() + TUI_EXIT_TIMEOUT;
        assert_tui_shutdown(&mut tui, deadline);
        for group in groups {
            group.assert_gone(deadline);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tui_sigterm_restores_the_terminal_and_stops_the_pane_process_group() {
    use rustix::process::{Pid, Signal, kill_process};
    use rustix::termios::{LocalModes, tcgetattr};

    let fx = Fixture::new().with_bin("slow-pane");
    let (mut master, slave, mut tui) = start_tui_pty(&fx, true);
    let groups = start_slow_tui_pane(&fx, &mut master, SlowPane::Config);
    let cooked = LocalModes::ICANON | LocalModes::ECHO;
    assert!(!tcgetattr(&slave).unwrap().local_modes.intersects(cooked));

    // Give the event reader an incomplete UTF-8 key before sending the signal.
    master.write_all(b"\xc3").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    kill_process(Pid::from_child(&tui.child), Signal::TERM).unwrap();
    let deadline = Instant::now() + TUI_EXIT_TIMEOUT;
    // Issue #148. The terminal is still open, so holo names the signal.
    assert_tui_exit_reason(&mut tui, deadline, "received SIGTERM");
    for group in groups {
        group.assert_gone(deadline);
    }

    let output = read_pty_until(&mut master, b"\x1b[?1049l", deadline);
    assert!(output.windows(8).any(|bytes| bytes == b"\x1b[?1000l"));
    assert!(output.windows(6).any(|bytes| bytes == b"\x1b[?25h"));
    assert!(tcgetattr(&slave).unwrap().local_modes.contains(cooked));
}

#[cfg(target_os = "linux")]
#[test]
fn tui_external_sigint_and_sigquit_restore_the_terminal_and_stop_pane_groups() {
    use rustix::process::{Pid, Signal, kill_process};
    use rustix::termios::{LocalModes, tcgetattr};

    for (signal, reason) in [
        (Signal::INT, "received SIGINT"),
        (Signal::QUIT, "received SIGQUIT"),
    ] {
        let fx = Fixture::new().with_bin("slow-pane");
        let (mut master, slave, mut tui) = start_tui_pty(&fx, true);
        let groups = start_slow_tui_pane(&fx, &mut master, SlowPane::Config);
        let cooked = LocalModes::ICANON | LocalModes::ECHO;
        assert!(!tcgetattr(&slave).unwrap().local_modes.intersects(cooked));

        kill_process(Pid::from_child(&tui.child), signal).unwrap();
        let deadline = Instant::now() + TUI_EXIT_TIMEOUT;
        assert_tui_exit_reason(&mut tui, deadline, reason);
        for group in groups {
            group.assert_gone(deadline);
        }

        let output = read_pty_until(&mut master, b"\x1b[?1049l", deadline);
        assert!(output.windows(8).any(|bytes| bytes == b"\x1b[?1000l"));
        assert!(output.windows(6).any(|bytes| bytes == b"\x1b[?25h"));
        assert!(tcgetattr(&slave).unwrap().local_modes.contains(cooked));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tui_second_interrupt_stops_the_docker_process_group() {
    for action in [SlowPane::Config, SlowPane::Restart] {
        let fx = Fixture::new().with_bin("slow-pane");
        let (mut master, _slave, mut tui) = start_tui_pty(&fx, true);
        let groups = start_slow_tui_pane(&fx, &mut master, action);

        master.write_all(b"\x03").unwrap();
        read_pty_until(
            &mut master,
            b"Interrupt sent.",
            Instant::now() + CHILD_TIMEOUT,
        );
        master.write_all(b"\x03").unwrap();

        let deadline = Instant::now() + TUI_EXIT_TIMEOUT;
        for group in groups {
            group.assert_gone(deadline);
        }
        drop(master);
        assert_tui_shutdown(&mut tui, Instant::now() + TUI_EXIT_TIMEOUT);
    }
}

#[cfg(target_os = "linux")]
fn assert_tui_shutdown(tui: &mut Running, deadline: Instant) {
    assert_tui_exit_reason(tui, deadline, "terminal");
}

#[cfg(target_os = "linux")]
fn assert_tui_exit_reason(tui: &mut Running, deadline: Instant, reason: &str) {
    let (success, stderr) = tui.finish(deadline);
    assert!(!success, "{stderr}");
    assert!(stderr.contains(reason), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum SlowPane {
    Config,
    Restart,
}

#[cfg(target_os = "linux")]
fn start_slow_tui_pane(fx: &Fixture, master: &mut fs::File, action: SlowPane) -> [PaneGroup; 2] {
    let deadline = Instant::now() + CHILD_TIMEOUT;
    read_pty_until(master, b"SERVICE", deadline);
    match action {
        SlowPane::Config => master.write_all(b"c").unwrap(),
        SlowPane::Restart => {
            master.write_all(b":restart\r").unwrap();
            read_pty_until(master, b"Usage: holo docker restart", deadline);
            master.write_all(b"stack/redis\r").unwrap();
            read_pty_until(master, b"y confirm", deadline);
            master.write_all(b"y").unwrap();
        }
    }
    let group_file = fx.path("pane-group");
    loop {
        if let Ok(groups) = fs::read_to_string(&group_file)
            && let [pane, docker] = groups.split_whitespace().collect::<Vec<_>>()[..]
        {
            return [pane, docker].map(|pid| {
                PaneGroup(
                    pid.parse()
                        .ok()
                        .and_then(rustix::process::Pid::from_raw)
                        .unwrap(),
                )
            });
        }
        assert!(Instant::now() < deadline, "pane command did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
struct PaneGroup(rustix::process::Pid);

#[cfg(target_os = "linux")]
impl PaneGroup {
    fn assert_gone(self, deadline: Instant) {
        use rustix::io::Errno;
        use rustix::process::test_kill_process_group;

        while test_kill_process_group(self.0) != Err(Errno::SRCH) {
            assert!(Instant::now() < deadline, "pane group {} survived", self.0);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for PaneGroup {
    fn drop(&mut self) {
        use rustix::process::{Signal, kill_process_group};

        if std::thread::panicking() {
            let _ = kill_process_group(self.0, Signal::KILL);
        }
    }
}

#[cfg(target_os = "linux")]
fn start_tui_pty(fx: &Fixture, controlling: bool) -> (fs::File, fs::File, Running) {
    start_tui_pty_with_stderr(fx, controlling, 80, |_| {
        fs::File::create(fx.path("tui-stderr")).unwrap().into()
    })
}

#[cfg(target_os = "linux")]
fn start_tui_pty_with_stderr(
    fx: &Fixture,
    controlling: bool,
    width: u16,
    stderr: impl FnOnce(&fs::File) -> Stdio,
) -> (fs::File, fs::File, Running) {
    use rustix::fs::{OFlags, fcntl_setfl};
    use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};
    use rustix::termios::{Winsize, tcsetwinsize};

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    unlockpt(&master).unwrap();
    let slave = ioctl_tiocgptpeer(
        &master,
        OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
    )
    .unwrap();
    tcsetwinsize(
        &slave,
        Winsize {
            ws_row: 24,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .unwrap();
    fcntl_setfl(&master, OFlags::NONBLOCK).unwrap();
    let master = fs::File::from(master);
    let slave = fs::File::from(slave);
    let holo = fx.std_holo();
    let mut session = std::process::Command::new("setsid");
    if controlling {
        session.arg("--ctty");
    }
    let child = session
        .arg(holo.get_program())
        .arg("tui")
        .current_dir(holo.get_current_dir().unwrap())
        .env_clear()
        .envs(holo.get_envs().map(|(key, value)| (key, value.unwrap())))
        .env("HOME", fx.sandbox.root())
        .env("XDG_CONFIG_HOME", fx.path("settings"))
        .env("TERM", "xterm")
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(stderr(&slave))
        .spawn()
        .unwrap();
    (
        master,
        slave,
        Running {
            child,
            stderr: fx.path("tui-stderr"),
        },
    )
}

#[cfg(target_os = "linux")]
fn read_pty_until(master: &mut fs::File, marker: &[u8], deadline: Instant) -> Vec<u8> {
    use std::io::{ErrorKind, Read as _};

    let mut output = Vec::new();
    loop {
        if let Err(error) = master.read_to_end(&mut output) {
            assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");
        }
        if output.windows(marker.len()).any(|bytes| bytes == marker) {
            return output;
        }
        assert!(
            Instant::now() < deadline,
            "missing {marker:?} in {:?}",
            String::from_utf8_lossy(&output)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn tui_ctrl_c_returns_from_the_env_set_form() {
    let fx = Fixture::new();
    let holo = fx.std_holo();
    let transcript = fx.path("tui.log");
    let output = fs::File::create(&transcript).unwrap();
    let mut tui = Running {
        child: std::process::Command::new("script")
            .args([
                "--quiet",
                "--return",
                "--command",
                "stty rows 24 cols 80 && exec \"$HOLO_TEST_EXE\" tui",
                "/dev/null",
            ])
            .current_dir(holo.get_current_dir().unwrap())
            .env_clear()
            .envs(holo.get_envs().map(|(key, value)| (key, value.unwrap())))
            .env("HOLO_TEST_EXE", holo.get_program())
            .env("TERM", "xterm")
            .stdin(Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap(),
        stderr: transcript,
    };
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let mut keys = tui.child.stdin.take().unwrap();
    tui.wait_for(": commands", deadline);
    keys.write_all(b":env set\r").unwrap();
    tui.wait_for("Usage: holo env set", deadline);
    keys.write_all(b"\x03\x03?").unwrap();
    tui.wait_for("Help · holo", deadline);
    keys.write_all(b"\x03\x03").unwrap();
    let (success, transcript) = tui.finish(deadline);
    assert!(success, "{transcript}");
}

#[test]
fn docker_ls_shows_state_in_path_order() {
    Fixture::new()
        .holo()
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout("enabled   cloudflared\ndisabled  plex\nenabled   redis\n");
}

#[test]
fn docker_enable_and_disable_toggle_the_marker() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "enable", "plex"])
        .assert()
        .success();
    assert!(!fx.path("stack/plex/.disabled").exists());
    fx.holo()
        .args(["docker", "disable", "redis"])
        .assert()
        .success();
    assert!(fx.path("stack/redis/.disabled").is_file());
    fx.holo()
        .args(["docker", "enable", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no service named `nope`"));
}

#[test]
fn compose_env_file_errors_never_show_a_value() {
    let fx = Fixture::new();
    fx.write("bad-env", "");
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "/.env: line 2 (holo hides the rest: it can quote a value)",
        ))
        .stderr(predicate::str::contains("env-s3cret").not())
        .stderr(predicate::str::contains("second-line-s3cret").not());
}

#[test]
fn docker_config_generates_includes_and_validates() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(
        fx.read("stack/.compose.auto.yml"),
        format!(
            "{AUTO_HEADER}networks:\n  default:\n    name: \"holo_stack\"\n    external: true\n\
             include:\n  - ./cloudflared/compose.yml\n  - ./redis/compose.yml\n"
        )
    );
    assert_eq!(
        fx.read("docker.log"),
        "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --quiet\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n"
    );
}

#[test]
fn docker_config_includes_a_local_override_after_the_service_file() {
    let fx = Fixture::new();
    fx.write("stack/redis/compose.local.yml", "services: {}\n");
    fx.holo()
        .args(["-v", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "include redis (+ compose.local.yml)",
        ))
        .stderr(predicate::str::contains("include cloudflared\n"));
    assert_eq!(
        fx.read("stack/.compose.auto.yml"),
        format!(
            "{AUTO_HEADER}networks:\n  default:\n    name: \"holo_stack\"\n    external: true\n\
             include:\n  - ./cloudflared/compose.yml\n  \
             - path:\n      - \"./redis/compose.yml\"\n      - \"./redis/compose.local.yml\"\n"
        )
    );
}

#[test]
fn docker_uses_the_configured_network_and_an_existing_base_file() {
    let fx = Fixture::new();
    fx.set("docker_network", "cloudflared");
    fx.write("stack/compose.yml", "services: {}\n");
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(
        fx.read("stack/.compose.auto.yml")
            .contains("    name: \"cloudflared_stack\"\n")
    );
    assert!(
        fx.read("docker.log").starts_with(
            "context inspect --format {{.Endpoints.docker.Host}}\ncompose -f compose.yml -f .compose.auto.next.yml --profile * config --services\n"
        )
    );
    let listing_directory = fx.read("listing-directory");
    assert_eq!(Path::new(listing_directory.trim_end()), fx.path("stack"));
    assert!(!fx.path(STAGED_AUTO).exists());
}

#[test]
fn docker_up_runs_the_deploy_sequence_without_ghcr_token() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains(
            "\n· GHCR_TOKEN not set; skipping GHCR login\n",
        ))
        // docker's output sits under the step that ran it.
        .stderr(predicate::str::contains("\n→ pulling images\n    Pulled\n"))
        .stderr(predicate::str::ends_with("\n✓ stack is up\n"));
    assert_eq!(
        fx.read("docker.log"),
        concat!(
            "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label \"com.docker.compose.project.working_dir\"}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n\
         network ls --format {{.Name}}\n\
         network create --label holo.managed=true --label holo.stack=stack --label com.docker.compose.project=stack holo_stack\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml pull\n\
         ps -a -q --no-trunc --filter label=com.docker.compose.project=stack\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml up -d --remove-orphans\n",
            sweep!()
        )
    );

    // A second run finds the network and does not create it again.
    fx.holo().args(["docker", "up"]).assert().success();
    assert_eq!(fx.read("docker.log").matches("network create").count(), 1);
}

#[test]
fn docker_up_logs_in_with_token_on_stdin() {
    let fx = Fixture::new();
    fx.write("stack/.env", "GHCR_USER=someone\nGHCR_TOKEN=s3cret\n");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("s3cret").not());
    let log = fx.read("docker.log");
    assert!(
        log.contains("login ghcr.io -u someone --password-stdin\n"),
        "{log}"
    );
    assert!(!log.contains("s3cret"), "{log}");
    assert_eq!(fx.read("login.stdin"), "s3cret");
}

#[test]
fn ghcr_credentials_from_holo_env_win_over_the_stack_env_and_the_user_is_masked() {
    let fx = Fixture::new();
    fx.write("stack/.env", "GHCR_USER=other\nGHCR_TOKEN=file-token\n");
    fx.store("GHCR_USER", "someone");
    fx.store("GHCR_TOKEN", "stored-token");
    fx.holo()
        .args(["-v", "docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "logging in to ghcr.io as ********",
        ))
        .stderr(predicate::str::contains(
            "docker login ghcr.io -u ******** --password-stdin",
        ))
        .stderr(predicate::str::contains("someone").not())
        .stderr(predicate::str::contains("stored-token").not());
    assert!(
        fx.read("docker.log")
            .contains("login ghcr.io -u someone --password-stdin\n")
    );
    assert_eq!(fx.read("login.stdin"), "stored-token");
}

#[test]
fn docker_up_skips_the_ghcr_login_without_a_ghcr_image() {
    let fx = Fixture::new();
    fx.write("image", "docker.io/library/nginx:1.27");
    fx.write("stack/.env", "GHCR_USER=someone\nGHCR_TOKEN=s3cret\n");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "\n· no image from ghcr.io; skipping GHCR login\n",
        ))
        .stderr(predicate::str::contains("logging in").not());
    assert!(!fx.read("docker.log").contains("login"));
    assert!(!fx.path("login.stdin").exists());
}

#[test]
fn docker_up_logs_in_when_the_configuration_cannot_be_read() {
    let fx = Fixture::new().with_bin("failing-pull");
    fx.write("stack/.env", "GHCR_USER=someone\nGHCR_TOKEN=s3cret\n");
    fx.holo().args(["docker", "up"]).assert().failure();
    assert!(
        fx.read("docker.log")
            .contains("login ghcr.io -u someone --password-stdin\n")
    );
}

#[test]
fn unparsable_env_lines_never_reach_the_output() {
    let fx = Fixture::new();
    fx.write(
        "stack/.env",
        "GHCR_USER=someone\nGHCR_TOKEN=s3cret\nBROKEN='s3cret\n",
    );
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("could not be parsed"));
}

#[test]
fn docker_up_honours_a_data_dir_override_from_the_environment() {
    let fx = Fixture::new();
    let data = fx.path("env-data");
    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .args(["docker", "up"])
        .assert()
        .success();
    assert!(data.join("a").is_dir());
}

#[test]
fn docker_works_in_a_stack_without_services() {
    let fx = Fixture::new();
    fx.write("bare/compose.yml", "services: {}\n");
    fx.register("bare");
    fx.holo()
        .args(["docker", "config", "bare"])
        .assert()
        .success();
    assert_eq!(
        fx.read("bare/.compose.auto.yml"),
        format!(
            "{AUTO_HEADER}networks:\n  default:\n    name: \"holo_bare\"\n    external: true\n"
        )
    );
}

#[test]
fn docker_up_stops_when_a_command_fails() {
    let fx = Fixture::new().with_bin("failing-pull");
    let output = fx.holo().args(["docker", "up"]).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    // The warning and the error carry their icons.
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("! ") && line.contains("skipping host checks")),
        "{stderr}"
    );
    let last = stderr.lines().last().unwrap();
    assert!(
        last.starts_with("✗ ") && last.contains("pull` failed"),
        "{stderr}"
    );
    assert!(!fx.read("docker.log").contains(" up -d"));
}

#[test]
fn deploy_hints_name_the_registered_stack() {
    let fx = Fixture::new().with_bin("failing-pull");
    with_two_registered_stacks(&fx);
    // `second` lives in `other/`: the hint names the registered stack.
    fx.holo()
        .args(["docker", "up", "second"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "run `holo docker config second` for details",
        ));
}

#[test]
fn docker_output_streams_under_its_step() {
    let fx = Fixture::new().with_bin("slow-pull");
    let mut up = fx.spawn(&["docker", "up"], "");
    let deadline = Instant::now() + CHILD_TIMEOUT;
    // The first line shows while `docker` still runs.
    up.wait_for("\n→ pulling images\n    first\n", deadline);
    assert!(!up.stderr().contains("second"), "{}", up.stderr());
    fx.write("go", "");
    let (success, stderr) = up.finish(deadline);
    assert!(success, "{stderr}");
    assert!(
        stderr.contains("\n→ pulling images\n    first\n    second\n"),
        "{stderr}"
    );
}

#[test]
fn quiet_still_shows_docker_output_indented() {
    let fx = Fixture::new();
    fx.holo()
        .args(["-q", "docker", "up"])
        .assert()
        .success()
        .stderr("    Pulled\n");
}

/// Networks holo made, as `docker network ls` prints them with their
/// `holo.stack`, `holo.ingress.network` and `holo.link` labels: unused
/// links, a link in use, the networks of the unregistered stack `media`,
/// the registered stack's network, and a link with another prefix.
const MANAGED_NETWORKS: &str = "holo_link_postgres\t\t\tpostgres\n\
                                holo_link_redis\t\t\tredis\n\
                                holo_media\tmedia\t\t\n\
                                holo_tunnel_media\tmedia\ttunnel\t\n\
                                holo_stack\tstack\t\t\n\
                                old_link_postgres\t\t\tpostgres\n";

fn removed_networks(fx: &Fixture) -> Vec<String> {
    fx.read("docker.log")
        .lines()
        .filter_map(|line| line.strip_prefix("network rm "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn up_and_down_remove_the_unused_networks_holo_made() {
    for command in ["up", "down"] {
        let fx = Fixture::new();
        fx.write("managed-networks", MANAGED_NETWORKS);
        // A stopped container still names its networks in `docker ps -a`.
        fx.write("container-networks", "holo_stack\nbridge,holo_link_redis\n");
        fx.holo()
            .args(["docker", command])
            .assert()
            .success()
            .stderr(predicate::str::contains(
                "removing unused docker network holo_link_postgres",
            ));
        assert_eq!(
            removed_networks(&fx),
            ["holo_link_postgres", "holo_media", "holo_tunnel_media"],
            "{command}"
        );
        let log = fx.read("docker.log");
        assert_eq!(log.matches(sweep!()).count(), 1, "{log}");
        assert_eq!(
            log.matches("ps -a --format {{.Networks}}").count(),
            1,
            "{log}"
        );
    }
}

#[test]
fn network_cleanup_only_warns_when_docker_fails() {
    let fx = Fixture::new();
    fx.write("managed-networks", MANAGED_NETWORKS);
    fx.write("network-rm-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not remove docker network holo_link_postgres",
        ))
        .stderr(predicate::str::contains(
            "could not remove docker network holo_tunnel_media",
        ));

    let fx = Fixture::new();
    fx.write("managed-ls-fails", "");
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not list the docker networks holo made",
        ));
    assert!(!fx.read("docker.log").contains("{{.Networks}}"));
}

#[test]
fn a_failed_stack_removes_no_networks() {
    let fx = Fixture::new().with_bin("failing-pull");
    fx.write("managed-networks", MANAGED_NETWORKS);
    fx.holo().args(["docker", "up"]).assert().failure();
    assert!(!fx.read("docker.log").contains("label=holo.managed=true"));
}

#[test]
fn docker_down_removes_orphans() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains("git -C").not());
    assert_eq!(
        fx.read("docker.log"),
        concat!(
            "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label \"com.docker.compose.project.working_dir\"}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml down --remove-orphans\n",
            sweep!()
        )
    );
}

const GIT_TEST_ENV: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

fn stack_git(fx: &Fixture) -> std::process::Command {
    let mut git = std::process::Command::new("git");
    git.env_clear()
        .env("PATH", path_with(&bins().join(fx.bin)))
        .envs(GIT_TEST_ENV)
        .current_dir(fx.path("stack"))
        .stdin(Stdio::null());
    git
}

fn git_output(fx: &Fixture, args: &[&str]) -> Vec<u8> {
    let output = stack_git(fx).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn init_stack_git(fx: &Fixture) -> bool {
    match stack_git(fx).arg("--version").output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        output => assert!(output.unwrap().status.success()),
    }
    git_output(fx, &["init", "-q"]);
    git_output(fx, &["config", "user.name", "Example"]);
    git_output(fx, &["config", "user.email", "git@example.com"]);
    fx.write("stack/.holo-stack", "");
    git_output(fx, &["add", "-A"]);
    git_output(fx, &["commit", "-qm", "Initial stack"]);
    true
}

#[test]
fn docker_up_and_down_print_git_commands_without_staging_or_committing() {
    let fx = Fixture::new();
    if !init_stack_git(&fx) {
        return;
    }
    fx.write("stack/redis/compose.yml", "services: {}\n# hand edit\n");
    let head = git_output(&fx, &["rev-parse", "HEAD"]);

    for action in ["up", "down"] {
        let top = fx.path("stack");
        fx.holo()
            .envs(GIT_TEST_ENV)
            .args(["docker", action])
            .assert()
            .success()
            .stdout("")
            .stderr(predicate::str::contains(format!(
                "1 changed files in {}",
                top.display()
            )))
            .stderr(predicate::str::contains(format!(
                "git -C {} status",
                top.display()
            )))
            .stderr(predicate::str::contains(format!(
                "git -C {} commit",
                top.display()
            )))
            .stderr(predicate::str::contains(format!(
                "git -C {} push",
                top.display()
            )))
            .stderr(predicate::str::contains("[y/N]").not());
        assert_eq!(git_output(&fx, &["rev-parse", "HEAD"]), head);
        assert_eq!(git_output(&fx, &["diff", "--cached", "--name-only"]), b"");
    }
}

#[test]
fn docker_up_ignores_an_inherited_git_dir() {
    let fx = Fixture::new();
    if !init_stack_git(&fx) {
        return;
    }
    let other = fx.path("other-repository");
    fs::create_dir_all(&other).unwrap();
    let init = stack_git(&fx)
        .current_dir(&other)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(init.status.success());
    fx.write("stack/redis/compose.yml", "services: {}\n# hand edit\n");
    fx.holo()
        .envs(GIT_TEST_ENV)
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_WORK_TREE", &other)
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "1 changed files in {}",
            fx.path("stack").display()
        )));
}

#[test]
fn docker_up_is_silent_about_git_when_only_generated_files_change() {
    let fx = Fixture::new();
    if !init_stack_git(&fx) {
        return;
    }

    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("git -C").not())
        .stderr(predicate::str::contains("changed files").not());
    assert!(fx.path("stack/.compose.auto.yml").exists());
}

#[test]
fn docker_up_failure_skips_the_git_offer() {
    let fx = Fixture::new().with_bin("failing-pull");
    if !init_stack_git(&fx) {
        return;
    }
    fx.write("stack/redis/compose.yml", "services: {}\n# hand edit\n");

    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("git -C").not())
        .stderr(predicate::str::contains("changed files").not());
}

#[test]
fn docker_up_skips_the_git_offer_during_a_merge_in_progress() {
    let fx = Fixture::new();
    if !init_stack_git(&fx) {
        return;
    }
    fx.write("stack/redis/compose.yml", "services: {}\n# resolved\n");
    fx.write(
        "stack/.git/MERGE_HEAD",
        "0000000000000000000000000000000000000000\n",
    );

    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("a merge is in progress"))
        .stderr(predicate::str::contains("git -C").not());
}

/// The folder listing of the project `stack`, as holo runs it.
const PROJECT_PS: &str = "ps -a --no-trunc --filter label=com.docker.compose.project=stack \
     --format {{.ID}} {{.Label \"com.docker.compose.project.working_dir\"}}\n";

impl Fixture {
    /// Makes a container of the project come from the folder `other`, which
    /// exists, and returns that folder.
    fn other_folder(&self) -> String {
        let other = self.path("other/stack");
        fs::create_dir_all(&other).unwrap();
        let other = other.display().to_string();
        self.write("project-containers", &format!("c1 {other}\nc2 \n"));
        other
    }
}

#[test]
fn docker_up_refuses_a_project_that_another_folder_uses() {
    let fx = Fixture::new();
    fx.set("data_dir", fx.path("appdata").to_str().unwrap());
    let other = fx.other_folder();
    let out = fx.holo().args(["docker", "up"]).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success(), "{stderr}");
    for part in [
        format!("containers of {other} also use the Compose project stack"),
        "`holo stack rm stack`".to_owned(),
        "set `name:`".to_owned(),
        "`docker compose -p stack down`".to_owned(),
    ] {
        assert!(stderr.contains(&part), "{part}: {stderr}");
    }
    assert!(!stderr.contains("json-s3cret"), "{stderr}");
    // The check runs after the configuration, before anything changes.
    let log = fx.read("docker.log");
    assert!(
        log.ends_with(&format!("config --format json\n{PROJECT_PS}")),
        "{log}"
    );
    assert!(!fx.path("appdata/a").exists());
    // Without the clash, the same run creates the bind-mount path.
    fs::remove_file(fx.path("project-containers")).unwrap();
    fx.holo().args(["docker", "up"]).assert().success();
    assert!(fx.path("appdata/a").is_dir());
}

#[test]
fn docker_down_refuses_a_project_that_another_folder_uses() {
    let fx = Fixture::new();
    let other = fx.other_folder();
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "containers of {other} also use the Compose project stack"
        )))
        .stderr(predicate::str::contains("json-s3cret").not());
    let log = fx.read("docker.log");
    assert!(log.ends_with(PROJECT_PS), "{log}");
    assert!(!log.contains(" down"), "{log}");
}

#[test]
fn stack_add_refuses_a_stack_inside_another_stack() {
    let fx = Fixture::unregistered();
    fx.write("outer/plex/compose.yml", "services: {}\n");
    fx.write("outer/collections/Media/web/compose.yml", "services: {}\n");
    fx.register("outer");
    let before = fx.read("config.toml");
    let inner = fx.path("outer/collections/Media");
    fx.holo()
        .args(["stack", "add"])
        .arg(&inner)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "{} is inside stack `outer` ({}); holo does not support a stack inside another stack",
            inner.display(),
            fx.path("outer").display()
        )));
    assert_eq!(fx.read("config.toml"), before);
}

#[test]
fn stack_add_refuses_a_link_to_a_registered_stack() {
    let fx = Fixture::new();
    let stack = fx.path("stack");
    let mirror = fx.path("mirror");
    std::os::unix::fs::symlink(&stack, &mirror).unwrap();
    let before = fx.read("config.toml");

    fx.holo()
        .args(["stack", "add"])
        .arg(&mirror)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "{} is already registered as `stack` ({})",
            mirror.display(),
            stack.display()
        )));
    fx.holo()
        .args(["stack", "add"])
        .arg(&mirror)
        .args(["--name", "stack"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "a stack named `stack` is already registered",
        ));
    assert_eq!(fx.read("config.toml"), before);
}

#[test]
fn docker_up_and_down_refuse_a_project_shared_with_a_nested_stack() {
    let fx = Fixture::unregistered().with_bin("ingress");
    fx.write("media/plex/compose.yml", "services: {}\n");
    fx.write("media/collections/Media/web/compose.yml", "services: {}\n");
    let inner = fx.path("media/collections/Media");
    fx.write(
        "config.toml",
        &format!(
            "[stacks]\nmedia = \"{}\"\ninner = \"{}\"\n",
            fx.path("media").display(),
            inner.display()
        ),
    );
    fx.write("resolved.json", r#"{"name":"media","services":{}}"#);
    fx.write("project-containers", &format!("c1 {}\n", inner.display()));

    let hint = format!(
        "{} is the registered stack `inner`, so keep its containers",
        inner.display()
    );
    for action in ["down", "up"] {
        fx.holo()
            .args(["docker", action, "media"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(&hint));
    }
    let log = fx.read("docker.log");
    assert!(
        !log.lines().any(|line| {
            line.starts_with("compose ")
                && line
                    .split_whitespace()
                    .any(|arg| matches!(arg, "up" | "down"))
        }),
        "{log}"
    );
}

/// The files that `up` and `down` generate in the fixture's stack.
const STAGED_AUTO: &str = "stack/.compose.auto.next.yml";

const GENERATED: [&str; 3] = [
    "stack/.compose.auto.yml",
    "stack/.compose.auto.labels.yml",
    "stack/.compose.auto.ingress.yml",
];

const LEGACY_GENERATED: [&str; 3] = [
    "stack/compose.auto.yml",
    "stack/compose.auto.labels.yml",
    "stack/compose.auto.ingress.yml",
];

#[test]
fn generation_removes_the_former_compose_files() {
    for command in ["up", "down", "config"] {
        let fx = Fixture::new();
        for file in LEGACY_GENERATED {
            fx.write(file, "# old\n");
        }
        let out = fx.holo().args(["docker", command]).assert().success();
        let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
        for file in LEGACY_GENERATED {
            assert!(!fx.path(file).exists(), "{command}: {file}");
            let name = file.trim_start_matches("stack/");
            let line = format!("removed {name}: holo now writes .{name}");
            assert_eq!(stderr.matches(&line).count(), 1, "{command}: {stderr}");
        }
        assert!(fx.path(GENERATED[0]).is_file(), "{command}");
        // With nothing left to migrate, the next run says nothing about it.
        fx.holo()
            .args(["docker", command])
            .assert()
            .success()
            .stderr(predicate::str::contains("holo now writes").not());
    }
}

#[test]
fn migration_keeps_non_regular_and_unrelated_entries() {
    let fx = Fixture::new();
    let directory = fx.path(LEGACY_GENERATED[0]);
    let link = fx.path(LEGACY_GENERATED[1]);
    let unrelated = "stack/compose.auto.extra.yml";
    fs::create_dir(&directory).unwrap();
    fx.write(unrelated, "# keep\n");
    std::os::unix::fs::symlink(fx.path(unrelated), &link).unwrap();
    fx.write(LEGACY_GENERATED[2], "# old\n");

    fx.holo().args(["docker", "down"]).assert().success();

    assert!(directory.is_dir());
    assert_eq!(fs::read_link(link).unwrap(), fx.path(unrelated));
    assert_eq!(fx.read(unrelated), "# keep\n");
    assert!(!fx.path(LEGACY_GENERATED[2]).exists());
}

// An interrupted `up` puts back the old generated files only while
// Compose has not started to change the containers.
#[test]
fn an_interrupted_up_keeps_the_new_files_once_containers_change() {
    for (marker, restored) in [("terminate-pull", true), ("terminate-up", false)] {
        let fx = Fixture::new();
        let old = [b"\xff\n".as_slice(), b"\xfe\n"];
        for (file, bytes) in GENERATED.into_iter().zip(old) {
            fs::write(fx.path(file), bytes).unwrap();
        }
        fx.write(marker, "");

        let out = fx.holo().args(["docker", "up"]).output().unwrap();

        assert_eq!(out.status.code(), Some(143), "{marker}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("interrupted by SIGTERM"),
            "{marker}: {stderr}"
        );
        let auto = fs::read(fx.path(GENERATED[0])).unwrap();
        assert_eq!(auto == old[0], restored, "{marker}");
        assert!(!fx.path(STAGED_AUTO).exists(), "{marker}");
    }
}

// A signal that reaches `docker` while it starts the Compose plugin can make
// it print its usage text. holo keeps Compose's own lines and drops that text.
#[test]
fn an_interrupted_up_drops_dockers_usage_text() {
    let fx = Fixture::new();
    fx.write("usage-after-signal", "");

    let out = fx.holo().args(["docker", "up"]).output().unwrap();

    assert_eq!(out.status.code(), Some(143), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("    Image busybox:1.36 Interrupted\n✗ interrupted by SIGTERM\n"),
        "{stderr}"
    );
    for text in ["unknown shorthand flag", "Usage:", "docker --help"] {
        assert!(!stderr.contains(text), "{text}: {stderr}");
    }
}

#[test]
fn an_interrupted_run_never_puts_back_a_leftover_staged_file() {
    for marker in ["terminate-inspect", "terminate-listing", "terminate-pull"] {
        let fx = Fixture::new();
        fx.holo().args(["docker", "config"]).assert().success();
        let read = || {
            GENERATED[..2]
                .iter()
                .map(|file| fs::read(fx.path(file)).unwrap())
                .collect::<Vec<_>>()
        };
        let old = read();
        fx.write(STAGED_AUTO, "# left by a killed run\n");
        fx.write(marker, "");

        let out = fx.holo().args(["docker", "up"]).output().unwrap();

        assert_eq!(out.status.code(), Some(143), "{marker}: {out:?}");
        assert!(!fx.path(STAGED_AUTO).exists(), "{marker}");
        assert_eq!(read(), old, "{marker}");
    }
}

#[test]
fn a_refused_up_or_down_leaves_the_generated_files_as_they_were() {
    for command in ["up", "down"] {
        assert_refusal_keeps_the_generated_files(command);
    }
}

fn assert_refusal_keeps_the_generated_files(command: &str) {
    let [auto, labels, ingress] = GENERATED;
    let networks = "stack/.compose.auto.networks.yml";
    let kept = [auto, labels, networks, ingress];
    let files = [auto, labels, networks, ingress, STAGED_AUTO];
    let fx = Fixture::new();
    fx.other_folder();
    let folder_clash = || predicate::str::contains("also use the Compose project stack");
    fx.holo()
        .args(["docker", command])
        .assert()
        .failure()
        .stderr(folder_clash());
    for file in files {
        assert!(!fx.path(file).exists(), "{command}: {file}");
    }
    let previous = files.map(|file| [b"\xff\n", file.as_bytes()].concat());
    for (file, bytes) in files.into_iter().zip(&previous) {
        fs::write(fx.path(file), bytes).unwrap();
    }
    fx.holo()
        .args(["docker", command])
        .assert()
        .failure()
        .stderr(folder_clash());
    // A leftover staged file is never put back.
    for (file, bytes) in kept.into_iter().zip(previous) {
        assert_eq!(fs::read(fx.path(file)).unwrap(), bytes, "{command}: {file}");
    }
    assert!(!fx.path(STAGED_AUTO).exists(), "{command}");
    // Without the clash, the command writes them.
    fs::remove_file(fx.path("project-containers")).unwrap();
    fx.holo().args(["docker", command]).assert().success();
    assert!(fx.read(auto).contains("./redis/compose.yml"));
    assert!(!fx.path(STAGED_AUTO).exists(), "{command}");
}

#[test]
fn a_refused_up_or_down_restores_the_former_generated_files() {
    for command in ["up", "down"] {
        let fx = Fixture::new();
        fx.other_folder();
        for file in LEGACY_GENERATED {
            fs::write(fx.path(file), [0xff, b'\n']).unwrap();
        }
        fx.holo()
            .args(["docker", command])
            .assert()
            .failure()
            .stderr(
                predicate::str::contains("also use the Compose project stack")
                    .and(predicate::str::contains("holo now writes").not()),
            );
        for file in LEGACY_GENERATED {
            assert_eq!(
                fs::read(fx.path(file)).unwrap(),
                [0xff, b'\n'],
                "{command}: {file}"
            );
        }
    }
}

#[test]
fn only_a_deploying_up_and_config_log_the_generate_line() {
    let line = "generated .compose.auto.yml for network";
    let fx = Fixture::new();
    fx.other_folder();
    for command in ["up", "down"] {
        fx.holo()
            .args(["docker", command])
            .assert()
            .failure()
            .stderr(predicate::str::contains(line).not());
    }
    fs::remove_file(fx.path("project-containers")).unwrap();
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(line));
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(line));
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains(line).not())
        .stderr(predicate::str::contains("stack is down"));
    fx.holo()
        .args(["-v", "docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains(line));
}

#[test]
fn docker_up_keeps_the_stacks_own_gone_and_unlabelled_containers() {
    let fx = Fixture::new();
    let stack = fx.path("stack").display().to_string();
    let link = fx.path("link");
    std::os::unix::fs::symlink(fx.path("stack"), &link).unwrap();
    fx.write(
        "project-containers",
        &format!(
            "c1 {stack}\nc2 {stack}/redis\nc3 {}\nc4 {}\nc5 \nc6\n",
            link.display(),
            fx.path("gone").display()
        ),
    );
    fx.holo().args(["docker", "up"]).assert().success();
    fx.holo().args(["docker", "down"]).assert().success();
    assert_eq!(fx.read("docker.log").matches(PROJECT_PS).count(), 2);
}

/// Checks that a command failed because holo cannot check a folder of the
/// stack in `root`.
fn assert_cannot_check(output: &std::process::Output, root: &Path) {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = format!(
        "cannot check the services of stack folder {}; make every folder in it \
         readable for holo, or move the folder out of the stack",
        root.display()
    );
    assert!(stderr.contains(&message), "{stderr}");
    assert!(stderr.contains("cannot read"), "{stderr}");
}

#[test]
fn docker_up_refuses_a_stack_whose_only_service_folder_is_closed() {
    let fx = Fixture::new();
    fx.write("solo/.holo-stack", "");
    fx.write("solo/redis/compose.yml", "services: {}\n");
    fx.register("solo");
    let redis = fx.path("solo/redis");
    fs::set_permissions(&redis, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&redis).is_ok() {
        // Root enters every folder.
        fs::set_permissions(&redis, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let output = fx.holo().args(["docker", "up", "solo"]).output().unwrap();
    fs::set_permissions(&redis, fs::Permissions::from_mode(0o755)).unwrap();
    assert_cannot_check(&output, &fx.path("solo"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("nothing starts"), "{stderr}");
    let log = fs::read_to_string(fx.path("docker.log")).unwrap_or_default();
    assert!(!log.contains("compose"), "{log}");
}

#[test]
fn docker_up_and_config_refuse_a_service_folder_holo_cannot_enter() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "up"]).assert().success();
    let auto = fx.read("stack/.compose.auto.yml");
    fs::remove_file(fx.path("docker.log")).unwrap();
    let redis = fx.path("stack/redis");
    fs::set_permissions(&redis, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&redis).is_ok() {
        // Root enters every folder.
        fs::set_permissions(&redis, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let outputs =
        ["config", "up"].map(|command| fx.holo().args(["docker", command]).output().unwrap());
    let auto_after = fx.read("stack/.compose.auto.yml");
    let log = fs::read_to_string(fx.path("docker.log")).unwrap_or_default();
    let down = fx.holo().args(["docker", "down"]).output().unwrap();
    fs::set_permissions(&redis, fs::Permissions::from_mode(0o755)).unwrap();
    for output in outputs {
        assert_cannot_check(&output, &fx.path("stack"));
    }
    // Only the read-only context lookup runs, no Compose command.
    assert!(!log.contains("compose"), "{log}");
    assert_eq!(auto_after, auto);
    assert!(!fx.path("stack/.compose.auto.next.yml").exists());
    assert!(down.status.success());
    assert!(fx.read("docker.log").contains(" down --remove-orphans"));
}

#[test]
fn deployment_refuses_a_dangling_required_link_before_compose() {
    let fx = Fixture::new();
    let file = fx.path("stack/redis/compose.yml");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink("../../shared.yml", &file).unwrap();
    fx.write("shared.yml", "services: {}\n");
    fx.holo().args(["docker", "config"]).assert().success();
    let auto = fx.read("stack/.compose.auto.yml");
    assert!(auto.contains("redis/compose.yml"));
    fs::remove_file(fx.path("docker.log")).unwrap();
    fs::remove_file(fx.path("shared.yml")).unwrap();

    for verb in ["up", "config"] {
        fx.holo()
            .args(["docker", verb])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "redis/compose.yml is a link to a missing target",
            ));
        assert_eq!(fx.read("stack/.compose.auto.yml"), auto);
    }
    assert!(!fx.sandbox.read_or_empty("docker.log").contains("compose"));
    fx.holo().args(["docker", "down"]).assert().success();
    assert!(fx.read("docker.log").contains(" down --remove-orphans"));
}

#[test]
fn a_dangling_required_link_precedes_the_empty_stack_check() {
    let fx = Fixture::new();
    fx.write("solo/.holo-stack", "");
    fx.register("solo");
    fs::create_dir(fx.path("solo/redis")).unwrap();
    std::os::unix::fs::symlink("missing", fx.path("solo/redis/compose.yml")).unwrap();
    fx.holo()
        .args(["docker", "up", "solo"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "redis/compose.yml is a link to a missing target",
        ));
    fx.write("solo/redis/.disabled", "");
    fx.holo()
        .args(["docker", "up", "solo"])
        .assert()
        .success()
        .stderr(predicate::str::contains("nothing starts"));
}

#[test]
fn deployment_refuses_a_dangling_service_directory_link_before_compose() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "config"]).assert().success();
    let auto = fx.read("stack/.compose.auto.yml");
    fs::remove_file(fx.path("docker.log")).unwrap();

    std::os::unix::fs::symlink("../missing", fx.path("stack/beta")).unwrap();
    for verb in ["up", "config"] {
        fx.holo()
            .args(["docker", verb])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "beta is a link to a missing target",
            ));
        assert_eq!(fx.read("stack/.compose.auto.yml"), auto);
    }
    assert!(!fx.sandbox.read_or_empty("docker.log").contains("compose"));
    fx.holo().args(["docker", "down"]).assert().success();
    assert!(fx.read("docker.log").contains(" down --remove-orphans"));

    // Also precedes the empty-stack check when only the broken dir symlink remains.
    fx.write("solo/.holo-stack", "");
    fx.register("solo");
    std::os::unix::fs::symlink("../missing", fx.path("solo/beta")).unwrap();
    fx.holo()
        .args(["docker", "up", "solo"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "beta is a link to a missing target",
        ));
}

#[test]
fn docker_up_and_down_fail_when_the_folder_listing_fails() {
    let fx = Fixture::new();
    fx.write("project-ps-fails", "");
    for command in ["up", "down"] {
        fx.holo()
            .args(["docker", command])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "could not list the containers of the Compose project stack",
            ));
    }
    let log = fx.read("docker.log");
    assert!(!log.contains(" pull") && !log.contains(" down"), "{log}");
}

#[test]
fn docker_up_and_down_skip_the_folder_check_without_a_project() {
    // No `resolved.json`: the configuration cannot be read. Then one
    // without a project name.
    for resolved in [None, Some(r#"{"services":{}}"#)] {
        let fx = Fixture::new().with_bin("ingress");
        if let Some(resolved) = resolved {
            fx.write("resolved.json", resolved);
        }
        fx.other_folder();
        fx.holo()
            .args(["docker", "up"])
            .assert()
            .success()
            .stderr(predicate::str::contains("skipping host checks"));
        fx.holo()
            .args(["docker", "down"])
            .assert()
            .success()
            .stderr(predicate::str::contains(
                "not checking the folders of the stack's Compose project",
            ));
        let log = fx.read("docker.log");
        assert!(!log.contains("ps -a --no-trunc"), "{log}");
        assert!(log.contains(" up -d") && log.contains(" down"), "{log}");
        assert!(
            log.contains("config --no-env-resolution --format json"),
            "{log}"
        );
    }
}

#[test]
fn docker_down_reads_the_project_without_env_files_when_config_fails() {
    // No `resolved.json`: `config` fails, as with a missing `env_file`.
    let fx = Fixture::new().with_bin("ingress");
    fx.write("unresolved.json", r#"{"name":"stack","services":{}}"#);
    fx.other_folder();
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("docker compose -p stack down"));
    let log = fx.read("docker.log");
    assert!(log.contains("ps -a --no-trunc"), "{log}");
    assert!(!log.contains(" down --remove-orphans"), "{log}");
    assert!(!fx.path("stack/.compose.auto.yml").exists());

    let fx = Fixture::new().with_bin("ingress");
    fx.write("unresolved.json", r#"{"name":"stack","services":{}}"#);
    let output = fx.holo().args(["docker", "down"]).output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("not checking the folders"), "{stderr}");
    assert!(fx.read("docker.log").contains(" down --remove-orphans"));
}

#[test]
fn docker_up_stops_a_run_over_several_stacks_at_the_clash() {
    let fx = Fixture::new();
    fx.write("tools/web/compose.yml", "services: {}\n");
    fx.register("tools");
    fx.other_folder();
    fx.holo().args(["docker", "up"]).assert().failure();
    let log = fx.read("docker.log");
    assert!(log.ends_with(PROJECT_PS), "{log}");
    assert_eq!(log.matches("config --format json").count(), 1, "{log}");
}

#[test]
fn the_clash_hint_names_a_set_name_and_a_registered_stack() {
    // The fake configuration names the project `stack`, not `tools`.
    let fx = Fixture::new();
    fx.write("tools/web/compose.yml", "services: {}\n");
    fx.register("tools");
    fx.other_folder();
    fx.holo()
        .args(["docker", "up", "tools"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the project name stack comes from `name:` in the stack's compose.yml or from \
             COMPOSE_PROJECT_NAME",
        ))
        .stderr(predicate::str::contains("holo stack add").not())
        .stderr(predicate::str::contains("`docker compose -p stack down`"));

    // The other folder is a registered stack of this user, whose `name:`
    // gives it the same project.
    let apps = fx.path("other/apps");
    fs::create_dir_all(&apps).unwrap();
    let apps = apps.display().to_string();
    fx.write("project-containers", &format!("c1 {apps}\n"));
    let config = format!("{}apps = \"{apps}\"\n", fx.read("config.toml"));
    fx.write("config.toml", &config);
    fx.holo()
        .args(["docker", "down", "stack"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "{apps} is the registered stack `apps`, so keep its containers"
        )))
        .stderr(predicate::str::contains("docker compose -p").not());
    assert!(!fx.read("docker.log").contains(" down"));
}

#[test]
fn docker_up_gives_the_infra_stack_its_own_hint() {
    let fx = Fixture::unregistered();
    fx.write("infra/web/compose.yml", "services: {}\n");
    fx.register("infra");
    fx.other_folder();
    fx.holo()
        .args(["docker", "up", "infra"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "only one user keeps an infra stack: unregister this one with `holo stack rm infra`",
        ))
        .stderr(predicate::str::contains("a rename doesn't help"))
        .stderr(predicate::str::contains("holo stack add").not());
}

#[test]
fn docker_never_reads_the_current_folder() {
    let fx = Fixture::unregistered();
    fx.holo()
        .current_dir(fx.path("stack/redis"))
        .args(["docker", "ls"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no stacks are registered; create one with `holo stack new <name>` or register one \
             with `holo stack add <name>`",
        ));
    for removed in [
        &["docker", "--dir", "stack", "ls"][..],
        &["docker", "ls", "--stack", "stack"],
        &["docker", "-s", "stack", "ls"],
        &["docker", "up", "--all"],
    ] {
        fx.holo().args(removed).assert().failure().code(2);
    }
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn external_plugin_receives_args_and_exit_code() {
    let fx = Fixture::new();
    fx.holo()
        .args(["hello", "a", "--flag"])
        .assert()
        .code(3)
        .stdout("hello a --flag\n");
}

#[test]
fn managed_plugins_run_before_path() {
    let fx = Fixture::new();
    fx.holo()
        .env("XDG_DATA_HOME", bins().join("managed"))
        .args(["hello", "a"])
        .assert()
        .success()
        .stdout("managed a\n");
}

#[test]
fn broken_managed_plugins_fail_with_a_way_out() {
    let fx = Fixture::new();
    fx.holo()
        .env("XDG_DATA_HOME", bins().join("managed"))
        .arg("broken")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("plugin `broken` is broken"))
        .stderr(predicate::str::contains("run `holo plugin rm broken`"));
}

#[test]
fn unknown_or_unsafe_plugin_names_fail() {
    let fx = Fixture::new();
    fx.holo()
        .arg("nope")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no built-in command, no installed plugin and no `holo-nope` on PATH",
        ));
    fx.holo()
        .arg("../default/docker")
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid command name"));
}

#[test]
fn unrunnable_plugin_reports_exec_failure_instead_of_unknown_command() {
    let fx = Fixture::new();
    let plugin_dir = fx.path("data/holo/plugins/badfmt");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("release.toml"),
        "repo = \"example/holo-badfmt\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    let bad = plugin_dir.join("holo-badfmt");
    fs::write(&bad, b"\x7fELFnot-an-elf").unwrap();
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o755)).unwrap();
    fx.holo()
        .arg("badfmt")
        .assert()
        .failure()
        .stderr(predicate::str::contains("failed to run `holo-badfmt`"))
        .stderr(predicate::str::contains("unknown command").not());
}

#[test]
fn config_set_get_list_unset_and_path() {
    let fx = Fixture::unregistered();
    fx.holo()
        .args(["config", "get", "data_dir"])
        .assert()
        .success()
        .stdout("/opt\n");
    fx.set("public_domain", "example.com");
    assert_eq!(fx.read("config.toml"), "public_domain = \"example.com\"\n");
    fx.holo()
        .env("HOLO_PUBLIC_DOMAIN", "env.example.com")
        .args(["config", "set", "public_domain", "example.com"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "HOLO_PUBLIC_DOMAIN is set in the environment and overrides the file",
        ));
    fx.write("env.toml", "APP_TOKEN = \"secret-value\"\n");
    fs::set_permissions(fx.path("env.toml"), fs::Permissions::from_mode(0o600)).unwrap();
    fx.holo()
        .args(["config", "get", "public_domain"])
        .assert()
        .success()
        .stdout("example.com\n")
        .stderr(predicate::str::contains("other users can read").not());
    fs::set_permissions(fx.path("env.toml"), fs::Permissions::from_mode(0o644)).unwrap();
    fx.holo()
        .args(["config", "get", "public_domain"])
        .assert()
        .success()
        .stderr(predicate::str::contains("other users can read"));
    fs::set_permissions(fx.path("env.toml"), fs::Permissions::from_mode(0o600)).unwrap();
    fx.holo()
        .arg("config")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "data_dir                 HOLO_DATA_DIR                 /opt (default)",
        ))
        .stdout(predicate::str::contains(
            "public_domain            HOLO_PUBLIC_DOMAIN            example.com",
        ))
        .stdout(predicate::str::contains(
            "tunnel_network           HOLO_TUNNEL_NETWORK           holo_tunnel (default)",
        ))
        .stdout(predicate::str::contains(
            "direct_network           HOLO_DIRECT_NETWORK           holo_direct (default)",
        ))
        .stdout(predicate::str::contains(
            "public_ip                HOLO_PUBLIC_IP                (unset)",
        ))
        .stdout(predicate::str::contains(
            "docker_gid               HOLO_DOCKER_GID               (unset)",
        ))
        .stdout(predicate::str::contains(
            "autoheal_label           HOLO_AUTOHEAL_LABEL           (unset)",
        ));
    fx.holo()
        .args(["config", "set", "docker_gid", "docker"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("docker_gid must be a number"));
    fx.holo()
        .args(["config", "set", "autoheal_label", "all"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("autoheal_label cannot be `all`"));
    assert_eq!(fx.read("config.toml"), "public_domain = \"example.com\"\n");
    fx.holo()
        .args(["config", "unset", "public_domain"])
        .assert()
        .success();
    fx.holo()
        .args(["config", "get", "public_domain"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("`public_domain` is not set"));
    fx.holo()
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(format!("{}\n", fx.path("config.toml").display()));
}

#[test]
fn backup_preferences_keep_the_input_and_reject_invalid_values() {
    let fx = Fixture::unregistered();
    for (key, setting) in [("backup_min_free", "100GiB"), ("backup_notify", "pushover")] {
        fx.set(key, setting);
        fx.holo()
            .args(["config", "get", key])
            .assert()
            .success()
            .stdout(format!("{setting}\n"));
    }
    let config = fx.read("config.toml");
    for invalid in ["lots", "1.5G", "16777216T"] {
        fx.holo()
            .args(["config", "set", "backup_min_free", invalid])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "K, M, G or T (optionally followed by iB)",
            ));
    }
    fx.holo()
        .args(["config", "set", "backup_notify", "email"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("only supports pushover"));
    assert_eq!(fx.read("config.toml"), config);
}

#[test]
fn config_set_never_writes_through_a_link() {
    use std::os::unix::fs::symlink;
    let fx = Fixture::unregistered();
    fx.write("target.toml", "timezone = \"UTC\"\n");
    fx.write("other.toml", "kept\n");
    // The config file is a link, and so is the old fixed temporary path.
    symlink(fx.path("target.toml"), fx.path("config.toml")).unwrap();
    symlink(fx.path("other.toml"), fx.path("config.toml.tmp")).unwrap();
    fx.set("hostname", "server-1");
    let meta = fs::symlink_metadata(fx.path("config.toml")).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(
        fx.read("config.toml"),
        "hostname = \"server-1\"\ntimezone = \"UTC\"\n"
    );
    assert_eq!(fx.read("target.toml"), "timezone = \"UTC\"\n");
    assert_eq!(fx.read("other.toml"), "kept\n");
    let leftovers: Vec<_> = fs::read_dir(fx.sandbox.root())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            Path::new(&name)
                .extension()
                .is_some_and(|ext| ext == "tmp")
                .then_some(name)
        })
        .collect();
    assert_eq!(leftovers, ["config.toml.tmp"]);
}

#[test]
fn config_rejects_invalid_values_and_keys() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "set", "public_ip", "not-an-ip"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("public_ip must be an IP address"));
    fx.holo()
        .args(["config", "set", "nope", "x"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value 'nope'"));
    fx.write("config.toml", "bogus = 1\n");
    fx.holo()
        .args(["docker", "ls"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown key `bogus`"));
}

#[test]
fn docker_receives_preferences_and_environment_overrides_them() {
    let fx = Fixture::new();
    fx.set("public_domain", "example.com");
    fx.set("lan_ip", "192.0.2.10");
    fx.set("backup_remote", "holo_backup:");
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(
        fx.read("docker.env"),
        "HOLO_BACKUP_KEEP_LOCAL=1\nHOLO_BACKUP_KEEP_REMOTE=14\n\
         HOLO_BACKUP_REMOTE=holo_backup:\n\
         HOLO_BACKUP_VERIFY_DATA=rotate/20\nHOLO_BACKUP_VERIFY_DAYS=7\nHOLO_CONFIG="
            .to_owned()
            + &fx.path("config.toml").display().to_string()
            + "\nHOLO_DATA_DIR=/opt\nHOLO_DIRECT_NETWORK=holo_direct\nHOLO_DOCKER_NETWORK=holo\n\
               HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default\n\
               HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass\n\
               HOLO_LAN_IP=192.0.2.10\nHOLO_PUBLIC_DOMAIN=example.com\n\
               HOLO_TEMPLATE_REPOS=l3uddz/holo-templates\nHOLO_TUNNEL_NETWORK=holo_tunnel\n"
    );
    fx.holo()
        .env("HOLO_PUBLIC_DOMAIN", "override.test")
        .args(["docker", "config"])
        .assert()
        .success();
    assert!(
        fx.read("docker.env")
            .contains("HOLO_PUBLIC_DOMAIN=override.test\n")
    );
}

#[test]
fn stacks_dir_defaults_to_holo_in_the_home_folder() {
    let fx = Fixture::new();
    let home = fx.path("home");
    let default = format!("{}/holo", home.display());
    fx.holo()
        .env("HOME", &home)
        .arg("config")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "stacks_dir               HOLO_STACKS_DIR               {default} (default)"
        )));
    fx.holo()
        .env("HOME", &home)
        .args(["docker", "config"])
        .assert()
        .success();
    let exports = fx.read("docker.env");
    assert!(exports.contains(&format!("HOLO_STACKS_DIR={default}\n")));
    assert!(exports.contains(&format!(
        "HOLO_BACKUP_DIR={}/holo-backups\n",
        home.display()
    )));
    // Without HOME it has no value, and nothing fails.
    fx.holo()
        .args(["config", "get", "stacks_dir"])
        .assert()
        .failure();
    fx.holo()
        .env("HOME", &home)
        .args(["config", "set", "stacks_dir", "stacks"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "stacks_dir must be an absolute path",
        ));
}

#[test]
fn docker_up_creates_bind_mounts_inside_the_data_dir_only() {
    let fx = Fixture::new();
    let data = fx.path("data");
    fx.set("data_dir", data.to_str().unwrap());
    // The step lists the path it created, then closes with the counts.
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "\n→ ensuring bind-mount paths under {0} exist\n    created {0}/a\n\
             ✓ bind-mount paths ready: 1 created, 0 existed\n",
            data.display()
        )));
    assert!(data.join("a").is_dir());
    assert!(!fx.path("outside").exists());
    // The next run finds it.
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "\n    exists  {}/a\n✓ bind-mount paths ready: 0 created, 1 existed\n",
            data.display()
        )));
}

#[test]
fn docker_up_fails_when_bind_mount_parent_denies_permission() {
    let fx = Fixture::new();
    let data = fx.path("data");
    fs::create_dir_all(&data).unwrap();
    fx.set("data_dir", data.to_str().unwrap());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::symlink_metadata(data.join("a"))
        .err()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let output = fx.holo().args(["docker", "up"]).output().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("failed to inspect"), "{stderr}");
}

#[test]
fn docker_down_warns_about_secondary_override_removal_errors() {
    let fx = Fixture::new();
    fx.write("down-fails", "");
    let blocked = fx.path("stack/.compose.auto.ingress.yml");
    fs::create_dir_all(blocked.join("keep")).unwrap();
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "could not remove generated override files",
        ));
}

#[test]
fn docker_up_notes_a_stack_without_bind_mounts_in_the_data_dir() {
    let fx = ingress_fixture("{}");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "\n· no bind-mount paths under /opt\n",
        ))
        .stderr(predicate::str::contains("ensuring bind-mount paths").not());
}

#[test]
fn docker_up_creates_private_data_dirs_and_keeps_existing_ones() {
    let fx = Fixture::new();
    let data = fx.path("srv");
    fx.set("data_dir", data.to_str().unwrap());
    // The fake `docker` binds `$HOLO_DATA_DIR/a`.
    fx.holo_with_umask("002")
        .args(["docker", "up"])
        .assert()
        .success();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&data.join("a")), 0o750);
    assert_eq!(mode(&data), 0o750);

    fs::set_permissions(data.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    fx.holo_with_umask("002")
        .args(["docker", "up"])
        .assert()
        .success();
    assert_eq!(mode(&data.join("a")), 0o755);
}

#[test]
fn verbosity_flags_adjust_logging() {
    let fx = Fixture::new();
    let output = fx.holo().args(["docker", "config"]).output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.ends_with("\n✓ configuration is valid\n"), "{stderr}");
    assert!(!stderr.contains("running `docker"), "{stderr}");
    // No level names and no colour codes at the default level.
    assert!(!stderr.contains('\x1b'), "{stderr}");
    for line in stderr.lines() {
        let level = ["INFO", "WARN", "ERROR"]
            .iter()
            .any(|level| line.trim_start().starts_with(level));
        assert!(!level, "{stderr}");
    }
    fx.holo()
        .args(["-v", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("running `docker compose"))
        .stderr(predicate::str::contains(" INFO "))
        .stderr(predicate::str::contains("DEBUG "));
    fx.holo()
        .args(["-vv", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("with HOLO_DATA_DIR=/opt"));
    fx.holo()
        .args(["-q", "docker", "config"])
        .assert()
        .success()
        .stderr("");
}

#[test]
fn plugins_receive_preferences_and_log_level() {
    let fx = Fixture::new();
    fx.set("hostname", "box");
    fx.holo()
        .arg("vars")
        .assert()
        .success()
        .stdout("info box /opt\n");
    fx.holo()
        .args(["-vv", "vars"])
        .assert()
        .success()
        .stdout("trace box /opt\n");
}

#[test]
fn resolved_compose_config_never_reaches_the_output() {
    let fx = Fixture::new();
    fx.holo()
        .args(["-vv", "docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("json-s3cret").not())
        .stderr(predicate::str::contains("json-s3cret").not());
}

#[test]
fn flags_after_the_plugin_name_go_to_the_plugin() {
    Fixture::new()
        .holo()
        .args(["hello", "-v", "--help"])
        .assert()
        .code(3)
        .stdout("hello -v --help\n");
}

#[test]
fn plugin_killed_by_a_signal_exits_with_128_plus_signal() {
    Fixture::new().holo().arg("killed").assert().code(128 + 15);
}

fn assert_foreground_exit(args: &[&str], code: i32) {
    let fx = Fixture::new().with_bin("foreground");
    for signal in ["INT", "QUIT"] {
        // Keep the signal sent by the child inside this command's group.
        let mut cmd = fx.std_holo();
        cmd.process_group(0)
            .env("HOLO_TEST_SIGNAL", signal)
            .args(args);
        Command::from_std(cmd)
            .timeout(Duration::from_secs(10))
            .assert()
            .code(code)
            .stdout("cleaned\n");
    }
}

#[test]
fn foreground_plugin_handles_terminal_interrupts() {
    assert_foreground_exit(&["trap"], 7);
}

#[test]
fn foreground_children_keep_inherited_ignores_per_signal() {
    let fx = Fixture::new().with_bin("foreground");
    for (ignored, handled) in [("INT", "QUIT"), ("QUIT", "INT")] {
        for args in [
            &["trap"][..],
            &["docker", "exec", "-T", "redis", "--", "date"],
        ] {
            let mut cmd = fx.holo_after(&format!("ulimit -c 0 && trap '' {ignored}"));
            cmd.process_group(0)
                .env("HOLO_TEST_IGNORED", ignored)
                .env("HOLO_TEST_SIGNAL", handled)
                .args(args);
            Command::from_std(cmd)
                .timeout(Duration::from_secs(10))
                .assert()
                .code(7)
                .stdout("survived\ncleaned\n");
        }
    }
}

#[test]
fn foreground_logs_handles_terminal_interrupts() {
    assert_foreground_exit(&["docker", "logs", "-f", "redis"], 0);
}

#[test]
fn foreground_exec_handles_terminal_interrupts() {
    assert_foreground_exit(&["docker", "exec", "-T", "redis", "--", "date"], 7);
}

#[test]
fn relative_config_path_is_saved_in_the_current_directory() {
    let fx = Fixture::new();
    fx.holo()
        .env("HOLO_CONFIG", "holo.toml")
        .args(["config", "set", "hostname", "box"])
        .assert()
        .success();
    assert_eq!(fx.read("elsewhere/holo.toml"), "hostname = \"box\"\n");
}

#[test]
fn docker_up_creates_an_overridden_network_by_exact_name() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "up"]).assert().success();
    fx.holo()
        .env("HOLO_DOCKER_NETWORK", "hol")
        .args(["docker", "up"])
        .assert()
        .success();
    // `hol_stack` is not `holo_stack`; only an exact name counts.
    assert_eq!(fx.read("networks"), "holo_stack\nhol_stack\n");
    assert!(
        fx.read("stack/.compose.auto.yml")
            .contains("    name: \"hol_stack\"\n")
    );
}

#[test]
fn docker_up_fails_without_creating_a_network_when_docker_is_unreachable() {
    let fx = Fixture::new().with_bin("no-daemon");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("network ls"));
    assert!(!fx.read("docker.log").contains("network create"));
}

#[test]
fn docker_labels_every_service_with_the_stack_name() {
    let fx = Fixture::new();
    fx.write(
        GENERATED[1],
        "services:\n  removed:\n    labels:\n      holo.managed: \"true\"\n",
    );
    fx.holo().args(["docker", "config"]).assert().success();
    let labels = fx.read("stack/.compose.auto.labels.yml");
    for service in ["cloudflared", "redis"] {
        assert!(
            labels.contains(&format!("  \"{service}\":\n    labels:\n")),
            "{labels}"
        );
    }
    assert_eq!(
        labels.matches("holo.managed: \"true\"").count(),
        2,
        "{labels}"
    );
    assert_eq!(
        labels.matches("holo.stack: \"stack\"").count(),
        2,
        "{labels}"
    );
    assert!(!labels.contains("removed"), "{labels}");
    let log = fx.read("docker.log");
    assert!(
        log.contains("compose -f .compose.auto.next.yml --profile * config --services\n"),
        "{log}"
    );
}

/// A fixture whose fake `docker` resolves `services`, with `autoheal_label`
/// set to `autoheal`.
fn autoheal_fixture(services: &str) -> Fixture {
    let fx = Fixture::new().with_bin("ingress");
    fx.write(
        "resolved.json",
        &format!("{{\"name\":\"stack\",\"services\":{services}}}"),
    );
    fx.set("autoheal_label", "autoheal");
    fx
}

#[test]
fn docker_labels_every_service_for_autoheal() {
    let fx = autoheal_fixture(r#"{"redis":{"labels":{"other":"x"}},"web":{}}"#);
    fx.holo().args(["docker", "config"]).assert().success();
    fx.write("docker.log", "");
    fx.write(
        "resolved-with-labels.json",
        r#"{"name":"stack","services":{"redis":{"labels":{"autoheal":"true","other":"x"}},"web":{"labels":{"autoheal":"true"}}}}"#,
    );
    fx.holo().args(["docker", "config"]).assert().success();
    let labels = fx.read("stack/.compose.auto.labels.yml");
    assert_eq!(
        labels.matches("\"autoheal\": \"true\"").count(),
        2,
        "{labels}"
    );
    assert_eq!(labels.matches("holo.managed").count(), 2, "{labels}");
    let log = fx.read("docker.log");
    assert!(
        log.contains("compose -f .compose.auto.next.yml --profile * config --format json\n"),
        "{log}"
    );
    assert!(!log.contains("config --services"), "{log}");
}

#[test]
fn docker_never_shows_the_listing_for_autoheal() {
    // The fake prints a resolved secret and a diagnostic quoting it.
    let fx = Fixture::new();
    fx.set("autoheal_label", "autoheal");
    for args in [&["docker", "config"][..], &["-vv", "docker", "config"]] {
        let out = fx.holo().args(args).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert!(!stderr.contains("json-s3cret"), "{stderr}");
    }
    assert!(
        fx.read("stack/.compose.auto.labels.yml")
            .contains("\"autoheal\": \"true\"")
    );
}

#[test]
fn docker_leaves_autoheal_off_for_a_service_that_sets_the_label() {
    let fx = autoheal_fixture(
        r#"{"redis":{"labels":{"autoheal":"false"}},"web":{"labels":{"holo.port":"80"}}}"#,
    );
    fx.holo().args(["docker", "config"]).assert().success();
    let labels = fx.read("stack/.compose.auto.labels.yml");
    let redis = labels.split("\"web\":").next().unwrap();
    assert!(!redis.contains("autoheal"), "{labels}");
    assert_eq!(labels.matches("\"autoheal\":").count(), 1, "{labels}");
    assert!(labels.ends_with("    \"autoheal\": \"true\"\n"), "{labels}");
}

#[test]
fn docker_skips_labels_when_services_cannot_be_listed() {
    let fx = Fixture::new().with_bin("failing-pull");
    fx.write("stack/.compose.auto.labels.yml", "stale");
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains("not labelling containers"));
    assert!(!fx.path("stack/.compose.auto.labels.yml").exists());
    let log = fx.read("docker.log");
    assert!(
        log.contains(
            "compose -f .compose.auto.next.yml --profile * config --services\n\
             compose -f .compose.auto.next.yml config --services\n"
        ),
        "{log}"
    );
    assert!(
        log.ends_with(concat!(
            "compose -f .compose.auto.yml down --remove-orphans\n",
            sweep!()
        )),
        "{log}"
    );
}

#[test]
fn docker_removes_the_labels_file_when_no_services_are_listed() {
    let fx = autoheal_fixture("{}");
    fx.write(GENERATED[1], "stale");

    fx.holo().args(["docker", "config"]).assert().success();

    assert!(!fx.path(GENERATED[1]).exists());
}

#[test]
fn docker_keeps_the_auto_and_labels_pair_when_a_signal_stops_service_listing() {
    let fx = Fixture::new();
    let [auto, labels, _] = GENERATED;
    fx.write(
        "stack/redis/compose.yml",
        "services:\n  redis:\n    image: redis:7\n",
    );
    fx.write(
        "stack/cloudflared/compose.yml",
        "services:\n  cloudflared:\n    image: alpine:3\n",
    );
    fx.holo().args(["docker", "config"]).assert().success();
    let old_auto = fx.read(auto);
    let old_labels = fx.read(labels);
    assert!(old_auto.contains("./redis/compose.yml"));
    assert!(old_labels.contains("\"redis\":"));

    // Disabling redis leaves the old include readable until publication.
    fx.write("stack/redis/.disabled", "");
    fx.write("terminate-listing", "");
    fx.write("docker.log", "");

    fx.holo()
        .args(["docker", "config"])
        .assert()
        .code(143)
        .stderr(predicate::eq("✗ interrupted by SIGTERM\n"));
    let log = fx.read("docker.log");
    assert!(
        log.ends_with("compose -f .compose.auto.next.yml --profile * config --services\n"),
        "{log}"
    );
    assert_eq!(fx.read(auto), old_auto);
    assert_eq!(fx.read(labels), old_labels);
    assert!(!fx.path(STAGED_AUTO).exists());
}

/// Ends the fake if an assertion fails before holo sends its second signal.
struct SlowDocker(rustix::process::Pid);

impl Drop for SlowDocker {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = rustix::process::kill_process(self.0, rustix::process::Signal::KILL);
        }
    }
}

fn slow_docker_listing(fx: &Fixture, verb: &str) -> (Running, SlowDocker) {
    fx.write("slow-listing", "");
    fx.write("docker.log", "");

    let stderr = fx.path("docker-stderr");
    let child = fx
        .std_holo()
        .args(["docker", verb])
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let running = Running { child, stderr };
    let deadline = Instant::now() + CHILD_TIMEOUT;
    while !fx.path("listing-ready").is_file() {
        assert!(
            Instant::now() < deadline,
            "listing did not start: {}",
            running.stderr()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = fx.read("docker-pid").trim().parse().unwrap();
    (
        running,
        SlowDocker(rustix::process::Pid::from_raw(pid).unwrap()),
    )
}

fn wait_for_docker_signal(fx: &Fixture, expected: &str) {
    let deadline = Instant::now() + CHILD_TIMEOUT;
    while !fs::read_to_string(fx.path("docker-signals")).is_ok_and(|text| text.contains(expected)) {
        assert!(
            Instant::now() < deadline,
            "Docker did not receive {expected}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn docker_interrupting_a_listing_stops_the_child_and_skips_the_fallback() {
    use rustix::process::Signal;

    // Ctrl-C targets the foreground process group. HUP here targets holo alone.
    for (verb, signal, name, code) in [
        ("config", Signal::INT, "INT", 130),
        ("down", Signal::HUP, "HUP", 129),
    ] {
        assert_interrupted_listing(verb, signal, name, code);
    }
}

fn assert_interrupted_listing(verb: &str, signal: rustix::process::Signal, name: &str, code: i32) {
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal, kill_process, kill_process_group, test_kill_process};

    let fx = Fixture::new();
    fx.holo().args(["docker", "config"]).assert().success();
    let old_labels = fx.read(GENERATED[1]);
    let (mut holo, docker) = slow_docker_listing(&fx, verb);
    let holo_pid = Pid::from_child(&holo.child);
    if signal == Signal::INT {
        kill_process_group(holo_pid, signal).unwrap();
    } else {
        kill_process(holo_pid, signal).unwrap();
    }
    wait_for_docker_signal(&fx, name);
    fx.write("release-listing", "");

    let status = holo.exit_status(Instant::now() + CHILD_TIMEOUT);
    assert_eq!(status.code(), Some(code), "{}", holo.stderr());
    assert_eq!(holo.stderr(), format!("✗ interrupted by SIG{name}\n"));
    assert_eq!(test_kill_process(docker.0), Err(Errno::SRCH));
    assert_eq!(fx.read("docker-signals"), format!("{name}\n"));
    assert_eq!(fx.read(GENERATED[1]), old_labels);
    assert!(!fx.path(STAGED_AUTO).exists());
    assert_eq!(
        fx.read("docker.log"),
        "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n"
    );
}

#[test]
fn docker_a_second_signal_forces_exit_while_the_child_is_still_running() {
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal, kill_process, test_kill_process};

    let fx = Fixture::new();
    let (mut holo, docker) = slow_docker_listing(&fx, "up");
    let holo_pid = Pid::from_child(&holo.child);
    kill_process(holo_pid, Signal::TERM).unwrap();
    wait_for_docker_signal(&fx, "TERM");
    assert!(holo.child.try_wait().unwrap().is_none());
    assert!(test_kill_process(docker.0).is_ok());

    // The child does not finish on its own. A repeated signal must still
    // force holo to exit and end the child group.
    kill_process(holo_pid, Signal::TERM).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    assert_eq!(holo.exit_status(deadline).code(), Some(143));
    assert!(
        holo.stderr()
            .ends_with("✗ interrupted by SIGTERM; stopped at once\n"),
        "{}",
        holo.stderr()
    );
    while test_kill_process(docker.0) != Err(Errno::SRCH) {
        assert!(
            Instant::now() < deadline,
            "Docker survived the second signal"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// holo's command thread can wait on a full stderr pipe while it shows
// Docker's output. A second signal must still end holo.
#[test]
fn docker_a_second_signal_exits_while_stderr_is_full() {
    use rustix::process::{Pid, Signal, kill_process};

    let fx = Fixture::new();
    fx.write("flood-pull", "");
    let (_unread, stderr) = std::io::pipe().unwrap();
    let mut holo = fx
        .std_holo()
        .args(["docker", "up"])
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + CHILD_TIMEOUT;
    while !fx.path("docker-pid").is_file() {
        assert!(Instant::now() < deadline, "pull did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Let the output fill the pipe.
    std::thread::sleep(Duration::from_millis(200));
    let holo_pid = Pid::from_child(&holo);
    kill_process(holo_pid, Signal::TERM).unwrap();
    wait_for_docker_signal(&fx, "TERM");
    kill_process(holo_pid, Signal::TERM).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = holo.try_wait().unwrap() {
            assert_eq!(status.code(), Some(143));
            break;
        }
        if Instant::now() > deadline {
            let _ = holo.kill();
            panic!("holo did not exit with a full stderr");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn docker_replaces_leftover_staging_and_drops_removed_services_from_both_files() {
    let fx = Fixture::new();
    let [auto, labels, _] = GENERATED;
    fx.holo().args(["docker", "config"]).assert().success();
    fx.write("stack/redis/.disabled", "");
    fx.write(STAGED_AUTO, "stale data");
    fx.write("service-list", "cloudflared\n");
    fx.write("docker.log", "");

    fx.holo().args(["docker", "config"]).assert().success();

    assert!(!fx.read(auto).contains("redis"));
    assert!(!fx.read(labels).contains("redis"));
    assert!(fx.read(auto).contains("./cloudflared/compose.yml"));
    assert!(fx.read(labels).contains("\"cloudflared\":"));
    assert!(!fx.path(STAGED_AUTO).exists());
    assert_eq!(
        fx.read("docker.log")
            .matches(".compose.auto.next.yml")
            .count(),
        1
    );
}

#[test]
fn docker_cleans_up_staging_when_preparing_labels_fails() {
    let fx = Fixture::new();
    fx.write(GENERATED[0], "# old auto\n");
    fs::create_dir(fx.path(GENERATED[1])).unwrap();

    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("failed to replace")
                .and(predicate::str::contains(GENERATED[1])),
        );

    assert_eq!(fx.read(GENERATED[0]), "# old auto\n");
    assert!(!fx.path(STAGED_AUTO).exists());
}

#[test]
fn docker_restores_labels_and_cleans_up_staging_when_the_auto_rename_fails() {
    let fx = Fixture::new();
    let [auto, labels, _] = GENERATED;
    fs::create_dir(fx.path(auto)).unwrap();
    fx.write(labels, "# old labels\n");

    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("failed to replace").and(predicate::str::contains(auto)));

    assert_eq!(fx.read(labels), "# old labels\n");
    assert!(!fx.path(STAGED_AUTO).exists());
}

#[test]
fn network_names_are_not_treated_as_patterns() {
    let fx = Fixture::new();
    fx.write("networks", "neta1_stack\n");
    fx.holo()
        .env("HOLO_DOCKER_NETWORK", "net.1")
        .args(["docker", "up"])
        .assert()
        .success();
    assert_eq!(fx.read("networks"), "neta1_stack\nnet.1_stack\n");
}

/// Registers a second stack, `other`, with one service, next to the
/// fixture's `stack`.
fn with_two_registered_stacks(fx: &Fixture) {
    fx.write("other/web/compose.yml", "services: {}\n");
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("other"))
        .args(["--name", "second"])
        .assert()
        .success();
}

#[test]
fn stack_add_ls_and_rm_manage_the_registry() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);

    let config = fx.read("config.toml");
    assert!(config.contains("[stacks]\n"), "{config}");
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!(
            "enabled   second  {}\nenabled   stack   {}\n",
            fx.path("other").display(),
            fx.path("stack").display()
        ));

    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("stack"))
        .args(["--name", "other-name"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already registered as `stack`"));
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.sandbox.root())
        .assert()
        .failure()
        .stderr(predicate::str::contains("is not a stack"));

    // An unrelated folder whose subfolder holds no compose.yml is no stack.
    fs::create_dir_all(fx.path("notes/drafts")).unwrap();
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("notes"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("holo stack new <name>"));
    // A new stack with only its marker counts.
    fs::create_dir_all(fx.path("media")).unwrap();
    fs::write(fx.path("media/.holo-stack"), "").unwrap();
    for relative in [".", "..", "./media", "../media", "stack/../media"] {
        fx.holo()
            .args(["stack", "add", relative])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "give a stack name in stacks_dir or an absolute path, such as /srv/media",
            ));
    }
    fx.holo().args(["stack", "add"]).assert().failure().code(2);
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("media"))
        .assert()
        .success()
        .stderr(predicate::str::contains("registered stack `media`"));

    fx.holo().args(["stack", "rm", "second"]).assert().success();
    fx.holo()
        .args(["stack", "rm", "second"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no stack named `second`"));
    assert!(fx.path("other/web/compose.yml").is_file());
}

#[test]
fn docker_takes_registered_stacks_as_words() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    let ls = |stacks: &[&str]| {
        let mut cmd = fx.holo();
        cmd.args(["docker", "ls"]).args(stacks);
        cmd.assert()
    };
    ls(&["second"]).success().stdout("enabled   web\n");
    ls(&["second", "second"])
        .success()
        .stdout("enabled   web\n");
    ls(&[]).success().stdout(
        "enabled   second/web\nenabled   stack/cloudflared\n\
         disabled  stack/plex\nenabled   stack/redis\n",
    );
    ls(&["stack", "second"]).success().stdout(
        "enabled   stack/cloudflared\ndisabled  stack/plex\n\
         enabled   stack/redis\nenabled   second/web\n",
    );
    ls(&["second", "nosuch"])
        .failure()
        .stdout("")
        .stderr(predicate::str::contains(
            "no stack named `nosuch` is registered (registered: second, stack)",
        ));
}

#[test]
fn docker_up_all_deploys_each_registered_stack() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("stack second"))
        .stderr(predicate::str::contains("stack stack"));
    assert_eq!(
        fx.read("docker.log")
            .matches(" up -d --remove-orphans")
            .count(),
        2
    );
    assert!(fx.path("other/.compose.auto.yml").is_file());
    assert!(fx.path("stack/.compose.auto.yml").is_file());
}

#[test]
fn docker_up_and_config_skip_a_disabled_stack_and_down_still_runs_it() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo()
        .args(["stack", "disable", "second"])
        .assert()
        .success();
    let skipped = "skipping stack `second`: it is disabled; run `holo stack enable second` to \
                   include it";
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("stack second"))
        .stderr(predicate::str::contains(skipped));
    assert_eq!(
        fx.read("docker.log")
            .matches(" up -d --remove-orphans")
            .count(),
        1
    );
    assert!(!fx.path("other/.compose.auto.yml").exists());
    assert!(fx.path("stack/.compose.auto.yml").is_file());

    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(skipped));
    assert!(!fx.path("other/.compose.auto.yml").exists());

    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.holo().args(["docker", "down"]).assert().success();
    assert_eq!(fx.read("docker.log").matches(" down").count(), 2);

    fx.holo()
        .args(["stack", "enable", "second"])
        .assert()
        .success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.holo().args(["docker", "up"]).assert().success();
    assert_eq!(
        fx.read("docker.log")
            .matches(" up -d --remove-orphans")
            .count(),
        2
    );
}

#[test]
fn a_named_disabled_stack_is_refused_by_up_and_noted_by_config_and_ls() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo()
        .args(["stack", "disable", "second"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "up", "stack", "second"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "stack `second` is disabled; run `holo stack enable second` first",
        ));
    assert!(!fx.path("docker.log").exists());

    let noted = "stack `second` is disabled; `holo docker up` skips it";
    fx.holo()
        .args(["docker", "config", "second"])
        .assert()
        .success()
        .stderr(predicate::str::contains(noted));
    assert!(fx.path("other/.compose.auto.yml").is_file());
    fx.holo()
        .args(["docker", "ls", "second"])
        .assert()
        .success()
        .stdout("disabled  web\n")
        .stderr(predicate::str::contains(noted));
    fx.holo()
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("disabled  second/web\n"))
        .stdout(predicate::str::contains("enabled   stack/"))
        .stderr(predicate::str::contains(noted));
    fx.holo()
        .args(["docker", "down", "second"])
        .assert()
        .success();
    assert_eq!(fx.read("docker.log").matches(" down").count(), 1);
}

#[test]
fn toggling_a_service_of_a_disabled_stack_names_stack_enable() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo()
        .args(["stack", "disable", "second"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "disable", "second/web"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "second/web disabled; stack `second` is disabled, so run `holo stack enable second`, \
             then `holo docker up second`, to apply",
        ));
    fx.holo()
        .args(["docker", "disable", "second/web"])
        .assert()
        .success()
        .stderr(predicate::str::contains("second/web is already disabled"))
        .stderr(predicate::str::contains(
            "stack `second` is disabled; `holo docker up` skips it",
        ));
    fx.holo()
        .args(["stack", "enable", "second"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "enable", "second/web"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "second/web enabled; run `holo docker up second` to apply",
        ));
    assert!(!fx.path("docker.log").exists());
}

/// The order in which a `holo docker` command run on `fx` announces the
/// stacks `apps`, `infra` and `media`.
fn stack_order(fx: &Fixture, args: &[&str]) -> Vec<&'static str> {
    let out = fx.holo().args(args).assert().success();
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    let mut found: Vec<(usize, &'static str)> = ["apps", "infra", "media"]
        .into_iter()
        .filter_map(|name| stderr.find(&format!("stack {name}\n")).map(|at| (at, name)))
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, name)| name).collect()
}

#[test]
fn a_run_over_several_stacks_lists_the_networks_once_at_the_end() {
    let fx = Fixture::unregistered();
    for (stack, service) in [("apps", "web"), ("media", "plex")] {
        fx.write(&format!("{stack}/{service}/compose.yml"), "services: {}\n");
        fx.register(stack);
    }
    for command in ["up", "down"] {
        fx.write("docker.log", "");
        fx.holo().args(["docker", command]).assert().success();
        let log = fx.read("docker.log");
        assert_eq!(log.matches(sweep!()).count(), 1, "{command}: {log}");
        assert!(log.ends_with(sweep!()), "{command}: {log}");
    }
}

#[test]
fn infra_runs_first_on_up_and_last_on_down() {
    let fx = Fixture::unregistered();
    for (stack, service) in [("apps", "web"), ("infra", "caddy"), ("media", "plex")] {
        fx.write(&format!("{stack}/{service}/compose.yml"), "services: {}\n");
        fx.register(stack);
    }
    for args in [&["docker", "up"][..], &["docker", "config"]] {
        assert_eq!(
            stack_order(&fx, args),
            ["infra", "apps", "media"],
            "{args:?}"
        );
    }
    assert_eq!(
        stack_order(&fx, &["docker", "down"]),
        ["apps", "media", "infra"]
    );
    assert_eq!(
        stack_order(&fx, &["docker", "down", "infra", "media"]),
        ["infra", "media"]
    );
    fx.holo()
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout("enabled   infra/caddy\nenabled   apps/web\nenabled   media/plex\n");
}

/// `holo docker <command> <address>` run outside every stack.
fn at_address(fx: &Fixture, command: &str, address: &str) -> assert_cmd::assert::Assert {
    fx.holo().args(["docker", command, address]).assert()
}

#[test]
fn a_service_is_found_by_name_in_any_registered_stack() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    at_address(&fx, "disable", "web")
        .success()
        .stderr(predicate::str::contains(
            "second/web disabled; run `holo docker up second` to apply",
        ));
    assert!(fx.path("other/web/.disabled").is_file());
    for address in ["web", "second/web"] {
        at_address(&fx, "enable", address)
            .success()
            .stderr(predicate::str::contains("second/web enabled"));
        at_address(&fx, "disable", address).success();
    }
    at_address(&fx, "enable", "stack/web")
        .failure()
        .stderr(predicate::str::contains("no service named"));
    at_address(&fx, "enable", "second/app/web")
        .failure()
        .stderr(predicate::str::contains("use <name> or <stack>/<name>"));
}

#[test]
fn an_address_must_name_one_service_of_a_known_stack() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.write("other/redis/compose.yml", "services: {}\n");
    at_address(&fx, "disable", "redis")
        .failure()
        .stderr(predicate::str::contains(
            "`redis` is ambiguous: use one of second/redis, stack/redis",
        ));
    at_address(&fx, "disable", "nosuch/redis")
        .failure()
        .stderr(predicate::str::contains(
            "no stack named `nosuch` is registered (registered: second, stack)",
        ));
    at_address(&fx, "disable", "a/lib/redis")
        .failure()
        .stderr(predicate::str::contains("<name> or <stack>/<name>"));
    assert!(!fx.path("stack/redis/.disabled").exists());
    at_address(&fx, "disable", "stack/redis").success();
    assert!(fx.path("stack/redis/.disabled").is_file());
}

#[test]
fn a_stack_that_cannot_be_read_is_named_when_nothing_is_found() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fs::remove_dir_all(fx.path("other")).unwrap();
    at_address(&fx, "disable", "web")
        .failure()
        .stderr(predicate::str::contains(
            "no service named `web` in the registered stacks, and holo could not read the \
             stack second",
        ));
    at_address(&fx, "disable", "redis").success();
}

#[test]
fn docker_new_creates_a_service_that_holo_then_deploys() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "new", "whoami", "--image", "traefik/whoami:v1.10"])
        .assert()
        .success()
        .stderr(predicate::str::contains("created"));
    let compose = fx.read("stack/whoami/compose.yml");
    assert!(
        compose.contains("image: \"traefik/whoami:v1.10\""),
        "{compose}"
    );

    fx.holo()
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("enabled   whoami\n"));
    fx.holo()
        .args(["docker", "new", "whoami", "--image", "nginx"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists"));
    fx.holo()
        .args(["docker", "new", "web_ui", "--image", "nginx"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("must be a lowercase DNS label"));
    assert!(!fx.path("stack/web_ui").exists());
}

#[test]
fn up_all_stops_at_a_moved_stack_after_earlier_stacks() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fs::rename(fx.path("stack"), fx.path("moved")).unwrap();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("registered stack `stack`"));
    // `second` (at other/) comes first and was processed.
    assert!(fx.path("other/.compose.auto.yml").is_file());
}

/// `holo` with `HOME` set to `home` in the fixture.
fn holo_at_home(fx: &Fixture) -> Command {
    let mut cmd = fx.holo();
    cmd.env("HOME", fx.path("home"));
    cmd
}

#[test]
fn stack_new_creates_and_registers_a_stack_in_stacks_dir() {
    let fx = Fixture::unregistered();
    let root = fx.path("home/holo/media");
    holo_at_home(&fx)
        .args(["stack", "new", "media"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "created and registered stack `media` at {}",
            root.display()
        )))
        .stderr(predicate::str::contains(
            "holo docker new media/<service> --image <image>",
        ));
    let entries: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [".holo-stack"]);
    holo_at_home(&fx)
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!("enabled   media  {}\n", root.display()));
    holo_at_home(&fx)
        .args(["docker", "new", "media/web", "--image", "example/web"])
        .assert()
        .success();
    assert!(root.join("web/compose.yml").is_file());

    // An explicit stacks_dir wins over HOME.
    fx.set("stacks_dir", &fx.path("srv").display().to_string());
    holo_at_home(&fx)
        .args(["stack", "new", "edge"])
        .assert()
        .success();
    assert!(fx.path("srv/edge/.holo-stack").is_file());
}

#[test]
fn stack_new_refuses_and_leaves_nothing_behind() {
    let fx = Fixture::unregistered();
    fs::create_dir_all(fx.path("home/holo/dir")).unwrap();
    fx.write("home/holo/file", "");
    std::os::unix::fs::symlink(fx.path("gone"), fx.path("home/holo/link")).unwrap();
    for name in ["dir", "file", "link"] {
        holo_at_home(&fx)
            .args(["stack", "new", name])
            .assert()
            .failure()
            .stderr(predicate::str::contains("already exists"))
            .stderr(predicate::str::contains(format!("holo stack add {name}")));
    }
    assert!(!fx.path("gone").exists());
    assert!(!fx.path("home/holo/dir/.holo-stack").exists());

    // The fixture's stack, at stack/, is Compose project `stack`.
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("stack"))
        .args(["--name", "media"])
        .assert()
        .success();
    let refused = [
        ("media", "a stack named `media` is already registered"),
        ("stack", "is already Compose project `stack`"),
        ("Media", "must start with a lowercase letter or digit"),
    ];
    for (name, error) in refused {
        holo_at_home(&fx)
            .args(["stack", "new", name])
            .assert()
            .failure()
            .stderr(predicate::str::contains(error));
        assert!(!fx.path("home/holo").join(name).exists(), "{name}");
    }
    fx.holo()
        .args(["stack", "new", "web"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "set it with `holo config set stacks_dir <dir>`",
        ));
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!("enabled   media  {}\n", fx.path("stack").display()));
}

#[test]
fn stack_new_refuses_to_create_missing_folders_through_a_link_into_a_stack() {
    let fx = Fixture::unregistered();
    fx.write("outer/web/compose.yml", "services: {}\n");
    fx.register("outer");
    std::os::unix::fs::symlink(fx.path("outer"), fx.path("alias")).unwrap();
    fx.set("stacks_dir", fx.path("alias/missing").to_str().unwrap());
    let before = fx.read("config.toml");

    fx.holo()
        .args(["stack", "new", "inner"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("is inside stack `outer`"));
    assert!(!fx.path("outer/missing").exists());
    assert_eq!(fx.read("config.toml"), before);
}

#[test]
fn stack_add_reads_a_bare_name_from_stacks_dir() {
    let fx = Fixture::unregistered();
    fx.write("home/holo/base/web/compose.yml", "services: {}\n");
    fx.write("stack/../base/db/compose.yml", "services: {}\n");
    fx.holo()
        .args(["stack", "add", "base"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "or give an absolute path such as /srv/base",
        ));
    holo_at_home(&fx)
        .args(["stack", "add", "base"])
        .assert()
        .success();
    holo_at_home(&fx)
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!(
            "enabled   base  {}\n",
            fx.path("home/holo/base").display()
        ));
    holo_at_home(&fx)
        .args(["stack", "rm", "base"])
        .assert()
        .success();
    holo_at_home(&fx)
        .args(["stack", "add"])
        .arg(fx.path("base"))
        .assert()
        .success();
    holo_at_home(&fx)
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!("enabled   base  {}\n", fx.path("base").display()));
}

#[test]
fn up_skips_a_stack_with_no_services_and_all_goes_on() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.path("media")).unwrap();
    fs::write(fx.path("media/.holo-stack"), "").unwrap();
    // Registered under another name than its directory's.
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("media"))
        .args(["--name", "tools"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "ls", "tools"])
        .assert()
        .success()
        .stdout("");
    fx.holo()
        .args(["docker", "up", "tools"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "the stack has no services, so nothing starts; `holo docker down tools` stops",
        ));
    // A stack that starts nothing runs no Docker command, not even the
    // listing of unused networks.
    assert!(!fx.path("docker.log").exists());
    assert!(!fx.path("media/.compose.auto.yml").exists());

    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "the stack has no services, so nothing starts; `holo docker down tools` stops",
        ));
    assert!(fx.read("docker.log").contains("up -d --remove-orphans"));
}

#[test]
fn up_does_not_skip_an_empty_directory() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.path("empty")).unwrap();
    fx.register("empty");
    fx.holo()
        .args(["docker", "up", "empty"])
        .assert()
        .stderr(predicate::str::contains("the stack has no services").not());
    assert!(fx.read("docker.log").contains("up -d --remove-orphans"));
}

#[test]
fn up_marks_a_stack_with_services_and_never_an_empty_directory() {
    let fx = Fixture::new();
    assert!(!fx.path("stack/.holo-stack").exists());
    fx.holo().args(["docker", "up", "stack"]).assert().success();
    assert!(fx.path("stack/.holo-stack").is_file());
    // The last service gone, the stack stays an empty stack.
    for service in ["redis", "cloudflared", "plex"] {
        fs::remove_dir_all(fx.path("stack").join(service)).unwrap();
    }
    fx.holo()
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("the stack has no services"));

    fs::create_dir_all(fx.path("empty")).unwrap();
    fx.register("empty");
    fx.holo()
        .args(["docker", "up", "empty"])
        .assert()
        .stderr(predicate::str::contains("the stack has no services").not());
    assert!(!fx.path("empty/.holo-stack").exists());
}

#[test]
fn up_still_runs_compose_when_every_service_is_disabled() {
    let fx = Fixture::new();
    fx.write("off/web/compose.yml", "services: {}\n");
    fx.write("off/web/.disabled", "");
    fx.register("off");
    fx.holo().args(["docker", "up", "off"]).assert().success();
    assert!(fx.read("docker.log").contains("up -d --remove-orphans"));
}

#[test]
fn stack_names_core_and_app_are_free() {
    let fx = Fixture::unregistered();
    fx.write("app/web/compose.yml", "services: {}\n");
    holo_at_home(&fx)
        .args(["stack", "new", "core"])
        .assert()
        .success();
    assert!(fx.path("home/holo/core/.holo-stack").is_file());
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("app"))
        .assert()
        .success()
        .stderr(predicate::str::contains("registered stack `app`"));
}

#[test]
fn the_old_layout_is_refused_with_the_move() {
    let fx = Fixture::new();
    fx.write("stack/app/plex/compose.yml", "services: {}\n");
    let moved =
        "uses the old core/ and app/ folders; move each service folder in them up one level";
    for args in [&["docker", "up", "stack"][..], &["docker", "ls", "stack"]] {
        fx.holo()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(moved));
    }
    assert!(!fx.path("docker.log").exists());
    fx.write("old/core/dockflare/compose.yml", "services: {}\n");
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("old"))
        .assert()
        .failure()
        .stderr(predicate::str::contains(moved));
    // An empty old folder too.
    fs::remove_dir_all(fx.path("stack/app/plex")).unwrap();
    fx.holo()
        .args(["docker", "ls", "stack"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(moved));
    // A service named `app` is no old folder.
    fs::remove_dir(fx.path("stack/app")).unwrap();
    fx.write("stack/app/compose.yml", "services: {}\n");
    fx.holo()
        .args(["docker", "ls", "stack"])
        .assert()
        .success()
        .stdout(predicate::str::contains("enabled   app\n"));
}

#[test]
fn stack_add_refuses_a_service_folder_only_of_a_stack() {
    let fx = Fixture::new();
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("stack/redis"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("register that stack instead"));
    // A stack with a base file, in a folder that is no stack.
    fx.write("home/holo/infra/compose.yml", "services: {}\n");
    fx.write("home/holo/infra/caddy/compose.yml", "services: {}\n");
    holo_at_home(&fx)
        .args(["stack", "add", "infra"])
        .assert()
        .success();
    assert!(fx.path("home/holo/infra/.holo-stack").is_file());
}

#[test]
fn stack_add_refuses_the_filesystem_root() {
    let fx = Fixture::unregistered();
    fx.holo()
        .args(["stack", "add", "/", "--name", "root"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "a stack path cannot be the filesystem root (`/`)",
        ));
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout("");
}

#[test]
fn stacks_with_the_same_directory_name_cannot_both_register() {
    let fx = Fixture::new();
    fx.write("a/prod/web/compose.yml", "services: {}\n");
    fx.write("b/prod/web/compose.yml", "services: {}\n");
    let add = |dir: &str, name: &str| {
        let mut cmd = fx.holo();
        cmd.args(["stack", "add"])
            .arg(fx.path(dir))
            .args(["--name", name]);
        cmd
    };
    add("a/prod", "alpha").assert().success();
    add("b/prod", "alpha")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "a stack named `alpha` is already registered",
        ));
    add("b/prod", "beta")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "would both be Compose project `prod`",
        ));
}

#[test]
fn all_without_registered_stacks_explains_how_to_add_one() {
    let fx = Fixture::unregistered();
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no stacks are registered; create one with `holo stack new <name>` or register one \
             with `holo stack add <name>`",
        ));
    fx.holo()
        .args(["docker", "disable", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no stacks are registered"));
}

#[test]
fn stack_ls_marks_missing_directories_and_config_set_keeps_stacks() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fs::rename(fx.path("other"), fx.path("gone")).unwrap();
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("/other (missing)\n"));

    fx.set("hostname", "box");
    let config = fx.read("config.toml");
    assert!(config.contains("hostname = \"box\""), "{config}");
    assert!(config.contains("second = "), "{config}");
}

#[test]
fn stack_disable_and_enable_change_only_the_root_marker() {
    let fx = Fixture::new();
    fx.holo()
        .args(["stack", "disable", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "stack `stack` disabled; `holo docker up` skips it now; run `holo docker down stack` \
             to stop its containers",
        ));
    assert!(fx.path("stack/.disabled").is_file());
    assert!(!fx.path("docker.log").exists());
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(format!("disabled  stack  {}\n", fx.path("stack").display()));
    fx.holo()
        .args(["stack", "disable", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "stack `stack` is already disabled",
        ));

    fx.holo()
        .args(["stack", "enable", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "stack `stack` enabled; run `holo docker up stack` to start it",
        ));
    assert!(!fx.path("stack/.disabled").exists());
    // Each service keeps its own state.
    assert!(fx.path("stack/plex/.disabled").is_file());
    fx.holo()
        .args(["stack", "enable", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("stack `stack` is already enabled"));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn stack_disable_refuses_unknown_and_missing_stacks_and_warns_for_infra() {
    let fx = Fixture::new();
    fx.holo()
        .args(["stack", "disable", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no stack named `nope` is registered",
        ));
    with_two_registered_stacks(&fx);
    fs::rename(fx.path("other"), fx.path("gone")).unwrap();
    fx.holo()
        .args(["stack", "disable", "second"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("registered stack `second`"));
    fx.write("infra/.holo-stack", "");
    fx.register("infra");
    fx.holo()
        .args(["stack", "disable", "infra"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "`infra` holds the host-wide services; while it is disabled",
        ));
}

#[test]
fn a_service_directory_cannot_be_registered_as_a_stack() {
    let fx = Fixture::new();
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("stack/redis"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a service of the stack at"));
}

/// A fixture whose fake `docker` resolves `services` as the configuration,
/// with `public_domain` set and the `holo` network present.
fn ingress_fixture(services: &str) -> Fixture {
    let fx = Fixture::new().with_bin("ingress");
    fx.write(
        "resolved.json",
        &format!("{{\"name\":\"stack\",\"services\":{services}}}"),
    );
    fx.write("networks", "holo_stack\n");
    fx.set("public_domain", "example.com");
    fx
}

const PUBLIC_REDIS: &str = r#"{"redis":{"labels":{"holo.ingress":"public","holo.port":"6379"},"hostname":"redis.internal","networks":{"default":null}}}"#;

fn ingress_with_stack_network(services: &str, key: &str) -> Fixture {
    let fx = ingress_fixture(services);
    let mut config: serde_json::Value = serde_json::from_str(&fx.read("resolved.json")).unwrap();
    config["networks"] = serde_json::json!({(key): {"name": "private"}});
    config["services"]["db"] = serde_json::json!({"networks": {(key): null}});
    fx.write("resolved.json", &config.to_string());
    fx
}

fn check_ingress_collision(command: &str, services: &str, key: &str) {
    let fx = ingress_with_stack_network(services, key);
    fx.holo()
        .args(["docker", command])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!("network key `{key}`")))
        .stderr(predicate::str::contains("rename"));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    assert!(!fx.read("docker.log").contains(" up -d"));
}

#[test]
fn docker_config_refuses_a_tunnel_ingress_network_key_collision() {
    check_ingress_collision("config", PUBLIC_REDIS, "holo_tunnel");
}

#[test]
fn docker_up_refuses_a_direct_ingress_network_key_collision() {
    check_ingress_collision("up", DIRECT_MEDIA, "holo_direct");
}

#[test]
fn ingress_network_key_used_only_by_an_inactive_profile_is_protected() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.write(
        "raw.json",
        r#"{"networks":{"holo_tunnel":{"name":"private"}},
            "services":{"db":{"profiles":["extra"],"networks":["holo_tunnel"]}}}"#,
    );
    for verb in ["config", "up"] {
        fx.holo()
            .args(["docker", verb])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("network key `holo_tunnel`"));
        assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    }
    assert!(!fx.read("docker.log").contains(" up -d"));
}

#[test]
fn docker_leaves_an_unused_ingress_network_key_alone() {
    let fx = ingress_with_stack_network(PUBLIC_REDIS, "holo_direct");
    fx.holo().args(["docker", "config"]).assert().success();
    let routes = fx.read("stack/.compose.auto.ingress.yml");
    assert!(routes.contains("holo_tunnel:"), "{routes}");
    assert!(!routes.contains("holo_direct:"), "{routes}");
}

#[test]
fn docker_config_warns_about_an_own_dockflare_route_without_an_intent() {
    let fx = ingress_fixture(
        r#"{"web":{"labels":{"dockflare.enable":"true","dockflare.hostname":"web.example.com","dockflare.service":"http://web:80"},"networks":{"default":null}}}"#,
    );
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "web: dockflare.enable is set without holo.ingress",
        ));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
}

#[test]
fn docker_config_writes_tunnel_routes_and_validates_them() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "tunnel route for redis: redis.example.com (public)",
        ));
    let expected = format!(
        "{AUTO_HEADER}networks:\n  holo_tunnel:\n    name: \"holo_tunnel_stack\"\n    external: true\n\
         services:\n  \"redis\":\n    networks:\n      default: {{}}\n      holo_tunnel: {{}}\n    \
         labels:\n      dockflare.enable: \"true\"\n      \
         dockflare.hostname: \"redis.example.com\"\n      \
         dockflare.service: \"http://redis.internal:6379\"\n      \
         dockflare.access.groups: \"public-default-bypass\"\n      \
         holo.ingress.hostname: \"redis.example.com\"\n"
    );
    assert_eq!(fx.read("stack/.compose.auto.ingress.yml"), expected);
    let commands = "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --quiet\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml config --quiet\n";
    assert_eq!(fx.read("docker.log"), commands);

    // The old ingress file is on disk but only the second validation uses ingress.
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(fx.read(GENERATED[2]), expected);
    assert_eq!(fx.read("docker.log"), commands);
}

#[test]
fn docker_keeps_ingress_when_a_signal_stops_route_inspection() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.write("controllers", "0123456789ab\n");
    fx.holo().args(["docker", "up"]).assert().success();
    for file in &GENERATED[..2] {
        let saved = format!("{}# before the interrupted run\n", fx.read(file));
        fx.write(file, &saved);
    }
    let old = GENERATED.map(|file| fs::read(fx.path(file)).unwrap());
    fx.write("terminate-route-inspection", "");

    for verb in ["up", "down", "config"] {
        assert_interrupted_route_inspection(&fx, verb, &old);
    }
}

fn assert_interrupted_route_inspection(fx: &Fixture, verb: &str, old: &[Vec<u8>; 3]) {
    fx.write("docker.log", "");
    fx.holo()
        .args(["-q", "docker", verb])
        .assert()
        .code(143)
        .stderr(predicate::eq("✗ interrupted by SIGTERM\n"));
    assert_eq!(&GENERATED.map(|file| fs::read(fx.path(file)).unwrap()), old);
    assert!(!fx.path(STAGED_AUTO).exists());
    let log = fx.read("docker.log");
    assert!(
        log.ends_with(
            "compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n"
        ),
        "{log}"
    );
    assert!(!log.contains(".compose.auto.ingress.yml"), "{log}");
}

#[test]
fn docker_removes_old_ingress_when_the_plan_is_empty() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(fx.path(GENERATED[2]).is_file());
    fx.write(
        "resolved.json",
        r#"{"name":"stack","services":{"redis":{}}}"#,
    );

    let removed = "· removed .compose.auto.ingress.yml: no service has a route\n";
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(removed).count(1));

    assert!(!fx.path(GENERATED[2]).exists());
    // Without a file to remove, holo says nothing about it.
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("removed").not());
}

#[test]
fn docker_removes_old_ingress_when_resolution_fails() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(fx.path(GENERATED[2]).is_file());
    fx.write("resolved.json", "");

    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "failed to parse `docker compose config` output",
        ));

    assert!(!fx.path(GENERATED[2]).exists());
}

#[test]
fn docker_up_deploys_with_routes_and_creates_the_tunnel_network_once() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo().args(["docker", "up"]).assert().success();
    assert_eq!(
        fx.read("docker.log"),
        concat!(
            "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label \"com.docker.compose.project.working_dir\"}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n\
         network ls --format {{.Name}}\n\
         network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=stack --label com.docker.compose.project=stack holo_tunnel_stack\n\
         ps -a --filter label=holo.ingress.controller=tunnel --format {{.Names}}\t{{.Networks}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull\n\
         ps -a -q --no-trunc --filter label=com.docker.compose.project=stack\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml up -d --remove-orphans\n\
         ps --filter label=holo.ingress.controller=tunnel --filter status=running --format {{.ID}}\n",
            sweep!()
        )
    );
    fx.holo().args(["docker", "up"]).assert().success();
    assert_eq!(fx.read("docker.log").matches("network create").count(), 1);
}

const NO_CONTROLLER: &str =
    "found no running container with the label holo.ingress.controller=tunnel";

#[test]
fn docker_up_warns_when_routes_have_no_running_controller() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(NO_CONTROLLER));

    fx.write("controllers", "0123456789ab\n");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(NO_CONTROLLER).not())
        .stderr(predicate::str::contains("could not check").not());
}

#[test]
fn docker_up_only_warns_when_the_controller_check_fails() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.write("ps-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not check for a tunnel controller",
        ))
        .stderr(predicate::str::contains(NO_CONTROLLER).not());
    assert!(
        fx.read("docker.log")
            .ends_with(concat!("--format {{.ID}}\n", sweep!()))
    );
}

const DIRECT_MEDIA: &str = r#"{"media":{"labels":{"holo.ingress":"direct","holo.port":"32400"},"networks":{"default":null}}}"#;

const NO_DIRECT_CONTROLLER: &str = "found no running container with the label \
     holo.ingress.controller=direct, which serves direct routes";

const BOTH_KINDS: &str = r#"{"redis":{"labels":{"holo.ingress":"public","holo.port":"6379"},"networks":{"default":null}},"media":{"labels":{"holo.ingress":"direct","holo.port":"32400"},"networks":{"default":null}}}"#;

#[test]
fn docker_config_writes_direct_routes_and_validates_them() {
    let fx = ingress_fixture(DIRECT_MEDIA);
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "direct route for media: media.example.com (direct)",
        ))
        .stderr(predicate::str::contains(
            "validating configuration with routes",
        ));
    assert_eq!(
        fx.read("stack/.compose.auto.ingress.yml"),
        format!(
            "{AUTO_HEADER}networks:\n  holo_direct:\n    name: \"holo_direct_stack\"\n    external: true\n\
             services:\n  \"media\":\n    networks:\n      default: {{}}\n      holo_direct: {{}}\n    \
             labels:\n      holo.caddy: \"media.example.com\"\n      \
             holo.caddy.reverse_proxy: \"{{{{upstreams 32400}}}}\"\n      \
             caddy_ingress_network: \"holo_direct_stack\"\n      \
             holo.ingress.hostname: \"media.example.com\"\n"
        )
    );
    assert!(!fx.read("docker.log").contains("network create"));
}

#[test]
fn docker_up_wires_a_direct_route_and_checks_for_caddy() {
    let fx = ingress_fixture(DIRECT_MEDIA);
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "direct route for media: media.example.com (direct)",
        ))
        .stderr(predicate::str::contains(NO_DIRECT_CONTROLLER))
        .stderr(predicate::str::contains(NO_CONTROLLER).not());
    assert!(
        fx.read("stack/.compose.auto.ingress.yml")
            .contains("      holo.caddy.reverse_proxy: \"{{upstreams 32400}}\"\n")
    );
    assert_eq!(
        fx.read("docker.log"),
        concat!(
            "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         ps -a --no-trunc --filter label=com.docker.compose.project=stack --format {{.ID}} {{.Label \"com.docker.compose.project.working_dir\"}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n\
         network ls --format {{.Name}}\n\
         network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=stack --label com.docker.compose.project=stack holo_direct_stack\n\
         ps -a --filter label=holo.ingress.controller=direct --format {{.Names}}\t{{.Networks}}\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull\n\
         ps -a -q --no-trunc --filter label=com.docker.compose.project=stack\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml up -d --remove-orphans\n\
         ps --filter label=holo.ingress.controller=direct --filter status=running --format {{.ID}}\n",
            sweep!()
        )
    );
}

#[test]
fn docker_up_only_warns_when_the_direct_controller_check_fails() {
    let fx = ingress_fixture(DIRECT_MEDIA);
    fx.write("ps-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not check for a direct controller, a running container with the label \
             holo.ingress.controller=direct",
        ))
        .stderr(predicate::str::contains(NO_DIRECT_CONTROLLER).not());
    assert!(
        fx.read("docker.log")
            .ends_with(concat!("--format {{.ID}}\n", sweep!()))
    );
}

#[test]
fn docker_up_checks_both_controllers_in_order() {
    let fx = ingress_fixture(BOTH_KINDS);
    fx.holo().args(["docker", "up"]).assert().success();
    let log = fx.read("docker.log");
    let tunnel = log
        .find("network create --internal --label holo.managed=true --label holo.ingress.network=tunnel --label holo.stack=stack --label com.docker.compose.project=stack holo_tunnel_stack\n")
        .unwrap();
    let direct = log
        .find("network create --internal --label holo.managed=true --label holo.ingress.network=direct --label holo.stack=stack --label com.docker.compose.project=stack holo_direct_stack\n")
        .unwrap();
    assert!(tunnel < direct, "{log}");
    let tunnel = log
        .find("ps --filter label=holo.ingress.controller=tunnel")
        .unwrap();
    let direct = log
        .find("ps --filter label=holo.ingress.controller=direct")
        .unwrap();
    assert!(tunnel < direct, "{log}");
}

#[test]
fn docker_up_refuses_shared_tunnel_and_direct_prefixes() {
    let fx = ingress_fixture(BOTH_KINDS);
    fx.set("tunnel_network", "holo_edge");
    fx.set("direct_network", "holo_edge");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("must be distinct"));
    assert!(!fx.read("docker.log").contains("network create"));
}

#[test]
fn docker_up_attaches_caddy_to_discovered_direct_networks() {
    let fx = ingress_fixture(
        r#"{"caddy":{"labels":{"holo.ingress.controller":"direct"},"networks":{"caddy_internal":null,"caddy_egress":null}}}"#,
    );
    fx.write("direct-networks", "holo_direct_stack\n");
    fx.write(
        "attach-controllers",
        "caddy1\tholo_caddy_internal,holo_caddy_egress\n",
    );
    fx.holo().args(["docker", "up"]).assert().success();
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    let log = fx.read("docker.log");
    assert!(!log.contains("network create"), "{log}");
    assert_eq!(
        log.matches("network connect holo_direct_stack caddy1\n")
            .count(),
        2,
        "{log}"
    );
}

#[test]
fn docker_up_checks_for_a_controller_only_when_it_wires_routes() {
    for services in [
        CONTROLLER_ONLY,
        r#"{"redis":{"networks":{"default":null}}}"#,
    ] {
        let fx = ingress_fixture(services);
        fx.holo()
            .args(["docker", "up"])
            .assert()
            .success()
            .stderr(predicate::str::contains(NO_CONTROLLER).not());
        assert!(
            !fx.read("docker.log").contains("\nps --filter"),
            "{services}"
        );
    }
}

#[test]
fn docker_up_creates_the_tunnel_network_for_own_dockflare_labels() {
    let fx = ingress_fixture(
        r#"{"redis":{"labels":{"holo.ingress":"public","dockflare.hostname":"r.example.com"},"networks":{"default":null}}}"#,
    );
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("tunnel route").not());
    assert!(fx.read("docker.log").contains(
        "network create --internal --label holo.managed=true \
             --label holo.ingress.network=tunnel --label holo.stack=stack --label com.docker.compose.project=stack holo_tunnel_stack\n"
    ));
    assert!(
        !fx.read("stack/.compose.auto.ingress.yml")
            .contains("labels:")
    );
}

const CONTROLLER_ONLY: &str = r#"{"cloudflared":{"labels":{"holo.ingress.controller":"tunnel"},"networks":{"dockflare_egress":null}}}"#;

#[test]
fn docker_up_attaches_a_tunnel_controller_to_discovered_networks() {
    let fx = ingress_fixture(CONTROLLER_ONLY);
    fx.write("attach-controllers", "cf1\tholo_dockflare_egress\n");
    // Fresh controller stack before any routed stack deploys.
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("tunnel route").not());
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    let log = fx.read("docker.log");
    assert!(!log.contains("network create"), "{log}");
    assert!(!log.contains("network connect"), "{log}");

    // Once a registered stack has a managed tunnel network, the controller
    // joins it live, before `up -d` and again after it for a recreated
    // container, and its Compose configuration stays the same.
    fx.write(
        "tunnel-networks",
        "holo_tunnel_stack\nholo_tunnel_unregistered\n",
    );
    fx.write("docker.log", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("tunnel route").not())
        .stderr(predicate::str::contains(
            "attached tunnel controller cf1 to holo_tunnel_stack",
        ));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    let log = fx.read("docker.log");
    let connect = "network connect holo_tunnel_stack cf1\n";
    let up_d = log.find("up -d --remove-orphans\n").unwrap();
    assert!(log.find(connect).unwrap() < up_d, "{log}");
    assert!(log.rfind(connect).unwrap() > up_d, "{log}");
    assert!(!log.contains("holo_tunnel_unregistered"), "{log}");
    assert!(!log.contains("network create"), "{log}");
}

#[test]
fn docker_without_routes_writes_no_ingress_file_and_warns() {
    let fx = ingress_fixture(
        r#"{"redis":{"labels":{"holo.ingress":"none"}},"cloudflared":{"labels":{"holo.ingress":"funnel","holo.port":"80"}}}"#,
    );
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "cloudflared: holo.ingress must be public, private, direct or none",
        ));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    let log = fx.read("docker.log").replace(sweep!(), "");
    assert!(
        !log.contains("ingress") && !log.contains("holo_tunnel"),
        "{log}"
    );
}

#[test]
fn docker_skips_routes_without_a_domain() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo()
        .args(["config", "unset", "public_domain"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "public_domain is not set; skipping routes",
        ));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
}

#[test]
fn docker_refuses_tunnel_prefix_equal_to_docker_network() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.set("tunnel_network", "holo");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("must be distinct"));
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    assert!(!fx.read("docker.log").contains("network create"));
}

#[test]
fn docker_up_live_attaches_controllers_and_skips_attached_and_host_mode() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.write(
        "attach-controllers",
        "run111\tholo_dockflare_egress\n\
         stop222\tholo_dockflare_egress,holo_tunnel_other\n\
         already333\tholo_dockflare_egress,holo_tunnel_stack\n\
         host444\thost\n\
         none555\tnone\n\
         shared666\t\n\
         mode777\tcontainer:abc123\n",
    );
    fx.write("controllers", "run111\n");
    fx.holo().args(["docker", "up"]).assert().success();
    let log = fx.read("docker.log");
    let connect_run = log
        .find("network connect holo_tunnel_stack run111\n")
        .unwrap();
    let connect_stop = log
        .find("network connect holo_tunnel_stack stop222\n")
        .unwrap();
    let up_d = log.find("up -d --remove-orphans\n").unwrap();
    assert!(connect_run < up_d && connect_stop < up_d, "{log}");
    for skipped in ["already333", "host444", "none555", "shared666", "mode777"] {
        assert!(!log.contains(skipped), "{skipped} should be skipped: {log}");
    }

    // A failing connect warns without failing `up`.
    fx.write("connect-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not attach tunnel controller run111 to holo_tunnel_stack",
        ))
        .stderr(predicate::str::contains("attached tunnel controller").not());
}

#[test]
fn docker_controller_discovery_failure_fails_only_up() {
    let fx = ingress_fixture(CONTROLLER_ONLY);
    fx.write("controller-ls-fails", "");
    // `config` lists no controller networks.
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(!fx.read("docker.log").contains("network ls"));
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "could not list managed tunnel networks for controller",
        ));
    let log = fx.read("docker.log");
    assert!(log.contains("network ls --format {{.Name}}\n"), "{log}");
    assert!(!log.contains(" pull"), "{log}");
    assert!(!log.contains("up -d"), "{log}");
}

/// A controller leaves the managed network of a stack that is no longer
/// registered, as it would after Compose recreated it from a regenerated
/// file, and keeps its other networks, including a registered stack's
/// network under an earlier prefix.
#[test]
fn docker_up_detaches_a_controller_from_an_unregistered_stack() {
    let fx = ingress_fixture(CONTROLLER_ONLY);
    fx.write(
        "attach-controllers",
        "cf1\tholo_dockflare_egress,holo_tunnel_stack,old_tunnel_stack,holo_tunnel_old\n",
    );
    fx.write(
        "tunnel-networks",
        "holo_tunnel_stack\tstack\nold_tunnel_stack\tstack\nholo_tunnel_old\told\n",
    );
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "detached tunnel controller cf1 from holo_tunnel_old",
        ));
    let log = fx.read("docker.log");
    let up_d = log.find("up -d --remove-orphans\n").unwrap();
    let detach = "network disconnect holo_tunnel_old cf1\n";
    assert!(log.find(detach).unwrap() < up_d, "{log}");
    assert_eq!(log.matches("network disconnect").count(), 1, "{log}");
    assert!(!log.contains("network connect"), "{log}");
}

/// Compose may recreate a controller and then fail on another service, so
/// the controller joins its networks again before holo reports the failure.
#[test]
fn docker_up_attaches_a_controller_after_a_failed_up() {
    let fx = ingress_fixture(CONTROLLER_ONLY);
    fx.write("attach-controllers", "cf1\tholo_dockflare_egress\n");
    fx.write("attach-after-up", "cf2\tholo_dockflare_egress\n");
    fx.write("tunnel-networks", "holo_tunnel_stack\n");
    fx.write("up-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("up -d"));
    let log = fx.read("docker.log");
    let up_d = log.find("up -d --remove-orphans\n").unwrap();
    let connect = "network connect holo_tunnel_stack cf2\n";
    assert!(log.find(connect).unwrap() > up_d, "{log}");
}

#[test]
fn docker_networks_refuses_link_key_in_inactive_profile() {
    let fx = ingress_fixture(
        r#"{"db":{"labels":{"holo.networks":"postgres"},"networks":{"default":null}}}"#,
    );
    fx.write(
        "raw.json",
        r#"{"name":"stack","networks":{"holo_link_postgres":{}},"services":{"db":{"labels":{"holo.networks":"postgres"},"networks":{"default":null}},"extra":{"profiles":["debug"],"networks":{"holo_link_postgres":null}}}}"#,
    );
    for cmd in ["config", "up"] {
        fx.holo()
            .args(["docker", cmd])
            .assert()
            .failure()
            .stderr(predicate::str::contains("holo_link_postgres"));
        assert!(!fx.path("stack/.compose.auto.networks.yml").exists());
    }
}

#[test]
fn docker_networks_label_creates_link_networks_and_cleans_up() {
    let fx = ingress_fixture(
        r#"{"redis":{"labels":{"holo.networks":"cache, postgres"},"networks":{"default":null}}}"#,
    );
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "validating configuration with networks",
        ));
    let link_file = fx.read("stack/.compose.auto.networks.yml");
    assert_eq!(
        link_file,
        format!(
            "{AUTO_HEADER}networks:\n  holo_link_cache:\n    name: \"holo_link_cache\"\n    \
             external: true\n  holo_link_postgres:\n    name: \"holo_link_postgres\"\n    \
             external: true\nservices:\n  \"redis\":\n    networks:\n      default: {{}}\n      \
             holo_link_cache: {{}}\n      holo_link_postgres: {{}}\n"
        )
    );
    assert!(
        fx.read("docker.log").ends_with(
            "compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.networks.yml config --quiet\n"
        )
    );

    fx.write("docker.log", "");
    fx.holo().args(["docker", "up"]).assert().success();
    let log = fx.read("docker.log");
    assert!(
        log.contains(
            "network create --internal --label holo.managed=true --label holo.link=cache holo_link_cache\n"
        ),
        "{log}"
    );
    assert!(
        log.contains(
            "network create --internal --label holo.managed=true --label holo.link=postgres holo_link_postgres\n"
        ),
        "{log}"
    );
    assert!(
        log.contains(
            "compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.networks.yml up -d --remove-orphans\n"
        ),
        "{log}"
    );

    // Turning links off removes the file and logs a note once.
    fx.write(
        "resolved.json",
        r#"{"name":"stack","services":{"redis":{"labels":{"holo.networks":"none"},"networks":{"default":null}}}}"#,
    );
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "· removed .compose.auto.networks.yml: no service uses link networks\n",
        ));
    assert!(!fx.path("stack/.compose.auto.networks.yml").exists());

    // Invalid link value fails without echoing the value and clears any stale file.
    fx.write("stack/.compose.auto.networks.yml", "stale\n");
    fx.write(
        "resolved.json",
        r#"{"name":"stack","services":{"redis":{"labels":{"holo.networks":"Bad Secret Name"},"networks":{"default":null}}}}"#,
    );
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "redis: holo.networks entries must be",
        ))
        .stderr(predicate::str::contains("Bad Secret Name").not());
    assert!(!fx.path("stack/.compose.auto.networks.yml").exists());
}

#[test]
fn docker_down_omits_and_removes_link_networks_file() {
    let fx = ingress_fixture(
        r#"{"redis":{"labels":{"holo.networks":"postgres"},"networks":{"default":null}}}"#,
    );
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(fx.path("stack/.compose.auto.networks.yml").is_file());
    fx.write("docker.log", "");
    fx.holo().args(["docker", "down"]).assert().success();
    assert!(!fx.path("stack/.compose.auto.networks.yml").exists());
    let log = fx.read("docker.log").replace(sweep!(), "");
    assert!(!log.contains(".compose.auto.networks.yml"), "{log}");
    assert!(!log.contains("network "), "{log}");
}

#[test]
fn docker_refuses_bidirectional_network_collisions() {
    let fx = ingress_fixture(r#"{"redis":{"networks":{"default":null}}}"#);
    fx.write("tunnel_stack/app/compose.yml", "services: {}\n");
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("tunnel_stack"))
        .args(["--name", "tunnel_stack"])
        .assert()
        .success();
    for target in ["stack", "tunnel_stack"] {
        fx.holo()
            .args(["docker", "config", target])
            .assert()
            .failure()
            .stderr(predicate::str::contains("holo_tunnel_stack"));
    }
}

#[test]
fn docker_warns_about_outdated_managed_caddy_template() {
    let fx = ingress_fixture(r#"{"caddy":{"networks":{"caddy_internal":null}}}"#);
    let sha = "0".repeat(64);
    fx.write(
        "infra/caddy/compose.yml",
        &format!(
            "# holo-template: template=caddy version=6 service=caddy sha256={sha}\nservices: {{}}\n"
        ),
    );
    fx.register("infra");
    for verb in ["config", "up"] {
        fx.holo()
            .args(["docker", verb, "infra"])
            .assert()
            .success()
            .stderr(predicate::str::contains(
                "Caddy template version 6 is outdated",
            ))
            .stderr(predicate::str::contains("holo update --force"));
    }
}

#[test]
fn repository_caddy_is_not_the_built_in_caddy() {
    let fx = ingress_fixture(r#"{"caddy":{}}"#);
    fx.write(
        "stack/caddy/compose.yml",
        &format!(
            "# holo-template: repo=example/templates template=caddy version=1.4.0 service=caddy sha256={}\nservices: {{}}\n",
            "0".repeat(64)
        ),
    );
    // A built-in Caddy would reserve holo_caddy_internal for itself.
    fx.write("caddy_internal/web/compose.yml", "services: {}\n");
    fx.register("caddy_internal");
    fx.holo()
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Caddy template version").not());
    assert_eq!(fx.read("docker.log").matches(" up -d").count(), 1);
    fx.holo()
        .args(["docker", "config", "caddy_internal"])
        .assert()
        .success();
}

#[test]
fn docker_down_removes_the_ingress_file() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.holo().args(["docker", "config"]).assert().success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.holo().args(["docker", "down"]).assert().success();
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
    let log = fx.read("docker.log").replace(sweep!(), "");
    assert!(!log.contains("ingress"), "{log}");
    assert!(
        log.ends_with(
            "compose -f .compose.auto.yml -f .compose.auto.labels.yml down --remove-orphans\n"
        ),
        "{log}"
    );
    fx.holo().args(["docker", "up"]).assert().success();
    assert!(fx.path(GENERATED[2]).is_file());
}

#[test]
fn docker_new_creates_a_caddy_service_and_logs_its_next_steps() {
    let fx = Fixture::new();
    holo_at_home(&fx)
        .args(["docker", "new", "caddy", "--template", "caddy"])
        .assert()
        .success()
        // The numbered next steps are details of the line before them.
        .stderr(predicate::str::contains(
            "\n· next steps for caddy:\n    1. allow TCP 80 and TCP 443 to this host",
        ))
        .stderr(predicate::str::contains("UDP 443").not())
        .stderr(predicate::str::contains(
            "\n    4. run `holo docker up infra`\n",
        ))
        .stderr(predicate::str::contains(
            "holo docker new <stack>/<name> --image <image> --direct <port>",
        ))
        .stderr(predicate::str::contains(
            "install -d -o <uid> -g <gid> <data_dir>/caddy",
        ))
        .stderr(predicate::str::contains("public_ip"))
        .stderr(predicate::str::contains("Zone: Zone: Read"))
        .stderr(predicate::str::contains("Zone: DNS: Edit"))
        .stderr(predicate::str::contains("DNS-only"))
        .stderr(predicate::str::contains("holo docker up"))
        .stderr(predicate::str::contains("holo.ingress: direct"));
    let compose = fx.read("home/holo/infra/caddy/compose.yml");
    assert!(compose.starts_with("# holo-template: template=caddy version=9 service=caddy "));
    assert_eq!(
        compose.lines().nth(2),
        Some(r#"# holo-answers: {"http3":false}"#)
    );
    assert!(!compose.contains("protocol: \"udp\""));
    assert!(compose.contains("holo.caddy.servers.protocols: \"h1 h2\""));
    assert_caddy_sysctls(&compose);
    fx.holo()
        .args(["docker", "ls", "infra"])
        .assert()
        .success()
        .stdout(predicate::str::contains("enabled   caddy"));
}

fn assert_caddy_sysctls(compose: &str) {
    for line in [
        "net.ipv4.ip_unprivileged_port_start: \"0\"",
        "net.ipv4.tcp_slow_start_after_idle: \"0\"",
        "net.ipv4.tcp_mtu_probing: \"1\"",
        "net.ipv4.tcp_notsent_lowat: \"131072\"",
    ] {
        assert!(compose.contains(line), "missing {line} in:\n{compose}");
    }
}

#[test]
fn docker_new_caddy_with_http3_true_publishes_udp_and_logs_tuning() {
    let fx = Fixture::new();
    holo_at_home(&fx)
        .args([
            "docker",
            "new",
            "caddy",
            "--template",
            "caddy",
            "--set",
            "http3=true",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("TCP 80, TCP 443 and UDP 443"))
        .stderr(predicate::str::contains("net.core.rmem_max"))
        .stderr(predicate::str::contains("net.core.wmem_max"));
    let compose = fx.read("home/holo/infra/caddy/compose.yml");
    assert!(compose.starts_with("# holo-template: template=caddy version=9 service=caddy "));
    assert_eq!(
        compose.lines().nth(2),
        Some(r#"# holo-answers: {"http3":true}"#)
    );
    assert!(compose.contains("protocol: \"udp\""));
    assert!(!compose.contains("holo.caddy.servers.protocols"));
    assert_caddy_sysctls(&compose);
    assert!(compose.contains("net.core.rmem_max"));
    assert!(compose.contains("net.core.wmem_max"));
}

#[test]
fn docker_new_creates_an_autoheal_service_and_logs_its_next_steps() {
    let fx = Fixture::new();
    holo_at_home(&fx)
        .args(["docker", "new", "autoheal", "--template", "autoheal"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "\n· next steps for autoheal:\n    1. run `holo config set autoheal_label autoheal`\n",
        ))
        .stderr(predicate::str::contains(
            "run `holo docker up`: it recreates the containers of every stack",
        ))
        .stderr(predicate::str::contains(
            "holo docker override <service> --label autoheal=false",
        ))
        .stderr(predicate::str::contains("--compose-service <name>"))
        .stderr(predicate::str::contains(
            "\n    4. autoheal restarts only containers that have a healthcheck\n",
        ));
    let compose = fx.read("home/holo/infra/autoheal/compose.yml");
    assert!(compose.starts_with("# holo-template: template=autoheal version=5 service=autoheal "));
    assert!(compose.contains("\n  \"autoheal-socket-proxy\":\n"));
}

/// `holo docker new <target> --image nginx:1.27 <extra>`, run outside
/// every stack.
fn new_at(fx: &Fixture, target: &str, extra: &[&str]) -> assert_cmd::assert::Assert {
    fx.holo()
        .args(["docker", "new", target, "--image", "nginx:1.27"])
        .args(extra)
        .assert()
}

#[test]
fn docker_new_picks_the_stack() {
    let fx = Fixture::new();
    new_at(&fx, "web", &[])
        .success()
        .stderr(predicate::str::contains("run `holo docker up stack`"));
    assert!(fx.path("stack/web/compose.yml").is_file());
    new_at(&fx, "db", &["--core"])
        .failure()
        .code(2)
        .stderr(predicate::str::contains("--core"));
    assert!(!fx.path("stack/db").exists());
    for name in ["core", "app"] {
        new_at(&fx, name, &[])
            .failure()
            .stderr(predicate::str::contains("is reserved"));
    }

    with_two_registered_stacks(&fx);
    new_at(&fx, "api", &[])
        .failure()
        .stderr(predicate::str::contains(
            "choose a stack: `holo docker new <stack>/api` (registered: second, stack)",
        ));
    new_at(&fx, "second/api", &[])
        .success()
        .stderr(predicate::str::contains("run `holo docker up second`"));
    assert!(fx.path("other/api/compose.yml").is_file());
    new_at(&fx, "nosuch/api", &[])
        .failure()
        .stderr(predicate::str::contains(
            "no stack named `nosuch` is registered",
        ));
    new_at(&fx, "second/app/cache", &[])
        .failure()
        .stderr(predicate::str::contains("use <name> or <stack>/<name>"));
    assert!(!fx.path("other/cache").exists());
}

/// Registers the folder `relative` as the stack `infra`, with its marker.
fn with_infra_at(fx: &Fixture, relative: &str) {
    fx.write(&format!("{relative}/.holo-stack"), "");
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path(relative))
        .args(["--name", "infra"])
        .assert()
        .success();
}

#[test]
fn docker_new_makes_the_infra_stack_for_an_infra_template() {
    let fx = Fixture::new();
    let root = fx.path("home/holo/infra");
    holo_at_home(&fx)
        .args(["docker", "new", "caddy", "--template", "caddy"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "created and registered stack `infra` at {} for the host-wide services",
            root.display()
        )));
    assert!(root.join(".holo-stack").is_file());
    assert!(root.join("caddy/compose.yml").is_file());
    assert!(fx.read("config.toml").contains("infra = "));
    // Next time it uses the registered stack.
    holo_at_home(&fx)
        .args(["docker", "new", "autoheal", "--template", "autoheal"])
        .assert()
        .success()
        .stderr(predicate::str::contains("created and registered").not());
    assert!(root.join("autoheal/compose.yml").is_file());
}

#[test]
fn docker_new_makes_infra_also_without_stacks_or_when_named() {
    for target in ["caddy", "infra/caddy"] {
        let fx = Fixture::unregistered();
        holo_at_home(&fx)
            .args(["docker", "new", target, "--template", "caddy"])
            .assert()
            .success();
        assert!(
            fx.path("home/holo/infra/caddy/compose.yml").is_file(),
            "{target}"
        );
    }
}

#[test]
fn docker_new_makes_no_infra_when_a_check_fails() {
    let fx = Fixture::new();
    let new = |name: &str| {
        let mut cmd = holo_at_home(&fx);
        cmd.args(["docker", "new", name, "--template", "caddy"]);
        cmd.assert()
    };
    new("Caddy")
        .failure()
        .stderr(predicate::str::contains("lowercase DNS label"));
    // `<name>-socket-proxy` must stay one DNS label of 63 characters.
    new(&"c".repeat(51))
        .failure()
        .stderr(predicate::str::contains("2 to 50 lowercase letters"))
        .stderr(predicate::str::contains(
            "the template's helper names add a suffix",
        ));
    new("redis").failure().stderr(predicate::str::contains(
        "already exists in the registered stack stack",
    ));
    assert!(!fx.path("home/holo/infra").exists());
    assert!(!fx.read("config.toml").contains("infra"));
    // A folder that is already there is registered by hand, never taken.
    fs::create_dir_all(fx.path("home/holo/infra")).unwrap();
    new("caddy")
        .failure()
        .stderr(predicate::str::contains("holo stack add infra"));
    assert!(!fx.path("home/holo/infra/caddy").exists());
    assert!(!fx.read("config.toml").contains("infra"));
}

#[test]
fn docker_new_puts_infra_templates_only_in_infra() {
    let fx = Fixture::new();
    with_infra_at(&fx, "srv/infra");
    fx.holo()
        .args(["docker", "new", "stack/caddy", "--template", "caddy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the caddy template runs once per host in the infra stack; leave out the stack: \
             `holo docker new caddy --template caddy`",
        ));
    assert!(!fx.path("stack/caddy").exists());
    // `infra` registered elsewhere than stacks_dir is used where it is.
    fx.holo()
        .args(["docker", "new", "caddy", "--template", "caddy"])
        .assert()
        .success();
    assert!(fx.path("srv/infra/caddy/compose.yml").is_file());
}

#[test]
fn docker_new_refuses_a_second_service_of_an_infra_template() {
    let fx = Fixture::new();
    with_infra_at(&fx, "srv/infra");
    fx.set("public_domain", "example.com");
    let new = |name: &str, template: &str| {
        let mut cmd = fx.holo();
        cmd.args(["docker", "new", name, "--template", template]);
        cmd.assert()
    };
    // A file whose header holo cannot read blocks nothing.
    fx.write(
        "stack/broken/compose.yml",
        "# holo-template: template=dockflare\nservices: {}\n",
    );
    new("dockflare", "dockflare").success();
    for disabled in [false, true] {
        if disabled {
            fx.write("srv/infra/dockflare/.disabled", "");
        }
        new("tunnel", "dockflare")
            .failure()
            .stderr(predicate::str::contains(
                "this host already has a dockflare service: infra/dockflare",
            ));
    }
    assert!(!fx.path("srv/infra/tunnel").exists());
    new("caddy", "caddy").success();
}

/// The fixture's `stack` with a Caddy service from the template, made in
/// `infra` at `srv/infra` and moved into `stack` by hand.
fn with_caddy_outside_infra(fx: &Fixture) {
    with_infra_at(fx, "srv/infra");
    fx.holo()
        .args(["docker", "new", "caddy", "--template", "caddy"])
        .assert()
        .success();
    fs::rename(fx.path("srv/infra/caddy"), fx.path("stack/caddy")).unwrap();
}

#[test]
fn up_refuses_an_infra_template_service_outside_infra() {
    let fx = Fixture::new();
    with_caddy_outside_infra(&fx);
    let moved = "stack/caddy from the caddy template runs only in the infra stack; to move it, \
                 run `holo docker down stack`, run `holo stack new infra` unless infra is \
                 registered, move";
    fx.holo()
        .args(["docker", "up", "stack"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(moved));
    // Not even the socket detection ran.
    assert!(!fx.path("docker.log").exists());
    // With every stack, infra deploys first, then `stack` stops the run.
    fx.write("srv/infra/whoami/compose.yml", "services: {}\n");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(moved));
    let log = fx.read("docker.log");
    assert_eq!(log.matches(" up -d").count(), 1, "{log}");
    fs::remove_file(fx.path("docker.log")).unwrap();
    // An edited file still comes from the template.
    let compose = fx.read("stack/caddy/compose.yml");
    fx.write("stack/caddy/compose.yml", &format!("{compose}# mine\n"));
    fx.holo()
        .args(["docker", "up", "stack"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(moved));
}

#[test]
fn stacks_registered_through_links_keep_their_templates() {
    let fx = Fixture::unregistered();
    for name in ["infra", "base"] {
        fx.write(&format!("real/{name}/.holo-stack"), "");
        std::os::unix::fs::symlink(fx.path(&format!("real/{name}")), fx.path(name)).unwrap();
        fx.holo()
            .args(["stack", "add"])
            .arg(fx.path(name))
            .assert()
            .success();
    }
    let new = |name: &str| {
        let mut cmd = fx.holo();
        cmd.args(["docker", "new", name, "--template", "caddy"]);
        cmd.assert()
    };
    new("caddy").success();
    new("caddy2").failure().stderr(predicate::str::contains(
        "already has a caddy service: infra/caddy",
    ));
    fx.holo()
        .args(["docker", "override", "caddy", "--label", "a=b"])
        .assert()
        .success();
    assert!(fx.path("real/infra/caddy/compose.local.yml").is_file());
    fs::rename(fx.path("real/infra/caddy"), fx.path("real/base/caddy")).unwrap();
    let _ = fs::remove_file(fx.path("docker.log"));
    fx.holo()
        .args(["docker", "up", "base"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "base/caddy from the caddy template",
        ));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn config_warns_and_down_works_with_an_infra_template_outside_infra() {
    let fx = Fixture::new();
    with_caddy_outside_infra(&fx);
    fx.holo()
        .args(["docker", "config", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "stack/caddy from the caddy template runs only in the infra stack",
        ));
    assert!(fx.read("docker.log").contains(" config"));
    fx.holo()
        .args(["docker", "down", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("caddy template").not());
    assert!(fx.read("docker.log").contains(" down"));
}

#[test]
fn up_deploys_a_disabled_or_unreadable_template_service_outside_infra() {
    let fx = Fixture::new();
    with_caddy_outside_infra(&fx);
    fx.write("stack/caddy/.disabled", "");
    fx.write(
        "stack/broken/compose.yml",
        "# holo-template: template=caddy\nservices: {}\n",
    );
    fx.holo().args(["docker", "up", "stack"]).assert().success();
    assert!(fx.read("docker.log").contains(" up -d"));
}

#[test]
fn docker_new_with_an_image_leaves_infra_out() {
    let fx = Fixture::unregistered();
    with_infra_at(&fx, "srv/infra");
    new_at(&fx, "web", &[])
        .failure()
        .stderr(predicate::str::contains(
            "create a stack for apps with `holo stack new <name>`, or name it: \
             `holo docker new infra/web`",
        ));
    new_at(&fx, "infra/tool", &[]).success();
    assert!(fx.path("srv/infra/tool/compose.yml").is_file());
    fx.write("stack/redis/compose.yml", "services: {}\n");
    fx.register("stack");
    new_at(&fx, "web", &[])
        .success()
        .stderr(predicate::str::contains("run `holo docker up stack`"));
    assert!(fx.path("stack/web/compose.yml").is_file());
    fx.write("other/db/compose.yml", "services: {}\n");
    fx.register("other");
    new_at(&fx, "api", &[])
        .failure()
        .stderr(predicate::str::contains("(registered: other, stack)"));
}

#[test]
fn docker_new_needs_a_registered_stack() {
    let fx = Fixture::unregistered();
    new_at(&fx, "web", &[])
        .failure()
        .stderr(predicate::str::contains("no stacks are registered"));
    assert!(!fx.path("stack/web").exists());
}

#[test]
fn docker_new_writes_ingress_labels_and_checks_the_options() {
    let fx = Fixture::new();
    let new = |extra: &[&str]| {
        let mut cmd = fx.holo();
        cmd.args(["docker", "new", "web", "--image", "nginx:1.27"])
            .args(extra);
        cmd
    };
    for (extra, error) in [
        (&["--private"][..], "--private"),
        (&["--direct"][..], "--direct"),
        (
            &["--public", "80", "--private", "80"][..],
            "cannot be used with",
        ),
        (
            &["--direct", "80", "--public", "80"][..],
            "cannot be used with",
        ),
        (
            &["--direct", "80", "--private", "80"][..],
            "cannot be used with",
        ),
        (&["--public", "0"][..], "0"),
        (&["--public", "http"][..], "http"),
        (&["--port", "80"][..], "--port"),
    ] {
        new(extra)
            .assert()
            .failure()
            .code(2)
            .stderr(predicate::str::contains(error));
        assert!(!fx.path("stack/web").exists(), "{extra:?}");
    }

    new(&["--private", "8080"]).assert().success();
    let compose = fx.read("stack/web/compose.yml");
    assert!(
        compose.contains("      holo.ingress: \"private\"\n      holo.port: \"8080\"\n"),
        "{compose}"
    );

    fx.holo()
        .args([
            "docker",
            "new",
            "media",
            "--image",
            "plexinc/pms-docker:1.41.0",
        ])
        .args(["--direct", "32400"])
        .assert()
        .success();
    let compose = fx.read("stack/media/compose.yml");
    assert!(
        compose.contains(
            "      # Direct route through Caddy; see holo's docs/routes.md. To turn it\n"
        ) && compose.contains("      holo.ingress: \"direct\"\n      holo.port: \"32400\"\n"),
        "{compose}"
    );
    fx.holo()
        .args([
            "docker",
            "new",
            "caddy",
            "--template",
            "dockflare",
            "--direct",
            "80",
        ])
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("--direct"));
}

#[test]
fn docker_new_refuses_a_name_too_long_for_its_hostname() {
    let fx = Fixture::new();
    let long = "a".repeat(56);
    fx.holo()
        .args(["docker", "new", &long, "--image", "redis:7"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("2 to 55 lowercase letters"));
    assert!(!fx.path(&format!("stack/{long}")).exists());
    fx.holo()
        .args(["docker", "new", &long[1..], "--image", "redis:7"])
        .assert()
        .success();
}

#[test]
fn docker_new_refuses_a_registered_folder_that_is_no_stack() {
    let fx = Fixture::unregistered();
    fs::create_dir_all(fx.path("media")).unwrap();
    fx.register("media");
    fs::create_dir_all(fx.path("infra")).unwrap();
    fx.register("infra");
    for (args, stack) in [
        (&["media/redis", "--image", "redis:7"][..], "media"),
        (&["autoheal", "--template", "autoheal"], "infra"),
    ] {
        fx.holo()
            .args(["docker", "new"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "stack {stack} at {} is not a stack",
                fx.path(stack).display()
            )))
            .stderr(predicate::str::contains(format!("holo stack rm {stack}")));
    }
    assert!(!fx.path("media/redis").exists());
    assert!(!fx.path("infra/autoheal").exists());

    // A stack that holo created, with only its marker, gets the service.
    fx.write("media/.holo-stack", "");
    fx.holo()
        .args(["docker", "new", "media/redis", "--image", "redis:7"])
        .assert()
        .success();
    assert!(fx.path("media/redis/compose.yml").is_file());
}

#[test]
fn docker_new_refuses_a_name_that_a_template_service_defines() {
    let fx = Fixture::new();
    let new = |args: &[&str]| {
        let mut cmd = holo_at_home(&fx);
        cmd.args(["docker", "new"]).args(args);
        cmd
    };
    new(&["autoheal", "--template", "autoheal"])
        .assert()
        .success();
    new(&["infra/autoheal-socket-proxy", "--image", "redis:7"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "service name autoheal-socket-proxy is taken in the stack infra: the autoheal service \
             autoheal defines a Compose service of that name",
        ));
    assert!(!fx.path("home/holo/infra/autoheal-socket-proxy").exists());

    // A disabled template service still defines its helpers.
    fs::write(fx.path("home/holo/infra/autoheal/.disabled"), "").unwrap();
    new(&["infra/autoheal-socket-proxy", "--image", "redis:7"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is taken in the stack infra"));

    fx.set("public_domain", "example.com");
    new(&["dockflare", "--template", "dockflare"])
        .assert()
        .success();
    for helper in ["dockflare-redis", "dockflare-cloudflared"] {
        new(&[&format!("infra/{helper}"), "--image", "redis:7"])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "the dockflare service dockflare defines a Compose service of that name",
            ));
    }

    // A template whose helper name a service already uses.
    new(&["infra/caddy-socket-proxy", "--image", "redis:7"])
        .assert()
        .success();
    new(&["caddy", "--template", "caddy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the caddy template defines the Compose service caddy-socket-proxy, which the stack \
             infra already uses",
        ));
    assert!(!fx.path("home/holo/infra/caddy").exists());
}

#[test]
fn docker_new_reserves_the_recorded_names_of_a_renamed_template_service() {
    let fx = Fixture::new();
    let new = |args: &[&str]| {
        let mut cmd = holo_at_home(&fx);
        cmd.args(["docker", "new"]).args(args);
        cmd
    };
    new(&["watch", "--template", "autoheal"]).assert().success();
    fs::rename(
        fx.path("home/holo/infra/watch"),
        fx.path("home/holo/infra/watchdog"),
    )
    .unwrap();
    for name in ["watch-socket-proxy", "watch", "watchdog-socket-proxy"] {
        new(&[&format!("infra/{name}"), "--image", "redis:7"])
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "service name {name} is taken in the stack infra: the autoheal service watchdog"
            )));
        assert!(!fx.path(&format!("home/holo/infra/{name}")).exists());
    }
    new(&["watch", "--template", "caddy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("the autoheal service watchdog"));
    assert!(!fx.path("home/holo/infra/watch").exists());
}

#[test]
fn docker_new_creates_a_service_from_the_dockflare_template() {
    let fx = Fixture::new();
    let new = || {
        let mut cmd = holo_at_home(&fx);
        cmd.args(["docker", "new", "dockflare", "--template", "dockflare"]);
        cmd
    };
    new()
        .assert()
        .failure()
        .stderr(predicate::str::contains("holo config set public_domain"));
    assert!(!fx.path("home/holo/infra").exists());

    fx.set("public_domain", "example.com");
    new()
        .assert()
        .success()
        .stderr(predicate::str::contains("created "))
        .stderr(predicate::str::contains("holo env set TUNNEL_TOKEN"))
        .stderr(predicate::str::contains("holo env set TUNNEL_ID"))
        .stderr(predicate::str::contains("run `holo docker up infra`"))
        .stderr(predicate::str::contains("127.0.0.1:5000"))
        .stderr(predicate::str::contains(
            "https://dockflare.example.com: public, behind Dockflare's own login",
        ))
        .stderr(predicate::str::contains(
            "to turn the UI route off, run \
             `holo docker override dockflare --label dockflare.enable=false`",
        ));
    let compose = fx.read("home/holo/infra/dockflare/compose.yml");
    assert!(
        compose.contains("\n  \"dockflare-cloudflared\":\n"),
        "{compose}"
    );
    let (header, _) = compose.split_once('\n').unwrap();
    let (version, hash) = header
        .strip_prefix("# holo-template: template=dockflare version=")
        .and_then(|rest| rest.split_once(" service=dockflare sha256="))
        .unwrap_or_else(|| panic!("{header}"));
    assert!(version.parse::<u32>().is_ok(), "{header}");
    assert_eq!(hash.len(), 64, "{header}");
    fx.holo()
        .args(["docker", "ls", "infra"])
        .assert()
        .success()
        .stdout(predicate::str::contains("enabled   dockflare"));

    // A host runs one service of an infra template.
    new().assert().failure().stderr(predicate::str::contains(
        "this host already has a dockflare service: infra/dockflare; a host runs one",
    ));
}

#[test]
fn docker_new_needs_exactly_one_of_image_and_template() {
    let fx = Fixture::new();
    let cases: [(&[&str], &[&str]); 5] = [
        (&[], &["--image", "--template"]),
        (
            &["--template", "dockflare", "--image", "nginx:1.27"],
            &["--image", "--template"],
        ),
        (
            &["--template", "dockflare", "--public", "5000"],
            &["--template", "--public"],
        ),
        (
            &["--template", "dockflare", "--private", "5000"],
            &["--template", "--private"],
        ),
        (
            &["--template", "caddy", "--direct", "5000"],
            &["--template", "--direct"],
        ),
    ];
    for (extra, names) in cases {
        let mut assert = fx
            .holo()
            .args(["docker", "new", "proxy"])
            .args(extra)
            .assert()
            .code(2);
        for name in names {
            assert = assert.stderr(predicate::str::contains(*name));
        }
        assert!(!fx.path("stack/proxy").exists(), "{extra:?}");
    }
}

#[test]
fn service_names_must_be_unique_across_registered_stacks() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.write("other/redis/compose.yml", "services: {}\n");

    fx.holo()
        .args(["docker", "config", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "service redis also exists in the registered stack second",
        ))
        .stderr(predicate::str::contains("cloudflared also exists").not());
    // The check reads directories only, so no docker command is added.
    assert_eq!(
        fx.read("docker.log"),
        "context inspect --format {{.Endpoints.docker.Host}}\n\
         compose -f .compose.auto.next.yml --profile * config --services\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --quiet\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --format json\n\
         compose -f .compose.auto.yml -f .compose.auto.labels.yml config --no-interpolate --format json\n"
    );

    fx.holo()
        .args(["docker", "new", "stack/web", "--image", "nginx:1.27"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "service web already exists in the registered stack second",
        ));
    assert!(!fx.path("stack/web").exists());

    // A registered stack that cannot be read is skipped.
    fs::remove_dir_all(fx.path("other")).unwrap();
    fx.holo()
        .args(["docker", "new", "stack/web", "--image", "nginx:1.27"])
        .assert()
        .success();
}

#[test]
fn duplicate_service_names_get_no_tunnel_route() {
    let fx = ingress_fixture(PUBLIC_REDIS);
    fx.write("other/redis/compose.yml", "services: {}\n");
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("other"))
        .args(["--name", "second"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "config", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("tunnel route").not());
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
}

#[test]
fn env_set_get_list_unset_and_path() {
    let fx = Fixture::new();
    fx.holo()
        .args(["-vv", "env", "set", "TUNNEL_TOKEN"])
        .write_stdin("abc123xyz\n")
        .assert()
        .success()
        .stderr(predicate::str::contains("stored TUNNEL_TOKEN in"))
        .stderr(predicate::str::contains("abc123xyz").not());
    fx.store("PIN", "1234");
    fx.holo()
        .args(["env", "get", "TUNNEL_TOKEN"])
        .assert()
        .success()
        .stdout("abc123xyz\n");
    fx.holo()
        .arg("env")
        .assert()
        .success()
        .stdout("PIN           ********\nTUNNEL_TOKEN  a********z\n");
    let mode = fs::metadata(fx.path("env.toml"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    fx.holo()
        .args(["env", "path"])
        .assert()
        .success()
        .stdout(format!("{}\n", fx.path("env.toml").display()));

    fx.holo()
        .args(["env", "unset", "PIN"])
        .assert()
        .success()
        .stderr(predicate::str::contains("removed PIN from"));
    fx.holo()
        .args(["env", "unset", "PIN"])
        .assert()
        .success()
        .stderr(predicate::str::contains("PIN was not stored in"));
    fx.holo()
        .args(["env", "get", "PIN"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("`PIN` is not stored"));
}

/// Ten preferences with valid values.
const TEN_PREFERENCES: [(&str, &str); 10] = [
    ("data_dir", "/srv"),
    ("docker_network", "holo"),
    ("public_domain", "example.com"),
    ("public_ip", "192.0.2.1"),
    ("lan_ip", "192.0.2.2"),
    ("hostname", "server-1"),
    ("timezone", "Europe/London"),
    ("uid", "1000"),
    ("gid", "1000"),
    ("docker_gid", "999"),
];

#[test]
fn concurrent_config_sets_keep_every_value() {
    let fx = Fixture::new();
    let args: Vec<[&str; 4]> = TEN_PREFERENCES
        .iter()
        .map(|(key, value)| ["config", "set", key, value])
        .collect();
    let commands: Vec<(&[&str], &str)> = args.iter().map(|a| (&a[..], "")).collect();
    assert_all_succeeded(&fx.run_together(&commands));
    for (key, value) in TEN_PREFERENCES {
        fx.holo()
            .args(["config", "get", key])
            .assert()
            .success()
            .stdout(format!("{value}\n"));
    }
}

#[test]
fn concurrent_env_sets_keep_every_variable() {
    let fx = Fixture::new();
    let names: Vec<String> = (0..10).map(|n| format!("VAR_{n}")).collect();
    let values: Vec<String> = (0..10).map(|n| format!("value-{n}")).collect();
    let args: Vec<[&str; 3]> = names.iter().map(|name| ["env", "set", name]).collect();
    let commands: Vec<(&[&str], &str)> = args
        .iter()
        .zip(&values)
        .map(|(a, value)| (&a[..], value.as_str()))
        .collect();
    assert_all_succeeded(&fx.run_together(&commands));
    for (name, value) in names.iter().zip(&values) {
        fx.holo()
            .args(["env", "get", name])
            .assert()
            .success()
            .stdout(format!("{value}\n"));
    }
    let mode = fs::metadata(fx.path("env.toml"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn env_set_and_config_set_at_the_same_time_keep_both() {
    let fx = Fixture::unregistered();
    let results = fx.run_together(&[
        (&["env", "set", "TUNNEL_TOKEN"], "abc123xyz"),
        (&["config", "set", "hostname", "server-1"], ""),
    ]);
    assert_all_succeeded(&results);
    // Each waits naming the file it changes.
    assert!(
        results[0]
            .1
            .contains(&format!("{WAITING} {}", fx.path("env.toml").display())),
        "{}",
        results[0].1
    );
    assert!(
        results[1]
            .1
            .contains(&format!("{WAITING} {}", fx.path("config.toml").display())),
        "{}",
        results[1].1
    );
    assert_eq!(fx.read("config.toml"), "hostname = \"server-1\"\n");
    fx.holo()
        .args(["env", "get", "TUNNEL_TOKEN"])
        .assert()
        .success()
        .stdout("abc123xyz\n");
}

#[test]
fn concurrent_stack_adds_register_every_stack() {
    let fx = Fixture::unregistered();
    let dirs: Vec<String> = (0..10)
        .map(|n| {
            fx.write(&format!("s{n}/web/compose.yml"), "services: {}\n");
            fx.path(&format!("s{n}")).display().to_string()
        })
        .collect();
    let args: Vec<[&str; 3]> = dirs.iter().map(|dir| ["stack", "add", dir]).collect();
    let commands: Vec<(&[&str], &str)> = args.iter().map(|a| (&a[..], "")).collect();
    assert_all_succeeded(&fx.run_together(&commands));
    let expected: Vec<String> = dirs
        .iter()
        .enumerate()
        .map(|(n, dir)| format!("enabled   s{n}  {dir}\n"))
        .collect();
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(expected.concat());
}

#[test]
fn only_one_of_two_stacks_with_the_same_name_registers() {
    let fx = Fixture::new();
    for dir in ["media-a", "media-b"] {
        fx.write(&format!("{dir}/web/compose.yml"), "services: {}\n");
    }
    let (a, b) = (
        fx.path("media-a").display().to_string(),
        fx.path("media-b").display().to_string(),
    );
    let results = fx.run_together(&[
        (&["stack", "add", &a, "--name", "media"], ""),
        (&["stack", "add", &b, "--name", "media"], ""),
    ]);
    let failed: Vec<&String> = results
        .iter()
        .filter(|(success, _)| !success)
        .map(|(_, stderr)| stderr)
        .collect();
    assert_eq!(failed.len(), 1, "{results:?}");
    assert!(
        failed[0].contains("a stack named `media` is already registered"),
        "{}",
        failed[0]
    );
    assert_eq!(fx.read("config.toml").matches("media = ").count(), 1);
}

#[test]
fn the_lock_file_is_private_and_stays() {
    let fx = Fixture::new();
    fx.set("hostname", "server-1");
    let meta = fs::symlink_metadata(fx.path(".config.toml.lock")).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_link_at_the_lock_path_stops_the_change() {
    let fx = Fixture::unregistered();
    std::os::unix::fs::symlink(fx.path("target"), fx.path(".config.toml.lock")).unwrap();
    fx.holo()
        .args(["config", "set", "hostname", "server-1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(".config.toml.lock"));
    assert!(!fx.path("config.toml").exists());
    assert!(!fx.path("target").exists());
}

#[test]
fn a_waiting_change_keeps_what_another_command_saved() {
    let fx = Fixture::new();
    let lock = fx.hold_lock();
    let mut command = fx.spawn(&["config", "set", "hostname", "server-1"], "");
    let deadline = Instant::now() + CHILD_TIMEOUT;
    command.wait_for(WAITING, deadline);
    // Another command saves a preference while this one waits.
    fx.write("config.toml", "timezone = \"Europe/London\"\n");
    drop(lock);
    let (success, stderr) = command.finish(deadline);
    assert!(success, "{stderr}");
    assert!(
        stderr.contains(&format!("{WAITING} {}", fx.path("config.toml").display())),
        "{stderr}"
    );
    assert_eq!(
        fx.read("config.toml"),
        "hostname = \"server-1\"\ntimezone = \"Europe/London\"\n"
    );
}

#[test]
fn readers_do_not_wait_for_the_lock() {
    let fx = Fixture::new();
    let _lock = fx.hold_lock();
    for args in [
        &["config", "get", "data_dir"][..],
        &["env"],
        &["stack", "ls"],
    ] {
        fx.holo()
            .args(args)
            .timeout(Duration::from_secs(10))
            .assert()
            .success();
    }
}

#[test]
fn env_set_warns_about_a_readable_file_once() {
    let fx = Fixture::new();
    fx.write("env.toml", "A = \"1\"\n");
    fs::set_permissions(fx.path("env.toml"), fs::Permissions::from_mode(0o644)).unwrap();
    let output = fx
        .holo()
        .args(["env", "set", "B"])
        .write_stdin("2")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.matches("other users can read").count(),
        1,
        "{stderr}"
    );
}

#[test]
fn env_list_marks_a_variable_the_environment_overrides() {
    let fx = Fixture::new();
    fx.holo()
        .args(["env", "set", "TUNNEL_TOKEN", "abc123xyz"])
        .env("TUNNEL_TOKEN", "override-value")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "TUNNEL_TOKEN is set in the environment and overrides the stored value",
        ));
    fx.holo()
        .arg("env")
        .env("TUNNEL_TOKEN", "override-value")
        .assert()
        .success()
        .stdout("TUNNEL_TOKEN  o********e (from the environment)\n");
    fx.holo()
        .args(["env", "get", "TUNNEL_TOKEN"])
        .env("TUNNEL_TOKEN", "override-value")
        .assert()
        .success()
        .stdout("override-value\n");
}

#[test]
fn env_rejects_invalid_names_and_values_without_echoing_them() {
    let fx = Fixture::new();
    let cases: [(&[&str], &str); 7] = [
        (&["env", "set", "tunnel_token", "x"], "uppercase letter"),
        // A second value, as from an unquoted value with a space.
        (
            &["env", "set", "TUNNEL_TOKEN", "first", "s3cr3t-word"],
            "takes one value",
        ),
        (
            &["env", "set", "TUNNEL_TOKEN", "x", "--s3cr3t-word"],
            "takes one value",
        ),
        // A misplaced value that looks like an option lands in the name.
        (&["env", "set", "--s3cr3t-value"], "uppercase letter"),
        (
            &["env", "set", "HOLO_DATA_DIR", "/srv"],
            "use `holo config`",
        ),
        (
            &["env", "set", "TUNNEL_TOKEN", ""],
            "holo env unset TUNNEL_TOKEN",
        ),
        // Swapped arguments: the value lands in the name.
        (
            &["env", "set", "s3cr3t-value", "TUNNEL_TOKEN"],
            "uppercase letter",
        ),
    ];
    for (args, expected) in cases {
        fx.holo()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(expected))
            .stderr(predicate::str::contains("s3cr3t").not());
    }
    fx.holo()
        .args(["env", "set", "TUNNEL_TOKEN"])
        .write_stdin("s3cr3t\0value")
        .assert()
        .failure()
        .stderr(predicate::str::contains("NUL"))
        .stderr(predicate::str::contains("s3cr3t").not());
    assert!(!fx.path("env.toml").exists());
}

#[test]
fn env_set_stores_a_value_that_starts_with_a_dash() {
    let fx = Fixture::new();
    for value in ["--example-value", "-abc"] {
        fx.holo()
            .args(["env", "set", "TUNNEL_TOKEN", value])
            .assert()
            .success()
            .stderr(predicate::str::contains(value).not());
        fx.holo()
            .args(["env", "get", "TUNNEL_TOKEN"])
            .assert()
            .success()
            .stdout(format!("{value}\n"));
    }
}

#[test]
fn env_set_parse_errors_never_show_an_argument() {
    let fx = Fixture::new();
    for args in [
        &["env", "set", "TUNNEL_TOKEN", "--help=s3cr3t"][..],
        &["env", "set", "TUNNEL_TOKEN", "--verbose=s3cr3t"],
        &["env", "set", "TUNNEL_TOKEN", "x", "--quiet=s3cr3t"],
        &["-v", "env", "set", "TUNNEL_TOKEN", "--quiet=s3cr3t"],
    ] {
        fx.holo()
            .args(args)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("holo env set NAME -- VALUE"))
            .stderr(predicate::str::contains("s3cr3t").not());
    }
    assert!(!fx.path("env.toml").exists());

    fx.holo()
        .args(["env", "set", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Store a variable"));
    fx.holo()
        .args(["env", "set", "TUNNEL_TOKEN", "--", "--help=x"])
        .assert()
        .success();
    // Other commands keep clap's own error.
    fx.holo()
        .args(["config", "get", "--bogus-flag"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--bogus-flag"));
}

#[test]
fn a_broken_env_file_stops_every_command_without_showing_it() {
    let fx = Fixture::new();
    fx.write("env.toml", "A = \"ok\"\nB = s3cr3t\n");
    fx.holo()
        .arg("config")
        .assert()
        .failure()
        .stderr(predicate::str::contains("env.toml"))
        .stderr(predicate::str::contains("invalid TOML at line 2"))
        .stderr(predicate::str::contains("s3cr3t").not());
}

#[test]
fn stored_variables_reach_docker_and_plugins_but_trace_masks_them() {
    let fx = Fixture::new();
    fx.store("TUNNEL_TOKEN", "s3cr3t-token");
    fx.holo()
        .args(["-vv", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("with TUNNEL_TOKEN=s********n"))
        .stderr(predicate::str::contains("with HOLO_DATA_DIR=/opt"))
        .stderr(predicate::str::contains("s3cr3t").not());
    assert!(
        fx.read("docker.env")
            .contains("TUNNEL_TOKEN=s3cr3t-token\n")
    );
    let plain_env = fx.read("non-interpolating.env");
    assert!(plain_env.contains("=== context inspect "), "{plain_env}");
    assert!(plain_env.contains("--no-interpolate"), "{plain_env}");
    assert!(plain_env.contains("HOLO_DATA_DIR=/opt\n"), "{plain_env}");
    assert!(!plain_env.contains("TUNNEL_TOKEN="), "{plain_env}");

    // A non-empty variable in holo's environment wins.
    fx.holo()
        .args(["docker", "config"])
        .env("TUNNEL_TOKEN", "from-env")
        .assert()
        .success();
    assert!(fx.read("docker.env").contains("TUNNEL_TOKEN=from-env\n"));

    fx.holo()
        .args(["-vv", "token"])
        .assert()
        .success()
        .stdout("token=s3cr3t-token\n")
        .stderr(predicate::str::contains("with TUNNEL_TOKEN=s********n"))
        .stderr(predicate::str::contains("s3cr3t").not());
}

fn assert_no_stored_secrets(log: &str, commands: &[&str]) {
    for expected in commands {
        assert!(log.contains(expected), "missing {expected} in:\n{log}");
    }
    assert!(!log.contains("TUNNEL_TOKEN="), "{log}");
    assert!(!log.contains("GHCR_TOKEN="), "{log}");
}

#[test]
fn plain_docker_and_host_probes_in_up_never_receive_env_toml_secrets() {
    let fx = Fixture::new().with_bin("probe-id");
    fx.store("TUNNEL_TOKEN", "s3cr3t-token");
    fx.store("GHCR_TOKEN", "ghcr-s3cr3t");

    fx.holo().args(["docker", "up"]).assert().success();

    let compose_env = fx.read("docker.env");
    assert!(
        compose_env.contains("TUNNEL_TOKEN=s3cr3t-token\n"),
        "{compose_env}"
    );
    let plain_env = fx.read("non-interpolating.env");
    assert!(plain_env.contains("HOLO_DATA_DIR=/opt\n"), "{plain_env}");
    assert_no_stored_secrets(
        &plain_env,
        &[
            "=== context inspect ",
            "=== login ghcr.io ",
            "=== network ls",
            "=== network create ",
            "=== ps -a ",
            "--no-interpolate",
        ],
    );

    let id_env = fx.read("id.env");
    assert_no_stored_secrets(&id_env, &[]);
    assert!(!id_env.contains("HOLO_DATA_DIR="), "{id_env}");
}

#[test]
fn docker_ops_commands_never_receive_env_toml_secrets() {
    let ops = Fixture::new().with_bin("ops");
    ops.store("TUNNEL_TOKEN", "s3cr3t-token");
    ops.write("ps-output", "stack\tredis\tredis\trunning\tUp 1 hour\t\n");
    ops.holo().args(["docker", "ps"]).assert().success();
    ops.holo()
        .args(["docker", "logs", "redis"])
        .assert()
        .success();
    ops.holo()
        .args(["docker", "restart", "redis"])
        .assert()
        .success();
    ops.holo()
        .args(["docker", "exec", "redis", "--", "true"])
        .assert()
        .success();

    let ops_env = ops.read("non-interpolating.env");
    assert!(ops_env.contains("HOLO_DATA_DIR=/opt\n"), "{ops_env}");
    assert_no_stored_secrets(
        &ops_env,
        &["=== ps ", "=== logs ", "=== restart ", "=== exec "],
    );
}

#[test]
fn docker_warns_about_variables_set_by_holo_env_and_the_stack_env() {
    let fx = Fixture::new();
    fx.write("stack/.env", "TUNNEL_TOKEN=file-s3cret\nOTHER=1\n");
    fx.store("TUNNEL_TOKEN", "stored-s3cret");
    let warning = "TUNNEL_TOKEN is set by holo env and in";
    for command in ["config", "up"] {
        fx.holo()
            .args(["docker", command])
            .assert()
            .success()
            .stderr(predicate::str::contains(warning))
            .stderr(predicate::str::contains("uses the value from holo env"))
            .stderr(predicate::str::contains("OTHER").not())
            .stderr(predicate::str::contains("s3cret").not());
    }
    fx.holo()
        .args(["docker", "config"])
        .env("TUNNEL_TOKEN", "env-s3cret")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "uses the value from holo's environment",
        ))
        .stderr(predicate::str::contains("s3cret").not());
    fx.holo()
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains(warning).not());
}

#[test]
fn only_up_and_config_with_stored_variables_read_the_stack_env() {
    let fx = Fixture::new();
    // A directory where .env should be: reading it fails.
    fs::create_dir_all(fx.path("stack/.env")).unwrap();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(".env").not());
    fx.holo().args(["docker", "down"]).assert().success();
    fx.holo().args(["docker", "up"]).assert().failure();

    fx.store("TUNNEL_TOKEN", "stored-s3cret");
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("not checking .env"));
    fx.holo().args(["docker", "down"]).assert().success();
}

const INSPECT: &str = "context inspect --format {{.Endpoints.docker.Host}}\n";

#[test]
fn a_set_docker_gid_reaches_docker_without_detection() {
    let fx = Fixture::new();
    fx.set("docker_gid", "1001");
    fx.holo().args(["docker", "config"]).assert().success();
    assert!(fx.read("docker.env").contains("HOLO_DOCKER_GID=1001\n"));
    assert!(!fx.read("docker.log").contains(INSPECT));

    // The environment override counts as set too.
    let fx = Fixture::new();
    fx.holo()
        .env("HOLO_DOCKER_GID", "1001")
        .args(["docker", "config"])
        .assert()
        .success();
    assert!(fx.read("docker.env").contains("HOLO_DOCKER_GID=1001\n"));
    assert!(!fx.read("docker.log").contains(INSPECT));
}

#[test]
fn a_remote_endpoint_detects_no_gid_and_is_never_logged() {
    let fx = Fixture::new();
    fx.write("endpoint", "ssh://admin@192.0.2.1\n");
    fx.holo()
        .args(["-vv", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "not detecting the Docker socket's GID",
        ))
        .stderr(predicate::str::contains("admin").not())
        .stderr(predicate::str::contains("192.0.2.1").not());
    assert!(fx.read("docker.log").starts_with(INSPECT));
    assert!(!fx.read("docker.env").contains("HOLO_DOCKER_GID"));
}

#[test]
fn a_failing_inspect_still_deploys() {
    let fx = Fixture::new();
    fx.write("inspect-fails", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("stack is up"));
    assert!(!fx.read("docker.env").contains("HOLO_DOCKER_GID"));
}

#[test]
fn every_stack_is_checked_for_the_docker_gid() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(fx.read("docker.log").matches(INSPECT).count(), 2);
}

const REDIS_LOCAL: &str = "stack/redis/compose.local.yml";

/// A fixture whose `docker` can fail validation on request, and whose
/// editors are on `PATH`.
fn override_fixture() -> Fixture {
    let fx = Fixture::new().with_bin("override");
    fx.write(
        "resolved.json",
        r#"{"services":{"redis":{"networks":{"default":null}}}}"#,
    );
    fx.write("networks", "holo\n");
    fx
}

fn generated(fx: &Fixture) -> Vec<Option<String>> {
    [
        ".compose.auto.yml",
        ".compose.auto.labels.yml",
        ".compose.auto.ingress.yml",
    ]
    .iter()
    .map(|name| fs::read_to_string(fx.path(&format!("stack/{name}"))).ok())
    .collect()
}

#[test]
fn override_sets_labels_and_variables_and_keeps_comments() {
    let fx = Fixture::new();
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--label",
            "holo.ingress=private",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "set label holo.ingress of stack/redis",
        ))
        .stderr(predicate::str::contains("configuration is valid"))
        .stderr(predicate::str::contains(
            "run `holo docker up stack` to apply",
        ));
    assert_eq!(
        fx.read(REDIS_LOCAL),
        "services:\n  \"redis\":\n    labels:\n      \"holo.ingress\": \"private\"\n"
    );
    assert!(
        fx.read("stack/.compose.auto.yml")
            .contains("      - \"./redis/compose.local.yml\"\n")
    );

    fx.write(
        REDIS_LOCAL,
        "# mine\nservices:\n  \"redis\":\n    labels:\n      \"holo.ingress\": \"private\" # why\n",
    );
    fx.holo()
        .args(["docker", "override", "redis", "--label", "b=2"])
        .args(["--env", "TZ=UTC"])
        .assert()
        .success()
        .stderr(predicate::str::contains("set variable TZ of stack/redis"));
    assert_eq!(
        fx.read(REDIS_LOCAL),
        "# mine\nservices:\n  \"redis\":\n    labels:\n      \"holo.ingress\": \"private\" # why\n      \
         \"b\": \"2\"\n    environment:\n      \"TZ\": \"UTC\"\n"
    );
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--unset-label",
            "holo.ingress",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "removed label holo.ingress of stack/redis",
        ));
    assert_eq!(
        fx.read(REDIS_LOCAL),
        "# mine\nservices:\n  \"redis\":\n    labels:\n      \"b\": \"2\"\n    environment:\n      \
         \"TZ\": \"UTC\"\n"
    );
}

#[test]
fn override_without_a_change_writes_nothing_and_runs_no_docker() {
    let fx = Fixture::new();
    let local = "services:\n  \"redis\":\n    labels:\n      \"a\": \"1\"\n";
    fx.write(REDIS_LOCAL, local);
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--label",
            "a=1",
            "--unset-env",
            "TZ",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "label a of stack/redis already has that value",
        ))
        .stderr(predicate::str::contains(
            "variable TZ is not set in stack/redis/compose.local.yml",
        ))
        .stderr(predicate::str::contains("no change to"));
    assert_eq!(fx.read(REDIS_LOCAL), local);
    assert!(!fx.path("docker.log").exists());

    // An unset of a missing file creates nothing.
    fs::remove_file(fx.path(REDIS_LOCAL)).unwrap();
    fx.holo()
        .args(["docker", "override", "redis", "--unset-label", "a"])
        .assert()
        .success();
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_removes_a_file_left_empty() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .success();
    assert!(
        fx.read("stack/.compose.auto.yml")
            .contains("compose.local.yml")
    );
    fx.holo()
        .args(["docker", "override", "redis", "--unset-label", "a"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "redis/compose.local.yml: nothing was left in it",
        ))
        .stderr(predicate::str::contains(
            "run `holo docker up stack` to apply",
        ));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(
        !fx.read("stack/.compose.auto.yml")
            .contains("compose.local.yml")
    );

    // A comment keeps the file, without the emptied service.
    fx.write(
        REDIS_LOCAL,
        "# mine\nservices:\n  redis:\n    labels:\n      a: \"1\"\n",
    );
    fx.holo()
        .args(["docker", "override", "redis", "--unset-label", "a"])
        .assert()
        .success()
        .stderr(predicate::str::contains("nothing was left").not());
    assert_eq!(fx.read(REDIS_LOCAL), "# mine\n");
}

#[test]
fn override_puts_back_a_deleted_file_when_the_check_fails() {
    use std::os::unix::fs::MetadataExt as _;

    let fx = override_fixture();
    let local = "services:\n  redis:\n    labels:\n      a: \"1\"\n";
    fx.write(REDIS_LOCAL, local);
    let path = fx.path(REDIS_LOCAL);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let ino_before = fs::metadata(&path).unwrap().ino();
    fail_quiet(&fx, "1\n");
    fx.holo()
        .args(["docker", "override", "redis", "--unset-label", "a"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("removed label").not())
        .stderr(predicate::str::contains("nothing was left in it").not())
        .stderr(predicate::str::contains(
            "the change makes the stack's configuration invalid",
        ));
    assert_eq!(fx.read(REDIS_LOCAL), local);
    assert_ne!(fs::metadata(&path).unwrap().ino(), ino_before);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
}

#[test]
fn override_refuses_bad_arguments_without_showing_them() {
    let fx = Fixture::new();
    for (args, message) in [
        (&["--env", "example-value"][..], "--env needs KEY=VALUE"),
        (&["--env", "--example-value"], "--env needs KEY=VALUE"),
        (
            &["--env", "--example-value=abc"],
            "--env needs KEY=VALUE, not a flag",
        ),
        (
            &[
                "--unset-label",
                "example-value",
                "--unset-label",
                "example-value",
            ],
            "--unset-label names the same key more than once",
        ),
        (
            &["--unset-env", "A=example-value"],
            "an argument of --unset-env is not a valid",
        ),
        (&["--env", "A=1", "example-value"], "takes one service"),
        (&["--env", "1TZ=UTC"], "`1TZ` is not a valid variable name"),
        (
            &["--label", "a=1", "--unset-label", "a"],
            "label `a` is given more than once",
        ),
    ] {
        fx.holo()
            .args(["docker", "override", "redis"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(message))
            .stderr(predicate::str::contains("example-value").not());
    }
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());

    // The arguments are checked before holo looks for the service.
    fx.holo()
        .args(["docker", "override", "missing/redis", "junk"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("takes one service"))
        .stderr(predicate::str::contains("missing").not());
}

#[test]
fn override_refuses_files_and_links_it_cannot_edit() {
    let fx = Fixture::new();
    let list = "services:\n  redis:\n    labels:\n      - a=1\n";
    fx.write(REDIS_LOCAL, list);
    fx.holo()
        .args(["docker", "override", "redis", "--label", "b=2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("line 4: a list instead of a map"))
        .stderr(predicate::str::contains(
            "edit it with `holo docker override stack/redis`",
        ));
    assert_eq!(fx.read(REDIS_LOCAL), list);

    fs::remove_file(fx.path(REDIS_LOCAL)).unwrap();
    fx.write("elsewhere.yml", "services: {}\n");
    std::os::unix::fs::symlink(fx.path("elsewhere.yml"), fx.path(REDIS_LOCAL)).unwrap();
    fx.holo()
        .args(["docker", "override", "redis", "--label", "b=2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a link"));
    assert_eq!(fx.read("elsewhere.yml"), "services: {}\n");

    std::os::unix::fs::symlink(fx.path("stack/cloudflared"), fx.path("stack/linked")).unwrap();
    fx.holo()
        .args(["docker", "override", "linked", "--label", "b=2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("behind a link"));
    assert!(!fx.path("stack/cloudflared/compose.local.yml").exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_refuses_to_change_a_scalar_at_the_end_of_the_file() {
    let fx = Fixture::new();
    let open = "services:\n  cloudflared:\n    environment:\n      TOKEN: |\n        s3cret-value";
    fx.write(REDIS_LOCAL, open);
    fx.holo()
        .args(["docker", "override", "redis", "--label", "b=2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "line 5: a block scalar without a line end at the end of the file",
        ))
        .stderr(predicate::str::contains(
            "edit it with `holo docker override stack/redis`",
        ))
        .stderr(predicate::str::contains("s3cret-value").not());
    assert_eq!(fx.read(REDIS_LOCAL), open);
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_keeps_a_line_of_spaces_at_the_end_of_a_scalar() {
    let fx = Fixture::new();
    let scalar = format!(
        "services:\n  redis:\n    environment:\n      TOKEN: |\n        s3cret-value\n{}\n",
        " ".repeat(10)
    );
    fx.write(REDIS_LOCAL, &scalar);
    fx.holo()
        .args(["docker", "override", "redis", "--label", "b=2"])
        .assert()
        .success()
        .stderr(predicate::str::contains("s3cret-value").not());
    assert_eq!(
        fx.read(REDIS_LOCAL),
        format!("{scalar}    labels:\n      \"b\": \"2\"\n")
    );
}

#[test]
fn override_refuses_an_unset_that_joins_a_comment_to_a_scalar() {
    let fx = Fixture::new();
    let text = "services:\n  redis:\n    command: |-\n      --save 60\n    labels:\n      # s3cret-note\n      a: \"1\"\n";
    fx.write(REDIS_LOCAL, text);
    fx.holo()
        .args(["docker", "override", "redis", "--unset-label", "a"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "line 6: a comment or spaces that would join a block scalar",
        ))
        .stderr(predicate::str::contains(
            "edit it with `holo docker override stack/redis`",
        ))
        .stderr(predicate::str::contains("s3cret-note").not());
    assert_eq!(fx.read(REDIS_LOCAL), text);
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_refuses_files_the_line_editor_misreads() {
    let fx = Fixture::new();
    let quoted =
        "services:\n  redis:\n    environment:\n      TEXT: 'first-s3cret\n    #second-s3cret'\n";
    let bom = "\u{feff}services:\n  redis:\n    labels:\n      a: \"1\"\n";
    let own_line = "services:\n  cloudflared:\n    environment:\n      TOKEN:\n        |\n        s3cret-value";
    for (text, args, message) in [
        (
            own_line,
            ["--label", "a=1"],
            "line 5: a block scalar that starts on its own line",
        ),
        (
            quoted,
            ["--label", "a=1"],
            "line 4: a quoted value over several lines",
        ),
        (bom, ["--unset-label", "a"], "line 1: a byte order mark"),
    ] {
        fx.write(REDIS_LOCAL, text);
        fx.holo()
            .args(["docker", "override", "redis"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(message))
            .stderr(predicate::str::contains(
                "edit it with `holo docker override stack/redis`",
            ))
            .stderr(predicate::str::contains("s3cret").not());
        assert_eq!(fx.read(REDIS_LOCAL), text);
    }
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_keeps_a_private_mode() {
    let fx = Fixture::new();
    fx.write(REDIS_LOCAL, "services:\n  redis:\n    image: \"x\"\n");
    fs::set_permissions(fx.path(REDIS_LOCAL), fs::Permissions::from_mode(0o600)).unwrap();
    fx.holo()
        .args(["docker", "override", "redis", "--env", "A=1"])
        .assert()
        .success();
    let mode = fs::metadata(fx.path(REDIS_LOCAL))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(
        fx.read(REDIS_LOCAL)
            .ends_with("    environment:\n      \"A\": \"1\"\n")
    );
}

/// Makes the `config --quiet` runs of the next command whose numbers are
/// `runs` fail.
fn fail_quiet(fx: &Fixture, runs: &str) {
    let _ = fs::remove_file(fx.path("quiet-count"));
    fx.write("fail-quiet", runs);
}

#[test]
fn override_hides_the_value_of_an_interpolation_error() {
    let fx = override_fixture();
    fx.holo()
        .args([
            "-vv",
            "docker",
            "override",
            "redis",
            "--env",
            "TOKEN=s3cr3t-${",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "invalid interpolation format for services.redis.environment.TOKEN. \
             (holo hides the rest: it can quote the value; write $$ for a literal $)",
        ))
        .stderr(predicate::str::contains(
            "checking the stack again without the change",
        ))
        .stderr(predicate::str::contains("s3cr3t").not());
    assert!(!fx.path(REDIS_LOCAL).exists());
}

#[test]
fn override_rolls_back_a_change_that_breaks_the_stack() {
    let fx = override_fixture();
    fx.holo().args(["docker", "config"]).assert().success();
    let before = generated(&fx);
    // The edit fails its check, and the check without it passes.
    fail_quiet(&fx, "1\n");
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid compose project"))
        .stderr(predicate::str::contains(
            "checking the stack again without the change",
        ))
        .stderr(predicate::str::contains(
            "the change makes the stack's configuration invalid",
        ))
        .stderr(predicate::str::contains(
            "the flags wrote under the Compose service redis",
        ))
        .stderr(predicate::str::contains(
            "give that name with --compose-service",
        ))
        .stderr(predicate::str::contains("holo docker override stack/redis"));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert_eq!(generated(&fx), before);

    // An existing file gets its old bytes back.
    let local = "services:\n  redis:\n    labels:\n      a: \"1\"\n";
    fx.write(REDIS_LOCAL, local);
    fs::remove_file(fx.path("fail-quiet")).unwrap();
    fx.holo().args(["docker", "config"]).assert().success();
    let before = generated(&fx);
    fail_quiet(&fx, "1\n");
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("holo docker override stack/redis"));
    assert_eq!(fx.read(REDIS_LOCAL), local);
    assert_eq!(generated(&fx), before);
}

#[test]
fn override_writes_under_a_named_compose_service() {
    let fx = override_fixture();
    let local = "services:\n  redis:\n    labels:\n      a: \"1\"\n";
    fx.write(REDIS_LOCAL, local);
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--compose-service",
            "redis-sentinel",
            "--label",
            "autoheal=false",
            "--unset-label",
            "b",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "set label autoheal of redis-sentinel in stack/redis",
        ))
        .stderr(predicate::str::contains(
            "label b is not set for redis-sentinel in stack/redis/compose.local.yml",
        ));
    assert_eq!(
        fx.read(REDIS_LOCAL),
        format!("{local}  \"redis-sentinel\":\n    labels:\n      \"autoheal\": \"false\"\n")
    );
    // Its last entry gone, the helper service leaves the file as it was.
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--compose-service",
            "redis-sentinel",
            "--unset-label",
            "autoheal",
        ])
        .assert()
        .success();
    assert_eq!(fx.read(REDIS_LOCAL), local);
}

#[test]
fn override_refuses_a_compose_service_without_an_edit_flag_or_a_valid_name() {
    let fx = override_fixture();
    for (args, error) in [
        (
            &["--compose-service", "redis-sentinel"][..],
            "--compose-service needs --label, --env, --unset-label or --unset-env",
        ),
        (
            &["--compose-service", "a b", "--label", "a=1"][..],
            "--compose-service needs a Compose service name",
        ),
    ] {
        fx.holo()
            .args(["docker", "override", "redis"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(error));
    }
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_restores_the_file_for_a_compose_service_the_stack_lacks() {
    let fx = override_fixture();
    let local = "services:\n  redis:\n    labels:\n      a: \"1\"\n";
    fx.write(REDIS_LOCAL, local);
    fail_quiet(&fx, "1\n");
    fx.holo()
        .args([
            "docker",
            "override",
            "redis",
            "--compose-service",
            "sentinel",
            "--label",
            "a=1",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the flags wrote under the Compose service sentinel",
        ))
        .stderr(predicate::str::contains("--compose-service"));
    assert_eq!(fx.read(REDIS_LOCAL), local);
}

#[test]
fn override_says_when_the_stack_fails_without_the_change_too() {
    let fx = override_fixture();
    fx.write("fail-config", "");
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("set label").not())
        .stderr(predicate::str::contains("also without the change"))
        .stderr(predicate::str::contains(
            "run `holo docker config stack` to see why",
        ))
        .stderr(predicate::str::contains("names its service differently").not());
    assert!(!fx.path(REDIS_LOCAL).exists());
}

#[test]
fn override_writes_the_tunnel_routes_again_after_a_failed_check() {
    let fx = override_fixture();
    fx.write("resolved.json", &format!("{{\"services\":{PUBLIC_REDIS}}}"));
    fx.set("public_domain", "example.com");
    fx.holo().args(["docker", "config"]).assert().success();
    let before = generated(&fx);
    assert!(before[2].is_some());
    // The first check fails before it writes the routes, so they are there
    // afterwards only because the second check wrote them again.
    fail_quiet(&fx, "1\n");
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure();
    assert_eq!(generated(&fx), before);

    // A failure of the check with the routes is rolled back the same way.
    fail_quiet(&fx, "2\n");
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("the change makes"));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert_eq!(generated(&fx), before);
}

#[test]
fn override_keeps_a_file_that_changed_during_validation() {
    let fx = override_fixture();
    fx.write("rewrite-local", &fx.path(REDIS_LOCAL).display().to_string());
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("could not restore"))
        .stderr(predicate::str::contains("compose.local.yml"))
        .stderr(predicate::str::contains("run `holo docker config stack`"));
    assert_eq!(fx.read(REDIS_LOCAL), "theirs\n");
}

#[test]
fn override_never_logs_a_value() {
    let fx = Fixture::new();
    fx.holo()
        .args([
            "-vv",
            "docker",
            "override",
            "redis",
            "--env",
            "API_KEY=example-value",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("API_KEY"))
        .stderr(predicate::str::contains("example-value").not());
}

#[test]
fn override_needs_one_known_service_and_warns_for_a_disabled_one() {
    let fx = Fixture::new();
    with_two_registered_stacks(&fx);
    fx.holo()
        .args(["docker", "override", "nosuch", "--label", "a=b"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("see `holo docker ls`"));
    fx.holo()
        .args(["docker", "override", "plex", "--label", "a=b"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "plex is disabled, so Compose does not load its override",
        ));
    assert!(fx.path("stack/plex/compose.local.yml").is_file());
}

fn editor_mode(fx: &Fixture, mode: &str, text: &str) {
    fx.write("editor-mode", mode);
    fx.write("editor-text", text);
}

fn override_with_editor_group(fx: &Fixture, editor: &str) -> Command {
    // A signal sent to the editor's group must stay inside this test run.
    let mut cmd = fx.std_holo();
    cmd.process_group(0)
        .env("EDITOR", editor)
        .args(["docker", "override", "redis"]);
    let mut cmd = Command::from_std(cmd);
    cmd.timeout(Duration::from_secs(10));
    cmd
}

#[test]
fn override_removes_an_unsaved_skeleton_after_a_hangup() {
    // Issue #135: holo must clean up when the editor's terminal closes.
    let fx = override_fixture();
    editor_mode(&fx, "hangup", "");
    override_with_editor_group(&fx, "fake-editor")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("interrupted by SIGHUP"));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_forwards_termination_and_keeps_only_saved_edits() {
    let edit = "    labels:\n      a: \"1\"\n";
    for text in ["", edit] {
        let fx = override_fixture();
        editor_mode(&fx, "terminate", text);
        // Replace the editor shell so the script can target holo as its parent.
        override_with_editor_group(&fx, "exec fake-editor")
            .assert()
            .code(1)
            .stderr(predicate::str::contains("interrupted by SIGTERM"));
        assert_eq!(fx.read("editor-signal"), "forwarded\n");
        if text.is_empty() {
            assert!(!fx.path(REDIS_LOCAL).exists());
        } else {
            assert!(fx.read(REDIS_LOCAL).ends_with(text));
        }
        assert!(!fx.path("docker.log").exists());
    }
}

#[test]
fn override_validates_after_the_editor_handles_terminal_keys() {
    let edit = "    labels:\n      a: \"1\"\n";
    for signal in ["INT", "QUIT"] {
        let fx = override_fixture();
        editor_mode(&fx, "terminal-key", edit);
        override_with_editor_group(&fx, "exec fake-editor")
            .env("HOLO_TEST_EDITOR_SIGNAL", signal)
            .assert()
            .success()
            .stderr(predicate::str::contains("configuration is valid"));
        assert_eq!(fx.read("editor-signal"), "handled\n");
        assert!(fx.read(REDIS_LOCAL).ends_with(edit));
        assert!(fx.read("docker.log").contains("config --quiet"));
    }
}

#[test]
fn override_restores_default_signal_handling_before_validation() {
    let fx = override_fixture();
    editor_mode(&fx, "append", "    labels:\n      a: \"1\"\n");
    fx.write("terminate-validation", "");
    let assert = override_with_editor_group(&fx, "fake-editor")
        .assert()
        .failure();
    assert_eq!(
        assert.get_output().status.signal(),
        Some(rustix::process::Signal::TERM.as_raw())
    );
}

#[test]
fn override_opens_the_editor_from_the_environment_and_validates() {
    let fx = override_fixture();
    editor_mode(&fx, "append", "    labels:\n      a: \"1\"\n");
    fx.holo()
        .env("EDITOR", "fake-editor -w")
        .args(["docker", "override", "redis"])
        .assert()
        .success()
        .stderr(predicate::str::contains("configuration is valid"));
    let path = fx.path(REDIS_LOCAL);
    assert_eq!(
        fx.read("editor.log"),
        format!("fake-editor -w {}\n", path.display())
    );
    let local = fx.read(REDIS_LOCAL);
    assert!(
        local.starts_with("# Changes to the service redis"),
        "{local}"
    );
    assert!(local.ends_with("    labels:\n      a: \"1\"\n"), "{local}");
    assert!(fx.read("docker.log").contains("config --quiet"));

    // An editor that saves through a rename is an edit too.
    fs::remove_file(fx.path("docker.log")).unwrap();
    editor_mode(&fx, "rename", "    environment:\n      B: \"2\"\n");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .success();
    assert!(fx.read(REDIS_LOCAL).ends_with("      B: \"2\"\n"));
    assert!(fx.read("docker.log").contains("config --quiet"));

    // So is one that deletes the file.
    fs::remove_file(fx.path("docker.log")).unwrap();
    editor_mode(&fx, "delete", "");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .success();
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(fx.read("docker.log").contains("config --quiet"));
}

#[test]
fn override_removes_an_unsaved_skeleton_and_prefers_visual() {
    let fx = override_fixture();
    fx.holo()
        .env("VISUAL", "fake-visual")
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .success()
        .stderr(predicate::str::contains("no change to"));
    assert!(fx.read("editor.log").starts_with("fake-visual "));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());

    editor_mode(&fx, "fail", "");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("the editor from EDITOR failed"));
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_refuses_a_dangling_link_left_by_the_editor() {
    let fx = override_fixture();
    // The editor replaces the new skeleton with a link to a missing file.
    editor_mode(&fx, "dangle", "");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a link to a missing file"));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_validates_the_file_a_retargeted_link_leads_to() {
    let fx = override_fixture();
    fx.write("first/compose.yml", "services: {}\n");
    fx.write("elsewhere/compose.yml", "services: {}\n");
    fx.write(
        "elsewhere/compose.local.yml",
        "services:\n  linked:\n    image: [\n",
    );
    std::os::unix::fs::symlink(fx.path("first"), fx.path("stack/linked")).unwrap();
    fx.write("fail-config", "");
    editor_mode(&fx, "retarget", "");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "linked"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid"));
    assert!(!fx.path("first/compose.local.yml").exists());
}

#[test]
fn override_opens_an_existing_file_in_a_directory_it_cannot_list() {
    let fx = override_fixture();
    fx.write(REDIS_LOCAL, "services:\n  redis: {}\n");
    let dir = fx.path("stack/redis");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
    let result = fx
        .holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    result
        .success()
        .stderr(predicate::str::contains("no change to"));
}

#[test]
fn override_keeps_an_invalid_editor_save() {
    let fx = override_fixture();
    fx.write("fail-config", "");
    editor_mode(&fx, "append", "    image: [\n");
    fx.holo()
        .env("EDITOR", "fake-editor")
        .args(["docker", "override", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "with `holo docker override stack/redis`, or remove it",
        ));
    assert!(fx.read(REDIS_LOCAL).ends_with("    image: [\n"));
}

#[test]
fn docker_checks_bind_paths_with_literal_dollars() {
    let fx = Fixture::new().with_bin("ingress");
    fx.set("data_dir", fx.path("da$ta").to_str().unwrap());
    let config = serde_json::json!({"name":"stack","services":{"web":{
        "user":"1000:1000",
        "volumes":[
            {"type":"bind","source":fx.path("da$$ta/web"),"target":"/data"},
            {"type":"bind","source":"/other/a$$b","target":"/other"}
        ]
    }}});
    fx.write("resolved.json", &config.to_string());
    for command in ["config", "up"] {
        fx.holo()
            .args(["docker", command])
            .assert()
            .success()
            .stderr(predicate::str::contains("service web mounts ").count(1))
            .stderr(predicate::str::contains(
                "service web mounts /other/a$b outside",
            ));
    }
}

#[test]
fn docker_config_warns_about_services_that_break_conventions() {
    let fx = Fixture::new().with_bin("ingress");
    fx.set("timezone", "Europe/London");
    fx.write(
        "resolved.json",
        r#"{"name":"stack","services":{
            "cache":{"user":"1000:1000"},
            "web":{"environment":{"API_TOKEN":"tok-s3cret"},
                   "volumes":[{"type":"bind","source":"/srv/elsewhere","target":"/data"}]},
            "worker":{"user":"1000:1000","labels":{"holo.check.literals":"false"},
                      "environment":{"TZ":"Europe/London"}}}}"#,
    );
    fx.write(
        "raw.json",
        r#"{"name":"stack","services":{
            "cache":{"environment":["db_password=pw-s3cret","TZ=Europe/London"]},
            "web":{"environment":{"API_TOKEN":"tok-s3cret","TZ":"Europe/London"}},
            "worker":{"user":"1000:1000","environment":{"TZ":"Europe/London"}}}}"#,
    );
    let output = fx.holo().args(["docker", "config"]).output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let warnings = stderr
        .lines()
        .filter(|line| line.starts_with("! service "))
        .map(|line| line.split(';').next().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        warnings,
        [
            "! service cache sets db_password to a literal value, which looks like a secret",
            "! service cache writes the host's TZ as a literal",
            "! service web sets no `user:`, so it runs as the image's user, often root",
            "! service web mounts /srv/elsewhere outside data_dir and the stack, so `holo backup` does not cover it",
            "! service web sets API_TOKEN to a literal value, which looks like a secret",
            "! service web writes the host's TZ as a literal",
        ],
        "{stderr}"
    );
    assert!(!stderr.contains("tok-s3cret"), "{stderr}");
    assert!(!stderr.contains("pw-s3cret"), "{stderr}");
    assert!(stderr.contains("`holo env set DB_PASSWORD`"), "{stderr}");
    assert!(
        stderr.contains("add `user: \"${HOLO_UID:?run holo config set uid <uid>}:"),
        "{stderr}"
    );
    assert!(stderr.ends_with("✓ configuration is valid\n"), "{stderr}");
}

/// Holo's own templates are not checked, and neither the name nor the header
/// of a repository template makes a service one of those.
#[test]
fn a_repository_template_called_caddy_is_not_the_built_in_one() {
    let fx = Fixture::new().with_bin("ingress");
    let header = format!(
        "# holo-template: repo=example/templates template=caddy version=1.0.0 service=web \
         sha256={}",
        "0".repeat(64)
    );
    fx.write(
        "stack/web/compose.yml",
        &format!("{header}\nservices:\n  web:\n    image: web\n"),
    );
    fx.write("resolved.json", r#"{"name":"stack","services":{"web":{}}}"#);
    for command in ["config", "up"] {
        fx.holo()
            .args(["docker", command, "stack"])
            .assert()
            .success()
            .stderr(predicate::str::contains("service web sets no `user:`"))
            .stderr(predicate::str::contains("infra").not());
    }
}

#[test]
fn agent_prints_the_overview_and_host_facts_without_secret_values() {
    let fx = Fixture::new();
    fx.write(
        "env.toml",
        "CLOUDFLARE_API_TOKEN = \"agent-secret-value\"\n",
    );
    fs::set_permissions(fx.path("env.toml"), fs::Permissions::from_mode(0o600)).unwrap();
    let output = fx.holo().arg("agent").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "## This host",
        &format!("- holo {}", env!("CARGO_PKG_VERSION")),
        &format!("- Configuration file: {}", fx.path("config.toml").display()),
        "data_dir",
        &format!("enabled   stack  {}", fx.path("stack").display()),
        "(names only): `CLOUDFLARE_API_TOKEN`",
        "holo agent <topic>",
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
    let secret = ["agent-secret-value", "agent-", "-value"];
    assert!(!secret.iter().any(|part| stdout.contains(part)), "{stdout}");
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn agent_says_when_no_stack_is_registered() {
    let fx = Fixture::unregistered();
    fx.holo()
        .arg("agent")
        .assert()
        .success()
        .stdout(predicate::str::contains("None yet."))
        .stdout(predicate::str::contains("(names only): none"));
}

#[test]
fn agent_prints_topics_in_the_order_given_without_host_facts() {
    let fx = Fixture::new();
    let output = fx
        .holo()
        .args(["agent", "services", "overrides"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let titles = stdout
        .lines()
        .filter(|line| line.starts_with("# "))
        .collect::<Vec<_>>();
    assert_eq!(titles.len(), 2, "{stdout}");
    assert!(stdout.find("compose.local.yml") > stdout.find("holo docker new"));
    assert!(!stdout.contains("## This host"), "{stdout}");
}

#[test]
fn agent_prints_the_networks_topic_without_host_facts() {
    let fx = Fixture::new();
    fx.holo()
        .args(["agent", "networks"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("# Networks\n"))
        .stdout(predicate::str::contains("holo.networks"))
        .stdout(predicate::str::contains("## This host").not())
        .stdout(predicate::str::ends_with(
            "Details: https://l3uddz.github.io/holo/networks.html\n",
        ));
}

#[test]
fn agent_lists_the_topics_for_an_unknown_one() {
    let fx = Fixture::new();
    fx.holo()
        .args(["agent", "nope"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "stacks, services, networks, overrides, routes, env, backup, update",
        ));
}

/// A fixture whose stack is a git repository, or `None` without `git`.
fn guidance_fixture() -> Option<Fixture> {
    let fx = Fixture::new();
    init_stack_git(&fx).then_some(fx)
}

const GUIDANCE_START: &str = "<!-- holo-agent-guidance version=";
const GUIDANCE_END: &str = "<!-- /holo-agent-guidance -->\n";

#[test]
fn agent_init_writes_the_guidance_into_the_stack_repository_once() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.holo()
        .args(["agent", "init"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains(format!(
            "created {}",
            fx.path("stack/AGENTS.md").display()
        )));
    let agents = fx.read("stack/AGENTS.md");
    assert!(agents.starts_with(GUIDANCE_START), "{agents}");
    assert!(agents.ends_with(GUIDANCE_END), "{agents}");
    assert!(agents.contains("`holo stack ls`"), "{agents}");
    assert_eq!(fx.read("stack/CLAUDE.md"), "@AGENTS.md\n");
    assert_eq!(fx.read("stack/GEMINI.md"), "@./AGENTS.md\n");

    fx.holo()
        .args(["agent", "init"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "agent guidance in {} is up to date",
            fx.path("stack").display()
        )));
    assert_eq!(fx.read("stack/AGENTS.md"), agents);
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn agent_init_appends_to_existing_files_and_keeps_their_text() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.write("stack/AGENTS.md", "# Stacks\n\nAsk before deploys.");
    fx.write("stack/CLAUDE.md", "# Claude\n  @AGENTS.md\n");
    fx.write("stack/GEMINI.md", "# Gemini\n");
    fx.holo().args(["agent", "init"]).assert().success();
    let agents = fx.read("stack/AGENTS.md");
    assert!(
        agents.starts_with(&format!(
            "# Stacks\n\nAsk before deploys.\n\n{GUIDANCE_START}"
        )),
        "{agents}"
    );
    assert_eq!(fx.read("stack/CLAUDE.md"), "# Claude\n  @AGENTS.md\n");
    assert_eq!(fx.read("stack/GEMINI.md"), "# Gemini\n\n@./AGENTS.md\n");
}

#[test]
fn agent_init_replaces_an_older_block_only() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.write(
        "stack/AGENTS.md",
        "Before\n<!-- holo-agent-guidance version=0 -->\nold\n<!-- /holo-agent-guidance -->\nAfter\n",
    );
    fx.holo()
        .args(["agent", "init"])
        .assert()
        .success()
        .stderr(predicate::str::contains("updated holo's agent guidance in"));
    let agents = fx.read("stack/AGENTS.md");
    assert!(
        agents.starts_with(&format!("Before\n{GUIDANCE_START}")),
        "{agents}"
    );
    assert!(
        agents.ends_with(&format!("{GUIDANCE_END}After\n")),
        "{agents}"
    );
    assert!(!agents.contains("\nold\n"), "{agents}");

    let newer = "<!-- holo-agent-guidance version=999 -->\nnewer\n<!-- /holo-agent-guidance -->\n";
    fx.write("stack/AGENTS.md", newer);
    fx.holo().args(["agent", "init"]).assert().success();
    assert_eq!(fx.read("stack/AGENTS.md"), newer);
}

#[test]
fn agent_init_leaves_a_linked_claude_md() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    std::os::unix::fs::symlink("AGENTS.md", fx.path("stack/CLAUDE.md")).unwrap();
    fx.holo().args(["agent", "init"]).assert().success();
    assert!(
        fx.path("stack/CLAUDE.md")
            .symlink_metadata()
            .unwrap()
            .is_symlink()
    );
    let agents = fx.read("stack/AGENTS.md");
    assert_eq!(agents.matches(GUIDANCE_START).count(), 1, "{agents}");
}

#[test]
fn agent_init_refuses_a_linked_agents_md() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.write("stack/notes.md", "# Notes\n");
    std::os::unix::fs::symlink("notes.md", fx.path("stack/AGENTS.md")).unwrap();
    fx.holo()
        .args(["agent", "init"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "{} is a link, which holo never writes through",
            fx.path("stack/AGENTS.md").display()
        )));
    assert_eq!(fx.read("stack/notes.md"), "# Notes\n");
    assert!(!fx.path("stack/CLAUDE.md").exists());
    assert!(!fx.path("stack/GEMINI.md").exists());
}

#[test]
fn agent_init_refuses_a_malformed_block() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    let malformed = "<!-- holo-agent-guidance version=1 -->\nno end\n";
    fx.write("stack/AGENTS.md", malformed);
    fx.holo()
        .args(["agent", "init"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "has a start line without an end line; fix or remove holo's guidance block",
        ));
    assert_eq!(fx.read("stack/AGENTS.md"), malformed);
    assert!(!fx.path("stack/CLAUDE.md").exists());
}

#[test]
fn agent_init_notes_a_stack_without_a_guidance_folder() {
    let fx = Fixture::new();
    fx.holo()
        .args(["agent", "init"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "stack `stack` has no folder for the agent guidance",
        ));
    assert!(!fx.path("stack/AGENTS.md").exists());
}

#[test]
fn docker_up_notes_the_guidance_offer_once_without_a_terminal() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    let note = format!(
        "run `holo agent init` to add holo's guidance for coding agents to {}",
        fx.path("stack").display()
    );
    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains(&note))
        .stderr(predicate::str::contains("[y/N]").not());
    assert!(!fx.path("stack/AGENTS.md").exists());
    assert_eq!(
        fx.read("state/holo/agent-guidance-offered"),
        format!("{}\n", fx.path("stack").display())
    );
    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains(&note).not());
}

#[cfg(target_os = "linux")]
#[test]
fn docker_up_prompts_for_guidance_on_terminal_and_respects_answer() {
    use std::io::Write as _;

    use rustix::fs::{OFlags, fcntl_setfl};
    use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};

    for (reply, writes_guidance) in [("y\n", true), ("yes\n", true), ("n\n", false)] {
        let fx = Fixture::new();
        fx.set("stacks_dir", &fx.sandbox.root().display().to_string());
        let master =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
        unlockpt(&master).unwrap();
        let slave = ioctl_tiocgptpeer(
            &master,
            OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
        )
        .unwrap();
        fcntl_setfl(&master, OFlags::NONBLOCK).unwrap();
        let mut master = fs::File::from(master);
        let slave = fs::File::from(slave);

        let mut cmd = fx.std_holo();
        let child = cmd
            .envs(GIT_TEST_ENV)
            .env("GIT_CEILING_DIRECTORIES", fx.sandbox.root())
            .args(["docker", "up"])
            .stdin(slave.try_clone().unwrap())
            .stdout(Stdio::null())
            .stderr(slave)
            .spawn()
            .unwrap();
        let mut running = Running {
            child,
            stderr: fx.path("guidance-pty-stderr"),
        };

        let deadline = Instant::now() + CHILD_TIMEOUT;
        read_pty_until(&mut master, b"[y/N] ", deadline);
        master.write_all(reply.as_bytes()).unwrap();
        master.flush().unwrap();
        let status = running.exit_status(deadline);
        assert!(status.success(), "reply={reply:?}: {status}");
        assert_eq!(
            fx.path("AGENTS.md").exists(),
            writes_guidance,
            "reply={reply:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn docker_up_notes_guidance_when_only_stdin_is_a_terminal() {
    use std::io::Write as _;

    use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};

    let fx = Fixture::new();
    fx.set("stacks_dir", &fx.sandbox.root().display().to_string());
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    unlockpt(&master).unwrap();
    let slave = ioctl_tiocgptpeer(
        &master,
        OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
    )
    .unwrap();
    let mut master = fs::File::from(master);
    let slave = fs::File::from(slave);
    // Pre-queue a response so a broken `is_terminal` check cannot block on stdin.
    master.write_all(b"n\n").unwrap();
    master.flush().unwrap();

    let output = fx
        .std_holo()
        .envs(GIT_TEST_ENV)
        .env("GIT_CEILING_DIRECTORIES", fx.sandbox.root())
        .args(["docker", "up"])
        .stdin(slave)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("run `holo agent init`"), "{stderr}");
    assert!(!stderr.contains("[y/N]"), "{stderr}");
    assert!(!fx.path("AGENTS.md").exists());
}

#[test]
fn docker_up_makes_no_guidance_offer_when_quiet() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["-q", "docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("holo agent init").not());
    assert!(!fx.path("state/holo/agent-guidance-offered").exists());
}

#[test]
fn docker_down_makes_no_guidance_offer_once_agents_md_has_a_block() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    fx.holo().args(["agent", "init"]).assert().success();
    // The commit offer that follows counts the three new agent files.
    fx.holo()
        .envs(GIT_TEST_ENV)
        .args(["docker", "down"])
        .assert()
        .success()
        .stderr(predicate::str::contains("holo agent init").not())
        .stderr(predicate::str::contains(format!(
            "3 changed files in {}",
            fx.path("stack").display()
        )));
    assert!(!fx.path("state/holo/agent-guidance-offered").exists());
}

#[test]
fn docker_commands_warn_in_another_worktree_of_a_stack_repository() {
    let Some(fx) = guidance_fixture() else {
        return;
    };
    let feature = fx.path("feature");
    git_output(&fx, &["worktree", "add", "-q", feature.to_str().unwrap()]);
    let warning = format!(
        "{} is another checkout of the repository of stack `stack`; holo acts only on registered stacks, in {}",
        feature.canonicalize().unwrap().display(),
        fx.path("stack").canonicalize().unwrap().display()
    );
    for args in [
        &["docker", "config"][..],
        &["docker", "up"],
        &["docker", "down"],
    ] {
        fx.holo()
            .envs(GIT_TEST_ENV)
            .current_dir(&feature)
            .args(args)
            .assert()
            .success()
            .stderr(predicate::str::contains(&warning));
    }
    fx.holo()
        .envs(GIT_TEST_ENV)
        .current_dir(&feature)
        .args(["docker", "configure", "web"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(&warning));

    let unrelated = fx.path("unrelated");
    fs::create_dir_all(&unrelated).unwrap();
    git_output(&fx, &["init", "-q", unrelated.to_str().unwrap()]);
    for dir in [fx.path("stack"), unrelated, fx.path("elsewhere")] {
        fx.holo()
            .envs(GIT_TEST_ENV)
            .current_dir(&dir)
            .args(["docker", "config"])
            .assert()
            .success()
            .stderr(predicate::str::contains("another checkout").not());
    }
    fx.holo()
        .envs(GIT_TEST_ENV)
        .current_dir(&feature)
        .args(["docker", "ls"])
        .assert()
        .success()
        .stderr(predicate::str::contains("another checkout").not());
}

#[test]
fn docker_config_ignores_a_symlink_at_the_former_labels_tmp_path() {
    let fx = Fixture::new();
    let stack = fx.path("stack");
    let target = fx.path("target.txt");
    fs::write(&target, "untouched\n").unwrap();
    std::os::unix::fs::symlink(&target, stack.join("..compose.auto.labels.yml.tmp")).unwrap();

    fx.holo().args(["docker", "config"]).assert().success();

    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched\n");
    assert!(stack.join(".compose.auto.labels.yml").is_file());
    let leftovers: Vec<_> = fs::read_dir(&stack)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            Path::new(&name)
                .extension()
                .is_some_and(|ext| ext == "tmp")
                .then_some(name)
        })
        .collect();
    assert_eq!(leftovers, ["..compose.auto.labels.yml.tmp"]);
}

#[test]
fn docker_up_down_and_config_fail_immediately_when_the_stack_lock_is_held() {
    let fx = Fixture::new();
    let locks_dir = fx.path("locks");
    fs::create_dir_all(&locks_dir).unwrap();
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks_dir.join("stack-stack.lock"))
        .unwrap();
    lock_file.lock().unwrap();

    let expected =
        "another holo command is already running on stack `stack`; try again when it ends";
    for sub in ["up", "down", "config"] {
        fx.holo()
            .args(["docker", sub, "stack"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(expected));
    }

    assert!(!fx.path("docker.log").exists());
    for file in GENERATED {
        assert!(!fx.path(file).exists(), "{file} should not be written");
    }
    assert!(!fx.path(STAGED_AUTO).exists());

    // Read-only `ls` takes no stack lock.
    fx.holo().args(["docker", "ls", "stack"]).assert().success();
    drop(lock_file);
}

#[test]
fn docker_stack_lock_is_per_stack_and_private_outside_the_stack() {
    use std::os::unix::fs::PermissionsExt as _;

    let fx = Fixture::unregistered();
    for name in ["apps", "media"] {
        fx.write(&format!("{name}/.holo-stack"), "");
        fx.write(&format!("{name}/web/compose.yml"), "services: {}\n");
        fx.holo()
            .args(["stack", "add", fx.path(name).to_str().unwrap()])
            .assert()
            .success();
    }

    // First run creates `locks/` (0700) and `stack-apps.lock` (0600) outside the stack.
    fx.holo()
        .args(["docker", "config", "apps"])
        .assert()
        .success();

    let locks_dir = fx.path("locks");
    let dir_meta = fs::symlink_metadata(&locks_dir).unwrap();
    assert!(dir_meta.is_dir());
    assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);

    let lock_file = locks_dir.join("stack-apps.lock");
    let meta = fs::symlink_metadata(&lock_file).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);

    let stack_locks: Vec<_> = fs::read_dir(fx.path("apps"))
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            Path::new(&name)
                .extension()
                .is_some_and(|ext| ext == "lock")
                .then_some(name)
        })
        .collect();
    assert_eq!(stack_locks, Vec::<String>::new());

    // Holding stack `media`'s lock does not block stack `apps`.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks_dir.join("stack-media.lock"))
        .unwrap();
    held.lock().unwrap();

    fx.holo()
        .args(["docker", "config", "apps"])
        .assert()
        .success();

    drop(held);
}

#[test]
fn docker_config_refuses_a_symlink_at_the_stack_lock_path() {
    let fx = Fixture::new();
    let locks_dir = fx.path("locks");
    fs::create_dir_all(&locks_dir).unwrap();
    let target = fx.path("outside.lock");
    std::os::unix::fs::symlink(&target, locks_dir.join("stack-stack.lock")).unwrap();

    fx.holo()
        .args(["docker", "config", "stack"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a link"));

    assert!(!target.exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn docker_override_reports_stack_lock_contention_without_claiming_invalid_config() {
    let fx = Fixture::new();
    let locks_dir = fx.path("locks");
    fs::create_dir_all(&locks_dir).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks_dir.join("stack-stack.lock"))
        .unwrap();
    held.lock().unwrap();

    let expected =
        "another holo command is already running on stack `stack`; try again when it ends";
    fx.holo()
        .args(["docker", "override", "redis", "--label", "foo=bar"])
        .assert()
        .code(1)
        .stderr(
            predicate::str::contains(expected)
                .and(predicate::str::contains("configuration is invalid").not()),
        );
    assert!(!fx.path("stack/redis/compose.local.yml").exists());
    assert!(!fx.path("docker.log").exists());

    // Editor path keeps the user's edit and reports contention without claiming invalid config.
    let editor = fx.path("edit.sh");
    fs::write(
        &editor,
        "#!/bin/sh\nprintf 'services:\\n  redis:\\n    labels:\\n      foo: bar\\n' > \"$1\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fx.holo()
        .env("VISUAL", &editor)
        .args(["docker", "override", "redis"])
        .assert()
        .code(1)
        .stderr(
            predicate::str::contains(expected)
                .and(predicate::str::contains(
                    "could not validate stack `stack` now",
                ))
                .and(predicate::str::contains("configuration is invalid").not()),
        );
    assert!(fx.path("stack/redis/compose.local.yml").is_file());
    assert!(!fx.path("docker.log").exists());
    drop(held);
}

#[test]
fn docker_ps_lists_managed_containers_in_stack_order_without_generated_files() {
    let fx = Fixture::new().with_bin("ops");
    let infra = fx.path("infra");
    fs::create_dir_all(infra.join("caddy")).unwrap();
    fs::write(infra.join("caddy/compose.yml"), "services: {}\n").unwrap();
    fx.holo()
        .args(["stack", "add", infra.to_str().unwrap()])
        .assert()
        .success();

    fx.write(
        "ps-output",
        concat!(
            "stack\tweb\tweb\trunning\tUp 1 hour\t\n",
            "stack\tredis\tredis\texited\tExited (0) 2 minutes ago\t\n",
            "infra\tcaddy\tcaddy\trunning\tUp 3 hours (healthy)\t\n",
            "unregistered\tother\tother\trunning\tUp 5 minutes\t\n",
        ),
    );

    fx.holo()
        .args(["docker", "ps"])
        .assert()
        .success()
        .stdout(concat!(
            "infra/caddy  caddy  running  Up 3 hours (healthy)\n",
            "stack/redis  redis  exited   Exited (0) 2 minutes ago\n",
            "stack/web    web    running  Up 1 hour\n",
        ));

    fx.holo()
        .args(["docker", "ps", "stack"])
        .assert()
        .success()
        .stdout(concat!(
            "redis  redis  exited   Exited (0) 2 minutes ago\n",
            "web    web    running  Up 1 hour\n",
        ));

    assert!(!fx.path("stack/.compose.auto.yml").exists());
    assert!(!fx.path("infra/.compose.auto.yml").exists());

    fx.write("ps-output", "");
    fx.holo()
        .args(["docker", "ps", "stack"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("no containers found"));
}

#[test]
fn docker_logs_streams_output_forwards_flags_and_reports_errors() {
    let fx = Fixture::new().with_bin("ops");
    fx.write(
        "ps-output",
        concat!(
            "stack\tredis\tredis\trunning\tUp 1 hour\t\n",
            "stack\tredis-helper\tredis-helper\trunning\tUp 1 hour\t\n",
        ),
    );
    fx.write("logs-out", "log line 1\n");
    fx.write("logs-err", "warn line\n");
    fx.write("logs-exit", "5");

    fx.holo()
        .args([
            "docker", "logs", "redis", "--tail", "50", "--since", "10m", "-t", "-f",
        ])
        .assert()
        .code(5)
        .stdout("log line 1\n")
        .stderr("warn line\n");
    let log = fx.read("docker.log");
    assert!(
        log.contains("logs -f -t --tail=50 --since=10m redis\n"),
        "{log}"
    );

    // Helper service via --compose-service.
    fx.write("logs-exit", "0");
    fx.holo()
        .args([
            "docker",
            "logs",
            "redis",
            "--compose-service",
            "redis-helper",
        ])
        .assert()
        .success()
        .stdout("log line 1\n");
    assert!(fx.read("docker.log").contains("logs redis-helper\n"));

    // Invalid --tail fails without calling docker.
    let log_before_tail = fx.read("docker.log");
    fx.holo()
        .args(["docker", "logs", "redis", "--tail", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "--tail must be `all` or a non-negative number",
        ));
    assert_eq!(fx.read("docker.log"), log_before_tail);

    // Missing container hints `holo docker up <stack>`.
    fx.write("ps-output", "");
    fx.holo()
        .args(["docker", "logs", "redis"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("no container found for `stack/redis`")
                .and(predicate::str::contains("holo docker up stack")),
        );

    // Multiple replicas fail with both container names.
    fx.write(
        "ps-output",
        "stack\tredis\tredis-2\trunning\tUp\t\nstack\tredis\tredis-1\trunning\tUp\t\n",
    );
    fx.holo()
        .args(["docker", "logs", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("redis-1, redis-2"));
}

#[test]
fn docker_restart_restarts_matching_containers_and_handles_missing() {
    let fx = Fixture::new().with_bin("ops");
    fx.write(
        "ps-output",
        "stack\tredis\tredis-2\trunning\tUp\t\nstack\tredis\tredis-1\trunning\tUp\t\n",
    );

    fx.holo()
        .args(["docker", "restart", "redis"])
        .assert()
        .success()
        .stderr(
            predicate::str::contains("restarting stack/redis")
                .and(predicate::str::contains("restarted stack/redis")),
        );
    assert!(
        fx.read("docker.log").contains("restart redis-1 redis-2\n"),
        "{}",
        fx.read("docker.log")
    );
    assert!(!fx.path("stack/.compose.auto.yml").exists());

    let log_before_missing = fx.read("docker.log");
    fx.write("ps-output", "");
    fx.holo()
        .args(["docker", "restart", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no container found for `stack/redis`",
        ));
    assert!(
        !fx.read("docker.log")[log_before_missing.len()..].contains("restart "),
        "docker restart should not have been called when no container matches"
    );
}

#[test]
fn docker_exec_runs_in_running_container_hides_args_and_rejects_stopped() {
    let fx = Fixture::new().with_bin("ops");
    fx.write("ps-output", "stack\tredis\tredis\trunning\tUp 1 hour\t\n");
    fx.write("exec-out", "hello\n");
    fx.write("exec-exit", "7");

    fx.holo()
        .args([
            "-vv",
            "docker",
            "exec",
            "-u",
            "root",
            "-w",
            "/app",
            "-T",
            "redis",
            "--",
            "sh",
            "-c",
            "echo example-secret-arg",
        ])
        .assert()
        .code(7)
        .stdout("hello\n")
        .stderr(predicate::str::contains("example-secret-arg").not());
    let log = fx.read("docker.log");
    assert!(
        log.contains("exec -i --user=root --workdir=/app redis sh -c echo example-secret-arg\n"),
        "{log}"
    );

    // Stopped container is refused before calling `docker exec`.
    let log_before = log;
    fx.write("ps-output", "stack\tredis\tredis\texited\tExited (0)\t\n");
    fx.holo()
        .args(["docker", "exec", "redis", "--", "sh"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("container `redis` for `stack/redis` is not running")
                .and(predicate::str::contains("holo docker up stack")),
        );
    assert!(
        !fx.read("docker.log")[log_before.len()..].contains("exec "),
        "docker exec should not have been called for a stopped container"
    );
}

#[test]
fn docker_ops_can_address_helper_containers_shown_by_ps_directly() {
    let fx = Fixture::new().with_bin("ops");
    let infra = fx.path("infra");
    fs::create_dir_all(infra.join("dockflare")).unwrap();
    fs::write(infra.join("dockflare/compose.yml"), "services: {}\n").unwrap();
    fx.holo()
        .args(["stack", "add", infra.to_str().unwrap()])
        .assert()
        .success();

    fx.write(
        "ps-output",
        "infra\tdockflare-cloudflared\tdockflare-cloudflared\trunning\tUp 1 hour\t\n",
    );
    fx.write("logs-out", "tunnel ok\n");

    // Addressable directly by the bare helper name or `<stack>/<helper>` shown by `ps`.
    fx.holo()
        .args(["docker", "logs", "dockflare-cloudflared"])
        .assert()
        .success()
        .stdout("tunnel ok\n");
    fx.holo()
        .args(["docker", "logs", "infra/dockflare-cloudflared"])
        .assert()
        .success()
        .stdout("tunnel ok\n");
    fx.holo()
        .args(["docker", "restart", "infra/dockflare-cloudflared"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "restarted infra/dockflare-cloudflared",
        ));
    assert!(
        fx.read("docker.log")
            .contains("restart dockflare-cloudflared\n")
    );

    // Ambiguous helper name across two registered stacks fails with both qualified names.
    fx.write(
        "ps-output",
        concat!(
            "infra\tsocket-proxy\tinfra-socket-proxy\trunning\tUp 1 hour\t\n",
            "stack\tsocket-proxy\tstack-socket-proxy\trunning\tUp 1 hour\t\n",
        ),
    );
    fx.holo()
        .args(["docker", "logs", "socket-proxy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`socket-proxy` is ambiguous: use one of infra/socket-proxy, stack/socket-proxy",
        ));

    // Unknown service with no matching container still reports `no service named`.
    fx.holo()
        .args(["docker", "logs", "nosuch"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no service named `nosuch`"));

    // Collision between a helper container in `infra` and a service folder in `stack`
    // is reported as ambiguous for an unqualified name, and works when stack-qualified.
    fx.write(
        "ps-output",
        concat!(
            "infra\tredis\tinfra-redis-helper\trunning\tUp 1 hour\t\n",
            "stack\tredis\tstack-redis\trunning\tUp 1 hour\t\n",
        ),
    );
    let log_before = fx.read("docker.log");
    fx.holo()
        .args(["docker", "restart", "redis"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`redis` is ambiguous: use one of infra/redis, stack/redis",
        ));
    assert!(
        !fx.read("docker.log")[log_before.len()..].contains("restart "),
        "docker restart should not have been called on an ambiguous name"
    );
    fx.holo()
        .args(["docker", "restart", "infra/redis"])
        .assert()
        .success();
    assert!(
        fx.read("docker.log")
            .contains("restart infra-redis-helper\n")
    );
}

#[test]
fn docker_ops_ignores_foreign_working_dir_and_keeps_moved_stack() {
    let fx = Fixture::new().with_bin("ops");
    let foreign = fx.path("other/stack");
    fs::create_dir_all(&foreign).unwrap();
    let moved = fx.path("gone/stack");

    // Foreign container points to another existing directory with the same basename.
    fx.write(
        "ps-output",
        &format!(
            "stack\tredis\tforeign-redis\trunning\tUp 1 hour\t{}\n",
            foreign.display()
        ),
    );
    fx.holo()
        .args(["docker", "ps", "stack"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("no containers found"));
    for args in [
        &["docker", "logs", "redis"][..],
        &["docker", "restart", "redis"][..],
        &["docker", "exec", "redis", "--", "true"][..],
    ] {
        fx.holo()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("no container found"));
    }

    // Moved container's old directory no longer exists, so it still matches.
    fx.write(
        "ps-output",
        &format!(
            "stack\tredis\tmoved-redis\trunning\tUp 1 hour\t{}\n",
            moved.display()
        ),
    );
    fx.holo()
        .args(["docker", "ps", "stack"])
        .assert()
        .success()
        .stdout("redis  moved-redis  running  Up 1 hour\n");
    fx.holo()
        .args(["docker", "restart", "stack/redis"])
        .assert()
        .success();
    assert!(fx.read("docker.log").contains("restart moved-redis\n"));
}

#[test]
fn completions_writes_scripts_for_each_shell_without_hidden_commands() {
    let fx = Fixture::new();
    // Corrupt the config file to prove `holo completions` never reads it.
    fx.write("config.toml", "not = = toml\n");
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let out = fx
            .holo()
            .args(["completions", shell])
            .assert()
            .success()
            .stderr("")
            .stdout(
                predicate::str::contains("holo")
                    .and(predicate::str::contains("docker"))
                    .and(predicate::str::contains("__helper").not())
                    .and(predicate::str::contains("--scheduled").not()),
            )
            .get_output()
            .stdout
            .clone();
        if shell == "fish" {
            let stdout = String::from_utf8_lossy(&out);
            assert!(
                stdout.lines().any(|line| {
                    line.contains("__fish_holo_using_subcommand agent")
                        && line.contains("-a \"init\"")
                }),
                "fish completions should include `agent init`"
            );
            assert!(
                !stdout.lines().any(|line| {
                    line.contains("__fish_holo_using_subcommand agent")
                        && line.contains("-a \"help\"")
                }),
                "fish completions must not offer `agent help` when help subcommand is disabled"
            );
        }
    }
    fx.holo()
        .args(["completions", "tcsh"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("bash").and(predicate::str::contains("zsh")));
}

#[test]
fn config_and_stack_output_valid_json_and_exclude_env() {
    let fx = Fixture::new();

    let out = fx
        .holo()
        .args(["config", "list", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let prefs: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        prefs
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["key"] == "data_dir" && entry["env_var"] == "HOLO_DATA_DIR")
    );

    let out = fx.holo().args(["stack", "ls", "--json"]).output().unwrap();
    assert!(out.status.success());
    let stacks: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stacks[0]["name"], "stack");
    assert_eq!(stacks[0]["enabled"], true);
    assert_eq!(stacks[0]["missing"], false);

    // `holo env list --json` is rejected so secrets are never serialized.
    fx.holo().args(["env", "list", "--json"]).assert().code(2);
}

#[test]
fn docker_ls_and_ps_output_valid_json() {
    let fx = Fixture::new().with_bin("ops");
    fx.write(
        "stack/web/compose.yml",
        "services:\n  web:\n    image: nginx\n",
    );
    fx.write(
        "stack/off/compose.yml",
        "services:\n  off:\n    image: nginx\n",
    );
    fx.write("stack/off/.disabled", "");

    let out = fx.holo().args(["docker", "ls", "--json"]).output().unwrap();
    assert!(out.status.success());
    let services: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let list = services.as_array().unwrap();
    let off = list.iter().find(|e| e["address"] == "stack/off").unwrap();
    let web = list.iter().find(|e| e["address"] == "stack/web").unwrap();
    assert_eq!(
        (&off["enabled"], &web["enabled"]),
        (&serde_json::json!(false), &serde_json::json!(true))
    );

    fx.write("ps-output", "");
    let empty = fx.holo().args(["docker", "ps", "--json"]).output().unwrap();
    assert!(empty.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&empty.stdout).unwrap(),
        serde_json::json!([])
    );
    fx.write("ps-output", "stack\tweb\tstack-web\trunning\tUp 1 hour\t\n");
    let out = fx.holo().args(["docker", "ps", "--json"]).output().unwrap();
    assert!(out.status.success());
    let ps: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&ps[0]["address"], &ps[0]["container"], &ps[0]["state"]),
        (
            &serde_json::json!("stack/web"),
            &serde_json::json!("stack-web"),
            &serde_json::json!("running")
        )
    );
}

#[test]
fn docker_up_preserves_inherited_sighup_ignore() {
    let fx = Fixture::new();
    fx.write("hangup-pull", "");
    let holo = fx.std_holo();
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", r#"trap '' HUP; exec "$@""#, "sh"])
        .arg(holo.get_program())
        .args(["docker", "up"])
        .env_clear()
        .envs(holo.get_envs().filter_map(|(k, v)| Some((k, v?))));
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("stack is up"), "{stderr}");
}

#[test]
fn override_skips_whitespace_only_visual() {
    let fx = override_fixture();
    editor_mode(&fx, "append", "    labels:\n      a: \"1\"\n");
    override_with_editor_group(&fx, "FOO=1 fake-editor")
        .env("VISUAL", "   \t  ")
        .assert()
        .success();
    assert!(fx.read(REDIS_LOCAL).contains("a: \"1\""));
}

fn wait_for_non_empty(path: &Path, label: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        assert!(Instant::now() < deadline, "{label} did not become ready");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_override_forwards(sig: &str, name: &str, expected_flag: &str) {
    let fx = override_fixture();
    editor_mode(&fx, "wait-signal", "");
    let mut cmd = fx.std_holo();
    cmd.process_group(0)
        .env("EDITOR", "FOO=1 fake-editor")
        .args(["docker", "override", "redis"])
        .stderr(Stdio::piped());
    let child = cmd.spawn().unwrap();
    let holo_pid = child.id().to_string();
    let editor_pid = wait_for_non_empty(&fx.path("editor.pid"), name);

    let sent = std::process::Command::new("kill")
        .args([sig, &holo_pid])
        .status()
        .unwrap();
    assert!(sent.success());
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("interrupted by {name}")),
        "{stderr}"
    );
    assert_eq!(fx.read("editor-signal"), expected_flag);
    assert!(
        !Path::new(&format!("/proc/{editor_pid}")).exists(),
        "editor {editor_pid} stayed alive after {name}"
    );
    assert!(!fx.path(REDIS_LOCAL).exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn override_forwards_term_and_hup_to_forked_editor_without_orphans() {
    assert_override_forwards("-TERM", "SIGTERM", "forwarded-TERM\n");
    assert_override_forwards("-HUP", "SIGHUP", "forwarded-HUP\n");
}

fn open_networks_lock(fx: &Fixture) -> fs::File {
    let locks_dir = fx.path("locks");
    fs::create_dir_all(&locks_dir).unwrap();
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks_dir.join("networks.lock"))
        .unwrap()
}

#[test]
fn locks_dir_symlink_blocks_config_without_running_docker() {
    let fx = Fixture::new();
    let target = fx.path("elsewhere");
    fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&target, fx.path("locks")).unwrap();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a link"));
    assert!(!fx.path("docker.log").exists());
    assert!(!target.join("stack-stack.lock").exists());
}

#[test]
fn cleanup_skips_unused_networks_while_shared_networks_lock_is_held() {
    let fx = Fixture::new();
    fx.write("managed-networks", "holo_link_postgres\t\t\tpostgres\n");
    let shared = open_networks_lock(&fx);
    shared.lock_shared().unwrap();

    fx.holo().args(["docker", "down"]).assert().success();
    let log = fx.read("docker.log");
    assert!(!log.contains("network rm holo_link_postgres"), "{log}");
    assert!(!log.contains("ps -a --format {{.Networks}}"), "{log}");

    drop(shared);
    fx.holo().args(["docker", "down"]).assert().success();
    let log = fx.read("docker.log");
    assert!(log.contains("network rm holo_link_postgres"), "{log}");
}

#[test]
fn docker_up_waiting_for_networks_lock_is_interruptible() {
    let fx = Fixture::new();
    let exclusive = open_networks_lock(&fx);
    exclusive.lock().unwrap();

    let mut running = fx.spawn(&["-vv", "docker", "up"], "");
    let deadline = Instant::now() + CHILD_TIMEOUT;
    running.wait_for("networks.lock", deadline);
    rustix::process::kill_process(
        rustix::process::Pid::from_child(&running.child),
        rustix::process::Signal::INT,
    )
    .unwrap();
    let status = running.child.wait().unwrap();
    let stderr = fs::read_to_string(&running.stderr).unwrap();
    drop(exclusive);

    assert_eq!(status.code(), Some(130), "{stderr}");
    assert!(stderr.contains("interrupted by SIGINT"), "{stderr}");
    let log = fx.sandbox.read_or_empty("docker.log");
    assert!(!log.contains("network create"), "{log}");
    assert!(!log.contains("up -d"), "{log}");
}

#[test]
fn docker_up_handles_concurrent_network_create_race_idempotently() {
    let fx = Fixture::new();
    fx.write("network-create-race", "");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("stack is up"));
    let log = fx.read("docker.log");
    assert!(log.contains("network create"), "{log}");
}

#[test]
fn config_path_ignores_relative_xdg_config_home() {
    let fx = Fixture::unregistered();
    let home = fx.path("alice");
    fx.holo()
        .env_remove("HOLO_CONFIG")
        .env("XDG_CONFIG_HOME", "relative/config")
        .env("HOME", &home)
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(format!(
            "{}\n",
            home.join(".config/holo/config.toml").display()
        ));
}

#[test]
fn stack_add_rolls_back_registry_when_marker_write_fails() {
    let fx = Fixture::unregistered();
    let dir = fx.path("ro-stack");
    fs::create_dir_all(dir.join("web")).unwrap();
    fs::write(dir.join("web/compose.yml"), "services:\n  web: {}\n").unwrap();
    // A directory at `.holo-stack` makes creating the marker file fail even as root.
    fs::create_dir(dir.join(".holo-stack")).unwrap();

    fx.holo()
        .args(["stack", "add", dir.to_str().unwrap()])
        .assert()
        .failure();
    let config_text = fx.sandbox.read_or_empty("config.toml");
    assert!(
        !config_text.contains("ro-stack"),
        "half-registered stack remained in config.toml: {config_text}"
    );
}

#[test]
fn stack_add_refuses_concurrent_nested_registration_under_lock() {
    let fx = Fixture::unregistered();
    let outer = fx.path("outer");
    let inner = outer.join("inner");
    fs::create_dir_all(inner.join("web")).unwrap();
    fs::write(inner.join("web/compose.yml"), "services:\n  web: {}\n").unwrap();
    fs::create_dir_all(outer.join("svc")).unwrap();
    fs::write(outer.join("svc/compose.yml"), "services:\n  svc: {}\n").unwrap();

    let lock = fx.hold_lock();
    let mut cmd = fx.spawn(&["stack", "add", inner.to_str().unwrap()], "");
    let deadline = Instant::now() + CHILD_TIMEOUT;
    cmd.wait_for(WAITING, deadline);
    // Another process registers `outer` before releasing the config lock.
    fx.write(
        "config.toml",
        &format!("[stacks]\nouter = {:?}\n", outer.display().to_string()),
    );
    drop(lock);

    let (success, stderr) = cmd.finish(deadline);
    assert!(!success, "nested stack unexpectedly succeeded: {stderr}");
    assert!(stderr.contains("inside stack `outer`"), "{stderr}");
    assert!(!fx.read("config.toml").contains("inner"));
}

#[test]
fn override_refuses_top_level_sequence_and_keeps_block_scalar_tokens() {
    let fx = override_fixture();
    let seq = "- services:\n    redis: {}\n";
    fx.write(REDIS_LOCAL, seq);
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("line 1"));
    assert_eq!(fx.read(REDIS_LOCAL), seq);

    let scalar = "services:\n  redis:\n    command: |\n      &foo\n      !bar\n";
    fx.write(REDIS_LOCAL, scalar);
    fx.holo()
        .args(["docker", "override", "redis", "--label", "a=1"])
        .assert()
        .success();
    let updated = fx.read(REDIS_LOCAL);
    assert!(updated.starts_with(scalar), "{updated}");
    assert!(updated.contains("\"a\": \"1\""), "{updated}");
}

#[test]
fn config_allows_backup_keep_local_zero_and_warns_without_remote() {
    let fx = Fixture::new();

    // Setting backup_keep_local = 0 without backup_remote saves and warns.
    fx.holo()
        .args(["config", "set", "backup_keep_local", "0"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "! backup_remote is required for `holo backup create` while backup_keep_local is 0",
        ));
    fx.holo()
        .args(["config", "get", "backup_keep_local"])
        .assert()
        .success()
        .stdout("0\n");

    // With backup_remote set, setting backup_keep_local = 0 logs no warning.
    fx.holo()
        .args(["config", "set", "backup_remote", "holo_backup:"])
        .assert()
        .success();
    fx.holo()
        .args(["config", "set", "backup_keep_local", "0"])
        .assert()
        .success()
        .stderr(predicate::str::contains("! ").not());

    // Unsetting backup_remote while backup_keep_local = 0 warns.
    fx.holo()
        .args(["config", "unset", "backup_remote"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "! backup_remote is required for `holo backup create` while backup_keep_local is 0",
        ));

    // Invalid ranges name the exact range per key.
    fx.holo()
        .args(["config", "set", "backup_keep_remote", "1001"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("0 to 1000"));
    fx.holo()
        .args(["config", "set", "backup_keep_local", "many"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("0 to 1000"));
}

#[test]
fn config_validates_gfs_retention_keys_and_warns_when_all_remote_counts_zero() {
    let fx = Fixture::new();

    // Setting backup_keep_remote = 0 with all GFS keys unset saves and warns.
    fx.holo()
        .args(["config", "set", "backup_keep_remote", "0"])
        .assert()
        .success()
        .stderr(predicate::str::contains("at least 1"));
    fx.holo()
        .args(["config", "get", "backup_keep_remote"])
        .assert()
        .success()
        .stdout("0\n");

    // With a GFS key set, backup_keep_remote = 0 logs no warning and exports HOLO_*.
    fx.holo()
        .args(["config", "set", "backup_keep_daily", "7"])
        .assert()
        .success()
        .stderr(predicate::str::contains("! ").not());
    fx.holo()
        .args(["config", "set", "backup_keep_remote", "0"])
        .assert()
        .success()
        .stderr(predicate::str::contains("! ").not());
    fx.holo()
        .args(["config", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("HOLO_BACKUP_KEEP_DAILY"));

    // Unsetting the last non-zero GFS key while backup_keep_remote = 0 warns.
    fx.holo()
        .args(["config", "unset", "backup_keep_daily"])
        .assert()
        .success()
        .stderr(predicate::str::contains("at least 1"));

    // Invalid GFS values fail naming 0 to 1000 and leave the file unchanged.
    fx.holo()
        .args(["config", "set", "backup_keep_daily", "1001"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("0 to 1000"));
    fx.holo()
        .args(["config", "set", "backup_keep_monthly", "many"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("0 to 1000"));
}

#[test]
fn config_validates_scheduled_verification_keys_and_exports_defaults() {
    let fx = Fixture::new();

    fx.holo()
        .args(["config", "get", "backup_verify_days"])
        .assert()
        .success()
        .stdout("7\n");
    fx.holo()
        .args(["config", "get", "backup_verify_data"])
        .assert()
        .success()
        .stdout("rotate/20\n");

    for mode in [
        "off",
        "all",
        "rotate/12",
        "5%",
        "2.5%",
        "100%",
        "500M",
        "2G",
    ] {
        fx.holo()
            .args(["config", "set", "backup_verify_data", mode])
            .assert()
            .success();
        fx.holo()
            .args(["config", "get", "backup_verify_data"])
            .assert()
            .success()
            .stdout(format!("{mode}\n"));
    }

    fx.holo()
        .args(["config", "set", "backup_verify_days", "14"])
        .assert()
        .success();
    fx.holo()
        .args(["config", "set", "backup_verify_data", "5%"])
        .assert()
        .success();
    fx.holo().args(["docker", "config"]).assert().success();
    let docker_env = fx.read("docker.env");
    assert!(docker_env.contains("HOLO_BACKUP_VERIFY_DAYS=14\n"));
    assert!(docker_env.contains("HOLO_BACKUP_VERIFY_DATA=5%\n"));

    for bad_days in [&["366"][..], &["--", "-1"][..], &["weekly"][..]] {
        let mut args = vec!["config", "set", "backup_verify_days"];
        args.extend_from_slice(bad_days);
        fx.holo()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("0 to 365"));
    }
    fx.holo()
        .args(["config", "get", "backup_verify_days"])
        .assert()
        .success()
        .stdout("14\n");

    for bad_mode in [
        "0%",
        "100.000000000000001%",
        "101%",
        "rotate/1",
        "rotate/257",
        "0M",
        "500MiB",
        "5",
    ] {
        fx.holo()
            .args(["config", "set", "backup_verify_data", bad_mode])
            .assert()
            .failure()
            .stderr(predicate::str::contains("rotate/<2..256>"));
    }
    fx.holo()
        .args(["config", "get", "backup_verify_data"])
        .assert()
        .success()
        .stdout("5%\n");
}

fn nocow_inode_tag(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path).unwrap();
    format!("{}:{}", meta.dev(), meta.ino())
}

fn has_nocow_in_state(state: &Path, path: &Path) -> bool {
    let needle = format!("nocow {}", nocow_inode_tag(path));
    fs::read_to_string(state)
        .unwrap_or_default()
        .lines()
        .any(|line| line == needle)
}

#[test]
fn docker_config_and_up_reject_invalid_nocow_without_creating_dirs_or_echoing_value() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/plex/compose.yml", "services: {}\n");
    let data = fx.path("data");
    let bind = data.join("plex/config");
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "relative/s3cr3t-db"},
                    "volumes": [{"type": "bind", "source": bind, "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );
    for verb in ["config", "up"] {
        fx.holo()
            .env("HOLO_DATA_DIR", &data)
            .args(["docker", verb, "stack"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("service `plex`"))
            .stderr(predicate::str::contains("line 1"))
            .stderr(predicate::str::contains("s3cr3t-db").not());
        assert!(!bind.exists(), "{verb} must not create bind dirs on error");
    }
    assert!(!fx.read("docker.log").contains(" pull"));
}

#[test]
fn docker_config_never_creates_nocow_directories_and_masks_unmapped_warnings() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/plex/compose.yml", "services: {}\n");
    let data = fx.path("data");
    fs::create_dir_all(&data).unwrap();
    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", data.display())).unwrap();
    fx.holo()
        .args(["env", "set", "DB_TOKEN", "my-secret-segment"])
        .assert()
        .success();
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "plex": {
                    "labels": {
                        "holo.btrfs.nocow": "/config/Library/Databases\n/unmapped/my-secret-segment"
                    },
                    "volumes": [{"type": "bind", "source": data.join("plex/config"), "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );

    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "config", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("configuration is valid"))
        .stderr(predicate::str::contains(
            "does not map to a writable bind mount",
        ))
        .stderr(predicate::str::contains("my-secret-segment").not());
    assert!(!data.join("plex/config/Library/Databases").exists());
}

#[test]
fn docker_up_prepares_btrfs_nocow_directories_and_skips_non_btrfs_silently() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/plex/compose.yml", "services: {}\n");
    let data = fx.path("data");
    let bind = data.join("plex/config");
    let db_dir = bind.join("Library/Databases");
    fs::create_dir_all(&data).unwrap();
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/Library/Databases"},
                    "volumes": [{"type": "bind", "source": bind, "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );

    // Non-btrfs target: silent no-op without creating nested Databases dir.
    let state = fx.path("btrfs-state");
    fs::write(&state, format!("nonbtrfs {}\n", data.display())).unwrap();
    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("nodatacow").not());
    assert!(bind.is_dir());
    assert!(!db_dir.exists());

    // Btrfs target: creates Databases (0750), sets +C on Databases only, not Library.
    fs::write(&state, format!("root {}\n", data.display())).unwrap();
    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "btrfs nodatacow ready: 1 created, 1 flagged, 0 already set",
        ));
    assert!(db_dir.is_dir());
    assert_eq!(
        fs::metadata(&db_dir).unwrap().permissions().mode() & 0o027,
        0
    );
    assert!(has_nocow_in_state(&state, &db_dir));
    assert!(!has_nocow_in_state(&state, &bind.join("Library")));
}

#[test]
fn docker_up_warns_about_cow_files_symlink_and_unreadable_without_failing() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/plex/compose.yml", "services: {}\n");
    let data = fx.path("data");
    let bind = data.join("plex/config");
    let db_dir = bind.join("Databases");
    let linked_dir = bind.join("Linked");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "1234567890").unwrap();
    std::os::unix::fs::symlink("/elsewhere", &linked_dir).unwrap();

    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", data.display())).unwrap();
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/Databases\n/config/Linked"},
                    "volumes": [{"type": "bind", "source": bind, "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );

    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "1 existing file(s) (10 B) without btrfs nodatacow",
        ))
        .stderr(predicate::str::contains(
            "holo system btrfs nocow stack/plex",
        ))
        .stderr(predicate::str::contains("is a symbolic link"));
    assert!(has_nocow_in_state(&state, &db_dir));
    assert!(!has_nocow_in_state(&state, &db_dir.join("library.db")));

    // Foreign-owned / EPERM directory reports as "could not be checked" with --dry-run.
    let eperm_dir = bind.join("Protected");
    fs::create_dir_all(&eperm_dir).unwrap();
    {
        let mut f = fs::OpenOptions::new().append(true).open(&state).unwrap();
        writeln!(f, "fail_set {} EPERM", nocow_inode_tag(&eperm_dir)).unwrap();
    }
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/Protected"},
                    "volumes": [{"type": "bind", "source": bind, "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );
    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains("could not be checked or updated"))
        .stderr(predicate::str::contains(
            "holo system btrfs nocow stack/plex --dry-run",
        ));
}

#[test]
fn docker_up_nocow_hints_use_owning_service_folder_for_helper_services() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/nextcloud/compose.yml", "services: {}\n");
    let data = fx.path("data");
    let pg = data.join("nextcloud/pgdata");
    fs::create_dir_all(&pg).unwrap();
    fs::write(pg.join("PG_VERSION"), "16\n").unwrap();

    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", data.display())).unwrap();
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "nextcloud": {
                    "volumes": [{"type": "bind", "source": data.join("nextcloud/app"), "target": "/app"}],
                    "networks": {"default": null}
                },
                "nextcloud-db": {
                    "labels": {"holo.btrfs.nocow": "/var/lib/postgresql/data"},
                    "volumes": [{"type": "bind", "source": pg, "target": "/var/lib/postgresql/data"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );

    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "holo system btrfs nocow stack/nextcloud`",
        ))
        .stderr(predicate::str::contains("stack/nextcloud-db").not());
}

#[test]
fn docker_up_prepares_dotted_bind_nocow_dir_and_masks_stored_env_values() {
    let fx = Fixture::new().with_bin("ingress");
    fx.write("stack/app/compose.yml", "services: {}\n");
    fx.holo()
        .args(["env", "set", "DB_SUB", "s3cr3t-folder"])
        .assert()
        .success();
    let data = fx.path("data");
    let bind = data.join("app/config.d");
    let db_dir = bind.join("s3cr3t-folder");

    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", data.display())).unwrap();
    fx.write(
        "resolved.json",
        &serde_json::json!({
            "name": "stack",
            "services": {
                "app": {
                    "labels": {"holo.btrfs.nocow": "/config/s3cr3t-folder"},
                    "volumes": [{"type": "bind", "source": bind, "target": "/config"}],
                    "networks": {"default": null}
                }
            }
        })
        .to_string(),
    );

    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["docker", "up", "stack"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "btrfs nodatacow ready: 1 created, 1 flagged, 0 already set",
        ))
        .stderr(predicate::str::contains("s3cr3t-folder").not());
    assert!(db_dir.is_dir());
    assert!(has_nocow_in_state(&state, &db_dir));
}

#[test]
fn restore_help_keeps_existing_cli_flags_without_adding_options() {
    let fx = Fixture::new();
    let out = fx.holo().args(["restore", "--help"]).output().unwrap();
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    let actual: std::collections::BTreeSet<&str> = help
        .lines()
        .filter_map(|line| {
            line.split_whitespace()
                .find(|tok| tok.starts_with("--"))
                .map(|tok| tok.trim_end_matches([',', ':']))
        })
        .collect();
    let expected: std::collections::BTreeSet<&str> = [
        "--apps",
        "--config",
        "--discard-old",
        "--dry-run",
        "--help",
        "--host",
        "--overwrite-config",
        "--quiet...",
        "--remote",
        "--repo",
        "--verbose...",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        actual, expected,
        "unexpected `holo restore --help` flags:\n{help}"
    );
}

#[test]
fn piped_stdout_closing_early_exits_quietly() {
    let sandbox = Sandbox::new();
    for args in [
        &["completions", "bash"][..],
        &["config", "list"][..],
        &["config", "list", "--json"][..],
        &["agent"][..],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = sandbox
            .std_holo(&[])
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "`holo {}` failed on closed stdout pipe: {stderr}",
            args.join(" ")
        );
        assert!(
            stderr.is_empty(),
            "`holo {}` wrote unexpected stderr on closed stdout pipe: {stderr}",
            args.join(" ")
        );
    }
}
