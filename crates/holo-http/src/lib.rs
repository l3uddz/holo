//! The HTTPS agent that holo's API clients share: `ring`, the system's CA
//! certificates, no redirects followed by the library, and error statuses
//! returned as responses. Each client keeps its own rules for redirects,
//! tokens and origins.

use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use tracing::debug;
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

/// Plain HTTP is allowed only to loopback hosts, and only in debug builds.
pub const LOOPBACK_HTTP: bool = cfg!(debug_assertions);

/// A credential. Its value is reachable only through [`Secret::expose`], and
/// its `Debug` output hides it.
pub struct Secret(String);

impl Secret {
    /// Wraps `value`.
    #[must_use]
    pub const fn new(value: String) -> Self {
        Self(value)
    }

    /// The value, for the one header that carries it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// The scheme, host and port of a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin {
    /// The origin of `uri`, with the default port filled in. `None` for a
    /// URL without a scheme or host, or with a scheme other than HTTP(S).
    #[must_use]
    pub fn of(uri: &Uri) -> Option<Self> {
        let scheme = uri.scheme_str()?.to_ascii_lowercase();
        let port = uri.port_u16().or(match scheme.as_str() {
            "https" => Some(443),
            "http" => Some(80),
            _ => None,
        })?;
        Some(Self {
            host: uri.host()?.to_ascii_lowercase(),
            scheme,
            port,
        })
    }
}

/// Whether `host` is a loopback name that a test server may use.
#[must_use]
fn is_loopback(host: &str) -> bool {
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

/// Requires HTTPS, or plain HTTP to a loopback host when `loopback_http`.
/// `what` names the address in the error, such as `the GitHub API`.
///
/// # Errors
///
/// Fails for any other scheme or host.
pub fn check_transport(uri: &Uri, loopback_http: bool, what: &str) -> Result<()> {
    match uri.scheme_str() {
        Some("https") => Ok(()),
        Some("http") if loopback_http && uri.host().is_some_and(is_loopback) => Ok(()),
        _ => bail!("the {what} address must use HTTPS"),
    }
}

/// A test address from the variable `var`: `http://` on a loopback host,
/// with no path. Returned without a trailing slash.
///
/// # Errors
///
/// Fails for any other value.
pub fn test_origin(var: &str, value: &str) -> Result<String> {
    let invalid = || anyhow!("{var} must be http://127.0.0.1:<port> or http://localhost:<port>");
    let uri: Uri = value.parse().map_err(|_| invalid())?;
    let loopback = uri.scheme_str() == Some("http") && uri.host().is_some_and(is_loopback);
    let no_path = matches!(uri.path(), "" | "/") && uri.query().is_none();
    ensure!(loopback && no_path, invalid());
    Ok(value.trim_end_matches('/').to_owned())
}

/// Resolves an API origin, returning `(origin, is_test_origin)`.
///
/// In release builds this always returns `(default, false)`. In debug builds,
/// when `env(test_var)` is set and non-empty, validates it via
/// [`test_origin`] and returns `(origin, true)`.
///
/// # Errors
///
/// Fails in debug builds when `test_var` holds an invalid loopback address.
#[cfg_attr(
    not(debug_assertions),
    expect(
        unused_variables,
        clippy::unnecessary_wraps,
        reason = "only debug builds read the test override variable"
    )
)]
pub fn api_origin(
    default: &str,
    test_var: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Result<(String, bool)> {
    #[cfg(debug_assertions)]
    if let Some(value) = env(test_var).filter(|value| !value.is_empty()) {
        return Ok((test_origin(test_var, &value)?, true));
    }
    Ok((default.to_owned(), false))
}

/// A short reason for a failed request, without the URL that some errors
/// carry.
#[must_use]
pub fn describe(err: &ureq::Error) -> String {
    match err {
        ureq::Error::Timeout(_) => "the request timed out".to_owned(),
        ureq::Error::HostNotFound => "the host was not found".to_owned(),
        ureq::Error::ConnectionFailed => "the connection failed".to_owned(),
        ureq::Error::BodyExceedsLimit(limit) => format!("it is larger than {limit} bytes"),
        ureq::Error::Io(err) => describe_io(err),
        ureq::Error::Tls(reason) => format!("TLS failed: {reason}"),
        ureq::Error::Rustls(err) => format!("TLS failed: {err}"),
        ureq::Error::ConnectProxyFailed(_) | ureq::Error::InvalidProxyUrl => {
            "the proxy failed".to_owned()
        }
        _ => "the request failed".to_owned(),
    }
}

/// Maps `getaddrinfo` lookup failures (which `std` reports with an
/// uncategorized `ErrorKind`) to fixed, URL-safe reasons, falling back to
/// `ErrorKind` for every other I/O error.
fn describe_io(err: &io::Error) -> String {
    if let Some(detail) = err
        .to_string()
        .strip_prefix("failed to lookup address information: ")
    {
        return describe_dns_detail(detail).to_owned();
    }
    format!("{}", err.kind())
}

fn describe_dns_detail(detail: &str) -> &'static str {
    match detail {
        "Temporary failure in name resolution" | "Try again" => "temporary DNS lookup failure",
        "Name or service not known"
        | "No address associated with hostname"
        | "Name does not resolve" => "the host was not found",
        _ => "DNS lookup failed",
    }
}

/// An agent with the system's CA certificates and `ring`, that returns
/// redirects and error statuses as responses. A `direct` agent ignores proxy
/// variables, so a token sent to a local test API never passes a proxy.
///
/// # Errors
///
/// Fails when the system has no CA certificates.
pub fn agent(direct: bool) -> Result<Agent> {
    #[expect(
        deprecated,
        reason = "holo uses ring to avoid building aws-lc-sys for musl"
    )]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(RootCerts::Specific(Arc::new(native_roots()?)))
        .build();
    let mut config = Agent::config_builder()
        .tls_config(tls)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(300)));
    if direct {
        config = config.proxy(None);
    }
    Ok(config.build().into())
}

fn native_roots() -> Result<Vec<Certificate<'static>>> {
    let loaded = rustls_native_certs::load_native_certs();
    for err in &loaded.errors {
        debug!("skipping CA certificates: {err}");
    }
    ensure!(
        !loaded.certs.is_empty(),
        "no CA certificates found; install the ca-certificates package or set SSL_CERT_FILE"
    );
    Ok(loaded
        .certs
        .iter()
        .map(|cert| Certificate::from_der(cert.as_ref()).to_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(url: &str) -> Uri {
        url.parse().unwrap()
    }

    proptest::proptest! {
        #[test]
        fn proptest_origins_ignore_host_case_and_path_but_distinguish_ports(
            label in "[a-z][a-z0-9]{0,16}", port in 1u16..u16::MAX,
        ) {
            let origin = Origin::of(&uri(&format!("https://{label}.example.com:{port}"))).unwrap();
            let same = format!("https://{}.EXAMPLE.com:{port}/path?q=1", label.to_uppercase());
            let other = format!("https://{label}.example.com:{}", port + 1);
            assert_eq!(Origin::of(&uri(&same)).as_ref(), Some(&origin));
            assert_ne!(Origin::of(&uri(&other)).unwrap(), origin);
        }

        #[test]
        fn proptest_loopback_prefix_does_not_permit_http_to_another_domain(
            prefix in "localhost|127\\.0\\.0\\.1", label in "[a-z]{1,12}", port in 1u16..=65535,
        ) {
            let address = format!("http://{prefix}.{label}.example.com:{port}");
            assert!(test_origin("TEST_ORIGIN", &address).is_err());
            assert!(check_transport(&uri(&address), true, "API").is_err());
        }

        #[test]
        fn proptest_describe_io_maps_dns_errors_without_leaking_payloads(
            secret in "[a-z0-9]{4,16}",
            kind_idx in 0usize..4,
            dns_idx in 0usize..6,
        ) {
            let token = format!("tok_{secret}");
            let url = format!("https://{secret}.example.com/?token={token}");
            let kinds = [
                io::ErrorKind::BrokenPipe,
                io::ErrorKind::ConnectionRefused,
                io::ErrorKind::ConnectionReset,
                io::ErrorKind::TimedOut,
            ];
            let kind = kinds[kind_idx];
            let io_text = describe(&ureq::Error::Io(io::Error::new(kind, url.clone())));
            assert_eq!(io_text, format!("{kind}"));
            assert!(!io_text.contains(&token));
            assert!(!io_text.contains("example.com"));

            let dns_cases: [(&str, &str); 6] = [
                ("Temporary failure in name resolution", "temporary DNS lookup failure"),
                ("Try again", "temporary DNS lookup failure"),
                ("Name or service not known", "the host was not found"),
                ("No address associated with hostname", "the host was not found"),
                ("Name does not resolve", "the host was not found"),
                (&url, "DNS lookup failed"),
            ];
            let (detail, expected) = dns_cases[dns_idx];
            let msg = format!("failed to lookup address information: {detail}");
            let dns_text = describe(&ureq::Error::Io(io::Error::other(msg)));
            assert_eq!(dns_text, expected);
            assert!(!dns_text.contains(&token));
            assert!(!dns_text.contains("example.com"));
        }
    }

    #[test]
    fn requires_https_except_for_loopback_in_tests() {
        check_transport(&uri("https://example.com/x"), false, "test").unwrap();
        check_transport(&uri("http://127.0.0.1:8080/x"), true, "test").unwrap();
        check_transport(&uri("http://localhost:8080/x"), true, "test").unwrap();
        for (url, loopback) in [
            ("http://127.0.0.1:8080/x", false),
            ("http://192.0.2.1/x", true),
            ("ftp://127.0.0.1/x", true),
        ] {
            let err = check_transport(&uri(url), loopback, "test API").unwrap_err();
            assert_eq!(err.to_string(), "the test API address must use HTTPS");
        }
    }

    #[test]
    fn accepts_only_loopback_test_addresses() {
        assert_eq!(
            test_origin("V", "http://127.0.0.1:9/").unwrap(),
            "http://127.0.0.1:9"
        );
        assert_eq!(
            test_origin("V", "http://localhost:9").unwrap(),
            "http://localhost:9"
        );
        for value in [
            "http://192.0.2.1",
            "https://example.com",
            "https://127.0.0.1:9",
            "http://127.0.0.1:9/api",
            "http://127.0.0.1:9/?a=1",
            "nonsense",
        ] {
            let err = test_origin("V", value).unwrap_err();
            assert!(err.to_string().starts_with("V must be"), "{value}");
        }
    }

    #[test]
    fn compares_origins_with_default_ports() {
        let api = Origin::of(&uri("https://api.example.com")).unwrap();
        assert_eq!(
            Origin::of(&uri("https://API.example.com:443/x")),
            Some(api.clone())
        );
        let plain = Origin::of(&uri("http://api.example.com")).unwrap();
        assert_eq!(
            Origin::of(&uri("http://API.example.com:80/x")),
            Some(plain.clone())
        );
        assert_ne!(
            Origin::of(&uri("http://api.example.com:8080/x")).as_ref(),
            Some(&plain)
        );
        for url in [
            "https://api.example.com:8443/x",
            "http://api.example.com/x",
            "https://example.com/x",
        ] {
            assert_ne!(Origin::of(&uri(url)).as_ref(), Some(&api), "{url}");
        }
        assert!(Origin::of(&uri("ftp://example.com/x")).is_none());
    }

    #[test]
    fn describes_request_errors_without_leaking_details() {
        let cases = [
            (
                ureq::Error::Timeout(ureq::Timeout::Global),
                "the request timed out",
            ),
            (ureq::Error::HostNotFound, "the host was not found"),
            (ureq::Error::ConnectionFailed, "the connection failed"),
            (
                ureq::Error::BodyExceedsLimit(4096),
                "it is larger than 4096 bytes",
            ),
            (
                ureq::Error::Io(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "https://secret.example.com/?token=leak",
                )),
                "broken pipe",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: Temporary failure in name resolution",
                )),
                "temporary DNS lookup failure",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: Try again",
                )),
                "temporary DNS lookup failure",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: Name or service not known",
                )),
                "the host was not found",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: No address associated with hostname",
                )),
                "the host was not found",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: Name does not resolve",
                )),
                "the host was not found",
            ),
            (
                ureq::Error::Io(io::Error::other(
                    "failed to lookup address information: Non-recoverable error",
                )),
                "DNS lookup failed",
            ),
            (
                ureq::Error::Tls("handshake rejected"),
                "TLS failed: handshake rejected",
            ),
            (
                ureq::Error::ConnectProxyFailed("http://proxy.example.com".to_owned()),
                "the proxy failed",
            ),
            (ureq::Error::InvalidProxyUrl, "the proxy failed"),
            (ureq::Error::TooManyRedirects, "the request failed"),
        ];
        for (err, expected) in cases {
            assert_eq!(describe(&err), expected, "{err:?}");
        }
        let rustls_err = ureq::Error::Rustls(rustls::Error::InvalidMessage(
            rustls::InvalidMessage::InvalidEmptyPayload,
        ));
        let text = describe(&rustls_err);
        assert!(text.starts_with("TLS failed: "), "{text}");
    }

    #[test]
    fn describes_real_dns_lookup_failure_without_uncategorized_error() {
        // Regression: std::net::ToSocketAddrs wraps getaddrinfo errors in
        // io::ErrorKind::Uncategorized, which previously printed as
        // "uncategorized error" on DNS timeouts and lookup failures.
        let err = std::net::ToSocketAddrs::to_socket_addrs("a..b:443").unwrap_err();
        let text = describe(&ureq::Error::Io(err));
        assert!(
            matches!(
                text.as_str(),
                "the host was not found" | "DNS lookup failed"
            ),
            "unexpected DNS description: {text}"
        );
    }

    #[test]
    fn loads_non_empty_native_root_certificates() {
        let roots = native_roots().unwrap();
        assert!(!roots.is_empty());
    }

    #[test]
    fn hides_the_secret() {
        let secret = Secret::new("ghp_example123".to_owned());
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        assert_eq!(secret.expose(), "ghp_example123");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn api_origin_uses_default_or_validated_loopback_override() {
        assert_eq!(
            api_origin("https://api.example.com", "TEST_API", |_| None).unwrap(),
            ("https://api.example.com".to_owned(), false)
        );
        assert_eq!(
            api_origin("https://api.example.com", "TEST_API", |_| {
                Some("http://127.0.0.1:9/".to_owned())
            })
            .unwrap(),
            ("http://127.0.0.1:9".to_owned(), true)
        );
        assert!(
            api_origin("https://api.example.com", "TEST_API", |_| {
                Some("https://example.com".to_owned())
            })
            .is_err()
        );
    }
}
