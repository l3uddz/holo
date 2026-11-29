//! Aligned columns on stdout.

use std::fmt::Write as _;
use std::io::{self, Write as _};

use anyhow::{Context as _, Result};

/// Spaces between columns.
const GUTTER: usize = 2;

/// Prints `rows` with every cell but the last of its row padded to the
/// widest such cell of its column.
pub(crate) fn print(rows: &[Vec<String>]) -> Result<()> {
    let text = render(rows);
    io::stdout()
        .lock()
        .write_all(text.as_bytes())
        .context("failed to write to stdout")
}

fn render(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            // A row's last cell is never padded, so it sets no width.
            rows.iter()
                .filter(|row| column + 1 < row.len())
                .filter_map(|row| row.get(column))
                .map(String::len)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            if column + 1 == row.len() {
                text.push_str(cell);
            } else {
                let _ = write!(text, "{cell:<width$}", width = widths[column] + GUTTER);
            }
        }
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_columns() {
        let row = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect();
        let rows = [
            row(&["holo", "0.1.0", "-> 0.1.1"]),
            row(&["backup", "1.2.0", "up to date"]),
            row(&["dns", "broken"]),
        ];
        assert_eq!(
            render(&rows),
            "holo    0.1.0  -> 0.1.1\nbackup  1.2.0  up to date\ndns     broken\n"
        );
        assert_eq!(render(&[]), "");
    }
}
