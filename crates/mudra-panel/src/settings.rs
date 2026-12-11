//! Settings — the half of `config.kdl` a person changes to see the effect.
//!
//! The split this page exists for: a key that decides a launch (the proxy every
//! window starts with, what Enter means, which guests run, the port) stays in the
//! file, because nothing in a running browser can be talked out of it. A key that
//! decides how the bar, the hints, the command panel, the scroll and the progress
//! line look is read by the extension on every sync — those are overrides in the
//! store, edited here, and the extension picks them up on its next `/config`.
//!
//! One row per key, one input, one save. The key carries the type (`int`,
//! `float`, `bool`, `text`) and the daemon refuses a value that does not fit, so
//! this page never has to guess what a text box means.
use leptos::prelude::*;
use std::sync::Arc;
use wasm_bindgen_futures::spawn_local;

use crate::http;

pub const VIEW: &str = "settings";

#[component]
pub fn SettingsView(view: ReadSignal<String>, tick: ReadSignal<u64>) -> impl IntoView {
    let (rows, set_rows) = signal(Arc::new(Vec::<http::SettingRow>::new()));
    let (err, set_err) = signal(String::new());
    let (seq, set_seq) = signal(0u64);

    let pull_at = std::rc::Rc::new(std::cell::Cell::new(0i32));
    let pull = {
        let pull_at = std::rc::Rc::clone(&pull_at);
        move || {
            crate::later(&pull_at, 150, move || {
                spawn_local(async move {
                    match http::setting_list().await {
                        Ok(r) => {
                            set_rows.set(Arc::new(r.settings));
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

    let post: Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync> = Arc::new(move |path, body| {
        spawn_local(async move {
            match http::verb(path, body).await {
                Ok(()) => set_err.set(String::new()),
                Err(e) => set_err.set(e),
            }
            set_seq.update(|g| *g += 1);
        });
    });

    let text_of = |r: &http::SettingRow| -> String {
        match (&r.r#override, &r.value) {
            (Some(s), _) => s.clone(),
            (None, Some(serde_json::Value::String(s))) => s.clone(),
            (None, Some(v)) => v.to_string(),
            (None, None) => String::new(),
        }
    };

    view! {
        <div class="hk-wrap">
            <header class="hdr">
                <div class="meta" style="padding:6px 0">
                    "These are read by the extension on every sync. A key that decides a launch — "
                    "proxy, search URL, guests, port — is not here: it lives in config.kdl, where the "
                    "machine's owner writes it."
                </div>
            </header>
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="hk-err">{err.get()}</div>
            </Show>
            <Show when=move || !rows.get().is_empty() fallback=|| ()>
                <For
                    each=move || (*rows.get()).clone()
                    key=|r| (r.key.clone(), r.r#override.clone(), r.value.clone())
                    children={
                        let post = Arc::clone(&post);
                        move |r: http::SettingRow| {
                            let post = Arc::clone(&post);
                            let (text, set_text) = signal(text_of(&r));
                            let key_save = r.key.clone();
                            let key_clear = r.key.clone();
                            let overridden = r.r#override.is_some();
                            let kind = r.kind.clone();
                            let post_save = Arc::clone(&post);
                            let post_clear = Arc::clone(&post);
                            view! {
                                <div class="ncard hk">
                                    <div class="row1">
                                        <button
                                            class="hk-name"
                                            title="click to load the value into the box"
                                            on:click={
                                                let t = text_of(&r);
                                                move |_| set_text.set(t.clone())
                                            }
                                        >{r.key.clone()}</button>
                                        <span class="meta">{kind}</span>
                                        <input
                                            class="hk-in" type="text"
                                            prop:value=move || text.get()
                                            on:input=move |ev| set_text.set(event_target_value(&ev))
                                        />
                                        <span class="spacer"></span>
                                        <button class="b" on:click={
                                            let post = Arc::clone(&post_save);
                                            let k = key_save.clone();
                                            move |_| {
                                                post(
                                                    "/setting_set",
                                                    serde_json::json!({"key": k, "value": text.get_untracked()}),
                                                );
                                            }
                                        }>"save"</button>
                                        <Show when=move || overridden fallback=|| ()>
                                            <button class="act" title="drop the override, back to the file's value"
                                                on:click={
                                                    let post = Arc::clone(&post_clear);
                                                    let k = key_clear.clone();
                                                    move |_| post("/setting_unset", serde_json::json!({"key": k}))
                                                }
                                            >"reset"</button>
                                        </Show>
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