//! Stacks list and services table panes (with responsive column sizing).

use holo_docker::overview::{
    ContainerState, EMPTY_HINT, Overview, ServiceRow, StackIssue, StackOverview, Template,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, List, ListItem, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{App, Pane, PaneArea};
use crate::screen::{filter_title, fit_cell, one_line, text_width};
use crate::theme::Theme;

pub(crate) fn draw_body(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: Theme) {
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
pub(crate) struct ServiceStyle {
    pub(crate) focused: bool,
    pub(crate) docker: bool,
    pub(crate) theme: Theme,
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

pub(crate) struct Columns {
    pub(crate) enabled: u16,
    pub(crate) container: u16,
    route: Option<u16>,
    pub(crate) template: Option<u16>,
    /// The width of the SERVICE column.
    name: u16,
}

impl Columns {
    /// Size the visible columns for the screen and the space inside the pane.
    pub(crate) fn new(
        width: u16,
        table_width: u16,
        rows: &[&ServiceRow],
        style: &ServiceStyle,
    ) -> Self {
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
    use std::path::PathBuf;

    use holo_docker::overview::{Containers, Directory};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use super::*;
    use crate::app::{Pane, PaneFilter};

    fn make_row(
        name: &str,
        enabled: bool,
        state: ContainerState,
        running: usize,
        total: usize,
    ) -> ServiceRow {
        ServiceRow {
            name: name.into(),
            directory: Some(Directory {
                enabled,
                local: false,
                template: None,
            }),
            containers: Some(Containers {
                state,
                running,
                total,
                route: None,
            }),
        }
    }

    #[test]
    fn stack_status_service_width_take_padding_and_container_styles() {
        let base = StackOverview {
            name: "apps".into(),
            path: PathBuf::from("/srv/apps"),
            enabled: true,
            issue: None,
            rows: vec![
                make_row("web", true, ContainerState::Running, 1, 2),
                make_row("api", true, ContainerState::Running, 2, 3),
            ],
        };
        assert_eq!(stack_status(&base, true), ("3/5".into(), Style::new()));
        assert_eq!(stack_status(&base, false), ("?".into(), Theme::DIM));

        let disabled = StackOverview {
            enabled: false,
            ..StackOverview {
                name: "apps".into(),
                path: PathBuf::from("/srv/apps"),
                enabled: false,
                issue: None,
                rows: Vec::new(),
            }
        };
        assert_eq!(
            stack_status(&disabled, true),
            ("disabled".into(), Theme::DIM)
        );

        let empty = StackOverview {
            name: "apps".into(),
            path: PathBuf::from("/srv/apps"),
            enabled: true,
            issue: None,
            rows: Vec::new(),
        };
        assert_eq!(stack_status(&empty, true), ("–".into(), Theme::DIM));

        // `free = 30, name_needed = 12, route_needed = 40`: `free * 2 / 5 = 12` wins over
        // proportional (7) and `free - route_needed` (0).
        assert_eq!(service_width(30, 12, 40), 12);

        let mut width = 19;
        let mut remaining = 10;
        take_padding(&mut width, &mut remaining, "TEMPLATE", std::iter::empty());
        assert_eq!((width, remaining), (9, 0));

        let style = ServiceStyle {
            focused: true,
            docker: true,
            theme: Theme::color(),
        };
        let enabled_exited = make_row("a", true, ContainerState::Exited, 0, 1);
        let disabled_exited = make_row("b", false, ContainerState::Exited, 0, 1);
        assert_eq!(
            container(&enabled_exited, &style).style,
            Theme::color().warning
        );
        assert_eq!(container(&disabled_exited, &style).style, Theme::DIM);
    }

    fn render_body(
        app: &mut App,
        width: u16,
        height: u16,
        theme: Theme,
    ) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw_body(frame, frame.area(), app, theme))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn buf_text(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn draw_body_tracks_focus_stack_truncation_and_empty_filter_notices() {
        let mut app = App {
            backups: crate::backups::Backups::new(|| Ok(None)),
            focus: Pane::Stacks,
            ..App::default()
        };
        app.refresh(Ok(Overview {
            stacks: vec![StackOverview {
                name: "abcdefghij".into(),
                path: PathBuf::from("/srv/a"),
                enabled: true,
                issue: None,
                rows: vec![make_row("web", true, ContainerState::Running, 1, 1)],
            }],
            docker_available: true,
        }));

        // Focused stacks border uses accent color; unfocused does not.
        let focused = render_body(&mut app, 80, 10, Theme::color());
        assert_eq!(focused[(0, 0)].fg, Color::Cyan);
        app.focus = Pane::Services;
        let unfocused = render_body(&mut app, 80, 10, Theme::color());
        assert_ne!(unfocused[(0, 0)].fg, Color::Cyan);

        // `stack_list` inner width 8 with status "1/1" (len 3): name_width = 8 - (3 + 1) = 4.
        let stack_ref = &app.view.as_ref().unwrap().stacks[0];
        let mut list_term = Terminal::new(TestBackend::new(8, 2)).unwrap();
        list_term
            .draw(|frame| {
                frame.render_widget(stack_list(8, &[stack_ref], true, false), frame.area());
            })
            .unwrap();
        assert!(buf_text(list_term.backend().buffer()).starts_with("abcd 1/1"));

        // Stacks filter: matched shows no notice, unmatched shows "No matching stacks",
        // empty query shows no notice.
        app.filter = Some(PaneFilter {
            pane: Pane::Stacks,
            query: "abc".into(),
            editing: false,
        });
        assert!(
            !buf_text(&render_body(&mut app, 80, 10, Theme::plain()))
                .contains("No matching stacks")
        );

        app.filter = Some(PaneFilter {
            pane: Pane::Stacks,
            query: "zzz".into(),
            editing: false,
        });
        assert!(
            buf_text(&render_body(&mut app, 80, 10, Theme::plain())).contains("No matching stacks")
        );

        app.view.as_mut().unwrap().stacks[0].name = "other".into();
        app.filter = Some(PaneFilter {
            pane: Pane::Stacks,
            query: String::new(),
            editing: true,
        });
        assert!(
            !buf_text(&render_body(&mut app, 80, 10, Theme::plain()))
                .contains("No matching stacks")
        );

        // Services filter: matched shows no notice, unmatched shows "No matching services".
        app.filter = Some(PaneFilter {
            pane: Pane::Services,
            query: "web".into(),
            editing: false,
        });
        assert!(
            !buf_text(&render_body(&mut app, 80, 10, Theme::plain()))
                .contains("No matching services")
        );

        app.filter = Some(PaneFilter {
            pane: Pane::Services,
            query: "zzz".into(),
            editing: false,
        });
        assert!(
            buf_text(&render_body(&mut app, 80, 10, Theme::plain()))
                .contains("No matching services")
        );
    }
}
