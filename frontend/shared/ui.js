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
      const c = el("span", { class: props.chipClass + " " + (props.axisClass || ""), "data-hint": chipTitle }, head());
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
    host.style.cssText = "position:fixed;z-index:2147483647;display:none";
    host.appendChild(card);
    let closeT = 0;
    const cancel = () => { if (closeT) { clearTimeout(closeT); closeT = 0; } };
    const scheduleClose = () => {
      cancel();
      closeT = setTimeout(() => { setOpen(false); setHover(null); }, 160);
    };
    const place = () => {
      const r = chipHold.getBoundingClientRect();
      const w = host.offsetWidth || 120;
      const h = host.offsetHeight || 24;
      const up = props.place !== "down";
      host.style.left = Math.max(4, Math.min(r.left, window.innerWidth - w - 4)) + "px";
      host.style.top = (up ? r.top - h - 4 : r.bottom + 4) + "px";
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
      const base = props.chipClass + " " + (props.axisClass || "");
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
    const segs = String(props.path || "").split("::").filter(Boolean);
    segs.forEach((s, i) => node.appendChild(
      el("span", { class: "seg" + (i === segs.length - 1 ? " leaf" : "") }, s),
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
  const TagLine = (props) => {
    // The page's tags, drawn where a name would go: before the title, at the very left of the
    // strip. Empty means empty — the line takes no room at all, so a page with no tags starts
    // with its title rather than with a gap.
    const s = () => props.state() || {};
    const root = el("span", { class: "mudra-ui mudra-tags", style: "display:contents" });
    createEffect(() => {
      const st = props.state();
      root.style.display = st ? "contents" : "none";
      clear(root);
      if (!st) return;
      const ids = st.tagIds || [];
      (st.tags || []).forEach((path, i) => root.appendChild(Capsule({
        path,
        onRemove: ids[i] != null ? () => props.onTags(ids.filter((_, k) => k !== i)) : null,
      })));
      root.style.display = (st.tags || []).length ? "contents" : "none";
    });
    return root;
  };

  const Controls = (props) => {
    const s = () => props.state() || {};
    const root = el("span", { class: "mudra-ui", style: "display:contents" });
    root.append(
      Mark({ read: () => s().read, pinned: () => s().pinned, onNext: () => props.onNext() }),
      RankFuse({
        kind: "imp", label: "importance", chipClass: "rk", axisClass: "imp",
        tint: "oklch(0.78 0.14 75)", place: "up",
        value: () => s().importance || 0,
        onSet: (v) => props.onRank("importance", v),
      }),
      RankFuse({
        kind: "urg", label: "urgency", chipClass: "rk", axisClass: "urg",
        tint: "oklch(0.63 0.19 28.7)", place: "up",
        value: () => s().urgency || 0,
        onSet: (v) => props.onRank("urgency", v),
      }),
      Plus({ onClick: (anchor) => props.onAdd(anchor) }),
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
.mudra-ui .capsule { position: relative; display: inline-flex; align-items: stretch; flex: 0 0 auto;
  height: 13px; font-size: 10.5px; line-height: 1; color: inherit;
  background: color-mix(in oklab, currentColor 10%, transparent);
  border: 1px solid color-mix(in oklab, currentColor 16%, transparent);
  border-radius: 7px; overflow: hidden; }
.mudra-ui .capsule > * { display: flex; align-items: center; height: auto; padding: 0 5px; white-space: nowrap; }
.mudra-ui .capsule .seg + .seg { border-left: 1px solid color-mix(in oklab, currentColor 16%, transparent); }
.mudra-ui .capsule .seg.leaf { background: color-mix(in oklab, currentColor 8%, transparent); }
.mudra-ui .capsule > .cp-x { position: absolute; left: 1px; top: 50%; transform: translateY(-50%);
  width: 11px; height: 11px; display: flex; align-items: center; justify-content: center;
  border-radius: 50%; background: var(--mudra-bar-bg, oklch(0.2 0 0)); opacity: 0;
  font-size: 8px; line-height: 1; cursor: pointer; }
.mudra-ui .capsule:hover > .cp-x, .mudra-ui .capsule:focus-within > .cp-x { opacity: 1; }
.mudra-ui .fuse { display: inline-flex; position: relative; }
.mudra-ui .rk.hidden { visibility: hidden; }
.mudra-ui .rk { position: relative; display: inline-flex; align-items: center; flex: 0 0 auto;
  padding: 0 1px; cursor: pointer; }
.mudra-ui .rk .g { color: currentColor; opacity: 0.45; }
.mudra-ui .rk.on .g { color: var(--tint); opacity: 1; }
.mudra-ui .fuse-card > .rk.on { background: color-mix(in oklab, currentColor 12%, transparent); border-radius: 5px; }
.mudra-ui .g { position: relative; display: inline-flex; align-items: center; color: inherit; }
.mudra-ui .g svg { width: 12px; height: 12px; display: block; }
.mudra-ui .mark-n { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center;
  font-size: 7.5px; font-weight: 700; line-height: 1; color: var(--mudra-bar-bg, oklch(0.2 0 0));
  text-shadow: 0 0 1px var(--tint), 0 0 2px var(--tint); pointer-events: none; }
.mudra-ui .fuse-card { display: flex; flex-direction: column-reverse; align-items: center; gap: 1px;
  padding: 3px 4px; background: var(--mudra-bar-bg, oklch(0.2 0 0)); color: inherit;
  box-shadow: 0 0 0 1px color-mix(in oklab, currentColor 22%, transparent), 0 6px 16px oklch(0 0 0 / 0.25);
  border-radius: 6px; }
.mudra-ui .fuse-list { display: flex; flex-direction: column-reverse; align-items: center; }
.mudra-ui .fuse-pick { position: relative; background: none; border: none; padding: 0; cursor: pointer;
  color: currentColor; opacity: 0.35; display: flex; justify-content: center; }
.mudra-ui .fuse-pick svg { width: 13px; height: 13px; display: block; }
.mudra-ui .fuse-pick.lit { color: var(--tint); opacity: 1; }
.mudra-ui .rd { background: none; border: 0; padding: 0 1px; margin: 0; cursor: pointer;
  color: currentColor; opacity: 0.45; display: inline-flex; align-items: center; }
.mudra-ui .rd svg { width: 11px; height: 11px; display: block; }
.mudra-ui .rd.done { opacity: 0.6; }
.mudra-ui .rd.pin { color: inherit; opacity: 1; font-weight: 700; }
.mudra-ui .rd:hover { opacity: 1; }
.mudra-ui .menu { background: var(--mudra-bar-bg, oklch(0.2 0 0)); color: inherit;
  border: 1px solid color-mix(in oklab, currentColor 22%, transparent); border-radius: 8px;
  min-width: 170px; max-height: 46vh; overflow: auto; padding: 4px;
  box-shadow: 0 8px 24px oklch(0 0 0 / 0.25); }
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
.mudra-ui .fitem.on { background: color-mix(in oklab, currentColor 30%, transparent); font-weight: 600; }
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

  window.MudraUI = { Mark, RankFuse, Capsule, Plus, Controls, TagLine, TagPicker, openPicker, mount, style, rankMark };
})();
