/**
 * Categories: the aggregation the build collected from the front matter.
 *
 * The payload carries the site's category aggregation (`SiteBundle::categories`
 * — one `{category, docs}` entry per collected category, sorted by category,
 * each entry's documents in payload order), so browsing the site by category
 * is a filter away: the build has already read every front matter, and nothing
 * here re-reads one. The titles come from the same payload, so the panel can
 * name a document the reader has not opened yet.
 *
 * A row answers with the category it carries — selecting one unfolds the
 * category's documents here; whether the document list follows is the
 * composition root's call, not the panel's.
 *
 * `docsOfCategory` is pure and testable; `createCategoriesPanel` only builds
 * DOM nodes with `document.createElement` and `textContent`, so category
 * names and titles can never be interpreted as markup.
 */
import { formatHash } from "./router.js";
import { t } from "./i18n.js";

/** Whether a click should be handled by the router instead of the browser. */
function isPlainLeftClick(event) {
  return (
    !event.metaKey &&
    !event.ctrlKey &&
    !event.shiftKey &&
    !event.altKey &&
    event.button === 0
  );
}

/**
 * The documents of `category`, in the payload's order.
 *
 * An entry the payload carries half of — a category without its documents,
 * or a documents field that is not a list — contributes nothing, the same
 * way a broken edge answers nothing in the backlinks panel.
 */
export function docsOfCategory(categories, category) {
  var found = [];

  (categories || []).forEach(function (entry) {
    if (!entry || entry.category !== category || !Array.isArray(entry.docs)) {
      return;
    }
    found = entry.docs.slice();
  });

  return found;
}

/**
 * Render the site's categories into `options.container`.
 *
 * `render(activeCategory)` draws every category as one row — name and
 * document count — and, under the selected row, the list of its documents.
 * The rows answer `onSelect(category)`; the document links answer
 * `onNavigate(id)`. An empty aggregation renders the empty message: the
 * panel exists, there is just nothing in it.
 */
export function createCategoriesPanel(options) {
  var container = options.container;
  var categories = options.categories || [];
  var onSelect = options.onSelect || function () {};
  var onNavigate = options.onNavigate || function () {};

  // Titles by id, so a document is named the way every other view names it.
  var titles = {};
  (options.docs || []).forEach(function (doc) {
    if (doc && doc.id) {
      titles[doc.id] = doc.title || doc.id;
    }
  });

  function render(activeCategory) {
    if (!container) {
      return;
    }

    container.textContent = "";

    if (!categories.length) {
      var empty = document.createElement("p");
      empty.className = "categories-empty";
      empty.textContent = t("categories.empty");
      container.appendChild(empty);
      return;
    }

    var list = document.createElement("ul");
    list.className = "categories-list";

    categories.forEach(function (entry) {
      if (!entry || !entry.category) {
        return;
      }
      var docs = Array.isArray(entry.docs) ? entry.docs : [];
      var selected = entry.category === activeCategory;

      var item = document.createElement("li");
      item.className = "category-item";

      var row = document.createElement("button");
      row.type = "button";
      row.className = "category-name";
      row.setAttribute("aria-expanded", selected ? "true" : "false");
      row.title = t("categories.browseTitle");

      var label = document.createElement("span");
      label.className = "category-label";
      label.textContent = entry.category;
      row.appendChild(label);

      var count = document.createElement("span");
      count.className = "category-count";
      count.textContent = String(docs.length);
      row.appendChild(count);

      row.addEventListener("click", function (event) {
        if (!isPlainLeftClick(event)) {
          return;
        }
        event.preventDefault();
        onSelect(entry.category);
      });

      item.appendChild(row);

      if (selected) {
        var docsList = document.createElement("ul");
        docsList.className = "category-docs";
        docs.forEach(function (id) {
          var docItem = document.createElement("li");
          var link = document.createElement("a");
          link.className = "category-doc";
          link.href = formatHash(id);
          link.textContent = titles[id] || id;
          link.title = id;
          link.addEventListener("click", function (event) {
            if (!isPlainLeftClick(event)) {
              return;
            }
            event.preventDefault();
            onNavigate(id);
          });

          docItem.appendChild(link);
          docsList.appendChild(docItem);
        });
        item.appendChild(docsList);
      }

      list.appendChild(item);
    });

    container.appendChild(list);
  }

  return { render: render };
}
