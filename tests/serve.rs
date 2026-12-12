//! Integration tests for the `--serve` static server.
//!
//! Every wait in this file is bounded: the URL line is read from the child's
//! stdout with a deadline, every HTTP read carries a socket read timeout, and
//! every child is killed when its guard drops — a hung test is a failed test,
//! never a hung `cargo test`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin;
use tempfile::TempDir;
use wikicc::serve::reload::{RELOAD_SCRIPT, inject_reload, sse_body};

const DEADLINE: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// A running `--serve` process; kills the child on drop.
struct ServeProcess {
    child: Child,
    url: String,
}

impl Drop for ServeProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start `wikicc <input> --serve=ADDR` and wait (bounded) for the URL line.
fn start_serve(input: &TempDir, serve_value: &str, extra_args: &[&str]) -> ServeProcess {
    let mut command = Command::new(cargo_bin("wikicc"));
    command
        .arg(input.path())
        .arg(format!("--serve={serve_value}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for arg in extra_args {
        command.arg(arg);
    }
    let mut child = command.spawn().expect("wikicc should start");

    let stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader = thread_spawn(move || {
        let lines = BufReader::new(stdout);
        for line in lines.lines() {
            let Ok(line) = line else { break };
            if line.starts_with("serving ") {
                let _ = sender.send(line);
                break;
            }
        }
    });

    let line = receiver
        .recv_timeout(DEADLINE)
        .expect("the serving line should arrive before the deadline");
    let _ = reader.join();

    // `serving http://127.0.0.1:PORT/ (Ctrl-C to stop)`
    let url = line
        .split_whitespace()
        .nth(1)
        .expect("the serving line carries a URL")
        .to_string();

    ServeProcess { child, url }
}

fn thread_spawn<F>(body: F) -> std::thread::JoinHandle<()>
where
    F: FnOnce() + Send + 'static,
{
    std::thread::spawn(body)
}

/// One raw HTTP request; returns (status line, headers, body).
fn request(url: &str, request_text: &str) -> (String, String, Vec<u8>) {
    let authority = url
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    let mut stream = TcpStream::connect(&authority).expect("the server should accept");
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(READ_TIMEOUT))
        .expect("write timeout");
    stream
        .write_all(request_text.as_bytes())
        .expect("the request should be sent");

    let mut raw = Vec::new();
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }

    let (head, body) = split_head(&raw);
    let mut parts = head.splitn(3, |c: char| c.is_whitespace());
    let status = parts.nth(1).expect("a status code").to_string();
    (status, head, body)
}

/// Split the head (status line + headers) from the body.
fn split_head(raw: &[u8]) -> (String, Vec<u8>) {
    let separator = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a HTTP head separator");
    let head = String::from_utf8_lossy(&raw[..separator]).to_string();
    let body = raw[separator + 4..].to_vec();
    (head, body)
}

fn get(url: &str, path: &str) -> (String, String, Vec<u8>) {
    request(
        url,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
}

fn head(url: &str, path: &str) -> (String, String, Vec<u8>) {
    request(
        url,
        &format!("HEAD {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (field, value) = line.split_once(':')?;
        if field.trim().eq_ignore_ascii_case(name) {
            Some(value.trim())
        } else {
            None
        }
    })
}

fn write_input(dir: &TempDir) {
    std::fs::write(dir.path().join("a.md"), "# Hello\n\nServed by wikicc.\n")
        .expect("the document should be written");
}

/// Open the SSE channel and read its head, leaving the stream open.
///
/// The headers arrive immediately; the body stays quiet until the first
/// reload event, so reading the head only waits for those bytes.
fn open_sse(url: &str) -> (TcpStream, String) {
    let authority = url
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    let mut stream = TcpStream::connect(&authority).expect("the server should accept");
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(READ_TIMEOUT))
        .expect("write timeout");
    stream
        .write_all(b"GET /__wikicc/sse HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("the request should be sent");

    let mut raw = Vec::new();
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        let mut chunk = [0u8; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }
    let (head, _body) = split_head(&raw);
    (stream, head)
}

/// The served bytes of `path` (status must be 200).
fn served_bytes(url: &str, path: &str) -> Vec<u8> {
    let (status, _head, body) = get(url, path);
    assert_eq!(status, "200", "{path} should be served");
    body
}

#[test]
fn the_root_is_served_as_html() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, head, body) = get(&process.url, "/");

    assert_eq!(status, "200");
    assert!(
        header_value(&head, "Content-Type")
            .unwrap_or_default()
            .starts_with("text/html"),
        "head: {head}"
    );
    assert!(
        header_value(&head, "Cache-Control")
            .unwrap_or_default()
            .contains("no-store"),
        "head: {head}"
    );
    // Serve builds the pages layout: the shell carries the manifest (the
    // title is public there), the body travels in the document's chunk.
    let shell = String::from_utf8_lossy(&body).to_string();
    assert!(
        shell.contains(r#""mode":"pages""#),
        "shell: {}",
        &shell[..200]
    );
    assert!(
        shell.contains(r#""title":"Hello""#),
        "shell carries the title"
    );
}

/// `--serve` builds entirely into memory: no output directory may appear
/// anywhere, not even the default `<input>/dist` the writers use.
#[test]
fn serving_writes_nothing_to_disk() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, _head, _body) = get(&process.url, "/");
    assert_eq!(status, "200");

    assert!(
        !input.path().join("dist").exists(),
        "serve mode must not create the default output directory"
    );
}

#[test]
fn a_pages_chunk_is_served_as_json() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    // Serve always builds the pages layout into memory; no flag names it.
    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, head, _body) = get(&process.url, "/pages/a.md.json");

    assert_eq!(status, "200");
    assert!(
        header_value(&head, "Content-Type")
            .unwrap_or_default()
            .contains("json"),
        "head: {head}"
    );
}

/// A document whose id carries non-ASCII characters is served through the
/// percent-encoded chunk URL the browser fetches — the encoded chunk name and
/// the decoded route key must meet (regression: `收集箱.md` answered 404).
#[test]
fn a_non_ascii_chunk_is_served_through_its_encoded_url() {
    let input = TempDir::new().expect("input dir");
    std::fs::write(input.path().join("收集箱.md"), "# Inbox\n\n中文内容。\n")
        .expect("the document should be written");

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, head, body) = get(&process.url, "/pages/%E6%94%B6%E9%9B%86%E7%AE%B1.md.json");

    assert_eq!(status, "200");
    assert!(
        header_value(&head, "Content-Type")
            .unwrap_or_default()
            .contains("json"),
        "head: {head}"
    );
    let chunk = String::from_utf8(body).expect("the chunk is utf-8");
    assert!(chunk.contains("Inbox"), "chunk: {}", &chunk[..200]);
}

#[test]
fn a_missing_file_is_a_404() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, _head, _body) = get(&process.url, "/pages/no-such-doc.json");
    assert_eq!(status, "404");
}

#[test]
fn a_traversal_is_a_404_without_a_filesystem_read() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    for path in [
        "/../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/a/../../Cargo.toml",
    ] {
        let (status, _head, _body) = get(&process.url, path);
        assert_eq!(status, "404", "path: {path}");
    }
}

#[test]
fn a_ranged_request_is_answered_with_206() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (full_status, full_head, full_body) = get(&process.url, "/");
    assert_eq!(full_status, "200");
    let len = header_value(&full_head, "Content-Length")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(full_body.len() as u64);
    assert!(len > 100, "the artifact should be larger than the range");

    let (status, head, body) = request(
        &process.url,
        "GET / HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-99\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status, "206");
    // A ranged request serves the artifact bytes as they are — no injected
    // script — so the range total is the raw shell, the served length minus
    // the injected script (R9).
    let raw_len = len - RELOAD_SCRIPT.len() as u64;
    assert!(
        header_value(&head, "Content-Range")
            .unwrap_or_default()
            .contains(&format!("bytes 0-99/{raw_len}")),
        "head: {head}"
    );
    assert_eq!(body.len(), 100);
    assert_eq!(&body[..], &full_body[..100]);
}

#[test]
fn an_unsatisfiable_range_is_416() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, head, _body) = request(
        &process.url,
        "GET / HTTP/1.1\r\nHost: localhost\r\nRange: bytes=99999999-\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status, "416");
    assert!(
        header_value(&head, "Content-Range")
            .unwrap_or_default()
            .contains("bytes */"),
        "head: {head}"
    );
}

#[test]
fn head_answers_with_headers_and_an_empty_body() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (status, head, body) = head(&process.url, "/");
    assert_eq!(status, "200");
    assert!(
        header_value(&head, "Content-Type")
            .unwrap_or_default()
            .starts_with("text/html"),
        "head: {head}"
    );
    assert!(body.is_empty(), "HEAD must not carry a body");
}

#[test]
fn a_second_process_on_the_same_port_exits_1() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let port = process
        .url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches('/')
        .to_string();
    assert!(!port.is_empty(), "url: {}", process.url);

    let second_input = TempDir::new().expect("second input dir");
    write_input(&second_input);

    let output = Command::new(cargo_bin("wikicc"))
        .arg(second_input.path())
        .arg(format!("--serve=127.0.0.1:{port}"))
        .output()
        .expect("the second wikicc should run and exit");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("127.0.0.1:{port}")),
        "the address should be named: {stderr}"
    );
}

/// The SSE channel answers 200 with the event-stream content type and stays
/// open: after the head, the connection is quiet until an event is pushed.
#[test]
fn the_sse_channel_answers_and_stays_open() {
    let input = TempDir::new().expect("input dir");
    write_input(&input);

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let (stream, head) = open_sse(&process.url);

    assert!(
        head.starts_with("HTTP/1.1 200"),
        "the channel should answer 200: {head}"
    );
    assert!(
        header_value(&head, "Content-Type")
            .unwrap_or_default()
            .starts_with("text/event-stream"),
        "head: {head}"
    );
    assert!(
        header_value(&head, "Cache-Control")
            .unwrap_or_default()
            .contains("no-store"),
        "head: {head}"
    );

    // The channel opens with an SSE comment (the head flush), then carries
    // no data until a rebuild succeeds: a short read window stays silent and
    // the connection stays open.
    let mut stream = stream;
    stream
        .set_read_timeout(Some(Duration::from_millis(1200)))
        .expect("short read timeout");
    let mut chunk = [0u8; 512];
    let comment = stream
        .read(&mut chunk)
        .expect("the opening comment should arrive");
    assert!(comment > 0, "the connection closed at open");
    match stream.read(&mut chunk) {
        Ok(0) => panic!("the SSE connection closed before any event"),
        Ok(read) => panic!("unexpected data before any event: {:?}", &chunk[..read]),
        Err(_) => {} // timed out quietly: exactly what a live channel does
    }
}

/// The served shell carries the live-reload script; the artifact itself does
/// not (R9): a plain build's `index.html` has no trace of it, and the served
/// page is exactly that file with the script injected before `</head>`.
#[test]
fn the_served_shell_carries_the_reload_script_and_the_artifact_does_not() {
    let input = TempDir::new().expect("input dir");
    let plain = TempDir::new().expect("plain out dir");
    write_input(&input);

    let plain_build = Command::new(cargo_bin("wikicc"))
        .arg(input.path())
        .args(["--format", "pages", "--out"])
        .arg(plain.path())
        .output()
        .expect("the plain build should run and exit");
    assert!(
        plain_build.status.success(),
        "the plain build should succeed"
    );

    let disk = std::fs::read(plain.path().join("index.html")).expect("the plain shell");
    let disk_text = String::from_utf8(disk).expect("the shell is utf-8");
    assert!(
        !disk_text.contains("__wikicc/sse"),
        "the artifact must not carry the reload script (R9)"
    );

    let process = start_serve(&input, "127.0.0.1:0", &[]);
    let served = String::from_utf8(served_bytes(&process.url, "/")).expect("shell is utf-8");
    assert!(
        served.contains("__wikicc/sse"),
        "the served page subscribes to the reload channel"
    );
    let injected = served.find("<script>new EventSource").expect("the script");
    let anchor = served.find("</head>").expect("the shell anchor");
    assert!(injected < anchor, "the script precedes </head>");
    assert_eq!(
        served,
        inject_reload(&disk_text),
        "the served page is the artifact plus the injected script"
    );
    assert_eq!(sse_body(0), "event: reload\ndata: 0\n\n");
}
