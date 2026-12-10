//! The adblock view — ns 10's filter list, governed through the same three
//! verbs the CLI uses (`/adblock_set`, `/adblock_list`, `/adblock_delete`).
//!
//! What the list is and is not: the extension's curated static ruleset lives in
//! the package and never appears here (it cannot change at runtime). This is the
//! managed half — the filters a person adds — served to the extension's worker
//! by `GET /adblock` on its five-minute poll, so a change here lands within that
//! window and never needs a reload of the browser.
//!
//! Refresh is the view's own, like the hooks view: an ad-rule write does not bump
//! the epoch (nothing in the page tree depends on it), so each mutation bumps a
//! local generation counter that re-reads the list.

use std::sync::Arc;

use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

use crate::http::{self, AdRuleRow};

/// The view key the panel switches on (lib.rs's tab and branch read it).
pub const VIEW: &str = "adblock";

#[component]
pub fn AdblockView(view: ReadSignal<String>, tick: ReadSignal<u64>) -> impl IntoView {
    let (rows, set_rows) = signal(Arc::new(Vec::<AdRuleRow>::new()));
    let (err, set_err) = signal(String::new());
    let (seq, set_seq) = signal(0u64);
    // the add form is two uncontrolled inputs: a signal here would write the
    // value back on every keystroke and move the caret (the hooks editor's
    // lesson, same reason)
    let filter = Arc::new(std::sync::Mutex::new(String::new()));
    let note = Arc::new(std::sync::Mutex::new(String::new()));

    // One pull per burst, not one per hint: the slot is this view's own, so a
    // hint arriving 150ms after the last one moves the pull instead of stacking
    // a second round trip behind it.
    let pull_at = std::rc::Rc::new(std::cell::Cell::new(0i32));
    let pull = {
        let pull_at = std::rc::Rc::clone(&pull_at);
        move || {
            crate::later(&pull_at, 150, move || {
                spawn_local(async move {
                    match http::adblock_list().await {
                        Ok(r) => {
                        set_rows.set(Arc::new(r.rules));
                        set_err.set(String::new());
                    }
                        Err(e) => set_err.set(e),
                    }
                });
            });
        }
    };
    Effect::new(move || {
        if view.get() != VIEW {
            return;
        }
        let _ = tick.get();
        let _ = seq.get();
        pull();
    });

    let post: Arc<dyn Fn(&'static str, Value) + Send + Sync> = Arc::new(move |path, body| {
        spawn_local(async move {
            match http::verb(path, body).await {
                Ok(()) => set_err.set(String::new()),
                Err(e) => set_err.set(e),
            }
            set_seq.update(|g| *g += 1);
        });
    });

    let toggle: Arc<dyn Fn(AdRuleRow) + Send + Sync> = {
        let post = Arc::clone(&post);
        Arc::new(move |r: AdRuleRow| {
            post(
                "/adblock_set",
                serde_json::json!({
                    "filter": r.filter,
                    "note": r.note,
                    "enabled": if r.enabled == 1 { 0 } else { 1 },
                }),
            );
        })
    };

    let remove: Arc<dyn Fn(AdRuleRow) + Send + Sync> = {
        let post = Arc::clone(&post);
        Arc::new(move |r: AdRuleRow| {
            let ok = web_sys::window()
                .and_then(|w| {
                    w.confirm_with_message(&format!("delete filter {:?}?", r.filter))
                        .ok()
                })
                .unwrap_or(false);
            if ok {
                post(
                    "/adblock_delete",
                    serde_json::json!({ "filter": r.filter }),
                );
            }
        })
    };

    let add: Arc<dyn Fn(leptos::ev::MouseEvent) + Send + Sync> = {
        let post = Arc::clone(&post);
        let (filter, note) = (Arc::clone(&filter), Arc::clone(&note));
        Arc::new(move |_: leptos::ev::MouseEvent| {
            let f = filter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .trim()
                .to_string();
            if f.is_empty() {
                set_err.set("a filter is required (e.g. ||ads.example^)".into());
                return;
            }
            let n = note
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .trim()
                .to_string();
            post("/adblock_set", serde_json::json!({ "filter": f, "note": n }));
        })
    };

    let on_filter = move |ev: leptos::ev::Event| {
        *filter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = event_target_value(&ev);
    };
    let on_note = move |ev: leptos::ev::Event| {
        *note
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = event_target_value(&ev);
    };

    view! {
        <div class="hk-wrap">
            <header class="hdr">
                <div class="hk-edit">
                <div class="hk-f">
                    <input class="hk-in" type="text"
                        placeholder="filter — a DNR urlFilter: ||ads.example^  /banner\\d+/  ||host^$image"
                        on:input=on_filter
                    />
                </div>
                <div class="hk-f">
                    <input class="hk-in" type="text" placeholder="note (why this one is here)"
                        on:input=on_note
                    />
                </div>
                <div class="hk-f">
                    <button class="b" on:click={
                        let add = Arc::clone(&add);
                        move |ev| (add)(ev)
                    }>"add"</button>
                    <span class="meta">
                        "served at GET /adblock; the extension polls every 5 minutes"
                    </span>
                </div>
                </div>
            </header>
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="hk-err">{err.get()}</div>
            </Show>
            // an error already explains an empty list; saying "none" beside
            // "unknown endpoint" reads like two different failures
            <Show when=move || rows.get().is_empty() && err.get().is_empty() fallback=|| ()>
                <div class="meta">
                    "no managed filters — the extension's built-in ruleset still applies"
                </div>
            </Show>
            <Show when=move || !rows.get().is_empty() fallback=|| ()>
                <For
                    each=move || (*rows.get()).clone()
                    key=|r| (r.id, r.enabled, r.updated_at, r.filter.clone(), r.note.clone())
                    children={
                        let (toggle, remove) = (Arc::clone(&toggle), Arc::clone(&remove));
                        move |r: AdRuleRow| {
                            let (toggle, remove) = (Arc::clone(&toggle), Arc::clone(&remove));
                            let on = r.enabled == 1;
                            let at = r.updated_at;
                            let (r1, r2) = (r.clone(), r.clone());
                            view! {
                                <div class="ncard hk">
                                    <div class="row1">
                                        <button
                                            class=if on { "b hk-on" } else { "b" }
                                            title="enabled: handed to the extension on its next poll"
                                            on:click=move |_| (toggle)(r1.clone())
                                        >{if on { "on" } else { "off" }}</button>
                                        <span class="hk-name">{r.filter.clone()}</span>
                                        <span class="hk-match">{r.note.clone()}</span>
                                        <span class="meta">{crate::time_ago(at)}</span>
                                        <span class="spacer"></span>
                                        <button class="act del" title="Delete" on:click=move |_| (remove)(r2.clone())>"🗑"</button>
                                    </div>
                                </div>
                            }
                        }
                    }
                />
            </Show>
        </div>
    }
}