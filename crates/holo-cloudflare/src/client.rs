//! Requests to the Cloudflare API: the fixed origin, the bearer token, the
//! response envelope and complete paging.

use std::fmt;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;
use holo_http::{LOOPBACK_HTTP, Origin, Secret, agent, check_transport, describe};
use serde_json::Value;
use tracing::debug;
use ureq::Agent;
use ureq::http::{Response, Uri};

use crate::token::{permissions, token};

/// The API origin that release builds always use.
const API: &str = "https://api.cloudflare.com";

/// The path every API request starts with.
const PREFIX: &str = "/client/v4";

/// Points a debug build, as the tests run it, at a local server.
const API_VAR: &str = "HOLO_CLOUDFLARE_API";

/// The largest answer holo reads.
const BODY_LIMIT: u64 = 1024 * 1024;

/// How many items holo asks for per page.
pub(crate) const PER_PAGE: usize = 100;

/// The most pages holo reads of one list.
const PAGE_LIMIT: u64 = 100;

/// How long one request may take, unless the caller sets less.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most error codes an error names.
const MAX_CODES: usize = 5;

/// The HTTP methods holo sends to the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Delete,
}

/// An answer that was not a success, by status and Cloudflare's codes.
#[derive(Debug)]
pub struct ApiError {
    /// What holo asked for, such as `listing DNS records`.
    pub what: String,
    /// The HTTP status.
    pub status: u16,
    /// The numeric codes of Cloudflare's `errors` list.
    pub codes: Vec<i64>,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cloudflare answered {} to {}", self.status, self.what)?;
        if !self.codes.is_empty() {
            let codes: Vec<String> = self.codes.iter().map(ToString::to_string).collect();
            write!(f, " (error codes {})", codes.join(", "))?;
        }
        match self.status {
            401 | 403 => write!(
                f,
                "; the token may be invalid or lack a permission. It needs {}",
                permissions()
            ),
            429 => f.write_str("; the rate limit is reached, so try again in a few minutes"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for ApiError {}

/// A client for the Cloudflare API, with the token from the environment or
/// `holo env`.
pub struct Client {
    agent: Agent,
    base: String,
    api: Origin,
    token: Secret,
    user_agent: String,
    deadline: Option<Instant>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client for the API, with the token from `CLOUDFLARE_API_TOKEN` in
    /// the environment, or else stored with `holo env`.
    ///
    /// # Errors
    ///
    /// Fails without a token, for an invalid test address, or when the
    /// system has no CA certificates.
    pub fn new(config: &Config) -> Result<Self> {
        let env = |name: &str| std::env::var(name).ok();
        let token = token(env, config)?;
        let (origin, is_test) = holo_http::api_origin(API, API_VAR, env)?;
        Self::build_with(&origin, is_test, token)
    }

    #[cfg(test)]
    pub(crate) fn build(origin: &str, token: Secret) -> Result<Self> {
        Self::build_with(origin, origin != API, token)
    }

    fn build_with(origin: &str, is_test: bool, token: Secret) -> Result<Self> {
        let uri: Uri = origin.parse().map_err(|_| anyhow!("invalid API address"))?;
        let api = Origin::of(&uri).context("invalid API address")?;
        Ok(Self {
            // Only the test API of a debug build differs from Cloudflare's.
            agent: agent(is_test)?,
            base: format!("{origin}{PREFIX}"),
            api,
            token,
            user_agent: concat!("holo/", env!("CARGO_PKG_VERSION")).to_owned(),
            deadline: None,
        })
    }

    /// Makes every later request end by `deadline`, or clears it with
    /// `None`. Each request still takes at most 30 seconds.
    pub const fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    /// How long the next request may take, or an error once the deadline
    /// has passed.
    fn timeout(&self, what: &str) -> Result<Duration> {
        let Some(deadline) = self.deadline else {
            return Ok(REQUEST_TIMEOUT);
        };
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "the time ran out while {what}");
        Ok(left.min(REQUEST_TIMEOUT))
    }

    /// The `result` of `GET <path>`.
    pub(crate) fn get(&self, path: &str, what: &str) -> Result<Value> {
        Ok(self.request(Method::Get, path, None, what)?.result)
    }

    /// The `result` of `POST <path>` with the JSON `body`.
    pub(crate) fn post(&self, path: &str, body: &Value, what: &str) -> Result<Value> {
        Ok(self.request(Method::Post, path, Some(body), what)?.result)
    }

    /// `DELETE <path>`. Holo needs nothing from the answer but its success.
    pub(crate) fn delete(&self, path: &str, what: &str) -> Result<()> {
        self.request(Method::Delete, path, None, what).map(drop)
    }

    /// Every item of the list at `path`, page by page. Fails when the pages
    /// do not show that the list is complete.
    pub(crate) fn list(&self, path: &str, what: &str) -> Result<Vec<Value>> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let incomplete = || format!("could not read every item while {what}");
        let mut items = Vec::new();
        let (mut total, mut count) = (None, None);
        for page in 1..=PAGE_LIMIT {
            let page_path = format!("{path}{separator}page={page}&per_page={PER_PAGE}");
            let envelope = self.request(Method::Get, &page_path, None, what)?;
            let info = envelope.info.as_ref();
            let Value::Array(batch) = envelope.result else {
                return Err(anyhow!("a page is not a list")).with_context(incomplete);
            };
            let pages = page_count(info, page, batch.len(), total).with_context(incomplete)?;
            ensure!(
                pages <= PAGE_LIMIT,
                "could not read every item while {what}: it has more than {PAGE_LIMIT} pages"
            );
            count = item_count(info, batch.len(), page, count).with_context(incomplete)?;
            total = Some(pages);
            items.extend(batch);
            if page >= pages {
                all_items(items.len(), count).with_context(incomplete)?;
                return Ok(items);
            }
        }
        bail!("could not read every item while {what}: it has more than {PAGE_LIMIT} pages")
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        what: &str,
    ) -> Result<Envelope> {
        let uri: Uri = format!("{}{path}", self.base)
            .parse()
            .map_err(|_| anyhow!("invalid request while {what}"))?;
        check_transport(&uri, LOOPBACK_HTTP, "Cloudflare API")?;
        ensure!(
            Origin::of(&uri).as_ref() == Some(&self.api),
            "refusing to send the token outside the Cloudflare API while {what}"
        );
        debug!("Cloudflare: {what}");
        let timeout = self.timeout(what)?;
        let response = self
            .send(method, uri, body, timeout)
            .map_err(|err| anyhow!("failed while {what}: {}", describe(&err)))?;
        answer(response, what)
    }

    fn send(
        &self,
        method: Method,
        uri: Uri,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Response<ureq::Body>, ureq::Error> {
        let auth = format!("Bearer {}", self.token.expose());
        match method {
            Method::Post => {
                let text = body.map_or_else(String::new, Value::to_string);
                self.agent
                    .post(uri)
                    .header("Authorization", &auth)
                    .header("User-Agent", &self.user_agent)
                    .header("Content-Type", "application/json")
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .send(text)
            }
            Method::Get => self
                .agent
                .get(uri)
                .header("Authorization", &auth)
                .header("User-Agent", &self.user_agent)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .call(),
            Method::Delete => self
                .agent
                .delete(uri)
                .header("Authorization", &auth)
                .header("User-Agent", &self.user_agent)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .call(),
        }
    }
}

/// One answer of the API.
struct Envelope {
    result: Value,
    info: Option<Value>,
}

/// Turns a response into its envelope, or an error by status and codes.
fn answer(mut response: Response<ureq::Body>, what: &str) -> Result<Envelope> {
    let status = response.status().as_u16();
    debug!("Cloudflare answered {status}");
    ensure!(
        !(300..400).contains(&status),
        "Cloudflare redirected the request while {what}; holo follows no redirect from the API"
    );
    let bytes = response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_to_vec()
        .map_err(|err| anyhow!("failed to read the answer while {what}: {}", describe(&err)))?;
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let success = json.get("success").and_then(Value::as_bool) == Some(true);
    if !(200..300).contains(&status) || !success {
        return Err(ApiError {
            what: what.to_owned(),
            status,
            codes: codes(&json),
        }
        .into());
    }
    Ok(Envelope {
        result: json.get("result").cloned().unwrap_or(Value::Null),
        info: json.get("result_info").cloned(),
    })
}

fn codes(json: &Value) -> Vec<i64> {
    json.get("errors")
        .and_then(Value::as_array)
        .map_or_default(|errors| {
            errors
                .iter()
                .filter_map(|error| error.get("code").and_then(Value::as_i64))
                .take(MAX_CODES)
                .collect()
        })
}

/// The number of pages that page `page` reports. A page without
/// `result_info` must be the only one, and hold fewer than a full page.
fn page_count(info: Option<&Value>, page: u64, items: usize, seen: Option<u64>) -> Result<u64> {
    let Some(info) = info else {
        ensure!(
            page == 1 && items < PER_PAGE,
            "a page has no paging information"
        );
        return Ok(1);
    };
    let number = |key: &str| info.get(key).and_then(Value::as_u64);
    let pages = number("total_pages").context("a page has no page count")?;
    ensure!(
        number("page").is_none_or(|got| got == page),
        "a page has the wrong number"
    );
    ensure!(
        seen.is_none_or(|first| first == pages),
        "the page count changed"
    );
    // A list with no items may report no pages.
    Ok(pages.max(1))
}

/// The `total_count` that page `page` reports, which must not change. Its
/// `count` must be the number of items it holds.
fn item_count(
    info: Option<&Value>,
    items: usize,
    page: u64,
    first: Option<u64>,
) -> Result<Option<u64>> {
    let number = |key: &str| info.and_then(|info| info.get(key)).and_then(Value::as_u64);
    ensure!(
        number("count").is_none_or(|count| u64::try_from(items).is_ok_and(|n| n == count)),
        "a page holds another number of items than it reports"
    );
    let total = number("total_count");
    ensure!(page == 1 || total == first, "the item count changed");
    Ok(total)
}

/// The list holds as many items as its `total_count` says, when it says.
fn all_items(items: usize, total: Option<u64>) -> Result<()> {
    ensure!(
        total.is_none_or(|total| u64::try_from(items).is_ok_and(|n| n == total)),
        "the list holds another number of items than it reports"
    );
    Ok(())
}

/// The API origin: always Cloudflare's in a release build.
#[cfg(test)]
fn api_origin(env: impl Fn(&str) -> Option<String>) -> Result<String> {
    Ok(holo_http::api_origin(API, API_VAR, env)?.0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fake::{Fake, Reply};

    #[test]
    fn sends_the_token_to_the_api_only() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/user/tokens/verify",
            Reply::ok(json!({"status": "active"})),
        );
        let client = fake.client();
        client
            .get("/user/tokens/verify", "verifying the token")
            .unwrap();
        let seen = fake.seen();
        assert_eq!(
            seen[0].authorization.as_deref(),
            Some("Bearer cf-test-token")
        );
        let debug = format!("{client:?}");
        assert!(debug.contains("Client"), "{debug}");
        assert!(debug.contains("/client/v4"), "{debug}");
        assert!(!debug.contains("cf-test-token"), "{debug}");
    }

    #[test]
    fn refuses_another_origin() {
        let mut client = Client::build("http://127.0.0.1:9", Secret::new("t".to_owned())).unwrap();
        client.base = "http://localhost:9/client/v4".to_owned();
        let err = client.get("/zones", "listing zones").unwrap_err();
        assert!(
            err.to_string().contains("outside the Cloudflare API"),
            "{err}"
        );
    }

    #[test]
    fn treats_a_redirect_as_an_error() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones",
            Reply::status(302).header("location", "https://example.com/steal"),
        );
        let err = fake.client().get("/zones", "listing zones").unwrap_err();
        assert!(err.to_string().contains("follows no redirect"), "{err}");
        assert_eq!(fake.seen().len(), 1);
    }

    #[test]
    fn names_the_status_and_codes_only() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones",
            Reply::json(
                403,
                json!({"success": false, "errors": [{"code": 10000, "message": "Authentication error for me@example.com"}]}),
            ),
        );
        let err = fake.client().get("/zones", "listing zones").unwrap_err();
        let text = err.to_string();
        assert!(
            text.starts_with("Cloudflare answered 403 to listing zones (error codes 10000)"),
            "{text}"
        );
        assert!(text.contains("Zone: Zone: Read"), "{text}");
        assert!(
            !text.contains("me@example.com") && !text.contains("cf-test-token"),
            "{text}"
        );
        assert_eq!(err.downcast_ref::<ApiError>().map(|e| e.status), Some(403));
    }

    #[test]
    fn ends_requests_by_the_deadline() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones",
            Reply::ok(json!([])).delay(Duration::from_secs(5)),
        );
        let mut client = fake.client();
        client.set_deadline(Some(Instant::now() + Duration::from_millis(200)));
        let started = Instant::now();
        let err = client.get("/zones", "listing zones").unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3), "{err}");
        assert!(err.to_string().contains("timed out"), "{err}");
    }

    #[test]
    fn checks_the_deadline_before_each_page() {
        let fake = Fake::start();
        let page = |n: u64| {
            Reply::ok(json!([n]))
                .info(json!({"page": n, "total_pages": 2}))
                .delay(Duration::from_millis(300))
        };
        fake.route("GET", "/client/v4/things?page=1&per_page=100", page(1));
        fake.route("GET", "/client/v4/things?page=2&per_page=100", page(2));
        let mut client = fake.client();
        client.set_deadline(Some(Instant::now() + Duration::from_millis(450)));
        let started = Instant::now();
        let err = client.list("/things", "listing things").unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(1500), "{err}");

        client.set_deadline(Some(Instant::now()));
        let err = client.get("/zones", "listing zones").unwrap_err();
        assert_eq!(err.to_string(), "the time ran out while listing zones");
        assert_eq!(fake.seen().len(), 2);
    }

    #[test]
    fn names_the_rate_limit() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones",
            Reply::json(429, json!({"success": false})),
        );
        let err = fake.client().get("/zones", "listing zones").unwrap_err();
        assert!(err.to_string().contains("rate limit"), "{err}");
    }

    #[test]
    fn reads_every_page() {
        let fake = Fake::start();
        let page = |n: u64, items: Value| {
            Reply::ok(items).info(json!({"page": n, "per_page": 100, "total_pages": 2}))
        };
        fake.route(
            "GET",
            "/client/v4/things?page=1&per_page=100",
            page(1, json!([1, 2])),
        );
        fake.route(
            "GET",
            "/client/v4/things?page=2&per_page=100",
            page(2, json!([3])),
        );
        let items = fake.client().list("/things", "listing things").unwrap();
        assert_eq!(items, vec![json!(1), json!(2), json!(3)]);
    }

    #[test]
    fn fails_on_incomplete_paging() {
        assert_eq!(page_count(None, 1, 3, None).unwrap(), 1);
        assert!(page_count(None, 1, PER_PAGE, None).is_err());
        assert!(page_count(None, 2, 3, Some(2)).is_err());
        let info = |page: u64, total: u64| json!({"page": page, "total_pages": total});
        assert!(page_count(Some(&info(2, 1)), 2, 3, Some(2)).is_err());
        assert!(page_count(Some(&info(1, 2)), 2, 3, Some(2)).is_err());
        assert!(page_count(Some(&json!({})), 1, 3, None).is_err());
        assert_eq!(page_count(Some(&info(1, 0)), 1, 0, None).unwrap(), 1);

        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/things?page=1&per_page=100",
            Reply::ok(json!([1])).info(json!({"page": 1, "total_pages": 2})),
        );
        fake.route(
            "GET",
            "/client/v4/things?page=2&per_page=100",
            Reply::ok(json!([2])).info(json!({"page": 2, "total_pages": 1})),
        );
        let err = fake.client().list("/things", "listing things").unwrap_err();
        assert!(
            format!("{err:#}").contains("could not read every item while listing things"),
            "{err:#}"
        );
    }

    #[test]
    fn checks_the_item_counts() {
        let info = |count: u64, total: u64| json!({"page": 1, "total_pages": 1, "count": count, "total_count": total});
        for (reply, works) in [
            (Reply::ok(json!([1, 2])).info(info(2, 2)), true),
            (Reply::ok(json!([1])).info(info(2, 2)), false),
            (Reply::ok(json!([1])).info(info(1, 2)), false),
            (Reply::ok(json!({"id": 1})).info(info(1, 1)), false),
        ] {
            let fake = Fake::start();
            fake.route("GET", "/client/v4/things?page=1&per_page=100", reply);
            let result = fake.client().list("/things", "listing things");
            assert_eq!(result.is_ok(), works, "{result:?}");
        }
        let total = |n: u64| json!({"total_count": n});
        assert_eq!(item_count(Some(&total(5)), 3, 2, Some(5)).unwrap(), Some(5));
        assert!(item_count(Some(&total(4)), 3, 2, Some(5)).is_err());
        assert!(item_count(None, 3, 2, Some(5)).is_err());
        assert_eq!(item_count(None, 3, 2, None).unwrap(), None);
    }

    #[test]
    fn stops_at_the_page_cap() {
        let fake = Fake::start();
        fake.fallback(Reply::ok(json!([1])).info(json!({"total_pages": 1000})));
        let err = fake.client().list("/things", "listing things").unwrap_err();
        assert!(err.to_string().contains("more than 100 pages"), "{err}");
        assert_eq!(fake.seen().len(), 1);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn accepts_only_loopback_test_addresses() {
        assert_eq!(api_origin(|_| None).unwrap(), API);
        assert_eq!(
            api_origin(|_| Some("http://127.0.0.1:9".to_owned())).unwrap(),
            "http://127.0.0.1:9"
        );
        assert!(api_origin(|_| Some("https://example.com".to_owned())).is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn rejects_non_2xx_or_unsuccessful_envelopes() {
        for (status, body) in [
            (
                200,
                json!({"success": false, "errors": [{"code": 1001}], "result": {}}),
            ),
            (500, json!({"success": true, "result": {}})),
        ] {
            let fake = Fake::start();
            fake.route("GET", "/client/v4/zones", Reply::json(status, body));
            let err = fake.client().get("/zones", "listing zones").unwrap_err();
            assert_eq!(
                err.downcast_ref::<ApiError>().map(|e| e.status),
                Some(status),
                "{err:#}"
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn accepts_responses_above_two_kib_and_rejects_above_body_limit() {
        let fake = Fake::start();
        let medium = "x".repeat(4096);
        fake.route("GET", "/client/v4/medium", Reply::ok(json!(medium)));
        let got = fake.client().get("/medium", "reading medium").unwrap();
        assert_eq!(got.as_str().map(str::len), Some(4096));

        let oversized = "x".repeat(1_048_577);
        fake.route("GET", "/client/v4/huge", Reply::ok(json!(oversized)));
        let err = fake.client().get("/huge", "reading huge").unwrap_err();
        assert!(
            err.to_string().contains("larger than 1048576 bytes"),
            "{err:#}"
        );
    }
}
