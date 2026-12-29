//! Versioned guidance marker scanning, block rendering, and import helpers.

use std::ops::Range;

/// The text inside the block. A change raises [`VERSION`].
const TEXT: &str = include_str!("../guidance.md");

/// The version of the guidance text. `holo update` replaces an older block.
pub const VERSION: u32 = 2;

/// The files that import `AGENTS.md`, with the line that imports it.
pub(super) const IMPORTS: [(&str, &str); 2] =
    [("CLAUDE.md", "@AGENTS.md"), ("GEMINI.md", "@./AGENTS.md")];

/// The start of the block's first line, before the version.
const START: &str = "<!-- holo-agent-guidance";
/// The block's last line.
pub(super) const END: &str = "<!-- /holo-agent-guidance -->";

/// The text of the block, for the test that parses the commands of the
/// agent texts.
#[must_use]
pub fn text() -> &'static str {
    TEXT
}

/// Whether a line of `text`, without its surrounding spaces, imports
/// `AGENTS.md`.
pub(super) fn imports_agents(text: &str) -> bool {
    text.lines()
        .any(|line| IMPORTS.iter().any(|(_, import)| line.trim() == *import))
}

/// `text` with a blank line and `line` appended.
pub(super) fn appended(text: &str, line: &str) -> String {
    if text.is_empty() {
        return format!("{line}\n");
    }
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    format!("{text}{newline}\n{line}\n")
}

/// Whether `bytes` holds a marker of the block.
pub(super) fn has_marker(bytes: &[u8]) -> bool {
    bytes
        .windows(START.len())
        .any(|window| window == START.as_bytes())
        || bytes
            .windows(END.len())
            .any(|window| window == END.as_bytes())
}

/// What [`find`] found in the text of an `AGENTS.md`.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// No block.
    Absent,
    /// One block, at `range`, the bytes of its lines with the last newline.
    Block { version: u32, range: Range<usize> },
    /// Marker lines that do not form one block.
    Malformed(&'static str),
}

/// Finds the block in `text`. A marker is a whole line.
pub(super) fn find(text: &str) -> Found {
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
        } else if is_start(line) {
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

/// Whether `line` is meant as a start line: [`START`] followed by a space
/// or the end of the line. Another comment that only shares the prefix,
/// such as `<!-- holo-agent-guidance-notes -->`, is not one.
fn is_start(line: &str) -> bool {
    line.strip_prefix(START)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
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
pub(super) fn block() -> String {
    format!("{START} version={VERSION} -->\n{TEXT}{END}\n")
}

/// `text` with the block in place of `range`, or with a blank line and the
/// block appended when `range` is `None`.
pub(super) fn with_block(text: &str, range: Option<Range<usize>>) -> String {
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
    use std::fmt::Write as _;

    use sha2::{Digest as _, Sha256};

    use super::*;

    fn sha256(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    #[test]
    fn guidance_version_matches_its_text() {
        assert_eq!(
            (VERSION, sha256(TEXT.as_bytes()).as_str()),
            (
                2,
                "e3ef23287a5983d587974c6721cb86d396889aff607fafb1fd50cce10124cff9"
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
            (
                "<!-- holo-agent-guidance version=+1 -->\n".to_owned(),
                "a start line holo cannot read",
            ),
        ] {
            assert_eq!(find(&text), Found::Malformed(reason), "{text:?}");
        }
    }

    #[test]
    fn ignores_comments_that_only_share_the_prefix() {
        let text = "<!-- holo-agent-guidance-notes -->\nNotes\n";
        assert_eq!(find(text), Found::Absent);
        let with = format!("{text}{}", block());
        assert!(matches!(
            find(&with),
            Found::Block {
                version: VERSION,
                ..
            }
        ));
    }

    #[test]
    fn finds_a_block_with_crlf_line_endings() {
        let text = "Before\r\n<!-- holo-agent-guidance version=0 -->\r\nold\r\n<!-- /holo-agent-guidance -->\r\nAfter\r\n";
        let Found::Block { version: 0, range } = find(text) else {
            panic!("no block in {text:?}");
        };
        assert_eq!(
            with_block(text, Some(range)),
            format!("Before\r\n{}After\r\n", block())
        );
    }

    #[test]
    fn finds_markers_in_bytes() {
        assert!(has_marker(b"\xff<!-- holo-agent-guidance version=1 -->"));
        assert!(has_marker(b"\xff<!-- /holo-agent-guidance -->"));
        assert!(!has_marker(b"\xff plain notes"));
        assert!(!has_marker(
            b"\xff plain notes long enough to exceed both guidance markers"
        ));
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

    proptest::proptest! {
        #[test]
        fn proptest_refresh_preserves_surrounding_text_and_is_idempotent(
            before in "[^<]{0,64}", after in "[^<]{0,64}", version in 0..=u32::MAX,
            newline in "\\r?\\n",
        ) {
            let old_block = format!("{START} version={version} -->{newline}old{newline}{END}");
            let original = format!("{before}{newline}{old_block}{newline}{after}");
            let Found::Block { version: found, range } = find(&original) else {
                panic!("missing guidance block");
            };
            assert_eq!(found, version);
            let updated = with_block(&original, Some(range));
            assert_eq!(updated, format!("{before}{newline}{}{after}", block()));
            let Found::Block { version, range } = find(&updated) else {
                panic!("missing updated guidance block");
            };
            assert_eq!(version, VERSION);
            assert_eq!(with_block(&updated, Some(range)), updated);
        }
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
    fn finds_an_import_of_agents_md() {
        assert!(imports_agents("# Claude\n  @AGENTS.md  \n"));
        assert!(imports_agents("@./AGENTS.md"));
        assert!(!imports_agents("See @AGENTS.md for more\n"));
        assert!(!imports_agents("@docs/AGENTS.md\n"));
    }

    #[test]
    fn appends_an_import_after_a_blank_line() {
        assert_eq!(appended("", "@AGENTS.md"), "@AGENTS.md\n");
        assert_eq!(
            appended("# Claude", "@AGENTS.md"),
            "# Claude\n\n@AGENTS.md\n"
        );
        assert_eq!(
            appended("# Claude\n", "@AGENTS.md"),
            "# Claude\n\n@AGENTS.md\n"
        );
    }

    #[test]
    fn the_block_names_the_rules() {
        for phrase in [
            "https://l3uddz.github.io/holo/",
            "`holo agent`",
            "`holo stack ls`",
            "on a branch in that checkout",
            "git worktree",
            "only when the user asks",
        ] {
            assert!(text().contains(phrase), "{phrase}");
        }
    }
}
