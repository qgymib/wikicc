//! `html-dir` writer: `index.html` plus an `assets/` folder.
//!
//! This is the `html-dir` writer described in `docs/design.md`. The page is the same rendered reader as
//! the single-file format; the only difference is addressing. Every
//! `wikicc-asset:<hash>` placeholder becomes `assets/<hash>.<ext>`, a path that
//! is relative to `index.html`, and the bytes travel as sibling entries of the
//! in-memory artifact the disk sink lays out:
//!
//! ```text
//! dist/
//! ├── index.html
//! └── assets/
//!     ├── 1f0c…e9.svg
//!     └── 7ab3…42.png
//! ```
//!
//! The reader keeps its hash routes, so the base URL never changes while the
//! user navigates; relative addresses therefore resolve from the directory the
//! page was opened from and the whole folder can be copied, zipped or served
//! statically without rewriting anything.
//!
//! The expansion runs first: an unknown hash fails before the artifact exists,
//! so no sink — disk or memory — can ever receive a partial output.
//! `AssetTable` iterates in hash order, so two builds of the same input
//! produce byte-identical artifacts.

use crate::error::{Error, Result};
use crate::options::OutputFormat;
use crate::render::RenderedOutput;
use crate::site::SiteBuild;

use super::{Artifact, HTML_FILE_NAME, SiteWriter, asset_relative_path, expand_placeholders};

/// Writer for [`OutputFormat::HtmlDir`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HtmlDirWriter;

impl SiteWriter for HtmlDirWriter {
    fn format(&self) -> OutputFormat {
        OutputFormat::HtmlDir
    }

    fn emit(&self, build: &SiteBuild, rendered: &RenderedOutput) -> Result<Artifact> {
        let page = match rendered {
            RenderedOutput::Page(page) => page,
            _ => {
                return Err(Error::Render(
                    "the html-dir writer received a pages render".to_string(),
                ));
            }
        };

        // Expanding first keeps the "fail before producing" guarantee: a page
        // that references an unregistered resource produces no artifact.
        let (html, _) = expand_placeholders(&page.html, &build.assets, |asset, sink| {
            sink.push_str(&asset_relative_path(asset));
            Ok(())
        })?;

        let mut artifact = Artifact::new();
        artifact.set_asset_count(build.assets.len());
        // Hash order, so the layout is independent of discovery order.
        for (_, asset) in build.assets.iter() {
            artifact.insert(asset_relative_path(asset), asset.bytes.clone());
        }
        artifact.insert(HTML_FILE_NAME, html.into_bytes());

        Ok(artifact)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::assets::AssetTable;
    use crate::render::RenderedSite;
    use crate::site::{SiteBundle, Stats};
    use crate::writers::ASSETS_DIR_NAME;

    /// Wrap a rendered page the way the pipeline hands it over.
    fn page(html: impl Into<String>) -> RenderedOutput {
        RenderedOutput::Page(RenderedSite { html: html.into() })
    }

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

    /// Rendered page that references every hash in `hashes` once.
    fn page_with(hashes: &[String]) -> RenderedOutput {
        let images: String = hashes
            .iter()
            .map(|hash| format!("<img src=\"wikicc-asset:{hash}\">"))
            .collect();

        page(format!("<html><body>{images}</body></html>"))
    }

    #[test]
    fn the_writer_declares_its_format() {
        assert_eq!(HtmlDirWriter.format(), OutputFormat::HtmlDir);
    }

    #[test]
    fn a_pages_render_is_refused_instead_of_emitted() {
        let (build, _) = build_with(&[]);
        let rendered = RenderedOutput::Pages(crate::render::RenderedPages {
            shell: RenderedSite {
                html: "<html></html>".to_string(),
            },
            chunks: Vec::new(),
            search_json: "{}".to_string(),
        });

        let error = HtmlDirWriter
            .emit(&build, &rendered)
            .expect_err("mismatched render");

        assert!(
            error.to_string().contains("pages render"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn an_extensionless_text_asset_is_stored_with_a_txt_extension() {
        let (build, hashes) = build_with(&[("LICENSE", b"GPL-3.0-only\n")]);

        let artifact = HtmlDirWriter
            .emit(&build, &page_with(&hashes))
            .expect("emit");

        assert_eq!(
            artifact
                .get(&format!("{ASSETS_DIR_NAME}/{}.txt", hashes[0]))
                .expect("asset bytes"),
            b"GPL-3.0-only\n",
            "the sniffed text asset is stored with the extension its MIME maps to"
        );
    }

    #[test]
    fn the_artifact_holds_the_page_and_one_file_per_asset() {
        let (build, hashes) = build_with(&[("logo.svg", b"<svg/>"), ("pic.png", b"png")]);

        let artifact = HtmlDirWriter
            .emit(&build, &page_with(&hashes))
            .expect("emit");

        assert_eq!(artifact.len(), 3);
        assert_eq!(
            artifact
                .get(&format!("assets/{}.svg", hashes[0]))
                .expect("svg asset"),
            b"<svg/>"
        );
        assert_eq!(
            artifact
                .get(&format!("assets/{}.png", hashes[1]))
                .expect("png asset"),
            b"png"
        );
        assert!(artifact.get(HTML_FILE_NAME).is_some());
    }

    #[test]
    fn identical_content_is_stored_once() {
        let (build, hashes) = build_with(&[("a/logo.svg", b"<svg/>"), ("b/copy.svg", b"<svg/>")]);

        let artifact = HtmlDirWriter
            .emit(&build, &page_with(&hashes))
            .expect("emit");

        assert_eq!(hashes[0], hashes[1], "same bytes, same hash");
        assert!(artifact.get(&format!("assets/{}.svg", hashes[0])).is_some());
        let report = artifact.report();
        assert_eq!(report.assets, 1);
        assert_eq!(report.files, 2, "the page plus the one deduplicated asset");
    }

    #[test]
    fn placeholders_become_relative_asset_addresses() {
        let (build, hashes) = build_with(&[("logo.svg", b"<svg/>")]);
        let rendered = page(format!(
            "<img src=\"wikicc-asset:{hash}\"><img src=\"wikicc-asset:{hash}\">",
            hash = hashes[0]
        ));

        let artifact = HtmlDirWriter.emit(&build, &rendered).expect("emit");

        let html = String::from_utf8(artifact.get(HTML_FILE_NAME).expect("page").to_vec())
            .expect("utf-8 page");
        let expected = format!("<img src=\"assets/{}.svg\">", hashes[0]);
        assert_eq!(html, format!("{expected}{expected}"));
        assert!(!html.contains("wikicc-asset:"));
    }

    #[test]
    fn a_site_without_assets_produces_only_the_page() {
        let (build, _) = build_with(&[]);
        let rendered = page("<html></html>");

        let artifact = HtmlDirWriter.emit(&build, &rendered).expect("emit");

        assert_eq!(artifact.len(), 1);
        let report = artifact.report();
        assert_eq!(report.files, 1);
        assert_eq!(report.assets, 0);
    }

    #[test]
    fn the_report_counts_the_page_and_every_asset() {
        let (build, hashes) = build_with(&[("a.svg", b"<svg/>"), ("b.bin", &[0u8, 1, 2, 3])]);

        let artifact = HtmlDirWriter
            .emit(&build, &page_with(&hashes))
            .expect("emit");
        let page_len = artifact.get(HTML_FILE_NAME).expect("page").len() as u64;

        let report = artifact.report();
        assert_eq!(report.files, 3);
        assert_eq!(report.assets, 2);
        assert_eq!(
            report.bytes,
            page_len + 6 + 4,
            "the report counts the bytes the artifact carries"
        );
    }

    #[test]
    fn asset_bytes_are_stored_verbatim() {
        let bytes: Vec<u8> = (0..=255u8).collect();
        let (build, hashes) = build_with(&[("blob.bin", &bytes)]);

        let artifact = HtmlDirWriter
            .emit(&build, &page_with(&hashes))
            .expect("emit");

        assert_eq!(
            artifact
                .get(&format!("assets/{}.bin", hashes[0]))
                .expect("asset bytes"),
            bytes,
            "html-dir stores the original bytes, not an encoding of them"
        );
    }

    #[test]
    fn an_unknown_placeholder_fails_the_emit() {
        let (build, _) = build_with(&[("logo.svg", b"<svg/>")]);
        let rendered = page("<img src=\"wikicc-asset:0000000000000000\">");

        let error = HtmlDirWriter
            .emit(&build, &rendered)
            .expect_err("unknown placeholder");

        assert!(
            error.to_string().contains("unknown asset placeholder"),
            "unexpected message: {error}"
        );
    }

    #[test]
    fn the_page_is_utf8_without_a_bom() {
        let (build, _) = build_with(&[]);
        let rendered = page("<p>说明</p>");

        let artifact = HtmlDirWriter.emit(&build, &rendered).expect("emit");

        let bytes = artifact.get(HTML_FILE_NAME).expect("page");
        assert_eq!(bytes, "<p>说明</p>".as_bytes());
        assert_ne!(bytes.get(..3), Some(&b"\xEF\xBB\xBF"[..]));
    }
}
