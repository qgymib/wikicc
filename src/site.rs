//! Site bundle assembly: the deterministic payload the front end consumes.
//!
//! This is the `assemble` stage described in `docs/design.md`. It folds the outputs of the
//! previous stages into one serialisable [`SiteBundle`]:
//!
//! - [`DocModel`] per document: id, title, rewritten HTML, chapter outline and
//!   the plain text used by the search index;
//! - [`Edge`] per resolved internal link, deduplicated, self-loops dropped and
//!   sorted by `(from, to)`;
//! - [`TagEntry`] per front matter tag, sorted by name, each listing the
//!   documents that declare it in id order;
//! - [`Stats`]: how many documents and unique assets the site has, and how many
//!   bytes the assets occupy.
//!
//! Determinism is a hard requirement (two builds of the same input must be
//! byte-identical), so documents keep scan order, edges live in a
//! [`BTreeSet`] while they are collected, every collection is a `Vec` or a
//! `BTreeMap` underneath, and nothing in the payload depends on the clock, the
//! host locale or the file system order.
//!
//! The bundle never carries asset bytes: the HTML references each resource by
//! the opaque placeholder [`crate::ASSET_PLACEHOLDER_PREFIX`]`<hash>`, and the
//! writers turn that into a `data:` URI or an `assets/…` path. [`SiteBuild`]
//! therefore returns the [`AssetTable`] alongside the payload.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::assets::{ASSET_PLACEHOLDER_PREFIX, AssetTable};
use crate::markdown::sections::Block;
use crate::markdown::toc::TocEntry;
use crate::markdown::{LinkContext, render_document_with, sections_of};
use crate::scan::{Diagnostic, Severity, SourceDoc};

/// Payload format version, carried by every JSON surface the reader consumes.
///
/// The embedded bundle, the pages manifest, the per-document chunks and the
/// search corpus all lead with this number, so a reader can refuse an
/// artifact its format does not match instead of failing downstream. It is
/// the payload's version: the sealed blob's own `v` is the crypto format's
/// and lives beside the ciphertext.
pub const PAYLOAD_FORMAT_VERSION: u8 = 1;

/// One document as the front end sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocModel {
    /// Relative path with `/` separators, e.g. `guide/intro.md`.
    pub id: String,
    /// Addressable path of the document.
    ///
    /// Identical to [`DocModel::id`] today; kept as a separate field so a
    /// future slug-based identifier can differ from the source path without
    /// breaking the payload shape.
    pub path: String,
    /// Front matter `title` when it is usable text, else the first level-one
    /// heading, else the file stem.
    pub title: String,
    /// Front matter `description` when the author named one.
    ///
    /// Absent from the JSON when no description was declared, so a site
    /// without the field serialises byte-identically to a build that never
    /// heard of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Front matter `date` when it carried an ISO 8601 shape.
    ///
    /// Absent from the JSON when no date was declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Front matter `author` when the author named one.
    ///
    /// Absent from the JSON when no author was declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Front matter `tags`, normalized, in first-occurrence order.
    ///
    /// The tags a document declares are exactly the ones its reader entry
    /// shows and the aggregation lists. Empty for every document that
    /// declares none — and for every sealed document, whose tags are
    /// stripped like the body they once described.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Front matter `categories`, normalized like tags, in first-occurrence
    /// order.
    ///
    /// Absent from the JSON when no category was declared, and emptied for
    /// sealed documents like the other body-describing fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    /// Rendered body HTML, with links rewritten to hash routes and assets
    /// addressed by their opaque placeholder.
    pub html: String,
    /// Chapter outline in document order, nested by heading level.
    ///
    /// A display projection of [`DocModel::blocks`] for the outline column: it
    /// carries the same ids, levels and nesting, and exists because the outline
    /// is what the reader renders first, before the body. `blocks` is the
    /// authoritative structure.
    pub toc: Vec<TocEntry>,
    /// Body HTML split into one block per heading, in document order.
    ///
    /// Each block holds its own chapter's markup and its place in the outline,
    /// so a block reference previews a whole chapter — the block and its
    /// [`Block::subtree`] — by joining blocks in order, without parsing any
    /// Markdown in the browser and without repeating a paragraph. Content before
    /// the first heading belongs to no block.
    pub blocks: Vec<Block>,
    /// Plain text of the document, for the search index.
    pub text: String,
    /// Sealed body when the document's front matter declared encryption.
    ///
    /// Present only for locked documents, whose `html`, `toc`, `blocks` and
    /// `text` are emptied: the payload never carries their plaintext, and the
    /// reader detects the lock through this field. Absent from the JSON
    /// otherwise, so an unencrypted site serialises exactly as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enc: Option<EncryptedBlob>,
}

/// Directed link from one document to another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edge {
    /// Document id the link starts at.
    pub from: String,
    /// Document id the link points at.
    pub to: String,
}

/// One collected `#tag` and the documents that carry it.
///
/// The aggregation lists the tag's documents in id order (the payload's scan
/// order), so the reader can browse or filter by tag without recomputing
/// anything. The list is absent from the JSON when the site carries no tags
/// at all — the bundle field is skipped then — so a site without tags
/// serialises exactly as before the feature existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagEntry {
    /// Tag name as the author wrote it after the `#`.
    pub tag: String,
    /// Ids of the documents that carry the tag, in id (scan) order.
    pub docs: Vec<String>,
}

/// One front matter category and the documents that carry it.
///
/// The aggregation lists the category's documents in id order (the payload's
/// scan order), so the reader can browse or filter by category without
/// recomputing anything. The list is absent from the JSON when the site
/// carries no categories at all — the bundle field is skipped then — so a
/// site without categories serialises exactly as before the feature existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryEntry {
    /// Category name as the author wrote it after normalization.
    pub category: String,
    /// Ids of the documents that carry the category, in id (scan) order.
    pub docs: Vec<String>,
}

/// The sealed body of one encrypted document, as the artifact carries it.
///
/// Everything except the format version is base64. The reader derives the key
/// from the password with the named KDF and opens the ciphertext with the
/// document id as the AES-GCM additional data. The parameters are public by
/// nature; the security of a sealed document rests on its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedBlob {
    /// Artifact format version, always 1.
    pub v: u8,
    /// Key-derivation function identifier: `"pbkdf2-sha256"`.
    pub kdf: String,
    /// PBKDF2 iteration count.
    pub iters: u32,
    /// Base64 of the 16-byte random salt the key was derived with.
    pub salt: String,
    /// Base64 of the 12-byte random nonce the body was encrypted with.
    pub nonce: String,
    /// Base64 of `ciphertext || tag`, with the document id as the AES-GCM
    /// additional data.
    pub ct: String,
}

/// Site-wide counters shown in the reader and in the build summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    /// Number of compiled documents.
    pub documents: usize,
    /// Number of unique assets, deduplicated by content hash.
    pub assets: usize,
    /// Total size of those assets, in bytes.
    pub asset_bytes: u64,
}

/// Everything the front end needs, in one serialisable value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteBundle {
    /// Artifact format version, always 1, and the first key of the JSON.
    ///
    /// The reader validates it before it looks at anything else, so an
    /// artifact from an incompatible build fails with a message instead of
    /// breaking downstream.
    pub v: u8,
    /// Site title from `--title`.
    pub title: String,
    /// Document the reader opens at an empty or unknown address, from the
    /// `home` key of `.wikicc.json`.
    ///
    /// Absent from the JSON when no configuration set it, so a site without
    /// the file serialises byte-identically to a build that never heard of
    /// the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Language the reader's interface copy is rendered in, as the code the
    /// reader's dictionaries are keyed by (`"en"`, `"zh"`).
    ///
    /// Absent from the JSON when no setting named one, so a site without
    /// the setting serialises byte-identically to a build that never heard
    /// of the field; the reader then renders its English copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Documents in scan order, i.e. sorted by id in byte order.
    pub docs: Vec<DocModel>,
    /// Link graph, sorted by `(from, to)`.
    pub edges: Vec<Edge>,
    /// Tag aggregation, sorted by tag name; each entry's documents follow id
    /// order.
    ///
    /// Absent from the JSON when no document carries a tag, so a site without
    /// tags serialises byte-identically to a build that never heard of the
    /// feature — and a payload that predates the key still parses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<TagEntry>,
    /// Category aggregation, sorted by category name; each entry's documents
    /// follow id order.
    ///
    /// Absent from the JSON when no document carries a category, so a site
    /// without categories serialises byte-identically to a build that never
    /// heard of the feature — and a payload that predates the key still parses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<CategoryEntry>,
    /// Document and asset counters.
    pub stats: Stats,
}

impl SiteBundle {
    /// Compact JSON, which is what the product embeds.
    ///
    /// Serialisation cannot fail: the payload is built from strings, numbers
    /// and sequences, with no map that could hold a non-string key and no
    /// float that could be `NaN`.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a site bundle always serialises to JSON")
    }

    /// Indented JSON, for tests and manual inspection.
    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).expect("a site bundle always serialises to JSON")
    }

    /// Document with the given id.
    pub fn doc(&self, id: &str) -> Option<&DocModel> {
        self.docs.iter().find(|doc| doc.id == id)
    }
}

/// Result of the assemble stage: the payload plus what the writers need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteBuild {
    /// Payload embedded into the shell.
    pub bundle: SiteBundle,
    /// Raw front matter of every document, in the order `bundle.docs` lists
    /// them.
    ///
    /// Build-side input — the `encrypt` directives are read from here — and
    /// never part of the payload: it rides beside the bundle so the sealing
    /// pass can resolve the directives without a second parse.
    pub front_matters: Vec<Option<String>>,
    /// Assets referenced by the documents, deduplicated by content.
    pub assets: AssetTable,
    /// Link and asset problems found while resolving, in document order.
    pub diagnostics: Vec<Diagnostic>,
}

impl SiteBuild {
    /// Number of diagnostics that `--strict` treats as errors.
    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .count()
    }

    /// Register the favicon asset and return the placeholder that addresses it.
    ///
    /// The favicon is a build-provided resource rather than one a document
    /// references, so the pipeline registers it after assembly — the same
    /// place it sets `home` — and the rendered page carries the returned
    /// placeholder in its head, which the writers expand like every other
    /// resource.
    ///
    /// The bytes join the asset table under the given name: the name decides
    /// only the extension and the MIME type, the content decides the
    /// identity. A favicon whose bytes a document already references
    /// therefore collapses into the existing entry, and the stats grow only
    /// when the entry is new, so the counters keep describing distinct
    /// resources.
    pub fn register_favicon(&mut self, name: &str, bytes: &[u8]) -> String {
        let hash = crate::assets::asset_hash(bytes);
        if self.assets.get(&hash).is_none() {
            self.assets.insert_bytes(Path::new(name), bytes.to_vec());
            self.bundle.stats.assets += 1;
            self.bundle.stats.asset_bytes += bytes.len() as u64;
        }

        format!("{ASSET_PLACEHOLDER_PREFIX}{hash}")
    }
}

/// Turn resolved `(from, to)` pairs into the payload's edge list.
///
/// Self-loops are dropped (a document pointing at its own anchor is not an
/// edge of the graph), duplicates collapse, and the result is sorted by
/// `(from, to)` because the pairs are collected into a [`BTreeSet`].
///
/// Only successfully resolved links reach this function: a target that does
/// not exist inside the site never becomes an edge.
pub fn build_edges(links: &[(String, String)]) -> Vec<Edge> {
    links
        .iter()
        .filter(|(from, to)| from != to)
        .map(|(from, to)| Edge {
            from: from.clone(),
            to: to.clone(),
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Fold the documents' declared tags into the payload's aggregation.
///
/// Every `(tag, doc)` pair lands in a [`BTreeMap`] keyed by the tag name with
/// a [`BTreeSet`] of document ids, so the entries come out sorted by tag and
/// each entry's documents by id, whatever order the per-document passes
/// reported them in. A document that repeats a tag contributes one pair —
/// the scan has already deduplicated its own list.
pub fn build_tags(pairs: &[(String, String)]) -> Vec<TagEntry> {
    let mut aggregated: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (tag, doc) in pairs {
        aggregated
            .entry(tag.as_str())
            .or_default()
            .insert(doc.as_str());
    }

    aggregated
        .into_iter()
        .map(|(tag, docs)| TagEntry {
            tag: tag.to_string(),
            docs: docs.into_iter().map(str::to_string).collect(),
        })
        .collect()
}

/// Fold the documents' declared categories into the payload's aggregation.
///
/// The same deterministic fold as [`build_tags`] — a [`BTreeMap`] keyed by
/// the category name with a [`BTreeSet`] of document ids — so the entries
/// come out sorted by category and each entry's documents by id.
pub fn build_categories(pairs: &[(String, String)]) -> Vec<CategoryEntry> {
    let mut aggregated: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (category, doc) in pairs {
        aggregated
            .entry(category.as_str())
            .or_default()
            .insert(doc.as_str());
    }

    aggregated
        .into_iter()
        .map(|(category, docs)| CategoryEntry {
            category: category.to_string(),
            docs: docs.into_iter().map(str::to_string).collect(),
        })
        .collect()
}

/// Heading texts of `toc`, depth first, joined with single spaces.
///
/// This is the build-side twin of the reader's `headingsText` in
/// `web/js/search.js`. The pages format pre-flattens the outline into the
/// search corpus file, so the browser can index the text it fetched without
/// needing the outline structure itself; the two halves must agree exactly
/// because the weights a query earns depend on the field the text lands in.
/// An entry without text contributes nothing, so no double space can appear.
pub fn flatten_headings(toc: &[TocEntry]) -> String {
    fn walk<'a>(entries: &'a [TocEntry], parts: &mut Vec<&'a str>) {
        for entry in entries {
            if !entry.text.is_empty() {
                parts.push(&entry.text);
            }
            walk(&entry.children, parts);
        }
    }

    let mut parts = Vec::new();
    walk(toc, &mut parts);
    parts.join(" ")
}

/// Run the parse and resolve stages over `docs` and assemble the payload.
///
/// `root` is the input directory every relative asset path is resolved
/// against. Never fails: rendering cannot fail and unreadable assets or
/// unresolvable links degrade to diagnostics, so a broken link never aborts a
/// build (it only fails one that was run with `--strict`).
///
/// Documents are visited in the order they are given, which is scan order, so
/// the payload lists them exactly once and always in the same order. The two
/// passes are per-document work, so they run in parallel; the outcomes are
/// collected in scan order and merged back in the same order, which pins the
/// payload order, the diagnostics order and the asset first-registration
/// order to the scan instead of the thread schedule.
///
/// Chapter anchors of every document are collected *before* any link is
/// resolved (see [`sections_of`]): a block reference has to be checked against
/// the headings of a document that may not have been rendered yet, so the
/// anchor table cannot be built incrementally alongside the render pass.
pub fn build_site(title: &str, root: &Path, docs: &[SourceDoc]) -> SiteBuild {
    use rayon::prelude::*;

    // The anchor pre-pass. The parse is per-document, so it runs in parallel;
    // the registration is cheap and stays sequential, in scan order.
    let anchor_sets: Vec<Vec<String>> = docs.par_iter().map(|doc| sections_of(&doc.text)).collect();
    let mut context = LinkContext::new(root.to_path_buf(), docs.iter().map(|doc| doc.id.clone()));
    for (doc, anchors) in docs.iter().zip(anchor_sets) {
        context.register_anchors(&doc.id, anchors);
    }

    // The render pass. Every document resolves against a private snapshot of
    // the context — its own asset registrations and diagnostics stay out of
    // the shared state until the fold below — and the collection preserves
    // the scan order by construction.
    let outcomes: Vec<DocOutcome> = docs
        .par_iter()
        .map(|doc| {
            let mut snapshot = context.snapshot();
            let mut resolver = snapshot.for_doc(&doc.id);
            let rendered = render_document_with(&doc.text, &mut resolver);
            let targets = resolver.take_targets();
            drop(resolver);

            DocOutcome {
                resolved: snapshot,
                front_matter: rendered.front_matter,
                targets,
                model: DocModel {
                    id: doc.id.clone(),
                    path: doc.id.clone(),
                    title: doc.title.clone(),
                    description: doc.metadata.description.clone(),
                    date: doc.metadata.date.clone(),
                    author: doc.metadata.author.clone(),
                    tags: doc.metadata.tags.clone(),
                    categories: doc.metadata.categories.clone(),
                    html: rendered.html,
                    toc: rendered.toc,
                    blocks: rendered.blocks,
                    text: rendered.text,
                    enc: None,
                },
            }
        })
        .collect();

    let mut models: Vec<DocModel> = Vec::with_capacity(docs.len());
    let mut front_matters: Vec<Option<String>> = Vec::with_capacity(docs.len());
    let mut links: Vec<(String, String)> = Vec::new();
    let mut tag_pairs: Vec<(String, String)> = Vec::new();
    let mut category_pairs: Vec<(String, String)> = Vec::new();

    for (doc, outcome) in docs.iter().zip(outcomes) {
        links.extend(
            outcome
                .targets
                .into_iter()
                .map(|target| (doc.id.clone(), target)),
        );
        tag_pairs.extend(
            doc.metadata
                .tags
                .iter()
                .map(|tag| (tag.clone(), doc.id.clone())),
        );
        category_pairs.extend(
            doc.metadata
                .categories
                .iter()
                .map(|category| (category.clone(), doc.id.clone())),
        );
        front_matters.push(outcome.front_matter);
        models.push(outcome.model);
        context.merge(outcome.resolved);
    }

    let edges = build_edges(&links);
    let tags = build_tags(&tag_pairs);
    let categories = build_categories(&category_pairs);
    let (assets, diagnostics) = context.into_parts();
    let stats = Stats {
        documents: models.len(),
        assets: assets.len(),
        asset_bytes: assets.total_bytes(),
    };

    SiteBuild {
        bundle: SiteBundle {
            v: PAYLOAD_FORMAT_VERSION,
            title: title.to_string(),
            // Set by the pipeline from the configuration file; the assembly
            // stage itself only knows the documents it was handed.
            home: None,
            language: None,
            docs: models,
            edges,
            tags,
            categories,
            stats,
        },
        front_matters,
        assets,
        diagnostics,
    }
}

/// One document's parallel render: everything the fold needs, in scan order.
struct DocOutcome {
    /// The document's own resolver state — assets and diagnostics — merged
    /// into the shared context in scan order after the collection.
    resolved: LinkContext,
    /// Raw front matter, beside the model for the sealing pass.
    front_matter: Option<String>,
    /// Document ids the document links to successfully, in resolution order.
    targets: Vec<String>,
    /// The payload model of the document.
    model: DocModel,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use crate::scan::DocMeta;

    use super::*;

    fn source(id: &str, title: &str, text: &str) -> SourceDoc {
        SourceDoc {
            id: id.to_string(),
            path: PathBuf::from(id),
            title: title.to_string(),
            metadata: DocMeta::default(),
            text: text.to_string(),
        }
    }

    fn write(root: &Path, relative: &str, contents: impl AsRef<[u8]>) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, contents).expect("write fixture file");
    }

    fn pairs(links: &[(&str, &str)]) -> Vec<(String, String)> {
        links
            .iter()
            .map(|(from, to)| ((*from).to_string(), (*to).to_string()))
            .collect()
    }

    #[test]
    fn edges_are_deduplicated_sorted_and_free_of_self_loops() {
        let links = pairs(&[
            ("b.md", "c.md"),
            ("a.md", "c.md"),
            ("a.md", "c.md"),
            ("a.md", "a.md"),
            ("b.md", "a.md"),
        ]);

        assert_eq!(
            build_edges(&links),
            [
                Edge {
                    from: "a.md".to_string(),
                    to: "c.md".to_string()
                },
                Edge {
                    from: "b.md".to_string(),
                    to: "a.md".to_string()
                },
                Edge {
                    from: "b.md".to_string(),
                    to: "c.md".to_string()
                },
            ]
        );
    }

    #[test]
    fn no_links_means_no_edges() {
        assert!(build_edges(&[]).is_empty());
        assert!(build_edges(&pairs(&[("a.md", "a.md")])).is_empty());
    }

    #[test]
    fn flatten_headings_joins_the_outline_depth_first() {
        let toc = vec![TocEntry {
            id: "a".to_string(),
            text: "A".to_string(),
            level: 1,
            children: vec![TocEntry {
                id: "a1".to_string(),
                text: "A1".to_string(),
                level: 2,
                children: vec![TocEntry {
                    id: "a1a".to_string(),
                    text: "A1a".to_string(),
                    level: 3,
                    children: Vec::new(),
                }],
            }],
        }];

        assert_eq!(flatten_headings(&toc), "A A1 A1a");
        assert_eq!(flatten_headings(&[]), "");
    }

    #[test]
    fn flatten_headings_skips_empty_texts_without_double_spaces() {
        let toc = vec![TocEntry {
            id: "a".to_string(),
            text: String::new(),
            level: 1,
            children: vec![TocEntry {
                id: "b".to_string(),
                text: "B".to_string(),
                level: 2,
                children: Vec::new(),
            }],
        }];

        assert_eq!(flatten_headings(&toc), "B");
    }

    #[test]
    fn documents_keep_scan_order_and_their_rendered_parts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            source("a.md", "A", "# A\n\n[to b](b.md)\n"),
            source("b.md", "B", "# B\n\n## Section\n\nbody text\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(build.bundle.title, "Site");
        assert_eq!(
            build
                .bundle
                .docs
                .iter()
                .map(|doc| doc.id.as_str())
                .collect::<Vec<_>>(),
            ["a.md", "b.md"]
        );
        assert_eq!(build.bundle.docs[0].path, "a.md");
        assert_eq!(build.bundle.docs[0].title, "A");
        assert!(build.bundle.docs[0].html.contains("href=\"#/doc/b.md\""));
        assert_eq!(build.bundle.docs[1].toc[0].children[0].text, "Section");
        assert_eq!(build.bundle.docs[1].text, "B Section body text");
    }

    #[test]
    fn resolved_links_become_edges_and_unknown_ones_do_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            source(
                "a.md",
                "A",
                "[b](b.md) [b again](b.md) [missing](missing.md)\n",
            ),
            source("b.md", "B", "[a](a.md)\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(
            build.bundle.edges,
            [
                Edge {
                    from: "a.md".to_string(),
                    to: "b.md".to_string()
                },
                Edge {
                    from: "b.md".to_string(),
                    to: "a.md".to_string()
                },
            ]
        );
        assert_eq!(build.warning_count(), 1);
        assert!(
            build.diagnostics[0].message.contains("missing.md"),
            "diagnostics: {:?}",
            build.diagnostics
        );
    }

    #[test]
    fn anchors_and_self_links_never_produce_edges() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n\n[self](#a) [local](a.md#a)\n")];

        let build = build_site("Site", dir.path(), &docs);

        assert!(build.bundle.edges.is_empty());
        assert!(build.diagnostics.is_empty());
    }

    #[test]
    fn stats_count_documents_and_unique_assets() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "img/logo.svg", b"<svg>logo</svg>");
        write(dir.path(), "img/copy.svg", b"<svg>logo</svg>");
        let docs = [
            source("a.md", "A", "![one](img/logo.svg)\n"),
            source("b.md", "B", "![two](img/copy.svg)\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(
            build.bundle.stats,
            Stats {
                documents: 2,
                assets: 1,
                asset_bytes: 15,
            }
        );
        assert_eq!(build.assets.total_bytes(), build.bundle.stats.asset_bytes);
        assert_eq!(build.assets.len(), build.bundle.stats.assets);
    }

    #[test]
    fn an_empty_site_serialises_with_empty_arrays() {
        let dir = tempfile::tempdir().expect("temp dir");

        let build = build_site("Empty", dir.path(), &[]);

        assert_eq!(build.bundle.docs.len(), 0);
        assert_eq!(build.bundle.edges.len(), 0);
        assert_eq!(build.bundle.stats, Stats::default());
        assert_eq!(
            build.bundle.to_json(),
            r#"{"v":1,"title":"Empty","docs":[],"edges":[],"stats":{"documents":0,"assets":0,"asset_bytes":0}}"#
        );
    }

    #[test]
    fn the_payload_version_leads_the_serialisation() {
        let dir = tempfile::tempdir().expect("temp dir");
        let build = build_site("Site", dir.path(), &[source("a.md", "A", "# A\n")]);

        assert_eq!(build.bundle.v, PAYLOAD_FORMAT_VERSION);
        assert!(
            build.bundle.to_json().starts_with(r#"{"v":1,"#),
            "the version is the payload's first key: {}",
            build.bundle.to_json()
        );
    }

    #[test]
    fn registering_a_favicon_extends_the_assets_and_the_stats() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut build = build_site("Site", dir.path(), &[source("a.md", "A", "# A\n")]);

        let before = build.bundle.stats;
        let placeholder = build.register_favicon("logo.svg", b"<svg/>");

        assert!(
            placeholder.starts_with(crate::ASSET_PLACEHOLDER_PREFIX),
            "the render stage addresses the favicon by its placeholder"
        );
        assert_eq!(
            placeholder.len(),
            crate::ASSET_PLACEHOLDER_PREFIX.len() + 16,
            "the placeholder carries the asset hash width"
        );
        assert_eq!(build.bundle.stats.assets, before.assets + 1);
        assert_eq!(build.bundle.stats.asset_bytes, before.asset_bytes + 6);
        assert_eq!(build.assets.total_bytes(), build.bundle.stats.asset_bytes);
        assert_eq!(build.assets.len(), build.bundle.stats.assets);
    }

    #[test]
    fn a_favicon_deduplicates_against_document_assets() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "logo.svg", b"<svg/>");
        let docs = [source("a.md", "A", "![logo](logo.svg)\n")];
        let mut build = build_site("Site", dir.path(), &docs);

        let before = build.bundle.stats;
        let placeholder = build.register_favicon("logo.svg", b"<svg/>");

        assert!(
            build.diagnostics.is_empty(),
            "the referenced asset exists: {:?}",
            build.diagnostics
        );
        assert_eq!(
            build.bundle.stats.assets, before.assets,
            "the same bytes are one asset, whatever references them"
        );
        assert_eq!(build.bundle.stats.asset_bytes, before.asset_bytes);
        assert_eq!(build.assets.len(), build.bundle.stats.assets);
        assert!(placeholder.starts_with(crate::ASSET_PLACEHOLDER_PREFIX));
    }

    #[test]
    fn serialising_the_same_bundle_twice_is_byte_identical() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            source("a.md", "A", "# A\n\n[to b](b.md)\n"),
            source("b.md", "B", "# B\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(build.bundle.to_json(), build.bundle.to_json());
        assert_eq!(build.bundle.to_json_pretty(), build.bundle.to_json_pretty());
        assert_ne!(build.bundle.to_json(), build.bundle.to_json_pretty());
    }

    #[test]
    fn two_builds_of_the_same_sources_are_byte_identical() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "img/logo.svg", b"<svg/>");
        let docs = [
            source("a.md", "A", "[b](b.md) ![logo](img/logo.svg)\n"),
            source("b.md", "B", "[a](a.md)\n"),
        ];

        let first = build_site("Site", dir.path(), &docs);
        let second = build_site("Site", dir.path(), &docs);

        assert_eq!(first.bundle.to_json(), second.bundle.to_json());
        assert_eq!(first.assets, second.assets);
        assert_eq!(first.diagnostics, second.diagnostics);
    }

    /// A site of `count` documents that exercises every parallel hazard at
    /// once: a shared asset, a per-document asset, links to the next
    /// document, block references to the next document's chapter, unknown
    /// links and a repeated heading shape. The ids are zero-padded, so scan
    /// order is lexicographic order.
    fn many_document_fixture(dir: &Path, count: usize) -> Vec<SourceDoc> {
        let images = dir.join("img");
        fs::create_dir_all(&images).expect("create image directory");
        fs::write(images.join("shared.svg"), b"<svg>shared</svg>").expect("write shared asset");

        (0..count)
            .map(|index| {
                let next = (index + 1) % count;
                fs::write(
                    images.join(format!("doc{index}.svg")),
                    format!("<svg>{index}</svg>"),
                )
                .expect("write own asset");
                let id = format!("{index:03}.md");
                let text = format!(
                    "# Doc {index}\n\n## Chapter\n\n\
                     ![shared](img/shared.svg) ![own](img/doc{index}.svg)\n\n\
                     [next]({next:03}.md) [chapter]({next:03}.md#chapter) [gone](missing-{index}.md)\n"
                );
                SourceDoc {
                    id: id.clone(),
                    path: dir.join(&id),
                    title: format!("Doc {index}"),
                    metadata: DocMeta::default(),
                    text,
                }
            })
            .collect()
    }

    #[test]
    fn a_many_document_site_reports_diagnostics_in_scan_order() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = many_document_fixture(dir.path(), 32);

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(build.warning_count(), 32, "one unknown link per document");
        let ids: Vec<String> = build
            .diagnostics
            .iter()
            .map(|diagnostic| {
                diagnostic
                    .to_string()
                    .split(':')
                    .nth(1)
                    .expect("the diagnostic names its document")
                    .trim()
                    .to_string()
            })
            .collect();
        let expected: Vec<String> = (0..32).map(|index| format!("{index:03}.md")).collect();
        assert_eq!(
            ids, expected,
            "the diagnostics follow the scan order, not the thread schedule"
        );
    }

    #[test]
    fn a_many_document_site_deduplicates_the_shared_asset_and_sorts_the_edges() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = many_document_fixture(dir.path(), 32);

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(
            build.bundle.stats.assets, 33,
            "one shared image plus one per document"
        );
        assert_eq!(
            build.bundle.edges.len(),
            32,
            "every document links the next, duplicates collapse"
        );
        assert_eq!(
            build.bundle.edges[0],
            Edge {
                from: "000.md".to_string(),
                to: "001.md".to_string(),
            }
        );
        assert_eq!(
            build.bundle.edges[31],
            Edge {
                from: "031.md".to_string(),
                to: "000.md".to_string(),
            }
        );
    }

    #[test]
    fn one_thread_and_the_default_pool_build_byte_identically() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = many_document_fixture(dir.path(), 32);

        let parallel = build_site("Site", dir.path(), &docs);
        let sequential = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("the pool builds")
            .install(|| build_site("Site", dir.path(), &docs));

        assert_eq!(parallel.bundle.to_json(), sequential.bundle.to_json());
        assert_eq!(parallel.assets, sequential.assets);
        assert_eq!(parallel.diagnostics, sequential.diagnostics);
        assert_eq!(parallel.front_matters, sequential.front_matters);
    }

    #[test]
    fn the_payload_keeps_unicode_and_finds_documents_by_id() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("中文/说明.md", "说明", "# 说明\n\n正文\n")];

        let build = build_site("站点", dir.path(), &docs);
        let json = build.bundle.to_json();

        assert!(json.contains("中文/说明.md"), "json: {json}");
        assert!(json.contains("正文"), "json: {json}");
        assert_eq!(
            build
                .bundle
                .doc("中文/说明.md")
                .map(|doc| doc.title.as_str()),
            Some("说明")
        );
        assert!(build.bundle.doc("missing.md").is_none());
    }

    #[test]
    fn json_carries_the_documented_keys() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];

        let build = build_site("Site", dir.path(), &docs);
        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");

        // `serde_json::Map` is a `BTreeMap`, so keys come back sorted rather
        // than in declaration order.
        assert_eq!(
            value.as_object().map(|object| keys(object)),
            Some(vec!["docs", "edges", "stats", "title", "v"])
        );
        assert_eq!(
            value["docs"][0].as_object().map(keys),
            Some(vec!["blocks", "html", "id", "path", "text", "title", "toc"])
        );
        assert_eq!(
            value["docs"][0]["blocks"][0].as_object().map(keys),
            Some(vec!["html", "id", "level", "parent", "subtree"])
        );
        assert_eq!(
            value["stats"].as_object().map(keys),
            Some(vec!["asset_bytes", "assets", "documents"])
        );
        assert!(
            value["docs"][0]
                .as_object()
                .map(keys)
                .unwrap()
                .iter()
                .all(|key| *key != "enc"),
            "an unsealed document carries no enc key"
        );
        assert!(
            value.get("tags").is_none(),
            "a site without tags serialises without the aggregation"
        );
    }

    #[test]
    fn tags_aggregate_in_deterministic_order() {
        let pairs = pairs(&[
            ("rust", "b.md"),
            ("rust", "a.md"),
            ("rust", "a.md"),
            ("intro", "b.md"),
        ]);

        assert_eq!(
            build_tags(&pairs),
            vec![
                TagEntry {
                    tag: "intro".to_string(),
                    docs: vec!["b.md".to_string()],
                },
                TagEntry {
                    tag: "rust".to_string(),
                    docs: vec!["a.md".to_string(), "b.md".to_string()],
                },
            ],
            "entries sort by tag, each entry's documents by id, duplicates collapse"
        );
    }

    /// A document with the given front matter metadata.
    fn sourced(id: &str, title: &str, metadata: DocMeta, text: &str) -> SourceDoc {
        SourceDoc {
            id: id.to_string(),
            path: PathBuf::from(id),
            title: title.to_string(),
            metadata,
            text: text.to_string(),
        }
    }

    #[test]
    fn build_site_collects_the_tags_the_front_matter_declares() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            sourced(
                "a.md",
                "A",
                DocMeta {
                    tags: vec!["rust".to_string()],
                    ..DocMeta::default()
                },
                "# A\n\nreading #rust in the body changes nothing\n",
            ),
            sourced(
                "b.md",
                "B",
                DocMeta {
                    tags: vec!["rust".to_string(), "beginner".to_string()],
                    ..DocMeta::default()
                },
                "# B\n\nintro\n",
            ),
            sourced("c.md", "C", DocMeta::default(), "# C\n\nno tags here\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(
            build.bundle.tags,
            vec![
                TagEntry {
                    tag: "beginner".to_string(),
                    docs: vec!["b.md".to_string()],
                },
                TagEntry {
                    tag: "rust".to_string(),
                    docs: vec!["a.md".to_string(), "b.md".to_string()],
                },
            ],
            "only the front matter declares tags; a body `#word` is plain text"
        );
        assert!(
            !build.bundle.docs[0].html.contains("doc-tag"),
            "no body chip is rendered: {}",
            build.bundle.docs[0].html
        );
    }

    #[test]
    fn categories_aggregate_in_deterministic_order() {
        let pairs = pairs(&[
            ("Reference", "b.md"),
            ("Reference", "a.md"),
            ("Reference", "a.md"),
            ("Archive", "b.md"),
        ]);

        assert_eq!(
            build_categories(&pairs),
            vec![
                CategoryEntry {
                    category: "Archive".to_string(),
                    docs: vec!["b.md".to_string()],
                },
                CategoryEntry {
                    category: "Reference".to_string(),
                    docs: vec!["a.md".to_string(), "b.md".to_string()],
                },
            ],
            "entries sort by category, each entry's documents by id, duplicates collapse"
        );
    }

    #[test]
    fn build_site_collects_the_categories_the_front_matter_declares() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            sourced(
                "a.md",
                "A",
                DocMeta {
                    categories: vec!["Reference".to_string()],
                    ..DocMeta::default()
                },
                "# A\n",
            ),
            sourced(
                "b.md",
                "B",
                DocMeta {
                    categories: vec!["Reference".to_string(), "Archive".to_string()],
                    ..DocMeta::default()
                },
                "# B\n",
            ),
            sourced("c.md", "C", DocMeta::default(), "# C\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert_eq!(
            build.bundle.categories,
            vec![
                CategoryEntry {
                    category: "Archive".to_string(),
                    docs: vec!["b.md".to_string()],
                },
                CategoryEntry {
                    category: "Reference".to_string(),
                    docs: vec!["a.md".to_string(), "b.md".to_string()],
                },
            ],
            "only the front matter declares categories"
        );
    }

    #[test]
    fn a_categorized_site_carries_the_categories_aggregation_in_the_json() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            sourced(
                "a.md",
                "A",
                DocMeta {
                    categories: vec!["Reference".to_string()],
                    ..DocMeta::default()
                },
                "# A\n",
            ),
            sourced(
                "b.md",
                "B",
                DocMeta {
                    categories: vec!["Reference".to_string(), "Archive".to_string()],
                    ..DocMeta::default()
                },
                "# B\n",
            ),
        ];

        let build = build_site("Site", dir.path(), &docs);
        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");

        assert_eq!(
            value.as_object().map(|object| keys(object)),
            Some(vec!["categories", "docs", "edges", "stats", "title", "v"]),
            "the aggregation is one optional top-level key"
        );
        assert_eq!(
            value["categories"][0].as_object().map(keys),
            Some(vec!["category", "docs"])
        );
        assert_eq!(value["categories"][0]["category"], "Archive");
        assert_eq!(value["categories"][0]["docs"], serde_json::json!(["b.md"]));
        assert_eq!(value["categories"][1]["category"], "Reference");
        assert_eq!(
            value["categories"][1]["docs"],
            serde_json::json!(["a.md", "b.md"])
        );
        assert!(
            value["docs"][0]
                .as_object()
                .map(keys)
                .unwrap()
                .contains(&"categories"),
            "the document carries its own declared categories"
        );
    }

    #[test]
    fn a_tagged_site_carries_the_tags_aggregation_in_the_json() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            sourced(
                "a.md",
                "A",
                DocMeta {
                    tags: vec!["rust".to_string()],
                    ..DocMeta::default()
                },
                "# A\n",
            ),
            sourced(
                "b.md",
                "B",
                DocMeta {
                    tags: vec!["rust".to_string(), "beginner".to_string()],
                    ..DocMeta::default()
                },
                "# B\n",
            ),
        ];

        let build = build_site("Site", dir.path(), &docs);
        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");

        assert_eq!(
            value.as_object().map(|object| keys(object)),
            Some(vec!["docs", "edges", "stats", "tags", "title", "v"]),
            "the aggregation is one optional top-level key"
        );
        assert_eq!(
            value["tags"][0].as_object().map(keys),
            Some(vec!["docs", "tag"])
        );
        assert_eq!(value["tags"][0]["tag"], "beginner");
        assert_eq!(value["tags"][0]["docs"], serde_json::json!(["b.md"]));
        assert_eq!(value["tags"][1]["tag"], "rust");
        assert_eq!(
            value["tags"][1]["docs"],
            serde_json::json!(["a.md", "b.md"])
        );
        assert!(
            value["docs"][0]
                .as_object()
                .map(keys)
                .unwrap()
                .contains(&"tags"),
            "the document carries its own declared tags"
        );
    }

    #[test]
    fn front_matter_metadata_travels_in_the_payload() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [sourced(
            "a.md",
            "A",
            DocMeta {
                description: Some("A short guide".to_string()),
                date: Some("2026-01-02".to_string()),
                author: Some("王五".to_string()),
                tags: vec!["rust".to_string()],
                categories: vec!["Reference".to_string()],
            },
            "# A\n",
        )];

        let build = build_site("Site", dir.path(), &docs);
        let doc = &build.bundle.docs[0];

        assert_eq!(doc.description.as_deref(), Some("A short guide"));
        assert_eq!(doc.date.as_deref(), Some("2026-01-02"));
        assert_eq!(doc.author.as_deref(), Some("王五"));
        assert_eq!(doc.tags, ["rust"]);
        assert_eq!(doc.categories, ["Reference"]);

        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");
        assert_eq!(
            value["docs"][0].as_object().map(keys),
            Some(vec![
                "author",
                "blocks",
                "categories",
                "date",
                "description",
                "html",
                "id",
                "path",
                "tags",
                "text",
                "title",
                "toc"
            ]),
            "the metadata keys ride beside the body fields"
        );
        assert_eq!(value["docs"][0]["description"], "A short guide");
        assert_eq!(value["docs"][0]["date"], "2026-01-02");
        assert_eq!(value["docs"][0]["author"], "王五");
        assert_eq!(value["docs"][0]["tags"], serde_json::json!(["rust"]));
    }

    #[test]
    fn a_site_without_metadata_serialises_without_the_metadata_keys() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];

        let build = build_site("Site", dir.path(), &docs);
        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");

        let object = value["docs"][0].as_object().map(keys).unwrap();
        for key in ["description", "date", "author", "tags"] {
            assert!(
                !object.contains(&key),
                "a document without the field serialises without it: {key}"
            );
        }
        assert_eq!(
            build.bundle.to_json(),
            r#"{"v":1,"title":"Site","docs":[{"id":"a.md","path":"a.md","title":"A","html":"<h1 id=\"a\">A</h1>\n","toc":[{"id":"a","text":"A","level":1,"children":[]}],"blocks":[{"id":"a","level":1,"parent":null,"html":"<h1 id=\"a\">A</h1>\n","subtree":[0]}],"text":"A"}],"edges":[],"stats":{"documents":1,"assets":0,"asset_bytes":0}}"#,
            "an untagged site serialises exactly as before the feature"
        );
    }

    #[test]
    fn a_sealed_document_carries_the_enc_block_beside_its_emptied_body() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n\nsecret body\n")];
        let mut build = build_site("Site", dir.path(), &docs);

        let doc = &mut build.bundle.docs[0];
        doc.html = String::new();
        doc.toc = Vec::new();
        doc.blocks = Vec::new();
        doc.text = String::new();
        doc.enc = Some(EncryptedBlob {
            v: 1,
            kdf: "pbkdf2-sha256".to_string(),
            iters: 600_000,
            salt: "c2FsdA==".to_string(),
            nonce: "bm9uY2U=".to_string(),
            ct: "Y2lwaGVydGV4dA==".to_string(),
        });

        let value: serde_json::Value =
            serde_json::from_str(&build.bundle.to_json()).expect("valid JSON");
        assert_eq!(
            value["docs"][0].as_object().map(keys),
            Some(vec![
                "blocks", "enc", "html", "id", "path", "text", "title", "toc"
            ]),
            "the enc block rides beside the emptied body fields"
        );
        assert_eq!(
            value["docs"][0]["enc"].as_object().map(keys),
            Some(vec!["ct", "iters", "kdf", "nonce", "salt", "v"])
        );
        assert_eq!(value["docs"][0]["enc"]["v"], 1);
        assert_eq!(value["docs"][0]["enc"]["kdf"], "pbkdf2-sha256");
        assert_eq!(value["docs"][0]["enc"]["iters"], 600_000);
        assert_eq!(value["docs"][0]["html"], "");
        assert_eq!(value["docs"][0]["toc"], serde_json::json!([]));
        assert_eq!(value["docs"][0]["blocks"], serde_json::json!([]));
        assert_eq!(value["docs"][0]["text"], "");
        assert!(
            !build.bundle.to_json().contains("secret body"),
            "the plaintext is emptied before serialisation"
        );
    }

    #[test]
    fn the_enc_block_round_trips_through_the_payload_shape() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];
        let mut build = build_site("Site", dir.path(), &docs);
        build.bundle.docs[0].enc = Some(EncryptedBlob {
            v: 1,
            kdf: "pbkdf2-sha256".to_string(),
            iters: 600_000,
            salt: "c2FsdA==".to_string(),
            nonce: "bm9uY2U=".to_string(),
            ct: "Y2lwaGVydGV4dA==".to_string(),
        });

        let json = build.bundle.to_json();
        let parsed: SiteBundle = serde_json::from_str(&json).expect("the payload parses back");
        assert_eq!(parsed, build.bundle, "the enc block survives a round trip");
    }

    #[test]
    fn a_configured_home_travels_in_the_payload_right_after_the_title() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];

        let mut build = build_site("Site", dir.path(), &docs);
        build.bundle.home = Some("a.md".to_string());

        let json = build.bundle.to_json();
        assert!(
            json.starts_with(r#"{"v":1,"title":"Site","home":"a.md","docs":"#),
            "the home lands between the version and the title and the documents: {json}"
        );

        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["home"], "a.md");
    }

    #[test]
    fn a_configured_language_travels_in_the_payload_and_round_trips() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];

        let mut build = build_site("Site", dir.path(), &docs);
        build.bundle.language = Some("zh".to_string());

        let json = build.bundle.to_json();
        assert!(
            json.contains(r#""language":"zh""#),
            "the payload carries the language beside the title and home: {json}"
        );

        let parsed: SiteBundle = serde_json::from_str(&json).expect("the payload parses back");
        assert_eq!(parsed.language.as_deref(), Some("zh"));
    }

    #[test]
    fn a_site_without_a_language_serialises_without_the_key() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source("a.md", "A", "# A\n")];

        let build = build_site("Site", dir.path(), &docs);
        let json = build.bundle.to_json();

        assert!(
            serde_json::from_str::<serde_json::Value>(&json)
                .expect("valid JSON")
                .get("language")
                .is_none(),
            "no setting means no language key: {json}"
        );
    }

    #[test]
    fn documents_carry_one_block_per_heading() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source(
            "a.md",
            "A",
            "intro\n\n# A\n\nbody\n\n## B\n\nmore\n",
        )];

        let build = build_site("Site", dir.path(), &docs);
        let blocks = &build.bundle.docs[0].blocks;

        assert_eq!(
            blocks
                .iter()
                .map(|block| (block.id.as_str(), block.level, block.parent))
                .collect::<Vec<_>>(),
            [("a", 1, None), ("b", 2, Some(0))],
            "one block per heading, nested the way the outline nests"
        );
        assert_eq!(blocks[0].html, "<h1 id=\"a\">A</h1>\n<p>body</p>\n");
        assert_eq!(blocks[1].html, "<h2 id=\"b\">B</h2>\n<p>more</p>\n");
        assert_eq!(
            blocks[0].subtree,
            [0, 1],
            "the chapter is its whole subtree"
        );
        assert_eq!(blocks[1].subtree, [1]);
        assert!(
            !blocks[0].html.contains("intro"),
            "content before the first heading is not part of a chapter"
        );
    }

    #[test]
    fn joining_the_root_subtree_reproduces_the_body_html() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source(
            "a.md",
            "A",
            "# A\n\nbody\n\n## B\n\nmore\n\n### C\n\ndeepest\n",
        )];

        let build = build_site("Site", dir.path(), &docs);
        let doc = &build.bundle.docs[0];
        let joined: String = doc.blocks[0]
            .subtree
            .iter()
            .map(|&index| doc.blocks[index].html.as_str())
            .collect();

        assert_eq!(
            joined, doc.html,
            "the blocks and the body must never drift apart"
        );
    }

    #[test]
    fn block_levels_and_nesting_match_the_outline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [source(
            "a.md",
            "A",
            "# A\n\n## A1\n\n### A1a\n\n## A2\n\n# B\n\n## B1\n",
        )];

        let build = build_site("Site", dir.path(), &docs);
        let doc = &build.bundle.docs[0];

        // Depth-first over the outline, in the order both structures store.
        fn flatten(entries: &[TocEntry], out: &mut Vec<(String, u32)>) {
            for entry in entries {
                out.push((entry.id.clone(), entry.level));
                flatten(&entry.children, out);
            }
        }

        let mut outline = Vec::new();
        flatten(&doc.toc, &mut outline);

        assert_eq!(
            doc.blocks
                .iter()
                .map(|block| (block.id.clone(), block.level))
                .collect::<Vec<_>>(),
            outline,
            "the blocks and the outline must describe the same headings"
        );
        assert_eq!(
            doc.blocks[0].subtree,
            [0, 1, 2, 3],
            "A and everything under it"
        );
        assert_eq!(doc.blocks[4].subtree, [4, 5], "B and everything under it");
    }

    #[test]
    fn a_deep_outline_does_not_duplicate_markup_in_the_payload() {
        let dir = tempfile::tempdir().expect("temp dir");
        // Six nested headings, each with its own paragraph: the outline is as
        // deep as Markdown allows.
        let source_text = "# L1\n\none\n\n## L2\n\ntwo\n\n### L3\n\nthree\n\n\
             #### L4\n\nfour\n\n##### L5\n\nfive\n\n###### L6\n\nsix\n";
        let docs = [source("a.md", "A", source_text)];

        let build = build_site("Site", dir.path(), &docs);
        let doc = &build.bundle.docs[0];

        assert_eq!(doc.blocks.len(), 6, "one block per heading");

        // Every paragraph appears exactly once, so the block markup costs one
        // copy of the body no matter how deep the nesting goes.
        let markup: usize = doc.blocks.iter().map(|block| block.html.len()).sum();
        assert_eq!(
            markup,
            doc.html.len(),
            "the body is serialised once, not once per ancestor"
        );

        let deepest = doc.blocks.last().expect("the last block");
        assert_eq!(deepest.subtree, [5], "the deepest chapter has no children");
        assert_eq!(
            doc.blocks[0].subtree,
            [0, 1, 2, 3, 4, 5],
            "the root spans every block below it"
        );
    }

    #[test]
    fn a_block_reference_to_a_chapter_of_another_document_resolves() {
        let dir = tempfile::tempdir().expect("temp dir");
        let docs = [
            source("a.md", "A", "[b](b.md#Details)\n"),
            source("b.md", "B", "# B\n\n## Details\n\ntext\n"),
        ];

        let build = build_site("Site", dir.path(), &docs);

        assert!(
            build.bundle.docs[0]
                .html
                .contains("href=\"#/doc/b.md#details\""),
            "the route carries the heading id, not the author's spelling: {}",
            build.bundle.docs[0].html
        );
        assert!(
            build.diagnostics.is_empty(),
            "a chapter of a later document must resolve: {:?}",
            build.diagnostics
        );
    }

    /// Object keys as owned `&str`s, in the order the map iterates them.
    fn keys(object: &serde_json::Map<String, serde_json::Value>) -> Vec<&str> {
        object.keys().map(String::as_str).collect()
    }
}
