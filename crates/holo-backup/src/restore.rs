//! `holo restore`: restores config, stacks, and app snapshots directly from a
//! local, remote, or explicit `--repo` Restic repository.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use holo_config::{BackupLock, Config};
use holo_docker_core::nocow;
use holo_log::{detail, done, note, size, step};
use tracing::warn;

use crate::bridge;
use crate::config_snapshot::{self, ConfigPlan};
use crate::extract::{self, Owner, Remap};
use crate::helper::{Helper, ResticRestoreOutcome, ResticRestoreRequest};
use crate::inspect::{PublishedRun, load_published_run};
use crate::manifest::{self, Archive, Kind, Manifest, Status};
use crate::remote;
use crate::repo::{self, GroupedRun, RepoTarget};
use crate::restic::{RawLsNode, Restic, RestoreSpaceCheck};
use crate::restore_post;
use crate::restore_seed;
use crate::run::warn_leftover_local;
use crate::signals::{Cancelled, Interrupt};
use crate::snapshot::Host;
use crate::stops::{Containers, Stopped};

/// Arguments for `holo restore`.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Run timestamp (`YYYYMMDDTHHMMSSZ`) or `latest`.
    run: String,
    /// Apps as name or stack/name. An address restores only app data, as
    /// `--apps` does. Defaults to every app in the run.
    #[arg(value_name = "ADDRESS", conflicts_with = "config")]
    addresses: Vec<String>,
    #[command(flatten)]
    scope: Scope,
    #[command(flatten)]
    source: Source,
    /// Keep existing different config files and stacks under replacement names.
    #[arg(long, conflicts_with_all = ["apps", "addresses"])]
    overwrite_config: bool,
    /// Delete the old app folder after its containers restart.
    #[arg(long)]
    discard_old: bool,
    /// Check the run and show the changes without making them.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Debug, Args)]
struct Source {
    /// Restore directly from the remote repository.
    #[arg(long, conflicts_with = "repo")]
    remote: bool,
    /// Restore a run of this host (implies `--remote` unless `--repo` is given).
    #[arg(long)]
    host: Option<String>,
    /// Restore from an explicit local Restic repository path.
    #[arg(long, value_name = "PATH", conflicts_with = "remote")]
    repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct Scope {
    /// Restore app data only: of every app, or of the given addresses.
    #[arg(long)]
    apps: bool,
    /// Restore host preferences, stored variables and stacks only.
    #[arg(long, conflicts_with = "apps")]
    config: bool,
}

struct AppRestore {
    name: String,
    snap_id: String,
    bytes: u64,
    paths: Paths,
    seed_eligible: bool,
    nodes: Option<Vec<RawLsNode>>,
}

struct LoadedRun {
    target: RepoTarget,
    groups: Vec<GroupedRun>,
    group: GroupedRun,
    manifest: Manifest,
    rejected_runs: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct OversizedApp {
    name: String,
    bytes: u64,
    has_live: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum SpacePlan {
    Fits,
    DeferredSingleApp { app: String, needed: u64, free: u64 },
    Shortfall(SpaceShortfall),
}

#[derive(Debug, PartialEq, Eq)]
struct SpaceShortfall {
    needed: u64,
    free: u64,
    total_apps: usize,
    any_live: bool,
    needs_config_first: bool,
    on_btrfs: bool,
    oversized: Vec<OversizedApp>,
}

impl SpaceShortfall {
    fn format_error(&self, data: &Path) -> anyhow::Error {
        let base = format!(
            "not enough free space in data_dir {}: need {}, {} free",
            data.display(),
            size(self.needed),
            size(self.free),
        );
        if self.oversized.is_empty() {
            return anyhow::anyhow!("{base}; {}", self.multi_app_hint());
        }
        let names = self
            .oversized
            .iter()
            .map(|app| format!("{} ({})", app.name, size(app.bytes)))
            .collect::<Vec<_>>()
            .join(", ");
        let verb = if self.oversized.len() == 1 {
            "exceeds"
        } else {
            "exceed"
        };
        anyhow::anyhow!(
            "{base}; {names} {verb} free space — {}",
            self.oversized_hint()
        )
    }

    fn multi_app_hint(&self) -> &'static str {
        match (self.any_live, self.needs_config_first) {
            (true, true) => {
                "restore config first with --config, then restore one app at a time with \
                 --discard-old, or free space in data_dir first"
            }
            (true, false) => {
                "restore one app at a time with --discard-old, or free space in data_dir first"
            }
            (false, _) => "free space in data_dir first",
        }
    }

    fn oversized_hint(&self) -> String {
        let has_live = self.oversized.iter().any(|app| app.has_live);
        let has_smaller = self.total_apps > self.oversized.len();
        if self.on_btrfs && has_live {
            return self.btrfs_oversized_hint(has_smaller);
        }
        let separate = if self.needs_config_first {
            "restore config first with --config and restore other apps separately"
        } else {
            "restore other apps separately"
        };
        match (has_live, has_smaller) {
            (true, true) => format!(
                "{separate}, or verify the backup, stop containers, and move the live folder \
                 to another filesystem (or free space) first"
            ),
            (true, false) => "verify the backup, stop containers, and move the live folder \
                 to another filesystem (or free space) first"
                .to_owned(),
            (false, true) => format!("{separate}, or free space in data_dir first"),
            (false, false) => "free space in data_dir first".to_owned(),
        }
    }

    fn btrfs_oversized_hint(&self, has_smaller: bool) -> String {
        let live_names: Vec<&str> = self
            .oversized
            .iter()
            .filter(|app| app.has_live)
            .map(|app| app.name.as_str())
            .collect();
        let absent_names: Vec<&str> = self
            .oversized
            .iter()
            .filter(|app| !app.has_live)
            .map(|app| app.name.as_str())
            .collect();
        let individual = format!(
            "restore {} individually to reuse unchanged live data on btrfs",
            live_names.join(", ")
        );
        let mut clauses = vec![individual];
        if has_smaller {
            clauses.push("restore other apps separately".to_owned());
        }
        if !absent_names.is_empty() {
            clauses.push(format!(
                "free space in data_dir before restoring {}",
                absent_names.join(", ")
            ));
        }
        let body = join_hint_clauses(&clauses);
        if self.needs_config_first {
            format!("restore config first with --config, then {body}")
        } else {
            body
        }
    }
}

fn join_hint_clauses(clauses: &[String]) -> String {
    match clauses {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first}, and {second}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

fn format_deferred_space_error(data: &Path, app: &str, check: RestoreSpaceCheck) -> anyhow::Error {
    let total = check.estimated.saturating_add(check.reserve);
    anyhow::anyhow!(
        "not enough free space in data_dir {}: {app} needs {} to restore plus {} reserve \
         ({} total) after reusing unchanged live data, {} free; verify the backup, stop \
         containers, and move the live folder to another filesystem (or free space) first",
        data.display(),
        size(check.estimated),
        size(check.reserve),
        size(total),
        size(check.free),
    )
}

pub(crate) struct Paths {
    pub live: PathBuf,
    /// Wrapper directory `<data_dir>/.<app>.restore-<time>`.
    pub wrap: PathBuf,
    /// Restored app folder `<wrap>/apps/<app>` exchanged atomically with `live`.
    pub stage: PathBuf,
    pub old: PathBuf,
}

impl Paths {
    fn new(data: &Path, app: &str, time: &str) -> Self {
        let wrap = data.join(format!(".{app}.restore-{time}"));
        let stage = wrap.join("apps").join(app);
        Self {
            live: data.join(app),
            wrap,
            stage,
            old: data.join(format!(".{app}.replaced-{time}")),
        }
    }

    fn check(&self, host: &Host) -> Result<()> {
        extract::directory(&self.live)?;
        ensure!(
            !host.has_app_root(&self.live)?,
            "{} is a mount point or subvolume root",
            self.live.display()
        );
        ensure!(
            !host.has_mount_below(&self.live),
            "{} contains a mount point",
            self.live.display()
        );
        for path in [&self.wrap, &self.old] {
            ensure!(!path.try_exists()?, "{} already exists", path.display());
        }
        Ok(())
    }
}

pub(crate) fn run(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    if repo::parse_expected_target_env()?.is_some() {
        ensure!(
            args.source.repo.is_none(),
            "cannot combine --repo with {}; action cancelled",
            repo::EXPECTED_TARGET_ENV
        );
        let host = match args.source.host.as_deref() {
            Some(h) => {
                manifest::check_host_name(h)?;
                h.to_owned()
            }
            None => manifest::host_name(config)?,
        };
        let _ = repo::select_active(
            config,
            &host,
            args.source.remote,
            args.source.host.is_some(),
        )?;
    }
    let _lock = BackupLock::take(config.path())?;
    let env_pass = std::env::var("RESTIC_PASSWORD").unwrap_or_default();
    let interrupt = Interrupt::new(config)?;
    interrupt.finish(
        "restore",
        crate::run::prepare(config, &env_pass, args.dry_run),
    )?;
    let restic = prepare_restic(args, config, &interrupt)?;
    let loaded = load_restore_run(args, config, &restic, Some(&interrupt))?;
    let mut extra_secrets = load_archived_secrets(
        &restic,
        config,
        &loaded.target,
        &loaded.group,
        Some(&interrupt),
    )?;
    if !restic.password().is_empty() {
        extra_secrets.push(restic.password().to_owned());
    }
    let _archived_mask = holo_log::mask_secrets(extra_secrets);
    let remap = Remap {
        from: Owner {
            uid: loaded.manifest.uid,
            gid: loaded.manifest.gid,
        },
        to: Owner::current(config),
    };
    let res = if args.dry_run {
        let result =
            Plan::build(args, config, &restic, &loaded, remap, Some(&interrupt)).and_then(|plan| {
                interrupt.check()?;
                plan.preview(config, args.discard_old, &interrupt)?;
                plan.check_space_dry_run()?;
                Ok(plan.status())
            });
        interrupt.finish("restore", result)
    } else {
        let result = restore(args, config, &restic, &loaded, remap, &interrupt);
        interrupt.finish("restore", result).map(|(status, hint)| {
            print_hint(config, hint);
            status
        })
    };
    // Mask errors BEFORE `_archived_mask` drops so rotated archived secrets are
    // also redacted in any returned error (including `Interrupted::failure`).
    crate::mask_command_error(res)
}

fn load_archived_secrets(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    group: &GroupedRun,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<String>> {
    let Some(cfg_snap) = group.config.as_ref() else {
        return Ok(Vec::new());
    };
    let read = config_snapshot::snapshot_env_secrets(
        restic,
        config,
        &target.restic_arg(),
        &cfg_snap.id,
        interrupt,
    );
    match interrupt {
        Some(int) => int.finish("restore", read),
        None => read,
    }
}

fn prepare_restic(args: &RestoreArgs, config: &Config, interrupt: &Interrupt) -> Result<Restic> {
    let check = || -> Result<Restic> {
        let prepared = interrupt.with_cancel_handle(|cancel| {
            Restic::prepare(config, repo::cache_dir(), None, Some(cancel))
        });
        interrupt.check()?;
        let restic = prepared?;
        let restic = if args.dry_run {
            restic.with_no_cache()
        } else {
            restic.with_prepared_temp_dir()?
        };
        if !args.scope.config {
            restic.ensure_static()?;
            let exe = std::env::current_exe()?
                .canonicalize()
                .context("find the holo executable")?;
            crate::restic::ensure_static_elf(&exe, "holo")?;
        }
        Ok(restic)
    };
    interrupt.finish("restore", check())
}

fn load_restore_run(
    args: &RestoreArgs,
    config: &Config,
    restic: &Restic,
    interrupt: Option<&Interrupt>,
) -> Result<LoadedRun> {
    let load = || -> Result<LoadedRun> {
        let (target, host, groups) = select_target_and_groups(args, config, restic, interrupt)?;
        let repo_arg = target.restic_arg();
        let PublishedRun {
            group,
            manifest,
            rejected_runs,
        } = load_published_run(
            restic, config, &repo_arg, &groups, &host, &args.run, interrupt,
        )?;
        let group = group.clone();
        Ok(LoadedRun {
            target,
            groups,
            group,
            manifest,
            rejected_runs,
        })
    };
    match interrupt {
        Some(int) => int.finish("restore", load()),
        None => load(),
    }
}

fn select_target_and_groups(
    args: &RestoreArgs,
    config: &Config,
    restic: &Restic,
    interrupt: Option<&Interrupt>,
) -> Result<(RepoTarget, String, Vec<GroupedRun>)> {
    if let Some(repo_path) = &args.source.repo {
        let resolved = manifest::existing_prefix(repo_path)?;
        ensure!(
            resolved.join("config").is_file(),
            "{} is not a Restic repository",
            resolved.display()
        );
        let target = RepoTarget::Local(resolved);
        let snaps = restic
            .snapshots(config, &target.restic_arg(), interrupt, None)?
            .unwrap_or_default();
        let groups = repo::group_snapshots(snaps);
        let host = resolve_repo_host(&target, &groups, args.source.host.as_deref())?;
        repo::verify_env_matches(&target, &host)?;
        return Ok((target, host, groups));
    }
    let host = match args.source.host.as_deref() {
        Some(h) => {
            manifest::check_host_name(h)?;
            h.to_owned()
        }
        None => manifest::host_name(config)?,
    };
    let (target, leftover) = repo::select_active(
        config,
        &host,
        args.source.remote,
        args.source.host.is_some(),
    )?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        remote::ensure_rclone_on_path()?;
    }
    let snaps = restic
        .snapshots(config, &target.restic_arg(), interrupt, None)?
        .unwrap_or_default();
    Ok((target, host, repo::group_snapshots(snaps)))
}

fn resolve_repo_host(
    target: &RepoTarget,
    groups: &[GroupedRun],
    explicit_host: Option<&str>,
) -> Result<String> {
    if let Some(host) = explicit_host {
        manifest::check_host_name(host)?;
        return Ok(host.to_owned());
    }
    let hosts: Vec<String> = groups
        .iter()
        .map(|g| g.host.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    match hosts.as_slice() {
        [] => bail!("no holo backup runs found in {}", target.restic_arg()),
        [only] => Ok(only.clone()),
        many => bail!(
            "repository {} holds runs for multiple hosts ({}); pass --host <host>",
            target.restic_arg(),
            many.join(", ")
        ),
    }
}

/// What the user still has to deploy after a restore.
enum Hint {
    Deploy,
    Start(Vec<String>),
}

impl Hint {
    fn new(wrote_config: bool, idle: Vec<String>) -> Option<Self> {
        if wrote_config {
            Some(Self::Deploy)
        } else if idle.is_empty() {
            None
        } else {
            Some(Self::Start(idle))
        }
    }
}

fn print_hint(config: &Config, hint: Option<Hint>) {
    match hint {
        Some(Hint::Deploy) => {
            note!("run `holo docker up` when ready to deploy the restored stacks");
        }
        Some(Hint::Start(apps)) => {
            let (stacks, startable) = startable_stacks_and_apps(config, &apps);
            if !stacks.is_empty() {
                note!(
                    "run `holo docker up {}` to start {}",
                    stacks.join(" "),
                    startable.join(", ")
                );
            }
        }
        None => {}
    }
}

fn startable_stacks_and_apps(config: &Config, apps: &[String]) -> (Vec<String>, Vec<String>) {
    let mut stacks = Vec::new();
    let mut startable = BTreeSet::new();
    for (name, root) in config.stacks() {
        if !holo_docker_core::target::is_enabled(root) {
            continue;
        }
        let Ok(services) = holo_docker_core::view::backup_services(root) else {
            continue;
        };
        let mut matched = false;
        for service in services {
            if service.enabled && apps.iter().any(|app| app == &service.name) {
                startable.insert(service.name);
                matched = true;
            }
        }
        if matched {
            stacks.push(name.clone());
        }
    }
    let ordered_apps = apps
        .iter()
        .filter(|app| startable.contains(app.as_str()))
        .cloned()
        .collect();
    (stacks, ordered_apps)
}

fn restore(
    args: &RestoreArgs,
    config: &Config,
    restic: &Restic,
    loaded: &LoadedRun,
    remap: Remap,
    interrupt: &Interrupt,
) -> Result<(ExitCode, Option<Hint>)> {
    let mut plan = Plan::build(args, config, restic, loaded, remap, Some(interrupt))?;
    plan.check_space_apply()?;
    let check_delta_space = matches!(plan.space, SpacePlan::DeferredSingleApp { .. });
    let status = plan.status();
    interrupt.check()?;
    plan.preload_seed_nodes(config, restic, &loaded.target, interrupt)?;
    interrupt.check()?;
    let mut wrote_config = false;
    let mut post_config = None;
    if let Some(staged) = plan.config {
        wrote_config = staged.apply(interrupt)?;
        let restored =
            Config::load().map_err(|_| anyhow::anyhow!("could not read the restored config"))?;
        config_snapshot::report_preferences(&restored);
        post_config = Some(restored);
    }
    interrupt.check()?;
    let nocow_by_app = resolve_restore_nocow(
        post_config.as_ref().unwrap_or(config),
        &plan.data,
        &plan.apps,
        interrupt,
    )?;
    interrupt.check()?;
    let idle = RestoreContext {
        config,
        post_config: post_config.as_ref(),
        restic,
        target: &loaded.target,
        data: &plan.data,
        remap,
        discard: args.discard_old,
        check_delta_space,
        nocow_by_app: &nocow_by_app,
        interrupt,
    }
    .execute(plan.apps)?;
    Ok((status, Hint::new(wrote_config, idle)))
}

fn resolve_restore_nocow(
    config: &Config,
    data: &Path,
    apps: &[AppRestore],
    interrupt: &Interrupt,
) -> Result<BTreeMap<String, Vec<PathBuf>>> {
    if apps.is_empty() || !has_btrfs_for_restore(data) {
        return Ok(BTreeMap::new());
    }
    let views_result = interrupt.with_cancel_handle(|cancel| {
        holo_docker_core::view::backup_view_cancellable(config, cancel)
    });
    interrupt.check()?;
    let Ok(views) = views_result else {
        warn!(
            "could not read stack views for btrfs nodatacow; restored files may stay \
             copy-on-write — check `holo system doctor` or run `holo system btrfs nocow`"
        );
        return Ok(BTreeMap::new());
    };
    let raw_data_dir = config.data_dir();
    let mut by_app: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for stack in views {
        let Ok(services) = stack.compose else {
            warn!(
                "could not resolve stack `{}` for btrfs nodatacow; restored files for its \
                 services may stay copy-on-write — check `holo system doctor` or run \
                 `holo system btrfs nocow`",
                stack.name
            );
            continue;
        };
        for service in services {
            collect_service_nocow(&service, &raw_data_dir, data, &mut by_app);
        }
    }
    for dirs in by_app.values_mut() {
        prune_relative_dirs(dirs);
    }
    Ok(by_app)
}

fn collect_service_nocow(
    service: &holo_docker_core::view::ComposeService,
    raw_data_dir: &Path,
    data: &Path,
    by_app: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    let Ok(pairs) = nocow::resolve_service_for_restore(
        &service.name,
        service.nocow_label.as_deref(),
        &service.mounts,
        raw_data_dir,
        data,
    ) else {
        return;
    };
    for (app_name, rel_dir) in pairs {
        by_app.entry(app_name).or_default().push(rel_dir);
    }
}

fn prune_relative_dirs(dirs: &mut Vec<PathBuf>) {
    dirs.sort_by(|a, b| {
        let depth = |p: &Path| {
            if p == Path::new(".") {
                0
            } else {
                p.components().count()
            }
        };
        depth(a).cmp(&depth(b)).then_with(|| a.cmp(b))
    });
    let mut kept: Vec<PathBuf> = Vec::with_capacity(dirs.len());
    for candidate in dirs.drain(..) {
        if kept
            .iter()
            .any(|ancestor| ancestor == Path::new(".") || candidate.starts_with(ancestor))
        {
            continue;
        }
        kept.push(candidate);
    }
    *dirs = kept;
}

fn has_btrfs_for_restore(data: &Path) -> bool {
    let mut probe = data;
    loop {
        match holo_sys::btrfs::is_btrfs_path(probe) {
            Ok(true) => return true,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let Some(parent) = probe.parent() else {
                    break;
                };
                probe = parent;
            }
            Ok(false) | Err(_) => break,
        }
    }
    holo_sys::mountinfo::read().is_ok_and(|raw| {
        holo_sys::mountinfo::parse(&raw)
            .into_iter()
            .any(|mount| mount.fstype == "btrfs" && mount.path.starts_with(data))
    })
}

struct Plan {
    config: Option<ConfigPlan>,
    data: PathBuf,
    apps: Vec<AppRestore>,
    space: SpacePlan,
    skipped_failed: bool,
}

impl Plan {
    fn build(
        args: &RestoreArgs,
        current: &Config,
        restic: &Restic,
        loaded: &LoadedRun,
        remap: Remap,
        interrupt: Option<&Interrupt>,
    ) -> Result<Self> {
        let (selected, skipped_failed) = if args.scope.config {
            (Vec::new(), false)
        } else {
            select(
                &loaded.manifest,
                &args.addresses,
                &loaded.groups,
                &MissingHintScope {
                    host: &loaded.group.host,
                    run_time: &loaded.manifest.time,
                    rejected_runs: &loaded.rejected_runs,
                },
            )?
        };
        let with_config = args.scope.config || (!args.scope.apps && args.addresses.is_empty());
        let cfg_snap_id = loaded
            .group
            .config
            .as_ref()
            .context("run has no promoted config snapshot")?
            .id
            .as_str();
        let config = with_config
            .then(|| {
                ConfigPlan::build_from_restic(
                    restic,
                    current,
                    &loaded.target,
                    cfg_snap_id,
                    &loaded.manifest,
                    remap.to,
                    args.overwrite_config,
                    interrupt,
                )
            })
            .transpose()?;
        let data = config.as_ref().map_or_else(
            || manifest::existing_prefix(&current.data_dir()),
            |cfg| Ok(cfg.data.clone()),
        )?;
        let (apps, space) = if args.scope.config {
            (Vec::new(), SpacePlan::Fits)
        } else {
            let names = config
                .as_ref()
                .map_or_else(|| registered(current), |cfg| Ok(cfg.services.clone()))?;
            let stacks: Vec<_> = current
                .stacks()
                .iter()
                .chain(config.iter().flat_map(|cfg| &cfg.stacks))
                .collect();
            plan_apps(
                restic,
                &loaded.target,
                &loaded.group,
                &data,
                &names,
                selected,
                &stacks,
                current,
                config.is_some(),
                interrupt,
            )?
        };
        leftovers(&data)?;
        if remap.from != remap.to {
            note!(
                "remap UID {} to {}, GID {} to {}",
                remap.from.uid,
                remap.to.uid,
                remap.from.gid,
                remap.to.gid
            );
        }
        Ok(Self {
            config,
            data,
            apps,
            space,
            skipped_failed,
        })
    }

    fn check_space_apply(&self) -> Result<()> {
        if let SpacePlan::Shortfall(shortfall) = &self.space {
            return Err(shortfall.format_error(&self.data));
        }
        Ok(())
    }

    fn preload_seed_nodes(
        &mut self,
        config: &Config,
        restic: &Restic,
        target: &RepoTarget,
        interrupt: &Interrupt,
    ) -> Result<()> {
        for app in &mut self.apps {
            if !app.seed_eligible {
                continue;
            }
            interrupt.check()?;
            app.nodes = Some(load_verified_app_nodes(
                restic,
                config,
                target,
                &app.name,
                &app.snap_id,
                Some(interrupt),
            )?);
        }
        Ok(())
    }

    fn check_space_dry_run(&self) -> Result<()> {
        match &self.space {
            SpacePlan::Fits => Ok(()),
            SpacePlan::DeferredSingleApp { app, needed, free } => {
                warn!(
                    "space unconfirmed for {app}: a full copy needs {}, {} free; restore will \
                     seed unchanged files from the live folder on btrfs and check space needed \
                     before stopping containers",
                    size(*needed),
                    size(*free),
                );
                Ok(())
            }
            SpacePlan::Shortfall(shortfall) => Err(shortfall.format_error(&self.data)),
        }
    }

    fn status(&self) -> ExitCode {
        if self.skipped_failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }

    fn preview(&self, current: &Config, discard: bool, interrupt: &Interrupt) -> Result<()> {
        if let Some(config) = &self.config {
            config.report();
        }
        if self.apps.is_empty() {
            return Ok(());
        }
        dry_run(current, &self.apps, &self.data, discard, interrupt)
    }
}

struct MissingHintScope<'a> {
    host: &'a str,
    run_time: &'a str,
    rejected_runs: &'a BTreeSet<String>,
}

fn select<'a>(
    manifest: &'a Manifest,
    addresses: &[String],
    groups: &[GroupedRun],
    hint_scope: &MissingHintScope<'_>,
) -> Result<(Vec<&'a Archive>, bool)> {
    let apps: BTreeMap<_, _> = manifest
        .archives
        .iter()
        .filter(|archive| archive.kind == Kind::App)
        .map(|archive| (archive.name.as_str(), archive))
        .collect();
    if addresses.is_empty() {
        let (complete, failed): (Vec<_>, Vec<_>) = apps
            .into_values()
            .partition(|app| app.status == Status::Complete);
        for app in &failed {
            warn!("skipping app {}: snapshot failed in this run", app.name);
        }
        return Ok((complete, !failed.is_empty()));
    }
    let mut selected = BTreeMap::new();
    for address in addresses {
        let (stack, name) = split_address(address);
        crate::apps::check_name(name)?;
        let app = apps
            .get(name)
            .filter(|app| stack.is_none_or(|stack| app.stack.as_deref() == Some(stack)))
            .with_context(|| missing_app_in_run_message(address, groups, hint_scope))?;
        ensure!(
            app.status == Status::Complete,
            "app {name}: snapshot failed in run {}",
            manifest.time
        );
        selected.insert(name, *app);
    }
    Ok((selected.into_values().collect(), false))
}

fn split_address(address: &str) -> (Option<&str>, &str) {
    address
        .split_once('/')
        .map_or((None, address), |(stack, name)| (Some(stack), name))
}

fn missing_app_in_run_message(
    address: &str,
    groups: &[GroupedRun],
    scope: &MissingHintScope<'_>,
) -> String {
    let (stack, name) = split_address(address);
    let newest = groups
        .iter()
        .filter(|g| {
            g.host == scope.host
                && g.time != scope.run_time
                && !scope.rejected_runs.contains(&g.time)
                && g.is_published()
        })
        .filter(|g| {
            g.apps
                .iter()
                .any(|app| app.app == name && stack.is_none_or(|s| app.stack == s))
        })
        .map(|g| g.time.as_str())
        .max();
    match newest {
        Some(other) => format!(
            "app `{address}` was not in run {}; newest candidate run tagged with `{address}` is {other}",
            scope.run_time
        ),
        None => format!("app `{address}` was not in run {}", scope.run_time),
    }
}

fn registered(config: &Config) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for root in config.stacks().values() {
        names.extend(
            holo_docker_core::view::backup_services(root)?
                .into_iter()
                .map(|service| service.name),
        );
    }
    Ok(names)
}

struct PlanContext<'a> {
    target: &'a RepoTarget,
    group: &'a GroupedRun,
    data: &'a Path,
    data_is_btrfs: bool,
    names: &'a BTreeSet<String>,
    host: &'a Host,
    time: &'a str,
    stacks: &'a [(&'a String, &'a PathBuf)],
    config_paths: Vec<PathBuf>,
}

impl PlanContext<'_> {
    fn plan_app(&self, archive: &Archive) -> Result<AppRestore> {
        let name = &archive.name;
        ensure!(self.names.contains(name), "app `{name}` is not registered");
        let stack = archive
            .stack
            .as_deref()
            .with_context(|| format!("app `{name}` has no stack in manifest"))?;
        let expected_canonical = archive
            .expected_canonical_id()
            .with_context(|| format!("app `{name}` has no snapshot ID in manifest"))?;
        let snap = self
            .group
            .find_app(name, stack, expected_canonical)
            .with_context(|| {
                format!(
                    "snapshot for app `{name}` ({expected_canonical}) is missing from {}",
                    self.target.restic_arg()
                )
            })?;
        let paths = Paths::new(self.data, name, self.time);
        if let Some(local_repo) = self.target.local_path() {
            config_snapshot::protect_repo(&manifest::existing_prefix(&paths.live)?, local_repo)?;
        }
        crate::apps::protect_stacks(self.stacks.iter().copied(), name, &paths.live)?;
        protect_config(&self.config_paths, name, &paths.live)?;
        paths.check(self.host)?;
        let seed_eligible = self.data_is_btrfs && extract::directory(&paths.live)?;
        Ok(AppRestore {
            name: name.clone(),
            snap_id: snap.id.clone(),
            bytes: archive.bytes_read,
            paths,
            seed_eligible,
            nodes: None,
        })
    }
}

#[derive(Clone, Copy)]
struct SpaceCheckScope<'a> {
    data: &'a Path,
    current: &'a Config,
    with_config: bool,
    on_btrfs: bool,
    free: u64,
}

fn plan_space(apps: &[AppRestore], scope: SpaceCheckScope<'_>) -> Result<SpacePlan> {
    let needed = apps
        .iter()
        .map(|app| app.bytes)
        .fold(0_u64, u64::saturating_add);
    if scope.free >= needed {
        return Ok(SpacePlan::Fits);
    }
    if !scope.with_config
        && let [only] = apps
        && only.seed_eligible
    {
        return Ok(SpacePlan::DeferredSingleApp {
            app: only.name.clone(),
            needed,
            free: scope.free,
        });
    }
    let current_names = registered(scope.current).unwrap_or_default();
    let current_data = manifest::existing_prefix(&scope.current.data_dir())?;
    let mut any_live = false;
    let mut needs_config_first = scope.data != current_data;
    let mut oversized = Vec::new();
    for app in apps {
        let has_live = extract::directory(&app.paths.live)?;
        any_live |= has_live;
        needs_config_first |= !current_names.contains(&app.name);
        if app.bytes > scope.free {
            oversized.push(OversizedApp {
                name: app.name.clone(),
                bytes: app.bytes,
                has_live,
            });
        }
    }
    Ok(SpacePlan::Shortfall(SpaceShortfall {
        needed,
        free: scope.free,
        total_apps: apps.len(),
        any_live,
        needs_config_first,
        on_btrfs: scope.on_btrfs,
        oversized,
    }))
}

fn load_verified_app_nodes(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    app_name: &str,
    snap_id: &str,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<RawLsNode>> {
    let app_root = format!("/apps/{app_name}");
    let nodes = restic
        .ls_exact_app_nodes(config, &target.restic_arg(), snap_id, &app_root, interrupt)
        .with_context(|| format!("list snapshot {snap_id} for app `{app_name}`"))?;
    ensure!(
        restore_seed::has_app_root_dir(&nodes),
        "snapshot {snap_id} for app `{app_name}` does not contain {app_root}"
    );
    Ok(nodes)
}

/// The configuration can sit beside the app. Only a path the exchange
/// would take away or replace prevents the restore.
pub(crate) fn protect_config(paths: &[PathBuf], name: &str, live: &Path) -> Result<()> {
    for path in paths {
        ensure!(
            !path.starts_with(live),
            "restoring app `{name}` would replace active configuration at {}. \
             Keep the holo configuration and its locks outside the app folder",
            path.display()
        );
    }
    Ok(())
}

/// Protect both the configuration folder (even a link out of the app)
/// and the targets of individual links into the app.
pub(crate) fn active_config_paths(config: &Config) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let [preferences, backup] = holo_config::lock_paths(config.path())?;
    for entry in [
        config.path(),
        config.env_path(),
        &preferences,
        &backup,
        &holo_docker_core::stack_locks_dir(config),
        &crate::stops::journal(config),
        &crate::run::state_path(config),
    ] {
        add_config_path(&mut paths, &std::path::absolute(entry)?)?;
    }
    Ok(paths)
}

fn add_config_path(paths: &mut Vec<PathBuf>, path: &Path) -> Result<()> {
    for entry in path.ancestors() {
        let Some(name) = entry.file_name() else {
            continue;
        };
        let parent = holo_sys::fs::parent_dir(entry);
        let parent = match parent.canonicalize() {
            Ok(dir) => dir,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("resolve {}", parent.display())),
        };
        let location = parent.join(name);
        if paths.contains(&location) {
            continue;
        }
        paths.push(location.clone());
        if location.is_symlink() {
            let target = fs::read_link(&location)
                .with_context(|| format!("read link {}", location.display()))?;
            add_config_path(paths, &parent.join(target))?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_apps(
    restic: &Restic,
    target: &RepoTarget,
    group: &GroupedRun,
    data: &Path,
    names: &BTreeSet<String>,
    selected: Vec<&Archive>,
    stacks: &[(&String, &PathBuf)],
    current: &Config,
    with_config: bool,
    interrupt: Option<&Interrupt>,
) -> Result<(Vec<AppRestore>, SpacePlan)> {
    let host = Host::read(data)?;
    let time = manifest::now()?;
    let data_is_btrfs = holo_sys::btrfs::is_btrfs_statfs(data).unwrap_or(false);
    let ctx = PlanContext {
        target,
        group,
        data,
        data_is_btrfs,
        names,
        host: &host,
        time: &time,
        stacks,
        config_paths: active_config_paths(current)?,
    };
    let apps: Vec<AppRestore> = selected
        .into_iter()
        .map(|archive| ctx.plan_app(archive))
        .collect::<Result<_>>()?;
    let root_checks: Vec<(&str, &str)> = apps
        .iter()
        .map(|app| (app.snap_id.as_str(), app.name.as_str()))
        .collect();
    restic.verify_app_root_dirs(current, &target.restic_arg(), &root_checks, interrupt)?;
    let free = manifest::free_space(data)?;
    let space = plan_space(
        &apps,
        SpaceCheckScope {
            data,
            current,
            with_config,
            on_btrfs: data_is_btrfs,
            free,
        },
    )?;
    Ok((apps, space))
}

const DRY_RUN_DOCKER_TIMEOUT: Duration = Duration::from_secs(30);

fn dry_run(
    config: &Config,
    apps: &[AppRestore],
    data: &Path,
    discard: bool,
    interrupt: &Interrupt,
) -> Result<()> {
    let containers = Containers::read_cancellable(config, interrupt, DRY_RUN_DOCKER_TIMEOUT)?;
    for app in apps {
        let paths = &app.paths;
        note!(
            "restore {} ({}) to {}",
            app.name,
            size(app.bytes),
            paths.live.display()
        );
        if extract::directory(&paths.live)? {
            if discard {
                detail!("discard the old app folder after containers restart");
            } else {
                detail!("move the old app folder to {}", paths.old.display());
            }
        }
        for target in containers.for_restore(&paths.live, data)?.iter().rev() {
            detail!("stop container {}", target.name);
        }
    }
    Ok(())
}

struct RestoreContext<'a> {
    config: &'a Config,
    post_config: Option<&'a Config>,
    restic: &'a Restic,
    target: &'a RepoTarget,
    data: &'a Path,
    remap: Remap,
    discard: bool,
    check_delta_space: bool,
    nocow_by_app: &'a BTreeMap<String, Vec<PathBuf>>,
    interrupt: &'a Interrupt,
}

impl RestoreContext<'_> {
    fn execute(&self, apps: Vec<AppRestore>) -> Result<Vec<String>> {
        let mut idle = Vec::new();
        if apps.is_empty() {
            return Ok(idle);
        }
        prepare_data(self.data)?;
        let helper =
            Helper::prepare(self.config, self.interrupt)?.with_extra_mask(self.post_config);
        for app in apps {
            self.interrupt.check()?;
            let name = app.name.clone();
            if !self.restore_app(&helper, app)? {
                idle.push(name);
            }
        }
        Ok(idle)
    }

    fn restore_app(&self, helper: &Helper<'_>, mut app: AppRestore) -> Result<bool> {
        let summary = self.stage_app_restore(helper, &mut app)?;
        let name = app.name;
        let paths = app.paths;
        if summary.bytes_skipped > 0 {
            detail!(
                "reused {} from live folder, restored {}",
                size(summary.bytes_skipped),
                size(summary.bytes_restored),
            );
        }

        let mut stopped = self.stop_or_cleanup(helper, &name, &paths)?;
        let restarted = stopped.any();
        // Once exchange begins, NEVER run recursive remove_cleanup on `paths.wrap`:
        // if renaming swapped-out live data to `paths.old` fails, original data
        // resides inside `paths.wrap/apps/<app>`.
        finish_exchange(helper.exchange(self.data, &paths), stopped.start())?;
        if let Err(err) = helper.remove_empty_wrapper(self.data, &paths.wrap) {
            warn!(
                "restore wrapper {} was not empty and stays on disk: {err:#}",
                paths.wrap.display()
            );
        }
        if self.discard {
            helper.remove(self.data, &paths.old)?;
        } else if paths.old.is_dir() {
            note!("old data is in {}", paths.old.display());
        }
        done!("restored {name}");
        Ok(restarted)
    }

    fn stage_app_restore(
        &self,
        helper: &Helper<'_>,
        app: &mut AppRestore,
    ) -> Result<crate::restic::RestoreSummary> {
        let declared_nocow = self
            .nocow_by_app
            .get(&app.name)
            .map_or(&[][..], Vec::as_slice);
        let nodes = self.resolve_app_nodes(app, declared_nocow)?;
        let verified_nocow = nodes.as_deref().map_or_else(Vec::new, |entries| {
            restore_post::verified_nocow_dirs(entries, declared_nocow)
        });
        let seed_dir = prepare_seed_dir(app.seed_eligible, nodes.as_deref(), &verified_nocow)?;

        step!("restoring {}", app.name);
        let outcome = match self.run_restore_helper(
            helper,
            app,
            &verified_nocow,
            seed_dir.as_ref().map(tempfile::TempDir::path),
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                // Strictly pre-exchange: safe to remove the root-owned staging wrapper.
                cleanup_extract_stage(helper, self.data, &app.paths.wrap);
                return Err(err).with_context(|| format!("restore {}", app.name));
            }
        };
        drop(seed_dir);
        match outcome {
            ResticRestoreOutcome::Restored(summary) => Ok(summary),
            ResticRestoreOutcome::SpaceShortfall(check) => {
                cleanup_extract_stage(helper, self.data, &app.paths.wrap);
                Err(format_deferred_space_error(self.data, &app.name, check))
            }
        }
    }

    fn resolve_app_nodes(
        &self,
        app: &mut AppRestore,
        declared_nocow: &[PathBuf],
    ) -> Result<Option<Vec<RawLsNode>>> {
        if let Some(nodes) = app.nodes.take() {
            return Ok(Some(nodes));
        }
        if !app.seed_eligible && declared_nocow.is_empty() {
            return Ok(None);
        }
        Ok(Some(load_verified_app_nodes(
            self.restic,
            self.config,
            self.target,
            &app.name,
            &app.snap_id,
            Some(self.interrupt),
        )?))
    }

    fn run_restore_helper(
        &self,
        helper: &Helper<'_>,
        app: &AppRestore,
        nocow_dirs: &[PathBuf],
        seed_list_dir: Option<&Path>,
    ) -> Result<ResticRestoreOutcome> {
        let live_dir = seed_list_dir.map(|_| app.paths.live.as_path());
        let check_delta_space = self.check_delta_space && seed_list_dir.is_some();
        let run_with = |local_repo: Option<&Path>, bridge_dir: Option<&Path>| {
            helper.restic_restore(&ResticRestoreRequest {
                data_dir: self.data,
                app_name: &app.name,
                snap_id: &app.snap_id,
                wrap_dir: &app.paths.wrap,
                live_dir,
                remap: self.remap,
                nocow_dirs,
                exclude_btrfs_xattrs: !nocow_dirs.is_empty(),
                seed_list_dir,
                check_delta_space,
                local_repo,
                bridge_dir,
                restic: self.restic,
            })
        };
        match self.target {
            RepoTarget::Local(repo_path) => run_with(Some(repo_path), None),
            RepoTarget::Remote { rclone_path, .. } => bridge::with_bridge(
                rclone_path,
                self.restic.drive_chunk_size(),
                self.interrupt,
                |text| {
                    crate::restic::sanitize(
                        self.config,
                        self.post_config,
                        self.restic.password(),
                        text,
                    )
                },
                |bridge_dir| run_with(None, Some(bridge_dir)),
            ),
        }
    }

    fn stop_or_cleanup(
        &self,
        helper: &Helper<'_>,
        app: &str,
        paths: &Paths,
    ) -> Result<Stopped<'_>> {
        match stop_for_restore(self.config, app, &paths.live, self.data, self.interrupt) {
            Ok(stopped) => Ok(stopped),
            Err(err) => Err(match helper.remove_cleanup(self.data, &paths.wrap) {
                Ok(()) => err,
                Err(cleanup) => {
                    warn!(
                        "the unpacked copy stays in {}; remove it",
                        paths.wrap.display()
                    );
                    err.context(format!("could not remove the staged app: {cleanup:#}"))
                }
            }),
        }
    }
}

fn prepare_seed_dir(
    seed_eligible: bool,
    nodes: Option<&[RawLsNode]>,
    verified_nocow: &[PathBuf],
) -> Result<Option<tempfile::TempDir>> {
    if !seed_eligible {
        return Ok(None);
    }
    let dir = crate::restic::runtime_temp_dir("holo-restore-seed-")?;
    restore_seed::write_seed_file_list(dir.path(), nodes.unwrap_or(&[]), verified_nocow)?;
    Ok(Some(dir))
}

fn cleanup_extract_stage(helper: &Helper<'_>, data: &Path, wrap: &Path) {
    if fs::symlink_metadata(wrap).is_ok()
        && let Err(cleanup) = helper.remove_cleanup(data, wrap)
    {
        warn!(
            "the unpacked copy stays in {}; remove it ({cleanup:#})",
            wrap.display()
        );
    }
}

fn finish_exchange(exchanged: Result<()>, started: Result<()>) -> Result<()> {
    if let Err(start_err) = started {
        if let Err(exchange_err) = exchanged
            && !exchange_err.is::<Cancelled>()
        {
            warn!("exchange app folders failed: {exchange_err:#}");
        }
        return Err(start_err);
    }
    exchanged
}

fn prepare_data(data: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(data)
        .with_context(|| format!("prepare data_dir {}", data.display()))
}

fn stop_for_restore<'a>(
    config: &'a Config,
    app: &str,
    live: &Path,
    data: &Path,
    interrupt: &Interrupt,
) -> Result<Stopped<'a>> {
    let targets = Containers::read(config)?.for_restore(live, data)?;
    Stopped::stop(config, app, targets, interrupt)
}

fn leftovers(data: &Path) -> Result<()> {
    let entries = match fs::read_dir(data) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).with_context(|| format!("list {}", data.display())),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with('.') || !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some(message) = leftover_note(&name) {
            note!("{} {message}", entry.path().display());
        }
    }
    Ok(())
}

fn leftover_note(name: &str) -> Option<&'static str> {
    if name.contains(".replaced-") {
        Some("holds old data from an earlier restore; remove it when you no longer need it")
    } else if name.contains(".restore-") {
        Some(
            "is left from an interrupted restore; it holds an unfinished copy, or your old data if the restore stopped at its last step; check it before you remove it",
        )
    } else if name.contains(".nocow-old-") {
        Some(
            "holds old Copy-on-Write data from an earlier nocow migration; remove it when you no longer need it",
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    proptest::proptest! {
        #[test]
        fn proptest_nested_nocow_declarations_keep_only_the_outermost_directories(
            roots in proptest::collection::btree_set("db[a-z]{1,6}", 1..8),
            depth in 1usize..8,
        ) {
            let mut dirs = Vec::new();
            let mut expected = BTreeSet::new();
            for root in roots {
                let parent = PathBuf::from(&root);
                let sibling = PathBuf::from(format!("{root}-old"));
                dirs.push(parent.join("sub/".repeat(depth)));
                dirs.push(sibling.clone());
                dirs.push(parent.clone());
                dirs.push(parent.clone());
                expected.extend([parent, sibling]);
            }
            prune_relative_dirs(&mut dirs);
            assert_eq!(dirs, expected.into_iter().collect::<Vec<_>>());

            dirs.push(PathBuf::from("."));
            prune_relative_dirs(&mut dirs);
            assert_eq!(dirs, [PathBuf::from(".")]);
        }
    }

    #[test]
    fn restore_protects_the_link_to_the_config_folder_under_an_alias() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("real");
        let app = data.join("alpha");
        fs::create_dir_all(&app).unwrap();
        symlink(&data, dir.path().join("alias")).unwrap();
        symlink(dir.path(), app.join("config")).unwrap();
        let path = dir.path().join("alias/alpha/config/config.toml");
        let config = Config::load_from(path, |_| None).unwrap();
        let paths = active_config_paths(&config).unwrap();
        let err = protect_config(&paths, "alpha", &app).unwrap_err();
        assert!(err.to_string().contains("app `alpha`"));
        protect_config(&paths, "beta", &data.join("beta")).unwrap();
    }

    #[test]
    fn restore_protects_backup_state_toml_and_locks() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let paths = active_config_paths(&config).unwrap();
        for name in ["locks", "backup-stopped", "backup-state.toml"] {
            let err = protect_config(&paths, name, &dir.path().join(name)).unwrap_err();
            assert!(err.to_string().contains(&format!("app `{name}`")), "{err}");
        }
    }

    #[test]
    fn startable_hint_omits_disabled_services_and_disabled_stacks() {
        let dir = tempfile::tempdir().unwrap();
        let active_apps = dir.path().join("apps");
        let active_media = dir.path().join("media");
        let disabled_stack = dir.path().join("paused");
        for svc in [
            active_apps.join("alpha"),
            active_apps.join("beta"),
            active_media.join("delta"),
            disabled_stack.join("gamma"),
        ] {
            fs::create_dir_all(&svc).unwrap();
            fs::write(svc.join("compose.yml"), "services: {}\n").unwrap();
        }
        fs::write(active_apps.join("beta/.disabled"), "").unwrap();
        fs::write(disabled_stack.join(".disabled"), "").unwrap();

        let config_path = dir.path().join("config.toml");
        fs::write(
            &config_path,
            format!(
                "[stacks]\napps = {:?}\nmedia = {:?}\npaused = {:?}\n",
                active_apps.display().to_string(),
                active_media.display().to_string(),
                disabled_stack.display().to_string(),
            ),
        )
        .unwrap();
        let config = Config::load_from(config_path, |_| None).unwrap();

        assert_eq!(
            startable_stacks_and_apps(&config, &["beta".to_owned()]),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            startable_stacks_and_apps(&config, &["gamma".to_owned()]),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            startable_stacks_and_apps(
                &config,
                &[
                    "gamma".to_owned(),
                    "delta".to_owned(),
                    "alpha".to_owned(),
                    "beta".to_owned(),
                ]
            ),
            (
                vec!["apps".to_owned(), "media".to_owned()],
                vec!["delta".to_owned(), "alpha".to_owned()]
            )
        );
    }

    #[test]
    fn space_shortfall_hints_match_oversized_and_multi_app_cases() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let data = Path::new("/opt");
        let plex = |has_live| OversizedApp {
            name: "plex".to_owned(),
            bytes: 293 * GIB,
            has_live,
        };
        let shortfall =
            |needed, free, total_apps, any_live, needs_config_first, on_btrfs, oversized| {
                SpaceShortfall {
                    needed,
                    free,
                    total_apps,
                    any_live,
                    needs_config_first,
                    on_btrfs,
                    oversized,
                }
            };
        let cases: [(SpaceShortfall, &[&str], &[&str]); 6] = [
            (
                shortfall(120 * GIB, 80 * GIB, 2, true, false, false, Vec::new()),
                &[
                    "need 120.0 GiB, 80.0 GiB free",
                    "restore one app at a time with --discard-old",
                ],
                &["--config", "live folder"],
            ),
            (
                shortfall(120 * GIB, 80 * GIB, 2, true, true, false, Vec::new()),
                &[
                    "restore config first with --config",
                    "restore one app at a time with --discard-old",
                ],
                &[],
            ),
            (
                shortfall(120 * GIB, 80 * GIB, 2, false, true, false, Vec::new()),
                &["free space in data_dir first"],
                &["--discard-old", "--config"],
            ),
            (
                shortfall(
                    302 * GIB,
                    158 * GIB,
                    10,
                    true,
                    false,
                    false,
                    vec![plex(true)],
                ),
                &[
                    "plex (293.0 GiB) exceeds free space",
                    "restore other apps separately",
                    "move the live folder to another filesystem",
                ],
                &["--config", "on btrfs"],
            ),
            (
                shortfall(
                    293 * GIB,
                    158 * GIB,
                    1,
                    true,
                    false,
                    false,
                    vec![plex(true)],
                ),
                &[
                    "plex (293.0 GiB) exceeds free space",
                    "move the live folder to another filesystem",
                ],
                &["restore other apps separately"],
            ),
            (
                shortfall(
                    293 * GIB,
                    158 * GIB,
                    1,
                    false,
                    false,
                    true,
                    vec![plex(false)],
                ),
                &["free space in data_dir first"],
                &["live folder", "on btrfs"],
            ),
        ];
        assert_shortfall_cases(data, &cases);
    }

    #[test]
    fn space_shortfall_hints_suggest_btrfs_single_app_reuse() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let data = Path::new("/opt");
        let plex = || OversizedApp {
            name: "plex".to_owned(),
            bytes: 293 * GIB,
            has_live: true,
        };
        let btrfs_shortfall = |needed, total_apps, needs_config_first| SpaceShortfall {
            needed,
            free: 158 * GIB,
            total_apps,
            any_live: true,
            needs_config_first,
            on_btrfs: true,
            oversized: vec![plex()],
        };
        let cases: [(SpaceShortfall, &[&str], &[&str]); 3] = [
            (
                btrfs_shortfall(302 * GIB, 10, false),
                &[
                    "plex (293.0 GiB) exceeds free space",
                    "restore plex individually to reuse unchanged live data on btrfs",
                    "restore other apps separately",
                ],
                &["--config"],
            ),
            (
                btrfs_shortfall(302 * GIB, 10, true),
                &[
                    "restore config first with --config",
                    "restore plex individually to reuse unchanged live data on btrfs",
                    "restore other apps separately",
                ],
                &[],
            ),
            (
                btrfs_shortfall(293 * GIB, 1, true),
                &[
                    "restore config first with --config",
                    "restore plex individually to reuse unchanged live data on btrfs",
                ],
                &["restore other apps separately"],
            ),
        ];
        assert_shortfall_cases(data, &cases);

        let mixed = SpaceShortfall {
            needed: 400 * GIB,
            free: 50 * GIB,
            total_apps: 4,
            any_live: true,
            needs_config_first: false,
            on_btrfs: true,
            oversized: vec![
                OversizedApp {
                    name: "plex".to_owned(),
                    bytes: 200 * GIB,
                    has_live: true,
                },
                OversizedApp {
                    name: "radarr".to_owned(),
                    bytes: 100 * GIB,
                    has_live: true,
                },
                OversizedApp {
                    name: "sonarr".to_owned(),
                    bytes: 90 * GIB,
                    has_live: false,
                },
            ],
        };
        assert_shortfall_cases(
            data,
            &[(
                mixed,
                &[
                    "restore plex, radarr individually to reuse unchanged live data on btrfs",
                    "restore other apps separately",
                    "free space in data_dir before restoring sonarr",
                ],
                &["each oversized app"],
            )],
        );
    }

    fn assert_shortfall_cases(data: &Path, cases: &[(SpaceShortfall, &[&str], &[&str])]) {
        for (item, must_have, must_lack) in cases {
            let msg = item.format_error(data).to_string();
            for needle in *must_have {
                assert!(msg.contains(needle), "missing `{needle}` in `{msg}`");
            }
            for needle in *must_lack {
                assert!(!msg.contains(needle), "unexpected `{needle}` in `{msg}`");
            }
        }
    }

    #[test]
    fn space_plan_defers_only_single_app_apps_only_btrfs_with_live_folder() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("opt");
        fs::create_dir_all(data.join("plex")).unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            format!("data_dir = {:?}\n", data.display().to_string()),
        )
        .unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();

        let make_app = |name: &str, bytes: u64, seed_eligible: bool| AppRestore {
            name: name.to_owned(),
            snap_id: "snap".to_owned(),
            bytes,
            paths: Paths::new(&data, name, "20261224T000000Z"),
            seed_eligible,
            nodes: None,
        };

        // Single-app, apps-only, btrfs + live folder -> deferred.
        let deferred = plan_space(
            &[make_app("plex", 200 * GIB, true)],
            SpaceCheckScope {
                data: &data,
                current: &config,
                with_config: false,
                on_btrfs: true,
                free: 100 * GIB,
            },
        )
        .unwrap();
        assert_eq!(
            deferred,
            SpacePlan::DeferredSingleApp {
                app: "plex".to_owned(),
                needed: 200 * GIB,
                free: 100 * GIB,
            }
        );

        // Full restore (with_config = true) -> upfront shortfall even for 1 app on btrfs.
        assert!(matches!(
            plan_space(
                &[make_app("plex", 200 * GIB, true)],
                SpaceCheckScope {
                    data: &data,
                    current: &config,
                    with_config: true,
                    on_btrfs: true,
                    free: 100 * GIB,
                },
            )
            .unwrap(),
            SpacePlan::Shortfall(SpaceShortfall { on_btrfs: true, .. })
        ));

        // Multi-app or non-seeded -> upfront shortfall.
        assert!(matches!(
            plan_space(
                &[
                    make_app("plex", 200 * GIB, true),
                    make_app("radarr", GIB, false)
                ],
                SpaceCheckScope {
                    data: &data,
                    current: &config,
                    with_config: false,
                    on_btrfs: true,
                    free: 100 * GIB,
                },
            )
            .unwrap(),
            SpacePlan::Shortfall(_)
        ));
        assert!(matches!(
            plan_space(
                &[make_app("plex", 200 * GIB, false)],
                SpaceCheckScope {
                    data: &data,
                    current: &config,
                    with_config: false,
                    on_btrfs: false,
                    free: 100 * GIB,
                },
            )
            .unwrap(),
            SpacePlan::Shortfall(_)
        ));
    }

    #[test]
    fn deferred_space_error_reports_delta_reserve_total_and_free_in_binary_units() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let err = format_deferred_space_error(
            Path::new("/opt"),
            "plex",
            RestoreSpaceCheck {
                estimated: 120 * GIB,
                reserve: GIB,
                free: 100 * GIB,
            },
        )
        .to_string();
        for needle in [
            "plex needs 120.0 GiB to restore plus 1.0 GiB reserve (121.0 GiB total)",
            "100.0 GiB free",
            "move the live folder to another filesystem",
        ] {
            assert!(err.contains(needle), "missing `{needle}` in `{err}`");
        }
    }

    #[test]
    fn missing_app_in_run_suggests_newest_published_run_for_same_host_and_stack() {
        use crate::repo::{AppSnapshot, ConfigSummaryTags, RunState};
        use crate::restic::Snapshot;

        let make_snap = |id: &str, host: &str| Snapshot {
            id: id.to_owned(),
            original: None,
            hostname: host.to_owned(),
            tags: Vec::new(),
            summary: None,
        };
        let make_group =
            |host: &str, time: &str, published: bool, apps: &[(&str, &str)]| GroupedRun {
                host: host.to_owned(),
                time: time.to_owned(),
                config: published.then(|| make_snap("cfg", host)),
                config_tags: published.then(|| ConfigSummaryTags {
                    state: RunState::Complete,
                    apps_total: apps.len(),
                    complete_apps: apps.len(),
                    logical_bytes: 0,
                    modes: Vec::new(),
                }),
                extra_configs: Vec::new(),
                pending_configs: Vec::new(),
                apps: apps
                    .iter()
                    .map(|(stack, app)| AppSnapshot {
                        app: (*app).to_owned(),
                        stack: (*stack).to_owned(),
                        mode: "live".to_owned(),
                        snapshot: make_snap("app", host),
                    })
                    .collect(),
            };

        let groups = vec![
            make_group("host-a", "20261224T202559Z", true, &[("media", "tautulli")]),
            make_group("host-a", "20261224T193000Z", true, &[("media", "plex")]),
            make_group("host-a", "20261224T190000Z", false, &[("media", "plex")]),
            make_group("host-b", "20261224T180000Z", true, &[("media", "plex")]),
            make_group("host-a", "20261224T144305Z", true, &[("media", "plex")]),
            make_group("host-a", "20261224T135637Z", true, &[("media", "plex")]),
            make_group("host-a", "20261224T120000Z", true, &[("other", "plex")]),
        ];
        let rejected: BTreeSet<String> = ["20261224T193000Z".to_owned()].into_iter().collect();
        let scope = MissingHintScope {
            host: "host-a",
            run_time: "20261224T202559Z",
            rejected_runs: &rejected,
        };

        assert_eq!(
            missing_app_in_run_message("plex", &groups, &scope),
            "app `plex` was not in run 20261224T202559Z; newest candidate run tagged with `plex` is 20261224T144305Z"
        );
        assert_eq!(
            missing_app_in_run_message("other/plex", &groups, &scope),
            "app `other/plex` was not in run 20261224T202559Z; newest candidate run tagged with `other/plex` is 20261224T120000Z"
        );
        assert_eq!(
            missing_app_in_run_message("missing/plex", &groups, &scope),
            "app `missing/plex` was not in run 20261224T202559Z"
        );
        assert_eq!(
            missing_app_in_run_message("nope", &groups, &scope),
            "app `nope` was not in run 20261224T202559Z"
        );
    }

    #[test]
    fn resolve_repo_host_select_registered_and_small_helpers_cover_branches() {
        use crate::repo::{ConfigSummaryTags, RunState};
        use crate::restic::Snapshot;

        let mk_group = |host: &str| GroupedRun {
            host: host.into(),
            time: "20261220T030000Z".into(),
            config: Some(Snapshot {
                id: "c1".into(),
                original: None,
                hostname: host.into(),
                tags: Vec::new(),
                summary: None,
            }),
            config_tags: Some(ConfigSummaryTags {
                state: RunState::Complete,
                apps_total: 0,
                complete_apps: 0,
                logical_bytes: 0,
                modes: Vec::new(),
            }),
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: Vec::new(),
        };
        let target = RepoTarget::Local(PathBuf::from("/bak/repo"));
        assert_eq!(
            resolve_repo_host(&target, &[mk_group("nuc")], None).unwrap(),
            "nuc"
        );
        assert_eq!(
            resolve_repo_host(&target, &[], Some("explicit")).unwrap(),
            "explicit"
        );
        assert!(resolve_repo_host(&target, &[], None).is_err());
        assert!(resolve_repo_host(&target, &[mk_group("a"), mk_group("b")], None).is_err());

        assert_select_and_nocow_helpers();
        assert_finish_exchange_leftovers_and_hints();
    }

    fn assert_select_and_nocow_helpers() {
        let mut failed_app = Archive::new(Kind::App, "radarr".into(), Some("media".into()), "live");
        failed_app.status = Status::Failed;
        let ok_app = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        let manifest = Manifest {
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
            archives: vec![
                Archive::new(Kind::Config, "holo".into(), None, "live"),
                ok_app,
                failed_app,
            ],
        };
        let scope = MissingHintScope {
            host: "nuc",
            run_time: "20261220T030000Z",
            rejected_runs: &BTreeSet::new(),
        };
        let (all_ok, had_failed) = select(&manifest, &[], &[], &scope).unwrap();
        assert_eq!(
            (all_ok.len(), all_ok[0].name.as_str(), had_failed),
            (1, "plex", true)
        );

        let (explicit, exp_failed) =
            select(&manifest, &["media/plex".into()], &[], &scope).unwrap();
        assert_eq!((explicit.len(), exp_failed), (1, false));
        assert!(select(&manifest, &["other/plex".into()], &[], &scope).is_err());
        assert!(select(&manifest, &["radarr".into()], &[], &scope).is_err());

        let mut dirs = vec![PathBuf::from("a/b"), PathBuf::from("c"), PathBuf::from("a")];
        prune_relative_dirs(&mut dirs);
        assert_eq!(dirs, vec![PathBuf::from("a"), PathBuf::from("c")]);
        let mut with_dot = vec![PathBuf::from("db"), PathBuf::from(".")];
        prune_relative_dirs(&mut with_dot);
        assert_eq!(with_dot, vec![PathBuf::from(".")]);

        let mut by_app = BTreeMap::new();
        let svc = holo_docker_core::view::ComposeService {
            name: "plex".into(),
            backup_labels: BTreeMap::new(),
            binds: Vec::new(),
            volumes: Vec::new(),
            nocow_label: Some("/config/db".into()),
            mounts: vec![nocow::Mount {
                target: PathBuf::from("/config/db"),
                kind: nocow::MountKind::Bind {
                    source: PathBuf::from("/data/plex/db"),
                    read_only: false,
                },
            }],
        };
        collect_service_nocow(&svc, Path::new("/data"), Path::new("/data"), &mut by_app);
        assert_eq!(by_app.get("plex"), Some(&vec![PathBuf::from("db")]));
    }

    fn assert_finish_exchange_leftovers_and_hints() {
        assert!(finish_exchange(Ok(()), Ok(())).is_ok());
        assert!(finish_exchange(Err(anyhow::anyhow!("ex")), Ok(())).is_err());
        let (res1, logs1) = crate::test_support::capture_logs(|| {
            finish_exchange(Err(anyhow::anyhow!("ex")), Err(anyhow::anyhow!("st")))
        });
        assert!(
            res1.is_err() && logs1.contains("exchange app folders failed"),
            "{logs1}"
        );
        let (res2, logs2) = crate::test_support::capture_logs(|| {
            finish_exchange(Err(Cancelled.into()), Err(anyhow::anyhow!("st")))
        });
        assert!(
            res2.is_err() && !logs2.contains("exchange app folders failed"),
            "{logs2}"
        );

        assert_eq!(
            (
                leftover_note(".a.replaced-1").unwrap().contains("old data"),
                leftover_note(".a.restore-1")
                    .unwrap()
                    .contains("interrupted"),
                leftover_note(".a.nocow-old-1").unwrap().contains("nocow"),
                leftover_note(".other").is_none(),
            ),
            (true, true, true, true)
        );

        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let data = root.join("data");
        leftovers(&data).unwrap();
        prepare_data(&data).unwrap();
        fs::create_dir(data.join(".plex.replaced-1")).unwrap();
        fs::create_dir(data.join("plex.replaced-1")).unwrap();
        fs::write(data.join(".file.replaced-1"), "").unwrap();
        let ((), lo_logs) = crate::test_support::capture_logs(|| leftovers(&data).unwrap());
        assert!(
            lo_logs.contains(".plex.replaced-1")
                && !lo_logs.contains("data/plex.replaced-1")
                && !lo_logs.contains(".file.replaced-1"),
            "{lo_logs}"
        );
        assert!(leftovers(&data.join(".file.replaced-1")).is_err());

        assert_seed_dir_and_plan_space_boundaries(&root);
    }

    fn assert_seed_dir_and_plan_space_boundaries(root: &Path) {
        let nodes = vec![RawLsNode {
            raw_rel: b"db.bin".to_vec(),
            kind: "file".into(),
            size: 12,
        }];
        assert!(
            prepare_seed_dir(false, Some(&nodes), &[])
                .unwrap()
                .is_none()
        );
        let seed_dir = prepare_seed_dir(true, Some(&nodes), &[]).unwrap().unwrap();
        assert_eq!(
            fs::read(seed_dir.path().join(restore_seed::SEED_LIST_FILE)).unwrap(),
            b"db.bin\0"
        );

        let data = root.join("d-live");
        let other_data = root.join("d-other");
        let stack = root.join("stack");
        fs::create_dir_all(data.join("a1")).unwrap();
        fs::create_dir_all(stack.join("a1")).unwrap();
        fs::write(stack.join("a1/compose.yml"), "services: {}\n").unwrap();
        let cfg_path = root.join("c.toml");
        fs::write(
            &cfg_path,
            format!(
                "data_dir = {:?}\n[stacks]\napps = {:?}\n",
                data.display().to_string(),
                stack.display().to_string()
            ),
        )
        .unwrap();
        let cfg = Config::load_from(cfg_path, |_| None).unwrap();
        assert_eq!(
            registered(&cfg).unwrap(),
            ["a1".to_owned()].into_iter().collect()
        );

        // Non-NotFound parent error fails; NotFound parent continues to existing ancestors.
        let reg = root.join("reg-file");
        fs::write(&reg, "").unwrap();
        let mut paths = Vec::new();
        assert!(add_config_path(&mut paths, &reg.join("sub/config.toml")).is_err());
        add_config_path(&mut paths, &root.join("missing-dir/sub/config.toml")).unwrap();
        assert!(paths.contains(&root.join("missing-dir")), "{paths:?}");

        assert_plan_space_boundaries(&cfg, &data, &other_data);
        assert_plan_space_and_status_methods(&data);
        assert_print_hints(&cfg);
    }

    fn assert_plan_space_boundaries(cfg: &Config, data: &Path, other_data: &Path) {
        let mk_app = |name: &str, bytes: u64| AppRestore {
            name: name.into(),
            snap_id: "s1".into(),
            bytes,
            paths: Paths::new(data, name, "20261220T030000Z"),
            seed_eligible: false,
            nodes: None,
        };
        assert_eq!(
            plan_space(
                &[mk_app("a1", 100)],
                SpaceCheckScope {
                    data,
                    current: cfg,
                    with_config: false,
                    on_btrfs: false,
                    free: 100,
                }
            )
            .unwrap(),
            SpacePlan::Fits
        );
        for (target_data, apps, expect_cfg_first, expect_oversized) in [
            (data, vec![mk_app("a1", 101)], false, &["a1"][..]),
            (other_data, vec![mk_app("a1", 101)], true, &["a1"][..]),
            (
                data,
                vec![mk_app("a1", 100), mk_app("a2", 101)],
                true,
                &["a2"][..],
            ),
        ] {
            let sf = plan_space(
                &apps,
                SpaceCheckScope {
                    data: target_data,
                    current: cfg,
                    with_config: false,
                    on_btrfs: false,
                    free: 100,
                },
            )
            .unwrap();
            match sf {
                SpacePlan::Shortfall(s) => {
                    let oversized_names: Vec<&str> =
                        s.oversized.iter().map(|o| o.name.as_str()).collect();
                    assert_eq!(
                        (s.any_live, s.needs_config_first, oversized_names.as_slice()),
                        (true, expect_cfg_first, expect_oversized)
                    );
                }
                other => panic!("expected shortfall, got {other:?}"),
            }
        }
    }

    fn assert_plan_space_and_status_methods(data: &Path) {
        let shortfall_plan = Plan {
            config: None,
            data: data.to_path_buf(),
            apps: Vec::new(),
            space: SpacePlan::Shortfall(SpaceShortfall {
                needed: 200,
                free: 50,
                total_apps: 1,
                any_live: false,
                needs_config_first: false,
                on_btrfs: false,
                oversized: Vec::new(),
            }),
            skipped_failed: true,
        };
        assert!(shortfall_plan.check_space_apply().is_err());
        assert!(shortfall_plan.check_space_dry_run().is_err());
        assert_eq!(shortfall_plan.status(), ExitCode::FAILURE);

        let deferred_plan = Plan {
            space: SpacePlan::DeferredSingleApp {
                app: "plex".into(),
                needed: 200,
                free: 50,
            },
            skipped_failed: false,
            ..shortfall_plan
        };
        deferred_plan.check_space_apply().unwrap();
        let (res, logs) = crate::test_support::capture_logs(|| deferred_plan.check_space_dry_run());
        res.unwrap();
        assert!(logs.contains("space unconfirmed for plex"), "{logs}");
        assert_eq!(deferred_plan.status(), ExitCode::SUCCESS);
    }

    fn assert_print_hints(cfg: &Config) {
        let ((), h_logs) = crate::test_support::capture_logs(|| {
            print_hint(cfg, None);
            print_hint(cfg, Some(Hint::Deploy));
            print_hint(cfg, Some(Hint::Start(vec!["a1".into()])));
        });
        let ((), empty_start_logs) = crate::test_support::capture_logs(|| {
            print_hint(cfg, Some(Hint::Start(vec!["missing".into()])));
        });
        assert!(
            h_logs.contains("holo docker up` when ready")
                && h_logs.contains("holo docker up apps` to start a1")
                && empty_start_logs.is_empty(),
            "h_logs={h_logs}\nempty={empty_start_logs}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn paths_check_has_btrfs_and_resolve_restore_nocow_work_in_isolated_probe() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTORE_MOUNT_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_restore_mount_probe();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let work_dir = crate::test_support::clean_tempdir();
        let root = work_dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let btrfs_root = root.join("btrfs-root");
        fs::create_dir_all(data.join("mounted")).unwrap();
        fs::create_dir_all(data.join("parent/child")).unwrap();
        fs::create_dir_all(data.join("btrfs-child")).unwrap();
        fs::create_dir_all(data.join("ext4-only/sub")).unwrap();
        fs::create_dir_all(&btrfs_root).unwrap();
        fs::write(btrfs_root.join("reg"), b"x").unwrap();
        let btrfs_state = root.join("btrfs-state");
        fs::write(
            &btrfs_state,
            format!(
                "root {}\nnonbtrfs {}\n",
                btrfs_root.display(),
                data.display()
            ),
        )
        .unwrap();
        let mi = root.join("mountinfo");
        fs::write(
            &mi,
            format!(
                "10 1 0:40 / / rw - ext4 /dev/sda1 rw\n\
                 11 10 0:41 / {} rw - ext4 /dev/sda2 rw\n\
                 12 10 0:42 / {} rw - ext4 /dev/sda3 rw\n\
                 13 10 0:43 / {} rw - btrfs /dev/sda4 rw\n\
                 14 10 0:44 / {} rw - ext4 /dev/sda5 rw\n",
                data.join("mounted").display(),
                data.join("parent/child").display(),
                data.join("btrfs-child").display(),
                data.join("ext4-only/sub").display(),
            ),
        )
        .unwrap();
        crate::test_support::write_exec_script(
            &bin_root.join("docker"),
            &format!(
                "#!/bin/sh\nprintf '{{\"services\":{{\"plex\":{{\"labels\":{{\"holo.btrfs.nocow\":\"/config/db\"}},\"volumes\":[{{\"type\":\"bind\",\"source\":\"{}/plex/db\",\"target\":\"/config/db\"}}]}}}}}}\\n'\nexit 0\n",
                data.display()
            ),
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "restore::tests::paths_check_has_btrfs_and_resolve_restore_nocow_work_in_isolated_probe",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("HOLO_TEST_ROOT", &root)
            .env("HOLO_TEST_MOUNTINFO", &mi)
            .env("HOLO_TEST_BTRFS_NOCOW", &btrfs_state)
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
    fn run_restore_mount_probe() {
        let root = PathBuf::from(std::env::var_os("HOLO_TEST_ROOT").unwrap());
        let data = root.join("data");
        let host = Host::read(&data).unwrap();
        Paths::new(&data, "fresh", "T1").check(&host).unwrap();
        assert!(Paths::new(&data, "mounted", "T1").check(&host).is_err());
        assert!(Paths::new(&data, "parent", "T1").check(&host).is_err());
        let existing_wrap = Paths::new(&data, "fresh", "T2");
        fs::create_dir(&existing_wrap.wrap).unwrap();
        assert!(existing_wrap.check(&host).is_err());

        assert_has_btrfs_for_restore(&root, &data);

        let stack = root.join("stacks/media");
        fs::create_dir_all(stack.join("plex")).unwrap();
        fs::write(stack.join(".holo-stack"), "").unwrap();
        fs::write(stack.join("plex/compose.yml"), "services: {}\n").unwrap();
        let cfg_path = root.join("config.toml");
        fs::write(
            &cfg_path,
            format!(
                "data_dir = {:?}\n[stacks]\nmedia = {:?}\n",
                data.display().to_string(),
                stack.display().to_string()
            ),
        )
        .unwrap();
        let cfg = Config::load_from(cfg_path, |_| None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();
        assert!(
            resolve_restore_nocow(&cfg, &data, &[], &interrupt)
                .unwrap()
                .is_empty()
        );
        let app = AppRestore {
            name: "plex".into(),
            snap_id: "s1".into(),
            bytes: 10,
            paths: Paths::new(&data, "plex", "T1"),
            seed_eligible: false,
            nodes: None,
        };
        let resolved = resolve_restore_nocow(&cfg, &data, &[app], &interrupt).unwrap();
        assert_eq!(resolved.get("plex"), Some(&vec![PathBuf::from("db")]));
    }

    #[cfg(debug_assertions)]
    fn assert_has_btrfs_for_restore(root: &Path, data: &Path) {
        for (path, expected) in [
            (data.to_path_buf(), true),
            (root.join("btrfs-root/deep/missing"), true),
            (root.join("btrfs-root/reg/child"), false),
            (data.join("ext4-only"), false),
            (root.join("other/missing"), false),
        ] {
            assert_eq!(has_btrfs_for_restore(&path), expected, "{}", path.display());
        }
    }

    const FAKE_RESTORE_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
cmd=""
target=""
snap=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--target" ]; then target="$a"; fi
  case "$a" in
    snapshots|dump|ls|restore|cat) cmd="$a" ;;
  esac
  if [ "$cmd" = "ls" ] && [ "$a" != "ls" ] && [ "$a" != "--json" ] && [ "$a" != "--no-cache" ] && [ "$a" != "--no-lock" ] && [ "$prev" != "-r" ] && [ "$prev" != "--password-file" ]; then
    snap="$a"
  fi
  prev="$a"
done
case "$cmd" in
  cat)
    printf '{"nodes":[{"name":"plex","type":"dir"}]}\n'
    exit 0
    ;;
  snapshots)
    printf '[{"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:100","modes:live"]},{"id":"a1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:plex","stack:media","mode:live"]}]\n'
    exit 0
    ;;
  ls)
    if [ "$snap" = "c1" ]; then
      printf '{"message_type":"node","path":"/config/config.toml","type":"file"}\n{"message_type":"node","path":"/config/env.toml","type":"file"}\n'
    elif [ -f "$XDG_CACHE_HOME/bad-root" ]; then
      printf '{"message_type":"node","path":"/other/file","type":"file"}\n'
    else
      printf '{"message_type":"node","path":"/apps/plex","type":"dir"}\n{"message_type":"node","path":"/apps/plex/db","type":"dir"}\n{"message_type":"node","path":"/apps/plex/db.bin","type":"file","size":100}\n'
    fi
    exit 0
    ;;
  dump)
    for a in "$@"; do
      if [ "$a" = "/config/env.toml" ]; then
        printf 'SECRET = "arch-secret"\n'
        exit 0
      fi
    done
    /bin/cat "$XDG_CACHE_HOME/manifest.toml"
    exit 0
    ;;
  restore)
    /bin/mkdir -p "$target/config" "$target/stacks/0/plex"
    /bin/cat "$XDG_CACHE_HOME/manifest.toml" > "$target/manifest.toml"
    /bin/cat "$XDG_CACHE_HOME/archived-config.toml" > "$target/config/config.toml"
    printf 'SECRET = "arch-secret"\n' > "$target/config/env.toml"
    printf 'services:\n  plex:\n    image: busybox\n' > "$target/stacks/0/plex/compose.yml"
    exit 0
    ;;
esac
exit 1
"#;

    const FAKE_RESTORE_DOCKER: &str = r#"#!/bin/sh
case "$XDG_CACHE_HOME" in
  /*) [ -d "$XDG_CACHE_HOME" ] && printf '%s %s\n' "$1" "$2" >> "$XDG_CACHE_HOME/docker.log" ;;
esac
case "$1" in
  image) exit 0 ;;
  ps)
    if [ -f "$XDG_CACHE_HOME/running" ]; then printf 'aa11\n'; fi
    exit 0
    ;;
  inspect)
    /bin/cat "$XDG_CACHE_HOME/inspect.json" 2>/dev/null || true
    exit 0
    ;;
  stop)
    if [ -f "$XDG_CACHE_HOME/stop-fail" ]; then printf 'stop boom\n' >&2; exit 1; fi
    printf 'stop %s\n' "$2" >> "$XDG_CACHE_HOME/events.log"
    exit 0
    ;;
  start)
    printf 'start %s\n' "$2" >> "$XDG_CACHE_HOME/events.log"
    exit 0
    ;;
  run)
    if [ "$2" = "--rm" ]; then
      # Drain stdin for restic-restore helper; check subcommand in last args.
      case "$*" in
        *"restic-restore"*)
          /bin/cat > "$XDG_CACHE_HOME/restore-payload.json"
          if [ -f "$XDG_CACHE_HOME/shortfall" ]; then
            printf '{"holo_event":"space_shortfall","estimated":200,"reserve":10,"free":50}\n'
            exit 42
          fi
          if [ -f "$XDG_CACHE_HOME/reused" ]; then
            printf '{"message_type":"summary","bytes_restored":10,"bytes_skipped":90}\n'
          else
            printf '{"message_type":"summary","bytes_restored":100,"bytes_skipped":0}\n'
          fi
          exit 0
          ;;
        *"exchange"*)
          printf 'exchange\n' >> "$XDG_CACHE_HOME/events.log"
          printf 'exchange\n' >> "$XDG_CACHE_HOME/helper-ops.log"
          exit 0
          ;;
        *"remove"*)
          last=""
          for a in "$@"; do last="$a"; done
          printf 'remove:%s\n' "$last" >> "$XDG_CACHE_HOME/helper-ops.log"
          exit 0
          ;;
      esac
    fi
    exit 0
    ;;
esac
exit 1
"#;

    #[test]
    fn restore_run_plan_preview_and_execute_work_end_to_end_with_fake_tools() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTORE_E2E_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_restore_e2e_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let cache = bin_root.join("cache");
        fs::create_dir_all(&cache).unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_RESTORE_RESTIC);
        crate::test_support::write_exec_script(&bin_root.join("docker"), FAKE_RESTORE_DOCKER);
        crate::test_support::write_exec_script(
            &bin_root.join("rclone"),
            "#!/bin/sh\n/bin/cat > /dev/null\nexit 0\n",
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "restore::tests::restore_run_plan_preview_and_execute_work_end_to_end_with_fake_tools",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache)
            .env("XDG_CONFIG_HOME", bin_root.join("xdg-cfg"))
            .env("XDG_RUNTIME_DIR", bin_root.join("rt"))
            .env("RESTIC_PASSWORD", "res-pw")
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

    fn run_restore_e2e_probe(root: &Path) {
        let cache = PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        let xdg_cfg = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap());
        let data = root.join("data");
        let bak = root.join("bak");
        let stack = root.join("stacks/media");
        fs::create_dir_all(data.join("plex")).unwrap();
        fs::create_dir_all(bak.join("repo")).unwrap();
        fs::write(bak.join("repo/config"), "{}").unwrap();
        fs::create_dir_all(stack.join("plex")).unwrap();
        fs::write(stack.join("plex/compose.yml"), "services: {}\n").unwrap();

        let cfg_path = xdg_cfg.join("holo/config.toml");
        let archived_cfg = format!(
            "hostname = \"nuc\"\ndata_dir = {:?}\nbackup_dir = {:?}\nuid = \"1000\"\ngid = \"1000\"\n[stacks]\nmedia = {:?}\n",
            data.display().to_string(),
            bak.display().to_string(),
            stack.display().to_string(),
        );
        fs::write(cache.join("archived-config.toml"), &archived_cfg).unwrap();
        fs::write(
            cache.join("manifest.toml"),
            format!(
                "format = 2\nversion = \"0.32.0\"\ntime = \"20261220T030000Z\"\nhost = \"nuc\"\ndata_dir = {:?}\ndefault_stacks_dir = false\nuid = 999\ngid = 999\n\n[[stacks]]\nname = \"media\"\npath = {:?}\nlabels_unread = false\n\n[[archives]]\nkind = \"config\"\nname = \"holo\"\nmode = \"live\"\nsnapshot_id = \"c1\"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = \"complete\"\n\n[[archives]]\nkind = \"app\"\nname = \"plex\"\nstack = \"media\"\nmode = \"live\"\nsnapshot_id = \"a1\"\ncanonical_id = \"a1\"\nsize = 50\nbytes_read = 100\nfiles = 1\nrules = []\nskipped = []\nstatus = \"complete\"\n",
                data.display().to_string(),
                stack.display().to_string(),
            ),
        )
        .unwrap();
        let cfg = Config::load_from(cfg_path, |k| match k {
            "HOLO_DATA_DIR" => Some(data.display().to_string()),
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();

        verify_restore_cli_config_and_preview(&cfg, &bak, &data, &cache);
        verify_restore_context_execute(&cfg, &bak, &data, &cache);
    }

    fn verify_restore_cli_config_and_preview(cfg: &Config, bak: &Path, data: &Path, cache: &Path) {
        let mk_args = |config_only: bool, dry: bool, repo: Option<PathBuf>| RestoreArgs {
            run: "latest".into(),
            addresses: Vec::new(),
            scope: Scope {
                apps: !config_only,
                config: config_only,
            },
            source: Source {
                remote: false,
                host: None,
                repo,
            },
            overwrite_config: true,
            discard_old: false,
            dry_run: dry,
        };
        assert_eq!(
            run(&mk_args(true, true, None), cfg).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!cfg.path().exists(), "dry-run must not write config.toml");
        assert_eq!(
            run(&mk_args(true, false, None), cfg).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(cfg.path().is_file(), "apply must write config.toml");
        assert_eq!(
            run(&mk_args(true, true, Some(bak.join("repo"))), cfg).unwrap(),
            ExitCode::SUCCESS
        );
        // Command errors returned by `run` must redact RESTIC_PASSWORD via `_archived_mask`.
        let bad_data = bak.parent().unwrap().join("res-pw-file");
        fs::write(&bad_data, "").unwrap();
        let saved_archived = fs::read_to_string(cache.join("archived-config.toml")).unwrap();
        fs::write(
            cache.join("archived-config.toml"),
            format!(
                "hostname = \"nuc\"\ndata_dir = {:?}\nbackup_dir = {:?}\nuid = \"1000\"\ngid = \"1000\"\n",
                bad_data.display().to_string(),
                bak.display().to_string(),
            ),
        )
        .unwrap();
        let secret_err = format!("{:#}", run(&mk_args(true, true, None), cfg).unwrap_err());
        fs::write(cache.join("archived-config.toml"), saved_archived).unwrap();
        assert!(
            secret_err.contains("********-file") && !secret_err.contains("res-pw"),
            "{secret_err}"
        );

        let restic = Restic::prepare(cfg, cache, None, None).unwrap();
        let interrupt = Interrupt::new(cfg).unwrap();
        let reloaded = Config::load_from(cfg.path().to_path_buf(), |k| match k {
            "HOLO_DATA_DIR" => Some(data.display().to_string()),
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let args_apps = mk_args(false, true, None);
        let loaded = load_restore_run(&args_apps, &reloaded, &restic, Some(&interrupt)).unwrap();
        assert_eq!(
            load_archived_secrets(
                &restic,
                &reloaded,
                &loaded.target,
                &loaded.group,
                Some(&interrupt)
            )
            .unwrap(),
            vec!["arch-secret".to_owned()]
        );

        verify_restore_plan_preview_and_nodes(
            &reloaded, &restic, &loaded, &args_apps, data, cache, &interrupt,
        );
    }

    fn verify_restore_plan_preview_and_nodes(
        reloaded: &Config,
        restic: &Restic,
        loaded: &LoadedRun,
        args_apps: &RestoreArgs,
        data: &Path,
        cache: &Path,
        interrupt: &Interrupt,
    ) {
        let remap = Remap {
            from: Owner { uid: 999, gid: 999 },
            to: Owner::current(reloaded),
        };
        assert_plan_build_config_and_remap_modes(
            reloaded, restic, loaded, args_apps, remap, interrupt,
        );

        let mut plan =
            Plan::build(args_apps, reloaded, restic, loaded, remap, Some(interrupt)).unwrap();
        assert!(plan.config.is_none() && !plan.apps[0].seed_eligible);
        plan.check_space_apply().unwrap();
        plan.check_space_dry_run().unwrap();
        assert_eq!(plan.status(), ExitCode::SUCCESS);
        plan.apps[0].seed_eligible = true;
        plan.preload_seed_nodes(reloaded, restic, &loaded.target, interrupt)
            .unwrap();
        let preloaded = plan.apps[0].nodes.as_ref().unwrap();
        assert!(
            preloaded.contains(&RawLsNode {
                raw_rel: b"db.bin".to_vec(),
                kind: "file".into(),
                size: 100,
            }),
            "{preloaded:?}"
        );

        fs::write(cache.join("running"), "").unwrap();
        fs::write(
            cache.join("inspect.json"),
            format!(
                "\"aa11\" \"/plex\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"RW\":true}}] \"bridge\" null false false\n",
                data.join("plex").display()
            ),
        )
        .unwrap();
        let ((), keep_logs) =
            crate::test_support::capture_logs(|| plan.preview(reloaded, false, interrupt).unwrap());
        let ((), discard_logs) =
            crate::test_support::capture_logs(|| plan.preview(reloaded, true, interrupt).unwrap());
        assert!(
            keep_logs.contains("move the old app folder")
                && !keep_logs.contains("discard the old app folder")
                && keep_logs.contains("stop container plex"),
            "{keep_logs}"
        );
        assert!(
            discard_logs.contains("discard the old app folder")
                && !discard_logs.contains("move the old app folder")
                && discard_logs.contains("stop container plex"),
            "{discard_logs}"
        );
        fs::remove_file(cache.join("running")).unwrap();

        fs::write(cache.join("bad-root"), "").unwrap();
        assert!(
            load_verified_app_nodes(restic, reloaded, &loaded.target, "plex", "a1", None).is_err()
        );
        fs::remove_file(cache.join("bad-root")).unwrap();
    }

    fn assert_plan_build_config_and_remap_modes(
        reloaded: &Config,
        restic: &Restic,
        loaded: &LoadedRun,
        args_apps: &RestoreArgs,
        remap: Remap,
        interrupt: &Interrupt,
    ) {
        let full_args = RestoreArgs {
            run: args_apps.run.clone(),
            addresses: Vec::new(),
            scope: Scope {
                apps: false,
                config: false,
            },
            source: Source {
                remote: false,
                host: None,
                repo: None,
            },
            overwrite_config: true,
            discard_old: false,
            dry_run: true,
        };
        let (full_plan, remap_logs) = crate::test_support::capture_logs(|| {
            Plan::build(&full_args, reloaded, restic, loaded, remap, Some(interrupt)).unwrap()
        });
        assert!(
            full_plan.config.is_some()
                && full_plan.apps.len() == 1
                && !full_plan.apps[0].seed_eligible
                && remap_logs.contains("remap UID 999 to "),
            "{remap_logs}"
        );

        let same_owner = Remap {
            from: remap.to,
            to: remap.to,
        };
        let addr_args = RestoreArgs {
            addresses: vec!["plex".into()],
            ..full_args
        };
        let (addr_plan, same_logs) = crate::test_support::capture_logs(|| {
            Plan::build(
                &addr_args,
                reloaded,
                restic,
                loaded,
                same_owner,
                Some(interrupt),
            )
            .unwrap()
        });
        assert!(
            addr_plan.config.is_none()
                && addr_plan.apps.len() == 1
                && !same_logs.contains("remap UID "),
            "{same_logs}"
        );
    }

    fn verify_restore_context_execute(cfg: &Config, bak: &Path, data: &Path, cache: &Path) {
        let restic = Restic::prepare(cfg, cache, None, None).unwrap();
        let interrupt = Interrupt::new(cfg).unwrap();
        let target = RepoTarget::Local(bak.join("repo"));
        let mut nocow = BTreeMap::new();
        nocow.insert("plex".to_owned(), vec![PathBuf::from("db")]);
        let ctx = RestoreContext {
            config: cfg,
            post_config: None,
            restic: &restic,
            target: &target,
            data,
            remap: Remap {
                from: Owner { uid: 999, gid: 999 },
                to: Owner::current(cfg),
            },
            discard: true,
            check_delta_space: true,
            nocow_by_app: &nocow,
            interrupt: &interrupt,
        };
        assert_eq!(ctx.execute(Vec::new()).unwrap(), Vec::<String>::new());

        let mk_app = |time: &str, seed: bool| AppRestore {
            name: "plex".into(),
            snap_id: "a1".into(),
            bytes: 100,
            paths: Paths::new(data, "plex", time),
            seed_eligible: seed,
            nodes: None,
        };
        fs::write(cache.join("reused"), "").unwrap();
        let (idle, reuse_logs) =
            crate::test_support::capture_logs(|| ctx.execute(vec![mk_app("T1", true)]).unwrap());
        fs::remove_file(cache.join("reused")).unwrap();
        let payload = fs::read_to_string(cache.join("restore-payload.json")).unwrap();
        assert!(
            idle == ["plex"]
                && reuse_logs.contains("reused 90 B from live folder")
                && payload.contains("\"check_delta_space\":true")
                && payload.contains("\"nocow_dirs\":[\"db\"]")
                && payload.contains("\"exclude_btrfs_xattrs\":true"),
            "idle={idle:?}\nlogs={reuse_logs}\npayload={payload}"
        );

        // Running container restarted in stop -> exchange -> start order; bytes_skipped == 0 logs no reuse.
        let events_path = cache.join("events.log");
        let before_t2 = fs::read_to_string(&events_path).unwrap_or_default();
        fs::write(cache.join("running"), "").unwrap();
        let (idle2, plain_logs) =
            crate::test_support::capture_logs(|| ctx.execute(vec![mk_app("T2", false)]).unwrap());
        let after_t2 = fs::read_to_string(&events_path).unwrap();
        let t2_events: Vec<&str> = after_t2[before_t2.len()..].lines().collect();
        assert!(
            idle2.is_empty()
                && !plain_logs.contains("reused ")
                && t2_events == ["stop aa11", "exchange", "start aa11"],
            "idle2={idle2:?}\nevents={t2_events:?}\nlogs={plain_logs}"
        );

        // Stop failure runs remove-cleanup on wrap dir; SpaceShortfall cleans up and returns Err.
        fs::write(cache.join("stop-fail"), "").unwrap();
        assert!(ctx.execute(vec![mk_app("T3", false)]).is_err());
        fs::remove_file(cache.join("stop-fail")).unwrap();
        fs::remove_file(cache.join("running")).unwrap();

        fs::write(cache.join("shortfall"), "").unwrap();
        let sf_wrap = Paths::new(data, "plex", "T4").wrap;
        fs::create_dir(&sf_wrap).unwrap();
        assert!(ctx.execute(vec![mk_app("T4", true)]).is_err());
        fs::remove_file(cache.join("shortfall")).unwrap();
        let ops = fs::read_to_string(cache.join("helper-ops.log")).unwrap();
        assert!(
            ops.contains("exchange\n")
                && ops.contains(".plex.replaced-T1")
                && ops.contains(".plex.restore-T3")
                && ops.contains(".plex.restore-T4"),
            "{ops}"
        );

        assert_resolve_app_nodes_and_no_delta_space(&ctx, data, cache);
    }

    fn assert_resolve_app_nodes_and_no_delta_space(
        ctx: &RestoreContext<'_>,
        data: &Path,
        cache: &Path,
    ) {
        let mk_app = |time: &str, seed: bool| AppRestore {
            name: "plex".into(),
            snap_id: "a1".into(),
            bytes: 100,
            paths: Paths::new(data, "plex", time),
            seed_eligible: seed,
            nodes: None,
        };
        assert!(
            ctx.resolve_app_nodes(&mut mk_app("R1", false), &[])
                .unwrap()
                .is_none()
        );
        assert!(
            ctx.resolve_app_nodes(&mut mk_app("R2", true), &[])
                .unwrap()
                .is_some()
        );
        assert!(
            ctx.resolve_app_nodes(&mut mk_app("R3", false), &[PathBuf::from("db")])
                .unwrap()
                .is_some()
        );

        let no_delta_ctx = RestoreContext {
            check_delta_space: false,
            ..*ctx
        };
        assert_eq!(
            no_delta_ctx.execute(vec![mk_app("T5", true)]).unwrap(),
            vec!["plex".to_owned()]
        );
        let no_delta_payload = fs::read_to_string(cache.join("restore-payload.json")).unwrap();
        assert!(
            no_delta_payload.contains("\"check_delta_space\":false"),
            "{no_delta_payload}"
        );
    }
}
