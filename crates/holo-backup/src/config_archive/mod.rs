//! Saves and restores host preferences (`config.toml`, `env.toml`) and
//! registered stack files as a compressed tar archive.

mod backup;
mod restore;

pub(crate) use backup::write;
pub(crate) use restore::{ConfigPlan, protect_run, report_preferences, verify};

/// Keeps every entry in a stack walk except generated Compose files in the
/// stack root.
pub(super) fn keep_stack_entry(entry: &ignore::DirEntry) -> bool {
    if entry.depth() != 1 || entry.file_type().is_some_and(|kind| kind.is_dir()) {
        return true;
    }
    let name = entry.file_name();
    !(holo_docker_core::is_generated_compose_file(name)
        || holo_docker_core::is_legacy_generated_compose_file(name))
}
