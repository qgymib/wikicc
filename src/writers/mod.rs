//! Write stage: turn the rendered output into the artifact of the selected
//! format.
//!
//! This is the `write` stage described in `docs/design.md`. The render stage
//! hands over output in which every local resource is addressed by the opaque
//! placeholder [`crate::ASSET_PLACEHOLDER_PREFIX`]`<hash>`. A writer replaces
//! those placeholders with the addressing form of its own format and produces
//! the complete artifact **in memory** as an [`Artifact`]:
//!
//! - `single-html` → `data:<mime>;base64,…` inside one `index.html`;
//! - `html-dir` → `assets/<hash>.<ext>` next to `index.html`;
//! - `pages` → the shell page, one `pages/<id>.json` chunk per document,
//!   the search corpus file and `assets/<hash>.<ext>`, all addressed relative
//!   to `index.html`.
//!
//! Addressing is the only thing the formats differ in, so the writers stay
//! thin and never duplicate rendering. What happens to the artifact next is
//! the sink's job, not the writer's: [`write_site`] hands it to the disk sink
//! ([`write_artifact`]), while the `--serve` mode hands it to the in-memory
//! store the HTTP server answers from ([`crate::serve::MemoryStore`]).
//!
//! The placeholders only ever appear inside JSON — the payload that sits in
//! the `<script type="application/json">` element, and the chunk files of the
//! pages format. Every substitution value is a data URI or a relative
//! path, none of which contains a quote, a backslash or a control character,
//! so replacing them keeps the JSON valid.
//!
//! Determinism: the artifacts are the rendered output with a deterministic
//! substitution applied, [`crate::assets::AssetTable`] iterates in hash order,
//! the chunks follow scan order, and nothing here reads the clock or the
//! environment. Two builds of the same input therefore produce byte-identical
//! artifacts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::assets::{ASSET_PLACEHOLDER_PREFIX, Asset, AssetTable, HASH_HEX_LEN};
use crate::error::{Error, Result};
use crate::options::OutputFormat;
use crate::render::RenderedOutput;
use crate::site::SiteBuild;

pub mod html_dir;
pub mod pages;
pub mod single_html;

pub use html_dir::HtmlDirWriter;
pub use pages::PagesWriter;
pub use single_html::{SingleHtmlWriter, data_uri};

/// Name of the HTML artifact, used by `single-html` and `html-dir`.
pub const HTML_FILE_NAME: &str = "index.html";

/// Directory that holds the assets of the `html-dir` format.
///
/// The directory sits next to [`HTML_FILE_NAME`], so every asset is addressed
/// by a path that is relative to the page itself and survives moving or
/// copying the whole output directory.
pub const ASSETS_DIR_NAME: &str = "assets";

/// File name of `asset` inside [`ASSETS_DIR_NAME`]: `<hash>.<ext>`.
///
/// The hash is content-addressed (so identical bytes always produce the same
/// name and duplicates collapse) and the extension comes from
/// [`crate::assets::asset_extension`], which only ever emits `[a-z0-9]+`. Both
/// halves are therefore safe in a URL without percent-encoding.
pub fn asset_file_name(asset: &Asset) -> String {
    format!("{}.{}", asset.hash, asset.extension)
}

/// Address of `asset` as written into `index.html`: `assets/<hash>.<ext>`.
///
/// The separator is a literal `'/'` on purpose: this is a URL, not a file
/// system path, and `Path::display` would emit `\` on Windows. The on-disk
/// path is built separately with `out.join(ASSETS_DIR_NAME)`.
pub fn asset_relative_path(asset: &Asset) -> String {
    format!("{ASSETS_DIR_NAME}/{}", asset_file_name(asset))
}

/// File names that mark a directory as a previous `wikicc` build.
///
/// Used by [`prepare_output_dir`] to decide whether an existing directory may be
/// emptied without `--force`: the default `<input>/dist` always carries one of
/// these after the first build, so rebuilding stays frictionless, while an
/// unrelated directory the user pointed `--out` at is left untouched.
///
/// Only the artifacts the current writers emit are listed, so a directory that
/// holds nothing but a retired artifact (for example an `index.mhtml` left by an
/// older version) is refused like any other foreign directory and needs
/// `--force`.
pub const BUILD_MARKERS: [&str; 1] = [HTML_FILE_NAME];

/// What one write produced, for the summary line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteReport {
    /// Number of files written into the output directory.
    pub files: usize,
    /// Total size of those files, in bytes.
    pub bytes: u64,
    /// Number of unique assets the artifact carries.
    ///
    /// `single-html` inlines them as data URIs and `html-dir` writes one file
    /// each; either way this is the number of distinct resources, not the
    /// number of placeholder occurrences: a logo used from three documents is
    /// one asset.
    pub assets: usize,
}

/// The complete output of one write stage, held in memory.
///
/// The keys are artifact paths exactly as a URL addresses them: relative to
/// the page, with literal `'/'` separators (`index.html`, `assets/<hash>.<ext>`,
/// `pages/<id>.json`, `search.json`). This is the same shape the disk sink
/// writes and the in-memory serve store indexes, so the writers never learn
/// where their output goes.
///
/// The map is a [`BTreeMap`], so the iteration order is the lexicographic key
/// order and entirely determined by the content — no discovery-order leak can
/// reach the artifact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Artifact {
    files: BTreeMap<String, Vec<u8>>,
    /// Number of unique resources the artifact addresses, as the writer that
    /// produced it counted them: `single-html` inlines its assets as data
    /// URIs (no `assets/` entries exist to count), the other two store one
    /// file each — either way it is the number of distinct resources, not the
    /// number of placeholder occurrences.
    assets: usize,
}

impl Artifact {
    /// An empty artifact.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record how many unique resources the artifact addresses.
    pub fn set_asset_count(&mut self, count: usize) {
        self.assets = count;
    }

    /// Put `bytes` at `path`, replacing anything already there.
    ///
    /// The path is a URL path, never a host path: build it with `'/'`.
    pub fn insert(&mut self, path: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        self.files.insert(path.into(), bytes.into());
    }

    /// The bytes at `path`, or `None` when the artifact does not carry it.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Number of files the artifact carries.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the artifact carries no file at all.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Every `(path, bytes)` pair, in lexicographic path order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.as_str(), &bytes[..]))
    }

    /// Sum of the byte sizes of every file.
    pub fn total_bytes(&self) -> u64 {
        self.files.values().map(|bytes| bytes.len() as u64).sum()
    }

    /// Number of files the artifact stores in [`ASSETS_DIR_NAME`].
    pub fn asset_count(&self) -> usize {
        let prefix = format!("{ASSETS_DIR_NAME}/");
        self.files
            .keys()
            .filter(|path| path.starts_with(&prefix))
            .count()
    }

    /// The [`WriteReport`] this artifact produces under either sink.
    pub fn report(&self) -> WriteReport {
        WriteReport {
            files: self.len(),
            bytes: self.total_bytes(),
            assets: self.assets,
        }
    }

    /// Consume the artifact into the map the serve store indexes.
    pub fn into_map(self) -> BTreeMap<String, Vec<u8>> {
        self.files
    }
}

/// One output format's writer.
///
/// Implementations receive the whole [`SiteBuild`] rather than just the
/// [`crate::site::SiteBundle`], because the payload deliberately carries no
/// asset bytes and every writer has to address them somehow.
pub trait SiteWriter {
    /// Format this writer produces.
    fn format(&self) -> OutputFormat;

    /// Produce the artifact of [`SiteWriter::format`] in memory.
    ///
    /// `rendered` is always the render of [`SiteWriter::format`]: the pipeline
    /// pairs them, so any other variant is an internal contract break and an
    /// implementation fails rather than producing a mixed artifact. The
    /// returned artifact is complete — a sink that receives it writes it whole
    /// or serves it whole, so an expansion failure can never leave a partial
    /// output behind anywhere.
    fn emit(&self, build: &SiteBuild, rendered: &RenderedOutput) -> Result<Artifact>;
}

/// Writer for `format`.
///
/// Every [`OutputFormat`] has a writer, so this cannot fail; the signature is
/// infallible on purpose, because a `Result` here would only ever carry a
/// "not implemented yet" branch that no caller can act on.
pub fn writer_for(format: OutputFormat) -> &'static dyn SiteWriter {
    static SINGLE_HTML: SingleHtmlWriter = SingleHtmlWriter;
    static HTML_DIR: HtmlDirWriter = HtmlDirWriter;
    static PAGES: PagesWriter = PagesWriter;

    match format {
        OutputFormat::SingleHtml => &SINGLE_HTML,
        OutputFormat::HtmlDir => &HTML_DIR,
        OutputFormat::Pages => &PAGES,
    }
}

/// Write `rendered` into `out` in `format`.
///
/// This is the disk sink: the writer produces the artifact in memory
/// ([`SiteWriter::emit`]) and [`write_artifact`] puts it on the disk. `force`
/// only relaxes the cleanup rule of [`prepare_output_dir`]; the guards
/// that keep the output directory away from the input tree live in
/// [`crate::options::Options::validate`].
pub fn write_site(
    format: OutputFormat,
    build: &SiteBuild,
    rendered: &RenderedOutput,
    out: &Path,
    force: bool,
) -> Result<WriteReport> {
    let artifact = writer_for(format).emit(build, rendered)?;
    write_artifact(&artifact, out, force)
}

/// The disk sink: put a complete [`Artifact`] into the already-guarded `out`.
///
/// Directory creation and cleanup are [`prepare_output_dir`]'s job, so this
/// may assume `out` exists and is empty. The files are written in the
/// artifact's lexicographic path order with one deliberate exception:
/// `index.html` is written last, because a page that appears mid-write would
/// reference sibling files that are not on disk yet — `index.html` appearing
/// means the build finished writing everything else.
pub fn write_artifact(artifact: &Artifact, out: &Path, force: bool) -> Result<WriteReport> {
    prepare_output_dir(out, force)?;

    for (path, bytes) in artifact.iter().filter(|(path, _)| *path != HTML_FILE_NAME) {
        write_entry(out, path, bytes)?;
    }
    if let Some(bytes) = artifact.get(HTML_FILE_NAME) {
        write_entry(out, HTML_FILE_NAME, bytes)?;
    }

    Ok(artifact.report())
}

/// Write one artifact entry to `out/path`, creating the parent directories.
fn write_entry(out: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    let target = url_path_to_host(out, path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| io_error("create the output directory", parent, error))?;
    }
    std::fs::write(&target, bytes).map_err(|error| io_error("write the artifact", &target, error))
}

/// The host path of an artifact `path` (a `'/'`-separated URL path) inside `out`.
///
/// The path is split on the literal separator instead of being passed to
/// `Path::join` as one string, so the path is built from real components and
/// never depends on how the host filesystem treats `/` inside a segment.
fn url_path_to_host(out: &Path, path: &str) -> PathBuf {
    let mut target = out.to_path_buf();
    for part in path.split('/') {
        target.push(part);
    }
    target
}

/// Create `out` and make sure it is empty.
///
/// Rules, in order:
///
/// - a missing directory is created;
/// - an existing empty directory is used as it is;
/// - an existing directory that holds a [`BUILD_MARKERS`] entry is a previous
///   build and its contents are removed;
/// - any other non-empty directory is refused unless `force` is set, because
///   `--out` can point anywhere and wiping an unrelated directory is real data
///   loss;
/// - a path that exists but is not a directory is an error.
///
/// Only entries *inside* `out` are removed; the directory itself and everything
/// above it are left alone. Symbolic links are removed as links, never followed.
pub fn prepare_output_dir(out: &Path, force: bool) -> Result<()> {
    let metadata = match std::fs::metadata(out) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return std::fs::create_dir_all(out)
                .map_err(|error| io_error("create the output directory", out, error));
        }
        Err(error) => return Err(io_error("inspect the output directory", out, error)),
    };

    if !metadata.is_dir() {
        return Err(Error::InvalidInput(format!(
            "output path is not a directory: {}",
            out.display()
        )));
    }

    let entries = read_entries(out)?;
    if entries.is_empty() {
        return Ok(());
    }

    if !force && !entries.iter().any(|entry| is_build_marker(entry)) {
        return Err(Error::InvalidInput(format!(
            "output directory is not empty and does not look like a previous wikicc build: {} \
             (use --force to overwrite)",
            out.display()
        )));
    }

    for entry in entries {
        remove_entry(&entry)?;
    }

    Ok(())
}

/// Replace every asset placeholder in `html`.
///
/// `address` appends the format-specific address of one asset to the output
/// buffer, which is why it takes the destination `String` instead of returning
/// one: a single-page build can hand it a reusable encoding buffer.
///
/// The scan is a single left-to-right pass over `html`, so the cost is
/// O(page + inlined bytes) and only one output buffer is allocated. Calling
/// `String::replace` once per asset instead would copy the whole page once per
/// asset, which is the difference between ~5 MB and ~5 MB × N of peak memory.
///
/// A prefix followed by fewer than [`HASH_HEX_LEN`] hexadecimal characters is
/// ordinary document text — a document may describe the placeholder format
/// itself — and is left in place. A placeholder whose hash is absent from
/// `assets` is an error: the page then references a resource the build never
/// registered, and shipping it would publish a dead `wikicc-asset:` reference.
///
/// Returns the expanded page and the number of placeholders replaced.
pub fn expand_placeholders(
    html: &str,
    assets: &AssetTable,
    mut address: impl FnMut(&Asset, &mut String) -> Result<()>,
) -> Result<(String, usize)> {
    let mut expanded = String::with_capacity(html.len());
    let mut cursor = 0;
    let mut replacements = 0;

    for (start, _) in html.match_indices(ASSET_PLACEHOLDER_PREFIX) {
        // A previous hash can never swallow a later prefix, but slicing below
        // panics on a reversed range, so the guard keeps the invariant explicit.
        if start < cursor {
            continue;
        }

        let hash_start = start + ASSET_PLACEHOLDER_PREFIX.len();
        let Some(hash) = hash_at(html, hash_start) else {
            // The render stage always emits a full hash, so a short run is
            // document text (for example an inline code span that names the
            // format); keep it verbatim and look at the next occurrence.
            continue;
        };
        let asset = assets.get(hash).ok_or_else(|| {
            Error::Write(format!(
                "unknown asset placeholder '{ASSET_PLACEHOLDER_PREFIX}{hash}' in the rendered page"
            ))
        })?;

        expanded.push_str(&html[cursor..start]);
        address(asset, &mut expanded)?;
        cursor = hash_start + hash.len();
        replacements += 1;
    }

    expanded.push_str(&html[cursor..]);

    Ok((expanded, replacements))
}

/// Hash that follows a placeholder prefix, or `None` when the text after the
/// prefix is not a full [`HASH_HEX_LEN`]-character hexadecimal hash.
///
/// The render stage only ever emits the complete hash that
/// [`crate::assets::asset_hash`] produces, so a shorter run is ordinary
/// document text — a document may discuss the placeholder format itself — and
/// is reported as absent instead of as an error.
fn hash_at(html: &str, start: usize) -> Option<&str> {
    let rest = &html[start..];
    let available = rest
        .bytes()
        .take_while(u8::is_ascii_hexdigit)
        .count()
        .min(HASH_HEX_LEN);

    if available < HASH_HEX_LEN {
        return None;
    }

    Some(&rest[..HASH_HEX_LEN])
}

/// Hashes of every complete asset placeholder in `html`, in occurrence order.
///
/// This is the scan half of [`expand_placeholders`]: the same prefix-plus-hash
/// rule decides what counts, and the same cursor guard keeps a match that
/// starts inside an already reported placeholder from being seen again, so
/// what a collector gathers is exactly what an expansion would replace. A
/// truncated hash is ordinary document text and contributes nothing.
///
/// The sealing pass uses this to find the assets the public documents still
/// address after the sealed ones have been emptied.
pub fn placeholder_hashes(html: &str) -> Vec<&str> {
    let mut hashes = Vec::new();
    let mut cursor = 0;

    for (start, _) in html.match_indices(ASSET_PLACEHOLDER_PREFIX) {
        // Mirrors `expand_placeholders`: a prefix that ends inside an already
        // reported placeholder is skipped, so both passes stay in step.
        if start < cursor {
            continue;
        }

        let Some(hash) = hash_at(html, start + ASSET_PLACEHOLDER_PREFIX.len()) else {
            continue;
        };

        hashes.push(hash);
        cursor = start + ASSET_PLACEHOLDER_PREFIX.len() + hash.len();
    }

    hashes
}

/// Entries directly inside `dir`, sorted by path so removal is deterministic.
fn read_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| io_error("read the output directory", dir, error))?;
    let mut paths: Vec<PathBuf> = Vec::new();

    for entry in entries {
        let entry = entry.map_err(|error| io_error("read the output directory", dir, error))?;
        paths.push(entry.path());
    }

    paths.sort();
    Ok(paths)
}

/// Whether `path` is one of the [`BUILD_MARKERS`].
fn is_build_marker(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| BUILD_MARKERS.contains(&name))
}

/// Remove one directory entry, without following symbolic links.
fn remove_entry(path: &Path) -> Result<()> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| io_error("inspect", path, error))?;

    if metadata.is_dir() {
        std::fs::remove_dir_all(path).map_err(|error| io_error("remove", path, error))
    } else {
        std::fs::remove_file(path).map_err(|error| io_error("remove", path, error))
    }
}

/// I/O failure with the path that caused it, so the message is actionable.
fn io_error(action: &str, path: &Path, error: std::io::Error) -> Error {
    Error::Write(format!("{action} {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// Table holding `content` under the name `name`.
    fn table_with(name: &str, content: &[u8]) -> (AssetTable, String) {
        let mut table = AssetTable::new();
        let hash = table.insert_bytes(Path::new(name), content.to_vec());
        (table, hash)
    }

    /// Addresser that marks every substitution, so the pass can be observed
    /// without involving a real format.
    fn mark(asset: &Asset, out: &mut String) -> Result<()> {
        out.push_str(&format!("<{}>", asset.hash));
        Ok(())
    }

    #[test]
    fn every_placeholder_occurrence_is_replaced() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        let html = format!("a wikicc-asset:{hash} b wikicc-asset:{hash} c", hash = hash);

        let (expanded, replacements) = expand_placeholders(&html, &table, mark).expect("expand");

        assert_eq!(expanded, format!("a <{hash}> b <{hash}> c"));
        assert_eq!(replacements, 2);
    }

    #[test]
    fn a_page_without_placeholders_is_returned_unchanged() {
        let (table, _) = table_with("logo.svg", b"<svg/>");
        let html = "<p>no assets here</p>";

        let (expanded, replacements) = expand_placeholders(html, &table, mark).expect("expand");

        assert_eq!(expanded, html);
        assert_eq!(replacements, 0);
    }

    #[test]
    fn a_placeholder_at_the_very_end_is_replaced() {
        let (table, hash) = table_with("a.png", b"png");
        let html = format!("wikicc-asset:{hash}");

        let (expanded, _) = expand_placeholders(&html, &table, mark).expect("expand");

        assert_eq!(expanded, format!("<{hash}>"));
    }

    #[test]
    fn an_unknown_hash_is_an_error() {
        let (table, _) = table_with("logo.svg", b"<svg/>");
        let html = "wikicc-asset:0000000000000000";

        let error = expand_placeholders(html, &table, mark).expect_err("unknown asset");

        assert!(
            error
                .to_string()
                .contains("unknown asset placeholder 'wikicc-asset:0000000000000000'"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn a_truncated_hash_is_ordinary_text_and_survives_verbatim() {
        let (table, _) = table_with("logo.svg", b"<svg/>");

        for html in ["wikicc-asset:", "wikicc-asset:abc", "wikicc-asset:zzzz"] {
            let (expanded, replacements) =
                expand_placeholders(html, &table, mark).expect("a short run is not a placeholder");

            assert_eq!(expanded, html, "verbatim for {html}");
            assert_eq!(replacements, 0, "nothing replaced for {html}");
        }
    }

    #[test]
    fn an_inline_code_mention_of_the_format_survives_verbatim() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        // What the inline code span `wikicc-asset:<hash>` turns into after
        // HTML escaping: a document may describe the placeholder format itself
        // (`docs/design.md` does), and the mention must survive while a real
        // placeholder next to it still expands.
        let html = format!(
            "see <code>wikicc-asset:&lt;hash&gt;</code> and <img src=\"wikicc-asset:{hash}\">"
        );

        let (expanded, replacements) = expand_placeholders(&html, &table, mark).expect("expand");

        assert_eq!(
            expanded,
            format!("see <code>wikicc-asset:&lt;hash&gt;</code> and <img src=\"<{hash}>\">")
        );
        assert_eq!(replacements, 1);
    }

    #[test]
    fn a_failing_addresser_aborts_the_expansion() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        let html = format!("wikicc-asset:{hash}");

        let error = expand_placeholders(&html, &table, |_, _| {
            Err(Error::Write("cannot encode".to_string()))
        })
        .expect_err("addresser failure");

        assert!(error.to_string().contains("cannot encode"));
    }

    #[test]
    fn the_addresser_receives_the_registered_asset() {
        let (table, hash) = table_with("logo.SVG", b"<svg/>");
        let html = format!("wikicc-asset:{hash}");

        let (_, replacements) = expand_placeholders(&html, &table, |asset, out| {
            out.push_str(&asset.mime);
            assert_eq!(asset.extension, "svg");
            Ok(())
        })
        .expect("expand");

        assert_eq!(replacements, 1);
    }

    #[test]
    fn placeholder_hashes_reports_every_complete_placeholder() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        let html = format!("a wikicc-asset:{hash} b wikicc-asset:{hash} c");

        let hashes = placeholder_hashes(&html);

        assert_eq!(hashes, [hash.as_str(), hash.as_str()]);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn placeholder_hashes_skips_truncated_and_absent_mentions() {
        let (_table, _) = table_with("logo.svg", b"<svg/>");

        for html in [
            "wikicc-asset:",
            "wikicc-asset:abc",
            "wikicc-asset:zzzz",
            "no placeholders here",
        ] {
            assert!(
                placeholder_hashes(html).is_empty(),
                "{html} contributes no hash"
            );
        }
    }

    #[test]
    fn placeholder_hashes_sees_exactly_what_the_expansion_replaces() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        let html = format!(
            "see <code>wikicc-asset:&lt;hash&gt;</code> and <img src=\"wikicc-asset:{hash}\">"
        );

        let hashes = placeholder_hashes(&html);
        let (_, replacements) = expand_placeholders(&html, &table, mark).expect("expand");

        assert_eq!(hashes, [hash.as_str()]);
        assert_eq!(hashes.len(), replacements);
    }

    #[test]
    fn a_missing_output_directory_is_created() {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().join("nested").join("dist");

        prepare_output_dir(&out, false).expect("prepare");

        assert!(out.is_dir());
    }

    #[test]
    fn an_empty_output_directory_is_kept() {
        let dir = tempfile::tempdir().expect("temp dir");

        prepare_output_dir(dir.path(), false).expect("prepare");

        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
    }

    #[test]
    fn a_previous_build_is_emptied_without_force() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join(HTML_FILE_NAME), "<!DOCTYPE html>").expect("write marker");
        fs::create_dir(dir.path().join("assets")).expect("create assets");
        fs::write(dir.path().join("assets").join("a.svg"), "<svg/>").expect("write asset");

        prepare_output_dir(dir.path(), false).expect("prepare");

        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
        assert!(dir.path().is_dir(), "the directory itself must survive");
    }

    #[test]
    fn a_directory_holding_only_a_retired_artifact_is_refused_without_force() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("index.mhtml"), "MIME-Version: 1.0").expect("write marker");

        let error = prepare_output_dir(dir.path(), false).expect_err("retired artifact");

        assert!(
            error.to_string().contains("use --force to overwrite"),
            "unexpected message: {error}"
        );
        assert!(
            dir.path().join("index.mhtml").is_file(),
            "nothing may be removed"
        );
    }

    #[test]
    fn a_foreign_directory_is_refused_without_force() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("keep.txt"), "keep").expect("write file");

        let error = prepare_output_dir(dir.path(), false).expect_err("foreign directory");

        assert!(
            error.to_string().contains("use --force to overwrite"),
            "unexpected message: {error}"
        );
        assert!(
            error
                .to_string()
                .contains("does not look like a previous wikicc build"),
            "unexpected message: {error}"
        );
        assert!(
            dir.path().join("keep.txt").is_file(),
            "nothing may be removed"
        );
    }

    #[test]
    fn a_foreign_directory_is_emptied_with_force() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("keep.txt"), "keep").expect("write file");

        prepare_output_dir(dir.path(), true).expect("prepare");

        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
    }

    #[test]
    fn an_output_path_that_is_a_file_is_rejected() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("out");
        fs::write(&file, "not a directory").expect("write file");

        let error = prepare_output_dir(&file, true).expect_err("file as output");

        assert!(
            error.to_string().contains("output path is not a directory"),
            "unexpected message: {error}"
        );
        assert!(file.is_file(), "the file must not be touched");
    }

    #[test]
    fn every_format_resolves_to_its_own_writer() {
        for format in OutputFormat::ALL {
            assert_eq!(
                writer_for(format).format(),
                format,
                "{} must resolve to the writer that declares it",
                format.as_str()
            );
        }
    }

    #[test]
    fn asset_file_names_are_the_hash_plus_the_extension() {
        let (table, hash) = table_with("Logo.SVG", b"<svg/>");
        let asset = table.get(&hash).expect("asset");

        assert_eq!(asset_file_name(asset), format!("{hash}.svg"));
    }

    #[test]
    fn asset_addresses_are_relative_to_the_page_and_use_forward_slashes() {
        let (table, hash) = table_with("logo.svg", b"<svg/>");
        let asset = table.get(&hash).expect("asset");

        let address = asset_relative_path(asset);

        assert_eq!(address, format!("assets/{hash}.svg"));
        assert!(
            !address.contains('\\'),
            "an HTML address must never carry a Windows separator: {address}"
        );
    }

    #[test]
    fn assets_without_a_usable_extension_get_a_name_from_their_content() {
        let (table, hash) = table_with("README", b"text");
        let asset = table.get(&hash).expect("asset");

        assert_eq!(
            asset_file_name(asset),
            format!("{hash}.txt"),
            "text the name could not type is stored with the extension its MIME maps to"
        );

        let (table, hash) = table_with("payload", &[0u8, 1, 2]);
        let asset = table.get(&hash).expect("asset");

        assert_eq!(
            asset_file_name(asset),
            format!("{hash}.bin"),
            "binary the name could not type keeps the fallback extension"
        );
    }

    #[test]
    fn write_report_defaults_to_zero() {
        assert_eq!(
            WriteReport::default(),
            WriteReport {
                files: 0,
                bytes: 0,
                assets: 0
            }
        );
    }
}
