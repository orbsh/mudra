//! Runtime side-effect seam — everything `control` may DO to the outside
//! world (processes, chromium devtools endpoints, the window manager).
//!
//! Why sync: the control verbs only need three effects beyond process
//! management — close a target, activate a target, read the focused
//! window — and chromium's devtools HTTP endpoints expose exactly the
//! first two as GETs (`/json/close/<id>`, `/json/activate/<id>`). The
//! ws protocol (cdp.rs) is reserved for the watchers; commands never
//! need the event stream here. So the seam stays plain blocking code,
//! the trait has no async methods, and tests can fake it with closures
//! or record calls without a runtime.

use std::io::{Read, Write};
use std::time::Duration;

/// Blocking GET of a local devtools endpoint, raw body as text. The
/// side-effect endpoints (`/json/close/<id>`, `/json/activate/<id>`)
/// answer PLAIN TEXT, not JSON — parsing them was a live-fire bug; the
/// call succeeded while the client choked on the body.
pub fn devtools_get(port: u16, path: &str) -> Result<String, String> {
    devtools_call("GET", port, path)
}

/// `/json/new` is a PUT — chromium answers a GET there with 405, so the one
/// transport takes the method.
pub fn devtools_put(port: u16, path: &str) -> Result<String, String> {
    devtools_call("PUT", port, path)
}

fn devtools_call(method: &str, port: u16, path: &str) -> Result<String, String> {
    let mut sock = std::net::TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("connect {port}: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    sock.write_all(req.as_bytes())
        .map_err(|e| format!("{path}: {e}"))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        match crate::cdp::body_complete(&buf) {
            crate::cdp::BodyState::Done(b) => {
                return Ok(String::from_utf8_lossy(b).into_owned());
            }
            crate::cdp::BodyState::More => {
                let n = sock.read(&mut tmp).map_err(|e| format!("{path}: {e}"))?;
                if n == 0 {
                    return Err(format!("{path}: closed before body complete"));
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            crate::cdp::BodyState::ToEof => {
                sock.read_to_end(&mut buf)
                    .map_err(|e| format!("{path}: {e}"))?;
                let text = String::from_utf8_lossy(&buf);
                return Ok(text
                    .split_once("\r\n\r\n")
                    .map(|(_, x)| x)
                    .unwrap_or("")
                    .to_string());
            }
        }
    }
}

/// Percent-encode everything but the unreserved set. A url travels as the QUERY
/// of `/json/new`, where a raw `&` or `#` would end it early and a space would
/// split the request line.
fn query_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Minimal blocking GET returning the parsed JSON body of a local devtools
/// endpoint. Blood lesson shared with cdp.rs: chromium's DevTools server
/// answers with Content-Length and KEEPS THE CONNECTION OPEN — reading to
/// EOF used to hang the full 5s timeout and fail even though the response
/// body was already in the buffer. Frame by Content-Length; EOF only when
/// no length header exists.
pub fn devtools_json(port: u16, path: &str) -> Result<serde_json::Value, String> {
    let mut sock = std::net::TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("connect {port}: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    sock.write_all(req.as_bytes())
        .map_err(|e| format!("{path}: {e}"))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let body: Vec<u8> = loop {
        match crate::cdp::body_complete(&buf) {
            crate::cdp::BodyState::Done(b) => break b.to_vec(),
            crate::cdp::BodyState::More => {
                let n = sock.read(&mut tmp).map_err(|e| format!("{path}: {e}"))?;
                if n == 0 {
                    return Err(format!("{path}: closed before body complete"));
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            crate::cdp::BodyState::ToEof => {
                sock.read_to_end(&mut buf)
                    .map_err(|e| format!("{path}: {e}"))?;
                let text = String::from_utf8_lossy(&buf);
                let b = text
                    .split_once("\r\n\r\n")
                    .map(|(_, x)| x)
                    .unwrap_or(text.as_ref());
                break b.as_bytes().to_vec();
            }
        }
    };
    let text = String::from_utf8_lossy(&body);
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{path}: bad json: {e}"))?;
    Ok(json)
}

/// The three moments a thumbnail can be taken from (see `Runtime::page_report`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageStage {
    /// Still fetching the document.
    Loading,
    /// `readyState == "complete"` — the load event ran; images and layout may
    /// yet move.
    Loaded,
    /// Loaded, fonts in, images decoded, and nothing changed since the last
    /// sample: the moment a picture is worth keeping.
    Settled,
}

/// Everything control can do. `Real` talks to the machine; tests use
/// `Fake` (see tests/control_test.rs).
pub trait Runtime {
    /// Launch a NEW debug-port instance; returns the child pid.
    fn launch_new(
        &mut self,
        ctx: &str,
        url: &str,
        port: u16,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> Result<u32, String>;
    /// Join a live instance (--app window, no debug port).
    fn launch_join(
        &mut self,
        ctx: &str,
        url: &str,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> Result<(), String>;
    /// Ask chromium to close a target; the watcher's destroyed event
    /// performs the row teardown (single close path, like Python).
    fn close_target(&mut self, port: u16, target_id: &str) -> Result<(), String>;
    /// Bring a target to the front inside its window.
    fn activate_target(&mut self, port: u16, target_id: &str) -> Result<(), String>;
    /// True if the instance currently has this CDP target (extension
    /// tabId reverse lookup — the Python `_port_has_target` HTTP path).
    fn target_exists(&mut self, port: u16, target_id: &str) -> bool;
    /// SIGTERM the instance process (close_ctx; watcher teardown follows).
    fn kill(&mut self, pid: u32) -> Result<(), String>;
    /// Bring the instance's window to the front (WM backend; failure must not
    /// block the CDP activate — Python contract: best effort).
    fn focus_window(&mut self, pid: u32, title: &str, url: &str);
    /// Apply a remembered site width when the new window lands (spawn
    /// side effect; blocking wait included, same as _apply_site_width).
    fn apply_site_width(&mut self, pid: u32, proportion: f64);
    /// Page-level CDP single command, result returned as JSON
    /// (Ok(None) when the target is not a live page right now — the
    /// screenshot seam's established "no page" answer). The nav verbs
    /// (goto/back/forward/reload) ride this; the blocking client keeps
    /// the seam sync under the same store-lock discipline as screenshot.
    fn page_command(
        &mut self,
        port: u16,
        target_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, String>;
    /// "This verb wrote" — the control layer's report, which the fake
    /// records and tests assert. The panel push does NOT ride it: the daemon
    /// publishes one delta per write burst from the site holding the store
    /// guard (ADR-console-delta-push), so the real runtime has nothing to do
    /// here.
    fn notify(&mut self, epoch: u64);
    /// Live page targets of an instance (CDP /json, type=page rows).
    fn list_targets(&mut self, port: u16) -> Result<Vec<serde_json::Value>, String>;
    /// Open `url` as a TAB in a running instance and answer the new target id.
    /// A page the reader collected from another application is looked at this
    /// way: a tab can be read and closed again without a window ever appearing.
    fn open_target(&mut self, port: u16, url: &str) -> Result<String, String>;
    /// Where this context's browser profile lives — the directory whose
    /// `SingletonLock` names the process that owns it, which is how a daemon
    /// restart tells a live browser from a stale row.
    fn profile_dir(&self, ctx: &str) -> std::path::PathBuf;
    /// The window-manager seam (see `wm`): windows, workspaces and widths in
    /// neutral terms, with the backend detected at startup. `Err` when no
    /// compositor backend is available or it refuses — the window verbs cannot
    /// guess, but nothing else in the daemon asks.
    fn wm(&mut self) -> &mut dyn crate::wm::Wm;
    /// Keep the seam's dev-mode projection in sync after a /dev switch
    /// (the store slot stays the fact source; the daemon reads it at
    /// boot, the verb updates the live copy).
    fn set_dev_mode(&mut self, on: bool);
    /// Launch the console panel window: chromium --app=http://127.0.0.1:
    /// PANEL_PORT/ on the panel profile (the dir above profiles_dir,
    /// named panel-profile), default extensions loaded, NO debug port and
    /// no PDEATHSIG (the window outlives daemon restarts — Python
    /// ui.launch parity). Returns the child pid.
    fn launch_panel(&mut self) -> Result<u32, String>;

    /// Hand a url to the session's default browser, detached and without
    /// touching any window mudrad owns. The console's row action rides this:
    /// the click says "open this", not "bring that window here", so the
    /// console keeps the focus it had.
    ///
    /// Whether the browser raises its own window is the browser's decision —
    /// `xdg-open` cannot ask for a background open.
    fn open_external(&mut self, url: &str) -> Result<(), String>;

    /// How far a live target's own load has got, plus a shape fingerprint of
    /// what it currently looks like. Playwright's screenshot path waits past
    /// `load` before it takes the picture (fonts in, nothing moving); this is
    /// that question asked from the daemon's side, one CDP eval per sample.
    ///
    /// The fingerprint is what lets a caller tell "the same page, later" from
    /// "the page changed under me" without keeping a copy of the pixels:
    /// scroll height, body text length and image count.
    ///
    /// `None` when the target is gone or the eval failed — a page that cannot
    /// answer must not be mistaken for one that answered `Loading`.
    fn page_report(&mut self, port: u16, target_id: &str) -> Option<(PageStage, String)>;
    /// A webp thumbnail of the live target, scaled to `width` CSS px at
    /// `quality` (0-100), as encoded bytes. `None` when the target is gone.
    ///
    /// The shrink rides the capture's own `clip.scale` — Chromium scales the
    /// image, not the page, so a thumbnail never reflows the site. Encoding is
    /// webp from the same call: an 8-bit wide shot of a text page is a few KB.
    fn thumb(
        &mut self,
        port: u16,
        target_id: &str,
        width: f64,
        quality: u8,
    ) -> Result<Option<Vec<u8>>, String>;
    /// Screenshot a live target via page-level CDP (port of
    /// ctl.screenshot): returns the base64 PNG data URL, or Ok(None)
    /// when the capture is unavailable (page gone, no url). The Python
    /// path swallowed errors to None; the Rust seam keeps Err for
    /// transport failures so the verb can surface them in the panel log.
    fn screenshot(&mut self, port: u16, target_id: &str) -> Result<Option<String>, String>;
    /// The action popup of the extension at `dir`, as a `chrome-extension://`
    /// url chromium will load — `None` when this context never loaded that
    /// dir. An unpacked extension's id is a hash of its path, so the id is
    /// not computable here without reimplementing chromium's hash (and
    /// getting it wrong means a silent blank page); the profile's
    /// `Default/Preferences` is where chromium writes the mapping down.
    fn extension_popup_url(
        &mut self,
        ctx: &str,
        dir: &std::path::Path,
    ) -> Result<Option<String>, String>;
}

/// The machine-facing runtime: chromium spawn (PDEATHSIG-detached),
/// devtools HTTP verbs, the `wm` seam for window management.
pub struct Real {
    pub profiles_dir: std::path::PathBuf,
    pub default_extensions: Vec<String>,
    /// detected once at startup (niri today; the none-backend answers in words)
    pub wm: Box<dyn crate::wm::Wm>,
    /// extension dev mode (State slot): clear the five chromium cache
    /// points before every spawn so source edits land on the next cold
    /// start (Python parity: dev_mode gates clear_extension_caches).
    pub dev_mode: bool,
}

impl Real {
    fn launch(
        &self,
        ctx: &str,
        url: &str,
        port: Option<u16>,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> Result<u32, String> {
        let profile = self.profiles_dir.join(ctx);
        // The extension's script caches are per-profile, so a source edit
        // silently half-lands: the page's content script is re-read while the
        // service worker relaying its messages comes from the cache — which is
        // what "the key does nothing" looks like (the send never happens).
        // Clear them on a COLD start only (port == Some). A profile with a live
        // browser in it is a JOIN whatever the port says — and clearing the
        // service worker's script cache under a running worker is what kills it
        // for the rest of that process (see `profile_in_use`).
        if port.is_some() && !crate::spawn::profile_in_use(&profile) {
            crate::spawn::clear_extension_script_caches(&profile);
            if self.dev_mode {
                crate::spawn::clear_extension_caches(&profile);
            }
        }
        // extensions=None uses the defaults; Some(csv) splits into paths.
        let ext_list: Vec<String> = match extensions {
            Some(csv) => csv.split(',').map(str::to_string).collect(),
            None => self.default_extensions.clone(),
        };
        let mut cmd = crate::spawn::build_command(
            &crate::spawn::normalize_url(url),
            &profile,
            port,
            proxy,
            Some(&ext_list),
            &self.default_extensions,
        );
        crate::spawn::spawn_detached(&mut cmd).map_err(|e| e.to_string())
    }

    /// One blocking CDP round trip on a page-level target (shared body
    /// behind screenshot/page_command — the hover-shot lesson in full):
    /// the seam runs under the store mutex, so the read timeout is
    /// load-bearing — a hung recv would starve every other verb.
    /// tungstenite's own `connect` hides the TcpStream behind
    /// MaybeTlsStream (no way to set the timeout), so for a plain ws://
    /// devtools url we open the socket ourselves and hand it to
    /// `tungstenite::client`. Ok(None) = the target is not a live page.
    fn cdp_command(
        &self,
        port: u16,
        target_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, String> {
        use tungstenite::{Message, client};
        let url = match devtools_json(port, "/json").ok().and_then(|v| {
            v.as_array().and_then(|rows| {
                rows.iter()
                    .find(|t| {
                        t["id"].as_str() == Some(target_id) && t["type"].as_str() == Some("page")
                    })
                    .and_then(|t| t["webSocketDebuggerUrl"].as_str())
                    .map(str::to_string)
            })
        }) {
            Some(u) => u,
            // the target is not a live page right now: Python answered
            // None, not an error
            None => return Ok(None),
        };
        let host_port = url
            .strip_prefix("ws://")
            .and_then(|r| r.split('/').next())
            .ok_or_else(|| format!("unexpected devtools ws url: {url}"))?;
        let (host, p) = host_port
            .rsplit_once(':')
            .ok_or_else(|| format!("ws url lacks port: {host_port}"))?;
        let sock =
            std::net::TcpStream::connect((host, p.parse::<u16>().map_err(|e| e.to_string())?))
                .map_err(|e| format!("cdp {method} connect: {e}"))?;
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| format!("cdp {method} timeout set: {e}"))?;
        sock.set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| format!("cdp {method} timeout set: {e}"))?;
        let (mut ws, _resp) =
            client(url.as_str(), sock).map_err(|e| format!("cdp {method} handshake: {e}"))?;
        let frame = serde_json::json!({"id": 1, "method": method, "params": params});
        ws.send(Message::Text(frame.to_string().into()))
            .map_err(|e| format!("cdp {method} send: {e}"))?;
        // single-reader by construction here: one socket, one command —
        // route by envelope id, page-level events just get skipped.
        loop {
            let msg = ws.read().map_err(|e| format!("cdp {method} recv: {e}"))?;
            let Message::Text(t) = msg else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else {
                continue;
            };
            if v["id"].as_u64() != Some(1) {
                continue;
            }
            let _ = ws.close(None);
            return Ok(Some(v));
        }
    }
}

impl Runtime for Real {
    fn launch_new(
        &mut self,
        ctx: &str,
        url: &str,
        port: u16,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> Result<u32, String> {
        self.launch(ctx, url, Some(port), proxy, extensions)
    }

    fn launch_join(
        &mut self,
        ctx: &str,
        url: &str,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> Result<(), String> {
        self.launch(ctx, url, None, proxy, extensions).map(|_| ())
    }

    fn profile_dir(&self, ctx: &str) -> std::path::PathBuf {
        self.profiles_dir.join(ctx)
    }

    fn open_target(&mut self, port: u16, url: &str) -> Result<String, String> {
        let body = devtools_put(port, &format!("/json/new?{}", query_encode(url)))?;
        serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("id").and_then(|s| s.as_str()).map(str::to_string))
            .ok_or_else(|| format!("/json/new: {body}"))
    }

    fn close_target(&mut self, port: u16, target_id: &str) -> Result<(), String> {
        devtools_get(port, &format!("/json/close/{target_id}")).map(|_| ())
    }

    fn activate_target(&mut self, port: u16, target_id: &str) -> Result<(), String> {
        devtools_get(port, &format!("/json/activate/{target_id}")).map(|_| ())
    }

    fn target_exists(&mut self, port: u16, target_id: &str) -> bool {
        devtools_json(port, "/json")
            .ok()
            .and_then(|v| {
                v.as_array().map(|rows| {
                    rows.iter().any(|t| {
                        t["id"].as_str() == Some(target_id) && t["type"].as_str() == Some("page")
                    })
                })
            })
            .unwrap_or(false)
    }

    fn kill(&mut self, pid: u32) -> Result<(), String> {
        // The instance was spawned detached on purpose (the daemon must not
        // reap it), so there is no handle to signal — the OS seam does it by pid.
        crate::os::platform()
            .terminate(pid)
            .map_err(|e| format!("kill {pid}: {e}"))
    }

    fn focus_window(&mut self, pid: u32, title: &str, url: &str) {
        // Best effort, and backend-agnostic: no backend, no window, or a WM
        // that refuses all read the same from here — the CDP activate has
        // already happened, this is only the raise.
        let Ok(snap) = self.wm.snapshot() else { return };
        if let Some(win) = snap.page_window(pid, title, url).map(|w| w.id) {
            let _ = self.wm.focus(win);
        }
    }

    fn apply_site_width(&mut self, pid: u32, proportion: f64) {
        // Wait for the new window to take focus (new windows grab focus), then
        // set its width — same 30x100ms budget as Python. On a WM with no width
        // concept nothing happens, which is the honest outcome; the old code
        // set the width of whoever happened to be focused, right window or not.
        let mut target = None;
        for _ in 0..30 {
            let Ok(snap) = self.wm.snapshot() else { break };
            if let Some(win) = snap.windows_of(pid).find(|w| w.focused) {
                target = Some(win.id);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Some(win) = target {
            let _ = self.wm.set_width(win, proportion);
        }
    }

    fn notify(&mut self, _epoch: u64) {
        // The daemon wiring step replaces this with the panel ws push;
        // standing alone, mudrad's control plane has no panel attached.
    }

    fn page_command(
        &mut self,
        port: u16,
        target_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, String> {
        Ok(self
            .cdp_command(port, target_id, method, params)?
            .map(|v| v["result"].clone()))
    }

    fn open_external(&mut self, url: &str) -> Result<(), String> {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        crate::spawn::spawn_detached_session(&mut cmd)
            .map(|_| ())
            .map_err(|e| format!("xdg-open {url}: {e}"))
    }

    fn page_report(&mut self, port: u16, target_id: &str) -> Option<(PageStage, String)> {
        // One eval answers all three questions: the document's own state,
        // whether the fonts are in and the images decoded, and whether the
        // page's SHAPE moved since the last sample (a global the page keeps, so
        // it resets with the document on navigation).
        //
        // The shape is scrollHeight / text length / image count — a cheap stand
        // in for Playwright's "two frames without a layout change". It misses a
        // background image swapping in, and catches the cases that matter: a
        // document still growing as scripts and hydration arrive.
        const PROBE: &str = r#"(() => {
  const imgs = [...document.images].filter((i) => i.currentSrc || i.src);
  const shape = [
    document.documentElement.scrollHeight,
    document.body ? document.body.innerText.length : 0,
    imgs.length,
  ].join('/');
  const prev = window.__mudraShape;
  window.__mudraShape = shape;
  if (document.readyState !== 'complete') return {s: 'loading', shape};
  const fonts = !document.fonts || document.fonts.status === 'loaded';
  const decoded = imgs.every((i) => i.complete && i.naturalWidth > 0);
  return {s: fonts && decoded && prev === shape ? 'settled' : 'loaded', shape};
})()"#;
        let answer = self
            .page_command(
                port,
                target_id,
                "Runtime.evaluate",
                serde_json::json!({"expression": PROBE, "returnByValue": true}),
            )
            .ok()
            .flatten()?;
        let value = &answer["result"]["value"];
        let stage = match value["s"].as_str()? {
            "settled" => PageStage::Settled,
            "loaded" => PageStage::Loaded,
            _ => PageStage::Loading,
        };
        Some((stage, value["shape"].as_str()?.to_owned()))
    }

    fn thumb(
        &mut self,
        port: u16,
        target_id: &str,
        width: f64,
        quality: u8,
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(m) = self.page_command(port, target_id, "Page.getLayoutMetrics", serde_json::json!({}))?
        else {
            return Ok(None);
        };
        let vw = m["cssLayoutViewport"]["clientWidth"]
            .as_f64()
            .unwrap_or(1200.0);
        let vh = m["cssLayoutViewport"]["clientHeight"]
            .as_f64()
            .unwrap_or(800.0);
        // The clip is measured in CSS pixels but the image comes back in device
        // pixels, so a 2x screen would double the file: divide by the page's
        // ratio and `width` stays what it says.
        let dpr = self
            .page_command(
                port,
                target_id,
                "Runtime.evaluate",
                serde_json::json!({"expression": "window.devicePixelRatio", "returnByValue": true}),
            )
            .ok()
            .flatten()
            .and_then(|v| v["result"]["value"].as_f64())
            .unwrap_or(1.0)
            .max(1.0);
        // never upscale: a small window keeps its own pixels
        let scale = (width / (vw.max(1.0) * dpr)).clamp(0.05, 1.0);
        let Some(shot) = self.page_command(
            port,
            target_id,
            "Page.captureScreenshot",
            serde_json::json!({
                "format": "webp",
                "quality": quality,
                "clip": {"x": 0, "y": 0, "width": vw, "height": vh, "scale": scale},
                // The clip is exactly the viewport, so there is nothing beyond it
                // worth capturing — and asking for it makes Chromium resize the
                // view to render the page in one surface, which the reader sees as
                // the window shivering every time a picture is taken.
                "captureBeyondViewport": false,
            }),
        )?
        else {
            return Ok(None);
        };
        let Some(b64) = shot["data"].as_str() else {
            return Ok(None);
        };
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map(Some)
            .map_err(|e| format!("thumb base64: {e}"))
    }

    fn screenshot(&mut self, port: u16, target_id: &str) -> Result<Option<String>, String> {
        // Port of ctl.screenshot over the shared single-command runner:
        // base64 PNG -> data URL.
        let result = self.cdp_command(
            port,
            target_id,
            "Page.captureScreenshot",
            serde_json::json!({"format": "png"}),
        )?;
        Ok(result
            .as_ref()
            .and_then(|v| v["result"]["data"].as_str())
            .map(|d| format!("data:image/png;base64,{d}")))
    }

    fn extension_popup_url(
        &mut self,
        ctx: &str,
        dir: &std::path::Path,
    ) -> Result<Option<String>, String> {
        let prefs_path = self.profiles_dir.join(ctx).join("Default/Preferences");
        let raw = match std::fs::read_to_string(&prefs_path) {
            Ok(raw) => raw,
            // a profile that has never launched has no Preferences yet: the
            // extension is not loaded, which reads the same as "not there"
            Err(_) => return Ok(None),
        };
        let prefs: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| format!("prefs parse: {e}"))?;
        let Some(id) = extension_id_from_prefs(&prefs, dir) else {
            return Ok(None);
        };
        let manifest_path = dir.join("manifest.json");
        let manifest: serde_json::Value = match std::fs::read_to_string(&manifest_path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("manifest parse: {e}"))?,
            Err(_) => return Ok(None),
        };
        Ok(extension_popup_of(&id, &manifest))
    }

    fn list_targets(&mut self, port: u16) -> Result<Vec<serde_json::Value>, String> {
        let v = devtools_json(port, "/json")?;
        Ok(v.as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|t| t["type"].as_str() == Some("page"))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    fn set_dev_mode(&mut self, on: bool) {
        self.dev_mode = on;
    }

    fn launch_panel(&mut self) -> Result<u32, String> {
        // home/panel-profile = profiles_dir's parent joined with the name
        // (Python: ~/.local/share/mudra/panel-profile).
        let dir = self
            .profiles_dir
            .parent()
            .map(|home| home.join("panel-profile"))
            .ok_or_else(|| "profiles_dir has no parent for panel-profile".to_string())?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("panel profile dir: {e}"))?;
        let url = format!("http://127.0.0.1:{}/", crate::control::PANEL_PORT);
        let exts = self.default_extensions.clone();
        // The panel outlives daemon restarts, so a stale script cache would keep
        // handing it older extension code (see the fn's docs). But launching
        // into a profile that is ALREADY running is a join: the extension is
        // loaded there, its service worker is live, and deleting the cache under
        // it breaks that worker for the life of the process — every later
        // message then fails with "Receiving end does not exist". So clear only
        // when no browser holds the profile.
        if !crate::spawn::profile_in_use(&dir) {
            crate::spawn::clear_extension_script_caches(&dir);
        }
        let mut cmd = crate::spawn::build_command(&url, &dir, None, None, Some(&exts), &exts);
        // A debug port on the panel, on purpose: mudrad never drives this window
        // over CDP, but a panel that is "frozen and hard to close" can only be
        // diagnosed from outside — attaching and asking the page for one integer
        // splits the two possible stalls. If the main thread answers, the hang is
        // below the page (GPU / compositor / WM); if it does not, it is the wasm
        // app and `Debugger.pause` gets the stack.
        //
        // 9480 is outside the instance range `free_port(9200, 200)` so a page
        // window can never take it; the env var exists for the odd host that has
        // 9480 taken.
        let cdp = std::env::var("MUDRA_PANEL_CDP")
            .ok()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| crate::daemon::PANEL_CDP_PORT.to_string());
        cmd.arg(format!("--remote-debugging-port={cdp}"));
        let pid = crate::spawn::spawn_detached_session(&mut cmd)
            .map_err(|e| format!("panel spawn: {e}"))?;
        // The console is the one window mudra opens FOR the reader, so it takes
        // the focus — explicitly, because the window rule that keeps page windows
        // in the background matches every `--app` window of this browser,
        // including this one. Focus is asked for once the window has mapped.
        for _ in 0..40 {
            let shown = self
                .wm
                .snapshot()
                .map(|s| s.windows.iter().any(|w| w.pid == pid))
                .unwrap_or(true);
            if shown {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if let Some(win) = self
            .wm
            .snapshot()
            .ok()
            .and_then(|s| s.windows.iter().find(|w| w.pid == pid).map(|w| w.id))
        {
            let _ = self.wm.focus(win);
        }
        Ok(pid)
    }

    fn wm(&mut self) -> &mut dyn crate::wm::Wm {
        self.wm.as_mut()
    }
}

/// Which id chromium gave the unpacked extension living at `dir`, read out of a
/// profile's `Preferences`: `extensions.settings` is keyed by id and carries the
/// path each id was loaded from. Comparing the raw strings is enough — chromium
/// writes back the path it was handed, and trailing slashes are stripped on both
/// sides so `…/bitwarden` and `…/bitwarden/` are the same directory.
fn extension_id_from_prefs(prefs: &serde_json::Value, dir: &std::path::Path) -> Option<String> {
    let want = dir.to_string_lossy();
    let want = want.trim_end_matches('/');
    prefs
        .get("extensions")?
        .get("settings")?
        .as_object()?
        .iter()
        .find(|(_, v)| {
            v.get("path")
                .and_then(|p| p.as_str())
                .is_some_and(|p| p.trim_end_matches('/') == want)
        })
        .map(|(id, _)| id.clone())
}

/// The url to open an extension's action popup as a page. MV3 spells it
/// `action.default_popup`, MV2 `browser_action.default_popup` — both is one
/// lookup each, and a missing popup answers `None` rather than opening the
/// extension's background page by accident.
fn extension_popup_of(id: &str, manifest: &serde_json::Value) -> Option<String> {
    let popup = manifest
        .get("action")
        .and_then(|a| a.get("default_popup"))
        .or_else(|| {
            manifest
                .get("browser_action")
                .and_then(|a| a.get("default_popup"))
        })?
        .as_str()?
        .trim_start_matches('/');
    Some(format!("chrome-extension://{id}/{popup}"))
}

#[cfg(test)]
mod tests {
    use super::{extension_id_from_prefs, extension_popup_of};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn prefs_name_the_id_of_the_dir_that_was_loaded() {
        let prefs = json!({
            "extensions": {"settings": {
                "hfdmffmgflapgdcliohjjilnpghnfkhp": {"path": "/home/master/world/mudra/frontend"},
                "nngceckbapebfimnlniiiahkandclblb": {"path": "/home/master/.local/share/mudra/extensions/bitwarden"},
                "mhjfbmdgcfjbbpaeojofohoefgiehjai": {"path": "/nix/store/x/resources/pdf"},
            }}
        });
        assert_eq!(
            extension_id_from_prefs(
                &prefs,
                Path::new("/home/master/.local/share/mudra/extensions/bitwarden")
            ),
            Some("nngceckbapebfimnlniiiahkandclblb".into())
        );
        // the trailing-slash spelling must not silently miss
        assert_eq!(
            extension_id_from_prefs(
                &prefs,
                Path::new("/home/master/.local/share/mudra/extensions/bitwarden/")
            ),
            Some("nngceckbapebfimnlniiiahkandclblb".into())
        );
        // and a dir that was never loaded answers None instead of a neighbour's id
        assert_eq!(
            extension_id_from_prefs(&prefs, Path::new("/nonexistent/ext")),
            None
        );
    }

    #[test]
    fn popup_url_comes_from_the_manifest_and_never_guesses() {
        let mv3 = json!({"action": {"default_popup": "popup/index.html"}});
        assert_eq!(
            extension_popup_of("abc", &mv3),
            Some("chrome-extension://abc/popup/index.html".into())
        );
        let mv2 = json!({"browser_action": {"default_popup": "/popup.html"}});
        assert_eq!(
            extension_popup_of("abc", &mv2),
            Some("chrome-extension://abc/popup.html".into())
        );
        // no popup declared: nothing to open (an empty page would look like a bug)
        assert_eq!(extension_popup_of("abc", &json!({"action": {}})), None);
    }
}
