//! `holo restore`: restores config, stacks, and app snapshots directly from a
//! local, remote, or explicit `--repo` Restic repository.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use holo_config::{BackupLock, Config};
use holo_docker_core::nocow;
use holo_log::{detail, done, note, size, step};
use tracing::warn;

use crate::bridge;
use crate::config_snapshot::{self, ConfigPlan};
use crate::extract::{self, Owner, Remap};
use crate::helper::{Helper, ResticRestoreRequest};
use crate::inspect::load_published_run;
use crate::manifest::{self, Archive, Kind, Manifest, Status};
use crate::remote;
use crate::repo::{self, GroupedRun, RepoTarget};
use crate::restic::Restic;
use crate::restore_post;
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
}

struct OversizedApp {
    name: String,
    bytes: u64,
    has_live: bool,
}

struct SpaceShortfall {
    needed: u64,
    free: u64,
    total_apps: usize,
    any_live: bool,
    needs_config_first: bool,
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
            let hint = match (self.any_live, self.needs_config_first) {
                (true, true) => {
                    "restore config first with --config, then restore one app at a time with \
                     --discard-old, or free space in data_dir first"
                }
                (true, false) => {
                    "restore one app at a time with --discard-old, or free space in data_dir first"
                }
                (false, _) => "free space in data_dir first",
            };
            return anyhow::anyhow!("{base}; {hint}");
        }
        let names = self
            .oversized
            .iter()
            .map(|app| format!("{} ({})", app.name, size(app.bytes)))
            .collect::<Vec<_>>()
            .join(", ");
        let has_live = self.oversized.iter().any(|app| app.has_live);
        let has_smaller = self.total_apps > self.oversized.len();
        let separate = if self.needs_config_first {
            "restore config first with --config and restore other apps separately"
        } else {
            "restore other apps separately"
        };
        let hint = match (has_live, has_smaller) {
            (true, true) => format!(
                "{separate}, or verify the backup, stop containers, and move the live folder \
                 to another filesystem (or free space) first"
            ),
            (true, false) => "verify the backup, stop containers, and move the live folder \
                 to another filesystem (or free space) first"
                .to_owned(),
            (false, true) => format!("{separate}, or free space in data_dir first"),
            (false, false) => "free space in data_dir first".to_owned(),
        };
        let verb = if self.oversized.len() == 1 {
            "exceeds"
        } else {
            "exceed"
        };
        anyhow::anyhow!("{base}; {names} {verb} free space — {hint}")
    }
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
    let interrupt = if args.dry_run {
        crate::run::prepare(config, &env_pass, true)?;
        None
    } else {
        let interrupt = Interrupt::new(config)?;
        interrupt.finish("restore", crate::run::prepare(config, &env_pass, false))?;
        Some(interrupt)
    };
    let restic = prepare_restic(args, config, interrupt.as_ref())?;
    let (target, group, manifest) = load_restore_run(args, config, &restic, interrupt.as_ref())?;
    let mut extra_secrets =
        load_archived_secrets(&restic, config, &target, &group, interrupt.as_ref())?;
    if !restic.password().is_empty() {
        extra_secrets.push(restic.password().to_owned());
    }
    let _archived_mask = holo_log::mask_secrets(extra_secrets);
    let remap = Remap {
        from: Owner {
            uid: manifest.uid,
            gid: manifest.gid,
        },
        to: Owner::current(config),
    };
    let res = if let Some(interrupt) = interrupt {
        let result = restore(
            args, config, &restic, &target, &group, &manifest, remap, &interrupt,
        );
        interrupt.finish("restore", result).map(|(status, hint)| {
            print_hint(config, hint);
            status
        })
    } else {
        Plan::build(
            args, config, &restic, &target, &group, &manifest, remap, None,
        )
        .and_then(|plan| {
            plan.preview(config, args.discard_old)?;
            plan.check_space()?;
            Ok(plan.status())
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

fn prepare_restic(
    args: &RestoreArgs,
    config: &Config,
    interrupt: Option<&Interrupt>,
) -> Result<Restic> {
    let check = || -> Result<Restic> {
        let restic = Restic::prepare(config, repo::cache_dir(), None, None)?;
        if !args.scope.config {
            restic.ensure_static()?;
            let exe = std::env::current_exe()?
                .canonicalize()
                .context("find the holo executable")?;
            crate::restic::ensure_static_elf(&exe, "holo")?;
        }
        Ok(restic)
    };
    match interrupt {
        Some(int) => int.finish("restore", check()),
        None => check(),
    }
}

fn load_restore_run(
    args: &RestoreArgs,
    config: &Config,
    restic: &Restic,
    interrupt: Option<&Interrupt>,
) -> Result<(RepoTarget, GroupedRun, Manifest)> {
    let load = || -> Result<(RepoTarget, GroupedRun, Manifest)> {
        let (target, host, groups) = select_target_and_groups(args, config, restic, interrupt)?;
        let repo_arg = target.restic_arg();
        let (group, manifest) = load_published_run(
            restic, config, &repo_arg, &groups, &host, &args.run, interrupt,
        )?;
        Ok((target, group.clone(), manifest))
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
            if !stacks.is_empty() && !startable.is_empty() {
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

#[allow(clippy::too_many_arguments)]
fn restore(
    args: &RestoreArgs,
    config: &Config,
    restic: &Restic,
    target: &RepoTarget,
    group: &GroupedRun,
    manifest: &Manifest,
    remap: Remap,
    interrupt: &Interrupt,
) -> Result<(ExitCode, Option<Hint>)> {
    let plan = Plan::build(
        args,
        config,
        restic,
        target,
        group,
        manifest,
        remap,
        Some(interrupt),
    )?;
    plan.check_space()?;
    let status = plan.status();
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
        target,
        data: &plan.data,
        remap,
        discard: args.discard_old,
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
    space_shortfall: Option<SpaceShortfall>,
    skipped_failed: bool,
}

impl Plan {
    #[allow(clippy::too_many_arguments)]
    fn build(
        args: &RestoreArgs,
        current: &Config,
        restic: &Restic,
        target: &RepoTarget,
        group: &GroupedRun,
        manifest: &Manifest,
        remap: Remap,
        interrupt: Option<&Interrupt>,
    ) -> Result<Self> {
        let (selected, skipped_failed) = if args.scope.config {
            (Vec::new(), false)
        } else {
            select(manifest, &args.addresses)?
        };
        let with_config = args.scope.config || (!args.scope.apps && args.addresses.is_empty());
        let cfg_snap_id = group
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
                    target,
                    cfg_snap_id,
                    manifest,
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
        let (apps, space_shortfall) = if args.scope.config {
            (Vec::new(), None)
        } else {
            let names = config
                .as_ref()
                .map_or_else(|| registered(current), |cfg| Ok(cfg.services.clone()))?;
            let stacks: Vec<_> = current
                .stacks()
                .iter()
                .chain(config.iter().flat_map(|cfg| &cfg.stacks))
                .collect();
            plan_apps(target, group, &data, &names, selected, &stacks, current)?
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
            space_shortfall,
            skipped_failed,
        })
    }

    fn check_space(&self) -> Result<()> {
        if let Some(shortfall) = &self.space_shortfall {
            return Err(shortfall.format_error(&self.data));
        }
        Ok(())
    }

    fn status(&self) -> ExitCode {
        if self.skipped_failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }

    fn preview(&self, current: &Config, discard: bool) -> Result<()> {
        if let Some(config) = &self.config {
            config.report();
        }
        if self.apps.is_empty() {
            return Ok(());
        }
        dry_run(current, &self.apps, &self.data, discard)
    }
}

fn select<'a>(manifest: &'a Manifest, addresses: &[String]) -> Result<(Vec<&'a Archive>, bool)> {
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
        let (stack, name) = address
            .split_once('/')
            .map_or((None, address.as_str()), |(stack, name)| {
                (Some(stack), name)
            });
        crate::apps::check_name(name)?;
        let app = apps
            .get(name)
            .filter(|app| stack.is_none_or(|stack| app.stack.as_deref() == Some(stack)))
            .with_context(|| format!("app `{address}` was not in run {}", manifest.time))?;
        ensure!(
            app.status == Status::Complete,
            "app {name}: snapshot failed in run {}",
            manifest.time
        );
        selected.insert(name, *app);
    }
    Ok((selected.into_values().collect(), false))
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
        Ok(AppRestore {
            name: name.clone(),
            snap_id: snap.id.clone(),
            bytes: archive.bytes_read,
            paths,
        })
    }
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

fn plan_apps(
    target: &RepoTarget,
    group: &GroupedRun,
    data: &Path,
    names: &BTreeSet<String>,
    selected: Vec<&Archive>,
    stacks: &[(&String, &PathBuf)],
    current: &Config,
) -> Result<(Vec<AppRestore>, Option<SpaceShortfall>)> {
    let host = Host::read(data)?;
    let time = manifest::now()?;
    let ctx = PlanContext {
        target,
        group,
        data,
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
    let needed = apps
        .iter()
        .map(|app| app.bytes)
        .fold(0_u64, u64::saturating_add);
    let free = manifest::free_space(data)?;
    let shortfall = if free < needed {
        let current_names = registered(current).unwrap_or_default();
        let current_data = manifest::existing_prefix(&current.data_dir())?;
        let mut any_live = false;
        let mut needs_config_first = data != current_data;
        let mut oversized = Vec::new();
        for app in &apps {
            let has_live = extract::directory(&app.paths.live)?;
            any_live |= has_live;
            needs_config_first |= !current_names.contains(&app.name);
            if app.bytes > free {
                oversized.push(OversizedApp {
                    name: app.name.clone(),
                    bytes: app.bytes,
                    has_live,
                });
            }
        }
        Some(SpaceShortfall {
            needed,
            free,
            total_apps: apps.len(),
            any_live,
            needs_config_first,
            oversized,
        })
    } else {
        None
    };
    Ok((apps, shortfall))
}

fn dry_run(config: &Config, apps: &[AppRestore], data: &Path, discard: bool) -> Result<()> {
    let containers = Containers::read(config)?;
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

    fn restore_app(&self, helper: &Helper<'_>, app: AppRestore) -> Result<bool> {
        let paths = app.paths;
        let declared_nocow = self
            .nocow_by_app
            .get(&app.name)
            .map_or(&[][..], Vec::as_slice);
        let verified_nocow = if declared_nocow.is_empty() {
            Vec::new()
        } else {
            let app_root = format!("/apps/{}", app.name);
            let nodes = self.restic.ls_exact_app_nodes(
                self.config,
                &self.target.restic_arg(),
                &app.snap_id,
                &app_root,
                Some(self.interrupt),
            )?;
            restore_post::verified_nocow_dirs(&nodes, declared_nocow)
        };
        let exclude_btrfs_xattrs = !verified_nocow.is_empty();

        step!("restoring {}", app.name);
        if let Err(err) = self.run_restore_helper(
            helper,
            &app.name,
            &app.snap_id,
            &paths.wrap,
            &verified_nocow,
            exclude_btrfs_xattrs,
        ) {
            // Strictly pre-exchange: safe to remove the root-owned staging wrapper.
            cleanup_extract_stage(helper, self.data, &paths.wrap);
            return Err(err).with_context(|| format!("restore {}", app.name));
        }

        let mut stopped = self.stop_or_cleanup(helper, &app.name, &paths)?;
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
        done!("restored {}", app.name);
        Ok(restarted)
    }

    fn run_restore_helper(
        &self,
        helper: &Helper<'_>,
        app_name: &str,
        snap_id: &str,
        wrap_dir: &Path,
        nocow_dirs: &[PathBuf],
        exclude_btrfs_xattrs: bool,
    ) -> Result<()> {
        let run_with = |local_repo: Option<&Path>, bridge_dir: Option<&Path>| {
            let _ = helper.restic_restore(&ResticRestoreRequest {
                data_dir: self.data,
                app_name,
                snap_id,
                wrap_dir,
                live_dir: None,
                remap: self.remap,
                nocow_dirs,
                exclude_btrfs_xattrs,
                seed_list_dir: None,
                check_delta_space: false,
                local_repo,
                bridge_dir,
                restic: self.restic,
            })?;
            Ok(())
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
            |needed, free, total_apps, any_live, needs_config_first, oversized| SpaceShortfall {
                needed,
                free,
                total_apps,
                any_live,
                needs_config_first,
                oversized,
            };
        let cases: [(SpaceShortfall, &[&str], &[&str]); 6] = [
            (
                shortfall(120 * GIB, 80 * GIB, 2, true, false, Vec::new()),
                &[
                    "need 120.0 GiB, 80.0 GiB free",
                    "restore one app at a time with --discard-old",
                ],
                &["--config", "live folder"],
            ),
            (
                shortfall(120 * GIB, 80 * GIB, 2, true, true, Vec::new()),
                &[
                    "restore config first with --config",
                    "restore one app at a time with --discard-old",
                ],
                &[],
            ),
            (
                shortfall(120 * GIB, 80 * GIB, 2, false, true, Vec::new()),
                &["free space in data_dir first"],
                &["--discard-old", "--config"],
            ),
            (
                shortfall(302 * GIB, 158 * GIB, 10, true, false, vec![plex(true)]),
                &[
                    "plex (293.0 GiB) exceeds free space",
                    "restore other apps separately",
                    "move the live folder to another filesystem",
                ],
                &["--config"],
            ),
            (
                shortfall(293 * GIB, 158 * GIB, 1, true, false, vec![plex(true)]),
                &[
                    "plex (293.0 GiB) exceeds free space",
                    "move the live folder to another filesystem",
                ],
                &["restore other apps separately"],
            ),
            (
                shortfall(293 * GIB, 158 * GIB, 1, false, false, vec![plex(false)]),
                &["free space in data_dir first"],
                &["live folder"],
            ),
        ];
        for (item, must_have, must_lack) in cases {
            let msg = item.format_error(data).to_string();
            for needle in must_have {
                assert!(msg.contains(needle), "missing `{needle}` in `{msg}`");
            }
            for needle in must_lack {
                assert!(!msg.contains(needle), "unexpected `{needle}` in `{msg}`");
            }
        }
    }
}
