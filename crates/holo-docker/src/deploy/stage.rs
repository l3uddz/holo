//! Staging, snapshot rollback, and generation of `.compose.auto*.yml` files.

use std::cell::Cell;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use holo_config::Key;
use holo_log::{done, note};
use serde_json::Value;
use tracing::{debug, warn};

use super::{Deployment, put_back};
use crate::compose;
use crate::files::{self, Snapshot};
use crate::ingress;
use crate::interrupt::Interrupted;
use crate::labels;
use crate::networks;
use crate::stack::LOCAL_FILE;

/// The former names of the generated files, each with its current name.
const LEGACY_FILES: [(&str, &str); 3] = [
    ("compose.auto.yml", compose::AUTO_FILE),
    ("compose.auto.labels.yml", labels::FILE),
    ("compose.auto.ingress.yml", ingress::FILE),
];

/// What generating a stack's files did: the generate line, and the former
/// files it removed, each with its current name.
pub(super) struct Generated {
    summary: String,
    removed: Vec<(&'static str, &'static str)>,
}

impl Generated {
    /// Logs the generate line as a finished step, then the former files it
    /// removed.
    pub(super) fn announce(&self) {
        done!("{}", self.summary);
        self.note_removed();
    }

    /// Logs each former generated file that generating removed. Callers log
    /// it once a refusal can no longer put it back.
    pub(super) fn note_removed(&self) {
        for (old, new) in &self.removed {
            note!("removed {old}: holo now writes {new}");
        }
    }
}

impl Deployment<'_> {
    /// The generated files as they are now, to put back when a check
    /// before any change to Docker refuses the stack or a signal arrives.
    /// The staged auto file is only ever a leftover of a killed run, so holo
    /// never puts it back.
    pub(crate) fn generated_files(&self) -> Result<Snapshot> {
        let staged = self.stack.root().join(compose::STAGED_AUTO_FILE);
        Ok(Snapshot::take(self.generated_paths()?)?.and_missing(staged))
    }

    /// Removes a staged auto file that a killed run left, so even a run
    /// that a signal stops before it starts leaves none.
    pub(super) fn remove_leftover_staging(&self) -> Result<()> {
        files::remove_if_present(&self.stack.root().join(compose::STAGED_AUTO_FILE))
    }

    fn generated_paths(&self) -> Result<impl Iterator<Item = PathBuf>> {
        let root = self.stack.root();
        let current = [
            compose::AUTO_FILE,
            labels::FILE,
            networks::FILE,
            ingress::FILE,
        ]
        .map(|file| root.join(file));
        let legacy = self.legacy_files()?.into_iter().map(|(path, _, _)| path);
        Ok(current.into_iter().chain(legacy))
    }

    /// A stack interrupted after publication gets its old files back, as
    /// long as Compose has not started to change its containers: once
    /// `changing` is set, the new files describe what Docker runs, so they
    /// stay.
    pub(super) fn keep_files_on_interrupt(
        &self,
        before: &Snapshot,
        changing: &Cell<bool>,
        action: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.interrupt
            .check()
            .map_err(|err| put_back(before, err))?;
        let result = action();
        let put_back_unchanged = |err| {
            if changing.get() {
                err
            } else {
                put_back(before, err)
            }
        };
        if let Err(err) = &result
            && err.is::<Interrupted>()
        {
            return result.map_err(put_back_unchanged);
        }
        self.interrupt
            .check()
            .map_err(put_back_unchanged)
            .and(result)
    }

    /// The former generated files in the stack root, with their former and
    /// current names. Only regular files can be migrated.
    fn legacy_files(&self) -> Result<Vec<(PathBuf, &'static str, &'static str)>> {
        let mut files = Vec::new();
        for (old, new) in LEGACY_FILES {
            let path = self.stack.root().join(old);
            if files::is_regular(&path)? {
                files.push((path, old, new));
            }
        }
        Ok(files)
    }

    /// Writes the generated files, removes the former ones, and returns the
    /// generate line and what it removed. With `announce`, it logs both at
    /// once; otherwise the line as a debug line, and the caller may
    /// [`Generated::announce`] them later.
    pub(super) fn generate(&self, announce: bool) -> Result<Generated> {
        self.interrupt.check()?;
        let network = networks::stack_default(self.config, self.name);
        let (auto, included) = compose::stage(self.stack, &network)?;
        let targets = self.services_to_label()?;
        let before_labels = Snapshot::take([self.stack.root().join(labels::FILE)])?;
        self.publish_generated_files(auto, &targets, &before_labels)?;
        debug!("labelled {} service(s)", targets.len());
        let summary = format!(
            "generated {} for network {network} with {} service(s)",
            compose::AUTO_FILE,
            included.len()
        );
        for service in included {
            let local = if service.local_path().is_some() {
                format!(" (+ {LOCAL_FILE})")
            } else {
                String::new()
            };
            debug!("  include {}{local}", service.id());
        }
        let mut removed = Vec::new();
        for (path, old, new) in self.legacy_files()? {
            files::remove_if_present(&path)?;
            removed.push((old, new));
        }
        let generated = Generated { summary, removed };
        if announce {
            generated.announce();
        } else {
            debug!("{}", generated.summary);
        }
        Ok(generated)
    }

    fn publish_generated_files(
        &self,
        auto: compose::StagedAuto,
        targets: &[labels::Target],
        before_labels: &Snapshot,
    ) -> Result<()> {
        self.interrupt.check()?;
        // Publish labels first so labels for removed services are gone before
        // the auto file drops those services. Check for signals only after
        // both updates so the first signal cannot split the pair.
        labels::write(self.stack, targets)?;
        auto.publish().map_err(|err| put_back(before_labels, err))?;
        self.interrupt.check()
    }

    /// An ordinary listing failure is treated as empty so holo removes stale labels.
    fn services_to_label(&self) -> Result<Vec<labels::Target>> {
        self.label_targets().or_else(|err| {
            let err = self.interrupt.before_recovery(err)?;
            warn!("not labelling containers: {err:#}");
            Ok(Vec::new())
        })
    }

    /// Lists the services to label from the staged configuration.
    /// While `autoheal_label` is set, holo also reads each service's own labels.
    fn label_targets(&self) -> Result<Vec<labels::Target>> {
        let Some(label) = self.config.get(Key::AutohealLabel) else {
            let names = self.list(&["config", "--services"])?;
            return Ok(names
                .lines()
                .filter(|line| !line.is_empty())
                .map(|name| labels::Target::plain(name.to_owned()))
                .collect());
        };
        let json = self.list(&["config", "--format", "json"])?;
        let config: Value = serde_json::from_str(&json)
            .map_err(|err| anyhow!("`docker compose config` gave no JSON: {err}"))?;
        Ok(labels::autoheal_targets(&config, label))
    }

    /// Runs `docker compose <args>` for services of every profile, quietly.
    /// `--profile *` includes services behind every profile, so they are
    /// labelled when a later command enables them; it fails when a profile
    /// holds an incomplete template service, so fall back to the services
    /// active by default.
    fn list(&self, args: &[&str]) -> Result<String> {
        let run = |args: &[&str]| {
            self.output(compose::command_for_listing(
                self.stack,
                args.iter().copied(),
            ))
        };
        compose::run_with_profile_fallback(args, run, |err| {
            let err = self.interrupt.before_recovery(err)?;
            debug!("listing services of every profile failed ({err:#}); listing active ones");
            Ok(())
        })
    }
}
