use std::env;
use std::fs::{self, Metadata};
use std::os::unix::fs::{MetadataExt, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::{detail, note};
use holo_sys::btrfs::is_btrfs_magic;
use holo_sys::mountinfo::Mount;
use tracing::{debug, warn};

use crate::manifest::is_timestamp;

const PREFIX: &str = ".holo-snapshot-";

pub(crate) struct Snapshot {
    path: PathBuf,
    delete: bool,
    secrets: Vec<String>,
}

impl Snapshot {
    pub(crate) fn take(config: &Config, password: &str, data: &Path, time: &str) -> Option<Self> {
        let path = data.join(format!("{PREFIX}{time}"));
        let mask = |text: &str| crate::restic::sanitize(config, None, password, text);
        match btrfs([
            "subvolume".as_ref(),
            "snapshot".as_ref(),
            "-r".as_ref(),
            data.as_os_str(),
            path.as_os_str(),
        ]) {
            Ok(stderr) => {
                log_stderr(&stderr, mask);
                let mut secrets: Vec<String> = config
                    .secret_values()
                    .into_iter()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect();
                if !password.is_empty() {
                    secrets.push(password.to_owned());
                }
                Some(Self {
                    path,
                    delete: true,
                    secrets,
                })
            }
            Err(err) => {
                note!(
                    "snapshot failed: {}; stopping per app instead",
                    mask(&format!("{err:#}"))
                );
                None
            }
        }
    }

    pub(crate) fn app_source(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub(crate) fn clean(&mut self) -> Result<()> {
        self.delete = false;
        remove(&self.path, |text| mask_list(&self.secrets, text))
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if self.delete
            && let Err(err) = self.clean()
        {
            warn!("{}", mask_list(&self.secrets, &format!("{err:#}")));
        }
    }
}

fn mask_list(secrets: &[String], text: &str) -> String {
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    holo_config::mask_in_text(text, &refs)
}

pub(crate) struct Host {
    mounts: Vec<Mount>,
    data: PathBuf,
    device: Option<u64>,
    eligible: std::result::Result<(), String>,
}

impl Host {
    pub(crate) fn read(data: &Path) -> Result<Self> {
        let data = crate::manifest::existing_prefix(data)?;
        let mounts = holo_sys::mountinfo::parse(&holo_sys::mountinfo::read()?);
        let info = fs::metadata(&data);
        let device = info.as_ref().ok().map(MetadataExt::dev);
        let eligible = check(&data, &mounts, info.as_ref().ok()).map_err(|err| err.to_string());
        Ok(Self {
            mounts,
            data,
            device,
            eligible,
        })
    }

    pub(crate) fn data(&self) -> &Path {
        &self.data
    }

    pub(crate) fn mounts(&self) -> &[Mount] {
        &self.mounts
    }

    pub(crate) fn is_mount_point(&self, path: &Path) -> bool {
        self.mounts.iter().any(|mount| mount.path == path)
    }

    pub(crate) fn eligible(&self) -> std::result::Result<(), &str> {
        self.eligible.as_ref().copied().map_err(String::as_str)
    }

    pub(crate) fn has_app_root(&self, path: &Path) -> Result<bool> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
        };
        let mounted = self.mounts.iter().any(|mount| mount.path == path);
        let different_device = self.device.is_some_and(|dev| dev != meta.dev());
        let own_subvolume = is_own_btrfs_subvolume(meta.is_dir(), meta.ino(), || {
            Ok(is_btrfs(rustix::fs::statfs(path)?.f_type))
        })?;
        Ok(is_independent_root(
            mounted,
            different_device,
            own_subvolume,
        ))
    }

    pub(crate) fn has_mount_below(&self, path: &Path) -> bool {
        self.mounts
            .iter()
            .any(|mount| mount.path != path && mount.path.starts_with(path))
    }

    pub(crate) fn sweep(&self, config: &Config, password: &str, dry_run: bool) -> Result<()> {
        if !self.data.try_exists()? {
            return Ok(());
        }
        if !fake() && !is_btrfs(rustix::fs::statfs(&self.data)?.f_type) {
            return Ok(());
        }
        for entry in fs::read_dir(&self.data)? {
            let entry = entry?;
            if is_stale(&entry)? {
                sweep_one(config, password, &entry.path(), dry_run)?;
            }
        }
        Ok(())
    }
}

fn sweep_one(config: &Config, password: &str, path: &Path, dry_run: bool) -> Result<()> {
    let available = btrfs_available();
    let mask = |text: &str| crate::restic::sanitize(config, None, password, text);
    let shown = mask(&path.display().to_string());
    if dry_run {
        if available {
            note!("would remove stale snapshot {shown}");
        } else {
            warn!("stale snapshot {shown} requires btrfs on PATH to be removed");
        }
        return Ok(());
    }
    ensure!(available, "stale snapshot {shown} requires btrfs on PATH");
    remove(path, mask)?;
    note!("removed stale snapshot {shown}");
    Ok(())
}

fn is_stale(entry: &fs::DirEntry) -> Result<bool> {
    let name = entry.file_name();
    let stamp = name.as_encoded_bytes().strip_prefix(PREFIX.as_bytes());
    if !stamp.is_some_and(is_timestamp) {
        return Ok(false);
    }
    let meta = fs::symlink_metadata(entry.path())?;
    Ok(meta.is_dir() && (fake() || is_subvolume_root(meta.is_dir(), meta.ino())))
}

const fn is_subvolume_root(is_dir: bool, ino: u64) -> bool {
    is_dir && ino == 256
}

fn is_own_btrfs_subvolume(
    is_dir: bool,
    ino: u64,
    check_btrfs: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if is_subvolume_root(is_dir, ino) {
        check_btrfs()
    } else {
        Ok(false)
    }
}

const fn is_independent_root(mounted: bool, different_device: bool, own_subvolume: bool) -> bool {
    mounted || different_device || own_subvolume
}

fn check(data: &Path, mounts: &[Mount], meta: Option<&Metadata>) -> Result<()> {
    if fake() {
        ensure!(meta.is_some_and(Metadata::is_dir), "data_dir is missing");
        #[cfg(debug_assertions)]
        if env::var_os("HOLO_TEST_MOUNTINFO").is_some() {
            check_mount_option(data, mounts)?;
        }
        return Ok(());
    }
    let stat =
        rustix::fs::statfs(data).context("could not determine the filesystem of data_dir")?;
    ensure!(is_btrfs(stat.f_type), "data_dir is not on btrfs");
    let meta = meta.context("could not inspect data_dir")?;
    ensure!(
        is_subvolume_root(meta.is_dir(), meta.ino()),
        "data_dir is not the root of a btrfs subvolume"
    );
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw(),
        "you do not own data_dir"
    );
    ensure!(btrfs_available(), "btrfs is not on PATH");
    check_mount_option(data, mounts)
}

fn check_mount_option(data: &Path, mounts: &[Mount]) -> Result<()> {
    ensure!(
        mount_allows_delete(data, mounts),
        "the btrfs mount lacks user_subvol_rm_allowed"
    );
    Ok(())
}

fn btrfs_available() -> bool {
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|dir| {
            fs::metadata(dir.join("btrfs"))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

fn mount_allows_delete(data: &Path, mounts: &[Mount]) -> bool {
    holo_sys::mountinfo::containing(mounts, data).is_some_and(|mount| mount.user_delete)
}

fn remove(path: &Path, mask: impl Fn(&str) -> String) -> Result<()> {
    let path_arg = path.as_os_str();
    btrfs([
        "property".as_ref(),
        "set".as_ref(),
        "-ts".as_ref(),
        path_arg,
        "ro".as_ref(),
        "false".as_ref(),
    ])
    .and_then(|property| {
        let deleted = btrfs(["subvolume".as_ref(), "delete".as_ref(), path_arg])?;
        log_stderr(&property, &mask);
        log_stderr(&deleted, &mask);
        Ok(())
    })
    .with_context(|| {
        mask(&format!(
            "could not remove snapshot {}\n  btrfs property set -ts {quoted} ro false\n  btrfs subvolume delete {quoted}",
            path.display(),
            quoted = shell_path(path)
        ))
    })
}

/// btrfs-progs prints this on every `subvolume delete` by a user, even
/// when the delete works, because only root can read the default subvolume.
const DEFAULT_SUBVOLUME_WARNING: &str =
    "WARNING: cannot read default subvolume id: Operation not permitted";

fn log_stderr(stderr: &str, mask: impl Fn(&str) -> String) {
    for line in stderr.lines() {
        if expected(line) {
            debug!("{}", mask(line));
        } else {
            detail!("{}", mask(line));
        }
    }
}

fn expected(line: &str) -> bool {
    line.trim() == DEFAULT_SUBVOLUME_WARNING
}

use holo_sys::fs::shell_path;

fn btrfs(args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) -> Result<String> {
    let output = Command::new("btrfs")
        .args(args)
        .env_remove(crate::repo::EXPECTED_TARGET_ENV)
        .process_group(0)
        .output()
        .context("run btrfs")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "btrfs failed ({}): {}",
        output.status,
        stderr.trim()
    );
    Ok(stderr.into_owned())
}

fn is_btrfs(magic: rustix::fs::FsWord) -> bool {
    is_btrfs_magic(magic)
}

fn fake() -> bool {
    #[cfg(debug_assertions)]
    {
        env::var_os("HOLO_TEST_SNAPSHOT").is_some_and(|value| value == "1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_default_subvolume_warning_is_hidden() {
        assert!(expected(DEFAULT_SUBVOLUME_WARNING));
        assert!(expected(&format!("{DEFAULT_SUBVOLUME_WARNING}\r")));
        assert!(!expected(
            "WARNING: cannot read default subvolume id: No such file"
        ));
        assert!(!expected("ERROR: Could not destroy subvolume/snapshot"));
    }

    #[test]
    fn a_nested_mount_is_an_independent_app_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested");
        fs::create_dir(&path).unwrap();
        let host = Host {
            mounts: vec![Mount {
                path: path.clone(),
                root: PathBuf::from("/"),
                fstype: "btrfs".to_owned(),
                source: PathBuf::from("/dev/example"),
                user_delete: false,
            }],
            data: dir.path().to_path_buf(),
            device: Some(fs::metadata(dir.path()).unwrap().dev()),
            eligible: Ok(()),
        };
        assert!(host.has_app_root(&path).unwrap());
        assert!(!host.has_app_root(dir.path()).unwrap());
    }

    #[test]
    fn snapshot_requires_the_option_on_the_deepest_mount() {
        let mounts = holo_sys::mountinfo::parse(b"1 0 0:1 / / rw,user_subvol_rm_allowed - btrfs /dev/example rw\n2 1 0:2 / /app rw - btrfs /dev/example rw\n3 2 0:3 / /app/data rw - btrfs /dev/example rw,user_subvol_rm_allowed\n");
        assert!(mount_allows_delete(Path::new("/app/data/store"), &mounts));
        assert!(!mount_allows_delete(Path::new("/app/store"), &mounts));
        assert!(mount_allows_delete(Path::new("/appdata"), &mounts));
    }

    #[test]
    fn host_mount_checks_mask_list_and_is_btrfs_cover_boundaries() {
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let child = root.join("nested");
        let file = root.join("regular");
        let dangling = root.join("dangling");
        fs::create_dir(&child).unwrap();
        fs::write(&file, b"x").unwrap();
        std::os::unix::fs::symlink(root.join("no-such-target"), &dangling).unwrap();

        let mounts = vec![
            Mount {
                path: root.clone(),
                root: PathBuf::from("/"),
                fstype: "btrfs".to_owned(),
                source: PathBuf::from("/dev/a"),
                user_delete: true,
            },
            Mount {
                path: child.clone(),
                root: PathBuf::from("/"),
                fstype: "ext4".to_owned(),
                source: PathBuf::from("/dev/b"),
                user_delete: false,
            },
        ];
        let real_dev = fs::metadata(&root).unwrap().dev();
        let host = Host {
            mounts,
            data: root.clone(),
            device: Some(real_dev),
            eligible: Ok(()),
        };
        assert_eq!(host.mounts().len(), 2);
        assert_eq!(
            (
                host.is_mount_point(&child),
                host.is_mount_point(&root.join("other")),
                host.has_mount_below(&root),
                host.has_mount_below(&child),
                host.eligible().is_ok(),
                host.has_app_root(&root.join("absent")).unwrap(),
                host.has_app_root(&dangling).unwrap(),
                host.has_app_root(&file.join("notdir")).is_err(),
            ),
            (true, false, true, false, true, false, false, true)
        );

        let other_dev = Host {
            device: Some(real_dev.wrapping_add(1)),
            ..host
        };
        assert_eq!(
            (
                other_dev.has_app_root(&root).unwrap(),
                check_mount_option(&root, &other_dev.mounts).is_ok(),
                check_mount_option(&child, &other_dev.mounts).is_err(),
            ),
            (true, true, true)
        );
    }

    #[test]
    fn subvolume_and_app_root_predicates_enforce_all_conditions() {
        for (is_dir, ino, expected) in [(true, 256, true), (false, 256, false), (true, 257, false)]
        {
            assert_eq!(is_subvolume_root(is_dir, ino), expected);
        }
        assert_own_btrfs_subvolume_short_circuits();
        for (mounted, diff_dev, own_subvol, expected) in [
            (false, false, false, false),
            (true, false, false, true),
            (false, true, false, true),
            (false, false, true, true),
        ] {
            assert_eq!(is_independent_root(mounted, diff_dev, own_subvol), expected);
        }
    }

    fn assert_own_btrfs_subvolume_short_circuits() {
        assert!(is_own_btrfs_subvolume(true, 256, || Ok(true)).unwrap());
        assert!(!is_own_btrfs_subvolume(true, 256, || Ok(false)).unwrap());
        assert!(
            is_own_btrfs_subvolume(true, 256, || Err(anyhow::anyhow!("statfs failed"))).is_err()
        );
        for (is_dir, ino) in [(false, 256), (true, 257)] {
            assert!(
                !is_own_btrfs_subvolume(is_dir, ino, || {
                    Err(anyhow::anyhow!("must not invoke statfs"))
                })
                .unwrap()
            );
        }
    }

    #[test]
    fn mask_list_and_is_btrfs_cover_secrets_and_magic() {
        assert_eq!(
            mask_list(&["s3cr3t".to_owned()], "err s3cr3t here"),
            "err ******** here"
        );
        assert!(is_btrfs(0x9123_683e));
        assert!(!is_btrfs(0xef53));
    }

    #[test]
    fn snapshot_take_clean_drop_and_btrfs_availability_work_with_fake_btrfs() {
        const PROBE_ENV: &str = "HOLO_TEST_SNAPSHOT_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_snapshot_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(&bin_root.join("btrfs"), FAKE_BTRFS);

        let out = Command::new(&exe)
            .args([
                "--exact",
                "snapshot::tests::snapshot_take_clean_drop_and_btrfs_availability_work_with_fake_btrfs",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    const FAKE_BTRFS: &str = r#"#!/bin/sh
base=""
for a in "$@"; do
  case "$a" in
    */.holo-snapshot-*) base="${a%/.holo-snapshot-*}" ;;
  esac
done
if [ -n "$base" ] && [ -d "$base" ]; then
  printf '%s %s\n' "$1" "$2" >> "$base/btrfs.log"
fi
if [ -n "$base" ] && [ -f "$base/fail" ]; then
  printf 'btrfs boom pw-snap\n' >&2
  exit 1
fi
printf 'WARNING: cannot read default subvolume id: Operation not permitted\nextra pw-snap line\n' >&2
exit 0
"#;

    fn run_snapshot_probe(root: &Path) {
        assert!(!fake());
        let env_path = root.join("env.toml");
        fs::write(&env_path, "API_TOKEN = \"tok-snap\"\nEMPTY_VAR = \"\"\n").unwrap();
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        assert!(btrfs_available());
        assert_eq!(Host::read(&data).unwrap().data(), data);

        // Take + clean + drop (clean disables drop deletion); secrets omit empty values.
        let (snap_opt, logs) = crate::test_support::capture_logs(|| {
            Snapshot::take(&cfg, "pw-snap", &data, "20261220T030000Z")
        });
        let mut snap = snap_opt.unwrap();
        assert_eq!(snap.secrets, ["tok-snap", "pw-snap"]);
        assert!(logs.contains("extra ******** line"), "{logs}");
        assert_eq!(
            snap.app_source("plex"),
            data.join(".holo-snapshot-20261220T030000Z/plex")
        );
        snap.clean().unwrap();
        drop(snap);

        assert_proc_sweep_and_empty_password(&cfg, &data);
        assert_failed_snapshot_masks_secret(&cfg, &data);
        assert_log_stderr_levels();
    }

    fn assert_proc_sweep_and_empty_password(cfg: &Config, data: &Path) {
        let proc_host = Host {
            mounts: Vec::new(),
            data: PathBuf::from("/proc/version"),
            device: None,
            eligible: Err(String::new()),
        };
        proc_host.sweep(cfg, "", false).unwrap();

        let auto = Snapshot::take(cfg, "", data, "20261221T030000Z").unwrap();
        assert_eq!(auto.secrets, ["tok-snap"]);
        drop(auto);

        let ops: Vec<String> = fs::read_to_string(data.join("btrfs.log"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            ops,
            [
                "subvolume snapshot",
                "property set",
                "subvolume delete",
                "subvolume snapshot",
                "property set",
                "subvolume delete",
            ]
        );
    }

    fn assert_failed_snapshot_masks_secret(cfg: &Config, data: &Path) {
        fs::write(data.join("fail"), "").unwrap();
        let (none_snap, fail_logs) = crate::test_support::capture_logs(|| {
            Snapshot::take(cfg, "pw-snap", data, "20261222T030000Z")
        });
        assert!(none_snap.is_none());
        assert!(
            fail_logs.contains("btrfs boom ********") && !fail_logs.contains("pw-snap"),
            "{fail_logs}"
        );
    }

    fn assert_log_stderr_levels() {
        // Direct log_stderr routes the expected warning to DEBUG and other lines to INFO.
        let ((), events) = crate::test_support::capture_log_events(|| {
            log_stderr(
                &format!("{DEFAULT_SUBVOLUME_WARNING}\nvisible pw-snap\n"),
                |s| mask_list(&["pw-snap".to_owned()], s),
            );
        });
        assert!(
            events.iter().any(|(lvl, msg)| {
                *lvl == tracing::Level::DEBUG && msg == DEFAULT_SUBVOLUME_WARNING
            }),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|(lvl, msg)| *lvl == tracing::Level::INFO && msg == "visible ********"),
            "{events:?}"
        );
    }

    #[test]
    fn btrfs_available_requires_executable_regular_file() {
        const PROBE_ENV: &str = "HOLO_TEST_BTRFS_AVAIL_PROBE";
        const EXPECT_ENV: &str = "HOLO_TEST_BTRFS_EXPECT";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let expected = env::var(EXPECT_ENV).unwrap() == "1";
            assert_eq!(btrfs_available(), expected);
            return;
        }
        let exe = env::current_exe().unwrap();
        let cases = [
            ("missing", false),
            ("dir", false),
            ("nonexec", false),
            ("exec", true),
        ];
        for (kind, expected) in cases {
            let bin_dir = crate::test_support::exec_tempdir();
            let btrfs_path = bin_dir.path().join("btrfs");
            match kind {
                "dir" => fs::create_dir(&btrfs_path).unwrap(),
                "nonexec" => {
                    fs::write(&btrfs_path, "#!/bin/sh\n").unwrap();
                    fs::set_permissions(&btrfs_path, fs::Permissions::from_mode(0o644)).unwrap();
                }
                "exec" => {
                    crate::test_support::write_exec_script(&btrfs_path, "#!/bin/sh\nexit 0\n");
                }
                _ => {}
            }
            let out = Command::new(&exe)
                .args([
                    "--exact",
                    "snapshot::tests::btrfs_available_requires_executable_regular_file",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env("PATH", bin_dir.path())
                .env(EXPECT_ENV, if expected { "1" } else { "0" })
                .env(PROBE_ENV, crate::test_support::probe_token())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{kind} failed:\nstdout:\n{stdout}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn fake_snapshot_sweep_and_check_handle_stale_entries_and_dry_run() {
        const PROBE_ENV: &str = "HOLO_TEST_SNAPSHOT_SWEEP_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_sweep_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(
            &bin_root.join("btrfs"),
            "#!/bin/sh\nif [ \"$1\" = \"subvolume\" ] && [ \"$2\" = \"delete\" ]; then rmdir \"$3\" || exit 1; fi\nexit 0\n",
        );

        let out = Command::new(&exe)
            .args([
                "--exact",
                "snapshot::tests::fake_snapshot_sweep_and_check_handle_stale_entries_and_dry_run",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin_root.display()))
            .env("HOLO_TEST_SNAPSHOT", "1")
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(debug_assertions)]
    fn run_sweep_probe(root: &Path) {
        assert!(fake());
        let cfg = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let missing = Host::read(&root.join("absent")).unwrap();
        assert!(missing.eligible().is_err());
        missing.sweep(&cfg, "", false).unwrap();

        let data = root.join("data");
        let stale = data.join(".holo-snapshot-20261201T030000Z");
        let bad_stamp = data.join(".holo-snapshot-not-a-time");
        let stale_file = data.join(".holo-snapshot-20261202T030000Z");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&bad_stamp).unwrap();
        fs::write(&stale_file, b"file").unwrap();

        let host = Host::read(&data).unwrap();
        assert!(host.eligible().is_ok());

        let (dry, dry_logs) = crate::test_support::capture_logs(|| host.sweep(&cfg, "", true));
        dry.unwrap();
        assert!(
            dry_logs.contains("would remove stale snapshot")
                && !dry_logs.contains("20261202T030000Z"),
            "{dry_logs}"
        );
        assert!(stale.exists());

        let (live, live_logs) = crate::test_support::capture_logs(|| host.sweep(&cfg, "", false));
        live.unwrap();
        assert!(
            live_logs.contains("removed stale snapshot") && !live_logs.contains("20261202T030000Z"),
            "{live_logs}"
        );
        assert!(!stale.exists() && bad_stamp.exists() && stale_file.exists());
    }
}
