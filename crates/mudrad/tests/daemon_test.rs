//! Daemon-assembly tests: the pieces that can be exercised without a
//! full desktop session — the flock singleton, static path routing, and
//! the session-env gate. The HTTP/WS servers themselves are exercised
//! through these same handlers where the logic is testable.
//! Run: `cargo test -p mudrad --test daemon_test`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudrad::daemon::{
    CONTROL_PORT, PANEL_PORT, WS_PORT, acquire_lock, config_default_path, resolve_static_path,
    startup_env_gaps,
};

// ================= flock singleton =================

#[test]
fn second_daemon_is_refused_while_the_lock_holder_lives() {
    // Contract: the lock handle keeps the flock; dropping it releases.
    // Two live mudrad processes must never share a store (double-sync,
    // instance-row drift — the Python lesson), so the second acquire
    // fails while the first handle is alive.
    let dir = tempfile::TempDir::new().unwrap();
    let a = acquire_lock(dir.path()).expect("first lock");
    let b = acquire_lock(dir.path());
    assert!(b.is_err(), "second acquire must be refused");
    assert!(b.unwrap_err().contains("already running"));
    drop(a); // release
    // and re-acquire works after the holder dies (crash recovery: the
    // kernel drops flocks with the fd)
    let c = acquire_lock(dir.path()).expect("re-acquire after drop");
    drop(c);
}

// ================= static routing (wasm dist root) =================

#[test]
fn dist_root_serves_the_bundle_flat() {
    // Contract (slice 2 switch): the served panel is the trunk build.
    // Root maps to index.html; assets resolve directly under the dist
    // root — the old /shared/* frontend remap is gone (the wasm bundle
    // is self-contained).
    let root = std::path::Path::new("/dist");
    assert_eq!(
        resolve_static_path(root, "/"),
        Some(root.join("index.html"))
    );
    assert_eq!(resolve_static_path(root, ""), Some(root.join("index.html")));
    assert_eq!(
        resolve_static_path(root, "/styles.css"),
        Some(root.join("styles.css"))
    );
    assert_eq!(
        resolve_static_path(root, "/mudra-panel_bg.wasm"),
        Some(root.join("mudra-panel_bg.wasm"))
    );
    // /shared/* is now just another dist path, never the frontend tree
    assert_eq!(
        resolve_static_path(root, "/shared/lib.js"),
        Some(root.join("shared/lib.js"))
    );
}

#[test]
fn traversal_is_denied() {
    // Regression: `..` must be rejected outright — canonicalize would
    // chase symlinks out of the served tree (the store lives under the
    // same home).
    let root = std::path::Path::new("/dist");
    assert_eq!(resolve_static_path(root, "/../Cargo.toml"), None);
    assert_eq!(resolve_static_path(root, "/a/../../b"), None);
}

// ================= static routing constants =================

#[test]
fn port_layout_matches_the_python_tree() {
    // Contract: extensions and panels hardcode these; a silent shift
    // breaks the frontend (the beacons and ws urls are literals in JS).
    assert_eq!(CONTROL_PORT, 8899);
    assert_eq!(PANEL_PORT, 9299);
    assert_eq!(WS_PORT, 9300);
}

#[test]
fn inject_script_carries_the_wired_placeholders_and_convergence_rules() {
    // Contract (the mouse-click convergence): the beacon posts to the
    // control port, all left clicks route through /open, same-page
    // anchors jump in place. These exact strings are load-bearing for
    // the extension and every spawned page.
    let js = mudrad::daemon::INJECT_JS;
    assert!(js.contains("http://127.0.0.1:8899/open"), "beacon target");
    assert!(js.contains("__CTX__"), "ctx placeholder for replacement");
    assert!(
        js.contains("a.pathname === location.pathname"),
        "anchor in-place rule"
    );
    assert!(
        js.contains("e.preventDefault(); openUrl(a.href);"),
        "all-clicks convergence"
    );
    assert!(
        js.contains("window.__mudraInjected"),
        "double-injection guard"
    );
}

// ================= GET /config wiring =================

#[test]
fn config_endpoint_returns_loaded_layers_on_200() {
    // Contract: the extension's syncConfig parses {ok, config}; the
    // wiring must expose the merged layers, not the old empty placeholder
    // (an empty config silently degrades to built-in defaults — a broken
    // wiring would be invisible).
    let dir = tempfile::TempDir::new().unwrap();
    let default = dir.path().join("default.kdl");
    std::fs::write(&default, "status {\n    height 16\n}\n").unwrap();
    let user = dir.path().join("user.kdl"); // does not exist: optional layer
    let (status, body): (u16, String) = mudrad::daemon::config_response(
        &default,
        &user,
        std::path::Path::new("/nonexistent-local.kdl"),
    &[],
    );
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["ok"], serde_json::json!(true));
    assert_eq!(v["config"]["statusHeight"], serde_json::json!(16));
}

#[test]
fn config_endpoint_exposes_grouped_keys_the_extension_reads() {
    // Contract check on the payload, not on the loader: a daemon built before a
    // group was mapped served a config with that key missing, and the extension
    // fell back to a built-in default nobody could see (hint opacity read 0.65
    // while the file said 0.45 — invisible until someone measured the CSS).
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.kdl");
    let (status, body): (u16, String) = mudrad::daemon::config_response(
        &repo,
        std::path::Path::new("/nonexistent-user.kdl"),
        std::path::Path::new("/nonexistent-local.kdl"),
    &[],
    );
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    // the shipped file does not carry hintOpacity: this pins the parser's
    // built-in default, which is the value the extension actually gets
    assert_eq!(v["config"]["hintOpacity"], serde_json::json!(0.42));
    assert_eq!(v["config"]["hintFontSize"], serde_json::json!(14));
    assert_eq!(v["config"]["seqTimeout"], serde_json::json!(1200));
}

#[test]
fn config_endpoint_folds_in_the_machine_layer() {
    // `local.kdl` is where a keymap for THIS box belongs (the shipped file may
    // not carry key overrides). Serving /config from only two layers is how
    // every key disappeared at once: syncConfig deletes what the file stops
    // declaring, so an unread machine layer empties chrome.storage.
    let dir = tempfile::TempDir::new().unwrap();
    let default = dir.path().join("default.kdl");
    std::fs::write(&default, "status {\n    height 16\n}\n").unwrap();
    let local = dir.path().join("local.kdl");
    std::fs::write(&local, "keys {\n    f \"hint\"\n    F \"hintNew\"\n}\n").unwrap();
    let (status, body) = mudrad::daemon::config_response(
        &default,
        &dir.path().join("no-user.kdl"),
        &local,
        &[],
    );
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["config"]["keybindings"]["f"], serde_json::json!("hint"));
    assert_eq!(
        v["config"]["keybindings"]["F"],
        serde_json::json!("hintNew")
    );
}

#[test]
fn config_endpoint_surfaces_broken_file_as_500() {
    // A parse error must be loud (Python's `config: {e}` shape) — never
    // a 200 with an empty config the extension would silently ignore.
    let dir = tempfile::TempDir::new().unwrap();
    let default = dir.path().join("default.kdl");
    std::fs::write(&default, "status { font \"unterminated }\n").unwrap(); // string never closes
    let (status, body) = mudrad::daemon::config_response(
        &default,
        &dir.path().join("no-user.kdl"),
        std::path::Path::new("/nonexistent-local.kdl"),
    &[],
    );
    assert_eq!(status, 500);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["ok"], serde_json::json!(false));
    let err = v["err"].as_str().unwrap();
    assert!(err.starts_with("config: "), "{err}");
}

#[test]
fn default_config_follows_the_frontend_dir_not_the_data_dir() {
    // Regression: deriving the default layer from MUDRA_HOME looked for
    // `<data>/config.kdl`, which the deployment never ships — GET /config
    // answered 500 and the extension gate (host::supervise) refused every
    // extension. The default config ships beside `frontend/`, and the NixOS
    // install points MUDRA_FRONTEND_DIR into the config dir.
    let home = std::path::Path::new("/home/u/.local/share/mudra");
    assert_eq!(
        config_default_path(std::path::Path::new("/home/u/.config/mudra/frontend"), home),
        std::path::PathBuf::from("/home/u/.config/mudra/config.kdl")
    );
    // dev fallback (no MUDRA_FRONTEND_DIR): frontend = <home>/frontend, so
    // the derivation degrades to the Python-era <home>/config.kdl
    assert_eq!(
        config_default_path(&home.join("frontend"), home),
        home.join("config.kdl")
    );
    // a path with no parent carries no sibling: fall back instead of panicking
    assert_eq!(
        config_default_path(std::path::Path::new("/"), home),
        home.join("config.kdl")
    );
}

// ================= session env gate =================

#[test]
fn env_gate_uses_the_full_session_var_set() {
    // Contract: the gate consults every WAYLAND-era var (the real box
    // outside a graphical session may report gaps); the four names are
    // the fixed set the Chromium lessons established — a fifth missing
    // name means someone added an env requirement without a lesson.
    assert_eq!(
        mudrad::spawn::SESSION_ENV,
        [
            "WAYLAND_DISPLAY",
            "DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ]
    );
    let gaps = startup_env_gaps();
    assert!(gaps.len() <= 4, "subset of the set: {gaps:?}");
}

// ================= ns 9: hook sources (the injection bridge) =================

#[test]
fn hook_sources_guard_composes_without_dynamic_code() {
    // Contract (SCHEMA ns 9): one guarded source per hook, composed by
    // literal substitution — the code is embedded, never eval'd (strict-site
    // CSP forbids dynamic code; the injected source itself is not subject to
    // it), and every guard string is a JSON literal, i.e. an escaped JS one.
    use mudra_store::Hook;
    use mudrad::daemon::hook_source;

    let h = Hook {
        name: "adfree".into(),
        matches: "infoq.com, qbit".into(),
        code: "kill();".into(),
        enabled: 1,
        updated_at: 0,
    };
    let src = hook_source(&h);
    assert!(
        src.contains(r#"u.indexOf("infoq.com")>=0||u.indexOf("qbit")>=0"#),
        "one trimmed guard per entry: {src}"
    );
    assert!(src.contains("kill();"), "the code rides verbatim: {src}");
    assert!(
        src.contains(r#""[mudra:hook] "+"adfree""#),
        "the name rides as a JS string literal: {src}"
    );
    assert!(
        !src.contains("eval(") && !src.contains("new Function"),
        "no dynamic code: {src}"
    );
    // the Greasemonkey names are parameters of the code's own function: a hook
    // can call GM_addStyle without the page seeing those names on window
    assert!(
        src.contains("function(GM_setValue,GM_getValue,GM_deleteValue,GM_addStyle,GM_log,GM_info)"),
        "the GM surface is scoped, not global: {src}"
    );

    // empty / separator-only match lists mean every page
    let all = hook_source(&Hook {
        matches: " , ".into(),
        ..h.clone()
    });
    assert!(all.contains("if((true)&&"), "{all}");
    let none = hook_source(&Hook {
        matches: String::new(),
        ..h.clone()
    });
    assert!(none.contains("if((true)&&"), "{none}");

    // a quote in a match cannot break out of the guard (JSON string literal
    // is the escaper)
    let q = hook_source(&Hook {
        matches: r#"a"b"#.into(),
        ..h.clone()
    });
    assert!(q.contains(r#"u.indexOf("a\"b")>=0"#), "{q}");
}

#[test]
fn a_userscript_metadata_block_overrides_the_columns() {
    // The dialect: Greasemonkey's header inside the code wins where it speaks,
    // the ns 9 columns are the fallback. `@match` is a pattern (host wildcards,
    // path wildcard), not a substring — that is the whole reason a script
    // written for Tampermonkey can be pasted in here.
    use mudra_store::Hook;
    use mudrad::daemon::{RunAt, ScriptMeta, hook_source};

    let code = r#"// ==UserScript==
// @name  middle click to close
// @match *://*.example.com/*
// @exclude *://admin.example.com/*
// @run-at document-end
// ==/UserScript==
document.body.dataset.mudra = "on";"#;
    let h = Hook {
        name: "column-name-loses".into(),
        matches: String::new(),
        code: code.into(),
        enabled: 1,
        updated_at: 0,
    };
    let meta = ScriptMeta::parse(&h);
    assert_eq!(meta.name, "middle click to close");
    assert_eq!(meta.run_at, RunAt::End);
    assert_eq!(meta.includes, vec!["*://*.example.com/*"]);
    assert_eq!(meta.excludes, vec!["*://admin.example.com/*"]);

    let src = hook_source(&h);
    assert!(
        src.contains(r#"new RegExp("^https?://(?:[^/]+\\.)?example\\.com/.*$").test(u)"#),
        "the @match pattern becomes an anchored regex, escaped once: {src}"
    );
    assert!(
        src.contains(r#""[mudra:hook] "+"middle click to close""#),
        "{src}"
    );
    assert!(
        src.contains("DOMContentLoaded"),
        "@run-at document-end defers past the parser: {src}"
    );
    // the script body still rides verbatim, header included (harmless: it is
    // comment text in the page too)
    assert!(src.contains("document.body.dataset.mudra"), "{src}");
}

#[test]
fn a_glob_include_becomes_an_anchored_regex() {
    use mudra_store::Hook;
    use mudrad::daemon::{ScriptMeta, hook_source};

    assert_eq!(
        ScriptMeta::pattern_regex("*/news/*"),
        Some("^.*/news/.*$".to_string()),
        "a bare glob is anchored over the whole URL"
    );
    assert_eq!(
        ScriptMeta::pattern_regex(r"/https:\/\/x\.dev/"),
        Some(r"https:\/\/x\.dev".to_string()),
        "a slash-wrapped pattern is a regex as written"
    );
    assert_eq!(
        ScriptMeta::pattern_regex("example.com"),
        None,
        "no wildcard and no scheme = the legacy substring meaning"
    );

    let h = Hook {
        name: "g".into(),
        matches: "example.com".into(),
        code: "/* @include */".into(),
        enabled: 1,
        updated_at: 0,
    };
    let src = hook_source(&h);
    assert!(src.contains(r#"u.indexOf("example.com")>=0"#), "{src}");
}

#[test]
fn shipped_extensions_is_the_frontend_plus_its_siblings() {
    // Every window loads `frontend/` and then any `extensions/<name>/` beside
    // it that carries a manifest.json — adblock today, whatever is next later.
    // A directory without a manifest is not an extension and must not reach
    // --load-extension (chromium refuses the whole list over one bad path).
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    let frontend = root.join("frontend");
    std::fs::create_dir_all(&frontend).unwrap();
    std::fs::write(frontend.join("manifest.json"), "{}").unwrap();

    let with_manifest = root.join("extensions/adblock");
    std::fs::create_dir_all(&with_manifest).unwrap();
    std::fs::write(with_manifest.join("manifest.json"), "{}").unwrap();
    let without = root.join("extensions/notes");
    std::fs::create_dir_all(&without).unwrap();

    let got = mudrad::daemon::shipped_extensions(&frontend);
    assert_eq!(got.len(), 2, "frontend + adblock only: {got:?}");
    assert!(got[0].ends_with("frontend"));
    assert!(got[1].ends_with("extensions/adblock"));

    // no sibling tree at all: just the frontend, and no panic
    let solo = dir.path().join("alone/frontend");
    std::fs::create_dir_all(&solo).unwrap();
    assert_eq!(
        mudrad::daemon::shipped_extensions(&solo),
        vec![solo.display().to_string()]
    );
}

#[test]
fn a_hook_listing_shows_what_the_script_actually_listens_to() {
    // A management surface that prints the `matches` column lies about every
    // userscript: the metadata block overrides it. `scope` / `run_at` are the
    // effective values the daemon must serve.
    use mudra_store::Hook;
    use mudrad::daemon::ScriptMeta;

    let legacy = Hook {
        name: "old".into(),
        matches: "infoq.com, qbit".into(),
        code: "kill();".into(),
        enabled: 1,
        updated_at: 0,
    };
    let m = ScriptMeta::parse(&legacy);
    assert_eq!(m.scope(), "infoq.com, qbit");
    assert_eq!(m.run_at_name(), "document-start");

    let scripted = Hook {
        name: "column".into(),
        matches: "ignored.example".into(),
        code: "// ==UserScript==\n// @match *://*.example.com/*\n// @run-at document-idle\n// ==/UserScript==\n1;".into(),
        enabled: 1,
        updated_at: 0,
    };
    let m = ScriptMeta::parse(&scripted);
    assert_eq!(
        m.scope(),
        "*://*.example.com/*",
        "the block wins over the column"
    );
    assert_eq!(m.run_at_name(), "document-idle");

    let everywhere = ScriptMeta::parse(&Hook {
        matches: String::new(),
        ..legacy.clone()
    });
    assert_eq!(everywhere.scope(), "*");
}

#[test]
fn ad_rules_merge_managed_first_then_the_file_deduplicated() {
    // `/adblock` answers one list from two homes: the store collection a person
    // edits through verbs, and the hand-written file NixOS can own. Managed
    // wins on order (it is the list with ids and notes behind it), duplicates
    // collapse, blanks never reach the extension.
    let merged = mudrad::daemon::merge_ad_rules(
        vec!["||a.example^".into(), "||shared.example^".into()],
        vec![
            "||shared.example^".into(),
            "  ||b.example^  ".into(),
            String::new(),
        ],
    );
    assert_eq!(
        merged,
        vec!["||a.example^", "||shared.example^", "||b.example^"]
    );
    assert!(mudrad::daemon::merge_ad_rules(Vec::new(), Vec::new()).is_empty());
}
