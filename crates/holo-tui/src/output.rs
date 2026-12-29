use std::collections::VecDeque;
use std::str::Chars;

use crate::action::Action;
use crate::runner::Outcome;

const MAX_LINES: usize = 2_000;

pub(crate) enum Status {
    Running,
    StartFailed,
    Finished(Outcome),
}

impl Status {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Running => "running".into(),
            Self::StartFailed => "failed to start".into(),
            Self::Finished(Outcome::Done) => "done".into(),
            Self::Finished(Outcome::Failed(code)) => format!("failed (exit {code})"),
            Self::Finished(Outcome::Interrupted) => "interrupted".into(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Output {
    pub(crate) action: Option<Action>,
    pub(crate) status: Option<Status>,
    lines: VecDeque<String>,
    /// `None` follows the tail.
    top: Option<usize>,
    height: usize,
}

impl Output {
    pub(crate) fn start(&mut self, action: Action) {
        self.action = Some(action);
        self.status = Some(Status::Running);
        self.lines.clear();
        self.top = None;
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.status, Some(Status::Running))
    }

    pub(crate) fn push(&mut self, line: &str) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
            self.top = self.top.map(|top| top.saturating_sub(1));
        }
        self.lines.push_back(clean(line));
    }

    pub(crate) fn visible(&mut self, height: u16) -> impl Iterator<Item = &str> {
        self.height = usize::from(height);
        self.lines
            .iter()
            .skip(self.top())
            .take(self.height)
            .map(String::as_str)
    }

    pub(crate) fn scroll(&mut self, delta: isize) {
        if delta >= 0 && self.top.is_none() {
            return;
        }
        let last = self.last_top();
        let next = self.top().saturating_add_signed(delta).min(last);
        self.top = (next < last || delta < 0).then_some(next);
    }

    pub(crate) fn page(&mut self, down: bool) {
        let page = isize::try_from(self.height.max(1)).unwrap_or(isize::MAX);
        self.scroll(if down { page } else { -page });
    }

    pub(crate) fn first(&mut self) {
        self.top = Some(0);
    }

    pub(crate) fn follow(&mut self) {
        self.top = None;
    }

    fn top(&self) -> usize {
        self.top.unwrap_or(self.last_top()).min(self.last_top())
    }

    fn last_top(&self) -> usize {
        self.lines.len().saturating_sub(self.height)
    }
}

pub(crate) fn clean(line: &str) -> String {
    let mut input = line.rsplit('\r').next().unwrap_or_default().chars();
    let mut text = String::new();
    while let Some(ch) = input.next() {
        match ch {
            '\x1b' => escape(&mut input),
            '\u{009b}' => skip_csi(&mut input),
            '\u{0090}' | '\u{0098}' | '\u{009d}' | '\u{009e}' | '\u{009f}' => {
                skip_string(&mut input);
            }
            '\t' => text.push_str("    "),
            ch if ch.is_control() => {}
            ch => text.push(ch),
        }
    }
    text
}

fn escape(input: &mut Chars<'_>) {
    match input.next() {
        Some('[') => skip_csi(input),
        Some(']' | 'P' | 'X' | '^' | '_') => skip_string(input),
        Some(' '..='/') => {
            for ch in input {
                if !(' '..='/').contains(&ch) {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn skip_csi(input: &mut Chars<'_>) {
    for ch in input {
        if ('@'..='~').contains(&ch) {
            break;
        }
    }
}

fn skip_string(input: &mut Chars<'_>) {
    let mut esc = false;
    for ch in input {
        if ch == '\x07' || ch == '\u{009c}' || (ch == '\\' && esc) {
            break;
        }
        esc = ch == '\x1b';
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn proptest_terminal_output_discards_controls_and_preserves_visible_progress(
            previous in "(?s).{0,64}", color in 0..=255u8, label in "[a-zA-Z0-9 é界]{1,32}",
        ) {
            let line = format!("{previous}\r\x1b[38;5;{color}m{label}\x1b[0m\tok");
            assert_eq!(clean(&line), format!("{label}    ok"));
            let cleaned = clean(&previous);
            assert!(!cleaned.contains(char::is_control));
            assert_eq!(clean(&cleaned), cleaned);
        }

        #[test]
        fn proptest_scrolling_up_holds_the_view_until_follow_resumes(
            height in 1..20u16, extra in 1..24usize, arriving in 1..16usize,
        ) {
            let mut output = Output::default();
            for i in 0..usize::from(height) + extra {
                output.push(&i.to_string());
            }
            assert_eq!(output.visible(height).next(), Some(extra.to_string().as_str()));
            output.scroll(-1);
            let held: Vec<_> = output.visible(height).map(str::to_owned).collect();
            assert_eq!(held.len(), usize::from(height));
            assert_eq!(held[0], (extra - 1).to_string());
            for _ in 0..arriving {
                output.push("new");
            }
            assert_eq!(output.visible(height).collect::<Vec<_>>(), held);
            output.follow();
            assert_eq!(output.visible(height).last(), Some("new"));
        }
    }

    #[test]
    fn strips_escapes_and_controls_while_preserving_the_last_progress_text() {
        for (line, expected) in [
            ("old\r\x1b[36m→\x1b[0m start\tthere\x07", "→ start    there"),
            ("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x07", "link"),
            (
                "\x1bPignored\x1b\\\x1b(Bplain\u{009b}1m text\u{007f}",
                "plain text",
            ),
        ] {
            assert_eq!(clean(line), expected);
        }
    }

    #[test]
    fn scrolls_the_capped_history_and_end_follows_new_lines() {
        let mut output = Output::default();
        for index in 0..=MAX_LINES {
            output.push(&index.to_string());
        }
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["1999", "2000"]);
        output.first();
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["1", "2"]);
        output.page(true);
        output.push("2001");
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["3", "4"]);
        output.follow();
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["2000", "2001"]);
    }

    #[test]
    fn downward_scroll_at_bottom_preserves_follow_mode() {
        let mut output = Output::default();
        for index in 0..5 {
            output.push(&format!("line {index}"));
        }
        assert_eq!(
            output.visible(3).collect::<Vec<_>>(),
            ["line 2", "line 3", "line 4"]
        );
        // Scrolling down while already following keeps follow mode active.
        output.scroll(1);
        output.push("line 5");
        assert_eq!(
            output.visible(3).collect::<Vec<_>>(),
            ["line 3", "line 4", "line 5"]
        );

        // Scrolling up pauses follow mode; scrolling all the way back down resumes it.
        output.scroll(-2);
        output.push("line 6");
        assert_eq!(
            output.visible(3).collect::<Vec<_>>(),
            ["line 1", "line 2", "line 3"]
        );
        output.scroll(100);
        output.push("line 7");
        assert_eq!(
            output.visible(3).collect::<Vec<_>>(),
            ["line 5", "line 6", "line 7"]
        );
    }

    #[test]
    fn status_labels_describe_every_outcome() {
        assert_eq!(Status::Running.label(), "running");
        assert_eq!(Status::StartFailed.label(), "failed to start");
        assert_eq!(Status::Finished(Outcome::Done).label(), "done");
        assert_eq!(
            Status::Finished(Outcome::Failed(2)).label(),
            "failed (exit 2)"
        );
        assert_eq!(
            Status::Finished(Outcome::Interrupted).label(),
            "interrupted"
        );
    }

    #[test]
    fn page_up_scroll_zero_and_c1_string_terminators_work() {
        let mut output = Output::default();
        for index in 0..6 {
            output.push(&format!("line {index}"));
        }
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["line 4", "line 5"]);
        output.page(false);
        assert_eq!(output.visible(2).collect::<Vec<_>>(), ["line 2", "line 3"]);

        // With `top = Some(0)` at `last == 0`, `scroll(0)` resumes follow mode (`delta < 0` is false).
        let mut short = Output::default();
        short.push("a");
        assert_eq!(short.visible(2).collect::<Vec<_>>(), ["a"]);
        short.first();
        short.scroll(0);
        short.push("b");
        short.push("c");
        assert_eq!(short.visible(2).collect::<Vec<_>>(), ["b", "c"]);

        // C1 ST (\u{009c}) terminates an OSC string; a bare backslash without ESC does not.
        assert_eq!(clean("\x1b]0;title\u{009c}visible"), "visible");
        assert_eq!(clean("\x1b]0;a\\still-hidden\x07shown"), "shown");
    }
}
