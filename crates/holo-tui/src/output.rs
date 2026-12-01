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
        // In validation, holo indents diagnostics from `docker compose config --quiet`.
        // They can quote resolved values. Keep holo's own result and error lines.
        if self.action.as_ref().is_some_and(Action::validates) && line.starts_with("    ") {
            return;
        }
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
        self.top = Some(self.top().saturating_add_signed(delta).min(self.last_top()));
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

fn clean(line: &str) -> String {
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
    use crate::action::StackCommand;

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
    fn keeps_holo_validation_lines_and_hides_compose_diagnostics() {
        let mut output = Output::default();
        output.start(Action::Stack {
            name: "media".into(),
            command: StackCommand::Config,
        });
        output.push("→ validating configuration");
        output.push("    Compose expanded a value");
        output.push("✗ docker compose config --quiet failed");
        assert_eq!(
            output.visible(3).collect::<Vec<_>>(),
            [
                "→ validating configuration",
                "✗ docker compose config --quiet failed"
            ]
        );
    }
}
