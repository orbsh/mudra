//! Which targets are not pages of the reading session.
//!
//! Chromium's own surfaces (settings, version, devtools) and extension UIs
//! (Bitwarden's popup is a `chrome-extension://…` page, opened as a window of
//! its own) are windows the operator can see, but they are not reading
//! material: they have no place in the page tree, the session resume, or the
//! `P` list. The built-in prefixes below cover the shapes Chromium produces on
//! its own; `pages { exclude "…" "…" }` in `config.kdl` adds site prefixes the
//! operator never wants in the list (a web-vault URL, say).
//!
//! Matching is a case-insensitive prefix on the URL. A prefix is a URL prefix,
//! not a host pattern: `https://vault.example` also hides
//! `https://vault.example.evil`, which is the accepted trade for a knob that
//! fits on one line.

use serde_json::Value;

/// Schemes Chromium uses for its own and extensions' pages. Always hidden:
/// they are browser furniture, and a session that restored them would pop
/// settings windows on every restart.
pub const BUILTINS: &[&str] = &[
    "chrome://",
    "chrome-extension://",
    "chrome-untrusted://",
    "devtools://",
    "about:",
];

/// The effective exclusion list: built-ins first, then `pages.exclude`.
pub fn exclusions(cfg: &Value) -> Vec<String> {
    let mut out: Vec<String> = BUILTINS.iter().map(|s| (*s).to_string()).collect();
    if let Some(list) = cfg
        .get("pages")
        .and_then(|p| p.get("exclude"))
        .and_then(Value::as_array)
    {
        for v in list {
            if let Some(s) = v.as_str() {
                let s = s.trim().to_ascii_lowercase();
                if !s.is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

/// Is `url` one of the built-in surfaces (no config needed)?
pub fn is_builtin(url: &str) -> bool {
    hidden_in(BUILTINS, url)
}

/// Is `url` hidden under an already-resolved exclusion list?
pub fn hidden_in<S: AsRef<str>>(exclude: &[S], url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    exclude.iter().any(|p| {
        let p = p.as_ref().trim().to_ascii_lowercase();
        !p.is_empty() && u.starts_with(&p)
    })
}

/// Is `url` hidden under `cfg` (built-ins + `pages.exclude`)?
pub fn is_hidden(cfg: &Value, url: &str) -> bool {
    let ex = exclusions(cfg);
    hidden_in(&ex, url)
}

/// The exclusion list as the daemon's watcher wants it: config layers read
/// per instance (three small files, once per watch session).
pub fn exclusions_from(default: &std::path::Path) -> Vec<String> {
    let user = crate::config::user_config_path()
        .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
    let local = crate::config::local_config_path()
        .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
    match crate::config::load(default, &user, &local) {
        Ok(cfg) => exclusions(&cfg),
        // a broken config must not blank the list: the built-ins still apply
        Err(_) => BUILTINS.iter().map(|s| (*s).to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_builtin, is_hidden};
    use serde_json::json;

    #[test]
    fn chromium_and_extension_surfaces_are_never_pages() {
        assert!(is_builtin("chrome://settings/"));
        assert!(is_builtin(
            "chrome-extension://nngceckbapebfimnlniiiahkandclblb/popup.html"
        ));
        assert!(is_builtin("devtools://devtools/bundled/inspector.html"));
        assert!(is_builtin("about:blank"));
        assert!(!is_builtin("https://example.com/"));
        assert!(!is_builtin("chromium.org"));
    }

    #[test]
    fn config_only_adds_prefixes_and_keeps_the_builtins() {
        let cfg =
            json!({"pages": {"exclude": ["https://vault.bitwarden.com", " chrome://settings "]}});
        assert!(is_hidden(&cfg, "https://vault.bitwarden.com/app"));
        assert!(is_hidden(&cfg, "chrome://settings/appearance"));
        assert!(!is_hidden(&cfg, "https://bitwarden.com/"));
        // matching is case-insensitive, like Chromium's URL scheme
        assert!(is_hidden(&cfg, "HTTPS://VAULT.BITWARDEN.COM/"));
    }

    #[test]
    fn an_empty_list_still_hides_the_builtins() {
        let cfg = json!({"pages": {"exclude": []}});
        assert!(is_hidden(&cfg, "chrome://version"));
        assert!(!is_hidden(&cfg, "https://example.com"));
    }
}
