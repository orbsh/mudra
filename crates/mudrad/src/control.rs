//! Control verbs — the port of `mudrad.py`'s `_InterceptHandler` +
//! `ops.py`: the single execution point for window/instance/page
//! lifecycle. JSON in, JSON out; the HTTP shell in `daemon.rs` binds
//! `POST <verb>` to `Controller::handle`.
//!
//! Division of labor (the Python layering kept): state transitions live
//! in `mudra_store::lifecycle`, machine effects behind the `Runtime`
//! seam, this layer only orchestrates and answers. Every verb that
//! writes state returns the bumped epoch through `Runtime::notify` —
//! the panel's invalidation hint cannot drift from the write.

use serde_json::{Value, json};

use mudra_store::{MudraStore, all_keys, state};

use crate::runtime::Runtime;
use crate::spawn;

/// Port of the console panel; role detection for the extension bar
/// (backend decides, the frontend never guesses — Python rule).
pub const PANEL_PORT: u16 = 9299;

/// How many live-eligible candidates `/focus` probes in ranked order
/// before giving up: every probe is a CDP round trip, so the walk is
/// bounded by probes. The store's ranking is not cut to this depth — the
/// row a context is looking for can sit below any fixed rank — and rows
/// the caller's filters drop cost nothing.
const FOCUS_PROBES: usize = 32;

/// A page collected from another application: the row exists already, and the
/// daemon looks at it afterwards (title, picture) in a browser the reader never
/// sees. The verb only enqueues — a capture must not hold the store lock.
#[derive(Clone, Debug)]
pub struct CollectJob {
    pub page: u64,
    pub url: String,
    pub ctx: String,
}

pub struct Controller<'a, R: Runtime> {
    pub store: &'a mut MudraStore,
    pub rt: &'a mut R,
    /// `/open`'s hand-offs to the watcher: a window this daemon spawned for a
    /// page carries no CDP openerId, so the page-tree parent link travels
    /// through this queue instead (see `watch::PendingParent`).
    pub pending: &'a mut Vec<crate::watch::PendingParent>,
    /// `/reopen`'s click -> the row the arriving target must revive. The
    /// watcher reads it; without it a click only means "some row with this url".
    pub revive: &'a mut Vec<crate::watch::PendingRevive>,
    /// `/collect`'s hand-offs: rows a background capture still has to look at.
    pub collect: &'a mut Vec<CollectJob>,
    /// The extension `mudra vault` opens: `<data>/extensions/<name>`, resolved
    /// per request (a dir added later needs no restart). `None` = nothing
    /// installed there, and the verb says so instead of opening nothing.
    pub vault_dir: Option<std::path::PathBuf>,
    /// `browser { proxy … }` from config.kdl, resolved per request by the
    /// caller. Every context shares it: which backend a request takes is
    /// sing-box's job, and a second rule system here could not be constrained
    /// from outside (see SCHEMA's Instance note). `None` = direct.
    pub proxy: Option<String>,
    /// The repo/default `config.kdl`: the export verbs read the three config
    /// layers per request, so a rules edit needs no daemon restart. The user
    /// and machine layers travel with it for the same reason `/config` folds
    /// them — and so a test can point all three at a temp tree.
    pub config_default: &'a std::path::Path,
    pub config_user: &'a std::path::Path,
    pub config_local: &'a std::path::Path,
    /// The exclusion list, resolved by the caller once per config state
    /// (parsing the three KDL layers costs ~12 ms — far more than the read it
    /// feeds).
    pub excluded: Vec<String>,
    /// The floor this daemon started with (`default` + `local.kdl`), and the
    /// channel every open window listens on. A write publishes the keys it moved;
    /// `setting_reset` publishes the floor values it restored.
    pub cfg_floor: &'a Value,
    pub cfg_tx: &'a tokio::sync::broadcast::Sender<Value>,
}

/// Keep asking the compositor to raise the page's window until it is focused.
///
/// Twice was not enough: a window can be listed by the compositor before it is
/// ready to be focused, and a raise issued in that gap is simply dropped. So the
/// question is repeated — "is it focused yet?" — rather than trusting one answer,
/// for up to ten seconds. The window may also be a tab the browser turns into a
/// window a moment later, and the pid an instance records is not always the one
/// that ends up owning it (chromium re-execs), which is why `page_window` falls
/// back to the URL-derived app id.
fn legit_raise(pid: u32, title: &str, url: &str) {
    let mut wm = crate::wm::detect();
    raise_until_focused(
        &mut *wm,
        pid,
        title,
        url,
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(250),
    );
}

/// The loop itself, with the compositor, the budget and the interval handed in:
/// the rule ("ask again until it is focused, then stop") is the part that was
/// wrong the first time, so it is the part worth a test without a session.
fn raise_until_focused(
    wm: &mut dyn crate::wm::Wm,
    pid: u32,
    title: &str,
    url: &str,
    budget: std::time::Duration,
    every: std::time::Duration,
) {
    let deadline = std::time::Instant::now() + budget;
    while std::time::Instant::now() < deadline {
        if let Ok(snap) = wm.snapshot()
            && let Some(w) = snap.page_window(pid, title, url)
        {
            if w.focused {
                return;
            }
            let _ = wm.focus(w.id);
        }
        std::thread::sleep(every);
    }
}

impl<'a, R: Runtime> Controller<'a, R> {
    pub fn handle(&mut self, path: &str, body: &Value) -> Result<Value, String> {
        match path {
            "/open" => self.open(body),
            "/collect" => self.collect(body),
            "/brief" => self.brief(body),
            "/brief_done" => self.brief_done(body),
            "/open_external" => self.open_external(body),
            "/visit" => self.visit(body),
            "/history" => self.history(body),
            "/events" => self.events(body),
            "/add" => self.add(body),
            "/vault" => self.vault(body),
            "/close_page" => self.close_page(body),
            "/close_ctx" => self.close_ctx(body),
            "/ctx" => self.set_ctx(body),
            "/tag" => self.tag(body),
            "/tags" => self.tags(body),
            "/pages" => self.pages(body),
            "/focus_page" => self.focus_page(body),
            "/hop_page" => self.hop_page(body),
            "/ctx_status" => self.ctx_status(body),
            // R2 slice 2: the panel's control-plane verbs. Reads that
            // need server-side shaping (forest, ctx_pages, shot) and
            // every write ride 8899 — the KV frame channel is the
            // read-only data plane; a frame PUT would bypass the
            // Collection's index/epoch maintenance (方案 A).
            "/forest" => self.forest(),
            "/ctx_pages" => self.ctx_pages(body),
            "/set_tags" => self.set_tags(body),
            "/create_tag" => self.create_tag(body),
            "/close" => self.close_by_id(body),
            "/reopen" => self.reopen(body),
            "/delete" => self.delete(body),
            "/shot" => self.shot(body),
            // A2: the CLI's fact source — every remaining Python mudra.py
            // command lands here so the CLI can become a pure 8899
            // forwarder (iron rule: zero DB writes, zero process ops).
            "/ctx_current" => Ok(json!({"ctx": self.current_ctx()})),
            "/contexts" => self.contexts(),
            "/targets" => self.targets(body),
            "/focus" => self.focus(body),
            "/nav" => self.nav(body),
            "/page_action" => self.page_action(body),
            "/move" => self.move_ctx(body),
            "/col" => self.col(body),
            "/conf" => self.conf(body),
            "/dev" => self.dev(body),
            "/set_rank" => self.set_rank(body),
            "/set_state" => self.set_state(body),
            "/mark_done" => self.mark_done(body),
            "/tag_rename" => self.tag_rename(body),
            "/tag_delete" => self.tag_delete(body),
            "/tag_move" => self.tag_move(body),
            "/tag_seed" => self.tag_seed(),
            "/tag_set" => self.tag_set(body),
            // ns 9: the page-side rule path (Hook collection) — JS as data,
            // governed here, executed through the existing INJECT_JS bridge
            "/hook_set" => self.hook_set(body),
            "/adblock_set" => self.adblock_set(body),
            "/adblock_list" => self.adblock_list(),
            "/adblock_delete" => self.adblock_delete(body),
            "/hook_list" => self.hook_list(),
            "/hook_delete" => self.hook_delete(body),
            "/sort" => self.sort(body),
            "/panel" => self.panel(body),
            // The history interchange file: curl / POST is the surface (no
            // palette verbs — the daemon owns the store and the filesystem).
            "/export" => self.export_history(body),
            "/import" => self.import_history(body),
            // markdown export: rules come from config.kdl per request, the
            // file is written here (the extension cannot touch disks). Kept
            // apart from `/export`, which is the history interchange.
            "/extract_rules" => self.extract_rules(body),
            "/export_md" => self.export_md(body),
            "/exported" => self.exported(body),
            "/setting_set" => self.setting_set(body),
            "/setting_unset" => self.setting_unset(body),
            "/setting_reset" => self.setting_reset(body),
            "/setting_ls" => self.setting_ls(),
            "/extract_rule_set" => self.extract_rule_set(body),
            "/extract_rule_ls" => self.extract_rule_ls(),
            "/extract_rule_del" => self.extract_rule_del(body),
            other => Err(format!("unknown endpoint {other}")),
        }
    }

    fn current_ctx(&self) -> Result<String, String> {
        let t = self
            .store
            .state_text(state::CURRENT_CONTEXT)
            .map_err(serr)?;
        if t.is_empty() {
            Ok("inbox".into())
        } else {
            Ok(t)
        } // DEFAULT_CONTEXT
    }

    /// tabId -> owning ctx: the extension's chrome tabId is not a CDP
    /// targetId (Python lesson), so probe each running instance's /json
    /// first, then fall back to URL reverse lookup.
    fn ctx_for_tab(&mut self, tab_id: &str, url: Option<&str>) -> Result<Option<String>, String> {
        if !tab_id.is_empty() {
            for (_, inst) in self.running_instances()? {
                if self.rt.target_exists(inst.port as u16, tab_id) {
                    return Ok(Some(inst.profile));
                }
            }
        }
        // no url to reverse-lookup: nothing names a context (absence)
        let Some(url) = url else { return Ok(None) };
        self.ctx_for_url(url)
    }
    /// URL -> ctx when the owning instance is unambiguous among open pages.
    fn ctx_for_url(&self, url: &str) -> Result<Option<String>, String> {
        let prefix = url.split('#').next().unwrap_or(url);
        let mut profiles: Vec<String> = Vec::new();
        for (k, inst) in self.running_instances()? {
            for (_, p) in self.store.pages_of_instance(k.id, false).map_err(serr)? {
                if p.closed_at == 0
                    && p.url.starts_with(prefix)
                    && !profiles.contains(&inst.profile)
                {
                    profiles.push(inst.profile.clone());
                }
            }
        }
        Ok((profiles.len() == 1).then(|| profiles.remove(0)))
    }

    /// url -> the open page showing it. The caller's address names the page it
    /// sits on, and the store's copy of that address can differ by the trailing
    /// slash (`https://b.test` in the store, `https://b.test/` in the page) or by
    /// a fragment, so the match trims those and accepts either side as the
    /// prefix. First open row when the reader has twins of one address.
    fn page_by_url(&self, url: &str) -> Result<Option<u64>, String> {
        fn norm(u: &str) -> &str {
            u.split('#')
                .next()
                .unwrap_or(u)
                .trim()
                .trim_end_matches('/')
        }
        let want = norm(url);
        if want.is_empty() {
            return Ok(None);
        }
        for (k, _) in self.running_instances()? {
            for (pk, p) in self.store.pages_of_instance(k.id, false).map_err(serr)? {
                let have = norm(&p.url);
                if p.closed_at == 0
                    && !have.is_empty()
                    && (have == want || have.starts_with(want) || want.starts_with(have))
                {
                    return Ok(Some(pk.id));
                }
            }
        }
        Ok(None)
    }

    fn running_instances(
        &self,
    ) -> Result<Vec<(mudra_store::InstanceKey, mudra_store::Instance)>, String> {
        let mut out = Vec::new();
        for k in all_keys(&self.store.instances).map_err(serr)? {
            if let Some(i) = self.store.instances.get_row(&k).map_err(serr)?
                && i.running == 1
                && spawn::pid_alive(i.pid)
            // zombie-safe
            {
                out.push((k, i));
            }
        }
        Ok(out)
    }

    /// Every instance row, live or stopped. The panel's page list is history:
    /// a closed page stays on it (struck through, reopenable) after its window
    /// — and later its whole context — is gone, so liveness must not decide
    /// what the list contains. Closing the last window stops the instance, and
    /// a running-only scan made the list go blank exactly then.
    fn all_instances(
        &self,
    ) -> Result<Vec<(mudra_store::InstanceKey, mudra_store::Instance)>, String> {
        let mut out = Vec::new();
        for k in all_keys(&self.store.instances).map_err(serr)? {
            if let Some(i) = self.store.instances.get_row(&k).map_err(serr)? {
                out.push((k, i));
            }
        }
        Ok(out)
    }

    /// The live instance row for a context (running=1 AND pid actually
    /// alive — the join-path blood lesson: DB flags drift, /proc decides).
    fn alive_instance_for(
        &self,
        ctx: &str,
    ) -> Result<Option<(mudra_store::InstanceKey, mudra_store::Instance)>, String> {
        Ok(self
            .store
            .instance_for_context(ctx)
            .map_err(serr)?
            .filter(|(_, i)| i.running == 1 && spawn::pid_alive(i.pid)))
    }

    // ================= verbs =================

    /// Remember this window's parent for the watcher: `Some(page)` when the
    /// request came from a live page (the extension's tabId), in which case the
    /// page tree gets a link it could not learn from CDP.
    fn hand_off_parent(&mut self, parent: Option<u64>, port: u16, url: &str) {
        if let Some(parent) = parent {
            self.pending.push(crate::watch::PendingParent {
                port,
                url: url.to_string(),
                parent,
                ts: crate::watch::now_ms(),
            });
        }
    }

    /// POST /open {url, ctx?, tabId?, proxy?, extensions?}
    /// Instance alive -> join as --app; dead -> new instance (debug port,
    /// proxy/extensions reused from the old row).
    /// POST /open_external {url} — hand the url to the session's default
    /// browser and leave the window stack alone. The console's row action is
    /// this verb: a click on a title says "show me that page", and the page it
    /// already has open is not something the console should jump to.
    pub fn open_external(&mut self, body: &Value) -> Result<Value, String> {
        let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if raw.is_empty() {
            return Err("need url".into());
        }
        let url = spawn::normalize_url(raw);
        self.rt.open_external(&url)?;
        Ok(json!({"url": url}))
    }

    /// Put the focus back where the reader left it after an open that was not
    /// theirs. The window of a new instance maps AFTER `launch_new` returns and
    /// the compositor focuses it at that moment, so focusing the old window
    /// straight away is a second too early: wait until the new window is on
    /// screen (bounded), then hand the focus back. A join opens a tab in a
    /// window that is already there — one short beat is enough.
    /// An open is the reader's own action, and the window cannot be trusted to
    /// arrive focused: page windows are configured `open-focused false` so that a
    /// link from another application never steals the reader's attention, and that
    /// same rule means the compositor will not raise the window the reader DID ask
    /// for. Someone has to say which window they meant.
    ///
    /// Not under the verb, though: a cold chromium takes seconds to map its
    /// window, and the console cannot block on that. The raise goes to a thread
    /// that keeps asking until the window is there and focused (or gives up
    /// after eight seconds — an honest miss beats a stuck verb).
    fn focus_after_open(&mut self, pid: u32, title: &str, url: &str) {
        let title = title.to_string();
        let url = url.to_string();
        std::thread::spawn(move || {
            legit_raise(pid, &title, &url);
        });
    }


    /// Collect a link the reader opened somewhere else: a page row, NO window.
    /// The row is the whole answer — it sorts, tags, ranks and reopens like any
    /// other page — and the daemon fills in the title and the picture
    /// afterwards, in a tab of the context's running browser (closed again) or
    /// in a headless one. A window over the reader's work is not what an open
    /// from another application asked for.
    /// The context a body names: the explicit field, else the tab's, else the
    /// console's. Shared so `/collect` and `/brief` cannot disagree.
    fn ctx_of_body(&mut self, body: &Value) -> Result<String, String> {
        if let Some(c) = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            return Ok(c.to_string());
        }
        let by_tab = self.ctx_for_tab(
            tab_text(body.get("tabId")).as_str(),
            body.get("url").and_then(Value::as_str),
        )?;
        match by_tab {
            Some(c) => Ok(c),
            None => self.current_ctx(),
        }
    }

    /// POST /brief {title, markdown, ctx?, path?} — an agent's digest. The
    /// document becomes a page row of its own (no picture: there is nothing to
    /// look at), and every link it mentions becomes a child row through
    /// `parent_id`, so the links stop being dead text in a file. A link the
    /// context already holds is not copied — the existing row is the honest
    /// record of it, and it keeps the parent it already had.
    ///
    /// With `path` the file is written there (and rewritten on the next call:
    /// the same brief arriving again is the same brief, hence the same row);
    /// without it the document lands in the export directory under the title.
    pub fn brief(&mut self, body: &Value) -> Result<Value, String> {
        let markdown = body
            .get("markdown")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if markdown.trim().is_empty() {
            return Err("brief: empty markdown".into());
        }
        if markdown.len() > 16 * 1024 * 1024 {
            return Err("brief: markdown too large".into());
        }
        let title = body
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            return Err("brief: need a title".into());
        }
        let ctx = self.ctx_of_body(body)?;
        let Some((ik, _)) = self.store.instance_for_context(&ctx).map_err(serr)? else {
            return Err(format!(
                "context {ctx:?} has no browser yet: open a page in it first"
            ));
        };
        let cfg = self.extract_config()?;
        let data = crate::spawn::mudra_home()?;
        let want = body
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                crate::interchange::resolve_path(p).unwrap_or_else(|_| std::path::PathBuf::from(p))
            });
        let (path, display) =
            crate::export::write_document(&cfg, &data, &title, markdown, want.as_deref())?;
        let url = format!("file://{}", path.display());
        let ts = crate::watch::now_ms();
        let page = self
            .store
            .collect_page(ik.id, &url, ts)
            .map_err(serr)?;
        self.store.set_page_title(page, &title).map_err(serr)?;

        // One scan, then a lookup per link: a brief may name forty of them, and
        // forty scans over a store of thousands is the wrong shape.
        let existing: std::collections::HashMap<String, u64> = self
            .store
            .pages_of_instance(ik.id, false)
            .map_err(serr)?
            .into_iter()
            .map(|(k, p)| (p.url, k.id))
            .collect();
        let parent = mudra_store::PageKey { id: page };
        let (mut children, mut reused) = (0u32, 0u32);
        for (text, link) in crate::export::links_in(markdown) {
            if link == url {
                continue;
            }
            match existing.get(&link) {
                // A row the store already held keeps its row and its parent: the
                // brief mentions a page, it does not adopt one.
                Some(_) => reused += 1,
                None => {
                    let id = self.store.collect_page(ik.id, &link, ts).map_err(serr)?;
                    if !text.is_empty() {
                        self.store.set_page_title(id, &text).map_err(serr)?;
                    }
                    if id != page {
                        let child = mudra_store::PageKey { id };
                        self.store.set_parent_once(&child, &parent).map_err(serr)?;
                    }
                }
            }
            children += 1;
        }
        Ok(json!({
            "ok": true,
            "ctx": ctx,
            "page_id": page,
            "path": path.display().to_string(),
            "display": display,
            "children": children,
            "reused": reused,
        }))
    }

    /// POST /brief_done {page_id} — the reader is finished with a brief. The
    /// brief and every link it brought in are marked done in one act: a digest
    /// is dismissed as a whole, and forty individual marks is not a way to do it.
    pub fn brief_done(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let page = self
            .store
            .pages
            .get_row(&mudra_store::PageKey { id: page_id })
            .map_err(serr)?
            .ok_or(format!("page {page_id} not found"))?;
        let ts = crate::watch::now_ms();
        let mut marked = 1u32;
        self.store.mark_done(page_id, ts).map_err(serr)?;
        for (k, p) in self
            .store
            .pages_of_instance(page.instance_id, false)
            .map_err(serr)?
        {
            if p.parent_id == page_id && p.deleted_at == 0 {
                self.store.mark_done(k.id, ts).map_err(serr)?;
                marked += 1;
            }
        }
        let epoch = self.store.epoch().map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"ok": true, "page_id": page_id, "marked": marked}))
    }

    pub fn collect(&mut self, body: &Value) -> Result<Value, String> {
        let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if raw.trim().is_empty() {
            return Err("need url".into());
        }
        let url = spawn::normalize_url(raw);
        let ctx = self.ctx_of_body(body)?;
        // A page row belongs to an instance, and the instance row is the
        // context's identity in the store — not a claim that a process exists.
        // Collecting into a context that never opened a window pre-creates the
        // row (running=0), which is what makes "open this in the background"
        // mean something on a cold profile: a closed row now, and the capture
        // walk starts a headless browser on the profile to fill in the title
        // and the picture.
        let ik = self.store.config_row(&ctx).map_err(serr)?;
        let id = self
            .store
            .collect_page(ik.id, &url, crate::watch::now_ms())
            .map_err(serr)?;
        // A caller that already knows the title (an agent writing a brief) says
        // so: the capture is then optional, and a row that will never get a
        // picture still reads as something.
        if let Some(title) = body
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
        {
            self.store.set_page_title(id, title.trim()).map_err(serr)?;
        }
        // `no_thumb`: a brief, a digest, a machine-written page. Nothing to look
        // at, and at this scale the pictures are the first thing to hit the disk.
        let no_thumb = body
            .get("no_thumb")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !no_thumb {
            self.collect.push(CollectJob {
                page: id,
                url,
                ctx: ctx.clone(),
            });
        }
        Ok(json!({"page_id": id, "ctx": ctx}))
    }

    pub fn open(&mut self, body: &Value) -> Result<Value, String> {
        let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if raw.is_empty() {
            return Err("need url".into());
        }
        let url = spawn::normalize_url(raw);
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => {
                let by_tab = self.ctx_for_tab(
                    tab_text(body.get("tabId")).as_str(),
                    body.get("url").and_then(Value::as_str),
                )?;
                match by_tab {
                    Some(c) => c,
                    None => self.current_ctx()?,
                }
            }
        };
        // Every open that reaches here is the reader's own: a click on a row, a
        // hint inside a page, `mudra open`. A link arriving from another
        // application is a `/collect` — a row with no window — so nothing has to
        // decide whether an open "should" take the focus.
        let inst = self.store.instance_for_context(&ctx).map_err(serr)?;
        // who asked: the only place the parent link can come from — a window
        // mudrad spawns has no CDP openerId. The extension sends its own url
        // (`from`); the chrome tab id it also sends is NOT a CDP target id, so
        // it only works for callers that speak CDP ids (the CLI does).
        let parent = {
            let from = body.get("from").and_then(Value::as_str).unwrap_or_default();
            let by_tab = {
                let tab = tab_text(body.get("tabId"));
                if tab.is_empty() {
                    None
                } else {
                    self.store
                        .page_by_target(&tab)
                        .map_err(serr)?
                        .map(|(k, _)| k.id)
                }
            };
            match by_tab {
                Some(id) => Some(id),
                // no tab id: the extension's own url names the page it came from
                None => match inst.as_ref() {
                    Some((k, _)) if !from.is_empty() => self
                        .store
                        .pages_of_instance(k.id, false)
                        .map_err(serr)?
                        .into_iter()
                        .filter(|(_, p)| p.closed_at == 0 && p.url == from)
                        .max_by_key(|(pk, _)| pk.id)
                        .map(|(pk, _)| pk.id),
                    _ => None,
                },
            }
        };
        // `reuse`: the caller is the console, which never replaces its own page.
        // A URL already open in this context becomes a JUMP — spawning a second
        // window for a page that is already on screen is the one answer a
        // management surface must never give.
        if body.get("reuse").and_then(Value::as_bool).unwrap_or(false)
            && let Some((ik, i)) = inst.as_ref()
            && i.running == 1
            && spawn::pid_alive(i.pid)
        {
            let hit = self
                .store
                .pages_of_instance(ik.id, true)
                .map_err(serr)?
                .into_iter()
                // an OPEN page only: a closed row still remembers its last url,
                // and jumping to it means activating a target that is gone
                .filter(|(_, p)| p.closed_at == 0 && same_page(&p.url, &url))
                .min_by_key(|(pk, _)| pk.id);
            if let Some((pk, p)) = hit {
                self.rt.activate_target(i.port as u16, &p.target_id)?;
                self.rt.focus_window(i.pid, &p.title, &p.url); // best effort
                self.store
                    .history_bump(&p.url, &p.title, crate::watch::now_ms())
                    .map_err(serr)?;
                return Ok(json!({
                    "mode": "reused",
                    "reused": true,
                    "page_id": pk.id,
                    "url": p.url,
                    "ctx": ctx,
                }));
            }
        }
        // alive? join. dead? new instance reusing the old row's config.
        let alive = inst
            .as_ref()
            .filter(|(_, i)| i.running == 1 && spawn::pid_alive(i.pid));
        if let Some((_, i)) = alive {
            let (port, ext) = (i.port as u16, or_none(&i.extensions));
            self.rt
                .launch_join(&ctx, &url, self.proxy.as_deref(), ext)
                .map_err(|e| e.to_string())?;
            let title = self
                .store
                .page_title_for_url(&url)
                .map_err(serr)?
                .unwrap_or_default();
            self.store
                .history_bump(&url, &title, crate::watch::now_ms())
                .map_err(serr)?;
            self.hand_off_parent(parent, port, &url);
            self.focus_after_open(i.pid, &title, &url);
            return Ok(json!({"mode": "joined", "port": port, "ctx": ctx}));
        }
        // The store is a record; the machine is the truth. A browser that
        // outlived a daemon restart still owns its profile (SingletonLock) and
        // still serves its own devtools port — spawning here would only produce
        // a second chromium that refuses to start (profile singleton) and
        // overwrite the row that pointed at the live one, orphaning its pages.
        if let Some((pid, port)) = spawn::live_instance(&self.rt.profile_dir(&ctx)) {
            let ext = inst
                .as_ref()
                .and_then(|(_, i)| or_none(&i.extensions).map(str::to_string));
            self.store
                .launch_started(
                    inst.as_ref().map(|(k, _)| k),
                    &ctx,
                    port as u32,
                    pid,
                    self.proxy.as_deref(),
                    ext.as_deref(),
                )
                .map_err(serr)?;
            self.rt
                .launch_join(&ctx, &url, self.proxy.as_deref(), ext.as_deref())
                .map_err(|e| e.to_string())?;
            let title = self
                .store
                .page_title_for_url(&url)
                .map_err(serr)?
                .unwrap_or_default();
            self.store
                .history_bump(&url, &title, crate::watch::now_ms())
                .map_err(serr)?;
            self.hand_off_parent(parent, port, &url);
            self.focus_after_open(pid, &title, &url);
            return Ok(json!({ "mode": "adopted", "port": port, "pid": pid, "ctx": ctx }));
        }
        // new instance: the proxy comes from config.kdl (per-context rows no
        // longer carry one); extensions stay per-context
        let proxy = self.proxy.clone();
        let ext = inst
            .as_ref()
            .and_then(|(_, i)| or_none(&i.extensions).map(str::to_string));
        let reuse = inst.as_ref().map(|(k, _)| k.clone());
        let port = spawn::free_port(9200, 200).map_err(|e| e.to_string())?;
        let pid = self
            .rt
            .launch_new(&ctx, &url, port, proxy.as_deref(), ext.as_deref())?;
        self.store
            .launch_started(
                reuse.as_ref(),
                &ctx,
                port as u32,
                pid,
                proxy.as_deref(),
                ext.as_deref(),
            )
            .map_err(serr)?;
        // remembered site width: spawn side effect (blocking, 3s budget)
        if let Some((_, sw)) = self
            .store
            .site_width(&mudra_store::url_site(&url))
            .map_err(serr)?
        {
            self.rt.apply_site_width(pid, sw.proportion.0);
        }
        self.store
            .history_bump(&url, "", crate::watch::now_ms())
            .map_err(serr)?;
        self.hand_off_parent(parent, port, &url);
        self.focus_after_open(pid, "", &url);
        Ok(json!({"mode": "new", "port": port, "pid": pid, "ctx": ctx}))
    }

    /// POST /visit {url} — the `open` verb's daemon half. `open` navigates the
    /// calling page in place, so nobody else writes its History row: the
    /// watcher only refreshes the existing page row on a URL change. This
    /// resolves the input through the same `spawn::normalize_url` that `/open`
    /// uses (one meaning for "bing" across both opening verbs) and records the
    /// visit. No epoch bump: History is not panel-visible (same as `history_bump`
    /// from `/open`).
    pub fn visit(&mut self, body: &Value) -> Result<Value, String> {
        let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if raw.is_empty() {
            return Err("need url".into());
        }
        let url = spawn::normalize_url(raw);
        let title = self
            .store
            .page_title_for_url(&url)
            .map_err(serr)?
            .unwrap_or_default();
        self.store
            .history_bump(&url, &title, crate::watch::now_ms())
            .map_err(serr)?;
        Ok(json!({ "url": url }))
    }

    /// POST /export {path?} — write the history table as the exchange file
    /// (`interchange`: NDJSON, one record per line, RFC 3339 timestamps).
    /// The argument is the palette's raw text — empty means the default file
    /// under the data directory, `~`/relative resolve against home.
    pub fn export_history(&mut self, body: &Value) -> Result<Value, String> {
        let arg = body.get("path").and_then(Value::as_str).unwrap_or_default();
        let path = crate::interchange::resolve_path(arg)?;
        let rows = crate::interchange::export(self.store, &path)?;
        Ok(json!({"path": crate::interchange::display_path(&path), "rows": rows}))
    }

    /// POST /import {path?} — fold an exchange file into the history table.
    /// Folding is idempotent (`MudraStore::history_absorb` takes the max of
    /// counter and timestamp), so re-running the same import is a no-op and a
    /// stale file cannot walk a live row backwards. `invalid` counts skipped
    /// lines: bad JSON, no url, or a `last_visit` that is not RFC 3339 UTC.
    pub fn import_history(&mut self, body: &Value) -> Result<Value, String> {
        let arg = body.get("path").and_then(Value::as_str).unwrap_or_default();
        let path = crate::interchange::resolve_path(arg)?;
        let r = crate::interchange::import(self.store, &path)?;
        Ok(json!({
            "path": crate::interchange::display_path(&path),
            "rows": r.rows,
            "created": r.created,
            "updated": r.updated,
            "invalid": r.invalid,
        }))
    }

    /// POST /extract_rules {url} — the per-page rules the extension applies
    /// before converting the DOM: built-in defaults, the `export` group's
    /// scalars, then the longest matching per-host rule. `dir` and
    /// `frontmatter` stay daemon-side and never travel.
    pub fn extract_rules(&mut self, body: &Value) -> Result<Value, String> {
        let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if !url.contains("://") {
            return Err("export: url required".into());
        }
        let cfg = self.extract_config()?;
        let rows: Vec<mudra_store::ExtractRule> = self
            .store
            .extract_rules_all()
            .map_err(serr)?
            .into_iter()
            .map(|(_, r)| r)
            .collect();
        Ok(json!({ "rules": crate::export::rules_for(&cfg, url, &rows) }))
    }

    /// POST /extract_rule_set {key, …fields} — write one row of the extraction table.
    /// `key` is `tpl:<name>` or `site:<host>`: a template, or a host's binding to
    /// one. Absent fields are left as they were, so the console can change one
    /// thing without sending the rest back.
    pub fn extract_rule_set(&mut self, body: &Value) -> Result<Value, String> {
        let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
        if !(key.starts_with("tpl:") || key.starts_with("site:")) || key.len() < 5 {
            return Err("export rule: key must be `tpl:<name>` or `site:<host>`".into());
        }
        let mut row = self
            .store
            .extract_rule_by_key(key)
            .map_err(serr)?
            .map(|(_, r)| r)
            .unwrap_or(mudra_store::ExtractRule {
                key: key.to_string(),
                enabled: 1,
                ..Default::default()
            });
        let text = |field: &str, into: &mut String| {
            if let Some(v) = body.get(field).and_then(Value::as_str) {
                *into = v.trim().to_string();
            }
        };
        text("template", &mut row.template);
        text("content", &mut row.content);
        text("drop", &mut row.drop);
        text("images", &mut row.images);
        text("links", &mut row.links);
        text("meta", &mut row.meta);
        text("filename", &mut row.filename);
        if let Some(v) = body.get("minWidth").and_then(Value::as_u64) {
            row.min_width = v as u32;
        }
        if let Some(v) = body.get("h1").and_then(Value::as_bool) {
            row.h1 = u8::from(v);
        }
        if let Some(v) = body.get("enabled").and_then(Value::as_bool) {
            row.enabled = u8::from(v);
        }
        row.updated_at = crate::watch::now_ms();
        let (id, created) = self.store.extract_rule_put(&row).map_err(serr)?;
        Ok(json!({"ok": true, "key": key, "id": id, "created": created}))
    }

    /// POST /extract_rule_ls {} — every row of the extraction table, templates first.
    pub fn extract_rule_ls(&mut self) -> Result<Value, String> {
        let rows: Vec<Value> = self
            .store
            .extract_rules_all()
            .map_err(serr)?
            .into_iter()
            .map(|(_, r)| {
                json!({
                    "key": r.key, "template": r.template, "content": r.content,
                    "drop": r.drop, "minWidth": r.min_width, "images": r.images,
                    "links": r.links, "meta": r.meta, "h1": r.h1 != 0,
                    "filename": r.filename, "enabled": r.enabled != 0,
                    "updated_at": r.updated_at,
                })
            })
            .collect();
        Ok(json!({"ok": true, "rules": rows}))
    }

    /// POST /setting_set {key, value} — override one extension-facing config key.
    /// The key decides the type (`config::kind_of`), so the console's text field is
    /// the whole input surface: a number, a colour, a selector and a switch are all
    /// "text that the key knows how to read".
    pub fn setting_set(&mut self, body: &Value) -> Result<Value, String> {
        let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
        let value = body.get("value");
        if key.is_empty() {
            return Err("setting: key required".into());
        }
        let Some(kind) = crate::config::kind_of(key) else {
            return Err(format!("setting: {key} is not a key the extension reads"));
        };
        // A JSON null, or a JSON value that is not the kind, is refused here rather
        // than stored: a row that cannot be read back is worse than no row.
        let text = match value {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            _ => return Err(format!("setting: {key} needs a value")),
        };
        let Some(parsed) = crate::config::parse_value(kind, &text) else {
            return Err(format!("setting: {key} is {kind:?}, not {text:?}"));
        };
        let now = crate::watch::now_ms();
        let (id, created) = self.store.setting_put(key, &text, now).map_err(serr)?;
        self.announce(std::iter::once((key.to_string(), parsed)).collect());
        Ok(json!({ "ok": true, "key": key, "id": id, "created": created }))
    }

    pub fn setting_unset(&mut self, body: &Value) -> Result<Value, String> {
        let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
        if key.is_empty() {
            return Err("setting: key required".into());
        }
        let gone = self.store.setting_delete(key).map_err(serr)?;
        // What the key is worth once the override is gone: the floor's value, or
        // nothing at all if this daemon never had one.
        let restored = self.cfg_floor.get(key).cloned().unwrap_or(Value::Null);
        self.announce(std::iter::once((key.to_string(), restored)).collect());
        Ok(json!({ "ok": true, "key": key, "cleared": gone }))
    }

    /// POST /setting_reset {group} — hand one section of the console back to the
    /// defaults this daemon started with. The section IS a KDL group, so the verb
    /// takes the group's name and deletes whatever the store holds for its keys;
    /// one frame announces the restored values, and the console needs no second
    /// read to know what they are.
    pub fn setting_reset(&mut self, body: &Value) -> Result<Value, String> {
        let group = body.get("group").and_then(Value::as_str).unwrap_or("").trim();
        let Some(table) = crate::config::group_keys(group) else {
            return Err(format!("setting: {group} is not a section of config.kdl"));
        };
        let mut patch = serde_json::Map::new();
        let mut cleared = Vec::new();
        for (_, key) in table {
            if self.store.setting_delete(key).map_err(serr)? {
                cleared.push(*key);
            }
            if let Some(v) = self.cfg_floor.get(*key) {
                patch.insert((*key).to_string(), v.clone());
            }
        }
        self.announce(patch);
        Ok(json!({ "ok": true, "group": group, "cleared": cleared }))
    }

    /// Tell every open window what a write did: ONLY the keys it moved, with the
    /// value now in force. A window that was not listening reads `/config` when it
    /// opens; a window that is listening needs no read at all.
    fn announce(&self, patch: serde_json::Map<String, Value>) {
        if patch.is_empty() {
            return;
        }
        // Err = nobody is listening, which is not a failure of the write.
        let _ = self
            .cfg_tx
            .send(json!({ "config": Value::Object(patch) }));
    }

    /// POST /setting_ls {} — every key the extension reads, with its place in
    /// `config.kdl` (the console's sections ARE the file's sections), the control
    /// to draw for it, and the value in force.
    ///
    /// The control comes from the key, not from the caller: a colour is a colour
    /// because of what it does, and a page that had to be told would drift from
    /// the keys the moment one is added.
    pub fn setting_ls(&mut self) -> Result<Value, String> {
        let cfg = self.config_now()?;
        let overridden: std::collections::BTreeMap<String, String> = self
            .store
            .settings_all()
            .map_err(serr)?
            .into_iter()
            .map(|(_, r)| (r.key, r.value))
            .collect();
        let rows: Vec<Value> = crate::config::key_infos()
            .into_iter()
            .map(|info| {
                let stored = overridden.get(info.key).cloned().unwrap_or_default();
                let in_force = match cfg.get(info.key) {
                    Some(v) if v.is_string() => json!(v.as_str().unwrap_or_default()),
                    Some(v) => json!(v.to_string()),
                    None => Value::Null,
                };
                let (min, max, step) = crate::config::range_of(info.key)
                    .map(|(a, b, c)| (json!(a), json!(b), json!(c)))
                    .unwrap_or((Value::Null, Value::Null, Value::Null));
                json!({
                    "group": info.group,
                    "name": info.name,
                    "key": info.key,
                    "control": crate::config::control_of(info.key),
                    "min": min,
                    "max": max,
                    "step": step,
                    "help": crate::config::help_of(info.key),
                    "value": in_force,
                    "override": if stored.is_empty() { Value::Null } else { json!(stored) },
                })
            })
            .collect();
        Ok(json!({ "ok": true, "settings": rows }))
    }

    pub fn extract_rule_del(&mut self, body: &Value) -> Result<Value, String> {
        let key = body.get("key").and_then(Value::as_str).unwrap_or("").trim();
        if key.is_empty() {
            return Err("export rule: key required".into());
        }
        let gone = self.store.extract_rule_delete(key).map_err(serr)?;
        Ok(json!({"ok": true, "key": key, "deleted": gone}))
    }

    /// POST /exported {url} — does this page have a markdown copy on disk, and
    /// where. Asked before offering the copy: an export is a file, and a file can
    /// be deleted from outside mudra, so the answer is the disk's, not a flag's.
    pub fn exported(&mut self, body: &Value) -> Result<Value, String> {
        let url = body.get("url").and_then(Value::as_str).unwrap_or("").trim();
        if url.is_empty() {
            return Err("url required".into());
        }
        let data_dir = crate::spawn::mudra_home()?;
        // The copy is found, not remembered: the file is named after the page id,
        // so a prefix under the export directory is the whole record.
        let id = self
            .store
            .page_id_for_url(url)
            .map_err(serr)?
            .unwrap_or(0);
        let cfg = self.extract_config()?;
        let dir = crate::export::dir_of(&cfg, &data_dir);
        Ok(match crate::export::find_for(&dir, id) {
            Some(path) => json!({
                "ok": true,
                "url": url,
                "page_id": id,
                "path": crate::interchange::display_path(&path),
                "absolute": path,
            }),
            None => json!({"ok": true, "url": url, "page_id": id, "path": Value::Null}),
        })
    }

    /// POST /export_md {url, title, markdown, meta} — write one page under the
    /// configured directory, named after the page's row. `display` is the path
    /// with `$HOME` shortened for the status bar; `path` is absolute.
    pub fn export_md(&mut self, body: &Value) -> Result<Value, String> {
        let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
        let title = body
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let markdown = body
            .get("markdown")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if markdown.trim().is_empty() {
            return Err("export: empty markdown".into());
        }
        // A page's text is kilobytes; anything past this is a bug or an abuse.
        if markdown.len() > 16 * 1024 * 1024 {
            return Err("export: markdown too large".into());
        }
        let cfg = self.extract_config()?;
        // An extractor that found almost nothing did not find a document — it
        // found a captcha, a login wall or an error page. Writing that leaves a
        // note the reader has to notice and delete, so it is refused here.
        let floor = crate::export::min_chars(&cfg);
        let chars = markdown.trim().chars().count();
        if floor > 0 && chars < floor {
            return Err(format!(
                "export: page looks empty ({chars} chars < {floor}); nothing saved"
            ));
        }
        let data_dir = crate::spawn::mudra_home()?;
        // The shape is the template's, not this verb's: the same rule set the
        // extension was given (`/extract_rules`) decides the file name and which
        // page facts reach the frontmatter.
        let rows: Vec<mudra_store::ExtractRule> = self
            .store
            .extract_rules_all()
            .map_err(serr)?
            .into_iter()
            .map(|(_, r)| r)
            .collect();
        let rules = crate::export::rules_for(&cfg, url, &rows);
        let meta = body.get("meta").cloned().unwrap_or(Value::Null);
        // A page that was never opened has no row and no id: its export falls back
        // to the title alone (an agent handing over a document).
        let id = self
            .store
            .page_id_for_url(url)
            .map_err(serr)?
            .unwrap_or(0);
        let (path, display) = crate::export::write_with(
            &cfg, &data_dir, url, title, markdown, &meta, &rules, id,
        )?;
        Ok(json!({ "path": path.display().to_string(), "display": display }))
    }

    /// The three config layers, folded. The export group is read per request:
    /// a rules edit needs no daemon restart, same rule as `/config`.
    fn extract_config(&self) -> Result<Value, String> {
        crate::config::load(self.config_default, self.config_user, self.config_local)
    }

    /// The config as the extension would receive it: the file layers with the
    /// store's overrides folded on top. The console reads this instead of the file
    /// so a row shows the value in force, not the value NixOS wrote before someone
    /// changed it.
    fn config_now(&self) -> Result<Value, String> {
        let mut cfg = self.cfg_floor.clone();
        let overrides: Vec<(String, String)> = self
            .store
            .settings_all()
            .map_err(serr)?
            .into_iter()
            .map(|(_, r)| (r.key, r.value))
            .collect();
        crate::config::apply_overrides(&mut cfg, &overrides);
        Ok(cfg)
    }

    /// Built-ins only. The caller's list is preferred; this is the fallback a
    /// test or a failed config read gets, and it keeps Chromium's own windows
    /// hidden rather than showing them.
    fn builtin_exclusions() -> Vec<String> {
        crate::pages::BUILTINS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    /// POST /history {query?, limit?} — address-bar candidates: the store's
    /// four-leg ranking over the history log (addressing-text BM25 x
    /// subsequence similarity x visits x recency, fused with RRF).
    /// Read-only: no epoch, no runtime call.
    pub fn history(&self, body: &Value) -> Result<Value, String> {
        let query = body
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let limit = body
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(10)
            .clamp(1, 50) as usize;
        let cands = self.store.history_search(query, limit).map_err(serr)?;
        Ok(json!({"candidates": cands
            .iter()
            .map(|h| json!({"url": h.url, "title": h.title, "visits": h.visits}))
            .collect::<Vec<_>>()}))
    }

    /// POST /events {cursor?, limit?} — the read-only replay window of
    /// the extension-protocol event log (ADR-extension-protocol §4).
    /// Consumers own their cursor; the daemon never advances it. The
    /// live stdio fan-out reads this same surface through the session
    /// loop (the host pulls the window on each epoch change); the pull
    /// path is complete on its own (at-least-once: a consumer that
    /// dies mid-page simply does not advance and re-reads).
    ///
    /// `{tail: N}` is the log-view form of the very same read: the
    /// newest N rows, id ascending, N doubling as the cap. It is exact
    /// rather than approximate because event ids are a dense counter
    /// (append-only, no delete path), so `head - N` is the cursor. The
    /// `cursor` contract is untouched.
    pub fn events(&self, body: &Value) -> Result<Value, String> {
        let head = self.store.event_head().map_err(serr)?;
        let (cursor, limit) = match body.get("tail").and_then(Value::as_u64) {
            Some(n) => {
                let n = n.clamp(1, 500);
                (head.saturating_sub(n), n as usize)
            }
            None => (
                body.get("cursor").and_then(Value::as_u64).unwrap_or(0),
                body.get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 500) as usize,
            ),
        };
        let rows = self.store.events_since(cursor, limit).map_err(serr)?;
        Ok(json!({"events": rows
            .iter()
            .map(|(id, e)| json!({"id": id, "kind": e.kind, "args": serde_json::from_str::<Value>(&e.args).unwrap_or(Value::String(e.args.clone())), "at": e.at}))
            .collect::<Vec<_>>(),
            // the log head (the counter, no allocation): a log view
            // shows it, a cursor consumer can use it to tell "caught
            // up" from "the daemon restarted"
            "head": head}))
    }

    /// POST /add {url, ctx?} — join only; never silently spawns.
    pub fn add(&mut self, body: &Value) -> Result<Value, String> {
        let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
        if raw.is_empty() {
            return Err("need url".into());
        }
        let url = spawn::normalize_url(raw);
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (_, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running; use open first"))?;
        self.rt
            .launch_join(&ctx, &url, self.proxy.as_deref(), or_none(&inst.extensions))?;
        self.store
            .history_bump(&url, "", crate::watch::now_ms())
            .map_err(serr)?;
        Ok(json!({"mode": "joined", "port": inst.port, "ctx": ctx}))
    }

    /// POST /vault {ctx?} — the password manager's own UI, as a window.
    ///
    /// Why a verb and not a click: every window here is `--app`, so there is no
    /// toolbar and an extension's action popup has nowhere to open from —
    /// measured, `Ctrl+Shift+Y` (the command the vault's manifest declares)
    /// does nothing at all. The popup is still a page, so it can be opened as
    /// one; the id comes out of the profile (a path hash, written down by
    /// chromium) and the path inside it out of the manifest, so this works for
    /// any extension mudra ships and fails loudly rather than opening a blank
    /// window when either is missing.
    fn vault(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let dir = self
            .vault_dir
            .clone()
            .ok_or("no extension installed under <data>/extensions/")?;
        let url = self.rt.extension_popup_url(&ctx, &dir)?.ok_or_else(|| {
            format!(
                "ctx {ctx:?} has never loaded {} — open a window there once",
                dir.display()
            )
        })?;
        let mut out = self.open(&json!({"url": url, "ctx": ctx}))?;
        out["vault"] = Value::from(url);
        Ok(out)
    }

    /// POST /close_page {query, ctx?} — close the CDP target only; the
    /// watcher's destroyed event performs the row teardown (single path).
    pub fn close_page(&mut self, body: &Value) -> Result<Value, String> {
        let query = body
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if query.is_empty() {
            return Err("need query".into());
        }
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (k, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let hit = self
            .store
            .pages_of_instance(k.id, false)
            .map_err(serr)?
            .into_iter()
            .find(|(_, p)| p.closed_at == 0 && (p.url.contains(query) || p.title.contains(query)))
            .ok_or(format!("no open page in ctx {ctx:?} matching {query:?}"))?;
        self.rt.close_target(inst.port as u16, &hit.1.target_id)?;
        Ok(json!({"closed": hit.1.url}))
    }

    /// POST /close_ctx {ctx?} — SIGTERM the instance; watcher teardown follows.
    pub fn close_ctx(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (_, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        self.rt.kill(inst.pid)?;
        Ok(json!({"closed": ctx}))
    }

    /// POST /ctx {ctx} — switch the current context (situation leaf check
    /// in the store; bump notifies the panel header).
    pub fn set_ctx(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .unwrap_or_default();
        match self.store.set_context(ctx).map_err(serr)? {
            Some(epoch) => {
                self.rt.notify(epoch);
                Ok(json!({"ctx": ctx}))
            }
            None => Err(format!("not a situation leaf: {ctx:?}")),
        }
    }

    /// POST /tag {tabId?, url?, tag} — toggle on the resolved open page.
    pub fn tag(&mut self, body: &Value) -> Result<Value, String> {
        let tag_name = body.get("tag").and_then(Value::as_str).unwrap_or_default();
        if tag_name.is_empty() {
            return Err("need tag".into());
        }
        let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
        let tab_id = tab_text(body.get("tabId"));
        let ctx = self
            .ctx_for_tab(&tab_id, if url.is_empty() { None } else { Some(url) })?
            .ok_or("need tabId and url to resolve page")?;
        let (tk, _) = self
            .store
            .tag_by_name(tag_name)
            .map_err(serr)?
            .into_iter()
            .next()
            .ok_or(format!("tag not found: {tag_name}"))?;
        let (k, _) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("no instance for ctx {ctx}"))?;
        let prefix = url.split('#').next().unwrap_or(url);
        let (pk, _) = self
            .store
            .pages_of_instance(k.id, false)
            .map_err(serr)?
            .into_iter()
            .filter(|(_, p)| p.closed_at == 0 && p.url.starts_with(prefix))
            .max_by_key(|(k, _)| k.id)
            .ok_or("page not open in this ctx")?;
        let added = self
            .store
            .page_tag_toggle(&pk, &tk, crate::watch::now_ms())
            .map_err(serr)?;
        self.rt.notify(self.store.epoch().map_err(serr)?);
        Ok(json!({"tag": tag_name, "action": if added { "added" } else { "removed" }}))
    }

    /// POST /tags {parent?} — tree drilling data source.
    pub fn tags(&mut self, body: &Value) -> Result<Value, String> {
        let parent = body.get("parent").and_then(Value::as_str);
        let children = match parent {
            Some(name) => match self
                .store
                .tag_by_name(name)
                .map_err(serr)?
                .into_iter()
                .next()
            {
                Some((k, _)) => self.store.tag_children(k.id as i32).map_err(serr)?,
                None => Vec::new(),
            },
            None => self.store.tag_children(-1).map_err(serr)?,
        };
        Ok(json!({"tags": children.into_iter().map(|(_, t)| t.name).collect::<Vec<_>>()}))
    }

    /// POST /pages {ctx?} — open-page list (across contexts).
    pub fn pages(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty());
        let exclude = if self.excluded.is_empty() {
            Self::builtin_exclusions()
        } else {
            self.excluded.clone()
        };
        let running: std::collections::HashMap<u32, String> = self
            .running_instances()?
            .into_iter()
            .map(|(k, i)| (k.id, i.profile))
            .collect();
        // one scan for every row (see the note in /ctx_pages)
        let mut out = Vec::new();
        for (pk, p) in self.store.live_pages().map_err(serr)? {
            let Some(profile) = running.get(&p.instance_id) else {
                continue;
            };
            if ctx.is_some_and(|c| c != profile.as_str()) {
                continue;
            }
            if p.closed_at == 0 && !crate::pages::hidden_in(&exclude, &p.url) {
                out.push(json!({"id": pk.id, "title": p.title, "url": p.url, "ctx": profile}));
            }
        }
        Ok(json!({"pages": out}))
    }

    /// POST /focus_page {page_id} — CDP activate + WM bring-forward.
    /// A switch counts only when both happen (Python contract: the WM
    /// failure must not block the CDP activate).
    pub fn focus_page(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        let page = self
            .store
            .pages
            .get_row(&pk)
            .map_err(serr)?
            .filter(|p| p.closed_at == 0 && p.deleted_at == 0)
            .ok_or(format!("page {page_id} not found"))?;
        let inst = self
            .store
            .instances
            .get_row(&mudra_store::InstanceKey {
                id: page.instance_id,
            })
            .map_err(serr)?
            .filter(|i| i.running == 1 && spawn::pid_alive(i.pid))
            .ok_or("instance down")?;
        self.rt.activate_target(inst.port as u16, &page.target_id)?;
        self.rt.focus_window(inst.pid, &page.title, &page.url); // best effort
        // The click is the record: what the browser shows afterwards is not
        // something the console can see (the reader switches windows freely),
        // so the visit goes where the address bar's ranking already lives —
        // one `visits` counter and one `last_at` per url. The page row itself
        // is untouched, so it is marked dirty for the push.
        self.store
            .history_bump(&page.url, &page.title, crate::watch::now_ms())
            .map_err(serr)?;
        let epoch = self.store.mark_page_dirty(page_id).map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"focused": page_id, "port": inst.port}))
    }

    /// POST /hop_page {step, tabId?, page_id?} — focus the previous/next open
    /// page, walking the ring that `/pages` lists (wrapping at both ends).
    ///
    /// The ring is every live page, not the caller's own context: a mudra page
    /// is a window, the reader's windows belong to one profile or another by
    /// accident of where the link was found, and a hop that stopped at the
    /// profile boundary would need a mode ("hops inside this profile only")
    /// that the key cannot express. Same ring `P` shows, so the order a hop
    /// takes is the order that list puts on screen.
    ///
    /// The caller names itself either with an explicit `page_id` or with the
    /// chrome tabId the extension already sends; the tab id is not a CDP target
    /// id, so it resolves through the store (the same resolution `/tag` uses).
    /// Without either, the hop starts at the head of the ring rather than
    /// guessing a position from window focus — focus lies after a WM raise.
    pub fn hop_page(&mut self, body: &Value) -> Result<Value, String> {
        let step = body.get("step").and_then(Value::as_i64).unwrap_or(1);
        if step == 0 {
            return Err("step 0 is not a hop".into());
        }
        let here = match body
            .get("page_id")
            .and_then(Value::as_u64)
            .filter(|id| *id != 0)
        {
            Some(id) => Some(id),
            None => {
                let tab = tab_text(body.get("tabId"));
                let by_tab = if tab.is_empty() {
                    None
                } else {
                    self.store
                        .page_by_target(&tab)
                        .map_err(serr)?
                        .map(|(k, _)| k.id)
                };
                // The extension's identity is a chrome tab id, which is not a
                // CDP target id, so the store lookup above usually answers
                // nothing. The page's own address does name it — the same
                // reverse lookup `/ctx_status` falls back to.
                match by_tab {
                    Some(id) => Some(id),
                    None => {
                        let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
                        self.page_by_url(url)?
                    }
                }
            }
        };
        let ring: Vec<u64> = self.pages(&json!({}))?["pages"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| p.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default();
        if ring.len() < 2 {
            return Err("only one open page".into());
        }
        let n = ring.len() as i64;
        let idx = match here.and_then(|h| ring.iter().position(|id| *id == h)) {
            Some(i) => (i as i64 + step).rem_euclid(n) as usize,
            // No caller: start at the end the hop comes from (the first page
            // going forward, the last going back) instead of inventing a
            // position — the wrong guess would still focus a real page, which
            // is the kind of failure nobody reports.
            None if step > 0 => 0,
            None => (n - 1) as usize,
        };
        self.focus_page(&json!({ "page_id": ring[idx] }))?;
        Ok(json!({ "focused": ring[idx], "index": idx, "total": ring.len() }))
    }

    /// POST /ctx_status {tabId?, url?} — the extension bar data source.
    pub fn ctx_status(&mut self, body: &Value) -> Result<Value, String> {
        let url = body
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let tab_id = tab_text(body.get("tabId"));
        let role = if url.starts_with(&format!("http://127.0.0.1:{PANEL_PORT}/")) {
            "console"
        } else {
            "page"
        };
        if role == "console" {
            return Ok(json!({
                "ctx": Value::Null, "tags": [], "capsules": "", "role": role,
                "page_id": Value::Null,
            }));
        }
        let by_tab = self.ctx_for_tab(&tab_id, if url.is_empty() { None } else { Some(&url) })?;
        let ctx = match by_tab {
            Some(c) => Some(c),
            None => self.ctx_for_url(&url)?,
        };
        let mut tags: Vec<String> = Vec::new();
        // The bar draws the page's own controls, so the answer carries the row's
        // mark and numbers as well: one round trip already has the page in hand,
        // and a second verb per control would make every click two.
        let mut page_id: Option<u64> = None;
        let mut tag_ids: Vec<u32> = Vec::new();
        let mut st = mudra_store::PageStateBlob::default();
        let prefix = url.split('#').next().unwrap_or(&url);
        if let Some(ref c) = ctx
            && let Some((k, _)) = self.store.instance_for_context(c).map_err(serr)?
            && let Some((pk, _)) = self
                .store
                .pages_of_instance(k.id, false)
                .map_err(serr)?
                .into_iter()
                .filter(|(_, p)| p.closed_at == 0 && p.url.starts_with(prefix))
                .max_by_key(|(k, _)| k.id)
        {
            page_id = Some(pk.id);
            st = self.store.page_state(pk.id).map_err(serr)?;
            for tk in self.store.tags_of_page(&pk).map_err(serr)? {
                tags.push(self.store.tag_path_string(&tk).map_err(serr)?);
                tag_ids.push(tk.id);
            }
        }
        // SSR capsules: the bar drops this string in verbatim (the tag
        // forest renders it, the content script cannot compile the crate).
        let owned: Vec<&str> = tags.iter().map(String::as_str).collect();
        let capsules = tag_forest::capsules_html(&owned);
        Ok(json!({
            "ctx": ctx, "tags": tags, "capsules": capsules, "role": role,
            "page_id": page_id,
            "read": st.read(), "pinned": st.is_pinned(),
            "importance": st.importance, "urgency": st.urgency,
            "tag_ids": tag_ids,
        }))
    }

    // ============ R2 slice 2: panel control-plane verbs ============

    /// POST /forest — the whole tag forest, recursive, plus the context
    /// switcher data (port of ui.py `_forest` + `_contexts`). Shapes are
    /// the panel's existing contract: roots carry `root: true` and
    /// `rank_axis` (the glyph table lives in the tag-forest crate, one
    /// source for SSR bar, panel and mudrad); non-roots carry `path`
    /// (`::`-joined) and `rank` — `0` (unranked) marshals as JSON null,
    /// because the panel discriminates plain tags by `rank === null` and
    /// selects rank nodes by `rank === k`; the okm row has no null.
    pub fn forest(&self) -> Result<Value, String> {
        let (rows, by_parent) = forest_rows(self.store)?;
        let roots: Vec<Value> = rows
            .iter()
            .enumerate()
            .filter(|(_, (_, t))| t.parent_id == -1)
            .map(|(i, _)| build_root(&rows, &by_parent, i))
            .collect();
        // situation leaves in id order (Python `_contexts` ORDER BY t.id);
        // the current context resolves exactly like the panel's `load()`
        // default so one round trip carries the full header state.
        let contexts: Vec<String> = rows
            .iter()
            .position(|(_, t)| t.parent_id == -1 && t.name == "situation")
            .and_then(|i| {
                by_parent
                    .get(&(rows[i].0.id as i64))
                    .map(|kids| kids.iter().map(|&k| rows[k].1.name.clone()).collect())
            })
            .unwrap_or_default();
        Ok(json!({
            "forest": roots,
            "contexts": contexts,
            "current": self.current_ctx()?,
        }))
    }

    /// POST /ctx_pages {ctx?} — every undeleted page of a context,
    /// closed ones included (the panel strikes them through and offers
    /// ↻/🗑). Port of ui.py `_pages`: position-ordered, title falls back
    /// to url, tag_ids ride along so rank/capsule state needs no extra
    /// round trip.
    pub fn ctx_pages(&self, body: &Value) -> Result<Value, String> {
        // The panel shows every context at once (there is no ctx switch), so
        // an ABSENT ctx means "every instance, live or stopped": the list is
        // history, and closing the last window stops the instance — a
        // running-only scan blanked the panel at exactly that moment. The CLI
        // and the extension still pass a ctx and get the old single-context
        // answer.
        let ctx = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        // `q` is the database search behind the panel's Enter: the store's
        // page recall (the matcher /focus and the bar's history filter use).
        // Every keystroke before that is filtered on the client.
        let q = body
            .get("q")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let keep: Option<std::collections::HashSet<u64>> = if q.is_empty() {
            None
        } else {
            Some(
                self.store
                    .pages_by_fragment(&q)
                    .map_err(serr)?
                    .into_iter()
                    .map(|(k, _)| k.id)
                    .collect(),
            )
        };
        let insts = match &ctx {
            Some(c) => self.store.instance_by_profile(c).map_err(serr)?,
            None => self.all_instances()?,
        };
        // Resolved ONCE per call. Per row it was the read's whole cost: a
        // 2.1 ms/page config parse (measured, ADR-console-delta-push).
        let exclude = if self.excluded.is_empty() {
            Self::builtin_exclusions()
        } else {
            self.excluded.clone()
        };
        // Both joins run once per request, not per row: every index probe pays
        // the engine's iterator setup (O(keyspace)) whatever it returns, so a
        // probe per page turned this read quadratic in the archive.
        let mut by_inst: std::collections::HashMap<
            u32,
            Vec<(mudra_store::PageKey, mudra_store::Page)>,
        > = std::collections::HashMap::new();
        for (k, p) in self.store.live_pages().map_err(serr)? {
            by_inst.entry(p.instance_id).or_default().push((k, p));
        }
        let tags = self.store.tags_of_all_pages().map_err(serr)?;
        // one page state per row rides one scan: opens, the last open, the
        // numbers and the finish all come from the same blob. The history log's
        // per-url visit count used to ride here too; it measures the ADDRESS, not
        // this page, and two counters that disagree under one label is worse
        // than one
        let states = self.store.page_states().map_err(serr)?;
        let mut out = Vec::new();
        // Rows this answer leaves out, counted rather than dropped silently:
        // the panel shows a total, and a total that cannot be reconciled with
        // storage is a number nobody can check. Two causes, one tally — what a
        // reader needs is "how many are not here", not a taxonomy.
        let mut hidden = 0u32;
        for (ik, inst) in insts {
            let mut pages = by_inst.remove(&ik.id).unwrap_or_default();
            pages.sort_by_key(|(_, p)| p.position);
            // rows written before the filter existed (or by an older daemon)
            // are hidden here rather than deleted: the list is a view
            let before = pages.len();
            pages.retain(|(_, p)| !crate::pages::hidden_in(&exclude, &p.url));
            hidden += (before - pages.len()) as u32;
            for (pk, p) in pages {
                // a committed query narrows the list on purpose — that is
                // visible in the box, so it is not "hidden"
                if keep.as_ref().is_some_and(|k| !k.contains(&pk.id)) {
                    continue;
                }
                let tag_ids = tags.get(&pk.id).cloned().unwrap_or_default();
                let state = states.get(&pk.id).cloned().unwrap_or_default();
                out.push(page_row(pk, &p, &inst, tag_ids, &state));
            }
        }
        Ok(json!({ "pages": out, "hidden": hidden }))
    }

    /// POST /set_tags {page_id, tag_ids} — replace the page's whole tag
    /// set (rank picks, capsule switches, add/remove all land here; the
    /// Python `deleted=0` filter lives in the store method).
    pub fn set_tags(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        self.store
            .pages
            .get_row(&pk)
            .map_err(serr)?
            .filter(|p| p.deleted_at == 0)
            .ok_or(format!("page {page_id} not found"))?;
        let ids: Vec<u32> = body
            .get("tag_ids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_u64().map(|n| n as u32))
                    .collect()
            })
            .unwrap_or_default();
        let epoch = self
            .store
            .page_tag_replace(&pk, &ids, crate::watch::now_ms())
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"page_id": page_id, "tag_ids": ids}))
    }

    /// POST /create_tag {parent_id, name} — idempotent under (parent,
    /// name); returns the node id, created or found (Python parity). The field
    /// is `tag_id`, not `id`: the WS answer carries the REQUEST's id under
    /// `id`, so a payload field of that name would be overwritten by the
    /// envelope and the caller would read its own request number as a tag.
    pub fn create_tag(&mut self, body: &Value) -> Result<Value, String> {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() {
            return Err("tag name required".into());
        }
        let parent_id = body.get("parent_id").and_then(Value::as_i64).unwrap_or(-1) as i32;
        let (k, created) = self.store.create_tag(parent_id, name).map_err(serr)?;
        // idempotent-found is a no-op: silent, like every other verb
        // (the store only bumps when it writes)
        if created {
            self.rt.notify(self.store.epoch().map_err(serr)?);
        }
        Ok(json!({ "tag_id": k.id }))
    }

    /// POST /set_rank {page_id, axis, value} — a page's own numbers.
    /// `axis` is `importance` / `urgency`, `value` 1..=5 (0 clears).
    /// These are fields of the page, not tags: nothing here touches the tag
    /// graph, so no other page's row and no tag can move because of it.
    pub fn set_rank(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body
            .get("page_id")
            .and_then(Value::as_u64)
            .ok_or("page_id required")?;
        let axis = body
            .get("axis")
            .and_then(Value::as_str)
            .and_then(mudra_store::RankAxis::parse)
            .ok_or("axis must be importance or urgency")?;
        let value = body.get("value").and_then(Value::as_u64).unwrap_or(0) as u8;
        let epoch = self.store.set_page_rank(page_id, axis, value).map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"page_id": page_id, "value": value.min(5)}))
    }

    /// POST /set_state {page_id, state} — the console's mark: `unread`, `read`
    /// or `pinned`. Clicking the row's mark walks the three. A pin freezes the
    /// open log (no new instants, and a close no longer re-marks the page); the
    /// log itself is never erased, because the mark is what the reader says and
    /// the log is what happened.
    pub fn set_state(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body
            .get("page_id")
            .and_then(Value::as_u64)
            .ok_or("page_id required")?;
        let state = body
            .get("state")
            .and_then(Value::as_str)
            .ok_or("state required")?;
        let mark = mudra_store::PageMark::parse(state)
            .ok_or("state must be unread, read or pinned")?;
        let epoch = self
            .store
            .set_mark(page_id, mark, crate::watch::now_ms())
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"page_id": page_id, "state": state}))
    }

    /// POST /mark_done {page_id | url} — the page finished itself: `z`/`:q` sends
    /// this before the tab goes away. This is the ONLY path that reads a window
    /// closing as "read"; a WM close or a dead process leaves the row unread,
    /// because `closed_at` says the window went, not that the reader was done.
    pub fn mark_done(&mut self, body: &Value) -> Result<Value, String> {
        let ts = crate::watch::now_ms();
        let pk = match body.get("page_id").and_then(Value::as_u64) {
            Some(id) => mudra_store::PageKey { id },
            None => {
                let url = body
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or("page_id or url required")?;
                self.store
                    .open_page_by_url(url)
                    .map_err(serr)?
                    .ok_or_else(|| format!("no open page at {url}"))?
            }
        };
        let epoch = self.store.mark_done(pk.id, ts).map_err(serr)?;
        self.rt.notify(epoch);
        // the answer is the page's state, not the ask: a pinned page keeps its
        // own mark and this close changed nothing
        let st = self.store.page_state(pk.id).map_err(serr)?;
        Ok(json!({"page_id": pk.id, "done_at": st.done, "pinned": st.is_pinned()}))
    }

    /// POST /tag_rename {tag_id, name} — the tag surface's in-place rename.
    /// A sibling already holding that name is an error, not a merge.
    pub fn tag_rename(&mut self, body: &Value) -> Result<Value, String> {
        let id = body
            .get("tag_id")
            .and_then(Value::as_u64)
            .ok_or("tag_id required")? as u32;
        let name = body.get("name").and_then(Value::as_str).ok_or("name required")?;
        let epoch = self
            .store
            .tag_rename(&mudra_store::TagKey { id }, name)
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"tag_id": id, "name": name}))
    }

    /// POST /tag_delete {tag_id} — soft-delete the subtree and unlink it from
    /// every page it was on.
    pub fn tag_delete(&mut self, body: &Value) -> Result<Value, String> {
        let id = body
            .get("tag_id")
            .and_then(Value::as_u64)
            .ok_or("tag_id required")? as u32;
        let epoch = self
            .store
            .tag_delete(&mudra_store::TagKey { id })
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"tag_id": id}))
    }

    /// POST /tag_move {tag_id, parent_id} — re-parent (the tree's drag).
    /// `-1` makes it a root.
    pub fn tag_move(&mut self, body: &Value) -> Result<Value, String> {
        let id = body
            .get("tag_id")
            .and_then(Value::as_u64)
            .ok_or("tag_id required")? as u32;
        let parent = body
            .get("parent_id")
            .and_then(Value::as_i64)
            .ok_or("parent_id required")? as i32;
        let epoch = self
            .store
            .tag_move(&mudra_store::TagKey { id }, parent)
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"tag_id": id, "parent_id": parent}))
    }

    /// POST /hook_set {name, code?, matches?, enabled?} — the Hook collection's
    /// write verb (SCHEMA ns 9): idempotent upsert on `name` where ABSENT
    /// fields keep their stored values (a code-only edit must not silently
    /// reset the scope; the `instance_set_config` rule). Then a best-effort
    /// re-inject into the live pages of every running instance, so a hook
    /// takes effect without a reload. No epoch bump (panel-invisible).
    pub fn hook_set(&mut self, body: &Value) -> Result<Value, String> {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() {
            return Err("hook name required".into());
        }
        let existing = self.store.hook_by_name(name).map_err(serr)?.map(|(_, h)| h);
        let code = body
            .get("code")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| existing.as_ref().map(|h| h.code.clone()))
            .unwrap_or_default();
        if code.trim().is_empty() {
            return Err("hook code required".into());
        }
        let matches = body
            .get("matches")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| existing.as_ref().map(|h| h.matches.clone()))
            .unwrap_or_default();
        let enabled = match body.get("enabled").and_then(Value::as_u64) {
            Some(v) => v.min(1) as u8,
            None => existing.as_ref().map(|h| h.enabled).unwrap_or(1),
        };
        let (id, created) = self
            .store
            .hook_upsert(name, &matches, &code, enabled, crate::watch::now_ms())
            .map_err(serr)?;
        let injected = self.reinject_hooks()?;
        Ok(json!({ "id": id, "created": created, "enabled": enabled, "injected": injected }))
    }

    /// POST /hook_list {} — every hook, id order. The code rides along (the
    /// caller decides whether to print it).
    pub fn hook_list(&self) -> Result<Value, String> {
        let hooks: Vec<Value> = self
            .store
            .hooks_all()
            .map_err(serr)?
            .into_iter()
            .map(|(k, h)| {
                // `scope` / `run_at` are the EFFECTIVE values — a userscript's
                // metadata block overrides the `matches` column, so the raw
                // column is not what the hook listens to any more
                let meta = crate::daemon::ScriptMeta::parse(&h);
                json!({
                    "id": k.id,
                    "name": h.name,
                    "matches": h.matches,
                    "scope": meta.scope(),
                    "run_at": meta.run_at_name(),
                    "code": h.code,
                    "enabled": h.enabled,
                    "updated_at": h.updated_at,
                })
            })
            .collect();
        Ok(json!({ "hooks": hooks }))
    }

    /// POST /adblock_set {filter, note?, enabled?} — the managed half of the
    /// adblock extension's rules. Upsert on the filter string itself: `||ads.example^`
    /// added twice is one rule with a newer note, never two entries that disagree.
    pub fn adblock_set(&mut self, body: &Value) -> Result<Value, String> {
        let filter = body
            .get("filter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .ok_or("adblock_set needs a filter")?
            .to_string();
        if !filter.starts_with("||") && !filter.contains('/') && !filter.contains('*') {
            // A bare domain is what people type; DNR wants `||host^`. Say the
            // shape instead of storing something that silently matches nothing.
            return Err(format!(
                "filter {filter:?} looks like a bare host — write it as \"||{filter}^\" (DNR urlFilter)"
            ));
        }
        let existing = self
            .store
            .ad_rule_by_filter(&filter)
            .map_err(serr)?
            .map(|(_, r)| r);
        let note = body
            .get("note")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| existing.as_ref().map(|r| r.note.clone()))
            .unwrap_or_default();
        let enabled = match body.get("enabled").and_then(Value::as_u64) {
            Some(v) => u8::from(v != 0),
            None => existing.as_ref().map(|r| r.enabled).unwrap_or(1),
        };
        let at = crate::watch::now_ms();
        let (id, created) = self
            .store
            .ad_rule_upsert(&filter, &note, enabled, at)
            .map_err(serr)?;
        Ok(json!({
            "id": id,
            "created": created,
            "filter": filter,
            "enabled": enabled,
            "synced": 0,
        }))
    }

    /// POST /adblock_list — every managed rule, id order.
    pub fn adblock_list(&self) -> Result<Value, String> {
        let rules: Vec<Value> = self
            .store
            .ad_rules_all()
            .map_err(serr)?
            .into_iter()
            .map(|(k, r)| {
                json!({
                    "id": k.id,
                    "filter": r.filter,
                    "note": r.note,
                    "enabled": r.enabled,
                    "updated_at": r.updated_at,
                })
            })
            .collect();
        Ok(json!({ "rules": rules }))
    }

    /// POST /adblock_delete {filter} — the extension's next poll drops it.
    pub fn adblock_delete(&mut self, body: &Value) -> Result<Value, String> {
        let filter = body
            .get("filter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .ok_or("adblock_delete needs a filter")?;
        let deleted = self.store.ad_rule_delete_by_filter(filter).map_err(serr)?;
        Ok(json!({ "deleted": deleted }))
    }

    /// POST /hook_delete {name} — remove both halves (primary + by_name).
    /// Already-running code cannot be recalled from a live page: a delete (or
    /// a disable) stops FUTURE documents; a reload re-arms from the current
    /// set.
    pub fn hook_delete(&mut self, body: &Value) -> Result<Value, String> {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() {
            return Err("hook name required".into());
        }
        Ok(json!({ "deleted": self.store.hook_delete_by_name(name).map_err(serr)?, "name": name }))
    }

    /// Push every enabled hook into the live pages of every running instance.
    /// Best effort by construction (a vanished instance or target is skipped):
    /// the durable arming is `inject_pages`, which covers every new document.
    /// Returns the number of page targets that got the sources.
    fn reinject_hooks(&mut self) -> Result<u32, String> {
        let sources: Vec<String> = self
            .store
            .hooks_enabled()
            .map_err(serr)?
            .iter()
            .map(crate::daemon::hook_source)
            .collect();
        if sources.is_empty() {
            return Ok(0);
        }
        let mut injected = 0u32;
        for (_k, inst) in self.running_instances()? {
            let port = inst.port as u16;
            let Ok(targets) = self.rt.list_targets(port) else {
                continue;
            };
            for t in targets {
                if t.get("type").and_then(Value::as_str) != Some("page") {
                    continue;
                }
                let Some(tid) = t.get("id").and_then(Value::as_str) else {
                    continue;
                };
                for src in &sources {
                    let _ = self.rt.page_command(
                        port,
                        tid,
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": src }),
                    );
                    let _ = self.rt.page_command(
                        port,
                        tid,
                        "Runtime.evaluate",
                        json!({ "expression": src }),
                    );
                }
                injected += 1;
            }
        }
        Ok(injected)
    }

    /// POST /close {page_id} — set closed_at AND close the target
    /// (ops.close_page port). The row survives; the watcher's destroyed
    /// event re-marks idempotently (the closed_at==0 guard).
    ///
    /// A click on ⨯ is a deliberate act like `z`/`:q`, so it also finishes the
    /// page. The watcher's own close path does not: it cannot tell "the reader
    /// finished this" from "the window went away".
    pub fn close_by_id(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        // ops.close_page raised on a missing row — keep that; a row that
        // is already closed is a legitimate no-op (double ⨯ click).
        if self.store.pages.get_row(&pk).map_err(serr)?.is_none() {
            return Err(format!("page {page_id} not found"));
        }
        let now = crate::watch::now_ms();
        self.store.mark_done(page_id, now).map_err(serr)?;
        // port order: closed_at first (Python UPDATEs, then closes the
        // target) — a live port/target is best effort like Python's guard
        if let Some((target_id, _epoch)) = self
            .store
            .close_page(&pk, now)
            .map_err(serr)?
        {
            let live = match self.store.pages.get_row(&pk).map_err(serr)? {
                Some(p) => self
                    .store
                    .instances
                    .get_row(&mudra_store::InstanceKey { id: p.instance_id })
                    .map_err(serr)?
                    .filter(|i| i.running == 1 && spawn::pid_alive(i.pid)),
                None => None,
            };
            if let Some(inst) = live {
                let _ = self.rt.close_target(inst.port as u16, &target_id);
            }
            self.rt.notify(self.store.epoch().map_err(serr)?);
        }
        Ok(json!({"closed": page_id}))
    }

    /// POST /reopen {page_id} — re-open a closed row's URL through the
    /// normal open path (ops.open_page port: `ctl_open(url, ctx)`); the
    /// watcher's upsert revives the row when the new target lands.
    pub fn reopen(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        let page = self
            .store
            .pages
            .get_row(&pk)
            .map_err(serr)?
            .ok_or(format!("page {page_id} not found"))?;
        if page.deleted_at != 0 {
            return Err("page is deleted".into());
        }
        let ctx = self
            .store
            .instances
            .get_row(&mudra_store::InstanceKey {
                id: page.instance_id,
            })
            .map_err(serr)?
            .map(|i| i.profile)
            .filter(|c| !c.is_empty())
            .ok_or(format!("page {page_id} has no context instance"))?;
        // a reopen is an activation as well: the same press on the same row
        self.store
            .history_bump(&page.url, &page.title, crate::watch::now_ms())
            .map_err(serr)?;
        let epoch = self.store.mark_page_dirty(page_id).map_err(serr)?;
        self.rt.notify(epoch);
        let url = page.url.clone();
        let parent = page.parent_id;
        let answer = self.open(&json!({ "url": url.clone(), "ctx": ctx }))?;
        let port = answer.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
        if port > 0 {
            // The click names the row. Handing it to the watcher means the
            // arriving target revives THIS row — same id, same parent, same
            // position — instead of whichever closed row happens to share the
            // url (a page reopened twice, a child and its flat duplicate).
            self.revive.push(crate::watch::PendingRevive {
                port,
                page: page_id,
                url: crate::spawn::normalize_url(&url),
                ts: crate::watch::now_ms(),
            });
            // If the row cannot come back (deleted meanwhile, url rewritten on
            // the way), the new row still keeps the tree shape it had.
            if parent != 0 {
                self.hand_off_parent(Some(parent), port, &url);
            }
        }
        Ok(json!({"opened": page_id, "port": port}))
    }

    /// POST /delete {page_id} — soft delete, closed rows only (the
    /// invariant lives in `lifecycle::delete_page`; the verb just shells
    /// it and pushes the epoch).
    pub fn delete(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        let epoch = self
            .store
            .delete_page(&pk, crate::watch::now_ms())
            .map_err(serr)?;
        self.rt.notify(epoch);
        Ok(json!({"deleted": page_id}))
    }

    /// POST /shot {page_id} — hover screenshot (port of ui.py `_shot`):
    /// live page only, None answer when the page/instance/target is not
    /// there right now (Python returned data: null, not an error).
    pub fn shot(&mut self, body: &Value) -> Result<Value, String> {
        let page_id = body.get("page_id").and_then(Value::as_u64).unwrap_or(0);
        let pk = mudra_store::PageKey { id: page_id };
        let live = self
            .store
            .pages
            .get_row(&pk)
            .map_err(serr)?
            .filter(|p| p.closed_at == 0 && p.deleted_at == 0 && !p.target_id.is_empty());
        let target = match live {
            None => None,
            Some(p) => self
                .store
                .instances
                .get_row(&mudra_store::InstanceKey { id: p.instance_id })
                .map_err(serr)?
                .filter(|i| i.port > 0 && i.running == 1)
                .map(|i| (i.port as u16, p.target_id.clone())),
        };
        let data = match target {
            Some((port, target)) => self.rt.screenshot(port, &target)?,
            None => None,
        };
        Ok(json!({"data": data}))
    }
    // ================= A2: CLI fact-source verbs =================

    /// POST /contexts {} — situation leaves (id order) + open page count
    /// per leaf + the current one (port of `mudra ls`'s overview SQL).
    /// The overview counts OPEN pages, deleted excluded (Python rule:
    /// every read path carries the filter).
    pub fn contexts(&self) -> Result<Value, String> {
        let sit = self
            .store
            .tag_by_name("situation")
            .map_err(serr)?
            .into_iter()
            .find(|(_, t)| t.parent_id == -1)
            .map(|(k, _)| k.id);
        let leaves = match sit {
            Some(id) => self.store.tag_children(id as i32).map_err(serr)?,
            None => Vec::new(),
        };
        let current = self.current_ctx()?;
        let mut out = Vec::new();
        for (k, t) in leaves {
            let _ = k;
            let mut n = 0usize;
            for (ik, _) in self.store.instance_by_profile(&t.name).map_err(serr)? {
                let open = self
                    .store
                    .pages_of_instance(ik.id, false)
                    .map_err(serr)?
                    .into_iter()
                    .filter(|(_, p)| p.closed_at == 0)
                    .count();
                n = n.max(open);
            }
            out.push(json!({"leaf": t.name, "pages": n, "current": t.name == current}));
        }
        Ok(json!({"contexts": out}))
    }

    /// POST /targets {ctx} — live page targets of the ctx instance (CDP
    /// passthrough, port of `mudra targets`; no DB read — the answer is
    /// whatever chromium says right now).
    pub fn targets(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (_, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let rows = self.rt.list_targets(inst.port as u16)?;
        Ok(json!({"targets": rows.iter().map(|t| json!({
            "targetId": t["id"], "title": t["title"], "url": t["url"],
        })).collect::<Vec<_>>()}))
    }

    /// POST /focus {query, ctx?} — the CLI focus verb (ops.focus_ctx_query
    /// port): ranked recall over the addressing text (url + title, one law
    /// in the store), then the first hit that is open in this ctx AND
    /// still live in CDP, then the exact same path as /focus_page (CDP
    /// activate + WM bring-forward).
    pub fn focus(&mut self, body: &Value) -> Result<Value, String> {
        let query = body
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if query.is_empty() {
            return Err("need query".into());
        }
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (ik, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let port = inst.port as u16;
        // the two filters the caller owns sit on top of the ranking: this
        // ctx's open rows, and targets that are still live. The ranking
        // decides among them — the old match was whichever live target
        // happened to come first, which is an ordering accident. Only
        // eligible rows cost a probe, so the walk may look past any fixed
        // depth: the budget is on probes, not on the ranking.
        let mut hit = None;
        let mut probes = 0;
        for (pk, p) in self.store.pages_by_fragment(query).map_err(serr)? {
            if p.instance_id != ik.id
                || p.closed_at != 0
                || p.deleted_at != 0
                || p.target_id.is_empty()
            {
                continue;
            }
            if probes >= FOCUS_PROBES {
                break;
            }
            probes += 1;
            if self.rt.target_exists(port, &p.target_id) {
                hit = Some((pk, p));
                break;
            }
        }
        let hit = hit.ok_or(format!("no page matching {query:?}"))?;
        self.focus_page(&json!({ "page_id": hit.0.id }))?;
        // the label mirrors Python's print: title, falling back to url
        let label = if hit.1.title.is_empty() {
            hit.1.url.clone()
        } else {
            hit.1.title.clone()
        };
        Ok(json!({ "focused": hit.0.id, "label": label }))
    }

    /// POST /nav {cmd, ctx?, url?} — Page-domain navigation on the ctx's
    /// rightmost open page (ctl.current_target_id rule: running instance,
    /// closed excluded, position DESC). cmd: goto|back|forward|reload.
    /// Navigation mutates no stored rows — the watcher's metadata events
    /// sync the new URL (single write path stays).
    pub fn nav(&mut self, body: &Value) -> Result<Value, String> {
        let cmd = body.get("cmd").and_then(Value::as_str).unwrap_or_default();
        let (method, params): (&str, Value) = match cmd {
            "goto" => {
                let raw = body.get("url").and_then(Value::as_str).unwrap_or_default();
                if raw.is_empty() {
                    return Err("goto needs url".into());
                }
                ("Page.navigate", json!({"url": spawn::normalize_url(raw)}))
            }
            "back" | "forward" => (
                "mudra.history",
                json!({"delta": if cmd == "back" { -1 } else { 1 } }),
            ),
            "reload" => ("Page.reload", json!({"ignoreCache": false})),
            other => return Err(format!("unknown nav cmd {other:?}")),
        };
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        let (ik, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let page = self
            .store
            .pages_of_instance(ik.id, false)
            .map_err(serr)?
            .into_iter()
            .filter(|(_, p)| p.closed_at == 0 && !p.target_id.is_empty())
            .max_by_key(|(_, p)| p.position)
            .map(|(_, p)| p)
            .ok_or(format!("ctx {ctx:?} has no open page"))?;
        let answer = if method == "mudra.history" {
            // two-step, the ctl._history_step port: read the nav history,
            // jump to index ± 1 (Python semantics: out-of-range entry ids
            // just fail on the chromium side, no clamping guesswork)
            let hist = self
                .rt
                .page_command(
                    inst.port as u16,
                    &page.target_id,
                    "Page.getNavigationHistory",
                    json!({}),
                )?
                .ok_or("page not live")?;
            // page_command answers the envelope's `result` object (the
            // seam strips the {id,result} wrapper once — indexing
            // ["result"] again here was a live-fire double unwrap)
            let idx = hist["currentIndex"].as_i64().ok_or("no currentIndex")?;
            let entries = hist["entries"].as_array().cloned().unwrap_or_default();
            let next = idx + params["delta"].as_i64().unwrap_or(0);
            if next < 0 || next as usize >= entries.len() {
                return Err("history step out of range".into());
            }
            let entry = &entries[next as usize];
            self.rt.page_command(
                inst.port as u16,
                &page.target_id,
                "Page.navigateToHistoryEntry",
                json!({"entryId": entry["id"]}),
            )?;
            json!({"ok": true})
        } else {
            self.rt
                .page_command(inst.port as u16, &page.target_id, method, params)?
                .map(|_| json!({"ok": true}))
                .ok_or_else(|| format!("page {} not live", page.target_id))?
        };
        Ok(answer)
    }

    /// POST /page_action {op, url, ctx?} — the p-menu actions on the page
    /// selected by exact URL (mudra.py cmd_page port). close: the
    /// existing /close_page path; move-here: focus the page window then
    /// move it to the ACTIVE workspace; swap: move the page window to the
    /// focused window's workspace and the focused window onto the page's.
    /// Some WMs move the focused window rather than a named one, so
    /// every step focuses first (Python sequence, window resolution from
    /// one snapshot).
    pub fn page_action(&mut self, body: &Value) -> Result<Value, String> {
        let op = body.get("op").and_then(Value::as_str).unwrap_or_default();
        let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
        let ctx = match body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(c) => c.to_string(),
            None => self.current_ctx()?,
        };
        if op == "close" {
            return self.close_page(&json!({"ctx": ctx, "query": url}));
        }
        let (ik, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let page = self
            .store
            .pages_of_instance(ik.id, false)
            .map_err(serr)?
            .into_iter()
            .find(|(_, p)| p.closed_at == 0 && p.url == url)
            .map(|(_, p)| p)
            .ok_or(format!("no open page matching {url:?} in {ctx:?}"))?;
        let snap = self.rt.wm().snapshot()?;
        let domain = mudra_store::url_site(&page.url);
        // No first-window fallback here: moving the wrong window is worse than
        // refusing, so this one wants a real title or domain match.
        let wid = snap
            .windows_of(inst.pid)
            .find(|w| {
                (!page.title.is_empty() && w.title == page.title)
                    || (!domain.is_empty() && w.title.contains(&domain))
            })
            .map(|w| w.id)
            .ok_or("no window matches that page (page not focused into its own window?)")?;
        match op {
            "move-here" => {
                let target = snap
                    .active_workspace()
                    .map(|w| w.reference.clone())
                    .ok_or("no focused workspace")?;
                self.rt.wm().move_to_workspace(wid, &target)?;
                Ok(json!({"moved": url, "workspace": target}))
            }
            "swap" => {
                let fwin = snap.focused_window().map(|w| w.id);
                let src = fwin
                    .and_then(|f| snap.workspace_of(f))
                    .or_else(|| snap.active_workspace())
                    .map(|w| w.reference.clone())
                    .ok_or("no focused workspace")?;
                let psrc = snap.workspace_of(wid).map(|w| w.reference.clone());
                self.rt.wm().move_to_workspace(wid, &src)?;
                if let (Some(f), Some(p)) = (fwin, psrc)
                    && f != wid
                {
                    self.rt.wm().move_to_workspace(f, &p)?;
                }
                Ok(json!({"swapped": url}))
            }
            other => Err(format!("unknown page_action op {other:?}")),
        }
    }

    /// POST /move {ctx, workspace} — every window of the ctx instance to
    /// a workspace (cmd_move port: one move per window; the focus-then-move
    /// dance some WMs need lives in the backend, not here).
    pub fn move_ctx(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .unwrap_or_default()
            .to_string();
        let workspace = body
            .get("workspace")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if workspace.is_empty() {
            return Err("need workspace".into());
        }
        let (_, inst) = self
            .alive_instance_for(&ctx)?
            .ok_or(format!("ctx {ctx:?} not running"))?;
        let snap = self.rt.wm().snapshot()?;
        let wids: Vec<u64> = snap.windows_of(inst.pid).map(|w| w.id).collect();
        if wids.is_empty() {
            return Err(format!("no windows found for ctx {ctx:?}"));
        }
        for wid in &wids {
            self.rt.wm().move_to_workspace(*wid, &workspace)?;
        }
        Ok(json!({"moved": wids.len(), "ctx": ctx, "workspace": workspace}))
    }

    /// POST /col {action, site?} — column-width memory (cmd_col port).
    /// remember: focused window -> instance row -> matching live CDP
    /// page -> tile/output ratio snapped to a band -> SiteWidth row.
    /// show: remembered widths (site-ordered), optional substring filter.
    pub fn col(&mut self, body: &Value) -> Result<Value, String> {
        let action = body.get("action").and_then(Value::as_str).unwrap_or("show");
        if action == "show" {
            let needle = body.get("site").and_then(Value::as_str).unwrap_or_default();
            let rows: Vec<Value> = self
                .store
                .site_widths_all()
                .map_err(serr)?
                .into_iter()
                .filter(|r| needle.is_empty() || r.site.contains(needle))
                .map(|r| {
                    let (band, frac) = snap_column_width(r.proportion.0);
                    let _ = band;
                    json!({"site": r.site, "proportion": r.proportion.0, "band": frac})
                })
                .collect();
            return Ok(json!({"widths": rows}));
        }
        if action != "remember" {
            return Err(format!("unknown col action {action:?}"));
        }
        let snap = self.rt.wm().snapshot()?;
        let win = snap.focused_window().ok_or("no focused window")?;
        let pid = win.pid;
        let title = win.title.clone();
        // A WM without columns has no width to remember; say that instead of
        // failing with whatever its CLI said.
        let tile = win.width.ok_or_else(|| {
            format!(
                "this window manager ({}) has no window width to remember",
                self.rt.wm().name()
            )
        })?;
        let mut inst = None;
        for k in all_keys(&self.store.instances).map_err(serr)? {
            if let Some(i) = self.store.instances.get_row(&k).map_err(serr)?
                && i.running == 1
                && i.pid == pid
                && inst.as_ref().is_none_or(
                    |(ik, _): &(mudra_store::InstanceKey, mudra_store::Instance)| k.id > ik.id,
                )
            {
                inst = Some((k, i));
            }
        }
        let inst = inst.ok_or("focused window is not a running mudra instance")?;
        let page = self
            .rt
            .list_targets(inst.1.port as u16)?
            .into_iter()
            .find(|t| t["title"].as_str() == Some(&title))
            .ok_or_else(|| format!("no CDP page matching focused window title {title:?}"))?;
        let url = page["url"].as_str().unwrap_or_default();
        let domain = mudra_store::url_site(url);
        if domain.is_empty() {
            return Err(format!("cannot derive domain from url {url:?}"));
        }
        let prop = tile / snap.output_width;
        let (band, frac) = snap_column_width(prop);
        let epoch = self.store.site_width_put(&domain, band).map_err(serr)?;
        if epoch.is_some() {
            self.rt.notify(self.store.epoch().map_err(serr)?);
        }
        // `measured` = the raw ratio: `mudra col remember` prints both
        // ("remembered site: 0.498 -> 1/2"), the row keeps the band
        Ok(json!({"site": domain, "measured": prop, "proportion": band, "band": frac}))
    }

    /// POST /conf {ctx, extensions?} — per-instance extension list (cmd_conf
    /// port), plus a read of the one launch setting that is NOT per-instance.
    /// The proxy lives in `config.kdl` as `browser { proxy "…" }` for every
    /// context: it used to be a column on this row, so a store rebuild (or a
    /// row rewrite) could erase it without a trace, and a per-context proxy is
    /// a routing rule — which sing-box already owns. A `proxy` in the body is
    /// therefore refused, not ignored.
    pub fn conf(&mut self, body: &Value) -> Result<Value, String> {
        let ctx = body
            .get("ctx")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .unwrap_or_default();
        if ctx.is_empty() {
            return Err("need ctx".into());
        }
        if body.get("proxy").is_some() {
            return Err(
                "proxy is not per-context: declare it in config.kdl as\n  browser { proxy \"127.0.0.1:7890\" }\n(all contexts share it; routing is sing-box's job)".into(),
            );
        }
        // situation-leaf check mirrors Python: refuse a non-leaf ctx
        let mut leaf = false;
        for (k, _) in self
            .store
            .tag_by_name("situation")
            .map_err(serr)?
            .into_iter()
            .filter(|(_, t)| t.parent_id == -1)
        {
            if self
                .store
                .tag_children(k.id as i32)
                .map_err(serr)?
                .into_iter()
                .any(|(_, t)| t.name == ctx)
            {
                leaf = true;
                break;
            }
        }
        if !leaf {
            return Err(format!("not a situation leaf: {ctx:?}"));
        }
        let extensions = body.get("extensions").and_then(Value::as_str);
        let k = self.store.config_row(ctx).map_err(serr)?;
        // proxy: None = untouched (and it stays untouched forever now)
        self.store
            .instance_set_config(&k, None, extensions)
            .map_err(serr)?;
        let row = self
            .store
            .instances
            .get_row(&k)
            .map_err(serr)?
            .ok_or("row vanished")?;
        Ok(json!({
            "ctx": ctx,
            "proxy": self.proxy.clone().map(Value::from).unwrap_or(Value::Null),
            "proxy_source": "config.kdl browser { proxy … }",
            "extensions": or_none(&row.extensions).map(Value::from).unwrap_or(Value::Null),
        }))
    }

    /// POST /dev {on?} — extension dev mode switch (cmd_dev port). Omitted
    /// `on` = read. The seam flag follows the State slot so the very next
    /// spawn sees it (no daemon restart).
    pub fn dev(&mut self, body: &Value) -> Result<Value, String> {
        match body.get("on") {
            Some(v) => {
                let on = v.as_bool().unwrap_or_else(|| {
                    v.as_str().is_some_and(|s| matches!(s, "1" | "on" | "true"))
                });
                self.store
                    .put_state_text(mudra_store::state::DEV_MODE, if on { "1" } else { "0" })
                    .map_err(serr)?;
                self.rt.set_dev_mode(on);
                Ok(json!({"dev": on}))
            }
            None => Ok(json!({
                "dev": self.store.state_text(mudra_store::state::DEV_MODE).map_err(serr)? == "1"
            })),
        }
    }

    /// POST /tag_seed {} — the initial forest, idempotent (mudra tag init).
    pub fn tag_seed(&mut self) -> Result<Value, String> {
        let n = self.store.seed_tags().map_err(serr)?;
        if n > 0 {
            self.rt.notify(self.store.bump_epoch().map_err(serr)?);
        }
        Ok(json!({"seeded": n}))
    }

    /// POST /tag_set {tag_id, on, page_id?} — single-edge assign/remove
    /// (mudra tag add/remove port; the panel's /set_tags replaces the
    /// whole set, this nudges one edge). Omitted page_id = the FOCUSED
    /// page (_focused_page port: focused window -> instance by pid
    /// -> live CDP page by title -> row by target). Idempotent links stay
    /// silent on the epoch but answer honestly.
    pub fn tag_set(&mut self, body: &Value) -> Result<Value, String> {
        let tag_id = body.get("tag_id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let on = body.get("on").and_then(Value::as_bool).unwrap_or(true);
        let tk = mudra_store::TagKey { id: tag_id };
        let tag = self
            .store
            .tags
            .get_row(&tk)
            .map_err(serr)?
            .filter(|t| t.deleted == 0)
            .ok_or(format!("tag {tag_id} not found"))?;
        let (pk, page) = match body.get("page_id").and_then(Value::as_u64) {
            Some(id) => {
                let pk = mudra_store::PageKey { id };
                let p = self
                    .store
                    .pages
                    .get_row(&pk)
                    .map_err(serr)?
                    .filter(|p| p.deleted_at == 0)
                    .ok_or(format!("page {id} not found"))?;
                (pk, p)
            }
            None => {
                let snap = self.rt.wm().snapshot()?;
                let win = snap.focused_window().ok_or("no focused window")?;
                let pid = win.pid;
                let title = win.title.clone();
                let mut inst = None;
                for k in all_keys(&self.store.instances).map_err(serr)? {
                    if let Some(i) = self.store.instances.get_row(&k).map_err(serr)?
                        && i.running == 1
                        && i.pid == pid
                        && inst.as_ref().is_none_or(
                            |(ik, _): &(mudra_store::InstanceKey, mudra_store::Instance)| {
                                k.id > ik.id
                            },
                        )
                    {
                        inst = Some((k, i));
                    }
                }
                let inst = inst.ok_or("focused window is not a running mudra instance")?;
                let target = self
                    .rt
                    .list_targets(inst.1.port as u16)?
                    .into_iter()
                    .find(|t| !title.is_empty() && t["title"].as_str() == Some(title.as_str()))
                    .ok_or_else(|| {
                        format!("no CDP page matching focused window title {title:?}")
                    })?;
                let tid = target["id"].as_str().unwrap_or_default();
                self.store
                    .page_by_target(tid)
                    .map_err(serr)?
                    .ok_or_else(|| "focused page not recorded (sync pending?)".to_string())?
            }
        };
        let current = self.store.tags_of_page(&pk).map_err(serr)?.contains(&tk);
        if on && !current {
            self.store.link_page_tag(&pk, &tk).map_err(serr)?;
            self.rt.notify(self.store.bump_epoch().map_err(serr)?);
        } else if !on && current {
            self.store.unlink_page_tag(&pk, &tk).map_err(serr)?;
            self.rt.notify(self.store.bump_epoch().map_err(serr)?);
        }
        let label = if page.title.is_empty() {
            host_of(&page.url)
        } else {
            page.title.clone()
        };
        Ok(json!({
            "page_id": pk.id, "tag_id": tag_id, "tag": tag.name,
            "label": label, "on": on, "changed": on != current,
        }))
    }

    /// POST /sort {kind} — the sort preference slot (mudra sort port;
    /// the panel keeps its own in-memory toggle, this is the CLI's).
    pub fn sort(&mut self, body: &Value) -> Result<Value, String> {
        let kind = body.get("kind").and_then(Value::as_str).unwrap_or_default();
        if !matches!(kind, "mru" | "mtime" | "rating") {
            return Err(format!("unknown sort kind {kind:?}"));
        }
        self.store
            .put_state_text(mudra_store::state::SORT, kind)
            .map_err(serr)?;
        Ok(json!({"sort": kind}))
    }

    /// POST /panel {action} — the console window lifecycle (ui.launch
    /// port; the orchestration lives backend-side so the CLI stays a
    /// pure forwarder). focus: raise the existing panel window when
    /// one is up (identified by process cmdline, never title — the
    /// Python rule), spawn a fresh one otherwise. spawn: force a new
    /// window. status: is a panel window up right now (live cmdline
    /// probe, not the last-known pid).
    pub fn panel(&mut self, body: &Value) -> Result<Value, String> {
        match body
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("focus")
        {
            "status" => {
                let snap = self.rt.wm().snapshot()?;
                let up = snap
                    .windows
                    .iter()
                    .any(|w| crate::spawn::cmdline_has(u64::from(w.pid), "panel-profile"));
                Ok(json!({"running": up}))
            }
            "spawn" => {
                let pid = self.rt.launch_panel()?;
                self.store
                    .put_state_text(mudra_store::state::PANEL_PID, &pid.to_string())
                    .map_err(serr)?;
                Ok(json!({"spawned": pid}))
            }
            "focus" => {
                let snap = self.rt.wm().snapshot()?;
                let wid = snap
                    .windows
                    .iter()
                    .find(|w| crate::spawn::cmdline_has(u64::from(w.pid), "panel-profile"))
                    .map(|w| w.id);
                match wid {
                    Some(w) => {
                        self.rt.wm().focus(w)?;
                        Ok(json!({"focused": w}))
                    }
                    // ui.launch parity: no window up -> one spawn starts
                    // fresh (pid persisted for diagnostics only)
                    None => {
                        let pid = self.rt.launch_panel()?;
                        self.store
                            .put_state_text(mudra_store::state::PANEL_PID, &pid.to_string())
                            .map_err(serr)?;
                        Ok(json!({"spawned": pid}))
                    }
                }
            }
            other => Err(format!("unknown panel action {other:?}")),
        }
    }
}

// ================= the shape reads and deltas share =================

/// One live tag row per tag, in id order, plus parent -> row indexes.
///
/// `/forest` and the delta's root subtree share this so a patched root and a
/// pulled one cannot drift. Rows are id-ordered (Python's `ORDER BY id`);
/// `tag_children` sorts by rank and is deliberately not used here.
type ForestRows = Vec<(mudra_store::TagKey, mudra_store::Tag)>;
type KidMap = std::collections::HashMap<i64, Vec<usize>>;

fn forest_rows(store: &mudra_store::MudraStore) -> Result<(ForestRows, KidMap), String> {
    let mut rows: ForestRows = Vec::new();
    for k in all_keys(&store.tags).map_err(serr)? {
        if let Some(t) = store.tags.get_row(&k).map_err(serr)?
            && t.deleted == 0
        {
            rows.push((k, t));
        }
    }
    rows.sort_by_key(|(k, _)| k.id);
    let mut by_parent: KidMap = std::collections::HashMap::new();
    for (i, (_, t)) in rows.iter().enumerate() {
        if t.parent_id != -1 {
            by_parent.entry(t.parent_id as i64).or_default().push(i);
        }
    }
    Ok((rows, by_parent))
}

/// One non-root node: `path` is `prefix::name`, and `rank` 0 marshals as null
/// (the panel discriminates plain tags on exactly that).
fn build_kid(rows: &ForestRows, by_parent: &KidMap, i: usize, prefix: &str) -> Value {
    let (k, t) = &rows[i];
    let path = format!("{prefix}::{}", t.name);
    let children: Vec<Value> = by_parent
        .get(&(k.id as i64))
        .map(|kids| {
            kids.iter()
                .map(|&c| build_kid(rows, by_parent, c, &path))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": k.id, "name": t.name, "alias": t.alias, "path": path,
        "rank": if t.rank == 0 { Value::Null } else { json!(t.rank) },
        "isolated": t.isolated == 1, "required": t.required == 1,
        "children": children,
    })
}

/// One root node — the same wrapper `/forest` lists. A delta sends this whole
/// subtree, so the panel replaces a root instead of re-deriving a tree.
fn build_root(rows: &ForestRows, by_parent: &KidMap, i: usize) -> Value {
    let (k, t) = &rows[i];
    let children: Vec<Value> = by_parent
        .get(&(k.id as i64))
        .map(|kids| {
            kids.iter()
                .map(|&c| build_kid(rows, by_parent, c, &t.name))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": k.id, "name": t.name, "alias": t.alias, "root": true,
        "rank_axis": tag_forest::root_axis(&t.name),
        "children": children,
    })
}

/// The root a tag lives under (a root returns itself). `None` when the chain
/// is broken or the row is gone: the delta then says nothing about it and the
/// panel keeps what it has.
pub(crate) fn root_of(store: &mudra_store::MudraStore, tag_id: u32) -> Result<Option<u32>, String> {
    let mut id = tag_id;
    // a cycle is a broken tree, not an answer
    for _ in 0..64 {
        let Some(t) = store
            .tags
            .get_row(&mudra_store::TagKey { id })
            .map_err(serr)?
        else {
            return Ok(None);
        };
        if t.deleted != 0 {
            return Ok(None);
        }
        if t.parent_id == -1 {
            return Ok(Some(id));
        }
        id = t.parent_id as u32;
    }
    Ok(None)
}

/// The root subtree a delta carries: `Some` when `root_id` names a live root
/// (the panel replaces the node with this id, or inserts it).
pub(crate) fn root_subtree(
    store: &mudra_store::MudraStore,
    root_id: u32,
) -> Result<Option<Value>, String> {
    let (rows, by_parent) = forest_rows(store)?;
    Ok(rows
        .iter()
        .position(|(k, t)| k.id == root_id && t.parent_id == -1)
        .map(|i| build_root(&rows, &by_parent, i)))
}

/// One page row — the shape `/ctx_pages` serves and the delta pushes. `inst`
/// carries the row's context: the panel shows every context at once, so this
/// is the only place a row says where it came from.
pub(crate) fn page_row(
    pk: mudra_store::PageKey,
    p: &mudra_store::Page,
    inst: &mudra_store::Instance,
    tag_ids: Vec<u32>,
    state: &mudra_store::PageStateBlob,
) -> Value {
    json!({
        "id": pk.id,
        "url": p.url,
        "title": if p.title.is_empty() { host_of(&p.url) } else { p.title.clone() },
        "position": p.position,
        "tag_ids": tag_ids,
        "target_id": p.target_id,
        "parent_id": p.parent_id,
        "opened_at": p.opened_at,
        "importance": state.importance,
        "urgency": state.urgency,
        // read/unread and the evidence behind it: how many times this page was
        // opened, and when it was last opened (the same scan answers both)
        "read": state.read(),
        "done_at": state.done,
        "pinned": state.is_pinned(),
        "pin_at": state.pinned,
        "opens": state.opens.count(),
        "opens_at": state.opens.to_millis(),
        "last_open": state.opens.last().unwrap_or(0),
        "closed": p.closed_at != 0,
        "port": inst.port,
        "ctx": inst.profile,
    })
}

/// The shaped row for one id, or `None` when the row is gone: deleted, absent,
/// or orphaned from its instance (which `/ctx_pages` would never list either).
/// The caller decides how "gone" reads on the wire.
pub(crate) fn row_for_page(
    store: &mudra_store::MudraStore,
    id: u64,
    tags: &std::collections::HashMap<u64, Vec<u32>>,
) -> Result<Option<Value>, String> {
    let pk = mudra_store::PageKey { id };
    let Some(p) = store.pages.get_row(&pk).map_err(serr)? else {
        return Ok(None);
    };
    if p.deleted_at != 0 {
        return Ok(None);
    }
    let Some(inst) = store
        .instances
        .get_row(&mudra_store::InstanceKey { id: p.instance_id })
        .map_err(serr)?
    else {
        return Ok(None);
    };
    Ok(Some(page_row(
        pk,
        &p,
        &inst,
        tags.get(&id).cloned().unwrap_or_default(),
        &store.page_state(id).map_err(serr)?,
    )))
}

/// Column-width snap bands (niri preset-column-widths gradient; the
/// Python wm.SNAP_BANDS port). Returns (ratio band, human fraction).
pub fn snap_column_width(ratio: f64) -> (f64, &'static str) {
    const BANDS: [(f64, &str); 4] = [
        (1.0 / 3.0, "1/3"),
        (0.5, "1/2"),
        (2.0 / 3.0, "2/3"),
        (1.0, "1"),
    ];
    BANDS
        .into_iter()
        .min_by(|a, b| (a.0 - ratio).abs().total_cmp(&(b.0 - ratio).abs()))
        // The table is a non-empty literal, and the fallback names the widest
        // band, so the function stays total without an `unwrap` on `min_by`.
        .unwrap_or((1.0, "1"))
}

/// The store's typed refusal becomes the verb layer's sentence: the HTTP
/// shell answers `Err(String)`, and the engine's own words ARE the message
/// (ADR-0037 — a refusal names what refused). The error is never folded
/// into an absence: a failed read is `Err` here, an empty row is `None`.
/// Same page, ignoring a trailing slash: `/docs` and `/docs/` are one page to a
/// person, and a console that opened the second one while the first was on
/// screen would read as a jump that failed.
fn same_page(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The name a row wears before it has a title. A full url is a paragraph where a
/// name belongs (`https://www.iana.org/domains/reserved`); the host is a word
/// (`iana.org`), and it is the only part of an address a reader recognises
/// without reading it.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

fn serr(e: mudra_store::StoreError) -> String {
    e.to_string()
}

fn or_none(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

/// tabId as text: string or number both spell it (Python str(tab_id)).
fn tab_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::{Capability, Wm, WmId, WmSnapshot, WmWindow};

    #[test]
    fn a_row_before_its_title_is_named_by_its_host() {
        // the scheme, the path, the port and the login are all noise in a list
        assert_eq!(host_of("https://www.iana.org/domains/reserved"), "iana.org");
        assert_eq!(host_of("http://example.com:8080/a?b#c"), "example.com:8080");
        assert_eq!(host_of("https://user:pw@news.site/x"), "news.site");
        assert_eq!(host_of("example.net"), "example.net");
        assert_eq!(host_of("https://www2.gov/"), "www2.gov");
    }
    use std::time::Duration;

    /// A compositor that lists the window before it will focus it: the first
    /// raise is dropped, which is the state the loop exists for.
    struct SlowWm {
        focus_calls: usize,
        lands_on: usize,
        looks: usize,
        pid: u32,
    }

    impl Wm for SlowWm {
        fn name(&self) -> &'static str {
            "slow"
        }
        fn capabilities(&self) -> &'static [Capability] {
            &[]
        }
        fn snapshot(&mut self) -> Result<WmSnapshot, String> {
            self.looks += 1;
            Ok(WmSnapshot {
                windows: vec![WmWindow {
                    id: 7,
                    pid: self.pid,
                    title: "Example".into(),
                    app_id: "chrome-example.com__x-Default".into(),
                    workspace: None,
                    focused: self.focus_calls >= self.lands_on,
                    width: None,
                }],
                ..Default::default()
            })
        }
        fn focus(&mut self, _win: WmId) -> Result<(), String> {
            self.focus_calls += 1;
            Ok(())
        }
        fn move_to_workspace(&mut self, _win: WmId, _ws: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_width(&mut self, _win: WmId, _p: f64) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_dropped_raise_is_asked_again_until_the_window_takes_it() {
        // Two raises before the compositor accepts: one answer was not enough,
        // and this is the test that says so.
        let mut wm = SlowWm {
            focus_calls: 0,
            lands_on: 2,
            looks: 0,
            pid: 41,
        };
        raise_until_focused(
            &mut wm,
            41,
            "Example",
            "https://example.com/x",
            Duration::from_secs(5),
            Duration::from_millis(1),
        );
        assert_eq!(wm.focus_calls, 2, "the dropped raise was retried");
        assert!(wm.looks <= 4, "and the loop stopped once focused: {}", wm.looks);
    }

    #[test]
    fn a_window_whose_pid_is_not_the_instance_pid_is_still_found() {
        // Chromium re-execs, so the pid an instance records is often not the one
        // that owns the window — the raise used to miss for exactly this reason.
        let mut wm = SlowWm {
            focus_calls: 0,
            lands_on: 1,
            looks: 0,
            pid: 41,
        };
        raise_until_focused(
            &mut wm,
            999, // the instance says 999; the window belongs to 41
            "",
            "https://example.com/x",
            Duration::from_secs(5),
            Duration::from_millis(1),
        );
        assert_eq!(wm.focus_calls, 1, "found by app id, raised once, and stopped");
    }

    #[test]
    fn a_page_with_no_window_costs_the_budget_and_nothing_else() {
        let mut wm = SlowWm {
            focus_calls: 0,
            lands_on: usize::MAX,
            looks: 0,
            pid: 41,
        };
        raise_until_focused(
            &mut wm,
            999,
            "",
            // no window carries this page: the app-id fallback has nothing to find
            "https://elsewhere.test/z",
            Duration::from_millis(5),
            Duration::from_millis(1),
        );
        assert_eq!(wm.focus_calls, 0, "nothing to raise, nothing raised");
        assert!(wm.looks > 0, "it did look");
    }
}
