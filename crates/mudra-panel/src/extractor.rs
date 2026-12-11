//! Extractors — the table `/extract_rules` answers from: how a page's content is
//! found, not how the result is written. Export is the other half (`m` on a page),
//! and today it has one format; this page would not change if it grew another.
//!
//! Same split as `/adblock`: the config file holds what NixOS has to own (the
//! defaults, the machine's paths), and everything a person tunes by looking at the
//! result lives in the store, edited here, effective on the next export. This page
//! governs only the export table; adblock keeps its own page and settings has its
//! own — one table per page, so a mistake in one is a mistake in one.
use leptos::prelude::*;
use serde_json::Value;
use std::sync::Arc;
use wasm_bindgen_futures::spawn_local;

use crate::http;

pub const VIEW: &str = "extractor";

/// One row is a template (`tpl:name`) or a host's binding (`site:host`). One way to
/// edit: click the row, it loads into the form, change, save. Not one input per
/// field in place — ten fields would turn a row into a grid.
#[component]
pub fn ExtractorView(view: ReadSignal<String>, tick: ReadSignal<u64>) -> impl IntoView {
    let (rows, set_rows) = signal(Arc::new(Vec::<http::ExtractRuleRow>::new()));
    let (err, set_err) = signal(String::new());
    let (seq, set_seq) = signal(0u64);
    // Controlled inputs: a row has to be loaded INTO the form, which is the one
    // thing an uncontrolled input cannot do (the adblock form is uncontrolled
    // because nothing ever loads into it).
    let (key, set_key) = signal(String::new());
    let (template, set_template) = signal(String::new());
    let (content, set_content) = signal(String::new());
    let (drop, set_drop) = signal(String::new());
    let (images, set_images) = signal(String::new());
    let (links, set_links) = signal(String::new());
    let (meta, set_meta) = signal(String::new());
    let (filename, set_filename) = signal(String::new());
    let (min_width, set_min_width) = signal(String::new());
    let (h1, set_h1) = signal(false);

    let pull_at = std::rc::Rc::new(std::cell::Cell::new(0i32));
    let pull = {
        let pull_at = std::rc::Rc::clone(&pull_at);
        move || {
            crate::later(&pull_at, 150, move || {
                spawn_local(async move {
                    match http::extract_rules().await {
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

    let save = {
        let post = Arc::clone(&post);
        Arc::new(move |_: leptos::ev::MouseEvent| {
            let k = key.get_untracked().trim().to_string();
            if !(k.starts_with("tpl:") || k.starts_with("site:")) || k.len() < 5 {
                set_err.set("key must be tpl:<name> or site:<host>".into());
                return;
            }
            let mut body = serde_json::json!({
                "key": k,
                "template": template.get_untracked(),
                "content": content.get_untracked(),
                "drop": drop.get_untracked(),
                "images": images.get_untracked(),
                "links": links.get_untracked(),
                "meta": meta.get_untracked(),
                "filename": filename.get_untracked(),
                "h1": h1.get_untracked(),
            });
            if let Ok(n) = min_width.get_untracked().trim().parse::<u64>() {
                body["minWidth"] = serde_json::json!(n);
            }
            post("/extract_rule_set", body);
        })
    };

    let remove: Arc<dyn Fn(String) + Send + Sync> = {
        let post = Arc::clone(&post);
        Arc::new(move |k: String| {
            let ok = web_sys::window()
                .and_then(|w| {
                    w.confirm_with_message(&format!("delete rule {k:?}?"))
                        .ok()
                })
                .unwrap_or(false);
            if ok {
                post("/extract_rule_del", serde_json::json!({ "key": k }));
            }
        })
    };

    let load: Arc<dyn Fn(http::ExtractRuleRow) + Send + Sync> = Arc::new(move |r| {
        set_key.set(r.key.clone());
        set_template.set(r.template.clone());
        set_content.set(r.content.clone());
        set_drop.set(r.drop.clone());
        set_images.set(r.images.clone());
        set_links.set(r.links.clone());
        set_meta.set(r.meta.clone());
        set_filename.set(r.filename.clone());
        set_min_width.set(if r.min_width == 0 {
            String::new()
        } else {
            r.min_width.to_string()
        });
        set_h1.set(r.h1);
    });

    let field = |label: &'static str, ph: &'static str, sig: ReadSignal<String>, set: WriteSignal<String>| {
        view! {
            <div class="hk-f">
                <span class="meta">{label}</span>
                <input
                    class="hk-in" type="text" placeholder=ph
                    prop:value=move || sig.get()
                    on:input=move |ev| set.set(event_target_value(&ev))
                />
            </div>
        }
    };

    view! {
        <div class="hk-wrap">
            <header class="hdr">
                <div class="hk-edit">
                    {field("key", "tpl:article  or  site:mp.weixin.qq.com", key, set_key)}
                    {field("template", "site rows: which template (empty = article)", template, set_template)}
                    {field("content", "selector chain, first hit is the root (empty = article, main, [role=main])", content, set_content)}
                    {field("drop", "removed inside the root (empty = the built-in list)", drop, set_drop)}
                    {field("images", "keep / drop / link", images, set_images)}
                    {field("links", "keep / strip", links, set_links)}
                    {field("meta", "page facts for the frontmatter: author, published, site", meta, set_meta)}
                    {field("filename", "{date}-{host}-{title} — the id always leads", filename, set_filename)}
                    {field("minWidth", "narrower pictures are not content", min_width, set_min_width)}
                    <div class="hk-f">
                        <label class="meta">
                            <input
                                type="checkbox"
                                prop:checked=move || h1.get()
                                on:change=move |ev| set_h1.set(event_target_checked(&ev))
                            />
                            " h1: write the title as the first line"
                        </label>
                    </div>
                    <div class="hk-f">
                        <button class="b" on:click={
                            let save = Arc::clone(&save);
                            move |ev| (save)(ev)
                        }>"save"</button>
                        <span class="meta">
                            "stored in the store (ns 13); the next export uses it"
                        </span>
                    </div>
                </div>
            </header>
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="hk-err">{err.get()}</div>
            </Show>
            <Show when=move || rows.get().is_empty() && err.get().is_empty() fallback=|| ()>
                <div class="meta">
                    "no rules yet — exports use the built-in article template"
                </div>
            </Show>
            <Show when=move || !rows.get().is_empty() fallback=|| ()>
                <For
                    each=move || (*rows.get()).clone()
                    key=|r| (r.key.clone(), r.updated_at, r.enabled, r.filename.clone())
                    children={
                        let (load, remove) = (Arc::clone(&load), Arc::clone(&remove));
                        move |r: http::ExtractRuleRow| {
                            let (load, remove) = (Arc::clone(&load), Arc::clone(&remove));
                            let k = r.key.clone();
                            let (r1, k1) = (r.clone(), k.clone());
                            let on = r.enabled;
                            let what = if r.key.starts_with("tpl:") {
                                "tpl"
                            } else {
                                "site"
                            };
                            let desc = format!(
                                "{} · images {} · meta {} · {}",
                                if r.template.is_empty() { "—" } else { &r.template },
                                if r.images.is_empty() { "—" } else { &r.images },
                                if r.meta.is_empty() { "—" } else { &r.meta },
                                if r.filename.is_empty() { "—" } else { &r.filename },
                            );
                            view! {
                                <div class="ncard hk">
                                    <div class="row1">
                                        <span class="meta">{what}</span>
                                        <button class="hk-name" title="点它把这一行装进上面的表单"
                                            on:click=move |_| (load)(r1.clone())
                                        >{k}</button>
                                        <span class="hk-match">{desc}</span>
                                        <span class="meta">
                                            {if on { String::new() } else { "disabled".to_string() }}
                                        </span>
                                        <span class="spacer"></span>
                                        <button class="act del" title="Delete"
                                            on:click=move |_| (remove)(k1.clone())
                                        >"🗑"</button>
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