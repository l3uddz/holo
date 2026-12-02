//! End-to-end tests of `holo system btrfs status` against a fake sysfs tree
//! and mount table in a temporary folder.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

const GIB: u64 = 1024 * 1024 * 1024;
const UUID: &str = "00000000-0000-4000-8000-000000000001";

/// A host whose `data_dir` is `<tmp>/opt`, mounted from `/dev/loop0`.
struct Host {
    tmp: TempDir,
}

impl Host {
    /// A 256 GiB sparse image with 7 GiB of data chunks (2 GiB used) and
    /// 1 GiB of DUP metadata chunks, with reclaim off.
    fn new() -> Self {
        let host = Self {
            tmp: TempDir::new().unwrap(),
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
        self.tmp.path().canonicalize().unwrap().join(relative)
    }

    /// Writes `relative` inside the filesystem's sysfs folder.
    fn write(&self, relative: &str, contents: &str) {
        let path = self.path("sys/fs/btrfs").join(UUID).join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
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
        Command::new(assert_cmd::cargo::cargo_bin!("holo"))
            .env_clear()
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
