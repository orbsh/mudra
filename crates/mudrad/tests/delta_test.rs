//! The delta push's shaping half (ADR-console-delta-push): what the store
//! touched becomes exactly the rows a pull would have served, plus the ids
//! that left the list.
//!
//! Run: `cargo test -p mudrad --test delta_test`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudra_store::{MudraStore, TargetInfo};
use mudrad::delta;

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

#[test]
fn a_page_write_shapes_into_the_row_the_pull_would_send() {
    // Contract: the pushed row and the /ctx_pages row are one shape — the
    // panel patches by id, so a delta must carry every field the view reads.
    let (_d, mut s) = open_tmp();
    let ik = s
        .launch_started(None, "inbox", 9201, 4242, None, None)
        .unwrap();
    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let pk = s.pages_of_instance(ik.id, false).unwrap()[0].0.clone();

    let epoch = s.epoch().unwrap();
    let d = delta::build(&mut s, &[]).unwrap();

    assert!(d.gone.is_empty());
    assert!(d.roots.is_empty());
    assert_eq!(d.pages.len(), 1, "one touched page, one row");
    let row = &d.pages[0];
    assert_eq!(row["id"], pk.id);
    assert_eq!(row["url"], "https://a.test");
    assert_eq!(row["title"], "A");
    assert_eq!(row["ctx"], "inbox");
    assert_eq!(row["closed"], false);
    assert_eq!(row["tag_ids"].as_array().unwrap().len(), 0);
    assert_eq!(d.epoch, epoch);
}

#[test]
fn a_second_build_is_empty_because_the_burst_was_drained() {
    // Contract: the journal is a hand-off, not a log — one frame per burst.
    let (_d, mut s) = open_tmp();
    let ik = s
        .launch_started(None, "inbox", 9201, 4242, None, None)
        .unwrap();
    s.sync_targets(ik.id, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    assert_eq!(delta::build(&mut s, &[]).unwrap().pages.len(), 1);
    let again = delta::build(&mut s, &[]).unwrap();
    assert!(again.is_empty());
}

#[test]
fn a_deleted_or_hidden_row_becomes_gone() {
    // Contract: "gone" is the panel's removal signal — a deleted row, or a
    // surface the pull filters out (`pages.exclude`).
    let (_d, mut s) = open_tmp();
    let ik = s
        .launch_started(None, "inbox", 9201, 4242, None, None)
        .unwrap();
    s.sync_targets(
        ik.id,
        &[
            info("T1", "https://a.test", "A", ""),
            info("T2", "chrome://settings", "S", ""),
        ],
        1000,
        true,
    )
    .unwrap();
    // drain the insert burst: the delete below is its own burst
    delta::build(&mut s, &[]).unwrap();
    let pages = s.pages_of_instance(ik.id, false).unwrap();
    let deleted = pages
        .iter()
        .find(|(_, p)| p.url == "https://a.test")
        .unwrap()
        .0
        .clone();

    s.close_page(&deleted, 2000).unwrap();
    s.delete_page(&deleted, 2000).unwrap();
    let d = delta::build(&mut s, &[]).unwrap();
    assert_eq!(d.gone, vec![deleted.id]);

    // a touched row on an excluded surface can never be inserted: the pull
    // would not show it, so the push says "gone" instead
    s.close_pages_of_instance(ik.id, 3000).unwrap();
    let exclude = vec!["chrome://".to_string()];
    let d = delta::build(&mut s, &exclude).unwrap();
    assert!(
        d.pages.is_empty(),
        "hidden row never travels: {:?}",
        d.pages
    );
    assert!(!d.gone.is_empty());
}

#[test]
fn a_tag_write_ships_the_root_it_lives_under() {
    // Contract: the forest is a shape (paths, rank axes), so a tag change
    // travels as its WHOLE root subtree; the panel replaces a node instead of
    // re-deriving a tree.
    let (_d, mut s) = open_tmp();
    let (root, _) = s.create_tag(-1, "state").unwrap();
    let (child, _) = s.create_tag(root.id as i32, "unread").unwrap();
    // both writes are one burst: two touched tags, one root
    let d = delta::build(&mut s, &[]).unwrap();

    assert_eq!(d.roots.len(), 1, "one root, deduped: {:?}", d.roots);
    let r = &d.roots[0];
    assert_eq!(r["id"], root.id);
    assert_eq!(r["root"], true);
    // a plain (non-rank) root carries no glyph; the panel discriminates on it
    assert!(r["rank_axis"].is_null());
    let kids = r["children"].as_array().unwrap();
    assert_eq!(kids.len(), 1);
    assert_eq!(kids[0]["id"], child.id);
    assert_eq!(kids[0]["path"], "state::unread");
}

#[test]
fn a_row_without_its_instance_is_gone_not_rendered() {
    // Contract: /ctx_pages lists pages through their instances, so a row whose
    // instance row is missing is not renderable — the push must not invent it.
    let (_d, mut s) = open_tmp();
    s.sync_targets(7, &[info("T1", "https://a.test", "A", "")], 1000, true)
        .unwrap();
    let pk = s.pages_of_instance(7, false).unwrap()[0].0.clone();
    // instance 7 was never launched, so there is no instance row to join
    let d = delta::build(&mut s, &[]).unwrap();
    assert_eq!(d.gone, vec![pk.id]);
    assert!(d.pages.is_empty());
}
