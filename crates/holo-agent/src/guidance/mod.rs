//! holo's guidance for coding agents in the agent files of a stacks
//! repository: a versioned block in `AGENTS.md` that `holo agent init`
//! writes and `holo update` refreshes.

mod block;
mod record;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, IsTerminal as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_log::{done, note};
use holo_sys::dir::{Dir, Entry, FILE_LIMIT, Version, cannot_read, read_rest};
use tracing::level_filters::LevelFilter;
use tracing::{debug, error, warn};

use self::block::{Found, IMPORTS, appended, block, find, has_marker, imports_agents, with_block};
use self::record::{Record, record_path};

pub use self::block::{VERSION, text};

/// The file that holds the block.
const AGENTS: &str = "AGENTS.md";

/// Runs `holo agent init`: writes the guidance into the folder of every
/// registered stack. Returns whether every folder succeeded; it logs each
/// failure and goes on with the next folder.
#[must_use]
pub fn init(config: &Config) -> bool {
    if config.stacks().is_empty() {
        note!("no stack is registered, so there is no folder for the agent guidance");
        return true;
    }
    let folders = folders(config.stacks(), config.stacks_dir().as_deref());
    for name in &folders.without {
        note!(
            "stack `{name}` has no folder for the agent guidance: it is outside every git repository and outside stacks_dir"
        );
    }
    let mut ok = true;
    for folder in &folders.found {
        if let Err(err) = write_folder(folder) {
            error!("agent guidance in {}: {err:#}", folder.display());
            ok = false;
        }
    }
    ok
}

/// Writes the guidance into `folder`. It plans every file first, so a link
/// or a malformed block in `AGENTS.md` stops the folder before any write.
fn write_folder(folder: &Path) -> Result<()> {
    let dir = Dir::open_following(folder)?;
    let mut writes = Vec::new();
    writes.extend(plan_agents(&dir)?);
    for (name, line) in IMPORTS {
        writes.extend(plan_import(&dir, name, line)?);
    }
    if writes.is_empty() {
        note!("agent guidance in {} is up to date", folder.display());
    }
    for write in writes {
        write.apply(&dir)?;
    }
    Ok(())
}

/// A planned write of one agent file.
struct Write {
    name: &'static str,
    /// The file as holo read it, or `None` to create it.
    old: Option<Version>,
    contents: String,
    /// What the log line says holo did, before the path.
    done: &'static str,
}

impl Write {
    fn apply(self, dir: &Dir) -> Result<()> {
        let bytes = self.contents.as_bytes();
        let published = match &self.old {
            Some(old) => dir.replace(self.name, old, bytes)?,
            None => dir.create(self.name, bytes)?,
        };
        let path = dir.path(self.name);
        if let Some(err) = published.unsynced {
            warn!(
                "{} is in place, but may not survive a crash: {err:#}",
                path.display()
            );
        }
        done!("{} {}", self.done, path.display());
        Ok(())
    }
}

/// Plans `AGENTS.md`: create it, add the block, replace an older block, or
/// nothing when its block is this version or newer.
fn plan_agents(dir: &Dir) -> Result<Option<Write>> {
    let Some(old) = dir.read(AGENTS)? else {
        return Ok(Some(Write {
            name: AGENTS,
            old: None,
            contents: block(),
            done: "created",
        }));
    };
    let path = dir.path(AGENTS);
    let text = std::str::from_utf8(&old.bytes)
        .with_context(|| format!("{} is not UTF-8 text", path.display()))?;
    let (contents, done) = match find(text) {
        Found::Malformed(reason) => bail!(malformed(&path, reason)),
        Found::Block { version, .. } if version >= VERSION => return Ok(None),
        Found::Block { range, .. } => (
            with_block(text, Some(range)),
            "updated holo's agent guidance in",
        ),
        Found::Absent => (with_block(text, None), "added holo's agent guidance to"),
    };
    Ok(Some(Write {
        name: AGENTS,
        old: Some(old),
        contents,
        done,
    }))
}

/// Reads an already-opened file from `dir` as a [`Version`] without reopening
/// the path.
fn read_open(dir: &Dir, name: &str, file: &fs::File) -> Result<Version> {
    let path = dir.path(name);
    let meta = file.metadata().with_context(|| cannot_read(&path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut bytes = Vec::new();
    read_rest(file, &path, &mut bytes)?;
    dir.version(name, file, bytes)
}

/// Plans a file that imports `AGENTS.md` with `line`: create it, append the
/// line, or nothing when it is a link or already imports `AGENTS.md`.
fn plan_import(dir: &Dir, name: &'static str, line: &str) -> Result<Option<Write>> {
    let old = match dir.entry(name)? {
        Entry::Link => {
            debug!("{} is a link; holo leaves it", dir.path(name).display());
            return Ok(None);
        }
        Entry::Missing => {
            return Ok(Some(Write {
                name,
                old: None,
                contents: format!("{line}\n"),
                done: "created",
            }));
        }
        Entry::File(file) => read_open(dir, name, &file)?,
    };
    let text = std::str::from_utf8(&old.bytes)
        .with_context(|| format!("{} is not UTF-8 text", dir.path(name).display()))?;
    if imports_agents(text) {
        return Ok(None);
    }
    let contents = appended(text, line);
    Ok(Some(Write {
        name,
        old: Some(old),
        contents,
        done: "added the import of AGENTS.md to",
    }))
}

/// Offers `holo agent init` once for each guidance folder of `stacks`
/// whose `AGENTS.md` has no block, after `holo docker up` or `down`. It
/// asks on a terminal and notes the command otherwise, and records the
/// folder either way. Problems are warnings.
pub fn offer(config: &Config, stacks: &[(String, PathBuf)]) {
    if !offers_at(LevelFilter::current()) {
        return;
    }
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    let record = record_path(|name| std::env::var_os(name));
    offer_with(config, stacks, record, terminal.then_some(ask));
}

fn offer_with(
    config: &Config,
    stacks: &[(String, PathBuf)],
    record: Option<PathBuf>,
    mut ask: Option<impl FnMut(&str) -> bool>,
) {
    let pending = folders(
        stacks.iter().map(|(name, root)| (name, root)),
        config.stacks_dir().as_deref(),
    )
    .found
    .into_iter()
    .filter(|folder| lacks_block(folder))
    .collect::<Vec<_>>();
    if pending.is_empty() {
        return;
    }
    let Some(path) = record else {
        warn!("cannot find the record of offered agent guidance: set XDG_STATE_HOME or HOME");
        return;
    };
    let mut record = match Record::load(path) {
        Ok(record) => record,
        Err(err) => return warn!("{err:#}"),
    };
    for folder in pending {
        if record.contains(&folder) {
            continue;
        }
        if let Err(err) = record.add(&folder) {
            return warn!("{err:#}");
        }
        offer_folder(&folder, ask.as_mut());
    }
}

fn offer_folder(folder: &Path, ask: Option<&mut impl FnMut(&str) -> bool>) {
    let Some(ask) = ask else {
        note!(
            "run `holo agent init` to add holo's guidance for coding agents to {}",
            folder.display()
        );
        return;
    };
    let question = format!(
        "Add holo's guidance for coding agents to AGENTS.md, CLAUDE.md and GEMINI.md in {}? [y/N]",
        folder.to_string_lossy().escape_debug()
    );
    if ask(&question)
        && let Err(err) = write_folder(folder)
    {
        warn!("agent guidance in {}: {err:#}", folder.display());
    }
}

/// Whether the `AGENTS.md` of `folder` is missing or has no block. A link,
/// which `holo agent init` refuses, and a file holo cannot read count as
/// having one, so holo makes no offer for them.
fn lacks_block(folder: &Path) -> bool {
    let path = folder.join(AGENTS);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= FILE_LIMIT => {
            fs::read(&path).is_ok_and(|bytes| {
                std::str::from_utf8(&bytes).is_ok_and(|text| find(text) == Found::Absent)
            })
        }
        Ok(_) => false,
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    }
}

/// What [`refresh`] found: one row for each `AGENTS.md` with a block, and
/// for each that failed.
#[derive(Debug, Default)]
pub struct GuidanceReport {
    /// The rows, in folder order.
    pub files: Vec<GuidanceFile>,
    /// Whether a file failed.
    pub failed: bool,
}

/// One `AGENTS.md` with a block, or one that failed.
#[derive(Debug)]
pub struct GuidanceFile {
    /// The path of the `AGENTS.md`.
    pub path: PathBuf,
    /// The version of its block; `None` when it failed.
    pub version: Option<u32>,
    /// What holo found or did.
    pub status: GuidanceStatus,
}

/// What happened to a guidance block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuidanceStatus {
    /// Its version is this holo's, or newer.
    UpToDate,
    /// `--check`: it would be replaced at this version.
    Update(u32),
    /// It was replaced.
    Updated,
    /// It couldn't be checked or replaced.
    Failed,
}

/// The guidance step of `holo update`: replaces each block older than this
/// holo's, unless `check`. It never creates a file or adds a block.
#[must_use]
pub fn refresh(config: &Config, check: bool) -> GuidanceReport {
    let mut report = GuidanceReport::default();
    let found = folders(config.stacks(), config.stacks_dir().as_deref()).found;
    for folder in found {
        let path = folder.join(AGENTS);
        match refresh_file(&folder, check) {
            Ok(None) => {}
            Ok(Some((version, status))) => report.files.push(GuidanceFile {
                path,
                version: Some(version),
                status,
            }),
            Err(err) => {
                error!("agent guidance in {}: {err:#}", path.display());
                report.failed = true;
                report.files.push(GuidanceFile {
                    path,
                    version: None,
                    status: GuidanceStatus::Failed,
                });
            }
        }
    }
    report
}

/// Refreshes the block in the `AGENTS.md` of `folder`. `None` when there
/// is no file or no block.
fn refresh_file(folder: &Path, check: bool) -> Result<Option<(u32, GuidanceStatus)>> {
    if !folder.exists() {
        debug!(
            "{} does not exist; no agent guidance to refresh",
            folder.display()
        );
        return Ok(None);
    }
    let dir = Dir::open_following(folder)?;
    let path = dir.path(AGENTS);
    let old = match dir.entry(AGENTS)? {
        Entry::Link => return linked_status(&path, check),
        Entry::Missing => return Ok(None),
        Entry::File(file) => read_open(&dir, AGENTS, &file)?,
    };
    let Ok(text) = std::str::from_utf8(&old.bytes) else {
        ensure!(
            !has_marker(&old.bytes),
            "{} is not UTF-8 text",
            path.display()
        );
        return Ok(None);
    };
    let (version, range) = match find(text) {
        Found::Absent => return Ok(None),
        Found::Malformed(reason) => bail!(malformed(&path, reason)),
        Found::Block { version, range } => (version, range),
    };
    if version >= VERSION {
        return Ok(Some(up_to_date(&path, version, check)));
    }
    if check {
        return Ok(Some((version, GuidanceStatus::Update(VERSION))));
    }
    let contents = with_block(text, Some(range));
    Write {
        name: AGENTS,
        old: Some(old),
        contents,
        done: "updated holo's agent guidance in",
    }
    .apply(&dir)?;
    note!("commit the change to {} in its repository", path.display());
    Ok(Some((version, GuidanceStatus::Updated)))
}

/// The status of a block at this holo's version or newer, with a note
/// unless `check`.
fn up_to_date(path: &Path, version: u32, check: bool) -> (u32, GuidanceStatus) {
    if !check {
        note!(
            "agent guidance in {}: version {version} is up to date",
            path.display()
        );
    }
    (version, GuidanceStatus::UpToDate)
}

/// The status of an `AGENTS.md` that is a link. holo never writes through
/// it, so an older or malformed block is an error. A target that is not a
/// regular file, is larger than holo reads, or has no block is nothing to
/// refresh.
fn linked_status(path: &Path, check: bool) -> Result<Option<(u32, GuidanceStatus)>> {
    let readable = fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= FILE_LIMIT);
    let Some(text) = readable.then(|| fs::read_to_string(path).ok()).flatten() else {
        return Ok(None);
    };
    match find(&text) {
        Found::Absent => Ok(None),
        Found::Block { version, .. } if version >= VERSION => {
            Ok(Some(up_to_date(path, version, check)))
        }
        _ => bail!(
            "{} is a link, which holo never writes through",
            path.display()
        ),
    }
}

/// The error for a block holo cannot read.
fn malformed(path: &Path, reason: &str) -> String {
    format!(
        "{} has {reason}; fix or remove holo's guidance block",
        path.display()
    )
}

/// The guidance folders of some stacks, and the stacks that have none.
#[derive(Debug, Default, PartialEq, Eq)]
struct Folders {
    found: BTreeSet<PathBuf>,
    without: Vec<String>,
}

/// The guidance folder of each stack: the top of the git work tree that
/// holds it, else `stacks_dir` when the stack is inside it. Never the
/// current folder.
fn folders<'a>(
    stacks: impl IntoIterator<Item = (&'a String, &'a PathBuf)>,
    stacks_dir: Option<&Path>,
) -> Folders {
    let mut folders = Folders::default();
    for (name, root) in stacks {
        if !root.is_dir() {
            debug!("skipping missing stack `{name}` at {}", root.display());
            continue;
        }
        let folder = git_top(root).or_else(|| {
            stacks_dir
                .filter(|dir| root.starts_with(dir))
                .map(Path::to_owned)
        });
        match folder {
            Some(folder) => {
                folders.found.insert(folder);
            }
            None => folders.without.push(name.clone()),
        }
    }
    folders
}

/// Whether holo offers at the log `level`. With `-q` it shows only
/// warnings and errors, so it could not show the files it asks about.
fn offers_at(level: LevelFilter) -> bool {
    level >= LevelFilter::INFO
}

fn ask(question: &str) -> bool {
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
    io::stdin().read_line(&mut answer).is_ok() && {
        let trimmed = answer.trim();
        trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
    }
}

/// Variables that make git use another repository than the one that holds
/// `root`, from `git rev-parse --local-env-vars`.
const GIT_REPOSITORY_VARIABLES: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
];

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    for variable in GIT_REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    #[cfg(test)]
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

/// The top folder of the git work tree that holds `root`, or `None` when
/// git or a work tree is unavailable.
fn git_top(root: &Path) -> Option<PathBuf> {
    let output = git(root)
        .args(["rev-parse", "--show-toplevel"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let bytes = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    Some(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::block::END;
    use super::record::RECORD;
    use super::*;

    fn git_init(dir: &Path) {
        let status = git(dir).args(["init", "-q"]).status().unwrap();
        assert!(status.success());
    }

    fn stacks(roots: &[(&str, PathBuf)]) -> Vec<(String, PathBuf)> {
        roots
            .iter()
            .map(|(name, root)| ((*name).to_owned(), root.clone()))
            .collect()
    }

    #[test]
    fn stacks_in_one_repository_share_its_top() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().canonicalize().unwrap().join("stacks");
        for stack in ["apps", "media"] {
            fs::create_dir_all(repo.join(stack)).unwrap();
        }
        git_init(&repo);
        let stacks = stacks(&[("apps", repo.join("apps")), ("media", repo.join("media"))]);
        let found = folders(stacks.iter().map(|(n, r)| (n, r)), None);
        assert_eq!(found.found, BTreeSet::from([repo]));
        assert_eq!(found.without, Vec::<String>::new());
    }

    #[test]
    fn missing_registered_stack_inside_stacks_dir_is_skipped() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let dir = home.join("holo");
        fs::create_dir_all(&dir).unwrap();
        let stacks = stacks(&[("gone", dir.join("gone"))]);
        let found = folders(stacks.iter().map(|(n, r)| (n, r)), Some(&dir));
        assert!(found.found.is_empty(), "{found:?}");
        assert!(found.without.is_empty(), "{found:?}");
    }

    #[test]
    fn a_stack_outside_git_uses_stacks_dir_only_when_inside_it() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let dir = home.join("holo");
        fs::create_dir_all(dir.join("web")).unwrap();
        fs::create_dir_all(home.join("other/api")).unwrap();
        let stacks = stacks(&[("web", dir.join("web")), ("api", home.join("other/api"))]);
        let found = folders(stacks.iter().map(|(n, r)| (n, r)), Some(&dir));
        assert_eq!(found.found, BTreeSet::from([dir]));
        assert_eq!(found.without, ["api"]);
    }

    /// A stack `media` in a git repository, a config, and a record path.
    struct OfferFixture {
        tmp: TempDir,
        repo: PathBuf,
        config: Config,
    }

    impl OfferFixture {
        fn new() -> Self {
            let tmp = TempDir::new().unwrap();
            let repo = tmp.path().canonicalize().unwrap().join("stacks");
            fs::create_dir_all(repo.join("media")).unwrap();
            git_init(&repo);
            let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
            Self { tmp, repo, config }
        }

        fn record(&self) -> PathBuf {
            self.tmp.path().join("state").join(RECORD)
        }

        /// A file that the record must never write through, and the path
        /// of the record's temporary file.
        fn plant_victim(&self) -> (PathBuf, PathBuf) {
            let state = self.record().parent().unwrap().to_owned();
            fs::create_dir_all(&state).unwrap();
            let victim = self.tmp.path().join("victim");
            fs::write(&victim, "keep\n").unwrap();
            let tmp = state.join(format!(
                ".agent-guidance-offered.{}.tmp",
                std::process::id()
            ));
            (victim, tmp)
        }

        fn offer(&self, answer: Option<bool>) -> Vec<String> {
            let mut questions = Vec::new();
            let stacks = [("media".to_owned(), self.repo.join("media"))];
            let ask = |question: &str| {
                questions.push(question.to_owned());
                answer.unwrap_or(false)
            };
            offer_with(
                &self.config,
                &stacks,
                Some(self.record()),
                answer.is_some().then_some(ask),
            );
            questions
        }
    }

    #[test]
    fn an_accepted_offer_writes_the_guidance() {
        let fx = OfferFixture::new();
        let questions = fx.offer(Some(true));
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert!(questions[0].starts_with("Add holo's guidance for coding agents"));
        assert!(
            fs::read_to_string(fx.repo.join(AGENTS))
                .unwrap()
                .contains(END)
        );
        assert_eq!(
            fs::read_to_string(fx.repo.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );
        assert_eq!(
            fs::read_to_string(fx.record()).unwrap(),
            format!("{}\n", fx.repo.display())
        );
    }

    #[test]
    fn a_declined_offer_is_not_made_again() {
        let fx = OfferFixture::new();
        assert_eq!(fx.offer(Some(false)).len(), 1);
        assert!(!fx.repo.join(AGENTS).exists());
        assert_eq!(fx.offer(Some(true)), Vec::<String>::new());
        assert!(!fx.repo.join(AGENTS).exists());
    }

    #[test]
    fn without_a_terminal_the_offer_asks_nothing_and_is_recorded() {
        let fx = OfferFixture::new();
        assert_eq!(fx.offer(None), Vec::<String>::new());
        assert!(!fx.repo.join(AGENTS).exists());
        assert_eq!(
            fs::read_to_string(fx.record()).unwrap(),
            format!("{}\n", fx.repo.display())
        );
    }

    #[test]
    fn no_offer_when_agents_md_has_a_block() {
        let fx = OfferFixture::new();
        fs::write(fx.repo.join(AGENTS), block()).unwrap();
        assert_eq!(fx.offer(Some(true)), Vec::<String>::new());
        assert!(!fx.record().exists());
    }

    #[test]
    fn no_offer_when_agents_md_is_a_link() {
        let fx = OfferFixture::new();
        fs::write(fx.repo.join("notes.md"), "# Notes\n").unwrap();
        std::os::unix::fs::symlink("notes.md", fx.repo.join(AGENTS)).unwrap();
        assert_eq!(fx.offer(Some(true)), Vec::<String>::new());
        assert!(!fx.record().exists());
        std::fs::remove_file(fx.repo.join(AGENTS)).unwrap();
        std::os::unix::fs::symlink("missing.md", fx.repo.join(AGENTS)).unwrap();
        assert_eq!(fx.offer(Some(true)), Vec::<String>::new());
        assert!(!fx.record().exists());
    }

    #[test]
    fn the_record_is_saved_without_following_a_link() {
        let fx = OfferFixture::new();
        let state = fx.record().parent().unwrap().to_owned();
        fs::create_dir_all(&state).unwrap();
        let victim = fx.tmp.path().join("victim");
        fs::write(&victim, "keep\n").unwrap();
        // Plant a symlink at the next temp name `holo_sys::fs::replace` will try;
        // `replace` skips it (`O_CREAT | O_EXCL`) and uses the next unique name.
        let counter = holo_sys::fs::next_temp_counter();
        let tmp = state.join(format!(
            ".agent-guidance-offered.{}.{counter}.tmp",
            std::process::id()
        ));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        assert_eq!(fx.offer(Some(true)).len(), 1);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep\n");
        assert!(tmp.is_symlink());
        assert_eq!(
            fs::read_to_string(fx.record()).unwrap(),
            format!("{}\n", fx.repo.display())
        );
    }

    #[test]
    fn symlinked_and_oversized_records_are_refused() {
        let fx = OfferFixture::new();
        let (victim, _tmp) = fx.plant_victim();
        std::os::unix::fs::symlink(&victim, fx.record()).unwrap();
        // Reading refuses the symlink and does not touch the victim.
        assert!(Record::load(fx.record()).is_err());
        assert_eq!(fx.offer(None), Vec::<String>::new());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep\n");
        assert!(fx.record().is_symlink());

        // Saving directly to a symlink also refuses without touching the victim.
        let mut record = Record::empty(fx.record());
        assert!(record.add(&fx.repo).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep\n");
        assert!(fx.record().is_symlink());

        // Oversized record is refused on load.
        fs::remove_file(fx.record()).unwrap();
        let big = vec![b'a'; usize::try_from(FILE_LIMIT).unwrap() + 1];
        fs::write(fx.record(), big).unwrap();
        let err = Record::load(fx.record()).err().unwrap();
        assert!(format!("{err:#}").contains("larger than"), "{err:#}");
    }

    #[test]
    fn no_offer_when_the_record_cannot_be_saved() {
        let fx = OfferFixture::new();
        fs::write(fx.tmp.path().join("state"), "a file, not a folder").unwrap();
        assert_eq!(fx.offer(Some(true)), Vec::<String>::new());
        assert!(!fx.repo.join(AGENTS).exists());
    }

    #[test]
    fn offers_for_plain_agents_md_up_to_file_limit_only() {
        let fx = OfferFixture::new();
        let exact = vec![b'a'; usize::try_from(FILE_LIMIT).unwrap()];
        fs::write(fx.repo.join(AGENTS), &exact).unwrap();
        assert!(lacks_block(&fx.repo));
        assert_eq!(fx.offer(Some(false)).len(), 1);

        let oversized = vec![b'a'; usize::try_from(FILE_LIMIT).unwrap() + 1];
        fs::write(fx.repo.join(AGENTS), &oversized).unwrap();
        assert!(!lacks_block(&fx.repo));
    }

    #[test]
    fn linked_agents_md_handles_up_to_date_and_oversized_targets() {
        let tmp = TempDir::new().unwrap();
        let link = tmp.path().join(AGENTS);

        let current = tmp.path().join("current.md");
        fs::write(&current, block()).unwrap();
        std::os::unix::fs::symlink(&current, &link).unwrap();
        assert_eq!(
            linked_status(&link, true).unwrap(),
            Some((VERSION, GuidanceStatus::UpToDate))
        );

        let mut oversized =
            "<!-- holo-agent-guidance version=0 -->\nold\n<!-- /holo-agent-guidance -->\n"
                .as_bytes()
                .to_vec();
        oversized.resize(usize::try_from(FILE_LIMIT).unwrap() + 1, b'a');
        let big = tmp.path().join("big.md");
        fs::write(&big, oversized).unwrap();
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&big, &link).unwrap();
        assert_eq!(linked_status(&link, true).unwrap(), None);
    }
}
