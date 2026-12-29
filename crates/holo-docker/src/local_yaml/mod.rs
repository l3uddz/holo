//! Line-based edits of the `labels` and `environment` maps of one service in
//! a `compose.local.yml`. Every other byte of the file stays as it is.
//!
//! Only a small YAML subset is edited: block maps with spaces for
//! indentation, without merge keys, anchors, aliases or tags around the
//! service, and maps of one-line entries. Anything else is refused before a
//! byte changes. A refusal names a line number and a reason, never the
//! line's text, which may hold a secret.

mod edit;
mod scalar;
mod scan;

use std::fmt;

pub(crate) use self::scalar::quote;
use self::scan::Doc;

/// The map of a service that an edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Map {
    Labels,
    Environment,
}

impl Map {
    pub(super) fn key(self) -> &'static str {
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
        Edit::Set { map, key, value } => edit::set(&doc, &found, service, (map, key, value)),
        Edit::Unset { key, .. } => edit::unset(&doc, &found, key),
    }
}

#[cfg(test)]
mod tests {
    use super::scalar::split_key;
    use super::scan::{EXPOSED, OPEN_END, OPEN_QUOTE, OWN_LINE, open_quote, refuse, scalar_parent};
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

    proptest::proptest! {
        #[test]
        fn proptest_local_edits_round_trip_without_changing_other_services(
            key in "APP_[A-Z0-9_]{1,16}", value in "(?s).{0,64}",
            newline in "\\r?\\n", environment in proptest::bool::ANY,
        ) {
            let original =
                "services:\n  web:\n    image: example/web # keep\n  db:\n    image: example/db\n"
                    .replace('\n', &newline);
            let map = if environment { Map::Environment } else { Map::Labels };
            let set = Edit::Set { map, key: &key, value: &value };
            let (updated, changes) = apply(&original, "web", &[set, set]).unwrap();
            assert_eq!(changes, [Applied::Set, Applied::Same]);
            assert_eq!(entries(&updated, "web", map).unwrap(), [(key.clone(), Some(value))]);

            let unset = Edit::Unset { map, key: &key };
            let (restored, changes) = apply(&updated, "web", &[unset, unset]).unwrap();
            assert_eq!(changes, [Applied::Removed, Applied::NotSet]);
            assert_eq!(restored, original);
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

    #[test]
    fn split_key_rejects_indicator_prefixed_lines_and_unescapes_all_yaml_escapes() {
        for line in [
            "- a: 1", "[a]: 1", "{a}: 1", "&a: 1", "*a: 1", "!t: 1", "? a: 1", "| a: 1", "> a: 1",
            "# a: 1",
        ] {
            assert_eq!(split_key(line), None, "{line:?}");
        }

        let cases = [
            (r#""\x41""#, "A"),
            (r#""\u0042""#, "B"),
            (r#""\U00000043""#, "C"),
            (r#""\0""#, "\0"),
            (r#""\a""#, "\u{7}"),
            (r#""\b""#, "\u{8}"),
            (r#""\t""#, "\t"),
            ("\"\\\t\"", "\t"),
            (r#""\n""#, "\n"),
            (r#""\v""#, "\u{b}"),
            (r#""\f""#, "\u{c}"),
            (r#""\r""#, "\r"),
            (r#""\e""#, "\u{1b}"),
            (r#""\N""#, "\u{85}"),
            (r#""\_""#, "\u{a0}"),
            (r#""\L""#, "\u{2028}"),
            (r#""\P""#, "\u{2029}"),
            (r#""\ ""#, " "),
            (r#""\"""#, "\""),
            (r#""\/""#, "/"),
            (r#""\\""#, "\\"),
        ];
        for (raw, expected) in cases {
            let (decoded, _) = scalar::split_value(raw).unwrap();
            assert_eq!(decoded.as_deref(), Some(expected), "{raw:?}");
        }
    }

    #[test]
    fn scan_enforces_open_end_and_indent_multiples() {
        // Inserting BEFORE an open-ended clipped block scalar at EOF is allowed.
        let before_open =
            "services:\n  web:\n    labels:\n      a: \"1\"\n  other:\n    command: |\n      hello";
        let out = edit(before_open, &[label("b", "2")]);
        assert!(out.contains("\"b\": \"2\"\n"), "{out}");

        // A file ending on a block scalar header with no body line has no open_end.
        let header_only = "services:\n  other:\n    command: |";
        assert!(apply(header_only, "web", &[label("a", "1")]).is_ok());

        // New service under `services:` uses 3 * indent for map entries; 4-space indent
        // on an empty service uses 2 * indent and 3 * indent.
        let new_svc = edit(
            "services:\n  other:\n    image: nginx\n",
            &[label("a", "1")],
        );
        assert!(new_svc.contains("      \"a\": \"1\"\n"), "{new_svc}");
        assert_eq!(
            edit("services:\n    web:\n", &[label("a", "1")]),
            "services:\n    web:\n        labels:\n            \"a\": \"1\"\n"
        );
    }

    #[test]
    fn scan_rejects_lists_tabs_and_respects_sibling_anchors() {
        // Anchor on preceding sibling service must not block editing `web`.
        let sibling_anchor =
            "services:\n  other:\n    image: &img nginx\n  web:\n    labels:\n      a: \"1\"\n";
        assert!(apply(sibling_anchor, "web", &[label("b", "2")]).is_ok());

        for text in [
            "services:\n  - web\n",
            "services:\n  web:\n    labels:\n      a: \"1\"\n      -\n",
            "services:\n  web:\n    labels:\n      a: \"1\"\n      - b=2\n",
        ] {
            assert_eq!(refused(text).reason, "a list instead of a map", "{text}");
        }
        assert_eq!(
            refused("services:\n  \tweb: {}\n").reason,
            "a tab in the indentation"
        );
    }

    #[test]
    fn open_quote_enforces_comment_tag_escape_and_flow_boundaries() {
        let cases: &[(&[u8], bool, usize)] = &[
            (b"[#, 'open", true, 1),
            (b"[ # , 'open", false, 1),
            (b"a: x!foo: 'open", true, 0),
            (b"\"\"", false, 0),
            (b"'a''b'", false, 0),
            (b"'a''", true, 0),
            (b"'a\\' ", false, 0),
            (b"\"a\\\"b\"", false, 0),
            (b"a[ , 'open", false, 0),
            (b"]", false, 0),
            (b"a, 'open", false, 0),
            (b"[a:'open", true, 1),
            (b"a:'open", false, 0),
            (b"a- 'open", false, 0),
            (b"-'open", false, 0),
        ];
        for &(line, expected_open, expected_flow) in cases {
            let mut flow = 0;
            assert_eq!(
                open_quote(line, &mut flow),
                expected_open,
                "{}",
                String::from_utf8_lossy(line)
            );
            assert_eq!(flow, expected_flow, "{}", String::from_utf8_lossy(line));
        }
    }
}
