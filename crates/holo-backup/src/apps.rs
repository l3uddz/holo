use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, ensure};
use holo_config::Config;
use holo_log::note;

pub(crate) struct App {
    pub name: String,
    pub stack: String,
    pub source: PathBuf,
}

pub(crate) fn collect(config: &Config) -> Result<Vec<App>> {
    let mut apps = BTreeMap::new();
    for (stack, root) in config.stacks() {
        for name in holo_docker::backup_services(root)? {
            ensure!(
                holo_docker::is_dns_label(&name),
                "invalid app name `{name}`"
            );
            let source = config.data_dir().join(&name);
            let app = App {
                name: name.clone(),
                stack: stack.clone(),
                source,
            };
            ensure!(
                apps.insert(name.clone(), app).is_none(),
                "duplicate app `{name}`"
            );
        }
    }
    Ok(apps
        .into_values()
        .filter(|app| {
            if app.source.is_dir() {
                true
            } else {
                note!("{} has no data folder", app.name);
                false
            }
        })
        .collect())
}
