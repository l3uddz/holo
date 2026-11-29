//! A local stand-in for the Cloudflare API, for unit tests.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use holo_http::Secret;
use serde_json::{Value, json};

use crate::client::Client;

/// A canned answer.
#[derive(Clone)]
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Value,
    delay: Option<Duration>,
}

impl Reply {
    /// A successful envelope around `result`.
    pub(crate) fn ok(result: Value) -> Self {
        let mut body = json!({"success": true, "errors": []});
        body["result"] = result;
        Self::json(200, body)
    }

    pub(crate) const fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
            delay: None,
        }
    }

    pub(crate) const fn status(status: u16) -> Self {
        Self::json(status, Value::Null)
    }

    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Adds `result_info` to the envelope.
    pub(crate) fn info(mut self, info: Value) -> Self {
        self.body["result_info"] = info;
        self
    }

    /// Answers only after `delay`.
    pub(crate) const fn delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

/// One request the fake received.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) authorization: Option<String>,
    pub(crate) body: String,
}

#[derive(Default)]
struct State {
    routes: HashMap<(String, String), Reply>,
    fallback: Option<Reply>,
    seen: Vec<Seen>,
}

/// A server on a loopback port that answers from its routes.
pub(crate) struct Fake {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl Fake {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&shared);
                thread::spawn(move || answer(stream, &shared));
            }
        });
        Self { port, state }
    }

    pub(crate) fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub(crate) fn client(&self) -> Client {
        Client::build(&self.origin(), Secret::new("cf-test-token".to_owned())).unwrap()
    }

    pub(crate) fn route(&self, method: &str, path: &str, reply: Reply) {
        self.state
            .lock()
            .unwrap()
            .routes
            .insert((method.to_owned(), path.to_owned()), reply);
    }

    pub(crate) fn fallback(&self, reply: Reply) {
        self.state.lock().unwrap().fallback = Some(reply);
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }
}

fn answer(stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut authorization = None;
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => authorization = Some(value.trim().to_owned()),
            "content-length" => length = value.trim().parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let reply = {
        let mut state = state.lock().unwrap();
        state.seen.push(Seen {
            method: method.clone(),
            path: path.clone(),
            authorization,
            body: String::from_utf8(body).unwrap(),
        });
        state
            .routes
            .get(&(method, path))
            .or(state.fallback.as_ref())
            .cloned()
            .unwrap_or_else(|| {
                Reply::json(404, json!({"success": false, "errors": [{"code": 7003}]}))
            })
    };
    if let Some(delay) = reply.delay {
        thread::sleep(delay);
    }
    let text = if reply.body.is_null() {
        String::new()
    } else {
        reply.body.to_string()
    };
    let mut out = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        text.len()
    );
    for (name, value) in &reply.headers {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    out.push_str("\r\n");
    out.push_str(&text);
    // The client may have given up already, after a delay.
    let _ = reader.into_inner().write_all(out.as_bytes());
}
