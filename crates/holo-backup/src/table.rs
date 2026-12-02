//! Aligned lines of the run lists of `holo backup ls`.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::manifest::run_seconds;

/// Spaces between columns.
const GUTTER: &str = "  ";

/// Seconds since the Unix epoch now, or 0 if the clock is before it.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The start time of a run in UTC and its age, such as
/// `2026-12-02 15:56 UTC (3h ago)`, or `-` for a name without a time.
pub(crate) fn when(name: &str, now: u64) -> String {
    let stamp = name.strip_suffix(".partial").unwrap_or(name);
    let Some(seconds) = run_seconds(stamp) else {
        return "-".to_owned();
    };
    let field = |from: usize, to: usize| stamp.get(from..to).unwrap_or("??");
    format!(
        "{}-{}-{} {}:{} UTC ({})",
        field(0, 4),
        field(4, 6),
        field(6, 8),
        field(9, 11),
        field(11, 13),
        ago(now.saturating_sub(seconds))
    )
}

fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// Writes the rows with every cell but the last of its row padded to the
/// widest cell of its column.
pub(crate) fn write_rows(out: &mut impl io::Write, rows: &[Vec<String>]) -> io::Result<()> {
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            let width = cell.chars().count();
            match widths.get_mut(column) {
                Some(widest) => *widest = (*widest).max(width),
                None => widths.push(width),
            }
        }
    }
    for row in rows {
        let Some((last, cells)) = row.split_last() else {
            continue;
        };
        for (cell, width) in cells.iter().zip(&widths) {
            write!(out, "{cell:<width$}{GUTTER}")?;
        }
        writeln!(out, "{last}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_shows_the_utc_time_and_age() {
        let start = run_seconds("20261202T155647Z").unwrap();
        for (now, age) in [
            (start - 5, "just now"),
            (start + 59, "just now"),
            (start + 60, "1m ago"),
            (start + 3_599, "59m ago"),
            (start + 3 * 3_600 + 1, "3h ago"),
            (start + 86_400, "1d ago"),
        ] {
            assert_eq!(
                when("20261202T155647Z", now),
                format!("2026-12-02 15:56 UTC ({age})")
            );
        }
        assert_eq!(
            when("20261202T155647Z.partial", start),
            "2026-12-02 15:56 UTC (just now)"
        );
        assert_eq!(when("other", start), "-");
    }

    #[test]
    fn rows_are_padded_except_their_last_cell() {
        let mut out = Vec::new();
        let rows = [
            vec!["a".to_owned(), "long".to_owned(), "x".to_owned()],
            vec!["bbb".to_owned(), "s".to_owned(), "yyyy".to_owned()],
        ];
        write_rows(&mut out, &rows).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "a    long  x\nbbb  s     yyyy\n"
        );
    }
}
