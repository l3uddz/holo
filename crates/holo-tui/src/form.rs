use clap::{Arg, ArgAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::ListState;

use crate::action::Action;
use crate::palette::{Catalog, Entry, Prefill};

#[derive(Clone)]
pub(crate) struct Field {
    pub(crate) id: String,
    pub(crate) long: Option<String>,
    pub(crate) help: String,
    pub(crate) required: bool,
    pub(crate) default: String,
    pub(crate) value: FieldValue,
}

impl Field {
    pub(crate) fn from_arg(arg: &Arg) -> Option<Self> {
        Some(Self {
            id: arg.get_id().to_string(),
            long: arg.get_long().map(str::to_owned),
            help: arg.get_help().map_or_else(String::new, ToString::to_string),
            required: arg.is_required_set(),
            default: arg
                .get_default_values()
                .iter()
                .map(|value| value.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" "),
            value: FieldValue::from_arg(arg)?,
        })
    }

    pub(crate) fn text(id: &str, help: &str, required: bool, multiple: bool) -> Self {
        Self {
            id: id.into(),
            long: None,
            help: help.into(),
            required,
            default: String::new(),
            value: FieldValue::Text {
                input: String::new(),
                multiple,
            },
        }
    }

    pub(crate) fn name(&self) -> String {
        self.long
            .as_ref()
            .map_or_else(|| self.id.clone(), |name| format!("--{name}"))
    }

    fn words(&self) -> Vec<String> {
        match (&self.value, &self.long) {
            (FieldValue::Toggle(true), Some(long)) => vec![format!("--{long}")],
            (FieldValue::Count(count), Some(long)) => vec![format!("--{long}"); *count],
            (_, Some(long)) => self
                .value
                .values()
                .into_iter()
                .map(|value| format!("--{long}={value}"))
                .collect(),
            _ => self.value.values(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum FieldValue {
    Toggle(bool),
    Count(usize),
    Choice { choices: Vec<String>, index: usize },
    Text { input: String, multiple: bool },
}

impl FieldValue {
    fn from_arg(arg: &Arg) -> Option<Self> {
        let multiple = arg
            .get_num_args()
            .is_some_and(|range| range.max_values() > 1);
        let repeat = matches!(arg.get_action(), ArgAction::Append);
        match arg.get_action() {
            ArgAction::SetTrue | ArgAction::SetFalse => Some(Self::Toggle(false)),
            ArgAction::Count => Some(Self::Count(0)),
            ArgAction::Set | ArgAction::Append => {
                let choices: Vec<_> = arg
                    .get_possible_values()
                    .iter()
                    .filter(|choice| !choice.is_hide_set())
                    .map(|choice| choice.get_name().to_owned())
                    .collect();
                if choices.is_empty() {
                    Some(Self::Text {
                        input: String::new(),
                        multiple: multiple || repeat,
                    })
                } else {
                    Some(Self::Choice { choices, index: 0 })
                }
            }
            _ => None,
        }
    }

    fn values(&self) -> Vec<String> {
        match self {
            Self::Choice { choices, index } => {
                choice(choices, *index).cloned().into_iter().collect()
            }
            Self::Text {
                input,
                multiple: true,
            } => input.split_whitespace().map(str::to_owned).collect(),
            Self::Text { input, .. } if !input.is_empty() => vec![input.clone()],
            _ => Vec::new(),
        }
    }

    pub(crate) fn display(&self) -> String {
        match self {
            Self::Toggle(true) => "[x]".into(),
            Self::Toggle(false) => "[ ]".into(),
            Self::Count(count) => format!("‹ {count} ›"),
            Self::Choice { choices, index } => {
                format!(
                    "‹ {} ›",
                    choice(choices, *index).map_or("unset", String::as_str)
                )
            }
            Self::Text { input, .. } => input.clone(),
        }
    }

    fn edit(&mut self, key: KeyEvent) {
        match (self, key.code) {
            (Self::Toggle(value), KeyCode::Char(' ')) => *value = !*value,
            (Self::Count(count), KeyCode::Left) => *count = count.saturating_sub(1),
            (Self::Count(count), KeyCode::Right) => *count = (*count + 1).min(3),
            (Self::Choice { choices, index }, code @ (KeyCode::Left | KeyCode::Right)) => {
                let step = if code == KeyCode::Left {
                    choices.len()
                } else {
                    1
                };
                *index = (*index + step) % (choices.len() + 1);
            }
            (Self::Text { input, .. }, _) => {
                let _ = edit_text(input, key);
            }
            _ => {}
        }
    }

    pub(crate) fn is_unset(&self) -> bool {
        match self {
            Self::Toggle(active) => !active,
            Self::Count(count) => *count == 0,
            Self::Choice { index, .. } => *index == 0,
            Self::Text {
                input,
                multiple: true,
                ..
            } => input.trim().is_empty(),
            Self::Text { input, .. } => input.is_empty(),
        }
    }
}

fn choice(choices: &[String], index: usize) -> Option<&String> {
    choices.get(index.checked_sub(1)?)
}

pub(crate) fn edit_text(text: &mut String, key: KeyEvent) -> bool {
    match (key.code, key.modifiers) {
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
            let changed = !text.is_empty();
            text.clear();
            changed
        }
        (KeyCode::Char(ch), _) if !ch.is_control() => {
            text.push(ch);
            true
        }
        (KeyCode::Backspace, _) => text.pop().is_some(),
        _ => false,
    }
}

pub(crate) struct Form {
    pub(crate) entry: usize,
    pub(crate) selection: ListState,
    pub(crate) fields: Vec<Field>,
    pub(crate) hint: Option<String>,
}

impl Form {
    pub(crate) fn new(
        index: usize,
        entry: &Entry,
        stack: Option<&str>,
        service: Option<&str>,
    ) -> Self {
        let mut fields = entry.fields.clone();
        for field in &mut fields {
            let FieldValue::Text { input, .. } = &mut field.value else {
                continue;
            };
            *input = match entry.prefill(&field.id) {
                Some(Prefill::Stack) => stack.unwrap_or_default().to_owned(),
                Some(Prefill::Target) => stack.map_or_else(String::new, |name| format!("{name}/")),
                Some(Prefill::Service) => service.unwrap_or_default().to_owned(),
                None => String::new(),
            };
        }
        Self {
            entry: index,
            selection: ListState::default().with_selected((!fields.is_empty()).then_some(0)),
            fields,
            hint: None,
        }
    }

    pub(crate) fn edit(&mut self, key: KeyEvent) {
        let Some(index) = self.selection.selected() else {
            return;
        };
        let next = match key.code {
            KeyCode::Up | KeyCode::BackTab => index.saturating_sub(1),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => index.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => (index + 1).min(self.fields.len().saturating_sub(1)),
            _ => {
                if let Some(field) = self.fields.get_mut(index) {
                    field.value.edit(key);
                    self.hint = None;
                }
                return;
            }
        };
        self.selection.select(Some(next));
    }

    pub(crate) fn submit(&self, catalog: &Catalog) -> Result<Action, String> {
        if let Some(field) = self
            .fields
            .iter()
            .find(|field| field.required && field.value.is_unset())
        {
            return Err(format!("Enter a value for {}.", field.name()));
        }
        let action = self.preview(catalog);
        if catalog.entries[self.entry].plugin
            && !catalog.valid_plugin(action.args.first().map(String::as_str))
        {
            return Err("Enter a valid plugin name that is not a built-in command.".into());
        }
        Ok(action)
    }

    pub(crate) fn preview(&self, catalog: &Catalog) -> Action {
        let entry = &catalog.entries[self.entry];
        let options = self
            .fields
            .iter()
            .filter(|field| field.long.is_some())
            .flat_map(Field::words);
        let positionals = self
            .fields
            .iter()
            .filter(|field| field.long.is_none())
            .flat_map(Field::words);
        if entry.plugin {
            Action::plugin(positionals.collect())
        } else {
            Action::builtin(&entry.path, options.collect(), positionals.collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::tests::fixture;
    use clap::Command;

    proptest::proptest! {
        #[test]
        fn proptest_submitted_forms_preserve_repeated_options_and_flag_like_positionals(
            values in proptest::collection::vec("[-=A-Za-z0-9é]{1,12}", 1..6),
            file in "-[ a-z0-9=界-]{1,24}",
        ) {
            let mut cli = Command::new("holo").subcommand(
                Command::new("example")
                    .arg(Arg::new("file").required(true))
                    .arg(Arg::new("include").long("include").action(ArgAction::Append)),
            );
            cli.build();
            let catalog = Catalog::new(&cli);
            let mut form = open(&catalog, "example");
            set_text(&mut form, "file", &file);
            set_text(&mut form, "include", &values.join("  "));
            let action = form.submit(&catalog).unwrap();
            let args = std::iter::once("holo").chain(action.args.iter().map(String::as_str));
            let matches = cli.try_get_matches_from(args).unwrap();
            let command = matches.subcommand_matches("example").unwrap();
            assert_eq!(command.get_one::<String>("file"), Some(&file));
            let includes = command.get_many::<String>("include").unwrap();
            assert_eq!(includes.collect::<Vec<_>>(), values.iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn form_words_round_trip_through_clap() {
        let mut cli = Command::new("holo").subcommand(
            Command::new("example")
                .arg(Arg::new("first").required(true))
                .arg(Arg::new("tail").action(ArgAction::Append))
                .arg(Arg::new("switch").long("switch").action(ArgAction::SetTrue))
                .arg(
                    Arg::new("mode")
                        .long("mode")
                        .required(true)
                        .value_parser(["one", "two"]),
                )
                .arg(Arg::new("option").long("option"))
                .arg(
                    Arg::new("repeated")
                        .long("repeated")
                        .action(ArgAction::Append),
                )
                .arg(
                    Arg::new("verbose")
                        .long("verbose")
                        .action(ArgAction::Count)
                        .global(true),
                )
                .arg(
                    Arg::new("default")
                        .long("default")
                        .default_value("default value"),
                ),
        );
        cli.build();
        let catalog = Catalog::new(&cli);
        let mut form = open(&catalog, "example");
        set_text(&mut form, "first", "two words");
        set_text(&mut form, "tail", "one -two");
        assert_eq!(
            form.submit(&catalog),
            Err("Enter a value for --mode.".into())
        );

        edit(&mut form, "mode", KeyCode::Left);
        edit(&mut form, "switch", KeyCode::Char(' '));
        set_text(&mut form, "option", "-x");
        set_text(&mut form, "repeated", "-a b");
        for _ in 0..4 {
            edit(&mut form, "verbose", KeyCode::Right);
        }
        let action = form.submit(&catalog).unwrap();
        assert_eq!(
            action.args,
            [
                "example",
                "--switch",
                "--mode=two",
                "--option=-x",
                "--repeated=-a",
                "--repeated=b",
                "--verbose",
                "--verbose",
                "--verbose",
                "--",
                "two words",
                "one",
                "-two"
            ]
        );
        assert!(action.to_string().contains("\"two words\""));
        let matches = cli
            .try_get_matches_from(
                std::iter::once("holo").chain(action.args.iter().map(String::as_str)),
            )
            .unwrap();
        let command = matches.subcommand_matches("example").unwrap();
        assert_eq!(
            command.get_one::<String>("default").unwrap(),
            "default value"
        );
        edit(&mut form, "verbose", KeyCode::Left);
        assert_eq!(
            form.submit(&catalog)
                .unwrap()
                .args
                .iter()
                .filter(|word| *word == "--verbose")
                .count(),
            2
        );
    }

    #[test]
    fn secret_arguments_never_appear_in_forms_or_previews() {
        let catalog = fixture();
        for (path, field, text, expected) in [
            ("env set", "name", "TOKEN", "holo env set TOKEN"),
            (
                "docker override",
                "service",
                "media/app",
                "holo docker override media/app",
            ),
        ] {
            let mut form = open(&catalog, path);
            let fields: Vec<_> = form.fields.iter().map(|field| field.id.as_str()).collect();
            assert_eq!(fields, [field, "verbose", "quiet"]);
            set_text(&mut form, field, text);
            assert_eq!(form.preview(&catalog).to_string(), expected);
        }
    }

    #[test]
    fn plugin_requires_a_valid_external_name() {
        let catalog = fixture();
        let mut form = open(&catalog, "run a plugin");
        for name in [
            "",
            "-foo",
            "two words",
            "restore",
            "recover",
            "help",
            "__helper",
        ] {
            set_text(&mut form, "name", name);
            assert!(form.submit(&catalog).is_err(), "{name}");
        }
        set_text(&mut form, "name", "my-plugin_2");
        set_text(&mut form, "arguments", "--one   two");
        assert_eq!(
            form.submit(&catalog).unwrap().args,
            ["my-plugin_2", "--one", "two"]
        );
    }

    #[test]
    fn field_value_handles_multi_args_counts_and_control_chars() {
        let multi = FieldValue::from_arg(&Arg::new("items").num_args(1..=3)).unwrap();
        assert!(matches!(multi, FieldValue::Text { multiple: true, .. }));
        let single = FieldValue::from_arg(&Arg::new("one").num_args(0..=1)).unwrap();
        assert!(matches!(
            single,
            FieldValue::Text {
                multiple: false,
                ..
            }
        ));

        assert!(FieldValue::Count(0).is_unset());
        assert!(!FieldValue::Count(1).is_unset());

        let mut text = String::from("ab");
        assert!(!edit_text(
            &mut text,
            KeyEvent::new(KeyCode::Char('\n'), KeyModifiers::NONE)
        ));
        assert_eq!(text, "ab");
    }

    #[test]
    fn form_edit_moves_up_with_up_backtab_and_shift_tab() {
        let mut cli = Command::new("holo").subcommand(
            Command::new("docker").subcommand(
                Command::new("up")
                    .arg(Arg::new("stacks"))
                    .arg(Arg::new("pull").long("pull").action(ArgAction::SetTrue)),
            ),
        );
        cli.build();
        let catalog = Catalog::new(&cli);
        let mut form = open(&catalog, "docker up");
        assert!(form.fields.len() >= 2);
        for key in [
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
        ] {
            form.selection.select(Some(1));
            form.edit(key);
            assert_eq!(form.selection.selected(), Some(0));
        }
    }

    fn open(catalog: &Catalog, path: &str) -> Form {
        let (index, entry) = catalog
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.path == path)
            .unwrap();
        Form::new(index, entry, None, None)
    }

    fn set_text(form: &mut Form, name: &str, text: &str) {
        let index = form
            .fields
            .iter()
            .position(|field| field.id == name)
            .unwrap();
        form.selection.select(Some(index));
        form.edit(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in text.chars() {
            form.edit(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
    }

    fn edit(form: &mut Form, name: &str, code: KeyCode) {
        let index = form
            .fields
            .iter()
            .position(|field| field.id == name)
            .unwrap();
        form.selection.select(Some(index));
        form.edit(KeyEvent::new(code, KeyModifiers::NONE));
    }
}
