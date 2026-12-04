# mudra extensions — hosting guests over a pipe

An extension is a **subprocess on a pipe**, declared in `config.kdl`, started on
demand, and never a network service. It sees what mudra chooses to tell it (page
lifecycle events, navigation verdicts) and answers in the same frames.

> **Scope.** This document is the extension plane and its authoring guide.
> Window-manager integration — which this file used to cover as `WmExt` — is now
> the `wm` seam (`crates/mudrad/src/wm.rs`); the current picture is README's "The
> window-manager seam". The launcher half of that old text went with the launcher
> (dropped 2026-09). The design record is
> [`ADR-extension-protocol.md`](ADR-extension-protocol.md); the collection layout
> is `SCHEMA.md` (ns 8 events, ns 9 hooks).

## 1. Declaring

```kdl
extensions {
    bwfill "scripts/guests/bw_fill.py"        // short spelling
    k10r {
        cmd "~/world/k10r/ext/k10r-guest"     // absolute, ~/…, or relative
        idle_ttl 300                          // seconds; 0 = never reap
        resident true                         // start at boot, never reap
    }
}
```

The declaration says only **which process to run**. What it listens to is the
script's own business (§3) — re-editing a deployment config to change a
subscription is friction config should not carry.

`cmd` may be absolute, `~/…` (against `HOME`), or relative, in which case it
resolves against the directory of the config file that declares it. The repo's
own `config.kdl` names `scripts/guests/bw_fill.py` and works wherever the tree is
checked out.

## 2. Residency is a budget, not a setting

- **Nothing starts at boot** unless the declaration says `resident true`.
- **A delivery starts the guest**: an event row, a verdict call, an ask. The
  caller spawns, handshakes, registers — and only then writes the row it wants
  answered, because a session snapshots its cursor at the handshake.
- **`idle_ttl`** (default 60 s, `0` = never) reaps a session that has been quiet;
  the next delivery cold-starts it again.
- **A guest that declares a Hot event is never reaped**, whatever it says. A
  200 ms verdict cannot pay for spawn + handshake; a reaped Hot guest would leave
  the gate failing open forever, silently.

The cold start this buys back: `python3` interpreter startup measured 16 ms
(median of 20) against one `rbw list` at 138 ms — the spawn is noise next to the
work.

## 3. The wire

Frames are `induction-protocol`'s (`call` / `result` / `host` / `host_reply`,
plus the `iterate` arms), JSON lines, one object per line, stdin/stdout. The
library is the vocabulary's home; a hand-written guest only needs the four
shapes this document shows.

Handshake:

```
mudra → {"type": "initialize", "protocol": 1, …}
guest → {"type": "hello", "name": "bwfill", "schema": {"on": ["mudra:fill_password"]}}
```

Subscriptions are declared in the script's **interface_schema**, not in config.
The host fans out **only declared kinds** — no broadcast, no hidden dispatch.
Names are free literal strings; this is a static declaration, not a capability
negotiation (there is one host implementation and one wire version per install;
a decode failure *is* the mismatch signal).

## 4. Three ways to be called

### Cold — observe

Events land in an append-only log (ns 8, `SCHEMA.md`) and are pushed to every
session that declared the kind. Dispatch returns Pending; the handler may answer
later with `host` frames or not at all.

| kind | when | payload |
|---|---|---|
| `mudra:page_open` | a page appears: new window, revived page, or in-window navigation | instance, page id, url, title, at |
| `mudra:page_close` | the watcher saw it destroyed, `/close`, or the corpse sweep | page id, url, title, at |
| `mudra:tag_set` | a tag assignment changed | the FULL post-change id set, never a delta |

A crashed or restarted extension replays from **its own cursor**:
`POST /events {cursor, limit}` (or `{tail: N}` to anchor at the newest N rows).
The consumer owns the checkpoint; the daemon never advances it. Delivery is
at-least-once — a consumer that dies simply re-reads.

### Hot — intercept

`mudra:before_navigate` is a pre-navigation **verdict**, answered before the page
loads:

```
mudra → {"id": 7, "kind": "call", "event": "mudra:before_navigate",
         "args": {"url": "https://…", "ctx": "inbox"}}
guest → {"id": 7, "result": {"verdict": "allow" | "deny" | "redirect", "url": "…"}}
```

- Host-side budget: **200 ms** (`HOT_DEADLINE`). Expiry is a failure value, not
  a hang.
- **Every** failure mode fails open — no declaring session, expired budget,
  dropped channel, stalled queue, unparsable answer. Blocking a page because a
  verdict was late is a worse default than letting it through.
- The first non-`allow` verdict in **name order** wins. `deny` answers the caller
  `{"blocked":true,"by":"<extension>","url":…}` and the verb does not execute;
  `redirect` rewrites the url.
- The gate sits on the two navigation entries of 8899 — `/open` and `/nav` with
  `cmd: goto` — and deliberately **not** on `run_verb`: a guest's own
  `host:invoke` must not be gated by the verdict it is carrying out.

### Ask — an event that answers

`POST /fill_password {url, ctx?, user_hint?}` → cold-start the candidates, write
a `mudra:fill_password` row, wait `ASK_BUDGET` (15 s), return
`{ok, event_id, answer}`. **The row id is the call id**, so the guest answers with
`{"id": <row id>, "result": …}` and no new frame kind is needed.

Failure is **fail-closed**: no declaring guest, no answer within budget, or an
ambiguous answer is an error string. A late password is worth nothing and a wrong
one is worth less.

## 5. Returning effects

An extension is the decision plane; effects execute in mudra. The only way back
is a `host` frame:

```
guest → {"type": "host", "arm": "invoke", "args": {"verb": "/open", "body": {"url": "…"}}}
```

`invoke` maps onto the existing 8899 verb directory. A guest never speaks CDP,
never opens a second browser, never binds a port.

The arm vocabulary is the library's eleven: `invoke | iterate.start | iterate.next
| iterate.dispose | store | emit | timer.register | timer.cancel | queue.depth |
queue.skip_to_head | schema`. **mudra implements `invoke` only.** `iterate` is
declined with an explicit error value (no streaming verb to dispatch today);
`store` does not exist here (extension state lives with the extension — every
datum has exactly one home); `emit` has no reply by contract. When this surface
grows, adopt the library's names verbatim rather than minting synonyms.

## 6. Worked example: `scripts/guests/bw_fill.py`

A hand-written guest (no client library, ~200 lines) that answers
`mudra:fill_password` from a Bitwarden vault through `rbw`. Worth reading for the
shape of a complete guest:

- handshake, then one `call` per request, answer by row id;
- matching by **URI host**, never by entry name — `rbw get github` answers
  "multiple entries found" for this vault (five of them), and a wrong password
  pasted into a login form is worse than an error;
- ambiguity narrowed by the username the page already carries, and refused when
  it survives;
- a locked vault is reported (`rbw` has nobody to prompt: stdin is the wire).

It is **the example**, not the recommended path: for daily use the Bitwarden
browser extension fills forms better than any guest can (it sees the page), and
the address bar's `b` key has little to add there. Keep the guest as the
reference implementation of an Ask guest.

## 7. What is implemented

| piece | state |
|---|---|
| spawn / handshake / fan-out / cursor replay | implemented (2026-10-10), re-based on `induction-*` (2026-10-13) |
| cold start + `idle_ttl` + `resident` + Hot-never-reaped | implemented (2026-10-30) |
| `mudra:before_navigate` verdict gate | implemented (2026-10-13) |
| `mudra:fill_password` ask face | implemented (2026-10-13) |
| `host:invoke` | implemented; the other ten arms are refused |
| `Tier` / per-handler deadline in the hello schema | reserved slot, carried by nobody (the budget is a host constant) |
| `iterate` arms | declined with an error value |
| `store` / `timer` / `queue` arms | not here (aura's booth state is where `store` belongs) |
| extension-to-extension channel | deliberately absent: extensions share the event log, nothing else |

Trust model: the local machine is the boundary. The extension plane has no
admission control, the same ruling as 8899. Cross-node identity, if it is ever
wanted, belongs to a federation layer.

Portability: one guest runs unchanged under `mudrad` and under an aura effector —
the contract is the dependency, not the host.

---

## Appendix A — Hooks (ns 9) are the user-script mechanism

The lightweight rule path: JavaScript with **no process**, stored in ns 9,
injected by mudrad into every page it watches. For anything that needs state,
compute or the network, write a guest instead; for shaping pages, this is the
tool.

```sh
mudra hook set mine --file ~/scripts/hide-feed.user.js
mudra hook ls
mudra hook rm mine
```

A hook body is a **Greasemonkey-style user script**. The metadata block is
parsed at injection time, so what is stored is exactly what a Tampermonkey user
already has on disk:

```js
// ==UserScript==
// @name        hide the feed
// @match       *://news.example.com/*
// @exclude     *://news.example.com/admin*
// @run-at      document-start
// @grant       GM_addStyle
// ==/UserScript==
GM_addStyle("#feed{display:none}");
```

| key | meaning here |
|---|---|
| `@name` | the name in log lines and errors (falls back to the stored name) |
| `@match` / `@include` | Chrome match patterns (`*://*.host/path*`) or bare globs; `/regex/` is taken as written |
| `@exclude` | same grammar, OR-ed, subtracted from the match |
| `@run-at` | `document-start` (default), `document-end`, `document-idle` |
| `@require` | fetched **by the CLI when the hook is stored** and inlined ahead of the script |
| `@grant` | `GM_setValue` / `GM_getValue` / `GM_deleteValue` / `GM_addStyle` / `GM_log` / `GM_info` exist regardless; the line is advisory |

Matching: a pattern with a scheme or a `*` is compiled to an anchored regex; a
plain string stays a URL **substring** (that is what hooks stored before the
dialect mean). An empty match list means every page.

Injection: each hook is its own `Page.addScriptToEvaluateOnNewDocument` source
(document-start, main world) plus a `Runtime.evaluate` into pages that are
already loaded, so a write takes effect on live pages. Each source is wrapped in
`try/catch` and logged as `[mudra:hook] <name>` — a syntax error takes that hook
down alone. Code runs inside a function of its own with the page's `window`, so
hooks cannot leak variables into each other or into the page's globals.

Deliberate differences from Greasemonkey:

- **Main world, no `unsafeWindow`.** `window` *is* the page. Isolation is a
  function scope, not a sandbox — simpler, and enough for shaping pages.
- **No `GM_xmlhttpRequest`.** The page's `fetch` is subject to the page's CORS;
  a privileged request would need a daemon-side proxy, and nothing has needed one
  yet.
- **`@require` is resolved at store time**, so re-run `mudra hook set` to pick up
  a new library version.
- **`@noframes` is moot**: injection happens per page target, main frame only.

Not implemented, and not pretended: CSS-only hooks (use `GM_addStyle()` in a hook
body — same effect, one line), and a per-hook ordering knob.

## Appendix B — Browser-side extensions

The other expansion point is Chrome's: unpacked directories loaded with
`--load-extension`. Two ship with mudra, plus whatever is installed under
`<data>/extensions/`:

| extension | what it is |
|---|---|
| `frontend/` | **mudra-keys** — the keyboard mode itself (hints, status bar, `:` line). Not optional. |
| `extensions/adblock/` | MV3 `declarativeNetRequest` blocker: a curated static ruleset plus the rules mudra hands out. Network-level — a hook cannot do this (it can only hide what has already loaded). |
| `<data>/extensions/bitwarden/` | the real Bitwarden extension, installed outside the repo; `mudra vault` opens its popup. |

Every window loads `frontend/` plus every sibling `extensions/<name>/` that has a
`manifest.json`; the list is computed per launch, so adding a directory needs no
restart.

Ad rules are manageable from mudra's side, in two halves that answer one
question — *what does this machine block beyond the curated set?*

- **managed** (ns 10): `mudra adblock add "||ads.example^" --note "network"`,
  `mudra adblock ls`, `mudra adblock rm "||ads.example^"`, the same three verbs
  over 8899 (`/adblock_set`, `/adblock_list`, `/adblock_delete`), or the
  console's `adblock` view. The filter string is the upsert identity; a bare host
  is refused with the `||host^` spelling rather than stored as a rule that
  matches nothing.
- **hand-written**: `~/.config/mudra/adblock.txt` — one DNR `urlFilter` per
  line, `#` for comments — for the list NixOS or a script owns.

`GET /adblock` (a plain read beside `/config`) serves the enabled managed rules
first, then the file, deduplicated; the extension's worker replaces its dynamic
ruleset with that list every five minutes. The static ruleset inside the package
keeps working when mudrad is down, so a stopped daemon means fewer rules, not no
blocking.