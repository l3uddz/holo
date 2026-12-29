//! End-to-end tests of `holo system btrfs status` against a fake sysfs tree
//! and mount table in a temporary folder.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::Sandbox;
use predicates::prelude::*;

const GIB: u64 = 1024 * 1024 * 1024;
const UUID: &str = "00000000-0000-4000-8000-000000000001";

/// A host whose `data_dir` is `<tmp>/opt`, mounted from `/dev/loop0`.
struct Host {
    sandbox: Sandbox,
}

impl Host {
    /// A 256 GiB sparse image with 7 GiB of data chunks (2 GiB used) and
    /// 1 GiB of DUP metadata chunks, with reclaim off.
    fn new() -> Self {
        let host = Self {
            sandbox: Sandbox::new(),
        };
        fs::create_dir_all(host.path("opt/apps")).unwrap();
        let image = host.path("opt.btrfs");
        fs::File::create(&image)
            .unwrap()
            .set_len(256 * GIB)
            .unwrap();
        host.write("devices/loop0/size", &(256 * GIB / 512).to_string());
        host.write(
            "devices/loop0/loop/backing_file",
            &format!("{}\n", image.display()),
        );
        host.space("data", 7 * GIB, 2 * GIB, 7 * GIB);
        host.space("metadata", GIB, 5 * 1024 * 1024, 2 * GIB);
        host.space("system", 8 * 1024 * 1024, 16 * 1024, 16 * 1024 * 1024);
        host.reclaim(0, 0, 0);
        host.write("exclusive_operation", "none\n");
        host.mounts("/", "opt");
        host
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.sandbox.canonical_path(relative)
    }

    /// Writes `relative` inside the filesystem's sysfs folder.
    fn write(&self, relative: &str, contents: &str) {
        self.sandbox
            .write(&format!("sys/fs/btrfs/{UUID}/{relative}"), contents);
    }

    fn space(&self, kind: &str, allocated: u64, used: u64, on_devices: u64) {
        self.write(
            &format!("allocation/{kind}/total_bytes"),
            &format!("{allocated}\n"),
        );
        self.write(
            &format!("allocation/{kind}/bytes_used"),
            &format!("{used}\n"),
        );
        self.write(
            &format!("allocation/{kind}/disk_total"),
            &format!("{on_devices}\n"),
        );
    }

    fn reclaim(&self, threshold: u8, dynamic: u8, periodic: u8) {
        self.write(
            "allocation/data/bg_reclaim_threshold",
            &format!("{threshold}\n"),
        );
        self.write("allocation/data/dynamic_reclaim", &format!("{dynamic}\n"));
        self.write("allocation/data/periodic_reclaim", &format!("{periodic}\n"));
    }

    /// The mount table: the btrfs filesystem's folder `root` mounted at
    /// `<tmp>/<at>`, over an ext4 root.
    fn mounts(&self, root: &str, at: &str) {
        let table = format!(
            "1 0 0:1 / / rw - ext4 /dev/sda1 rw\n98 1 0:40 {root} {} rw,noatime - btrfs /dev/loop0 rw,discard=async,subvolid=5\n",
            self.path(at).display()
        );
        fs::write(self.path("mountinfo"), table).unwrap();
    }

    fn status(&self, data_dir: &Path) -> assert_cmd::assert::Assert {
        self.sandbox
            .holo(&[])
            .env("HOLO_CONFIG", self.path("config.toml"))
            .env("HOLO_DATA_DIR", data_dir)
            .env("HOLO_TEST_SYSFS", self.path("sys"))
            .env("HOLO_TEST_MOUNTINFO", self.path("mountinfo"))
            .args(["system", "btrfs", "status"])
            .assert()
    }
}

#[test]
fn reports_a_sparse_image_at_the_top_of_the_filesystem() {
    let host = Host::new();
    let opt = host.path("opt");
    let image = host.path("opt.btrfs");
    host.status(&opt).success().stderr("").stdout(format!(
        "filesystem  {UUID}\n\
         mounted at  {opt}\n\
         data_dir    {opt}, the top of the filesystem\n\
         device      /dev/loop0\n\
         image file  {image}: 0 B on disk, 256.0 GiB in size\n\
         size        256.0 GiB, 247.0 GiB unallocated\n\
         data        2.0 GiB used of 7.0 GiB allocated\n\
         metadata    5.0 MiB used of 1.0 GiB allocated\n\
         reclaim     off\n\
         verdict     no balance needed\n",
        opt = opt.display(),
        image = image.display(),
    ));
}

#[test]
fn a_folder_inside_the_filesystem_and_a_running_balance_are_named() {
    let host = Host::new();
    host.mounts("/@opt", "opt");
    host.space("data", 7 * GIB, 13 * GIB / 2, 7 * GIB);
    host.reclaim(50, 0, 1);
    host.write("exclusive_operation", "balance\n");
    let apps = host.path("opt/apps");
    host.status(&apps)
        .success()
        .stdout(predicate::str::contains(format!(
            "mounted at  {} (subvolume /@opt)\n",
            host.path("opt").display()
        )))
        .stdout(predicate::str::contains(format!(
            "data_dir    {}, inside the filesystem; reclaim and balance act on all of it\n",
            apps.display()
        )))
        .stdout(predicate::str::contains(
            "reclaim     on at 50%, periodic\n",
        ))
        .stdout(predicate::str::contains("operation   balance running\n"))
        .stdout(predicate::str::ends_with("verdict     no balance needed\n"));
}

#[test]
fn dynamic_reclaim_wins_over_the_threshold_it_calculated() {
    let host = Host::new();
    host.reclaim(40, 1, 0);
    host.status(&host.path("opt"))
        .success()
        .stdout(predicate::str::contains("reclaim     dynamic\n"));
}

#[test]
fn a_kernel_without_reclaim_settings_is_named() {
    let host = Host::new();
    for name in [
        "bg_reclaim_threshold",
        "dynamic_reclaim",
        "periodic_reclaim",
    ] {
        fs::remove_file(
            host.path("sys/fs/btrfs")
                .join(UUID)
                .join("allocation/data")
                .join(name),
        )
        .unwrap();
    }
    host.status(&host.path("opt"))
        .success()
        .stdout(predicate::str::contains(
            "reclaim     not supported by this kernel\n",
        ));
}

#[test]
fn data_dir_on_another_filesystem_fails() {
    let host = Host::new();
    let srv = host.path("srv");
    fs::create_dir(&srv).unwrap();
    host.status(&srv)
        .failure()
        .stdout("")
        .stderr(predicate::str::contains(format!(
            "data_dir {} is not on a btrfs filesystem",
            srv.display()
        )));
}

#[test]
fn a_missing_data_dir_fails() {
    let host = Host::new();
    let missing = host.path("missing");
    host.status(&missing)
        .failure()
        .stderr(predicate::str::contains(format!(
            "data_dir {} does not exist",
            missing.display()
        )));
}

#[test]
fn low_unallocated_space_with_unused_chunks_suggests_a_balance() {
    let host = Host::new();
    host.write("devices/loop0/size", &(20 * GIB / 512).to_string());
    host.space("data", 16 * GIB, 10 * GIB, 16 * GIB);
    host.status(&host.path("opt"))
        .success()
        .stdout(predicate::str::contains("size        20.0 GiB, 2.0 GiB unallocated\n"))
        .stdout(predicate::str::ends_with(
            "verdict     unallocated space is low; a balance can return 6.0 GiB of unused data chunks\n",
        ));
}

fn doctor_bins() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let root = common::process_bin_root("holo-system-bins");
        common::write_executable(&root.join("healthy/docker"), HEALTHY_DOCKER);
        common::write_executable(&root.join("healthy/rclone"), HEALTHY_RCLONE);
        common::write_executable(&root.join("healthy/restic"), HEALTHY_RESTIC);
        common::write_executable(&root.join("healthy-no-rclone/docker"), HEALTHY_DOCKER);
        common::write_executable(&root.join("old-restic/docker"), HEALTHY_DOCKER);
        common::write_executable(&root.join("old-restic/rclone"), HEALTHY_RCLONE);
        common::write_executable(&root.join("old-restic/restic"), OLD_RESTIC);
        common::write_executable(&root.join("hung-restic/docker"), HEALTHY_DOCKER);
        common::write_executable(&root.join("hung-restic/rclone"), HEALTHY_RCLONE);
        common::write_executable(&root.join("hung-restic/restic"), HUNG_RESTIC);
        common::write_executable(&root.join("broken/docker"), BROKEN_DOCKER);
        common::write_executable(&root.join("hung/docker"), HUNG_DOCKER);
        root
    })
}

fn doctor_bin(name: &str) -> PathBuf {
    doctor_bins().join(name)
}

const HEALTHY_DOCKER: &str = r#"#!/bin/sh
if [ -n "${HOLO_DOCTOR_ENV_LOG:-}" ]; then
  [ -n "${CLOUDFLARE_API_TOKEN:-}" ] && echo "CLOUDFLARE_API_TOKEN" >> "$HOLO_DOCTOR_ENV_LOG"
  [ -n "${TUNNEL_TOKEN:-}" ] && echo "TUNNEL_TOKEN" >> "$HOLO_DOCTOR_ENV_LOG"
  [ -n "${RESTIC_PASSWORD:-}" ] && echo "RESTIC_PASSWORD" >> "$HOLO_DOCTOR_ENV_LOG"
fi
case "$1" in
  version) echo "28.1.0" ;;
  compose) echo "2.35.1" ;;
  ps)
    if [ "${HOLO_DOCTOR_PS_HANG:-}" = 1 ]; then PATH=/usr/bin:/bin exec sleep 30; fi
    [ -n "${HOLO_DOCTOR_PS_FILE:-}" ] && [ -f "$HOLO_DOCTOR_PS_FILE" ] && PATH=/usr/bin:/bin cat "$HOLO_DOCTOR_PS_FILE"
    true
    ;;
  inspect)
    if [ "${HOLO_DOCTOR_INSPECT_HANG:-}" = 1 ]; then PATH=/usr/bin:/bin exec sleep 30; fi
    if [ "${HOLO_DOCTOR_INSPECT_FAIL_IF_CALLED:-}" = 1 ]; then exit 1; fi
    [ -n "${HOLO_DOCTOR_INSPECT_FILE:-}" ] && [ -f "$HOLO_DOCTOR_INSPECT_FILE" ] && PATH=/usr/bin:/bin cat "$HOLO_DOCTOR_INSPECT_FILE"
    true
    ;;
  *) exit 1 ;;
esac
"#;

const BROKEN_DOCKER: &str = "#!/bin/sh\nexit 1\n";

const HUNG_DOCKER: &str = r#"#!/bin/sh
case "$1" in
  version) PATH=/usr/bin:/bin exec sleep 30 ;;
  compose) echo "2.35.1" ;;
  *) exit 1 ;;
esac
"#;

const HEALTHY_RCLONE: &str = r#"#!/bin/sh
echo "rclone v1.69.0"
"#;

const HEALTHY_RESTIC: &str = r#"#!/bin/sh
if [ -n "${HOLO_DOCTOR_ENV_LOG:-}" ] && [ -n "${RESTIC_PASSWORD:-}" ]; then
  echo "RESTIC_PASSWORD" >> "$HOLO_DOCTOR_ENV_LOG"
fi
echo "restic 0.18.0 compiled with go1.24.0 on linux/amd64"
"#;

const OLD_RESTIC: &str = r#"#!/bin/sh
echo "restic 0.17.3 compiled with go1.23.0 on linux/amd64"
"#;

const HUNG_RESTIC: &str = "#!/bin/sh\nPATH=/usr/bin:/bin exec sleep 30\n";

fn doctor_cmd(host: &Host, bin: &Path) -> assert_cmd::Command {
    let mut cmd = host.sandbox.holo(&[]);
    cmd.env("PATH", bin)
        .env("HOLO_TEST_MOUNTINFO", host.path("mountinfo"))
        .env("HOLO_TEST_SYSFS", host.path("sys"))
        .env_remove("GHCR_TOKEN")
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("TUNNEL_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env_remove("RESTIC_PASSWORD")
        .env_remove("PUSHOVER_APP_TOKEN")
        .env_remove("PUSHOVER_USER_KEY")
        .args(["system", "doctor"]);
    cmd
}

#[test]
fn doctor_passes_on_healthy_host_and_never_exposes_secrets() {
    let host = Host::new();
    let bin = doctor_bin("healthy");
    let apps = host.path("stacks/apps");
    fs::create_dir_all(apps.join("web")).unwrap();
    fs::write(apps.join("web/compose.yml"), "services: {}\n").unwrap();

    for args in [
        vec!["config", "set", "uid", "1000"],
        vec!["config", "set", "gid", "1000"],
        vec![
            "config",
            "set",
            "data_dir",
            host.path("opt").to_str().unwrap(),
        ],
        vec!["config", "set", "backup_remote", "b2:holo-bucket"],
        vec!["stack", "add", apps.to_str().unwrap()],
    ] {
        host.sandbox.holo(&[]).args(args).assert().success();
    }
    host.sandbox
        .holo(&[])
        .args([
            "env",
            "set",
            "CLOUDFLARE_API_TOKEN",
            "cf-super-secret-value",
        ])
        .assert()
        .success();
    host.sandbox
        .holo(&[])
        .args(["env", "set", "TUNNEL_TOKEN", "tunnel-super-secret-value"])
        .assert()
        .success();
    host.sandbox
        .holo(&[])
        .args(["env", "set", "RESTIC_PASSWORD", "restic-super-secret-pass"])
        .assert()
        .success();

    let env_log = host.path("probe.env");
    doctor_cmd(&host, &bin)
        .env("HOLO_DOCTOR_ENV_LOG", &env_log)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("ok    docker       daemon 28.1.0\n")
                .and(predicate::str::contains("ok    compose      v2.35.1\n"))
                .and(predicate::str::contains("ok    config       "))
                .and(predicate::str::contains("ok    env          "))
                .and(predicate::str::contains("ok    data_dir     "))
                .and(predicate::str::contains("ok    btrfs        "))
                .and(predicate::str::contains("skip  btrfs_nocow  "))
                .and(predicate::str::contains(
                    "ok    stacks       1 registered\n",
                ))
                .and(predicate::str::contains(
                    "ok    restic       restic 0.18.0\n",
                ))
                .and(predicate::str::contains(
                    "ok    rclone       rclone v1.69.0\n",
                ))
                .and(predicate::str::contains(
                    "ok    credentials  set: CLOUDFLARE_API_TOKEN, TUNNEL_TOKEN, RESTIC_PASSWORD\n",
                ))
                .and(predicate::str::contains("cf-super-secret-value").not())
                .and(predicate::str::contains("tunnel-super-secret-value").not())
                .and(predicate::str::contains("restic-super-secret-pass").not()),
        )
        .stderr(
            predicate::str::contains("cf-super-secret-value")
                .not()
                .and(predicate::str::contains("tunnel-super-secret-value").not())
                .and(predicate::str::contains("restic-super-secret-pass").not()),
        );
    // Diagnostic subprocesses must not receive stored `holo env` secrets.
    let seen = fs::read_to_string(&env_log).unwrap_or_default();
    assert!(seen.trim().is_empty(), "probe saw secrets: {seen}");
}

#[test]
fn doctor_exits_nonzero_on_failures_and_zero_on_warnings_only() {
    let host = Host::new();
    let broken = doctor_bin("broken");
    let healthy = doctor_bin("healthy-no-rclone");
    let apps = host.path("stacks/apps");
    fs::create_dir_all(apps.join("web")).unwrap();
    fs::write(apps.join("web/compose.yml"), "services: {}\n").unwrap();
    host.sandbox
        .holo(&[])
        .args([
            "config",
            "set",
            "data_dir",
            host.path("opt").to_str().unwrap(),
        ])
        .assert()
        .success();
    host.sandbox
        .holo(&[])
        .args(["stack", "add", apps.to_str().unwrap()])
        .assert()
        .success();

    // Unreachable Docker daemon -> exit 1.
    doctor_cmd(&host, &broken).assert().code(1).stdout(
        predicate::str::contains("fail  docker       cannot reach the Docker daemon\n").and(
            predicate::str::contains("fail  compose      docker compose v2 plugin not available\n"),
        ),
    );

    // Warnings only (uid/gid unset + half Pushover) -> exit 0.
    host.sandbox
        .holo(&[])
        .args(["env", "set", "PUSHOVER_APP_TOKEN", "example-pushover-token"])
        .assert()
        .success();
    doctor_cmd(&host, &healthy).assert().success().stdout(
        predicate::str::contains("warn  config       ")
            .and(predicate::str::contains("warn  credentials  "))
            .and(predicate::str::contains(
                "skip  restic       backups not configured\n",
            ))
            .and(predicate::str::contains(
                "skip  rclone       backup_remote is not set\n",
            ))
            .and(predicate::str::contains("example-pushover-token").not()),
    );

    // Missing registered stack directory -> exit 1.
    fs::remove_dir_all(&apps).unwrap();
    doctor_cmd(&host, &healthy)
        .assert()
        .code(1)
        .stdout(predicate::str::contains("fail  stacks       apps missing"));
}

#[test]
fn system_btrfs_status_outputs_valid_json() {
    let host = Host::new();
    let opt = host.path("opt");
    let out = host
        .sandbox
        .holo(&[])
        .env("HOLO_CONFIG", host.path("config.toml"))
        .env("HOLO_DATA_DIR", &opt)
        .env("HOLO_TEST_SYSFS", host.path("sys"))
        .env("HOLO_TEST_MOUNTINFO", host.path("mountinfo"))
        .args(["system", "btrfs", "status", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let btrfs: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&btrfs["uuid"], &btrfs["size_bytes"], &btrfs["verdict"]),
        (
            &serde_json::json!(UUID),
            &serde_json::json!(256 * GIB),
            &serde_json::json!("no balance needed")
        )
    );
}

#[test]
fn system_doctor_outputs_valid_json_with_exit_codes() {
    let host = Host::new();
    let opt = host.path("opt");
    let healthy = doctor_bin("healthy");
    let broken = doctor_bin("broken");
    let secret = "s3cr3t-doctor-json-token";
    host.sandbox
        .holo(&[])
        .args(["config", "set", "data_dir", opt.to_str().unwrap()])
        .assert()
        .success();
    host.sandbox
        .holo(&[])
        .args(["env", "set", "GHCR_TOKEN", secret])
        .assert()
        .success();

    let mut ok_cmd = doctor_cmd(&host, &healthy);
    ok_cmd.arg("--json");
    let ok_out = ok_cmd.output().unwrap();
    assert!(ok_out.status.success());
    let ok_text = String::from_utf8(ok_out.stdout).unwrap();
    assert!(!ok_text.contains(secret), "{ok_text}");
    let ok_json: serde_json::Value = serde_json::from_str(&ok_text).unwrap();
    assert_eq!(
        (&ok_json["ok"], ok_json["checks"].as_array().unwrap().len()),
        (&serde_json::json!(true), 11)
    );

    let mut fail_cmd = doctor_cmd(&host, &broken);
    fail_cmd.arg("--json");
    let fail_out = fail_cmd.output().unwrap();
    assert_eq!(fail_out.status.code(), Some(1));
    let fail_json: serde_json::Value = serde_json::from_slice(&fail_out.stdout).unwrap();
    assert_eq!(
        (
            &fail_json["ok"],
            &fail_json["checks"][0]["name"],
            &fail_json["checks"][0]["status"]
        ),
        (
            &serde_json::json!(false),
            &serde_json::json!("docker"),
            &serde_json::json!("fail")
        )
    );
}

#[test]
fn mixed_block_groups_print_mixed_row_and_reclaim_without_double_counting() {
    let host = Host::new();
    let alloc = host.path("sys/fs/btrfs").join(UUID).join("allocation");
    fs::remove_dir_all(alloc.join("data")).unwrap();
    fs::remove_dir_all(alloc.join("metadata")).unwrap();
    host.space("mixed", 10 * GIB, 4 * GIB, 10 * GIB);
    host.write("allocation/mixed/bg_reclaim_threshold", "50\n");
    host.write("allocation/mixed/dynamic_reclaim", "0\n");
    host.write("allocation/mixed/periodic_reclaim", "1\n");

    let opt = host.path("opt");
    host.status(&opt).success().stdout(
        predicate::str::contains("size        256.0 GiB, 246.0 GiB unallocated\n")
            .and(predicate::str::contains(
                "mixed       4.0 GiB used of 10.0 GiB allocated\n",
            ))
            .and(predicate::str::contains("data        ").not())
            .and(predicate::str::contains("metadata    ").not())
            .and(predicate::str::contains(
                "reclaim     on at 50%, periodic\n",
            )),
    );

    let out = host
        .sandbox
        .holo(&[])
        .env("HOLO_CONFIG", host.path("config.toml"))
        .env("HOLO_DATA_DIR", &opt)
        .env("HOLO_TEST_SYSFS", host.path("sys"))
        .env("HOLO_TEST_MOUNTINFO", host.path("mountinfo"))
        .args(["system", "btrfs", "status", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(json.get("data").is_none());
    assert!(json.get("metadata").is_none());
    assert_eq!(json["mixed"]["allocated_bytes"], 10 * GIB);
    assert_eq!(json["mixed"]["used_bytes"], 4 * GIB);
    assert_eq!(
        json["unallocated_bytes"],
        256 * GIB - 10 * GIB - 16 * 1024 * 1024
    );
}

#[test]
fn doctor_times_out_hung_probe_and_reports_github_tokens_without_leaking_values() {
    let host = Host::new();
    let opt = host.path("opt");
    host.sandbox
        .holo(&[])
        .args(["config", "set", "data_dir", opt.to_str().unwrap()])
        .assert()
        .success();
    host.sandbox
        .holo(&[])
        .args(["env", "set", "GITHUB_TOKEN", "ghp-super-secret-token"])
        .assert()
        .success();

    let hung = doctor_bin("hung");
    doctor_cmd(&host, &hung)
        .env("HOLO_TEST_PROBE_TIMEOUT_MS", "100")
        .env("GH_TOKEN", "gho-env-secret-token")
        .assert()
        .code(1)
        .stdout(
            predicate::str::contains(
                "fail  docker       timed out waiting for the Docker daemon\n",
            )
            .and(predicate::str::contains("ok    compose      v2.35.1\n"))
            .and(predicate::str::contains(
                "ok    credentials  set: GITHUB_TOKEN, GH_TOKEN\n",
            ))
            .and(predicate::str::contains("ghp-super-secret-token").not())
            .and(predicate::str::contains("gho-env-secret-token").not()),
        )
        .stderr(
            predicate::str::contains("ghp-super-secret-token")
                .not()
                .and(predicate::str::contains("gho-env-secret-token").not()),
        );
}

#[test]
fn doctor_restic_check_warns_when_missing_or_old_and_fails_on_timeout() {
    let host = Host::new();
    let apps = host.path("stacks/apps");
    fs::create_dir_all(apps.join("web")).unwrap();
    fs::write(apps.join("web/compose.yml"), "services: {}\n").unwrap();
    for args in [
        vec!["config", "set", "uid", "1000"],
        vec!["config", "set", "gid", "1000"],
        vec![
            "config",
            "set",
            "data_dir",
            host.path("opt").to_str().unwrap(),
        ],
        vec!["config", "set", "backup_remote", "b2:holo-bucket"],
        vec!["stack", "add", apps.to_str().unwrap()],
    ] {
        host.sandbox.holo(&[]).args(args).assert().success();
    }

    // Missing restic warns and exits 0 (using a bin dir that has docker + rclone? wait:
    // healthy-no-rclone lacks rclone, which fails when backup_remote is set, so trigger
    // backups via RESTIC_PASSWORD with backup_remote unset for the missing-restic case!).
    let no_remote_host = Host::new();
    let apps2 = no_remote_host.path("stacks/apps");
    fs::create_dir_all(apps2.join("web")).unwrap();
    fs::write(apps2.join("web/compose.yml"), "services: {}\n").unwrap();
    for args in [
        vec!["config", "set", "uid", "1000"],
        vec!["config", "set", "gid", "1000"],
        vec![
            "config",
            "set",
            "data_dir",
            no_remote_host.path("opt").to_str().unwrap(),
        ],
        vec!["stack", "add", apps2.to_str().unwrap()],
    ] {
        no_remote_host
            .sandbox
            .holo(&[])
            .args(args)
            .assert()
            .success();
    }
    doctor_cmd(&no_remote_host, &doctor_bin("healthy-no-rclone"))
        .env("RESTIC_PASSWORD", "env-restic-secret")
        .assert()
        .success()
        .stdout(
            predicate::str::contains("warn  restic       ")
                .and(predicate::str::contains("0.18.0"))
                .and(predicate::str::contains("set: RESTIC_PASSWORD"))
                .and(predicate::str::contains("env-restic-secret").not()),
        );

    // Outdated restic (0.17.3) with backup_remote set warns and exits 0.
    doctor_cmd(&host, &doctor_bin("old-restic"))
        .assert()
        .success()
        .stdout(
            predicate::str::contains("warn  restic       restic 0.17.3 is older than 0.18.0")
                .and(predicate::str::contains("ok    rclone       ")),
        );

    // Hung restic times out and exits 1.
    doctor_cmd(&host, &doctor_bin("hung-restic"))
        .env("HOLO_TEST_PROBE_TIMEOUT_MS", "100")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "fail  restic       timed out running `restic version`",
        ));
}

const NOCOW_DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$DOCKER_LOG"
case "$1" in
  compose)
    case "$*" in
      *--format*json*) cat "$FAKE_ROOT/resolved.json" ;;
      *) : ;;
    esac
    ;;
  ps)
    case "$*" in
      *holo.helper=1*) if [ -f "$FAKE_ROOT/stale_helpers" ]; then cat "$FAKE_ROOT/stale_helpers"; fi ;;
      *-aq*) [ -f "$FAKE_ROOT/existing" ] && cat "$FAKE_ROOT/existing" ;;
      *)
        if [ "$FAKE_HANG_RECHECK" = 1 ] && [ -f "$FAKE_ROOT/copied" ]; then
            exec sleep 30
        fi
        [ -f "$FAKE_ROOT/running" ] && cat "$FAKE_ROOT/running"
        ;;
    esac
    ;;
  inspect)
    if [ -f "$FAKE_ROOT/writer_inspected" ] && [ -f "$FAKE_ROOT/writer_active" ]; then
        cat "$FAKE_ROOT/writer_inspected"
    elif [ -f "$FAKE_ROOT/inspected" ]; then
        cat "$FAKE_ROOT/inspected"
    fi
    ;;
  stop)
    if [ -f "$FAKE_ROOT/running" ]; then
        grep -vx -- "$2" "$FAKE_ROOT/running" > "$FAKE_ROOT/running.tmp" || :
        mv "$FAKE_ROOT/running.tmp" "$FAKE_ROOT/running"
    fi
    ;;
  start)
    if [ "$FAKE_START_MISSING" = "$2" ]; then
        echo "Error response from daemon: No such container: $2" >&2
        echo "Error: failed to start containers: $2" >&2
        exit 1
    fi
    if [ "$FAKE_START_FAIL" = "$2" ]; then
        echo "test start failure" >&2
        exit 1
    fi
    printf '%s\n' "$2" >> "$FAKE_ROOT/running"
    ;;
  kill)
    if [ -f "$FAKE_ROOT/$2.pid" ]; then
        kill -KILL "$(cat "$FAKE_ROOT/$2.pid")" 2>/dev/null || :
    fi
    ;;
  image) test -f "$FAKE_ROOT/image" ;;
  import) cat >/dev/null; touch "$FAKE_ROOT/image" ;;
  run)
    name=
    while [ "$1" != --entrypoint ]; do
        if [ "$1" = --name ]; then name=$2; fi
        shift
    done
    exe=$2
    shift 3
    if [ "$2" = nocow-copy ] && [ -n "$FAKE_FAIL_COPY_SUFFIX" ]; then
        case "$4" in
            *"$FAKE_FAIL_COPY_SUFFIX")
                mkdir -p "$5"
                printf 'partial' > "$5/partial"
                echo "simulated copy ENOSPC" >&2
                exit 1
                ;;
        esac
    fi
    if [ "$2" = nocow-copy ] && [ "$FAKE_HANG_COPY" = 1 ]; then
        mkdir -p "$5"
        printf 'partial' > "$5/partial"
        printf '%s\n' "$$" > "$FAKE_ROOT/$name.pid"
        touch "$FAKE_ROOT/copy-ready"
        exec sleep 60
    fi
    if [ "$2" = nocow-swap ] && [ "$FAKE_FAIL_SWAP" = 1 ]; then
        echo "simulated swap failure" >&2
        exit 1
    fi
    if [ "$2" = nocow-swap ] && [ "$FAKE_INT_AFTER_SWAP" = 1 ]; then
        "$exe" "$@"
        rc=$?
        kill -INT "$PPID"
        sleep 0.05
        exit "$rc"
    fi
    if [ "$2" = nocow-copy ] && [ "$FAKE_SPAWN_WRITER" = 1 ]; then
        "$exe" "$@"
        rc=$?
        printf 'bb22\n' > "$FAKE_ROOT/running"
        touch "$FAKE_ROOT/writer_active"
        exit "$rc"
    fi
    if [ "$2" = nocow-copy ] && [ -n "$FAKE_MUTATE_SAME_LEN" ]; then
        "$exe" "$@"
        rc=$?
        sleep 0.02
        printf '%s' "$FAKE_MUTATE_SAME_LEN" > "$4/library.db"
        exit "$rc"
    fi
    if [ "$2" = nocow-copy ] && [ "$FAKE_HANG_RECHECK" = 1 ]; then
        "$exe" "$@"
        rc=$?
        touch "$FAKE_ROOT/copied"
        exit "$rc"
    fi
    exec "$exe" "$@"
    ;;
  *) exit 2 ;;
esac
"#;

struct NocowFixture {
    sandbox: Sandbox,
    bin: PathBuf,
    btrfs_state: PathBuf,
}

impl NocowFixture {
    fn new() -> Self {
        let sandbox = Sandbox::new();
        let bin = sandbox.canonical_path("bin");
        common::write_executable(&bin.join("docker"), NOCOW_DOCKER);
        let root = sandbox.root().display();
        sandbox.write(
            "config/config.toml",
            &format!("data_dir = \"{root}/data\"\n[stacks]\nmedia = \"{root}/stack\"\n"),
        );
        sandbox.write("stack/.holo-stack", "");
        sandbox.write("stack/plex/compose.yml", "services: {}\n");
        let btrfs_state = sandbox.canonical_path("btrfs-state");
        fs::create_dir_all(sandbox.canonical_path("data")).unwrap();
        fs::write(
            &btrfs_state,
            format!("root {}\n", sandbox.canonical_path("data").display()),
        )
        .unwrap();
        Self {
            sandbox,
            bin,
            btrfs_state,
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.sandbox.canonical_path(rel)
    }

    fn set_resolved(&self, label: &str) {
        let json = serde_json::json!({
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": label},
                    "volumes": [{
                        "type": "bind",
                        "source": self.path("data/plex/config"),
                        "target": "/config"
                    }]
                }
            }
        });
        fs::write(self.path("resolved.json"), json.to_string()).unwrap();
    }

    fn set_running(&self, containers: &serde_json::Value) {
        let rows = containers.as_array().unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r[0].as_str().unwrap()).collect();
        fs::write(self.path("running"), format!("{}\n", ids.join("\n"))).unwrap();
        fs::write(self.path("existing"), format!("{}\n", ids.join("\n"))).unwrap();
        let lines: Vec<String> = rows
            .iter()
            .map(|row| {
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|v| serde_json::to_string(v).unwrap())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        fs::write(self.path("inspected"), format!("{}\n", lines.join("\n"))).unwrap();
    }

    fn nocow(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = self.sandbox.std_command(
            assert_cmd::cargo::cargo_bin!("holo"),
            &[&self.bin],
            "config/config.toml",
            "xdg-data",
        );
        cmd.env("DOCKER_LOG", self.path("docker.log"))
            .env("FAKE_ROOT", self.sandbox.root())
            .env("HOLO_TEST_BTRFS_NOCOW", &self.btrfs_state)
            .args(["system", "btrfs", "nocow"])
            .args(args);
        cmd
    }

    fn docker_log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap_or_default()
    }

    fn mark_flag(&self, kind: &str, path: &Path) {
        use std::io::Write as _;
        use std::os::unix::fs::MetadataExt as _;
        let meta = fs::symlink_metadata(path).unwrap();
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.btrfs_state)
            .unwrap();
        writeln!(file, "{kind} {}:{}", meta.dev(), meta.ino()).unwrap();
    }

    fn has_nocow(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let meta = fs::symlink_metadata(path).unwrap();
        let needle = format!("nocow {}:{}", meta.dev(), meta.ino());
        fs::read_to_string(&self.btrfs_state)
            .unwrap_or_default()
            .lines()
            .any(|line| line == needle)
    }
}

fn entries_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains(needle))
        })
        .collect()
}

#[test]
fn system_btrfs_nocow_skips_non_btrfs_and_already_nocow_without_stopping() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    let db_file = db_dir.join("library.db");
    fs::write(&db_file, "sqlite").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    // Non-btrfs target (existing and missing) skips cleanly without stopping any container.
    fs::write(
        &fx.btrfs_state,
        format!("nonbtrfs {}\n", fx.path("data").display()),
    )
    .unwrap();
    fx.nocow(&["media/plex"])
        .assert()
        .success()
        .stderr(predicate::str::contains("not on btrfs; skipping"));
    assert!(!fx.docker_log().contains("stop aa11"));

    fs::remove_dir_all(&db_dir).unwrap();
    fx.nocow(&["media/plex"])
        .assert()
        .success()
        .stderr(predicate::str::contains("not on btrfs; skipping"));
    assert!(!fx.docker_log().contains("stop aa11"));
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(&db_file, "sqlite").unwrap();

    // Already +C directory and file skips cleanly without stopping any container.
    fs::write(
        &fx.btrfs_state,
        format!("root {}\n", fx.path("data").display()),
    )
    .unwrap();
    fx.mark_flag("nocow", &db_dir);
    fx.mark_flag("nocow", &db_file);
    fx.nocow(&["media/plex"])
        .assert()
        .success()
        .stderr(predicate::str::contains("already nodatacow; skipping"));
    assert!(!fx.docker_log().contains("stop aa11"));
}

#[test]
fn system_btrfs_nocow_dry_run_previews_and_refuses_low_space_and_leftovers() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_a = fx.path("data/plex/config/db-a");
    let db_b = fx.path("data/plex/config/db-b");
    fs::create_dir_all(&db_a).unwrap();
    fs::create_dir_all(&db_b).unwrap();
    fs::write(db_a.join("a.db"), "1234567890").unwrap();
    fs::write(db_b.join("b.db"), "1234567890").unwrap();
    fx.set_resolved("/config/db-a\n/config/db-b");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    fx.nocow(&["media/plex", "--dry-run"])
        .env("HOLO_TEST_FREE_SPACE", "1048576")
        .assert()
        .success()
        .stderr(predicate::str::contains("dry run for media/plex"))
        .stderr(predicate::str::contains(format!(
            "migrate {}: 1 non-+C file(s), 10 B uncompressed total",
            db_a.display()
        )))
        .stderr(predicate::str::contains(format!(
            "migrate {}: 1 non-+C file(s), 10 B uncompressed total",
            db_b.display()
        )))
        .stderr(predicate::str::contains("1.0 MiB available, 20 B required"))
        .stderr(predicate::str::contains(
            "would stop and restart container plex",
        ));
    assert!(!fx.docker_log().contains("stop aa11"));

    // Special file (Unix socket) is refused in --dry-run and live mode before stopping.
    let sock = db_a.join("pg.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    fx.nocow(&["media/plex", "--dry-run"])
        .env("HOLO_TEST_FREE_SPACE", "1048576")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("unsupported special file"));
    assert!(!fx.docker_log().contains("stop aa11"));
    drop(listener);
    fs::remove_file(&sock).unwrap();

    // Summed across two targets: 20 bytes needed, only 15 free -> refuses.
    fx.nocow(&["media/plex"])
        .env("HOLO_TEST_FREE_SPACE", "15")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("not enough free space"));
    assert!(!fx.docker_log().contains("stop aa11"));

    // Leftover staging sibling blocks migration.
    fs::create_dir_all(fx.path("data/plex/config/.db-a.nocow-stage-20261201T000000Z")).unwrap();
    fx.nocow(&["media/plex"])
        .env("HOLO_TEST_FREE_SPACE", "1048576")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("leftover staging folder"));
    assert!(!fx.docker_log().contains("stop aa11"));
}

#[test]
fn system_btrfs_nocow_refuses_subvolume_and_unsafe_containers() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "data").unwrap();
    fx.set_resolved("/config/Databases");

    // Auto-remove container blocks migration.
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex-rm", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, true, false
    ]]));
    fx.nocow(&["media/plex"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("--rm"));
    assert!(!fx.docker_log().contains("stop aa11"));

    // Writable broad bind of data_dir blocks migration.
    fx.set_running(&serde_json::json!([[
        "bb22", "/broad", [{"Type": "bind", "Source": fx.path("data"), "RW": true}],
        "bridge", null, false, false
    ]]));
    fx.nocow(&["media/plex"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("writable bind"));

    // Subvolume root target refuses before stopping.
    fx.set_running(&serde_json::json!([]));
    fx.mark_flag("subvol", &db_dir);
    fx.nocow(&["media/plex"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("subvolume root"));
}

#[test]
fn system_btrfs_nocow_migrates_multi_target_with_keep_old_and_default_cleanup() {
    use assert_cmd::assert::OutputAssertExt as _;
    use std::os::unix::fs::PermissionsExt as _;

    let fx = NocowFixture::new();
    let db_a = fx.path("data/plex/config/db-a");
    let db_b = fx.path("data/plex/config/db-b");
    fs::create_dir_all(&db_a).unwrap();
    fs::create_dir_all(&db_b).unwrap();
    fs::write(db_a.join("library.db"), "alpha").unwrap();
    fs::write(db_b.join("blobs.db"), "beta").unwrap();
    fx.set_resolved("/config/db-a\n/config/db-b");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", "false", false, false
    ]]));

    fx.nocow(&["media/plex", "--keep-old"])
        .assert()
        .success()
        .stderr(predicate::str::contains("old Copy-on-Write copy kept in"));

    let log = fx.docker_log();
    assert!(
        log.contains("stop aa11") && log.contains("start aa11"),
        "{log}"
    );
    assert!(
        fx.has_nocow(&db_a)
            && fx.has_nocow(&db_a.join("library.db"))
            && fx.has_nocow(&db_b)
            && fx.has_nocow(&db_b.join("blobs.db"))
    );

    let old_dirs = entries_containing(&fx.path("data"), ".plex.nocow-old-");
    assert_eq!(old_dirs.len(), 1);
    let mode = fs::symlink_metadata(&old_dirs[0])
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
    assert!(
        old_dirs[0].join("0-db-a/library.db").is_file()
            && old_dirs[0].join("1-db-b/blobs.db").is_file()
    );
    fs::remove_dir_all(&old_dirs[0]).unwrap();

    // Without --keep-old, a new CoW file is migrated and the old copy is removed.
    fs::write(db_a.join("fresh.db"), "cow").unwrap();
    fx.nocow(&["media/plex"]).assert().success();
    assert!(fx.has_nocow(&db_a.join("fresh.db")));
    assert_eq!(entries_containing(&fx.path("data"), ".nocow-old-").len(), 0);
}

#[test]
fn system_btrfs_nocow_cleans_stage_on_copy_failure_and_retains_old_on_partial_failure() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_a = fx.path("data/plex/config/db-a");
    let db_b = fx.path("data/plex/config/db-b");
    fs::create_dir_all(&db_a).unwrap();
    fs::create_dir_all(&db_b).unwrap();
    fs::write(db_a.join("a.db"), "alpha").unwrap();
    fs::write(db_b.join("b.db"), "beta").unwrap();
    fx.set_resolved("/config/db-a\n/config/db-b");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    // Fail target 2 during copy: target 1 stays swapped (+C), target 2 stage is
    // removed and live untouched, container restarts, old-copy folder retained.
    fx.nocow(&["media/plex"])
        .env("FAKE_FAIL_COPY_SUFFIX", "db-b")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("already swapped and kept live"))
        .stderr(predicate::str::contains("failed target"))
        .stderr(predicate::str::contains("old Copy-on-Write copy retained"));

    assert!(fx.has_nocow(&db_a.join("a.db")) && !fx.has_nocow(&db_b.join("b.db")));
    assert_eq!(fs::read_to_string(db_b.join("b.db")).unwrap(), "beta");
    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".nocow-stage-").len(),
        0
    );
    assert!(fx.docker_log().contains("start aa11"));
    assert_eq!(entries_containing(&fx.path("data"), ".nocow-old-").len(), 1);
}

#[test]
fn system_btrfs_nocow_keeps_old_copies_when_container_restart_fails() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "original-db").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    fx.nocow(&["media/plex"])
        .env("FAKE_START_FAIL", "aa11")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("old Copy-on-Write copy retained"));

    assert!(fx.has_nocow(&db_dir.join("library.db")));
    let old_dirs = entries_containing(&fx.path("data"), ".plex.nocow-old-");
    assert_eq!(old_dirs.len(), 1);
    assert_eq!(
        fs::read_to_string(old_dirs[0].join("0-Databases/library.db")).unwrap(),
        "original-db"
    );
}

#[test]
fn system_btrfs_nocow_preserves_staging_on_swap_failure_and_blocks_retry() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "live-db").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    fx.nocow(&["media/plex"])
        .env("FAKE_FAIL_SWAP", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("simulated swap failure"));

    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".Databases.nocow-stage-").len(),
        1,
        "staging must never be auto-deleted after swap phase begins"
    );
    assert_eq!(
        fs::read_to_string(db_dir.join("library.db")).unwrap(),
        "live-db"
    );
    assert!(fx.docker_log().contains("start aa11"));

    // Subsequent run must refuse without stopping containers.
    fs::write(fx.path("docker.log"), "").unwrap();
    fx.nocow(&["media/plex"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("leftover staging folder"));
    assert!(!fx.docker_log().contains("stop aa11"));
}

fn wait_for_file(path: &Path) {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn system_btrfs_nocow_sigint_during_copy_cleans_stage_and_restarts_containers() {
    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "live-db").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    let mut child = fx
        .nocow(&["media/plex"])
        .env("FAKE_HANG_COPY", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    wait_for_file(&fx.path("copy-ready"));
    assert!(
        std::process::Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".nocow-stage-").len(),
        0
    );
    assert_eq!(
        fs::read_to_string(db_dir.join("library.db")).unwrap(),
        "live-db"
    );
    let log = fx.docker_log();
    assert!(
        log.contains("remove ") && log.contains("start aa11"),
        "{log}"
    );
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn system_btrfs_nocow_sigint_after_swap_keeps_old_copy_without_misreporting_failed_target() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "original-db").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    fx.nocow(&["media/plex"])
        .env("FAKE_INT_AFTER_SWAP", "1")
        .assert()
        .code(130)
        .stderr(predicate::str::contains("already swapped and kept live"))
        .stderr(predicate::str::contains("old Copy-on-Write copy retained"))
        .stderr(predicate::str::contains("failed target").not());

    assert!(fx.has_nocow(&db_dir.join("library.db")));
    let old_dirs = entries_containing(&fx.path("data"), ".plex.nocow-old-");
    assert_eq!(old_dirs.len(), 1);
    assert_eq!(
        fs::read_to_string(old_dirs[0].join("0-Databases/library.db")).unwrap(),
        "original-db"
    );
    assert!(fx.docker_log().contains("start aa11"));
}

#[test]
fn system_btrfs_nocow_aborts_before_swap_on_mid_copy_writer_and_keeps_old_on_missing_container() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "original-db").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));
    let writer_line = serde_json::json!([
        "bb22", "/rogue-writer", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]);
    let writer_text = writer_line
        .as_array()
        .unwrap()
        .iter()
        .map(|v| serde_json::to_string(v).unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    fs::write(fx.path("writer_inspected"), format!("{writer_text}\n")).unwrap();

    // A writer starting during copy aborts before swap, removes staging, and leaves live untouched.
    fx.nocow(&["media/plex"])
        .env("FAKE_SPAWN_WRITER", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("rogue-writer"))
        .stderr(predicate::str::contains("before swap"));
    assert!(!fx.has_nocow(&db_dir.join("library.db")));
    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".nocow-stage-").len(),
        0
    );
    fs::remove_file(fx.path("writer_active")).unwrap();

    // A stopped container that vanishes before restart keeps the old copy instead of deleting it.
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));
    fx.nocow(&["media/plex"])
        .env("FAKE_START_MISSING", "aa11")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("vanished before restart"))
        .stderr(predicate::str::contains("old Copy-on-Write copy retained"));
    assert_eq!(
        entries_containing(&fx.path("data"), ".plex.nocow-old-").len(),
        1
    );
}

#[test]
fn system_btrfs_nocow_aborts_on_silent_same_len_write_and_hung_recheck() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fs::write(db_dir.join("library.db"), "sqlite-data").unwrap();
    fx.set_resolved("/config/Databases");
    fx.set_running(&serde_json::json!([[
        "aa11", "/plex", [{"Type": "bind", "Source": fx.path("data/plex/config"), "RW": true}],
        "bridge", null, false, false
    ]]));

    // A transient writer that overwrites a file with the exact same byte length
    // and exits before recheck_writers is caught by the source fingerprint check
    // in nocow-swap (pre-exchange), keeping the updated live bytes and removing
    // this run's owned staging folder.
    fx.nocow(&["media/plex"])
        .env("FAKE_MUTATE_SAME_LEN", "CHANGED-DB!")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("changed after copy"))
        .stderr(predicate::str::contains("before exchange"));
    assert_eq!(
        fs::read_to_string(db_dir.join("library.db")).unwrap(),
        "CHANGED-DB!"
    );
    assert!(!fx.has_nocow(&db_dir.join("library.db")));
    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".nocow-stage-").len(),
        0
    );
    assert!(
        fs::read_to_string(fx.path("running"))
            .unwrap()
            .contains("aa11")
    );

    // A stalled Docker daemon during post-copy writer recheck times out cleanly,
    // removes staging, and restarts the stopped container.
    fx.nocow(&["media/plex"])
        .env("FAKE_HANG_RECHECK", "1")
        .env("HOLO_TEST_NOCOW_RECHECK_TIMEOUT_MS", "150")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("timed out waiting for docker ps"));
    assert!(!fx.has_nocow(&db_dir.join("library.db")));
    assert_eq!(
        entries_containing(&fx.path("data/plex/config"), ".nocow-stage-").len(),
        0
    );
    assert!(
        fs::read_to_string(fx.path("running"))
            .unwrap()
            .contains("aa11")
    );
    fs::remove_file(fx.path("copied")).unwrap();
}

#[test]
fn system_btrfs_nocow_sweeps_stale_helpers_before_restarting_stop_journal() {
    use assert_cmd::assert::OutputAssertExt as _;

    let fx = NocowFixture::new();
    let db_dir = fx.path("data/plex/config/Databases");
    fs::create_dir_all(&db_dir).unwrap();
    fx.set_resolved("/config/Databases");
    fx.mark_flag("nocow", &db_dir);
    fs::write(fx.path("stale_helpers"), "deadbeef\n").unwrap();
    fs::write(fx.path("existing"), "aa11\n").unwrap();
    fs::write(
        fx.path("config/backup-stopped"),
        "app = \"media/plex\"\nids = [\"aa11\"]\nnames = [\"plex\"]\n",
    )
    .unwrap();

    fx.nocow(&["media/plex"]).assert().success();

    let log = fx.docker_log();
    let kill_pos = log
        .find("kill deadbeef")
        .unwrap_or_else(|| panic!("expected stale helper sweep in docker log:\n{log}"));
    let start_pos = log.find("start aa11").unwrap_or_else(|| {
        panic!("expected stop-journal container recovery in docker log:\n{log}")
    });
    assert!(
        kill_pos < start_pos,
        "stale helpers must be killed before restarting stopped containers:\n{log}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn doctor_btrfs_nocow_reports_ok_warn_skip_and_timeout_fail() {
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt as _;

    let host = Host::new();
    let opt = host.path("opt");
    let healthy = doctor_bin("healthy");
    let broken = doctor_bin("broken");
    let apps = host.path("stacks/apps");
    fs::create_dir_all(apps.join("plex")).unwrap();
    fs::write(apps.join("plex/compose.yml"), "services: {}\n").unwrap();
    for args in [
        vec!["config", "set", "uid", "1000"],
        vec!["config", "set", "gid", "1000"],
        vec!["config", "set", "data_dir", opt.to_str().unwrap()],
        vec!["stack", "add", apps.to_str().unwrap()],
    ] {
        host.sandbox.holo(&[]).args(args).assert().success();
    }

    // Unreachable Docker daemon skips btrfs_nocow.
    doctor_cmd(&host, &broken)
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "skip  btrfs_nocow  docker daemon not reachable",
        ));

    // Non-btrfs mount skips btrfs_nocow cleanly.
    let ext4_mounts = host.path("ext4-mountinfo");
    fs::write(&ext4_mounts, "1 0 0:1 / / rw - ext4 /dev/sda1 rw\n").unwrap();
    doctor_cmd(&host, &healthy)
        .env("HOLO_TEST_MOUNTINFO", &ext4_mounts)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "skip  btrfs_nocow  no btrfs mount at or beneath data_dir",
        ));

    // Empty `docker ps` on btrfs must skip without invoking `docker inspect`.
    doctor_cmd(&host, &healthy)
        .env("HOLO_DOCTOR_INSPECT_FAIL_IF_CALLED", "1")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "skip  btrfs_nocow  no managed containers declare btrfs nodatacow directories",
        ));

    // Setup managed container with a btrfs target and a tmpfs-shadowed target.
    let bind = opt.join("plex/config");
    let db = bind.join("Databases");
    let db_file = db.join("library.db");
    fs::create_dir_all(&db).unwrap();
    fs::write(&db_file, "sqlite").unwrap();
    let ps_file = host.path("ps.txt");
    let inspect_file = host.path("inspect.txt");
    let state = host.path("btrfs-state");
    fs::write(&ps_file, "aa11\n").unwrap();
    fs::write(
        &inspect_file,
        format!(
            r#""/plex" [{{"Type":"bind","Source":"{}","Destination":"/config","RW":true}}] {{"/config/tmp":"rw,size=64m"}} "/config/Databases\n/config/tmp/work""#,
            bind.display()
        ),
    )
    .unwrap();
    fs::write(&state, format!("root {}\n", opt.display())).unwrap();

    // Non-+C file + leftover .nocow-old-* -> warn, exit 0.
    fs::create_dir_all(opt.join(".plex.nocow-old-20261201T000000Z")).unwrap();
    doctor_cmd(&host, &healthy)
        .env("HOLO_DOCTOR_PS_FILE", &ps_file)
        .env("HOLO_DOCTOR_INSPECT_FILE", &inspect_file)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("warn  btrfs_nocow  ")
                .and(predicate::str::contains("1 non-+C file(s)"))
                .and(predicate::str::contains(".nocow-old-*"))
                .and(predicate::str::contains("holo system btrfs nocow")),
        );

    // Mark dir & file +C and remove leftover -> ok!
    fs::remove_dir_all(opt.join(".plex.nocow-old-20261201T000000Z")).unwrap();
    {
        let mut f = fs::OpenOptions::new().append(true).open(&state).unwrap();
        for path in [&db, &db_file] {
            let meta = fs::symlink_metadata(path).unwrap();
            writeln!(f, "nocow {}:{}", meta.dev(), meta.ino()).unwrap();
        }
    }
    doctor_cmd(&host, &healthy)
        .env("HOLO_DOCTOR_PS_FILE", &ps_file)
        .env("HOLO_DOCTOR_INSPECT_FILE", &inspect_file)
        .env("HOLO_TEST_BTRFS_NOCOW", &state)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "ok    btrfs_nocow  1 target clean (+C)",
        ));

    // Probe timeout on inspect -> fail, exit 1.
    doctor_cmd(&host, &healthy)
        .env("HOLO_DOCTOR_PS_FILE", &ps_file)
        .env("HOLO_DOCTOR_INSPECT_HANG", "1")
        .env("HOLO_TEST_PROBE_TIMEOUT_MS", "100")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "fail  btrfs_nocow  timed out inspecting managed containers",
        ));
}

#[test]
fn doctor_piped_stdout_closing_early_preserves_failing_exit_code_without_broken_pipe() {
    let host = Host::new();
    let broken = doctor_bin("broken");
    for args in [
        &["system", "doctor"][..],
        &["system", "doctor", "--json"][..],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = host
            .sandbox
            .std_holo(&[&broken])
            .args(args)
            .stdout(writer)
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(1),
            "`holo {}` must preserve failing doctor exit code 1: {stderr}",
            args.join(" ")
        );
        assert!(
            stderr.is_empty(),
            "`holo {}` wrote broken-pipe noise on stderr: {stderr}",
            args.join(" ")
        );
    }
}
