//! Core Docker stack, Compose generation, lock, execution, and backup-view
//! primitives shared by `holo-docker`, `holo-templates`, and `holo-backup`.

pub mod address;
pub mod compose;
pub mod dotenv;
pub mod exec;
pub mod files;
pub mod ingress_kind;
pub mod interrupt;
pub mod lock;
pub mod nocow;
pub mod registry;
pub mod socket;
pub mod stack;
pub mod target;
pub mod view;

/// Internal environment variable passed by `holo tui` to child backup/restore
/// commands so the child validates the bound repository identity against the
/// `Config` it loads before touching any repository.
pub const EXPECTED_BACKUP_TARGET_ENV: &str = "HOLO_EXPECTED_BACKUP_TARGET";

pub use crate::compose::{is_generated_compose_file, is_legacy_generated_compose_file};
pub use crate::interrupt::Interrupted;
pub use crate::lock::stack_locks_dir;
pub use crate::stack::is_dns_label;
