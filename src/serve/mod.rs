//! Serving the built site and everything around it.
//!
//! The module owns the parts of `--serve` that do not rebuild the site: the
//! address grammar the flag accepts, the static server over the in-memory
//! artifact store, and the live-reload channel (`/__wikicc/sse`) that pages
//! subscribe to. The rebuild loop itself lives in [`crate::watch`].
//!
//! `--serve` never touches the disk: the writers produce the artifact in
//! memory ([`crate::writers::Artifact`]) and [`MemoryStore`] holds it, so the
//! server answers from the same bytes a static host would have carried —
//! the pages layout, addressed relative to `index.html`.
//!
//! The server is deliberately thin: one thread accepts connections and one
//! thread answers each request, because a local preview never needs a
//! scheduler. Everything testable without a socket — the routing decision and
//! the range grammar — lives in pure functions next to the logic that uses
//! them.

pub mod addr;
mod range;
pub mod reload;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use tiny_http::{Header, Method, Response};

pub use range::{RangeKind, parse_range};
use reload::{RELOAD_PATH, inject_reload, sse_body};

use crate::assets::mime_for;
use crate::markdown::links::percent_decode;
use crate::render::encode_chunk_id;
use crate::writers::Artifact;

/// The in-memory artifact store the server answers from.
///
/// One build replaces the whole table at once ([`MemoryStore::replace`]), so
/// a request either sees the complete previous artifact or the complete new
/// one — never a mixture. A failing rebuild simply never replaces, which is
/// what keeps the previous site serving through the failure.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore(Arc<RwLock<BTreeMap<String, Vec<u8>>>>);

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically swap in the complete artifact of a successful build.
    pub fn replace(&self, artifact: Artifact) {
        *self.0.write().expect("the store lock is not poisoned") = artifact.into_map();
    }

    /// The bytes at `key`, or `None` when the current artifact does not
    /// carry that path. The bytes are cloned so the read lock is released
    /// before the response is built.
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.0
            .read()
            .expect("the store lock is not poisoned")
            .get(key)
            .cloned()
    }
}

/// The routing decision for one request path, computed without touching any
/// store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Routed {
    /// A path that stays inside the artifact; the key it names is looked up.
    ///
    /// The key is a forward-slash URL path relative to the artifact root —
    /// exactly the shape the writers' [`Artifact`] keys use.
    File(String),
    /// A path that escapes the artifact (`..`, encoded or not) or carries
    /// Windows special syntax (`:`) and is refused without a lookup.
    Traverse,
}

/// Map a raw request URL to an artifact key.
///
/// The URL is percent-decoded, backslashes are folded to slashes, and the
/// components are folded lexically: `.` disappears, `..` pops. A `..` that
/// pops past the root, or a component that carries Windows special syntax
/// (`:`), is a traversal. `/` names `index.html`. Because the fold is lexical
/// and the result is a relative key, nothing can name a path outside the
/// artifact — there is no root to escape.
fn route(raw: &str) -> Routed {
    // Drop the query string; the reader's URLs carry none, but a bookmark may.
    let path = raw.split('?').next().unwrap_or(raw);
    let decoded = percent_decode(path).replace('\\', "/");

    let mut parts: Vec<&str> = Vec::new();
    for component in decoded.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Routed::Traverse;
                }
            }
            other => {
                if other.contains(':') {
                    return Routed::Traverse;
                }
                parts.push(other);
            }
        }
    }

    if parts.is_empty() {
        parts.push("index.html");
    }

    Routed::File(parts.join("/"))
}

/// The live-reload hub: every connected SSE client and the counter the
/// events name.
struct ReloadHub {
    /// `(id, sender)` pairs; the id lets a finished SSE thread deregister
    /// itself. A sender whose receiver is gone is dropped on the next
    /// broadcast, which is the only moment it can fail.
    clients: Mutex<Vec<(u64, mpsc::Sender<String>)>>,
    /// Monotonically increasing counter carried as the event data.
    counter: AtomicU64,
    /// Monotonically increasing client ids.
    next_id: AtomicU64,
}

impl ReloadHub {
    fn new() -> Self {
        Self {
            clients: Mutex::new(Vec::new()),
            counter: AtomicU64::new(0),
            next_id: AtomicU64::new(0),
        }
    }

    /// Push one `event: reload` to every connected client; a client whose
    /// connection is gone is dropped here. A failed rebuild never calls
    /// this, so a stale page stays on screen.
    fn notify(&self) {
        let count = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        let body = sse_body(count);
        self.clients
            .lock()
            .expect("the reload hub lock is not poisoned")
            .retain(|(_, sender)| sender.send(body.clone()).is_ok());
    }
}

/// The static server over one in-memory artifact store.
pub struct Server {
    inner: Arc<tiny_http::Server>,
    hub: Arc<ReloadHub>,
}

impl Server {
    /// Bind `addr` and start answering requests from `store`.
    ///
    /// A bind failure — an address already in use, no permission — is a hard
    /// [`Error::InvalidInput`](crate::Error) naming the address, so the user
    /// can pick another port.
    pub fn start(store: MemoryStore, addr: SocketAddr) -> crate::Result<Server> {
        let hub = Arc::new(ReloadHub::new());
        let inner = tiny_http::Server::http(addr).map_err(|error| {
            crate::Error::InvalidInput(format!(
                "cannot serve on {addr}: {error}; try another --serve address"
            ))
        })?;

        let inner = Arc::new(inner);
        let acceptor = Arc::clone(&inner);
        let request_hub = Arc::clone(&hub);
        thread::Builder::new()
            .name("wikicc-serve".to_string())
            .spawn(move || {
                for request in acceptor.incoming_requests() {
                    handle_request(request, &store, &request_hub);
                }
            })
            .map_err(|error| {
                crate::Error::InvalidInput(format!("cannot start the server thread: {error}"))
            })?;

        Ok(Server { inner, hub })
    }

    /// The URL the server answers on, with the port the operating system
    /// picked when the requested port was `0`.
    pub fn local_url(&self) -> String {
        format!("http://{}/", self.inner.server_addr())
    }

    /// Push the reload event to every connected page.
    ///
    /// Called after a rebuild *succeeded*; a failed rebuild keeps the page on
    /// the last good artifact and stays silent.
    pub fn notify_reload(&self) {
        self.hub.notify();
    }
}

/// Answer one request: GET/HEAD over the routed artifact entry, the SSE
/// reload channel on its dedicated path, everything else a refusal. Every
/// answer carries `Cache-Control: no-store` so a reload after a rebuild is
/// never served from the browser cache.
fn handle_request(request: tiny_http::Request, store: &MemoryStore, hub: &Arc<ReloadHub>) {
    let cache_control =
        Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).expect("static header");
    let head_only = request.method() == &Method::Head;

    if request.method() != &Method::Get && request.method() != &Method::Head {
        let response = Response::from_string("method not allowed")
            .with_status_code(405)
            .with_header(cache_control);
        let _ = request.respond(response);
        return;
    }

    let path = request.url().split('?').next().unwrap_or(request.url());
    if request.method() == &Method::Get && path == RELOAD_PATH {
        serve_reload_channel(request, hub);
        return;
    }

    match route(request.url()) {
        Routed::Traverse => {
            let response = Response::from_string("not found")
                .with_status_code(404)
                .with_header(cache_control);
            let _ = request.respond(response);
        }
        Routed::File(key) => {
            let response = match store_response(store, &key, &request, head_only) {
                Some(response) => response.with_header(cache_control),
                None => Response::from_string("not found")
                    .with_status_code(404)
                    .with_header(cache_control),
            };
            let _ = request.respond(response);
        }
    }
}

/// Serve the SSE reload channel for one client, on its own thread.
///
/// The connection stays open until the client goes away or the process ends;
/// every successful rebuild arrives as one `event: reload`, written straight
/// to the socket and flushed at once. The ordinary `respond` path cannot do
/// this — tiny_http buffers its output in a 1 KiB writer and only flushes
/// when the response ends — so the channel takes the socket over with
/// [`tiny_http::Request::upgrade`], the same escape hatch websockets use.
/// The registration happens before the socket is taken over, so an event
/// fired while the connection is being established cannot be missed.
fn serve_reload_channel(request: tiny_http::Request, hub: &Arc<ReloadHub>) {
    let id = hub.next_id.fetch_add(1, Ordering::SeqCst);
    let (sender, receiver) = mpsc::channel::<String>();
    hub.clients
        .lock()
        .expect("the reload hub lock is not poisoned")
        .push((id, sender));

    let hub = Arc::clone(hub);
    thread::Builder::new()
        .name("wikicc-sse".to_string())
        .spawn(move || {
            let content_type = Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                .expect("static content type");
            let cache_control =
                Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).expect("static header");
            let keep_alive =
                Header::from_bytes(&b"Connection"[..], &b"keep-alive"[..]).expect("static header");
            let response = Response::new(
                tiny_http::StatusCode(200),
                Vec::new(),
                std::io::empty(),
                Some(0),
                None,
            )
            .with_header(content_type)
            .with_header(cache_control)
            .with_header(keep_alive);

            let mut stream = request.upgrade("sse", response);
            // An opening comment so the browser (and any test) sees the
            // connection is live before the first rebuild fires.
            let _ = stream.write_all(b": connected\nretry: 2000\n\n");
            let _ = stream.flush();
            // Blocks for the connection's whole life; a write failure (the
            // client went away) or the hub dropping the sender (shutdown)
            // ends the loop.
            while let Ok(message) = receiver.recv() {
                if stream.write_all(message.as_bytes()).is_err() {
                    break;
                }
                if stream.flush().is_err() {
                    break;
                }
            }
            // Deregister: the hub itself drops dead senders on broadcast,
            // but an idle client that disconnected must not linger.
            hub.clients
                .lock()
                .expect("the reload hub lock is not poisoned")
                .retain(|(client_id, _)| client_id != &id);
        })
        .expect("the SSE thread should spawn");
}

/// The bytes for one routed key, tolerating the two key shapes an artifact
/// can carry.
///
/// The writers name pages chunks with `encode_chunk_id` — the percent-encoded
/// form the browser fetches — while the routed key is percent-decoded (the
/// form assets are stored under). A chunk lookup therefore tries the decoded
/// key first and, when that misses and re-encoding changes the key, the
/// encoded form the chunk was stored under.
fn store_bytes(store: &MemoryStore, key: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = store.get(key) {
        return Some(bytes);
    }
    let encoded = encode_chunk_id(key);
    if encoded == key {
        return None;
    }
    store.get(&encoded)
}

/// Build the response for an artifact entry, honouring one `Range` header.
///
/// Returns `None` when the current artifact does not carry `key` — answered
/// as a 404 by the caller. The shell page carries the live-reload script in
/// the served bytes only: the artifact itself never does (R9), and a ranged
/// request serves the artifact bytes as they are.
fn store_response(
    store: &MemoryStore,
    key: &str,
    request: &tiny_http::Request,
    head_only: bool,
) -> Option<Response<std::io::Cursor<Vec<u8>>>> {
    let bytes = store_bytes(store, key)?;
    let ranged = request
        .headers()
        .iter()
        .any(|header| header.field.equiv("Range"));
    let bytes = if key == "index.html" && !ranged {
        // The shell alone is served with the live-reload script injected; the
        // artifact bytes themselves never carry it (R9).
        match String::from_utf8(bytes) {
            Ok(text) => inject_reload(&text).into_bytes(),
            Err(error) => error.into_bytes(),
        }
    } else {
        bytes
    };
    let len = bytes.len() as u64;

    // The key is a URL path whose extension the writers chose; `mime_for`
    // reads the name only, which is exactly the disk sink's behaviour for the
    // same bytes.
    let content_type =
        Header::from_bytes(&b"Content-Type"[..], mime_for(Path::new(key)).as_bytes())
            .expect("valid content type");
    let range_header = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Range"))
        .map(|header| header.value.as_str());

    let (status, mut body, extra_headers) = match parse_range(range_header, len) {
        RangeKind::Full => (200, bytes, vec![content_type]),
        RangeKind::Partial { start, end } => {
            let content_range = Header::from_bytes(
                &b"Content-Range"[..],
                format!("bytes {start}-{end}/{len}").as_bytes(),
            )
            .expect("valid content range");
            let start = start as usize;
            let end = end as usize;
            let body = bytes[start..=end].to_vec();
            (206, body, vec![content_type, content_range])
        }
        RangeKind::Unsatisfiable => {
            let content_range =
                Header::from_bytes(&b"Content-Range"[..], format!("bytes */{len}").as_bytes())
                    .expect("valid content range");
            (416, Vec::new(), vec![content_type, content_range])
        }
    };

    if head_only {
        body.clear();
    }
    // A local preview serves whole known-length buffers: identity with an
    // explicit Content-Length, never chunked, whatever the size.
    let mut response = Response::from_data(body)
        .with_status_code(status)
        .with_chunked_threshold(usize::MAX);
    for header in extra_headers {
        response = response.with_header(header);
    }
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route_key(raw: &str) -> String {
        match route(raw) {
            Routed::File(key) => key,
            Routed::Traverse => panic!("expected a file route: {raw}"),
        }
    }

    fn route_traverse(raw: &str) {
        assert_eq!(route(raw), Routed::Traverse);
    }

    #[test]
    fn the_root_names_index_html() {
        assert_eq!(route_key("/"), "index.html");
    }

    #[test]
    fn a_normal_path_lands_under_the_root() {
        assert_eq!(route_key("/pages/a.md.json"), "pages/a.md.json");
        assert_eq!(route_key("/assets/logo.svg"), "assets/logo.svg");
    }

    #[test]
    fn a_query_string_is_dropped() {
        assert_eq!(route_key("/index.html?v=2"), "index.html");
    }

    #[test]
    fn percent_escapes_are_decoded() {
        assert_eq!(route_key("/assets/my%20logo.svg"), "assets/my logo.svg");
    }

    #[test]
    fn encoded_dotdot_is_a_traversal() {
        route_traverse("/%2e%2e/x");
    }

    #[test]
    fn plain_and_nested_dotdot_are_traversals() {
        route_traverse("/../x");
        route_traverse("/a/../../x");
    }

    #[test]
    fn backslash_dotdot_is_a_traversal() {
        route_traverse(r"/..\..\x");
    }

    #[test]
    fn windows_drive_syntax_is_a_traversal() {
        route_traverse("/c:/Windows/win.ini");
    }

    #[test]
    fn dot_and_empty_segments_collapse() {
        assert_eq!(route_key("/./a//b"), "a/b");
    }

    #[test]
    fn a_replace_swaps_the_whole_table() {
        let store = MemoryStore::new();
        assert_eq!(store.get("index.html"), None);

        let mut first = Artifact::new();
        first.insert("index.html", "<html>first</html>");
        store.replace(first);
        assert_eq!(
            store.get("index.html").as_deref(),
            Some("<html>first</html>".as_bytes())
        );

        let mut second = Artifact::new();
        second.insert("index.html", "<html>second</html>");
        store.replace(second);
        assert_eq!(
            store.get("index.html").as_deref(),
            Some("<html>second</html>".as_bytes())
        );
    }

    #[test]
    fn a_percent_encoded_chunk_is_found_through_its_decoded_key() {
        let store = MemoryStore::new();
        let mut artifact = Artifact::new();
        // The key the writers store: `chunk_file_name("inbox/收集箱.md")`.
        artifact.insert(
            "pages/inbox/%E6%94%B6%E9%9B%86%E7%AE%B1.md.json",
            "{\"v\":1}",
        );
        store.replace(artifact);

        // The routed (decoded) key of the same URL.
        let decoded = route_key("/pages/inbox/%E6%94%B6%E9%9B%86%E7%AE%B1.md.json");
        assert_eq!(decoded, "pages/inbox/收集箱.md.json");
        assert_eq!(store.get(&decoded), None);
        assert_eq!(
            store_bytes(&store, &decoded).as_deref(),
            Some("{\"v\":1}".as_bytes())
        );
        // The encoded key still hits directly, as the URL spelled it.
        assert_eq!(
            store_bytes(&store, "pages/inbox/%E6%94%B6%E9%9B%86%E7%AE%B1.md.json").as_deref(),
            Some("{\"v\":1}".as_bytes())
        );
    }

    #[test]
    fn a_missing_key_stays_missing_after_the_encoded_fallback() {
        let store = MemoryStore::new();
        assert_eq!(store_bytes(&store, "pages/absent.md.json"), None);
    }

    #[test]
    fn a_failed_rebuild_leaves_the_previous_table_serving() {
        let store = MemoryStore::new();
        let mut artifact = Artifact::new();
        artifact.insert("index.html", "kept");
        store.replace(artifact);

        // A failing rebuild never calls `replace`; nothing to assert but the
        // invariant the failure test relies on.
        assert_eq!(store.get("index.html").as_deref(), Some(b"kept".as_slice()));
    }
}
