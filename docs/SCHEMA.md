# mudrad storage schema (okm on fjall) — R1 acceptance spec

> 中文版：[SCHEMA.zh-CN.md](SCHEMA.zh-CN.md)

Rust rewrite of mudrad replaces the sqlite file with a single fjall store
accessed through okm typed derives (`#[derive(DocumentEncode)]` +
`Collection`). This document is the layout contract for PLAN §11 / R1;
code review against it is the acceptance gate.

Design premises (locked in `ADR-rust-fullstack.md`, not reopened here):

- Static typed derives only — no `okm-dynamic` (mudrad is a Rust process;
  dynamic is for aura host languages).
- One engine (`fjall`), one store handle.
- Schema change = delete the store and rebuild (prototype policy).
- Key discipline: fixed-width binary segments, no separators.
- Every key starts with the table's two-byte ns header, and the high bit of
  its first byte is the **generation** — the parity of the table's declared
  layout version (okm ADR-0075 §2). mudra declares no version, so it rides
  okm's default (`1`) and the header reads `[0x80, ns]`. A version bump moves
  every key of a table and is a store rebuild, not an in-place edit; the
  hex-lock tests pin both the version and the header bytes so a bump cannot
  land by accident.

## Collections

Namespaces are assigned in declaration order.

### Tag (ns 1)

- key: `id: u32` BE (auto-increment via the `tag_id` counter below).
- payload: `parent_id: i32` (`-1` = root sentinel), `name`, `alias`,
  flags `isolated` / `required` / `hidden` / `deleted`, `rank`, `note`.
- access methods:
  - `by_parent { fields(parent_id) }` — tree drilling main query.
  - `by_name` func index on `name` — bare-name addressing (the `/tags`
    and `/tag` API semantics address nodes by bare name, not path).
- No covering (`includes`) anywhere in R1: at prototype scale (hundreds
  of tags, thousands of pages) fetch-back after a prefix-converged scan
  is the cheap operation; a covering value with variable-length fields
  would buy a hand-decoded byte segment for nothing.

### Page (ns 2)

- key: `id: u64` BE (auto-increment via the `page_id` counter).
- payload: `instance_id`, `target_id` (CDP string id), `url`, `title`,
  `position`, `opened_at`, `closed_at`, `deleted_at` (soft delete: only
  closed pages may be deleted), `parent_id` (opener page, CDP openerId).
- access methods:
  - `by_instance { fields(instance_id) }` — list all pages of a context.
  - `by_parent { fields(parent_id) }` — subtree sorting query.
  - `by_target` func index on `target_id` — reverse lookup for
    `/open {tabId}` and `focus_page`; the URL fallback stays a fallback.
  - addressing-text lookup (`pages_by_fragment`): the ranked law the caller
    used to own, one home now. The addressing text is the scheme-stripped
    lowercased address plus the lowercase title; recall is substring
    CONTAINMENT of the query's tokens with no length floor (a two-letter
    fragment is a token like any other), and the score is BM25 over the
    corpus's own statistics — exact, because the scan that does the recall
    is also the census. Consumer: `/focus {query}`, which ranks this
    context's open live pages instead of taking whichever live target
    happened to come first. No index is declared for this text (the
    `by_text` gram index is gone): recall is containment, so posting lists
    had nothing left to prune, and a gram window has a floor a fragment can
    be shorter than. Layout note: the dropped index's entries stay in their
    slot as dead bytes that nothing reads — an existing store keeps working
    with no rebuild. Slots ARE declaration order (okm ADR-0005), so nothing
    may be declared in this position again without keeping the old index as
    `#[ok_index(…, deprecated)]` (slot reserved, writes stopped,
    `prune_deprecated_slots()` reclaims it); dropping and re-seeding the
    store (the prototype policy) reclaims the space too, and can wait.
- (instance, target) uniqueness: the sqlite tree guarded it with a
  UNIQUE index against multi-daemon races. Rust mudrad needs no DB-layer
  constraint — fjall's file lock makes a second writer impossible to
  open the store at all, and `upsert_target`'s identity order never
  inserts a row for a target that already has one.

### page_tag (ns 3)

A relation table, not a junction (okm ADR-0051). The pair IS the key —
`{ page: u64, tag: u32 }`, 12 B, `page` first — and the row carries no
payload: a link exists, or it does not. Cross-tree multi-select = multiple
rows; within-tree single-select is an app-layer constraint (same semantics
as the sqlite version).

Two reads, one stored fact:

- **page → tags**: prefix read on the key (`page` leads it), `[ns 3][slot 0]
  [page][tag…]` — the tag ids come out of the key tail, nothing is fetched;
- **tag → pages**: the declared lead face `by_tag` (okm ADR-0054), whose
  segment is the key's own `tag` bytes — so `tag` is never copied into a
  payload column and cannot disagree with the key.

`put` is idempotent (the pair is the key) and `purge` removes exactly that
one row; there is no second entry per link and no direction to keep in step.
ns 3 is the link table's ns — it is no longer a retired hole.

**The carrier's structural flaw.** A junction took its slot from
`0x3000 | (id << 1 | dir)` — `#[ok_junction(1)]` is 0x3002 / 0x3003 — while
`#[ok_index]` counts up in the same 0x3 family from 0x3001. Page declares
three indexes, so its second face carries exactly the number of the junction's
page-side entry: an index scan over that face walks the junction's entries too,
and their bodies (12 B of `[page][tag]`) decode as if they were the indexed
fields. This store still holds that shape — `ns 2 slot 0x3002` is six 16-byte
index bodies and no 12-byte ones. The reverse read above is a lead face
(0x5nnn), a family of its own: the collision cannot recur.

### Instance (ns 4)

- key: `id: u32` (auto-increment via the `instance_id` counter).
- payload: `profile` (situation leaf name), `port`, `pid`, `running`,
  `proxy`, `extensions`. `proxy` is a record of the launch, not a setting:
  nothing reads it back. The window's proxy is `browser { proxy … }` in
  config.kdl — one value for every context (which backend a request takes is
  sing-box's job; a second rule system here could not be constrained from
  outside), and a store rebuild must never be able to erase it.
- access method: `by_profile` func index on `profile`.

### SiteWidth (ns 5)

- key: `id: u32` (auto-increment via the `site_width_id` counter).
- payload: `site`, `proportion`.
- access method: `by_site` func index on `site`. The variable-length
  `site` string is deliberately not a key segment (fixed-width
  discipline; hashing it into the key would make the key a query
  dimension instead of an identity — index is the correct landing).

### State (ns 6)

- key: fixed `u8` slot from a closed enum; value: raw payload for the slot.
  No indexes — a fixed small set.
- slots:
  - `current_context` / `walker_mode` / `op_mod` / `sort` / `dev_mode` —
    same keys as the sqlite `state` table.
  - `epoch: u64` — invalidation counter (see below). Not part of any
    page/tag payload; it is transport-layer state.
  - `page_id` / `tag_id` / `instance_id` / `site_width_id` / `history_id` /
    `event_id` / `hook_id` — per-table auto-increment counters (u64). okm
    ships no built-in sequence; under the single-writer model a State counter
    row has no contention, so counters win over a `HighWater` reduce.

### History (ns 7)

- key: `id: u64` (auto-increment via the `history_id` counter).
- payload: `url`, `title`, `visits` (u64), `last_at`.
- access method: `by_url` func index over the full url (variable length,
  never key materialized — the fixed-width discipline): the WRITE path
  finds the row to bump by exact url without a full scan. The ranked read
  declares no index and cannot have one — see below.
- **the index is a prefix scan, so the write path must compare url text**:
  a lookup for `https://x/` also returns every longer url that starts with
  it, in key order — taking the first hit folds unrelated addresses into one
  row (`/` swallowed `/a`, `/a` swallowed `/a/b`). Both writers
  (`history_bump`, `history_absorb`) filter on `row.url == url`. At import
  scale the unfiltered version merged 6,314 of 60,122 rows into their
  prefixes; `tests/history_test.rs` is the regression gate.
- bulk write: `history_absorb` folds an interchange record (see
  `docs/HISTORY-INTERCHANGE.md`) taking `max()` of counter and timestamp, so
  re-importing a file is idempotent and a stale file cannot walk a live row
  backwards. The live open verb still uses `history_bump` (increment).
- semantics: one row per opened address. `/open` and `/add` bump visits +
  last_at; the title label is refreshed at open time from the watcher-
  synced page rows. Nothing outside the open verbs ever writes History —
  visits are theirs alone. Writing history does NOT bump the epoch:
  History is panel-invisible; the open verb's own notification already
  rides along.
- consumption: `POST /history {query, limit}` → `MudraStore::history_search`,
  the address bar's layered ranking (2026-12-02; it was four legs fused with
  RRF before, which compared leg *positions* and threw the relevance score
  away — a typed site name lost to a page that repeated the token in its
  path). A layer is a claim about what was typed, strongest first:
  0. a host label IS the query — the most literal claim: `sap` →
     `sap.xinminghui.com`, `news` → `news.ycombinator.com`, `xinminghui` →
     `xinminghui.com`;
  1. the SITE's name starts like the query — a prefix of the registrable host
     label, or (for a two/three-letter query only) its letters in order:
     `xinminghui` → `xinminghui.com`, `gh` → `github`;
  2. a SUBDOMAIN's name starts like it (`news.ycombinator.com`,
     `rustpython.github.io`) — weaker, which is what keeps a github-hosted
     page below `rust-lang.org`;
  3. the addressing text's BM25 — the query's tokens contained in the
     scheme-stripped address or the title. Here BM25 decides *membership*,
     not order. The URL's noise is controlled in the score, not by holding
     the URL out of recall: idf gives what every address shares almost no
     weight, and the scheme is not part of the addressing text at all;
  4. subsequence similarity (`sim_score`) over the same two halves — the
     query whose letters are in an address but not contiguous ("ghb" →
     github).
  The name is found by splitting the host on dots, not by consulting a list of
  endings: the suffix's last label can be anything (`.com`, `.top`, or the one
  letter of a house LAN like `gitea.s`), so the name is the label left of it —
  `gitea.s` → gitea, `sap.xinminghui.com` → xinminghui. The one structure kept
  is the compound suffix (`.com.cn`, `.co.uk`), where the last two labels are one
  suffix; its middle label is a closed vocabulary, not an ending. A port is not
  part of the name (`localhost:9001` is the host `localhost`), and a path is
  compared by segment count, so a host's `/` sorts before its `/ai`.
  Inside 0-2: the unit you open most first (its busiest page) — the HOST when
  the query named a subdomain, or the site's other traffic would answer for
  `sap`; the SITE when it named the site — then that unit's root (fewest host
  labels, fewest path segments), then that row's opens. Inside 3/4: visits,
  then recency, then the shorter address. Visits and recency never put a row
  into the list; they order it. A trailing dot is where the name ends, not
  part of it: `sap.` and `sap` are one query.
  Recall is a pass over every row, and that pass is also the census: N, df and
  avgdl are the corpus's own numbers, not a counter stand-in or an average
  over the recalled set. Leg 2 is what forces it — a subsequence is not a
  substring of anything, so no index can answer "ghb", and the one index that
  could (a character set) answers by recalling most of the log, which is the
  same pass with worse locality. The two read indexes this replaced are gone
  for that reason: `by_addr` (the head-anchored prefix
  leg — the least useful half of "the URL as text" once the whole address
  is text again) and `by_title` (the title-only lexical leg) had nothing
  left to prune once the pass became the recall. Layout note: the retired
  slots keep their entries as dead bytes that nothing reads, so an existing
  store keeps working with no rebuild; since slots are declaration order
  (okm ADR-0005), nothing may be declared in those positions again without
  keeping the retired indexes as `deprecated` placeholders (slot reserved,
  writes stopped, `prune_deprecated_slots()` reclaims the entries).
  WHERE that pass runs is the read's entire cost story: it runs over a
  resident corpus (`HistoryIndex`), not over the table — every row with its
  addressing text folded once, kept in step by the two write paths, built on
  the first read. Paying it with a table read meant one point read, one
  payload decode and two folded strings per row per query: 490 ms on the
  60k-row store, issued once per keystroke. Over the corpus the same law
  answers in 40-80 ms (the empty query in ~2 ms), and three prunes carry that
  without changing a score: a row's 128-bit char mask rejects it before
  either half is read (a row missing one query character can hold neither the
  token nor the subsequence), an ASCII query over an ASCII row runs on bytes
  and stops once every query character is placed, and the token half hands
  back at most `LEG_DEPTH` (1024) rows — it is only a membership set now,
  selected rather than sorted, and the site layer needs no recall at all.
  If the log ever grows enough to hurt, an index comes back in front of the
  pass as a pruner — never as the definition of recall.
  A row no layer claims never appears for a non-empty query however often it
  was opened. The empty query is not a search at all: it answers the most
  recently opened rows, newest first, from a bounded heap over the corpus —
  the bar's first state asks "where was I", not "what matches". No
  `by_last_at` index exists: nothing else would read one, and the corpus
  already answers that question in memory.

### Event (ns 8)

- key: `id: u64` (auto-increment via the `event_id` counter).
- payload: `kind` (free literal string, `mudra:` prefix), `args` (the
  self-describing JSON snapshot), `at` (u64 wall-clock millis, caller-
  supplied like every lifecycle timestamp).
- access method: none — the replay path (`events_since`) is a primary-
  order cursor scan; nothing else reads this collection (SCHEMA's
  no-cover-index rule extended: no secondary access need at all yet).
- semantics: the append-only half of the extension-protocol observe
  plane (ADR-extension-protocol §4). Emission is orchestrated in the
  lifecycle transitions (single source of truth — watcher and verb paths
  both flow through it): `mudra:page_open` on Insert/Revive/URL-changed
  Refresh (the baseline replay on watcher reconnect is NOT an event —
  consumers catch up via /ctx_pages snapshots), `mudra:page_close` on
  the watcher's destroyed path, the `/close` verb, and the `mark_down`
  sweep (corpses never deliver destroyed events). `mudra:tag_set`
  carries the FULL post-change id set — reconstruction from one row,
  never a delta to sequence. Writing does NOT bump the epoch
  (panel-invisible, same discipline as History). Retention/compaction
  deferred until a measured need; ids never reused, monotone by
  construction.
- consumption: `POST /events {cursor, limit}` — the read-only replay
  window; the consumer owns its checkpoint, the daemon never advances
  it. `{tail: N}` anchors the SAME read at the end (the newest N rows,
  id ascending — `head - N` is the cursor, exact because ids are a
  dense counter), and every response carries `head`, the counter. The
  live stdio fan-out reads by cursor, the console's log view by tail.
  Pull is complete on its own: at-least-once, a consumer that dies
  simply does not advance and re-reads.

### Hook (ns 9) — registered at implementation start, per the schema-finalization rule

- key: `id: u64` (auto-increment via the `hook_id` counter).
- payload: `name` (free literal string — the human handle AND the upsert
  identity), `matches` (comma-separated URL substrings; empty = every page;
  a `@match`/`@include` block inside `code` overrides it), `code` (the JS
  source, injected verbatim), `enabled` (u8 0/1 — okm's derive has no bool),
  `updated_at` (u64 wall-clock millis, caller-supplied).
- access method: `by_name` func index on `name` — `hook_set` is an upsert
  keyed on it (the `create_tag` (parent,name) idempotency rule); reads are
  full scans (hooks are a handful, no other secondary need). ABSENT fields
  in `hook_set` keep their stored values (a code-only edit must not reset
  the scope — the `instance_set_config` rule); `code` is required on
  create and cannot be blanked (delete the hook instead).
- semantics: the **light-weight rule path** of ADR-extension-protocol §5 —
  page-side JS as *data*: no process, no pipe. Governance is the 8899 verb
  surface (`/hook_set`, `/hook_list`, `/hook_delete`); execution is the
  existing CDP injection bridge (the `INJECT_JS` pipe): the daemon injects one
  `Page.addScriptToEvaluateOnNewDocument` source per enabled hook, guarded by
  the compiled `@match`/`@include`/`@exclude` patterns (a bare string is still
  a URL-substring test), and runs that same source once in already-loaded
  pages (`Runtime.evaluate`). A hook body is a Greasemonkey-style user script:
  `@run-at` is honoured, `@require` is resolved by the CLI at store time, and
  `GM_setValue`/`GM_getValue`/`GM_addStyle`/`GM_log` exist in the script's own
  scope — see `EXTENSIONS.md` Appendix A. One source per hook on purpose: a syntax error
  kills that hook alone instead of the page's whole injection. The code is
  embedded literally — no `eval` / `new Function`, which strict-site CSP
  forbids (the injected source itself is not subject to it). Writing a hook
  does NOT bump the epoch (panel-invisible, same discipline as History and
  Event); the effect path is a best-effort re-inject into the live pages of
  running instances, so a hook takes effect without a reload.
- boundary: hooks are the "no process" half. Logic that needs state, compute
  or network belongs in an extension (a hosted subprocess), which reaches the
  same injection point through `host:invoke` — the Hook collection is not an
  extension-storage substitute.

### ExtractRule (ns 15) — registered 2026-12-11

The table a page's extraction rule comes from: one collection, two kinds of row.
`tpl:<name>` is an extraction rule (`content`, `drop`, `images`, `links`, `meta`,
`h1`, `filename`); `site:<host>` binds a host to a template and may override any of
those fields in place. Empty text and zero numbers mean "not set here", so a site
row changes one thing without repeating the rest. Upsert identity is `key`
(`by_key`), the surrogate id is a state slot (`EXTRACT_RULE_ID = 16`).

It is in the store rather than `config.kdl` for the reason AdRule is: a table a
person edits belongs where the console can edit it, and the config file is for what
NixOS has to own. The merge order is therefore file first, store second.

It was briefly `ExportRule` at ns 13 earlier the same day, under a name that said
"export" about a table whose job is extraction. Renaming it is not a textual edit:
the store's declaration fingerprint covers the face name, the function name and the
field names, so a renamed table is a different declaration and would refuse to open
the old namespace. The table moved to a namespace no build had stamped, and ns 13
never held a row — which is the only reason this was cheap. A table with data would
have needed a copy step, not a rename.

### Setting (ns 14) — registered 2026-12-11

One row per overridden config key: `key` (the flat name the extension reads —
`hintOpacity`, `seqTimeout`, `statusBg`), `value` (text; the KEY carries the type
via `config::kind_of`, so no second column can disagree with it), `updated_at`.
Upsert identity is `key` (`by_key`), surrogate id is `SETTING_ID = 17`.

This is the dynamic half of `config.kdl`. A key that decides a launch (proxy,
search URL, guests, port) stays in the file, because no message to a running
browser can change it; a key that decides how the bar, hints, command panel, scroll
and progress line look is read on every `/config` sync, so the store holds the
override and `config_response` folds it over the file layers.

A table rather than one JSON blob in a State slot: the console saves one key at a
time, and a blob would make each save a read-modify-write of the whole set (two
windows, two keys, one lost) with nothing in the store that names what is
overridden.

**A new table needs a namespace this store has never stamped.** ns 11 looks free in
this document and is not: an earlier build used it for a table whose key field was
named `page`, and okm refuses to open a stamped namespace under a different
declaration (`key_fields[0].name: stored "page", build "id"`). The first version of
verify by starting the daemon, because the error names the mismatch and costs a
restart, not a store.

### AdRule (ns 10) — registered 2026-12-04, per the same rule

- key: `id: u64` (auto-increment via the `ad_rule` counter).
- payload: `filter` (a `declarativeNetRequest` `urlFilter` string —
  `||host^`, `/regex/`, or a `*$type` option tail), `note` (free text, for the
  person reading the list), `enabled` (u8 0/1), `updated_at` (u64 millis).
- access method: `by_ad_filter` func index on `filter` — the upsert identity, so
  adding the same filter twice updates the note instead of stacking a second rule
  that could disagree. Reads are full scans (a handful of rules).
- semantics: the **managed half** of the adblock extension's rules. The extension
  keeps its curated static ruleset inside the package (that is what works while
  the daemon is down); this collection is the part a person edits, and `GET
  /adblock` serves the enabled filters, managed first and then the hand-written
  `<config>/adblock.txt`, deduplicated. Writing does NOT bump the epoch: the
  extension polls, so there is no panel to wake. Verbs: `/adblock_set`
  (a bare host is refused with the `||host^` spelling rather than stored as a rule
  that matches nothing), `/adblock_list`, `/adblock_delete`.
- boundary: the filter text is the contract with the browser's rule engine, not
  with mudra — validation stays minimal on purpose (form, not semantics), and an
  over-broad filter is the author's problem, exactly as it is in uBlock.

## Epoch invalidation signal

mudrad bumps the `epoch` row after every CDP-driven write (page open /
destroy / title update, tag mutation). The panel's data plane is pure
VirtualStorage frame request/response, so push exists only as a hint:

- mudrad sends one frame on the already-open panel WS carrying nothing
  but the new epoch number; the panel responds by re-scanning pages.
- Correctness never depends on the frame: a lost frame only delays the
  panel's next self-initiated scan. The signal is a latency optimization,
  not a reliability mechanism.
- The epoch lives in State (not process memory) so it never rewinds
  across mudrad restarts; the panel compares against the last epoch it
  saw to decide whether to re-scan.
- The epoch is never embedded in page/tag payloads — data model stays
  free of push mechanics.

## Wire protocol note

The panel speaks raw VirtualStorage frames over the same WebSocket
(`VirtualStorageAsync` → `NestStorage::apply(bytes)`); okm type-layer
objects (`Collection`) stay sync and live only inside mudrad. The panel
encodes/decodes with pure-byte codecs and treats mudrad's namespace ids
and key layouts as this document defines them.
