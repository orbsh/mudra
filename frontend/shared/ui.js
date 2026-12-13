// The console's controls, written once, in Solid.
//
// Why Solid and not leptos: the console window is a wasm app (`crates/mudra-panel`, leptos), but
// the bar lives in a content script, where a page's CSP can refuse a wasm instantiation. Two
// runtimes, one set of components: these are the JS half. `crates/mudra-panel/src/lib.rs` still
// draws the same shapes in leptos and is the reference — the class names, the glyphs, the card's
// geometry and the "picking the value you hold clears it" rule are copied from it line for line.
// When the console ports, it binds THIS file and the leptos copies retire; until then a change to a
// capsule or a fuse has to land in both, and that is the one duplication left on purpose.
//
// No templates and no JSX: `solid-js/html` parses its template with `innerHTML`, and a real page
// broke it (measured: `Cannot read properties of null (reading 'firstChild')` inside the parser on
// the first mount). These build their nodes with `createElement`/`createElementNS` and let Solid's
// signals drive only the parts that change — same reactivity, no runtime HTML parsing, so nothing on
// a page can refuse them.
//
// The runtime is `solid.js` next to this file: solid-js 1.9.9 bundled to one IIFE (global `Solid`)
// by esbuild, because a content script cannot `import`. Rebuild it with:
//   esbuild entry.js --bundle --format=iife --global-name=Solid --minify --outfile=solid.js
// where entry.js re-exports createSignal/createMemo/createEffect/createRoot/onCleanup and render from
// solid-js/web.
(() => {
  if (window.MudraUI) return;
  const { createSignal, createEffect, render } = window.Solid;
  if (!createSignal) throw new Error("MudraUI: frontend/shared/solid.js must load first");

  const svgNS = "http://www.w3.org/2000/svg";
  const el = (tag, props, ...kids) => {
    const n = document.createElement(tag);
    for (const k in props || {}) {
      const v = props[k];
      if (v == null) continue;
      if (k === "style") n.style.cssText = v;
      else if (k.startsWith("on")) n.addEventListener(k.slice(2).toLowerCase(), v);
      else n.setAttribute(k, v);
    }
    for (const kid of kids.flat()) {
      if (kid == null) continue;
      n.appendChild(kid.nodeType ? kid : document.createTextNode(String(kid)));
    }
    return n;
  };
  const clear = (node) => { while (node.firstChild) node.removeChild(node.firstChild); };

  // ---- the glyphs: one path per semantics, filled (see `rank_svg` in the console) ------------------
  const FLAME_VIEWBOX = "-6.5 -19 288 288";
  const GLYPH = {
    imp: ["0 0 24 24", "M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.12 2.12 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.12 2.12 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.12 2.12 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.12 2.12 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.12 2.12 0 0 0 1.597-1.16z"],
    rate: ["0 0 24 24", "M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5z"],
    urg: [FLAME_VIEWBOX, "M128 239C76 239 39 205 39 158c0-38 23-64 48-91 17-19 27-39 29-56 27 22 42 48 44 76 16-11 27-25 34-43 25 29 42 64 42 106 0 53-40 89-108 89Z"],
  };
  const svgOf = (viewBox, shapes) => {
    const s = document.createElementNS(svgNS, "svg");
    s.setAttribute("viewBox", viewBox);
    s.setAttribute("aria-hidden", "true");
    for (const sh of shapes) {
      const p = document.createElementNS(svgNS, sh.t);
      for (const k in sh) if (k !== "t") p.setAttribute(k, sh[k]);
      s.appendChild(p);
    }
    return s;
  };
  const filled = (d, viewBox) => svgOf(viewBox || "0 0 24 24", [{ t: "path", d, fill: "currentColor" }]);
  const rankMark = (kind) => {
    const g = GLYPH[kind] || GLYPH.urg;
    return filled(g[1], g[0]);
  };

  // ---- the read mark: a dot, a check, a ring -------------------------------------------------------
  // Three states in one control (`read_mark` in the console): unread → read → pinned → unread. Pinned
  // freezes the log below, so a click is the only way into it. Shapes copied from the console's own.
  const readGlyph = (read, pinned) => {
    if (pinned) {
      return svgOf("0 0 24 24", [
        { t: "circle", cx: "12", cy: "12", r: "8.4", stroke: "currentColor", "stroke-width": "1.9", fill: "none" },
        { t: "circle", cx: "12", cy: "12", r: "2.4", fill: "currentColor" },
      ]);
    }
    if (read) {
      return svgOf("0 0 24 24", [{
        t: "path", d: "M20 6 9 17l-5-5", fill: "none", stroke: "currentColor",
        "stroke-width": "2.6", "stroke-linecap": "round", "stroke-linejoin": "round",
      }]);
    }
    return svgOf("0 0 24 24", [{ t: "circle", cx: "12", cy: "12", r: "4.6", fill: "currentColor" }]);
  };

  const Mark = (props) => {
    const btn = el("button", { class: "rd", "data-hint": "unread — click to mark read" }, readGlyph(false, false));
    btn.addEventListener("click", (e) => { e.preventDefault(); e.stopPropagation(); props.onNext(); });
    createEffect(() => {
      const read = !!props.read();
      const pinned = !!props.pinned();
      btn.className = "rd" + (read && !pinned ? " done" : "") + (pinned ? " pin" : "");
      btn.dataset.hint = pinned ? "pinned — click to unpin" : read ? "read — click to pin" : "unread — click to mark read";
      clear(btn);
      btn.appendChild(readGlyph(read, pinned));
    });
    return btn;
  };

  // ---- the rating fuse -----------------------------------------------------------------------------
  // The chip is a readout (glyph with the value inside it); the card repeats it as its head and lists
  // five FIXED candidates, and the value you hold is the one that clears it. `place: "up"` is the bar's
  // only difference from a row's — there is no room below the bottom of a window.
  //
  // The card is a child of the root, so `mouseleave` on the root does not fire while the pointer is on
  // the card. The console anchors the same card to the chip's rect because its tree scrolls and clips;
  // the bar has nothing to escape.
  const RankFuse = (props) => {
    const [open, setOpen] = createSignal(false);
    const [hover, setHover] = createSignal(null);
    const [stash, setStash] = createSignal(null);
    const cur = () => props.value() | 0;
    const shown = () => (hover() != null ? hover() + 1 : cur());
    const has = () => shown() > 0;
    const chipTitle = props.quick
      ? "click to put it away, click again to bring it back"
      : props.label;
    const head = () => {
      const g = el("span", { class: "g" }, rankMark(props.kind));
      if (has()) g.appendChild(el("b", { class: "mark-n" }, String(shown())));
      return g;
    };
    // quick: the head is the toggle (a filter wants one click out and one back); a rating does not,
    // and keeps "click the notch you are on" as its way out — a star that vanishes under a mis-aimed
    // click is a value the reader has to re-enter.
    const toggle = () => {
      if (!props.quick) return;
      const now = cur();
      if (now > 0) { setStash(now); props.onSet(null); }
      else if (stash() != null) props.onSet(stash());
      setOpen(false);
    };
    const chip = () => {
      const c = el("span", { class: "thr " + (props.axisClass || ""), "data-hint": chipTitle }, head());
      c.addEventListener("click", (e) => { e.stopPropagation(); toggle(); });
      return c;
    };
    const chipHold = chip();
    const chipHead = chip();
    const picks = [1, 2, 3, 4, 5].map((n, i) => {
      const b = el("button", { class: "fuse-pick", "data-hint": props.label + " " + n }, rankMark(props.kind));
      b.addEventListener("mouseenter", () => setHover(i));
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        props.onSet(cur() === n ? null : n);
        setOpen(false);
      });
      return b;
    });
    const list = el("span", { class: "fuse-list" }, picks);
    list.addEventListener("mouseleave", () => setHover(null));
    // The card cannot live inside the bar: the strip is `overflow:hidden` (the url on the right
    // has to clip, not push the controls off the edge), so a child card is simply cut away. It
    // goes into a fixed layer under <body>, anchored to the chip's own rect — the console does the
    // same thing for the same reason (its tree scrolls and clips).
    const card = el("span", { class: "fuse-card" }, chipHead, list);
    const host = el("div", { class: "mudra-ui" });
    // the layer is a child of <body>, not of `.fuse`, so the tint does not inherit into it: the
    // head and the lit picks would lose their colour the moment the card left the strip
    host.style.cssText = "position:fixed;z-index:2147483647;display:none;--tint:" + (props.tint || "currentColor");
    host.appendChild(card);
    let closeT = 0;
    const cancel = () => { if (closeT) { clearTimeout(closeT); closeT = 0; } };
    const scheduleClose = () => {
      cancel();
      closeT = setTimeout(() => { setOpen(false); setHover(null); }, 160);
    };
    const place = () => {
      // The card's head must land on the chip's own box: bottom edge flush with the chip's top,
      // left edge on the chip's left — the console's card is anchored to the rect for the same
      // reason. Only a card that would leave the window is nudged, and then sideways only.
      const r = chipHold.getBoundingClientRect();
      const w = host.offsetWidth || 120;
      const h = host.offsetHeight || 24;
      const up = props.place !== "down";
      host.style.left = Math.max(2, Math.min(r.left, window.innerWidth - w - 2)) + "px";
      host.style.top = (up ? r.top - h : r.bottom) + "px";
    };
    const root = el("span", {
      class: "fuse " + (props.axisClass || ""),
      style: "--tint:" + (props.tint || "currentColor"),
    }, chipHold);
    root.addEventListener("mouseenter", () => { cancel(); setOpen(true); });
    root.addEventListener("mouseleave", scheduleClose);
    host.addEventListener("mouseenter", cancel);
    host.addEventListener("mouseleave", scheduleClose);

    createEffect(() => {
      const lit = hover() != null ? hover() : cur();
      const base = "thr " + (props.axisClass || "");
      chipHold.className = base + (cur() > 0 ? " on" : "");
      chipHead.className = base + (has() ? " on" : "");
      card.className = "fuse-card";
      for (let i = 0; i < picks.length; i++) picks[i].className = "fuse-pick" + (i < lit ? " lit" : "");
      if (open()) {
        if (!host.isConnected) document.body.appendChild(host);
        host.style.display = "block";
        place();
      } else {
        host.style.display = "none";
        host.remove();
      }
      clear(chipHold);
      chipHold.appendChild(head());
      clear(chipHead);
      chipHead.appendChild(head());
    });
    return root;
  };

  // ---- the tag capsule: a path in cells -------------------------------------------------------------
  // Same markup as `tag_forest::capsule_html` and the console's capsule: one cell per segment, the leaf
  // named, the ✕ floating over the left edge (laid out, it would leave the hole its hiding saves).
  const Capsule = (props) => {
    const node = el("span", { class: "capsule", "data-hint": props.path });
    const all = String(props.path || "").split("::").filter(Boolean);
    const last = all.length - 1;
    // `leafOnly` is the row's rule (tag_forest::capsule with leaf_only): the capsule names the tag,
    // and a path is named by its last segment. The whole path lives in the hint and the menu.
    const segs = props.leafOnly === false ? all : all.slice(Math.max(0, last));
    segs.forEach((s) => node.appendChild(
      el("span", { class: "seg" + (all[last] === s ? " leaf" : "") }, s),
    ));
    if (props.onRemove) {
      const x = el("span", { class: "cp-x", "data-hint": "remove " + props.path }, "✕");
      x.addEventListener("click", (e) => { e.preventDefault(); e.stopPropagation(); props.onRemove(); });
      node.appendChild(x);
    }
    return node;
  };

  const Plus = (props) => {
    const b = el("button", { class: "plus-b", "data-hint": props.title || "add a tag" },
      svgOf("0 0 12 12", [{
        t: "path", d: "M6 2.6v6.8M2.6 6h6.8", fill: "none", stroke: "currentColor",
        "stroke-width": "1.3", "stroke-linecap": "round",
      }]));
    b.addEventListener("click", (e) => { e.preventDefault(); e.stopPropagation(); props.onClick(b); });
    return b;
  };

  // ---- the bar's left cluster: one Solid app, mounted into a hole the bar leaves for it ------------
  // The bar (lib.js) knows how to talk to the daemon; this file knows how a mark, a rating and a
  // capsule look. `state()` returns `{ read, pinned, importance, urgency, tags, tagIds }`, or null on
  // a page mudrad does not track.
  // ---- the tag pill --------------------------------------------------------------------------------
  // The console's row holds its tags in one pill: `.tags` is an 18px frame with 1px of padding, the
  // capsules inside wear no border of their own (a box in a box at this size reads as two tags), and
  // the `＋` is a round 14px button with its own hairline — so an empty strip still shows one ring,
  // and a filled one shows two around the mark. Copied from styles.css, not invented.
  const TagPill = (props) => {
    const s = () => props.state() || {};
    // the mount root carries the scope class: `.mudra-ui` is display:contents there, so the pill
    // inside stays a flex box while every rule keyed on `.mudra-ui` still reaches it
    const scope = el("span", { class: "mudra-ui", style: "display:contents" });
    const pill = el("span", { class: "tags-pill" });
    const list = el("span", { class: "tags-list" });
    const add = el("button", { class: "b-add", "data-hint": props.title || "add a tag" },
      svgOf("0 0 12 12", [{
        t: "path", d: "M6 2.6v6.8M2.6 6h6.8", fill: "none", stroke: "currentColor",
        "stroke-width": "1.3", "stroke-linecap": "round",
      }]));
    add.addEventListener("click", (e) => { e.preventDefault(); e.stopPropagation(); props.onAdd(add); });
    pill.append(list, add);
    createEffect(() => {
      const st = props.state();
      pill.style.display = st ? "inline-flex" : "none";
      scope.style.display = st ? "contents" : "none";
      clear(list);
      if (!st) return;
      const ids = st.tagIds || [];
      (st.tags || []).forEach((path, i) => list.appendChild(Capsule({
        path, leafOnly: true,
        onRemove: ids[i] != null ? () => props.onTags(ids.filter((_, k) => k !== i)) : null,
      })));
    });
    scope.appendChild(pill);
    return scope;
  };

  const Controls = (props) => {
    const s = () => props.state() || {};
    const root = el("span", { class: "mudra-ui", style: "display:contents" });
    root.append(
      Mark({ read: () => s().read, pinned: () => s().pinned, onNext: () => props.onNext() }),
      RankFuse({
        kind: "imp", label: "importance", axisClass: "imp",
        tint: "oklch(0.78 0.14 75)", place: "up",
        value: () => s().importance || 0,
        onSet: (v) => props.onRank("importance", v),
      }),
      RankFuse({
        kind: "urg", label: "urgency", axisClass: "urg",
        tint: "oklch(0.63 0.19 28.7)", place: "up",
        value: () => s().urgency || 0,
        onSet: (v) => props.onRank("urgency", v),
      }),
    );
    createEffect(() => {
      root.style.display = props.state() ? "contents" : "none";
    });
    return root;
  };

  // ---- the tag picker: the forest, one level at a time --------------------------------------------
  // The console's picker is a column menu: a root row only opens its level (a root is a path prefix,
  // not a tag), a row inside a level is a pick, and `›` opens the row's children. The console unfolds
  // the child column beside the parent on hover; the bar has no room beside anything, so it walks one
  // column and offers `‹` back. Same markup (`.menu > .menu-body`, `.frow > .fitem + .fgo`), same
  // rules: two verbs, two hit areas — picking a parent stays possible while its children are one
  // click away.
  const TagPicker = (props) => {
    // props: { rows: [{id, name, path, pick}], chosen: () => Set, onToggle(id) }
    const [levels, setLevels] = createSignal([""]);
    const at = (p) => (props.rows() || [])
      .filter((r) => (p ? r.path.startsWith(p + "::") : true))
      .filter((r) => !(p ? r.path.slice(p.length + 2) : r.path).includes("::"));
    const hasKids = (r) => (props.rows() || []).some((o) => o.path.startsWith(r.path + "::"));
    const openAt = (idx, path) => setLevels(levels().slice(0, idx + 1).concat([path]));
    const menu = el("div", { class: "menu cascade" });
    createEffect(() => {
      clear(menu);
      const chosen = props.chosen() || new Set();
      levels().forEach((p, idx) => {
        const col = el("div", { class: "menu-col" });
        const rows = at(p);
        if (!rows.length) col.appendChild(el("div", { class: "mempty" }, "no tags here"));
        for (const r of rows) {
          const pickable = r.pick !== false;
          const item = el("button", {
            class: "fitem" + (p && pickable && chosen.has(r.id) ? " on" : ""),
            "data-hint": r.path,
          }, r.name || r.path.split("::").pop());
          item.addEventListener("click", (e) => {
            e.stopPropagation();
            if (!p || !pickable) { openAt(idx, r.path); return; }
            props.onToggle(r.id);
          });
          const row = el("div", { class: "frow" }, item);
          if (hasKids(r)) {
            const go = el("button", { class: "fgo", "data-hint": "open " + r.path }, "›");
            go.addEventListener("click", (e) => { e.stopPropagation(); openAt(idx, r.path); });
            row.appendChild(go);
          }
          col.appendChild(row);
        }
        menu.appendChild(col);
      });
    });
    return menu;
  };

  // a floating picker: fixed above the anchor, closed by Escape or a click outside
  const openPicker = (anchor, opts) => {
    style();
    const [rows, setRows] = createSignal(opts.rows || []);
    const [chosen, setChosen] = createSignal(opts.chosen || new Set());
    const host = el("div", { class: "mudra-ui" });
    // `display:block` is not decoration: `.mudra-ui` is `display:contents` (the strip's cluster is
    // laid out by the bar), and `contents` ignores `position`, which would drop the layer back into
    // the page's flow — a full-width menu under the article instead of a card above the bar.
    host.style.cssText = "position:fixed;z-index:2147483647;display:block";
    document.body.appendChild(host);
    render(() => TagPicker({
      rows, chosen,
      onToggle: (id) => {
        const cur = chosen();
        const next = new Set(cur);
        if (next.has(id)) next.delete(id); else next.add(id);
        setChosen(next);
        opts.onToggle(id);
      },
    }), host);
    const place = () => {
      const r = anchor.getBoundingClientRect();
      const w = host.offsetWidth || 180;
      const left = Math.max(4, Math.min(r.left, window.innerWidth - w - 4));
      host.style.left = left + "px";
      host.style.bottom = (window.innerHeight - r.top + 4) + "px";
    };
    place();
    const onDoc = (e) => { if (!host.contains(e.target) && e.target !== anchor) close(); };
    const onKey = (e) => { if (e.key === "Escape") { e.preventDefault(); close(); } };
    const close = () => {
      document.removeEventListener("mousedown", onDoc, true);
      document.removeEventListener("keydown", onKey, true);
      host.remove();
      if (opts.onClose) opts.onClose();
    };
    setTimeout(() => {
      document.addEventListener("mousedown", onDoc, true);
      document.addEventListener("keydown", onKey, true);
    }, 0);
    return { setRows: (r) => setRows(r), setChosen: (c) => setChosen(c), close };
  };

  // ---- the stylesheet: the console's grammar, scoped so a page cannot inherit it -------------------
  // Copied from crates/mudra-panel/styles.css (.capsule/.seg/.cp-x, .fuse/.fuse-card/.fuse-pick,
  // .g/.mark-n, .rd, .plus) with the strip's own sizes: the bar is 16px tall, the console's chips are
  // 18. Class names are identical on purpose — one component, two hosts; the day the console binds
  // this file, that section of its stylesheet retires.
  let styled = false;
  const style = () => {
    if (styled) return;
    styled = true;
    const css = `
.mudra-ui { display: contents; }
/* The roles, named as the console names them, painted with the strip's palette. Geometry is copied
   from crates/mudra-panel/styles.css; only the colours differ, because the console is paper and this
   is a translucent strip over someone else's page. */
.mudra-ui { display: contents;
  --m-line: color-mix(in oklab, currentColor 26%, transparent);
  --m-chip: color-mix(in oklab, currentColor 13%, transparent);
  --m-muted: color-mix(in oklab, currentColor 58%, transparent);
  --m-bg: var(--mudra-cmd-bg, oklch(0.22 0.01 60));
  --m-sel: oklch(0.72 0.11 215.8);
  --m-on: oklch(0.78 0.14 75);
  --m-red: oklch(0.65 0.19 28);
  --m-green: oklch(0.75 0.13 140); }

/* ---- the tag pill: `.tags` in styles.css, 18px there, 16 here (the strip's own row) -------------- */
.mudra-ui .tags-pill { display: inline-flex; align-items: center; gap: 1px; flex: 0 1 auto;
  min-width: 0; height: 16px; box-sizing: border-box; padding: 1px;
  border: 1px solid var(--m-line); border-radius: 8px; }
.mudra-ui .tags-list { display: inline-flex; align-items: center; gap: 1px; min-width: 0; overflow: hidden; }

/* ---- capsule: `.tags .capsule` — no frame of its own, the pill is the frame ----------------------- */
.mudra-ui .capsule { position: relative; display: inline-flex; align-items: stretch; flex: 0 0 auto;
  height: 13px; font-size: 10.5px; line-height: 1; color: inherit;
  background: var(--m-chip); border: none; border-radius: 6px; overflow: hidden; }
.mudra-ui .capsule > .seg { display: flex; align-items: center; height: auto; padding: 0 7px; white-space: nowrap; }
.mudra-ui .capsule > .seg.leaf { background: oklch(0.72 0.11 215.8 / 0.18); }
/* the ✕ floats over the left edge (laid out it would leave the hole its hiding saves) */
.mudra-ui .capsule > .cp-x { position: absolute; left: 1px; top: 50%; transform: translateY(-50%);
  width: 12px; height: 12px; display: flex; align-items: center; justify-content: center;
  background: var(--m-chip); border-radius: 50%; border: none; padding: 0;
  color: var(--m-red); font-size: 9px; line-height: 1; cursor: pointer; opacity: 0; }
.mudra-ui .capsule:hover > .cp-x, .mudra-ui .capsule:focus-within > .cp-x { opacity: 1; }

/* the circled ＋ wears the capsule's edge: empty, the pill shows two frames, which is the truth */
.mudra-ui .b-add { width: 13px; height: 13px; flex: 0 0 auto; padding: 0; margin: 0;
  display: inline-flex; align-items: center; justify-content: center; cursor: pointer;
  color: var(--m-green); background: var(--m-chip); border-radius: 50%;
  border: 1px solid var(--m-line); }
.mudra-ui .b-add:hover { border-color: var(--m-sel); }
.mudra-ui .b-add svg { width: 8px; height: 8px; display: block; }

/* ---- the mark: `.thr` is a framed readout, the number sits inside the glyph ----------------------- */
.mudra-ui .fuse { display: inline-flex; position: relative; }
.mudra-ui .thr { display: inline-flex; align-items: center; gap: 1px; flex: 0 0 auto;
  height: 16px; box-sizing: border-box; padding: 0 5px; cursor: pointer;
  color: var(--m-muted); background: none;
  border: 1px solid var(--m-line); border-radius: 5px; }
.mudra-ui .thr:hover { color: inherit; border-color: var(--m-sel); }
.mudra-ui .thr.on { color: var(--tint); border-color: var(--tint); background: var(--m-chip); }
.mudra-ui .thr svg { width: 13px; height: 13px; display: block; }
.mudra-ui .thr b { font-weight: 600; }
.mudra-ui .g { position: relative; display: inline-flex; align-items: center; color: inherit; }
.mudra-ui .g svg { width: 13px; height: 13px; display: block; }
/* The number is the surface showing through the mark; the halo is the mark's own colour, so a thin
   flame and a solid star both carry a readable digit. */
.mudra-ui .mark-n { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center;
  font-size: 8px; font-weight: 700; line-height: 1; color: var(--m-bg);
  text-shadow: 0 0 1px var(--tint), 0 0 2px var(--tint); pointer-events: none; }

/* ---- the card: `.fuse-card` — head on top, the ladder under it, its bottom edge on the chip -------- */
.mudra-ui .fuse-card { display: flex; flex-direction: column; align-items: flex-start;
  background: var(--m-bg); border-radius: 6px; padding: 0 0 3px; color: inherit;
  backdrop-filter: blur(var(--mudra-blur, 12px)) saturate(1.4);
  -webkit-backdrop-filter: blur(var(--mudra-blur, 12px)) saturate(1.4);
  box-shadow: 0 0 0 1px var(--m-line), 0 6px 16px oklch(0 0 0 / 0.28); }
/* the chip in the card is the same box as the chip in the line; only the edge belongs to the card,
   and the pointer resting on it must not light a ring inside it */
.mudra-ui .fuse-card > .thr { border-color: transparent; border-radius: 6px 6px 0 0; }
.mudra-ui .fuse-card > .thr:hover { border-color: transparent; color: var(--m-muted); }
.mudra-ui .fuse-card > .thr.on { color: var(--tint); border-color: var(--tint); background: transparent; }
.mudra-ui .fuse-list { align-self: stretch; display: flex; flex-direction: column; align-items: center;
  padding: 1px 0 0; }
/* no padding and no gap: the marks touch, so the lit run reads as one bar of ink */
.mudra-ui .fuse-pick { position: relative; background: none; border: none; padding: 0; cursor: pointer;
  color: var(--m-muted); display: flex; justify-content: center; }
.mudra-ui .fuse-pick svg { width: 13px; height: 13px; display: block; }
.mudra-ui .fuse-pick.lit { color: var(--tint); }

/* ---- read mark: `.rd` — the dot nobody has finished, then a faint check, then the pinned ring ------ */
.mudra-ui .rd { flex: 0 0 auto; display: inline-flex; align-items: center; justify-content: center;
  width: 13px; height: 13px; padding: 0; margin: 0 3px 0 0; background: none; border: none;
  cursor: pointer; color: var(--m-sel); }
.mudra-ui .rd svg { width: 11px; height: 11px; display: block; }
.mudra-ui .rd.done { color: var(--m-line); }
.mudra-ui .rd.pin { color: var(--m-on); }
.mudra-ui .rd:hover { color: inherit; }

.mudra-ui .menu { color: inherit; border-radius: 8px; min-width: 170px; max-height: 46vh;
  overflow: auto; padding: 2px;
  background: var(--mudra-cmd-bg, oklch(0.2 0 0));
  backdrop-filter: blur(var(--mudra-blur, 12px)) saturate(1.4);
  -webkit-backdrop-filter: blur(var(--mudra-blur, 12px)) saturate(1.4);
  box-shadow: 0 0 0 1px color-mix(in oklab, currentColor 30%, transparent), 0 8px 24px oklch(0 0 0 / 0.3); }
.mudra-ui .menu.cascade { display: flex; align-items: flex-start; gap: 2px; }
.mudra-ui .menu-col { display: flex; flex-direction: column; gap: 1px; min-width: 118px;
  max-height: 44vh; overflow: auto; padding: 3px; }
.mudra-ui .menu-col + .menu-col { border-left: 1px solid color-mix(in oklab, currentColor 14%, transparent); }
.mudra-ui .frow { display: flex; align-items: stretch; }
.mudra-ui .fitem { flex: 1 1 auto; text-align: left; background: none; border: 0; color: inherit;
  font: inherit; font-size: 11px; padding: 3px 6px; border-radius: 4px; cursor: pointer;
  white-space: nowrap; }
.mudra-ui .frow:hover > .fitem, .mudra-ui .fitem:hover {
  background: color-mix(in oklab, currentColor 14%, transparent); }
.mudra-ui .fitem.on { background: oklch(0.725 0.143 77.7); color: oklch(0.344 0.007 48.5); font-weight: 600; }
.mudra-ui .fgo { flex: 0 0 auto; align-self: center; width: 16px; background: none; border: 0;
  color: inherit; opacity: 0.6; font-size: 12px; line-height: 1; cursor: pointer; padding: 0; }
.mudra-ui .fgo:hover { opacity: 1; }
.mudra-ui .mback { text-align: left; background: none; border: 0; color: inherit; opacity: 0.75;
  font: inherit; font-size: 11px; padding: 2px 6px; cursor: pointer; margin-bottom: 2px;
  border-bottom: 1px solid color-mix(in oklab, currentColor 16%, transparent); }
.mudra-ui .mempty { opacity: 0.6; font-size: 11px; padding: 4px 6px; }
.mudra-ui .plus-b { background: none; border: 0; padding: 0 1px; margin: 0; cursor: pointer;
  color: inherit; opacity: 0.45; display: inline-flex; align-items: center; }
.mudra-ui .plus-b:hover { opacity: 1; }
.mudra-ui .plus-b svg { width: 10px; height: 10px; display: block; }
`;
    const node = document.createElement("style");
    node.id = "mudra-ui-style";
    node.textContent = css;
    (document.head || document.documentElement).appendChild(node);
  };

  // mount a Solid app into a plain element; returns the setter for its one input
  const mount = (target, props, app) => {
    style();
    const [state, setState] = createSignal(props.state ? props.state() : null);
    render(() => app({ ...props, state }), target);
    return { set: (v) => setState(v) };
  };

  window.MudraUI = { Mark, RankFuse, Capsule, Plus, Controls, TagPill, TagPicker, openPicker, mount, style, rankMark };
})();
