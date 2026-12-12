//! The panel push: one frame per write burst, carrying the rows that moved.
//!
//! The store says which ids it touched (`MudraStore::take_touched`); this
//! module turns them into the shapes `/ctx_pages` and `/forest` serve, so a
//! panel that applies the frame holds exactly what a panel that re-pulled
//! would have (ADR-console-delta-push).
//!
//! Nothing here decides what a change *means* — it reads the rows back. A page
//! id whose row left the visible list is `gone`; a tag id resolves to the root
//! it lives under and the whole subtree travels, because the forest is a shape
//! (paths, rank axes) the panel must not re-derive.

use serde_json::{Value, json};

use mudra_store::MudraStore;

use crate::control;

/// One push frame. `epoch` orders it against the frames the panel has already
/// applied; the rows are the whole content.
#[derive(Debug, Clone)]
pub struct Delta {
    pub epoch: u64,
    /// Page rows to insert or replace, keyed by `id`.
    pub pages: Vec<Value>,
    /// Page ids that left the list (deleted, or no longer renderable).
    pub gone: Vec<u64>,
    /// Root subtrees to replace (or insert) by `id`.
    pub roots: Vec<Value>,
    /// Roots that left the forest. A deleted root has no subtree to send, and a panel
    /// that only ever replaces subtrees would keep drawing it for the life of the tab.
    pub roots_gone: Vec<u32>,
}

impl Delta {
    /// A write that moved no pane-visible row.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
            && self.gone.is_empty()
            && self.roots.is_empty()
            && self.roots_gone.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "epoch": self.epoch,
            "pages": self.pages,
            "gone": self.gone,
            "roots": self.roots,
            "roots_gone": self.roots_gone,
        })
    }
}

/// Shape one burst: drain what the store touched and read those rows back.
///
/// `exclude` is the URL exclusion list (`pages.rs`), resolved once by the
/// caller: `/ctx_pages` filters on it, so a delta that skipped it would insert
/// a row the pull would never show.
pub fn build(store: &mut MudraStore, exclude: &[String]) -> Result<Delta, String> {
    // the epoch is the store's own counter: reading it here means a caller can
    // never pair a burst with a number it bumped past
    let epoch = store.epoch().map_err(|e| e.to_string())?;
    let touched = store.take_touched();
    // one tag scan for the whole burst: a probe per row would pay the
    // engine's O(keyspace) iterator setup once per id
    let tags = store.tags_of_all_pages().map_err(|e| e.to_string())?;
    let mut out = Delta {
        epoch,
        pages: Vec::new(),
        gone: Vec::new(),
        roots: Vec::new(),
        roots_gone: Vec::new(),
    };
    for id in touched.pages {
        match control::row_for_page(store, id, &tags)? {
            Some(row)
                if !crate::pages::hidden_in(exclude, row["url"].as_str().unwrap_or_default()) =>
            {
                out.pages.push(row)
            }
            // absent, deleted, orphaned, or a hidden surface: the panel must
            // drop it if it has it, and must not insert it otherwise
            _ => out.gone.push(id),
        }
    }
    for id in touched.tags {
        let Some(root_id) = control::root_of(store, id)? else {
            // no live root answers for this tag: either the tag itself was the root and
            // was deleted, or its chain is broken. The id is named either way — a panel
            // drops the root with that id and does nothing when no root has it.
            if !out.roots_gone.contains(&id) {
                out.roots_gone.push(id);
            }
            continue;
        };
        let Some(root) = control::root_subtree(store, root_id)? else {
            continue;
        };
        // one frame may touch several tags of one root: the subtree is sent once
        if !out.roots.iter().any(|r| r["id"] == root["id"]) {
            out.roots.push(root);
        }
    }
    Ok(out)
}
