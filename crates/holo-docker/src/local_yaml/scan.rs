//! Line, block, flow, and block-scalar scanning for `local_yaml`.

use super::scalar::{split_key, split_value};
use super::{Map, Refused};

/// A line without its line end, and its line end.
pub(super) struct Line<'a> {
    pub(super) text: &'a str,
    pub(super) end: &'a str,
}

pub(super) struct Doc<'a> {
    pub(super) lines: Vec<Line<'a>>,
    /// The line end of new lines: the file's first one, or LF.
    pub(super) newline: &'a str,
    /// The last line, when it is text of a block scalar that keeps one
    /// line end and the file has no line end after it: a line holo adds
    /// at the end would add a line end to that value.
    pub(super) open_end: Option<usize>,
    /// Each line that ended a block scalar, with the indentation of the
    /// line that opened the scalar.
    pub(super) scalar_ends: Vec<(usize, usize)>,
    /// Lines that belong to a block scalar's literal body.
    in_scalar: Vec<bool>,
}

/// How a block scalar treats the line ends at its end: its header's
/// chomping indicator.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chomp {
    /// `+`: keeps them all.
    Keep,
    /// No indicator: keeps one.
    Clip,
    /// `-`: keeps none.
    Strip,
}

pub(super) const OPEN_END: &str = "a block scalar without a line end at the end of the file";
pub(super) const EXPOSED: &str = "a comment or spaces that would join a block scalar";
#[cfg(test)]
pub(super) const OPEN_QUOTE: &str = "a quoted value over several lines";
#[cfg(not(test))]
const OPEN_QUOTE: &str = "a quoted value over several lines";
#[cfg(test)]
pub(super) const OWN_LINE: &str = "a block scalar that starts on its own line";
#[cfg(not(test))]
const OWN_LINE: &str = "a block scalar that starts on its own line";

/// The characters YAML allows between tokens on a line.
pub(super) const BLANK: [char; 2] = [' ', '\t'];

/// A key line and the lines under it, up to `end`.
#[derive(Clone, Copy)]
pub(super) struct Block {
    pub(super) header: usize,
    pub(super) end: usize,
}

/// One entry of a map.
pub(super) struct Entry {
    pub(super) index: usize,
    pub(super) key: String,
    /// The decoded value of a quoted entry. A plain or empty value is
    /// `None`, because Compose may read it as another type than the string.
    pub(super) value: Option<String>,
    /// The byte offset in the line where the text after the value starts.
    pub(super) suffix: usize,
}

pub(super) struct MapBlock {
    pub(super) block: Block,
    pub(super) entry_indent: Option<usize>,
    pub(super) entries: Vec<Entry>,
}

/// Where the parts that an edit needs are, as far as they exist, and the
/// indentation of each level.
pub(super) struct Found {
    pub(super) services: Option<Block>,
    pub(super) service: Option<Block>,
    pub(super) map: Option<MapBlock>,
    /// The indentation of the service, its keys, and map entries.
    pub(super) indents: [usize; 3],
}

pub(super) fn refuse(index: usize, reason: &'static str) -> Refused {
    Refused {
        line: index + 1,
        reason,
    }
}

impl<'a> Doc<'a> {
    pub(super) fn parse(text: &'a str) -> Result<Self, Refused> {
        if text.starts_with('\u{feff}') {
            return Err(refuse(0, "a byte order mark"));
        }
        let lines: Vec<Line<'a>> = text.split_inclusive('\n').map(split_end).collect();
        // The column of the key or item that opened the block scalar whose
        // body the scan is in, with that line and the chomping. Its body is text, so it
        // is not checked.
        let mut scalar: Option<(usize, usize, Chomp)> = None;
        let mut scalar_ends = Vec::new();
        let mut in_scalar = vec![false; lines.len()];
        // The depth of the flow collections open at the end of a line.
        let mut flow = 0;
        for (index, line) in lines.iter().enumerate() {
            let body = line.text.trim_start_matches(' ');
            let indent = line.text.len() - body.len();
            if let Some((parent, ..)) = scalar {
                if body.trim_start_matches(BLANK).is_empty() || indent > parent {
                    in_scalar[index] = true;
                    continue;
                }
                scalar_ends.push((index, parent));
                scalar = None;
            }
            if let Some(reason) = line_problem(line.text) {
                return Err(refuse(index, reason));
            }
            if open_quote(body.as_bytes(), &mut flow) {
                return Err(refuse(index, OPEN_QUOTE));
            }
            match block_scalar(body) {
                Some(Chomp::Keep) => {
                    return Err(refuse(
                        index,
                        "a block scalar that keeps its trailing lines",
                    ));
                }
                Some(chomp) => {
                    let parent = scalar_parent(body).ok_or(refuse(index, OWN_LINE))?;
                    scalar = Some((indent + parent, index, chomp));
                }
                None => {}
            }
        }
        let newline = match lines.first() {
            Some(line) if line.end == "\r\n" => "\r\n",
            _ => "\n",
        };
        let open_end = open_end(&lines, scalar);
        Ok(Self {
            lines,
            newline,
            open_end,
            scalar_ends,
            in_scalar,
        })
    }

    /// Whether every line under the header of `block` is blank or among
    /// `removed`. A comment counts as content.
    pub(super) fn only_blank(&self, block: Block, removed: &[usize]) -> bool {
        (block.header + 1..block.end)
            .all(|index| removed.contains(&index) || self.lines[index].text.trim().is_empty())
    }

    /// The indentation of a line that holds content, or `None` for a blank
    /// line or a comment.
    pub(super) fn indent(&self, index: usize) -> Option<usize> {
        let text = self.lines[index].text;
        let body = text.trim_start_matches(' ');
        (!body.is_empty() && !body.starts_with('#')).then(|| text.len() - body.len())
    }

    fn body(&self, index: usize) -> &'a str {
        self.lines[index].text.trim_start_matches(' ')
    }

    /// The block of the key line `header`: the lines after it up to the next
    /// content line that is not deeper, except a sequence item at the
    /// header's indentation, which YAML allows as the header's value.
    fn block(&self, header: usize) -> Block {
        let indent = self.indent(header).unwrap_or(0);
        let ends = |index: usize| {
            self.indent(index).is_some_and(|other| {
                other < indent || (other == indent && !is_item(self.body(index)))
            })
        };
        let end = (header + 1..self.lines.len())
            .find(|&index| ends(index))
            .unwrap_or(self.lines.len());
        Block { header, end }
    }

    /// The content lines of `block` at its first content line's
    /// indentation, with that indentation. Refuses a line less deep.
    fn children(&self, block: Block) -> Result<Option<(usize, Vec<usize>)>, Refused> {
        let mut content = (block.header + 1..block.end)
            .filter_map(|index| Some((index, self.indent(index)?)))
            .peekable();
        let Some(&(_, indent)) = content.peek() else {
            return Ok(None);
        };
        let mut children = Vec::new();
        for (index, other) in content {
            if other < indent {
                return Err(refuse(index, "uneven indentation"));
            }
            if other == indent {
                children.push(index);
            }
        }
        Ok(Some((indent, children)))
    }

    /// The one line among `lines` whose key is `key`. Each line must be a
    /// key line, and no key may repeat.
    fn find(&self, lines: &[usize], key: &str) -> Result<Option<usize>, Refused> {
        let mut found = None;
        for &index in lines {
            if is_item(self.body(index)) {
                continue;
            }
            let (name, _) =
                split_key(self.body(index)).ok_or(refuse(index, "a line that is not a key"))?;
            if name == "<<" {
                return Err(refuse(index, "a merge key"));
            }
            if name == key {
                if found.is_some() {
                    return Err(refuse(index, "a repeated key"));
                }
                found = Some(index);
            }
        }
        Ok(found)
    }

    /// The block of the key line `index`, which must hold a block map:
    /// nothing after its colon but a comment, and no list under it. Refuses
    /// a flow map, a tag, an anchor, or a list.
    fn map_value(&self, index: usize) -> Result<Block, Refused> {
        let (_, rest) =
            split_key(self.body(index)).ok_or(refuse(index, "a line that is not a key"))?;
        let rest = rest.trim_start_matches(BLANK);
        if !rest.is_empty() && !rest.starts_with('#') {
            return Err(refuse(index, "a value that is not a block map"));
        }
        let block = self.block(index);
        let first = (block.header + 1..block.end).find(|&line| self.indent(line).is_some());
        match first {
            Some(line) if is_item(self.body(line)) => Err(refuse(line, "a list instead of a map")),
            _ => Ok(block),
        }
    }

    /// Where a new line at `indent` goes in `block`: after its last content
    /// line and after every line deeper than `indent`, such as the lines of
    /// a block scalar that look like comments or hold only spaces, which
    /// can be part of its value, or after its header when it has none.
    pub(super) fn after_last(&self, block: Block, indent: usize) -> usize {
        let belongs = |index: usize| {
            let text = self.lines[index].text;
            let body = text.trim_start_matches(' ');
            self.indent(index).is_some() || text.len() - body.len() > indent
        };
        let last = (block.header..block.end)
            .rev()
            .find(|&index| belongs(index))
            .unwrap_or(block.header);
        last + 1
    }

    fn check_top_level(&self) -> Result<(), Refused> {
        let Some((index, indent)) =
            (0..self.lines.len()).find_map(|index| Some((index, self.indent(index)?)))
        else {
            return Ok(());
        };
        if indent > 0 {
            return Err(refuse(index, "an indented top-level key"));
        }
        if is_item(self.body(index)) {
            return Err(refuse(index, "a list instead of a map"));
        }
        Ok(())
    }

    pub(super) fn locate(&self, service: &str, map: Map) -> Result<Found, Refused> {
        let mut found = Found {
            services: None,
            service: None,
            map: None,
            indents: [2, 4, 6],
        };
        self.check_top_level()?;
        let top: Vec<usize> = (0..self.lines.len())
            .filter(|&index| self.indent(index) == Some(0))
            .collect();
        let Some(header) = self.find(&top, "services")? else {
            return Ok(found);
        };
        let services = self.map_value(header)?;
        found.services = Some(services);
        let Some((indent, children)) = self.children(services)? else {
            return Ok(found);
        };
        found.indents = [indent, indent * 2, indent * 3];
        let Some(header) = self.find(&children, service)? else {
            return Ok(found);
        };
        let block = self.map_value(header)?;
        self.check_service(block)?;
        found.service = Some(block);
        self.locate_map(block, map, &mut found)?;
        Ok(found)
    }

    /// Refuses a merge key, an anchor, an alias, or a tag anywhere in the
    /// service's block.
    fn check_service(&self, block: Block) -> Result<(), Refused> {
        for index in block.header..block.end {
            if self.in_scalar[index] || self.indent(index).is_none() {
                continue;
            }
            if let Some(reason) = content_problem(self.body(index)) {
                return Err(refuse(index, reason));
            }
        }
        Ok(())
    }

    fn locate_map(&self, service: Block, map: Map, found: &mut Found) -> Result<(), Refused> {
        let Some((indent, fields)) = self.children(service)? else {
            return Ok(());
        };
        let step = found.indents[0];
        found.indents[1] = indent;
        found.indents[2] = indent + step;
        let Some(header) = self.find(&fields, map.key())? else {
            return Ok(());
        };
        let map = self.map_block(self.map_value(header)?)?;
        if let Some(indent) = map.entry_indent {
            found.indents[2] = indent;
        }
        found.map = Some(map);
        Ok(())
    }

    fn map_block(&self, block: Block) -> Result<MapBlock, Refused> {
        let mut map = MapBlock {
            block,
            entry_indent: None,
            entries: Vec::new(),
        };
        for index in block.header + 1..block.end {
            let Some(indent) = self.indent(index) else {
                continue;
            };
            if *map.entry_indent.get_or_insert(indent) != indent {
                return Err(refuse(index, "a value over several lines"));
            }
            let entry = self.entry(index)?;
            if map.entries.iter().any(|other| other.key == entry.key) {
                return Err(refuse(index, "a repeated key"));
            }
            map.entries.push(entry);
        }
        Ok(map)
    }

    fn entry(&self, index: usize) -> Result<Entry, Refused> {
        let line = self.lines[index].text;
        let body = self.body(index);
        if body == "-" || body.starts_with("- ") {
            return Err(refuse(index, "a list instead of a map"));
        }
        let (key, rest) = split_key(body).ok_or(refuse(index, "a line that is not a key"))?;
        let (value, offset) = split_value(rest).map_err(|reason| refuse(index, reason))?;
        Ok(Entry {
            index,
            key,
            value,
            suffix: line.len() - rest.len() + offset,
        })
    }
}

/// The last line, when it is a text line of a block scalar that clips and
/// it has no line end. `scalar` is the scalar the scan ended in.
fn open_end(lines: &[Line<'_>], scalar: Option<(usize, usize, Chomp)>) -> Option<usize> {
    let (_, header, chomp) = scalar?;
    let last = lines.len().checked_sub(1)?;
    let line = &lines[last];
    (chomp == Chomp::Clip
        && last > header
        && line.end.is_empty()
        && !line.text.trim_start_matches(BLANK).is_empty())
    .then_some(last)
}

fn split_end(line: &str) -> Line<'_> {
    let text = line.strip_suffix('\n').unwrap_or(line);
    let text = text.strip_suffix('\r').unwrap_or(text);
    Line {
        text,
        end: &line[text.len()..],
    }
}

/// Whether a line's text, without its indentation, is a sequence item.
fn is_item(body: &str) -> bool {
    body == "-" || body.starts_with(['-']) && body[1..].starts_with(BLANK)
}

/// Whether a line, without its indentation, leaves a quoted scalar open at
/// its end. A quote opens a scalar only where a value starts: at the start
/// of the line, after a sequence or key indicator, or in a flow collection.
/// `flow` holds the depth of the flow collections open before the line, and
/// the depth after it on return.
pub(super) fn open_quote(body: &[u8], flow: &mut usize) -> bool {
    let mut start = true;
    let mut prev_blank = true;
    let mut rest = body;
    while let Some((&byte, tail)) = rest.split_first() {
        let blank_after = tail.first().is_none_or(|&next| is_blank(next));
        match byte {
            b' ' | b'\t' => rest = tail,
            b'#' if prev_blank => return false,
            b'"' | b'\'' if start => {
                let Some(after) = after_quoted(tail, byte) else {
                    return true;
                };
                rest = after;
                start = false;
            }
            b'!' | b'&' if start => rest = after_word(tail),
            _ => {
                start = next_start(byte, start, blank_after, flow);
                rest = tail;
            }
        }
        prev_blank = is_blank(byte);
    }
    false
}

fn is_blank(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// The remaining slice after the word that began before `rest`.
fn after_word(rest: &[u8]) -> &[u8] {
    let end = rest
        .iter()
        .position(|&byte| is_blank(byte) || matches!(byte, b',' | b']' | b'}'))
        .unwrap_or(rest.len());
    &rest[end..]
}

/// The remaining slice after a quoted scalar's closing `quote`, or `None`
/// when the line ends before the closing quote.
fn after_quoted(mut rest: &[u8], quote: u8) -> Option<&[u8]> {
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == quote {
            if quote == b'\''
                && let Some(escaped) = tail.strip_prefix(b"'")
            {
                rest = escaped;
                continue;
            }
            return Some(tail);
        }
        rest = if quote == b'"' && byte == b'\\' {
            tail.get(1..).unwrap_or(&[])
        } else {
            tail
        };
    }
    None
}

/// Whether a value may start after `byte`, which is not a blank, a comment
/// or a quote.
fn next_start(byte: u8, start: bool, blank_after: bool, flow: &mut usize) -> bool {
    match byte {
        b'[' | b'{' if start => {
            *flow += 1;
            true
        }
        b']' | b'}' if *flow > 0 => {
            *flow -= 1;
            false
        }
        b',' if *flow > 0 => true,
        b':' => blank_after || *flow > 0,
        b'-' | b'?' => start && blank_after,
        _ => false,
    }
}

/// A problem of any line: a tab in its indentation, or a document marker.
fn line_problem(text: &str) -> Option<&'static str> {
    let body = text.trim_start_matches([' ', '\t']);
    if body.is_empty() {
        return None;
    }
    if text[..text.len() - body.len()].contains('\t') {
        return Some("a tab in the indentation");
    }
    let marker = ["---", "..."].iter().any(|marker| {
        text.strip_prefix(marker)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(BLANK))
    });
    marker.then_some("a document marker")
}

/// Whether a line, without its indentation, opens a block scalar, and if so
/// its chomping. A scalar that keeps its line ends (`+`) would change when
/// holo adds a line after it. A tag or an anchor may come before the
/// header.
fn block_scalar(body: &str) -> Option<Chomp> {
    if body.starts_with('#') {
        return None;
    }
    let mut value = body;
    while is_item(value) {
        value = value[1..].trim_start_matches(BLANK);
    }
    if let Some((_, rest)) = split_key(value) {
        value = rest.trim_start_matches(BLANK);
    }
    while value.starts_with(['!', '&']) {
        let end = value.find(BLANK).unwrap_or(value.len());
        value = value[end..].trim_start_matches(BLANK);
    }
    let head = value.split(BLANK).next()?;
    head.starts_with(['|', '>']).then(|| {
        if head.contains('+') {
            Chomp::Keep
        } else if head.contains('-') {
            Chomp::Strip
        } else {
            Chomp::Clip
        }
    })
}

/// Where, in a line without its indentation, the node that holds a block
/// scalar starts: the key after any sequence items, else the last item's
/// `-`. The scalar's body is the lines deeper than that column, so the next
/// key of a list item ends it. `None` for a header alone on its line, whose
/// body may start at the header's own column.
pub(super) fn scalar_parent(body: &str) -> Option<usize> {
    let mut value = body;
    let mut parent = None;
    while is_item(value) {
        parent = Some(body.len() - value.len());
        value = value[1..].trim_start_matches(BLANK);
    }
    if split_key(value).is_some() {
        parent = Some(body.len() - value.len());
    }
    parent
}

/// A problem of a content line in a service's block.
fn content_problem(body: &str) -> Option<&'static str> {
    let mut body = body;
    while is_item(body) {
        body = body[1..].trim_start_matches(BLANK);
    }
    if body.starts_with(['&', '*', '!']) {
        return Some("an anchor, alias or tag");
    }
    let (key, rest) = split_key(body)?;
    if key == "<<" {
        return Some("a merge key");
    }
    let value = rest.trim_start_matches(BLANK);
    value
        .starts_with(['&', '*', '!'])
        .then_some("an anchor, alias or tag")
}
