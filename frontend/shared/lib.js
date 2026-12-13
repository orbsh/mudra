// mudra-keys shared settings + status-bar widget library.
// Used by content.js here; plain DOM only — the extension never loads the
// panel's Solid bundle (the wasm panel owns its own rendering).

const MudraConfig = {
  defaults: {
    hintChars: "asdfghjkl",          // letter pool; assignment follows this order
    hintFontSize: 14,                // px — the label sits on page text, so it is read at a glance in a busy corner
    statusHeight: 16,                // px, one character tall
    statusFont: "12px monospace",
    statusFg: "oklch(0.51 0 0)",     // dark gray by default; "auto" = black or white, whichever contrasts with the bg
    statusBg: "oklch(0 0 0 / 0.1)",  // normal mode: translucent, frosted by statusBlur; the alpha is the colour's own
    insertFg: "auto",
    insertBg: "oklch(0.931 0 0 / 0.1)",
    hintFg: "auto",                  // "auto" = white on a dark tint, black on a bright one
    hintBg: "oklch(0.277 0 0)",      // gruvbox dark gray — a dark tint over blurred page text is what reads as glass; a bright hue just looks solid
    hintBorderColor: "oklch(0.277 0 0 / 0.45)", // the ring that gives a translucent label an edge (same hue, more alpha)
    hintBorderWidth: 1,              // ring px; 0 = no ring at all
    hintBlur: 12,                    // frost radius for the labels; the bar has its own
    hintOpacity: 0.42,               // hint label alpha: the page reads through the frost; a white label still clears 3:1 on a light page (radius is `statusBlur`)
    hintTextUpper: false,            // label text in capitals; the pool stays lowercase, only the painted glyph case changes
    statusBlur: 12,                  // px of frosted glass; 0 = translucency only
    // The bar's left half: the page's own mark, ratings and tags. On a tracked
    // page they make the strip; off (or on a page mudrad does not track) it is
    // the chip in the corner, which is what a status line was before them.
    statusActions: true,
    cmdBg: "oklch(0.956 0.055 96.2)", // command panel hue: same gruvbox light yellow
    cmdOpacity: 0.62,                // command panel alpha; lower = more frost, higher = more colour
    cmdFg: "oklch(0.344 0.007 48.5)", // command panel text: gruvbox dark gray
    cmdScrollbar: 2,                 // command list scrollbar width px (thumb only, no track)
    progressHeight: 2,               // page-load bar thickness px; 0 hides it
    // Stops, first -> last: the fill is one flat colour at a time and this is how it is
    // picked. Commas separate because a colour contains spaces.
    progressColors: "oklch(0.832 0.159 83), oklch(0.765 0.158 110.8)",
    keybindings: null,               // {key: command}; null = use COMMANDS defaultKey
    seqTimeout: 1200,                // ms a key waits for its sequence partner (y → yy / yt)
    scrollStepLines: 1,              // lines per scroll key (h/j/k/l)
    pageOverlapPercent: 20,          // share of the viewport kept as the transition area when paging (20% = 80% step)
    pageBreakColor: "oklch(0.725 0.143 77.7)", // paging marker hue: gruvbox amber — a pale paper tint vanishes on warm pages
    // What `:open <text>` / `:new <text>` does when the text is not an address.
    // `{q}` is the URL-encoded query; the rule for "is this an address" is not
    // configurable on purpose (it is Chrome's). config.kdl's
    // `browser { search }` overrides this default.
    browserSearch: "https://www.google.com/search?q={q}",
  },
  // What the daemon last said, filled at the page's first read and kept current
  // by the config push on the socket. There is no second store on this side: the
  // daemon merges (store over `config.kdl`) and every window reads one answer.
  _cfg: null,
  _loading: null,

  // A CSS colour as [r, g, b]. Alpha is dropped on purpose: a frosted bar's real
  // backdrop is whatever page is behind it, so the tint the user configured is
  // the only stable signal for choosing the text colour.
  //
  // Hex and rgb() are read by hand because they are the common case and cost no
  // layout. Everything else — `oklch()`, `hsl()`, `color()`, a named colour — goes
  // to the browser: it already owns the parser and the gamut mapping, and a list of
  // syntaxes copied here would be the thing that goes stale. The console's colour
  // field writes oklch, so a hand-written parser reads nothing and the marker falls
  // back to its grey, which is exactly what happened.
  parseColor(c) {
    const s = String(c || "").trim().toLowerCase();
    const hex = s.match(/^#([0-9a-f]{3,8})$/);
    if (hex) {
      let h = hex[1];
      if (h.length === 3 || h.length === 4) h = h.split("").map((x) => x + x).join("");
      if (h.length < 6) return null;
      return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
    }
    const fn = s.match(/^rgba?\(([^)]+)\)$/);
    if (fn) {
      const parts = fn[1].split(/[,\s/]+/).filter(Boolean).map(parseFloat);
      if (parts.length < 3 || parts.slice(0, 3).some(Number.isNaN)) return null;
      return parts.slice(0, 3);
    }
    return this.computedColor(s);
  },

  // Ask the browser what a colour is. `getComputedStyle` is not usable here: it answers
  // an `oklch()` colour with `oklch(...)` again, so the exotic syntaxes would still have to
  // be converted by hand. A 1×1 canvas has no such mercy — its pixels are sRGB by
  // construction, which is the space the marker, the bar and the contrast test all reason
  // in. `CSS.supports` first, so a typo is refused rather than painted as black.
  computedColor(s) {
    if (typeof document === "undefined" || !s) return null;
    if (!window.CSS || !CSS.supports("color", s)) return null;
    const ctx = (this._canvas ||= (() => {
      const c = document.createElement("canvas");
      c.width = 1;
      c.height = 1;
      return c.getContext("2d", { willReadFrequently: true });
    })());
    if (!ctx) return null;
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = "#000000";
    ctx.fillStyle = s;
    ctx.fillRect(0, 0, 1, 1);
    const d = ctx.getImageData(0, 0, 1, 1).data;
    return d[3] === 0 ? null : [d[0], d[1], d[2]];
  },

  // Black or white, whichever has the higher WCAG contrast against `bg`.
  readableFg(bg) {
    const rgb = this.parseColor(bg);
    if (!rgb) return "oklch(1 0 0)";
    const lin = rgb.map((v) => {
      const s = v / 255;
      return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
    });
    const L = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    return 1.05 / (L + 0.05) >= (L + 0.05) / 0.05 ? "oklch(1 0 0)" : "oklch(0 0 0)";
  },

  // "auto" (or unset) derives the foreground from the background; anything else
  // is a literal colour the user pinned (`fg "oklch(1 0 0)"` locks white).
  fgFor(bg, fg) {
    return !fg || fg === "auto" ? this.readableFg(bg) : fg;
  },

  // `color` with its alpha replaced by the bar's own opacity knob. The knob
  // exists because the frosted strip wants far less tint than the surfaces that
  // must stay readable (command line, candidate popup keep their own alpha).
  // Unknown colours pass through untouched.
  withAlpha(color, a) {
    const rgb = this.parseColor(color);
    const n = parseFloat(a);
    if (!rgb || Number.isNaN(n)) return color;
    return `rgba(${rgb.join(",")},${Math.max(0, Math.min(1, n))})`;
  },

  // The config every surface paints from: `/config` read once per page, then kept
  // live by the push. A daemon that is down leaves the built-in defaults, which is
  // the same shape a page had before there was a config file at all.
  async all() {
    if (this._cfg) return this._cfg;
    if (!this._loading) this._loading = this._load();
    return this._loading;
  },

  async _load() {
    let cfg = null;
    try {
      const r = await chrome.runtime.sendMessage({ type: "config" });
      cfg = r && r.config;
    } catch { /* no worker, or the daemon is offline */ }
    this._cfg = { ...this.defaults, ...(cfg || {}) };
    return this._cfg;
  },

  /// A push carries ONLY the keys a write moved: apply those and leave the rest
  /// alone. `null` means the store has no value for the key any more — the file's
  /// value already travelled in the same frame, so this only happens for a key no
  /// layer carries, and the built-in default is then the honest answer.
  patch(patch) {
    if (!this._cfg) {
      this.all().then(() => this.patch(patch));
      return null;
    }
    for (const [k, v] of Object.entries(patch)) {
      if (v === null || v === undefined) {
        if (k in this.defaults) this._cfg[k] = this.defaults[k];
        else delete this._cfg[k];
      } else {
        this._cfg[k] = v;
      }
    }
    return this._cfg;
  },

  // `:set key value` from the address line: the write goes to the daemon, which
  // stores it and pushes it to every window — this one included — so the local
  // copy is updated by the same path as everyone else's.
  async set(patch) {
    for (const [k, v] of Object.entries(patch)) {
      // an object has to travel as JSON text: the store holds one text row per key
      const value = v !== null && typeof v === "object" ? JSON.stringify(v) : v;
      const r = await chrome.runtime.sendMessage({ type: "config-set", key: k, value });
      if (r && r.ok === false) throw new Error(r.err || `${k} was refused`);
    }
    return this.all();
  },

  // Hand a key back to the file: the row goes, the value in force is the file's.
  async unpin(key) {
    const r = await chrome.runtime.sendMessage({ type: "config-unset", key });
    if (r && r.ok === false) throw new Error(r.err || `${key} was not cleared`);
    return this.all();
  },
};

// ---- command line --------------------------------------------------------
// The line is deliberately NOT an <input>: Chrome paints its own completion
// dropdown over any text field it can name (autofill / form history), and no
// attribute combination makes that stay away for good. A plaintext-only
// contenteditable has no native autofill at all, so the second menu cannot
// appear; the caret, the value and the events are ours.
const MudraLine = {
  create({ id, color, font }) {
    const el = document.createElement("div");
    el.id = id;
    el.setAttribute("contenteditable", "plaintext-only");
    el.setAttribute("role", "textbox");
    el.setAttribute("aria-autocomplete", "none");
    el.setAttribute("spellcheck", "false");
    el.setAttribute("autocapitalize", "off");
    el.style.cssText = [
      "flex:1", "min-width:0", "background:transparent", "border:none", "outline:none",
      "white-space:pre", "overflow:hidden", `caret-color:${color}`,
      `color:${color}`, `font:${font}`, "padding:0", "line-height:1.2",
    ].join(";");

    // The value is the text, newlines normalised away: Enter belongs to the
    // host (it picks a candidate), so a line break here would be a UI bug.
    const value = () => (el.textContent || "").replace(/\n/g, "");
    const caretEnd = () => {
      const r = document.createRange();
      r.selectNodeContents(el);
      r.collapse(false);
      const s = getSelection();
      s.removeAllRanges();
      s.addRange(r);
    };
    const setValue = (v) => { el.textContent = v; caretEnd(); };
    // Paste and drop insert plain text at the caret: a dropped node would put
    // DOM inside the line, and the line's contract is "text in, text out".
    const insertText = (text) => {
      const s = getSelection();
      if (!s.rangeCount || !el.contains(s.anchorNode)) { el.textContent += text; caretEnd(); return; }
      const r = s.getRangeAt(0);
      r.deleteContents();
      const node = document.createTextNode(text.replace(/\n/g, " "));
      r.insertNode(node);
      r.setStartAfter(node);
      r.collapse(true);
      s.removeAllRanges();
      s.addRange(r);
    };

    el.addEventListener("paste", (e) => {
      e.preventDefault();
      insertText(((e.clipboardData || window.clipboardData).getData("text") || ""));
      el.dispatchEvent(new Event("input", { bubbles: true }));
    });
    el.addEventListener("drop", (e) => e.preventDefault());
    el.addEventListener("beforeinput", (e) => {
      if (e.inputType === "insertParagraph" || e.inputType === "insertLineBreak") e.preventDefault();
    });
    return { el, value, setValue, insertText, caretEnd, focus: () => { el.focus(); caretEnd(); } };
  },
};

// ---- status bar (a one-character-tall chip in the bottom-right corner) ----
// Plain DOM, imperative repaint: render(data) stores state and rewrites the
// single slot: title + url + scroll position.
// Every colour the extension paints is a CSS variable, and every variable is
// written from one place. Painting emits var(--mudra-*); a config change is one
// write to this rule, and the browser re-styles whatever uses it — the bar, an
// open menu, a command panel — without walking nodes. The inline-style version
// could not do that: a value baked into a cssText string dies with that paint,
// which is why a changed colour waited for a page reload.
const MudraStyle = {
  mount() {
    if (document.getElementById("mudra-tokens")) return;
    const st = document.createElement("style");
    st.id = "mudra-tokens";
    (document.head || document.documentElement).appendChild(st);
  },

  // `auto` is a decision, not a colour: it means "whichever of black and white
  // clears the tint", which CSS cannot ask. It is resolved here so every rule
  // below only ever sees a colour.
  apply(cfg) {
    this.mount();
    const st = document.getElementById("mudra-tokens");
    const v = {
      // The colour as configured: its alpha is part of it. A separate opacity
      // knob used to overwrite that alpha, so the A channel of the colour field
      // (and the literal in config.kdl) had no effect on screen — two knobs for
      // one number, the colour one losing.
      barBg: cfg.statusBg,
      barFg: MudraConfig.fgFor(cfg.statusBg, cfg.statusFg),
      insertBg: cfg.insertBg,
      insertFg: MudraConfig.fgFor(cfg.insertBg, cfg.insertFg),
      cmdBg: MudraConfig.withAlpha(cfg.cmdBg, cfg.cmdOpacity),
      cmdFg: MudraConfig.fgFor(cfg.cmdBg, cfg.cmdFg),
      hintBg: MudraConfig.withAlpha(cfg.hintBg, cfg.hintOpacity),
      hintFg: MudraConfig.fgFor(cfg.hintBg, cfg.hintFg),
    };
    // The hint ring and its blur are a decision made here, not per label: a
    // token holds the whole box-shadow, so "no ring" is `none` and not a 0px
    // shadow that still draws its inset hairline.
    const hw = parseFloat(cfg.hintBorderWidth) || 0;
    const hintRing = hw > 0
      ? `0 0 0 ${hw}px ${cfg.hintBorderColor}, inset 0 0 0 1px oklch(1 0 0 / 0.18)`
      : "none";
    st.textContent = [
      ":root{",
      `--mudra-bar-bg:${v.barBg};--mudra-bar-fg:${v.barFg};`,
      `--mudra-insert-bg:${v.insertBg};--mudra-insert-fg:${v.insertFg};`,
      `--mudra-cmd-bg:${v.cmdBg};--mudra-cmd-fg:${v.cmdFg};`,
      `--mudra-cmd-dim:${MudraConfig.withAlpha(v.cmdFg, 0.72)};`,
      `--mudra-cmd-thumb:${MudraConfig.withAlpha(v.cmdFg, 0.15)};`,
      `--mudra-hint-bg:${v.hintBg};--mudra-hint-fg:${v.hintFg};`,
      `--mudra-hint-font:${cfg.hintFontSize}px;`,
      // Case is the label's own switch, not the rail's: the pool is lowercase and
      // stays lowercase — this only changes which glyph the label paints.
      `--mudra-hint-tt:${cfg.hintTextUpper ? "uppercase" : "none"};`,
      // `none` at 0, not `blur(0px)`: a zero radius would still leave saturate(1.4)
      // tinting the page behind the label
      `--mudra-hint-frost:${parseFloat(cfg.hintBlur) ? `blur(${cfg.hintBlur}px) saturate(1.4)` : "none"};`,
      `--mudra-hint-ring:${hintRing};`,
      `--mudra-font:${cfg.statusFont};--mudra-h:${cfg.statusHeight}px;`,
      `--mudra-blur:${cfg.statusBlur}px;--mudra-cmd-scrollbar:${cfg.cmdScrollbar}px;`,
      "}",
      // The mode is an attribute, not a colour: the status chip keeps its box and
      // changes tint, so a mode switch is one attribute and no repaint. Height,
      // font and frost are here too — every value in this block is a setting, so
      // changing one is changing this text and nothing else.
      "#mudra-bar{background:var(--mudra-bar-bg);color:var(--mudra-bar-fg);",
      "height:var(--mudra-h);font:var(--mudra-font);",
      "backdrop-filter:blur(var(--mudra-blur)) saturate(1.4);",
      "-webkit-backdrop-filter:blur(var(--mudra-blur)) saturate(1.4)}",
      "#mudra-bar[data-mode=\"insert\"]{background:var(--mudra-insert-bg);color:var(--mudra-insert-fg)}",
    ].join("");
  },
};

// Frost rides the token sheet, not a number captured when a panel was built: an
// open menu takes a new `blur` the same way it takes a new colour.
const FROST = [
  "-webkit-backdrop-filter:blur(var(--mudra-blur)) saturate(1.4)",
  "backdrop-filter:blur(var(--mudra-blur)) saturate(1.4)",
];

const MudraBar = {
  el: null,
  bar: null,
  right: null,
  left: null,
  _cfg: null,
  _state: {},
  // What the left block was last painted from: a strip that rebuilt its
  // capsules on every scroll event would be the bar's own jank, and _paint
  // runs on each one (refreshBar follows the page's scroll).
  _sig: "",
  _menu: null,

  async mount() {
    if (this.el && this.el.isConnected) return this;
    const cfg = await MudraConfig.all();
    this._cfg = cfg;
    MudraStyle.apply(cfg);

    const root = document.createElement("div");
    root.id = "mudra-bar-root";
    document.documentElement.appendChild(root);
    // The status bar must be outermost: the classic scrollbar paints above all elements (z-index cannot suppress it),
    // and the scroll position is already shown on the bar's right -> hide the page scrollbar outright.
    const st = document.createElement("style");
    st.id = "mudra-scrollbar-style";
    st.textContent = "html { scrollbar-width: none !important; } html::-webkit-scrollbar { display: none !important; }";
    document.documentElement.appendChild(st);

    const bar = document.createElement("div");
    bar.id = "mudra-bar";
    // Three slots, left to right: what this page IS (its title, or the link when the page has
    // no title — the console's own rule), the message line in the middle, and on the right the
    // controls with the scroll position. A control that moves when the title changes length is a
    // control nobody can aim at, so the title owns the left and the controls own the right edge.
    // The page's tags own the very left: they name the page before its title does, the way the
    // console's row shows the capsule next to the name rather than behind a control.
    const tags = document.createElement("span");
    tags.id = "mudra-bar-tags";
    // The tags open the action area: they belong to the same group as the mark, the ratings and
    // the plus, and sit at its left edge — `margin-left:auto` is what pushes the whole right-hand
    // block over, so the title keeps the left of the strip no matter how many tags there are.
    tags.style.cssText = "display:flex;align-items:center;gap:4px;flex:0 0 auto;max-width:30%;overflow:hidden;pointer-events:auto;margin-left:auto";
    const title = document.createElement("span");
    title.id = "mudra-bar-title";
    title.style.cssText = "flex:0 1 auto;min-width:0;max-width:40%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;pointer-events:auto";
    const msg = document.createElement("span");
    msg.id = "mudra-bar-msg";
    msg.style.cssText = "flex:1 1 auto;min-width:0;text-align:center;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;opacity:0.9";
    const left = document.createElement("span");
    left.id = "mudra-bar-left";
    left.style.cssText = "display:flex;align-items:center;gap:9px;flex:0 0 auto;pointer-events:auto";
    const scroll = document.createElement("span");
    scroll.id = "mudra-bar-scroll";
    scroll.style.cssText = "flex:0 0 auto;min-width:3.2em;text-align:right;opacity:0.8";
    bar.append(title, msg, tags, left, scroll);
    root.appendChild(bar);
    this.el = root;
    this.bar = bar;
    this.left = left;
    this.tags = tags;
    this.title = title;
    this.msg = msg;
    this.scroll = scroll;
    // Native tooltips are off: the middle slot is the one place a hint is shown, so a page's own
    // tooltip and ours can never fight, and a link can be read without leaving the page.
    bar.addEventListener("mouseover", (e) => {
      const t = e.target.closest("[data-hint]");
      const hint = (t && t.dataset.hint) || "";
      if (hint === this._hint) return;
      this._hint = hint;
      this._paintMessage();
    });
    bar.addEventListener("mouseleave", () => {
      if (!this._hint) return;
      this._hint = "";
      this._paintMessage();
    });
    // The browser's status bubble is drawn by the browser and cannot be switched off; what it says
    // can be said here instead. A link's target, and our own controls' hints, land in the message
    // slot — one place, and it is inside the window rather than under the cursor.
    const linkTarget = (e) => (e.target.closest ? e.target.closest("a[href]") : null);
    document.addEventListener("mouseover", (e) => {
      const a = linkTarget(e);
      if (!a || !a.href || a.href.startsWith("javascript:")) return;
      if (e.target.closest("[data-hint]")) return;
      if (a.href === this._link) return;
      this._link = a.href;
      this._paintMessage();
    });
    document.addEventListener("mouseout", (e) => {
      if (!linkTarget(e)) return;
      if (!this._link) return;
      this._link = "";
      this._paintMessage();
    });
    this._build();
    this._paint();
    return this;
  },

  // ---- the page's own controls -------------------------------------------
  // The cluster is a Solid app (`frontend/shared/ui.js`): the mark, the two
  // rating fuses and the capsules are components, and they own their own
  // clicks. This file hands them state and the three things only the bar can
  // do — talk to the daemon, open the tag picker, ask for a re-read.
  _build() {
    // The cluster is a Solid app from `frontend/shared/ui.js`. It is loaded as its own content
    // script, and at document_start the script order is not a promise this file can rely on:
    // if the runtime is not there yet, wait a turn instead of drawing nothing for the page's
    // whole lifetime (the bar would then be a status line with no controls, forever).
    if (!window.MudraUI) {
      this._buildTimer = setTimeout(() => this._build(), 0);
      return;
    }
    this.ui = window.MudraUI.mount(this.left, {
      state: () => this._pageState(),
      onNext: () => this._act(this._nextMark()),
      onRank: (axis, value) => this._rank(axis, value == null ? 0 : value),
      onTags: (ids) => this._setTags(ids),
      onAdd: (anchor) => this._tagPicker(anchor),
    }, window.MudraUI.Controls);
    this.tagUi = window.MudraUI.mount(this.tags, {
      state: () => this._pageState(),
      onTags: (ids) => this._setTags(ids),
      onAdd: (anchor) => this._tagPicker(anchor),
    }, window.MudraUI.TagPill);
    // the deferred path mounts after the first paint, so it has to be painted once more;
    // the immediate path just paints twice, which costs nothing
    this._sig = "";
    this._paint();
  },

  // what the components read; null on a page mudrad does not track
  _pageState() {
    const p = this.page;
    if (!p) return null;
    return {
      read: !!p.read,
      pinned: !!p.pinned,
      importance: p.importance || 0,
      urgency: p.urgency || 0,
      tags: this._state.tags || [],
      tagIds: p.tagIds || [],
    };
  },

  get page() {
    return this._state.page || null;
  },

  // unread -> read -> pinned -> unread, the console row's cycle
  _nextMark() {
    const p = this.page;
    if (!p) return null;
    return !p.read ? "read" : !p.pinned ? "pinned" : "unread";
  },

  async _act(state) {
    const p = this.page;
    if (!p || !state) return;
    // Optimistic on the bar's own copy: the daemon answers the write and the
    // next /ctx_status is the truth, but a mark that lands a round trip late
    // reads as a click that missed.
    p.read = state !== "unread";
    p.pinned = state === "pinned";
    this._paint();
    const r = await this._send({ type: "page_state", page_id: p.id, state });
    if (r && r.ok === false) {
      p.read = false;
      p.pinned = false;
      this._paint();
    } else if (this.onChange) this.onChange(state);
  },

  async _send(msg) {
    try {
      return await chrome.runtime.sendMessage(msg);
    } catch (e) {
      this._flash(String((e && e.message) || e));
      return { ok: false };
    }
  },

  async _rank(axis, value) {
    const p = this.page;
    if (!p) return;
    p[axis] = value;
    this._paint();
    const r = await this._send({ type: "page_rank", page_id: p.id, axis, value });
    if (r && r.ok === false) p[axis] = 0;
    this._paint();
    if (this.onChange) this.onChange();
  },

  async _setTags(ids) {
    const p = this.page;
    if (!p) return;
    const r = await this._send({ type: "page_tags", page_id: p.id, tag_ids: ids });
    if (r && r.ok === false) return;
    p.tagIds = ids.slice();
    this._paint();
    // the path behind a new id is the daemon's to say
    if (this.onChange) this.onChange();
  },

  // The picker: every tag, flat, with the page's own set already checked.
  // Drilling into a tree inside a 16px strip would be two menus deep for the
  // one thing this control does (assign an existing tag).
  // The picker itself is a component (`frontend/shared/ui.js`): the forest, one level at a time,
  // with the console's own rows (`.frow > .fitem + .fgo`). This method only fetches the tree and
  // owns the two verbs the bar can do — write the ids, close on the next frame.
  async _tagPicker(anchor) {
    if (this._picker) return this._picker.close();
    const p = this.page;
    if (!p) return;
    const forest = await this._send({ type: "forest" });
    if (!forest || forest.ok === false || !Array.isArray(forest.forest)) {
      return this._flash((forest && forest.err) || "tags: no answer");
    }
    const rows = [];
    const walk = (nodes, prefix) => {
      for (const n of nodes || []) {
        const path = prefix ? `${prefix}::${n.name}` : n.name;
        // a root and a rank axis are the pips' business, not a page's tags
        // (the console's row filters on the same three: no root, no axis, no rank);
        // the subtree under them is still walked — the path is what names a tag
        // roots and rank axes are not picks, but they ARE the picker's first level: a root
        // opens a column, an axis is the pips' business (the console draws the same two rules)
        rows.push({ id: n.id, name: n.name, path, pick: !n.root && n.rank == null && n.rank_axis == null });
        if (n.children && n.children.length) walk(n.children, path);
      }
    };
    walk(forest.forest, "");
    this._picker = window.MudraUI.openPicker(anchor, {
      rows,
      chosen: new Set(p.tagIds || []),
      onToggle: async (id) => {
        const cur = p.tagIds || [];
        const next = cur.includes(id) ? cur.filter((x) => x !== id) : [...cur, id];
        await this._setTags(next);
        if (this._picker) this._picker.setChosen(new Set(p.tagIds || []));
      },
      onClose: () => { this._picker = null; },
    });
  },

  // Above the anchor, never off the left edge; the strip is at the bottom of the
  // viewport, so the menu grows upward from the bar's own height.
  _placeMenu(wrap, anchor) {
    this._closeMenu();
    document.getElementById("mudra-bar-root").appendChild(wrap);
    const r = anchor.getBoundingClientRect();
    const left = Math.max(6, Math.min(r.left, (window.innerWidth || 1024) - (wrap.offsetWidth || 240) - 6));
    wrap.style.left = `${left}px`;
    this._menu = wrap;
    const away = (e) => {
      if (this._menu && !this._menu.contains(e.target)) this._closeMenu();
    };
    const key = (e) => {
      if (e.key === "Escape") this._closeMenu();
    };
    // armed on the next turn: this click is still travelling
    setTimeout(() => document.addEventListener("mousedown", away, true), 0);
    document.addEventListener("keydown", key, true);
    this._menuOff = () => {
      document.removeEventListener("mousedown", away, true);
      document.removeEventListener("keydown", key, true);
    };
  },

  _closeMenu() {
    if (this._menu) {
      this._menu.remove();
      this._menu = null;
    }
    if (this._menuOff) {
      this._menuOff();
      this._menuOff = null;
    }
  },

  _flash(text) {
    this._state.message = text;
    this._paint();
    setTimeout(() => {
      this._state.message = null;
      this._paint();
    }, 2500);
  },

  // Frosted glass on the bar's own surfaces (strip + the command panel it
  // hosts). One formula lives on MudraConfig so the hint labels get the same.
  // Rewrite the two slots from the stored state. Every dynamic value lives
  // here (the imperative sibling of the old Solid function children).
  _paint() {
    if (!this.bar) return;
    const d = this._state;
    const mode = d.mode || "normal";
    // Colours, height, font and frost all come from the token rule above, keyed by
    // this attribute: a mode switch repaints nothing, and a config change never
    // has to come through here at all.
    this.bar.dataset.mode = mode;
    // The controls exist only on a tracked page, and only when the file says so
    // (`status { actions }`): the console is a management surface, not a page,
    // and a strip of controls on it would edit nothing.
    const page = d.page;
    const on = !!(this._cfg && this._cfg.statusActions) && !!page;
    // A strip while there are controls in it, a chip when there are not: the
    // chip tucks into the corner (right:0, width follows the text), the strip
    // spans the viewport and gives the controls a fixed left edge.
    this.bar.style.cssText = on
      ? [
          "position:fixed", "left:0", "right:0", "bottom:0", "z-index:2147483647",
          "display:flex", "align-items:center", "gap:12px",
          "padding:0 8px", "box-sizing:border-box", "user-select:none",
          "pointer-events:none", "white-space:nowrap", "overflow:hidden",
          "height:var(--mudra-h)", "font:var(--mudra-font)",
        ].join(";")
      : [
          "position:fixed", "right:0", "bottom:0", "z-index:2147483647",
          "max-width:70vw", "border-radius:4px",
          "display:flex", "align-items:center",
          "padding:0 8px", "box-sizing:border-box", "user-select:none",
          "pointer-events:none", "white-space:nowrap", "overflow:hidden",
        ].join(";");
    this.left.style.display = on ? "flex" : "none";
    this.tags.style.display = on ? "flex" : "none";
    this.title.style.maxWidth = on ? "40%" : "60%";
    if (on) this._paintControls(page, d);
    else if (this.ui) this.ui.set(null);
    // The console is a surface, not a page: it has no address worth reading out, so it carries
    // the hint (native tooltips are off here too) and the position, nothing else. A page keeps
    // its title, and its link when it has none.
    const isConsole = d.role === "console";
    this.title.textContent = isConsole ? "" : d.title || d.url || "";
    this.title.dataset.hint = isConsole ? "" : d.title && d.url ? d.url : "";
    this.title.style.display = isConsole ? "none" : "";
    // "all" is the daemon-side word for "nothing scrolls": it is not a position, and a corner
    // that says "all" reads as a bug (the console's tree scrolls, its document does not)
    this.scroll.textContent = d.scroll == null || d.scroll === "all" ? "" : d.scroll;
    this._paintMessage();
  },

  // The middle slot: a message from the bar itself wins, then the hint the pointer is over,
  // and nothing otherwise — an empty strip in the middle is the normal state.
  _paintMessage() {
    if (!this.msg) return;
    const m = this._state.message;
    this.msg.textContent = m != null ? m : (this._hint || this._link || "");
    // the strip centres the hint (it has a title and controls to sit between); the corner chip
    // has neither, so the hint runs up against the position instead of floating in the middle
    this.msg.style.textAlign = this._state.role === "console" ? "right" : "center";
  },

  // One write into the Solid app per change. The signature keeps a scroll tick
  // from re-rendering a cluster that did not change (the components are cheap,
  // but a hover card mid-aim must not be replaced under the pointer).
  _paintControls(p, d) {
    if (!this.ui) return;
    const sig = [p.read, p.pinned, p.importance, p.urgency, (p.tagIds || []).join(","), (d.tags || []).join("::")].join("|");
    if (sig === this._sig) return;
    this._sig = sig;
    this._state.tags = d.tags || [];
    this.ui.set(this._pageState());
    if (this.tagUi) this.tagUi.set(this._pageState());
  },

  // data: {ctx, mode, title, url, scroll, tags(path array), message, count}
  async render(data) {
    if (!this.el) return;
    // In command mode the bar is an input line; render must not overwrite it (openCommand maintains the input itself)
    if (document.getElementById("mudra-cmdinput")) return;
    this._state = { ...data };
    this._paint();
  },

  // A setting changed (the console wrote it, the worker re-read `/config` into
  // storage). The colours live in the token rule, so re-applying it IS the
  // repaint: nothing here walks nodes, and whatever is already on screen — the
  // chip, an open menu — takes the new values from the browser.
  async restyle() {
    if (!this.el) return;
    this._cfg = await MudraConfig.all();
    MudraStyle.apply(this._cfg);
    // the shape is a setting too: `status { actions }` decides strip or chip,
    // and a config push that names it must land without a reload
    this._sig = "";
    this._paint();
  },

  // ---- key menus (sequence hints and the ? keymap) ----
  // Bottom-right, stacked directly above the status chip, wearing the command
  // panel's clothes: same pale tint, same frost, same 2px thumb with no track.
  // A sibling of the bar, never a child — _paint rewrites the bar wholesale —
  // and it leaves the chip visible, because that is what it is anchored to.
  // `maxVh` is the only geometry knob; past it the rows scroll, which is the
  // whole reason a keymap can be shown without a row count.
  async showMenu({ rows, maxVh = 66 }) {
    if (!this.el) await this.mount();
    this.hideMenu();

    const wrap = document.createElement("div");
    wrap.id = "mudra-menu";
    wrap.style.cssText = [
      "position:fixed", "right:8px", "bottom:calc(var(--mudra-h) + 6px)",
      "z-index:2147483647", `max-height:${maxVh}vh`,
      "background:var(--mudra-cmd-bg)", "color:var(--mudra-cmd-fg)", ...FROST,
      "border-radius:6px", "overflow:hidden", "box-sizing:border-box",
      "box-shadow:0 6px 24px oklch(0 0 0 / 0.18)",
      "font:var(--mudra-font)", "padding:3px 0",
      "min-width:150px", "max-width:46vw",
      "display:flex", "flex-direction:column",
    ].join(";");

    const box = document.createElement("div");
    box.id = "mudra-menubox";
    box.style.cssText = "flex:1 1 auto;min-height:0;overflow-y:auto;box-sizing:border-box";
    // Key column padded to the widest key: descriptions line up in one column
    // instead of ragging a pixel or two with every row.
    const keyW = rows.reduce((w, r) => Math.max(w, r.header ? 0 : (r.key || "").length), 0);
    const descColor = "var(--mudra-cmd-dim)";
    for (const r of rows) {
      // A section title, not a row: no key column, dimmer, and set apart from
      // the rows above — the keymap reads as groups instead of one list.
      if (r.header) {
        const h = document.createElement("div");
        h.textContent = r.header;
        h.style.cssText = [
          `padding:${box.childElementCount ? 7 : 3}px 10px 1px`,
          "font-weight:600", "letter-spacing:.06em", "text-transform:uppercase",
          "font-size:.86em", "opacity:.62", "white-space:pre",
        ].join(";");
        box.appendChild(h);
        continue;
      }
      const row = document.createElement("div");
      row.style.cssText = "display:flex;gap:12px;padding:0 10px;white-space:pre;line-height:calc(var(--mudra-h) + 2px)";
      const k = document.createElement("span");
      k.textContent = (r.key || "") + " ".repeat(Math.max(0, keyW - (r.key || "").length));
      k.style.fontWeight = "600";
      const d = document.createElement("span");
      d.textContent = r.desc || "";
      d.style.color = descColor;
      row.append(k, d);
      box.appendChild(row);
    }
    if (!rows.length) box.textContent = "";
    wrap.appendChild(box);

    document.getElementById("mudra-menu-scrollbar-style")?.remove();
    const sb = document.createElement("style");
    sb.id = "mudra-menu-scrollbar-style";
    sb.textContent = [
      "#mudra-menubox::-webkit-scrollbar{width:var(--mudra-cmd-scrollbar);height:var(--mudra-cmd-scrollbar);background:transparent}",
      "#mudra-menubox::-webkit-scrollbar-track{background:transparent;border:none}",
      "#mudra-menubox::-webkit-scrollbar-thumb{background:var(--mudra-cmd-thumb);border:none;border-radius:0}",
      "#mudra-menubox::-webkit-scrollbar-corner{background:transparent}",
    ].join("");
    document.documentElement.appendChild(sb);
    document.documentElement.appendChild(wrap);
    this._menu = {
      wrap,
      close: () => {
        wrap.remove();
        sb.remove();
        this._menu = null;
      },
    };
    return this._menu;
  },

  hideMenu() {
    if (this._menu) this._menu.close();
  },

  // ---- command mode: a centred floating panel (input row on top, candidate
  // list below it). The panel's band is the middle third of the viewport, so
  // the list scrolls inside it instead of being capped at a row count. ----
  // onInput(query, api) filters candidates on the host side; onPick(candidate, query, api) handles selection;
  // candidate = {label, value, desc?}；Esc → onPick(null, ...)。A candidate with `desc` renders
  // as two columns (name padded to a shared width, description in dim gray) so name and
  // description never blur into one run of text.
  // Optional host hooks for non-command pickers: onBackspace(api) fires when Backspace is
  // pressed on an empty input (layer-up semantics). onPick also gets a 4th argument, reason:
  // "enter" when Enter committed the line, "cancel" when Esc dismissed it — hosts that treat
  // "no candidate" as "use the typed text" must not fire that on Esc.
  // onPick may return `true` to keep the panel open (a drill-down level replaces the list
  // instead of closing it); anything else lets the pick close the panel. onClose(api) fires
  // once when the panel actually goes away, whichever way it went — the host owns the mode
  // it set on open, and a picker that leaves the keyboard in "command" kills every key.
  // Tab moves the selection (wrapping, Shift+Tab backwards) and never edits the line: the
  // line is what the user typed, the highlight is what Enter will take.
  async openCommand(onInput, onPick, onBackspace, onClose) {
    if (!this.el) await this.mount();

    // The panel is placed and sized by ratios, not pixels: centred
    // horizontally, top edge on the 1/3 line, at most one third of the
    // viewport tall (so the list ends by the 2/3 line), half the viewport wide.
    const rowH = "calc(var(--mudra-h) + 2px)";
    // The panel has its own colours (cmdBg/cmdFg): a frosted light surface reads
    // as a menu, where the chip's translucent tint reads as part of the page. The
    // hue and the alpha are separate knobs (cmdBg + cmdOpacity) — at near-opaque
    // alpha the frost is there but invisible. Every colour here is a TOKEN: a
    // panel already on screen takes a theme change the moment the token sheet is
    // rewritten, where a literal captured at build time waited for the next open
    // (that is exactly what made "change the theme, then close and reopen" the
    // only way to see it).
    const panel = document.createElement("div");
    panel.id = "mudra-cmdpanel";
    panel.style.cssText = [
      "position:fixed", "left:50%", "transform:translateX(-50%)",
      "top:calc(100vh / 3)", "max-height:calc(100vh / 3)",
      "width:50vw", "z-index:2147483647",
      "display:flex", "flex-direction:column",
      "background:var(--mudra-cmd-bg)", "color:var(--mudra-cmd-fg)", ...FROST,
      "border-radius:6px", "overflow:hidden", "box-sizing:border-box",
      "box-shadow:0 6px 24px oklch(0 0 0 / 0.18)",
    ].join(";");

    // The input row keeps the bar's height so the type size does not change
    // between modes; the candidate list takes the rest of the panel.
    const line = document.createElement("div");
    line.id = "mudra-cmdline";
    line.style.cssText = [
      "height:var(--mudra-h)", "font:var(--mudra-font)",
      "color:var(--mudra-cmd-fg)", "flex:0 0 auto",
      "display:flex", "align-items:center", "padding:0 8px", "box-sizing:border-box",
    ].join(";");
    // The line is a contenteditable (MudraLine), not an <input>: Chrome's own
    // completion dropdown would otherwise open right above our candidate list.
    const field = MudraLine.create({ id: "mudra-cmdinput", color: "var(--mudra-cmd-fg)", font: "var(--mudra-font)" });
    line.appendChild(field.el);

    const box = document.createElement("div");
    box.id = "mudra-cmdbox";
    box.style.cssText = [
      "flex:1 1 auto", "min-height:0",
      "overflow-y:auto", "box-sizing:border-box",
    ].join(";");
    const list = document.createElement("div");
    list.id = "mudra-cmdlist";
    box.appendChild(list);

    // Scrollbar on the candidate list: a thin thumb and nothing else — no
    // track, no frame, no radius. Pseudo-element rules cannot ride along in an
    // inline style, so the panel carries one scoped <style>, rewritten on every
    // open (so `:set cmdScrollbar 4` lands without a reload).
    document.getElementById("mudra-cmd-scrollbar-style")?.remove();
    const sbStyle = document.createElement("style");
    sbStyle.id = "mudra-cmd-scrollbar-style";
    sbStyle.textContent = [
      "#mudra-cmdbox::-webkit-scrollbar{width:var(--mudra-cmd-scrollbar);height:var(--mudra-cmd-scrollbar);background:transparent}",
      "#mudra-cmdbox::-webkit-scrollbar-track{background:transparent;border:none}",
      "#mudra-cmdbox::-webkit-scrollbar-thumb{background:var(--mudra-cmd-thumb);border:none;border-radius:0}",
      "#mudra-cmdbox::-webkit-scrollbar-corner{background:transparent}",
    ].join("");
    document.documentElement.appendChild(sbStyle);

    // The panel is a sibling of the bar, never a node inside it: the bar is
    // repainted wholesale by _paint, and anything appended into it gets
    // shuffled. The bar is hidden while the panel is open.
    this.bar.style.visibility = "hidden";
    panel.appendChild(line);
    panel.appendChild(box);
    document.documentElement.appendChild(panel);
    field.focus();

    let items = [];
    let sel = 0;
    const renderList = () => {
      list.textContent = "";
      // two-column rows when any candidate carries a desc: the name column
      // pads to the widest name (monospace), the desc rides in dim gray.
      const descW = items.some((it) => it.desc)
        ? Math.max(...items.map((it) => (it.label || "").length))
        : 0;
      items.forEach((it, i) => {
        const row = document.createElement("div");
        const name = document.createElement("span");
        const pad = descW ? " ".repeat(2 + Math.max(0, descW - (it.label || "").length)) : " ";
        name.textContent = (i === sel ? "» " : "  ") + (it.label || "") + pad;
        row.appendChild(name);
        if (descW) {
          const desc = document.createElement("span");
          desc.textContent = it.desc || "";
          desc.style.color = "var(--mudra-cmd-dim)";
          row.appendChild(desc);
        }
        row.style.cssText = [
          "font:var(--mudra-font)", `height:${rowH}`, `line-height:${rowH}`,
          "padding:0 6px", "white-space:pre", "box-sizing:border-box",
          "background:" + (i === sel ? "oklch(0 0 0 / 0.18)" : "transparent"),
          "color:var(--mudra-cmd-fg)",
        ].join(";");
        list.appendChild(row);
      });
    };

    const close = () => {
      document.getElementById("mudra-cmdpanel")?.remove();
      document.getElementById("mudra-cmd-scrollbar-style")?.remove();
      if (this.bar) this.bar.style.visibility = "";
      this._paint(); // colors come from the stored state's mode again
      if (onClose) onClose(api);
    };

    const api = {
      setItems(next) { items = next; sel = Math.min(sel, Math.max(0, items.length - 1)); renderList(); },
      value: () => field.value(),
      // The one place that fills the line: value in, selection follows it,
      // host refilter, focus kept. Hosts' Tab hooks use this instead of
      // touching the input node, so no hook can leave the list and the line
      // disagreeing. Selection follows the installed value because Enter
      // takes items[sel]: a completed row must stay the Enter target (it used
      // to reset to row 0, so Enter could open a different candidate than the
      // line showed).
      setValue(next) {
        field.setValue(next);
        const hit = items.findIndex((it) => it.value === next);
        sel = hit >= 0 ? hit : 0;
        onInput(next, api);
        field.focus();
      },
      close,
      // Esc, from outside the field: the same outcome as pressing it inside —
      // the panel goes and the host is told the pick was cancelled. A widget
      // that only cancels while the caret is in it strands itself the moment
      // the reader clicks the page.
      cancel() {
        close();
        onPick(null, field.value(), api, "cancel");
      },
    };

    field.el.addEventListener("input", () => { sel = 0; onInput(field.value(), api); });
    field.el.addEventListener("keydown", async (e) => {
      e.stopPropagation();
      if (e.key === "Escape") { e.preventDefault(); api.cancel(); }
      else if (e.key === "ArrowDown") { e.preventDefault(); sel = Math.min(sel + 1, items.length - 1); renderList(); }
      else if (e.key === "ArrowUp") { e.preventDefault(); sel = Math.max(sel - 1, 0); renderList(); }
      else if (e.key === "Tab") {
        // Several candidates: cycle the highlight and leave the line alone
        // (filling it would refilter and hide the list under the keystroke,
        // and Enter could then take a row nobody looked at). One candidate:
        // there is nothing to cycle to, so Tab does the other half of its job
        // and completes the line with it — otherwise the key reads as dead.
        e.preventDefault();
        if (!items.length) return;
        if (items.length === 1) { api.setValue(items[0].value); return; }
        const step = e.shiftKey ? -1 : 1;
        sel = (sel + step + items.length) % items.length;
        renderList();
      }
      else if (e.key === "Backspace" && field.value() === "" && onBackspace) {
        // Layer-up hook: only fires on an empty line, so normal text editing is unaffected
        e.preventDefault(); onBackspace(api);
      }
      else if (e.key === "Enter") {
        e.preventDefault();
        // The host decides whether the panel outlives the pick: a drill level
        // swaps the list in place, a completed pick closes it.
        const keep = await onPick(items[sel] || null, field.value(), api, "enter");
        if (!keep) close();
      }
    });
    return api;
  },

  unmount() {
    if (this.el) this.el.remove();
    this.el = null;
    this.bar = null;
    this.left = this.tags = this.title = this.msg = this.scroll = null;
    this._state = {};
  },
};

// ---- load progress bar ----------------------------------------------------
// The browser reports a load in the tab strip, which a keyboard-driven window
// rarely looks at. This is the one piece of chrome mudra adds at the top of a
// page: a 2px (`progressHeight`) bar, mounted at document_start so it spans the
// whole load, then faded out. The fill is ONE flat colour at any instant; that
// colour walks from the first `progressColors` stop at 0% to the last at 100%,
// so the bar reads as progress twice over (length and hue) without a gradient
// that would decouple colour from how far the load actually got.
const MudraProgress = {
  el: null,
  _done: false,
  _stops: ["oklch(0.832 0.159 83)", "oklch(0.765 0.158 110.8)"],

  // first stop = 0%, last = 100%; a legacy multi-colour list still works —
  // the stops in between just bend the ramp. A colour can contain spaces
  // (`oklch(0.83 0.16 83)`), so the split respects parentheses; commas separate
  // when they are written, and the older space-separated list still reads.
  stops(colors) {
    const text = String(colors || "").trim();
    if (!text) return this._stops.slice();
    const parts = [];
    let depth = 0;
    let cur = "";
    for (const ch of text) {
      if (ch === "(") depth += 1;
      else if (ch === ")") depth = Math.max(0, depth - 1);
      if (depth === 0 && (ch === "," || /\s/.test(ch))) {
        if (cur) parts.push(cur);
        cur = "";
        continue;
      }
      cur += ch;
    }
    if (cur) parts.push(cur);
    const cs = parts;
    if (!cs.length) return this._stops.slice();
    if (cs.length === 1) cs.push(cs[0]);
    return cs;
  },

  // Any colour the browser reads, through the one parser that knows them all —
  // a second hex-only reader here is how the ramp went flat when the stops
  // became oklch (a stop it could not read passed through, so nothing mixed).
  rgb(c) {
    return MudraConfig.parseColor(c);
  },

  // the colour at fraction `t` of the way along the stop list (a stop the browser
  // cannot read passes through verbatim instead of being mixed)
  colorAt(t) {
    const cs = this._stops;
    const x = Math.max(0, Math.min(1, t)) * (cs.length - 1);
    const i = Math.min(Math.floor(x), cs.length - 2);
    const a = this.rgb(cs[i]);
    const b = this.rgb(cs[i + 1]);
    if (!a || !b) return cs[Math.min(Math.round(x), cs.length - 1)];
    const f = x - i;
    const mix = a.map((v, k) => Math.round(v + (b[k] - v) * f));
    return `rgb(${mix[0]}, ${mix[1]}, ${mix[2]})`;
  },

  // The width is animated by CSS, so the only honest progress sample is the
  // box itself; one rAF read per frame keeps the colour on the fill's leading
  // edge for the bar's ~2.4s life. Stops once the element is gone.
  paint() {
    if (!this.el) return;
    const vw = window.innerWidth || 1;
    const w = this.el.getBoundingClientRect().width;
    this.el.style.backgroundColor = this.colorAt(w / vw);
    requestAnimationFrame(() => this.paint());
  },

  mount() {
    // A document that has already finished loading has nothing left to report
    if (this.el || document.readyState === "complete") return null;
    const d = MudraConfig.defaults;
    this._stops = this.stops(d.progressColors);
    const el = document.createElement("div");
    el.id = "mudra-progress";
    el.style.cssText = [
      "position:fixed", "top:0", "left:0",
      `height:${d.progressHeight}px`, "width:0",
      `background-color:${this.colorAt(0)}`,
      "z-index:2147483647", "pointer-events:none",
      "transition:width 2.4s cubic-bezier(.08,.72,.24,1), opacity .3s ease-out",
    ].join(";");
    this.el = el;
    (document.documentElement || document.body).appendChild(el);
    // The fill creeps forward on its own: there is no progress API, only a
    // load event, and a bar that sits at 0% until the end reports nothing.
    requestAnimationFrame(() => { if (this.el) el.style.width = "72%"; });
    requestAnimationFrame(() => this.paint());
    MudraConfig.all().then((c) => this.restyle(c)).catch(() => {});
    if (document.readyState === "complete") this.finish();
    else window.addEventListener("load", () => this.finish(), { once: true });
    // A document that never finishes (streaming, hung socket) would leave the
    // bar parked at 72% forever; give it up after 20s.
    setTimeout(() => this.finish(), 20000);
    return el;
  },

  restyle(cfg) {
    if (!this.el || !cfg) return;
    const px = parseFloat(cfg.progressHeight);
    if (!(px > 0)) { // progressHeight 0 = no bar at all, not a zero-height div
      this.el.remove();
      this.el = null;
      return;
    }
    this.el.style.height = `${px}px`;
    this._stops = this.stops(cfg.progressColors);
  },

  finish() {
    if (!this.el || this._done) return;
    this._done = true;
    this.el.style.width = "100%";
    setTimeout(() => { if (this.el) this.el.style.opacity = "0"; }, 150);
    setTimeout(() => {
      if (this.el) this.el.remove();
      this.el = null;
    }, 800);
  },
};
