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
use wasm_bindgen_futures::spawn_local;

use crate::http::{self, TagNode};

/// The view key the panel switches on (lib.rs's tab and branch read it).
pub const VIEW: &str = "tags";

/// Node box and the gaps between columns/rows: one place, so the SVG edges and
/// the boxes cannot disagree about where a node ends.
const NODE_W: f64 = 148.0;
const NODE_H: f64 = 24.0;
const COL_GAP: f64 = 52.0;
const ROW_H: f64 = 30.0;

/// One verb poster, shared by every node: a write, then the epoch hint that
/// re-pulls the forest (the panel's push fills in what the write changed).
type Post = Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync>;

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
}

impl Placed {
    fn x(&self) -> f64 {
        self.depth as f64 * (NODE_W + COL_GAP)
    }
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
    (out, rows)
}

/// A cubic from the parent's right edge to the child's left edge: both control
/// points sit at the midpoint of the gap, which is what makes the curve leave
/// and enter horizontally instead of at an angle.
fn edge(parent: &Placed, child: &Placed) -> String {
    let (x1, y1) = (parent.x() + NODE_W, parent.y() + NODE_H / 2.0);
    let (x2, y2) = (child.x(), child.y() + NODE_H / 2.0);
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

    let model = Memo::new(move |_| {
        let _ = tick.get();
        let _ = seq.get();
        let (placed, rows) = layout(&roots.get());
        let width = placed
            .iter()
            .map(|p| p.x() + NODE_W)
            .fold(0.0_f64, f64::max);
        (placed, rows, width)
    });

    view! {
        <section class="tagmap">
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="tagmap-err">{move || err.get()}</div>
            </Show>
            <Show
                when=move || !model.get().0.is_empty()
                fallback=|| view! { <p class="tagmap-empty">"no tags yet — tag a page first"</p> }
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
                    let nodes = placed
                        .iter()
                        .cloned()
                        .map(|n| {
                            view! {
                                <TagNode node=n editing=editing dragging=dragging over=over />
                            }
                        })
                        .collect::<Vec<_>>();
                    view! {
                        <div
                            class="tagmap-canvas"
                            style=format!("width:{}px;height:{}px", width + 32.0, height + 32.0)
                        >
                            <svg class="tagmap-edges" width=width + 32.0 height=height + 32.0>
                                {edges}
                            </svg>
                            {nodes}
                        </div>
                    }
                }}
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
    editing: RwSignal<Option<u32>>,
    dragging: RwSignal<Option<u32>>,
    over: RwSignal<Option<u32>>,
) -> impl IntoView {
    let post: Post = expect_context();
    let id = node.id;
    let rank = node.rank;
    let name = node.name.clone();
    let path = node.path.clone();
    let style = format!("left:{}px;top:{}px;width:{}px", node.x(), node.y(), NODE_W);

    let add = {
        let post = Arc::clone(&post);
        move |_| {
            let Some(name) = web_sys::window()
                .and_then(|w| w.prompt_with_message("New child tag name").ok())
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            post(
                "/create_tag",
                serde_json::json!({ "name": name, "parent_id": id as i64 }),
            );
        }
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
            <Show
                when=move || editing.get() == Some(id)
                fallback={
                    let name = name.clone();
                    move || view! { <span class="nm" on:dblclick=move |_| editing.set(Some(id))>{name.clone()}</span> }
                }
            >
                <EditBox id=id name=name.clone() editing=editing />
            </Show>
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

/// The in-place name editor: Enter commits, Escape drops, the caret is in it the
/// moment it appears.
#[component]
fn EditBox(id: u32, name: String, editing: RwSignal<Option<u32>>) -> impl IntoView {
    let post: Post = expect_context();
    let el = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = el.get() {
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
    view! {
        <input
            class="tn-edit"
            node_ref=el
            prop:value=name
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
