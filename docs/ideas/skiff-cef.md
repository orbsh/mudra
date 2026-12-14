# Idea: skiff — mudra's successor is one CEF process, not a browser we drive

**Status**: idea, recorded 2026-12-13; **became a project 2026-12-14** — `~/world/skiff` holds the accepted design (`README.md`, `PLAN.md`, `docs/ADR-0001-own-the-renderer.md`, `docs/ADR-0002-one-process.md`, `docs/ADR-0003-window-modes.md`, `docs/MIGRATION.md`). This file stays as the record of why mudra is not patched further; the live documents are there. The reader's call is that mudra's shape cannot be patched any further ("现在这个破破烂烂的就补不好了"), and the plan below is the shape the next thing should have.

## 1. Why mudra cannot be repaired this time

mudra drives a browser it does not own. Every hard thing in the codebase is a consequence of that one sentence: spawning a chromium and keeping it alive, cleaning up `SingletonLock` after a crash, a CDP socket and a hand-written JSON-RPC router, a 3-second `/json` poll to learn a page's title, a MV3 service worker relaying verbs between a page and the daemon, and a bar whose controls have to be written twice because the console is leptos-wasm and a content script cannot be.

None of those are bugs; they are the price of renting a renderer. And the rent has a clause the reader now refuses: the window is managed by something else, so mudra's own window behaviour depends on the window manager (niri) being cooperative. That is a large limitation bought for nothing — the browser is only ever used as a renderer.

Owning the renderer deletes the whole list at once instead of trading one bug for another.

## 2. What the new thing is

One Rust process that contains the renderer (CEF via `cef-rs`), the store (okm/fjall), the tag forest, the console, and the extension bus:

    skiffd (one process)
      storage & engine        okm / fjall, tag forest, recall, wm adapter
      CEF render + control    windows, keys, navigation, schemes, request context
      console                 skiff://panel/ → the leptos wasm, served from memory
      extensions              CGI children (induction) + local HTTP/WS

The window is a single process's own window: no spawn, no lock file, no CDP, no extension.

## 3. What dies, and what does not move at all

Dies: the external browser spawn and its liveness polling; `SingletonLock` cleanup and PDEATHSIG orphan handling; the tungstenite CDP client and its JSON-RPC routing; the `/json` title poll; the MV3 `manifest.json`, the service worker relay and its keep-alive; `extensions/adblock/`.

Does not move: the 12 namespaces of the store, the tag forest tree, `PageState`, the recall index's character-mask filter and layered ranking, the `wm.rs` abstraction (its binding target changes from a chromium pid to a CEF window handle, its verbs do not), and the leptos console's wasm business code — only its transport adapter changes.

## 4. The core mechanisms, mapped onto CEF

| what mudra needs | CEF interface | what it replaces |
| --- | --- | --- |
| a chrome-free canvas | `CefWindowInfo` frameless | the window the WM decorates |
| no status bubble in the corner | `CefDisplayHandler::OnStatusMessage` (empty) | nothing today can turn it off — the bar mirrors it |
| keys that nothing can eat | `CefKeyboardHandler::OnPreKeyEvent` | content-script listeners, blind on 404 and on pages that swallow keys |
| our own error page | `CefLoadHandler::OnLoadError` | the browser's error page, where the bar's keys are dead |
| per-tag isolation | `CefRequestContext::CreateContext` | separate browser instances with separate profiles |
| capture `_blank` | `CefLifeSpanHandler::OnBeforePopup` | a popup the extension may or may not see |
| ad rules from the store | `CefRequestHandler::OnBeforeResourceLoad` | the adblock extension |
| title / url as events | `OnTitleChange` / `OnAddressChange` | the 3-second `/json` poll |

## 5. The two places that must be thought about, not copied

**The page.** What a "page" is inside one window is the open question — the reader wants to design it before code ("页面我要研究一下怎么设计"). The console's contents barely change; the page surface does. The cheap answer — one window per page, as today — keeps the WM dependency the whole move was meant to drop, so this is the section that decides whether skiff is actually simpler or only differently complicated.

**Extensions.** The current mode stays: a page is intercepted before navigating and may be allowed, denied or redirected; a page's text is handed to a CGI child or an AI runner over stdio; the daemon still exposes local HTTP/WS for automation. What changes is only where the hook hangs (`OnBeforeBrowse` instead of the extension), never the contract.

## 6. The console has one implementation again

All UI is leptos. The Solid copy of the marks, capsules and picker exists only because a content script cannot load the console's wasm; with CEF there is no content script, so the twin retires and nothing has to be kept in step. Page-side controls (address line, status line, hints) become leptos layers injected into a closed shadow root, talking to Rust through one native method (`window.__skiff_invoke`) that turns into a CEF process message.

## 7. The name

The new project is **skiff**; mudra keeps working meanwhile ("这样现在的这个还能凑合用") and is not migrated in place — skiff is a new repository (v2 at most, by lineage).

    skiff                       the CLI: skiff open, skiff ui, skiff ctx, skiff tag
    skiffd                      the daemon
    skiff://panel/              the console scheme, served from memory
    window.__skiff_invoke()     the page → Rust bridge
    skiff:before_navigate, skiff:fill_password   extension event names
    ~/.config/skiff/config.kdl, ~/.local/share/skiff/

English: skiff — a keyboard-driven web skiff for navigating and refining information flows. One line for a repository description: a pure-keyboard, CEF-powered browser engine for information-flow refining and tag-forest organization. 中文: skiff —— 专为高通量信息流冲浪与提纯设计的全键盘纯净浏览器引擎。

## 8. Phases

**1 — the smallest working base.** `cef-rs` plus the platform CEF binary; `cef_execute_process` at the very top of `main()` (subprocesses must start before anything else runs); a frameless window; `OnStatusMessage` silenced and checked; `OnPreKeyEvent` taking `z`/`e`/`d`; `OnLoadError` loading an internal error page whose keys still work.

**2 — store and window lifetime.** `OnTitleChange` / `OnAddressChange` / `OnBeforePopup` writing page rows; `wm.rs` bound to the CEF window handle at `OnAfterCreated`; per-ctx `CefRequestContext`.

**3 — console and page-side controls.** the `mudra://` → `skiff://panel/` scheme handler over `rust-embed`-ed trunk output; the console's transport adapter switched to `__skiff_invoke`; address line, status line and hints moved into the shadow-root layer.

**4 — extensions and AI.** `OnBeforeResourceLoad` with the store's ad rules; `OnBeforeBrowse` wired to the CGI hook; text extraction opened to external agents; Bitwarden via `rbw get <host>` instead of the official extension.

## 9. Packaging

CEF needs `libcef.so`, `locales/`, `icudtl.dat` beside the binary (or in a resource dir); a flake rule downloads, checksums and lays out the per-platform distribution. On Linux add `--ozone-platform=wayland` when `WAYLAND_DISPLAY` is set and fall back to X11 otherwise; Windows and macOS need no flag and must behave identically.
