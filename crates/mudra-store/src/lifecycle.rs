//! Page/instance lifecycle transitions — the port of `mudralib/db.py`'s
//! page write paths and `mudrad.py`'s `_sync_infos` / `_close_target` /
//! `_mark_down` teardown (behavior spec: the Python tree until R2).
//!
//! One law binds every function here: a transition that changes stored
//! state bumps the epoch and returns it, so the caller's invalidation
//! push cannot drift from the write. No-ops return `None` and stay silent
//! — the panel must not re-scan for writes that wrote nothing.
//!
//! Timestamps are caller-supplied millis (the daemon owns the clock;
//! purity here keeps the index funcs safe and tests deterministic).
//! `0` is the absent sentinel for `opened_at`/`closed_at`/`deleted_at`,
//! `0` is "no parent" for `parent_id` (page ids start at 1).

use crate::*;

/// One CDP targetInfo snapshot (type `page` only — the daemon filters
/// before handing batches here, same as `_sync_infos`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetInfo {
    pub target_id: String,
    pub url: String,
    pub title: String,
    /// CDP `openerId`: the target that opened this one ("" = none).
    pub opener_id: String,
}

/// Why an upsert landed where it did (log/diagnostics; tests observe the
/// row state instead).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpsertMode {
    /// Same (instance, target) row exists — refresh url/title, reopen.
    Refresh,
    /// Window reopened with a new target id: took over the latest closed
    /// same-URL row (rebound target, cleared closed_at, fresh opened_at).
    Revive,
    /// Genuinely new page: new id, position = per-instance max + 1.
    Insert,
}

impl MudraStore {
    // ================= event-log emission =================

    /// Emit a page observation. Args are the self-describing snapshot
    /// (ADR-extension-protocol §4: kind/page_id/ctx/url/title — a
    /// consumer never calls back into mudra to interpret an event). The
    /// `ctx` is resolved through the instance row (profile = leaf name);
    /// an unresolvable instance leaves the field empty, never a withheld
    /// event.
    pub(crate) fn emit_page_event(
        &mut self,
        kind: &str,
        instance_id: u32,
        page_id: u64,
        url: &str,
        title: &str,
        ts: u64,
    ) -> StoreResult<()> {
        let ctx = match self.instances.get_row(&InstanceKey { id: instance_id })? {
            Some(i) => i.profile,
            None => String::new(),
        };
        let args = serde_json::json!({
            "kind": kind,
            "page_id": page_id,
            "ctx": ctx,
            "url": url,
            "title": title,
        });
        self.emit_event(kind, args.to_string(), ts)?;
        Ok(())
    }

    /// Emit the page's full tag set (the post-change snapshot; the v3
    /// args discipline: full tag_ids, not a delta — a consumer that
    /// missed the toggle sequence still reconstructs state from one row).
    pub(crate) fn emit_tag_set(&mut self, page: &PageKey, ts: u64) -> StoreResult<()> {
        let Some(p) = self.pages.get_row(page)? else {
            return Ok(());
        };
        let ids: Vec<u32> = self.tags_of_page(page)?.into_iter().map(|k| k.id).collect();
        let ctx = match self.instances.get_row(&InstanceKey { id: p.instance_id })? {
            Some(i) => i.profile,
            None => String::new(),
        };
        let args = serde_json::json!({
            "kind": "mudra:tag_set",
            "page_id": page.id,
            "ctx": ctx,
            "url": p.url,
            "tag_ids": ids,
        });
        self.emit_event("mudra:tag_set", args.to_string(), ts)?;
        Ok(())
    }

    /// The instance row owning a context (latest by id — the Python
    /// `ORDER BY id DESC LIMIT 1` reuse rule that carries proxy/extensions
    /// across restarts).
    pub fn instance_for_context(&self, ctx: &str) -> StoreResult<Option<(InstanceKey, Instance)>> {
        Ok(self
            .instance_by_profile(ctx)?
            .into_iter()
            .max_by_key(|(k, _)| k.id))
    }

    /// Idempotent seed of the initial tag forest (port of mudra.py
    /// `_seed_tags`): situation leaves, three rating trees, the state
    /// pipeline, the topic root. Returns the number of NEW nodes (0 on
    /// a re-run). No epoch bump: a fresh store has no listeners yet,
    /// and re-seeding never mutates existing rows.
    pub fn seed_tags(&mut self) -> StoreResult<usize> {
        // closures report "newly created" instead of capturing a counter:
        // two closures mutably capturing one local don't coexist
        let root = |s: &mut Self, name: &str| -> StoreResult<(u32, bool)> {
            if let Some((k, _)) = s
                .tag_children(-1)?
                .into_iter()
                .find(|(_, t)| t.name == name)
            {
                return Ok((k.id, false));
            }
            let k = TagKey {
                id: s.next_id(state::TAG_ID)? as u32,
            };
            s.tags.put(
                &k,
                &Tag {
                    name: name.to_string(),
                    parent_id: -1,
                    ..Default::default()
                },
            )?;
            Ok((k.id, true))
        };
        let child = |s: &mut Self,
                     parent: u32,
                     name: &str,
                     alias: &str,
                     isolated: u8,
                     required: u8,
                     rank: i32|
         -> StoreResult<bool> {
            if s.tag_children(parent as i32)?
                .iter()
                .any(|(_, t)| t.name == name)
            {
                return Ok(false);
            }
            let k = TagKey {
                id: s.next_id(state::TAG_ID)? as u32,
            };
            s.tags.put(
                &k,
                &Tag {
                    name: name.to_string(),
                    parent_id: parent as i32,
                    alias: alias.to_string(),
                    isolated,
                    required,
                    rank,
                    ..Default::default()
                },
            )?;
            Ok(true)
        };
        // importance / urgency / rating are page FIELDS (ns 11), not tag trees:
        // a ☆ ladder is a number that had to be looked up, ordered and
        // reassigned through the tag graph to say "3".
        let (sit, c1) = root(self, "situation")?;
        let (state_root, c5) = root(self, "state")?;
        let (_topic, c6) = root(self, "topic")?;
        let c7 = child(self, sit, "inbox", "pending", 1, 1, 0)?;
        let c8 = child(self, sit, "work", "work context", 1, 0, 0)?;
        let c9 = child(self, sit, "personal", "life", 1, 0, 0)?;
        let c10 = child(self, sit, "privacy", "isolated", 1, 0, 0)?;
        let mut pipeline = [false; 4];
        for (j, (name, alias)) in [
            ("to-read", "unread"),
            ("reading", "reading"),
            ("distilled", "distilled"),
            ("archived", "archived"),
        ]
        .iter()
        .enumerate()
        {
            pipeline[j] = child(self, state_root, name, alias, 0, 0, 0)?;
        }
        Ok([c1, c5, c6, c7, c8, c9, c10]
            .into_iter()
            .chain(pipeline)
            .filter(|c| *c)
            .count())
    }

    /// Pre-create or fetch the context's instance row with running=0
    /// (`mudra conf` semantics: proxy/extensions live on the row before
    /// any window exists, so `open` reuses it). Port of cmd_conf's
    /// INSERT ... running=0. Returns the key; does not bump the epoch
    /// (no panel-visible data changed).
    pub fn config_row(&mut self, ctx: &str) -> StoreResult<InstanceKey> {
        if let Some((k, _)) = self.instance_for_context(ctx)? {
            return Ok(k);
        }
        let k = InstanceKey {
            id: self.next_id(state::INSTANCE_ID)? as u32,
        };
        self.instances.put(
            &k,
            &Instance {
                profile: ctx.to_string(),
                ..Default::default()
            },
        )?;
        Ok(k)
    }

    /// Persist per-context proxy/extensions on the instance row.
    /// `None` = leave untouched, `Some("")` = clear (Python's 'none'/
    /// 'default' spellings resolve to empty strings upstream).
    pub fn instance_set_config(
        &mut self,
        k: &InstanceKey,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> StoreResult<()> {
        let Some(mut row) = self.instances.get_row(k)? else {
            return Ok(());
        };
        if let Some(v) = proxy {
            row.proxy = v.to_string();
        }
        if let Some(v) = extensions {
            row.extensions = v.to_string();
        }
        self.instances.put(k, &row)
    }

    /// Record a launch: alive-reuse updates port/pid/running on the old
    /// row (proxy/extensions carry over untouched); no old row creates
    /// one. Port of `instance_launch_started`.
    pub fn launch_started(
        &mut self,
        reuse: Option<&InstanceKey>,
        profile: &str,
        port: u32,
        pid: u32,
        proxy: Option<&str>,
        extensions: Option<&str>,
    ) -> StoreResult<InstanceKey> {
        if let Some(k) = reuse {
            // The row is what makes a key reusable. A key whose row was
            // evicted (or never written) falls through to the create path
            // instead of panicking: the caller gets a live instance either
            // way, and the missing row is a state repair, not a fatal error.
            if let Some(mut row) = self.instances.get_row(k)? {
                row.port = port;
                row.pid = pid;
                row.running = 1;
                self.instances.put(k, &row)?;
                return Ok(k.clone());
            }
        }
        let k = InstanceKey {
            id: self.next_id(state::INSTANCE_ID)? as u32,
        };
        self.instances.put(
            &k,
            &Instance {
                profile: profile.to_string(),
                port,
                pid,
                running: 1,
                proxy: proxy.unwrap_or_default().to_string(),
                extensions: extensions.unwrap_or_default().to_string(),
            },
        )?;
        Ok(k)
    }

    /// Mark an instance down (the unified teardown when its watcher
    /// ends): running=0 and every still-open page of the instance gets
    /// `closed_at = ts`. Port of `_mark_down` (set_running + pages_close_all).
    pub fn mark_down(&mut self, instance_id: u32, ts: u64) -> StoreResult<Option<u64>> {
        let mut changed = false;
        let k = InstanceKey { id: instance_id };
        if let Some(mut inst) = self.instances.get_row(&k)?
            && inst.running != 0
        {
            inst.running = 0;
            self.instances.put(&k, &inst)?;
            changed = true;
        }
        for (pk, mut p) in self.pages_of_instance(instance_id, true)? {
            if p.closed_at == 0 {
                p.closed_at = ts;
                self.pages.put(&pk, &p)?;
                self.touch_page(pk.id);
                // an instance dying closes its pages — the log must not
                // lose that observation (the watcher will never deliver a
                // destroyed event for a corpse).
                self.emit_page_event("mudra:page_close", instance_id, pk.id, &p.url, &p.title, ts)?;
                changed = true;
            }
        }
        if changed {
            Ok(Some(self.bump_epoch()?))
        } else {
            Ok(None)
        }
    }

    /// Sync one batch of CDP targetInfos into the pages table — the port
    /// of `_sync_infos`: upsert each page-type target, then backfill the
    /// openerId parent links (batch-local id map first, DB lookup for an
    /// opener outside the batch). One epoch bump per batch.
    pub fn sync_targets(
        &mut self,
        instance_id: u32,
        infos: &[TargetInfo],
        ts: u64,
        observe: bool,
    ) -> StoreResult<Option<u64>> {
        self.sync_targets_pref(instance_id, infos, ts, observe, None)
    }

    /// `sync_targets` with the row the caller already named.
    ///
    /// `/reopen` is a click on a row, not on a url: the user chose one of
    /// possibly several closed rows that share a url, and that row — with its
    /// parent, its position, its id — is the one that must come back. Matching
    /// by url alone let a duplicate (or a newer closed sibling) win, which left
    /// the clicked row closed while some other row opened.
    pub fn sync_targets_pref(
        &mut self,
        instance_id: u32,
        infos: &[TargetInfo],
        ts: u64,
        observe: bool,
        revive: Option<(u64, &str)>,
    ) -> StoreResult<Option<u64>> {
        if infos.is_empty() {
            return Ok(None);
        }
        let mut t2page: std::collections::HashMap<&str, PageKey> = std::collections::HashMap::new();
        for info in infos {
            let prefer = revive
                .filter(|(_, url)| *url == info.url.as_str())
                .map(|(id, _)| id);
            let (key, _) = self.upsert_target(instance_id, info, ts, observe, prefer)?;
            t2page.insert(info.target_id.as_str(), key);
        }
        // parent backfill: child's parent_id = the page that opened it,
        // set only on first sight (never overwrites) — page_set_parent_once.
        for info in infos {
            if info.opener_id.is_empty() {
                continue;
            }
            let Some(child) = t2page.get(info.target_id.as_str()) else {
                continue;
            };
            let parent = match t2page.get(info.opener_id.as_str()) {
                Some(p) => Some(p.clone()),
                None => self.page_by_target(&info.opener_id)?.map(|(k, _)| k),
            };
            if let Some(parent) = parent {
                self.set_parent_once(child, &parent)?;
            }
        }
        Ok(Some(self.bump_epoch()?))
    }

    /// Reconcile a snapshot into the rows WITHOUT emitting page events, and
    /// bump the epoch only when something actually moved.
    ///
    /// This is the title-refresh path, and it exists because Chromium never
    /// tells anyone about a title: a document that sets `document.title` after
    /// load produces no `Target.targetInfoChanged` (measured 2026-12-04 — a
    /// title written through `Runtime.evaluate` emitted nothing at all). The
    /// row therefore kept whatever `targetInfo.title` said at creation, which
    /// for a page that had not loaded yet is the URL minus its scheme. Hence
    /// the symptom the panel showed: a running page labelled with its link, and
    /// the real title appearing only once the row was rewritten by some other
    /// event.
    ///
    /// Unknown targets are upserted (a missed `targetCreated` must not leave a
    /// page invisible); known ones only get url/title refreshed.
    pub fn refresh_targets(
        &mut self,
        instance_id: u32,
        infos: &[TargetInfo],
        ts: u64,
    ) -> StoreResult<bool> {
        if infos.is_empty() {
            return Ok(false);
        }
        let open = self.pages_of_instance(instance_id, true)?;
        let mut changed = false;
        for info in infos {
            match open.iter().find(|(_, p)| p.target_id == info.target_id) {
                Some((k, p)) => {
                    if p.url != info.url || p.title != info.title {
                        let mut row = p.clone();
                        row.url = info.url.clone();
                        row.title = info.title.clone();
                        self.pages.put(k, &row)?;
                        self.touch_page(k.id);
                        changed = true;
                    }
                }
                None => {
                    self.upsert_target(instance_id, info, ts, false, None)?;
                    changed = true;
                }
            }
        }
        if changed {
            self.bump_epoch()?;
        }
        Ok(changed)
    }

    /// An instance that stopped has no open pages. Rows must not keep
    /// reporting themselves as running: the panel draws open rows live and
    /// closed rows struck through, so a browser that died left its pages
    /// looking alive forever — with the title they were born with.
    pub fn close_pages_of_instance(
        &mut self,
        instance_id: u32,
        ts: u64,
    ) -> StoreResult<Option<u64>> {
        let open = self.pages_of_instance(instance_id, true)?;
        let mut any = false;
        for (k, mut p) in open {
            if p.closed_at != 0 {
                continue;
            }
            p.closed_at = ts;
            self.pages.put(&k, &p)?;
            self.touch_page(k.id);
            any = true;
        }
        if any {
            Ok(Some(self.bump_epoch()?))
        } else {
            Ok(None)
        }
    }

    /// One CDP targetInfo -> pages row (the port of `page_upsert_by_target`).
    /// Identity order: (instance, target) row wins; else revive the latest
    /// closed same-URL row; else insert. Returns the row key and why.
    /// `observe` gates the event-log emit (live watcher path true, the
    /// reconnect baseline replay false — a daemon restart is not a page
    /// event; consumers catch up via /ctx_pages snapshots).
    pub fn upsert_target(
        &mut self,
        instance_id: u32,
        info: &TargetInfo,
        ts: u64,
        observe: bool,
        prefer: Option<u64>,
    ) -> StoreResult<(PageKey, UpsertMode)> {
        // (0) the caller named the row: a click on a closed page (`/reopen`)
        // outranks any url match. Parent, position and id stay the row's own —
        // that is the whole point of the click — and the instance follows
        // whoever serves the context now, because the click can revive a row
        // out of an instance that has already exited.
        if let Some(id) = prefer {
            let k = PageKey { id };
            if let Some(mut row) = self.pages.get_row(&k)?
                && row.deleted_at == 0
                && (row.target_id != info.target_id || row.closed_at != 0)
            {
                row.instance_id = instance_id;
                row.target_id = info.target_id.clone();
                row.url = info.url.clone();
                row.title = info.title.clone();
                row.closed_at = 0;
                row.opened_at = ts;
                self.pages.put(&k, &row)?;
                self.touch_page(k.id);
                self.note_open(k.id, ts)?;
                if observe {
                    self.emit_page_event(
                        "mudra:page_open",
                        instance_id,
                        k.id,
                        &info.url,
                        &info.title,
                        ts,
                    )?;
                }
                return Ok((k, UpsertMode::Revive));
            }
        }
        // (a) same instance + same target: refresh url/title, reopen.
        if let Some((k, mut row)) = self
            .pages_of_instance(instance_id, true)?
            .into_iter()
            .find(|(_, p)| p.target_id == info.target_id)
        {
            let navigated = row.url != info.url;
            row.url = info.url.clone();
            row.title = info.title.clone();
            row.closed_at = 0;
            self.pages.put(&k, &row)?;
            self.touch_page(k.id);
            // in-window navigation IS a page_open observation (the --app
            // link-click path changes url on the same target); a
            // title-only change is metadata, not an event.
            if observe && navigated {
                self.emit_page_event(
                    "mudra:page_open",
                    instance_id,
                    k.id,
                    &info.url,
                    &info.title,
                    ts,
                )?;
            }
            return Ok((k, UpsertMode::Refresh));
        }
        // (b) reopen lands a NEW target id: take over the latest closed,
        // live row of the same instance + URL (the E2E contract the Python
        // tree fixed: close -> reopen keeps the same page id).
        if let Some((k, mut row)) = self
            .pages_of_instance(instance_id, false)?
            .into_iter()
            .filter(|(_, p)| p.closed_at != 0 && p.url == info.url)
            .max_by_key(|(_, p)| p.closed_at)
        {
            row.target_id = info.target_id.clone();
            row.title = info.title.clone();
            row.closed_at = 0;
            row.opened_at = ts;
            self.pages.put(&k, &row)?;
            self.touch_page(k.id);
            self.note_open(k.id, ts)?;
            if observe {
                self.emit_page_event(
                    "mudra:page_open",
                    instance_id,
                    k.id,
                    &info.url,
                    &info.title,
                    ts,
                )?;
            }
            return Ok((k, UpsertMode::Revive));
        }
        // (c) genuinely new: position = per-instance max + 1.
        let position = self
            .pages_of_instance(instance_id, true)?
            .into_iter()
            .map(|(_, p)| p.position)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let k = PageKey {
            id: self.next_id(state::PAGE_ID)?,
        };
        self.pages.put(
            &k,
            &Page {
                instance_id,
                target_id: info.target_id.clone(),
                url: info.url.clone(),
                title: info.title.clone(),
                position,
                opened_at: ts,
                ..Default::default()
            },
        )?;
        self.touch_page(k.id);
        self.note_open(k.id, ts)?;
        if observe {
            self.emit_page_event(
                "mudra:page_open",
                instance_id,
                k.id,
                &info.url,
                &info.title,
                ts,
            )?;
        }
        Ok((k, UpsertMode::Insert))
    }

    /// Add a page to the list without opening it. The row is the whole request —
    /// kept, hoverable, taggable, rankable, reopenable later — and no window is.
    /// `closed_at` is set at birth on purpose: nothing holds this page, so the
    /// list must not paint it as one a window has (that is also what makes
    /// `/reopen` the way to use it, and what keeps the picture walk away from a
    /// row whose target is empty).
    ///
    /// One row per url in the context: collecting what is already there says
    /// "I want this", not "another copy of it".
    pub fn collect_page(
        &mut self,
        instance_id: u32,
        url: &str,
        ts: u64,
    ) -> StoreResult<u64> {
        let rows = self.pages_of_instance(instance_id, false)?;
        if let Some((k, _)) = rows.iter().find(|(_, p)| p.url == url) {
            return Ok(k.id);
        }
        let position = rows
            .iter()
            .map(|(_, p)| p.position)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let k = PageKey {
            id: self.next_id(state::PAGE_ID)?,
        };
        self.pages.put(
            &k,
            &Page {
                instance_id,
                target_id: String::new(),
                url: url.to_string(),
                title: String::new(),
                position,
                opened_at: ts,
                closed_at: ts,
                ..Default::default()
            },
        )?;
        self.touch_page(k.id);
        Ok(k.id)
    }

    /// The title a capture learned, on a row that has no target to refresh it.
    pub fn set_page_title(&mut self, page: u64, title: &str) -> StoreResult<()> {
        let k = PageKey { id: page };
        let Some(mut row) = self.pages.get_row(&k)? else {
            return Ok(());
        };
        if row.title == title {
            return Ok(());
        }
        row.title = title.to_string();
        self.pages.put(&k, &row)?;
        self.touch_page(page);
        Ok(())
    }

    /// Mark a target closed (the single teardown path: an active close
    /// never DELETEs — the row survives with `closed_at` set). Port of
    /// `page_close_target` (UPDATE ... WHERE closed_at IS NULL).
    pub fn close_target(
        &mut self,
        instance_id: u32,
        target_id: &str,
        ts: u64,
    ) -> StoreResult<Option<u64>> {
        let found = self
            .pages_of_instance(instance_id, false)?
            .into_iter()
            .find(|(_, p)| p.target_id == target_id && p.closed_at == 0);
        match found {
            Some((k, mut p)) => {
                p.closed_at = ts;
                self.pages.put(&k, &p)?;
                self.touch_page(k.id);
                self.emit_page_event("mudra:page_close", instance_id, k.id, &p.url, &p.title, ts)?;
                Ok(Some(self.bump_epoch()?))
            }
            None => Ok(None),
        }
    }

    /// Backfill the openerId parent link, set-only-once (an existing
    /// parent never moves; manual values are not overwritten). Port of
    /// `page_set_parent_once` (WHERE parent_id IS NULL).
    pub fn set_parent_once(&mut self, child: &PageKey, parent: &PageKey) -> StoreResult<bool> {
        match self.pages.get_row(child)? {
            Some(mut p) if p.parent_id == 0 => {
                p.parent_id = parent.id;
                self.pages.put(child, &p)?;
                self.touch_page(child.id);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Soft delete (sets deleted_at): allowed only for closed pages — the
    /// invariant lives in the store because every caller must not
    /// re-implement it (ops.py's "cannot delete an open page" error).
    /// Success always writes, so the new epoch is returned directly.
    pub fn delete_page(&mut self, page: &PageKey, ts: u64) -> StoreResult<u64> {
        // The mark lives in the page's state blob, not on the row, so it is read here rather
        // than inferred: a pinned row is one the reader said "keep", and deleting it is the one
        // thing the pin exists to stop.
        let mark = self.page_state(page.id)?;
        match self.pages.get_row(page)? {
            None => Err(StoreError::Engine(format!("page {} not found", page.id))),
            Some(p) if p.deleted_at != 0 => Err(StoreError::Engine("page is deleted".into())),
            Some(_) if mark.is_pinned() => Err(StoreError::Engine(
                "cannot delete a pinned page; unpin it first".into(),
            )),
            Some(p) if p.closed_at == 0 => Err(StoreError::Engine(
                "cannot delete an open page; close it first".into(),
            )),
            Some(mut p) => {
                p.deleted_at = ts;
                self.pages.put(page, &p)?;
                self.touch_page(page.id);
                Ok(self.bump_epoch()?)
            }
        }
    }

    /// Toggle a tag on a page (relation-table put/purge — port of
    /// `page_tag_toggle` returning "added"/"removed").
    pub fn page_tag_toggle(&mut self, page: &PageKey, tag: &TagKey, ts: u64) -> StoreResult<bool> {
        let linked = self.tags_of_page(page)?.contains(tag);
        if linked {
            self.unlink_page_tag(page, tag)?;
        } else {
            self.link_page_tag(page, tag)?;
        }
        // The tree/tag display reads derive from the link rows, so a
        // toggle is a page-data invalidation too.
        self.emit_tag_set(page, ts)?;
        self.bump_epoch()?;
        Ok(!linked)
    }

    /// Replace a page's whole tag set (the panel's batch assignment —
    /// port of ui.py `_set_tags`): drop every link of the page, re-link the
    /// given ids after dropping ids that do not resolve to a live tag
    /// (deleted tags filter out exactly like the Python `deleted=0`
    /// guard). Always bumps: a replace is a write even when the set ends
    /// up equal, keeping the invalidation contract one-write-one-bump.
    pub fn page_tag_replace(
        &mut self,
        page: &PageKey,
        tag_ids: &[u32],
        ts: u64,
    ) -> StoreResult<u64> {
        let mut keep: Vec<TagKey> = Vec::new();
        for id in tag_ids {
            let tk = TagKey { id: *id };
            if self.tags.get_row(&tk)?.is_some_and(|t| t.deleted == 0) {
                keep.push(tk);
            }
        }
        for old in self.tags_of_page(page)? {
            self.unlink_page_tag(page, &old)?;
        }
        for tk in keep {
            self.link_page_tag(page, &tk)?;
        }
        self.emit_tag_set(page, ts)?;
        self.bump_epoch()
    }

    /// Create a tag node under `parent_id` (-1 = root), idempotent on
    /// (parent, name) among live rows — port of ui.py `_create_tag`:
    /// a duplicate returns the existing id without writing. Success bumps
    /// the epoch (the forest column re-renders); `name` is assumed
    /// already trimmed and non-empty (the verb layer enforces it).
    pub fn create_tag(&mut self, parent_id: i32, name: &str) -> StoreResult<(TagKey, bool)> {
        if let Some((k, _)) = self
            .tag_children(parent_id)?
            .into_iter()
            .find(|(_, t)| t.name == name)
        {
            return Ok((k, false));
        }
        let k = TagKey {
            id: self.next_id(state::TAG_ID)? as u32,
        };
        self.tags.put(
            &k,
            &Tag {
                parent_id,
                name: name.to_string(),
                ..Default::default()
            },
        )?;
        self.touch_tag(k.id);
        self.bump_epoch()?;
        Ok((k, true))
    }

    /// Rename a tag in place. The name is the sibling identity (`create_tag`
    /// upserts on it), so a name another sibling already holds is refused
    /// here rather than silently merging two tags into one.
    pub fn tag_rename(&mut self, tag: &TagKey, name: &str) -> StoreResult<u64> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StoreError::Engine("tag name required".into()));
        }
        let mut t = self
            .tags
            .get_row(tag)?
            .filter(|t| t.deleted == 0)
            .ok_or_else(|| StoreError::Engine(format!("tag {} not found", tag.id)))?;
        if t.name == name {
            return self.epoch();
        }
        if self
            .tag_children(t.parent_id)?
            .into_iter()
            .any(|(k, s)| k.id != tag.id && s.name == name)
        {
            return Err(StoreError::Engine(format!(
                "a sibling is already called {name}"
            )));
        }
        t.name = name.to_string();
        self.tags.put(tag, &t)?;
        self.touch_tag(tag.id);
        self.bump_epoch()
    }

    /// Soft-delete a tag and its subtree, and unlink every one of them from
    /// its pages: a tag the forest stops showing must not stay attached to
    /// rows (the panel would keep drawing a capsule nothing can resolve).
    pub fn tag_delete(&mut self, tag: &TagKey) -> StoreResult<u64> {
        let mut stack = vec![tag.clone()];
        let mut victims: Vec<TagKey> = Vec::new();
        while let Some(k) = stack.pop() {
            let Some(row) = self.tags.get_row(&k)? else {
                continue;
            };
            if row.deleted != 0 {
                continue;
            }
            for (kid, _) in self.tag_children(k.id as i32)? {
                stack.push(kid);
            }
            victims.push(k);
        }
        if victims.is_empty() {
            return self.epoch();
        }
        for k in &victims {
            if let Some(mut row) = self.tags.get_row(k)? {
                row.deleted = 1;
                self.tags.put(k, &row)?;
                self.touch_tag(k.id);
            }
            for pk in self.pages_of_tag(k)? {
                self.unlink_page_tag(&pk, k)?;
            }
        }
        self.bump_epoch()
    }

    /// Re-parent a tag (the tree's drag). Moving a tag inside its own subtree
    /// would cut that subtree out of the tree, and a name the destination
    /// already holds would merge two tags by accident: both are refused.
    pub fn tag_move(&mut self, tag: &TagKey, parent: i32) -> StoreResult<u64> {
        let mut t = self
            .tags
            .get_row(tag)?
            .filter(|t| t.deleted == 0)
            .ok_or_else(|| StoreError::Engine(format!("tag {} not found", tag.id)))?;
        if t.parent_id == parent {
            return self.epoch();
        }
        let mut cur = parent;
        while cur != -1 {
            if cur == tag.id as i32 {
                return Err(StoreError::Engine(
                    "a tag cannot be moved under itself".into(),
                ));
            }
            match self.tags.get_row(&TagKey { id: cur as u32 })? {
                Some(row) if row.deleted == 0 => cur = row.parent_id,
                _ => {
                    return Err(StoreError::Engine(format!("parent tag {cur} not found")));
                }
            }
        }
        if self
            .tag_children(parent)?
            .into_iter()
            .any(|(k, s)| k.id != tag.id && s.name == t.name)
        {
            return Err(StoreError::Engine(format!(
                "the destination already holds the name {}",
                t.name
            )));
        }
        t.parent_id = parent;
        self.tags.put(tag, &t)?;
        self.touch_tag(tag.id);
        self.bump_epoch()
    }

    /// Close a page by row id (the panel's `close` op, port of
    /// ops.close_page): set closed_at AND ask the machine to close the
    /// target. The watcher's destroyed event may also arrive and re-mark
    /// — close_target's `closed_at == 0` guard keeps that idempotent.
    /// Returns the new epoch, or None when the row is not open (no write).
    pub fn close_page(&mut self, page: &PageKey, ts: u64) -> StoreResult<Option<(String, u64)>> {
        let Some(p) = self.pages.get_row(page)? else {
            return Ok(None);
        };
        if p.closed_at != 0 {
            return Ok(None);
        }
        let mut p = p;
        p.closed_at = ts;
        self.pages.put(page, &p)?;
        self.touch_page(page.id);
        self.emit_page_event(
            "mudra:page_close",
            p.instance_id,
            page.id,
            &p.url,
            &p.title,
            ts,
        )?;
        Ok(Some((p.target_id, self.bump_epoch()?)))
    }

    /// Switch the current context: valid only for a leaf of the
    /// `situation` tree (the port of db.set_context's subquery check).
    /// Returns the bumped epoch, or None when rejected (no write).
    pub fn set_context(&mut self, name: &str) -> StoreResult<Option<u64>> {
        let mut under_situation = false;
        for (_, t) in self.tag_by_name(name)? {
            if t.deleted == 0
                && let Some(p) = self.tags.get_row(&TagKey {
                    id: t.parent_id.max(0) as u32,
                })?
                && p.name == "situation"
                && p.parent_id == -1
            {
                under_situation = true;
                break;
            }
        }
        if !under_situation {
            return Ok(None);
        }
        self.put_state_text(state::CURRENT_CONTEXT, name)?;
        Ok(Some(self.bump_epoch()?))
    }

    /// Full path of a tag ("state::unread"; root nodes return their bare
    /// name; a broken parent chain stops at the last resolvable node).
    /// Port of `page_tag_paths`' parent walk — the capsule segment source.
    pub fn tag_path(&self, tag: &TagKey) -> StoreResult<Vec<String>> {
        let mut parts = Vec::new();
        let mut cur = self.tags.get_row(tag)?;
        let mut seen_guard = 0usize;
        while let Some(t) = cur {
            parts.push(t.name.clone());
            if t.parent_id == -1 || seen_guard > 64 {
                break;
            }
            cur = self.tags.get_row(&TagKey {
                id: t.parent_id as u32,
            })?;
            seen_guard += 1;
        }
        parts.reverse();
        Ok(parts)
    }

    /// The `::`-joined display path (capsule rendering contract).
    pub fn tag_path_string(&self, tag: &TagKey) -> StoreResult<String> {
        Ok(self.tag_path(tag)?.join("::"))
    }
}
