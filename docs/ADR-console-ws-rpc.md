# ADR: the verbs ride the socket the push already uses

> **Languages:** English (primary) · [中文](ADR-console-ws-rpc.zh-CN.md)

Date: 2026-12-06  Status: **accepted, implemented** (daemon + panel + CLI; the extension's service worker keeps `POST :8899`, see Scope)

## Problem

With the delta push in place the panel stopped re-pulling, but it still held two transports to do one job: a WebSocket for the push, and one HTTP POST per verb (`/set_tags`, `/close`, `/reopen`, `/focus_page`, and the startup `/forest` + `/config` + `/ctx_pages`) to `:8899`.

The transport was never the cost — half a millisecond of loopback against 14–35 ms of actual work per click, measured on the live daemon (`/close` 14 ms, `/focus_page` 15 ms, `/set_tags` 21 ms, `/reopen` 35 ms). What the split cost was structure: two error shapes, two timeout policies, two ways a page on `:9299` reaches the daemon (including a CORS preflight path that exists only because the panel is a separate origin), and one more thing to keep in step every time a verb changes. The console talks to exactly one process; that process is already connected.

The Python-era panel had one channel and it carried commands; the Rust rewrite removed that (a bespoke op channel whose replies were inferred by position) and left the verbs on HTTP. Removing the bad version of an idea is not a decision about the idea: the shape that failed was "命令广播, each panel replays it", not "verbs on the socket".

## Decision

1. **One socket, both directions.** A text frame in is a verb request — `{"id":N,"verb":"/set_tags","args":{…}}` — and the answer is the same JSON object the HTTP surface writes, plus the `id`. Binary frames keep their existing meaning (the okm `NestStorage` intake); the two never mix because they arrive on different frame types.

2. **Same handler, same payloads.** The socket calls `run_verb` — the function the HTTP surface calls — and the intercept plane runs first, so a host rule that blocks `/open` blocks it whichever transport asked. `/config` (a plain read beside the verb table) is answered from the same `config_response`. A verb that fails returns `{"ok":false,"err":…}` on the socket exactly as it would over HTTP, so the panel's error text and the CLI's error lines did not change.

3. **The panel keeps one link for everything.** `remote::WsLink` owns the socket, pairs answers by `id` (a close drops the senders, so an in-flight call fails with `link closed` instead of hanging), and queues a verb behind `CONNECTING` — the page's startup pulls race the handshake, and a frame sent before `OPEN` throws.

4. **The CLI is the same client, once per command.** Connect, drain the hello, send, read the paired answer, exit: 36 ms for `mudra ls`, against 30–40 ms for the same command over a fresh HTTP connection.

5. **Scope: the extension stays on HTTP.** Its service worker posts to `:8899` through a bridge whose lifecycle (worker sleep/wake, message queue, retry rules) is deliberately not a socket's, and its writes are exempt from the CORS path the panel needed. Moving it is a separate change with its own risk; this ADR does not reach it. `:8899` therefore remains, and remains the documented way for `curl` and for the extension.

## Consequences

- A verb runs inline in the socket's select loop. While it holds the store lock, delta frames for that connection queue in the broadcast buffer (256) behind it — the same lock and the same queue the HTTP path had, just on the other side of the wire. Verbs are human-paced; a burst during a verb is replayed in order afterwards.
- Fault isolation is slightly worse than before: a wedged socket handler cannot be bypassed by an HTTP health check, and the CLI can no longer reach a daemon whose socket is up but whose handler is stuck. The mitigation is that both surfaces share `run_verb`, so a stuck verb sticks both.
- A reconnect drops in-flight calls. The panel already re-pulls on `on_open`, so a write that dies with the link is re-read rather than half-applied.
- No trust boundary moved: both ports bind `127.0.0.1`, and both accept writes, as before.
- The panel no longer needs `gloo-net` (HTTP client) at all; the dependency is gone.

## Alternatives

- **Keep HTTP for verbs** (the previous ADR's position): works, and the measured cost is negligible — but it keeps two transports for one client, and the reasons to keep the second were about the first's history, not about this design.
- **Only move the panel's writes, leave the reads and the CLI on HTTP**: the panel would be one socket, the CLI another — the split this ADR exists to remove, moved one level down.
- **Move everything, including the extension**: the most uniform end state, but it rewrites a bridge that has its own failure modes (worker sleep) in the same change that introduces a new transport. Deferred, not rejected.
- **Binary frames for verbs** (protobuf/okm wire): the verb payloads are already JSON on both surfaces; a second encoding buys nothing a text frame does not have, and the binary arm is the engine's intake.

## Verification

- `POST`-free console: reloading the panel shows only `:9299` static requests in DevTools; the three startup verbs and every click go out on `:9300`.
- CLI over the socket: `mudra ls` and `mudra ls inbox` print the same output as before (36 ms, one connection per command).
- A hand-rolled client (python, raw frames) gets `{"id":7,"ok":true,"tags":[…]}` for `/tags`.
- `cargo test --workspace` and `cargo clippy --workspace --all-targets` clean; `trunk build` green.