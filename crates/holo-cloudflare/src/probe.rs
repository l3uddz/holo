//! A check that a route asks for the Cloudflare Access login: one request
//! without a token or a login, that follows no redirect.

use std::time::Duration;

use anyhow::Result;
use holo_http::{LOOPBACK_HTTP, agent, check_transport, describe};
use tracing::debug;
use ureq::Agent;
use ureq::http::Uri;

/// Points a debug build, as the tests run it, at a local server.
#[cfg(debug_assertions)]
const PROBE_VAR: &str = "HOLO_CLOUDFLARE_PROBE";

/// What one request to the route showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A redirect to the account's Access login.
    Access,
    /// An answer without the login, with its status.
    Open(u16),
    /// No answer yet that decides, with the reason.
    Retry(String),
}

/// Requests `https://<hostname>/`.
pub struct Prober {
    agent: Agent,
    url: String,
}

impl Prober {
    /// A prober for `hostname`, or for the test address of a debug build.
    ///
    /// # Errors
    ///
    /// Fails for an invalid test address, or when the system has no CA
    /// certificates.
    pub fn new(hostname: &str) -> Result<Self> {
        let origin = probe_origin(hostname, |name| std::env::var(name).ok())?;
        Ok(Self {
            agent: agent(origin.starts_with("http://"))?,
            url: format!("{origin}/"),
        })
    }

    /// One request, that gives up after `timeout`. A redirect counts as the
    /// login only when it goes to `https://<auth_domain>`.
    #[must_use]
    pub fn check(&self, auth_domain: &str, timeout: Duration) -> Probe {
        let Ok(uri) = self.url.parse::<Uri>() else {
            return Probe::Retry("the route's address is invalid".to_owned());
        };
        if let Err(err) = check_transport(&uri, LOOPBACK_HTTP, "route") {
            return Probe::Retry(err.to_string());
        }
        let answer = self
            .agent
            .get(uri)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call();
        match answer {
            Ok(response) => {
                let status = response.status().as_u16();
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok());
                let probe = classify(status, location, auth_domain);
                debug!("the route answered {status}: {probe:?}");
                probe
            }
            Err(err) => Probe::Retry(describe(&err)),
        }
    }
}

/// The statuses that send a client to the `Location` URL. A 300 or 304
/// does not.
const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// What an answer means. `Location` is read, never kept or shown.
fn classify(status: u16, location: Option<&str>, auth_domain: &str) -> Probe {
    if REDIRECTS.contains(&status) && location.is_some_and(|to| is_login(to, auth_domain)) {
        return Probe::Access;
    }
    if status == 404 || status >= 500 {
        return Probe::Retry(format!("the route answered {status}"));
    }
    Probe::Open(status)
}

/// Whether `location` is an absolute HTTPS URL on `auth_domain`'s default
/// port.
fn is_login(location: &str, auth_domain: &str) -> bool {
    let Ok(uri) = location.parse::<Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && uri.port_u16().is_none_or(|port| port == 443)
        && uri
            .host()
            .is_some_and(|host| host.eq_ignore_ascii_case(auth_domain))
}

/// `https://<hostname>`: always in a release build.
#[cfg_attr(
    not(debug_assertions),
    expect(
        unused_variables,
        clippy::unnecessary_wraps,
        reason = "only debug builds read the variable"
    )
)]
fn probe_origin(hostname: &str, env: impl Fn(&str) -> Option<String>) -> Result<String> {
    #[cfg(debug_assertions)]
    if let Some(value) = env(PROBE_VAR).filter(|value| !value.is_empty()) {
        return holo_http::test_origin(PROBE_VAR, &value);
    }
    Ok(format!("https://{hostname}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};

    const TEAM: &str = "team.cloudflareaccess.com";

    fn prober(fake: &Fake) -> Prober {
        Prober {
            agent: agent(true).unwrap(),
            url: format!("{}/", fake.origin()),
        }
    }

    #[test]
    fn passes_only_a_redirect_to_the_accounts_login() {
        let login = "https://team.cloudflareaccess.com/cdn-cgi/access/login/x?kid=1";
        assert_eq!(classify(302, Some(login), TEAM), Probe::Access);
        assert_eq!(
            classify(302, Some("https://TEAM.cloudflareaccess.com:443/"), TEAM),
            Probe::Access
        );
        for location in [
            "https://other.cloudflareaccess.com/",
            "/login",
            "http://team.cloudflareaccess.com/",
            "https://team.cloudflareaccess.com:8443/",
            "https://evil.example.com/team.cloudflareaccess.com",
            "https://team.cloudflareaccess.com.evil.example.com/",
        ] {
            assert_eq!(
                classify(302, Some(location), TEAM),
                Probe::Open(302),
                "{location}"
            );
        }
    }

    #[test]
    fn passes_only_statuses_that_redirect() {
        let login = "https://team.cloudflareaccess.com/";
        for status in [300, 304, 305, 399] {
            assert_eq!(classify(status, Some(login), TEAM), Probe::Open(status));
        }
        for status in REDIRECTS {
            assert_eq!(classify(status, Some(login), TEAM), Probe::Access);
        }
    }

    #[test]
    fn treats_other_answers_as_open_or_retried() {
        let login = "https://team.cloudflareaccess.com/";
        assert_eq!(classify(302, None, TEAM), Probe::Open(302));
        assert_eq!(classify(200, Some(login), TEAM), Probe::Open(200));
        assert_eq!(classify(403, None, TEAM), Probe::Open(403));
        for status in [404, 502, 530] {
            assert!(
                matches!(classify(status, None, TEAM), Probe::Retry(_)),
                "{status}"
            );
        }
    }

    #[test]
    fn requests_the_route_without_a_token() {
        let fake = Fake::start();
        fake.fallback(Reply::status(302).header("location", "https://team.cloudflareaccess.com/x"));
        assert_eq!(
            prober(&fake).check(TEAM, Duration::from_secs(5)),
            Probe::Access
        );
        let seen = fake.seen();
        assert_eq!(
            (seen[0].method.as_str(), seen[0].path.as_str()),
            ("GET", "/")
        );
        assert_eq!(seen[0].authorization, None);

        fake.fallback(Reply::status(200));
        assert_eq!(
            prober(&fake).check(TEAM, Duration::from_secs(5)),
            Probe::Open(200)
        );
    }

    #[test]
    fn retries_without_an_answer() {
        let closed = Prober {
            agent: agent(true).unwrap(),
            url: "http://127.0.0.1:9/".to_owned(),
        };
        assert!(matches!(
            closed.check(TEAM, Duration::from_secs(5)),
            Probe::Retry(_)
        ));

        let fake = Fake::start();
        fake.fallback(Reply::status(200).delay(Duration::from_secs(5)));
        let probe = prober(&fake).check(TEAM, Duration::from_millis(200));
        assert_eq!(probe, Probe::Retry("the request timed out".to_owned()));
    }

    #[test]
    fn keeps_the_location_out_of_the_result() {
        let fake = Fake::start();
        fake.fallback(
            Reply::status(302).header("location", "https://example.com/?token=secret-sig"),
        );
        let probe = prober(&fake).check(TEAM, Duration::from_secs(5));
        assert_eq!(probe, Probe::Open(302));
        assert!(!format!("{probe:?}").contains("secret-sig"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn uses_https_unless_a_test_address_is_set() {
        assert_eq!(
            probe_origin("dockflare.example.com", |_| None).unwrap(),
            "https://dockflare.example.com"
        );
        assert_eq!(
            probe_origin("dockflare.example.com", |_| Some(
                "http://127.0.0.1:9".to_owned()
            ))
            .unwrap(),
            "http://127.0.0.1:9"
        );
        assert!(probe_origin("x.example.com", |_| Some("http://192.0.2.1".to_owned())).is_err());
    }
}
