//! YAML scalar parsing, escape decoding, and double-quoting for `local_yaml`.

use super::scan::BLANK;

/// The key of a key line, decoded, and the text after its colon. `None`
/// when the line is not a key line.
pub(super) fn split_key(body: &str) -> Option<(String, &str)> {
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
pub(super) fn split_value(rest: &str) -> Result<(Option<String>, usize), &'static str> {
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
