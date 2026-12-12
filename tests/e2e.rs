//! End-to-end assertions for the reader.
//!
//! Two layers live here:
//!
//! - the first half observes the page through the library pipeline
//!   (`scan` → `build_site` → `render_site`), which is where the markup, the
//!   payload and the bundled script are asserted;
//! - the second half drives the compiled binary, which is the only way to check
//!   the artifacts of the three formats, the reproducibility of a build, the
//!   `--strict` gate and the exit codes.
//!
//! Both halves use the committed fixtures under `tests/fixtures`, so the suite
//! needs no network access: `npm ci` has already staged the front-end
//! dependencies the bundle is built from.

use std::path::{Path, PathBuf};

use assert_cmd::Command;

use wikicc::options::OutputFormat;
use wikicc::render::{PAGES_DIR_NAME, SEARCH_FILE_NAME};
use wikicc::scan::scan;
use wikicc::site::build_site;
use wikicc::writers::{ASSETS_DIR_NAME, HTML_FILE_NAME};
use wikicc::{
    APP_BUNDLE, DEFAULT_FAVICON, DEFAULT_FAVICON_NAME, RenderedSite, SHELL_CSS, SiteBundle,
    asset_hash, light_theme_css, render_site, theme_css,
};

/// Prefix of the opaque asset placeholder the writers replace.
const ASSET_PREFIX: &str = "wikicc-asset:";

/// Start of the element that carries the payload.
const PAYLOAD_OPEN: &str = r#"<script id="wikicc-payload" type="application/json">"#;

/// The committed site fixture, which is `--strict` clean.
fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("site")
}

/// Scan `root` and assemble its payload, exactly as the binary does.
///
/// The favicon is registered the way the pipeline does, so the page mirrors
/// what the binary renders.
fn build(root: &Path, title: &str) -> SiteBundle {
    let report = scan(root, &root.join("dist")).expect("scan");
    let mut build = build_site(title, root, &report.docs);
    build.register_favicon(DEFAULT_FAVICON_NAME, DEFAULT_FAVICON);
    build.bundle
}

/// The placeholder the registered default favicon carries in a page.
fn favicon_href() -> String {
    format!("{ASSET_PREFIX}{}", asset_hash(DEFAULT_FAVICON))
}

fn render(bundle: &SiteBundle) -> RenderedSite {
    render_site(bundle, &favicon_href()).expect("the shell renders")
}

/// Payload text embedded in a rendered page.
fn payload_of(html: &str) -> &str {
    let start = html.find(PAYLOAD_OPEN).expect("payload element") + PAYLOAD_OPEN.len();
    let end = html[start..].find("</script>").expect("payload end") + start;

    &html[start..end]
}

#[test]
fn the_page_carries_every_required_marker() {
    let page = render(&build(&fixture_root(), "Fixture"));

    for marker in [
        r#"id="doc-list""#,
        r#"id="doc-content""#,
        r#"id="graph-local""#,
        r#"id="graph-global""#,
        r#"id="graph-fit-local""#,
        r#"id="graph-fit-global""#,
        r#"id="backlinks""#,
        r#"id="backlinks-toggle""#,
        r#"id="backlinks-panel""#,
        r#"id="toc""#,
        r#"id="theme-toggle""#,
        r#"id="search-toggle""#,
        r#"id="search-panel""#,
        r#"id="wikicc-payload""#,
    ] {
        assert!(page.html.contains(marker), "missing {marker}");
    }

    assert!(
        !page.html.contains(r#"id="doc-filter""#),
        "the sidebar carries no permanent search field: searching is the panel's job"
    );
}

#[test]
fn the_search_button_lives_in_the_right_rail() {
    let page = render(&build(&fixture_root(), "Fixture"));

    // Searching belongs to the whole reader, not to one panel: the button is
    // the right rail's own control, and the panel it opens is a child of the
    // app that follows the rail instead of living inside the graph panel.
    let rail = page
        .html
        .find(r#"class="rail rail-end""#)
        .expect("right rail");
    let button = page
        .html
        .find(r#"id="search-toggle""#)
        .expect("search button");
    let panel = page
        .html
        .find(r#"id="search-panel""#)
        .expect("search panel");
    let graph = page
        .html
        .find(r#"<div class="graph" id="graph-local">"#)
        .expect("graph box");

    assert!(rail < button, "the button belongs to the right rail");
    assert!(button < panel, "the panel follows the button that opens it");
    assert!(
        graph < panel,
        "the panel is a sibling of the panels, not a child of the graph panel"
    );
    assert!(
        !page.html.contains("graph-toolbar"),
        "the graph panel no longer carries a search row"
    );
    assert!(
        page.html.contains(r#"aria-controls="search-panel""#),
        "the button names the panel it controls"
    );
    assert!(
        page.html.contains(r#"aria-expanded="false""#),
        "the button starts out describing a closed panel"
    );
}

#[test]
fn the_search_panel_stays_outside_the_article_column() {
    let page = render(&build(&fixture_root(), "Fixture"));

    // The hover preview listens to the article column alone. The search panel
    // shows whole documents with their links, and a reader hovering one of
    // those links is reading the dialog, not asking for a chapter popover — so
    // the panel stays a sibling of the column, never a descendant of it, or
    // the column's listeners would open a popover inside the dialog.
    let column = page
        .html
        .find(r#"<main class="content" id="doc-content""#)
        .expect("article column");
    let column_end = column + page.html[column..].find("</main>").expect("column ends");
    let panel = page
        .html
        .find(r#"id="search-panel""#)
        .expect("search panel");

    assert!(
        panel > column_end,
        "the panel is written after the column closes, never inside it"
    );
}

#[test]
fn the_right_rail_reads_search_theme_graph_backlinks() {
    let page = render(&build(&fixture_root(), "Fixture"));

    // The theme is an app-level control like search, so both sit at the
    // rail's head, and the floating window's switches follow: search, the
    // theme, the global graph, the local graph, the backlinks, top to
    // bottom — one switch per view, the way the left rail carries one switch
    // per sidebar view. The outline's switch answers for the sidebar's
    // views, so it lives in the left rail; the sidebar header is left
    // holding nothing but the site title.
    let rail = page
        .html
        .find(r#"class="rail rail-end""#)
        .expect("right rail");
    let search = page
        .html
        .find(r#"id="search-toggle""#)
        .expect("search button");
    let local = page
        .html
        .find(r#"id="graph-local-toggle""#)
        .expect("local graph switch");
    let global = page
        .html
        .find(r#"id="graph-global-toggle""#)
        .expect("global graph switch");
    let theme = page
        .html
        .find(r#"id="theme-toggle""#)
        .expect("theme button");
    let backlinks = page
        .html
        .find(r#"id="backlinks-toggle""#)
        .expect("backlinks switch");
    let header = page
        .html
        .find(r#"class="sidebar-header""#)
        .expect("sidebar header");
    let header_end = page.html[header..]
        .find("</header>")
        .expect("sidebar header end")
        + header;

    assert!(rail < search, "search belongs to the right rail");
    assert!(
        search < theme && theme < global && global < local && local < backlinks,
        "the rail reads search, the theme, the graphs and the backlinks last"
    );
    assert!(
        !page.html[header..header_end].contains("theme-toggle"),
        "the sidebar header keeps nothing but the site title"
    );
}

#[test]
fn the_switches_live_in_the_leftmost_rail() {
    let page = render(&build(&fixture_root(), "Fixture"));

    // The leftmost strip of the page is a bar of its own, and the switches
    // that answer for the sidebar's views live in it: the drawer's toggle
    // and the collapse switch select the document list — the drawer's
    // toggle on the phone, the collapse switch on the wider layouts — and
    // the outline's switch under them selects the chapter outline. The rail
    // never moves with the sidebar, so the controls sit at the page's
    // top-left whether a view is out or put away.
    let rail = page.html.find(r#"class="rail""#).expect("rail");
    let drawer = page
        .html
        .find(r#"id="sidebar-toggle""#)
        .expect("drawer toggle");
    let collapse = page
        .html
        .find(r#"id="sidebar-collapse""#)
        .expect("collapse switch");
    let outline = page
        .html
        .find(r#"id="outline-toggle""#)
        .expect("outline switch");
    let sidebar = page.html.find(r#"class="sidebar""#).expect("sidebar");

    assert!(rail < drawer, "the drawer's toggle belongs to the rail");
    assert!(
        drawer < collapse,
        "the collapse switch is the rail's second button"
    );
    assert!(
        collapse < outline,
        "the outline switch is the rail's third button"
    );
    assert!(
        outline < sidebar,
        "the rail precedes the region whose views it trades"
    );
    assert!(
        page.html.contains(r#"aria-controls="sidebar""#),
        "the switches name the region they show and hide"
    );
    assert!(
        !page.html.contains("icon-collapse") && !page.html.contains("icon-expand"),
        "each switch carries one state-neutral glyph: the accessible answer carries the state"
    );
}

#[test]
fn a_hidden_document_list_folds_without_leaving_the_grid() {
    // The list folds with `visibility`, not `display`: it keeps the grid cell
    // it was already placed in while the shared `--sidebar-width` narrows to
    // nothing, so the article takes the room and the rail and the panels keep
    // their columns without their placement being spelled out. The phone's
    // drawer never answers the attribute, and the rail never leaves at all —
    // the switch has to outlive the list it switches.
    let css = SHELL_CSS;
    let app = rule_of(css, ".app {");
    assert!(
        app.contains("var(--rail-width)") && app.contains("var(--sidebar-width)"),
        "the page's columns start at the rail, then the list: {app}"
    );

    let wide = media_block(css, "min-width: 641px");

    // The graph's panels are a floating window, no part of the grid: anchored
    // to the viewport's top right just inside the right rail, out of the
    // page's flow, so showing or hiding them never moves a column.
    let inspector = main_inspector_rule(css);
    assert_eq!(
        declaration(inspector, "position"),
        Some("fixed"),
        "the panels hang above the page, out of the grid's flow: {inspector}"
    );
    assert_eq!(
        declaration(inspector, "max-height"),
        Some("80vh"),
        "the window never spans the page's full height: {inspector}"
    );
    assert!(
        declaration(inspector, "width").is_some_and(|w| w.contains("min(760px")),
        "the window keeps a reading-friendly width of its own: {inspector}"
    );
    let collapsed = rule_of(wide, "body[data-sidebar=\"hidden\"] {");
    assert_eq!(
        declaration(collapsed, "--sidebar-width"),
        Some("0px"),
        "the attribute gives the list's room back: {collapsed}"
    );
    let folded = rule_of(wide, "body[data-sidebar=\"hidden\"] .sidebar {");
    assert_eq!(declaration(folded, "visibility"), Some("hidden"));
    assert_eq!(declaration(folded, "padding"), Some("0"));
    assert_eq!(declaration(folded, "border-right"), Some("0"));

    // The list's switch shares its rule with the outline's and the graph's —
    // all rail furniture, shown wherever the layout has rails at all.
    let switches = rule_of(wide, "#sidebar-collapse,");
    assert_eq!(
        declaration(switches, "display"),
        Some("inline-flex"),
        "the rails' switches show wherever the layout has rails: {switches}"
    );
    assert!(
        switches.contains("#graph-local-toggle")
            && switches.contains("#graph-global-toggle")
            && switches.contains("#outline-toggle"),
        "the panels' switches come back with the list's own: {switches}"
    );
    let base_hidden = rule_of(css, "#sidebar-toggle,");
    assert!(
        base_hidden.contains("#sidebar-collapse")
            && base_hidden.contains("#graph-local-toggle")
            && base_hidden.contains("#graph-global-toggle")
            && base_hidden.contains("#outline-toggle"),
        "all five rail switches start hidden and come back by width: {base_hidden}"
    );

    let drawer = media_block(css, "max-width: 640px");
    assert!(
        !drawer.contains("data-sidebar"),
        "the drawer's widths never answer the wide layout's attribute"
    );
    assert!(
        !drawer.contains("#sidebar-collapse"),
        "the drawer is closed by its own toggle, not by the rail's switch"
    );
    assert!(
        drawer.contains("#sidebar-toggle"),
        "the drawer's toggle comes back in the left rail"
    );
    assert!(
        drawer.contains("#outline-toggle"),
        "the outline's switch comes back on the phone too: the drawer carries both views"
    );
    assert!(
        !drawer.contains(".rail {"),
        "the rail itself never leaves the phone: only its switch changes"
    );
    let app = rule_of(drawer, ".app {");
    assert!(
        app.contains("var(--rail-width) minmax(0, 1fr) var(--rail-width)"),
        "the phone's grid keeps a rail at each edge: {app}"
    );
    let end = rule_of(drawer, ".rail-end {");
    assert_eq!(
        declaration(end, "grid-column"),
        Some("3"),
        "the right rail closes the phone's three-column grid: {end}"
    );
}

#[test]
fn the_sidebar_holds_the_list_and_the_outline_under_their_switches() {
    // The sidebar is one column with two views: the document list and the
    // chapter outline. The rail's switches trade them through one body
    // attribute, so only one view shows at a time and a second press on the
    // showing switch folds the column the way the list folds today. The
    // graph keeps its own switch in the right rail: one attribute hides it
    // alone, and putting it away folds the floating window.
    let page = render(&build(&fixture_root(), "Fixture"));
    let css = SHELL_CSS;

    // The outline panel lives in the sidebar now, after the document list
    // and before the column of panels; its switch sits in the left rail, and
    // the right rail opens with the reader's app-level controls, the
    // floating window's switches after them.
    let list = page.html.find(r#"id="doc-list""#).expect("document list");
    let outline_panel = page.html.find(r#"id="toc-panel""#).expect("outline panel");
    let inspector = page
        .html
        .find(r#"class="inspector""#)
        .expect("panel column");
    let rail = page
        .html
        .find(r#"class="rail rail-end""#)
        .expect("right rail");
    let search = page
        .html
        .find(r#"id="search-toggle""#)
        .expect("search switch");
    let local = page
        .html
        .find(r#"id="graph-local-toggle""#)
        .expect("local graph switch");
    let global = page
        .html
        .find(r#"id="graph-global-toggle""#)
        .expect("global graph switch");
    let backlinks = page
        .html
        .find(r#"id="backlinks-toggle""#)
        .expect("backlinks switch");
    let theme = page
        .html
        .find(r#"id="theme-toggle""#)
        .expect("theme switch");
    assert!(
        list < outline_panel && outline_panel < inspector && inspector < rail,
        "the outline shares the sidebar's column, the graph keeps its own"
    );
    assert!(
        rail < search && search < theme && theme < global && global < local && local < backlinks,
        "the rail reads search, theme, the graphs and the backlinks last"
    );

    // One panel per view, and no mode switch left over: the split is between
    // three panels and their three rail switches, not a mode inside one
    // panel.
    let local_panel = page.html.find(r#"id="graph-local-panel""#);
    let global_panel = page.html.find(r#"id="graph-global-panel""#);
    let backlinks_panel = page.html.find(r#"id="backlinks-panel""#);
    assert!(
        local_panel.is_some() && global_panel.is_some() && backlinks_panel.is_some(),
        "the floating window holds one panel per view"
    );
    assert!(
        !page.html.contains("graph-mode"),
        "the mode switch is gone; the rail's switches answer for the views"
    );

    // Both graph switches start offering their views: the floating window
    // waits for a switch, so neither switch is lit before a press.
    let head = &page.html[local..];
    let head = &head[..head.find('>').expect("the switch's open tag ends")];
    assert!(
        head.contains(r#"aria-controls="graph-local-panel""#)
            && head.contains(r#"aria-expanded="false""#)
            && head.contains("Show local graph"),
        "the local switch names its panel and starts offering it: {head}"
    );

    let head = &page.html[global..];
    let head = &head[..head.find('>').expect("the switch's open tag ends")];
    assert!(
        head.contains(r#"aria-controls="graph-global-panel""#)
            && head.contains(r#"aria-expanded="false""#)
            && head.contains("Show global graph"),
        "the global switch names its panel and starts offering it: {head}"
    );

    let head = &page.html[backlinks..];
    let head = &head[..head.find('>').expect("the switch's open tag ends")];
    assert!(
        head.contains(r#"aria-controls="backlinks-panel""#)
            && head.contains(r#"aria-expanded="false""#)
            && head.contains("Show backlinks"),
        "the backlinks switch names its panel and starts offering it: {head}"
    );

    // The outline's switch starts offering the view: the list is what a page
    // shows before a press, so the switch is unlit and says what it brings.
    let outline_switch = page
        .html
        .find(r#"id="outline-toggle""#)
        .expect("outline switch");
    let head = &page.html[outline_switch..];
    let head = &head[..head.find('>').expect("the switch's open tag ends")];
    assert!(
        head.contains(r#"aria-controls="toc-panel""#)
            && head.contains(r#"aria-expanded="false""#)
            && head.contains("Show outline panel"),
        "the outline's switch names its panel and starts offering it: {head}"
    );

    assert!(
        !page.html.contains("inspector-tab") && !page.html.contains(r#"data-panel="toc""#),
        "the views' switching lives in the rail, not in a tablist"
    );

    // The grid books the page with rails at both edges: its four columns end
    // where they began, in a rail's width, and the graph's floating window
    // takes no column of its own.
    let app = rule_of(css, ".app {");
    // The formatter wraps a long value across lines, so the column template
    // is compared with every whitespace squeezed out of both sides.
    let squeezed = app
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>();
    assert!(
        squeezed.contains("var(--rail-width)var(--sidebar-width)minmax(0,1fr)var(--rail-width)"),
        "the grid is bookended by the two rails: {app}"
    );
    assert!(
        !app.contains("--inspector-width"),
        "the panels are no column of the grid: {app}"
    );

    // The right rail is the left one mirrored: its column is named, its rule
    // runs on the side that faces the page, and nothing else of the strip is
    // restated — the surface, the sticky height and the light variants are the
    // left rail's own rules, shared through the class.
    let rail = rule_of(css, ".rail-end {");
    assert_eq!(
        declaration(rail, "grid-column"),
        Some("4"),
        "the rail closes the grid at the far edge: {rail}"
    );
    assert_eq!(
        declaration(rail, "border-right"),
        Some("0"),
        "the strip's rule runs on the side that faces the page: {rail}"
    );
    assert_eq!(
        declaration(rail, "border-left"),
        Some("1px solid var(--border)"),
        "the strip's rule runs on the side that faces the page: {rail}"
    );

    // One body attribute trades the sidebar's views: the list is the default,
    // the attribute hides the list with it, and the outline takes the column's
    // height the way the list held it.
    let view_off = rule_of(css, ".sidebar .toc-panel {");
    assert_eq!(
        declaration(view_off, "display"),
        Some("none"),
        "the page's first view is the document list: {view_off}"
    );
    let swapped = rule_of(css, r#"body[data-side-view="outline"] .side-docs {"#);
    assert_eq!(
        declaration(swapped, "display"),
        Some("none"),
        "the outline's view takes the list's place: {swapped}"
    );
    let shown = rule_of(
        css,
        r#"body[data-side-view="outline"] .sidebar .toc-panel {"#,
    );
    assert_eq!(
        declaration(shown, "display"),
        Some("flex"),
        "the outline's view fills the column like the list does: {shown}"
    );

    // One panel per view, one at a time: one body attribute picks the view the
    // window shows, and the other panels step out of the flow. The page's
    // markup carries no attribute at all — the local view is the state a
    // reader starts in — so every rule reads the negation, and a view the
    // window gains costs one rule, not a rewrite of the others'.
    let local_off = rule_of(
        css,
        r#"body:not([data-graph-view="local"]) #graph-local-panel {"#,
    );
    assert_eq!(
        declaration(local_off, "display"),
        Some("none"),
        "the page's first view is the local graph: {local_off}"
    );
    let global_off = rule_of(
        css,
        r#"body:not([data-graph-view="global"]) #graph-global-panel {"#,
    );
    assert_eq!(
        declaration(global_off, "display"),
        Some("none"),
        "the global panel waits for its switch: {global_off}"
    );
    let backlinks_off = rule_of(
        css,
        r#"body:not([data-graph-view="backlinks"]) #backlinks-panel {"#,
    );
    assert_eq!(
        declaration(backlinks_off, "display"),
        Some("none"),
        "the backlinks panel waits for its switch: {backlinks_off}"
    );
    let categories_off = rule_of(
        css,
        r#"body:not([data-graph-view="categories"]) #categories-panel {"#,
    );
    assert_eq!(
        declaration(categories_off, "display"),
        Some("none"),
        "the categories panel waits for its switch: {categories_off}"
    );

    // The graph's fold attribute takes the whole floating window out, wherever
    // the layout has rails; the outline answers to the side view now, so no
    // panel attribute names it any more. The window is no part of the grid,
    // so the fold is one `display: none` and no column narrows anywhere.
    let wide = media_block(css, "min-width: 641px");
    let graph_hidden = rule_of(wide, r#"body[data-graph="hidden"] .inspector {"#);
    assert_eq!(
        declaration(graph_hidden, "display"),
        Some("none"),
        "a switch puts its own panel away: {graph_hidden}"
    );
    let gate = rule_of(wide, r#"body:not([data-graph-view]) .inspector {"#);
    assert_eq!(
        declaration(gate, "display"),
        Some("none"),
        "before the script runs the window waits for the view attribute: {gate}"
    );
    assert!(
        !css.contains("--inspector-width"),
        "the floating window answers to no column token anywhere"
    );
    assert!(
        !css.contains("data-outline"),
        "the outline answers to the side view, not to a panel attribute"
    );

    // The phone shows whichever graph view the attribute picked and answers
    // to no switch for the column; the side switches answer there, so the
    // drawer carries both views.
    let drawer = media_block(css, "max-width: 640px");
    assert!(
        !drawer.contains("data-graph"),
        "the phone shows the picked graph view and answers to no switch for the column"
    );
    assert!(
        drawer.contains("#outline-toggle"),
        "the outline's switch answers on the phone, where the drawer carries both views"
    );
}

#[test]
fn the_backlinks_panel_is_the_floating_window_s_third_view() {
    // The floating window answers for the two graphs and for the list of
    // what points at the document being read: the panel sits beside the
    // graphs in the markup, its switch sits between theirs and the theme's,
    // and the list it carries is a nav of its own, named for what it lists.
    let page = render(&build(&fixture_root(), "Fixture"));
    let css = SHELL_CSS;

    let inspector = page
        .html
        .find(r#"class="inspector""#)
        .expect("floating window");
    let global_panel = page
        .html
        .find(r#"id="graph-global-panel""#)
        .expect("global graph panel");
    let backlinks_panel = page
        .html
        .find(r#"id="backlinks-panel""#)
        .expect("backlinks panel");
    assert!(
        inspector < global_panel && global_panel < backlinks_panel,
        "the backlinks panel is the window's third view, after the graphs"
    );
    assert!(
        backlinks_panel
            < page
                .html
                .find(r#"class="rail rail-end""#)
                .expect("right rail"),
        "the panel lives in the floating window, not past it"
    );

    assert!(
        page.html
            .contains(r#"id="backlinks-heading">Backlinks</h2>"#),
        "the panel names itself for what it lists"
    );
    assert!(
        page.html
            .contains(r#"<nav class="backlinks" id="backlinks" aria-label="Backlinks">"#),
        "the list is a nav of its own"
    );
    assert!(
        !page.html.contains("backlinks-fit"),
        "a list needs no fit control; the graphs keep theirs"
    );

    // The list borrows the document list's link language, and a document
    // without sources is answered with a line of its own instead of an
    // empty box.
    let link = rule_of(css, ".backlink {");
    assert_eq!(
        declaration(link, "text-decoration"),
        Some("none"),
        "the rows are links that read as rows: {link}"
    );
    let empty = rule_of(css, ".backlinks-empty {");
    assert_eq!(
        declaration(empty, "color"),
        Some("var(--text-dim)"),
        "the empty answer speaks in the dim the panels use: {empty}"
    );
}

#[test]
fn the_page_is_a_utf8_html_document() {
    let page = render(&build(&fixture_root(), "Fixture"));

    assert!(page.html.starts_with("<!DOCTYPE html>"));
    assert!(page.html.contains(r#"<meta charset="utf-8">"#));
    assert!(page.html.contains(r#"<html lang="en">"#));
}

#[test]
fn the_page_carries_the_configured_language() {
    // A site built in Chinese names its language in the page's `lang`
    // attribute and the payload both; a site that names none keeps the
    // English page and a payload without the key, exactly as earlier
    // builds wrote them.
    let mut zh = build(&fixture_root(), "Fixture");
    zh.language = Some("zh".to_string());
    let page = render(&zh);

    assert!(page.html.contains(r#"<html lang="zh">"#));
    let value: serde_json::Value =
        serde_json::from_str(payload_of(&page.html)).expect("payload is valid JSON");
    assert_eq!(value["language"], "zh");

    let plain = render(&build(&fixture_root(), "Fixture"));
    assert!(plain.html.contains(r#"<html lang="en">"#));
    let plain_value: serde_json::Value =
        serde_json::from_str(payload_of(&plain.html)).expect("payload is valid JSON");
    assert!(
        plain_value.get("language").is_none(),
        "no setting means no language key"
    );
}

#[test]
fn the_payload_is_embedded_and_parses() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);
    let value: serde_json::Value =
        serde_json::from_str(payload_of(&page.html)).expect("payload is valid JSON");

    assert_eq!(value["title"], "Fixture");
    assert_eq!(value["docs"].as_array().map(Vec::len), Some(3));
    assert_eq!(value["edges"].as_array().map(Vec::len), Some(3));
    assert_eq!(value["docs"][0]["id"], "README.md");
    assert_eq!(
        value["stats"]["documents"].as_u64(),
        Some(bundle.docs.len() as u64)
    );
}

#[test]
fn the_payload_is_escaped_for_the_script_element() {
    let page = render(&build(&fixture_root(), "Fixture"));
    let payload = payload_of(&page.html);

    assert!(!payload.contains('<'), "the payload must not carry raw '<'");
    assert!(!payload.contains("</script"));
    assert_eq!(
        page.html.matches("</script>").count(),
        2,
        "only the payload element and the script bundle may close"
    );
}

#[test]
fn assets_stay_as_placeholders_for_the_writers() {
    let page = render(&build(&fixture_root(), "Fixture"));

    assert!(
        page.html.contains(ASSET_PREFIX),
        "the writers address assets through {ASSET_PREFIX}<hash>"
    );
}

#[test]
fn tables_are_emitted_and_hooked_for_enhancement() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);
    let readme = bundle.doc("README.md").expect("README is compiled");

    // The document HTML lives inside the payload, where `<` is escaped as
    // `\u003c`, so the table is asserted on the bundle rather than the page.
    assert!(readme.html.contains("<table"), "html: {}", readme.html);
    assert!(readme.html.contains("<thead>"), "html: {}", readme.html);
    assert!(
        page.html.contains("data-wikicc-table"),
        "the table enhancement must be bundled into the page"
    );
    assert!(
        page.html.contains("data-wikicc-locked-widths"),
        "the column-width pin must be bundled into the page"
    );
    assert!(
        page.html.contains("No matching rows"),
        "the empty-filter placeholder must be bundled into the page"
    );
    assert!(
        page.html.contains("table-filter-toggle"),
        "the per-column filter button must be bundled into the page"
    );
    assert!(
        page.html.contains("Search values"),
        "the filter panel's value search must be bundled into the page"
    );
    assert!(
        page.html.contains("table-filter-confirm"),
        "the filter panel's commit button must be bundled into the page"
    );
    assert!(
        page.html.contains("Apply"),
        "the filter panel must expose the label of its commit button"
    );
}

#[test]
fn the_link_graph_is_rendered_by_the_page_instead_of_a_placeholder() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);

    assert!(
        !page
            .html
            .contains("The link graph is not available in this build."),
        "the placeholder hint must be gone once the graph is implemented"
    );

    // The graph is built at runtime from the payload, so the page only has to
    // carry the renderer and the hooks it looks for. The layout engine itself
    // is proven by `build.rs`, which cannot produce a bundle without it.
    for marker in [
        "graph-node",
        "graph-edge",
        "graph-label",
        "graph-viewport",
        "wikicc-graph-arrow",
    ] {
        assert!(
            page.html.contains(marker),
            "the graph module is missing {marker}"
        );
    }

    assert_eq!(
        bundle.edges.len(),
        3,
        "the fixture has three edges for the graph to draw"
    );
}

/// The declarations of one rule, `selector` included, without needing a real
/// CSS parser: the sheet is hand-written in one declaration per line, so the
/// block is the text between its opening brace and the next closing one.
fn rule_of<'a>(css: &'a str, selector: &str) -> &'a str {
    let start = css
        .find(selector)
        .unwrap_or_else(|| panic!("no {selector}"));
    let open = css[start..].find('{').expect("rule body") + start;
    let close = css[open..].find('}').expect("rule end") + open;

    &css[start..close]
}

/// The last declaration of `property` in a block, which is the one a cascade
/// inside the block would apply.
fn declaration<'a>(block: &'a str, property: &str) -> Option<&'a str> {
    block
        .lines()
        .filter_map(|line| {
            let (name, value) = line.trim_end_matches(';').trim().split_once(':')?;
            (name == property).then(|| value.trim())
        })
        .next_back()
}

/// The markup with every run of whitespace collapsed to one space, so a
/// fragment several attributes long can be matched across the wrapped lines
/// the template formatter spreads its tags over.
fn squeezed(html: &str) -> String {
    html.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_panel_window_is_painted_from_the_shared_surface() {
    // The floating window is one surface painted from two stops, and its rule
    // has a token of its own. Asserted as a contract because a seam is
    // invisible once it is wrong — only a hue step and a broken line remain.
    let css = SHELL_CSS;

    assert!(
        css.contains("--shell-top:") && css.contains("--shell-bottom:"),
        "the window's surface is defined by shared tokens"
    );
    assert!(
        css.contains("--shell-line:"),
        "the window's rule has a token of its own"
    );
    assert_eq!(
        css.matches("--shell-top:").count(),
        3,
        "dark, explicit light and system light each declare the column surface"
    );

    let window = main_inspector_rule(css);
    assert_eq!(
        declaration(window, "border"),
        Some("1px solid var(--shell-line)"),
        "the window's frame runs all the way around it"
    );
    assert!(
        declaration(window, "background")
            .is_some_and(|value| value.contains("--shell-top") && value.contains("--shell-bottom")),
        "the window is painted from both stops of the shared surface: {window}"
    );
}

#[test]
fn the_panels_keep_a_stable_right_edge() {
    // The inspector's scrollbar would steal 8px of the panels' right edge only
    // while the content overflows, drifting that edge as documents change
    // height. A stable gutter pins the edge in every scroll state.
    let css = SHELL_CSS;

    let inspector = main_inspector_rule(css);
    assert_eq!(
        declaration(inspector, "scrollbar-gutter"),
        Some("stable"),
        "the panels' right edge holds still whether or not the scrollbar shows"
    );

    // The concession is the phone's: the static section there no longer
    // scrolls, so it reserves no empty strip.
    let narrow = media_block(css, "max-width: 640px");
    let inspector = rule_of(narrow, ".inspector {");
    assert_eq!(
        declaration(inspector, "scrollbar-gutter"),
        Some("auto"),
        "the static section reserves no empty strip"
    );
}

#[test]
fn the_search_panel_opens_as_a_centered_dialog() {
    // The reader asked the whole reader to find something, so the panel is a
    // dialog that takes most of the page and sits in its middle — not the
    // corner drop-down it once was. `inset` plus `margin: auto` is what
    // centres a fixed box without transforms, which the opening animation
    // keeps for itself.
    let css = SHELL_CSS;
    let panel = rule_of(css, ".search-panel {");

    assert_eq!(declaration(panel, "position"), Some("fixed"));
    assert_eq!(declaration(panel, "inset"), Some("0"));
    assert_eq!(declaration(panel, "margin"), Some("auto"));

    // Two limits, whichever is smaller: the pixel ceiling is what a large
    // screen gets, the viewport share is what a mid-size screen gets. The
    // limits live in the sheet's shared tokens — the content viewer's window
    // takes the same fields — and both are pinned here so growing the dialog
    // cannot silently shrink again.
    assert_eq!(
        declaration(panel, "width"),
        Some("var(--dialog-width)"),
        "the dialog takes the shared dialog width"
    );
    assert_eq!(
        declaration(panel, "height"),
        Some("var(--dialog-height)"),
        "the dialog takes the shared dialog height"
    );

    let tokens = rule_of(css, ":root {");
    let width = declaration(tokens, "--dialog-width").expect("dialog width token");
    assert!(
        width.starts_with("min(") && width.contains("1920px") && width.contains("98vw"),
        "the dialog spans nearly the whole viewport: {width}"
    );
    let height = declaration(tokens, "--dialog-height").expect("dialog height token");
    assert!(
        height.starts_with("min(") && height.contains("1155px") && height.contains("97vh"),
        "the dialog fills nearly all of the viewport's height: {height}"
    );

    // While the dialog is up, one translucent layer sits between the reader
    // and the page: the app's own pseudo-element, keyed on the open panel, a
    // layer under the dialog itself.
    let dim = ".app:has(.search-panel:not([hidden]))::after";
    let backdrop = rule_of(css, &format!("{dim} {{"));
    assert_eq!(
        declaration(backdrop, "position"),
        Some("fixed"),
        "the dim covers the viewport, not the app's box"
    );
    let layer: u32 = declaration(backdrop, "z-index")
        .expect("dim layer")
        .parse()
        .expect("numeric z-index");
    let panel_layer: u32 = declaration(panel, "z-index")
        .expect("panel layer")
        .parse()
        .expect("numeric z-index");
    assert!(layer < panel_layer, "the dialog stays above the dim");

    // Light themes dim with a lighter hand, in both the explicit and the
    // system-following variant; printing takes the dim away with the panel.
    assert_eq!(
        css.matches(dim).count(),
        4,
        "dark, explicit light, system light and the print opt-out declare the dim"
    );
    assert!(css.contains(&format!(":root[data-theme=\"light\"] {dim}")));
    assert!(css.contains(&format!(":root:not([data-theme=\"dark\"]) {dim}")));

    // Down the breakpoints the dialog keeps a fixed margin instead of a share
    // of the viewport, so the smaller the window the closer it is to filling
    // it.
    let narrow = media_block(css, "max-width: 900px");
    let panel = rule_of(narrow, ".search-panel {");
    assert_eq!(
        declaration(panel, "width"),
        Some("calc(100vw - 16px)"),
        "the dialog fills the narrow screen but for one margin"
    );
    assert_eq!(declaration(panel, "height"), Some("calc(100vh - 16px)"));

    let smallest = media_block(css, "max-width: 640px");
    let panel = rule_of(smallest, ".search-panel {");
    assert_eq!(
        declaration(panel, "width"),
        Some("calc(100vw - 12px)"),
        "the smallest screens shrink the margin, not the dialog"
    );
    assert_eq!(declaration(panel, "height"), Some("calc(100dvh - 12px)"));
    assert_eq!(declaration(panel, "border-radius"), Some("12px"));
}

#[test]
fn the_viewer_window_shares_the_dialog_size() {
    // The viewer is the other centered dialog: it takes the search panel's
    // own size fields, so the window a diagram opens in is exactly the window
    // a search opens in, and growing one cannot leave the other behind.
    let css = SHELL_CSS;
    let window = rule_of(css, ".viewer-window {");

    assert_eq!(
        declaration(window, "width"),
        Some("min(var(--dialog-width), 100%)"),
        "the viewer window takes the shared dialog width, capped by its backdrop"
    );
    assert_eq!(
        declaration(window, "height"),
        Some("min(var(--dialog-height), 100%)"),
        "the viewer window takes the shared dialog height, capped by its backdrop"
    );

    // The backdrop keeps no padding of its own: the shared size's viewport
    // margins are the breathing room, and a padded backdrop would cap the
    // window below the search dialog's reach on every ordinary screen.
    let backdrop = rule_of(css, ".viewer-backdrop {");
    assert_eq!(
        declaration(backdrop, "padding"),
        Some("0"),
        "the backdrop holds the window at the shared dialog's exact box"
    );

    // The phone keeps the viewer's own full-bleed form: it is the page there,
    // not a dialog on it.
    let drawer = media_block(css, "max-width: 640px");
    let window = rule_of(drawer, ".viewer-window {");
    assert_eq!(
        declaration(window, "width"),
        Some("100vw"),
        "on the phone the viewer fills the viewport edge to edge"
    );
    assert_eq!(
        declaration(window, "height"),
        Some("100dvh"),
        "the phone's dynamic viewport height wins the double declaration"
    );
}

#[test]
fn the_mermaid_frame_answers_to_hover_and_keyboard_focus() {
    // Closing the viewer hands the focus back inside the diagram block: the
    // toolbar's button after a keyboard session, the block itself after a
    // pointer one. A `:focus-within` frame would answer both and stay lit
    // forever — the pointer cannot clear a focus state. Keyboard focus
    // still has to light the frame; a pointer session's focus on the block
    // itself must not, and `:focus-visible` — a state only the button can
    // carry there — draws exactly that line.
    let css = SHELL_CSS;

    let frame = rule_of(
        css,
        r#".doc-body pre.mermaid[data-processed="true"]:hover,"#,
    );
    assert_eq!(
        declaration(frame, "border-color"),
        Some("var(--border)"),
        "the hover keeps framing the diagram"
    );
    assert!(
        frame.contains(":has(:focus-visible)"),
        "keyboard focus frames the diagram; a mouse-driven refocus must not"
    );
    assert!(
        !frame.contains("focus-within"),
        "a focus-within frame would stay lit after the viewer closes"
    );

    let toolbar = rule_of(css, ".doc-body pre.mermaid:hover .viewer-hover,");
    assert_eq!(
        declaration(toolbar, "opacity"),
        Some("1"),
        "the hover reveals the toolbar"
    );
    assert_eq!(
        declaration(toolbar, "pointer-events"),
        Some("auto"),
        "the revealed toolbar answers to a press"
    );
    assert!(
        toolbar.contains(":has(:focus-visible)"),
        "keyboard focus reveals the toolbar on the same terms as the frame"
    );
    assert!(
        !toolbar.contains("focus-within"),
        "the toolbar follows the frame's focus rule"
    );

    // The host block holds the focus of a pointer session quietly: it is
    // never in the tab order, so the browser's outline there would be a
    // ring nothing on the page asked for.
    let host = rule_of(css, ".viewer-host:focus,");
    assert_eq!(
        declaration(host, "outline"),
        Some("none"),
        "the host's quiet focus carries no ring of its own"
    );
}

#[test]
fn the_search_panel_stacks_the_list_over_the_document_it_opens() {
    // The list is how the reader navigates; the preview is what they came to
    // read, and it holds the whole document rather than a paragraph cut out
    // of one. They sit on one reading line — field, list, document, top to
    // bottom — and the two below the field keep the 1:2 proportion they held
    // side by side, now as a split of height instead of width.
    let css = SHELL_CSS;
    let panel = rule_of(css, ".search-panel {");
    let field = rule_of(css, ".search-field {");

    assert_eq!(declaration(panel, "display"), Some("grid"));
    assert_eq!(
        declaration(panel, "grid-template-columns"),
        Some("minmax(0, 1fr)"),
        "one column, so every part of the panel is on the same line of sight"
    );
    assert_eq!(
        declaration(panel, "grid-template-rows"),
        Some("auto minmax(0, 1fr) minmax(0, 2fr)"),
        "the field takes its own height, the list a third of the rest and the document two"
    );
    assert!(
        !panel.contains("grid-template-areas"),
        "the order is the markup's: field, then list, then document"
    );
    assert_eq!(
        declaration(field, "border-bottom"),
        Some("1px solid var(--border)"),
        "a rule under the field is where the query stops and the answers start"
    );

    // The two halves of the split are separated by a horizontal rule, because
    // they are now one above the other.
    let preview = rule_of(css, ".search-preview {");
    assert_eq!(
        declaration(preview, "border-top"),
        Some("1px solid var(--border)")
    );
    assert_eq!(declaration(preview, "border-left"), None);
    assert_eq!(
        declaration(preview, "max-height"),
        None,
        "no share of the dialog is reserved for the list"
    );

    // The list scrolls inside its own third: a hundred hits never squeeze the
    // document, and a scrollbar never shifts the rows sideways.
    let results = rule_of(css, ".search-results {");
    assert_eq!(declaration(results, "overflow-y"), Some("auto"));
    assert_eq!(declaration(results, "scrollbar-gutter"), Some("stable"));

    // An empty half names itself in its own middle, and that label leaves as
    // soon as the half holds something.
    let empty = rule_of(css, ".search-empty {");
    assert_eq!(declaration(empty, "display"), Some("flex"));
    assert_eq!(declaration(empty, "align-items"), Some("center"));
    assert_eq!(
        declaration(empty, "justify-content"),
        Some("center"),
        "the label is centred across the half it describes"
    );
}

#[test]
fn a_search_result_reads_as_a_row_of_a_table_of_findings() {
    // The passage leads every line and the file it came from closes it, so the
    // words the reader typed can be compared down one column and the files
    // line up in another.
    let css = SHELL_CSS;
    let row = rule_of(css, ".search-result {");

    assert_eq!(declaration(row, "display"), Some("grid"));
    assert_eq!(
        declaration(row, "grid-template-columns"),
        Some("minmax(0, 1fr) minmax(180px, 260px)"),
        "the passage takes the room left over, the file a fixed share of it"
    );
    assert_eq!(declaration(row, "align-items"), Some("start"));
    assert_eq!(
        declaration(rule_of(css, ".search-result:hover {"), "background"),
        Some("var(--bg-hover)"),
        "the row under the pointer answers before it is picked"
    );

    let context = rule_of(css, ".search-result-context {");
    assert_eq!(
        declaration(context, "grid-column"),
        Some("1"),
        "the passage is the leading column"
    );
    assert_eq!(
        declaration(context, "-webkit-line-clamp"),
        Some("1"),
        "one line on every screen: the window fills the widest line and the \
         cut never takes the highlighted word"
    );

    // The trailing cell is the file itself, one line and one value: it names
    // where the row leads rather than what the document calls itself, because
    // its path already ends in the file's name.
    let path = rule_of(css, ".search-result-path {");
    assert_eq!(
        declaration(path, "grid-column"),
        Some("2"),
        "the file is the trailing column"
    );
    // No rule divides the two columns: they are told apart by their own type
    // and spacing rather than by a drawn line.
    assert_eq!(
        declaration(path, "border-left"),
        None,
        "the row carries no divider between its columns"
    );
    assert_eq!(
        declaration(row, "border-bottom"),
        Some("1px solid var(--border)")
    );
    assert_eq!(declaration(path, "font-size"), Some("11.5px"));
    assert_eq!(
        declaration(path, "color"),
        Some("var(--text-dim)"),
        "the file is a caption, not a title"
    );
    assert_eq!(
        declaration(path, "white-space"),
        Some("nowrap"),
        "path and name stay on one line"
    );
    assert_eq!(declaration(path, "text-overflow"), Some("ellipsis"));

    // A long path gives up its directories, not its file name: truncation
    // follows the writing direction, so the box is right-to-left and the
    // ellipsis lands at the start of the path. No bidi override on top of it:
    // a first-strong-character resolution would turn the paragraph back into
    // a left-to-right one and put the dots at the wrong end.
    assert_eq!(
        declaration(path, "direction"),
        Some("rtl"),
        "the overflow is taken from the front of the path"
    );
    assert_eq!(
        declaration(path, "unicode-bidi"),
        None,
        "the paragraph direction is the box's own, not the text's first strong character"
    );
    assert_eq!(declaration(path, "text-align"), Some("left"));

    // The title of a document is not part of its row at all.
    assert!(
        !css.contains(".search-result-title"),
        "a row names the file, never the document's title"
    );

    // Narrow screens keep the two columns and give the document column up
    // first: the passage is what the row is for.
    let narrow = media_block(css, "max-width: 900px");
    let row = rule_of(narrow, ".search-result {");
    assert_eq!(
        declaration(row, "grid-template-columns"),
        Some("minmax(0, 1fr) minmax(120px, 160px)")
    );
}

#[test]
fn the_search_field_s_button_sits_at_the_field_s_right_edge() {
    // The filter button is the field's one switch now — everything that
    // narrows the search, fields and scope alike, lives in its dropdown — so
    // it sits at the field's right edge, past the clear button, which steps
    // aside for it. The button is a square: one icon, no word to widen it.
    let css = SHELL_CSS;
    let fields = rule_of(css, ".search-fields {");
    assert_eq!(declaration(fields, "right"), Some("8px"));
    assert_eq!(declaration(fields, "position"), Some("absolute"));
    assert_eq!(declaration(fields, "width"), Some("24px"));
    assert_eq!(declaration(fields, "height"), Some("24px"));
    assert_eq!(
        declaration(fields, "padding"),
        Some("0"),
        "the button is a square, not a rectangle stretched by padding"
    );

    let clear = rule_of(css, ".search-clear {");
    assert_eq!(
        declaration(clear, "right"),
        Some("34px"),
        "the clear button steps aside for the filter button"
    );

    let input = rule_of(css, ".search-input {");
    assert_eq!(
        declaration(input, "padding"),
        Some("13px 66px 13px 40px"),
        "the typed words stop short of the two buttons at the right edge"
    );

    // The dropdown hangs from the field's bottom edge, over the results the
    // scope narrows.
    let menu = rule_of(css, ".search-fields-menu {");
    assert_eq!(declaration(menu, "position"), Some("absolute"));
    assert_eq!(declaration(menu, "top"), Some("100%"));

    let hidden_menu = rule_of(css, ".search-fields-menu[hidden] {");
    assert_eq!(declaration(hidden_menu, "display"), Some("none"));

    // The dropdown's one-step actions share a row under the toggles.
    let actions = rule_of(css, ".search-fields-actions {");
    assert_eq!(declaration(actions, "display"), Some("flex"));

    // The menu reads in three sections, a hairline rule between each: the
    // scope switch, the field toggles, the actions — two rules, then.
    let divider = rule_of(css, ".search-fields-divider {");
    assert_eq!(declaration(divider, "height"), Some("1px"));
    assert_eq!(
        declaration(divider, "background"),
        Some("var(--border)"),
        "the rule is the panel's own hairline, not a colour of its own"
    );

    // The scope switch: a pill the reader's eye reads as off in grey and on
    // in the accent, with a knob that travels between the two states.
    let switch_track = rule_of(css, ".search-fields-switch {");
    assert_eq!(declaration(switch_track, "border-radius"), Some("999px"));
    let switch_on = rule_of(
        css,
        ".search-fields-mode[aria-checked=\"true\"] .search-fields-switch {",
    );
    assert_eq!(declaration(switch_on, "background"), Some("var(--accent)"));
    let knob_moved = rule_of(
        css,
        ".search-fields-mode[aria-checked=\"true\"] .search-fields-switch::after {",
    );
    assert_eq!(
        declaration(knob_moved, "transform"),
        Some("translateX(13px)")
    );
}

#[test]
fn the_search_field_carries_one_clear_button_of_its_own() {
    // The field is a `type="search"` input, and the engine answers that with
    // search furniture of its own — a cancel cross that shows while the field
    // is focused and leaves on a blur. The panel already has a clear button,
    // the one that shows while the field holds text and hides when it does
    // not, so the engine's cross would stand beside it: two crosses for one
    // job, and a pair that comes and goes with the focus. The engine's
    // furniture is switched off, and the field's own button is the only one.
    let css = SHELL_CSS;
    let native = rule_of(css, ".search-input::-webkit-search-cancel-button,");

    assert_eq!(
        declaration(native, "-webkit-appearance"),
        Some("none"),
        "the engine's cancel cross is switched off"
    );
    assert_eq!(
        declaration(native, "appearance"),
        Some("none"),
        "the standard spelling is carried alongside the prefixed one"
    );

    // The results button and the decoration are the rest of what the search
    // type hangs on the field; one selector list carries all three, and the
    // sheet says so once.
    assert!(
        css.contains(".search-input::-webkit-search-results-button,"),
        "the results button is switched off with the cross"
    );
    assert!(
        css.contains(".search-input::-webkit-search-decoration {"),
        "the search decoration is switched off with the cross"
    );
}

#[test]
fn the_search_preview_scrolls_the_document_it_shows() {
    // The document is longer than the dialog, so the preview is what scrolls:
    // its own column, on its own, with a gutter held open so switching
    // documents does not shift the text sideways under the reader's eye.
    let css = SHELL_CSS;
    let preview = rule_of(css, ".search-preview {");

    assert_eq!(
        declaration(preview, "overflow-y"),
        Some("auto"),
        "the document scrolls inside the preview"
    );
    assert_eq!(
        declaration(preview, "min-height"),
        Some("0"),
        "the column may shrink, or the scroll would never engage"
    );
    assert_eq!(
        declaration(preview, "overscroll-behavior"),
        Some("contain"),
        "reaching the end of a document does not scroll the page behind it"
    );
    assert_eq!(
        declaration(preview, "scrollbar-gutter"),
        Some("stable"),
        "the reading column keeps its width when the bar comes and goes"
    );
}

#[test]
fn the_article_typography_reaches_the_preview_one_size_down() {
    // The preview inserts the document with the article's own classes, so the
    // typography is the article's; only the measure changes. A column this
    // narrow steps every size down and tightens the spacing to match, and
    // tables scroll sideways rather than pushing the dialog's edge out.
    let css = SHELL_CSS;
    let body = rule_of(css, ".search-preview .doc-body {");

    assert_eq!(
        declaration(body, "font-size"),
        Some("13.5px"),
        "the reading size of a narrow column"
    );
    assert_eq!(declaration(body, "line-height"), Some("1.7"));

    let heading = rule_of(css, ".search-preview .doc-body h2 {");
    assert_eq!(declaration(heading, "font-size"), Some("17px"));

    let table = rule_of(css, ".search-preview .doc-body table {");
    assert_eq!(
        declaration(table, "overflow-x"),
        Some("auto"),
        "a wide table scrolls inside the column"
    );
    assert_eq!(declaration(table, "max-width"), Some("100%"));
}

#[test]
fn a_chapter_arrow_is_quiet_until_the_chapter_is_under_the_pointer() {
    // A reading column full of arrows would be a table of contents, so the
    // arrow is only furniture while the pointer is on its heading — or the
    // keyboard is on the arrow, which is what keeps it reachable. Its
    // visibility follows the fade, or a hidden arrow would still be a click
    // target and a tab stop nobody asked for.
    let css = SHELL_CSS;
    let arrow = rule_of(
        css,
        ".doc-body.chapter-collapsible .chapter-toggle {\n  position: absolute;",
    );

    assert_eq!(declaration(arrow, "position"), Some("absolute"));
    assert_eq!(
        declaration(arrow, "left"),
        Some("-22px"),
        "the arrow hangs flush with the heading's left edge: the pointer \
         crosses from the heading onto the arrow without leaving hover \
         territory, which is what makes it reachable: {arrow}"
    );
    assert_eq!(
        declaration(arrow, "opacity"),
        Some("0"),
        "an arrow that is not being looked at is not there"
    );
    assert_eq!(
        declaration(arrow, "visibility"),
        Some("hidden"),
        "and it is not a click or a tab stop either"
    );

    let shown = css
        .find(".doc-body.chapter-collapsible .chapter-toggle:hover,")
        .expect("the arrow's own states");
    let shown = rule_of(&css[shown..], ".doc-body.chapter-collapsible");
    assert_eq!(declaration(shown, "opacity"), Some("1"));
    assert_eq!(declaration(shown, "visibility"), Some("visible"));

    for level in 1..=6 {
        let selector = format!(".doc-body.chapter-collapsible h{level}:hover .chapter-toggle,");
        assert!(
            css.contains(&selector),
            "the heading's own hover reveals its arrow, at every level: {selector}"
        );
    }
}

#[test]
fn folding_a_chapter_leaves_its_heading_exactly_as_it_was() {
    // The point of folding is the arrow and nothing else: the heading keeps its
    // size, its rule and its spacing, because the chapter's elements are hidden
    // rather than moved. Only the glyph turns, and the button stays put — the
    // pointer that folded a chapter is still on the arrow that unfolds it.
    let css = SHELL_CSS;
    let glyph = rule_of(css, ".chapter-toggle svg {");
    let folded = rule_of(css, ".chapter-toggle[aria-expanded=\"false\"] svg {");

    assert_eq!(
        declaration(glyph, "transform"),
        Some("rotate(90deg)"),
        "the chevron points down while the chapter is open"
    );
    assert_eq!(
        declaration(folded, "transform"),
        Some("none"),
        "and right once it is folded"
    );

    // The body is a grid so the headings hang into the margin the arrows are
    // drawn in, and every element gets a row of its own; the heading keeps a
    // column of its own so its text is not pushed aside for the arrow.
    let body = rule_of(css, ".doc-body.chapter-collapsible {");
    assert_eq!(declaration(body, "display"), Some("grid"));
    assert!(
        declaration(body, "grid-template-columns")
            .is_some_and(|value| value.starts_with("28px minmax(0, 1fr)")),
        "the gutter then the reading column: {body}"
    );

    // The list is one rule over every level; the h2 line inside it is the
    // proof that a heading — not only the narrowest one — is addressed.
    let heading = rule_of(css, ".doc-body.chapter-collapsible > h1,");
    assert_eq!(
        declaration(heading, "grid-column"),
        Some("1 / -1"),
        "the heading starts at the very left edge, where its text does"
    );
    assert!(
        heading.contains(".doc-body.chapter-collapsible > h2,"),
        "every level of heading spans the full width"
    );
    assert_eq!(
        declaration(heading, "position"),
        Some("relative"),
        "the heading is the positioned ancestor its arrow hangs from"
    );

    // Nothing in the sheet folds a chapter by hiding a heading: a folded
    // chapter shows its title.
    assert!(
        !css.contains(".doc-body.chapter-collapsible h2[data-collapsed]"),
        "a folded chapter keeps its heading on screen"
    );
}

#[test]
fn folding_is_the_article_s_own_furniture() {
    // The search dialog reads a click outside itself as a dismissal and the
    // hover preview is a window onto a chapter rather than a place to read one,
    // so neither can fold a document. Both are kept out by scope, not by a
    // runtime test: every rule of the feature hangs off the class only the
    // article asks for.
    let css = SHELL_CSS;

    // The arrow's own rules hang off the article's class, so a document body
    // that did not ask for the arrows has no rule to pick up. The glyph rules
    // are the one exception: they draw nothing until an arrow exists, and only
    // the article builds one.
    let scoped: Vec<&str> = css
        .lines()
        .filter(|line| line.contains(".chapter-toggle"))
        .filter(|line| !line.contains(".chapter-toggle svg"))
        .filter(|line| !line.contains(".chapter-toggle[aria-expanded"))
        .collect();

    assert!(!scoped.is_empty(), "the sheet has rules for the arrows");
    for line in scoped {
        // The print block speaks for the whole sheet — a printed page has no
        // arrows at all — so its plain selector is the documented exception.
        let indented = line.starts_with("  ");
        assert!(
            line.contains(".chapter-collapsible") || indented,
            "the arrow is the article's own furniture: {line}"
        );
    }

    // The body only becomes a grid under the article's class, so the two other
    // document bodies keep the typography's layout untouched.
    assert!(
        css.contains(".doc-body.chapter-collapsible {"),
        "the grid the arrows hang from is the article's alone"
    );

    // Printed paper cannot be folded, and the arrows are not content. The sheet
    // has more than one print block — the banner's early one takes itself off
    // the page too — so the last one is the sheet-wide block the arrows leave
    // with.
    let print_at = css.rfind("@media print").expect("a print block");
    let print = media_block(&css[print_at..], "print");
    assert!(
        print.contains(".chapter-toggle {"),
        "the print rules take the arrows off the page"
    );
    assert!(
        print[print.find(".chapter-toggle {").expect("arrow rule")..]
            .split('}')
            .next()
            .is_some_and(|rule| declaration(rule, "display") == Some("none")),
        "a printed page carries no fold arrows"
    );
}

#[test]
fn a_code_block_carries_a_copy_button_on_its_own_corner() {
    // The button is quiet furniture: it hangs off the block's corner, hidden
    // until the pointer is on the block or the keyboard is on the button, and
    // its reach does not travel with the code the `pre` scrolls sideways.
    let css = SHELL_CSS;

    // The wrapper takes over the block's own margin, so a document that
    // cannot copy is spaced exactly like one that can.
    let wrapper = rule_of(css, ".doc-body .code-block {");
    assert_eq!(declaration(wrapper, "position"), Some("relative"));
    assert_eq!(declaration(wrapper, "margin"), Some("1.3em 0"));

    let block = rule_of(css, ".doc-body .code-block pre {");
    assert_eq!(declaration(block, "margin"), Some("0"));

    let button = rule_of(css, ".doc-body .code-copy {");
    assert_eq!(declaration(button, "position"), Some("absolute"));
    assert_eq!(declaration(button, "top"), Some("8px"));
    assert_eq!(declaration(button, "right"), Some("8px"));
    assert_eq!(
        declaration(button, "user-select"),
        Some("none"),
        "a reader selecting the code by hand never picks up the button's label"
    );
    assert_eq!(
        declaration(button, "opacity"),
        Some("0"),
        "the button is not there until the block is looked at"
    );
    assert_eq!(
        declaration(button, "visibility"),
        Some("hidden"),
        "and an invisible button is not a click target either"
    );

    let shown = rule_of(css, ".doc-body .code-block:hover .code-copy,");
    assert_eq!(declaration(shown, "opacity"), Some("1"));
    assert_eq!(declaration(shown, "visibility"), Some("visible"));

    assert!(
        css.contains(".doc-body .code-copy:focus-visible"),
        "the keyboard reveals the button the way the pointer does"
    );

    let copied = rule_of(css, ".doc-body .code-copy[data-copied] {");
    assert_eq!(
        declaration(copied, "color"),
        Some("var(--accent)"),
        "the copied state speaks in the accent's colour"
    );

    // While the state lasts the glyph is a check, not the sheets: the shape
    // itself says what happened, in the same stroke and the same box.
    let check = rule_of(css, ".code-copy svg .code-copy-check {");
    assert_eq!(
        declaration(check, "display"),
        Some("none"),
        "the resting button draws no check"
    );
    let check_shown = rule_of(css, ".code-copy[data-copied] svg .code-copy-check {");
    assert_eq!(declaration(check_shown, "display"), Some("block"));
    let sheets_hidden = rule_of(css, ".code-copy[data-copied] svg .code-copy-sheets {");
    assert_eq!(declaration(sheets_hidden, "display"), Some("none"));

    // The check is the whole announcement: no word rides beside it.
    assert!(
        !css.contains(".code-copied-note"),
        "the copied state is the glyph and the accent, nothing more"
    );
}

#[test]
fn copying_is_the_article_s_own_furniture() {
    // The hover preview and the search preview are windows onto a document,
    // not places to work on one, so neither carries the buttons. They are kept
    // out by scope, not by a runtime test: every rule of the feature hangs off
    // the article's typography class.
    let css = SHELL_CSS;

    // The glyph rules are the one exception: they draw nothing until a button
    // exists, and only the article builds one.
    let scoped: Vec<&str> = css
        .lines()
        .filter(|line| line.contains(".code-copy") || line.contains(".code-block"))
        .filter(|line| !line.contains("svg"))
        .collect();

    assert!(!scoped.is_empty(), "the sheet has rules for the buttons");
    for line in scoped {
        // The print block speaks for the whole sheet — a printed page has no
        // buttons at all — so its plain selector is the documented exception.
        let indented = line.starts_with("  ");
        assert!(
            line.contains(".doc-body") || indented,
            "the copy button is the article's own furniture: {line}"
        );
    }

    // Printed paper cannot take a copy back, and the buttons are not content.
    // The sheet has more than one print block — the banner's early one takes
    // itself off the page too — so the last one is the sheet-wide block the
    // arrows leave with.
    let print_at = css.rfind("@media print").expect("a print block");
    let print = media_block(&css[print_at..], "print");
    assert!(
        print.contains(".code-copy {"),
        "the print rules take the buttons off the page"
    );
    assert!(
        print[print.find(".code-copy {").expect("button rule")..]
            .split('}')
            .next()
            .is_some_and(|rule| declaration(rule, "display") == Some("none")),
        "a printed page carries no copy buttons"
    );
}

#[test]
fn a_hit_is_marked_in_the_document_without_shouting() {
    // A document holds dozens of hits, and the reader is reading rather than
    // scanning markers: the wash is quiet, and only the one the reader picked
    // — the row the preview scrolled to, or the passage a result was opened
    // onto in the article — is allowed to stand out, in a colour of its own.
    // The old `:first-of-type` shade stood for "the first mark of every
    // paragraph" rather than the pick, so it has gone.
    let css = SHELL_CSS;
    let hit = rule_of(css, ".search-preview mark.search-hit,");
    let active = rule_of(css, ".search-preview mark.search-hit-active,");

    assert!(
        declaration(hit, "background").is_some(),
        "a hit is marked by a background, not by a badge"
    );
    assert_eq!(
        declaration(hit, "font-weight"),
        Some("inherit"),
        "marking a word does not make it bold as well"
    );
    assert_ne!(
        declaration(hit, "background"),
        declaration(active, "background"),
        "the picked hit is read by its own colour, not the wash"
    );
    assert!(
        !css.contains(".search-preview mark.search-hit:first-of-type"),
        "the standout belongs to the selection, not the first mark of each paragraph"
    );

    // The article a result is opened onto wears the same marks: `Enter` marks
    // the passage there, so the sheet must style the article's marks too.
    assert!(
        css.contains(".doc-body mark.search-hit")
            && css.contains(".doc-body mark.search-hit-active"),
        "the article a result opens onto wears the same marks"
    );
}

/// The main `.inspector` rule, found by its position: the sheet declares
/// `.inspector` several times — the main one that carries the floating-window
/// behaviour first, then the breakpoint overrides below it. The main rule is
/// the first occurrence.
fn main_inspector_rule(css: &str) -> &str {
    let first = css.find(".inspector {").expect("inspector rule");

    rule_of(&css[first..], ".inspector {")
}

#[test]
fn the_rail_icons_stay_compact() {
    // The rails' round buttons are quiet furniture on their narrow strips: a
    // small box with a glyph one step inside it, so the controls read as part
    // of the strip instead of competing with the panels beside them.
    let css = SHELL_CSS;

    let button = rule_of(css, ".icon-button {");
    assert_eq!(
        declaration(button, "width"),
        Some("28px"),
        "the round buttons are 28px boxes"
    );
    assert_eq!(
        declaration(button, "height"),
        Some("28px"),
        "the round buttons are 28px boxes"
    );

    let glyph = rule_of(css, ".icon-button svg {");
    assert_eq!(
        declaration(glyph, "width"),
        Some("14px"),
        "the glyph sits one step inside the box"
    );
    assert_eq!(
        declaration(glyph, "height"),
        Some("14px"),
        "the glyph sits one step inside the box"
    );
}

#[test]
fn the_window_opens_with_the_panels_own_gap() {
    // The floating window opens with the same 14px air the panels are held
    // apart by, so the first panel sits where the rhythm expects it.
    let css = SHELL_CSS;
    let inspector = main_inspector_rule(css);

    assert_eq!(
        declaration(inspector, "gap"),
        Some("14px"),
        "the panels are held apart by the window's rhythm"
    );
    assert_eq!(
        declaration(inspector, "padding"),
        Some("14px 16px 18px"),
        "the window carries the panels' rhythm at its top"
    );
}

/// The body of the first `@media (...)` whose condition contains `query`.
fn media_block<'a>(css: &'a str, query: &str) -> &'a str {
    let start = css
        .find(query)
        .unwrap_or_else(|| panic!("no @media {query}"));
    let open = css[start..].find('{').expect("media body") + start;
    let mut depth = 0usize;

    for (offset, ch) in css[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;

                if depth == 0 {
                    return &css[open..offset + open];
                }
            }
            _ => {}
        }
    }

    panic!("@media {query} is never closed")
}

#[test]
fn the_highlighting_theme_is_injected_exactly_once() {
    let page = render(&build(&fixture_root(), "Fixture"));

    assert_eq!(page.html.matches(theme_css()).count(), 1);
    assert_eq!(page.html.matches(light_theme_css()).count(), 1);
    assert_eq!(page.html.matches("</style>").count(), 1);
}

#[test]
fn the_engines_and_the_reader_are_embedded_in_one_script() {
    let page = render(&build(&fixture_root(), "Fixture"));

    assert_eq!(
        page.html.matches("<script>").count(),
        1,
        "the reader must be inlined as a single classic script"
    );
    // The bundle is minified, so identifiers are not asserted; string literals
    // and attribute names are, because esbuild leaves both alone.
    for marker in [
        "wikicc-payload",            // the bootstrap reads the embedded payload
        "data-wikicc-table",         // the table enhancer is bundled
        "data-wikicc-locked-widths", // ... with the column-width pin
        "table-filter-toggle",       // ... with its per-column filter buttons
        "code-block",                // the code copy enhancer is bundled
        "code-copy",                 // ... with a button on every code block
        "graph-node",                // the link graph renderer is bundled
        "startOnLoad",               // the diagram engine is configured
        "data-processed",            // ... and mermaid itself is present
        "sequenceDiagram",           // ... including its diagram implementations
    ] {
        assert!(page.html.contains(marker), "the bundle is missing {marker}");
    }
    assert!(
        page.html.contains(APP_BUNDLE),
        "build.rs bundled the sources and the page embeds the bundle verbatim"
    );
}

#[test]
fn a_diagram_fence_is_rendered_instead_of_highlighted() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);
    let setup = bundle
        .doc("guide/setup.md")
        .expect("the fixture has a setup document");

    assert!(
        setup.html.contains(r#"<pre class="mermaid">"#),
        "the diagram fence must become a diagram block: {}",
        setup.html
    );
    assert!(
        !setup.html.contains("language-mermaid"),
        "a diagram must not be highlighted: {}",
        setup.html
    );
    assert!(
        page.html.contains("startOnLoad"),
        "the page must configure the diagram engine"
    );
}

#[test]
fn a_document_carries_its_blocks_for_the_hover_preview() {
    let bundle = build(&fixture_root(), "Fixture");
    let intro = bundle
        .doc("guide/intro.md")
        .expect("the fixture has an intro");

    assert_eq!(
        intro
            .blocks
            .iter()
            .map(|block| block.id.as_str())
            .collect::<Vec<_>>(),
        ["introduction", "getting-started", "details"],
        "one block per heading, in document order"
    );
    assert!(
        intro.blocks[2].html.contains("<h3 id=\"details\">"),
        "a block starts at its own heading: {}",
        intro.blocks[2].html
    );
    assert!(
        !intro.blocks[1].html.contains("<h3"),
        "a block holds its own content only, so no paragraph is repeated: {}",
        intro.blocks[1].html
    );

    // The outline is carried by the blocks themselves: `details` is nested
    // under `getting-started`, which is why previewing the latter shows both.
    assert_eq!(intro.blocks[2].parent, Some(1));
    assert_eq!(intro.blocks[1].subtree, [1, 2]);

    let readme = bundle.doc("README.md").expect("the fixture has a readme");
    assert!(
        readme
            .html
            .contains("href=\"#/doc/guide/intro.md#details\""),
        "the block reference must address the chapter: {}",
        readme.html
    );
}

#[test]
fn joining_a_root_subtree_reproduces_the_document_body() {
    let bundle = build(&fixture_root(), "Fixture");
    let intro = bundle
        .doc("guide/intro.md")
        .expect("the fixture has an intro");
    let root = intro.blocks.first().expect("the intro has headings");

    let joined: String = root
        .subtree
        .iter()
        .map(|&index| intro.blocks[index].html.as_str())
        .collect();

    assert_eq!(
        joined, intro.html,
        "the blocks and the body are the same markup, so previewing cannot drift"
    );
}

#[test]
fn blocks_never_duplicate_a_paragraph_however_deep_the_outline() {
    let bundle = build(&fixture_root(), "Fixture");

    for doc in &bundle.docs {
        let markup: usize = doc.blocks.iter().map(|block| block.html.len()).sum();

        assert_eq!(
            markup,
            doc.html.len(),
            "{}: block markup must cost exactly one body copy",
            doc.id
        );
        assert_eq!(
            doc.blocks
                .iter()
                .flat_map(|block| block.subtree.iter())
                .filter(|&&index| index == 0)
                .count(),
            usize::from(!doc.blocks.is_empty()),
            "{}: the first block must appear in exactly one subtree",
            doc.id
        );
    }
}

#[test]
fn the_page_carries_the_hover_preview() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);
    let payload: serde_json::Value =
        serde_json::from_str(payload_of(&page.html)).expect("payload JSON");

    assert_eq!(
        payload["docs"][1]["blocks"][0]
            .as_object()
            .map(|object| object.keys().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["html", "id", "level", "parent", "subtree"]),
        "the payload carries the blocks and their place in the outline"
    );

    // The popover is built at runtime, so the page only has to carry the module
    // and the class names it looks for. A broken reference reuses the same
    // panel as a notice, which is why its own markers are checked here rather
    // than in the banner test: hovering one must never raise the banner.
    for marker in [
        "preview-popover",
        "preview-scroll",
        "Chapter preview",
        "data-wikicc-doc-link",
        "data-missing",
        "Broken reference",
        "preview-missing",
        "Chapter not found",
    ] {
        assert!(
            page.html.contains(marker),
            "the preview module is missing {marker}"
        );
    }
}

#[test]
fn the_hover_preview_panel_offers_resize_handles() {
    // The panel is a window onto a chapter, and a window is resizable: strips
    // over the right edge, the bottom edge and the corner carry the cursors a
    // reader recognises. Asserted as a contract because a cursor that never
    // shows is invisible once it is wrong — the handle is still there, and
    // still works, and nothing else tells.
    let css = SHELL_CSS;

    let shared = rule_of(css, ".preview-resize {");
    assert_eq!(declaration(shared, "position"), Some("absolute"));

    let east = rule_of(css, ".preview-resize[data-dir=\"e\"] {");
    assert_eq!(declaration(east, "cursor"), Some("ew-resize"));
    let south = rule_of(css, ".preview-resize[data-dir=\"s\"] {");
    assert_eq!(declaration(south, "cursor"), Some("ns-resize"));
    let corner = rule_of(css, ".preview-resize[data-dir=\"se\"] {");
    assert_eq!(declaration(corner, "cursor"), Some("nwse-resize"));

    // A resize moves a frame, not a selection, so the chapter's text must not
    // select under the hand — the same suppression a drag of the head gets.
    let resizing = rule_of(css, ".preview-popover[data-resizing] {");
    assert_eq!(declaration(resizing, "user-select"), Some("none"));

    // A notice, a loading panel and an error are hints about a link, not
    // windows onto a chapter: they keep the size their sentence gives them
    // and wear no handles.
    let notice = rule_of(css, ".preview-popover[data-missing] .preview-resize,");
    assert_eq!(declaration(notice, "display"), Some("none"));
}

#[test]
fn a_block_reference_addresses_the_anchor_its_document_emits() {
    let bundle = build(&fixture_root(), "Fixture");
    let readme = bundle
        .docs
        .iter()
        .find(|doc| doc.id == "README.md")
        .expect("the fixture has a README");

    // The reader follows a block reference with the browser, so the href has to
    // be the whole story: a route to the document *and* the chapter, naming the
    // anchor the document really emits. Anything less and a click lands at the
    // top of the page with nothing to scroll to.
    for chapter in ["getting-started", "details"] {
        let href = format!("#/doc/guide/intro.md#{chapter}");
        assert!(
            readme.html.contains(&format!(r#"href="{href}""#)),
            "the block reference must carry {href}, found: {}",
            readme.html
        );
    }

    assert!(
        !readme.html.contains(r#"data-wikicc-missing-anchor="#),
        "a chapter of an existing document is not a missing chapter: {}",
        readme.html
    );
}

#[test]
fn the_page_carries_the_missing_chapter_banner() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);

    // The banner explains a block reference whose chapter the target document
    // does not have: it is built at runtime, so the page only has to carry the
    // slot it fills and the module that fills it.
    assert!(
        squeezed(&page.html).contains(r#"<div class="doc-alert" id="doc-alert""#),
        "the banner slot must be part of the shell"
    );
    assert!(
        page.html.contains(r#"aria-live="polite""#),
        "the banner must be announced politely"
    );
    for marker in [
        "doc-alert-close",
        "doc-alert-code",
        "Chapter not found in ",
        "Dismiss",
    ] {
        assert!(
            page.html.contains(marker),
            "the banner module is missing {marker}"
        );
    }
    assert!(
        page.html.contains(r#"id="doc-article""#),
        "the article must sit beside the banner, so a message never reflows it"
    );

    // The reader can only report a broken reference if the page tells it which
    // chapter was asked for: the route cannot, because it carries no anchor.
    for marker in ["data-wikicc-missing-anchor", "doc-link-missing"] {
        assert!(
            page.html.contains(marker),
            "the reader contract is missing {marker}"
        );
    }
}

#[test]
fn a_route_anchor_is_an_anchor_the_page_emits() {
    let bundle = build(&fixture_root(), "Fixture");
    let page = render(&bundle);

    // Every route the payload carries must name an id the article emits; an
    // author's spelling of a heading (`#Getting Started`) would address nothing
    // and the reader would report a chapter that is really there as missing.
    for doc in &bundle.docs {
        for block in &doc.blocks {
            assert!(
                block.html.contains(&format!("id=\"{}\"", block.id)),
                "{}: a block must carry its own anchor: {}",
                doc.id,
                block.html
            );
        }
    }

    assert!(
        page.html.contains("data-wikicc-doc-link"),
        "the reader must be able to recognise its own links"
    );
}

#[test]
fn the_page_loads_no_external_resource() {
    let page = render(&build(&fixture_root(), "Fixture"));

    for marker in [
        "<script src=",
        "<link rel=\"stylesheet\"",
        "<link href=",
        "src=\"http",
        "src=\"//",
    ] {
        assert!(
            !page.html.contains(marker),
            "the page must be self-contained, found {marker}"
        );
    }
}

#[test]
fn rendering_the_same_bundle_twice_is_byte_identical() {
    let bundle = build(&fixture_root(), "Fixture");

    assert_eq!(render(&bundle).html, render(&bundle).html);
}

#[test]
fn a_document_with_a_script_terminator_cannot_break_the_page() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("a.md"),
        "# A\n\n</script><script>alert('x')</script>\n",
    )
    .expect("write fixture");

    let page = render(&build(dir.path(), "Broken"));
    let payload = payload_of(&page.html);

    assert_eq!(page.html.matches("</script>").count(), 2);
    assert!(!payload.contains("</script"));
    let value: serde_json::Value = serde_json::from_str(payload).expect("payload JSON");
    assert_eq!(value["docs"].as_array().map(Vec::len), Some(1));
}

#[test]
fn an_empty_site_still_renders_a_complete_page() {
    let dir = tempfile::tempdir().expect("temp dir");
    let page = render(&build(dir.path(), "Empty"));
    let value: serde_json::Value =
        serde_json::from_str(payload_of(&page.html)).expect("payload JSON");

    assert_eq!(value["docs"].as_array().map(Vec::len), Some(0));
    assert!(page.html.contains(r#"id="doc-list""#));
}

// ---------------------------------------------------------------------------
// Binary-level end-to-end checks: artifacts, reproducibility, gate, exit codes
// ---------------------------------------------------------------------------

/// The fixture with a broken link and an escaping asset; it has two warnings.
fn links_fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("links")
}

/// The compiled `wikicc` binary.
fn wikicc() -> Command {
    Command::cargo_bin("wikicc").expect("wikicc binary is built for integration tests")
}

/// Run one build of `input` into `out` with `extra` arguments.
fn build_with(input: &Path, out: &Path, extra: &[&str]) -> std::process::Output {
    wikicc()
        .arg(input)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .expect("run wikicc")
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is utf-8")
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is utf-8")
}

/// Every file under `dir`, as `(relative path with forward slashes, bytes)`.
///
/// Comparing whole trees is what "the build is reproducible" actually means for
/// a multi-file artifact, and it covers the page and the assets in one
/// assertion.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = walkdir::WalkDir::new(dir)
        .into_iter()
        .map(|entry| entry.expect("walk the output directory"))
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let relative = entry
                .path()
                .strip_prefix(dir)
                .expect("entry inside the output directory")
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(entry.path()).expect("read an output file");

            (relative, bytes)
        })
        .collect();

    files.sort_by(|left, right| left.0.cmp(&right.0));
    files
}

#[test]
fn the_default_format_writes_one_self_contained_page() {
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(&fixture_root(), out.path(), &[]);

    assert!(output.status.success(), "{}", stderr_of(&output));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("compiled 3 documents, 2 assets"),
        "unexpected summary: {stdout}"
    );
    assert!(
        stdout.contains("(single-html) in "),
        "the summary must name the format and the duration: {stdout}"
    );

    let files = tree(out.path());
    assert_eq!(files.len(), 1, "single-html writes exactly one file");
    let page = String::from_utf8(files[0].1.clone()).expect("the page is utf-8");

    assert!(page.starts_with("<!DOCTYPE html>"));
    assert!(
        page.contains(r#"<link rel="icon""#),
        "the head carries the favicon link"
    );
    for marker in [
        "<script src=",
        "<link rel=\"stylesheet\"",
        "<link href=",
        "src=\"http",
        "src=\"//",
        "href=\"http",
        "href=\"//",
        "wikicc-asset:",
    ] {
        assert!(
            !page.contains(marker),
            "the artifact must be self-contained, found {marker}"
        );
    }
    assert!(
        page.contains("data:image/svg+xml"),
        "the fixture logo must be inlined as a data URI"
    );
}

#[test]
fn the_language_flag_reaches_the_page_and_the_manifest() {
    // The binary half of the language surface: `--language zh` builds a
    // Chinese page and, in the pages format, a Chinese manifest, while the
    // default build stays English on every surface.
    let zh = tempfile::tempdir().expect("temp dir");
    let output = build_with(&fixture_root(), zh.path(), &["--language", "zh"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    let page = std::fs::read_to_string(zh.path().join(HTML_FILE_NAME)).expect("read the page");
    assert!(page.contains(r#"<html lang="zh">"#));
    assert!(page.contains(r#""language":"zh""#));

    let pages_out = tempfile::tempdir().expect("temp dir");
    let output = build_with(
        &fixture_root(),
        pages_out.path(),
        &["--format", "pages", "--language", "zh"],
    );
    assert!(output.status.success(), "{}", stderr_of(&output));
    let shell =
        std::fs::read_to_string(pages_out.path().join(HTML_FILE_NAME)).expect("read the shell");
    assert!(shell.contains(r#"<html lang="zh">"#));
    assert!(
        shell.contains(r#""language":"zh""#),
        "the manifest carries it too"
    );
}

#[test]
fn every_format_writes_its_documented_artifacts() {
    let single = tempfile::tempdir().expect("temp dir");
    let output = build_with(&fixture_root(), single.path(), &["--format", "single-html"]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    assert_eq!(
        tree(single.path())
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>(),
        [HTML_FILE_NAME.to_string()]
    );

    let dir_format = tempfile::tempdir().expect("temp dir");
    let output = build_with(
        &fixture_root(),
        dir_format.path(),
        &["--format", "html-dir"],
    );
    assert!(output.status.success(), "{}", stderr_of(&output));
    let files = tree(dir_format.path());
    let names: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();

    assert!(names.contains(&HTML_FILE_NAME), "paths: {names:?}");
    assert_eq!(
        names.len(),
        3,
        "one page plus the two deduplicated assets, the fixture logo and the favicon: {names:?}"
    );
    let asset = names
        .iter()
        .find(|name| name.starts_with(ASSETS_DIR_NAME))
        .expect("the asset folder holds the fixture logo");
    assert!(asset.ends_with(".svg"), "paths: {names:?}");
    let page = files
        .iter()
        .find(|(path, _)| path == HTML_FILE_NAME)
        .map(|(_, bytes)| String::from_utf8(bytes.clone()).expect("the page is utf-8"))
        .expect("the page exists");
    assert!(
        page.contains(asset),
        "the page must address {asset} by its relative path"
    );
    assert!(
        page.contains(r#"<link rel="icon" href="assets/"#),
        "the favicon is a sibling file of the page"
    );

    let multi_format = tempfile::tempdir().expect("temp dir");
    let output = build_with(&fixture_root(), multi_format.path(), &["--format", "pages"]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    let files = tree(multi_format.path());
    let names: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();

    assert!(names.contains(&HTML_FILE_NAME), "paths: {names:?}");
    assert!(names.contains(&SEARCH_FILE_NAME), "paths: {names:?}");
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with(&format!("{PAGES_DIR_NAME}/")))
            .count(),
        3,
        "one chunk per document: {names:?}"
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with(&format!("{ASSETS_DIR_NAME}/")))
            .count(),
        2,
        "the fixture logo and the favicon: {names:?}"
    );

    let page = files
        .iter()
        .find(|(path, _)| path == HTML_FILE_NAME)
        .map(|(_, bytes)| String::from_utf8(bytes.clone()).expect("the page is utf-8"))
        .expect("the page exists");
    assert!(
        page.contains(r#""mode":"pages""#),
        "the shell payload names the pages mode"
    );
    assert!(
        page.contains(r#"<link rel="icon" href="assets/"#),
        "the favicon is a sibling file of the shell"
    );
    assert!(
        !page.contains("wikicc-asset:"),
        "the manifest carries no asset placeholder"
    );

    let corpus = files
        .iter()
        .find(|(path, _)| path == SEARCH_FILE_NAME)
        .map(|(_, bytes)| String::from_utf8(bytes.clone()).expect("the corpus is utf-8"))
        .expect("the corpus exists");
    let value: serde_json::Value = serde_json::from_str(&corpus).expect("corpus JSON");
    assert_eq!(
        value["docs"].as_array().map(Vec::len),
        Some(3),
        "the corpus covers every document"
    );

    let chunk = files
        .iter()
        .find(|(path, _)| path == &format!("{PAGES_DIR_NAME}/guide/intro.md.json"))
        .map(|(_, bytes)| String::from_utf8(bytes.clone()).expect("the chunk is utf-8"))
        .expect("the chunk exists");
    assert!(
        !chunk.contains("wikicc-asset:"),
        "every chunk placeholder must be replaced"
    );
    assert!(
        chunk.contains(r#""blocks""#) && chunk.contains(r#""text""#),
        "the chunk carries the chapters and the search text"
    );
}

#[test]
fn building_twice_produces_byte_identical_trees() {
    for format in OutputFormat::ALL {
        let first = tempfile::tempdir().expect("temp dir");
        let second = tempfile::tempdir().expect("temp dir");

        let one = build_with(
            &fixture_root(),
            first.path(),
            &["--format", format.as_str()],
        );
        let two = build_with(
            &fixture_root(),
            second.path(),
            &["--format", format.as_str()],
        );
        assert!(one.status.success(), "{}", stderr_of(&one));
        assert!(two.status.success(), "{}", stderr_of(&two));

        assert_eq!(
            tree(first.path()),
            tree(second.path()),
            "{format} output differs between two builds of the same input"
        );
    }
}

#[test]
fn warnings_are_reported_without_failing_the_build() {
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(&links_fixture_root(), out.path(), &[]);

    assert!(output.status.success(), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("link target not found: 'missing.md'"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("link target section not found: 'guide/intro.md#no-such-chapter'"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("link target escapes the input directory: '../outside.png'"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("3 warnings (use --strict to fail)"),
        "stderr: {stderr}"
    );
    assert!(out.path().join(HTML_FILE_NAME).is_file());
}

#[test]
fn strict_mode_fails_on_the_link_fixture_and_writes_nothing() {
    let out = tempfile::tempdir().expect("temp dir");
    let target = out.path().join("dist");
    let output = build_with(&links_fixture_root(), &target, &["--strict"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("link target not found: 'missing.md'"),
        "the offending link must be listed: {stderr}"
    );
    assert!(
        stderr.contains("link target section not found"),
        "a missing chapter must be listed too: {stderr}"
    );
    assert!(
        stderr.contains("3 warnings treated as errors (--strict)"),
        "stderr: {stderr}"
    );
    assert!(
        !target.exists(),
        "a build refused by --strict must not create an artifact"
    );
    assert!(
        stdout_of(&output).is_empty(),
        "no summary for a failed build"
    );
}

#[test]
fn usage_errors_exit_with_two_and_runtime_errors_with_one() {
    let out = tempfile::tempdir().expect("temp dir");
    wikicc()
        .arg(fixture_root())
        .args(["--format", "pdf"])
        .arg("--out")
        .arg(out.path())
        .assert()
        .code(2);

    wikicc().arg(out.path().join("missing")).assert().code(1);
}

/// A sealed page carries the unlock machinery.
///
/// The lock page and its password form are reader markup, so the artifact
/// cannot be asserted the way a Rust stage is; what the artifact can promise
/// is that everything the `file://` reader needs to open a seal shipped with
/// it: the payload marks the document, and the bundle carries the class
/// names, the field, the actions and the sentences the lock page and its
/// form show. esbuild keeps string literals through minification, so these
/// survive into the artifact as written.
#[test]
fn a_sealed_page_carries_the_unlock_machinery() {
    let site = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        site.path().join("sealed.md"),
        "---\nencrypt: true\n---\n\n# Sealed\n\nhidden body\n",
    )
    .expect("writes the source");

    let out = tempfile::tempdir().expect("temp dir");
    let output = wikicc()
        .arg(site.path())
        .args(["--format", "single-html", "--password"])
        .arg("reader unlock")
        .arg("--out")
        .arg(out.path())
        .output()
        .expect("run wikicc");
    assert!(output.status.success(), "{}", stderr_of(&output));

    let files = tree(out.path());
    assert_eq!(files.len(), 1, "single-html writes exactly one file");
    let page = String::from_utf8(files[0].1.clone()).expect("the page is utf-8");

    assert!(
        page.contains("\"enc\":{"),
        "the payload carries the seal: no other part of the page may"
    );
    for literal in [
        // The lock page: the centered page, the plain title, the note and
        // the form it points at.
        "doc-locked-page",
        "doc-locked-title",
        "doc-locked",
        "doc-locked-form",
        "doc-locked-input",
        "doc-locked-submit",
        "doc-locked-error",
        "Its contents stay hidden until it is unlocked",
        // The form: label, action, the word the attempt wears, and the
        // answer a wrong password gets.
        "Password",
        "Unlock",
        "Unlocking",
        "That password did not unlock this document",
    ] {
        assert!(page.contains(literal), "missing unlock literal: {literal}");
    }
}

/// The search of a sealed site reads its title alone: the result row carries
/// the marker that names the lock, and the preview says what the lock means
/// instead of idling over a body the page cannot show. esbuild keeps string
/// literals through minification, so these survive into the artifact as
/// written.
#[test]
fn a_sealed_page_carries_the_search_lock_machinery() {
    let site = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        site.path().join("sealed.md"),
        "---\nencrypt: true\n---\n\n# Sealed\n\nhidden body\n",
    )
    .expect("writes the source");

    let out = tempfile::tempdir().expect("temp dir");
    let output = wikicc()
        .arg(site.path())
        .args(["--format", "single-html", "--password"])
        .arg("reader unlock")
        .arg("--out")
        .arg(out.path())
        .output()
        .expect("run wikicc");
    assert!(output.status.success(), "{}", stderr_of(&output));

    let files = tree(out.path());
    assert_eq!(files.len(), 1, "single-html writes exactly one file");
    let page = String::from_utf8(files[0].1.clone()).expect("the page is utf-8");

    assert!(
        page.contains("\"enc\":{"),
        "the payload carries the seal: no other part of the page may"
    );
    for literal in [
        // The result row's marker.
        "search-result-locked",
        // The preview's notice, with the sentence it shows.
        "search-locked",
        "This document is encrypted. Open it to unlock its contents.",
    ] {
        assert!(
            page.contains(literal),
            "missing search lock literal: {literal}"
        );
    }
}

/// The hover preview of a sealed reference carries the locked state and the
/// form the reader answers in place: the panel's class names, the sentence it
/// shows, the busy word the attempt wears and the answer a wrong password
/// gets. esbuild keeps string literals through minification, so these survive
/// into the artifact as written.
#[test]
fn a_sealed_page_carries_the_preview_unlock_machinery() {
    let site = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        site.path().join("sealed.md"),
        "---\nencrypt: true\n---\n\n# Sealed\n\nhidden body\n",
    )
    .expect("writes the source");

    let out = tempfile::tempdir().expect("temp dir");
    let output = wikicc()
        .arg(site.path())
        .args(["--format", "single-html", "--password"])
        .arg("reader unlock")
        .arg("--out")
        .arg(out.path())
        .output()
        .expect("run wikicc");
    assert!(output.status.success(), "{}", stderr_of(&output));

    let files = tree(out.path());
    assert_eq!(files.len(), 1, "single-html writes exactly one file");
    let page = String::from_utf8(files[0].1.clone()).expect("the page is utf-8");

    assert!(
        page.contains("\"enc\":{"),
        "the payload carries the seal: no other part of the page may"
    );
    for literal in [
        // The locked state's frame, heading and sentence.
        "preview-locked",
        "Chapter locked",
        "Enter its password to read it here",
        // The form: field, button and the word the attempt wears.
        "preview-unlock-input",
        "preview-unlock-submit",
        "Unlocking",
        // The answer a wrong password gets, in the panel as in the dialog.
        "That password did not unlock this document",
    ] {
        assert!(
            page.contains(literal),
            "missing preview lock literal: {literal}"
        );
    }
}

#[test]
fn selective_export_writes_only_the_named_documents() {
    let input = fixture_root();
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(&input, out.path(), &["--export", "README.md"]);
    let stderr = stderr_of(&output);

    assert!(output.status.success(), "{stderr}");
    assert!(
        stdout_of(&output).starts_with("compiled 1 document, 2 assets -> "),
        "the summary counts the shrunk site: {output:?}"
    );

    let artifact = std::fs::read_to_string(out.path().join(HTML_FILE_NAME)).expect("read artifact");
    let payload = payload_of(&artifact);
    assert!(
        payload.contains(r#""id":"README.md""#),
        "the named document is in the payload: {payload}"
    );
    assert!(
        !payload.contains(r#""id":"guide/intro.md""#)
            && !payload.contains(r#""id":"guide/setup.md""#),
        "the linked documents stay out of the payload: {payload}"
    );
}

#[test]
fn the_export_depth_pulls_in_the_linked_documents() {
    let input = fixture_root();
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(
        &input,
        out.path(),
        &["--export", "README.md", "--export-depth", "3"],
    );
    let stderr = stderr_of(&output);

    assert!(output.status.success(), "{stderr}");
    assert!(
        stdout_of(&output).starts_with("compiled 3 documents, 2 assets -> "),
        "two link levels pull in intro and setup: {output:?}"
    );

    let artifact = std::fs::read_to_string(out.path().join(HTML_FILE_NAME)).expect("read artifact");
    let payload = payload_of(&artifact);
    for id in ["README.md", "guide/intro.md", "guide/setup.md"] {
        assert!(
            payload.contains(&format!(r#""id":"{id}""#)),
            "depth 2 keeps {id}: {payload}"
        );
    }
}

#[test]
fn an_unknown_export_entry_fails_with_exit_code_1() {
    let input = fixture_root();
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(&input, out.path(), &["--export", "gone.md"]);

    assert_eq!(output.status.code(), Some(1), "an unmatched entry fails");
    assert!(
        stderr_of(&output).contains("'export' entry 'gone.md' does not match any document"),
        "{}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "", "a failed build prints no summary");
    assert!(
        !out.path().join(HTML_FILE_NAME).exists(),
        "a failed build writes nothing"
    );
}

#[test]
fn the_exported_pages_artifact_carries_only_the_selection() {
    let input = fixture_root();
    let out = tempfile::tempdir().expect("temp dir");
    let output = build_with(
        &input,
        out.path(),
        &["--format", "pages", "--export", "guide/setup.md"],
    );
    let stderr = stderr_of(&output);

    assert!(output.status.success(), "{stderr}");
    let files = tree(out.path());
    let chunks: Vec<_> = files
        .iter()
        .filter(|(name, _)| name.starts_with(&format!("{PAGES_DIR_NAME}/")))
        .collect();
    assert_eq!(chunks.len(), 1, "one chunk for the one selected document");
    assert!(
        chunks[0].0.contains("setup.md.json"),
        "the chunk is the selected document's: {}",
        chunks[0].0
    );
}

#[test]
fn a_clean_build_prints_no_note() {
    for format in OutputFormat::ALL {
        let out = tempfile::tempdir().expect("temp dir");
        let output = build_with(&fixture_root(), out.path(), &["--format", format.as_str()]);
        let stderr = stderr_of(&output);

        assert!(output.status.success(), "{stderr}");
        assert!(
            !stderr.contains("warning"),
            "{format}: the fixture is --strict clean, so nothing may warn: {stderr}"
        );
        assert!(
            !stderr.to_lowercase().contains("mhtml"),
            "{format}: no format carries a special note any more: {stderr}"
        );
        assert!(
            stdout_of(&output).contains(&format!("({format}) in ")),
            "{format}: the summary names the format"
        );
    }
}
