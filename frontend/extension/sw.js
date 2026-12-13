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
  return read(path, r);
}

async function get(path) {
  return read(path, await fetch(MUDRAD + path));
}

async function read(path, r) {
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
    case "forest": {
      // the bar's tag picker: every tag with its path, so the list can be
      // offered flat (a 16px strip has no room for a drill-down of its own)
      return post("/forest", {});
    }
    case "page_state": {
      // the bar's mark: unread -> read -> pinned -> unread, one verb per step
      return post("/set_state", { page_id: msg.page_id, state: msg.state });
    }
    case "page_rank": {
      // one rating axis (importance / urgency), 0 clears it
      return post("/set_rank", { page_id: msg.page_id, axis: msg.axis, value: msg.value });
    }
    case "page_tags": {
      // a whole-set replace, like the console's row: the page's tags are a set,
      // and one write that names it cannot half-apply under a fast second click
      return post("/set_tags", { page_id: msg.page_id, tag_ids: msg.tag_ids });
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
    case "config": {
      // A window's whole config. The WORKER owns it: a content script cannot open
      // a socket to 127.0.0.1 from an https page (mixed-content and
      // private-network rules block both fetch and ws — measured), and this
      // context is the only exempt one. So there is one read of `/config` and one
      // holder of the push, and every tab reads and hears it through here.
      return { ok: true, config: await config() };
    }
    case "config-set": {
      // `:set key=value` from the address line. The write lands in the store and
      // the daemon pushes it to every window, this one included.
      return post("/setting_set", { key: msg.key, value: msg.value });
    }
    case "config-unset": {
      // `:unset key`: the store row goes, the file's value comes back.
      return post("/setting_unset", { key: msg.key });
    }
    case "config-changed":
      return { ok: false, err: "config-changed is gone: the daemon pushes config now" };
    default:
      return { ok: false, err: `unknown type ${msg.type}` };
  }
}


// ---- the config: one owner, one socket -------------------------------------
// The daemon is the authority: `/config` is its merge of the store over
// `config.kdl`'s defaults, and every console write comes back as a push carrying
// only the keys it moved. This worker is the single reader and the single holder,
// because it is the only context that may reach 127.0.0.1 from an https page; the
// tabs read the same object through `{type:"config"}` and hear changes through a
// message from here.
let CFG = null;
let LOADING = null;

async function config() {
  if (CFG) return CFG;
  if (!LOADING) {
    LOADING = get("/config")
      .then((r) => (CFG = (r && r.config) || {}))
      .catch(() => (CFG = {}))
      .finally(() => { LOADING = null; });
  }
  return LOADING;
}

// A push, applied to the one copy and handed to every tab as the same patch:
// nobody re-reads a whole config because one colour moved.
function fanout(patch) {
  if (CFG) {
    for (const [k, v] of Object.entries(patch)) {
      if (v === null || v === undefined) delete CFG[k];
      else CFG[k] = v;
    }
  }
  chrome.tabs.query({}, (tabs) => {
    for (const t of tabs) {
      if (t.id == null) continue;
      // a tab that is not listening (chrome://, a discarded page) is not an error
      chrome.tabs.sendMessage(t.id, { type: "config", patch }).catch(() => {});
    }
  });
}

// The socket is receive-only and lives as long as this worker does: Chrome keeps
// an MV3 worker alive while a WebSocket is open (the daemon pings every 15 s).
// If the worker is reaped anyway, the next message from any tab boots it again,
// which re-reads `/config` — the tabs that stayed open keep their values until
// then, so a lost frame costs a repaint, never a wrong colour forever.
function live() {
  let sock;
  try {
    sock = new WebSocket("ws://127.0.0.1:9300/");
  } catch {
    setTimeout(live, 3000);
    return;
  }
  sock.onmessage = (ev) => {
    let frame;
    try { frame = JSON.parse(ev.data); } catch { return; }
    if (frame && frame.config) fanout(frame.config);
  };
  sock.onclose = () => setTimeout(live, 3000);
  sock.onerror = () => { try { sock.close(); } catch { /* already down */ } };
}
live();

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