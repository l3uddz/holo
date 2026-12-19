//! Warnings about services that break holo's conventions. They never stop a
//! command: a service that needs an exception carries the label
//! `holo.check.<check>: "false"`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};

use holo_templates::scaffold;
use serde_json::{Map, Value};

use crate::compose;

/// The host facts the checks compare a service with.
pub(crate) struct Host {
    pub(crate) data_dir: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) timezone: Option<String>,
    /// `uid:gid`, when both preferences are set.
    pub(crate) ids: Option<String>,
    /// The service folders of the stack, whose data `holo backup` covers.
    pub(crate) folders: BTreeSet<String>,
}

/// The warnings for the services of a stack. `resolved` is the output of
/// `docker compose config --format json`, and `raw` the same without
/// interpolation, when holo could read it. Services in `skip` come from a
/// managed template file. A warning names keys and paths, never a value
/// from the environment.
pub(crate) fn check(
    resolved: &Value,
    raw: Option<&Value>,
    skip: &BTreeSet<String>,
    host: &Host,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (name, service) in services(resolved) {
        if skip.contains(name) {
            continue;
        }
        let checked = |check: &str| {
            let label = format!("holo.check.{check}");
            service
                .get("labels")
                .and_then(|labels| labels.get(&label))
                .and_then(Value::as_str)
                != Some("false")
        };
        let raw = raw
            .and_then(|raw| raw.get("services"))
            .and_then(|services| services.get(name));
        if checked("user") {
            warnings.extend(user(name, service));
        }
        if checked("mounts") {
            warnings.extend(mounts(name, service, host));
        }
        if let Some(raw) = raw {
            if checked("secrets") {
                warnings.extend(secrets(name, raw));
            }
            if checked("literals") {
                warnings.extend(literals(name, raw, host));
            }
        }
    }
    warnings
}

fn services(config: &Value) -> impl Iterator<Item = (&String, &Value)> {
    config
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::iter)
}

fn user(name: &str, service: &Value) -> Option<String> {
    let set = service
        .get("user")
        .and_then(Value::as_str)
        .is_some_and(|user| !user.trim().is_empty());
    (!set).then(|| {
        format!(
            "service {name} sets no `user:`, so it runs as the image's user, often root; \
             add `user: \"{}\"`, or the label `holo.check.user: \"false\"` when the \
             image must start as root",
            scaffold::USER
        )
    })
}

fn mounts(name: &str, service: &Value, host: &Host) -> Vec<String> {
    service
        .get("volumes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|volume| volume.get("type").and_then(Value::as_str) == Some("bind"))
        .filter(|volume| volume.get("read_only").and_then(Value::as_bool) != Some(true))
        .filter_map(|volume| volume.get("source").and_then(Value::as_str))
        .map(|source| PathBuf::from(compose::unescape(source)))
        .filter(|source| !source.starts_with(&host.data_dir) && !source.starts_with(&host.root))
        .filter(|source| !is_socket(source))
        .map(|source| {
            // Backup covers `data_dir/<service folder>`, so a helper
            // container keeps its data in the folder of its service.
            let place = if host.folders.contains(name) {
                format!("in `${{HOLO_DATA_DIR}}/{name}`")
            } else {
                "under `${HOLO_DATA_DIR}/<service folder>`".to_owned()
            };
            format!(
                "service {name} mounts {} outside data_dir and the stack, so `holo backup` \
                 does not cover it; keep the data {place}, mount it read-only, or add the \
                 label `holo.check.mounts: \"false\"`",
                source.display()
            )
        })
        .collect()
}

/// Whether `path` is a Unix socket on the host, such as the Docker socket.
/// A socket holds no data, so `holo backup` has nothing to cover.
fn is_socket(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

/// The name to store a secret under with `holo env set`: the key itself,
/// its uppercase spelling, or a placeholder when neither is allowed.
fn stored_name(key: &str) -> Cow<'_, str> {
    if holo_config::is_variable_name(key) {
        return Cow::Borrowed(key);
    }
    let upper = key.to_ascii_uppercase();
    if holo_config::is_variable_name(&upper) {
        Cow::Owned(upper)
    } else {
        Cow::Borrowed("<NAME>")
    }
}

/// Environment keys whose literal value looks like a secret. Only the key
/// goes into the warning.
fn secrets(name: &str, raw: &Value) -> Vec<String> {
    environment(raw)
        .into_iter()
        .filter(|(key, value)| is_secret_key(key) && !value.is_empty() && !value.contains('$'))
        .map(|(key, _)| {
            let stored = stored_name(key);
            format!(
                "service {name} sets {key} to a literal value, which looks like a secret; \
                 store it with `holo env set {stored}` and write `${{{stored}}}`, or add the \
                 label `holo.check.secrets: \"false\"`"
            )
        })
        .collect()
}

fn literals(name: &str, raw: &Value, host: &Host) -> Vec<String> {
    let mut warnings = Vec::new();
    let tz = environment(raw)
        .into_iter()
        .rfind(|(key, _)| *key == "TZ")
        .map(|(_, value)| value);
    if tz.is_some() && tz.as_deref() == host.timezone.as_deref() {
        warnings.push(hint(name, "TZ", "${HOLO_TIMEZONE}"));
    }
    let user = raw.get("user").and_then(Value::as_str);
    if user.is_some() && user == host.ids.as_deref() {
        warnings.push(hint(name, "user", "${HOLO_UID}:${HOLO_GID}"));
    }
    warnings
}

fn hint(name: &str, field: &str, variable: &str) -> String {
    format!(
        "service {name} writes the host's {field} as a literal; write `{variable}` so it \
         follows the preference, or add the label `holo.check.literals: \"false\"`"
    )
}

/// The `environment` entries of a service that have a value. Without
/// interpolation, Compose keeps a list as a list, and it merges the
/// environment of `compose.yml` and `compose.local.yml` into one, so both
/// forms occur. A list entry without `=` and a map entry without a value
/// pass a variable through, so they are left out.
fn environment(service: &Value) -> Vec<(&str, Cow<'_, str>)> {
    match service.get("environment") {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(key, value)| {
                let value = match value {
                    Value::String(text) => Cow::Borrowed(text.as_str()),
                    Value::Number(number) => Cow::Owned(number.to_string()),
                    _ => return None,
                };
                Some((key.as_str(), value))
            })
            .collect(),
        Some(Value::Array(entries)) => entries
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|entry| entry.split_once('='))
            .map(|(key, value)| (key, Cow::Borrowed(value)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether a variable name holds a secret, such as `API_TOKEN` or
/// `DB_PASSWORD`, but not `POSTGRES_PASSWORD_FILE`, which holds a path.
fn is_secret_key(key: &str) -> bool {
    const WORDS: [&str; 6] = ["TOKEN", "PASSWORD", "PASSWD", "SECRET", "KEY", "APIKEY"];
    let upper = key.to_ascii_uppercase();
    let words = upper.split(['_', '-', '.']).collect::<Vec<_>>();
    words.last() != Some(&"FILE") && words.iter().any(|word| WORDS.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host() -> Host {
        Host {
            data_dir: PathBuf::from("/opt"),
            root: PathBuf::from("/srv/stacks/apps"),
            timezone: Some("Europe/London".to_owned()),
            ids: Some("1000:1000".to_owned()),
            folders: BTreeSet::from(["web".to_owned()]),
        }
    }

    fn warnings(resolved: &Value, raw: &Value) -> Vec<String> {
        check(resolved, Some(raw), &BTreeSet::new(), &host())
    }

    #[test]
    fn a_service_that_follows_the_conventions_gets_no_warning() {
        let resolved = json!({"services": {"web": {
            "user": "1000:1000",
            "environment": {"TZ": "Europe/London", "API_TOKEN": "s3cr3t"},
            "volumes": [
                {"type": "bind", "source": "/opt/web", "target": "/data"},
                {"type": "bind", "source": "/srv/stacks/apps/web/config.yml", "target": "/c"},
                {"type": "bind", "source": "/etc/localtime", "target": "/etc/localtime", "read_only": true},
                {"type": "volume", "source": "cache", "target": "/cache"}
            ]
        }}});
        let raw = json!({"services": {"web": {
            "user": "${HOLO_UID}:${HOLO_GID}",
            "environment": {"TZ": "${HOLO_TIMEZONE}", "API_TOKEN": "${API_TOKEN}", "DB_PASSWORD_FILE": "/run/secrets/db"}
        }}});
        assert_eq!(warnings(&resolved, &raw), Vec::<String>::new());
    }

    #[test]
    fn warns_once_for_each_broken_convention_without_values() {
        let resolved = json!({"services": {"web": {
            "environment": {"API_KEY": "hunter2"},
            "volumes": [{"type": "bind", "source": "/home/user/web", "target": "/data"}]
        }}});
        let raw = json!({"services": {"web": {
            "user": "1000:1000",
            "environment": {"API_KEY": "hunter2", "TZ": "Europe/London", "MONKEY": "x", "EMPTY_TOKEN": ""}
        }}});
        let found = warnings(&resolved, &raw);
        let starts = found
            .iter()
            .map(|warning| warning.split(';').next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            starts,
            [
                "service web sets no `user:`, so it runs as the image's user, often root",
                "service web mounts /home/user/web outside data_dir and the stack, so `holo backup` does not cover it",
                "service web sets API_KEY to a literal value, which looks like a secret",
                "service web writes the host's TZ as a literal",
                "service web writes the host's user as a literal",
            ]
        );
        assert!(!found.iter().any(|warning| warning.contains("hunter2")));
    }

    #[test]
    fn a_label_turns_off_one_check_and_managed_services_are_skipped() {
        let resolved = json!({"services": {
            "web": {"labels": {"holo.check.user": "false"}},
            "caddy-socket-proxy": {
                "volumes": [{"type": "bind", "source": "/var/run/docker.sock", "target": "/var/run/docker.sock"}]
            }
        }});
        let skip = BTreeSet::from(["caddy-socket-proxy".to_owned()]);
        assert_eq!(check(&resolved, None, &skip, &host()), Vec::<String>::new());
    }

    #[test]
    fn a_writable_socket_mount_gets_no_warning() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("docker$.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let resolved = json!({"services": {"web": {
            "user": "1000:1000",
            "volumes": [{
                "type": "bind",
                "source": dir.path().join("docker$$.sock"),
                "target": "/var/run/docker.sock"
            }]
        }}});
        assert_eq!(warnings(&resolved, &json!({})), Vec::<String>::new());
    }

    #[test]
    fn checks_bind_paths_with_literal_dollars() {
        let host = Host {
            data_dir: PathBuf::from("/srv/da$ta"),
            root: PathBuf::from("/srv/sta$ck"),
            ..host()
        };
        let service = json!({"volumes": [
            {"type":"bind", "source":"/srv/da$$ta/web"},
            {"type":"bind", "source":"/srv/sta$$ck/web"},
            {"type":"bind", "source":"/other/a$$$$b"}
        ]});
        let warnings = mounts("web", &service, &host);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("mounts /other/a$$b outside"));
    }

    #[test]
    fn names_a_secret_by_its_words() {
        for (key, secret) in [
            ("API_TOKEN", true),
            ("DB_PASSWORD", true),
            ("APIKEY", true),
            ("secret_key", true),
            ("POSTGRES_PASSWORD_FILE", false),
            ("MONKEY", false),
            ("KEYBOARD_LAYOUT", false),
        ] {
            assert_eq!(is_secret_key(key), secret, "{key}");
        }
    }

    #[test]
    fn reads_a_list_environment_and_number_values() {
        let raw = json!({"services": {"web": {
            "user": "${HOLO_UID}:${HOLO_GID}",
            "environment": ["API_KEY=dummy", "TZ=Europe/London", "TOKEN", "DB_PASSWORD=", "PLAIN=1"]
        }}});
        let found = warnings(&json!({"services": {"web": {"user": "1000:1000"}}}), &raw);
        let starts = found
            .iter()
            .map(|warning| warning.split(';').next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            starts,
            [
                "service web sets API_KEY to a literal value, which looks like a secret",
                "service web writes the host's TZ as a literal",
            ]
        );
        let raw = json!({"services": {"web": {"environment": {"API_KEY": 12345}}}});
        let found = warnings(&json!({"services": {"web": {"user": "1000:1000"}}}), &raw);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(!found[0].contains("12345"));

        // Later list entry wins in Compose, so overriding TZ with ${HOLO_TIMEZONE} clears the warning.
        let raw = json!({"services": {"web": {
            "user": "${HOLO_UID}:${HOLO_GID}",
            "environment": ["TZ=Europe/London", "TZ=${HOLO_TIMEZONE}"]
        }}});
        assert_eq!(
            warnings(&json!({"services": {"web": {"user": "1000:1000"}}}), &raw),
            Vec::<String>::new()
        );
    }

    #[test]
    fn names_a_variable_that_holo_env_accepts() {
        for (key, stored) in [
            (
                "API_TOKEN",
                "`holo env set API_TOKEN` and write `${API_TOKEN}`",
            ),
            (
                "db_password",
                "`holo env set DB_PASSWORD` and write `${DB_PASSWORD}`",
            ),
            ("api.key", "`holo env set <NAME>` and write `${<NAME>}`"),
        ] {
            let raw = json!({"services": {"web": {"environment": {key: "x"}}}});
            let found = warnings(&json!({"services": {"web": {"user": "1000:1000"}}}), &raw);
            assert!(found[0].contains(stored), "{key}: {found:?}");
        }
    }

    #[test]
    fn names_the_service_folder_for_a_helper_mount() {
        let mount = |name: &str| {
            json!({"services": {name: {
                "user": "1000:1000",
                "volumes": [{"type": "bind", "source": "/home/user/db", "target": "/data"}]
            }}})
        };
        let web = warnings(&mount("web"), &json!({}));
        assert!(
            web[0].contains("keep the data in `${HOLO_DATA_DIR}/web`"),
            "{web:?}"
        );
        let helper = warnings(&mount("web-db"), &json!({}));
        assert!(
            helper[0].contains("keep the data under `${HOLO_DATA_DIR}/<service folder>`"),
            "{helper:?}"
        );
    }

    #[test]
    fn the_user_advice_fails_without_the_preferences() {
        let found = warnings(&json!({"services": {"web": {}}}), &json!({}));
        assert_eq!(
            found,
            [
                "service web sets no `user:`, so it runs as the image's user, often root; \
                 add `user: \"${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run \
                 holo config set gid <gid>}\"`, or the label `holo.check.user: \"false\"` \
                 when the image must start as root"
            ]
        );
    }
}
