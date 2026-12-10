//! The tags view — the forest as a left-to-right tree you edit where it is
//! drawn. Add a child, rename in place, delete a subtree, drag a node onto
//! another to re-parent it. Connectors are curves because a tag tree is a
//! hierarchy, not a table: a straight line between two columns reads as a grid
//! rule, not as a parent link.
//!
//! Every write goes through the verbs the CLI and the page rows use
//! (`/create_tag`, `/tag_rename`, `/tag_delete`, `/tag_move`), and each of them
//! bumps the epoch, so the tree the daemon pushes back is the tree drawn here —
//! there is no local model to drift.

use std::sync::Arc;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

use crate::http::{self, TagNode};

/// The view key the panel switches on (lib.rs's tab and branch read it).
pub const VIEW: &str = "tags";

/// Node box and the gaps between columns/rows: one place, so the SVG edges and
/// the boxes cannot disagree about where a node ends.
const NODE_H: f64 = 24.0;
const COL_GAP: f64 = 52.0;
const ROW_H: f64 = 30.0;
/// One node's horizontal chrome: 6px of padding each side and the two borders.
const NODE_PAD: f64 = 14.0;
/// No node is narrower than this, so a one-character tag is still a box.
const NODE_MIN: f64 = 40.0;

/// The width a name needs at the node's own type. Measured, not guessed: the
/// nodes are absolutely placed, so a column's geometry has to exist before the
/// DOM does — a tree whose columns are guessed draws edges into empty space.
fn name_width(name: &str) -> f64 {
    thread_local! {
        static CTX: std::cell::RefCell<Option<web_sys::CanvasRenderingContext2d>> =
            std::cell::RefCell::new(None);
    }
    CTX.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return NODE_MIN };
            let Ok(el) = doc.create_element("canvas") else { return NODE_MIN };
            let Ok(canvas) = el.dyn_into::<web_sys::HtmlCanvasElement>() else { return NODE_MIN };
            let Ok(Some(raw)) = canvas.get_context("2d") else { return NODE_MIN };
            let Ok(ctx) = raw.dyn_into::<web_sys::CanvasRenderingContext2d>() else { return NODE_MIN };
            ctx.set_font("12px \"Noto Sans CJK SC\", sans-serif");
            *slot = Some(ctx);
        }
        match slot.as_ref() {
            Some(ctx) => (ctx.measure_text(name).map(|m| m.width()).unwrap_or(0.0) + NODE_PAD)
                .max(NODE_MIN),
            None => NODE_MIN,
        }
    })
}

/// One verb poster, shared by every node: a write, then the epoch hint that
/// re-pulls the forest (the panel's push fills in what the write changed).
type Post = Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync>;

/// What a new node is called until its editor commits a name. The store refuses
/// an empty name and takes (parent, name) as a sibling's identity, so a blank
/// node still needs a name — and a free one, or `create_tag` answers with the
/// node that already holds it and the editor opens on somebody else's tag.
const BLANK: &str = "new tag";

/// The first placeholder free among a node's children: `new tag`, `new tag 2`, …
/// — `create_tag` is idempotent on (parent, name), so a taken name would answer
/// with the node that already holds it instead of creating a new one.
fn free_name(taken: &[String]) -> String {
    let mut name = BLANK.to_string();
    let mut n = 1;
    while taken.contains(&name) {
        n += 1;
        name = format!("{BLANK} {n}");
    }
    name
}

/// Add a child under a node and open its editor: `(parent, names of its
/// children)`. The name is not asked for beforehand — the name belongs in the
/// tree, next to the siblings it has to be distinct from.
/// `None` is a root: a new tree starts with nothing to hang a child on.
type Create = Arc<dyn Fn(Option<u32>, Vec<String>) + Send + Sync>;

#[derive(Clone, PartialEq)]
struct Placed {
    id: u32,
    name: String,
    path: String,
    /// column (tree depth) and row (leaf order) — the two coordinates the tree
    /// is laid out on
    depth: usize,
    row: usize,
    parent: Option<u32>,
    rank: bool,
    /// the box: `x` from the column's left edge, `w` the name's measured width
    x: f64,
    w: f64,
}

impl Placed {
    fn y(&self) -> f64 {
        self.row as f64 * ROW_H
    }
}

/// Depth-first placement: leaves take successive rows, a parent sits on the
/// mean of its children's rows. That is what keeps an edge from crossing a
/// sibling row — the reason a tree is drawn instead of listed.
fn layout(roots: &[TagNode]) -> (Vec<Placed>, usize) {
    fn walk(
        nodes: &[TagNode],
        depth: usize,
        parent: Option<u32>,
        base: &str,
        rows: &mut usize,
        out: &mut Vec<Placed>,
    ) {
        for n in nodes {
            let path = if base.is_empty() {
                n.name.clone()
            } else {
                format!("{base}::{}", n.name)
            };
            let at = out.len();
            out.push(Placed {
                id: n.id,
                name: n.name.clone(),
                path: path.clone(),
                depth,
                row: 0,
                parent,
                rank: n.rank.is_some() || n.rank_axis.is_some(),
                x: 0.0,
                w: 0.0,
            });
            if n.children.is_empty() {
                out[at].row = *rows;
                *rows += 1;
            } else {
                let first = *rows;
                walk(&n.children, depth + 1, Some(n.id), &path, rows, out);
                let last = rows.saturating_sub(1);
                out[at].row = (first + last) / 2;
            }
        }
    }
    let mut out = Vec::new();
    let mut rows = 0usize;
    walk(roots, 0, None, "", &mut rows, &mut out);
    // A column is as wide as its widest node and the columns accumulate left to
    // right: per-node widths alone would leave a ragged left edge, and the
    // indent is what says "this box is one level down".
    let mut cols: Vec<f64> = Vec::new();
    for p in &mut out {
        p.w = name_width(&p.name);
        if cols.len() <= p.depth {
            cols.resize(p.depth + 1, NODE_MIN);
        }
        cols[p.depth] = cols[p.depth].max(p.w);
    }
    let mut lefts: Vec<f64> = Vec::with_capacity(cols.len());
    let mut at = 0.0;
    for w in &cols {
        lefts.push(at);
        at += w + COL_GAP;
    }
    for p in &mut out {
        p.x = lefts[p.depth];
    }
    (out, rows)
}

/// A cubic from the parent's right edge to the child's left edge: both control
/// points sit at the midpoint of the gap, which is what makes the curve leave
/// and enter horizontally instead of at an angle.
fn edge(parent: &Placed, child: &Placed) -> String {
    let (x1, y1) = (parent.x + parent.w, parent.y() + NODE_H / 2.0);
    let (x2, y2) = (child.x, child.y() + NODE_H / 2.0);
    let mx = (x1 + x2) / 2.0;
    format!("M {x1} {y1} C {mx} {y1}, {mx} {y2}, {x2} {y2}")
}

#[component]
pub fn TagsView(roots: ReadSignal<Arc<Vec<TagNode>>>, tick: ReadSignal<u64>) -> impl IntoView {
    let (seq, set_seq) = signal(0u64);
    let (err, set_err) = signal(String::new());
    let editing = RwSignal::new(None::<u32>);
    let dragging = RwSignal::new(None::<u32>);
    let over = RwSignal::new(None::<u32>);
    // a creation in flight: the (parent, name) the editor must open on once the
    // pushed row carrying it exists. `None` as the parent means a root.
    let (wanted, set_wanted) = signal(None::<(Option<u32>, String)>);

    let post: Post = Arc::new(move |verb: &'static str, body: serde_json::Value| {
        spawn_local(async move {
            match http::verb(verb, body).await {
                Ok(_) => {
                    set_err.set(String::new());
                    set_seq.update(|n| *n += 1);
                }
                Err(e) => set_err.set(e),
            }
        });
    });

    provide_context(Arc::clone(&post));

    // "+" creates the node first and then puts the caret in it. The old path
    // asked for the name in a browser dialog before anything existed, which put
    // the one thing being edited outside the tree it belongs to.
    //
    // The id is not taken from the answer: the WS envelope writes the REQUEST's
    // id under `id` on every reply, so a payload field of that name is lost. The
    // new node is found the way the reader finds it — by (parent, free name) —
    // once the push carrying it lands.
    let create: Create = Arc::new(move |parent: Option<u32>, taken: Vec<String>| {
        let name = free_name(&taken);
        // the store says "root" with an id of its own: -1 is the parent of
        // everything that has none
        let parent_id = parent.map(|p| p as i64).unwrap_or(-1);
        spawn_local(async move {
            match http::verb(
                "/create_tag",
                serde_json::json!({ "parent_id": parent_id, "name": name }),
            )
            .await
            {
                Ok(()) => {
                    set_err.set(String::new());
                    set_wanted.set(Some((parent, name)));
                }
                Err(e) => set_err.set(e),
            }
        });
    });
    provide_context(Arc::clone(&create));

    let model = Memo::new(move |_| {
        let _ = tick.get();
        let _ = seq.get();
        let (placed, rows) = layout(&roots.get());
        let width = placed
            .iter()
            .map(|p| p.x + p.w)
            .fold(0.0_f64, f64::max);
        (placed, rows, width)
    });

    // A "+" lands here: the row it created is only in the tree after the push,
    // and its id is read from the tree — never from the verb's answer.
    Effect::new(move |_| {
        let Some((parent, name)) = wanted.get() else { return };
        let (placed, ..) = model.get();
        if let Some(p) = placed.iter().find(|p| p.parent == parent && p.name == name) {
            editing.set(Some(p.id));
            set_wanted.set(None);
        }
    });

    // where the editor goes, if one is open: the editing node's box, taken from
    // the tree. `None` while the node is still on its way (a "+" sets `editing`
    // before the push that carries the new row).
    let target = Memo::new(move |_| {
        let id = editing.get()?;
        let (placed, ..) = model.get();
        let p = placed.iter().find(|p| p.id == id)?;
        Some((p.id, p.x, p.y(), p.w, p.name.clone()))
    });

    // The canvas scrolls inside the surface; its scrollbar is hidden like the
    // tree's, so it reports its position to the same corner mark.
    let set_pos: leptos::prelude::WriteSignal<Option<u32>> = expect_context();

    view! {
        <section class="tagmap" on:scroll=move |ev| crate::mark_scroll(&ev, set_pos)>
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="tagmap-err">{move || err.get()}</div>
            </Show>
            <Show
                when=move || !model.get().0.is_empty()
                fallback=|| view! { <p class="tagmap-empty">"no tags yet — tag a page first"</p> }
            >
                <div
                    class="tagmap-canvas"
                    style=move || {
                        let (_, rows, width) = model.get();
                        format!(
                            "width:{}px;height:{}px",
                            width + 32.0,
                            rows.max(1) as f64 * ROW_H + NODE_H + 32.0,
                        )
                    }
                >
                    {move || {
                        let (placed, rows, width) = model.get();
                        let height = (rows.max(1) as f64) * ROW_H + NODE_H;
                        let paths = placed
                            .iter()
                            .filter_map(|c| {
                                let parent = c.parent?;
                                placed.iter().find(|n| n.id == parent).map(|p| edge(p, c))
                            })
                            .collect::<Vec<String>>();
                        let edges = paths
                            .iter()
                            .map(|d| view! { <path class="tedge" d=d.clone()/> }.into_any())
                            .collect::<Vec<_>>();
                        let kids: std::collections::HashMap<u32, Vec<String>> = {
                            let mut m: std::collections::HashMap<u32, Vec<String>> =
                                std::collections::HashMap::new();
                            for c in &placed {
                                if let Some(p) = c.parent {
                                    m.entry(p).or_default().push(c.name.clone());
                                }
                            }
                            m
                        };
                        let nodes = placed
                            .iter()
                            .cloned()
                            .map(|n| {
                                // the names a new child of this node must not take:
                                // the sibling set is the identity the store upserts on
                                let taken = kids.get(&n.id).cloned().unwrap_or_default();
                                view! {
                                    <TagNode node=n taken=taken editing=editing dragging=dragging over=over />
                                }
                            })
                            .collect::<Vec<_>>();
                        view! {
                            <svg class="tagmap-edges" width=width + 32.0 height=height + 32.0>
                                {edges}
                            </svg>
                            {nodes}
                        }
                    }}
                    // A root tag starts in the blank area UNDER the tree, at its
                    // left edge: the nodes' own ＋ adds beneath a node, and an
                    // empty tree has no node to hang one on.
                    <button
                        class="tn-root"
                        title="new root tag"
                        style=move || {
                            let (_, rows, _) = model.get();
                            format!(
                                "left:0px;top:{}px",
                                rows.max(1) as f64 * ROW_H + NODE_H + 8.0
                            )
                        }
                        on:click={
                            let create = Arc::clone(&create);
                            move |_| {
                                let (placed, ..) = model.get_untracked();
                                let taken: Vec<String> = placed
                                    .iter()
                                    .filter(|p| p.parent.is_none())
                                    .map(|p| p.name.clone())
                                    .collect();
                                (create)(None, taken);
                            }
                        }
                    >"＋"</button>
                    // The editor sits NEXT TO the rebuilt block, not inside a node. Any epoch push
                    // re-creates every node, so an editor rendered in one of them is
                    // destroyed mid-keystroke — the blur that follows then reads as "the
                    // reader left" and closes it. This target is a memo so an unchanged
                    // tree does not re-mount the field; it first becomes Some when the
                    // pushed node arrives, which is how a "+" opens an editor on a node
                    // that does not exist yet.
                    <Show when=move || target.get().is_some() fallback=|| ()>
                        {move || match target.get() {
                            Some((id, x, y, w, name)) => view! {
                                <EditBox id=id name=name at=(x, y, w) editing=editing />
                            }
                            .into_any(),
                            None => ().into_any(),
                        }}
                    </Show>
                </div>
            </Show>
        </section>
    }
}

/// One tag box. Props, not captures: the tree hands every node its own copy, so
/// the handlers stay small and the view macro has nothing to move out of a
/// shared closure.
#[component]
fn TagNode(
    node: Placed,
    /// the node's children's names — what a new child's placeholder must avoid
    taken: Vec<String>,
    editing: RwSignal<Option<u32>>,
    dragging: RwSignal<Option<u32>>,
    over: RwSignal<Option<u32>>,
) -> impl IntoView {
    let post: Post = expect_context();
    let create: Create = expect_context();
    let id = node.id;
    let rank = node.rank;
    let name = node.name.clone();
    let path = node.path.clone();
    let style = format!("left:{}px;top:{}px;width:{}px", node.x, node.y(), node.w);

    let add = {
        let create = Arc::clone(&create);
        move |_| (create)(Some(id), taken.clone())
    };
    let del = {
        let post = Arc::clone(&post);
        move |_| {
            let ok = web_sys::window()
                .and_then(|w| {
                    w.confirm_with_message("Delete this tag and everything under it?")
                        .ok()
                })
                .unwrap_or(false);
            if ok {
                post("/tag_delete", serde_json::json!({ "tag_id": id }));
            }
        }
    };

    view! {
        <div
            class=("tnode", true)
            class=("rank", rank)
            class=("drop", move || over.get() == Some(id))
            style=style
            title=path
            draggable="true"
            on:dragstart=move |_| dragging.set(Some(id))
            on:dragend=move |_| {
                dragging.set(None);
                over.set(None);
            }
            on:dragover=move |e: leptos::ev::DragEvent| {
                // only another node may accept the drop; the store refuses a
                // cycle anyway, but a cursor that says "here" and then errors is
                // worse than one that will not light up
                if dragging.get_untracked().is_some_and(|d| d != id) {
                    e.prevent_default();
                    over.set(Some(id));
                }
            }
            on:drop=move |e: leptos::ev::DragEvent| {
                e.prevent_default();
                let from = dragging.get_untracked();
                over.set(None);
                dragging.set(None);
                if let Some(from) = from
                    && from != id
                {
                    post(
                        "/tag_move",
                        serde_json::json!({ "tag_id": from, "parent_id": id as i64 }),
                    );
                }
            }
        >
            <span class="nm" on:dblclick=move |_| editing.set(Some(id))>{name.clone()}</span>
            <span class="ops">
                <button class="top" title="add a child tag" on:click=add>
                    "+"
                </button>
                <button class="top" title="rename" on:click=move |_| editing.set(Some(id))>
                    "✎"
                </button>
                <button class="top del" title="delete this tag and its subtree" on:click=del>
                    "✕"
                </button>
            </span>
        </div>
    }
}

/// The in-place name editor: a field laid over the node it renames. Enter
/// commits, Escape drops, the caret is in it the moment it appears.
#[component]
fn EditBox(
    id: u32,
    name: String,
    at: (f64, f64, f64),
    editing: RwSignal<Option<u32>>,
) -> impl IntoView {
    let post: Post = expect_context();
    let el = NodeRef::<leptos::html::Input>::new();
    let seed = name.clone();
    Effect::new(move |_| {
        if let Some(i) = el.get() {
            // The value is set HERE rather than by `prop:value`: the attribute
            // lands after this effect, so select() would run on an empty field
            // and the first keystroke would append to the placeholder instead of
            // replacing it.
            i.set_value(&seed);
            let _ = i.focus();
            let _ = i.select();
        }
    });
    let commit: Arc<dyn Fn(String)> = {
        let post = Arc::clone(&post);
        let was = name.clone();
        Arc::new(move |raw: String| {
            let next = raw.trim().to_string();
            editing.set(None);
            if next.is_empty() || next == was {
                return;
            }
            post(
                "/tag_rename",
                serde_json::json!({ "tag_id": id, "name": next }),
            );
        })
    };
    let style = format!(
        "left:{}px;top:{}px;width:{}px;height:{}px",
        at.0, at.1, at.2, NODE_H
    );
    view! {
        <input
            class="tn-edit"
            node_ref=el
            style=style
            on:click=move |e: leptos::ev::MouseEvent| e.stop_propagation()
            on:blur={
                let commit = Arc::clone(&commit);
                let el = el;
                move |_| {
                    if let Some(i) = el.get() {
                        commit(i.value());
                    }
                }
            }
            on:keydown={
                let commit = Arc::clone(&commit);
                let el = el;
                move |e: leptos::ev::KeyboardEvent| {
                    if e.key() == "Enter" {
                        e.prevent_default();
                        if let Some(i) = el.get() {
                            commit(i.value());
                        }
                    } else if e.key() == "Escape" {
                        editing.set(None);
                    }
                }
            }
        />
    }
}
