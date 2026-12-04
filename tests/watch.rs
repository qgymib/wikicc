//! Integration tests for the `--serve` watch engine.
//!
//! Serve mode never touches the disk: the artifact lives in the process's
//! memory store, and every assertion reads it back over HTTP. Every wait in
//! this file is bounded, per the convention in `README.md`: the URL line is
//! read from the child's stdout with a deadline, every polling loop carries a
//! guard counter, and every child is killed — by the guard thread on a hang,
//! by the drop guard on a normal exit. A hung test is a failed test, never a
//! hung `cargo test`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use tempfile::TempDir;

use wikicc::crypto::{SealedRef, open};
use wikicc::serve::reload::{RELOAD_PATH, inject_reload};

/// How long one test may run before its guard kills the child.
const GUARD: Duration = Duration::from_secs(60);
/// How long a rebuild may take to show up after an edit.
const REBUILD_WAIT: Duration = Duration::from_secs(15);
/// How long a reported failure may take to show up on stderr.
const FAILURE_WAIT: Duration = Duration::from_secs(15);
/// The quiet window the R5 test proves a write into the default output
/// directory stays within.
const QUIET_WAIT: Duration = Duration::from_millis(2500);
/// One HTTP read's timeout.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The global password the sealing tests seal with.
const PASSWORD: &str = "global secret";

/// A body marker no artifact may carry in the clear.
const SECRET_BODY: &str = "a distinctive secret body";

/// A running `--serve` process with its stdout and stderr lines available.
struct ServeProcess {
    child: Child,
    url: String,
    lines: Receiver<String>,
    errors: Receiver<String>,
    /// Lines that arrived before the serving line (the first build's summary).
    pending: std::sync::Mutex<Vec<String>>,
    /// The serial guard; held for the process's whole life, released on drop.
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl Drop for ServeProcess {
    fn drop(&mut self) {
        kill_tree(self.child.id());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Kill a process and its children; the safety net for a hung test body.
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

impl ServeProcess {
    /// How many rebuild summaries have arrived so far, draining the stream.
    fn compiled_count(&mut self, seen: &mut Vec<String>) -> usize {
        let mut pending = self.pending.lock().expect("pending lock");
        seen.append(&mut pending);
        drop(pending);
        while let Ok(line) = self.lines.try_recv() {
            seen.push(line);
        }
        seen.iter()
            .filter(|line| line.starts_with("compiled "))
            .count()
    }

    /// Read the next stdout line, or `None` once the bounded wait is over.
    fn next_line(&mut self, wait: Duration) -> Option<String> {
        let mut pending = self.pending.lock().expect("pending lock");
        if !pending.is_empty() {
            return Some(pending.remove(0));
        }
        drop(pending);
        self.lines.recv_timeout(wait).ok()
    }

    /// Read the next stderr line, or `None` once the bounded wait is over.
    fn next_err_line(&self, wait: Duration) -> Option<String> {
        self.errors.recv_timeout(wait).ok()
    }
}

/// Start `wikicc <input> --serve=ADDR` and wait (bounded) for the URL line.
/// The child's stdout lines keep arriving on the process; stderr lines keep
/// arriving on the same process through a second channel.
fn start_watch(input: &TempDir, serve_value: &str) -> ServeProcess {
    start_watch_with(input, &[], &[], serve_value)
}

/// Start the watch process with extra command-line arguments and extra
/// environment variables, and wait (bounded) for the URL line.
///
/// Serve mode carries no `--out` and no `--format`: the artifact is built
/// into memory in the pages layout, and both flags are refused.
fn start_watch_with(
    input: &TempDir,
    extra_args: &[&str],
    envs: &[(&str, &str)],
    serve_value: &str,
) -> ServeProcess {
    let serial = WATCH_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut command = Command::new(cargo_bin("wikicc"));
    command
        .arg(input.path())
        .arg(format!("--serve={serve_value}"))
        .args(extra_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in envs {
        command.env(name, value);
    }

    let mut child = command.spawn().expect("wikicc should start");

    // The process drop kills the whole tree — the safety net for a hung
    // test body and for the normal path alike.

    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr: ChildStderr = child.stderr.take().expect("stderr is piped");
    let (err_sender, err_receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if err_sender.send(line).is_err() {
                break;
            }
        }
    });

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });

    let mut url = None;
    let deadline = std::time::Instant::now() + GUARD;
    let mut before = Vec::new();
    while std::time::Instant::now() < deadline {
        if let Ok(line) = receiver.recv_timeout(Duration::from_millis(200)) {
            if let Some(rest) = line.strip_prefix("serving ") {
                url = Some(rest.split_whitespace().next().expect("a URL").to_string());
                break;
            }
            before.push(line);
        }
    }

    let url = url.expect("the serving line should arrive before the deadline");
    let pending = std::sync::Mutex::new(before);

    ServeProcess {
        child,
        url,
        lines: receiver,
        errors: err_receiver,
        pending,
        _serial: serial,
    }
}

/// Poll `check` until it answers `true`, with a guard counter so a check that
/// never turns true fails the test instead of hanging it.
fn poll_until(wait: Duration, mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + wait;
    let mut attempts = 0;
    while std::time::Instant::now() < deadline {
        attempts += 1;
        assert!(attempts < 300, "the polling loop exceeded its guard");
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the condition did not arrive within {wait:?}");
}

/// One raw HTTP GET of `path`; returns (status code, body bytes).
fn request(url: &str, path: &str) -> (String, Vec<u8>) {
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
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .expect("the request should be sent");

    let mut raw = Vec::new();
    let deadline = std::time::Instant::now() + READ_TIMEOUT;
    while std::time::Instant::now() < deadline {
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }

    let separator = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a HTTP head separator");
    let head = String::from_utf8_lossy(&raw[..separator]).to_string();
    let status = head
        .split_whitespace()
        .nth(1)
        .expect("a status code")
        .to_string();
    (status, raw[separator + 4..].to_vec())
}

/// The body of `path` as text, for served-content assertions.
fn get_body(url: &str) -> String {
    let (_, body) = request(url, "/");
    String::from_utf8_lossy(&body).to_string()
}

/// The served body of document `id`: serve builds the pages layout, so the
/// content travels in the document's chunk, not in the shell.
fn chunk(url: &str, id: &str) -> String {
    let (status, body) = request(url, &format!("/pages/{id}.json"));
    assert_eq!(status, "200", "/pages/{id}.json should be served");
    String::from_utf8_lossy(&body).to_string()
}

/// The bytes the server currently serves for `path` — the in-memory artifact.
fn artifact_bytes(url: &str, path: &str) -> Vec<u8> {
    let (status, body) = request(url, path);
    assert_eq!(status, "200", "{path} should be served");
    body
}

/// The bytes of the artifact's shell page.
fn artifact(url: &str) -> Vec<u8> {
    artifact_bytes(url, "/index.html")
}

fn write_input(input: &TempDir, contents: &str) {
    std::fs::write(input.path().join("a.md"), contents).expect("the document should be written");
}

#[test]
fn an_edit_below_the_input_rebuilds_and_the_server_serves_the_new_bytes() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();

    assert!(
        chunk(&process.url, "a.md").contains("First body."),
        "the first build should be served"
    );
    assert_eq!(process.compiled_count(&mut seen), 1);

    // The edit arrives as one write; the debounce folds whatever burst the
    // filesystem produces into one rebuild.
    write_input(&input, "# Hello\n\nSecond body.\n");

    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && chunk(&process.url, "a.md").contains("Second body.")
    });
    assert_eq!(
        process.compiled_count(&mut seen),
        2,
        "one edit must cost exactly one rebuild; seen: {seen:?}"
    );
}

/// The bytes served in memory are byte-identical to what a plain `pages`
/// build writes to disk (R9 under serve).
#[test]
fn the_first_artifact_matches_a_plain_pages_build() {
    let input = TempDir::new().expect("input dir");
    let plain = TempDir::new().expect("plain out dir");
    write_input(&input, "# Hello\n\nServed by wikicc.\n");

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

    let process = start_watch(&input, "127.0.0.1:0");
    let _ = get_body(&process.url);

    // Every file the disk artifact carries must be served byte-identically.
    let mut checked = 0;
    for entry in std::fs::read_dir(plain.path()).expect("the plain artifact directory") {
        let entry = entry.expect("directory entry");
        if entry.file_type().expect("entry type").is_dir() {
            // Nested chunk directories are covered by the shell's manifest
            // assertions in the other rows; the root files are the contract.
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let disk = std::fs::read(entry.path()).expect("the plain artifact file");
        let served = artifact_bytes(&process.url, &format!("/{name}"));
        if name == "index.html" {
            // The shell alone is served with the live-reload script injected;
            // the artifact bytes themselves are unchanged (R9, Phase 5).
            let disk_text = String::from_utf8(disk).expect("the shell is utf-8");
            assert_eq!(
                served,
                inject_reload(&disk_text).into_bytes(),
                "the served shell must be the artifact plus the injected script"
            );
        } else {
            assert_eq!(
                served, disk,
                "the served {name} must be byte-identical to a plain pages build (R9)"
            );
        }
        checked += 1;
    }
    assert!(
        checked >= 2,
        "the artifact should carry root files: {checked}"
    );
}

/// A write into the default output directory must not rebuild (R5): serve
/// never writes there, but the directory is still the build's own output root
/// and its events stay irrelevant.
#[test]
fn a_write_into_the_default_output_directory_does_not_rebuild() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nServed by wikicc.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);

    let default_out = input.path().join("dist");
    std::fs::create_dir(&default_out).expect("the output directory should be creatable");
    std::fs::write(default_out.join("index.html"), b"touched")
        .expect("the output file should be writable");

    // Give the debounce window and one full poll cycle time to notice —
    // nothing may arrive.
    let mut lines = Vec::new();
    while let Some(line) = process.next_line(QUIET_WAIT) {
        lines.push(line);
    }
    assert!(
        !lines.iter().any(|line| line.starts_with("compiled ")),
        "a write into the output directory must not rebuild; got: {lines:?}"
    );
    assert_eq!(
        process.compiled_count(&mut seen),
        1,
        "the summary count must stay at the first build"
    );
}

/// Collect stderr lines until one contains `needle`, then keep collecting for
/// a short window so lines that follow it (such as the note after an error)
/// are captured too.
fn wait_for_err(process: &mut ServeProcess, needle: &str, wait: Duration) -> String {
    let deadline = std::time::Instant::now() + wait;
    let mut collected = String::new();
    let mut matched = false;
    let mut settle = None;
    while std::time::Instant::now() < deadline {
        if let Some(end) = settle
            && std::time::Instant::now() >= end
        {
            return collected;
        }
        match process.next_err_line(Duration::from_millis(200)) {
            Some(line) => {
                if line.contains(needle) {
                    matched = true;
                    settle = Some(std::time::Instant::now() + Duration::from_millis(300));
                }
                collected.push_str(&line);
                collected.push('\n');
            }
            None => continue,
        }
    }
    if matched {
        return collected;
    }
    panic!("stderr did not carry '{needle}' within {wait:?}; got: {collected}");
}

/// Assert the watch process is still running: no row of the matrix may end it.
fn assert_alive(child: &mut Child) {
    assert!(
        child.try_wait().expect("status check").is_none(),
        "the watch process must still be running"
    );
}

/// Serialize the watch tests: each spawns a whole wikicc process with a
/// full-core thread pool, so running them concurrently starves the children
/// and turns bounded waits into timeouts. Held by every `ServeProcess`.
static WATCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The JSON payload a shell page embeds.
fn shell_payload(page: &[u8]) -> Value {
    let marker = r#"<script id="wikicc-payload" type="application/json">"#;
    let page = String::from_utf8_lossy(page);
    let start = page.find(marker).expect("payload element") + marker.len();
    let end = page[start..].find("</script>").expect("payload end") + start;
    serde_json::from_str(&page[start..end]).expect("the payload parses")
}

/// The parsed `enc` block of document `id`, which in the pages layout travels
/// in the document's chunk.
fn sealed_chunk(url: &str, id: &str) -> Value {
    let raw = chunk(url, id);
    let value: Value = serde_json::from_str(&raw).expect("the chunk parses");
    let enc = value["enc"].clone();
    assert!(
        !enc.is_null(),
        "{id} declares encryption, so its chunk carries the seal"
    );
    enc
}

/// Open a payload's `enc` block with `password`, binding the document id as
/// the additional data.
fn decrypt(blob: &Value, password: &str, aad: &str) -> Vec<u8> {
    open(
        SealedRef {
            salt: &STANDARD
                .decode(blob["salt"].as_str().expect("salt"))
                .expect("salt decodes"),
            nonce: &STANDARD
                .decode(blob["nonce"].as_str().expect("nonce"))
                .expect("nonce decodes"),
            ct: &STANDARD
                .decode(blob["ct"].as_str().expect("ct"))
                .expect("ct decodes"),
        },
        password,
        aad.as_bytes(),
    )
    .expect("the ciphertext opens with the password")
}

/// Row 1: a broken link under `--strict` is reported, the in-memory artifact
/// is kept, and fixing the link rebuilds.
#[test]
fn a_broken_link_under_strict_is_reported_and_the_artifact_is_kept() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body. See [other](b.md).\n");
    std::fs::write(input.path().join("b.md"), "# Other\n").expect("the second document");

    let mut process = start_watch_with(&input, &["--strict"], &[], "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let served_before = get_body(&process.url);
    let chunk_before = artifact_bytes(&process.url, "/pages/b.md.json");

    write_input(
        &input,
        "# Hello\n\nFirst body. See [missing](nowhere.md).\n",
    );

    let stderr = wait_for_err(&mut process, "treated as an error (--strict)", FAILURE_WAIT);
    assert!(
        stderr.contains("error: 1 warning treated as an error (--strict)"),
        "the strict error carries its message: {stderr}"
    );
    assert!(
        stderr.contains("note: the previous artifact is kept, still serving"),
        "the failure names the kept artifact: {stderr}"
    );
    assert_eq!(
        get_body(&process.url),
        served_before,
        "the in-memory artifact must be untouched by a failed rebuild"
    );
    assert_eq!(
        artifact_bytes(&process.url, "/pages/b.md.json"),
        chunk_before
    );
    assert_alive(&mut process.child);

    write_input(&input, "# Hello\n\nFirst body. See [other](b.md).\n");
    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && chunk(&process.url, "a.md").contains("First body.")
    });
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
}

/// Row 2: a broken `.wikicc.json` is reported, the artifact is kept, and
/// restoring the file rebuilds with the restored settings.
#[test]
fn a_broken_config_file_is_reported_and_restoration_rebuilds() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let served_before = get_body(&process.url);

    std::fs::write(input.path().join(".wikicc.json"), "{oops").expect("the broken config");

    let stderr = wait_for_err(&mut process, "is not valid JSON", FAILURE_WAIT);
    assert!(
        stderr.contains("error: "),
        "the JSON failure reaches stderr as an error: {stderr}"
    );
    assert_eq!(get_body(&process.url), served_before);
    assert_alive(&mut process.child);

    std::fs::write(
        input.path().join(".wikicc.json"),
        r#"{"title": "Restored Title"}"#,
    )
    .expect("the restored config");
    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2 && get_body(&process.url).contains("Restored Title")
    });
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
}

/// Row 3: a `home` change in `.wikicc.json` reaches the next artifact, because
/// the pipeline re-reads the file on every run.
#[test]
fn a_configured_home_change_is_picked_up_on_the_next_rebuild() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");
    std::fs::write(input.path().join("b.md"), "# Other\n").expect("the second document");
    std::fs::write(input.path().join(".wikicc.json"), r#"{"home": "b.md"}"#)
        .expect("the initial config");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    assert_eq!(
        shell_payload(&artifact(&process.url))["home"],
        "b.md",
        "the first build opens on the configured home"
    );

    std::fs::write(input.path().join(".wikicc.json"), r#"{"home": "a.md"}"#)
        .expect("the changed config");

    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && shell_payload(&artifact(&process.url))["home"] == "a.md"
    });
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
}

/// Row 4: an `exclude` entry in `.wikicc.json` drops the directory from the
/// next artifact — its chunk answers 404, the rest keeps serving.
#[test]
fn an_exclude_entry_drops_its_directory_from_the_next_artifact() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");
    std::fs::create_dir(input.path().join("notes")).expect("the notes directory");
    std::fs::write(input.path().join("notes").join("hidden.md"), "# Hidden\n")
        .expect("the hidden document");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let (status, _body) = request(&process.url, "/pages/notes/hidden.md.json");
    assert_eq!(status, "200", "the first build carries the hidden chunk");

    std::fs::write(
        input.path().join(".wikicc.json"),
        r#"{"exclude": ["notes"]}"#,
    )
    .expect("the exclusion config");

    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && request(&process.url, "/pages/notes/hidden.md.json").0 == "404"
            && get_body(&process.url).contains("Hello")
    });
}

/// Row 5: a `favicon` pointing at a missing file is a hard error, the artifact
/// is kept, and removing the configuration resumes the rebuilds.
#[test]
fn a_missing_favicon_is_reported_and_the_artifact_is_kept() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let served_before = get_body(&process.url);

    std::fs::write(
        input.path().join(".wikicc.json"),
        r#"{"favicon": "missing.png"}"#,
    )
    .expect("the favicon config");

    let stderr = wait_for_err(&mut process, "cannot read the favicon", FAILURE_WAIT);
    assert!(
        stderr.contains("error: "),
        "the favicon failure reaches stderr as an error: {stderr}"
    );
    assert_eq!(get_body(&process.url), served_before);
    assert_alive(&mut process.child);

    std::fs::remove_file(input.path().join(".wikicc.json")).expect("the config is removed");
    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && chunk(&process.url, "a.md").contains("First body.")
    });
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
}

/// Row 6: deleting a document rebuilds into an artifact without its chunk —
/// the stale chunk answers 404, the surviving chunk keeps serving. The store
/// is replaced whole, so no stale entry can linger in memory either.
#[test]
fn deleting_a_document_leaves_no_stale_chunk_served() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");
    std::fs::write(input.path().join("b.md"), "# Other\n").expect("the second document");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let (status, _body) = request(&process.url, "/pages/b.md.json");
    assert_eq!(status, "200", "the first build carries b.md's chunk");

    std::fs::remove_file(input.path().join("b.md")).expect("the document is deleted");

    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && request(&process.url, "/pages/b.md.json").0 == "404"
            && request(&process.url, "/pages/a.md.json").0 == "200"
            && get_body(&process.url).contains("Hello")
    });
    let (status, body) = request(&process.url, "/pages/a.md.json");
    assert_eq!(status, "200");
    assert!(
        String::from_utf8_lossy(&body).contains("First body."),
        "the surviving chunk keeps its content"
    );
}

/// Row 7: renaming a document (two filesystem events) costs exactly one
/// rebuild, and the artifact carries the new document.
#[test]
fn a_rename_costs_one_rebuild_and_carries_the_new_document() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);

    std::fs::rename(input.path().join("a.md"), input.path().join("b.md"))
        .expect("the document is renamed");

    poll_until(REBUILD_WAIT, || {
        process.compiled_count(&mut seen) >= 2
            && request(&process.url, "/pages/b.md.json").0 == "200"
    });
    assert_eq!(
        process.compiled_count(&mut seen),
        2,
        "the rename's two events must fold into one rebuild; seen: {seen:?}"
    );
}

/// Row 9: with `WIKICC_PASSWORD` set, every rebuild reseals the encrypted
/// document (fresh salt and nonce), and the plaintext is the same canonical
/// JSON every time.
#[test]
fn every_rebuild_reseals_and_the_plaintext_is_stable() {
    let input = TempDir::new().expect("input dir");
    std::fs::write(
        input.path().join("intro.md"),
        format!("---\nencrypt: true\n---\n\n# Intro\n\n{SECRET_BODY}\n"),
    )
    .expect("the sealed document");
    std::fs::write(
        input.path().join("public.md"),
        "# Public\n\nOpen to everyone.\n",
    )
    .expect("the public document");

    let mut process =
        start_watch_with(&input, &[], &[("WIKICC_PASSWORD", PASSWORD)], "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    // In the pages layout the seal travels in the document's chunk; the
    // shell manifest only names the chunk.
    let first = sealed_chunk(&process.url, "intro.md");

    std::fs::write(input.path().join("public.md"), "# Public\n\nRevised.\n")
        .expect("the public document is edited");

    poll_until(REBUILD_WAIT, || process.compiled_count(&mut seen) >= 2);
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
    let second = sealed_chunk(&process.url, "intro.md");

    assert_ne!(
        first["salt"], second["salt"],
        "every rebuild derives a fresh salt"
    );
    assert_ne!(
        first["nonce"], second["nonce"],
        "every reuse derives a fresh nonce"
    );

    let plain_first = decrypt(&first, PASSWORD, "intro.md");
    let plain_second = decrypt(&second, PASSWORD, "intro.md");
    assert_eq!(
        plain_first, plain_second,
        "the plaintext is the same canonical JSON across rebuilds"
    );
    let plain = String::from_utf8(plain_first).expect("utf8 plaintext");
    assert!(
        plain.contains(SECRET_BODY),
        "the plaintext carries the document body"
    );
}

/// Row 10: a document that declares encryption without any password reports
/// the error and the process stays alive with the artifact kept.
#[test]
fn an_encrypted_document_without_a_password_is_reported_and_kept() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let served_before = get_body(&process.url);

    std::fs::write(
        input.path().join("locked.md"),
        "---\nencrypt: true\n---\n\n# Locked\n\nSecret.\n",
    )
    .expect("the encrypted document");

    let stderr = wait_for_err(
        &mut process,
        "declares encryption but no password is available",
        FAILURE_WAIT,
    );
    assert!(
        stderr.contains("error: "),
        "the missing-password failure reaches stderr as an error: {stderr}"
    );
    assert_eq!(get_body(&process.url), served_before);
    assert_alive(&mut process.child);
}

/// Row 11: saving the same bytes rebuilds once per quiet period into a
/// byte-identical in-memory artifact (R9 under watch).
#[test]
fn saving_the_same_bytes_rebuilds_once_to_a_byte_identical_artifact() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body.\n");

    let mut process = start_watch(&input, "127.0.0.1:0");
    let mut seen = Vec::new();
    assert_eq!(process.compiled_count(&mut seen), 1);
    let before = artifact(&process.url);

    write_input(&input, "# Hello\n\nFirst body.\n");

    poll_until(REBUILD_WAIT, || process.compiled_count(&mut seen) >= 2);
    assert_eq!(process.compiled_count(&mut seen), 2, "seen: {seen:?}");
    assert_eq!(
        artifact(&process.url),
        before,
        "an unchanged source must rebuild into the same bytes"
    );
}

/// One open SSE connection to the running server's reload channel.
struct SseConnection {
    stream: TcpStream,
}

impl SseConnection {
    /// Connect to `/__wikicc/sse` and consume the response head; the stream
    /// is left open for the event reads below.
    fn open(url: &str) -> Self {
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
            .write_all(format!("GET {RELOAD_PATH} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .expect("the request should be sent");

        let mut head = Vec::new();
        let deadline = Instant::now() + GUARD;
        while Instant::now() < deadline {
            if head.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
            let mut chunk = [0u8; 1024];
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => head.extend_from_slice(&chunk[..read]),
                Err(_) => break,
            }
        }
        let head = String::from_utf8_lossy(&head).to_string();
        assert!(
            head.contains("200") && head.contains("text/event-stream"),
            "the channel should answer 200 event-stream: {head}"
        );
        Self { stream }
    }

    /// Wait (bounded) for the next `event: reload` on the channel.
    fn next_reload(&mut self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        let mut received = String::new();
        let mut attempts = 0;
        while Instant::now() < deadline {
            attempts += 1;
            assert!(attempts < 300, "the event wait exceeded its guard");
            self.stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("short read timeout");
            let mut chunk = [0u8; 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => panic!("the SSE connection closed while waiting for an event"),
                Ok(read) => {
                    received.push_str(&String::from_utf8_lossy(&chunk[..read]));
                    if received.contains("event: reload") {
                        return true;
                    }
                }
                Err(_) => {} // a quiet window inside the bounded wait
            }
        }
        false
    }

    /// Whether the channel stays free of `event: reload` for `wait`.
    fn stays_quiet(&mut self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        let mut attempts = 0;
        while Instant::now() < deadline {
            attempts += 1;
            assert!(attempts < 300, "the quiet wait exceeded its guard");
            self.stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("short read timeout");
            let mut chunk = [0u8; 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(read) => {
                    if String::from_utf8_lossy(&chunk[..read]).contains("event: reload") {
                        return false;
                    }
                }
                Err(_) => {} // quiet window: keep listening until the deadline
            }
        }
        true
    }
}

/// The live-reload contract: a successful rebuild pushes one reload event;
/// a failed rebuild stays silent while the error reaches stderr; fixing the
/// build pushes the next event.
#[test]
fn a_successful_rebuild_pushes_reload_events_and_a_failure_stays_silent() {
    let input = TempDir::new().expect("input dir");
    write_input(&input, "# Hello\n\nFirst body. See [other](b.md).\n");
    std::fs::write(input.path().join("b.md"), "# Other\n").expect("the second document");

    let mut process = start_watch_with(&input, &["--strict"], &[], "127.0.0.1:0");
    assert_eq!(
        process.compiled_count(&mut Vec::new()),
        1,
        "the first build is a plain build"
    );
    let mut sse = SseConnection::open(&process.url);

    // A successful rebuild pushes one reload event.
    write_input(&input, "# Hello\n\nSecond body. See [other](b.md).\n");
    assert!(
        sse.next_reload(REBUILD_WAIT),
        "the successful rebuild should push a reload event"
    );

    // A failed rebuild stays silent: the page keeps the last good artifact.
    write_input(
        &input,
        "# Hello\n\nSecond body. See [missing](nowhere.md).\n",
    );
    let stderr = wait_for_err(&mut process, "treated as an error (--strict)", FAILURE_WAIT);
    assert!(
        stderr.contains("error: "),
        "the failure reaches stderr: {stderr}"
    );
    assert!(
        sse.stays_quiet(Duration::from_secs(2)),
        "a failed rebuild must not push a reload event"
    );
    assert_alive(&mut process.child);

    // Fixing the build pushes the next event.
    write_input(&input, "# Hello\n\nThird body. See [other](b.md).\n");
    assert!(
        sse.next_reload(REBUILD_WAIT),
        "the fix should push the next reload event"
    );
}
