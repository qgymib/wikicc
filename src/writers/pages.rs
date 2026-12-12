//! `pages` writer: a shell page, one JSON chunk per document, a search
//! corpus file and the content-addressed `assets/` folder.
//!
//! This is the `pages` writer described in `docs/design.md`. The artifact
//! is a static site for an HTTP host (GitHub Pages and any other static
//! server): the shell `index.html` carries the reader and the document
//! manifest, and every document's content travels in its own chunk file that
//! the reader fetches only when the reader navigates to it:
//!
//! ```text
//! dist/
//! ├── index.html            ← shell: styles, script bundle, manifest
//! ├── search.json           ← the search corpus, fetched on first global search
//! ├── pages/
//! │   ├── a.md.json         ← one chunk per document
//! │   └── guide/
//! │       └── intro.md.json
//! └── assets/
//!     └── 1f0c…e9.svg
//! ```
//!
//! Chunk file names derive from the document id alone (percent-encoded
//! segment by segment, exactly as the reader's router encodes ids), so a name
//! never changes across builds and a cached shell never points at a file a
//! redeploy removed; freshness travels in the manifest's per-document content
//! hash instead. The names are safe on Windows, in URLs and on static hosts.
//!
//! The expansion runs first: every chunk's and the shell's placeholders are
//! expanded before the artifact is built (an unknown hash fails before a
//! single entry exists), so no sink — disk or memory — can ever receive a
//! partial output. `AssetTable` iterates in hash order and chunks follow scan
//! order, so two builds of the same input produce byte-identical artifacts.
//! This is also the layout `--serve` builds into memory: the reader already
//! speaks it, so the HTTP server answers from the same bytes a static host
//! would have carried.

use crate::error::{Error, Result};
use crate::options::OutputFormat;
use crate::render::{RenderedOutput, SEARCH_FILE_NAME};
use crate::site::SiteBuild;

use super::{Artifact, HTML_FILE_NAME, SiteWriter, asset_relative_path, expand_placeholders};

/// Writer for [`OutputFormat::Pages`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PagesWriter;

impl SiteWriter for PagesWriter {
    fn format(&self) -> OutputFormat {
        OutputFormat::Pages
    }

    fn emit(&self, build: &SiteBuild, rendered: &RenderedOutput) -> Result<Artifact> {
        let pages = match rendered {
            RenderedOutput::Pages(pages) => pages,
            _ => {
                return Err(Error::Render(
                    "the pages writer received a shell render".to_string(),
                ));
            }
        };

        let mut artifact = Artifact::new();
        artifact.set_asset_count(build.assets.len());

        // Expanding every chunk first keeps the "fail before producing"
        // guarantee: a chunk that references an unregistered resource produces
        // no artifact at all. The chunk names are already forward-slash URL
        // paths relative to `index.html`, which is exactly the artifact key.
        for chunk in &pages.chunks {
            let (json, _) = expand_placeholders(&chunk.json, &build.assets, |asset, sink| {
                sink.push_str(&asset_relative_path(asset));
                Ok(())
            })?;
            artifact.insert(chunk.name.as_str(), json.into_bytes());
        }

        // The shell carries the favicon placeholder in its head, so it is
        // expanded like the chunks — still before anything is produced.
        let (shell_html, _) =
            expand_placeholders(&pages.shell.html, &build.assets, |asset, sink| {
                sink.push_str(&asset_relative_path(asset));
                Ok(())
            })?;

        // Hash order, so the layout is independent of discovery order.
        for (_, asset) in build.assets.iter() {
            artifact.insert(asset_relative_path(asset), asset.bytes.clone());
        }

        // The corpus exists even for an empty site, so the layout of the
        // artifact never depends on the content it carries.
        artifact.insert(SEARCH_FILE_NAME, pages.search_json.as_bytes().to_vec());
        artifact.insert(HTML_FILE_NAME, shell_html.into_bytes());

        Ok(artifact)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::assets::AssetTable;
    use crate::render::{RenderedPages, RenderedSite, chunk_file_name};
    use crate::site::{SiteBundle, Stats};

    /// Build whose assets are the given `(file name, content)` pairs.
    fn build_with(assets: &[(&str, &[u8])]) -> (SiteBuild, Vec<String>) {
        let mut table = AssetTable::new();
        let mut hashes = Vec::new();

        for (name, content) in assets {
            hashes.push(table.insert_bytes(Path::new(name), content.to_vec()));
        }

        let build = SiteBuild {
            bundle: SiteBundle {
                v: crate::site::PAYLOAD_FORMAT_VERSION,
                title: "Site".to_string(),
                home: None,
                language: None,
                docs: Vec::new(),
                edges: Vec::new(),
                tags: Vec::new(),
                categories: Vec::new(),
                stats: Stats::default(),
            },
            front_matters: Vec::new(),
            assets: table,
            diagnostics: Vec::new(),
        };

        (build, hashes)
    }

    /// A rendered pages output with `chunk_count` empty chunks and a corpus.
    fn pages_with(chunk_count: usize) -> RenderedPages {
        let chunks = (0..chunk_count)
            .map(|index| crate::render::ChunkArtifact {
                name: chunk_file_name(&format!("doc{index}.md")),
                hash: "0000000000000000".to_string(),
                json: format!(r#"{{"id":"doc{index}.md"}}"#),
            })
            .collect();

        RenderedPages {
            shell: RenderedSite {
                html: "<html></html>".to_string(),
            },
            chunks,
            search_json: r#"{"docs":[]}"#.to_string(),
        }
    }

    /// The artifact keys, sorted — the layout the artifact carries.
    fn keys(artifact: &Artifact) -> Vec<String> {
        let mut keys: Vec<String> = artifact.iter().map(|(path, _)| path.to_string()).collect();
        keys.sort();
        keys
    }

    #[test]
    fn the_writer_declares_its_format() {
        assert_eq!(PagesWriter.format(), OutputFormat::Pages);
    }

    #[test]
    fn a_shell_render_is_refused_instead_of_emitted() {
        let (build, _) = build_with(&[]);
        let rendered = RenderedOutput::Page(RenderedSite {
            html: "<html></html>".to_string(),
        });

        let error = PagesWriter
            .emit(&build, &rendered)
            .expect_err("mismatched render");

        assert!(
            error.to_string().contains("shell render"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn the_layout_is_shell_chunks_corpus_and_assets() {
        let (build, hashes) = build_with(&[("logo.svg", b"<svg/>")]);
        let rendered = RenderedOutput::Pages(pages_with(2));

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        // The shell, the corpus, two chunks and one asset.
        assert_eq!(artifact.len(), 5);
        let report = artifact.report();
        assert_eq!(report.files, 5);
        assert_eq!(report.assets, 1);
        assert_eq!(
            keys(&artifact),
            [
                format!("assets/{}.svg", hashes[0]),
                HTML_FILE_NAME.to_string(),
                "pages/doc0.md.json".to_string(),
                "pages/doc1.md.json".to_string(),
                SEARCH_FILE_NAME.to_string(),
            ]
        );
        assert_eq!(
            artifact.get("pages/doc0.md.json").expect("chunk"),
            br#"{"id":"doc0.md"}"#
        );
        assert_eq!(
            artifact.get(SEARCH_FILE_NAME).expect("corpus"),
            br#"{"docs":[]}"#
        );
        assert_eq!(
            artifact
                .get(&format!("assets/{}.svg", hashes[0]))
                .expect("asset"),
            b"<svg/>"
        );
        assert_eq!(
            report.bytes,
            13 + 11 + 16 + 16 + 6,
            "the report counts the bytes the artifact carries"
        );
    }

    #[test]
    fn nested_ids_become_nested_chunk_paths() {
        let (build, _) = build_with(&[]);
        let mut pages = pages_with(0);
        pages.chunks.push(crate::render::ChunkArtifact {
            name: chunk_file_name("guide/intro.md"),
            hash: "0000000000000000".to_string(),
            json: r#"{"id":"guide/intro.md"}"#.to_string(),
        });
        let rendered = RenderedOutput::Pages(pages);

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        assert_eq!(
            artifact
                .get("pages/guide/intro.md.json")
                .expect("nested chunk"),
            br#"{"id":"guide/intro.md"}"#,
            "the chunk name is already a forward-slash URL path"
        );
    }

    #[test]
    fn an_empty_site_holds_shell_and_corpus_but_no_pages_nor_assets() {
        let (build, _) = build_with(&[]);
        let rendered = RenderedOutput::Pages(pages_with(0));

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        assert_eq!(artifact.len(), 2);
        assert_eq!(
            keys(&artifact),
            [HTML_FILE_NAME.to_string(), SEARCH_FILE_NAME.to_string()],
            "an empty chunk or asset section would only look like a broken build"
        );
    }

    #[test]
    fn placeholders_become_relative_asset_addresses_in_chunks() {
        let (build, hashes) = build_with(&[("logo.svg", b"<svg/>")]);
        let mut pages = pages_with(0);
        pages.chunks.push(crate::render::ChunkArtifact {
            name: chunk_file_name("a.md"),
            hash: "0000000000000000".to_string(),
            json: format!(r#"{{"html":"<img src=\"wikicc-asset:{0}\">"}}"#, hashes[0]),
        });
        let rendered = RenderedOutput::Pages(pages);

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        let chunk = String::from_utf8(artifact.get("pages/a.md.json").expect("chunk").to_vec())
            .expect("utf-8 chunk");
        assert_eq!(
            chunk,
            format!(r#"{{"html":"<img src=\"assets/{}.svg\">"}}"#, hashes[0])
        );
        assert!(!chunk.contains("wikicc-asset:"));
    }

    #[test]
    fn the_shell_placeholders_become_relative_asset_addresses() {
        let (build, hashes) = build_with(&[("logo.svg", b"<svg/>")]);
        let mut pages = pages_with(0);
        pages.shell = RenderedSite {
            html: format!(r#"<link rel="icon" href="wikicc-asset:{}">"#, hashes[0]),
        };
        let rendered = RenderedOutput::Pages(pages);

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        let shell = String::from_utf8(artifact.get(HTML_FILE_NAME).expect("shell").to_vec())
            .expect("utf-8 shell");
        assert_eq!(
            shell,
            format!(r#"<link rel="icon" href="assets/{}.svg">"#, hashes[0]),
            "the favicon link addresses the asset the artifact carries next to the page"
        );
        assert!(!shell.contains("wikicc-asset:"));
    }

    #[test]
    fn an_unknown_placeholder_in_the_shell_fails_the_emit() {
        let (build, _) = build_with(&[]);
        let mut pages = pages_with(0);
        pages.shell = RenderedSite {
            html: r#"<link rel="icon" href="wikicc-asset:0000000000000000">"#.to_string(),
        };
        let rendered = RenderedOutput::Pages(pages);

        let error = PagesWriter
            .emit(&build, &rendered)
            .expect_err("unknown placeholder in the shell");

        assert!(
            error.to_string().contains("unknown asset placeholder"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn an_unknown_placeholder_in_a_chunk_fails_the_emit() {
        let (build, _) = build_with(&[]);
        let mut pages = pages_with(0);
        pages.chunks.push(crate::render::ChunkArtifact {
            name: chunk_file_name("a.md"),
            hash: "0000000000000000".to_string(),
            json: r#"{"html":"<img src=\"wikicc-asset:0000000000000000\">"}"#.to_string(),
        });
        let rendered = RenderedOutput::Pages(pages);

        let error = PagesWriter
            .emit(&build, &rendered)
            .expect_err("unknown placeholder");

        assert!(
            error.to_string().contains("unknown asset placeholder"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn every_entry_is_utf8_without_a_bom() {
        let (build, _) = build_with(&[]);
        let mut pages = pages_with(0);
        pages.chunks.push(crate::render::ChunkArtifact {
            name: chunk_file_name("中文.md"),
            hash: "0000000000000000".to_string(),
            json: r#"{"text":"说明"}"#.to_string(),
        });
        pages.search_json = r#"{"docs":[{"text":"说明"}]}"#.to_string();
        pages.shell = RenderedSite {
            html: "<p>说明</p>".to_string(),
        };
        let rendered = RenderedOutput::Pages(pages);

        let artifact = PagesWriter.emit(&build, &rendered).expect("emit");

        for (path, bytes) in artifact.iter() {
            assert_ne!(
                bytes.get(..3),
                Some(&b"\xEF\xBB\xBF"[..]),
                "{path} carries a BOM"
            );
            let text = String::from_utf8(bytes.to_vec()).expect("valid utf-8");
            assert!(text.contains('说'), "{path} keeps the text verbatim");
        }
    }
}
