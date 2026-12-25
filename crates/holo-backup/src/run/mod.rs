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
    if minimum > 0 && free < minimum {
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
