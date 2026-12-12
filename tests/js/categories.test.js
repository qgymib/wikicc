/**
 * Tests for the categories view (`src/web/js/categories.js`).
 *
 * The aggregation is a filter over the payload's category list, so the pure
 * half is tested the way the tags filter is: what a category's documents
 * list answers, and what a hand-made payload that breaks the build's
 * invariants is answered. The view half drives the same fake DOM the other
 * view tests use — a row's click reaches `onSelect` exactly when a plain
 * left click does, the selected row unfolds its documents, and a site
 * without categories is answered with a message instead of an empty box.
 */

import test from "node:test";
import assert from "node:assert/strict";

import {
  createCategoriesPanel,
  docsOfCategory,
} from "../../src/web/js/categories.js";
import { createFakeDocument, withGlobals } from "./helpers/dom.js";

function entry(category, docs) {
  return { category, docs };
}

test("an absent aggregation answers no documents", () => {
  assert.deepEqual(docsOfCategory([], "a-category"), []);
  assert.deepEqual(docsOfCategory(null, "a-category"), []);
  assert.deepEqual(docsOfCategory(undefined, "a-category"), []);
});

test("the category's documents arrive in the payload's order", () => {
  const categories = [
    entry("Reference", ["b.md", "a.md"]),
    entry("Archive", ["c.md"]),
  ];

  assert.deepEqual(docsOfCategory(categories, "Reference"), ["b.md", "a.md"]);
  assert.deepEqual(docsOfCategory(categories, "Archive"), ["c.md"]);
  assert.deepEqual(docsOfCategory(categories, "missing"), []);
});

test("a malformed entry is skipped instead of thrown", () => {
  const categories = [
    null,
    entry("Reference", "not-a-list"),
    {},
    entry("Reference", ["a.md"]),
  ];

  assert.deepEqual(docsOfCategory(categories, "Reference"), ["a.md"]);
});

test("answering with one category never hands out the payload's own list", () => {
  const categories = [entry("Reference", ["a.md"])];
  const docs = docsOfCategory(categories, "Reference");
  docs.push("smuggled.md");

  assert.deepEqual(categories[0].docs, ["a.md"]);
});

/** Every `<a>` below `container`, in document order. */
function renderedLinks(container) {
  const links = [];
  (function walk(node) {
    (node.children || []).forEach(function (child) {
      if (child.tagName === "A") {
        links.push(child);
      }
      walk(child);
    });
  })(container);
  return links;
}

/** Every `.category-name` row below `container`, in document order. */
function renderedRows(container) {
  const rows = [];
  (function walk(node) {
    (node.children || []).forEach(function (child) {
      if (child.tagName === "BUTTON" && child.className === "category-name") {
        rows.push(child);
      }
      walk(child);
    });
  })(container);
  return rows;
}

/**
 * A view over a fake document, built — and rendered — inside the fake
 * globals: `document.createElement` reads the global, so every call that
 * touches it runs while the fake is installed.
 */
function buildView(extra) {
  const doc = createFakeDocument();
  const container = doc.createElement("nav");
  const state = { doc: doc, container: container, selected: [], navigated: [] };

  withGlobals({ document: doc }, function () {
    state.view = createCategoriesPanel(
      Object.assign(
        {
          container: container,
          docs: [
            { id: "index.md", title: "Index" },
            { id: "guide/intro.md", title: "Intro" },
          ],
          categories: [
            entry("Reference", ["guide/intro.md", "index.md"]),
            entry("Archive", ["index.md"]),
          ],
          onSelect: function (category) {
            state.selected.push(category);
          },
          onNavigate: function (id) {
            state.navigated.push(id);
          },
        },
        extra || {},
      ),
    );
  });

  state.render = function (activeCategory) {
    withGlobals({ document: doc }, function () {
      state.view.render(activeCategory);
    });
  };

  return state;
}

test("an empty aggregation renders the empty message", () => {
  const state = buildView({ categories: [] });
  state.render(null);

  assert.equal(state.container.children.length, 1);
  const empty = state.container.children[0];
  assert.equal(empty.className, "categories-empty");
  assert.equal(empty.textContent, "No categories yet.");
});

test("the panel lists every category with its document count", () => {
  const state = buildView();
  state.render(null);

  const rows = renderedRows(state.container);
  assert.equal(rows.length, 2, "one row per category, in payload order");
  assert.deepEqual(
    rows.map(function (row) {
      return row.children.map(function (child) {
        return child.textContent;
      });
    }),
    [
      ["Reference", "2"],
      ["Archive", "1"],
    ],
    "a category row carries its plain name, without a prefix",
  );
  assert.equal(
    renderedLinks(state.container).length,
    0,
    "nothing is unfolded before a selection",
  );
});

test("the selected row unfolds its documents under the payload's titles", () => {
  const state = buildView();
  state.render("Reference");

  const rows = renderedRows(state.container);
  assert.equal(rows[0].getAttribute("aria-expanded"), "true");
  assert.equal(rows[1].getAttribute("aria-expanded"), "false");

  const links = renderedLinks(state.container);
  assert.deepEqual(
    links.map(function (link) {
      return link.textContent;
    }),
    ["Intro", "Index"],
    "the documents keep the payload's order, named by title",
  );
  assert.deepEqual(
    links.map(function (link) {
      return link.href;
    }),
    ["#/doc/guide/intro.md", "#/doc/index.md"],
  );
  assert.deepEqual(
    links.map(function (link) {
      return link.title;
    }),
    ["guide/intro.md", "index.md"],
    "the id stays at hand when titles do not tell two files apart",
  );
});

test("a row answers its category to onSelect on a plain left click", () => {
  const state = buildView();
  state.render(null);

  renderedRows(state.container)[0].fire("click", {
    button: 0,
    preventDefault() {},
  });

  assert.deepEqual(state.selected, ["Reference"]);
});

test("a modified click on a row keeps its native behaviour", () => {
  const state = buildView();
  state.render(null);

  renderedRows(state.container)[0].fire("click", {
    button: 0,
    ctrlKey: true,
    preventDefault() {
      assert.fail("a modified click must not be cancelled");
    },
  });

  assert.deepEqual(state.selected, []);
});

test("a document link answers to onNavigate", () => {
  const state = buildView();
  state.render("Archive");

  const link = renderedLinks(state.container)[0];
  assert.equal(link.textContent, "Index");
  link.fire("click", { button: 0, preventDefault() {} });

  assert.deepEqual(state.navigated, ["index.md"]);
});

test("a malformed entry is skipped instead of thrown", () => {
  const state = buildView({ categories: [null, {}, entry("Archive", [])] });
  state.render(null);

  const rows = renderedRows(state.container);
  assert.equal(rows.length, 1, "only the category a payload really carried");
  assert.deepEqual(
    rows.map(function (row) {
      return row.children[1].textContent;
    }),
    ["0"],
    "a category with no documents still lists its zero",
  );
});

test("a null container renders nothing", () => {
  const doc = createFakeDocument();
  withGlobals({ document: doc }, function () {
    const view = createCategoriesPanel({ container: null, categories: [] });
    view.render(null);
  });
});
