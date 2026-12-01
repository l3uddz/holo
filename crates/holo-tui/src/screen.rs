use holo_docker::overview::{
    ContainerState, EMPTY_HINT, Overview, ServiceRow, StackIssue, StackOverview, Template,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, List, ListItem, Paragraph, Row, Table, TableState, Wrap};

use crate::action::Action;
use crate::output::Output;
use crate::state::{App, Pane};
use crate::theme::Theme;

pub(crate) fn draw(frame: &mut Frame<'_>, app: &mut App, theme: Theme) {
    let area = frame.area();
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
    draw_body(frame, body, app, theme);
    draw_output(
        frame,
        output,
        &mut app.output,
        theme,
        app.focus == Pane::Output,
    );
    draw_footer(frame, footer, app);
    if app.help {
        draw_help(frame, area, theme);
    } else if let Some(action) = &app.pending {
        draw_confirmation(frame, area, theme, action);
    }
}

fn draw_output(
    frame: &mut Frame<'_>,
    area: Rect,
    output: &mut Output,
    theme: Theme,
    focused: bool,
) {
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
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let keys = if area.width >= 90 {
        " ↑↓ move  tab pane  space enable/disable  c validate  u up  d down  v updates  ? help  q quit"
    } else {
        " ↑↓ move  tab pane  space toggle  c/u/d/v  ? help  q quit"
    };
    let text = app
        .hint
        .as_ref()
        .map_or_else(|| keys.into(), |hint| format!(" {hint}"));
    frame.render_widget(Line::styled(text, Theme::DIM), area);
}

fn draw_confirmation(frame: &mut Frame<'_>, area: Rect, theme: Theme, action: &Action) {
    let width = area.width.saturating_sub(4).min(72);
    let command = action.to_string();
    let command_rows = command.len().div_ceil(usize::from(width - 2)) + 1;
    let height = u16::try_from(command_rows + 4)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let popup = centered(area, width, height);
    let body = Paragraph::new(vec![
        Line::from(command),
        Line::default(),
        Line::styled("y confirm   n / Esc cancel", Theme::DIM),
    ])
    .wrap(Wrap { trim: false })
    .block(theme.pane(true).title(" Run command? "));
    frame.render_widget(Clear, popup);
    frame.render_widget(body, popup);
}

fn draw_help(frame: &mut Frame<'_>, area: Rect, theme: Theme) {
    let popup = centered(area, area.width.saturating_sub(2).min(66), 15);
    let body = Paragraph::new(
        [
            "↑/k, ↓/j    Move or scroll the focused pane",
            "←/h, →/l    Focus stacks or services",
            "Tab/Shift-Tab    Cycle pane focus",
            "Home/g, End/G    First/last row (End follows output)",
            "PgUp/PgDn   Scroll output from any pane",
            "r Refresh now    ? Help",
            "Space   holo docker enable/disable <stack>/<service>",
            "c       holo docker config <stack>",
            "u/d     holo docker up/down <stack> (confirm)",
            "v       holo update --check",
            "y Confirm    n/Esc Cancel    Enter No change",
            "Esc Close help    q Quit when idle",
            "Ctrl-C Interrupt the action or quit when idle",
        ]
        .map(Line::from)
        .to_vec(),
    )
    .block(theme.pane(true).title(" Help "));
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

fn draw_header(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    let mut title = Line::from(Span::styled(
        concat!(" holo ", env!("CARGO_PKG_VERSION")),
        Theme::BOLD,
    ));
    if let Some(error) = &app.config_error {
        title
            .spans
            .push(Span::styled(format!("   {error}"), theme.error));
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
    let [stacks, services] =
        Layout::horizontal([Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let selected = app
        .stacks
        .selected()
        .and_then(|index| view.stacks.get(index));
    let focused = app.focus == Pane::Stacks;
    let list = stack_list(stacks, view, theme, focused);
    frame.render_stateful_widget(list, stacks, &mut app.stacks);
    if let Some(stack) = selected {
        draw_services(
            frame,
            services,
            stack,
            &mut app.services,
            ServiceStyle {
                focused: app.focus == Pane::Services,
                docker: view.docker_available,
                theme,
            },
        );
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

fn stack_list(area: Rect, view: &Overview, theme: Theme, focused: bool) -> List<'static> {
    let block = theme.pane(focused).title(" Stacks ");
    let width = usize::from(block.inner(area).width);
    let rows = view.stacks.iter().map(|stack| {
        let (status, style) = stack_status(stack, view.docker_available);
        let name_width = width.saturating_sub(status.chars().count() + 1);
        let name: String = stack.name.chars().take(name_width).collect();
        ListItem::new(format!("{name:<name_width$} {status}")).style(style)
    });
    List::new(rows)
        .block(block)
        .highlight_style(Theme::selection(focused))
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

fn draw_services(
    frame: &mut Frame<'_>,
    area: Rect,
    stack: &StackOverview,
    state: &mut TableState,
    style: ServiceStyle,
) {
    let title = format!(" {} · {} ", stack.name, stack.path.display());
    let block = style.theme.pane(style.focused).title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let table_area = match &stack.issue {
        Some(StackIssue::Missing(error) | StackIssue::Unreadable(error)) => {
            let [notice, table] =
                Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
            frame.render_widget(Line::styled(error.as_str(), Theme::DIM), notice);
            table
        }
        None => inner,
    };
    let columns = Columns::new(frame.area().width);
    frame.render_stateful_widget(
        Table::new(
            stack.rows.iter().map(|row| columns.row(row, &style)),
            columns.widths(),
        )
        .header(Row::new(columns.headers()).style(Theme::DIM))
        .row_highlight_style(Theme::selection(style.focused)),
        table_area,
        state,
    );
}

struct Columns {
    route: bool,
    template: bool,
}

impl Columns {
    const fn new(width: u16) -> Self {
        Self {
            route: width >= 80,
            template: width >= 100,
        }
    }

    fn headers(&self) -> Vec<&'static str> {
        let mut headers = vec!["SERVICE", "ENABLED", "CONTAINER"];
        headers.extend(self.route.then_some("ROUTE"));
        headers.extend(self.template.then_some("TEMPLATE"));
        headers
    }

    fn widths(&self) -> Vec<Constraint> {
        let mut widths = if self.route {
            vec![
                Constraint::Fill(2),
                Constraint::Length(14),
                Constraint::Length(17),
            ]
        } else {
            vec![
                Constraint::Fill(2),
                Constraint::Fill(3),
                Constraint::Fill(3),
            ]
        };
        widths.extend(self.route.then_some(Constraint::Fill(3)));
        widths.extend(self.template.then_some(Constraint::Length(19)));
        widths
    }

    fn row(&self, row: &ServiceRow, style: &ServiceStyle) -> Row<'static> {
        let mut cells = vec![
            Cell::from(row.name.clone()),
            Cell::from(enabled(row)),
            container(row, style),
        ];
        if self.route {
            let route = row
                .containers
                .as_ref()
                .and_then(|containers| containers.route.as_ref());
            cells.push(Cell::from(route.map_or_else(String::new, |route| {
                format!("{} {}", route.kind, route.hostname)
            })));
        }
        if self.template {
            let template = row.directory.as_ref().and_then(|dir| dir.template.as_ref());
            cells.push(Cell::from(template.map_or_else(String::new, template_text)));
        }
        Row::new(cells).style(if row.directory.is_none() {
            Theme::DIM
        } else {
            Style::new()
        })
    }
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

fn container(row: &ServiceRow, style: &ServiceStyle) -> Cell<'static> {
    if !style.docker {
        return Cell::from("unknown").style(Theme::DIM);
    }
    let Some(containers) = &row.containers else {
        return Cell::from("– none").style(Theme::DIM);
    };
    let disabled = row.directory.as_ref().is_some_and(|dir| !dir.enabled);
    let (state, state_style) = state_label(containers.state, disabled, style.theme);
    let text = if containers.total > 1 {
        format!("{state} ×{}", containers.total)
    } else {
        state.to_owned()
    };
    Cell::from(text).style(state_style)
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
    } else if let Some(update) = template.update {
        format!("{current} → v{update}")
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_docker::overview::{Containers, Directory, Route};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::{Color, Modifier};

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
        app.help = true;
        let text = screen_text(&render(&mut app, 60, 16, Theme::plain()));
        for command in [
            "holo docker enable/disable <stack>/<service>",
            "holo docker config <stack>",
            "holo docker up/down <stack>",
            "holo update --check",
            "Enter No change",
            "Ctrl-C Interrupt the action or quit when idle",
        ] {
            assert!(text.contains(command), "{command}\n{text}");
        }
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
                            version: 5,
                            update: Some(6),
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
}
