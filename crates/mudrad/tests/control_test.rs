//! Control verb tests — behavior ported from the Python mudrad handler
//! and ops.py, with the machine side behind the `Runtime` seam (a `Fake`
//! that records calls and answers target probes). State assertions
//! read the real fjall store; effect assertions read the recorded call
//! list. Run: `cargo test -p mudrad --test control_test`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudra_store::{Instance, InstanceKey, MudraStore, PageKey, Tag, TagKey, state};
use mudrad::control::Controller;
use mudrad::runtime::Runtime;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Recorded effect, in call order.
#[derive(Debug, PartialEq, Clone)]
enum Call {
    LaunchNew {
        ctx: String,
        url: String,
        proxy: Option<String>,
    },
    LaunchJoin {
        ctx: String,
        url: String,
    },
    CloseTarget {
        port: u16,
        target: String,
    },
    Activate {
        port: u16,
        target: String,
    },
    Kill(u32),
    FocusWindow {
        pid: u32,
    },
    ApplyWidth {
        pid: u32,
        prop: f64,
    },
    Notify(u64),
    Shot {
        port: u16,
        target: String,
    },
    Page {
        port: u16,
        target: String,
        method: String,
    },
    Wm(String),
    Panel,
}

/// The fake is also its own window-manager backend: a test that wants different
/// WM behaviour (refuses a move, has no columns) overrides the method instead of
/// reaching for a compositor.
impl mudrad::wm::Wm for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn capabilities(&self) -> &'static [mudrad::wm::Capability] {
        &[
            mudrad::wm::Capability::Windows,
            mudrad::wm::Capability::Workspaces,
            mudrad::wm::Capability::Width,
        ]
    }
    fn snapshot(&mut self) -> Result<mudrad::wm::WmSnapshot, String> {
        Ok(self.snapshot.clone())
    }
    fn focus(&mut self, win: mudrad::wm::WmId) -> Result<(), String> {
        self.calls.push(Call::Wm(format!("focus {win}")));
        Ok(())
    }
    fn move_to_workspace(&mut self, win: mudrad::wm::WmId, workspace: &str) -> Result<(), String> {
        self.calls
            .push(Call::Wm(format!("move {win} -> {workspace}")));
        Ok(())
    }
    fn set_width(&mut self, win: mudrad::wm::WmId, proportion: f64) -> Result<(), String> {
        self.calls
            .push(Call::Wm(format!("width {win} {proportion}")));
        Ok(())
    }
}

struct Fake {
    calls: Vec<Call>,
    /// (port, targetId) pairs the fake browser currently answers on /json.
    live_targets: HashSet<(u16, String)>,
    /// pid the fake launch_new returns (caller chooses before the verb).
    next_pid: u32,
    /// what the fake screenshot answers (None = "no live page" per the
    /// seam contract; Some(data url) = a capture).
    shot_answer: Option<String>,
    /// page_command answers: (method -> result JSON); missing = Ok(None)
    /// (target not live), matching the seam's "no page" contract.
    page_answers: std::collections::HashMap<String, serde_json::Value>,
    /// the window-manager snapshot the fake serves (default: empty windows).
    snapshot: mudrad::wm::WmSnapshot,
    /// /json rows list_targets answers.
    targets: Vec<serde_json::Value>,
    dev: bool,
    panel_pids: u32,
    /// extension_popup_url's answer (None = the ctx never loaded that dir).
    popup: Option<String>,
}

impl Fake {
    fn new() -> Self {
        Fake {
            calls: Vec::new(),
            live_targets: HashSet::new(),
            next_pid: std::process::id(),
            shot_answer: None,
            page_answers: std::collections::HashMap::new(),
            snapshot: mudrad::wm::WmSnapshot::default(),
            targets: Vec::new(),
            dev: false,
            panel_pids: 0,
            popup: None,
        }
    }
    fn take_calls(&mut self) -> Vec<Call> {
        std::mem::take(&mut self.calls)
    }
}

impl Runtime for Fake {
    // no browser exists under a temp tree, so adoption never fires in tests
    fn profile_dir(&self, ctx: &str) -> std::path::PathBuf {
        std::path::PathBuf::from("/nonexistent-profiles").join(ctx)
    }

    fn launch_new(
        &mut self,
        ctx: &str,
        url: &str,
        _port: u16,
        proxy: Option<&str>,
        _ext: Option<&str>,
    ) -> Result<u32, String> {
        self.calls.push(Call::LaunchNew {
            ctx: ctx.into(),
            url: url.into(),
            proxy: proxy.map(str::to_string),
        });
        Ok(self.next_pid)
    }
    fn launch_join(
        &mut self,
        ctx: &str,
        url: &str,
        _proxy: Option<&str>,
        _ext: Option<&str>,
    ) -> Result<(), String> {
        self.calls.push(Call::LaunchJoin {
            ctx: ctx.into(),
            url: url.into(),
        });
        Ok(())
    }
    fn close_target(&mut self, port: u16, target_id: &str) -> Result<(), String> {
        self.calls.push(Call::CloseTarget {
            port,
            target: target_id.into(),
        });
        Ok(())
    }
    fn activate_target(&mut self, port: u16, target_id: &str) -> Result<(), String> {
        self.calls.push(Call::Activate {
            port,
            target: target_id.into(),
        });
        Ok(())
    }
    /// No tabs in a fake: a collected page keeps its row and takes the capture
    /// task's error path, which is the same shape a dead browser leaves.
    fn open_target(&mut self, _port: u16, _url: &str) -> Result<String, String> {
        Err("no tabs in a fake".into())
    }
    fn target_exists(&mut self, port: u16, target_id: &str) -> bool {
        self.live_targets.contains(&(port, target_id.to_string()))
    }
    fn kill(&mut self, pid: u32) -> Result<(), String> {
        self.calls.push(Call::Kill(pid));
        Ok(())
    }
    fn focus_window(&mut self, pid: u32, _title: &str, _url: &str) {
        self.calls.push(Call::FocusWindow { pid });
    }
    fn apply_site_width(&mut self, pid: u32, proportion: f64) {
        self.calls.push(Call::ApplyWidth {
            pid,
            prop: proportion,
        });
    }
    fn notify(&mut self, epoch: u64) {
        self.calls.push(Call::Notify(epoch));
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        self.calls.push(Call::LaunchJoin {
            ctx: String::new(),
            url: url.into(),
        });
        Ok(())
    }

    fn page_report(
        &mut self,
        _port: u16,
        _target_id: &str,
    ) -> Option<(mudrad::runtime::PageStage, String)> {
        // the fake has no page to look at
        None
    }

    fn thumb(
        &mut self,
        _port: u16,
        _target_id: &str,
        _width: f64,
        _quality: u8,
    ) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    fn screenshot(&mut self, port: u16, target_id: &str) -> Result<Option<String>, String> {
        self.calls.push(Call::Shot {
            port,
            target: target_id.into(),
        });
        Ok(self.shot_answer.clone())
    }
    fn page_command(
        &mut self,
        port: u16,
        target_id: &str,
        method: &str,
        _params: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, String> {
        self.calls.push(Call::Page {
            port,
            target: target_id.into(),
            method: method.into(),
        });
        Ok(self.page_answers.get(method).cloned())
    }
    fn list_targets(&mut self, port: u16) -> Result<Vec<serde_json::Value>, String> {
        let _ = port;
        Ok(self.targets.clone())
    }
    fn wm(&mut self) -> &mut dyn mudrad::wm::Wm {
        self
    }
    fn set_dev_mode(&mut self, on: bool) {
        self.dev = on;
    }
    fn extension_popup_url(
        &mut self,
        _ctx: &str,
        _dir: &std::path::Path,
    ) -> Result<Option<String>, String> {
        Ok(self.popup.clone())
    }
    fn launch_panel(&mut self) -> Result<u32, String> {
        self.calls.push(Call::Panel);
        self.panel_pids += 1;
        Ok(900_000 + self.panel_pids)
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    store: MudraStore,
    rt: Fake,
    /// what `mudra vault` would find under <data>/extensions (None = nothing).
    vault_dir: Option<std::path::PathBuf>,
    /// The two hand-off queues the verbs fill for the watcher, kept across
    /// calls so a test can read what a verb queued.
    pending: Vec<mudrad::watch::PendingParent>,
    revive: Vec<mudrad::watch::PendingRevive>,
    /// `/collect`'s rows waiting for a background look.
    collect: Vec<mudrad::control::CollectJob>,
    /// The channel every window listens on: a test keeps the receiver and reads
    /// what a write announced.
    cfg_tx: tokio::sync::broadcast::Sender<Value>,
    cfg_rx: tokio::sync::broadcast::Receiver<Value>,
}

impl Harness {
    fn new() -> Harness {
        let dir = tempfile::TempDir::new().unwrap();
        let store = MudraStore::open(dir.path()).unwrap();
        // the daemon layer the export verbs read: a global rule and one site
        // rule, so both resolution and the write path have something to prove
        let cfg = format!(
            "extract {{\n    dir \"{}\"\n    \"mp.weixin.qq.com\" {{ images \"drop\" }}\n}}\n",
            dir.path().join("out").display()
        );
        std::fs::write(dir.path().join("config.kdl"), cfg).unwrap();
        // The export verbs resolve their data directory through `mudra_home`;
        // without this the test writes notes (and the export record) into the
        // reader's real `~/.local/share/mudra`.
        mudrad::spawn::set_home(dir.path().join("home"));
        let (cfg_tx, cfg_rx) = tokio::sync::broadcast::channel(16);
        Harness {
            _dir: dir,
            store,
            rt: Fake::new(),
            vault_dir: None,
            pending: Vec::new(),
            revive: Vec::new(),
            collect: Vec::new(),
            cfg_tx,
            cfg_rx,
        }
    }

    /// What the last successful write announced, or `None` when it said nothing.
    fn announced(&mut self) -> Option<Value> {
        self.cfg_rx.try_recv().ok()
    }

    /// Run one verb. The split borrow (store / rt) is why Controller is
    /// built per call.
    fn verb(&mut self, path: &str, body: Value) -> Result<Value, String> {
        let Harness {
            store,
            rt,
            vault_dir,
            pending,
            revive,
            collect,
            cfg_tx,
            ..
        } = self;
        let config = self._dir.path().join("config.kdl");
        // the same floor the daemon snapshots at start: the file's value, read fresh
        let cfg_floor = mudrad::config::load(
            &config,
            std::path::Path::new("/nonexistent-user.kdl"),
            std::path::Path::new("/nonexistent-local.kdl"),
        )
        .unwrap_or(Value::Null);
        let mut c = Controller {
            store,
            rt,
            pending,
            revive,
            collect,
            vault_dir: vault_dir.clone(),
            proxy: None,
            config_default: &config,
            config_user: std::path::Path::new("/nonexistent-user.kdl"),
            config_local: std::path::Path::new("/nonexistent-local.kdl"),
            excluded: Vec::new(),
            cfg_floor: &cfg_floor,
            cfg_tx,
        };
        c.handle(path, &body)
    }

    fn calls(&mut self) -> Vec<Call> {
        self.rt.take_calls()
    }
}

#[test]
fn a_setting_write_announces_only_the_key_it_moved() {
    let mut h = Harness::new();
    h.verb("/setting_set", json!({"key": "statusHeight", "value": "18"}))
        .unwrap();
    let a = h.announced().expect("a write says what it did");
    let cfg = a["config"].as_object().expect("a config patch");
    assert_eq!(cfg.len(), 1, "one key, not the whole config: {a}");
    assert_eq!(cfg["statusHeight"], json!(18));
}

#[test]
fn a_section_reset_hands_its_keys_back_to_the_file() {
    let mut h = Harness::new();
    // the section's defaults are the FILE's: this harness config carries one
    std::fs::write(
        h._dir.path().join("config.kdl"),
        "default {\n    status {\n        height 20\n    }\n}\n",
    )
    .unwrap();
    h.verb("/setting_set", json!({"key": "statusHeight", "value": "18"}))
        .unwrap();
    let _ = h.announced();

    let r = h.verb("/setting_reset", json!({"group": "status"})).unwrap();
    assert_eq!(r["cleared"], json!(["statusHeight"]), "{r}");
    let a = h.announced().expect("the reset says what came back");
    assert_eq!(
        a["config"]["statusHeight"],
        json!(20),
        "the file's value, not the code's default: {a}"
    );
    let ls = h.verb("/setting_ls", json!({})).unwrap();
    let row = ls["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == "statusHeight")
        .expect("the row is still there");
    assert_eq!(row["value"], json!("20"), "the section reads the file again");
    assert!(row["override"].is_null(), "and holds no override: {row}");
}

#[test]
fn a_group_that_is_not_a_section_is_refused() {
    let mut h = Harness::new();
    assert!(h.verb("/setting_reset", json!({"group": "nope"})).is_err());
}

/// Seed: situation root + `work` leaf; a running instance for `work`
/// with one open page (target T1 at https://a.test).
fn seeded(h: &mut Harness) -> InstanceKey {
    let sit = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &sit,
            &Tag {
                name: "situation".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let work = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &work,
            &Tag {
                name: "work".into(),
                parent_id: sit.id as i32,
                isolated: 1,
                ..Default::default()
            },
        )
        .unwrap();

    let k = InstanceKey {
        id: h.store.next_id(state::INSTANCE_ID).unwrap() as u32,
    };
    h.store
        .instances
        .put(
            &k,
            &Instance {
                profile: "work".into(),
                port: 9301,
                pid: std::process::id(),
                running: 1,
                proxy: "http://p:1".into(),
                extensions: "/e1".into(),
            },
        )
        .unwrap();
    h.store
        .sync_targets(
            k.id,
            &[mudra_store::TargetInfo {
                target_id: "T1".into(),
                url: "https://a.test/page".into(),
                title: "Alpha".into(),
                opener_id: String::new(),
            }],
            1000,
            false,
        )
        .unwrap();
    k
}

// ================= open =================

#[test]
fn open_without_url_is_an_error() {
    let mut h = Harness::new();
    assert_eq!(h.verb("/open", json!({})), Err("need url".into()));
    assert!(h.calls().is_empty());
}

#[test]
fn open_joins_a_live_instance_without_touching_the_store() {
    // Contract: alive -> --app join (no debug port, proxy/ext from the row),
    // no new instance row, pages untouched until the watcher reports.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    let epoch_before = h.store.epoch().unwrap();

    let r = h.verb("/open", json!({"url": "https://b.test"})).unwrap();
    assert_eq!(r["mode"], "joined");
    assert_eq!(r["port"], 9301);
    assert_eq!(
        h.calls(),
        vec![Call::LaunchJoin {
            ctx: "work".into(),
            url: "https://b.test".into()
        }]
    );
    assert_eq!(
        h.store.epoch().unwrap(),
        epoch_before,
        "the join itself writes no state"
    );
    // the page is NOT recorded here — CDP/watcher owns the row lifecycle
    assert_eq!(h.store.pages_of_instance(k.id, false).unwrap().len(), 1);
}

#[test]
fn open_creates_an_instance_when_none_exists() {
    // Contract: no row -> new debug-port instance; row recorded running,
    // port in 9200.. range; url bare -> https normalized.
    let mut h = Harness::new();
    let sit = TagKey { id: 1 };
    h.store
        .tags
        .put(
            &sit,
            &Tag {
                name: "situation".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let r = h
        .verb("/open", json!({"url": "example.com", "ctx": "inbox"}))
        .unwrap();
    assert_eq!(r["mode"], "new");
    assert_eq!(r["ctx"], "inbox");
    let port = r["port"].as_u64().unwrap() as u16;
    assert!((9200..9400).contains(&port));
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::LaunchNew { ctx, url, proxy: None } if ctx == "inbox" && url == "https://example.com"),
        "{calls:?}"
    );
    let (_, inst) = h
        .store
        .instance_for_context("inbox")
        .expect("store read")
        .expect("row written");
    assert_eq!(inst.running, 1);
    assert_eq!(inst.port as u16, port);
}

#[test]
fn open_treats_an_empty_ctx_as_absent() {
    // A caller that has not resolved its context yet sends `ctx: ""`. That must
    // fall back to the current context, not become a context: the empty name
    // built the path `profiles/` (join("")) and every such window shared the
    // root profile -- which is why extension caches were cleared on a profile no
    // browser used, and the window kept running a stale or broken worker.
    let mut h = Harness::new();
    let sit = TagKey { id: 1 };
    h.store
        .tags
        .put(
            &sit,
            &Tag {
                name: "situation".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let inbox = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &inbox,
            &Tag {
                name: "inbox".into(),
                parent_id: sit.id as i32,
                ..Default::default()
            },
        )
        .unwrap();
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "inbox")
        .unwrap();

    let r = h
        .verb("/open", json!({"url": "https://z.test", "ctx": ""}))
        .unwrap();
    assert_eq!(r["mode"], "new");
    assert_eq!(
        r["ctx"], "inbox",
        "empty ctx resolves like an absent one: {r}"
    );
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::LaunchNew { ctx, .. } if ctx == "inbox"),
        "{calls:?}"
    );
}

#[test]
fn open_replaces_a_dead_instance_row_and_carries_config() {
    // Contract (the zombie-join blood lesson): DB running=1 alone never
    // means alive — pid liveness decides. A dead row is replaced by a new
    // debug-port instance reusing the row (same id, extensions). The proxy on
    // that old row is deliberately ignored now: it is a launch setting from
    // config.kdl, and every context shares it.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    // kill the liveness: pid -> nonexistent, running flag left at 1
    let mut inst = h.store.instances.get_row(&k).unwrap().unwrap();
    inst.pid = u32::MAX;
    h.store.instances.put(&k, &inst).unwrap();
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();

    let r = h.verb("/open", json!({"url": "https://c.test"})).unwrap();
    assert_eq!(r["mode"], "new", "a dead pid must never be joined");
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::LaunchNew { proxy: None, .. }),
        "the stale row proxy must not be launched with: {calls:?}"
    );
    let (k2, inst2) = h.store.instance_for_context("work").unwrap().unwrap();
    assert_eq!(k2, k, "old row reused (id stable)");
    assert_ne!(inst2.pid, u32::MAX);
    assert_eq!(inst2.extensions, "/e1", "extensions carried");
}

#[test]
fn launch_takes_the_proxy_from_the_controller_not_the_row() {
    // `browser { proxy … }` reaches every new window, dead row or not — the
    // row no longer has a say (a store rebuild used to lose it).
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    let mut pending = Vec::new();
    let mut revive = Vec::new();
    let mut collect: Vec<mudrad::control::CollectJob> = Vec::new();
    let config = h._dir.path().join("config.kdl");
    let (cfg_tx, _cfg_rx) = tokio::sync::broadcast::channel(8);
    let cfg_floor = mudrad::config::load(
        &config,
        std::path::Path::new("/nonexistent-user.kdl"),
        std::path::Path::new("/nonexistent-local.kdl"),
    )
    .unwrap_or(Value::Null);
    let mut c = Controller {
        store: &mut h.store,
        rt: &mut h.rt,
        pending: &mut pending,
        revive: &mut revive,
        collect: &mut collect,
        vault_dir: h.vault_dir.clone(),
        proxy: Some("127.0.0.1:7890".into()),
        config_default: &config,
        config_user: std::path::Path::new("/nonexistent-user.kdl"),
        config_local: std::path::Path::new("/nonexistent-local.kdl"),
        excluded: Vec::new(),
        cfg_floor: &cfg_floor,
        cfg_tx: &cfg_tx,
    };
    c.handle("/add", &json!({"url": "https://x.test", "ctx": "work"}))
        .unwrap();
    let r = c
        .handle("/open", &json!({"url": "https://y.test", "ctx": "inbox"}))
        .unwrap();
    assert_eq!(r["mode"], "new");
    let calls = h.rt.take_calls();
    // add joins (no spawn); the open of a fresh context spawns with the proxy
    assert!(
        matches!(&calls[0], Call::LaunchJoin { .. }),
        "add must join, not spawn: {calls:?}"
    );
    assert!(
        matches!(&calls[1], Call::LaunchNew { proxy: Some(p), .. } if p == "127.0.0.1:7890"),
        "{calls:?}"
    );
}

#[test]
fn open_applies_remembered_site_width() {
    // Contract (spawn side effect): a known site's proportion goes to the
    // window manager exactly on the NEW-instance path.
    let mut h = Harness::new();
    let swk = mudra_store::SiteWidthKey { id: 1 };
    h.store
        .site_widths
        .put(
            &swk,
            &mudra_store::SiteWidth {
                site: "news.ycombinator.com".into(),
                proportion: okm_core::Quant::<4>::new(0.618),
            },
        )
        .unwrap();
    let r = h
        .verb(
            "/open",
            json!({"url": "https://news.ycombinator.com/item?id=1", "ctx": "inbox"}),
        )
        .unwrap();
    let pid = r["pid"].as_u64().unwrap() as u32;
    let calls = h.calls();
    assert!(
        calls.contains(&Call::ApplyWidth { pid, prop: 0.618 }),
        "{calls:?}"
    );
}

// ================= add =================

#[test]
fn add_never_spawns_silently() {
    // Contract: /add requires a live instance; otherwise a named error
    // pointing at /open (Python: "use open first").
    let mut h = Harness::new();
    let e = h
        .verb("/add", json!({"url": "https://x.test", "ctx": "work"}))
        .unwrap_err();
    assert!(e.contains("not running; use open first"), "{e}");
    assert!(h.calls().is_empty());
}

#[test]
fn add_joins_the_live_instance() {
    let mut h = Harness::new();
    seeded(&mut h);
    let r = h
        .verb("/add", json!({"url": "https://x.test", "ctx": "work"}))
        .unwrap();
    assert_eq!(r["mode"], "joined");
    assert_eq!(
        h.calls(),
        vec![Call::LaunchJoin {
            ctx: "work".into(),
            url: "https://x.test".into()
        }]
    );
}

// ================= close_page / close_ctx =================

#[test]
fn close_page_targets_the_matching_open_page() {
    // Contract: query matches url OR title (substring), close request
    // goes to the debug port; the ROW teardown happens on the watcher's
    // destroyed event, not here (single close path).
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let r = h
        .verb("/close_page", json!({"query": "a.test", "ctx": "work"}))
        .unwrap();
    assert_eq!(r["closed"], "https://a.test/page");
    assert_eq!(
        h.calls(),
        vec![Call::CloseTarget {
            port: 9301,
            target: "T1".into()
        }]
    );
    assert_eq!(
        h.store.pages_of_instance(k.id, false).unwrap()[0]
            .1
            .closed_at,
        0,
        "row untouched by the verb"
    );
    assert!(
        h.verb("/close_page", json!({"query": "nomatch", "ctx": "work"}))
            .is_err()
    );
}

#[test]
fn close_ctx_kills_the_process() {
    // Contract: kill by pid; teardown follows via the watcher.
    let mut h = Harness::new();
    seeded(&mut h);
    let pid = std::process::id();
    h.verb("/close_ctx", json!({"ctx": "work"})).unwrap();
    assert_eq!(h.calls(), vec![Call::Kill(pid)]);
}

// ================= ctx =================

#[test]
fn ctx_switch_validates_and_notifies() {
    // Contract: situation leaf only; success writes state + one notify.
    let mut h = Harness::new();
    seeded(&mut h);
    let r = h.verb("/ctx", json!({"ctx": "work"})).unwrap();
    assert_eq!(r["ctx"], "work");
    assert_eq!(h.store.state_text(state::CURRENT_CONTEXT).unwrap(), "work");
    let calls = h.calls();
    assert!(matches!(&calls[..], [Call::Notify(_)]));
    assert_eq!(
        h.verb("/ctx", json!({"ctx": "nope"})),
        Err("not a situation leaf: \"nope\"".into())
    );
}

// ================= tag / tags =================

#[test]
fn tag_toggles_through_tab_resolution() {
    // Contract: tabId resolves ctx via the live-target probe; toggle
    // flips added/removed and notifies the new epoch.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let t = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &t,
            &Tag {
                name: "unread".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    h.rt.live_targets.insert((9301, "123".into())); // extension tabId

    let r = h
        .verb(
            "/tag",
            json!({"tabId": "123", "url": "https://a.test/page", "tag": "unread"}),
        )
        .unwrap();
    assert_eq!(r["action"], "added");
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    assert_eq!(h.store.tags_of_page(&pk).unwrap(), vec![t.clone()]);
    assert!(h.calls().iter().any(|c| matches!(c, Call::Notify(_))));

    let r = h
        .verb(
            "/tag",
            json!({"tabId": "123", "url": "https://a.test/page", "tag": "unread"}),
        )
        .unwrap();
    assert_eq!(r["action"], "removed");
    assert!(h.store.tags_of_page(&pk).unwrap().is_empty());
    let _ = k;

    assert!(
        h.verb(
            "/tag",
            json!({"tabId": "123", "url": "https://a.test/page", "tag": "ghost"})
        )
        .is_err(),
        "unknown tag"
    );
}

#[test]
fn tags_drills_root_and_named_parent() {
    let mut h = Harness::new();
    seeded(&mut h); // situation -> work
    let inbox = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &inbox,
            &Tag {
                name: "inbox".into(),
                parent_id: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let root = h.verb("/tags", json!({})).unwrap();
    assert_eq!(root["tags"], json!(["situation"]));
    let under = h.verb("/tags", json!({"parent": "situation"})).unwrap();
    assert_eq!(under["tags"], json!(["work", "inbox"]));
}

// ================= pages / focus / ctx_status =================

#[test]
fn pages_lists_open_rows_across_contexts() {
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let _ = PageKey { id: 0 };
    let r = h.verb("/pages", json!({})).unwrap();
    let list = r["pages"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["ctx"], "work");
    assert_eq!(list[0]["url"], "https://a.test/page");
    let filtered = h.verb("/pages", json!({"ctx": "inbox"})).unwrap();
    assert_eq!(filtered["pages"].as_array().unwrap().len(), 0);
    let _ = k;
}

#[test]
fn focus_page_acts_on_both_planes() {
    // Contract: CDP activate by (port, targetId) + niri bring-forward by
    // pid (best effort: Fake focus never fails, Real logs and moves on).
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.verb("/focus_page", json!({"page_id": pk.id})).unwrap();
    // the press is recorded where the address bar's ranking lives: one visit,
    // and the row is pushed again so the panel's count moves with it
    let (hits, at) = h.store.history_hits("https://a.test/page").unwrap();
    assert_eq!(hits, 1, "one activation recorded");
    assert!(at > 0, "with the time it happened");
    let pid = std::process::id();
    assert_eq!(
        h.calls(),
        vec![
            Call::Activate {
                port: 9301,
                target: "T1".into()
            },
            Call::FocusWindow { pid },
            // the click changed what the panel shows (the hit count) without
            // touching the page row, so the row is marked dirty for the push
            Call::Notify(2)
        ]
    );
    // the row does not carry the address's visit count any more (the page's own
    // open log replaced it), and focusing is not opening: the count stays 1
    let rows = h.verb("/ctx_pages", json!({"ctx": "work"})).unwrap();
    let row = rows["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == pk.id)
        .cloned()
        .unwrap();
    assert!(row.get("hits").is_none(), "the address's counter is not the page's");
    assert_eq!(row["opens"], 1, "one open; a focus click is not one");
    assert!(row["last_open"].as_u64().unwrap() > 0, "with its instant");
    // closed page -> not found
    h.store.close_target(k.id, "T1", 2000).unwrap();
    assert!(h.verb("/focus_page", json!({"page_id": pk.id})).is_err());
}

#[test]
fn hop_page_walks_the_ring_and_wraps() {
    // The ring is `/pages`' list and it wraps at both ends. The caller says
    // where it stands — an explicit page id, or the chrome tabId the extension
    // sends (which resolves through the store, not through CDP).
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let a = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.store
        .sync_targets(
            k.id,
            &[
                mudra_store::TargetInfo {
                    target_id: "T2".into(),
                    url: "https://b.test".into(),
                    title: "Beta".into(),
                    opener_id: String::new(),
                },
                mudra_store::TargetInfo {
                    target_id: "T3".into(),
                    url: "https://c.test".into(),
                    title: "Gamma".into(),
                    opener_id: String::new(),
                },
            ],
            2000,
            false,
        )
        .unwrap();
    let b = h.store.page_by_target("T2").unwrap().unwrap().0;
    let c = h.store.page_by_target("T3").unwrap().unwrap().0;
    let _ = h.calls();

    let r = h
        .verb("/hop_page", json!({"page_id": a.id, "step": 1}))
        .unwrap();
    assert_eq!(r["focused"], b.id, "next from the first page is the second");
    assert_eq!(r["total"], 3);
    let r = h
        .verb("/hop_page", json!({"page_id": a.id, "step": -1}))
        .unwrap();
    assert_eq!(
        r["focused"], c.id,
        "previous from the first wraps to the last"
    );

    let r = h
        .verb("/hop_page", json!({"tabId": "T2", "step": 1}))
        .unwrap();
    assert_eq!(r["focused"], c.id);
    // the extension's real identity is a chrome tabId (not a target id) plus the
    // page's own url: the url is what resolves
    let r = h
        .verb(
            "/hop_page",
            json!({"tabId": "987654", "url": "https://b.test/", "step": 1}),
        )
        .unwrap();
    assert_eq!(
        r["focused"], c.id,
        "url names the caller when the tab id names nothing"
    );
    let r = h.verb("/hop_page", json!({"step": 1})).unwrap();
    assert_eq!(
        r["focused"], a.id,
        "no caller: forward starts at the first page"
    );
    let r = h.verb("/hop_page", json!({"step": -1})).unwrap();
    assert_eq!(
        r["focused"], c.id,
        "no caller: back starts at the last page"
    );

    assert!(
        h.calls()
            .iter()
            .filter(|c| matches!(c, Call::Activate { .. }))
            .count()
            == 6,
        "every hop is one activate"
    );

    assert!(
        h.verb("/hop_page", json!({"page_id": a.id, "step": 0}))
            .is_err(),
        "step 0 is not a hop"
    );
    h.store.close_target(k.id, "T2", 3000).unwrap();
    h.store.close_target(k.id, "T3", 3000).unwrap();
    assert!(
        h.verb("/hop_page", json!({"page_id": a.id, "step": 1}))
            .is_err(),
        "one page is not a ring"
    );
}

#[test]
fn ctx_status_answers_console_role_without_lookup() {
    let mut h = Harness::new();
    let r = h
        .verb("/ctx_status", json!({"url": "http://127.0.0.1:9299/"}))
        .unwrap();
    assert_eq!(r["role"], "console");
    assert!(r["ctx"].is_null());
    assert_eq!(r["tags"].as_array().unwrap().len(), 0);
    assert_eq!(r["capsules"], "");
    assert!(h.calls().is_empty(), "console short-circuits the probes");
}

#[test]
fn ctx_status_resolves_page_role_with_tag_paths() {
    // Contract (path capsules): tags arrive as full ::-joined paths.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let _ = k;
    h.rt.live_targets.insert((9301, "77".into()));
    let state_root = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &state_root,
            &Tag {
                name: "state".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let unread = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &unread,
            &Tag {
                name: "unread".into(),
                parent_id: state_root.id as i32,
                ..Default::default()
            },
        )
        .unwrap();
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.store.link_page_tag(&pk, &unread).unwrap();
    // The bar's controls read the row it just found: one answer carries the
    // mark and the numbers as well as the tag paths, so a click can name the
    // page without a second lookup.
    h.verb(
        "/set_rank",
        json!({"page_id": pk.id, "axis": "importance", "value": 4}),
    )
    .unwrap();
    h.verb(
        "/set_rank",
        json!({"page_id": pk.id, "axis": "urgency", "value": 2}),
    )
    .unwrap();
    // read first, then pin: pinning keeps the finish it already had (the bar's
    // cycle reaches `pinned` only through `read`, so the pair always agrees)
    h.verb("/set_state", json!({"page_id": pk.id, "state": "read"}))
        .unwrap();
    h.verb("/set_state", json!({"page_id": pk.id, "state": "pinned"}))
        .unwrap();

    let r = h
        .verb(
            "/ctx_status",
            json!({"tabId": "77", "url": "https://a.test/page"}),
        )
        .unwrap();
    assert_eq!(r["role"], "page");
    assert_eq!(r["ctx"], "work");
    assert_eq!(r["tags"], json!(["state::unread"]));
    assert_eq!(r["page_id"], pk.id);
    assert_eq!(r["read"], true);
    assert_eq!(r["pinned"], true);
    assert_eq!(r["importance"], 4);
    assert_eq!(r["urgency"], 2);
    assert_eq!(r["tag_ids"], json!([unread.id]));
    // SSR capsule row from the tag-forest crate (read-only shape: the
    // last segment carries .leaf; the bar drops this string in verbatim)
    assert_eq!(
        r["capsules"],
        "<span class=\"capsule\"><span class=\"seg\">state</span><span class=\"seg leaf\">unread</span></span>"
    );
}

#[test]
fn unknown_endpoint_errors() {
    let mut h = Harness::new();
    assert!(h.verb("/bogus", json!({})).is_err());
}

// ================= R2 slice 2: panel control-plane verbs =================

#[test]
fn forest_shapes_roots_rank_axis_and_paths() {
    // Contract (panel's load()): roots carry root/rank_axis, children
    // carry `::`-joined paths; rank 0 marshals as null (the panel splits
    // plain vs rank nodes on `rank === null`); contexts = situation
    // leaves in id order; current resolves through the same default.
    let mut h = Harness::new();
    let _k = seeded(&mut h); // situation -> work
    let imp = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &imp,
            &Tag {
                name: "importance".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let hi = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &hi,
            &Tag {
                name: "high".into(),
                parent_id: imp.id as i32,
                rank: 3,
                ..Default::default()
            },
        )
        .unwrap();
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();

    let r = h.verb("/forest", json!({})).unwrap();
    assert_eq!(r["current"], "work");
    assert_eq!(r["contexts"], json!(["work"]));
    let forest = r["forest"].as_array().unwrap();
    assert_eq!(forest.len(), 2, "two roots, id order");
    assert_eq!(forest[0]["name"], "situation");
    assert_eq!(forest[0]["rank_axis"], Value::Null);
    assert_eq!(forest[0]["children"][0]["name"], "work");
    assert_eq!(forest[0]["children"][0]["path"], "situation::work");
    assert_eq!(forest[1]["rank_axis"], "★");
    assert_eq!(forest[1]["children"][0]["rank"], 3);
    assert_eq!(forest[1]["children"][0]["path"], "importance::high");
    assert!(h.calls().is_empty(), "reads do not push");
}

#[test]
fn forest_drops_deleted_and_their_subtrees_are_orphan_free() {
    let mut h = Harness::new();
    seeded(&mut h);
    let gone = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &gone,
            &Tag {
                name: "gone".into(),
                parent_id: 1,
                deleted: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let r = h.verb("/forest", json!({})).unwrap();
    let kids = r["forest"][0]["children"].as_array().unwrap();
    assert!(kids.iter().all(|c| c["name"] != "gone"));
}

#[test]
fn ctx_pages_includes_closed_rows_with_tags() {
    // Contract (panel strikes closed rows): open + closed-undeleted all
    // come back, position-ordered, tag_ids and closed flag per row.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    let unread = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &unread,
            &Tag {
                name: "unread".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.store.link_page_tag(&pk, &unread).unwrap();
    // a second page, then close it
    h.store
        .sync_targets(
            k.id,
            &[mudra_store::TargetInfo {
                target_id: "T2".into(),
                url: "https://b.test".into(),
                title: "".into(),
                opener_id: "T1".into(),
            }],
            2000,
            false,
        )
        .unwrap();
    let pk2 = h.store.page_by_target("T2").unwrap().unwrap().0;
    h.store.close_target(k.id, "T2", 3000).unwrap();

    let r = h.verb("/ctx_pages", json!({"ctx": "work"})).unwrap();
    let pages = r["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2);
    let p1 = pages.iter().find(|p| p["id"] == pk.id).unwrap();
    assert_eq!(p1["closed"], false);
    assert_eq!(p1["tag_ids"], json!([unread.id]));
    assert_eq!(p1["title"], "Alpha");
    let p2 = pages.iter().find(|p| p["id"] == pk2.id).unwrap();
    assert_eq!(p2["closed"], true);
    assert_eq!(
        p2["title"], "b.test",
        "a row before its title is named by its host, not by its whole address"
    );
    assert_eq!(p2["parent_id"], pk.id, "openerId backfill rode along");
}

#[test]
fn ctx_pages_lists_closed_rows_after_the_instance_stopped() {
    // The unfiltered list is history, not live state: closing the last window
    // stops the instance (running=0, pid gone), and the panel must keep the
    // row — struck through and reopenable — instead of going blank.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store.close_target(k.id, "T1", 2000).unwrap();
    let mut inst = h.store.instances.get_row(&k).unwrap().unwrap();
    inst.running = 0;
    inst.pid = 0; // the window and its process are gone
    h.store.instances.put(&k, &inst).unwrap();

    let r = h.verb("/ctx_pages", json!({})).unwrap();
    let rows = r["pages"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "a stopped instance still owns its page: {rows:?}"
    );
    assert_eq!(rows[0]["closed"], true);
    assert_eq!(rows[0]["ctx"], "work");
}

#[test]
fn set_tags_replaces_whole_set_and_filters_deleted() {
    let mut h = Harness::new();
    seeded(&mut h);
    let a = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &a,
            &Tag {
                name: "a".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let dead = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &dead,
            &Tag {
                name: "dead".into(),
                parent_id: -1,
                deleted: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.store.link_page_tag(&pk, &dead).unwrap(); // pre-existing link to a deleted tag

    let epoch_before = h.store.epoch().unwrap();
    h.verb(
        "/set_tags",
        json!({"page_id": pk.id, "tag_ids": [a.id, dead.id, 999]}),
    )
    .unwrap();
    assert_eq!(h.store.tags_of_page(&pk).unwrap(), vec![a]);
    assert!(
        h.store.epoch().unwrap() > epoch_before,
        "a replace always invalidates"
    );
    let calls = h.calls();
    assert!(calls.iter().any(|c| matches!(c, Call::Notify(_))));
    // unknown page -> error, no write
    assert!(
        h.verb("/set_tags", json!({"page_id": 4242, "tag_ids": []}))
            .is_err()
    );
}

#[test]
fn create_tag_is_idempotent_under_parent_name() {
    let mut h = Harness::new();
    seeded(&mut h);
    let epoch_before = h.store.epoch().unwrap();
    let r1 = h
        .verb("/create_tag", json!({"parent_id": 1, "name": "deep"}))
        .unwrap();
    let r2 = h
        .verb("/create_tag", json!({"parent_id": 1, "name": "deep"}))
        .unwrap();
    assert_eq!(r1, r2, "same id both times");
    assert_eq!(h.store.tag_by_name("deep").unwrap().len(), 1);
    // created once bumps; the idempotent second call must not notify again
    assert!(h.store.epoch().unwrap() > epoch_before);
    assert_eq!(
        h.calls()
            .iter()
            .filter(|c| matches!(c, Call::Notify(_)))
            .count(),
        1
    );
    assert!(
        h.verb("/create_tag", json!({"parent_id": 1, "name": "  "}))
            .is_err()
    );
}

#[test]
fn close_by_id_marks_row_and_closes_target() {
    // Contract (ops.close_page port): row closed_at set, THEN target
    // closed on the machine; double close is a silent no-op (one write).
    let mut h = Harness::new();
    let _k = seeded(&mut h);
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.verb("/close", json!({"page_id": pk.id})).unwrap();
    let page = h.store.pages.get_row(&pk).unwrap().unwrap();
    assert_ne!(page.closed_at, 0);
    let got = h.calls();
    assert!(
        matches!(&got[..], [Call::CloseTarget { port: 9301, target }, Call::Notify(_)] if target == "T1"),
        "{got:?}"
    );
    // second close: no re-mark, no effect, epoch already moved once
    let epoch = h.store.epoch().unwrap();
    h.verb("/close", json!({"page_id": pk.id})).unwrap();
    assert_eq!(h.store.epoch().unwrap(), epoch, "no-op close stays silent");
    assert!(h.calls().is_empty());
    assert!(h.verb("/close", json!({"page_id": 4242})).is_err());
}

#[test]
fn reopen_routes_through_open_and_rejects_deleted() {
    let mut h = Harness::new();
    seeded(&mut h);
    // close first, then reopen: the URL re-enters via the normal open
    // path (join on the live instance; revive happens later via watcher)
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    h.store.close_target(1, "T1", 2000).unwrap();
    h.verb("/reopen", json!({"page_id": pk.id})).unwrap();
    assert_eq!(
        h.calls(),
        vec![
            // the reopen is an activation: recorded, and pushed
            Call::Notify(3),
            Call::LaunchJoin {
                ctx: "work".into(),
                url: "https://a.test/page".into()
            }
        ]
    );
    // deleted row -> refused
    h.store.delete_page(&pk, 3000).unwrap();
    assert_eq!(
        h.verb("/reopen", json!({"page_id": pk.id})),
        Err("page is deleted".into())
    );
}

#[test]
fn reopen_names_the_clicked_row_and_keeps_its_parent() {
    // Contract: `/reopen` is a click on a ROW. The verb hands that row id to
    // the watcher, so the arriving target revives the clicked row and not a
    // same-url duplicate, and it passes the row's parent along so a rebuild
    // that has to insert still nests the page.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .sync_targets(
            k.id,
            &[mudra_store::TargetInfo {
                target_id: "T2".into(),
                url: "https://b.test".into(),
                title: "Beta".into(),
                opener_id: "T1".into(),
            }],
            1100,
            false,
        )
        .unwrap();
    let parent = h.store.page_by_target("T1").unwrap().unwrap().0;
    let child = h.store.page_by_target("T2").unwrap().unwrap().0;
    assert_eq!(
        h.store.pages.get_row(&child).unwrap().unwrap().parent_id,
        parent.id
    );
    h.store.close_target(k.id, "T1", 2000).unwrap();
    h.store.close_target(k.id, "T2", 2000).unwrap();

    h.verb("/reopen", json!({"page_id": child.id})).unwrap();
    assert_eq!(h.revive.len(), 1, "one click, one row named");
    assert_eq!(h.revive[0].page, child.id, "the clicked row, not the url");
    assert_eq!(h.revive[0].url, "https://b.test");
    assert_eq!(h.revive[0].port, 9301);
    assert_eq!(h.pending.len(), 1, "the parent hand-off rides along");
    assert_eq!(h.pending[0].parent, parent.id);
    assert_eq!(h.pending[0].url, "https://b.test");
}

#[test]
fn delete_requires_closed_first() {
    let mut h = Harness::new();
    seeded(&mut h);
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;
    // open page -> the lifecycle invariant refuses (ops.py parity)
    assert!(h.verb("/delete", json!({"page_id": pk.id})).is_err());
    h.store.close_target(1, "T1", 2000).unwrap();
    h.verb("/delete", json!({"page_id": pk.id})).unwrap();
    assert_ne!(h.store.pages.get_row(&pk).unwrap().unwrap().deleted_at, 0);
    let calls = h.calls();
    assert!(calls.iter().any(|c| matches!(c, Call::Notify(_))));
}

#[test]
fn shot_answers_live_pages_only() {
    // Contract (ui.py _shot port): closed/absent page answers data null
    // with NO runtime call; a live page forwards (port, targetId).
    let mut h = Harness::new();
    seeded(&mut h);
    let pk = h.store.page_by_target("T1").unwrap().unwrap().0;

    h.rt.shot_answer = Some("data:image/png;base64,QUJD".into());
    let r = h.verb("/shot", json!({"page_id": pk.id})).unwrap();
    assert_eq!(r["data"], "data:image/png;base64,QUJD");
    assert_eq!(
        h.calls(),
        vec![Call::Shot {
            port: 9301,
            target: "T1".into()
        }]
    );

    h.store.close_target(1, "T1", 2000).unwrap();
    let r = h.verb("/shot", json!({"page_id": pk.id})).unwrap();
    assert_eq!(r["data"], Value::Null);
    assert!(h.calls().is_empty(), "no round trip for a closed page");
}

// ================= A2: CLI fact-source verbs =================

#[test]
fn contexts_lists_leaves_with_open_counts_and_current_mark() {
    let mut h = Harness::new();
    seeded(&mut h); // situation -> work leaf with one open page
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    let r = h.verb("/contexts", json!({})).unwrap();
    let list = r["contexts"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["leaf"], "work");
    assert_eq!(list[0]["pages"], 1);
    assert_eq!(list[0]["current"], true);
}

#[test]
fn targets_passthroughs_cdp_rows_and_refuses_dead_ctx() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.rt.targets =
        vec![json!({"id": "T1", "type": "page", "title": "Alpha", "url": "https://a.test/page"})];
    let r = h.verb("/targets", json!({"ctx": "work"})).unwrap();
    assert_eq!(r["targets"][0]["targetId"], "T1");
    let e = h.verb("/targets", json!({"ctx": "ghost"})).unwrap_err();
    assert!(e.contains("not running"), "{e}");
}

#[test]
fn focus_finds_by_query_and_acts_on_both_planes() {
    // Contract: ranked recall over the addressing text -> the first hit
    // that is open in this ctx and still live in CDP -> the exact
    // /focus_page path (activate + niri window). The ranking, not the
    // target list order, decides.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    // a second page in the same instance whose addressing text matches
    // more of the query ("alpha two" vs "alpha")
    h.store
        .sync_targets(
            k.id,
            &[mudra_store::TargetInfo {
                target_id: "T2".into(),
                url: "https://a.test/page?t=2".into(),
                title: "Alpha two".into(),
                opener_id: String::new(),
            }],
            1100,
            false,
        )
        .unwrap();
    h.rt.live_targets.insert((9301, "T1".into()));
    h.rt.live_targets.insert((9301, "T2".into()));
    let r = h.verb("/focus", json!({"query": "alpha two"})).unwrap();
    assert_eq!(r["label"], "Alpha two");
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::Activate { port: 9301, target } if target == "T2"),
        "{calls:?}"
    );
    assert!(matches!(&calls[1], Call::FocusWindow { .. }));

    // a dead target is skipped in ranked order: T2 down -> T1 is next
    h.rt.live_targets.remove(&(9301, "T2".into()));
    h.rt.take_calls();
    let r = h.verb("/focus", json!({"query": "alpha"})).unwrap();
    assert_eq!(r["label"], "Alpha");
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::Activate { port: 9301, target } if target == "T1"),
        "{calls:?}"
    );

    h.rt.take_calls();
    let e = h.verb("/focus", json!({"query": "zzz"})).unwrap_err();
    assert!(e.contains("no page matching"), "{e}");
    assert!(h.calls().is_empty(), "a miss must not act");

    // a two-letter fragment is a token like any other: there is no floor
    // left to fall through, and the walk reaches T1 through it (the
    // substring match this replaced reached it too — recall may never be
    // narrower than what it replaced)
    let r = h.verb("/focus", json!({"query": "al"})).unwrap();
    assert_eq!(r["label"], "Alpha");
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::Activate { port: 9301, target } if target == "T1"),
        "{calls:?}"
    );
}

#[test]
fn nav_goto_reloads_the_rightmost_open_page() {
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    h.rt.page_answers
        .insert("Page.navigate".into(), json!({"result": {}}));
    let r = h
        .verb("/nav", json!({"cmd": "goto", "url": "b.test/next"}))
        .unwrap();
    assert_eq!(r["ok"], true);
    let calls = h.calls();
    assert!(
        matches!(&calls[0], Call::Page { port, target, method }
        if *port == 9301 && target == "T1" && method == "Page.navigate"),
        "{calls:?}"
    );
    let _ = k;
    let e = h.verb("/nav", json!({"cmd": "goto"})).unwrap_err();
    assert_eq!(e, "goto needs url");
}

#[test]
fn nav_history_step_jumps_to_the_adjacent_entry() {
    // the ctl._history_step two-step port: read the history, then jump to
    // currentIndex + delta; out-of-range answers an error (no guessing).
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    h.rt.page_answers.insert(
        "Page.getNavigationHistory".into(),
        // the seam hands back the envelope's `result` — the fake answers
        // at that level too (unwrapped), same as Real does
        json!({"currentIndex": 1, "entries": [{"id": 10}, {"id": 11}, {"id": 12}]}),
    );
    h.rt.page_answers
        .insert("Page.navigateToHistoryEntry".into(), json!({"result": {}}));
    let r = h.verb("/nav", json!({"cmd": "back"})).unwrap();
    assert_eq!(r["ok"], true);
    let calls = h.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(
        matches!(&calls[1], Call::Page { method, .. } if method == "Page.navigateToHistoryEntry")
    );

    // index 0 -> back lands on -1: out of range
    h.rt.page_answers.insert(
        "Page.getNavigationHistory".into(),
        json!({"currentIndex": 0, "entries": [{"id": 10}]}),
    );
    let e = h.verb("/nav", json!({"cmd": "back"})).unwrap_err();
    assert_eq!(e, "history step out of range");
}

#[test]
fn col_remember_snaps_and_show_lists_bands() {
    // cmd_col port: focused window -> instance row (pid) -> CDP page
    // (title) -> tile/output ratio -> band -> SiteWidth row.
    let mut h = Harness::new();
    let _k = seeded(&mut h);
    let pid = std::process::id();
    h.rt.snapshot = mudrad::wm::WmSnapshot {
        windows: vec![mudrad::wm::WmWindow {
            id: 7,
            pid,
            title: "Alpha".into(),
            app_id: "chrome-a.test__-Default".into(),
            workspace: Some(1),
            focused: true,
            width: Some(500.0),
        }],
        workspaces: vec![mudrad::wm::WmWorkspace {
            id: 1,
            reference: "1".into(),
            focused: true,
        }],
        output_width: 1000.0,
    };
    h.rt.targets = vec![json!({"id": "T1", "title": "Alpha", "url": "https://a.test/page"})];
    let r = h.verb("/col", json!({"action": "remember"})).unwrap();
    assert_eq!(r["site"], "a.test");
    assert_eq!(r["proportion"], 0.5);
    assert_eq!(r["band"], "1/2");
    let (_, row) = h
        .store
        .site_width("a.test")
        .expect("store read")
        .expect("row written");
    assert_eq!(row.proportion.0, 0.5);

    let show = h.verb("/col", json!({"action": "show"})).unwrap();
    assert_eq!(show["widths"][0]["site"], "a.test");
    let filtered = h
        .verb("/col", json!({"action": "show", "site": "nomatch"}))
        .unwrap();
    assert_eq!(filtered["widths"].as_array().unwrap().len(), 0);
}

#[test]
fn conf_reads_the_proxy_from_the_file_and_refuses_a_per_context_one() {
    // The proxy is a launch setting shared by every context (routing is
    // sing-box's job), so a per-context write is refused rather than stored:
    // a row that only looks authoritative is how the setting vanished before.
    let mut h = Harness::new();
    seeded(&mut h); // work leaf, instance extensions=/e1
    let e = h
        .verb("/conf", json!({"ctx": "work", "proxy": "127.0.0.1:7890"}))
        .unwrap_err();
    assert!(e.contains("config.kdl"), "{e}");
    assert!(e.contains("browser { proxy"), "{e}");

    // the leaf check still owns every other field
    let e = h
        .verb("/conf", json!({"ctx": "nope", "extensions": "/e2"}))
        .unwrap_err();
    assert!(e.contains("not a situation leaf"), "{e}");

    // read: proxy from the launch setting (none in this harness), extensions
    // from the row
    let r = h.verb("/conf", json!({"ctx": "work"})).unwrap();
    assert_eq!(r["proxy"], Value::Null);
    assert_eq!(r["extensions"], "/e1");

    // extensions still write through, and only them
    let r = h
        .verb("/conf", json!({"ctx": "work", "extensions": ""}))
        .unwrap();
    assert_eq!(r["extensions"], Value::Null, "empty clears");
    let (_, inst) = h
        .store
        .instance_for_context("work")
        .expect("store read")
        .expect("row");
    assert_eq!(
        inst.proxy, "http://p:1",
        "the row's proxy column is never touched"
    );
}

#[test]
fn dev_switch_writes_the_slot_and_the_live_seam_flag() {
    let mut h = Harness::new();
    let r = h.verb("/dev", json!({})).unwrap();
    assert_eq!(r["dev"], false);
    let r = h.verb("/dev", json!({"on": "1"})).unwrap();
    assert_eq!(r["dev"], true);
    assert_eq!(h.store.state_text(state::DEV_MODE).unwrap(), "1");
    assert!(
        h.rt.dev,
        "the live Real projection follows without a restart"
    );
    let r = h.verb("/dev", json!({})).unwrap();
    assert_eq!(r["dev"], true);
}

#[test]
fn tag_seed_is_idempotent_and_bumps_only_on_change() {
    let mut h = Harness::new();
    seeded(&mut h); // situation+work already exist: seed fills the rest
    // 2 remaining roots (state, topic) + 3 situation leaves + 4 state kids = 9.
    // importance/urgency/rating are page FIELDS (ns 11) now: no ☆ tag ladders.
    let r = h.verb("/tag_seed", json!({})).unwrap();
    assert_eq!(r["seeded"], 9);
    assert!(
        h.store.tag_by_name("importance").unwrap().is_empty()
            && h.store.tag_by_name("urgency").unwrap().is_empty()
            && h.store.tag_by_name("quality").unwrap().is_empty(),
        "the three axes are not tags any more"
    );
    assert!(h.store.epoch().unwrap() > 0);
    let e_before = h.store.epoch().unwrap();
    h.rt.take_calls();
    let r = h.verb("/tag_seed", json!({})).unwrap();
    assert_eq!(r["seeded"], 0, "a re-run creates nothing");
    assert_eq!(h.store.epoch().unwrap(), e_before, "no-op stays silent");
    assert!(
        h.calls().iter().all(|c| !matches!(c, Call::Notify(_))),
        "no notify for no writes"
    );
}

#[test]
fn tag_set_assigns_removes_and_stays_silent_on_noops() {
    let mut h = Harness::new();
    let _k = seeded(&mut h);
    let pk = PageKey { id: 1 };
    let work = h
        .store
        .tag_by_name("work")
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .0;
    let r = h
        .verb(
            "/tag_set",
            json!({"page_id": 1, "tag_id": work.id, "on": true}),
        )
        .unwrap();
    assert_eq!(r["changed"], true);
    assert!(h.store.tags_of_page(&pk).unwrap().contains(&work));

    h.rt.take_calls();
    let r = h
        .verb(
            "/tag_set",
            json!({"page_id": 1, "tag_id": work.id, "on": true}),
        )
        .unwrap();
    assert_eq!(r["changed"], false);
    assert!(
        h.calls().iter().all(|c| !matches!(c, Call::Notify(_))),
        "idempotent add stays silent"
    );

    let r = h
        .verb(
            "/tag_set",
            json!({"page_id": 1, "tag_id": work.id, "on": false}),
        )
        .unwrap();
    assert_eq!(r["changed"], true);
    assert!(h.store.tags_of_page(&pk).unwrap().is_empty());

    let e = h
        .verb("/tag_set", json!({"page_id": 999, "tag_id": work.id}))
        .unwrap_err();
    assert!(e.contains("page 999 not found"), "{e}");
}

#[test]
fn sort_writes_the_closed_choice() {
    let mut h = Harness::new();
    let r = h.verb("/sort", json!({"kind": "mru"})).unwrap();
    assert_eq!(r["sort"], "mru");
    assert_eq!(h.store.state_text(state::SORT).unwrap(), "mru");
    let e = h.verb("/sort", json!({"kind": "bogus"})).unwrap_err();
    assert!(e.contains("unknown sort kind"), "{e}");
}

#[test]
fn panel_focus_without_a_window_spawns_one() {
    // ui.launch parity: focus-or-spawn is one verb; the status probe and
    // the spawn side share the fake snapshot (no real panel-profile
    // process exists in tests, so cmdline probes answer false).
    let mut h = Harness::new();
    let r = h.verb("/panel", json!({"action": "status"})).unwrap();
    assert_eq!(r["running"], false);

    h.rt.take_calls();
    let r = h.verb("/panel", json!({"action": "focus"})).unwrap();
    assert_eq!(r["spawned"], 900001, "no window up -> spawn fallback");
    assert_eq!(h.store.state_text(state::PANEL_PID).unwrap(), "900001");
    assert!(matches!(h.calls()[0], Call::Panel));
}

#[test]
fn panel_focus_raises_the_existing_window_instead_of_spawning() {
    // The singleton rule: Win+Q (`mudra ui` -> /panel focus) must raise the
    // console that is already up. The window is recognized by process
    // cmdline, so this parks a real process whose argv carries
    // `--user-data-dir=…/panel-profile` and hands its pid to the snapshot —
    // the fake snapshot alone cannot satisfy a /proc probe, which is why
    // this branch went untested and the equality-vs-substring bug shipped.
    let mut h = Harness::new();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "while :; do sleep 1; done"])
        .arg("--user-data-dir=/tmp/mudra-test/panel-profile")
        .spawn()
        .unwrap();
    h.rt.snapshot.windows = vec![mudrad::wm::WmWindow {
        id: 42,
        pid: child.id(),
        title: "console".into(),
        app_id: "chrome-127.0.0.1__-Default".into(),
        workspace: None,
        focused: false,
        width: None,
    }];

    // /proc lags a beat behind spawn (and the suite runs tests in parallel):
    // poll the verb instead of racing the child's argv to appear.
    let mut running = false;
    for _ in 0..100 {
        if h.verb("/panel", json!({"action": "status"})).unwrap()["running"] == true {
            running = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(running, "the panel window is up");

    h.rt.take_calls();
    let r = h.verb("/panel", json!({"action": "focus"})).unwrap();
    let calls = h.calls();
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(r["focused"], 42, "focus the window, do not spawn: {r}");
    assert!(
        !calls.contains(&Call::Panel),
        "a second panel was spawned: {calls:?}"
    );
    assert_eq!(calls, vec![Call::Wm("focus 42".into())]);
}

// ================= markdown export =================

#[test]
fn export_verbs_resolve_rules_and_write_the_file() {
    // The controller owns the split: rules come back per url (site rule over
    // global), the markdown goes out to the configured directory, and the
    // response names the file without leaking the daemon's cwd assumptions.
    let mut h = Harness::new();
    let site = h
        .verb(
            "/extract_rules",
            json!({"url": "https://mp.weixin.qq.com/s/x"}),
        )
        .unwrap();
    assert_eq!(site["rules"]["images"], json!("drop"));
    let plain = h
        .verb("/extract_rules", json!({"url": "https://example.com/a"}))
        .unwrap();
    assert_eq!(
        plain["rules"]["images"],
        json!("keep"),
        "global rule applies"
    );
    assert_eq!(plain["rules"]["minWidth"], json!(120));
    assert!(h.verb("/extract_rules", json!({})).is_err(), "url required");

    // long enough to be a document: the floor refuses what an extractor found
    // almost nothing of (a captcha, a login wall, an error page)
    let body = "# hi\n\n".to_string() + &"正文一句。".repeat(40) + "\n";
    let out = h
        .verb(
            "/export_md",
            json!({
                "url": "https://mp.weixin.qq.com/s/x",
                "title": "标题 / 带*号",
                "markdown": body,
            }),
        )
        .unwrap();
    let path = out["path"].as_str().unwrap_or_default();
    assert!(path.ends_with("标题-带-号.md"), "{path}");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("url: https://mp.weixin.qq.com/s/x"), "{text}");
    assert!(text.contains("# hi\n\n正文一句。"), "{text}");
    let shown = out["display"].as_str().unwrap_or_default();
    assert!(
        shown.starts_with("~/") || shown == path,
        "display shortens HOME, else stays absolute: {shown}"
    );

    // an empty body is refused instead of writing a frontmatter-only file
    assert!(
        h.verb(
            "/export_md",
            json!({"url": "https://x.test", "title": "t", "markdown": "  \n"})
        )
        .is_err()
    );

    // and so is a body that is really a wall page: the captcha that prompted
    // this reads as a few dozen characters of "verify you are not a robot"
    let err = h
        .verb(
            "/export_md",
            json!({
                "url": "https://mp.weixin.qq.com/mp/wappoc_appmsgcaptcha",
                "title": "Weixin Official Accounts Platform",
                "markdown": "Weixin Official Accounts Platform\n\n环境异常\n\n完成验证后即可继续访问。\n",
            }),
        )
        .unwrap_err();
    assert!(err.contains("looks empty"), "{err}");
}

// ================= history =================

#[test]
fn open_records_history_visits_without_epoch_bump() {
    // The join branch writes a History row (visits accumulate) but never
    // bumps the epoch: History is not panel-visible; the epoch discipline
    // is for collections the panel re-scans.
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    let epoch_before = h.store.epoch().unwrap();

    h.verb("/open", json!({"url": "https://b.test"})).unwrap();
    h.verb("/open", json!({"url": "https://b.test"})).unwrap();
    let rows = h.store.history_all().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].visits, 2);
    assert_eq!(
        h.store.epoch().unwrap(),
        epoch_before,
        "history writes do not bump the epoch"
    );
}

#[test]
fn open_history_carry_from_reopen_of_watched_page() {
    // The join branch refreshes the title from live page rows (watcher
    // synced https://a.test/page with title "Alpha" — re-opening it
    // updates the history label).
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    h.verb("/open", json!({"url": "https://a.test/page"}))
        .unwrap();
    let rows = h.store.history_all().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "Alpha");
}

#[test]
fn visit_resolves_the_opening_verb_input_and_records_it() {
    // The `open` verb navigates in place, so the content script cannot make
    // the watcher write a History row (a URL change only refreshes the page
    // row). /visit is that daemon half: same normalizer as /open, a real
    // visit count, no epoch bump, no runtime call (nothing spawns).
    let mut h = Harness::new();
    let epoch_before = h.store.epoch().unwrap();

    let r = h.verb("/visit", json!({ "url": "bing" })).unwrap();
    assert_eq!(r["url"], "https://bing.com", "a bare word means its .com");
    h.verb("/visit", json!({ "url": "https://bing.com" }))
        .unwrap();

    let rows = h.store.history_all().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "one row per address, visits accumulate: {rows:?}"
    );
    assert_eq!(rows[0].visits, 2);
    assert_eq!(
        h.store.epoch().unwrap(),
        epoch_before,
        "history writes do not bump the epoch"
    );
    assert!(h.calls().is_empty(), "no window is spawned by a visit");
    assert_eq!(h.verb("/visit", json!({})), Err("need url".into()));
}

#[test]
fn history_verb_ranks_by_fused_score() {
    let mut h = Harness::new();
    let epoch_before = h.store.epoch().unwrap();
    // seed history directly on the store (visits semantics live in /open,
    // the verb under test is the read/rank surface).
    h.store
        .history_bump("https://news.ycombinator.com", "Hacker News", 1)
        .unwrap();
    h.store
        .history_bump("https://github.com/orbsh", "orbsh GitHub", 1)
        .unwrap();
    for _ in 0..3 {
        h.store
            .history_bump("https://github.com/orbsh", "", 2)
            .unwrap();
    }

    let r = h.verb("/history", json!({"query": "git"})).unwrap();
    let c = r["candidates"].as_array().unwrap();
    assert_eq!(c.len(), 1, "ycombinator is not a subsequence of 'git'");
    assert_eq!(c[0]["url"], "https://github.com/orbsh");
    assert_eq!(c[0]["visits"], 4);
    // read-only verb: no epoch write
    assert_eq!(h.store.epoch().unwrap(), epoch_before);
    // limit clamps
    let r = h
        .verb("/history", json!({"query": "", "limit": 1}))
        .unwrap();
    assert_eq!(r["candidates"].as_array().unwrap().len(), 1);
}

// ================= /events — the read-only replay window =================

#[test]
fn events_verb_pages_the_log_by_consumer_cursor() {
    // Contract (ADR-extension-protocol §4): the verb reads, never
    // advances — cursor/limit are the consumer's; args parse back as
    // JSON objects (the self-describing snapshot survives the round
    // trip through the store).
    let mut h = Harness::new();
    let _k = seeded(&mut h); // baseline: observe=false, no events
    let empty = h.verb("/events", json!({})).unwrap();
    assert_eq!(empty["events"].as_array().unwrap().len(), 0);

    // a live watcher-path observation + one tag write produce rows
    h.store
        .sync_targets(
            _k.id,
            &[mudra_store::TargetInfo {
                target_id: "T5".into(),
                url: "https://e.test".into(),
                title: "E".into(),
                opener_id: String::new(),
            }],
            5000,
            true,
        )
        .unwrap();
    let pk = h.store.page_by_target("T5").unwrap().unwrap().0;
    let t = mudra_store::TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &t,
            &Tag {
                name: "unread".into(),
                ..Default::default()
            },
        )
        .unwrap();
    h.store.page_tag_toggle(&pk, &t, 6000).unwrap();

    let r = h.verb("/events", json!({"limit": 1})).unwrap();
    assert_eq!(r["events"].as_array().unwrap().len(), 1);
    let first_id = r["events"][0]["id"].as_u64().unwrap();

    let r = h.verb("/events", json!({"cursor": first_id})).unwrap();
    let evs = r["events"].as_array().unwrap();
    assert_eq!(evs.len(), 1); // the tag_set row only
    assert_eq!(evs[0]["kind"], "mudra:tag_set");
    assert_eq!(evs[0]["args"]["ctx"], "work"); // object, not a string

    // the cursor is not stored server-side: re-reading from 0 still
    // returns both rows
    let all = h.verb("/events", json!({})).unwrap();
    assert_eq!(all["events"].as_array().unwrap().len(), 2);
}

#[test]
fn events_tail_reads_the_newest_rows_and_reports_head() {
    // Contract (the panel's log view): `tail: N` is the SAME read-only
    // window anchored at the end — the newest N rows, id ascending,
    // N doubling as the cap. Exact, not approximate: event ids are a
    // dense counter (append-only, no delete path), so head - N is the
    // cursor. `cursor` keeps its own meaning and no replay is reordered.
    let mut h = Harness::new();
    let k = seeded(&mut h); // baseline: observe=false, no events
    let empty = h.verb("/events", json!({ "tail": 10 })).unwrap();
    assert_eq!(empty["events"].as_array().unwrap().len(), 0);
    assert_eq!(empty["head"], 0, "the head rides back on every response");

    // three rows through the live paths: page_open, tag_set, page_close
    h.store
        .sync_targets(
            k.id,
            &[mudra_store::TargetInfo {
                target_id: "T5".into(),
                url: "https://e.test".into(),
                title: "E".into(),
                opener_id: String::new(),
            }],
            5000,
            true,
        )
        .unwrap();
    let pk = h.store.page_by_target("T5").unwrap().unwrap().0;
    let t = TagKey {
        id: h.store.next_id(state::TAG_ID).unwrap() as u32,
    };
    h.store
        .tags
        .put(
            &t,
            &Tag {
                name: "unread".into(),
                ..Default::default()
            },
        )
        .unwrap();
    h.store.page_tag_toggle(&pk, &t, 6000).unwrap();
    h.store.close_target(k.id, "T5", 7000).unwrap();

    let all = h.verb("/events", json!({})).unwrap();
    assert_eq!(all["head"], 3);
    let kinds: Vec<&str> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["mudra:page_open", "mudra:tag_set", "mudra:page_close"]
    );

    // the newest N, ascending; N is also the cap (not a hint)
    let tail2 = h.verb("/events", json!({ "tail": 2 })).unwrap();
    let evs = tail2["events"].as_array().unwrap();
    assert_eq!(evs.len(), 2);
    assert_eq!(evs[0]["kind"], "mudra:tag_set");
    assert_eq!(evs[1]["kind"], "mudra:page_close");
    assert!(evs[0]["id"].as_u64().unwrap() < evs[1]["id"].as_u64().unwrap());

    let tail1 = h.verb("/events", json!({ "tail": 1 })).unwrap();
    assert_eq!(tail1["events"][0]["kind"], "mudra:page_close");

    // a tail wider than the log is not an error: clamp to what exists
    let wide = h.verb("/events", json!({ "tail": 100 })).unwrap();
    assert_eq!(wide["events"].as_array().unwrap().len(), 3);

    // the cursor form is untouched and ignores tail-less defaults
    let one = h
        .verb("/events", json!({ "cursor": 1, "limit": 1 }))
        .unwrap();
    assert_eq!(one["events"][0]["kind"], "mudra:tag_set");
    assert_eq!(one["head"], 3);
}

// ================= ns 9: the hook verbs (the page-side rule path) =================

#[test]
fn hook_verbs_upsert_list_delete_and_reinject_into_live_pages() {
    let mut h = Harness::new();
    seeded(&mut h);
    // the fake browser reports one live page target on the instance's port
    h.rt.targets = vec![json!({ "id": "T1", "type": "page" })];

    // set: creates, and arms the new-document path in the LIVE page too
    let out = h
        .verb(
            "/hook_set",
            json!({ "name": "adfree", "matches": "a.test", "code": "document.title='x';" }),
        )
        .unwrap();
    assert_eq!(out["created"], true);
    assert_eq!(out["enabled"], 1);
    assert_eq!(out["injected"], 1, "the live page got the source");
    let id = out["id"].as_u64().unwrap();

    let methods: Vec<String> = h
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Page { method, .. } => Some(method),
            _ => None,
        })
        .collect();
    assert_eq!(
        methods,
        ["Page.addScriptToEvaluateOnNewDocument", "Runtime.evaluate"],
        "armed for future documents AND run once now"
    );

    // idempotent on the name: same id, no second row, code replaced
    let out = h
        .verb(
            "/hook_set",
            json!({ "name": "adfree", "code": "document.title='y';" }),
        )
        .unwrap();
    assert_eq!(out["created"], false);
    assert_eq!(out["id"].as_u64().unwrap(), id);

    let out = h.verb("/hook_list", json!({})).unwrap();
    let hooks = out["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0]["name"], "adfree");
    assert_eq!(hooks[0]["code"], "document.title='y';");
    assert_eq!(hooks[0]["matches"], "a.test");

    // a disabled hook is listed but not injected
    h.verb(
        "/hook_set",
        json!({ "name": "off", "code": "1;", "enabled": 0 }),
    )
    .unwrap();
    let _ = h.calls();
    let out = h
        .verb("/hook_set", json!({ "name": "adfree", "code": "2;" }))
        .unwrap();
    assert_eq!(out["injected"], 1, "only the enabled hook is pushed");
    let pushed = h
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Page { method, .. } => Some(method),
            _ => None,
        })
        .count();
    assert_eq!(pushed, 2, "one source = two calls (arm + evaluate)");

    // hooks are panel-invisible: no epoch movement
    let e0 = h.store.epoch().unwrap();
    h.verb("/hook_set", json!({ "name": "quiet", "code": "3;" }))
        .unwrap();
    assert_eq!(h.store.epoch().unwrap(), e0);

    // delete removes it (and the second delete is a no-op)
    let out = h.verb("/hook_delete", json!({ "name": "adfree" })).unwrap();
    assert_eq!(out["deleted"], true);
    let out = h.verb("/hook_delete", json!({ "name": "adfree" })).unwrap();
    assert_eq!(out["deleted"], false);
    let left = h.verb("/hook_list", json!({})).unwrap();
    assert_eq!(left["hooks"].as_array().unwrap().len(), 2); // off + quiet

    // the verb's own validation owns the missing fields
    assert!(
        h.verb("/hook_set", json!({ "name": "x" })).is_err(),
        "code required"
    );
    assert!(
        h.verb("/hook_set", json!({ "code": "1;" })).is_err(),
        "name required"
    );
    assert!(h.verb("/hook_delete", json!({})).is_err());
}

/// `mudra vault` is `/open` plus a lookup: the popup is an extension page, and
/// the window it lands in is the same window every other page lands in.
#[test]
fn vault_opens_the_extension_popup_through_the_open_path() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    h.vault_dir = Some("/data/extensions/vault".into());
    h.rt.popup = Some("chrome-extension://abc/popup/index.html".into());
    let out = h.verb("/vault", json!({})).unwrap();
    assert_eq!(out["ctx"], "work");
    assert_eq!(out["vault"], "chrome-extension://abc/popup/index.html");
    assert_eq!(out["mode"], "joined");
    assert_eq!(
        h.calls(),
        vec![Call::LaunchJoin {
            ctx: "work".into(),
            url: "chrome-extension://abc/popup/index.html".into(),
        }]
    );
}

/// Both ways this can be impossible say which one it was, and neither opens a
/// window: a blank one would look like a broken vault instead of an unused ctx.
#[test]
fn vault_explains_what_is_missing_instead_of_opening_nothing() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();

    let err = h.verb("/vault", json!({})).unwrap_err();
    assert!(err.contains("extensions"), "{err}");

    h.vault_dir = Some("/data/extensions/vault".into());
    let err = h.verb("/vault", json!({})).unwrap_err();
    assert!(err.contains("never loaded"), "{err}");
    assert!(h.calls().is_empty());
}

#[test]
fn adblock_verbs_manage_the_rules_the_extension_pulls() {
    // ns 10: the managed half of the adblock ruleset. The upsert identity is
    // the filter string itself, and a bare host is refused with the DNR
    // spelling rather than stored as a rule that silently matches nothing.
    let mut h = Harness::new();

    let err = h
        .verb("/adblock_set", json!({"filter": "ads.example.com"}))
        .unwrap_err();
    assert!(err.contains("||ads.example.com^"), "{err}");

    let out = h
        .verb(
            "/adblock_set",
            json!({"filter": "||ads.example^", "note": "network"}),
        )
        .unwrap();
    assert_eq!(out["created"], json!(true));
    let id = out["id"].as_u64().unwrap();

    let again = h
        .verb(
            "/adblock_set",
            json!({"filter": "||ads.example^", "note": "renamed"}),
        )
        .unwrap();
    assert_eq!(again["created"], json!(false));
    assert_eq!(again["id"].as_u64(), Some(id));

    let list = h.verb("/adblock_list", json!({})).unwrap();
    let rules = list["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 1, "one filter, one row: {list}");
    assert_eq!(rules[0]["note"], json!("renamed"));
    assert_eq!(rules[0]["enabled"], json!(1));

    // a disabled rule stays stored but leaves the extension-facing list
    h.verb(
        "/adblock_set",
        json!({"filter": "||quiet.example^", "enabled": 0}),
    )
    .unwrap();
    let enabled = h.store.ad_rules_enabled().unwrap();
    assert_eq!(enabled, vec!["||ads.example^"]);

    let del = h
        .verb("/adblock_delete", json!({"filter": "||ads.example^"}))
        .unwrap();
    assert_eq!(del["deleted"], json!(true));
    let gone = h
        .verb("/adblock_delete", json!({"filter": "||ads.example^"}))
        .unwrap();
    assert_eq!(gone["deleted"], json!(false));
}

#[test]
fn console_open_jumps_to_a_page_that_already_shows_the_url() {
    // Contract (`reuse`, the console's `:open`): a page already showing this url
    // in this context is a JUMP — the daemon activates that target and raises
    // its window. No second window, no new instance, no `LaunchJoin`.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();

    let r = h
        .verb(
            "/open",
            json!({"url": "https://a.test/page/", "reuse": true}),
        )
        .unwrap();
    assert_eq!(r["mode"], "reused", "{r}");
    assert_eq!(r["reused"], json!(true));
    assert_eq!(
        r["url"], "https://a.test/page",
        "the url answers with the page we landed on"
    );
    let calls = h.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Activate { port: 9301, target } if target == "T1")),
        "the existing target is activated: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| matches!(c, Call::FocusWindow { .. })),
        "and its window is raised: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::LaunchNew { .. } | Call::LaunchJoin { .. })),
        "nothing was spawned: {calls:?}"
    );
    assert_eq!(
        h.store.pages_of_instance(k.id, false).unwrap().len(),
        1,
        "no twin row"
    );

    // a trailing slash is the same page to a person (the row kept one, the
    // console typed the other)
    let again = h
        .verb(
            "/open",
            json!({"url": "https://a.test/page", "reuse": true}),
        )
        .unwrap();
    assert_eq!(again["mode"], "reused", "{again}");
}

#[test]
fn console_open_with_reuse_still_spawns_when_the_url_is_new() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    let r = h
        .verb(
            "/open",
            json!({"url": "https://elsewhere.test/x", "reuse": true}),
        )
        .unwrap();
    assert_eq!(
        r["mode"], "joined",
        "a live instance takes the new page: {r}"
    );
    assert!(
        matches!(&h.calls()[0], Call::LaunchJoin { url, .. } if url == "https://elsewhere.test/x")
    );
}

#[test]
fn console_open_reuse_ignores_a_closed_row_with_the_same_url() {
    // A closed page keeps its url; `/open` must not "reuse" a target that is
    // gone. Measured live: reuse answered `mode: reused` for a closed row and
    // nothing was raised.
    let mut h = Harness::new();
    let k = seeded(&mut h);
    h.store
        .put_state_text(state::CURRENT_CONTEXT, "work")
        .unwrap();
    h.store.close_target(k.id, "T1", 2000).unwrap();

    let r = h
        .verb(
            "/open",
            json!({"url": "https://a.test/page", "reuse": true}),
        )
        .unwrap();
    assert_ne!(
        r["mode"], "reused",
        "a closed row is not a jump target: {r}"
    );
    assert!(
        matches!(&h.calls()[0], Call::LaunchJoin { url, .. } if url == "https://a.test/page"),
        "{:?}",
        h.calls()
    );
}

// ================= tags surface =================

#[test]
fn tag_crud_verbs_create_rename_move_and_delete() {
    let mut h = Harness::new();
    seeded(&mut h);
    let sit = h.store.tag_by_name("situation").unwrap()[0].0.clone();
    let work = h.store.tag_by_name("work").unwrap()[0].0.clone();

    // a child under `situation`
    let made = h
        .verb("/create_tag", json!({"name": "personal", "parent_id": sit.id}))
        .unwrap();
    // `tag_id`, not `id`: the WS answer carries the request's id under `id`
    let personal = made["tag_id"].as_u64().unwrap() as u32;
    assert!(h.store.tag_by_name("personal").unwrap().iter().any(|(k, _)| k.id == personal));

    // rename in place
    h.verb("/tag_rename", json!({"tag_id": personal, "name": "private"}))
        .unwrap();
    assert!(h.store.tag_by_name("private").unwrap().iter().any(|(k, _)| k.id == personal));
    assert!(h.store.tag_by_name("personal").unwrap().is_empty());
    // a sibling already called `work` is a refusal, and the name survives it
    assert!(h
        .verb("/tag_rename", json!({"tag_id": personal, "name": "work"}))
        .is_err());
    assert_eq!(h.store.tag_by_name("private").unwrap().len(), 1);

    // re-parent under `work`
    h.verb("/tag_move", json!({"tag_id": personal, "parent_id": work.id}))
        .unwrap();
    let (_, moved) = h.store.tag_by_name("private").unwrap()[0].clone();
    assert_eq!(moved.parent_id, work.id as i32);
    // a move into its own subtree is refused (it would cut the subtree loose)
    assert!(h
        .verb("/tag_move", json!({"tag_id": work.id, "parent_id": personal}))
        .is_err());

    // deleting a node takes its subtree, and leaves the parent alone
    h.verb("/tag_delete", json!({"tag_id": work.id})).unwrap();
    assert!(h.store.tag_by_name("work").unwrap().is_empty());
    assert!(h.store.tag_by_name("private").unwrap().is_empty());
    assert_eq!(h.store.tag_by_name("situation").unwrap().len(), 1);
}

#[test]
fn set_rank_writes_page_fields_and_leaves_tags_alone() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.verb("/set_rank", json!({"page_id": 1, "axis": "importance", "value": 4}))
        .unwrap();
    h.verb("/set_rank", json!({"page_id": 1, "axis": "urgency", "value": 2}))
        .unwrap();
    let st = h.store.page_state(1).unwrap();
    assert_eq!((st.importance, st.urgency), (4, 2));

    // the page row carries the numbers, and the tag set did not move
    let rows = h.verb("/ctx_pages", json!({"ctx": "work"})).unwrap();
    let row = rows["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == 1)
        .cloned()
        .expect("page 1 is live in the harness");
    assert_eq!(row["importance"], 4);
    assert_eq!(row["urgency"], 2);
    assert!(
        row["tag_ids"].as_array().unwrap().is_empty(),
        "a rank is not a tag"
    );

    // out of range clamps, 0 clears, an unknown axis (including the withdrawn
    // rating) is refused
    h.verb("/set_rank", json!({"page_id": 1, "axis": "urgency", "value": 9}))
        .unwrap();
    assert_eq!(h.store.page_state(1).unwrap().urgency, 5);
    h.verb("/set_rank", json!({"page_id": 1, "axis": "urgency", "value": 0}))
        .unwrap();
    assert_eq!(h.store.page_state(1).unwrap().urgency, 0);
    assert!(h
        .verb("/set_rank", json!({"page_id": 1, "axis": "mood", "value": 3}))
        .is_err());
    assert!(
        h.verb("/set_rank", json!({"page_id": 1, "axis": "rating", "value": 3}))
            .is_err(),
        "the reader's rating is gone: attention is measured, not rated"
    );
}

#[test]
fn read_state_is_a_deliberate_act_and_the_open_log_counts_opens() {
    let mut h = Harness::new();
    seeded(&mut h);
    // the harness opened page 1 once; a finish and a reopen follow
    let after_open = h.store.page_state(1).unwrap();
    assert!(!after_open.read(), "opening is not finishing");
    assert_eq!(after_open.opens.count(), 1, "one window, one instant");

    h.verb("/set_state", json!({"page_id": 1, "state": "read"}))
        .unwrap();
    let done = h.store.page_state(1).unwrap();
    assert!(done.read());
    assert!(done.done != 0);

    // reopening appends to the log and leaves `done` alone: "I finished it once"
    // and "I opened it again" are both true
    h.store.note_open(1, done.done + 5).unwrap();
    let twice = h.store.page_state(1).unwrap();
    assert_eq!(twice.opens.count(), 2);
    assert_eq!(twice.opens.last(), Some(done.done + 5));
    assert_eq!(twice.done, done.done, "the finish survives a reopen");

    // the toggle goes back
    h.verb("/set_state", json!({"page_id": 1, "state": "unread"}))
        .unwrap();
    let unread = h.store.page_state(1).unwrap();
    assert!(!unread.read());
    assert_eq!(unread.opens.count(), 2, "clearing read keeps the log");

    // the wire row carries all of it
    let rows = h.verb("/ctx_pages", json!({"ctx": "work"})).unwrap();
    let row = rows["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == 1)
        .cloned()
        .expect("page 1 is live");
    assert!(!row["read"].as_bool().unwrap(), "the toggle went back");
    assert_eq!(row["opens"], 2);
    assert_eq!(row["last_open"], done.done + 5);
    assert_eq!(
        row["opens_at"].as_array().unwrap(),
        &vec![
            json!(after_open.opens.last().unwrap()),
            json!(done.done + 5)
        ],
        "the panel gets the log itself, oldest first"
    );
}

#[test]
fn a_pin_freezes_the_log_and_ignores_a_close() {
    let mut h = Harness::new();
    seeded(&mut h);
    let opened = h.store.page_state(1).unwrap();
    let first = opened.opens.last().unwrap();

    h.verb("/set_state", json!({"page_id": 1, "state": "pinned"}))
        .unwrap();
    let pinned = h.store.page_state(1).unwrap();
    assert!(pinned.is_pinned());
    assert!(pinned.pinned >= first, "the pin is stamped with its moment");

    // the row says so, and its time is the pin's
    let rows = h.verb("/ctx_pages", json!({"ctx": "work"})).unwrap();
    let row = rows["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == 1)
        .cloned()
        .expect("page 1 is live");
    assert_eq!(row["pinned"], true);
    assert_eq!(row["pin_at"], pinned.pinned);

    // opening it again appends nothing: a pinned record is frozen
    h.store.note_open(1, pinned.pinned + 1_000).unwrap();
    let after = h.store.page_state(1).unwrap();
    assert_eq!(after.opens.count(), opened.opens.count());
    assert_eq!(after.pinned, pinned.pinned);

    // and a close does not re-mark it: the pin is the reader's answer, and a
    // closing window is not an answer to it
    h.store.mark_done(1, pinned.pinned + 2_000).unwrap();
    let closed = h.store.page_state(1).unwrap();
    assert!(closed.is_pinned(), "still pinned");
    assert_eq!(closed.done, 0, "a close wrote no finish");

    // unpinning gives back an unread page, its log intact
    h.verb("/set_state", json!({"page_id": 1, "state": "unread"}))
        .unwrap();
    let back = h.store.page_state(1).unwrap();
    assert!(!back.is_pinned() && !back.read());
    assert_eq!(
        back.opens.count(),
        opened.opens.count(),
        "the log survived the pin"
    );
}

#[test]
fn a_version_one_blob_still_decodes_without_a_pin() {
    // A store written before the pin: ver 1, flags, done, then the instants.
    // It must open, show unread-or-read, and simply have no pin to show.
    let mut v1 = vec![1u8, 0x30];
    v1.extend_from_slice(&7u64.to_be_bytes());
    v1.extend_from_slice(&1_000u64.to_be_bytes());
    let blob = mudra_store::PageStateBlob::decode(&v1).expect("v1 decodes");
    assert_eq!(blob.importance, 3);
    assert_eq!(blob.urgency, 0);
    assert_eq!(blob.done, 7);
    assert!(!blob.is_pinned());
    assert_eq!(blob.opens.as_slice(), &[1_000]);
}

#[test]
fn a_backwards_clock_does_not_write_an_out_of_order_instant() {
    let mut h = Harness::new();
    seeded(&mut h);
    let first = h.store.page_state(1).unwrap().opens.last().unwrap();
    h.store.note_open(1, first.saturating_sub(1_000)).unwrap();
    let st = h.store.page_state(1).unwrap();
    assert_eq!(st.opens.count(), 1, "the older instant was refused");
}

/// A page collected from another application is a ROW and no window: the list
/// gains something to hover, tag and reopen, the row is not live (nothing holds
/// it), and the look at it is queued for the daemon instead of done inline under
/// the store lock.
#[test]
fn collect_writes_a_row_with_no_window_and_queues_the_look() {
    let mut h = Harness::new();
    seeded(&mut h);
    // a page row belongs to an instance: the context needs its browser record
    h.verb("/add", json!({"url": "https://a.test", "ctx": "work"}))
        .unwrap();
    let (ik, _) = h
        .store
        .instance_for_context("work")
        .unwrap()
        .expect("the context has a browser after /add");

    let url = "https://b.test/x?y=1#z";
    let r = h.verb("/collect", json!({"url": url, "ctx": "work"})).unwrap();
    let id = r["page_id"].as_u64().unwrap();
    assert_eq!(r["ctx"].as_str(), Some("work"));

    let row = h
        .store
        .pages_of_instance(ik.id, false)
        .unwrap()
        .into_iter()
        .find(|(k, _)| k.id == id)
        .map(|(_, p)| p)
        .expect("the collected row exists");
    assert_eq!(row.url, url);
    assert!(row.target_id.is_empty(), "no browser holds it");
    assert_ne!(row.closed_at, 0, "born closed: the list must not paint it live");

    assert_eq!(h.collect.len(), 1, "one look queued");
    assert_eq!(h.collect[0].page, id);
    assert_eq!(h.collect[0].ctx, "work");

    // collecting what is already there says "I want it", not "another copy"
    let again = h.verb("/collect", json!({"url": url, "ctx": "work"})).unwrap();
    assert_eq!(again["page_id"].as_u64().unwrap(), id);
    assert_eq!(h.collect.len(), 2, "a second look at the same row is fine");
}

/// A brief the caller already knows: the title travels with the row and
/// `no_thumb` says there is nothing to look at, so no capture is queued and the
/// row is complete the moment the verb answers.
#[test]
fn collect_takes_a_title_and_skips_the_look_when_asked() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.verb("/add", json!({"url": "https://a.test", "ctx": "work"}))
        .unwrap();
    let (ik, _) = h
        .store
        .instance_for_context("work")
        .unwrap()
        .expect("instance after /add");

    let r = h
        .verb(
            "/collect",
            json!({
                "url": "https://brief.test/2026-12-11",
                "ctx": "work",
                "title": "今日简报",
                "no_thumb": true,
            }),
        )
        .unwrap();
    let id = r["page_id"].as_u64().unwrap();
    let row = h
        .store
        .pages_of_instance(ik.id, false)
        .unwrap()
        .into_iter()
        .find(|(k, _)| k.id == id)
        .map(|(_, p)| p)
        .expect("row exists");
    assert_eq!(row.title, "今日简报");
    assert_eq!(h.collect.len(), 0, "no picture, no look");
}

/// A brief: the document is stored as written, becomes a row of its own, and the
/// links it names become child rows — while a page the store already held keeps
/// both its row and its parent.
#[test]
fn brief_files_the_document_and_adopts_its_links() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.verb("/add", json!({"url": "https://a.test", "ctx": "work"}))
        .unwrap();
    let (ik, _) = h
        .store
        .instance_for_context("work")
        .unwrap()
        .expect("instance after /add");
    let known = h
        .store
        .collect_page(ik.id, "https://known.test/x", 1)
        .unwrap();

    let md = "## 今日\n\n- [新文章](https://new.test/one)\n- [已有的](https://known.test/x)\n";
    let r = h
        .verb(
            "/brief",
            json!({"title": "今日简报", "markdown": md, "ctx": "work"}),
        )
        .unwrap();
    let id = r["page_id"].as_u64().unwrap();
    assert_eq!(r["children"].as_u64(), Some(2), "{r}");
    assert_eq!(r["reused"].as_u64(), Some(1), "the known page was not copied");
    let path = r["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("今日简报.md"), "{path}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text, md,
        "the document is kept as written — no frontmatter of ours is added"
    );

    let rows = h.store.pages_of_instance(ik.id, false).unwrap();
    let row = |id: u64| {
        rows.iter()
            .find(|(k, _)| k.id == id)
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| panic!("row {id}"))
    };
    let brief = row(id);
    assert_eq!(brief.title, "今日简报");
    assert_eq!(brief.url, format!("file://{path}"));
    assert_ne!(brief.closed_at, 0, "a brief is stored, not opened");
    assert!(brief.target_id.is_empty(), "nothing holds it");

    let (child_id, child) = rows
        .iter()
        .find(|(_, p)| p.url == "https://new.test/one")
        .map(|(k, p)| (k.id, p.clone()))
        .expect("the link became a row");
    assert!(child_id > 0);
    assert_eq!(child.parent_id, id, "the brief is its parent");
    assert_eq!(child.title, "新文章", "the text the brief gave the link");
    assert_ne!(child.closed_at, 0, "and it is not open");

    assert_eq!(
        row(known).parent_id, 0,
        "a page that already existed is not re-adopted by each new brief"
    );
    assert_eq!(
        h.collect.len(),
        0,
        "no picture is taken for a brief or its links"
    );
}

/// Finishing a brief finishes what it brought with it: a digest is dismissed as
/// a whole, and the pages it did not mention are left alone.
#[test]
fn brief_done_finishes_the_whole_digest() {
    let mut h = Harness::new();
    seeded(&mut h);
    h.verb("/add", json!({"url": "https://a.test", "ctx": "work"}))
        .unwrap();
    let (ik, _) = h
        .store
        .instance_for_context("work")
        .unwrap()
        .expect("instance after /add");
    let bystander = h
        .store
        .collect_page(ik.id, "https://bystander.test/x", 1)
        .unwrap();

    let md = "## x\n\n- [一](https://one.test/a)\n- [二](https://two.test/b)\n";
    let brief = h
        .verb("/brief", json!({"title": "简报", "markdown": md, "ctx": "work"}))
        .unwrap()["page_id"]
        .as_u64()
        .unwrap();
    let children: Vec<u64> = h
        .store
        .pages_of_instance(ik.id, false)
        .unwrap()
        .into_iter()
        .filter(|(_, p)| p.parent_id == brief)
        .map(|(k, _)| k.id)
        .collect();
    assert_eq!(children.len(), 2);

    let r = h.verb("/brief_done", json!({"page_id": brief})).unwrap();
    assert_eq!(r["marked"], json!(3), "the document and both links: {r}");
    assert!(h.store.page_state(brief).unwrap().read(), "the brief is done");
    for id in &children {
        let st = h.store.page_state(*id).unwrap();
        assert!(st.read(), "child {id} is done");
        assert_ne!(st.done, 0, "and it says when");
    }
    assert!(
        !h.store.page_state(bystander).unwrap().read(),
        "a row the brief never mentioned is untouched"
    );
}

/// A context that has never run still has a place for the row: the instance
/// record is the context's identity in the store, not a claim that a process
/// exists. Collecting pre-creates it (running=0) so that an external "open this
/// in the background" works on a cold profile — the row is the only thing it
/// owes the caller, and the capture walk fills in the title and picture.
#[test]
fn collect_pre_creates_the_instance_row_of_a_context_that_never_ran() {
    let mut h = Harness::new();
    seeded(&mut h);
    let answer = h
        .verb("/collect", json!({"url": "https://c.test", "ctx": "personal"}))
        .expect("a cold context takes a row");
    let id = answer["page_id"].as_u64().expect("page id");
    let inst = h
        .store
        .instance_for_context("personal")
        .unwrap()
        .expect("the instance row was created");
    assert_eq!(inst.1.running, 0, "no process is claimed");
    let row = h
        .store
        .pages_of_instance(inst.0.id, false)
        .unwrap()
        .into_iter()
        .find(|(k, _)| k.id == id)
        .map(|(_, p)| p)
        .expect("the row exists");
    assert_eq!(row.url, "https://c.test");
    assert!(row.closed_at != 0, "a collected row is closed");
}
