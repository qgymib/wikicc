//! Deterministic discovery of the Markdown documents that make up a site.
//!
//! This is the first pipeline stage described in `docs/design.md`: it turns a
//! directory tree into an ordered [`Vec<SourceDoc>`] plus a deterministic list
//! of [`Diagnostic`]s. It performs no Markdown rendering and writes nothing, so
//! the later stages can be tested against plain data.
//!
//! Ordering rules that make builds reproducible:
//!
//! - the walk is sorted by file name ([`walkdir::WalkDir::sort_by_file_name`]),
//!   so traversal-time diagnostics are stable;
//! - documents are finally sorted by [`SourceDoc::id`] in byte order;
//! - aggregated diagnostics are appended in a fixed order.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use crate::error::{Error, Result};
use crate::options::{normalize, normalize_candidate, path_components};

/// Recognised Markdown extensions, compared case-insensitively.
pub const MARKDOWN_EXTENSIONS: [&str; 2] = ["md", "markdown"];

/// Directory names that are never scanned, on top of every dot-directory.
pub const SKIPPED_DIR_NAMES: [&str; 2] = [".git", "node_modules"];

/// Title used when neither the front matter, the first heading nor the file
/// stem names a document.
pub const FALLBACK_DOC_TITLE: &str = "Untitled";

/// Diagnostic emitted when the input folder holds no Markdown document.
pub const NO_MARKDOWN_MESSAGE: &str = "no markdown files found";

/// How much a [`Diagnostic`] matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Informational: the build never fails because of it.
    Note,
    /// A real problem: `--strict` upgrades it to a non-zero exit.
    Warning,
}

impl Severity {
    /// Lowercase spelling used in the `note:` / `warning:` prefixes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Warning => "warning",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One message produced while scanning, rendered as `<severity>: <message>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Whether this message can fail a `--strict` build.
    pub severity: Severity,
    /// English, single-line, path-qualified description.
    pub message: String,
}

impl Diagnostic {
    /// Informational message.
    pub fn note(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Note,
            message: message.into(),
        }
    }

    /// Message that `--strict` turns into an error.
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.severity, self.message)
    }
}

/// Front matter metadata of one document, as the scan read it.
///
/// Metadata is display data the build carries verbatim: a description, a
/// publication date, an author line and the tags the author declared. The
/// scan validated the shapes; everything here is what the author wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocMeta {
    /// Front matter `description`, when the author named one.
    pub description: Option<String>,
    /// Front matter `date`, when it carried an ISO 8601 shape.
    pub date: Option<String>,
    /// Front matter `author`, when the author named one.
    pub author: Option<String>,
    /// Front matter `tags`, normalized, in first-occurrence order.
    pub tags: Vec<String>,
    /// Front matter `categories`, normalized like tags, in first-occurrence order.
    pub categories: Vec<String>,
}

/// One Markdown document discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDoc {
    /// Relative path with `/` separators, e.g. `guide/intro.md`.
    pub id: String,
    /// Path as discovered, i.e. rooted at the input directory.
    pub path: PathBuf,
    /// Front matter `title` when it is usable text, else the first level-one
    /// heading text, else the file stem, else `Untitled`.
    pub title: String,
    /// Front matter metadata the scan read: description, date, author, tags.
    pub metadata: DocMeta,
    /// Raw Markdown source.
    pub text: String,
}

/// Result of one scan: the documents plus everything worth reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    /// Documents sorted by [`SourceDoc::id`] in byte order.
    pub docs: Vec<SourceDoc>,
    /// Messages in deterministic order.
    pub diagnostics: Vec<Diagnostic>,
    /// Number of non-Markdown files that were skipped.
    pub ignored_files: usize,
}

impl ScanReport {
    /// Whether any diagnostic is a [`Severity::Warning`].
    pub fn has_warnings(&self) -> bool {
        self.warning_count() > 0
    }

    /// Number of diagnostics that `--strict` treats as errors.
    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .count()
    }
}

/// Discover every Markdown document below `input`, excluding `out`.
///
/// `out` may be nested inside `input`; it is compared lexically (the output
/// directory usually does not exist yet) and case-insensitively on Windows.
///
/// Unreadable entries and non-UTF-8 files become warnings so a single bad file
/// cannot abort the build. Only a failure to read the input root itself is a
/// hard [`Error`].
///
/// Directories named by the configuration's `exclude` key are pruned by
/// [`scan_with`]; this wrapper scans everything else.
pub fn scan(input: &Path, out: &Path) -> Result<ScanReport> {
    scan_with(input, out, &[])
}

/// [`scan`] with configuration-driven directory exclusions.
///
/// Each entry names a directory relative to the input folder and is
/// normalized like a `home` value — trimmed, `\` read as `/`, a leading
/// `./` and any trailing `/` dropped — then prunes exactly the directory it
/// names, subtree included. Entries that normalize to nothing or carry
/// `.`/`..` components never match: [`crate::config`] rejects those before
/// they get here, so the lenient behaviour only guards direct callers. The
/// report counts how many directories the entries actually pruned.
pub fn scan_with(input: &Path, out: &Path, excludes: &[String]) -> Result<ScanReport> {
    let excluded: Vec<Vec<String>> = excludes
        .iter()
        .filter_map(|entry| directory_components(entry))
        .collect();
    let out = normalize(out);
    let mut docs: Vec<SourceDoc> = Vec::new();
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut ignored_files = 0usize;
    let mut skipped_links = 0usize;

    let mut excluded_dirs = 0usize;
    let walker = WalkDir::new(input)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if !keep_entry(entry, &out) {
                return false;
            }
            if entry.file_type().is_dir() && is_excluded(entry, input, &excluded) {
                excluded_dirs += 1;
                return false;
            }
            true
        });

    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let message = entry_error_message(&error, input);
                if error.depth() == 0 {
                    return Err(Error::InvalidInput(message));
                }
                diagnostics.push(Diagnostic::warning(message));
                continue;
            }
        };

        if entry.file_type().is_symlink() {
            skipped_links += 1;
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if !is_markdown_path(entry.path()) {
            // The configuration file is a build instruction, not an ignored
            // leftover; only the root-level one is skipped, a copy in a
            // subfolder is still counted.
            let is_config = entry.depth() == 1
                && entry
                    .file_name()
                    .eq_ignore_ascii_case(crate::config::CONFIG_FILE_NAME);
            if !is_config {
                ignored_files += 1;
            }
            continue;
        }

        let Some(id) = document_id(input, entry.path()) else {
            diagnostics.push(Diagnostic::warning(format!(
                "skipped '{}': path is not inside the input directory",
                entry.path().display()
            )));
            continue;
        };

        let bytes = match std::fs::read(entry.path()) {
            Ok(bytes) => bytes,
            Err(error) => {
                diagnostics.push(Diagnostic::warning(format!("cannot read '{id}': {error}")));
                continue;
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                diagnostics.push(Diagnostic::warning(format!(
                    "skipped '{id}': not valid UTF-8"
                )));
                continue;
            }
        };

        let meta = extract_metadata(&text, &id, entry.path());
        diagnostics.extend(meta.warnings);
        docs.push(SourceDoc {
            id,
            path: entry.path().to_path_buf(),
            title: meta.title,
            metadata: meta.metadata,
            text,
        });
    }

    docs.sort_by(|left, right| left.id.as_bytes().cmp(right.id.as_bytes()));

    // Aggregated diagnostics always land in this order, after traversal ones.
    if excluded_dirs > 0 {
        diagnostics.push(Diagnostic::note(format!(
            "excluded {}",
            count_phrase(excluded_dirs, "directory", "directories")
        )));
    }
    if skipped_links > 0 {
        diagnostics.push(Diagnostic::note(format!(
            "skipped {} (not followed)",
            count_phrase(skipped_links, "symbolic link", "symbolic links")
        )));
    }
    if ignored_files > 0 {
        diagnostics.push(Diagnostic::note(format!(
            "ignored {}",
            count_phrase(ignored_files, "non-markdown file", "non-markdown files")
        )));
    }
    if docs.is_empty() {
        diagnostics.push(Diagnostic::warning(NO_MARKDOWN_MESSAGE.to_string()));
    }

    Ok(ScanReport {
        docs,
        diagnostics,
        ignored_files,
    })
}

/// Whether `path` carries a Markdown extension, ignoring ASCII case.
pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            MARKDOWN_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Document id: the path relative to `root`, `/`-separated, without `./`.
///
/// Returns `None` when `path` is not below `root` or contains a component that
/// cannot be represented (parent segments, a different prefix).
pub fn document_id(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut id = String::new();

    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                if !id.is_empty() {
                    id.push('/');
                }
                id.push_str(&name.to_string_lossy());
            }
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => return None,
        }
    }

    if id.is_empty() { None } else { Some(id) }
}

/// Document metadata and title, with a warning for every front matter field
/// that was named but cannot become what it promises.
///
/// The title is the front matter `title` when it is usable text, else the
/// first level-one heading text, else the file stem, else
/// [`FALLBACK_DOC_TITLE`]. The heading text is collected from the parsed
/// tree, so inline markup (`**bold**`, `` `code` ``, links) is stripped for
/// free and a `#` inside a fenced code block is never mistaken for a
/// heading. A front matter `title` that cannot become a title — an empty or
/// whitespace string, a list, a mapping — warns, and the heading decides.
/// Every other field degrades the same way: a rejected value is dropped and
/// named in a warning, never silently kept or guessed at.
pub struct ExtractedMeta {
    /// Document title: front matter, heading, file stem or `Untitled`.
    pub title: String,
    /// The metadata the front matter carried.
    pub metadata: DocMeta,
    /// One warning per rejected field, in field order.
    pub warnings: Vec<Diagnostic>,
}

/// Read [`ExtractedMeta`] out of `text`, naming `id` in every warning and
/// falling back to `path`'s file stem when no title speaks.
pub fn extract_metadata(text: &str, id: &str, path: &Path) -> ExtractedMeta {
    let found = crate::markdown::document_front_matter(text);
    let title = found.title.unwrap_or_else(|| fallback_title(path));

    let mut warnings = Vec::new();
    if found.title_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter title cannot be turned into text; \
             the heading or the file name decides"
        )));
    }
    if found.description_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter description cannot be turned into text; ignoring it"
        )));
    }
    if found.date_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter date is not an ISO 8601 date; ignoring it"
        )));
    }
    if found.author_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter author cannot be turned into text; ignoring it"
        )));
    }
    if found.tags_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter tags cannot be turned into a tag list; ignoring it"
        )));
    }
    if found.categories_rejected {
        warnings.push(Diagnostic::warning(format!(
            "'{id}': front matter categories cannot be turned into a category list; ignoring it"
        )));
    }

    ExtractedMeta {
        title,
        metadata: DocMeta {
            description: found.description,
            date: found.date,
            author: found.author,
            tags: found.tags,
            categories: found.categories,
        },
        warnings,
    }
}

/// File stem, or [`FALLBACK_DOC_TITLE`] when there is none.
fn fallback_title(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_string())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| FALLBACK_DOC_TITLE.to_string())
}

/// Whether a directory name is skipped unconditionally.
///
/// Every dot-directory (`.git`, `.cache`, `.obsidian`, …) is skipped, which
/// also covers `.git` explicitly; `node_modules` is skipped case-insensitively.
pub fn is_skipped_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || SKIPPED_DIR_NAMES
            .iter()
            .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

/// Pruning predicate handed to [`walkdir::WalkDir::filter_entry`].
///
/// The root is never pruned: its name says nothing about the site, and pruning
/// it would silently produce an empty scan.
fn keep_entry(entry: &DirEntry, out: &Path) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    if entry.file_type().is_dir() && entry.file_name().to_str().is_some_and(is_skipped_dir_name) {
        return false;
    }
    !is_same_or_descendant(&normalize(entry.path()), out)
}

/// Components of an `exclude` entry, or `None` when it can never match.
///
/// The entry is normalized like a configuration value (trimmed, `\` read as
/// `/`, a leading `./` and any trailing `/` dropped); entries that come out
/// empty or carry an empty, `.` or `..` component are ignored —
/// [`crate::config`] rejects those, so this only guards direct callers. The
/// components go through [`path_components`], so matching follows the same
/// platform case rules as every other path comparison in the crate.
fn directory_components(entry: &str) -> Option<Vec<String>> {
    let candidate = normalize_candidate(entry);
    let candidate = candidate.trim_end_matches('/');
    if candidate.is_empty()
        || candidate
            .split('/')
            .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return None;
    }
    Some(path_components(Path::new(candidate)))
}

/// Whether a walk entry is one of the excluded directories.
///
/// Only directories below the input root can match: the entry's path
/// relative to the root is compared component by component, in full, so an
/// entry `drafts` prunes `<input>/drafts` and not `<input>/guide/drafts`.
fn is_excluded(entry: &DirEntry, input: &Path, excludes: &[Vec<String>]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    let Ok(relative) = entry.path().strip_prefix(input) else {
        return false;
    };
    let components = path_components(relative);

    excludes
        .iter()
        .any(|excluded| excluded.len() == components.len() && *excluded == components)
}

/// Whether `path` equals `ancestor` or lives below it, comparing components.
fn is_same_or_descendant(path: &Path, ancestor: &Path) -> bool {
    let path = path_components(path);
    let ancestor = path_components(ancestor);

    ancestor.len() <= path.len()
        && ancestor
            .iter()
            .zip(&path)
            .all(|(left, right)| left == right)
}

/// Human-readable description of a walk failure, relative to the input root.
fn entry_error_message(error: &walkdir::Error, root: &Path) -> String {
    let path = error
        .path()
        .map(|path| document_id(root, path).unwrap_or_else(|| path.display().to_string()))
        .unwrap_or_else(|| root.display().to_string());

    match error.io_error() {
        Some(io) => format!("cannot read '{path}': {io}"),
        None => format!("cannot read '{path}': {error}"),
    }
}

/// `1 symbolic link` / `2 symbolic links`, so messages stay grammatical.
fn count_phrase(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write_file(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    fn site(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        for (relative, contents) in files {
            write_file(dir.path(), relative, contents);
        }
        dir
    }

    fn ids(report: &ScanReport) -> Vec<&str> {
        report.docs.iter().map(|doc| doc.id.as_str()).collect()
    }

    fn messages(report: &ScanReport) -> Vec<String> {
        report
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect()
    }

    #[test]
    fn recognises_markdown_extensions_case_insensitively() {
        for path in [
            "a.md",
            "a.MD",
            "a.MarkDown",
            "dir/b.markdown",
            "dir.with.dots/c.md",
        ] {
            assert!(
                is_markdown_path(Path::new(path)),
                "{path} should be a Markdown document"
            );
        }
    }

    #[test]
    fn ignores_other_extensions_and_missing_extensions() {
        for path in ["a.txt", "a.mdx", "a.md.bak", "README", "a.markdownx", ""] {
            assert!(
                !is_markdown_path(Path::new(path)),
                "{path} should not be a Markdown document"
            );
        }
    }

    #[test]
    fn document_id_uses_forward_slashes_without_cur_dir_prefix() {
        let root = Path::new("docs");
        let path = root.join("guide").join("intro.md");

        assert_eq!(document_id(root, &path).as_deref(), Some("guide/intro.md"));
        assert_eq!(
            document_id(root, &root.join(".").join("intro.md")).as_deref(),
            Some("intro.md")
        );
        assert_eq!(
            document_id(Path::new("."), Path::new("./guide/intro.md")).as_deref(),
            Some("guide/intro.md")
        );
    }

    #[cfg(windows)]
    #[test]
    fn document_id_accepts_backslash_separators() {
        let id = document_id(Path::new(r"docs"), Path::new(r"docs\guide\intro.md"));

        assert_eq!(id.as_deref(), Some("guide/intro.md"));
    }

    #[test]
    fn document_id_rejects_paths_outside_the_root() {
        assert_eq!(
            document_id(Path::new("docs"), Path::new("other/a.md")),
            None
        );
        assert_eq!(document_id(Path::new("docs"), Path::new("docs")), None);
    }

    /// The full [`ExtractedMeta`], with the id the scan would give the path.
    fn meta_of(text: &str, path: &Path) -> ExtractedMeta {
        extract_metadata(text, &id_of(path), path)
    }

    /// The title half of [`extract_metadata`], with the id the scan would
    /// give the path.
    fn title_of(text: &str, path: &Path) -> String {
        meta_of(text, path).title
    }

    /// The title warning of [`extract_metadata`], if there was one.
    fn title_warning_of(text: &str, path: &Path) -> Option<Diagnostic> {
        meta_of(text, path)
            .warnings
            .into_iter()
            .find(|diagnostic| diagnostic.message.contains("title"))
    }

    /// The document id the scan would give a test path.
    fn id_of(path: &Path) -> String {
        document_id(Path::new(""), path).unwrap_or_default()
    }

    #[test]
    fn title_uses_the_first_level_one_heading() {
        let path = Path::new("intro.md");
        assert_eq!(title_of("# Hello\n\nbody\n", path), "Hello");
        assert_eq!(title_of("intro\n\n# Later\n\n## Section\n", path), "Later");
        assert_eq!(
            title_of("## Section\n\n# Title\n", path),
            "Title",
            "a lower-level heading must not win"
        );
    }

    #[test]
    fn title_strips_inline_markup() {
        let path = Path::new("intro.md");

        assert_eq!(title_of("# **Bold** and `code`\n", path), "Bold and code");
        assert_eq!(title_of("# [Guide](guide.md) intro\n", path), "Guide intro");
        assert_eq!(title_of("# ~~Old~~ *new* title\n", path), "Old new title");
        assert_eq!(title_of("# Title <span>raw</span>\n", path), "Title raw");
    }

    #[test]
    fn title_ignores_headings_inside_code_blocks() {
        let path = Path::new("intro.md");
        let text = "```\n# Not a title\n```\n\n# Real title\n";

        assert_eq!(title_of(text, path), "Real title");
    }

    #[test]
    fn title_handles_setext_headings() {
        let path = Path::new("intro.md");

        assert_eq!(
            title_of("Setext title\n============\n", path),
            "Setext title"
        );
    }

    #[test]
    fn title_keeps_unicode_text() {
        let path = Path::new("intro.md");

        assert_eq!(title_of("# 第一章 概述\n", path), "第一章 概述");
        assert_eq!(title_of("# 中文**加粗**标题\n", path), "中文加粗标题");
    }

    #[test]
    fn title_falls_back_to_the_file_stem() {
        assert_eq!(
            title_of("no heading here\n", Path::new("guide/getting-started.md")),
            "getting-started"
        );
        assert_eq!(title_of("", Path::new("notes.markdown")), "notes");
        assert_eq!(
            title_of("#\n\nbody\n", Path::new("empty-heading.md")),
            "empty-heading",
            "an empty heading must not become the title"
        );
    }

    #[test]
    fn title_falls_back_to_untitled() {
        assert_eq!(title_of("no heading\n", Path::new("")), FALLBACK_DOC_TITLE);
    }

    #[test]
    fn title_prefers_the_front_matter_title() {
        let path = Path::new("intro.md");

        assert_eq!(
            title_of("---\ntitle: From the matter\n---\n\n# Heading\n", path),
            "From the matter"
        );
        assert_eq!(
            title_of("---\ntitle: Named\n---\n\nno heading\n", path),
            "Named",
            "the front matter names a document without a heading too"
        );
        assert_eq!(
            title_of("---\ntitle: \"  Spaced  \"\n---\n\n# Heading\n", path),
            "Spaced"
        );
        for (value, expected) in [
            ("123", "123"),
            ("1.5", "1.5"),
            ("true", "true"),
            ("!!str 42", "42"),
        ] {
            let text = format!("---\ntitle: {value}\n---\n\n# Heading\n");

            assert_eq!(title_of(&text, path), expected, "value: {value}");
            assert!(title_warning_of(&text, path).is_none(), "value: {value}");
        }
    }

    #[test]
    fn title_falls_back_silently_without_a_usable_title_value() {
        let path = Path::new("intro.md");

        for matter in [
            "encrypt: true",
            "other: value",
            "title: null",
            "title:",
            "- one\n- two",
            "title: [unclosed",
        ] {
            let text = format!("---\n{matter}\n---\n\n# Heading\n");

            assert_eq!(title_of(&text, path), "Heading", "matter: {matter}");
            assert!(title_warning_of(&text, path).is_none(), "matter: {matter}");
        }
    }

    #[test]
    fn an_unusable_front_matter_title_warns_and_falls_back() {
        let path = Path::new("intro.md");

        for value in ["\"\"", "\"   \"", "[a, b]", "{a: b}"] {
            let text = format!("---\ntitle: {value}\n---\n\n# Heading\n");

            assert_eq!(title_of(&text, path), "Heading", "value: {value}");
            assert_eq!(
                title_warning_of(&text, path)
                    .map(|warning| warning.to_string())
                    .as_deref(),
                Some(
                    "warning: 'intro.md': front matter title cannot be turned into text; \
                     the heading or the file name decides"
                ),
                "value: {value}"
            );
        }

        assert_eq!(
            title_of(
                "---\ntitle: [a, b]\n---\n\nno heading\n",
                Path::new("notes.md")
            ),
            "notes",
            "without a heading the file stem decides"
        );
    }

    #[test]
    fn documents_are_sorted_by_id_in_byte_order() {
        let dir = site(&[
            ("banana.md", "# Banana\n"),
            ("apple.md", "# Apple\n"),
            ("guide/z.md", "# Z\n"),
            ("guide/a.md", "# A\n"),
            ("Zebra.md", "# Zebra\n"),
        ]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(
            ids(&report),
            [
                "Zebra.md",
                "apple.md",
                "banana.md",
                "guide/a.md",
                "guide/z.md"
            ],
            "byte order puts uppercase before lowercase"
        );
    }

    #[test]
    fn skips_dot_directories_node_modules_and_git() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            (".git/config.md", "# Ignored\n"),
            (".obsidian/notes.md", "# Ignored\n"),
            ("node_modules/pkg/readme.md", "# Ignored\n"),
            ("guide/.drafts/wip.md", "# Ignored\n"),
        ]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
    }

    #[test]
    fn skips_the_output_directory() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("dist/index.md", "# Previous build\n"),
            ("dist/nested/old.md", "# Previous build\n"),
        ]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
    }

    #[test]
    fn output_directory_outside_the_input_is_harmless() {
        let dir = site(&[("keep.md", "# Keep\n")]);
        let elsewhere = tempfile::tempdir().expect("temp dir");
        let report = scan(dir.path(), elsewhere.path()).expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
    }

    #[test]
    fn excluded_directories_are_pruned_and_counted() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("drafts/wip.md", "# Wip\n"),
            ("drafts/deep/old.md", "# Old\n"),
            ("guide/drafts/note.md", "# Note\n"),
        ]);
        let report = scan_with(
            dir.path(),
            &dir.path().join("dist"),
            &["drafts".to_string()],
        )
        .expect("scan");

        assert_eq!(
            ids(&report),
            ["guide/drafts/note.md", "keep.md"],
            "an entry matches exactly the directory it names, not same-named ones below it"
        );
        assert_eq!(
            messages(&report),
            ["note: excluded 1 directory".to_string()]
        );
    }

    #[test]
    fn nested_exclude_entries_match_only_their_own_path() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("guide/drafts/note.md", "# Note\n"),
            ("archive/guide/drafts/note.md", "# Old note\n"),
        ]);
        let report = scan_with(
            dir.path(),
            &dir.path().join("dist"),
            &["guide/drafts".to_string()],
        )
        .expect("scan");

        assert_eq!(
            ids(&report),
            ["archive/guide/drafts/note.md", "keep.md"],
            "a nested entry prunes only the directory at that relative path"
        );
    }

    #[test]
    fn several_exclude_directories_are_counted_together() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("drafts/wip.md", "# Wip\n"),
            ("private/secret.md", "# Secret\n"),
        ]);
        let report = scan_with(
            dir.path(),
            &dir.path().join("dist"),
            &["drafts".to_string(), "private".to_string()],
        )
        .expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
        assert_eq!(
            messages(&report),
            ["note: excluded 2 directories".to_string()]
        );
    }

    #[test]
    fn exclude_entries_are_normalized_before_matching() {
        let dir = site(&[("keep.md", "# Keep\n"), ("drafts/wip.md", "# Wip\n")]);

        for entry in [r"drafts\", "./drafts/", " drafts "] {
            let report = scan_with(dir.path(), &dir.path().join("dist"), &[entry.to_string()])
                .expect("scan");

            assert_eq!(ids(&report), ["keep.md"], "entry: {entry}");
        }
    }

    #[test]
    fn excluded_directories_drop_their_non_markdown_files_too() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("drafts/wip.md", "# Wip\n"),
            ("drafts/scratch.txt", "text"),
        ]);
        let report = scan_with(
            dir.path(),
            &dir.path().join("dist"),
            &["drafts".to_string()],
        )
        .expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
        assert_eq!(report.ignored_files, 0, "pruned files are not counted");
        assert_eq!(
            messages(&report),
            ["note: excluded 1 directory".to_string()]
        );
    }

    #[test]
    fn unusable_exclude_entries_never_match() {
        let dir = site(&[("keep.md", "# Keep\n"), ("drafts/wip.md", "# Wip\n")]);

        for entry in ["..", "", "a//b"] {
            let report = scan_with(dir.path(), &dir.path().join("dist"), &[entry.to_string()])
                .expect("scan");

            assert_eq!(ids(&report), ["drafts/wip.md", "keep.md"], "entry: {entry}");
            assert!(messages(&report).is_empty(), "entry: {entry}");
        }
    }

    #[test]
    fn the_input_root_cannot_be_excluded() {
        // The configuration layer rejects such entries; a direct caller gets
        // a no-op rather than a silently empty scan.
        let dir = site(&[("keep.md", "# Keep\n")]);

        for entry in [".", "/", "//"] {
            let report = scan_with(dir.path(), &dir.path().join("dist"), &[entry.to_string()])
                .expect("scan");

            assert_eq!(ids(&report), ["keep.md"], "entry: {entry}");
        }
    }

    #[test]
    fn non_utf8_documents_become_warnings() {
        let dir = site(&[("good.md", "# Good\n")]);
        fs::write(dir.path().join("latin1.md"), [0x23, 0x20, 0xff, 0xfe]).expect("write fixture");

        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(ids(&report), ["good.md"]);
        assert_eq!(report.warning_count(), 1);
        assert!(
            messages(&report).iter().any(|message| message
                .starts_with("warning: skipped 'latin1.md'")
                && message.contains("not valid UTF-8")),
            "unexpected diagnostics: {:?}",
            messages(&report)
        );
    }

    #[test]
    fn counts_ignored_non_markdown_files() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            ("image.png", "png"),
            ("notes.txt", "text"),
        ]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(report.ignored_files, 2);
        assert_eq!(
            messages(&report),
            ["note: ignored 2 non-markdown files".to_string()]
        );
        assert!(!report.has_warnings(), "ignored files are not warnings");
    }

    #[test]
    fn the_root_configuration_file_is_not_an_ignored_file() {
        let dir = site(&[
            ("keep.md", "# Keep\n"),
            (".wikicc.json", "{}"),
            ("nested/.wikicc.json", "{}"),
        ]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(ids(&report), ["keep.md"]);
        assert_eq!(
            report.ignored_files, 1,
            "only the copy in a subfolder counts"
        );
        assert_eq!(
            messages(&report),
            ["note: ignored 1 non-markdown file".to_string()]
        );
    }

    #[test]
    fn empty_folder_warns_but_does_not_fail() {
        let dir = tempfile::tempdir().expect("temp dir");
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert!(report.docs.is_empty());
        assert_eq!(
            messages(&report),
            [format!("warning: {NO_MARKDOWN_MESSAGE}")]
        );
        assert!(report.has_warnings());
    }

    #[test]
    fn diagnostics_are_deterministic() {
        let dir = site(&[
            ("b.md", "# B\n"),
            ("a.md", "no heading\n"),
            ("image.png", "png"),
            ("nested/c.md", "# C\n"),
        ]);
        let first = scan(dir.path(), &dir.path().join("dist")).expect("scan");
        let second = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(first, second);
    }

    #[test]
    fn documents_keep_their_raw_text_and_path() {
        let dir = site(&[("guide/intro.md", "# Intro\n\nBody\n")]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");
        let doc = &report.docs[0];

        assert_eq!(doc.id, "guide/intro.md");
        assert_eq!(doc.title, "Intro");
        assert_eq!(doc.text, "# Intro\n\nBody\n");
        assert_eq!(doc.path, dir.path().join("guide").join("intro.md"));
    }

    #[test]
    fn metadata_extraction_carries_the_front_matter_fields() {
        let path = Path::new("intro.md");
        let meta = meta_of(
            "---\ndescription: A guide\ndate: 2026-01-02T15:04\nauthor: 王五\n\
             tags: [rust, \"#guide\"]\n---\n\n# Intro\n",
            path,
        );

        assert_eq!(meta.title, "Intro");
        assert_eq!(meta.metadata.description.as_deref(), Some("A guide"));
        assert_eq!(meta.metadata.date.as_deref(), Some("2026-01-02T15:04"));
        assert_eq!(meta.metadata.author.as_deref(), Some("王五"));
        assert_eq!(meta.metadata.tags, ["rust", "guide"]);
        assert!(meta.warnings.is_empty());
    }

    #[test]
    fn metadata_extraction_warns_once_per_rejected_field() {
        let path = Path::new("intro.md");
        let meta = meta_of(
            "---\ndescription: [a]\ndate: yesterday\nauthor: {x: 1}\ntags: {a: b}\n---\n\n# Intro\n",
            path,
        );

        assert_eq!(meta.metadata, DocMeta::default());
        assert_eq!(meta.warnings.len(), 4);
        for warning in &meta.warnings {
            assert!(
                warning.message.starts_with("'intro.md': front matter "),
                "unexpected message: {}",
                warning.message
            );
            assert_eq!(warning.severity, Severity::Warning);
        }
        assert!(
            meta.warnings
                .iter()
                .any(|warning| warning.message.contains("date is not an ISO 8601 date")),
            "unexpected messages: {:?}",
            meta.warnings
        );
    }

    #[test]
    fn metadata_travels_with_the_scanned_documents() {
        let dir = site(&[(
            "intro.md",
            "---\ntitle: Intro\ndescription: A guide\ndate: 2026-01-02\nauthor: 王五\n\
             tags: [rust, go]\n---\n\n# Intro\n",
        )]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");
        let doc = &report.docs[0];

        assert_eq!(doc.title, "Intro");
        assert_eq!(doc.metadata.description.as_deref(), Some("A guide"));
        assert_eq!(doc.metadata.date.as_deref(), Some("2026-01-02"));
        assert_eq!(doc.metadata.author.as_deref(), Some("王五"));
        assert_eq!(doc.metadata.tags, ["rust", "go"]);
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn a_rejected_metadata_field_becomes_a_scan_warning() {
        let dir = site(&[(
            "intro.md",
            "---\ndescription: [a]\ndate: yesterday\nauthor: {x: 1}\ntags: {a: b}\n---\n\n# Intro\n",
        )]);
        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(report.docs[0].metadata, DocMeta::default());
        assert_eq!(report.warning_count(), 4);
        assert!(
            messages(&report)
                .iter()
                .all(|message| message.contains("'intro.md'")),
            "unexpected diagnostics: {:?}",
            messages(&report)
        );
    }

    #[test]
    fn missing_input_directory_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("nope");

        let error = scan(&missing, &dir.path().join("dist")).expect_err("scan should fail");

        assert!(
            error.to_string().contains("cannot read"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn diagnostic_display_prefixes_the_severity() {
        assert_eq!(Diagnostic::note("hi").to_string(), "note: hi");
        assert_eq!(Diagnostic::warning("hi").to_string(), "warning: hi");
        assert_eq!(Severity::Note.as_str(), "note");
        assert_eq!(Severity::Warning.as_str(), "warning");
    }

    #[cfg(unix)]
    fn create_file_symlink(original: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(original, link)
    }

    #[cfg(windows)]
    fn create_file_symlink(original: &Path, link: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_file(original, link)
    }

    #[test]
    fn symbolic_links_are_not_followed() {
        let dir = site(&[("real.md", "# Real\n")]);
        let link = dir.path().join("linked.md");

        if create_file_symlink(&dir.path().join("real.md"), &link).is_err() {
            // Creating symlinks needs extra privileges on Windows.
            return;
        }

        let report = scan(dir.path(), &dir.path().join("dist")).expect("scan");

        assert_eq!(ids(&report), ["real.md"]);
        assert_eq!(
            messages(&report),
            ["note: skipped 1 symbolic link (not followed)".to_string()]
        );
    }

    #[test]
    fn skipped_directory_names_cover_dot_directories_and_node_modules() {
        assert!(is_skipped_dir_name(".git"));
        assert!(is_skipped_dir_name(".cache"));
        assert!(is_skipped_dir_name("node_modules"));
        assert!(is_skipped_dir_name("NODE_MODULES"));
        assert!(!is_skipped_dir_name("guide"));
        assert!(!is_skipped_dir_name("node_modules_old"));
    }
}
