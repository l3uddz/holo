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
        common::write_executable(&root.join("healthy-no-rclone/docker"), HEALTHY_DOCKER);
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
fi
case "$1" in
  version) echo "28.1.0" ;;
  compose) echo "2.35.1" ;;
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

    let env_log = host.path("probe.env");
    doctor_cmd(&host, &bin)
        .env("HOLO_DOCTOR_ENV_LOG", &env_log)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("ok  docker       daemon 28.1.0\n")
                .and(predicate::str::contains("ok  compose      v2.35.1\n"))
                .and(predicate::str::contains("ok  config       "))
                .and(predicate::str::contains("ok  env          "))
                .and(predicate::str::contains("ok  data_dir     "))
                .and(predicate::str::contains("ok  btrfs        "))
                .and(predicate::str::contains("ok  stacks       1 registered\n"))
                .and(predicate::str::contains(
                    "ok  rclone       rclone v1.69.0\n",
                ))
                .and(predicate::str::contains(
                    "ok  credentials  set: CLOUDFLARE_API_TOKEN, TUNNEL_TOKEN\n",
                ))
                .and(predicate::str::contains("cf-super-secret-value").not())
                .and(predicate::str::contains("tunnel-super-secret-value").not()),
        )
        .stderr(
            predicate::str::contains("cf-super-secret-value")
                .not()
                .and(predicate::str::contains("tunnel-super-secret-value").not()),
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
        (&serde_json::json!(true), 9)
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
