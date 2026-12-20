//! The backup CLI with an isolated config and a Docker stand-in.

#![cfg(target_os = "linux")]
// Fixture failures abort the test and point to the failed setup step.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use assert_cmd::assert::OutputAssertExt as _;
use common::Sandbox;
use predicates::prelude::*;
use tempfile::TempDir;

const DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$DOCKER_LOG"
env_snapshot=$(env | grep -E '^(HOLO_|BACKUP_SECRET=)' | sort)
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
      *--services*) : ;;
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
        echo "Error: failed to start containers: $2" >&2
        exit 1
    fi
    if [ "$FAKE_START_FAIL" = "$2" ]; then echo 'test start failure' >&2; exit 1; fi
    ;;
  kill)
    if [ "$FAKE_KILL_FAIL" = 1 ]; then exit 1; fi
    if [ -f "$FAKE_ROOT/$2.pid" ]; then kill -KILL "$(cat "$FAKE_ROOT/$2.pid")"; fi
    ;;
  image)
    if [ "$2" = inspect ] && [ -n "$FAKE_REMOVE_APP_ON_IMAGE_INSPECT" ]; then
        rm -rf -- "$FAKE_ROOT/data/$FAKE_REMOVE_APP_ON_IMAGE_INSPECT" || exit 1
    fi
    test -f "$FAKE_ROOT/image"
    ;;
  import) cat >/dev/null; touch "$FAKE_ROOT/image" ;;
  run)
    if [ "$FAKE_STATIC_ERROR" = 1 ]; then
        echo 'exec /holo: no such file or directory' >&2
        exit 255
    fi
    while [ "$1" != --entrypoint ]; do
        case "$1" in
            --name) name=$2; shift ;;
            -v)
                source=${2%%:*}
                [ -e "$source" ] || mkdir -p -- "$source" || exit 125
                shift
                ;;
            --mount)
                source=${2#type=bind,\"source=}
                source=${source%%'","target='*}
                case "$source" in
                    *'""'*)
                        source=$(printf '%s.' "$source" | sed 's/""/"/g') || exit 125
                        source=${source%.}
                        ;;
                esac
                if [ ! -e "$source" ]; then
                    echo "docker: Error response from daemon: invalid mount config for type \"bind\": bind source path does not exist: $source" >&2
                    exit 125
                fi
                shift
                ;;
        esac
        shift
    done
    exe=$2
    shift 3
    if [ "$FAKE_HANG" = 1 ] || [ "$FAKE_HANG_OP" = "$2" ]; then
        if [ "$FAKE_STAGE_ON_HANG" = 1 ] && [ "$2" = extract ]; then
            mkdir -p "$3"
            printf 'partial' > "$3/partial"
        fi
        printf '%s\n' "$$" > "$FAKE_ROOT/$name.pid"
        touch "$FAKE_ROOT/ready"
        exec sleep 60
    fi
    if [ "$FAKE_EXTRACT_ERROR" = 1 ] && [ "$2" = extract ]; then
        echo 'test unpack failure' >&2
        exit 1
    fi
    if [ -n "$FAKE_FAILED_APP" ] && [ "${3##*/}" = "$FAKE_FAILED_APP" ]; then
        echo 'test archive failure' >&2
        exit 1
    fi
    if [ "$2" = archive ] && [ "${3##*/}" = "$FAKE_DOCKER_PLACEHOLDER" ]; then
        export HOLO_TEST_PLACEHOLDER="$3/placeholder"
    fi
    if [ "$FAKE_SLOW_HELPER" = "$2" ]; then
        "$exe" "$@"
        status=$?
        sleep 0.3
        if [ "$2" = archive ] && [ "${3##*/}" = "$FAKE_SLOW_ARCHIVE_APP" ]; then sleep 0.6; fi
        exit "$status"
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
    echo "test delete note $3" >&2
    ;;
  *) exit 2 ;;
esac
"#;

const RCLONE: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$FAKE_ROOT/rclone.log"
if [ -n "${FAKE_RCLONE_ENV_LOG-}" ]; then
    env > "$FAKE_RCLONE_ENV_LOG"
fi
[ -z "${TOKEN-}" ]
operation=$1
[ "$2" = --log-level ] && [ "$4" = --use-json-log ]
shift 4
echo '{"level":"notice","msg":"Config file not found - using defaults"}' >&2

missing_directory() {
    echo '{"level":"error","msg":"directory not found"}' >&2
    exit 3
}

block_if_requested() {
    if [ "${FAKE_RCLONE_STUBBORN-}" = "$operation" ]; then
        set +e
        printf '%s\n' "$$" > "$FAKE_ROOT/rclone.pid"
        trap 'touch "$FAKE_ROOT/rclone-first-sig"' INT TERM
        touch "$FAKE_ROOT/rclone-ready"
        while :; do sleep 0.05; done
    fi
    if [ "${FAKE_RCLONE_SLOW_EXIT-}" = "$operation" ]; then
        # Like rclone, take a moment to end after the first signal.
        set +e
        trap 'echo INT >> "$FAKE_ROOT/rclone-signals"' INT
        trap 'echo TERM >> "$FAKE_ROOT/rclone-signals"' TERM
        touch "$FAKE_ROOT/rclone-ready"
        while [ ! -e "$FAKE_ROOT/rclone-signals" ]; do sleep 0.05; done
        for _ in 1 2 3 4 5 6; do sleep 0.05; done
        exit 130
    fi
    if [ "${FAKE_RCLONE_BLOCK-}" = "$operation" ]; then
        trap 'touch "$FAKE_ROOT/rclone-terminated"; exit 143' TERM
        sleep 60 &
        touch "$FAKE_ROOT/rclone-ready"
        wait "$!"
    fi
}

stats_if_requested() {
    if [ "${FAKE_RCLONE_STATS-}" = 1 ]; then
        echo '{"level":"notice","msg":"fake transfer statistics","stats":{"bytes":1048576,"totalBytes":4194304}}' >&2
        sleep 0.3
    fi
}

unchecked_if_requested() {
    if [ "${FAKE_RCLONE_UNCHECKED-}" = 1 ]; then
        echo '{"level":"notice","msg":"2 hashes could not be checked"}' >&2
    fi
}

path() {
    case "$1" in
        copy:*) printf '%s/%s\n' "$FAKE_ROOT/remote" "${1#copy:}" ;;
        /*) printf '%s\n' "$1" ;;
        *) exit 2 ;;
    esac
}

within_max_size() {
    [ -z "${RCLONE_MAX_SIZE-}" ] && return 0
    limit=$(numfmt --from=iec "$RCLONE_MAX_SIZE")
    [ "$(stat -c %s -- "$1")" -le "$limit" ]
}

transfer_files() {
    find "$source" -type f -printf '%P\n' | while IFS= read -r relative; do
        if [ "$exclusion" = --exclude ] && [ "$relative" = manifest.toml ]; then continue; fi
        if ! within_max_size "$source/$relative"; then continue; fi
        case "$operation" in
            copy)
                output="$target/$relative"
                mkdir -p "$(dirname "$output")"
                cp --sparse=always -- "$source/$relative" "$output"
                ;;
            check)
                if [ "${FAKE_RCLONE_HASHES-}" = none ]; then
                    # Without a hash, rclone compares sizes only.
                    [ "$(stat -c %s -- "$source/$relative")" = "$(stat -c %s -- "$target/$relative")" ]
                elif ! cmp -s -- "$source/$relative" "$target/$relative"; then
                    printf '{"level":"error","msg":"md5 differ","object":"%s"}\n' "$relative" >&2
                    exit 1
                fi
                ;;
        esac
    done
}

case "$operation" in
    lsjson)
        [ "${FAKE_RCLONE_LIST_FAILURE-}" != 1 ]
        if [ "$2" != --hash ]; then folder=$(path "$2"); fi
        if [ "$1" = --stat ]; then
            if [ "${FAKE_RCLONE_UNREADABLE-}" = 1 ]; then
                echo '{"level":"error","msg":"failed to open directory"}' >&2
                exit 6
            fi
            if [ -d "$folder" ]; then echo '{"IsDir":true}'
            elif [ -f "$folder" ]; then echo null
            else missing_directory
            fi
            exit 0
        fi
        [ "$1" = -R ]
        hashes=
        if [ "$2" = --hash ]; then
            [ "$3 $4" = "--hash-type md5" ]
            shift 3
            folder=$(path "$2")
            # A remote can list a hash but have none for some files.
            if [ "${FAKE_RCLONE_UNCHECKED-}" != 1 ]; then hashes=1; fi
        fi
        [ "${FAKE_RCLONE_UNREADABLE-}" != 1 ] || missing_directory
        [ -d "$folder" ] || missing_directory
        # Like rclone, follow the folder itself when it is a symlink, but no
        # symlink inside it.
        find "$folder/" -mindepth 1 \( -type d -o -type f \) -printf '%P\0%s\0%y\0' |
            python3 -c '
import hashlib
import json
import sys

folder, hashes = sys.argv[1:]
fields = iter(sys.stdin.read().split("\0")[:-1])
entries = []
for path, size, kind in zip(fields, fields, fields):
    entry = {"Path": path, "Size": -1 if kind == "d" else int(size), "IsDir": kind == "d"}
    if hashes and kind == "f":
        with open(f"{folder}/{path}", "rb") as file:
            entry["Hashes"] = {"md5": hashlib.md5(file.read()).hexdigest()}
    entries.append(entry)
print(json.dumps(entries))
' "$folder" "$hashes"
        ;;
    cat) cat -- "$(path "$1")" ;;
    copy)
        [ "$1 $2 $3 $4" = "--stats 1s --stats-log-level NOTICE" ]
        shift 4
        printf '%s\n' "${RCLONE_DRIVE_CHUNK_SIZE-unset}" >> "$FAKE_ROOT/rclone-chunk-size"
        source=$(path "$1")
        target=$(path "$2")
        exclusion=${3-}
        if [ "$exclusion" = --exclude ]; then [ "$4" = /manifest.toml ]; fi
        case "${FAKE_RCLONE_FAIL_COPY-}" in
            notice)
                echo '{"level":"notice","msg":"fake copy stopped"}' >&2
                stats_if_requested
                exit 1
                ;;
            all|"${target##*/}")
                # This process exists until holo has read its exit status.
                (
                    while kill -0 "$$"; do sleep 0.01; done
                    touch "$FAKE_ROOT/rclone-copy-ended"
                ) > /dev/null 2>&1 &
                echo '{"level":"error","msg":"fake copy failed"}' >&2
                echo '{"level":"error","msg":"failed to set directory modtime"}' >&2
                echo '{"level":"notice","msg":"copy retries finished"}' >&2
                exit 1
                ;;
        esac
        mkdir -p "$target"
        block_if_requested
        stats_if_requested
        transfer_files
        case "${FAKE_RCLONE_DAMAGE-}" in
            size) truncate -s 1 "$target/holo.tar.zst" ;;
            hash) dd if=/dev/zero of="$target/holo.tar.zst" bs=1 count=1 conv=notrunc status=none ;;
            host) sed -i 's/^host = "[^"]*"/host = "other"/' "$target/manifest.toml" ;;
        esac
        touch "$FAKE_ROOT/rclone-copy-ended"
        ;;
    check)
        [ "$1" = --one-way ] && [ "$4 $5" = "--exclude /manifest.toml" ]
        source=$(path "$2")
        target=$(path "$3")
        exclusion=$4
        transfer_files
        unchecked_if_requested
        echo '{"level":"notice","msg":"2 matching files"}' >&2
        ;;
    config)
        [ "$*" = redacted ]
        [ "${FAKE_RCLONE_CONFIG-}" != unreadable ]
        printf '%s\n' "${FAKE_RCLONE_CONFIG-; empty config}"
        ;;
    backend)
        [ "$1" = features ]
        if [ "${FAKE_RCLONE_HASHES-}" = none ]; then
            echo '{"Name":"fake","Hashes":[]}'
        else
            echo '{"Name":"fake","Hashes":["md5"]}'
        fi
        ;;
    cryptcheck)
        if [ "${FAKE_RCLONE_CRYPT-}" != 1 ]; then
            echo '{"level":"error","msg":"fake: not a crypt remote"}' >&2
            exit 1
        fi
        [ "$1" = --one-way ]
        source=$(path "$2")
        target=$(path "$3")
        exclusion=${4-}
        operation=check
        FAKE_RCLONE_HASHES=
        transfer_files
        unchecked_if_requested
        ;;
    copyto)
        source=$(path "$1")
        target=$(path "$2")
        if within_max_size "$source"; then cp -- "$source" "$target"; fi
        ;;
    moveto) block_if_requested; mv -- "$(path "$1")" "$(path "$2")" ;;
    delete)
        [ "$2 $3" = "--exclude /holo-expiring" ]
        folder=$(path "$1")
        if [ "${FAKE_RCLONE_DELETE_FAILURE-}" = 1 ]; then
            # Like a backend that deletes file by file and fails half way.
            find "$folder" -type f ! -path "$folder/holo-expiring" -print -quit | xargs rm --
            exit 1
        fi
        find "$folder" -type f ! -path "$folder/holo-expiring" -delete
        ;;
    purge)
        if [ "${FAKE_RCLONE_PURGE_FAILURE-}" = 1 ]; then
            # Like a backend that deletes file by file: the marker goes first.
            rm -f -- "$(path "$1")/holo-expiring"
            exit 1
        fi
        rm -r -- "$(path "$1")"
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

const FIRST_RUN: &str = "20000101T000000Z";
const SECOND_RUN: &str = "20000102T000000Z";
const THIRD_RUN: &str = "20000103T000000Z";

fn bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        common::bin_dir(
            "holo-backup-bins",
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
        fx.write("config/config.toml", &format!(
            "data_dir = \"{root}/data\"\nbackup_dir = \"{root}/backups\"\n[stacks]\nmedia = \"{root}/stack\"\n"
        ));
        fx.write("config/env.toml", "TOKEN = \"sample-secret-value\"\n");
        fx.write("stack/.holo-stack", "");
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
        self.write(&format!("data/{name}/data"), "app data\n");
    }

    fn with_rclone() -> Self {
        let fx = Self::new();
        fx.app("alpha");
        common::write_executable(&fx.path("bin/rclone"), RCLONE);
        fx.holo()
            .args(["config", "set", "hostname", "host"])
            .assert()
            .success();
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

    fn holo(&self) -> Command {
        let local_bin = self.path("bin");
        let mut command = self.0.std_command(
            assert_cmd::cargo::cargo_bin!("holo"),
            &[&local_bin, bin()],
            "config/config.toml",
            "xdg-data",
        );
        command
            .env("DOCKER_LOG", self.path("docker.log"))
            .env("FAKE_ROOT", self.0.root());
        command
    }

    fn create(&self) -> Command {
        let mut cmd = self.holo();
        cmd.args(["backup", "create"]);
        cmd
    }

    fn remote(&self) -> Command {
        let mut cmd = self.holo();
        cmd.env("HOLO_BACKUP_REMOTE", "copy:servers");
        cmd
    }

    fn remote_create(&self) -> Command {
        let mut cmd = self.remote();
        cmd.args(["backup", "create"]);
        cmd
    }

    fn remote_host(&self, host: &str) -> PathBuf {
        self.path("remote/servers").join(host)
    }

    fn move_to_remote(&self, name: &str, host: &str) -> PathBuf {
        let folder = self.remote_host(host);
        fs::create_dir_all(&folder).unwrap();
        let remote = folder.join(name);
        fs::rename(self.path("backups").join(name), &remote).unwrap();
        remote
    }

    fn rclone_log(&self) -> String {
        fs::read_to_string(self.path("rclone.log")).unwrap()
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

    fn run(&self) -> PathBuf {
        let runs: Vec<_> = fs::read_dir(self.path("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(runs.len(), 1, "{runs:?}");
        runs[0].clone()
    }

    fn seed_run(&self, name: &str) -> PathBuf {
        self.create()
            .env("HOLO_BACKUP_KEEP_LOCAL", "1000")
            .assert()
            .success();
        self.move_latest_run(name)
    }

    fn move_latest_run(&self, name: &str) -> PathBuf {
        let latest = fs::read_dir(self.path("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .max()
            .unwrap();
        let old = self.path("backups").join(name);
        fs::rename(latest, &old).unwrap();
        old
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap()
    }
}

fn members(path: &Path) -> Vec<PathBuf> {
    let file = fs::File::open(path).unwrap();
    let data = zstd::Decoder::new(file).unwrap();
    tar::Archive::new(data)
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().path().unwrap().into_owned())
        .collect()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn backup_refuses_app_data_that_overlaps_a_stack() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");

    for extra in [&[][..], &["--dry-run"], &["beta", "--dry-run"]] {
        fx.create()
            .args(extra)
            .env("HOLO_DATA_DIR", fx.path("stack"))
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "the data folder of app `alpha` ({}) overlaps stack `media` ({}); \
                 holo backs up stack files and app data apart, so set data_dir to a folder outside \
                 the stacks and move the app data there",
                fx.path("stack/alpha").display(),
                fx.path("stack").display()
            )));
        assert!(!fx.path("backups").exists());
    }
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn verbose_backup_and_restore_log_each_helper_command() {
    let fx = Fixture::new();
    fx.app("alpha");
    let mut backup = fx.holo();
    backup
        .args(["-v", "backup", "create"])
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("docker run --rm -i --pull never"))
        .stderr(predicate::str::contains("--mount type=bind,\"source="))
        .stderr(predicate::str::contains("__helper archive"));

    let mut restore = fx.holo();
    restore
        .args(["-v", "restore", "latest", "alpha", "--discard-old"])
        .assert()
        .success()
        .stderr(predicate::str::contains("__helper extract"))
        .stderr(predicate::str::contains("__helper exchange"));
}

#[test]
fn a_dangling_data_link_fails_only_its_own_app() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    // Real services bind their data folders, and their containers run.
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {
                "alpha": {"volumes": [{"type": "bind", "source": fx.path("data/alpha")}]},
                "beta": {"volumes": [{"type": "bind", "source": fx.path("data/beta")}]}
            }
        })
        .to_string(),
    );
    fx.write("running", "aa\nbb\n");
    let containers = [
        container_line(&fx, "aa", "alpha", "data/alpha", "bridge", "null", false),
        container_line(&fx, "bb", "beta", "data/beta", "bridge", "null", false),
    ];
    fx.write("inspected", &containers.concat());
    fs::remove_dir_all(fx.path("data/alpha")).unwrap();
    std::os::unix::fs::symlink(fx.path("missing/alpha"), fx.path("data/alpha")).unwrap();

    fx.create().args(["beta", "--dry-run"]).assert().success();
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app alpha failed"));
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    let log = fx.log();
    assert!(
        log.contains("stop bb\n") && log.contains("start bb\n"),
        "{log}"
    );
}

#[test]
fn archive_progress_reports_bytes_and_uses_an_earlier_size_only_as_an_estimate() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("data/alpha/extra", "an extra file in the earlier run");

    let first = fx
        .create()
        .env("HOLO_TEST_PROGRESS_MS", "20")
        .env("FAKE_SLOW_HELPER", "archive")
        .assert()
        .success();
    let previous = fx.move_latest_run(FIRST_RUN);
    let total = holo_log::size(
        fs::metadata(previous.join("apps/alpha.tar.zst"))
            .unwrap()
            .len(),
    );
    first
        .stderr(predicate::str::contains(
            "→ archiving alpha (stopped)\n    ",
        ))
        .stderr(predicate::str::contains(format!("    {total} · ")))
        .stderr(predicate::str::contains(" of ~").not());
    fs::remove_file(fx.path("data/alpha/extra")).unwrap();

    let output = fx
        .create()
        .env("HOLO_TEST_PROGRESS_MS", "20")
        .env("FAKE_SLOW_HELPER", "archive")
        .assert()
        .success();
    let done = holo_log::size(
        fs::metadata(fx.run().join("apps/alpha.tar.zst"))
            .unwrap()
            .len(),
    );
    output
        .stderr(predicate::str::contains(
            "→ archiving alpha (stopped)\n    ",
        ))
        .stderr(predicate::str::contains(format!(
            "    {done} of ~{total} · "
        )));

    fx.move_latest_run(SECOND_RUN);
    fx.create()
        .arg("-vv")
        .env("HOLO_TEST_PROGRESS_MS", "20")
        .env("FAKE_SLOW_HELPER", "archive")
        .assert()
        .success()
        .stderr(predicate::str::contains(" B/s").not());
}

#[test]
fn parallel_archives_report_both_apps_and_keep_reporting_after_one_finishes() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    let output = fx
        .create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("HOLO_TEST_PARALLEL_ARCHIVES", "1")
        .env("HOLO_TEST_PROGRESS_MS", "20")
        .env("FAKE_SLOW_HELPER", "archive")
        .env("FAKE_SLOW_ARCHIVE_APP", "alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("archiving alpha (snapshot)"))
        .stderr(predicate::str::contains("archiving beta (snapshot)"));
    let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
    let (overlap, after_beta) = stderr.split_once("✓ archived beta").unwrap();
    let (alpha_only, _) = after_beta.split_once("✓ archived alpha").unwrap();
    let alpha = overlap.lines().find(|line| line.starts_with("    alpha: "));
    let beta = overlap.lines().find(|line| line.starts_with("    beta: "));
    let solo = alpha_only.lines().find(|line| {
        line.strip_prefix("    ").is_some_and(|text| {
            text.starts_with(|c: char| c.is_ascii_digit()) && text.contains("/s")
        })
    });
    assert!(
        alpha.is_some() && beta.is_some() && solo.is_some(),
        "{stderr}"
    );
    eprintln!(
        "{}\n{}\n✓ archived beta{}\n{}",
        alpha.unwrap(),
        beta.unwrap(),
        after_beta.lines().next().unwrap(),
        solo.unwrap()
    );
}

#[test]
fn a_run_contains_private_archives_and_passes_exact_helper_flags() {
    let fx = Fixture::new();
    fx.app("media");
    fx.app("library");
    fx.write("stack/media/.disabled", "");
    fx.write("stack/.env", "KEY=sample-secret-value\n");
    fx.write("stack/.compose.auto.ingress.yml", "generated");
    // Generation only migrates the stack root. The former name must reach
    // the archive filter to test that it is excluded there.
    fx.write("stack/media/compose.auto.ingress.yml", "generated");
    fx.create()
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("sample-secret-value").not());
    let run = fx.run();
    assert_eq!(mode(&run), 0o700);
    assert_eq!(mode(&run.join("apps")), 0o700);
    for file in [
        "holo.tar.zst",
        "manifest.toml",
        "apps/media.tar.zst",
        "apps/library.tar.zst",
    ] {
        assert_eq!(mode(&run.join(file)), 0o600);
    }
    check_config_members(&fx, &run);
    assert_eq!(
        members(&run.join("apps/media.tar.zst")),
        [PathBuf::from("./"), PathBuf::from("data")]
    );
    let log = fx.log();
    assert_eq!(
        log.matches("import --change LABEL holo.managed=true - holo-helper:empty")
            .count(),
        1
    );
    let exe = assert_cmd::cargo::cargo_bin!("holo")
        .canonicalize()
        .unwrap();
    let source = fx.path("data/media");
    let exe = exe.display();
    let source = source.display();
    let expected = format!(
        r#" --cap-add DAC_READ_SEARCH --mount type=bind,"source={source}","target={source}",readonly --mount type=bind,"source={exe}","target={exe}",readonly --entrypoint {exe} holo-helper:empty __helper archive {source} "#
    );
    let line = log.lines().find(|line| line.contains(&expected)).unwrap();
    assert!(line.starts_with("run --rm -i --pull never --log-driver none --network none --read-only --user 0:0 --cap-drop ALL --security-opt no-new-privileges --label holo.managed=true --label holo.helper=1 --name holo-helper-"), "{line}");
    assert!(!line.contains("backups"));
}

// A backup reads each stack's Compose configuration, but must leave the
// stack's generated files as they are, in a dry run and in a real run.
#[test]
fn a_backup_leaves_the_generated_files_alone() {
    for dry_run in [true, false] {
        let fx = Fixture::new();
        fx.app("media");
        fx.write("stack/.compose.auto.yml", "# published by up\n");
        let mut create = fx.create();
        if dry_run {
            create.arg("--dry-run");
        }
        create.assert().success();
        assert_eq!(
            fs::read_to_string(fx.path("stack/.compose.auto.yml")).unwrap(),
            "# published by up\n"
        );
        for file in [".compose.auto.labels.yml", ".compose.auto.next.yml"] {
            assert!(!fx.path("stack").join(file).exists(), "{dry_run}: {file}");
        }
        let leftover_views: Vec<_> = fs::read_dir(fx.path("stack"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".compose.auto.view.")
            })
            .collect();
        assert!(leftover_views.is_empty(), "{dry_run}: {leftover_views:?}");
        assert!(
            fx.log().lines().any(|line| {
                line.starts_with("compose -f .compose.auto.view.")
                    && line.ends_with(".yml --profile * config --format json")
            }),
            "{dry_run}: {}",
            fx.log()
        );
    }
}

fn check_config_members(fx: &Fixture, run: &Path) {
    assert!(fx.path("stack/media/compose.auto.ingress.yml").is_file());
    let config = members(&run.join("holo.tar.zst"));
    for member in [
        "config/config.toml",
        "config/env.toml",
        "stacks/0/.holo-stack",
        "stacks/0/.env",
        "stacks/0/media/.disabled",
        // holo generates files only in the stack root, so this one is the user's.
        "stacks/0/media/compose.auto.ingress.yml",
    ] {
        assert!(config.contains(&PathBuf::from(member)), "{config:?}");
    }
    for member in [
        "stacks/0/.compose.auto.yml",
        "stacks/0/.compose.auto.ingress.yml",
    ] {
        assert!(!config.contains(&PathBuf::from(member)), "{config:?}");
    }
}

#[test]
fn a_failed_app_leaves_a_final_run_with_other_archives() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.create()
        .env("FAKE_FAILED_APP", "alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alpha failed"));
    let run = fx.run();
    assert!(!run.to_string_lossy().ends_with(".partial"));
    assert!(!run.join("apps/alpha.tar.zst").exists());
    assert!(run.join("apps/beta.tar.zst").is_file());
    let manifest = fs::read_to_string(run.join("manifest.toml")).unwrap();
    assert!(manifest.contains("status = \"failed\""), "{manifest}");
}

#[test]
fn a_dynamically_linked_helper_gets_a_static_release_hint() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create()
        .env("FAKE_STATIC_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("use the static release binary"));
}

#[test]
fn another_run_cannot_take_the_lock() {
    let fx = Fixture::new();
    let lock = fs::File::create(fx.path("config/backup.lock")).unwrap();
    lock.try_lock().unwrap();
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "another holo command holds the backup lock",
        ));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_backup_folder_inside_data_is_refused() {
    let fx = Fixture::new();
    let dir = fx.path("data/backups");
    fx.create()
        .env("HOLO_BACKUP_DIR", &dir)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("inside data_dir"));
    assert!(!dir.exists());
}

#[test]
fn unreadable_stack_files_are_skipped() {
    let fx = Fixture::new();
    fx.write("stack/private", "");
    fx.write("stack/settings/restricted/file", "");
    fx.write("stack/becomes-unreadable", "original");
    let unreadable = fx.path("stack/becomes-unreadable");
    let path = fx.path("stack/private");
    let restricted = fx.path("stack/settings/restricted");
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&path).is_ok() {
        fs::set_permissions(&restricted, fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("stack/private"));
    let run = fx.run();
    assert!(!members(&run.join("holo.tar.zst")).contains(&PathBuf::from("stacks/0/private")));
    assert!(
        fs::read_to_string(run.join("manifest.toml"))
            .unwrap()
            .contains("stack/private")
    );
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let restored = restore(&fx).arg("--config").output().unwrap();
    let overwrite = restore(&fx)
        .args(["--config", "--overwrite-config"])
        .output()
        .unwrap();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
    overwrite.assert().success();
    restored
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "skip identical {}",
            fx.path("stack").display()
        )))
        .stderr(predicate::str::contains(format!(
            "not compared, holo can't read it: {}",
            unreadable.display()
        )));
    assert!(restricted.join("file").is_file());
}

#[test]
fn a_skipped_stack_file_whose_name_is_not_utf8_still_finishes_the_run() {
    use std::os::unix::ffi::OsStrExt as _;
    let fx = Fixture::new();
    let path = fx
        .path("stack")
        .join(std::ffi::OsStr::from_bytes(b"name\xe9"));
    fs::write(&path, "").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&path).is_ok() {
        return;
    }
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("stack/name\u{FFFD}"));
    let run = fx.run();
    let manifest = fs::read_to_string(run.join("manifest.toml")).unwrap();
    assert!(manifest.contains("stack/name\u{FFFD}"), "{manifest}");
    restore(&fx)
        .arg("--config")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "skip identical {}",
            fx.path("stack").display()
        )));
}

#[test]
fn a_skipped_socket_whose_name_is_not_utf8_keeps_the_stack_identical() {
    use std::os::unix::ffi::OsStrExt as _;
    let fx = Fixture::new();
    let path = fx
        .path("stack")
        .join(std::ffi::OsStr::from_bytes(b"sock\xe9"));
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("stack/sock\u{FFFD}"));
    restore(&fx)
        .arg("--config")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "skip identical {}",
            fx.path("stack").display()
        )));
}

#[test]
fn a_skipped_non_utf8_name_never_hides_an_archived_sibling() {
    use std::os::unix::ffi::OsStrExt as _;
    let fx = Fixture::new();
    let stack = fx.path("stack");
    let socket = stack.join(std::ffi::OsStr::from_bytes(b"sock\xe8"));
    let file = stack.join(std::ffi::OsStr::from_bytes(b"sock\xe9"));
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    fs::write(&file, "archived").unwrap();
    fx.create().assert().success();
    let identical = format!("skip identical {}", stack.display());
    restore(&fx)
        .arg("--config")
        .assert()
        .success()
        .stderr(predicate::str::contains(identical.as_str()));
    fs::write(&file, "changed").unwrap();
    restore(&fx)
        .arg("--config")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--overwrite-config"));
    fs::remove_file(&file).unwrap();
    restore(&fx)
        .arg("--config")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--overwrite-config"));
    restore(&fx)
        .args(["--config", "--overwrite-config"])
        .assert()
        .success()
        .stderr(predicate::str::contains(identical.as_str()).not());
    assert_eq!(fs::read_to_string(&file).unwrap(), "archived");
}

#[test]
fn backup_is_built_in_and_the_helper_is_hidden() {
    let fx = Fixture::new();
    let help = fx.holo().arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    let commands: Vec<_> = help
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(commands.contains(&"backup"));
    assert!(commands.contains(&"restore"));
    assert!(!help.contains("__helper"));
    fx.create().assert().success();
    for name in ["backup", "restore"] {
        fx.holo()
            .args(["plugin", "add", name, "example/holo-plugin"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("built-in command"));
    }
}

#[test]
fn backup_merges_rules_keeps_empty_folders_and_warns_about_uncovered_mounts() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("stack/alpha/backup.toml", "exclude = [\"file-rule\"]\n");
    for path in ["file-rule", "label-rule/large", "option-rule", "kept"] {
        fx.write(&format!("data/alpha/{path}"), "data");
    }
    let data = fx.path("data");
    fx.write("stack/resolved.json", &format!(
        r#"{{"services":{{"web":{{"labels":{{"holo.backup.exclude":"label-rule/"}},"environment":{{"TOKEN":"sample-secret-value"}},"volumes":[{{"type":"bind","source":"{}/alpha"}},{{"type":"bind","source":"{}/uncovered"}},{{"type":"volume","source":"cache"}}]}}}}}}"#,
        data.display(), data.display()
    ));
    fx.create()
        .args(["--exclude", "option-rule"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("volume cache is not backed up"))
        .stderr(predicate::str::contains("is outside every app folder"))
        .stderr(predicate::str::contains("generated compose").not())
        .stderr(predicate::str::contains("sample-secret-value").not());
    let archive = fx.run().join("apps/alpha.tar.zst");
    let mut paths = members(&archive);
    paths.sort();
    assert_eq!(
        paths,
        ["./", "data", "kept", "label-rule"].map(PathBuf::from)
    );
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    for source in ["backup.toml", "holo.backup.exclude on web", "--exclude"] {
        assert!(manifest.contains(source), "{manifest}");
    }
}

#[test]
fn backup_reads_a_doubled_dollar_sign_in_labels_as_one() {
    let fx = Fixture::new();
    fx.app("alpha");
    for path in ["$RECYCLE.BIN/sample", "kept"] {
        fx.write(&format!("data/alpha/{path}"), "data");
    }
    // Interpolated `docker compose config` output doubles every `$`.
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({"services": {"web": {
            "labels": {"holo.backup.exclude": "/$$RECYCLE.BIN/"},
            "volumes": [{"type": "bind", "source": fx.path("data/alpha")}]
        }}})
        .to_string(),
    );
    fx.create().assert().success();
    let mut paths = members(&fx.run().join("apps/alpha.tar.zst"));
    paths.sort();
    assert_eq!(
        paths,
        ["./", "$RECYCLE.BIN", "data", "kept"].map(PathBuf::from)
    );
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(manifest.contains("/$RECYCLE.BIN/"), "{manifest}");
    assert!(!manifest.contains("$$"), "{manifest}");
}

fn with_exclusion_label(pattern: &str) -> Fixture {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({"services": {"web": {
            "labels": {"holo.backup.exclude": pattern},
            "volumes": [{"type": "bind", "source": fx.path("data/alpha")}]
        }}})
        .to_string(),
    );
    fx
}

#[test]
fn backup_exclusion_preview_masks_stored_values() {
    let fx = with_exclusion_label("/cache-sample-secret-value");
    fx.create()
        .arg("--dry-run")
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("sample-secret-value").not())
        .stderr(predicate::str::contains(
            "exclude /cache-******** from holo.backup.exclude on web",
        ));
}

#[test]
fn backup_exclusion_is_masked_in_the_helper_log_but_still_applies() {
    let fx = with_exclusion_label("/cache-sample-secret-value");
    fx.write("data/alpha/cache-sample-secret-value", "excluded");
    fx.write("data/alpha/cache-keep", "kept");
    fx.holo()
        .args(["-v", "backup", "create", "--live"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("sample-secret-value").not())
        .stderr(predicate::str::contains("--exclude=/cache-********"));

    let mut paths = members(&fx.run().join("apps/alpha.tar.zst"));
    paths.sort();
    assert_eq!(paths, ["./", "cache-keep", "data"].map(PathBuf::from));
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(manifest.contains("/cache-sample-secret-value"));
}

#[test]
fn backup_exclusion_errors_name_the_source_without_the_stored_value() {
    let fx = with_exclusion_label("*.tmp\n/cache-sample-secret-value/{invalid");
    fx.create()
        .arg("--dry-run")
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("holo.backup.exclude on web"))
        .stderr(predicate::str::contains("sample-secret-value").not())
        .stderr(predicate::str::contains("pattern 2"));
}

#[test]
fn backup_applies_skip_labels_from_inactive_profiles() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("job");
    fx.write(
        "stack/resolved-all.json",
        &serde_json::json!({
            "services": {"job": {
                "profiles": ["nightly"],
                "labels": {"holo.backup.skip": "true"},
                "volumes": [{"type": "bind", "source": fx.path("data/job")}]
            }}
        })
        .to_string(),
    );

    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("skip app job"));
    let apps = fx.run().join("apps");
    assert!(apps.join("alpha.tar.zst").is_file());
    assert!(!apps.join("job.tar.zst").exists());
}

#[test]
fn backup_applies_active_profile_labels_when_all_profiles_fail() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/resolved.json",
        &serde_json::json!({
            "services": {"web": {
                "labels": {"holo.backup.exclude": "data"},
                "volumes": [{"type": "bind", "source": fx.path("data/alpha")}]
            }}
        })
        .to_string(),
    );

    fx.create()
        .env("FAKE_COMPOSE_PROFILE_FAILURE", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("could not resolve stack").not());
    let log = fx.log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines.windows(2).any(|pair| {
            let Some(view) = pair[0]
                .strip_prefix("compose -f ")
                .and_then(|rest| rest.strip_suffix(" --profile * config --format json"))
            else {
                return false;
            };
            view.strip_prefix(".compose.auto.view.")
                .and_then(|rest| rest.strip_suffix(".yml"))
                .is_some()
                && pair[1] == format!("compose -f {view} config --format json")
        }),
        "{log}"
    );
    assert_eq!(
        members(&fx.run().join("apps/alpha.tar.zst")),
        [PathBuf::from("./")]
    );
}

#[test]
fn explicit_addresses_override_skip() {
    for explicit in [false, true] {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write("stack/alpha/backup.toml", "skip = true\n");
        let mut command = fx.create();
        if explicit {
            command.arg("media/alpha");
        }
        command
            .assert()
            .success()
            .stderr(predicate::str::contains(if explicit {
                "address overrides skip for alpha"
            } else {
                "skip app alpha"
            }));
        assert_eq!(fx.run().join("apps/alpha.tar.zst").exists(), explicit);
    }
}

#[test]
fn unknown_address_is_rejected_before_compose_or_backup_writes() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create()
        .arg("unregistered/alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "unknown app address `unregistered/alpha`",
        ));
    assert!(!fx.path("backups").exists());
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn unsupported_service_names_do_not_block_backup_or_restore_of_other_apps() {
    let fx = Fixture::new();
    fx.app("my_app");
    fx.app("bad:name");
    let longest_supported = "é".repeat(114);
    fx.app(&longest_supported);
    fx.app(&format!("{longest_supported}x"));
    fx.write("stack/bad:name/backup.toml", "skip = 'invalid rule'");
    fx.write(
        "stack/resolved.json",
        &format!(
            r#"{{"services":{{
                "other":{{
                    "labels":{{"holo.backup.exclude":"cache"}},
                    "volumes":[{{"type":"bind","source":"{unsupported}"}}]
                }},
                "mixed":{{
                    "labels":{{"holo.backup.skip":"true"}},
                    "volumes":[
                        {{"type":"bind","source":"{unsupported}"}},
                        {{"type":"bind","source":"{supported}"}}
                    ]
                }}
            }}}}"#,
            unsupported = fx.path("data/bad:name").display(),
            supported = fx.path("data/my_app").display(),
        ),
    );

    fx.create()
        .arg("media/bad:name")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Docker bind paths cannot contain ':'",
        ));
    assert!(!fx.path("backups").exists());
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("skipping app media/bad:name"))
        .stderr(predicate::str::contains("use at most 228 bytes"))
        .stderr(predicate::str::contains(
            "ignoring backup labels of Compose service `mixed`",
        ));
    assert!(fx.run().join("apps/my_app.tar.zst").is_file());
    assert!(
        fx.run()
            .join(format!("apps/{longest_supported}.tar.zst"))
            .is_file()
    );
    assert_eq!(fx.run().join("apps").read_dir().unwrap().count(), 2);
    fx.holo()
        .args(["backup", "verify", "latest"])
        .assert()
        .success();

    restore(&fx)
        .arg("media/bad:name")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Docker bind paths cannot contain ':'",
        ));
    fx.write("data/my_app/data", "changed");
    restore(&fx).arg("--apps").assert().success();
    assert_eq!(
        fs::read_to_string(fx.path("data/my_app/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn an_unattributable_label_names_the_compose_service() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/resolved.json",
        r#"{"services":{"web":{"labels":{"holo.backup.skip":"true"}}}}"#,
    );
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Compose service `web` must bind an app folder",
        ));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_stack_that_does_not_resolve_uses_its_settings_file() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("stack/alpha/backup.toml", "exclude = [\"data\"]");
    fx.create()
        .env("FAKE_COMPOSE_FAILURE", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("could not resolve stack media"));
    assert_eq!(
        members(&fx.run().join("apps/alpha.tar.zst")),
        [PathBuf::from("./")]
    );
    assert!(
        fs::read_to_string(fx.run().join("manifest.toml"))
            .unwrap()
            .contains("labels_unread = true")
    );
}

fn container_line(
    fx: &Fixture,
    id: &str,
    name: &str,
    folder: &str,
    network: &str,
    stop: &str,
    auto_remove: bool,
) -> String {
    format!(
        "\"{id}\" \"/{name}\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"RW\":true}}] \"{network}\" {stop} {auto_remove} false\n",
        fx.path(folder).display(),
    )
}

fn stop_fixture() -> Fixture {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("running", "aa\nbb\ncc\ndd\n");
    let mounts = [
        container_line(&fx, "aa", "provider", "data/alpha", "bridge", "null", false),
        container_line(
            &fx,
            "bb",
            "dependent",
            "other",
            "container:aa",
            "null",
            false,
        ),
        container_line(
            &fx,
            "cc",
            "live",
            "data/alpha",
            "bridge",
            "\"false\"",
            false,
        ),
        container_line(&fx, "dd", "broad", "data", "bridge", "null", false),
    ];
    fx.write("inspected", &mounts.concat());
    fx
}

const AUTO_REMOVE_ERROR: &str = "container job is removed when it stops (--rm), so holo cannot start it again; \
                                wait until it ends or stop it, then run again";

const PAUSED_ERROR: &str = "container job is paused, and Docker resumes a paused container to stop it; \
                            unpause or stop it, then run again";

/// Adds the paused container `job`, which writes into the app `alpha`.
fn add_paused_writer(fx: &Fixture) {
    let job = container_line(fx, "ee", "job", "data/alpha", "bridge", "null", false)
        .replace(" false false\n", " false true\n");
    let inspected = fs::read_to_string(fx.path("inspected")).unwrap();
    fx.write("inspected", &(inspected + &job));
}

fn add_auto_remove_writer(fx: &Fixture) {
    let job = container_line(fx, "ee", "job", "data/alpha", "bridge", "null", true);
    let inspected = fs::read_to_string(fx.path("inspected")).unwrap();
    fx.write("inspected", &(inspected + &job));
    fx.write("running", "aa\nbb\ncc\ndd\nee\n");
}

fn check_stop_order(log: &str) {
    let stop_dependent = log.find("stop bb\n").unwrap();
    let stop_provider = log.find("stop aa\n").unwrap();
    let archive = log.find(" __helper archive ").unwrap();
    let start_provider = log.find("start aa\n").unwrap();
    let start_dependent = log.find("start bb\n").unwrap();
    assert!(stop_dependent < stop_provider && stop_provider < archive);
    assert!(archive < start_provider && start_provider < start_dependent);
}

fn check_stops_under_step(stderr: &str, kept: usize) {
    // The stops and starts are details of the app's archiving step.
    let announced = stderr.find("→ archiving alpha (stopped)").unwrap();
    let archived = stderr.find("✓ archived alpha").unwrap();
    assert!(announced < kept, "{stderr}");
    assert!(
        stderr.find("starting dependent").unwrap() < archived,
        "{stderr}"
    );
}

#[test]
fn stops_dependents_before_providers_and_skips_opt_out_and_broad_binds() {
    let fx = stop_fixture();
    let output = fx
        .create()
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "container broad binds all of data_dir",
        ));
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);
    let kept = stderr
        .find("keeping live running (holo.backup.stop: \"false\")")
        .unwrap();
    let stop = stderr.find("stopping dependent").unwrap();
    assert!(kept < stop && stop < stderr.find("stopping provider").unwrap());
    let start = stderr.find("starting provider").unwrap();
    assert!(start < stderr.find("starting dependent").unwrap());
    check_stops_under_step(&stderr, kept);
    assert!(!stderr.contains(" aa"), "{stderr}");
    let log = fx.log();
    check_stop_order(&log);
    assert!(!log.contains("stop cc\n"));
    assert!(!log.contains("stop dd\n"));
    assert!(!log.contains(".Config.Env"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn writable_app_binds_take_priority_over_broad_binds() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("running", "aa\nbb\ncc\n");
    fx.write(
        "inspected",
        &format!(
            concat!(
                r#""aa" "/reader" [{{"Type":"bind","Source":"/","RW":false}}] "bridge" null false false"#,
                "\n",
                r#""bb" "/reader-writer" [{{"Type":"bind","Source":"/","RW":false}},"#,
                r#"{{"Type":"bind","Source":"{app}","RW":true}}] "bridge" null false false"#,
                "\n",
                r#""cc" "/broad-writer" [{{"Type":"bind","Source":"{app}","RW":true}},"#,
                r#"{{"Type":"bind","Source":"{data}","RW":true}}] "bridge" null false false"#,
                "\n",
            ),
            app = fx.path("data/alpha").display(),
            data = fx.path("data").display(),
        ),
    );
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("binds all of data_dir").not());
    let log = fx.log();
    assert!(!log.contains("stop aa\n"), "{log}");
    assert!(
        log.contains("stop bb\n") && log.contains("start bb\n"),
        "{log}"
    );
    assert!(
        log.contains("stop cc\n") && log.contains("start cc\n"),
        "{log}"
    );
}

#[test]
fn a_failed_helper_still_restarts_the_containers() {
    let fx = stop_fixture();
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    check_stop_order(&fx.log());
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn live_backup_does_not_stop_containers() {
    let fx = stop_fixture();
    fx.create()
        .arg("--live")
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success();
    assert!(!fx.path("btrfs.log").exists());
    let log = fx.log();
    assert!(!log.lines().any(|line| line.starts_with("inspect --format")));
    assert!(!log.contains("stop aa"));
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(manifest.contains("mode = \"live\""));
}

#[test]
fn a_run_recovers_the_journal_and_sweeps_stale_helpers() {
    let fx = Fixture::new();
    fx.write(
        "config/backup-stopped",
        "app = 'alpha'\nids = ['aa', 'bb']\n",
    );
    fx.write("existing", "bb\n");
    fx.write("helpers", "1a\n");
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("container aa no longer exists"));
    let log = fx.log();
    assert!(!log.contains("start aa"));
    assert!(log.find("start bb").unwrap() < log.find("kill 1a").unwrap());
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn the_journal_names_the_containers_it_restarts() {
    let fx = stop_fixture();
    fx.create().env("FAKE_START_FAIL", "aa").assert().code(1);
    let journal = fs::read_to_string(fx.path("config/backup-stopped")).unwrap();
    assert!(
        journal.lines().any(|line| line == "ids = [\"aa\"]"),
        "{journal}"
    );
    assert!(
        journal.lines().any(|line| line == "names = [\"provider\"]"),
        "{journal}"
    );
    fx.write("existing", "aa\n");
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.create()
        .arg("unknown")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("starting provider"));
    assert!(fx.log().contains("start aa\n"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn signals_kill_the_helper_and_restart_the_containers() {
    for signal in ["-INT", "-TERM", "-HUP"] {
        let fx = stop_fixture();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut child = fx
            .create()
            .env("FAKE_HANG", "1")
            .env("FAKE_KILL_FAIL", if signal == "-HUP" { "1" } else { "0" })
            .stdout(std::process::Stdio::null())
            .stderr(writer)
            .spawn()
            .unwrap();
        wait_for(&fx.path("ready"));
        assert!(
            Command::new("kill")
                .args([signal, &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(child.wait().unwrap().code(), Some(130));
        check_stop_order(&fx.log());
        assert!(!fx.path("config/backup-stopped").exists());
        assert!(fx.run().extension().is_some_and(|ext| ext == "partial"));
    }
}

#[test]
fn an_interrupted_backup_or_restore_reports_restart_failure() {
    for (operation, fx, helper_op) in [
        ("backup", stop_fixture(), "archive"),
        ("restore", backed_up(), "exchange"),
    ] {
        let mut command = if operation == "backup" {
            fx.create()
        } else {
            let mut command = restore(&fx);
            command.arg("alpha");
            command
        };
        let child = command
            .env("FAKE_HANG_OP", helper_op)
            .env("FAKE_START_FAIL", "aa")
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        wait_for(&fx.path("ready"));
        assert!(
            Command::new("kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let failure = stderr
            .find("containers could not be started; fix the Docker errors and rerun")
            .unwrap_or_else(|| panic!("{stderr}"));
        assert!(failure < stderr.find(&format!("{operation} interrupted")).unwrap());
        assert!(stderr[failure..].contains("backup-stopped"), "{stderr}");
        assert_eq!(output.status.code(), Some(130));
        let journal = fs::read_to_string(fx.path("config/backup-stopped")).unwrap();
        assert!(journal.contains("ids = [\"aa\"]"), "{journal}");
    }
}

fn wait_for(path: &Path) {
    for _ in 0..500 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(path.exists(), "{} did not appear", path.display());
}

#[test]
fn a_snapshot_is_shared_and_removed_even_when_an_app_fails() {
    for failed in [false, true] {
        let fx = stop_fixture();
        fx.app("beta");
        fx.write("data/.holo-snapshot-20260301T000000Z/old", "");
        let mut command = fx.create();
        command.env("HOLO_TEST_SNAPSHOT", "1");
        if failed {
            command.env("FAKE_FAILED_APP", "alpha");
        }
        let output = command.assert().code(i32::from(failed));
        let stderr = String::from_utf8_lossy(&output.get_output().stderr);
        assert!(
            !stderr.contains("cannot read default subvolume id"),
            "{stderr}"
        );
        assert!(stderr.contains("test delete note"), "{stderr}");
        let log = fx.log();
        assert!(!log.contains("stop aa"));
        assert!(
            log.lines()
                .any(|line| line.contains("__helper archive") && line.contains(".holo-snapshot-"))
        );
        check_snapshot_cleanup(&fx);
        let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
        assert!(manifest.contains("mode = \"snapshot\""));
    }
}

fn check_snapshot_cleanup(fx: &Fixture) {
    let btrfs = fs::read_to_string(fx.path("btrfs.log")).unwrap();
    assert_eq!(btrfs.matches("subvolume snapshot -r").count(), 1);
    assert_eq!(btrfs.matches("subvolume delete").count(), 2);
    assert!(btrfs.find("subvolume delete").unwrap() < btrfs.find("subvolume snapshot").unwrap());
    assert_eq!(stale_snapshots(fx), 0);
}

fn stale_snapshots(fx: &Fixture) -> usize {
    fs::read_dir(fx.path("data"))
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".holo-snapshot-")
        })
        .count()
}

#[test]
fn a_failed_snapshot_falls_back_to_stopping() {
    let fx = stop_fixture();
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_SNAPSHOT_ERROR", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("snapshot failed"));
    check_stop_order(&fx.log());
}

#[test]
fn failed_snapshot_delete_leaves_a_finished_run_and_prints_both_commands() {
    let fx = stop_fixture();
    let output = fx
        .create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DELETE_ERROR", "1")
        .assert()
        .code(1);
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);
    let failure = stderr.find("could not remove snapshot").unwrap();
    let clear = stderr.find("btrfs property set -ts").unwrap();
    let delete = stderr.find("btrfs subvolume delete").unwrap();
    assert!(failure < clear && clear < delete, "{stderr}");
    let path = fx.run();
    assert!(path.join("manifest.toml").is_file());
    assert!(!path.to_string_lossy().ends_with(".partial"));
}

#[test]
fn live_parallel_helpers_preserve_the_same_app_contents_as_serial_stops() {
    let stopped = Fixture::new();
    let live = Fixture::new();
    for app in ["alpha", "beta", "gamma", "delta"] {
        stopped.app(app);
        live.app(app);
    }
    stopped.create().assert().success();
    live.create().arg("--live").assert().success();
    for app in ["alpha", "beta", "gamma", "delta"] {
        let path = format!("apps/{app}.tar.zst");
        assert_eq!(
            regular_members(&stopped.run().join(&path)),
            regular_members(&live.run().join(&path))
        );
    }
}

fn regular_members(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    use std::io::Read as _;
    let file = fs::File::open(path).unwrap();
    let data = zstd::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(data);
    let mut entries: Vec<_> = archive
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.header().entry_type().is_file())
        .map(|mut entry| {
            let path = entry.path().unwrap().into_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            (path, data)
        })
        .collect();
    entries.sort();
    entries
}

/// The lines of a run list without the age after each run name, with one
/// space between the other columns.
fn columns(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            if words.first() == Some(&"total") {
                return words.join(" ");
            }
            let (name, age) = (words[0], words[1..=2].join(" "));
            assert!(
                age.starts_with('(') && (age.ends_with(" ago)") || age == "(just now)"),
                "{line}"
            );
            assert!(line.starts_with(&format!("{name} {age}  ")), "{line}");
            [&[name][..], &words[3..]].concat().join(" ")
        })
        .collect()
}

#[test]
fn ls_lists_finished_and_partial_runs_newest_first() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    fs::rename(fx.run(), fx.path("backups/20260101T000000Z")).unwrap();
    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success();
    let complete = fs::read_dir(fx.path("backups"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name() != "20260101T000000Z")
        .unwrap()
        .path();
    fs::rename(complete, fx.path("backups/20260102T000000Z")).unwrap();
    fx.write(
        "backups/20260103T000000Z.partial/holo.tar.zst",
        &"x".repeat(1536),
    );
    let output = fx.holo().args(["backup", "ls"]).output().unwrap();
    output.clone().assert().success();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = columns(&stdout);
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[0],
        "20260103T000000Z.partial incomplete 0 apps 1.5 KiB -"
    );
    for (line, expected) in lines[1..].iter().zip([
        "20260102T000000Z complete 1 app ",
        "20260101T000000Z failed: 1 1 app ",
    ]) {
        assert!(line.starts_with(expected), "{line}");
        assert!(!line.contains("bytes"), "{line}");
    }
    assert!(lines[3].starts_with("total 3 runs "), "{}", lines[3]);
}

#[test]
fn ls_warns_about_a_run_without_a_manifest_and_totals_only_listed_runs() {
    let fx = Fixture::new();
    fx.app("alpha");
    let good = fx.seed_run(SECOND_RUN);
    let incomplete = fx.path("backups").join(FIRST_RUN);
    fs::create_dir(&incomplete).unwrap();
    let bytes = fs::metadata(good.join("holo.tar.zst")).unwrap().len()
        + fs::metadata(good.join("apps/alpha.tar.zst")).unwrap().len();

    let output = fx.holo().args(["backup", "ls"]).output().unwrap();
    let lines = columns(&String::from_utf8(output.stdout.clone()).unwrap());
    assert!(
        lines[0].starts_with(&format!("{SECOND_RUN} complete 1 app ")),
        "{}",
        lines[0]
    );
    output
        .assert()
        .success()
        .stdout(predicate::str::ends_with(format!(
            "\ntotal  1 run  {}\n",
            holo_log::size(bytes)
        )))
        .stdout(predicate::str::contains(FIRST_RUN).not())
        .stderr(predicate::str::contains(format!(
            "read run {FIRST_RUN}: read {}",
            incomplete.join("manifest.toml").display()
        )))
        .stderr(predicate::str::contains("the list leaves it out"));
}

#[test]
fn retention_removes_old_runs_and_partials_but_leaves_other_entries() {
    let fx = Fixture::new();
    fx.app("alpha");
    let old = fx.seed_run("20000102T000000Z");
    let recent = fx.seed_run("20000103T000000Z");
    let partial = "20000101T000000Z.partial";
    fx.write(&format!("backups/{partial}/archive"), "unfinished");
    fx.write("backups/keep-me/file", "personal");
    fx.write("backups/notes.txt", "personal");
    let link = fx.path("backups/20000101T000000Z");
    std::os::unix::fs::symlink(fx.path("backups/keep-me"), &link).unwrap();

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .assert()
        .success()
        .stderr(predicate::str::contains("· removed run 20000102T000000Z"))
        .stderr(predicate::str::contains(format!("· removed run {partial}")));
    assert!(!old.exists());
    assert!(!fx.path("backups").join(partial).exists());
    assert!(recent.join("manifest.toml").is_file());
    assert!(link.is_symlink());
    assert!(fx.path("backups/keep-me/file").is_file());
    assert!(fx.path("backups/notes.txt").is_file());
}

#[test]
fn an_empty_registered_stack_fails_before_writing_or_removing_runs() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run("20000101T000000Z");
    fs::remove_dir_all(fx.path("stack/alpha")).unwrap();
    fs::remove_file(fx.path("stack/.holo-stack")).unwrap();

    fx.create().assert().code(1).stderr(predicate::str::contains(
        format!(
            "stack media at {} is not a stack: it has no service, no compose.yml and no .holo-stack",
            fx.path("stack").display()
        ),
    ));
    assert!(earlier.join("manifest.toml").is_file());
    assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 1);
}

#[test]
fn a_dangling_compose_link_preserves_the_earlier_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success();
    let earlier = fx.move_latest_run(FIRST_RUN);
    let link = fx.path("stack/alpha/compose.yml");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("missing.yml", &link).unwrap();

    assert_dangling_link_stops_backup(&fx, &link);
    assert_eq!(fx.run(), earlier);
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn a_dangling_service_folder_link_preserves_the_earlier_run() {
    let fx = Fixture::new();
    fx.app("db");
    let target = fx.path("outside");
    let link = fx.path("stack/db");
    fs::rename(&link, &target).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let earlier = fx.seed_run(FIRST_RUN);
    fs::remove_dir_all(target).unwrap();

    assert_dangling_link_stops_backup(&fx, &link);
    assert_eq!(fx.run(), earlier);
    assert!(earlier.join("apps/db.tar.zst").is_file());
}

fn assert_dangling_link_stops_backup(fx: &Fixture, link: &Path) {
    let message = format!(
        "✗ {} is a link to a missing target, so holo cannot check it; mount its target or remove the link\n",
        link.display()
    );
    for dry_run in [false, true] {
        let mut command = fx.create();
        command.env("HOLO_BACKUP_KEEP_LOCAL", "1");
        if dry_run {
            command.arg("--dry-run");
        }
        command
            .assert()
            .code(1)
            .stderr(predicate::str::contains(&message));
    }
}

#[test]
fn backup_dry_run_refuses_dangling_links_to_rules_or_compose_overrides() {
    for (file, reason) in [
        ("backup.toml", "read it"),
        ("compose.local.yml", "check it"),
    ] {
        let fx = Fixture::new();
        fx.app("alpha");
        let link = fx.path("stack/alpha").join(file);
        std::os::unix::fs::symlink("missing", &link).unwrap();

        fx.create()
            .arg("--dry-run")
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "✗ {} is a link to a missing target, so holo cannot {reason}; mount its target or remove the link\n",
                link.display()
            )));
        assert!(!fx.path("backups").exists());
    }
}

#[test]
fn nested_registered_stacks_fail_and_preserve_the_earlier_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);

    fx.write("stack/collections/inner/.holo-stack", "");
    let outer = fx.path("stack");
    let inner = outer.join("collections/inner");
    let config = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    fx.write(
        "config/config.toml",
        &format!("{config}nested = \"{}\"\n", inner.display()),
    );

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "stack `nested` ({}) is inside stack `media` ({}); holo does not back up a stack inside another stack; move it out, or run holo stack rm nested",
            inner.display(), outer.display()
        )));
    assert_eq!(fx.run(), earlier);
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn an_unreadable_service_folder_fails_and_preserves_the_earlier_run() {
    if rustix::process::geteuid().as_raw() == 0 {
        return; // Root can enter a folder with mode 000.
    }
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    let service = fx.path("stack/alpha");
    fs::set_permissions(&service, fs::Permissions::from_mode(0o000)).unwrap();
    let results = [fx.create().output(), fx.create().arg("--dry-run").output()];
    fs::set_permissions(&service, fs::Permissions::from_mode(0o700)).unwrap();

    for result in results {
        result
            .unwrap()
            .assert()
            .code(1)
            .stderr(predicate::str::contains("cannot check the services"))
            .stderr(predicate::str::contains(format!(
                "cannot read {}",
                service.join("compose.yml").display()
            )));
    }
    assert_eq!(fx.run(), earlier);
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn a_dangling_env_link_fails_before_writing_or_removing_runs() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    let path = fx.path("config/env.toml");
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("missing.toml", &path).unwrap();

    for args in [&[][..], &["--dry-run"][..]] {
        fx.create()
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "{} is a link to a missing target, so holo cannot read it; mount its target or remove the link",
                path.display()
            )));
        assert_eq!(fx.run(), earlier);
        assert!(earlier.join("manifest.toml").is_file());
    }
}

#[test]
fn by_default_only_the_newest_healthy_run_stays() {
    let fx = Fixture::new();
    fx.app("alpha");
    let first = fx.seed_run("20000101T000000Z");
    let second = fx.seed_run("20000102T000000Z");
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("· removed run 20000101T000000Z"))
        .stderr(predicate::str::contains("· removed run 20000102T000000Z"));
    assert!(!first.exists());
    assert!(!second.exists());
    assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 1);
}

#[test]
fn commas_in_app_and_data_paths_allow_backup_retention_and_restore() {
    let fx = Fixture::new();
    fx.app("old,db");
    let data_dir = fx.path("data,live");
    fs::rename(fx.path("data"), &data_dir).unwrap();
    fx.holo()
        .args(["config", "set", "data_dir"])
        .arg(&data_dir)
        .assert()
        .success();
    let earlier = fx.seed_run(FIRST_RUN);

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success();
    assert!(!earlier.exists());
    assert!(fx.run().join("apps/old,db.tar.zst").is_file());

    fx.holo()
        .args(["config", "set", "data_dir"])
        .arg(fx.path("other-data"))
        .assert()
        .success();
    let file = data_dir.join("old,db/data");
    fs::write(&file, "changed").unwrap();
    restore(&fx).arg("--overwrite-config").assert().success();
    assert_eq!(fs::read_to_string(file).unwrap(), "app data\n");
}

#[test]
fn failed_runs_never_push_a_healthy_run_out() {
    let fx = Fixture::new();
    fx.app("alpha");
    let healthy = fx.seed_run("20000101T000000Z");
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    let failed = fx.move_latest_run("20000102T000000Z");

    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    assert!(healthy.join("manifest.toml").is_file());
    assert!(failed.join("manifest.toml").is_file());
}

#[test]
fn an_app_folder_lost_after_planning_does_not_replace_a_healthy_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    let source = fx.path("data/alpha");

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("FAKE_REMOVE_APP_ON_IMAGE_INSPECT", "alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "app alpha failed: the backup helper failed (exit status: 125): docker: Error response from daemon: invalid mount config for type \"bind\": bind source path does not exist: {}",
            source.display()
        )));

    assert!(!source.exists());
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn dry_run_reports_what_retention_would_remove_after_a_healthy_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    let first = fx.seed_run("20000101T000000Z");
    let second = fx.seed_run("20000102T000000Z");
    let third = fx.seed_run("20000103T000000Z");

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .arg("--dry-run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "would remove run 20000101T000000Z",
        ))
        .stderr(predicate::str::contains(
            "would remove run 20000102T000000Z",
        ))
        .stderr(predicate::str::contains("would remove run 20000103T000000Z").not());
    for dir in [first, second, third] {
        assert!(dir.join("manifest.toml").is_file());
    }
    assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 3);
}

#[test]
fn dry_run_keeps_the_healthy_run_when_an_app_would_fail() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    let earlier = fx.seed_run("20000101T000000Z");
    fs::rename(fx.path("data/alpha"), fx.path("outside")).unwrap();
    std::os::unix::fs::symlink(fx.path("outside"), fx.path("data/alpha")).unwrap();

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .arg("--dry-run")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a link; holo backs up only real folders",
        ))
        .stderr(predicate::str::contains("would remove run").not());
    assert!(earlier.join("manifest.toml").is_file());
}

#[test]
fn failed_retention_returns_one_and_still_removes_other_old_runs() {
    if rustix::process::geteuid().as_raw() == 0 {
        // Root can remove files inside an unwritable directory.
        return;
    }
    let fx = Fixture::new();
    fx.app("alpha");
    let removable = fx.seed_run("20000101T000000Z");
    let protected = fx.seed_run("20000102T000000Z");
    let apps = protected.join("apps");
    fs::set_permissions(&apps, fs::Permissions::from_mode(0o500)).unwrap();
    let output = fx
        .create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .output()
        .unwrap();
    fs::set_permissions(&apps, fs::Permissions::from_mode(0o700)).unwrap();

    output
        .assert()
        .code(1)
        .stderr(predicate::str::contains("✓ backup run "))
        .stderr(predicate::str::contains(
            "cannot remove run 20000102T000000Z",
        ))
        .stderr(predicate::str::contains("· removed run 20000101T000000Z"));
    assert!(protected.exists());
    assert!(!removable.exists());
}

#[test]
fn retention_can_retry_when_a_failed_deletion_left_no_manifest() {
    let fx = Fixture::new();
    fx.app("alpha");
    let old = fx.seed_run(FIRST_RUN);
    fs::remove_file(old.join("manifest.toml")).unwrap();
    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "· removed run {FIRST_RUN}"
        )));
    assert!(!old.exists());
}

#[test]
fn rclone_copy_stats_show_progress_during_upload_and_download() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    for (args, step, done) in [
        (&["backup", "upload"][..], "uploading", "uploaded"),
        (
            &["backup", "download", FIRST_RUN][..],
            "downloading",
            "downloaded",
        ),
    ] {
        let output = fx
            .remote()
            .args(args)
            .env("FAKE_RCLONE_STATS", "1")
            .env("HOLO_TEST_PROGRESS_MS", "20")
            .assert()
            .success();
        let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
        let (_, after_step) = stderr
            .split_once(&format!("→ {step} {FIRST_RUN}\n"))
            .unwrap();
        let (details, _) = after_step
            .split_once(&format!("✓ {done} {FIRST_RUN}"))
            .unwrap();
        assert!(details.contains("    1.0 MiB of 4.0 MiB · "), "{stderr}");
        if step == "uploading" {
            assert!(details.contains(&format!("    checking {FIRST_RUN} on the remote")));
            fs::remove_dir_all(&local).unwrap();
        }
    }
    assert!(local.join("manifest.toml").is_file());

    for line in fx.rclone_log().lines() {
        assert_eq!(
            line.contains("--stats 1s --stats-log-level NOTICE"),
            line.starts_with("copy "),
            "{line}"
        );
    }
}

#[test]
fn rclone_stats_never_appear_in_verbose_messages_or_replace_the_last_diagnostic() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.remote()
        .args(["-v", "backup", "upload"])
        .env("FAKE_RCLONE_STATS", "1")
        .env("FAKE_RCLONE_FAIL_COPY", "notice")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "rclone copy failed (exit status: 1): fake copy stopped",
        ))
        .stderr(predicate::str::contains("fake transfer statistics").not());
}

#[test]
fn verbose_rclone_failure_shows_follow_on_errors_without_the_verbose_hint() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.remote()
        .args(["-v", "backup", "upload"])
        .env("FAKE_RCLONE_FAIL_COPY", "all")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "rclone copy failed (exit status: 1): fake copy failed",
        ))
        .stderr(predicate::str::contains("failed to set directory modtime"))
        .stderr(predicate::str::contains("run with -v to see every rclone message").not());
}

#[test]
fn a_first_upload_checks_archives_and_publishes_the_manifest_last() {
    let fx = Fixture::with_rclone();
    fs::create_dir_all(fx.path("remote/servers")).unwrap();
    fx.remote_create()
        .assert()
        .success()
        .stderr(predicate::str::contains("→ uploading "))
        .stderr(predicate::str::contains("Config file").not())
        .stderr(predicate::str::contains("matching files").not())
        .stderr(predicate::str::contains("directory not found").not())
        .stderr(predicate::str::contains("NOTICE").not())
        .stderr(predicate::str::contains("✓ uploaded "));
    let local = fx.run();
    let remote = fx.remote_host("host").join(local.file_name().unwrap());
    for file in ["holo.tar.zst", "apps/alpha.tar.zst", "manifest.toml"] {
        assert_eq!(
            fs::read(local.join(file)).unwrap(),
            fs::read(remote.join(file)).unwrap()
        );
    }
    let log = fx.rclone_log();
    let operations: Vec<_> = log
        .lines()
        .map(|line| line.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        operations,
        [
            "lsjson", "lsjson", "backend", "config", "copy", "lsjson", "copyto", "lsjson"
        ]
    );
    assert!(log.starts_with(
        "lsjson --log-level NOTICE --use-json-log -R copy:servers/host\n\
         lsjson --log-level NOTICE --use-json-log --stat copy:servers\n"
    ));
}

#[test]
fn a_first_upload_creates_the_remote_path_if_needed() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    assert!(!fx.path("remote/servers").exists());

    fx.remote().args(["backup", "upload"]).assert().success();

    let remote = fx.remote_host("host").join(FIRST_RUN);
    assert_eq!(
        fs::read(remote.join("manifest.toml")).unwrap(),
        fs::read(local.join("manifest.toml")).unwrap()
    );
}

#[test]
fn a_broken_remote_path_stops_upload_and_retention() {
    for unreadable in [false, true] {
        let fx = Fixture::with_rclone();
        let first = fx.seed_run(FIRST_RUN);
        let second = fx.seed_run(SECOND_RUN);
        let reason = if unreadable {
            fs::create_dir_all(fx.path("remote/servers")).unwrap();
            "rclone lsjson failed (exit status: 6): failed to open directory"
        } else {
            fx.write("remote/servers", "file instead of folder");
            "copy:servers is not a folder"
        };
        fx.remote()
            .args(["backup", "upload"])
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("FAKE_RCLONE_UNREADABLE", u8::from(unreadable).to_string())
            .assert()
            .code(1)
            .stderr(predicate::str::contains("cannot list backup remote"))
            .stderr(predicate::str::contains(reason));

        assert!(first.join("manifest.toml").is_file() && second.join("manifest.toml").is_file());
        assert_eq!(
            fx.rclone_log(),
            "lsjson --log-level NOTICE --use-json-log -R copy:servers/host\n\
             lsjson --log-level NOTICE --use-json-log --stat copy:servers\n"
        );
    }
}

#[test]
fn remote_dry_run_previews_conditional_local_removal_without_calling_rclone() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    assert!(!fx.path("rclone.log").exists());
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .arg("--dry-run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "would upload the run to copy:servers/host",
        ))
        .stderr(predicate::str::contains(format!(
            "would remove run {FIRST_RUN} locally if the remote listing and uploads succeed",
        )));
    assert!(!fx.path("rclone.log").exists());
    assert_eq!(fx.run(), old);

    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "· removed run {FIRST_RUN}",
        )));
    assert!(!old.exists());
    assert!(
        fx.remote_host("host")
            .join(FIRST_RUN)
            .join("manifest.toml")
            .is_file()
    );
}

#[test]
fn remote_listing_failure_keeps_local_and_remote_runs() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let remote = fx.move_to_remote(FIRST_RUN, "host");
    let local = fx.seed_run(SECOND_RUN);
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("FAKE_RCLONE_LIST_FAILURE", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("cannot list backup remote"));
    assert!(local.join("manifest.toml").is_file());
    assert!(remote.join("manifest.toml").is_file());
    assert_eq!(
        fx.rclone_log(),
        "lsjson --log-level NOTICE --use-json-log -R copy:servers/host\n"
    );
}

#[test]
fn a_later_create_catches_up_failed_uploads_oldest_first() {
    let fx = Fixture::with_rclone();
    fx.remote_create()
        .env("FAKE_RCLONE_FAIL_COPY", "all")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "rclone copy failed (exit status: 1): fake copy failed; \
             run with -v to see every rclone message",
        ))
        .stderr(predicate::str::contains("failed to set directory modtime").not())
        .stderr(predicate::str::contains("copy retries finished").not())
        .stderr(predicate::str::contains(
            "1 local run is not on the remote yet. Run `holo backup upload`",
        ));
    fx.move_latest_run(FIRST_RUN);
    let output = fx.remote_create().output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let completed: Vec<_> = stderr
        .lines()
        .filter(|line| line.starts_with("✓ uploaded "))
        .collect();
    assert_eq!(completed.len(), 2, "{stderr}");
    assert_eq!(completed[0], format!("✓ uploaded {FIRST_RUN}"));
    assert!(
        fx.remote_host("host")
            .join(FIRST_RUN)
            .join("manifest.toml")
            .is_file()
    );
    output.assert().success();
}

#[test]
fn two_catchups_upload_each_run_once_and_keep_one_local_and_two_remote() {
    let fx = Fixture::with_rclone();
    for run in [FIRST_RUN, SECOND_RUN, THIRD_RUN] {
        fx.seed_run(run);
    }
    let create = || {
        fx.remote_create()
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_KEEP_REMOTE", "2")
            .assert()
            .success()
    };
    create();
    let newest = fx.run();
    let host = fx.remote_host("host");
    assert_eq!(fs::read_dir(&host).unwrap().count(), 2);
    // Run names use the UTC second. Let the next create get a new name.
    std::thread::sleep(std::time::Duration::from_secs(1));
    create();

    let latest = fx.run();
    assert_ne!(newest, latest);
    assert_eq!(fs::read_dir(&host).unwrap().count(), 2);
    assert!(!host.join(THIRD_RUN).exists());
    assert!(
        host.join(newest.file_name().unwrap())
            .join("manifest.toml")
            .is_file()
    );
    assert!(
        host.join(latest.file_name().unwrap())
            .join("manifest.toml")
            .is_file()
    );
    let log = fx.rclone_log();
    assert_eq!(
        log.lines().filter(|line| line.starts_with("copy ")).count(),
        3
    );
}

#[test]
fn a_failed_upload_keeps_an_older_candidate_and_later_uploads_continue() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("FAKE_RCLONE_FAIL_COPY", FIRST_RUN)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "1 local run is not on the remote yet; local retention kept 1 of them. Run",
        ))
        .stderr(predicate::str::contains(
            "Run `holo backup upload` when the remote works",
        ))
        .stderr(predicate::str::contains("✓ uploaded "));
    assert!(old.is_dir());
    assert!(!fx.remote_host("host").join(FIRST_RUN).exists());
    assert_eq!(fs::read_dir(fx.remote_host("host")).unwrap().count(), 1);
}

#[test]
fn failed_uploads_count_all_pending_runs_in_the_window() {
    let fx = Fixture::with_rclone();
    let expired = fx.seed_run("19991231T000000Z");
    let pending = [FIRST_RUN, SECOND_RUN, THIRD_RUN].map(|name| fx.seed_run(name));

    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "2")
        .env("HOLO_BACKUP_KEEP_REMOTE", "3")
        .env("FAKE_RCLONE_FAIL_COPY", "all")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "3 local runs are not on the remote yet; local retention kept 1 of them. Run",
        ));

    assert!(!expired.exists());
    assert!(
        pending
            .iter()
            .all(|run| run.join("manifest.toml").is_file())
    );
}

#[test]
fn mismatching_remote_archives_never_get_a_manifest() {
    for (mode, unchecked, error) in [
        ("size", "0", "remote file holo.tar.zst"),
        ("hash", "0", "remote file holo.tar.zst: md5 differ"),
        // Without an MD5 in the listing, rclone compares the contents.
        (
            "hash",
            "1",
            "rclone check failed (exit status: 1): holo.tar.zst: md5 differ",
        ),
    ] {
        let fx = Fixture::with_rclone();
        fx.remote_create()
            .env("FAKE_RCLONE_DAMAGE", mode)
            .env("FAKE_RCLONE_UNCHECKED", unchecked)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(error));
        let run = fx.remote_host("host").join(fx.run().file_name().unwrap());
        assert!(run.join("holo.tar.zst").is_file());
        assert!(!run.join("manifest.toml").exists());
        assert!(!fx.rclone_log().contains("copyto "));
    }
}

#[test]
fn crypt_remotes_check_uploads_with_cryptcheck() {
    let fx = Fixture::with_rclone();
    fx.remote_create()
        .env("FAKE_RCLONE_HASHES", "none")
        .env("FAKE_RCLONE_CRYPT", "1")
        .env("FAKE_RCLONE_DAMAGE", "hash")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "rclone cryptcheck failed (exit status: 1): holo.tar.zst: md5 differ",
        ));
    let run = fx.remote_host("host").join(fx.run().file_name().unwrap());
    assert!(!run.join("manifest.toml").exists());

    let fx = Fixture::with_rclone();
    fx.remote_create()
        .env("FAKE_RCLONE_HASHES", "none")
        .env("FAKE_RCLONE_CRYPT", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("compares only the sizes").not());
    let log = fx.rclone_log();
    assert!(log.contains("\ncryptcheck --log-level NOTICE --use-json-log --one-way "));
    assert!(!log.contains("\ncheck "));
}

#[test]
fn a_check_that_could_not_compare_hashes_warns_once_and_uploads() {
    for crypt in [false, true] {
        let fx = Fixture::with_rclone();
        fx.seed_run(FIRST_RUN);
        fx.seed_run(SECOND_RUN);
        let mut command = fx.remote();
        command
            .args(["backup", "upload"])
            .env("FAKE_RCLONE_UNCHECKED", "1");
        if crypt {
            command
                .env("FAKE_RCLONE_HASHES", "none")
                .env("FAKE_RCLONE_CRYPT", "1");
        }
        command
            .assert()
            .success()
            .stderr(predicate::str::contains("the upload check compares only the sizes").count(1));
        let check = if crypt { "cryptcheck" } else { "check" };
        assert!(fx.rclone_log().contains(&format!("\n{check} --log-level ")));
        for run in [FIRST_RUN, SECOND_RUN] {
            assert!(
                fx.remote_host("host")
                    .join(run)
                    .join("manifest.toml")
                    .is_file()
            );
        }
    }
}

#[test]
fn a_remote_without_a_hash_checks_sizes_and_warns() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.seed_run(SECOND_RUN);
    fx.remote()
        .args(["backup", "upload"])
        .env("FAKE_RCLONE_HASHES", "none")
        .env("FAKE_RCLONE_UNCHECKED", "1")
        .assert()
        .success()
        .stderr(
            predicate::str::contains(
                "rclone could not compare the hash of every uploaded file, so the upload check compares only the sizes of those files",
            )
            .count(1),
        );
    assert!(
        fx.rclone_log()
            .contains("\ncheck --log-level NOTICE --use-json-log --one-way ")
    );
}

#[test]
fn upload_refuses_a_missing_local_archive_and_a_foreign_remote_file() {
    for (missing, error) in [
        (true, "local archive apps/alpha.tar.zst"),
        (false, "foreign file notes.txt"),
    ] {
        let fx = Fixture::with_rclone();
        let old = fx.seed_run(FIRST_RUN);
        if missing {
            fs::remove_file(old.join("apps/alpha.tar.zst")).unwrap();
        } else {
            fx.write(
                &format!("remote/servers/host/{FIRST_RUN}/notes.txt"),
                "foreign",
            );
        }
        fx.remote_create()
            .assert()
            .code(1)
            .stderr(predicate::str::contains(error));
        let dest = fx.remote_host("host").join(FIRST_RUN);
        assert!(!dest.join("manifest.toml").exists());
        assert!(!dest.join("holo.tar.zst").exists());
    }
}

#[test]
fn an_old_partial_folder_goes_even_with_a_remote() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    let partial = fx.path(&format!("backups/{FIRST_RUN}.partial"));
    fs::rename(&old, &partial).unwrap();
    fx.seed_run(SECOND_RUN);
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("not on the remote").not());
    assert!(!partial.exists());
}

#[test]
fn a_cut_short_remote_manifest_is_uploaded_again() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1000")
        .assert()
        .success();
    let remote = fx.remote_host("host").join(FIRST_RUN);
    fs::write(remote.join("manifest.toml"), "f").unwrap();
    // Run names use the UTC second. Let the next create get a new name.
    std::thread::sleep(std::time::Duration::from_secs(1));
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1000")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("✓ uploaded {FIRST_RUN}")));
    assert_eq!(
        fs::read(remote.join("manifest.toml")).unwrap(),
        fs::read(local.join("manifest.toml")).unwrap()
    );
}

#[test]
fn an_unreadable_remote_manifest_only_skips_that_run() {
    let fx = Fixture::with_rclone();
    fx.write(
        &format!("remote/servers/host/{FIRST_RUN}/manifest.toml"),
        "f",
    );
    fx.remote_create()
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "cannot read remote run {FIRST_RUN}"
        )))
        .stderr(predicate::str::contains("✓ uploaded "));
    assert!(
        fx.remote_host("host")
            .join(FIRST_RUN)
            .join("manifest.toml")
            .is_file()
    );
}

#[test]
fn a_newer_failed_upload_does_not_expire_an_uploaded_run() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let old = fx.move_to_remote(FIRST_RUN, "host");
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("FAKE_RCLONE_FAIL_COPY", "all")
        .assert()
        .code(1);
    assert!(old.join("manifest.toml").is_file());
    let log = fx.rclone_log();
    assert!(log.contains(&format!(
        "cat --log-level NOTICE --use-json-log copy:servers/host/{FIRST_RUN}/manifest.toml"
    )));
    assert!(!log.contains("moveto "));
    assert!(!log.contains("purge "));
}

#[test]
fn runs_with_another_host_in_the_manifest_stay_local() {
    let fx = Fixture::with_rclone();
    fx.create().env("HOLO_HOSTNAME", "old").assert().success();
    let old = fx.move_latest_run(FIRST_RUN);
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "keeping run {FIRST_RUN}: it belongs to the host old"
        )));
    assert!(old.is_dir());
    assert!(!fx.remote_host("host").join(FIRST_RUN).exists());
}

#[test]
fn a_shell_size_filter_cannot_skip_an_archive() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    let size = 100 * 1024 * 1024;
    fs::OpenOptions::new()
        .write(true)
        .open(old.join("holo.tar.zst"))
        .unwrap()
        .set_len(size)
        .unwrap();
    let hash = sha256_hex(&fs::read(old.join("holo.tar.zst")).unwrap());
    let manifest = old.join("manifest.toml");
    let contents = fs::read_to_string(&manifest).unwrap();
    let first = |prefix: &str| {
        contents
            .lines()
            .find(|line| line.starts_with(prefix))
            .unwrap()
            .to_owned()
    };
    let (size_line, hash_line) = (first("size = "), first("sha256 = "));
    fs::write(
        &manifest,
        contents
            .replacen(&size_line, &format!("size = {size}"), 1)
            .replacen(&hash_line, &format!("sha256 = \"{hash}\""), 1),
    )
    .unwrap();

    fx.remote_create()
        .env("RCLONE_MAX_SIZE", "50M")
        .assert()
        .success();
    let remote = fx.remote_host("host").join(FIRST_RUN);
    assert_eq!(
        fs::metadata(remote.join("holo.tar.zst")).unwrap().len(),
        size
    );
    assert!(remote.join("manifest.toml").is_file());
}

#[test]
fn a_changed_archive_never_replaces_the_last_good_remote_run() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let old = fx.move_to_remote(FIRST_RUN, "host");
    let newer = fx.seed_run(SECOND_RUN);
    // Same size, other bytes: only the SHA-256 in the manifest catches it.
    let archive = newer.join("apps/alpha.tar.zst");
    let mut bytes = fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&archive, bytes).unwrap();

    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "checking {SECOND_RUN} during the upload"
        )))
        .stderr(predicate::str::contains(
            "local archive apps/alpha.tar.zst failed its check",
        ));
    assert!(old.join("manifest.toml").is_file());
    let dest = fx.remote_host("host").join(SECOND_RUN);
    assert!(!dest.exists());
    let log = fx.rclone_log();
    assert!(!log.contains("moveto "));
    assert!(!log.contains(&format!("host/{FIRST_RUN}\n")));
}

/// Changes one byte of the config archive of `run`, so that only its SHA-256
/// shows the damage.
fn damage_config_archive(run: &Path) {
    let archive = run.join("holo.tar.zst");
    let mut bytes = fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&archive, bytes).unwrap();
}

#[test]
fn a_failed_check_stops_the_running_copy_and_removes_the_new_remote_folder() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    damage_config_archive(&local);
    fx.remote()
        .args(["backup", "upload"])
        .env("FAKE_RCLONE_BLOCK", "copy")
        .env("HOLO_TEST_CHECK_AFTER", fx.path("rclone-ready"))
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "local archive holo.tar.zst failed its check",
        ));
    assert!(fx.path("rclone-terminated").is_file());
    assert!(!fx.rclone_log().contains("copyto "));
    assert!(!fx.remote_host("host").join(FIRST_RUN).exists());
    assert!(local.join("manifest.toml").is_file());
}

#[test]
fn a_resumed_upload_never_replaces_remote_archives_with_damaged_ones() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    let dest = fx.remote_host("host").join(FIRST_RUN);
    fs::create_dir_all(&dest).unwrap();
    fs::copy(local.join("holo.tar.zst"), dest.join("holo.tar.zst")).unwrap();
    let good = fs::read(dest.join("holo.tar.zst")).unwrap();
    damage_config_archive(&local);
    let upload = fx
        .remote()
        .args(["backup", "upload"])
        .env("HOLO_TEST_CHECK_AFTER", fx.path("rclone-copy-ended"))
        .assert()
        .code(1);
    assert!(
        fs::read(dest.join("holo.tar.zst")).unwrap() == good,
        "the good remote archive changed"
    );
    assert!(!fx.rclone_log().contains("purge "));
    upload
        .stderr(predicate::str::contains(format!(
            "checking {FIRST_RUN} before the upload"
        )))
        .stderr(predicate::str::contains(
            "local archive holo.tar.zst failed its check",
        ));
}

#[test]
fn a_failed_check_never_removes_a_remote_run_that_the_listing_missed() {
    for file in ["manifest.toml", "notes.txt"] {
        let fx = Fixture::with_rclone();
        let local = fx.seed_run(FIRST_RUN);
        damage_config_archive(&local);
        fx.write(&format!("elsewhere/{file}"), "keep");
        let host = fx.remote_host("host");
        fs::create_dir_all(&host).unwrap();
        std::os::unix::fs::symlink(fx.path("elsewhere"), host.join(FIRST_RUN)).unwrap();
        let upload = fx
            .remote()
            .args(["backup", "upload"])
            .env("FAKE_RCLONE_BLOCK", "copy")
            .env("HOLO_TEST_CHECK_AFTER", fx.path("rclone-ready"))
            .assert()
            .code(1);
        assert!(!fx.rclone_log().contains("purge "), "{file}");
        assert!(host.join(FIRST_RUN).join(file).is_file());
        upload.stderr(predicate::str::contains(format!(
            "cannot remove the incomplete run {FIRST_RUN} from the remote"
        )));
    }
}

#[test]
fn a_failed_copy_does_not_hide_a_damaged_run() {
    let fx = Fixture::with_rclone();
    let older = fx.seed_run(FIRST_RUN);
    let newer = fx.seed_run(SECOND_RUN);
    damage_config_archive(&newer);
    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_TEST_CHECK_AFTER", fx.path("rclone-copy-ended"))
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("FAKE_RCLONE_FAIL_COPY", "all")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "local archive holo.tar.zst failed its check",
        ));
    // One copy ran, and holo saw it fail before the check started.
    assert!(fx.path("rclone-copy-ended").is_file());
    let log = fx.rclone_log();
    let copies: Vec<_> = log
        .lines()
        .filter(|line| line.starts_with("copy "))
        .collect();
    assert_eq!(copies.len(), 1, "{log}");
    assert!(copies[0].contains(SECOND_RUN), "{log}");
    assert!(older.join("manifest.toml").is_file());
    assert!(newer.join("manifest.toml").is_file());
}

#[test]
fn uploads_use_large_drive_chunks_unless_the_user_chose_a_size() {
    let own = "[copy]\ntype = drive\nchunk_size = 32M\n";
    for (config, variable, expected) in [
        ("[copy]\ntype = drive\n", None, "128M"),
        (own, None, "unset"),
        ("[copy]\ntype = drive\n", Some("64M"), "64M"),
        ("unreadable", None, "unset"),
    ] {
        let fx = Fixture::with_rclone();
        fx.seed_run(FIRST_RUN);
        let mut command = fx.remote();
        command
            .args(["backup", "upload"])
            .env("FAKE_RCLONE_CONFIG", config);
        if let Some(size) = variable {
            command.env("RCLONE_DRIVE_CHUNK_SIZE", size);
        }
        command.assert().success();
        assert_eq!(
            fs::read_to_string(fx.path("rclone-chunk-size")).unwrap(),
            format!("{expected}\n"),
            "{config}"
        );
    }
}

#[test]
fn a_failed_upload_check_keeps_the_last_good_local_run() {
    let fx = Fixture::with_rclone();
    let older = fx.seed_run(FIRST_RUN);
    let newer = fx.seed_run(SECOND_RUN);
    let archive = newer.join("apps/alpha.tar.zst");
    let mut bytes = fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&archive, bytes).unwrap();

    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "local archive apps/alpha.tar.zst failed its check",
        ));
    assert!(older.join("manifest.toml").is_file());
    assert!(newer.join("manifest.toml").is_file());
}

#[test]
fn an_unchecked_damaged_run_never_sets_the_local_cutoff() {
    let fx = Fixture::with_rclone();
    let oldest = fx.seed_run(FIRST_RUN);
    let middle = fx.seed_run(SECOND_RUN);
    let newest = fx.seed_run(THIRD_RUN);
    for run in [&middle, &newest] {
        let archive = run.join("apps/alpha.tar.zst");
        let mut bytes = fs::read(&archive).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&archive, bytes).unwrap();
    }

    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "local archive apps/alpha.tar.zst failed its check",
        ));
    for run in [&oldest, &middle, &newest] {
        assert!(run.join("manifest.toml").is_file());
    }
}

#[test]
fn expiry_removes_the_marker_first_and_preserves_incomplete_and_other_host_folders() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let old = fx.move_to_remote(FIRST_RUN, "host");
    let partial = format!("remote/servers/host/{SECOND_RUN}/holo.tar.zst");
    let foreign = format!("remote/servers/other/{FIRST_RUN}/manifest.toml");
    fx.write(&partial, "unfinished archive");
    fx.write(&foreign, "other host");
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "removed run {FIRST_RUN} from the remote"
        )));
    assert!(!old.exists());
    assert!(fx.path(&partial).is_file());
    assert!(fx.path(&foreign).is_file());
    let log = fx.rclone_log();
    assert!(log.contains(&format!(
        "moveto --log-level NOTICE --use-json-log copy:servers/host/{FIRST_RUN}/manifest.toml copy:servers/host/{FIRST_RUN}/holo-expiring\n\
         delete --log-level NOTICE --use-json-log copy:servers/host/{FIRST_RUN} --exclude /holo-expiring\n\
         purge --log-level NOTICE --use-json-log copy:servers/host/{FIRST_RUN}\n"
    )));
}

#[test]
fn a_removal_that_stops_half_way_is_finished_by_the_next_run() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let old = fx.move_to_remote(FIRST_RUN, "host");
    // An interrupted upload has no marker and must stay.
    let partial = format!("remote/servers/host/{SECOND_RUN}/holo.tar.zst");
    fx.write(&partial, "unfinished archive");
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .env("FAKE_RCLONE_DELETE_FAILURE", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "cannot remove run {FIRST_RUN} from the remote"
        )));
    assert!(!old.join("manifest.toml").exists());
    assert!(old.join("holo-expiring").is_file());
    // One archive went, the other stays with the marker.
    assert_ne!(
        old.join("holo.tar.zst").is_file(),
        old.join("apps/alpha.tar.zst").is_file()
    );

    fx.remote()
        .args(["backup", "upload"])
        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "finished removing run {FIRST_RUN} from the remote"
        )));
    assert!(!old.exists());
    assert!(fx.path(&partial).is_file());
}

#[test]
fn term_after_the_run_is_written_warns_and_stops_upload_or_retention() {
    for operation in ["copy", "moveto"] {
        let fx = Fixture::with_rclone();
        fx.seed_run(FIRST_RUN);
        let remote = fx.move_to_remote(FIRST_RUN, "host");
        let local = fx.seed_run(SECOND_RUN);
        let child = fx
            .remote_create()
            .env("HOLO_BACKUP_KEEP_LOCAL", "1")
            .env("HOLO_BACKUP_KEEP_REMOTE", "1")
            .env("FAKE_RCLONE_BLOCK", operation)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        terminate_rclone(&fx, child)
            .stderr(predicate::str::contains("✓ backup run "))
            .stderr(predicate::str::contains(
                "! upload interrupted; run holo backup upload to finish it",
            ))
            .stderr(predicate::str::contains("· backup interrupted").not());

        assert!(remote.join("manifest.toml").is_file());
        assert!(local.join("manifest.toml").is_file());
        let log = fx.rclone_log();
        assert_eq!(log.contains("copyto "), operation == "moveto");
        assert_eq!(log.contains("moveto "), operation == "moveto");
        assert!(!log.contains("purge "));
    }
}

fn terminate_rclone(fx: &Fixture, child: std::process::Child) -> assert_cmd::assert::Assert {
    wait_for(&fx.path("rclone-ready"));
    rustix::process::kill_process(
        rustix::process::Pid::from_child(&child),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    let interrupted = child.wait_with_output().unwrap().assert().code(130);
    assert!(fx.path("rclone-terminated").is_file());
    interrupted
}

#[test]
fn a_missing_rclone_is_reported_after_the_run_is_written() {
    let fx = Fixture::new();
    fs::create_dir(fx.path("data")).unwrap();
    fx.remote_create()
        .env("PATH", bin())
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Install rclone or unset backup_remote",
        ));
    assert!(fx.run().join("manifest.toml").is_file());
    fx.remote()
        .args(["backup", "upload"])
        .env("PATH", bin())
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Install rclone or unset backup_remote",
        ));
}

#[test]
fn upload_says_when_no_local_run_belongs_to_this_host() {
    let fx = Fixture::with_rclone();
    fx.create().assert().success();
    fx.holo()
        .args(["config", "set", "hostname", "other"])
        .assert()
        .success();

    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "· no finished local run of host `other` to upload",
        ))
        .stderr(predicate::str::contains("every run is on the remote").not());
}

#[test]
fn manual_upload_applies_retention_without_creating_a_run_and_can_be_repeated() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    let recent = fx.seed_run(SECOND_RUN);
    fx.remote()
        .args(["-v", "backup", "upload"])
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("Config file not found"))
        .stderr(predicate::str::contains("directory not found"))
        .stderr(predicate::str::contains(r#""level":"notice""#).not());
    assert!(!old.exists());
    assert_eq!(fx.run(), recent);
    for name in [FIRST_RUN, SECOND_RUN] {
        assert!(
            fx.remote_host("host")
                .join(name)
                .join("manifest.toml")
                .is_file()
        );
    }
    let first_log = fx.rclone_log();
    assert!(first_log.contains("copy --log-level INFO --use-json-log "));

    fx.remote()
        .args(["backup", "upload"])
        .assert()
        .success()
        .stderr(predicate::str::contains("· every run is on the remote"));
    let log = fx.rclone_log();
    assert!(
        log[first_log.len()..]
            .lines()
            .all(|line| line.starts_with("lsjson ") || line.starts_with("cat "))
    );
}

#[test]
fn remote_listing_works_while_upload_and_download_cannot_take_the_backup_lock() {
    let fx = Fixture::with_rclone();
    let lock = fs::File::create(fx.path("config/backup.lock")).unwrap();
    lock.try_lock().unwrap();
    for args in [
        &["backup", "upload"][..],
        &["backup", "download", "latest"][..],
    ] {
        fx.remote()
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "another holo command holds the backup lock",
            ));
    }
    assert!(!fx.path("rclone.log").exists());
    fx.remote()
        .args(["backup", "ls", "--remote"])
        .assert()
        .success()
        .stdout("");
}

#[test]
fn remote_listing_shows_presence_and_size_of_runs_for_the_selected_host() {
    let fx = Fixture::with_rclone();
    fx.write(
        &format!("remote/servers/host/{FIRST_RUN}/manifest.toml"),
        "marker",
    );
    fx.write(
        &format!("remote/servers/host/{SECOND_RUN}/apps/alpha.tar.zst"),
        "abc",
    );
    fx.write(
        &format!("remote/servers/host/{THIRD_RUN}/manifest.toml"),
        "marker",
    );
    fx.write(
        &format!("remote/servers/host/{THIRD_RUN}/holo.tar.zst"),
        "data",
    );
    fx.write(
        &format!("remote/servers/old/{FIRST_RUN}/manifest.toml"),
        "old",
    );
    let list = |args: &[&str]| {
        let output = fx.remote().args(args).output().unwrap();
        output.clone().assert().success();
        columns(&String::from_utf8(output.stdout).unwrap())
    };
    assert_eq!(
        list(&["backup", "ls", "--remote"]),
        [
            format!("{THIRD_RUN} uploaded 10 B"),
            format!("{SECOND_RUN} incomplete 3 B"),
            format!("{FIRST_RUN} uploaded 6 B"),
            "total 3 runs 19 B".to_owned(),
        ]
    );
    assert_eq!(
        list(&["backup", "ls", "--remote", "--host", "old"]),
        [
            format!("{FIRST_RUN} uploaded 3 B"),
            "total 1 run 3 B".to_owned()
        ]
    );
}

#[test]
fn combined_listing_shows_each_run_once_with_its_places() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.seed_run(SECOND_RUN);
    fx.write(
        &format!("remote/servers/host/{SECOND_RUN}/manifest.toml"),
        "marker",
    );
    fx.seed_run(THIRD_RUN);
    let output = fx
        .remote()
        .args(["backup", "ls", "--all"])
        .output()
        .unwrap();
    output.clone().assert().success();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = columns(&stdout);
    assert_eq!(lines.len(), 4, "{stdout}");
    for (line, expected) in lines.iter().zip([
        format!("{THIRD_RUN} local complete 1 app "),
        format!("{SECOND_RUN} local+remote complete 1 app "),
        format!("{FIRST_RUN} remote uploaded - "),
    ]) {
        assert!(line.starts_with(&expected), "{line}");
    }
    assert!(lines[2].ends_with(" -"), "{}", lines[2]);
    assert!(lines[3].starts_with("total 3 runs "), "{}", lines[3]);
}

#[test]
fn combined_listing_fails_without_output_when_the_remote_cannot_be_listed() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fs::create_dir_all(fx.path("remote/servers")).unwrap();
    fx.remote()
        .args(["backup", "ls", "--all"])
        .env("FAKE_RCLONE_UNREADABLE", "1")
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("cannot list backup remote"));
}

#[test]
fn combined_listing_rejects_remote_and_host() {
    let fx = Fixture::with_rclone();
    for args in [
        &["backup", "ls", "--all", "--remote"][..],
        &["backup", "ls", "--all", "--remote", "--host", "old"][..],
    ] {
        fx.remote()
            .args(args)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("cannot be used with"));
    }
    assert!(!fx.path("rclone.log").exists());
}

#[test]
fn remote_commands_require_backup_remote() {
    let fx = Fixture::with_rclone();
    for args in [
        &["backup", "upload"][..],
        &["backup", "ls", "--remote"][..],
        &["backup", "ls", "--all"][..],
        &["backup", "download", "latest"][..],
    ] {
        fx.holo()
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("set backup_remote"));
    }
    assert!(!fx.path("rclone.log").exists());
}

#[test]
fn an_older_download_is_private_and_can_be_restored() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let remote = fx.move_to_remote(FIRST_RUN, "host");
    fx.seed_run(SECOND_RUN);
    fx.move_to_remote(SECOND_RUN, "host");
    let files = ["manifest.toml", "holo.tar.zst", "apps/alpha.tar.zst"];
    for name in files {
        fs::set_permissions(remote.join(name), fs::Permissions::from_mode(0o644)).unwrap();
    }

    fx.remote()
        .args(["backup", "download", FIRST_RUN])
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ verified holo.tar.zst"))
        .stderr(predicate::str::contains("✓ verified apps/alpha.tar.zst"))
        .stderr(predicate::str::contains(".partial").not())
        .stderr(predicate::str::contains(format!(
            "✓ downloaded {FIRST_RUN}"
        )));
    let local = fx.run();
    assert_eq!(local.file_name().unwrap(), FIRST_RUN);
    assert_eq!(mode(&local), 0o700);
    for name in files {
        assert_eq!(mode(&local.join(name)), 0o600, "{name}");
    }
    fx.write("data/alpha/data", "changed after backup");
    fx.holo()
        .args(["restore", FIRST_RUN, "alpha", "--apps"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn download_skips_a_remote_run_whose_manifest_is_cut_short() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.seed_run(SECOND_RUN);
    let damaged = fx.move_to_remote(SECOND_RUN, "host");
    let manifest = damaged.join("manifest.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, &text[..text.len() / 2]).unwrap();

    fx.remote()
        .args(["backup", "download", SECOND_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "backup run {SECOND_RUN} has no readable manifest on the remote"
        )));
    assert!(
        !fx.path("backups")
            .join(format!("{SECOND_RUN}.partial"))
            .exists()
    );

    fx.remote()
        .args(["backup", "download", "latest"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "cannot read remote run {SECOND_RUN}"
        )))
        .stderr(predicate::str::contains(format!(
            "✓ downloaded {FIRST_RUN}"
        )));
    assert!(
        fx.path("backups")
            .join(FIRST_RUN)
            .join("manifest.toml")
            .is_file()
    );
}

#[test]
fn latest_download_from_an_old_host_can_have_a_failed_app() {
    let fx = Fixture::with_rclone();
    fx.create()
        .env("HOLO_HOSTNAME", "old")
        .env("FAKE_FAILED_APP", "alpha")
        .assert()
        .code(1);
    fx.move_latest_run(SECOND_RUN);
    fx.move_to_remote(SECOND_RUN, "old");
    fx.write(
        &format!("remote/servers/old/{THIRD_RUN}/holo.tar.zst"),
        "missing manifest",
    );

    fx.remote()
        .args(["backup", "download", "latest", "--host", "old"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "✓ downloaded {SECOND_RUN}"
        )));
    let local = fx.run();
    assert_eq!(local.file_name().unwrap(), SECOND_RUN);
    assert!(!local.join("apps/alpha.tar.zst").exists());
    fx.holo()
        .args(["backup", "verify", SECOND_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("archive failed in this run"));
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "keeping run {SECOND_RUN}: it belongs to the host old"
        )));
    assert!(local.join("manifest.toml").is_file());
    assert!(!fx.remote_host("host").join(SECOND_RUN).exists());
}

#[test]
fn a_damaged_download_stays_partial_and_reports_the_archive() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.remote()
        .args(["backup", "download", FIRST_RUN])
        .env("FAKE_RCLONE_DAMAGE", "hash")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "! holo.tar.zst: SHA-256 or size mismatch",
        ))
        .stderr(predicate::str::contains(".partial").not());
    let local = fx.run();
    assert_eq!(
        local.file_name().unwrap().to_str().unwrap(),
        format!("{FIRST_RUN}.partial")
    );
    assert_eq!(mode(&local), 0o700);
    assert!(local.join("manifest.toml").is_file());
}

#[test]
fn download_refuses_an_existing_local_destination_and_a_remote_without_a_manifest() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.write(
        &format!("backups/{FIRST_RUN}.partial/sentinel"),
        "keep this",
    );
    fx.write(
        &format!("remote/servers/host/{SECOND_RUN}/holo.tar.zst"),
        "not uploaded",
    );

    fx.remote()
        .args(["backup", "download", FIRST_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!("{FIRST_RUN}.partial")))
        .stderr(predicate::str::contains(
            "Remove it before downloading again",
        ));
    let final_dir = fx.path("backups").join(FIRST_RUN);
    fs::rename(
        fx.path("backups").join(format!("{FIRST_RUN}.partial")),
        &final_dir,
    )
    .unwrap();
    fx.remote()
        .args(["backup", "download", FIRST_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "backup run {FIRST_RUN} already exists"
        )));
    fx.remote()
        .args(["backup", "download", SECOND_RUN])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "backup run {SECOND_RUN} is not uploaded"
        )));
    assert_eq!(
        fs::read_to_string(final_dir.join("sentinel")).unwrap(),
        "keep this"
    );
    assert!(!fx.rclone_log().contains("copy "));
}

#[test]
fn term_during_download_leaves_only_a_private_partial_run() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let remote = fx.move_to_remote(FIRST_RUN, "host");
    let child = fx
        .remote()
        .args(["backup", "download", FIRST_RUN])
        .env("FAKE_RCLONE_BLOCK", "copy")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    terminate_rclone(&fx, child).stderr(predicate::str::contains("· backup download interrupted"));

    let local = fx.run();
    assert_eq!(
        local.file_name().unwrap().to_str().unwrap(),
        format!("{FIRST_RUN}.partial")
    );
    assert_eq!(mode(&local), 0o700);
    assert!(remote.join("manifest.toml").is_file());
}

#[test]
fn daily_schedule_writes_both_units_and_enables_the_timer() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily")
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("✓ backups run daily at 03:00"))
        .stderr(predicate::str::contains("sample-secret-value").not());
    let [service, timer] = fx
        .schedule_files()
        .map(|path| fs::read_to_string(path).unwrap());
    assert!(service.contains("Type=oneshot\n"));
    assert!(service.contains(" backup create --scheduled\n"));
    assert!(service.contains(&format!(
        "Environment=\"HOLO_CONFIG={}\"\n",
        fx.path("config/config.toml").display()
    )));
    assert!(timer.contains("OnCalendar=*-*-* 03:00:00\n"));
    assert!(timer.contains("Persistent=true\n"));
    assert!(timer.contains("WantedBy=timers.target\n"));
    assert!(fx.path("timer-enabled").is_file());
    let user = rustix::process::geteuid().as_raw();
    assert_eq!(
        fx.schedule_log(),
        format!(
            "systemctl --user show-environment\n\
             systemd-analyze calendar *-*-* 03:00:00\n\
             systemctl --user daemon-reload\n\
             systemctl --user stop holo-backup.timer\n\
             systemctl --user clean --what=state holo-backup.timer\n\
             systemctl --user enable --now holo-backup.timer\n\
             loginctl show-user {user} --property=Linger --value\n"
        )
    );
}

#[test]
fn a_weekly_schedule_replaces_a_daily_schedule_in_the_preferred_timezone() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    fx.schedule("weekly")
        .args(["--day", "sat", "--at", "02:30"])
        .env("HOLO_TIMEZONE", "Europe/London")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "✓ backups run weekly on sat at 02:30",
        ));
    let timer = fs::read_to_string(&fx.schedule_files()[1]).unwrap();
    assert!(timer.contains("OnCalendar=Sat *-*-* 02:30:00 Europe/London\n"));
    assert!(
        fx.schedule_log()
            .contains("systemd-analyze calendar Sat *-*-* 02:30:00 Europe/London\n")
    );
    fx.schedule("show")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("weekly sat 02:30\n"));
}

#[test]
fn an_invalid_calendar_or_time_keeps_the_old_schedule() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    let units = fx.schedule_files();
    let original = units.clone().map(|path| fs::read(path).unwrap());
    fx.schedule("daily")
        .env("HOLO_TIMEZONE", "Mars/Base")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("*-*-* 03:00:00 Mars/Base"))
        .stderr(predicate::str::contains("Check the timezone preference"));
    fx.schedule("daily")
        .args(["--at", "25:00"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "--at must be a time from 00:00 to 23:59",
        ));
    assert_eq!(units.map(|path| fs::read(path).unwrap()), original);
    assert_eq!(fx.schedule_log().matches("daemon-reload").count(), 1);
    assert!(fx.path("timer-enabled").is_file());
}

#[test]
fn setting_or_removing_a_schedule_refuses_a_foreign_unit() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    let [service, timer] = fx.schedule_files();
    let original = fs::read(&service).unwrap();
    fs::write(&timer, "hand-written timer").unwrap();
    for action in ["daily", "off"] {
        fx.schedule(action)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("holo did not write "))
            .stderr(predicate::str::contains("holo-backup.timer"));
        assert_eq!(fs::read(&service).unwrap(), original);
        assert_eq!(fs::read_to_string(&timer).unwrap(), "hand-written timer");
    }
    assert_eq!(fx.schedule_log().matches("daemon-reload").count(), 1);
    assert!(fx.path("timer-enabled").is_file());
}

#[test]
fn a_missing_user_systemd_session_keeps_the_files_even_for_off() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    let units = fx.schedule_files();
    let original = units.clone().map(|path| fs::read(path).unwrap());
    for action in ["weekly", "off"] {
        fx.schedule(action)
            .env("FAKE_NO_USER_SYSTEMD", "1")
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "scheduled backups need a systemd user session",
            ));
    }
    assert_eq!(units.map(|path| fs::read(path).unwrap()), original);
    assert_eq!(fx.schedule_log().matches("daemon-reload").count(), 1);
    assert!(fx.path("timer-enabled").is_file());
}

#[test]
fn denied_linger_warns_after_the_timer_is_enabled() {
    let fx = Fixture::with_systemd();
    let user = rustix::process::geteuid().as_raw();
    fx.schedule("daily")
        .env("FAKE_LINGER", "no")
        .env("FAKE_LINGER_REFUSED", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "the timer runs only while you are logged in",
        ))
        .stderr(predicate::str::contains(format!(
            "sudo loginctl enable-linger {user}"
        )));
    assert!(fx.path("timer-enabled").is_file());
    assert!(fx.schedule_log().ends_with("loginctl enable-linger\n"));
}

#[test]
fn off_disables_the_timer_and_removes_the_units_without_changing_linger() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    let before = fx.schedule_log();
    fx.schedule("off")
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ scheduled backups are off"));
    assert!(!fx.path("timer-enabled").exists());
    // A schedule set later must not start a backup for a missed run.
    assert!(!fx.path("timer-stamp").exists());
    for unit in fx.schedule_files() {
        assert!(!unit.exists());
    }
    assert_eq!(
        &fx.schedule_log()[before.len()..],
        "systemctl --user show-environment\n\
         systemctl --user disable --now holo-backup.timer\n\
         systemctl --user clean --what=state holo-backup.timer\n\
         systemctl --user daemon-reload\n"
    );
}

#[test]
fn show_and_off_handle_an_unset_schedule() {
    let fx = Fixture::with_systemd();
    fx.schedule("show")
        .assert()
        .success()
        .stdout("off\nnotify: off\n");
    assert!(!fx.path("schedule.log").exists());
    fx.schedule("off")
        .env("FAKE_NO_USER_SYSTEMD", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("· no backup schedule"));
    assert!(!fx.path("schedule.log").exists());
    assert!(!fx.path("xdg").exists());
}

#[test]
fn the_service_records_an_absolute_config_path_and_uses_the_home_fallback() {
    let fx = Fixture::with_systemd();
    fx.schedule("weekly")
        .env_remove("XDG_CONFIG_HOME")
        .current_dir(fx.path("config"))
        .env("HOLO_CONFIG", "config.toml")
        .assert()
        .success();
    let units = fx.path("home/.config/systemd/user");
    let service = fs::read_to_string(units.join("holo-backup.service")).unwrap();
    assert!(service.contains(&format!(
        "Environment=\"HOLO_CONFIG={}\"\n",
        fx.path("config/config.toml").display()
    )));
    let timer = fs::read_to_string(units.join("holo-backup.timer")).unwrap();
    assert!(timer.contains("OnCalendar=Sun *-*-* 03:00:00\n"));
    assert!(!fx.path("xdg").exists());
}

#[test]
fn schedule_show_maps_systemd_start_time_and_result() {
    let fx = Fixture::with_systemd();
    fx.schedule("daily").assert().success();
    let next = "Wed 2026-12-02 03:00:00 UTC";
    let started = "Tue 2026-12-01 03:00:01 UTC";
    let ended = "Tue 2026-12-01 03:00:15 UTC";
    for (active, start, exit, result, display) in [
        ("inactive", started, ended, "success", "success"),
        ("failed", started, ended, "exit-code", "failed"),
        ("active", started, "", "success", "running"),
        ("activating", started, "", "success", "running"),
        ("inactive", "n/a", "", "success", "-"),
    ] {
        let shown_start = if start == "n/a" { "-" } else { start };
        fx.schedule("show")
            .env("FAKE_NEXT_RUN", next)
            .env("FAKE_STARTED", start)
            .env("FAKE_EXITED", exit)
            .env("FAKE_RESULT", result)
            .env("FAKE_ACTIVE", active)
            .assert()
            .success()
            .stdout(format!(
                "daily 03:00\nnext run  {next}\nlast run  {shown_start}  {display}\nnotify: off\n"
            ));
    }
}

#[test]
fn schedule_show_points_out_an_old_service_when_notifications_are_enabled() {
    let fx = Fixture::with_systemd();
    fx.schedule("weekly")
        .args(["--day", "sat", "--at", "02:30"])
        .assert()
        .success();
    for (command, old) in [
        ("{ argv[]=/usr/bin/holo backup create ; }", true),
        (
            "{ argv[]=/usr/bin/holo backup create --scheduled ; }",
            false,
        ),
    ] {
        let output = fx
            .schedule("show")
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("FAKE_EXEC_START", command)
            .assert()
            .success()
            .stdout(predicate::str::contains("notify: pushover\n"));
        let message =
            predicate::str::contains("run holo backup schedule weekly --day sat --at 02:30 again");
        if old {
            output.stderr(message);
        } else {
            output.stderr(message.not());
        }
    }
}

#[test]
fn verify_reports_damage_and_refuses_a_newer_format() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().assert().success();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .success()
        .stdout("");
    let run = fx.run();
    fs::write(run.join("apps/alpha.tar.zst"), b"damaged").unwrap();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alpha.tar.zst").and(predicate::str::contains("SHA-256")));
    fs::write(run.join("manifest.toml"), "format = 2\n").unwrap();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a newer holo wrote this run"));
}

#[test]
fn backup_needs_room_for_the_config_and_selected_apps_before_it_stops_them() {
    let fx = stop_fixture();
    fx.app("beta");
    let previous = fx.seed_run(FIRST_RUN);
    let estimate: u64 = ["holo.tar.zst", "apps/alpha.tar.zst"]
        .iter()
        .map(|file| fs::metadata(previous.join(file)).unwrap().len())
        .sum();
    let needed = holo_log::size(estimate);

    fx.create()
        .args(["--dry-run", "alpha"])
        .env("HOLO_BACKUP_MIN_FREE", "1G")
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .env("HOLO_TEST_FREE_SPACE", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains("would remove run").not())
        .stderr(predicate::str::contains("stop container").not())
        .stderr(predicate::str::contains(format!(
            "0 B free at {}, estimated run size {needed}",
            fx.path("backups").display()
        )))
        .stderr(predicate::str::contains("left after the run").not())
        .stderr(predicate::str::contains(format!(
            "! the run would fail: backup_dir has 0 B free, and the new run needs about {needed}",
        )));

    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.create()
        .arg("alpha")
        .env("HOLO_BACKUP_MIN_FREE", "1G")
        .env("HOLO_TEST_FREE_SPACE", "0")
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "backup_dir has 0 B free, and the new run needs about {needed}. Free space or set backup_dir to a larger disk",
        )));
    assert_eq!(fx.run(), previous);
    assert!(!fx.log().lines().any(|line| line.starts_with("stop ")));

    fx.create()
        .arg("alpha")
        .env("HOLO_TEST_FREE_SPACE", estimate.to_string())
        .assert()
        .success();
    assert!(fx.run().join("apps/alpha.tar.zst").is_file());
}

#[test]
fn backup_checks_the_space_remaining_before_stopping_containers() {
    let minimum = 1 << 30;
    for (remaining, skipped) in [(minimum - 1, true), (minimum, false), (2 * minimum, false)] {
        let fx = stop_fixture();
        let previous = fx.seed_run(FIRST_RUN);
        let estimate: u64 = ["holo.tar.zst", "apps/alpha.tar.zst"]
            .iter()
            .map(|archive| fs::metadata(previous.join(archive)).unwrap().len())
            .sum();
        fs::remove_file(fx.path("docker.log")).unwrap();
        let run = fx
            .create()
            .env("HOLO_BACKUP_MIN_FREE", "1G")
            .env("HOLO_TEST_FREE_SPACE", (estimate + remaining).to_string())
            .assert();
        if skipped {
            run.code(1).stderr(predicate::str::contains(format!(
                "! skipped the backup: backup_dir has {} free, the new run needs about {}, which would leave {}, less than backup_min_free 1.0 GiB",
                holo_log::size(estimate + remaining), holo_log::size(estimate), holo_log::size(remaining)
            )));
            assert_eq!(fx.run(), previous);
            assert!(!fx.log().contains("stop aa"));
        } else {
            run.success();
            assert_ne!(fx.run(), previous);
            assert!(fx.log().contains("stop aa"));
        }
    }
}

#[test]
fn first_backup_compares_current_free_space_with_the_minimum() {
    let fx = stop_fixture();
    fx.create().env("HOLO_BACKUP_MIN_FREE", "100G")
        .env("HOLO_TEST_FREE_SPACE", (60_u64 << 30).to_string())
        .assert().code(1).stderr(predicate::str::contains(
            "! skipped the backup: backup_dir has 60.0 GiB free, less than backup_min_free 100.0 GiB"
        ));
    assert!(!fx.path("backups").exists());
    assert!(!fx.log().contains("stop aa"));
}

#[test]
fn a_dry_run_below_the_minimum_lists_no_actions() {
    let fx = stop_fixture();
    let previous = fx.seed_run(FIRST_RUN);
    fx.remote_create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_MIN_FREE", "2G")
        .env("HOLO_TEST_FREE_SPACE", (1_u64 << 30).to_string())
        .assert()
        .success()
        .stderr(predicate::str::contains("1.0 GiB left after the run"))
        .stderr(
            predicate::str::contains("! the run would be skipped:")
                .and(predicate::str::contains("would stop").not())
                .and(predicate::str::contains("would upload").not())
                .and(predicate::str::contains("would remove").not()),
        );
    assert_eq!(fx.run(), previous);
    assert!(!fx.path("rclone.log").exists());
}

#[test]
fn first_backup_proceeds_without_an_estimate() {
    let fx = stop_fixture();
    fx.create()
        .env("HOLO_TEST_FREE_SPACE", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "· no earlier run to estimate the size of this run",
        ));
    assert!(fx.run().join("apps/alpha.tar.zst").is_file());
}

#[test]
fn backup_dry_run_displays_its_plan_without_mutating_docker_or_btrfs() {
    for snapshot in [false, true] {
        let fx = stop_fixture();
        let mut cmd = fx.create();
        cmd.args(["--dry-run", "--exclude", "cache"])
            .env("HOLO_TEST_SNAPSHOT", if snapshot { "1" } else { "0" });
        cmd.assert()
            .success()
            .stdout("")
            .stderr(
                predicate::str::is_match(
                    r"\d+\.\d (KiB|MiB|GiB|TiB) free at \S+/backups \(the run creates it\)",
                )
                .unwrap(),
            )
            .stderr(predicate::str::contains("exclude cache from --exclude"))
            .stderr(predicate::str::contains(if snapshot {
                "would take one read-only btrfs snapshot"
            } else {
                "stop container provider"
            }));
        let kept = predicate::str::contains("keeping live running");
        if snapshot {
            cmd.assert().stderr(kept.not());
        } else {
            cmd.assert().stderr(kept);
        }
        let log = fx.log();
        assert!(
            !log.lines()
                .any(|line| line.starts_with("stop ") || line.starts_with("run "))
        );
        assert!(!fx.path("backups").exists());
        assert!(!fx.path("btrfs.log").exists());
    }
}

#[test]
fn backup_dry_run_without_apps_omits_the_mode_line() {
    let fx = Fixture::new();
    fs::create_dir(fx.path("data")).unwrap();
    fx.create()
        .arg("--dry-run")
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("would take one read-only btrfs snapshot").not())
        .stderr(predicate::str::contains("would read live data").not())
        .stderr(predicate::str::contains("would stop containers per app").not());
}

#[test]
fn first_dry_run_shows_only_free_space_for_an_existing_backup_dir() {
    let fx = Fixture::new();
    fx.app("alpha");
    fs::create_dir(fx.path("backups")).unwrap();
    fx.create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_MIN_FREE", "1G")
        .env("HOLO_TEST_FREE_SPACE", (2_u64 << 30).to_string())
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "2.0 GiB free at {}\n",
            fx.path("backups").display()
        )))
        .stderr(predicate::str::contains(
            "no earlier run to estimate the size of this run",
        ))
        .stderr(predicate::str::contains("the run creates it").not());
}

#[test]
fn dry_run_with_zero_minimum_shows_the_estimate_without_space_left() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.seed_run(FIRST_RUN);
    fx.create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_MIN_FREE", "0")
        .env("HOLO_TEST_FREE_SPACE", (1_u64 << 30).to_string())
        .assert()
        .success()
        .stderr(predicate::str::contains("estimated run size"))
        .stderr(predicate::str::contains("left after the run").not());
}

#[test]
fn folders_without_a_service_share_one_note() {
    let fx = Fixture::new();
    fx.app("alpha");
    for folder in ["zeta", "old", "containerd"] {
        fs::create_dir_all(fx.path(&format!("data/{folder}"))).unwrap();
    }
    let output = fx.create().arg("--dry-run").assert().success();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);
    assert_eq!(
        stderr.matches("no registered service").count(),
        1,
        "{stderr}"
    );
    // Only /opt/containerd is containerd's own folder.
    assert!(
        stderr.contains(&format!(
            "folders in {} with no registered service, not backed up: containerd, old, zeta\n",
            fx.path("data").display()
        )),
        "{stderr}"
    );
}

fn backed_up() -> Fixture {
    let fx = stop_fixture();
    fx.create().assert().success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx
}

fn restore(fx: &Fixture) -> Command {
    let mut cmd = fx.holo();
    cmd.args(["restore", "latest"]);
    cmd
}

#[test]
fn extract_progress_reports_the_exact_archive_size_and_restores_the_files() {
    let fx = backed_up();
    let total = holo_log::size(
        fs::metadata(fx.run().join("apps/alpha.tar.zst"))
            .unwrap()
            .len(),
    );
    fx.write("data/alpha/data", "changed data after the backup");

    restore(&fx)
        .arg("alpha")
        .env("HOLO_TEST_PROGRESS_MS", "20")
        .env("FAKE_SLOW_HELPER", "extract")
        .assert()
        .success()
        .stderr(predicate::str::contains("→ extracting alpha\n    "))
        .stderr(predicate::str::contains(format!(
            "    {total} of {total} · "
        )));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn an_interrupt_during_extract_releases_a_blocked_pipe_writer() {
    use std::io::Read as _;

    let fx = Fixture::new();
    fx.app("alpha");
    // An incompressible archive is larger than the pipe and blocks the writer.
    let mut source = fs::File::open("/dev/urandom")
        .unwrap()
        .take(2 * 1024 * 1024);
    let mut file = fs::File::create(fx.path("data/alpha/large")).unwrap();
    std::io::copy(&mut source, &mut file).unwrap();
    fx.create().assert().success();
    let child = restore(&fx)
        .arg("alpha")
        .env("FAKE_HANG_OP", "extract")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    child
        .wait_with_output()
        .unwrap()
        .assert()
        .code(130)
        .stderr(predicate::str::contains("restore interrupted"));
}

#[test]
fn interrupted_extract_cleans_up_staging_directory() {
    let fx = backed_up();
    fx.write("data/alpha/data", "live before interrupted restore");
    let child = restore(&fx)
        .arg("alpha")
        .env("FAKE_HANG_OP", "extract")
        .env("FAKE_STAGE_ON_HANG", "1")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    child
        .wait_with_output()
        .unwrap()
        .assert()
        .code(130)
        .stderr(predicate::str::contains("restore interrupted"));
    let leftovers: Vec<_> = fs::read_dir(fx.path("data"))
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".alpha.restore-")
        })
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    assert!(fx.log().contains("__helper remove "), "{}", fx.log());
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "live before interrupted restore"
    );
}

#[test]
fn restore_of_an_address_accepts_apps_and_refuses_config() {
    let fx = backed_up();
    fx.write("data/alpha/data", "changed after backup");
    restore(&fx)
        .args(["media/alpha", "--apps"])
        .assert()
        .success()
        .stderr(predicate::str::contains("old data is in"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
    restore(&fx)
        .args(["media/alpha", "--config"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn restore_exchanges_app_data_and_restarts_even_opted_out_containers() {
    let fx = backed_up();
    fx.write("data/alpha/data", "changed after backup");
    restore(&fx)
        .arg("media/alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("old data is in"))
        .stderr(predicate::str::contains("holo docker up").not());
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
    let old = replaced(&fx);
    assert_eq!(
        fs::read_to_string(old.join("data")).unwrap(),
        "changed after backup"
    );
    let log = fx.log();
    assert!(log.find("__helper extract").unwrap() < log.find("stop cc").unwrap());
    assert!(log.find("stop aa").unwrap() < log.find("__helper exchange").unwrap());
    assert!(log.find("__helper exchange").unwrap() < log.find("start aa").unwrap());
    assert!(log.find("start aa").unwrap() < log.find("start bb").unwrap());
}

#[test]
fn restore_refuses_to_stop_a_paused_container() {
    let fx = backed_up();
    add_paused_writer(&fx);
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(PAUSED_ERROR));
    let log = fx.log();
    assert!(!log.lines().any(|line| line.starts_with("stop ")));
    assert!(!log.contains("__helper exchange"));
}

#[test]
fn restore_refuses_to_stop_an_auto_remove_container() {
    let fx = backed_up();
    fx.write("data/alpha/data", "changed after backup");
    add_auto_remove_writer(&fx);

    restore(&fx)
        .args(["alpha", "--dry-run"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(AUTO_REMOVE_ERROR));
    assert!(!fx.log().contains("__helper extract"));

    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(AUTO_REMOVE_ERROR));
    let log = fx.log();
    assert!(log.contains("__helper extract"));
    assert!(!log.lines().any(|line| line.starts_with("stop ")));
    assert!(!log.contains("__helper exchange"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "changed after backup"
    );
    assert_eq!(fs::read_dir(fx.path("data")).unwrap().count(), 1);
}

fn replaced(fx: &Fixture) -> PathBuf {
    fs::read_dir(fx.path("data"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".alpha.replaced-")
        })
        .unwrap()
        .path()
}

#[test]
fn restore_can_discard_old_data_or_handle_a_missing_folder() {
    for missing in [false, true] {
        let fx = backed_up();
        if missing {
            fs::remove_dir_all(fx.path("data/alpha")).unwrap();
        }
        restore(&fx)
            .args(["--apps", "--discard-old"])
            .assert()
            .success();
        assert_eq!(
            fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
            "app data\n"
        );
        assert_eq!(fs::read_dir(fx.path("data")).unwrap().count(), 1);
    }
}

#[test]
fn restore_refuses_a_run_inside_the_app_folder() {
    let fx = backed_up();
    let app = fx.path("data/alpha");
    let run = app.join("backup-run");
    fs::rename(fx.run(), &run).unwrap();
    fx.write("data/alpha/data", "keep");
    let run_files = ["manifest.toml", "holo.tar.zst", "apps/alpha.tar.zst"]
        .map(|name| (run.join(name), fs::read(run.join(name)).unwrap()));

    for extra in [&["--dry-run"][..], &[]] {
        fx.holo()
            .arg("restore")
            .arg(&run)
            .args(["alpha", "--discard-old"])
            .args(extra)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "restore destination {} overlaps the backup run",
                app.display()
            )));
        assert_eq!(fs::read_to_string(app.join("data")).unwrap(), "keep");
        assert_eq!(fs::read_dir(fx.path("data")).unwrap().count(), 1);
        for (path, contents) in &run_files {
            assert_eq!(fs::read(path).unwrap(), *contents);
        }
    }
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_protects_live_configuration_even_when_a_full_restore_would_skip_it() {
    let fx = backed_up();
    let config = fx.path("data/alpha/config");
    fs::rename(fx.path("config"), &config).unwrap();
    fx.write("data/alpha/data", "keep");
    let files = ["config.toml", "env.toml"].map(|name| fs::read(config.join(name)).unwrap());

    for args in [
        &["alpha", "--dry-run"][..],
        &["alpha", "--discard-old"],
        &[],
    ] {
        restore(&fx)
            .env("HOLO_CONFIG", config.join("config.toml"))
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("app `alpha`"))
            .stderr(predicate::str::contains(config.display().to_string()));
        assert_eq!(
            ["config.toml", "env.toml"].map(|name| fs::read(config.join(name)).unwrap()),
            files
        );
        assert_eq!(
            fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
            "keep"
        );
    }
    let log = fx.log();
    assert!(!log.contains("__helper extract"));
    assert!(!log.lines().any(|line| line.starts_with("stop ")));
}

#[test]
fn restore_protects_the_target_of_a_linked_env_file() {
    let fx = backed_up();
    let env = fx.path("config/env.toml");
    let target = fx.path("data/alpha/variables");
    fs::rename(&env, &target).unwrap();
    std::os::unix::fs::symlink(&target, &env).unwrap();

    restore(&fx)
        .args(["alpha", "--discard-old"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app `alpha`"))
        .stderr(predicate::str::contains(target.display().to_string()));
    assert!(target.is_file());
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_protects_an_intermediate_link_to_the_active_config() {
    let fx = backed_up();
    let config = fx.path("config/config.toml");
    let link = fx.path("data/alpha/current");
    fs::rename(&config, fx.path("config/actual.toml")).unwrap();
    std::os::unix::fs::symlink("../../config/actual.toml", &link).unwrap();
    std::os::unix::fs::symlink("../data/alpha/current", &config).unwrap();

    restore(&fx)
        .args(["alpha", "--discard-old"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app `alpha`"))
        .stderr(predicate::str::contains(link.display().to_string()));
    assert!(config.is_file());
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_protects_a_missing_journal_target_inside_the_app() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().assert().success();
    let journal = fx.path("config/backup-stopped");
    let target = fx.path("data/alpha/data");
    fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink("../data/alpha/data", &journal).unwrap();

    for preview in [true, false] {
        restore(&fx)
            .args(["alpha", "--discard-old"])
            .args(preview.then_some("--dry-run"))
            .assert()
            .code(1)
            .stderr(predicate::str::contains("app `alpha`"))
            .stderr(predicate::str::contains(target.display().to_string()));
        assert!(journal.is_symlink());
        assert!(!target.exists());
    }
}

#[test]
fn restore_protects_directory_links_with_a_trailing_slash() {
    let fx = backed_up();
    let link = fx.path("data/alpha/current");
    std::os::unix::fs::symlink("../../config", &link).unwrap();
    std::os::unix::fs::symlink("data/alpha/current", fx.path("outside")).unwrap();
    for (name, target) in [("first", "outside/"), ("second", "outside/.")] {
        let dir = fx.path(name);
        std::os::unix::fs::symlink(target, &dir).unwrap();
        restore(&fx)
            .env("HOLO_CONFIG", dir.join("config.toml"))
            .args(["alpha", "--dry-run"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("app `alpha`"))
            .stderr(predicate::str::contains(link.display().to_string()));
        assert!(dir.join("config.toml").is_file());
    }
}

#[test]
fn restore_protects_stack_locks_and_journal_but_allows_sibling_apps() {
    let fx = Fixture::new();
    for name in ["locks", "backup-stopped", "alpha"] {
        fx.app(name);
    }
    fx.create().assert().success();
    fx.write("config/locks/stack-media.lock", "keep");
    for name in ["locks", "backup-stopped"] {
        restore(&fx)
            .env("HOLO_DATA_DIR", fx.path("config"))
            .args([name, "--discard-old"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!("app `{name}`")))
            .stderr(predicate::str::contains(
                fx.path("config").join(name).display().to_string(),
            ));
    }
    assert_eq!(
        fs::read_to_string(fx.path("config/locks/stack-media.lock")).unwrap(),
        "keep"
    );
    assert!(!fx.path("config/backup-stopped").exists());
    restore(&fx)
        .env("HOLO_DATA_DIR", fx.path("config"))
        .arg("alpha")
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fx.path("config/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn restore_refuses_app_data_that_overlaps_a_stack() {
    let fx = backed_up();
    let compose = "services: {}\n# Edited after the backup\n";
    fx.write("stack/alpha/compose.yml", compose);

    for extra in [&["--dry-run"][..], &[]] {
        restore(&fx)
            .arg("alpha")
            .args(extra)
            .env("HOLO_DATA_DIR", fx.path("stack"))
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "the data folder of app `alpha` ({}) overlaps stack `media` ({}); \
                 holo backs up stack files and app data apart, so set data_dir to a folder outside \
                 the stacks and move the app data there",
                fx.path("stack/alpha").display(),
                fx.path("stack").display()
            )));
        assert_eq!(
            fs::read_to_string(fx.path("stack/alpha/compose.yml")).unwrap(),
            compose
        );
    }
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn full_restore_refuses_app_data_in_a_stack_that_the_restored_config_registers() {
    let fx = backed_up();
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    let compose = fs::read_to_string(fx.path("stack/alpha/compose.yml")).unwrap();

    for extra in [&["--dry-run"][..], &["--discard-old"]] {
        restore(&fx)
            .args(extra)
            .env("HOLO_BACKUP_DIR", fx.path("backups"))
            .env("HOLO_DATA_DIR", fx.path("stack"))
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "the data folder of app `alpha` ({}) overlaps stack `media` ({})",
                fx.path("stack/alpha").display(),
                fx.path("stack").display()
            )));
        assert_eq!(
            fs::read_to_string(fx.path("stack/alpha/compose.yml")).unwrap(),
            compose
        );
        assert!(!fx.path("config/config.toml").exists());
    }
}

#[test]
fn restore_checks_every_archive_before_writing() {
    let fx = backed_up();
    fs::write(fx.run().join("apps/alpha.tar.zst"), "damaged").unwrap();
    fx.write("data/alpha/data", "keep");
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("SHA-256 or size mismatch"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "keep"
    );
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_refuses_unknown_apps_after_the_helper_sweep() {
    let fx = backed_up();
    restore(&fx)
        .arg("unknown")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app `unknown` was not in run"));
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_refuses_an_app_that_failed_in_the_run() {
    let fx = stop_fixture();
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app alpha: archive failed in run"));
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn restore_refuses_when_the_data_dir_has_too_little_space() {
    let fx = backed_up();
    let path = fx.run().join("manifest.toml");
    let mut input = fs::read_to_string(&path).unwrap();
    let start = input.rfind("bytes_read = ").unwrap() + "bytes_read = ".len();
    let end = start + input[start..].find('\n').unwrap();
    input.replace_range(start..end, "9223372036854775807");
    fs::write(path, input).unwrap();
    restore(&fx).arg("alpha").assert().code(1).stderr(
        predicate::str::is_match(r"need 8388608\.0 TiB, \d+\.\d (KiB|MiB|GiB|TiB) free").unwrap(),
    );
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn a_failed_unpack_keeps_the_live_app() {
    let fx = backed_up();
    fx.write("data/alpha/data", "keep");
    restore(&fx)
        .arg("alpha")
        .env("FAKE_EXTRACT_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("extract alpha"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "keep"
    );
    assert!(!fx.log().contains("stop aa"));
}

#[test]
fn restore_dry_run_prints_what_would_change_without_a_helper() {
    let fx = backed_up();
    fx.write("data/.alpha.restore-20260301T000000Z/file", "stale");
    fx.write("data/.alpha.replaced-20260201T000000Z/file", "old");
    restore(&fx)
        .args(["--apps", "--dry-run"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            ".alpha.restore-20260301T000000Z is left from an interrupted restore; it holds an unfinished copy, or your old data if the restore stopped at its last step; check it before you remove it",
        ))
        .stderr(predicate::str::contains(
            ".alpha.replaced-20260201T000000Z holds old data from an earlier restore; remove it \
             when you no longer need it",
        ))
        .stderr(predicate::str::contains("move the old app folder"))
        .stderr(predicate::str::contains("stop container provider"));
    assert!(!fx.log().contains("__helper"));
    assert!(!fx.log().contains("stop aa"));
}

#[test]
fn restore_passes_the_target_owner_to_the_helper() {
    let fx = backed_up();
    restore(&fx)
        .arg("alpha")
        .env("HOLO_UID", "60001")
        .env("HOLO_GID", "60002")
        .env("FAKE_EXTRACT_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("remap UID"))
        .stderr(predicate::str::contains("to 60001"));
    assert!(
        fx.log()
            .lines()
            .any(|line| line.contains("__helper extract") && line.ends_with("60001 60002"))
    );
}

#[test]
fn restore_refuses_an_app_mount_point() {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    if !mounts
        .lines()
        .any(|line| line.split_whitespace().nth(4) == Some("/sys/fs/cgroup"))
    {
        return;
    }
    let fx = Fixture::new();
    fx.app("cgroup");
    fx.create().assert().success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .env("HOLO_DATA_DIR", "/sys/fs")
        .arg("cgroup")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a mount point or subvolume root",
        ));
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
}

#[test]
fn a_killed_restore_keeps_a_journal_and_reports_the_unfinished_folder() {
    let fx = backed_up();
    let mut child = restore(&fx)
        .arg("alpha")
        .env("FAKE_HANG_OP", "exchange")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    child.kill().unwrap();
    child.wait().unwrap();
    recover_interrupted_restore(&fx);
}

fn recover_interrupted_restore(fx: &Fixture) {
    let data = fx.path("data");
    let staging = fs::read_dir(&data)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".alpha.restore-")
        })
        .unwrap()
        .path();
    fs::rename(staging, data.join(".alpha.restore-20260201T000000Z")).unwrap();
    let logs = fx.log();
    let helper = logs
        .lines()
        .find(|line| line.contains("__helper exchange"))
        .unwrap()
        .split_whitespace()
        .find(|arg| arg.starts_with("holo-helper-"))
        .unwrap();
    let pid = fs::read_to_string(fx.path(&format!("{helper}.pid"))).unwrap();
    assert!(
        Command::new("kill")
            .args(["-KILL", pid.trim()])
            .status()
            .unwrap()
            .success()
    );
    assert!(fx.path("config/backup-stopped").is_file());
    fx.write("existing", "aa\nbb\ncc\n");
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(fx)
        .arg("alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "is left from an interrupted restore",
        ))
        .stderr(predicate::str::contains("recovering containers for alpha"));
    assert!(!fx.path("config/backup-stopped").exists());
    assert!(data.join(".alpha.restore-20260201T000000Z").is_dir());
    let log = fx.log();
    assert!(log.find("start aa\n").unwrap() < log.find("__helper extract").unwrap());
}

fn default_home_backup() -> Fixture {
    let fx = Fixture::new();
    let root = fx.0.root().display();
    fx.app("alpha");
    let stack = fx.path("source-home/holo/media");
    fs::create_dir_all(stack.parent().unwrap()).unwrap();
    fs::rename(fx.path("stack"), stack).unwrap();
    fx.write(
        "config/config.toml",
        &format!(
            "data_dir = \"{root}/data\"\nbackup_dir = \"{root}/backups\"\nuid = 55000\ngid = 55010\nhostname = 'example-host'\npublic_ip = '192.0.2.10'\nlan_ip = '192.0.2.20'\ndocker_gid = 55020\n[stacks]\nmedia = \"{root}/source-home/holo/media\"\n"
        ),
    );
    fs::set_permissions(
        fx.path("config/config.toml"),
        fs::Permissions::from_mode(0o400),
    )
    .unwrap();
    fx.create()
        .env("HOME", fx.path("source-home"))
        .assert()
        .success();
    fx
}

#[test]
fn new_host_restore_maps_stack_paths_and_reports_the_target_preferences() {
    for override_owner in [false, true] {
        let fx = default_home_backup();
        fs::remove_dir_all(fx.path("data/alpha")).unwrap();
        let home = fx.path("target-home");
        let path = fx.path("target/config.toml");
        let mut command = fx.holo();
        command
            .arg("restore")
            .arg(fx.run())
            .env("HOLO_CONFIG", &path)
            .env("HOME", &home);
        let (uid, gid) = if override_owner {
            command.env("HOLO_UID", "55001").env("HOLO_GID", "55011");
            ("55001".to_owned(), "55011".to_owned())
        } else {
            (user_id("-u"), user_id("-g"))
        };
        let output = command.output().unwrap();
        output
            .assert()
            .success()
            .stdout("")
            .stderr(predicate::str::contains(format!(
                "remap UID 55000 to {uid}, GID 55010 to {gid}"
            )))
            .stderr(predicate::str::contains("sample-secret-value").not())
            .stderr(predicate::str::contains(
                "run `holo docker up` when ready to deploy the restored stacks",
            ))
            .stderr(predicate::str::contains("hostname = example-host"))
            .stderr(predicate::str::contains("public_ip = 192.0.2.10"))
            .stderr(predicate::str::contains("lan_ip = 192.0.2.20"))
            .stderr(predicate::str::contains("docker_gid = 55020"))
            .stderr(predicate::str::contains(format!("uid = {uid}")))
            .stderr(predicate::str::contains(format!("gid = {gid}")))
            .stderr(predicate::str::contains(format!(
                "data_dir = {}",
                fx.path("data").display()
            )));
        check_new_host_files(&fx, &path, &home.join("holo/media"), &uid, &gid);
    }
}

fn user_id(flag: &str) -> String {
    let id = Command::new("id").arg(flag).output().unwrap();
    assert!(id.status.success());
    String::from_utf8(id.stdout).unwrap().trim().to_owned()
}

fn check_new_host_files(fx: &Fixture, config_path: &Path, stack: &Path, uid: &str, gid: &str) {
    let config = fs::read_to_string(config_path).unwrap();
    assert!(config.contains(&stack.display().to_string()));
    assert!(config.contains(&format!("uid = \"{uid}\"")));
    assert!(config.contains(&format!("gid = \"{gid}\"")));
    assert!(stack.join("alpha/compose.yml").is_file());
    assert!(!stack.join(".compose.auto.yml").exists());
    assert_eq!(mode(config_path), 0o600);
    assert_eq!(mode(&config_path.with_file_name("env.toml")), 0o600);
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn config_only_skips_identical_files_and_leaves_app_data() {
    let fx = Fixture::new();
    fx.app("alpha");
    let path = fx.path("config/config.toml");
    let config = fs::read(&path).unwrap();
    fx.create().assert().success();
    fx.write("data/alpha/data", "changed");
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .arg("--config")
        .assert()
        .success()
        .stderr(predicate::str::contains("skip identical"))
        .stderr(predicate::str::contains("holo docker up").not());
    assert_eq!(fs::read(path).unwrap(), config);
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "changed"
    );
    assert!(!fx.log().contains("__helper"));
}

#[test]
fn different_config_is_refused_then_kept_aside_on_request() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().assert().success();
    let config_path = fx.path("config/config.toml");
    let archived = fs::read_to_string(&config_path).unwrap();
    let changed = format!("hostname = \"new-host\"\n{archived}");
    fs::write(&config_path, &changed).unwrap();
    fx.write("stack/alpha/compose.yml", "services: {}\n# local edit\n");
    restore(&fx)
        .arg("--config")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("differs; use --overwrite-config"));
    assert_eq!(fs::read_to_string(&config_path).unwrap(), changed);
    restore(&fx)
        .args(["--config", "--overwrite-config"])
        .assert()
        .success();
    assert!(
        !fs::read_to_string(&config_path)
            .unwrap()
            .contains("new-host")
    );
    let old = replaced_path(&fx.path("config"), "config.toml");
    assert_eq!(fs::read_to_string(old).unwrap(), changed);
    let old_stack = replaced_path(fx.0.root(), "stack");
    assert!(
        fs::read_to_string(old_stack.join("alpha/compose.yml"))
            .unwrap()
            .contains("# local edit")
    );
}

fn replaced_path(dir: &Path, name: &str) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{name}.replaced-"))
        })
        .unwrap()
        .path()
}

#[test]
fn backup_without_home_requires_a_backup_dir() {
    let fx = Fixture::new();
    fx.write("config/config.toml", "");
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("set backup_dir"));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_config_dry_run_does_not_write_to_the_target() {
    let fx = default_home_backup();
    let path = fx.path("target/config.toml");
    fx.holo()
        .arg("restore")
        .arg(fx.run())
        .args(["--config", "--dry-run"])
        .env("HOLO_CONFIG", &path)
        .env("HOME", fx.path("target-home"))
        .assert()
        .success()
        .stderr(predicate::str::contains("write"))
        .stderr(predicate::str::contains("sample-secret-value").not());
    assert!(!path.exists());
    assert!(!fx.path("target-home").exists());
}

#[test]
fn closed_stderr_does_not_prevent_cleanup() {
    for args in [&["--dry-run"][..], &[][..]] {
        let fx = stop_fixture();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let status = fx.create().args(args).stderr(writer).status().unwrap();
        assert_eq!(status.code(), Some(0));
        if args.is_empty() {
            check_stop_order(&fx.log());
            assert!(!fx.path("config/backup-stopped").exists());
        }
    }
}

#[test]
fn recovery_retries_only_failed_ids_and_runs_before_backup_planning() {
    let fx = Fixture::new();
    fx.write(
        "config/backup-stopped",
        "app = 'alpha'\nids = ['aa', 'bb', 'cc']\n",
    );
    fx.write("existing", "aa\nbb\ncc\n");
    fx.create()
        .arg("unknown")
        .env("FAKE_START_FAIL", "aa")
        .env("FAKE_START_MISSING", "bb")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("cannot start container aa"))
        .stderr(predicate::str::contains("test start failure"))
        .stderr(predicate::str::contains("backup-stopped"));
    let path = fx.path("config/backup-stopped");
    let journal = fs::read_to_string(&path).unwrap();
    assert!(journal.lines().any(|line| line == "ids = [\"aa\"]"));
    assert!(fx.log().contains("start cc\n"));
    assert!(!fx.path("backups").exists());
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx.create()
        .arg("unknown")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("unknown app address"));
    assert!(fx.log().contains("start aa\n"));
    assert!(!fx.log().contains("start cc\n"));
    assert!(!path.exists());
}

#[test]
fn restore_recovers_even_if_the_run_cannot_be_planned() {
    let fx = Fixture::new();
    fx.write("config/backup-stopped", "app = 'alpha'\nids = ['aa']\n");
    fx.write("existing", "aa\n");
    restore(&fx)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("no finished backup runs"));
    assert!(fx.log().contains("start aa\n"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn restore_finishes_journal_recovery_when_interrupted() {
    let fx = Fixture::new();
    fx.write("config/backup-stopped", "app = 'alpha'\nids = ['aa']\n");
    fx.write("existing", "aa\n");

    restore(&fx)
        .env("FAKE_TERM_ON_START", "aa")
        .assert()
        .code(130)
        .stderr(predicate::str::contains("recovering containers for alpha"))
        .stderr(predicate::str::contains("restore interrupted"));
    assert!(fx.log().lines().any(|line| line == "start aa"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn stale_snapshot_failure_blocks_live_backup_before_planning() {
    let fx = stop_fixture();
    fx.write("data/.holo-snapshot-20260301T000000Z/old", "");
    fx.create()
        .arg("--live")
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DELETE_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("could not remove snapshot"))
        .stderr(predicate::str::contains("btrfs property set -ts"))
        .stderr(predicate::str::contains("btrfs subvolume delete"));
    assert!(!fx.path("backups").exists());
    assert!(!fx.log().contains("stop "));
    let calls = fs::read_to_string(fx.path("btrfs.log")).unwrap();
    assert!(!calls.contains("subvolume snapshot"));
}

#[test]
fn dry_run_only_reports_stale_snapshots_and_restore_sweeps_them() {
    let fx = backed_up();
    let stale = "data/.holo-snapshot-20260301T000000Z/old";
    fx.write(stale, "");
    let mut preview = fx.create();
    preview.args(["--dry-run", "--live"]);
    let mut preview_restore = restore(&fx);
    preview_restore.args(["--dry-run", "--apps"]);
    for mut command in [preview, preview_restore] {
        command
            .env("HOLO_TEST_SNAPSHOT", "1")
            .assert()
            .success()
            .stderr(predicate::str::contains("would remove stale snapshot"));
        assert!(fx.path(stale).is_file());
        assert!(!fx.path("btrfs.log").exists());
    }
    restore(&fx)
        .arg("--apps")
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("removed stale snapshot"));
    assert!(!fx.path(stale).exists());
    assert!(
        fs::read_to_string(fx.path("btrfs.log"))
            .unwrap()
            .contains("subvolume delete")
    );
}

#[test]
fn a_vanished_container_does_not_break_inspect() {
    let fx = stop_fixture();
    fx.write("running", "aa\nbb\ncc\ndd\nee\n");
    fx.create()
        .env("FAKE_INSPECT_MISSING", "ee")
        .assert()
        .success();
    check_stop_order(&fx.log());
    assert!(!fx.log().contains("stop ee"));
}

#[test]
fn a_stop_failure_marks_one_app_failed_and_restores_attempted_ids() {
    let fx = stop_fixture();
    fx.app("beta");
    fx.create()
        .env("FAKE_STOP_FAIL", "aa")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app alpha failed"))
        .stderr(predicate::str::contains("test stop failure"))
        .stderr(predicate::str::contains("binds all of data_dir").count(1))
        .stderr(predicate::str::contains("finished with failures"));
    assert!(fx.log().contains("start aa\nstart bb\n"));
    assert!(!fx.path("config/backup-stopped").exists());
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
}

#[test]
fn backup_fails_only_the_app_that_would_stop_a_paused_container() {
    let fx = stop_fixture();
    fx.app("beta");
    add_paused_writer(&fx);
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app alpha failed"))
        .stderr(predicate::str::contains(PAUSED_ERROR));
    let log = fx.log();
    assert!(log.contains("{{json .State.Paused}}"));
    assert!(!log.lines().any(|line| line.starts_with("stop ")));
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
}

#[test]
fn backup_fails_only_the_app_that_would_stop_an_auto_remove_container() {
    let fx = stop_fixture();
    fx.app("beta");
    add_auto_remove_writer(&fx);

    fx.create()
        .arg("--dry-run")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(AUTO_REMOVE_ERROR));
    assert!(!fx.path("backups").exists());

    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app alpha failed"))
        .stderr(predicate::str::contains(AUTO_REMOVE_ERROR));
    let log = fx.log();
    assert!(log.contains("{{json .HostConfig.AutoRemove}}"));
    assert!(!log.lines().any(|line| line.starts_with("stop ")));
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(manifest.contains("status = \"failed\""));
}

#[test]
fn a_failed_restart_after_a_failed_stop_ends_the_run() {
    let fx = stop_fixture();
    fx.app("beta");
    fx.create()
        .env("FAKE_STOP_FAIL", "aa")
        .env("FAKE_START_FAIL", "bb")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "containers stopped for this app could not all be started again",
        ))
        .stderr(predicate::str::contains("test start failure"));
    // bb waits in the journal for the next run, and beta was never tried.
    let journal = fs::read_to_string(fx.path("config/backup-stopped")).unwrap();
    assert!(journal.contains("\"bb\""), "{journal}");
    assert!(!fx.log().contains("data/beta"));
    assert!(!fx.path("backups").read_dir().unwrap().any(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".partial")
    }));
}

#[test]
fn a_hangup_during_stop_restarts_only_the_attempted_containers() {
    let fx = stop_fixture();
    fx.create().env("FAKE_HUP_ON_STOP", "bb").assert().code(130);
    let log = fx.log();
    assert!(log.contains("stop bb\nstart bb\n"));
    assert!(!log.contains("stop aa\n"));
    assert!(!log.contains("__helper archive"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn unreadable_bind_sources_do_not_block_backup_or_restore() {
    let fx = stop_fixture();
    // A symlink makes the unrelated source a candidate for canonicalization.
    // Traversal is denied until we make the parent searchable again.
    fx.write("restricted/containers/entry", "");
    std::os::unix::fs::symlink(fx.path("restricted"), fx.path("alias")).unwrap();
    let mount = container_line(
        &fx,
        "ee",
        "log",
        "alias/containers",
        "bridge",
        "null",
        false,
    );
    let inspected = fs::read_to_string(fx.path("inspected")).unwrap();
    fx.write("inspected", &(inspected + &mount));
    fx.write("running", "aa\nbb\ncc\ndd\nee\n");
    fx.write(
        "stack/resolved.json",
        &format!(
            r#"{{"services":{{"log":{{"volumes":[{{"type":"bind","source":"{}"}}]}}}}}}"#,
            fx.path("alias/containers").display()
        ),
    );
    let path = fx.path("restricted");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let backup = fx.create().output().unwrap();
    let restore = restore(&fx).arg("alpha").output().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    backup.assert().success();
    restore.assert().success();
    assert!(!fx.log().contains("stop ee"));
}

#[test]
fn a_symlinked_app_fails_without_reading_its_target() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fs::rename(fx.path("data/alpha"), fx.path("outside")).unwrap();
    std::os::unix::fs::symlink(fx.path("outside"), fx.path("data/alpha")).unwrap();
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a link; holo backs up only real folders",
        ));
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    assert!(
        fs::read_to_string(fx.run().join("manifest.toml"))
            .unwrap()
            .contains("status = \"failed\"")
    );
    assert!(
        !fx.log()
            .lines()
            .any(|line| line.contains("__helper archive") && line.contains("/alpha "))
    );
}

#[test]
fn restore_skips_failed_apps_and_still_restores_completed_archives() {
    for apps_only in [false, true] {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.app("beta");
        fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
        fx.write("data/alpha/data", "keep");
        fx.write("data/beta/data", "replace");
        fs::remove_file(fx.path("config/env.toml")).unwrap();
        let mut command = restore(&fx);
        if apps_only {
            command.arg("--apps");
        }
        command
            .assert()
            .code(1)
            .stderr(predicate::str::contains("skipping app alpha"));
        assert_eq!(
            fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
            "keep"
        );
        assert_eq!(
            fs::read_to_string(fx.path("data/beta/data")).unwrap(),
            "app data\n"
        );
        assert_eq!(fx.path("config/env.toml").exists(), !apps_only);
    }
}

#[test]
fn restored_stack_root_and_subfolders_keep_their_modes() {
    let fx = Fixture::new();
    fx.app("alpha");
    for (path, mode) in [("stack", 0o710), ("stack/alpha", 0o750)] {
        fs::set_permissions(fx.path(path), fs::Permissions::from_mode(mode)).unwrap();
    }
    fx.create().assert().success();
    fs::remove_dir_all(fx.path("stack")).unwrap();
    restore(&fx).arg("--config").assert().success();
    assert_eq!(mode(&fx.path("stack")), 0o710);
    assert_eq!(mode(&fx.path("stack/alpha")), 0o750);
}

#[test]
fn owner_overrides_are_written_even_when_the_original_config_matches() {
    let fx = default_home_backup();
    restore(&fx)
        .arg("--config")
        .env("HOME", fx.path("source-home"))
        .env("HOLO_UID", "55001")
        .env("HOLO_GID", "55011")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "wrote target uid 55001 and gid 55011",
        ));
    let saved = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    assert!(saved.contains("uid = \"55001\""));
    assert!(saved.contains("gid = \"55011\""));
}

fn mountinfo(fx: &Fixture, mounts: &[(&str, &str)]) -> PathBuf {
    use std::fmt::Write as _;
    let mut input = String::new();
    for (i, (path, options)) in mounts.iter().enumerate() {
        writeln!(
            input,
            "{} 0 0:1 / {} {options} - btrfs /dev/example rw",
            i + 1,
            fx.path(path).display()
        )
        .unwrap();
    }
    fx.write("mountinfo", &input);
    fx.path("mountinfo")
}

#[test]
fn a_mount_without_the_delete_option_uses_stops_but_still_sweeps() {
    let fx = stop_fixture();
    fx.write("data/.holo-snapshot-20260301T000000Z/old", "");
    let mounts = mountinfo(&fx, &[("data", "rw")]);
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("HOLO_TEST_MOUNTINFO", mounts)
        .assert()
        .success()
        .stderr(predicate::str::contains("lacks user_subvol_rm_allowed"));
    check_stop_order(&fx.log());
    let calls = fs::read_to_string(fx.path("btrfs.log")).unwrap();
    assert!(calls.contains("subvolume delete"));
    assert!(!calls.contains("subvolume snapshot"));
}

#[test]
fn an_app_on_its_own_mount_is_stopped_while_other_apps_use_the_snapshot() {
    let fx = stop_fixture();
    fx.app("beta");
    let mounts = mountinfo(
        &fx,
        &[("data", "rw,user_subvol_rm_allowed"), ("data/alpha", "rw")],
    );
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("HOLO_TEST_MOUNTINFO", mounts)
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "has its own subvolume or a mount in it; stopping the app",
        ));
    check_stop_order(&fx.log());
    let log = fx.log();
    assert!(log.lines().any(|line| line.contains("__helper archive")
        && line.contains(".holo-snapshot-")
        && line.contains("/beta ")));
    assert!(log.lines().any(|line| line.contains("__helper archive")
        && !line.contains(".holo-snapshot-")
        && line.contains("/alpha ")));
}

#[test]
fn an_app_with_a_nested_mount_uses_stop_mode_when_a_snapshot_is_available() {
    let fx = stop_fixture();
    fx.write("data/alpha/cache/other-filesystem", "do not archive");
    let mounts = mountinfo(
        &fx,
        &[
            ("data", "rw,user_subvol_rm_allowed"),
            ("data/alpha/cache", "rw"),
        ],
    );
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("HOLO_TEST_MOUNTINFO", mounts)
        .assert()
        .success()
        .stderr(predicate::str::contains("archiving alpha (stopped)"))
        .stderr(predicate::str::contains("skip mount point"));
    assert!(
        fs::read_to_string(fx.run().join("manifest.toml"))
            .unwrap()
            .contains("mode = \"stopped\"")
    );
    let archive = members(&fx.run().join("apps/alpha.tar.zst"));
    assert!(archive.contains(&PathBuf::from("cache")));
    assert!(!archive.contains(&PathBuf::from("cache/other-filesystem")));
}

#[test]
fn a_stopped_read_archives_a_directory_with_inode_two() {
    let fx = stop_fixture();
    fx.write("data/alpha/placeholder/file", "app data\n");
    fx.create()
        .env("FAKE_DOCKER_PLACEHOLDER", "alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("archiving alpha (stopped)"));
    let archive = members(&fx.run().join("apps/alpha.tar.zst"));
    assert!(archive.contains(&PathBuf::from("placeholder")));
    assert!(archive.contains(&PathBuf::from("placeholder/file")));
}

#[test]
fn an_empty_subvolume_placeholder_fails_only_its_app() {
    let fx = stop_fixture();
    fx.app("beta");
    fs::create_dir(fx.path("data/alpha/placeholder")).unwrap();
    let out = fx
        .create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DOCKER_PLACEHOLDER", "alpha")
        .assert()
        .code(1);
    // The error names the app folder, not the temporary snapshot, says what
    // to do, and carries no icon of the helper's.
    let error = format!(
        "{} is a nested subvolume, which the snapshot can't read; exclude it with a \
         backup rule or --exclude",
        fx.path("data/alpha/placeholder").display()
    );
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
    let line = stderr
        .lines()
        .find(|line| line.starts_with("! app alpha failed: "))
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(
        line.ends_with(&format!("(exit status: 1): {error}")),
        "{line}"
    );
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(
        manifest.contains(&format!("(exit status: 1): {error}\"")),
        "{manifest}"
    );
    assert!(
        !manifest.contains('✗') && !manifest.contains(".holo-snapshot-"),
        "{manifest}"
    );
    assert!(
        fx.log()
            .lines()
            .any(|line| line.contains("__helper archive") && line.contains(".holo-snapshot-"))
    );
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
}

#[test]
fn an_excluded_subvolume_placeholder_is_archived_empty() {
    let fx = Fixture::new();
    fx.app("alpha");
    fs::create_dir(fx.path("data/alpha/placeholder")).unwrap();
    fx.create()
        .args(["--exclude", "/placeholder/"])
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DOCKER_PLACEHOLDER", "alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("archiving alpha (snapshot)"));
    let mut archived = members(&fx.run().join("apps/alpha.tar.zst"));
    archived.sort();
    assert_eq!(
        archived,
        [
            PathBuf::from("."),
            PathBuf::from("data"),
            PathBuf::from("placeholder")
        ]
    );
}

#[test]
fn nested_mounts_are_archived_empty_and_refused_on_restore() {
    let fx = stop_fixture();
    fx.write("data/alpha/cache/other-filesystem", "do not archive");
    let mounts = mountinfo(&fx, &[("data/alpha/cache", "rw")]);
    assert!(
        Command::new("mkfifo")
            .arg(fx.path("data/alpha/pipe"))
            .status()
            .unwrap()
            .success()
    );
    fx.create()
        .arg("--live")
        .env("HOLO_TEST_MOUNTINFO", &mounts)
        // The root of an ext2/3/4 filesystem has inode 2, as a btrfs
        // placeholder does.
        .env("HOLO_TEST_PLACEHOLDER", fx.path("data/alpha/cache"))
        .assert()
        .success()
        .stderr(predicate::str::contains("skip mount point"))
        .stderr(predicate::str::contains("skip special file"))
        .stderr(predicate::str::contains("! ! ").not());
    let archive = members(&fx.run().join("apps/alpha.tar.zst"));
    assert!(archive.contains(&PathBuf::from("cache")));
    assert!(!archive.contains(&PathBuf::from("cache/other-filesystem")));
    assert!(
        fs::read_to_string(fx.run().join("manifest.toml"))
            .unwrap()
            .contains("warnings = 2")
    );
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .arg("alpha")
        .env("HOLO_TEST_MOUNTINFO", mounts)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("contains a mount point"));
    assert_eq!(fx.log(), "ps -q --filter label=holo.helper=1\n");
    assert!(fx.path("data/alpha/cache/other-filesystem").is_file());
}

#[test]
fn full_disk_keeps_a_partial_run_and_restarts_containers() {
    let fx = stop_fixture();
    fx.app("beta");
    fx.create()
        .env("HOLO_TEST_ARCHIVE_ENOSPC", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("the backup disk is full"));
    check_stop_order(&fx.log());
    assert!(!fx.path("config/backup-stopped").exists());
    let path = fx.run();
    assert_eq!(path.extension().unwrap(), "partial");
    assert!(!path.join("manifest.toml").exists());
    assert!(!path.join("apps/beta.tar.zst").exists());
}

#[test]
fn parallel_full_disk_does_not_record_aborted_siblings_as_app_failures() {
    let fx = Fixture::new();
    for app in ["alpha", "beta", "gamma"] {
        fx.app(app);
    }
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("HOLO_TEST_PARALLEL_ARCHIVES", "1")
        .env("HOLO_TEST_ARCHIVE_ENOSPC", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("the backup disk is full"))
        .stderr(predicate::str::contains("app alpha failed").not())
        .stderr(predicate::str::contains("app beta failed").not())
        .stderr(predicate::str::contains("app gamma failed").not());
    let path = fx.run();
    assert_eq!(path.extension().unwrap(), "partial");
    assert!(!path.join("manifest.toml").exists());
}

#[test]
fn verify_rejects_invalid_pax_metadata_even_with_a_valid_digest() {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    let fx = backed_up();
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_pax_extensions([("mtime", b"1.incorrect".as_slice())])
        .unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(0);
    header.set_mode(0o600);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    tar.append_data(&mut header, "file", std::io::empty())
        .unwrap();
    let bytes = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
    let mut hash = String::new();
    for byte in Sha256::digest(&bytes) {
        write!(hash, "{byte:02x}").unwrap();
    }
    let run = fx.run();
    fs::write(run.join("apps/alpha.tar.zst"), &bytes).unwrap();
    let path = run.join("manifest.toml");
    let original = fs::read_to_string(&path).unwrap();
    let (config, app) = original.split_once("name = \"alpha\"").unwrap();
    let (digest, size) = (
        format!("sha256 = \"{hash}\""),
        format!("size = {}", bytes.len()),
    );
    let mut manifest = format!("{config}name = \"alpha\"");
    for line in app.lines() {
        manifest.push_str(if line.starts_with("sha256 = ") {
            &digest
        } else if line.starts_with("size = ") {
            &size
        } else {
            line
        });
        manifest.push('\n');
    }
    fs::write(path, manifest).unwrap();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alpha.tar.zst"))
        .stderr(predicate::str::contains("invalid PAX time precision"));
}

#[test]
fn a_stale_snapshot_requires_the_btrfs_tool_even_for_live_backup() {
    let fx = stop_fixture();
    fx.write("data/.holo-snapshot-20260301T000000Z/old", "");
    let tools = TempDir::new().unwrap();
    common::write_executable(&tools.path().join("docker"), DOCKER);
    fx.create()
        .arg("--live")
        .env("PATH", tools.path())
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            ".holo-snapshot-20260301T000000Z requires btrfs on PATH",
        ));
    assert!(!fx.path("backups").exists());
    // A dry run reports the problem instead of failing on it.
    fx.create()
        .args(["--live", "--dry-run"])
        .env("PATH", tools.path())
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            ".holo-snapshot-20260301T000000Z requires btrfs on PATH to be removed",
        ));
    assert!(
        fx.path("data/.holo-snapshot-20260301T000000Z/old")
            .is_file()
    );
}

#[test]
fn only_snapshots_named_by_holo_are_swept() {
    let fx = stop_fixture();
    fx.write("data/.holo-snapshot-mine/keep", "");
    fx.create()
        .arg("--live")
        .env("HOLO_TEST_SNAPSHOT", "1")
        .assert()
        .success();
    assert!(fx.path("data/.holo-snapshot-mine/keep").is_file());
    let btrfs = fs::read_to_string(fx.path("btrfs.log")).unwrap_or_default();
    assert!(!btrfs.contains("holo-snapshot-mine"), "{btrfs}");
}

#[test]
fn failed_extract_cleanup_keeps_the_archive_error_as_cause() {
    let fx = Fixture::new();
    let stage = fx.path("staging");
    let mounts = mountinfo(&fx, &[("staging/nested", "rw")]);
    let bad = fx.path("broken.zst");
    fs::write(&bad, "invalid zstd frame").unwrap();
    fx.holo()
        .args(["__helper", "extract"])
        .arg(&stage)
        .args(["0", "0", "0", "0"])
        .env("HOLO_TEST_MOUNTINFO", mounts)
        .stdin(fs::File::open(bad).unwrap())
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "could not clean up the failed extraction",
        ))
        .stderr(predicate::str::contains("Unknown frame descriptor"));
    assert!(stage.is_dir());
}

#[test]
fn backup_of_one_address_archives_only_that_app() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    let created = fx.create().arg("media/alpha").assert().success();
    let run = fx.run();
    assert!(run.join("holo.tar.zst").is_file());
    let config_bytes = fs::metadata(run.join("holo.tar.zst")).unwrap().len();
    let config_done = format!(
        "✓ archived the config and stacks ({})",
        holo_log::size(config_bytes)
    );
    let stderr = String::from_utf8_lossy(&created.get_output().stderr);
    let config_start = stderr.find("→ archiving the config and stacks").unwrap();
    let config_finished = stderr.find(&config_done).unwrap();
    let app_start = stderr.find("→ archiving alpha").unwrap();
    assert!(config_start < config_finished && config_finished < app_start);
    let bytes = fs::metadata(run.join("apps/alpha.tar.zst")).unwrap().len();
    created.stderr(predicate::str::contains(format!(
        "✓ archived alpha ({})",
        holo_backup::overview::size(bytes)
    )));
    assert!(!run.join("apps/beta.tar.zst").exists());
}

#[test]
fn a_service_without_data_is_reported_and_has_no_archive() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.seed_run(FIRST_RUN);
    fs::remove_dir_all(fx.path("data/alpha")).unwrap();
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("alpha has no data folder"));
    assert!(!fx.run().join("apps/alpha.tar.zst").exists());
    assert!(fx.run().join("apps/beta.tar.zst").is_file());
}

#[test]
fn missing_data_dir_or_empty_mount_point_preserves_the_earlier_run() {
    for empty_mount_point in [false, true] {
        let fx = Fixture::new();
        fx.app("alpha");
        let earlier = fx.seed_run(FIRST_RUN);
        let data = fx.path("data");
        fs::rename(&data, fx.path("offline")).unwrap();
        if empty_mount_point {
            fs::create_dir(&data).unwrap();
        }
        let message = format!(
            "no app has a data folder in data_dir {}, but run {FIRST_RUN} holds app data; if data_dir is on another filesystem, mount it; if the data is gone for good, create the app folders again (holo docker up does it for enabled services)",
            data.display()
        );

        fx.remote_create()
            .arg("--dry-run")
            .assert()
            .success()
            .stderr(predicate::str::contains(format!(
                "the run would fail: {message}"
            )))
            .stderr(predicate::str::contains("stop container").not())
            .stderr(predicate::str::contains("would upload").not())
            .stderr(predicate::str::contains("would remove run").not());

        fx.create()
            .assert()
            .code(1)
            .stderr(predicate::str::contains(message));
        assert_eq!(fx.run(), earlier);
        assert!(earlier.join("apps/alpha.tar.zst").is_file());
    }
}

#[test]
fn dry_run_that_would_fail_still_reports_a_failed_app() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.seed_run(FIRST_RUN);
    fs::rename(fx.path("data/alpha"), fx.path("outside")).unwrap();
    std::os::unix::fs::symlink(fx.path("outside"), fx.path("data/alpha")).unwrap();
    fs::remove_dir_all(fx.path("data/beta")).unwrap();

    fx.create()
        .arg("--dry-run")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a link; holo backs up only real folders",
        ))
        .stderr(predicate::str::contains(
            "the run would fail: no app has a data folder",
        ));
}

#[test]
fn missing_config_preserves_the_earlier_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    let docker_log = fx.path("docker.log");
    fs::remove_file(&docker_log).unwrap();
    let config_dir = fx.path("config");
    let config = config_dir.join("config.toml");
    fs::rename(&config_dir, fx.path("offline-config")).unwrap();
    let message = format!(
        "the config file {} is missing, but run {FIRST_RUN} recorded registered stacks; if its folder is on another filesystem, mount it; to put it back, run holo restore {FIRST_RUN} --config; if you removed it on purpose, run holo config set or holo stack add first, which writes a new one",
        config.display()
    );

    fx.remote_create()
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .env("HOLO_DATA_DIR", fx.path("data"))
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .arg("--dry-run")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "the run would fail: {message}"
        )))
        .stderr(predicate::str::contains("stop container").not())
        .stderr(predicate::str::contains("would upload").not())
        .stderr(predicate::str::contains("would remove run").not());
    assert!(!config_dir.exists());

    fx.create()
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .env("HOLO_DATA_DIR", fx.path("data"))
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(message));
    assert!(!config_dir.exists());
    assert!(!docker_log.exists());
    assert_eq!(fx.run(), earlier);
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn missing_config_recovers_stopped_containers_before_refusing_the_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    let config = fx.path("config/config.toml");
    fs::remove_file(&config).unwrap();
    fx.write("docker.log", "");
    fx.write("config/backup-stopped", "app = 'alpha'\nids = ['aa']\n");
    fx.write("existing", "aa\n");

    fx.create()
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "the config file {} is missing, but run {FIRST_RUN} recorded registered stacks",
            config.display()
        )));
    let log = fx.log();
    assert!(log.lines().any(|line| line == "start aa"));
    assert!(!log.contains("holo.helper=1"));
    assert!(!fx.path("config/backup-stopped").exists());
    assert_eq!(fx.run(), earlier);
}

#[test]
fn missing_config_recovers_stopped_containers_before_reading_backup_dir() {
    let fx = Fixture::new();
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    fx.write("docker.log", "");
    fx.write("config/backup-stopped", "app = 'alpha'\nids = ['aa']\n");
    fx.write("existing", "aa\n");
    fx.write("backup-file", "");
    let backup_dir = fx.path("backup-file");

    fx.create()
        .env("HOLO_BACKUP_DIR", &backup_dir)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "read {}: Not a directory",
            backup_dir.display()
        )));

    assert!(fx.log().lines().any(|line| line == "start aa"));
    assert!(!fx.path("config/backup-stopped").exists());
    assert!(backup_dir.is_file());
    assert!(!fx.path("backups").exists());
}

#[test]
fn missing_config_with_unreadable_backup_dir_leaves_stopped_containers_in_dry_run() {
    let fx = Fixture::new();
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    let journal = "app = 'alpha'\nids = ['aa']\n";
    fx.write("config/backup-stopped", journal);
    fx.write("existing", "aa\n");
    fx.write("backup-file", "");
    let backup_dir = fx.path("backup-file");

    fx.create()
        .env("HOLO_BACKUP_DIR", &backup_dir)
        .arg("--dry-run")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "read {}: Not a directory",
            backup_dir.display()
        )));

    assert_eq!(
        fs::read_to_string(fx.path("config/backup-stopped")).unwrap(),
        journal
    );
    assert!(!fx.path("config/backup.lock").exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn existing_config_allows_backup_after_unregistering_the_last_stack() {
    let fx = Fixture::new();
    fx.app("alpha");
    let earlier = fx.seed_run(FIRST_RUN);
    fx.holo().args(["stack", "rm", "media"]).assert().success();

    fx.create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "1")
        .assert()
        .success();

    let run = fx.run();
    assert_ne!(run, earlier);
    assert!(members(&run.join("holo.tar.zst")).contains(&PathBuf::from("config/config.toml")));
    assert!(!run.join("apps/alpha.tar.zst").exists());
}

#[test]
fn a_config_only_backup_succeeds_without_an_earlier_app_archive() {
    let fx = Fixture::new();
    fx.write("stack/alpha/compose.yml", "services: {}\n");
    for has_earlier in [false, true] {
        if has_earlier {
            fx.move_latest_run(FIRST_RUN);
        }
        fx.create()
            .assert()
            .success()
            .stderr(predicate::str::contains("alpha has no data folder"));
        let run = fx.run();
        assert!(run.join("holo.tar.zst").is_file());
        assert!(!run.join("apps/alpha.tar.zst").exists());
    }
}

#[test]
fn a_run_from_another_host_does_not_require_local_app_data() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().env("HOLO_HOSTNAME", "old").assert().success();
    let earlier = fx.move_latest_run(FIRST_RUN);
    fs::remove_dir_all(fx.path("data")).unwrap();

    fx.create()
        .env("HOLO_HOSTNAME", "current")
        .assert()
        .success()
        .stderr(predicate::str::contains("no earlier run to estimate"));
    assert!(earlier.join("apps/alpha.tar.zst").is_file());
}

#[test]
fn one_app_restore_leaves_the_other_app_and_config_alone() {
    use std::os::unix::fs::MetadataExt as _;
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    let original = fs::metadata(fx.path("data/alpha/data")).unwrap();
    fx.create().assert().success();
    let config = fx.path("config/config.toml");
    let changed = format!(
        "hostname = 'example-change'\n{}",
        fs::read_to_string(&config).unwrap()
    );
    fs::write(&config, &changed).unwrap();
    fx.write("config/env.toml", "TOKEN = 'example-changed'\n");
    fx.write("data/alpha/data", "lost");
    fx.write("data/beta/data", "keep");
    restore(&fx)
        .arg("alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("remap UID").not());
    let restored = fs::metadata(fx.path("data/alpha/data")).unwrap();
    assert_eq!(
        (restored.uid(), restored.gid()),
        (original.uid(), original.gid())
    );
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
    assert_eq!(
        fs::read_to_string(fx.path("data/beta/data")).unwrap(),
        "keep"
    );
    assert_eq!(fs::read_to_string(config).unwrap(), changed);
    assert_eq!(
        fs::read_to_string(fx.path("config/env.toml")).unwrap(),
        "TOKEN = 'example-changed'\n"
    );
}

#[test]
fn whole_restore_after_data_loss_keeps_matching_host_files() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.create().assert().success();
    fs::remove_dir_all(fx.path("data")).unwrap();
    let output = restore(&fx).assert().success();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);
    // No container ran, so holo restarted none.
    assert!(
        stderr.contains("run `holo docker up media` to start alpha, beta"),
        "{stderr}"
    );
    for path in ["config/config.toml", "config/env.toml", "stack"] {
        assert!(
            stderr.contains(&format!("skip identical {}", fx.path(path).display())),
            "{stderr}"
        );
    }
    for app in ["alpha", "beta"] {
        assert_eq!(
            fs::read_to_string(fx.path(&format!("data/{app}/data"))).unwrap(),
            "app data\n"
        );
    }
    assert!(
        !fx.log()
            .lines()
            .any(|line| line.starts_with("compose ")
                && line.split_whitespace().any(|arg| arg == "up"))
    );
}

#[test]
fn whole_restore_keeps_a_compose_link_to_a_file_outside_the_stack() {
    // On the same host the link's target stays; on a new host it is gone.
    // `app` and `core` were the folders of the old layout.
    for service in ["beta", "app", "core"] {
        for lost_host in [false, true] {
            let fx = Fixture::new();
            fx.app("alpha");
            fx.app(service);
            fx.write("shared/linked.yml", "services: {}\n");
            let link = fx.path(&format!("stack/{service}/compose.yml"));
            fs::remove_file(&link).unwrap();
            let target = Path::new("../../shared/linked.yml");
            std::os::unix::fs::symlink(target, &link).unwrap();
            fx.create().assert().success();
            fs::remove_dir_all(fx.path("stack")).unwrap();
            fs::remove_dir_all(fx.path("data")).unwrap();
            if lost_host {
                fs::remove_dir_all(fx.path("shared")).unwrap();
            }

            fx.holo()
                .args(["restore", "latest", "--dry-run"])
                .assert()
                .success()
                .stderr(predicate::str::contains(service));
            restore(&fx).assert().success();

            assert_eq!(fs::read_link(&link).unwrap(), target);
            for app in ["alpha", service] {
                assert_eq!(
                    fs::read_to_string(fx.path(&format!("data/{app}/data"))).unwrap(),
                    "app data\n",
                    "{app}, lost host: {lost_host}"
                );
            }
        }
    }
}

#[test]
fn restore_refuses_partial_and_newer_runs_before_extracting() {
    let fx = backed_up();
    let run = fx.run();
    let partial = run.with_extension("partial");
    fs::rename(&run, &partial).unwrap();
    fx.holo()
        .arg("restore")
        .arg(&partial)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("is incomplete"));
    fs::rename(&partial, &run).unwrap();
    fs::write(run.join("manifest.toml"), "format = 2\n").unwrap();
    restore(&fx)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a newer holo wrote this run"));
    assert!(!fx.log().contains("__helper"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn hangup_with_closed_stderr_still_deletes_the_snapshot() {
    let fx = stop_fixture();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut child = fx
        .create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_HANG", "1")
        .stderr(writer)
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    assert_eq!(stale_snapshots(&fx), 1);
    assert!(
        Command::new("kill")
            .args(["-HUP", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!(stale_snapshots(&fx), 0);
}

#[cfg(debug_assertions)]
mod notifications {
    use std::collections::BTreeMap;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process};

    use super::*;

    const APP: &str = "fake-application-secret+marker";
    const USER: &str = "fake-user-secret&marker";
    const OK: &str = r#"{"status":1}"#;

    struct Request {
        headers: String,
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
                headers.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let form = String::from_utf8(body)
                .unwrap()
                .split('&')
                .filter_map(|field| field.split_once('='))
                .map(|(key, setting)| (key.to_owned(), decode(setting)))
                .collect();
            Some(Self { headers, form })
        }

        fn assert_message(&self, title: &str, priority: &str) -> &str {
            assert!(
                self.headers
                    .starts_with("POST /1/messages.json HTTP/1.1\r\n")
            );
            assert!(
                self.headers
                    .to_ascii_lowercase()
                    .contains("content-type: application/x-www-form-urlencoded\r\n")
            );
            for secret in [APP, USER] {
                assert!(!self.headers.contains(secret));
            }
            let field = |name: &str| self.form[name].as_str();
            assert_eq!(
                ["token", "user", "priority", "title", "html"].map(field),
                [APP, USER, priority, title, "1"]
            );
            &self.form["message"]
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
        fn start(reply: impl Fn(&Request) -> String + Send + 'static) -> Self {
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
                    let response = reply(&request);
                    pending.lock().unwrap().push(request);
                    let _ = stream.write_all(response.as_bytes());
                }
            });
            Self {
                addr,
                requests,
                worker: Some(worker),
            }
        }

        fn accepting() -> Self {
            Self::start(|_| response(200, "", OK))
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

    fn response(status: u16, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
    }

    fn credentials(fx: &Fixture) {
        fx.write(
            "config/env.toml",
            &format!("PUSHOVER_APP_TOKEN = \"{APP}\"\nPUSHOVER_USER_KEY = \"{USER}\"\n"),
        );
    }

    fn notify<'a>(command: &'a mut Command, origin: &str) -> &'a mut Command {
        command
            .env("HOLO_BACKUP_NOTIFY", "pushover")
            .env("HOLO_HOSTNAME", "server1")
            .env("HOLO_PUSHOVER_API", origin)
    }

    fn scheduled<'a>(command: &'a mut Command, server: &Server) -> &'a mut Command {
        notify(command, &server.origin()).arg("--scheduled")
    }

    fn no_secrets(output: &std::process::Output) {
        for secret in ["fake-application-secret", "fake-user-secret"] {
            assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
            assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
        }
    }

    fn backup_result(requests: &[Request], action: &str, priority: &str) -> String {
        let start = requests[0].assert_message("Backup started on server1", "0");
        let (run, apps) = start.split_once('\n').unwrap();
        assert!(
            run.starts_with("<b>Run</b> ") && run.ends_with(" UTC"),
            "{run}"
        );
        assert_eq!(apps, "<b>Apps</b> 1: alpha");
        let end = requests[1].assert_message(&format!("Backup {action} on server1"), priority);
        if action != "skipped" {
            assert!(end.contains(&format!("{run}, took ")), "{end}");
        }
        end.to_owned()
    }

    #[test]
    fn scheduled_backup_sends_start_and_finish_with_credentials_from_env_toml() {
        let fx = stop_fixture();
        credentials(&fx);
        let server = Server::accepting();
        let output = scheduled(fx.create().arg("-vv"), &server)
            .env("HOLO_TEST_FREE_SPACE", (12_u64 << 30).to_string())
            .output()
            .unwrap();
        assert!(output.status.success());
        no_secrets(&output);
        let end = backup_result(&server.received(2), "finished", "0");
        let archive = fs::metadata(fx.run().join("apps/alpha.tar.zst"))
            .unwrap()
            .len();
        let config = fs::metadata(fx.run().join("holo.tar.zst")).unwrap().len();
        assert!(
            end.contains(&format!(
                "<b>Apps</b> 1, {}\n• alpha {}",
                holo_log::size(archive + config),
                holo_log::size(archive)
            )),
            "{end}"
        );
        assert!(end.contains("\n<b>Remote</b> not set\n<b>Free in backup_dir</b> 12.0 GiB"));
    }

    #[test]
    fn scheduled_backup_reports_a_failed_app_once_without_raw_errors() {
        let fx = stop_fixture();
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.create(), &server)
            .env("FAKE_FAILED_APP", "alpha")
            .assert()
            .code(1);
        let end = backup_result(&server.received(2), "failed", "1");
        assert!(end.contains("\n<b>Failed</b> alpha (archive)"), "{end}");
        assert!(!end.contains("test archive failure"), "{end}");
    }

    #[test]
    fn scheduled_backup_names_the_app_whose_containers_could_not_start_again() {
        for (stop_fail, start_fail) in [("", "aa"), ("aa", "bb")] {
            let fx = stop_fixture();
            credentials(&fx);
            let server = Server::accepting();
            scheduled(&mut fx.create(), &server)
                .env("FAKE_STOP_FAIL", stop_fail)
                .env("FAKE_START_FAIL", start_fail)
                .assert()
                .code(1);
            let end = backup_result(&server.received(2), "failed", "1");
            let named = end.contains("\n<b>Failed</b> alpha (restart)")
                && !end.contains("• alpha")
                && !end.contains("test start failure");
            assert!(named, "{end}");
            let journal = fs::read_to_string(fx.path("config/backup-stopped")).unwrap();
            assert!(journal.contains(&format!("\"{start_fail}\"")), "{journal}");
        }
    }

    #[test]
    fn scheduled_backup_sends_one_skip_with_the_space_margin() {
        let fx = stop_fixture();
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.create(), &server)
            .env("HOLO_BACKUP_MIN_FREE", "100G")
            .env("HOLO_TEST_FREE_SPACE", (60_u64 << 30).to_string())
            .assert()
            .code(1)
            .stderr(predicate::str::contains("! skipped the backup"));
        let end = backup_result(&server.received(2), "skipped", "1");
        assert!(
            end.contains("60.0 GiB free, less than backup_min_free 100.0 GiB"),
            "{end}"
        );
        assert!(!fx.path("backups").exists());
    }

    #[test]
    fn a_run_that_cannot_fit_sends_one_failure_after_start() {
        let fx = stop_fixture();
        fx.create()
            .env("HOLO_HOSTNAME", "server1")
            .assert()
            .success();
        let previous = fx.move_latest_run(FIRST_RUN);
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.create(), &server)
            .env("HOLO_TEST_FREE_SPACE", "0")
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "Free space or set backup_dir to a larger disk",
            ));
        let end = backup_result(&server.received(2), "failed", "1");
        assert!(end.ends_with("\n<b>Free in backup_dir</b> 0 B"), "{end}");
        assert_eq!(fx.run(), previous);
    }

    #[test]
    fn a_failure_before_start_sends_only_one_message() {
        for held in [true, false] {
            let fx = stop_fixture();
            credentials(&fx);
            let lock = fs::File::create(fx.path("config/backup.lock")).unwrap();
            let server = Server::accepting();
            let mut command = fx.create();
            let reason = if held {
                lock.try_lock().unwrap();
                "another backup command holds the lock"
            } else {
                command.arg("unknown-service");
                "planning failed"
            };
            scheduled(&mut command, &server).assert().code(1);
            let requests = server.received(1);
            assert_eq!(
                requests[0].assert_message("Backup failed on server1", "1"),
                reason
            );
        }
    }

    #[test]
    fn scheduled_interrupt_notifies_after_container_cleanup() {
        let fx = stop_fixture();
        credentials(&fx);
        let journal = fx.path("config/backup-stopped");
        let server = Server::start(move |request| {
            if request.form["title"] == "Backup interrupted on server1" {
                assert!(!journal.exists(), "the containers have not been restarted");
            }
            response(200, "", OK)
        });
        let child = scheduled(&mut fx.create(), &server)
            .env("FAKE_HANG_OP", "archive")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_for(&fx.path("ready"));
        kill_process(Pid::from_child(&child), Signal::INT).unwrap();
        child.wait_with_output().unwrap().assert().code(130);
        check_stop_order(&fx.log());
        let end = backup_result(&server.received(2), "interrupted", "1");
        assert!(end.starts_with("the run was not saved\n"), "{end}");
    }

    #[test]
    fn scheduled_interrupt_during_upload_reports_the_saved_run_after_rclone_exits() {
        let fx = Fixture::with_rclone();
        credentials(&fx);
        let terminated = fx.path("rclone-terminated");
        let server = Server::start(move |request| {
            if request.form["title"] == "Backup interrupted on server1" {
                assert!(terminated.is_file(), "rclone has not stopped");
            }
            response(200, "", OK)
        });
        let child = scheduled(&mut fx.remote_create(), &server)
            .env("FAKE_RCLONE_BLOCK", "copy")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_for(&fx.path("rclone-ready"));
        kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
        child.wait_with_output().unwrap().assert().code(130);
        assert!(fx.run().join("manifest.toml").is_file());
        let end = backup_result(&server.received(2), "interrupted", "1");
        assert!(
            end.starts_with("the run was saved; the upload was interrupted\n"),
            "{end}"
        );
    }

    #[test]
    fn scheduled_backup_distinguishes_this_upload_from_older_uploads_and_retention() {
        for (failure, upload, older_pending) in [
            ("current", "upload failed", false),
            ("older", "uploaded", true),
            ("retention", "uploaded", false),
        ] {
            let fx = Fixture::with_rclone();
            credentials(&fx);
            let mut command = fx.remote_create();
            command.env("HOLO_HOSTNAME", "server1");
            if failure != "current" {
                fx.create()
                    .env("HOLO_HOSTNAME", "server1")
                    .assert()
                    .success();
                fx.move_latest_run(FIRST_RUN);
            }
            match failure {
                "current" => {
                    command.env("FAKE_RCLONE_FAIL_COPY", "all");
                }
                "older" => {
                    command.env("FAKE_RCLONE_FAIL_COPY", FIRST_RUN);
                }
                _ => {
                    command
                        .env("HOLO_BACKUP_KEEP_REMOTE", "1")
                        .env("FAKE_RCLONE_PURGE_FAILURE", "1");
                    fx.move_to_remote(FIRST_RUN, "server1");
                }
            }
            let server = Server::accepting();
            scheduled(&mut command, &server).assert().code(1);
            let end = backup_result(&server.received(2), "failed", "1");
            assert!(
                end.contains(&format!("\n<b>Remote</b> {upload}")),
                "{failure}: {end}"
            );
            assert_eq!(
                end.contains("1 older run is not on the remote yet"),
                older_pending,
                "{end}"
            );
            assert!(!end.contains("<b>Cleanup</b>"), "{end}");
        }
    }

    #[test]
    fn scheduled_backup_counts_only_retention_deletions_that_succeed() {
        let fx = Fixture::with_rclone();
        for run in [FIRST_RUN, SECOND_RUN] {
            fx.create()
                .env("HOLO_HOSTNAME", "server1")
                .env("HOLO_BACKUP_KEEP_LOCAL", "1000")
                .assert()
                .success();
            fx.move_latest_run(run);
        }
        fx.move_to_remote(FIRST_RUN, "server1");
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.remote_create(), &server)
            .env("HOLO_BACKUP_KEEP_REMOTE", "2")
            .assert()
            .success();
        let end = backup_result(&server.received(2), "finished", "0");
        assert!(
            end.contains("\n<b>Cleanup</b> removed 1 local run and 1 remote run\n"),
            "{end}"
        );
        assert!(!fx.path(&format!("backups/{SECOND_RUN}")).exists());
        assert!(!fx.remote_host("server1").join(FIRST_RUN).exists());
    }

    #[test]
    fn a_loopback_test_origin_ignores_every_proxy_and_never_follows_redirects() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_origin = format!("http://{}", proxy.local_addr().unwrap());
        proxy.set_nonblocking(true).unwrap();
        let target = Server::accepting();
        let to = target.origin();
        let redirect = Server::start(move |_| {
            response(
                302,
                &format!("Location: {to}/1/messages.json?echo={APP}\r\n"),
                "",
            )
        });
        let fx = stop_fixture();
        credentials(&fx);
        let output = scheduled(fx.create().arg("-vv"), &redirect)
            .env("HTTP_PROXY", &proxy_origin)
            .env("HTTPS_PROXY", &proxy_origin)
            .env("ALL_PROXY", &proxy_origin)
            .output()
            .unwrap();
        no_secrets(&output);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            diagnostic
                .matches("could not send the Pushover notification: HTTP status 302")
                .count(),
            2,
            "{diagnostic}"
        );
        output.assert().success();
        redirect.received(2);
        target.received(0);
        assert_eq!(
            proxy.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn an_unreachable_server_warns_twice_without_failing_the_backup() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let fx = stop_fixture();
        credentials(&fx);
        let output = notify(&mut fx.create(), &origin)
            .arg("--scheduled")
            .output()
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            diagnostic
                .matches("could not send the Pushover notification:")
                .count(),
            2,
            "{diagnostic}"
        );
        output.assert().success();
        assert!(fx.run().join("manifest.toml").is_file());
    }

    #[test]
    fn a_missing_stored_credential_warns_once_and_a_manual_run_sends_nothing() {
        let server = Server::accepting();
        let fx = stop_fixture();
        fx.write(
            "config/env.toml",
            &format!("PUSHOVER_APP_TOKEN = \"{APP}\"\n"),
        );
        scheduled(&mut fx.create(), &server)
            .env("PUSHOVER_USER_KEY", USER)
            .assert()
            .success()
            .stderr(predicate::str::contains("set them with holo env set").count(1));
        server.received(0);
        let fx = stop_fixture();
        credentials(&fx);
        notify(&mut fx.create(), &server.origin())
            .assert()
            .success()
            .stderr(predicate::str::contains("Pushover").not());
        server.received(0);
    }

    #[test]
    fn scheduling_sends_a_test_after_installing_and_an_api_rejection_only_warns() {
        for (action, status, payload, reason) in [
            ("daily", 200, OK, None),
            (
                "weekly",
                200,
                r#"{"status":0}"#,
                Some("Pushover did not accept the message"),
            ),
            ("daily", 403, APP, Some("HTTP status 403")),
            (
                "daily",
                400,
                r#"{"errors":["application token is invalid"]}"#,
                Some("HTTP status 400: application token is invalid"),
            ),
        ] {
            let fx = Fixture::with_systemd();
            credentials(&fx);
            let installed = fx.path("timer-enabled");
            let server = Server::start(move |_| {
                assert!(installed.is_file());
                response(status, &format!("Server: {USER}\r\n"), payload)
            });
            let output = notify(fx.schedule(action).arg("-vv"), &server.origin())
                .output()
                .unwrap();
            no_secrets(&output);
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            let (expected, unexpected) = reason.map_or_else(
                || {
                    (
                        "sent a Pushover test notification".to_owned(),
                        "could not send",
                    )
                },
                |reason| {
                    (
                        format!("could not send the Pushover test notification: {reason}"),
                        "sent a Pushover test",
                    )
                },
            );
            assert!(diagnostic.contains(&expected), "{diagnostic}");
            assert!(!diagnostic.contains(unexpected), "{diagnostic}");
            output.assert().success();
            let messages = server.received(1);
            assert_eq!(
                messages[0].assert_message("holo notifications work on server1", "0"),
                "The backup schedule is installed."
            );
            let service = fs::read_to_string(&fx.schedule_files()[0]).unwrap();
            for secret in [APP, USER, "PUSHOVER_APP_TOKEN", "PUSHOVER_USER_KEY"] {
                assert!(!service.contains(secret));
            }
        }
    }

    #[test]
    fn notification_titles_and_start_bodies_end_in_an_ellipsis_and_end_bodies_fit() {
        let fx = stop_fixture();
        credentials(&fx);
        let host = "server.".repeat(50) + "example";
        for number in 0..16 {
            fx.app(&format!("app-{number}-{}", "é".repeat(60)));
        }
        let server = Server::accepting();
        scheduled(&mut fx.create(), &server)
            .arg("--live")
            .env("HOLO_HOSTNAME", &host)
            .assert()
            .success();
        let requests = server.received(2);
        for message in &requests {
            let title = &message.form["title"];
            assert_eq!(title.chars().count(), 250);
            assert!(title.ends_with('…'));
        }
        let start = &requests[0].form["message"];
        assert_eq!((start.chars().count(), start.ends_with('…')), (1024, true));
        let end = &requests[1].form["message"];
        let fitted = end.chars().count() <= 1024
            && end.contains(" more apps\n<b>Remote</b> not set")
            && !end.ends_with('…');
        assert!(fitted, "{end}");
    }

    #[test]
    fn scheduled_backup_with_zero_local_retention_reports_local_copy_removed_after_upload() {
        let fx = Fixture::with_rclone();
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.remote_create(), &server)
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .assert()
            .success();
        let end = backup_result(&server.received(2), "finished", "0");
        assert!(
            end.contains(
                "\n<b>Remote</b> uploaded\n<b>Cleanup</b> removed local copy after upload\n"
            ),
            "{end}"
        );

        let fx = Fixture::with_rclone();
        credentials(&fx);
        fx.create()
            .env("HOLO_HOSTNAME", "server1")
            .assert()
            .success();
        fx.move_latest_run(FIRST_RUN);
        let server = Server::accepting();
        scheduled(&mut fx.remote_create(), &server)
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .env("HOLO_BACKUP_KEEP_REMOTE", "1")
            .assert()
            .success();
        let end = backup_result(&server.received(2), "finished", "0");
        assert!(
            end.contains(
                "\n<b>Remote</b> uploaded\n<b>Cleanup</b> removed local copy and 1 older local run\n"
            ),
            "{end}"
        );

        let fx = Fixture::new();
        credentials(&fx);
        let server = Server::accepting();
        scheduled(&mut fx.create(), &server)
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .assert()
            .code(1);
        let requests = server.received(1);
        assert_eq!(
            requests[0].assert_message("Backup failed on server1", "1"),
            "planning failed"
        );
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
}

#[test]
fn backup_show_prints_manifest_details_and_refuses_partial_runs() {
    let fx = Fixture::new();
    fx.app("alpha");
    fs::write(
        fx.path("stack/alpha/backup.toml"),
        "exclude = [\"/cache/\"]\n",
    )
    .unwrap();
    fx.create().arg("--live").assert().success();
    let run = fx.run();
    let name = run.file_name().unwrap().to_str().unwrap().to_owned();

    // Default `latest`, explicit run name, and explicit path all work.
    for args in [
        vec!["backup", "show"],
        vec!["backup", "show", &name],
        vec!["backup", "show", run.to_str().unwrap()],
    ] {
        fx.holo().args(&args).assert().success().stdout(
            predicate::str::contains(&name)
                .and(predicate::str::contains("state"))
                .and(predicate::str::contains("complete"))
                .and(predicate::str::contains("config"))
                .and(predicate::str::contains("media/alpha"))
                .and(predicate::str::contains("media/alpha exclude: /cache/")),
        );
    }

    // Works without taking the backup lock.
    let lock = holo_config::BackupLock::take(&fx.path("config/config.toml")).unwrap();
    fx.holo().args(["backup", "show"]).assert().success();
    drop(lock);

    // Copied run under a non-timestamp folder still shows `manifest.time`, and
    // stored `holo env` values are masked in exclusion patterns.
    let secret = "s3cr3t-exclude-token";
    fx.holo()
        .args(["env", "set", "TEST_EXCLUDE_SECRET", secret])
        .assert()
        .success();
    let copied = fx.path("saved-run");
    fs::create_dir_all(&copied).unwrap();
    let manifest = fs::read_to_string(run.join("manifest.toml"))
        .unwrap()
        .replace("/cache/", &format!("/tokens/{secret}/cache"));
    fs::write(copied.join("manifest.toml"), manifest).unwrap();
    fx.holo()
        .args(["backup", "show", copied.to_str().unwrap()])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("saved-run")
                .and(predicate::str::contains(&name))
                .and(predicate::str::contains("/tokens/********/cache"))
                .and(predicate::str::contains(secret).not()),
        );

    // `.partial` run is refused as incomplete.
    let partial = format!("{FIRST_RUN}.partial");
    fs::create_dir_all(fx.path("backups").join(&partial)).unwrap();
    fx.holo()
        .args(["backup", "show", &partial])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is incomplete"));
}

#[test]
fn backup_rm_removes_local_finished_and_partial_runs_without_touching_remote() {
    let fx = Fixture::with_rclone();
    let first = fx.seed_run(FIRST_RUN);
    let remote_copy = fx.move_to_remote(FIRST_RUN, "host");
    let local_first = fx.seed_run(FIRST_RUN);
    assert_eq!(first, local_first);
    let partial_name = format!("{SECOND_RUN}.partial");
    let partial = fx.path("backups").join(&partial_name);
    fs::create_dir_all(&partial).unwrap();

    fx.remote()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "removed local run {FIRST_RUN}"
        )));
    assert!(!local_first.exists());
    assert!(remote_copy.join("manifest.toml").is_file());
    assert!(!fx.path("rclone.log").exists());

    fx.holo()
        .args(["backup", "rm", &partial_name])
        .assert()
        .success();
    assert!(!partial.exists());
}

#[test]
fn backup_rm_refuses_bad_names_links_locks_and_protected_folders() {
    let fx = Fixture::new();
    // Invalid names fail before taking the backup lock.
    let lock = holo_config::BackupLock::take(&fx.path("config/config.toml")).unwrap();
    for bad in ["latest", "../stack", "/tmp/20261201T030000Z"] {
        fx.holo()
            .args(["backup", "rm", bad])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "expected a run name in backup_dir",
            ));
    }
    drop(lock);
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no local backup run"));

    let outside = fx.path("outside-target");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), "ok").unwrap();
    let link = fx.path("backups").join(FIRST_RUN);
    fs::create_dir_all(fx.path("backups")).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a symbolic link"));
    assert!(link.is_symlink());
    assert!(outside.join("keep").is_file());
    fs::remove_file(&link).unwrap();

    fs::write(&link, "not a dir").unwrap();
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is not a directory"));
    assert!(link.is_file());
    fs::remove_file(&link).unwrap();

    let seeded = fx.seed_run(FIRST_RUN);
    let lock = holo_config::BackupLock::take(&fx.path("config/config.toml")).unwrap();
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .failure()
        .stderr(predicate::str::contains("holds the backup lock"));
    assert!(seeded.is_dir());
    drop(lock);

    let nested_stack = seeded.join("nested");
    fs::create_dir_all(nested_stack.join("svc")).unwrap();
    fs::write(nested_stack.join("svc/compose.yml"), "services: {}\n").unwrap();
    fx.holo()
        .args(["stack", "add", nested_stack.to_str().unwrap()])
        .assert()
        .success();
    fx.holo()
        .args(["backup", "rm", FIRST_RUN])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is inside the run folder"));
    assert!(seeded.is_dir());
}

#[test]
fn backup_ls_outputs_valid_json_for_local_remote_and_all() {
    let fx = Fixture::with_rclone();
    fx.app("alpha");
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.create().arg("--live").assert().success();
    let name = fx.run().file_name().unwrap().to_str().unwrap().to_owned();

    let local = fx.holo().args(["backup", "ls", "--json"]).output().unwrap();
    assert!(local.status.success());
    let local_json: serde_json::Value = serde_json::from_slice(&local.stdout).unwrap();
    assert_eq!(
        (
            &local_json["runs"][0]["name"],
            &local_json["runs"][0]["place"],
            &local_json["runs"][0]["modes"]
        ),
        (
            &serde_json::json!(name),
            &serde_json::json!("local"),
            &serde_json::json!(["live"])
        )
    );

    let remote = fx
        .remote()
        .args(["backup", "ls", "--remote", "--json"])
        .output()
        .unwrap();
    assert!(remote.status.success());
    let remote_json: serde_json::Value = serde_json::from_slice(&remote.stdout).unwrap();
    assert_eq!(
        (
            &remote_json["runs"][0]["name"],
            &remote_json["runs"][0]["place"]
        ),
        (&serde_json::json!(FIRST_RUN), &serde_json::json!("remote"))
    );

    let all = fx
        .remote()
        .args(["backup", "ls", "--all", "--json"])
        .output()
        .unwrap();
    assert!(all.status.success());
    let all_json: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all_json["runs"].as_array().unwrap().len(), 2);
}

#[test]
fn backup_show_outputs_valid_json_and_masks_stored_env_values() {
    let fx = Fixture::new();
    fx.app("alpha");
    let secret = "s3cr3t-json-exclude-token";
    fx.holo()
        .args(["env", "set", "JSON_EXCLUDE_SECRET", secret])
        .assert()
        .success();
    fs::write(
        fx.path("stack/alpha/backup.toml"),
        format!("exclude = [\"/tokens/{secret}/cache\"]\n"),
    )
    .unwrap();
    fx.create().arg("--live").assert().success();
    let name = fx.run().file_name().unwrap().to_str().unwrap().to_owned();

    let show = fx
        .holo()
        .args(["backup", "show", "--json"])
        .output()
        .unwrap();
    assert!(show.status.success());
    let stdout = String::from_utf8(show.stdout).unwrap();
    assert!(!stdout.contains(secret), "{stdout}");
    let show_json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        (&show_json["run"], &show_json["time"], &show_json["state"]),
        (
            &serde_json::json!(name),
            &serde_json::json!(name),
            &serde_json::json!("complete")
        )
    );
    let alpha = show_json["archives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|archive| archive["target"] == "media/alpha")
        .unwrap();
    assert_eq!(alpha["rules"][0]["pattern"], "/tokens/********/cache");
}

#[test]
fn backup_docker_subprocesses_never_receive_env_toml_secrets() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.holo()
        .args(["env", "set", "BACKUP_SECRET", "s3cr3t-backup-val"])
        .assert()
        .success();
    fx.write("running", "aa\n");
    fx.write(
        "inspected",
        &container_line(&fx, "aa", "alpha", "data/alpha", "bridge", "null", false),
    );

    fx.create().assert().success();

    let compose_env = fs::read_to_string(fx.path("docker-compose.env")).unwrap();
    assert!(
        compose_env.contains("BACKUP_SECRET=s3cr3t-backup-val\n"),
        "{compose_env}"
    );

    let plain_env = fs::read_to_string(fx.path("docker-plain.env")).unwrap();
    for expected in [
        "=== ps ",
        "=== inspect ",
        "=== stop ",
        "=== start ",
        "=== run ",
    ] {
        assert!(
            plain_env.contains(expected),
            "missing {expected} in:\n{plain_env}"
        );
    }
    assert!(plain_env.contains("HOLO_DATA_DIR="), "{plain_env}");
    assert!(!plain_env.contains("BACKUP_SECRET="), "{plain_env}");
}

#[test]
fn partial_backup_rm_unlinks_manifest_first_so_ls_drops_the_damaged_run() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().arg("--live").assert().success();
    let run = fx.run();
    let name = run.file_name().unwrap().to_str().unwrap().to_owned();
    let apps_dir = run.join("apps");
    let manifest = run.join("manifest.toml");

    fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let probe = apps_dir.join("probe");
    if fs::write(&probe, "").is_ok() {
        // Root bypasses 0500 directory permissions; restore and return.
        let _ = fs::remove_file(&probe);
        fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }

    fx.holo().args(["backup", "rm", &name]).assert().failure();
    assert!(!manifest.exists(), "manifest.toml must be removed first");

    let ls = fx.holo().args(["backup", "ls"]).output().unwrap();
    assert!(ls.status.success());
    let stdout = String::from_utf8(ls.stdout).unwrap();
    assert!(!stdout.contains(&name), "{stdout}");

    fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn inherited_sighup_ignore_is_preserved_during_backup() {
    let fx = stop_fixture();
    let create = fx.create();
    let mut cmd = Command::new("sh");
    cmd.args(["-c", r#"trap '' HUP; exec "$@""#, "sh"])
        .arg(create.get_program())
        .args(create.get_args())
        .env_clear()
        .envs(create.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("FAKE_HUP_ON_STOP", "aa");
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fx.run().extension().is_none());
}

#[test]
fn second_signal_escalates_stuck_cleanup_and_keeps_journal_with_hint() {
    let fx = stop_fixture();
    let child = fx
        .create()
        .env("FAKE_HANG", "1")
        .env("FAKE_START_HANG", "aa")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    wait_for(&fx.path("ready"));
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    wait_for(&fx.path("start-hanging"));
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("backup-stopped"), "{stderr}");
    assert!(stderr.contains("holo backup create"), "{stderr}");
    assert!(stderr.contains("holo restore"), "{stderr}");
    assert!(fx.path("config/backup-stopped").exists());
}

#[test]
fn a_signal_during_the_archive_check_reaches_rclone_once() {
    let fx = Fixture::with_rclone();
    let local = fx.seed_run(FIRST_RUN);
    let child = fx
        .remote()
        .args(["backup", "upload"])
        .env("FAKE_RCLONE_SLOW_EXIT", "copy")
        // The check is still running when the signal arrives.
        .env("HOLO_TEST_CHECK_AFTER", fx.path("never"))
        .spawn()
        .unwrap();
    wait_for(&fx.path("rclone-ready"));
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(130));
    assert_eq!(
        fs::read_to_string(fx.path("rclone-signals")).unwrap(),
        "INT\n"
    );
    let log = fx.rclone_log();
    assert!(!log.contains("copyto ") && !log.contains("purge "), "{log}");
    assert!(local.join("manifest.toml").is_file());
}

#[test]
fn second_signal_force_kills_stuck_rclone_and_exits_130() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);

    let child = fx
        .remote()
        .args(["backup", "upload"])
        .env("FAKE_RCLONE_STUBBORN", "copy")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    wait_for(&fx.path("rclone-ready"));
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    wait_for(&fx.path("rclone-first-sig"));
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("stopped at once"), "{stderr}");

    let rclone_pid = fs::read_to_string(fx.path("rclone.pid")).unwrap();
    let rclone_pid = rclone_pid.trim();
    for _ in 0..50 {
        if !Command::new("kill")
            .args(["-0", rclone_pid])
            .status()
            .unwrap()
            .success()
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("rclone process {rclone_pid} survived second SIGINT");
}

#[test]
fn repeated_sighup_restarts_containers_instead_of_escalating() {
    let fx = stop_fixture();
    let output = fx
        .create()
        .env("FAKE_HUP_ON_STOP", "bb")
        .env("FAKE_HUP_ON_START", "bb")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(130));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("stopped at once"), "{stderr}");
    let log = fx.log();
    assert!(log.contains("stop bb\nstart bb\n"), "{log}");
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn backup_schedule_ignores_relative_xdg_config_home() {
    let fx = Fixture::with_systemd();
    let home = fx.path("alice");
    fs::create_dir_all(&home).unwrap();
    fx.holo()
        .env("XDG_CONFIG_HOME", "config/here")
        .env("HOME", &home)
        .args(["backup", "schedule", "daily"])
        .assert()
        .success();
    assert!(
        home.join(".config/systemd/user/holo-backup.timer")
            .is_file()
    );
    assert!(
        !fx.path("config/here/systemd/user/holo-backup.timer")
            .exists()
    );
}

#[test]
fn rclone_strips_disruptive_logging_and_backup_dir_env_vars() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    let env_log = fx.path("rclone-env.log");
    fx.remote()
        .args(["backup", "ls", "--remote"])
        .env("FAKE_RCLONE_ENV_LOG", &env_log)
        .env("RCLONE_LOG_FILE", "/tmp/rclone.log")
        .env("RCLONE_SYSLOG", "true")
        .env("RCLONE_IGNORE_ERRORS", "true")
        .env("RCLONE_BACKUP_DIR", "copy:trash")
        .env("RCLONE_SUFFIX", ".bak")
        .env("RCLONE_NO_CHECK_DEST", "true")
        .env("RCLONE_CONFIG", "/srv/rclone.conf")
        .assert()
        .success();
    let seen = fs::read_to_string(&env_log).unwrap();
    for stripped in [
        "RCLONE_LOG_FILE=",
        "RCLONE_SYSLOG=",
        "RCLONE_IGNORE_ERRORS=",
        "RCLONE_BACKUP_DIR=",
        "RCLONE_SUFFIX=",
        "RCLONE_NO_CHECK_DEST=",
    ] {
        assert!(!seen.contains(stripped), "leaked {stripped} in:\n{seen}");
    }
    assert!(seen.contains("RCLONE_CONFIG=/srv/rclone.conf"), "{seen}");
}

#[test]
fn download_rejects_mismatched_manifest_host_after_copy() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    fx.move_to_remote(FIRST_RUN, "host");
    fx.remote()
        .args(["backup", "download", FIRST_RUN])
        .env("FAKE_RCLONE_DAMAGE", "host")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "downloaded manifest names another host (other)",
        ));
    assert!(!fx.path("backups").join(FIRST_RUN).exists());
    assert!(
        fx.path("backups")
            .join(format!("{FIRST_RUN}.partial"))
            .is_dir()
    );
}

#[test]
fn combined_listing_keeps_same_timestamp_finished_and_partial_runs_distinct() {
    let fx = Fixture::with_rclone();
    fx.seed_run(FIRST_RUN);
    let partial = fx.path("backups").join(format!("{FIRST_RUN}.partial"));
    fs::create_dir(&partial).unwrap();
    fs::write(partial.join("holo.tar.zst"), "partial").unwrap();
    fx.write(
        &format!("remote/servers/host/{FIRST_RUN}/manifest.toml"),
        "marker",
    );
    let output = fx
        .remote()
        .args(["backup", "ls", "--all"])
        .output()
        .unwrap();
    output.clone().assert().success();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = columns(&stdout);
    assert_eq!(lines.len(), 3, "{stdout}");
    assert!(
        lines[0].starts_with(&format!("{FIRST_RUN}.partial local incomplete")),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].starts_with(&format!("{FIRST_RUN} local+remote complete")),
        "{}",
        lines[1]
    );
    assert!(lines[2].starts_with("total 2 runs "), "{}", lines[2]);
}

#[test]
fn zero_local_retention_without_remote_refuses_create_and_dry_run() {
    let fx = stop_fixture();
    let old = fx.seed_run(FIRST_RUN);
    fs::remove_file(fx.path("docker.log")).unwrap();
    for extra in [&[][..], &["--dry-run"]] {
        fx.create()
            .args(extra)
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .assert()
            .code(1)
            .stderr(predicate::str::contains("backup_keep_local"))
            .stderr(predicate::str::contains("backup_remote"));
        assert_eq!(fx.run(), old);
        assert!(!fx.path("docker.log").exists());
    }
}

#[test]
fn zero_local_retention_removes_local_copy_and_older_partial_after_verified_upload() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    let partial = fx.path(&format!("backups/{FIRST_RUN}.partial"));
    fs::rename(&old, &partial).unwrap();
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains("✓ uploaded "))
        .stderr(predicate::str::contains(format!(
            "· removed run {FIRST_RUN}.partial"
        )))
        .stderr(predicate::str::contains("· removed run ").count(2));

    assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 0);
    let uploaded: Vec<_> = fs::read_dir(fx.remote_host("host"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(uploaded.len(), 1);
    assert!(uploaded[0].join("manifest.toml").is_file());
    assert!(uploaded[0].join("apps/alpha.tar.zst").is_file());

    let cache = fx.path("config/backup-last-run.toml");
    assert!(cache.is_file());
    assert_eq!(
        fs::metadata(&cache).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn zero_local_retention_keeps_run_on_upload_or_check_failure_until_upload_succeeds() {
    for (env_key, env_value) in [
        ("FAKE_RCLONE_FAIL_COPY", "all"),
        ("FAKE_RCLONE_DAMAGE", "hash"),
    ] {
        let fx = Fixture::with_rclone();
        fx.remote_create()
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .env(env_key, env_value)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "1 local run is not on the remote yet; local retention kept 1 of them. Run `holo backup upload` when the remote works",
            ));
        let local_run = fx.run();
        let run_name = local_run
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(local_run.join("manifest.toml").is_file());

        fx.remote()
            .args(["backup", "upload"])
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .assert()
            .success()
            .stderr(predicate::str::contains(format!("✓ uploaded {run_name}")))
            .stderr(predicate::str::contains(format!(
                "· removed run {run_name}"
            )));
        assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 0);
        assert!(
            fx.remote_host("host")
                .join(&run_name)
                .join("manifest.toml")
                .is_file()
        );
        assert!(fx.path("config/backup-last-run.toml").is_file());
    }
}

#[test]
fn zero_local_retention_keeps_older_run_on_archive_check_failure() {
    for same_size in [false, true] {
        let fx = Fixture::with_rclone();
        let first = fx.seed_run(FIRST_RUN);
        // A newer confirmed remote run: without the failed check, it would
        // let local retention delete the first run.
        fx.seed_run(SECOND_RUN);
        fx.move_to_remote(SECOND_RUN, "host");
        let third = fx.seed_run(THIRD_RUN);
        if same_size {
            damage_config_archive(&third);
        } else {
            fs::write(third.join("holo.tar.zst"), "damaged").unwrap();
        }

        fx.remote()
            .args(["backup", "upload"])
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .env("HOLO_BACKUP_KEEP_REMOTE", "1")
            .env("FAKE_RCLONE_FAIL_COPY", "all")
            .env("HOLO_TEST_CHECK_AFTER", fx.path("rclone-copy-ended"))
            .assert()
            .code(1)
            .stderr(predicate::str::contains("local archive holo.tar.zst"));
        assert!(first.join("manifest.toml").is_file(), "{same_size}");
        assert!(third.join("manifest.toml").is_file(), "{same_size}");
        assert!(!fx.remote_host("host").join(FIRST_RUN).exists());
        assert!(!fx.remote_host("host").join(THIRD_RUN).exists());
    }
}

#[test]
fn zero_local_retention_empty_backup_dir_uses_cached_estimate_and_checks_missing_data() {
    let fx = Fixture::with_rclone();
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .success();
    assert_eq!(fs::read_dir(fx.path("backups")).unwrap().count(), 0);
    fs::remove_file(fx.path("rclone.log")).unwrap();

    let remote_run = fs::read_dir(fx.remote_host("host"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let run_name = remote_run
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let estimate: u64 = ["holo.tar.zst", "apps/alpha.tar.zst"]
        .iter()
        .map(|archive| fs::metadata(remote_run.join(archive)).unwrap().len())
        .sum();
    let free = estimate + (512_u64 << 20);

    fx.remote_create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_MIN_FREE", "1G")
        .env("HOLO_TEST_FREE_SPACE", free.to_string())
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "estimated run size {}, 512.0 MiB left after the run",
            holo_log::size(estimate)
        )))
        .stderr(predicate::str::contains("! the run would be skipped:"));
    assert!(!fx.path("rclone.log").exists());

    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .env("HOLO_BACKUP_MIN_FREE", "1G")
        .env("HOLO_TEST_FREE_SPACE", free.to_string())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("! skipped the backup:"));
    assert!(!fx.path("rclone.log").exists());

    fs::remove_dir_all(fx.path("data/alpha")).unwrap();
    fx.remote_create()
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(format!(
            "no app has a data folder in data_dir {}, but run {run_name} holds app data",
            fx.path("data").display()
        )));
    assert!(!fx.path("rclone.log").exists());
}

#[test]
fn zero_local_retention_dry_run_previews_local_removal_without_calling_rclone() {
    let fx = Fixture::with_rclone();
    let old = fx.seed_run(FIRST_RUN);
    fx.create().env("HOLO_HOSTNAME", "old").assert().success();
    let other = fx.move_latest_run(SECOND_RUN);
    assert!(!fx.path("rclone.log").exists());

    fx.remote_create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "would upload the run to copy:servers/host",
        ))
        .stderr(predicate::str::contains(format!(
            "keeping run {SECOND_RUN}: it belongs to the host old"
        )))
        .stderr(predicate::str::contains(format!(
            "would remove run {FIRST_RUN} locally after the remote listing and verified upload succeed"
        )))
        .stderr(
            predicate::str::contains(
                "locally after the remote listing and verified upload succeed",
            )
            .count(2),
        );
    assert!(!fx.path("rclone.log").exists());
    assert!(old.join("manifest.toml").is_file());
    assert!(other.join("manifest.toml").is_file());

    // Planning failure keeps existing local runs and lists no removals.
    fs::remove_dir_all(fx.path("data/alpha")).unwrap();
    std::os::unix::fs::symlink(fx.path("missing-target"), fx.path("data/alpha")).unwrap();
    fx.remote_create()
        .arg("--dry-run")
        .env("HOLO_BACKUP_KEEP_LOCAL", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("would remove run").not());
    assert!(old.join("manifest.toml").is_file());
}

#[test]
fn zero_local_retention_without_remote_refuses_dry_run_when_config_is_missing() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.seed_run(FIRST_RUN);
    let backups = fx.path("backups");
    let config = fx.path("config/config.toml");
    let host = fs::read_to_string(&config)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("hostname = "))
        .map(|value| value.trim_matches('"').to_owned());
    fs::remove_file(&config).unwrap();

    let mut cmd = fx.create();
    cmd.arg("--dry-run")
        .env("HOLO_BACKUP_DIR", &backups)
        .env("HOLO_BACKUP_KEEP_LOCAL", "0");
    if let Some(host) = host {
        cmd.env("HOLO_HOSTNAME", host);
    }
    cmd.assert()
        .code(1)
        .stderr(predicate::str::contains("backup_keep_local"))
        .stderr(predicate::str::contains("backup_remote"));
}

#[test]
fn zero_local_retention_refuses_config_named_backup_last_run() {
    let fx = Fixture::with_rclone();
    let cfg = fx.path("config/backup-last-run.toml");
    let contents = fs::read_to_string(fx.path("config/config.toml")).unwrap();
    fs::write(&cfg, &contents).unwrap();
    fx.seed_run(FIRST_RUN);

    for args in [
        &["backup", "create"][..],
        &["backup", "create", "--dry-run"][..],
        &["backup", "upload"][..],
    ] {
        fx.remote()
            .args(args)
            .env("HOLO_CONFIG", &cfg)
            .env("HOLO_BACKUP_KEEP_LOCAL", "0")
            .assert()
            .code(1)
            .stderr(predicate::str::contains("backup-last-run.toml"));
        assert_eq!(fs::read_to_string(&cfg).unwrap(), contents);
    }
}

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
                        "source": fx.path("data/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );
    fx.write(
        "data/plex/config/Library/Databases/library.db",
        "sqlite-bytes",
    );
    fx.write("data/plex/config/Preferences.xml", "<prefs/>");
    fx.create().assert().success();

    // Wipe host config, stack, and app data to simulate a full restore onto a
    // brand-new btrfs host.
    fs::remove_dir_all(fx.path("data/plex")).unwrap();
    fs::remove_dir_all(fx.path("stack")).unwrap();
    fs::remove_file(fx.path("config/config.toml")).unwrap();
    fs::remove_file(fx.path("config/env.toml")).unwrap();

    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", fx.path("data").display())).unwrap();

    fx.holo()
        .args(["restore", "latest"])
        .env("HOLO_BACKUP_DIR", fx.path("backups"))
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success();

    let nocow = btrfs_state_inodes(&state, "nocow");
    let db_dir = fx.path("data/plex/config/Library/Databases");
    let db_file = db_dir.join("library.db");
    let parent_dir = fx.path("data/plex/config/Library");
    assert!(
        nocow.contains(&inode_tag(&db_dir)),
        "db dir missing +C: {nocow:?}"
    );
    assert!(
        nocow.contains(&inode_tag(&db_file)),
        "db file missing +C: {nocow:?}"
    );
    assert!(
        !nocow.contains(&inode_tag(&parent_dir)),
        "parent dir must not receive +C: {nocow:?}"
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
                        "source": fx.path("data/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        })
        .to_string(),
    );
    fs::create_dir_all(fx.path("data/plex/config")).unwrap();
    std::os::unix::fs::symlink("/elsewhere", fx.path("data/plex/config/Linked")).unwrap();
    fx.create().assert().success();

    fs::remove_dir_all(fx.path("data/plex")).unwrap();
    fs::create_dir_all(fx.path("data/.plex.nocow-old-20261201T030000Z")).unwrap();
    let state = fx.path("btrfs-state");
    fs::write(&state, format!("root {}\n", fx.path("data").display())).unwrap();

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

    assert!(!fx.path("data/plex/config/Missing").exists());
    assert!(
        fs::symlink_metadata(fx.path("data/plex/config/Linked"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

fn assert_migrated_tree(
    btrfs_state: &Path,
    live: &Path,
    external: &Path,
    old_root: &Path,
    old_slot: &Path,
    staging: &Path,
) {
    let nocow = btrfs_state_inodes(btrfs_state, "nocow");
    for path in [
        live.to_path_buf(),
        live.join("library.db"),
        live.join("sub"),
    ] {
        assert!(
            nocow.contains(&inode_tag(&path)),
            "missing +C: {}",
            path.display()
        );
    }
    // In-target hardlink preserved; external hardlink decoupled.
    assert_eq!(
        inode_tag(&live.join("library.db")),
        inode_tag(&live.join("library.hard"))
    );
    assert_ne!(inode_tag(&live.join("external.hard")), inode_tag(external));
    assert!(
        fs::symlink_metadata(live.join("current.db"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Private 0700 old-copy root holds the original copy.
    assert_eq!(
        fs::symlink_metadata(old_root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(old_slot.join("library.db").is_file());
    assert!(!staging.exists());
}

#[test]
fn helper_nocow_scan_copy_and_swap_preserve_hardlinks_symlinks_and_private_old_root() {
    let fx = Fixture::new();
    let bind = fx.path("data/plex/config");
    let live = bind.join("Databases");
    fs::create_dir_all(live.join("sub")).unwrap();
    let db = live.join("library.db");
    let external = fx.path("data/plex/outside.db");
    fs::write(&db, "1234567890").unwrap();
    fs::hard_link(&db, live.join("library.hard")).unwrap();
    fs::write(&external, "outside").unwrap();
    fs::hard_link(&external, live.join("external.hard")).unwrap();
    std::os::unix::fs::symlink("library.db", live.join("current.db")).unwrap();

    let btrfs_state = fx.path("btrfs-state");
    fs::write(
        &btrfs_state,
        format!("root {}\n", fx.path("data").display()),
    )
    .unwrap();

    let scan = fx
        .holo()
        .args(["__helper", "nocow-scan"])
        .args([&bind, &live])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .output()
        .unwrap();
    assert!(
        scan.status.success(),
        "{}",
        String::from_utf8_lossy(&scan.stderr)
    );
    let scan_stderr = String::from_utf8_lossy(&scan.stderr);
    let json_line = scan_stderr
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("holo-helper-result "))
        .unwrap();
    let report: serde_json::Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(
        (
            report["on_btrfs"].as_bool(),
            report["cow_files"].as_u64(),
            report["total_bytes"].as_u64()
        ),
        (Some(true), Some(3), Some(17))
    );

    let staging = bind.join(".Databases.nocow-stage-20261201T030000Z");
    let old_root = fx.path("data/.plex.nocow-old-20261201T030000Z");
    let old_slot = old_root.join("0-Databases");

    let copy = fx
        .holo()
        .args(["__helper", "nocow-copy"])
        .args([&bind, &live, &staging])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .output()
        .unwrap();
    assert!(
        copy.status.success(),
        "{}",
        String::from_utf8_lossy(&copy.stderr)
    );
    let copy_stderr = String::from_utf8_lossy(&copy.stderr);
    let copy_json = copy_stderr
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("holo-helper-result "))
        .unwrap();
    let copy_stats: serde_json::Value = serde_json::from_str(copy_json).unwrap();
    let fingerprint = copy_stats["fingerprint"].as_str().unwrap();

    fx.holo()
        .args(["__helper", "nocow-swap"])
        .args([&bind, &live, &staging, &old_slot])
        .args(["20261201T030000Z", fingerprint])
        .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
        .assert()
        .success();

    assert_migrated_tree(
        &btrfs_state,
        &live,
        &external,
        &old_root,
        &old_slot,
        &staging,
    );
}
