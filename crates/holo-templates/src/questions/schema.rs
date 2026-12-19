//! Manifest parsing and validation rules for `template.toml` questions.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::Deserialize;
use tracing::warn;

use super::{Answer, Answers, Kind, Metadata, Prompts, Question, Questions};

impl Metadata {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Manifest {
            description: String,
            #[serde(default)]
            questions: Vec<toml::Table>,
        }

        let manifest: Manifest = toml::from_str(text).map_err(|error| metadata_error(&error))?;
        check_line(&manifest.description, 1, 100, "description")?;
        let questions = Questions::parse(manifest.questions)?;
        Ok(Self {
            description: manifest.description,
            questions,
        })
    }
}

fn metadata_error(error: &toml::de::Error) -> anyhow::Error {
    anyhow!(
        "invalid template.toml: {}; a newer holo may know more keys or types",
        error.message()
    )
}

impl Questions {
    fn parse(tables: Vec<toml::Table>) -> Result<Self> {
        ensure!(
            tables.len() <= 20,
            "a template can ask at most 20 questions"
        );
        let mut questions: Vec<Question> = Vec::with_capacity(tables.len());
        for (index, table) in tables.into_iter().enumerate() {
            let label = table.get("name").and_then(toml::Value::as_str).map_or_else(
                || format!("question {}", index + 1),
                |name| format!("question {name:?}"),
            );
            let question: Question = table
                .try_into()
                .map_err(|error| metadata_error(&error))
                .with_context(|| label.clone())?;
            ensure!(
                !questions
                    .iter()
                    .any(|earlier| earlier.name == question.name),
                "duplicate {label}"
            );
            question.validate(&questions).with_context(|| label)?;
            questions.push(question);
        }
        Ok(Self(questions))
    }
}

impl Question {
    fn validate(&self, earlier: &[Self]) -> Result<()> {
        let valid_name = if self.kind == Kind::Variable {
            holo_config::is_variable_name(&self.name)
        } else {
            is_answer_name(&self.name)
        };
        ensure!(valid_name, "invalid question name");
        check_line(&self.ask, 1, 200, "ask")?;
        self.validate_keys()?;
        if let Some(default) = &self.default {
            self.validate_answer(default).context("invalid default")?;
        }
        if let Some(example) = &self.example {
            self.validate_text(example).context("invalid example")?;
        }
        self.validate_when(earlier)
    }

    fn validate_keys(&self) -> Result<()> {
        for (present, allowed, field) in [
            (self.choices.is_some(), Kind::Choice, "choices"),
            (self.example.is_some(), Kind::Text, "example"),
            (self.secret.is_some(), Kind::Variable, "secret"),
        ] {
            ensure!(
                !present || self.kind == allowed,
                "this question type does not take `{field}`"
            );
        }
        match self.kind {
            Kind::Choice => self.validate_choices(),
            Kind::Text => {
                ensure!(
                    self.default.is_some() || self.example.is_some(),
                    "a text question needs a default or an example"
                );
                Ok(())
            }
            Kind::Variable => {
                ensure!(
                    self.default.is_none(),
                    "a variable question does not take a default"
                );
                Ok(())
            }
            Kind::YesNo => Ok(()),
        }
    }

    fn validate_choices(&self) -> Result<()> {
        let choices = self.choices.as_deref().unwrap_or_default();
        ensure!(
            (2..=20).contains(&choices.len()),
            "a choice question needs 2 to 20 choices"
        );
        let mut seen = BTreeSet::new();
        for choice in choices {
            check_text(&choice.value, 1).context("invalid choice value")?;
            ensure!(
                seen.insert(choice.value.as_str()),
                "duplicate choice value {:?}",
                choice.value
            );
            if let Some(label) = &choice.label {
                check_line(label, 0, 100, "a choice label")?;
            }
        }
        Ok(())
    }

    fn validate_when(&self, earlier: &[Self]) -> Result<()> {
        let Some(when) = &self.when else {
            return Ok(());
        };
        ensure!(
            !when.is_empty(),
            "when needs at least one earlier choice or yes-no question"
        );
        for (name, answer) in when {
            let question = earlier
                .iter()
                .find(|q| q.name == *name && matches!(q.kind, Kind::Choice | Kind::YesNo))
                .with_context(|| {
                    format!("when must refer to an earlier choice or yes-no question: {name:?}")
                })?;
            question
                .validate_answer(answer)
                .with_context(|| format!("invalid when answer for `{name}`"))?;
        }
        Ok(())
    }

    pub(super) fn validate_answer(&self, answer: &Answer) -> Result<()> {
        match (self.kind, answer) {
            (Kind::Text, Answer::Text(text)) => self.validate_text(text),
            (Kind::Text, Answer::Bool(_)) => bail!("a text answer must be text"),
            (Kind::Choice, Answer::Text(text))
                if self.choice_values().any(|value| value == text) =>
            {
                Ok(())
            }
            (Kind::Choice, _) => bail!(
                "choose one of {}",
                self.choice_values().collect::<Vec<_>>().join(", ")
            ),
            (Kind::YesNo, Answer::Bool(_)) => Ok(()),
            (Kind::YesNo, _) => {
                bail!("answer yes, no, true or false (use a boolean in TOML)")
            }
            (Kind::Variable, _) => bail!("set the variable with `holo env set {}`", self.name),
        }
    }

    pub(super) fn resolve_answer(
        &self,
        service: &str,
        supplied: Option<Answer>,
        stored: Option<&Answer>,
        prompts: &mut Prompts<'_>,
    ) -> Result<Option<Answer>> {
        if let Some(answer) = supplied {
            return Ok(Some(answer));
        }
        prompts.answer(self, self.default_for(service, stored)?)
    }

    fn validate_text(&self, text: &str) -> Result<()> {
        let empty_default =
            matches!(&self.default, Some(Answer::Text(default)) if default.is_empty());
        check_text(text, usize::from(!empty_default))
    }

    fn choice_values(&self) -> impl Iterator<Item = &str> {
        self.choices
            .iter()
            .flatten()
            .map(|choice| choice.value.as_str())
    }

    pub(super) fn applies(&self, answers: &Answers) -> bool {
        self.when.as_ref().is_none_or(|when| {
            when.iter()
                .all(|(name, value)| answers.get(name) == Some(value))
        })
    }

    pub(super) fn default_for(
        &self,
        service: &str,
        stored: Option<&Answer>,
    ) -> Result<Option<Answer>> {
        if let Some(stored) = stored {
            if self.validate_answer(stored).is_ok() {
                return Ok(Some(stored.clone()));
            }
            warn!("the stored answer to `{}` is no longer valid", self.name);
            return Ok(None);
        }
        let default = match (&self.kind, &self.default) {
            (Kind::Text, Some(Answer::Text(text))) => {
                Some(Answer::Text(text.replace("[[ name ]]", service)))
            }
            (_, default) => default.clone(),
        };
        if let Some(answer) = &default {
            self.validate_answer(answer)
                .with_context(|| format!("invalid default for `{}`", self.name))?;
        }
        Ok(default)
    }

    /// The answers that a check of the template tries.
    pub(super) fn samples(&self, service: &str) -> Result<Vec<Answer>> {
        Ok(match self.kind {
            Kind::Choice => self
                .choice_values()
                .map(|value| Answer::Text(value.to_owned()))
                .collect(),
            Kind::YesNo => vec![Answer::Bool(true), Answer::Bool(false)],
            Kind::Text | Kind::Variable => self
                .default_for(service, None)?
                .or_else(|| self.example.clone().map(Answer::Text))
                .into_iter()
                .collect(),
        })
    }

    pub(super) fn parse_answer(&self, text: &str, interactive: bool) -> Result<Answer> {
        let answer = match self.kind {
            Kind::YesNo => match text.to_ascii_lowercase().as_str() {
                "yes" | "true" => Answer::Bool(true),
                "no" | "false" => Answer::Bool(false),
                "y" if interactive => Answer::Bool(true),
                "n" if interactive => Answer::Bool(false),
                _ => bail!("answer yes, no, true or false"),
            },
            Kind::Choice if interactive => Answer::Text(self.choice_from_input(text).to_owned()),
            _ => Answer::Text(text.to_owned()),
        };
        self.validate_answer(&answer)?;
        Ok(answer)
    }

    fn choice_from_input<'a>(&'a self, input: &'a str) -> &'a str {
        if self.choice_values().any(|value| value == input) {
            return input;
        }
        input
            .parse::<usize>()
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|index| self.choices.as_ref()?.get(index))
            .map_or(input, |choice| &choice.value)
    }

    pub(super) fn set_hint(&self) -> String {
        let name = &self.name;
        match self.kind {
            Kind::Choice => format!(
                "--set {name}=<answer> ({})",
                self.choice_values().collect::<Vec<_>>().join(", ")
            ),
            Kind::YesNo => format!("--set {name}=<answer> (yes or no)"),
            Kind::Text | Kind::Variable => format!("--set {name}=<answer>"),
        }
    }
}

fn check_line(text: &str, min: usize, max: usize, label: &str) -> Result<()> {
    ensure!(
        (min..=max).contains(&text.chars().count()) && !text.chars().any(char::is_control),
        "{label} must be one line of {min} to {max} characters without control characters"
    );
    Ok(())
}

fn check_text(text: &str, min: usize) -> Result<()> {
    check_line(text, min, 200, "answer")?;
    ensure!(
        !text.contains(['"', '\\']),
        r#"an answer cannot hold `"` or `\`"#
    );
    Ok(())
}

fn is_answer_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !matches!(
            name,
            "name"
                | "true"
                | "false"
                | "none"
                | "loop"
                | "self"
                | "if"
                | "elif"
                | "else"
                | "endif"
                | "raw"
                | "endraw"
                | "and"
                | "or"
                | "not"
                | "in"
                | "is"
                | "for"
                | "endfor"
                | "recursive"
                | "set"
                | "endset"
                | "with"
                | "endwith"
                | "macro"
                | "endmacro"
                | "call"
                | "endcall"
                | "include"
                | "import"
                | "from"
                | "as"
                | "block"
                | "endblock"
                | "extends"
                | "filter"
                | "endfilter"
                | "autoescape"
                | "endautoescape"
                | "do"
                | "break"
                | "continue"
        )
}
