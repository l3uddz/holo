use std::collections::HashSet;

use clap::{Arg, ArgAction, Command};

use crate::action;
use crate::form::Field;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prefill {
    Stack,
    Target,
    Service,
}

const PREFILLS: &[(&str, &str, Prefill)] = &[
    ("docker up", "stacks", Prefill::Stack),
    ("docker down", "stacks", Prefill::Stack),
    ("docker config", "stacks", Prefill::Stack),
    ("docker ls", "stacks", Prefill::Stack),
    ("docker ps", "stacks", Prefill::Stack),
    ("stack rm", "name", Prefill::Stack),
    ("stack enable", "name", Prefill::Stack),
    ("stack disable", "name", Prefill::Stack),
    ("docker new", "target", Prefill::Target),
    ("docker logs", "service", Prefill::Service),
    ("docker restart", "service", Prefill::Service),
    ("docker exec", "service", Prefill::Service),
    ("docker enable", "service", Prefill::Service),
    ("docker disable", "service", Prefill::Service),
    ("docker configure", "service", Prefill::Service),
    ("docker override", "service", Prefill::Service),
];

const EXCLUDED: &[(&str, &str)] = &[
    ("env set", "value"),
    ("docker new", "set"),
    ("docker configure", "set"),
    ("docker override", "labels"),
    ("docker override", "envs"),
    ("docker override", "unset_labels"),
    ("docker override", "unset_envs"),
    ("docker override", "compose_service"),
];

/// The about text of an entry whose form leaves out the arguments that the
/// command's own about text describes.
const ABOUTS: &[(&str, &str)] = &[(
    "docker override",
    "Edit compose.local.yml in your editor, then validate the stack",
)];

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) entries: Vec<Entry>,
    pub(crate) version: String,
    builtins: HashSet<String>,
}

pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) about: String,
    pub(crate) usage: String,
    pub(crate) fields: Vec<Field>,
    pub(crate) plugin: bool,
}

impl Catalog {
    pub(crate) fn new(command: &Command) -> Self {
        let mut entries = Vec::new();
        visit(command, "", &mut |path, command, leaf| {
            if has_entry(command, leaf) {
                entries.push(Entry::builtin(path, command));
            }
        });
        entries.push(Entry::plugin());
        let builtins = command
            .get_subcommands()
            .flat_map(|child| std::iter::once(child.get_name()).chain(child.get_all_aliases()))
            .map(str::to_owned)
            .collect();
        Self {
            entries,
            builtins,
            version: command.get_version().unwrap_or_default().to_owned(),
        }
    }

    /// The entries that match `query`, best match first. Entries that match
    /// equally well keep the catalog's order.
    pub(crate) fn matching(&self, query: &str) -> impl Iterator<Item = (usize, &Entry)> + use<'_> {
        let query = query.to_lowercase();
        let mut ranked: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((rank(&entry.path, &query)?, index, entry)))
            .collect();
        ranked.sort_by_key(|&(rank, index, _)| (rank, index));
        ranked.into_iter().map(|(_, index, entry)| (index, entry))
    }

    pub(crate) fn valid_plugin(&self, name: Option<&str>) -> bool {
        name.is_some_and(|name| holo_update::is_plugin_name(name) && !self.builtins.contains(name))
    }
}

impl Entry {
    fn builtin(path: &str, command: &Command) -> Self {
        let mut fields: Vec<_> = command
            .get_arguments()
            .filter(|arg| visible_arg(path, arg))
            .collect();
        // Keep the local options in clap's order between positionals and globals.
        fields.sort_by_key(|arg| match arg.get_id().as_str() {
            "verbose" if arg.is_global_set() => (2, 0),
            "quiet" if arg.is_global_set() => (2, 1),
            _ => arg.get_index().map_or((1, 0), |index| (0, index)),
        });
        Self {
            path: path.into(),
            about: about(path, command),
            usage: usage(path, command),
            fields: fields.into_iter().filter_map(Field::from_arg).collect(),
            plugin: false,
        }
    }

    fn plugin() -> Self {
        Self {
            path: "run a plugin".into(),
            about: "Run an installed or external holo plugin".into(),
            usage: "Usage: holo <name> [arguments]".into(),
            fields: vec![
                Field::text("name", "Name of the plugin", true, false),
                Field::text(
                    "arguments",
                    "Plugin arguments, separated by spaces",
                    false,
                    true,
                ),
            ],
            plugin: true,
        }
    }

    pub(crate) fn prefill(&self, id: &str) -> Option<Prefill> {
        PREFILLS
            .iter()
            .find_map(|&(path, arg, prefill)| (path == self.path && arg == id).then_some(prefill))
    }
}

/// How well `path` matches the lowercase `query`, lower is better, or
/// `None` when it does not match: the whole path, a whole word, the start
/// of the path, the start of a word, any part, then letters in order from
/// the start of a word (see [`letters_match`]).
fn rank(path: &str, query: &str) -> Option<u8> {
    let path = path.to_lowercase();
    let mut words = path.split(' ');
    let rank = if path == query {
        0
    } else if words.clone().any(|word| word == query) {
        1
    } else if path.starts_with(query) {
        2
    } else if words.any(|word| word.starts_with(query)) {
        3
    } else if path.contains(query) {
        4
    } else {
        let words: Vec<Vec<char>> = path.split(' ').map(|word| word.chars().collect()).collect();
        if !letters_match(&words, query) {
            return None;
        }
        5
    };
    Some(rank)
}

/// Whether the letters of `query`, without spaces, appear in order in
/// `words`: the first one starts a word, and each later one comes later in
/// the same word or starts a later word. So `dup` matches `docker up`, but
/// `up` does not match `run a plugin`.
fn letters_match(words: &[Vec<char>], query: &str) -> bool {
    let query: Vec<char> = query.chars().filter(|ch| !ch.is_whitespace()).collect();
    (0..words.len()).any(|word| from_start(words, word, &query))
}

/// Whether `query` matches from the start of `words[word]`.
fn from_start(words: &[Vec<char>], word: usize, query: &[char]) -> bool {
    let Some((first, rest)) = query.split_first() else {
        return true;
    };
    words[word].first() == Some(first) && from(words, word, 1, rest)
}

/// Whether `query` matches after position `at` of `words[word]`: each
/// letter comes later in that word, or starts a later word.
fn from(words: &[Vec<char>], word: usize, at: usize, query: &[char]) -> bool {
    let Some((first, rest)) = query.split_first() else {
        return true;
    };
    let in_word = words[word]
        .iter()
        .enumerate()
        .skip(at)
        .any(|(index, letter)| letter == first && from(words, word, index + 1, rest));
    in_word || (word + 1..words.len()).any(|later| from_start(words, later, query))
}

fn about(path: &str, command: &Command) -> String {
    ABOUTS
        .iter()
        .find(|&&(entry, _)| entry == path)
        .map_or_else(
            || {
                command
                    .get_about()
                    .map_or_else(String::new, ToString::to_string)
            },
            |&(_, about)| about.to_owned(),
        )
}

/// clap's usage line without the arguments the form leaves out.
fn usage(path: &str, command: &Command) -> String {
    let mut command = command.clone();
    for &(_, id) in EXCLUDED.iter().filter(|&&(entry, _)| entry == path) {
        // `mut_arg` panics on an unknown id; the drift check reports it.
        if command.get_arguments().any(|arg| arg.get_id() == id) {
            command = command.mut_arg(id, |arg| arg.hide(true));
        }
    }
    command.render_usage().to_string()
}

fn visible_arg(path: &str, arg: &Arg) -> bool {
    !arg.is_hide_set()
        && !help_or_version(arg)
        && !EXCLUDED.contains(&(path, arg.get_id().as_str()))
}

fn help_or_version(arg: &Arg) -> bool {
    matches!(
        arg.get_action(),
        ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
    )
}

fn has_local_arguments(command: &Command) -> bool {
    command
        .get_arguments()
        .any(|arg| !arg.is_global_set() && !help_or_version(arg))
}

/// Whether a command gets its own palette entry: a leaf, or a group that
/// also runs with arguments of its own, such as `holo agent [TOPICS]`.
fn has_entry(command: &Command, leaf: bool) -> bool {
    leaf || has_local_arguments(command)
}

fn children(command: &Command) -> impl Iterator<Item = &Command> {
    command
        .get_subcommands()
        .filter(|child| !child.is_hide_set() && !matches!(child.get_name(), "help" | "tui"))
}

fn visit(command: &Command, prefix: &str, each: &mut impl FnMut(&str, &Command, bool)) {
    for child in children(command) {
        let name = child.get_name();
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix} {name}")
        };
        each(&path, child, children(child).next().is_none());
        visit(child, &path, each);
    }
}

pub(crate) fn check(command: &Command) -> Vec<String> {
    let catalog = Catalog::new(command);
    let mut errors = Vec::new();
    if has_local_arguments(command) {
        errors.push(format!(
            "Group has its own arguments: {}",
            command.get_name()
        ));
    }
    visit(command, "", &mut |path, command, leaf| {
        if has_entry(command, leaf) {
            match catalog
                .entries
                .iter()
                .find(|entry| entry.path == path && !entry.plugin)
            {
                Some(entry) => check_fields(entry, command, &mut errors),
                None => errors.push(format!("Missing palette entry: {path}")),
            }
        }
    });
    check_tables(command, &catalog, &mut errors);
    errors
}

fn check_fields(entry: &Entry, command: &Command, errors: &mut Vec<String>) {
    for arg in command
        .get_arguments()
        .filter(|arg| visible_arg(&entry.path, arg))
    {
        let id = arg.get_id().as_str();
        if !entry.fields.iter().any(|field| field.id == id) {
            errors.push(format!("Unsupported field: {} {id}", entry.path));
        }
        if !arg.is_positional() && arg.get_long().is_none() {
            errors.push(format!("Option needs a long name: {} {id}", entry.path));
        }
        // `--long=a b` gives the option only `a`, so a form can send several
        // values of an option only by repeating it.
        let several = arg
            .get_num_args()
            .is_some_and(|range| range.max_values() > 1);
        if !arg.is_positional() && several && !matches!(arg.get_action(), ArgAction::Append) {
            errors.push(format!(
                "Option with several values must append: {} {id}",
                entry.path
            ));
        }
    }
}

fn check_tables(command: &Command, catalog: &Catalog, errors: &mut Vec<String>) {
    check_routing(
        catalog,
        action::routed_paths(),
        action::command_paths(),
        errors,
    );
    for (path, id) in EXCLUDED
        .iter()
        .copied()
        .chain(PREFILLS.iter().map(|&(path, id, _)| (path, id)))
    {
        if find_arg(command, path, id).is_none() {
            errors.push(format!("Unknown table argument: {path} {id}"));
        }
    }
    for &(path, _) in ABOUTS {
        if !catalog.entries.iter().any(|entry| entry.path == path) {
            errors.push(format!("Unknown about entry: {path}"));
        }
    }
    for (path, id, flag) in action::policy_flags() {
        let valid = find_arg(command, path, id).is_some_and(|arg| {
            flag.strip_prefix("--") == arg.get_long()
                && matches!(arg.get_action(), ArgAction::SetTrue)
                && visible_arg(path, arg)
        });
        if !valid {
            errors.push(format!("Unknown policy flag: {path} {id} ({flag})"));
        }
    }
}

fn check_routing<'a>(
    catalog: &Catalog,
    routed: impl IntoIterator<Item = &'a str>,
    policy: impl IntoIterator<Item = &'a str>,
    errors: &mut Vec<String>,
) {
    let mut seen = HashSet::new();
    for path in routed {
        if !seen.insert(path) {
            errors.push(format!("Duplicate routed command: {path}"));
        }
    }
    for entry in catalog.entries.iter().filter(|entry| !entry.plugin) {
        if !seen.contains(entry.path.as_str()) {
            errors.push(format!("Unclassified command: {}", entry.path));
        }
    }
    for path in policy {
        if !catalog
            .entries
            .iter()
            .any(|entry| entry.path == path && !entry.plugin)
        {
            errors.push(format!("Unknown policy command: {path}"));
        }
    }
}

fn find_arg<'a>(command: &'a Command, path: &str, id: &str) -> Option<&'a Arg> {
    let command = path.split_whitespace().try_fold(command, |parent, name| {
        parent
            .get_subcommands()
            .find(|child| child.get_name() == name)
    })?;
    command.get_arguments().find(|arg| arg.get_id() == id)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn backup_fixture() -> Command {
        let flag = |name, long| Arg::new(name).long(long).action(ArgAction::SetTrue);
        let at = || Arg::new("at").long("at").default_value("03:00");
        Command::new("backup")
            .subcommand(
                Command::new("create")
                    .arg(Arg::new("addresses").action(ArgAction::Append))
                    .arg(flag("dry_run", "dry-run")),
            )
            .subcommand(
                Command::new("ls")
                    .arg(flag("remote", "remote"))
                    .arg(Arg::new("host").long("host").requires("remote")),
            )
            .subcommand(Command::new("upload"))
            .subcommand(
                Command::new("prune")
                    .arg(flag("remote", "remote"))
                    .arg(
                        Arg::new("max_unused")
                            .long("max-unused")
                            .default_value("5%"),
                    )
                    .arg(flag("dry_run", "dry-run")),
            )
            .subcommand(
                Command::new("verify")
                    .arg(flag("remote", "remote"))
                    .arg(Arg::new("host").long("host"))
                    .arg(flag("read_data", "read-data"))
                    .arg(Arg::new("read_data_subset").long("read-data-subset")),
            )
            .subcommand(
                Command::new("show")
                    .arg(Arg::new("run").default_value("latest"))
                    .arg(flag("remote", "remote"))
                    .arg(Arg::new("host").long("host"))
                    .arg(flag("json", "json")),
            )
            .subcommand(
                Command::new("rm")
                    .arg(Arg::new("run").required(true))
                    .arg(flag("remote", "remote")),
            )
            .subcommand(
                Command::new("schedule")
                    .subcommand(Command::new("daily").arg(at()))
                    .subcommand(
                        Command::new("weekly")
                            .arg(
                                Arg::new("day")
                                    .long("day")
                                    .value_parser(["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
                                    .default_value("sun"),
                            )
                            .arg(at()),
                    )
                    .subcommand(Command::new("off"))
                    .subcommand(Command::new("show")),
            )
    }

    pub(crate) fn fixture() -> Catalog {
        let stacks = |name| Command::new(name).arg(Arg::new("stacks").action(ArgAction::Append));
        let service = |name| Command::new(name).arg(Arg::new("service").required(true));
        let flag = |name, long| Arg::new(name).long(long).action(ArgAction::SetTrue);
        let mut cli = Command::new("holo")
            .version("1.2.3")
            .arg(
                Arg::new("quiet")
                    .long("quiet")
                    .action(ArgAction::Count)
                    .global(true),
            )
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .action(ArgAction::Count)
                    .global(true),
            )
            .subcommand(Command::new("__helper").hide(true))
            .subcommand(Command::new("tui"))
            .subcommand(
                Command::new("docker")
                    .subcommand(stacks("config"))
                    .subcommand(stacks("up"))
                    .subcommand(stacks("down"))
                    .subcommand(service("enable"))
                    .subcommand(service("disable"))
                    .subcommand(
                        service("override")
                            .arg(Arg::new("labels").long("label"))
                            .arg(Arg::new("envs").long("env"))
                            .arg(Arg::new("unset_labels").long("unset-label"))
                            .arg(Arg::new("unset_envs").long("unset-env"))
                            .arg(Arg::new("compose_service").long("compose-service"))
                            .arg(Arg::new("extra").hide(true)),
                    )
                    .subcommand(Command::new("new").arg(Arg::new("target").required(true))),
            )
            .subcommand(
                Command::new("stack")
                    .subcommand(Command::new("enable").arg(Arg::new("name").required(true)))
                    .subcommand(Command::new("disable").arg(Arg::new("name").required(true))),
            )
            .subcommand(Command::new("config").subcommand(Command::new("list")))
            .subcommand(
                Command::new("env").subcommand(
                    Command::new("set")
                        .arg(Arg::new("name").required(true))
                        .arg(Arg::new("value")),
                ),
            )
            .subcommand(Command::new("update").arg(flag("check", "check")))
            .subcommand(backup_fixture())
            .subcommand(
                Command::new("restore")
                    .alias("recover")
                    .about("Restore a backup run")
                    .arg(Arg::new("run").required(true).help("Run name or latest"))
                    .arg(Arg::new("addresses").action(ArgAction::Append))
                    .arg(flag("dry_run", "dry-run")),
            );
        cli.build();
        Catalog::new(&cli)
    }

    #[test]
    fn finds_visible_leaves_and_plugins_by_subsequence() {
        let catalog = fixture();
        for (query, expected) in [
            ("DCUP", &["docker up"][..]),
            ("CFGLST", &["config list"]),
            ("RAP", &["run a plugin"]),
            ("help", &[]),
            ("__helper", &[]),
            ("tui", &[]),
        ] {
            let paths: Vec<_> = catalog
                .matching(query)
                .map(|(_, entry)| entry.path.as_str())
                .collect();
            assert_eq!(paths, expected, "query {query}");
        }
    }

    #[test]
    fn letters_in_order_start_at_a_word() {
        let catalog = fixture();
        let paths = |query| -> Vec<_> {
            catalog
                .matching(query)
                .map(|(_, entry)| entry.path.as_str())
                .collect()
        };
        for (query, expected) in [
            ("dup", &["docker up"][..]),
            ("d up", &["docker up"]),
            ("bcrt", &["backup create"]),
            ("cnfls", &["config list"]),
            // A first letter inside a word, or letters out of order.
            (
                "ocker",
                &[
                    "docker config",
                    "docker up",
                    "docker down",
                    "docker enable",
                    "docker disable",
                    "docker override",
                    "docker new",
                ],
            ),
            ("kp", &[]),
            ("pdu", &[]),
        ] {
            assert_eq!(paths(query), expected, "query {query}");
        }
    }

    #[test]
    fn lists_the_best_matches_first() {
        let catalog = fixture();
        let paths = |query| -> Vec<_> {
            catalog
                .matching(query)
                .map(|(_, entry)| entry.path.as_str())
                .collect()
        };
        // A whole word, the start of the path, the start of a word, any part.
        assert_eq!(
            paths("up")[..4],
            ["docker up", "update", "backup upload", "backup create"]
        );
        assert_eq!(paths("docker up")[0], "docker up");
        assert_eq!(paths("en")[..2], ["env set", "docker enable"]);
        // No query, or equal matches, keep the catalog's order.
        let all: Vec<_> = catalog
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths(""), all);
        assert_eq!(paths("docker")[..2], ["docker config", "docker up"]);
    }

    #[test]
    fn backup_palette_finds_remote_and_schedule_commands_with_their_fields() {
        let catalog = fixture();
        for (path, fields) in [
            ("backup ls", &["--remote", "--host"][..]),
            ("backup upload", &[]),
            ("backup prune", &["--remote", "--max-unused", "--dry-run"]),
            (
                "backup verify",
                &["--remote", "--host", "--read-data", "--read-data-subset"],
            ),
            ("backup show", &["run", "--remote", "--host", "--json"]),
            ("backup rm", &["run", "--remote"]),
            ("backup schedule daily", &["--at"]),
            ("backup schedule weekly", &["--day", "--at"]),
            ("backup schedule off", &[]),
            ("backup schedule show", &[]),
        ] {
            let (_, entry) = catalog.matching(path).next().unwrap();
            assert_eq!(entry.path, path);
            let names: Vec<_> = entry
                .fields
                .iter()
                .filter(|field| !matches!(field.id.as_str(), "verbose" | "quiet"))
                .map(Field::name)
                .collect();
            assert_eq!(names, fields, "{path}");
        }
    }

    #[test]
    fn usage_and_about_leave_out_excluded_arguments() {
        let catalog = fixture();
        let entry = |path| {
            catalog
                .entries
                .iter()
                .find(|entry| entry.path == path)
                .unwrap()
        };
        let set = entry("env set");
        assert!(set.usage.contains("<name>"), "{}", set.usage);
        assert!(!set.usage.contains("value"), "{}", set.usage);
        let override_ = entry("docker override");
        assert!(!override_.usage.contains("--label"), "{}", override_.usage);
        assert_eq!(
            override_.about,
            "Edit compose.local.yml in your editor, then validate the stack"
        );
        assert_eq!(entry("restore").about, "Restore a backup run");
    }

    #[test]
    fn template_commands_leave_out_answers_and_fill_the_service() {
        let set = || Arg::new("set").long("set").action(ArgAction::Append);
        let required = |id| Arg::new(id).required(true);
        let mut cli = Command::new("holo").subcommand(
            Command::new("docker")
                .subcommand(Command::new("new").arg(required("target")).arg(set()))
                .subcommand(
                    Command::new("configure")
                        .arg(required("service"))
                        .arg(set()),
                ),
        );
        cli.build();
        let catalog = Catalog::new(&cli);
        for (path, field, prefill) in [
            ("docker new", "target", Prefill::Target),
            ("docker configure", "service", Prefill::Service),
        ] {
            let (_, entry) = catalog.matching(path).next().unwrap();
            assert_eq!(entry.path, path);
            let ids: Vec<_> = entry.fields.iter().map(|field| field.id.as_str()).collect();
            assert_eq!(ids, [field]);
            assert!(!entry.usage.contains("--set"), "{}", entry.usage);
            assert_eq!(entry.prefill(field), Some(prefill));
        }
    }

    #[test]
    fn drift_check_reports_short_only_options_and_missing_rules() {
        let mut cli = Command::new("holo").subcommand(
            Command::new("docker")
                .arg(Arg::new("group").long("group"))
                .subcommand(
                    Command::new("up")
                        .arg(Arg::new("up").short('u'))
                        .arg(Arg::new("set").long("set").num_args(1..))
                        .arg(
                            Arg::new("add")
                                .long("add")
                                .num_args(1..)
                                .action(ArgAction::Append),
                        ),
                ),
        );
        cli.build();

        let errors = check(&cli);
        for message in [
            "Option needs a long name: docker up up",
            "Option with several values must append: docker up set",
            "Unknown table argument: docker up stacks",
            "Unknown policy command: docker down",
            "Unknown policy flag: restore dry_run (--dry-run)",
            "Unknown table argument: env set value",
            "Unknown about entry: docker override",
        ] {
            assert!(errors.iter().any(|error| error == message), "{message}");
        }
        assert!(!errors.iter().any(|error| error.ends_with("docker up add")));
        // A group that runs with arguments of its own gets its own entry.
        assert!(
            Catalog::new(&cli)
                .entries
                .iter()
                .any(|entry| entry.path == "docker")
        );
        assert!(
            errors
                .iter()
                .any(|error| error == "Unclassified command: docker")
        );
    }

    #[test]
    fn routing_check_reports_unclassified_and_duplicate_commands() {
        let mut cli = Command::new("holo")
            .subcommand(Command::new("alpha"))
            .subcommand(Command::new("beta"));
        cli.build();
        let catalog = Catalog::new(&cli);
        let mut errors = Vec::new();
        check_routing(&catalog, ["alpha", "alpha"], ["alpha"], &mut errors);
        assert_eq!(
            errors,
            [
                "Duplicate routed command: alpha",
                "Unclassified command: beta",
            ]
        );
    }

    #[test]
    fn builtin_orders_global_flags_after_local_and_checks_prefill_and_rank() {
        let cmd = Command::new("sample")
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .action(ArgAction::SetTrue),
            )
            .arg(Arg::new("quiet").long("quiet").action(ArgAction::SetTrue))
            .arg(Arg::new("after").long("after").action(ArgAction::SetTrue));
        let entry = Entry::builtin("sample", &cmd);
        let ids: Vec<_> = entry.fields.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["verbose", "quiet", "after"]);

        let global_cmd = Command::new("sample")
            .arg(
                Arg::new("verbose")
                    .long("verbose")
                    .global(true)
                    .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("quiet")
                    .long("quiet")
                    .global(true)
                    .action(ArgAction::SetTrue),
            )
            .arg(Arg::new("after").long("after").action(ArgAction::SetTrue));
        let global_entry = Entry::builtin("sample", &global_cmd);
        let global_ids: Vec<_> = global_entry.fields.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(global_ids, ["after", "verbose", "quiet"]);

        let docker_up = Entry::builtin("docker up", &Command::new("up"));
        assert!(docker_up.prefill("stacks").is_some());
        assert!(docker_up.prefill("other").is_none());
        assert!(entry.prefill("stacks").is_none());

        assert_eq!(rank("docker up", "doo"), None);
        assert_eq!(rank("alpha beta gamma", "bb"), None);
    }

    #[test]
    fn check_verifies_single_field_and_policy_flag_requirements() {
        let one_arg =
            Command::new("solo").arg(Arg::new("flag").long("flag").action(ArgAction::SetTrue));
        let solo_entry = Entry::builtin("solo", &one_arg);
        let mut errors = Vec::new();
        check_fields(&solo_entry, &one_arg, &mut errors);
        assert_eq!(errors, Vec::<String>::new());

        let non_toggle = Command::new("holo").subcommand(
            Command::new("update").arg(Arg::new("check").long("check").action(ArgAction::Set)),
        );
        assert!(
            check(&non_toggle)
                .iter()
                .any(|e| e == "Unknown policy flag: update check (--check)")
        );

        let hidden = Command::new("holo").subcommand(
            Command::new("update").arg(
                Arg::new("check")
                    .long("check")
                    .hide(true)
                    .action(ArgAction::SetTrue),
            ),
        );
        assert!(
            check(&hidden)
                .iter()
                .any(|e| e == "Unknown policy flag: update check (--check)")
        );
    }
}
