use clap::{Arg, ArgAction};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
                repeat: false,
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
            (FieldValue::Text { repeat: true, .. }, Some(long)) => self
                .value
                .values()
                .into_iter()
                .map(|value| format!("--{long}={value}"))
                .collect(),
            (_, Some(long)) => {
                let mut words = self.value.values();
                // A multi-value Set option takes its remaining values after the first.
                if let Some(first) = words.first_mut() {
                    *first = format!("--{long}={first}");
                }
                words
            }
            _ => self.value.values(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum FieldValue {
    Toggle(bool),
    Count(usize),
    Choice {
        choices: Vec<String>,
        index: usize,
    },
    Text {
        input: String,
        multiple: bool,
        repeat: bool,
    },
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
                        repeat,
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
                ..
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
            (Self::Text { input, .. }, _) => edit_text(input, key),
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

pub(crate) fn edit_text(text: &mut String, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => text.clear(),
        (KeyCode::Char(ch), _) if !ch.is_control() => text.push(ch),
        (KeyCode::Backspace, _) => {
            text.pop();
        }
        _ => {}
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
