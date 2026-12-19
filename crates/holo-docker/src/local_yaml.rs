//! Line-based edits of the `labels` and `environment` maps of one service in
//! a `compose.local.yml`. Every other byte of the file stays as it is.
//!
//! Only a small YAML subset is edited: block maps with spaces for
//! indentation, without merge keys, anchors, aliases or tags around the
//! service, and maps of one-line entries. Anything else is refused before a
//! byte changes. A refusal names a line number and a reason, never the
//! line's text, which may hold a secret.

use std::fmt;

/// The map of a service that an edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Map {
    Labels,
    Environment,
}

impl Map {
    fn key(self) -> &'static str {
        match self {
            Self::Labels => "labels",
            Self::Environment => "environment",
        }
    }
}

/// One change to a map.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Edit<'a> {
    Set {
        map: Map,
        key: &'a str,
        value: &'a str,
    },
    Unset {
        map: Map,
        key: &'a str,
    },
}

impl Edit<'_> {
    fn map(self) -> Map {
        match self {
            Self::Set { map, .. } | Self::Unset { map, .. } => map,
        }
    }
}

/// What an edit did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Applied {
    /// The entry was added or got a new value.
    Set,
    /// The entry already had the value.
    Same,
    /// The entry was removed.
    Removed,
    /// There was no entry to remove.
    NotSet,
}

/// Why a file can't be edited line by line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused {
    /// The line, counted from 1.
    pub(crate) line: usize,
    pub(crate) reason: &'static str,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

/// The file the editor form starts from: comments and the service's key,
/// which Compose accepts as it is.
pub(crate) fn skeleton(service: &str) -> String {
    let comment = service.escape_debug();
    let key = quote(service);
    format!(
        "# Changes to the service {comment} on this host. holo merges this file over\n\
         # compose.yml next to it, and `holo update` never changes it. See \"Local\n\
         # overrides\" in holo's docs/services.md for the merge rules.\n\
         services:\n  {key}:\n    # labels:\n    #   holo.ingress: \"private\"\n\
         \x20   # environment:\n    #   TZ: \"UTC\"\n"
    )
}

/// Applies `edits` in order to the maps of `service` in `text`.
pub(crate) fn apply(
    text: &str,
    service: &str,
    edits: &[Edit<'_>],
) -> Result<(String, Vec<Applied>), Refused> {
    let mut text = text.to_owned();
    let mut applied = Vec::with_capacity(edits.len());
    for edit in edits {
        let (next, result) = apply_one(&text, service, *edit)?;
        text = next;
        applied.push(result);
    }
    Ok((text, applied))
}

fn apply_one(text: &str, service: &str, edit: Edit<'_>) -> Result<(String, Applied), Refused> {
    let doc = Doc::parse(text)?;
    let found = doc.locate(service, edit.map())?;
    match edit {
        Edit::Set { map, key, value } => set(&doc, &found, service, (map, key, value)),
        Edit::Unset { key, .. } => unset(&doc, &found, key),
    }
}

/// A line without its line end, and its line end.
struct Line<'a> {
    text: &'a str,
    end: &'a str,
}

struct Doc<'a> {
    lines: Vec<Line<'a>>,
    /// The line end of new lines: the file's first one, or LF.
    newline: &'a str,
    /// The last line, when it is text of a block scalar that keeps one
    /// line end and the file has no line end after it: a line holo adds
    /// at the end would add a line end to that value.
    open_end: Option<usize>,
    /// Each line that ended a block scalar, with the indentation of the
    /// line that opened the scalar.
    scalar_ends: Vec<(usize, usize)>,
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

const OPEN_END: &str = "a block scalar without a line end at the end of the file";
const EXPOSED: &str = "a comment or spaces that would join a block scalar";
const OPEN_QUOTE: &str = "a quoted value over several lines";
const OWN_LINE: &str = "a block scalar that starts on its own line";

/// A key line and the lines under it, up to `end`.
#[derive(Clone, Copy)]
struct Block {
    header: usize,
    end: usize,
}

/// One entry of a map.
struct Entry {
    index: usize,
    key: String,
    /// The decoded value of a quoted entry. A plain or empty value is
    /// `None`, because Compose may read it as another type than the string.
    value: Option<String>,
    /// The byte offset in the line where the text after the value starts.
    suffix: usize,
}

struct MapBlock {
    block: Block,
    entry_indent: Option<usize>,
    entries: Vec<Entry>,
}

/// Where the parts that an edit needs are, as far as they exist, and the
/// indentation of each level.
struct Found {
    services: Option<Block>,
    service: Option<Block>,
    map: Option<MapBlock>,
    /// The indentation of the service, its keys, and map entries.
    indents: [usize; 3],
}

/// A change to the lines of a [`Doc`].
enum Change {
    Insert(usize, Vec<String>),
    Replace(usize, String),
    Remove(Vec<usize>),
}

fn refuse(index: usize, reason: &'static str) -> Refused {
    Refused {
        line: index + 1,
        reason,
    }
}

impl<'a> Doc<'a> {
    fn parse(text: &'a str) -> Result<Self, Refused> {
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
    fn only_blank(&self, block: Block, removed: &[usize]) -> bool {
        (block.header + 1..block.end)
            .all(|index| removed.contains(&index) || self.lines[index].text.trim().is_empty())
    }

    /// The indentation of a line that holds content, or `None` for a blank
    /// line or a comment.
    fn indent(&self, index: usize) -> Option<usize> {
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
    fn after_last(&self, block: Block, indent: usize) -> usize {
        let belongs = |index: usize| {
            let text = self.lines[index].text;
            let body = text.trim_start_matches(' ');
            self.indent(index).is_some() || text.len() - body.len() > indent
        };
        (block.header + 1..block.end)
            .rev()
            .find(|&index| belongs(index))
            .map_or(block.header + 1, |index| index + 1)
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

    fn locate(&self, service: &str, map: Map) -> Result<Found, Refused> {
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
        for index in block.header + 1..block.end {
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

fn push_lines(out: &mut String, lines: &[String], newline: &str) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(newline);
    }
    for line in lines {
        out.push_str(line);
        out.push_str(newline);
    }
}

/// The characters YAML allows between tokens on a line.
const BLANK: [char; 2] = [' ', '\t'];

/// Whether a line's text, without its indentation, is a sequence item.
fn is_item(body: &str) -> bool {
    body == "-" || body.starts_with(['-']) && body[1..].starts_with(BLANK)
}

/// Whether a line, without its indentation, leaves a quoted scalar open at
/// its end. A quote opens a scalar only where a value starts: at the start
/// of the line, after a sequence or key indicator, or in a flow collection.
/// `flow` holds the depth of the flow collections open before the line, and
/// the depth after it on return.
fn open_quote(body: &[u8], flow: &mut usize) -> bool {
    let mut start = true;
    let mut at = 0;
    while let Some(&byte) = body.get(at) {
        let blank_before = at == 0 || is_blank(body[at - 1]);
        let blank_after = body.get(at + 1).is_none_or(|&next| is_blank(next));
        match byte {
            b' ' | b'\t' => {}
            b'#' if blank_before => return false,
            b'"' | b'\'' if start => match quoted_len(&body[at + 1..], byte) {
                Some(len) => {
                    at += len;
                    start = false;
                }
                None => return true,
            },
            b'!' | b'&' if start => at = skip_word(body, at),
            _ => start = next_start(byte, start, blank_after, flow),
        }
        at += 1;
    }
    false
}

fn is_blank(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// The index of the last byte of the word that starts at `at`.
fn skip_word(body: &[u8], at: usize) -> usize {
    body[at..]
        .iter()
        .position(|&byte| is_blank(byte) || matches!(byte, b',' | b']' | b'}'))
        .map_or(body.len(), |len| at + len)
        - 1
}

/// The length of a quoted scalar's text and its closing `quote`, or `None`
/// when the line ends before the closing quote.
fn quoted_len(rest: &[u8], quote: u8) -> Option<usize> {
    let mut at = 0;
    while let Some(&byte) = rest.get(at) {
        if byte == quote {
            if quote == b'\'' && rest.get(at + 1) == Some(&b'\'') {
                at += 2;
                continue;
            }
            return Some(at + 1);
        }
        at += if quote == b'"' && byte == b'\\' { 2 } else { 1 };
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
fn scalar_parent(body: &str) -> Option<usize> {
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

/// The key of a key line, decoded, and the text after its colon. `None`
/// when the line is not a key line.
fn split_key(body: &str) -> Option<(String, &str)> {
    let (key, rest) = match body.as_bytes().first()? {
        b'"' => {
            let (key, len) = double_quoted(body).ok()?;
            (key, &body[len..])
        }
        b'\'' => {
            let (key, len) = single_quoted(body)?;
            (key, &body[len..])
        }
        b'-' | b'[' | b'{' | b'&' | b'*' | b'!' | b'?' | b'|' | b'>' | b'#' => return None,
        _ => {
            let before_comment = body
                .match_indices('#')
                .map(|(at, _)| at)
                .find(|&at| body[..at].ends_with(BLANK))
                .unwrap_or(body.len());
            let end = body[..before_comment]
                .match_indices(':')
                .map(|(at, _)| at)
                .find(|&at| body[at + 1..].is_empty() || body[at + 1..].starts_with(BLANK))?;
            (body[..end].trim_end_matches(BLANK).to_owned(), &body[end..])
        }
    };
    let rest = rest.trim_start_matches(BLANK).strip_prefix(':')?;
    (rest.is_empty() || rest.starts_with(BLANK)).then_some((key, rest))
}

/// The value after a key's colon, decoded, and the offset in `rest` where
/// the text after the value, such as a comment, starts.
fn split_value(rest: &str) -> Result<(Option<String>, usize), &'static str> {
    let lead = rest.len() - rest.trim_start_matches(BLANK).len();
    let value = &rest[lead..];
    let (decoded, len) = match value.as_bytes().first() {
        None | Some(b'#') => return Ok((None, 0)),
        Some(b'"') => double_quoted(value)?,
        Some(b'\'') => single_quoted(value).ok_or("an unterminated quoted value")?,
        Some(b'|' | b'>') => return Err("a value over several lines"),
        Some(b'{' | b'[') => return Err("a flow collection"),
        Some(b'&' | b'*' | b'!') => return Err("an anchor, alias or tag"),
        Some(_) => {
            // A comment starts at a `#` after a space or a tab.
            let end = value
                .match_indices('#')
                .map(|(at, _)| at)
                .find(|&at| value[..at].ends_with(BLANK))
                .unwrap_or(value.len());
            let plain = value[..end].trim_end_matches(BLANK);
            return Ok((None, lead + plain.len()));
        }
    };
    let after = value[len..].trim_start_matches(BLANK);
    if after.is_empty() || after.starts_with('#') {
        Ok((Some(decoded), lead + len))
    } else {
        Err("text after a quoted value")
    }
}

/// A double-quoted scalar at the start of `text`, decoded, and its length.
fn double_quoted(text: &str) -> Result<(String, usize), &'static str> {
    let mut decoded = String::new();
    let mut chars = text.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((decoded, at + 1)),
            '\\' => {
                let (_, escaped) = chars.next().ok_or("an unterminated quoted value")?;
                decoded.push(unescape(escaped, &mut chars)?);
            }
            _ => decoded.push(c),
        }
    }
    Err("an unterminated quoted value")
}

/// The character of the escape `\\<escaped>` in a double-quoted scalar,
/// reading the hex digits of `\\x`, `\\u` and `\\U` from `chars`.
fn unescape(
    escaped: char,
    chars: &mut impl Iterator<Item = (usize, char)>,
) -> Result<char, &'static str> {
    const UNREADABLE: &str = "an escape that holo can't read";
    let digits = match escaped {
        'x' => 2,
        'u' => 4,
        'U' => 8,
        _ => {
            return Ok(match escaped {
                '0' => '\0',
                'a' => '\u{7}',
                'b' => '\u{8}',
                't' | '\t' => '\t',
                'n' => '\n',
                'v' => '\u{b}',
                'f' => '\u{c}',
                'r' => '\r',
                'e' => '\u{1b}',
                'N' => '\u{85}',
                '_' => '\u{a0}',
                'L' => '\u{2028}',
                'P' => '\u{2029}',
                ' ' | '"' | '/' | '\\' => escaped,
                _ => return Err(UNREADABLE),
            });
        }
    };
    let hex: String = chars.take(digits).map(|(_, c)| c).collect();
    let code = (hex.len() == digits && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(&hex, 16).ok())
        .flatten()
        .ok_or(UNREADABLE)?;
    char::from_u32(code).ok_or(UNREADABLE)
}

/// A single-quoted scalar at the start of `text`, decoded, and its length.
fn single_quoted(text: &str) -> Option<(String, usize)> {
    let mut decoded = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c != '\'' {
            decoded.push(c);
        } else if chars.next_if(|&(_, next)| next == '\'').is_some() {
            decoded.push('\'');
        } else {
            return Some((decoded, at + 1));
        }
    }
    None
}

/// `text` as a double-quoted YAML scalar.
pub(crate) fn quote(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn entry_line(indent: usize, key: &str, value: &str) -> String {
    format!("{}{}: {}", " ".repeat(indent), quote(key), quote(value))
}

fn set(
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

fn unset(doc: &Doc<'_>, found: &Found, key: &str) -> Result<(String, Applied), Refused> {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys of a map of `service` in `text`, each with its value when
    /// it is quoted. A plain value is `None`, as Compose may read another
    /// type.
    fn entries(
        text: &str,
        service: &str,
        map: Map,
    ) -> Result<Vec<(String, Option<String>)>, Refused> {
        let doc = Doc::parse(text)?;
        let found = doc.locate(service, map)?;
        Ok(found.map.map_or_default(|block| {
            block
                .entries
                .into_iter()
                .map(|entry| (entry.key, entry.value))
                .collect()
        }))
    }

    #[test]
    fn lists_the_entries_of_a_map() {
        let text = "services:\n  web:\n    labels:\n      a.b: \"x\"\n      c: plain\n";
        assert_eq!(
            entries(text, "web", Map::Labels).unwrap(),
            [
                ("a.b".to_owned(), Some("x".to_owned())),
                ("c".to_owned(), None)
            ]
        );
        assert_eq!(entries(text, "db", Map::Labels).unwrap(), []);
        assert_eq!(entries("", "web", Map::Labels).unwrap(), []);
        assert!(entries("services:\n  web: &a\n", "web", Map::Labels).is_err());
    }

    fn label<'a>(key: &'a str, value: &'a str) -> Edit<'a> {
        Edit::Set {
            map: Map::Labels,
            key,
            value,
        }
    }

    fn unset_label(key: &str) -> Edit<'_> {
        Edit::Unset {
            map: Map::Labels,
            key,
        }
    }

    fn edit(text: &str, edits: &[Edit<'_>]) -> String {
        apply(text, "web", edits).unwrap().0
    }

    fn refused(text: &str) -> Refused {
        apply(text, "web", &[label("b", "2")]).unwrap_err()
    }

    #[test]
    fn refuses_an_unset_that_joins_a_comment_to_a_block_scalar() {
        let unset = |text: &str| apply(text, "web", &[unset_label("a")]);
        let comment = "services:\n  web:\n    command: |-\n      alpha\n    labels:\n      # why this label\n      a: \"1\"\n";
        assert_eq!(unset(comment).unwrap_err(), refuse(5, EXPOSED));
        let spaces = format!(
            "services:\n  web:\n    command: |-\n      alpha\n    labels:\n{}\n      a: \"1\"\n",
            " ".repeat(8)
        );
        assert_eq!(unset(&spaces).unwrap_err(), refuse(5, EXPOSED));
        // The scalar is in the service above, and the header of the
        // emptied service goes too.
        let above = format!(
            "services:\n  db:\n    command: |-\n      alpha\n  web:\n    labels:\n      a: \"1\"\n{}\n",
            " ".repeat(8)
        );
        assert_eq!(unset(&above).unwrap_err(), refuse(7, EXPOSED));

        // No scalar above, a comment no deeper than the scalar's key, and
        // a map that keeps another entry stay allowed.
        let plain =
            "services:\n  web:\n    image: \"x\"\n    labels:\n      # why\n      a: \"1\"\n";
        assert!(unset(plain).is_ok());
        let shallow = "services:\n  web:\n    command: |-\n      alpha\n    labels:\n    # why\n      a: \"1\"\n";
        assert!(unset(shallow).is_ok());
        let kept = "services:\n  web:\n    command: |-\n      alpha\n    labels:\n      # why\n      a: \"1\"\n      b: \"2\"\n";
        assert!(unset(kept).is_ok());
    }

    #[test]
    fn keeps_a_line_of_spaces_at_the_end_of_a_block_scalar() {
        let spaces = " ".repeat(10);
        // A new map in the service, a new service, and the end of a file
        // without a line end: the line of spaces stays in the scalar.
        let own = format!(
            "services:\n  web:\n    environment:\n      TOKEN: |-\n        alpha\n{spaces}\n"
        );
        assert_eq!(
            edit(&own, &[label("x", "y")]),
            format!("{own}    labels:\n      \"x\": \"y\"\n")
        );
        let other = own.replace("web", "db");
        assert_eq!(
            edit(&other, &[label("x", "y")]),
            format!("{other}  \"web\":\n    labels:\n      \"x\": \"y\"\n")
        );
        let open = own.trim_end_matches('\n');
        assert!(edit(open, &[label("x", "y")]).starts_with(&format!("{open}\n    labels:")));
    }

    #[test]
    fn refuses_to_add_lines_after_a_scalar_without_a_line_end() {
        let open = |header: &str| {
            format!("services:\n  db:\n    environment:\n      TOKEN: {header}\n        demo")
        };
        for header in ["|", ">"] {
            let refused = refused(&open(header));
            assert_eq!((refused.line, refused.reason), (5, OPEN_END));
        }

        // A scalar that strips its line ends, a file with its last line
        // end, and a change before the end keep the value.
        assert!(edit(&open("|-"), &[label("b", "2")]).contains("TOKEN: |-\n        demo\n"));
        assert!(edit(&format!("{}\n", open("|")), &[label("b", "2")]).ends_with(": \"2\"\n"));
        let earlier = "services:\n  web:\n    labels:\n      a: \"1\"\n    environment:\n      TOKEN: |\n        demo";
        let changed = edit(earlier, &[label("a", "2")]);
        assert!(changed.ends_with("TOKEN: |\n        demo"), "{changed}");
    }

    #[test]
    fn sets_a_label_in_an_empty_file() {
        assert_eq!(
            edit("", &[label("holo.ingress", "private")]),
            "services:\n  \"web\":\n    labels:\n      \"holo.ingress\": \"private\"\n"
        );
    }

    #[test]
    fn sets_a_label_in_the_skeleton() {
        let skeleton = skeleton("web");
        let edited = edit(&skeleton, &[label("a", "1")]);
        assert_eq!(
            edited,
            skeleton.replacen(
                "  \"web\":\n",
                "  \"web\":\n    labels:\n      \"a\": \"1\"\n",
                1
            )
        );
    }

    #[test]
    fn the_skeleton_of_an_odd_service_name_stays_editable() {
        for service in ["web\"1", "a\\b", "line\nfeed"] {
            let text = skeleton(service);
            assert_eq!(text.lines().count(), skeleton("web").lines().count());
            let (edited, _) = apply(&text, service, &[label("a", "1")]).unwrap();
            assert_eq!(
                entries(&edited, service, Map::Labels).unwrap(),
                [("a".to_owned(), Some("1".to_owned()))]
            );
        }
    }

    #[test]
    fn adds_services_after_other_keys_and_a_missing_line_end() {
        assert_eq!(
            edit("x-note: \"kept\"", &[label("a", "1")]),
            "x-note: \"kept\"\nservices:\n  \"web\":\n    labels:\n      \"a\": \"1\"\n"
        );
    }

    #[test]
    fn adds_the_service_after_the_last_one() {
        let text = "services:\n  db:\n    image: \"x\"\n\n# end\n";
        assert_eq!(
            edit(text, &[label("a", "1")]),
            "services:\n  db:\n    image: \"x\"\n  \"web\":\n    labels:\n      \"a\": \"1\"\n\n# end\n"
        );
    }

    #[test]
    fn adds_the_map_at_the_end_of_the_service() {
        let text = "services:\n  web:\n    image: \"x\"\n    command: |\n      echo hi\n  # next\n  db: {}\n";
        assert_eq!(
            edit(text, &[label("a", "1")]),
            "services:\n  web:\n    image: \"x\"\n    command: |\n      echo hi\n    labels:\n      \"a\": \"1\"\n  # next\n  db: {}\n"
        );
    }

    #[test]
    fn replaces_a_value_in_place_and_keeps_its_comment() {
        let text = "services:\n  web:\n    labels:\n      a: \"1\" # why\n      'b': 'it''s' # two\n      c: plain # three\n";
        let edited = edit(text, &[label("a", "2"), label("b", "3"), label("c", "4")]);
        assert_eq!(
            edited,
            "services:\n  web:\n    labels:\n      \"a\": \"2\" # why\n      \"b\": \"3\" # two\n      \"c\": \"4\" # three\n"
        );
    }

    #[test]
    fn appends_after_the_last_entry_before_comments() {
        let text = "# top\nservices:\n  \"web\":\n    labels:\n      a: \"1\"\n      # after\n\n    image: \"x\"\n";
        assert_eq!(
            edit(text, &[label("b", "2")]),
            "# top\nservices:\n  \"web\":\n    labels:\n      a: \"1\"\n      \"b\": \"2\"\n      # after\n\n    image: \"x\"\n"
        );
    }

    #[test]
    fn keeps_other_services_and_block_scalars_byte_for_byte() {
        let text = "services:\n  db:\n    command: >\n      --a\n      --b\n  web:\n    environment:\n      TZ: UTC\n";
        let edited = apply(
            text,
            "web",
            &[Edit::Set {
                map: Map::Environment,
                key: "A",
                value: "b",
            }],
        )
        .unwrap()
        .0;
        assert!(edited.starts_with("services:\n  db:\n    command: >\n      --a\n      --b\n"));
        assert!(edited.ends_with("      TZ: UTC\n      \"A\": \"b\"\n"));
    }

    #[test]
    fn uses_the_step_the_file_uses() {
        let text = "services:\n    web:\n        image: \"x\"\n";
        assert_eq!(
            edit(text, &[label("a", "1")]),
            "services:\n    web:\n        image: \"x\"\n        labels:\n            \"a\": \"1\"\n"
        );
    }

    #[test]
    fn matches_quoted_and_plain_keys() {
        let text = "services:\n  'web':\n    labels:\n      \"a.b\": 'x'\n";
        let (edited, applied) = apply(text, "web", &[label("a.b", "x")]).unwrap();
        assert_eq!((edited.as_str(), applied), (text, vec![Applied::Same]));
    }

    #[test]
    fn quotes_keys_that_look_like_numbers() {
        assert!(edit("", &[label("001", "x")]).contains("      \"001\": \"x\"\n"));
    }

    #[test]
    fn removes_an_entry_and_an_emptied_map() {
        let text =
            "services:\n  web:\n    labels:\n      # note\n      a: \"1\"\n    image: \"x\"\n";
        let (edited, applied) = apply(text, "web", &[unset_label("a")]).unwrap();
        assert_eq!(
            edited,
            "services:\n  web:\n      # note\n    image: \"x\"\n"
        );
        assert_eq!(applied, vec![Applied::Removed]);

        let text = "services:\n  web:\n    labels:\n      a: \"1\"\n      b: \"2\"\n";
        assert_eq!(
            edit(text, &[unset_label("a")]),
            "services:\n  web:\n    labels:\n      b: \"2\"\n"
        );
    }

    #[test]
    fn removes_a_service_and_services_left_empty() {
        let unset = |text: &str| edit(text, &[unset_label("a")]);
        // The last entry of the only service leaves nothing but blank lines.
        assert_eq!(
            unset("services:\n  web:\n    labels:\n      a: \"1\"\n\n"),
            "\n"
        );
        // Another service stays, and so does `services`.
        assert_eq!(
            unset("services:\n  db:\n    image: \"x\"\n  web:\n    labels:\n      a: \"1\"\n"),
            "services:\n  db:\n    image: \"x\"\n"
        );
        // Another key of the service, or a comment under it, keeps it.
        for kept in ["    image: \"x\"\n", "    # mine\n"] {
            let text = format!("services:\n  web:\n{kept}    labels:\n      a: \"1\"\n");
            assert_eq!(unset(&text), format!("services:\n  web:\n{kept}"));
        }
        // A top-level key besides `services` stays.
        assert_eq!(
            unset("x-note: \"kept\"\nservices:\n  web:\n    labels:\n      a: \"1\"\n"),
            "x-note: \"kept\"\n"
        );
        // The editor's skeleton keeps its service, with its comments.
        let skeleton = skeleton("web");
        let set = edit(&skeleton, &[label("a", "1")]);
        assert_eq!(unset(&set), skeleton);
        // Variables of the service keep it.
        let text =
            "services:\n  web:\n    labels:\n      a: \"1\"\n    environment:\n      TZ: \"UTC\"\n";
        assert_eq!(
            unset(text),
            "services:\n  web:\n    environment:\n      TZ: \"UTC\"\n"
        );
    }

    #[test]
    fn removing_a_missing_key_changes_nothing() {
        for text in ["", "services:\n  web:\n    labels:\n      a: \"1\"\n"] {
            let (edited, applied) = apply(text, "web", &[unset_label("b")]).unwrap();
            assert_eq!((edited.as_str(), applied), (text, vec![Applied::NotSet]));
        }
    }

    #[test]
    fn escapes_values() {
        assert_eq!(quote("say \"hi\"\\\n${A}"), "\"say \\\"hi\\\"\\\\\\n${A}\"");
        assert_eq!(quote("\u{7}"), "\"\\u0007\"");
        let edited = edit("", &[label("note", "say \"hi\"")]);
        let again = apply(&edited, "web", &[label("note", "say \"hi\"")]).unwrap();
        assert_eq!(again.1, vec![Applied::Same]);
    }

    #[test]
    fn keeps_crlf_line_ends() {
        let text = "services:\r\n  web:\r\n    labels:\r\n      a: \"1\"\r\n";
        assert_eq!(
            edit(text, &[label("a", "2")]),
            "services:\r\n  web:\r\n    labels:\r\n      \"a\": \"2\"\r\n"
        );
    }

    #[test]
    fn keeps_comment_like_lines_inside_a_block_scalar() {
        let text = "services:\n  web:\n    command: |\n      echo hi\n      # still the command\n  # next\n";
        assert_eq!(
            edit(text, &[label("a", "1")]),
            "services:\n  web:\n    command: |\n      echo hi\n      # still the command\n    labels:\n      \"a\": \"1\"\n  # next\n"
        );
    }

    #[test]
    fn reads_a_keep_indicator_inside_a_scalar_as_text() {
        let text = "services:\n  db:\n    command: |\n      line: |+\n  web:\n    image: \"x\"\n";
        assert!(edit(text, &[label("a", "1")]).ends_with("    labels:\n      \"a\": \"1\"\n"));
    }

    #[test]
    fn a_plain_or_empty_value_is_rewritten_as_a_string() {
        for text in [
            "services:\n  web:\n    environment:\n      A: 001\n",
            "services:\n  web:\n    environment:\n      A:\n",
        ] {
            let value = if text.contains("001") { "001" } else { "" };
            let edit = Edit::Set {
                map: Map::Environment,
                key: "A",
                value,
            };
            let (edited, applied) = apply(text, "web", &[edit]).unwrap();
            assert_eq!(applied, vec![Applied::Set], "{text}");
            assert!(
                edited.ends_with(&format!("      \"A\": \"{value}\"\n")),
                "{edited}"
            );
        }
    }

    #[test]
    fn reads_every_escape_it_writes() {
        let value = "bell\u{7} line\u{2028} \"q\" \\ tab\t";
        let once = edit("", &[label("a", value)]);
        let (again, applied) = apply(&once, "web", &[label("a", value)]).unwrap();
        assert_eq!((again, applied), (once, vec![Applied::Same]));

        let text = "services:\n  web:\n    labels:\n      \"\\u0041\": \"1\"\n";
        let (edited, applied) = apply(text, "web", &[unset_label("A")]).unwrap();
        assert_eq!(applied, vec![Applied::Removed]);
        assert_eq!(edited, "");
    }

    #[test]
    fn keeps_tabs_before_a_comment_and_crlf_on_new_lines() {
        let text = "services:\n  web:\n    labels:\n      a: x\t# keep\n";
        assert_eq!(
            edit(text, &[label("a", "y")]),
            "services:\n  web:\n    labels:\n      \"a\": \"y\"\t# keep\n"
        );
        let text = "services:\r\n  web:\r\n    labels:\r\n      a: \"1\"\r\n";
        assert_eq!(
            edit(text, &[label("b", "2")]),
            "services:\r\n  web:\r\n    labels:\r\n      a: \"1\"\r\n      \"b\": \"2\"\r\n"
        );
    }

    #[test]
    fn steps_over_a_list_written_at_its_key() {
        let text = "include:\n- other.yml\nservices:\n  web:\n    command:\n    - echo\n    image: \"x\"\n";
        assert_eq!(
            edit(text, &[label("a", "1")]),
            format!("{text}    labels:\n      \"a\": \"1\"\n")
        );
    }

    #[test]
    fn refuses_a_quoted_value_over_several_lines() {
        for (text, line) in [
            (
                "services:\n  web:\n    environment:\n      TEXT: 'first\n    #second'\n",
                4,
            ),
            (
                "services:\n  web:\n    environment:\n      TEXT: \"first\n    #second\"\n",
                4,
            ),
            ("services:\n  web:\n    command: 'sh -c\n    #x'\n", 3),
            (
                "services:\n  db:\n    command: \"a\n    #b\"\n  web:\n    image: \"x\"\n",
                3,
            ),
            ("services:\n  web:\n    command: [\"a\", 'b\n    #c']\n", 3),
            (
                "services:\n  web:\n    environment:\n      TEXT: !!str 'first\n    #x'\n",
                4,
            ),
            (
                "services:\n  web:\n    command:\n      - 'a\n      #b'\n",
                4,
            ),
            (
                "services:\n  web:\n    environment:\n      ? 'A\n      #B'\n      : x\n",
                4,
            ),
        ] {
            assert_eq!(refused(text), refuse(line - 1, OPEN_QUOTE), "{text}");
        }
        // Quotes that close on their line, or that sit inside a plain value
        // or a comment, are no reason to refuse.
        for text in [
            "services:\n  web:\n    environment:\n      A: don't\n",
            "services:\n  web:\n    environment:\n      B: \"x\" # 'c\n",
            "services:\n  web:\n    environment:\n      C: 'it''s'\n      D: \"a\\\"b\"\n",
            "services:\n  web:\n    environment:\n      \"E\": 'x'\n",
            "services:\n  web:\n    command: sh -c 'echo\n      hi'\n",
            "services:\n  web:\n    command: [\"a\", 'b, c', \"d\"]\n",
        ] {
            assert!(apply(text, "web", &[label("b", "2")]).is_ok(), "{text}");
        }
    }

    #[test]
    fn refuses_a_byte_order_mark_and_an_indented_top_level() {
        let bom = "\u{feff}services:\n  web:\n    labels:\n      a: \"1\"\n";
        let indented = "  services:\n    web:\n      labels:\n        a: \"1\"\n";
        for text in [bom, indented] {
            for edit in [label("b", "2"), unset_label("a")] {
                let reason = apply(text, "web", &[edit]).unwrap_err().reason;
                assert!(
                    ["a byte order mark", "an indented top-level key"].contains(&reason),
                    "{reason}"
                );
            }
        }
        assert_eq!(refused(bom), refuse(0, "a byte order mark"));
        let after_comment = "# notes\n  services: {}\n";
        assert_eq!(
            refused(after_comment),
            refuse(1, "an indented top-level key")
        );
    }

    #[test]
    fn ends_a_list_item_scalar_at_its_key() {
        for (body, parent) in [
            ("key: |", Some(0)),
            ("- |", Some(0)),
            ("- - |", Some(2)),
            ("- key: |", Some(2)),
            ("- - key: |", Some(4)),
            ("|", None),
            (">-", None),
            ("!!str |", None),
            ("&a |", None),
        ] {
            assert_eq!(scalar_parent(body), parent, "{body}");
        }
        let hook = "services:\n  db:\n    post_start:\n      - command: |-\n          echo hi\n        environment:\n          TOKEN: |\n            demo";
        assert_eq!(
            apply(hook, "web", &[label("a", "b")]).unwrap_err(),
            refuse(7, OPEN_END)
        );
        assert!(apply(&format!("{hook}\n"), "web", &[label("a", "b")]).is_ok());
        let keep = "services:\n  db:\n    post_start:\n      - command: |-\n          echo hi\n        user: |+\n          x\n  web:\n    image: \"x\"\n";
        assert_eq!(
            refused(keep),
            refuse(5, "a block scalar that keeps its trailing lines")
        );
        let quote = "services:\n  db:\n    post_start:\n      - command: |-\n          echo hi\n        user: 'x\n          y'\n  web:\n    image: \"x\"\n";
        assert_eq!(refused(quote), refuse(5, OPEN_QUOTE));
        // Scalars of nested items and their bodies stay text.
        let items =
            "services:\n  db:\n    command:\n      - - |\n          'x\n  web:\n    image: \"x\"\n";
        assert!(apply(items, "web", &[label("a", "b")]).is_ok());
    }

    #[test]
    fn refuses_a_block_scalar_header_on_its_own_line() {
        let own = "services:\n  db:\n    environment:\n      TOKEN:\n        |\n        demo";
        for text in [own.to_owned(), format!("{own}\n")] {
            assert_eq!(refused(&text), refuse(4, OWN_LINE), "{text}");
        }
        let key = "services:\n  db:\n    environment:\n      TOKEN: |\n        demo";
        assert_eq!(refused(key), refuse(4, OPEN_END));
    }

    #[test]
    fn a_comment_joins_a_list_item_scalar_only_deeper_than_its_key() {
        // A comment deeper than the item's key would join the scalar; one
        // between the `-` and the key would not.
        let unset = |comment: &str| {
            let text = format!(
                "services:\n  web:\n    post_start:\n      - command: |-\n          echo hi\n    labels:\n{comment}\n      a: \"1\"\n"
            );
            apply(&text, "web", &[unset_label("a")]).map(|_| ())
        };
        assert_eq!(unset("         # deeper"), Err(refuse(6, EXPOSED)));
        assert_eq!(unset("       # between"), Ok(()));
    }

    #[test]
    fn refuses_what_it_cannot_edit() {
        let cases = [
            (
                "services:\n  web:\n    labels:\n      - a=1\n",
                4,
                "a list instead of a map",
            ),
            (
                "services:\n  web:\n    labels: {a: \"1\"}\n",
                3,
                "a value that is not a block map",
            ),
            (
                "services:\n  web:\n    labels: !reset {}\n",
                3,
                "an anchor, alias or tag",
            ),
            ("services:\n  web:\n    <<: *defaults\n", 3, "a merge key"),
            (
                "services:\n  web: &web\n    image: x\n",
                2,
                "a value that is not a block map",
            ),
            (
                "services:\n  web:\n    labels:\n      a: *x\n",
                4,
                "an anchor, alias or tag",
            ),
            (
                "services:\n  web:\n    labels:\n      a: |\n        x\n",
                4,
                "a value over several lines",
            ),
            (
                "services:\n  web:\n    labels:\n      a: \"x\n",
                4,
                OPEN_QUOTE,
            ),
            (
                "services:\n  web:\n    labels:\n      a: x\n        y\n",
                5,
                "a value over several lines",
            ),
            (
                "services:\n  web:\n    labels:\n      a: x\n      a: y\n",
                5,
                "a repeated key",
            ),
            (
                "services:\n  web:\n    labels:\n\t a: x\n",
                4,
                "a tab in the indentation",
            ),
            (
                "services:\n  web: {}\n---\nservices: {}\n",
                3,
                "a document marker",
            ),
            (
                "services:\n  web:\n    command: |+\n      x\n",
                3,
                "a block scalar that keeps its trailing lines",
            ),
            ("services: {}\n", 1, "a value that is not a block map"),
            ("services:\n  web:\n  web:\n", 3, "a repeated key"),
            (
                "services:\n  web:\n    labels:\n    - a=1\n",
                4,
                "a list instead of a map",
            ),
            (
                "services:\n  db:\n    command: |+\n      x\n\n",
                3,
                "a block scalar that keeps its trailing lines",
            ),
            (
                "services:\n  web:\n    labels:\n      a: \"\\q\"\n",
                4,
                "an escape that holo can't read",
            ),
            (
                "services:\n  web:\n    labels:\n      a: \"\\u+041\"\n",
                4,
                "an escape that holo can't read",
            ),
            (
                "services:\n  db:\n    environment:\n      TEXT: !!str |+\n        x\n\n",
                4,
                "a block scalar that keeps its trailing lines",
            ),
        ];
        for (text, line, reason) in cases {
            assert_eq!(refused(text), Refused { line, reason }, "{text}");
        }
    }

    #[test]
    fn a_refusal_never_holds_the_line() {
        let err = refused("services:\n  web:\n    labels: \"s3cret\" !x\n");
        assert!(!err.to_string().contains("s3cret"), "{err}");
    }

    #[test]
    fn block_scalar_body_anchor_and_tag_tokens_are_literal() {
        let text = "\
services:
  web:
    command: |
      &foo
      !bar
      <<: *baz
";
        let (out, applied) = apply(
            text,
            "web",
            &[Edit::Set {
                map: Map::Labels,
                key: "a",
                value: "1",
            }],
        )
        .unwrap();
        assert_eq!(applied, [Applied::Set]);
        assert!(out.starts_with(text), "{out}");
        assert!(out.contains("    labels:\n      \"a\": \"1\"\n"), "{out}");
    }

    #[test]
    fn flow_word_separators_preserve_flow_depth() {
        for (line, expect_open, expect_flow) in [
            (&b"x: [!tag,\"ok\"]"[..], false, 0),
            (&b"x: [!tag,\"unterminated]"[..], true, 1),
            (&b"x: {a: &anchor}"[..], false, 0),
        ] {
            let mut flow = 0;
            assert_eq!(open_quote(line, &mut flow), expect_open);
            assert_eq!(flow, expect_flow);
        }
    }

    #[test]
    fn plain_split_key_ignores_colons_inside_comments() {
        assert_eq!(split_key("KEY # note: keep"), None);
        assert_eq!(
            split_key("a#b: 1 # note: keep"),
            Some(("a#b".to_owned(), " 1 # note: keep"))
        );

        let text = "\
services:
  web:
    command: [echo, \"hi\"]
    entrypoint:
      - KEY # note: keep
";
        let (out, applied) = apply(
            text,
            "web",
            &[Edit::Set {
                map: Map::Labels,
                key: "a",
                value: "1",
            }],
        )
        .unwrap();
        assert_eq!(applied, [Applied::Set]);
        assert!(out.contains("      - KEY # note: keep\n"), "{out}");
        assert!(out.contains("    labels:\n      \"a\": \"1\"\n"), "{out}");
    }

    #[test]
    fn top_level_sequence_is_refused() {
        assert_eq!(
            refused("- services:\n    web: {}\n"),
            Refused {
                line: 1,
                reason: "a list instead of a map",
            }
        );
        assert_eq!(
            refused("# comment\n- a\n"),
            Refused {
                line: 2,
                reason: "a list instead of a map",
            }
        );
    }
}
