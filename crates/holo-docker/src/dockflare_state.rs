//! Reads one access group and one rule from Dockflare's `state.json`, for
//! `holo docker access --group`.
//!
//! The file also holds tokens, agent keys and identity provider settings.
//! holo keeps only the two entries it needs, and no error or log line
//! carries a value from the file.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use holo_cloudflare::{Policy, Rule};
use serde_json::{Map, Value};

/// The file name inside Dockflare's data directory.
pub(crate) const FILE: &str = "state.json";

/// What holo reads from the state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct State {
    /// The group's policies, without Dockflare's final deny for everyone.
    pub(crate) policies: Vec<Policy>,
    /// The rule of the route's hostname, if Dockflare has one.
    pub(crate) rule: Option<RouteRule>,
}

/// The access fields of a rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RouteRule {
    /// `group`, `custom`, or empty.
    pub(crate) policy_type: String,
    /// The groups the rule uses.
    pub(crate) groups: Vec<String>,
    /// The Access application Dockflare updates for it.
    pub(crate) app_id: Option<String>,
    /// Whether its policy was set in Dockflare's UI, which skips the labels.
    pub(crate) ui_override: bool,
}

/// Reads the group `group` and the rule of `hostname` from `path`.
pub(crate) fn read(path: &Path, group: &str, hostname: &str) -> Result<State> {
    let text = fs::read_to_string(path).with_context(|| {
        format!(
            "cannot read Dockflare's state at {}; finish Dockflare's setup wizard first",
            path.display()
        )
    })?;
    let root: Value = serde_json::from_str(&text)
        .ok()
        .with_context(|| format!("Dockflare's state at {} is not valid JSON", path.display()))?;
    drop(text);
    parse(&root, group, hostname)
        .with_context(|| format!("Dockflare's state at {}", path.display()))
}

fn parse(root: &Value, group: &str, hostname: &str) -> Result<State> {
    let groups = object(root, "access_groups")?;
    let Some(found) = groups.get(group) else {
        bail!("Dockflare has no access group `{group}`; make it in Dockflare's UI first");
    };
    let Some(list) = found.get("policies").and_then(Value::as_array) else {
        bail!("`access_groups.{group}.policies` is not a list");
    };
    let policies = list
        .iter()
        .map(|item| {
            check_policy_shape(group, item)?;
            Ok(Policy::from_json(item))
        })
        .collect::<Result<Vec<_>>>()?;
    let rules = object(root, "managed_rules")?;
    let rule = route_rule_of(rules, hostname)?;
    Ok(State {
        policies: policies.into_iter().filter(|p| !deny_everyone(p)).collect(),
        rule,
    })
}

/// Dockflare's final `Default Deny`, which it drops from a group's
/// effective policies.
fn deny_everyone(policy: &Policy) -> bool {
    policy.decision == "deny" && policy.include == [Rule::Everyone]
}

/// The rule of the route: `<hostname>|`, or an older `<hostname>` key with
/// no path, which Dockflare moves to `<hostname>|` when it loads the state.
fn route_rule_of(rules: &Map<String, Value>, hostname: &str) -> Result<Option<RouteRule>> {
    let current = rules.get(&format!("{hostname}|"));
    let legacy = rules.get(hostname).filter(|rule| {
        matches!(rule.get("path"), None | Some(Value::Null))
            || rule.get("path").and_then(Value::as_str) == Some("")
    });
    match (current, legacy) {
        (Some(_), Some(_)) => bail!(
            "Dockflare's state has two rules for {hostname}; restart Dockflare so it merges \
             them, then run this again"
        ),
        (Some(rule), None) | (None, Some(rule)) => route_rule(rule).map(Some),
        (None, None) => Ok(None),
    }
}

/// Dockflare reads each policy as an object with a string `decision` and
/// lists of rule objects; anything else stops holo, with no value shown.
fn check_policy_shape(group: &str, item: &Value) -> Result<()> {
    let Some(policy) = item.as_object() else {
        bail!("a policy of `access_groups.{group}` is not an object");
    };
    ensure!(
        policy.get("decision").is_some_and(Value::is_string),
        "a policy of `access_groups.{group}` has no `decision` string"
    );
    for key in ["include", "require", "exclude"] {
        let rules = match policy.get(key) {
            None | Some(Value::Null) if key != "include" => continue,
            Some(Value::Array(rules)) => rules,
            _ => bail!("a policy of `access_groups.{group}` has an `{key}` that is not a list"),
        };
        ensure!(
            rules
                .iter()
                .all(|rule| rule.as_object().is_some_and(|rule| rule.len() == 1)),
            "a policy of `access_groups.{group}` has an `{key}` rule that is not one object"
        );
    }
    Ok(())
}

fn object<'a>(root: &'a Value, key: &str) -> Result<&'a Map<String, Value>> {
    root.get(key)
        .and_then(Value::as_object)
        .with_context(|| format!("`{key}` is missing or not an object"))
}

fn route_rule(rule: &Value) -> Result<RouteRule> {
    let text = |key: &str| -> Result<Option<String>> {
        match rule.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => bail!("the rule's `{key}` is not a string"),
        }
    };
    let groups = match rule.get("access_group_id") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(id)) => vec![id.clone()],
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .context("the rule's `access_group_id` holds a value that is not a string")?,
        Some(_) => bail!("the rule's `access_group_id` is not a list"),
    };
    let ui_override = match rule.get("access_policy_ui_override") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => bail!("the rule's `access_policy_ui_override` is not true or false"),
    };
    Ok(RouteRule {
        policy_type: text("access_policy_type")?.unwrap_or_default(),
        groups,
        app_id: text("access_app_id")?.filter(|id| !id.is_empty()),
        ui_override,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const HOST: &str = "dockflare.example.com";
    const SECRETS: [&str; 4] = [
        "cf-token-secret",
        "agent-key-secret",
        "idp-client-secret",
        "me@example.com",
    ];

    /// The shape of a live state, with made-up values and secrets in the
    /// entries holo must not read.
    fn state() -> Value {
        json!({
            "state_schema_version": 3,
            "agent_cf_token": "cf-token-secret",
            "agents": {"a1": {"api_key": "agent-key-secret"}},
            "identity_providers": {"google": {"config": {"client_secret": "idp-client-secret"}}},
            "access_groups": {
                "sso": {
                    "id": "sso",
                    "display_name": "SSO",
                    "allowed_idps": [],
                    "cloudflare_policy_id": "pol-1",
                    "policies": [
                        {"name": "Allow defined users", "decision": "allow",
                         "include": [{"email": {"email": "me@example.com"}}]},
                        {"name": "Default Deny", "decision": "deny", "include": [{"everyone": {}}]}
                    ]
                }
            },
            "managed_rules": {
                "dockflare.example.com|": {
                    "hostname": HOST,
                    "access_policy_type": "group",
                    "access_group_id": ["sso"],
                    "access_app_id": "app-1",
                    "access_policy_ui_override": false
                },
                "wiki.example.com|": {"access_policy_type": "custom"}
            }
        })
    }

    #[test]
    fn reads_the_group_and_the_rule() {
        let found = parse(&state(), "sso", HOST).unwrap();
        assert_eq!(found.policies.len(), 1);
        assert_eq!(found.policies[0].decision, "allow");
        assert_eq!(
            found.policies[0].include,
            [Rule::Email("me@example.com".to_owned())]
        );
        assert_eq!(
            found.rule,
            Some(RouteRule {
                policy_type: "group".to_owned(),
                groups: vec!["sso".to_owned()],
                app_id: Some("app-1".to_owned()),
                ui_override: false,
            })
        );
        let none = parse(&state(), "sso", "new.example.com").unwrap();
        assert_eq!(none.rule, None);
    }

    #[test]
    fn reads_older_rule_values() {
        let mut root = state();
        root["managed_rules"]["dockflare.example.com|"] = json!({
            "access_group_id": "sso", "access_app_id": null, "access_policy_type": null
        });
        let rule = parse(&root, "sso", HOST).unwrap().rule.unwrap();
        assert_eq!(rule.groups, ["sso"]);
        assert_eq!((rule.app_id, rule.policy_type.as_str()), (None, ""));
    }

    #[test]
    fn reads_an_older_rule_key() {
        let mut root = state();
        let rule = root["managed_rules"]
            .as_object_mut()
            .unwrap()
            .remove("dockflare.example.com|")
            .unwrap();
        root["managed_rules"][HOST] = rule.clone();
        let found = parse(&root, "sso", HOST).unwrap().rule.unwrap();
        assert_eq!(found.app_id.as_deref(), Some("app-1"));
        root["managed_rules"]["dockflare.example.com|"] = rule;
        let err = parse(&root, "sso", HOST).unwrap_err().to_string();
        assert!(err.contains("two rules"), "{err}");
        // An older key with a path is another route.
        root["managed_rules"][HOST]["path"] = json!("/api");
        assert!(parse(&root, "sso", HOST).is_ok());
    }

    #[test]
    fn refuses_policies_dockflare_would_read_differently() {
        let policy = |value: Value| {
            let mut root = state();
            root["access_groups"]["sso"]["policies"][0] = value;
            parse(&root, "sso", HOST)
                .map(|_| ())
                .map_err(|err| format!("{err:#}"))
        };
        let me = json!([{"email": {"email": "me@example.com"}}]);
        for (value, part) in [
            (
                json!({"decision": "allow", "include": me, "require": {"login_method": {"id": "i"}}}),
                "`require`",
            ),
            (
                json!({"decision": "allow", "include": {"email": {"email": "me@example.com"}}}),
                "`include`",
            ),
            (json!({"decision": "allow"}), "`include`"),
            (
                json!({"decision": ["me@example.com"], "include": me}),
                "`decision`",
            ),
            (
                json!({"decision": "allow", "include": [{"email": {}, "ip": {}}]}),
                "rule",
            ),
            (
                json!({"decision": "allow", "include": me, "exclude": "me@example.com"}),
                "`exclude`",
            ),
        ] {
            let err = policy(value).unwrap_err();
            assert!(err.contains(part), "{err}");
            assert!(!err.contains("me@example.com"), "{err}");
        }
        policy(json!({"decision": "allow", "include": me, "require": null})).unwrap();
    }

    #[test]
    fn fails_on_an_unknown_shape_without_values() {
        let cases = [
            (
                "missing group",
                json!({"access_groups": {}, "managed_rules": {}}),
            ),
            ("no groups", json!({"managed_rules": {}})),
            (
                "no rules",
                json!({"access_groups": {"sso": {"policies": []}}}),
            ),
            (
                "policies not a list",
                json!({"access_groups": {"sso": {"policies": "x"}}, "managed_rules": {}}),
            ),
            (
                "policy not an object",
                json!({"access_groups": {"sso": {"policies": ["x"]}}, "managed_rules": {}}),
            ),
        ];
        for (what, root) in cases {
            assert!(parse(&root, "sso", HOST).is_err(), "{what}");
        }
        for (key, value) in [
            ("access_group_id", json!(7)),
            ("access_group_id", json!(["sso", 7])),
            ("access_app_id", json!(["cf-token-secret"])),
            ("access_policy_type", json!({"x": "agent-key-secret"})),
            ("access_policy_ui_override", json!("idp-client-secret")),
        ] {
            let mut root = state();
            root["managed_rules"]["dockflare.example.com|"][key] = value;
            let err = format!("{:#}", parse(&root, "sso", HOST).unwrap_err());
            assert!(err.contains(key), "{err}");
            assert!(SECRETS.iter().all(|secret| !err.contains(secret)), "{err}");
        }
    }

    #[test]
    fn keeps_secrets_out_of_errors_and_debug() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        fs::write(&file, state().to_string()).unwrap();
        let found = read(&file, "sso", HOST).unwrap();
        let shown = format!("{found:?}");
        assert!(
            SECRETS.iter().all(|secret| !shown.contains(secret)),
            "{shown}"
        );

        let err = format!("{:#}", read(&file, "other", HOST).unwrap_err());
        assert!(err.contains("make it in Dockflare's UI"), "{err}");
        assert!(SECRETS.iter().all(|secret| !err.contains(secret)), "{err}");

        fs::write(&file, "{\"agent_cf_token\": \"cf-token-secret\"").unwrap();
        let err = format!("{:#}", read(&file, "sso", HOST).unwrap_err());
        assert!(
            err.contains("not valid JSON") && !err.contains("cf-token"),
            "{err}"
        );

        let err = format!(
            "{:#}",
            read(&dir.path().join("x"), "sso", HOST).unwrap_err()
        );
        assert!(err.contains("setup wizard"), "{err}");
    }
}
