//! Template metadata, validation and collection of answers.

mod prompt;
mod schema;

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::ser::SerializeMap as _;
use serde::{Deserialize, Serialize, Serializer};

pub(crate) use self::prompt::Prompts;

#[derive(Clone, Debug)]
pub(crate) struct Metadata {
    pub(crate) description: String,
    pub(crate) questions: Questions,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
pub(crate) struct Questions(pub(super) Vec<Question>);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Question {
    pub(super) name: String,
    pub(super) ask: String,
    #[serde(rename = "type")]
    pub(super) kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) default: Option<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) when: Option<BTreeMap<String, Answer>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) choices: Option<Vec<Choice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) example: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) secret: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    Text,
    Choice,
    YesNo,
    Variable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Choice {
    pub(super) value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) label: Option<String>,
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
        let mut pending = vec![(self.0.as_slice(), Answers::default())];
        while let Some((rest, answers)) = pending.pop() {
            let Some((question, tail)) = rest.split_first() else {
                if complete.len() == limit {
                    return Ok((complete, true));
                }
                complete.push(answers);
                continue;
            };
            if question.kind == Kind::Variable || !question.applies(&answers) {
                pending.push((tail, answers));
                continue;
            }
            // The last one pushed comes first.
            for answer in question.samples(service)?.into_iter().rev() {
                let mut answers = answers.clone();
                answers.0.push((question.name.clone(), answer));
                pending.push((tail, answers));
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

/// Answers are serialized as a JSON object in question order.
#[derive(Clone, Default)]
pub(crate) struct Answers(Vec<(String, Answer)>);

impl Answers {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Answer> {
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

#[cfg(test)]
mod tests {
    use std::io::Write;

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
        let mut output = BoundedOutput::default();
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
        (result, String::from_utf8(output.0).unwrap())
    }

    #[derive(Default)]
    struct BoundedOutput(Vec<u8>);

    impl Write for BoundedOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            const LIMIT: usize = 64 * 1024;
            if self.0.len().saturating_add(bytes.len()) > LIMIT {
                return Err(io::Error::other("prompt test output exceeded limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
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
            (&["gpu=n"], "yes, no, true or false"),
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
        let mut output = BoundedOutput::default();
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
        let output = String::from_utf8(output.0).unwrap();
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
            let mut output = BoundedOutput::default();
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
                String::from_utf8(output.0)
                    .unwrap()
                    .contains("Enter the claim"),
                prompted
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_cli_answers_override_toml_without_losing_other_answers_or_equals_signs(
            value in "[a-z0-9_=é]{1,32}", gpu in proptest::bool::ANY,
        ) {
            let questions = metadata(&format!("{PICK}{TEXT}{BOOL}")).unwrap().questions;
            let file = format!("access = 'caddy'\nhostname = 'original'\ngpu = {gpu}\n");
            let replacement = format!("prefix={value}");
            let set = [format!("hostname={replacement}")];
            let answers = questions.resolve_answers("web", Some(&file), &set).unwrap();
            assert_eq!(
                serde_json::to_value(answers).unwrap(),
                serde_json::json!({
                    "access": "caddy", "hostname": replacement, "gpu": gpu,
                })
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

    #[test]
    fn answers_is_empty_reflects_whether_any_answers_are_recorded() {
        assert!(Answers::default().is_empty());
        let non_empty = Answers(vec![("gpu".to_owned(), Answer::Bool(false))]);
        assert!(!non_empty.is_empty());
    }
}
