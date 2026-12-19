use holo_backup::overview::{ScheduleStatus, size};
use holo_docker::overview::{
    ContainerState, EMPTY_HINT, Overview, ServiceRow, StackIssue, StackOverview, Template,
};
use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, List, ListItem, Paragraph, Row, Table, TableState, Wrap};

use crate::backups::{Backups, RunRow};
use crate::dialogs;
use crate::output::{Output, clean};
use crate::refresh::BackupFacts;
use crate::state::{App, Pane, PaneArea, PaneAreas};
use crate::theme::Theme;

pub(crate) fn draw(frame: &mut Frame<'_>, app: &mut App, theme: Theme) {
    let area = frame.area();
    app.pane_areas = PaneAreas::default();
    app.too_small = area.width < 60 || area.height < 16;
    if app.too_small {
        frame.render_widget(Paragraph::new("Terminal too small (need 60x16)"), area);
        return;
    }
    // Keep both panes at least eight lines high when the terminal has room.
    let output_height = (area.height / 3).max(8).min(area.height - 10);
    let [header, body, output, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(output_height),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(frame, header, app, theme);
    if app.show_backups {
        app.pane_areas.backups = draw_backups(frame, body, app, theme);
    } else {
        draw_body(frame, body, app, theme);
    }
    app.pane_areas.output = draw_output(
        frame,
        output,
        &mut app.output,
        theme,
        app.focus == Pane::Output,
    );
    draw_footer(frame, footer, app);
    dialogs::draw(frame, area, app, theme);
}

fn draw_output(
    frame: &mut Frame<'_>,
    area: Rect,
    output: &mut Output,
    theme: Theme,
    focused: bool,
) -> PaneArea {
    let mut block = theme.pane(focused);
    block = block.title(output.action.as_ref().map_or_else(
        || " Output ".into(),
        |action| format!(" Output · {action} "),
    ));
    if let Some(status) = &output.status {
        block = block.title(Line::from(format!(" {} ", status.label())).right_aligned());
    }
    let inner = block.inner(area);
    let lines: Vec<_> = output
        .visible(inner.height)
        .map(|text| Line::styled(text, theme.log(text)))
        .collect();
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
    PaneArea {
        bounds: area,
        content: inner,
        ..PaneArea::default()
    }
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if let Some(filter) = app.filter.as_ref().filter(|filter| filter.editing) {
        let (line, column) = dialogs::input_line(
            "/",
            &filter.query,
            "type to filter · Enter apply · Esc clear",
            area.width,
        );
        frame.render_widget(line, area);
        if app.overlay.is_none() {
            frame.set_cursor_position((area.x + column, area.y));
        }
        return;
    }
    let keys = footer_keys(app, area.width);
    let text = app
        .hint
        .as_ref()
        .map_or_else(|| keys.into(), |hint| format!(" {hint}"));
    frame.render_widget(Line::styled(text, Theme::DIM), area);
}

fn footer_keys(app: &App, width: u16) -> &'static str {
    let (wide, narrow) = if app.filter.is_some() {
        (
            " / edit filter  Esc clear filter  Enter menu  : commands  ? help  q quit",
            " / filter  Esc clear  Enter menu  ? help  q quit",
        )
    } else if app.show_backups {
        (
            " ↑↓ move  tab pane  b stacks  / filter  c create  u upload  i details  v verify  d download  x rm  : commands  ? help  q quit",
            " ↑↓ move  tab pane  b stacks  : commands  ? help  q quit",
        )
    } else {
        (
            " ↑↓ move  tab pane  b backups  / filter  space toggle  c validate  u up  d down  v updates  : commands  ? help  q quit",
            " ↑↓ move  tab pane  b backups  : commands  ? help  q quit",
        )
    };
    if usize::from(width) >= Line::from(wide).width() {
        wide
    } else {
        narrow
    }
}

fn filter_title(base: &str, filter: Option<&str>) -> String {
    match filter {
        Some(query) => format!(" {base} [/{query}] "),
        None => format!(" {base} "),
    }
}

fn draw_backups(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: Theme) -> PaneArea {
    let focused = app.focus == Pane::Backups;
    let filter = app.active_filter(Pane::Backups).map(|f| f.query.clone());
    let block = theme
        .pane(focused)
        .title(filter_title("Backups", filter.as_deref()));
    let [summary, table] =
        Layout::vertical([Constraint::Length(3), Constraint::Fill(1)]).areas(block.inner(area));
    frame.render_widget(block, area);
    let backups = &mut app.backups;
    let facts = backups.facts.as_ref();
    let lines: Vec<_> = [
        ("Local", local_summary(facts)),
        ("Remote", remote_summary(backups)),
        ("Schedule", schedule_summary(facts)),
    ]
    .into_iter()
    .map(|(label, status)| summary_line(label, status, summary.width, theme))
    .collect();
    frame.render_widget(Paragraph::new(lines), summary);
    let (content, row_count) = draw_backup_table(frame, table, backups, filter.as_deref(), focused);
    PaneArea {
        bounds: area,
        content,
        offset: backups.selection.offset(),
        row_count,
    }
}

fn summary_line(
    label: &str,
    summary: Result<String, String>,
    width: u16,
    theme: Theme,
) -> Line<'static> {
    let (text, style) = match summary {
        Ok(text) => (text, Style::new()),
        Err(error) => (error, theme.error),
    };
    Line::styled(fit_cell(&format!("{label}  {text}"), width), style)
}

fn local_summary(facts: Option<&BackupFacts>) -> Result<String, String> {
    let Some(facts) = facts else {
        return Ok("loading…".into());
    };
    let runs = facts.local.as_ref().map_err(|err| one_line(err))?;
    let total = runs
        .iter()
        .map(|run| run.bytes)
        .fold(0, u64::saturating_add);
    let folder = facts
        .folder
        .as_ref()
        .map_or_else(String::new, |folder| one_line(&folder.to_string_lossy()));
    Ok(format!(
        "{} · {} · {folder}",
        run_count(runs.len()),
        size(total)
    ))
}

fn remote_summary(backups: &Backups) -> Result<String, String> {
    if backups.listing() {
        return Ok("listing…".into());
    }
    let Some(report) = &backups.last_remote else {
        return Ok("loading…".into());
    };
    let Some(list) = report
        .list
        .as_ref()
        .map_err(|err| format!("cannot list · {}", one_line(err)))?
    else {
        return Ok("not set".into());
    };
    let minutes = report.at.elapsed().as_secs() / 60;
    let when = if minutes == 0 {
        "just now".into()
    } else {
        format!("{minutes} min ago")
    };
    let total = list
        .runs
        .iter()
        .map(|run| run.bytes)
        .fold(0, u64::saturating_add);
    Ok(format!(
        "{} · {} · listed {when} · {}",
        run_count(list.runs.len()),
        size(total),
        one_line(&list.location)
    ))
}

fn schedule_summary(facts: Option<&BackupFacts>) -> Result<String, String> {
    let Some(facts) = facts else {
        return Ok("loading…".into());
    };
    let status = facts.schedule.as_ref().map_err(|err| one_line(err))?;
    Ok(match status {
        ScheduleStatus::Off => "off".into(),
        ScheduleStatus::On {
            text,
            next_run,
            last_start,
            last_result,
        } => {
            format!(
                "{text} · next {} · last {} {last_result}",
                one_line(next_run),
                one_line(last_start)
            )
        }
    })
}

fn run_count(count: usize) -> String {
    let noun = if count == 1 { "run" } else { "runs" };
    format!("{count} {noun}")
}

fn draw_backup_table(
    frame: &mut Frame<'_>,
    area: Rect,
    backups: &mut Backups,
    filter: Option<&str>,
    focused: bool,
) -> (Rect, usize) {
    let area = Rect {
        width: area.width.saturating_sub(1),
        ..area
    };
    let visible = backups.visible_rows(filter);
    let row_count = visible.len();
    // Leave room for a full timestamp with .partial, and one cell between columns.
    let widths = [
        24,
        10,
        4,
        area.width.saturating_sub(24 + 10 + 4 + 6 + 4).min(14),
        6,
    ];
    let rows: Vec<_> = visible
        .into_iter()
        .map(|row| backup_row(row, widths))
        .collect();
    let header = Row::new(["RUN", "STATE", "APPS", "SIZE", "WHERE"]).style(Theme::DIM);
    let [_, content] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
    let table = Table::new(rows, widths.map(Constraint::Length))
        .header(header)
        .row_highlight_style(Theme::selection(focused));
    frame.render_stateful_widget(table, area, &mut backups.selection);
    if row_count == 0 && filter.is_some_and(|query| !query.is_empty()) {
        frame.render_widget(Line::styled("No matching runs", Theme::DIM), content);
    }
    (content, row_count)
}

fn backup_row(row: &RunRow, widths: [u16; 5]) -> Row<'static> {
    let apps = row
        .apps
        .map_or_else(|| "–".into(), |count| count.to_string());
    Row::new([
        fit_cell(&row.name, widths[0]),
        fit_cell(&row.state, widths[1]),
        fit_cell(&apps, widths[2]),
        fit_cell(&size(row.bytes), widths[3]),
        row.place.label().into(),
    ])
}

/// `text` on one row: line breaks become spaces, and control characters go.
fn one_line(text: &str) -> String {
    clean(&text.replace(['\r', '\n'], " "))
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    let mut title = Line::from(Span::styled(
        format!(" holo {}", app.catalog.version),
        Theme::BOLD,
    ));
    if let Some(error) = &app.config_error {
        title
            .spans
            .push(Span::styled(format!("   {}", one_line(error)), theme.error));
        frame.render_widget(title, area);
        return;
    }
    if let Some(view) = &app.view {
        if !view.docker_available {
            title
                .spans
                .push(Span::styled("   docker unavailable", theme.warning));
        }
        let counts = counts(view);
        let counts_width = u16::try_from(counts.width()).unwrap_or(u16::MAX);
        let [left, right] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(counts_width)]).areas(area);
        frame.render_widget(counts, right);
        frame.render_widget(title, left);
    } else {
        frame.render_widget(title, area);
    }
}

fn counts(view: &Overview) -> Line<'static> {
    let rows = view.stacks.iter().flat_map(|stack| &stack.rows);
    let services = rows.clone().count();
    let running: usize = rows
        .filter_map(|row| row.containers.as_ref())
        .map(|containers| containers.running)
        .sum();
    Line::styled(
        format!(
            "{} stacks · {services} services · {running} running ",
            view.stacks.len()
        ),
        Theme::DIM,
    )
    .right_aligned()
}

fn draw_body(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: Theme) {
    let Some(view) = &app.view else {
        frame.render_widget(Paragraph::new("loading…"), area);
        return;
    };
    if view.stacks.is_empty() {
        frame.render_widget(Paragraph::new(EMPTY_HINT).wrap(Wrap { trim: true }), area);
        return;
    }
    let width = stacks_width(view);
    let docker = view.docker_available;
    let [stacks, services] =
        Layout::horizontal([Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let focused = app.focus == Pane::Stacks;
    let stacks_filter = app.active_filter(Pane::Stacks).map(|f| f.query.clone());
    let services_filter = app.active_filter(Pane::Services).map(|f| f.query.clone());
    let block = theme
        .pane(focused)
        .title(filter_title("Stacks", stacks_filter.as_deref()));
    let content = block.inner(stacks);
    let (list, stack_count) = {
        let visible = app.visible_stacks();
        (
            stack_list(content.width, &visible, docker, focused),
            visible.len(),
        )
    };
    if stack_count == 0 && stacks_filter.as_deref().is_some_and(|q| !q.is_empty()) {
        frame.render_widget(block, stacks);
        frame.render_widget(Line::styled("No matching stacks", Theme::DIM), content);
    } else {
        frame.render_stateful_widget(list.block(block), stacks, &mut app.stacks);
    }
    app.pane_areas.stacks = PaneArea {
        bounds: stacks,
        content,
        offset: app.stacks.offset(),
        row_count: stack_count,
    };
    let service_style = ServiceStyle {
        focused: app.focus == Pane::Services,
        docker,
        theme,
    };
    let rendered_services = render_services_data(
        frame.area().width,
        services,
        app,
        services_filter.as_deref(),
        service_style,
    );
    if let Some(rendered) = rendered_services {
        app.pane_areas.services =
            draw_services_pane(frame, services, rendered, &mut app.services, service_style);
    }
}

fn stacks_width(view: &Overview) -> u16 {
    let longest = view
        .stacks
        .iter()
        .map(|stack| stack.name.len())
        .max()
        .unwrap_or_default();
    u16::try_from((longest + 11).clamp(18, 28)).unwrap_or(28)
}

fn stack_list(width: u16, stacks: &[&StackOverview], docker: bool, focused: bool) -> List<'static> {
    let width = usize::from(width);
    let rows = stacks.iter().map(|stack| {
        let (status, style) = stack_status(stack, docker);
        let name_width = width.saturating_sub(status.chars().count() + 1);
        let name: String = stack.name.chars().take(name_width).collect();
        ListItem::new(format!("{name:<name_width$} {status}")).style(style)
    });
    List::new(rows).highlight_style(Theme::selection(focused))
}

fn stack_status(stack: &StackOverview, docker: bool) -> (String, Style) {
    if let Some(issue) = &stack.issue {
        let label = match issue {
            StackIssue::Missing(_) => "missing",
            StackIssue::Unreadable(_) => "unreadable",
        };
        return (label.into(), Theme::DIM);
    }
    if !stack.enabled {
        return ("disabled".into(), Theme::DIM);
    }
    if !docker {
        return ("?".into(), Theme::DIM);
    }
    let (running, total) = stack
        .rows
        .iter()
        .filter_map(|row| row.containers.as_ref())
        .fold((0, 0), |(running, total), next| {
            (running + next.running, total + next.total)
        });
    if total == 0 {
        ("–".into(), Theme::DIM)
    } else {
        (format!("{running}/{total}"), Style::new())
    }
}

#[derive(Clone, Copy)]
struct ServiceStyle {
    focused: bool,
    docker: bool,
    theme: Theme,
}

struct ServicesData {
    title: String,
    notice: Option<String>,
    headers: Vec<&'static str>,
    widths: Vec<Constraint>,
    rows: Vec<Row<'static>>,
    empty_filter: bool,
}

fn render_services_data(
    screen_width: u16,
    area: Rect,
    app: &App,
    filter: Option<&str>,
    style: ServiceStyle,
) -> Option<ServicesData> {
    let stack = app.selected_stack()?;
    let visible = app.visible_services();
    let title = filter_title(
        &format!("{} · {}", stack.name, stack.path.display()),
        filter,
    );
    let notice = match &stack.issue {
        Some(StackIssue::Missing(error) | StackIssue::Unreadable(error)) => Some(one_line(error)),
        None => None,
    };
    let inner = style.theme.pane(style.focused).inner(area);
    let table_width = inner.width.saturating_sub(1);
    let columns = Columns::new(screen_width, table_width, &visible, &style);
    let rows: Vec<_> = visible.iter().map(|row| columns.row(row, &style)).collect();
    let empty_filter = rows.is_empty() && filter.is_some_and(|query| !query.is_empty());
    Some(ServicesData {
        title,
        notice,
        headers: columns.headers(),
        widths: columns.widths(),
        rows,
        empty_filter,
    })
}

fn draw_services_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    data: ServicesData,
    state: &mut TableState,
    style: ServiceStyle,
) -> PaneArea {
    let block = style.theme.pane(style.focused).title(data.title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let table_bounds = if let Some(notice_text) = data.notice {
        let [notice, table] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
        frame.render_widget(Line::styled(notice_text, Theme::DIM), notice);
        table
    } else {
        inner
    };
    // Keep one blank cell before the border even when Fill columns use all available space.
    let table_area = Rect {
        width: table_bounds.width.saturating_sub(1),
        ..table_bounds
    };
    let row_count = data.rows.len();
    let [_, content] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(table_bounds);
    frame.render_stateful_widget(
        Table::new(data.rows, data.widths)
            .header(Row::new(data.headers).style(Theme::DIM))
            .row_highlight_style(Theme::selection(style.focused)),
        table_area,
        state,
    );
    if data.empty_filter {
        frame.render_widget(Line::styled("No matching services", Theme::DIM), content);
    }
    PaneArea {
        bounds: area,
        content,
        offset: state.offset(),
        row_count,
    }
}

const SERVICE_HEADER: &str = "SERVICE";
const ENABLED_HEADER: &str = "ENABLED";
const CONTAINER_HEADER: &str = "CONTAINER";
const ROUTE_HEADER: &str = "ROUTE";
const TEMPLATE_HEADER: &str = "TEMPLATE";
const ENABLED_WIDTH: u16 = 14;
const CONTAINER_WIDTH: u16 = 17;
const TEMPLATE_WIDTH: u16 = 19;

struct Columns {
    enabled: u16,
    container: u16,
    route: Option<u16>,
    template: Option<u16>,
    /// The width of the SERVICE column.
    name: u16,
}

impl Columns {
    /// Size the visible columns for the screen and the space inside the pane.
    fn new(width: u16, table_width: u16, rows: &[&ServiceRow], style: &ServiceStyle) -> Self {
        let name_needed = rows
            .iter()
            .map(|row| text_width(&row.name))
            .max()
            .unwrap_or_default()
            .max(SERVICE_HEADER.len());

        let mut columns = Self {
            enabled: ENABLED_WIDTH,
            container: CONTAINER_WIDTH,
            route: None,
            template: (width >= 100).then_some(TEMPLATE_WIDTH),
            name: 0,
        };
        if width < 80 {
            let free = usize::from(table_width.saturating_sub(2));
            let name = name_needed.min((free / 4).max(free.saturating_sub(28)));
            columns.name = u16::try_from(name.max(SERVICE_HEADER.len())).unwrap_or(u16::MAX);
            return columns;
        }

        let route_needed = rows
            .iter()
            .filter_map(|row| route_text(row))
            .map(|text| text_width(&text))
            .max()
            .unwrap_or_default()
            .max(ROUTE_HEADER.len());
        let shortfall =
            (name_needed + route_needed).saturating_sub(columns.shared_width(table_width));
        columns.reclaim_padding(shortfall, rows, style);
        let free = columns.shared_width(table_width);
        let name = service_width(free, name_needed, route_needed);
        columns.route = Some(u16::try_from(free.saturating_sub(name)).unwrap_or(u16::MAX));
        columns.name = u16::try_from(name).unwrap_or(u16::MAX);
        columns
    }

    fn shared_width(&self, table_width: u16) -> usize {
        // Allow one space between each pair of columns.
        let fixed = self.enabled + self.container + 3 + self.template.map_or(0, |width| width + 1);
        usize::from(table_width.saturating_sub(fixed))
    }

    fn reclaim_padding(
        &mut self,
        mut shortfall: usize,
        rows: &[&ServiceRow],
        style: &ServiceStyle,
    ) {
        if let Some(template) = &mut self.template {
            take_padding(
                template,
                &mut shortfall,
                TEMPLATE_HEADER,
                rows.iter()
                    .filter_map(|row| row_template_text(row))
                    .map(|text| text_width(&text)),
            );
        }
        take_padding(
            &mut self.container,
            &mut shortfall,
            CONTAINER_HEADER,
            rows.iter().map(|row| container(row, style).width()),
        );
        take_padding(
            &mut self.enabled,
            &mut shortfall,
            ENABLED_HEADER,
            rows.iter().map(|row| enabled(row).width()),
        );
    }

    fn headers(&self) -> Vec<&'static str> {
        let mut headers = vec![SERVICE_HEADER, ENABLED_HEADER, CONTAINER_HEADER];
        headers.extend(self.route.map(|_| ROUTE_HEADER));
        headers.extend(self.template.map(|_| TEMPLATE_HEADER));
        headers
    }

    fn widths(&self) -> Vec<Constraint> {
        let mut widths = if let Some(route) = self.route {
            vec![
                Constraint::Length(self.name),
                Constraint::Length(self.enabled),
                Constraint::Length(self.container),
                Constraint::Length(route),
            ]
        } else {
            vec![
                Constraint::Length(self.name),
                Constraint::Fill(1),
                Constraint::Fill(1),
            ]
        };
        widths.extend(self.template.map(Constraint::Length));
        widths
    }

    fn row(&self, row: &ServiceRow, style: &ServiceStyle) -> Row<'static> {
        let mut cells = vec![
            Cell::from(fit_cell(&row.name, self.name)),
            Cell::from(enabled(row)),
            Cell::from(container(row, style)),
        ];
        if let Some(width) = self.route {
            let route = route_text(row).unwrap_or_default();
            cells.push(Cell::from(fit_cell(&route, width)));
        }
        if self.template.is_some() {
            cells.push(Cell::from(row_template_text(row).unwrap_or_default()));
        }
        Row::new(cells).style(if row.directory.is_none() {
            Theme::DIM
        } else {
            Style::new()
        })
    }
}

fn service_width(free: usize, name_needed: usize, route_needed: usize) -> usize {
    // Round up so SERVICE can show one more character of a common prefix.
    let proportional = free
        .saturating_mul(name_needed)
        .div_ceil(name_needed + route_needed);
    proportional
        .max(free * 2 / 5)
        .max(free.saturating_sub(route_needed))
        .max(SERVICE_HEADER.len())
        .min(free.saturating_sub(ROUTE_HEADER.len()))
        .min(name_needed)
}

fn take_padding(
    width: &mut u16,
    remaining: &mut usize,
    header: &str,
    entry_widths: impl Iterator<Item = usize>,
) {
    if *remaining == 0 {
        return;
    }
    let needed = entry_widths.max().unwrap_or_default().max(header.len());
    let padding = width.saturating_sub(u16::try_from(needed).unwrap_or(u16::MAX));
    let taken = padding.min(u16::try_from(*remaining).unwrap_or(u16::MAX));
    *width -= taken;
    *remaining -= usize::from(taken);
}

fn row_template_text(row: &ServiceRow) -> Option<String> {
    Some(template_text(row.directory.as_ref()?.template.as_ref()?))
}

fn route_text(row: &ServiceRow) -> Option<String> {
    let route = row.containers.as_ref()?.route.as_ref()?;
    Some(format!("{} {}", route.kind, route.hostname))
}

fn text_width(text: &str) -> usize {
    Span::raw(text)
        .styled_graphemes(Style::new())
        .map(|character| usize::from(character.symbol.cell_width()))
        .sum()
}

pub(crate) fn fit_cell(text: &str, width: u16) -> String {
    if text_width(text) <= usize::from(width) {
        return text.to_owned();
    }
    let Some(mut remaining) = width.checked_sub(1) else {
        return String::new();
    };
    let span = Span::raw(text);
    let mut shortened = String::new();
    for character in span.styled_graphemes(Style::new()) {
        let Some(left) = remaining.checked_sub(character.symbol.cell_width()) else {
            break;
        };
        shortened.push_str(character.symbol);
        remaining = left;
    }
    shortened.push('…');
    shortened
}

fn enabled(row: &ServiceRow) -> Line<'static> {
    let Some(dir) = &row.directory else {
        return Line::default();
    };
    let mut line = if dir.enabled {
        Line::from("enabled")
    } else {
        Line::styled("disabled", Theme::DIM)
    };
    if dir.local {
        line.spans.push(Span::styled(" local", Theme::DIM));
    }
    line
}

fn container(row: &ServiceRow, style: &ServiceStyle) -> Line<'static> {
    if !style.docker {
        return Line::styled("unknown", Theme::DIM);
    }
    let Some(containers) = &row.containers else {
        return Line::styled("– none", Theme::DIM);
    };
    let disabled = row.directory.as_ref().is_some_and(|dir| !dir.enabled);
    let (state, state_style) = state_label(containers.state, disabled, style.theme);
    let text = if containers.total > 1 {
        format!("{state} ×{}", containers.total)
    } else {
        state.to_owned()
    };
    Line::styled(text, state_style)
}

fn state_label(state: ContainerState, disabled: bool, theme: Theme) -> (&'static str, Style) {
    let stopped = if disabled { Theme::DIM } else { theme.warning };
    match state {
        ContainerState::Healthy => ("● healthy", theme.good),
        ContainerState::Running => ("● running", theme.good),
        ContainerState::Starting => ("● starting", theme.warning),
        ContainerState::Unhealthy => ("● unhealthy", theme.error),
        ContainerState::Restarting => ("↻ restarting", theme.warning),
        ContainerState::Exited => ("○ exited", stopped),
        ContainerState::Created => ("○ created", stopped),
        ContainerState::Paused => ("‖ paused", stopped),
        ContainerState::Unknown => ("unknown", Theme::DIM),
    }
}

fn template_text(template: &Template) -> String {
    let current = format!("{} v{}", template.name, template.version);
    if template.edited {
        format!("{current} edited")
    } else if let Some(update) = &template.update {
        format!("{current} → v{update}")
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_backup::overview::{LocalRun, LocalRunState, RemoteList, RemoteRun};
    use holo_docker::overview::{Containers, Directory, Route};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    use crate::state::{self, Effect};
    use ratatui::style::{Color, Modifier};

    #[test]
    fn a_multi_line_config_error_stays_on_the_header_row() {
        let mut app = example();
        app.config_error = Some("TOML parse error at line 1\n  |\n1 | hostname = x".into());
        let buffer = render(&mut app, 120, 20, Theme::color());
        let text = screen_text(&buffer);
        let header = text.lines().next().unwrap();
        assert!(
            header.contains("TOML parse error at line 1   | 1 | hostname = x"),
            "{header}"
        );
        assert!(
            buffer
                .content
                .iter()
                .all(|cell| !cell.symbol().contains('\n'))
        );
    }

    #[test]
    fn draws_columns_at_the_width_thresholds() {
        let mut app = example();
        let wide = render(&mut app, 100, 30, Theme::color());
        let text = screen_text(&wide);
        assert!(text.contains("TEMPLATE"));
        assert!(text.contains("caddy v5 → v6"));
        assert!(text.contains("● healthy"));
        let medium = render(&mut app, 80, 24, Theme::color());
        assert!(screen_text(&medium).contains("ROUTE"));
        assert!(!screen_text(&medium).contains("TEMPLATE"));
        assert!(!screen_text(&render(&mut app, 79, 24, Theme::color())).contains("ROUTE"));
    }

    fn backup_facts(runs: Vec<LocalRun>) -> BackupFacts {
        BackupFacts {
            folder: Some("/srv/backups".into()),
            local: Ok(runs),
            schedule: Ok(ScheduleStatus::Off),
        }
    }

    fn toggle_backups(app: &mut App) {
        let event = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(state::key(app, event), Effect::BackupsToggled);
    }

    const NEWEST_RUN: &str = "20261202T030000Z";
    const SHARED_RUN: &str = "20261201T030000Z";
    const OLDEST_RUN: &str = "20261120T030000Z";

    fn local_run(name: &str, state: LocalRunState) -> LocalRun {
        LocalRun {
            name: name.into(),
            state,
            apps: 2,
            bytes: 1536,
            modes: "snapshot".into(),
        }
    }

    fn remote_run(name: &str, uploaded: bool) -> RemoteRun {
        RemoteRun {
            name: name.into(),
            uploaded,
            bytes: 2048,
        }
    }

    #[test]
    fn backups_shows_pending_unset_failed_and_finished_remote_summaries() {
        type List = fn() -> anyhow::Result<Option<RemoteList>>;
        let cases: [(List, &str); 3] = [
            (|| Ok(None), "Remote  not set"),
            (
                || anyhow::bail!("permission denied"),
                "Remote  cannot list · permission denied",
            ),
            (
                || {
                    Ok(Some(RemoteList {
                        location: "example:backups/host".into(),
                        runs: vec![remote_run(OLDEST_RUN, true)],
                    }))
                },
                "Remote  1 run · 2.0 KiB · listed just now · example:backups/host",
            ),
        ];
        for (list, expected) in cases {
            let mut app = App {
                backups: Backups::new(list),
                ..example()
            };
            app.backups.refresh(
                backup_facts(vec![local_run(NEWEST_RUN, LocalRunState::Complete)]),
                None,
            );
            toggle_backups(&mut app);
            let pending = screen_text(&render(&mut app, 100, 24, Theme::plain()));
            assert!(pending.contains("Remote  listing…"), "{pending}");
            app.backups.wait_for_remote();
            let screen = screen_text(&render(&mut app, 100, 24, Theme::plain()));
            for text in [
                "Local  1 run · 1.5 KiB · /srv/backups",
                expected,
                "Schedule  off",
                NEWEST_RUN,
                " Output ",
            ] {
                assert!(screen.contains(text), "{text}\n{screen}");
            }
        }
    }

    #[test]
    fn backups_table_merges_runs_newest_first_and_uses_local_facts() {
        let mut app = App {
            backups: Backups::new(|| {
                Ok(Some(RemoteList {
                    location: "example:backups/host".into(),
                    runs: vec![
                        remote_run(NEWEST_RUN, false),
                        remote_run(SHARED_RUN, true),
                        remote_run(OLDEST_RUN, true),
                    ],
                }))
            }),
            ..example()
        };
        let mut facts = backup_facts(vec![
            local_run(NEWEST_RUN, LocalRunState::Complete),
            local_run(SHARED_RUN, LocalRunState::Failed(1)),
        ]);
        facts.schedule = Ok(ScheduleStatus::On {
            text: "weekly sun 03:00".into(),
            next_run: "Sun 2026-12-06 03:00:00 UTC".into(),
            last_start: "Sun 2026-11-29 03:00:00 UTC".into(),
            last_result: "success",
        });
        app.backups.refresh(facts, None);
        toggle_backups(&mut app);
        app.backups.wait_for_remote();

        let wide = screen_text(&render(&mut app, 110, 24, Theme::plain()));
        assert!(wide.contains("Schedule  weekly sun 03:00 · next Sun 2026-12-06 03:00:00 UTC · last Sun 2026-11-29 03:00:00 UTC success"), "{wide}");
        let narrow = screen_text(&render(&mut app, 60, 20, Theme::plain()));
        let table: Vec<_> = narrow
            .lines()
            .filter(|line| line.contains("T030000Z") || line.contains("WHERE"))
            .map(|line| {
                line.trim_matches('│')
                    .split_whitespace()
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            table,
            [
                vec!["RUN", "STATE", "APPS", "SIZE", "WHERE"],
                vec![NEWEST_RUN, "complete", "2", "1.5", "KiB", "local"],
                vec![SHARED_RUN, "failed:", "1", "2", "1.5", "KiB", "both"],
                vec![OLDEST_RUN, "uploaded", "–", "2.0", "KiB", "remote"],
            ],
            "{narrow}"
        );
    }

    #[test]
    fn backups_toggle_keeps_the_stack_and_cycles_between_two_panes() {
        let mut app = mouse_example();
        app.backups = Backups::new(|| {
            Ok(Some(RemoteList {
                location: "example:backups/host".into(),
                runs: Vec::new(),
            }))
        });
        app.focus = Pane::Stacks;
        send(&mut app, KeyCode::Down);
        let before = app.stacks.selected();
        assert_eq!(before, Some(1));
        toggle_backups(&mut app);
        assert_eq!(app.focus, Pane::Backups);
        app.backups.wait_for_remote();
        let view = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(
            view.contains(" Backups ") && view.contains(" Output "),
            "{view}"
        );
        assert!(!view.contains(" Stacks "), "{view}");
        send(&mut app, KeyCode::Tab);
        assert_eq!(app.focus, Pane::Output);
        send(&mut app, KeyCode::BackTab);
        assert_eq!(app.focus, Pane::Backups);

        toggle_backups(&mut app);
        let view = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(
            view.contains(" Stacks ") && !view.contains(" Backups "),
            "{view}"
        );
        assert_eq!(app.stacks.selected(), before);
    }

    #[test]
    fn service_names_fit_their_column() {
        let mut app = example();
        if let Some(view) = &mut app.view {
            let rows = &mut view.stacks[0].rows;
            rows.push(ServiceRow {
                name: "autoheal-socket-proxy".into(),
                directory: None,
                containers: None,
            });
        }
        let wide = screen_text(&render(&mut app, 120, 30, Theme::plain()));
        assert!(wide.contains("autoheal-socket-proxy"), "{wide}");
        assert!(wide.contains("direct plex.example.com"), "{wide}");
        for (width, name, route) in [
            (100, "autoheal-socket-pro…", "direct plex.example…"),
            (80, "autoheal-socket-…", "direct plex.exam…"),
        ] {
            let screen = screen_text(&render(&mut app, width, 30, Theme::plain()));
            for text in [name, route, "enabled local", "● healthy"] {
                assert!(screen.contains(text), "{screen}");
            }
        }
        // A narrow table keeps room for the other columns.
        let narrow = screen_text(&render(&mut app, 60, 24, Theme::plain()));
        assert!(narrow.contains("ENABLED"), "{narrow}");
    }

    const INFRA_NAMES: [&str; 6] = [
        "autoheal",
        "autoheal-socket-proxy",
        "dockflare",
        "dockflare-cloudflared",
        "dockflare-redis",
        "dockflare-socket-proxy",
    ];

    fn infra_app() -> App {
        let mut app = example();
        app.refresh(Ok(Overview {
            docker_available: true,
            stacks: vec![StackOverview {
                name: "infra".into(),
                path: "/srv/infra".into(),
                enabled: true,
                issue: None,
                rows: INFRA_NAMES.map(infra_service).into(),
            }],
        }));
        app
    }

    #[test]
    fn services_table_leaves_a_gap_before_the_right_border() {
        // Issue #158. Use status text that can reach the edge in both layouts.
        let mut app = infra_app();
        let dockflare = &mut app.view.as_mut().unwrap().stacks[0].rows[2];
        let directory = dockflare.directory.as_mut().unwrap();
        directory.template.as_mut().unwrap().edited = true;
        let containers = dockflare.containers.as_mut().unwrap();
        containers.state = ContainerState::Unhealthy;
        containers.total = 2;

        for width in [60, 79, 80, 100, 120, 160] {
            let buffer = render(&mut app, width, 40, Theme::plain());
            let pane = &app.pane_areas.services;
            let gap = pane.bounds.right() - 2;
            let header = pane.content.y - 1;
            let end = pane.content.y + u16::try_from(pane.row_count).unwrap();
            for y in header..end {
                assert_eq!(
                    buffer[(gap, y)].symbol(),
                    " ",
                    "Terminal width {width}, row {y}\n{}",
                    screen_text(&buffer)
                );
            }
        }
    }

    #[test]
    fn infra_table_marks_only_the_cells_that_do_not_fit() {
        // Regression for #124, where multiple Dockflare names had the same prefix.
        let mut app = infra_app();
        let mut at_100 = INFRA_NAMES;
        at_100[5] = "dockflare-socket-pro…";
        let at_80 = [
            "autoheal",
            "autoheal-socket-p…",
            "dockflare",
            "dockflare-cloudfl…",
            "dockflare-redis",
            "dockflare-socket-…",
        ];
        let narrow = [
            "autoheal",
            "autoheal…",
            "dockflare",
            "dockflar…",
            "dockflar…",
            "dockflar…",
        ];
        for (width, names, route, template) in [
            (120, INFRA_NAMES, Some("tunnel dockflare.example.com"), true),
            (100, at_100, Some("tunnel dockflare.example.…"), true),
            (80, at_80, Some("tunnel dockflare.exam…"), false),
            (60, narrow, None, false),
        ] {
            let screen = screen_text(&render(&mut app, width, 24, Theme::plain()));
            assert_infra_table(&screen, names, route, template);
        }
    }

    #[test]
    fn infra_names_and_route_fit_beside_a_wide_stacks_pane() {
        // Issue #147. The other stack widens the Stacks pane to 27 or 28 columns.
        for name in ["holo-check-12345", "holo-check-1234567890"] {
            let mut app = infra_app();
            app.view.as_mut().unwrap().stacks.push(StackOverview {
                name: name.into(),
                path: format!("/srv/{name}").into(),
                enabled: true,
                issue: None,
                rows: Vec::new(),
            });
            let screen = screen_text(&render(&mut app, 120, 40, Theme::plain()));
            assert_infra_table(
                &screen,
                INFRA_NAMES,
                Some("tunnel dockflare.example.com"),
                true,
            );
            assert!(!screen.contains('…'), "{screen}");
        }
    }

    #[test]
    fn columns_keep_their_default_widths_when_names_and_routes_fit() {
        let row = infra_service("dockflare");
        let rows = [&row];
        let style = ServiceStyle {
            focused: true,
            docker: true,
            theme: Theme::plain(),
        };
        let columns = Columns::new(120, 91, &rows, &style);
        assert_eq!(columns.enabled, 14);
        assert_eq!(columns.container, 17);
        assert_eq!(columns.template, Some(19));
    }

    #[test]
    fn a_long_route_leaves_room_for_wider_status_entries() {
        for (edited, template_status) in
            [(false, "dockflare v7 → v8"), (true, "dockflare v7 edited")]
        {
            let mut app = infra_app();
            let dockflare = &mut app.view.as_mut().unwrap().stacks[0].rows[2];
            let directory = dockflare.directory.as_mut().unwrap();
            directory.local = true;
            let template = directory.template.as_mut().unwrap();
            template.update = Some("8".into());
            template.edited = edited;
            let containers = dockflare.containers.as_mut().unwrap();
            containers.state = ContainerState::Running;
            containers.total = 2;
            containers.running = 2;
            let hostname = "dockflare-with-a-long-name.example.com";
            containers.route.as_mut().unwrap().hostname = hostname.into();

            let screen = screen_text(&render(&mut app, 120, 40, Theme::plain()));
            let route_row = screen.lines().nth(5).unwrap();
            for status in ["enabled local", "● running ×2", template_status] {
                assert!(route_row.contains(status), "{screen}");
            }
            assert!(
                route_row.contains("tunnel dockflare-with-") && route_row.contains('…'),
                "{screen}"
            );
            assert!(!route_row.contains(hostname), "{screen}");
        }
    }

    fn assert_infra_table(screen: &str, names: [&str; 6], route: Option<&str>, template: bool) {
        let table: Vec<_> = screen
            .lines()
            .skip(2)
            .take(1 + names.len())
            .map(|line| line.rsplit('│').nth(1).unwrap())
            .collect();
        let headings = ["SERVICE", "ENABLED", "CONTAINER", "ROUTE", "TEMPLATE"];
        let visible = 3 + usize::from(route.is_some()) + usize::from(template);
        assert!(
            table[0]
                .split_whitespace()
                .eq(headings[..visible].iter().copied()),
            "{screen}"
        );
        assert_eq!(table[3].contains("dockflare v7"), template, "{screen}");
        let visible_names: Vec<_> = table[1..]
            .iter()
            .map(|row| row.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(visible_names, names, "{screen}");
        assert!(
            table[1..].iter().all(|row| row.contains("● healthy")),
            "{screen}"
        );
        assert!(table[1].contains("enabled"), "{screen}");
        if let Some(route) = route {
            assert!(table[3].contains(route), "{screen}");
        }
    }

    #[test]
    fn shortened_cell_leaves_room_for_the_ellipsis_after_wide_characters() {
        assert_eq!(fit_cell("a界界", 4), "a界…");
        assert_eq!(fit_cell("a界界", 3), "a…");
        assert_eq!(fit_cell("a界界", 1), "…");
        assert_eq!(fit_cell("a界界", 0), "");
    }

    fn infra_service(name: &str) -> ServiceRow {
        let template_version = match name {
            "autoheal" => Some(4),
            "dockflare" => Some(7),
            _ => None,
        };
        ServiceRow {
            name: name.into(),
            directory: template_version.map(|version| Directory {
                enabled: true,
                local: false,
                template: Some(Template {
                    name: name.into(),
                    version: version.to_string(),
                    update: None,
                    edited: false,
                }),
            }),
            containers: Some(Containers {
                state: ContainerState::Healthy,
                total: 1,
                running: 1,
                route: (name == "dockflare").then(|| Route {
                    kind: "tunnel".into(),
                    hostname: "dockflare.example.com".into(),
                }),
            }),
        }
    }

    #[test]
    fn plain_theme_preserves_selection_without_setting_cell_colors() {
        let mut app = example();
        let plain = render(&mut app, 80, 24, Theme::plain());
        assert!(
            plain
                .content
                .iter()
                .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
        );
        let selection = |symbol: &str, modifier| {
            plain
                .content
                .iter()
                .any(|cell| cell.symbol() == symbol && cell.modifier.contains(modifier))
        };
        assert!(selection("p", Modifier::REVERSED));
        assert!(selection("m", Modifier::BOLD));
        let color = render(&mut app, 80, 24, Theme::color());
        assert!(color.content.iter().any(|cell| cell.fg == Color::Green));
    }

    #[test]
    fn docker_unavailable_shows_unknown_counts() {
        let mut app = example();
        if let Some(view) = &mut app.view {
            view.docker_available = false;
            for row in &mut view.stacks[0].rows {
                row.containers = None;
            }
        }
        let text = screen_text(&render(&mut app, 100, 24, Theme::plain()));
        assert!(text.contains("docker unavailable"));
        assert!(text.contains("media") && text.contains(" ?"));
        assert!(!text.contains('–'));
    }

    #[test]
    fn small_terminal_shows_only_size_hint() {
        let mut app = example();
        for (width, height) in [(59, 24), (80, 15)] {
            let frame = render(&mut app, width, height, Theme::plain());
            assert_eq!(
                screen_text(&frame).trim(),
                "Terminal too small (need 60x16)"
            );
        }
    }

    #[test]
    fn help_lists_commands_at_the_minimum_size() {
        let mut app = example();
        app.overlay = Some(state::Overlay::Help);
        let text = screen_text(&render(&mut app, 60, 16, Theme::plain()));
        for command in [
            "Help · holo 1.2.3",
            ": Commands",
            "holo docker enable/disable <stack>/<service>",
            "holo docker config <stack>",
            "holo docker up/down <stack>",
            "holo update --check",
            "b Switch view",
            "/ Filter",
            "Backups: c Create u Upload i Show v Verify d Get x Rm",
            "Enter No change",
            "Wheel   Scroll under pointer",
            "Click   Focus or select",
            "Enter / Right-click a row   Open its action menu",
            "Shift-drag (Option-drag on some Macs)",
            "Esc/Ctrl-C   Close a dialog",
            "On the main screen, Ctrl-C interrupts or quits when idle",
        ] {
            assert!(text.contains(command), "{command}\n{text}");
        }
    }

    #[test]
    fn wheel_moves_the_rows_under_the_pointer_without_changing_focus() {
        let mut app = mouse_example();
        app.focus = Pane::Output;
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 1, 2);
        assert_eq!(app.stacks.selected(), Some(1));
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 20, 3);
        assert_eq!(app.services.selected(), Some(1));
        assert_eq!(app.focus, Pane::Output);
    }

    #[test]
    fn output_wheel_scrolls_three_lines_and_end_follows_again() {
        let mut app = mouse_example();
        for index in 0..10 {
            app.output.push(&format!("line {index}"));
        }
        render(&mut app, 80, 24, Theme::plain());

        mouse(&mut app, MouseEventKind::ScrollUp, 1, 16);
        app.output.push("new output");
        assert_eq!(app.output.visible(6).next(), Some("line 1"));
        assert_eq!(app.focus, Pane::Services);

        mouse(&mut app, MouseEventKind::ScrollDown, 1, 16);
        assert_eq!(app.output.visible(6).next(), Some("line 4"));
        click(&mut app, 1, 16);
        send(&mut app, KeyCode::End);
        app.output.push("more output");
        assert_eq!(app.output.visible(6).last(), Some("more output"));
    }

    #[test]
    fn clicks_focus_panes_and_select_rows_at_the_drawn_offsets() {
        let mut app = mouse_example();
        app.focus = Pane::Stacks;
        app.stacks.select(Some(19));
        app.services.select(Some(19));
        let screen = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(screen.lines().nth(2).unwrap().contains("stack-8"));
        assert!(screen.lines().nth(3).unwrap().contains("service-9"));

        click(&mut app, 20, 3);
        assert_eq!(app.focus, Pane::Services);
        assert_eq!(app.services.selected(), Some(9));

        click(&mut app, 1, 16);
        assert_eq!(app.focus, Pane::Output);

        click(&mut app, 1, 2);
        assert_eq!(app.focus, Pane::Stacks);
        assert_eq!(app.stacks.selected(), Some(8));
        assert_eq!(app.services.selected(), Some(0));
    }

    #[test]
    fn clicks_ignore_the_header_borders_and_hidden_panes() {
        let mut app = mouse_example();
        app.focus = Pane::Output;
        render(&mut app, 80, 24, Theme::plain());
        for (x, y) in [(20, 2), (19, 3), (1, 1), (0, 3), (1, 15)] {
            click(&mut app, x, y);
            assert_eq!(app.focus, Pane::Output);
            assert_eq!(app.stacks.selected(), Some(0));
            assert_eq!(app.services.selected(), Some(0));
        }
        render(&mut app, 59, 24, Theme::plain());
        click(&mut app, 1, 3);
        assert_eq!(app.focus, Pane::Output);
        assert_eq!(app.stacks.selected(), Some(0));
    }

    #[test]
    fn right_click_selects_a_row_and_enter_reopens_its_menu() {
        let mut app = mouse_example();
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 1, 3);
        assert_eq!(app.focus, Pane::Stacks);
        assert_eq!(app.stacks.selected(), Some(1));
        assert_eq!(app.menu().unwrap().title, "stack-1");

        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 65, 4);
        assert_eq!(app.focus, Pane::Services);
        assert_eq!(app.services.selected(), Some(1));
        assert_eq!(app.menu().unwrap().title, "stack-1/service-1");

        send(&mut app, KeyCode::Esc);
        send(&mut app, KeyCode::Enter);
        assert_eq!(app.menu().unwrap().title, "stack-1/service-1");
        assert_eq!(app.menu().unwrap().anchor.y, 4);
    }

    #[test]
    fn menu_keys_wheel_and_pointer_select_the_item_to_run() {
        let mut app = example();
        app.focus = Pane::Stacks;
        render(&mut app, 80, 24, Theme::plain());
        send(&mut app, KeyCode::Enter);
        render(&mut app, 80, 24, Theme::plain());

        send(&mut app, KeyCode::End);
        send(&mut app, KeyCode::Home);
        mouse(&mut app, MouseEventKind::ScrollDown, 0, 0);
        send(&mut app, KeyCode::Enter);
        assert_pending(&app, "holo docker up media");
        send(&mut app, KeyCode::Esc);

        send(&mut app, KeyCode::Enter);
        render(&mut app, 80, 24, Theme::plain());
        let (_, stop) = app.menu().unwrap().item_areas[2];
        mouse(&mut app, MouseEventKind::Moved, stop.x, stop.y);
        assert_eq!(app.menu().unwrap().selection.selected(), Some(2));
        send(&mut app, KeyCode::Up);
        click(&mut app, stop.x, stop.y);
        assert_pending(&app, "holo docker down media");
        send(&mut app, KeyCode::Esc);

        send(&mut app, KeyCode::Enter);
        send(&mut app, KeyCode::End);
        send(&mut app, KeyCode::Enter);
        assert!(app.menu().is_none());
        assert!(app.palette().is_some());
    }

    fn assert_pending(app: &App, command: &str) {
        assert!(app.menu().is_none());
        assert_eq!(app.pending().unwrap().to_string(), command);
    }

    #[test]
    fn menu_fits_at_screen_edges_and_a_wrapped_item_hands_off() {
        let mut app = mouse_example();
        let name = "a".repeat(63);
        let rows = &mut app.view.as_mut().unwrap().stacks[0].rows;
        rows[4].directory = Some(Directory {
            enabled: true,
            local: false,
            template: None,
        });
        rows[4].name.clone_from(&name);
        render(&mut app, 60, 16, Theme::plain());
        mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 58, 7);
        let text = screen_text(&render(&mut app, 60, 16, Theme::plain()));
        assert!(
            text.contains("Turn off (Space)  holo docker disable"),
            "{text}"
        );
        assert!(
            text.contains("Edit override  holo docker override"),
            "{text}"
        );
        assert!(text.contains("More commands… (:)"), "{text}");
        let menu = app.menu().unwrap();
        assert_eq!(menu.bounds.right(), 60);
        assert_eq!(menu.bounds.bottom(), 16);
        let (_, edit) = menu.item_areas[1];
        let effect = state::mouse(
            &mut app,
            mouse_event(MouseEventKind::Down(MouseButton::Left), edit.x, edit.y + 1),
        );
        let Effect::Handoff(action) = effect else {
            panic!("expected an editor handoff, got {effect:?}");
        };
        assert_eq!(
            action.args,
            ["docker", "override", &format!("stack-0/{name}")]
        );
        assert!(app.menu().is_none());
    }

    #[test]
    fn menu_dismissal_does_not_dispatch_an_action_or_refocus() {
        let mut app = example();
        render(&mut app, 80, 24, Theme::plain());
        for dismiss in [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            send(&mut app, KeyCode::Enter);
            assert!(app.menu().is_some());
            assert_eq!(state::key(&mut app, dismiss), Effect::None);
            assert!(app.menu().is_none());
        }
        send(&mut app, KeyCode::Enter);
        render(&mut app, 80, 24, Theme::plain());
        click(&mut app, 1, 16);
        assert!(app.menu().is_none());
        assert_eq!(app.focus, Pane::Services);
    }

    #[test]
    fn menu_open_requires_an_idle_visible_row_without_a_dialog() {
        let mut app = example();
        render(&mut app, 80, 24, Theme::plain());
        for (x, y) in [(20, 2), (1, 5), (1, 16)] {
            mouse(&mut app, MouseEventKind::Down(MouseButton::Right), x, y);
            assert!(app.menu().is_none());
        }
        send(&mut app, KeyCode::Char('?'));
        assert_no_menu(&mut app);
        assert!(app.is_help());
        send(&mut app, KeyCode::Esc);

        render(&mut app, 59, 24, Theme::plain());
        assert_no_menu(&mut app);
        render(&mut app, 60, 16, Theme::plain());
        app.output.start(crate::action::Action::builtin(
            "config list",
            vec![],
            vec![],
        ));
        assert_no_menu(&mut app);
        assert_eq!(
            app.hint.as_deref(),
            Some("Wait for the running action to finish.")
        );
    }

    fn assert_no_menu(app: &mut App) {
        send(app, KeyCode::Enter);
        assert!(app.menu().is_none());
        mouse(app, MouseEventKind::Down(MouseButton::Right), 1, 2);
        assert!(app.menu().is_none());
    }

    #[test]
    fn dialog_wheel_uses_the_arrow_keys_without_reaching_the_panes() {
        let mut app = mouse_example();
        send(&mut app, KeyCode::Char(':'));
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 1, 2);
        assert_eq!(app.palette().unwrap().selection.selected(), Some(1));
        mouse(&mut app, MouseEventKind::ScrollUp, 1, 2);
        for ch in "restore".chars() {
            send(&mut app, KeyCode::Char(ch));
        }
        send(&mut app, KeyCode::Enter);
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 1, 2);
        assert_eq!(app.form().unwrap().selection.selected(), Some(1));
        send(&mut app, KeyCode::Esc);
        send(&mut app, KeyCode::Esc);

        send(&mut app, KeyCode::Char('u'));
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 1, 2);
        assert_eq!(app.confirmation_scroll(), Some(1));
        click(&mut app, 1, 3);
        assert!(app.pending().is_some());
        send(&mut app, KeyCode::Esc);

        send(&mut app, KeyCode::Char('?'));
        render(&mut app, 80, 24, Theme::plain());
        mouse(&mut app, MouseEventKind::ScrollDown, 1, 2);
        assert!(app.is_help());
        assert_eq!(app.focus, Pane::Services);
        assert_eq!(app.stacks.selected(), Some(0));
    }

    fn click(app: &mut App, column: u16, row: u16) {
        mouse(app, MouseEventKind::Down(MouseButton::Left), column, row);
    }

    fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
        assert_eq!(
            state::mouse(app, mouse_event(kind, column, row)),
            Effect::None
        );
    }

    fn mouse_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn mouse_example() -> App {
        let mut app = example();
        let mut view = app.view.take().unwrap();
        let stack = view.stacks.pop().unwrap();
        view.stacks = (0..20)
            .map(|index| StackOverview {
                name: format!("stack-{index}"),
                path: stack.path.clone(),
                enabled: true,
                issue: None,
                rows: (0..20)
                    .map(|index| ServiceRow {
                        name: format!("service-{index}"),
                        directory: None,
                        containers: None,
                    })
                    .collect(),
            })
            .collect();
        app.refresh(Ok(view));
        app
    }

    #[test]
    fn palette_and_form_render_at_normal_and_minimum_sizes() {
        for (width, height) in [(80, 24), (60, 16)] {
            let mut app = example();
            send(&mut app, KeyCode::Char(':'));
            for ch in "rst".chars() {
                send(&mut app, KeyCode::Char(ch));
            }
            let palette = screen_text(&render(&mut app, width, height, Theme::plain()));
            assert!(palette.contains("Filter: rst"));
            assert!(palette.contains("restore  Restore a backup run"));
            send(&mut app, KeyCode::Enter);
            assert_form_scrolls(&mut app, width, height);
        }
    }

    #[test]
    fn filter_cursor_follows_wide_text_and_stays_inside_the_popup() {
        let mut app = example();
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        send(&mut app, KeyCode::Char(':'));
        assert_cursor(&mut terminal, &mut app, (10, 2));
        for ch in "a界".chars() {
            send(&mut app, KeyCode::Char(ch));
        }
        assert_cursor(&mut terminal, &mut app, (13, 2));
        send(&mut app, KeyCode::Backspace);
        assert_cursor(&mut terminal, &mut app, (11, 2));

        for ch in std::iter::repeat_n('x', 48).chain(['界']) {
            send(&mut app, KeyCode::Char(ch));
        }
        assert_cursor(&mut terminal, &mut app, (57, 2));
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(55, 2)].symbol(), "界");
        assert_eq!(buffer[(57, 2)].symbol(), " ");
        assert!(screen_text(buffer).contains(&format!("Filter: {}界", "x".repeat(45))));

        send(&mut app, KeyCode::Esc);
        assert_cursor_hidden(&mut terminal, &mut app);
    }

    #[test]
    fn form_cursor_marks_the_input_in_a_scrolled_form_with_a_wrapped_preview() {
        let mut app = example();
        open_restore_form(&mut app);
        let form = app.form_mut().unwrap();
        form.fields[0].default = "latest".into();
        // Put the second text field below the initial viewport.
        let addresses = form.fields.remove(1);
        form.fields.push(addresses);
        let last = form.fields.len() - 1;

        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        assert_cursor(&mut terminal, &mut app, (8, 5));
        assert_eq!(terminal.backend().buffer()[(8, 5)].symbol(), "l");
        for _ in 0..last {
            send(&mut app, KeyCode::Tab);
        }
        assert_cursor(&mut terminal, &mut app, (13, 8));
        for ch in "a界".chars() {
            send(&mut app, KeyCode::Char(ch));
        }
        assert_cursor(&mut terminal, &mut app, (16, 8));

        for ch in std::iter::repeat_n('x', 50).chain(['界']) {
            send(&mut app, KeyCode::Char(ch));
        }
        assert_cursor(&mut terminal, &mut app, (57, 8));
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(55, 8)].symbol(), "界");
        assert_eq!(buffer[(57, 8)].symbol(), " ");
        assert!(screen_text(buffer).contains(&format!("addresses  {}界", "x".repeat(42))));
        assert_eq!(buffer[(2, 11)].symbol(), "a", "the preview wraps");

        send(&mut app, KeyCode::Esc);
        assert_cursor(&mut terminal, &mut app, (13, 2));
    }

    #[test]
    fn non_text_controls_and_other_screens_hide_the_cursor() {
        let mut app = example();
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        open_restore_form(&mut app);

        // Use the restore form's toggle and counts and add a choice control.
        let form = app.form_mut().unwrap();
        form.fields[1].value = crate::form::FieldValue::Choice {
            choices: vec!["example".into()],
            index: 1,
        };
        let last = form.fields.len() - 1;
        assert_cursor(&mut terminal, &mut app, (8, 5));
        for _ in 0..last {
            send(&mut app, KeyCode::Down);
            assert_cursor_hidden(&mut terminal, &mut app);
        }

        send(&mut app, KeyCode::Esc);
        assert_cursor(&mut terminal, &mut app, (13, 2));
        terminal.backend_mut().resize(59, 16);
        assert_cursor_hidden(&mut terminal, &mut app);
        terminal.backend_mut().resize(60, 16);
        assert_cursor(&mut terminal, &mut app, (13, 2));
        send(&mut app, KeyCode::Esc);
        assert_cursor_hidden(&mut terminal, &mut app);
        for (key, dialog) in [
            (KeyCode::Char('?'), "Help · holo"),
            (KeyCode::Char('u'), "Run command?"),
            (KeyCode::Enter, "More commands…"),
        ] {
            send(&mut app, key);
            assert_cursor_hidden(&mut terminal, &mut app);
            assert!(screen_text(terminal.backend().buffer()).contains(dialog));
            send(&mut app, KeyCode::Esc);
        }
    }

    fn open_restore_form(app: &mut App) {
        send(app, KeyCode::Char(':'));
        for ch in "rst".chars() {
            send(app, KeyCode::Char(ch));
        }
        send(app, KeyCode::Enter);
    }

    fn assert_cursor(terminal: &mut Terminal<TestBackend>, app: &mut App, position: (u16, u16)) {
        terminal
            .draw(|frame| draw(frame, app, Theme::plain()))
            .unwrap();
        assert!(terminal.backend().cursor_visible());
        terminal.backend_mut().assert_cursor_position(position);
    }

    fn assert_cursor_hidden(terminal: &mut Terminal<TestBackend>, app: &mut App) {
        terminal
            .draw(|frame| draw(frame, app, Theme::plain()))
            .unwrap();
        assert!(!terminal.backend().cursor_visible());
    }

    #[test]
    fn long_confirmation_keeps_the_keys_visible_and_can_scroll_to_the_end() {
        let mut app = App {
            overlay: Some(state::Overlay::Confirm {
                action: crate::action::Action::builtin(
                    "docker up",
                    vec![],
                    std::iter::repeat_n("example-stack-name".into(), 24)
                        .chain(["last-stack".into()])
                        .collect(),
                ),
                scroll: 0,
                return_to: None,
            }),
            ..example()
        };
        let before = screen_text(&render(&mut app, 60, 16, Theme::plain()));
        assert!(before.contains("y confirm"));
        assert!(!before.contains("last-stack"));
        for _ in 0..5 {
            send(&mut app, KeyCode::Down);
        }
        let after = screen_text(&render(&mut app, 60, 16, Theme::plain()));
        assert!(after.contains("last-stack"));
        assert!(after.contains("y confirm"));
    }

    fn assert_form_scrolls(app: &mut App, width: u16, height: u16) {
        let form = screen_text(&render(app, width, height, Theme::plain()));
        assert!(form.contains("Usage: holo restore"));
        assert!(form.contains("run*"));
        assert!(form.contains("Run name or latest"));
        for _ in 0..4 {
            send(app, KeyCode::Down);
        }
        let scrolled = screen_text(&render(app, width, height, Theme::plain()));
        assert!(scrolled.contains("--quiet"));
        // The preview stays below the scrolling fields.
        assert!(scrolled.lines().any(|line| {
            line.trim_start_matches(['│', ' '])
                .starts_with("holo restore")
        }));
    }

    fn send(app: &mut App, code: KeyCode) {
        assert_eq!(
            state::key(app, KeyEvent::new(code, KeyModifiers::NONE)),
            Effect::None
        );
    }

    fn render(app: &mut App, width: u16, height: u16, theme: Theme) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app, theme)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen_text(buffer: &Buffer) -> String {
        buffer
            .content
            .chunks(usize::from(buffer.area.width))
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn example() -> App {
        let mut app = App {
            focus: Pane::Services,
            catalog: crate::palette::tests::fixture(),
            ..App::default()
        };
        app.refresh(Ok(Overview {
            docker_available: true,
            stacks: vec![StackOverview {
                name: "media".into(),
                path: "/srv/media".into(),
                enabled: true,
                issue: None,
                rows: vec![ServiceRow {
                    name: "plex".into(),
                    directory: Some(Directory {
                        enabled: true,
                        local: true,
                        template: Some(Template {
                            name: "caddy".into(),
                            version: "5".into(),
                            update: Some("6".into()),
                            edited: false,
                        }),
                    }),
                    containers: Some(Containers {
                        state: ContainerState::Healthy,
                        total: 1,
                        running: 1,
                        route: Some(Route {
                            kind: "direct".into(),
                            hostname: "plex.example.com".into(),
                        }),
                    }),
                }],
            }],
        }));
        app
    }

    fn type_filter(app: &mut App, text: &str) {
        state::key(app, KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        for ch in text.chars() {
            state::key(app, KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
    }

    #[test]
    fn slash_filter_renders_title_cursor_empty_state_and_maps_mouse_clicks() {
        let mut app = mouse_example();
        app.focus = Pane::Services;
        type_filter(&mut app, "service-1");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| draw(frame, &mut app, Theme::plain()))
            .unwrap();
        let editing_text = screen_text(terminal.backend().buffer());
        assert!(editing_text.contains("[/service-1]"), "{editing_text}");
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            ratatui::layout::Position::new(10, 23)
        );

        state::key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let applied_text = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(applied_text.contains("[/service-1]"), "{applied_text}");
        assert!(applied_text.contains("Esc clear filter"), "{applied_text}");
        let row_pos = app.pane_areas.services.content;
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row_pos.x,
            row_pos.y + 1,
        );
        assert_eq!(app.services.selected(), Some(1));
        assert_eq!(app.visible_services()[1].name, "service-10");
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Right),
            row_pos.x,
            row_pos.y + 1,
        );
        assert_eq!(
            app.menu().map(|menu| menu.title.as_str()),
            Some("stack-0/service-10")
        );
        state::key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        type_filter(&mut app, "zzz");
        let empty = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(empty.contains("No matching services"), "{empty}");
    }

    #[test]
    fn footers_fit_at_minimum_width_and_label_backups_download_clearly() {
        let mut app = example();
        for (show_backups, focus, filtered) in [
            (false, Pane::Stacks, false),
            (true, Pane::Backups, false),
            (false, Pane::Stacks, true),
            (true, Pane::Backups, true),
        ] {
            app.show_backups = show_backups;
            app.focus = focus;
            app.filter = filtered.then(|| state::PaneFilter {
                pane: focus,
                query: "x".into(),
                editing: false,
            });
            let narrow = screen_text(&render(&mut app, 60, 16, Theme::plain()));
            let last = narrow.lines().last().unwrap_or_default();
            assert!(last.contains("? help"), "{show_backups} {filtered}: {last}");
            assert!(last.contains("q quit"), "{show_backups} {filtered}: {last}");
        }
        app.show_backups = true;
        app.filter = None;
        let wide = screen_text(&render(&mut app, 130, 24, Theme::plain()));
        let last = wide.lines().last().unwrap_or_default();
        assert!(last.contains("i details"), "{last}");
        assert!(last.contains("d download"), "{last}");
        assert!(last.contains("x rm"), "{last}");
        assert!(last.contains("q quit"), "{last}");
        assert!(!last.contains("d down "), "{last}");
    }

    #[test]
    fn multi_line_backup_summary_errors_stay_on_one_line() {
        use std::time::Instant;

        use crate::backups::RemoteReport;

        let mut app = example();
        app.show_backups = true;
        app.focus = Pane::Backups;
        app.backups.facts = Some(BackupFacts {
            folder: None,
            local: Err("local failed\nline two".into()),
            schedule: Err("systemd failed\r\nsecond\x1b[31m line".into()),
        });
        app.backups.last_remote = Some(RemoteReport {
            at: Instant::now(),
            list: Err("rclone failed\nsecond line".into()),
        });
        let buffer = render(&mut app, 120, 24, Theme::plain());
        let text = screen_text(&buffer);
        assert!(text.contains("local failed line two"), "{text}");
        assert!(
            text.contains("cannot list · rclone failed second line"),
            "{text}"
        );
        assert!(text.contains("systemd failed  second line"), "{text}");
        assert!(
            buffer
                .content
                .iter()
                .all(|cell| !cell.symbol().contains('\n'))
        );
    }

    #[test]
    fn confirmation_scroll_clamps_to_wrapped_height_and_handles_tiny_areas() {
        use crate::action::Action;

        let mut app = mouse_example();
        let long = Action::plugin((0..20).map(|i| format!("argument-number-{i:02}")).collect());
        app.overlay = Some(state::Overlay::Confirm {
            action: long,
            scroll: 500,
            return_to: None,
        });
        render(&mut app, 60, 16, Theme::plain());
        let clamped = app.confirmation_scroll().unwrap();
        assert!(clamped < 500, "scroll was not clamped: {clamped}");
        assert!(clamped > 0, "expected wrapped command to allow scrolling");

        // Tiny terminal size must never panic on u16 subtraction.
        let _ = render(&mut app, 2, 2, Theme::plain());
    }
}
