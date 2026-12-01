use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, Paragraph, Wrap};

use crate::action::Action;
use crate::form::{Field, FieldValue, Form};
use crate::palette::Catalog;
use crate::state::{App, Palette};
use crate::theme::Theme;

pub(crate) fn draw(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: Theme) {
    if app.help {
        draw_help(frame, area, theme, &app.catalog.version);
    } else if let Some(action) = &app.pending {
        draw_confirmation(frame, theme, action, app.confirmation_scroll);
    } else if let Some(form) = &mut app.form {
        draw_form(frame, theme, &app.catalog, form);
    } else if let Some(palette) = &mut app.palette {
        draw_palette(frame, theme, &app.catalog, palette);
    }
}

fn draw_confirmation(frame: &mut Frame<'_>, theme: Theme, action: &Action, scroll: u16) {
    let area = frame.area();
    let width = (area.width - 4).min(72);
    let command = action.to_string();
    let wraps = Line::from(command.as_str()).width() > usize::from(width - 2);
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
    let scroll = if wraps { scroll } else { 0 };
    frame.render_widget(
        Paragraph::new(command)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        body,
    );
    let label = if wraps {
        "y confirm   n / Esc cancel   ↑↓ scroll"
    } else {
        "y confirm   n / Esc cancel"
    };
    frame.render_widget(Line::styled(label, Theme::DIM), keys);
}

fn draw_help(frame: &mut Frame<'_>, area: Rect, theme: Theme, version: &str) {
    let popup = centered(area, area.width.saturating_sub(2).min(66), 16);
    let body = Paragraph::new(
        [
            "↑/k, ↓/j   Move or scroll   Tab/Shift-Tab   Cycle panes",
            "←/h, →/l    Focus stacks or services",
            "Wheel   Scroll under pointer   Click   Focus or select",
            "Copy text    Shift-drag (Option-drag on some Macs)",
            "Home/g, End/G    First/last row (End follows output)",
            "PgUp/PgDn   Scroll output from any pane",
            "r Refresh    : Commands    ? Help",
            "Space   holo docker enable/disable <stack>/<service>",
            "c       holo docker config <stack>",
            "u/d     holo docker up/down <stack> (confirm)",
            "v       holo update --check",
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
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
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
    frame.render_widget(Line::from(format!("Filter: {}", palette.query)), query);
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
    frame.render_stateful_widget(
        List::new(form.fields.iter().map(field_line)).highlight_style(Theme::selection(true)),
        list,
        &mut form.selection,
    );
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

fn field_line(field: &Field) -> Line<'static> {
    let required = if field.required { "*" } else { "" };
    let shows_default = matches!(
        field.value,
        FieldValue::Text { .. } | FieldValue::Choice { .. }
    );
    let value = if shows_default && field.value.is_unset() && !field.default.is_empty() {
        Span::styled(field.default.clone(), Theme::DIM)
    } else {
        Span::raw(field.value.display())
    };
    Line::from(vec![
        Span::raw(format!("{}{required}  ", field.name())),
        value,
    ])
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn dialog_area(area: Rect) -> Rect {
    centered(area, (area.width - 2).min(100), (area.height - 2).min(28))
}
