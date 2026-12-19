//! Built-in and community service templates, managed template files, infra
//! stack placement, and template updates.

pub mod community;
pub mod infra;
pub mod managed;
mod questions;
mod render;
pub mod repos;
pub mod scaffold;
mod template_check;
pub mod template_folder;
pub mod upgrade;
mod upgrade_repo;

pub use crate::upgrade::{TemplateReport, TemplateService, TemplateStatus, update_templates};
