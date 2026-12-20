//! Shared OS-level filesystem, lock, process, and signal helpers for holo.
//!
//! This crate has no dependencies on holo's domain crates so every command
//! crate can share the same symlink-safe file I/O, advisory locking,
//! process-group reaping, and signal registration primitives.

pub mod btrfs;
pub mod dir;
pub mod fs;
pub mod lock;
pub mod mountinfo;
pub mod process;
pub mod signals;
pub mod xdg;
