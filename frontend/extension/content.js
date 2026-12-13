// mudra-keys content script: mode machine normal/hint/insert/command (vimium-style),
// letter hints, scroll commands (including numeric-prefix percent jumps), insert-mode focus
// management, status bar, command mode (:), and configurable keybindings.
// Link opening / tag / page ops go through sw.js -> mudrad (tabId routing, ctx resolved there).
(() => {
  if (window.__mudraKeys) return;
  window.__mudraKeys = true;

  // Before anything else: the page is still arriving at document_start, and the
  // load bar has to be there from the first frame to mean anything.
  MudraProgress.mount();

  // The service worker is the only bridge to mudrad, and a message it never
  // answers resolves to `undefined` — which used to read as success (`r.ok`
  // undefined is not false) and printed "opened in a new window" for a window
  // that never existed. No answer is a failure, and it has to say so.
  // ---- transport: one message per verb to the extension worker ----
  // A content script cannot reach 127.0.0.1 itself on an https page: the page's
  // mixed-content / private-network rules block both fetch and a socket
  // (measured on github.com: fetch -> TypeError, ws -> error in 2ms), and MV3
  // gives content scripts no cross-origin privilege. The extension's own
  // context is the only exempt one, so every verb rides one message.
  //
  // A `runtime.connect` Port was tried first and was the wrong tool: a port is
  // *torn down with the worker*, and a call posted to a port that just died is
  // dropped in silence — the page then sits out its whole timeout, so the
  // address bar went blank for seconds after any idle period. `sendMessage` is
  // the browser's own wake-up path: it starts a stopped worker and is queued
  // until the worker is ready, and when there is nothing left to answer (the
  // extension context is gone) it rejects at once instead of hanging. Nothing
  // needs a keepalive any more, so the 20s ping is gone with it: a dead worker
  // is no longer something the page has to prevent, only something a call may
  // pay 100-200ms to wake.
  const CALL_TIMEOUT_MS = 2500;
  // A call that starts a process has its own budget: the first one after the
  // extension loads into a cold profile pays the worker's boot too, and the
  // fill path pays a guest spawn plus `rbw` (measured 158ms cold / 95ms warm once
  // the worker is up, but seconds when it is not). The daemon's own budget for
  // this verb is 15s; give the wire the whole of it rather than inventing a
  // shorter one that turns a real answer into "timeout".
  const SLOW_CALL_TIMEOUT_MS = 20000;
  let callSeq = 0;

  // One call, one reply. Two shapes of silence are possible and both come back
  // as a value: a rejected send (nothing could take the message) and a worker
  // that took it and died before answering.
  function sendOnce(msg, budget) {
    const id = ++callSeq;
    const wire = (async () => {
      try {
        const r = await chrome.runtime.sendMessage({ ...msg, id });
        if (!r || typeof r !== "object") return { ok: false, err: `no answer (${msg.type})` };
        return r;
      } catch (e) {
        // "Extension context invalidated", "Receiving end does not exist": the
        // bridge is gone, not the verb.
        return { ok: false, err: String((e && e.message) || e), unreachable: true };
      }
    })();
    const deadline = new Promise((res) =>
      setTimeout(() => res({ ok: false, err: `timeout (${msg.type})` }), budget));
    return Promise.race([wire, deadline]);
  }

  // Verbs that only read. A call that met a dead bridge can be sent again and
  // mean the same thing twice; `new` and `visit` cannot (a second one would open
  // a second window / count the address twice), so for those the failure stays
  // an error the user sees.
  const REPEATABLE = new Set(["ping", "status", "history", "pages", "tags"]);

  // Repeat a read verb once when the bridge blinked — waking a stopped worker
  // costs ~160ms against ~120ms warm (measured), which is a list that arrives
  // instead of an error row. Anything else the worker says is an answer.
  async function send(msg, budget = CALL_TIMEOUT_MS) {
    const first = await sendOnce(msg, budget);
    if (first.ok !== false) return first;
    if (!(first.unreachable || first.link_closed) || !REPEATABLE.has(msg.type)) return first;
    return sendOnce(msg, budget);
  }

  // The wake is the one cost a keystroke can meet that is not the query itself.
  // The page knows when it is about to be used again — focus, or becoming
  // visible — so the wake happens then, before the first key, not on it.
  const warmUp = () => {
    if (document.hidden) return;
    send({ type: "ping" }, 1500);
  };
  addEventListener("focus", warmUp);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) warmUp(); });

  // Keeping the worker warm is a latency choice, not a correctness one: a
  // message wakes a stopped worker by itself (~120ms, measured), and a visible
  // page can pay nothing for a 20s keepalive instead. A hidden page's timers are
  // throttled by the browser, so this stops there — which is exactly why no call
  // path may depend on it.
  setInterval(() => { if (!document.hidden) send({ type: "ping" }, 1500); }, 20000);

  // ---- state ----
  let mode = "normal";      // state machine: normal / hint / insert / command
  let modeLabel = "normal"; // what the bar prints (hint vs hintnew)
  let ctx = "";
  let role = "page";   // page | console (decided by mudrad, the frontend does not guess)
  let pageTags = [];   // tags on the current page (mudrad is authoritative; local is display cache only)
  // The row behind this page, as the bar's controls see it: the mark, the two
  // ratings and the tag ids (the paths above are for reading, these are for
  // writing). null on a page mudrad does not track (the console itself).
  let pageRow = null;
  let pageRanks = [];  // the two rating axes as tag-forest's HTML strings (`/ctx_status`)
  let pageCapsules;  // server-rendered capsule HTML (tag-forest crate); undefined = old mudrad, JS fallback stays
  let hintSession = null;   // {overlay, nodes} link hints
  let inputHintSession = null; // {overlay, nodes} input picker in insert mode
  let cmdApi = null;
  let numPrefix = "";       // numeric prefix (30g percent jump)

  const setMode = async (m, label) => {
    mode = m;
    modeLabel = label || m;
    // Mode switches must sync focus: blur when leaving insert so a lingering input focus does not swallow Esc
    if (m !== "insert" && document.activeElement && isEditable(document.activeElement))
      document.activeElement.blur();
    // An overlay belongs to the mode it was opened in: any switch closes the
    // waiting sequence menu and the keymap with it.
    if (m !== "normal") closeOverlay();
    await refreshBar();
  };

  // ---- shadow-DOM traversal ---------------------------------------------
  // Chrome's own pages (settings, history, downloads, flags) and a growing
  // share of the web keep their content inside shadow roots. A plain
  // document.querySelectorAll sees only the light DOM and reports "no links"
  // on a page full of them, so element queries and the scroll target both go
  // through the helpers below.
  const deepQueryAll = (selector, root = document) => {
    const out = [...root.querySelectorAll(selector)];
    for (const el of root.querySelectorAll("*"))
      if (el.shadowRoot) out.push(...deepQueryAll(selector, el.shadowRoot));
    return out;
  };

  // The deepest painted node under a point: document.elementFromPoint stops at
  // the shadow host, so descend through each open root the same way.
  const deepHit = (x, y) => {
    let el = document.elementFromPoint(x, y);
    while (el && el.shadowRoot) {
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
    }
    return el;
  };

  const scrollsY = (el) => {
    if (!el || !el.scrollHeight) return false;
    if (el.scrollHeight - el.clientHeight <= 4) return false;
    return /(auto|scroll|overlay)/.test(getComputedStyle(el).overflowY);
  };

  // The scroller is not always the window: a WebUI page scrolls a container
  // inside its shadow root (settings' #container), where window.scrollBy()
  // moves nothing. Fast path first — the document scrolls on nearly every
  // site; otherwise hit-test the viewport centre and climb the flat tree
  // (parentElement, then the shadow host) to the first container that really
  // scrolls. Resolved at most every 500ms: the chip re-renders on every scroll
  // event, and a hit test plus getComputedStyle per event is the wrong price.
  let _scrollTarget = null;
  let _scrollTargetAt = 0;
  const scrollTarget = () => {
    const now = Date.now();
    if (_scrollTarget && _scrollTarget.isConnected && now - _scrollTargetAt < 500)
      return _scrollTarget;
    const doc = document.scrollingElement || document.documentElement;
    // The document element reports overflow:visible even while the viewport
    // scrolls (overflow propagates), so it is judged by its own box instead.
    let t = document.documentElement.scrollHeight - innerHeight > 4 ? doc : null;
    if (!t) {
      let el = deepHit(Math.round(innerWidth / 2), Math.round(innerHeight / 2));
      while (el) {
        if (scrollsY(el)) { t = el; break; }
        el = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
      }
    }
    _scrollTarget = t || doc;
    _scrollTargetAt = now;
    return _scrollTarget;
  };

  const scrollPct = () => {
    const t = scrollTarget();
    const h = t.scrollHeight - (t.clientHeight || innerHeight);
    return h > 0 ? `${Math.round((t.scrollTop / h) * 100)}%` : "all";
  };
  const pageUrl = () => location.origin + location.pathname + location.search;

  // The console page is the UI: it never navigates itself away. `role` comes
  // from mudrad's /ctx_status, but a failed status round trip must not turn the
  // panel into an ordinary browsing page — the panel's own HTML declares it
  // (`<meta name="mudra-console">`) and that declaration is enough.
  const isConsolePage = () =>
    role === "console" || !!document.querySelector('meta[name="mudra-console"]');

  const refreshBar = async () => {
    await MudraBar.render({
      ctx, mode, modeLabel, tags: pageTags, capsules: pageCapsules,
      page: pageRow, ranks: pageRanks, role,
      title: document.title.slice(0, 60),
      url: location.host + location.pathname,
      scroll: scrollPct(),
      count: numPrefix || undefined, // numeric prefix being typed (30g)
    });
  };

  // Status data is fetched from mudrad (on navigation / timer); failures are silent (the bar still works without mudrad)
  const syncStatus = async () => {
    const r = await send({ type: "status", url: pageUrl() });
    if (r && r.ok !== false) {
      ctx = r.ctx || "";
      role = r.role || "page";
      pageTags = r.tags || [];
      pageRanks = Array.isArray(r.ranks) ? r.ranks : [];
      // The bar's own controls: the daemon hands back the row it just found, so
      // the mark is the store's answer rather than this page's memory of a click.
      pageRow = r.page_id != null
        ? {
            id: r.page_id,
            read: !!r.read,
            pinned: !!r.pinned,
            importance: r.importance || 0,
            urgency: r.urgency || 0,
            tagIds: Array.isArray(r.tag_ids) ? r.tag_ids.slice() : [],
          }
        : null;
      if (r.capsules != null) pageCapsules = r.capsules; // old mudrad: keep JS fallback active
      await refreshBar(); // render only once status arrives (boot first renders a ctx-less version)
    } else {
      flashBar("status: " + ((r && r.err) || "no response"));
    }
  };

  // ---- the two opening verbs ----
  // open = navigate THIS page in place (Enter in the address picker, hints `w`);
  // new  = a separate page/window (hints `W`). The daemon resolves the address
  // for both (`/visit`, `/open` share spawn::normalize_url), so "bing" means
  // bing.com whichever verb carries it.
  async function openCurrent(url) {
    const text = (url || "").trim();
    if (!text) return flashBar("usage: :open <url>");
    // The console page is the UI: it never navigates itself away. `reuse` makes
    // the daemon answer with the page that is ALREADY showing this url (a jump)
    // and only spawn a window when there is none — a management surface must
    // never end up with two copies of one page.
    if (isConsolePage()) {
      const r = await send({ type: "open", url: text, from: location.href, ctx });
      if (r.ok === false) return flashBar(r.err || "open failed");
      return flashBar(r.mode === "reused" ? "switched" : "opened in a new window");
    }
    // /visit resolves the input and writes the History row — an in-place
    // navigation only refreshes the existing page row, so the watcher never
    // sees a new visit.
    const r = await send({ type: "visit", url: text });
    const target = (r && r.url) || (/^[a-z]+:\/\//i.test(text) ? text : `https://${text}`);
    location.href = target;
  }

  // `new` never touches this page: mudrad spawns another --app window in the
  // sender's ctx. The console role reaches this path through openCurrent.
  async function openNew(url) {
    const text = (url || "").trim();
    if (!text) return flashBar("usage: :new <url>");
    const r = await send({ type: "new", url: text, from: location.href, ctx });
    return flashBar(r.ok === false ? r.err || "open failed" : "opened in a new window");
  }

  // ---- :q — close this page ----
  // The service worker closes the sender's own tab, which is exact: no URL
  // matching (mudrad's /close_page takes a substring), and it works the same on
  // the console, which is just another tab. mudrad's watcher sees
  // Target.targetDestroyed and marks the page row closed, so the bookkeeping
  // needs no cooperation from here.
  async function closeSelf() {
    // The console is a management surface, not a page you browse away from:
    // closing it (and with it the only view of the other windows) is a window
    // action — the WM's close button, not a key that a mistyped command can fire.
    if (isConsolePage()) return flashBar("the console closes with its window");
    // the address travels with the verb: mudrad's /mark_done resolves the page
    // by url (the tab id Chrome knows is not a CDP target id)
    const r = await send({ type: "close", url: location.href });
    if (r.ok === false) return flashBar(r.err || "close failed");
    // Nothing to confirm: the page (and this bar) is on its way out.
  }
  // ---- one surface for both verbs: the palette IS the address bar ----
  // `o`/`O` only type `open `/`new ` into the command line, so there is no
  // second picker with its own prompt to keep in sync. filterCmd sees the URL
  // verb and lists live pages (console, `open` only) + history rows for the
  // argument; Enter takes the highlighted row, or the typed text when nothing
  // is highlighted. Tab moves the highlight (lib.js) — the list never vanishes
  // under a keystroke, and the line stays one thing you can backspace through.
  const URL_VERBS = new Set(["open", "new"]);
  let livePages = [];   // console role: jump targets inside this instance
  let historySeq = 0;   // filters await the SW; only the newest answer may land
  let historyTimer = 0; // the pending keystroke's query (see HISTORY_DEBOUNCE_MS)
  // One round trip per typing pause, not per keystroke. The daemon answers fast
  // enough that the wait is the bar's own: 60ms is under the gap between two
  // keys pressed at speed, so a word still collapses into one query, and a slow
  // typist sees the list land almost with the key. (It was 120ms when one query
  // cost the daemon 100ms+; the corpus scan is now a few tens of ms.)
  const HISTORY_DEBOUNCE_MS = 60;
  // Candidates to fetch: display depth x 3. The list scrolls, and the row being
  // scanned for often sits a few entries below the top — depth costs one bigger
  // response, not another round trip.
  const HISTORY_LIMIT = 30;

  // The list a keystroke paints must never be "whatever was there before": the
  // command names of a moment ago read as "the filter does not respond". So the
  // address line paints in three steps — cached rows for the longest matching
  // prefix (or an empty list) on the keystroke, the real answer when it lands,
  // and an error row only when there is nothing cached to stand in.
  const historyAnswers = new Map(); // query -> history rows, most recent last
  const HISTORY_ANSWER_CAP = 64;

  function rememberAnswer(query, rows) {
    historyAnswers.delete(query);
    historyAnswers.set(query, rows);
    if (historyAnswers.size > HISTORY_ANSWER_CAP) {
      historyAnswers.delete(historyAnswers.keys().next().value);
    }
  }

  function nearestAnswer(query) {
    for (let i = query.length; i > 0; i--) {
      const hit = historyAnswers.get(query.slice(0, i));
      if (hit) return hit;
    }
    return historyAnswers.get("") || null;
  }

  // ---- what the typed line means ---------------------------------------------
  // Enter takes items[0] (the bar resets the highlight on every keystroke), so
  // the first row IS the decision. It is the text you typed — an address to go
  // to, or a query to search — unless a row *starts* with those characters, in
  // which case that row is the decision and sits above it. The rule for
  // "address or query" is Chrome's, in the small: a scheme, or one token that
  // names a host (a dot, localhost, an IP, an explicit :port). Everything else
  // — any space, any bare word — searches.
  const SEARCH_FALLBACK = "https://www.google.com/search?q={q}";
  let searchTemplate = SEARCH_FALLBACK; // refreshed from config.kdl's browser { search }
  const refreshSearchTemplate = () => {
    MudraConfig.all()
      .then((c) => { if (c.browserSearch) searchTemplate = String(c.browserSearch); })
      .catch(() => {});
  };

  function looksLikeAddress(text) {
    const t = (text || "").trim();
    if (!t || /\s/.test(t)) return false;
    if (/^[a-z][a-z0-9+.-]*:/i.test(t)) return true; // http:, chrome:, mailto:, about:
    const head = t.split(/[/?#]/)[0].toLowerCase();
    if (head === "localhost") return true;
    if (/^\d{1,3}(\.\d{1,3}){3}(:\d+)?$/.test(head)) return true; // IPv4[:port]
    if (head.includes(":")) return true; // host:port (and [::1]:80)
    return /^[^\s.]+\.[^\s.]+$/.test(head); // one dot, both sides non-empty
  }

  function searchUrl(text) {
    const tpl = searchTemplate.includes("{q}") ? searchTemplate : searchTemplate + "{q}";
    return tpl.replace("{q}", encodeURIComponent((text || "").trim()));
  }

  // The row for the literal text: label is what you typed, desc says what Enter
  // will do with it. The value is the URL that will be opened either way — the
  // extension resolves it here, so mudrad never has to guess (its
  // `normalize_url` still serves callers that hand it raw text).
  function typedRow(text) {
    const t = (text || "").trim();
    if (!t) return null;
    return looksLikeAddress(t)
      ? { label: t, desc: "open", value: t, kind: "literal" }
      : { label: t, desc: "search", value: searchUrl(t), kind: "literal" };
  }

  // Order: the row that starts with what you typed (if any), then the typed text
  // itself, then everything else in the order it came back. `bare` is the url as
  // a person would type it — no scheme, no `www.` — so `xinminghui` matches
  // `www.xinminghui.com/` and not only the rows that happen to start with it.
  const bareAddr = (u) => String(u || "")
    .replace(/^[a-z][a-z0-9+.-]*:\/\//i, "")
    .replace(/^www\./i, "");
  function addressRows(typed, rows) {
    const q = typed ? typed.label.trim().toLowerCase() : "";
    const lead = q ? rows.find((r) => String(r.bare || "").toLowerCase().startsWith(q)) : null;
    const rest = lead ? rows.filter((r) => r !== lead) : rows;
    return [...(lead ? [lead] : []), ...(typed ? [typed] : []), ...rest];
  }

  async function filterAddress(verb, arg) {
    const mine = ++historySeq;
    clearTimeout(historyTimer);
    const s = (arg || "").toLowerCase();
    const typed = typedRow(arg);
    const pageC = verb === "open" && role === "console"
      ? livePages
          .filter((p) => !s || (p.title + " " + p.url + " " + p.ctx).toLowerCase().includes(s))
          .map((p) => ({
            label: `[${p.ctx}] ${p.title.slice(0, 60)}`, value: p.id, kind: "page",
            bare: bareAddr(p.url),
          }))
      : [];
    // Paint on the keystroke, but only rows that belong to THIS query: a
    // stale-prefix row under a longer query is a row Enter would take you to by
    // mistake. Re-typing a query you already ran (backspace, second look) is
    // instant; a new one shows its own first row (~100ms before the history
    // lands) instead of the wrong one.
    const cached = historyAnswers.get(s);
    if (cmdApi) cmdApi.setItems([...addressRows(typed, [...pageC, ...(cached || [])])]);
    const fire = async () => {
      const hr = await send({ type: "history", query: arg || "", limit: HISTORY_LIMIT });
      if (mine !== historySeq || !cmdApi) return; // a newer keystroke already asked
      if (hr.ok === false) {
        // The bridge blinked. Keep what is on screen — a stale list beats one
        // that empties itself while the user types — and say why only when the
        // typed row is all there is (Enter still does the reasonable thing,
        // and the verb's own error will say the rest).
        const stale = cached || nearestAnswer(s);
        const rows = addressRows(typed, [...pageC, ...(stale || [])]);
        if (stale) return cmdApi.setItems(rows);
        return cmdApi.setItems([
          ...rows,
          { label: `! ${hr.err || "history failed"}`, value: "", kind: "error" },
        ]);
      }
      const hist = (hr.candidates || [])
        .filter((h) => !livePages.some((p) => p.url === h.url)) // a live page wins over its history row
        .map((h) => ({
          label: h.url, desc: h.title, value: h.url, kind: "url",
          bare: bareAddr(h.url),
        }));
      rememberAnswer(s, hist);
      cmdApi.setItems([...addressRows(typed, [...pageC, ...hist])]);
    };
    // the bar's first state (an empty line) has no next keystroke coming: ask now
    if (!(arg || "").trim()) await fire();
    else historyTimer = setTimeout(fire, HISTORY_DEBOUNCE_MS);
  }

  // ---- clipboard -----------------------------------------------------------------
  // navigator.clipboard needs a focused document and a user gesture; a keydown
  // in the page is both. The textarea fallback covers documents where the async
  // API is refused (some chrome:// and file:// pages) — copying is one of the
  // few things that must not fail silently, because the user cannot tell a
  // successful copy from a broken one.
  async function copyText(text) {
    // Real key presses carry user activation, which is what the async API wants;
    // programmatic callers (tests, page scripts) have none, so the fallback is
    // not dead code.
    if (navigator.clipboard && navigator.clipboard.writeText) {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch { /* not focused / not activated / refused: try the legacy path */ }
    }
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.setAttribute("aria-hidden", "true");
    ta.style.cssText = "position:fixed;top:0;left:0;width:1px;height:1px;opacity:0;pointer-events:none";
    document.documentElement.appendChild(ta);
    ta.focus();
    ta.select();
    let ok = false;
    try { ok = document.execCommand("copy"); } catch { ok = false; }
    ta.remove();
    return ok;
  }

  async function yank(what) {
    const text = what === "title" ? document.title || "" : location.href;
    const ok = await copyText(text);
    const short = text.length > 60 ? text.slice(0, 57) + "…" : text;
    await flashBar(ok ? `copied ${what}: ${short}` : `copy failed: ${what}`);
  }

  // ---- fill-password: the guest reads the secret, the page types it ----------
  // Nothing here knows about Bitwarden: the page asks mudrad to fire
  // `mudra:fill_password` and a declared guest answers it (bw-fill → rbw). The
  // value crosses this script once and is never stored anywhere.
  const isShown = (el) => {
    const r = el.getBoundingClientRect();
    const st = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && st.visibility !== "hidden" && st.display !== "none";
  };
  // Every framework with a value tracker (React first among them) ignores a plain
  // `el.value = x`: the write has to go through the prototype's own setter, and
  // then announce itself the way a keystroke would.
  function setValueLikeTyping(el, value) {
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
    if (setter) setter.call(el, value);
    else el.value = value;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }
  function passwordField() {
    const fields = deepQueryAll('input[type="password"]').filter(isShown);
    // the focused one wins: a form can carry several (login + confirm)
    return fields.find((el) => el === document.activeElement) || fields[0] || null;
  }
  function usernameField(pw) {
    const inputs = deepQueryAll('input[type="text"], input[type="email"], input:not([type])').filter(isShown);
    if (!inputs.length) return null;
    // the closest text input BEFORE the password field: that is the login form's
    const before = inputs.filter((el) => pw.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING);
    return before[before.length - 1] || null;
  }
  async function fillPassword() {
    const pw = passwordField();
    if (!pw) return flashBar("no password field on this page");
    const user = usernameField(pw);
    // a filled-in username is the only disambiguator a keyboard has when the vault
    // holds several entries for one host
    const res = await send({ type: "fill_password", url: location.href, ctx, user_hint: (user && user.value) || "" },
      SLOW_CALL_TIMEOUT_MS);
    if (res.ok === false) return flashBar(res.err || "fill failed");
    const answer = res.answer || {};
    if (answer.ok === false) return flashBar(answer.err || "fill failed");
    if (!answer.password) return flashBar("no password in the answer");
    setValueLikeTyping(pw, answer.password);
    if (answer.user && user && !user.value) setValueLikeTyping(user, answer.user);
    pw.focus();
    const extra = answer.matched > 1 ? ` (${answer.matched} entries, took ${answer.user || "?"})` : "";
    flashBar(`filled ${answer.name || answer.user || "password"}${extra}`);
  }

  // ---- markdown export (`m`) ------------------------------------------------
  // The DOM only exists here, so the page does the conversion; mudrad owns the
  // directory, the filename and the frontmatter and never parses HTML. Rules
  // arrive per page from config.kdl (`extract_rules`): a content selector
  // chain, a drop list, and the image policy.
  const MD_SKIP = new Set(["SCRIPT","STYLE","NOSCRIPT","TEMPLATE","IFRAME","SVG","CANVAS","OBJECT","EMBED","INPUT","BUTTON","SELECT","TEXTAREA","AUDIO","VIDEO"]);
  const MD_BLOCK = new Set(["P","DIV","SECTION","ARTICLE","MAIN","HEADER","FOOTER","ASIDE","FIGURE","FIGCAPTION","H1","H2","H3","H4","H5","H6","UL","OL","LI","BLOCKQUOTE","PRE","TABLE","THEAD","TBODY","TR","TD","TH","HR","DL","DT","DD","ADDRESS","DETAILS","SUMMARY","FIELDSET","FORM"]);

  const mdStyle = (el) => { try { return getComputedStyle(el); } catch { return null; } };
  const mdShown = (el) => {
    if (el.hasAttribute("hidden") || el.getAttribute("aria-hidden") === "true") return false;
    const st = mdStyle(el);
    return !st || (st.display !== "none" && st.visibility !== "hidden");
  };
  const mdEsc = (s) => s.replace(/\\/g, "\\\\").replace(/`/g, "\\`").replace(/\[/g, "\\[").replace(/\]/g, "\\]");
  const mdSpace = (s) => s.replace(/\s+/g, " ");

  function mdUrl(raw) {
    const s = String(raw || "").trim();
    if (!s || /^(javascript|data|blob):/i.test(s)) return null;
    try { return new URL(s, document.baseURI).href; } catch { return null; }
  }

  function mdImage(el, st) {
    const cap = Number(st.rules.maxImages);
    if (st.rules.images === "drop" || (Number.isFinite(cap) && st.images >= cap)) return "";
    let raw = el.currentSrc || el.getAttribute("src") || "";
    // lazy-loaded pages park the real address in data-*; the src is a spacer
    if (!raw || /^(data|blob):/i.test(raw)) {
      raw = el.getAttribute("data-src") || el.getAttribute("data-original") || el.getAttribute("data-lazy-src") || "";
    }
    const src = mdUrl(raw);
    if (!src || !/^https?:/i.test(src)) return "";
    const nw = el.naturalWidth || 0;
    const nh = el.naturalHeight || 0;
    // an image that has not painted has no natural size — keep it rather than
    // guess; the size rules are for icons and tracking pixels, which do have one
    if ((nw && nw < Number(st.rules.minWidth || 0)) || (nh && nh < Number(st.rules.minHeight || 0))) return "";
    if (st.seen.has(src)) return "";
    st.seen.add(src);
    st.images += 1;
    const alt = mdSpace(el.getAttribute("alt") || "").replace(/[\[\]]/g, "");
    return `![${alt}](${src})`;
  }

  function mdInlineNode(el, st) {
    const tag = el.tagName;
    if (MD_SKIP.has(tag) || st.skip.has(el) || !mdShown(el)) return "";
    if (tag === "BR") return "  \n";
    if (tag === "IMG") return mdImage(el, st);
    if (tag === "UL" || tag === "OL") return ""; // lists belong to the block walker
    if (tag === "A") {
      const raw = el.getAttribute("href") || "";
      const text = mdInline(el, st).trim();
      if (!raw || raw.startsWith("#")) return text;
      const href = mdUrl(raw);
      // `links strip` is for pages whose links are noise in a document: the
      // words stay, the target goes.
      if (st.rules.links === "strip") return text;
      return href && /^(https?:|mailto:)/i.test(href) ? (text ? `[${text}](${href})` : "") : text;
    }
    if (tag === "CODE") return "`" + mdSpace(el.textContent).replace(/`/g, "'") + "`";
    if (tag === "STRONG" || tag === "B") {
      const t = mdInline(el, st).trim();
      return t ? `**${t}**` : "";
    }
    if (tag === "EM" || tag === "I") {
      const t = mdInline(el, st).trim();
      return t ? `*${t}*` : "";
    }
    if (tag === "DEL" || tag === "S") {
      const t = mdInline(el, st).trim();
      return t ? `~~${t}~~` : "";
    }
    // anything else (span, div inside a paragraph, p inside an li) flattens
    return mdInline(el, st);
  }

  function mdInline(node, st) {
    let out = "";
    for (const child of node.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) out += mdEsc(mdSpace(child.nodeValue));
      else if (child.nodeType === Node.ELEMENT_NODE) out += mdInlineNode(child, st);
    }
    return out;
  }

  function mdList(el, st, depth) {
    const ordered = el.tagName === "OL";
    let n = parseInt(el.getAttribute("start") || "1", 10);
    if (!Number.isFinite(n)) n = 1;
    const lines = [];
    for (const li of el.children) {
      if (li.tagName !== "LI" || st.skip.has(li) || !mdShown(li)) continue;
      const text = mdInline(li, st).trim();
      const subs = [...li.children].filter((c) => c.tagName === "UL" || c.tagName === "OL");
      if (text) lines.push("  ".repeat(depth) + (ordered ? `${n++}. ` : "- ") + text);
      for (const sub of subs) {
        if (st.skip.has(sub) || !mdShown(sub)) continue;
        lines.push(mdList(sub, st, text ? depth + 1 : depth));
      }
    }
    return lines.join("\n");
  }

  function mdTable(el, st) {
    const rows = [...el.querySelectorAll("tr")].filter((r) => mdShown(r) && !st.skip.has(r));
    if (!rows.length) return "";
    const cells = (r) => [...r.children]
      .filter((c) => c.tagName === "TD" || c.tagName === "TH")
      .map((c) => mdSpace(mdInline(c, st)).trim().replace(/\|/g, "\\|"));
    const head = cells(rows[0]);
    if (!head.length) return "";
    const lines = [`| ${head.join(" | ")} |`, `| ${head.map(() => "---").join(" | ")} |`];
    for (const r of rows.slice(1)) lines.push(`| ${cells(r).join(" | ")} |`);
    return lines.join("\n");
  }

  function mdBlocks(node, st) {
    const out = [];
    let buf = "";
    const flush = () => { const t = buf.trim(); if (t) out.push(t); buf = ""; };
    function walk(parent) {
      for (const child of parent.childNodes) {
        if (child.nodeType === Node.TEXT_NODE) { buf += mdEsc(mdSpace(child.nodeValue)); continue; }
        if (child.nodeType !== Node.ELEMENT_NODE) continue;
        const tag = child.tagName;
        if (MD_SKIP.has(tag) || st.skip.has(child) || !mdShown(child)) continue;
        if (tag === "BR") { flush(); continue; }
        if (tag === "IMG") { buf += mdImage(child, st); continue; }
        if (tag === "HR") { flush(); out.push("---"); continue; }
        if (/^H[1-6]$/.test(tag)) {
          flush();
          const t = mdInline(child, st).trim();
          if (t) out.push("#".repeat(Number(tag[1])) + " " + t);
          continue;
        }
        if (tag === "P") {
          flush();
          const t = mdInline(child, st).trim();
          if (t) out.push(t);
          continue;
        }
        if (tag === "UL" || tag === "OL") {
          flush();
          const t = mdList(child, st, 0);
          if (t) out.push(t);
          continue;
        }
        if (tag === "BLOCKQUOTE") {
          flush();
          const inner = mdBlocks(child, st).join("\n\n");
          if (inner) out.push(inner.split("\n").map((l) => "> " + l).join("\n"));
          continue;
        }
        if (tag === "PRE") {
          flush();
          const code = child.textContent.replace(/\n$/, "");
          if (!code.trim()) continue;
          const codeEl = child.querySelector("code");
          const cls = String((codeEl || child).className || "");
          const lang = (cls.match(/language-([\w-]+)/) || [])[1] || "";
          const fence = code.includes("```") ? "````" : "```";
          out.push(`${fence}${lang}\n${code}\n${fence}`);
          continue;
        }
        if (tag === "TABLE") {
          flush();
          const t = mdTable(child, st);
          if (t) out.push(t);
          continue;
        }
        if (MD_BLOCK.has(tag)) {
          flush();
          walk(child);
          continue;
        }
        buf += mdInlineNode(child, st);
      }
      flush();
    }
    walk(node);
    return out;
  }

  // What the page says about itself, for the frontmatter: only what a template
  // asks for is written, and only what the page actually declares — a guessed
  // author is worse than no author.
  function pageMeta() {
    const meta = (sel, attr) => {
      const el = document.querySelector(sel);
      if (!el) return "";
      return (attr ? el.getAttribute(attr) : el.textContent) || "";
    };
    return {
      author: (meta('meta[name="author"]', "content") || meta('meta[property="article:author"]', "content") ||
               meta("[rel=author]") || meta(".byline, .author") || "").trim(),
      published: (meta('meta[property="article:published_time"]', "content") ||
                  meta('meta[name="date"]', "content") || meta("time[datetime]", "datetime") || "").trim(),
      site: location.hostname,
    };
  }

  function pageAsMarkdown(rules) {
    const st = { rules: rules || {}, skip: new Set(), seen: new Set(), images: 0 };
    const chain = String(st.rules.content || "article, main, [role=main]");
    let root = null;
    for (const sel of chain.split(",").map((s) => s.trim()).filter(Boolean)) {
      try { const el = document.querySelector(sel); if (el) { root = el; break; } } catch { /* one bad selector does not stop the chain */ }
    }
    if (!root) root = document.querySelector("article, main, [role=main]") || document.body;
    for (const sel of String(st.rules.drop || "").split(",").map((s) => s.trim()).filter(Boolean)) {
      try { root.querySelectorAll(sel).forEach((el) => st.skip.add(el)); } catch { /* same */ }
    }
    let body = mdBlocks(root, st).join("\n\n").replace(/\n{3,}/g, "\n\n").trim() + "\n";
    // `h1 true`: the title becomes the document's first line. An article usually
    // states its own title somewhere in the body; this is for the pages that do
    // not, and it is the template's call, not a guess made here.
    if (st.rules.h1 && document.title) body = `# ${document.title.trim()}\n\n` + body;
    return { markdown: body, meta: pageMeta() };
  }

  async function exportMarkdown() {
    // the console is the UI, not a document; exporting it would save the panel
    if (isConsolePage()) return flashBar("the console page is not exported");
    const url = location.href;
    const r = await send({ type: "extract_rules", url });
    if (r && r.ok === false) return flashBar(r.err || "export rules failed");
    const got = pageAsMarkdown((r && r.rules) || {});
    const markdown = got.markdown;
    if (!markdown.trim()) return flashBar("nothing to export");
    const out = await send({
      type: "export_md", url, title: document.title || location.hostname,
      markdown, meta: got.meta,
    });
    if (out && out.ok === false) return flashBar(out.err || "export failed");
    return flashBar(`saved → ${(out && (out.display || out.path)) || "?"}`);
  }

  // ---- markdown pages (`file://*.md`): the reader ---------------------------
  // A page whose address ends in `.md` is a document mudra wrote. The browser shows it as one
  // <pre>; rendering it here keeps the reader in the same process and the same codebase as the
  // writer (docs/ideas/md-brief.md §5). The frontmatter at the top is where `M` finds the page
  // this came from — the body does not repeat the link, because a second copy is a place to
  // drift from.
  const isMarkdownPage = () =>
    location.protocol === "file:" && /\.md$/i.test(location.pathname);

  const mdHtmlEsc = (s) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

  // Inline. Code spans are lifted out first: whatever they hold is text, not markup.
  function mdInlineHtml(text) {
    const codes = [];
    let s = String(text).replace(/`([^`]+)`/g, (_m, code) => {
      codes.push(`<code>${mdHtmlEsc(code)}</code>`);
      return `\u0000${codes.length - 1}\u0000`;
    });
    s = mdHtmlEsc(s);
    s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (_m, alt, src) => `<img alt="${alt}" src="${src}">`);
    s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_m, label, href) => `<a href="${href}">${label}</a>`);
    s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[\s(])\*([^*\s][^*]*)\*/g, "$1<em>$2</em>");
    s = s.replace(/~~([^~]+)~~/g, "<s>$1</s>");
    s = s.replace(/&lt;(https?:[^&\s]+)&gt;/g, '<a href="$1">$1</a>');
    return s.replace(/\u0000(\d+)\u0000/g, (_m, i) => codes[Number(i)]);
  }

  // Blocks. The shapes are the ones the exporter writes, so a file round-trips into what the page
  // looked like: headings, fences, quotes, lists, GFM tables, rules, paragraphs.
  function mdBodyHtml(text) {
    const lines = String(text).replace(/\r\n?/g, "\n").split("\n");
    const html = [];
    let para = [];
    // A list is a stack of open shapes, one per indent: an item that goes deeper opens a child
    // list inside the item above it, and an item that comes back out closes them level by level.
    // Flat was not enough — the exporter writes nested lists, and a reader that flattens them
    // changes what the page said.
    let stack = []; // [{ indent, tag, items: [{ html, kids: [list] }] }]
    let fence = null; // { lang, body }
    const closePara = () => {
      if (para.length) { html.push(`<p>${mdInlineHtml(para.join(" "))}</p>`); para = []; }
    };
    const listHtml = (l) =>
      `<${l.tag}>${l.items.map((it) => `<li>${it.html}${it.kids.map(listHtml).join("")}</li>`).join("")}</${l.tag}>`;
    const closeList = () => {
      while (stack.length) {
        const done = stack.pop();
        if (stack.length) {
          const parent = stack[stack.length - 1];
          parent.items[parent.items.length - 1].kids.push(done);
        } else {
          html.push(listHtml(done));
        }
      }
    };
    const closeTo = (indent) => {
      while (stack.length && stack[stack.length - 1].indent > indent) {
        const done = stack.pop();
        const parent = stack[stack.length - 1];
        parent.items[parent.items.length - 1].kids.push(done);
      }
    };
    const cells = (row) =>
      row.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (fence) {
        if (/^```\s*$/.test(line)) {
          const cls = fence.lang ? ` class="language-${fence.lang}"` : "";
          html.push(`<pre><code${cls}>${mdHtmlEsc(fence.body.join("\n"))}</code></pre>`);
          fence = null;
        } else {
          fence.body.push(line);
        }
        continue;
      }
      const open = line.match(/^```(\S*)\s*$/);
      if (open) { closePara(); closeList(); fence = { lang: open[1], body: [] }; continue; }
      if (!line.trim()) { closePara(); closeList(); continue; }
      const head = line.match(/^(#{1,6})\s+(.*)$/);
      if (head) {
        closePara(); closeList();
        const l = head[1].length;
        html.push(`<h${l}>${mdInlineHtml(head[2])}</h${l}>`);
        continue;
      }
      if (/^\s*([-*_])\1{2,}\s*$/.test(line)) { closePara(); closeList(); html.push("<hr>"); continue; }
      const item = line.match(/^(\s*)([-*+]|\d+\.)\s+(.*)$/);
      if (item) {
        closePara();
        const indent = item[1].length;
        const tag = /\d/.test(item[2]) ? "ol" : "ul";
        closeTo(indent);
        const top = stack[stack.length - 1];
        // Same level and same shape: one more item. A different shape at the same level, or a
        // level that is not open yet, starts a list — the child of the item above when there is
        // one, so `  - a rung` lands inside the rung it belongs to.
        if (top && top.indent === indent && top.tag === tag) {
          top.items.push({ html: mdInlineHtml(item[3]), kids: [] });
        } else {
          if (top && top.indent === indent) {
            const done = stack.pop();
            if (stack.length) {
              const parent = stack[stack.length - 1];
              parent.items[parent.items.length - 1].kids.push(done);
            } else {
              html.push(listHtml(done));
            }
          }
          stack.push({ indent, tag, items: [{ html: mdInlineHtml(item[3]), kids: [] }] });
        }
        continue;
      }
      const quote = line.match(/^>\s?(.*)$/);
      if (quote) {
        closePara(); closeList();
        const body = [quote[1]];
        while (i + 1 < lines.length && /^>/.test(lines[i + 1])) body.push(lines[++i].replace(/^>\s?/, ""));
        html.push(`<blockquote>${mdBodyHtml(body.join("\n"))}</blockquote>`);
        continue;
      }
      if (/^\s*\|/.test(line) && i + 1 < lines.length && /^\s*\|[\s:|-]+\|\s*$/.test(lines[i + 1])) {
        closePara(); closeList();
        const th = cells(line).map((c) => `<th>${mdInlineHtml(c)}</th>`).join("");
        i += 1;
        const rows = [];
        while (i + 1 < lines.length && /^\s*\|/.test(lines[i + 1])) {
          rows.push(cells(lines[++i]).map((c) => `<td>${mdInlineHtml(c)}</td>`).join(""));
        }
        html.push(`<table><thead><tr>${th}</tr></thead><tbody>${rows.map((r) => `<tr>${r}</tr>`).join("")}</tbody></table>`);
        continue;
      }
      para.push(line.trim());
    }
    if (fence) html.push(`<pre><code>${mdHtmlEsc(fence.body.join("\n"))}</code></pre>`);
    closePara(); closeList();
    return html.join("\n");
  }

  // The head the exporter writes: `---`, `key: value`, `---`. Only `url` is read at runtime.
  function mdFrontmatter(text) {
    const m = String(text).match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?/);
    if (!m) return { meta: {}, body: text };
    const meta = {};
    for (const line of m[1].split(/\r?\n/)) {
      const kv = line.match(/^([A-Za-z_][\w-]*):\s*(.*)$/);
      if (!kv) continue;
      meta[kv[1].toLowerCase()] = kv[2].trim().replace(/^"(.*)"$/, "$1");
    }
    return { meta, body: String(text).slice(m[0].length) };
  }

  const MD_PAGE_CSS = `
    :root { color-scheme: light dark; }
    body { margin: 0; background: Canvas; color: CanvasText; }
    .mudra-md { max-width: 34em; margin: 0 auto; padding: 2.5em 1.25em 7em;
      font: 16px/1.66 system-ui, -apple-system, "Noto Sans CJK SC", sans-serif; }
    .mudra-md h1, .mudra-md h2, .mudra-md h3, .mudra-md h4 { line-height: 1.28; margin: 1.7em 0 .55em; }
    .mudra-md h1 { font-size: 1.62em; } .mudra-md h2 { font-size: 1.3em; } .mudra-md h3 { font-size: 1.1em; }
    .mudra-md p { margin: 0 0 1em; }
    .mudra-md img { max-width: 100%; height: auto; border-radius: 3px; }
    .mudra-md pre { overflow-x: auto; padding: .8em 1em; border-radius: 6px;
      background: color-mix(in oklab, CanvasText 8%, Canvas); }
    .mudra-md code { font: .9em/1.45 ui-monospace, "JetBrains Mono", monospace; }
    .mudra-md :not(pre) > code { padding: .12em .38em; border-radius: 4px;
      background: color-mix(in oklab, CanvasText 8%, Canvas); }
    .mudra-md blockquote { margin: 0 0 1em; padding-left: 1em; border-left: 3px solid color-mix(in oklab, CanvasText 25%, Canvas);
      color: color-mix(in oklab, CanvasText 74%, Canvas); }
    .mudra-md table { border-collapse: collapse; margin: 0 0 1em; }
    .mudra-md th, .mudra-md td { padding: .35em .6em; border: 1px solid color-mix(in oklab, CanvasText 20%, Canvas); }
    .mudra-md a { color: inherit; text-underline-offset: 2px;
      text-decoration-color: color-mix(in oklab, CanvasText 40%, Canvas); }
    .mudra-md hr { border: 0; border-top: 1px solid color-mix(in oklab, CanvasText 18%, Canvas); margin: 2em 0; }
  `;

  let mdSource = ""; // the page this document came from, as its frontmatter recorded it

  function renderMarkdownPage() {
    const raw = (document.body && (document.body.innerText || document.body.textContent)) || "";
    if (!raw.trim()) return;
    const { meta, body } = mdFrontmatter(raw);
    mdSource = meta.url || "";
    if (meta.title) document.title = meta.title;
    const style = document.createElement("style");
    style.textContent = MD_PAGE_CSS;
    document.head.append(style);
    // The first line the exporter writes is the headline it took from the page; the markdown
    // already carries it, so nothing is added on top.
    document.body.innerHTML = `<article class="mudra-md">${mdBodyHtml(body)}</article>`;
    document.documentElement.dataset.mudraMd = "1";
  }

  // `M` on a rendered document goes back to where it came from. Only a document that names a
  // source answers; anything else says so instead of guessing at a url.
  async function openMarkdownSource() {
    if (!mdSource) return flashBar("this document names no source");
    return openCurrent(mdSource);
  }

  // ---- key sequences ---------------------------------------------------------
  // A key that starts a sequence does nothing on its own: it opens a menu above
  // the status bar and waits seqTimeout ms for the second key. The menu is the
  // point — a sequence nobody can discover is a secret, not a binding.
  const SEQUENCES = {
    y: {
      desc: "yank",
      items: [
        { key: "y", desc: "copy page url", run: () => yank("url") },
        { key: "t", desc: "copy page title", run: () => yank("title") },
      ],
    },
  };

  // ---- commands ----
  // run(arg, opts): opts = {count} (numeric prefix), {newTab} (F variant)
  //
  // The layout keeps the hands on the home row: the vertical pair sits one key
  // right of WASD (w→e, s→d), and each axis is two keys rather than four — the
  // plain one moves a whole page, its shift form half a page. Around that:
  // `w`/`r` are the browser's back/forward, `s`/`S` the hints (the hand is
  // already there), `f` reload, `h j k l` vim's single-line moves.
  // `aliases` are a second key for the same verb (o/O are the mnemonic twins of
  // a/A, `d` the second key for a whole page); an explicit `keybindings` entry
  // always beats both.
  //
  // `group` is the ? panel's section, and the order inside a group is this
  // definition order — not the alphabet. The panel is a map of the keyboard: an
  // alphabetical list dissolves the one thing that makes a layout learnable,
  // that a cluster of keys belongs together (the esdf cluster does the moving:
  // on each axis the plain key is the half page and its shift form the whole
  // one — the small move is the one you repeat, so it gets the cheap key).
  const COMMANDS = {
    // direction
    halfPageUp:  { defaultKey: "e", group: "move", desc: "up half a page", run: (_a, o) => scrollHalfPage(-1, o) },
    pageUp:      { defaultKey: "E", group: "move", desc: "up a whole page", run: (_a, o) => scrollPage(-1, o) },
    halfPageDown:{ defaultKey: "d", group: "move", desc: "down half a page", run: (_a, o) => scrollHalfPage(1, o) },
    // A whole page keeps a share of the previous one (`scroll overlapPercent`,
    // default 20%), so paging never replaces all the context at once; the count
    // override is that share for one turn (`30 SPC` keeps 30%). `SPC` stays the
    // whole-page key it has always been — vimium's, and the one a thumb reaches
    // for.
    pageDown:    { defaultKey: " ", aliases: ["D"], group: "move", desc: "down a whole page (keeps the overlap)", run: (_a, o) => scrollPage(1, o) },
    back:        { defaultKey: "w", group: "move", desc: "history back", run: () => history.go(-1) },
    forward:     { defaultKey: "r", group: "move", desc: "history forward", run: () => history.go(1) },
    // lines
    scrollUp:    { defaultKey: "k", group: "lines", desc: "up one line", run: (_a, o) => scrollLines(-1, o) },
    scrollDown:  { defaultKey: "j", group: "lines", desc: "down one line", run: (_a, o) => scrollLines(1, o) },
    scrollLeft:  { defaultKey: "h", group: "lines", desc: "left one column", run: (_a, o) => scrollCols(-1, o) },
    scrollRight: { defaultKey: "l", group: "lines", desc: "right one column", run: (_a, o) => scrollCols(1, o) },
    scrollTop:   { defaultKey: "g", group: "lines", desc: "to the top (or <N>% of the page)", run: (_a, o) => scrollToPctOrTop(o) },
    scrollBottom:{ defaultKey: "G", group: "lines", desc: "to the bottom", run: () => scrollToBottom() },
    // links
    hint:    { defaultKey: "s", group: "links", desc: "link hints — open here", run: (_a, o) => startHints(false, o) },
    hintNew: { defaultKey: "S", group: "links", desc: "link hints — open as another page", run: (_a, o) => startHints(true, o) },
    // modes
    insert:  { defaultKey: "i", group: "mode", desc: "insert mode (focus input)", run: () => startInsert() },
    // page
    refresh: { defaultKey: "f", group: "page", desc: "reload the page", run: () => location.reload() },
    tag:     { defaultKey: "t", group: "page", desc: "tag this page", run: () => showTagPrompt() },
    pages:   { defaultKey: "P", group: "page", desc: "switch page (mudrad)", run: () => showPages() },
    fillPassword: { defaultKey: "b", group: "page", desc: "fill a password (bitwarden guest)", run: () => fillPassword() },
    // `m` is free (no other single key uses it); the command name is exportMd
    // because `mudra export` is already the history interchange.
    exportMd: { defaultKey: "m", group: "page", desc: "export this page as markdown", run: () => exportMarkdown() },
    // `M` is the way back: a rendered markdown page carries its source url in the frontmatter,
    // and this key opens it. On any other page there is no source to name, and it says so.
    openSource: { defaultKey: "M", group: "page", desc: "open the page this markdown came from", run: () => openMarkdownSource() },
    // the tab cluster: x/c walk the ring `P` lists, z closes. Close used to be
    // `x`; it moved off the walk because the walk is the thing done repeatedly,
    // and the destructor is the one that should cost a deliberate reach.
    prevPage: { defaultKey: "x", group: "page", desc: "previous page", run: () => hopPage(-1) },
    nextPage: { defaultKey: "c", group: "page", desc: "next page", run: () => hopPage(1) },
    q:       { defaultKey: "z", group: "page", desc: "close this page (also :q)", run: () => closeSelf() },
    // address — both verbs have two entry points: the key types the verb into
    // the line (`a` ≡ `:open `, which is why completion and the key share one
    // surface), and pickCmd fires the verb once the line carries an address.
    open:    { defaultKey: "a", aliases: ["o"], group: "address", desc: "open a url, search, or filter history",
               run: (arg) => (arg.trim() ? openCurrent((typedRow(arg) || {}).value || arg) : enterCommand("open ")) },
    new:     { defaultKey: "A", aliases: ["O"], group: "address", desc: "open a url or search as another page",
               run: (arg) => (arg.trim() ? openNew((typedRow(arg) || {}).value || arg) : enterCommand("new ")) },
    // command
    set:     { defaultKey: null, group: "command", desc: ":set <key> <value> (e.g. set scrollStepLines 5)", run: (arg) => runSet(arg) },
    // "the key does nothing" has to be expressible: a machine that moves the
    // whole cluster off the built-in keys leaves holes, and an unmentioned hole
    // refills with the built-in default the next time the map is built (that is
    // how `w` would keep hinting after hints moved to `s`).
    none:    { defaultKey: null, group: "other", desc: "nothing — this key is out of the map", run: () => {} },
  };

  // The ? panel's sections, in reading order. A command with a group nobody
  // listed still shows up (under "other"): a hidden binding is indistinguishable
  // from a broken one.
  const KEYMAP_GROUPS = ["move", "lines", "links", "mode", "page", "address", "command", "other"];

  // ---- :set <key> <value>: writes chrome.storage.local (extension-local config, not mudrad global) ----
  // keybindings is special-cased: set keybindings.j=scrollDown form (dot notation targets a subkey).
  async function runSet(arg) {
    // Three forms: bare = show config; "key value" or "key=value" (keybindings.u=pageUp is often a single token)
    arg = (arg || "").trim();
    if (!arg) {
      const cfg = await MudraConfig.all();
      const lines = Object.entries(cfg)
        .filter(([k]) => MudraConfig.defaults[k] !== undefined)
        .map(([k, v]) => `${k} = ${JSON.stringify(v)}`);
      return flashBar(lines.join("  ") || "no config");
    }
    const m = arg.match(/^(\S+?)(?:\s+|=)(.+)$/);
    if (!m) return flashBar(`usage: set <key> <value> | set keybindings.<key>=<cmd>`);
    const [, key, raw] = m;
    if (key.startsWith("keybindings.")) {
      const k = key.slice("keybindings.".length);
      const cfg = await MudraConfig.all();
      const kb = { ...(cfg.keybindings || {}) };
      if (raw === "-" || raw === "off") delete kb[k]; else kb[k] = raw;
      await MudraConfig.set({ keybindings: kb });
      return flashBar(`${k} -> ${kb[k] || "unbound"}`);
    }
    if (!(key in MudraConfig.defaults)) return flashBar(`unknown key: ${key}`);
    if (raw === "-") {
      await MudraConfig.unpin(key);
      return flashBar(`${key} -> config file`);
    }
    let val;
    try { val = JSON.parse(raw); } catch { val = raw; } // auto-type numbers/booleans/strings
    await MudraConfig.set({ [key]: val });
    return flashBar(`${key} = ${JSON.stringify(val)}`);
  }

  // Command names earlier builds shipped. A stored keybinding that still names
  // one keeps working: a rename is our business, not the user's, and silently
  // dropping the name turns a bound key into a dead key — that is exactly how
  // `f` stopped opening hints after `hints` became `hint`, with nothing on
  // screen to say why.
  const RENAMED = {
    hints: "hint",
    hintnew: "hintNew",
    hintsnew: "hintNew",
    scrollPageUp: "pageUp",
    scrollPageDown: "pageDown",
    scrollToTop: "scrollTop",
    scrollToBottom: "scrollBottom",
    openNew: "new",
  };

  // key -> command, built from one config read: explicit bindings win over
  // `defaultKey` and aliases. The old shape scanned COMMANDS for the first key
  // mapped to each name, so a command bound to two keys only ever answered on
  // one of them; a map has no such order dependence.
  // A KDL binding names its key as a node name, and a bare space cannot be one:
  // `space` is how a config says it, keydown carries `" "`.
  const KEY_NAMES = { space: " " };

  function keyMap(cfg) {
    const out = {};
    const unknown = [];
    for (const [k, raw] of Object.entries(cfg.keybindings || {})) {
      const name = RENAMED[raw] || raw;
      const key = KEY_NAMES[k] || k;
      // keybindings map one key to one command; a multi-character key here was
      // never dispatched (sequences live in SEQUENCES), so report it instead of
      // parking it in the map where no keydown can ever match it
      if (key.length !== 1) { unknown.push(`${k}→${raw}`); continue; }
      if (!COMMANDS[name]) { unknown.push(`${k}→${raw}`); continue; }
      out[key] = name;
    }
    for (const [name, def] of Object.entries(COMMANDS)) {
      if (def.defaultKey && !out[def.defaultKey]) out[def.defaultKey] = name;
    }
    for (const [name, def] of Object.entries(COMMANDS)) {
      for (const a of def.aliases || []) if (!out[a]) out[a] = name;
    }
    return { keys: out, unknown };
  }

  // The map is resolved once and kept in memory, because `keydown` cannot wait:
  // an `await` inside the handler ends the task, and the browser decides the
  // event's default action when dispatch does — so a key whose command was
  // looked up asynchronously BOTH ran the command and kept its native meaning.
  // That is what made paging skip: `SPC` scrolled the page natively (chromium's
  // own screenful) and then ran pageDown, landing 1966px away on a 1091px
  // viewport where the intended step was 1011 (viewport − 5 lines of overlap).
  // Every key with a native default (space, tab, arrows) had the same shadow.
  let keyIndex = null; // e.key -> command name
  let config = null;   // the last config read; the marker's colour comes from here
  async function rebuildKeyIndex() {
    const cfg = await MudraConfig.all();
    config = cfg;
    const { keys, unknown } = keyMap(cfg);
    keyIndex = keys;
    return unknown;
  }
  // The config is the daemon's; the service worker is its single holder (a content
  // script cannot open a socket to 127.0.0.1 from an https page). A console write
  // arrives here as one message carrying ONLY the keys it moved: apply those,
  // rewrite the CSS variables, repaint — no reload, no re-read.
  try {
    chrome.runtime.onMessage.addListener((msg) => {
      if (!msg || msg.type !== "config" || !msg.patch) return;
      const cfg = MudraConfig.patch(msg.patch);
      if (!cfg) return;
      MudraStyle.apply(cfg);
      rebuildKeyIndex();
      MudraBar.restyle?.();
      MudraConfig.all().then((c) => MudraProgress.restyle?.(c)).catch(() => {});
    });
  } catch { /* no runtime */ }

  // Say it once, at boot, when a stored binding names nothing we have: the key
  // is dead, and a bar that never mentions it reads as "the feature is gone".
  let warnedBindings = false;
  async function loadKeyIndex() {
    const unknown = await rebuildKeyIndex();
    if (warnedBindings || !unknown.length) return;
    warnedBindings = true;
    await flashBar(`unbound key: ${unknown.join(" ")} (see ? for the map)`);
  }

  // ---- scrolling implementation ----
  // All of these move scrollTarget(), not the window: on a WebUI page the
  // window does not scroll at all (see scrollTarget above).
  const lineHeight = () => parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  async function scrollLines(dir, o) {
    const cfg = await MudraConfig.all();
    scrollTarget().scrollTop += dir * (o.count || cfg.scrollStepLines) * lineHeight();
    await refreshBar();
  }
  async function scrollCols(dir, o) {
    const cfg = await MudraConfig.all();
    const t = scrollTarget();
    t.scrollLeft += dir * (o.count || cfg.scrollStepLines) * lineHeight();
    await refreshBar();
  }
  // Half a viewport, so the transition area is exactly half by construction:
  // `pageOverlapPercent` exists to keep a whole-page turn from replacing all
  // the context at once, and moving half already leaves half behind.
  // A count multiplies halves (`3e` = one and a half screens).
  async function scrollHalfPage(dir, o) {
    const t = scrollTarget();
    const before = t.scrollTop;
    t.scrollTop += dir * (o.count || 1) * ((t.clientHeight || innerHeight) / 2);
    markBoundary(dir, t, before);
    await refreshBar();
  }
  async function scrollPage(dir, o) {
    const cfg = await MudraConfig.all();
    const t = scrollTarget();
    const h = t.clientHeight || innerHeight;
    // The transition area is a share of the viewport, not a line count: a fixed
    // line count is a different fraction at every type size and window size,
    // while the share is the one quantity that means the same thing everywhere.
    // The count prefix overrides the share for one turn (`30 SPC` keeps 30%);
    // 0 is a plain screenful, and the clamp keeps a step from collapsing.
    const pct = o.count != null ? o.count : cfg.pageOverlapPercent;
    const overlap = Math.max(0, Math.min(95, pct)) / 100;
    const before = t.scrollTop;
    t.scrollTop += dir * h * (1 - overlap);
    markBoundary(dir, t, before);
    await refreshBar();
  }

  // ---- the page break -------------------------------------------------------
  // Paging deliberately keeps a share of the previous screen, which puts
  // the old view's edge INSIDE the new one — and nothing on screen says where it
  // is, so the eye cannot tell "this much is new" from "nothing moved". A band
  // says it: one hard edge at the old boundary, a gradient falling away on the
  // old view's side, so the line reads as an edge without covering what it marks.
  // It fades once the eye has caught up — a marker you have to dismiss becomes
  // furniture.
  //
  // The position is measured, not assumed: `before` and the scroll position after
  // mean the marker still lands right when the scroll was clamped at an end (and
  // then it is simply off screen, so we draw nothing).
  const MARK_HOLD_MS = 700;
  const MARK_FADE_MS = 420;
  // One line, no more: the marker answers "where did the old screen end", and a
  // line of gradient under its hard edge answers it. A taller wash becomes a
  // tint over the text it is meant to leave alone — a 160px band on a half-page
  // scroll read as a shadow lying across the middle of the page (measured).
  const MARK_LINES = 1;
  let markTimer = null;
  function markBoundary(dir, t, before) {
    const h = t.clientHeight || innerHeight;
    const after = t.scrollTop;
    if (Math.abs(after - before) < 4) return; // nothing moved: no boundary was crossed
    // the old view's bottom edge when we went down, its top edge when we went up
    const line = dir > 0 ? before + h - after : before - after;
    if (line < 4 || line > h - 4) return; // the edge is off screen (clamped at an end)
    // A document scroller's own rect sits at -scrollY (the root box scrolls with
    // the content), so the viewport is the box there; an inner scroller is
    // measured where it actually sits.
    const doc = t === (document.scrollingElement || document.documentElement);
    const box = doc
      ? { left: 0, top: 0, width: innerWidth, height: innerHeight }
      : t.getBoundingClientRect();
    // The gradient falls on the side the NEW content came from, so the band reads
    // as a comet tail: the hard edge is where the old screen stopped, the tail
    // points the way the page moved. It used to sit on the old side to keep new
    // text uncovered; at one line tall there is nothing left to cover, and the
    // direction is worth more than the two pixels it borrows.
    const band = Math.min(lineHeight() * MARK_LINES, dir > 0 ? h - line : line);
    const top = dir > 0 ? line : line - band;
    // The hue is `scroll markColor` (amber by default): a pale paper tint is
    // exactly what disappears on a warm page, so the line starts one step darker
    // than the paper it sits on and the reader tunes it per site.
    // Alpha stays ours — the two levels are what make the line read as an edge
    // while the fill stays see-through.
    const [r, g, b] = MudraConfig.parseColor(config?.pageBreakColor || "oklch(0.725 0.143 77.7)") || [128, 128, 128];
    const hue = `${r},${g},${b}`;
    const fade = dir > 0 ? "to bottom" : "to top";
    const grad = `linear-gradient(${fade}, rgba(${hue},.85) 0 1px, rgba(${hue},.3) 1px, rgba(${hue},0) 100%)`;
    document.getElementById("mudra-pagebreak")?.remove();
    clearTimeout(markTimer);
    const mark = document.createElement("div");
    mark.id = "mudra-pagebreak";
    Object.assign(mark.style, {
      position: "fixed",
      left: `${box.left}px`,
      top: `${box.top + top}px`,
      width: `${box.width}px`,
      height: `${band}px`,
      background: grad,
      opacity: "1",
      transition: `opacity ${MARK_FADE_MS}ms ease-out`,
      pointerEvents: "none",
      zIndex: "2147483000", // above the page, below hints and the bar
    });
    document.documentElement.appendChild(mark);
    markTimer = setTimeout(() => {
      mark.style.opacity = "0";
      setTimeout(() => mark.remove(), MARK_FADE_MS + 60);
    }, MARK_HOLD_MS);
  }
  // Numeric prefix + g: with a prefix jump to a percentage (30g -> 30%), without it back to top
  async function scrollToPctOrTop(o) {
    const t = scrollTarget();
    if (o.count != null) {
      const h = t.scrollHeight - (t.clientHeight || innerHeight);
      t.scrollTop = Math.min(h, h * o.count / 100);
    } else t.scrollTop = 0;
    await refreshBar();
  }
  async function scrollToBottom() {
    const t = scrollTarget();
    t.scrollTop = t.scrollHeight;
    await refreshBar();
  }

  // ---- command mode (enter with :; the centred panel holds the line and the candidate list) ----
  function filterCmd(q) {
    if (!cmdApi) return;
    // A stray leading colon is tolerated (the line has no ":" marker any more,
    // but the habit is older than the panel): strip it before parsing.
    const text = (q || "").replace(/^:/, "");
    const [name, ...rest] = text.split(/\s+/);
    const arg = rest.join(" ");
    // A URL verb with the separator typed is an address line: list the places
    // it can take you, not command names.
    if (URL_VERBS.has(name) && text.includes(" ")) return filterAddress(name, arg);
    historySeq++; // an address filter may still be in flight; it must not repaint this list
    // Command names are camelCase (`fillPassword`); the line also matches their
    // kebab spelling (`fill-password`) — a command line is typed, and an inner
    // capital costs a shift mid-word.
    const items = Object.entries(COMMANDS)
      .filter(([n]) => !name || n.startsWith(name) || kebab(n).startsWith(name))
      .map(([n, c]) => ({ label: n, desc: c.desc, value: n }));
    cmdApi.setItems(items);
  }

  const kebab = (n) => n.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

  async function pickCmd(cand, raw, api, reason) {
    const q = (raw || "").replace(/^:/, "").trim();
    const [name, ...rest] = q.split(/\s+/);
    const arg = rest.join(" ");
    cmdApi = null;
    await setMode("normal");
    if (reason === "cancel") return; // Esc never fires the typed text (that was a bug once)
    if (cand && cand.kind === "error") return; // the row is a diagnosis, not a target
    if (cand && cand.kind === "page") {
      const res = await send({ type: "focus_page", page_id: cand.value });
      return flashBar(res.ok === false ? (res.err || "focus failed") : "switched");
    }
    if (URL_VERBS.has(name)) {
      // items[0] is the decision (see `addressRows`): the row that starts with
      // what you typed, or the typed text itself resolved to an address or a
      // search. Anything else highlighted that is not a url row still means
      // "the text I typed" — the fallback is never the first history hit.
      const picked = cand && (cand.kind === "url" || cand.kind === "literal") ? cand.value : "";
      const url = picked || (typedRow(arg) || {}).value || "";
      if (!url) return enterCommand(`${name} `);
      return name === "new" ? openNew(url) : openCurrent(url);
    }
    if (!cand) return; // empty line, nothing highlighted
    const c = COMMANDS[cand.value] || COMMANDS[name];
    if (!c) return flashBar(`no such command: ${name}`);
    if (!c.run.length && rest.length) return flashBar(`${cand.value} takes no argument`);
    await c.run(cand.value === name ? arg : "", {});
    // No blanket refreshBar here: it would clobber the command's own flashBar message (e.g. the :set config echo).
    // Commands that need a refresh (scroll etc.) call it internally already.
  }

  const enterCommand = async (initial) => {
    setMode("command");
    // The search template is read when the line opens, not per keystroke: it is
    // needed synchronously to label the typed row, and a `:set browserSearch`
    // lands on the next open (the file is the source of truth, see sw.js).
    refreshSearchTemplate();
    // Backspace on an empty line leaves command mode: without a hook the key
    // was dead, and a dead Backspace reads as "the space won't delete".
    cmdApi = await MudraBar.openCommand(filterCmd, pickCmd, () => {
      const api = cmdApi;
      cmdApi = null;
      api?.close();
      setMode("normal");
    });
    if (initial) cmdApi.setValue(initial);
    else filterCmd("");
    // Live pages are console-role jump targets for `open`; they ride in the
    // background so the first keystrokes are never swallowed by a round trip.
    if (role === "console") send({ type: "pages" }).then((r) => {
      if (r.ok === false || !cmdApi) return;
      livePages = r.pages || [];
      const now = (cmdApi.value() || "").split(/\s+/)[0];
      if (URL_VERBS.has(now)) filterCmd(cmdApi.value());
    }).catch(() => {});
  };

  // ---- hops: the ring is what `P` lists, walked from this tab ----
  // The daemon resolves "where am I" from this tab, so a hop works on the page
  // the key was pressed in, and succeeds or fails on facts rather than on which
  // window the WM believes is focused. A hop that lands somewhere is silent: the
  // window coming forward is the feedback.
  async function hopPage(step) {
    const r = await send({ type: "hop_page", step, url: location.href });
    if (r.ok === false) return flashBar(r.err || "no other page");
    return undefined;
  }

  // ---- pages command: mudrad page list -> candidate filtering -> focus_page ----
  async function showPages() {
    const r = await send({ type: "pages" });
    if (r.ok === false) return flashBar(r.err || "pages failed");
    const pages = r.pages || [];
    setMode("command");
    cmdApi = await MudraBar.openCommand(
      (q, api) => {
        const s = (q || "").toLowerCase();
        api.setItems(pages
          .filter((p) => !s || (p.title + " " + p.url + " " + p.ctx).toLowerCase().includes(s))
          .map((p) => ({ label: `[${p.ctx}] ${p.title.slice(0, 60)}`, value: p.id })));
      },
      async (cand, _raw, api) => {
        cmdApi = null; await setMode("normal");
        if (!cand) return;
        const res = await send({ type: "focus_page", page_id: cand.value });
        await flashBar(res.ok === false ? (res.err || "focus failed") : "switched");
      }
    );
    // initial list
    cmdApi.setItems(pages.map((p) => ({ label: `[${p.ctx}] ${p.title.slice(0, 60)}`, value: p.id })));
  }

  // ---- hints (links / clickable elements) ----
  const HINT_ATTR = "data-mudra-hint";
  // What the platform says is interactive.
  const EXPLICIT = "a[href], button, input[type=submit], input[type=button], [role=button], [onclick]";

  const onScreen = (el) => {
    const r = el.getBoundingClientRect();
    const st = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && st.visibility !== "hidden" &&
           st.display !== "none" && r.bottom > 0 && r.top < innerHeight;
  };

  // …and what the web actually is: a styled `div` with `cursor: pointer` and a
  // click handler is a button in everything but name, and the modern console is
  // nothing but those (Aliyun's whole admin UI — measured on its dashboard: 433
  // anchors, and every tile you mean to click is a div). A hint set that only
  // reads the explicit list hints the links and none of the targets.
  //
  // Shadow roots included, for both passes: WebUI pages put their controls in
  // there, where querySelectorAll on the document sees none of them.
  const clickable = () => {
    const out = deepQueryAll(EXPLICIT).filter(onScreen);
    const seen = new Set(out);
    const pointer = [];
    for (const el of deepQueryAll("*")) {
      if (seen.has(el) || !onScreen(el) || getComputedStyle(el).cursor !== "pointer") continue;
      pointer.push(el);
    }
    const inPointer = new Set(pointer);
    for (const el of pointer) {
      // outermost of a pointer chain only: the span inside the tile is the same
      // target as the tile, and two labels on one click is a coin flip
      if (el.parentElement && inPointer.has(el.parentElement)) continue;
      // a wrapper holding a real control is not the target — the control is
      if (el.querySelector(EXPLICIT)) continue;
      // an icon with no text counts only when something says what it is
      if (!(el.innerText || "").trim() && !el.getAttribute("aria-label") && !el.title) continue;
      out.push(el);
    }
    return out;
  };

  // The label's glass, in one place so the two hint painters (page links and form
  // fields) cannot drift: tint from `hintBg` at `hintOpacity`, frost at
  // `hintBlur` — its own radius, because a label sits on page text and wants a
  // tighter blur than a status strip — and a ring in `hintBorderColor` at
  // `hintBorderWidth`. Without the ring a translucent label on a similarly lit
  // page has no edge to read; with width 0 there is no ring at all, which is a
  // choice someone is allowed to make.
  //
  // Every value is a token, not a number read at draw time: `s` paints labels
  // once, so a literal here meant a theme change only reached the labels after
  // they were dismissed and drawn again. The token sheet is rewritten on every
  // push, which repaints what is already on screen.
  const HINT_GLASS = [
    "color:var(--mudra-hint-fg)",
    "background:var(--mudra-hint-bg)",
    "-webkit-backdrop-filter:var(--mudra-hint-frost)",
    "backdrop-filter:var(--mudra-hint-frost)",
    "box-shadow:var(--mudra-hint-ring)",
    // the label's case, from `hint.textUpper`; a token so a push repaints labels
    // already on screen
    "text-transform:var(--mudra-hint-tt,none)",
  ];

  // Letter sequences: hintChars pool + short codes first (initials bias toward the pool head, the one-hand zone)
  function hintStrings(n, chars) {
    const out = [];
    let len = 1;
    while (out.length < n) {
      const total = Math.pow(chars.length, len);
      for (let i = 0; i < total && out.length < n; i++) {
        let s = "", x = i;
        for (let j = 0; j < len; j++) { s = chars[x % chars.length] + s; x = Math.floor(x / chars.length); }
        out.push(s);
      }
      len++;
    }
    return out;
  }

  // vimium-style hints: char-by-char prefix filtering; a unique match activates immediately
  async function startHints(newWindow) {
    const c = await MudraConfig.all();
    const els = clickable();
    if (!els.length) return flashBar("no clickable elements");
    const seqs = hintStrings(els.length, c.hintChars.split(""));
    const overlay = document.createElement("div");
    overlay.id = "mudra-hints";
    overlay.style.cssText = "position:absolute;top:0;left:0;z-index:2147483646;pointer-events:none";
    const nodes = els.map((el, i) => {
      const r = el.getBoundingClientRect();
      const d = document.createElement("span");
      d.textContent = seqs[i];
      d.setAttribute(HINT_ATTR, seqs[i]);
      d.style.cssText = [
        // centred on the element: the half-extent shift comes from the span's
        // own box, so no text measuring is needed
        "position:fixed",
        `left:${Math.max(0, r.left + r.width / 2)}px`, `top:${Math.max(0, r.top + r.height / 2)}px`,
        "transform:translate(-50%,-50%)",
        "font:var(--mudra-hint-font) monospace",
        // Frosted glass, not a solid chip; the ring, the tint and the blur are
        // `HINT_GLASS` so the form-field labels get the same glass.
        ...HINT_GLASS,
        "padding:0 2px", "border-radius:3px", "white-space:pre",
      ].join(";");
      overlay.appendChild(d);
      return { el, seq: seqs[i], span: d };
    });
    document.documentElement.appendChild(overlay);
    hintSession = { overlay, nodes, typed: "", newWindow: !!newWindow, chars: c.hintChars };
    // `W` is the same hint state machine with a different verb; the bar must
    // say so, otherwise the two keys are indistinguishable until you click.
    setMode("hint", newWindow ? "hintnew" : "hint");
  }

  function hintFilter(key) {
    if (!hintSession) return;
    const { nodes } = hintSession;
    if (key === "Backspace") hintSession.typed = hintSession.typed.slice(0, -1);
    // Membership in the configured pool, not [a-z]: the pool is user text and
    // may hold punctuation (default has ";"), and any letter it assigns must be
    // typeable — a rejection here reads as a dead key on the 10th hint.
    else if (key.length === 1 && hintSession.chars.includes(key)) hintSession.typed += key;
    else return;
    const typed = hintSession.typed;
    const matches = nodes.filter((n) => n.seq.startsWith(typed));
    if (typed && matches.length === 1 && matches[0].seq === typed) {
      return activate(matches[0].el, hintSession.newWindow); // unique full match -> activate
    }
    if (matches.length === 0) return hideHints(); // all filtered out -> exit
    for (const n of nodes) {
      const on = n.seq.startsWith(typed);
      n.span.style.display = on ? "" : "none";
      // highlight the already-typed portion
      n.span.textContent = on ? n.seq : n.seq;
    }
  }

  // ---- clicks that mean "not here" ----
  // Shift+click, ctrl/cmd+click and middle-click all say the same thing: this
  // page, somewhere else. In a mode where every page is its own --app window,
  // Chromium answers shift+click with a PLAIN window — tab strip, no bar, no
  // keys, and the visit never reaches mudra — and answers the other two with a
  // tab whose strip the app window does not draw (a page you cannot get to).
  // Both are outside the mode, so they go to the `new` verb instead: same
  // window shape as everything else, and the daemon records the visit.
  // Console links are decisions about windows, never a request for another one:
  // every gesture is cancelled, and a middle click is turned into the panel's own
  // click (which jumps). Nothing here may reach `elsewhere` below.
  //
  // The listeners are installed unconditionally and ask `isConsolePage()` per
  // event: at document_start the role is not known yet (the daemon answers it
  // later) and `<meta name=mudra-console>` is not parsed yet either, so a guard
  // that decided at install time never armed on the one page that needs it —
  // a middle click then opened a tab in the console's own window.
  for (const type of ["click", "auxclick", "mousedown", "mouseup"]) {
    document.addEventListener(
      type,
      (e) => {
        if (!isConsolePage()) return;
        // the mouse events are only here for the middle button: chromium starts
        // its "open in a new tab" at mousedown, so cancelling `auxclick` alone
        // still leaves a tab behind (measured)
        if ((e.type === "mousedown" || e.type === "mouseup") && e.button !== 1) return;
        const t = e.target instanceof Element ? e.target : e.target?.parentElement;
        const a = t?.closest?.("a[href]");
        if (!a) return;
        e.preventDefault(); // no tab, no window, no navigation — whatever the button
        if (e.type === "auxclick") {
          e.stopPropagation();
          a.click(); // middle click = the same jump a left click makes
        }
      },
      true,
    );
  }
  const elsewhere = (e) => {
    // The page's own programmatic clicks (routers dispatch synthetic ones) must
    // keep their default: only a human's gesture is ours to redirect.
    if (isConsolePage()) return null; // the guard above already cancelled these
    if (!e.isTrusted) return null;
    const t = e.target instanceof Element ? e.target : e.target?.parentElement;
    const a = t?.closest?.("a[href]");
    if (!a || a.hasAttribute("download")) return null;
    const modifier = e.button === 1 || (e.button === 0 && (e.shiftKey || e.ctrlKey || e.metaKey));
    // …and `target=_blank` on a plain click: the page asked for another tab, and
    // this window has no tab strip to put it in (Aliyun's console is all such
    // links). Downloads and _self are left alone.
    const blank = e.button === 0 && !!a.target && a.target !== "_self";
    if (!modifier && !blank) return null;
    return /^https?:/i.test(a.href) ? a.href : null;
  };
  // A click while hints are up means THAT hint. The labels are
  // `pointer-events:none`, so the click lands on the page element underneath —
  // and without this branch the element's own `target=_blank` won the argument:
  // clicking a hint opened a new window where the bar said "hint" (open here),
  // and `s` and `S` became indistinguishable to the hand.
  const hinted = (e) => {
    if (!hintSession) return null;
    const t = e.target instanceof Element ? e.target : e.target?.parentElement;
    if (!t) return null;
    return hintSession.nodes.find((n) => n.el === t || n.el.contains(t)) || null;
  };
  for (const type of ["click", "auxclick"]) {
    document.addEventListener(
      type,
      (e) => {
        if (e.defaultPrevented) return;
        const node = hinted(e);
        if (node) {
          // only the primary button is the hint; middle/right keep their own
          // meanings (and `elsewhere` below still forks modified clicks)
          if (e.button !== 0) return;
          const fresh = hintSession.newWindow;
          e.preventDefault();
          e.stopPropagation();
          activate(node.el, fresh); // same verb the letters would have run
          return;
        }
        const href = elsewhere(e);
        if (!href) return;
        e.preventDefault();
        e.stopPropagation();
        send({ type: "new", url: href, from: location.href, ctx });
      },
      true, // capture: the page's own handlers must not resurrect the default
    );
  }

  function activate(el, newWindow) {
    hideHints();
    const a = el.closest("a");
    const href = a?.href;
    const samePageAnchor = !!href && !!a.hash &&
      a.pathname === location.pathname && a.search === location.search;
    if (samePageAnchor && !newWindow) {
      location.hash = a.hash; // same-page anchor jump in place, no new page
    } else if (href && /^https?:/.test(href)) {
      // f = open (this page navigates in place), F = new (a separate --app window)
      if (newWindow) send({ type: "new", url: href, from: location.href, ctx });
      else openCurrent(href);
    } else {
      el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    }
  }

  function hideHints() {
    document.getElementById("mudra-hints")?.remove();
    hintSession = null;
    setMode("normal");
  }

  // ---- insert mode: auto-focus the input; with multiple inputs, pick via hints ----
  async function startInsert() {
    const inputs = deepQueryAll("input:not([type=hidden]):not([type=submit]):not([type=button]), textarea, [contenteditable=true], [contenteditable=plaintext-only]")
      .filter((el) => {
        const r = el.getBoundingClientRect();
        const st = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && st.visibility !== "hidden" && st.display !== "none";
      });
    if (inputs.length === 0) return flashBar("no input on page");
    if (inputs.length === 1) return enterInsert(inputs[0]);
    // multiple inputs -> pick via hints
    const c = await MudraConfig.all();
    const seqs = hintStrings(inputs.length, c.hintChars.split(""));
    const overlay = document.createElement("div");
    overlay.id = "mudra-hints";
    overlay.style.cssText = "position:absolute;top:0;left:0;z-index:2147483646;pointer-events:none";
    const nodes = inputs.map((el, i) => {
      const r = el.getBoundingClientRect();
      const d = document.createElement("span");
      d.textContent = seqs[i];
      d.style.cssText = [
        "position:fixed",
        `left:${Math.max(0, r.left + r.width / 2)}px`, `top:${Math.max(0, r.top + r.height / 2)}px`,
        "transform:translate(-50%,-50%)",
        "font:var(--mudra-hint-font) monospace",
        // same glass as the link labels, ring and frost included
        ...HINT_GLASS,
        "padding:0 2px", "border-radius:2px", "white-space:pre",
      ].join(";");
      overlay.appendChild(d);
      return { el, seq: seqs[i], span: d };
    });
    document.documentElement.appendChild(overlay);
    inputHintSession = { overlay, nodes, typed: "", chars: c.hintChars };
    setMode("hint");
  }

  function inputHintFilter(key) {
    if (!inputHintSession) return;
    if (key === "Backspace") inputHintSession.typed = inputHintSession.typed.slice(0, -1);
    else if (key.length === 1 && inputHintSession.chars.includes(key)) inputHintSession.typed += key;
    else return;
    const typed = inputHintSession.typed;
    const matches = inputHintSession.nodes.filter((n) => n.seq.startsWith(typed));
    if (typed && matches.length === 1 && matches[0].seq === typed) {
      const el = matches[0].el;
      document.getElementById("mudra-hints")?.remove();
      inputHintSession = null;
      return enterInsert(el);
    }
    if (matches.length === 0) {
      document.getElementById("mudra-hints")?.remove();
      inputHintSession = null;
      return setMode("normal");
    }
    for (const n of inputHintSession.nodes)
      n.span.style.display = n.seq.startsWith(typed) ? "" : "none";
  }

  function enterInsert(el) {
    el.focus();
    setMode("insert");
  }

  // ---- tag picker (summon with t): the command popup with tree drilling ----
  // Candidates are one layer of the tag tree (label shows the full "a::b" path);
  // Tab drills into a branch, Backspace on an empty input goes back up, Enter toggles a leaf.
  // /tags and /tag both address nodes by bare name (not path), so the layer stack keeps
  // {path, name} per level: path is display-only, name feeds the API.
  let tagStack = []; // [{path, name}] from root down; empty = root layer, session-only
  const tagParentName = () => (tagStack.length ? tagStack[tagStack.length - 1].name : undefined);
  const tagLayerPath = () => tagStack.map((s) => s.path).join("::");
  async function tagLayerItems() {
    const r = await send({ type: "tags", parent: tagParentName() });
    const tags = r.tags || [];
    const base = tagLayerPath();
    return tags.map((name) => ({ label: base ? `${base}::${name}` : name, value: name }));
  }
  const tagFilter = (q, api) => {
    const s = (q || "").replace(/^:/, "").replace(/::$/, "").toLowerCase();
    api.setItems(tagLayerCache.filter((it) => !s || it.label.toLowerCase().includes(s)));
  };
  let tagLayerCache = [];
  // Assigning is a write, not a mode change: the panel is still on screen, and
  // `MudraBar.render` refuses to paint while the command input exists, so the
  // outcome is handed back and flashed by the onClose hook once it is gone.
  async function tagAssign(cand) {
    const r = await send({ type: "tag", url: pageUrl(), tag: cand.value });
    await syncStatus();
    return r.action ? `${cand.label} ${r.action}` : (r.err || "tag failed");
  }
  async function tagDrill(cand, api) {
    const kids = await send({ type: "tags", parent: cand.value });
    if (!(kids.tags && kids.tags.length)) return false;
    tagStack.push({ path: cand.label, name: cand.value });
    cmdApi = api;
    await tagRender();
    return true;
  }
  async function tagRender() {
    const api = cmdApi;
    tagLayerCache = await tagLayerItems();
    if (!tagLayerCache.length && !tagStack.length) {
      api.close(); cmdApi = null; await setMode("normal");
      return flashBar("no tags");
    }
    api.setItems(tagLayerCache);
    // A new level is a new question: the line that filtered the level above is
    // not a filter for this one, and an empty line is what enables the
    // Backspace layer-up hook. (Rows carry full paths, so nothing prefixes it.)
    api.setValue("");
  }
  async function showTagPrompt() {
    tagStack = [];
    setMode("command");
    // The panel closes on a leaf pick, on Esc, or when there was nothing to
    // offer; every one of those has to hand the keyboard back. A prompt that
    // leaves the mode at "command" swallows every key on the page, which is
    // what "the extension stopped working" looked like.
    let afterClose = "";
    cmdApi = await MudraBar.openCommand(
      tagFilter,
      // Enter: drill into a branch, assign a leaf. (Tab used to drill; it now
      // moves the selection like everywhere else, so "choose" carries it.)
      // Returning true keeps the panel open for the next level.
      async (cand, _raw, api) => {
        if (!cand) return false;
        if (await tagDrill(cand, api)) return true;
        afterClose = await tagAssign(cand);
        return false;
      },
      // Backspace on empty input: back up one layer
      async (_api) => {
        if (!tagStack.length) return;
        tagStack.pop();
        await tagRender();
      },
      // whatever closed it, the page gets its keys back — and the outcome of a
      // pick is said now, when the bar can paint again
      async () => {
        cmdApi = null;
        await setMode("normal");
        if (afterClose) {
          const msg = afterClose;
          afterClose = "";
          await flashBar(msg);
        }
      }
    );
    await tagRender();
  }
  async function flashBar(text) {
    await MudraBar.render({ ctx, mode, modeLabel, tags: pageTags, capsules: pageCapsules, page: pageRow, role, message: text });
    setTimeout(refreshBar, 1500);
  }

  // ---- key handling: a single state machine with one branch per mode ----
  const isEditable = (t) =>
    t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));

  document.addEventListener("keydown", async (e) => {
    // Esc means one thing everywhere: clear what mudra has put on the page — the
    // command panel, an open menu or a sequence waiting for its second key, hint
    // labels, insert mode — and when nothing of ours is up it falls through to
    // the page's own Esc, dropping the caret first (that is the default a reader
    // means once the decorations are gone). Capture phase, and before every mode
    // branch: a panel that lost focus is still a panel on screen, so the key
    // must not depend on where the caret is.
    if (e.key === "Escape") {
      if (clearDecorations()) { e.preventDefault(); e.stopPropagation(); return; }
      const focused = document.activeElement;
      if (isEditable(focused)) focused.blur();
      return;
    }

    // command mode: the input handles itself (stopPropagation inside lib.js); this is only a fallback
    if (mode === "command") return;

    // insert mode: everything except Esc belongs to the input
    if (mode === "insert") return;

    // Focus on an editable element outside insert mode: the page keeps its keys
    if (isEditable(e.target)) return;

    // Hint-selection state (link hints or input hints) shares one key set
    if (mode === "hint") {
      e.preventDefault();
      if (hintSession) return hintFilter(e.key);
      if (inputHintSession) return inputHintFilter(e.key);
      return;
    }

    // ---- normal mode ----
    // An open overlay takes the key first: the sequence completes, or is dropped
    // and the key acts as if it had never started; the keymap just closes. A
    // keystroke is never swallowed silently — that is how a keymap starts
    // feeling broken.
    if (pending) {
      const hit = pending.items.find((it) => it.key === e.key);
      closeOverlay();
      if (hit) { e.preventDefault(); await hit.run(); return; }
      return dispatchNormal(e);
    }
    if (keymapOpen) {
      closeOverlay();
      if (e.key === "?") { e.preventDefault(); return; }
      return dispatchNormal(e);
    }
    return dispatchNormal(e);
  }, true);

  // ---- overlays: a sequence waiting for its second key, and the ? keymap ----
  // Both are MudraBar.showMenu, so they wear the same pale frosted surface and
  // neither can outlive the mode it belongs to.
  let pending = null;   // {key, items, timer} — a sequence waiting for its second key
  let menu = null;      // the open overlay, whichever of the two it is
  let keymapOpen = false;

  // Esc's whole job, in one function: take back everything mudra drew and report
  // whether there was anything. All of it in one press — a reader who wants the
  // page back should not have to count layers — and the command panel goes
  // through the same cancel path as its own Esc, so the host still hears that
  // the pick was abandoned.
  function clearDecorations() {
    let cleared = false;
    if (cmdApi) { cmdApi.cancel(); cleared = true; }
    if (pending || keymapOpen || menu) { closeOverlay(); cleared = true; }
    if (hintSession || inputHintSession || document.getElementById("mudra-hints")) {
      document.getElementById("mudra-hints")?.remove();
      hintSession = null;
      inputHintSession = null;
      setMode("normal");
      cleared = true;
    }
    if (mode === "insert") { setMode("normal"); cleared = true; }
    return cleared;
  }

  function closeOverlay() {
    if (pending && pending.timer) clearTimeout(pending.timer);
    pending = null;
    keymapOpen = false;
    if (menu) { menu.close(); menu = null; }
    else MudraBar.hideMenu();
  }

  async function openPending(key) {
    const seq = SEQUENCES[key];
    closeOverlay();
    const cfg = await MudraConfig.all();
    pending = { key, items: seq.items, timer: null };
    menu = await MudraBar.showMenu({
      rows: seq.items.map((it) => ({ key: `${key} ${it.key}`, desc: it.desc })),
    });
    // The wait is finite: a menu that stays is a mode, and a mode nobody asked
    // for swallows the next key.
    pending.timer = setTimeout(closeOverlay, cfg.seqTimeout);
  }

  // Every binding, grouped by what it does. Sections read in a fixed order and
  // keys inside one keep their definition order, so the panel shows the layout
  // instead of an alphabet: the esdf cluster sits together, whole page above
  // half page. Sequences and the openers that are not commands (":" and "?")
  // get their own section at the bottom; height is the viewport's problem, not
  // the list's — the menu scrolls.
  // A space in a key column is invisible: the row reads as having no key.
  const keyLabel = (k) => (k === " " ? "SPC" : k);

  async function openKeymap() {
    closeOverlay();
    const cfg = await MudraConfig.all();
    const { keys: km, unknown } = keyMap(cfg);
    // command -> every key that resolves to it, read from the same map the
    // dispatcher uses: the panel is the truth of what is bound
    const byName = new Map();
    for (const [k, name] of Object.entries(km)) {
      if (!byName.has(name)) byName.set(name, []);
      byName.get(name).push(k);
    }
    const rows = [];
    for (const group of KEYMAP_GROUPS) {
      const section = [];
      for (const [name, def] of Object.entries(COMMANDS)) {
        if ((def.group || "other") !== group) continue;
        // same command on two keys: the plain form first (a before A, w before
        // W), so a shift variant always reads as a variant of something
        const boundKeys = (byName.get(name) || []).slice().sort((a, b) => {
          const la = a.toLowerCase();
          const lb = b.toLowerCase();
          return la !== lb ? la.localeCompare(lb) : (a === la ? -1 : 1);
        });
        const keys = boundKeys.map(keyLabel).join(" / ") ||
                     (def.defaultKey ? keyLabel(def.defaultKey) : "");
        if (keys) section.push({ key: keys, desc: def.desc });
      }
      // no header for an empty section: a heading over nothing reads as a
      // missing feature rather than an unused group on this machine
      if (section.length) rows.push({ header: group }, ...section);
    }
    const tail = [];
    for (const [sk, seq] of Object.entries(SEQUENCES))
      for (const it of seq.items) tail.push({ key: `${keyLabel(sk)} ${it.key}`, desc: it.desc });
    tail.push({ key: ":", desc: "command line" });
    tail.push({ key: "?", desc: "this list" });
    tail.push({ key: "Esc", desc: "cancel" });
    tail.push({ key: "0-9", desc: "count prefix (5j, 30g)" });
    rows.push({ header: "sequences & openers" }, ...tail);
    // dead entries stay visible: the user's config still says this key does
    // something, so hiding it is how the key quietly stops working
    if (unknown.length) {
      rows.push({ header: "unbound — no such command" });
      for (const u of unknown) rows.push({ key: u, desc: "ignored — check the spelling" });
    }
    menu = await MudraBar.showMenu({ rows });
    keymapOpen = true;
  }

  // One normal-mode key, in one place: the sequence menu and the keymap re-enter
  // here after they are done with a key, so no path can skip the numeric prefix
  // or the ":" / "?" openers.
  async function dispatchNormal(e) {
    // Numeric prefix accumulation (30g percent jump)
    if (/^[0-9]$/.test(e.key)) {
      e.preventDefault();
      numPrefix = (numPrefix + e.key).replace(/^0+(?=.)/, "");
      await refreshBar(); // show the typed digits in the status bar
      return;
    }
    const plain = !e.ctrlKey && !e.metaKey && !e.altKey;
    if (plain && e.key === ":") { e.preventDefault(); return enterCommand(); }
    if (plain && e.key === "?") { e.preventDefault(); return openKeymap(); }
    if (!plain) return;

    // key -> command (configurable); the numeric prefix is passed as count to commands that support it
    const count = numPrefix ? parseInt(numPrefix, 10) : null;
    numPrefix = "";
    if (!keyIndex) await rebuildKeyIndex(); // cold: the config read failed at boot
    const name = keyIndex?.[e.key] || null;
    if (name) {
      e.preventDefault();
      COMMANDS[name].run("", { count });
      return;
    }
    // A sequence opener shows its menu and waits; any other key is dead and only
    // clears the numeric-prefix display.
    if (SEQUENCES[e.key]) { e.preventDefault(); return openPending(e.key); }
    refreshBar();
  }

  // ---- status bar ----
  const boot = async () => {
    // A markdown document is drawn before anything else asks mudrad who it is: the page is a file
    // the browser shows as one <pre>, and the rest of the boot (status bar, ctx) is about pages.
    if (isMarkdownPage()) renderMarkdownPage();
    await MudraBar.mount();
    // A page's title usually lands after its first paint (weixin fills it from a script, a SPA
    // renames itself on every route): without watching it the bar keeps whatever `document.title`
    // was at document_start — empty — while the page has a perfectly good name a second later.
    // The bar shows the title, and the link when there is none, so the name has to be current.
    let lastTitle = document.title;
    let titleT = 0;
    const watchTitle = () => {
      const el = document.querySelector("title");
      if (!el) return;
      const obs = new MutationObserver(() => {
        if (document.title === lastTitle) return;
        lastTitle = document.title;
        clearTimeout(titleT);
        titleT = setTimeout(() => { refreshBar(); }, 120);
      });
      obs.observe(el, { childList: true, characterData: true, subtree: true });
    };
    watchTitle();
    if (!document.querySelector("title") && document.head) {
      const headObs = new MutationObserver(() => {
        if (!document.querySelector("title")) return;
        headObs.disconnect();
        watchTitle();
      });
      headObs.observe(document.head, { childList: true });
    }
    // A control that wrote something asks for one more read: the paths behind
    // the ids (a tag just assigned) only exist on the daemon's side, and the
    // mark that landed is the store's answer, not this page's guess.
    MudraBar.onChange = () => { syncStatus(); };
    // One round trip answers ctx, role AND the controls. The first read can lose
    // the race with the extension's own boot (the worker is still starting and the
    // message goes nowhere), so a page that came back with no row is asked once
    // more instead of sitting there as a chip with no controls at all.
    await syncStatus();
    if (!pageRow && role !== "console") setTimeout(syncStatus, 1200);
    // capture, not bubble: `scroll` does not bubble, so a listener on `window`
    // only ever sees the document's own scroll. Any page that scrolls a
    // container instead (the console's .tree) then never refreshes the chip —
    // the position looked frozen there while every ordinary page worked.
    addEventListener("scroll", refreshBar, { passive: true, capture: true });
    // A stored binding that names nothing we have is a dead key; say so once
    // instead of leaving the user to guess why `f` does nothing.
    loadKeyIndex().catch(() => {});
    // On SPA navigation the URL changes -> refetch status
    let lastUrl = pageUrl();
    setInterval(async () => {
      if (pageUrl() !== lastUrl) { lastUrl = pageUrl(); if (role !== "console") await syncStatus(); }
    }, 1000);
  };
  if (document.readyState === "loading")
    document.addEventListener("DOMContentLoaded", boot);
  else boot();
})();