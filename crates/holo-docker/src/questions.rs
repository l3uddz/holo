//! Template metadata, validation and collection of answers.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, BufRead, Write};
use std::os::fd::BorrowedFd;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_log::note;
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};
use serde::ser::SerializeMap as _;
use serde::{Deserialize, Serialize, Serializer};
use tracing::warn;

#[derive(Clone, Debug)]
pub(crate) struct Metadata {
    pub(crate) description: String,
    pub(crate) questions: Questions,
}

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

#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
pub(crate) struct Questions(Vec<Question>);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Question {
    name: String,
    ask: String,
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<BTreeMap<String, Answer>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    choices: Option<Vec<Choice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    example: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Text,
    Choice,
    YesNo,
    Variable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub(crate) enum Answer {
    Text(String),
    Bool(bool),
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Bool(value) => value.fmt(f),
        }
    }
}

impl Questions {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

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

    /// Resolve answers in question order. Variable values stay separate from
    /// the answers used to render or record the file.
    pub(crate) fn ask(
        &self,
        service: &str,
        cli: &[String],
        stored: &BTreeMap<String, Answer>,
        variable_is_set: impl Fn(&str) -> bool,
        prompts: &mut Prompts<'_>,
    ) -> Result<Responses> {
        let provided = self.parse_set(cli)?;
        self.resolve_provided(service, provided, stored, Some(&variable_is_set), prompts)
    }

    /// Resolve answers non-interactively from an optional flat TOML answers
    /// text and `--set` flags, skipping `variable` questions without inspecting
    /// host env.
    pub(crate) fn resolve_answers(
        &self,
        service: &str,
        toml_answers: Option<&str>,
        cli: &[String],
    ) -> Result<Answers> {
        let mut provided = match toml_answers {
            Some(text) => self.parse_toml(text)?,
            None => BTreeMap::new(),
        };
        provided.extend(self.parse_set(cli)?);
        let mut input = io::empty();
        let mut output = io::sink();
        let mut prompts = Prompts {
            terminal: false,
            echo_fd: None,
            input: &mut input,
            output: &mut output,
        };
        let responses =
            self.resolve_provided(service, provided, &BTreeMap::new(), None, &mut prompts)?;
        Ok(responses.answers)
    }

    fn resolve_provided(
        &self,
        service: &str,
        mut provided: BTreeMap<&str, Answer>,
        stored: &BTreeMap<String, Answer>,
        variable_is_set: Option<&dyn Fn(&str) -> bool>,
        prompts: &mut Prompts<'_>,
    ) -> Result<Responses> {
        let mut responses = Responses::default();
        let mut missing = Vec::new();
        for question in &self.0 {
            let supplied = provided.remove(question.name.as_str());
            if !question.applies(&responses.answers) {
                // A missing answer can be the reason, so that error comes first.
                ensure!(
                    supplied.is_none() || !missing.is_empty(),
                    "`{}` cannot be answered because its condition is false",
                    question.name
                );
            } else if question.kind == Kind::Variable {
                collect_variable(question, variable_is_set, prompts, &mut responses.variables)?;
            } else if let Some(answer) =
                question.resolve_answer(service, supplied, stored.get(&question.name), prompts)?
            {
                responses.answers.0.push((question.name.clone(), answer));
            } else {
                missing.push(question.set_hint());
            }
        }
        ensure!(
            missing.is_empty(),
            "answer the required questions with {}",
            missing.join(", ")
        );
        Ok(responses)
    }

    /// The answers for a file of `service` after an update, from its
    /// `stored` ones. holo never guesses: it uses a default only for a new
    /// question, and not while a stored answer has lost its question, which
    /// can be a renamed one.
    pub(crate) fn update(
        &self,
        service: &str,
        stored: &BTreeMap<String, Answer>,
    ) -> Result<Update> {
        let is_question = |name: &String| {
            self.0
                .iter()
                .any(|q| q.name == *name && q.kind != Kind::Variable)
        };
        let gone = stored.keys().find(|name| !is_question(name));
        let mut update = Update::default();
        for question in &self.0 {
            let name = &question.name;
            if !question.applies(&update.answers) {
                continue;
            }
            if question.kind == Kind::Variable {
                update.variables.push(name.clone());
                continue;
            }
            let answer = if let Some(answer) = stored.get(name) {
                question
                    .validate_answer(answer)
                    .with_context(|| format!("it no longer takes the answer to `{name}`"))?;
                answer.clone()
            } else {
                if let Some(gone) = gone {
                    bail!("it has the new question `{name}`, and no longer asks `{gone}`");
                }
                let default = question
                    .default_for(service, None)?
                    .with_context(|| format!("it has the new question `{name}`"))?;
                update.defaults.push((name.clone(), default.clone()));
                default
            };
            update.answers.0.push((name.clone(), answer));
        }
        Ok(update)
    }

    /// Every combination of answers to the `choice` and `yes-no` questions,
    /// with the default or the example of each `text` question, and whether
    /// there are more than `limit`.
    pub(crate) fn combinations(&self, service: &str, limit: usize) -> Result<(Vec<Answers>, bool)> {
        let mut complete = Vec::new();
        let mut pending = vec![(0, Answers::default())];
        while let Some((index, answers)) = pending.pop() {
            let Some(question) = self.0.get(index) else {
                if complete.len() == limit {
                    return Ok((complete, true));
                }
                complete.push(answers);
                continue;
            };
            if question.kind == Kind::Variable || !question.applies(&answers) {
                pending.push((index + 1, answers));
                continue;
            }
            // The last one pushed comes first.
            for answer in question.samples(service)?.into_iter().rev() {
                let mut answers = answers.clone();
                answers.0.push((question.name.clone(), answer));
                pending.push((index + 1, answers));
            }
        }
        Ok((complete, false))
    }

    /// Parses a flat TOML answers file into validated answers without echoing
    /// values, unknown keys, or source lines on error.
    pub(crate) fn parse_toml(&self, text: &str) -> Result<BTreeMap<&str, Answer>> {
        let table: toml::Table =
            toml::from_str(text).map_err(|err| toml_parse_error(text, &err))?;
        let mut answers = BTreeMap::new();
        for (key, value) in table {
            let (name, answer) = self.parse_toml_entry(&key, value)?;
            answers.insert(name, answer);
        }
        Ok(answers)
    }

    fn parse_toml_entry(&self, key: &str, value: toml::Value) -> Result<(&str, Answer)> {
        let question = self
            .0
            .iter()
            .find(|q| q.name == key)
            .with_context(|| self.answers_help())?;
        let name = question.name.as_str();
        ensure!(
            question.kind != Kind::Variable,
            "set `{name}` with `holo env set {name}`"
        );
        let answer = toml_value_to_answer(name, value)?;
        question
            .validate_answer(&answer)
            .with_context(|| format!("invalid answer for `{name}`"))?;
        Ok((name, answer))
    }

    fn parse_set(&self, cli: &[String]) -> Result<BTreeMap<&str, Answer>> {
        let mut answers = BTreeMap::new();
        for arg in cli {
            let (name, text) = arg.split_once('=').with_context(|| self.set_help())?;
            let question = self
                .0
                .iter()
                .find(|q| q.name == name)
                .with_context(|| self.set_help())?;
            ensure!(
                question.kind != Kind::Variable,
                "set `{name}` with `holo env set {name}`"
            );
            ensure!(
                !answers.contains_key(name),
                "--set answers `{name}` more than once"
            );
            let answer = question
                .parse_answer(text, false)
                .with_context(|| format!("invalid --set answer for `{name}`"))?;
            answers.insert(question.name.as_str(), answer);
        }
        Ok(answers)
    }

    fn question_names(&self) -> String {
        self.0
            .iter()
            .map(|q| q.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn answers_help(&self) -> String {
        let names = self.question_names();
        if names.is_empty() {
            return "this template has no questions".to_owned();
        }
        format!("answers must name a question from this template: {names}")
    }

    fn set_help(&self) -> String {
        let names = self.question_names();
        if names.is_empty() {
            return "this template has no questions".to_owned();
        }
        format!("use --set <question>=<answer> with a question from this template: {names}")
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

    fn validate_answer(&self, answer: &Answer) -> Result<()> {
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

    fn resolve_answer(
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

    fn applies(&self, answers: &Answers) -> bool {
        self.when.as_ref().is_none_or(|when| {
            when.iter()
                .all(|(name, value)| answers.get(name) == Some(value))
        })
    }

    fn default_for(&self, service: &str, stored: Option<&Answer>) -> Result<Option<Answer>> {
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
    fn samples(&self, service: &str) -> Result<Vec<Answer>> {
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

    fn parse_answer(&self, text: &str, interactive: bool) -> Result<Answer> {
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

    fn set_hint(&self) -> String {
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

fn collect_variable(
    question: &Question,
    variable_is_set: Option<&dyn Fn(&str) -> bool>,
    prompts: &mut Prompts<'_>,
    variables: &mut BTreeMap<String, String>,
) -> Result<()> {
    let Some(is_set) = variable_is_set else {
        return Ok(());
    };
    if let Some(value) = prompts.variable(question, is_set)? {
        variables.insert(question.name.clone(), value);
    }
    Ok(())
}

/// Reports malformed TOML using only fixed text and the 1-based line number,
/// never calling `toml::de::Error::message()`, which can quote offending values.
fn toml_parse_error(text: &str, err: &toml::de::Error) -> anyhow::Error {
    match err.span() {
        Some(span) => {
            let offset = span.start.min(text.len());
            let line = text.as_bytes()[..offset]
                .split(|&byte| byte == b'\n')
                .count();
            anyhow!("invalid TOML at line {line}")
        }
        None => anyhow!("invalid TOML"),
    }
}

fn toml_value_to_answer(name: &str, value: toml::Value) -> Result<Answer> {
    match value {
        toml::Value::String(text) => Ok(Answer::Text(text)),
        toml::Value::Boolean(flag) => Ok(Answer::Bool(flag)),
        _ => bail!("invalid answer for `{name}`: answers in TOML must be strings or booleans"),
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

/// Answers are serialized as a JSON object in question order.
#[derive(Clone, Default)]
pub(crate) struct Answers(Vec<(String, Answer)>);

impl Answers {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, name: &str) -> Option<&Answer> {
        self.0
            .iter()
            .find_map(|(key, answer)| (key == name).then_some(answer))
    }
}

impl fmt::Display for Answers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, (name, answer)) in self.0.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(f, "{separator}{name}={answer}")?;
        }
        Ok(())
    }
}

impl Serialize for Answers {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, answer) in &self.0 {
            map.serialize_entry(name, answer)?;
        }
        map.end()
    }
}

#[derive(Default)]
pub(crate) struct Responses {
    pub(crate) answers: Answers,
    pub(crate) variables: BTreeMap<String, String>,
}

/// What [`Questions::update`] found.
#[derive(Default)]
pub(crate) struct Update {
    pub(crate) answers: Answers,
    /// The new questions, with the default that each got.
    pub(crate) defaults: Vec<(String, Answer)>,
    /// The variables of the `variable` questions that apply.
    pub(crate) variables: Vec<String>,
}

pub(crate) struct Prompts<'a> {
    pub(crate) terminal: bool,
    pub(crate) echo_fd: Option<BorrowedFd<'a>>,
    pub(crate) input: &'a mut dyn BufRead,
    pub(crate) output: &'a mut dyn Write,
}

/// Disables terminal echo while reading a secret answer and restores the
/// previous terminal settings on drop, even on I/O errors or EOF.
struct EchoGuard<'a> {
    fd: BorrowedFd<'a>,
    saved: Termios,
}

impl<'a> EchoGuard<'a> {
    fn disable(fd: BorrowedFd<'a>) -> io::Result<Self> {
        let saved = tcgetattr(fd).map_err(io::Error::from)?;
        let mut next = saved.clone();
        next.local_modes.remove(LocalModes::ECHO);
        tcsetattr(fd, OptionalActions::Now, &next).map_err(io::Error::from)?;
        Ok(Self { fd, saved })
    }
}

impl Drop for EchoGuard<'_> {
    fn drop(&mut self) {
        let _ = tcsetattr(self.fd, OptionalActions::Now, &self.saved);
    }
}

impl Prompts<'_> {
    fn answer(&mut self, question: &Question, default: Option<Answer>) -> Result<Option<Answer>> {
        if !self.terminal {
            if let Some(answer) = &default {
                note!("{}: using {answer}", question.name);
            }
            return Ok(default);
        }
        loop {
            self.show(question, default.as_ref())?;
            let input = self.read(false)?;
            if input.is_empty() && default.is_some() {
                return Ok(default);
            }
            match question.parse_answer(&input, true) {
                Ok(answer) => return Ok(Some(answer)),
                Err(err) => writeln!(self.output, "{err}")?,
            }
        }
    }

    fn variable(
        &mut self,
        question: &Question,
        is_set: impl Fn(&str) -> bool,
    ) -> Result<Option<String>> {
        let name = &question.name;
        if is_set(name) {
            return Ok(None);
        }
        if self.terminal {
            loop {
                self.show(question, None)?;
                let input = self.read(question.secret == Some(true))?;
                if input.is_empty() {
                    break;
                }
                if input.contains('\0') {
                    writeln!(self.output, "a variable value cannot contain a NUL byte")?;
                } else {
                    return Ok(Some(input));
                }
            }
        }
        note!("run `holo env set {name}` to set {name}");
        Ok(None)
    }

    fn show(&mut self, question: &Question, default: Option<&Answer>) -> Result<()> {
        writeln!(self.output, "{}", question.ask)?;
        for (index, choice) in question.choices.iter().flatten().enumerate() {
            write!(self.output, "  {}. {}", index + 1, choice.value)?;
            if let Some(label) = &choice.label {
                write!(self.output, " ({label})")?;
            }
            writeln!(self.output)?;
        }
        match (default, &question.example, question.kind) {
            (Some(Answer::Bool(true)), _, _) => write!(self.output, "[Y/n] ")?,
            (Some(Answer::Bool(false)), _, _) => write!(self.output, "[y/N] ")?,
            (Some(default), _, _) => write!(self.output, "[{default}] ")?,
            (None, Some(example), _) => write!(self.output, "(for example {example}) ")?,
            (None, None, Kind::YesNo) => write!(self.output, "[y/n] ")?,
            (None, None, Kind::Variable) => write!(self.output, "[Enter to skip] ")?,
            (None, None, Kind::Text | Kind::Choice) => {}
        }
        write!(self.output, "> ")?;
        self.output.flush()?;
        Ok(())
    }

    fn read(&mut self, secret: bool) -> Result<String> {
        let echo = if secret {
            self.echo_fd
                .map(EchoGuard::disable)
                .transpose()
                .context("failed to disable terminal echo for the secret answer")?
        } else {
            None
        };
        let mut input = String::new();
        let read = self.input.read_line(&mut input);
        drop(echo);
        if secret {
            writeln!(self.output)?;
        }
        read.context(if secret {
            "failed to read the secret answer"
        } else {
            "failed to read an answer"
        })?;
        ensure!(
            input.ends_with('\n'),
            "reached the end of input while reading an answer"
        );
        input.pop();
        if input.ends_with('\r') {
            input.pop();
        }
        Ok(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICK: &str = r#"
[[questions]]
name = "access"
ask = "How should the app be reached?"
type = "choice"
choices = [{ value = "1", label = "Local" }, { value = "caddy", label = "Through Caddy" }, { value = "2", label = "Isolated" }]
default = "1"
"#;
    const TEXT: &str = r#"
[[questions]]
name = "hostname"
ask = "Which hostname?"
type = "text"
default = "[[ name ]].${HOLO_PUBLIC_DOMAIN}"
when = { access = "caddy" }
"#;
    const BOOL: &str = r#"
[[questions]]
name = "gpu"
ask = "Enable the GPU?"
type = "yes-no"
default = false
"#;
    const VAR: &str = r#"
[[questions]]
name = "APP_CLAIM"
ask = "Enter the claim"
type = "variable"
secret = true
"#;

    fn metadata(questions: &str) -> Result<Metadata> {
        Metadata::parse(&format!("description = 'Example app'\n{questions}"))
    }

    fn ask_test(
        questions: &str,
        set: &[&str],
        stored: &BTreeMap<String, Answer>,
        terminal: bool,
        input: &str,
    ) -> (Result<Responses>, String) {
        let mut input = input.as_bytes();
        let mut output = Vec::new();
        let mut prompts = Prompts {
            terminal,
            echo_fd: None,
            input: &mut input,
            output: &mut output,
        };
        let set: Vec<_> = set.iter().map(ToString::to_string).collect();
        let result = metadata(questions).unwrap().questions.ask(
            "app-kids",
            &set,
            stored,
            |_| false,
            &mut prompts,
        );
        (result, String::from_utf8(output).unwrap())
    }

    fn assert_bad(questions: &str, message: &str) {
        let error = metadata(questions).unwrap_err();
        assert!(format!("{error:#}").contains(message), "{error:#}");
    }

    #[test]
    fn rejects_unknown_metadata_and_question_keys_or_types() {
        assert_bad("platforms = [\"linux\"]", "platforms");
        assert_bad(&format!("{BOOL}\noptional = true"), "optional");
        let bad_kind = BOOL.replace("yes-no", "number");
        assert_bad(&bad_kind, "number");
        assert_bad(&bad_kind, "gpu");
        assert_bad(
            &PICK.replace("label = \"Local\"", "colour = \"blue\""),
            "colour",
        );
    }

    #[test]
    fn validates_question_names_counts_and_prompts() {
        for invalid in [
            "",
            "_gpu",
            "1gpu",
            "GPU",
            "a-b",
            "name",
            "not",
            "true",
            "for",
            &"a".repeat(33),
        ] {
            assert_bad(
                &BOOL.replace("name = \"gpu\"", &format!("name = \"{invalid}\"")),
                "invalid question name",
            );
        }
        assert_bad(&VAR.replace("APP_CLAIM", "HOLO_DATA_DIR"), "HOLO_DATA_DIR");
        assert_bad(
            &VAR.replace("APP_CLAIM", "lowercase"),
            "invalid question name",
        );
        assert_bad(&format!("{BOOL}{BOOL}"), "duplicate question");
        assert_bad(&BOOL.repeat(21), "at most 20 questions");

        for invalid in ["", "One\\nTwo", "One\\tTwo", &"a".repeat(201)] {
            assert_bad(
                &BOOL.replace("Enable the GPU?", invalid),
                "ask must be one line",
            );
        }
        metadata(&BOOL.replace("Enable the GPU?", &"é".repeat(200))).unwrap();
        let questions = (0..20)
            .map(|index| BOOL.replace("name = \"gpu\"", &format!("name = \"gpu_{index}\"")))
            .collect::<String>();
        assert_eq!(metadata(&questions).unwrap().questions.0.len(), 20);
    }

    #[test]
    fn validates_required_and_type_specific_keys() {
        assert_bad(
            &BOOL.replace("default = false", "default = 'false'"),
            "invalid default",
        );
        assert_bad(
            &BOOL.replace("default = false", "example = 'yes'"),
            "does not take `example`",
        );
        assert_bad(&format!("{BOOL}\nchoices = []"), "does not take `choices`");
        assert_bad(&format!("{BOOL}\nsecret = true"), "does not take `secret`");
        assert_bad(
            &format!("{VAR}\ndefault = 'claim'"),
            "does not take a default",
        );
        assert_bad(&VAR.replace("secret = true", "secret = 'true'"), "boolean");
        assert_bad(&PICK.replace("choices = [{ value = \"1\", label = \"Local\" }, { value = \"caddy\", label = \"Through Caddy\" }, { value = \"2\", label = \"Isolated\" }]\n", ""), "2 to 20 choices");
        let no_default = TEXT
            .lines()
            .filter(|line| !line.starts_with("default") && !line.starts_with("when"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_bad(&no_default, "needs a default or an example");
        assert_bad(&format!("{no_default}\nexample = ''"), "invalid example");
        metadata(&format!("{no_default}\nexample = 'example.com'")).unwrap();
    }

    #[test]
    fn validates_choice_values_labels_and_defaults() {
        for value in [
            "''",
            "'bad\"quote'",
            "'bad\\slash'",
            "\"bad\\nline\"",
            &format!("'{}'", "a".repeat(201)),
        ] {
            assert_bad(
                &PICK.replace("value = \"2\"", &format!("value = {value}")),
                "invalid choice value",
            );
        }
        assert_bad(
            &PICK.replace("default = \"1\"", "default = 'unknown'"),
            "invalid default",
        );
        assert_bad(&PICK.replace("Local", &"a".repeat(101)), "choice label");
        let choices = vec!["{ value = 'example' }"; 21].join(", ");
        let question = format!(
            "[[questions]]\nname = 'access'\nask = 'Choose'\ntype = 'choice'\nchoices = [{choices}]"
        );
        assert_bad(&question, "2 to 20 choices");
    }

    #[test]
    fn validates_conditions_against_earlier_eligible_answers() {
        assert_bad(&format!("{TEXT}{PICK}"), "earlier choice or yes-no");
        for (condition, reason) in [
            ("{}", "at least one"),
            ("{ access = 'unknown' }", "invalid when answer"),
            ("{ access = false }", "invalid when answer"),
            ("{ gpu = 'true' }", "invalid when answer"),
            ("{ hostname = 'example.com' }", "earlier choice or yes-no"),
            ("{ APP_CLAIM = 'example' }", "earlier choice or yes-no"),
        ] {
            let text = TEXT.replace("{ access = \"caddy\" }", condition);
            assert_bad(&format!("{PICK}{BOOL}{VAR}{text}"), reason);
        }
        let text = TEXT.replace("{ access = \"caddy\" }", "{ access = 'caddy', gpu = true }");
        let (result, _) = ask_test(
            &format!("{PICK}{BOOL}{text}"),
            &["access=caddy"],
            &BTreeMap::new(),
            false,
            "",
        );
        let answers = result.unwrap().answers;
        assert!(answers.get("hostname").is_none());
        let (result, _) = ask_test(
            &format!("{PICK}{BOOL}{text}"),
            &["access=caddy", "gpu=true"],
            &BTreeMap::new(),
            false,
            "",
        );
        assert_eq!(
            result.unwrap().answers.get("hostname"),
            Some(&Answer::Text("app-kids.${HOLO_PUBLIC_DOMAIN}".to_owned()))
        );
    }

    #[test]
    fn prompts_in_order_and_takes_defaults_and_choice_values_before_numbers() {
        let questions = format!("{PICK}{TEXT}{BOOL}");
        let (result, output) = ask_test(&questions, &[], &BTreeMap::new(), true, "2\nn\n");
        let answers = result.unwrap().answers;
        assert_eq!(
            serde_json::to_string(&answers).unwrap(),
            r#"{"access":"2","gpu":false}"#
        );
        assert!(
            output.contains("1. 1 (Local)\n  2. caddy (Through Caddy)\n  3. 2 (Isolated)"),
            "{output}"
        );
        assert!(
            output.contains("[1]") && !output.contains("Which hostname?"),
            "{output}"
        );

        let (result, output) = ask_test(&questions, &[], &BTreeMap::new(), true, "\n\n");
        assert_eq!(
            serde_json::to_string(&result.unwrap().answers).unwrap(),
            r#"{"access":"1","gpu":false}"#
        );
        assert!(output.contains("[y/N]"), "{output}");

        let (result, _) = ask_test(&questions, &[], &BTreeMap::new(), true, "3\nY\n");
        assert_eq!(
            serde_json::to_string(&result.unwrap().answers).unwrap(),
            r#"{"access":"2","gpu":true}"#
        );
    }

    #[test]
    fn invalid_text_prompts_again_and_eof_aborts() {
        let text = TEXT
            .replace(
                "default = \"[[ name ]].${HOLO_PUBLIC_DOMAIN}\"",
                "example = 'example.com'",
            )
            .replace("when = { access = \"caddy\" }", "");
        let (result, output) =
            ask_test(&text, &[], &BTreeMap::new(), true, "a\"b\nexample.com\r\n");
        assert_eq!(
            result.unwrap().answers.get("hostname"),
            Some(&Answer::Text("example.com".to_owned()))
        );
        assert_eq!(output.matches("Which hostname?").count(), 2, "{output}");
        assert!(
            output.contains("for example example.com") && output.contains("cannot hold `\"`"),
            "{output}"
        );
        assert!(!output.contains("a\"b"), "{output}");

        for input in ["", "example.com"] {
            let (result, _) = ask_test(&text, &[], &BTreeMap::new(), true, input);
            assert!(result.err().unwrap().to_string().contains("end of input"));
        }
    }

    #[test]
    fn allows_an_empty_answer_only_with_an_empty_default() {
        let questions = format!("{PICK}{TEXT}");
        let (result, _) = ask_test(
            &questions,
            &["access=caddy", "hostname="],
            &BTreeMap::new(),
            false,
            "",
        );
        assert!(format!("{:#}", result.err().unwrap()).contains("1 to 200"));
        let questions = questions.replace("[[ name ]].${HOLO_PUBLIC_DOMAIN}", "");
        let (result, _) = ask_test(
            &questions,
            &["access=caddy", "hostname="],
            &BTreeMap::new(),
            false,
            "",
        );
        assert_eq!(
            serde_json::to_string(&result.unwrap().answers).unwrap(),
            r#"{"access":"caddy","hostname":""}"#
        );
    }

    #[test]
    fn invalid_set_arguments_expose_no_answer_and_ask_nothing() {
        let questions = format!("{PICK}{TEXT}{BOOL}{VAR}");
        for (set, reason) in [
            (&["example-value"][..], "access, hostname, gpu, APP_CLAIM"),
            (
                &["example-value=example-value"],
                "access, hostname, gpu, APP_CLAIM",
            ),
            (&["APP_CLAIM=example-value"], "holo env set APP_CLAIM"),
            (&["access=caddy", "access=example-value"], "more than once"),
            (&["access=example-value"], "choose one of"),
            (&["access=3"], "choose one of"),
            (&["gpu=y"], "yes, no, true or false"),
            (
                &["access=1", "hostname=example-value"],
                "condition is false",
            ),
        ] {
            let (result, output) = ask_test(&questions, set, &BTreeMap::new(), true, "unused\n");
            let error = format!("{:#}", result.err().unwrap());
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("example-value"), "{error}");
            assert!(output.is_empty(), "{output}");
        }
    }

    #[test]
    fn set_skips_questions_and_nonterminal_reports_every_missing_answer() {
        let (result, output) = ask_test(
            &format!("{PICK}{TEXT}{BOOL}"),
            &["access=caddy", "gpu=yes"],
            &BTreeMap::new(),
            true,
            "\n",
        );
        assert_eq!(
            serde_json::to_string(&result.unwrap().answers).unwrap(),
            r#"{"access":"caddy","hostname":"app-kids.${HOLO_PUBLIC_DOMAIN}","gpu":true}"#
        );
        assert!(output.contains("Which hostname?"), "{output}");
        assert!(
            !output.contains("How should") && !output.contains("Enable the GPU?"),
            "{output}"
        );

        let no_default = format!("{PICK}{BOOL}")
            .lines()
            .filter(|line| !line.starts_with("default"))
            .collect::<Vec<_>>()
            .join("\n");
        let (result, output) = ask_test(&no_default, &[], &BTreeMap::new(), false, "");
        let error = result.err().unwrap().to_string();
        assert!(
            error.contains("--set access=<answer> (1, caddy, 2)")
                && error.contains("--set gpu=<answer>"),
            "{error}"
        );
        assert!(output.is_empty(), "{output}");
    }

    #[test]
    fn stored_answers_become_defaults_without_guessing_for_a_removed_choice() {
        let (result, _) = ask_test(
            PICK,
            &[],
            &BTreeMap::from([("access".to_owned(), Answer::Text("caddy".to_owned()))]),
            true,
            "\n",
        );
        assert_eq!(
            result.unwrap().answers.get("access"),
            Some(&Answer::Text("caddy".to_owned()))
        );
        let (result, _) = ask_test(
            PICK,
            &[],
            &BTreeMap::from([("access".to_owned(), Answer::Text("beta".to_owned()))]),
            false,
            "",
        );
        let error = result.err().unwrap().to_string();
        assert!(error.contains("--set access=<answer>"), "{error}");
    }

    #[test]
    fn variables_are_separate_and_secret_input_uses_the_shared_reader() {
        let questions = metadata(&format!("{BOOL}{VAR}")).unwrap().questions;
        let mut input = &b"n\nexample-claim\n"[..];
        let mut output = Vec::new();
        let mut prompts = Prompts {
            terminal: true,
            echo_fd: None,
            input: &mut input,
            output: &mut output,
        };
        let responses = questions
            .ask("app", &[], &BTreeMap::new(), |_| false, &mut prompts)
            .unwrap();
        assert_eq!(
            responses.variables,
            BTreeMap::from([("APP_CLAIM".to_owned(), "example-claim".to_owned())])
        );
        assert_eq!(
            serde_json::to_string(&responses.answers).unwrap(),
            r#"{"gpu":false}"#
        );
        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("Enter the claim") && !output.contains("example-claim"),
            "{output}"
        );

        // EOF during a secret prompt aborts uniformly with normal prompts.
        let (eof, _) = ask_test(VAR, &[], &BTreeMap::new(), true, "");
        assert!(eof.err().unwrap().to_string().contains("end of input"));
    }

    #[test]
    fn rejects_duplicate_choice_values() {
        let dup = r#"
[[questions]]
name = "access"
ask = "How?"
type = "choice"
choices = [{ value = "lan" }, { value = "lan", label = "Again" }]
"#;
        assert_bad(dup, "duplicate choice value \"lan\"");
    }

    struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn nonterminal_reports_the_default_and_how_to_set_an_unset_variable() {
        use std::sync::Mutex;

        let logs = std::sync::Arc::new(Mutex::new(Vec::new()));
        let writer = std::sync::Arc::clone(&logs);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || LogBuffer(std::sync::Arc::clone(&writer)))
            .finish();
        let (responses, _) = tracing::subscriber::with_default(subscriber, || {
            ask_test(&format!("{BOOL}{VAR}"), &[], &BTreeMap::new(), false, "")
        });
        let responses = responses.unwrap();
        assert_eq!(
            serde_json::to_string(&responses.answers).unwrap(),
            r#"{"gpu":false}"#
        );
        assert!(responses.variables.is_empty());
        let logs = logs.lock().unwrap();
        let logs = std::str::from_utf8(&logs).unwrap();
        assert!(logs.contains("gpu: using false"), "{logs}");
        assert!(logs.contains("holo env set APP_CLAIM"), "{logs}");
    }

    #[test]
    fn skips_known_variables_and_allows_unset_variables_without_an_answer() {
        let questions = metadata(VAR).unwrap().questions;
        for (terminal, configured, prompted) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let mut input = if prompted { &b"\n"[..] } else { &b""[..] };
            let mut output = Vec::new();
            let mut prompts = Prompts {
                terminal,
                echo_fd: None,
                input: &mut input,
                output: &mut output,
            };
            let responses = questions
                .ask(
                    "app",
                    &[],
                    &BTreeMap::new(),
                    |name| configured && name == "APP_CLAIM",
                    &mut prompts,
                )
                .unwrap();
            assert!(responses.variables.is_empty());
            assert_eq!(serde_json::to_string(&responses.answers).unwrap(), "{}");
            assert_eq!(
                String::from_utf8(output)
                    .unwrap()
                    .contains("Enter the claim"),
                prompted
            );
        }
    }

    #[test]
    fn resolves_flat_toml_answers_set_overrides_and_defaults_without_variable_notes() {
        use std::sync::Mutex;

        let questions = metadata(&format!("{PICK}{TEXT}{BOOL}{VAR}"))
            .unwrap()
            .questions;
        let logs = std::sync::Arc::new(Mutex::new(Vec::new()));
        let writer = std::sync::Arc::clone(&logs);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || LogBuffer(std::sync::Arc::clone(&writer)))
            .finish();
        let answers = tracing::subscriber::with_default(subscriber, || {
            questions
                .resolve_answers(
                    "app-kids",
                    Some("access = '1'\ngpu = true\n"),
                    &["access=caddy".to_owned()],
                )
                .unwrap()
        });
        assert_eq!(
            serde_json::to_string(&answers).unwrap(),
            r#"{"access":"caddy","hostname":"app-kids.${HOLO_PUBLIC_DOMAIN}","gpu":true}"#
        );
        let logs = logs.lock().unwrap();
        let logs = std::str::from_utf8(&logs).unwrap();
        assert!(
            logs.contains("hostname: using app-kids.${HOLO_PUBLIC_DOMAIN}"),
            "{logs}"
        );
        assert!(!logs.contains("holo env set APP_CLAIM"), "{logs}");
    }

    #[test]
    fn rejects_invalid_toml_answers_and_redacts_values_keys_and_source() {
        let questions = metadata(&format!("{PICK}{TEXT}{BOOL}{VAR}"))
            .unwrap()
            .questions;
        let cases: [(&str, &str, &[&str]); 12] = [
            ("gpu = 'yes'\n", "use a boolean in TOML", &["'yes'"]),
            ("gpu = 1\n", "strings or booleans", &[]),
            ("access = ['caddy']\n", "strings or booleans", &["caddy"]),
            (
                "[answers]\naccess = 'example-secret'\n",
                "access, hostname, gpu, APP_CLAIM",
                &["[answers]", "example-secret"],
            ),
            (
                "[access]\nmode = 'example-secret'\n",
                "strings or booleans",
                &["mode", "example-secret"],
            ),
            (
                "secret_token = 'example-secret'\n",
                "access, hostname, gpu, APP_CLAIM",
                &["secret_token", "example-secret"],
            ),
            (
                "APP_CLAIM = 'example-secret'\n",
                "holo env set APP_CLAIM",
                &["example-secret"],
            ),
            (
                "access = 'caddy'\nhostname = 'a\"example-secret'\n",
                "cannot hold `\"`",
                &["example-secret"],
            ),
            (
                "access = '1'\nhostname = 'example-secret'\n",
                "`hostname` cannot be answered because its condition is false",
                &["--set", "example-secret"],
            ),
            (
                "access = '1'\nAPP_CLAIM = 99999999999999999999999\n",
                "invalid TOML at line 2",
                &["99999999999999999999999", "APP_CLAIM"],
            ),
            (
                "access = '1'\naccess = 'caddy'\n",
                "invalid TOML at line 2",
                &["caddy"],
            ),
            (
                "access = '1'\nsecret = \"unterminated\n",
                "invalid TOML at line 2",
                &["unterminated", "secret"],
            ),
        ];
        for (toml_text, expected, forbidden) in cases {
            let err = format!(
                "{:#}",
                questions
                    .resolve_answers("app", Some(toml_text), &[])
                    .err()
                    .unwrap()
            );
            assert!(err.contains(expected), "{toml_text:?} -> {err}");
            for secret in forbidden {
                assert!(
                    !err.contains(secret),
                    "{toml_text:?} leaked {secret:?} in {err}"
                );
            }
        }
    }

    #[test]
    fn rejects_when_excluded_answer_after_set_override_and_missing_required() {
        let questions = metadata(&format!("{PICK}{TEXT}{BOOL}")).unwrap().questions;
        let err = format!(
            "{:#}",
            questions
                .resolve_answers(
                    "app",
                    Some("access = 'caddy'\nhostname = 'app.example.com'\n"),
                    &["access=1".to_owned()],
                )
                .err()
                .unwrap()
        );
        assert!(
            err.contains("`hostname` cannot be answered because its condition is false"),
            "{err}"
        );
        assert!(!err.contains("--set"), "{err}");

        let err = format!(
            "{:#}",
            questions
                .resolve_answers(
                    "app",
                    Some("access = '1'\n"),
                    &["access=caddy".to_owned(), "access=2".to_owned()],
                )
                .err()
                .unwrap()
        );
        assert!(err.contains("more than once"), "{err}");

        let no_default = format!("{PICK}{BOOL}")
            .lines()
            .filter(|line| !line.starts_with("default"))
            .collect::<Vec<_>>()
            .join("\n");
        let err = format!(
            "{:#}",
            metadata(&no_default)
                .unwrap()
                .questions
                .resolve_answers("app", Some(""), &[])
                .err()
                .unwrap()
        );
        assert!(
            err.contains("--set access=<answer> (1, caddy, 2)")
                && err.contains("--set gpu=<answer>"),
            "{err}"
        );
    }
}
