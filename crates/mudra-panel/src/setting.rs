//! Settings — the half of `config.kdl` a running extension can be told about.
//!
//! The page is the file's shape: one section per KDL group (`status`, `hint`,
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
// Ported from fluxen's colour field, in fluxen's model: OKLCH, not HSL. Three
// reasons, and they all point the same way — lightness in OKLab is perceptual, so
// the L slider dims a colour instead of sliding it through a muddy middle; chroma
// is the one axis a display cannot fake, which is why a palette needs a separate
// C channel at all; and hue stops being a formula and becomes a colour wheel. The
// value written is `oklch(L C H / A)` — alpha in the value itself, so one literal
// carries a translucent colour instead of a second channel nobody can see.
//
// Reading is wide on purpose: hex, rgb()/rgba(), hsl()/hsla() and oklch() are all
// converted into these four numbers, because config.kdl in the wild is written in
// hex and any of them may be typed into the box.

/// (L 0..1, C 0..0.4, H 0..360, A 0..1) — sRGB's own chroma ceiling is inside 0.4.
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

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB (0..1 each) → OKLCH. The matrices are Björn Ottosson's; the cube roots are
/// what make it a perceptual space rather than a linear one.
fn rgb_to_oklch(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
    let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
    let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
    let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());
    let ok_l = 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_;
    let ok_a = 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_;
    let ok_b = 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_;
    let c = (ok_a * ok_a + ok_b * ok_b).sqrt();
    let h = if c < 1e-6 {
        0.0
    } else {
        ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0)
    };
    (clamp(ok_l, 0.0, 1.0), c, h)
}

/// HSL is read because people type it; it is never written.
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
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
    // What this field writes. `L` may arrive as 70 or 70% — a number above 1.5 is
    // the percentage form, and the same rule reads the alpha channel.
    if let Some(inner) = t.strip_prefix("oklch(").or_else(|| t.strip_prefix("oklcha(")) {
        let parts: Vec<f64> = inner
            .trim_end_matches(')')
            .replace(',', " ")
            .replace('/', " ")
            .split_whitespace()
            .filter_map(|p| p.trim_end_matches('%').parse::<f64>().ok())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let mut l = parts[0];
        if l > 1.5 {
            l /= 100.0;
        }
        let mut a = parts.get(3).copied().unwrap_or(1.0);
        if a > 1.0 {
            a /= 100.0;
        }
        return Some((
            clamp(l, 0.0, 1.0),
            parts[1].max(0.0),
            parts[2].rem_euclid(360.0),
            clamp(a, 0.0, 1.0),
        ));
    }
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
        let (r, g, b) = hsl_to_rgb(h.rem_euclid(360.0), clamp(sat, 0.0, 1.0), clamp(lig, 0.0, 1.0));
        let (l, c, hh) = rgb_to_oklch(r, g, b);
        return Some((l, c, hh, clamp(a, 0.0, 1.0)));
    }
    let (r, g, b, a) = channels(t)?;
    let (l, c, h) = rgb_to_oklch(r, g, b);
    Some((l, c, h, a))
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

/// The literal this field writes: OKLCH, alpha included.
fn literal((l, c, h, a): Terms) -> String {
    let body = format!("{} {} {}", num(l, 3), num(c, 3), num(h, 0));
    if a >= 0.999 {
        format!("oklch({body})")
    } else {
        format!("oklch({body} / {})", num(a, 2))
    }
}

fn swatch_style((l, c, h, a): Terms) -> String {
    format!(
        "width:18px;height:18px;border-radius:4px;flex:0 0 auto;\
         border:1px solid var(--border,oklch(0.387 0 0));background:{};cursor:pointer;",
        literal((l, c, h, a))
    )
}

// ================= paint on the track =================
//
// Each slider's own track is painted with what moving it does. This is the
// composability rule (§5 of the wiki document) at its smallest: the value and the
// ramp occupy the same pixels, so the reader gets "where it is" and "what it would
// be if" from one look instead of a number and a guess.

fn hue_ramp((l, c, _, a): Terms) -> String {
    let stops: Vec<String> = (0..=12)
        .map(|i| {
            format!(
                "oklch({} {} {}deg / {})",
                num(l, 3),
                num(c.max(0.01), 3),
                i * 30,
                num(a, 2)
            )
        })
        .collect();
    format!("linear-gradient(to right, {})", stops.join(", "))
}

fn chroma_ramp((l, _, h, a): Terms) -> String {
    format!(
        "linear-gradient(to right, oklch({} 0 {} / {}), oklch({} {} {} / {}))",
        num(l, 3),
        num(h, 0),
        num(a, 2),
        num(l, 3),
        "0.4",
        num(h, 0),
        num(a, 2)
    )
}

fn lightness_ramp((_, c, h, a): Terms) -> String {
    format!(
        "linear-gradient(to right, oklch(0 {} {} / {}), oklch(1 {} {} / {}))",
        num(c, 3),
        num(h, 0),
        num(a, 2),
        num(c, 3),
        num(h, 0),
        num(a, 2)
    )
}

/// Alpha rides over a checkerboard, so "transparent" reads as transparent rather
/// than as whatever colour the page happens to have behind the panel.
fn alpha_ramp((l, c, h, _): Terms) -> String {
    format!(
        "repeating-conic-gradient(oklch(0.786 0 0) 0% 25%, oklch(0.961 0 0) 0% 50%) 0 0 / 8px 8px, \
         linear-gradient(to right, oklch({} {} {} / 0), oklch({} {} {} / 1))",
        num(l, 3),
        num(c, 3),
        num(h, 0),
        num(l, 3),
        num(c, 3),
        num(h, 0)
    )
}

// ================= rows =================

type Post = Arc<dyn Fn(&'static str, serde_json::Value) + Send + Sync>;

/// One slider row of the colour panel: label, a track painted with the ramp that
/// channel produces, and the number. Signals and callbacks rather than closures, so
/// the component can hold them across re-renders — a plain `impl Fn` in a prop would
/// have to be `Send + Sync` and `Copy` at once.
#[component]
fn Crow(
    label: &'static str,
    max: f64,
    step: f64,
    value: Signal<f64>,
    paint: Signal<String>,
    on_set: Callback<f64>,
    on_put: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="crow">
            <span class="clabel">{label}</span>
            <input class="crange" type="range" min="0" max=max step=step
                style=move || format!("background:{};", paint.get())
                prop:value=move || num(value.get(), 3)
                on:input=move |ev| {
                    if let Ok(n) = event_target_value(&ev).parse::<f64>() {
                        on_set.run(n);
                        on_put.run(());
                    }
                }
            />
            <span class="cnum">{move || num(value.get(), 2)}</span>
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
            // Mid grey in OKLCH when the stored literal is one this field cannot
            // read (`auto`, a var(), a gradient).
            let start = terms.unwrap_or((0.6, 0.0, 0.0, 1.0));
            let (l, set_l) = signal(start.0);
            let (c, set_c) = signal(start.1);
            let (h, set_h) = signal(start.2);
            let (a, set_a) = signal(start.3);
            // What the store holds, verbatim — the box may say `oklch(0.499 0.1 250)`, rounded
            // differently from what the sliders would write for the same colour. A derived
            // literal would rewrite the box the moment the sliders moved, which reads
            // as the page having changed the value on its own.
            let (text, set_text) = signal(raw.clone());
            let put = {
                let save = Arc::clone(&save);
                move || {
                    let v = literal((
                        l.get_untracked(),
                        c.get_untracked(),
                        h.get_untracked(),
                        a.get_untracked(),
                    ));
                    set_text.set(v.clone());
                    save(v);
                }
            };
            let put_cb = Callback::new(move |_: ()| put());
            let set_l_cb = Callback::new(move |v: f64| set_l.set(v));
            let set_c_cb = Callback::new(move |v: f64| set_c.set(v));
            let set_h_cb = Callback::new(move |v: f64| set_h.set(v));
            let set_a_cb = Callback::new(move |v: f64| set_a.set(v));
            let val_l = Signal::derive(move || l.get());
            let val_c = Signal::derive(move || c.get());
            let val_h = Signal::derive(move || h.get());
            let val_a = Signal::derive(move || a.get());
            // Each track is painted with the ramp its own channel produces, from the
            // current values of the other three.
            let paint_h = Signal::derive(move || hue_ramp((l.get(), c.get(), h.get(), a.get())));
            let paint_c = Signal::derive(move || chroma_ramp((l.get(), c.get(), h.get(), a.get())));
            let paint_l = Signal::derive(move || lightness_ramp((l.get(), c.get(), h.get(), a.get())));
            let paint_a = Signal::derive(move || alpha_ramp((l.get(), c.get(), h.get(), a.get())));
            // Sliders are the whole write surface. A CSS text box used to sit here and it
            // was a second way to say the same four numbers: it could disagree with them
            // (a spelling the field cannot read), and it made the panel wider than the
            // value it edits. The literal is still shown — as the head, where it is read.
            view! {
                <div class="cfield">
                    // The card owns its trigger: the swatch and the literal ARE the card's head,
                    // so they sit at the same pixels whether the body is shown or not, and the
                    // popup's surface contains the thing that opened it (aggregation, wiki §6).
                    <div class="cpanel">
                        <div class="chead">
                            <button class="cswatch"
                                style=move || swatch_style((l.get(), c.get(), h.get(), a.get()))
                                on:click=move |_| set_pin.update(|p| *p = !*p)
                                title="click to keep the panel open"
                            ></button>
                            <span class="clit">{move || text.get()}</span>
                        </div>
                        <div class="cbody">
                            <Crow label="L" max=1.0 step=0.005 value=val_l paint=paint_l on_set=set_l_cb on_put=put_cb />
                            <Crow label="C" max=0.4 step=0.005 value=val_c paint=paint_c on_set=set_c_cb on_put=put_cb />
                            <Crow label="H" max=360.0 step=1.0 value=val_h paint=paint_h on_set=set_h_cb on_put=put_cb />
                            <Crow label="A" max=1.0 step=0.01 value=val_a paint=paint_a on_set=set_a_cb on_put=put_cb />
                        </div>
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
                Ok(()) => {
                    set_err.set(String::new());
                    // A reset deleted the rows the page was showing: pull once, so
                    // the controls read the values the file restored (the browser
                    // already got the same numbers on the socket).
                    if path == "/setting_reset" {
                        set_seq.update(|g| *g += 1);
                    }
                }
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
                        let g = group.clone();
                        let post_reset = Arc::clone(&post);
                        view! {
                            <section class="set-sec">
                                <h3>
                                    {group}
                                    <button
                                        class="set-reset"
                                        title="reset this section to config.kdl"
                                        on:click=move |_| {
                                            let g = g.clone();
                                            post_reset(
                                                "/setting_reset",
                                                serde_json::json!({ "group": g }),
                                            )
                                        }
                                    >
                                        "\u{21ba}"
                                    </button>
                                </h3>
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