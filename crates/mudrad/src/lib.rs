//! mudrad — the single control point for mudra browser mode (Rust, R1).
//!
//! Module map (PLAN §11 deliverables; each lands with its blood-lesson
//! tests ported from the Python tree, which stays as the behavioral
//! spec until R2):
//!
//! - `store`    — MudraStore open + state transitions (writes bump epoch)
//!   (the mudra-store crate; SCHEMA.md is the layout contract)
//! - `wm`       — the window-manager seam: windows/workspaces/width in neutral
//!   terms, niri as the one backend, detected at startup; with no backend the
//!   window verbs answer in words and browsing is untouched
//! - `os`       — the operating-system seam: process control (death signal,
//!   /proc liveness, cmdline), singleton lock, session env, data/config dirs,
//!   browser binary. Linux is the one implementation; `Unsupported` answers the
//!   rest in words, and a Windows module plugs in at `platform()`
//! - `spawn`    — chromium launch: PDEATHSIG, SingletonLock recovery,
//!   WAYLAND env injection, 5 extension cache points, dev_mode
//! - `cdp`      — CDP over WS: single-reader routing, /json* framed GETs
//!   (Content-Length, never EOF-wait — the chromium keep-alive lesson)
//! - `watch`    — per-instance WatchSession: stepped API so the store
//!   lock never spans an await (baseline/event/teardown)
//! - `control`  — HTTP verbs /open /add /close_page /close_ctx /ctx
//!   (/tag /tags /pages /focus_page /ctx_status) over the Runtime seam
//! - `config`   — KDL loader: two-layer merge, per-key keybindings,
//!   typed int reads (port of mudralib/config.py)
//! - `daemon`   — assembly: flock singleton, env gate, control/static/WS
//!   servers, watcher scheduler, capsule SSR passthrough
//! - `delta`    — the panel push: what a write burst touched, shaped into the
//!   rows `/forest` and `/ctx_pages` serve (ADR-console-delta-push)
//! - `host`     — extension host: induction sessions over stdio (ADR-
//!   extension-protocol): spawn+PDEATHSIG, initialize/hello, event-log
//!   fan-out on epoch changes, host:invoke frames routed to run_verb

// Unit tests may use the unwrap/panic vocabulary the production targets are
// denied (a panicking test is a failing test). `cfg(test)` is on only for this
// crate's own test build; `tests/` crates set the same line at their own root.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unwrap_in_result,
        clippy::panic_in_result_fn
    )
)]
pub mod cdp;
pub mod config;
pub mod control;
pub mod daemon;
pub mod delta;
pub mod export;
pub mod host;
pub mod interchange;
pub mod os;
pub mod pages;
pub mod resume;
pub mod runtime;
pub mod spawn;
pub mod watch;
pub mod wm;

pub fn _r1_skeleton() {
    // The crate family starts here; SCHEMA.md is implemented in mudra-store.
    let _ = mudra_store::url_site("https://example.com/a/b");
}
