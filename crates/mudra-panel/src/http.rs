//! The panel's verb bridge: one function per verb, all of them on the page's
//! WebSocket (ADR-console-ws-rpc). The payload types below are the contract;
//! the transport is `remote::call`, so a verb's answer shape is the same one
//! the HTTP surface writes for the CLI and the extension.
//!
//! `ok`/`err` are handled once, in `remote::call`: a verb's own failure reads
//! as `"/verb: message"`, the same line the old HTTP bridge produced.

use serde::de::DeserializeOwned;
use serde_json::Value;

async fn call_json<T: DeserializeOwned>(path: &str, body: Value) -> Result<T, String> {
    let v = crate::remote::call(path, body).await?;
    serde_json::from_value::<T>(v).map_err(|e| format!("{path}: decode: {e}"))
}

/// One verb, discarding the response payload (writes: the epoch hint
/// arriving on the WS triggers the re-scan).
pub async fn verb(path: &str, body: Value) -> Result<(), String> {
    call_json::<Value>(path, body).await.map(|_| ())
}

/// GET /config — the flat two-layer-merged dict. The panel reads exactly two
/// keys today (`ui.thumbnails`, `ui.indent`); a failure reads as the defaults
/// (Python parity: a missing/broken config never breaks the view).
#[derive(Clone)]
pub struct Ui {
    /// hover screenshot preview on page links
    pub thumbnails: bool,
    /// one nesting level of the page tree, in em
    pub indent: f64,
    /// the side rail's labels in capitals (config.kdl `rail.upper`)
    pub upper: bool,
    /// the rail on the right edge instead of the left (config.kdl `rail.right`)
    pub right: bool,
    /// the console's own colours (config.kdl `console { }`)
    pub theme: Theme,
    /// a tag names itself by its whole path (config.kdl `actions.tagPath`);
    /// the short answer is its last segment
    pub tag_path_full: bool,
    /// the same for a page row's capsules (`title.rowTagPath`)
    pub row_tag_path_full: bool,
}

/// The surface the console draws itself on. Empty means "not configured": the
/// stylesheet's built-in palette already says what the default is, and repeating
/// it here would make two places to change one colour.
#[derive(Clone, Default)]
pub struct Theme {
    pub bg: String,
    pub fg: String,
    pub panel: String,
    pub chip: String,
    pub line: String,
    pub muted: String,
}

impl Theme {
    /// One write to the document root: the stylesheet reads `var(--bg)` and the
    /// rest, so setting the variables restyles every rule that uses them — no
    /// node is touched, and a colour edited in this very page lands immediately.
    pub fn apply(&self) {
        let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element())
        else {
            return;
        };
        let el: web_sys::HtmlElement = leptos::wasm_bindgen::JsCast::unchecked_into(root);
        for (var, v) in [
            ("--bg", &self.bg),
            ("--fg", &self.fg),
            ("--panel", &self.panel),
            ("--chip", &self.chip),
            ("--line", &self.line),
            ("--muted", &self.muted),
        ] {
            if !v.is_empty() {
                let _ = el.style().set_property(var, v);
            }
        }
    }
}

/// The console's keys as a push names them (the same flat names `/config`
/// serves) mapped to the CSS variable each feeds. The stylesheet is the only
/// reader, so this table is the whole wiring between a store row and a pixel.
const THEME_VARS: &[(&str, &str)] = &[
    ("consoleBg", "--bg"),
    ("consoleFg", "--fg"),
    ("consolePanel", "--panel"),
    ("consoleChip", "--chip"),
    ("consoleLine", "--line"),
    ("consoleMuted", "--muted"),
];

/// Apply the keys one push carried, and nothing else: a colour the console just
/// wrote redraws this page without a re-read of the whole config, and a key the
/// push did not mention keeps whatever it is wearing. `null` means the key went
/// back to the file — the property is removed, so the stylesheet's own palette
/// answers again instead of a stale inline value.
pub fn apply_theme_push(patch: &serde_json::Map<String, serde_json::Value>) {
    // One key in this push is not a colour. The rail's case sets a keyword on the
    // root, and `false`/`null` both mean the file's answer — the stylesheet's `none`.
    if let Some(v) = patch.get("railUpper") {
        apply_side_case(v.as_bool().unwrap_or(false));
    }
    if let Some(v) = patch.get("railRight") {
        apply_rail_side(v.as_bool().unwrap_or(false));
    }
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let el: web_sys::HtmlElement = leptos::wasm_bindgen::JsCast::unchecked_into(root);
    for (key, var) in THEME_VARS {
        match patch.get(*key) {
            Some(serde_json::Value::String(v)) => {
                let _ = el.style().set_property(var, v);
            }
            Some(serde_json::Value::Null) => {
                let _ = el.style().remove_property(var);
            }
            _ => {}
        }
    }
}

/// Does this setting ask a capsule to name itself by its whole path?
///
/// The key is a switch (`title.rowTagPath`, `actions.tagPath`). The old spelling was
/// the text `"full"`, and a config.kdl or a store row written before the switch can
/// still hold it, so a string that says `full` is read the same way. Anything else —
/// `false`, a missing key, `"leaf"` — means the short name.
pub fn wants_full_path(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(on)) => *on,
        Some(serde_json::Value::String(s)) => s.eq_ignore_ascii_case("full"),
        _ => false,
    }
}

/// Write (or clear) one custom property on the document root. `None` clears it, so the
/// stylesheet's own default answers — the rule every theme property already follows.
fn root_prop(name: &str, value: Option<&str>) {
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let el: web_sys::HtmlElement = leptos::wasm_bindgen::JsCast::unchecked_into(root);
    match value {
        Some(v) => {
            let _ = el.style().set_property(name, v);
        }
        None => {
            let _ = el.style().remove_property(name);
        }
    }
}

/// The side rail in capitals (`hint.upper`). One keyword on the root; the stylesheet
/// owns the shape — `.side .b.v` reads `var(--side-tt, none)`.
pub fn apply_side_case(on: bool) {
    root_prop("--side-tt", on.then_some("uppercase"));
}

/// The rail's edge (`hint.right`). Two things move with it, and neither is taste: the
/// flex order puts the strip after the column, and the glyph rotation follows the side
/// — a right rail reads downward (clockwise), a left one upward (counter-clockwise).
pub fn apply_rail_side(right: bool) {
    root_prop("--side-order", right.then_some("1"));
    root_prop("--side-wm", right.then_some("vertical-rl"));
    root_prop("--side-rot", right.then_some("none"));
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            thumbnails: false,
            indent: 1.4,
            upper: true,
            right: false,
            theme: Theme::default(),
            // the short name: a strip of `situation::work` chips is a paragraph
            tag_path_full: false,
            row_tag_path_full: false,
        }
    }
}

pub async fn ui() -> Ui {
    #[derive(serde::Deserialize, Default)]
    struct Cfg {
        #[serde(default)]
        thumbnails: bool,
        #[serde(default = "default_indent")]
        indent: f64,
        #[serde(default)]
        railUpper: bool,
        #[serde(default)]
        railRight: bool,
        #[serde(default)]
        consoleBg: String,
        #[serde(default)]
        consoleFg: String,
        #[serde(default)]
        consolePanel: String,
        #[serde(default)]
        consoleChip: String,
        #[serde(default)]
        consoleLine: String,
        #[serde(default)]
        consoleMuted: String,
        #[serde(default)]
        consoleTagPath: serde_json::Value,
        #[serde(default)]
        consoleRowTagPath: serde_json::Value,
    }
    fn default_indent() -> f64 {
        Ui::default().indent
    }
    /// One macrotask of waiting. The boot read below races the page's socket
    /// handshake: `/config` is a verb like any other, so a call made before the
    /// WS is open answers "socket down" — and believing that would leave the
    /// console with previews off for its whole lifetime (the read happens once).
    async fn wait_ms(ms: i32) {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }
    #[derive(serde::Deserialize)]
    struct Wrap {
        config: Cfg,
    }
    // ~2 s of patience: a socket that is not open in that time is not going to
    // be, and the view must still draw.
    let mut v = None;
    for _ in 0..10 {
        if let Ok(answer) = crate::remote::call("/config", Value::Null).await {
            v = Some(answer);
            break;
        }
        wait_ms(200).await;
    }
    let Some(v) = v else { return Ui::default() };
    serde_json::from_value::<Wrap>(v)
        .map(|w| Ui {
            thumbnails: w.config.thumbnails,
            indent: w.config.indent,
            upper: w.config.railUpper,
            right: w.config.railRight,
            tag_path_full: wants_full_path(Some(&w.config.consoleTagPath)),
            row_tag_path_full: wants_full_path(Some(&w.config.consoleRowTagPath)),
            theme: Theme {
                bg: w.config.consoleBg,
                fg: w.config.consoleFg,
                panel: w.config.consolePanel,
                chip: w.config.consoleChip,
                line: w.config.consoleLine,
                muted: w.config.consoleMuted,
            },
        })
        .unwrap_or_default()
}

// ---- typed payloads for the shaped reads ----

/// One tag-forest node (the /forest shape). `root` carries no `path`;
/// `rank_axis` only appears on roots; `rank` is null for plain tags
/// (mudrad marshals the row's `0` sentinel as JSON null — the panel
/// discriminates plain vs rank on exactly that, like the JS original).
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct TagNode {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub rank: Option<i32>,
    #[serde(default)]
    pub root: bool,
    #[serde(default)]
    pub rank_axis: Option<String>,
    #[serde(default)]
    pub children: Vec<TagNode>,
}

/// One /forest response (forest + contexts + current in one round trip).
#[derive(serde::Deserialize, Clone, Debug)]
pub struct Forest {
    pub forest: Vec<TagNode>,
    pub contexts: Vec<String>,
    pub current: String,
}

/// One /ctx_pages row (open AND closed-undeleted pages; `closed` dims the
/// title and picks the row's single glyph — ⨯ while live, 🗑 once closed).
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct PageInfo {
    pub id: u64,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub position: u32,
    #[serde(default)]
    pub tag_ids: Vec<u32>,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub parent_id: u64,
    #[serde(default)]
    pub opened_at: u64,
    /// The page's own numbers (1..=5, 0 = unset). Fields, not tags: no ☆
    /// ladder to look up, and setting one moves nothing in the tag graph.
    #[serde(default)]
    pub importance: u8,
    #[serde(default)]
    pub urgency: u8,
    /// Finished by a deliberate act (`z`/`:q`, the console's ⨯) — not by a
    /// window disappearing. `done_at` rides along so the row can show when.
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub done_at: u64,
    /// pinned: the reader is keeping this page, so its log stops moving — no new
    /// open instants, and a close no longer re-marks it
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pin_at: u64,
    /// How often this page was opened, and the last time: attention measured
    /// instead of asked for.
    #[serde(default)]
    pub opens: u32,
    /// every instant it was opened, oldest first — the row shows the log itself
    /// on hover, not only its length
    #[serde(default)]
    pub opens_at: Vec<u64>,
    #[serde(default)]
    pub last_open: u64,
    #[serde(default)]
    pub closed: bool,
    /// the instance's profile — the panel shows every context at once, so
    /// this is the only place a row says where it came from
    #[serde(default)]
    pub ctx: String,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct Pages {
    pub pages: Vec<PageInfo>,
    /// Rows the daemon left out of this answer: the built-in exclusion list
    /// (`chrome://`, `about:`, extension pages) plus `pages.exclude`. Counted so
    /// the panel's total can be reconciled with what storage holds — a total
    /// nobody can check is worse than none. `None` is a daemon that does not
    /// count yet: "nothing hidden" and "not reported" must not read the same.
    #[serde(default)]
    pub hidden: Option<u32>,
}

pub async fn forest() -> Result<Forest, String> {
    call_json("/forest", Value::Null).await
}

/// `/ctx_pages` with no ctx: every running instance's pages. `q` non-empty
/// makes the daemon answer with the store's page recall for it (the Enter
/// path); an empty `q` returns the whole set (the every-keystroke path
/// filters that on the client, so typing never costs a round trip).
pub async fn pages(q: &str) -> Result<Pages, String> {
    call_json("/ctx_pages", serde_json::json!({ "q": q })).await
}

#[derive(serde::Deserialize)]
struct ShotResp {
    data: Option<String>,
}

pub async fn shot(page_id: u64) -> Result<Option<String>, String> {
    Ok(
        call_json::<ShotResp>("/shot", serde_json::json!({ "page_id": page_id }))
        .await?
            .data,
    )
}

// ---- the two operator surfaces the CLI used to own alone -------------
// (`/events` = ns 8's replay window, `/hook_list` = ns 9's rule set)

/// One event row: `args` is the self-describing snapshot the emit site
/// recorded — an object for every lifecycle kind, a bare string when a
/// producer wrote one — so it rides as a `Value`.
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct EventRow {
    pub id: u64,
    pub kind: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub at: u64,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct Events {
    pub events: Vec<EventRow>,
    /// The log head id. Informational: the panel's log view reads by
    /// `tail`, never by cursor.
    #[serde(default)]
    pub head: u64,
}

/// The newest `tail` rows — the daemon anchors them server-side (the
/// panel keeps no cursor for a log view; a re-pull is an overwrite).
pub async fn events(tail: u64) -> Result<Events, String> {
    call_json("/events", serde_json::json!({ "tail": tail })).await
}

/// One hook row. The code rides along in full; the view decides how
/// much of it to show.
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct HookRow {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub matches: String,
    /// effective scope (the script's `@match` list when it has one)
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub run_at: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub enabled: u8,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct Hooks {
    pub hooks: Vec<HookRow>,
}

pub async fn hook_list() -> Result<Hooks, String> {
    call_json("/hook_list", serde_json::json!({})).await
}

/// ns 10: the ad filters the extension's worker pulls from `GET /adblock`.
#[derive(serde::Deserialize, Clone, Debug)]
pub struct AdRuleRow {
    pub id: u64,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub enabled: u8,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct AdRules {
    pub rules: Vec<AdRuleRow>,
}

pub async fn adblock_list() -> Result<AdRules, String> {
    call_json("/adblock_list", serde_json::json!({})).await
}

/// One row of the extraction table: a template (`tpl:name`) or a host's binding
/// (`site:host`). Fields come back as the daemon stores them, empty meaning
/// "not set here".
#[derive(serde::Deserialize, Clone, Debug)]
pub struct ExtractRuleRow {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub drop: String,
    #[serde(default, rename = "minWidth")]
    pub min_width: u32,
    #[serde(default)]
    pub images: String,
    #[serde(default)]
    pub links: String,
    #[serde(default)]
    pub meta: String,
    #[serde(default)]
    pub h1: bool,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct ExtractRules {
    #[serde(default)]
    pub rules: Vec<ExtractRuleRow>,
}

pub async fn extract_rules() -> Result<ExtractRules, String> {
    call_json("/extract_rule_ls", serde_json::json!({})).await
}

/// One extension-facing config key: its type, the value in force (file and store
/// folded) and the override if a person set one.
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct SettingRow {
    /// the `config.kdl` section this key lives in (`bar`, `hint`, …)
    #[serde(default)]
    pub group: String,
    /// the key's name inside that section, which is what a person wrote in the file
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub key: String,
    /// color | colors | slider | int | bool | text — decided by the key, not here
    #[serde(default)]
    pub control: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub r#override: Option<String>,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct Settings {
    #[serde(default)]
    pub settings: Vec<SettingRow>,
}

pub async fn setting_list() -> Result<Settings, String> {
    call_json("/setting_ls", serde_json::json!({})).await
}
