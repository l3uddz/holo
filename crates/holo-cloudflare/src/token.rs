//! The Cloudflare API token and the permissions holo's commands need.

use anyhow::{Result, anyhow};
use holo_config::Config;
use holo_http::Secret;

/// The variable holo reads the token from: holo's environment, then
/// `holo env`.
pub const TOKEN_VAR: &str = "CLOUDFLARE_API_TOKEN";

/// The permissions `holo docker access` needs.
pub const PERMISSIONS: [&str; 4] = [
    "Zone: Zone: Read",
    "Zone: Access: Apps and Policies: Read",
    "Account: Access: Apps and Policies: Edit",
    "Account: Access: Organizations, Identity Providers, and Groups: Read",
];

/// The permissions, for an error.
pub(crate) fn permissions() -> String {
    PERMISSIONS.map(|name| format!("`{name}`")).join(", ")
}

/// The token from the environment, or else from `holo env`.
pub(crate) fn token(env: impl Fn(&str) -> Option<String>, config: &Config) -> Result<Secret> {
    env(TOKEN_VAR)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            config
                .variable(TOKEN_VAR)
                .map(|(value, _)| value.to_owned())
        })
        .filter(|value| !value.is_empty())
        .map(Secret::new)
        .ok_or_else(|| {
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
    fn reads_the_environment_first() {
        let (_tmp, config) = empty_config();
        let found = token(|_| Some("cf-example".to_owned()), &config).unwrap();
        assert_eq!(found.expose(), "cf-example");
    }
}
