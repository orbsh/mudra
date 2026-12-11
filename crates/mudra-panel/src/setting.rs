//! Settings — the half of `config.kdl` a running extension can be told about.
//!
//! The page is the file's shape: one section per KDL group (`bar`, `hint`,
//! `command`, `progress`, `sequence`, `scroll`, `ui`), each row named the way the
//! file names it. Nothing here invents a taxonomy; a key added to the file's table
//! appears here, under the section it was added to.
//!
//! Controls are chosen by the key: a colour gets the swatch-and-sliders field
//! ported from fluxen's `widgets/color.rs`, a bounded number gets a slider, a
//! switch gets a switch, text gets a text box. There is no type column — the
//! control IS the type, and nobody should have to read a schema to change a colour.
//!
//! There is no Save button. A value that changed is a value that is saved: the edit
//! goes to `/setting_set` on the spot and `/config` serves it on the extension's
//! next sync. A form that needs confirming is a form that can sit there showing
//! something the browser is not using.
use leptos::prelude::*;
use std::sync::Arc;
use wasm_bindgen_futures::spawn_local;

use crate::http;

pub const VIEW: &str = "setting";

// ================= colour =================
//
// Ported from fluxen's colour field: the same shape (swatch, the literal beside
// it, a panel of sliders behind them), adapted to what mudra stores, which is a
// CSS literal. hex, rgb()/rgba() and hsl() all read; the field writes
// `hsl(H S% L% / A)` — one form that carries alpha in the value itself instead of
// in a second channel nobody can see.

/// (hue 0..360, saturation 0..1, lightness 0..1, alpha 0..1)
type Terms = (f64, f64, f64, f64);

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

fn hue_of_rgb(r: f64, g: f64, b: f64) -> f64 {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    }
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    (hue_of_rgb(r, g, b), clamp(s, 0.0, 1.0), l)
}

/// `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)` — the channel part.
fn channels(body: &str) -> Option<(f64, f64, f64, f64)> {
    let t = body.trim();
    if let Some(hex) = t.strip_prefix('#') {
        let digits: Vec<char> = hex.chars().collect();
        let one = |c: char| -> Option<f64> { Some(c.to_digit(16)? as f64 / 15.0) };
        let two = |a: char, b: char| -> Option<f64> {
            Some((a.to_digit(16)? as f64 * 16.0 + b.to_digit(16)? as f64) / 255.0)
        };
        return match digits.len() {
            3 => Some((one(digits[0])?, one(digits[1])?, one(digits[2])?, 1.0)),
            6 => Some((
                two(digits[0], digits[1])?,
                two(digits[2], digits[3])?,
                two(digits[4], digits[5])?,
                1.0,
            )),
            8 => Some((
                two(digits[0], digits[1])?,
                two(digits[2], digits[3])?,
                two(digits[4], digits[5])?,
                two(digits[6], digits[7])?,
            )),
            _ => None,
        };
    }
    let inner = t
        .strip_prefix("rgba(")
        .or_else(|| t.strip_prefix("rgb("))?
        .trim_end_matches(')');
    let nums: Vec<String> = inner
        .replace(',', " ")
        .replace('/', " ")
        .split_whitespace()
        .map(|p| p.trim_end_matches('%').to_string())
        .collect();
    if nums.len() < 3 {
        return None;
    }
    let n = |i: usize| -> Option<f64> { nums.get(i)?.parse::<f64>().ok() };
    let a = match n(3) {
        Some(v) if v > 1.0 => v / 255.0,
        Some(v) => v,
        None => 1.0,
    };
    Some((
        n(0)? / 255.0,
        n(1)? / 255.0,
        n(2)? / 255.0,
        clamp(a, 0.0, 1.0),
    ))
}

/// Read a stored literal. `None` means this field cannot show it (`auto`, a
/// gradient, a `var(--x)`), and the row then keeps its raw text.
fn parse(s: &str) -> Option<Terms> {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix("hsl(").or_else(|| t.strip_prefix("hsla(")) {
        let parts: Vec<String> = inner
            .trim_end_matches(')')
            .replace(',', " ")
            .replace('/', " ")
            .split_whitespace()
            .map(|p| p.trim_end_matches('%').to_string())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let h = parts[0].parse::<f64>().ok()?;
        let sat = parts[1].parse::<f64>().ok()? / 100.0;
        let lig = parts[2].parse::<f64>().ok()? / 100.0;
        let a = parts
            .get(3)
            .and_then(|p| p.parse::<f64>().ok())
            .unwrap_or(1.0);
        return Some((
            h.rem_euclid(360.0),
            clamp(sat, 0.0, 1.0),
            clamp(lig, 0.0, 1.0),
            clamp(a, 0.0, 1.0),
        ));
    }
    let (r, g, b, a) = channels(t)?;
    let (h, s, l) = rgb_to_hsl(r, g, b);
    Some((h, s, l, a))
}

fn num(v: f64, decimals: usize) -> String {
    // Trim inside the fraction only. `trim_end_matches('0')` on the whole string is
    // what turned 20 into 2 (and 50 into 5): the zero it removed was part of the
    // number, not padding, and a palette that saves a tenth of what it shows is
    // worse than a palette with an extra decimal.
    if decimals == 0 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.decimals$}");
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.trim_end_matches('0').to_string()),
        None => (s, String::new()),
    };
    if frac.is_empty() {
        int
    } else {
        format!("{int}.{frac}")
    }
}

/// The literal this field writes.
fn literal((h, s, l, a): Terms) -> String {
    let (hue, sat, lig) = (num(h, 0), num(s * 100.0, 0), num(l * 100.0, 0));
    if a >= 0.999 {
        format!("hsl({hue} {sat}% {lig}%)")
    } else {
        format!("hsl({hue} {sat}% {lig}% / {})", num(a, 2))
    }
}

fn swatch_style((h, s, l, a): Terms) -> String {
    format!(
        "width:18px;height:18px;border-radius:4px;flex:0 0 auto;\
         border:1px solid var(--border,#444);background:{};cursor:pointer;",
        literal((h, s, l, a))
    )
}

// ================= rows =================

type Post = Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync>;

/// One slider row of the colour panel: label, range, number. Signals and callbacks
/// rather than closures, so the component can hold them across re-renders — a
/// plain `impl Fn` in a prop would have to be `Send + Sync` and `Copy` at once.
#[component]
fn Crow(
    label: &'static str,
    max: f64,
    step: f64,
    value: Signal<f64>,
    on_set: Callback<f64>,
    on_put: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="crow">
            <span class="clabel">{label}</span>
            <input type="range" min="0" max=max step=step
                prop:value=move || num(value.get(), 1)
                on:input=move |ev| {
                    if let Ok(n) = event_target_value(&ev).parse::<f64>() {
                        on_set.run(n);
                        on_put.run(());
                    }
                }
            />
            <span class="cnum">{move || num(value.get(), 1)}</span>
        </div>
    }
}

/// One key, in two states — and the read state does not move.
///
/// At rest: the name and the value. On approach: an edit shape appears *beside*
/// what is already there, never in place of where it was. A number keeps its
/// digits exactly where they were and a slider grows to its right; a text value is
/// replaced by an input whose first glyph lands on the same pixel, so the only
/// thing that changes is that it now has an underline. Position is not negotiable;
/// border and background are (a tag you double-click keeps its glyph position while
/// its frame changes colour — that is the same rule one level down).
///
/// The two states are deliberately unequal: reading wants one value, editing wants
/// four channels or a range. Making them the same shape is how a page ends up
/// cluttered to read and cramped to edit.
#[component]
fn Row(row: http::SettingRow, post: Post) -> impl IntoView {
    let save: Arc<dyn Fn(String) + Send + Sync> = {
        let post = Arc::clone(&post);
        let key = row.key.clone();
        Arc::new(move |value: String| {
            post(
                "/setting_set",
                serde_json::json!({ "key": key.clone(), "value": value }),
            )
        })
    };
    let raw = match &row.value {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let help = row.help.clone().unwrap_or_default();
    let control = row.control.clone();
    let name = row.name.clone();
    let key_attr = row.key.clone();
    // `swap`: the value gives up its place to an input of the same geometry. The
    // slider is the other kind — it appears to the right and the value stays.
    let swap = control != "color" && control != "slider";
    let (pin, set_pin) = signal(false);
    let (typing, set_typing) = signal(false);

    let body = match control.as_str() {
        "color" => {
            let terms = parse(&raw);
            let start = terms.unwrap_or((0.0, 0.0, 0.5, 1.0));
            let (h, set_h) = signal(start.0);
            let (s, set_s) = signal(start.1);
            let (l, set_l) = signal(start.2);
            let (a, set_a) = signal(start.3);
            // What the store holds, verbatim — the box may say `#336699` and the
            // sliders say hsl(210 50% 40%) about the same colour. A derived literal
            // would rewrite the box the moment the sliders moved, which reads as the
            // page having changed the value on its own.
            let (text, set_text) = signal(raw.clone());
            let put = {
                let save = Arc::clone(&save);
                move || {
                    let v = literal((
                        h.get_untracked(),
                        s.get_untracked(),
                        l.get_untracked(),
                        a.get_untracked(),
                    ));
                    set_text.set(v.clone());
                    save(v);
                }
            };
            let put_cb = Callback::new(move |_: ()| put());
            let set_h_cb = Callback::new(move |v: f64| set_h.set(v));
            let set_s_cb = Callback::new(move |v: f64| set_s.set(v / 100.0));
            let set_l_cb = Callback::new(move |v: f64| set_l.set(v / 100.0));
            let set_a_cb = Callback::new(move |v: f64| set_a.set(v / 100.0));
            let val_h = Signal::derive(move || h.get());
            let val_s = Signal::derive(move || s.get() * 100.0);
            let val_l = Signal::derive(move || l.get() * 100.0);
            let val_a = Signal::derive(move || a.get() * 100.0);
            // Typing a literal is the fast path for anyone who already knows the
            // colour: it is saved as written (the browser understands more colour
            // syntax than this field does) and the sliders follow when it parses.
            let typed = {
                let save = Arc::clone(&save);
                move |typed: String| {
                    if let Some(t) = parse(&typed) {
                        set_h.set(t.0);
                        set_s.set(t.1);
                        set_l.set(t.2);
                        set_a.set(t.3);
                    }
                    set_text.set(typed.clone());
                    save(typed);
                }
            };
            view! {
                <div class="cfield">
                    <button class="cswatch"
                        style=move || swatch_style((h.get(), s.get(), l.get(), a.get()))
                        on:click=move |_| set_pin.update(|p| *p = !*p)
                        title="click to keep the panel open"
                    ></button>
                    <span class="clit">{move || text.get()}</span>
                    <div class="cpanel">
                        <div class="crow">
                            <span class="clabel">css</span>
                            <input class="stext" type="text" spellcheck="false"
                                prop:value=move || text.get()
                                on:change=move |ev| typed(event_target_value(&ev))
                            />
                        </div>
                        <Crow label="H" max=360.0 step=1.0 value=val_h on_set=set_h_cb on_put=put_cb />
                        <Crow label="S" max=100.0 step=1.0 value=val_s on_set=set_s_cb on_put=put_cb />
                        <Crow label="L" max=100.0 step=1.0 value=val_l on_set=set_l_cb on_put=put_cb />
                        <Crow label="A" max=100.0 step=1.0 value=val_a on_set=set_a_cb on_put=put_cb />
                    </div>
                </div>
            }
            .into_any()
        }
        "slider" => {
            let min = row.min.unwrap_or(0.0);
            let max = row.max.unwrap_or(100.0);
            let step = row.step.unwrap_or(1.0);
            let (v, set_v) = signal(raw.trim().parse::<f64>().unwrap_or(min));
            let save_range = Arc::clone(&save);
            let save_box = Arc::clone(&save);
            view! {
                <div class="set-slot">
                    <span class="set-val" title="double-click to type a number"
                        on:dblclick=move |_| set_typing.set(true)>{move || num(v.get(), 2)}</span>
                    <div class="set-edit">
                        <input type="range" min=min max=max step=step
                            prop:value=move || num(v.get(), 2)
                            on:input=move |ev| {
                                if let Ok(n) = event_target_value(&ev).parse::<f64>() {
                                    set_v.set(n);
                                    save_range(num(n, 2));
                                }
                            }
                        />
                    </div>
                    <input class="inplace num" type="number" min=min max=max step=step
                        prop:value=move || num(v.get(), 2)
                        on:input=move |ev| {
                            if let Ok(n) = event_target_value(&ev).parse::<f64>() {
                                set_v.set(n);
                                save_box(num(n, 2));
                            }
                        }
                        on:blur=move |_| set_typing.set(false)
                    />
                </div>
            }
            .into_any()
        }
        "int" => {
            let (v, set_v) = signal(raw.clone());
            let save = Arc::clone(&save);
            view! {
                <div class="set-slot">
                    <span class="set-val">{move || v.get()}</span>
                    <input class="inplace num" type="number"
                        prop:value=move || v.get()
                        on:input=move |ev| {
                            let t = event_target_value(&ev);
                            set_v.set(t.clone());
                            save(t);
                        }
                    />
                </div>
            }
            .into_any()
        }
        "bool" => {
            let (v, set_v) = signal(raw == "true" || raw == "1");
            let save = Arc::clone(&save);
            view! {
                <div class="set-slot">
                    <span class="set-val">{move || if v.get() { "on" } else { "off" }}</span>
                    <input class="inplace check" type="checkbox" prop:checked=move || v.get()
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            set_v.set(on);
                            save(on.to_string());
                        }
                    />
                </div>
            }
            .into_any()
        }
        _ => {
            // text, colour lists, and anything the colour field could not read
            let (v, set_v) = signal(raw.clone());
            let save = Arc::clone(&save);
            view! {
                <div class="set-slot">
                    <span class="set-val">{move || {
                        let t = v.get();
                        if t.is_empty() { "—".to_string() } else { t }
                    }}</span>
                    <input class="inplace text" type="text" spellcheck="false"
                        prop:value=move || v.get()
                        on:input=move |ev| {
                            let t = event_target_value(&ev);
                            set_v.set(t.clone());
                            save(t);
                        }
                    />
                </div>
            }
            .into_any()
        }
    };

    view! {
        <div
            class=move || {
                let mut c = String::from("set-row");
                if swap {
                    c.push_str(" swap");
                }
                if pin.get() {
                    c.push_str(" pin");
                }
                if typing.get() {
                    c.push_str(" typing");
                }
                c
            }
            data-key=key_attr
        >
            <div class="set-main">
                <span class="set-name" on:click=move |_| set_pin.update(|p| *p = !*p)
                    title="click to keep the editor open">{name}</span>
                {body}
            </div>
            {(!help.is_empty()).then(|| view! { <div class="set-help">{help.clone()}</div> })}
        </div>
    }
}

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
    // Read when the page opens, and again only after a refused save. The rows hold
    // the value they are showing — a re-read on every daemon tick would rebuild the
    // list under a slider someone is dragging, and a row that re-seeds from the
    // server while the pointer is down is a row that fights its own input.
    Effect::new(move || {
        if view.get() != VIEW {
            return;
        }
        let _ = tick.get_untracked();
        let _ = seq.get();
        pull();
    });

    let post: Post = Arc::new(move |path, body| {
        spawn_local(async move {
            match http::verb(path, body).await {
                Ok(()) => set_err.set(String::new()),
                Err(e) => {
                    // A refused value means the row is showing something the store
                    // does not hold: pull once, so the screen stops lying.
                    set_err.set(e);
                    set_seq.update(|g| *g += 1);
                }
            }
        });
    });

    let sections = move || {
        let mut out: Vec<(String, Vec<http::SettingRow>)> = Vec::new();
        for r in (*rows.get()).clone() {
            match out.iter_mut().find(|(g, _)| *g == r.group) {
                Some((_, rs)) => rs.push(r),
                None => out.push((r.group.clone(), vec![r])),
            }
        }
        out
    };

    view! {
        <div class="set-wrap">
            <Show when=move || !err.get().is_empty() fallback=|| ()>
                <div class="hk-err">{err.get()}</div>
            </Show>
            <For
                each=sections
                key=|(g, rs)| (g.clone(), rs.first().map(|r| r.key.clone()).unwrap_or_default())
                children={
                    let post = Arc::clone(&post);
                    move |(group, rs): (String, Vec<http::SettingRow>)| {
                        let post = Arc::clone(&post);
                        let rows = rs
                            .into_iter()
                            .map(|r| view! { <Row row=r post=Arc::clone(&post) /> })
                            .collect::<Vec<_>>();
                        view! {
                            <section class="set-sec">
                                <h3>{group}</h3>
                                {rows}
                            </section>
                        }
                    }
                }
            />
            <div class="set-foot">
                "Saved as you change them. A key that decides a launch — proxy, search URL, guests, port — is not here: it lives in config.kdl, where the machine's owner writes it."
            </div>
        </div>
    }
}