//! Local servers that stand in for the GitHub API and its asset storage.
//!
//! Only debug builds read `HOLO_GITHUB_API`, so a test that uses these must
//! be compiled only in debug builds.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

/// The target that names the archives of binaries.
pub(crate) const TARGET: &str = "x86_64-unknown-linux-musl";

/// Runs before a reply is sent, to change files while holo waits for it.
pub(crate) type Hook = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) hook: Option<Hook>,
}

impl Reply {
    pub(crate) fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            hook: None,
        }
    }

    pub(crate) fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            hook: None,
        }
    }

    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    pub(crate) fn before(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.hook = Some(Arc::new(hook));
        self
    }
}

/// One request a server received: its path and its headers, with lowercase
/// names.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) path: String,
    pub(crate) headers: HashMap<String, String>,
}

pub(crate) type Routes = Arc<Mutex<HashMap<String, Reply>>>;

/// A small HTTP/1.1 server that answers each route with a canned reply and
/// records every request. Unknown paths get 404.
pub(crate) struct Server {
    pub(crate) addr: SocketAddr,
    pub(crate) routes: Routes,
    pub(crate) seen: Arc<Mutex<Vec<Seen>>>,
    pub(crate) stop: Arc<AtomicBool>,
}

impl Server {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            addr: listener.local_addr().unwrap(),
            routes: Routes::default(),
            seen: Arc::default(),
            stop: Arc::default(),
        };
        let (routes, seen, stop) = (
            server.routes.clone(),
            server.seen.clone(),
            server.stop.clone(),
        );
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    answer(stream, &routes, &seen);
                }
            }
        });
        server
    }

    pub(crate) fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub(crate) fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.to_owned(), reply);
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub(crate) fn paths(&self) -> Vec<String> {
        self.seen().into_iter().map(|seen| seen.path).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

/// Reads at most 16 KiB of request head, and answers with `Connection: close`.
pub(crate) fn answer(mut stream: TcpStream, routes: &Routes, seen: &Mutex<Vec<Seen>>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut head = Vec::new();
    let mut buf = [0; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .unwrap_or_default()
        .to_owned();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let route = path.split('?').next().unwrap_or_default().to_owned();
    seen.lock().unwrap().push(Seen { path, headers });
    let reply = routes
        .lock()
        .unwrap()
        .get(&route)
        .cloned()
        .unwrap_or_else(|| Reply::status(404));
    if let Some(hook) = &reply.hook {
        hook();
    }
    let mut out = format!(
        "HTTP/1.1 {} Reply\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&reply.body);
}

/// How a release's `SHA256SUMS` looks.
#[derive(Clone, Copy)]
pub(crate) enum Sums {
    Good,
    Wrong,
    Missing,
}

/// The GitHub API and its asset storage on two local ports.
pub(crate) struct Github {
    pub(crate) api: Server,
    pub(crate) storage: Server,
}

impl Github {
    pub(crate) fn new() -> Self {
        Self {
            api: Server::start(),
            storage: Server::start(),
        }
    }

    /// Publishes release `tag` of `repo`, with an archive of `files` for
    /// `binary`. Assets redirect to the storage server unless `direct`.
    pub(crate) fn publish(
        &self,
        repo: &str,
        tag: &str,
        binary: &str,
        files: &[(&str, &[u8])],
        sums: Sums,
        direct: bool,
    ) {
        self.publish_archive(
            repo,
            tag,
            &format!("{binary}-{TARGET}.tar.gz"),
            files,
            sums,
            direct,
        );
    }

    pub(crate) fn publish_templates(
        &self,
        repo: &str,
        tag: &str,
        files: &[(&str, &[u8])],
        sums: Sums,
    ) {
        self.publish_archive(repo, tag, "holo-templates.tar.gz", files, sums, true);
    }

    pub(crate) fn publish_archive(
        &self,
        repo: &str,
        tag: &str,
        archive_name: &str,
        files: &[(&str, &[u8])],
        sums: Sums,
        direct: bool,
    ) {
        let archive = archive(files);
        let sums_text = match sums {
            Sums::Good => Some(format!("{}  {archive_name}\n", hex(&archive))),
            Sums::Wrong => Some(format!("{}  {archive_name}\n", hex(b"other"))),
            Sums::Missing => None,
        };
        let mut assets = vec![(archive_name.to_owned(), archive)];
        if let Some(text) = sums_text {
            assets.push(("SHA256SUMS".to_owned(), text.into_bytes()));
        }
        let json: Vec<String> = assets
            .iter()
            .map(|(name, _)| {
                format!(
                    r#"{{"name":"{name}","url":"{}/assets/{repo}/{name}"}}"#,
                    self.api.base()
                )
            })
            .collect();
        let latest = format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, json.join(","));
        self.api
            .route(&format!("/repos/{repo}/releases/latest"), Reply::ok(latest));
        for (name, body) in assets {
            let path = format!("/assets/{repo}/{name}");
            if direct {
                self.api.route(&path, Reply::ok(body));
            } else {
                let location = format!("{}/{repo}/{name}?sig=secret456", self.storage.base());
                self.api
                    .route(&path, Reply::status(302).header("Location", &location));
                self.storage
                    .route(&format!("/{repo}/{name}"), Reply::ok(body));
            }
        }
    }

    /// Publishes a working release of holo at `tag`, whose binary prints
    /// `new holo`.
    pub(crate) fn publish_holo(&self, tag: &str) {
        self.publish(
            "l3uddz/holo",
            tag,
            "holo",
            &[("holo", b"#!/bin/sh\necho new holo\n")],
            Sums::Good,
            false,
        );
    }

    pub(crate) fn latest(&self, repo: &str, reply: Reply) {
        self.api
            .route(&format!("/repos/{repo}/releases/latest"), reply);
    }

    /// Runs `hook` when holo downloads the archive of `binary` from `repo`,
    /// published with [`Github::publish`] as `body`.
    pub(crate) fn on_download(
        &self,
        repo: &str,
        binary: &str,
        body: &[u8],
        hook: impl Fn() + Send + Sync + 'static,
    ) {
        let archive = format!("/{repo}/{binary}-{TARGET}.tar.gz");
        self.storage.route(&archive, Reply::ok(body).before(hook));
    }
}

pub(crate) fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    encoder.finish().unwrap()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}
