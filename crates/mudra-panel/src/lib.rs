//! mudra-panel — the console UI as leptos CSR wasm (R2 slice 2).
//!
//! Two channels, one daemon: the WS (:9300) is the delta push — the only
//! push, and it carries the rows a write moved (`remote.rs`,
//! ADR-console-delta-push), so the panel patches its signals by id instead of
//! re-reading. Every read that needs server-side tree shaping (/forest,
//! /ctx_pages, /shot) and every write rides mudrad's control HTTP (:8899,
//! `http` module). A full pull happens on start, on reconnect, and when the
//! server says frames were missed.
//!
//! Behavior spec: `frontend/ui/src/app.js` (the zero-build Solid panel)
//! at the retired Python tree's last commit (history). Local view
//! state (filters/collapsed/sortNew) rides okm's `LocalStorageStore`
//! (ADR-0028 consumer half, `uistate.rs`) — reload keeps it, the node
//! stays the only business-data owner.
//!
//! Three surfaces share the shell: the page tree (default), the event
//! log (`events.rs`, ns 8) and the hook list (`hooks.rs`, ns 9). Only
//! the tree has panel-visible state — both other collections are
//! epoch-silent, so those views carry their own re-read on top of the
//! shared epoch hint.
//!
//! Reactivity contract (the Solid lesson, in leptos terms): a re-pull
//! replaces the whole signal payload with fresh allocations, so `For`
//! keys on the `Arc` pointer identity make every row rebuild; row
//! closures therefore compute their content from the snapshot they were
//! built with (the JS panel's memo-rebuild did the same).

// Unit tests may use the unwrap/panic vocabulary the production targets are
// denied (a panicking test is a failing test). `cfg(test)` is on only for this
// crate's own test build; `tests/` crates set the same line at their own root.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unwrap_in_result,
        clippy::panic_in_result_fn
    )
)]
pub mod adblock;
pub mod event;
pub mod extractor;
pub mod hook;
pub mod http;
pub mod remote;
pub mod schema;
pub mod setting;
pub mod tag;
pub mod uistate;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use leptos::prelude::*;
use leptos::wasm_bindgen::JsCast;
use leptos::wasm_bindgen::closure::Closure;
use leptos::web_sys::HtmlElement;
use wasm_bindgen_futures::spawn_local;

use http::{PageInfo, TagNode};
use remote::WsLink;
use tag_forest::leptos as tf;

/// trunk entry point: render `App` into the document body (index.html
/// carries no wrapper element — the panel root is its own `.panel` div).
pub fn mount() {
    leptos::mount::mount_to_body(App);
}

type Pages = Arc<Vec<std::sync::Arc<PageInfo>>>;
type Roots = Arc<Vec<TagNode>>;
type IdMap = Arc<HashMap<u32, std::sync::Arc<TagNode>>>;
type Leaves = Arc<Vec<(u32, String)>>;

/// One row of the built page tree: the page, its nesting level, its
/// children (already filtered/sorted), whether its subtree is expanded.
#[derive(Clone)]
struct Node {
    p: std::sync::Arc<PageInfo>,
    kids: Vec<Node>,
    open: bool,
}

/// The derived indexes of the tag forest (JS `indexTagTree`'s byId / allLeaves
/// / rankRoots triple), rebuilt from one root list.
///
/// `/forest` and a delta's root subtree both land here, so a patched tree and a
/// pulled one index the same — the panel never re-derives a tree shape.
type ForestIndex = (HashMap<u32, Arc<TagNode>>, Vec<(u32, String)>);

/// Urgency's glyph: a flame, eight curve commands, drawn on 256 units.
///
/// The path is the one the reader picked, verbatim. Only its box is ours: the
/// drawing sits in 0..239 with uneven margins, and in a 256 box its ink stood
/// 11.58px tall at 13px against the star's 10.33 — a head taller, which is what
/// "looks bigger" means for a mark that has to share a row with another. Padding
/// the box to 288 and centring it on the ink (`-6.5 -19`) puts the flame at
/// 8.89 x 10.29: the star's height exactly, 11% lighter overall.
///
/// Earlier drafts here were built from the emoji (reading as an onion, then an
/// apple), from `bi-fire` at 0.83 (round enough to be fruit) and at 0.61 (narrow
/// enough to stop being fire). What this one has going for it is the notch
/// between its two lobes, and the asymmetry that survives when the notch merges.
const FLAME_VIEWBOX: &str = "-6.5 -19 288 288";
const FLAME: &str = "M128 239C76 239 39 205 39 158c0-38 23-64 48-91 17-19 27-39 29-56 27 22 42 48 44 76 16-11 27-25 34-43 25 29 42 64 42 106 0 53-40 89-108 89Z";

/// The three marks as inline SVG, not characters: a text glyph's ink size is the
/// font's business (the heart drew small, the emoji drew wide), and an emoji's
/// colour cannot be set from CSS at all. `currentColor` everywhere, so one
/// `color` rule drives both the icon and the ladder. Star and heart are Lucide
/// paths (ISC), filled; the flame is `FLAME` above.
fn rank_svg(kind: &'static str) -> impl IntoView {
    // a solid five-point star: importance. Lucide's outline, filled.
    let star = "M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.12 2.12 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.12 2.12 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.12 2.12 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.12 2.12 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.12 2.12 0 0 0 1.597-1.16z";
    let heart = "M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5z";
    match kind {
        "imp" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d=star fill="currentColor"/></svg>
        }
        .into_any(),
        "rate" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d=heart fill="currentColor"/></svg>
        }
        .into_any(),
        _ => view! {
            <svg viewBox=FLAME_VIEWBOX aria-hidden="true"><path d=FLAME fill="currentColor"/></svg>
        }
        .into_any(),
    }
}

/// The rating mark and the card it opens — the same fusion the palette uses: the chip is a readout
/// (the glyph with its value inside it) and the card repeats it as its head and lists five FIXED
/// candidates. The mark written 2 is always 2; nothing is renumbered by the selection, and picking
/// the number you already hold is the way back to none.
///
/// `horizontal` is the only difference between the header's two controls and a row's: the header
/// opens downwards, a row's meta line opens to the right. Small to large, away from the chip, either
/// way — the candidate nearest the head is the smallest step.
fn rank_fuse<K, S>(
    kind: &'static str,
    label: &'static str,
    chip_class: &'static str,
    axis_class: &'static str,
    // `tint`: the colour of the mark and of the run it lights — ONE colour for both, and a SEMANTIC
    // one rather than the UI's accent: importance is amber the way a mark is amber, urgency red the
    // way a warning is red. Any CSS colour is taken (`var(--on)`, an oklch literal, a named
    // colour), because a new semantics may bring its own. Declared at the call site, not in the
    // stylesheet: the stylesheet knows how the mark is drawn, the page knows what the number means.
    tint: &'static str,
    horizontal: bool,
    // `quick`: the head chip becomes the toggle — one click puts the value away and keeps it, the
    // next puts it back. A filter wants that (out of the way in one click, back where it was in
    // another); a rating does not, and keeps the slower "click the notch you are on" as its way out,
    // because a star that vanishes under a mis-aimed click is a value the reader has to re-enter.
    quick: bool,
    cur: K,
    set: S,
) -> AnyView
where
    K: Fn() -> u8 + Copy + Send + Sync + 'static,
    S: Fn(Option<u8>) + Clone + Send + Sync + 'static,
{
    let (at, set_at) = signal(Option::<(f64, f64)>::None);
    // Which candidate the pointer is on, as an index: the fill counts from the chip outwards, so it
    // follows the order the marks are laid in and not their values.
    let (hover, set_hover) = signal(Option::<usize>::None);
    // What the quick toggle put away. A gesture's memory, never sent: the next toggle overwrites it,
    // so what comes back is always the value that was just dropped.
    let (stash, set_stash) = signal(Option::<u8>::None);
    // What the mark reads: the value in place, or — while the pointer is on a candidate — the value
    // that candidate would commit. Both are self-consistent; this one wins because a person scores
    // the thing itself rather than an adjustment to a previous score, and most score once — on that
    // first pass "the previous score" would put a zero in the only spot a number can have.
    let shown = move || hover.get().map_or(cur(), |h| (h as u8) + 1);
    let has = move || shown() > 0;
    // the mark with the value in it; built twice (the hold and the card's head) from one closure,
    // so both are the same code and the same box
    let head = move || {
        view! {
            <span class="g">
                {rank_svg(kind)}
                <Show when=has fallback=|| ()>
                    <b class="mark-n">{shown}</b>
                </Show>
            </span>
        }
        .into_any()
    };
    let head_hold = head();
    let head_card = head();

    let picks = {
        let set = set.clone();
        move || {
            (1u8..=5)
                .enumerate()
                .map(|(i, n)| {
                    let set = set.clone();
                    view! {
                        <button
                            class="fuse-pick"
                            // The marks carry no number: "how much" is how many of them are lit, and
                            // the lit run is the one from the chip out to the pointer.
                            class:lit=move || i < hover.get().map_or(cur() as usize, |h| h + 1)
                            title=format!("{label} {n}")
                            on:mouseenter=move |_: leptos::ev::MouseEvent| set_hover.set(Some(i))
                            on:click=move |e: leptos::ev::MouseEvent| {
                                e.stop_propagation();
                                set(if cur() == n { None } else { Some(n) });
                                set_at.set(None);
                            }
                        >
                            {rank_svg(kind)}
                        </button>
                    }
                    .into_any()
                })
                .collect::<Vec<_>>()
        }
    };

    let open = move |e: leptos::ev::MouseEvent| {
        use wasm_bindgen::JsCast;
        let Some(target) = e.current_target() else {
            return;
        };
        let el: web_sys::Element = target.unchecked_into();
        let r = el.get_bounding_client_rect();
        // the rect is not rounded: half a pixel is a visible nudge on a 13px glyph
        set_at.set(Some((r.left(), r.top())));
    };
    let close = move |_: leptos::ev::MouseEvent| set_at.set(None);
    let chip = format!("{chip_class} {axis_class}");
    // The toggle belongs to the BUTTON, not to the mark drawn inside it: the hold chip (what the
    // line shows at rest) and the card's head (what the card shows) are one button in two states, so
    // both answer a click and both answer it over their whole box — the padding is part of the
    // button, and a reader aiming at a 24×18 chip is not aiming at a 13px glyph.
    let toggle: Arc<dyn Fn() + Send + Sync> = {
        let set = set.clone();
        Arc::new(move || {
            if !quick {
                return;
            }
            let now = cur();
            if now > 0 {
                set_stash.set(Some(now));
                set(None);
            } else if let Some(prev) = stash.get_untracked() {
                set(Some(prev));
            }
            set_at.set(None);
        })
    };

    view! {
        // the colour rides on the root as `--tint`: the card is a sibling of the chip, so one
        // declaration here reaches both the reading and the run
        <span
            class=format!("fuse {axis_class}")
            style=format!("--tint: {tint}")
            on:mouseenter=open
            on:mouseleave=close
        >
            // the hold keeps the line's layout: hidden, never removed, or the bar would shift
            <span
                class=chip.clone()
                class=(("on"), move || cur() > 0)
                class:hidden=move || at.get().is_some()
                title=if quick { "click to put it away, click again to bring it back" } else { label }
                on:click={
                    let toggle = Arc::clone(&toggle);
                    move |e: leptos::ev::MouseEvent| {
                        e.stop_propagation();
                        toggle()
                    }
                }
            >
                {head_hold}
            </span>
            <span
                class="fuse-card"
                class:row=horizontal
                style:display=move || if at.get().is_some() { "flex" } else { "none" }
                style:left=move || format!("{:.1}px", at.get().map_or(0.0, |p| p.0))
                style:top=move || format!("{:.1}px", at.get().map_or(0.0, |p| p.1))
            >
                <span
                    class=chip.clone()
                    class:on=has
                    title=if quick { "click to put it away, click again to bring it back" } else { label }
                    on:click={
                        let toggle = Arc::clone(&toggle);
                        move |e: leptos::ev::MouseEvent| {
                            e.stop_propagation();
                            toggle()
                        }
                    }
                >{head_card}</span>
                <span
                    class="fuse-list"
                    on:mouseleave=move |_: leptos::ev::MouseEvent| set_hover.set(None)
                >
                    {picks}
                </span>
            </span>
        </span>
    }
    .into_any()
}

/// What the tree is ordered by. Newest-first is the default because a browser
/// window list is about "what am I doing now"; the two numbers are there for
/// the other question — "what did I decide matters". The reader's rating used
/// to be a third: attention is measured now (opens, finished or not), so there
/// is nothing to rate by hand.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Recent,
    Importance,
    Urgency,
}

impl SortKey {
    fn code(self) -> u8 {
        match self {
            Self::Recent => 0,
            Self::Importance => 1,
            Self::Urgency => 2,
        }
    }
    fn from_code(c: u8) -> Self {
        match c {
            1 => Self::Importance,
            2 => Self::Urgency,
            _ => Self::Recent,
        }
    }
    /// The row's value for this key — the one comparison `build` needs, so the
    /// ranking lives in one place instead of a branch per key. The second
    /// number is the tiebreak the key itself carries: inside one rating, the
    /// page that keeps coming back outranks the one that was rated and left.
    /// Time order has none — the instant already is its key.
    fn of(self, p: &PageInfo) -> (u8, u32) {
        match self {
            Self::Recent => (0, 0),
            Self::Importance => (p.importance, p.opens),
            Self::Urgency => (p.urgency, p.opens),
        }
    }
}

fn index_forest(roots: &[TagNode]) -> ForestIndex {
    fn walk(n: &TagNode, map: &mut HashMap<u32, Arc<TagNode>>, plain: &mut Vec<(u32, String)>) {
        map.insert(n.id, Arc::new(n.clone()));
        if !n.root
            && n.rank.is_none()
            && n.children.is_empty()
            // The path is read only when it exists: matching the Option keeps
            // the check and the push one step.
            && let Some(path) = &n.path
        {
            plain.push((n.id, path.clone()));
        }
        for c in &n.children {
            walk(c, map, plain);
        }
    }
    let mut map: HashMap<u32, Arc<TagNode>> = HashMap::new();
    let mut plain: Vec<(u32, String)> = Vec::new();
    for r in roots {
        walk(r, &mut map, &mut plain);
    }
    (map, plain)
}

/// Capsule/popup menu payload. `title` is the heading (the add picker says
/// "Assign tag"; the sibling menu has none). The callback owns what happens
/// after a pick — assigning closes the menu, a drill level replaces it — so
/// the view never closes it behind the callback's back.
///
/// The capsule a menu belongs to: where it sits on screen and what it says. Present
/// for a segment switch, so the card can be drawn FROM that capsule and contain it
/// (aggregation, wiki §6); absent for the add picker, which opens at the pointer.
#[derive(Clone)]
struct MenuAnchor {
    left: f64,
    top: f64,
    w: f64,
    h: f64,
    label: String,
    leaf: bool,
}

/// The tag picker's own state: what the rows highlight. The list itself is read from
/// the forest when the popup draws, so a re-pull cannot leave the menu showing tags
/// that no longer exist.
/// One column of a cascade, and the y its row sat at: the column it opened starts on
/// that line, so reaching it is a step sideways, not a step sideways and up.
#[derive(Clone, PartialEq)]
struct Step {
    path: String,
    top: f64,
}

/// How far down the popup the row under the pointer sits. The column that row opens
/// starts on this line, so a hovered parent and its children meet at the same height
/// and the pointer only has to move sideways — being pushed to the top of the box
/// would mean moving right and then up, which is not a cascade.
fn row_top(ev: &leptos::ev::MouseEvent) -> f64 {
    let Some(el) = ev.current_target().and_then(|t| t.dyn_ref::<HtmlElement>().cloned()) else {
        return 0.0;
    };
    // measured against the columns box, not the popup: the column is pushed by a margin
    // on that box's content edge, so any padding of the popup is not part of the sum
    let cols = el.closest(".lcols").ok().flatten();
    match cols {
        Some(box_) => {
            el.get_bounding_client_rect().top() - box_.get_bounding_client_rect().top()
        }
        None => el.offset_top() as f64,
    }
}

#[derive(Clone)]
struct PickCtx {
    /// What the rows highlight. A signal, not a snapshot: picking a tag has to move the
    /// mark on the row that was picked, and the popup is not rebuilt by the pick.
    chosen: ReadSignal<Arc<Vec<u32>>>,
    /// The level the leftmost column lists — a tag path, or "" for the forest's roots.
    /// `..` (a click) replaces it with its parent.
    level: RwSignal<String>,
    /// The levels opened to the right by hovering: one column each, in order. Hovering a
    /// tag with children appends its path; hovering a leaf drops everything deeper, so the
    /// columns always read as one path into the forest.
    trail: RwSignal<Vec<Step>>,
}

/// One popup: a list of picks, a column picker, or the tag picker, drawn either at the
/// pointer or from the capsule that opened it.
#[derive(Clone)]
struct Menu {
    x: f64,
    y: f64,
    /// the height of the control that opened this popup (0 when it opened at the
    /// pointer): a popup that has no room below stands on that control's top edge
    h: f64,
    anchor: Option<MenuAnchor>,
    title: Option<String>,
    items: Arc<Vec<(u32, String)>>,
    /// when set, the popup draws these columns instead of `items`: a head (may
    /// be empty) and entries as `(id, label, path)` — label is the last segment,
    /// path the tooltip. A picker over the whole tree has no level to drill
    /// from, so it shows the levels themselves, side by side.
    cols: Option<Arc<Vec<(String, Vec<(u32, String, String)>)>>>,
    /// when set, the popup lists ONE level of the forest and toggles membership:
    /// the header's filter and a row's own tags open this same control.
    pick: Option<Arc<PickCtx>>,
    cb: Arc<dyn Fn(u32) + Send + Sync>,
}

/// Every shared setter/callback a page row needs. Clone-cheap by
/// construction (signals are Copy, callbacks Arc); recursion into child
/// rows just clones it. Callbacks take plain values (PageInfo/TagNode
/// by value) because leptos' reactive closures carry Send bounds even
/// on wasm — `Arc`/refs must not appear in the signatures.
#[derive(Clone)]
struct RowCtx {
    collapsed: WriteSignal<Arc<Vec<u64>>>,
    /// The whole page tree, read (not captured) by every row: a delta may move
    /// a deep child while its ancestors stay untouched, and a captured `kids`
    /// list would leave that child showing the state it had at build time.
    tree: ReadSignal<Vec<Node>>,
    /// The page this console last activated (a click on its row): the only
    /// "current page" mark the list has, and the feedback a click makes.
    active: RwSignal<Option<u64>>,
    ui: crate::uistate::UiState,
    /// A row's capsules name themselves by the leaf, or by the whole path when
    /// `console.rowTagPath` says "full" (read here, so a change redraws the rows).
    row_leaf: RwSignal<bool>,
    by_id: ReadSignal<IdMap>,
    shot: WriteSignal<Option<(u64, f64, f64, String)>>,
    thumbnails: ReadSignal<bool>,
    set_tags: Arc<dyn Fn(u64, Vec<u32>) + Send + Sync>,
    /// the page's own numbers, by axis name (`importance` / `urgency`) — not a
    /// tag swap, so nothing in the tag graph moves
    set_rank: Arc<dyn Fn(u64, &'static str, u8) + Send + Sync>,
    /// the read/unread toggle — "done" is a deliberate act, so it is a click
    set_state: Arc<dyn Fn(u64, &'static str) + Send + Sync>,
    /// finishing a brief: the row and every link it brought in, in one act
    brief_done: Arc<dyn Fn(u64) + Send + Sync>,
    open_seg: Arc<dyn Fn(PageInfo, TagNode, usize, MenuAnchor) + Send + Sync>,
    add_tag: Arc<dyn Fn(u64, Vec<u32>, f64, f64, f64) + Send + Sync>,
    /// Both sides of the tag picker's hover: the row's `＋` keeps it open while the
    /// pointer is on it and only arms the close, so the hand can cross into the list.
    tag_hover: Arc<dyn Fn(bool) + Send + Sync>,
    hover: Arc<dyn Fn(u64, f64, f64) + Send + Sync>,
    /// The pointer left a title: cancel the shot it armed. Without this the
    /// 250 ms timer fires after the pointer has gone and the preview appears
    /// somewhere the reader is not.
    hover_end: Arc<dyn Fn() + Send + Sync>,
}

/// Panel root: the frame link (epoch bus) + all view state.
#[component]
pub fn App() -> impl IntoView {
    let link = WsLink::from_location();
    // every verb this page issues goes out on this socket (ADR-console-ws-rpc)
    remote::set_link(Rc::clone(&link));
    // panel-local UI state on localStorage (ADR-0028 consumer half):
    // loads seed the signals, every write site persists its new value.
    // Stateless when the store is unavailable — same parity as the
    // thumbnails read (cache never breaks the view).
    let ui = uistate::UiState::open();

    // Text filter, two copies on purpose: `qtext` is what the box holds and
    // is applied on the client on every keystroke (no round trip), `qrun` is
    // what Enter committed to the daemon (the store's page recall). Typing
    // never changes which rows the server sent; Enter replaces them.
    let (qtext, set_qtext) = signal(String::new());
    let (qrun, set_qrun) = signal(String::new());
    let (sort_by, set_sort_by) = {
        let (c, _i, _u, _d) = ui.tree_state();
        signal(SortKey::from_code(c))
    };
    let (thr, set_thr) = {
        let (_c, i, u, _d) = ui.tree_state();
        signal((i, u))
    };
    // descending is the default (newest / largest first) — the direction the list has always had
    let (sort_desc, set_sort_desc) = {
        let (_c, _i, _u, d) = ui.tree_state();
        signal(d == 0)
    };
    // row density: three steps of the row's own padding. A view setting, so it lives in the same
    // localStorage cache as the filters and survives a reload.
    let (row_pad, set_row_pad) = {
        let px = ui.row_pad();
        signal(px)
    };
    let (roots, set_roots) = signal(Roots::default());
    let (by_id, set_by_id) = signal(IdMap::default());
    let (leaves, set_leaves) = signal(Leaves::default());
    let (pages, set_pages) = signal(Pages::default());
    // rows the daemon left out of the list (built-in exclusions + pages.exclude):
    // the header's total reads "n+h" so the number on screen reconciles with
    // what the store holds instead of looking short for no stated reason
    let (hidden, set_hidden) = signal(None::<u32>);

    let (filters, set_filters) = signal(Arc::new(ui.filters()));
    let (collapsed, set_collapsed) = signal(Arc::new(ui.collapsed()));
    let (menu, set_menu) = signal(None::<Menu>);
    // The picker's hover, both sides: `true` = the pointer is on it, `false` = it left.
    // One verb, because the header's `＋`, a row's `＋` and the list itself must agree.
    let tag_hover: Arc<dyn Fn(bool) + Send + Sync> = Arc::new(move |keep: bool| {
        if keep {
            hover_keep();
        } else {
            hover_close_soon(move || set_menu.set(None));
        }
    });
    // The tag picker when it serves the FILTER: one toggle per tag (several tags all have
    // to match), and the popup anchored at the pointer. The same popup serves a page row's
    // own tags; only the callback differs.
    let toggle_filter: StoredValue<Arc<dyn Fn(u32) + Send + Sync>> = StoredValue::new({
        let ui = ui.clone();
        Arc::new(move |id: u32| {
            let mut cur: Vec<u32> = filters.get_untracked().as_ref().clone();
            match cur.iter().position(|x| *x == id) {
                Some(pos) => {
                    cur.remove(pos);
                }
                None => cur.push(id),
            }
            set_filters.set(Arc::new(cur.clone()));
            ui.save_filters(&cur);
        })
    });
    let open_filter_picker: StoredValue<Arc<dyn Fn(f64, f64, f64) + Send + Sync>> =
        StoredValue::new({
        let toggle = toggle_filter;
        Arc::new(move |x: f64, y: f64, h: f64| {
            set_menu.set(Some(Menu {
                x,
                y,
                h,
                anchor: None,
                title: None,
                items: Arc::new(Vec::new()),
                cols: None,
                pick: Some(Arc::new(PickCtx {
                    chosen: filters,
                    level: RwSignal::new(String::new()),
                    trail: RwSignal::new(Vec::new()),
                })),
                cb: toggle.with_value(Arc::clone),
            }));
        })
    });
    // Escape closes the popup. A click on the background already dismisses it
    // (the panel's root handler); the keyboard has no background to click, and
    // a menu you cannot cancel without moving the pointer is a trap.
    {
        let set_menu = set_menu;
        let esc =
            Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
                if e.key() == "Escape" {
                    set_menu.set(None);
                }
            });
        if let Some(win) = web_sys::window() {
            let _ = win.add_event_listener_with_callback("keydown", esc.as_ref().unchecked_ref());
        }
        esc.forget(); // one page, one listener
    }
    // (page id, x, y, src): the id is kept for the fallback, where the panel
    // has to ask the daemon to capture live
    let (shot, set_shot) = signal(None::<(u64, f64, f64, String)>);
    let (thumbnails, set_thumbnails) = signal(false);
    // one nesting level of the page tree, em (config.kdl ui.indent)
    let (indent, set_indent) = signal(1.4_f64);
    // shared hover-shot timer state (JS shotTimer port): `generation` bumps on
    // every movement so an already-armed timeout becomes a stale no-op;
    // `pending` carries (page_id, x, y, generation) for the one callback.
    let (pending, set_pending) = signal(None::<(u64, f64, f64, u64)>);
    let (generation, set_generation) = signal(0u64);
    let (timer_id, set_timer_id) = signal(0i32);
    // the surface switch (page tree / event log / hook list) and the
    // epoch hint as a counter: the log and hook views re-read on it, and
    // neither brings a push channel of its own
    let (view, set_view) = signal("page".to_string());
    let (tick, set_tick) = signal(0u64);

    // Alt+1..5 picks a surface, numbered in the order the rail shows them. The
    // modifier keeps it out of the way of typing, and a field that has focus
    // still owns its digits — a key that switches the view while someone types
    // "2" is a trap, not a shortcut.
    {
        use wasm_bindgen::JsCast;
        let views: [&'static str; 7] = [
            "page",
            tag::VIEW,
            hook::VIEW,
            adblock::VIEW,
            event::VIEW,
            extractor::VIEW,
            setting::VIEW,
        ];
        let keys =
            Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
                if !e.alt_key() || e.ctrl_key() || e.meta_key() {
                    return;
                }
                let Some(t) = e
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                else {
                    return;
                };
                let tag = t.tag_name();
                if tag == "INPUT" || tag == "TEXTAREA" || t.is_content_editable() {
                    return;
                }
                let digit = e
                    .key()
                    .chars()
                    .next()
                    .and_then(|c| c.to_digit(10))
                    .unwrap_or(0) as usize;
                if let Some(name) = views.get(digit.wrapping_sub(1)).filter(|_| digit >= 1) {
                    e.prevent_default();
                    set_view.set((*name).to_string());
                }
            });
        if let Some(win) = web_sys::window() {
            let _ = win.add_event_listener_with_callback("keydown", keys.as_ref().unchecked_ref());
        }
        keys.forget(); // one page, one listener
    }

    // ---- load path ----
    // /forest: shaped tree + contexts + current in one round trip; the
    // derived indexes (JS indexTagTree's byId/allLeaves/rankRoots
    // triple) rebuild in the same pass.
    let do_forest = {
        move |_: ()| {
            spawn_local(async move {
                match http::forest().await {
                    Ok(f) => {
                        set_roots.set(Arc::new(f.forest.clone()));
                        let (map, plain) = index_forest(&f.forest);
                        set_by_id.update(|m| *m = Arc::new(map));
                        set_leaves.update(|l| *l = Arc::new(plain));
                    }
                    Err(e) => web_sys::console::warn_1(&format!("forest: {e}").into()),
                }
            });
        }
    };
    let do_pages = move || {
        let q = qrun.get_untracked();
        spawn_local(async move {
            match http::pages(&q).await {
                Ok(r) => {
                    set_hidden.set(r.hidden);
                    set_pages.update(|p| *p = Arc::new(r.pages.into_iter().map(Arc::new).collect()))
                }
                Err(e) => web_sys::console::warn_1(&format!("pages: {e}").into()),
            }
        });
    };
    do_forest(());

    // the first pull, and every Enter afterwards: the effect watches the
    // COMMITTED query (`qrun`), not the box's text — typing must stay local
    {
        let last = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        Effect::new(move || {
            let q = qrun.get();
            let mut l = last.borrow_mut();
            if l.as_deref() != Some(q.as_str()) {
                *l = Some(q);
                do_pages();
            }
        });
    }

    // ---- the push: apply by id, never re-pull a list ----
    // A delta carries every row its burst moved, so a click settles in one
    // frame. The only unshaped change left is the header's `current` context,
    // and that one costs a /forest pull — never a page pull.
    let patch_pages = move |rows: Vec<PageInfo>, gone: Vec<u64>| {
        let mut list: Vec<Arc<PageInfo>> = (*pages.get_untracked()).clone();
        for row in rows {
            match list.iter_mut().find(|p| p.id == row.id) {
                Some(slot) => *slot = Arc::new(row),
                None => list.push(Arc::new(row)),
            }
        }
        if !gone.is_empty() {
            list.retain(|p| !gone.contains(&p.id));
        }
        set_pages.set(Arc::new(list));
    };
    let patch_roots = move |roots_delta: Vec<TagNode>| {
        let mut rs: Vec<TagNode> = (*roots.get_untracked()).clone();
        for root in roots_delta {
            match rs.iter_mut().find(|r| r.id == root.id) {
                Some(slot) => *slot = root,
                None => rs.push(root),
            }
        }
        // forest order is the server's: id ascending
        rs.sort_by_key(|r| r.id);
        let (map, plain) = index_forest(&rs);
        set_roots.set(Arc::new(rs));
        set_by_id.update(|m| *m = Arc::new(map));
        set_leaves.update(|l| *l = Arc::new(plain));
    };
    link.on_delta(move |d: remote::Delta| {
        if !d.pages.is_empty() || !d.gone.is_empty() {
            // a committed query narrows the list server-side (the store's
            // recall); patching around it would add rows the query excluded,
            // so that mode re-reads — the one case where a pull is honest
            if qrun.get_untracked().is_empty() {
                patch_pages(d.pages, d.gone);
            } else {
                do_pages();
            }
        }
        if !d.roots.is_empty() {
            patch_roots(d.roots);
        }
        // the log and hook views read the push as a counter (their
        // collections never bump the epoch themselves)
        set_tick.update(|t| *t += 1);
    });
    let forest_only = do_forest;
    link.on_stale(move |_| forest_only(()));
    // A console write redraws this page on the keys it moved — the console is one
    // of the surfaces those keys name, and it hears about them the same way every
    // other window does, on the socket it already holds.
    // A tag's name in the two strips: the whole path or only its leaf. Two signals
    // because a filter chip and a title line are read for different things, and the
    // capsule takes the answer as a parameter — the setting is a render input, not a
    // stylesheet branch.
    let chip_leaf = RwSignal::new(true);
    let row_leaf = RwSignal::new(true);
    link.on_config(move |patch| {
        http::apply_theme_push(&patch);
        if let Some(v) = patch.get("consoleTagPath") {
            chip_leaf.set(!http::wants_full_path(v.as_str()));
        }
        if let Some(v) = patch.get("consoleRowTagPath") {
            row_leaf.set(!http::wants_full_path(v.as_str()));
        }
    });
    let (resync_f, resync_p) = (do_forest, do_pages);
    link.on_resync(move |_| {
        resync_f(());
        resync_p();
        set_tick.update(|t| *t += 1);
    });
    // a reconnect owes a full pull: whatever the deltas said while the socket
    // was down was never delivered
    let connects = Rc::new(Cell::new(0u32));
    let (open_f, open_p) = (do_forest, do_pages);
    link.on_open(move || {
        let n = connects.get();
        connects.set(n + 1);
        if n > 0 {
            open_f(());
            open_p();
        }
    });
    // keep the link's Rc alive for the page's lifetime. Every WS closure
    // holds only a Weak<WsLink> (and the epoch listener lives *inside*
    // the link), so without a strong owner App()'s local drops last and
    // the upgrade returns None forever: epoch frames arrive but never
    // fan out, and the reconnect chain dies too. The same leaked-for-
    // page-lifetime policy the socket closure sets already follow;
    // forgetting one strong count buys the whole bus back.
    std::mem::forget(Rc::clone(&link));

    // hover-screenshot toggle: one-shot read of config.kdl; any failure
    // reads as disabled (Python parity: no config, no shots)
    spawn_local(async move {
        let ui = http::ui().await;
        set_thumbnails.set(ui.thumbnails);
        set_indent.set(ui.indent);
        // The console's own colours (config.kdl `console { }`), written onto the root
        // as CSS variables — the stylesheet already reads them, so this is the whole
        // theme application.
        ui.theme.apply();
        chip_leaf.set(!ui.tag_path_full);
        row_leaf.set(!ui.row_tag_path_full);
        // config.kdl `rail.upper` / `rail.right`: keywords on the root, the stylesheet reads them
        http::apply_side_case(ui.upper);
        http::apply_rail_side(ui.right);
    });

    // ---- derived page tree ----
    let (tree, set_tree) = signal(Vec::<Node>::new());
    // How many rows of it are drawn. The list grows a batch at a time when the tail comes into
    // view, and drops back to one batch whenever the list is rebuilt (a new filter, a new sort, a
    // new query): scrolling to the end of a different list means the same thing as starting over.
    let (limit, set_limit) = signal(PAGE_BATCH);
    // What makes a list a different list: the filters, the order, the thresholds
    // and the query. Kept outside the effect so a PUSH is not mistaken for one.
    let list_shape =
        RwSignal::new(None::<(std::sync::Arc<Vec<u32>>, SortKey, bool, u8, u8, String)>);
    {
        let (pages, filters, collapsed, qtext) = (pages, filters, collapsed, qtext);
        Effect::new(move || {
            let list = pages.get();
            let fl = filters.get();
            let coll = collapsed.get();
            let order = sort_by.get();
            let desc = sort_desc.get();
            let (ti, tu) = thr.get();
            let text = qtext.get().trim().to_lowercase();
            // one visibility rule, applied to tags AND text; the text reads
            // the same three fields the bar's `:open` filter matches on
            // "at least n" per number: 0 is off. A hidden ancestor does not
            // hide a match — build() re-roots what survives.
            let hit = |p: &PageInfo| {
                (fl.is_empty() || fl.iter().all(|t| p.tag_ids.contains(t)))
                    && p.importance >= ti
                    && p.urgency >= tu
                    && (text.is_empty()
                        || format!("{} {} {}", p.title, p.url, p.ctx)
                            .to_lowercase()
                            .contains(&text))
            };
            let visible: Vec<u64> = list.iter().filter(|p| hit(p)).map(|p| p.id).collect();
            fn build(
                pid: u64,
                list: &Pages,
                vis: &[u64],
                coll: &[u64],
                order: SortKey,
                desc: bool,
            ) -> Vec<Node> {
                let mut rows: Vec<Arc<PageInfo>> = list
                    .iter()
                    .filter(|p| vis.contains(&p.id))
                    .filter(|p| {
                        let mut parent = p.parent_id;
                        if parent == 0 || !vis.contains(&parent) {
                            // a filtered-out ancestor must not take its match
                            // with it: the surviving row becomes a root
                            parent = 0;
                        }
                        parent == pid
                    })
                    .cloned()
                    .collect();
                // the chosen order, recency as the tiebreak: two rows with the same number and the
                // same count still read top-down by the clock the row is showing. Ascending
                // mirrors the whole comparison, not just the number — "oldest first" that still
                // put the newest of each tie on top would be two orders at once.
                rows.sort_by(|a, b| {
                    let c = order
                        .of(a)
                        .cmp(&order.of(b))
                        .then_with(|| shown_at(a).cmp(&shown_at(b)));
                    if desc { c.reverse() } else { c }
                });
                rows.into_iter()
                    .map(|p| {
                        let mut kids = build(p.id, list, vis, coll, order, desc);
                        if is_brief(&p.url) {
                            // A brief's children are the document's order — the
                            // one thing a digest already decided — so the sort key
                            // and the clock both stay out of it.
                            kids.sort_by_key(|n| n.p.position);
                        }
                        Node {
                            open: !coll.contains(&p.id),
                            p,
                            kids,
                        }
                    })
                    .collect()
            }
            // The batch is a property of the LIST, not of the data. A new filter,
            // sort, threshold or query is a different list and starts at one
            // batch; a push that adds or edits a page must keep the reader's
            // place — folding the list back to 30 rows emptied the scroller,
            // which read as "clicking a row jumps to the top".
            let shape = (fl.clone(), order, desc, ti, tu, text.clone());
            if list_shape.with_untracked(|s| s.as_ref() != Some(&shape)) {
                list_shape.set(Some(shape));
                set_limit.set(PAGE_BATCH);
            }
            set_tree.update(|t| *t = build(0, &list, &visible, &coll, order, desc));
        });
    }

    // ---- actions (all write verbs; the epoch hint brings data back) ----
    // setTags: whole-set replace (rank picks, capsule switches,
    // add/remove all land here — the JS setTags)
    let set_tags: Arc<dyn Fn(u64, Vec<u32>) + Send + Sync> =
        Arc::new(move |page_id: u64, ids: Vec<u32>| {
            spawn_local(async move {
                if let Err(e) = http::verb(
                    "/set_tags",
                    serde_json::json!({"page_id": page_id, "tag_ids": ids}),
                )
                .await
                {
                    web_sys::console::warn_1(&format!("set_tags: {e}").into());
                }
            });
        });
    // setState: the mark, walked by the row's click — unread, read, pinned.
    // Finishing is a deliberate act: this and `z`/`:q` are its only two writers,
    // and a window that merely disappears stays unread, because the watcher
    // cannot tell "done" from "the window went".
    let set_state: Arc<dyn Fn(u64, &'static str) + Send + Sync> =
        Arc::new(move |page_id: u64, state: &'static str| {
            spawn_local(async move {
                let body = serde_json::json!({ "page_id": page_id, "state": state });
                if let Err(e) = http::verb("/set_state", body).await {
                    web_sys::console::warn_1(&format!("set_state: {e}").into());
                }
            });
        });
    // briefDone: the same "I am finished", applied to a whole brief. A digest is
    // dismissed as a whole; grinding through forty marks one by one is not it.
    let brief_done: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |page_id: u64| {
        spawn_local(async move {
            let body = serde_json::json!({ "page_id": page_id });
            if let Err(e) = http::verb("/brief_done", body).await {
                web_sys::console::warn_1(&format!("brief_done: {e}").into());
            }
        });
    });
    // setRank: the page's own number (1..=5, 0 clears). This is a page field,
    // not a tag swap — nothing in the tag graph moves, and no other row's tag
    // set has to be recomputed.
    let set_rank: Arc<dyn Fn(u64, &'static str, u8) + Send + Sync> =
        Arc::new(move |page_id: u64, axis: &'static str, value: u8| {
            spawn_local(async move {
                let body = serde_json::json!({
                    "page_id": page_id,
                    "axis": axis,
                    "value": value,
                });
                if let Err(e) = http::verb("/set_rank", body).await {
                    web_sys::console::warn_1(&format!("set_rank: {e}").into());
                }
            });
        });
    // segment click: sibling-switch menu (JS openSegMenu's drill by the path);
    // the card is drawn from the clicked capsule and contains it, so the capsule
    // never moves and the popup owns what opened it
    let open_seg: Arc<dyn Fn(PageInfo, TagNode, usize, MenuAnchor) + Send + Sync> = {
        let (roots, set_menu, set_tags) = (roots, set_menu, Arc::clone(&set_tags));
        Arc::new(
            move |p: PageInfo, node: TagNode, depth: usize, at: MenuAnchor| {
            // clone the handle per call: this closure is `Fn`, the menu
            // callback below owns its own clone
            let set_tags = Arc::clone(&set_tags);
            let parts: Vec<String> = node
                .path
                .clone()
                .unwrap_or_default()
                .split("::")
                .map(str::to_string)
                .collect();
            // The menu offers the clicked segment's SIBLINGS, so step up to
            // its parent first (the forest itself for the first segment):
            // clicking `situation` lists the other roots, clicking `work`
            // lists the other situation leaves. Labels are that level's own
            // names — the whole list sits on one level, so repeating the
            // parent path ("state::to-read") is noise.
            let roots_now = roots.get();
            let level: Vec<TagNode> = if depth == 0 {
                (*roots_now).clone()
            } else {
                let mut cursor = match roots_now.iter().find(|r| r.name == parts[0]) {
                    Some(r) => r.clone(),
                    None => return,
                };
                let mut found = true;
                for seg in parts.iter().skip(1).take(depth - 1) {
                    match cursor.children.iter().find(|c| &c.name == seg) {
                        Some(c) => cursor = c.clone(),
                        None => {
                            found = false;
                            break;
                        }
                    }
                }
                if !found {
                    return;
                }
                cursor.children
            };
            let siblings: Vec<(u32, String)> = level
                .iter()
                .filter(|c| plain_tag(c))
                .map(|c| (c.id, c.name.clone()))
                .collect();
            // A level with nothing to switch to opens nothing — and closes
            // whatever the previous segment opened: an empty popup drew a
            // bare strip hanging under the segment.
            if siblings.is_empty() {
                set_menu.set(None);
                return;
            }
            let tag_id = node.id;
            let cur = p.tag_ids.clone();
            let page_id = p.id;
            set_menu.set(Some(Menu {
                x: at.left,
                y: at.top + at.h,
                h: 0.0,
                anchor: Some(at),
                title: None,
                pick: None,
                items: Arc::new(siblings),
                cols: None,
                cb: Arc::new(move |id: u32| {
                    let mut ids: Vec<u32> =
                        cur.iter().copied().filter(|t| *t != tag_id).collect();
                    ids.push(id);
                    set_tags(page_id, ids);
                    set_menu.set(None);
                }),
            }));
            },
        )
    };
    // ＋ on the row: three columns — the tree's first three levels — straight
    // from the daemon's own scan. A page's tags are a set, not a place, so there
    // is no "current level" here to centre a neighbourhood on: the picker shows
    // the levels themselves and every entry is assignable in one click.
    // The row's `＋` opens the same picker the header's filter does — one level, a toggle
    // per tag — and only the callback differs: it writes the page's whole tag list.
    let add_tag: Arc<dyn Fn(u64, Vec<u32>, f64, f64, f64) + Send + Sync> = {
        let (set_menu, set_tags) = (set_menu, Arc::clone(&set_tags));
        Arc::new(move |page_id: u64, cur: Vec<u32>, x: f64, y: f64, h: f64| {
            let set_tags = Arc::clone(&set_tags);
            let (chosen, set_chosen) = signal(Arc::new(cur));
            let cb: Arc<dyn Fn(u32) + Send + Sync> = Arc::new(move |id: u32| {
                let mut next: Vec<u32> = chosen.get_untracked().as_ref().clone();
                match next.iter().position(|t| *t == id) {
                    Some(pos) => {
                        next.remove(pos);
                    }
                    None => next.push(id),
                }
                set_chosen.set(Arc::new(next.clone()));
                set_tags(page_id, next);
            });
            set_menu.set(Some(Menu {
                x,
                y,
                h,
                anchor: None,
                title: None,
                items: Arc::new(Vec::new()),
                cols: None,
                pick: Some(Arc::new(PickCtx {
                    chosen,
                    level: RwSignal::new(String::new()),
                    trail: RwSignal::new(Vec::new()),
                })),
                cb,
            }));
        })
    };

    // ---- the shared hover-shot timer ----
    // one long-lived callback (leaked once by design — one page, one
    // timer); movement bumps `generation` and rearms the 250ms window timeout,
    // so a shot only fires on a still pointer (the JS shotTimer rule,
    // which also bounds captureScreenshot volume)
    let fire = Closure::<dyn Fn()>::new(move || {
        let Some((pid, x, y, g)) = pending.get_untracked() else {
            return;
        };
        if g != generation.get_untracked() {
            return; // superseded by a newer hover
        }
        // No capture on hover: the daemon keeps one webp per page and serves it
        // from its own static root, so a hover is one file read instead of a CDP
        // round trip plus a full-page raster (which also froze the page for a
        // moment). The `<img>` falls back to a live capture when the file is not
        // there yet.
        set_shot.set(Some((pid, x, y, format!("/thumbs/{pid}.webp"))));
    });
    let fire_fn: js_sys::Function = fire.as_ref().unchecked_ref::<js_sys::Function>().clone();
    fire.forget();
    let hover: Arc<dyn Fn(u64, f64, f64) + Send + Sync> = {
        let (set_pending, generation, set_generation, timer_id, set_timer_id, fire_fn) = (
            set_pending,
            generation,
            set_generation,
            timer_id,
            set_timer_id,
            fire_fn,
        );
        Arc::new(move |pid: u64, x: f64, y: f64| {
            let Some(win) = web_sys::window() else { return };
            set_generation.update(|g| *g += 1);
            let g = generation.get();
            set_pending.set(Some((pid, x, y, g)));
            let last = timer_id.get();
            if last != 0 {
                win.clear_timeout_with_handle(last);
            }
            if let Ok(id) = win.set_timeout_with_callback_and_timeout_and_arguments_0(&fire_fn, 250)
            {
                set_timer_id.set(id);
            }
        })
    };

    let hover_end: Arc<dyn Fn() + Send + Sync> = {
        let (set_pending, set_generation, timer_id, set_timer_id) =
            (set_pending, set_generation, timer_id, set_timer_id);
        Arc::new(move || {
            // Bump the generation so a timer that is already in flight finds
            // itself superseded, and drop the request itself: the picture
            // belongs to the title under the pointer and the pointer is gone.
            set_generation.update(|g| *g += 1);
            set_pending.set(None);
            let last = timer_id.get();
            if last != 0 {
                if let Some(win) = web_sys::window() {
                    win.clear_timeout_with_handle(last);
                }
                set_timer_id.set(0);
            }
        })
    };

    let active = RwSignal::new(None::<u64>);
    let cx = RowCtx {
        row_leaf,
        collapsed: set_collapsed,
        tree,
        active,
        ui: ui.clone(),
        by_id,
        shot: set_shot,
        thumbnails,
        set_tags: Arc::clone(&set_tags),
        set_rank: Arc::clone(&set_rank),
        set_state: Arc::clone(&set_state),
        brief_done: Arc::clone(&brief_done),
        open_seg: Arc::clone(&open_seg),
        add_tag: Arc::clone(&add_tag) as Arc<dyn Fn(u64, Vec<u32>, f64, f64, f64) + Send + Sync>,
        tag_hover: Arc::clone(&tag_hover),
        hover,
        hover_end,
    };

    // header: one row. The surface switch, the tree's own controls (context
    // select, sort toggle, count) and the filter chips share the line — the
    // chips used to get a row of their own, which is a whole line of a
    // 16px-tall bar spent on nothing.
    // The surface switch is a left sidebar: three words that never change, so
    // they cost a column instead of a row of the working area. Their text runs
    // bottom-to-top (`vertical-lr` turned 180°) — the direction a sheet fed
    // into a printer reads, not the one a book spine does.
    let side = view! {
        <nav class="side">
            <ViewTab name="page" label="page" view=view set_view=set_view />
            <ViewTab name=tag::VIEW label="tag" view=view set_view=set_view />
            <ViewTab name=hook::VIEW label="hook" view=view set_view=set_view />
            <ViewTab name=adblock::VIEW label="adblock" view=view set_view=set_view />
            <ViewTab name=event::VIEW label="event" view=view set_view=set_view />
            // one table per page: adblock has its own, export has this one, and
            // settings — the presentation half of config.kdl — sits last
            <ViewTab name=extractor::VIEW label="extractor" view=view set_view=set_view />
            <ViewTab name=setting::VIEW label="setting" view=view set_view=set_view />
        </nav>
    };

    // the filter row belongs to the tree; the other two surfaces carry
    // their own header inside their view, so an empty strip here would be
    // a border with nothing under it
    let hdr = view! {
        <Show when=move || view.get() == "page" fallback=|| ()>
            <header class="hdr">
                {
                    // the tree's controls need the panel-state handle by
                    // value in their own closures; Show's children are
                    // `Fn` (rebuilt on every mount), so each mount takes a
                    // fresh clone instead of moving the component's
                    let ui = ui.clone();
                    // The same chip the row's meta line carries, opened downwards: the header has
                    // one row of pixels to spare, and the card hangs from the mark.
                    // The sort control is a button group, not a page grouping: three keys as the
                    // glyphs the rows already use for the same things (a stopwatch for time, the
                    // star and the flame for the two numbers), and the direction as one arrow on the
                    // right. Same object, same picture.
                    let sort_btns = [
                        (SortKey::Recent, "time", "var(--sel)", sort_svg("time")),
                        (SortKey::Importance, "importance", "var(--on)", sort_svg("importance")),
                        (SortKey::Urgency, "urgency", "oklch(0.546 0.203 28.7)", sort_svg("urgency")),
                    ]
                        .into_iter()
                        .map(|(key, label, tint, glyph)| {
                            let ui = ui.clone();
                            let on = move || sort_by.get() == key;
                            let title = format!("sort: {label}");
                            view! {
                                <button
                                    class="sortb"
                                    class:on=on
                                    style=format!("--tint: {tint}")
                                    title=title
                                    on:click=move |_| {
                                        set_sort_by.set(key);
                                        ui.save_tree_state(
                                            key.code(),
                                            thr.get_untracked(),
                                            sort_desc.get_untracked(),
                                        );
                                    }
                                >{glyph}</button>
                            }
                        })
                        .collect::<Vec<_>>();
                    let thr_btns = [
                        ("imp", "importance", 0usize, "var(--on)"),
                        ("urg", "urgency", 1usize, "oklch(0.546 0.203 28.7)"),
                    ]
                        .into_iter()
                        .map(|(kind, label, k, tint)| {
                            let ui = ui.clone();
                            let cur = move || {
                                let v = thr.get();
                                if k == 0 { v.0 } else { v.1 }
                            };
                            rank_fuse(
                                kind,
                                label,
                                "thr",
                                "",
                                tint,
                                false,
                                // a threshold IS a filter: one click and the view is unfiltered
                                true,
                                cur,
                                move |v: Option<u8>| {
                                    let (i, u) = thr.get_untracked();
                                    let mut n = [i, u];
                                    n[k] = v.unwrap_or(0);
                                    let next = (n[0], n[1]);
                                    set_thr.set(next);
                                    ui.save_tree_state(
                                        sort_by.get_untracked().code(),
                                        next,
                                        sort_desc.get_untracked(),
                                    );
                                },
                            )
                        })
                        .collect::<Vec<_>>();
                    view! {
                        <div class="hdr-row filters">
                        <input
                            class="q"
                            type="text"
                            placeholder="filter — Enter searches the store"
                            prop:value=move || qtext.get()
                            on:input={
                                move |ev: leptos::ev::Event| {
                                    if let Some(t) = ev
                                        .target()
                                        .and_then(|t| t.dyn_ref::<web_sys::HtmlInputElement>().cloned())
                                    {
                                        set_qtext.set(t.value());
                                    }
                                }
                            }
                            on:keydown={
                                move |ev: leptos::ev::KeyboardEvent| match ev.key().as_str() {
                                    // Enter commits the text to the daemon: the store's
                                    // recall rebuilds the rows (typing above only
                                    // filtered what was already loaded)
                                    "Enter" => set_qrun.set(qtext.get_untracked()),
                                    // Escape drops the filter on both sides
                                    "Escape" => {
                                        set_qtext.set(String::new());
                                        set_qrun.set(String::new());
                                    }
                                    _ => {}
                                }
                            }
                        />
                        // The tag control is ONE control in both places: the header's filter and
                        // a page row's tags draw the same chips and the same circled `＋`, and
                        // the `＋` opens the same one-level list. Here the chips are the filter
                        // (every chip has to match — AND), in the row they are the page's tags.
                        // At rest there is nothing but the `＋`.
                        <div class="filts" class:only=move || filters.get().is_empty()>
                            <For
                                each={
                                    let by_id = by_id;
                                    move || {
                                        let m = by_id.get();
                                        filters.get()
                                            .iter()
                                            .filter_map(|id| m.get(id).cloned())
                                            .filter(|n| plain_tag(n))
                                            .collect::<Vec<Arc<TagNode>>>()
                                    }
                                }
                                key=|n| n.id
                                children={
                                    let toggle_filter = toggle_filter;
                                    move |t: Arc<TagNode>| {
                                        let id = t.id;
                                        let title = t.path.clone().unwrap_or_default();
                                        let path = t.path.clone().unwrap_or_default();
                                        // the same capsule a page row uses, minus a child:
                                        // a filter is a name and the way to drop it
                                        let drop: tf::VoidCb = Arc::new(move || {
                                                        toggle_filter.with_value(|f| f(id));
                                        });
                                        let no_pick: tf::SegCb =
                                            Arc::new(|_: usize, _: &HtmlElement| {});
                                        view! {
                                            <span class="fcap" title=title>
                                                {move || {
                                                    tf::capsule(
                                                        path.clone(),
                                                        chip_leaf.get(),
                                                        Arc::clone(&no_pick),
                                                        Some(Arc::clone(&drop)),
                                                        None,
                                                    )
                                                }}
                                            </span>
                                        }
                                    }
                                }
                            />
                            <button class="b add"
                                title="filter by tags — every tag you pick has to match"
                                on:mouseenter={
                                    let open = open_filter_picker;
                                    move |e: leptos::ev::MouseEvent| {
                                        hover_keep();
                                        let (x, y, h) = e
                                            .target()
                                            .and_then(|t| t.dyn_ref::<web_sys::HtmlElement>().cloned())
                                            .map(|el| {
                                                let r = el.get_bounding_client_rect();
                                                (r.left(), r.bottom() + 2.0, r.height())
                                            })
                                            .unwrap_or((e.client_x() as f64, e.client_y() as f64, 0.0));
                                        open.with_value(|f| f(x, y, h));
                                    }
                                }
                                on:mouseleave={
                                    let hover = tag_hover.clone();
                                    move |_| (hover)(false)
                                }
                                on:click=move |e: leptos::ev::MouseEvent| {
                                    e.stop_propagation();
                                    let (x, y, h) = e
                                        .target()
                                        .and_then(|t| t.dyn_ref::<web_sys::HtmlElement>().cloned())
                                        .map(|el| {
                                            let r = el.get_bounding_client_rect();
                                            (r.left(), r.bottom() + 2.0, r.height())
                                        })
                                        .unwrap_or((e.client_x() as f64, e.client_y() as f64, 0.0));
                                    open_filter_picker.with_value(|f| f(x, y, h));
                                }
                            >{tf::plus()}</button>
                        </div>
                        // the two numbers as view controls: "at least n",
                        // and what the tree is ordered by. A page that fails a
                        // threshold is hidden, but a hidden ancestor never
                        // takes a matching child with it (build re-roots what
                        // survives) — the row you were looking for cannot
                        // disappear behind a row that did not match.
                        <span class="rankctl">
                            {thr_btns}
                            <button
                                class="rowpad"
                                title=move || {
                                    let name = match row_pad.get() {
                                        1 => "tight",
                                        5 => "loose",
                                        _ => "normal",
                                    };
                                    format!("row spacing: {name} — click to change")
                                }
                                on:click={
                                    let ui = ui.clone();
                                    move |_| {
                                        let next = match row_pad.get_untracked() {
                                            1 => 2,
                                            2 => 5,
                                            _ => 1,
                                        };
                                        set_row_pad.set(next);
                                        ui.save_row_pad(next);
                                    }
                                }
                            >"≡"</button>
                            <span class="sortgrp" title="what the tree is ordered by; the arrow is the direction">
                                {sort_btns}
                                <button
                                    class="sortb dir"
                                    title=move || {
                                        if sort_desc.get() { "descending — click for ascending" }
                                        else { "ascending — click for descending" }
                                    }
                                    on:click={
                                        let ui = ui.clone();
                                        move |_| {
                                            let next = !sort_desc.get_untracked();
                                            set_sort_desc.set(next);
                                            ui.save_tree_state(
                                                sort_by.get_untracked().code(),
                                                thr.get_untracked(),
                                                next,
                                            );
                                        }
                                    }
                                >{move || if sort_desc.get() { "↓" } else { "↑" }}</button>
                            </span>
                            // The list's own size, and how much of the store it
                            // does not show. A total nobody can reconcile with
                            // storage is worse than no total: this one says both
                            // numbers, and the tooltip says where the rest went.
                            <span
                                class="count"
                                title=move || match hidden.get() {
                                    None => "live pages the daemon listed".to_string(),
                                    Some(0) => "every live page in the store is in the tree".to_string(),
                                    Some(h) => format!(
                                        "{h} live pages are excluded from the tree: built-ins (chrome://, about:, extension pages) and pages.exclude"
                                    ),
                                }
                            >
                                {move || {
                                    let n = pages.get().len();
                                    match hidden.get() {
                                        Some(h) if h > 0 => format!("{n}+{h}"),
                                        _ => format!("{n}"),
                                    }
                                }}
                            </span>
                        </span>
                        </div>
                    }
                }
            </header>
        </Show>
    };

    // main: one surface at a time. The tree's `For` keeps the Arc
    // pointer-identity key (every re-pull replaces the signal with fresh
    // allocations, so changed rows rebuild — the Solid memo-rebuild
    // semantics the JS panel relied on); the other two views are
    // components of their own, so this file stays the shell.
    // The tail of the list is the trigger: when it is within a screen of the bottom (or the whole
    // list already fits, which is the same thing for a short first batch), another batch is handed
    // out. A scroll listener plus a post-render check rather than an IntersectionObserver: the
    // observer would want another web-sys feature for the same one line of arithmetic, and it does
    // not answer the "list shorter than the window" case any better than this does.
    let tree_ref = NodeRef::<leptos::html::Main>::new();
    let maybe_grow = {
        let tree = tree;
        move || {
            let Some(el) = tree_ref.get_untracked() else {
                return;
            };
            let total = flatten(&tree.get_untracked(), usize::MAX).len();
            if limit.get_untracked() >= total {
                return;
            }
            // Not laid out yet (the effect can fire inside the same tick as the DOM change, and a
            // zero-height box would otherwise read as "the tail is visible" on every pass and load
            // the whole history in one go).
            if el.client_height() == 0 || el.scroll_height() == 0 {
                return;
            }
            let near_bottom = el.scroll_top() + el.client_height() + 240 >= el.scroll_height();
            if near_bottom {
                set_limit.update(|l| *l += PAGE_BATCH);
            }
        }
    };
    // Fill the window even when nothing is scrollable yet, and keep filling as the batch lands. The
    // check waits a frame: right after a batch is inserted the box still measures the OLD height, so
    // a synchronous check loads one batch too many every time.
    {
        let grow = maybe_grow.clone();
        Effect::new(move |_| {
            let _ = limit.get();
            let _ = tree.get();
            let grow = grow.clone();
            leptos::leptos_dom::helpers::set_timeout(
                move || grow(),
                std::time::Duration::from_millis(0),
            );
        });
    }
    // The mark must already be right before the first scroll: overflow is only
    // known once the rows are in the DOM, so it is measured a turn later and
    // again whenever the list changes length.
    let main = view! {
        <main
            class="tree"
            node_ref=tree_ref
            style=move || format!("--rowpad: {}px", row_pad.get())
            on:scroll=move |_ev| {
                maybe_grow();
            }
        >
            <Show when=move || view.get() == "page" fallback=|| ()>
                <For
                    each=move || flatten(&tree.get(), limit.get())
                    // The key is the row's DATA, not its allocation. A delta replaces the list
                    // with fresh `Arc`s, so a pointer key made every row a new row: the whole
                    // tree was torn down and rebuilt, which dropped the scroller's offset (it
                    // read as "clicking a row jumps to the top") and re-created rows whose title
                    // had not changed at all. Depth is in the key because a re-parented or newly
                    // un-hidden row is a different row, and its indent is its own.
                    //
                    // Everything the row draws is here on purpose: a field missing from the key
                    // is a change the reader would not see.
                    key=|(depth, n): &(usize, Node)| {
                        (
                            *depth,
                            n.p.id,
                            // one String, because a tuple's traits stop at twelve
                            format!("{}\u{1}{}", n.p.title, n.p.url),
                            n.p.tag_ids.clone(),
                            n.p.read,
                            n.p.pinned,
                            n.p.closed,
                            n.p.done_at,
                            n.p.pin_at,
                            n.p.opens,
                            n.p.importance,
                            n.p.urgency,
                        )
                    }
                    children={
                        let cx = cx.clone();
                        move |(depth, nd): (usize, Node)| page_node(nd, cx.clone(), depth)
                    }
                />
            </Show>
            <Show when=move || view.get() == event::VIEW fallback=|| ()>
                <event::EventView view=view tick=tick />
            </Show>
            <Show when=move || view.get() == hook::VIEW fallback=|| ()>
                <hook::HookView view=view tick=tick />
            </Show>
            <Show when=move || view.get() == tag::VIEW fallback=|| ()>
                <tag::TagView roots=roots tick=tick />
            </Show>
            <Show when=move || view.get() == adblock::VIEW fallback=|| ()>
                <adblock::AdblockView view=view tick=tick />
            </Show>
            <Show when=move || view.get() == extractor::VIEW fallback=|| ()>
                <extractor::ExtractorView view=view tick=tick />
            </Show>
            <Show when=move || view.get() == setting::VIEW fallback=|| ()>
                <setting::SettingsView view=view tick=tick />
            </Show>
        </main>
    };

    // popups: segment/add menu + hover screenshot
    let popups = view! {
        // An empty item list never renders: the popup used to show up as a
        // bare strip when the clicked level had no children to offer.
        <Show
            when=move || {
                menu.get()
                    .is_some_and(|m| !m.items.is_empty() || m.cols.is_some() || m.pick.is_some())
            }
            fallback=|| ()
        >
            <div
                class=move || match menu.get() {
                    // The tag picker is a plain menu: no frame, a shadow and nothing
                    // else, the way a menu that grows columns has to look — a border
                    // around a box that changes size reads as an outline looking for
                    // something to contain.
                    Some(m) if m.pick.is_some() => "menu plain",
                    Some(m) if m.anchor.is_some() => "menu anchored",
                    _ => "menu",
                }
                style=move || {
                    menu.get()
                        // never open past the bottom edge: the popup scrolls
                        // inside 320px, and a menu whose last rows sit under the
                        // window cannot be used at all
                        .map(|m| match m.anchor {
                            // The card IS the capsule's neighbourhood: it starts at
                            // the capsule's own corner and draws the capsule as its
                            // head, so the popup contains what opened it and nothing
                            // on the row moves.
                            Some(a) => format!("left:{:.1}px;top:{:.1}px", a.left, a.top),
                            None => {
                                // Open downward while there is room for the tallest the
                                // picker can grow to; otherwise stand the popup on the
                                // control's TOP edge (its bottom = the control's top
                                // minus the 2px gap the opener already added). The old
                                // clamp line put a menu opened near the bottom of the
                                // window in the middle of the screen.
                                let ih = window_height();
                                if m.y + 340.0 <= ih {
                                    format!("left:{}px;top:{}px", m.x, m.y)
                                } else {
                                    let bottom = (ih - m.y + m.h + 4.0).max(4.0);
                                    format!("left:{}px;bottom:{bottom}px", m.x)
                                }
                            }
                        })
                        .unwrap_or_default()
                }
                on:click=|e: leptos::ev::MouseEvent| e.stop_propagation()
                on:mouseenter=move |_| {
                    if menu.get_untracked().is_some_and(|m| m.pick.is_some()) {
                        hover_keep();
                    }
                }
                on:mouseleave=move |_| {
                    // Only the tag picker closes by leaving: the other popups are opened
                    // by a click and closed by one (or by Escape).
                    if menu.get_untracked().is_some_and(|m| m.pick.is_some()) {
                        hover_close_soon(move || set_menu.set(None));
                    }
                }
            >
                {move || {
                    menu.get().and_then(|m| m.anchor).map(|a| {
                        view! {
                            <div class="menu-head">
                                <span
                                    class=if a.leaf { "seg leaf on" } else { "seg on" }
                                    style=format!(
                                        "width:{:.1}px;height:{:.1}px",
                                        a.w,
                                        a.h,
                                    )
                                >{a.label.clone()}</span>
                            </div>
                        }
                    })
                }}
                <div class="menu-body">
                    <Show
                        when=move || menu.get().is_some_and(|m| m.title.is_some())
                        fallback=|| ()
                    >
                        <div class="menu-title">
                            {move || menu.get().and_then(|m| m.title).unwrap_or_default()}
                        </div>
                    </Show>
                    {move || {
                        let Some(m) = menu.get() else { return ().into_any() };
                        // The tag picker: one level of the forest, one toggle per row.
                        // The popup stays open — picking several tags is the point, and
                        // a menu that closes on each pick makes that several open/pick
                        // cycles. Whether a pick closes is the caller's choice (`cb`);
                        // this shape never does.
                        if let Some(p) = m.pick.clone() {
                            // Three reactive scopes, deliberately independent: the base
                            // column, the list of hovered levels, and each hovered column.
                            // Hovering a row must not re-render the rows above it — the
                            // element under the pointer would be replaced between
                            // `mousedown` and `mouseup`, and the click would land on
                            // nothing (a column you can hover but not click).
                            let base_col = {
                                let p = Arc::clone(&p);
                                let cb = Arc::clone(&m.cb);
                                move || {
                                    let forest = roots.get();
                                    let levels = tag_levels(&forest);
                                    let chosen = p.chosen.get();
                                    let level = p.level.get();
                                    let lvl = p.level;
                                    let tr = p.trail;
                                    let mut col: Vec<AnyView> = Vec::new();
                                    // `..` belongs to this column only: it replaces the
                                    // level with its parent, which the right-hand columns
                                    // do not have (each of them IS a child level).
                                    if !level.is_empty() {
                                        let up = parent_of(&level).to_string();
                                        col.push(
                                            view! {
                                                <button class="fitem up" title=up.clone()
                                                    on:click=move |_| {
                                                        lvl.set(up.clone());
                                                        tr.set(Vec::new());
                                                    }
                                                >".."</button>
                                            }
                                            .into_any(),
                                        );
                                    }
                                    if level.is_empty() {
                                        // The forest's top is its roots: a path prefix, not a
                                        // tag, so its row opens a column instead of picking.
                                        for (label, kids) in root_rows(&forest) {
                                            let (go, hov1, hov2, hov3) = (
                                                label.clone(),
                                                label.clone(),
                                                label.clone(),
                                                label.clone(),
                                            );
                                            col.push(
                                                view! {
                                                    <div class="frow"
                                                        on:mousemove=move |ev: leptos::ev::MouseEvent| {
                                                            // `mousemove`, not `mouseenter`: the popup opens
                                                            // under a pointer that has not moved, so a row that
                                                            // lands there would unfold a column nobody asked for.
                                                            let want = if kids {
                                                                vec![Step { path: hov1.clone(), top: row_top(&ev) }]
                                                            } else {
                                                                Vec::new()
                                                            };
                                                            if tr.with(|c| *c != want) {
                                                                tr.set(want);
                                                            }
                                                        }
                                                    >
                                                        <button class="fitem" title=hov2
                                                            class:cur=move || {
                                                                tr.get().first().is_some_and(|f| f.path == hov3)
                                                            }
                                                            on:click=move |_| {
                                                                lvl.set(go.clone());
                                                                tr.set(Vec::new());
                                                            }
                                                        >{label.clone()}</button>
                                                        {kids.then(|| view! { <span class="fgo">"›"</span> })}
                                                    </div>
                                                }
                                                .into_any(),
                                            );
                                        }
                                    } else {
                                        for (id, label, kids, path) in level_rows(&levels, &level) {
                                            let on = chosen.contains(&id);
                                            let cb = Arc::clone(&cb);
                                            let (hov1, hov2, hov3) =
                                                (path.clone(), path.clone(), path.clone());
                                            col.push(
                                                view! {
                                                    <div class="frow"
                                                        on:mousemove=move |ev: leptos::ev::MouseEvent| {
                                                            // `mousemove`, not `mouseenter`: the popup opens
                                                            // under a pointer that has not moved, so a row that
                                                            // lands there would unfold a column nobody asked for.
                                                            let want = if kids {
                                                                vec![Step { path: hov1.clone(), top: row_top(&ev) }]
                                                            } else {
                                                                Vec::new()
                                                            };
                                                            if tr.with(|c| *c != want) {
                                                                tr.set(want);
                                                            }
                                                        }
                                                    >
                                                        <button class="fitem" class:on=on title=hov2
                                                            class:cur=move || {
                                                                tr.get().first().is_some_and(|f| f.path == hov3)
                                                            }
                                                            on:click=move |_| (cb)(id)
                                                        >{label}</button>
                                                        {kids.then(|| view! { <span class="fgo">"›"</span> })}
                                                    </div>
                                                }
                                                .into_any(),
                                            );
                                        }
                                    }
                                    view! { <div class="lcol">{col}</div> }.into_any()
                                }
                            };

                            let trail_list = {
                                let p = Arc::clone(&p);
                                move || {
                                    p.trail.get().into_iter().enumerate().collect::<Vec<_>>()
                                }
                            };
                            let trail_col = {
                                let p = Arc::clone(&p);
                                let cb = Arc::clone(&m.cb);
                                move |(i, step): (usize, Step)| {
                                    let path = step.path.clone();
                                    // the column starts on the line of the row that opened it
                                    let top = step.top;
                                    let forest = roots.get();
                                    let levels = tag_levels(&forest);
                                    let chosen = p.chosen.get();
                                    let tr = p.trail;
                                    // the trail up to this column, tops and all: a deeper step
                                    // has to leave the columns above it where they were
                                    let prefix: Vec<Step> =
                                        p.trail.get().into_iter().take(i + 1).collect();
                                    let mut col: Vec<AnyView> = Vec::new();
                                    for (id, label, kids, sub) in level_rows(&levels, &path) {
                                        let on = chosen.contains(&id);
                                        let cb = Arc::clone(&cb);
                                        let (sub2, sub3, sub4) =
                                            (sub.clone(), sub.clone(), sub.clone());
                                        let sub_col = i + 1;
                                        let leaf_cut = prefix.clone();
                                        let deeper = prefix.clone();
                                        let sub5 = sub.clone();
                                        col.push(
                                            view! {
                                                <div class="frow"
                                                    on:mousemove=move |ev: leptos::ev::MouseEvent| {
                                                        let want = if kids {
                                                            let mut d = deeper.clone();
                                                            d.push(Step { path: sub5.clone(), top: row_top(&ev) });
                                                            d
                                                        } else {
                                                            leaf_cut.clone()
                                                        };
                                                        if tr.with(|c| *c != want) {
                                                            tr.set(want);
                                                        }
                                                    }
                                                >
                                                    <button class="fitem" class:on=on title=sub2
                                                        class:cur=move || {
                                                            tr.get().get(sub_col).is_some_and(|f| f.path == sub4)
                                                        }
                                                        on:click=move |_| (cb)(id)
                                                    >{label}</button>
                                                    {kids.then(|| view! { <span class="fgo">"›"</span> })}
                                                </div>
                                            }
                                            .into_any(),
                                        );
                                        let _ = sub3;
                                    }
                                    view! {
                                        <div class="lcol" style=format!("--top:{top}px")>{col}</div>
                                    }
                                    .into_any()
                                }
                            };

                            return view! {
                                <div class="lcols">
                                    {base_col}
                                    <For each=trail_list key=|(_, s): &(usize, Step)| s.path.clone()
                                        children=trail_col />
                                </div>
                            }
                            .into_any();
                        }
                        // Every item calls the menu's own callback: whether a pick
                        // closes the popup is the caller's business, not the view's.
                        match m.cols {
                            Some(cols) => {
                                let mut out: Vec<AnyView> = Vec::new();
                                for (head, items) in cols.iter() {
                                    let mut btns: Vec<AnyView> = Vec::new();
                                    for (id, label, path) in items {
                                        let (id, label, path) = (*id, label.clone(), path.clone());
                                        let cb = Arc::clone(&m.cb);
                                        btns.push(
                                            view! {
                                                <button class="menu-item" title=path
                                                    on:click=move |_| (cb)(id)>{label}</button>
                                            }
                                            .into_any(),
                                        );
                                    }
                                    out.push(
                                        view! {
                                            <div class="mcol">
                                                {(!head.is_empty()).then(|| view! {
                                                    <div class="mcol-h">{head.clone()}</div>
                                                })}
                                                {btns}
                                            </div>
                                        }
                                        .into_any(),
                                    );
                                }
                                view! { <div class="mcols">{out}</div> }.into_any()
                            }
                            None => {
                                let mut btns: Vec<AnyView> = Vec::new();
                                for (id, label) in m.items.iter() {
                                    let (id, label) = (*id, label.clone());
                                    let cb = Arc::clone(&m.cb);
                                    btns.push(
                                        view! {
                                            <button class="menu-item"
                                                on:click=move |_| (cb)(id)>{label}</button>
                                        }
                                        .into_any(),
                                    );
                                }
                                view! { <div>{btns}</div> }.into_any()
                            }
                        }
                    }}
                </div>
            </div>
        </Show>
        <Show when=move || shot.get().is_some() fallback=|| ()>
            <div class="shot" style=move || {
                let (_, x, y, _) = shot.get().unwrap_or((0, 0.0, 0.0, String::new()));
                let (iw, ih) = web_sys::window()
                    .map(|w| {
                        (
                            w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(800.0),
                            w.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(600.0),
                        )
                    })
                    .unwrap_or((800.0, 600.0));
                format!(
                    "left:{}px;top:{}px",
                    (x + 16.0).min(iw - 340.0),
                    (y + 16.0).min(ih - 220.0)
                )
            }>
                <img
                    src=move || shot.get().map(|(_, _, _, d)| d).unwrap_or_default()
                    alt=""
                    on:error=move |_| {
                        // The thumbnail is written by the daemon once the page is
                        // ready; a page older than this feature has no file, and a
                        // missing file must still show something.
                        let Some((pid, x, y, src)) = shot.get_untracked() else { return };
                        if !src.starts_with("/thumbs/") {
                            return; // the fallback itself failed: stop here
                        }
                        spawn_local(async move {
                            match http::shot(pid).await {
                                Ok(Some(data)) => set_shot.set(Some((pid, x, y, data))),
                                Ok(None) => {}
                                Err(e) => web_sys::console::warn_1(
                                    &format!("shot: {e}").into(),
                                ),
                            }
                        });
                    }
                />
            </div>
        </Show>
    };

    view! {
        <div class="panel"
            style=move || format!("--indent:{}em", indent.get())
            on:click=move |_| {
            // any background click dismisses the popup; a pick inside it is
            // stopped by the menu's own handler
            set_menu.set(None);
        }>
            {side}
            <div class="col">
                {hdr}
                {main}
            </div>
            // menus and the hover preview: siblings of the scroller, so nothing
            // a popup draws is clipped by the tree's overflow
            {popups}
        </div>
    }
}

/// One surface-switch button. `name` is the view key (`event::VIEW` /
/// `hook::VIEW` keep the tabs and the branches on one spelling), `label`
/// is what the operator reads.
#[component]
fn ViewTab(
    name: &'static str,
    label: &'static str,
    view: ReadSignal<String>,
    set_view: WriteSignal<String>,
) -> impl IntoView {
    view! {
        <button
            class=move || if view.get() == name { "b v on" } else { "b v" }
            on:click=move |_| set_view.set(name.to_string())
        >{label}</button>
    }
}

/// One page row (JS `PageNode` port). Returns `AnyView`: recursion with
/// `impl IntoView` cannot name its own type; boxed views break the cycle.
/// How many rows one batch of the list costs. The list is drawn flat (depth as padding, not as
/// nesting) so that a long history can be handed out in batches: rendering every row of an
/// unbounded log is the one thing that does not scale here.
const PAGE_BATCH: usize = 30;

/// Depth-first slice of the tree, at most `limit` rows, children of a collapsed node skipped.
/// Depth rides along because the rows are no longer nested: one flat `For` draws them all.
fn flatten(nodes: &[Node], limit: usize) -> Vec<(usize, Node)> {
    fn walk(nodes: &[Node], depth: usize, limit: usize, out: &mut Vec<(usize, Node)>) {
        for n in nodes {
            if out.len() >= limit {
                return;
            }
            out.push((depth, n.clone()));
            if n.open {
                walk(&n.kids, depth + 1, limit, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, 0, limit, &mut out);
    out
}

fn page_node(nd: Node, cx: RowCtx, depth: usize) -> AnyView {
    let p = Arc::clone(&nd.p);
    let closed = p.closed;
    let page_id = p.id;
    let cur_tags = std::sync::Arc::new(p.tag_ids.clone());
    let page = (*p).clone();
    // the row wears `on` once the console has activated it; `closed` dims it,
    // and both can be true (a closed row is still the one you clicked)
    let active = cx.active;
    let node_cls = move || {
        let mut s = String::from("node");
        if closed {
            s.push_str(" closed");
        }
        if active.get() == Some(page_id) {
            s.push_str(" on");
        }
        s
    };

    // One slot, one verb at a time, and the verb is the shape: a hollow square closes the live
    // window, an X deletes the closed row, and that X is the only delete path in this list.
    //
    // A pinned row cannot be deleted at all — the store refuses it (lifecycle::delete_page) — so
    // its slot keeps the square and is disabled: the same "the row is here, nothing to do" reading
    // as the live state, which is exactly true, and no picture ever promises a verb that will come
    // back as an error.
    let pinned_now = p.pinned;
    let state_path = if closed { "/delete" } else { "/close" };
    let hint = if pinned_now {
        "pinned — unpin to delete"
    } else if closed {
        "Delete from the list"
    } else {
        "Close window"
    };
    let state = view! {
        <button class="act"
            title=hint
            disabled=pinned_now
            on:click={move |e: leptos::ev::MouseEvent| {
                e.stop_propagation();
                let path = state_path;
                let body = serde_json::json!({"page_id": page_id});
                spawn_local(async move {
                    let _ = http::verb(path, body).await;
                });
            }}
        >{if closed && !pinned_now {
            // An X for the closed row: the only delete path in the list, and the one shape that says
            // "take it away" without borrowing the window's own mark.
            view! {
                <svg
                    viewBox="0 0 24 24"
                    aria-hidden="true"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="1.4"
                    stroke-linecap="round"
                >
                    <path d="M7 7l10 10M17 7L7 17"/>
                </svg>
            }
            .into_any()
        } else {
            // The hollow square is the window itself: press it to close. A pinned closed row wears the
            // same square with a square dot inside, disabled — "this page is stopped, and it is
            // anchored". The inner mark is a square because the outer shape is: one square drawn
            // inside another reads as the same figure in two sizes, while a round dot in a square
            // reads as a second, unrelated mark. (The pin's own glyph stays a ring around a dot —
            // that is the pin, not the state slot.)
            view! {
                <svg
                    viewBox="0 0 24 24"
                    aria-hidden="true"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="1.2"
                    stroke-linejoin="round"
                >
                    <path d="M5.5 5.5h13v13h-13z"/>
                    {pinned_now
                        .then(|| {
                            view! {
                                <rect
                                    x="10.0"
                                    y="10.0"
                                    width="4.0"
                                    height="4.0"
                                    fill="currentColor"
                                    stroke="none"
                                />
                            }
                        })}
                </svg>
            }
            .into_any()
        }}</button>
    };
    // ▾/▸ collapse twisty (local UI state: persisted to localStorage,
    // never to the store — the node owns business data, the panel owns
    // its own cache, ADR-0028's boundary)
    let tw = if nd.kids.is_empty() {
        ""
    } else if nd.open {
        "▾"
    } else {
        "▸"
    };
    let on_tw = {
        let collapsed = cx.collapsed; // Copy: no cx partial move
        let ui = cx.ui.clone();
        move |_| {
            let mut next: Vec<u64> = Vec::new();
            collapsed.update(|c| {
                let mut n: Vec<u64> = (**c).clone();
                match n.iter().position(|x| *x == page_id) {
                    Some(i) => {
                        n.remove(i);
                    }
                    None => n.push(page_id),
                }
                next = n.clone();
                *c = Arc::new(n);
            });
            ui.save_collapsed(&next);
        }
    };
    let twbtn = view! { <button class="tw" on:click=on_tw>{tw}</button> };
    // title link: the row's whole action — focus a live window, reopen a
    // closed one (a closed row has no CDP target left, and /focus_page
    // refuses it; reopening is the only way the link can "activate" it).
    let title = p.title.clone();
    let hover_cb = Arc::clone(&cx.hover);
    let hover_end = Arc::clone(&cx.hover_end);
    let thumbs = cx.thumbnails;
    let shot_sig = cx.shot;
    let url = p.url.clone();
    // The row's action, shared by the title link and the row itself: a child
    // row is indented, so the gap beside a title is exactly where a click
    // lands, and nothing in it used to answer.
    //
    // What the click does is open the page, not go to it: the url goes to the
    // default browser and no mudra window is raised, so the console keeps the
    // focus it had. A closed row and a live one are the same click now — the
    // browser decides whether it already has that page.
    // An `Arc` because two handlers call it (the title link and the row box) and
    // it owns the url now: a plain closure would have to be moved twice.
    // The click names the ROW, not the address: a page is an id, and opening by
    // url would mint a second page for an article the list already holds (which
    // lands at the top and reads as "my list reordered itself"). A live row is
    // focused, a closed one is reopened onto the same id (/reopen hands the
    // arriving target back to this row, see PendingRevive).
    let open_path = if closed { "/reopen" } else { "/focus_page" };
    let act: Arc<dyn Fn() + Send + Sync> = {
        Arc::new(move || {
            spawn_local(async move {
                // only a press that landed may light the row: `/reopen` can refuse
                // (the page is gone, its instance is down) and a row painted active
                // while nothing opened is a lie the reader cannot undo
                match http::verb(open_path, serde_json::json!({"page_id": page_id})).await {
                    Ok(_) => active.set(Some(page_id)),
                    Err(_) => active.set(None),
                }
            });
        })
    };
    let link = view! {
        <a class="link" href=url
            on:click={
                let act = Arc::clone(&act);
                move |e: leptos::ev::MouseEvent| {
                    e.prevent_default();
                    e.stop_propagation(); // the row's own handler does the rest
                    act();
                }
            }
            on:mousemove={move |e: leptos::ev::MouseEvent| {
                if !thumbs.get_untracked() {
                    return; // ui.thumbnails=false: no request, no render
                }
                hover_cb(page_id, e.client_x() as f64, e.client_y() as f64);
            }}
            on:mouseleave={
                let end = Arc::clone(&hover_end);
                move |_| {
                    shot_sig.set(None);
                    end(); // a shot armed 100 ms ago must not arrive after this
                }
            }
        >{title}</a>
    };
    // the mark, walked by one click per step: unread (a dot) → read (a check) →
    // pinned (a pin) → unread. Pinned freezes the log below, so this button is
    // the only place the third state is set by hand.
    let read = p.read;
    let pinned = p.pinned;
    let (mark_state, next_state, hint) = if pinned {
        ("pinned", "unread", "pinned — click to unpin")
    } else if read {
        ("read", "pinned", "read — click to pin")
    } else {
        ("unread", "read", "unread — click to mark read")
    };
    let read_set = Arc::clone(&cx.set_state);
    let brief_set = Arc::clone(&cx.brief_done);
    let is_brief_row = is_brief(&p.url);
    let read_mark = {
        let glyph = match mark_state {
            // A ring around a dot: the mark that says "this one is fixed in place" without drawing
            // a pin's head and point, which at 11px read as a small ugly cross. The stroke is lighter
            // than the check's (2.6) so the three states weigh the same.
            "pinned" => view! {
                <svg viewBox="0 0 24 24" aria-hidden="true" fill="none">
                    <circle cx="12" cy="12" r="8.4" stroke="currentColor" stroke-width="1.9"/>
                    <circle cx="12" cy="12" r="2.4" fill="currentColor"/>
                </svg>
            }
            .into_any(),
            "read" => view! {
                <svg viewBox="0 0 24 24" aria-hidden="true">
                    <path
                        d="M20 6 9 17l-5-5"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="2.6"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                    />
                </svg>
            }
            .into_any(),
            _ => view! {
                <svg viewBox="0 0 24 24" aria-hidden="true">
                    <circle cx="12" cy="12" r="4.6" fill="currentColor"/>
                </svg>
            }
            .into_any(),
        };
        view! {
            <button
                class="rd"
                class=("done", read && !pinned)
                class=("pin", pinned)
                title=hint
                on:click=move |e: leptos::ev::MouseEvent| {
                    e.stop_propagation();
                    if is_brief_row {
                        // one brief, one act: the document and its links finish together
                        brief_set(page_id);
                    } else {
                        read_set(page_id, next_state);
                    }
                }
            >{glyph}</button>
        }
    };
    // the meta line: the time — which instant that time is (last open, or the
    // finish) the row's own leading mark already says, so the line does not
    // repeat it, and how often the page came back is the log's business, not a
    // number beside the clock
    let opens_at = p.opens_at.clone();
    let when = shown_at(&p);
    let done_at = p.done_at;
    let finished = read && done_at != 0;
    // Hovering the meta opens the log itself: every instant the page came back,
    // newest first, capped at a dozen (older ones are counted, not dropped in
    // silence). The layer is fixed: the tree scrolls, and a child popover would
    // be cut off at the fold. It takes no pointer, so it can never be "stuck
    // open" behind the cursor.
    let series = {
        // one list, one order: finishing is an instant in the same log, not a
        // heading above it
        let mut events: Vec<(u64, bool)> = opens_at.iter().map(|t| (*t, false)).collect();
        if finished {
            events.push((done_at, true));
        }
        events.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
        let total = events.len();
        let shown = 12.min(total);
        let mut lines: Vec<AnyView> = events
            .into_iter()
            .take(shown)
            .map(|(ts, fin)| {
                if fin {
                    view! {
                        <li class="fin">
                            <svg class="mm" viewBox="0 0 16 16" aria-hidden="true">
                                <circle cx="8" cy="8" r="3.6" fill="currentColor"/>
                            </svg>
                            {stamp(ts)}
                        </li>
                    }
                    .into_any()
                } else {
                    view! { <li>{stamp(ts)}</li> }.into_any()
                }
            })
            .collect();
        if total > shown {
            lines.push(
                view! { <li class="more">{format!("+{} earlier", total - shown)}</li> }.into_any(),
            );
        }
        if total == 0 {
            lines.push(view! { <li class="more">"no opens recorded"</li> }.into_any());
        }
        lines
    };
    let log_rows = series.len();
    let (log_at, set_log_at) = signal(Option::<(f64, f64)>::None);
    let open_log = move |e: leptos::ev::MouseEvent| {
        use wasm_bindgen::JsCast;
        let Some(target) = e.current_target() else {
            return;
        };
        let el: web_sys::Element = target.unchecked_into();
        let r = el.get_bounding_client_rect();
        // below the mark, unless that would run off the window — then above it
        let tall = 18.0 * (log_rows as f64) + 14.0;
        let below = r.bottom() + 4.0;
        let top = if below + tall > window_height() {
            (r.top() - tall - 4.0).max(4.0)
        } else {
            below
        };
        set_log_at.set(Some((r.left(), top)));
    };
    let close_log = move |_: leptos::ev::MouseEvent| set_log_at.set(None);
    let meta = view! {
        <span
            class="meta"
            on:mouseenter=open_log
            on:mouseleave=close_log
        >
            <i>{move || time_ago(when)}</i>
        </span>
    };
    // always in the DOM, shown by a style — a Show would have to build its child
    // per call, and a view is not Clone
    let log_layer = view! {
        <span
            class="times"
            style:display=move || {
                if log_at.get().is_some() { "block" } else { "none" }
            }
            style:left=move || format!("{:.0}px", log_at.get().map_or(0.0, |p| p.0))
            style:top=move || format!("{:.0}px", log_at.get().map_or(0.0, |p| p.1))
        >
            <ol>{series}</ol>
        </span>
    };

    // row-2: the page's three numbers + one capsule per plain tag + ＋
    let by_id_row = cx.by_id;
    // the two numbers as one mark each: a star for importance, a flame for
    // urgency. The score rides the mark, and the
    // ladder you pick from appears on hover — five copies of the same glyph,
    // so "how much" reads as "how many of these" instead of abstract dots.
    let ranks = {
        let set = Arc::clone(&cx.set_rank);
        let mut out = Vec::new();
        // importance is amber the way a mark is amber, urgency red the way a warning is red: the
        // colour says what the number is ABOUT, so it belongs to the call site, not to the stylesheet
        for (axis, class, label, cur, tint) in [
            ("importance", "imp", "importance", p.importance, "var(--on)"),
            (
                "urgency",
                "urg",
                "urgency",
                p.urgency,
                "oklch(0.546 0.203 28.7)",
            ),
        ] {
            let set = Arc::clone(&set);
            out.push(rank_fuse(
                class,
                label,
                "rk",
                class,
                tint,
                true,
                // a rating clears by clicking the notch it is on, not by a click that drops it
                false,
                move || cur,
                move |v: Option<u8>| set(page_id, axis, v.unwrap_or(0)),
            ));
        }
        out
    };
    let only_add = Arc::clone(&cur_tags);
    let row2 = view! {
        <div class="tags" class:only=move || only_add.is_empty()>
            <For
                each={
                    let cur_tags = std::sync::Arc::clone(&cur_tags);
                    move || {
                    let m = by_id_row.get();
                    cur_tags
                        .iter()
                        .filter_map(|id| m.get(id).cloned())
                        // JS normalTags: plain tags only (no root, no rank)
                        .filter(|n| !n.root && n.rank.is_none())
                        .collect::<Vec<Arc<TagNode>>>()
                    }
                }
                key=|n| n.id
                children={
                    let page = page.clone();
                    let open_seg = Arc::clone(&cx.open_seg);
                    let set_tags = Arc::clone(&cx.set_tags);
                    let cur_tags = Arc::clone(&cur_tags);
                    move |t: Arc<TagNode>| {
                        // per-item clones: the outer closure is Fn, so
                        // captured Arcs/Vecs must be cloned into each
                        // callback rather than moved
                        let _ = &cur_tags;
                        let open_seg = Arc::clone(&open_seg);
                        let set_tags = Arc::clone(&set_tags);
                        let path = t.path.clone().unwrap_or_default();
                        let tag = (*t).clone();
                        let page2 = page.clone();
                        let page3 = page.clone();
                        let ids = page.tag_ids.clone();
                        let on_seg: tf::SegCb = {
                            let tag2 = tag.clone();
                            let segs: Vec<String> = path
                                .split("::")
                                .map(str::to_string)
                                .collect();
                            Arc::new(move |depth: usize, el: &HtmlElement| {
                                let r = el.get_bounding_client_rect();
                                open_seg(
                                    page2.clone(),
                                    tag2.clone(),
                                    depth,
                                    MenuAnchor {
                                        left: r.left(),
                                        top: r.top(),
                                        w: r.width(),
                                        h: r.height(),
                                        label: segs
                                            .get(depth)
                                            .cloned()
                                            .unwrap_or_default(),
                                        leaf: depth + 1 == segs.len(),
                                    },
                                );
                            })
                        };
                        let on_remove: tf::VoidCb = {
                            let tid = tag.id;
                            Arc::new(move || {
                                let next: Vec<u32> =
                                    ids.iter().copied().filter(|x| *x != tid).collect();
                                set_tags(page3.id, next);
                            })
                        };
                        // The row only ASSIGNS tags — the tree is where a tag is
                        // created, renamed or moved — so the capsule carries no
                        // "add child" arm: one control, one meaning.
                        {move || {
                            tf::capsule(
                                path.clone(),
                                cx.row_leaf.get(),
                                Arc::clone(&on_seg),
                                Some(Arc::clone(&on_remove)),
                                None,
                            )
                        }}
                    }
                }
            />
            <button class="b add"
                title="tags — hover to open the list, click to keep it"
                on:mouseenter={
                    // Hover is the way in (the header's `＋` behaves the same), so the
                    // pointer never has to aim twice: enter the `＋`, the list opens.
                    let add_tag = Arc::clone(&cx.add_tag);
                    let hover = Arc::clone(&cx.tag_hover);
                    let cur_tags = Arc::clone(&cur_tags);
                    move |e: leptos::ev::MouseEvent| {
                        (hover)(true);
                        let (x, y, h) = e
                            .target()
                            .and_then(|t| t.dyn_ref::<web_sys::HtmlElement>().cloned())
                            .map(|el| {
                                let r = el.get_bounding_client_rect();
                                (r.left(), r.bottom() + 2.0, r.height())
                            })
                            .unwrap_or((e.client_x() as f64, e.client_y() as f64, 0.0));
                        (add_tag)(page_id, (*cur_tags).clone(), x, y, h);
                    }
                }
                on:mouseleave={
                    let hover = Arc::clone(&cx.tag_hover);
                    move |_| (hover)(false)
                }
                on:click={
                    let add_tag = Arc::clone(&cx.add_tag);
                    let cur_tags = Arc::clone(&cur_tags);
                    move |e: leptos::ev::MouseEvent| {
                        e.stop_propagation();
                        // the picker opens at the pointer, not at the page's
                        // top-left corner (0,0 was the old fixed spot)
                        (add_tag)(
                            page_id,
                            (*cur_tags).clone(),
                            e.client_x() as f64,
                            e.client_y() as f64,
                            0.0,
                        );
                    }
                }>{tf::plus()}</button>
        </div>
    };

    // One container per page, and the list is flat: the depth that used to be the nesting is now a
    // padding, because a nested `For` cannot be cut off at a row budget — a batch has to stop
    // somewhere in document order, and document order is only knowable once the rows are siblings.
    // `--indent` still carries the step (config.kdl `ui.indent`), multiplied by the row's depth.
    let indent_style = format!("--depth: {depth}");
    // the row box's own click, sharing the title's action
    let row_act = {
        let act = Arc::clone(&act);
        move || act()
    };
    view! {
        <div class=node_cls style=indent_style>
                <div class="ncard"
                    on:click={move |e: leptos::ev::MouseEvent| {
                        // the row is the page's click target; its controls
                        // (twisty, state glyph, tag chips, rank pips) are not
                        if let Some(t) = e.target()
                            && let Some(el) = t.dyn_ref::<leptos::web_sys::Element>()
                            && el.closest("button, .tags, .axis, .menu, .rk").ok().flatten().is_some()
                        {
                            return;
                        }
                        row_act();
                    }}>
                // the page's tags live on the link's own line: a page is one
                // line (its `＋` under the title read as a second page)
                <div class="row1">{twbtn}{read_mark}{state}{link}{meta}{log_layer}{ranks}{row2}</div>
            </div>
        </div>
    }
    .into_any()
}

/// The three sort keys as glyphs — the same stops the rows use: a stopwatch for time, the star
/// and the flame the marks already carry, so the bar and the list speak one language.
fn sort_svg(kind: &'static str) -> AnyView {
    match kind {
        "importance" => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true">
                <path
                    d="M12 2.4l2.95 6.1 6.55.9-4.75 4.6 1.15 6.6L12 17.5l-5.9 3.1 1.15-6.6L2.5 9.4l6.55-.9z"
                    fill="currentColor"
                />
            </svg>
        }
        .into_any(),
        "urgency" => view! {
            <svg viewBox=FLAME_VIEWBOX aria-hidden="true"><path d=FLAME fill="currentColor"/></svg>
        }
        .into_any(),
        _ => view! {
            <svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor"
                stroke-width="1.8" stroke-linecap="round">
                <circle cx="12" cy="13.4" r="7.2"/>
                <path d="M12 13.2V9"/>
                <path d="M9.6 3.4h4.8M12 3.4v2.2"/>
            </svg>
        }
        .into_any(),
    }
}

/// A tag a page can actually carry: not a rank pip, not a rank axis (those
/// two are the pips' business). One rule for every menu that offers tags.
fn plain_tag(n: &TagNode) -> bool {
    n.rank.is_none() && n.rank_axis.is_none()
}

/// The filter chips grouped by tag-tree prefix: `situation::inbox` and
/// `situation::work` become one capsule whose head names the tree once,
/// instead of the tree name being repeated in every chip. Order is first
/// appearance in the forest walk, so a group does not jump between renders.
/// Every selectable tag as `(depth, id, path)`, in forest order. The cascade needs the tags that
/// carry children — the leaves index deliberately holds only the ones that do not.
fn tag_levels(roots: &[TagNode]) -> Vec<(usize, u32, String)> {
    // Depth comes from the path, not from the walk: the forest hangs off synthetic roots whose
    // nesting says nothing about how deep a tag is (`work` and `work::reading` are both plain
    // children of one of them). The path's segment count is the level the reader sees.
    fn walk(n: &TagNode, out: &mut Vec<(usize, u32, String)>) {
        if !n.root && n.rank.is_none() && n.rank_axis.is_none() {
            if let Some(p) = &n.path {
                out.push((p.split("::").count(), n.id, p.clone()));
            }
        }
        for c in &n.children {
            walk(c, out);
        }
    }
    let mut out = Vec::new();
    for r in roots {
        walk(r, &mut out);
    }
    out
}

/// The forest's top: its roots, as `(name, has_children)`. Roots are the containers a
/// tag's path is built from (`situation::inbox` hangs off `situation`), and they are not
/// tags anyone can assign, so the picker only opens them.
fn root_rows(roots: &[TagNode]) -> Vec<(String, bool)> {
    roots
        .iter()
        .filter(|r| plain_tag(r))
        .map(|r| (r.name.clone(), !r.children.is_empty()))
        .collect()
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once("::").map(|(p, _)| p).unwrap_or("")
}

/// The tags directly under `level` as the picker draws them: `(id, label, has_children,
/// path)`. Labels are the level's own names — the path is what the tooltip says — and a
/// tag with children carries the flag that gives its row a `›`. The empty level is the
/// roots and is drawn by `root_rows` instead, because a root is a path prefix, not a tag.
fn level_rows(levels: &[(usize, u32, String)], level: &str) -> Vec<(u32, String, bool, String)> {
    levels
        .iter()
        .filter(|(_, _, p)| parent_of(p) == level)
        .map(|(_, id, p)| {
            let label = p.rsplit("::").next().unwrap_or(p).to_string();
            let kids = levels.iter().any(|(_, _, q)| parent_of(q) == p.as_str());
            (*id, label, kids, p.clone())
        })
        .collect()
}

thread_local! {
    /// One timer for the tag picker: whichever `＋` or list is hovered, there is one
    /// menu, so there is one deadline to cancel.
    static HOVER_TIMER: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Close the hovered menu a moment from now.
///
/// The `＋` and the list are two layers, not two siblings: the gap the pointer crosses
/// between them fires `mouseleave` on the button, and without this delay the menu would
/// vanish under the hand that is reaching for it. Entering the list cancels the deadline
/// (`hover_keep`), so the delay only ever covers the crossing.
fn hover_close_soon(close: impl Fn() + 'static) {
    let Some(win) = web_sys::window() else { return };
    let prev = HOVER_TIMER.with(|c| c.replace(0));
    if prev != 0 {
        win.clear_timeout_with_handle(prev);
    }
    let cb = wasm_bindgen::prelude::Closure::<dyn FnMut()>::once_into_js(move || close());
    if let Ok(id) = win.set_timeout_with_callback_and_timeout_and_arguments_0(
        cb.unchecked_ref::<js_sys::Function>(),
        180,
    ) {
        HOVER_TIMER.with(|c| c.set(id));
    }
}

/// The pointer is on the menu (or the `＋`): drop any pending close.
fn hover_keep() {
    let prev = HOVER_TIMER.with(|c| c.replace(0));
    if prev != 0
        && let Some(win) = web_sys::window()
    {
        win.clear_timeout_with_handle(prev);
    }
}

/// Run `f` once, `ms` from now, cancelling whatever the same slot armed before.
///
/// A burst of hints is one reason to re-read, not N of them: the epoch bumps on
/// every page and tag write, while the collections the log, hook and adblock
/// views read never bump it — so a page-open burst used to fire one pull per
/// hint, N round trips for one changed list. The slot belongs to the caller:
/// two views must not cancel each other's pull.
pub(crate) fn later<F>(slot: &std::rc::Rc<std::cell::Cell<i32>>, ms: i32, f: F)
where
    F: FnOnce() + 'static,
{
    use wasm_bindgen::JsCast;
    // `once_into_js` wants an FnMut: the callable is taken out of the slot on
    // the first (and only) run, so a leaked timer cannot run it twice
    let mut once = Some(f);
    let cb = wasm_bindgen::prelude::Closure::<dyn FnMut()>::once_into_js(move || {
        if let Some(f) = once.take() {
            f();
        }
    });
    let Some(win) = web_sys::window() else { return };
    if slot.get() != 0 {
        win.clear_timeout_with_handle(slot.get());
    }
    if let Ok(id) = win.set_timeout_with_callback_and_timeout_and_arguments_0(
        cb.unchecked_ref::<js_sys::Function>(),
        ms,
    ) {
        slot.set(id);
    }
}

/// the window's inner height, for a layer that must not fall off the bottom
fn window_height() -> f64 {
    web_sys::window()
        .and_then(|w| w.inner_height().ok())
        .and_then(|h| h.as_f64())
        .unwrap_or(800.0)
}

/// The instant a row's meta line shows. The leading mark already says which one
/// it is — the pin for a kept page (its log stopped moving, so the only instant
/// still meaning anything is the one the reader fixed), the finish for a read
/// page, otherwise the **first** open. The tree's time order reads the same
/// instant: a tie the reader sees is a tie between the clocks on the rows, never
/// between times the rows are not showing.
///
/// A brief is a markdown document the daemon wrote: `/brief` stores it under
/// `<data>/md` and hangs its links off it. The console treats such a row as the
/// temporary list it is — its children keep the document's order, and marking it
/// read marks the whole thing.
fn is_brief(url: &str) -> bool {
    url.starts_with("file://") && url.ends_with(".md")
}

/// First open, not the last one: "last opened" moves every time the row is
/// clicked, so an order keyed on it reshuffles under the reader's own hand —
/// the list re-sorts while they are still reading it. First open is fixed for
/// the page's whole life; the finish time replaces it once the page is read, so
/// a finished page sorts by when it was finished and a live one never moves.
fn shown_at(p: &PageInfo) -> u64 {
    if p.pinned && p.pin_at != 0 {
        p.pin_at
    } else if p.read && p.done_at != 0 {
        p.done_at
    } else if p.opened_at != 0 {
        p.opened_at
    } else {
        p.last_open
    }
}

/// "12-09 11:28" in the reader's own hours: the log is read by a person, and a
/// UTC stamp would be a second clock to translate in the head
fn stamp(millis: u64) -> String {
    let d = js_sys::Date::new(&(millis as f64).into());
    format!(
        "{:02}-{:02} {:02}:{:02}",
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes()
    )
}

pub(crate) fn time_ago(millis: u64) -> String {
    if millis == 0 {
        return String::new();
    }
    let now = js_sys::Date::now() as u64;
    let s = now.saturating_sub(millis) / 1000;
    if s < 60 {
        "just now".into()
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86400 {
        format!("{}h ago", s / 3600)
    } else {
        format!("{}d ago", s / 86400)
    }
}