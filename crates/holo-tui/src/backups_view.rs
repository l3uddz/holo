//! Backups summary and runs table pane for `holo tui`.

use holo_backup::overview::{ScheduleStatus, size};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, Pane, PaneArea};
use crate::backups::{Backups, RunRow};
use crate::refresh::BackupFacts;
use crate::screen::{filter_title, fit_cell, one_line};
use crate::theme::Theme;

pub(crate) fn draw_backups(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut App,
    theme: Theme,
) -> PaneArea {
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
    if !facts.local_enabled {
        return Ok("disabled (backup_keep_local = 0)".into());
    }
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
    // Leave room for a 16-char timestamp and one cell between columns.
    let widths = [
        18,
        10,
        4,
        area.width.saturating_sub(18 + 10 + 4 + 6 + 4).min(14),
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use holo_backup::overview::{LocalRun, LocalRunState, RemoteList};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use super::*;
    use crate::app::PaneFilter;
    use crate::backups::RemoteReport;

    fn render_pane(
        app: &mut App,
        width: u16,
        height: u16,
        theme: Theme,
    ) -> (ratatui::buffer::Buffer, PaneArea) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut area_out = PaneArea::default();
        terminal
            .draw(|frame| {
                area_out = draw_backups(frame, frame.area(), app, theme);
            })
            .unwrap();
        (terminal.backend().buffer().clone(), area_out)
    }

    fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn sample_backups_app() -> App {
        let mut app = App {
            backups: Backups::new(|| Ok(None)),
            show_backups: true,
            focus: Pane::Backups,
            ..App::default()
        };
        let facts = BackupFacts {
            local_enabled: true,
            folder: Some(PathBuf::from("/srv/backups/repo")),
            host: Some("host-a".into()),
            remote_location: Some("r2:bucket/host-a".into()),
            local: Ok(vec![LocalRun {
                name: "20261201T030000Z".into(),
                state: LocalRunState::Complete,
                apps: 2,
                bytes: 100 * 1024 * 1024,
                modes: "snapshot".into(),
            }]),
            schedule: Ok(ScheduleStatus::Off),
        };
        app.backups.refresh(facts, None, false);
        app
    }

    #[test]
    fn draw_backups_tracks_focus_remote_age_and_table_width() {
        let mut app = sample_backups_app();
        let mut report = RemoteReport::for_test(Ok(Some(RemoteList {
            location: "r2:bucket/host-a".into(),
            runs: Vec::new(),
        })));
        report.at = Instant::now()
            .checked_sub(Duration::from_secs(125))
            .unwrap();
        app.backups.last_remote = Some(report);

        // Width 52 -> inner width 50 -> table width 49 -> SIZE column width = 49 - 42 = 7.
        let (focused_buf, area) = render_pane(&mut app, 52, 10, Theme::color());
        assert_eq!(focused_buf[(0, 0)].fg, Color::Cyan);
        assert_eq!(area.content.width, 49);
        let text = buffer_text(&focused_buf);
        assert!(text.contains("listed 2 min ago"), "{text}");
        assert!(text.contains("100.0 …"), "{text}");
        let where_header: String = (44..49).map(|x| focused_buf[(x, 4)].symbol()).collect();
        assert_eq!(where_header, "WHERE", "{text}");
        assert!(!text.contains("No matching runs"), "{text}");

        app.focus = Pane::Output;
        let (unfocused_buf, _) = render_pane(&mut app, 52, 10, Theme::color());
        assert_ne!(unfocused_buf[(0, 0)].fg, Color::Cyan);
    }

    #[test]
    fn draw_backups_shows_empty_notice_only_for_unmatched_non_empty_filter() {
        let mut app = sample_backups_app();

        app.filter = Some(PaneFilter {
            pane: Pane::Backups,
            query: "20261201".into(),
            editing: false,
        });
        let (matched_buf, _) = render_pane(&mut app, 60, 10, Theme::plain());
        assert!(!buffer_text(&matched_buf).contains("No matching runs"));

        app.filter = Some(PaneFilter {
            pane: Pane::Backups,
            query: "zzz".into(),
            editing: false,
        });
        let (unmatched_buf, _) = render_pane(&mut app, 60, 10, Theme::plain());
        assert!(buffer_text(&unmatched_buf).contains("No matching runs"));

        app.backups.rows.clear();
        app.filter = Some(PaneFilter {
            pane: Pane::Backups,
            query: String::new(),
            editing: true,
        });
        let (empty_q_buf, _) = render_pane(&mut app, 60, 10, Theme::plain());
        assert!(!buffer_text(&empty_q_buf).contains("No matching runs"));
    }
}
