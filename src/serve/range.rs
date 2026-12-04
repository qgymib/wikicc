//! Single-range parsing for the static server.
//!
//! `tiny_http` does not implement `Range`, but the reader's `<audio controls>`
//! and `<video controls>` elements seek through it. One pure helper turns the
//! `Range` header into the request kind the server answers with: the whole
//! file, one byte range, or a 416.

/// What a request's `Range` header asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeKind {
    /// No usable `Range` header: serve the whole file with 200.
    Full,
    /// One satisfiable byte range, inclusive on both ends, answered with 206.
    Partial {
        /// First byte of the range.
        start: u64,
        /// Last byte of the range (inclusive).
        end: u64,
    },
    /// A syntactically valid range that lies past the end of the file,
    /// answered with 416.
    Unsatisfiable,
}

/// Parse one `Range: bytes=…` header against a file of `len` bytes.
///
/// A missing header is `Full`. A header that is not a single `bytes=` range —
/// multi-range, malformed numbers, a unit other than `bytes` — is also `Full`,
/// the simplest correct answer for a local preview. A suffix range
/// (`bytes=-N`) means the last `N` bytes. A range whose start is at or past
/// the file length is `Unsatisfiable`.
pub fn parse_range(header: Option<&str>, len: u64) -> RangeKind {
    let Some(header) = header else {
        return RangeKind::Full;
    };

    let Some(spec) = header.strip_prefix("bytes=") else {
        return RangeKind::Full;
    };

    // One range only: a second comma-separated part makes the header malformed.
    let (start_text, end_text) = match spec.split_once('-') {
        Some((start_text, end_text)) if !end_text.contains('-') => (start_text, end_text),
        _ => return RangeKind::Full,
    };

    if start_text.is_empty() {
        // Suffix form: the last N bytes.
        let Ok(suffix) = end_text.trim().parse::<u64>() else {
            return RangeKind::Full;
        };
        if suffix == 0 || len == 0 {
            return if len == 0 {
                RangeKind::Unsatisfiable
            } else {
                RangeKind::Full
            };
        }
        let start = len.saturating_sub(suffix);
        return RangeKind::Partial {
            start,
            end: len - 1,
        };
    }

    let Ok(start) = start_text.trim().parse::<u64>() else {
        return RangeKind::Full;
    };

    if start >= len {
        return RangeKind::Unsatisfiable;
    }

    let end = if end_text.is_empty() {
        len - 1
    } else {
        match end_text.trim().parse::<u64>() {
            Ok(end) if end >= start => end.min(len - 1),
            _ => return RangeKind::Full,
        }
    };

    RangeKind::Partial { start, end }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(header: &str, len: u64) -> RangeKind {
        parse_range(Some(header), len)
    }

    #[test]
    fn a_missing_header_is_full() {
        assert_eq!(parse_range(None, 1000), RangeKind::Full);
    }

    #[test]
    fn a_bounded_range_is_partial() {
        assert_eq!(
            parse("bytes=0-99", 1000),
            RangeKind::Partial { start: 0, end: 99 }
        );
        assert_eq!(
            parse("bytes=100-199", 1000),
            RangeKind::Partial {
                start: 100,
                end: 199
            }
        );
    }

    #[test]
    fn an_open_ended_range_runs_to_the_last_byte() {
        assert_eq!(
            parse("bytes=900-", 1000),
            RangeKind::Partial {
                start: 900,
                end: 999
            }
        );
    }

    #[test]
    fn a_suffix_range_takes_the_last_bytes() {
        assert_eq!(
            parse("bytes=-100", 1000),
            RangeKind::Partial {
                start: 900,
                end: 999
            }
        );
    }

    #[test]
    fn a_suffix_longer_than_the_file_is_the_whole_file() {
        assert_eq!(
            parse("bytes=-2000", 1000),
            RangeKind::Partial { start: 0, end: 999 }
        );
    }

    #[test]
    fn an_end_past_the_file_is_clamped() {
        assert_eq!(
            parse("bytes=900-99999", 1000),
            RangeKind::Partial {
                start: 900,
                end: 999
            }
        );
    }

    #[test]
    fn a_range_starting_at_the_file_end_is_unsatisfiable() {
        assert_eq!(parse("bytes=1000-", 1000), RangeKind::Unsatisfiable);
        assert_eq!(parse("bytes=9999-20000", 1000), RangeKind::Unsatisfiable);
    }

    #[test]
    fn a_malformed_header_is_full() {
        for header in [
            "bytes=200-100",
            "bytes=abc-",
            "bytes=-abc",
            "bytes=1-2-3",
            "bytes=0-9,10-19",
            "chunks=0-99",
            "bytes=",
            "",
        ] {
            assert_eq!(parse(header, 1000), RangeKind::Full, "header: {header}");
        }
    }

    #[test]
    fn an_empty_file_cannot_be_partially_served() {
        assert_eq!(parse("bytes=0-", 0), RangeKind::Unsatisfiable);
        assert_eq!(parse("bytes=-100", 0), RangeKind::Unsatisfiable);
    }
}
