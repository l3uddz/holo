//! Main TUI frame shell: header, footer, output pane, and cell helpers.

use holo_docker::overview::Overview;
use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, Pane, PaneArea, PaneAreas};
use crate::backups_view::draw_backups;
use crate::dialogs;
use crate::output::{Output, clean};
use crate::services_view::draw_body;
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
            " ↑↓ move  tab pane  b stacks  / filter  c create  u upload  p prune  i details  v verify  x rm  : commands  ? help  q quit",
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

pub(crate) fn filter_title(base: &str, filter: Option<&str>) -> String {
    match filter {
        Some(query) => format!(" {base} [/{query}] "),
        None => format!(" {base} "),
    }
}

/// `text` on one row: line breaks become spaces, and control characters go.
pub(crate) fn one_line(text: &str) -> String {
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

pub(crate) fn text_width(text: &str) -> usize {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use holo_backup::overview::{LocalRun, LocalRunState, RemoteList, RemoteRun, ScheduleStatus};
    use holo_docker::overview::{
        ContainerState, Containers, Directory, Route, ServiceRow, StackOverview, Template,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::{Color, Modifier};

    use crate::app::{Effect, Overlay, PaneFilter};
    use crate::backups::Backups;
    use crate::input;
    use crate::refresh::BackupFacts;
    use crate::services_view::{Columns, ServiceStyle};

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
            local_enabled: true,
            folder: Some("/srv/backups/repo".into()),
            host: Some("host".into()),
            remote_location: Some("example:backups/host/repo".into()),
            local: Ok(runs),
            schedule: Ok(ScheduleStatus::Off),
        }
    }

    fn toggle_backups(app: &mut App) {
        let event = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(input::key(app, event), Effect::BackupsToggled);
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

    fn remote_run(name: &str, state: LocalRunState) -> RemoteRun {
        RemoteRun {
            name: name.into(),
            state,
            apps: 2,
            bytes: 2048,
        }
    }

    #[test]
    fn backups_shows_pending_unset_failed_disabled_and_finished_summaries() {
        type List = fn() -> anyhow::Result<Option<RemoteList>>;
        let cases: [(Option<&str>, List, &str); 3] = [
            (None, || Ok(None), "Remote  not set"),
            (
                Some("example:backups/host/repo"),
                || anyhow::bail!("permission denied"),
                "Remote  cannot list · permission denied",
            ),
            (
                Some("example:backups/host/repo"),
                || {
                    Ok(Some(RemoteList {
                        location: "example:backups/host/repo".into(),
                        runs: vec![remote_run(OLDEST_RUN, LocalRunState::Complete)],
                    }))
                },
                "Remote  1 run · 2.0 KiB · listed just now · example:backups/host/repo",
            ),
        ];
        for (loc, list, expected) in cases {
            let mut app = App {
                backups: Backups::new(list),
                ..example()
            };
            let mut facts = backup_facts(vec![local_run(NEWEST_RUN, LocalRunState::Complete)]);
            facts.remote_location = loc.map(str::to_owned);
            app.backups.refresh(facts, None, false);
            toggle_backups(&mut app);
            let pending = screen_text(&render(&mut app, 100, 24, Theme::plain()));
            assert!(pending.contains("Remote  listing…"), "{pending}");
            app.backups.wait_for_remote();
            let screen = screen_text(&render(&mut app, 100, 24, Theme::plain()));
            for text in [
                "Local  1 run · 1.5 KiB · /srv/backups/repo",
                expected,
                "Schedule  off",
                NEWEST_RUN,
                " Output ",
            ] {
                assert!(screen.contains(text), "{text}\n{screen}");
            }
        }

        // Direct-to-remote (`backup_keep_local = 0`) displays disabled local repo.
        let mut direct = App {
            backups: Backups::new(|| {
                Ok(Some(RemoteList {
                    location: "example:backups/host/repo".into(),
                    runs: vec![remote_run(OLDEST_RUN, LocalRunState::Complete)],
                }))
            }),
            ..example()
        };
        direct.backups.refresh(
            BackupFacts {
                local_enabled: false,
                folder: Some("/srv/backups/repo".into()),
                host: Some("host".into()),
                remote_location: Some("example:backups/host/repo".into()),
                local: Ok(Vec::new()),
                schedule: Ok(ScheduleStatus::Off),
            },
            None,
            false,
        );
        toggle_backups(&mut direct);
        direct.backups.wait_for_remote();
        let screen = screen_text(&render(&mut direct, 100, 24, Theme::plain()));
        assert!(
            screen.contains("Local  disabled (backup_keep_local = 0)"),
            "{screen}"
        );
        assert!(screen.contains(OLDEST_RUN), "{screen}");
    }

    #[test]
    fn backups_table_merges_runs_newest_first_and_uses_local_facts() {
        let mut app = App {
            backups: Backups::new(|| {
                Ok(Some(RemoteList {
                    location: "example:backups/host/repo".into(),
                    runs: vec![
                        remote_run(NEWEST_RUN, LocalRunState::Incomplete),
                        remote_run(SHARED_RUN, LocalRunState::Failed(1)),
                        remote_run(OLDEST_RUN, LocalRunState::Complete),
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
        app.backups.refresh(facts, None, false);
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
                vec![OLDEST_RUN, "complete", "2", "2.0", "KiB", "remote"],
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

    proptest::proptest! {
        #[test]
        fn proptest_truncated_cells_keep_whole_graphemes_and_fit_the_column(
            symbols in proptest::collection::vec(
                proptest::sample::select(&["a", "界", "e\u{301}", "🚀"]), 1..24,
            ),
            width in 0..32u16,
        ) {
            let text = symbols.concat();
            let cell = fit_cell(&text, width);
            assert!(text_width(&cell) <= usize::from(width));
            if text_width(&text) <= usize::from(width) {
                assert_eq!(cell, text);
            } else if width == 0 {
                assert_eq!(cell, "");
            } else {
                let prefix = cell.strip_suffix('…').unwrap();
                assert!(text.starts_with(prefix));
                let rest = &text[prefix.len()..];
                let next = symbols.iter().find(|s| rest.starts_with(**s)).unwrap();
                assert!(text_width(&cell) + text_width(next) > usize::from(width));
            }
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
        app.overlay = Some(Overlay::Help);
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
            "Backups: c Create u Upload p Prune i Show v Verify x Rm",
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
        let effect = input::mouse(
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
            assert_eq!(input::key(&mut app, dismiss), Effect::None);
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
            input::mouse(app, mouse_event(kind, column, row)),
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
            overlay: Some(Overlay::Confirm {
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
            input::key(app, KeyEvent::new(code, KeyModifiers::NONE)),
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
        input::key(app, KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        for ch in text.chars() {
            input::key(app, KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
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

        input::key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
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
        input::key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        type_filter(&mut app, "zzz");
        let empty = screen_text(&render(&mut app, 80, 24, Theme::plain()));
        assert!(empty.contains("No matching services"), "{empty}");
    }

    #[test]
    fn footers_fit_at_minimum_width_and_label_backups_prune_clearly() {
        let mut app = example();
        for (show_backups, focus, filtered) in [
            (false, Pane::Stacks, false),
            (true, Pane::Backups, false),
            (false, Pane::Stacks, true),
            (true, Pane::Backups, true),
        ] {
            app.show_backups = show_backups;
            app.focus = focus;
            app.filter = filtered.then(|| PaneFilter {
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
        assert!(last.contains("p prune"), "{last}");
        assert!(last.contains("i details"), "{last}");
        assert!(last.contains("x rm"), "{last}");
        assert!(last.contains("q quit"), "{last}");
        assert!(!last.contains("d download"), "{last}");
    }

    #[test]
    fn multi_line_backup_summary_errors_stay_on_one_line() {
        use crate::backups::RemoteReport;

        let mut app = example();
        app.show_backups = true;
        app.focus = Pane::Backups;
        app.backups.facts = Some(BackupFacts {
            local_enabled: true,
            folder: None,
            host: None,
            remote_location: None,
            local: Err("local failed\nline two".into()),
            schedule: Err("systemd failed\r\nsecond\x1b[31m line".into()),
        });
        app.backups.last_remote = Some(RemoteReport::for_test(Err(
            "rclone failed\nsecond line".into()
        )));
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
        app.overlay = Some(Overlay::Confirm {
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

    #[test]
    fn draw_sizes_output_pane_focuses_output_border_and_renders_header_counts() {
        let mut app = example();
        app.focus = Pane::Output;
        // Height 30 -> `30 / 3 = 10` (vs `30 % 3 = 0 -> max(8) = 8`).
        let focused = render(&mut app, 90, 30, Theme::color());
        assert_eq!(app.pane_areas.output.bounds.height, 10);
        let out_y = app.pane_areas.output.bounds.y;
        assert_eq!(focused[(0, out_y)].fg, Color::Cyan);
        let text = screen_text(&focused);
        assert!(text.contains("1 stacks · 1 services · 1 running"), "{text}");

        app.focus = Pane::Stacks;
        let unfocused = render(&mut app, 90, 30, Theme::color());
        assert_ne!(unfocused[(0, out_y)].fg, Color::Cyan);
    }
}
