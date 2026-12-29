//! Offer to save repository changes after a successful deployment command.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail, ensure};
use holo_log::{detail, done, note, step};
use tracing::level_filters::LevelFilter;
use tracing::{debug, warn};

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Up,
    Down,
}

impl Action {
    const fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

pub(crate) fn offer(stacks: &[(String, PathBuf)], action: Action) {
    if !offers_at(LevelFilter::current()) {
        return;
    }
    offer_with(stacks, action, interactive_terminal().then_some(ask));
}

fn interactive_terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Whether holo offers at the log `level`. With `-q` it shows only
/// warnings and errors, so it could not show the files it asks about.
pub(crate) fn offers_at(level: LevelFilter) -> bool {
    level >= LevelFilter::INFO
}

fn offer_with(
    stacks: &[(String, PathBuf)],
    action: Action,
    mut ask: Option<impl FnMut(&str) -> bool>,
) {
    for repo in repositories(stacks) {
        if let Err(error) = repo.offer(action, ask.as_mut()) {
            warn!("git in {}: {error:#}", repo.top.display());
        }
    }
}

struct Repository<'a> {
    top: PathBuf,
    scope: &'a str,
}

fn repositories(stacks: &[(String, PathBuf)]) -> Vec<Repository<'_>> {
    let mut repos: Vec<Repository<'_>> = Vec::new();
    for (name, root) in stacks {
        let Some(top) = top(root) else {
            debug!(
                "skipping git in {}: git or a work tree is unavailable",
                root.display()
            );
            continue;
        };
        if let Some(repo) = repos.iter_mut().find(|repo| repo.top == top) {
            repo.scope = "stacks";
        } else {
            repos.push(Repository { top, scope: name });
        }
    }
    repos
}

/// The top folder of the git work tree that holds `root`, or `None` when
/// git or a work tree is unavailable. Variables such as `GIT_DIR` that name
/// another repository are ignored.
pub(crate) fn top(root: &Path) -> Option<PathBuf> {
    let top = read_git(root, &["rev-parse", "--show-toplevel"]).ok()?;
    Some(PathBuf::from(OsStr::from_bytes(without_newline(&top))))
}

impl Repository<'_> {
    fn offer(&self, action: Action, ask: Option<&mut impl FnMut(&str) -> bool>) -> Result<()> {
        let status = read_git(
            &self.top,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
        )?;
        if has_unmerged(&status) {
            note!(
                "skipping the git offer in {}: it has unmerged files",
                self.top.display()
            );
            return Ok(());
        }
        let mut changes = changes(&status);
        if changes.is_empty() {
            return Ok(());
        }
        if let Some(reason) = self.skip_state() {
            note!("skipping the git offer in {}: {reason}", self.top.display());
            return Ok(());
        }
        let Some(ask) = ask else {
            self.print_commands(changes.len());
            return Ok(());
        };
        note!("git changes in {}", self.top.display());
        for path in changes.keys() {
            detail!("{}", path.display());
        }
        confirm_env_files(&mut changes, ask);
        if !changes.is_empty()
            && ask(&format!(
                "Commit {} changed files in {}? [y/N]",
                changes.len(),
                self.top.to_string_lossy().escape_debug()
            ))
        {
            self.commit(action, &changes)?;
            self.offer_push(ask)?;
        }
        Ok(())
    }

    fn print_commands(&self, count: usize) {
        note!("{count} changed files in {}", self.top.display());
        // No `add -A`: it would also stage untracked `.env` files.
        let top = shell_path(&self.top);
        note!("review them: git -C {top} status");
        note!("keep them: git -C {top} add <files>");
        note!("then: git -C {top} commit");
        note!("then: git -C {top} push");
    }

    fn commit(&self, action: Action, changes: &BTreeMap<&Path, Change>) -> Result<()> {
        check_deletions(&self.top, changes)?;
        let to_stage = changes
            .iter()
            .filter_map(|(path, change)| (*change != Change::StagedDeletion).then_some(path))
            .collect::<Vec<_>>();
        step!("committing stack changes in {}", self.top.display());
        // A staged deletion has already left the index. git add would reject
        // that path, but git commit can still select it from HEAD.
        if !to_stage.is_empty() {
            run_git(
                git(&self.top)
                    .args(["--literal-pathspecs", "add", "-A", "--"])
                    .args(to_stage),
                "add",
            )?;
        }
        let message = format!(
            "chore({}): update stack files after holo docker {}",
            self.scope,
            action.name()
        );
        run_git(
            git(&self.top)
                .args(["--literal-pathspecs", "commit", "-m", &message, "--"])
                .args(changes.keys()),
            "commit",
        )?;
        done!("committed stack changes");
        Ok(())
    }

    fn skip_state(&self) -> Option<&'static str> {
        if let Ok(raw) = read_git(&self.top, &["rev-parse", "--git-dir"]) {
            let dir = Path::new(OsStr::from_bytes(without_newline(&raw)));
            let git_dir = if dir.is_absolute() {
                dir.to_path_buf()
            } else {
                self.top.join(dir)
            };
            for (marker, reason) in [
                ("MERGE_HEAD", "a merge is in progress"),
                ("CHERRY_PICK_HEAD", "a cherry-pick is in progress"),
                ("REVERT_HEAD", "a revert is in progress"),
                ("rebase-merge", "a rebase is in progress"),
                ("rebase-apply", "a rebase is in progress"),
            ] {
                if git_dir.join(marker).symlink_metadata().is_ok() {
                    return Some(reason);
                }
            }
        }
        if read_git(&self.top, &["symbolic-ref", "-q", "HEAD"]).is_err() {
            return Some("HEAD is detached");
        }
        None
    }

    fn offer_push(&self, ask: &mut impl FnMut(&str) -> bool) -> Result<()> {
        let Ok(label) = read_git(
            &self.top,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        ) else {
            return Ok(());
        };
        let upstream = OsStr::from_bytes(without_newline(&label));
        let branch = read_git(&self.top, &["symbolic-ref", "HEAD"])?;
        let short = without_newline(&branch)
            .strip_prefix(b"refs/heads/")
            .context("HEAD is not a local branch")?;
        let remote = read_git(
            &self.top,
            &[
                OsStr::new("config"),
                OsStr::new("--get"),
                &branch_config_key(short, b"remote"),
            ],
        )?;
        let merge = read_git(
            &self.top,
            &[
                OsStr::new("config"),
                OsStr::new("--get"),
                &branch_config_key(short, b"merge"),
            ],
        )?;
        let (remote, reference) = push_target(&remote, &merge)?;
        if ask(&format!(
            "Push to {}? [y/N]",
            upstream.to_string_lossy().escape_debug()
        )) {
            step!("pushing stack changes");
            run_git(
                git(&self.top)
                    .args(["push", "--no-follow-tags", "--"])
                    .arg(remote)
                    .arg(reference),
                "push",
            )?;
            done!("pushed stack changes");
        }
        Ok(())
    }
}

fn branch_config_key(short: &[u8], field: &[u8]) -> OsString {
    let mut key = Vec::with_capacity(b"branch.".len() + short.len() + 1 + field.len());
    key.extend_from_slice(b"branch.");
    key.extend_from_slice(short);
    key.push(b'.');
    key.extend_from_slice(field);
    OsStr::from_bytes(&key).to_owned()
}

fn push_target<'a>(remote: &'a [u8], merge: &[u8]) -> Result<(&'a OsStr, OsString)> {
    let remote = without_newline(remote);
    ensure!(!remote.is_empty(), "missing upstream remote");
    let target = without_newline(merge);
    ensure!(target.starts_with(b"refs/"), "missing upstream ref");
    let mut reference = OsString::from("HEAD:");
    reference.push(OsStr::from_bytes(target));
    Ok((OsStr::from_bytes(remote), reference))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Ordinary,
    Deleted,
    StagedDeletion,
    UntrackedEnv,
}

/// Whether a `git status --porcelain -z` listing holds an unmerged path,
/// which `git add` would mark as resolved.
fn has_unmerged(status: &[u8]) -> bool {
    status
        .split(|byte| *byte == 0)
        .any(|record| record.get(..2).is_some_and(is_unmerged))
}

fn is_unmerged(code: &[u8]) -> bool {
    matches!(code, b"DD" | b"AU" | b"UD" | b"UA" | b"DU" | b"AA" | b"UU")
}

/// Whether an untracked file with this name may hold secrets, so it gets
/// its own question: `.env`, `.env.<name>`, `<name>.env`, the store of
/// `holo env`, and `env.toml.<name>`, such as the copy a restore keeps.
fn is_secret_name(name: &[u8]) -> bool {
    let store = holo_config::ENV_FILE_NAME.as_bytes();
    name == b".env"
        || name.starts_with(b".env.")
        || name.ends_with(b".env")
        || name == store
        || name
            .strip_prefix(store)
            .is_some_and(|rest| rest.starts_with(b"."))
}

fn changes(status: &[u8]) -> BTreeMap<&Path, Change> {
    // Rename detection is off, so every record names exactly one path.
    status
        .split(|byte| *byte == 0)
        .filter_map(|record| {
            let (code, path) = record.split_at_checked(3)?;
            let path = Path::new(OsStr::from_bytes(path));
            let file_name = path.file_name()?;
            if crate::compose::is_generated_compose_file(file_name) {
                return None;
            }
            let name = file_name.as_bytes();
            let change = match code {
                b"?? " if is_secret_name(name) => Change::UntrackedEnv,
                b"D  " => Change::StagedDeletion,
                b"AD " => return None, // An addition already removed from the work tree.
                [_, b'D', b' '] => Change::Deleted,
                _ => Change::Ordinary,
            };
            // Git lists untracked files last. A recreated path takes precedence
            // over the staged deletion of the old file at the same path.
            Some((path, change))
        })
        .collect()
}

fn check_deletions(top: &Path, changes: &BTreeMap<&Path, Change>) -> Result<()> {
    for (path, change) in changes {
        if matches!(change, Change::Deleted | Change::StagedDeletion) {
            check_deleted_path(top, path)?;
        }
    }
    Ok(())
}

fn check_deleted_path(top: &Path, path: &Path) -> Result<()> {
    match top.join(path).symlink_metadata() {
        Ok(_) => bail!(
            "cannot commit the deletion of {} because another entry replaced it",
            path.to_string_lossy().escape_debug()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| {
            format!(
                "cannot check the deletion of {}",
                path.to_string_lossy().escape_debug()
            )
        }),
    }
}

fn confirm_env_files(changes: &mut BTreeMap<&Path, Change>, ask: &mut impl FnMut(&str) -> bool) {
    let count = changes
        .values()
        .filter(|change| **change == Change::UntrackedEnv)
        .count();
    if count > 0
        && !ask(&format!(
            "{count} untracked env file(s), such as .env or env.toml, may hold secrets. Commit them too? Say yes only for a private repository. [y/N]"
        ))
    {
        changes.retain(|_, change| *change != Change::UntrackedEnv);
    }
}

pub(crate) fn ask(question: &str) -> bool {
    {
        let mut stderr = io::stderr().lock();
        if write!(stderr, "{question} ")
            .and_then(|()| stderr.flush())
            .is_err()
        {
            return false;
        }
    }
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).is_ok() && is_yes(&answer)
}

fn is_yes(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

pub(crate) use holo_sys::fs::shell_path;

/// Variables that make git use another repository than the one that holds
/// `root`, from `git rev-parse --local-env-vars`.
const REPOSITORY_VARIABLES: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
];

pub(crate) fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    #[cfg(test)]
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

pub(crate) fn read_git(root: &Path, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>> {
    let output = git(root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("cannot run git")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim_end()
    );
    Ok(output.stdout)
}

pub(crate) fn without_newline(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\n").unwrap_or(bytes)
}

fn run_git(command: &mut Command, operation: &str) -> Result<()> {
    // Keep the terminal for hooks, signing and credentials. Git prints its
    // own diagnostics before we report a failed operation.
    let stderr = io::stderr()
        .as_fd()
        .try_clone_to_owned()
        .context("cannot redirect git output")?;
    let status = command
        .stdout(stderr)
        .status()
        .with_context(|| format!("cannot run git {operation}"))?;
    ensure!(status.success(), "git {operation} failed ({status})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    struct TestRepo(TempDir);

    impl TestRepo {
        fn new() -> Option<Self> {
            match Command::new("git").arg("--version").output() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
                result => assert!(result.unwrap().status.success()),
            }
            let repo = Self(TempDir::new().unwrap());
            repo.run(&["init", "-q", "-b", "work"]);
            repo.run(&["config", "user.name", "Example"]);
            repo.run(&["config", "user.email", "git@example.com"]);
            repo.write("media/compose.yml", "services: {}\n");
            repo.run(&["add", "-A"]);
            repo.run(&["commit", "-qm", "Initial stack"]);
            Some(repo)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        fn run(&self, args: &[&str]) -> String {
            String::from_utf8(read_git(self.path(), args).unwrap()).unwrap()
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn stack(&self, name: &str) -> (String, PathBuf) {
            (name.to_owned(), self.path().join(name))
        }

        fn head(&self) -> String {
            self.run(&["rev-parse", "HEAD"])
        }

        fn committed_paths(&self) -> String {
            self.run(&["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"])
        }

        fn offer(&self, answers: &[&str]) -> Vec<String> {
            scripted_offer(&[self.stack("media")], Action::Up, answers)
        }

        fn upstream(&self) -> TempDir {
            let bare = TempDir::new().unwrap();
            read_git(bare.path(), &["init", "--bare", "-q"]).unwrap();
            self.run(&["remote", "add", "origin", bare.path().to_str().unwrap()]);
            self.run(&["push", "-u", "origin", "HEAD:refs/heads/deployed"]);
            bare
        }
    }

    fn scripted_offer(
        stacks: &[(String, PathBuf)],
        action: Action,
        answers: &[&str],
    ) -> Vec<String> {
        let mut questions = Vec::new();
        let mut answers = answers.iter();
        offer_with(
            stacks,
            action,
            Some(|question: &str| {
                questions.push(question.to_owned());
                is_yes(answers.next().expect("unexpected question"))
            }),
        );
        assert!(answers.next().is_none(), "expected more questions");
        questions
    }

    #[test]
    fn committing_uses_literal_paths_and_leaves_generated_files_staged() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/.compose.auto.yml", "generated\n");
        repo.run(&["add", "media/.compose.auto.yml"]);
        repo.write("media/.compose.aut[o].yml", "services: {}\n");
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");

        let questions = repo.offer(&["YES"]);
        assert!(questions[0].starts_with("Commit 2 changed files"));
        assert_eq!(
            repo.run(&["log", "-1", "--format=%s"]),
            "chore(media): update stack files after holo docker up\n"
        );
        assert_eq!(
            repo.committed_paths(),
            "media/.compose.aut[o].yml\nmedia/compose.yml\n"
        );
        assert_eq!(
            repo.run(&["diff", "--cached", "--name-only"]),
            "media/.compose.auto.yml\n"
        );
    }

    #[test]
    fn pressing_enter_leaves_the_index_and_head_unchanged() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");
        let head = repo.head();

        repo.offer(&["\n"]);
        assert_eq!(repo.head(), head);
        assert_eq!(repo.run(&["diff", "--cached", "--name-only"]), "");
    }

    #[test]
    fn untracked_env_requires_separate_consent_and_tracked_env_does_not() {
        for (answer, expected) in [
            ("n", "common/.env\nmedia/compose.yml\n"),
            ("YeS", "common/.env\nmedia/.env\nmedia/compose.yml\n"),
        ] {
            let Some(repo) = TestRepo::new() else { return };
            repo.write("common/.env", "SETTING=first\n");
            repo.run(&["add", "common/.env"]);
            repo.run(&["commit", "-qm", "Track shared env"]);
            repo.write("common/.env", "SETTING=second\n");
            repo.write("media/.env", "SETTING=example\n");
            repo.write("media/compose.yml", "services: {}\n# hand edit\n");

            let questions = repo.offer(&[answer, "y"]);
            assert!(questions[0].starts_with("1 untracked env file(s), such as .env or env.toml"));
            assert_eq!(repo.committed_paths(), expected);
        }
    }

    #[test]
    fn secret_names_and_the_env_store_get_their_own_question() {
        for (name, secret) in [
            (".env", true),
            (".env.local", true),
            ("prod.env", true),
            ("env.toml", true),
            ("env.toml.replaced-20261203T101010Z", true),
            ("env.toml.bak", true),
            ("env.tomlx", false),
            ("compose.yml", false),
            ("environment.md", false),
            (".envrc", false),
        ] {
            assert_eq!(is_secret_name(name.as_bytes()), secret, "{name}");
        }
        let Some(repo) = TestRepo::new() else { return };
        repo.write("env.toml", "TOKEN = \"example\"\n");
        repo.write(
            "env.toml.replaced-20261203T101010Z",
            "TOKEN = \"example\"\n",
        );
        repo.write("media/.env.local", "SETTING=example\n");
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");
        let questions = repo.offer(&["n", "y"]);
        assert!(
            questions[0].starts_with("3 untracked env file(s)"),
            "{questions:?}"
        );
        assert_eq!(repo.committed_paths(), "media/compose.yml\n");
    }

    #[test]
    fn unmerged_files_get_no_offer() {
        for code in ["DD", "AU", "UD", "UA", "DU", "AA", "UU"] {
            assert!(is_unmerged(code.as_bytes()), "{code}");
        }
        for code in [" D", "D ", "AD", " M", "??"] {
            assert!(!is_unmerged(code.as_bytes()), "{code}");
        }
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/compose.yml", "services: {}\n# stashed\n");
        repo.run(&["stash", "-q"]);
        repo.write("media/compose.yml", "services: {}\n# committed\n");
        repo.run(&["commit", "-qam", "Change compose"]);
        assert!(
            git(repo.path())
                .args(["stash", "pop", "-q"])
                .stdin(Stdio::null())
                .output()
                .is_ok()
        );
        let head = repo.head();
        assert_eq!(repo.offer(&[]), Vec::<String>::new());
        assert_eq!(repo.head(), head);
        assert!(repo.run(&["status", "--porcelain"]).starts_with("UU "));
    }

    #[test]
    fn quiet_runs_get_no_offer() {
        assert!(!offers_at(LevelFilter::WARN));
        assert!(!offers_at(LevelFilter::ERROR));
        assert!(offers_at(LevelFilter::INFO));
        assert!(offers_at(LevelFilter::DEBUG));
    }

    #[test]
    fn stacks_sharing_a_repository_get_one_commit() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("apps/compose.yml", "services: {}\n");
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");

        let questions = scripted_offer(
            &[repo.stack("apps"), repo.stack("media")],
            Action::Down,
            &["y"],
        );
        assert!(questions[0].starts_with("Commit 2 changed files"));
        assert_eq!(
            repo.committed_paths(),
            "apps/compose.yml\nmedia/compose.yml\n"
        );
        assert_eq!(
            repo.run(&["log", "-1", "--format=%s"]),
            "chore(stacks): update stack files after holo docker down\n"
        );
    }

    #[test]
    fn only_generated_files_produce_no_offer() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/.compose.auto.yml", "generated\n");
        repo.write("media/service/.compose.auto.ingress.yml", "generated\n");

        repo.offer(&[]);
    }

    #[test]
    fn staged_and_unstaged_deletions_are_committed() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/obsolete.yml", "services: {}\n");
        repo.run(&["add", "-A"]);
        repo.run(&["commit", "-qm", "Track obsolete file"]);
        repo.run(&["rm", "media/obsolete.yml"]);
        fs::remove_file(repo.path().join("media/compose.yml")).unwrap();

        repo.offer(&["y"]);
        assert_eq!(repo.run(&["ls-tree", "-r", "HEAD"]), "");
    }

    #[test]
    fn a_rejected_commit_keeps_head_and_skips_the_push_offer() {
        let Some(repo) = TestRepo::new() else { return };
        let _upstream = repo.upstream();
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");
        repo.write(
            ".git/hooks/pre-commit",
            "#!/bin/sh\necho 'Commit rejected' >&2\nexit 1\n",
        );
        fs::set_permissions(
            repo.path().join(".git/hooks/pre-commit"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let head = repo.head();

        let repository = Repository {
            top: repo.path().to_owned(),
            scope: "media",
        };
        let error = repository
            .offer(
                Action::Up,
                Some(&mut |question: &str| {
                    assert!(question.starts_with("Commit "));
                    true
                }),
            )
            .unwrap_err();
        assert!(error.to_string().contains("git commit failed"));
        assert_eq!(repo.head(), head);
    }

    #[test]
    fn push_targets_the_upstream_even_if_push_default_is_nothing() {
        let Some(repo) = TestRepo::new() else { return };
        let bare = repo.upstream();
        repo.run(&["config", "push.default", "nothing"]);
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");

        let questions = repo.offer(&["y", "y"]);
        assert_eq!(questions[1], "Push to origin/deployed? [y/N]");
        assert_eq!(
            read_git(bare.path(), &["rev-parse", "refs/heads/deployed"]).unwrap(),
            repo.head().as_bytes()
        );
    }

    #[test]
    fn push_resolves_upstream_literally_for_branch_with_special_characters() {
        let Some(repo) = TestRepo::new() else { return };
        repo.run(&["checkout", "-qb", "feat/{1,2}.v1"]);
        let bare = repo.upstream();
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");

        let questions = repo.offer(&["y", "y"]);
        assert_eq!(questions[1], "Push to origin/deployed? [y/N]");
        assert_eq!(
            read_git(bare.path(), &["rev-parse", "refs/heads/deployed"]).unwrap(),
            repo.head().as_bytes()
        );
    }

    #[test]
    fn skips_offer_during_detached_head_and_in_progress_git_operations() {
        let Some(repo) = TestRepo::new() else { return };
        repo.write("media/compose.yml", "services: {}\n# hand edit\n");
        let head = repo.head();

        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
        ] {
            let marker_path = repo.path().join(".git").join(marker);
            fs::write(&marker_path, head.as_bytes()).unwrap();
            assert_eq!(repo.offer(&[]), Vec::<String>::new(), "{marker}");
            assert_eq!(repo.head(), head, "{marker}");
            fs::remove_file(&marker_path).unwrap();
        }

        repo.run(&["checkout", "-q", "--detach", "HEAD"]);
        assert_eq!(repo.offer(&[]), Vec::<String>::new());
        assert_eq!(repo.head(), head);
    }

    #[test]
    fn changes_skips_ad_and_classifies_unstaged_deletions() {
        let map = changes(b"AD gone.yml\0 M keep.yml\0MD unstaged.yml\0D  staged.yml\0");
        assert!(!map.contains_key(Path::new("gone.yml")));
        assert!(matches!(
            map.get(Path::new("keep.yml")),
            Some(Change::Ordinary)
        ));
        assert!(matches!(
            map.get(Path::new("unstaged.yml")),
            Some(Change::Deleted)
        ));
        assert!(matches!(
            map.get(Path::new("staged.yml")),
            Some(Change::StagedDeletion)
        ));
    }

    #[test]
    fn check_deletions_refuses_replaced_paths_and_propagates_inspection_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let replaced = tmp.path().join("replaced.yml");
        fs::write(&replaced, "new\n").unwrap();
        let mut deleted = BTreeMap::new();
        deleted.insert(Path::new("missing.yml"), Change::Deleted);
        check_deletions(tmp.path(), &deleted).unwrap();

        deleted.insert(Path::new("replaced.yml"), Change::Deleted);
        let err = check_deletions(tmp.path(), &deleted)
            .unwrap_err()
            .to_string();
        assert!(err.contains("another entry replaced it"), "{err}");

        let err = check_deleted_path(tmp.path(), Path::new("replaced.yml/child"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot check the deletion of"), "{err}");
    }

    fn run_git_pty_probe(test_name: &str, mode: &str, suffix: &str) {
        let exe = std::env::current_exe().unwrap();
        let command =
            format!("exec \"$HOLO_TEST_EXE\" --exact '{test_name}' --test-threads=1 {suffix}");
        let output = Command::new("script")
            .args(["--quiet", "--return", "--command", &command, "/dev/null"])
            .env("SHELL", "/bin/sh")
            .env("HOLO_TEST_EXE", exe)
            .env("HOLO_TEST_GIT_PROBE", mode)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "probe {mode} failed ({:?}):\nstdout: {stdout}\nstderr: {stderr}",
            output.status
        );
    }

    #[test]
    fn interactive_terminal_requires_both_stdin_and_stderr_ttys() {
        const TEST: &str = "git::tests::interactive_terminal_requires_both_stdin_and_stderr_ttys";
        match std::env::var("HOLO_TEST_GIT_PROBE").as_deref() {
            Ok("both") => {
                assert!(io::stdin().is_terminal() && io::stderr().is_terminal());
                assert!(interactive_terminal());
            }
            Ok("no_stdin") => {
                assert!(!io::stdin().is_terminal() && io::stderr().is_terminal());
                assert!(!interactive_terminal());
            }
            Ok("no_stderr") => {
                assert!(io::stdin().is_terminal() && !io::stderr().is_terminal());
                assert!(!interactive_terminal());
            }
            _ => {
                run_git_pty_probe(TEST, "both", "");
                run_git_pty_probe(TEST, "no_stdin", "< /dev/null");
                run_git_pty_probe(TEST, "no_stderr", "2> /dev/null");
            }
        }
    }

    #[test]
    fn ask_reads_yes_and_no_from_stdin() {
        const TEST: &str = "git::tests::ask_reads_yes_and_no_from_stdin";
        match std::env::var("HOLO_TEST_GIT_ASK").as_deref() {
            Ok("yes") => assert!(ask("Commit?")),
            Ok("no") => assert!(!ask("Commit?")),
            _ => {
                for (mode, input) in [("yes", b"y\n".as_slice()), ("no", b"n\n".as_slice())] {
                    let mut child = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", TEST, "--test-threads=1"])
                        .env("HOLO_TEST_GIT_ASK", mode)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .unwrap();
                    child.stdin.take().unwrap().write_all(input).unwrap();
                    let output = child.wait_with_output().unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains("1 passed"),
                        "ask probe {mode} failed: {stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
        }
    }
}
