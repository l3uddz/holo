//! Expand the answers into a Compose template, without accessing the host.

use std::io::{self, Write};

use anyhow::{Context as _, Result, anyhow, ensure};
use minijinja::syntax::SyntaxConfig;
use minijinja::value::{Value, ValueKind};
use minijinja::{Environment, ErrorKind, UndefinedBehavior, context, escape_formatter};

use crate::questions::Answers;
use crate::repos::{check_controller, check_no_extends, check_no_include_rendered};

const RENDER_LIMIT: u64 = holo_sys::dir::FILE_LIMIT;
const FUEL: u64 = 1_000_000;
const NAME_START: &str = "[[";
const NAME_END: &str = "]]";
const BLOCK_START: &str = "[%";
const BLOCK_END: &str = "%]";
const TAGS: &str = "if, elif, else, endif, raw and endraw";

fn environment<'a>() -> Result<Environment<'a>> {
    let syntax = SyntaxConfig::builder()
        .variable_delimiters(NAME_START, NAME_END)
        .block_delimiters(BLOCK_START, BLOCK_END)
        .comment_delimiters("[%#", "#%]")
        .build()?;
    let mut env = Environment::empty();
    env.set_syntax(syntax);
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_trim_blocks(true);
    env.set_lstrip_blocks(true);
    env.set_keep_trailing_newline(true);
    env.set_fuel(Some(FUEL));
    env.set_formatter(|out, state, value| {
        if value.kind() == ValueKind::Bool {
            out.write_str(if value.is_true() { "true" } else { "false" })?;
            return Ok(());
        }
        escape_formatter(out, state, value)
    });
    Ok(env)
}

/// Check every block and parse the template before offering it in a listing.
pub(crate) fn validate(source: &str) -> Result<()> {
    let source = checked_source(source)?;
    environment()?
        .template_from_str(&source)
        .map_err(|err| error(&err))?;
    Ok(())
}

/// Render the Compose text of a community template. The caller checks the
/// complete managed file, including its header and answers, before saving it.
pub(crate) fn render(source: &str, name: &str, answers: &Answers) -> Result<String> {
    let rendered = render_raw(source, name, answers)?;
    check_no_include_rendered(&rendered)?;
    check_no_extends(&rendered)?;
    check_controller(&rendered)?;
    Ok(rendered)
}

/// Render the Compose text of a built-in template, reusing the same template
/// syntax and limits without forbidding built-in controller labels.
pub(crate) fn render_builtin(source: &str, name: &str, answers: &Answers) -> Result<String> {
    render_raw(source, name, answers)
}

fn render_raw(source: &str, name: &str, answers: &Answers) -> Result<String> {
    let source = checked_source(source)?;
    let env = environment()?;
    let template = env.template_from_str(&source).map_err(|err| error(&err))?;
    let mut output = Bounded(Vec::new());
    template
        .render_captured_to(
            context!(name => name, ..Value::from_serialize(answers)),
            &mut output,
        )
        .map_err(|err| error(&err))?;
    Ok(String::from_utf8(output.0)?)
}

/// The engine's error with the line in front, as in holo's own errors. The
/// engine gives templates from text the name `<string>`, which says nothing.
fn error(err: &minijinja::Error) -> anyhow::Error {
    let what = match (err.kind(), err.detail()) {
        (ErrorKind::UndefinedError, _) => {
            "it uses a name that has no answer here; put it in a block with the same condition as \
             its question"
                .to_owned()
        }
        (ErrorKind::WriteFailure, _) => "the file would be larger than 1 MiB".to_owned(),
        (kind, Some(detail)) => format!("{kind}: {detail}"),
        (kind, None) => kind.to_string(),
    };
    err.line()
        .map_or_else(|| anyhow!("{what}"), |line| anyhow!("line {line}: {what}"))
}

/// Give each accepted tag its own line without whitespace after the closing
/// delimiter. The engine's `trim_blocks` option consumes the newline only at that spot.
fn checked_source(source: &str) -> Result<String> {
    let mut cleaned = String::with_capacity(source.len());
    let mut raw = false;
    let mut offset = 0;
    for (line_index, line) in source.split_inclusive('\n').enumerate() {
        let tail = &source[offset..];
        offset += line.len();
        let marker = if raw {
            end_raw(line, tail)
        } else {
            find_tag(line, line_index + 1)?
        };
        if let Some(marker) = marker {
            raw = check_tag(line, marker, line_index + 1)? == "raw";
            let (content, ending) = line_parts(line);
            cleaned.push_str(content.trim_ascii_end());
            cleaned.push_str(ending);
        } else {
            cleaned.push_str(line);
        }
    }
    Ok(cleaned)
}

/// Find the first tag of `line` outside a raw block. Each placeholder before
/// it can only hold one name: the engine would read a string or a bracket in
/// one past the end of the line, and the tags there would pass unchecked.
fn find_tag(line: &str, number: usize) -> Result<Option<usize>> {
    let mut rest = line;
    loop {
        let tag = rest.find(BLOCK_START);
        let prefix = tag.map_or(rest, |index| &rest[..=index]);
        let Some(start) = prefix.find(NAME_START) else {
            return Ok(tag.map(|tag| line.len() - rest.len() + tag));
        };
        rest = after_name(&rest[start + NAME_START.len()..]).with_context(|| {
            format!(
                "line {number}: `[[ ]]` must hold one name, on one line; put other text with \
                 `[[` between `[% raw %]` and `[% endraw %]`"
            )
        })?;
    }
}

/// The text after a placeholder, when `text` starts with its name.
fn after_name(text: &str) -> Option<&str> {
    let (name, rest) = text.split_once(NAME_END)?;
    let name = name.trim_ascii();
    let is_name = name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    is_name.then_some(rest)
}

/// Recognize a closing tag even if it uses a whitespace modifier or wraps
/// across lines. The engine would close the raw block there, so the tag must
/// pass the same line check before the engine sees it.
fn end_raw(line: &str, tail: &str) -> Option<usize> {
    line.match_indices(BLOCK_START).find_map(|(index, _)| {
        let tag = &tail[index + BLOCK_START.len()..];
        let tag = tag
            .strip_prefix(['-', '+'])
            .unwrap_or(tag)
            .trim_ascii_start();
        let end = tag.strip_prefix("endraw")?.trim_ascii_start();
        end.strip_prefix(['-', '+'])
            .unwrap_or(end)
            .starts_with(BLOCK_END)
            .then_some(index)
    })
}

fn line_parts(line: &str) -> (&str, &str) {
    for ending in ["\r\n", "\n"] {
        if let Some(content) = line.strip_suffix(ending) {
            return (content, ending);
        }
    }
    (line, "")
}

fn check_tag(line: &str, marker: usize, number: usize) -> Result<&str> {
    let (content, _) = line_parts(line);
    let open = &content[marker + BLOCK_START.len()..];
    ensure!(
        !open.starts_with('#'),
        "line {number}: template tags can only be {TAGS}"
    );
    let end = block_end(open)
        .filter(|&end| open[end + BLOCK_END.len()..].trim_ascii().is_empty())
        .filter(|_| content[..marker].trim_ascii().is_empty())
        .with_context(|| format!("line {number}: a template tag must stand alone on one line"))?;
    let body = &open[..end];
    ensure!(
        !body.starts_with(['-', '+']) && !body.ends_with(['-', '+']),
        "line {number}: template tags cannot use whitespace modifiers"
    );
    let keyword = body
        .trim_ascii_start()
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .next()
        .unwrap_or_default();
    ensure!(
        matches!(keyword, "if" | "elif" | "else" | "endif" | "raw" | "endraw"),
        "line {number}: template tags can only be {TAGS}"
    );
    Ok(keyword)
}

/// The end delimiter may also occur in a quoted condition operand.
fn block_end(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        match (quote, escaped, ch) {
            (Some(_), true, _) => escaped = false,
            (Some(_), false, '\\') => escaped = true,
            (Some(open), false, close) if open == close => quote = None,
            (None, _, '\'' | '"') => quote = Some(ch),
            (None, _, '%') if text[index..].starts_with(BLOCK_END) => return Some(index),
            _ => {}
        }
    }
    None
}

struct Bounded(Vec<u8>);

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if u64::try_from(self.0.len().saturating_add(bytes.len())).unwrap_or(u64::MAX)
            > RENDER_LIMIT
        {
            return Err(io::Error::other("rendered template is larger than 1 MiB"));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;

    use super::*;
    use crate::questions::{Metadata, Prompts};

    const META: &str = r#"
description = "Render example"
[[questions]]
name = "mode"
type = "choice"
ask = "Choose a mode"
choices = [{ value = "lan" }, { value = "caddy" }]
[[questions]]
name = "gpu"
type = "yes-no"
ask = "Enable the GPU?"
[[questions]]
name = "value"
type = "text"
ask = "Enter the value"
default = "example"
"#;

    fn answers(set: &[&str]) -> Answers {
        Metadata::parse(META)
            .unwrap()
            .questions
            .ask(
                "app-kids",
                &set.iter().map(ToString::to_string).collect::<Vec<_>>(),
                &BTreeMap::new(),
                |_| false,
                &mut Prompts {
                    terminal: false,
                    echo_fd: None,
                    input: &mut io::empty(),
                    output: &mut io::sink(),
                },
            )
            .unwrap()
            .answers
    }

    #[test]
    fn renders_selected_blocks_names_and_lowercase_booleans() {
        let template = concat!(
            "services:\n",
            "  [[ name ]]:\n",
            "    [% if (mode == 'lan' and gpu) or mode == '%]' %]\n",
            "    ports: [32400]\n",
            "    [% elif mode != 'lan' and not gpu %]  \n",
            "    labels: ['{{upstreams 32400}}']\n",
            "    [% else %]\n",
            "    image: example\n",
            "    [% endif %]\n",
            "    gpu: [[ gpu ]]\n",
        );
        for (mode, gpu, block) in [
            ("lan", "true", "    ports: [32400]\n"),
            ("caddy", "false", "    labels: ['{{upstreams 32400}}']\n"),
            ("lan", "false", "    image: example\n"),
        ] {
            let answers = answers(&[&format!("mode={mode}"), &format!("gpu={gpu}")]);
            assert_eq!(
                render(template, "app-kids", &answers).unwrap(),
                format!("services:\n  app-kids:\n{block}    gpu: {gpu}\n")
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_template_syntax_in_answers_is_always_literal(
            before in "[a-z0-9= ]{0,12}", after in "[a-z0-9= ]{0,12}",
            tag in proptest::sample::select(&[
                "[[ name ]]", "[[ missing ]]", "[% if gpu %]", "[% raw %]",
            ]),
        ) {
            let value = format!("{before}{tag}{after}");
            let answers = answers(&["mode=lan", "gpu=false", &format!("value={value}")]);
            let source = "services:\n  [[ name ]]:\n    command: '[[ value ]]'\n";
            let text = render(source, "web", &answers).unwrap();
            assert_eq!(text, format!("services:\n  web:\n    command: '{value}'\n"));
        }
    }

    #[test]
    fn preserves_literal_text_and_never_renders_an_answer_twice() {
        let answers = answers(&["mode=lan", "gpu=no", "value=[[ name ]]"]);
        let source =
            "a: ${#LIST}\nb: {# text #}\nc: {{upstreams 32400}}\nd: ${MEDIA_DIR}\ne: [[ value ]]\n";
        assert_eq!(
            render(source, "app", &answers).unwrap(),
            "a: ${#LIST}\nb: {# text #}\nc: {{upstreams 32400}}\nd: ${MEDIA_DIR}\ne: [[ name ]]\n"
        );
    }

    #[test]
    fn raw_preserves_shell_and_yaml_syntax_and_crlf() {
        let template = "name: [[ name ]]\r\n  [% raw %] \r\n  command: [[ -f /x ]]\r\n  list: [[\"a\"]]\r\n  [% not_a_tag %]\r\n  [%# still text #%]\r\n  [% endraw %]\r\n";
        let expected = "name: app\r\n  command: [[ -f /x ]]\r\n  list: [[\"a\"]]\r\n  [% not_a_tag %]\r\n  [%# still text #%]\r\n";
        assert_eq!(
            render(template, "app", &Answers::default()).unwrap(),
            expected
        );
        assert_eq!(
            render(
                "a: 1\r\n[% if true %]\r\nb: 2\r\n[% endif %]\r\nc: 3",
                "app",
                &Answers::default()
            )
            .unwrap(),
            "a: 1\r\nb: 2\r\nc: 3"
        );
    }

    #[test]
    fn reports_undefined_names_only_in_a_rendered_branch() {
        let template = "[% if gpu %]\nx-on: [[ missing ]]\n[% else %]\nx-off: true\n[% endif %]\n";
        validate(template).unwrap();
        let off = answers(&["mode=lan", "gpu=false"]);
        assert_eq!(render(template, "app", &off).unwrap(), "x-off: true\n");
        let on = answers(&["mode=lan", "gpu=true"]);
        let error = render(template, "app", &on).unwrap_err().to_string();
        assert!(
            error.starts_with("line 2: it uses a name that has no answer"),
            "{error}"
        );
    }

    #[test]
    fn refuses_a_top_level_include_introduced_by_an_answer() {
        let answers = answers(&["mode=lan", "gpu=false", "value=include"]);
        let source = "[[ value ]]:\n  - other.yml\n";
        validate(source).unwrap();
        let error = render(source, "app", &answers).unwrap_err().to_string();
        assert!(error.contains("`include`"), "{error}");
    }

    #[test]
    fn refuses_extends_introduced_by_an_answer_or_named_tag_directive() {
        let answers = answers(&["mode=lan", "gpu=false", "value=extends"]);
        let source =
            "services:\n  app:\n    [[ value ]]:\n      file: other.yml\n      service: a\n";
        validate(source).unwrap();
        let error = render(source, "app", &answers).unwrap_err().to_string();
        assert!(error.contains("`extends`"), "{error}");

        // Soundness dependency: column-0 `%TAG` is blocked by check_no_include_rendered
        // so `!e!binary ZXh0ZW5kcw==` cannot introduce `extends`.
        let tag_directive = "%TAG !e! tag:yaml.org,2002:\nservices:\n  app:\n    !e!binary ZXh0ZW5kcw==: {file: other.yml, service: a}\n";
        assert!(render(tag_directive, "app", &Answers::default()).is_err());
    }

    #[test]
    fn refuses_a_controller_label_introduced_by_an_answer() {
        let answers = answers(&["mode=lan", "gpu=false", "value=holo.ingress.controller"]);
        let source = "labels: ['[[ value ]]=direct']\n";
        validate(source).unwrap();
        let error = render(source, "app", &answers).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("only built-in templates can be ingress controllers"),
            "{error}"
        );
    }

    #[test]
    fn rejects_unsupported_tags_and_comments() {
        for tag in [
            "for item in items",
            "endfor",
            "set x = 1",
            "endset",
            "include 'file'",
            "import 'file' as module",
            "from 'file' import something",
            "extends 'file'",
            "block name",
            "endblock",
            "macro m()",
            "endmacro",
            "call m()",
            "endcall",
            "filter safe",
            "endfilter",
            "with x = 1",
            "endwith",
            "autoescape true",
            "endautoescape",
            "do x()",
            "break",
            "continue",
            "unknown",
        ] {
            let error = validate(&format!("a\n[% {tag} %]\n"))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("line 2") && error.contains(TAGS),
                "{tag}: {error}"
            );
        }
        let error = validate("a\n[%# hidden #%]\n").unwrap_err().to_string();
        assert!(error.contains("line 2") && error.contains(TAGS), "{error}");
    }

    #[test]
    fn rejects_inline_multiline_and_unclosed_blocks() {
        for source in [
            "text [% if true %]\n[% endif %]\n",
            "[% if true %] text\n[% endif %]\n",
            "[% if true %] [% endif %]\n",
            "[% if\n true %]\n[% endif %]\n",
            "[% raw %]\ntext [% endraw %]\n",
            "[% raw %]\n[% endraw\n%]\n",
        ] {
            let error = validate(source).unwrap_err().to_string();
            assert!(
                error.contains("must stand alone on one line"),
                "{source}: {error}"
            );
        }
        for source in ["[% if true %]\ntext\n", "[% raw %]\ntext\n"] {
            assert!(validate(source).is_err(), "{source}");
        }
        for source in [
            "[% if true -%]\ntext\n[% endif %]\n",
            "[% raw %]\ntext\n[%+ endraw %]\n",
        ] {
            let error = validate(source).unwrap_err().to_string();
            assert!(
                error.contains("cannot use whitespace modifiers"),
                "{source}: {error}"
            );
        }
    }

    /// The engine reads a string across lines, so a `[% raw %]` in one would
    /// hide the tags after it from the check.
    #[test]
    fn a_placeholder_cannot_hide_a_tag() {
        let hidden = "[% raw %]\n\" ]]\n[% set x = 1 %]\n[[ \"\n[% endraw %]\n\" ]]\n";
        for open in ["a: [[ \"\n", "a: [[ [[0]] ~ \"\n"] {
            let error = validate(&format!("{open}{hidden}"))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("line 1: `[[ ]]`"), "{error}");
        }
    }

    #[test]
    fn a_placeholder_holds_one_name() {
        let source = "a: [[name]]-[[ name ]]\n[% if '[[' == '[[' %]\nb: 1\n[% endif %]\n";
        assert_eq!(
            render(source, "app", &Answers::default()).unwrap(),
            "a: app-app\nb: 1\n"
        );
        for source in ["[[ ]]", "[[ name", "[[\nname ]]", "[[ 'a' ]]", "[[ 1 ]]"] {
            let error = validate(source).unwrap_err().to_string();
            assert!(error.starts_with("line 1: `[[ ]]`"), "{source}: {error}");
        }
    }

    #[test]
    fn has_no_globals_or_filters() {
        let answers = Answers::default();
        for text in ["[[ range(2) ]]", "[[ name|safe ]]"] {
            assert!(render(text, "app", &answers).is_err(), "{text}");
        }
    }

    #[test]
    fn writer_rejects_output_that_displays_more_than_one_mib() {
        let large = "a".repeat(200);
        let answers = answers(&["mode=lan", "gpu=no", &format!("value={large}")]);
        let template = "[[ value ]]".repeat(6_000);
        let error = render(&template, "app", &answers).unwrap_err();
        assert!(
            format!("{error:#}").contains("larger than 1 MiB"),
            "{error:#}"
        );
    }

    #[test]
    fn bounded_writer_accepts_exact_limit_and_rejects_one_byte_over() {
        let mut bounded = Bounded(Vec::new());
        let exact = vec![b'a'; usize::try_from(RENDER_LIMIT).unwrap()];
        bounded.write_all(&exact).unwrap();
        let err = bounded.write_all(b"b").unwrap_err();
        assert!(err.to_string().contains("larger than 1 MiB"), "{err}");
    }

    #[test]
    fn find_tag_validates_placeholders_before_and_overlapping_a_block_tag() {
        for source in [
            "[[% if true %]\n[% endif %]\n",
            "a: [[ \" [% raw %]\n[% endraw %]\n",
        ] {
            let err = validate(source).unwrap_err().to_string();
            assert!(err.starts_with("line 1: `[[ ]]`"), "{source:?}: {err}");
        }
        let err = validate("[[ name ]] [% if true %]\n[% endif %]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("must stand alone on one line"), "{err}");
    }

    #[test]
    fn block_end_handles_escaped_quotes_nested_quotes_and_percent_operators() {
        for source in [
            "[% if value == \"\\\"%]\" %]\nok\n[% endif %]\n",
            "[% if value == \"'%]\" %]\nok\n[% endif %]\n",
            "[% if value == \"a\" %]\nok\n[% endif %]\n",
            "[% if 5 % 2 == 1 %]\nok\n[% endif %]\n",
        ] {
            validate(source).unwrap_or_else(|err| panic!("{source:?}: {err:#}"));
        }
    }
}
