//! Entry point, dry-run preview, pre-flight safeguards, and local free-space
//! checks for `holo backup create`.

mod backup_run;
pub(crate) mod maintenance;
pub(crate) mod state;
mod verify;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{detail, note, size};
use tracing::warn;

use self::backup_run::{BackupMode, BackupRun, mode_for};
use self::maintenance::{MaintainParams, maintain};
use self::state::HostState;
use crate::CreateArgs;
use crate::apps::Plan;
use crate::helper;
use crate::manifest::{self, Manifest, Status};
use crate::notify::Notification;
use crate::rclone;
use crate::repo::{self, GroupedRun, RepoTarget};
use crate::restic::Restic;
use crate::retention::{self, RemotePolicy};
use crate::signals::Interrupt;
use crate::snapshot::Host;
use crate::stops::{self, Containers};

pub(crate) use self::state::{check_state_path, state_path};

pub(crate) fn create(config: &Config, version: &str, args: &CreateArgs) -> Result<ExitCode> {
    let request = Create {
        config,
        version,
        args,
    };
    if args.dry_run {
        return request.run_dry_run();
    }

    let interrupt = Interrupt::new(config);
    let mut notification = if args.scheduled {
        Notification::scheduled(config)
    } else {
        None
    };
    let outcome = match interrupt {
        Ok(ref interrupt) => request.run_backup(interrupt, notification.as_mut()),
        Err(err) => Err(err),
    };
    if let Some(notification) = notification {
        notification.finish(&outcome);
    }
    outcome
}

struct Create<'a> {
    config: &'a Config,
    version: &'a str,
    args: &'a CreateArgs,
}

impl Create<'_> {
    fn validate_policy(&self) -> Result<()> {
        let keep_local = repo::keep_local_count(self.config)?;
        if keep_local == 0 {
            ensure!(
                self.config.get(Key::BackupRemote).is_some(),
                "backup_keep_local is 0, which requires backup_remote to be set. Set backup_remote, or raise backup_keep_local to at least 1"
            );
            check_state_path(self.config)?;
        }
        if self.config.get(Key::BackupRemote).is_some() {
            let _ = RemotePolicy::from_config(self.config)?;
            let _ = retention::load_timezone(self.config.get(Key::Timezone))?;
        }
        if self.args.scheduled {
            verify::validate_scheduled_policy(self.config)?;
        }
        Ok(())
    }

    fn run_dry_run(&self) -> Result<ExitCode> {
        self.validate_policy()?;
        let restic = Restic::prepare(self.config, repo::cache_dir(), None, None)?.with_no_cache();
        restic.ensure_static()?;
        let password = restic.password();
        let mask = |err: anyhow::Error| {
            anyhow::anyhow!(
                "{}",
                crate::restic::sanitize(self.config, None, password, &format!("{err:#}"))
            )
        };
        let host_name = manifest::host_name(self.config)?;
        let (target, leftover) = repo::select_active(self.config, &host_name, false, false)?;
        warn_leftover_local(self.config, leftover.as_deref());
        let local_groups = read_local_groups_if_present(&restic, self.config, &target, None)?;
        if let Some(msg) = missing_config_message(
            &restic,
            self.config,
            &target,
            &local_groups,
            &host_name,
            None,
        )? {
            warn!(
                "the run would fail: {}",
                crate::restic::sanitize(self.config, None, password, &msg)
            );
            return Ok(ExitCode::SUCCESS);
        }
        let _lock = BackupLock::take(self.config.path())?;
        let host = prepare(self.config, password, true).map_err(mask)?;
        let base = if target.is_remote() {
            None
        } else {
            Some(manifest::backup_dir(self.config).map_err(mask)?)
        };
        let plan = Plan::load(
            self.config,
            password,
            host.data(),
            &self.args.addresses,
            &self.args.exclude,
        )?;
        preview(
            &restic,
            self.config,
            self.version,
            password,
            &target,
            base.as_deref(),
            &local_groups,
            plan,
            &host,
            self.args.live,
        )
    }

    fn run_backup(
        &self,
        interrupt: &Interrupt,
        mut notification: Option<&mut Notification>,
    ) -> Result<ExitCode> {
        let setup = self.prepare_backup_setup(interrupt)?;
        let runner = BackupRun {
            config: self.config,
            host: &setup.host,
            target: &setup.target,
            restic: &setup.restic,
            existing_runs: &setup.existing_runs,
            temp_dir: &setup.temp_dir,
            live: self.args.live,
            interrupt,
        };
        let outcome = runner.execute(
            &setup.staged,
            setup.manifest,
            &setup.resolved,
            notification.as_deref_mut(),
        );
        self.finish_backup_outcome(
            &setup.target,
            &setup.restic,
            setup.base.as_deref(),
            setup.was_pending,
            outcome,
            interrupt,
            notification,
        )
    }

    fn prepare_backup_setup(&self, interrupt: &Interrupt) -> Result<BackupSetup> {
        let lock = self.recover_pending_stops(interrupt)?;
        interrupt.finish("backup", self.validate_policy())?;
        let host_name = interrupt.finish("backup", manifest::host_name(self.config))?;
        let (target, leftover) = interrupt.finish(
            "backup",
            repo::select_active(self.config, &host_name, false, false),
        )?;
        warn_leftover_local(self.config, leftover.as_deref());
        let restic = self.prepare_backup_restic(&target, interrupt)?;
        let (restic, locked_temp) = if lock.is_some() {
            let temp = interrupt.finish("backup", backup_run::prepare_temp_root())?;
            (restic.with_temp_dir(temp.clone()), Some(temp))
        } else {
            (restic, None)
        };
        let local_groups = self.check_missing_config(&restic, &target, &host_name, interrupt)?;
        let lock = match lock {
            Some(lock) => lock,
            None => BackupLock::take(self.config.path())?,
        };
        let (restic, temp_dir) = if let Some(temp) = locked_temp {
            (restic, temp)
        } else {
            let temp = interrupt.finish("backup", backup_run::prepare_temp_root())?;
            (restic.with_temp_dir(temp.clone()), temp)
        };
        let restic = self.prepare_backup_cache(restic);
        let (host, base, staged, manifest, resolved) =
            self.load_and_verify_plan(&restic, &target, &local_groups, interrupt)?;
        let existing_runs =
            self.prepare_target_repo(&restic, &target, &host_name, &manifest.time, interrupt)?;
        let was_pending = interrupt.finish(
            "backup",
            state::mark_prune_pending(self.config, target.is_remote()),
        )?;
        Ok(BackupSetup {
            _lock: lock,
            host,
            base,
            staged,
            target,
            restic,
            manifest,
            resolved,
            existing_runs,
            temp_dir,
            was_pending,
        })
    }

    fn prepare_backup_cache(&self, restic: Restic) -> Restic {
        match crate::restic::ensure_private_dir(restic.cache_dir()) {
            Ok(()) => restic,
            Err(err) => {
                warn!(
                    "persistent Restic cache unavailable, falling back to --no-cache: {}",
                    crate::restic::sanitize(
                        self.config,
                        None,
                        restic.password(),
                        &format!("{err:#}")
                    )
                );
                restic.with_no_cache()
            }
        }
    }

    fn recover_pending_stops(&self, interrupt: &Interrupt) -> Result<Option<BackupLock>> {
        if !stops::pending(self.config) {
            return Ok(None);
        }
        let lock = BackupLock::take(self.config.path())?;
        interrupt.finish("backup", stops::recover(self.config))?;
        Ok(Some(lock))
    }

    fn prepare_backup_restic(&self, target: &RepoTarget, interrupt: &Interrupt) -> Result<Restic> {
        if target.is_remote() {
            interrupt.finish("backup", crate::remote::ensure_rclone_on_path())?;
        }
        let chunk_size = if self.config.get(Key::BackupRemote).is_some() {
            interrupt.finish("backup", rclone::drive_chunk_size(self.config, interrupt))?
        } else {
            None
        };
        let restic = interrupt.finish(
            "backup",
            Restic::prepare(self.config, repo::cache_dir(), chunk_size, None),
        )?;
        interrupt.finish("backup", restic.ensure_static())?;
        let exe = interrupt.finish("backup", current_holo_exe())?;
        interrupt.finish("backup", crate::restic::ensure_static_elf(&exe, "holo"))?;
        Ok(restic)
    }

    fn check_missing_config(
        &self,
        restic: &Restic,
        target: &RepoTarget,
        host_name: &str,
        interrupt: &Interrupt,
    ) -> Result<Vec<GroupedRun>> {
        let local_groups = interrupt.finish(
            "backup",
            read_local_groups_if_present(restic, self.config, target, Some(interrupt)),
        )?;
        if let Some(msg) = interrupt.finish(
            "backup",
            missing_config_message(
                restic,
                self.config,
                target,
                &local_groups,
                host_name,
                Some(interrupt),
            ),
        )? {
            anyhow::bail!(
                "{}",
                crate::restic::sanitize(self.config, None, restic.password(), &msg)
            );
        }
        Ok(local_groups)
    }

    fn load_and_verify_plan(
        &self,
        restic: &Restic,
        target: &RepoTarget,
        local_groups: &[GroupedRun],
        interrupt: &Interrupt,
    ) -> Result<(
        Host,
        Option<PathBuf>,
        crate::config_snapshot::StagedConfig,
        Manifest,
        crate::apps::Resolved,
    )> {
        let password = restic.password();
        let mask_err = |err: anyhow::Error| {
            anyhow::anyhow!(
                "{}",
                crate::restic::sanitize(self.config, None, password, &format!("{err:#}"))
            )
        };
        let host = interrupt.finish(
            "backup",
            prepare(self.config, password, false).map_err(mask_err),
        )?;
        let base = if target.is_remote() {
            None
        } else {
            Some(interrupt.finish(
                "backup",
                manifest::backup_dir(self.config).map_err(mask_err),
            )?)
        };
        if let Some(base) = base.as_deref() {
            interrupt.finish("backup", check_local_free_space(self.config, base))?;
        }
        // Stage config and registered stacks BEFORE `Plan::load` and Compose
        // planning read stack roots or create temporary generated Compose files,
        // so stack root, subdirectory, symlink, and file atime/mtime stay exact.
        let staged = interrupt.finish(
            "backup",
            crate::config_snapshot::stage(self.config, password).map_err(mask_err),
        )?;
        let plan = interrupt.finish(
            "backup",
            Plan::load(
                self.config,
                password,
                host.data(),
                &self.args.addresses,
                &self.args.exclude,
            ),
        )?;
        let time = interrupt.finish("backup", manifest::now())?;
        let mut manifest =
            interrupt.finish("backup", Manifest::new(self.config, self.version, time))?;
        let resolved =
            interrupt.finish("backup", plan.resolve(self.config, password, &mut manifest))?;
        if resolved.apps.is_empty() && !resolved.missing.is_empty() {
            let prior = interrupt.finish(
                "backup",
                prior_host_state(
                    restic,
                    self.config,
                    target,
                    local_groups,
                    &manifest.host,
                    Some(interrupt),
                )
                .map_err(mask_err),
            )?;
            interrupt.finish(
                "backup",
                prior
                    .check_app_data(&resolved, &manifest.data_dir)
                    .map_err(mask_err),
            )?;
        }
        if let Some(base) = base.as_deref()
            && !base.exists()
        {
            interrupt.finish(
                "backup",
                manifest::create_backup_dir(base).map_err(mask_err),
            )?;
        }
        Ok((host, base, staged, manifest, resolved))
    }

    fn prepare_target_repo(
        &self,
        restic: &Restic,
        target: &RepoTarget,
        host_name: &str,
        time: &str,
        interrupt: &Interrupt,
    ) -> Result<Vec<GroupedRun>> {
        let align_from = if !target.is_remote() && self.config.get(Key::BackupRemote).is_some() {
            repo::remote_repo(self.config, host_name).ok()
        } else {
            None
        };
        interrupt.finish(
            "backup",
            repo::ensure_initialized(restic, self.config, target, align_from.as_ref(), interrupt),
        )?;
        interrupt.finish(
            "backup",
            restic.preflight_locks(self.config, &target.restic_arg(), interrupt),
        )?;
        let existing_runs = interrupt.finish(
            "backup",
            restic
                .snapshots(self.config, &target.restic_arg(), Some(interrupt), None)
                .map(|s| repo::group_snapshots(s.unwrap_or_default())),
        )?;
        interrupt.finish(
            "backup",
            ensure_unique_run_time(&existing_runs, host_name, time),
        )?;
        Ok(existing_runs)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_backup_outcome(
        &self,
        target: &RepoTarget,
        restic: &Restic,
        base: Option<&Path>,
        was_pending: bool,
        outcome: Result<backup_run::RunOutcome>,
        interrupt: &Interrupt,
        notification: Option<&mut Notification>,
    ) -> Result<ExitCode> {
        let done = match outcome {
            Ok(done) => done,
            Err(err) => return interrupt.finish("backup", Err(err)),
        };
        if target.is_remote() && done.manifest.healthy() {
            let apps: Vec<String> = done
                .manifest
                .archives
                .iter()
                .filter(|a| a.kind == manifest::Kind::App)
                .map(|a| a.name.clone())
                .collect();
            state::save_host_healthy(
                self.config,
                &done.manifest.host,
                done.manifest.time.clone(),
                !done.manifest.stacks.is_empty(),
                apps,
            );
        }
        let params = MaintainParams {
            config: self.config,
            restic,
            host: &done.manifest.host,
            target,
            was_pending,
            had_failed_or_rewritten: done.had_failed_or_rewritten,
            interrupt,
        };
        let mut summary = notification.map(|n| &mut n.summary);
        let maint = maintain(&params, summary.as_deref_mut());
        if let Some(base) = base
            && let Some(sum) = summary.as_deref_mut()
        {
            sum.free = manifest::free_space(base).ok();
        }
        let maint_failed = if target.is_remote() || self.config.get(Key::BackupRemote).is_some() {
            interrupt.finish_upload(maint)?
        } else {
            interrupt.finish("backup", maint)?
        };
        let mut failed = done.app_failed || maint_failed;
        if self.args.scheduled && !failed {
            failed |= self.run_scheduled_verify(
                target,
                restic,
                &done.manifest.host,
                &done.manifest.time,
                interrupt,
                summary,
            )?;
        }
        let code = ExitCode::from(u8::from(failed));
        if code == ExitCode::SUCCESS {
            restic.cleanup_cache(self.config, interrupt);
        }
        Ok(code)
    }

    fn run_scheduled_verify(
        &self,
        target: &RepoTarget,
        restic: &Restic,
        host: &str,
        run_time: &str,
        interrupt: &Interrupt,
        summary: Option<&mut crate::notify::Summary>,
    ) -> Result<bool> {
        let remote_owned = if target.is_remote() || self.config.get(Key::BackupRemote).is_none() {
            None
        } else {
            Some(repo::remote_repo(self.config, host)?)
        };
        let (local_target, remote_target) = if target.is_remote() {
            (None, Some(target))
        } else {
            (Some(target), remote_owned.as_ref())
        };
        verify::run_scheduled(
            &verify::VerifyParams {
                config: self.config,
                restic,
                host,
                run_time,
                local_target,
                remote_target,
                interrupt,
            },
            summary,
        )
    }
}

struct BackupSetup {
    _lock: BackupLock,
    host: Host,
    base: Option<PathBuf>,
    staged: crate::config_snapshot::StagedConfig,
    target: RepoTarget,
    restic: Restic,
    manifest: Manifest,
    resolved: crate::apps::Resolved,
    existing_runs: Vec<GroupedRun>,
    temp_dir: PathBuf,
    was_pending: bool,
}

pub(crate) fn prepare(config: &Config, password: &str, dry_run: bool) -> Result<Host> {
    if !dry_run {
        stops::recover(config)?;
        helper::sweep(config)?;
    }
    let host = Host::read(&config.data_dir())?;
    host.sweep(config, password, dry_run)?;
    Ok(host)
}

fn current_holo_exe() -> Result<PathBuf> {
    std::env::current_exe()?
        .canonicalize()
        .context("find the holo executable")
}

pub(crate) fn warn_leftover_local(config: &Config, leftover: Option<&Path>) {
    if let Some(path) = leftover {
        let env_pass = std::env::var("RESTIC_PASSWORD").unwrap_or_default();
        let masked = crate::restic::sanitize(config, None, &env_pass, &path.display().to_string());
        warn!(
            "backup_keep_local is 0 so the remote repository is active, but a leftover local \
             repository still exists at {masked}; inspect it with `--repo` or remove it when no longer needed"
        );
    }
}

fn read_local_groups_if_present(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<GroupedRun>> {
    let Some(local_path) = target.local_path() else {
        return Ok(Vec::new());
    };
    let config_file = local_path.join("config");
    let exists = config_file.try_exists().with_context(|| {
        format!(
            "inspect backup repository {}",
            crate::restic::sanitize(
                config,
                None,
                restic.password(),
                &local_path.display().to_string()
            )
        )
    })?;
    if !exists {
        return Ok(Vec::new());
    }
    let snaps = restic
        .snapshots(config, &target.restic_arg(), interrupt, None)?
        .unwrap_or_default();
    Ok(repo::group_snapshots(snaps))
}

fn missing_config_message(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    local_groups: &[GroupedRun],
    host: &str,
    interrupt: Option<&Interrupt>,
) -> Result<Option<String>> {
    let path = config.path();
    if path.try_exists().with_context(|| {
        format!(
            "check the config file {}",
            crate::restic::sanitize(config, None, restic.password(), &path.display().to_string())
        )
    })? {
        return Ok(None);
    }
    let prior_run = if target.is_remote() {
        let cached = state::read_host(config, host);
        cached.run.filter(|_| cached.stacks)
    } else {
        verified_newest_complete_run(restic, config, target, local_groups, host, interrupt)?
            .filter(|(_, manifest)| !manifest.stacks.is_empty())
            .map(|(group, _)| group.time.clone())
    };
    let Some(time) = prior_run else {
        return Ok(None);
    };
    Ok(Some(format!(
        "the config file {} is missing, but run {time} recorded registered stacks; \
         if its folder is on another filesystem, mount it; to put it back, run \
         `holo restore {time} --config`; if you removed it on purpose, run \
         `holo config set` or `holo stack add` first, which writes a new one",
        path.display()
    )))
}

fn verified_newest_complete_run<'a>(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    local_groups: &'a [GroupedRun],
    host: &str,
    interrupt: Option<&Interrupt>,
) -> Result<Option<(&'a GroupedRun, Manifest)>> {
    let repo_arg = target.restic_arg();
    for group in local_groups
        .iter()
        .filter(|g| g.host == host && g.state() == repo::RunState::Complete)
    {
        if let Some(manifest) =
            crate::inspect::verify_group_manifest(restic, config, &repo_arg, group, interrupt)
                .with_context(|| format!("verify prior run {} manifest", group.time))?
        {
            return Ok(Some((group, manifest)));
        }
    }
    Ok(None)
}

fn prior_host_state(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    local_groups: &[GroupedRun],
    host: &str,
    interrupt: Option<&Interrupt>,
) -> Result<HostState> {
    if target.is_remote() {
        return Ok(state::read_host(config, host));
    }
    let Some((newest, manifest)) =
        verified_newest_complete_run(restic, config, target, local_groups, host, interrupt)?
    else {
        return Ok(HostState::default());
    };
    let apps = manifest
        .archives
        .iter()
        .filter(|a| a.kind == manifest::Kind::App && a.status == Status::Complete)
        .map(|a| a.name.clone())
        .collect();
    Ok(HostState {
        run: Some(newest.time.clone()),
        stacks: !manifest.stacks.is_empty(),
        apps,
        ..HostState::default()
    })
}

fn ensure_unique_run_time(existing: &[GroupedRun], host: &str, time: &str) -> Result<()> {
    ensure!(
        !existing.iter().any(|g| g.host == host && g.time == time),
        "backup run {time} already exists for host {host}; try again in a second"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn preview(
    restic: &Restic,
    config: &Config,
    version: &str,
    password: &str,
    target: &RepoTarget,
    base: Option<&Path>,
    local_groups: &[GroupedRun],
    plan: Plan,
    host: &Host,
    live: bool,
) -> Result<ExitCode> {
    let mut manifest = Manifest::new(config, version, manifest::now()?)?;
    let resolved = plan.resolve(config, password, &mut manifest)?;
    if resolved.apps.is_empty() && !resolved.missing.is_empty() {
        let check = prior_host_state(restic, config, target, local_groups, &manifest.host, None)
            .and_then(|prior| prior.check_app_data(&resolved, &manifest.data_dir));
        if let Err(err) = check {
            warn!(
                "the run would fail: {}",
                crate::restic::sanitize(config, None, password, &format!("{err:#}"))
            );
            return Ok(preview_status(&manifest));
        }
    }
    if target.is_remote() {
        note!(
            "would stream snapshots directly to {} (no local repository)",
            crate::restic::sanitize(
                config,
                None,
                password,
                target.rclone_path().unwrap_or_default()
            )
        );
    } else if let Some(base) = base
        && preview_local_space(config, password, base)?
    {
        return Ok(preview_status(&manifest));
    }
    preview_apps(config, password, &resolved.apps, host, live)?;
    preview_retention(restic, config, password, target, local_groups, &manifest)?;
    Ok(preview_status(&manifest))
}

fn preview_apps(
    config: &Config,
    password: &str,
    apps: &[crate::apps::App],
    host: &Host,
    live: bool,
) -> Result<()> {
    let snapshot = !apps.is_empty() && preview_mode(config, password, host, live);
    let jobs = apps
        .iter()
        .map(|app| {
            let mode = if live {
                BackupMode::Live
            } else {
                mode_for(config, password, host, &app.source, snapshot)?
            };
            Ok::<_, anyhow::Error>((app, mode))
        })
        .collect::<Result<Vec<_>>>()?;
    let containers = jobs
        .iter()
        .any(|(_, mode)| mode.stops())
        .then(|| Containers::read(config))
        .transpose()?;
    let mut warned = BTreeSet::new();
    for (app, mode) in jobs {
        note!(
            "{} ({}): {}",
            crate::restic::sanitize(config, None, password, &app.name),
            mode.as_str(),
            crate::restic::sanitize(config, None, password, &app.source.display().to_string())
        );
        for rule in &app.rules.exclude {
            detail!(
                "exclude {} from {}",
                crate::restic::sanitize(config, None, password, &rule.pattern),
                crate::restic::sanitize(config, None, password, &rule.source)
            );
        }
        if let Some(containers) = containers.as_ref().filter(|_| mode.stops()) {
            let selection = containers.for_backup(&app.source, host.data(), &mut warned)?;
            for item in selection.stop.iter().rev() {
                detail!("stop container {}", item.name);
            }
            report_kept(&selection.kept);
        }
    }
    Ok(())
}

fn preview_retention(
    restic: &Restic,
    config: &Config,
    password: &str,
    target: &RepoTarget,
    local_groups: &[GroupedRun],
    manifest: &Manifest,
) -> Result<()> {
    if target.is_remote() {
        return Ok(());
    }
    note_preview_remote_copy(config, password, &manifest.host)?;
    if !manifest.healthy() {
        return Ok(());
    }
    let keep_local = repo::keep_local_count(config)?;
    let verified = maintenance::verify_repo_runs(
        restic,
        config,
        &target.restic_arg(),
        local_groups,
        &manifest.host,
        None,
    )?;
    if verified.had_verification_error {
        warn!("cannot preview local retention: one or more runs could not be verified");
        return Ok(());
    }
    let mut runs = verified.runs;
    if !runs
        .iter()
        .any(|r| r.host == manifest.host && r.time == manifest.time)
    {
        runs.push(retention::RepoRun {
            time: manifest.time.clone(),
            host: manifest.host.clone(),
            health: retention::RunHealth::Healthy,
        });
    }
    let plan = retention::plan_local(&runs, &manifest.host, keep_local, &BTreeSet::new());
    for (time, other) in &plan.other_hosts {
        note!("keeping run {time}: it belongs to host {other}");
    }
    let cond = if config.get(Key::BackupRemote).is_some() {
        " locally if the remote copy succeeds"
    } else {
        ""
    };
    for time in plan.expire {
        note!("would remove run {time}{cond}");
    }
    Ok(())
}

fn note_preview_remote_copy(config: &Config, password: &str, host: &str) -> Result<()> {
    if let Some(remote) = config.get(Key::BackupRemote) {
        let path = format!(
            "{}/{}",
            rclone::host_path(remote, host)?,
            repo::LOCAL_REPO_SUBDIR
        );
        note!(
            "would copy snapshots to remote repository {}",
            crate::restic::sanitize(config, None, password, &path)
        );
    }
    Ok(())
}

/// A run skipped because local `backup_dir` has less than `backup_min_free` free.
#[derive(Debug)]
pub struct Skipped {
    free: u64,
    minimum: u64,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "skipped the backup: backup_dir has {} free, less than backup_min_free {}. \
             Free space, or lower backup_min_free",
            size(self.free),
            size(self.minimum)
        )
    }
}

impl std::error::Error for Skipped {}

fn check_local_free_space(config: &Config, base: &Path) -> Result<()> {
    let minimum = config.backup_min_free();
    if minimum == 0 {
        return Ok(());
    }
    let free = manifest::free_space(base)?;
    if free < minimum {
        return Err(Skipped { free, minimum }.into());
    }
    Ok(())
}

fn preview_local_space(config: &Config, password: &str, base: &Path) -> Result<bool> {
    let free = manifest::free_space(base)?;
    let minimum = config.backup_min_free();
    let created = if base.exists() {
        ""
    } else {
        " (the run creates it)"
    };
    note!(
        "{} free at {}{created}",
        size(free),
        crate::restic::sanitize(config, None, password, &base.display().to_string())
    );
    if free < minimum {
        warn!(
            "the run would be skipped: backup_dir has {} free, less than backup_min_free {}",
            size(free),
            size(minimum)
        );
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn report_kept(names: &[String]) {
    for name in names {
        detail!("keeping {name} running (holo.backup.stop: \"false\")");
    }
}

fn preview_status(manifest: &Manifest) -> ExitCode {
    if manifest
        .archives
        .iter()
        .any(|archive| archive.status == Status::Failed)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn preview_mode(config: &Config, password: &str, host: &Host, live: bool) -> bool {
    if live {
        note!("would read live data because --live was given");
        return false;
    }
    match host.eligible() {
        Ok(()) => {
            note!("would take one read-only btrfs snapshot");
            true
        }
        Err(reason) => {
            note!(
                "would stop containers per app: {}",
                crate::restic::sanitize(config, None, password, reason)
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    use std::fs;

    use super::*;
    use crate::manifest::{Archive, Kind};

    #[test]
    fn validate_policy_unique_time_skipped_and_pure_helpers_cover_boundaries() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let mk_cfg = |name: &str, vars: &[(&str, &str)]| {
            Config::load_from(root.join(name), |k| {
                vars.iter()
                    .find(|(vk, _)| *vk == k)
                    .map(|(_, v)| (*v).to_owned())
            })
            .unwrap()
        };
        let mk_args = |scheduled| CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: false,
            dry_run: false,
            scheduled,
        };

        let no_remote_zero = mk_cfg("c1.toml", &[("HOLO_BACKUP_KEEP_LOCAL", "0")]);
        assert!(
            Create {
                config: &no_remote_zero,
                version: "0.32.0",
                args: &mk_args(false),
            }
            .validate_policy()
            .is_err()
        );
        let with_remote_zero = mk_cfg(
            "c2.toml",
            &[
                ("HOLO_BACKUP_KEEP_LOCAL", "0"),
                ("HOLO_BACKUP_REMOTE", "r2:bucket"),
            ],
        );
        Create {
            config: &with_remote_zero,
            version: "0.32.0",
            args: &mk_args(true),
        }
        .validate_policy()
        .unwrap();

        let group = GroupedRun {
            host: "nuc".into(),
            time: "20261220T030000Z".into(),
            config: None,
            config_tags: None,
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: Vec::new(),
        };
        assert!(
            ensure_unique_run_time(std::slice::from_ref(&group), "nuc", "20261220T030000Z")
                .is_err()
        );
        ensure_unique_run_time(&[group], "nuc", "20261220T030001Z").unwrap();

        let skipped = Skipped {
            free: 512,
            minimum: 1024,
        };
        assert!(
            skipped.to_string().contains("512 B free") && skipped.to_string().contains("1.0 KiB")
        );

        assert_status_and_log_helpers(&with_remote_zero);
    }

    fn assert_status_and_log_helpers(cfg: &Config) {
        let mut m = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: PathBuf::from("/data"),
            stacks_dir: None,
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: vec![Archive::new(
                Kind::App,
                "a".into(),
                Some("s".into()),
                "live",
            )],
        };
        assert_eq!(preview_status(&m), ExitCode::SUCCESS);
        m.archives[0].status = Status::Failed;
        assert_eq!(preview_status(&m), ExitCode::FAILURE);

        let ((), logs) = crate::test_support::capture_logs(|| {
            report_kept(&["web".into()]);
            warn_leftover_local(cfg, None);
            warn_leftover_local(cfg, Some(Path::new("/tmp/leftover/repo")));
            note_preview_remote_copy(cfg, "pw", "nuc").unwrap();
        });
        assert!(
            logs.contains("keeping web running")
                && logs.contains("leftover local")
                && logs.contains("r2:bucket/nuc/repo"),
            "{logs}"
        );
        assert!(current_holo_exe().unwrap().is_file());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn free_space_preview_mode_and_local_checks_enforce_exact_boundaries() {
        const PROBE_ENV: &str = "HOLO_TEST_RUN_SPACE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_space_and_mode_probe();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let mi = bin_root.join("mountinfo");
        fs::write(
            &mi,
            "10 1 0:40 / / rw - btrfs /dev/sda1 rw,user_subvol_rm_allowed\n",
        )
        .unwrap();
        crate::test_support::write_exec_script(&bin_root.join("btrfs"), "#!/bin/sh\nexit 0\n");

        for (free, expect_ok) in [("1048576", "1"), ("1048575", "0")] {
            let out = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "run::tests::free_space_preview_mode_and_local_checks_enforce_exact_boundaries",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env("PATH", &bin_root)
                .env("HOLO_TEST_FREE_SPACE", free)
                .env("HOLO_TEST_EXPECT_OK", expect_ok)
                .env("HOLO_TEST_MOUNTINFO", &mi)
                .env("HOLO_TEST_SNAPSHOT", "1")
                .env(PROBE_ENV, crate::test_support::probe_token())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "free={free} stdout:\n{stdout}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[cfg(debug_assertions)]
    fn run_space_and_mode_probe() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let expect_ok = std::env::var("HOLO_TEST_EXPECT_OK").unwrap() == "1";
        let cfg_zero = Config::load_from(root.join("zero.toml"), |k| match k {
            "HOLO_BACKUP_MIN_FREE" => Some("0".into()),
            _ => None,
        })
        .unwrap();
        let cfg_min = Config::load_from(root.join("min.toml"), |k| match k {
            "HOLO_BACKUP_MIN_FREE" => Some("1MiB".into()),
            _ => None,
        })
        .unwrap();
        let absent_base = root.join("new-bak");
        check_local_free_space(&cfg_zero, root.as_path()).unwrap();
        assert!(!preview_local_space(&cfg_zero, "pw", &absent_base).unwrap());

        if expect_ok {
            check_local_free_space(&cfg_min, root.as_path()).unwrap();
            let (skipped, logs) = crate::test_support::capture_logs(|| {
                preview_local_space(&cfg_min, "pw", &absent_base).unwrap()
            });
            assert!(!skipped && logs.contains("the run creates it"), "{logs}");
        } else {
            let err = check_local_free_space(&cfg_min, root.as_path()).unwrap_err();
            assert!(err.is::<Skipped>(), "{err:#}");
            assert!(preview_local_space(&cfg_min, "pw", root.as_path()).unwrap());
        }

        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        let host = Host::read(&data).unwrap();
        assert!(!preview_mode(&cfg_min, "pw", &host, true));
        assert!(preview_mode(&cfg_min, "pw", &host, false));
    }

    #[cfg(debug_assertions)]
    const FAKE_MOD_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
cmd=""
repo=""
from_repo=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  if [ "$prev" = "--from-repo" ]; then from_repo="$a"; fi
  case "$a" in
    snapshots|dump|backup|tag|forget|prune|unlock|check|cache|cat|init|copy|list|ls) cmd="$a" ;;
  esac
  prev="$a"
done
case "$XDG_CACHE_HOME" in
  /*) [ -d "$XDG_CACHE_HOME" ] && printf '%s|%s|%s\n' "$cmd" "$repo" "$from_repo" >> "$XDG_CACHE_HOME/restic.log" ;;
esac
case "$cmd" in
  cat)
    if [ -f "$XDG_CACHE_HOME/cat-missing" ]; then exit 10; fi
    printf '{"version":2,"id":"repo-id-1"}\n'
    exit 0
    ;;
  ls)
    printf '{"message_type":"node","path":"/apps/plex","type":"dir"}\n{"message_type":"node","path":"/apps/plex/db","type":"file","size":10}\n'
    exit 0
    ;;
  init|unlock|forget|prune|cache|list) exit 0 ;;
  check)
    if [ -f "$XDG_CACHE_HOME/fail-check" ]; then printf 'check boom\n' >&2; exit 1; fi
    exit 0
    ;;
  copy)
    if [ -f "$XDG_CACHE_HOME/fail-copy" ]; then printf 'copy boom\n' >&2; exit 1; fi
    exit 0
    ;;
  backup)
    printf '{"message_type":"summary","snapshot_id":"cfg-p","data_added_packed":10,"total_bytes_processed":20}\n'
    exit 0
    ;;
  tag)
    printf '{"message_type":"changed","new_snapshot_id":"cfg-ok"}\n{"message_type":"summary","changed_snapshots":1}\n'
    exit 0
    ;;
  snapshots)
    if [ -f "$XDG_CACHE_HOME/empty-snaps" ]; then printf '[]\n'; exit 0; fi
    if [ -f "$XDG_CACHE_HOME/fail-copy" ]; then
      case "$repo" in rclone:*) printf '[]\n'; exit 0 ;; esac
    fi
    printf '[{"id":"c1","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:10","modes:live"]},{"id":"a1","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:app","app:plex","stack:media","mode:live"]},{"id":"o1","hostname":"other","tags":["holo","run:20261218T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"o2","hostname":"other","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
    exit 0
    ;;
  dump)
    if [ -f "$XDG_CACHE_HOME/fail-dump" ]; then printf 'dump boom\n' >&2; exit 1; fi
    case " $* " in
      *" o1 "*)
        printf 'format = 2\nversion = "0.32.0"\ntime = "20261218T030000Z"\nhost = "other"\ndata_dir = "/opt"\ndefault_stacks_dir = false\nuid = 1000\ngid = 1000\n[[archives]]\nkind = "config"\nname = "holo"\nmode = "live"\nsnapshot_id = "o1"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = "complete"\n'
        exit 0
        ;;
      *" o2 "*)
        printf 'format = 2\nversion = "0.32.0"\ntime = "20261220T030000Z"\nhost = "other"\ndata_dir = "/opt"\ndefault_stacks_dir = false\nuid = 1000\ngid = 1000\n[[archives]]\nkind = "config"\nname = "holo"\nmode = "live"\nsnapshot_id = "o2"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = "complete"\n'
        exit 0
        ;;
    esac
    /bin/cat "$XDG_CACHE_HOME/prior-manifest.toml"
    exit 0
    ;;
esac
exit 1
"#;

    #[cfg(debug_assertions)]
    #[test]
    fn create_dry_run_backup_missing_config_and_verify_work_with_fake_tools() {
        const PROBE_ENV: &str = "HOLO_TEST_RUN_MOD_E2E_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_mod_e2e_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let cache = bin_root.join("cache");
        fs::create_dir_all(&cache).unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_MOD_RESTIC);
        crate::test_support::write_exec_script(
            &bin_root.join("docker"),
            "#!/bin/sh\ncase \"$1\" in\n  compose) /bin/cat \"$XDG_CACHE_HOME/compose.json\"; exit 0 ;;\n  image|ps|stop|start|inspect) exit 0 ;;\n  run) /bin/cat > /dev/null; printf '{\"message_type\":\"summary\",\"snapshot_id\":\"s1\",\"data_added_packed\":5,\"total_bytes_processed\":10,\"total_files_processed\":1}\\n'; exit 0 ;;\nesac\nexit 0\n",
        );
        crate::test_support::write_exec_script(
            &bin_root.join("rclone"),
            "#!/bin/sh\nprintf '[r2]\\ntype = s3\\n'\n",
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "run::tests::create_dry_run_backup_missing_config_and_verify_work_with_fake_tools",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache)
            .env("XDG_RUNTIME_DIR", bin_root.join("rt"))
            .env("RESTIC_PASSWORD", "mod-pw")
            .env("HOLO_TEST_NOW", "20261220T030000Z")
            .env("HOLO_TEST_ALLOW_DYNAMIC_HELPER", "1")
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
    fn run_mod_e2e_probe(root: &Path) {
        let cache = PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        let data = root.join("data");
        let bak = root.join("bak");
        let stack = root.join("stacks/media");
        fs::create_dir_all(data.join("plex")).unwrap();
        fs::create_dir_all(bak.join("repo")).unwrap();
        fs::write(bak.join("repo/config"), "{}").unwrap();
        fs::create_dir_all(stack.join("plex")).unwrap();
        fs::write(stack.join(".holo-stack"), "").unwrap();
        fs::write(stack.join("plex/compose.yml"), "services: {}\n").unwrap();
        fs::write(
            cache.join("compose.json"),
            format!(
                "{{\"services\":{{\"plex\":{{\"volumes\":[{{\"type\":\"bind\",\"source\":\"{}\",\"target\":\"/config\"}}]}}}}}}\n",
                data.join("plex").display()
            ),
        )
        .unwrap();
        fs::write(
            cache.join("prior-manifest.toml"),
            format!(
                "format = 2\nversion = \"0.32.0\"\ntime = \"20261219T030000Z\"\nhost = \"nuc\"\ndata_dir = {:?}\ndefault_stacks_dir = false\nuid = 1000\ngid = 1000\n\n[[stacks]]\nname = \"media\"\npath = {:?}\nlabels_unread = false\n\n[[archives]]\nkind = \"config\"\nname = \"holo\"\nmode = \"live\"\nsnapshot_id = \"c1\"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = \"complete\"\n\n[[archives]]\nkind = \"app\"\nname = \"plex\"\nstack = \"media\"\nmode = \"live\"\nsnapshot_id = \"a1\"\ncanonical_id = \"a1\"\nsize = 5\nbytes_read = 10\nfiles = 1\nrules = []\nskipped = []\nstatus = \"complete\"\n",
                data.display().to_string(),
                stack.display().to_string(),
            ),
        )
        .unwrap();

        let cfg_dir = root.join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        let cfg_path = cfg_dir.join("config.toml");
        fs::write(
            &cfg_path,
            format!(
                "hostname = \"nuc\"\ndata_dir = {:?}\nbackup_dir = {:?}\nbackup_keep_local = 1\nbackup_verify_days = 1\n[stacks]\nmedia = {:?}\n",
                data.display().to_string(),
                bak.display().to_string(),
                stack.display().to_string(),
            ),
        )
        .unwrap();
        let cfg = Config::load_from(cfg_path, |_| None).unwrap();

        verify_dry_run_and_missing_config(&cfg, &bak, &cache);
        verify_run_mod_edge_paths(root, &cfg, &bak, &data, &stack, &cache);
        verify_create_backup_and_scheduled_verify(&cfg, &bak, &cache);
    }

    #[cfg(debug_assertions)]
    fn verify_dry_run_and_missing_config(cfg: &Config, bak: &Path, cache: &Path) {
        let dry_args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: true,
            scheduled: false,
        };
        let (code, dry_logs) =
            crate::test_support::capture_logs(|| create(cfg, "0.32.0", &dry_args).unwrap());
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(
            dry_logs.contains("plex (live):")
                && dry_logs.contains("would remove run 20261219T030000Z")
                && dry_logs.contains("keeping run 20261218T030000Z: it belongs to host other"),
            "{dry_logs}"
        );

        let restic = Restic::prepare(cfg, cache, None, None).unwrap();
        let target = RepoTarget::Local(bak.join("repo"));
        let groups = read_local_groups_if_present(&restic, cfg, &target, None).unwrap();
        assert_eq!(groups.len(), 3);

        let prior = prior_host_state(&restic, cfg, &target, &groups, "nuc", None).unwrap();
        assert_eq!(
            (prior.run.as_deref(), prior.stacks, prior.apps),
            (Some("20261219T030000Z"), true, vec!["plex".to_owned()])
        );

        // verified_newest_complete_run skips other hosts and incomplete runs.
        let other_complete = groups.iter().find(|g| g.host == "other").unwrap().clone();
        let nuc_complete = groups.iter().find(|g| g.host == "nuc").unwrap().clone();
        let nuc_incomplete = GroupedRun {
            config: None,
            config_tags: None,
            ..nuc_complete.clone()
        };
        let ordered = [other_complete, nuc_incomplete, nuc_complete];
        let (picked, _) =
            verified_newest_complete_run(&restic, cfg, &target, &ordered, "nuc", None)
                .unwrap()
                .unwrap();
        assert_eq!(
            (picked.host.as_str(), picked.time.as_str()),
            ("nuc", "20261219T030000Z")
        );

        // Missing config file triggers missing_config_message on both local and remote cached state.
        let missing_cfg = Config::load_from(bak.join("absent-config.toml"), |_| None).unwrap();
        let msg = missing_config_message(&restic, &missing_cfg, &target, &groups, "nuc", None)
            .unwrap()
            .unwrap();
        assert!(
            msg.contains("holo restore 20261219T030000Z --config"),
            "{msg}"
        );

        let remote = RepoTarget::Remote {
            url: "rclone:r2:bucket/nuc/repo".into(),
            rclone_path: "r2:bucket/nuc/repo".into(),
        };
        state::save_host_healthy(
            &missing_cfg,
            "nuc",
            "20261219T030000Z".into(),
            true,
            vec!["plex".into()],
        );
        let rmsg = missing_config_message(&restic, &missing_cfg, &remote, &[], "nuc", None)
            .unwrap()
            .unwrap();
        assert!(rmsg.contains("20261219T030000Z"), "{rmsg}");
        assert_eq!(
            prior_host_state(&restic, &missing_cfg, &remote, &[], "nuc", None)
                .unwrap()
                .run
                .as_deref(),
            Some("20261219T030000Z")
        );
    }

    #[cfg(debug_assertions)]
    fn verify_run_mod_edge_paths(
        root: &Path,
        cfg: &Config,
        bak: &Path,
        data: &Path,
        stack: &Path,
        cache: &Path,
    ) {
        let restic = Restic::prepare(cfg, cache, None, None).unwrap();
        let interrupt = Interrupt::new(cfg).unwrap();
        let target = RepoTarget::Local(bak.join("repo"));
        let args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: false,
            scheduled: false,
        };
        let req = Create {
            config: cfg,
            version: "0.32.0",
            args: &args,
        };

        // prepare skips recovery on dry_run and recovers on live; recover_pending_stops matches.
        let journal = stops::journal(cfg);
        let valid_journal = "app = \"plex\"\nids = [\"0123456789ab\"]\n";
        assert!(req.recover_pending_stops(&interrupt).unwrap().is_none());
        fs::write(&journal, valid_journal).unwrap();
        prepare(cfg, "mod-pw", true).unwrap();
        assert!(
            journal.exists(),
            "dry-run prepare must leave backup-stopped"
        );
        let lock = req.recover_pending_stops(&interrupt).unwrap();
        assert!(lock.is_some() && !journal.exists());
        drop(lock);
        fs::write(&journal, valid_journal).unwrap();
        prepare(cfg, "mod-pw", false).unwrap();
        assert!(
            !journal.exists(),
            "live prepare must recover backup-stopped"
        );

        // check_missing_config returns local groups when config exists and errors when missing.
        let groups = req
            .check_missing_config(&restic, &target, "nuc", &interrupt)
            .unwrap();
        assert_eq!(groups.len(), 3);
        let missing_cfg = Config::load_from(bak.join("no-such-config.toml"), |_| None).unwrap();
        let missing_req = Create {
            config: &missing_cfg,
            version: "0.32.0",
            args: &args,
        };
        assert!(
            missing_req
                .check_missing_config(&restic, &target, "nuc", &interrupt)
                .is_err()
        );

        // preview_apps with empty slice must not emit snapshot/live mode notes.
        let host = Host::read(data).unwrap();
        let ((), empty_app_logs) = crate::test_support::capture_logs(|| {
            preview_apps(cfg, "mod-pw", &[], &host, false).unwrap();
        });
        assert!(empty_app_logs.is_empty(), "{empty_app_logs}");

        verify_load_plan_and_preview_missing_guards(
            root, cfg, &restic, &target, &groups, data, stack, cache, &interrupt,
        );
        verify_prepare_target_repo_alignment(root, cfg, &restic, &target, cache, &interrupt);
    }

    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    fn verify_load_plan_and_preview_missing_guards(
        root: &Path,
        cfg: &Config,
        restic: &Restic,
        target: &RepoTarget,
        groups: &[GroupedRun],
        data: &Path,
        stack: &Path,
        cache: &Path,
        interrupt: &Interrupt,
    ) {
        let fresh_bak = root.join("fresh-bak");
        let fresh_cfg_dir = root.join("fresh-cfg");
        fs::create_dir_all(&fresh_cfg_dir).unwrap();
        let fresh_cfg_path = fresh_cfg_dir.join("config.toml");
        fs::write(
            &fresh_cfg_path,
            format!(
                "hostname = \"nuc\"\ndata_dir = {:?}\nbackup_dir = {:?}\nbackup_keep_local = 1\n[stacks]\nmedia = {:?}\n",
                data.display().to_string(),
                fresh_bak.display().to_string(),
                stack.display().to_string(),
            ),
        )
        .unwrap();
        let fresh_cfg = Config::load_from(fresh_cfg_path, |_| None).unwrap();
        let args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: false,
            scheduled: false,
        };
        let req = Create {
            config: &fresh_cfg,
            version: "0.32.0",
            args: &args,
        };

        // Partial missing (`apps=[plex], missing=[ghost]`) with failing dump must skip prior_host_state
        // and create absent `fresh_bak`.
        fs::create_dir_all(stack.join("ghost")).unwrap();
        fs::write(stack.join("ghost/compose.yml"), "services: {}\n").unwrap();
        fs::write(
            cache.join("compose.json"),
            format!(
                "{{\"services\":{{\"plex\":{{\"volumes\":[{{\"type\":\"bind\",\"source\":\"{}\",\"target\":\"/config\"}}]}},\"ghost\":{{\"volumes\":[{{\"type\":\"bind\",\"source\":\"{}\",\"target\":\"/config\"}}]}}}}}}\n",
                data.join("plex").display(),
                data.join("ghost").display(),
            ),
        )
        .unwrap();
        fs::write(cache.join("fail-dump"), "").unwrap();
        let (host, _, _, _, resolved) = req
            .load_and_verify_plan(restic, target, groups, interrupt)
            .unwrap();
        assert!(fresh_bak.is_dir() && resolved.apps.len() == 1 && resolved.missing.len() == 1);

        let plan = Plan::load(cfg, "mod-pw", host.data(), &[], &[]).unwrap();
        let (pcode, plogs) = crate::test_support::capture_logs(|| {
            preview(
                restic,
                cfg,
                "0.32.0",
                "mod-pw",
                target,
                Some(&fresh_bak),
                groups,
                plan,
                &host,
                true,
            )
            .unwrap()
        });
        assert!(
            pcode == ExitCode::SUCCESS
                && plogs.contains("plex (live):")
                && !plogs.contains("the run would fail:"),
            "{plogs}"
        );
        fs::remove_file(cache.join("fail-dump")).unwrap();
        fs::remove_dir_all(stack.join("ghost")).unwrap();
        fs::write(
            cache.join("compose.json"),
            format!(
                "{{\"services\":{{\"plex\":{{\"volumes\":[{{\"type\":\"bind\",\"source\":\"{}\",\"target\":\"/config\"}}]}}}}}}\n",
                data.join("plex").display(),
            ),
        )
        .unwrap();

        assert_all_missing_rejects_in_plan_and_preview(
            root, cfg, &req, restic, target, &fresh_bak, groups, &host, data, interrupt,
        );
    }

    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    fn assert_all_missing_rejects_in_plan_and_preview(
        root: &Path,
        cfg: &Config,
        req: &Create<'_>,
        restic: &Restic,
        target: &RepoTarget,
        fresh_bak: &Path,
        groups: &[GroupedRun],
        host: &Host,
        data: &Path,
        interrupt: &Interrupt,
    ) {
        let moved = root.join("plex-moved");
        fs::rename(data.join("plex"), &moved).unwrap();
        let err = req
            .load_and_verify_plan(restic, target, groups, interrupt)
            .err()
            .expect("empty data_dir with prior app data must fail");
        assert!(
            err.to_string().contains("no app has a data folder"),
            "{err:#}"
        );
        let empty_plan = Plan::load(cfg, "mod-pw", host.data(), &[], &[]).unwrap();
        let (_, empty_logs) = crate::test_support::capture_logs(|| {
            preview(
                restic,
                cfg,
                "0.32.0",
                "mod-pw",
                target,
                Some(fresh_bak),
                groups,
                empty_plan,
                host,
                true,
            )
            .unwrap()
        });
        fs::rename(&moved, data.join("plex")).unwrap();
        assert!(
            empty_logs.contains("the run would fail:") && !empty_logs.contains("would remove run"),
            "{empty_logs}"
        );
    }

    #[cfg(debug_assertions)]
    fn verify_prepare_target_repo_alignment(
        root: &Path,
        cfg: &Config,
        restic: &Restic,
        existing_local: &RepoTarget,
        cache: &Path,
        interrupt: &Interrupt,
    ) {
        let args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: false,
            scheduled: false,
        };
        let req = Create {
            config: cfg,
            version: "0.32.0",
            args: &args,
        };
        let existing = req
            .prepare_target_repo(restic, existing_local, "nuc", "20261221T030000Z", interrupt)
            .unwrap();
        assert_eq!(existing.len(), 3);

        let with_remote_cfg = Config::load_from(root.join("align.toml"), |k| match k {
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".into()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let align_req = Create {
            config: &with_remote_cfg,
            version: "0.32.0",
            args: &args,
        };
        let log_path = cache.join("restic.log");

        // Fresh local repo with backup_remote aligns chunker params from remote.
        let new_local = RepoTarget::Local(root.join("uninit-local/repo"));
        let before_local = fs::read_to_string(&log_path).unwrap_or_default();
        align_req
            .prepare_target_repo(restic, &new_local, "nuc", "20261221T030000Z", interrupt)
            .unwrap();
        let local_log = &fs::read_to_string(&log_path).unwrap()[before_local.len()..];
        assert!(
            local_log.contains(&format!(
                "init|{}|rclone:r2:bucket/nuc/repo",
                new_local.restic_arg()
            )),
            "{local_log}"
        );

        // Fresh remote repo does NOT pass --from-repository to init.
        let remote = RepoTarget::Remote {
            url: "rclone:r2:bucket/nuc/repo".into(),
            rclone_path: "r2:bucket/nuc/repo".into(),
        };
        let before_remote = fs::read_to_string(&log_path).unwrap_or_default();
        fs::write(cache.join("cat-missing"), "").unwrap();
        align_req
            .prepare_target_repo(restic, &remote, "nuc", "20261221T030000Z", interrupt)
            .unwrap();
        fs::remove_file(cache.join("cat-missing")).unwrap();
        let remote_log = &fs::read_to_string(&log_path).unwrap()[before_remote.len()..];
        let remote_cats = remote_log
            .lines()
            .filter(|line| line.starts_with("cat|"))
            .count();
        assert!(
            remote_log.contains("init|rclone:r2:bucket/nuc/repo|\n") && remote_cats == 1,
            "{remote_log}"
        );
    }

    #[cfg(debug_assertions)]
    fn verify_create_backup_and_scheduled_verify(cfg: &Config, bak: &Path, cache: &Path) {
        let log_path = cache.join("restic.log");
        let before = fs::read_to_string(&log_path).unwrap_or_default();
        fs::write(cache.join("empty-snaps"), "").unwrap();
        let sched_args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: false,
            scheduled: true,
        };
        assert_eq!(
            create(cfg, "0.32.0", &sched_args).unwrap(),
            ExitCode::SUCCESS
        );
        fs::remove_file(cache.join("empty-snaps")).unwrap();

        let after = fs::read_to_string(&log_path).unwrap();
        let added = &after[before.len()..];
        assert!(
            added.contains("backup|")
                && added.contains("tag|")
                && added.contains("check|")
                && added.contains("cache|"),
            "{added}"
        );

        // Remote-only backup completion saves host healthy state including stacks flag.
        let remote_cfg = Config::load_from(bak.join("rem.toml"), |k| match k {
            "HOLO_DATA_DIR" => Some(cfg.data_dir().display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("0".into()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".into()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let restic = Restic::prepare(&remote_cfg, cache, None, None).unwrap();
        let target = RepoTarget::Remote {
            url: "rclone:r2:bucket/nuc/repo".into(),
            rclone_path: "r2:bucket/nuc/repo".into(),
        };
        let interrupt = Interrupt::new(&remote_cfg).unwrap();
        let req = Create {
            config: &remote_cfg,
            version: "0.32.0",
            args: &sched_args,
        };
        let mut manifest = Manifest::new(&remote_cfg, "0.32.0", "20261221T030000Z".into()).unwrap();
        manifest.stacks.push(manifest::Stack {
            name: "media".into(),
            path: PathBuf::from("/stacks/media"),
            relative: None,
            labels_unread: false,
        });
        manifest.archives.push(Archive::new(
            Kind::App,
            "plex".into(),
            Some("media".into()),
            "live",
        ));
        let outcome = Ok(backup_run::RunOutcome {
            manifest,
            app_failed: false,
            had_failed_or_rewritten: false,
        });
        assert_eq!(
            req.finish_backup_outcome(&target, &restic, None, false, outcome, &interrupt, None)
                .unwrap(),
            ExitCode::SUCCESS
        );
        let saved = state::read_host(&remote_cfg, "nuc");
        assert_eq!(
            (saved.run.as_deref(), saved.stacks, saved.apps),
            (Some("20261221T030000Z"), true, vec!["plex".to_owned()])
        );

        verify_finish_backup_outcome_matrix(cfg, bak, cache, &restic, &sched_args);
    }

    #[cfg(debug_assertions)]
    fn verify_finish_backup_outcome_matrix(
        cfg: &Config,
        bak: &Path,
        cache: &Path,
        restic: &Restic,
        sched_args: &CreateArgs,
    ) {
        let log_path = cache.join("restic.log");
        let local_target = RepoTarget::Local(bak.join("repo"));
        let mk_outcome = |time: &str, app_failed: bool| {
            let mut m = Manifest::new(cfg, "0.32.0", time.into()).unwrap();
            m.archives.push(Archive::new(
                Kind::App,
                "plex".into(),
                Some("media".into()),
                "live",
            ));
            Ok(backup_run::RunOutcome {
                manifest: m,
                app_failed,
                had_failed_or_rewritten: app_failed,
            })
        };

        // 1. Local healthy outcome does NOT save remote host state and skips check when unscheduled.
        let unsched_args = CreateArgs {
            addresses: Vec::new(),
            exclude: Vec::new(),
            live: true,
            dry_run: false,
            scheduled: false,
        };
        let local_cfg_dir = bak.join("local-only-cfg");
        fs::create_dir_all(&local_cfg_dir).unwrap();
        let local_cfg = Config::load_from(local_cfg_dir.join("config.toml"), |k| match k {
            "HOLO_DATA_DIR" => Some(cfg.data_dir().display().to_string()),
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_VERIFY_DAYS" => Some("1".into()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let interrupt = Interrupt::new(&local_cfg).unwrap();
        let before_unsched = fs::read_to_string(&log_path).unwrap_or_default();
        assert_eq!(
            Create {
                config: &local_cfg,
                version: "0.32.0",
                args: &unsched_args,
            }
            .finish_backup_outcome(
                &local_target,
                restic,
                Some(bak),
                false,
                mk_outcome("20261222T030000Z", false),
                &interrupt,
                None,
            )
            .unwrap(),
            ExitCode::SUCCESS
        );
        assert!(state::read_host(&local_cfg, "nuc").run.is_none());
        let unsched_added = &fs::read_to_string(&log_path).unwrap()[before_unsched.len()..];
        assert!(!unsched_added.contains("check|"), "{unsched_added}");

        // 2. Scheduled verify failure flips `failed` from false to true (`|=`).
        fs::write(cache.join("fail-check"), "").unwrap();
        let sched_code = Create {
            config: &local_cfg,
            version: "0.32.0",
            args: sched_args,
        }
        .finish_backup_outcome(
            &local_target,
            restic,
            Some(bak),
            false,
            mk_outcome("20261223T030000Z", false),
            &interrupt,
            None,
        )
        .unwrap();
        fs::remove_file(cache.join("fail-check")).unwrap();
        assert_eq!(sched_code, ExitCode::FAILURE);

        assert_finish_backup_failure_and_cancel_paths(
            cfg,
            &local_cfg,
            bak,
            cache,
            restic,
            &local_target,
            &unsched_args,
            &interrupt,
        );
    }

    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    fn assert_finish_backup_failure_and_cancel_paths(
        cfg: &Config,
        local_cfg: &Config,
        bak: &Path,
        cache: &Path,
        restic: &Restic,
        local_target: &RepoTarget,
        unsched_args: &CreateArgs,
        interrupt: &Interrupt,
    ) {
        let mk_outcome = |time: &str, app_failed: bool| {
            let mut m = Manifest::new(cfg, "0.32.0", time.into()).unwrap();
            m.archives.push(Archive::new(
                Kind::App,
                "plex".into(),
                Some("media".into()),
                "live",
            ));
            Ok(backup_run::RunOutcome {
                manifest: m,
                app_failed,
                had_failed_or_rewritten: app_failed,
            })
        };

        assert_eq!(
            Create {
                config: local_cfg,
                version: "0.32.0",
                args: unsched_args,
            }
            .finish_backup_outcome(
                local_target,
                restic,
                Some(bak),
                false,
                mk_outcome("20261224T030000Z", true),
                interrupt,
                None,
            )
            .unwrap(),
            ExitCode::FAILURE
        );

        let local_with_remote = Config::load_from(bak.join("local-remote.toml"), |k| match k {
            "HOLO_DATA_DIR" => Some(cfg.data_dir().display().to_string()),
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".into()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        fs::write(cache.join("fail-copy"), "").unwrap();
        let maint_code = Create {
            config: &local_with_remote,
            version: "0.32.0",
            args: unsched_args,
        }
        .finish_backup_outcome(
            local_target,
            restic,
            Some(bak),
            false,
            mk_outcome("20261225T030000Z", false),
            interrupt,
            None,
        )
        .unwrap();
        fs::remove_file(cache.join("fail-copy")).unwrap();
        assert_eq!(maint_code, ExitCode::FAILURE);

        let cancelled = Interrupt::new(&local_with_remote).unwrap();
        cancelled.cancel_for_test();
        let cancel_err = Create {
            config: &local_with_remote,
            version: "0.32.0",
            args: unsched_args,
        }
        .finish_backup_outcome(
            local_target,
            restic,
            Some(bak),
            false,
            mk_outcome("20261226T030000Z", false),
            &cancelled,
            None,
        )
        .unwrap_err();
        assert!(
            cancel_err
                .downcast_ref::<crate::signals::Interrupted>()
                .unwrap()
                .after_backup()
        );
    }
}
