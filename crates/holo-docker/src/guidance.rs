//! holo's guidance for coding agents in the agent files of a stacks
//! repository: a versioned block in `AGENTS.md` that `holo agent init`
//! writes and `holo update` refreshes.

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The text inside the block. A change raises [`VERSION`].
const TEXT: &str = include_str!("guidance.md");

/// The version of [`TEXT`]. `holo update` replaces an older block.
pub const VERSION: u32 = 1;

/// The start of the block's first line, before the version.
const START: &str = "<!-- holo-agent-guidance";
/// The block's last line.
const END: &str = "<!-- /holo-agent-guidance -->";

/// The text of the block, for the test that parses the commands of the
/// agent texts.
#[must_use]
pub fn text() -> &'static str {
    TEXT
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
        let folder = crate::git::top(root).or_else(|| {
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

/// What [`find`] found in the text of an `AGENTS.md`.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// No block.
    Absent,
    /// One block, at `range`, the bytes of its lines with the last newline.
    Block { version: u32, range: Range<usize> },
    /// Marker lines that do not form one block.
    Malformed(&'static str),
}

/// Finds the block in `text`. A marker is a whole line.
fn find(text: &str) -> Found {
    let mut scan = Scan::default();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Err(reason) = scan.line(line.trim_end(), offset..offset + line.len()) {
            return Found::Malformed(reason);
        }
        offset += line.len();
    }
    scan.finish()
}

/// The state of [`find`]: an open block, and the block found.
#[derive(Default)]
struct Scan {
    open: Option<(u32, usize)>,
    found: Option<(u32, Range<usize>)>,
}

impl Scan {
    fn line(&mut self, line: &str, bytes: Range<usize>) -> Result<(), &'static str> {
        if line == END {
            let (version, start) = self.open.take().ok_or("an end line without a start line")?;
            self.found = Some((version, start..bytes.end));
        } else if line.starts_with(START) {
            let version = start_version(line).ok_or("a start line holo cannot read")?;
            if self.open.is_some() || self.found.is_some() {
                return Err("more than one block");
            }
            self.open = Some((version, bytes.start));
        }
        Ok(())
    }

    fn finish(self) -> Found {
        match (self.open, self.found) {
            (Some(_), _) => Found::Malformed("a start line without an end line"),
            (None, Some((version, range))) => Found::Block { version, range },
            (None, None) => Found::Absent,
        }
    }
}

/// The version of a start line `<!-- holo-agent-guidance version=<n> -->`.
fn start_version(line: &str) -> Option<u32> {
    let digits = line
        .strip_prefix(START)?
        .strip_prefix(" version=")?
        .strip_suffix(" -->")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The block at this holo's version, ending with a newline.
fn block() -> String {
    format!("{START} version={VERSION} -->\n{TEXT}{END}\n")
}

/// `text` with the block in place of `range`, or with a blank line and the
/// block appended when `range` is `None`.
fn with_block(text: &str, range: Option<Range<usize>>) -> String {
    let block = block();
    match range {
        Some(range) => [&text[..range.start], &block, &text[range.end..]].concat(),
        None if text.is_empty() => block,
        None => {
            let newline = if text.ends_with('\n') { "" } else { "\n" };
            [text, newline, "\n", &block].concat()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    fn git_init(dir: &Path) {
        let status = Command::new("git")
            .args(["init", "-q"])
            .arg(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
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
        assert!(found.without.is_empty());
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

    #[test]
    fn guidance_version_matches_its_text() {
        assert_eq!(
            (VERSION, crate::managed::sha256(TEXT.as_bytes()).as_str()),
            (
                1,
                "651cec3e5210a061d927aaa297a89994988ffbca1a54f68825e446244cfd6bd6"
            ),
            "guidance.md changed: raise guidance::VERSION and update this hash"
        );
    }

    #[test]
    fn finds_no_block() {
        assert_eq!(find(""), Found::Absent);
        assert_eq!(find("# Notes\n\nRun the tests.\n"), Found::Absent);
    }

    #[test]
    fn finds_a_block_and_its_version() {
        let text = format!("# Notes\n\n{}After\n", block());
        let start = "# Notes\n\n".len();
        assert_eq!(
            find(&text),
            Found::Block {
                version: VERSION,
                range: start..start + block().len()
            }
        );
        let old = "<!-- holo-agent-guidance version=0 -->\nold\n<!-- /holo-agent-guidance -->";
        assert_eq!(
            find(old),
            Found::Block {
                version: 0,
                range: 0..old.len()
            }
        );
    }

    #[test]
    fn refuses_marker_lines_that_form_no_block() {
        let start = "<!-- holo-agent-guidance version=1 -->\n";
        let end = "<!-- /holo-agent-guidance -->\n";
        for (text, reason) in [
            (start.to_owned(), "a start line without an end line"),
            (end.to_owned(), "an end line without a start line"),
            (format!("{start}{end}{start}{end}"), "more than one block"),
            (format!("{start}{start}{end}"), "more than one block"),
            (
                "<!-- holo-agent-guidance version=x -->\n".to_owned(),
                "a start line holo cannot read",
            ),
            (
                "<!-- holo-agent-guidance -->\n".to_owned(),
                "a start line holo cannot read",
            ),
        ] {
            assert_eq!(find(&text), Found::Malformed(reason), "{text:?}");
        }
    }

    #[test]
    fn appends_the_block_after_a_blank_line() {
        assert_eq!(with_block("", None), block());
        assert_eq!(
            with_block("# Notes\n", None),
            format!("# Notes\n\n{}", block())
        );
        assert_eq!(
            with_block("# Notes", None),
            format!("# Notes\n\n{}", block())
        );
    }

    #[test]
    fn replaces_an_older_block_and_keeps_the_rest() {
        let text = "Before\n<!-- holo-agent-guidance version=0 -->\nold\n<!-- /holo-agent-guidance -->\nAfter\n";
        let Found::Block { version: 0, range } = find(text) else {
            panic!("no block in {text:?}");
        };
        assert_eq!(
            with_block(text, Some(range)),
            format!("Before\n{}After\n", block())
        );
    }

    #[test]
    fn the_block_names_the_rules() {
        for phrase in [
            "`holo agent`",
            "`holo stack ls`",
            "on a branch in that checkout",
            "git worktree",
            "only when the user asks",
        ] {
            assert!(TEXT.contains(phrase), "{phrase}");
        }
    }
}
