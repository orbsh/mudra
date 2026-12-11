// mudra-keys service worker: a page's address bar -> mudrad's control API.
// mudrad (127.0.0.1:8899) is the only control point: it owns instance lifecycle,
// page bookkeeping and the tag-forest.
//
// Why every verb goes through here: a content script cannot reach 127.0.0.1 on
// an https page (the page's mixed-content / private-network rules block both a
// fetch and a socket — measured), and MV3 gives content scripts no cross-origin
// privilege. The extension's own context is the only exempt one.
//
// The link is `runtime.sendMessage`, not a Port: a Port is torn down together
// with this worker, and a call posted to a port that just died is dropped
// silently — the page then waits out its timeout, which read as "the address bar
// stopped working" after any idle period. A message starts a stopped worker by
// itself and is queued until it can be handled, so the page needs no keepalive
// and no reconnect logic. Replies carry the page's `id` back for correlation.

const MUDRAD = "http://127.0.0.1:8899";

async function post(path, body) {
  const r = await fetch(MUDRAD + path, {
    method: "POST",
    headers: { "Content-Type": "text/plain" },
    body: JSON.stringify(body || {}),
  });
  const text = await r.text();
  let out = null;
  try { out = JSON.parse(text); } catch { /* not JSON: the status line is all we have */ }
  // the daemon's own `err` is the useful sentence ("no bitwarden entry for …"),
  // so it must survive a non-200 instead of being replaced by the status code
  if (!r.ok) throw new Error((out && out.err) || `mudrad ${path}: HTTP ${r.status}`);
  return out || {};
}

const tabIdOf = (sender) => (sender && sender.tab ? sender.tab.id : undefined);

// ---- the page link: one message per verb, answered asynchronously ----------
chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || typeof msg !== "object") return false;
  const tabId = tabIdOf(sender);
  // A ping is the page's wake-up call (it boots this worker on focus); answering
  // it locally costs nothing and tells the page the bridge is up.
  if (msg.type === "ping") {
    sendResponse({ id: msg.id, ok: true });
    return false;
  }
  (async () => {
    let reply;
    try {
      // inside the try on purpose: a throw up here happens before any answer,
      // and the page would sit out its timeout instead of seeing the reason
      console.log("[mudra-keys] call", msg.type, "tab", tabId);
      reply = await handle(msg, tabId);
    } catch (e) {
      reply = { ok: false, err: String((e && e.message) || e) };
    }
    reply.id = msg.id;
    try {
      sendResponse(reply);
    } catch { /* page gone mid-call: nothing to answer */ }
  })();
  return true; // the answer is async
});

// One verb against mudrad. A throw becomes `{ok: false, err}` at the port, and
// the bar prints it verbatim — a wrong verb is the one failure that must not be
// silent.
async function handle(msg, tabId) {
  switch (msg.type) {
    case "new": {
      // hints `F` / the console page's open: a separate --app window in this
      // page's ctx. `from` is the opener's own url — mudrad turns it into the
      // page-tree parent link (chrome tab ids are not CDP target ids, so tabId
      // alone cannot name the page that asked).
      const out = await post("/open", { url: msg.url, tabId, from: msg.from, ctx: msg.ctx });
      return { ok: true, ...out };
    }
    case "open": {
      // the console's `:open`: a window, never this page. `reuse` makes mudrad
      // jump to a page already showing that url instead of spawning a twin.
      return post("/open", { url: msg.url, from: msg.from, ctx: msg.ctx, reuse: true });
    }
    case "visit": {
      // the `open` verb: resolve the address and record the visit; the content
      // script navigates itself to the returned url
      return post("/visit", { url: msg.url }); // {url}
    }
    case "status": {
      // status bar data: ctx + page tags, one round trip
      return post("/ctx_status", { tabId, url: msg.url }); // {ctx, tags}
    }
    case "tag": {
      // toggle a tag on the current page
      return post("/tag", { tabId, url: msg.url, tag: msg.tag }); // {tag, action}
    }
    case "tags": {
      // tag tree listing (for completion): {parent?} -> {tags: [...]}
      return post("/tags", { parent: msg.parent });
    }
    case "pages": {
      // open page list across contexts (command `pages`)
      return post("/pages", { ctx: msg.ctx });
    }
    case "history": {
      // address-bar completion: ranked open-history candidates
      return post("/history", { query: msg.query, limit: msg.limit });
    }
    case "fill_password": {
      // answered by a guest, not by mudrad: `/fill_password` writes the event row
      // and waits for a declared extension (bw-fill → rbw) to reply
      return post("/fill_password", { url: msg.url, ctx: msg.ctx, user_hint: msg.user_hint });
    }
    case "focus_page": {
      // switch to another page via mudrad (CDP activate + WM raise)
      return post("/focus_page", { page_id: msg.page_id });
    }
    case "hop_page": {
      // previous/next page inside the ring `/pages` lists; the sender's own tab
      // is the cursor, so the daemon needs no guess about which window is front
      // `url` is the identity that actually resolves: the chrome tabId is not a
      // CDP target id, so mudrad matches the sender's own address instead
      return post("/hop_page", { tabId, url: msg.url, step: msg.step });
    }
    case "close": {
      // `:q` / `z` — the sender's own tab, no URL matching. tabs.remove needs no
      // permission; on an --app window (one tab) it closes the window.
      // A key that closes a page is the reader saying "done with this": the one
      // close that means read. A window the WM closes never comes through here,
      // so the daemon's watcher (which sees every disappearance) never marks it.
      if (tabId == null) return { ok: false, err: "no tab to close" };
      await post("/mark_done", { url: msg.url });
      await chrome.tabs.remove(tabId);
      return { ok: true };
    }
    case "extract_rules": {
      // `m`: the export group from config.kdl, resolved for this page's url
      return post("/extract_rules", { url: msg.url });
    }
    case "export_md": {
      // the page sends its markdown; mudrad owns the directory and the file
      return post("/export_md", { url: msg.url, title: msg.title, markdown: msg.markdown });
    }
    case "config-changed": {
      // The console wrote a key and said so on its own page; the content script
      // that heard it is asking for the storage to be brought up to date. This is
      // the only reader of `/config` besides the boot sync, and it is why a value
      // edited in the console reaches open tabs instead of waiting for a restart.
      await syncConfig();
      const { configSyncedAt } = await chrome.storage.local.get("configSyncedAt");
      return { ok: true, at: configSyncedAt || 0 };
    }
    default:
      return { ok: false, err: `unknown type ${msg.type}` };
  }
}

// ---- config fetch: GET /config at extension startup -> chrome.storage.local ----
// The config file is the source of truth; a key the user pinned with :set is the
// exception (storage had to be authoritative for runtime changes). So every key
// the file carries is re-applied on each sync unless it is in `setKeys` — that
// way editing ~/.config/mudra/config.kdl actually changes the bar instead of
// being shadowed by a value some earlier sync wrote once.
async function syncConfig() {
  try {
    const r = await fetch(MUDRAD + "/config");
    if (!r.ok) return;
    const { ok, config } = await r.json();
    if (!ok || !config) return;
    const stored = await chrome.storage.local.get(null);
    const pinned = new Set(stored.setKeys || []);
    const patch = {};
    for (const [k, v] of Object.entries(config)) {
      if (pinned.has(k)) continue; // :set wins over the file
      if (!(k in stored) || stored[k] !== v) patch[k] = v;
    }
    // A key the file STOPS carrying goes away with it. Without this, emptying
    // `keys { }` left the last map answering on screen for good — the file said
    // the built-in layout, the page still ran a layout from some earlier config,
    // and nothing was ever going to overwrite it. The last sync's list is what
    // makes "no longer declared" knowable.
    const drop = (stored.configKeys || []).filter((k) => !(k in config) && !pinned.has(k));
    if (drop.length) await chrome.storage.local.remove(drop);
    if (Object.keys(patch).length) await chrome.storage.local.set(patch);
    await chrome.storage.local.set({ configKeys: Object.keys(config), configSyncedAt: Date.now() });
  } catch { /* mudrad offline: silently fall back to local defaults */ }
}

chrome.runtime.onInstalled.addListener(syncConfig);
chrome.runtime.onStartup.addListener(syncConfig);
syncConfig();

// ---- chrome:// pages: injected from here, not declaratively ----------------
// A "chrome://*/*" match pattern in content_scripts makes Chrome reject the
// WHOLE extension whenever the launcher does not pass --extensions-on-chrome-urls
// ("Invalid value for 'content_scripts[0].matches[1]': Invalid scheme."), which
// is an extension-less browser and an error bubble on startup. The same match is
// legal in host_permissions, so the scripts are injected per committed tab
// instead: without the switch the executeScript call is the only thing that
// fails, and the extension still loads.
const CHROME_INJECTED = ["shared/lib.js", "extension/content.js"];

chrome.webNavigation.onCommitted.addListener(async (d) => {
  if (d.frameId !== 0 || !d.url.startsWith("chrome://")) return;
  try {
    // two files, order matters: content.js reads the Mudra* globals lib.js defines
    await chrome.scripting.executeScript({ target: { tabId: d.tabId }, files: CHROME_INJECTED });
  } catch (e) {
    console.log("[mudra-keys] chrome:// inject skipped:", (e && e.message) || e);
  }
});