//! The daemon assembly — port of `mudrad.py main()` + `_start_services`:
//! the flock singleton lock, the control HTTP server, the panel static
//! server, the WS endpoint (bare `NestStorage` intake + the delta push the
//! panel applies), and the instance-watcher scheduler.
//!
//! Lock discipline (the async+lock rule that shaped WatchSession): the
//! store mutex is held only for synchronous write bursts, never across
//! an await. Watchers await events unlocked, then step the session
//! inside a short lock; injections (CDP round trips) are awaited after
//! the lock is released. Verbs are fully synchronous by design, so the
//! per-verb lock never spans an await either.
//!
//! Blood lessons wired in:
//! - flock singleton: two mudrad daemons would double-sync pages and
//!   drift instance rows — refuse at startup, exit nonzero.
//! - session env: missing WAYLAND vars used to produce zombie chromium
//!   with stderr swallowed; `run` lists the gaps and refuses to start.
//! - never-ready: 12 attempts x 1s per instance (the Python budget),
//!   then mark_down and let the scheduler pick it up again later.
//! - CLOSE-WAIT pileup: panel ws mirrors the Python keepalive numbers
//!   (ping 15s / timeout 10s).

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, broadcast};

use crate::runtime::{PageStage, Runtime};
use tokio_tungstenite::tungstenite::Message;

use mudra_store::{MudraStore, TargetInfo};

use crate::cdp;
use crate::control::Controller;
use crate::spawn;
use crate::watch::WatchSession;

pub const CONTROL_PORT: u16 = 8899;
pub const PANEL_PORT: u16 = crate::control::PANEL_PORT;
pub const WS_PORT: u16 = PANEL_PORT + 1; // 9300, same layout as Python
/// The panel window's CDP port. Outside `free_port(9200, 200)` on purpose: that
/// range is where page windows pick theirs, and a freeze in the panel has to be
/// observable (see `runtime::Real::launch_panel`).
pub const PANEL_CDP_PORT: u16 = 9480;

/// Page-injection script (new-window interception): forwards window.open
/// and every left-click `<a href>` navigation to mudrad /open, so no
/// link escapes into a plain chromium window; same-page anchors jump in
/// place. Ported verbatim from mudrad.py `_INJECT_JS`.
pub const INJECT_JS: &str = r#"(() => {
  if (window.__mudraInjected) return; window.__mudraInjected = true;
  const CTX = "__CTX__";
  const EP = "http://127.0.0.1:8899/open";
  function openUrl(u) {
    if (!/^https?:/.test(u || "")) return;
    try { navigator.sendBeacon(EP, new Blob([JSON.stringify({url:u, ctx:CTX})], {type:"text/plain"})); } catch(e){}
  }
  const ow = window.open;
  window.open = function(u, n, f) {
    if (u && /^https?:/.test(u)) { openUrl(u); return null; }
    return ow.call(window, u, n, f);
  };
  document.addEventListener("click", function(e) {
    const a = e.target && e.target.closest ? e.target.closest("a") : null;
    if (!a || !a.href || !/^https?:/.test(a.href)) return;
    if (a.hash && a.pathname === location.pathname && a.search === location.search) return;
    e.preventDefault(); openUrl(a.href);
  }, true);
})();"#;

/// Shared daemon state: one store mutex (single-writer discipline), one
/// runtime, epoch fan-out, per-instance watcher bookkeeping.
pub struct Daemon {
    pub store: Arc<Mutex<MudraStore>>,
    pub rt: Arc<Mutex<crate::runtime::Real>>,
    /// One delta per write burst (ADR-console-delta-push). `broadcast`, not
    /// `watch`: a watch channel would coalesce two bursts and the second frame
    /// would drop the first burst's rows; a slow subscriber is told to resync.
    pub delta_tx: broadcast::Sender<crate::delta::Delta>,
    /// One message per console write, carrying ONLY the keys that changed:
    /// every open window holds a live config and applies the delta, so a colour
    /// edit costs one small frame per window instead of a full `/config` read in
    /// each. A window that was not open when the frame went by reads `/config`
    /// when it opens, which is the same values.
    pub cfg_tx: broadcast::Sender<Value>,
    /// `default { }` of config.kdl with `local.kdl` folded on top, parsed ONCE at
    /// start. This is the value a key falls back to when nobody overrode it, and
    /// the value a section's reset icon restores — a snapshot, not a re-read:
    /// "reset" has to mean the numbers this daemon is running with, not whatever
    /// the file says a minute later.
    pub cfg_floor: Value,
    /// Last published epoch: a fresh socket reads it for its hello frame, and
    /// publish suppresses a burst that did not move the number (a read).
    pub last_epoch: std::sync::atomic::AtomicU64,
    /// `pages.exclude`, resolved on demand and kept while the three config
    /// files are untouched: parsing them costs ~12 ms (measured), and every
    /// /ctx_pages and every delta asks. The key is the files' mtimes, so an
    /// edit lands on the next read without a restart.
    pub exclusion_cache: std::sync::Mutex<(Vec<Option<std::time::SystemTime>>, Vec<String>)>,
    /// instance_id -> watcher task's abort handle: never two watchers
    /// over one instance; a finished handle frees the slot for a retry.
    pub watched: Arc<Mutex<HashMap<u32, tokio::task::AbortHandle>>>,
    /// Live extension sessions — the dispatch end of the §4 intercept
    /// plane (see `host`).
    pub host: Arc<crate::host::Registry>,
    /// Where the instance profiles live (`<data>/profiles`), copied at boot so
    /// the paths that must compare store records against the machine — the
    /// teardown's liveness check, the boot adoption — do not queue on the
    /// runtime mutex behind a verb.
    pub profiles_dir: std::path::PathBuf,
    pub frontend_dir: std::path::PathBuf,
    /// Page thumbnails (`<data>/thumbs/<page id>.webp`), captured once a page
    /// is ready and served under `/thumbs/` by the static server.
    pub thumbs_dir: std::path::PathBuf,
    /// Static root: the trunk build output (crates/mudra-panel/dist).
    /// R2 slice 2 switch: the served panel is the wasm bundle — the
    /// hyperscript tree it replaces is deleted in the same slice.
    pub panel_root: std::path::PathBuf,

    /// repo-shipped default `config.kdl` (Python DEFAULT_PATH == repo
    /// root == the home dir the NixOS install symlinks into the tree)
    pub config_default: std::path::PathBuf,
    /// Serve()-returned NestStorage: Send + Sync by construction
    /// (okm WS-CHANNEL); the WS adapter calls `apply` on shared handles.
    pub nest: Arc<okm_core::NestStorage<okm_core::FjallStore>>,
    /// `/open` -> watcher hand-off for the page tree's parent links: a window
    /// mudrad spawns carries no CDP openerId, so the sender's page travels
    /// through here. In memory only — a lost entry costs one flat row.
    pub pending_parent: std::sync::Arc<std::sync::Mutex<Vec<crate::watch::PendingParent>>>,
    /// `/reopen`'s click -> the row it must revive (the watcher takes it when
    /// the target for that url arrives).
    pub pending_revive: std::sync::Arc<std::sync::Mutex<Vec<crate::watch::PendingRevive>>>,
    /// `/collect`'s rows: the verb writes the row, and a capture task reads the
    /// page afterwards. A queue (not a spawn inside the verb) because a verb
    /// holds the store lock and must not wait on a browser.
    pub pending_collect: std::sync::Arc<std::sync::Mutex<Vec<crate::control::CollectJob>>>,
}

impl Daemon {
    /// The URL exclusion list (`pages.rs`), parsed once per config state.
    /// A stat per layer decides whether the cached list still holds.
    pub(crate) fn exclusions(&self) -> Vec<String> {
        fn stamp(p: &std::path::Path) -> Option<std::time::SystemTime> {
            std::fs::metadata(p).and_then(|m| m.modified()).ok()
        }
        let user = crate::config::user_config_path();
        let local = crate::config::local_config_path();
        let stamps: Vec<Option<std::time::SystemTime>> = vec![
            stamp(&self.config_default),
            user.as_deref().and_then(stamp),
            local.as_deref().and_then(stamp),
        ];
        let mut cache = self
            .exclusion_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.0 == stamps {
            return cache.1.clone();
        }
        let list = crate::pages::exclusions_from(&self.config_default);
        *cache = (stamps, list.clone());
        list
    }

    /// Thumbnail geometry — `None` when `ui.thumbnails` is off (no capture, no
    /// files: the switch gates the work, not just the hover). Read off the same
    /// floor `/config` answers from, so the console and the capture walk cannot
    /// disagree about whether previews are on.
    pub(crate) fn thumb_size(&self) -> Option<(f64, u8)> {
        let c = &self.cfg_floor;
        c["thumbnails"].as_bool().unwrap_or(false).then(|| {
            let width = c["thumbWidth"].as_f64().unwrap_or(420.0).clamp(80.0, 2000.0);
            let quality = c["thumbQuality"].as_u64().unwrap_or(72).min(100) as u8;
            (width, quality)
        })
    }

    /// Shape and push what one write burst touched. Called by the sites that
    /// hold the store guard — once per burst, never per read: an unchanged
    /// epoch means nothing happened, so nothing is said.
    pub(crate) fn publish_store(&self, store: &mut MudraStore) {
        let Ok(epoch) = store.epoch() else { return };
        if self
            .last_epoch
            .swap(epoch, std::sync::atomic::Ordering::Relaxed)
            == epoch
        {
            return;
        }
        match crate::delta::build(store, &self.exclusions()) {
            Ok(d) => {
                // no subscribers is not an error: the panel may be closed
                let _ = self.delta_tx.send(d);
            }
            Err(e) => eprintln!("[mudrad] delta build failed: {e}"),
        }
    }
}

/// The singleton lock (port of `_acquire_lock`): an exclusive, non-blocking
/// lock on `<home>/mudrad.lock`; the returned handle keeps it for the process
/// lifetime (dropping it releases the lock). `flock` on Linux, `LockFileEx` on
/// Windows — behind `os::Os::lock_singleton`.
pub fn acquire_lock(dir: &std::path::Path) -> Result<std::fs::File, String> {
    crate::os::platform().lock_singleton(dir)
}

/// Boot check before ANY spawn: the Wayland session env. Missing vars
/// spawned zombie chromium with stderr swallowed; surface them at boot.
pub fn startup_env_gaps() -> Vec<&'static str> {
    crate::os::platform().session_env_gaps()
}

// ================= control HTTP server =================

pub async fn serve_control(d: Arc<Daemon>) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", CONTROL_PORT)).await?;
    eprintln!("[mudrad] intercept server http://127.0.0.1:{CONTROL_PORT}");
    loop {
        let (sock, _) = listener.accept().await?;
        let d = Arc::clone(&d);
        tokio::spawn(async move {
            let _ = handle_control_conn(sock, d).await;
        });
    }
}

async fn handle_control_conn(mut sock: TcpStream, d: Arc<Daemon>) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find_sub(&buf, b"\r\n\r\n") {
            break pos;
        }
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            return Ok(()); // hung up mid-request
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 64 * 1024 {
            return http_response(&mut sock, 431, b"oversized header", "text/plain").await;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
    let method = head.split_whitespace().next().unwrap_or("").to_string();
    let path = head
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
        .unwrap_or_default();
    let want = buf[head_end + 4..].to_vec();
    let content_length = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
        })
        .unwrap_or(0);
    let mut body = want;
    let mut sock = sock;
    while body.len() < content_length {
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    if path == "/config" && method == "get" {
        let user = crate::config::user_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        // the machine layer matters most here: a keymap that belongs to this
        // box is written in local.kdl, and this response is where the
        // extension picks it up (a layer left out means the keys vanish, since
        // syncConfig drops what the file stops declaring).
        let local = crate::config::local_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        let overrides = {
            let store = d.store.lock().await;
            store
                .settings_all()
                .unwrap_or_default()
                .into_iter()
                .map(|(_, r)| (r.key, r.value))
                .collect::<Vec<_>>()
        };
        let (status, payload) = config_response(&d.config_default, &user, &local, &overrides);
        return http_response(&mut sock, status, payload.as_bytes(), "application/json").await;
    }
    if method == "get" && path == "/adblock" {
        // Two sources, one answer: the managed rules (ns 10, edited through
        // /adblock_set) and the hand-written list in `<config>/adblock.txt`
        // (NixOS can own that one). Managed first, file second, deduplicated —
        // a filter in both places is one rule.
        //
        // A browser-fetchable read beside /config, so it sits outside the
        // POST-only verb surface; the store lock is held only for the read.
        let managed = {
            let store = d.store.lock().await;
            store.ad_rules_enabled().unwrap_or_default()
        };
        let rules = merge_ad_rules(managed, crate::config::adblock_filters());
        let payload = json!({ "ok": true, "rules": rules });
        return http_response(
            &mut sock,
            200,
            payload.to_string().as_bytes(),
            "application/json",
        )
        .await;
    }
    if method == "options" {
        // CORS preflight for the wasm panel: :9299 pages POST JSON to
        // :8899, and `Content-Type: application/json` is not a simple
        // request — the browser probes with OPTIONS first. The Python
        // panel never hit this (its writes rode the same-origin WS op
        // channel; the extension's fetch is exempt from CORS), so this
        // is the wasm panel's own new surface. 204 + the headers the
        // real POST already answers with (ACAO:*), plus the method and
        // header grants the probe checks.
        let head = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\n\
                    Access-Control-Allow-Methods: POST, GET, OPTIONS\r\n\
                    Access-Control-Allow-Headers: Content-Type\r\n\
                    Access-Control-Max-Age: 86400\r\nConnection: close\r\n\r\n";
        sock.write_all(head.as_bytes()).await?;
        return sock.flush().await;
    }
    if method != "post" {
        return http_response(
            &mut sock,
            404,
            br#"{"ok":false,"err":"not found"}"#,
            "application/json",
        )
        .await;
    }

    let req: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    // §4 intercept plane, on the human/CLI surface only. Deliberately NOT
    // inside run_verb: a guest's own `host:invoke` routes through run_verb
    // too, and gating that would let a verdict wait on the very session
    // carrying it out (self-deadlock).
    let (req, blocked) = crate::host::intercept(&d, &path, req).await;
    if let Some(reply) = blocked {
        return http_response(
            &mut sock,
            200,
            reply.to_string().as_bytes(),
            "application/json",
        )
        .await;
    }
    // The ask face is not a Controller verb: it holds no store lock, it WRITES to
    // one (the event row) and then waits on a guest, for up to the ask budget.
    // Running it inside run_verb would park the store mutex for that whole wait.
    if path == "/fill_password" {
        let (status, payload) = match crate::host::fill_password(&d, &req).await {
            Ok(mut out) => {
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("ok".into(), json!(true));
                }
                (200, out)
            }
            Err(err) => {
                eprintln!("[mudrad] fill_password: {err}");
                (400, json!({ "ok": false, "err": err }))
            }
        };
        return http_response(
            &mut sock,
            status,
            payload.to_string().as_bytes(),
            "application/json",
        )
        .await;
    }
    let outcome = run_verb(&d, &path, req).await;
    let (status, payload) = match outcome {
        Ok(mut out) => {
            // Python's {"ok": True, **out}: merge the verb map at top level
            if let Some(obj) = out.as_object_mut() {
                obj.insert("ok".into(), json!(true));
            }
            (200, out)
        }
        Err(err) => {
            eprintln!("[mudrad] ctl err: {err}");
            (400, json!({"ok": false, "err": err}))
        }
    };
    http_response(
        &mut sock,
        status,
        payload.to_string().as_bytes(),
        "application/json",
    )
    .await
}

/// One verb against the shared store + runtime. Verbs are synchronous,
/// so the lock never spans an await (it's only taken for the call).
pub(crate) async fn run_verb(d: &Arc<Daemon>, path: &str, req: Value) -> Result<Value, String> {
    let mut store = d.store.lock().await;
    let mut rt = d.rt.lock().await;
    let mut pending = d.pending_parent.lock().unwrap_or_else(|e| e.into_inner());
    let mut revive = d.pending_revive.lock().unwrap_or_else(|e| e.into_inner());
    let mut collect = d.pending_collect.lock().unwrap_or_else(|e| e.into_inner());
    let out = {
        // Launch-only settings come from the config files, re-read here so an
        // edit takes effect on the next window without a daemon restart
        // (three small files; the verbs are human-paced).
        let proxy = crate::config::browser_proxy(&d.config_default);
        // `<data>/extensions/<name>` is where extensions mudra ships are copied
        // to; resolved per verb so installing one needs no restart.
        let vault_dir = rt.profiles_dir.parent().and_then(first_extension_dir);
        // resolved once per config state, not per row and not per read
        let excluded = d.exclusions();
        // The two config layers beside the repo default: export rules fold all
        // three, the same way `/config` does.
        let user = crate::config::user_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        let local = crate::config::local_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        // store derefs by coercion (concrete field type); rt is generic,
        // so the explicit deref is required there.
        let mut c = Controller {
            store: &mut store,
            rt: &mut *rt,
            pending: &mut pending,
            revive: &mut revive,
            collect: &mut collect,
            vault_dir,
            proxy,
            config_default: &d.config_default,
            config_user: &user,
            config_local: &local,
            excluded,
            cfg_floor: &d.cfg_floor,
            cfg_tx: &d.cfg_tx,
        };
        c.handle(path, &req)
    };
    if out.is_ok() {
        // the store is the epoch authority: publish whatever the verb (or its
        // runtime side effects) may have bumped. A read moves no epoch, so
        // this says nothing — no frame for a pull.
        d.publish_store(&mut store);
    }
    // A collected page needs a look (title, picture) in a browser the reader
    // never sees. Taken off the verb's thread here, after the lock is gone.
    let jobs: Vec<crate::control::CollectJob> = collect.drain(..).collect();
    drop(collect);
    for job in jobs {
        let d = Arc::clone(d);
        tokio::spawn(async move { capture_collected(d, job).await });
    }
    out
}

/// The two ad-rule sources as one list: managed first, then whatever the file
/// says, first occurrence wins. Dedup on the string, because a filter repeated
/// across the two homes is one rule — and because the extension turns the list
/// into rule ids by position, two copies would be two rules with one meaning.
pub fn merge_ad_rules(managed: Vec<String>, from_file: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(managed.len() + from_file.len());
    for f in managed.into_iter().chain(from_file) {
        let f = f.trim().to_string();
        if !f.is_empty() && !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// The extension roots every window loads: `frontend/` (the keyboard extension)
/// and then any sibling `extensions/<name>/` that carries a manifest.json —
/// adblock, and whatever is added next. Siblings are resolved through the
/// canonical path so a symlinked deploy (`~/.config/mudra` → the repo) still
/// finds them. Sorted, because `--load-extension` order decides extension ids.
pub fn shipped_extensions(frontend: &std::path::Path) -> Vec<String> {
    let mut out = vec![frontend.display().to_string()];
    let root = frontend
        .canonicalize()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let Some(root) = root else { return out };
    let mut extra: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("extensions"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
                .collect()
        })
        .unwrap_or_default();
    extra.sort();
    out.extend(extra.iter().map(|p| p.display().to_string()));
    out
}

/// The extension `mudra vault` reaches: the first directory under
/// `<data>/extensions/`, sorted so that "first" stays put between calls.
/// Chromium's own `Default/Extensions/<id>/<version>/` tree is deliberately not
/// searched — those ids are not `--load-extension` sources, and a window here
/// never loads from it.
fn first_extension_dir(data: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(data.join("extensions"))
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

async fn http_response(
    sock: &mut TcpStream,
    status: u16,
    body: &[u8],
    ctype: &str,
) -> std::io::Result<()> {
    http_response_extra(sock, status, body, ctype, "").await
}

async fn http_response_extra(
    sock: &mut TcpStream,
    status: u16,
    body: &[u8],
    ctype: &str,
    extra: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body).await?;
    sock.flush().await
}

/// Where the repo-shipped default `config.kdl` lives: beside the
/// `frontend/` directory the daemon already resolves. The NixOS install
/// points `MUDRA_FRONTEND_DIR` into the config dir
/// (`~/.config/mudra`, a developMode symlink into the repo tree), so the
/// default layer follows it to `~/.config/mudra/config.kdl`.
/// `MUDRA_HOME` is the runtime data dir (store, profiles, lock) and never
/// ships a config — deriving from it looked for a file that cannot exist,
/// which is how the deployed daemon ended up with `GET /config` failing
/// and the extension gate refusing every extension. Without the env var
/// `frontend` is `MUDRA_HOME/frontend`, so the derivation degrades to the
/// Python-era `<home>/config.kdl`; a path with no parent (`/`) also falls
/// back there.
pub fn config_default_path(
    frontend_dir: &std::path::Path,
    home: &std::path::Path,
) -> std::path::PathBuf {
    frontend_dir
        .parent()
        .map(|p| p.join("config.kdl"))
        .unwrap_or_else(|| home.join("config.kdl"))
}

/// The GET /config response: (status, json body). Two layers re-read
/// per request (Python parity: a config.kdl edit needs only a
/// panel/extension reload, not a daemon restart). A broken file is a
/// 500 with the error surfaced — never a silently empty config
/// (Python's `config: {e}` shape; the extension's syncConfig keeps its
/// chrome.storage values on any failure).
pub fn config_response(
    default_path: &std::path::Path,
    user_path: &std::path::Path,
    local_path: &std::path::Path,
    overrides: &[(String, String)],
) -> (u16, String) {
    match crate::config::load(default_path, user_path, local_path) {
        Ok(mut cfg) => {
            // The store's settings ride on top of the file layers: the file is
            // what NixOS owns, the override is what a person changed from the
            // console. A key the file does not mention can still be overridden —
            // that is how a built-in default gets tuned without editing NixOS.
            crate::config::apply_overrides(&mut cfg, overrides);
            // Launch-only settings are file settings mudrad reads itself; the
            // extension must not store them as bar keys.
            if let Some(map) = cfg.as_object_mut() {
                for key in crate::config::LAUNCH_ONLY_KEYS {
                    map.remove(*key);
                }
            }
            (200, json!({"ok": true, "config": cfg}).to_string())
        }
        Err(e) => (
            500,
            json!({"ok": false, "err": format!("config: {e}")}).to_string(),
        ),
    }
}

// ================= panel static server =================

/// Route a request path under the wasm dist root. R2 slice 2 switch:
/// the panel is the trunk build (`crates/mudra-panel/dist`), served
/// flat — the old `/shared/*` → frontend remap died with the
/// hyperscript tree (the wasm bundle is self-contained; the extension
/// loads its shared libs over chrome-extension://, never HTTP).
///
/// Traversal denial: any `..` component is rejected outright
/// (canonicalize would chase symlinks out of the served tree).
/// Pure function so the routing contract has regression coverage
/// without binding port 9299 (the flock singleton would collide with
/// a live daemon).
pub fn resolve_static_path(panel_root: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    if path.contains("..") {
        return None;
    }
    let rel = if path == "/" || path.is_empty() {
        "index.html"
    } else {
        path.trim_start_matches('/')
    };
    Some(panel_root.join(rel))
}

pub async fn serve_panel_static(d: Arc<Daemon>) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", PANEL_PORT)).await?;
    eprintln!("[mudrad] panel static http://127.0.0.1:{PANEL_PORT}");
    loop {
        let (mut sock, _) = listener.accept().await?;
        let panel = d.panel_root.clone();
        let thumbs = d.thumbs_dir.clone();
        tokio::spawn(async move {
            let _ = handle_static_conn(&mut sock, &panel, &thumbs).await;
        });
    }
}

/// `/thumbs/<file>` -> the thumbnails dir; everything else is the panel build.
/// Same traversal rule as the panel root: a `..` component is refused outright.
pub fn resolve_thumbs_path(thumbs_root: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let rel = path.strip_prefix("/thumbs/")?;
    if rel.is_empty() || rel.contains("..") {
        return None;
    }
    Some(thumbs_root.join(rel))
}

async fn handle_static_conn(
    sock: &mut TcpStream,
    panel_root: &std::path::Path,
    thumbs_root: &std::path::Path,
) -> std::io::Result<()> {
    let mut buf = [0u8; 4096];
    let n = sock.read(&mut buf).await.unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]).to_string();
    let path = head
        .split_whitespace()
        .nth(1)
        .map(|p| p.split('?').next().unwrap_or(p).to_string())
        .unwrap_or_else(|| "/".into());

    let Some(rel) = resolve_thumbs_path(thumbs_root, &path)
        .or_else(|| resolve_static_path(panel_root, &path))
    else {
        return http_response(sock, 404, b"not found", "text/plain").await;
    };
    match tokio::fs::read(&rel).await {
        Ok(bytes) => {
            let ctype = match rel.extension().and_then(|e| e.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css",
                Some("json") => "application/json",
                Some("wasm") => "application/wasm", // browsers refuse any other mime for instantiation
                Some("png") => "image/png",
                Some("webp") => "image/webp",
                Some("svg") => "image/svg+xml",
                _ => "application/octet-stream",
            };
            // The bundle's file names carry no hash, so a browser that caches
            // `mudra-panel_bg.wasm` keeps running the panel it saw first, long after the
            // daemon was rebuilt. `no-cache` costs one revalidation per file.
            http_response_extra(sock, 200, &bytes, ctype, "Cache-Control: no-cache\r\n").await
        }
        Err(_) => http_response(sock, 404, b"not found", "text/plain").await,
    }
}

// ================= panel WS: bare NestStorage frames + epoch hints =================

pub async fn serve_panel_ws(d: Arc<Daemon>) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", WS_PORT)).await?;
    eprintln!("[mudrad] panel ws ws://127.0.0.1:{WS_PORT} (frames: bare NestStorage intake)");
    loop {
        let (sock, _) = listener.accept().await?;
        let d = Arc::clone(&d);
        tokio::spawn(async move { handle_ws_conn(sock, d).await });
    }
}

/// One text frame in, one JSON out: `{"id":N,"verb":"/x","args":{…}}` is a
/// verb request, and the answer is the very payload the HTTP surface would
/// have written (plus `id`), so both transports share one shape and the
/// panel's decoders never learn which one answered.
///
/// `None` = not a request (no `id`): the frame is ignored, which keeps a
/// future non-request text frame from being mistaken for a verb.
async fn ws_answer(d: &Arc<Daemon>, text: &str) -> Option<String> {
    let req: Value = serde_json::from_str(text).ok()?;
    let id = req.get("id").and_then(Value::as_u64)?;
    let verb = req.get("verb").and_then(Value::as_str).unwrap_or_default();
    let args = req.get("args").cloned().unwrap_or(Value::Null);
    let mut body = if verb == "/config" {
        // a plain read beside the verb table (it takes no store lock): answered
        // here so a panel never needs a second transport for its two ui keys
        let user = crate::config::user_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        let local = crate::config::local_config_path()
            .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
        let overrides = {
            let store = d.store.lock().await;
            store
                .settings_all()
                .unwrap_or_default()
                .into_iter()
                .map(|(_, r)| (r.key, r.value))
                .collect::<Vec<_>>()
        };
        let (status, payload) = config_response(&d.config_default, &user, &local, &overrides);
        serde_json::from_str::<Value>(&payload).unwrap_or_else(|_| json!({ "ok": status == 200 }))
    } else {
        // the intercept plane runs here too: a host rule that blocks a verb
        // must block it whichever transport asked
        let (args, blocked) = crate::host::intercept(d, verb, args).await;
        match blocked {
            Some(reply) => reply,
            None => match run_verb(d, verb, args).await {
                Ok(mut out) => {
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert("ok".into(), json!(true));
                    }
                    out
                }
                Err(err) => {
                    eprintln!("[mudrad] ws err: {err}");
                    json!({ "ok": false, "err": err })
                }
            },
        }
    };
    match body.as_object_mut() {
        Some(obj) => {
            obj.insert("id".into(), json!(id));
            Some(body.to_string())
        }
        // a verb that answers a bare array still pairs its request
        None => Some(json!({ "id": id, "ok": true, "result": body }).to_string()),
    }
}

async fn handle_ws_conn(sock: TcpStream, d: Arc<Daemon>) {
    let Ok(ws) = tokio_tungstenite::accept_async(sock).await else {
        return;
    };
    let (mut sink, mut stream) = ws.split();
    // keepalive mirrors the Python server (ping 15s / timeout 10s) —
    // dead peers get reaped instead of piling CLOSE-WAIT
    let mut ping = tokio::time::interval(std::time::Duration::from_secs(15));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Subscribe BEFORE the hello so no burst can fall between the two: a
    // panel that has the hello epoch and a later frame can order them.
    let mut delta_rx = d.delta_tx.subscribe();
    // Config pushes ride the same socket as deltas: a console write moves a few
    // keys, and every window holding a live config applies them and repaints. The
    // frame is `{"config":{key: value|null}}` — no `epoch`, so the delta branch
    // below never mistakes it for a change to the page tree.
    let mut cfg_rx = d.cfg_tx.subscribe();
    let hello = json!({"epoch": d.last_epoch.load(std::sync::atomic::Ordering::Relaxed)});
    if sink
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            msg = stream.next() => {
                let Some(Ok(m)) = msg else { break };
                match m {
                    Message::Binary(bytes) => {
                        // transport-free intake: every decodable frame answers
                        // exactly once — a write's answer is the empty ack — so
                        // a client pairing answers by position stays aligned
                        // (okm ADR-0021 / WS-CHANNEL; None = undecodable only)
                        let resp = d.nest.apply(&bytes);
                        if let Some(resp) = resp
                            && sink.send(Message::Binary(resp.encode().into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    // A text frame in is a verb request (ADR-console-ws-rpc):
                    // same table, same payloads as HTTP, one socket.
                    Message::Text(t) => {
                        if let Some(answer) = ws_answer(&d, &t).await
                            && sink.send(Message::Text(answer.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            _ = ping.tick() => {
                if sink.send(Message::Ping("".into())).await.is_err() {
                    break; // dead peer
                }
            }
            frame = delta_rx.recv() => {
                match frame {
                    Ok(delta) => {
                        if sink.send(Message::Text(delta.to_json().to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    // A slow consumer missed frames it can never reconstruct:
                    // say so, and the panel re-pulls both shaped reads.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let epoch = d.last_epoch.load(std::sync::atomic::Ordering::Relaxed);
                        let frame = json!({"epoch": epoch, "resync": true});
                        if sink.send(Message::Text(frame.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            push = cfg_rx.recv() => {
                // The instruction carries only the keys a write moved, so a
                // window applies them to the config it already holds and repaints;
                // nothing re-reads a whole config for one colour.
                if let Ok(frame) = push
                    && sink.send(Message::Text(frame.to_string().into())).await.is_err()
                {
                    break;
                }
            }
        }
    }
}

// ================= watcher scheduler =================

/// One instance's watcher (port of `_watch`): retry-connect, baseline
/// snapshot (await only), short-locked write burst, then the event loop
/// — await unlocked, step locked. Stream end = teardown.
pub async fn watch_instance(d: Arc<Daemon>, instance_id: u32, port: u16, ctx: String) {
    let conn = match crate::watch::connect_ready(port, 12, std::time::Duration::from_secs(1)).await
    {
        Some(c) => Arc::new(c),
        None => {
            eprintln!("[mudrad] instance {instance_id} never ready on :{port}; marking down");
            teardown(&d, instance_id).await;
            return;
        }
    };

    let mut session = WatchSession::new(instance_id, port, &ctx);
    // Which URLs are not pages: built-ins plus `pages.exclude`, read once per
    // session (the files are small; a config edit lands on the next instance).
    session.hide = crate::pages::exclusions_from(&d.config_default);
    // /open's hand-offs: the only source of parent links for windows mudrad
    // spawns itself (CDP gives those no openerId)
    session.pending = Some(std::sync::Arc::clone(&d.pending_parent));
    session.revive = Some(std::sync::Arc::clone(&d.pending_revive));
    let infos: Vec<TargetInfo> = match session.start(&conn).await {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[watcher] {ctx}: baseline failed: {e}");
            teardown(&d, instance_id).await;
            return;
        }
    };
    // the baseline is the door hidden targets would otherwise slip through
    let infos: Vec<TargetInfo> = infos
        .into_iter()
        .filter(|t| !crate::pages::hidden_in(&session.hide, &t.url))
        .collect();
    // injection is a CDP round trip: awaited OUTSIDE the store lock. A hook
    // read that fails is reported and the injection goes on without the
    // hook sources — the durable arming path (`inject_pages` per new
    // document) re-reads them, so this is not a permanent loss.
    let hooks = match hook_sources(&d).await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[watcher] {ctx}: hook read failed: {e} (injecting without hooks)");
            Vec::new()
        }
    };
    inject_pages(port, &ctx, &infos, &hooks).await;
    let baseline = {
        let mut store = d.store.lock().await;
        let mut bumped: Option<u64> = None;
        let mut noop = |_p: u16, _t: &str, _c: &str| {}; // pages injected above
        let out = session.apply_baseline(&mut store, &infos, &mut noop, &mut |e| bumped = Some(e));
        if bumped.is_some() {
            d.publish_store(&mut store);
        }
        out
    };
    if let Err(e) = baseline {
        // the baseline is the watcher's first write: a refusal here means
        // the store, not the page, is the problem — end the session (the
        // scheduler retries the instance) instead of watching blind
        eprintln!("[watcher] {ctx}: baseline write failed: {e}");
        teardown(&d, instance_id).await;
        return;
    }

    // event loop: await outside the lock, apply inside. A 3 s tick polls the
    // debug port's /json beside the event stream, because chromium does NOT
    // emit `Target.targetInfoChanged` for a document title change: a live row
    // would otherwise keep the title it was created with (for a page that had
    // not loaded yet, that is the URL without its scheme — the panel showed a
    // link where the title belonged).
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(3));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await; // the first tick fires immediately; skip it (baseline ran)
    loop {
        // two wake-ups: the event stream, and the title poll
        enum Wake {
            Event(Option<Value>),
            Poll,
        }
        let ev = match tokio::select! {
            ev = conn.next_event() => Wake::Event(ev),
            _ = tick.tick() => Wake::Poll,
        } {
            Wake::Poll => {
                refresh_titles(&d, instance_id, port, &ctx, &session.hide).await;
                continue;
            }
            Wake::Event(Some(ev)) => ev,
            Wake::Event(None) => break, // stream end = instance gone
        };
        let (created, step) = {
            let mut store = d.store.lock().await;
            let mut injected = Vec::new();
            let mut bumped: Option<u64> = None;
            let mut inject = |_p: u16, t: &str, _c: &str| injected.push(t.to_string());
            let step = session.on_event(&mut store, &ev, &mut inject, &mut |e| bumped = Some(e));
            if bumped.is_some() {
                d.publish_store(&mut store);
            }
            (injected, step)
        };
        if let Err(e) = step {
            eprintln!("[watcher] {ctx}: event write failed: {e}");
            teardown(&d, instance_id).await;
            return;
        }
        if !created.is_empty() {
            // created pages get the interception script; resolve ws urls
            // through /json like the Python _inject_page does
            if let Ok(rows) = cdp::list_targets(port).await {
                let infos: Vec<TargetInfo> = rows
                    .iter()
                    .filter(|t| {
                        t.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| created.iter().any(|c| c == id))
                    })
                    .map(cdp::target_info_of)
                    .collect();
                // same best-effort hook read as the baseline injection:
                // reported, and the page injection still happens
                let hooks = match hook_sources(&d).await {
                    Ok(h) => h,
                    Err(e) => {
                        eprintln!(
                            "[watcher] {ctx}: hook read failed: {e} (injecting without hooks)"
                        );
                        Vec::new()
                    }
                };
                inject_pages(port, &ctx, &infos, &hooks).await;
            }
        }
    }
    teardown(&d, instance_id).await;
}

/// Poll one instance's `/json` and fold url/title changes into its rows.
///
/// Chromium never reports a document title: `Target.targetInfoChanged` fires for
/// navigations, not for `document.title = …`. Without this poll a live row keeps
/// the title it was created with — for a page whose document had not loaded yet,
/// Chromium's default, which is the URL without its scheme. That is the whole
/// reason the panel appeared to show "a link while running, the title when
/// closed": the title only arrived when some other event rewrote the row.
async fn refresh_titles(d: &Daemon, instance_id: u32, port: u16, ctx: &str, hide: &[String]) {
    let Ok(rows) = cdp::list_targets(port).await else {
        return; // the port is gone; the stream end is the authority on that
    };
    let infos: Vec<TargetInfo> = crate::watch::page_infos(&Value::Array(rows))
        .into_iter()
        .filter(|t| !crate::pages::hidden_in(hide, &t.url))
        .collect();
    if infos.is_empty() {
        return;
    }
    let mut store = d.store.lock().await;
    match store.refresh_targets(instance_id, &infos, crate::watch::now_ms()) {
        Ok(true) => d.publish_store(&mut store),
        Ok(false) => {}
        Err(e) => eprintln!("[watcher] {ctx}: title poll failed: {e}"),
    }
}

/// Stream-end/never-ready teardown under one short lock.
async fn teardown(d: &Daemon, instance_id: u32) {
    let mut store = d.store.lock().await;
    // A watcher can end while the browser is perfectly alive: a CDP hiccup, a
    // page that outlived its port's listener, a daemon restart racing the
    // handshake. Stamping the rows closed then loses a live session for good —
    // nothing re-reads them, and the console shows open pages as closed. The
    // browser's own profile lock is the answer; only its absence means gone.
    let owner = store
        .instances
        .get_row(&mudra_store::InstanceKey { id: instance_id })
        .ok()
        .flatten()
        .filter(|i| !i.profile.is_empty())
        .and_then(|i| crate::spawn::profile_owner(&d.profiles_dir.join(&i.profile)));
    if owner.is_some() {
        eprintln!(
            "[mudrad] instance {instance_id}: watcher ended but the browser still holds its profile; rows left open"
        );
        drop(store);
        d.watched.lock().await.remove(&instance_id);
        return;
    }
    let mut bumped: Option<u64> = None;
    if let Err(e) = WatchSession::teardown(&mut store, instance_id, &mut |e| bumped = Some(e)) {
        // nothing to undo: the instance is gone either way, and the next
        // scheduler round re-reads it. Logged, never hidden.
        eprintln!("[mudrad] teardown write for instance {instance_id} failed: {e}");
    }
    if bumped.is_some() {
        d.publish_store(&mut store);
    }
    d.watched.lock().await.remove(&instance_id);
}

/// Where a hook's code runs, in Greasemonkey's spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunAt {
    /// immediately — the document may not have a body yet (the default)
    Start,
    /// after the DOM exists (`@run-at document-end`)
    End,
    /// after everything loaded (`@run-at document-idle`)
    Idle,
}

/// What a hook says about itself. Two sources, one shape: the Greasemonkey
/// metadata block inside `code` wins where it speaks, and the ns 9 columns
/// (`matches`, `name`) are what is left when the script carries no block — the
/// pre-userscript rows keep working unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptMeta {
    pub name: String,
    /// `@match` / `@include` patterns, as written
    pub includes: Vec<String>,
    /// `@exclude` patterns, as written
    pub excludes: Vec<String>,
    pub run_at: RunAt,
}

impl ScriptMeta {
    /// Read `// ==UserScript== … // ==/UserScript==`. Unknown keys are ignored
    /// (a script written for Tampermonkey carries plenty), malformed lines are
    /// skipped: a metadata block is a header, not a program, and refusing the
    /// whole hook over one odd line would be the wrong trade.
    pub fn parse(h: &mudra_store::Hook) -> Self {
        let mut meta = ScriptMeta {
            name: h.name.clone(),
            includes: Vec::new(),
            excludes: Vec::new(),
            run_at: RunAt::Start,
        };
        let text = h.code.as_str();
        let Some(body) = text.split_once("==UserScript==").map(|(_, rest)| rest) else {
            // no block: the column is the list, comma-separated (empty = all)
            meta.includes = h
                .matches
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter(|s| *s != "@all")
                .map(str::to_string)
                .collect();
            return meta;
        };
        let body = body.split("==/UserScript==").next().unwrap_or(body);
        for line in body.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("//") else {
                continue;
            };
            let rest = rest.trim();
            let Some(rest) = rest.strip_prefix('@') else {
                continue;
            };
            let (key, value) = rest
                .split_once(char::is_whitespace)
                .map(|(k, v)| (k, v.trim()))
                .unwrap_or((rest, ""));
            match key {
                "name" => meta.name = value.to_string(),
                "match" | "include" => meta.includes.push(value.to_string()),
                "exclude" => meta.excludes.push(value.to_string()),
                "run-at" => {
                    meta.run_at = match value {
                        "document-end" => RunAt::End,
                        "document-idle" => RunAt::Idle,
                        _ => RunAt::Start,
                    }
                }
                _ => {}
            }
        }
        meta
    }

    /// What this hook actually listens to, for listings. The columns used to be
    /// printed straight, which made every script with a metadata block read as
    /// "*" while its `@match` said otherwise — the one lie a management surface
    /// cannot afford.
    pub fn scope(&self) -> String {
        if self.includes.is_empty() {
            "*".to_string()
        } else {
            self.includes.join(", ")
        }
    }

    pub fn run_at_name(&self) -> &'static str {
        match self.run_at {
            RunAt::Start => "document-start",
            RunAt::End => "document-end",
            RunAt::Idle => "document-idle",
        }
    }

    /// A `@match` pattern (Chrome's spelling) or a bare glob, as a JS regex
    /// source. `None` = not a pattern; the string is then tested as a URL
    /// substring, which is what every existing row means.
    pub fn pattern_regex(pattern: &str) -> Option<String> {
        if let Some((scheme, rest)) = pattern.split_once("://") {
            let scheme = match scheme {
                "*" => "https?",
                "http" => "http",
                "https" => "https",
                _ => return None,
            };
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = if host == "*" {
                "[^/]+".to_string()
            } else if let Some(suffix) = host.strip_prefix("*.") {
                format!("(?:[^/]+\\.)?{}", regex_escape(suffix))
            } else {
                regex_escape(host)
            };
            let path = glob_to_regex(&format!("/{path}"));
            return Some(format!("^{scheme}://{host}{path}$"));
        }
        // Tampermonkey's other spelling: /regex/
        if pattern.len() > 2 && pattern.starts_with('/') && pattern.ends_with('/') {
            return Some(pattern[1..pattern.len() - 1].to_string());
        }
        if pattern.contains('*') {
            return Some(format!("^{}$", glob_to_regex(pattern)));
        }
        None
    }
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Glob → regex source. `*` is the only metacharacter; everything else is
/// quoted, so a URL path never becomes an accidental character class.
fn glob_to_regex(glob: &str) -> String {
    let mut out = String::with_capacity(glob.len() + 8);
    for c in glob.chars() {
        match c {
            '*' => out.push_str(".*"),
            _ => {
                if "\\^$.|?+()[]{}".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
    out
}

/// The Greasemonkey surface a hook may use. Definitions live in the script's
/// own scope (passed in as arguments), so two hooks never see each other's
/// values, and `GM_setValue` is localStorage under a per-hook key — the page
/// cannot read what it is not told about, and the value survives reloads.
const GM_SHIM: &str = r#"(function(){var p="mudra.gm."+NAME+".";
return {set:function(k,v){try{localStorage.setItem(p+k,JSON.stringify(v))}catch(e){}},
get:function(k,d){try{var s=localStorage.getItem(p+k);return s===null?d:JSON.parse(s)}catch(e){return d}},
del:function(k){try{localStorage.removeItem(p+k)}catch(e){}},
css:function(c){var st=document.createElement("style");st.textContent=c;
(document.head||document.documentElement).appendChild(st);return st},
log:function(){try{console.log.apply(console,["[mudra:"+NAME+"]"].concat([].slice.call(arguments)))}catch(e){}}}})()"#;

/// One hook as an injectable source: its code wrapped in a URL guard, composed
/// by literal substitution — no `eval` / `new Function` (strict-site CSP
/// forbids dynamic code; the injected source itself is not subject to it). Each
/// hook ships as its OWN `addScriptToEvaluateOnNewDocument` source, so a parse
/// error takes that hook down alone instead of the page's whole injection.
///
/// The dialect is Greasemonkey's where it matters — `@match` / `@include` /
/// `@exclude` patterns, `@run-at`, and the `GM_*` names — because the scripts
/// people already have are written that way. Two deliberate differences:
/// `@require` is resolved by the CLI when the hook is stored (no synchronous
/// fetch in the page), and there is no `unsafeWindow`: the code runs in the
/// page's own world, so `window` IS the page.
pub fn hook_source(h: &mudra_store::Hook) -> String {
    let meta = ScriptMeta::parse(h);
    let name = Value::String(meta.name.clone()).to_string();

    // substring legs (a bare string, no wildcard) and regex legs (patterns)
    let mut subs: Vec<String> = Vec::new();
    let mut regexes: Vec<String> = Vec::new();
    for pat in &meta.includes {
        match ScriptMeta::pattern_regex(pat) {
            // `.test(u)`, not the object: a bare RegExp is truthy and would
            // match every page (found the same way — by executing it)
            Some(src) => regexes.push(format!("new RegExp({}).test(u)", Value::String(src))),
            None => subs.push(format!("u.indexOf({})>=0", Value::String(pat.clone()))),
        }
    }
    let mut ex_res: Vec<String> = Vec::new();
    let mut ex_subs: Vec<String> = Vec::new();
    for pat in &meta.excludes {
        match ScriptMeta::pattern_regex(pat) {
            Some(src) => ex_res.push(format!("new RegExp({}).test(u)", Value::String(src))),
            None => ex_subs.push(format!("u.indexOf({})>=0", Value::String(pat.clone()))),
        }
    }

    // Both lists are ORs. An empty side is the identity of "no opinion": for
    // includes that is `true` (every page), for excludes `false` (nothing
    // excluded). Writing the exclude side as an AND was the first cut and it
    // silently disabled every @exclude — `false && x` is false whatever x is,
    // so `!(…)` was always true. Caught by running the generated script, not by
    // reading it.
    let or_join = |v: Vec<String>, identity: &str| -> String {
        if v.is_empty() {
            identity.to_string()
        } else {
            v.join("||")
        }
    };
    let inc = if subs.is_empty() && regexes.is_empty() {
        "true".to_string()
    } else {
        format!(
            "({}||{})",
            or_join(subs, "false"),
            or_join(regexes, "false")
        )
    };
    let exc = format!(
        "({}||{})",
        or_join(ex_subs, "false"),
        or_join(ex_res, "false")
    );

    let run = match meta.run_at {
        RunAt::Start => "go()",
        RunAt::End => {
            "if(document.readyState===\"loading\"){document.addEventListener(\"DOMContentLoaded\",go)}else{go()}"
        }
        RunAt::Idle => {
            "if(document.readyState===\"complete\"){go()}else{window.addEventListener(\"load\",go)}"
        }
    };

    let shim = GM_SHIM;
    let code = h.code.as_str();
    format!(
        "(function(){{var u=location.href;\
         if(({inc})&&!({exc})){{\
         var __gm=(function(NAME){{return {shim}}})({name});\
         var go=function(){{try{{(function(GM_setValue,GM_getValue,GM_deleteValue,GM_addStyle,GM_log,GM_info){{{code}}}\
         ).call(window,__gm.set,__gm.get,__gm.del,__gm.css,__gm.log,{{script:{{name:{name}}}}});}}\
         catch(e){{console.warn(\"[mudra:hook] \"+{name},e)}}}};\
         {run}}}}})();"
    )
}

/// The composed sources for the currently enabled hooks. A short store
/// lock, no await held across it — callers are outside the lock (the
/// injection is a CDP round trip and must stay outside too).
pub async fn hook_sources(d: &Arc<Daemon>) -> Result<Vec<String>, String> {
    let store = d.store.lock().await;
    Ok(store
        .hooks_enabled()
        .map_err(|e| e.to_string())?
        .iter()
        .map(hook_source)
        .collect())
}

/// inject = per-page CDP round trip (awaited OUTSIDE the store lock):
/// resolve page ws urls via /json, arm the interception script for new
/// documents and run it into already-loaded pages. `hooks` are the
/// pre-composed [`hook_source`] strings for the enabled hooks — one extra
/// document script each (the light-weight rule path, no process).
pub async fn inject_pages(port: u16, ctx: &str, infos: &[TargetInfo], hooks: &[String]) {
    if infos.is_empty() {
        return;
    }
    let rows = match cdp::list_targets(port).await {
        Ok(r) => r,
        Err(_) => return, // instance vanished mid-sync; the loop ends soon
    };
    for t in infos {
        let Some(ws_url) = rows.iter().find_map(|r| {
            (r.get("id").and_then(Value::as_str) == Some(t.target_id.as_str())
                && r.get("type").and_then(Value::as_str) == Some("page"))
            .then(|| {
                r.get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .flatten()
        }) else {
            continue;
        };
        let Ok(conn) = cdp::CdpConn::connect(&ws_url).await else {
            continue;
        };
        let src = INJECT_JS.replace("__CTX__", ctx);
        let _ = conn
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": src.clone()}),
            )
            .await;
        let _ = conn
            .call("Runtime.evaluate", json!({"expression": src}))
            .await;
        for hs in hooks {
            let _ = conn
                .call(
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({"source": hs.clone()}),
                )
                .await;
            let _ = conn
                .call("Runtime.evaluate", json!({"expression": hs.clone()}))
                .await;
        }
    }
}

/// The scheduler loop (port of `run()`): every 2s, spawn watchers for
/// running, /proc-alive instances not already watched. The watcher owns
/// its teardown; a finished handle frees the slot for the next round.
/// Page thumbnails: one webp per open page, kept current while the page is
/// young.
///
/// Shape is the scheduler's — a 2s walk of the open rows — because the fact it
/// waits on ("this page has finished loading") has no event on our side: the
/// watcher reports targets, not their readystate.
///
/// The first picture is taken as soon as the load event has run, so a hover has
/// something the moment the reader can see the row. But `load` is not "this is
/// what the page looks like": hydration, a lazy image and a feed's first batch
/// all land after it. So the walk keeps asking for a while — the page's shape
/// (scroll height, text length, image count) against the shape the picture was
/// taken from — and takes another picture whenever a CALM page has changed,
/// overwriting the file. Playwright's screenshot path makes the same judgement
/// from inside (fonts in, a bounding box that stops moving); this is that
/// question asked from outside the page.
///
/// The watching is bounded on purpose: `WATCH` after the first picture, at most
/// `MAX_SHOTS` pictures, `MIN_GAP` between two of them. A live ticker never
/// calms down, so it is re-shot on the patience clock instead; a page that stays
/// still keeps its first picture and costs nothing.
///
/// The key is the page id, so a navigation overwrites the same file and a hover
/// never chases a moving name; a changed url restarts the watch. Which url a
/// file was taken from lives in memory: after a restart the first sight of each
/// open page re-captures it, which is cheap and leaves no stale picture.
/// Delete the pictures of pages that no longer exist. A closed page still has
/// its row — a delete empties it (tombstone) — so `deleted_at` is the only
/// question asked here; the file name is the page id and nothing else.
async fn reap_thumbs(d: &Arc<Daemon>) {
    let keep: std::collections::HashSet<u64> = {
        let store = d.store.lock().await;
        let Ok(keys) = mudra_store::all_keys(&store.pages) else {
            return;
        };
        let mut keep = std::collections::HashSet::new();
        for k in keys {
            if store
                .pages
                .get_row(&k)
                .ok()
                .flatten()
                .is_some_and(|p| p.deleted_at == 0)
            {
                keep.insert(k.id);
            }
        }
        keep
    };
    // A capture that died mid-way leaves its profile copy behind, and nothing
    // else in the daemon knows that directory exists. Anything in it older than
    // this is debris: a capture lives minutes, not the better part of an hour.
    if let Some(root) = d.thumbs_dir.parent().map(|p| p.join("capture-profile"))
        && let Ok(entries) = std::fs::read_dir(&root)
    {
        for e in entries.flatten() {
            let stale = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(600));
            if stale {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let Ok(dir) = std::fs::read_dir(&d.thumbs_dir) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".webp")) else {
            continue;
        };
        let Ok(id) = stem.parse::<u64>() else { continue };
        if keep.contains(&id) {
            continue;
        }
        if let Err(e) = std::fs::remove_file(entry.path()) {
            eprintln!("[mudrad] thumb reap {}: {e}", entry.path().display());
        }
    }
}

/// What the thumbnail walk knows about one page's picture.
struct Watch {
    url: String,
    /// The shape the picture in the file was taken from.
    shape: String,
    /// When the first picture was taken: the watch window runs from here.
    first: std::time::Instant,
    /// When the last picture was taken: `MIN_GAP` runs from here.
    last: std::time::Instant,
    shots: u8,
}

pub async fn thumbs(d: Arc<Daemon>) {
    /// How long after its first picture a page may still earn another one: long
    /// enough for hydration, a lazy image or a first batch of a feed, short
    /// enough that the walk does not sit on one page all afternoon.
    const WATCH: std::time::Duration = std::time::Duration::from_secs(45);
    /// A page that never calls itself settled (a live ticker) is still re-shot
    /// on a change after this long, instead of never.
    const SETTLE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(15);
    /// Least time between two pictures of the same page: a capture rasters the
    /// whole viewport, and a page that keeps changing would otherwise be shot
    /// on every tick.
    const MIN_GAP: std::time::Duration = std::time::Duration::from_secs(4);
    /// Pictures per page per url. Two are the point (loaded, then settled);
    /// the third is for a page that hydrates in two visible steps.
    const MAX_SHOTS: u8 = 3;

    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(2));
    let mut watches: HashMap<u64, Watch> = HashMap::new();
    let mut tick: u64 = 0;
    loop {
        ticker.tick().await;
        tick += 1;
        // A picture belongs to a page row. Closing a page keeps the row (the
        // reader may come back), so it keeps its picture; DELETING the row
        // leaves nothing to hover, so the file is debris. Reap once a minute —
        // the delete verb is not the only way a row can go, and a file whose
        // row is gone would sit there for the life of the store.
        if tick % 30 == 0 {
            reap_thumbs(&d).await;
        }
        let live: Vec<(u64, u16, String, String)> = {
            let store = d.store.lock().await;
            let Ok(pages) = store.live_pages() else { continue };
            let mut out = Vec::new();
            for (k, p) in pages {
                if p.closed_at != 0 || p.target_id.is_empty() {
                    continue;
                }
                let Ok(Some(inst)) = store
                    .instances
                    .get_row(&mudra_store::InstanceKey { id: p.instance_id })
                else {
                    continue;
                };
                if inst.running != 1 || inst.port == 0 {
                    continue;
                }
                out.push((k.id, inst.port as u16, p.target_id.clone(), p.url.clone()));
            }
            out
        };
        watches.retain(|id, _| live.iter().any(|(i, ..)| i == id));
        let Some((width, quality)) = d.thumb_size() else {
            continue;
        };
        for (id, port, target, url) in live {
            let now = std::time::Instant::now();
            // A picture of another url is a picture of another page: the watch
            // restarts from nothing.
            let prev = watches.get(&id).filter(|w| w.url == url);
            if let Some(w) = prev {
                if w.shots >= MAX_SHOTS || now.duration_since(w.first) > WATCH {
                    continue; // this page has had its pictures for this url
                }
            }
            let Some((stage, shape)) = ({
                let mut rt = d.rt.lock().await;
                rt.page_report(port, &target)
            }) else {
                continue; // target gone or the eval failed: ask again next tick
            };
            if stage == PageStage::Loading {
                continue; // no load event yet: a capture now is a blank window
            }
            // Shoot when there is no picture for this url yet, or when the page
            // has visibly changed since the one in the file AND it is calm
            // enough to be worth looking at (`Settled`), or — for a page that
            // never calms down — once the patience clock has run out.
            let changed = prev.is_some_and(|w| w.shape != shape);
            let shoot = match prev {
                None => true,
                Some(w) => {
                    changed
                        && now.duration_since(w.last) >= MIN_GAP
                        && (stage == PageStage::Settled
                            || now.duration_since(w.first) > SETTLE_PATIENCE)
                }
            };
            if !shoot {
                continue;
            }
            let shot = {
                let mut rt = d.rt.lock().await;
                rt.thumb(port, &target, width, quality).ok().flatten()
            };
            let Some(bytes) = shot else { continue };
            let file = d.thumbs_dir.join(format!("{id}.webp"));
            if let Err(e) = std::fs::write(&file, &bytes) {
                eprintln!("[mudrad] thumb write {}: {e}", file.display());
                continue;
            }
            watch_insert(&mut watches, id, url, shape, now);
        }
    }
}

/// Look at a page the reader collected from another application, then put the
/// browser away: a row with a title and a picture, and no window anywhere.
///
/// There are two ways to look, and the choice is not a preference. The picture
/// must be the page the reader would see — cookies and all — so the context's
/// own profile is the only one worth loading, and a profile belongs to one
/// browser at a time. When a window already holds it, the look happens as a
/// background TAB in that browser, created and closed over CDP, so nothing is
/// raised. When nothing holds it, a headless browser opens the page and is
/// killed after the shot.
/// One capture at a time. A headless browser announces its port in its
/// `user-data-dir` (`DevToolsActivePort`), and two captures into the same context
/// share that directory: the second overwrites the first's file, the loser then
/// talks to the winner's page and writes its title on the wrong row (measured:
/// three collects a second apart all came back titled `nope.invalid`).
static CAPTURE_ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn capture_collected(d: Arc<Daemon>, job: crate::control::CollectJob) {
    let _one = CAPTURE_ONE_AT_A_TIME.lock().await;
    /// A headless browser needs a moment to boot and list its target.
    const WAIT_TARGET: std::time::Duration = std::time::Duration::from_secs(15);
    /// The load event, then whatever the page does next.
    const WAIT_LOAD: std::time::Duration = std::time::Duration::from_secs(20);
    // A picture is a nicety; a browser that never answers is not worth a tab
    // that stays behind, so every wait below has a deadline.
    let profile = {
        let rt = d.rt.lock().await;
        rt.profile_dir(&job.ctx)
    };
    // The picture is taken in a browser nobody watches: headless, on the
    // context's own profile, so its cookies make the picture the page the
    // reader would see. A profile belongs to ONE browser, and the interesting
    // case is the one where the reader has a window open — then the headless
    // browser opens a reflinked COPY of the profile instead. The other way,
    // a tab in the running browser, is not a background open at all: in app
    // mode Chromium gives a new target a window of its own (measured,
    // `/json/new`: five windows became six), which is the window this must
    // never raise.
    let held = crate::spawn::profile_in_use(&profile);
    let mut scratch: Option<std::path::PathBuf> = None;
    let dir = if held {
        // A browser that is still starting has not written its files yet: wait
        // for its port so the copy is of a profile rather than of a directory
        // half formed.
        for _ in 0..12 {
            if crate::spawn::live_instance(&profile).is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let root = d
            .thumbs_dir
            .parent()
            .map(|p| p.join("capture-profile"))
            .unwrap_or_else(|| d.thumbs_dir.join("capture-profile"));
        let copy = root.join(job.page.to_string());
        if let Err(e) = copy_profile(&profile, &copy) {
            eprintln!("[mudrad] collect {}: {e}", job.page);
            return;
        }
        scratch = Some(copy.clone());
        copy
    } else {
        profile.clone()
    };
    let proxy = crate::config::browser_proxy(&d.config_default);
    // A `DevToolsActivePort` left by an earlier browser points at a port nobody
    // listens on any more; reading it is how a capture talks to the dead instead of
    // the living. The browser we are about to start writes its own.
    let _ = std::fs::remove_file(dir.join("DevToolsActivePort"));
    // The port is the browser's to pick and to announce: `--remote-debugging-port=0`
    // makes it write the real one into `DevToolsActivePort`. Choosing a number here
    // is a race — two captures can pick the same free port before either browser
    // binds it, and the loser then talks to the winner's page: it read the other
    // url's title and wrote it on this row (measured: two collects a second apart
    // both ended up called `nope.invalid`).
    let mut cmd = crate::spawn::build_headless_command(&job.url, &dir, Some(0), proxy.as_deref());
    let Ok(pid) = crate::spawn::spawn_detached(&mut cmd) else {
        return;
    };
    let port = {
        let file = dir.join("DevToolsActivePort");
        let deadline = std::time::Instant::now() + WAIT_TARGET;
        let mut found: Option<u16> = None;
        while std::time::Instant::now() < deadline && found.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            found = std::fs::read_to_string(&file).ok().and_then(|s| {
                s.lines()
                    .next()
                    .and_then(|l| l.trim().parse::<u16>().ok())
            });
        }
        match found {
            Some(p) => p,
            None => {
                let mut rt = d.rt.lock().await;
                let _ = rt.kill(pid);
                drop(rt);
                if let Some(s) = scratch {
                    let _ = std::fs::remove_dir_all(s);
                }
                eprintln!(
                    "[mudrad] collect {}: headless never announced a port",
                    job.page
                );
                return;
            }
        }
    };
    let target = {
        let deadline = std::time::Instant::now() + WAIT_TARGET;
        let mut found: Option<String> = None;
        while std::time::Instant::now() < deadline && found.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let rows = {
                let mut rt = d.rt.lock().await;
                rt.list_targets(port).ok()
            };
            found = rows.and_then(|rows| {
                let pages: Vec<&serde_json::Value> = rows
                    .iter()
                    .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
                    .collect();
                // the tab we asked for, not just the first one: a browser may open
                // an about:blank or an error page beside it
                let hit = pages
                    .iter()
                    .find(|t| t.get("url").and_then(|v| v.as_str()) == Some(job.url.as_str()))
                    .or_else(|| if pages.len() == 1 { pages.first() } else { None });
                hit.and_then(|t| t.get("id").and_then(|v| v.as_str()))
                    .map(str::to_string)
            });
        }
        let Some(t) = found else {
            let mut rt = d.rt.lock().await;
            let _ = rt.kill(pid);
            drop(rt);
            if let Some(s) = scratch {
                let _ = std::fs::remove_dir_all(s);
            }
            eprintln!("[mudrad] collect {}: headless never listed a page", job.page);
            return;
        };
        t
    };

    // The title the browser gave the page, and the shape of what is on it. The
    // target list calls a page by its URL until the document sets a title, so
    // the title is read AGAIN once the page has had a moment to load — a row
    // titled with its own address is a row nobody can scan.
    let read_title = |d: Arc<Daemon>, port: u16, target: String| async move {
        let rows = {
            let mut rt = d.rt.lock().await;
            rt.list_targets(port).ok()
        };
        rows.and_then(|rows| {
            rows.into_iter()
                .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(target.as_str()))
                .and_then(|r| r.get("title").and_then(|v| v.as_str()).map(str::to_string))
        })
        .unwrap_or_default()
    };
    let mut title = String::new();
    let mut shape = String::new();
    let deadline = std::time::Instant::now() + WAIT_LOAD;
    let mut loaded = false;
    while std::time::Instant::now() < deadline {
        let seen = {
            let mut rt = d.rt.lock().await;
            let t = rt
                .list_targets(port)
                .ok()
                .and_then(|rows| {
                    rows.into_iter().find(|r| {
                        r.get("id").and_then(|v| v.as_str()) == Some(target.as_str())
                    })
                })
                .and_then(|r| {
                    r.get("title")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let report = rt.page_report(port, &target);
            (t, report)
        };
        if !seen.0.is_empty() {
            title = seen.0;
        }
        match seen.1 {
            Some((crate::runtime::PageStage::Loading, _)) | None => {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            Some((_, s)) => {
                shape = s;
                loaded = true;
                break;
            }
        }
    }
    if loaded {
        let shot = match d.thumb_size() {
            Some((width, quality)) => {
                let mut rt = d.rt.lock().await;
                rt.thumb(port, &target, width, quality).ok().flatten()
            }
            None => None,
        };
        if let Some(bytes) = shot {
            let file = d.thumbs_dir.join(format!("{}.webp", job.page));
            if let Err(e) = std::fs::write(&file, &bytes) {
                eprintln!("[mudrad] collect {}: write {}: {e}", job.page, file.display());
            }
        }
    }
    if loaded {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let later = read_title(Arc::clone(&d), port, target.clone()).await;
        if !later.is_empty() && later != job.url {
            title = later;
        }
    }
    {
        let mut store = d.store.lock().await;
        if !title.is_empty() && title != job.url
            && let Err(e) = store.set_page_title(job.page, &title)
        {
            eprintln!("[mudrad] collect {}: title: {e}", job.page);
        }
        d.publish_store(&mut store);
    }
    let _ = shape;
    // Put the browser away — the process was ours, and so was the copy of the
    // profile it opened.
    {
        let mut rt = d.rt.lock().await;
        let _ = rt.kill(pid);
    }
    if let Some(s) = scratch {
        // The browser we just killed may still be letting go of its files, and a
        // directory that fills up again between rmdir's own retries would leave a
        // profile copy per collected page. Try again; say so if it will not go.
        for _ in 0..10 {
            if !s.exists() || std::fs::remove_dir_all(&s).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        if s.exists() {
            eprintln!(
                "[mudrad] collect {}: profile copy {} left behind",
                job.page,
                s.display()
            );
        }
    }
}

/// Copy a profile the capture may open. The data blocks themselves are shared
/// (reflink), so this is metadata until one side writes; the lock files are
/// left behind because a copy that carried the live browser's `SingletonLock`
/// would be refused by the browser that opens it.
fn copy_profile(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dst);
    if let Some(parent) = dst.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return Err(format!("mkdir {}: {e}", parent.display()));
    }
    let status = std::process::Command::new("cp")
        .arg("-a")
        .arg("--reflink=auto")
        .arg(src)
        .arg(dst)
        .status()
        .map_err(|e| format!("cp {}: {e}", src.display()))?;
    if !status.success() {
        return Err(format!("cp {} exited {status}", src.display()));
    }
    for lock in [
        "SingletonLock",
        "SingletonSocket",
        "SingletonCookie",
        "DevToolsActivePort",
    ] {
        let _ = std::fs::remove_file(dst.join(lock));
    }
    Ok(())
}

/// Record a picture just taken: the first one starts the watch window, and the
/// shot budget counts up.
fn watch_insert(
    watches: &mut HashMap<u64, Watch>,
    id: u64,
    url: String,
    shape: String,
    now: std::time::Instant,
) {
    let prev = watches.get(&id).filter(|w| w.url == url);
    watches.insert(
        id,
        Watch {
            shape,
            first: prev.map(|w| w.first).unwrap_or(now),
            last: now,
            shots: prev.map(|w| w.shots).unwrap_or(0) + 1,
            url,
        },
    );
}

pub async fn scheduler(d: Arc<Daemon>) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(2));
    loop {
        ticker.tick().await;
        let mut changed = false;
        let candidates: Vec<(u32, u16, String)> = {
            let mut store = d.store.lock().await;
            let mut out = Vec::new();
            match mudra_store::all_keys(&store.instances) {
                Ok(keys) => {
                    for k in keys {
                        let i = match store.instances.get_row(&k) {
                            Ok(Some(i)) => i,
                            Ok(None) => continue,
                            // a mid-walk refusal ends this round, not the
                            // loop: the next tick starts over (2s later)
                            Err(e) => {
                                eprintln!("[mudrad] scheduler instance read failed: {e}");
                                break;
                            }
                        };
                        if i.running == 1 && spawn::pid_alive(i.pid) && i.port > 0 {
                            out.push((k.id, i.port as u16, i.profile));
                            continue;
                        }
                        // The row says dead. The machine may disagree: a browser
                        // under a DIFFERENT pid still owning the profile is the
                        // shape of a row that lost its browser — a duplicate
                        // spawn overwrote port/pid, a watcher died — while the
                        // window kept running. Adopt it instead of closing rows
                        // nobody asked to close.
                        let live = (!i.profile.is_empty())
                            .then(|| spawn::live_instance(&d.profiles_dir.join(&i.profile)))
                            .flatten()
                            .filter(|(pid, _)| *pid != i.pid);
                        if let Some((pid, port)) = live {
                            match store.launch_started(
                                Some(&k),
                                &i.profile,
                                port as u32,
                                pid,
                                None,
                                None,
                            ) {
                                Ok(_) => {
                                    eprintln!(
                                        "[mudrad] scheduler: adopted {} ({}) on port {port}",
                                        k.id, i.profile
                                    );
                                    changed = true;
                                    out.push((k.id, port, i.profile.clone()));
                                }
                                Err(e) => eprintln!(
                                    "[mudrad] scheduler could not adopt instance {}: {e}",
                                    k.id
                                ),
                            }
                            continue;
                        }
                        // really gone = no open pages. The row would otherwise
                        // keep claiming to be live (the panel draws open rows
                        // live, closed rows struck through) — and nothing else
                        // closes it, because there is no watcher session to tear
                        // down.
                        match store.close_pages_of_instance(k.id, crate::watch::now_ms()) {
                            Ok(Some(_)) => changed = true,
                            Ok(None) => {}
                            Err(e) => eprintln!(
                                "[mudrad] scheduler could not retire instance {}'s pages: {e}",
                                k.id
                            ),
                        }
                    }
                }
                Err(e) => eprintln!("[mudrad] scheduler instance scan failed: {e}"),
            }
            if changed {
                d.publish_store(&mut store);
            }
            out
        };
        let mut watched = d.watched.lock().await;
        watched.retain(|_, h| !h.is_finished());
        for (id, port, ctx) in candidates {
            if watched.contains_key(&id) {
                continue;
            }
            let d2 = Arc::clone(&d);
            let handle = tokio::spawn(async move { watch_instance(d2, id, port, ctx).await });
            watched.insert(id, handle.abort_handle());
        }
    }
}

// ================= main =================

pub async fn run() -> Result<(), String> {
    let gaps = startup_env_gaps();
    if !gaps.is_empty() {
        return Err(format!(
            "session env incomplete: {gaps:?} — a daemon without WAYLAND spawns zombie chromium"
        ));
    }
    let home = spawn::mudra_home()?;
    let _lock = acquire_lock(&home)?; // held for the process lifetime

    let store = MudraStore::open(&home.join("store")).map_err(|e| format!("store open: {e}"))?;
    let current_epoch = store.epoch().map_err(|e| format!("store epoch: {e}"))?;
    let frontend = std::env::var_os("MUDRA_FRONTEND_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            // dev default: the repo checkout (source is the artifact, the
            // NixOS install symlinks into the tree, so repo-relative
            // paths resolve through the home symlink)
            home.join("frontend")
        });
    // R2 slice 2: the served panel = trunk build output. Same
    // dev/NixOS reasoning as `frontend`; MUDRA_PANEL_DIST overrides.
    let panel_root = std::env::var_os("MUDRA_PANEL_DIST")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join("crates/mudra-panel/dist"));
    // the default config layer ships beside `frontend/` (see
    // `config_default_path`): the data dir holds no config.kdl
    let config_default = config_default_path(&frontend, &home);
    // One file per page, rewritten when the page navigates: a thumbnail is a
    // fact about the page's *content*, so the name stays the page id and the
    // bytes are replaced. Failure to create it disables previews, not the
    // daemon.
    let thumbs_dir = home.join("thumbs");
    if let Err(e) = std::fs::create_dir_all(&thumbs_dir) {
        eprintln!("[mudrad] thumbs dir: {e}");
    }
    let real = crate::runtime::Real {
        profiles_dir: home.join("profiles"),
        default_extensions: shipped_extensions(&frontend),
        wm: crate::wm::detect(),
        // projection of the State DEV_MODE slot; the /dev verb keeps it
        // in sync after every switch (the store stays the fact source)
        dev_mode: store
            .state_text(mudra_store::state::DEV_MODE)
            .map_err(|e| format!("store dev_mode: {e}"))?
            == "1",
    };
    // bare receiver: panel frames execute byte-identical on the engine
    // (no prefix), SCHEMA's ns numbers are the shared contract
    let (host, _handle) = okm_core::NestStorage::new(store.engine(), &[]);
    // serve() pumps in its own thread; the returned Arc is Send+Sync
    // by construction (okm WS-CHANNEL), so the ws tasks share it directly.
    let nest = host.serve();

    let (delta_tx, _) = broadcast::channel(256);
    // The floor, read ONCE: what `default { }` plus `local.kdl` say. A store row
    // overrides it, and a section's reset deletes those rows back to these numbers.
    let user_cfg = crate::config::user_config_path()
        .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
    let local_cfg = crate::config::local_config_path()
        .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent"));
    let cfg_floor =
        crate::config::load(&config_default, &user_cfg, &local_cfg).unwrap_or(Value::Null);
    let (cfg_tx, _) = broadcast::channel(64);
    let d = Arc::new(Daemon {
        profiles_dir: real.profiles_dir.clone(),
        store: Arc::new(Mutex::new(store)),
        rt: Arc::new(Mutex::new(real)),
        delta_tx,
        cfg_tx,
        cfg_floor,
        last_epoch: std::sync::atomic::AtomicU64::new(current_epoch),
        exclusion_cache: std::sync::Mutex::new((Vec::new(), Vec::new())),
        watched: Arc::new(Mutex::new(HashMap::new())),
        thumbs_dir,
        host: Arc::new(crate::host::Registry::default()),
        frontend_dir: frontend,
        panel_root,
        config_default,
        nest,
        pending_parent: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        pending_revive: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        pending_collect: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    });

    // A dead control or panel socket leaves a daemon nobody can drive (and no
    // panel to drive it with): exiting non-zero is the only state a launcher
    // can act on, so the task reports and terminates the process.
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move {
            if let Err(e) = serve_control(d2).await {
                eprintln!("[mudrad] FATAL control server died: {e}");
                std::process::exit(1);
            }
        });
    }
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move {
            if let Err(e) = serve_panel_static(d2).await {
                eprintln!("[mudrad] FATAL static server died: {e}");
                std::process::exit(1);
            }
        });
    }
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move {
            if let Err(e) = serve_panel_ws(d2).await {
                eprintln!("[mudrad] FATAL ws server died: {e}");
                std::process::exit(1);
            }
        });
    }
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move { scheduler(d2).await });
    }
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move { thumbs(d2).await });
    }
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move { crate::host::supervise(d2).await });
    }
    // the previous process's windows died with it (PDEATHSIG); re-open the
    // session the pages table still lists as open, so an update is a restart
    {
        let d2 = Arc::clone(&d);
        tokio::spawn(async move { crate::resume::run(d2).await });
    }

    eprintln!("[mudrad] started");
    crate::os::platform().shutdown_signal().await;
    let store = d.store.lock().await;
    let _ = store.persist();
    eprintln!("[mudrad] persisted, bye");
    Ok(())
}
