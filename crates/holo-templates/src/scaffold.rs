//! `holo docker new`: create a service from holo's opinionated template, or
//! from a built-in template such as `dockflare`.
//!
//! The templates follow holo's conventions so a new service deploys cleanly:
//! they run as the configured user, keep data under `data_dir`, and get
//! holo's labels and network at deploy time. A file from `--image` is the
//! user's to edit. A file from `--template` is managed: its header records
//! the template and version, and `holo update` rewrites it.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;
use holo_docker_core::compose::yaml_string;
use holo_docker_core::files;
use holo_docker_core::ingress_kind::Kind;
use holo_docker_core::registry;
use holo_docker_core::stack::{OLD_GROUPS, SERVICE_FILE, Stack, is_dns_label};

use crate::managed;
use crate::questions::{Answer, Answers, Metadata, Questions};
use crate::render;

/// A built-in template, chosen with `--template`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    /// Dockflare, Redis, a Docker socket proxy and cloudflared
    Dockflare,
    /// caddy-docker-proxy for direct routes, and a Docker socket proxy
    Caddy,
    /// autoheal, which restarts unhealthy containers, and a Docker socket proxy
    Autoheal,
}

impl Template {
    /// Every built-in template.
    pub const ALL: [Self; 3] = [Self::Dockflare, Self::Caddy, Self::Autoheal];

    /// Whether the template makes a host-wide service, which runs once per
    /// host in the infra stack. Every template states it, with no wildcard,
    /// so a new one has to choose.
    #[must_use]
    pub const fn is_infra(self) -> bool {
        match self {
            Self::Dockflare | Self::Caddy | Self::Autoheal => true,
        }
    }

    /// The name that `--template` and a managed file's header use.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dockflare => "dockflare",
            Self::Caddy => "caddy",
            Self::Autoheal => "autoheal",
        }
    }

    /// Description for the template list.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Dockflare => "Manage Cloudflare tunnel routes",
            Self::Caddy => "Serve direct routes through Caddy",
            Self::Autoheal => "Restart unhealthy containers",
        }
    }

    /// The template named `name`, if this holo has it.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|template| template.name() == name)
    }

    /// The template's version. Raise it with every change to its text or
    /// questions, so `holo update` rewrites the files made from an older one.
    #[must_use]
    pub const fn version(self) -> u32 {
        match self {
            Self::Dockflare => 10,
            Self::Caddy => 9,
            Self::Autoheal => 5,
        }
    }

    /// The first template version that records `# holo-answers:` on line 3, or
    /// `None` for built-in templates without questions.
    #[must_use]
    pub const fn first_answers_version(self) -> Option<u32> {
        match self {
            Self::Caddy => Some(8),
            Self::Dockflare | Self::Autoheal => None,
        }
    }

    /// Whether this built-in template defines questions.
    #[must_use]
    pub const fn has_questions(self) -> bool {
        self.first_answers_version().is_some()
    }

    /// The questions declared by this built-in template.
    pub(crate) fn questions(self) -> Result<Questions> {
        match self {
            Self::Dockflare | Self::Autoheal => Ok(Questions::default()),
            Self::Caddy => Ok(Metadata::parse(CADDY_QUESTIONS)?.questions),
        }
    }

    /// The default answers for this built-in template.
    pub(crate) fn default_answers(self, name: &str) -> Result<Answers> {
        Ok(self.questions()?.update(name, &BTreeMap::new())?.answers)
    }

    /// The suffixes of the helper services that the template defines beside
    /// the service `name`: each Compose service is `name` and a suffix.
    #[must_use]
    pub const fn helpers(self) -> &'static [&'static str] {
        match self {
            Self::Dockflare => &["-redis", "-socket-proxy", "-cloudflared"],
            Self::Caddy | Self::Autoheal => &["-socket-proxy"],
        }
    }

    /// The template's rendered text for `name` using explicit `answers`.
    pub(crate) fn render_with_answers(self, name: &str, answers: &Answers) -> Result<String> {
        match self {
            Self::Dockflare => Ok(DOCKFLARE.replace(NAME, name)),
            Self::Autoheal => Ok(AUTOHEAL.replace(NAME, name)),
            Self::Caddy => render::render_builtin(CADDY, name, answers),
        }
    }

    /// The template's text for the service `name` (a DNS label) rendered with
    /// its default answers.
    ///
    /// # Errors
    ///
    /// Returns an error if rendering the template or resolving its default
    /// answers fails.
    pub fn render(self, name: &str) -> Result<String> {
        let answers = self.default_answers(name)?;
        self.render_with_answers(name, &answers)
    }

    /// Collects answers to this built-in template's questions from `--set` and
    /// interactive terminal prompts (or defaults without a terminal).
    ///
    /// # Errors
    ///
    /// Returns an error if the template has no questions and `set` is non-empty,
    /// if a `--set` argument is invalid, or if terminal prompting fails.
    pub fn ask_answers(self, name: &str, set: &[String]) -> Result<BuiltInAnswers> {
        let questions = self.questions()?;
        if questions.is_empty() {
            ensure!(
                set.is_empty(),
                "the built-in template {} has no questions, so it takes no --set",
                self.name()
            );
            return Ok(BuiltInAnswers::default());
        }
        let responses = questions.ask_stdio(name, set, &BTreeMap::new(), |_| false)?;
        Ok(BuiltInAnswers(responses.answers))
    }
}

/// Validated answers collected for a built-in template.
#[derive(Clone, Default)]
pub struct BuiltInAnswers(Answers);

impl BuiltInAnswers {
    /// Returns the boolean answer for `name`, or `false` if absent.
    #[must_use]
    pub fn flag(&self, name: &str) -> bool {
        matches!(self.0.get(name), Some(Answer::Bool(true)))
    }
}

/// Placeholder in a built-in template for the service name.
const NAME: &str = "__NAME__";

/// The Dockflare template. Its only placeholder is [`NAME`].
const DOCKFLARE: &str = include_str!("templates/dockflare.yml");

/// The Caddy template, rendered through [`render::render_builtin`].
const CADDY: &str = include_str!("templates/caddy.yml");

/// Question metadata for the built-in Caddy template.
const CADDY_QUESTIONS: &str = r#"
description = "Serve direct routes through Caddy"

[[questions]]
name = "http3"
ask = "Enable HTTP/3 (QUIC over UDP 443)?"
type = "yes-no"
default = false
"#;

/// The autoheal template. Its only placeholder is [`NAME`].
const AUTOHEAL: &str = include_str!("templates/autoheal.yml");

/// What a new service is made from.
#[derive(Debug, Clone, Copy)]
pub enum Source<'a> {
    /// holo's default template for one image, with an optional route.
    Image {
        /// Container image reference.
        image: &'a str,
        /// Optional route configuration.
        ingress: Option<Ingress>,
    },
    /// A built-in template.
    Template(Template),
}

/// A tunnel or direct route for a new service: who can reach it, and its port.
#[derive(Debug, Clone, Copy)]
pub struct Ingress {
    /// Route kind (`public`, `private`, or `direct`).
    pub kind: Kind,
    /// Container port served by the route.
    pub port: u16,
}

/// The suffix of the hostname that holo's image template gives a service.
const HOSTNAME_SUFFIX: &str = ".internal";

/// The longest service name: Docker refuses a hostname over 64 bytes, and
/// the image template's hostname is the name and [`HOSTNAME_SUFFIX`].
const MAX_NAME: usize = 64 - HOSTNAME_SUFFIX.len();

/// The longest DNS label, which a template's helper name must stay.
pub(crate) const MAX_LABEL: usize = 63;

/// The longest name of a service from `template`, or from an image or a
/// repository template. An image service's hostname is the name and
/// [`HOSTNAME_SUFFIX`]; a built-in template's helpers reach each other at
/// the name and their suffix, one DNS label.
fn max_name(template: Option<Template>) -> usize {
    match template {
        None => MAX_NAME,
        Some(template) => {
            let suffix = template
                .helpers()
                .iter()
                .map(|s| s.len())
                .max()
                .unwrap_or(0);
            MAX_LABEL - suffix
        }
    }
}

/// Refuses a service name that is no lowercase DNS label, that is too long
/// for the names a service from the built-in `template`, if any, derives
/// from it, or that is the name of a folder of the old layout.
///
/// # Errors
///
/// Returns an error if `name` is not a valid lowercase DNS label for `template`
/// or uses a reserved legacy group name.
pub fn check_name(name: &str, template: Option<Template>) -> Result<()> {
    let max = max_name(template);
    // Compose needs at least two characters in `container_name`, which
    // every template sets to the name.
    ensure!(
        is_dns_label(name) && (2..=max).contains(&name.len()),
        "service name `{name}` must be a lowercase DNS label: 2 to {max} lowercase \
         letters, digits and '-', starting and ending with a letter or digit{why}",
        why = match template {
            None => "",
            Some(_) => "; the template's helper names add a suffix to it",
        }
    );
    ensure!(
        !OLD_GROUPS.contains(&name),
        "the service name `{name}` is reserved: older holo versions used the folders core/ and \
         app/; choose another name"
    );
    Ok(())
}

/// Refuses a service name that is invalid for `template`, if any, or that
/// another registered stack uses.
///
/// # Errors
///
/// Returns an error if [`check_name`] fails or another registered stack
/// already has a service named `name`.
pub fn check_new_name(
    config: &Config,
    stack_name: &str,
    name: &str,
    template: Option<Template>,
) -> Result<()> {
    check_name(name, template)?;
    let here = config.stacks().get(stack_name).map(PathBuf::as_path);
    if let Some(other) = registry::services_elsewhere(config, here).get(name) {
        bail!(
            "service {name} already exists in the registered stack {other}; service names must be \
             unique across registered stacks"
        );
    }
    Ok(())
}

impl Source<'_> {
    /// The built-in template for this source, if any.
    #[must_use]
    pub const fn template(self) -> Option<Template> {
        match self {
            Self::Image { .. } => None,
            Self::Template(template) => Some(template),
        }
    }
}

/// Creates `<name>/compose.yml` in `stack` and returns its path.
///
/// # Errors
///
/// Returns an error if the service name or image reference is invalid, the
/// directory already exists, or writing the file fails.
pub fn create(stack: &Stack, name: &str, source: Source<'_>) -> Result<PathBuf> {
    check_name(name, source.template())?;
    if let Source::Image { image, .. } = source {
        ensure!(
            is_image_reference(image),
            "`{image}` is not an image reference such as nginx:1.27, \
             ghcr.io/owner/app:v1 or registry:5000/app@sha256:<digest>"
        );
    }
    let contents = match source {
        Source::Image { image, ingress } => render(name, image, ingress),
        Source::Template(template) => managed::managed(template, name)?,
    };
    write(stack, name, &contents)
}

/// Creates `<name>/compose.yml` in `stack` from a built-in `template` using
/// collected `answers`, returning its path.
///
/// # Errors
///
/// Returns an error if the service name is invalid, rendering fails, the
/// directory already exists, or writing the file fails.
pub fn create_with_answers(
    stack: &Stack,
    name: &str,
    template: Template,
    answers: &BuiltInAnswers,
) -> Result<PathBuf> {
    check_name(name, Some(template))?;
    let contents = managed::managed_with_answers(template, name, &answers.0)?;
    write(stack, name, &contents)
}

/// Refuses the name of a folder, file, or symbolic link (including a dangling
/// link) that `stack` already has.
pub(crate) fn check_free(stack: &Stack, name: &str) -> Result<()> {
    let dir = stack.root().join(name);
    match fs::symlink_metadata(&dir) {
        Ok(_) => bail!("{} already exists", dir.display()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", dir.display())),
    }
}

/// Creates `<name>/compose.yml` in `stack` with `contents` and returns its
/// path. Removes the newly created empty directory if writing the file fails
/// before it is published.
pub(crate) fn write(stack: &Stack, name: &str, contents: &str) -> Result<PathBuf> {
    let dir = stack.root().join(name);
    // Another holo can create the folder at the same time, so this step also
    // checks that the name is free.
    fs::create_dir(&dir).map_err(|err| match err.kind() {
        ErrorKind::AlreadyExists => anyhow!("{} already exists", dir.display()),
        _ => anyhow!(err).context(format!("failed to create {}", dir.display())),
    })?;
    let path = dir.join(SERVICE_FILE);
    if let Err(err) = files::write_durable(&path, contents) {
        let _ = fs::remove_dir(&dir);
        return Err(err);
    }
    Ok(path)
}

/// A basic check of `[registry[:port]/]path[:tag][@algorithm:digest]`: it
/// catches typos such as an empty tag, not every invalid reference.
fn is_image_reference(image: &str) -> bool {
    let (name, digest) = match image.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (image, None),
    };
    let (repository, tag) = match name.rsplit_once(':') {
        Some((repository, tag)) if !tag.contains('/') => (repository, Some(tag)),
        _ => (name, None),
    };
    is_repository(repository) && tag.is_none_or(is_tag) && digest.is_none_or(is_digest)
}

fn is_repository(repository: &str) -> bool {
    let mut parts = repository.split('/');
    let Some(first) = parts.next() else {
        return false;
    };
    let rest: Vec<&str> = parts.collect();
    let first_ok = if !rest.is_empty() && first.contains(':') {
        is_registry_with_port(first)
    } else {
        is_repo_segment(first)
    };
    first_ok && rest.into_iter().all(is_repo_segment)
}

fn is_registry_with_port(part: &str) -> bool {
    part.split_once(':').is_some_and(|(host, port)| {
        is_repo_segment(host)
            && !host.contains('_')
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
    })
}

fn is_repo_segment(part: &str) -> bool {
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = part.as_bytes();
    !bytes.is_empty()
        && bytes.first().copied().is_some_and(edge)
        && bytes.last().copied().is_some_and(edge)
        && bytes
            .iter()
            .all(|&b| edge(b) || matches!(b, b'.' | b'_' | b'-'))
}

fn is_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_digest(digest: &str) -> bool {
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    digest.split_once(':').is_some_and(|(algorithm, hex)| {
        let alg = algorithm.as_bytes();
        !alg.is_empty()
            && alg.first().copied().is_some_and(edge)
            && alg.last().copied().is_some_and(edge)
            && alg
                .iter()
                .all(|&b| edge(b) || matches!(b, b'+' | b'.' | b'_' | b'-'))
            && !hex.is_empty()
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The `user:` value that runs a service as the host user. It fails with
/// the way out when `uid` or `gid` is not set, instead of resolving to `:`.
pub const USER: &str =
    "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}";

/// Every value is quoted, so names such as `123` or `true` stay strings.
fn render(name: &str, image: &str, ingress: Option<Ingress>) -> String {
    let labels = ingress.map_or_default(ingress_labels);
    let service = yaml_string(name);
    let hostname = yaml_string(&format!("{name}{HOSTNAME_SUFFIX}"));
    let image = yaml_string(image);
    format!(
        r#"# {name}: created by `holo docker new`. Edit freely.
#
# At deploy time holo adds the holo.managed and holo.stack labels, puts the
# service on the stack's network (<docker_network>_<stack>), and
# creates missing bind-mount paths under ${{HOLO_DATA_DIR}}. To change this
# service on one host only, put the changes in compose.local.yml next to this
# file; holo merges it over this one.
services:
  {service}:
    image: {image}
    container_name: {service}
    # Other containers on the stack's network reach it by this name.
    hostname: {hostname}
    restart: unless-stopped
{labels}    # Runs as the user from `holo config set uid <uid>` and `gid <gid>`.
    user: "{USER}"
    environment:
      - TZ=${{HOLO_TIMEZONE:-UTC}}
    volumes:
      # Persistent data lives under data_dir. Change /config to the path the
      # image keeps its data in.
      - type: bind
        source: ${{HOLO_DATA_DIR}}/{name}
        target: /config
"#
    )
}

/// The labels that ask holo for a route.
fn ingress_labels(ingress: Ingress) -> String {
    let how = match ingress.kind {
        Kind::Public | Kind::Private => "Tunnel route through Dockflare",
        Kind::Direct => "Direct route through Caddy",
    };
    format!(
        "    labels:\n      \
         # {how}; see holo's docs/routes.md. To turn it\n      \
         # off on one host, set holo.ingress: \"none\" in compose.local.yml.\n      \
         holo.ingress: {}\n      holo.port: \"{}\"\n",
        yaml_string(ingress.kind.as_str()),
        ingress.port
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn image(image: &str, ingress: Option<Ingress>) -> Source<'_> {
        Source::Image { image, ingress }
    }

    fn empty_stack() -> (TempDir, Stack) {
        let tmp = TempDir::new().unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        (tmp, stack)
    }

    #[test]
    fn creates_a_service_from_the_template() {
        let (tmp, stack) = empty_stack();

        let path = create(&stack, "whoami", image("traefik/whoami:v1.10", None)).unwrap();

        assert_eq!(path, tmp.path().join("whoami/compose.yml"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# whoami: created by `holo docker new`."));
        for expected in [
            "\n  \"whoami\":\n    image: \"traefik/whoami:v1.10\"\n",
            "        source: ${HOLO_DATA_DIR}/whoami\n",
            "    container_name: \"whoami\"\n",
            "    hostname: \"whoami.internal\"\n",
            "put the changes in compose.local.yml next to this",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        assert!(!tmp.path().join("whoami/compose.local.yml").exists());
        assert_eq!(stack.matching("whoami").unwrap()[0].id(), "whoami");
    }

    #[test]
    fn writes_ingress_labels_only_when_asked() {
        let (_tmp, stack) = empty_stack();
        let ingress = Ingress {
            kind: Kind::Public,
            port: 8080,
        };
        let path = create(&stack, "web", image("nginx", Some(ingress))).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains(
            "    restart: unless-stopped\n    labels:\n      # Tunnel route through Dockflare"
        ));
        assert!(text.contains("      holo.ingress: \"public\"\n      holo.port: \"8080\"\n"));

        let path = create(&stack, "plain", image("nginx", None)).unwrap();
        assert!(!fs::read_to_string(path).unwrap().contains("labels:"));
    }

    #[test]
    fn refuses_to_overwrite_an_existing_service() {
        let (_tmp, stack) = empty_stack();
        create(&stack, "redis", image("redis:7", None)).unwrap();
        let err = create(&stack, "redis", image("redis:8", None)).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn only_one_of_several_writers_creates_a_service() {
        let (_tmp, stack) = empty_stack();
        for round in 0..50 {
            let name = format!("web-{round}");
            let start = std::sync::Barrier::new(4);
            let created = std::thread::scope(|scope| {
                let writers: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            write(&stack, &name, "services: {}\n").is_ok()
                        })
                    })
                    .collect();
                writers
                    .into_iter()
                    .map(|writer| usize::from(writer.join().unwrap()))
                    .sum::<usize>()
            });
            assert_eq!(created, 1, "{name}");
        }
    }

    #[test]
    fn refuses_an_existing_folder_without_compose_file() {
        let (tmp, stack) = empty_stack();
        fs::create_dir(tmp.path().join("web")).unwrap();
        let err = create(&stack, "web", image("nginx", None)).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn refuses_the_names_of_the_old_folders() {
        let (tmp, stack) = empty_stack();
        for name in ["core", "app"] {
            let err = create(&stack, name, image("nginx", None)).unwrap_err();
            assert!(err.to_string().contains("reserved"), "{err}");
            assert!(!tmp.path().join(name).exists());
        }
    }

    fn from_template(template: Template, name: &str) -> String {
        let (_tmp, stack) = empty_stack();
        let path = create(&stack, name, Source::Template(template)).unwrap();
        assert_eq!(path, stack.root().join(format!("{name}/compose.yml")));
        fs::read_to_string(path).unwrap()
    }

    fn dockflare(name: &str) -> String {
        from_template(Template::Dockflare, name)
    }

    #[test]
    fn dockflare_template_names_its_services_after_the_service() {
        for name in ["dockflare", "tunnel"] {
            let text = dockflare(name);
            assert!(!text.contains(NAME), "{name}");
            for service in ["", "-redis", "-socket-proxy", "-cloudflared"] {
                let quoted = format!("\"{name}{service}\"");
                assert!(
                    text.contains(&format!("\n  {quoted}:\n")),
                    "{name}{service}"
                );
                assert!(
                    text.contains(&format!("    container_name: {quoted}\n")),
                    "{name}{service}"
                );
            }
            assert!(text.contains(&format!("\n  \"{name}_internal\":\n    internal: true\n    # holo_ and the service name, whatever the stack is called.\n    name: \"holo_{name}_internal\"\n")));
            assert!(text.contains(&format!("      - \"-allowfrom={name}\"\n")));
            assert_managed(Template::Dockflare, name, &text);
        }
    }

    /// Lines of the Caddy template that hold for every service name with
    /// default `http3 = false`.
    const CADDY_LINES: [&str; 15] = [
        "    image: \"lucaslorentz/caddy-docker-proxy:2.13.1\"\n",
        "    user: \"${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config \
         set gid <gid>}\"\n    read_only: true\n    cap_drop: [\"ALL\"]\n    \
         security_opt: [\"no-new-privileges:true\"]\n    sysctls:\n      \
         net.ipv4.ip_unprivileged_port_start: \"0\"\n",
        "      holo.ingress.controller: \"direct\"\n",
        "      holo.caddy.servers.protocols: \"h1 h2\"\n",
        "      CADDY_DOCKER_LABEL_PREFIX: \"holo.caddy\"\n",
        "      CADDY_INGRESS_NETWORKS: \"${HOLO_DIRECT_NETWORK:?run it through holo docker}\"\n",
        "      XDG_DATA_HOME: \"/data\"\n      XDG_CONFIG_HOME: \"/data/config\"\n",
        "    ports:\n      - target: \"80\"\n        published: \"80\"\n        protocol: \"tcp\"\n      \
         - target: \"443\"\n        published: \"443\"\n        protocol: \"tcp\"\n",
        "        source: \"/var/run/docker.sock\"\n        target: \"/var/run/docker.sock\"\n        \
         read_only: true\n",
        "      CADDY_ADMIN: \"off\"\n",
        "    image: \"wollomatic/socket-proxy:1.14.0\"\n",
        "    user: \"65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}\"\n    \
         read_only: true\n    cap_drop: [\"ALL\"]\n    \
         security_opt: [\"no-new-privileges:true\"]\n",
        "      - \"-listenip=0.0.0.0\"\n",
        "      - \"-allowGET=(/v1\\\\.[0-9]+)?/(_ping|info|events|containers/json|networks)\"\n",
        "      - \"-allowHEAD=(/v1\\\\.[0-9]+)?/_ping\"\n",
    ];

    /// Lines of the Caddy template for the service `name`.
    fn caddy_named_lines(name: &str) -> Vec<String> {
        vec![
            format!("\n  \"{name}\":\n"),
            format!("    container_name: \"{name}\"\n"),
            format!("\n  \"{name}-socket-proxy\":\n"),
            format!("    container_name: \"{name}-socket-proxy\"\n"),
            format!("      DOCKER_HOST: \"tcp://{name}-socket-proxy:2375\"\n"),
            // Caddy declares its internal and egress networks; holo adds each
            // routed stack's direct network.
            format!(
                "    networks:\n      \"{name}_internal\": {{}}\n      \"{name}_egress\": {{}}\n    depends_on:\n"
            ),
            format!("        source: \"${{HOLO_DATA_DIR}}/{name}\"\n        target: \"/data\"\n"),
            format!("      - \"-allowfrom={name}\"\n"),
            format!(
                "\n  \"{name}_internal\":\n    internal: true\n    # holo_ and the service name, whatever the stack is called.\n    name: \"holo_{name}_internal\"\n"
            ),
            format!("\n  \"{name}_egress\":\n    name: \"holo_{name}_egress\"\n"),
        ]
    }

    #[test]
    fn caddy_template_runs_caddy_without_root_behind_a_proxy() {
        for name in ["caddy", "edge"] {
            let text = from_template(Template::Caddy, name);
            let named = caddy_named_lines(name);
            let missing: Vec<&str> = CADDY_LINES
                .into_iter()
                .chain(named.iter().map(String::as_str))
                .filter(|line| !text.contains(line))
                .collect();
            assert_eq!(missing, Vec::<&str>::new(), "{name}");
            assert!(!text.contains(NAME), "{name}");
            assert_eq!(
                entries(service_block(&text, name), "sysctls"),
                [
                    "net.ipv4.ip_unprivileged_port_start: \"0\"",
                    "net.ipv4.tcp_slow_start_after_idle: \"0\"",
                    "net.ipv4.tcp_mtu_probing: \"1\"",
                    "net.ipv4.tcp_notsent_lowat: \"131072\"",
                ],
                "{name}"
            );
            assert!(!text.contains("protocol: \"udp\""), "{name}");
            assert_eq!(
                text.lines().nth(2),
                Some(r#"# holo-answers: {"http3":false}"#),
                "{name}"
            );
            // One volume besides the socket, no version endpoint, no volumes.
            assert_eq!(text.matches("type: \"bind\"").count(), 2, "{name}");
            assert!(!text.contains("version|") && !text.contains("\nvolumes:"));
            assert_managed(Template::Caddy, name, &text);
        }
    }

    #[test]
    fn caddy_template_enables_http3_and_udp_port_when_requested() {
        let answers = Template::Caddy
            .questions()
            .unwrap()
            .resolve_answers("caddy", None, &["http3=true".to_owned()])
            .unwrap();
        let text = managed::managed_with_answers(Template::Caddy, "caddy", &answers).unwrap();
        assert_managed(Template::Caddy, "caddy", &text);
        assert_eq!(
            text.lines().nth(2),
            Some(r#"# holo-answers: {"http3":true}"#)
        );
        assert!(text.contains("protocol: \"udp\"\n"));
        assert!(!text.contains("holo.caddy.servers.protocols"));
        assert_eq!(
            entries(service_block(&text, "caddy"), "sysctls"),
            [
                "net.ipv4.ip_unprivileged_port_start: \"0\"",
                "net.ipv4.tcp_slow_start_after_idle: \"0\"",
                "net.ipv4.tcp_mtu_probing: \"1\"",
                "net.ipv4.tcp_notsent_lowat: \"131072\"",
            ]
        );
        assert!(text.contains("net.core.rmem_max"));
        assert!(text.contains("net.core.wmem_max"));
    }

    #[test]
    fn autoheal_template_reaches_docker_only_through_its_proxy() {
        for name in ["autoheal", "heal"] {
            let text = from_template(Template::Autoheal, name);
            let lines = [
                format!("\n  \"{name}\":\n"),
                format!("    container_name: \"{name}\"\n"),
                "    image: \"willfarrell/autoheal:latest@sha256:\
                 068de6f13cd02e010ca8f06b0d34ef81db2b4ec392475e16433a9bcde6603884\"\n"
                    .to_owned(),
                "    user: \"65534:65534\"\n    read_only: true\n    cap_drop: [\"ALL\"]\n    \
                 security_opt: [\"no-new-privileges:true\"]\n"
                    .to_owned(),
                "      AUTOHEAL_CONTAINER_LABEL: \"${HOLO_AUTOHEAL_LABEL:?run holo config set \
                 autoheal_label autoheal}\"\n"
                    .to_owned(),
                format!("      DOCKER_SOCK: \"tcp://{name}-socket-proxy:2375\"\n"),
                format!("\n  \"{name}-socket-proxy\":\n"),
                "    user: \"65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}\"\n"
                    .to_owned(),
                format!("      - \"-allowfrom={name}\"\n"),
                "      - \"-allowGET=(/v1\\\\.[0-9]+)?/containers/json\"\n".to_owned(),
                "      - \"-allowPOST=(/v1\\\\.[0-9]+)?/containers/[a-zA-Z0-9]+/restart\"\n"
                    .to_owned(),
                format!(
                    "\n  \"{name}_internal\":\n    internal: true\n    # holo_ and the service name, whatever the stack is called.\n    name: \"holo_{name}_internal\"\n"
                ),
            ];
            let missing: Vec<&str> = lines
                .iter()
                .map(String::as_str)
                .filter(|line| !text.contains(line))
                .collect();
            assert_eq!(missing, Vec::<&str>::new(), "{name}");
            assert!(!text.contains(NAME), "{name}");
            // Only the proxy has a bind mount, and nothing publishes a port.
            assert_eq!(text.matches("type: \"bind\"").count(), 1, "{name}");
            assert!(!text.contains("ports:") && !text.contains("-allowHEAD"));
            assert_eq!(text.matches("-allow").count(), 4, "{name}");
            assert_managed(Template::Autoheal, name, &text);
        }
    }

    #[test]
    fn template_services_have_healthchecks() {
        let timing = |retries: u32| {
            format!(
                "      interval: \"30s\"\n      timeout: \"10s\"\n      retries: {retries}\n      \
                 start_period: \"60s\"\n"
            )
        };
        // cloudflared reconnects on its own, so it gets more retries.
        let proxy = (
            "-socket-proxy",
            "      test: [\"CMD\", \"/healthcheck\"]\n",
            5,
        );
        let cases = [
            (
                Template::Dockflare,
                vec![
                    (
                        "",
                        "      test: [\"CMD\", \"wget\", \"-q\", \"-O\", \"/dev/null\", \
                         \"http://127.0.0.1:5000/ping\"]\n",
                        5,
                    ),
                    (
                        "-redis",
                        "      test: [\"CMD-SHELL\", \"redis-cli ping | grep -q PONG\"]\n",
                        5,
                    ),
                    (
                        "-cloudflared",
                        "      test: [\"CMD\", \"cloudflared\", \"tunnel\", \"--metrics\", \
                         \"127.0.0.1:20241\", \"ready\"]\n",
                        10,
                    ),
                    proxy,
                ],
            ),
            (Template::Caddy, vec![proxy]),
            (Template::Autoheal, vec![proxy]),
        ];
        for (template, checks) in cases {
            let text = from_template(template, "svc");
            for (suffix, test, retries) in checks {
                let block = service_block(&text, &format!("svc{suffix}"));
                let check = format!("    healthcheck:\n{test}{}", timing(retries));
                assert!(block.contains(&check), "{template:?} svc{suffix}:\n{block}");
                if suffix == "-socket-proxy" {
                    assert!(
                        block.contains("      - \"-allowhealthcheck\"\n"),
                        "{template:?}"
                    );
                }
            }
        }
        // cloudflared serves its metrics inside its container only.
        let dockflare = from_template(Template::Dockflare, "svc");
        assert!(dockflare.contains(
            "    command: [\"tunnel\", \"--no-autoupdate\", \"--metrics\", \"127.0.0.1:20241\", \"run\"]\n"
        ));
        // Caddy has none; autoheal keeps its image's own.
        let caddy = from_template(Template::Caddy, "svc");
        assert!(!service_block(&caddy, "svc").contains("\n    healthcheck:\n"));
        let autoheal = from_template(Template::Autoheal, "svc");
        assert!(!service_block(&autoheal, "svc").contains("\n    healthcheck:\n"));
    }

    fn assert_managed(template: Template, name: &str, text: &str) {
        let (header, body) = text.split_once('\n').unwrap();
        assert_eq!(
            header,
            format!(
                "# holo-template: template={} version={} service={name} sha256={}",
                template.name(),
                template.version(),
                managed::sha256(body.as_bytes())
            )
        );
        assert!(body.starts_with(&format!(
            "# {name}: managed by holo from the {} template.",
            template.name()
        )));
    }

    #[test]
    fn helpers_list_the_compose_services_of_each_template() {
        for template in Template::ALL {
            let text = template.render("svc").unwrap();
            let services: Vec<&str> = text
                .lines()
                .skip_while(|line| *line != "services:")
                .skip(1)
                .take_while(|line| line.is_empty() || line.starts_with(' '))
                .filter_map(|line| {
                    let key = line.strip_prefix("  ")?.strip_suffix(':')?;
                    (!key.starts_with([' ', '#'])).then(|| key.trim_matches('"'))
                })
                .collect();
            let mut expected = vec!["svc".to_owned()];
            expected.extend(
                template
                    .helpers()
                    .iter()
                    .map(|suffix| format!("svc{suffix}")),
            );
            assert_eq!(services, expected, "{}", template.name());
        }
    }

    /// Fails whenever a template's text changes: then raise its version in
    /// `Template::version`, so `holo update` rewrites older files, and put
    /// the new version and hash here.
    #[test]
    fn template_versions_match_their_text() {
        assert_eq!(
            (
                Template::Dockflare.version(),
                managed::sha256(DOCKFLARE.as_bytes()).as_str()
            ),
            (
                10,
                "74cae2f69d6606bc82c034431eb9f849924a236aaa1d53c4cef73c2864fa7ade"
            ),
            "dockflare.yml changed: raise Template::Dockflare's version and update this hash"
        );
        let caddy_input = format!("{CADDY}\0{CADDY_QUESTIONS}");
        assert_eq!(
            (
                Template::Caddy.version(),
                managed::sha256(caddy_input.as_bytes()).as_str()
            ),
            (
                9,
                "d162a2a2113b7e37df5ef91cf0ca1350fe16e021b45de31b0f9c9734a78740c4"
            ),
            "caddy.yml or its questions changed: raise Template::Caddy's version and update this hash"
        );
        assert_eq!(
            (
                Template::Autoheal.version(),
                managed::sha256(AUTOHEAL.as_bytes()).as_str()
            ),
            (
                5,
                "99ada4b8a961d065066bee92cbc5be129e4b4696ff13fac6a944feedda46b352"
            ),
            "autoheal.yml changed: raise Template::Autoheal's version and update this hash"
        );
    }

    #[test]
    fn only_templates_write_a_header() {
        let (_tmp, stack) = empty_stack();
        let path = create(&stack, "tunnel", Source::Template(Template::Dockflare)).unwrap();
        let file = managed::inspect(path.parent().unwrap()).unwrap().unwrap();
        assert!(!file.edited);
        assert_eq!(file.header.service, "tunnel");
        let path = create(&stack, "whoami", image("traefik/whoami:v1.10", None)).unwrap();
        assert!(managed::inspect(path.parent().unwrap()).unwrap().is_none());
        assert!(
            !fs::read_to_string(path)
                .unwrap()
                .starts_with("# holo-template:")
        );
    }

    #[test]
    fn dockflare_template_pins_images_and_uses_no_named_volumes() {
        let text = dockflare("dockflare");
        let images: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("image: "))
            .collect();
        assert_eq!(images.len(), 4);
        for image in images {
            assert!(
                !image.ends_with(":latest\"") && !image.ends_with(":stable\""),
                "{image}"
            );
            assert!(image.trim_matches('"').contains(':'), "{image}");
        }
        assert!(!text.lines().any(|line| line == "volumes:"));
    }

    /// Dockflare finds its own container through the Docker API by its
    /// hostname, so the template must not set one.
    #[test]
    fn dockflare_template_sets_no_hostname() {
        let text = dockflare("dockflare");
        assert!(
            !text
                .lines()
                .any(|line| line.trim().starts_with("hostname:")),
            "{text}"
        );
    }

    #[test]
    fn dockflare_template_requires_the_tunnel_variables() {
        let text = dockflare("dockflare");
        assert!(
            text.contains("TUNNEL_TOKEN: \"${TUNNEL_TOKEN:?run holo env set TUNNEL_TOKEN}\"\n")
        );
        assert!(
            text.contains("EXTERNAL_TUNNEL_ID: \"${TUNNEL_ID:?run holo env set TUNNEL_ID}\"\n")
        );
        // The token only ever appears in cloudflared's environment.
        assert_eq!(text.matches("${TUNNEL_TOKEN").count(), 1);
        let command = text.find("command: [\"tunnel\"").unwrap();
        assert!(!text[command..].lines().next().unwrap().contains("TOKEN"));
    }

    /// The block of one service in a rendered template, up to the next
    /// service or the top-level networks.
    fn service_block<'a>(text: &'a str, service: &str) -> &'a str {
        let start = text.find(&format!("\n  \"{service}\":\n")).unwrap() + 1;
        let rest = &text[start..];
        let end = rest[1..]
            .find("\n  \"")
            .or_else(|| rest.find("\nnetworks:"))
            .map_or(rest.len(), |end| end + 1);
        &rest[..end]
    }

    /// The lines of one service key, such as `networks`, without comments
    /// and without their indent. Like the other checks here, it reads the
    /// template's own block syntax; a change to flow syntax must update them.
    /// The real `docker compose config` check in the change's tasks covers
    /// the parsed fields.
    fn entries<'a>(block: &'a str, key: &str) -> Vec<&'a str> {
        let header = format!("    {key}:");
        let mut lines = block.lines().skip_while(|line| *line != header);
        assert!(lines.next().is_some(), "no {key} in {block}");
        lines
            .take_while(|line| line.starts_with("      "))
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .collect()
    }

    #[test]
    fn dockflare_template_keeps_the_ui_on_loopback_and_off_shared_networks() {
        let text = dockflare("dockflare");
        assert!(!text.contains("HOLO_LAN_IP"));
        assert_eq!(text.matches("\n    ports:\n").count(), 1, "{text}");
        let ui = service_block(&text, "dockflare");
        assert_eq!(
            entries(ui, "ports"),
            [
                "- target: \"5000\"",
                "published: \"5000\"",
                "host_ip: \"127.0.0.1\"",
                "protocol: \"tcp\""
            ]
        );
    }

    #[test]
    fn dockflare_template_networks_are_exact() {
        let text = dockflare("dockflare");
        let networks = |service| entries(service_block(&text, service), "networks");
        assert_eq!(
            networks("dockflare"),
            ["\"dockflare_internal\": {}", "\"dockflare_egress\": {}"]
        );
        for backend in ["dockflare-redis", "dockflare-socket-proxy"] {
            assert_eq!(
                networks(backend),
                ["\"dockflare_internal\": {}"],
                "{backend}"
            );
        }
        assert_eq!(
            networks("dockflare-cloudflared"),
            ["\"dockflare_egress\": {}"]
        );
        assert!(text.contains("\n  \"dockflare_egress\":\n    name: \"holo_dockflare_egress\"\n"));
        assert_eq!(text.matches("\n    networks:\n").count(), 4, "{text}");
        assert_eq!(text.matches("network_mode").count(), 0, "{text}");
    }

    #[test]
    fn dockflare_template_ships_a_public_ui_route() {
        let text = dockflare("dockflare");
        assert_eq!(
            entries(service_block(&text, "dockflare"), "labels"),
            [
                "dockflare.enable: \"true\"",
                "dockflare.hostname: \"dockflare.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}\"",
                "dockflare.service: \"http://dockflare:5000\"",
                "dockflare.access.groups: \"public-default-bypass\""
            ]
        );
        assert!(!text.contains("HOLO_DOCKFLARE_PRIVATE_GROUP"));
        // No holo route: a holo.ingress label would put Dockflare on the
        // tunnel network. Only cloudflared carries the controller label.
        let holo_ingress: Vec<&str> = text
            .lines()
            .map(|line| line.trim_start().trim_start_matches(['"', '\'']))
            .filter(|key| key.starts_with("holo.ingress"))
            .collect();
        assert_eq!(
            holo_ingress,
            ["holo.ingress.controller: \"tunnel\""],
            "{text}"
        );
        assert_eq!(
            entries(service_block(&text, "dockflare-cloudflared"), "labels"),
            ["holo.ingress.controller: \"tunnel\""]
        );
    }

    #[test]
    fn dockflare_socket_proxy_runs_as_nobody_with_the_docker_gid() {
        let text = dockflare("dockflare");
        let proxy = text.find("\n  \"dockflare-socket-proxy\":\n").unwrap();
        let proxy = &text[proxy..];
        let proxy = &proxy[..proxy.find("\n  \"dockflare-cloudflared\":").unwrap()];
        assert!(proxy.contains(
            "    user: \"65534:${HOLO_DOCKER_GID:?run holo config set docker_gid <gid>}\"\n"
        ));
        assert!(!text.contains("\"0:0\""));
    }

    #[test]
    fn templates_share_the_name_checks() {
        let (_tmp, stack) = empty_stack();
        let source = Source::Template(Template::Dockflare);
        assert!(create(&stack, "web_ui", source).is_err());
        create(&stack, "dockflare", image("nginx", None)).unwrap();
        let err = create(&stack, "dockflare", source).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    proptest::proptest! {
        #[test]
        fn proptest_registry_ports_remain_distinct_from_tags_and_digests(
            port in 1..=u16::MAX, path in "[a-z]{1,10}(/[a-z0-9]{1,10}){0,4}",
            tag in "v[a-zA-Z0-9._-]{1,16}", digest in "[a-f0-9]{64}",
        ) {
            let repository = format!("registry.example.com:{port}/{path}");
            assert!(is_image_reference(&repository));
            assert!(is_image_reference(&format!("{repository}:{tag}@sha256:{digest}")));
            assert!(!is_image_reference(&format!("{repository}:@sha256:{digest}")));
            assert!(!is_image_reference(&format!("{repository}:{tag}@sha256:")));
        }
    }

    #[test]
    fn checks_image_references() {
        for image in [
            "nginx",
            "nginx:1.27",
            "ghcr.io/owner/app:v1",
            "registry:5000/app",
            "registry:5000/app:1.0@sha256:abc",
            "app@sha256:abc",
        ] {
            assert!(is_image_reference(image), "{image}");
        }
        for image in [
            "",
            "nginx:",
            "nginx@",
            "Nginx",
            "/nginx",
            "nginx/",
            "-nginx",
            "nginx-",
            "a//b",
            "a/b:c/d",
            "registry:abc/app",
            "x@sha",
            "nginx@sha256:nothex",
            "nginx@SHA256:abc",
            "nginx@-sha256:abc",
        ] {
            assert!(!is_image_reference(image), "{image}");
        }
    }

    #[test]
    fn check_free_refuses_dangling_symlink_and_propagates_inspection_errors() {
        let (tmp, stack) = empty_stack();
        std::os::unix::fs::symlink(tmp.path().join("missing"), tmp.path().join("web")).unwrap();
        let err = check_free(&stack, "web").unwrap_err().to_string();
        assert!(err.contains("already exists"), "{err}");

        fs::write(tmp.path().join("blocker"), "").unwrap();
        let err = check_free(&stack, "blocker/child").unwrap_err().to_string();
        assert!(err.contains("failed to inspect"), "{err}");
    }

    #[test]
    fn builtin_templates_have_expected_descriptions() {
        assert_eq!(
            Template::Dockflare.description(),
            "Manage Cloudflare tunnel routes"
        );
        assert_eq!(
            Template::Caddy.description(),
            "Serve direct routes through Caddy"
        );
        assert_eq!(
            Template::Autoheal.description(),
            "Restart unhealthy containers"
        );
    }

    #[test]
    fn caps_a_template_name_so_each_helper_name_is_a_label() {
        for template in Template::ALL {
            let longest = "a".repeat(50);
            assert!(
                check_name(&longest, Some(template)).is_ok(),
                "{}",
                template.name()
            );
            assert!(
                check_name(&"a".repeat(51), Some(template)).is_err(),
                "{}",
                template.name()
            );
            for suffix in template.helpers() {
                assert!(is_dns_label(&format!("{longest}{suffix}")), "{suffix}");
            }
        }
    }

    #[test]
    fn rejects_invalid_names_and_images() {
        let (_tmp, stack) = empty_stack();
        let long = "a".repeat(64);
        for name in [
            "", "x", "Web", "-web", "web-", "web_ui", "we b", "a/b", "a.b", &long,
        ] {
            assert!(
                create(&stack, name, image("nginx", None)).is_err(),
                "{name}"
            );
        }
        assert!(create(&stack, "ab", image("nginx", None)).is_ok());
        assert!(create(&stack, &"a".repeat(55), image("nginx", None)).is_ok());
        assert!(create(&stack, &"b".repeat(56), image("nginx", None)).is_err());
        assert!(create(&stack, "web", image("", None)).is_err());
        assert!(create(&stack, "web", image("nginx latest", None)).is_err());
    }
}
