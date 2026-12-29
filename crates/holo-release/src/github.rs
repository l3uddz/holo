//! The GitHub REST API: a repository's latest release, and its assets.
//!
//! The token goes only to the API origin. holo follows redirects itself, so
//! that rule lives here rather than in a library default: a download that
//! GitHub redirects to its asset storage, another origin, gets no token.
//! Errors name the repository, the asset and the status, never a URL or a
//! header, because download URLs carry signed query strings.

use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;
use holo_http::{LOOPBACK_HTTP, Origin, Secret, agent, describe};
use tracing::debug;
use ureq::Agent;
use ureq::http::{HeaderMap, Uri};

use crate::release::{Asset, Release};

/// The API that release builds always use.
const API: &str = "https://api.github.com";

/// Points a debug build, as the tests run it, at a local server.
const API_VAR: &str = "HOLO_GITHUB_API";

/// The REST API version holo was written against.
const API_VERSION: &str = "2026-03-10";

/// Variables holo reads a token from, in order. A stored `GITHUB_TOKEN`
/// comes after both.
const TOKEN_VARS: [&str; 2] = ["GITHUB_TOKEN", "GH_TOKEN"];

const MAX_REDIRECTS: usize = 5;

/// The most holo reads of an error response.
const ERROR_LIMIT: u64 = 4096;

/// The largest release description holo reads.
const JSON_LIMIT: u64 = 1024 * 1024;

/// Total deadline for JSON metadata and small downloads (such as `SHA256SUMS`).
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

/// Total deadline across redirect hops for larger release archive downloads.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// GitHub's rate limit stopped a request, so later requests would fail too.
#[derive(Debug)]
pub struct RateLimited(String);

impl fmt::Display for RateLimited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RateLimited {}

/// What a request asks for, which also decides where it may be redirected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Accept {
    /// API data, which must stay on the API origin.
    Json,
    /// An asset, which GitHub may serve from another origin.
    Binary,
}

impl Accept {
    const fn header(self) -> &'static str {
        match self {
            Self::Json => "application/vnd.github+json",
            Self::Binary => "application/octet-stream",
        }
    }
}

/// One answer: a redirect to follow, or the final response.
enum Hop {
    Redirect(Uri),
    Done(ureq::http::Response<ureq::Body>),
}

/// A client for one command.
pub struct Client {
    agent: Agent,
    base: String,
    api: Origin,
    token: Option<Secret>,
    user_agent: String,
}

impl Client {
    /// A client with the token from the environment or `holo env`.
    ///
    /// # Errors
    ///
    /// Returns an error if the API address or the HTTP client is invalid.
    pub fn new(config: &Config, version: &str) -> Result<Self> {
        let (base, is_test) = holo_http::api_origin(API, API_VAR, |name| std::env::var(name).ok())?;
        let api = Origin::of(&parse(&base)?).context("invalid API address")?;
        let token = token(|name| std::env::var(name).ok(), config);
        debug!(
            "using the GitHub API {}",
            if token.is_some() {
                "with a token"
            } else {
                "without a token"
            }
        );
        Ok(Self {
            // Only the test API of a debug build differs from GitHub's.
            agent: agent(is_test)?,
            base,
            api,
            token,
            user_agent: format!("holo/{version}"),
        })
    }

    /// The latest release of `repo`, as `owner/name`.
    ///
    /// # Errors
    ///
    /// Returns an error if `repo` is not a valid `owner/name`, the release
    /// request fails, or the response is invalid.
    pub fn latest(&self, repo: &str) -> Result<Release> {
        holo_config::check_repository(repo)?;
        debug!("reading the latest release of {repo}");
        let url = format!("{}/repos/{repo}/releases/latest", self.base);
        let json = self.get(&url, Accept::Json, JSON_LIMIT, repo, "the latest release")?;
        parse_release(&json).with_context(|| format!("invalid release data for {repo}"))
    }

    /// The contents of `asset`, at most `limit` bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if the asset cannot be downloaded within the limit.
    pub fn download(&self, repo: &str, asset: &Asset, limit: u64) -> Result<Vec<u8>> {
        debug!("downloading `{}` from {repo}", asset.name);
        let what = format!("`{}`", asset.name);
        self.get(&asset.url, Accept::Binary, limit, repo, &what)
    }

    /// Downloads `SHA256SUMS`, verifies that it has an entry for `asset_name`,
    /// downloads the archive within `archive_limit`, and checks its SHA-256.
    ///
    /// # Errors
    ///
    /// Returns an error if either asset is missing, a download fails, or the
    /// checksum does not match.
    pub fn download_verified(
        &self,
        repo: &str,
        release: &Release,
        asset_name: &str,
        archive_limit: u64,
    ) -> Result<Vec<u8>> {
        let assets = crate::release::assets(release, asset_name)?;
        let sums = self.download(repo, assets.sums, crate::release::SUMS_LIMIT)?;
        let expected = crate::release::expected_sum(&sums, &assets.archive.name)?;
        let archive = self.download(repo, assets.archive, archive_limit)?;
        crate::release::verify_sum(&expected, &assets.archive.name, &archive)?;
        Ok(archive)
    }

    fn get(
        &self,
        url: &str,
        accept: Accept,
        limit: u64,
        repo: &str,
        what: &str,
    ) -> Result<Vec<u8>> {
        let mut uri = parse(url)?;
        // Once a redirect leaves the API origin, never re-attach API headers even
        // if a subsequent redirect bounces back to it.
        let mut on_api = may_send_token(&uri, &self.api);
        let deadline = Instant::now() + request_timeout(accept, limit);
        for _ in 0..=MAX_REDIRECTS {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|duration| !duration.is_zero())
                .ok_or_else(|| {
                    anyhow!("failed to request {what} of {repo}: the request timed out")
                })?;
            match self.hop(&uri, accept, on_api, remaining, repo, what)? {
                Hop::Redirect(next) => {
                    on_api &= may_send_token(&next, &self.api);
                    uri = next;
                }
                Hop::Done(mut response) => {
                    return response
                        .body_mut()
                        .with_config()
                        .limit(limit)
                        .read_to_vec()
                        .map_err(|err| {
                            anyhow!("failed to read {what} of {repo}: {}", describe(&err))
                        });
                }
            }
        }
        bail!("GitHub redirected {what} of {repo} more than {MAX_REDIRECTS} times")
    }

    /// Sends one request and decides what its answer means.
    fn hop(
        &self,
        uri: &Uri,
        accept: Accept,
        on_api: bool,
        timeout: Duration,
        repo: &str,
        what: &str,
    ) -> Result<Hop> {
        check_transport(uri, LOOPBACK_HTTP)?;
        let mut response = self
            .send(uri, accept, on_api, timeout)
            .map_err(|err| anyhow!("failed to request {what} of {repo}: {}", describe(&err)))?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let next = next_hop(uri, response.headers(), accept, &self.api)
                .with_context(|| format!("GitHub redirected {what} of {repo}"))?;
            return Ok(Hop::Redirect(next));
        }
        // Some secondary rate limits say so only in the body, which is read
        // to decide and never shown.
        let body = if status == 403 {
            response
                .body_mut()
                .with_config()
                .limit(ERROR_LIMIT)
                .read_to_string()
                .unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(err) = status_error(
            status,
            response.headers(),
            &body,
            repo,
            self.token.is_some(),
            SystemTime::now(),
        ) {
            return Err(err);
        }
        Ok(Hop::Done(response))
    }

    fn send(
        &self,
        uri: &Uri,
        accept: Accept,
        on_api: bool,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let mut request = self
            .agent
            .get(uri.clone())
            .header("Accept", accept.header())
            .header("User-Agent", &self.user_agent);
        if on_api {
            request = request.header("X-GitHub-Api-Version", API_VERSION);
            if let Some(token) = &self.token {
                request = request.header("Authorization", format!("Bearer {}", token.expose()));
            }
        }
        request
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()
    }
}

/// Selects the overall deadline for a GitHub request: metadata calls and
/// small assets use the shorter metadata timeout, while larger archives get
/// the download timeout.
fn request_timeout(accept: Accept, limit: u64) -> Duration {
    if accept == Accept::Json || limit <= JSON_LIMIT {
        METADATA_TIMEOUT
    } else {
        DOWNLOAD_TIMEOUT
    }
}

/// The token from `GITHUB_TOKEN` or `GH_TOKEN` in the environment, or else
/// `GITHUB_TOKEN` stored with `holo env`.
fn token(env: impl Fn(&str) -> Option<String>, config: &Config) -> Option<Secret> {
    TOKEN_VARS
        .iter()
        .find_map(|name| env(name).filter(|value| !value.is_empty()))
        .or_else(|| {
            config
                .variable(TOKEN_VARS[0])
                .map(|(value, _)| value.to_owned())
        })
        .filter(|value| !value.is_empty())
        .map(Secret::new)
}

/// The API address: always GitHub's in a release build.
#[cfg(test)]
fn api_base(env: impl Fn(&str) -> Option<String>) -> Result<String> {
    Ok(holo_http::api_origin(API, API_VAR, env)?.0)
}

fn parse(url: &str) -> Result<Uri> {
    url.parse()
        .map_err(|_| anyhow!("GitHub returned an invalid URL"))
}

/// Requires HTTPS, or plain HTTP to a loopback host when `loopback_http`.
fn check_transport(uri: &Uri, loopback_http: bool) -> Result<()> {
    holo_http::check_transport(uri, loopback_http, "GitHub API")
}

fn may_send_token(uri: &Uri, api: &Origin) -> bool {
    Origin::of(uri).as_ref() == Some(api)
}

/// The target of a redirect. API data may only move within the API origin.
fn next_hop(current: &Uri, headers: &HeaderMap, accept: Accept, api: &Origin) -> Result<Uri> {
    let location = headers
        .get("location")
        .and_then(|value| value.to_str().ok())
        .context("the redirect has no location")?;
    let next = resolve(current, location)?;
    ensure!(
        accept == Accept::Binary || may_send_token(&next, api),
        "the redirect leaves the GitHub API"
    );
    Ok(next)
}

/// Resolves an absolute URL, or a path on the current origin.
fn resolve(current: &Uri, location: &str) -> Result<Uri> {
    let scheme = current.scheme_str().context("invalid redirect")?;
    let authority = current.authority().context("invalid redirect")?;
    let absolute = if location.starts_with("//") {
        format!("{scheme}:{location}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if has_scheme(location) {
        location.to_owned()
    } else {
        let path = current.path();
        let base = path.rfind('/').map_or("/", |end| &path[..=end]);
        format!("{scheme}://{authority}{base}{location}")
    };
    let next = parse(&absolute)?;
    ensure!(
        next.scheme().is_some() && next.host().is_some(),
        "invalid redirect"
    );
    Ok(next)
}

/// Whether `location` starts with a URL scheme, such as `https:`.
fn has_scheme(location: &str) -> bool {
    location.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The error for a final status, or `None` on success.
fn status_error(
    status: u16,
    headers: &HeaderMap,
    body: &str,
    repo: &str,
    has_token: bool,
    now: SystemTime,
) -> Option<anyhow::Error> {
    if (200..300).contains(&status) {
        return None;
    }
    if let Some(wait) = rate_limit_wait(status, headers, body, now) {
        let hint = if has_token {
            ""
        } else {
            "; set GITHUB_TOKEN for the higher limit of authenticated requests"
        };
        return Some(anyhow!(RateLimited(format!(
            "GitHub's rate limit is reached; try again {wait}{hint}"
        ))));
    }
    let message = match (status, has_token) {
        (401 | 403 | 404, false) => format!(
            "GitHub answered {status} for {repo}: it has no release, or the repository is private; set GITHUB_TOKEN"
        ),
        (401 | 403 | 404, true) => format!(
            "GitHub answered {status} for {repo}: it has no release, or the token is expired or cannot read the repository"
        ),
        _ => format!("GitHub answered {status} for {repo}"),
    };
    Some(anyhow!(message))
}

/// When to try again, if the response is a rate limit. GitHub may send a
/// secondary limit as a 429, or a 403 that says so in its body, without any
/// timing header; then it asks to wait at least a minute.
fn rate_limit_wait(
    status: u16,
    headers: &HeaderMap,
    body: &str,
    now: SystemTime,
) -> Option<String> {
    if !matches!(status, 403 | 429) {
        return None;
    }
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let number = |name: &str| header(name).and_then(|value| value.trim().parse::<u64>().ok());
    if let Some(seconds) = number("retry-after") {
        return Some(format!("in {seconds} seconds"));
    }
    if header("x-ratelimit-remaining") == Some("0") {
        return Some(number("x-ratelimit-reset").map_or_else(
            || "in a minute".to_owned(),
            |reset| minutes_until(reset, now),
        ));
    }
    let limited = status == 429 || body.to_ascii_lowercase().contains("rate limit");
    limited.then(|| "in a minute".to_owned())
}

fn minutes_until(reset: u64, now: SystemTime) -> String {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    format!(
        "in {} minutes",
        reset.saturating_sub(now).div_ceil(60).max(1)
    )
}

fn parse_release(json: &[u8]) -> Result<Release> {
    let value: serde_json::Value = serde_json::from_slice(json)?;
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .with_context(|| format!("missing `{key}`"))
    };
    let assets = value
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .context("missing `assets`")?
        .iter()
        .map(|asset| {
            Ok(Asset {
                name: text(asset, "name")?,
                url: text(asset, "url")?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Release {
        tag: text(&value, "tag_name")?,
        assets,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    use std::io::{BufRead as _, BufReader, Write as _};
    #[cfg(debug_assertions)]
    use std::net::TcpListener;
    #[cfg(debug_assertions)]
    use std::thread;

    use std::time::Duration;

    use super::*;

    fn uri(url: &str) -> Uri {
        url.parse().unwrap()
    }

    fn github() -> Origin {
        Origin::of(&uri(API)).unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, value.parse().unwrap());
        }
        map
    }

    #[test]
    fn sends_the_token_to_the_api_origin_only() {
        let api = github();
        assert!(may_send_token(
            &uri("https://api.github.com/repos/a/b"),
            &api
        ));
        assert!(may_send_token(&uri("https://API.github.com:443/x"), &api));
        for url in [
            "https://objects.githubusercontent.com/x?sig=1",
            "https://api.github.com:8443/x",
            "http://api.github.com/x",
        ] {
            assert!(!may_send_token(&uri(url), &api), "{url}");
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_external_asset_redirects_keep_the_query_but_lose_authorization(
            host in "[a-z]{1,16}", path in "[a-z0-9/]{1,24}", token in "[a-zA-Z0-9_-]{8,32}",
        ) {
            let here = uri("https://api.example.com/releases/latest");
            let api = Origin::of(&here).unwrap();
            let token = format!("signature-{token}");
            let location = format!("//api.example.com.{host}.example.com/{path}?sig={token}");
            let redirect = headers(&[("location", &location)]);
            let err = next_hop(&here, &redirect, Accept::Json, &api).unwrap_err();
            assert!(!format!("{err:#}").contains(&token));
            let target = next_hop(&here, &redirect, Accept::Binary, &api).unwrap();
            assert_eq!(target.to_string(), format!("https:{location}"));
            assert!(!may_send_token(&target, &api));
        }
    }

    #[test]
    fn keeps_api_redirects_on_the_api_origin() {
        let api = github();
        let here = uri("https://api.github.com/repos/a/b/releases/latest");
        let moved = headers(&[("location", "/repositories/1/releases/latest")]);
        let next = next_hop(&here, &moved, Accept::Json, &api).unwrap();
        assert_eq!(
            next.to_string(),
            "https://api.github.com/repositories/1/releases/latest"
        );

        let away = headers(&[("location", "https://example.com/x")]);
        let err = next_hop(&here, &away, Accept::Json, &api).unwrap_err();
        assert!(err.to_string().contains("leaves the GitHub API"), "{err}");
        let next = next_hop(&here, &away, Accept::Binary, &api).unwrap();
        assert!(!may_send_token(&next, &api));

        let other = headers(&[("location", "//objects.example.com/x?sig=1")]);
        let next = next_hop(&here, &other, Accept::Binary, &api).unwrap();
        assert_eq!(next.to_string(), "https://objects.example.com/x?sig=1");
        let relative = headers(&[("location", "other?page=2")]);
        let next = next_hop(&here, &relative, Accept::Json, &api).unwrap();
        assert_eq!(
            next.to_string(),
            "https://api.github.com/repos/a/b/releases/other?page=2"
        );
        for non_scheme in ["1:release", "a_b:release"] {
            let relative = headers(&[("location", non_scheme)]);
            let next = next_hop(&here, &relative, Accept::Json, &api).unwrap();
            assert_eq!(
                next.to_string(),
                format!("https://api.github.com/repos/a/b/releases/{non_scheme}"),
                "{non_scheme}"
            );
        }

        let err = next_hop(&here, &HeaderMap::new(), Accept::Binary, &api).unwrap_err();
        assert!(err.to_string().contains("no location"), "{err}");
    }

    #[test]
    fn requires_https_except_for_loopback_in_tests() {
        check_transport(&uri("https://example.com/x"), false).unwrap();
        check_transport(&uri("http://127.0.0.1:8080/x"), true).unwrap();
        check_transport(&uri("http://localhost:8080/x"), true).unwrap();
        for (url, loopback) in [
            ("http://127.0.0.1:8080/x", false),
            ("http://192.0.2.1/x", true),
            ("ftp://127.0.0.1/x", true),
        ] {
            assert!(check_transport(&uri(url), loopback).is_err(), "{url}");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn accepts_only_loopback_test_addresses() {
        let with = |value: &str| api_base(|_| Some(value.to_owned()));
        assert_eq!(with("http://127.0.0.1:9/").unwrap(), "http://127.0.0.1:9");
        assert_eq!(with("http://localhost:9").unwrap(), "http://localhost:9");
        for value in [
            "http://192.0.2.1",
            "https://example.com",
            "https://127.0.0.1:9",
            "http://127.0.0.1:9/api",
            "nonsense",
        ] {
            assert!(with(value).is_err(), "{value}");
        }
        assert_eq!(api_base(|_| None).unwrap(), API);
        assert_eq!(with("").unwrap(), API);
    }

    #[test]
    fn maps_statuses_to_errors() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let none = HeaderMap::new();
        assert!(status_error(200, &none, "", "a/b", false, now).is_none());

        let err = status_error(404, &none, "", "a/b", false, now).unwrap();
        assert!(
            err.to_string().contains("answered 404 for a/b: it has no release, or the repository is private; set GITHUB_TOKEN"),
            "{err}"
        );
        let err = status_error(401, &none, "", "a/b", true, now).unwrap();
        assert!(err.to_string().contains("token is expired"), "{err}");
        let err = status_error(500, &none, "", "a/b", true, now).unwrap();
        assert_eq!(err.to_string(), "GitHub answered 500 for a/b");
    }

    #[test]
    fn stops_on_rate_limits() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let used_up = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1500"),
        ]);
        let err = status_error(403, &used_up, "", "a/b", false, now).unwrap();
        assert!(err.downcast_ref::<RateLimited>().is_some());
        assert!(err.to_string().contains("try again in 9 minutes"), "{err}");
        assert!(err.to_string().contains("set GITHUB_TOKEN"), "{err}");

        let secondary = headers(&[("x-ratelimit-remaining", "12"), ("retry-after", "30")]);
        let err = status_error(429, &secondary, "", "a/b", true, now).unwrap();
        assert!(err.downcast_ref::<RateLimited>().is_some());
        assert!(err.to_string().contains("in 30 seconds"), "{err}");
        assert!(!err.to_string().contains("GITHUB_TOKEN"), "{err}");

        let plain = headers(&[("x-ratelimit-remaining", "12")]);
        let err = status_error(403, &plain, "Resource not accessible", "a/b", true, now).unwrap();
        assert!(err.downcast_ref::<RateLimited>().is_none());
    }

    #[test]
    fn stops_on_secondary_rate_limits_without_timing() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let plain = headers(&[("x-ratelimit-remaining", "12")]);
        for (status, body) in [
            (429, ""),
            (
                403,
                r#"{"message":"You have exceeded a secondary rate limit."}"#,
            ),
        ] {
            let err = status_error(status, &plain, body, "a/b", true, now).unwrap();
            assert!(err.downcast_ref::<RateLimited>().is_some(), "{status}");
            assert!(err.to_string().contains("try again in a minute"), "{err}");
            assert!(!err.to_string().contains("secondary"), "{err}");
        }
    }

    #[test]
    fn reads_a_release() {
        let json = br#"{"tag_name":"v1.2.3","assets":[{"name":"SHA256SUMS","url":"https://api.github.com/repos/a/b/releases/assets/1","size":9}]}"#;
        let release = parse_release(json).unwrap();
        assert_eq!(release.tag, "v1.2.3");
        assert_eq!(release.assets[0].name, "SHA256SUMS");
        assert!(parse_release(br#"{"assets":[]}"#).is_err());
    }

    /// A server that answers every request with a redirect to itself.
    #[cfg(debug_assertions)]
    fn redirect_loop() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let location = format!("{base}/again");
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let reply = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        base
    }

    // Needs plain HTTP to a loopback host, which only debug builds allow.
    #[cfg(debug_assertions)]
    #[test]
    fn stops_after_five_redirects() {
        let base = redirect_loop();
        let client = Client {
            agent: agent(true).unwrap(),
            api: Origin::of(&uri(&base)).unwrap(),
            base: base.clone(),
            token: None,
            user_agent: "holo/test".to_owned(),
        };
        let asset = Asset {
            name: "SHA256SUMS".to_owned(),
            url: format!("{base}/asset"),
        };
        let err = client.download("a/b", &asset, 10).unwrap_err();
        assert!(err.to_string().contains("more than 5 times"), "{err}");
    }

    #[test]
    fn latest_rejects_invalid_repo_names_before_requesting() {
        let client = Client {
            agent: agent(true).unwrap(),
            api: github(),
            base: API.to_owned(),
            token: None,
            user_agent: "holo/test".to_owned(),
        };
        for repo in [
            "",
            "only-one",
            "../escape",
            "owner/repo/extra",
            "owner/repo?foo=1",
            "owner/repo#frag",
        ] {
            let err = client.latest(repo).unwrap_err();
            assert!(err.to_string().contains("owner/name"), "{repo}: {err:#}");
        }
    }

    #[cfg(debug_assertions)]
    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut headers = String::new();
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 2 {
            headers.push_str(&line);
            line.clear();
        }
        (first, headers.to_ascii_lowercase())
    }

    #[cfg(debug_assertions)]
    #[test]
    fn bounced_redirect_never_reattaches_token_or_api_version() {
        let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_base = format!("http://{}", api_listener.local_addr().unwrap());
        let other_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_base = format!("http://{}", other_listener.local_addr().unwrap());

        let api_for_other = api_base.clone();
        let other_handle = thread::spawn(move || {
            let (mut stream, _) = other_listener.accept().unwrap();
            let (_, headers) = read_http_request(&mut stream);
            assert!(!headers.contains("authorization:"), "{headers}");
            assert!(!headers.contains("x-github-api-version:"), "{headers}");
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: {api_for_other}/bounced\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });

        let api_handle = thread::spawn(move || {
            let (mut first, _) = api_listener.accept().unwrap();
            let (_, headers) = read_http_request(&mut first);
            assert!(
                headers.contains("authorization: bearer secret-tok"),
                "{headers}"
            );
            assert!(headers.contains("x-github-api-version:"), "{headers}");
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: {other_base}/storage\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            first.write_all(reply.as_bytes()).unwrap();

            let (mut second, _) = api_listener.accept().unwrap();
            let (req, headers) = read_http_request(&mut second);
            assert!(req.starts_with("GET /bounced "), "{req}");
            assert!(!headers.contains("authorization:"), "{headers}");
            assert!(!headers.contains("x-github-api-version:"), "{headers}");
            second
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let client = Client {
            agent: agent(true).unwrap(),
            api: Origin::of(&uri(&api_base)).unwrap(),
            base: api_base.clone(),
            token: Some(Secret::new("secret-tok".to_owned())),
            user_agent: "holo/test".to_owned(),
        };
        let asset = Asset {
            name: "SHA256SUMS".to_owned(),
            url: format!("{api_base}/asset"),
        };
        let body = client.download("a/b", &asset, 64).unwrap();
        assert_eq!(body, b"ok");
        api_handle.join().unwrap();
        other_handle.join().unwrap();
    }

    #[test]
    fn selects_metadata_or_download_timeout() {
        for (accept, limit, expected) in [
            (Accept::Json, JSON_LIMIT + 1, METADATA_TIMEOUT),
            (Accept::Binary, JSON_LIMIT, METADATA_TIMEOUT),
            (Accept::Binary, JSON_LIMIT + 1, DOWNLOAD_TIMEOUT),
        ] {
            assert_eq!(
                request_timeout(accept, limit),
                expected,
                "{accept:?} {limit}"
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn reads_release_json_larger_than_two_kib() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let padding = "x".repeat(4096);
        let payload = format!(r#"{{"tag_name":"v1.2.3","body":"{padding}","assets":[]}}"#);
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let client = Client {
            agent: agent(true).unwrap(),
            api: Origin::of(&uri(&base)).unwrap(),
            base,
            token: None,
            user_agent: "holo/test".to_owned(),
        };
        let release = client.latest("a/b").unwrap();
        assert_eq!(release.tag, "v1.2.3");
        handle.join().unwrap();
    }
}
