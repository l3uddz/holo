//! The Cloudflare API token and the permissions holo's commands need.

use anyhow::{Result, anyhow};
use holo_config::Config;
use holo_http::Secret;

/// The variable holo reads the token from: holo's environment, then
/// `holo env`.
pub const TOKEN_VAR: &str = "CLOUDFLARE_API_TOKEN";

/// The permissions holo's commands need: `Zone: DNS: Edit` for the DNS
/// records of direct routes, the others for `holo docker access`.
pub const PERMISSIONS: [&str; 5] = [
    "Zone: Zone: Read",
    "Zone: DNS: Edit",
    "Zone: Access: Apps and Policies: Read",
    "Account: Access: Apps and Policies: Edit",
    "Account: Access: Organizations, Identity Providers, and Groups: Read",
];

/// The permissions, for an error.
pub(crate) fn permissions() -> String {
    PERMISSIONS.map(|name| format!("`{name}`")).join(", ")
}

/// Whether a token is available, from holo's environment or `holo env`,
/// without the error that [`crate::Client::new`] gives when there is none.
#[must_use]
pub fn has_token(config: &Config) -> bool {
    find(|name| std::env::var(name).ok(), config).is_some()
}

/// The token from the environment when non-empty, else from `holo env`.
fn find(env: impl Fn(&str) -> Option<String>, config: &Config) -> Option<String> {
    env(TOKEN_VAR)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            config
                .variable(TOKEN_VAR)
                .map(|(value, _)| value.to_owned())
        })
        .filter(|value| !value.is_empty())
}

/// The token from the environment, or else from `holo env`.
pub(crate) fn token(env: impl Fn(&str) -> Option<String>, config: &Config) -> Result<Secret> {
    find(env, config).map(Secret::new).ok_or_else(|| {
        anyhow!(
            "no Cloudflare API token; store one with `holo env set {TOKEN_VAR}`. \
                 It needs the permissions {}",
            permissions()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_config() -> (tempfile::TempDir, Config) {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        (tmp, config)
    }

    #[test]
    fn needs_a_token() {
        let (_tmp, config) = empty_config();
        let err = token(|_| None, &config).unwrap_err().to_string();
        assert!(err.contains("holo env set CLOUDFLARE_API_TOKEN"), "{err}");
        for name in PERMISSIONS {
            assert!(err.contains(name), "{err}");
        }
        assert!(token(|_| Some(String::new()), &config).is_err());
    }

    #[test]
    fn finds_no_token_without_one() {
        let (_tmp, config) = empty_config();
        assert!(find(|_| None, &config).is_none());
        assert!(find(|_| Some(String::new()), &config).is_none());
        assert!(find(|_| Some("cf-example".to_owned()), &config).is_some());
    }

    #[test]
    fn reads_the_environment_first() {
        let (_tmp, config) = empty_config();
        let found = token(|_| Some("cf-example".to_owned()), &config).unwrap();
        assert_eq!(found.expose(), "cf-example");
    }
}
