# mudra — a keyboard browser mode for information-flow refining

> **Languages**: English (primary) · [中文](README.zh-CN.md)
>
> For most people the browser is the *primary inflow of information*. `mudra` is not
> just a way to drive the browser from the keyboard — it turns the browser entry point
> into an **information-flow pipeline**: **capture → attribute → refine → consume**.
>
> **The premise**: a browser assumes a person holds single-digit pages and reads them
> slowly; in the AI era pages arrive orders of magnitude faster than they are read, so the
> bottleneck moved from reading to keeping. mudra is *ingestion first* — opening a page is a
> store write first and a window second. `docs/ADR-ingestion-first.md`.
>
> **Design rationale lives elsewhere**: `https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode.md`
> (Chinese) carries the *why* — positioning, hard constraints, selection, layer
> boundaries, rejected paths. This README is the implementation surface: commands, storage
> layout, CDP mapping, protocol shapes, status ledger. Generic tag-forest model:
> `https://github.com/orbsh/wiki/blob/main/tag-forest.md`.

Drives **`chromium --app`** windows externally over **CDP**, backed by an embedded
**okm/fjall KV store**, under a tiling WM (`niri`), fully keyboard-driven. Pages are
organized by a **tag forest** (multi-axis, replaces session) and scored by
importance / urgency, so the browser pre-sorts the inflow instead of just showing pages.

**Status**: Rust end to end — `mudra` (CLI) / `mudrad` (daemon) + okm/fjall store +
leptos wasm console; the Python tree is gone (2026-09-29). Core (spawn / realtime CDP
sync / navigation / niri window mapping+move / proxy+extensions / column-width memory)
works. The **tag forest** and the **wasm console** (`mudra ui`) are the management
surface; every lifecycle op goes through the `mudrad` control API. The **extension
plane** is live: lifecycle lands in an append-only event log, subprocess
extensions are hosted over stdio on the Induction contract — started on demand and
reaped after an idle window, not parked at boot — a guest declaring
`mudra:before_navigate` gets a pre-navigation verdict (allow / deny / redirect) under a
fail-open budget, and an event can carry an answer back to its trigger
(`mudra:fill_password`: the address bar's `b` asks a guest for a Bitwarden password
through `rbw`). Page-side **hooks** (ns 9) carry JS-as-data. Verified/pending
ledger: *Status & known issues* below.

**Requires** a WM with fine-grained IPC *and* unbounded workspaces — niri is the only
one that satisfies both; the argument why is in the wiki document, not here.

---

## Quick start

```bash
mudrad run                        # daemon: control API + WS push + Target→store sync
mudra open https://example.com    # open a page in the current context (spawns its instance)
mudra add https://example.com     # another page in the same instance
mudra ctx work                    # switch context (situation leaf)
mudra ls                          # per-context page counts
mudra ui                          # the web console
```

Every verb is one request on the daemon's WebSocket (`ws://127.0.0.1:9300`) — the same
socket the console keeps open; the daemon is the only process that spawns/kills windows
and writes the store. `http://127.0.0.1:8899` stays for the extension's service worker
and for `curl`.

## Commands

| command | what it does |
|---|---|
| `mudra open <url> [--ctx LEAF]` | open a page in a context (spawns its instance if not running) |
| `mudra collect <url> [--ctx LEAF]` | add a page to the list and open no window: the row appears at once, the title and the picture are taken in the background (a tab of the context's running browser, closed again, or a headless browser when nothing holds that profile). `/brief {title, markdown, path?}` is the door an agent's **digest** comes in through: the document is written under the data directory (`<data>/md/…`, or `path`), becomes a row of its own with no picture, and every http(s) link it mentions becomes a child row through `parent_id` — the links stop being dead text, a page the store already held is reused rather than copied, and `/brief_done {page_id}` finishes the digest and its links in one act (`docs/ideas/md-brief.md`). (a brief has a title before it has a picture, and nothing to look at). A lone `mudra <url>` — the shape `xdg-open` calls through `$BROWSER` — is this verb |
| `mudra brief <file> [--title T] [--ctx LEAF] [--path P]` | file a markdown digest from the shell: the same `/brief` an agent calls — the document becomes a row, its links become child rows. Omit the file to read stdin; the title falls back to the document's first `# ` heading, then the file's name |
| `mudra add <url> [--ctx LEAF]` | add a page to the context's running instance |
| `mudra close [query] [--ctx LEAF]` | close the whole context instance, or one open page (url filter) |
| `mudra ctx [LEAF]` | show / switch the current context (situation leaf) |
| `mudra ls [LEAF] [-f FILTER]` | per-context counts / pages of one ctx (url·title filter) |
| `mudra targets <ctx>` | list live page targets (CDP) |
| `mudra focus <query> [--ctx LEAF]` | ranked recall over the addressing text, first live hit in that ctx |
| `mudra goto <url>` / `back` / `forward` / `reload` `[--ctx LEAF]` | navigation |
| `mudra page move-here\|swap\|close <url> [--ctx]` | page-mode actions on the selected page |
| `mudra move <ctx> <workspace>` | move that context's windows to a workspace (niri) |
| `mudra vault` / `bw` `[--ctx LEAF]` | the vault extension's action popup as a window — an `--app` window has no toolbar, so this is the only way to reach it (`<data>/extensions/<name>`, id read from the profile) |
| `mudra conf <ctx> [--ext <csv>]` | per-context extension list (applied on next open/add); the proxy is not per-context — it is `browser { proxy … }` in config.kdl |
| `mudra col [remember\|show] [site]` | column-width memory (niri) |
| `mudra tag init\|add\|remove [tag_id] [page_id]` | tag-forest seed / page assignment (`page_id` omitted = focused page) |
| `mudra hook set\|ls\|rm <name> [--code\|--file] [--matches] [--enable\|--disable]` | page-side hooks (ns 9) |
| `mudra sort mru\|mtime\|rating` | panel sort preference (state slot) |
| `mudra dev [on\|off]` | extension dev mode (clears chromium extension caches on spawn) |
| `mudra ui` | open the web console (focus an existing window or spawn) |

`mudrad` is not a subcommand: `mudrad run` runs as a systemd user service.

## Data model — okm collections on fjall

One store at `~/.local/share/mudra/store` (in developMode `~/.local/share/mudra` is a
repo symlink; the wrapper resolves `target/{release,debug}`). Full layout contract and
acceptance criteria: **`docs/SCHEMA.md`** (Chinese twin: `docs/SCHEMA.zh-CN.md`).

The data directory is mudra's own, and everything it records lives there: `store/` (the
fjall store), `profiles/<ctx>` (one chromium profile per context), `thumbs/<page id>.webp`
(a picture per kept page), `md/` (markdown exports and briefs — the default `export.dir`),
`panel-dist/` (the panel build the static server serves) and `extensions/<name>`.

| ns | collection | key → payload |
|---|---|---|
| 1 | Tag | `id: u32` → `parent_id` (i32, `-1` = root sentinel), `name`, `alias`, flags `isolated`/`required`/`hidden`/`deleted`, `rank`, `note`; access `by_parent`, `by_name` func index |
| 2 | Page | `id: u64` → `instance_id`, `target_id` (CDP string), `url`, `title`, `position`, `opened_at`, `closed_at`, `deleted_at`, `parent_id` (opener page); access `by_instance`, `by_parent`, `by_target`; the addressing text is *not* indexed |
| — | page_tag | junction, no ns of its own: one edge entry lives in Page ns 2, the other in Tag ns 1 |
| 3 | *retired* | permanent hole — no slot reuse |
| 4 | Instance | `id: u32` → `profile` (situation leaf), `port`, `pid`, `running`, `extensions`; access `by_profile`. The `proxy` column is a record of what the window was launched with — it is never read back (see config.kdl `browser { proxy … }`) |
| 5 | SiteWidth | site → column-width proportion (0–1) |
| 6 | State | fixed slots: `current_context`, `sort`, `dev_mode`, and the `tag_id` / `page_id` / `instance_id` counters |
| 7 | History | address visits, `by_url` func index; written by `/open` and `/add` via `history_bump`; **no epoch bump** |
| 8 | Event | append-only log (`page_open` / `page_close` / `tag_set`); `POST /events {cursor,limit}` or `{tail:N}`; every response carries `head`; checkpoints owned by the consumer; no epoch bump |
| 9 | Hook | `name`, `matches` (comma-separated URL substrings, empty = every page), `code`, `enabled`, `updated_at`; idempotent upsert by name (omitted fields keep their value); no epoch bump |
| 10 | AdRule | `filter` (`declarativeNetRequest` `urlFilter`, the upsert identity), `note`, `enabled`, `updated_at`; no epoch bump (the extension polls) |
| 12 | PageState | page id → one `blob` field: `{ver u8 = 2}{flags u8 = importance<<4 \| urgency}{pinned u64}{done u64}{Times<Millis>}`. `done` is written only by a deliberate act (`z`/`:q`, the console's ⨯), never by the watcher seeing a window go; `pinned` is the reader keeping the page, and it freezes `Times` — a pinned page takes no new open instant and a close no longer re-marks it. `Times` is every open instant (eight bytes each), so opens and the last open are the array's length and tail. One column, because okm compares field counts at open — a second column would make every existing store refuse to open. `ver 1` rows decode without a pin. `/set_rank {page_id, axis, value}`, `/set_state {page_id, state: unread\|read\|pinned}`, `/mark_done {page_id\|url}` |

- **Migration policy (prototype)**: schema change = delete the store and rebuild — stop
  the daemon, `rm -rf ~/.local/share/mudra/store`, start, `POST /tag_seed`. No migration code.
- **Slot discipline**: slots are declaration order (okm ADR-0005). Dropping an index
  leaves dead bytes nothing reads — an existing store keeps working with no rebuild — and
  that position may not be re-declared without keeping the old index as `deprecated`.
- **Single writer**: fjall's file lock prevents a second writer from opening the store, so
  no DB-layer uniqueness constraint is needed for races.
- **Tag seed** (`POST /tag_seed`, idempotent): `situation` (inbox/work/personal/privacy —
  four isolated leaves, inbox required), `state` (to-read/reading/distilled/archived),
  `topic`. The ☆ ladders that used to carry importance/urgency/quality are gone: those are
  the page's own 1–5 numbers and its read/open log in ns 12, not tags. (ns 11 held
  the three numbers with a reader rating; withdrawn — attention is measured now.)

## Control API & daemon

- `mudrad` holds one CDP WebSocket per running instance, subscribes to Target events,
  writes the store, forwards control commands, spawns and stops instances. Singleton (flock).
- systemd user service on `graphical-session.target`; the start script gates on the
  Wayland env.
- Spawned instances carry `PDEATHSIG`: a dead daemon does not leave orphan browsers.
- Panel data comes from shaped reads on the same API (`/forest`, `/ctx_pages`, `/events`,
  `/hook_list`); the WebSocket carries a **delta** per write burst — the rows that moved —
  and the panel patches them in by id (`docs/WS-SYNC.md`, `docs/ADR-console-delta-push.md`).
  A full pull happens on start, on reconnect, and when the broadcast lagged.
- **Epoch discipline**: a write reports whether anything actually changed, and only then
  does the epoch bump. The epoch orders the frames; it no longer says "go re-read".
- Spawn flags: `chromium --app=<url> --remote-debugging-port=<dyn>
  --user-data-dir=<profile> --no-first-run`, plus `--proxy-server=<url>` when
  config.kdl declares `browser { proxy … }` (one value for every context —
  routing is sing-box's job, not a second rule system here) and
  `--load-extension=<dir1>,<dir2>` from the instance row. The default extension
  is the in-repo `frontend/`. `--disable-features=Translate,TranslateUI` rides
  along in the same base set: the translate prompt is the browser's own opinion
  about the page's language, it lands on top of the text at the moment the
  reader has decided to read, and a page cannot dismiss it.

## Pages, windows & CDP

- **Targets**: `Target.createTarget` opens, `Page.close` closes, `Target.activateTarget`
  focuses; `Target.getTargets` lists every target (url/title/type), so exact-page control
  works on error pages too.
- **Navigation**: `Page.navigate`, `Page.reload`, `Page.getNavigationHistory`,
  `Page.navigateToHistoryEntry` — all behind the single `/nav` verb.
- **Realtime sync**: `targetCreated` / `targetInfoChanged` → upsert page (a new target,
  a navigation); `targetDestroyed` → set `closed_at`.
- **Titles are polled, not pushed**: chromium emits no `targetInfoChanged` for a
  `document.title` change (measured 2026-12-04 — writing the title through
  `Runtime.evaluate` produced no event at all), so every watcher re-reads the debug
  port's `/json` every 3 s and folds url/title differences into the rows without
  emitting page events (`refresh_targets`, epoch bumped only when something moved). A
  title set on a live page lands in the store within one tick. Without the poll the row
  keeps the title its target had at creation — for a page still loading, Chromium's
  default, which is the URL minus its scheme, so the console showed a link where the
  title belonged until some other event rewrote the row.
- **New-window interception (cascade)**: in `--app`, `_blank` / `window.open` still open a
  chrome-default window, so `mudrad` injects a script (override `window.open`, capture
  `a[target=_blank]` → Image beacon → local `/open` → a new `--app`). It must be injected
  into **every** new page target (`Target.targetCreated` →
  `Page.addScriptToEvaluateOnNewDocument`); otherwise a window mudrad itself spawned
  carries no script and its own `_blank` clicks fall back to chrome default.
- **Window ↔ instance mapping**: recorded at spawn (address, pid, window id) — CDP target
  ownership aligned to niri window ids, never to window titles.
- **Close semantics**: mudra-initiated close deletes the page (no trace); a WM close or a
  crash keeps the row and only marks `closed_at`. All three close paths (`close_target` /
  `close_page` / `mark_down`) emit `page_close` — a dead instance produces no
  `targetDestroyed`, so teardown must emit it. An instance that stops also has its open
  pages closed (`close_pages_of_instance`, from teardown and from the scheduler's 2 s
  scan), because "running" is what the console draws as live: a browser that died while
  the daemon was down would otherwise leave rows claiming to be open forever.
- **Event log rules**: baseline replay at daemon start is not a page event (a restart is
  not a page open); the refresh branch emits `page_open` only when the URL actually
  changed — a title-only change is metadata, not an event.

## The window-manager seam

Window management (raise, move to a workspace, remember a width) goes through
`wm.rs`, in neutral terms: a window is an id + pid + title + workspace + width,
whatever the compositor calls them. **niri is the only backend today**, detected
at startup (`NIRI_SOCKET`, else a scan of `/run/user/*/niri*.sock`); with no
backend detected every window verb answers in words and the rest of the daemon
is unaffected — spawn, CDP, the extension plane and the store never ask the WM
anything, which is why a Hyprland box can browse today minus the window verbs.

A WM that cannot do something says so as a capability, not as an error: with no
columns there is no width to remember, and `/col remember` says that instead of
failing inside a CLI it never had. Hyprland (its scroll mode is what would make
one-window-per-page behave) is deliberately not wired; the seam is what it plugs
into.

## The operating-system seam

The layer below is `os.rs`, same shape: one trait for what actually differs
between OSes — spawn a child that dies with the daemon (`PR_SET_PDEATHSIG`), tell
a zombie from a live pid (Windows has none), read a command line, terminate by
pid, take the singleton lock (`flock` vs `LockFileEx`), resolve the data/config
directories, name the browser, and wait for the shutdown signal (SIGTERM vs
console-close). **Linux is the only implementation**; everywhere else
`Unsupported` answers in words and the daemon still starts.

Nothing above the seam names a syscall: `spawn::pid_alive`, `spawn::cmdline_has`,
`daemon::acquire_lock`, `config::user_config_path` and the rest are thin delegates
now, so a `windows` module changes no call site. It would need: a Job Object with
`KILL_ON_JOB_CLOSE` instead of the death signal, `TerminateProcess`, a
handle-based liveness check, WMI for the command line, `LockFileEx`,
`%LOCALAPPDATA%`/`%APPDATA%`, and `chrome.exe` discovery — plus one browser-side
caveat that is *not* this seam's problem: branded Chrome dropped
`--load-extension`, so the keyboard extension needs Chromium or Edge there.

## Instances, isolation & workspaces

- One instance per isolated tag dimension (own profile / cookie jar / cache / process).
  Nothing runs by default; `mudra open` spawns. Several instances run concurrently.
- Each isolated tag binds a niri workspace (`web:<tag>`). `mudra open` = focus that
  workspace + spawn the instance + rebuild its pages.
- Windows land there by mapping, not by title: `niri msg action focus-workspace <name>` at
  open time plus the recorded window ids.
- Windows of different instances may share one workspace; `mudra move <ctx> <workspace>`
  walks that instance's windows and issues `niri msg action move-window-to-workspace`.
  Moving is the "separate" operation.
- **Resource model**: process-per-page, so N `--app` windows in one instance cost what N
  tabs cost; separate instances cost a browser process + cache each. Instance count =
  isolation dimensions, never page count.

## Column-width memory (Win+R)

- A niri column width *is* an output-width proportion; `preset-column-widths` bands are
  1/3, 1/2, 2/3, 1 (`switch-preset-column-width`, Mod+R).
- Read (verified 2026-08): `niri msg -j windows` has no top-level width; the focused
  window's nested `layout.tile_size[0]` is the column width — divide by
  `focused-output.logical.width`.
- Set (verified): `set-column-width <N%>` takes a percentage (or `-N` pixels); the
  fraction form `1/2` errors. Re-apply by snapping the stored proportion to the nearest
  band and emitting an integer percentage.
- Capture: Win+R reads the focused window's proportion plus the focused page's host, snaps
  to a band, stores it per site; restore happens on open for that host.

## Keyboard: one address line, two open verbs, one close

- **The address bar is the command line** (2026-10-22, three rounds). `o` / `O` merely type
  `open ` / `new ` into the same input line. Once a space appears, candidates switch to
  *live pages (console role only) + open history*; Tab moves the selection across
  candidates, a lone candidate completes into the line. **There is no second-level
  picker** — one Enter either way, and no dead keystroke after `:open ` (an empty line +
  Backspace leaves command mode).
- **What Enter means is Chrome's rule, and it is the first row** (2026-12-02). The bar
  resets the highlight on every keystroke, so `items[0]` is the decision. It is the text
  you typed — `open` if it looks like an address (a scheme, or one token naming a host: a
  dot, `localhost`, an IPv4, an explicit `:port`), `search` otherwise — and a history row
  only sits above it when that row's URL *starts with* those characters. Before this,
  whatever you typed, Enter took the top-ranked history hit; the rule now is
  "the first row is what you typed, unless a row starts with it". The search template is
  `browser { search "…{q}…" }` in config.kdl (default Google), applied with
  `encodeURIComponent`; it is the only knob — the address-or-query test is not
  configurable.
- **Two verbs**: `open` navigates in place (`location.href`; hint `s` and the picker's
  Enter use it), `new` opens another `--app` page window (hint `S`, i.e. mudrad `/open`).
  The console never navigates in place — always `new`.
- **URL normalization still lives in one place** (`spawn::normalize_url`): a missing scheme
  becomes `https://`; a single-label bare word gets `.com` (`bing` → `bing.com`), while
  `localhost`, hosts with a port, userinfo, or a dot are kept as-is. The address line no
  longer needs that guesswork — it resolves the text itself (address or search, above) and
  hands the daemon a URL — but every other caller (CLI, hints) still gets it, so a bare
  word is never a dead `https://bing`.
- **`:q`** (key `z`) closes the page that spoke it: the service
  worker calls `chrome.tabs.remove(sender.tab.id)` directly and does **not** use mudrad's
  `/close_page`, which matches url/title substrings and can pick the wrong page. The
  console can `:q` too — it is just another tab. The daemon needs no cooperation: the
  watcher sees `Target.targetDestroyed` and marks the row `closed_at`.
- **`x` / `c` walk the open pages** (`/hop_page`): the ring is the list `P` shows, in that
  order, wrapping at both ends, and the walk starts from the page that sent the key — mudrad
  matches the sender's own address against the open rows, because the extension's chrome tab
  id is not a CDP target id, and it never consults window focus, which lies right after a
  raise (verified: pressing `c` twice in one page lands on the same neighbour both times, even
  though the second press happens while that neighbour is in front). One page answers "only one open
  page" rather than pretending to move. Close moved from `x` to `z`: walking is the repeated
  action, closing is the irreversible one.
- **A raise follows the whole URL, not the title and not just the domain.** Chromium derives
  a `--app` window's app id from the URL it was launched with, so normalising both sides to
  letters and digits makes the page's URL a substring of its window's app id. Title alone
  fails because every Web app titles its windows after the site; the host alone fails because
  ten articles from one domain share it (measured: hopping among ten `mp.weixin.qq.com`
  windows raised the first one every time). Title is the second step, for pages the reader
  navigated inside a window. The old unconditional "first window of that pid" fallback is
  gone — with several windows it was list order, i.e. a verb could answer `focused: N` and
  bring a different window forward. A miss is now no raise at all, except when the browser
  has exactly one window and it is the page by elimination.
- **The default layout is a left-hand layout** (2026-12-04). Everything you do while
  reading sits under the left hand: moving (`e`/`E` half and whole page up, `d`/`D`
  half and whole page down, `SPC` whole page down too), history (`w`/`r`), hints
  (`s`/`S`), reload (`f`), the
  address line (`a`/`A`, aliases `o`/`O`). The right hand can stay on the mouse —
  browsing never needs both hands back on the keys. `h j k l` is the one deliberate
  exception: vim's single-line moves for when both hands are on the keyboard (one-handed,
  the `e`/`d` pair already covers the same axis in pages).
  The arrangement is by finger, not by alphabet: `e`/`d` is the middle-finger column
  (WASD shifted one key right), `w`/`s` the ring finger, `r`/`f` the index, and the whole
  page down sits under the thumb (`SPC`) — page, half page, back, forward, hints and
  reload are all one small reach apart. On each axis the plain key is the half page and
  its shift form the whole one: the small move is the one you repeat, so it gets the
  cheap key. A whole page keeps a fifth of the previous screen and leaves a
  one-line comet tail: a hard edge where the old screen stopped, the fade falling
  into the new content, so the direction of the move is part of what it says
  (`docs/ADR-page-break-marker.md`). One page action sits beside them: `m`
  exports the page as markdown (`docs/EXPORT.md`).
- One visual language covers the command line, the candidate popup above it and the status
  bar (`bg` hue + `bar.opacity` + `statusBlur` + `fg`). Keymap and config keys:
  `docs/KEYS.md`.

## History recall

Addressing text = scheme-stripped lowercased address + lowercase title. Recall and
scoring (2026-10-14):

- **Recall**: token substring **containment** with *no length floor* (a two-letter
  fragment is a token like any other) ∪ **subsequence** (`ghb` → github; `ycombinat` →
  news.ycombinator.com, matched mid-address).
- **Order: layers, not weights** (2026-12-02). Four legs fused with reciprocal-rank
  fusion — text, fuzzy, visits, recency, equal weight, k=60 — was replaced. RRF compares
  leg *positions* and throws the relevance score away, so `xinminghui` returned the
  mattermost page that repeats the token in its path (text rank 0, 145 opens) above the
  shop's own root (text rank 132, 26 opens); and lowering the popularity weights made it
  worse, not better (`gh` then led with ghostty, 2 opens, over github, 1412). What the
  query claims now decides, in this order:
  0. a host label **is** the query — the most literal claim there is: `sap` →
     `sap.xinminghui.com`, `news` → `news.ycombinator.com`, `xinminghui` →
     `xinminghui.com`;
  1. the **site's name starts like** the query — a prefix of the registrable label, or
     (two/three letters only) its letters in order: `xinminghui` → `xinminghui.com`,
     `gh` → `github` (both spellings are one claim: splitting them by kind handed the
     top to whichever one happened to be a prefix);
  2. a **subdomain's name starts like** it — `news` → `news.ycombinator.com`,
     `rust` → `rustpython.github.io` (weaker, which is what keeps a page hosted on
     github below `rust-lang.org`);
  3. the query's **tokens are contained** in the address or the title (BM25 decides
     membership here, not order);
  4. the query's **letters are in order** in one of them (`ghb`).
  Inside 0–2 the unit you open most leads — the **host** when the query named a
  subdomain (the site's other traffic must not answer for `sap`), the **site** when it
  named the site — then that unit's root (fewest host labels, fewest path segments),
  then that row's opens; inside 3/4 it is opens, then recency, then the shorter
  address. A site name means the site, not the deepest page of it: `xinminghui` returns
  `www.xinminghui.com/` first, and `sap` returns `sap.xinminghui.com/` before its own
  `/manage/…` pages, whatever the counts elsewhere. A trailing dot is where the name
  ends, not part of it (`sap.` is `sap`).
- Addresses that no layer claims never appear under a non-empty query, however often they
  were visited. The empty query is not a search: it answers the most recently opened rows,
  newest first (the bar opens on an empty line and asks "where was I").
- `by_addr` / `by_title` are retired: a subsequence has no index to answer from, so recall
  is one full pass, and the index lost its pruning target. The pass runs over a resident
  corpus (`HistoryIndex`, folded addressing text, kept in step by the two write paths), not
  over the table: a table read per query measured 490 ms on the 60k-row store. Over the
  corpus one query costs 40–80 ms and the empty query ~2 ms. Three prunes carry that, and
  none of them changes a score: a per-row 128-bit char mask rejects a row before either half
  is read, an ASCII query over an ASCII row runs on bytes and stops once every query
  character is placed, and each leg hands the fusion at most 1024 ranks, selected rather
  than sorted (`docs/SCHEMA.md`, History).
- The bar asks **once per typing pause** (60 ms debounce) and **30 candidates deep** — three
  times the display depth, since the list scrolls. One query per keystroke was what made
  typing feel slow, and the requests also queue on the daemon's single store lock, which is
  why the query cost itself had to come down.
- **Transport**: every verb is one `runtime.sendMessage` to the extension's service
  worker, which forwards it to mudrad over `POST :8899`. A content script cannot reach
  `127.0.0.1` itself on an https page (measured: `fetch` -> `TypeError: Failed to fetch`,
  socket -> error in 2 ms) and MV3 gives it no cross-origin privilege, so the extension
  context is the only exempt one. Messaging rather than a `runtime.connect` Port, because a
  Port is torn down with the worker: a call posted to a port that just died is dropped in
  silence and the page sits out its whole timeout, which is what "the address filter stopped
  responding" turned out to be. A message is the browser's own wake-up path — it starts a
  stopped worker and is queued until the worker is ready, and it rejects in milliseconds when
  there is nothing left to answer, so the page needs no keepalive and no reconnect. A read
  verb is still repeated once when the bridge blinked (never `new`/`visit`: a second one
  would open a second window / count the address twice), and a 20 s ping keeps the worker
  warm while the page is visible — a latency choice, not a correctness one (a wake costs
  ~120 ms, measured).
- **The list never waits in silence**: the address line paints cached rows for the exact
  query it is about to ask (re-typing a query is instant, `6 ms` measured), an empty list
  while a new one is on the wire, and the answer when it lands — `171-214 ms` cold with the
  worker killed before the keystroke, `~150 ms` warm on the 67k-row log. Only rows belonging
  to this query are ever painted, so Enter can never take a stale row.
- **A worker that dies stays dead.** Twice over. Clearing a profile's
  `Default/Service Worker/…` under a LIVE browser evicts the worker's script, after which every
  message answers `Receiving end does not exist` until the browser exits (reproduced in a clean
  profile: answer, wipe, 45 s later dead), so mudrad clears caches only when nothing holds the
  profile (`spawn::profile_in_use` — the panel outlives daemon restarts, so its second spawn was
  joining a live browser). And the *registration* outlives a script-cache wipe: a profile whose
  `Default/Service Worker/Database` came from an extension state chromium no longer accepts keeps
  answering `Could not establish connection. Receiving end does not exist.` for every verb, no
  matter how often `ScriptCache` is cleared — measured on the same profile, which works the
  moment that directory is gone. The cold-start clear therefore takes the registration with the
  scripts.
- **A window's profile is its context.** `--user-data-dir=<data dir>/profiles/<ctx>`, and an
  empty `ctx` from a caller that has not resolved one yet is treated as absent (it used to
  resolve to the *empty* name, i.e. `profiles/` — one shared profile for every such window, which
  is also why the cache clearing above never touched the profile chromium actually used).

## Extension plane

Declared in `config.kdl` `[extensions]` as **name → executable path** (routing metadata
only). Subscriptions are declared in the guest's `interface_schema` and carried by the
`hello` frame — never in config, never negotiated. Wire contract: Induction
(`~/world/induction` crates, pulled as a git dependency like okm); mudra pulls in **no
aura crate** — the contract is the dependency. The CDP socket is `tungstenite`; CDP is
hand-rolled JSON with id-routed waiters and self-removing timeouts (no JSON-RPC envelope).

- **Delivery = the declared `Tier`**: `Hot` + deadline = intercept semantics (verdict
  before navigation; a timeout is a failure value that the host maps to fail-open);
  `Cold` = observe semantics (dispatch returns Pending, does not block the producer; the
  handler may answer later, or never).
- **Implemented shape (intercept, 2026-10-13)**: frame `mudra:before_navigate`, args
  `{url, ctx}`; reply `{"verdict":"allow"|"deny"|"redirect","url"?}`. Call ids are
  host-assigned in a space disjoint from event-log row ids. The wait budget is a host
  constant of 200 ms (`Tier`/deadline are reserved slots in the hello schema; library and
  guests do not carry them yet). Extensions run in registration (name) order and the
  **first non-allow** wins: `deny` answers the caller with
  `{"blocked":true,"by":<ext>,"url":…}` and does not execute the verb; `redirect`
  rewrites the requested url and proceeds. The gate hangs on the two navigation **entry
  points** — `/open` and `/nav` `goto` — and deliberately **not** on `run_verb` (a guest's
  own `host:invoke` must not be blocked by the verdict it is executing). Every failure
  face (no declared session, budget expiry, broken channel, full queue, unparsable reply)
  allows the navigation.
- **Hooks (the no-process half, ns 9) are user scripts**: page-side JS as data —
  `name` / `matches` / `code` / `enabled` / `updated_at`, idempotent upsert by name, no
  epoch bump. Governance: `/hook_set` `/hook_list` `/hook_delete`, `mudra hook`, and the
  console's `hooks` view. The body is a **Greasemonkey-style script**: the metadata block
  is parsed at injection time, so `@match` / `@include` patterns, `@exclude`, `@run-at`
  and the `GM_*` names (`setValue` / `getValue` / `addStyle` / `log` / `info`) work as
  written, while a bare string in `matches` keeps its old meaning (URL substring) and
  `@require` is fetched and inlined by the CLI when the hook is stored. Execution is one
  guarded `addScriptToEvaluateOnNewDocument` source per hook (document-start, main world)
  plus an evaluate into pages already loaded, so a write lands on live pages; a syntax
  error takes that hook down alone (no `eval` — strict site CSPs). Disable/delete only
  affect future documents: injected code cannot be recalled, a reload re-arms.
- **Browser-side extensions** are the other expansion point: every window loads
  `frontend/` (mudra-keys, not optional) plus every sibling `extensions/<name>/` with a
  `manifest.json` — `extensions/adblock/` is the MV3 `declarativeNetRequest` blocker
  (network-level; a hook can only hide what has already loaded). Rules beyond the curated
  static set come from `GET /adblock`, which serves the managed collection (ns 10, `mudra
  adblock add|ls|rm`) and then `~/.config/mudra/adblock.txt`, deduplicated, to the
  extension's worker. The Bitwarden extension installs under `<data>/extensions/`.
- **Not implemented**: the `store` arm (extension state belongs to the extension; the
  host-owned event log is delivery infrastructure, not storage), the `iterate` arms (empty;
  touching one returns an explicit error value until a consumer signs up), `GM_xmlhttpRequest`
  (a privileged cross-origin request needs a daemon-side proxy) and CSS-only hooks
  (`GM_addStyle()` in a body does the same in one line).
- Authoring guide: `docs/EXTENSIONS.md` (declaring a guest, the three call shapes, the
  userscript dialect, the browser-side extensions). Design: `docs/ADR-extension-protocol.md`
  (bilingual). Superseded draft: `docs/ADR-aura-probe-federation.md`.

## Web console

`mudra ui` — leptos wasm (trunk-built) in a `chromium --app` window. Four surfaces
switched by header buttons: **pages** (tag-forest tree, ctx selector, filter chips),
**events** (read-only, newest first, kind chips, re-pulled by `/events {tail}`),
**hooks** (CRUD over the same verbs: toggle / delete with confirmation / create / edit,
self re-pulled — hook writes do not bump epoch) and **adblock** (ns 10's filters).
No second channel is opened. Architecture: `docs/PANEL.md`.

The console is a place you manage windows from, so it is the one page that cannot
become a window action by accident:

- **A link in it never opens anything.** Every click gesture is cancelled at the
  document (plain, ctrl/shift-modified, and middle — mid-click needs `mousedown`
  cancelled too, because chromium starts its "open in a new tab" there), and a middle
  click is turned into the panel's own click, which jumps. No tab appears in the
  console's window, and `target=_blank` is never honoured.
- **`open` here is a jump before it is a spawn.** The extension asks for
  `/open {reuse:true}`: a page already showing that url in the context is activated
  and its window raised; only when there is none does a window get spawned. A closed
  page does not count (its target is gone).
- **`z` / `:q` are refused** — "the console closes with its window". Closing the only
  view of your windows is a window action, not a keystroke.

## Build & environment

- `cargo build --release` produces `mudra` (CLI) and `mudrad` (daemon). Panel =
  trunk-built wasm in `crates/mudra-panel/dist` (`wasm-bindgen-cli` pinned to the
  workspace version).
- Launching windows needs the Wayland env:
  `export WAYLAND_DISPLAY=wayland-1 XDG_RUNTIME_DIR=/run/user/1000`. The niri socket is
  auto-discovered (`NIRI_SOCKET` or `/run/user/<uid>/niri.wayland-*.sock`).
- Git-sourced dependencies: okm (schema derives + fjall engine), induction (extension
  frames + host half). Also `tokio`, `tungstenite`, `kdl` (config parsing); panel side
  `leptos` + `web-sys`.
- Clipboard goes through Wayland `wl-copy` (focused window URL over CDP → pipe).

## Status & known issues

**Verified**: `--app` has no omnibox/tab strip and renders as a bare page under niri · CDP
lists and attaches `--app` windows (they are plain page targets) · niri
`move-window-to-workspace` / `move-column-to-workspace` / `set-column-width` exist, and
column width reads via `layout.tile_size[0]` ÷ `logical.width` · `--app` +
`--load-extension` loads unpacked extensions (2026-08-28, verified with SurfingKeys, from
2026-09-05 with mudra-keys itself) · self-authored mudra-keys runs fully in `--app` (four
modes, hints, scroll, `:set`, status bar — 2026-09-05) · tag forest landed 2026-09-05,
History + completion 2026-10-01 · Rust full stack landed 2026-09-28–29
(`cargo test --workspace`: 138 tests + live smoke) · extension plane 2026-10-01/10-10
(event log + `/events` replay, stdio host, `host:invoke`) · intercept verdicts and Hook
collection + console `events`/`hooks` views 2026-10-13.

**Pending (⏳)**: CDP reload/navigate on `chrome-error` pages (mechanically should work) ·
"one instance's multi-window ≈ multi-tab" resource equivalence (not measured) · the
refinement pipeline (html→md + full-text search, naive-Bayes scoring, RSS capture, LLM
summarization).

**Known issue (deferred)**: passwords are not saved in `--app` (no Linux keyring) —
candidates are `gnome-keyring` or `--password-store=basic`.

**Stale singleton trap**: a leftover chromium from a previous schema still holds the
profile's `SingletonLock`; a new spawn hands its flags to the old process and exits — the
debug port never listens and the daemon marks the instance down. If instances go "never
ready" after a profile/schema change, kill the old `profiles/*` chromium processes first.

**Open**: error-page control routing (no extension injection there — CDP only; which
operations are needed is still undefined) · download/print (chrome UI gaps) · tag-forest
app-layer single-select enforcement · ML scoring (rules learned from manual scores, for
review — not a black box) · whether hook disable/delete ever needs a "re-arm matching
pages" verb.

## Roadmap

See `PLAN.md` — P4/P5 done (proxy+extensions, column memory), P6 done (new-window
interception), P7a done (`WmExt` interface + niri backend); P7b (launcher menus) was
dropped 2026-09 — the console is the whole management surface. Tag-forest architecture and
the Rust rewrite landed 2026-09; the extension plane landed 2026-10-13. Next: the
refinement phases (P8–P12).

## Where the design lives

| document | role |
|---|---|
| `https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode.md` (+ `-en.md`) | **why** — positioning, hard constraints, selection, layer boundaries, rejected paths, open design questions (Chinese primary, English twin) |
| `https://github.com/orbsh/wiki/blob/main/tag-forest.md` | the generic multi-axis content model |
| `README.zh-CN.md` | Chinese translation of this file |
| `docs/SCHEMA.md` (+ `.zh-CN.md`) | storage layout contract (the acceptance gate for store changes) |
| `docs/KEYS.md` | keymap and extension config |
| `docs/HISTORY-INTERCHANGE.md` | the history exchange format (`:export` / `:import`) — the contract exporters conform to |
| `docs/EXPORT.md` | markdown export — the `export` group, per-host rules, file layout |
| `docs/PANEL.md` | console architecture and the tag-forest abstraction roadmap |
| `docs/EXTENSIONS.md` | extension authoring |
| `docs/ADR-*.md` | decision records — `rust-fullstack`, `self-maintained-extension`, `no-favorites` (bilingual), `page-break-marker` (bilingual), `extension-protocol` (bilingual), `aura-probe-federation` (superseded, bilingual) |
| `docs/ideas/*.md` | ideas — shapes to argue about before they are built (`ai-annotation`: model summaries + tag placement, keyed by url, model outside the daemon) |
| `docs/WS-SYNC.md`, `docs/BASELINE.md` | sync design and baseline notes |