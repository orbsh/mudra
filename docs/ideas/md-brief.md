# Idea: a brief is a page whose children are the links it mentions

**Status**: slices 1–2 landed 2026-12-11 — `POST /brief {title, markdown, ctx?, path?}` writes the document under `<data>/md`, makes it a page row with no picture, and adopts its links as child rows (a row the store already held is reused and keeps its parent). The console now shows a brief's children in the document's own order and finishes the
whole digest with one mark (`/brief_done`). Slice 3 (§5, the md reader) is still idea.

**Not searchable, on purpose.** A brief is a *temporary console*: something an agent (or a
script) produces when it is wanted, used once, and dismissed — so its markdown lives as a
file (or does not survive at all), never in an index. What a reader keeps long-term is the
`m` export, and that is where the store's duty ends. Measured: a two-link brief produced the file, the parent row and one new child row carrying the link text as its title.

## 1. The flow this is for

At the scale mudra is built for (`ADR-ingestion-first`), nobody reads the inflow. An agent reads it: it filters, merges, and writes **one brief** — a markdown file with a paragraph per item and the source link on each line. The reader skims the brief and opens two of the forty links.

Today the brief is a file outside mudra and the links in it are dead text. The reader copies a url into the address line, which makes a page row with no relationship to the brief it came from — and the one thing mudra already knows how to record, *where a page came from*, is lost.

## 2. The shape

A brief is **a page row** — the document itself — and the links it mentions are **its children**, through the `parent_id` mudra already keeps. That is the same tree a clicked link makes inside the browser: a page has a parent because something led there. Here the something is the brief.

So the reader's picture stays one list: the brief is a row, the links it mentions are rows underneath it, collapsed until expanded. `docs/SCHEMA.md` needs nothing new; `/ctx_pages` already renders a tree with `parent_id`.

Ingest, as one verb (landed):

    POST /brief { ctx?, title, markdown, path? }
      → writes the brief as a page row: url = the file (file:///<path>) or a
        brief://<site>/<date> pseudo-url, title, `no_thumb` (there is nothing to
        look at), markdown in the page body store (see §4)
      → extracts every http(s) link from the markdown, in order
      → for each: a child row (`collect_page` semantics — no window, closed at
        birth, `parent_id` = the brief), title = the link text the brief gave it
      → answers { page_id, path, children: N, reused: M }

Extraction is the boring part and should stay boring: `[text](url)`, bare urls, and `<url>` autolinks; strip tracking parameters? No — the url the brief names is the url, and rewriting it would break dedupe against pages the reader already has.

Duplicates: a url the context already holds a row for is **not** copied and **not** re-parented — the brief mentions a page, it does not adopt one — and the answer counts them (`{ reused: M }`). Linking a page to several briefs needs `parent_id` to grow into a set, which is a schema change for later.

## 3. What the reader does with it

Nothing new in the panel is required for the first slice: the brief expands into its links and the existing row actions apply — open, focus, reopen, tag, rank, done, pin. "A temporary console" is exactly right: the console filtered to `parent_id = this brief`.

The second slice is where the panel earns its keep: a brief row's expanded children are *ranked* by the brief's own order rather than MRU (`position` already exists for exactly this), and the reader can dismiss a whole brief in one act (close the parent, close the children) instead of forty clicks.

## 4. Where the markdown lives

The row needs the text, and its home is already decided: **`<data>/md/`**, the subdirectory next to `thumbs/` (the daemon owns both, and an exported page is mudra's record of what it holds). What is still open is whether the row *points* at that file or *copies* it into the store:

- **The file is the truth** (row carries `url = file://<data>/md/…`). Editing the brief in any editor is editing what mudra reads; mudra renders it when opened. Nothing to synchronise, and the file is inside mudra's own directory rather than at some path the reader chose — the risk left is only that a file and a row can disagree about existing.
- **The store is the truth, the file is an export** (a `page_body` table keyed by page id). This is the direction `ADR-ingestion-first` points: a row should stand on its own, and the same machinery is what `docs/ideas/ai-annotation.md` wants for summaries. Cost: a new table, and the prose in a `DocumentEncode` blob rather than in a file the reader can grep.

Decided 2026-12-11: **the brief is not stored for retrieval.** It is a temporary console, produced on demand and dismissed; the file is the whole record, and nothing about it goes into the store beyond the page row that carries the links. The durable half of this idea is the export (`m` → `<data>/md`), which is the reader's equivalent of a bookmark.

## 5. The md reader (later)

Rendering markdown inside a mudra window is a different job from the console: the console is a list of rows, a brief is running text with links in it. The reason to build it is the **hover action panel** — the same affordance the console's row 1 has (hover a title → picture, hover actions), applied to a link inside prose: open, collect without opening, tag, focus if already open.

Two hard parts, in order of risk:

1. **Which links are already in the store.** A brief's forty links have rows (children, §2), so the panel can say "open" vs "reopen" vs "kept" without a request per hover — one pull at render time, keyed by url.
2. **Rendering without a framework.** The window is chromium with the mudra extension loaded; a `file://` markdown page rendered by the extension itself (a content script that turns the `<pre>` into html) keeps the whole thing inside one process and one codebase. A separate renderer (the panel's wasm) is the other option, at the cost of a second UI.

## 6. What this does not change

- The brief gets **no picture**: `/collect {no_thumb: true}` exists for this, because at this scale the pictures are the first thing to hit the disk.
- The brief is **not a favourite**: no new membership bit — it is a page row like any other (`ADR-no-favorites`).
- The brief does not talk to a model. Whatever produced it lives outside; `/brief` is the door it comes in through, and the daemon stays a control plane with no vendor and no key.