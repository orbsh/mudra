# Idea: a model reads the page, and the panel keeps the answer next to it

**Status**: idea, recorded 2026-12-04. Not a decision — no ADR, no PLAN item on its own. This file is the shape of the thing so the first slice can be argued about before it is built.

## 1. What is actually missing

The store knows three things about a page: its url and title, when it was opened and closed, and what tags were attached. It does not know what the page *said*. Every attempt to answer "why did I keep this" or "which of these forty weixin articles is the one about TinyLFU" happens in the reader's head, and the panel can only offer the title.

A summary is the missing column. And the moment there is a summary there is also, unavoidably, a second opinion about tags: a model that read the page can place it in a tree the reader already maintains, better than the reader can do from a title at 1am.

Two words in "let AI filter tags" are worth separating before anything is built, because they are different features with different failure modes:

- **Place this page in my tag tree.** The tree exists; the model may only *choose*, never mint names.
- **Tell me this page is not worth keeping.** A verdict, orthogonal to tags — a well-tagged page can still be junk.

## 2. Key the answer by URL, not by page

Page rows are *opens*, not pages: the same url opened twice is two rows, linked into a tree by `parent_id`. That is right for "what was on my screen" and wrong for "what does this text say" — the second is a property of the document, and one document would collect N summaries that drift apart as the model or the prompt changes.

So the annotation lives in its own table keyed by the url (or its hash), and every page row that shares the url reads the same annotation. The store gains `page_doc`: `{ summary, tags, verdict, model, prompt_ver, fetched_at, text_hash }`.

## 3. The daemon does not talk to a model

mudrad is a control plane with no vendor, no key and no retry policy; a page-open must never wait on an API. So the model lives outside, in whatever runner the reader already has (a script, an agent turn), and the daemon only exposes the three faces that make that possible:

    GET  /ai_pending?limit=50   urls with no annotation, or whose text_hash moved
    POST /ai_note               write one annotation back (url, summary, tags, verdict, provenance)
    (no new verb for reading)   the text comes from the live page when it is open

The text itself is worth a decision rather than a default. For an open page, ask the page: `document.body.innerText` through its CDP session is the exact text the reader saw, already past the login wall and past the lazy-load placeholder, and it costs no second extractor. For a closed page — most of the store — something has to fetch it; that is the one piece of this idea that needs a dependency, and it should stay inside the runner, never in the daemon.

## 4. Tags: select, never mint

The tag tree is a rank tree with names, aliases and notes; its meaning is in where each node sits, not only in its label. A model that invents nodes will, within a month, produce `ai/misc/other` beside the reader's `tools/rust/async` — and the tree's whole value is that it does not have two ways to say one thing.

So: the prompt carries the serialized tree (alias + note are the semantics), and the output is a list of existing tag ids with a one-line reason each. New tags are allowed as a *proposal* in a pending area, accepted or discarded from the panel one at a time; nothing a model produces ever lands in the tree by itself.

The verdict is separate and cheaper: `keep` / `drop`, with a reason. It must not act on its own either — a `drop` only affects which rows the panel shows by default. Closing a window because a model said so would make the panel lie about the reader's own browser.

## 5. The link is provenance, not decoration

"Summary with a link to the source" is not a hyperlink under a paragraph; it is the set of facts that make the paragraph checkable months later: the url it was made from, when it was fetched, a hash of the text, which model, and which prompt version. Without them a summary is a rumour that looks like a fact — nobody can tell whether it went stale because the page changed or because it was always wrong.

`text_hash` earns its place at display time: when it no longer matches the page's current text, the panel marks the summary stale instead of showing it as if it were current.

## 6. Where it shows

One grey line under each page's title, a `…` while nobody has looked at it yet, and the same line holds the verdict dot, the source link and the suggested tags as dashed capsules (click accepts one). No fifth surface: the annotation is a property of the row, and a second place to read it would be a second thing to keep in sync.

## 7. The smallest first slice

One table (`page_doc`), two verbs (`/ai_pending`, `/ai_note`), one runner script that reads pending → gets text (live page first, fetch as fallback) → asks a model → writes back, and the panel row rendering. That is a day, and it is enough to find out whether the summaries are worth their tokens before investing in batching, deduplication or a queue.

## 8. Why not the obvious alternatives

- **Do it in the extension.** The extension has no key, no model and no network budget of its own; giving it one makes the browser the semantic authority, and the browser is the thing being observed.
- **Let the daemon call the API inline.** It puts a vendor, a key, a rate limit and a backoff policy inside the control plane, and every page-open becomes a network dependency. The panel would inherit an outage it cannot explain.
- **Key by page id.** N annotations per document, drifting; and the tree would show a page as summarised or not depending on which open row you looked at.
- **Let the model write the tag tree.** Naming pollution, and the tree is the one structure whose value comes from the reader having chosen every node.
- **Summaries without provenance.** Undecidable staleness, and a summary that cannot be re-derived after a prompt change.
- **A "summary" surface / feed.** The summary is a property of a row; a separate place to read them is a second view of the same data and a second thing to keep in step.

## 9. Still open

- Whether the summary is in the page's language or the reader's — the reader's, probably, while tag matching stays in the tree's language, but that is two languages in one call.
- Cost shape: per page at open time, or in batches over the backlog. Batches are cheaper and staler; the backlog is where the value is, so the first slice should probably be batch-only.
- Whether `/ai_pending` should exclude pages the reader closed within seconds (visited and abandoned is rarely worth a summary).
- Whether the verdict deserves its own field at all, or whether "drop" is simply the absence of tags. It probably deserves its own field: silence and "I looked and it is junk" are different facts, and only one of them is about the page.