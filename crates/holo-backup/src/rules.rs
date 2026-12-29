use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::read_or_empty;
use holo_docker_core::view::ComposeService;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Deserialize;
use tracing::warn;

use crate::apps::{App, name_error};
use crate::manifest::{Rule, existing_prefix_or_dangling};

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
        let input = read_or_empty(&file)?;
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
    // Parser errors can quote a resolved secret. The helper also uses
    // this matcher and has no access to the stored values to mask them.
    for (index, pattern) in patterns.into_iter().enumerate() {
        ensure!(
            !pattern.contains('\n'),
            "one exclude pattern is allowed per line"
        );
        builder
            .add_line(None, pattern)
            .map_err(|_| anyhow::anyhow!("check pattern {}", index + 1))?;
    }
    builder
        .build()
        .map_err(|_| anyhow::anyhow!("cannot compile the exclude patterns"))
}

/// Adds the backup labels of `service`, which is in the stack `stack`, to the
/// rules of its app.
pub(crate) fn apply_labels(
    service: &ComposeService,
    stack: &str,
    data: &Path,
    apps: &mut [App],
) -> Result<()> {
    let skip = service.backup_labels.get("holo.backup.skip");
    let exclude = service.backup_labels.get("holo.backup.exclude");
    if skip.is_none() && exclude.is_none() {
        return Ok(());
    }
    let sources = bind_sources(service, data)?;
    let (supported, unsupported): (Vec<_>, Vec<_>) = apps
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
    anyhow::ensure!(
        !supported.is_empty(),
        "backup labels of Compose service `{}` must bind an app folder",
        service.name
    );
    // An app can also read the folder of another one, such as its downloads.
    let own = match supported.len() {
        1 => Some(0),
        _ => supported
            .iter()
            .position(|app| app.stack == stack && app.name == service.name),
    };
    let Some(app) = own.and_then(|own| supported.into_iter().nth(own)) else {
        warn!(
            "ignoring backup labels of Compose service `{}`: it binds more than one app folder, \
             and no app of its stack has its name; use backup.toml",
            service.name
        );
        return Ok(());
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

pub(crate) fn bind_sources(service: &ComposeService, data: &Path) -> Result<Vec<PathBuf>> {
    let mut sources = service
        .binds
        .iter()
        .map(|bind| bind_source(&bind.source))
        .collect::<Result<Vec<_>>>()?;
    sources.retain(|source| source.starts_with(data));
    Ok(sources)
}

/// The real path of a bind source. A dangling link stays a link under its
/// real parent folder, so it fails only the app that uses it.
pub(crate) fn bind_source(source: &Path) -> Result<PathBuf> {
    existing_prefix_or_dangling(source)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn resolves_a_link_in_data_before_a_missing_bind_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        fs::create_dir(data.join("db")).unwrap();
        std::os::unix::fs::symlink("db", data.join("alias")).unwrap();

        assert_eq!(
            bind_source(&data.join("alias/x")).unwrap(),
            data.join("db/x")
        );
    }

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
    fn invalid_exclusion_reports_its_position_without_echoing_the_pattern() {
        let err = matcher(["*.tmp", "/private-token/{invalid"]).unwrap_err();
        let message = format!("{err:#}");
        assert!(!message.contains("private-token"), "{message}");
        assert!(message.contains("pattern 2"), "{message}");
    }

    #[test]
    fn settings_reject_unknown_keys_and_wrong_types() {
        let dir = tempfile::tempdir().unwrap();
        for invalid in ["skp = true", "skip = 'yes'", "exclude = 'cache'"] {
            fs::write(dir.path().join("backup.toml"), invalid).unwrap();
            assert!(Rules::read(dir.path()).is_err(), "{invalid}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn settings_fail_if_the_file_links_to_a_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.toml");
        std::os::unix::fs::symlink("missing.toml", &file).unwrap();

        let err = Rules::read(dir.path()).err().unwrap();
        assert_eq!(
            err.to_string(),
            format!(
                "{} is a link to a missing target, so holo cannot read it; mount its target or remove the link",
                file.display()
            )
        );
    }

    #[test]
    fn apply_labels_warns_only_when_supported_and_unsupported_apps_are_both_bound() {
        let dir = crate::test_support::clean_tempdir();
        let data = dir.path().canonicalize().unwrap();
        let good_dir = data.join("plex");
        let bad_dir = data.join(".bad");
        fs::create_dir_all(&good_dir).unwrap();
        fs::create_dir_all(&bad_dir).unwrap();

        let make_svc = |binds: Vec<PathBuf>| ComposeService {
            name: "svc".into(),
            backup_labels: std::collections::BTreeMap::from([(
                "holo.backup.skip".into(),
                "true".into(),
            )]),
            nocow_label: None,
            binds: binds
                .into_iter()
                .map(|source| holo_docker_core::view::Bind { source })
                .collect(),
            volumes: Vec::new(),
            mounts: Vec::new(),
        };

        let mut both_apps = vec![
            App::stub("plex", "media", good_dir.clone()),
            App::stub(".bad", "media", bad_dir.clone()),
        ];
        let (res_both, logs_both) = crate::test_support::capture_logs(|| {
            apply_labels(
                &make_svc(vec![good_dir, bad_dir.clone()]),
                "media",
                &data,
                &mut both_apps,
            )
        });
        res_both.unwrap();
        assert!(
            logs_both.contains("ignoring backup labels of Compose service `svc`"),
            "{logs_both}"
        );

        let mut bad_only = vec![App::stub(".bad", "media", bad_dir.clone())];
        let (res_bad, logs_bad) = crate::test_support::capture_logs(|| {
            apply_labels(&make_svc(vec![bad_dir]), "media", &data, &mut bad_only)
        });
        res_bad.unwrap();
        assert!(
            !logs_bad.contains("ignoring backup labels of Compose service `svc`"),
            "must not warn when no supported app is bound: {logs_bad}"
        );
    }
}
