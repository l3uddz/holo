//! The zone that serves a hostname, and the token's verification.

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::Value;

use crate::client::{ApiError, Client};

/// A Cloudflare zone and the account that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// Its ID.
    pub id: String,
    /// Its domain name.
    pub name: String,
    /// The ID of the account that owns it.
    pub account_id: String,
}

impl Client {
    /// The zone that serves `hostname`: the hostname itself or its nearest
    /// parent domain with a zone, down to a name of two labels. The zone must
    /// be active.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails, an invalid hostname, or when no
    /// active zone serves the hostname.
    pub fn zone_for(&self, hostname: &str) -> Result<Zone> {
        ensure!(
            is_hostname(hostname),
            "`{hostname}` is not a valid hostname"
        );
        for name in candidates(hostname) {
            let what = format!("looking up the zone {name}");
            let found = self.get(&format!("/zones?name={name}"), &what)?;
            if let Some(zone) = found.as_array().and_then(|zones| zones.first()) {
                return parse_zone(zone, hostname);
            }
        }
        bail!(
            "no Cloudflare zone serves {hostname}; the token needs `Zone: Zone: Read` on its zone"
        )
    }

    /// Checks that the token is active, with the account's verification
    /// endpoint, or else the user's.
    ///
    /// # Errors
    ///
    /// Fails when neither endpoint accepts the token, or its status is not
    /// `active`.
    pub fn verify(&self, account_id: &str) -> Result<()> {
        let account = self.get(
            &format!("/accounts/{account_id}/tokens/verify"),
            "verifying the token as an account token",
        );
        let result = match account {
            Err(err) if is_wrong_kind(&err) => {
                self.get("/user/tokens/verify", "verifying the token as a user token")?
            }
            other => other?,
        };
        let status = result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        ensure!(
            status == "active",
            "the Cloudflare API token is {status}, not active"
        );
        Ok(())
    }
}

/// Whether an account verification failed because the token is a user
/// token.
fn is_wrong_kind(err: &anyhow::Error) -> bool {
    err.downcast_ref::<ApiError>()
        .is_some_and(|err| matches!(err.status, 401 | 403 | 404))
}

/// `hostname`, then each parent domain with at least two labels.
fn candidates(hostname: &str) -> Vec<&str> {
    let mut names = vec![hostname];
    let mut rest = hostname;
    while let Some((_, parent)) = rest.split_once('.') {
        if !parent.contains('.') {
            break;
        }
        names.push(parent);
        rest = parent;
    }
    names
}

fn is_hostname(name: &str) -> bool {
    let label = |part: &str| {
        !part.is_empty()
            && part.len() <= 63
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    name.len() <= 253 && name.contains('.') && name.split('.').all(label)
}

fn parse_zone(zone: &Value, hostname: &str) -> Result<Zone> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let name = text(zone.get("name")).context("a zone has no name")?;
    let status = text(zone.get("status")).unwrap_or_default();
    ensure!(
        status == "active",
        "the Cloudflare zone {name}, which serves {hostname}, is {status}, not active"
    );
    Ok(Zone {
        id: text(zone.get("id")).context("a zone has no ID")?,
        account_id: text(zone.pointer("/account/id")).context("a zone has no account")?,
        name,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fake::{Fake, Reply};

    fn zone(name: &str, status: &str) -> Value {
        json!([{"id": format!("z-{name}"), "name": name, "status": status, "account": {"id": "acc-1"}}])
    }

    #[test]
    fn lists_candidates_down_to_two_labels() {
        assert_eq!(
            candidates("dockflare.apps.example.com"),
            [
                "dockflare.apps.example.com",
                "apps.example.com",
                "example.com"
            ]
        );
        assert_eq!(candidates("example.com"), ["example.com"]);
    }

    #[test]
    fn finds_the_nearest_zone() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones?name=dockflare.apps.example.com",
            Reply::ok(json!([])),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=apps.example.com",
            Reply::ok(zone("apps.example.com", "active")),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(zone("example.com", "active")),
        );
        let found = fake
            .client()
            .zone_for("dockflare.apps.example.com")
            .unwrap();
        assert_eq!(found.name, "apps.example.com");
        assert_eq!(found.account_id, "acc-1");
        assert_eq!(fake.seen().len(), 2);
    }

    #[test]
    fn walks_up_to_the_parent() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones?name=dockflare.apps.example.com",
            Reply::ok(json!([])),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=apps.example.com",
            Reply::ok(json!([])),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(zone("example.com", "active")),
        );
        let found = fake
            .client()
            .zone_for("dockflare.apps.example.com")
            .unwrap();
        assert_eq!(
            (found.id.as_str(), found.name.as_str()),
            ("z-example.com", "example.com")
        );
    }

    #[test]
    fn needs_an_active_zone() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones?name=dockflare.example.com",
            Reply::ok(json!([])),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(zone("example.com", "pending")),
        );
        let err = fake.client().zone_for("dockflare.example.com").unwrap_err();
        assert!(err.to_string().contains("is pending, not active"), "{err}");

        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!([])),
        );
        let err = fake.client().zone_for("dockflare.example.com").unwrap_err();
        assert!(err.to_string().contains("`Zone: Zone: Read`"), "{err}");
        assert!(fake.client().zone_for("a b.example.com").is_err());
    }

    #[test]
    fn verifies_a_user_token_after_the_account_endpoint() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/tokens/verify",
            Reply::json(401, json!({"success": false})),
        );
        fake.route(
            "GET",
            "/client/v4/user/tokens/verify",
            Reply::ok(json!({"status": "active"})),
        );
        fake.client().verify("acc-1").unwrap();

        fake.route(
            "GET",
            "/client/v4/user/tokens/verify",
            Reply::ok(json!({"status": "expired"})),
        );
        let err = fake.client().verify("acc-1").unwrap_err();
        assert!(err.to_string().contains("is expired, not active"), "{err}");
    }

    #[test]
    fn verifies_an_account_token() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/tokens/verify",
            Reply::ok(json!({"status": "active"})),
        );
        fake.client().verify("acc-1").unwrap();
        assert_eq!(fake.seen().len(), 1);

        fake.route(
            "GET",
            "/client/v4/accounts/acc-1/tokens/verify",
            Reply::json(500, json!({"success": false})),
        );
        assert!(fake.client().verify("acc-1").is_err());
        assert_eq!(fake.seen().len(), 2);
    }
}
