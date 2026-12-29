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
            let Value::Array(zones) = found else {
                bail!("Cloudflare's answer while {what} is not a list");
            };
            if !zones.is_empty() {
                return select_active_zone(&zones, hostname);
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

fn select_active_zone(zones: &[Value], hostname: &str) -> Result<Zone> {
    let mut active = zones
        .iter()
        .filter(|zone| zone.get("status").and_then(Value::as_str) == Some("active"));
    if let Some(first) = active.next() {
        ensure!(
            active.next().is_none(),
            "more than one active Cloudflare zone serves {hostname}"
        );
        return parse_zone(first);
    }
    if let [only] = zones {
        let name = only
            .get("name")
            .and_then(Value::as_str)
            .context("a zone has no name")?;
        let status = only
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        bail!("the Cloudflare zone {name}, which serves {hostname}, is {status}, not active");
    }
    bail!(
        "no active Cloudflare zone serves {hostname} (found {} inactive zones)",
        zones.len()
    )
}

fn parse_zone(zone: &Value) -> Result<Zone> {
    let text = |key: &str| zone.get(key).and_then(Value::as_str).map(str::to_owned);
    let _ = text("name").context("a zone has no name")?;
    let id = text("id").context("a zone has no ID")?;
    crate::dns::segment(&id).context("a zone has an invalid ID")?;
    Ok(Zone { id })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fake::{Fake, Reply};

    fn zone(name: &str, status: &str) -> Value {
        json!([{"id": format!("z{}", name.replace('.', "")), "name": name, "status": status}])
    }

    proptest::proptest! {
        #[test]
        fn proptest_zone_search_visits_every_parent_nearest_first(
            labels in proptest::collection::vec("[a-z]{1,8}", 0..12),
        ) {
            let mut name = "example.com".to_owned();
            let mut expected = vec![name.clone()];
            for label in labels {
                name = format!("{label}.{name}");
                expected.push(name.clone());
            }
            expected.reverse();
            assert_eq!(candidates(&name), expected);
        }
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
        assert_eq!(found.id, "zappsexamplecom");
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
        assert_eq!(found.id, "zexamplecom");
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
    fn picks_unique_active_zone_and_validates_array_and_id() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones?name=plex.example.com",
            Reply::ok(json!([])),
        );
        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!([
                {"id": "zpending", "name": "example.com", "status": "pending"},
                {"id": "zactive1", "name": "example.com", "status": "active"}
            ])),
        );
        assert_eq!(
            fake.client().zone_for("plex.example.com").unwrap().id,
            "zactive1"
        );

        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!([
                {"id": "z1", "name": "example.com", "status": "active"},
                {"id": "z2", "name": "example.com", "status": "active"}
            ])),
        );
        let err = fake.client().zone_for("plex.example.com").unwrap_err();
        assert!(err.to_string().contains("more than one active"), "{err}");

        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!([
                {"id": "z1", "name": "example.com", "status": "pending"},
                {"id": "z2", "name": "example.com", "status": "moved"}
            ])),
        );
        let err = fake.client().zone_for("plex.example.com").unwrap_err();
        assert!(err.to_string().contains("2 inactive zones"), "{err}");

        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!({"id": "z1"})),
        );
        let err = fake.client().zone_for("plex.example.com").unwrap_err();
        assert!(err.to_string().contains("is not a list"), "{err}");

        fake.route(
            "GET",
            "/client/v4/zones?name=example.com",
            Reply::ok(json!([{"id": "z1/../../evil", "name": "example.com", "status": "active"}])),
        );
        let err = fake.client().zone_for("plex.example.com").unwrap_err();
        assert!(err.to_string().contains("invalid ID"), "{err:#}");
    }

    #[test]
    fn validates_hostnames_at_label_and_length_boundaries() {
        let max_label = format!("{}.com", "a".repeat(63));
        let over_label = format!("{}.com", "a".repeat(64));
        let max_name = format!(
            "{}.{}.{}.{}.com",
            "a".repeat(61),
            "b".repeat(61),
            "c".repeat(61),
            "d".repeat(63)
        );
        let over_name = format!(
            "{}.{}.{}.{}.com",
            "a".repeat(62),
            "b".repeat(61),
            "c".repeat(61),
            "d".repeat(63)
        );
        assert_eq!(max_name.len(), 253);
        assert_eq!(over_name.len(), 254);

        for (name, expected) in [
            ("my-app.example.com", true),
            (max_label.as_str(), true),
            (max_name.as_str(), true),
            (".example.com", false),
            (over_label.as_str(), false),
            ("bad_label.example.com", false),
            ("localhost", false),
            (over_name.as_str(), false),
        ] {
            assert_eq!(is_hostname(name), expected, "{name}");
        }
    }
}
