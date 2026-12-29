use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, Paragraph, Wrap};

use crate::action::Action;
use crate::app::{App, Overlay, Palette};
use crate::form::{Field, FieldValue, Form};
use crate::menu::{Command, Item, Menu};
use crate::palette::Catalog;
use crate::screen::fit_cell;
use crate::theme::Theme;

pub(crate) fn draw(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: Theme) {
    match &mut app.overlay {
        Some(Overlay::Help) => draw_help(frame, area, theme, &app.catalog.version),
        Some(Overlay::Confirm { action, scroll, .. }) => {
            draw_confirmation(frame, theme, action, scroll);
        }
        Some(Overlay::Form { form, .. }) => draw_form(frame, theme, &app.catalog, form),
        Some(Overlay::Palette(palette)) => draw_palette(frame, theme, &app.catalog, palette),
        Some(Overlay::Menu(menu)) => draw_menu(frame, area, theme, menu),
        None => {}
    }
}

fn draw_menu(frame: &mut Frame<'_>, area: Rect, theme: Theme, menu: &mut Menu) {
    let title = format!(" {} ", menu.title);
    let labels: Vec<_> = menu.items.iter().map(menu_label).collect();
    let width = labels
        .iter()
        .map(|text| Line::from(text.as_str()).width())
        .chain([Line::from(title.as_str()).width()])
        .max()
        .unwrap_or_default()
        .saturating_add(2);
    let width = u16::try_from(width).unwrap_or(u16::MAX).min(area.width);
    let rows: Vec<_> = labels
        .iter()
        .map(|label| {
            menu_lines(
                label,
                width.saturating_sub(2),
                area.height.saturating_sub(2),
            )
        })
        .collect();
    let heights: Vec<_> = rows
        .iter()
        .map(|row| u16::try_from(row.len()).unwrap_or(u16::MAX))
        .collect();
    let height = heights
        .iter()
        .fold(2_u16, |total, next| total.saturating_add(*next))
        .min(area.height);
    let popup = Rect::new(
        menu.anchor.x.min(area.right().saturating_sub(width)),
        menu.anchor.y.min(area.bottom().saturating_sub(height)),
        width,
        height,
    );
    let block = theme.pane(true).title(title);
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    frame.render_stateful_widget(
        List::new(rows.into_iter().map(ListItem::new)).highlight_style(Theme::selection(true)),
        inner,
        &mut menu.selection,
    );
    menu.bounds = popup;
    menu.item_areas.clear();
    let mut y = inner.y;
    for (index, height) in heights
        .into_iter()
        .enumerate()
        .skip(menu.selection.offset())
    {
        if height > inner.bottom().saturating_sub(y) {
            break;
        }
        menu.item_areas
            .push((index, Rect::new(inner.x, y, inner.width, height)));
        y += height;
    }
}

fn menu_label(item: &Item) -> String {
    let mut label = item.name.to_owned();
    if let Some(key) = item.key {
        label.push_str(" (");
        label.push_str(key);
        label.push(')');
    }
    if let Command::Run(action) = &item.command {
        label.push_str("  ");
        label.push_str(&action.to_string());
    }
    label
}

fn menu_lines(label: &str, width: u16, height: u16) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut remaining = width;
    for character in Span::raw(label).styled_graphemes(Style::new()) {
        let cells = character.symbol.cell_width();
        if cells > remaining {
            rows.push(Line::from(std::mem::take(&mut row)));
            if rows.len() == usize::from(height) {
                return rows;
            }
            remaining = width;
        }
        row.push_str(character.symbol);
        remaining = remaining.saturating_sub(cells);
    }
    rows.push(Line::from(row));
    rows
}

fn draw_confirmation(frame: &mut Frame<'_>, theme: Theme, action: &Action, scroll: &mut u16) {
    let area = frame.area();
    let width = area.width.saturating_sub(4).min(72);
    let command = action.to_string();
    let wraps = Line::from(command.as_str()).width() > usize::from(width.saturating_sub(2));
    let height = if wraps { area.height.min(12) } else { 5 };
    let popup = centered(area, width, height);
    let block = theme.pane(true).title(" Run command? ");
    let [body, _, keys] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(block.inner(popup));
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let max_scroll = wrapped_line_count(&command, body.width).saturating_sub(body.height);
    let paragraph = Paragraph::new(command).wrap(Wrap { trim: false });
    *scroll = if wraps { (*scroll).min(max_scroll) } else { 0 };
    frame.render_widget(paragraph.scroll((*scroll, 0)), body);
    let label = if wraps {
        "y confirm   n / Esc cancel   ↑↓ scroll"
    } else {
        "y confirm   n / Esc cancel"
    };
    frame.render_widget(Line::styled(label, Theme::DIM), keys);
}

fn wrapped_line_count(text: &str, width: u16) -> u16 {
    let width = usize::from(width);
    if width == 0 {
        return 0;
    }
    let mut lines = 1_usize;
    let mut col = 0_usize;
    for part in text.split_inclusive(' ') {
        let len = Line::from(part).width();
        if col + len > width {
            if col > 0 {
                lines += 1;
            }
            lines += (len - 1) / width;
            col = (len - 1) % width + 1;
        } else {
            col += len;
        }
    }
    u16::try_from(lines).unwrap_or(u16::MAX)
}

fn draw_help(frame: &mut Frame<'_>, area: Rect, theme: Theme, version: &str) {
    let popup = centered(area, area.width.saturating_sub(2).min(66), 16);
    let body = Paragraph::new(
        [
            "↑/k, ↓/j   Move or scroll   Tab/Shift-Tab   Cycle panes",
            "←/h, →/l  Focus stacks or services   b Switch view",
            "Wheel   Scroll under pointer   Click   Focus or select",
            "Enter / Right-click a row   Open its action menu",
            "Copy text    Shift-drag (Option-drag on some Macs)",
            "Home/g, End/G    First/last row (End follows output)",
            "PgUp/PgDn Output / Filter r Refresh : Commands ? Help",
            "Space   holo docker enable/disable <stack>/<service>",
            "c holo docker config <stack>   v holo update --check",
            "u/d     holo docker up/down <stack> (confirm)",
            "Backups: c Create u Upload p Prune i Show v Verify x Rm",
            "y Confirm    n/Esc Cancel    Enter No change",
            "Esc/Ctrl-C   Close a dialog    q   Quit when idle",
            "On the main screen, Ctrl-C interrupts or quits when idle",
        ]
        .map(Line::from)
        .to_vec(),
    )
    .block(theme.pane(true).title(format!(" Help · holo {version} ")));
    frame.render_widget(Clear, popup);
    frame.render_widget(body, popup);
}

const fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn draw_palette(frame: &mut Frame<'_>, theme: Theme, catalog: &Catalog, palette: &mut Palette) {
    let popup = dialog_area(frame.area());
    let block = theme.pane(true).title(" Commands ");
    let [query, list, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(block.inner(popup));
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let (line, column) = input_line("Filter: ", &palette.query, "", query.width);
    frame.render_widget(line, query);
    frame.set_cursor_position((query.x + column, query.y));
    let rows = catalog.matching(&palette.query).map(|(_, entry)| {
        Line::from(vec![
            Span::raw(&entry.path),
            Span::styled(format!("  {}", one_line(&entry.about)), Theme::DIM),
        ])
    });
    if palette.selection.selected().is_none() {
        frame.render_widget(Line::styled("No matching commands", Theme::DIM), list);
    } else {
        frame.render_stateful_widget(
            List::new(rows).highlight_style(Theme::selection(true)),
            list,
            &mut palette.selection,
        );
    }
    frame.render_widget(
        Line::styled("↑↓ Select   Enter Open   Esc Close", Theme::DIM),
        keys,
    );
}

fn draw_form(frame: &mut Frame<'_>, theme: Theme, catalog: &Catalog, form: &mut Form) {
    let entry = &catalog.entries[form.entry];
    let popup = dialog_area(frame.area());
    let block = theme.pane(true).title(format!(" {} ", entry.path));
    let [about, usage, list, help, preview, edit_keys, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(block.inner(popup));
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    frame.render_widget(Line::from(one_line(&entry.about)), about);
    frame.render_widget(
        Paragraph::new(one_line(&entry.usage)).wrap(Wrap { trim: true }),
        usage,
    );
    draw_fields(frame, list, form);
    if let Some(field) = form
        .selection
        .selected()
        .and_then(|index| form.fields.get(index))
    {
        frame.render_widget(Line::styled(one_line(&field.help), Theme::DIM), help);
    }
    frame.render_widget(
        Paragraph::new(form.preview(catalog).to_string()).wrap(Wrap { trim: false }),
        preview,
    );
    frame.render_widget(
        Line::styled("↑↓/Tab Field   Space Toggle   ←→ Change", Theme::DIM),
        edit_keys,
    );
    let footer_text = form.hint.as_deref().map_or_else(
        || Line::styled("Ctrl-U Clear text   Enter Run   Esc Back", Theme::DIM),
        |hint| Line::styled(hint, theme.warning),
    );
    frame.render_widget(footer_text, footer);
}

fn draw_fields(frame: &mut Frame<'_>, area: Rect, form: &mut Form) {
    let selected = form.selection.selected();
    let mut cursor = None;
    let rows = form.fields.iter().enumerate().map(|(index, field)| {
        if selected == Some(index) && matches!(field.value, FieldValue::Text { .. }) {
            let (line, column) = input_line(
                &field_label(field),
                &field.value.display(),
                &field.default,
                area.width,
            );
            cursor = Some((index, column));
            line
        } else {
            field_line(field)
        }
    });
    frame.render_stateful_widget(
        List::new(rows).highlight_style(Theme::selection(true)),
        area,
        &mut form.selection,
    );
    if let Some((index, column)) = cursor
        && let Some(row) = index.checked_sub(form.selection.offset())
        && let Ok(row) = u16::try_from(row)
        && row < area.height
    {
        frame.set_cursor_position((area.x + column, area.y + row));
    }
}

fn field_label(field: &Field) -> String {
    let required = if field.required { "*" } else { "" };
    format!("{}{required}  ", field.name())
}

fn field_line(field: &Field) -> Line<'static> {
    let shows_default = matches!(
        field.value,
        FieldValue::Text { .. } | FieldValue::Choice { .. }
    );
    let value = if shows_default && field.value.is_unset() && !field.default.is_empty() {
        Span::styled(field.default.clone(), Theme::DIM)
    } else {
        Span::raw(field.value.display())
    };
    Line::from(vec![Span::raw(field_label(field)), value])
}

pub(crate) fn input_line(
    label: &str,
    text: &str,
    default: &str,
    width: u16,
) -> (Line<'static>, u16) {
    // Leave at least two cells for a wide character and one for the cursor.
    let label = Span::raw(fit_cell(label, width.saturating_sub(3)));
    let label_width = u16::try_from(label.width()).unwrap_or(u16::MAX);
    if text.is_empty() {
        let placeholder = Span::styled(default.to_owned(), Theme::DIM);
        return (Line::from(vec![label, placeholder]), label_width);
    }
    let space = width.saturating_sub(label_width + 1);
    let (visible, text_width) = input_suffix(text, space);
    (
        Line::from(vec![label, Span::raw(visible)]),
        label_width + text_width,
    )
}

fn input_suffix(text: &str, width: u16) -> (String, u16) {
    let span = Span::raw(text);
    let characters: Vec<_> = span.styled_graphemes(Style::new()).collect();
    let mut remaining = width;
    let mut start = characters.len();
    for character in characters.iter().rev() {
        let Some(left) = remaining.checked_sub(character.symbol.cell_width()) else {
            break;
        };
        remaining = left;
        start -= 1;
    }
    let visible = characters[start..]
        .iter()
        .map(|character| character.symbol)
        .collect();
    (visible, width.saturating_sub(remaining))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn dialog_area(area: Rect) -> Rect {
    centered(
        area,
        area.width.saturating_sub(2).min(100),
        area.height.saturating_sub(2).min(28),
    )
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Position;
    use ratatui::widgets::ListState;

    use super::*;

    #[test]
    fn wrapped_line_count_handles_exact_fits_word_breaks_and_long_tokens() {
        let cases = [
            ("a b", 0, 0),
            ("ab cd", 5, 1),
            ("a b", 2, 2),
            ("abcd", 4, 1),
            ("abc", 2, 2),
            ("abcdef", 3, 2),
            ("abcdefg", 3, 3),
            ("abcdefg x", 3, 3),
            ("abcdefg xy", 3, 4),
        ];
        for (text, width, expected) in cases {
            assert_eq!(
                wrapped_line_count(text, width),
                expected,
                "{text:?} @ {width}"
            );
        }
    }

    #[test]
    fn menu_lines_and_draw_menu_respect_exact_and_overflow_heights() {
        assert_eq!(menu_lines("abcd", 4, 3).len(), 1);
        assert_eq!(menu_lines("a世", 2, 3).len(), 2);

        let mut exact_menu = Menu {
            title: "m".into(),
            anchor: Position::new(0, 0),
            bounds: Rect::default(),
            selection: ListState::default().with_selected(Some(0)),
            items: vec![
                Item {
                    name: "one",
                    key: None,
                    command: Command::OpenPalette,
                },
                Item {
                    name: "two",
                    key: None,
                    command: Command::OpenPalette,
                },
            ],
            item_areas: Vec::new(),
        };
        let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
        terminal
            .draw(|frame| draw_menu(frame, frame.area(), Theme::plain(), &mut exact_menu))
            .unwrap();
        assert_eq!(exact_menu.item_areas.len(), 2);

        // Two-line wrapped second item does not fit in the single remaining row (2 > 1).
        let mut clipped_menu = Menu {
            title: "m".into(),
            anchor: Position::new(0, 0),
            bounds: Rect::default(),
            selection: ListState::default().with_selected(Some(0)),
            items: vec![
                Item {
                    name: "a",
                    key: None,
                    command: Command::OpenPalette,
                },
                Item {
                    name: "abcdefghij",
                    key: None,
                    command: Command::OpenPalette,
                },
            ],
            item_areas: Vec::new(),
        };
        let mut narrow = Terminal::new(TestBackend::new(8, 4)).unwrap();
        narrow
            .draw(|frame| draw_menu(frame, frame.area(), Theme::plain(), &mut clipped_menu))
            .unwrap();
        assert_eq!(clipped_menu.item_areas.len(), 1);
    }

    #[test]
    fn confirmation_exact_width_does_not_wrap() {
        // Area width 76 -> popup width 72 -> inner width 70; "holo " + 65 'a's = 70 chars.
        let action = Action::plugin(vec!["a".repeat(65)]);
        assert_eq!(action.to_string().len(), 70);
        let mut scroll = 3;
        let mut terminal = Terminal::new(TestBackend::new(76, 12)).unwrap();
        terminal
            .draw(|frame| draw_confirmation(frame, Theme::plain(), &action, &mut scroll))
            .unwrap();
        assert_eq!(scroll, 0);
        let buf = terminal.backend().buffer();
        let text: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("scroll"), "{text}");
    }

    #[test]
    fn field_line_shows_dim_default_only_for_unset_text_and_choice() {
        let mut toggle_with_default = Field::text("flag", "", false, false);
        toggle_with_default.value = FieldValue::Toggle(false);
        toggle_with_default.default = "off".into();
        let toggle_line = field_line(&toggle_with_default);
        assert_eq!(toggle_line.spans[1].content, "[ ]");

        let mut set_text = Field::text("name", "", false, false);
        set_text.value = FieldValue::Text {
            input: "custom".into(),
            multiple: false,
        };
        set_text.default = "fallback".into();
        let set_line = field_line(&set_text);
        assert_eq!(set_line.spans[1].content, "custom");
        assert_eq!(set_line.spans[1].style, Style::new());

        let empty_default = Field::text("plain", "", false, false);
        let empty_line = field_line(&empty_default);
        assert_eq!(empty_line.spans[1].style, Style::new());

        let mut with_default = Field::text("opt", "", false, false);
        with_default.default = "def".into();
        let def_line = field_line(&with_default);
        assert_eq!(def_line.spans[1].content, "def");
        assert_eq!(def_line.spans[1].style, Theme::DIM);
    }

    #[test]
    fn draw_fields_skips_cursor_when_height_is_zero() {
        let mut form = Form {
            entry: 0,
            selection: ListState::default().with_selected(Some(0)),
            fields: vec![Field::text("first", "", false, false)],
            hint: None,
        };
        let mut term = Terminal::new(TestBackend::new(20, 4)).unwrap();
        term.draw(|frame| {
            // Set a sentinel cursor first; height == 0 gives row == area.height (0 == 0).
            frame.set_cursor_position((1, 3));
            draw_fields(frame, Rect::new(0, 0, 20, 0), &mut form);
        })
        .unwrap();
        assert_eq!(term.backend().cursor_position(), Position::new(1, 3));
    }
}
