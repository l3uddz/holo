//! Reads the Compose file of a repository template with Compose: which
//! services it defines, and what access to the host they ask for.

use std::ffi::OsStr;
use std::fs;

use anyhow::{Context as _, Result, anyhow, ensure};
use serde_json::Value;

use holo_docker_core::compose::parse_config;
use holo_docker_core::exec::Cmd;
use holo_docker_core::nocow;
use holo_docker_core::stack::{SERVICE_FILE, is_dns_label};

use crate::scaffold::MAX_LABEL;

/// How a path below the data folder starts in a template.
const DATA_DIR: &str = "${HOLO_DATA_DIR}/";

/// Label reserved for holo's built-in ingress controllers.
const CONTROLLER_LABEL: &str = "holo.ingress.controller";

/// Keeps Compose from reading an env file, which can also be one that the
/// user's environment names, because its errors can quote a line of it. Also
/// keeps it from fetching a file that the template names by its URL.
fn no_other_files() -> [(String, String); 4] {
    [
        ("COMPOSE_DISABLE_ENV_FILE", "1"),
        ("COMPOSE_ENV_FILES", ""),
        ("COMPOSE_EXPERIMENTAL_GIT_REMOTE", "false"),
        ("COMPOSE_EXPERIMENTAL_OCI_REMOTE", "false"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
}

/// A Compose file as Compose reads it, with every variable unresolved.
pub(crate) struct ComposeFile(Value);

impl ComposeFile {
    /// Reads `text` in a new folder, without remote files and without the
    /// env files that Compose loads by itself. Only a local file that the
    /// text names can add to the result or to an error of Compose, and
    /// [`Cmd::output_or_message`] hides the values of an env file.
    /// Variables stay as the file writes them, so the result holds no value
    /// of one, and a variable that is not set does not matter.
    pub(crate) fn read(text: &str, envs: &[(String, String)]) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("holo-template-")
            .tempdir()
            .context("failed to create a temporary folder")?;
        let path = dir.path().join(SERVICE_FILE);
        fs::write(&path, text).with_context(|| format!("failed to write {}", path.display()))?;
        let file = path.display().to_string();
        let json = Cmd::new(
            "docker",
            [
                OsStr::new("compose"),
                OsStr::new("--project-name"),
                OsStr::new("holo"),
                OsStr::new("--project-directory"),
                dir.path().as_os_str(),
                OsStr::new("-f"),
                path.as_os_str(),
                OsStr::new("config"),
                OsStr::new("--no-interpolate"),
                OsStr::new("--no-path-resolution"),
                OsStr::new("--format"),
                OsStr::new("json"),
            ],
        )
        .envs(envs)
        .envs(&no_other_files())
        .output_or_message(dir.path())
        // The folder is gone once the user reads this.
        .map_err(|err| anyhow!(printable(&format!("{err:#}").replace(&file, SERVICE_FILE))))?;
        parse_config(&json).map(Self)
    }

    fn services(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0
            .get("services")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, service)| (name.as_str(), service))
    }

    /// The names of the services that the file defines.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.services().map(|(name, _)| name)
    }

    /// Checks that the file defines the service `name`, and that each other
    /// name is a DNS label that starts with `<name>-`.
    pub(crate) fn check_names(&self, name: &str) -> Result<()> {
        let prefix = format!("{name}-");
        for other in self.names().filter(|other| *other != name) {
            ensure!(
                other.starts_with(&prefix),
                "it defines the service `{}`; a template can only define `[[ name ]]` and names \
                 that start with `[[ name ]]-`",
                printable(other)
            );
            ensure!(
                is_dns_label(other),
                "it defines the service `{}`, which must be a lowercase DNS label of at most \
                 {MAX_LABEL} characters; choose a shorter service name if it is too long",
                printable(other)
            );
        }
        ensure!(
            self.names().any(|defined| defined == name),
            "it does not define the service `{name}`; its main service must be called \
             `[[ name ]]`"
        );
        Ok(())
    }

    /// Refuses any service label equal to `holo.ingress.controller` (or
    /// expandable to it) and validates `holo.btrfs.nocow` entries.
    pub(crate) fn check_labels(&self) -> Result<()> {
        for (_, service) in self.services() {
            for key in label_keys(service) {
                ensure!(
                    !can_be_controller_label(key),
                    "only built-in templates can be ingress controllers ({CONTROLLER_LABEL})"
                );
            }
        }
        nocow::check_template(&self.0)
    }

    /// The access to the host that each service asks for, one line each,
    /// with the values as the file writes them.
    pub(crate) fn access(&self) -> Vec<String> {
        self.services()
            .flat_map(|(name, service)| {
                access(service, &self.0)
                    .into_iter()
                    .map(move |access| printable(&format!("{name}: {access}")))
            })
            .collect()
    }
}

/// The access of `service`, with the top-level definitions of `root`.
fn access(service: &Value, root: &Value) -> Vec<String> {
    let volumes = &root["volumes"];
    let mut found = Vec::new();
    found.extend(list(service, "ports").map(|port| format!("publishes port {}", show_port(port))));
    found.extend(list(service, "devices").map(|device| format!("uses device {}", source(device))));
    found.extend(list(service, "volumes").filter_map(|volume| mount(volume, volumes)));
    found.extend(file_mounts(service, root, "secrets", "secret"));
    found.extend(file_mounts(service, root, "configs", "config"));
    found.extend(
        list(service, "volumes_from").map(|entry| format!("mounts volumes from {}", scalar(entry))),
    );
    found.extend(privileged(service));
    found
        .extend(list(service, "cap_add").map(|cap| format!("adds the capability {}", scalar(cap))));
    found.extend(namespace_access(service));
    if text(service, "user").is_empty() {
        found.push("sets no user, so the image chooses it, often root".to_owned());
    }
    found
}

/// Reports host file mounts referenced through service `secrets` or `configs`
/// entries whose top-level definition names a `file`.
fn file_mounts(service: &Value, root: &Value, field: &str, kind: &str) -> Vec<String> {
    let top = &root[field];
    list(service, field)
        .filter_map(|item| {
            let name = source(item);
            let file = text(top.get(&name)?, "file");
            if file.is_empty() {
                return None;
            }
            if file.contains("docker.sock") {
                return Some(format!(
                    "gets the Docker socket ({file}), which can control the host"
                ));
            }
            Some(format!("mounts {kind} file {file}"))
        })
        .collect()
}

fn namespace_access(service: &Value) -> Vec<String> {
    let mut found = Vec::new();
    for (field, what) in [
        ("network_mode", "network"),
        ("pid", "process list (PID namespace)"),
        ("ipc", "shared memory (IPC namespace)"),
    ] {
        let value = text(service, field);
        if value == "host" {
            found.push(format!("uses the host's {what}"));
        } else if value.starts_with("container:") {
            found.push(format!("uses another container's {what} ({value})"));
        } else {
            if can_be_host(value) {
                found.push(format!("uses the host's {what} when {value} is host"));
            }
            if can_be_container(value) {
                found.push(format!(
                    "uses another container's {what} when {value} starts with container:"
                ));
            }
        }
    }
    found
}

/// Whether the variables in `value` can make it `host`.
fn can_be_host(value: &str) -> bool {
    value
        .split_once('$')
        .is_some_and(|(start, _)| "host".starts_with(start))
}

/// Whether the variables in `value` can make it start with `container:`.
fn can_be_container(value: &str) -> bool {
    value
        .split_once('$')
        .is_some_and(|(start, _)| "container:".starts_with(start))
}

fn label_keys(service: &Value) -> Vec<&str> {
    match service.get("labels") {
        Some(Value::Object(map)) => map.keys().map(String::as_str).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|item| item.split_once('=').map_or(item, |(key, _)| key))
            .collect(),
        _ => Vec::new(),
    }
}

fn can_be_controller_label(key: &str) -> bool {
    key == CONTROLLER_LABEL
        || key
            .split_once('$')
            .is_some_and(|(prefix, _)| CONTROLLER_LABEL.starts_with(prefix))
}

/// Compose gives the items of `ports`, `devices` and `volumes` as text or
/// as objects, depending on the field and how the file writes them.
fn list<'a>(service: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    service
        .get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// A text or number as the file writes it.
fn scalar(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn show_port(port: &Value) -> String {
    let field = |name: &str| port.get(name).map(scalar).filter(|text| !text.is_empty());
    let Some(target) = field("target") else {
        return scalar(port);
    };
    let protocol = field("protocol").filter(|protocol| protocol != "tcp");
    [
        field("host_ip").map(|ip| format!("{ip}:")),
        field("published").map(|published| format!("{published}:")),
        Some(target),
        protocol.map(|protocol| format!("/{protocol}")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn source(device: &Value) -> String {
    device.get("source").map_or_else(|| scalar(device), scalar)
}

/// The host path that a named volume binds with the options of its driver,
/// and whether those options make it read-only. A variable in the options
/// counts as a bind and never as read-only, because its value can be `bind`
/// or `rw`.
fn bound_path<'a>(volumes: &'a Value, name: &str) -> Option<(&'a str, bool)> {
    let driver = volumes.get(name)?.get("driver_opts")?;
    let options = text(driver, "o");
    let has = |wanted: &[&str]| options.split(',').any(|o| wanted.contains(&o));
    let variable = options.contains('$');
    // Docker uses the last one.
    let mode = options.rsplit(',').find(|o| matches!(*o, "ro" | "rw"));
    let read_only = mode == Some("ro") && !variable;
    (has(&["bind", "rbind"]) || variable).then(|| (text(driver, "device"), read_only))
}

/// Whether `source` always names something below the data folder. A variable
/// can hold `..`, and without a name the path is the data folder itself.
fn in_data_dir(source: &str) -> bool {
    source.strip_prefix(DATA_DIR).is_some_and(|path| {
        !path.contains('$')
            && !path.split('/').any(|part| part == "..")
            && path.split('/').any(|part| !matches!(part, "" | "."))
    })
}

/// A mount of a host path outside the data folder. A source that is a
/// variable has the type `volume` here, because Compose does not know that
/// it is a path.
fn mount(volume: &Value, volumes: &Value) -> Option<String> {
    let source = text(volume, "source");
    let bound = bound_path(volumes, source);
    let on_host = text(volume, "type") == "bind" || source.starts_with('$') || bound.is_some();
    let (source, bound_read_only) = bound.unwrap_or((source, false));
    if !on_host || in_data_dir(source) {
        return None;
    }
    if source.contains("docker.sock") {
        return Some(format!(
            "gets the Docker socket ({source}), which can control the host"
        ));
    }
    let read_only =
        bound_read_only || volume.get("read_only").and_then(Value::as_bool) == Some(true);
    let mode = if read_only { " (read-only)" } else { "" };
    Some(format!("mounts {source}{mode}"))
}

/// `privileged` can also be a variable, which counts, because its value
/// can be `true`.
fn privileged(service: &Value) -> Option<String> {
    match service.get("privileged")? {
        Value::Bool(false) => None,
        Value::Bool(true) => Some("runs privileged, with full access to the host".to_owned()),
        value => Some(format!("runs privileged when {} is true", scalar(value))),
    }
}

/// `text` on one line and without control characters, which a template
/// could use to change how a terminal shows the message.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Compose v5.8.1 prints with `--no-interpolate` and
    /// `--no-path-resolution`.
    const CONFIG: &str = r#"{
      "name": "holo",
      "services": {
        "plex": {
          "cap_add": ["NET_ADMIN"],
          "devices": [{"permissions": "rwm", "source": "/dev/dri", "target": "/dev/dri"}],
          "ipc": "host",
          "network_mode": "host",
          "pid": "host",
          "ports": [
            "127.0.0.1:32400:32400",
            "${WEB_PORT:-80}:80",
            "53:53/udp",
            {"host_ip": "127.0.0.1", "mode": "ingress", "protocol": "udp", "published": "8081", "target": 81},
            {"mode": "ingress", "protocol": "tcp", "target": 82}
          ],
          "privileged": true,
          "volumes": [
            {"read_only": true, "source": "${MEDIA_DIR:?run holo env set MEDIA_DIR}", "target": "/media", "type": "volume", "volume": {}},
            {"source": "$MEDIA_DIR", "target": "/m2", "type": "volume", "volume": {}},
            {"bind": {"create_host_path": true}, "source": "~/data", "target": "/data", "type": "bind"},
            {"source": "${HOLO_DATA_DIR}/../other", "target": "/other", "type": "volume", "volume": {}},
            {"source": "${HOLO_DATA_DIR}/plex..old", "target": "/old", "type": "volume", "volume": {}},
            {"source": "${HOLO_DATA_DIR}/plex", "target": "/config", "type": "bind"},
            {"target": "/anon", "type": "volume", "volume": {}},
            {"source": "named", "target": "/n", "type": "volume", "volume": {}},
            {"read_only": "${RO}", "source": "/srv", "target": "/srv", "type": "bind"},
            {"bind": {}, "read_only": true, "source": "/var/run/docker.sock", "target": "/var/run/docker.sock", "type": "bind"}
          ]
        },
        "plex-db": {"privileged": "${DEBUG}", "user": "1000"},
        "plex-web": {"privileged": false, "user": ""}
      }
    }"#;

    fn file(json: &str) -> ComposeFile {
        ComposeFile(serde_json::from_str(json).unwrap())
    }

    #[test]
    fn lists_every_kind_of_access_as_the_file_writes_it() {
        assert_eq!(
            file(CONFIG).access(),
            [
                "plex: publishes port 127.0.0.1:32400:32400",
                "plex: publishes port ${WEB_PORT:-80}:80",
                "plex: publishes port 53:53/udp",
                "plex: publishes port 127.0.0.1:8081:81/udp",
                "plex: publishes port 82",
                "plex: uses device /dev/dri",
                "plex: mounts ${MEDIA_DIR:?run holo env set MEDIA_DIR} (read-only)",
                "plex: mounts $MEDIA_DIR",
                "plex: mounts ~/data",
                "plex: mounts ${HOLO_DATA_DIR}/../other",
                "plex: mounts /srv",
                "plex: gets the Docker socket (/var/run/docker.sock), which can control the host",
                "plex: runs privileged, with full access to the host",
                "plex: adds the capability NET_ADMIN",
                "plex: uses the host's network",
                "plex: uses the host's process list (PID namespace)",
                "plex: uses the host's shared memory (IPC namespace)",
                "plex: sets no user, so the image chooses it, often root",
                "plex-db: runs privileged when ${DEBUG} is true",
                "plex-web: sets no user, so the image chooses it, often root",
            ]
        );
    }

    #[test]
    fn a_contained_service_asks_for_nothing() {
        let contained = file(
            r#"{"services": {"notes": {"user": "1000", "volumes": [
                {"source": "${HOLO_DATA_DIR}/notes", "target": "/data", "type": "bind"}]}}}"#,
        );
        assert_eq!(contained.access(), [] as [String; 0]);
    }

    #[test]
    fn a_named_volume_that_binds_a_host_path_counts_as_a_mount() {
        let file = file(
            r#"{"services": {"notes": {"user": "1", "volumes": [
                {"source": "media", "target": "/media", "type": "volume", "volume": {}},
                {"source": "films", "target": "/films", "type": "volume", "volume": {}},
                {"source": "share", "target": "/share", "type": "volume", "volume": {}},
                {"source": "plain", "target": "/plain", "type": "volume", "volume": {}}]}},
                "volumes": {"plain": {"name": "holo_plain"},
                "share": {"driver_opts": {"type": "nfs", "o": "addr=192.0.2.1,ro", "device": ":/share"}},
                "films": {"driver": "local", "driver_opts":
                    {"type": "none", "o": "bind", "device": "/srv/films"}},
                "media": {"driver": "local", "driver_opts":
                    {"type": "none", "o": "ro,bind", "device": "${MEDIA_DIR}"}}}}"#,
        );
        assert_eq!(
            file.access(),
            [
                "notes: mounts ${MEDIA_DIR} (read-only)",
                "notes: mounts /srv/films",
            ]
        );
    }

    /// Compose 5.8.1 resolves each of these to the host, or to the Docker
    /// socket, when the variable is not set.
    #[test]
    fn a_variable_never_hides_access() {
        let file = file(
            r#"{"services": {"notes": {"user": "1",
                "network_mode": "${NET:-host}", "pid": "ho${P:-st}", "ipc": "service:${OTHER}",
                "volumes": [
                {"source": "${HOLO_DATA_DIR}/${X:-..}/var/run/docker.sock", "target": "/a", "type": "bind"},
                {"source": "${HOLO_DATA_DIR}/", "target": "/b", "type": "bind"},
                {"source": "${HOLO_DATA_DIR}/./", "target": "/c", "type": "bind"},
                {"source": "${HOLO_DATA_DIR}/notes/$SUB", "target": "/d", "type": "bind"},
                {"source": "${HOLO_DATA_DIR}/./notes", "target": "/e", "type": "bind"},
                {"source": "etc", "target": "/f", "type": "volume", "volume": {}}]}},
                "volumes": {"etc": {"driver_opts":
                    {"type": "none", "o": "${O:-bind}", "device": "/etc"}}}}"#,
        );
        assert_eq!(
            file.access(),
            [
                "notes: gets the Docker socket (${HOLO_DATA_DIR}/${X:-..}/var/run/docker.sock), \
                 which can control the host",
                "notes: mounts ${HOLO_DATA_DIR}/",
                "notes: mounts ${HOLO_DATA_DIR}/./",
                "notes: mounts ${HOLO_DATA_DIR}/notes/$SUB",
                "notes: mounts /etc",
                "notes: uses the host's network when ${NET:-host} is host",
                "notes: uses another container's network when ${NET:-host} starts with container:",
                "notes: uses the host's process list (PID namespace) when ho${P:-st} is host",
            ]
        );
    }

    #[test]
    fn discloses_file_backed_secrets_configs_volumes_from_and_container_namespaces() {
        let file = file(
            r#"{
              "services": {
                "app": {
                  "user": "1000",
                  "secrets": [
                    {"source": "host_secret", "target": "/run/secrets/s"},
                    {"source": "env_secret"}
                  ],
                  "configs": [
                    {"source": "host_config", "target": "/etc/app.conf"},
                    {"source": "inline_config"}
                  ],
                  "volumes_from": ["other", "container:sidecar:ro"],
                  "network_mode": "container:vpn",
                  "pid": "container:${TARGET}",
                  "ipc": "con${IPC_REST}"
                }
              },
              "secrets": {
                "host_secret": {"file": "/etc/shadow"},
                "env_secret": {"environment": "APP_SECRET"}
              },
              "configs": {
                "host_config": {"file": "/etc/app.conf"},
                "inline_config": {"content": "ok"}
              }
            }"#,
        );
        assert_eq!(
            file.access(),
            [
                "app: mounts secret file /etc/shadow",
                "app: mounts config file /etc/app.conf",
                "app: mounts volumes from other",
                "app: mounts volumes from container:sidecar:ro",
                "app: uses another container's network (container:vpn)",
                "app: uses another container's process list (PID namespace) (container:${TARGET})",
                "app: uses another container's shared memory (IPC namespace) when con${IPC_REST} starts with container:",
            ]
        );
    }

    /// Docker uses the last of `ro` and `rw`, and a variable can hold `rw`.
    #[test]
    fn a_volume_is_read_only_only_when_its_options_always_say_so() {
        for (options, mode) in [
            ("bind,ro", " (read-only)"),
            ("ro,${O:-bind,rw}", ""),
            ("ro,bind,rw", ""),
            ("rw,bind,ro", " (read-only)"),
        ] {
            let file = ComposeFile(serde_json::json!({
                "services": {"notes": {"user": "1", "volumes": [
                    {"source": "etc", "target": "/etc", "type": "volume"}]}},
                "volumes": {"etc": {"driver_opts": {"o": options, "device": "/etc"}}},
            }));
            assert_eq!(file.access(), [format!("notes: mounts /etc{mode}")]);
        }
    }

    #[test]
    fn access_holds_no_control_characters() {
        let file = file(
            r#"{"services": {"notes": {"user": "1", "volumes": [
                {"source": "/srv\u001b[2K\nnext", "target": "/data", "type": "bind"}]}}}"#,
        );
        assert_eq!(file.access(), ["notes: mounts /srv [2K next"]);
    }

    fn defining(names: &[&str]) -> ComposeFile {
        let services: serde_json::Map<_, _> = names
            .iter()
            .map(|name| ((*name).to_owned(), Value::Null))
            .collect();
        ComposeFile(serde_json::json!({ "services": services }))
    }

    #[test]
    fn helper_names_follow_the_service_name() {
        assert!(
            defining(&["notes", "notes-db"])
                .check_names("notes")
                .is_ok()
        );
        let longest = "a".repeat(55);
        let helper = format!("{longest}-12345678");
        assert_eq!(helper.len(), 64);
        for (names, service, expected) in [
            (vec!["database"], "notes", "`database`"),
            (vec!["notes", "notes_db"], "notes", "`notes_db`"),
            (vec!["notes", "notes-Db"], "notes", "`notes-Db`"),
            (
                vec!["notes-db"],
                "notes",
                "does not define the service `notes`",
            ),
            (vec![], "notes", "does not define the service `notes`"),
            (vec![longest.as_str(), &helper], longest.as_str(), &helper),
        ] {
            let error = defining(&names)
                .check_names(service)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn check_labels_rejects_controller_and_interpolated_controller_keys() {
        for bad in [
            r#"{"services":{"app":{"labels":{"holo.ingress.controller":"direct"}}}}"#,
            r#"{"services":{"app":{"labels":{"${CTRL_KEY}":"direct"}}}}"#,
            r#"{"services":{"app":{"labels":{"holo.${X}":"direct"}}}}"#,
            r#"{"services":{"app":{"labels":["holo.ingress.controller=direct"]}}}"#,
            r#"{"services":{"app":{"labels":["holo.ingress.controller"]}}}"#,
            r#"{"services":{"app":{"labels":["${CTRL_KEY}=direct"]}}}"#,
            r#"{"services":{"app":{"labels":["${A:-holo.ingress}${B:-.controller}=direct"]}}}"#,
            r#"{"services":{"app":{"labels":["${A:-holo.ingress.controller}"]}}}"#,
            r#"{"services":{"app":{"labels":["holo.ingress.${K}=direct"]}}}"#,
        ] {
            let err = file(bad).check_labels().unwrap_err().to_string();
            assert!(
                err.contains("only built-in templates can be ingress controllers"),
                "{bad}: {err}"
            );
        }
        for good in [
            r#"{"services":{"app":{"labels":{"holo.ingress":"direct","holo.port":"8080","com.example.${X}":"1"}}}}"#,
            r#"{"services":{"app":{"labels":["holo.ingress=direct","com.example.${X}=1"]}}}"#,
            r#"{"services":{"app":{}}}"#,
        ] {
            file(good)
                .check_labels()
                .unwrap_or_else(|err| panic!("unexpected error for {good}: {err:#}"));
        }
    }

    #[test]
    fn check_labels_validates_holo_btrfs_nocow_in_map_and_list_forms() {
        for good in [
            r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"/config/Library/Databases"},"volumes":[{"type":"volume","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"}]}}}"#,
            r#"{"services":{"plex":{"labels":["holo.btrfs.nocow=/config/Library/Databases"],"volumes":[{"type":"bind","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"}]}}}"#,
            r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"none"}}}}"#,
        ] {
            file(good)
                .check_labels()
                .unwrap_or_else(|err| panic!("unexpected error for {good}: {err:#}"));
        }
        for (bad, forbidden) in [
            (
                r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"relative/secret"}}}}"#,
                "secret",
            ),
            (
                r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"/config/../secret"},"volumes":[{"type":"bind","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"}]}}}"#,
                "secret",
            ),
            (
                r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"/unmapped/secret"},"volumes":[{"type":"bind","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"}]}}}"#,
                "secret",
            ),
            (
                r#"{"services":{"plex":{"labels":{"holo.btrfs.nocow":"/config/cache/secret"},"volumes":[{"type":"bind","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"}],"tmpfs":["/config/cache"]}}}"#,
                "secret",
            ),
            (
                r#"{"services":{"plex":{"labels":["holo.btrfs.nocow=/config/ro/secret"],"volumes":[{"type":"bind","source":"${HOLO_DATA_DIR}/plex/config","target":"/config"},{"type":"bind","source":"${HOLO_DATA_DIR}/plex/ro","target":"/config/ro","read_only":true}]}}}"#,
                "secret",
            ),
        ] {
            let err = file(bad).check_labels().unwrap_err().to_string();
            assert!(
                err.contains("service `plex`")
                    && err.contains("line 1")
                    && !err.contains(forbidden),
                "{bad}: {err}"
            );
        }
    }
}
