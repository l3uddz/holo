use holo_log::Mark;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType};

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub(crate) accent: Style,
    pub(crate) good: Style,
    pub(crate) warning: Style,
    pub(crate) error: Style,
}

impl Theme {
    pub(crate) const DIM: Style = Style::new().add_modifier(Modifier::DIM);
    pub(crate) const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

    pub(crate) fn terminal() -> Self {
        if holo_log::colour(true, std::env::var_os("NO_COLOR")) {
            Self::color()
        } else {
            Self::plain()
        }
    }

    pub(crate) const fn color() -> Self {
        Self {
            accent: Style::new().fg(Color::Cyan),
            good: Style::new().fg(Color::Green),
            warning: Style::new().fg(Color::Yellow),
            error: Style::new().fg(Color::Red),
        }
    }

    pub(crate) const fn plain() -> Self {
        Self {
            accent: Style::new(),
            good: Style::new(),
            warning: Style::new(),
            error: Style::new(),
        }
    }

    pub(crate) fn pane(self, focused: bool) -> Block<'static> {
        let (border, title) = if focused {
            (self.accent, Self::BOLD)
        } else {
            (Self::DIM, Self::DIM)
        };
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(border)
            .title_style(title)
    }

    pub(crate) fn log(self, line: &str) -> Style {
        match Mark::from_line(line) {
            Some(Mark::Step) => self.accent,
            Some(Mark::Done) => self.good,
            Some(Mark::Note) => Self::DIM,
            Some(Mark::Warning) => self.warning,
            Some(Mark::Error) => self.error,
            Some(Mark::Detail) | None => Style::new(),
        }
    }

    pub(crate) const fn selection(focused: bool) -> Style {
        if focused {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Self::BOLD
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_maps_each_holo_log_mark_to_its_theme_style() {
        let theme = Theme::color();
        assert_eq!(theme.log("→ starting"), theme.accent);
        assert_eq!(theme.log("✓ finished"), theme.good);
        assert_eq!(theme.log("· skipped"), Theme::DIM);
        assert_eq!(theme.log("! warning"), theme.warning);
        assert_eq!(theme.log("✗ failed"), theme.error);
        assert_eq!(theme.log("  detail"), Style::new());
        assert_eq!(theme.log("plain line"), Style::new());
    }
}
