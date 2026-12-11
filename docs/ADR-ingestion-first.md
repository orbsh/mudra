# ADR: ingestion first — a page is a row before it is a window

> **Languages:** English (primary) · [中文](ADR-ingestion-first.zh-CN.md)

Date: 2026-12-11  Status: **accepted** (the premise; every feature below is implemented and says where it lives)

## Problem

A browser is built on an assumption about how many pages one person holds at once: single digits, read one at a time, slowly. The classic design encodes it everywhere — a tab strip that gives each page a column of screen, one renderer process per page kept alive, and no notion of a page that exists while nobody is looking at it. That was correct while the reader was the bottleneck.

The reader is no longer the bottleneck. Pages now arrive faster than anyone can read them: feeds, channels, agents and batch jobs produce text orders of magnitude faster than a person consumes it. What a person does with that flow is not reading, it is **keeping** — and a design that charges a process per kept page cannot keep anything.

Two failures follow, and they are different problems wearing one symptom:

- **memory**: N pages × a renderer process, so "too many tabs" is an out-of-memory kill before it is an inconvenience;
- **navigation**: a tab strip is a spatial index with no ranking. Past a dozen rows it degrades into scrolling, and it cannot be walked by a program at all.

## Decision

mudra is ingestion-first: **opening a page is a store write first and a window second.** The page list is the primary object; a window is one way to look at it.

None of what follows is new work invented for this ADR — each item already exists to serve this premise, and each one points at where it lives.

### A kept page costs bytes, not a process

A page row is a url, a title, two rank nibbles, marks and timestamps. Ten thousand of those are a store; ten thousand windows are a dead machine. So the number a person may keep is bounded by disk rather than by RAM, and windows are created on demand and closed freely.

### Closing is the norm; deleting is the exception

`closed_at` and `deleted_at` are separate columns on purpose. Closing keeps the id, the title, the picture, the marks and the tags; `/reopen {page_id}` brings the same row back with the same id (`PendingRevive` hands the arriving target to that row). A store the reader is expected to grow must not make deletion the way to tidy up.

### A link can arrive as a row with no window at all

`/collect` — and a lone `mudra <url>`, which is the shape `xdg-open` calls through `$BROWSER` — writes the row immediately and takes the title and the picture in the background: a tab of the context's running browser, closed again, or a headless browser when nothing holds that profile. This is the premise at its sharpest: the reader asked to **keep** a link, not to leave what they were reading.

### Every row carries a picture

`~/.local/share/mudra/thumbs/<page id>.webp`, written by the daemon for each live page (once at load, then a bounded number of re-shots while it settles). A stored page must be recognizable without being opened, or a list of thousands is a list of favicons.

### The list is a query, not a layout

The tab strip's replacement is a sorted, filtered view over the store: last open (MRU), the two rank nibbles carried on the row (`importance`, `urgency`), tag `rank` axes for the dimensions the row does not carry, the `read` / `done_at` / `pin_at` marks, and the tag tree as the filter. It scales because how many rows are on screen is a rendering budget, not a property of the store.

Pinning earns its own line: a pinned row's record is frozen (`note_open` returns early), because a page the reader has decided about must not be rewritten by every later visit.

### Machines can walk the list; they cannot walk a tab strip

The list is an interface. `/ai_pending` and `/ai_note` (see `docs/ideas/ai-annotation.md`) are the batch face for a model that lives outside the daemon; hooks fire on page events; export writes kept pages out under rules. A tab strip has no such surface — it exists only to be looked at.

### Two trees, two questions

Tags form trees for classification and annotation ("what is this"). Page rows link through `parent_id` for provenance ("where did it come from"). Both are needed, because a kept page has both a subject and a history.

### No favorites list

`ADR-no-favorites`: membership is not a bit. The rank axes carry it, so "keep this" stays expressible with the reason intact.

## What does not follow

The window is still one process per page, and this ADR does not claim otherwise. It says windows are not the storage, not that they are free: live pages are still bounded by memory, which is exactly why closing is cheap and normal.

## Consequences

- Anything that assumes a small count dies: per-page affordances in a strip (favicon row, close button per item), "last N" state, menus built per page.
- The console is the primary surface and the window is a viewer. Work on the window (paging, hints, the address line) is about reading one page well; work on the list is about holding thousands.
- A new verb has to answer "does this survive ten thousand rows". A write that loops per page is a redesign, not an optimization.