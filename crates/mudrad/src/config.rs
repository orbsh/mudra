//! KDL config loader — port of `mudralib/config.py` (behavioral spec).
//!
//! Two layers: the repo-shipped default `config.kdl` (ships beside the
//! `frontend/` dir — `MUDRA_FRONTEND_DIR`'s parent, see
//! `daemon::config_default_path`; the NixOS install symlinks the config
//! dir into the repo tree, so it is the same file Python resolves via
//! `__file__`'s parent) and the user layer `~/.config/mudra/config.kdl`.
//! User layer overrides per key; the
//! `keys` group merges PER-KEY (a flat dict.update would replace the
//! whole keymap — the bug the Python side caught in testing). Unknown
//! groups/keys are ignored (forward compatibility).
//!
//! The kdl-py quirks this replaces (per the migration note): kdl-rs
//! parses integers as `KdlValue::Integer` and accepts bare identifier
//! arguments, so no post-hoc float coercion table and no quoting
//! requirement. Bool spelling follows the shared file's kdl-py convention
//! (bare `true`/`false`) — the `v1-fallback` feature on the kdl
//! dependency makes that parse. The float→int convergence point becomes
//! a typed read: integer-valued settings accept `Integer` or a
//! whole-number `Float` (a user hand-writing `16.0`) and emit a JSON
//! integer.

use serde_json::{Value, json};

/// group -> (child name -> flat key name), aligned with
/// frontend/shared/lib.js MudraConfig.defaults. Keys outside the table
/// are ignored (forward compatibility, same as Python).
const GROUP_TABLES: &[(&str, &[(&str, &str)])] = &[
    (
        // The strip's group is spelled the way its keys are: someone who knows
        // `statusFg` reads `status { fg … }` and never has to learn a second name.
        "status",
        &[
            ("font", "statusFont"),
            ("height", "statusHeight"),
            ("fg", "statusFg"),
            ("bg", "statusBg"),
            ("insertFg", "insertFg"),
            ("insertBg", "insertBg"),
            ("blur", "statusBlur"),
        ],
    ),
    (
        "hint",
        &[
            // the labels' own pair lives with the labels: `status` is the chip,
            // and a reader tuning hints should not have to look there
            ("fg", "hintFg"),
            ("bg", "hintBg"),
            ("borderColor", "hintBorderColor"),
            ("borderWidth", "hintBorderWidth"),
            ("blur", "hintBlur"),
            ("chars", "hintChars"),
            ("fontSize", "hintFontSize"),
            ("opacity", "hintOpacity"),
            // the label's case is the label's: a hint is a keycap, and a keycap
            // reads `A` or `a` by the reader's taste, not the rail's
            ("textUpper", "hintTextUpper"),
        ],
    ),
    (
        // The panel's rail: the strip of surface names down one edge. It is its own
        // group — two switches about the chrome, nothing a page ever sees.
        "rail",
        &[("upper", "railUpper"), ("right", "railRight")],
    ),
    (
        // The console's own theme: the page it draws itself on. Colours only —
        // geometry is the stylesheet's business, and a knob per padding is a
        // knob nobody turns.
        "console",
        &[
            ("bg", "consoleBg"),
            ("fg", "consoleFg"),
            ("panel", "consolePanel"),
            ("chip", "consoleChip"),
            ("line", "consoleLine"),
            ("muted", "consoleMuted"),
        ],
    ),
    (
        "scroll",
        &[
            ("stepLines", "scrollStepLines"),
            ("overlapPercent", "pageOverlapPercent"),
            // the page-break marker's colour: paper yellow unless the page needs
            // something else, in which case it is the one line you tune
            ("markColor", "pageBreakColor"),
        ],
    ),
    (
        "command",
        &[
            ("bg", "cmdBg"),
            ("fg", "cmdFg"),
            ("opacity", "cmdOpacity"),
            ("scrollbar", "cmdScrollbar"),
        ],
    ),
    (
        "progress",
        &[("height", "progressHeight"), ("colors", "progressColors")],
    ),
    ("sequence", &[("timeout", "seqTimeout")]),
    (
        // Everything about how a page presents itself: its thumbnail, its indent,
        // and how a tag names itself on its title line.
        "title",
        &[
            ("thumbnails", "thumbnails"),
            ("indent", "indent"),
            // hover preview geometry: the width the shot is scaled to and the
            // webp quality. Daemon-side numbers, not bar settings.
            ("thumbWidth", "thumbWidth"),
            ("thumbQuality", "thumbQuality"),
            // the capsules on a page's title line: the whole path
            // (`situation::work`) or just the last segment (`work`)
            ("rowTagPath", "consoleRowTagPath"),
        ],
    ),
    (
        // The console's action bar: the strip of filters over the list. One switch,
        // and it is the strip's own — a filter strip and a title line are read at
        // different sizes, so they are set one at a time.
        "actions",
        &[("tagPath", "consoleTagPath")],
    ),
    // Launch-only, never extension config: which proxy every window is started
    // with. It is a file setting because a store row is the wrong home for it —
    // a store rebuild (SCHEMA's prototype policy) used to erase it silently.
    // `search` is the same group's other half but NOT launch-only: the address
    // line needs it at the moment of Enter, so it goes out to the extension.
    (
        "browser",
        &[("proxy", "browserProxy"), ("search", "browserSearch")],
    ),
];

/// The flat keys a KDL group spells, as (child name, key). The console's
/// sections ARE these groups; `setting_reset` walks a section through this.
pub fn group_keys(group: &str) -> Option<&'static [(&'static str, &'static str)]> {
    GROUP_TABLES.iter().find(|(g, _)| *g == group).map(|(_, t)| *t)
}

/// Settings the extension must never see: they change a launch, not a bar.
/// `config_response` strips them, so `:set` cannot misread them as bar keys.
pub const LAUNCH_ONLY_KEYS: &[&str] = &["browserProxy"];

/// Flat keys that must land as JSON integers (the typed-read targets).
const INT_KEYS: &[&str] = &[
    "statusHeight",
    "statusBlur",
    "hintBlur",
    "hintFontSize",
    "scrollStepLines",
    "pageOverlapPercent",
    "cmdScrollbar",
    "progressHeight",
    "thumbWidth",
    "thumbQuality",
    "seqTimeout",
];

/// Flat keys that are real numbers but not whole ones.
const FLOAT_KEYS: &[&str] = &[
    // a ring is 1px or 1.5px; a whole-number table would round the half away
    "hintBorderWidth",
    "hintOpacity",
    "cmdOpacity",
    "indent",
];

/// Flat keys that are switches.
const BOOL_KEYS: &[&str] = &[
    "thumbnails",
    "hintTextUpper",
    "railUpper",
    "railRight",
    // "does a tag show its whole path" — one switch per surface
    "consoleTagPath",
    "consoleRowTagPath",
];

/// Flat keys whose value is a CSS colour literal (`auto` allowed: it means "pick
/// black or white from the background's luminance").
const COLOR_KEYS: &[&str] = &[
    "statusFg",
    "statusBg",
    "insertFg",
    "insertBg",
    "hintFg",
    "hintBg",
    "hintBorderColor",
    "cmdBg",
    "cmdFg",
    "pageBreakColor",
    "consoleBg",
    "consoleFg",
    "consolePanel",
    "consoleChip",
    "consoleLine",
    "consoleMuted",
];

/// A colour LIST (space separated). Painted as several stops, so it gets its own
/// control rather than a single swatch.
const COLOR_LIST_KEYS: &[&str] = &["progressColors"];

/// Sliders: (key, min, max, step). A number with a known useful range is dragged,
/// not typed — the panel is the place to feel an opacity, not to calculate one.
const RANGES: &[(&str, f64, f64, f64)] = &[
    ("statusHeight", 8.0, 48.0, 1.0),
    ("statusBlur", 0.0, 40.0, 1.0),
    ("hintFontSize", 8.0, 32.0, 1.0),
    ("hintOpacity", 0.0, 1.0, 0.01),
    ("hintBlur", 0.0, 40.0, 1.0),
    ("hintBorderWidth", 0.0, 8.0, 0.5),
    ("cmdOpacity", 0.0, 1.0, 0.01),
    ("cmdScrollbar", 0.0, 16.0, 1.0),
    ("progressHeight", 0.0, 16.0, 1.0),
    ("scrollStepLines", 1.0, 20.0, 1.0),
    ("pageOverlapPercent", 0.0, 90.0, 1.0),
    ("seqTimeout", 0.0, 5000.0, 50.0),
    ("thumbWidth", 120.0, 1200.0, 10.0),
    ("thumbQuality", 0.0, 100.0, 1.0),
    ("indent", 0.0, 4.0, 0.1),
];

/// One line of help under a label, for the keys where the name is not the whole
/// story. Shown in small grey text; absent means the name speaks for itself.
const HELP: &[(&str, &str)] = &[
    ("statusFg", "auto = black or white, chosen from the bar's background"),
    ("insertFg", "the address line's own pair, so it stays readable while typing"),
    ("statusBlur", "0 turns the frost off"),
    ("hintChars", "assigned in this order — the pool decides which keys are cheapest to type"),
    ("hintOpacity", "0.3 glassier, 0.55 more body"),
    ("hintBlur", "0 turns the frost off; hints have their own radius"),
    ("hintBorderWidth", "0 removes the ring entirely"),
    ("pageOverlapPercent", "keep this much of the viewport when paging: 20 = 80% step"),
    ("pageBreakColor", "amber reads on warm pages; a pale tint disappears"),
    ("progressColors", "one flat colour at a time, walked left to right"),
    ("seqTimeout", "how long an opener waits for its second key"),
    ("thumbWidth", "the capture is scaled to this; the page never is"),
    ("indent", "page-tree indent per nesting level, in em"),
    ("thumbnails", "one webp per page, captured on open"),
    (
        "consoleTagPath",
        "a tag in the filter strip shows its whole path, not just its own name",
    ),
    (
        "consoleRowTagPath",
        "a tag on a page's title line shows its whole path, not just its own name",
    ),
    ("hintTextUpper", "hint labels in capitals"),
    ("railUpper", "the console's rail in capitals"),
    ("railRight", "the rail on the right edge, reading downward"),
];

/// What control the console should draw for a key. The key decides the control,
/// so the page never asks a person what type something is.
///
/// The fallback goes through `kind_of`, not straight to `int`: a key that is not a
/// colour, a switch or a range is whatever the key's declared type says it is, and
/// a string (a search URL, a font list) was being drawn as a number box — a field
/// that cannot hold its own value.
pub fn control_of(key: &str) -> &'static str {
    if COLOR_KEYS.contains(&key) {
        "color"
    } else if COLOR_LIST_KEYS.contains(&key) {
        "colors"
    } else if BOOL_KEYS.contains(&key) {
        "bool"
    } else if RANGES.iter().any(|(k, ..)| *k == key) {
        "slider"
    } else if kind_of(key) == Some(Kind::Text) {
        "text"
    } else {
        "int"
    }
}

/// (min, max, step) for a key that has a useful range, if it has one.
pub fn range_of(key: &str) -> Option<(f64, f64, f64)> {
    RANGES
        .iter()
        .find(|(k, ..)| *k == key)
        .map(|(_, min, max, step)| (*min, *max, *step))
}

pub fn help_of(key: &str) -> Option<&'static str> {
    HELP.iter().find(|(k, _)| *k == key).map(|(_, h)| *h)
}

/// One row of the settings page: where the key sits in `config.kdl`, what it is
/// called there, and what to draw for it.
pub struct KeyInfo {
    pub group: &'static str,
    pub name: &'static str,
    pub key: &'static str,
}

/// Every extension-facing key with its place in the file, in file order — the
/// console's sections are the file's sections, not an invention of the page.
pub fn key_infos() -> Vec<KeyInfo> {
    let mut out = Vec::new();
    for (group, children) in GROUP_TABLES {
        for (name, flat) in *children {
            if !LAUNCH_ONLY_KEYS.contains(flat) {
                out.push(KeyInfo {
                    group,
                    name,
                    key: flat,
                });
            }
        }
    }
    out
}

/// What a key's value must be. The key carries the type — the settings table
/// stores text and asks here, so there is no second column that could disagree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Int,
    Float,
    Bool,
    Text,
    /// One merged object stored as JSON text — the keymap today. It has no row in
    /// `GROUP_TABLES` (a map is not a child of a section), and the console does
    /// not draw it, but `:set keybindings.j=pageDown` still has to be storable
    /// somewhere that every window hears about.
    Json,
}

/// Keys the store holds that are not a section's child.
const JSON_KEYS: &[&str] = &["keybindings"];

pub fn kind_of(key: &str) -> Option<Kind> {
    if JSON_KEYS.contains(&key) {
        return Some(Kind::Json);
    }
    if !known_keys().iter().any(|k| *k == key) {
        return None;
    }
    Some(if INT_KEYS.contains(&key) {
        Kind::Int
    } else if FLOAT_KEYS.contains(&key) {
        Kind::Float
    } else if BOOL_KEYS.contains(&key) {
        Kind::Bool
    } else {
        Kind::Text
    })
}

/// Every flat key the extension can be given, in table order. This is the set a
/// settings override may name: anything else is a typo or a key that belongs to a
/// launch, and both are refused rather than stored to be silently ignored later.
pub fn known_keys() -> Vec<&'static str> {
    let mut out = Vec::new();
    for (_, children) in GROUP_TABLES {
        for (_, flat) in *children {
            if !LAUNCH_ONLY_KEYS.contains(flat) {
                out.push(*flat);
            }
        }
    }
    out
}

/// Read one typed value out of its stored text form.
pub fn parse_value(kind: Kind, text: &str) -> Option<Value> {
    let t = text.trim();
    match kind {
        Kind::Int => t.parse::<i64>().ok().map(Value::from),
        Kind::Float => t.parse::<f64>().ok().map(|f| json!(f)),
        Kind::Bool => match t {
            "true" | "1" | "on" | "yes" => Some(json!(true)),
            "false" | "0" | "off" | "no" => Some(json!(false)),
            _ => None,
        },
        Kind::Text => Some(json!(t)),
        // one object, stored as text: the keymap, so a browser-wide override has
        // a home in the store and every window hears it on the same push
        Kind::Json => serde_json::from_str::<Value>(t)
            .ok()
            .filter(|v| v.is_object()),
    }
}

/// Fold the store's overrides over the file layers: the file gives a value, a
/// person's override replaces it. Same order as `/adblock` and export rules —
/// what NixOS owns is the floor, not the ceiling.
///
/// Returns the keys that were refused (unknown key or a value its type cannot
/// hold), so the caller can say so instead of pretending the save worked.
pub fn apply_overrides(cfg: &mut Value, overrides: &[(String, String)]) -> Vec<String> {
    let Some(map) = cfg.as_object_mut() else {
        return Vec::new();
    };
    let mut refused = Vec::new();
    for (key, text) in overrides {
        match kind_of(key).and_then(|kind| parse_value(kind, text).map(|v| (kind, v))) {
            Some((Kind::Json, value)) => {
                // A map merges per entry: the store row is one object and the
                // file's map keeps every key the row does not name. Inserting the
                // row over the map would delete the file's bindings, which is what
                // a one-line override must never do.
                let slot = map.entry(key.clone()).or_insert_with(|| json!({}));
                if let (Some(dst), Some(src)) = (slot.as_object_mut(), value.as_object()) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            Some((_, value)) => {
                map.insert(key.clone(), value);
            }
            None => refused.push(key.clone()),
        }
    }
    refused
}

/// `export` group: child spelling -> JSON key. Scalar children are the
/// global rule; a child with its own block is a per-host rule keyed by the
/// node name (a host or host suffix) and its children use this same table.
/// `dir` is the one key the extension never sees: only the daemon writes.
const EXTRACT_KEYS: &[(&str, &str)] = &[
    ("dir", "dir"),
    ("frontmatter", "frontmatter"),
    ("content", "content"),
    ("drop", "drop"),
    ("images", "images"),
    ("minWidth", "minWidth"),
    ("minHeight", "minHeight"),
    ("maxImages", "maxImages"),
];

const EXTRACT_INT_KEYS: &[&str] = &["minWidth", "minHeight", "maxImages"];

/// Render a KDL value as JSON. `wants_int`: integer-valued setting —
/// a whole-number float is admitted and narrowed to i64 (mirrors the
/// Python coerce without its isinstance(float) round-trip quirk; a
/// fractional float on an int key stays a float, same as Python).
fn to_json(v: &kdl::KdlValue, wants_int: bool) -> Value {
    match v {
        kdl::KdlValue::String(s) => json!(s),
        kdl::KdlValue::Bool(b) => json!(b),
        kdl::KdlValue::Integer(i) => i64::try_from(*i)
            .map(Value::from)
            .unwrap_or_else(|_| json!(*i as f64)),
        kdl::KdlValue::Float(f) => {
            if wants_int && f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64 {
                Value::from(*f as i64)
            } else {
                json!(*f)
            }
        }
        kdl::KdlValue::Null => Value::Null,
    }
}

/// A node's child nodes (empty when it has no `{ }` block).
fn children(node: &kdl::KdlNode) -> &[kdl::KdlNode] {
    node.children().map(|d| d.nodes()).unwrap_or(&[])
}

/// A node's first positional argument (entries without a name; Python
/// `child.args[0]`).
fn first_arg(node: &kdl::KdlNode) -> Option<&kdl::KdlValue> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .map(|e| e.value())
}

/// miette's `Display` for `KdlError` is a bare "Failed to parse KDL
/// document" — surface the first diagnostic's message and offset instead
/// (the fields are public; spans are byte offsets into the input).
fn parse_err(e: kdl::KdlError) -> String {
    match e.diagnostics.first() {
        Some(d) => format!(
            "{} (at byte {})",
            d.message.clone().unwrap_or_else(|| "parse error".into()),
            d.span.offset()
        ),
        None => "parse failed".into(),
    }
}

/// KDL text -> flat config dict (Python `parse`). The `keys` group is
/// emitted under a `keybindings` sub-object; `server` parses but is not
/// consumed (the ports are compile-time constants in mudrad).
pub fn parse(text: &str) -> Result<Value, String> {
    let doc: kdl::KdlDocument = text.parse().map_err(parse_err)?;
    let mut out = serde_json::Map::new();
    // The shipped defaults sit under one `default { }` node: the file states what
    // every key is worth before anyone overrides it, and the store holds what this
    // person made it. Its children ARE the groups — `default` is a statement about
    // the layer, not a group of its own — so they are walked as if they sat at the
    // top level, and every other node keeps its meaning.
    let mut groups: Vec<&kdl::KdlNode> = Vec::new();
    for node in doc.nodes() {
        if node.name().value() == "default" {
            groups.extend(children(node).iter());
        } else {
            groups.push(node);
        }
    }
    for group in groups {
        let gname = group.name().value();
        if let Some((_, table)) = GROUP_TABLES.iter().find(|(g, _)| *g == gname) {
            for child in children(group) {
                let cname = child.name().value();
                let Some(key) = table.iter().find(|(c, _)| *c == cname).map(|(_, k)| *k) else {
                    continue;
                };
                let Some(value) = first_arg(child) else {
                    continue;
                };
                out.insert(key.to_string(), to_json(value, INT_KEYS.contains(&key)));
            }
        } else if gname == "extensions" {
            // ADR-extension-protocol §1: name -> what to run. Routing metadata
            // only — which processes to run; what they listen to lives in the
            // script's schema (hello-carried).
            //
            // Two spellings: a bare string is the executable path (defaults
            // apply), a block adds the residency options
            // (`{ cmd "…"; idle_ttl 60; resident true }`).
            let ex = out
                .entry("extensions")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            // Created two lines up, so the object arm is the only reachable
            // one; `continue` states that without an unwrap.
            let Some(ex) = ex.as_object_mut() else {
                continue;
            };
            for child in children(group) {
                let value = if let Some(arg) = first_arg(child) {
                    to_json(arg, false)
                } else {
                    let mut options = serde_json::Map::new();
                    for opt in children(child) {
                        let Some(arg) = first_arg(opt) else { continue };
                        let key = opt.name().value().to_string();
                        options.insert(key.clone(), to_json(arg, INT_KEYS.contains(&key.as_str())));
                    }
                    Value::Object(options)
                };
                ex.insert(child.name().value().to_string(), value);
            }
        } else if gname == "pages" {
            // Which targets are not reading material. The Chromium surfaces
            // (chrome://, chrome-extension:// …) are hidden unconditionally in
            // `pages.rs`; this node adds prefixes the operator never wants in
            // the list. One `exclude` line with several quoted args, so the
            // whole list reads as one setting.
            let mut exclude: Vec<Value> = Vec::new();
            for child in children(group) {
                if child.name().value() != "exclude" {
                    continue;
                }
                for entry in child.entries() {
                    if entry.name().is_some() {
                        continue; // properties (`k=v`), not list items
                    }
                    exclude.push(to_json(entry.value(), false));
                }
            }
            out.insert(
                "pages".to_string(),
                serde_json::json!({ "exclude": exclude }),
            );
        } else if gname == "keys" {
            // per-key entries: child name = key, first arg = command name
            let kb = out
                .entry("keybindings")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            // Same shape as the `extensions` group above: the entry was just
            // created as an object, so the arm is the only reachable one.
            let Some(kb) = kb.as_object_mut() else {
                continue;
            };
            for child in children(group) {
                if let Some(value) = first_arg(child) {
                    // keybinding commands are strings; no int coercion
                    // applies (Python `_coerce(child.name)` is a no-op)
                    kb.insert(child.name().value().to_string(), to_json(value, false));
                }
            }
        } else if gname == "extract" {
            // Structured (ADR-export): scalar children are the global rule;
            // a child node with a block is a per-host rule whose node name
            // is the host (or a host suffix). Repeated node names would fold
            // into one key, which is why sites are keyed by name instead of
            // listed.
            let ex = out
                .entry("extract")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            // just created/kept as an object: the arm is the only reachable one
            let Some(ex) = ex.as_object_mut() else {
                continue;
            };
            for child in children(group) {
                let cname = child.name().value();
                if let Some(value) = first_arg(child) {
                    let Some(key) = EXTRACT_KEYS
                        .iter()
                        .find(|(c, _)| *c == cname)
                        .map(|(_, k)| *k)
                    else {
                        continue;
                    };
                    ex.insert(
                        key.to_string(),
                        to_json(value, EXTRACT_INT_KEYS.contains(&key)),
                    );
                    continue;
                }
                // a site rule: children use the same spelling table
                let mut rule = serde_json::Map::new();
                for opt in children(child) {
                    let Some(arg) = first_arg(opt) else { continue };
                    let oname = opt.name().value();
                    let Some(key) = EXTRACT_KEYS
                        .iter()
                        .find(|(c, _)| *c == oname)
                        .map(|(_, k)| *k)
                    else {
                        continue;
                    };
                    rule.insert(
                        key.to_string(),
                        to_json(arg, EXTRACT_INT_KEYS.contains(&key)),
                    );
                }
                let sites = ex
                    .entry("sites")
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if let Some(sites) = sites.as_object_mut() {
                    sites.insert(cname.to_string(), Value::Object(rule));
                }
            }
        }
        // `server` and unknown groups: structure only, not consumed
    }
    Ok(Value::Object(out))
}

/// Fold one parsed layer into the accumulator (Python `load`'s body):
/// flat keys replace, `keybindings` and `extensions` merge per-key (an
/// empty group is skipped — `if kb:` truthiness; a layer with no keys
/// never injects the object into the result).
fn apply_layer(base: &mut serde_json::Map<String, Value>, parsed: Value) {
    let Value::Object(mut parsed) = parsed else {
        return;
    };
    let mut mergeable: Vec<(&str, serde_json::Map<String, Value>)> = Vec::new();
    for key in ["keybindings", "extensions", "extract"] {
        if let Some(Value::Object(group)) = parsed.remove(key)
            && !group.is_empty()
        {
            mergeable.push((key, group));
        }
    }
    for (k, v) in parsed {
        base.insert(k, v);
    }
    for (key, group) in mergeable {
        let entry = base
            .entry(key)
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(e) = entry.as_object_mut() {
            for (k, v) in group {
                e.insert(k, v);
            }
        }
    }
}

/// Load and merge the layers (Python `load`, plus the machine layer). The
/// default layer is required; the user and machine layers are optional.
/// Parse errors propagate with the file location (callers surface them as a
/// failed /config, not a dead daemon).
///
/// The machine layer is folded in here rather than only for launch settings:
/// `local.kdl` is where a keymap for THIS machine belongs (the shipped file may
/// not carry key overrides — see the repo test), and `/config` is the only way
/// the extension ever learns it.
pub fn load(
    default_path: &std::path::Path,
    user_path: &std::path::Path,
    local_path: &std::path::Path,
) -> Result<Value, String> {
    let mut out = serde_json::Map::new();
    for (path, required) in [
        (default_path, true),
        (user_path, false),
        (local_path, false),
    ] {
        match std::fs::read_to_string(path) {
            Ok(text) => apply_layer(&mut out, parse(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if required {
                    return Err(format!("default config missing: {}", path.display()));
                }
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Ok(Value::Object(out))
}

/// The user layer path, `~/.config/mudra/config.kdl` (Python `USER_PATH`
/// — literal home/.config, no XDG override, same as the Python tree).
pub fn user_config_path() -> Option<std::path::PathBuf> {
    crate::os::platform()
        .config_dir()
        .map(|d| d.join("config.kdl"))
}

/// The ad-filter list the adblock extension pulls: `<config dir>/adblock.txt`,
/// one DNR `urlFilter` per line, `#` starts a comment. A text file and not a
/// config.kdl group on purpose — the parser folds repeated node names into one
/// key, and this list is nothing but repeated entries.
///
/// Absent file = no user rules; the extension's own static ruleset still works,
/// so a machine that never edits this file is not a broken machine.
pub fn adblock_filters() -> Vec<String> {
    let Some(dir) = crate::os::platform().config_dir() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(dir.join("adblock.txt")) else {
        return Vec::new();
    };
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// The machine layer, `~/.config/mudra/local.kdl`, folded in after the user
/// layer. It exists for settings that belong to THIS machine and must not be
/// committed: the deployed tree is a git worktree, so anything written into
/// `config.kdl` there shows up as a repository edit. Git-ignored by name.
pub fn local_config_path() -> Option<std::path::PathBuf> {
    crate::os::platform()
        .config_dir()
        .map(|d| d.join("local.kdl"))
}

/// Resolve a launch-only setting from the three layers, last one wins.
/// A file that fails to parse is not fatal here: the caller is about to spawn
/// a browser, and a broken config must not stop a window from opening (the
/// `/config` endpoint reports the same error properly to the extension).
pub fn launch_setting(default: &std::path::Path, key: &str) -> Option<String> {
    let user = user_config_path().unwrap_or_default();
    let local = local_config_path().unwrap_or_default();
    let mut out = None;
    for path in [default, user.as_path(), local.as_path()] {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Ok(cfg) = parse(&text)
            && let Some(Value::String(v)) = cfg.get(key)
        {
            out = Some(v.clone());
        }
    }
    out.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// The `browser { proxy … }` a window is launched with, if any.
pub fn browser_proxy(default: &std::path::Path) -> Option<String> {
    launch_setting(default, "browserProxy").filter(|v| !matches!(v.as_str(), "none" | "off"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &std::path::Path, name: &str, text: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    /// The machine layer, for tests that do not have one: `load` folds in a
    /// real `local.kdl` when given one, and a test that reads the machine it
    /// runs on is not a test.
    fn no_local() -> std::path::PathBuf {
        std::path::PathBuf::from("/nonexistent-local.kdl")
    }

    #[test]
    fn a_key_that_holds_a_string_is_drawn_as_text() {
        // `browserSearch` is a URL template: it used to fall through `control_of`
        // to "int" and the console drew a number box that could not hold its value.
        assert_eq!(control_of("browserSearch"), "text");
        for k in known_keys() {
            if kind_of(k) == Some(Kind::Text)
                && !COLOR_KEYS.contains(&k)
                && !COLOR_LIST_KEYS.contains(&k)
            {
                assert_eq!(control_of(k), "text", "{k} holds a string, drawn as {}", control_of(k));
            }
        }
    }

    #[test]
    fn a_group_inside_default_means_what_it_means_at_the_top() {
        // `default { }` states which LAYER its children belong to — the numbers a
        // section is reset to — and nothing else. Parsing treats them as the same
        // groups, so a key cannot behave differently for having moved inside.
        let wrapped = parse("default {\n    status {\n        height 16\n    }\n}\n").unwrap();
        let plain = parse("status {\n    height 16\n}\n").unwrap();
        assert_eq!(wrapped, plain);
        assert_eq!(wrapped["statusHeight"], json!(16));
    }

    #[test]
    fn a_default_block_can_carry_several_groups_and_leave_the_rest_alone() {
        let cfg = parse(
            "browser {\n    search \"https://s.test/?q={q}\"\n}\n\
             default {\n    hint {\n        opacity 0.5\n    }\n    title {\n        indent 2\n    }\n}\n",
        )
        .unwrap();
        assert_eq!(cfg["hintOpacity"], json!(0.5));
        assert_eq!(cfg["indent"], json!(2));
        assert_eq!(cfg["browserSearch"], json!("https://s.test/?q={q}"));
    }

    #[test]
    fn machine_layer_overrides_the_user_layer() {
        let dir = tempfile::tempdir().unwrap();
        let default = write(dir.path(), "default.kdl", "status {\n    height 16\n}\n");
        let user = write(dir.path(), "user.kdl", "keys {\n    f \"hint\"\n}\n");
        let local = write(dir.path(), "local.kdl", "keys {\n    f \"pageDown\"\n}\n");
        let cfg = load(&default, &user, &local).unwrap();
        assert_eq!(cfg["keybindings"]["f"], json!("pageDown"));
    }

    #[test]
    fn two_layer_merge_user_overrides_scalars() {
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            r##"status {
    font "12px monospace"
    height 16
    bg "#000000"
}
scroll { stepLines 3 }
"##,
        );
        let user = write(
            dir.path(),
            "user.kdl",
            r##"status { bg "#ff0000" }
"##,
        );
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["statusFont"], json!("12px monospace")); // repo layer survives
        assert_eq!(cfg["statusBg"], json!("#ff0000")); // user layer wins
        assert_eq!(cfg["scrollStepLines"], json!(3)); // untouched by the user layer
    }

    #[test]
    fn browser_search_reaches_the_extension_but_the_proxy_does_not() {
        // The two halves of the `browser` group have opposite audiences: the
        // proxy is a launch setting (stripped from /config), the search template
        // is read by the address line at Enter time and must survive the strip.
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            r#"browser {
    proxy "127.0.0.1:7890"
    search "https://example.test/s?q={q}"
}
"#,
        );
        let user = write(
            dir.path(),
            "user.kdl",
            "browser { search \"https://u.test/?q={q}\" }\n",
        );
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["browserSearch"], json!("https://u.test/?q={q}"));
        assert_eq!(cfg["browserProxy"], json!("127.0.0.1:7890")); // still parsed, stripped later
        assert!(LAUNCH_ONLY_KEYS.contains(&"browserProxy"));
        assert!(!LAUNCH_ONLY_KEYS.contains(&"browserSearch"));
    }

    #[test]
    fn the_page_break_colour_reaches_the_extension() {
        // `scroll markColor` is the one colour a reader tunes per site (a warm
        // page needs a line that is not): it must survive the group table, or
        // the knob is a comment.
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            "scroll {\n    overlapPercent 20\n    markColor \"#fbf1c7\"\n}\n",
        );
        let user = write(dir.path(), "user.kdl", "scroll { markColor \"#83a598\" }\n");
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["pageBreakColor"], json!("#83a598"));
        assert_eq!(
            cfg["pageOverlapPercent"],
            json!(20),
            "the sibling key still parses"
        );
    }

    #[test]
    fn keys_group_merges_per_key() {
        // the regression the Python flat-update lost on: one user key
        // change must leave every other binding untouched
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            r#"keys {
    j "scrollDown"
    k "scrollUp"
    f "hints"
}
"#,
        );
        let user = write(dir.path(), "user.kdl", "keys { j \"scrollPageDown\" }\n");
        let cfg = load(&default, &user, &no_local()).unwrap();
        let kb = cfg["keybindings"].as_object().unwrap();
        assert_eq!(
            kb.len(),
            3,
            "group replaced wholesale — per-key merge broken"
        );
        assert_eq!(kb["j"], json!("scrollPageDown"));
        assert_eq!(kb["k"], json!("scrollUp"));
        assert_eq!(kb["f"], json!("hints"));
    }

    #[test]
    fn unknown_groups_and_keys_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            r#"server { port 8899 }
future-group { whatever 1 }
status { height 16 not-a-known-child "x" }
"#,
        );
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        // placeholder group parsed but not consumed
        assert!(cfg.get("port").is_none());
        assert!(cfg.get("whatever").is_none());
        assert!(cfg.get("not-a-known-child").is_none());
        assert_eq!(cfg["statusHeight"], json!(16));
    }

    #[test]
    fn int_keys_read_as_json_integers_including_whole_floats() {
        // the float->int convergence is a typed read, not a post-hoc
        // coercion: kdl-rs gives Integer for `16` directly, and a
        // hand-written `16.0` (Float, fract==0) is admitted + narrowed
        let dir = tempfile::tempdir().unwrap();
        let default = write(
            dir.path(),
            "default.kdl",
            r#"status { height 16 }
hint { fontSize 12.0 }
scroll { stepLines 4 }
"#,
        );
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        for key in ["statusHeight", "hintFontSize", "scrollStepLines"] {
            let v = &cfg[key];
            assert!(v.is_i64(), "{key} must be a JSON integer, got {v}");
        }
        assert_eq!(cfg["hintFontSize"], json!(12));
    }

    #[test]
    fn status_blur_maps_to_a_status_blur_integer() {
        // The bar's frosted-glass radius: `blur 12` in the file, an integer flat
        // key (the extension reads it as a px number; 0 = translucency only).
        let dir = tempfile::tempdir().unwrap();
        let default = write(dir.path(), "default.kdl", "status { blur 12 }\n");
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["statusBlur"], json!(12));
        assert!(cfg["statusBlur"].is_i64(), "a px count reads as an integer");
    }

    #[test]
    fn status_colour_keeps_the_alpha_it_was_written_with() {
        // The alpha is part of the colour, not a second knob: 0.15 read as 0 would
        // erase the bar, and a separate opacity field used to overwrite this one.
        let dir = tempfile::tempdir().unwrap();
        let default = write(dir.path(), "default.kdl", "status { bg \"oklch(0 0 0 / 0.15)\" }\n");
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["statusBg"], json!("oklch(0 0 0 / 0.15)"));
    }

    #[test]
    fn missing_default_is_an_error_user_layer_optional() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.kdl");
        let user = write(dir.path(), "user.kdl", "");
        let err = load(&missing, &user, &no_local()).unwrap_err();
        assert!(err.contains("default config missing"), "{err}");
        // user layer absent -> repo layer alone is fine
        let default = write(dir.path(), "default.kdl", "hint { chars \"asdf\" }\n");
        let cfg = load(&default, &missing, &no_local()).unwrap();
        assert_eq!(cfg["hintChars"], json!("asdf"));
    }

    #[test]
    fn bare_identifier_values_parse_without_quotes() {
        // kdl-py's quoting quirk (v1) does not exist in the v2 grammar:
        // a bare identifier is a value
        let dir = tempfile::tempdir().unwrap();
        let default = write(dir.path(), "default.kdl", "keys {\n    gg scrollToTop\n}\n");
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["keybindings"]["gg"], json!("scrollToTop"));
    }

    #[test]
    fn bare_bool_spelling_parses_via_v1_fallback() {
        // the shared repo file's kdl-py spelling (`thumbnails false`,
        // bare); v2 reserves bare bools, the fallback grammar accepts
        // them. NOTE: v1 and v2 spellings must not mix in ONE file —
        // bare bool is v1-only, bare-identifier values are v2-only, and
        // v1-fallback retries the WHOLE document.
        let dir = tempfile::tempdir().unwrap();
        let default = write(dir.path(), "default.kdl", "title {\n    thumbnails true\n}\n");
        let user = write(dir.path(), "user.kdl", "");
        let cfg = load(&default, &user, &no_local()).unwrap();
        assert_eq!(cfg["thumbnails"], json!(true));
    }

    #[test]
    fn pages_exclude_reads_every_positional_prefix() {
        // one line, several quoted prefixes: the list is positional args on
        // the `exclude` node, not repeated node names (those would fold)
        let cfg = parse(
            "pages {\n    exclude \"https://vault.bitwarden.com\" \"chrome-extension://abc\"\n}\n",
        )
        .unwrap();
        assert_eq!(
            cfg["pages"]["exclude"],
            json!(["https://vault.bitwarden.com", "chrome-extension://abc"])
        );
    }

    #[test]
    fn repo_config_kdl_parses_to_expected_shape() {
        // the shipped default file is part of the contract: load it
        // through the same code path (CARGO_MANIFEST_DIR/../config.kdl)
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.kdl");
        let cfg = load(
            &repo,
            std::path::Path::new("/nonexistent-user-config.kdl"),
            std::path::Path::new("/nonexistent-local.kdl"),
        )
        .unwrap();
        assert_eq!(cfg["statusHeight"], json!(16));
        assert_eq!(cfg["hintChars"], json!("asdfghjkl;qwertyuiopzxcv"));
        assert_eq!(cfg["scrollStepLines"], json!(1));
        assert_eq!(cfg["cmdBg"], json!("oklch(0.956 0.055 96.2)"));
        assert_eq!(cfg["cmdFg"], json!("oklch(0.344 0.007 48.5)"));
        assert_eq!(cfg["cmdScrollbar"], json!(2));
        assert_eq!(cfg["progressHeight"], json!(2));
        assert_eq!(
            cfg["progressColors"],
            json!("oklch(0.832 0.159 83), oklch(0.765 0.158 110.8)")
        );
        assert_eq!(cfg["hintOpacity"], json!(0.42));
        assert_eq!(cfg["hintFontSize"], json!(14));
        assert_eq!(cfg["seqTimeout"], json!(1200));
        assert_eq!(cfg["thumbnails"], json!(true));
        assert_eq!(cfg["thumbWidth"], json!(420));
        assert_eq!(cfg["thumbQuality"], json!(72));
        // the export group is structured: scalars, typed ints, and a `sites`
        // map for per-host rules (keyed by node name — repeated KDL nodes fold)
        // no `dir` in the shipped config: the default is `<data>/md`, next to
        // the pictures, and a test that pins a home path would pin the old one
        assert_eq!(cfg["extract"]["dir"], serde_json::Value::Null);
        assert_eq!(cfg["extract"]["frontmatter"], json!(true));
        assert_eq!(cfg["extract"]["minWidth"], json!(120));
        assert_eq!(cfg["extract"]["maxImages"], json!(200));
        // em, and a float must stay a float (the panel multiplies it as one)
        assert_eq!(cfg["indent"], json!(1.4));
        // the shipped file carries no key overrides on purpose: the layout lives in
        // content.js COMMANDS, and an entry here would silently shadow a default
        assert!(
            cfg["keybindings"].as_object().is_none_or(|m| m.is_empty()),
            "shipped config must not override keys"
        );
        assert!(cfg.get("port").is_none(), "server group must not leak");
        // the guest declaration: a RELATIVE cmd (the host resolves it against
        // this file's directory) and the block spelling's options
        assert_eq!(
            cfg["extensions"]["bwfill"]["cmd"],
            json!("scripts/guests/bw_fill.py")
        );
        assert_eq!(cfg["extensions"]["bwfill"]["idle_ttl"], json!(60));
    }
}
