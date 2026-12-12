/**
 * Full-text search over the document list.
 *
 * The engine is MiniSearch, imported from the npm dependency declared in
 * `package.json` and bundled into the page by `build.rs`, so this file is a thin
 * adapter rather than a hand-written scorer. What the adapter adds:
 *
 * - a tokenizer that indexes CJK text as single characters plus adjacent
 *   character pairs, because the engine's default tokenizer only splits on
 *   spaces and punctuation and would index a whole Chinese paragraph as one
 *   token, while a word-level split cannot keep a queried phrase intact: the
 *   pairs make `combineWith: "AND"` mean "these characters sit together";
 * - the field set (`title`, `categories`, `tags`, `text`, `headings`,
 *   `description`) and their weights, so a title hit outranks a heading or
 *   description hit, which outranks a body hit;
 * - `combineWith: "AND"`, so every word of a multi-word query has to match.
 *
 * Alongside the index it owns the *context* of a hit: `matchSnippet` cuts the
 * text around the first place a term really appears, and `occurrences` pairs
 * one such cut with every place the query occurs in every ranked document.
 * both have to read like the reader's own text, so they are found by scanning
 * the source string rather than taken from the engine's internal match data,
 * which knows offsets only within its own token stream.
 *
 * The module never touches the DOM and can be imported from `node --test`.
 */
import MiniSearch from "minisearch";

/**
 * Word segmenter used for every indexed and queried string.
 *
 * `Intl.Segmenter` is available in every browser the reader targets and in
 * Node; the fallback keeps older engines working with the upstream default
 * (split on Unicode spaces and punctuation).
 */
var SEGMENTER =
  typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "word" })
    : null;

/** A character of the Han script — the writing a CJK phrase query targets. */
var HAN = /\p{Script=Han}/u;

/**
 * The characters of `run` plus each adjacent pair of Han characters.
 *
 * The pairs are what make a phrase query exact: the engine ANDs the query's
 * tokens, and a pair is only in the index where the two characters really sit
 * next to each other. Code points are iterated, not UTF-16 units, so a
 * character outside the BMP is never split in half.
 */
function hanGrams(run) {
  var units = Array.from(run);
  var grams = [];
  for (var i = 0; i < units.length; i += 1) {
    grams.push(units[i]);
    if (i + 1 < units.length && HAN.test(units[i]) && HAN.test(units[i + 1])) {
      grams.push(units[i] + units[i + 1]);
    }
  }
  return grams;
}

/**
 * Split text into search terms, dropping punctuation and whitespace.
 *
 * A run of Han characters — however the segmenter words it — is expanded into
 * its characters and adjacent pairs: a run of Chinese is never one token,
 * which is what the engine's own tokenizer would make of it, and never only
 * dictionary words, which is what a word-level split would make of a phrase
 * like "探头" that no dictionary holds. The run is collected across segment
 * boundaries, because the pairs must reach the characters a dictionary
 * separated. Every other word is kept whole.
 *
 * `Intl.Segmenter` is available in every browser the reader targets and in
 * Node; the fallback keeps older engines working with the upstream default
 * (split on Unicode spaces and punctuation), expanding runs of Han the same
 * way.
 */
export function tokenize(text) {
  var value = String(text === null || text === undefined ? "" : text);
  if (!value) {
    return [];
  }

  function flush(run, tokens) {
    if (run) {
      var grams = hanGrams(run);
      for (var gram of grams) {
        tokens.push(gram);
      }
    }
    return "";
  }

  if (SEGMENTER) {
    var tokens = [];
    var run = "";
    var segments = SEGMENTER.segment(value);
    for (var segment of segments) {
      if (!segment.isWordLike) {
        run = flush(run, tokens);
        continue;
      }
      if (HAN.test(segment.segment)) {
        run += segment.segment;
      } else {
        run = flush(run, tokens);
        tokens.push(segment.segment);
      }
    }
    flush(run, tokens);
    return tokens;
  }

  return value
    .split(/[\s\p{P}]+/u)
    .filter(Boolean)
    .flatMap(function (word) {
      return HAN.test(word) ? hanGrams(word) : [word];
    });
}

/** Flatten the outline into one searchable string. */
export function headingsText(toc) {
  var parts = [];

  function walk(entries) {
    if (!Array.isArray(entries)) {
      return;
    }
    entries.forEach(function (entry) {
      if (!entry) {
        return;
      }
      if (entry.text) {
        parts.push(entry.text);
      }
      walk(entry.children);
    });
  }

  walk(toc);
  return parts.join(" ");
}

/**
 * Build a search index over the payload documents.
 *
 * Documents are added in payload order, so equal scores keep that order when
 * results are sorted, which keeps the filtered list deterministic.
 */
export function createSearch(docs) {
  var index = new MiniSearch({
    idField: "id",
    fields: ["title", "headings", "description", "text", "tags", "categories"],
    storeFields: ["id"],
    tokenize: tokenize,
    searchOptions: {
      boost: { title: 4, headings: 2, description: 2 },
      prefix: true,
      combineWith: "AND",
    },
  });

  index.addAll((docs || []).map(recordOf));

  return index;
}

/**
 * Ids matching `query`, best match first.
 *
 * `fields` narrows the query to some of the indexed fields — the reader's
 * field scope — and is absent or holds every indexed field for an unrestricted
 * search, which is what every caller that never heard of scopes already
 * expects. An array that names nothing is the other extreme the panel can
 * reach by unchecking every field: a scope that reads no field at all finds
 * nothing, honestly, rather than quietly searching everything the reader
 * just switched off.
 *
 * Returns `null` for an empty query, which the caller reads as "no filter"
 * rather than "nothing matches".
 */
export var SEARCH_FIELDS = [
  "title",
  "categories",
  "tags",
  "text",
  "headings",
  "description",
];

export function search(index, query, fields) {
  var value = String(query === null || query === undefined ? "" : query).trim();
  if (!value) {
    return null;
  }

  var options;
  if (Array.isArray(fields)) {
    var names = fields.filter(function (field) {
      return SEARCH_FIELDS.indexOf(field) !== -1;
    });
    if (!names.length) {
      return [];
    }
    if (names.length < SEARCH_FIELDS.length) {
      options = { fields: names };
    }
  }

  return index.search(value, options).map(function (result) {
    return result.id;
  });
}

/* ---------- context around a hit ---------- */

/**
 * Characters of text kept before a hit, before the ellipsis.
 *
 * The result row caps its context at one line, and a one-line cut reads the
 * text from its start — so the highlighted word has to sit near the head of
 * the window, or a narrow screen would cut the very words the reader typed
 * out of the row that found them. Twenty characters is a lead-in short
 * enough to survive that cut at every width the panel is used at, and still
 * enough to show how the sentence was running.
 */
export var SNIPPET_LEAD = 20;

/**
 * Display-width units of text kept after a hit, before the ellipsis.
 *
 * One unit is the advance of one full-width character — one em — and Latin
 * script packs roughly two characters into it: a CJK row holds a hundred
 * characters where a Latin row holds about two hundred, and both fill the
 * line the result row cuts its context at. The row measures its own line in
 * the same units and hands the budget back through a `tailUnits` option, so
 * a wider dialog or a different typeface follows the layout the reader has
 * instead of this estimate — which stays as the answer for a caller that
 * renders without a layout to read. Measuring in units, not pixels, keeps
 * layout questions outside the engine.
 */
export var SNIPPET_TAIL = 100;

/** Stands in for text a snippet had to drop. */
export var ELLIPSIS = "\u2026";

/**
 * A character a word does not run through: one that belongs to no word.
 *
 * Whitespace, punctuation, symbols and the ideographic characters a Chinese
 * sentence is written without spaces between. They delimit words just as a
 * space does, so a prefix match must not reach across one — and note that `<`
 * and `>` are symbols rather than punctuation, which is why a query "bold"
 * must be told it does not start at the "b" of "<b>".
 */
var VALUE_END = /^[\s\p{P}\p{S}\p{Ideographic}]$/u;

/**
 * The query split into the phrases a context is searched for.
 *
 * This is deliberately not the engine's `tokenize`: the reader's query is
 * matched against the document as written, so a run of Han characters is one
 * phrase that has to appear in the text exactly as typed — "探头" is found
 * where those two characters sit together, never as a "探" here and a "头"
 * there. Spaces and punctuation in the query separate phrases, and every
 * other word the segmenter finds is a phrase of its own.
 *
 * The comparison itself ignores case without lowercasing anything: see
 * `matchesAt`.
 */
export function terms(query) {
  var value = String(query === null || query === undefined ? "" : query);
  if (!value) {
    return [];
  }

  var phrases = [];

  function flush(run) {
    if (run) {
      phrases.push(run);
    }
    return "";
  }

  if (SEGMENTER) {
    var run = "";
    var segments = SEGMENTER.segment(value);
    for (var segment of segments) {
      if (!segment.isWordLike) {
        run = flush(run);
        continue;
      }
      if (HAN.test(segment.segment)) {
        run += segment.segment;
      } else {
        run = flush(run);
        phrases.push(segment.segment);
      }
    }
    flush(run);
    return phrases;
  }

  return value.split(/[\s\p{P}]+/u).filter(Boolean);
}

/**
 * Whether `needle` starts at `index` in `haystack`, ignoring case.
 *
 * Compared character by character instead of through a lowercase copy of the
 * whole string: lowercasing can change a string's length (the Turkish "İ"
 * becomes two code points), which would move every later offset.
 */
function matchesAt(haystack, index, needle) {
  for (var offset = 0; offset < needle.length; offset += 1) {
    var left = haystack.charAt(index + offset);
    var right = needle.charAt(offset);
    if (left.toLowerCase() !== right.toLowerCase()) {
      return false;
    }
  }

  return true;
}

/**
 * Whether a word can start at `index`.
 *
 * A word starts where nothing continues it: at the beginning of the text, or
 * after a space, a punctuation mark or a symbol. Without that test a query
 * "cat" would "hit" the middle of "concatenate" and the snippet would point at
 * a place the reader never asked about.
 */
function startsWord(text, index) {
  if (index === 0) {
    return true;
  }

  // A surrogate pair is one character and cannot be split: stepping into the
  // middle of one would make the test see half a character and never a break.
  var before =
    index >= 2 && isLowSurrogate(text.charCodeAt(index - 1))
      ? index - 2
      : index - 1;
  return VALUE_END.test(String.fromCodePoint(text.codePointAt(before)));
}

/** Whether a UTF-16 unit is the second half of a surrogate pair. */
function isLowSurrogate(code) {
  return code >= 0xdc00 && code <= 0xdfff;
}

/**
 * Where `term` is first found in `text` as a whole word or the start of one.
 *
 * A word the reader typed exactly wins over a longer word it merely begins —
 * "cat" finds "cat" before "catalogue" — because a snippet then shows the word
 * as written. Words are compared in the order they appear, so the earliest
 * hit of one term is taken whichever pass found it.
 *
 * Prefix matching mirrors the engine's `prefix: true`: a query "introd" is a
 * hit on "introduction" in the index, so it has to be a hit here too, or a
 * result would be listed with no context to show for it. `whole` restricts
 * the search to complete words, which is the first pass. `from` is where the
 * scan may start, so a caller walking the text for every hit does not pay for
 * the part it has already passed; the word boundary is still judged against
 * the whole text, which is what a cut string would get wrong.
 */
function indexOfTerm(text, term, whole, from) {
  if (!term) {
    return -1;
  }

  var fallback = -1;
  for (
    var start = Math.max(0, from || 0);
    start + term.length <= text.length;
    start += 1
  ) {
    if (!matchesAt(text, start, term) || !startsWord(text, start)) {
      continue;
    }

    var end = start + term.length;
    if (
      !whole ||
      end === text.length ||
      VALUE_END.test(String.fromCodePoint(text.codePointAt(end)))
    ) {
      return start;
    }
    if (fallback === -1) {
      fallback = start;
    }
  }

  return whole ? -1 : fallback;
}

/**
 * The most literal hit of `query` in `text`, as `{ start, length }`, or `null`.
 *
 * The earliest exact hit of any term is chosen first, so a snippet shows a
 * word the reader typed as typed; only when no term appears as a whole word
 * does the prefix pass run, and then only for queries the engine would have
 * matched that way. The returned length is the length of the term itself, so
 * a prefix hit is highlighted as what the reader typed — the rest of the word
 * it begins stays unmarked.
 */
function locate(text, query) {
  var haystack = String(text === null || text === undefined ? "" : text);
  var words = terms(query);
  var best = null;

  function consider(whole) {
    words.forEach(function (term) {
      var start = indexOfTerm(haystack, term, whole);
      if (start === -1) {
        return;
      }
      if (
        best === null ||
        start < best.start ||
        (start === best.start && term.length > best.length)
      ) {
        best = { start: start, length: term.length };
      }
    });
  }

  consider(true);
  if (best) {
    return best;
  }

  consider(false);
  return best;
}

/**
 * Every hit of `query` in `text`, as `{ start, length }`, sorted and disjoint.
 *
 * The search panel reads a whole document now, so the reader sees every place
 * the words appear rather than one cut-out paragraph; this is that list. The
 * hits are taken in reading order: a hit starts at a word boundary, matches
 * case-insensitively, and a prefix hit runs exactly the length of the term
 * typed — so what is highlighted here reads exactly like the context the
 * same query produced in the result list. An earlier prefix hit is never
 * given up for a later whole word: the enumeration walks the text, it does
 * not search for the most literal place first, and every occurrence the scan
 * passes is one the result list names.
 *
 * Overlaps are merged rather than nested: a word can begin inside a longer
 * word already highlighted ("cat" inside "catalogue" that "cata" began), and
 * two highlights on one character would mean either nested `<mark>` elements
 * or one highlight shortened. Merging keeps the list usable as a set of
 * character ranges, which is what the caller walks.
 *
 * The scan advances past each hit rather than one character at a time, so a
 * word repeated a thousand times costs a thousand steps, not a thousand times
 * the length of the text.
 */
export function matchRanges(text, query) {
  var value = String(text === null || text === undefined ? "" : text);
  var words = terms(query);
  if (!value || !words.length) {
    return [];
  }

  var found = [];
  var from = 0;

  while (from < value.length) {
    var hit = locateFrom(value, words, from);
    if (!hit) {
      break;
    }

    var previous = found.length ? found[found.length - 1] : null;
    if (previous && hit.start < previous.start + previous.length) {
      // The new hit begins inside the one before it: the earlier range grows
      // to cover both, so no character is highlighted twice.
      previous.length = Math.max(
        previous.length,
        hit.start + hit.length - previous.start,
      );
    } else {
      found.push(hit);
    }

    from = hit.start + hit.length;
  }

  return found;
}

/**
 * The first hit of any of `words` in `value` at or after `from`.
 *
 * The scan walks the text in reading order and stops at the first place a
 * word can begin — a whole word and a prefix of one are the same place here:
 * the first word-boundary match the scan meets *is* the next occurrence, and
 * it runs exactly the length of the term that matched, so the highlight
 * covers what the reader typed and never the rest of the word it begins.
 * Whole-first picking, `locate`'s single-shot rule, is deliberately not
 * repeated here: `matchRanges` walks the text hit by hit, and letting a
 * later whole word pull the scan past an earlier prefix hit would drop every
 * occurrence in between — the result list would number fewer places than
 * the preview marks, and the two would no longer describe the same passage.
 *
 * Only positions the scan has not passed are considered, which is what lets
 * `matchRanges` consume the text once instead of re-scanning it per hit. The
 * scan runs over the whole text and simply ignores the part before `from`:
 * cutting the text at `from` first would make its first character look like
 * the start of a word, and a word hidden at a cut — "intro" in "intro", when
 * the scan has already passed the "o" — would then be found inside a longer
 * word and highlighted as though the author had written it.
 *
 * When several words of one query begin at the same place, the longest wins,
 * which is what a highlight of that place covers.
 */
function locateFrom(value, words, from) {
  for (var start = Math.max(0, from || 0); start < value.length; start += 1) {
    var best = null;
    for (var index = 0; index < words.length; index += 1) {
      var term = words[index];
      if (start + term.length > value.length) {
        continue;
      }
      if (!matchesAt(value, start, term) || !startsWord(value, start)) {
        continue;
      }

      // A prefix hit runs exactly the length the reader typed: the mark must
      // stop where the query stops, not stretch over the rest of the word.
      if (best === null || term.length > best.length) {
        best = { start: start, length: term.length };
      }
    }
    if (best) {
      return best;
    }
  }

  return null;
}

/**
 * The text around the first hit of `query` in `text`.
 *
 * Returns `{ before, hit, after, trimmedStart, trimmedEnd }` or `null` when the
 * text holds no hit at all — a document matched on its title only, for
 * instance. The three parts are separate strings so the caller can wrap the
 * middle one in an element of its own without ever building markup out of
 * document text: the snippet is assembled from text nodes, never from HTML.
 *
 * The two flags say whether text was dropped at that end, which is what the
 * caller draws as an ellipsis. They are kept apart from the text itself so a
 * document that really contains "\u2026" cannot be confused with a truncation.
 *
 * `options.radius` is how many characters are kept on each side; a
 * `tailUnits` option instead widens the tail by display width — the row's
 * own measure of the line it renders into.
 */
export function matchSnippet(text, query, options) {
  var value = String(text === null || text === undefined ? "" : text);
  var found = locate(value, query);
  if (!found) {
    return null;
  }

  return cutAround(value, found.start, found.length, options);
}

/**
 * Whether the code renders as a full-width glyph.
 *
 * The ranges are the CJK and Hangul scripts, their punctuation and the
 * fullwidth forms — the characters that advance one em. A surrogate stays
 * half a unit: the supplementary CJK blocks a surrogate pair names are rare
 * in a snippet, and under-measuring one only costs the row a character of
 * tail.
 */
function isWideCode(code) {
  return (
    (code >= 0x1100 && code <= 0x11ff) ||
    (code >= 0x2e80 && code <= 0x9fff) ||
    (code >= 0xa960 && code <= 0xa97f) ||
    (code >= 0xac00 && code <= 0xd7ff) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xff01 && code <= 0xff60) ||
    (code >= 0xffe0 && code <= 0xffe6)
  );
}

/**
 * The offset a tail of `budget` display-width units reaches, counting one
 * unit per full-width character and half a unit per any other. One character
 * is always kept: a budget too small for even the character at the cut still
 * shows it, where an empty tail would read as a hit without any context.
 */
function widthTail(text, end, budget) {
  var at = end;
  var used = 0;
  while (at < text.length) {
    var units = isWideCode(text.charCodeAt(at)) ? 1 : 0.5;
    if (used > 0 && used + units > budget) {
      break;
    }
    used += units;
    at += 1;
  }
  return at;
}

/**
 * The text around the range that begins at `start` and runs `length` far.
 *
 * `matchSnippet` finds its range and cuts around it; `occurrences` is handed
 * the ranges already — one per place the query occurs — and cuts around each,
 * so the cut lives here for both. It is the same cut whatever the caller: a
 * short lead before the hit and a long tail behind it — together about one
 * row line, with the hit kept where a one-line cut can never take it — moved
 * to a word boundary where one is close enough to reach, with the two flags
 * saying whether text was dropped at that end.
 *
 * The tail is measured in display-width units — one per full-width character,
 * half per Latin one — so a row of either script fills the same line. A
 * `tailUnits` option carries the budget the caller measured off the row it
 * renders (column width over font size); the default is `SNIPPET_TAIL`. A
 * `lead`/`tail`/`radius` option still cuts by plain characters, which is
 * what the tests use to exercise the boundary logic at small sizes.
 */
function cutAround(text, start, length, options) {
  var byCharacter =
    options &&
    (typeof options.tail === "number" || typeof options.radius === "number");
  var lead =
    options && typeof options.lead === "number"
      ? Math.max(0, options.lead)
      : options && typeof options.radius === "number"
        ? Math.max(0, options.radius)
        : SNIPPET_LEAD;

  var end = start + length;
  var from = Math.max(0, start - lead);
  var to;
  if (byCharacter) {
    var tail =
      typeof options.tail === "number"
        ? Math.max(0, options.tail)
        : Math.max(0, options.radius);
    to = Math.min(text.length, end + tail);
  } else {
    var budget =
      options && typeof options.tailUnits === "number"
        ? Math.max(0, options.tailUnits)
        : SNIPPET_TAIL;
    to = widthTail(text, end, budget);
  }

  // A window that begins or ends inside a word would read as a typo, so the
  // cut moves to the word boundary when one is close enough to reach — and
  // only then: a window with no space in it is already a whole number of
  // words, however it was measured, so it is kept as it is.
  if (from > 0) {
    var space = text.slice(from, start).search(/\s/);
    if (space !== -1) {
      from += space + 1;
    }
  }
  if (to < text.length) {
    var endSpace = text.slice(end, to).search(/\s\S*$/);
    if (endSpace !== -1) {
      to = end + endSpace;
    }
  }

  return {
    before: text.slice(from, start),
    hit: text.slice(start, end),
    after: text.slice(end, to),
    trimmedStart: from > 0,
    trimmedEnd: to < text.length,
  };
}

/**
 * The searchable heading text of one document.
 *
 * The embedded payload carries the outline structure, so the text is gathered
 * here; the pages format's corpus carries it pre-flattened under
 * `headings`, because the browser never sees that payload's outlines. Both
 * must produce the same string for a hit in a heading to read the same way.
 */
export function headingsOf(doc) {
  if (doc && typeof doc.headings === "string") {
    return doc.headings;
  }
  return headingsText(doc && doc.toc);
}

/**
 * The description one document declares, wherever its record shape carries it.
 *
 * The payload keeps the field optional and the corpus omits it for a sealed
 * document — a description speaks about the body, so it is sealed with it —
 * and a decrypted model answers for the public one the payload carried. A
 * record without a description answers an empty string, which indexes to
 * nothing and falls the summary through to the outline.
 */
export function descriptionOf(doc) {
  return (doc && typeof doc.description === "string" && doc.description) || "";
}

/**
 * The one record the engine indexes for any document it is handed.
 *
 * A payload document, a corpus record of the pages format and a model a
 * password just opened all carry their title, outline, description and text
 * differently: the payload holds the outline structure, the corpus a
 * pre-flattened string, and the decrypted model the structure again. Indexing
 * every one through this single mapping is what keeps the fields the same
 * shape wherever they came from — `headingsOf` reads the pre-flattened string
 * where it is present and flattens the outline where it is not, so a hit in a
 * heading ranks the same way in both formats. The dynamic index updates of a
 * decryption use it too: a record that replaces a sealed one describes the
 * document exactly as the initial build indexed it.
 */
export function recordOf(doc) {
  return {
    id: doc.id,
    title: doc.title || "",
    description: descriptionOf(doc),
    headings: headingsOf(doc),
    text: doc.text || "",
    tags: Array.isArray(doc && doc.tags) ? doc.tags : [],
    categories: Array.isArray(doc && doc.categories) ? doc.categories : [],
  };
}

/**
 * One entry per place the query occurs: the document, the passage around that
 * place, and which occurrence of the document it is.
 *
 * `docs` is the payload's document list — or the corpus records of the
 * pages format, which carry the same fields — and `ids` the ids the
 * engine ranked, in that order — the result list shows the engine's ranking,
 * never a re-sort of its own, and the hits of one document stay together: a
 * document ranked first lists all its hits before the next document's first.
 * Within a document the entries follow the body's own order, `hit` counting
 * the occurrences from zero, which is what lets the preview scroll to the
 * place a row describes.
 *
 * The list is never truncated: the reader asked for every place the words
 * appear, and enumerating them is one linear scan of each ranked document's
 * text. A document with no hit in its body but one in its title, outline or
 * description is still listed once, as `hit: -1` — no body occurrence to
 * scroll to — with a context cut from the description where the document
 * declares one, from the outline otherwise, and from the title itself when
 * that is all that matched: a row that quotes nothing reads as no result.
 *
 * `options.fields` is the field scope the query was asked under, and the
 * enumeration reads nothing the scope switched off: without `text` in the
 * scope the body is never scanned — a document the title found lists once,
 * whatever the body holds, for a row that quotes the body would read as the
 * content having matched when the reader asked for titles alone — and the
 * fallback context is cut from whichever of description, outline and title
 * the scope still reads. A row that can quote nothing reads as no result at
 * all, so the title itself is the last resort: the row names the words the
 * reader typed where they matched. An absent scope is the unrestricted
 * search every existing caller expects, and reads everything.
 */
export function occurrences(docs, ids, query, options) {
  var scope = (options && options.fields) || null;
  var reads = function (field) {
    return !scope || scope.indexOf(field) !== -1;
  };
  var readBody = reads("text");
  var readDescription = reads("description");
  var readHeadings = reads("headings");
  var readTitle = reads("title");

  var byId = new Map();
  (docs || []).forEach(function (doc) {
    byId.set(doc.id, doc);
  });

  var entries = [];

  (ids || []).forEach(function (id) {
    var doc = byId.get(id);
    if (!doc) {
      return;
    }

    var body = String(doc.text || "");
    var ranges = readBody ? matchRanges(body, query) : [];
    if (!ranges.length) {
      // The description and the outline are both part of what the engine
      // indexes, so a hit there is a hit worth showing; the description is
      // searched first, because a summary written for the reader says more
      // than a list of headings, and the outline answers for the documents
      // that declare no description. The title is the last resort: a row
      // that quotes nothing reads as no result, and the words the reader
      // typed are exactly where the title matched. Whichever field the
      // scope switched off is never quoted.
      entries.push({
        id: doc.id,
        title: doc.title || doc.id,
        path: doc.id,
        snippet:
          (readDescription &&
            matchSnippet(descriptionOf(doc), query, options)) ||
          (readHeadings && matchSnippet(headingsOf(doc), query, options)) ||
          (readTitle && matchSnippet(doc.title || "", query, options)) ||
          null,
        hit: -1,
      });
      return;
    }

    ranges.forEach(function (range, index) {
      entries.push({
        id: doc.id,
        title: doc.title || doc.id,
        path: doc.id,
        snippet: cutAround(body, range.start, range.length, options),
        hit: index,
      });
    });
  });

  return entries;
}
