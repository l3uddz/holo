//! Host backup and the container entry point that backs up and restores app data.

mod apps;
mod bridge;
mod config_snapshot;
mod exclude_walk;
mod extract;
mod helper;
mod inspect;
mod manifest;
mod nocow;
mod notify;
pub mod overview;
mod proc;
mod rclone;
mod remote;
mod repo;
mod restic;
mod restic_helper;
mod restore;
mod restore_post;
mod restore_seed;
mod retention;
mod rules;
mod run;
mod schedule;
mod signals;
mod snapshot;
mod stops;
mod table;
mod xattr;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use holo_config::Config;

pub use crate::nocow::{NocowRequest, run_nocow};
pub use crate::restic::{
    CONFLICTING_VARS as CONFLICTING_RESTIC_VARS, MIN_VERSION as MIN_RESTIC_VERSION,
    parse_version as parse_restic_version,
};
pub use crate::restore::RestoreArgs;
pub use crate::run::Skipped;
pub use crate::signals::Interrupted;

/// Arguments for `holo backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    #[command(subcommand)]
    command: BackupCommand,
}

#[derive(Debug, Subcommand)]
enum BackupCommand {
    /// Back up the config, stacks and app folders.
    Create(CreateArgs),
    /// List backup runs, newest first.
    Ls {
        /// List runs on the backup remote.
        #[arg(long, conflicts_with = "all")]
        remote: bool,
        /// List the remote runs of this host (implies `--remote`).
        #[arg(long, conflicts_with = "all")]
        host: Option<String>,
        /// List local runs and the runs on the backup remote in one list.
        #[arg(long)]
        all: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Copy missing local runs to the remote and apply retention.
    Upload,
    /// Set, remove or show the backup schedule.
    Schedule {
        #[command(subcommand)]
        command: schedule::ScheduleCommand,
    },
    /// Verify repository structure and optionally read pack data.
    Verify {
        /// Verify the remote repository.
        #[arg(long)]
        remote: bool,
        /// Verify this host's remote repository (implies `--remote`).
        #[arg(long)]
        host: Option<String>,
        /// Read and verify all pack data in the repository.
        #[arg(long, conflicts_with = "read_data_subset")]
        read_data: bool,
        /// Read and verify a subset of pack data (e.g. `5%` or `1/10`).
        #[arg(long, value_name = "SPEC")]
        read_data_subset: Option<String>,
    },
    /// Reclaim unreferenced data in the active backup repository.
    Prune {
        /// Prune the remote repository.
        #[arg(long)]
        remote: bool,
        /// Maximum unused data allowed before repacking (default `5%`).
        #[arg(long, default_value = "5%", value_name = "SPEC")]
        max_unused: String,
        /// Show what pruning would do without modifying the repository.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show details of a backup run from its manifest.
    Show {
        /// Run timestamp (`YYYYMMDDTHHMMSSZ`) or `latest`.
        #[arg(default_value = "latest")]
        run: String,
        /// Inspect a run in the remote repository.
        #[arg(long)]
        remote: bool,
        /// Inspect a run of this host on the remote (implies `--remote`).
        #[arg(long)]
        host: Option<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a backup run from the active repository and prune unreferenced data.
    Rm {
        /// Run timestamp (`YYYYMMDDTHHMMSSZ`).
        run: String,
        /// Remove the run from the remote repository.
        #[arg(long)]
        remote: bool,
    },
}

#[derive(Debug, Args)]
struct CreateArgs {
    /// Services to back up, as name or stack/name. Defaults to every service.
    #[arg(value_name = "ADDRESS")]
    addresses: Vec<String>,
    /// Read live data without stopping containers or taking a snapshot.
    #[arg(long)]
    live: bool,
    /// Plan a backup without making a run or stopping containers.
    #[arg(long)]
    dry_run: bool,
    #[arg(long, hide = true)]
    scheduled: bool,
    /// Exclude a path using a gitignore pattern. Repeat for more patterns.
    #[arg(long, value_name = "PATTERN")]
    exclude: Vec<String>,
}

/// Arguments for holo's internal container entry point.
#[derive(Debug, Args)]
pub struct HelperArgs {
    #[command(subcommand)]
    command: HelperCommand,
}

#[derive(Debug, Subcommand)]
enum HelperCommand {
    Exchange {
        stage: PathBuf,
        live: PathBuf,
        old: PathBuf,
    },
    Remove {
        path: PathBuf,
    },
    RemoveEmpty {
        path: PathBuf,
    },
    ResticBackup,
    ResticRestore,
    ResticBridge {
        socket: PathBuf,
        sentinel: String,
    },
    NocowScan {
        bind_source: PathBuf,
        target: PathBuf,
    },
    NocowCopy {
        bind_source: PathBuf,
        live: PathBuf,
        stage: PathBuf,
    },
    NocowSwap {
        bind_source: PathBuf,
        live: PathBuf,
        stage: PathBuf,
        old_slot: PathBuf,
        time: String,
        fingerprint: String,
    },
}

/// Runs a backup command.
///
/// # Errors
///
/// Returns an error when the requested operation cannot finish.
pub fn run_backup(args: &BackupArgs, config: &Config, version: &str) -> Result<ExitCode> {
    let _mask_guard = register_log_secrets(config);
    let res = match &args.command {
        BackupCommand::Create(args) => run::create(config, version, args),
        BackupCommand::Ls {
            remote,
            host,
            all,
            json,
        } => remote::ls_cmd(config, *remote, host.as_deref(), *all, *json),
        BackupCommand::Upload => remote::upload(config),
        BackupCommand::Schedule { command } => schedule::run(config, command),
        BackupCommand::Verify {
            remote,
            host,
            read_data,
            read_data_subset,
        } => remote::verify_cmd(
            config,
            *remote,
            host.as_deref(),
            *read_data,
            read_data_subset.as_deref(),
        ),
        BackupCommand::Prune {
            remote,
            max_unused,
            dry_run,
        } => remote::prune_cmd(config, *remote, max_unused, *dry_run),
        BackupCommand::Show {
            run,
            remote,
            host,
            json,
        } => inspect::show(config, run, *remote, host.as_deref(), *json),
        BackupCommand::Rm { run, remote } => inspect::rm(config, run, *remote),
    };
    mask_command_error(res)
}

/// Restores host settings, stacks or app data from a backup run.
///
/// # Errors
///
/// Returns an error when the run, its snapshots, or a restore operation fails.
pub fn run_restore(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    let _mask_guard = register_log_secrets(config);
    mask_command_error(restore::run(args, config))
}

fn register_log_secrets(config: &Config) -> holo_log::SecretMaskGuard {
    let mut secrets: Vec<String> = config
        .secret_values()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if let Ok(pw) = std::env::var("RESTIC_PASSWORD")
        && !pw.is_empty()
    {
        secrets.push(pw);
    }
    holo_log::mask_secrets(secrets)
}

pub(crate) fn mask_command_error<T>(res: Result<T>) -> Result<T> {
    res.map_err(|err| {
        if err.is::<Skipped>() {
            return err;
        }
        match err.downcast::<Interrupted>() {
            Ok(mut interrupted) => {
                interrupted.mask_failure(holo_log::mask_text);
                interrupted.into()
            }
            Err(other) => anyhow::anyhow!("{}", holo_log::mask_text(&format!("{other:#}"))),
        }
    })
}

/// Runs an operation in the backup helper without loading host preferences.
///
/// # Errors
///
/// Returns an error when the helper cannot finish its operation.
pub fn run_helper(args: HelperArgs) -> Result<ExitCode> {
    match args.command {
        HelperCommand::Exchange { stage, live, old } => extract::exchange(&stage, &live, &old)?,
        HelperCommand::Remove { path } => extract::remove(&path)?,
        HelperCommand::RemoveEmpty { path } => restore_post::remove_empty_wrapper(&path)?,
        HelperCommand::ResticBackup => return restic_helper::run_backup(),
        HelperCommand::ResticRestore => return restic_helper::run_restore(),
        HelperCommand::ResticBridge { socket, sentinel } => bridge::run_client(&socket, &sentinel)?,
        HelperCommand::NocowScan {
            bind_source,
            target,
        } => write_helper_result(&nocow::scan_target(&bind_source, &target)?)?,
        HelperCommand::NocowCopy {
            bind_source,
            live,
            stage,
        } => write_helper_result(&nocow::copy_target(
            &bind_source,
            &live,
            &stage,
            &mut std::io::stdout().lock(),
        )?)?,
        HelperCommand::NocowSwap {
            bind_source,
            live,
            stage,
            old_slot,
            time,
            fingerprint,
        } => run_nocow_swap(&bind_source, &live, &stage, &old_slot, &time, &fingerprint)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn write_helper_result(value: &impl serde::Serialize) -> Result<()> {
    writeln!(
        std::io::stderr().lock(),
        "{}{}",
        helper::RESULT_PREFIX,
        serde_json::to_string(value)?
    )?;
    Ok(())
}

fn run_nocow_swap(
    bind_source: &std::path::Path,
    live: &std::path::Path,
    stage: &std::path::Path,
    old_slot: &std::path::Path,
    time: &str,
    fingerprint: &str,
) -> Result<()> {
    match nocow::swap_target(bind_source, live, stage, old_slot, time, fingerprint) {
        Ok(result) => write_helper_result(&result),
        Err(nocow::SwapError::PreExchange(err)) => {
            writeln!(
                std::io::stderr().lock(),
                "{}{err:#}",
                helper::PRE_EXCHANGE_PREFIX
            )?;
            Err(err)
        }
        Err(nocow::SwapError::PostExchange(err)) => Err(err),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::ffi::OsStr;
    use std::io::Write as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Temporary directory beside the test binary, guaranteed executable even
    /// when `TMPDIR` is mounted `noexec`.
    pub(crate) fn exec_tempdir() -> tempfile::TempDir {
        let exe = std::env::current_exe().unwrap();
        tempfile::tempdir_in(exe.parent().unwrap()).unwrap()
    }

    /// Temporary directory under `/tmp` so paths never inherit whitespace from
    /// a caller's `TMPDIR` (which `Config` validation rejects).
    pub(crate) fn clean_tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in("/tmp").unwrap()
    }

    /// Token identifying a subprocess probe spawned by the current test binary.
    pub(crate) fn probe_token() -> String {
        std::process::id().to_string()
    }

    /// Returns `true` only when `env_name` matches this process's parent PID
    /// AND the parent process runs the same executable as this test binary,
    /// preventing an inherited env var (even set to the runner's PID) from
    /// bypassing probe isolation.
    pub(crate) fn is_probe_child(env_name: &str) -> bool {
        let Some(ppid) = rustix::process::getppid() else {
            return false;
        };
        let raw_ppid = ppid.as_raw_nonzero().get();
        let expected = raw_ppid.to_string();
        if std::env::var_os(env_name).as_deref() != Some(OsStr::new(&expected)) {
            return false;
        }
        let Ok(self_exe) = std::fs::read_link("/proc/self/exe") else {
            return false;
        };
        let Ok(parent_exe) = std::fs::read_link(format!("/proc/{raw_ppid}/exe")) else {
            return false;
        };
        self_exe == parent_exe
    }

    /// Sets a shared stop flag on drop so background test listener threads
    /// always exit even if the test child fails or panics early.
    pub(crate) struct StopOnDrop(pub(crate) std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Captures all `tracing` events with their severity level while
    /// `operation` runs.
    pub(crate) fn capture_log_events<T>(
        operation: impl FnOnce() -> T,
    ) -> (T, Vec<(tracing::Level, String)>) {
        use std::fmt::{self, Write as _};
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Level, Metadata, Subscriber};

        struct Msg(String);
        impl Visit for Msg {
            fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
                if field.name() == "message" {
                    let _ = write!(self.0, "{value:?}");
                }
            }
            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "message" {
                    self.0.push_str(value);
                }
            }
        }
        struct Collect(Arc<Mutex<Vec<(Level, String)>>>);
        impl Subscriber for Collect {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &Event<'_>) {
                let mut msg = Msg(String::new());
                event.record(&mut msg);
                self.0
                    .lock()
                    .unwrap()
                    .push((*event.metadata().level(), msg.0));
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }

        let entries = Arc::new(Mutex::new(Vec::new()));
        let sub = Collect(Arc::clone(&entries));
        let value = tracing::subscriber::with_default(sub, operation);
        let events = entries.lock().unwrap().clone();
        (value, events)
    }

    /// Captures all `tracing` event messages emitted while `operation` runs.
    /// Use inside a `--test-threads=1` probe process when other unit tests may
    /// execute the same callsites concurrently without a subscriber.
    pub(crate) fn capture_logs<T>(operation: impl FnOnce() -> T) -> (T, String) {
        let (value, events) = capture_log_events(operation);
        let text = events
            .into_iter()
            .map(|(_, msg)| msg)
            .collect::<Vec<_>>()
            .join("\n");
        (value, text)
    }

    /// Writes an executable shell script at `path` inside a short-lived child
    /// process and reaps it before returning, so no sibling test thread can
    /// inherit an open write descriptor and hit `ETXTBSY`.
    pub(crate) fn write_exec_script(path: &Path, body: &str) {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "umask 022 && cat > \"$1\" && chmod 0755 -- \"$1\"",
                "--",
            ])
            .arg(path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "write_exec_script({}) failed: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use clap::Parser as _;

    use super::*;

    #[derive(clap::Parser)]
    struct TestBackupCli {
        #[command(flatten)]
        args: BackupArgs,
    }

    #[derive(clap::Parser)]
    struct TestRestoreCli {
        #[command(flatten)]
        args: RestoreArgs,
    }

    #[test]
    fn run_helper_executes_filesystem_commands_and_rejects_bad_bridge_sentinel() {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join("stage");
        let live = dir.path().join("live");
        let old = dir.path().join("old");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("f"), "hello").unwrap();

        let code = run_helper(HelperArgs {
            command: HelperCommand::Exchange {
                stage: stage.clone(),
                live: live.clone(),
                old,
            },
        })
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(fs::read_to_string(live.join("f")).unwrap(), "hello");

        let wrap = dir.path().join("wrap");
        fs::create_dir_all(wrap.join("apps")).unwrap();
        assert_eq!(
            run_helper(HelperArgs {
                command: HelperCommand::RemoveEmpty { path: wrap.clone() },
            })
            .unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!wrap.exists());

        assert_eq!(
            run_helper(HelperArgs {
                command: HelperCommand::Remove { path: live.clone() },
            })
            .unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!live.exists());

        assert!(
            run_helper(HelperArgs {
                command: HelperCommand::ResticBridge {
                    socket: dir.path().join("missing.sock"),
                    sentinel: "wrong".into(),
                },
            })
            .is_err()
        );
    }

    const FAKE_LIB_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
repo=""
target=""
prev=""
cmd=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  if [ "$prev" = "--target" ]; then target="$a"; fi
  case "$a" in
    cat|snapshots|dump|ls|restore|stats) cmd="$a" ;;
  esac
  prev="$a"
done
bak="${repo%/repo}"
dump_file() {
  while IFS= read -r line || [ -n "$line" ]; do
    printf '%s\n' "$line"
  done < "$1"
}
case "$cmd" in
  cat) printf '{"version":2,"id":"lib-id"}\n'; exit 0 ;;
  stats) printf '{"total_size":0}\n'; exit 0 ;;
  snapshots)
    printf '[{"id":"c1","hostname":"box1","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
    exit 0
    ;;
  ls) printf '{"message_type":"node","path":"/config/config.toml","type":"file"}\n'; exit 0 ;;
  dump)
    for a in "$@"; do
      if [ "$a" = "/manifest.toml" ]; then dump_file "$bak/manifest.toml"; exit 0; fi
    done
    exit 1
    ;;
  restore)
    /bin/mkdir -p "$target/config"
    dump_file "$bak/manifest.toml" > "$target/manifest.toml"
    dump_file "$bak/archived-config.toml" > "$target/config/config.toml"
    exit 0
    ;;
esac
exit 1
"#;

    #[test]
    fn run_backup_run_restore_and_register_log_secrets_work() {
        const PROBE_ENV: &str = "HOLO_TEST_LIB_PROBE";
        if test_support::is_probe_child(PROBE_ENV) {
            let tmp = test_support::clean_tempdir();
            run_lib_probe(&tmp.path().canonicalize().unwrap());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        test_support::write_exec_script(&bin_root.join("restic"), FAKE_LIB_RESTIC);
        let cache_dir = test_support::clean_tempdir();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "tests::run_backup_run_restore_and_register_log_secrets_work",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", cache_dir.path())
            .env("RESTIC_PASSWORD", "pw-lib")
            .env(PROBE_ENV, test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.contains(&format!("{}{{\"ok\":true}}", helper::RESULT_PREFIX)),
            "{stderr}"
        );
        assert!(stderr.contains(helper::PRE_EXCHANGE_PREFIX), "{stderr}");
    }

    fn run_lib_probe(root: &Path) {
        let bak = root.join("bak");
        let data = root.join("data");
        fs::create_dir_all(bak.join("repo")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(bak.join("repo/config"), "{}").unwrap();
        fs::write(root.join("env.toml"), "API_KEY = \"env-secret\"\n").unwrap();
        let cfg_text = format!(
            "hostname = \"box1\"\ndata_dir = {:?}\nbackup_dir = {:?}\nbackup_keep_local = \"1\"\n",
            data.display().to_string(),
            bak.display().to_string(),
        );
        fs::write(root.join("config.toml"), &cfg_text).unwrap();
        fs::write(bak.join("archived-config.toml"), &cfg_text).unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |_| None).unwrap();

        let manifest = manifest::Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "box1".into(),
            data_dir: data,
            stacks_dir: None,
            default_stacks_dir: true,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: vec![manifest::Archive::new(
                manifest::Kind::Config,
                "holo".into(),
                None,
                "live",
            )],
        };
        fs::write(
            bak.join("manifest.toml"),
            toml::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // Non-empty RESTIC_PASSWORD is registered and masked.
        let guard = register_log_secrets(&cfg);
        assert_eq!(
            holo_log::mask_text("env-secret pw-lib"),
            "******** ********"
        );
        drop(guard);

        // write_helper_result emits RESULT_PREFIX + JSON to stderr.
        write_helper_result(&serde_json::json!({"ok": true})).unwrap();

        let ls_cli = TestBackupCli::parse_from(["holo", "ls"]);
        assert_eq!(
            run_backup(&ls_cli.args, &cfg, "0.32.0").unwrap(),
            ExitCode::SUCCESS
        );
        let rm_cli = TestBackupCli::parse_from(["holo", "rm", "not-a-timestamp"]);
        assert!(run_backup(&rm_cli.args, &cfg, "0.32.0").is_err());

        let restore_dry = TestRestoreCli::parse_from(["holo", "latest", "--config", "--dry-run"]);
        assert_eq!(
            run_restore(&restore_dry.args, &cfg).unwrap(),
            ExitCode::SUCCESS
        );
        let restore_bad = TestRestoreCli::parse_from(["holo", "not-a-timestamp"]);
        assert!(run_restore(&restore_bad.args, &cfg).is_err());

        assert!(
            run_nocow_swap(
                root,
                &root.join("missing-live"),
                &root.join("missing-stage"),
                &root.join("old"),
                "20261220T030000Z",
                "fp",
            )
            .is_err()
        );
    }
}
