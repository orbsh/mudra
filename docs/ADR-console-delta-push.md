# ADR: the console is fed by a delta push, not by a refresh hint

> **Languages:** English (primary) · [中文](ADR-console-delta-push.zh-CN.md)

Date: 2026-12-05  Status: **accepted, implemented**; the *transport* half of this decision was reversed the next day — verbs now ride the socket (`ADR-console-ws-rpc.md`). What stands here is the push shape: rows, not a refresh hint.

## Problem

The panel writes and then waits for a number. `{"epoch":N}` on :9300 is the only push; when it changes the panel re-pulls `/forest` and `/ctx_pages` whole (`crates/mudra-panel/src/lib.rs:255`, and the write at `:331` has no local apply path at all). One click therefore costs a full round of shape, and the cost grows with the archive.

Measured on the live daemon (136 pages, 12 contexts, 1 tag edge in the store):

| read | pages | time | payload |
|:--|--:|--:|--:|
| `/forest` | — | 17–23 ms | 3.5 KB |
| `/ctx_pages` ctx=work | 5 | 28 ms | 1.2 KB |
| `/ctx_pages` ctx=inbox | 105 | 220 ms | 33 KB |
| `/ctx_pages` all | 136 | 295 ms | 40 KB |
| `/ctx_pages` ctx=default | 0 | 16 ms | 22 B |

The read was linear in page count with a per-row term that is the store's, not the join's: `/ctx_pages` made one `scan_*` call per page (`tags_of_page`, for the row's `tag_ids`) and one per instance (`pages_of_instance`), so a 139-row answer built **153 scans for 139 rows** (1 + 13 + 139) while the `page_tag` table held one edge in total. Each call opens a fresh snapshot and range iterator (`fjall_backend::scan_range` → `db.snapshot()`), and a call's cost is dominated by that setup rather than by what it matches — on a healthy fresh store a bounded range is 1.7 µs against a 0.9 µs point get, but the same call against the live archive measured 2–6 ms in the states sampled here, i.e. three orders of magnitude off the engine's own baseline (`okm-core/examples/scan_cost.rs` records the matrix). `url_hidden` was also re-reading the three config layers once per row — a real defect, now cached (a stat per layer, not a parse), though it was not the whole number.

Measurement caveat, stated because it was violated once in this ADR's own history: these wall-clock numbers move with machine load and build profile. The `9.4 s`/`936 ms` figures below came from a copy of the store measured in a **debug** build while a benchmark ran on the same machine; they are not the release cost.

The design this replaced was the opposite. `docs/WS-SYNC.md` (Python era) broadcast the write itself — `['tag_add', 2, 3]` — and each panel replayed it by id; only the initial load was full. The Rust rewrite kept the socket and replaced the command with a counter, so "incremental" became "re-fetch everything". Nothing decided that: the frame channel became the only intake (`daemon.rs:527` matches `Binary` and `Close`; text frames fall through), and the epoch number was what was left of the old idea.

The tick this ADR fixes is worth stating plainly: the write path was never the cost (loopback POST, ~0.2 ms connect). The push was.

## Decision

**One command table, and a push that carries the change.**

1. `/verb` + JSON args through `Controller::handle` stays the only command surface. The CLI, the panel and the extension all call it. The transport is not part of this decision: it was HTTP when this was written and is the socket now (`ADR-console-ws-rpc.md`), with the same handler and the same payloads.
2. Every store write records the page and tag ids it touched (`MudraStore::take_touched`). After each write burst the daemon shapes those rows — the same shapes `/ctx_pages` and `/forest` serve — and broadcasts **one frame**: `{"epoch":E, "pages":[…], "gone":[…], "roots":[…]}`.
3. The panel applies by id: replace a row, insert one, remove one, or replace a whole root subtree by root id. It pulls `/forest` + `/ctx_pages` only on start, on reconnect, and when the server says it could not shape the change (`{"resync":true}`, sent when the broadcast lagged).
4. Shape stays on the node. The panel applies rows the daemon computed; it never re-implements a store rule to derive them.
5. A write that changes nothing the panel renders still publishes `{"epoch":E}`; the panel answers that with a `/forest` pull only (the header's `current` context lives there). Pages are never pulled for it.
6. `/ctx_pages` pays its joins **once per call**: one scan for the page rows (grouped by instance), one scan for the tag edges (grouped by page), and the exclusion list resolved once instead of once per row — because the cost is the iterator, not the row. The delta's own shaping uses the same batch tag map.

## Consequences

- One click settles in one frame: the changed row (~250 B) and nothing else. The 300 ms read leaves the hot path, and the read itself drops from **295 ms to 37 ms** on the live 126-page archive (then 22 ms once the exclusion list stopped being re-parsed per request: 3 scans instead of 153); a write with its delta costs ~20 ms end to end. On a quiet machine the reads themselves are sub-millisecond (`/forest` 0.26 ms, `/tags` 0.27 ms) — the remaining 22 ms of `/ctx_pages` is its own body and the store lock, and is the next thing to instrument, not a scan cost.
- Background writes produce deltas too: a tab opened, a title changed by the 3 s poll, an instance torn down. The panel no longer re-pulls 40 KB because Chromium renamed a document.
- The store's write methods each gain one `touch` line. The failure mode is explicit: a write path that forgets to touch publishes nothing, and the panel stays stale until the next event — which is why a store test asserts that every page/tag write records its id.
- The shape is computed inside the write lock (rows are read while the guard is held), so a burst pays a few hundred microseconds more than the write itself. Still one writer, still no second lock.
- The epoch survives as ordering and resync marker, not as content: a delta carries its epoch so the panel can tell it missed one.
- The push no longer rides `Runtime::notify`. Publishing happens once per write burst, at the site that holds the store guard (the HTTP shell, the watcher loop, the scheduler's retire step, resume, the host's log bump). `notify` stays as the control layer's "this verb wrote" report — the fake asserts it, the real runtime has nothing to do with it.

## Why not

- **Commands over the WS socket** (the Python-era shape). It is possible — the socket accepts text, the handler would dispatch to `Controller::handle` — but it does not remove the need for this ADR: a WS command still has to tell the *other* windows what changed, and the sender's answer is not the shaped rows. It would add a second transport beside HTTP, a request/response correlation table in wasm (the panel consumes `create_tag`'s id), and an error-frame path, for ~0.5 ms of loopback latency. The verb table is already shared — that is what makes HTTP a command surface rather than a browser convenience.
- **Invalidation with ids only** (`{"pages":[3]}`, panel re-pulls that row). Saves bytes, adds a round trip and a second shaping path (a "rows for these ids" verb), and the row it saves is ~250 B.
- **Fix `/ctx_pages` only** (300 ms → 37 ms) and keep the full re-pull. The click would be fast, but every write would still ship 40 KB and rebuild every row — and the 40 KB grows with the archive, which is the defect, not its magnitude.
- **A diff publisher** (shape all rows on a timer, send what changed). It is O(archive) per write and needs a second copy of the rows; the store already knows what it wrote, and asking it is free.
- **Panel-side replay of the command** (what `WS-SYNC.md` specified). It duplicates store semantics in wasm: every verb would need a local implementation that must stay true to the store's rules (tag filtering on replace, idempotent create, the delete invariant). The server computing the rows costs the same as computing them for a read, and it cannot drift.

## Not now

- Tag deletion deltas: there is no delete verb for tags, so `roots` is replace-or-add only.
- A WS command transport (see Why not).
- Multi-writer: the store stays single-writer behind one mutex.