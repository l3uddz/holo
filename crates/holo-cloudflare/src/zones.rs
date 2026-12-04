//! The zone that serves a hostname.

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::Value;

use crate::client::Client;

/// A Cloudflare zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// Its ID.
    pub id: String,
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
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fake::{Fake, Reply};

    fn zone(name: &str, status: &str) -> Value {
        json!([{"id": format!("z-{name}"), "name": name, "status": status}])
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
        assert_eq!(found.id, "z-apps.example.com");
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
        assert_eq!(found.id, "z-example.com");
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
}
