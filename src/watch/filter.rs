//! Which events below the input folder matter.
//!
//! Every file counts — not only Markdown — because assets have arbitrary
//! extensions, the favicon is a file and `.wikicc.json` is a file. What does
//! not count: anything under the output directory the build itself rewrites
//! (otherwise a rebuild would trigger itself forever), the `exclude` entries,
//! dot-directories and the directory names [`crate::scan`] skips.
//!
//! Pure: containment is lexical, compared through [`crate::options`]'s
//! platform rules (`path_components`), exactly like the `scan` and `serve`
//! comparisons — case-insensitive on Windows, never touching the filesystem.

use std::path::{Path, PathBuf};

use notify::Event;
use notify::event::{EventKind, ModifyKind};

use crate::options::{normalize, path_components};
use crate::scan::is_skipped_dir_name;

/// The relevance decision for one watched path.
pub struct WatchFilter {
    /// The watched root; events outside it are never relevant.
    input: Vec<String>,
    /// The output directory the build rewrites; events under it are dropped.
    out: Option<Vec<String>>,
    /// The `exclude` entries, as component lists relative to the input root.
    excludes: Vec<Vec<String>>,
}

impl WatchFilter {
    /// Build the filter from the options resolved before the first build.
    ///
    /// The roots are pinned here: changing `out` or an `exclude` entry takes
    /// effect on the next restart, which is documented behaviour.
    pub fn new(input: &Path, out: &Path, exclude: &[String]) -> Self {
        let input = normalize(input);
        let out = normalize(out);

        let excludes = exclude
            .iter()
            .filter_map(|entry| directory_components(entry))
            .collect();

        let input_components = path_components(&input);
        let out = out_components(&input_components, &path_components(&out));

        WatchFilter {
            input: input_components,
            out,
            excludes,
        }
    }

    /// Whether a changed path should trigger a rebuild.
    pub fn is_relevant(&self, path: &Path) -> bool {
        let components = path_components(&normalize(path));

        let Some(rest) = below(&components, &self.input) else {
            return false;
        };
        // The root itself carries no file information.
        if rest.is_empty() {
            return false;
        }
        // The build's own writes must not trigger a rebuild (R5).
        if let Some(out_rest) = &self.out
            && below(rest, out_rest).is_some()
        {
            return false;
        }
        // An `exclude` entry prunes the directory and everything below it.
        if self
            .excludes
            .iter()
            .any(|excluded| below(rest, excluded).is_some())
        {
            return false;
        }
        // Dot-directories and the skipped names are invisible to the scan;
        // a dot-*file* at the root (`.wikicc.json`, the favicon) is not.
        rest[..rest.len() - 1]
            .iter()
            .all(|component| !is_skipped_dir_name(component))
    }

    /// Whether a notify event should trigger a rebuild.
    ///
    /// Metadata-only modifications carry no content change, and access events
    /// are reads; both are dropped before the debouncer sees them.
    pub fn is_relevant_event(&self, event: &Event) -> bool {
        if is_metadata_only(event) {
            return false;
        }
        event.paths.iter().any(|path| self.is_relevant(path))
    }
}

/// Whether a metadata-only modification, or an access (a read).
fn is_metadata_only(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Metadata(_)) | EventKind::Access(_)
    )
}

/// The components of `out` below `input`, or `None` when `out` lives outside
/// the watched tree (then no event can be under it).
fn out_components(input: &[String], out: &[String]) -> Option<Vec<String>> {
    if below(out, input).is_some() {
        Some(out[input.len()..].to_vec())
    } else {
        None
    }
}

/// The components of `path` below `ancestor`, or `None` when `path` is not
/// `ancestor` itself or below it.
fn below<'a>(path: &'a [String], ancestor: &[String]) -> Option<&'a [String]> {
    if ancestor.len() <= path.len() && path[..ancestor.len()] == *ancestor {
        Some(&path[ancestor.len()..])
    } else {
        None
    }
}

/// Components of an `exclude` entry, or `None` when it can never match.
///
/// The entries arrive normalized from [`crate::options`]; this only guards
/// direct callers with the same rules `scan` applies to its own copy.
fn directory_components(entry: &str) -> Option<Vec<String>> {
    let candidate = entry.trim_end_matches('/');
    if candidate.is_empty()
        || candidate
            .split('/')
            .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return None;
    }
    Some(path_components(PathBuf::from(candidate).as_path()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use notify::event::{DataChange, ModifyKind};
    use tempfile::TempDir;

    use super::*;

    fn filter(input: &TempDir, out: &str, exclude: &[&str]) -> WatchFilter {
        WatchFilter::new(
            input.path(),
            &input.path().join(out),
            &exclude
                .iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<_>>(),
        )
    }

    fn event_path(input: &TempDir, relative: &str) -> PathBuf {
        input.path().join(relative)
    }

    fn event_with(paths: Vec<PathBuf>, kind: EventKind) -> Event {
        let mut event = Event::new(kind);
        event.paths = paths;
        event
    }

    fn modify_event(paths: Vec<PathBuf>, kind: ModifyKind) -> Event {
        event_with(paths, EventKind::Modify(kind))
    }

    #[test]
    fn an_event_under_the_output_directory_is_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        assert!(filter.is_relevant(&event_path(&input, "a.md")));
        assert!(!filter.is_relevant(&event_path(&input, "dist/a.md")));
        assert!(!filter.is_relevant(&event_path(&input, "dist")));
        // The root itself is never relevant.
        assert!(!filter.is_relevant(input.path()));
        // A sibling that merely shares the prefix stays relevant.
        assert!(filter.is_relevant(&event_path(&input, "dist-other/a.md")));
    }

    #[test]
    fn an_event_under_an_exclude_entry_is_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &["drafts"]);

        assert!(!filter.is_relevant(&event_path(&input, "drafts/x.md")));
        assert!(!filter.is_relevant(&event_path(&input, "drafts")));
        assert!(filter.is_relevant(&event_path(&input, "guide/drafts/x.md")));
    }

    #[test]
    fn dot_and_skipped_directories_are_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        assert!(!filter.is_relevant(&event_path(&input, ".git/config")));
        assert!(!filter.is_relevant(&event_path(&input, "node_modules/pkg/x.js")));
        assert!(!filter.is_relevant(&event_path(&input, ".obsidian/note.md")));
        // Case-insensitive on the skipped names, like the scan.
        assert!(!filter.is_relevant(&event_path(&input, "Node_Modules/pkg/x.js")));
    }

    #[test]
    fn ordinary_files_are_relevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        assert!(filter.is_relevant(&event_path(&input, "a.md")));
        assert!(filter.is_relevant(&event_path(&input, "assets/logo.svg")));
        // A dot-file at the root is a real configuration file.
        assert!(filter.is_relevant(&event_path(&input, ".wikicc.json")));
        assert!(filter.is_relevant(&event_path(&input, "logo.svg")));
        assert!(filter.is_relevant(&event_path(&input, "guide/nested/b.md")));
    }

    #[test]
    fn output_directory_matching_ignores_case_on_windows() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "Dist", &[]);

        if cfg!(windows) {
            assert!(!filter.is_relevant(&event_path(&input, "dist/a.md")));
        } else {
            assert!(filter.is_relevant(&event_path(&input, "dist/a.md")));
        }
    }

    #[test]
    fn a_path_outside_the_input_is_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        let elsewhere = TempDir::new().expect("other dir");
        assert!(!filter.is_relevant(&elsewhere.path().join("a.md")));
    }

    #[test]
    fn a_metadata_only_modification_is_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        let metadata = modify_event(
            vec![event_path(&input, "a.md")],
            ModifyKind::Metadata(notify::event::MetadataKind::Any),
        );
        assert!(!filter.is_relevant_event(&metadata));
    }

    #[test]
    fn content_modifications_are_relevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        let write = modify_event(
            vec![event_path(&input, "a.md")],
            ModifyKind::Data(DataChange::Any),
        );
        assert!(filter.is_relevant_event(&write));

        let create = event_with(
            vec![event_path(&input, "b.md")],
            EventKind::Create(notify::event::CreateKind::File),
        );
        assert!(filter.is_relevant_event(&create));

        let remove = event_with(
            vec![event_path(&input, "b.md")],
            EventKind::Remove(notify::event::RemoveKind::File),
        );
        assert!(filter.is_relevant_event(&remove));
    }

    #[test]
    fn an_access_event_is_irrelevant() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        let read = event_with(
            vec![event_path(&input, "a.md")],
            EventKind::Access(notify::event::AccessKind::Open(
                notify::event::AccessMode::Read,
            )),
        );
        assert!(!filter.is_relevant_event(&read));
    }

    #[test]
    fn a_burst_of_paths_is_relevant_when_one_is() {
        let input = TempDir::new().expect("input dir");
        let filter = filter(&input, "dist", &[]);

        let rename = modify_event(
            vec![event_path(&input, "dist/a.md"), event_path(&input, "b.md")],
            ModifyKind::Name(notify::event::RenameMode::Both),
        );
        assert!(filter.is_relevant_event(&rename));
    }

    #[test]
    fn unusable_exclude_entries_never_match() {
        let input = TempDir::new().expect("input dir");
        let filter = WatchFilter::new(
            input.path(),
            &input.path().join("dist"),
            &["", "./", "..", "a/../b"]
                .iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<String>>(),
        );

        assert!(filter.is_relevant(&event_path(&input, "a.md")));
        assert!(filter.is_relevant(&event_path(&input, "b.md")));
    }
}
