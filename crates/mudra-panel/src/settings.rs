//! 设置：导出模板表 + 广告规则。这一页是"可以被点击的配置"的家。
//!
//! 分界线和 `/adblock` 一样：配置文件只放 NixOS 才能写的东西（默认值、机器相关
//! 的路径），凡是"改一下看看效果"的都进 store，从这一页改，改完立刻生效——没有
//! 重启、没有重建。
use leptos::prelude::*;
use serde_json::Value;
use std::sync::Arc;
use wasm_bindgen_futures::spawn_local;

use crate::http;

pub const VIEW: &str = "settings";

/// 一行 = 一个模板或一个站点的绑定。编辑方式只有一种：点一行把它装进表单，改，
/// 保存。不做"每个字段一个就地输入框"——这张表的字段有十个，就地编辑会把一行
/// 撑成一张表。
#[component]
pub fn SettingsView(view: ReadSignal<String>, tick: ReadSignal<u64>) -> impl IntoView {
    let (rows, set_rows) = signal(Arc::new(Vec::<http::ExportRuleRow>::new()));
    let (err, set_err) = signal(String::new());
    let (seq, set_seq) = signal(0u64);
    // 表单：受控输入。这里是编辑而不是打字区，值需要被"点一行装进来"，
    // 非受控输入做不到这件事。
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
                    match http::export_rules().await {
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
                set_err.set("key 必须是 tpl:<名字> 或 site:<主机>".into());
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
            post("/export_rule_set", body);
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
                post("/export_rule_del", serde_json::json!({ "key": k }));
            }
        })
    };

    let load: Arc<dyn Fn(http::ExportRuleRow) + Send + Sync> = Arc::new(move |r| {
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
                    {field("key", "tpl:article / site:mp.weixin.qq.com", key, set_key)}
                    {field("template", "站点行：用哪个模板（空 = article）", template, set_template)}
                    {field("content", "CSS 链，第一个命中的当根（空 = article, main, [role=main]）", content, set_content)}
                    {field("drop", "从根里删掉的节点（空 = 内置列表）", drop, set_drop)}
                    {field("images", "keep / drop / link", images, set_images)}
                    {field("links", "keep / strip", links, set_links)}
                    {field("meta", "frontmatter 要哪些页内事实：author, published, site", meta, set_meta)}
                    {field("filename", "文件名后半段：{date}-{host}-{title}（id 永远在前）", filename, set_filename)}
                    {field("minWidth", "小于这个宽度的图不算内容", min_width, set_min_width)}
                    <div class="hk-f">
                        <label class="meta">
                            <input
                                type="checkbox"
                                prop:checked=move || h1.get()
                                on:change=move |ev| set_h1.set(event_target_checked(&ev))
                            />
                            " h1：把标题写成首行"
                        </label>
                    </div>
                    <div class="hk-f">
                        <button class="b" on:click={
                            let save = Arc::clone(&save);
                            move |ev| (save)(ev)
                        }>"save"</button>
                        <span class="meta">
                            "存在 store 里（ns 13），改完下一次导出就生效"
                        </span>
                    </div>
                </div>
            </header>
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="hk-err">{err.get()}</div>
            </Show>
            <Show when=move || rows.get().is_empty() && err.get().is_empty() fallback=|| ()>
                <div class="meta">
                    "还没有规则——导出用内置的 article 模板（整页正文 + 内置丢弃列表）"
                </div>
            </Show>
            <Show when=move || !rows.get().is_empty() fallback=|| ()>
                <For
                    each=move || (*rows.get()).clone()
                    key=|r| (r.key.clone(), r.updated_at, r.enabled, r.filename.clone())
                    children={
                        let (load, remove) = (Arc::clone(&load), Arc::clone(&remove));
                        move |r: http::ExportRuleRow| {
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
                                            {if on { String::new() } else { "已停用".to_string() }}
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
            <div class="meta" style="margin-top:14px">
                "广告规则在 adblock 页（同一套做法：存在 store、改完立刻生效）"
            </div>
        </div>
    }
}