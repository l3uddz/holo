//! DNS records of a zone: list by name or by comment, read, create and
//! delete.

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

use crate::client::{ApiError, Client};

/// A DNS record, with the fields holo looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Its ID.
    pub id: String,
    /// Its type, such as `A` or `CNAME`.
    pub kind: String,
    /// Its full name.
    pub name: String,
    /// Its content, such as an address or a target name.
    pub content: String,
    /// Whether Cloudflare proxies it, when the answer says so.
    pub proxied: Option<bool>,
    /// Its comment, if any.
    pub comment: Option<String>,
}

/// A DNS-only record that holo creates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRecord<'a> {
    /// `A` or `AAAA`.
    pub kind: &'a str,
    /// Its full name.
    pub name: &'a str,
    /// The address it points at.
    pub content: &'a str,
    /// Holo's marker.
    pub comment: &'a str,
}

impl Client {
    /// Every record named `name` in the zone `zone_id`, of any type.
    /// Cloudflare ignores case in this filter, so callers check the names.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails, or a list that is not complete.
    pub fn records_named(&self, zone_id: &str, name: &str) -> Result<Vec<Record>> {
        let path = format!(
            "/zones/{}/dns_records?name.exact={}",
            segment(zone_id)?,
            encode(name)
        );
        self.records(&path, &format!("listing the DNS records named {name}"))
    }

    /// Every record in the zone `zone_id` whose comment starts with
    /// `prefix`. Cloudflare ignores case in this filter, so callers check
    /// the comments.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails, or a list that is not complete.
    pub fn records_commented(&self, zone_id: &str, prefix: &str) -> Result<Vec<Record>> {
        let path = format!(
            "/zones/{}/dns_records?comment.startswith={}",
            segment(zone_id)?,
            encode(prefix)
        );
        self.records(&path, "listing holo's DNS records")
    }

    /// The record `id` in the zone `zone_id`, or `None` once it is gone.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails other than with a 404, or an answer
    /// that is not a record.
    pub fn record(&self, zone_id: &str, id: &str) -> Result<Option<Record>> {
        let path = format!("/zones/{}/dns_records/{}", segment(zone_id)?, segment(id)?);
        match self.get(&path, "reading a DNS record again") {
            Ok(value) => parse(&value).map(Some),
            Err(err) if is_gone(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Creates a DNS-only record with an automatic TTL.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails, or an answer that is not a record.
    pub fn create_record(&self, zone_id: &str, record: &NewRecord<'_>) -> Result<Record> {
        let body = json!({
            "type": record.kind,
            "name": record.name,
            "content": record.content,
            "ttl": 1,
            "proxied": false,
            "comment": record.comment,
        });
        let path = format!("/zones/{}/dns_records", segment(zone_id)?);
        let what = format!("creating the DNS record {}", record.name);
        let created = self.post(&path, &body, &what)?;
        parse(&created).with_context(|| format!("Cloudflare's answer while {what}"))
    }

    /// Deletes the record `id`.
    ///
    /// # Errors
    ///
    /// Fails for a request that fails.
    pub fn delete_record(&self, zone_id: &str, id: &str, name: &str) -> Result<()> {
        let path = format!("/zones/{}/dns_records/{}", segment(zone_id)?, segment(id)?);
        self.delete(&path, &format!("deleting the DNS record {name}"))
    }

    fn records(&self, path: &str, what: &str) -> Result<Vec<Record>> {
        self.list(path, what)?
            .iter()
            .map(parse)
            .collect::<Result<_>>()
            .with_context(|| format!("Cloudflare's answer while {what}"))
    }
}

/// Whether `err` is a 404 from the API.
fn is_gone(err: &anyhow::Error) -> bool {
    err.downcast_ref::<ApiError>()
        .is_some_and(|err| err.status == 404)
}

/// A record from the API's JSON.
fn parse(value: &Value) -> Result<Record> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .with_context(|| format!("a DNS record has no {key}"))
    };
    let id = text("id")?;
    segment(&id).context("a DNS record has an invalid ID")?;
    Ok(Record {
        id,
        kind: text("type")?,
        name: text("name")?,
        content: text("content")?,
        proxied: value.get("proxied").and_then(Value::as_bool),
        comment: value
            .get("comment")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// `value` as one path segment: an ID of letters and digits only.
pub(crate) fn segment(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric()),
        "an ID holds characters other than letters and digits"
    );
    Ok(value)
}

/// `value` percent-encoded for a query, keeping only unreserved
/// characters.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xF)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};

    const ZONE: &str = "z1";

    fn record(id: &str, name: &str) -> Value {
        json!({
            "id": id, "type": "A", "name": name, "content": "203.0.113.7",
            "proxied": false, "comment": "holo: stack=media service=plex"
        })
    }

    fn one_page(items: Value) -> Reply {
        let count = items.as_array().map_or(0, Vec::len);
        Reply::ok(items)
            .info(json!({"page": 1, "total_pages": 1, "count": count, "total_count": count}))
    }

    proptest::proptest! {
        #[test]
        fn proptest_query_values_round_trip_without_introducing_delimiters(
            suffix in "(?s).{0,64}",
        ) {
            let value = format!("app&name=+%2F#? {suffix}");
            let encoded = encode(&value);
            assert!(encoded.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)));
            let decoded = percent_encoding::percent_decode_str(&encoded).decode_utf8().unwrap();
            assert_eq!(decoded, value);
        }
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(
            encode("holo: stack=media service="),
            "holo%3A%20stack%3Dmedia%20service%3D"
        );
        assert_eq!(encode("plex.example.com"), "plex.example.com");
    }

    #[test]
    fn lists_records_by_name_and_by_comment() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones/z1/dns_records?name.exact=plex.example.com&page=1&per_page=100",
            one_page(json!([record("r1", "plex.example.com")])),
        );
        fake.route(
            "GET",
            "/client/v4/zones/z1/dns_records?comment.startswith=holo%3A%20stack%3Dmedia%20service%3D&page=1&per_page=100",
            one_page(json!([])),
        );
        let client = fake.client();
        let named = client.records_named(ZONE, "plex.example.com").unwrap();
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].kind, "A");
        assert_eq!(named[0].proxied, Some(false));
        assert_eq!(
            named[0].comment.as_deref(),
            Some("holo: stack=media service=plex")
        );
        let marked = client
            .records_commented(ZONE, "holo: stack=media service=")
            .unwrap();
        assert_eq!(marked, Vec::<Record>::new());
    }

    #[test]
    fn reads_every_page_of_records() {
        let fake = Fake::start();
        let base = "/client/v4/zones/z1/dns_records?name.exact=a.example.com";
        let info = |page| json!({"page": page, "total_pages": 2, "count": 1, "total_count": 2});
        fake.route(
            "GET",
            &format!("{base}&page=1&per_page=100"),
            Reply::ok(json!([record("r1", "a.example.com")])).info(info(1)),
        );
        fake.route(
            "GET",
            &format!("{base}&page=2&per_page=100"),
            Reply::ok(json!([record("r2", "a.example.com")])).info(info(2)),
        );
        let records = fake.client().records_named(ZONE, "a.example.com").unwrap();
        assert_eq!(records.len(), 2);
    }

    #[test]
    fn fails_when_a_later_page_fails() {
        let fake = Fake::start();
        let base = "/client/v4/zones/z1/dns_records?name.exact=a.example.com";
        fake.route(
            "GET",
            &format!("{base}&page=1&per_page=100"),
            Reply::ok(json!([record("r1", "a.example.com")]))
                .info(json!({"page": 1, "total_pages": 2, "count": 1, "total_count": 2})),
        );
        assert!(fake.client().records_named(ZONE, "a.example.com").is_err());
    }

    #[test]
    fn reads_a_record_again_or_finds_it_gone() {
        let fake = Fake::start();
        fake.route(
            "GET",
            "/client/v4/zones/z1/dns_records/r1",
            Reply::ok(record("r1", "plex.example.com")),
        );
        fake.route(
            "GET",
            "/client/v4/zones/z1/dns_records/r3",
            Reply::json(500, json!({"success": false})),
        );
        let client = fake.client();
        assert_eq!(
            client.record(ZONE, "r1").unwrap().map(|r| r.name),
            Some("plex.example.com".to_owned())
        );
        assert_eq!(client.record(ZONE, "r2").unwrap(), None);
        let err = client.record(ZONE, "r3").unwrap_err();
        assert_eq!(
            err.downcast_ref::<ApiError>().map(|e| e.status),
            Some(500),
            "{err:#}"
        );
    }

    #[test]
    fn creates_a_dns_only_record() {
        let fake = Fake::start();
        fake.route(
            "POST",
            "/client/v4/zones/z1/dns_records",
            Reply::ok(record("r9", "plex.example.com")),
        );
        let new = NewRecord {
            kind: "A",
            name: "plex.example.com",
            content: "203.0.113.7",
            comment: "holo: stack=media service=plex",
        };
        let created = fake.client().create_record(ZONE, &new).unwrap();
        assert_eq!(created.id, "r9");
        let body: Value = serde_json::from_str(&fake.seen()[0].body).unwrap();
        assert_eq!(
            body,
            json!({"type": "A", "name": "plex.example.com", "content": "203.0.113.7",
                   "ttl": 1, "proxied": false, "comment": "holo: stack=media service=plex"})
        );
    }

    #[test]
    fn deletes_with_the_documented_answer() {
        let fake = Fake::start();
        fake.route(
            "DELETE",
            "/client/v4/zones/z1/dns_records/r1",
            Reply::ok(json!({"id": "r1"})),
        );
        fake.client()
            .delete_record(ZONE, "r1", "plex.example.com")
            .unwrap();
        assert_eq!(fake.seen()[0].method, "DELETE");
    }

    #[test]
    fn refuses_ids_that_would_change_the_path() {
        let fake = Fake::start();
        let err = fake.client().record(ZONE, "../zones").unwrap_err();
        assert!(err.to_string().contains("letters and digits"), "{err}");
        assert!(fake.seen().is_empty());
    }

    #[test]
    fn fails_on_a_record_without_its_fields() {
        let err = parse(&json!({"id": "r1", "type": "A"})).unwrap_err();
        assert!(err.to_string().contains("no name"), "{err}");
        assert!(parse(&json!({"id": "r/1", "type": "A", "name": "a", "content": "b"})).is_err());
    }
}
