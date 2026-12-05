//! The warning when holo runs in another work tree of a registered stack's
//! git repository, such as one made with `git worktree add`. holo reads the
//! current folder only to decide whether to warn, never to choose what it
//! acts on.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use tracing::warn;

/// Warns once for each registered work tree whose repository the current
/// folder's work tree shares, when the two work trees differ.
pub(crate) fn warn_if_other_checkout(stacks: &BTreeMap<String, PathBuf>) {
    let Some(here) = std::env::current_dir().ok().and_then(|dir| work_tree(&dir)) else {
        return;
    };
    let mut warned = BTreeSet::new();
    for (name, root) in stacks {
        let Some(stack) = work_tree(root) else {
            continue;
        };
        if stack.common == here.common && stack.top != here.top && warned.insert(stack.top.clone())
        {
            warn!(
                "{} is another checkout of the repository of stack `{name}`; holo acts only on registered stacks, in {}",
                here.top.display(),
                stack.top.display()
            );
        }
    }
}

/// The top folder of a work tree, and the git folder that its repository's
/// work trees share.
#[derive(Debug, PartialEq, Eq)]
struct WorkTree {
    top: PathBuf,
    common: PathBuf,
}

/// The work tree that holds `dir`, or `None` without git or outside one.
fn work_tree(dir: &Path) -> Option<WorkTree> {
    let output =
        crate::git::read_git(dir, &["rev-parse", "--show-toplevel", "--git-common-dir"]).ok()?;
    let mut lines = output.split(|byte| *byte == b'\n');
    let top = PathBuf::from(OsStr::from_bytes(lines.next()?));
    // git gives the shared folder relative to the folder it ran in.
    let common = dir.join(OsStr::from_bytes(lines.next()?));
    Some(WorkTree {
        top,
        common: common.canonicalize().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Example")
            .env("GIT_AUTHOR_EMAIL", "git@example.com")
            .env("GIT_COMMITTER_NAME", "Example")
            .env("GIT_COMMITTER_EMAIL", "git@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn a_worktree_shares_the_git_folder_of_its_repository() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let repo = base.join("stacks");
        fs::create_dir_all(repo.join("media")).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
        let other = base.join("feature");
        git(&repo, &["worktree", "add", "-q", other.to_str().unwrap()]);

        let main = work_tree(&repo.join("media")).unwrap();
        let worktree = work_tree(&other).unwrap();
        assert_eq!(main.top, repo);
        assert_eq!(worktree.top, other);
        assert_eq!(main.common, worktree.common);

        let unrelated = base.join("unrelated");
        fs::create_dir_all(&unrelated).unwrap();
        git(&unrelated, &["init", "-q"]);
        assert_ne!(work_tree(&unrelated).unwrap().common, main.common);
        assert_eq!(work_tree(&base), None);
    }
}
