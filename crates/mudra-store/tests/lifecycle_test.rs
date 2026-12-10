//! Lifecycle tests — the behavioral spec ported from the Python tree
//! (`mudralib/db.py` page write paths + `mudrad.py` watchers). Each test
//! demonstrates one transition contract on the real fjall engine.
//!
//! The epoch law (SCHEMA): every state-changing transition returns the
//! bumped epoch; every no-op returns None — the invalidation push can
//! never drift from the write.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudra_store::*;
use okm_core::Quant;

fn open_tmp() -> (tempfile::TempDir, MudraStore) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let store = MudraStore::open(dir.path()).expect("fjall open");
    (dir, store)
}

fn info(target: &str, url: &str, title: &str, opener: &str) -> TargetInfo {
    TargetInfo {
        target_id: target.into(),
        url: url.into(),
        title: title.into(),
        opener_id: opener.into(),
    }
}

// ================= upsert identity order =================

#[test]
fn first_sync_inserts_with_position_and_bumps_epoch_once_per_batch() {
    // Contract: a fresh batch (a) allocates ids from the counter,
    // (b) positions pages by per-instance max+1 order, (c) bumps the epoch
    // exactly once for the whole batch, not per row.
    let (_d, mut s) = open_tmp();
    let batch = vec![
        info("T1", "https://a.test", "A", ""),
        info("T2", "https://b.test", "B", ""),
    ];
    assert_eq!(s.epoch().unwrap(), 0);
    let e1 = s
        .sync_targets(7, &batch, 1000, true)
        .unwrap()
        .expect("batch bumps");
    assert_eq!(e1, 1);

    let pages = s.pages_of_instance(7, false).unwrap();
    assert_eq!(pages.len(), 2);
    let mut by_pos: Vec<(u32, String)> = pages
        .iter()
        .map(|(_, p)| (p.position, p.url.clone()))
        .collect();
    by_pos.sort();
    assert_eq!(
        by_pos,
        vec![(0, "https://a.test".into()), (1, "https://b.test".into())]
    );
    assert!(
        pages
            .iter()
            .all(|(_, p)| p.opened_at == 1000 && p.closed_at == 0)
    );

    // empty batch = no-op, epoch stays
    assert_eq!(s.sync_targets(7, &[], 2000, true).unwrap(), None);
    assert_eq!(s.epoch().unwrap(), 1);
}

#[test]
fn same_target_resync_is_a_refresh_not_a_second_row() {
    // Contract: (instance, target) identity wins first — a CDP
    // infoChanged (title/url moved) refreshes the row in place; the page
    // keeps its id, position, and opened_at (db.py: UPDATE only touches
    // url/title/closed_at).
    let (_d, mut s) = open_tmp();
    s.sync_targets(
        7,
        &[info("T1", "https://a.test", "old title", "")],
        1000,
        true,
    )
    .unwrap();
    let (k, _) = s.pages_of_instance(7, false).unwrap().remove(0);

    s.sync_targets(
        7,
        &[info("T1", "https://a.test/next", "new title", "")],
        2000,
        true,
    )
    .unwrap();
    let row = s.pages.get_row(&k).unwrap().expect("same row refreshed");
    assert_eq!(row.url, "https://a.test/next");
    assert_eq!(row.title, "new title");
    assert_eq!(row.opened_at, 1000); // untouched by the refresh
    assert_eq!(s.pages_of_instance(7, false).unwrap().len(), 1);
}

#[test]
fn reopen_with_new_target_revives_the_closed_row() {
    // Contract: a reopened window gets a fresh CDP target id; upsert must
    // find the most recent closed same-URL row and TAKE OVER that row
    // (rebind target_id, clear closed_at, refresh opened_at) instead of
    // inserting a duplicate — the Python E2E bug fixed before the rewrite.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T-old", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let (k, _) = s.pages_of_instance(7, false).unwrap().remove(0);
    s.close_target(7, "T-old", 1500)
        .unwrap()
        .expect("close bumps");

    let (k2, mode) = s
        .upsert_target(
            7,
            &info("T-new", "https://a.test", "A again", ""),
            2000,
            true,
            None,
        )
        .unwrap();
    assert_eq!(mode, UpsertMode::Revive);
    assert_eq!(k2, k); // same page id across the reopen
    let row = s.pages.get_row(&k).unwrap().unwrap();
    assert_eq!(row.target_id, "T-new");
    assert_eq!(row.closed_at, 0);
    assert_eq!(row.opened_at, 2000);

    // a different URL does NOT revive — it inserts a new row
    let (_, mode) = s
        .upsert_target(7, &info("T-x", "https://z.test", "Z", ""), 3000, true, None)
        .unwrap();
    assert_eq!(mode, UpsertMode::Insert);
}

#[test]
fn the_clicked_row_wins_over_a_same_url_duplicate() {
    // Contract: `/reopen` is a click on a ROW, not on a url. With a child and a
    // flat duplicate sharing one url (both closed at the same instant, so the
    // "latest closed" tie-break is a coin toss), the click must revive the row
    // the user named — same id, same parent, same position.
    let (_d, mut s) = open_tmp();
    s.sync_targets(
        7,
        &[
            info("T-parent", "https://p.test", "P", ""),
            info("T-child", "https://c.test", "C", "T-parent"),
        ],
        1000,
        true,
    )
    .unwrap();
    let rows = s.pages_of_instance(7, false).unwrap();
    let parent = rows
        .iter()
        .find(|(_, p)| p.target_id == "T-parent")
        .unwrap()
        .0
        .clone();
    let child = rows
        .iter()
        .find(|(_, p)| p.target_id == "T-child")
        .unwrap()
        .0
        .clone();
    // a flat duplicate of the child's url, opened later, top level
    s.sync_targets(
        7,
        &[info("T-dup", "https://c.test", "C dup", "")],
        1200,
        true,
    )
    .unwrap();
    let dup = s
        .pages_of_instance(7, false)
        .unwrap()
        .into_iter()
        .find(|(_, p)| p.target_id == "T-dup")
        .unwrap()
        .0
        .clone();
    // one bulk close: every row gets the same closed_at, so neither duplicate
    // can win a recency tie-break
    s.close_pages_of_instance(7, 2000).unwrap();
    assert_eq!(s.pages.get_row(&child).unwrap().unwrap().closed_at, 2000);
    assert_eq!(s.pages.get_row(&dup).unwrap().unwrap().closed_at, 2000);

    let (k, mode) = s
        .upsert_target(
            7,
            &info("T-reopen", "https://c.test", "C again", ""),
            3000,
            true,
            Some(child.id),
        )
        .unwrap();
    assert_eq!(mode, UpsertMode::Revive);
    assert_eq!(k, child, "the clicked row is the one that comes back");
    let back = s.pages.get_row(&child).unwrap().unwrap();
    assert_eq!(back.target_id, "T-reopen");
    assert_eq!(back.closed_at, 0);
    assert_eq!(back.parent_id, parent.id, "the click keeps the page tree");
    assert_eq!(back.position, 1, "and its place in the order");
    assert_ne!(
        s.pages.get_row(&dup).unwrap().unwrap().closed_at,
        0,
        "the duplicate stays closed"
    );
}

#[test]
fn a_clicked_row_follows_the_instance_that_now_serves_its_context() {
    // Contract: a click can revive a row whose instance has exited — the row
    // moves to whoever serves the context now, keeping id/parent/position, so
    // the panel still sees one page, not a closed row plus a newcomer.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let k = s.pages_of_instance(7, false).unwrap().remove(0).0;
    s.close_pages_of_instance(7, 1500).unwrap();
    let (k2, _) = s
        .upsert_target(
            9,
            &info("T9", "https://a.test", "A", ""),
            2000,
            true,
            Some(k.id),
        )
        .unwrap();
    assert_eq!(k2, k);
    let row = s.pages.get_row(&k).unwrap().unwrap();
    assert_eq!(row.instance_id, 9);
    assert_eq!(row.closed_at, 0);
    assert_eq!(
        s.pages_of_instance(9, false).unwrap().len(),
        1,
        "the new instance owns it"
    );
    assert_eq!(
        s.pages_of_instance(7, false).unwrap().len(),
        0,
        "the dead instance keeps no row"
    );
}

#[test]
fn reopen_cycles_never_duplicate_the_row() {
    // Contract: close -> reopen -> close -> reopen over one URL keeps a
    // single row (each sync finds the latest closed same-URL row and
    // revives it; no second row is ever inserted).
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let (k1, _) = s.pages_of_instance(7, false).unwrap().remove(0);
    s.close_target(7, "T1", 1100).unwrap();

    // the second sync already revives k1 (latest closed, same URL)
    s.sync_targets(7, &[info("T2", "https://a.test", "A", "")], 2000, true)
        .unwrap();
    let k1_after = s.pages.get_row(&k1).unwrap().unwrap();
    assert_eq!(k1_after.target_id, "T2");
    assert_eq!(k1_after.closed_at, 0);

    s.close_target(7, "T2", 2500).unwrap();
    s.sync_targets(7, &[info("T3", "https://a.test", "A", "")], 3000, true)
        .unwrap();
    let rows = s.pages_of_instance(7, false).unwrap();
    assert_eq!(rows.len(), 1, "no duplicates across reopens");
    assert_eq!(rows[0].1.target_id, "T3");
}

// ================= parent backfill =================

#[test]
fn opener_id_backfills_once_and_never_overwrites() {
    // Contract: child's parent_id = the opener page (batch-local map
    // first, DB by target for an opener outside the batch); a first sight
    // sets it, a later sync must not move it (page_set_parent_once).
    let (_d, mut s) = open_tmp();
    let parent = info("T-p", "https://p.test", "P", "");
    let child = info("T-c", "https://c.test", "C", "T-p");
    s.sync_targets(7, &[parent, child], 1000, true).unwrap();

    let (ck, _) = s.page_by_target("T-c").unwrap().expect("child row");
    let (pk, _) = s.page_by_target("T-p").unwrap().expect("parent row");
    assert_eq!(s.pages.get_row(&ck).unwrap().unwrap().parent_id, pk.id);

    // a second sync with a DIFFERENT opener must not reparent
    s.sync_targets(
        7,
        &[info("T-c", "https://c.test/x", "C2", "other")],
        2000,
        true,
    )
    .unwrap();
    assert_eq!(s.pages.get_row(&ck).unwrap().unwrap().parent_id, pk.id);

    // opener outside this batch resolves through the DB (by_target)
    s.sync_targets(7, &[info("T-g", "https://g.test", "G", "T-c")], 3000, true)
        .unwrap();
    let (gk, _) = s.page_by_target("T-g").unwrap().unwrap();
    assert_eq!(s.pages.get_row(&gk).unwrap().unwrap().parent_id, ck.id);

    // page_children sorts the subtree
    assert_eq!(s.page_children(pk.id).unwrap().len(), 1);
}

// ================= close & teardown =================

#[test]
fn close_target_marks_closed_and_repeat_close_is_silent() {
    // Contract: the active path only closes the target; the row stays
    // (single teardown = targetDestroyed event -> close_target).
    // A second close of an already-closed target is a no-op (epoch None),
    // mirroring `WHERE closed_at IS NULL`.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    assert_eq!(s.close_target(7, "T1", 1500).unwrap(), Some(2)); // epoch after sync = 1
    let row = s
        .pages_of_instance(7, false)
        .unwrap()
        .into_iter()
        .find(|(_, p)| p.target_id == "T1")
        .expect("closed row still in the live (non-deleted) list")
        .1;
    assert_eq!(row.closed_at, 1500);
    assert_eq!(s.close_target(7, "T1", 1600).unwrap(), None);
    assert_eq!(s.close_target(7, "T-none", 1700).unwrap(), None);
    assert_eq!(s.epoch().unwrap(), 2);
}

#[test]
fn mark_down_closes_everything_and_flags_the_instance() {
    // Contract: watcher end = running=0 + every open page of the instance
    // gets closed_at (the Python _mark_down pair); an already-down,
    // all-closed instance is a silent no-op.
    let (_d, mut s) = open_tmp();
    let ik = s
        .launch_started(None, "inbox", 9201, 4242, None, None)
        .unwrap();
    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    s.sync_targets(ik.id, &[info("T2", "https://b.test", "B", "")], 2000, true)
        .unwrap();

    let e = s.mark_down(ik.id, 3000).unwrap().expect("teardown bumps");
    let inst = s.instances.get_row(&ik).unwrap().unwrap();
    assert_eq!(inst.running, 0);
    let closed = s.pages_of_instance(ik.id, false).unwrap();
    assert!(closed.iter().all(|(_, p)| p.closed_at == 3000));

    assert_eq!(s.mark_down(ik.id, 4000).unwrap(), None); // idempotent silence
    assert_eq!(s.epoch().unwrap(), e);
}

// ================= soft delete rule =================

#[test]
fn delete_page_requires_closed_and_deletes_once() {
    // Contract: the "only closed pages can be deleted" invariant lives in
    // the store; deleting an open page errors, deleting twice errors, an
    // unknown page errors. deleted_at rows stay readable by history lists.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let (k, _) = s.page_by_target("T1").unwrap().unwrap();

    assert!(s.delete_page(&k, 1500).is_err()); // still open
    s.close_target(7, "T1", 1600).unwrap();
    let before = s.epoch().unwrap();
    assert_eq!(s.delete_page(&k, 1700).unwrap(), before + 1);
    assert_eq!(s.pages.get_row(&k).unwrap().unwrap().deleted_at, 1700);

    // live lists hide it, history lists keep it
    assert!(s.pages_of_instance(7, false).unwrap().is_empty());
    assert_eq!(s.pages_of_instance(7, true).unwrap().len(), 1);

    assert!(s.delete_page(&k, 1800).is_err()); // already deleted
    assert!(s.delete_page(&PageKey { id: 999 }, 1800).is_err()); // unknown
}

#[test]
fn a_pinned_page_cannot_be_deleted() {
    // Contract: the pin is the reader's "keep". A closed row that is pinned still
    // refuses the delete, and the refusal is a no-op (no epoch bump) — the panel
    // draws that refusal as a plain frame instead of the torn page, so the picture
    // and the store agree. Unpinning hands the row back to the list.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("P1", "https://p.test", "P", "")], 1000, true)
        .unwrap();
    let (k, _) = s.page_by_target("P1").unwrap().unwrap();
    s.close_target(7, "P1", 1100).unwrap();
    s.set_mark(k.id, PageMark::Pinned, 1200).unwrap();

    let before = s.epoch().unwrap();
    assert!(
        s.delete_page(&k, 1300).is_err(),
        "a pinned page must not be deletable"
    );
    assert_eq!(s.epoch().unwrap(), before, "a refused delete must not bump");
    assert_eq!(s.pages.get_row(&k).unwrap().unwrap().deleted_at, 0);

    s.set_mark(k.id, PageMark::Unread, 1400).unwrap();
    let after = s.delete_page(&k, 1500).unwrap();
    assert_eq!(s.epoch().unwrap(), after);
    assert_eq!(s.pages.get_row(&k).unwrap().unwrap().deleted_at, 1500);
}

// ================= instance lifecycle plumbing =================

#[test]
fn launch_started_reuses_rows_and_carries_config() {
    // Contract: profile-keyed instance row; a new launch reuses the old
    // row (proxy/extensions untouched, port/pid/running refreshed) —
    // instance_for_context finds exactly the latest row per profile.
    let (_d, mut s) = open_tmp();
    let k1 = s
        .launch_started(
            None,
            "work",
            9201,
            100,
            Some("http://127.0.0.1:7890"),
            Some("/ext"),
        )
        .unwrap();
    let (found, inst) = s
        .instance_for_context("work")
        .unwrap()
        .expect("profile indexed");
    assert_eq!(found, k1);
    assert_eq!(inst.proxy, "http://127.0.0.1:7890");
    assert_eq!(inst.extensions, "/ext");

    // reuse: same id, new port/pid, config survives
    let k2 = s
        .launch_started(Some(&k1), "work", 9202, 200, None, None)
        .unwrap();
    assert_eq!(k2, k1);
    let (_, inst) = s.instance_for_context("work").unwrap().unwrap();
    assert_eq!((inst.port, inst.pid, inst.running), (9202, 200, 1));
    assert_eq!(inst.proxy, "http://127.0.0.1:7890");

    assert!(s.instance_for_context("personal").unwrap().is_none());
}

#[test]
fn site_width_row_upsert_by_site() {
    // Contract: one row per site (remembered window width); a second put
    // for the same host overwrites through the func index roundtrip.
    let (_d, mut s) = open_tmp();
    let k = SiteWidthKey {
        id: s.next_id(state::SITE_WIDTH_ID).unwrap() as u32,
    };
    s.site_widths
        .put(
            &k,
            &SiteWidth {
                site: "a.test".into(),
                proportion: Quant::<4>::new(0.5),
            },
        )
        .unwrap();
    let (k2, mut w) = s.site_width("a.test").unwrap().unwrap();
    assert_eq!(k2, k);
    w.proportion = Quant::<4>::new(0.8);
    s.site_widths.put(&k2, &w).unwrap();
    let (_, w) = s.site_width("a.test").unwrap().unwrap();
    assert_eq!(w.proportion.0, 0.8);
    assert_eq!(
        s.site_widths_all().unwrap().len(),
        1,
        "overwrite, not append"
    );
}

// ================= tag toggle & paths =================

#[test]
fn page_tag_toggle_roundtrip_bumps_epoch() {
    // Contract: toggle adds then removes ("added"/"removed" semantics);
    // every toggle invalidates the panel (returns true/false = added).
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let (pk, _) = s.page_by_target("T1").unwrap().unwrap();
    let tk = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &tk,
            &Tag {
                name: "unread".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();

    let e0 = s.epoch().unwrap();
    assert!(s.page_tag_toggle(&pk, &tk, 9000).unwrap()); // added
    assert_eq!(s.epoch().unwrap(), e0 + 1);
    assert_eq!(s.tags_of_page(&pk).unwrap(), vec![tk.clone()]);
    assert_eq!(s.pages_of_tag(&tk).unwrap(), vec![pk.clone()]);

    assert!(!s.page_tag_toggle(&pk, &tk, 9000).unwrap()); // removed
    assert!(s.tags_of_page(&pk).unwrap().is_empty());
}

#[test]
fn tag_path_walks_parents_to_the_root() {
    // Contract: the capsule path = root..name joined with "::"; a root
    // node returns its bare name; the walk stops at parent_id == -1.
    let (_d, mut s) = open_tmp();
    let root = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &root,
            &Tag {
                name: "state".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    let mid = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &mid,
            &Tag {
                name: "mood".into(),
                parent_id: root.id as i32,
                ..Default::default()
            },
        )
        .unwrap();
    let leaf = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &leaf,
            &Tag {
                name: "deep".into(),
                parent_id: mid.id as i32,
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(s.tag_path_string(&leaf).unwrap(), "state::mood::deep");
    assert_eq!(s.tag_path_string(&root).unwrap(), "state");
}

// ================= current_context state =================

#[test]
fn context_switch_validates_against_the_situation_tree() {
    // Contract: /ctx only accepts a leaf under the situation root; the
    // switch writes the state row and bumps the epoch (panel header must
    // re-render). Port of db.set_context's tree check + ctl_ctx broadcast.
    let (_d, mut s) = open_tmp();
    let sit = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &sit,
            &Tag {
                name: "situation".into(),
                parent_id: -1,
                required: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let leaf = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &leaf,
            &Tag {
                name: "work".into(),
                parent_id: sit.id as i32,
                isolated: 1,
                ..Default::default()
            },
        )
        .unwrap();

    let e = s.set_context("work").unwrap().expect("valid leaf bumps");
    assert_eq!(s.state_text(state::CURRENT_CONTEXT).unwrap(), "work");
    assert_eq!(s.epoch().unwrap(), e);

    assert!(s.set_context("nope").unwrap().is_none()); // not a leaf: silent reject
    assert_eq!(s.state_text(state::CURRENT_CONTEXT).unwrap(), "work");
}

// ================= event-log orchestration (ADR-extension-protocol §4) =================

#[test]
fn observe_false_baseline_replay_emits_no_events() {
    // Contract: the reconnect baseline is NOT a page event — a daemon
    // restart must not flood the log with re-observations of pages that
    // did not change. The same sync with observe=true would emit two
    // page_open rows (Insert path).
    let (_d, mut s) = open_tmp();
    s.sync_targets(
        7,
        &[
            info("T1", "https://a.test", "A", ""),
            info("T2", "https://b.test", "B", ""),
        ],
        1000,
        false,
    )
    .unwrap();
    assert!(s.events_since(0, 10).unwrap().is_empty());
}

#[test]
fn page_lifecycle_transitions_emit_the_snapshot_kinds() {
    // Contract: insert + revive + refresh-navigation emit page_open; the
    // title-only refresh stays silent (metadata, not an event); close
    // paths (watcher + verb) emit page_close; the mark_down sweep emits
    // one close per still-open page (corpses get no destroyed events).
    let (_d, mut s) = open_tmp();
    let ik = InstanceKey {
        id: s.next_id(state::INSTANCE_ID).unwrap() as u32,
    };
    s.instances
        .put(
            &ik,
            &Instance {
                profile: "work".into(),
                port: 9301,
                pid: 1,
                running: 1,
                ..Default::default()
            },
        )
        .unwrap();

    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap(); // Insert -> open
    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A2", "")], 1100, true)
        .unwrap(); // title-only -> silent
    s.sync_targets(
        ik.id,
        &[info("T1", "https://a.test/x", "X", "")],
        1200,
        true,
    )
    .unwrap(); // navigation -> open
    s.close_target(ik.id, "T1", 1300).unwrap(); // watcher teardown -> close
    let ev: Vec<(String, u64)> = s
        .events_since(0, 10)
        .unwrap()
        .into_iter()
        .map(|(_, e)| (e.kind, e.at))
        .collect();
    assert_eq!(
        ev,
        vec![
            ("mudra:page_open".to_string(), 1000),
            ("mudra:page_open".to_string(), 1200),
            ("mudra:page_close".to_string(), 1300),
        ]
    );

    // mark_down sweep: reopen one page, kill the instance — one close.
    s.sync_targets(ik.id, &[info("T9", "https://z.test", "Z", "")], 2000, true)
        .unwrap();
    let before = s.events_since(0, 1000).unwrap().len();
    s.mark_down(ik.id, 2500).unwrap();
    let new = s.events_since(0, 1000).unwrap()[before..].to_vec();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].1.kind, "mudra:page_close");
}

#[test]
fn event_args_carry_the_self_describing_snapshot() {
    // Contract (args discipline): kind/page_id/ctx/url/title ride the
    // row — a consumer never calls back into mudra. ctx resolves through
    // the instance row. tag_set carries the FULL post-change id set.
    let (_d, mut s) = open_tmp();
    let ik = InstanceKey {
        id: s.next_id(state::INSTANCE_ID).unwrap() as u32,
    };
    s.instances
        .put(
            &ik,
            &Instance {
                profile: "work".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let (_, e) = &s.events_since(0, 1).unwrap()[0];
    let args: serde_json::Value = serde_json::from_str(&e.args).unwrap();
    assert_eq!(args["kind"], "mudra:page_open");
    assert_eq!(args["ctx"], "work");
    assert_eq!(args["url"], "https://a.test");
    assert_eq!(args["title"], "A");

    let pk = s.page_by_target("T1").unwrap().unwrap().0;
    let t1 = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    let t2 = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &t1,
            &Tag {
                name: "read".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.tags
        .put(
            &t2,
            &Tag {
                name: "star".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.page_tag_toggle(&pk, &t1, 1500).unwrap();
    s.page_tag_replace(&pk, &[t1.id, t2.id], 1600).unwrap();
    let tags: Vec<serde_json::Value> = s
        .events_since(0, 100)
        .unwrap()
        .into_iter()
        .filter(|(_, e)| e.kind == "mudra:tag_set")
        .map(|(_, e)| serde_json::from_str(&e.args).unwrap())
        .collect();
    assert_eq!(tags.len(), 2);
    assert_eq!(tags[0]["tag_ids"], serde_json::json!([t1.id]));
    assert_eq!(tags[1]["tag_ids"], serde_json::json!([t1.id, t2.id]));
    assert_eq!(tags[1]["page_id"], serde_json::json!(pk.id));
}

#[test]
fn refresh_targets_carries_a_title_that_no_event_announces() {
    // Chromium does not emit `Target.targetInfoChanged` for a document title
    // change, so a live row only learns its title from this reconcile. It must
    // write on a difference, stay quiet otherwise (the epoch is watched by the
    // panel), and never leave a new target invisible.
    let (_d, mut s) = open_tmp();
    let born = info("T1", "https://x.test/", "", "");
    s.sync_targets(1, std::slice::from_ref(&born), 100, false)
        .unwrap();
    assert_eq!(s.page_by_target("T1").unwrap().unwrap().1.title, "");

    let loaded = info("T1", "https://x.test/", "Real Title", "");
    assert!(
        s.refresh_targets(1, std::slice::from_ref(&loaded), 200)
            .unwrap(),
        "a title change is a change"
    );
    assert_eq!(
        s.page_by_target("T1").unwrap().unwrap().1.title,
        "Real Title"
    );

    assert!(
        !s.refresh_targets(1, std::slice::from_ref(&loaded), 300)
            .unwrap(),
        "same snapshot, no write"
    );

    // a target nobody announced (missed targetCreated) still gets a row
    let missed = info("T2", "https://y.test/", "Other", "");
    assert!(s.refresh_targets(1, &[loaded, missed], 400).unwrap());
    assert!(s.page_by_target("T2").unwrap().is_some());
}

#[test]
fn close_pages_of_instance_retires_the_rows_a_dead_browser_left_open() {
    // A stopped instance has no open pages. The panel draws open rows live, so
    // leaving them was the reason a dead page kept looking alive.
    let (_d, mut s) = open_tmp();
    s.sync_targets(1, &[info("T1", "https://x.test/", "X", "")], 100, false)
        .unwrap();
    s.sync_targets(2, &[info("T9", "https://z.test/", "Z", "")], 100, false)
        .unwrap();

    assert!(s.close_pages_of_instance(1, 500).unwrap().is_some());
    // `page_by_target` is the OPEN-row lookup, so the retired row comes from the
    // all-rows read
    let row = s
        .pages_of_instance(1, false)
        .unwrap()
        .into_iter()
        .find(|(_, p)| p.target_id == "T1")
        .expect("row survives its close")
        .1;
    assert_ne!(row.closed_at, 0);
    assert!(
        s.close_pages_of_instance(1, 600).unwrap().is_none(),
        "nothing left open"
    );
    // another instance keeps its own open page
    assert_eq!(s.page_by_target("T9").unwrap().unwrap().1.closed_at, 0);
}

// ================= the touched journal (the delta push's input) =================

#[test]
fn every_page_and_tag_write_records_the_ids_it_touched() {
    // Contract (ADR-console-delta-push): the store reports which rows moved and
    // the daemon shapes the delta from that alone. A write path that forgets to
    // touch is a panel that stays stale with nothing to show for it, so each
    // path is asserted rather than trusted.
    let (_d, mut s) = open_tmp();

    let batch = vec![info("T1", "https://a.test", "A", "")];
    s.sync_targets(7, &batch, 1000, true).unwrap();
    let touched = s.take_touched();
    assert_eq!(touched.pages.len(), 1, "an insert touches its page");

    let pages = s.pages_of_instance(7, false).unwrap();
    let pk = pages[0].0.clone();
    assert!(s.take_touched().is_empty(), "reads touch nothing");

    let (root, _) = s.create_tag(-1, "probe-root").unwrap();
    assert_eq!(
        s.take_touched().tags.iter().copied().collect::<Vec<_>>(),
        vec![root.id],
        "a created tag is a tag touch"
    );
    let (child, _) = s.create_tag(root.id as i32, "child").unwrap();
    assert_eq!(
        s.take_touched().tags.iter().copied().collect::<Vec<_>>(),
        vec![child.id]
    );

    s.page_tag_replace(&pk, &[child.id], 2000).unwrap();
    assert_eq!(
        s.take_touched().pages.iter().copied().collect::<Vec<_>>(),
        vec![pk.id],
        "a tag edge is part of the page's row"
    );

    s.close_page(&pk, 3000).unwrap();
    assert!(s.take_touched().pages.contains(&pk.id), "close touches");
    s.delete_page(&pk, 4000).unwrap();
    assert!(s.take_touched().pages.contains(&pk.id), "delete touches");

    // a no-op write touches nothing, so the daemon says nothing
    assert!(s.close_page(&pk, 5000).unwrap().is_none());
    assert!(s.take_touched().is_empty());
}

#[test]
fn tag_layers_lists_the_first_three_levels_with_their_paths() {
    let (_d, mut s) = open_tmp();
    let (topic, _) = s.create_tag(-1, "topic").unwrap();
    let (ai, _) = s.create_tag(topic.id as i32, "AI").unwrap();
    let (ml, _) = s.create_tag(ai.id as i32, "ml").unwrap();
    // beyond the third level: the picker never draws it, so it is not listed
    let (_deep, _) = s.create_tag(ml.id as i32, "deep").unwrap();
    let (_situation, _) = s.create_tag(-1, "situation").unwrap();

    let layers = s.tag_layers(3).unwrap();
    assert_eq!(layers.len(), 3, "one list per level asked for");
    let paths =
        |level: usize| -> Vec<String> { layers[level].iter().map(|(_, p)| p.clone()).collect() };
    assert_eq!(paths(0), vec!["topic", "situation"], "roots are level one");
    assert_eq!(
        paths(1),
        vec!["topic::AI"],
        "a child carries its parent's name"
    );
    assert_eq!(paths(2), vec!["topic::AI::ml"]);
    // the id is the row's, so a picker can assign without re-deriving paths
    assert_eq!(layers[1][0].0, ai.id);
}
