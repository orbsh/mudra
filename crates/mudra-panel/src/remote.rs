//! The panel's one link to mudrad: a WebSocket that carries both the push
//! (a delta frame with the rows a write moved) and the verbs the panel
//! issues — `/forest`, `/ctx_pages`, `/set_tags`, … (ADR-console-ws-rpc).
//!
//! Frames, all text JSON:
//!
//! - `{"epoch":E}` — the hello of a fresh connection, or a change the push
//!   cannot shape (the header's current context). The panel pulls `/forest`
//!   for the second case; the hello only anchors ordering.
//! - `{"epoch":E,"pages":[…],"gone":[…],"roots":[…]}` — a delta: rows to
//!   insert or replace by `id`, ids to drop, root subtrees to replace.
//! - `{"epoch":E,"resync":true}` — the connection lagged and frames were
//!   dropped: pull both shaped reads.
//! - `{"id":N,"verb":"/set_tags","args":{…}}` — a verb request (out).
//! - `{"id":N,"ok":true,…payload}` — its answer (in), the same payload the
//!   HTTP surface writes, so one JSON shape serves both transports.
//!
//! What stays here is everything JS-lifecycle: socket construction, the
//! 800 ms reconnect backoff, and the epoch dedupe. What went away is the
//! assumption that a number is all a push can say.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{CloseEvent, MessageEvent, WebSocket};

use crate::http::{PageInfo, TagNode};

/// One push frame's content: the rows the daemon shaped for this burst.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Delta {
    /// Orders this frame against what the panel has applied.
    pub epoch: u64,
    /// Page rows to insert or replace, keyed by `id`.
    pub pages: Vec<PageInfo>,
    /// Page ids that left the list.
    pub gone: Vec<u64>,
    /// Root subtrees to replace (or insert) by `id`.
    pub roots: Vec<TagNode>,
    /// Roots that left the forest (a deleted tag, or a broken chain).
    pub roots_gone: Vec<u32>,
}

/// Push-list callback bags.
type Listeners<T> = RefCell<Vec<Box<dyn Fn(T)>>>;

/// Connection lifecycle + the push frames. Rc/RefCell by construction: wasm is
/// main-thread only, no atomics.
pub struct WsLink {
    delta_listeners: Listeners<Delta>,
    stale_listeners: Listeners<u64>,
    resync_listeners: Listeners<u64>,
    /// Config pushes: `{key: value|null}` for the keys one console write moved.
    config_listeners: Listeners<serde_json::Map<String, serde_json::Value>>,
    open_listeners: RefCell<Vec<Box<dyn Fn()>>>,
    last_epoch: RefCell<u64>,
    /// False until the connection's hello lands: an unprimed link orders the
    /// first frame instead of acting on it (the page's own pull covers it).
    primed: Cell<bool>,
    url: String,
    /// The live socket, so verbs can be sent on the same connection the push
    /// arrives on. None between a close and the reconnect.
    sock: RefCell<Option<WebSocket>>,
    /// Verb requests in flight, by id. A close drops the senders, which is how
    /// an awaiting caller learns the link died mid-call.
    pending: RefCell<HashMap<u64, futures_channel::oneshot::Sender<serde_json::Value>>>,
    /// Callers waiting for a socket that can send. The page's startup pulls
    /// race the handshake; a verb queued behind CONNECTING must not fail.
    open_waiters: RefCell<Vec<futures_channel::oneshot::Sender<()>>>,
    next_id: Cell<u64>,
}

impl WsLink {
    pub fn connect(url: &str) -> Rc<Self> {
        let link = Rc::new(Self {
            delta_listeners: RefCell::new(Vec::new()),
            stale_listeners: RefCell::new(Vec::new()),
            resync_listeners: RefCell::new(Vec::new()),
            config_listeners: RefCell::new(Vec::new()),
            open_listeners: RefCell::new(Vec::new()),
            last_epoch: RefCell::new(0),
            primed: Cell::new(false),
            url: url.to_string(),
            sock: RefCell::new(None),
            pending: RefCell::new(HashMap::new()),
            open_waiters: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
        });
        link.open();
        link
    }

    /// The panel page is served by mudrad on PANEL_PORT; the WS frame
    /// endpoint is PANEL_PORT+1 — same layout rule the JS client used
    /// (`Number(location.port) + 1`).
    pub fn from_location() -> Rc<Self> {
        // wasm32 always has a window — the panel IS a document script, so
        // `None` is unrepresentable here and an allow states that once
        // instead of threading an error through every constructor caller.
        #[allow(clippy::expect_used)]
        let win = web_sys::window().expect("no window");
        let loc = win.location();
        let proto = if loc.protocol().unwrap_or_default() == "https:" {
            "wss"
        } else {
            "ws"
        };
        let host = loc.hostname().unwrap_or_else(|_| "127.0.0.1".into());
        let port: u16 = loc
            .port()
            .unwrap_or_default()
            .trim_start_matches(':')
            .parse()
            .unwrap_or(9299);
        Self::connect(&format!("{proto}://{host}:{}/", port + 1))
    }

    fn open(self: &Rc<Self>) {
        let Ok(sock) = WebSocket::new(&self.url) else {
            self.schedule_reconnect();
            return;
        };
        // Closures live as long as the page: the panel is one long-lived
        // connection; reconnects are rare and each leaks one 4-closure set
        // (documented, not unbounded).
        let weak = Rc::downgrade(self);
        let on_open = Closure::<dyn Fn()>::new(move || {
            if let Some(s) = weak.upgrade() {
                // a new connection starts unprimed: its first frame is the
                // server's hello; the caller decides what a reconnect owes
                s.primed.set(false);
                for tx in s.open_waiters.borrow_mut().drain(..) {
                    let _ = tx.send(());
                }
                for l in s.open_listeners.borrow().iter() {
                    l();
                }
            }
        })
        .into_js_value();
        sock.set_onopen(Some(on_open.unchecked_ref()));
        *self.sock.borrow_mut() = Some(sock.clone());
        let weak = Rc::downgrade(self);
        let on_message = Closure::<dyn Fn(MessageEvent)>::new(move |ev: MessageEvent| {
            if let Some(s) = weak.upgrade() {
                s.on_frame(&ev);
            }
        })
        .into_js_value();
        sock.set_onmessage(Some(on_message.unchecked_ref()));
        let weak = Rc::downgrade(self);
        let on_close = Closure::<dyn Fn(CloseEvent)>::new(move |_| {
            // an error is always followed by a close event on the JS
            // side — this arm owns the retry; no onerror handler needed
            if let Some(s) = weak.upgrade() {
                // a caller waiting on this socket must not wait forever: drop
                // the senders and the receivers resolve with an error
                s.pending.borrow_mut().clear();
                s.open_waiters.borrow_mut().clear();
                *s.sock.borrow_mut() = None;
                s.schedule_reconnect();
            }
        })
        .into_js_value();
        sock.set_onclose(Some(on_close.unchecked_ref()));
    }

    fn schedule_reconnect(self: &Rc<Self>) {
        // 800ms backoff, mirroring the retired JS client
        let weak = Rc::downgrade(self);
        // The callback must outlive this function: a plain `Closure` is dropped
        // when it returns, and the timer would then invoke a closure that no
        // longer exists — the first close killed the reconnect chain for good,
        // and the panel went on answering nothing (a verb queued behind the dead
        // socket waits for a `open` that never comes). One shot, so the closure
        // frees itself after it fires instead of leaking per reconnect.
        let cb = Closure::<dyn FnMut()>::once_into_js(move || {
            if let Some(s) = weak.upgrade() {
                s.open();
            }
        });
        // Same wasm32 invariant as `from_location`: a document script always has
        // a window; the reconnect timer has nowhere else to be armed.
        #[allow(clippy::expect_used)]
        let win = web_sys::window().expect("no window");
        let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
            cb.unchecked_ref::<js_sys::Function>(),
            800,
        );
    }

    /// Decode one frame and fan it out. Epochs only move forward: a frame the
    /// panel has already applied is a no-op, which is what makes a reconnect
    /// (hello + a pull) safe to repeat.
    fn on_frame(&self, ev: &MessageEvent) {
        let Some(t) = ev.data().as_string() else {
            return;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else {
            return;
        };
        // an answer pairs with the request that carried its id; the push never
        // has one, so this branch cannot swallow a delta
        if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
            if let Some(tx) = self.pending.borrow_mut().remove(&id) {
                let _ = tx.send(v);
            }
            return;
        }
        let epoch = v.get("epoch").and_then(|x| x.as_u64()).unwrap_or(0);
        // A config push is not a change to the page tree: it carries the keys a
        // console write moved, and every listener applies those and nothing else.
        if let Some(patch) = v.get("config").and_then(|c| c.as_object()) {
            for l in self.config_listeners.borrow().iter() {
                l(patch.clone());
            }
            return;
        }
        // the first frame of a connection is the hello: it anchors ordering
        // and asserts nothing changed
        if !self.primed.replace(true) {
            *self.last_epoch.borrow_mut() = epoch;
            return;
        }
        if v.get("resync").and_then(|x| x.as_bool()).unwrap_or(false) {
            *self.last_epoch.borrow_mut() = epoch;
            for l in self.resync_listeners.borrow().iter() {
                l(epoch);
            }
            return;
        }
        if epoch <= *self.last_epoch.borrow() {
            return;
        }
        *self.last_epoch.borrow_mut() = epoch;
        let pages = v
            .get("pages")
            .and_then(|p| serde_json::from_value::<Vec<PageInfo>>(p.clone()).ok())
            .unwrap_or_default();
        let gone = v
            .get("gone")
            .and_then(|g| serde_json::from_value::<Vec<u64>>(g.clone()).ok())
            .unwrap_or_default();
        let roots = v
            .get("roots")
            .and_then(|r| serde_json::from_value::<Vec<TagNode>>(r.clone()).ok())
            .unwrap_or_default();
        let roots_gone = v
            .get("roots_gone")
            .and_then(|r| serde_json::from_value::<Vec<u32>>(r.clone()).ok())
            .unwrap_or_default();
        if pages.is_empty() && gone.is_empty() && roots.is_empty() && roots_gone.is_empty() {
            // a change the push cannot shape: the header's current context is
            // the one that exists today, and it lives in /forest
            for l in self.stale_listeners.borrow().iter() {
                l(epoch);
            }
            return;
        }
        let delta = Delta {
            epoch,
            pages,
            gone,
            roots,
            roots_gone,
        };
        for l in self.delta_listeners.borrow().iter() {
            l(delta.clone());
        }
    }

    pub fn on_delta(&self, f: impl Fn(Delta) + 'static) {
        self.delta_listeners.borrow_mut().push(Box::new(f));
    }

    /// A console write, already narrowed to the keys it moved: apply them where
    /// they land on screen and touch nothing else.
    pub fn on_config(&self, f: impl Fn(serde_json::Map<String, serde_json::Value>) + 'static) {
        self.config_listeners.borrow_mut().push(Box::new(f));
    }

    /// An epoch with no rows: pull `/forest` (never the pages).
    pub fn on_stale(&self, f: impl Fn(u64) + 'static) {
        self.stale_listeners.borrow_mut().push(Box::new(f));
    }

    /// Missed frames: pull both shaped reads.
    pub fn on_resync(&self, f: impl Fn(u64) + 'static) {
        self.resync_listeners.borrow_mut().push(Box::new(f));
    }

    /// Every connection, including the first (which follows the page's own
    /// startup pull and owes nothing).
    pub fn on_open(&self, f: impl Fn() + 'static) {
        self.open_listeners.borrow_mut().push(Box::new(f));
    }

    /// One verb request on the open socket. Errors say which verb and why, the
    /// same text the HTTP bridge produced, so callers' messages do not change.
    pub async fn request(self: &Rc<Self>, verb: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        // A verb issued at startup races the handshake (the socket object
        // exists before it is OPEN, and sending then throws).
        let open = self
            .sock
            .borrow()
            .as_ref()
            .is_some_and(|s| s.ready_state() == WebSocket::OPEN);
        if !open {
            let (tx, rx) = futures_channel::oneshot::channel();
            self.open_waiters.borrow_mut().push(tx);
            rx.await.map_err(|_| format!("{verb}: link closed"))?;
        }
        let frame = {
            let sock = self.sock.borrow();
            let Some(sock) = sock.as_ref() else {
                return Err(format!("{verb}: socket down"));
            };
            let id = self.next_id.get().wrapping_add(1);
            self.next_id.set(id);
            let (tx, rx) = futures_channel::oneshot::channel();
            self.pending.borrow_mut().insert(id, tx);
            let body = serde_json::json!({ "id": id, "verb": verb, "args": args });
            if let Err(e) = sock.send_with_str(&body.to_string()) {
                self.pending.borrow_mut().remove(&id);
                return Err(format!("{verb}: send: {}", js_err(&e)));
            }
            rx
        };
        frame.await.map_err(|_| format!("{verb}: link closed"))
    }
}

// The one socket the page keeps: a `thread_local` because wasm is
// single-threaded and every module that issues a verb wants it without
// threading an `Rc` through the view tree.
thread_local! {
    static LINK: RefCell<Option<Rc<WsLink>>> = const { RefCell::new(None) };
}

/// Register the page's link (once, at startup).
pub fn set_link(link: Rc<WsLink>) {
    LINK.with(|c| *c.borrow_mut() = Some(link));
}

/// A verb, sent over the page's socket. `Err` carries the verb's own error
/// text — `{"ok":false,"err":…}` is not a transport failure and must read like
/// the failure the CLI prints.
pub async fn call(verb: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(link) = LINK.with(|c| c.borrow().clone()) else {
        return Err(format!("{verb}: socket down"));
    };
    let v = link.request(verb, args).await?;
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        return Ok(v);
    }
    let err = v
        .get("err")
        .and_then(|x| x.as_str())
        .unwrap_or("unknown")
        .to_string();
    Err(format!("{verb}: {err}"))
}

/// A JS error as text (no Display on the web-sys error types).
fn js_err(e: &JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}
