//! The panel's push link: one WebSocket to mudrad's frame endpoint, used for
//! the ONLY push — a delta frame carrying the rows a write moved
//! (ADR-console-delta-push). Reads and writes ride the :8899 verb table; this
//! socket never answers a command, and it never carries a query either (the
//! slice-1 bare KV plane was retired in slice 2b).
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
//!
//! What stays here is everything JS-lifecycle: socket construction, the
//! 800 ms reconnect backoff, and the epoch dedupe. What went away is the
//! assumption that a number is all a push can say.

use std::cell::{Cell, RefCell};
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
}

/// Push-list callback bags.
type Listeners<T> = RefCell<Vec<Box<dyn Fn(T)>>>;

/// Connection lifecycle + the push frames. Rc/RefCell by construction: wasm is
/// main-thread only, no atomics.
pub struct WsLink {
    delta_listeners: Listeners<Delta>,
    stale_listeners: Listeners<u64>,
    resync_listeners: Listeners<u64>,
    open_listeners: RefCell<Vec<Box<dyn Fn()>>>,
    last_epoch: RefCell<u64>,
    /// False until the connection's hello lands: an unprimed link orders the
    /// first frame instead of acting on it (the page's own pull covers it).
    primed: Cell<bool>,
    url: String,
}

impl WsLink {
    pub fn connect(url: &str) -> Rc<Self> {
        let link = Rc::new(Self {
            delta_listeners: RefCell::new(Vec::new()),
            stale_listeners: RefCell::new(Vec::new()),
            resync_listeners: RefCell::new(Vec::new()),
            open_listeners: RefCell::new(Vec::new()),
            last_epoch: RefCell::new(0),
            primed: Cell::new(false),
            url: url.to_string(),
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
                for l in s.open_listeners.borrow().iter() {
                    l();
                }
            }
        })
        .into_js_value();
        sock.set_onopen(Some(on_open.unchecked_ref()));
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
                s.schedule_reconnect();
            }
        })
        .into_js_value();
        sock.set_onclose(Some(on_close.unchecked_ref()));
    }

    fn schedule_reconnect(self: &Rc<Self>) {
        // 800ms backoff, mirroring the retired JS client
        let weak = Rc::downgrade(self);
        let cb = Closure::<dyn Fn()>::new(move || {
            if let Some(s) = weak.upgrade() {
                s.open();
            }
        });
        // Same wasm32 invariant as `from_location`: a document script always has
        // a window; the reconnect timer has nowhere else to be armed.
        #[allow(clippy::expect_used)]
        let win = web_sys::window().expect("no window");
        if win
            .set_timeout_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), 800)
            .is_err()
        {
            cb.forget(); // timer never armed: do not drop a leaked JS reference
        }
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
        let epoch = v.get("epoch").and_then(|x| x.as_u64()).unwrap_or(0);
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
        if pages.is_empty() && gone.is_empty() && roots.is_empty() {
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
        };
        for l in self.delta_listeners.borrow().iter() {
            l(delta.clone());
        }
    }

    pub fn on_delta(&self, f: impl Fn(Delta) + 'static) {
        self.delta_listeners.borrow_mut().push(Box::new(f));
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
}
