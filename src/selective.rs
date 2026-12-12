//! Selective export: shrink a fully assembled build to the documents the
//! author named.
//!
//! The stage runs after the assembly and before the sealing pass, on the
//! whole [`SiteBuild`]: the entries of the `export` setting are matched
//! against the scanned document ids (a bare stem is completed with `.md` or
//! `.markdown`, exactly like `home`), the kept set is expanded by the
//! `export-depth` link levels along the resolved edge graph, and everything
//! else is pruned — the documents, their front matter, the edges, the tag
//! aggregation, the asset table and the counters. A `home` outside the kept
//! set becomes a warning and the reader falls back to its first document.
//!
//! Pruning happens before sealing on purpose: a document that is not part of
//! the selection never reaches the sealing pass, so its assets stay out of
//! the artifact in the clear, and an entry that matches no document is a
//! hard error that leaves no output behind.
//!
//! Pure: no I/O and no clock; the shrink of one assembled build is a pure
//! function of the selection.

use std::collections::BTreeSet;

use crate::assets::ASSET_PLACEHOLDER_PREFIX;
use crate::error::{Error, Result};
use crate::options::normalize_candidate;
use crate::scan::Diagnostic;
use crate::site::{SiteBuild, Stats, build_categories, build_tags};
use crate::writers::placeholder_hashes;

/// Shrink `build` to the documents `selection` names plus, at deeper
/// settings, the documents those link to.
///
/// `depth` counts the link levels beyond the named documents: `1` keeps the
/// named documents and their assets only, `2` also keeps everything they
/// link to, and so on. An entry that matches no scanned document is a hard
/// [`Error::InvalidInput`]; a `home` outside the kept set is a warning and
/// is dropped from the payload.
pub fn apply(
    build: &mut SiteBuild,
    selection: &[String],
    depth: u32,
    favicon_href: &str,
) -> Result<()> {
    let keep = keep_set(build, selection, depth)?;
    prune(build, &keep, favicon_href);
    Ok(())
}

/// The document ids the selection keeps, in the order the selection names
/// them first and the edge graph adds the rest.
///
/// The named entries are matched like `home`: first verbatim against the
/// scanned ids, then with a `.md` and finally a `.markdown` suffix
/// completed, so an author can spell a document either way.
fn keep_set(build: &SiteBuild, selection: &[String], depth: u32) -> Result<BTreeSet<String>> {
    let ids: BTreeSet<&str> = build
        .bundle
        .docs
        .iter()
        .map(|doc| doc.id.as_str())
        .collect();

    let mut selected: Vec<String> = Vec::new();
    for raw in selection {
        let candidate = normalize_candidate(raw);
        let matched = resolve_candidate(&candidate, &ids).ok_or_else(|| {
            Error::InvalidInput(format!(
                "'export' entry '{candidate}' does not match any document"
            ))
        })?;
        if !selected.contains(&matched) {
            selected.push(matched);
        }
    }

    // Depth `1` keeps the named documents only, so the walk runs
    // `depth - 1` times over the resolved edges; a level that reaches
    // nothing ends the walk early.
    let mut keep: BTreeSet<String> = selected.into_iter().collect();
    let mut frontier = keep.clone();
    for _ in 1..depth {
        let mut reached = BTreeSet::new();
        for edge in &build.bundle.edges {
            if frontier.contains(&edge.from) && !keep.contains(&edge.to) {
                reached.insert(edge.to.clone());
            }
        }
        if reached.is_empty() {
            break;
        }
        keep.extend(reached.iter().cloned());
        frontier = reached;
    }
    Ok(keep)
}

/// Complete a normalized entry to the scanned id it names, if any.
fn resolve_candidate(candidate: &str, ids: &BTreeSet<&str>) -> Option<String> {
    [
        candidate.to_string(),
        format!("{candidate}.md"),
        format!("{candidate}.markdown"),
    ]
    .into_iter()
    .find(|spelling| ids.contains(spelling.as_str()))
}

/// Shrink the documents, the front matter, the edges, the tags, the assets
/// and the counters of `build` to the kept set.
///
/// The front matter list is parallel to the document list, so both are
/// filtered by the same index; the edges keep only the ones that stay fully
/// inside the kept set, and the tag aggregation is rebuilt from the kept
/// documents the way the assembly built it, so the payload keeps its shape.
/// The assets are the ones the kept documents still address plus the
/// favicon, whose placeholder the table must keep because the writers
/// expand it outside any document body.
fn prune(build: &mut SiteBuild, keep: &BTreeSet<String>, favicon_href: &str) {
    let front_matters = std::mem::take(&mut build.front_matters);
    build.bundle.docs.retain(|doc| keep.contains(&doc.id));
    build.front_matters = front_matters
        .into_iter()
        .zip(&build.bundle.docs)
        .flat_map(|(front_matter, doc)| keep.contains(&doc.id).then_some(front_matter))
        .collect();

    build
        .bundle
        .edges
        .retain(|edge| keep.contains(&edge.from) && keep.contains(&edge.to));

    let tag_pairs: Vec<(String, String)> = build
        .bundle
        .docs
        .iter()
        .flat_map(|doc| doc.tags.iter().cloned().map(|tag| (tag, doc.id.clone())))
        .collect();
    build.bundle.tags = build_tags(&tag_pairs);
    let category_pairs: Vec<(String, String)> = build
        .bundle
        .docs
        .iter()
        .flat_map(|doc| {
            doc.categories
                .iter()
                .cloned()
                .map(|category| (category, doc.id.clone()))
        })
        .collect();
    build.bundle.categories = build_categories(&category_pairs);

    let favicon_hash = favicon_href
        .strip_prefix(ASSET_PLACEHOLDER_PREFIX)
        .unwrap_or(favicon_href);
    let mut hashes: BTreeSet<&str> = BTreeSet::new();
    hashes.insert(favicon_hash);
    for doc in &build.bundle.docs {
        hashes.extend(placeholder_hashes(&doc.html));
        for block in &doc.blocks {
            hashes.extend(placeholder_hashes(&block.html));
        }
    }
    build.assets.retain(|hash| hashes.contains(hash));

    build.bundle.stats = Stats {
        documents: build.bundle.docs.len(),
        assets: build.assets.len(),
        asset_bytes: build.assets.total_bytes(),
    };

    // A `home` outside the selection would point the reader at a document
    // the artifact never carries: warn and let the reader fall back to its
    // first document, exactly as it does without a configuration.
    let home = build.bundle.home.clone();
    if let Some(home) = home
        && !keep.contains(&home)
    {
        build.diagnostics.push(Diagnostic::warning(format!(
            "export: home '{home}' is not part of the selection"
        )));
        build.bundle.home = None;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::scan::{DocMeta, SourceDoc};
    use crate::site::build_site;

    use super::*;

    /// Build a site of three documents — `a.md` links `b.md`, `b.md` links
    /// `c.md` — where each document carries its own image and `a.md` and
    /// `c.md` declare one tag each. Returns the favicon placeholder the
    /// pipeline registers, beside the build, the way the pipeline hands
    /// them over.
    fn fixture(dir: &Path) -> (SiteBuild, String) {
        std::fs::create_dir_all(dir.join("img")).expect("create image directory");
        for (name, bytes) in [
            ("img/a.svg", b"<svg>a</svg>" as &[u8]),
            ("img/b.svg", b"<svg>b</svg>"),
            ("img/c.svg", b"<svg>c</svg>"),
        ] {
            std::fs::write(dir.join(name), bytes).expect("write asset");
        }
        let docs = [
            SourceDoc {
                id: "a.md".to_string(),
                path: dir.join("a.md"),
                title: "A".to_string(),
                metadata: DocMeta {
                    tags: vec!["alpha".to_string()],
                    ..DocMeta::default()
                },
                text: "# A\n\n![a](img/a.svg)\n\n[b](b.md)\n".to_string(),
            },
            SourceDoc {
                id: "b.md".to_string(),
                path: dir.join("b.md"),
                title: "B".to_string(),
                metadata: DocMeta::default(),
                text: "# B\n\n![b](img/b.svg)\n\n[c](c.md)\n".to_string(),
            },
            SourceDoc {
                id: "c.md".to_string(),
                path: dir.join("c.md"),
                title: "C".to_string(),
                metadata: DocMeta {
                    tags: vec!["alpha".to_string()],
                    ..DocMeta::default()
                },
                text: "# C\n\n![c](img/c.svg)\n".to_string(),
            },
        ];
        let mut build = build_site("Site", dir, &docs);
        let favicon = build.register_favicon("logo.svg", b"<svg/>");
        build.bundle.home = Some("a.md".to_string());
        (build, favicon)
    }

    #[test]
    fn the_default_depth_keeps_the_named_documents_and_their_assets_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        apply(&mut build, &["a.md".to_string()], 1, &favicon).expect("the selection resolves");

        let ids: Vec<&str> = build
            .bundle
            .docs
            .iter()
            .map(|doc| doc.id.as_str())
            .collect();
        assert_eq!(ids, ["a.md"]);
        assert!(
            build.bundle.edges.is_empty(),
            "the link to b.md leaves with the pruned target"
        );
        assert_eq!(build.bundle.tags.len(), 1, "only a.md's tag survives");
        assert_eq!(build.bundle.tags[0].docs, ["a.md"]);
        assert_eq!(
            build.bundle.stats,
            Stats {
                documents: 1,
                assets: 2,
                asset_bytes: 12 + 6,
            },
            "a.md's image plus the favicon"
        );
        assert!(
            build.bundle.docs[0].html.contains("wikicc-asset:"),
            "the kept document keeps its asset placeholder"
        );
    }

    #[test]
    fn a_deeper_depth_pulls_in_the_linked_documents() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        apply(&mut build, &["a.md".to_string()], 2, &favicon).expect("the selection resolves");

        let ids: Vec<&str> = build
            .bundle
            .docs
            .iter()
            .map(|doc| doc.id.as_str())
            .collect();
        assert_eq!(ids, ["a.md", "b.md"], "one link level past the selection");
        assert_eq!(build.bundle.edges.len(), 1, "a.md -> b.md");
        assert_eq!(build.bundle.stats.documents, 2);
    }

    #[test]
    fn an_entry_that_matches_no_document_is_a_hard_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        let error =
            apply(&mut build, &["gone.md".to_string()], 1, &favicon).expect_err("no such doc");

        assert_eq!(
            error.to_string(),
            "'export' entry 'gone.md' does not match any document"
        );
    }

    #[test]
    fn entries_are_matched_like_home_with_a_completed_suffix() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        apply(&mut build, &["a".to_string()], 1, &favicon).expect("the stem completes");

        let ids: Vec<&str> = build
            .bundle
            .docs
            .iter()
            .map(|doc| doc.id.as_str())
            .collect();
        assert_eq!(ids, ["a.md"]);
    }

    #[test]
    fn a_home_outside_the_selection_warns_and_falls_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        apply(&mut build, &["c.md".to_string()], 1, &favicon).expect("the selection resolves");

        assert_eq!(
            build.bundle.home, None,
            "the dropped home leaves the payload"
        );
        assert_eq!(build.warning_count(), 1);
        assert!(
            build.diagnostics[0]
                .message
                .contains("export: home 'a.md' is not part of the selection"),
            "unexpected message: {:?}",
            build.diagnostics
        );
    }

    #[test]
    fn a_home_inside_the_selection_stays() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());

        apply(&mut build, &["a.md".to_string()], 2, &favicon).expect("the selection resolves");

        assert_eq!(build.bundle.home.as_deref(), Some("a.md"));
        assert!(build.diagnostics.is_empty(), "no warning for a kept home");
    }

    #[test]
    fn the_front_matter_stays_parallel_to_the_documents() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut build, favicon) = fixture(dir.path());
        // Mark the front matter so the indices are observable.
        for (index, doc) in build.bundle.docs.iter().enumerate() {
            let marker = format!("front-{index}-{}", doc.id);
            build.front_matters[index] = Some(marker);
        }

        apply(&mut build, &["a.md".to_string()], 1, &favicon).expect("the selection resolves");

        assert_eq!(
            build.front_matters,
            [Some("front-0-a.md".to_string())],
            "a.md is the first scanned document, so its front matter is the first slot"
        );
    }
}
