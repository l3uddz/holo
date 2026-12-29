//! End-to-end backup, remote mirroring, restore, schedule, notification, and
//! btrfs nocow tests running against real `restic` and `rclone` binaries with
//! an isolated sandbox and a lightweight Docker stand-in.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use assert_cmd::assert::OutputAssertExt as _;
use common::Sandbox;
use predicates::prelude::*;
use rustix::process::{Pid, Signal, kill_process};

const RESTIC_PASS: &str = "test-restic-passphrase-01";
const FIRST_RUN: &str = "20261101T030000Z";
const SECOND_RUN: &str = "20261102T030000Z";
const THIRD_RUN: &str = "20261103T030000Z";

const DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$DOCKER_LOG"
env_snapshot=$(env | grep -E '^(HOLO_|BACKUP_SECRET=|RESTIC_PASSWORD=)' | sort)
if [ "$1" = compose ]; then
    printf '=== %s ===\n%s\n' "$*" "$env_snapshot" >> "$FAKE_ROOT/docker-compose.env"
else
    printf '=== %s ===\n%s\n' "$*" "$env_snapshot" >> "$FAKE_ROOT/docker-plain.env"
fi
case "$1" in
  compose)
    if [ "$FAKE_COMPOSE_FAILURE" = 1 ]; then exit 1; fi
    resolved=resolved.json
    case "$*" in
      *" --profile * config --format json")
        if [ "$FAKE_COMPOSE_PROFILE_FAILURE" = 1 ]; then exit 1; fi
        if [ -f resolved-all.json ]; then resolved=resolved-all.json; fi
        ;;
    esac
    case "$*" in
      *--format*json*) if [ -f "$resolved" ]; then cat "$resolved"; else echo '{}'; fi ;;
      *) : ;;
    esac
    ;;
  ps)
    case "$*" in
      *holo.helper=1*) if [ -f "$FAKE_ROOT/helpers" ]; then cat "$FAKE_ROOT/helpers"; fi ;;
      *-aq*) if [ -f "$FAKE_ROOT/existing" ]; then cat "$FAKE_ROOT/existing"; fi ;;
      *) if [ -f "$FAKE_ROOT/running" ]; then cat "$FAKE_ROOT/running"; fi ;;
    esac
    ;;
  inspect)
    cat "$FAKE_ROOT/inspected"
    if [ -n "$FAKE_INSPECT_MISSING" ]; then
        echo "Error: No such object: $FAKE_INSPECT_MISSING" >&2
        exit 1
    fi
    ;;
  stop)
    if [ "$FAKE_HUP_ON_STOP" = "$2" ]; then kill -HUP "$PPID"; sleep 0.1; fi
    if [ "$FAKE_STOP_FAIL" = "$2" ]; then echo 'test stop failure' >&2; exit 1; fi
    ;;
  start)
    if [ "$FAKE_START_HANG" = "$2" ]; then touch "$FAKE_ROOT/start-hanging"; exec sleep 60; fi
    if [ "$FAKE_HUP_ON_START" = "$2" ]; then kill -HUP "$PPID"; sleep 0.1; fi
    if [ "$FAKE_TERM_ON_START" = "$2" ]; then kill -TERM "$PPID"; sleep 0.1; fi
    if [ "$FAKE_START_MISSING" = "$2" ]; then
        echo "Error response from daemon: No such container: $2" >&2
        exit 1
    fi
    if [ "$FAKE_START_FAIL" = "$2" ]; then echo 'test start failure' >&2; exit 1; fi
    ;;
  kill)
    if [ "$FAKE_KILL_FAIL" = 1 ]; then exit 1; fi
    sig=KILL
    shift
    if [ "$1" = --signal ]; then sig=${2#SIG}; shift 2; fi
    cname=$1
    if [ -f "$FAKE_ROOT/$cname.pid" ]; then kill "-$sig" "$(cat "$FAKE_ROOT/$cname.pid")" 2>/dev/null || true; fi
    ;;
  image)
    if [ "$2" = inspect ] && [ -n "$FAKE_REMOVE_APP_ON_IMAGE_INSPECT" ]; then
        rm -rf -- "$FAKE_ROOT/apps/$FAKE_REMOVE_APP_ON_IMAGE_INSPECT" || exit 1
    fi
    test -f "$FAKE_ROOT/image"
    ;;
  import) cat >/dev/null; touch "$FAKE_ROOT/image" ;;
  run)
    if [ "$FAKE_STATIC_ERROR" = 1 ]; then
        echo 'exec /usr/local/bin/holo: no such file or directory' >&2
        exit 255
    fi
    m_holo="" m_restic="" m_cache="" m_tmp="" m_seed="" m_repo="" m_bridge="" m_app_src="" m_app_name=""
    while [ "$1" != --entrypoint ]; do
        case "$1" in
            --name) name=$2; shift ;;
            --mount)
                spec=$2
                src=${spec#type=bind,\"source=}
                src=${src%%'","target='*}
                tgt=${spec#*'"target='}
                tgt=${tgt%%\"*}
                case "$src" in
                    *'""'*) src=$(printf '%s.' "$src" | sed 's/""/"/g'); src=${src%.} ;;
                esac
                if [ ! -e "$src" ]; then
                    echo "docker: invalid mount source path does not exist: $src" >&2
                    exit 125
                fi
                case "$tgt" in
                    /usr/local/bin/holo) m_holo=$src ;;
                    /usr/local/bin/restic) m_restic=$src ;;
                    /cache) m_cache=$src ;;
                    /var/tmp/holo) m_tmp=$src ;;
                    /var/tmp/holo-seed) m_seed=$src ;;
                    /repo) m_repo=$src ;;
                    /run/holo) m_bridge=$src ;;
                    /apps/*) m_app_src=$src; m_app_name=${tgt#/apps/} ;;
                esac
                shift
                ;;
        esac
        shift
    done
    exe=$2
    shift 3
    subcmd=$2
    if [ "$FAKE_HANG" = 1 ] || [ "$FAKE_HANG_OP" = "$subcmd" ]; then
        printf '%s\n' "$$" > "$FAKE_ROOT/$name.pid"
        touch "$FAKE_ROOT/ready"
        exec sleep 60
    fi
    if [ -n "$FAKE_FAILED_APP" ] && [ "$subcmd" = restic-backup ] && [ "$m_app_name" = "$FAKE_FAILED_APP" ]; then
        echo 'test backup failure' >&2
        exit 1
    fi
    if [ "$FAKE_RESTORE_ERROR" = 1 ] && [ "$subcmd" = restic-restore ]; then
        echo 'test restore failure' >&2
        exit 1
    fi
    if [ "$FAKE_EXCHANGE_FAIL_POST" = 1 ] && [ "$subcmd" = exchange ]; then
        # Simulate exchange succeeding and post-exchange rename to .replaced-* failing,
        # leaving original live data inside the restore wrapper.
        stage=$3; live=$4
        tmp_swap="${live}.tmp-swap"
        mv "$live" "$tmp_swap"
        mv "$stage" "$live"
        mv "$tmp_swap" "$stage"
        echo 'the restored data is live; the original is still in the staging folder' >&2
        exit 1
    fi
    if [ "$subcmd" = restic-backup ] || [ "$subcmd" = restic-restore ]; then
        pass_dir=$(mktemp -d "${FAKE_ROOT}/pass-XXXXXX")
        trap 'rm -rf -- "$pass_dir"' EXIT
        export HOLO_TEST_FAKE_CONTAINER=1
        export HOLO_TEST_MOUNT_HOLO="$m_holo"
        export HOLO_TEST_MOUNT_RESTIC="$m_restic"
        export HOLO_TEST_MOUNT_PASS_DIR="$pass_dir"
        [ -n "$m_cache" ] && export HOLO_TEST_MOUNT_CACHE="$m_cache"
        [ -n "$m_tmp" ] && export HOLO_TEST_MOUNT_TMP="$m_tmp"
        [ -n "$m_seed" ] && export HOLO_TEST_MOUNT_SEED_DIR="$m_seed"
        [ -n "$m_repo" ] && export HOLO_TEST_MOUNT_REPO="$m_repo"
        [ -n "$m_bridge" ] && export HOLO_TEST_MOUNT_BRIDGE="$m_bridge"
        if [ "$subcmd" = restic-backup ]; then
            parent_dir=$(dirname "$m_app_src")
            if [ "$(basename "$parent_dir")" = apps ] && [ "$(basename "$m_app_src")" = "$m_app_name" ]; then
                export HOLO_TEST_MOUNT_APP_CWD="$(dirname "$parent_dir")"
                export HOLO_TEST_MOUNT_APP_REL="apps/$m_app_name"
            else
                view_dir=$(mktemp -d "${m_tmp}/view-XXXXXX")
                mkdir -p "$view_dir/apps"
                cp -a -- "$m_app_src" "$view_dir/apps/$m_app_name"
                export HOLO_TEST_MOUNT_APP_CWD="$view_dir"
                export HOLO_TEST_MOUNT_APP_REL="apps/$m_app_name"
            fi
        fi
        exec 3<&0
        "$m_holo" "$@" <&3 &
        hpid=$!
        exec 3<&-
        printf '%s\n' "$hpid" > "$FAKE_ROOT/$name.pid"
        wait "$hpid"
        rc=$?
        rm -f -- "$FAKE_ROOT/$name.pid"
        rm -rf -- "$pass_dir"
        exit "$rc"
    fi
    exec "$exe" "$@"
    ;;
  *) exit 2 ;;
esac
"#;

const BTRFS: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_ROOT/btrfs.log"
case "$1 $2" in
  'subvolume snapshot')
    if [ "$FAKE_SNAPSHOT_ERROR" = 1 ]; then exit 1; fi
    mkdir "$FAKE_ROOT/snapshot-copy"
    cp -a "$4/." "$FAKE_ROOT/snapshot-copy"
    mv "$FAKE_ROOT/snapshot-copy" "$5"
    ;;
  'property set') : ;;
  'subvolume delete')
    if [ "$FAKE_DELETE_ERROR" = 1 ]; then exit 1; fi
    rm -rf -- "$3"
    echo 'WARNING: cannot read default subvolume id: Operation not permitted' >&2
    ;;
  *) exit 2 ;;
esac
"#;

const SYSTEMCTL: &str = r#"#!/bin/sh
set -eu
printf 'systemctl %s\n' "$*" >> "$FAKE_ROOT/schedule.log"
case "$*" in
    '--user show-environment')
        if [ "${FAKE_NO_USER_SYSTEMD-}" = 1 ]; then echo 'fake user bus down' >&2; exit 1; fi
        echo 'TOKEN=sample-secret-value'
        ;;
    '--user daemon-reload') ;;
    '--user stop holo-backup.timer') ;;
    '--user clean --what=state holo-backup.timer') rm -f "$FAKE_ROOT/timer-stamp" ;;
    '--user enable --now holo-backup.timer') touch "$FAKE_ROOT/timer-enabled" "$FAKE_ROOT/timer-stamp" ;;
    '--user disable --now holo-backup.timer') rm -f "$FAKE_ROOT/timer-enabled" ;;
    '--user show holo-backup.timer --property=NextElapseUSecRealtime')
        printf 'NextElapseUSecRealtime=%s\n' "${FAKE_NEXT_RUN-}"
        ;;
    '--user show holo-backup.service -p ExecStart')
        printf 'ExecStart=%s\n' "${FAKE_EXEC_START-/usr/bin/holo backup create --scheduled}"
        ;;
    '--user show holo-backup.service --property=ExecMainStartTimestamp,Result,ActiveState,ExecMainExitTimestamp')
        printf 'ExecMainStartTimestamp=%s\n' "${FAKE_STARTED-}"
        printf 'ExecMainExitTimestamp=%s\n' "${FAKE_EXITED-}"
        printf 'Result=%s\n' "${FAKE_RESULT-success}"
        printf 'ActiveState=%s\n' "${FAKE_ACTIVE-inactive}"
        ;;
    *) exit 2 ;;
esac
"#;

const CALENDAR: &str = r#"#!/bin/sh
printf 'systemd-analyze %s\n' "$*" >> "$FAKE_ROOT/schedule.log"
[ "$#" = 2 ] && [ "$1" = calendar ] || exit 2
case "$2" in *Mars/Base*) exit 1 ;; esac
"#;

const LOGINCTL: &str = r#"#!/bin/sh
set -eu
printf 'loginctl %s\n' "$*" >> "$FAKE_ROOT/schedule.log"
case "$1" in
    show-user) [ "$3 $4" = "--property=Linger --value" ]; echo "${FAKE_LINGER-yes}" ;;
    enable-linger) [ "$#" = 1 ] && [ "${FAKE_LINGER_REFUSED-}" != 1 ] ;;
    *) exit 2 ;;
esac
"#;

fn find_host_tool(name: &str) -> PathBuf {
    if let Ok(output) = Command::new("mise").args(["which", name]).output()
        && output.status.success()
    {
        let resolved = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !resolved.is_empty() && Path::new(&resolved).is_file() {
            return PathBuf::from(resolved);
        }
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file());
    assert!(
        found.is_some(),
        "host test tool `{name}` not found on PATH or via mise"
    );
    found.unwrap()
}

fn restic_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| find_host_tool("restic"))
}

fn rclone_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| find_host_tool("rclone"))
}

fn fake_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        common::bin_dir(
            "holo-restic-backup-bins",
            &[
                ("docker", DOCKER),
                ("btrfs", BTRFS),
                ("holo-backup", "#!/bin/sh\nexit 42\n"),
            ],
        )
    })
}

struct Fixture(Sandbox);

impl Fixture {
    fn new() -> Self {
        let fx = Self(Sandbox::new());
        let root = fx.0.root().display();
        fx.write(
            "config/config.toml",
            &format!(
                "hostname = \"host\"\n\
                 data_dir = \"{root}/apps\"\n\
                 backup_dir = \"{root}/backups\"\n\
                 [stacks]\n\
                 media = \"{root}/stack\"\n"
            ),
        );
        fx.write(
            "config/env.toml",
            &format!("TOKEN = \"sample-secret-value\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
        );
        fx.write("stack/.holo-stack", "");
        fs::create_dir_all(fx.path("remote")).unwrap();
        fx.write(
            "rclone.conf",
            &format!("[copy]\ntype = alias\nremote = {root}/remote\n"),
        );
        fx
    }

    fn with_systemd() -> Self {
        let fx = Self::new();
        let bin = fx.path("bin");
        for (name, script) in [
            ("systemctl", SYSTEMCTL),
            ("systemd-analyze", CALENDAR),
            ("loginctl", LOGINCTL),
        ] {
            common::write_executable(&bin.join(name), script);
        }
        fx
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path(path)
    }

    fn write(&self, path: &str, contents: &str) {
        self.0.write(path, contents);
    }

    fn app(&self, name: &str) {
        self.write(&format!("stack/{name}/compose.yml"), "services: {}\n");
        self.write(&format!("apps/{name}/data.txt"), "app data\n");
    }

    fn holo(&self) -> Command {
        let local_bin = self.path("bin");
        let restic_dir = restic_bin().parent().unwrap();
        let rclone_dir = rclone_bin().parent().unwrap();
        let mut command = self.0.std_command(
            assert_cmd::cargo::cargo_bin!("holo"),
            &[&local_bin, fake_bin(), restic_dir, rclone_dir],
            "config/config.toml",
            "xdg-data",
        );
        command
            .env("DOCKER_LOG", self.path("docker.log"))
            .env("FAKE_ROOT", self.0.root())
            .env("RESTIC_CACHE_DIR", self.path("restic-cache"))
            .env("RCLONE_CONFIG", self.path("rclone.conf"))
            .env("XDG_CACHE_HOME", self.path("xdg-cache"))
            .env("HOLO_TEST_ALLOW_DYNAMIC_HELPER", "1");
        command
    }

    fn create(&self) -> Command {
        let mut cmd = self.holo();
        cmd.args(["backup", "create"]);
        cmd
    }

    fn create_at(&self, time: &str) -> Command {
        let mut cmd = self.create();
        cmd.env("HOLO_TEST_NOW", time);
        cmd
    }

    fn remote(&self) -> Command {
        let mut cmd = self.holo();
        cmd.env("HOLO_BACKUP_REMOTE", "copy:servers");
        cmd
    }

    fn remote_create_at(&self, time: &str) -> Command {
        let mut cmd = self.remote();
        cmd.args(["backup", "create"]).env("HOLO_TEST_NOW", time);
        cmd
    }

    fn schedule(&self, action: &str) -> Command {
        let mut cmd = self.holo();
        cmd.env("XDG_CONFIG_HOME", self.path("xdg"))
            .env("HOME", self.path("home"))
            .args(["backup", "schedule", action]);
        cmd
    }

    fn schedule_files(&self) -> [PathBuf; 2] {
        let dir = self.path("xdg/systemd/user");
        [
            dir.join("holo-backup.service"),
            dir.join("holo-backup.timer"),
        ]
    }

    fn schedule_log(&self) -> String {
        fs::read_to_string(self.path("schedule.log")).unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap_or_default()
    }

    fn local_repo(&self) -> PathBuf {
        self.path("backups/repo")
    }

    fn remote_repo(&self, host: &str) -> PathBuf {
        self.path(&format!("remote/servers/{host}/repo"))
    }

    fn restic_raw(&self, repo: &Path, args: &[&str]) -> String {
        let out = Command::new(restic_bin())
            .args(["-r", &repo.display().to_string()])
            .args(args)
            .env("RESTIC_PASSWORD", RESTIC_PASS)
            .env("RESTIC_CACHE_DIR", self.path("restic-cache"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "restic {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

fn container_line(
    id: &str,
    name: &str,
    mounts: &serde_json::Value,
    network: &str,
    stop_label: Option<&str>,
) -> String {
    let label = serde_json::to_string(&stop_label).unwrap();
    format!(r#""{id}" "/{name}" {mounts} "{network}" {label} false false"#)
}

fn stop_fixture() -> Fixture {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("running", "aa\nbb\n");
    fx.write(
        "inspected",
        &format!(
            "{}\n{}\n",
            container_line(
                "aa",
                "provider",
                &serde_json::json!([{"Type": "bind", "Source": fx.path("apps/alpha"), "RW": true}]),
                "default",
                None,
            ),
            container_line("bb", "client", &serde_json::json!([]), "container:aa", None),
        ),
    );
    fx
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

// ---------------------------------------------------------------------------
// 1. Binary, password, and security boundaries
// ---------------------------------------------------------------------------

#[test]
fn backup_is_built_in_helper_is_hidden_and_download_is_removed() {
    let fx = Fixture::new();
    fx.holo()
        .args(["backup", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("prune"))
        .stdout(predicate::str::contains("download").not());
    fx.holo()
        .args(["backup", "download", "latest"])
        .assert()
        .failure();
    fx.holo()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("__helper").not());
}

#[test]
fn missing_or_wrong_password_and_old_or_dynamic_restic_fail_before_stopping() {
    let fx = stop_fixture();
    fx.write("config/env.toml", "TOKEN = \"sample-secret-value\"\n");
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("RESTIC_PASSWORD is not set"));
    assert!(!fx.log().contains("stop "));

    // Outdated restic 0.17.3 rejected cleanly.
    let old_restic = fx.path("bin/restic");
    common::write_executable(&old_restic, "#!/bin/sh\necho 'restic 0.17.3'\n");
    fx.create()
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("0.18.0 or newer"));
    fs::remove_file(&old_restic).unwrap();

    // Dynamic holo binary rejected when HOLO_TEST_ALLOW_DYNAMIC_HELPER is unset.
    fx.create()
        .env_remove("HOLO_TEST_ALLOW_DYNAMIC_HELPER")
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("dynamically linked"));
    assert!(!fx.log().contains("stop "));

    // Wrong password rejected against an initialized repository.
    fx.write(
        "config/env.toml",
        &format!("RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    fx.create_at(FIRST_RUN).assert().success();
    fx.create_at(SECOND_RUN)
        .env("HOLO_RESTIC_PASSWORD", "unused")
        .assert()
        .success();
    fx.write("config/env.toml", "RESTIC_PASSWORD = \"wrong-password\"\n");
    fx.create_at(THIRD_RUN)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "RESTIC_PASSWORD does not unlock the repository",
        ));
}

#[test]
fn docker_subprocesses_never_receive_secrets_or_exclude_patterns_on_argv() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/alpha/backup.toml",
        "exclude = [\"/sample-secret-value/\"]\n",
    );
    fx.create_at(FIRST_RUN)
        .arg("-v")
        .assert()
        .success()
        .stderr(predicate::str::contains("sample-secret-value").not())
        .stderr(predicate::str::contains(RESTIC_PASS).not());
    let docker_log = fx.log();
    assert!(!docker_log.contains(RESTIC_PASS), "{docker_log}");
    assert!(!docker_log.contains("sample-secret-value"), "{docker_log}");
    assert!(!docker_log.contains("--exclude"), "{docker_log}");
    let plain_env = fs::read_to_string(fx.path("docker-plain.env")).unwrap();
    assert!(!plain_env.contains(RESTIC_PASS), "{plain_env}");
    assert!(!plain_env.contains("sample-secret-value"), "{plain_env}");
}

// ---------------------------------------------------------------------------
// 2. Local backup, incremental parent, manifest format 2, and safeguards
// ---------------------------------------------------------------------------

#[test]
fn first_backup_initializes_private_repo_leaves_legacy_folders_and_supports_incremental_parent() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("backups/20250101T000000Z/legacy.tar.zst", "legacy");
    fx.write("stack/.compose.auto.yml", "generated");
    fx.write("stack/compose.auto.yml", "legacy-generated");

    fx.create_at(FIRST_RUN)
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ backed up alpha (added "))
        .stderr(predicate::str::contains(
            "✓ backed up the config and stacks (added ",
        ));
    assert_eq!(mode(&fx.local_repo()), 0o700);
    assert!(fx.path("backups/20250101T000000Z/legacy.tar.zst").is_file());

    // Duplicate timestamp is rejected.
    fx.create_at(FIRST_RUN)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("already exists for host host"));

    // Second run passes --parent and keeps format 2 manifest with snapshot_id & canonical_id.
    fx.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();

    let show_json = fx
        .holo()
        .args(["backup", "show", SECOND_RUN, "--json"])
        .output()
        .unwrap();
    assert!(show_json.status.success());
    let val: serde_json::Value = serde_json::from_slice(&show_json.stdout).unwrap();
    assert_eq!(val["format"], 2);
    assert_eq!(val["state"], "complete");
    let alpha = val["archives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "alpha")
        .unwrap();
    assert!(alpha["snapshot_id"].as_str().is_some());
    assert!(alpha["canonical_id"].as_str().is_some());

    // Generated compose files are omitted from the config snapshot.
    let cfg_id = val["archives"][0]["snapshot_id"].as_str().unwrap();
    let cfg_ls = fx.restic_raw(&fx.local_repo(), &["ls", cfg_id]);
    assert_ls_members(
        &cfg_ls,
        &["/manifest.toml", "/config/config.toml"],
        &[".compose.auto.yml", "compose.auto.yml"],
    );
}

fn assert_ls_members(ls: &str, present: &[&str], absent: &[&str]) {
    for needle in present {
        assert!(ls.contains(needle), "expected {needle:?} in:\n{ls}");
    }
    for needle in absent {
        assert!(!ls.contains(needle), "unexpected {needle:?} in:\n{ls}");
    }
}

#[test]
fn non_empty_non_repo_dir_and_overlapping_backup_dir_are_refused() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("backups/repo/stray.txt", "not a restic repo");
    fx.create_at(FIRST_RUN)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("not a Restic repository"));

    fx.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_DIR", fx.path("apps/backups"))
        .assert()
        .code(1)
        .stderr(predicate::str::contains("inside data_dir"));
}

#[test]
fn failed_app_continues_siblings_and_does_not_displace_healthy_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.create_at(FIRST_RUN).assert().success();
    fx.create_at(SECOND_RUN)
        .env("FAKE_FAILED_APP", "alpha")
        .assert()
        .code(1);

    let ls = fx.holo().args(["backup", "ls", "--json"]).output().unwrap();
    assert!(ls.status.success());
    let val: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    let runs = val["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[0]["name"], SECOND_RUN);
    assert_eq!(runs[0]["state"], "failed: 1");
    assert_eq!(runs[1]["name"], FIRST_RUN);
    assert_eq!(runs[1]["state"], "complete");
}

// ---------------------------------------------------------------------------
// 3. Exclusions, slashless dir rules, and mutable-source race enforcement
// ---------------------------------------------------------------------------

#[test]
fn exclusions_keep_slashless_and_trailing_slash_dirs_empty_and_decode_dollar_labels() {
    let fx = Fixture::new();
    fx.app("plex");
    fx.write(
        "stack/plex/backup.toml",
        "exclude = [\"Cache\", \"Logs/\", \"*.tmp\"]\n",
    );
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {
                "plex": {
                    "labels": {
                        "holo.backup.exclude": "/$$RECYCLE.BIN/"
                    },
                    "volumes": [{
                        "type": "bind",
                        "source": fx.path("apps/plex"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );
    fx.write("apps/plex/Cache/junk.bin", "drop");
    fx.write("apps/plex/Logs/old.log", "drop");
    fx.write("apps/plex/sub/Logs", "regular-file-kept");
    fx.write("apps/plex/$RECYCLE.BIN/sample", "drop");
    fx.write("apps/plex/a.tmp", "drop");
    fx.write("apps/plex/keep.txt", "keep");

    fx.create_at(FIRST_RUN)
        .args(["plex", "--exclude", "Transcode/"])
        .assert()
        .success();

    let show = fx
        .holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .output()
        .unwrap();
    let val: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let plex_id = val["archives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "plex")
        .unwrap()["snapshot_id"]
        .as_str()
        .unwrap();
    let ls = fx.restic_raw(&fx.local_repo(), &["ls", plex_id]);
    assert_ls_members(
        &ls,
        &[
            "/apps/plex/Cache\n",
            "/apps/plex/Logs\n",
            "/apps/plex/sub/Logs\n",
            "/apps/plex/$RECYCLE.BIN\n",
            "/apps/plex/keep.txt\n",
        ],
        &[
            "/apps/plex/Cache/junk.bin",
            "/apps/plex/Logs/old.log",
            "/apps/plex/$RECYCLE.BIN/sample",
            "/apps/plex/a.tmp",
        ],
    );
}

#[test]
fn mutable_source_rewrites_raced_excludes_in_both_live_and_stopped_modes() {
    for (mode_name, live_flag, race_spec, kept_dir, dropped_path) in [
        (
            "live",
            true,
            "NewCache/raced.tmp:junk",
            "/apps/plex/NewCache\n",
            "/apps/plex/NewCache/raced.tmp",
        ),
        (
            "stopped",
            false,
            "raced.tmp:junk",
            "/apps/plex/keep.txt\n",
            "/apps/plex/raced.tmp",
        ),
    ] {
        assert_mutable_rewrite_case(mode_name, live_flag, race_spec, kept_dir, dropped_path);
    }
}

fn assert_mutable_rewrite_case(
    mode_name: &str,
    live_flag: bool,
    race_spec: &str,
    kept_dir: &str,
    dropped_path: &str,
) {
    let fx = Fixture::new();
    fx.app("plex");
    fx.write("apps/plex/keep.txt", "keep");
    fx.write(
        "stack/plex/backup.toml",
        "exclude = [\"*.tmp\", \"NewCache/\"]\n",
    );
    // In stopped mode, simulate a container marked holo.backup.stop: "false"
    // that remains running and writes a raced file after the pre-walk.
    if !live_flag {
        fx.write("running", "cc\n");
        fx.write(
            "inspected",
            &format!(
                "{}\n",
                container_line(
                    "cc",
                    "writer",
                    &serde_json::json!([{"Type": "bind", "Source": fx.path("apps/plex"), "RW": true}]),
                    "default",
                    Some("false"),
                )
            ),
        );
    }

    let mut cmd = fx.remote_create_at(FIRST_RUN);
    if live_flag {
        cmd.arg("--live");
    }
    cmd.env("HOLO_TEST_RACE_FILE", race_spec).assert().success();

    let local_canonical = assert_rewritten_repo(
        &fx,
        &fx.local_repo(),
        false,
        mode_name,
        kept_dir,
        dropped_path,
    );
    let remote_canonical = assert_rewritten_repo(
        &fx,
        &fx.remote_repo("host"),
        true,
        mode_name,
        kept_dir,
        dropped_path,
    );
    assert_eq!(local_canonical, remote_canonical, "{mode_name}");

    let all_json: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let runs = all_json["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{mode_name}: {runs:?}");
    assert_eq!(runs[0]["name"], FIRST_RUN);
    assert_eq!(runs[0]["place"], "local+remote");
}

fn assert_rewritten_repo(
    fx: &Fixture,
    repo: &Path,
    remote_flag: bool,
    mode_name: &str,
    kept_dir: &str,
    dropped_path: &str,
) -> String {
    let mut show_cmd = if remote_flag { fx.remote() } else { fx.holo() };
    show_cmd.args(["backup", "show", FIRST_RUN, "--json"]);
    if remote_flag {
        show_cmd.arg("--remote");
    }
    let show = show_cmd.output().unwrap();
    assert!(
        show.status.success(),
        "{mode_name} (remote={remote_flag}): {}",
        String::from_utf8_lossy(&show.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let plex = val["archives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "plex")
        .unwrap();
    // Post-rewrite stats exclude the 4-byte raced file (`data.txt` 9B + `keep.txt` 4B).
    assert_eq!(plex["files"], 2, "{mode_name} (remote={remote_flag})");
    assert_eq!(plex["bytes_read"], 13, "{mode_name} (remote={remote_flag})");
    let canonical = plex["canonical_id"].as_str().unwrap().to_owned();

    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(repo, &["snapshots", "--json"])).unwrap();
    let app_snap = snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "kind:app")
        })
        .unwrap();
    let snap_canonical = app_snap["original"]
        .as_str()
        .or_else(|| app_snap["id"].as_str())
        .unwrap();
    assert_eq!(snap_canonical, canonical, "{mode_name}");
    let ls = fx.restic_raw(repo, &["ls", app_snap["id"].as_str().unwrap()]);
    assert!(ls.contains(kept_dir), "{mode_name}: {ls}");
    assert!(!ls.contains(dropped_path), "{mode_name}: {ls}");
    canonical
}

// ---------------------------------------------------------------------------
// 4. Remote mirroring, promoted-config copy, zero-local, GFS, and deferred prune
// ---------------------------------------------------------------------------

#[test]
fn promoted_config_copies_to_remote_confirms_canonical_id_and_enforces_local_vs_remote_gfs() {
    let fx = Fixture::new();
    fx.app("alpha");
    // Write 3 daily runs with backup_keep_local=1 and backup_keep_remote=0 + backup_keep_daily=3.
    // Local repo keeps only 1 run (keep-last only); remote repo keeps all 3 daily runs (GFS).
    for run in [FIRST_RUN, SECOND_RUN, THIRD_RUN] {
        fx.remote_create_at(run)
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_KEEP_REMOTE", "0")
            .env("HOLO_BACKUP_KEEP_DAILY", "3")
            .env("HOLO_TIMEZONE", "UTC")
            .assert()
            .success()
            .stderr(predicate::str::contains(format!("✓ uploaded {run}")));
    }

    let local_ls: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(local_ls["runs"].as_array().unwrap().len(), 1);
    assert_eq!(local_ls["runs"][0]["name"], THIRD_RUN);

    let remote_ls: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--remote", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(remote_ls["runs"].as_array().unwrap().len(), 3);

    // Combined ls JSON shows exact placement for every run.
    let all: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let places: Vec<(&str, &str)> = all["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r["place"].as_str().unwrap()))
        .collect();
    assert_eq!(
        places,
        [
            (THIRD_RUN, "local+remote"),
            (SECOND_RUN, "remote"),
            (FIRST_RUN, "remote"),
        ]
    );

    // `holo backup upload` with nothing pending says so and succeeds.
    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_REMOTE", "0")
        .env("HOLO_BACKUP_KEEP_DAILY", "3")
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
}

#[test]
fn all_zero_remote_retention_and_unreadable_timezone_fail_closed() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_REMOTE", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("backup_keep_remote"));

    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_REMOTE", "0")
        .env("HOLO_BACKUP_KEEP_DAILY", "7")
        .env("HOLO_TIMEZONE", "Mars/Olympus")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("Mars/Olympus"));
}

#[test]
fn direct_to_remote_uses_bridge_writes_state_cache_skips_local_repo_and_restores_remote() {
    let fx = Fixture::new();
    fx.app("plex");
    fx.write("apps/plex/db.txt", "remote-direct-payload");

    // backup_keep_local=0 without backup_remote fails before writing anything.
    fx.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("requires backup_remote"));

    // Direct-to-remote succeeds even when backup_min_free > free space and creates NO local repo.
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_MIN_FREE", "50G")
        .env("HOLO_TEST_FREE_SPACE", "1024")
        .assert()
        .success();
    assert!(!fx.path("backups").exists());
    assert!(fx.remote_repo("host").join("config").is_file());
    assert_eq!(mode(&fx.path("config/backup-state.toml")), 0o600);

    // Dry run under zero-local notes direct streaming and skips local free space.
    fx.remote()
        .args(["backup", "create", "--dry-run"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_MIN_FREE", "50G")
        .env("HOLO_TEST_FREE_SPACE", "1024")
        .assert()
        .success()
        .stderr(predicate::str::contains("would stream snapshots directly"));

    // Missing data_dir is caught from backup-state.toml under backup_keep_local=0.
    fs::remove_dir_all(fx.path("apps/plex")).unwrap();
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("no app has a data folder"))
        .stderr(predicate::str::contains(FIRST_RUN));

    // Direct restore from remote brings plex back without creating a local repository.
    fx.remote()
        .args(["restore", "latest", "plex"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fx.path("apps/plex/db.txt")).unwrap(),
        "remote-direct-payload"
    );
    assert!(!fx.path("backups").exists());

    // Leftover local repo warns without shadowing remote `latest`.
    fs::create_dir_all(fx.local_repo()).unwrap();
    fx.remote()
        .args(["backup", "ls"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains("leftover local repository"))
        .stdout(predicate::str::contains(FIRST_RUN));

    // Config file named backup-state.toml is refused.
    let bad_cfg = fx.path("config/backup-state.toml");
    fs::write(
        &bad_cfg,
        "backup_keep_local = \"0\"\nbackup_remote = \"copy:servers\"\n",
    )
    .unwrap();
    fx.holo()
        .args(["backup", "create"])
        .env("HOLO_CONFIG", &bad_cfg)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("backup-state.toml"));
}

#[test]
fn clean_run_starting_with_prune_pending_prunes_once_and_clears_flag() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "10")
        .assert()
        .success();

    // Wrap restic to log every invoked subcommand so we can prove `prune` runs
    // once when `local_prune_pending = true` and is skipped on the subsequent clean run.
    let log = fx.path("restic-ops.log");
    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
            log.display(),
            restic_bin().display()
        ),
    );
    fx.write("config/backup-state.toml", "local_prune_pending = true\n");

    fx.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "10")
        .assert()
        .success();
    let ops_after_second = fs::read_to_string(&log).unwrap();
    assert_eq!(
        ops_after_second
            .lines()
            .filter(|l| l.contains(" prune "))
            .count(),
        1,
        "{ops_after_second}"
    );
    let state_text = fs::read_to_string(fx.path("config/backup-state.toml")).unwrap();
    assert!(
        state_text.contains("local_prune_pending = false"),
        "{state_text}"
    );

    // Next clean run forgets nothing and starts with was_pending = false: must NOT prune.
    fx.create_at(THIRD_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "10")
        .assert()
        .success();
    let ops_after_third = fs::read_to_string(&log).unwrap();
    assert_eq!(
        ops_after_third
            .lines()
            .filter(|l| l.contains(" prune "))
            .count(),
        1,
        "{ops_after_third}"
    );
}

// ---------------------------------------------------------------------------
// 5. verify, prune, rm, show masking, dry-run, and missing config/data checks
// ---------------------------------------------------------------------------

#[test]
fn verify_prune_rm_and_show_work_for_local_and_remote_and_mask_rotated_secrets() {
    let fx = Fixture::new();
    fx.app("alpha");
    // Put a secret value inside an unreadable stack member path so it lands in
    // manifest `skipped`, then rotate the secret in `env.toml` and verify `show`
    // STILL masks the rotated secret using snapshot `/config/env.toml`.
    fx.write("stack/alpha/sample-secret-value.txt", "secret-file");
    fs::set_permissions(
        fx.path("stack/alpha/sample-secret-value.txt"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    fx.remote_create_at(FIRST_RUN).assert().success();
    fs::set_permissions(
        fx.path("stack/alpha/sample-secret-value.txt"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    // Rotate TOKEN in live env.toml.
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"new-rotated-value\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    let show = fx
        .remote()
        .args(["backup", "show", FIRST_RUN, "--remote"])
        .output()
        .unwrap();
    assert!(show.status.success());
    let stdout = String::from_utf8(show.stdout).unwrap();
    assert!(!stdout.contains("sample-secret-value"), "{stdout}");
    assert!(stdout.contains("********"), "{stdout}");

    // verify (local, remote, --host implies remote, and --read-data-subset).
    fx.holo().args(["backup", "verify"]).assert().success();
    fx.remote()
        .args([
            "backup",
            "verify",
            "--host",
            "host",
            "--read-data-subset",
            "100%",
        ])
        .assert()
        .success();

    // prune (--dry-run and real).
    assert_prune_output_phrasing(&fx);

    // rm refuses `latest` before taking backup.lock.
    let lock = fs::File::create(fx.path("config/backup.lock")).unwrap();
    lock.try_lock().unwrap();
    fx.holo()
        .args(["backup", "rm", "latest"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("YYYYMMDDTHHMMSSZ"));
    // verify takes backup.lock and fails when lock is held.
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("backup"));
    drop(lock);

    // rm removes local run without touching remote and logs a single completion line.
    assert_rm_single_completion_line(&fx, false);
    fx.holo()
        .args(["backup", "ls"])
        .assert()
        .success()
        .stdout("");
    fx.remote()
        .args(["backup", "ls", "--remote"])
        .assert()
        .success()
        .stdout(predicate::str::contains(FIRST_RUN));

    // Remote rm also emits only its single completion line (no duplicate expiry note).
    assert_rm_single_completion_line(&fx, true);
}

fn assert_prune_output_phrasing(fx: &Fixture) {
    let ops_log = fx.path("prune-ops.log");
    let restic_wrapper = fx.path("bin/restic");
    common::write_executable(
        &restic_wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
            ops_log.display(),
            restic_bin().display()
        ),
    );
    fx.write("config/backup-state.toml", "local_prune_pending = false\n");

    let dry_prune = fx
        .holo()
        .args(["backup", "prune", "--dry-run"])
        .output()
        .unwrap();
    let dry_err = String::from_utf8_lossy(&dry_prune.stderr);
    assert!(dry_prune.status.success(), "{dry_err}");
    assert!(
        dry_err.contains("checking prune plan for backup repository")
            && dry_err.contains("prune dry run: nothing to free,")
            && dry_err.contains("stored")
            && !dry_err.contains("to repack:")
            && !dry_err.contains("pruning backup repository")
            && !dry_err.contains("pruned repository"),
        "prune --dry-run must report normalized dry-run summary, not raw/mutating wording:\n{dry_err}"
    );
    let dry_ops = fs::read_to_string(&ops_log).unwrap();
    assert!(
        dry_ops
            .lines()
            .any(|line| line.contains(" prune ") && line.contains("--dry-run")),
        "prune --dry-run must pass --dry-run to restic:\n{dry_ops}"
    );
    let state_after_dry = fs::read_to_string(fx.path("config/backup-state.toml")).unwrap();
    assert!(
        state_after_dry.contains("local_prune_pending = false")
            && !state_after_dry.contains("local_prune_pending = true"),
        "prune --dry-run must not set local_prune_pending:\n{state_after_dry}"
    );

    fs::write(&ops_log, "").unwrap();
    let real_prune = fx
        .remote()
        .args(["backup", "prune", "--remote", "--max-unused", "0"])
        .output()
        .unwrap();
    let real_err = String::from_utf8_lossy(&real_prune.stderr);
    assert!(real_prune.status.success(), "{real_err}");
    assert!(
        real_err.contains("pruning backup repository")
            && real_err.contains("pruned repository: nothing to free,")
            && real_err.contains("stored")
            && !real_err.contains("to repack:")
            && !real_err.contains("prune dry run"),
        "real prune must report normalized pruned summary:\n{real_err}"
    );
    let real_ops = fs::read_to_string(&ops_log).unwrap();
    assert!(
        real_ops.lines().any(|line| line.contains(" prune ")
            && line.contains("--max-unused 0")
            && !line.contains("--dry-run")),
        "real prune must invoke restic prune without --dry-run:\n{real_ops}"
    );
    fs::remove_file(&restic_wrapper).unwrap();
}

fn assert_rm_single_completion_line(fx: &Fixture, remote: bool) {
    let mut cmd = if remote { fx.remote() } else { fx.holo() };
    cmd.args(["backup", "rm", FIRST_RUN]);
    if remote {
        cmd.arg("--remote");
    }
    let out = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let expected = if remote {
        format!("removed run {FIRST_RUN} from rclone:")
    } else {
        format!("removed run {FIRST_RUN} from ")
    };
    assert!(err.contains(&expected), "missing `{expected}`:\n{err}");
    assert_eq!(
        err.matches(&format!("removed run {FIRST_RUN}")).count(),
        1,
        "backup rm must not print a duplicate removed-run line:\n{err}"
    );
}

#[test]
fn missing_config_and_low_local_space_guards_protect_earlier_runs() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN).assert().success();

    // Low local space skips before stopping containers.
    fx.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_MIN_FREE", "50G")
        .env("HOLO_TEST_FREE_SPACE", (10_u64 << 30).to_string())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("skipped the backup"));
    fx.create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_MIN_FREE", "50G")
        .env("HOLO_TEST_FREE_SPACE", (10_u64 << 30).to_string())
        .assert()
        .success()
        .stderr(predicate::str::contains("the run would be skipped"));

    // Missing config.toml refuses backup and points to `holo restore <time> --config`.
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    fx.create_at(SECOND_RUN)
        .env("HOLO_HOSTNAME", "host")
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "holo restore {FIRST_RUN} --config"
        )));
}

// ---------------------------------------------------------------------------
// 6. Restore pipeline: local, remote, --repo, metadata, post-exchange safety, nocow
// ---------------------------------------------------------------------------

#[test]
fn restore_preserves_root_mode_supports_explicit_repo_and_host_and_protects_post_exchange() {
    let fx = Fixture::new();
    fx.app("dockflare");
    fx.write("apps/dockflare/state.json", "v1");
    fs::set_permissions(
        fx.path("apps/dockflare"),
        fs::Permissions::from_mode(0o2750),
    )
    .unwrap();
    fx.create_at(FIRST_RUN).assert().success();

    // Modify live data, restore from explicit `--repo` (auto-selecting sole host).
    fx.write("apps/dockflare/state.json", "v2");
    fs::set_permissions(fx.path("apps/dockflare"), fs::Permissions::from_mode(0o700)).unwrap();
    fx.holo()
        .args(["restore", FIRST_RUN, "dockflare", "--repo"])
        .arg(fx.local_repo())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fx.path("apps/dockflare/state.json")).unwrap(),
        "v1"
    );
    assert_eq!(mode(&fx.path("apps/dockflare")), 0o2750);

    // Multi-host repo fails without `--host` listing available hosts and succeeds with `--host`.
    fx.create_at(SECOND_RUN)
        .env("HOLO_HOSTNAME", "other-host")
        .assert()
        .success();
    fx.holo()
        .args(["restore", "latest", "--dry-run", "--repo"])
        .arg(fx.local_repo())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("multiple hosts"))
        .stderr(predicate::str::contains("other-host"));
    fx.holo()
        .args([
            "restore",
            "latest",
            "--dry-run",
            "--repo",
            &fx.local_repo().display().to_string(),
            "--host",
            "other-host",
        ])
        .assert()
        .success();

    // Post-exchange rename failure MUST NOT recursively delete the wrapper holding original data.
    fx.write("apps/dockflare/state.json", "precious-live-v3");
    fx.holo()
        .args(["restore", FIRST_RUN, "dockflare"])
        .env("FAKE_EXCHANGE_FAIL_POST", "1")
        .assert()
        .code(1);
    assert_eq!(
        fs::read_to_string(fx.path("apps/dockflare/state.json")).unwrap(),
        "v1"
    );
    let preserved_wrap = fs::read_dir(fx.path("apps"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".dockflare.restore-")
        })
        .expect("restore wrapper holding swapped-out live data must be preserved");
    assert_eq!(
        fs::read_to_string(preserved_wrap.path().join("apps/dockflare/state.json")).unwrap(),
        "precious-live-v3"
    );
}

#[test]
fn restore_keeps_identical_stack_when_skipped_path_contains_env_secret() {
    let fx = Fixture::new();
    fx.app("alpha");
    // Unreadable file whose path contains a stored secret value.
    let secret_file = fx.path("stack/alpha/sample-secret-value.unreadable");
    fs::write(&secret_file, "x").unwrap();
    fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o000)).unwrap();
    fx.create_at(FIRST_RUN).assert().success();

    // Identical config + stack must be skipped without needing --overwrite-config.
    fx.holo()
        .args(["restore", FIRST_RUN, "--config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("skip identical"));
    fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn stop_order_recovery_and_ctrl_c_restart_containers_cleanly() {
    let fx = stop_fixture();
    let child = fx
        .create_at(FIRST_RUN)
        .env("FAKE_HANG_OP", "restic-backup")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    kill_process(Pid::from_child(&child), Signal::INT).unwrap();
    child.wait_with_output().unwrap().assert().code(130);
    let log = fx.log();
    let stop_bb = log.find("stop bb\n").unwrap();
    let stop_aa = log.find("stop aa\n").unwrap();
    let start_aa = log.find("start aa\n").unwrap();
    let start_bb = log.find("start bb\n").unwrap();
    assert!(
        stop_bb < stop_aa && stop_aa < start_aa && start_aa < start_bb,
        "{log}"
    );
    assert!(!fx.path("config/backup-stopped").exists());
}

// ---------------------------------------------------------------------------
// 7. Schedule tests
// ---------------------------------------------------------------------------

#[test]
fn daily_and_weekly_schedules_write_units_validate_calendars_and_remove_cleanly() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily")
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ backups run daily at 03:00"))
        .stderr(predicate::str::contains("sample-secret-value").not());
    let [service, timer] = fx
        .schedule_files()
        .map(|path| fs::read_to_string(path).unwrap());
    assert!(service.contains(" backup create --scheduled\n"));
    assert!(timer.contains("OnCalendar=*-*-* 03:00:00\n"));

    fx.schedule("weekly")
        .args(["--day", "sat", "--at", "02:30"])
        .env("HOLO_TIMEZONE", "Europe/London")
        .assert()
        .success();
    fx.schedule("show")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("weekly sat 02:30\n"));

    fx.schedule("daily")
        .env("HOLO_TIMEZONE", "Mars/Base")
        .assert()
        .code(1);

    fx.schedule("off")
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ scheduled backups are off"));
    assert!(!fx.path("timer-enabled").exists());
    assert!(
        fx.schedule_log()
            .contains("disable --now holo-backup.timer")
    );
}

// ---------------------------------------------------------------------------
// 8. Pushover notifications (updated further in Task 3.2)
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
mod notifications {
    use std::collections::BTreeMap;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use super::*;

    const APP: &str = "fake-application-secret+marker";
    const USER: &str = "fake-user-secret&marker";
    const OK: &str = r#"{"status":1}"#;

    struct Request {
        form: BTreeMap<String, String>,
    }

    impl Request {
        fn read(stream: &TcpStream) -> Option<Self> {
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            if reader.read_line(&mut headers).unwrap() == 0 {
                return None;
            }
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, setting) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    length = setting.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let form = String::from_utf8(body)
                .unwrap()
                .split('&')
                .filter_map(|field| field.split_once('='))
                .map(|(key, setting)| (key.to_owned(), decode(setting)))
                .collect();
            Some(Self { form })
        }
    }

    fn decode(encoded: &str) -> String {
        let mut input = encoded.bytes();
        let mut bytes = Vec::new();
        while let Some(byte) = input.next() {
            bytes.push(match byte {
                b'+' => b' ',
                b'%' => {
                    let hex = |byte: u8| char::from(byte).to_digit(16).unwrap();
                    u8::try_from(hex(input.next().unwrap()) * 16 + hex(input.next().unwrap()))
                        .unwrap()
                }
                byte => byte,
            });
        }
        String::from_utf8(bytes).unwrap()
    }

    struct Server {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<Request>>>,
        worker: Option<JoinHandle<()>>,
    }

    impl Server {
        fn accepting() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let pending = Arc::clone(&requests);
            let worker = thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let Some(request) = Request::read(&stream) else {
                        break;
                    };
                    pending.lock().unwrap().push(request);
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{OK}",
                        OK.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            Self {
                addr,
                requests,
                worker: Some(worker),
            }
        }

        fn origin(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn received(&self, count: usize) -> Vec<Request> {
            let received = std::mem::take(&mut *self.requests.lock().unwrap());
            assert_eq!(received.len(), count);
            received
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = TcpStream::connect(self.addr);
            if let Some(worker) = self.worker.take() {
                worker.join().unwrap();
            }
        }
    }

    #[test]
    fn scheduled_backup_sends_start_and_finish_without_leaking_credentials() {
        let fx = stop_fixture();
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        let server = Server::accepting();
        let output = fx
            .create_at(FIRST_RUN)
            .args(["--scheduled", "-vv"])
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_PUSHOVER_API", server.origin())
            .env("HOLO_TEST_FREE_SPACE", (12_u64 << 30).to_string())
            .output()
            .unwrap();
        assert!(output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        for secret in [APP, USER, RESTIC_PASS] {
            assert!(!stderr.contains(secret));
        }
        let msgs = server.received(2);
        assert_eq!(msgs[0].form["title"], "Backup started on server1");
        assert_eq!(msgs[1].form["title"], "Backup finished on server1");
        let body = &msgs[1].form["message"];
        assert!(body.contains("<b>Apps</b> 1, added "), "{body}");
        assert!(body.contains("• alpha (added "), "{body}");
        assert!(
            body.contains("<b>Free in backup_dir</b> 12.0 GiB"),
            "{body}"
        );

        assert_scheduled_local_expiry_logs_and_notifies(&fx, &server);
    }

    fn assert_scheduled_local_expiry_logs_and_notifies(fx: &Fixture, server: &Server) {
        let second = fx
            .create_at(SECOND_RUN)
            .arg("--scheduled")
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_PUSHOVER_API", server.origin())
            .output()
            .unwrap();
        let second_err = String::from_utf8_lossy(&second.stderr);
        assert!(second.status.success(), "{second_err}");
        assert!(
            second_err.contains(&format!("removed run {FIRST_RUN}")),
            "expected local expiry note:\n{second_err}"
        );
        let second_msgs = server.received(2);
        let second_body = &second_msgs[1].form["message"];
        assert!(
            second_body.contains("<b>Cleanup</b> removed 1 local run"),
            "expected local cleanup count in Pushover summary:\n{second_body}"
        );
    }

    #[test]
    fn scheduled_direct_remote_summary_reports_direct_and_omits_local_free_space() {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        let server = Server::accepting();
        fx.remote_create_at(FIRST_RUN)
            .arg("--scheduled")
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .env("HOLO_BACKUP_KEEP_REMOTE", "1")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_PUSHOVER_API", server.origin())
            .assert()
            .success();
        let msgs = server.received(2);
        let body = &msgs[1].form["message"];
        assert!(body.contains("<b>Remote</b> direct"), "{body}");
        assert!(!body.contains("Free in backup_dir"), "{body}");
    }

    #[test]
    fn scheduled_restart_failure_names_app_and_keeps_journal() {
        let fx = stop_fixture();
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        let server = Server::accepting();
        fx.create_at(FIRST_RUN)
            .arg("--scheduled")
            .env("FAKE_START_FAIL", "aa")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_PUSHOVER_API", server.origin())
            .assert()
            .code(1);
        let msgs = server.received(2);
        assert_eq!(msgs[1].form["title"], "Backup failed on server1");
        let body = &msgs[1].form["message"];
        assert!(body.contains("<b>Failed</b> alpha (restart)"), "{body}");
        assert!(!body.contains("• alpha"), "{body}");
        assert!(fx.path("config/backup-stopped").is_file());
    }

    #[test]
    fn scheduled_notification_preserves_html_tags_when_secret_matches_tag_letter() {
        let fx = Fixture::new();
        fx.app("db");
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n\
                 TAG_SECRET = \"b\"\n"
            ),
        );
        let server = Server::accepting();
        fx.create_at(FIRST_RUN)
            .arg("--scheduled")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "box")
            .env("HOLO_PUSHOVER_API", server.origin())
            .assert()
            .success();
        let msgs = server.received(2);
        let title = &msgs[1].form["title"];
        let body = &msgs[1].form["message"];
        assert!(title.contains("********ox"), "{title}");
        assert!(body.contains("<b>Run</b>"), "{body}");
        assert!(body.contains("<b>Apps</b>"), "{body}");
        assert!(body.contains("• d******** "), "{body}");
    }

    #[test]
    fn scheduled_backup_with_conflicting_remote_config_reports_upload_failed() {
        let fx1 = Fixture::new();
        fx1.remote_create_at(FIRST_RUN).assert().success();
        let fx2 = Fixture::new();
        fx2.app("alpha");
        fx2.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        fx2.write(
            "rclone.conf",
            &format!(
                "[copy]\ntype = alias\nremote = {}/remote\n",
                fx1.path("").display()
            ),
        );
        let server = Server::accepting();
        let out = fx2
            .remote_create_at(FIRST_RUN)
            .arg("--scheduled")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_PUSHOVER_API", server.origin())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let msgs = server.received(2);
        assert_eq!(msgs[1].form["title"], "Backup failed on host");
        let body = &msgs[1].form["message"];
        assert!(body.contains("<b>Remote</b> upload failed"), "{body}");
        assert!(!body.contains("<b>Remote</b> uploaded"), "{body}");
    }

    fn setup_pushover_fixture() -> (Fixture, Server) {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        (fx, Server::accepting())
    }

    fn scheduled_direct_cmd(
        fx: &Fixture,
        server: &Server,
        time: &str,
        days: &str,
        data: &str,
    ) -> Command {
        let mut cmd = fx.remote_create_at(time);
        cmd.arg("--scheduled")
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_TIMEZONE", "UTC")
            .env("HOLO_BACKUP_VERIFY_DAYS", days)
            .env("HOLO_BACKUP_VERIFY_DATA", data)
            .env("HOLO_PUSHOVER_API", server.origin());
        cmd
    }

    fn read_state_file(fx: &Fixture) -> String {
        fs::read_to_string(fx.path("config/backup-state.toml")).unwrap_or_default()
    }

    #[test]
    fn scheduled_verify_rotation_jitter_manual_preserve_and_modes() {
        let (fx, server) = setup_pushover_fixture();
        let log = fx.path("verify-calls.log");
        install_restic_logger(&fx, &log);

        let state_after_first = assert_first_scheduled_direct_verify(&fx, &server, &log);
        assert_manual_runs_preserve_verify_state(&fx, &log, &state_after_first);
        assert_within_interval_skips_and_jitter_advances(&fx, &server, &log);
        assert_verify_future_and_wrap(&fx, &server, &log);
        assert_verify_all_data_modes(&server);
    }

    fn assert_first_scheduled_direct_verify(fx: &Fixture, server: &Server, log: &Path) -> String {
        assert_ok(
            &scheduled_direct_cmd(fx, server, "20261219T060400Z", "7", "rotate/20")
                .output()
                .unwrap(),
            "first scheduled direct run",
        );
        let msgs = server.received(2);
        assert_eq!(msgs[1].form["title"], "Backup finished on server1");
        assert_eq!(msgs[1].form["priority"], "0");
        assert!(
            msgs[1].form["message"].contains("<b>Verify</b> passed (slice 1/20)"),
            "{}",
            msgs[1].form["message"]
        );
        let st = read_state_file(fx);
        assert!(
            st.contains("last_date = \"2026-12-19\"")
                && st.contains("next_slice = 2")
                && st.contains("slice_total = 20"),
            "{st}"
        );
        assert!(
            fs::read_to_string(log)
                .unwrap()
                .contains(" check --retry-lock 30s --read-data-subset 1/20")
        );
        st
    }

    fn assert_within_interval_skips_and_jitter_advances(fx: &Fixture, server: &Server, log: &Path) {
        let _ = fs::remove_file(log);
        assert_ok(
            &scheduled_direct_cmd(fx, server, "20261222T060000Z", "7", "rotate/20")
                .output()
                .unwrap(),
            "within-interval scheduled run",
        );
        let skip_msgs = server.received(2);
        assert!(!skip_msgs[1].form["message"].contains("<b>Verify</b>"));
        assert!(!fs::read_to_string(log).unwrap().contains(" check "));

        // 6d 23h 56m after 2026-12-19 06:04 UTC -> 7 calendar days -> runs slice 2/20.
        let _ = fs::remove_file(log);
        assert_ok(
            &scheduled_direct_cmd(fx, server, "20261226T060000Z", "7", "rotate/20")
                .output()
                .unwrap(),
            "weekly jitter rollover",
        );
        let week_msgs = server.received(2);
        assert!(week_msgs[1].form["message"].contains("<b>Verify</b> passed (slice 2/20)"));
        assert!(
            fs::read_to_string(log)
                .unwrap()
                .contains(" check --retry-lock 30s --read-data-subset 2/20")
        );
    }

    fn toml_section(text: &str, header: &str) -> String {
        let mut lines = text.lines();
        let mut out = String::new();
        if lines.any(|line| line.trim() == header) {
            for line in lines {
                if line.trim_start().starts_with('[') {
                    break;
                }
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }

    fn assert_manual_runs_preserve_verify_state(fx: &Fixture, log: &Path, expected_state: &str) {
        let expected_remote = toml_section(expected_state, "[hosts.server1.remote_verify]");
        assert!(
            expected_remote.contains("repo_id = ")
                && expected_remote.contains("last_date = \"2026-12-19\"")
                && expected_remote.contains("next_slice = 2"),
            "{expected_state}"
        );
        let _ = fs::remove_file(log);
        assert_ok(
            &fx.remote_create_at("20261221T060000Z")
                .env("HOLO_BACKUP_KEEP_LOCAL", "0")
                .env("HOLO_HOSTNAME", "server1")
                .output()
                .unwrap(),
            "intervening manual direct run",
        );
        assert!(!fs::read_to_string(log).unwrap().contains(" check "));
        let after_manual = read_state_file(fx);
        assert_eq!(
            toml_section(&after_manual, "[hosts.server1.remote_verify]"),
            expected_remote,
            "{after_manual}"
        );

        assert_ok(
            &fx.remote()
                .env("HOLO_BACKUP_KEEP_LOCAL", "0")
                .env("HOLO_HOSTNAME", "server1")
                .args(["backup", "verify"])
                .output()
                .unwrap(),
            "manual verify",
        );
        let after_verify = read_state_file(fx);
        assert_eq!(after_verify, after_manual, "{after_verify}");
        let verify_remote = toml_section(&after_verify, "[hosts.server1.remote_verify]");
        assert!(
            verify_remote.contains("repo_id = ")
                && verify_remote.contains("last_date = \"2026-12-19\"")
                && verify_remote.contains("next_slice = 2"),
            "{after_verify}"
        );
    }

    fn assert_verify_future_and_wrap(fx: &Fixture, server: &Server, log: &Path) {
        let state_path = fx.path("config/backup-state.toml");
        let current = read_state_file(fx);
        let tol = current.replace("last_date = \"2026-12-26\"", "last_date = \"2026-12-28\"");
        fs::write(&state_path, &tol).unwrap();
        let _ = fs::remove_file(log);
        assert_ok(
            &scheduled_direct_cmd(fx, server, "20261227T060000Z", "7", "rotate/20")
                .output()
                .unwrap(),
            "1-day future tolerance",
        );
        let _ = server.received(2);
        assert!(!fs::read_to_string(log).unwrap().contains(" check "));

        let future = current
            .replace("last_date = \"2026-12-26\"", "last_date = \"2027-01-20\"")
            .replace("next_slice = 3", "next_slice = 20");
        fs::write(&state_path, &future).unwrap();
        let _ = fs::remove_file(log);
        assert_ok(
            &scheduled_direct_cmd(fx, server, "20261228T060000Z", "7", "rotate/20")
                .output()
                .unwrap(),
            "future self-heal wrap",
        );
        let wrap_msgs = server.received(2);
        assert!(wrap_msgs[1].form["message"].contains("<b>Verify</b> passed (slice 20/20)"));
        let wrapped = read_state_file(fx);
        assert!(
            wrapped.contains("last_date = \"2026-12-28\"") && wrapped.contains("next_slice = 1"),
            "{wrapped}"
        );
    }

    fn assert_verify_all_data_modes(server: &Server) {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write(
            "config/env.toml",
            &format!(
                "PUSHOVER_APP_TOKEN = \"{APP}\"\n\
                 PUSHOVER_USER_KEY = \"{USER}\"\n\
                 RESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"
            ),
        );
        let log = fx.path("mode-calls.log");
        install_restic_logger(&fx, &log);
        let mode_cases = [
            (
                "20261229T060000Z",
                "rotate/12",
                " check --retry-lock 30s --read-data-subset 1/12",
                "passed (slice 1/12)",
            ),
            (
                "20261230T060000Z",
                "off",
                " check --retry-lock 30s",
                "passed (structure only)",
            ),
            (
                "20261231T060000Z",
                "all",
                " check --retry-lock 30s --read-data",
                "passed (all data)",
            ),
            (
                "20270101T060000Z",
                "5%",
                " check --retry-lock 30s --read-data-subset 5%",
                "passed (5% data)",
            ),
            (
                "20270102T060000Z",
                "500M",
                " check --retry-lock 30s --read-data-subset 500M",
                "passed (500M data)",
            ),
        ];
        for (time, data, expected_flag, expected_msg) in mode_cases {
            let _ = fs::remove_file(&log);
            assert_ok(
                &fx.create_at(time)
                    .arg("--scheduled")
                    .env("HOLO_BACKUP_KEEP_LOCAL", "1")
                    .env("HOLO_BACKUP_NOTIFY", "pushover")
                    .env("HOLO_HOSTNAME", "server1")
                    .env("HOLO_TIMEZONE", "UTC")
                    .env("HOLO_BACKUP_VERIFY_DAYS", "1")
                    .env("HOLO_BACKUP_VERIFY_DATA", data)
                    .env("HOLO_PUSHOVER_API", server.origin())
                    .output()
                    .unwrap(),
                data,
            );
            let m = server.received(2);
            assert!(
                m[1].form["message"].contains(&format!("<b>Verify</b> {expected_msg}")),
                "{data}: {}",
                m[1].form["message"]
            );
            let calls = fs::read_to_string(&log).unwrap();
            assert!(
                calls.lines().any(|line| line.ends_with(expected_flag)),
                "{data}: {calls}"
            );
            if data == "off" {
                assert!(!calls.contains("--read-data"), "{calls}");
            }
            if data == "all" {
                assert!(!calls.contains("--read-data-subset"), "{calls}");
            }
        }
    }

    #[test]
    fn scheduled_verify_dual_repo_id_change_failure_and_signal() {
        let (fx, server) = setup_pushover_fixture();
        let run_dual = |time: &str| {
            fx.remote_create_at(time)
                .arg("--scheduled")
                .env("HOLO_BACKUP_KEEP_LOCAL", "1")
                .env("HOLO_BACKUP_NOTIFY", "pushover")
                .env("HOLO_HOSTNAME", "server1")
                .env("HOLO_TIMEZONE", "UTC")
                .env("HOLO_BACKUP_VERIFY_DAYS", "7")
                .env("HOLO_BACKUP_VERIFY_DATA", "rotate/20")
                .env("HOLO_PUSHOVER_API", server.origin())
                .output()
                .unwrap()
        };

        // 1. Both local and remote verify on first dual-repo scheduled run.
        assert_ok(&run_dual("20261201T060000Z"), "first dual scheduled run");
        let msgs = server.received(2);
        assert!(
            msgs[1].form["message"].contains("<b>Verify</b> local and remote passed (slice 1/20)"),
            "{}",
            msgs[1].form["message"]
        );

        // 2. Replace ONLY remote repo with a brand-new repo ID while local is
        //    still within its 7-day interval -> only remote verifies at slice 1/20.
        fs::remove_dir_all(fx.remote_repo("server1")).unwrap();
        assert_ok(&run_dual("20261203T060000Z"), "replaced remote repo run");
        let repl_msgs = server.received(2);
        assert!(
            repl_msgs[1].form["message"].contains("<b>Verify</b> remote passed (slice 1/20)"),
            "{}",
            repl_msgs[1].form["message"]
        );
        assert!(!repl_msgs[1].form["message"].contains("local passed"));

        // 3. Local check failure still verifies remote, exits 1, keeps local slice due.
        assert_dual_local_failure_continues_to_remote(&fx, &server);

        // 4. SIGTERM during remote check after local pass exits 130, keeps local pass.
        assert_signal_during_remote_verify_exits_130(&fx, &server);

        // 5. Invalid persisted slice numbers reset to slice 1 without wiping
        //    sibling host metadata or prune flags.
        assert_invalid_verify_slices_preserve_sibling_state(&fx, &server);
    }

    fn assert_invalid_verify_slices_preserve_sibling_state(fx: &Fixture, server: &Server) {
        let state_path = fx.path("config/backup-state.toml");
        let base = read_state_file(fx);
        let corrupted = format!(
            "remote_prune_pending = true\n\
             [hosts.sibling]\n\
             run = \"20261201T060000Z\"\n\
             stacks = true\n\
             apps = [\"beta\"]\n\
             {}",
            base.replace("next_slice = 3", "next_slice = -1")
                .replace("slice_total = 20", "slice_total = 99999")
        );
        fs::write(&state_path, corrupted).unwrap();
        assert_ok(
            &fx.remote_create_at("20261230T060000Z")
                .arg("--scheduled")
                .env("HOLO_BACKUP_KEEP_LOCAL", "1")
                .env("HOLO_BACKUP_NOTIFY", "pushover")
                .env("HOLO_HOSTNAME", "server1")
                .env("HOLO_TIMEZONE", "UTC")
                .env("HOLO_BACKUP_VERIFY_DAYS", "7")
                .env("HOLO_BACKUP_VERIFY_DATA", "rotate/20")
                .env("HOLO_PUSHOVER_API", server.origin())
                .output()
                .unwrap(),
            "corrupted verify slice recovery",
        );
        let msgs = server.received(2);
        assert!(
            msgs[1].form["message"].contains("<b>Verify</b> local and remote passed (slice 1/20)"),
            "{}",
            msgs[1].form["message"]
        );
        let after = read_state_file(fx);
        assert!(
            toml_section(&after, "[hosts.sibling]").contains("apps = [\"beta\"]"),
            "sibling host disappeared: {after}"
        );
        assert!(
            toml_section(&after, "[hosts.server1.local_verify]").contains("next_slice = 2"),
            "{after}"
        );
        assert!(
            toml_section(&after, "[hosts.server1.remote_verify]").contains("next_slice = 2"),
            "{after}"
        );

        // Non-table verify record (`local_verify = "bad"`) must also preserve
        // sibling host metadata and `remote_prune_pending = true` across prune.
        fs::write(
            &state_path,
            "remote_prune_pending = true\n\
             [hosts.sibling]\n\
             run = \"20261201T060000Z\"\n\
             stacks = true\n\
             apps = [\"beta\"]\n\
             [hosts.server1]\n\
             run = \"20261230T060000Z\"\n\
             stacks = true\n\
             apps = [\"alpha\"]\n\
             local_verify = \"bad\"\n",
        )
        .unwrap();
        assert_ok(
            &fx.holo()
                .env("HOLO_HOSTNAME", "server1")
                .args(["backup", "prune"])
                .output()
                .unwrap(),
            "local prune with non-table verify record",
        );
        let after_prune = read_state_file(fx);
        assert!(
            after_prune.contains("remote_prune_pending = true")
                && toml_section(&after_prune, "[hosts.sibling]").contains("apps = [\"beta\"]"),
            "non-table verify record erased unrelated state: {after_prune}"
        );
    }

    fn assert_dual_local_failure_continues_to_remote(fx: &Fixture, server: &Server) {
        let script = format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" check \"*)\n\
                 case \" $* \" in\n\
                   *\" rclone:\"*) ;;\n\
                   *) echo 'corrupt local pack' >&2; exit 1 ;;\n\
                 esac\n\
                 ;;\n\
             esac\n\
             exec '{}' \"$@\"\n",
            restic_bin().display()
        );
        fx.write("bin/restic", &script);
        fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

        let out = fx
            .remote_create_at("20261212T060000Z")
            .arg("--scheduled")
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_TIMEZONE", "UTC")
            .env("HOLO_BACKUP_VERIFY_DAYS", "7")
            .env("HOLO_BACKUP_VERIFY_DATA", "rotate/20")
            .env("HOLO_PUSHOVER_API", server.origin())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}");
        let msgs = server.received(2);
        assert_eq!(msgs[1].form["title"], "Backup failed on server1");
        assert_eq!(msgs[1].form["priority"], "1");
        assert!(
            msgs[1].form["message"]
                .contains("<b>Verify</b> local failed (slice 2/20); remote passed (slice 2/20)"),
            "{}",
            msgs[1].form["message"]
        );
        let st = read_state_file(fx);
        let local_sec = toml_section(&st, "[hosts.server1.local_verify]");
        let remote_sec = toml_section(&st, "[hosts.server1.remote_verify]");
        assert!(
            local_sec.contains("last_date = \"2026-12-01\"")
                && local_sec.contains("next_slice = 2"),
            "local state must stay unchanged: {st}"
        );
        assert!(
            remote_sec.contains("last_date = \"2026-12-12\"")
                && remote_sec.contains("next_slice = 3"),
            "remote state must advance: {st}"
        );
        let _ = fs::remove_file(fx.path("bin/restic"));
    }

    fn assert_signal_during_remote_verify_exits_130(fx: &Fixture, server: &Server) {
        let ready = fx.path("remote-check.ready");
        let script = format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" rclone:\"*\" check \"*)\n\
                 : > '{}'\n\
                 sleep 30\n\
                 exit 0\n\
                 ;;\n\
             esac\n\
             exec '{}' \"$@\"\n",
            ready.display(),
            restic_bin().display()
        );
        fx.write("bin/restic", &script);
        fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

        let mut child = fx
            .remote_create_at("20261220T060000Z")
            .arg("--scheduled")
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_TIMEZONE", "UTC")
            .env("HOLO_BACKUP_VERIFY_DAYS", "7")
            .env("HOLO_BACKUP_VERIFY_DATA", "rotate/20")
            .env("HOLO_PUSHOVER_API", server.origin())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        while !ready.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        if !ready.exists() {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(ready.exists(), "timed out waiting for remote check");
        kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(130), "{err}");
        assert!(
            err.contains("verification interrupted; the backup run was saved"),
            "{err}"
        );
        assert_interrupted_verify_pushover_and_state(fx, server);
        let _ = fs::remove_file(fx.path("bin/restic"));
    }

    fn assert_interrupted_verify_pushover_and_state(fx: &Fixture, server: &Server) {
        let msgs = server.received(2);
        assert_eq!(msgs[1].form["title"], "Backup interrupted on server1");
        assert_eq!(msgs[1].form["priority"], "1");
        let body = &msgs[1].form["message"];
        assert!(
            body.starts_with("the run was saved; verification was interrupted\n")
                && body.contains("<b>Verify</b> local passed (slice 2/20)")
                && !body.contains("remote failed"),
            "{body}"
        );
        let st = read_state_file(fx);
        let local_sec = toml_section(&st, "[hosts.server1.local_verify]");
        let remote_sec = toml_section(&st, "[hosts.server1.remote_verify]");
        assert!(
            local_sec.contains("last_date = \"2026-12-20\"")
                && local_sec.contains("next_slice = 3")
                && remote_sec.contains("last_date = \"2026-12-12\"")
                && remote_sec.contains("next_slice = 3"),
            "expected local pass saved and remote unchanged: {st}"
        );
    }

    #[test]
    fn scheduled_verify_old_schedule_notes_and_timezone_gating() {
        let fx = Fixture::with_systemd();
        fx.app("alpha");
        fx.schedule("daily").assert().success();

        // Pre---scheduled unit without Pushover warns when verification is enabled.
        fx.schedule("show")
            .env("FAKE_EXEC_START", "/usr/bin/holo backup create")
            .assert()
            .success()
            .stderr(predicate::str::contains("skips automatic verification"))
            .stderr(predicate::str::contains(
                "run holo backup schedule daily --at 03:00 again",
            ));

        // Pre---scheduled unit with Pushover + verification names both.
        fx.schedule("show")
            .env("FAKE_EXEC_START", "/usr/bin/holo backup create")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .assert()
            .success()
            .stderr(predicate::str::contains(
                "skips notifications and automatic verification",
            ));

        // Pre---scheduled unit with both off emits no reinstall note.
        fx.schedule("show")
            .env("FAKE_EXEC_START", "/usr/bin/holo backup create")
            .env("HOLO_BACKUP_VERIFY_DAYS", "0")
            .assert()
            .success()
            .stderr(predicate::str::contains("older holo").not());

        // Local-only host with unloadable timezone: fails upfront when enabled,
        // succeeds without verification when disabled.
        fx.create_at(FIRST_RUN)
            .arg("--scheduled")
            .env("HOLO_TIMEZONE", "Mars/Base")
            .env("HOLO_BACKUP_VERIFY_DAYS", "7")
            .assert()
            .code(1);
        assert!(!fx.local_repo().exists(), "must fail before creating repo");

        assert_ok(
            &fx.create_at(FIRST_RUN)
                .arg("--scheduled")
                .env("HOLO_TIMEZONE", "Mars/Base")
                .env("HOLO_BACKUP_VERIFY_DAYS", "0")
                .output()
                .unwrap(),
            "disabled verification with unloadable timezone",
        );
    }
}

// ---------------------------------------------------------------------------
// 9. Btrfs nodatacow restore and migration helper tests
// ---------------------------------------------------------------------------

fn btrfs_state_inodes(state: &Path, kind: &str) -> Vec<String> {
    let prefix = format!("{kind} ");
    fs::read_to_string(state)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

fn inode_tag(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::symlink_metadata(path).unwrap();
    format!("{}:{}", meta.dev(), meta.ino())
}

#[test]
fn restore_marks_declared_nocow_directories_on_btrfs_after_config_restore() {
    let fx = Fixture::new();
    fx.write("stack/plex/compose.yml", "services: {}\n");
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/Library/Databases"},
                    "volumes": [{
                        "type": "bind",
                        "source": fx.path("apps/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );
    fx.write(
        "apps/plex/config/Library/Databases/library.db",
        "sqlite-bytes",
    );
    fx.write("apps/plex/config/Preferences.xml", "<prefs/>");
    fx.create_at(FIRST_RUN).assert().success();

    fs::remove_dir_all(fx.path("apps/plex")).unwrap();
    fs::remove_dir_all(fx.path("stack")).unwrap();
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    fs::remove_file(fx.path("config/env.toml")).unwrap();

    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", fx.path("apps").display())).unwrap();

    fx.holo()
        .args(["restore", "latest"])
        .env("HOLO_HOSTNAME", "host")
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success();

    let nocow = btrfs_state_inodes(&state, "nocow");
    let db_dir = fx.path("apps/plex/config/Library/Databases");
    let db_file = db_dir.join("library.db");
    let parent_dir = fx.path("apps/plex/config/Library");
    assert!(nocow.contains(&inode_tag(&db_dir)), "db dir missing +C");
    assert!(nocow.contains(&inode_tag(&db_file)), "db file missing +C");
    assert!(
        !nocow.contains(&inode_tag(&parent_dir)),
        "parent dir must not receive +C"
    );
    assert_eq!(fs::read_to_string(&db_file).unwrap(), "sqlite-bytes");
}

#[test]
fn restore_handles_missing_and_symlink_nocow_paths_and_notes_nocow_old_leftovers() {
    let fx = Fixture::new();
    fx.write("stack/plex/compose.yml", "services: {}\n");
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/Missing\n/config/Linked"},
                    "volumes": [{
                        "type": "bind",
                        "source": fx.path("apps/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );
    fs::create_dir_all(fx.path("apps/plex/config")).unwrap();
    std::os::unix::fs::symlink("/elsewhere", fx.path("apps/plex/config/Linked")).unwrap();
    fx.create_at(FIRST_RUN).assert().success();

    fs::remove_dir_all(fx.path("apps/plex")).unwrap();
    fs::create_dir_all(fx.path("apps/.plex.nocow-old-20261201T030000Z")).unwrap();
    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", fx.path("apps").display())).unwrap();

    fx.holo()
        .args(["restore", "latest", "plex", "--dry-run"])
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success()
        .stderr(predicate::str::contains(".plex.nocow-old-20261201T030000Z"))
        .stderr(predicate::str::contains("old Copy-on-Write data"));

    fx.holo()
        .args(["restore", "latest", "plex"])
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success();

    assert!(!fx.path("apps/plex/config/Missing").exists());
    assert!(
        fs::symlink_metadata(fx.path("apps/plex/config/Linked"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn helper_nocow_scan_copy_and_swap_preserve_hardlinks_symlinks_and_private_old_root() {
    let fx = Fixture::new();
    let bind = fx.path("apps/plex/config");
    let live = bind.join("Databases");
    fs::create_dir_all(live.join("sub")).unwrap();
    let db = live.join("library.db");
    let external = fx.path("apps/plex/outside.db");
    fs::write(&db, "1234567890").unwrap();
    fs::hard_link(&db, live.join("library.hard")).unwrap();
    fs::write(&external, "outside").unwrap();
    fs::hard_link(&external, live.join("external.hard")).unwrap();
    std::os::unix::fs::symlink("library.db", live.join("current.db")).unwrap();

    let btrfs_state = fx.path("btrfs-state");
    fs::write(
        &btrfs_state,
        format!("root {}\n", fx.path("apps").display()),
    )
    .unwrap();

    let scan = fx
        .holo()
        .args(["__helper", "nocow-scan"])
        .args([&bind, &live])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .output()
        .unwrap();
    assert!(scan.status.success());
    let scan_json: serde_json::Value = serde_json::from_str(
        String::from_utf8_lossy(&scan.stderr)
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("holo-helper-result "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(scan_json["cow_files"], 3);

    let staging = bind.join(".Databases.nocow-stage-20261201T030000Z");
    let old_root = fx.path("apps/.plex.nocow-old-20261201T030000Z");
    let old_slot = old_root.join("0-Databases");
    let copy = fx
        .holo()
        .args(["__helper", "nocow-copy"])
        .args([&bind, &live, &staging])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .output()
        .unwrap();
    assert!(copy.status.success());
    let copy_json: serde_json::Value = serde_json::from_str(
        String::from_utf8_lossy(&copy.stderr)
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("holo-helper-result "))
            .unwrap(),
    )
    .unwrap();
    let fingerprint = copy_json["fingerprint"].as_str().unwrap();

    fx.holo()
        .args(["__helper", "nocow-swap"])
        .args([&bind, &live, &staging, &old_slot])
        .args(["20261201T030000Z", fingerprint])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .assert()
        .success();

    let nocow = btrfs_state_inodes(&btrfs_state, "nocow");
    assert_nocow_migrated(&nocow, &live, &external, &old_root, &old_slot, &staging);
}

fn assert_nocow_migrated(
    nocow: &[String],
    live: &Path,
    external: &Path,
    old_root: &Path,
    old_slot: &Path,
    staging: &Path,
) {
    assert!(nocow.contains(&inode_tag(live)));
    assert!(nocow.contains(&inode_tag(&live.join("library.db"))));
    assert_eq!(
        inode_tag(&live.join("library.db")),
        inode_tag(&live.join("library.hard"))
    );
    assert_ne!(inode_tag(&live.join("external.hard")), inode_tag(external));
    assert_eq!(mode(old_root), 0o700);
    assert!(old_slot.join("library.db").is_file());
    assert!(!staging.exists());
}

// ---------------------------------------------------------------------------
// 10. Round-1 review regression tests
// ---------------------------------------------------------------------------

#[test]
fn interrupted_remote_copy_is_resumed_and_protected_from_local_expiry() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN).assert().success();

    // Initialize chunker-aligned remote repo and copy ONLY the kind:app snapshot
    // (omitting kind:config) to reproduce an interrupted remote copy.
    let local_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.local_repo(), &["snapshots", "--json"])).unwrap();
    let app_id = local_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "kind:app")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let remote_repo = fx.remote_repo("host");
    fs::create_dir_all(remote_repo.parent().unwrap()).unwrap();
    let init = Command::new(restic_bin())
        .args([
            "-r",
            &remote_repo.display().to_string(),
            "init",
            "--from-repo",
            &fx.local_repo().display().to_string(),
            "--copy-chunker-params",
        ])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RESTIC_FROM_PASSWORD", RESTIC_PASS)
        .env("RESTIC_CACHE_DIR", fx.path("restic-cache"))
        .output()
        .unwrap();
    assert!(init.status.success());
    let copy = Command::new(restic_bin())
        .args([
            "-r",
            &remote_repo.display().to_string(),
            "copy",
            "--from-repo",
            &fx.local_repo().display().to_string(),
            app_id,
        ])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RESTIC_FROM_PASSWORD", RESTIC_PASS)
        .env("RESTIC_CACHE_DIR", fx.path("restic-cache"))
        .output()
        .unwrap();
    assert!(copy.status.success());

    let before: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(before["runs"][0]["place"], "local+remote(incomplete)");

    // Creating a second run with keep_local=1, keep_daily=2 must finish copying
    // FIRST_RUN before expiring it locally so FIRST_RUN survives intact on remote.
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "0")
        .env("HOLO_BACKUP_KEEP_DAILY", "2")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")))
        .stderr(predicate::str::contains(format!("✓ uploaded {SECOND_RUN}")));

    let after: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let rows: Vec<(&str, &str, &str)> = after["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap(),
                r["place"].as_str().unwrap(),
                r["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (SECOND_RUN, "local+remote", "complete"),
            (FIRST_RUN, "remote", "complete"),
        ]
    );
}

#[test]
fn exit_3_vanished_file_completes_with_warning_while_other_read_errors_fail() {
    let fx = Fixture::new();
    fx.app("alpha");
    // Establish a healthy baseline run so we also prove a failed exit-3 run
    // never displaces it under backup_keep_local=1.
    fx.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success();

    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_EXIT3_KIND-}}" != "" ]; then
    for arg in "$@"; do
        if [ "$arg" = "apps/alpha" ]; then
            "{}" "$@"
            rc=$?
            if [ "$rc" -ne 0 ]; then exit "$rc"; fi
            if [ "$FAKE_EXIT3_KIND" = "vanished" ]; then
                printf '{{"message_type":"error","error":{{"message":"open apps/alpha/tmp/gone.tmp: no such file or directory"}},"during":"archival","item":"apps/alpha/tmp/gone.tmp"}}\n' >&2
            elif [ "$FAKE_EXIT3_KIND" = "spoofed" ]; then
                printf '{{"message_type":"error","error":{{"message":"open apps/alpha/no such file or directory: permission denied"}},"during":"archival","item":"apps/alpha/no such file or directory"}}\n' >&2
            elif [ "$FAKE_EXIT3_KIND" = "mixed" ]; then
                printf '{{"message_type":"error","error":{{"message":"open apps/alpha/tmp/gone.tmp: no such file or directory"}},"during":"archival","item":"apps/alpha/tmp/gone.tmp"}}\n' >&2
                printf '{{"message_type":"error","error":{{"message":"read apps/alpha/db.sqlite: input/output error"}},"during":"archival","item":"apps/alpha/db.sqlite"}}\n' >&2
            else
                printf '{{"message_type":"error","error":{{"message":"open apps/alpha/db.sqlite: permission denied"}},"during":"archival","item":"apps/alpha/db.sqlite"}}\n' >&2
            fi
            printf '{{"message_type":"exit_error","code":3,"message":"Warning: at least one source file could not be read"}}\n' >&2
            exit 3
        fi
    done
fi
exec "{}" "$@"
"#,
            restic_bin().display(),
            restic_bin().display(),
        ),
    );

    // 1. Vanished file below app root -> completes with warning, zero raw JSON on stderr.
    let vanished = fx
        .create_at(SECOND_RUN)
        .env("FAKE_EXIT3_KIND", "vanished")
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .output()
        .unwrap();
    assert!(
        vanished.status.success(),
        "{}",
        String::from_utf8_lossy(&vanished.stderr)
    );
    let vanished_err = String::from_utf8_lossy(&vanished.stderr);
    assert!(!vanished_err.contains("\"message_type\""), "{vanished_err}");
    let show_ok = show_run_json(&fx, SECOND_RUN);
    assert_eq!(show_ok["state"], "complete");
    let alpha = archive_by_name(&show_ok, "alpha");
    assert_eq!(alpha["warnings"], 1);

    // 2. Non-vanished read error -> fails app, preserves SECOND_RUN as healthy recovery point.
    assert_exit3_failure(&fx, THIRD_RUN, "eacces", "permission denied", None);
    let ls: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let runs: Vec<(&str, &str)> = ls["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r["state"].as_str().unwrap()))
        .collect();
    assert_eq!(runs, [(THIRD_RUN, "failed: 1"), (SECOND_RUN, "complete")]);

    // 3. Filename containing "no such file or directory" with EACCES must still fail.
    assert_exit3_failure(
        &fx,
        "20261104T030000Z",
        "spoofed",
        "permission denied",
        None,
    );

    // 4. Mixed exit-3 (vanished temp file before real EIO) must blame db.sqlite, not gone.tmp.
    assert_exit3_failure(
        &fx,
        "20261105T030000Z",
        "mixed",
        "input/output error",
        Some("gone.tmp"),
    );
    let show_mixed = show_run_json(&fx, "20261105T030000Z");
    assert!(
        archive_by_name(&show_mixed, "alpha")["error"]
            .as_str()
            .unwrap()
            .contains("input/output error")
    );
}

fn assert_exit3_failure(
    fx: &Fixture,
    run: &str,
    kind: &str,
    expected: &str,
    forbidden: Option<&str>,
) {
    let out = fx
        .create_at(run)
        .env("FAKE_EXIT3_KIND", kind)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(expected), "{kind}: {stderr}");
    assert!(!stderr.contains("\"message_type\""), "{kind}: {stderr}");
    if let Some(bad) = forbidden {
        assert!(!stderr.contains(bad), "{kind}: {stderr}");
    }
}

fn show_run_json(fx: &Fixture, run: &str) -> serde_json::Value {
    let out = fx
        .holo()
        .args(["backup", "show", run, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

fn archive_by_name<'a>(show: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    show["archives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == name)
        .unwrap()
}

#[test]
fn skipped_stack_masks_secrets_show_fails_closed_and_stack_modes_persist() {
    let fx = Fixture::new();
    fx.app("alpha");
    // Stack file, subdirectory, and symlink with distinct atime/mtime +
    // unreadable file containing secrets.
    fx.write("stack/alpha/shared.cfg", "mode-check\n");
    let shared = fx.path("stack/alpha/shared.cfg");
    let sub_dir = fx.path("stack/alpha/timed_dir");
    let link_path = fx.path("stack/alpha/timed_link");
    fs::create_dir(&sub_dir).unwrap();
    std::os::unix::fs::symlink("shared.cfg", &link_path).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o660)).unwrap();
    let access_ts = rustix::fs::Timespec {
        tv_sec: 1_700_000_000,
        tv_nsec: 0,
    };
    let modify_ts = rustix::fs::Timespec {
        tv_sec: 1_710_000_000,
        tv_nsec: 0,
    };
    let stamped = rustix::fs::Timestamps {
        last_access: access_ts,
        last_modification: modify_ts,
    };
    for p in [&shared, &link_path, &sub_dir] {
        rustix::fs::utimensat(
            rustix::fs::CWD,
            p,
            &stamped,
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap();
    }

    let stack_root = fx.path("stack");
    let secret_file = fx.path(&format!(
        "stack/alpha/sample-secret-value-{RESTIC_PASS}.txt"
    ));
    fs::write(&secret_file, "secret").unwrap();
    fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o000)).unwrap();
    // Stamp the registered stack root itself AFTER all setup writes so we prove
    // planning + Compose resolution never clobber root atime/mtime before staging.
    rustix::fs::utimensat(
        rustix::fs::CWD,
        &stack_root,
        &stamped,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();

    let out = fx.create_at(FIRST_RUN).output().unwrap();
    fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let create_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !create_stderr.contains("sample-secret-value"),
        "{create_stderr}"
    );
    assert!(!create_stderr.contains(RESTIC_PASS), "{create_stderr}");

    // Restoring stack must preserve 0660 mode and both atime and mtime for
    // the stack root, regular files, directories, and symlinks.
    fs::remove_dir_all(&stack_root).unwrap();
    fx.holo()
        .args(["restore", FIRST_RUN, "--config", "--overwrite-config"])
        .assert()
        .success();
    assert_stack_metadata_preserved(&stack_root, &shared, &sub_dir, &link_path);

    // Rotate TOKEN and fail ONLY `dump ... /config/env.toml`: `backup show` must fail closed.
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"rotated\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            "#!/bin/sh\ncase \"$*\" in *\" dump \"*\" /config/env.toml\"*) echo 'simulated dump error' >&2; exit 1 ;; esac\nexec \"{}\" \"$@\"\n",
            restic_bin().display()
        ),
    );
    let show_fail = fx
        .holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .output()
        .unwrap();
    assert_eq!(show_fail.status.code(), Some(1));
    assert!(
        !String::from_utf8_lossy(&show_fail.stdout).contains("sample-secret-value"),
        "show leaked secret on failed env.toml dump"
    );
}

fn assert_stack_metadata_preserved(
    stack_root: &Path,
    shared: &Path,
    sub_dir: &Path,
    link_path: &Path,
) {
    use std::os::unix::fs::MetadataExt as _;

    let restored_meta = fs::metadata(shared).unwrap();
    assert_eq!(restored_meta.permissions().mode() & 0o777, 0o660);
    for (label, p) in [
        ("root", stack_root),
        ("file", shared),
        ("dir", sub_dir),
        ("symlink", link_path),
    ] {
        let meta = fs::symlink_metadata(p).unwrap();
        assert_eq!(meta.atime(), 1_700_000_000, "{label} atime");
        assert_eq!(meta.mtime(), 1_710_000_000, "{label} mtime");
    }
}

#[test]
fn failed_config_cleans_readonly_staging_verbose_prints_all_lines_and_rm_marks_prune_pending() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN).assert().success();

    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_FAIL_RM_PHASE2-}}" = 1 ]; then
    case "$*" in *" forget "*" --prune "*) echo 'simulated phase2 forget error' >&2; exit 1 ;; esac
fi
if [ "${{FAKE_FAIL_CONFIG_BACKUP-}}" = 1 ]; then
    case "$*" in *" backup . "*) printf 'first diagnostic line\nsecond diagnostic line\n' >&2; exit 1 ;; esac
fi
exec "{}" "$@"
"#,
            restic_bin().display()
        ),
    );

    // Failed config backup with 0500 stack dir must clean staging AND `-v` must print both lines.
    let ro_dir = fx.path("stack/ro_only");
    fs::create_dir_all(&ro_dir).unwrap();
    fs::write(ro_dir.join("file.txt"), "x").unwrap();
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let runtime_dir = fx.path("runtime");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let verbose_fail = fx
        .create_at(SECOND_RUN)
        .arg("-v")
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("FAKE_FAIL_CONFIG_BACKUP", "1")
        .output()
        .unwrap();
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(verbose_fail.status.code(), Some(1));
    let v_err = String::from_utf8_lossy(&verbose_fail.stderr);
    assert!(v_err.contains("first diagnostic line"), "{v_err}");
    assert!(v_err.contains("second diagnostic line"), "{v_err}");
    let leftovers: Vec<_> = fs::read_dir(&runtime_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(leftovers.is_empty(), "leftover staging dirs: {leftovers:?}");

    // Phase-2 failure during `backup rm` must leave `local_prune_pending = true`.
    fx.write("config/backup-state.toml", "local_prune_pending = false\n");
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .env("FAKE_FAIL_RM_PHASE2", "1")
        .assert()
        .code(1);
    let state_text = fs::read_to_string(fx.path("config/backup-state.toml")).unwrap();
    assert!(
        state_text.contains("local_prune_pending = true"),
        "{state_text}"
    );
}

#[test]
fn rejects_v1_repo_enforces_private_dir_strips_conflicting_env_and_handles_newline_ancestors() {
    let fx = Fixture::new();
    fx.app("alpha");

    // Conflicting RESTIC_* env var must not break dry-run `restic version` probe.
    fx.holo()
        .args(["backup", "create", "--dry-run"])
        .env("RESTIC_PACK_SIZE", "invalid")
        .assert()
        .success();

    // Existing Restic v1 repo with loose 0755 mode is tightened to 0700 and refused.
    let v1_repo = fx.local_repo();
    fs::create_dir_all(&v1_repo).unwrap();
    fs::set_permissions(&v1_repo, fs::Permissions::from_mode(0o755)).unwrap();
    let init = Command::new(restic_bin())
        .args([
            "-r",
            &v1_repo.display().to_string(),
            "init",
            "--repository-version",
            "1",
        ])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RESTIC_CACHE_DIR", fx.path("restic-cache"))
        .output()
        .unwrap();
    assert!(init.status.success());
    fx.create_at(FIRST_RUN)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("repository version 2"));
    assert_eq!(mode(&v1_repo), 0o700);
    fs::remove_dir_all(&v1_repo).unwrap();

    // Excluded file inside newline ancestors, empty excluded dir sibling, and
    // multi-newline ancestors all work cleanly with real Restic.
    fs::create_dir(fx.path("apps/alpha/dir\nparent")).unwrap();
    fx.write("apps/alpha/dir\nparent/drop.tmp", "drop");
    fx.write("apps/alpha/dir\nparent/keep.txt", "keep");
    fs::create_dir(fx.path("apps/alpha/dirXparent")).unwrap();
    fx.write("apps/alpha/dirXparent/keep.txt", "sibling");
    fx.write("apps/alpha/a\nb", "drop-file");
    fs::create_dir(fx.path("apps/alpha/aXb")).unwrap();
    fx.write("apps/alpha/aXb/child", "drop-child");
    fs::create_dir(fx.path("apps/alpha/a\nb\nc")).unwrap();
    fx.write("apps/alpha/a\nb\nc/omit.tmp", "drop-multi");
    fs::create_dir(fx.path("apps/alpha/a\nbXc")).unwrap();
    fx.write("apps/alpha/a\nbXc/keep.txt", "keep-multi");
    fx.write(
        "stack/alpha/backup.toml",
        "exclude = [\"*.tmp\", \"a*b\"]\n",
    );
    fx.create_at(FIRST_RUN)
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("RESTIC_PACK_SIZE", "invalid")
        .assert()
        .success();
    let show = show_run_json(&fx, FIRST_RUN);
    let snap_id = archive_by_name(&show, "alpha")["snapshot_id"]
        .as_str()
        .unwrap();
    let ls_paths: std::collections::BTreeSet<String> = fx
        .restic_raw(&fx.local_repo(), &["ls", "--json", snap_id])
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|val| val["message_type"] == "node")
        .filter_map(|val| val["path"].as_str().map(str::to_owned))
        .collect();
    for expected in [
        "/apps/alpha/dir\nparent/keep.txt",
        "/apps/alpha/dirXparent/keep.txt",
        "/apps/alpha/aXb",
        "/apps/alpha/a\nb\nc",
        "/apps/alpha/a\nbXc/keep.txt",
    ] {
        assert!(
            ls_paths.contains(expected),
            "missing {expected:?} in {ls_paths:?}"
        );
    }
    for forbidden in [
        "/apps/alpha/dir\nparent/drop.tmp",
        "/apps/alpha/a\nb",
        "/apps/alpha/aXb/child",
        "/apps/alpha/a\nb\nc/omit.tmp",
    ] {
        assert!(
            !ls_paths.contains(forbidden),
            "unexpected {forbidden:?} in {ls_paths:?}"
        );
    }
}

#[test]
fn failed_btrfs_snapshot_delete_still_publishes_run_and_bridge_error_masks_secrets() {
    let fx = Fixture::new();
    fx.app("alpha");

    // Failed btrfs snapshot delete warns and exits 1, but publishes the complete run.
    fx.create_at(FIRST_RUN)
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DELETE_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("could not remove btrfs snapshot"));
    let ls: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(ls["runs"].as_array().unwrap().len(), 1);
    assert_eq!(ls["runs"][0]["name"], FIRST_RUN);
    assert_eq!(ls["runs"][0]["state"], "complete");

    // Bridge rclone failure surfaces masked cause even with -v and hides internal markers.
    common::write_executable(
        &fx.path("bin/rclone"),
        format!(
            r#"#!/bin/sh
if [ "$1" = serve ] && [ "$2" = restic ]; then
    echo '2026/12/24 00:00:00 ERROR : remote auth rejected sample-secret-value' >&2
    exit 1
fi
exec "{}" "$@"
"#,
            rclone_bin().display()
        ),
    );
    let bridge_fail = fx
        .remote_create_at(SECOND_RUN)
        .arg("-v")
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .output()
        .unwrap();
    assert_eq!(bridge_fail.status.code(), Some(1));
    let err = String::from_utf8_lossy(&bridge_fail.stderr);
    assert!(err.contains("remote auth rejected ********"), "{err}");
    assert!(!err.contains("sample-secret-value"), "{err}");
    assert!(!err.contains("holo-helper-walk-warnings"), "{err}");
}

#[test]
fn failed_exclusion_cleanup_aborts_unpublishes_and_never_uploads_excluded_data() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_LOCK_REWRITE_FORGET-}}" = 1 ]; then
    case "$*" in
        *" rewrite "*|*" forget "*) echo 'simulated lock error' >&2; exit 11 ;;
    esac
fi
exec "{}" "$@"
"#,
            restic_bin().display()
        ),
    );
    fx.create_at(FIRST_RUN)
        .arg("--live")
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:secret-excluded")
        .env("FAKE_LOCK_REWRITE_FORGET", "1")
        .assert()
        .code(1);

    // Run must NOT be published when the tainted snapshot could not be forgotten.
    let ls: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(ls["runs"][0]["state"], "incomplete");

    // Subsequent upload must NEVER copy the tainted snapshot containing `omit.tmp`.
    fx.remote().args(["backup", "upload"]).assert().success();
    let remote_snaps = fx.restic_raw(&fx.remote_repo("host"), &["snapshots", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&remote_snaps).unwrap();
    assert!(
        parsed.as_array().is_none_or(Vec::is_empty),
        "tainted snapshot was uploaded to remote: {remote_snaps}"
    );
}

#[test]
fn dry_run_and_rclone_probe_mask_stored_and_env_only_secrets() {
    let fx = Fixture::new();
    fx.app("alpha");
    assert_dry_run_masks_env_password(&fx);
    assert_stale_snapshot_and_repo_errors_mask_secrets(&fx);
    assert_rclone_probe_and_raced_fifo_mask_stored_secrets(&fx);
}

fn assert_dry_run_masks_env_password(fx: &Fixture) {
    // Dry-run masks env-only RESTIC_PASSWORD across --exclude, data_dir paths,
    // unregistered-folder diagnostics, secret-named symlinked apps, and missing-data warnings.
    let env_only_pw = "env-only-restic-secret-99";
    let secret_data = fx.path(&format!("apps-{env_only_pw}"));
    let secret_app = format!("linked-{env_only_pw}");
    fs::create_dir_all(secret_data.join("alpha")).unwrap();
    fs::write(secret_data.join("alpha/data.txt"), "ok").unwrap();
    fs::create_dir_all(secret_data.join(format!("unregistered-{env_only_pw}"))).unwrap();
    fx.write(
        &format!("stack/{secret_app}/compose.yml"),
        &format!("services:\n  {secret_app}:\n    image: alpine:3\n"),
    );
    std::os::unix::fs::symlink(secret_data.join("alpha"), secret_data.join(&secret_app)).unwrap();
    fx.write("config/env.toml", "TOKEN = \"sample-secret-value\"\n");
    let dry = fx
        .holo()
        .args(["backup", "create", "--dry-run", "--exclude", env_only_pw])
        .env("HOLO_DATA_DIR", &secret_data)
        .env("RESTIC_PASSWORD", env_only_pw)
        .output()
        .unwrap();
    assert_eq!(dry.status.code(), Some(1));
    let dry_err = String::from_utf8_lossy(&dry.stderr);
    assert!(dry_err.contains("with no registered service"), "{dry_err}");
    assert!(dry_err.contains("is a link"), "{dry_err}");
    assert!(!dry_err.contains(env_only_pw), "{dry_err}");
    assert!(dry_err.contains("********"), "{dry_err}");

    // Missing-data dry-run safeguard warning also masks env-only RESTIC_PASSWORD.
    fs::remove_dir_all(fx.path(&format!("stack/{secret_app}"))).unwrap();
    fs::remove_file(secret_data.join(&secret_app)).unwrap();
    assert_missing_data_dry_run_masks_env_password(fx, &secret_data, env_only_pw);
}

fn assert_stale_snapshot_and_repo_errors_mask_secrets(fx: &Fixture) {
    let env_only_pw = "env-only-restic-secret-99";
    let snap_data = fx.path(&format!("snap-sample-secret-value-{env_only_pw}"));
    fs::create_dir_all(snap_data.join("alpha")).unwrap();
    fs::create_dir_all(snap_data.join(format!(".holo-snapshot-{FIRST_RUN}"))).unwrap();
    let stale_dry = fx
        .holo()
        .args(["backup", "create", "--dry-run"])
        .env("HOLO_DATA_DIR", &snap_data)
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("RESTIC_PASSWORD", env_only_pw)
        .output()
        .unwrap();
    let stale_err = String::from_utf8_lossy(&stale_dry.stderr);
    assert!(stale_err.contains("stale snapshot"), "{stale_err}");
    assert!(!stale_err.contains("sample-secret-value"), "{stale_err}");
    assert!(!stale_err.contains(env_only_pw), "{stale_err}");

    assert_repo_path_errors_mask_secrets(fx, env_only_pw);
}

fn assert_repo_path_errors_mask_secrets(fx: &Fixture, env_only_pw: &str) {
    let file_backup_dir = fx.path(&format!("file-backup-sample-secret-value-{env_only_pw}"));
    fs::write(&file_backup_dir, "not a directory").unwrap();
    let file_err_out = fx
        .holo()
        .args(["backup", "create", "--dry-run"])
        .env("HOLO_BACKUP_DIR", &file_backup_dir)
        .env("RESTIC_PASSWORD", env_only_pw)
        .output()
        .unwrap();
    assert_eq!(file_err_out.status.code(), Some(1));
    let file_err = String::from_utf8_lossy(&file_err_out.stderr);
    assert!(!file_err.contains("sample-secret-value"), "{file_err}");
    assert!(!file_err.contains(env_only_pw), "{file_err}");

    let bad_backup = fx.path(&format!("nonrepo-sample-secret-value-{env_only_pw}"));
    fs::create_dir_all(bad_backup.join("repo")).unwrap();
    fs::write(bad_backup.join("repo/stray.txt"), "x").unwrap();
    for sub in ["verify", "prune"] {
        let out = fx
            .holo()
            .args(["backup", sub])
            .env("HOLO_BACKUP_DIR", &bad_backup)
            .env("RESTIC_PASSWORD", env_only_pw)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{sub}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("sample-secret-value"), "{sub}: {err}");
        assert!(!err.contains(env_only_pw), "{sub}: {err}");
    }
}

fn assert_missing_data_dry_run_masks_env_password(
    fx: &Fixture,
    secret_data: &Path,
    env_only_pw: &str,
) {
    let seed = fx
        .create_at(FIRST_RUN)
        .env("HOLO_DATA_DIR", secret_data)
        .env("RESTIC_PASSWORD", env_only_pw)
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    fs::remove_dir_all(secret_data.join("alpha")).unwrap();
    let missing_dry = fx
        .holo()
        .args(["backup", "create", "--dry-run"])
        .env("HOLO_DATA_DIR", secret_data)
        .env("RESTIC_PASSWORD", env_only_pw)
        .output()
        .unwrap();
    assert!(missing_dry.status.success());
    let missing_err = String::from_utf8_lossy(&missing_dry.stderr);
    assert!(missing_err.contains("the run would fail:"), "{missing_err}");
    assert!(!missing_err.contains(env_only_pw), "{missing_err}");
    fs::remove_dir_all(fx.local_repo()).unwrap();
}

fn assert_rclone_probe_and_raced_fifo_mask_stored_secrets(fx: &Fixture) {
    // Verbose upload masks stored secrets echoed in rclone config probe stderr.
    let upload_probe = fx
        .remote()
        .args(["backup", "upload", "-v"])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RCLONE_CONFIG", fx.path("missing-sample-secret-value.conf"))
        .output()
        .unwrap();
    let probe_err = String::from_utf8_lossy(&upload_probe.stderr);
    assert!(!probe_err.contains("sample-secret-value"), "{probe_err}");

    // Raced FIFO with a stored secret in its filename masks the secret in host warnings.
    let raced_fifo = fx
        .create_at(FIRST_RUN)
        .arg("--live")
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("HOLO_TEST_RACE_FILE", "fifo:sample-secret-value.fifo")
        .output()
        .unwrap();
    assert!(
        raced_fifo.status.success(),
        "{}",
        String::from_utf8_lossy(&raced_fifo.stderr)
    );
    let fifo_err = String::from_utf8_lossy(&raced_fifo.stderr);
    assert!(fifo_err.contains("skip special file"), "{fifo_err}");
    assert!(fifo_err.contains("********.fifo"), "{fifo_err}");
    assert!(!fifo_err.contains("sample-secret-value"), "{fifo_err}");
}

#[test]
fn verify_prune_reject_v1_tighten_mode_mark_pending_and_clean_failed_config_restore() {
    let fx = Fixture::new();
    fx.app("alpha");

    // 1. `verify` and `prune` reject existing format-v1 repo and tighten 0775 -> 0700.
    let v1_repo = fx.local_repo();
    fs::create_dir_all(&v1_repo).unwrap();
    let init = Command::new(restic_bin())
        .args([
            "-r",
            &v1_repo.display().to_string(),
            "init",
            "--repository-version",
            "1",
        ])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RESTIC_CACHE_DIR", fx.path("restic-cache"))
        .output()
        .unwrap();
    assert!(init.status.success());
    for sub in ["verify", "prune"] {
        fs::set_permissions(&v1_repo, fs::Permissions::from_mode(0o775)).unwrap();
        fx.holo()
            .args(["backup", sub])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("repository version 2"));
        assert_eq!(mode(&v1_repo), 0o700, "{sub}");
    }
    fs::remove_dir_all(&v1_repo).unwrap();

    // 2. Manual non-dry-run prune sets `local_prune_pending = true` write-ahead.
    let ro_dir = fx.path("stack/ro_restore");
    fs::create_dir_all(&ro_dir).unwrap();
    fs::write(ro_dir.join("inside.txt"), "keep").unwrap();
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
    fx.create_at(FIRST_RUN).assert().success();
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();

    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_FAIL_PRUNE-}}" = 1 ]; then
    case "$*" in *" prune "*) echo 'simulated prune error' >&2; exit 1 ;; esac
fi
if [ "${{FAKE_FAIL_CONFIG_RESTORE-}}" = 1 ]; then
    case "$*" in *" restore "*)
        "{}" "$@"
        echo 'simulated partial restore failure' >&2
        exit 1
        ;;
    esac
fi
exec "{}" "$@"
"#,
            restic_bin().display(),
            restic_bin().display()
        ),
    );
    fx.write("config/backup-state.toml", "local_prune_pending = false\n");
    fx.holo()
        .args(["backup", "prune"])
        .env("FAKE_FAIL_PRUNE", "1")
        .assert()
        .code(1);
    assert!(
        fs::read_to_string(fx.path("config/backup-state.toml"))
            .unwrap()
            .contains("local_prune_pending = true")
    );

    // 3. Failed config restore with 0500 stack dir leaves no plaintext env.toml behind.
    let runtime_dir = fx.path("restore-runtime");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fx.holo()
        .args(["restore", FIRST_RUN, "--config", "--overwrite-config"])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("FAKE_FAIL_CONFIG_RESTORE", "1")
        .assert()
        .code(1);
    let leftovers: Vec<_> = fs::read_dir(&runtime_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(
        leftovers.is_empty(),
        "leftover config restore dirs: {leftovers:?}"
    );
}

#[test]
fn raced_non_utf8_exclude_fails_closed_and_never_uploads_excluded_file() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let cases: [(&str, &[u8]); 4] = [
        ("*.tmp", b"omit\xff.tmp:excluded-bytes"),
        ("omit?.tmp", b"omit\xff.tmp:excluded-bytes"),
        ("omit[!a].tmp", b"omit\xff.tmp:excluded-bytes"),
        ("omit????.tmp", b"omit\xef\xbf\xbd\xff.tmp:excluded-bytes"),
    ];
    for (pattern, race_spec) in cases {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write(
            "stack/alpha/backup.toml",
            &format!("exclude = [\"{pattern}\"]\n"),
        );
        let out = fx
            .remote_create_at(FIRST_RUN)
            .arg("--live")
            .env("HOLO_TEST_RACE_FILE", OsStr::from_bytes(race_spec))
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "pattern {pattern} should fail closed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let show = show_run_json(&fx, FIRST_RUN);
        assert_eq!(show["state"], "failed: 1", "pattern {pattern}");
        assert!(
            archive_by_name(&show, "alpha")["snapshot_id"].is_null(),
            "pattern {pattern}"
        );

        for repo in [fx.local_repo(), fx.remote_repo("host")] {
            let snaps: serde_json::Value =
                serde_json::from_str(&fx.restic_raw(&repo, &["snapshots", "--json"])).unwrap();
            let has_app = snaps.as_array().is_some_and(|arr| {
                arr.iter().any(|s| {
                    s["tags"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t == "kind:app")
                })
            });
            assert!(
                !has_app,
                "excluded non-UTF-8 snapshot for pattern {pattern} survived in {repo:?}"
            );
        }
    }
}

#[test]
fn literal_fffd_and_negated_non_utf8_files_survive_mutable_backups() {
    assert_literal_fffd_survives_single_byte_excludes();
    assert_negated_non_utf8_file_survives_live_mode();
}

fn assert_literal_fffd_survives_single_byte_excludes() {
    // Valid UTF-8 literal U+FFFD file and dir (3 bytes) must NEVER be dropped
    // by 1-byte patterns (`omit?.tmp`, `omit[!a].tmp`, `dir?/`) in stopped or live mode.
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/alpha/backup.toml",
        "exclude = [\"omit?.tmp\", \"omit[!a].tmp\", \"dir?/\"]\n",
    );
    let fffd_file = fx.path("apps/alpha/omit\u{FFFD}.tmp");
    let fffd_dir_file = fx.path("apps/alpha/dir\u{FFFD}/keep.txt");
    fs::write(&fffd_file, "legit-utf8-fffd").unwrap();
    fs::create_dir_all(fffd_dir_file.parent().unwrap()).unwrap();
    fs::write(&fffd_dir_file, "legit-dir-file").unwrap();

    for (run_time, live) in [(FIRST_RUN, false), (SECOND_RUN, true)] {
        let mut cmd = fx.create_at(run_time);
        if live {
            cmd.arg("--live");
        }
        cmd.assert().success();
        let show = show_run_json(&fx, run_time);
        let snap_id = archive_by_name(&show, "alpha")["snapshot_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ls_out = fx.restic_raw(&fx.local_repo(), &["ls", &snap_id]);
        assert!(
            ls_out.contains("/apps/alpha/omit\u{FFFD}.tmp"),
            "literal U+FFFD file dropped in live={live}: {ls_out}"
        );
        assert!(
            ls_out.contains("/apps/alpha/dir\u{FFFD}/keep.txt"),
            "literal U+FFFD dir contents dropped in live={live}: {ls_out}"
        );
    }
}

fn assert_negated_non_utf8_file_survives_live_mode() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    // Non-UTF-8 file kept by a negated rule (`*` + `!/keep?.txt`) survives live mode.
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.write(
        "stack/alpha/backup.toml",
        "exclude = [\"*\", \"!/keep?.txt\"]\n",
    );
    let kept_raw = fx2
        .path("apps/alpha")
        .join(OsStr::from_bytes(b"keep\xff.txt"));
    fs::write(&kept_raw, "kept-non-utf8").unwrap();
    fx2.create_at(FIRST_RUN).arg("--live").assert().success();
    let show2 = show_run_json(&fx2, FIRST_RUN);
    let snap2 = archive_by_name(&show2, "alpha")["snapshot_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let raw_ls = Command::new(restic_bin())
        .args(["-r", &fx2.local_repo().display().to_string(), "ls", &snap2])
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .env("RESTIC_CACHE_DIR", fx2.path("restic-cache"))
        .output()
        .unwrap();
    assert!(raw_ls.status.success());
    assert!(
        raw_ls
            .stdout
            .windows(b"keep\xff.txt".len())
            .any(|w| w == b"keep\xff.txt"),
        "kept non-UTF-8 file missing from live snapshot"
    );
}

#[test]
fn exit_3_locked_cleanup_keeps_cause_and_orphan_app_upload_is_idempotent() {
    let fx = Fixture::new();
    fx.app("alpha");

    // 1. Exit-3 EIO followed by locked `forget` aborts without publishing AND keeps db.sqlite EIO in stderr.
    common::write_executable(
        &fx.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_EXIT3_AND_LOCK-}}" = 1 ]; then
    case "$*" in
        *" forget "*) echo 'simulated lock on forget' >&2; exit 11 ;;
    esac
    for arg in "$@"; do
        if [ "$arg" = "apps/alpha" ]; then
            "{}" "$@"
            printf '{{"message_type":"error","error":{{"message":"read apps/alpha/db.sqlite: input/output error"}},"during":"archival","item":"apps/alpha/db.sqlite"}}\n' >&2
            printf '{{"message_type":"exit_error","code":3,"message":"Warning: at least one source file could not be read"}}\n' >&2
            exit 3
        fi
    done
fi
exec "{}" "$@"
"#,
            restic_bin().display(),
            restic_bin().display()
        ),
    );
    let fail = fx
        .create_at(FIRST_RUN)
        .env("FAKE_EXIT3_AND_LOCK", "1")
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    let fail_err = String::from_utf8_lossy(&fail.stderr);
    assert!(fail_err.contains("db.sqlite"), "{fail_err}");
    assert!(fail_err.contains("input/output error"), "{fail_err}");
    assert!(fail_err.contains("simulated lock on forget"), "{fail_err}");

    // 2. Even if an orphaned kind:app snapshot sits beside a published `complete_apps:0`
    // config snapshot, upload uploads the run ONCE and the second upload reports nothing pending.
    let fx2 = Fixture::new();
    fx2.app("alpha");
    common::write_executable(
        &fx2.path("bin/restic"),
        format!(
            r#"#!/bin/sh
if [ "${{FAKE_FAIL_APP-}}" = 1 ]; then
    for arg in "$@"; do
        if [ "$arg" = "apps/alpha" ]; then echo 'app failed' >&2; exit 1; fi
    done
fi
exec "{}" "$@"
"#,
            restic_bin().display()
        ),
    );
    fx2.create_at(FIRST_RUN)
        .env("FAKE_FAIL_APP", "1")
        .assert()
        .code(1);
    // Inject an orphan kind:app snapshot for FIRST_RUN directly into the local repo.
    fx2.restic_raw(
        &fx2.local_repo(),
        &[
            "backup",
            &fx2.path("apps/alpha").display().to_string(),
            "--host",
            "host",
            "--tag",
            "holo",
            "--tag",
            &format!("run:{FIRST_RUN}"),
            "--tag",
            "kind:app",
            "--tag",
            "app:alpha",
            "--tag",
            "stack:media",
            "--tag",
            "mode:stopped",
        ],
    );
    fx2.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")));
    // Second upload must agree that FIRST_RUN is already synced and upload nothing.
    fx2.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
    let all: serde_json::Value = serde_json::from_slice(
        &fx2.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(all["runs"][0]["place"], "local+remote");
}

#[test]
fn missing_local_app_does_not_abort_ls_or_sync_and_complete_orphan_uses_manifest() {
    assert_missing_local_app_keeps_ls_and_sync_working();
    assert_missing_local_app_with_complete_remote_reports_local_plus_remote();
    assert_complete_run_with_extra_orphan_uses_manifest_fallback();
}

fn assert_missing_local_app_with_complete_remote_reports_local_plus_remote() {
    // Upload a complete 2-app run to remote, then forget ONLY the local `beta`
    // snapshot: `ls --all` must report `place = "local+remote"` (not
    // `local+remote(incomplete)`), matching `ls --remote` and `backup upload`.
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.remote_create_at(FIRST_RUN).assert().success();
    let local_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.local_repo(), &["snapshots", "--json"])).unwrap();
    let beta_id = local_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "app:beta")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(&fx.local_repo(), &["forget", &beta_id]);

    let ls_all = fx
        .remote()
        .args(["backup", "ls", "--all", "--json"])
        .output()
        .unwrap();
    assert!(
        ls_all.status.success(),
        "{}",
        String::from_utf8_lossy(&ls_all.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&ls_all.stdout).unwrap();
    assert_eq!(parsed["runs"][0]["name"], FIRST_RUN);
    assert_eq!(parsed["runs"][0]["state"], "incomplete");
    assert_eq!(parsed["runs"][0]["place"], "local+remote");
    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
}

fn assert_missing_local_app_keeps_ls_and_sync_working() {
    // Damaged local run (missing one of two app snapshots) must keep `ls --all`,
    // subsequent `backup create` sync/retention, and `backup upload` working.
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.create_at(FIRST_RUN).assert().success();
    let local_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.local_repo(), &["snapshots", "--json"])).unwrap();
    let beta_id = local_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "app:beta")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(&fx.local_repo(), &["forget", &beta_id]);

    let ls_all_empty = fx
        .remote()
        .args(["backup", "ls", "--all", "--json"])
        .output()
        .unwrap();
    assert!(
        ls_all_empty.status.success(),
        "{}",
        String::from_utf8_lossy(&ls_all_empty.stderr)
    );
    let parsed_empty: serde_json::Value = serde_json::from_slice(&ls_all_empty.stdout).unwrap();
    assert_eq!(parsed_empty["runs"][0]["name"], FIRST_RUN);
    assert_eq!(parsed_empty["runs"][0]["state"], "incomplete");
    assert_eq!(parsed_empty["runs"][0]["place"], "local");

    fx.remote_create_at(SECOND_RUN).assert().success();
    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
    let ls_after: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(ls_after["runs"][0]["name"], SECOND_RUN);
    assert_eq!(ls_after["runs"][0]["place"], "local+remote");
}

fn assert_complete_run_with_extra_orphan_uses_manifest_fallback() {
    // Extra local orphan app snapshot beside a published `complete_apps:1` run
    // exercises the manifest.toml fallback in `classify_upload_accurate`.
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN).assert().success();
    fx2.restic_raw(
        &fx2.local_repo(),
        &[
            "backup",
            &fx2.path("apps/alpha").display().to_string(),
            "--host",
            "host",
            "--tag",
            "holo",
            "--tag",
            &format!("run:{FIRST_RUN}"),
            "--tag",
            "kind:app",
            "--tag",
            "app:beta",
            "--tag",
            "stack:media",
            "--tag",
            "mode:stopped",
        ],
    );
    fx2.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")));
    fx2.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
    let all2: serde_json::Value = serde_json::from_slice(
        &fx2.remote()
            .args(["backup", "ls", "--all", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(all2["runs"][0]["place"], "local+remote");
    let remote_snaps: serde_json::Value =
        serde_json::from_str(&fx2.restic_raw(&fx2.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    let has_orphan_beta = remote_snaps.as_array().unwrap().iter().any(|s| {
        s["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "app:beta")
    });
    assert!(!has_orphan_beta, "orphan beta snapshot was uploaded");
}

#[test]
fn container_logs_rotated_show_and_restore_mask_all_secrets() {
    assert_secret_named_container_and_override_masked_in_backup();
    assert_rotated_secrets_masked_in_show_and_restore();
    assert_overlapping_rotated_secret_and_failed_upload_mask_secrets();
    assert_config_load_masks_secret_bearing_dir_and_env_warning();
}

fn assert_secret_named_container_and_override_masked_in_backup() {
    let fx = Fixture::new();
    fx.app("alpha");
    let stored = "stored-container-secret";
    let override_val = "override-container-secret";
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"{stored}\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    let inspect_json = serde_json::json!([
        [
            "aa1122334455",
            format!("/ctr-{stored}"),
            [{"Type": "bind", "Source": fx.path("apps/alpha"), "RW": true}],
            "bridge",
            null,
            false,
            false
        ],
        [
            "bb1122334455",
            format!("/broad-{override_val}"),
            [{"Type": "bind", "Source": fx.path("apps"), "RW": true}],
            "bridge",
            null,
            false,
            false
        ]
    ]);
    let mut inspect_lines = String::new();
    for row in inspect_json.as_array().unwrap() {
        let line: Vec<String> = row
            .as_array()
            .unwrap()
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect();
        inspect_lines.push_str(&line.join(" "));
        inspect_lines.push('\n');
    }
    fx.write("running", "aa1122334455\nbb1122334455\n");
    fx.write("inspected", &inspect_lines);

    for args in [
        vec!["backup", "create", "--dry-run"],
        vec!["backup", "create"],
    ] {
        let out = fx
            .holo()
            .args(&args)
            .env("HOLO_TEST_NOW", FIRST_RUN)
            .env("TOKEN", override_val)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains(stored), "{args:?}: {stderr}");
        assert!(!stderr.contains(override_val), "{args:?}: {stderr}");
        assert!(stderr.contains("********"), "{args:?}: {stderr}");
    }
}

fn assert_rotated_secrets_masked_in_show_and_restore() {
    let fx = Fixture::new();
    let old_tok = "old-rotated-tok-777";
    let secret_data = fx.path(&format!("data-{old_tok}"));
    let secret_app = format!("linked-{old_tok}");
    fs::create_dir_all(secret_data.join("alpha")).unwrap();
    fs::write(secret_data.join("alpha/file.txt"), "hello").unwrap();
    fx.write(
        "stack/alpha/compose.yml",
        "services:\n  alpha:\n    image: alpine:3\n",
    );
    fx.write(
        &format!("stack/{secret_app}/compose.yml"),
        &format!("services:\n  {secret_app}:\n    image: alpine:3\n"),
    );
    std::os::unix::fs::symlink(secret_data.join("alpha"), secret_data.join(&secret_app)).unwrap();
    fx.write(
        "config/config.toml",
        &format!(
            "hostname = \"host\"\n\
             data_dir = \"{}\"\n\
             backup_dir = \"{}\"\n\
             [stacks]\n\
             media = \"{}\"\n",
            secret_data.display(),
            fx.path("backups").display(),
            fx.path("stack").display(),
        ),
    );
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"{old_tok}\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    let seed = fx
        .holo()
        .args(["backup", "create"])
        .env("HOLO_TEST_NOW", FIRST_RUN)
        .output()
        .unwrap();
    assert_eq!(seed.status.code(), Some(1));

    // Rotate TOKEN; archived secret must stay masked across show, restore dry-run, and restore apply.
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"new-rotated-tok\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    assert_rotated_secret_not_in_cmd(&fx, &["backup", "show", FIRST_RUN, "--json"], old_tok, 0);
    assert_rotated_secret_not_in_cmd(&fx, &["backup", "show", FIRST_RUN], old_tok, 0);
    assert_rotated_secret_not_in_cmd(
        &fx,
        &["restore", FIRST_RUN, "--dry-run", "--overwrite-config"],
        old_tok,
        1,
    );
    assert_rotated_secret_not_in_cmd(
        &fx,
        &["restore", FIRST_RUN, "--apps", "--dry-run"],
        old_tok,
        1,
    );
    assert_rotated_secret_not_in_cmd(
        &fx,
        &["restore", FIRST_RUN, "--config", "--overwrite-config"],
        old_tok,
        0,
    );
}

fn assert_overlapping_rotated_secret_and_failed_upload_mask_secrets() {
    let fx = Fixture::new();
    let old_tok = "rotated-private-777";
    let new_tok = "rotated";
    let app_name = format!("svc-{old_tok}");
    fx.app(&app_name);
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"{old_tok}\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    fx.create_at(FIRST_RUN).assert().success();

    // Rotate TOKEN to a strict prefix of the archived secret.
    fx.write(
        "config/env.toml",
        &format!("TOKEN = \"{new_tok}\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    );
    for args in [
        &["restore", FIRST_RUN, "--apps", "--dry-run"][..],
        &["restore", FIRST_RUN, "--dry-run", "--overwrite-config"][..],
        // Non-dry-run verbose restore exercises `Helper::mask` -> `restic::sanitize`
        // while archived `env.toml` secrets are registered in `holo_log`.
        &["-v", "restore", FIRST_RUN, "--apps"][..],
    ] {
        assert_overlapping_secret_masked(&fx.holo().args(args).output().unwrap(), old_tok, 0);
    }

    // Failed restore helper diagnostic mentioning the archived token must also
    // mask the full overlapping secret rather than only the rotated prefix.
    let fail_wrapper = fx.path("bin/restic");
    common::write_executable(
        &fail_wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" restore \"*)\n\
                 echo 'restore file /apps/{app_name}: permission denied' >&2\n\
                 exit 1 ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            restic_bin().display()
        ),
    );
    let fail_restore = fx
        .holo()
        .args(["restore", FIRST_RUN, "--apps"])
        .output()
        .unwrap();
    fs::remove_file(&fail_wrapper).unwrap();
    assert_overlapping_secret_masked(&fail_restore, old_tok, 1);
    assert!(
        String::from_utf8_lossy(&fail_restore.stderr).contains("permission denied"),
        "{}",
        String::from_utf8_lossy(&fail_restore.stderr)
    );

    // Replace the archived app snapshot with an equal-count orphan and attempt upload:
    // the upload warning must redact the full old rotated secret.
    forget_run_app_snapshot(&fx, &fx.local_repo(), FIRST_RUN, &format!("app:{app_name}"));
    inject_orphan_gamma(&fx, &fx.local_repo(), FIRST_RUN);
    let upload = fx.remote().args(["backup", "upload"]).output().unwrap();
    assert_overlapping_secret_masked(&upload, old_tok, 1);
}

fn assert_overlapping_secret_masked(out: &std::process::Output, old_tok: &str, expected_code: i32) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(expected_code), "{stderr}");
    assert!(!stderr.contains(old_tok), "{stderr}");
    assert!(!stderr.contains("private-777"), "{stderr}");
    assert!(stderr.contains("svc-********"), "{stderr}");
}

fn assert_config_load_masks_secret_bearing_dir_and_env_warning() {
    let fx = Fixture::new();
    fx.app("alpha");
    let secret = "cfgload-secret-999";
    let xdg_cfg = fx.path(&format!("xdg-{secret}"));
    let holo_cfg = xdg_cfg.join("holo");
    fs::create_dir_all(&holo_cfg).unwrap();
    fs::write(
        holo_cfg.join("config.toml"),
        format!(
            "hostname = \"host\"\n\
             data_dir = \"{}\"\n\
             backup_dir = \"{}\"\n\
             [stacks]\n\
             media = \"{}\"\n",
            fx.path("apps").display(),
            fx.path("backups").display(),
            fx.path("stack").display(),
        ),
    )
    .unwrap();
    let env_file = holo_cfg.join("env.toml");
    fs::write(
        &env_file,
        format!("TOKEN = \"{secret}\"\nRESTIC_PASSWORD = \"{RESTIC_PASS}\"\n"),
    )
    .unwrap();
    fs::set_permissions(&env_file, fs::Permissions::from_mode(0o644)).unwrap();

    let out = fx
        .holo()
        .env("HOLO_CONFIG", holo_cfg.join("config.toml"))
        .args(["-v", "backup", "create", "--dry-run"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("chmod 600"), "{stderr}");
    assert!(stderr.contains("loaded "), "{stderr}");
    assert!(stderr.contains("********"), "{stderr}");
    assert!(!stderr.contains(secret), "{stderr}");

    // Unknown preference in config.toml must still mask the stored secret in the error path.
    assert_invalid_config_masks_secret_dir(&fx, &holo_cfg, secret);
}

fn assert_invalid_config_masks_secret_dir(fx: &Fixture, holo_cfg: &Path, secret: &str) {
    fs::write(holo_cfg.join("config.toml"), "unknown_pref = \"x\"\n").unwrap();
    let bad_cfg = fx
        .holo()
        .env("HOLO_CONFIG", holo_cfg.join("config.toml"))
        .args(["-v", "backup", "create", "--dry-run"])
        .output()
        .unwrap();
    let bad_err = String::from_utf8_lossy(&bad_cfg.stderr);
    assert_eq!(bad_cfg.status.code(), Some(1), "{bad_err}");
    assert!(bad_err.contains("unknown key `unknown_pref`"), "{bad_err}");
    assert!(bad_err.contains("********"), "{bad_err}");
    assert!(!bad_err.contains(secret), "{bad_err}");
}

fn assert_rotated_secret_not_in_cmd(
    fx: &Fixture,
    args: &[&str],
    old_tok: &str,
    expected_code: i32,
) {
    let out = fx.holo().args(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(expected_code),
        "{args:?}: stdout={stdout} stderr={stderr}"
    );
    assert!(!stdout.contains(old_tok), "{args:?} stdout: {stdout}");
    assert!(!stderr.contains(old_tok), "{args:?} stderr: {stderr}");
    assert!(
        stdout.contains("********") || stderr.contains("********"),
        "{args:?} expected redacted marker: stdout={stdout} stderr={stderr}"
    );
}

#[test]
fn manifest_verified_sync_catches_equal_count_orphans_and_missing_local_config() {
    assert_equal_count_orphan_verified_against_manifest();
    assert_missing_local_config_keeps_complete_remote_confirmed();
}

fn assert_equal_count_orphan_verified_against_manifest() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.remote_create_at(FIRST_RUN).assert().success();

    // Forget local `beta` and inject orphan `gamma` so local app count still equals 2.
    forget_app_snapshot(&fx, &fx.local_repo(), "app:beta");
    inject_orphan_gamma(&fx, &fx.local_repo(), FIRST_RUN);

    // Remote is still intact (`alpha` + `beta`): `ls --all` shows local+remote & incomplete; upload exits 0.
    let ls1 = ls_all_json(&fx);
    assert_eq!(ls1["runs"][0]["place"], "local+remote");
    assert_eq!(ls1["runs"][0]["state"], "incomplete");
    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));

    // Inverse: also replace remote `beta` with orphan `gamma`. Neither `ls --all` nor `upload` may confirm it.
    forget_app_snapshot(&fx, &fx.remote_repo("host"), "app:beta");
    inject_orphan_gamma(&fx, &fx.remote_repo("host"), FIRST_RUN);
    let ls2 = ls_all_json(&fx);
    assert_eq!(ls2["runs"][0]["place"], "local+remote(incomplete)");
    assert_eq!(ls2["runs"][0]["state"], "incomplete");
    fx.remote().args(["backup", "upload"]).assert().code(1);
}

fn assert_missing_local_config_keeps_complete_remote_confirmed() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "config/config.toml",
        &format!(
            "hostname = \"host\"\n\
             data_dir = \"{}\"\n\
             backup_dir = \"{}\"\n\
             backup_keep_local = 7\n\
             backup_keep_remote = 1\n\
             [stacks]\n\
             media = \"{}\"\n",
            fx.path("apps").display(),
            fx.path("backups").display(),
            fx.path("stack").display(),
        ),
    );
    fx.remote_create_at(FIRST_RUN).assert().success();
    fx.remote_create_at(SECOND_RUN).assert().success();

    // Forget ONLY local `kind:config` for SECOND_RUN (e.g. interrupted two-phase rm).
    let local_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.local_repo(), &["snapshots", "--json"])).unwrap();
    let cfg_id = local_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &format!("run:{SECOND_RUN}"))
                && tags.iter().any(|t| t == "kind:config")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(&fx.local_repo(), &["forget", &cfg_id]);

    let ls = ls_all_json(&fx);
    assert_eq!(ls["runs"][0]["name"], SECOND_RUN);
    assert_eq!(ls["runs"][0]["place"], "local+remote");
    assert_eq!(ls["runs"][0]["state"], "incomplete");
    for _ in 0..2 {
        let up = fx.remote().args(["backup", "upload"]).output().unwrap();
        assert!(
            up.status.success(),
            "{}",
            String::from_utf8_lossy(&up.stderr)
        );
        let err = String::from_utf8_lossy(&up.stderr);
        assert!(err.contains("· every run is on the remote"), "{err}");
        assert!(!err.contains(&format!("uploading {FIRST_RUN}")), "{err}");
    }
}

fn forget_app_snapshot(fx: &Fixture, repo: &Path, app_tag: &str) {
    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(repo, &["snapshots", "--json"])).unwrap();
    let id = snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["tags"].as_array().unwrap().iter().any(|t| t == app_tag))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(repo, &["forget", &id]);
}

fn forget_run_app_snapshot(fx: &Fixture, repo: &Path, run_time: &str, app_tag: &str) {
    let run_tag = format!("run:{run_time}");
    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(repo, &["snapshots", "--json"])).unwrap();
    let id = snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &run_tag) && tags.iter().any(|t| t == app_tag)
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(repo, &["forget", &id]);
}

fn inject_orphan_gamma(fx: &Fixture, repo: &Path, run_time: &str) {
    let source = if fx.path("apps/alpha").exists() {
        fx.path("apps/alpha")
    } else {
        fs::read_dir(fx.path("apps"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    };
    fx.restic_raw(
        repo,
        &[
            "backup",
            &source.display().to_string(),
            "--host",
            "host",
            "--tag",
            "holo",
            "--tag",
            &format!("run:{run_time}"),
            "--tag",
            "kind:app",
            "--tag",
            "app:gamma",
            "--tag",
            "stack:media",
            "--tag",
            "mode:stopped",
        ],
    );
}

fn seed_two_mirrored_two_app_runs() -> Fixture {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx
}

#[test]
fn damaged_newer_remote_with_failed_copy_keeps_intact_older_run() {
    let fx = seed_two_mirrored_two_app_runs();
    forget_run_app_snapshot(&fx, &fx.remote_repo("host"), SECOND_RUN, "app:beta");
    inject_orphan_gamma(&fx, &fx.remote_repo("host"), SECOND_RUN);

    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             for a in \"$@\"; do\n\
               if [ \"$a\" = copy ]; then echo 'simulated copy error' >&2; exit 1; fi\n\
             done\n\
             exec \"{}\" \"$@\"\n",
            restic_bin().display()
        ),
    );

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(up.status.code(), Some(1));
    fx.remote()
        .args(["restore", "latest", "--remote", "--apps", "--dry-run"])
        .assert()
        .success();
    let shown: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "show", "latest", "--remote", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(shown["run"], FIRST_RUN);
}

#[test]
fn damaged_newer_run_without_local_orphan_keeps_older_run_in_both_repos() {
    let fx = seed_two_mirrored_two_app_runs();
    forget_run_app_snapshot(&fx, &fx.local_repo(), SECOND_RUN, "app:beta");
    forget_run_app_snapshot(&fx, &fx.remote_repo("host"), SECOND_RUN, "app:beta");
    inject_orphan_gamma(&fx, &fx.remote_repo("host"), SECOND_RUN);

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&up.stderr);
    assert_eq!(up.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("every run is on the remote"), "{stderr}");
    assert!(
        !stderr.contains(&format!("removed run {FIRST_RUN}")),
        "{stderr}"
    );
    fx.remote()
        .args(["restore", "latest", "--apps", "--dry-run"])
        .assert()
        .success();
    fx.remote()
        .args(["restore", "latest", "--remote", "--apps", "--dry-run"])
        .assert()
        .success();
}

#[test]
fn damaged_newer_run_with_orphans_keeps_older_run_and_blocks_show_restore() {
    let fx = seed_two_mirrored_two_app_runs();
    forget_run_app_snapshot(&fx, &fx.local_repo(), SECOND_RUN, "app:beta");
    inject_orphan_gamma(&fx, &fx.local_repo(), SECOND_RUN);
    forget_run_app_snapshot(&fx, &fx.remote_repo("host"), SECOND_RUN, "app:beta");
    inject_orphan_gamma(&fx, &fx.remote_repo("host"), SECOND_RUN);

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&up.stderr);
    assert_eq!(up.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("every run is on the remote"), "{stderr}");
    assert!(
        !stderr.contains(&format!("removed run {FIRST_RUN}")),
        "{stderr}"
    );

    // Direct-to-remote (`keep_local = 0`) retention must also preserve FIRST_RUN.
    fx.remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .assert()
        .success();

    // `show` and `restore` must reject damaged SECOND_RUN and fall back to intact FIRST_RUN for `latest`.
    for args in [
        vec!["backup", "show", SECOND_RUN, "--json"],
        vec!["backup", "show", SECOND_RUN, "--remote", "--json"],
        vec![
            "restore",
            SECOND_RUN,
            "--config",
            "--dry-run",
            "--overwrite-config",
        ],
    ] {
        fx.remote()
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("incomplete"));
    }
    for extra in [&[][..], &["--remote"][..]] {
        let mut show_args = vec!["backup", "show", "latest", "--json"];
        show_args.extend_from_slice(extra);
        let out = fx.remote().args(&show_args).output().unwrap();
        assert!(
            out.status.success(),
            "{show_args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["run"], FIRST_RUN);
    }
    fx.remote()
        .args([
            "restore",
            "latest",
            "--config",
            "--dry-run",
            "--overwrite-config",
        ])
        .assert()
        .success();
    fx.remote()
        .args(["restore", "latest", "--remote", "--apps", "--dry-run"])
        .assert()
        .success();
}

#[test]
fn failed_run_with_orphan_replacing_complete_app_reports_incomplete() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.remote_create_at(FIRST_RUN)
        .env("FAKE_FAILED_APP", "beta")
        .assert()
        .code(1);

    // Replace the one completed app `alpha` with orphan `gamma` locally and remotely.
    forget_run_app_snapshot(&fx, &fx.local_repo(), FIRST_RUN, "app:alpha");
    inject_orphan_gamma(&fx, &fx.local_repo(), FIRST_RUN);
    let ls_local = ls_all_json(&fx);
    assert_eq!(ls_local["runs"][0]["state"], "incomplete");
    assert_eq!(ls_local["runs"][0]["place"], "local+remote");

    forget_run_app_snapshot(&fx, &fx.remote_repo("host"), FIRST_RUN, "app:alpha");
    inject_orphan_gamma(&fx, &fx.remote_repo("host"), FIRST_RUN);
    let ls_both = ls_all_json(&fx);
    assert_eq!(ls_both["runs"][0]["state"], "incomplete");
    assert_eq!(ls_both["runs"][0]["place"], "local+remote(incomplete)");

    // Remote-only view in `ls --all` also detects the equal-count orphan.
    fs::remove_dir_all(fx.local_repo()).unwrap();
    let ls_remote = ls_all_json(&fx);
    assert_eq!(ls_remote["runs"][0]["state"], "incomplete");
    assert_eq!(ls_remote["runs"][0]["place"], "remote");
}

fn find_run_config_snapshot_id(fx: &Fixture, repo: &Path, run_time: &str) -> String {
    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(repo, &["snapshots", "--json"])).unwrap();
    let run_tag = format!("run:{run_time}");
    snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &run_tag) && tags.iter().any(|t| t == "kind:config")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn write_fail_once_dump_wrapper(fx: &Fixture, snap_id: &str, marker_name: &str) -> PathBuf {
    let marker = fx.path(marker_name);
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {snap_id} /manifest.toml \"*)\n\
                 if [ ! -f \"{}\" ]; then\n\
                   touch \"{}\"\n\
                   echo 'simulated transient dump failure' >&2\n\
                   exit 1\n\
                 fi ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            marker.display(),
            marker.display(),
            restic_bin().display()
        ),
    );
    wrapper
}

#[test]
fn transient_remote_manifest_dump_error_suppresses_expiry_and_fails() {
    let fx = seed_two_mirrored_two_app_runs();
    let first_remote_cfg = find_run_config_snapshot_id(&fx, &fx.remote_repo("host"), FIRST_RUN);
    let wrapper = write_fail_once_dump_wrapper(&fx, &first_remote_cfg, "fail-once-marker");

    let direct = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("HOLO_BACKUP_KEEP_DAILY", "7")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let direct_err = String::from_utf8_lossy(&direct.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(direct.status.code(), Some(1), "{direct_err}");
    assert!(
        direct_err.contains("simulated transient dump failure"),
        "{direct_err}"
    );
    assert!(
        !direct_err.contains(&format!("removed run {FIRST_RUN}")),
        "{direct_err}"
    );
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
}

#[test]
fn transient_local_manifest_dump_error_keeps_awaiting_upload_run() {
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx2.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    let first_local_cfg = find_run_config_snapshot_id(&fx2, &fx2.local_repo(), FIRST_RUN);
    let wrapper2 = write_fail_once_dump_wrapper(&fx2, &first_local_cfg, "fail-local-once");
    let up2 = fx2
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "7")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up2_err = String::from_utf8_lossy(&up2.stderr);
    fs::remove_file(&wrapper2).unwrap();
    assert_eq!(up2.status.code(), Some(1), "{up2_err}");
    assert!(
        up2_err.contains("simulated transient dump failure"),
        "{up2_err}"
    );
    assert!(
        !up2_err.contains(&format!("removed run {FIRST_RUN}")),
        "{up2_err}"
    );
    fx2.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
}

#[test]
fn upload_reuses_verified_local_manifest_without_second_dump() {
    // Two mirrored runs + newer local-only THIRD_RUN with both retention counts
    // at 1 and a wrapper that fails a 2nd local dump of THIRD_RUN: reusing the
    // verified manifest dumps THIRD_RUN only once so upload succeeds cleanly.
    let fx3 = seed_two_mirrored_two_app_runs();
    fx3.create_at(THIRD_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "3")
        .assert()
        .success();
    let cfg3 = find_run_config_snapshot_id(&fx3, &fx3.local_repo(), THIRD_RUN);
    let hits3 = fx3.path("third-dump-hits");
    let wrapper3 = fx3.path("bin/restic");
    common::write_executable(
        &wrapper3,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {cfg3} /manifest.toml \"*)\n\
                 echo x >> \"{}\"\n\
                 if [ \"$(wc -l < \"{}\")\" -eq 2 ]; then\n\
                   echo 'simulated second dump failure' >&2\n\
                   exit 1\n\
                 fi ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            hits3.display(),
            hits3.display(),
            restic_bin().display()
        ),
    );
    let up3 = fx3
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up3_err = String::from_utf8_lossy(&up3.stderr);
    fs::remove_file(&wrapper3).unwrap();
    assert_eq!(up3.status.code(), Some(0), "{up3_err}");
    assert_eq!(fs::read_to_string(&hits3).unwrap().lines().count(), 1);
    fx3.remote()
        .args(["backup", "show", THIRD_RUN, "--remote", "--json"])
        .assert()
        .success();

    // Failing THIRD_RUN's first local manifest dump with keep_local=1 and
    // keep_remote=1 must exit 1 and suppress BOTH local and remote expiry.
    let fx4 = seed_two_mirrored_two_app_runs();
    fx4.create_at(THIRD_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "3")
        .assert()
        .success();
    let cfg4 = find_run_config_snapshot_id(&fx4, &fx4.local_repo(), THIRD_RUN);
    let wrapper4 = write_fail_once_dump_wrapper(&fx4, &cfg4, "fail-third-local-once");
    let up4 = fx4
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up4_err = String::from_utf8_lossy(&up4.stderr);
    fs::remove_file(&wrapper4).unwrap();
    assert_eq!(up4.status.code(), Some(1), "{up4_err}");
    assert!(
        up4_err.contains("simulated transient dump failure"),
        "{up4_err}"
    );
    fx4.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
    fx4.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
}

#[test]
fn equal_count_orphan_cannot_bypass_missing_data_or_dry_run_retention() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    forget_run_app_snapshot(&fx, &fx.local_repo(), SECOND_RUN, "app:alpha");
    inject_orphan_gamma(&fx, &fx.local_repo(), SECOND_RUN);

    // Dry-run retention with `keep_local=2` must agree with actual retention
    // and NOT predict removing intact FIRST_RUN.
    let dry = fx
        .create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .output()
        .unwrap();
    let dry_err = String::from_utf8_lossy(&dry.stderr);
    assert!(dry.status.success(), "{dry_err}");
    assert!(
        !dry_err.contains(&format!("would remove run {FIRST_RUN}")),
        "{dry_err}"
    );

    // Make data_dir lose `alpha`: missing-data protection must check intact
    // FIRST_RUN's authorized manifest apps (`alpha`) and refuse to overwrite it.
    fs::remove_dir_all(fx.path("apps/alpha")).unwrap();
    let create = fx
        .create_at(THIRD_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .output()
        .unwrap();
    let create_err = String::from_utf8_lossy(&create.stderr);
    assert_eq!(create.status.code(), Some(1), "{create_err}");
    assert!(
        create_err.contains("no app has a data folder in data_dir"),
        "{create_err}"
    );
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
}

#[test]
fn zero_complete_apps_tag_tampering_and_count_incomplete_local_upload_fail_closed() {
    // 1. Tampering `complete_apps:1` -> `complete_apps:0` after deleting app
    //    snapshot must NOT bypass manifest verification in `show` or expiry.
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    forget_run_app_snapshot(&fx, &fx.remote_repo("host"), SECOND_RUN, "app:alpha");
    let remote_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    let second_cfg = remote_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &format!("run:{SECOND_RUN}"))
                && tags.iter().any(|t| t == "kind:config")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fx.restic_raw(
        &fx.remote_repo("host"),
        &[
            "tag",
            &second_cfg,
            "--remove",
            "complete_apps:1",
            "--add",
            "complete_apps:0",
        ],
    );

    let shown: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "show", "latest", "--remote", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(shown["run"], FIRST_RUN);

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&up.stderr).contains(&format!("removed run {FIRST_RUN}")),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();

    // 2. Removing the only completed local app snapshot (without an orphan)
    //    against an empty remote must make `backup upload` fail, not claim
    //    `every run is on the remote`.
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN).assert().success();
    forget_run_app_snapshot(&fx2, &fx2.local_repo(), FIRST_RUN, "app:alpha");
    let up2 = fx2.remote().args(["backup", "upload"]).output().unwrap();
    let up2_err = String::from_utf8_lossy(&up2.stderr);
    assert_eq!(up2.status.code(), Some(1), "{up2_err}");
    assert!(!up2_err.contains("every run is on the remote"), "{up2_err}");
}

#[test]
fn mirrored_create_expiry_dump_error_keeps_older_run_on_remote() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("HOLO_BACKUP_KEEP_DAILY", "7")
        .assert()
        .success();
    let remote_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    let first_remote_cfg = remote_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &format!("run:{FIRST_RUN}"))
                && tags.iter().any(|t| t == "kind:config")
        })
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Fail the expiry-pass dump of FIRST_RUN on remote while creating SECOND_RUN.
    let hits = fx.path("remote-dump-hits");
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {first_remote_cfg} /manifest.toml \"*)\n\
                 echo x >> \"{}\"\n\
                 if [ \"$(wc -l < \"{}\")\" -eq 1 ]; then\n\
                   echo 'simulated remote expiry dump error' >&2\n\
                   exit 1\n\
                 fi ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            hits.display(),
            hits.display(),
            restic_bin().display()
        ),
    );

    let out = fx
        .remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("HOLO_BACKUP_KEEP_DAILY", "7")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("simulated remote expiry dump error"),
        "{stderr}"
    );
    assert!(
        !stderr.contains(&format!("removed run {FIRST_RUN} from the remote")),
        "{stderr}"
    );
    assert!(
        !stderr.contains(&format!("removed run {FIRST_RUN}\n")),
        "{stderr}"
    );
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();

    // Also verify `backup upload` with a failed remote manifest dump suppresses
    // local expiry too so FIRST_RUN remains readable locally.
    assert_upload_remote_dump_error_keeps_local_copy(&fx, &first_remote_cfg);
}

fn assert_upload_remote_dump_error_keeps_local_copy(fx: &Fixture, first_remote_cfg: &str) {
    let wrapper = fx.path("bin/restic");
    let hits2 = fx.path("upload-remote-dump-hits");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {first_remote_cfg} /manifest.toml \"*)\n\
                 echo x >> \"{}\"\n\
                 echo 'simulated upload remote dump error' >&2\n\
                 exit 1 ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            hits2.display(),
            restic_bin().display()
        ),
    );
    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "5")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up_err = String::from_utf8_lossy(&up.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(up.status.code(), Some(1), "{up_err}");
    assert!(
        up_err.contains("simulated upload remote dump error"),
        "{up_err}"
    );
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
}

#[test]
fn mismatched_remote_complete_apps_tag_keeps_local_copy_and_repairs_remote() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();

    // Change ONLY the older remote config's complete_apps tag while leaving its
    // app snapshot intact.
    let first_remote_cfg = find_run_config_snapshot_id(&fx, &fx.remote_repo("host"), FIRST_RUN);
    fx.restic_raw(
        &fx.remote_repo("host"),
        &[
            "tag",
            &first_remote_cfg,
            "--remove",
            "complete_apps:1",
            "--add",
            "complete_apps:0",
        ],
    );

    // `ls --all` and `show --remote` must agree that FIRST_RUN is incomplete on remote.
    let ls = ls_all_json(&fx);
    let first_row = ls["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == FIRST_RUN)
        .unwrap();
    assert_eq!(first_row["place"], "local+remote(incomplete)");
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("incomplete"));

    // If `restic copy` fails during upload, local FIRST_RUN stays protected (not deleted!).
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             for a in \"$@\"; do\n\
               if [ \"$a\" = copy ]; then echo 'simulated copy error' >&2; exit 1; fi\n\
             done\n\
             exec \"{}\" \"$@\"\n",
            restic_bin().display()
        ),
    );
    let fail_up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "7")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    fs::remove_file(&wrapper).unwrap();
    let fail_err = String::from_utf8_lossy(&fail_up.stderr);
    assert_eq!(fail_up.status.code(), Some(1), "{fail_err}");
    assert!(
        !fail_err.contains("every run is on the remote"),
        "{fail_err}"
    );
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();

    // When `backup upload` runs normally, it repairs remote FIRST_RUN deterministically
    // so remote `show` and `restore` both succeed (never losing both copies).
    fx.remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "7")
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")));
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
    fx.remote()
        .args(["restore", FIRST_RUN, "--remote", "--apps", "--dry-run"])
        .assert()
        .success();
}

#[test]
fn unreadable_prior_manifest_still_allows_new_local_backup() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create_at(FIRST_RUN).assert().success();
    let first_cfg = find_run_config_snapshot_id(&fx, &fx.local_repo(), FIRST_RUN);

    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {first_cfg} /manifest.toml \"*)\n\
                 echo 'simulated corrupt manifest pack' >&2\n\
                 exit 1 ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            restic_bin().display()
        ),
    );

    // With app data present, dry-run succeeds and real create still writes SECOND_RUN
    // (failing only during maintenance verification without expiring FIRST_RUN).
    fx.create()
        .arg("--dry-run")
        .assert()
        .success()
        .stderr(predicate::str::contains("cannot preview local retention"));
    let out = fx
        .create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("simulated corrupt manifest pack"),
        "{stderr}"
    );
    fx.holo()
        .args(["backup", "show", SECOND_RUN, "--json"])
        .assert()
        .success();
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
}

#[test]
fn tampered_local_state_tag_cannot_overwrite_remote_or_displace_healthy_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .env("FAKE_FAILED_APP", "alpha")
        .assert()
        .code(1);

    // Tamper ONLY the newer local config's state tag from failed:1 -> complete.
    let second_local_cfg = find_run_config_snapshot_id(&fx, &fx.local_repo(), SECOND_RUN);
    fx.restic_raw(
        &fx.local_repo(),
        &[
            "tag",
            &second_local_cfg,
            "--remove",
            "state:failed:1",
            "--add",
            "state:complete",
        ],
    );

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&up.stderr);
    assert_eq!(up.status.code(), Some(1), "{stderr}");
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
    let remote_second: serde_json::Value = serde_json::from_slice(
        &fx.remote()
            .args(["backup", "show", SECOND_RUN, "--remote", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(remote_second["state"], "failed: 1");
}

#[test]
fn conflicting_canonical_config_ids_fail_closed_and_keep_both_promoted_siblings() {
    let fx1 = Fixture::new();
    fx1.remote_create_at(FIRST_RUN).assert().success();
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN).assert().success();

    // Point fx2 (app-bearing) at fx1's config-only remote sharing host + timestamp.
    fx2.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = alias\nremote = {}/remote\n",
            fx1.path("").display()
        ),
    );
    let up = fx2.remote().args(["backup", "upload"]).output().unwrap();
    let up_err = String::from_utf8_lossy(&up.stderr);
    assert_eq!(up.status.code(), Some(1), "{up_err}");
    assert!(up_err.contains("conflicting with local"), "{up_err}");
    // Conflict must be rejected BEFORE copying `alpha` to remote (zero orphan app).
    let remote_after: serde_json::Value =
        serde_json::from_str(&fx1.restic_raw(&fx1.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    assert!(
        !remote_after.as_array().unwrap().iter().any(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "app:alpha")
        }),
        "orphan alpha snapshot copied despite remote config conflict"
    );
    fx1.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
    fx2.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();

    // Combine both distinct promoted configs into fx2's local repo, create SECOND_RUN,
    // and run upload with keep_local=1, keep_remote=5: ambiguous FIRST_RUN must be
    // rejected from upload and protected from expiry (both configs + alpha survive).
    copy_snapshot_between_repos(
        &fx1.local_repo(),
        &fx2.local_repo(),
        &fx2.path("copy-pass"),
        &find_run_config_snapshot_id(&fx1, &fx1.local_repo(), FIRST_RUN),
    );
    fx2.create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "5")
        .assert()
        .code(1);
    let fresh_remote = Fixture::new();
    fx2.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = alias\nremote = {}/remote\n",
            fresh_remote.path("").display()
        ),
    );
    fx2.remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "5")
        .args(["backup", "upload"])
        .assert()
        .code(1);
    assert_local_siblings_and_app_preserved(&fx2);
    assert_ambiguous_run_incomplete_and_not_uploaded(&fx2, &fresh_remote);
}

fn assert_ambiguous_run_incomplete_and_not_uploaded(fx: &Fixture, fresh_remote: &Fixture) {
    let ls_local: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let first_ls = ls_local["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == FIRST_RUN)
        .unwrap();
    assert_eq!(first_ls["state"], "incomplete");
    let fresh_snaps: serde_json::Value = serde_json::from_str(
        &fresh_remote.restic_raw(&fresh_remote.remote_repo("host"), &["snapshots", "--json"]),
    )
    .unwrap();
    let fresh_arr = fresh_snaps.as_array().unwrap();
    let has_tag = |tag: &str| {
        fresh_arr
            .iter()
            .any(|s| s["tags"].as_array().unwrap().iter().any(|t| t == tag))
    };
    assert!(
        has_tag(&format!("run:{SECOND_RUN}")),
        "expected SECOND_RUN on fresh remote: {fresh_snaps}"
    );
    assert!(
        !has_tag(&format!("run:{FIRST_RUN}")),
        "ambiguous FIRST_RUN was uploaded to fresh remote: {fresh_snaps}"
    );
}

#[test]
fn cross_repo_conflict_outside_upload_window_preserves_both_copies() {
    let fx1 = Fixture::new();
    fx1.remote_create_at(FIRST_RUN).assert().success();
    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN).assert().success();
    fx2.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = alias\nremote = {}/remote\n",
            fx1.path("").display()
        ),
    );

    // Create SECOND_RUN with keep_local=1, keep_remote=1 so conflicting FIRST_RUN
    // falls outside the upload window: BOTH copies of FIRST_RUN must still survive.
    let out = fx2
        .remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("conflicting promoted config snapshots"),
        "{stderr}"
    );
    fx1.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
    fx2.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
}

fn copy_snapshot_between_repos(src: &Path, dst: &Path, pass_file: &Path, snap_id: &str) {
    fs::write(pass_file, format!("{RESTIC_PASS}\n")).unwrap();
    let out = Command::new(restic_bin())
        .args([
            "-r",
            &dst.display().to_string(),
            "--password-file",
            &pass_file.display().to_string(),
            "copy",
            "--from-repo",
            &src.display().to_string(),
            "--from-password-file",
            &pass_file.display().to_string(),
            snap_id,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_local_siblings_and_app_preserved(fx: &Fixture) {
    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.local_repo(), &["snapshots", "--json"])).unwrap();
    let arr = snaps.as_array().unwrap();
    let run_tag = format!("run:{FIRST_RUN}");
    let promoted = arr
        .iter()
        .filter(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == &run_tag)
                && tags.iter().any(|t| t == "kind:config")
                && !tags.iter().any(|t| t == "state:pending")
        })
        .count();
    let has_app = arr.iter().any(|s| {
        let tags = s["tags"].as_array().unwrap();
        tags.iter().any(|t| t == &run_tag) && tags.iter().any(|t| t == "app:alpha")
    });
    assert_eq!(promoted, 2);
    assert!(has_app, "app snapshot for ambiguous FIRST_RUN was deleted");
}

#[test]
fn transient_local_dump_error_suppresses_remote_expiry_too() {
    let fx = seed_two_mirrored_two_app_runs();
    let first_local_cfg = find_run_config_snapshot_id(&fx, &fx.local_repo(), FIRST_RUN);
    let wrapper = write_fail_once_dump_wrapper(&fx, &first_local_cfg, "fail-local-sync-once");

    let up = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&up.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(up.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("simulated transient dump failure"),
        "{stderr}"
    );
    fx.holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .assert()
        .success();
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
}

#[test]
fn remote_tag_repair_runs_prune_before_clearing_prune_pending() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN).assert().success();

    // Alter ONLY the remote `bytes:` tag (no expired runs, remote_prune_pending=false).
    let remote_snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    let cfg = remote_snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "kind:config")
        })
        .unwrap();
    let cfg_id = cfg["id"].as_str().unwrap();
    let old_bytes = cfg["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|t| t.as_str().filter(|s| s.starts_with("bytes:")))
        .unwrap();
    fx.restic_raw(
        &fx.remote_repo("host"),
        &[
            "tag",
            cfg_id,
            "--remove",
            old_bytes,
            "--add",
            "bytes:999999999",
        ],
    );

    let log = fx.path("restic-cmds.log");
    let state_file = fx.path("config/backup-state.toml");
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             printf 'CMD %s\\n' \"$*\" >> \"{}\"\n\
             case \" $* \" in\n\
               *\" prune \"*)\n\
                 printf 'PRUNE_STATE ' >> \"{}\"\n\
                 grep -E '^remote_prune_pending' \"{}\" >> \"{}\" || echo missing >> \"{}\" ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            log.display(),
            log.display(),
            state_file.display(),
            log.display(),
            log.display(),
            restic_bin().display()
        ),
    );
    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")));
    fs::remove_file(&wrapper).unwrap();

    let lines: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let remote_repo_arg = "rclone:copy:servers/host/repo";
    let forget_idx = lines
        .iter()
        .position(|l| {
            l.starts_with("CMD ") && l.contains(remote_repo_arg) && l.contains(" forget ")
        })
        .expect("missing remote repair forget");
    let copy_idx = lines
        .iter()
        .position(|l| l.starts_with("CMD ") && l.contains(remote_repo_arg) && l.contains(" copy "))
        .expect("missing remote repair copy");
    let prune_idx = lines
        .iter()
        .position(|l| l.starts_with("CMD ") && l.contains(remote_repo_arg) && l.contains(" prune "))
        .expect("missing remote repair prune");
    assert!(
        forget_idx < copy_idx && copy_idx < prune_idx,
        "wrong repair order ({forget_idx}, {copy_idx}, {prune_idx}): {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "PRUNE_STATE remote_prune_pending = true"),
        "remote_prune_pending was not true during prune: {lines:?}"
    );
    let final_state = fs::read_to_string(&state_file).unwrap();
    assert!(
        final_state.contains("remote_prune_pending = false"),
        "remote_prune_pending was not cleared after prune: {final_state}"
    );
}

#[test]
fn backup_ls_lists_an_invalid_calendar_date_without_an_age() {
    let fx = Fixture::new();
    fx.app("alpha");
    let repo = fx.local_repo();
    fx.restic_raw(&repo, &["init"]);
    inject_orphan_gamma(&fx, &repo, "20260230T030000Z");

    fx.holo()
        .args(["backup", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("20260230T030000Z  incomplete"));
}

#[test]
fn retagged_run_timestamp_cannot_inspect_or_displace_healthy_backup() {
    let fx = Fixture::new();
    // Create an older config-only run at FIRST_RUN, then a healthy app run at SECOND_RUN.
    fx.remote_create_at(FIRST_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .env("HOLO_BACKUP_KEEP_REMOTE", "5")
        .assert()
        .success();
    fx.app("alpha");
    fx.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .env("HOLO_BACKUP_KEEP_REMOTE", "5")
        .assert()
        .success();

    // Retag FIRST_RUN's remote config snapshot with a timestamp newer than SECOND_RUN.
    let first_remote_cfg = find_run_config_snapshot_id(&fx, &fx.remote_repo("host"), FIRST_RUN);
    fx.restic_raw(
        &fx.remote_repo("host"),
        &[
            "tag",
            &first_remote_cfg,
            "--remove",
            &format!("run:{FIRST_RUN}"),
            "--add",
            &format!("run:{THIRD_RUN}"),
        ],
    );

    // `backup show` must reject the retagged run as incomplete, and `backup upload`
    // with keep_remote=1 must NOT delete healthy SECOND_RUN on the remote.
    fx.remote()
        .args(["backup", "show", THIRD_RUN, "--remote", "--json"])
        .assert()
        .code(1);
    fx.remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .assert()
        .code(1);
    let shown = fx
        .remote()
        .args(["backup", "show", SECOND_RUN, "--remote", "--json"])
        .output()
        .unwrap();
    assert!(
        shown.status.success(),
        "healthy SECOND_RUN was displaced: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
}

#[test]
fn failed_dump_without_stderr_never_leaks_archived_env_secret() {
    let fx = Fixture::new();
    let old_secret = "archived-dump-secret-918273";
    // `ZZ_TOKEN` sorts last in `env.toml` (after fixture's `TOKEN`), so stdout
    // fallback on an empty-stderr dump failure would have echoed this exact line.
    fx.holo()
        .args(["env", "set", "ZZ_TOKEN", old_secret])
        .assert()
        .success();
    fx.create_at(FIRST_RUN).assert().success();
    // Rotate the secret so current config masking cannot catch the archived value.
    fx.holo()
        .args(["env", "set", "ZZ_TOKEN", "rotated-new-token"])
        .assert()
        .success();

    let cfg_id = find_run_config_snapshot_id(&fx, &fx.local_repo(), FIRST_RUN);
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {cfg_id} /config/env.toml \"*)\n\
                 \"{}\" \"$@\" 2>/dev/null\n\
                 exit 1 ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            restic_bin().display(),
            restic_bin().display()
        ),
    );
    let out = fx
        .holo()
        .args(["backup", "show", FIRST_RUN, "--json"])
        .output()
        .unwrap();
    fs::remove_file(&wrapper).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("no diagnostic output"),
        "expected empty-stderr dump failure diagnostic: {stderr}"
    );
    assert!(
        !stderr.contains(old_secret) && !stdout.contains(old_secret),
        "archived secret leaked on dump failure:\nstderr={stderr}\nstdout={stdout}"
    );
}

#[test]
fn malformed_rclone_config_never_leaks_credentials_in_diagnostics() {
    let fx = Fixture::new();
    let rclone_cred = "rclone-only-secret-cred-6453";
    fx.write(
        "rclone.conf",
        &format!("[copy]\ntype = s3\npassword =\n{rclone_cred}\n"),
    );

    let ls_out = fx
        .remote()
        .args(["backup", "ls", "--remote"])
        .output()
        .unwrap();
    let ls_err = String::from_utf8_lossy(&ls_out.stderr);
    assert_eq!(ls_out.status.code(), Some(1), "{ls_err}");
    assert!(
        !ls_err.contains(rclone_cred),
        "rclone.conf secret leaked in `backup ls --remote`: {ls_err}"
    );
    assert!(ls_err.contains("<redacted>"), "{ls_err}");

    // Also verify verbose `backup upload` (which runs direct `rclone config redacted`).
    let up_out = fx
        .remote()
        .args(["-v", "backup", "upload"])
        .output()
        .unwrap();
    let up_err = String::from_utf8_lossy(&up_out.stderr);
    assert!(
        !up_err.contains(rclone_cred),
        "rclone.conf secret leaked in `-v backup upload`: {up_err}"
    );

    // Backend SAS URL parse errors must not expose signatures.
    let sas_sig = "azure-sas-secret-sig-7741";
    fx.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = azureblob\nsas_url = \"https://acct.blob.core.windows.net/c?sv=2022&sig={sas_sig}\"\n"
        ),
    );
    let sas_out = fx
        .remote()
        .args(["-v", "backup", "ls", "--remote"])
        .output()
        .unwrap();
    let sas_err = String::from_utf8_lossy(&sas_out.stderr);
    assert_eq!(sas_out.status.code(), Some(1), "{sas_err}");
    assert!(
        !sas_err.contains(sas_sig),
        "Azure SAS signature leaked in diagnostics: {sas_err}"
    );
    assert_rclone_config_item_parse_errors_redacted(&fx);
}

fn assert_rclone_config_item_parse_errors_redacted(fx: &Fixture) {
    // Malformed `bearer_token_command` and `headers` items (`couldn't parse config item`)
    // must not expose raw values in default or `-v` modes.
    for (cfg, secret) in [
        (
            "[copy]\ntype = webdav\nurl = https://127.0.0.1:1/dav\nbearer_token_command = \"UNCLOSED-CMD-SECRET-11\n",
            "UNCLOSED-CMD-SECRET-11",
        ),
        (
            "[copy]\ntype = webdav\nurl = https://127.0.0.1:1/dav\nheaders = \"Authorization: Bearer UNCLOSED-HDR-SECRET-22\n",
            "UNCLOSED-HDR-SECRET-22",
        ),
    ] {
        fx.write("rclone.conf", cfg);
        for args in [
            &["backup", "ls", "--remote"][..],
            &["-v", "backup", "ls", "--remote"][..],
        ] {
            let out = fx.remote().args(args).output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{err}");
            assert!(
                err.contains("Failed to create file system"),
                "expected rclone init error ({args:?}): {err}"
            );
            assert!(
                !err.contains(secret),
                "config item secret `{secret}` leaked ({args:?}): {err}"
            );
        }
    }
}

#[test]
fn rclone_backend_url_errors_redact_credentials_and_stored_url_secrets() {
    let fx = Fixture::new();
    let cases = [
        (
            "https://user:wdpass@127.0.0.1:1/dav?token=webdav-query-secret-9921",
            &["webdav-query-secret-9921", "wdpass"][..],
        ),
        (
            "https://[::1]:1/dav?token=ipv6-query-secret-1102",
            &["ipv6-query-secret-1102"][..],
        ),
        (
            "https://127.0.0.1:1/dav?foo[]=1&token=bracket-query-secret-2203",
            &["bracket-query-secret-2203"][..],
        ),
        (
            "https://127.0.0.1:1/dav?token=SECa)SECb",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:SECa/SECb@127.0.0.1:1/dav",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:SECa#SECb@127.0.0.1:1/dav",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:SECa?SECb@127.0.0.1:1/dav",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:SECa)SECb@127.0.0.1:invalid/dav",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:SECa SECb@127.0.0.1:1/dav",
            &["SECa", "SECb"][..],
        ),
        (
            "https://user:FAKE-Aauthorization:FAKE-B@127.0.0.1:bad/dav",
            &["FAKE-A", "FAKE-B"][..],
        ),
    ];
    for (url, forbidden) in cases {
        assert_webdav_url_redacted(&fx, url, forbidden);
    }

    // Stored `holo env` base URL prefix must NOT break query redaction on a longer
    // backend URL, and a valid unreachable WebDAV URL with userinfo + path token
    // (where rclone masks `pass` to `***`) must still redact its stored path token.
    let base_url = "https://127.0.0.1:1";
    let userinfo_url = "https://user:wdsecpass@127.0.0.1:1/dav/PATHTOKEN987?wait=true";
    let webhook = "https://discord.example.com:bad/api/webhooks/42/WEBHOOKTOK42?wait=true";
    fx.holo()
        .args(["env", "set", "BASE_URL", base_url])
        .assert()
        .success();
    fx.holo()
        .args(["env", "set", "USERINFO_URL", userinfo_url])
        .assert()
        .success();
    fx.holo()
        .args(["env", "set", "WEBHOOK", webhook])
        .assert()
        .success();
    assert_webdav_url_redacted(
        &fx,
        "https://127.0.0.1:1/dav?token=FAKEQUERY-1234",
        &["FAKEQUERY-1234"],
    );
    assert_webdav_url_redacted(
        &fx,
        userinfo_url,
        &["wdsecpass", "PATHTOKEN987", "wait=true"],
    );
    assert_webdav_url_redacted(&fx, webhook, &["WEBHOOKTOK42"]);

    // Normalized URLs (uppercase scheme, spaces, Unicode, percent-encoded username)
    // must still redact userinfo and path tokens.
    let norm_cases = [
        (
            "HTTPS://user:wdsecpass@127.0.0.1:1/dav/UPPERPATH44?wait=true",
            &["wdsecpass", "UPPERPATH44", "wait=true"][..],
        ),
        (
            "https://user:wdsecpass@127.0.0.1:1/My Folder/SPACEPATH55?wait=true",
            &["wdsecpass", "SPACEPATH55", "My%20Folder"][..],
        ),
        (
            "https://user:wdsecpass@127.0.0.1:1/café/UNIPATH66",
            &["wdsecpass", "UNIPATH66"][..],
        ),
        (
            "https://me%40x.example:FAKEPW@127.0.0.1:1/dav/ENCPATH77?wait=true",
            &["FAKEPW", "me@x.example", "ENCPATH77"][..],
        ),
        (
            "https:/user:FAKEPASS88@127.0.0.1:1/dav/MALFORMED88",
            &["FAKEPASS88", "MALFORMED88"][..],
        ),
        ("//127.0.0.1:1/dav/SCHEMEREL99", &["SCHEMEREL99"][..]),
    ];
    for (url, forbidden) in norm_cases {
        assert_webdav_url_redacted(&fx, url, forbidden);
    }
}

#[test]
fn bearer_token_command_failure_redacts_command_and_multiline_output() {
    let fx = Fixture::new();
    let tok_cmd = fx.path("token-command");
    common::write_executable(
        &tok_cmd,
        "#!/bin/sh\necho SYNTHETIC-BEARER-LINE1\necho SYNTHETIC-BEARER-LINE2\nexit 1\n",
    );
    fx.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = webdav\nurl = https://127.0.0.1:1/dav\nbearer_token_command = {}\n",
            tok_cmd.display()
        ),
    );
    for args in [
        &["backup", "ls", "--remote"][..],
        &["-v", "backup", "ls", "--remote"][..],
    ] {
        let out = fx.remote().args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(
            err.contains("failed to get bearer token using configured command (output redacted)"),
            "missing redacted bearer diagnostic ({args:?}): {err}"
        );
        assert!(
            !err.contains("SYNTHETIC-BEARER-LINE1")
                && !err.contains("SYNTHETIC-BEARER-LINE2")
                && !err.contains("token-command"),
            "bearer_token_command leaked ({args:?}): {err}"
        );
    }

    // Bridge path (`backup_keep_local = 0` with `-v`): JSON `{...}`, `Warning:`,
    // `Fatal:`, and trailing lines from a failing `bearer_token_command` must
    // never leak through `bridge::record_stderr_text` debug logs.
    assert_bridge_bearer_redaction_and_b2_hard_delete();
}

fn assert_bridge_bearer_redaction_and_b2_hard_delete() {
    let fx_bridge = Fixture::new();
    fx_bridge.app("alpha");
    let bridge_tok = fx_bridge.path("bridge-tok");
    common::write_executable(
        &bridge_tok,
        "#!/bin/sh\n\
         echo BRIDGE-LINE1\n\
         echo '{\"access_token\":\"BRIDGE-JSON-TOK\"}'\n\
         echo 'Warning: refresh BRIDGE-WARN-TOK rejected'\n\
         echo 'Fatal: BRIDGE-FATAL-TOK'\n\
         echo 'BRIDGE-LAST-TOK'\n\
         exit 1\n",
    );
    let bad_conf = fx_bridge.path("bad-bridge-rclone.conf");
    fs::write(
        &bad_conf,
        format!(
            "[copy]\ntype = webdav\nurl = https://127.0.0.1:1/dav\nbearer_token_command = {}\n",
            bridge_tok.display()
        ),
    )
    .unwrap();
    // Distinguish `bridge::with_bridge` (spawned directly by `holo`) from host
    // `restic` preflight (spawned by `restic`) via `/proc/$PPID/comm`, and
    // record the bridge arguments to assert `--b2-hard-delete` is passed.
    let bridge_args_log = fx_bridge.path("bridge-args.log");
    common::write_executable(
        &fx_bridge.path("bin/rclone"),
        format!(
            "#!/bin/sh\n\
             pcomm=$(cat \"/proc/$PPID/comm\" 2>/dev/null || true)\n\
             if [ \"$pcomm\" = holo ] && [ \"$1\" = serve ] && [ \"$2\" = restic ]; then\n\
               printf '%s\\n' \"$*\" >> \"{}\"\n\
               exec \"{}\" --config \"{}\" serve restic --stdio copy:foo\n\
             fi\n\
             exec \"{}\" \"$@\"\n",
            bridge_args_log.display(),
            rclone_bin().display(),
            bad_conf.display(),
            rclone_bin().display()
        ),
    );
    let bridge_out = fx_bridge
        .remote_create_at(FIRST_RUN)
        .args(["-v", "--live"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .output()
        .unwrap();
    let bridge_err = String::from_utf8_lossy(&bridge_out.stderr);
    assert_eq!(bridge_out.status.code(), Some(1), "{bridge_err}");
    let logged_bridge_args = fs::read_to_string(&bridge_args_log).unwrap();
    assert!(
        logged_bridge_args.contains("serve restic --stdio --b2-hard-delete "),
        "expected unconditional --b2-hard-delete on bridge: {logged_bridge_args}"
    );
    assert!(
        bridge_err
            .contains("failed to get bearer token using configured command (output redacted)"),
        "expected redacted bridge bearer error: {bridge_err}"
    );
    for secret in [
        "BRIDGE-LINE1",
        "BRIDGE-JSON-TOK",
        "BRIDGE-WARN-TOK",
        "BRIDGE-FATAL-TOK",
        "BRIDGE-LAST-TOK",
        "bridge-tok",
    ] {
        assert!(
            !bridge_err.contains(secret),
            "bridge bearer secret `{secret}` leaked in `-v`: {bridge_err}"
        );
    }
}

#[test]
fn rclone_dump_env_vars_are_stripped_and_http_403_preserves_cause_and_hint() {
    let fx = Fixture::new();
    fx.write(
        "rclone.conf",
        "[copy]\ntype = webdav\nurl = https://127.0.0.1:1/dav/URL_SECRET_77\nheaders = X-Api-Key,KEYSECRET99\n",
    );
    for (var, val) in [
        ("RCLONE_DUMP", "headers"),
        ("RCLONE_DUMP", "requests"),
        ("RCLONE_DUMP", "auth"),
        ("RCLONE_DUMP_HEADERS", "true"),
        ("RCLONE_DUMP_BODIES", "true"),
        ("RCLONE_VERBOSE", "2"),
        ("RCLONE_LOG_LEVEL", "DEBUG"),
    ] {
        let out = fx
            .remote()
            .env(var, val)
            .args(["-v", "backup", "ls", "--remote"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{var}={val}: {err}");
        assert!(
            !err.contains("URL_SECRET_77") && !err.contains("KEYSECRET99"),
            "{var}={val} leaked backend credentials: {err}"
        );
        assert!(
            !err.contains("DEBUG :"),
            "{var}={val} emitted rclone debug output instead of being stripped: {err}"
        );
    }

    // Scheme-relative URL with port 4010 must NOT misclassify as auth error.
    fx.write(
        "rclone.conf",
        "[copy]\ntype = webdav\nurl = //127.0.0.1:4010/dav\n",
    );
    let bad_scheme = fx
        .remote()
        .args(["backup", "ls", "--remote"])
        .output()
        .unwrap();
    let bad_scheme_err = String::from_utf8_lossy(&bad_scheme.stderr);
    assert_eq!(bad_scheme.status.code(), Some(1), "{bad_scheme_err}");
    assert!(
        bad_scheme_err.contains("invalid remote configuration")
            && !bad_scheme_err.contains("authentication or permission denied"),
        "misclassified //127.0.0.1:4010/dav: {bad_scheme_err}"
    );

    assert_upload_http_403_preserves_auth_cause_and_verbose_hint();
}

fn assert_upload_http_403_preserves_auth_cause_and_verbose_hint() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        for mut sock in listener.incoming().take(8).flatten() {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf);
            let _ = sock.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let fx_up = Fixture::new();
    fx_up.app("alpha");
    fx_up.create_at(FIRST_RUN).assert().success();
    fx_up.write(
        "rclone.conf",
        &format!("[copy]\ntype = webdav\nurl = http://127.0.0.1:{port}/dav\n"),
    );
    let up = fx_up.remote().args(["backup", "upload"]).output().unwrap();
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    drop(server);
    let up_err = String::from_utf8_lossy(&up.stderr);
    assert_eq!(up.status.code(), Some(1), "{up_err}");
    assert!(
        up_err.contains("authentication or permission denied"),
        "missing auth cause after double sanitize: {up_err}"
    );
    assert!(
        up_err.contains("run with -v to see every restic message"),
        "missing `-v` hint after double sanitize: {up_err}"
    );
}

fn assert_webdav_url_redacted(fx: &Fixture, url: &str, forbidden: &[&str]) {
    fx.write(
        "rclone.conf",
        &format!("[copy]\ntype = webdav\nurl = {url}\n"),
    );
    for args in [
        &["backup", "ls", "--remote"][..],
        &["-v", "backup", "ls", "--remote"][..],
    ] {
        let out = fx.remote().args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{url}: {err}");
        assert!(
            err.contains("Failed to create file system"),
            "expected rclone backend diagnostic for `{url}` ({args:?}): {err}"
        );
        for secret in forbidden {
            assert!(
                !err.contains(secret),
                "secret `{secret}` leaked for `{url}` ({args:?}): {err}"
            );
        }
    }
}

fn damage_remote_first_run_bytes_tag(fx: &Fixture) -> String {
    let snaps: serde_json::Value =
        serde_json::from_str(&fx.restic_raw(&fx.remote_repo("host"), &["snapshots", "--json"]))
            .unwrap();
    let first_cfg = snaps
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            let tags = s["tags"].as_array().unwrap();
            tags.iter().any(|t| t == "kind:config")
                && tags.iter().any(|t| t == &format!("run:{FIRST_RUN}"))
        })
        .unwrap();
    let first_remote_id = first_cfg["id"].as_str().unwrap();
    let old_bytes = first_cfg["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|t| t.as_str().filter(|s| s.starts_with("bytes:")))
        .unwrap();
    fx.restic_raw(
        &fx.remote_repo("host"),
        &[
            "tag",
            first_remote_id,
            "--remove",
            old_bytes,
            "--add",
            "bytes:999999999",
        ],
    );
    // Return the exact post-retag snapshot ID so assertions prove it was never forgotten.
    find_run_config_snapshot_id(fx, &fx.remote_repo("host"), FIRST_RUN)
}

#[test]
fn manifest_verification_error_refuses_destructive_remote_tag_repair() {
    // Variant 1: local manifest dump failure on SECOND_RUN refuses remote tag repair on FIRST_RUN.
    let fx_local = seed_two_mirrored_two_app_runs();
    let damaged_local_case_id = damage_remote_first_run_bytes_tag(&fx_local);
    let second_local_cfg =
        find_run_config_snapshot_id(&fx_local, &fx_local.local_repo(), SECOND_RUN);
    let wrapper1 =
        write_fail_once_dump_wrapper(&fx_local, &second_local_cfg, "fail-second-local-repair");
    let up1 = fx_local
        .remote()
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up1_err = String::from_utf8_lossy(&up1.stderr);
    fs::remove_file(&wrapper1).unwrap();
    assert_eq!(up1.status.code(), Some(1), "{up1_err}");
    assert!(
        up1_err.contains("refusing to repair remote config snapshot"),
        "{up1_err}"
    );
    assert_eq!(
        find_run_config_snapshot_id(&fx_local, &fx_local.remote_repo("host"), FIRST_RUN),
        damaged_local_case_id
    );

    // Variant 2 (Codex R14 B1): remote manifest dump failure on SECOND_RUN also
    // refuses destructive remote tag repair on FIRST_RUN, keeping the exact snapshot ID.
    let fx_remote = seed_two_mirrored_two_app_runs();
    let damaged_remote_case_id = damage_remote_first_run_bytes_tag(&fx_remote);
    let second_remote_cfg =
        find_run_config_snapshot_id(&fx_remote, &fx_remote.remote_repo("host"), SECOND_RUN);
    let wrapper2 =
        write_fail_once_dump_wrapper(&fx_remote, &second_remote_cfg, "fail-second-remote-repair");
    let up2 = fx_remote
        .remote()
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let up2_err = String::from_utf8_lossy(&up2.stderr);
    fs::remove_file(&wrapper2).unwrap();
    assert_eq!(up2.status.code(), Some(1), "{up2_err}");
    assert!(
        up2_err.contains("refusing to repair remote config snapshot"),
        "{up2_err}"
    );
    assert_eq!(
        find_run_config_snapshot_id(&fx_remote, &fx_remote.remote_repo("host"), FIRST_RUN),
        damaged_remote_case_id
    );
}

#[test]
fn remote_tag_repair_reuses_pre_verified_remote_manifests_without_second_dump() {
    // Codex R15 B2: two mirrored runs with FIRST_RUN's remote `bytes:` tag damaged
    // and a wrapper that fails the 2nd remote manifest dump of unchanged SECOND_RUN.
    // Reusing pre-repair verified manifests by snapshot ID dumps SECOND_RUN once,
    // so repair and expiry succeed cleanly without a post-repair verification failure.
    let fx = seed_two_mirrored_two_app_runs();
    let _damaged_id = damage_remote_first_run_bytes_tag(&fx);
    let second_remote_cfg = find_run_config_snapshot_id(&fx, &fx.remote_repo("host"), SECOND_RUN);
    let hits = fx.path("second-remote-dump-hits");
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {second_remote_cfg} /manifest.toml \"*)\n\
                 echo x >> \"{}\"\n\
                 if [ \"$(wc -l < \"{}\")\" -eq 2 ]; then\n\
                   echo 'simulated second remote dump failure' >&2\n\
                   exit 1\n\
                 fi ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            hits.display(),
            hits.display(),
            restic_bin().display()
        ),
    );
    let up = fx.remote().args(["backup", "upload"]).output().unwrap();
    let up_err = String::from_utf8_lossy(&up.stderr);
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(up.status.code(), Some(0), "{up_err}");
    assert_eq!(fs::read_to_string(&hits).unwrap().lines().count(), 1);
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
    fx.remote()
        .args(["backup", "show", SECOND_RUN, "--remote", "--json"])
        .assert()
        .success();

    // Codex R16 C1: if SECOND_RUN lost only its local config snapshot (interrupted
    // local expiry leaving local app snapshots), remote manifest caching must still
    // apply so SECOND_RUN's remote manifest is dumped only once across confirmation,
    // pre-repair verification, and final expiry.
    let fx2 = seed_two_mirrored_two_app_runs();
    let _damaged_id2 = damage_remote_first_run_bytes_tag(&fx2);
    let second_local_cfg = find_run_config_snapshot_id(&fx2, &fx2.local_repo(), SECOND_RUN);
    fx2.restic_raw(&fx2.local_repo(), &["forget", &second_local_cfg]);
    let second_remote_cfg2 =
        find_run_config_snapshot_id(&fx2, &fx2.remote_repo("host"), SECOND_RUN);
    let hits2 = fx2.path("second-remote-dump-hits-c1");
    let wrapper2 = fx2.path("bin/restic");
    common::write_executable(
        &wrapper2,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" dump \"*\" {second_remote_cfg2} /manifest.toml \"*)\n\
                 echo x >> \"{}\"\n\
                 if [ \"$(wc -l < \"{}\")\" -eq 2 ]; then\n\
                   echo 'simulated second remote dump failure' >&2\n\
                   exit 1\n\
                 fi ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            hits2.display(),
            hits2.display(),
            restic_bin().display()
        ),
    );
    let up2 = fx2.remote().args(["backup", "upload"]).output().unwrap();
    let orphan_err = String::from_utf8_lossy(&up2.stderr);
    fs::remove_file(&wrapper2).unwrap();
    assert_eq!(up2.status.code(), Some(0), "{orphan_err}");
    assert_eq!(fs::read_to_string(&hits2).unwrap().lines().count(), 1);
}

#[test]
fn inaccessible_local_repo_fails_upload_without_deleting_conflicting_remote() {
    let fx1 = Fixture::new();
    fx1.remote_create_at(FIRST_RUN).assert().success();
    fx1.remote_create_at(SECOND_RUN)
        .env("HOLO_BACKUP_KEEP_REMOTE", "5")
        .assert()
        .success();

    let fx2 = Fixture::new();
    fx2.app("alpha");
    fx2.create_at(FIRST_RUN).assert().success();
    fx2.write(
        "rclone.conf",
        &format!(
            "[copy]\ntype = alias\nremote = {}/remote\n",
            fx1.path("").display()
        ),
    );

    // Remove traversal permission from fx2's backup_dir so `backup_dir/repo` is
    // inaccessible (EACCES) rather than confirmed absent.
    let backups_dir = fx2.path("backups");
    fs::set_permissions(&backups_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let out = fx2
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    fs::set_permissions(&backups_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        !stderr.contains("no local runs of host"),
        "EACCES was misclassified as absent local repo: {stderr}"
    );
    // Remote FIRST_RUN must NOT have been expired.
    fx1.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .success();
}

#[test]
fn upload_with_missing_local_repo_still_applies_remote_retention() {
    let fx = seed_two_mirrored_two_app_runs();
    fs::remove_dir_all(fx.local_repo()).unwrap();

    let out = fx
        .remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .args(["backup", "upload"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("no local runs of host"),
        "expected missing-local note: {stderr}"
    );
    assert!(
        stderr.contains(&format!("removed run {FIRST_RUN} from the remote")),
        "expected FIRST_RUN expired remotely: {stderr}"
    );
    fx.remote()
        .args(["backup", "show", FIRST_RUN, "--remote", "--json"])
        .assert()
        .code(1);
    fx.remote()
        .args(["backup", "show", SECOND_RUN, "--remote", "--json"])
        .assert()
        .success();
}

#[test]
fn mutable_backup_fails_closed_on_newline_exclusion_and_restart_failure_forgets_snapshot() {
    // 1. Live/stopped mode must fail closed BEFORE Restic runs when an excluded
    // path contains a literal newline so excluded bytes are never written and
    // kept siblings cannot be swallowed by a pre-walk wildcard.
    let fx = Fixture::new();
    fx.app("alpha");
    fs::write(fx.path("apps/alpha/a\nb"), "SECRET-EXCLUDED-NEWLINE").unwrap();
    fx.write("stack/alpha/backup.toml", "exclude = [\"a[[:space:]]b\"]\n");
    fx.create_at(FIRST_RUN)
        .arg("--live")
        .env("HOLO_TEST_RACE_FILE", "aXb:precious-sibling")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("containing a newline"));
    let snaps: Vec<serde_json::Value> = serde_json::from_str(&fx.restic_raw(
        &fx.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps.is_empty(),
        "newline exclusion failure must write zero app snapshots: {snaps:?}"
    );

    // 2. When container restart fails after Restic wrote an app snapshot, holo
    // must forget that uncommitted app snapshot reference (including when
    // SIGTERM arrives during the failing restart, exiting 130).
    let fx2 = stop_fixture();
    fx2.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    fx2.create_at(FIRST_RUN)
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:raced-secret")
        .env("FAKE_START_FAIL", "aa")
        .assert()
        .code(1);
    let snaps2: Vec<serde_json::Value> = serde_json::from_str(&fx2.restic_raw(
        &fx2.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps2.is_empty(),
        "restart failure must forget uncommitted app snapshot: {snaps2:?}"
    );

    // 3. Same restart failure with SIGTERM arriving during `docker start`:
    // cleanup forget must still run after the first caught signal before exit 130.
    let fx3 = stop_fixture();
    fx3.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    fx3.create_at(FIRST_RUN)
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:raced-secret")
        .env("FAKE_START_FAIL", "aa")
        .env("FAKE_TERM_ON_START", "aa")
        .assert()
        .code(130);
    let snaps3: Vec<serde_json::Value> = serde_json::from_str(&fx3.restic_raw(
        &fx3.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps3.is_empty(),
        "interrupted restart failure must forget uncommitted app snapshot: {snaps3:?}"
    );
}

fn assert_local_prune_pending_without_pruning(fx: &Fixture, prune_log: &Path) {
    let state = fs::read_to_string(fx.path("config/backup-state.toml")).unwrap();
    assert!(
        state
            .lines()
            .any(|line| line.trim() == "local_prune_pending = true"),
        "expected exact `local_prune_pending = true` in backup-state.toml:\n{state}"
    );
    assert!(
        !prune_log.exists(),
        "exit 130 must never run restic prune or forget --prune: {:?}",
        fs::read_to_string(prune_log).ok()
    );
}

#[test]
fn interrupted_exit3_and_helper_error_after_restart_forget_app_snapshots() {
    // 1. Exit 3 (non-vanished read error) with SIGTERM during a *successful*
    // container restart must still forget the partial app snapshot before exit 130.
    let fx4 = stop_fixture();
    fx4.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    let unreadable = fx4.path("apps/alpha/unreadable.db");
    fs::write(&unreadable, "db-bytes").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let exit4 = fx4.path("backup-exit-4");
    let prune4 = fx4.path("prune-log-4");
    let wrapper4 = fx4.path("bin/restic");
    common::write_executable(
        &wrapper4,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" prune \"*|*\" --prune \"*) echo \"$*\" >> \"{}\" ;;\n\
               *\" backup \"*)\n\
                 \"{}\" \"$@\"\n\
                 rc=$?\n\
                 echo \"$rc\" > \"{}\"\n\
                 exit \"$rc\" ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            prune4.display(),
            restic_bin().display(),
            exit4.display(),
            restic_bin().display()
        ),
    );
    let out4 = fx4
        .create_at(FIRST_RUN)
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:raced-secret")
        .env("FAKE_TERM_ON_START", "aa")
        .output()
        .unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&wrapper4).unwrap();
    assert_eq!(
        out4.status.code(),
        Some(130),
        "{}",
        String::from_utf8_lossy(&out4.stderr)
    );
    assert_eq!(fs::read_to_string(&exit4).unwrap().trim(), "3");
    let snaps4: Vec<serde_json::Value> = serde_json::from_str(&fx4.restic_raw(
        &fx4.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps4.is_empty(),
        "interrupted exit-3 backup after successful restart must forget partial snapshot: {snaps4:?}"
    );
    assert_local_prune_pending_without_pruning(&fx4, &prune4);

    // 2. Helper error after Restic already wrote an app snapshot, followed by a
    // successful container restart interrupted by SIGTERM, must also forget the
    // stray snapshot before exit 130 (`(Err, Ok)` arm).
    let fx5 = stop_fixture();
    fx5.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    let exit5 = fx5.path("backup-exit-5");
    let prune5 = fx5.path("prune-log-5");
    let wrapper5 = fx5.path("bin/restic");
    common::write_executable(
        &wrapper5,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" prune \"*|*\" --prune \"*) echo \"$*\" >> \"{}\" ;;\n\
               *\" backup \"*)\n\
                 \"{}\" \"$@\"\n\
                 echo \"$?\" > \"{}\"\n\
                 echo 'simulated late helper failure' >&2\n\
                 exit 1 ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            prune5.display(),
            restic_bin().display(),
            exit5.display(),
            restic_bin().display()
        ),
    );
    let out5 = fx5
        .create_at(FIRST_RUN)
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:raced-secret")
        .env("FAKE_TERM_ON_START", "aa")
        .output()
        .unwrap();
    fs::remove_file(&wrapper5).unwrap();
    assert_eq!(
        out5.status.code(),
        Some(130),
        "{}",
        String::from_utf8_lossy(&out5.stderr)
    );
    assert_eq!(fs::read_to_string(&exit5).unwrap().trim(), "0");
    let snaps5: Vec<serde_json::Value> = serde_json::from_str(&fx5.restic_raw(
        &fx5.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps5.is_empty(),
        "interrupted helper error after successful restart must forget stray snapshot: {snaps5:?}"
    );
    assert_local_prune_pending_without_pruning(&fx5, &prune5);
}

#[test]
fn interrupted_missing_summary_forgets_app_snapshot() {
    // Restic writes an app snapshot (with a raced excluded file), helper stdout
    // omits the JSON summary so snapshot_id is None, and SIGTERM arrives during
    // a successful restart: holo must still forget the matching snapshot before
    // exiting 130 without pruning.
    let fx = stop_fixture();
    fx.write("stack/alpha/backup.toml", "exclude = [\"*.tmp\"]\n");
    let exit_log = fx.path("backup-exit-missing-summary");
    let prune_log = fx.path("prune-log-missing-summary");
    let wrapper = fx.path("bin/restic");
    common::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
               *\" prune \"*|*\" --prune \"*) echo \"$*\" >> \"{}\" ;;\n\
               *\" backup \"*)\n\
                 \"{}\" \"$@\" >/dev/null\n\
                 rc=$?\n\
                 echo \"$rc\" > \"{}\"\n\
                 exit \"$rc\" ;;\n\
             esac\n\
             exec \"{}\" \"$@\"\n",
            prune_log.display(),
            restic_bin().display(),
            exit_log.display(),
            restic_bin().display()
        ),
    );
    let out = fx
        .create_at(FIRST_RUN)
        .env("HOLO_TEST_RACE_FILE", "omit.tmp:raced-secret")
        .env("FAKE_TERM_ON_START", "aa")
        .output()
        .unwrap();
    fs::remove_file(&wrapper).unwrap();
    assert_eq!(
        out.status.code(),
        Some(130),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&exit_log).unwrap().trim(), "0");
    let snaps: Vec<serde_json::Value> = serde_json::from_str(&fx.restic_raw(
        &fx.local_repo(),
        &["snapshots", "--json", "--tag", "kind:app"],
    ))
    .unwrap();
    assert!(
        snaps.is_empty(),
        "interrupted backup without JSON summary must forget uncommitted snapshot: {snaps:?}"
    );
    assert_local_prune_pending_without_pruning(&fx, &prune_log);
}

#[test]
fn expected_backup_target_env_cancels_child_commands_on_mismatch() {
    use holo_backup::overview::{EXPECTED_TARGET_ENV, ExpectedBackupTarget};

    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN).assert().success();

    let wrong_remote = ExpectedBackupTarget::Remote(Some("copy:other/host/repo".into()))
        .encode()
        .unwrap();
    let matching_remote = ExpectedBackupTarget::Remote(Some("copy:servers/host/repo".into()))
        .encode()
        .unwrap();
    let local_target = ExpectedBackupTarget::Local {
        folder: Some(fx.local_repo()),
        host: Some("host".into()),
    }
    .encode()
    .unwrap();

    // Every remote run action cancels before touching the repository when the
    // child's loaded config resolves to a different remote than bound.
    for args in [
        &["backup", "rm", "--remote", FIRST_RUN][..],
        &["backup", "show", "--remote", FIRST_RUN][..],
        &["backup", "verify", "--remote"][..],
        &["restore", "--remote", "--dry-run", FIRST_RUN][..],
    ] {
        fx.remote()
            .env(EXPECTED_TARGET_ENV, &wrong_remote)
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("backup repository changed"));
    }

    // Local-bound `backup rm` cancels when `backup_keep_local` flips to 0
    // (which would otherwise redirect unflagged `backup rm` to the remote).
    fx.remote()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env(EXPECTED_TARGET_ENV, &local_target)
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("backup repository changed"));

    // Malformed env value fails closed before modifying the repository.
    fx.remote()
        .env(EXPECTED_TARGET_ENV, "not-valid-json")
        .args(["backup", "rm", "--remote", FIRST_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "invalid HOLO_EXPECTED_BACKUP_TARGET",
        ));

    // Remote FIRST_RUN survived every cancelled attempt and succeeds once the
    // bound target matches the child's resolved repository.
    fx.remote()
        .env(EXPECTED_TARGET_ENV, &matching_remote)
        .args(["backup", "show", "--remote", FIRST_RUN])
        .assert()
        .success();
    fx.remote()
        .env(EXPECTED_TARGET_ENV, &matching_remote)
        .args(["backup", "rm", "--remote", FIRST_RUN])
        .assert()
        .success();
    fx.remote()
        .args(["backup", "show", "--remote", FIRST_RUN])
        .assert()
        .code(1);
}

#[test]
fn expected_backup_target_cancels_restore_before_prepare() {
    use holo_backup::overview::{EXPECTED_TARGET_ENV, ExpectedBackupTarget};

    // Leave a pending `backup-stopped` journal so any call to `prepare` would
    // run `stops::recover` (logging "recovering containers" and calling `docker`).
    // Both a mismatched `--remote` restore (non-dry-run) and an explicit `--repo`
    // restore must cancel BEFORE `prepare` or any Restic/Docker invocation.
    let fx = stop_fixture();
    fx.create_at(FIRST_RUN)
        .env("FAKE_STOP_FAIL", "aa")
        .env("FAKE_START_FAIL", "bb")
        .assert()
        .code(1);
    assert!(fx.path("config/backup-stopped").is_file());

    let probe_log = fx.path("probe-calls.log");
    for (name, target_bin) in [
        ("restic", restic_bin().to_path_buf()),
        ("docker", fake_bin().join("docker")),
    ] {
        common::write_executable(
            &fx.path(&format!("bin/{name}")),
            format!(
                "#!/bin/sh\necho \"{name} $*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
                probe_log.display(),
                target_bin.display()
            ),
        );
    }

    let wrong_remote = ExpectedBackupTarget::Remote(Some("copy:other/host/repo".into()))
        .encode()
        .unwrap();
    fx.remote()
        .env(EXPECTED_TARGET_ENV, &wrong_remote)
        .args(["restore", "--remote", FIRST_RUN])
        .assert()
        .code(1)
        .stderr(
            predicate::str::contains("backup repository changed")
                .and(predicate::str::contains("recovering containers").not()),
        );
    assert!(fx.path("config/backup-stopped").is_file());
    assert!(
        !probe_log.exists(),
        "restore mismatch ran subprocesses before cancelling: {:?}",
        fs::read_to_string(&probe_log).ok()
    );

    fx.holo()
        .env(EXPECTED_TARGET_ENV, &wrong_remote)
        .args([
            "restore",
            "--repo",
            &fx.local_repo().display().to_string(),
            FIRST_RUN,
        ])
        .assert()
        .code(1)
        .stderr(
            predicate::str::contains("cannot combine --repo with HOLO_EXPECTED_BACKUP_TARGET")
                .and(predicate::str::contains("recovering containers").not()),
        );
    assert!(fx.path("config/backup-stopped").is_file());
    assert!(
        !probe_log.exists(),
        "restore --repo with expected target ran subprocesses before cancelling: {:?}",
        fs::read_to_string(&probe_log).ok()
    );
}

#[test]
fn expected_backup_target_env_never_leaks_to_subprocesses() {
    use holo_backup::overview::{EXPECTED_TARGET_ENV, ExpectedBackupTarget};

    let fx = Fixture::new();
    fx.app("alpha");
    fx.remote_create_at(FIRST_RUN).assert().success();
    let btrfs_state = fx.path("btrfs-state");
    fs::write(
        &btrfs_state,
        format!("root {}\n", fx.path("apps").display()),
    )
    .unwrap();
    let leak_log = fx.path("env-leaks.log");
    let seen_log = fx.path("seen-bins.log");
    let matching_remote = ExpectedBackupTarget::Remote(Some("copy:servers/host/repo".into()))
        .encode()
        .unwrap();
    for (name, target_bin) in [
        ("restic", restic_bin().to_path_buf()),
        ("rclone", rclone_bin().to_path_buf()),
        ("docker", fake_bin().join("docker")),
    ] {
        common::write_executable(
            &fx.path(&format!("bin/{name}")),
            format!(
                "#!/bin/sh\n\
                 echo \"{name} $1\" >> \"{}\"\n\
                 if [ -n \"${{{EXPECTED_TARGET_ENV}+x}}\" ]; then\n\
                   echo \"{name} $*\" >> \"{}\"\n\
                 fi\n\
                 exec \"{}\" \"$@\"\n",
                seen_log.display(),
                leak_log.display(),
                target_bin.display()
            ),
        );
    }

    // Non-dry-run bound restore on simulated btrfs exercises `docker compose`
    // and `docker context` via `holo-docker-core::exec` as well as `rclone`
    // and `restic`.
    fx.remote()
        .env(EXPECTED_TARGET_ENV, &matching_remote)
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .args(["restore", "--remote", FIRST_RUN, "alpha"])
        .assert()
        .success();
    fx.remote()
        .env(EXPECTED_TARGET_ENV, &matching_remote)
        .args(["backup", "rm", "--remote", FIRST_RUN])
        .assert()
        .success();
    let seen = fs::read_to_string(&seen_log).unwrap();
    for expected_call in ["restic version", "rclone config", "docker compose"] {
        assert!(
            seen.lines().any(|line| line == expected_call),
            "expected `{expected_call}` to be exercised during bound actions:\n{seen}"
        );
    }
    assert!(
        !leak_log.exists(),
        "{EXPECTED_TARGET_ENV} leaked to subprocesses: {:?}",
        fs::read_to_string(&leak_log).ok()
    );
}

#[test]
fn stop_failure_leaving_pending_journal_aborts_without_publishing() {
    let fx = stop_fixture();
    fx.app("beta");
    // `bb` stops first, `aa` fails `docker stop`, and Drop's rollback `docker
    // start bb` also fails, leaving `backup-stopped` pending. The run must
    // abort immediately instead of backing up `beta` or publishing `kind:config`.
    fx.create_at(FIRST_RUN)
        .env("FAKE_STOP_FAIL", "aa")
        .env("FAKE_START_FAIL", "bb")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "containers stopped for this app could not all be started again",
        ));

    assert!(
        fx.path("config/backup-stopped").is_file(),
        "backup-stopped journal must stay on disk for recovery"
    );
    let ls: serde_json::Value = serde_json::from_slice(
        &fx.holo()
            .args(["backup", "ls", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(
        ls["runs"].as_array().unwrap().len(),
        0,
        "aborted run must not publish kind:config or back up beta: {ls}"
    );
}

#[test]
fn restore_start_hint_omits_disabled_services_and_disabled_stacks() {
    let fx = Fixture::new();
    let root = fx.0.root().display();
    fx.write(
        "config/config.toml",
        &format!(
            "hostname = \"host\"\n\
             data_dir = \"{root}/apps\"\n\
             backup_dir = \"{root}/backups\"\n\
             [stacks]\n\
             apps = \"{root}/apps-stack\"\n\
             media = \"{root}/stack\"\n\
             paused = \"{root}/paused\"\n"
        ),
    );
    fx.write("apps-stack/.holo-stack", "");
    fx.write("apps-stack/alpha/compose.yml", "services: {}\n");
    fx.write("apps/alpha/data.txt", "alpha data\n");
    fx.app("beta");
    fx.app("delta");
    fx.write("stack/beta/.disabled", "");
    fx.write("paused/.holo-stack", "");
    fx.write("paused/.disabled", "");
    fx.write("paused/gamma/compose.yml", "services: {}\n");
    fx.write("apps/gamma/data.txt", "gamma data\n");

    fx.create_at(FIRST_RUN).assert().success();

    // Disabled service and disabled stack print no `holo docker up` hint.
    for app in ["beta", "gamma"] {
        let err = run_restore_stderr(&fx, &["restore", "latest", app, "--apps", "--discard-old"]);
        assert!(
            !err.contains("holo docker up"),
            "disabled `{app}` must not produce a start hint:\n{err}"
        );
    }

    // Mixed restore preserves stack/app order and omits disabled stacks/services.
    let err_mixed = run_restore_stderr(
        &fx,
        &[
            "restore",
            "latest",
            "delta",
            "alpha",
            "beta",
            "gamma",
            "--apps",
            "--discard-old",
        ],
    );
    assert_single_hint(
        &err_mixed,
        "run `holo docker up apps media` to start alpha, delta",
    );

    // Running container binding alpha restarts and prints no `holo docker up` hint.
    fx.write("running", "aa\n");
    fx.write(
        "inspected",
        &format!(
            "{}\n",
            container_line(
                "aa",
                "alpha-ctr",
                &serde_json::json!([{"Type": "bind", "Source": fx.path("apps/alpha"), "RW": true}]),
                "default",
                None,
            )
        ),
    );
    let err_restarted = run_restore_stderr(
        &fx,
        &["restore", "latest", "alpha", "--apps", "--discard-old"],
    );
    assert!(
        !err_restarted.contains("holo docker up"),
        "restarted container must not produce a start hint:\n{err_restarted}"
    );
    fx.write("running", "");
    fx.write("inspected", "");

    // Config-written restore prints Hint::Deploy regardless of disabled apps.
    let cfg = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    fx.write(
        "config/config.toml",
        &format!("backup_keep_local = 5\n{cfg}"),
    );
    let err_deploy = run_restore_stderr(
        &fx,
        &["restore", "latest", "--overwrite-config", "--discard-old"],
    );
    assert_single_hint(
        &err_deploy,
        "run `holo docker up` when ready to deploy the restored stacks",
    );
}

fn run_restore_stderr(fx: &Fixture, args: &[&str]) -> String {
    let out = fx.holo().args(args).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    err
}

fn assert_single_hint(stderr: &str, expected: &str) {
    let hint_lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("holo docker up"))
        .collect();
    assert_eq!(
        hint_lines.len(),
        1,
        "expected exactly one hint line:\n{stderr}"
    );
    assert!(
        hint_lines[0].trim_end().ends_with(expected),
        "expected line ending with `{expected}`, got `{}`",
        hint_lines[0]
    );
}

#[test]
fn restore_dry_run_prints_plan_with_sizes_before_space_error_and_real_restore_writes_nothing() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.app("big");
    fs::write(fx.path("apps/alpha/data.txt"), vec![b'a'; 4096]).unwrap();
    fs::write(fx.path("apps/beta/data.txt"), vec![b'b'; 4096]).unwrap();
    fs::write(fx.path("apps/big/data.txt"), vec![b'x'; 12_288]).unwrap();
    fx.create_at(FIRST_RUN).assert().success();

    // Combined apps exceed free space, though each fits individually.
    let combined_err = run_failing_restore(
        &fx,
        "6000",
        &["restore", "latest", "alpha", "beta", "--apps", "--dry-run"],
    );
    assert_plan_before_space_error(&combined_err, &["restore alpha (", "restore beta ("]);
    assert!(
        combined_err.contains("restore one app at a time with --discard-old")
            && !combined_err.contains("--config"),
        "{combined_err}"
    );

    // One live app alone exceeds free space alongside a smaller app.
    let big_err = run_failing_restore(
        &fx,
        "6000",
        &["restore", "latest", "alpha", "big", "--apps", "--dry-run"],
    );
    assert_plan_before_space_error(&big_err, &["restore alpha (", "restore big (12.0 KiB)"]);
    assert!(
        big_err.contains("big (12.0 KiB) exceeds free space")
            && big_err.contains("restore other apps separately")
            && big_err.contains("move the live folder to another filesystem"),
        "{big_err}"
    );

    // Real restore fails before writing config, stacks, or live app data.
    let cfg = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    let modified_cfg = format!("backup_keep_local = 5\n{cfg}");
    fx.write("config/config.toml", &modified_cfg);
    fx.write(
        "stack/alpha/compose.yml",
        "# live stack sentinel\nservices: {}\n",
    );
    fx.write("apps/alpha/data.txt", "live app sentinel\n");
    let real_err = run_failing_restore(&fx, "10", &["restore", "latest", "--overwrite-config"]);
    assert!(
        real_err.contains("not enough free space in data_dir"),
        "{real_err}"
    );
    assert_eq!(
        fs::read_to_string(fx.path("config/config.toml")).unwrap(),
        modified_cfg,
        "real restore must fail on free space before writing config.toml"
    );
    assert_eq!(
        fs::read_to_string(fx.path("stack/alpha/compose.yml")).unwrap(),
        "# live stack sentinel\nservices: {}\n",
        "real restore must not touch stack files when space check fails"
    );
    assert_eq!(
        fs::read_to_string(fx.path("apps/alpha/data.txt")).unwrap(),
        "live app sentinel\n",
        "real restore must not touch live app data when space check fails"
    );
    let has_replaced = fs::read_dir(fx.path("config"))
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains(".replaced-"));
    assert!(
        !has_replaced,
        "real restore must not create config.toml.replaced-* when space check fails"
    );

    // Differing current `data_dir` or unregistered stacks require `--config` first.
    assert_config_first_space_hints(&fx);

    // Without live folders, hints omit `--discard-old` and live-folder advice.
    assert_absent_live_space_hints(&fx);
}

fn assert_config_first_space_hints(fx: &Fixture) {
    let root = fx.0.root().display();
    let orig_cfg = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    let other_apps = fx.path("other-apps");
    fs::create_dir_all(&other_apps).unwrap();
    // Same registered stack, different current `data_dir`: full preview plans
    // against archived `data_dir`, so per-app restores need `--config` first.
    fx.write(
        "config/config.toml",
        &format!(
            "hostname = \"host\"\n\
             data_dir = \"{root}/other-apps\"\n\
             backup_dir = \"{root}/backups\"\n\
             [stacks]\n\
             media = \"{root}/stack\"\n"
        ),
    );
    let diff_dir = run_failing_restore(
        fx,
        "6000",
        &["restore", "latest", "--overwrite-config", "--dry-run"],
    );
    assert!(
        diff_dir.contains("restore config first with --config"),
        "differing data_dir must require --config first:\n{diff_dir}"
    );

    // Same `data_dir`, unregistered stack: per-app restores also need `--config` first.
    fx.write(
        "config/config.toml",
        &format!(
            "hostname = \"host\"\n\
             data_dir = \"{root}/apps\"\n\
             backup_dir = \"{root}/backups\"\n"
        ),
    );
    let unregistered = run_failing_restore(
        fx,
        "6000",
        &["restore", "latest", "--overwrite-config", "--dry-run"],
    );
    assert!(
        unregistered.contains("restore config first with --config"),
        "unregistered stack must require --config first:\n{unregistered}"
    );
    fx.write("config/config.toml", &orig_cfg);
}

fn assert_absent_live_space_hints(fx: &Fixture) {
    for app in ["alpha", "beta", "big"] {
        fs::remove_dir_all(fx.path(&format!("apps/{app}"))).unwrap();
    }
    let no_live_combined = run_failing_restore(
        fx,
        "6000",
        &["restore", "latest", "alpha", "beta", "--apps", "--dry-run"],
    );
    assert!(
        no_live_combined.contains("free space in data_dir first")
            && !no_live_combined.contains("--discard-old"),
        "{no_live_combined}"
    );
    let no_live_big = run_failing_restore(
        fx,
        "6000",
        &["restore", "latest", "big", "--apps", "--dry-run"],
    );
    assert!(
        no_live_big.contains("big (12.0 KiB) exceeds free space")
            && no_live_big.contains("free space in data_dir first")
            && !no_live_big.contains("live folder"),
        "{no_live_big}"
    );
}

fn run_failing_restore(fx: &Fixture, free_space: &str, args: &[&str]) -> String {
    let out = fx
        .holo()
        .env("HOLO_TEST_FREE_SPACE", free_space)
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(1), "{err}");
    err
}

fn assert_plan_before_space_error(stderr: &str, plan_markers: &[&str]) {
    let err_pos = stderr.find("not enough free space in data_dir");
    assert!(err_pos.is_some(), "missing space error:\n{stderr}");
    let err_pos = err_pos.unwrap();
    for marker in plan_markers {
        let pos = stderr.find(marker);
        assert!(pos.is_some(), "missing `{marker}`:\n{stderr}");
        assert!(
            pos.unwrap() < err_pos,
            "`{marker}` appeared after error:\n{stderr}"
        );
    }
}

fn ls_all_json(fx: &Fixture) -> serde_json::Value {
    let out = fx
        .remote()
        .args(["backup", "ls", "--all", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn has_restore_wrapper(data_dir: &Path) -> bool {
    fs::read_dir(data_dir).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".restore-")
    })
}

fn write_btrfs_root_state(state: &Path, root: &Path, extra: &str) {
    fs::write(state, format!("root {}\n{extra}", root.display())).unwrap();
}

fn setup_seeded_plex_fixture(fx: &Fixture) -> (PathBuf, Vec<u8>, Vec<u8>, i64) {
    use rustix::fs::{AtFlags, Timespec, Timestamps, XattrFlags};
    use std::os::unix::fs::symlink;

    fx.write("stack/plex/compose.yml", "services: {}\n");
    fx.write("stack/plex/backup.toml", "exclude = [\"cache/\"]\n");
    fx.write("stack/zeroapp/compose.yml", "services: {}\n");
    fx.write("apps/zeroapp/unchanged.bin", &"Z".repeat(12 * 1024));
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/db"},
                    "volumes": [{
                        "type": "bind",
                        "source": fx.path("apps/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );

    let app = fx.path("apps/plex");
    fs::create_dir_all(app.join("config/db")).unwrap();
    fs::create_dir_all(app.join("become-dir")).unwrap();
    let unchanged_body = vec![b'U'; 16 * 1024];
    let mut zero_lead = vec![0_u8; 4096];
    zero_lead.extend_from_slice(b"tail-after-zeros");

    fs::write(app.join("unchanged.bin"), &unchanged_body).unwrap();
    fs::set_permissions(app.join("unchanged.bin"), fs::Permissions::from_mode(0o640)).unwrap();
    rustix::fs::lsetxattr(
        app.join("unchanged.bin"),
        "user.holo_test",
        b"xattr-ok",
        XattrFlags::empty(),
    )
    .unwrap();
    let fixed_time = Timespec {
        tv_sec: 1_735_787_045,
        tv_nsec: 0,
    };
    let set_time = |rel: &str| {
        rustix::fs::utimensat(
            rustix::fs::CWD,
            app.join(rel),
            &Timestamps {
                last_access: fixed_time,
                last_modification: fixed_time,
            },
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap();
    };
    set_time("unchanged.bin");
    fs::write(app.join("corrupt.bin"), b"expected-corrupt-body-1234").unwrap();
    set_time("corrupt.bin");
    fs::write(app.join("zero-lead.bin"), &zero_lead).unwrap();
    fs::write(app.join("become-dir/inside.txt"), b"from-dir").unwrap();
    symlink("unchanged.bin", app.join("become-link")).unwrap();
    fs::write(app.join("become-sock"), b"was-file").unwrap();
    fs::write(app.join("hl1.bin"), b"hardlink-data").unwrap();
    fs::hard_link(app.join("hl1.bin"), app.join("hl2.bin")).unwrap();
    fs::write(app.join("config/db/app.sqlite"), b"sqlite-data").unwrap();
    fs::write(app.join("extra.db"), b"extra-nocow").unwrap();
    fs::write(app.join("damaged.bin"), b"damaged-original").unwrap();

    fx.create_at(FIRST_RUN).assert().success();
    (app, unchanged_body, zero_lead, fixed_time.tv_sec)
}

fn mutate_seeded_plex_live_tree(
    app: &Path,
    zero_lead_len: usize,
    fixed_sec: i64,
) -> std::os::unix::net::UnixListener {
    use rustix::fs::{AtFlags, Timespec, Timestamps};
    use std::os::unix::net::UnixListener;

    let fixed_time = Timespec {
        tv_sec: fixed_sec,
        tv_nsec: 0,
    };
    fs::write(app.join("corrupt.bin"), b"MUTATED!-corrupt-body-1234").unwrap();
    rustix::fs::utimensat(
        rustix::fs::CWD,
        app.join("corrupt.bin"),
        &Timestamps {
            last_access: fixed_time,
            last_modification: fixed_time,
        },
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
    fs::write(app.join("zero-lead.bin"), vec![0x5a_u8; zero_lead_len]).unwrap();
    fs::remove_dir_all(app.join("become-dir")).unwrap();
    fs::write(app.join("become-dir"), b"now-a-file").unwrap();
    fs::remove_file(app.join("become-link")).unwrap();
    fs::create_dir_all(app.join("become-link")).unwrap();
    fs::write(app.join("become-link/stale.txt"), b"stale").unwrap();
    fs::remove_file(app.join("become-sock")).unwrap();
    let sock = UnixListener::bind(app.join("become-sock")).unwrap();
    fs::create_dir_all(app.join("cache")).unwrap();
    fs::write(app.join("cache/temp.bin"), b"excluded-live").unwrap();
    sock
}

#[test]
fn btrfs_reflink_restore_seeds_repairs_transitions_hardlinks_nocow_and_zero_delta() {
    let fx = Fixture::new();
    let (app, unchanged_body, zero_lead, fixed_sec) = setup_seeded_plex_fixture(&fx);
    let _sock = mutate_seeded_plex_live_tree(&app, zero_lead.len(), fixed_sec);

    let extra_tag = inode_tag(&app.join("extra.db"));
    let damaged_tag = inode_tag(&app.join("damaged.bin"));
    let state = fx.path("btrfs-state");
    write_btrfs_root_state(
        &state,
        &fx.path("apps"),
        &format!("nocow {extra_tag}\nfail_reflink {damaged_tag} EIO\n"),
    );

    // Ample-space seeded restore with forced verifyFile read error on zero-lead.bin.
    let ample = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .env("HOLO_TEST_CHMOD_SEEDED_FILE", "zero-lead.bin")
        .args(["restore", "latest", "plex", "--discard-old"])
        .output()
        .unwrap();
    let ample_err = String::from_utf8_lossy(&ample.stderr);
    assert!(ample.status.success(), "{ample_err}");
    assert!(
        ample_err.contains("seeding unchanged files from live folder")
            && ample_err.contains("reused ")
            && ample_err.contains("from live folder, restored "),
        "{ample_err}"
    );
    assert_seeded_restore_tree(
        &app,
        &state,
        &unchanged_body,
        b"expected-corrupt-body-1234",
        &zero_lead,
        fixed_sec,
    );
    assert_zero_delta_deferred_restore(&fx, &state);
}

fn assert_seeded_restore_tree(
    app: &Path,
    state: &Path,
    unchanged_body: &[u8],
    corrupt_body: &[u8],
    zero_lead: &[u8],
    expected_mtime: i64,
) {
    use std::os::unix::fs::MetadataExt as _;

    let u_meta = fs::symlink_metadata(app.join("unchanged.bin")).unwrap();
    let mut xbuf = [0_u8; 32];
    let xlen =
        rustix::fs::lgetxattr(app.join("unchanged.bin"), "user.holo_test", &mut xbuf).unwrap();
    assert_eq!(
        (u_meta.mode() & 0o777, u_meta.mtime(), &xbuf[..xlen]),
        (0o640, expected_mtime, &b"xattr-ok"[..])
    );
    for (rel, expected) in [
        ("unchanged.bin", unchanged_body),
        ("corrupt.bin", corrupt_body),
        ("zero-lead.bin", zero_lead),
        ("become-dir/inside.txt", &b"from-dir"[..]),
        ("become-sock", &b"was-file"[..]),
        ("damaged.bin", &b"damaged-original"[..]),
    ] {
        assert_eq!(fs::read(app.join(rel)).unwrap(), expected, "file {rel}");
    }
    assert!(
        fs::symlink_metadata(app.join("become-link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!app.join("cache/temp.bin").exists());
    let hl1 = fs::symlink_metadata(app.join("hl1.bin")).unwrap();
    let hl2 = fs::symlink_metadata(app.join("hl2.bin")).unwrap();
    assert_eq!((hl1.ino(), hl1.nlink()), (hl2.ino(), 2));
    let nocow = btrfs_state_inodes(state, "nocow");
    assert!(nocow.contains(&inode_tag(&app.join("config/db/app.sqlite"))));
}

fn assert_zero_delta_deferred_restore(fx: &Fixture, state: &Path) {
    let docker_log = fx.path("docker.log");
    let _ = fs::remove_file(&docker_log);
    let dry = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "40960")
        .args(["restore", "latest", "plex", "--dry-run"])
        .output()
        .unwrap();
    let dry_err = String::from_utf8_lossy(&dry.stderr);
    assert!(dry.status.success(), "{dry_err}");
    assert!(dry_err.contains("space unconfirmed for plex"), "{dry_err}");
    let logged = fs::read_to_string(&docker_log).unwrap_or_default();
    assert!(
        !logged.contains("run --rm"),
        "dry run must not start a helper container:\n{logged}"
    );

    let plex_low = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "40960")
        .args(["restore", "latest", "plex", "--discard-old"])
        .output()
        .unwrap();
    let plex_err = String::from_utf8_lossy(&plex_low.stderr);
    assert!(plex_low.status.success(), "{plex_err}");
    // Only the 11-byte `config/db/app.sqlite` inside `holo.btrfs.nocow` is unseeded.
    assert!(
        plex_err.contains("checking space needed after reusing live files")
            && plex_err.contains("space check passed: 11 B to restore")
            && plex_err.contains("restored 11 B"),
        "{plex_err}"
    );

    // `zeroapp` has no nocow dirs, so Restic omits `total_bytes` (treated as 0 B).
    let zero = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "40960")
        .args(["restore", "latest", "zeroapp", "--discard-old"])
        .output()
        .unwrap();
    let zero_err = String::from_utf8_lossy(&zero.stderr);
    assert!(zero.status.success(), "{zero_err}");
    assert!(
        zero_err.contains("checking space needed after reusing live files")
            && zero_err.contains("space check passed: 0 B to restore")
            && zero_err.contains("restored 0 B"),
        "{zero_err}"
    );
}

#[test]
fn btrfs_reflink_low_space_remote_bridge_shortfall_and_multi_app_hints() {
    let fx = Fixture::new();
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    fx.write("stack/beta/compose.yml", "services: {}\n");
    fx.write("apps/alpha/unchanged.bin", &"A".repeat(12 * 1024));
    fx.write("apps/alpha/small.txt", "original-small");
    fx.write("apps/beta/file.bin", &"B".repeat(4 * 1024));
    fx.remote()
        .env("HOLO_TEST_NOW", FIRST_RUN)
        .args(["backup", "create"])
        .assert()
        .success();

    let state = fx.path("btrfs-state");
    write_btrfs_root_state(&state, &fx.path("apps"), "");

    // 1. Remote low-space seeded restore exercises two sequential bridge connections.
    fx.write("apps/alpha/small.txt", "changed-small");
    assert_remote_two_connection_low_space_restore(&fx, &state);

    // 2. Deferred space shortfall refuses before stopping containers and cleans stage.
    assert_deferred_shortfall_and_enospc_clean_stage(&fx, &state);

    // 3. Multi-app/full btrfs upfront shortfall hints single-app restore; non-btrfs
    //    and missing-live single-app restores do not defer.
    assert_upfront_btrfs_and_non_deferred_fallbacks(&fx, &state);
}

fn assert_remote_two_connection_low_space_restore(fx: &Fixture, state: &Path) {
    let wrap_dir = fx.path("wrap-rclone");
    let count_log = fx.path("bridge-count.log");
    common::write_executable(
        &wrap_dir.join("rclone"),
        format!(
            "#!/bin/sh\npcomm=$(cat \"/proc/$PPID/comm\" 2>/dev/null || true)\nif [ \"$pcomm\" = holo ] && [ \"$1\" = serve ] && [ \"$2\" = restic ]; then echo conn >> \"{}\"; fi\nexec \"{}\" \"$@\"\n",
            count_log.display(),
            rclone_bin().display()
        ),
    );
    let path_env = format!(
        "{}:{}:{}:{}",
        wrap_dir.display(),
        fake_bin().display(),
        restic_bin().parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = fx
        .remote()
        .env("PATH", path_env)
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "20000")
        .args(["restore", "latest", "alpha", "--remote", "--discard-old"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("checking space needed")
            && stderr.contains("space check passed:")
            && stderr.contains("reused "),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(fx.path("apps/alpha/small.txt")).unwrap(),
        "original-small"
    );
    let conns = fs::read_to_string(&count_log).unwrap_or_default();
    assert_eq!(
        conns.lines().count(),
        2,
        "expected 2 sequential bridge connections (dry-run + restore), got:\n{conns}"
    );
}

fn register_running_alpha(fx: &Fixture) {
    fx.write("running", "aa\n");
    fx.write(
        "inspected",
        &format!(
            "{}\n",
            container_line(
                "aa",
                "alpha",
                &serde_json::json!([{
                    "Type": "bind",
                    "Source": fx.path("apps/alpha"),
                    "RW": true,
                }]),
                "default",
                None,
            )
        ),
    );
}

fn assert_running_alpha_visible(fx: &Fixture, state: &Path) {
    let probe = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .args(["restore", "latest", "alpha", "--dry-run"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&probe.stderr);
    assert!(
        stderr.contains("stop container alpha"),
        "expected running container `alpha` in dry-run plan:\n{stderr}"
    );
}

fn assert_deferred_shortfall_and_enospc_clean_stage(fx: &Fixture, state: &Path) {
    let docker_log = fx.path("docker.log");
    register_running_alpha(fx);
    assert_running_alpha_visible(fx, state);

    // Mutate all 12 KiB so delta exceeds 4 KiB free space.
    fx.write("apps/alpha/unchanged.bin", &"Z".repeat(12 * 1024));
    let _ = fs::remove_file(&docker_log);
    let short = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "20000")
        .args(["restore", "latest", "alpha"])
        .output()
        .unwrap();
    let short_err = String::from_utf8_lossy(&short.stderr);
    assert_eq!(short.status.code(), Some(1), "{short_err}");
    assert!(
        short_err.contains("alpha needs")
            && short_err.contains("reserve")
            && short_err.contains("4.0 KiB free"),
        "{short_err}"
    );
    assert!(!has_restore_wrapper(&fx.path("apps")));
    assert_eq!(
        fs::read(fx.path("apps/alpha/unchanged.bin")).unwrap(),
        vec![b'Z'; 12 * 1024]
    );
    assert!(
        !fs::read_to_string(&docker_log)
            .unwrap_or_default()
            .contains("stop aa"),
        "deferred space shortfall must not stop containers"
    );

    // Fatal ENOSPC during seeding aborts before stopping containers and cleans stage.
    let tag = inode_tag(&fx.path("apps/alpha/unchanged.bin"));
    let enospc_state = fx.path("btrfs-enospc-state");
    write_btrfs_root_state(
        &enospc_state,
        &fx.path("apps"),
        &format!("fail_reflink {tag} ENOSPC\n"),
    );
    let _ = fs::remove_file(&docker_log);
    let enospc = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", &enospc_state)
        .args(["restore", "latest", "alpha"])
        .output()
        .unwrap();
    assert_eq!(enospc.status.code(), Some(1));
    assert!(!has_restore_wrapper(&fx.path("apps")));
    assert!(
        !fs::read_to_string(&docker_log)
            .unwrap_or_default()
            .contains("stop aa"),
        "fatal ENOSPC during seeding must not stop containers"
    );
    fx.write("running", "");
    fx.write("inspected", "");
}

fn assert_upfront_btrfs_and_non_deferred_fallbacks(fx: &Fixture, state: &Path) {
    let full = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", "latest", "--dry-run"])
        .output()
        .unwrap();
    let full_err = String::from_utf8_lossy(&full.stderr);
    assert_eq!(full.status.code(), Some(1), "{full_err}");
    assert!(
        full_err.contains("restore alpha individually to reuse unchanged live data on btrfs")
            && full_err.contains("restore other apps separately"),
        "{full_err}"
    );

    let multi = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", "latest", "alpha", "beta", "--dry-run"])
        .output()
        .unwrap();
    assert_eq!(multi.status.code(), Some(1));

    // Non-btrfs single-app restore does not defer.
    let non_btrfs = fx
        .holo()
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", "latest", "alpha", "--dry-run"])
        .output()
        .unwrap();
    assert_eq!(non_btrfs.status.code(), Some(1));

    // Missing live folder on btrfs does not defer.
    fs::remove_dir_all(fx.path("apps/alpha")).unwrap();
    let missing_live = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", "latest", "alpha", "--dry-run"])
        .output()
        .unwrap();
    let missing_err = String::from_utf8_lossy(&missing_live.stderr);
    assert_eq!(missing_live.status.code(), Some(1), "{missing_err}");
    assert!(
        missing_err.contains("free space in data_dir first"),
        "{missing_err}"
    );
}

fn strip_app_root_from_snapshot(repo: &Path, app: &str) {
    let snaps_out = Command::new(restic_bin())
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .args(["-r"])
        .arg(repo)
        .args(["snapshots", "--json", "--tag", &format!("app:{app}")])
        .output()
        .unwrap();
    assert!(snaps_out.status.success());
    let snaps: Vec<serde_json::Value> = serde_json::from_slice(&snaps_out.stdout).unwrap();
    let snap_id = snaps[0]["id"].as_str().unwrap();
    let rewrite = Command::new(restic_bin())
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .args(["-r"])
        .arg(repo)
        .args([
            "rewrite",
            "--forget",
            "--exclude",
            &format!("/apps/{app}"),
            snap_id,
        ])
        .output()
        .unwrap();
    assert!(
        rewrite.status.success(),
        "{}",
        String::from_utf8_lossy(&rewrite.stderr)
    );
}

#[test]
fn btrfs_reflink_rejects_missing_app_root_and_preserves_failed_app_dry_run_status() {
    let fx = Fixture::new();
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    fx.write("stack/emptyapp/compose.yml", "services: {}\n");
    fx.write("apps/alpha/data.bin", &"D".repeat(12 * 1024));
    fs::create_dir_all(fx.path("apps/emptyapp")).unwrap();
    fx.create_at(FIRST_RUN).assert().success();

    let state = fx.path("btrfs-state");
    write_btrfs_root_state(&state, &fx.path("apps"), "");

    // Legitimately empty `/apps/emptyapp` restores cleanly on btrfs.
    fx.holo()
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .args(["restore", "latest", "emptyapp", "--discard-old"])
        .assert()
        .success();
    assert!(fx.path("apps/emptyapp").is_dir());

    strip_app_root_from_snapshot(&fx.path("backups/repo"), "alpha");

    // Dry run, single-app --discard-old, and full restore must all fail in planning.
    let live_before = fs::read(fx.path("apps/alpha/data.bin")).unwrap();
    for args in [
        &["restore", "latest", "alpha", "--dry-run"][..],
        &["restore", "latest", "alpha", "--discard-old"][..],
        &["restore", "latest", "--overwrite-config"][..],
    ] {
        let out = fx
            .holo()
            .env("HOLO_TEST_BTRFS_NOCOW", &state)
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}:\n{stderr}");
        assert!(stderr.contains("does not contain /apps/alpha"), "{stderr}");
        assert_eq!(
            fs::read(fx.path("apps/alpha/data.bin")).unwrap(),
            live_before
        );
    }

    assert_deferred_dry_run_preserves_failed_app_exit_code(&fx, &state);
}

fn assert_deferred_dry_run_preserves_failed_app_exit_code(fx: &Fixture, state: &Path) {
    fx.write("stack/beta/compose.yml", "services: {}\n");
    fx.write("apps/beta/file.txt", "beta");
    let partial = fx
        .holo()
        .env("HOLO_TEST_NOW", SECOND_RUN)
        .env("FAKE_FAILED_APP", "beta")
        .args(["backup", "create", "alpha", "beta"])
        .output()
        .unwrap();
    assert_eq!(partial.status.code(), Some(1));
    let dry_failed = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", SECOND_RUN, "--apps", "--dry-run"])
        .output()
        .unwrap();
    let dry_err = String::from_utf8_lossy(&dry_failed.stderr);
    assert_eq!(dry_failed.status.code(), Some(1), "{dry_err}");
    assert!(
        dry_err.contains("skipping app beta") && dry_err.contains("space unconfirmed for alpha"),
        "{dry_err}"
    );
}

#[test]
fn btrfs_reflink_sigint_cancels_all_restore_helper_phases_and_cleans_stage() {
    let fx = Fixture::new();
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    fx.write("apps/alpha/data.bin", &"S".repeat(12 * 1024));
    fx.create_at(FIRST_RUN).assert().success();
    let state = fx.path("btrfs-state");
    write_btrfs_root_state(&state, &fx.path("apps"), "");
    register_running_alpha(&fx);

    for phase in ["seed", "check", "restore", "remap"] {
        let ready = fx.path(&format!("pause-{phase}.ready"));
        let _ = fs::remove_file(&ready);
        let _ = fs::remove_file(fx.path("docker.log"));
        let child = fx
            .holo()
            .env("HOLO_TEST_BTRFS_NOCOW", &state)
            .env("HOLO_TEST_FREE_SPACE", "4096")
            .env("HOLO_TEST_FS_CAPACITY", "20000")
            .env("HOLO_TEST_RESTORE_PAUSE", phase)
            .env("HOLO_TEST_RESTORE_PAUSE_READY", &ready)
            .args(["restore", "latest", "alpha"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ready.exists() {
            assert!(
                Instant::now() < deadline,
                "restore helper never entered phase `{phase}`"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        let signaled_at = Instant::now();
        kill_process(Pid::from_child(&child), Signal::INT).unwrap();
        let out = child.wait_with_output().unwrap();
        let elapsed = signaled_at.elapsed();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(130),
            "phase `{phase}` did not exit 130:\n{stderr}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "phase `{phase}` took {elapsed:?} to exit after SIGINT (expected prompt handling, not SIGKILL timeout):\n{stderr}"
        );
        assert!(
            !has_restore_wrapper(&fx.path("apps")),
            "phase `{phase}` left .restore-* staging folder behind"
        );
        assert_eq!(
            fs::read(fx.path("apps/alpha/data.bin")).unwrap(),
            vec![b'S'; 12 * 1024]
        );
        let docker_log = fs::read_to_string(fx.path("docker.log")).unwrap_or_default();
        assert!(
            !docker_log.lines().any(|line| line.starts_with("stop ")),
            "phase `{phase}` must not stop containers:\n{docker_log}"
        );
    }
}

#[test]
fn btrfs_reflink_sigint_and_sigterm_forward_to_running_restic_children() {
    let fx = Fixture::new();
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    fx.write("apps/alpha/data.bin", &"R".repeat(12 * 1024));
    fx.create_at(FIRST_RUN).assert().success();
    let state = fx.path("btrfs-state");
    write_btrfs_root_state(&state, &fx.path("apps"), "");
    register_running_alpha(&fx);

    let real_restic = restic_bin();
    let wrapper = format!(
        r#"#!/bin/sh
case " $* " in
  *" restore "*)
    is_dry=0
    case " $* " in *" --dry-run "*) is_dry=1 ;; esac
    if [ "${{BLOCK_RESTIC_DRY_RUN:-}}" = "$is_dry" ]; then
      sleep 60 >/dev/null 2>&1 &
      spid=$!
      trap 'kill "$spid" 2>/dev/null; printf "INT\n" > "$BLOCK_RESTIC_GOT"; exit 130' INT
      trap 'kill "$spid" 2>/dev/null; printf "TERM\n" > "$BLOCK_RESTIC_GOT"; exit 143' TERM
      touch "$BLOCK_RESTIC_READY"
      wait "$spid"
      exit 1
    fi
    ;;
esac
exec '{}' "$@"
"#,
        real_restic.display()
    );
    fx.write("bin/restic", &wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

    for (label, dry_flag, sig) in [
        ("check-int", "1", Signal::INT),
        ("check-term", "1", Signal::TERM),
        ("restore-int", "0", Signal::INT),
        ("restore-term", "0", Signal::TERM),
    ] {
        assert_blocked_restic_receives_sigint(&fx, &state, label, dry_flag, sig);
    }
}

fn assert_blocked_restic_receives_sigint(
    fx: &Fixture,
    state: &Path,
    label: &str,
    dry_flag: &str,
    sig: Signal,
) {
    let ready = fx.path(&format!("block-{label}.ready"));
    let got = fx.path(&format!("block-{label}.got"));
    let _ = fs::remove_file(&ready);
    let _ = fs::remove_file(&got);
    let _ = fs::remove_file(fx.path("docker.log"));
    let child = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .env("HOLO_TEST_FS_CAPACITY", "20000")
        .env("BLOCK_RESTIC_DRY_RUN", dry_flag)
        .env("BLOCK_RESTIC_READY", &ready)
        .env("BLOCK_RESTIC_GOT", &got)
        .args(["restore", "latest", "alpha"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(
            Instant::now() < deadline,
            "blocking restic child never started for `{label}`"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let signaled_at = Instant::now();
    kill_process(Pid::from_child(&child), sig).unwrap();
    let out = child.wait_with_output().unwrap();
    let elapsed = signaled_at.elapsed();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(130), "{label}:\n{stderr}");
    assert!(
        elapsed < Duration::from_secs(5),
        "{label} took {elapsed:?} to exit after signal:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&got).unwrap().trim(),
        "INT",
        "{label}: restore helper must forward SIGINT to active restic child"
    );
    assert!(!has_restore_wrapper(&fx.path("apps")), "{label}");
    assert_eq!(
        fs::read(fx.path("apps/alpha/data.bin")).unwrap(),
        vec![b'R'; 12 * 1024]
    );
    let docker_log = fs::read_to_string(fx.path("docker.log")).unwrap_or_default();
    assert!(
        !docker_log.lines().any(|line| line.starts_with("stop ")),
        "{label}: containers must not be stopped:\n{docker_log}"
    );
}

#[test]
fn btrfs_restore_dry_run_uses_cat_tree_app_root_and_missing_app_hints_newest_run() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "set", "backup_keep_local", "3"])
        .assert()
        .success();
    let escaped_app = "c\u{FFFD}\u{00A0}d";
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    fx.write("stack/beta/compose.yml", "services: {}\n");
    fx.write(
        &format!("stack/{escaped_app}/compose.yml"),
        "services: {}\n",
    );
    fx.write("apps/alpha/deep/sub/file.bin", &"A".repeat(12 * 1024));
    fx.write("apps/beta/data.bin", &"B".repeat(4 * 1024));
    fx.write(&format!("apps/{escaped_app}/file.bin"), "escaped");
    fx.create_at(FIRST_RUN).assert().success();
    // Single-app backup leaves `latest` without `alpha`.
    fx.create_at(SECOND_RUN).arg("beta").assert().success();
    assert_missing_app_hints(&fx);

    // Dry run and upfront space shortfalls must verify `/apps/<app>` via
    // `cat tree <snap>:/apps` without running `restic ls` on app snapshots
    // (even for escaped app names).
    let state = fx.path("btrfs-state");
    write_btrfs_root_state(&state, &fx.path("apps"), "");
    assert_shallow_cat_tree_planning(&fx, &state, escaped_app);

    // Real restore preloads seed-eligible listings before applying config or
    // exchanging earlier apps, and names the app if listing fails.
    assert_preload_ls_failure_leaves_config_and_apps_untouched(&fx, &state);

    // Planning must also reject missing `/apps/<name>` when no live dir exists
    // and data_dir is not btrfs.
    strip_app_root_from_snapshot(&fx.path("backups/repo"), "alpha");
    fs::remove_dir_all(fx.path("apps/alpha")).unwrap();
    let missing_root = fx
        .holo()
        .args(["restore", FIRST_RUN, "alpha", "--dry-run"])
        .output()
        .unwrap();
    let root_err = String::from_utf8_lossy(&missing_root.stderr);
    assert_eq!(missing_root.status.code(), Some(1), "{root_err}");
    assert!(
        root_err.contains("does not contain /apps/alpha"),
        "{root_err}"
    );

    // Unreadable /apps tree errors during planning must fail closed (even when
    // `/` is readable) and still name the app.
    let fail_cat = format!(
        "#!/bin/sh\ncase \" $* \" in *\" cat tree \"*\":/apps \"*) echo 'simulated unreadable /apps tree' >&2; exit 1 ;; esac\nexec '{}' \"$@\"\n",
        restic_bin().display()
    );
    fx.write("bin/restic", &fail_cat);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();
    let unreadable = fx
        .holo()
        .args(["restore", FIRST_RUN, "beta", "--dry-run"])
        .output()
        .unwrap();
    let unreadable_err = String::from_utf8_lossy(&unreadable.stderr);
    assert_eq!(unreadable.status.code(), Some(1), "{unreadable_err}");
    assert!(
        unreadable_err.contains("for app `beta`")
            && unreadable_err.contains("simulated unreadable /apps tree")
            && !unreadable_err.contains("does not contain /apps/beta"),
        "{unreadable_err}"
    );
}

fn assert_missing_app_hints(fx: &Fixture) {
    let missing_in_latest = fx
        .holo()
        .args(["restore", "latest", "alpha", "--dry-run"])
        .output()
        .unwrap();
    let missing_err = String::from_utf8_lossy(&missing_in_latest.stderr);
    assert_eq!(missing_in_latest.status.code(), Some(1), "{missing_err}");
    assert!(
        missing_err.contains(&format!(
            "app `alpha` was not in run {SECOND_RUN}; newest candidate run tagged with `alpha` is {FIRST_RUN}"
        )),
        "{missing_err}"
    );

    let never_backed_up = fx
        .holo()
        .args(["restore", "latest", "nope", "--dry-run"])
        .output()
        .unwrap();
    let nope_err = String::from_utf8_lossy(&never_backed_up.stderr);
    assert_eq!(never_backed_up.status.code(), Some(1), "{nope_err}");
    assert!(
        nope_err.contains(&format!("app `nope` was not in run {SECOND_RUN}"))
            && !nope_err.contains("newest candidate run"),
        "{nope_err}"
    );
}

fn assert_shallow_cat_tree_planning(fx: &Fixture, state: &Path, escaped_app: &str) {
    let restic_log = fx.path("restic-argv.log");
    let wrapper = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        restic_log.display(),
        restic_bin().display()
    );
    fx.write("bin/restic", &wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

    for app in ["alpha", escaped_app] {
        let _ = fs::remove_file(&restic_log);
        let dry = fx
            .holo()
            .env("HOLO_TEST_BTRFS_NOCOW", state)
            .env("HOLO_TEST_FREE_SPACE", "4096")
            .args(["restore", FIRST_RUN, app, "--dry-run"])
            .output()
            .unwrap();
        let dry_err = String::from_utf8_lossy(&dry.stderr);
        assert!(dry.status.success(), "{app}:\n{dry_err}");
        let logged = fs::read_to_string(&restic_log).unwrap();
        assert_no_app_ls_calls(&logged, app);
        let cat_tree_calls: Vec<&str> = logged
            .lines()
            .filter(|l| l.contains(" cat tree ") && l.ends_with(":/apps"))
            .collect();
        assert_eq!(
            cat_tree_calls.len(),
            1,
            "{app}: expected 1 shallow `cat tree <snap>:/apps` call:\n{logged}"
        );
    }

    // Upfront space shortfall on a full restore must also skip app `restic ls`.
    let _ = fs::remove_file(&restic_log);
    let shortfall = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .env("HOLO_TEST_FREE_SPACE", "4096")
        .args(["restore", FIRST_RUN, "--overwrite-config"])
        .output()
        .unwrap();
    let shortfall_err = String::from_utf8_lossy(&shortfall.stderr);
    assert_eq!(shortfall.status.code(), Some(1), "{shortfall_err}");
    assert!(
        shortfall_err.contains("free") && shortfall_err.contains("restore"),
        "{shortfall_err}"
    );
    let logged = fs::read_to_string(&restic_log).unwrap();
    assert_no_app_ls_calls(&logged, "upfront space shortfall");
    let _ = fs::remove_file(fx.path("bin/restic"));
}

fn assert_no_app_ls_calls(logged: &str, label: &str) {
    let config_snap = logged
        .lines()
        .find_map(|line| {
            line.strip_suffix(" /manifest.toml")
                .and_then(|head| head.split_whitespace().last())
        })
        .unwrap();
    let app_ls_calls: Vec<&str> = logged
        .lines()
        .filter(|l| l.contains(" ls ") && !l.contains(config_snap))
        .collect();
    assert!(
        app_ls_calls.is_empty(),
        "{label}: must not run `restic ls` on app snapshot:\n{logged}"
    );
}

fn assert_preload_ls_failure_leaves_config_and_apps_untouched(fx: &Fixture, state: &Path) {
    let beta_snap = find_run_app_snap(&fx.path("backups/repo"), "beta", FIRST_RUN);

    fx.write("stack/alpha/compose.yml", "services: {}\n# live-sentinel\n");
    fx.write("apps/alpha/deep/sub/file.bin", "LIVE-ALPHA-SENTINEL");
    let fail_beta_ls = format!(
        "#!/bin/sh\ncase \" $* \" in *\" ls \"*\" {beta_snap} \"*) echo 'simulated unreadable beta listing' >&2; exit 1 ;; esac\nexec '{}' \"$@\"\n",
        restic_bin().display()
    );
    fx.write("bin/restic", &fail_beta_ls);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

    let out = fx
        .holo()
        .env("HOLO_TEST_BTRFS_NOCOW", state)
        .args(["restore", FIRST_RUN, "--overwrite-config"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains("for app `beta`") && err.contains("simulated unreadable beta listing"),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(fx.path("stack/alpha/compose.yml")).unwrap(),
        "services: {}\n# live-sentinel\n",
        "failed preload listing must not overwrite stacks/config"
    );
    assert_eq!(
        fs::read_to_string(fx.path("apps/alpha/deep/sub/file.bin")).unwrap(),
        "LIVE-ALPHA-SENTINEL",
        "failed preload listing must not exchange earlier apps"
    );
    assert!(!has_restore_wrapper(&fx.path("apps")));
    let _ = fs::remove_file(fx.path("bin/restic"));
}

fn find_run_app_snap(repo: &Path, app: &str, run: &str) -> String {
    let out = Command::new(restic_bin())
        .env("RESTIC_PASSWORD", RESTIC_PASS)
        .args([
            "-r",
            repo.to_str().unwrap(),
            "snapshots",
            "--json",
            "--tag",
            &format!("app:{app},run:{run}"),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let snaps: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(snaps.len(), 1, "expected 1 {app} snapshot in {run}");
    snaps[0]["id"].as_str().unwrap().to_owned()
}

#[test]
fn backup_show_closed_pipe_and_parallel_restore_plan_cat_tree() {
    let fx = Fixture::new();
    let apps = ["alpha", "beta", "gamma", "delta", "epsilon"];
    for app in apps {
        fx.app(app);
    }
    fx.create_at(FIRST_RUN).assert().success();
    assert_closed_pipe_backup_commands(&fx);
    assert_parallel_restore_cat_tree_overlap(&fx, &apps);
    assert_parallel_restore_cat_tree_deterministic_error(&fx);
    assert_parallel_restore_cat_tree_sigint(&fx, &["restore", FIRST_RUN, "--overwrite-config"]);
    assert_parallel_restore_cat_tree_sigint(&fx, &["restore", FIRST_RUN, "--dry-run"]);
    assert_restore_version_probe_sigint(&fx);
    assert_restore_mise_shim_sigint(&fx);
    assert_restore_dry_run_docker_ps_sigint(&fx);
}

fn assert_closed_pipe_backup_commands(fx: &Fixture) {
    fs::set_permissions(
        fx.path("config/env.toml"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    for args in [
        &["backup", "show", "latest"][..],
        &["backup", "show", "latest", "--json"][..],
        &["backup", "ls"][..],
        &["backup", "ls", "--json"][..],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = fx
            .holo()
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
            "`holo {}` printed stderr on closed stdout pipe: {stderr}",
            args.join(" ")
        );
    }
}

fn assert_parallel_restore_cat_tree_overlap(fx: &Fixture, apps: &[&str]) {
    let expected_snaps: std::collections::BTreeSet<String> = apps
        .iter()
        .map(|app| find_run_app_snap(&fx.path("backups/repo"), app, FIRST_RUN))
        .collect();
    let active_dir = fx.path("cat-active");
    fs::create_dir_all(&active_dir).unwrap();
    let release_file = fx.path("cat-release");
    let counts_file = fx.path("cat-counts");
    let checks_log = fx.path("cat-checks.log");
    let parallel_wrapper = format!(
        "#!/bin/sh\n\
         case \" $* \" in\n\
           *\" cat tree \"*\":/apps \"*)\n\
             pass=''\n\
             prev=''\n\
             target=''\n\
             for a in \"$@\"; do\n\
               if [ \"$prev\" = '-p' ] || [ \"$prev\" = '--password-file' ]; then pass=\"$a\"; fi\n\
               prev=\"$a\"\n\
               target=\"$a\"\n\
             done\n\
             printf '%s %s\\n' \"$target\" \"$pass\" >> '{}'\n\
             active='{}/'\"$$\"\n\
             : > \"$active\"\n\
             i=0\n\
             while [ \"$i\" -lt 80 ]; do\n\
               count=$(ls -1 '{}' 2>/dev/null | wc -l)\n\
               printf '%s\\n' \"$count\" >> '{}'\n\
               if [ -f '{}' ]; then break; fi\n\
               if [ \"$count\" -ge 4 ]; then\n\
                 sleep 0.15\n\
                 count=$(ls -1 '{}' 2>/dev/null | wc -l)\n\
                 printf '%s\\n' \"$count\" >> '{}'\n\
                 : > '{}'\n\
                 break\n\
               fi\n\
               sleep 0.05\n\
               i=$((i + 1))\n\
             done\n\
             rm -f \"$active\"\n\
             ;;\n\
         esac\n\
         exec '{}' \"$@\"\n",
        checks_log.display(),
        active_dir.display(),
        active_dir.display(),
        counts_file.display(),
        release_file.display(),
        active_dir.display(),
        counts_file.display(),
        release_file.display(),
        restic_bin().display(),
    );
    fx.write("bin/restic", &parallel_wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();
    let dry = fx
        .holo()
        .args(["restore", FIRST_RUN, "--dry-run"])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let logged = fs::read_to_string(&checks_log).unwrap();
    let mut checked_snaps = std::collections::BTreeSet::new();
    let mut pass_files = std::collections::BTreeSet::new();
    for line in logged.lines() {
        let mut parts = line.split_whitespace();
        let target = parts.next().unwrap();
        let pass = parts.next().unwrap();
        checked_snaps.insert(target.strip_suffix(":/apps").unwrap().to_owned());
        pass_files.insert(pass.to_owned());
    }
    assert_eq!(
        checked_snaps, expected_snaps,
        "every planned app snapshot must be checked:\n{logged}"
    );
    assert_eq!(
        pass_files.len(),
        1,
        "parallel root checks must share one password file:\n{logged}"
    );
    let peak = fs::read_to_string(&counts_file)
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    assert_eq!(
        peak, 4,
        "expected peak concurrency bounded at 4 workers across 5 apps, got {peak}"
    );
    let _ = fs::remove_file(fx.path("bin/restic"));
}

fn assert_parallel_restore_cat_tree_sigint(fx: &Fixture, args: &[&str]) {
    let label = args.join("-");
    let run_tmp = fx.path(&format!("sigint-tmp-{label}"));
    let pids_dir = fx.path(&format!("sigint-pids-{label}"));
    let signaled_dir = fx.path(&format!("sigint-hit-{label}"));
    let pass_log = fx.path(&format!("sigint-pass-{label}.log"));
    for dir in [&run_tmp, &pids_dir, &signaled_dir] {
        fs::create_dir_all(dir).unwrap();
    }
    let wrapper = format!(
        "#!/bin/sh\n\
         case \" $* \" in\n\
           *\" cat tree \"*\":/apps \"*)\n\
             pass=''\n\
             prev=''\n\
             for a in \"$@\"; do\n\
               if [ \"$prev\" = '-p' ] || [ \"$prev\" = '--password-file' ]; then pass=\"$a\"; fi\n\
               prev=\"$a\"\n\
             done\n\
             printf '%s\\n' \"$pass\" >> '{}'\n\
             child=''\n\
             trap '[ -n \"$child\" ] && kill \"$child\" 2>/dev/null; : > '\"'{}/'\"'\"$$\"; exit 130' INT\n\
             sleep 30 &\n\
             child=$!\n\
             : > '{}/'\"$$\"\n\
             wait \"$child\"\n\
             exit 0\n\
             ;;\n\
         esac\n\
         exec '{}' \"$@\"\n",
        pass_log.display(),
        signaled_dir.display(),
        pids_dir.display(),
        restic_bin().display(),
    );
    fx.write("bin/restic", &wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

    let child = fx
        .holo()
        .env("TMPDIR", &run_tmp)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let ready = fs::read_dir(&pids_dir).unwrap().count();
        if ready >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let started: Vec<i32> = fs::read_dir(&pids_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().parse().unwrap())
        .collect();
    assert!(
        started.len() >= 2,
        "{label}: expected >= 2 concurrent cat tree children before SIGINT, got {started:?}"
    );
    let holo_pid = Pid::from_child(&child);
    kill_process(holo_pid, Signal::INT).unwrap();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(130), "{label}:\n{err}");
    assert!(
        err.contains("restore interrupted"),
        "{label}: expected interrupted notice:\n{err}"
    );
    assert_cat_tree_sigint_cleanup(&label, &pids_dir, &signaled_dir, &pass_log, &run_tmp);
    let _ = fs::remove_file(fx.path("bin/restic"));
}

fn assert_cat_tree_sigint_cleanup(
    label: &str,
    pids_dir: &Path,
    signaled_dir: &Path,
    pass_log: &Path,
    run_tmp: &Path,
) {
    let all_pids: Vec<i32> = fs::read_dir(pids_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().parse().unwrap())
        .collect();
    for raw_pid in all_pids {
        let pid = Pid::from_raw(raw_pid).unwrap();
        assert!(
            rustix::process::test_kill_process(pid).is_err(),
            "{label}: cat tree child {raw_pid} survived SIGINT"
        );
        assert!(
            signaled_dir.join(raw_pid.to_string()).exists(),
            "{label}: cat tree child {raw_pid} did not receive SIGINT"
        );
    }
    for pass in fs::read_to_string(pass_log).unwrap().lines() {
        assert!(
            !Path::new(pass).exists(),
            "{label}: password file leaked after SIGINT: {pass}"
        );
    }
    let leaked_tmp: Vec<String> = fs::read_dir(run_tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with("holo-restic-pass-") || name.starts_with("holo-config-restore-")
        })
        .collect();
    assert!(
        leaked_tmp.is_empty(),
        "{label}: temp directories leaked in TMPDIR after SIGINT: {leaked_tmp:?}"
    );
}

fn assert_restore_version_probe_sigint(fx: &Fixture) {
    let pid_file = fx.path("version-probe.pid");
    let wrapper = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = version ]; then\n\
           printf '%s\\n' \"$$\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n\
           exec sleep 30\n\
         fi\n\
         exec '{1}' \"$@\"\n",
        pid_file.display(),
        restic_bin().display(),
    );
    fx.write("bin/restic", &wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut cmd = fx.holo();
    cmd.args(["restore", FIRST_RUN, "--dry-run"]);
    assert_stalled_probe_sigint(
        &mut cmd,
        &pid_file,
        "restic version",
        "`restic version` failed",
    );
    let _ = fs::remove_file(fx.path("bin/restic"));
    assert_dry_run_lock_released(fx, "restic version");
}

fn assert_restore_mise_shim_sigint(fx: &Fixture) {
    let pid_file = fx.path("mise-probe.pid");
    let shims_dir = fx.path("mise/shims");
    fs::create_dir_all(&shims_dir).unwrap();
    let shim = shims_dir.join("restic");
    fs::write(&shim, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let fake_mise = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = which ] && [ \"$2\" = restic ]; then\n\
           printf '%s\\n' \"$$\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n\
           exec sleep 30\n\
         fi\n\
         exit 1\n",
        pid_file.display(),
    );
    fx.write("bin/mise", &fake_mise);
    fs::set_permissions(fx.path("bin/mise"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut cmd = fx.holo();
    cmd.env(
        "PATH",
        common::path_with_dirs(&[
            &shims_dir,
            &fx.path("bin"),
            fake_bin(),
            restic_bin().parent().unwrap(),
            rclone_bin().parent().unwrap(),
        ]),
    )
    .args(["restore", FIRST_RUN, "--dry-run"]);
    assert_stalled_probe_sigint(
        &mut cmd,
        &pid_file,
        "mise which restic",
        "`mise which restic` failed",
    );
    let _ = fs::remove_file(fx.path("bin/mise"));
    assert_dry_run_lock_released(fx, "mise which restic");
}

fn assert_restore_dry_run_docker_ps_sigint(fx: &Fixture) {
    let pid_file = fx.path("docker-ps.pid");
    let fake_docker = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = ps ]; then\n\
           printf '%s\\n' \"$$\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n\
           exec sleep 30\n\
         fi\n\
         exec '{1}/docker' \"$@\"\n",
        pid_file.display(),
        fake_bin().display(),
    );
    fx.write("bin/docker", &fake_docker);
    fs::set_permissions(fx.path("bin/docker"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut cmd = fx.holo();
    cmd.args(["restore", FIRST_RUN, "--dry-run"]);
    assert_stalled_probe_sigint(
        &mut cmd,
        &pid_file,
        "docker ps",
        "timed out waiting for docker ps",
    );
    let _ = fs::remove_file(fx.path("bin/docker"));
    assert_dry_run_lock_released(fx, "docker ps");
}

fn assert_stalled_probe_sigint(
    cmd: &mut Command,
    pid_file: &Path,
    label: &str,
    forbidden_err: &str,
) {
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !pid_file.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(pid_file.exists(), "{label} probe did not start");
    let raw_pid: i32 = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let sent = Instant::now();
    kill_process(Pid::from_child(&child), Signal::INT).unwrap();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        sent.elapsed() < Duration::from_secs(5),
        "dry-run restore hung after SIGINT during `{label}`: {:?}\n{err}",
        sent.elapsed()
    );
    assert_eq!(out.status.code(), Some(130), "{label}:\n{err}");
    assert!(
        err.contains("restore interrupted") && !err.contains(forbidden_err),
        "{label}:\n{err}"
    );
    let probe_pid = Pid::from_raw(raw_pid).unwrap();
    assert!(
        rustix::process::test_kill_process(probe_pid).is_err(),
        "stalled `{label}` child {raw_pid} survived SIGINT"
    );
}

fn assert_dry_run_lock_released(fx: &Fixture, label: &str) {
    let follow_up = fx
        .holo()
        .args(["restore", FIRST_RUN, "--dry-run"])
        .output()
        .unwrap();
    assert!(
        follow_up.status.success(),
        "backup lock must be released after `{label}` SIGINT:\n{}",
        String::from_utf8_lossy(&follow_up.stderr)
    );
}

fn assert_parallel_restore_cat_tree_deterministic_error(fx: &Fixture) {
    let alpha_snap = find_run_app_snap(&fx.path("backups/repo"), "alpha", FIRST_RUN);
    let beta_snap = find_run_app_snap(&fx.path("backups/repo"), "beta", FIRST_RUN);
    let beta_failed = fx.path("beta-failed");
    let order_wrapper = format!(
        "#!/bin/sh\n\
         case \" $* \" in\n\
           *\" cat tree \"*\" {beta_snap}:/apps \"*)\n\
             : > '{}'\n\
             echo 'beta-fast-fail' >&2\n\
             exit 1\n\
             ;;\n\
           *\" cat tree \"*\" {alpha_snap}:/apps \"*)\n\
             i=0\n\
             while [ \"$i\" -lt 60 ] && [ ! -f '{}' ]; do\n\
               sleep 0.05\n\
               i=$((i + 1))\n\
             done\n\
             echo 'alpha-slow-fail' >&2\n\
             exit 1\n\
             ;;\n\
         esac\n\
         exec '{}' \"$@\"\n",
        beta_failed.display(),
        beta_failed.display(),
        restic_bin().display(),
    );
    fx.write("bin/restic", &order_wrapper);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();
    let ordered = fx
        .holo()
        .args(["restore", FIRST_RUN, "--dry-run"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&ordered.stderr);
    assert_eq!(ordered.status.code(), Some(1), "{err}");
    assert!(beta_failed.exists(), "expected beta to fail first");
    assert!(
        err.contains("for app `alpha`")
            && err.contains("alpha-slow-fail")
            && !err.contains("beta-fast-fail"),
        "expected deterministic earliest-app error (alpha): {err}"
    );
    let _ = fs::remove_file(fx.path("bin/restic"));
}

fn age_dir_40_days(path: &Path) {
    let status = Command::new("touch")
        .args(["-d", "40 days ago"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "touch -d failed for {}", path.display());
}

fn install_restic_logger(fx: &Fixture, log: &Path) {
    let script = format!(
        "#!/bin/sh\n\
         printf 'TMPDIR=%s ARGS=%s\\n' \"${{TMPDIR:-}}\" \"$*\" >> '{}'\n\
         exec '{}' \"$@\"\n",
        log.display(),
        restic_bin().display()
    );
    fx.write("bin/restic", &script);
    fs::set_permissions(fx.path("bin/restic"), fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn host_restic_tmpdir_retry_lock_and_dry_run_isolation() {
    let fx = Fixture::new();
    fx.app("alpha");
    assert_ok(&fx.create_at(FIRST_RUN).output().unwrap(), "first create");

    let log = fx.path("restic-calls.log");
    install_restic_logger(&fx, &log);
    let tmp_root = fx.path("xdg-cache/holo/restic-tmp");
    let runtime_dir = fx.path("xdg-runtime");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();

    assert_prune_host_tmpdir(&fx, &log, &tmp_root, Some(&runtime_dir));
    assert_prune_host_tmpdir(&fx, &log, &tmp_root, None);
    assert_verify_passes_retry_lock(&fx, &log, &tmp_root);
    assert_dry_runs_with_absent_cache(&fx, &log, &tmp_root);
    assert_dry_runs_preserve_stale_cache(&fx, &tmp_root);
    assert_unlocked_readers_leave_restic_tmp_and_stale_cache(&fx, &tmp_root);
}

fn assert_ok(out: &std::process::Output, label: &str) {
    assert!(
        out.status.success(),
        "{label} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_prune_host_tmpdir(fx: &Fixture, log: &Path, tmp_root: &Path, runtime_dir: Option<&Path>) {
    let _ = fs::remove_file(log);
    let mut cmd = fx.holo();
    cmd.args(["backup", "prune"]);
    match runtime_dir {
        Some(dir) => cmd.env("XDG_RUNTIME_DIR", dir),
        None => cmd.env_remove("XDG_RUNTIME_DIR"),
    };
    assert_ok(&cmd.output().unwrap(), "prune");
    let entries = fs::read_to_string(log).unwrap();
    let prune_line = entries
        .lines()
        .find(|line| line.contains(" prune "))
        .unwrap();
    let tmp_prefix = format!("TMPDIR={}/host-", tmp_root.display());
    assert!(prune_line.starts_with(&tmp_prefix), "{prune_line}");
    let child_tmp = prune_line
        .strip_prefix("TMPDIR=")
        .unwrap()
        .split_once(" ARGS=")
        .unwrap()
        .0;
    let pass_arg = prune_line
        .split("--password-file ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    assert!(
        !pass_arg.starts_with(child_tmp),
        "{pass_arg} vs {child_tmp}"
    );
    if let Some(dir) = runtime_dir {
        assert!(
            pass_arg.starts_with(&dir.display().to_string()),
            "{pass_arg}"
        );
    }
    assert!(!Path::new(child_tmp).exists(), "{child_tmp} survived exit");
}

fn assert_verify_passes_retry_lock(fx: &Fixture, log: &Path, tmp_root: &Path) {
    let _ = fs::remove_file(log);
    assert_ok(
        &fx.holo().args(["backup", "verify"]).output().unwrap(),
        "verify",
    );
    let verify_log = fs::read_to_string(log).unwrap();
    assert!(
        verify_log.contains(" check --retry-lock 30s")
            && verify_log.contains(&format!("TMPDIR={}/host-", tmp_root.display())),
        "{verify_log}"
    );
}

fn run_all_dry_runs(fx: &Fixture, cache_dir: &Path) {
    for args in [
        &["backup", "create", "--dry-run"][..],
        &["backup", "prune", "--dry-run"][..],
        &["restore", FIRST_RUN, "--dry-run"][..],
    ] {
        let out = fx
            .holo()
            .env("RESTIC_CACHE_DIR", cache_dir)
            .args(args)
            .output()
            .unwrap();
        assert_ok(&out, &format!("dry run {args:?}"));
    }
}

fn assert_dry_runs_with_absent_cache(fx: &Fixture, log: &Path, tmp_root: &Path) {
    let absent_cache = fx.path("absent-cache");
    let _ = fs::remove_dir_all(tmp_root);
    let _ = fs::remove_file(log);
    run_all_dry_runs(fx, &absent_cache);
    assert!(!absent_cache.exists(), "dry run must not create cache dir");
    assert!(!tmp_root.exists(), "dry run must not create restic-tmp");
    let dry_log = fs::read_to_string(log).unwrap();
    let dry_calls: Vec<&str> = dry_log
        .lines()
        .filter(|line| !line.ends_with("ARGS=version"))
        .collect();
    assert!(!dry_calls.is_empty(), "expected dry-run restic calls");
    for line in dry_calls {
        assert!(line.contains("--no-cache"), "missing --no-cache: {line}");
        assert!(line.starts_with("TMPDIR= "), "dry run set TMPDIR: {line}");
    }
}

fn assert_dry_runs_preserve_stale_cache(fx: &Fixture, tmp_root: &Path) {
    let stale_root = fx.path("dry-stale-cache");
    let stale_repo =
        stale_root.join("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
    fs::create_dir_all(&stale_repo).unwrap();
    fs::write(stale_repo.join("marker"), "keep").unwrap();
    age_dir_40_days(&stale_repo);
    let mtime_before = fs::metadata(&stale_repo).unwrap().modified().unwrap();
    let _ = fs::remove_dir_all(tmp_root);
    run_all_dry_runs(fx, &stale_root);
    assert!(!stale_root.join(".holo-cache.lock").exists());
    assert!(!tmp_root.exists());
    assert_eq!(
        fs::read_to_string(stale_repo.join("marker")).unwrap(),
        "keep"
    );
    assert_eq!(
        fs::metadata(&stale_repo).unwrap().modified().unwrap(),
        mtime_before
    );
}

fn assert_unlocked_readers_leave_restic_tmp_and_stale_cache(fx: &Fixture, tmp_root: &Path) {
    let reader_cache = fx.path("reader-cache");
    let stale_repo =
        reader_cache.join("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
    fs::create_dir_all(&stale_repo).unwrap();
    age_dir_40_days(&stale_repo);
    let _ = fs::remove_dir_all(tmp_root);
    for args in [&["backup", "ls"][..], &["backup", "show"][..]] {
        let out = fx
            .holo()
            .env("RESTIC_CACHE_DIR", &reader_cache)
            .args(args)
            .output()
            .unwrap();
        assert_ok(&out, &format!("reader {args:?}"));
    }
    assert!(!tmp_root.exists(), "readers must not create restic-tmp");
    assert!(stale_repo.exists(), "readers must not delete stale cache");
}

#[test]
fn stale_cache_cleanup_warns_on_partial_removal_and_coordinates_locks() {
    let fx = Fixture::new();
    fx.app("alpha");
    assert_ok(&fx.create_at(FIRST_RUN).output().unwrap(), "first create");

    let cache = fx.path("restic-cache");
    let log = fx.path("cache-coord.log");
    assert_shared_lock_skips_and_uncontended_cleans(&fx, &cache);
    assert_partial_cleanup_warns_on_exit_zero(&fx, &cache);
    assert_exclusive_lock_falls_back_to_no_cache(&fx, &cache, &log);
    assert_symlinked_cache_lock_falls_back_safely(&fx, &cache, &log);
    assert_symlinked_cache_dir_falls_back_to_no_cache(&fx, &log);
}

fn assert_shared_lock_skips_and_uncontended_cleans(fx: &Fixture, cache: &Path) {
    let stale_repo = cache.join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let stale_check = cache.join("restic-check-cache-99999");
    fs::create_dir_all(&stale_repo).unwrap();
    fs::create_dir_all(&stale_check).unwrap();
    age_dir_40_days(&stale_repo);
    age_dir_40_days(&stale_check);

    let shared = holo_sys::lock::FileLock::try_shared(&cache.join(".holo-cache.lock"))
        .unwrap()
        .unwrap();
    assert_ok(
        &fx.holo().args(["backup", "prune"]).output().unwrap(),
        "busy prune",
    );
    assert!(stale_repo.exists() && stale_check.exists());
    drop(shared);

    assert_ok(
        &fx.holo().args(["backup", "prune"]).output().unwrap(),
        "clean prune",
    );
    assert!(!stale_repo.exists(), "stale repo cache should be removed");
    assert!(!stale_check.exists(), "stale check cache should be removed");
}

fn assert_partial_cleanup_warns_on_exit_zero(fx: &Fixture, cache: &Path) {
    let locked_dir = cache.join("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    fs::create_dir_all(&locked_dir).unwrap();
    fs::write(locked_dir.join("stuck"), "x").unwrap();
    age_dir_40_days(&locked_dir);
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let warn_out = fx.holo().args(["backup", "prune"]).output().unwrap();
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let _ = fs::remove_dir_all(&locked_dir);
    let warn_err = String::from_utf8_lossy(&warn_out.stderr);
    assert!(warn_out.status.success(), "{warn_err}");
    assert!(
        warn_err.contains("restic cache cleanup warning"),
        "expected cleanup stderr warning on exit 0: {warn_err}"
    );
}

fn assert_exclusive_lock_falls_back_to_no_cache(fx: &Fixture, cache: &Path, log: &Path) {
    install_restic_logger(fx, log);
    let _ = fs::remove_file(log);
    let excl = holo_sys::lock::FileLock::try_exclusive(&cache.join(".holo-cache.lock"))
        .unwrap()
        .unwrap();
    for args in [&["backup", "ls"][..], &["backup", "show"][..]] {
        assert_ok(&fx.holo().args(args).output().unwrap(), "contended reader");
    }
    assert_ok(
        &fx.create_at(SECOND_RUN).output().unwrap(),
        "contended backup create",
    );
    drop(excl);
    let contention_log = fs::read_to_string(log).unwrap();
    assert_all_non_version_calls_use_no_cache(&contention_log, true);
}

fn assert_symlinked_cache_lock_falls_back_safely(fx: &Fixture, cache: &Path, log: &Path) {
    use std::os::unix::fs::symlink;

    let _ = fs::remove_file(cache.join(".holo-cache.lock"));
    let _ = fs::remove_file(log);
    let decoy = fx.path("decoy-lock");
    fs::write(&decoy, "").unwrap();
    symlink(&decoy, cache.join(".holo-cache.lock")).unwrap();
    assert_ok(
        &fx.create_at(THIRD_RUN).output().unwrap(),
        "symlink lock backup create",
    );
    assert_ok(
        &fx.holo().args(["backup", "ls"]).output().unwrap(),
        "symlink lock ls",
    );
    let symlink_log = fs::read_to_string(log).unwrap();
    assert_all_non_version_calls_use_no_cache(&symlink_log, true);
    assert!(
        !symlink_log.contains("ARGS=cache --cleanup"),
        "symlinked lock must skip cache cleanup: {symlink_log}"
    );
}

fn assert_symlinked_cache_dir_falls_back_to_no_cache(fx: &Fixture, log: &Path) {
    use std::os::unix::fs::symlink;

    let real_target = fx.path("real-cache-target");
    let stale_in_target =
        real_target.join("dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd");
    fs::create_dir_all(&stale_in_target).unwrap();
    age_dir_40_days(&stale_in_target);
    let symlink_cache = fx.path("symlink-cache-dir");
    symlink(&real_target, &symlink_cache).unwrap();

    for suffix in ["", "/", "/."] {
        let env_val = format!("{}{suffix}", symlink_cache.display());
        let _ = fs::remove_file(log);
        assert_ok(
            &fx.holo()
                .env("RESTIC_CACHE_DIR", &env_val)
                .args(["backup", "verify"])
                .output()
                .unwrap(),
            &format!("symlink cache verify ({suffix})"),
        );
        let verify_calls = fs::read_to_string(log).unwrap();
        assert_all_non_version_calls_use_no_cache(&verify_calls, false);
        assert!(
            !verify_calls.contains("ARGS=cache --cleanup"),
            "symlinked cache ({env_val}) must skip cleanup: {verify_calls}"
        );
        assert!(
            !real_target.join(".holo-cache.lock").exists(),
            "symlinked cache ({env_val}) must not create lock in target"
        );
        assert!(
            stale_in_target.exists(),
            "symlinked cache ({env_val}) must not delete stale dir in target"
        );
    }

    let trailing_dot = format!("{}/.", symlink_cache.display());
    let _ = fs::remove_file(log);
    let _ = fs::remove_file(fx.path("docker.log"));
    let out = fx
        .create_at("20261204T030000Z")
        .env("RESTIC_CACHE_DIR", &trailing_dot)
        .output()
        .unwrap();
    assert_ok(&out, "symlink cache dir backup create");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("persistent Restic cache unavailable, falling back to --no-cache"),
        "expected symlink cache warning: {err}"
    );
    assert!(
        !fx.log().contains("target=/cache"),
        "helper must omit /cache mount when cache dir is unsafe: {}",
        fx.log()
    );
    let calls = fs::read_to_string(log).unwrap();
    assert_all_non_version_calls_use_no_cache(&calls, true);
    assert!(
        !calls.contains("ARGS=cache --cleanup"),
        "unsafe cache dir must skip cache cleanup: {calls}"
    );
    assert!(stale_in_target.exists());
}

fn assert_all_non_version_calls_use_no_cache(log_text: &str, expect_helper_backup: bool) {
    let calls: Vec<&str> = log_text
        .lines()
        .filter(|line| !line.ends_with("ARGS=version"))
        .collect();
    assert!(!calls.is_empty(), "expected restic calls: {log_text}");
    if expect_helper_backup {
        assert!(
            calls
                .iter()
                .any(|line| line.contains("--no-cache backup apps/alpha")),
            "expected containerized helper backup with --no-cache: {log_text}"
        );
    }
    assert!(
        calls.iter().all(|line| line.contains("--no-cache")),
        "expected --no-cache on every call: {log_text}"
    );
}

#[test]
fn host_tmpdir_and_cleanup_cover_create_upload_verify_rm_and_restore() {
    let fx = Fixture::new();
    fx.app("alpha");
    assert_ok(
        &fx.create_at(FIRST_RUN)
            .env("HOLO_BACKUP_KEEP_LOCAL", "5")
            .output()
            .unwrap(),
        "seed create",
    );

    let log = fx.path("cmd-hygiene.log");
    install_restic_logger(&fx, &log);
    let tmp_root = fx.path("xdg-cache/holo/restic-tmp");
    let cache = fx.path("restic-cache");

    assert_create_cleans_stale_cache_and_routes_tmpdir(&fx, &log, &tmp_root, &cache);
    assert_create_with_pending_stops_routes_preflight_tmpdir(&fx, &log, &tmp_root);
    assert_upload_verify_rm_and_restore_tmpdir_and_cleanup(&fx, &log, &tmp_root);
}

fn assert_single_cleanup_with_host_tmpdir(log_text: &str, tmp_prefix: &str, label: &str) {
    let cleanups: Vec<&str> = log_text
        .lines()
        .filter(|line| line.ends_with("ARGS=cache --cleanup --no-size"))
        .collect();
    assert_eq!(
        cleanups.len(),
        1,
        "{label}: expected 1 cache cleanup call:\n{log_text}"
    );
    assert!(
        cleanups[0].starts_with(tmp_prefix),
        "{label}: cache cleanup missed host TMPDIR: {}",
        cleanups[0]
    );
}

fn assert_all_host_calls_use_tmpdir(log_text: &str, tmp_prefix: &str, label: &str) {
    let calls: Vec<&str> = log_text
        .lines()
        .filter(|line| {
            !line.ends_with("ARGS=version")
                && !line.contains(" backup apps/alpha")
                && !line.contains(" restore ")
        })
        .collect();
    assert!(!calls.is_empty(), "{label}: expected host calls");
    assert!(
        calls.iter().all(|line| line.starts_with(tmp_prefix)),
        "{label}: host call missed TMPDIR:\n{log_text}"
    );
}

fn assert_create_cleans_stale_cache_and_routes_tmpdir(
    fx: &Fixture,
    log: &Path,
    tmp_root: &Path,
    cache: &Path,
) {
    let stale = cache.join("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc");
    fs::create_dir_all(&stale).unwrap();
    age_dir_40_days(&stale);
    let _ = fs::remove_file(log);
    assert_ok(
        &fx.create_at(SECOND_RUN)
            .env("HOLO_BACKUP_KEEP_LOCAL", "5")
            .output()
            .unwrap(),
        "second create",
    );
    assert!(!stale.exists(), "backup create must remove stale cache");

    let text = fs::read_to_string(log).unwrap();
    let tmp_prefix = format!("TMPDIR={}/host-", tmp_root.display());
    assert_single_cleanup_with_host_tmpdir(&text, &tmp_prefix, "backup create");
    assert!(
        text.lines()
            .any(|l| l.starts_with("TMPDIR= ") && l.contains(" snapshots ")),
        "pre-lock create preflight should not set TMPDIR:\n{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with(&tmp_prefix) && l.contains(" tag ")),
        "post-lock host calls in create must use host TMPDIR:\n{text}"
    );
}

fn assert_create_with_pending_stops_routes_preflight_tmpdir(
    fx: &Fixture,
    log: &Path,
    tmp_root: &Path,
) {
    fx.write("config/backup-stopped", "app = \"alpha\"\nids = []\n");
    let _ = fs::remove_file(log);
    assert_ok(
        &fx.create_at(THIRD_RUN)
            .env("HOLO_BACKUP_KEEP_LOCAL", "5")
            .output()
            .unwrap(),
        "create after stop recovery",
    );
    let text = fs::read_to_string(log).unwrap();
    let tmp_prefix = format!("TMPDIR={}/host-", tmp_root.display());
    assert_all_host_calls_use_tmpdir(&text, &tmp_prefix, "locked-preflight create");
    assert_single_cleanup_with_host_tmpdir(&text, &tmp_prefix, "locked-preflight create");
}

fn assert_upload_verify_rm_and_restore_tmpdir_and_cleanup(
    fx: &Fixture,
    log: &Path,
    tmp_root: &Path,
) {
    let tmp_prefix = format!("TMPDIR={}/host-", tmp_root.display());

    let _ = fs::remove_file(log);
    assert_ok(
        &fx.remote()
            .env("HOLO_BACKUP_KEEP_LOCAL", "5")
            .args(["backup", "upload"])
            .output()
            .unwrap(),
        "backup upload",
    );
    let upload_log = fs::read_to_string(log).unwrap();
    assert_all_host_calls_use_tmpdir(&upload_log, &tmp_prefix, "backup upload");
    assert_single_cleanup_with_host_tmpdir(&upload_log, &tmp_prefix, "backup upload");

    let _ = fs::remove_file(log);
    assert_ok(
        &fx.holo().args(["backup", "verify"]).output().unwrap(),
        "backup verify",
    );
    let verify_log = fs::read_to_string(log).unwrap();
    assert_all_host_calls_use_tmpdir(&verify_log, &tmp_prefix, "backup verify");
    assert_single_cleanup_with_host_tmpdir(&verify_log, &tmp_prefix, "backup verify");

    let _ = fs::remove_file(log);
    assert_ok(
        &fx.holo()
            .args(["backup", "rm", THIRD_RUN])
            .output()
            .unwrap(),
        "backup rm",
    );
    let rm_log = fs::read_to_string(log).unwrap();
    assert_all_host_calls_use_tmpdir(&rm_log, &tmp_prefix, "backup rm");
    assert_single_cleanup_with_host_tmpdir(&rm_log, &tmp_prefix, "backup rm");

    let _ = fs::remove_file(log);
    assert_ok(
        &fx.holo()
            .args(["restore", SECOND_RUN, "alpha"])
            .output()
            .unwrap(),
        "real restore",
    );
    let restore_log = fs::read_to_string(log).unwrap();
    assert_all_host_calls_use_tmpdir(&restore_log, &tmp_prefix, "real restore");
    assert!(
        !restore_log.contains("ARGS=cache --cleanup"),
        "restore must not run cache cleanup:\n{restore_log}"
    );
}
