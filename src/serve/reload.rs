//! The live-reload pieces that need no socket: the SSE endpoint path, the
//! inlined script, and the event body format.
//!
//! Everything here is pure ([D6]): [`inject_reload`] turns an `index.html`
//! into the page the server serves, [`sse_body`] formats the one message the
//! channel ever carries. The artifact itself is never touched — the injection
//! happens only in the served bytes, so a served page carries exactly one
//! script more than the artifact it came from, and only while served.

/// The server path the reload channel answers on.
///
/// No document id can produce it: chunks live under `pages/`, assets under
/// `assets/`.
pub const RELOAD_PATH: &str = "/__wikicc/sse";

/// The script inserted into the served `index.html`.
///
/// One line, a classic script, using a root-relative URL so it works on
/// every address the server is bound to. It lives here, never in
/// `src/web/js`: the esbuild bundle and the artifact stay untouched.
pub const RELOAD_SCRIPT: &str = r#"<script>new EventSource("/__wikicc/sse").addEventListener("reload", function () { location.reload(); });</script>"#;

/// Insert [`RELOAD_SCRIPT`] before the first `</head>` (case-insensitive).
///
/// A document without the anchor — which the reader's shell always has — is
/// returned unchanged, so a malformed page is served as-is rather than
/// broken further.
pub fn inject_reload(html: &str) -> String {
    let Some(byte_index) = find_head_close(html) else {
        return html.to_string();
    };
    let mut served = String::with_capacity(html.len() + RELOAD_SCRIPT.len());
    served.push_str(&html[..byte_index]);
    served.push_str(RELOAD_SCRIPT);
    served.push_str(&html[byte_index..]);
    served
}

/// The byte offset of the first `</head>` (case-insensitive), if any.
fn find_head_close(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    lower.find("</head>")
}

/// The body of one SSE message: the reload event with a monotonically
/// increasing counter as its data.
pub fn sse_body(count: u64) -> String {
    format!("event: reload\ndata: {count}\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL: &str = "<html><head><title>t</title></head><body></body></html>";

    #[test]
    fn the_script_is_inserted_before_the_head_close() {
        let served = inject_reload(SHELL);
        assert!(served.starts_with("<html><head><title>t</title>"));
        assert!(served.contains(RELOAD_SCRIPT));
        let script = served.find(RELOAD_SCRIPT).expect("script present");
        let anchor = served.find("</head>").expect("anchor kept");
        assert!(script < anchor, "the script precedes </head>");
        assert_eq!(served.matches("</head>").count(), 1);
    }

    #[test]
    fn the_anchor_match_is_case_insensitive() {
        let served = inject_reload("<html><HEAD></HEAD></html>");
        let script = served.find(RELOAD_SCRIPT).expect("script present");
        assert!(script < served.rfind("</HEAD>").expect("anchor kept"));
    }

    #[test]
    fn a_page_without_the_anchor_is_returned_unchanged() {
        let html = "<html><body>no head</body></html>";
        assert_eq!(inject_reload(html), html);
    }

    #[test]
    fn the_first_head_close_is_used() {
        let html = "<html><head><script>if (x.match('</HEAD>')) {}</script></head></html>";
        let served = inject_reload(html);
        let script = served.find(RELOAD_SCRIPT).expect("script present");
        assert!(script < served.rfind("</head>").expect("real anchor"));
        // The literal inside the script stays after the injection, so the
        // injected script really sits before the first `</head>`.
        let first = served.to_ascii_lowercase().find("</head>").expect("first");
        assert!(script < first);
    }

    #[test]
    fn the_script_sits_in_the_head_alongside_the_reader_bundle() {
        // The injection lands before `</head>`, whatever else the head
        // carries: with the reader's bundle script present, the injected one
        // is the last thing in the head and still precedes the anchor.
        let html = "<html><head><script src=\"/assets/app.js\"></script></head></html>";
        let served = inject_reload(html);
        let injected = served.find(RELOAD_SCRIPT).expect("script present");
        let bundle = served.find("/assets/app.js").expect("bundle present");
        let anchor = served.find("</head>").expect("anchor present");
        assert!(injected < anchor, "the script precedes </head>");
        assert!(bundle < injected, "the bundle stays where it was");
        // Only the served copy carries the script.
        assert!(!html.contains(RELOAD_SCRIPT));
    }

    #[test]
    fn the_sse_body_format_is_pinned() {
        assert_eq!(sse_body(0), "event: reload\ndata: 0\n\n");
        assert_eq!(sse_body(7), "event: reload\ndata: 7\n\n");
    }
}
