//! GHCR credentials from the stack's `.env`.

use std::collections::HashMap;
use std::fmt;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context as _, Result};
use tracing::warn;

use crate::exec::Cmd;

/// `GHCR_USER` / `GHCR_TOKEN` for `docker login ghcr.io`.
pub(crate) struct Credentials {
    user: String,
    token: String,
}

impl Credentials {
    /// Reads `.env` at `path` (missing is fine). `GHCR_TOKEN` and `GHCR_USER`
    /// come from `.env` when non-empty there, else from `env` (the process
    /// environment in production). Without `GHCR_USER`, the login user is
    /// `current_user()`, like `whoami`. Returns `None` when no token is set.
    pub(crate) fn resolve(
        path: &Path,
        env: impl Fn(&str) -> Option<String>,
        current_user: impl FnOnce() -> Option<String>,
    ) -> Result<Option<Self>> {
        let dotenv = read_dotenv(path)?;
        let non_empty = |value: Option<String>| value.filter(|value| !value.is_empty());
        let get = |key: &str| non_empty(dotenv.get(key).cloned()).or_else(|| non_empty(env(key)));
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

    /// `docker login` with the token on stdin, never in arguments.
    pub(crate) fn login_command(&self) -> Cmd {
        Cmd::new(
            "docker",
            ["login", "ghcr.io", "-u", &self.user, "--password-stdin"],
        )
        .stdin(self.token.clone())
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Reads `KEY=VALUE` pairs. Lines that cannot be parsed are skipped with a
/// warning; their contents (which may hold secrets) are never shown.
fn read_dotenv(path: &Path) -> Result<HashMap<String, String>> {
    let iter = match dotenvy::from_path_iter(path) {
        Ok(iter) => iter,
        Err(dotenvy::Error::Io(err)) if err.kind() == ErrorKind::NotFound => {
            return Ok(HashMap::new());
        }
        Err(dotenvy::Error::Io(err)) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
        Err(_) => anyhow::bail!("failed to read {}", path.display()),
    };
    let mut values = HashMap::new();
    let mut skipped = 0_usize;
    for item in iter {
        match item {
            Ok((key, value)) => {
                values.insert(key, value);
            }
            Err(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        warn!(
            "ignored {skipped} line(s) of {} that could not be parsed",
            path.display()
        );
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn env_file(contents: &str) -> (TempDir, std::path::PathBuf) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join(".env");
        fs::write(&path, contents).unwrap();
        (tmp, path)
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn no_user() -> Option<String> {
        None
    }

    #[test]
    fn reads_credentials_from_dotenv() {
        let (_tmp, path) = env_file("# c\nGHCR_USER=alice\nGHCR_TOKEN=\"secret\"\n");
        let creds = Credentials::resolve(&path, no_env, no_user)
            .unwrap()
            .unwrap();
        assert_eq!(creds.user(), "alice");
        assert_eq!(creds.token, "secret");
        assert!(!format!("{creds:?}").contains("secret"));
        assert!(!creds.login_command().to_string().contains("secret"));
    }

    #[test]
    fn missing_or_empty_token_skips_login() {
        let (_tmp, path) = env_file("GHCR_USER=alice\nGHCR_TOKEN=\n");
        assert!(
            Credentials::resolve(&path, no_env, no_user)
                .unwrap()
                .is_none()
        );
        let missing = path.with_file_name("absent.env");
        assert!(
            Credentials::resolve(&missing, no_env, no_user)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn falls_back_to_environment_then_current_user() {
        let (_tmp, path) = env_file("GHCR_TOKEN=\nUSER=postgres\n");
        let env = |key: &str| (key == "GHCR_TOKEN").then(|| "secret".to_owned());
        let user = || Some("bob".to_owned());
        let creds = Credentials::resolve(&path, env, user).unwrap().unwrap();
        // An empty .env value falls through, and a stack's USER is ignored.
        assert_eq!((creds.user(), creds.token.as_str()), ("bob", "secret"));
    }

    #[test]
    fn dotenv_wins_over_environment() {
        let (_tmp, path) = env_file("GHCR_TOKEN=file\nGHCR_USER=alice\n");
        let env = |_: &str| Some("env".to_owned());
        let creds = Credentials::resolve(&path, env, no_user).unwrap().unwrap();
        assert_eq!((creds.user(), creds.token.as_str()), ("alice", "file"));
    }

    #[test]
    fn unparsable_lines_are_skipped_without_exposing_them() {
        let (_tmp, path) = env_file("GHCR_USER=alice\nGHCR_TOKEN=secret\nBROKEN='secret\n");
        let creds = Credentials::resolve(&path, no_env, no_user)
            .unwrap()
            .unwrap();
        assert_eq!(creds.user(), "alice");
    }

    #[test]
    fn token_without_any_user_is_an_error() {
        let (_tmp, path) = env_file("GHCR_TOKEN=secret\n");
        assert!(Credentials::resolve(&path, no_env, no_user).is_err());
    }
}
