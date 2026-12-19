//! Line mutations (`set`, `unset`, rendering) for `local_yaml`.

use super::scalar::quote;
use super::scan::{Doc, EXPOSED, Found, OPEN_END, refuse};
use super::{Applied, Map, Refused};

/// A change to the lines of a [`Doc`].
enum Change {
    Insert(usize, Vec<String>),
    Replace(usize, String),
    Remove(Vec<usize>),
}

impl Doc<'_> {
    fn render(&self, change: &Change) -> String {
        let mut out = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            match change {
                Change::Insert(at, new) if *at == index => push_lines(&mut out, new, self.newline),
                Change::Replace(at, text) if *at == index => {
                    out.push_str(text);
                    out.push_str(line.end);
                    continue;
                }
                Change::Remove(lines) if lines.contains(&index) => continue,
                _ => {}
            }
            out.push_str(line.text);
            out.push_str(line.end);
        }
        if let Change::Insert(at, new) = change
            && *at == self.lines.len()
        {
            push_lines(&mut out, new, self.newline);
        }
        out
    }
}

fn push_lines(out: &mut String, lines: &[String], newline: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(newline);
    }
    for line in lines {
        out.push_str(line);
        out.push_str(newline);
    }
}

fn entry_line(indent: usize, key: &str, value: &str) -> String {
    format!("{}{}: {}", " ".repeat(indent), quote(key), quote(value))
}

pub(super) fn set(
    doc: &Doc<'_>,
    found: &Found,
    service: &str,
    edit: (Map, &str, &str),
) -> Result<(String, Applied), Refused> {
    let (map, key, value) = edit;
    let [service_indent, map_indent, entry_indent] = found.indents;
    let entry = entry_line(entry_indent, key, value);
    let map_line = format!("{}{}:", " ".repeat(map_indent), map.key());
    let change = match (found.services, found.service, &found.map) {
        (None, ..) => {
            let service_line = format!("{}{}:", " ".repeat(service_indent), quote(service));
            Change::Insert(
                doc.lines.len(),
                vec!["services:".to_owned(), service_line, map_line, entry],
            )
        }
        (Some(services), None, _) => {
            let service_line = format!("{}{}:", " ".repeat(service_indent), quote(service));
            Change::Insert(
                doc.after_last(services, service_indent),
                vec![service_line, map_line, entry],
            )
        }
        (_, Some(block), None) => {
            Change::Insert(doc.after_last(block, map_indent), vec![map_line, entry])
        }
        (_, _, Some(map)) => match map.entries.iter().find(|entry| entry.key == key) {
            Some(old) if old.value.as_deref() == Some(value) => {
                return Ok((render_same(doc), Applied::Same));
            }
            Some(old) => {
                let suffix = &doc.lines[old.index].text[old.suffix..];
                Change::Replace(old.index, format!("{entry}{suffix}"))
            }
            None => Change::Insert(doc.after_last(map.block, entry_indent), vec![entry]),
        },
    };
    check_open_end(doc, &change)?;
    Ok((doc.render(&change), Applied::Set))
}

/// Refuses lines added at the end of the file after a scalar that would
/// take the line end holo adds before them.
fn check_open_end(doc: &Doc<'_>, change: &Change) -> Result<(), Refused> {
    match (change, doc.open_end) {
        (Change::Insert(at, _), Some(last)) if *at == doc.lines.len() => {
            Err(refuse(last, OPEN_END))
        }
        _ => Ok(()),
    }
}

pub(super) fn unset(doc: &Doc<'_>, found: &Found, key: &str) -> Result<(String, Applied), Refused> {
    let Some(map) = &found.map else {
        return Ok((render_same(doc), Applied::NotSet));
    };
    let Some(entry) = map.entries.iter().find(|entry| entry.key == key) else {
        return Ok((render_same(doc), Applied::NotSet));
    };
    let mut lines = vec![entry.index];
    if map.entries.len() == 1 {
        lines.push(map.block.header);
        // The service, then `services`, go when nothing is left under them.
        for block in [found.service, found.services].into_iter().flatten() {
            if !doc.only_blank(block, &lines) {
                break;
            }
            lines.push(block.header);
        }
    }
    check_exposed(doc, &lines)?;
    Ok((doc.render(&Change::Remove(lines)), Applied::Removed))
}

/// Refuses removing the line that ended a block scalar when a comment or a
/// line of spaces after it, deeper than the scalar's key, would then join
/// the scalar's value.
fn check_exposed(doc: &Doc<'_>, removed: &[usize]) -> Result<(), Refused> {
    for &(end, parent) in doc
        .scalar_ends
        .iter()
        .filter(|(end, _)| removed.contains(end))
    {
        for index in (end + 1..doc.lines.len()).filter(|index| !removed.contains(index)) {
            if doc.indent(index).is_some() {
                break;
            }
            let text = doc.lines[index].text;
            if text.len() - text.trim_start_matches(' ').len() > parent {
                return Err(refuse(index, EXPOSED));
            }
        }
    }
    Ok(())
}

fn render_same(doc: &Doc<'_>) -> String {
    doc.render(&Change::Remove(Vec::new()))
}
