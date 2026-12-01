use std::borrow::Cow;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path};

use anyhow::{Context as _, Result, ensure};
use holo_docker::view::ComposeService;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Deserialize;
use tracing::warn;

use crate::apps::{App, name_error};
use crate::manifest::{Rule, existing_prefix};

#[derive(Default)]
pub(crate) struct Rules {
    pub skip: bool,
    pub exclude: Vec<Rule>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    skip: bool,
    #[serde(default)]
    exclude: Vec<String>,
}

impl Rules {
    pub(crate) fn read(dir: &Path) -> Result<Self> {
        let file = dir.join("backup.toml");
        let input = match fs::read_to_string(&file) {
            Ok(input) => input,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("read {}", file.display())),
        };
        let settings: Settings = toml::from_str(&input).map_err(|_| {
            anyhow::anyhow!(
                "{} must contain only a boolean skip and a list of exclude strings",
                file.display()
            )
        })?;
        let mut rules = Self {
            skip: settings.skip,
            exclude: Vec::new(),
        };
        rules.add(settings.exclude, &file.display().to_string())?;
        Ok(rules)
    }

    pub(crate) fn add(
        &mut self,
        patterns: impl IntoIterator<Item = String>,
        source: &str,
    ) -> Result<()> {
        let patterns: Vec<_> = patterns.into_iter().collect();
        matcher(patterns.iter().map(String::as_str))
            .with_context(|| format!("invalid exclude pattern from {source}"))?;
        self.exclude
            .extend(patterns.into_iter().map(|pattern| Rule {
                pattern,
                source: source.to_owned(),
            }));
        Ok(())
    }
}

pub(crate) fn matcher<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<Gitignore> {
    let mut builder = GitignoreBuilder::new(".");
    for pattern in patterns {
        ensure!(
            !pattern.contains('\n'),
            "one exclude pattern is allowed per line"
        );
        builder.add_line(None, pattern)?;
    }
    Ok(builder.build()?)
}

pub(crate) fn apply_labels(service: &ComposeService, data: &Path, apps: &mut [App]) -> Result<()> {
    let skip = service.backup_labels.get("holo.backup.skip");
    let exclude = service.backup_labels.get("holo.backup.exclude");
    if skip.is_none() && exclude.is_none() {
        return Ok(());
    }
    let sources = bind_sources(service, data)?;
    let (mut supported, unsupported): (Vec<_>, Vec<_>) = apps
        .iter_mut()
        .filter(|app| sources.iter().any(|source| source.starts_with(&app.source)))
        .partition(|app| name_error(&app.name).is_none());
    if !unsupported.is_empty() && supported.len() <= 1 {
        if !supported.is_empty() {
            warn!(
                "ignoring backup labels of Compose service `{}`: it also binds an app folder with an unsupported name",
                service.name
            );
        }
        return Ok(());
    }
    let [app] = supported.as_mut_slice() else {
        anyhow::bail!(
            "backup labels of Compose service `{}` must bind exactly one app folder",
            service.name
        );
    };
    app.rules.skip |= skip.is_some_and(|value| value == "true");
    if let Some(exclude) = exclude {
        app.rules.add(
            exclude.lines().map(str::to_owned),
            &format!("holo.backup.exclude on {}", service.name),
        )?;
    }
    Ok(())
}

pub(crate) fn bind_sources<'a>(
    service: &'a ComposeService,
    data: &Path,
) -> Result<Vec<Cow<'a, Path>>> {
    service
        .binds
        .iter()
        .map(|bind| bind_source(&bind.source, data))
        .collect()
}

// An unrelated absolute path can reach data_dir only through a link or "..".
pub(crate) fn bind_source<'a>(source: &'a Path, data: &Path) -> Result<Cow<'a, Path>> {
    if !source.is_absolute() || source.components().any(|part| part == Component::ParentDir) {
        return Ok(Cow::Owned(existing_prefix(source)?));
    }
    if !source.starts_with(data)
        && !data.starts_with(source)
        && source
            .ancestors()
            .any(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()))
    {
        return Ok(Cow::Owned(existing_prefix(source)?));
    }
    Ok(Cow::Borrowed(source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_follow_gitignore_precedence_and_depth() {
        let rules = matcher(["cache", "/top", "logs/", "arc/**/old", "!arc/open/old"]).unwrap();
        for (path, is_dir, excluded) in [
            ("deep/cache", false, true),
            ("top", false, true),
            ("deep/top", false, false),
            ("logs", true, true),
            ("logs", false, false),
            ("arc/other/deep/old", false, true),
            ("arc/open/old", false, false),
        ] {
            assert_eq!(rules.matched(path, is_dir).is_ignore(), excluded, "{path}");
        }
    }

    #[test]
    fn settings_reject_unknown_keys_and_wrong_types() {
        let dir = tempfile::tempdir().unwrap();
        for invalid in ["skp = true", "skip = 'yes'", "exclude = 'cache'"] {
            fs::write(dir.path().join("backup.toml"), invalid).unwrap();
            assert!(Rules::read(dir.path()).is_err(), "{invalid}");
        }
    }
}
