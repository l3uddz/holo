//! GHCR credentials from the environment, `holo env` or the stack's `.env`,
//! and whether a stack needs them.

use std::collections::HashMap;
use std::fmt;

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::exec::Cmd;

/// Whether the resolved configuration `config` needs a GHCR login: a
/// service uses an image from `ghcr.io/`, or builds one, whose Dockerfile
/// may pull from there.
pub(crate) fn needed(config: &Value) -> bool {
    const HOST: &str = "ghcr.io/";
    let from_ghcr = |image: &str| {
        image
            .get(..HOST.len())
            .is_some_and(|host| host.eq_ignore_ascii_case(HOST))
    };
    config
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|services| services.values())
        .any(|service| {
            service.get("build").is_some()
                || service
                    .get("image")
                    .and_then(Value::as_str)
                    .is_some_and(from_ghcr)
        })
}

/// `GHCR_USER` / `GHCR_TOKEN` for `docker login ghcr.io`.
pub(crate) struct Credentials {
    user: String,
    token: String,
}

impl Credentials {
    /// `GHCR_TOKEN` and `GHCR_USER` come from `vars` when non-empty there
    /// (the environment, then `holo env`, in production), else from the
    /// stack's parsed `.env`, the order Compose uses. Without `GHCR_USER`,
    /// the login user is `current_user()`, like `whoami`. Returns `None` when
    /// no token is set.
    pub(crate) fn resolve(
        dotenv: &HashMap<String, String>,
        vars: impl Fn(&str) -> Option<String>,
        current_user: impl FnOnce() -> Option<String>,
    ) -> Result<Option<Self>> {
        let non_empty = |value: Option<String>| value.filter(|value| !value.is_empty());
        let get = |key: &str| non_empty(vars(key)).or_else(|| non_empty(dotenv.get(key).cloned()));
        let Some(token) = get("GHCR_TOKEN") else {
            return Ok(None);
        };
        let user = get("GHCR_USER")
            .or_else(|| non_empty(current_user()))
            .context("GHCR_TOKEN is set but GHCR_USER is not, and the current user is unknown")?;
        Ok(Some(Self { user, token }))
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    /// `docker login` with the token on stdin, never in arguments. The user
    /// may come from `holo env`, so logs and errors show it masked.
    pub(crate) fn login_command(&self) -> Cmd {
        Cmd::new("docker", ["login", "ghcr.io", "-u"])
            .secret_arg(&self.user)
            .arg("--password-stdin")
            .stdin(self.token.clone())
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &holo_config::mask(&self.user))
            .field("token", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn needed_only_for_ghcr_images_or_builds() {
        let cases = [
            (json!({"image": "ghcr.io/owner/app:v1"}), true),
            (json!({"image": "GHCR.IO/owner/app:v1"}), true),
            (json!({"build": {"context": "."}}), true),
            (json!({"image": "docker.io/library/nginx:1.27"}), false),
            (json!({"image": "example.com/ghcr.io/app"}), false),
            (json!({"image": "ghcr.io"}), false),
            (json!({}), false),
        ];
        for (service, expected) in cases {
            let config = json!({"services": {"a": {"image": "redis:7"}, "b": service}});
            assert_eq!(needed(&config), expected, "{service}");
        }
        assert!(!needed(&json!({"services": {}})));
        assert!(!needed(&json!({})));
    }

    fn dotenv(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn no_vars(_: &str) -> Option<String> {
        None
    }

    fn no_user() -> Option<String> {
        None
    }

    #[test]
    fn reads_credentials_from_dotenv() {
        let file = dotenv(&[("GHCR_USER", "alice"), ("GHCR_TOKEN", "secret")]);
        let creds = Credentials::resolve(&file, no_vars, no_user)
            .unwrap()
            .unwrap();
        assert_eq!(creds.user(), "alice");
        assert_eq!(creds.token, "secret");
        let debug = format!("{creds:?}");
        assert!(debug.contains("Credentials"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("********"), "{debug}");
        assert!(!debug.contains("secret"), "{debug}");
        assert!(!debug.contains("alice"), "{debug}");
        let command = creds.login_command().to_string();
        assert_eq!(command, "docker login ghcr.io -u ******** --password-stdin");
    }

    #[test]
    fn missing_or_empty_token_skips_login() {
        let file = dotenv(&[("GHCR_USER", "alice"), ("GHCR_TOKEN", "")]);
        assert!(
            Credentials::resolve(&file, no_vars, no_user)
                .unwrap()
                .is_none()
        );
        let empty = |_: &str| Some(String::new());
        assert!(
            Credentials::resolve(&dotenv(&[]), empty, no_user)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn falls_back_to_dotenv_then_current_user() {
        let file = dotenv(&[("GHCR_TOKEN", "secret"), ("USER", "postgres")]);
        // An empty variable falls through to .env, and a stack's USER is ignored.
        let vars = |key: &str| (key == "GHCR_TOKEN").then(String::new);
        let user = || Some("bob".to_owned());
        let creds = Credentials::resolve(&file, vars, user).unwrap().unwrap();
        assert_eq!((creds.user(), creds.token.as_str()), ("bob", "secret"));
    }

    #[test]
    fn variables_win_over_dotenv() {
        let file = dotenv(&[("GHCR_TOKEN", "file"), ("GHCR_USER", "alice")]);
        let vars = |_: &str| Some("var".to_owned());
        let creds = Credentials::resolve(&file, vars, no_user).unwrap().unwrap();
        assert_eq!((creds.user(), creds.token.as_str()), ("var", "var"));
    }

    #[test]
    fn token_without_any_user_is_an_error() {
        let file = dotenv(&[("GHCR_TOKEN", "secret")]);
        assert!(Credentials::resolve(&file, no_vars, no_user).is_err());
    }
}
