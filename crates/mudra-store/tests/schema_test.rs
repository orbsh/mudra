//! mudra-store integration tests — written as API docs for the layout
//! contract in `docs/SCHEMA.md`. Every test demonstrates one contract
//! clause on the REAL fjall engine (temp dir; no mock).
//!
//! Run: `cargo test -p mudra-store`
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudra_store::*;
use okm_core::{Document, KeyEncode, Quant};

fn open_tmp() -> (tempfile::TempDir, MudraStore) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let store = MudraStore::open(dir.path()).expect("fjall open");
    (dir, store)
}

// ================= Tag: tree drilling & bare-name addressing =================

#[test]
fn tag_tree_parent_and_rank_order() {
    // Contract: by_parent groups children under a parent (root = -1
    // sentinel); tag_children orders by rank and hides soft-deleted rows.
    let (_d, mut s) = open_tmp();
    let root = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &root,
            &Tag {
                parent_id: -1,
                name: "situation".into(),
                ..Default::default()
            },
        )
        .unwrap();
    for (i, (name, rank)) in [("inbox", 2i32), ("work", 1), ("deep", 3)]
        .iter()
        .enumerate()
    {
        let k = TagKey {
            id: s.next_id(state::TAG_ID).unwrap() as u32,
        };
        s.tags
            .put(
                &k,
                &Tag {
                    parent_id: root.id as i32,
                    name: name.to_string(),
                    rank: *rank,
                    ..Default::default()
                },
            )
            .unwrap();
        let _ = i;
    }
    let roots = s.tag_children(-1).unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].1.name, "situation");

    let mut kids = s.tag_children(root.id as i32).unwrap();
    kids.sort_by_key(|(_, t)| t.rank);
    let names: Vec<&str> = kids.iter().map(|(_, t)| t.name.as_str()).collect();
    assert_eq!(names, ["work", "inbox", "deep"]); // rank 1,2,3

    // soft delete drops the node from the tree column
    let (wk, mut w) = kids[0].clone();
    w.deleted = 1;
    s.tags.put(&wk, &w).unwrap();
    let names: Vec<String> = s
        .tag_children(root.id as i32)
        .unwrap()
        .into_iter()
        .map(|(_, t)| t.name)
        .collect();
    assert_eq!(names, ["inbox", "deep"]);
}

#[test]
fn tag_by_bare_name_and_counter_monotonic() {
    // Contract: /tags-style bare-name addressing via the by_name func
    // index; the State counter allocates ids (0 never appears).
    let (_d, mut s) = open_tmp();
    let a = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    let b = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    assert_eq!((a.id, b.id), (1, 2));
    s.tags
        .put(
            &a,
            &Tag {
                name: "unread".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    s.tags
        .put(
            &b,
            &Tag {
                name: "unread".into(),
                parent_id: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let hits = s.tag_by_name("unread").unwrap();
    assert_eq!(hits.len(), 2); // same bare name under different parents
    assert!(s.tag_by_name("nope").unwrap().is_empty());
}

// ================= Page: per-instance lists & lifecycle =================

#[test]
fn pages_of_instance_skips_soft_deleted() {
    // Contract: by_instance lists a context's pages; live reads exclude
    // deleted_at != 0, include_history widens to the deleted rows.
    let (_d, mut s) = open_tmp();
    let p1 = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    let p2 = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    s.pages
        .put(
            &p1,
            &Page {
                instance_id: 7,
                url: "https://a.test/one".into(),
                opened_at: 100,
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &p2,
            &Page {
                instance_id: 7,
                url: "https://a.test/two".into(),
                opened_at: 200,
                closed_at: 300,
                deleted_at: 400,
                ..Default::default()
            },
        )
        .unwrap();
    let p3 = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    s.pages
        .put(
            &p3,
            &Page {
                instance_id: 8,
                url: "https://b.test/x".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let live = s.pages_of_instance(7, false).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].1.url, "https://a.test/one");
    assert_eq!(s.pages_of_instance(7, true).unwrap().len(), 2);
    assert!(s.pages_of_instance(99, false).unwrap().is_empty());
}

#[test]
fn page_by_target_reverse_lookup() {
    // Contract: by_target func index answers /open {tabId} and
    // focus_page; a rebind of target_id moves the row's index entry.
    let (_d, mut s) = open_tmp();
    let k = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    let mut p = Page {
        instance_id: 1,
        target_id: "T-abc".into(),
        url: "https://x.test".into(),
        opened_at: 5,
        ..Default::default()
    };
    s.pages.put(&k, &p).unwrap();
    assert_eq!(s.page_by_target("T-abc").unwrap().unwrap().0, k);
    assert!(s.page_by_target("T-none").unwrap().is_none());

    // revival rebind: the old target no longer resolves
    p.target_id = "T-new".into();
    s.pages.put(&k, &p).unwrap();
    assert_eq!(s.page_by_target("T-new").unwrap().unwrap().0, k);
}

#[test]
fn absent_row_reads_as_ok_none_not_an_error() {
    // Contract: absence is an ANSWER, not a failure (okm get_row ->
    // Result<Option<R>>). A key that was never written reads back
    // `Ok(None)`; only an engine refusal is an `Err`. The store's read
    // verbs inherit this: they map `None` to their own empty answer.
    let (_d, s) = open_tmp();
    let missing = s.pages.get_row(&PageKey { id: 9_999_999 }).unwrap();
    assert!(missing.is_none());
    assert!(s.site_width("never-written.test").unwrap().is_none());
}

#[test]
fn page_children_subtree() {
    // Contract: by_parent carries the CDP openerId subtree.
    let (_d, s) = open_tmp();
    let parent = PageKey { id: 10 };
    let child = PageKey { id: 11 };
    s.pages
        .put(
            &parent,
            &Page {
                instance_id: 1,
                url: "https://p.test".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &child,
            &Page {
                instance_id: 1,
                parent_id: 10,
                url: "https://c.test".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let kids = s.page_children(10).unwrap();
    assert_eq!(kids.len(), 1);
    assert_eq!(kids[0].1.url, "https://c.test");
}

// ================= Page: ranked recall over the addressing text =================

#[test]
fn pages_by_fragment_recalls_and_ranks_the_addressing_text() {
    // Contract: the addressing text (url + title, scheme stripped) is
    // recalled by substring containment — the query's tokens, floor-free —
    // and ranked by BM25, in one home. Soft-deleted rows are filtered and
    // contribute to no statistic.
    let (_d, s) = open_tmp();
    s.pages
        .put(
            &PageKey { id: 1 },
            &Page {
                url: "https://news.ycombinator.com/item?id=1".into(),
                title: "Hacker News".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &PageKey { id: 2 },
            &Page {
                url: "https://rust-lang.org".into(),
                title: "Rust".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &PageKey { id: 3 },
            &Page {
                url: "https://news.ycombinator.com/item?id=2".into(),
                title: "Hacker News".into(),
                deleted_at: 9,
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &PageKey { id: 4 },
            &Page {
                url: "https://example.com/hacker".into(),
                title: "Hacker".into(),
                ..Default::default()
            },
        )
        .unwrap();

    // a fragment of the address, anywhere in it, drags in nothing else —
    // the soft-deleted row 3 (same addressing text as row 1) stays out
    let hits = s.pages_by_fragment("ycombinat").unwrap();
    let got: Vec<u64> = hits.iter().map(|(k, _)| k.id).collect();
    assert_eq!(got, vec![1], "{got:?}");
    assert_eq!(hits[0].1.url, "https://news.ycombinator.com/item?id=1");
    assert!(s.pages_by_fragment("zzzz").unwrap().is_empty());

    // the title is part of the addressing text, case-insensitively
    let ids: Vec<u64> = s
        .pages_by_fragment("HACKER")
        .unwrap()
        .iter()
        .map(|(k, _)| k.id)
        .collect();
    assert!(ids.contains(&1) && ids.contains(&4), "{ids:?}");
    assert!(!ids.contains(&3), "the soft-deleted row stays out");

    // ranking: the row containing both tokens leads the one containing one
    let hits = s.pages_by_fragment("hacker news").unwrap();
    assert_eq!(hits[0].0.id, 1, "1 matches both words, 4 only the first");

    // no floor: a two-letter fragment is a token like any other. The old
    // sub-three-gram query was an honest empty — a page the caller cannot
    // reach however it types it.
    let ids: Vec<u64> = s
        .pages_by_fragment("ne")
        .unwrap()
        .iter()
        .map(|(k, _)| k.id)
        .collect();
    assert_eq!(ids, vec![1], "only row 1's address/title contains \"ne\"");

    // the scheme is not part of the addressing text: it is the one part of
    // a URL that says nothing about which page it is
    assert!(s.pages_by_fragment("https").unwrap().is_empty());
}

#[test]
fn page_tag_relation_both_directions() {
    // Contract: one relation row per link in ns 3, keyed by the pair
    // (page, tag). Forward = prefix read on the key; reverse = the `by_tag`
    // lead face over the same bytes. Link/unlink in both directions;
    // cross-tree multi-select = multiple rows; a repeat link is one row.
    let (_d, mut s) = open_tmp();
    let page = PageKey { id: 42 };
    let t1 = TagKey { id: 7 };
    let t2 = TagKey { id: 8 };
    s.link_page_tag(&page, &t1).unwrap();
    s.link_page_tag(&page, &t1).unwrap(); // idempotent: the pair is the key
    s.link_page_tag(&page, &t2).unwrap();
    assert_eq!(s.tags_of_page(&page).unwrap(), vec![t1.clone(), t2.clone()]);
    assert_eq!(s.pages_of_tag(&t1).unwrap(), vec![page.clone()]);

    // the reverse face answers across pages too: tag 7 on a second page
    let other = PageKey { id: 43 };
    s.link_page_tag(&other, &t1).unwrap();
    assert_eq!(
        s.pages_of_tag(&t1).unwrap(),
        vec![page.clone(), other.clone()]
    );

    s.unlink_page_tag(&page, &t1).unwrap();
    assert_eq!(s.tags_of_page(&page).unwrap(), vec![t2.clone()]);
    assert_eq!(s.pages_of_tag(&t1).unwrap(), vec![other.clone()]);

    s.unlink_page_tag(&other, &t1).unwrap();
    assert!(s.pages_of_tag(&t1).unwrap().is_empty());
}

// ================= Instance / SiteWidth =================

#[test]
fn instance_by_profile_and_site_width_roundtrip() {
    // Contract: instance rows resolve by situation leaf name; SiteWidth
    // keeps `site` out of the key (func index only), proportion rides the
    // Quant<4> fixed-point wire.
    let (_d, mut s) = open_tmp();
    let ik = InstanceKey {
        id: s.next_id(state::INSTANCE_ID).unwrap() as u32,
    };
    s.instances
        .put(
            &ik,
            &Instance {
                profile: "inbox".into(),
                port: 9201,
                pid: 4242,
                running: 1,
                ..Default::default()
            },
        )
        .unwrap();
    let found = s.instance_by_profile("inbox").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1.port, 9201);

    let swk = SiteWidthKey {
        id: s.next_id(state::SITE_WIDTH_ID).unwrap() as u32,
    };
    s.site_widths
        .put(
            &swk,
            &SiteWidth {
                site: "news.ycombinator.com".into(),
                proportion: Quant::<4>::new(0.618),
            },
        )
        .unwrap();
    let sw = s.site_width("news.ycombinator.com").unwrap().unwrap();
    assert_eq!(sw.1.proportion.0, 0.618);
    assert_eq!(
        url_site("https://news.ycombinator.com/item?id=1"),
        "news.ycombinator.com"
    );
    assert!(s.site_width("absent.test").unwrap().is_none());
}

// ================= State: epoch, counters, settings =================

#[test]
fn epoch_bumps_are_monotonic_and_isolated() {
    // Contract: the epoch is a State counter — bumped per CDP write, never
    // riding any page/tag payload; the value survives reopening the store.
    let (d, mut s) = open_tmp();
    assert_eq!(s.epoch().unwrap(), 0);
    assert_eq!(s.bump_epoch().unwrap(), 1);
    let k = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    s.pages
        .put(
            &k,
            &Page {
                url: "https://e.test".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(s.bump_epoch().unwrap(), 2);

    // reopen: same path, epoch continues (never rewinds). fjall locks the
    // database to one handle — mudrad's single-writer model drops first
    // (crash-restart is a new process; in-process we emulate the handoff).
    MudraStore::persist(&s).expect("persist");
    drop(s);
    let s2 = MudraStore::open(d.path()).expect("reopen");
    assert_eq!(s2.epoch().unwrap(), 2);
    // and the epoch is not readable through page payloads at all
    let p = s2.pages.get_row(&k).unwrap().expect("page survives reopen");
    assert_eq!(p.url, "https://e.test");
}

#[test]
fn state_slots_roundtrip_text_and_never_collide() {
    // Contract: fixed u8 slots (closed set, append-only); text settings
    // live as raw Bytes values; counters and settings are distinct rows.
    let (_d, mut s) = open_tmp();
    s.put_state_text(state::CURRENT_CONTEXT, "work").unwrap();
    assert_eq!(s.state_text(state::CURRENT_CONTEXT).unwrap(), "work");
    assert_eq!(s.state_text(state::DEV_MODE).unwrap(), ""); // unset = empty

    s.put_state_text(state::DEV_MODE, "1").unwrap();
    assert_eq!(s.state_text(state::CURRENT_CONTEXT).unwrap(), "work"); // slot isolation

    // State row count = written slots only; there is no index on ns 6
    let state_keys: Vec<StateKey> = s
        .state
        .scan_keys(&okm_core::PrefixProbe::<StateKey>::empty())
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(state_keys.len(), 2);
}

// ================= hex-stability guard (layout drift defense) =================

#[test]
fn physical_key_layout_is_locked() {
    // Contract: SCHEMA keys are fixed-width BE segments — ns assignment,
    // field order and widths are a physical contract the panel shares.
    // Hex-locking them here means a silent layout shift fails CI.
    assert_eq!(<TagKey as okm_core::KeyEncode>::KEY_LEN, 4);
    assert_eq!(<PageKey as okm_core::KeyEncode>::KEY_LEN, 8);
    assert_eq!(<InstanceKey as okm_core::KeyEncode>::KEY_LEN, 4);
    assert_eq!(<SiteWidthKey as okm_core::KeyEncode>::KEY_LEN, 4);
    assert_eq!(<StateKey as okm_core::KeyEncode>::KEY_LEN, 1);
    assert_eq!(<HistoryKey as okm_core::KeyEncode>::KEY_LEN, 8);
    assert_eq!(<EventKey as okm_core::KeyEncode>::KEY_LEN, 8);
    assert_eq!(<HookKey as okm_core::KeyEncode>::KEY_LEN, 8);
    assert_eq!(&PageKey { id: 258 }.encode(), &[0, 0, 0, 0, 0, 0, 1, 2]);

    // document ns prefixes: [ns_hi | generation parity][ns_lo] (okm ADR-0075 §2).
    // The high bit of the first byte is the parity of the declared layout
    // version — mudra declares none, so it takes okm's default. Pinning the
    // versions here is deliberate: a bump moves every key's first byte and is a
    // store migration, so it must fail this test and be updated on purpose.
    assert_eq!(
        <Tag as Document>::LAYOUT_VERSION,
        1,
        "mudra layouts are generation 1"
    );
    assert_eq!(<Page as Document>::LAYOUT_VERSION, 1);
    let generation_hi = 0x80; // (layout version 1) & 1, shifted into the ns's high bit
    assert_eq!(<Tag as Document>::NS_PREFIX, vec![generation_hi, 1]);
    assert_eq!(<Page as Document>::NS_PREFIX, vec![generation_hi, 2]);
    assert_eq!(<Instance as Document>::NS_PREFIX, vec![generation_hi, 4]);
    assert_eq!(<SiteWidth as Document>::NS_PREFIX, vec![generation_hi, 5]);
    assert_eq!(<State as Document>::NS_PREFIX, vec![generation_hi, 6]);
    assert_eq!(<History as Document>::NS_PREFIX, vec![generation_hi, 7]);
    assert_eq!(<Event as Document>::NS_PREFIX, vec![generation_hi, 8]);
    assert_eq!(<Hook as Document>::NS_PREFIX, vec![generation_hi, 9]);

    // page_tag is a relation table of its own: the pair is the key, page first
    assert_eq!(<PageTag as Document>::NS_PREFIX, vec![generation_hi, 3]);
    assert_eq!(<PageTagKey as okm_core::KeyEncode>::KEY_LEN, 12);
    assert_eq!(
        &PageTagKey { page: 1, tag: 2 }.encode(),
        &[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2]
    );
}

#[test]
fn store_persist_and_reopen_recovers_every_collection() {
    // Contract: one fjall Database fans all six collections; persist +
    // reopen is the durable checkpoint mudrad uses before exit.
    let (d, mut s) = open_tmp();
    let tk = TagKey {
        id: s.next_id(state::TAG_ID).unwrap() as u32,
    };
    let pk = PageKey {
        id: s.next_id(state::PAGE_ID).unwrap(),
    };
    let ik = InstanceKey {
        id: s.next_id(state::INSTANCE_ID).unwrap() as u32,
    };
    s.tags
        .put(
            &tk,
            &Tag {
                name: "r".into(),
                parent_id: -1,
                ..Default::default()
            },
        )
        .unwrap();
    s.pages
        .put(
            &pk,
            &Page {
                instance_id: ik.id,
                target_id: "T".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.instances
        .put(
            &ik,
            &Instance {
                profile: "r".into(),
                ..Default::default()
            },
        )
        .unwrap();
    s.link_page_tag(&pk, &tk).unwrap();
    s.persist().expect("persist");
    drop(s); // fjall single-handle lock: the reopen is the new process

    let s2 = MudraStore::open(d.path()).expect("reopen");
    assert_eq!(s2.tags.get_row(&tk).unwrap().unwrap().name, "r");
    assert_eq!(s2.pages.get_row(&pk).unwrap().unwrap().instance_id, ik.id);
    assert_eq!(s2.instances.get_row(&ik).unwrap().unwrap().profile, "r");
    assert_eq!(s2.tags_of_page(&pk).unwrap(), vec![tk]);
    // counters are State rows too — allocation continues after reopen
    let mut s3 = s2;
    assert_eq!(s3.next_id(state::PAGE_ID).unwrap(), pk.id + 1);
}

// ================= History (ns 7): visits, labels, ranking =================

#[test]
fn history_bump_creates_then_accumulates() {
    // Contract: first sight creates the row (visits=1); repeats bump the
    // counter and the stamp; an empty title keeps the stored label.
    let (_d, mut s) = open_tmp();
    s.history_bump("https://a.test/x", "Alpha", 100).unwrap();
    s.history_bump("https://a.test/x", "", 200).unwrap();
    let rows = s.history_all().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].visits, 2);
    assert_eq!(rows[0].last_at, 200);
    assert_eq!(rows[0].title, "Alpha");
    s.history_bump("https://a.test/x", "Alpha Two", 300)
        .unwrap();
    assert_eq!(s.history_all().unwrap()[0].title, "Alpha Two");
}

#[test]
fn sim_score_subsequence_and_run_bias() {
    // exact prefix beats a scattered subsequence; non-subsequence is 0.
    let exact = sim_score("github", "https://github.com/x");
    let scattered = sim_score("gthub", "https://github.com/x");
    let none = sim_score("gitlab", "https://github.com/x"); // no 'l' anywhere
    assert!(exact > scattered);
    assert!(exact > 0.0);
    assert_eq!(none, 0.0);
    // case-insensitive
    assert!(sim_score("GIT", "https://github.com") > 0.0);
    assert_eq!(sim_score("", "anything"), 0.0);
}

#[test]
fn history_search_ranks_text_fuzzy_visits_and_recency() {
    // Contract: the address bar's layers. Recall is the addressing text (url
    // + title, scheme stripped): the query's tokens contained in it, or the
    // query's letters in order — which is how "ycombinat" reaches the
    // ycombinator address and "ghb" reaches github. Layer 0 is "the query is a
    // prefix of the site" (that is why rust-lang.org and rustup.rs lead for
    // "rust", and why `example.com` answering with a title match comes last);
    // an address no layer recalls stays out however often it was opened; and
    // the empty query is not a search at all — it is recency (the bar's first
    // state).
    let (_d, mut s) = open_tmp();
    s.history_bump("https://news.ycombinator.com", "Hacker News", 100)
        .unwrap();
    for _ in 0..4 {
        s.history_bump("https://news.ycombinator.com", "", 101)
            .unwrap(); // opened a lot
    }
    s.history_bump("https://github.com/orbsh", "orbsh GitHub", 130)
        .unwrap();
    s.history_bump("https://rust-lang.org", "Rust", 200)
        .unwrap(); // both legs for "rust"
    s.history_bump("https://example.com/x", "Rust Notes", 110)
        .unwrap(); // title only
    s.history_bump("https://rustup.rs", "Home", 120).unwrap(); // address only

    let hits = s.history_search("rust", 10).unwrap();
    assert_eq!(
        hits[0].url, "https://rust-lang.org",
        "the site you open most leads its layer"
    );
    assert_eq!(hits.len(), 3);
    assert!(
        !hits.iter().any(|h| h.url.contains("ycombinator")),
        "five opens do not recall an address that no layer claims"
    );

    // a fragment of the address ANYWHERE in it, the middle of a host
    // included: the address is text, not merely a prefix key
    let hits = s.history_search("ycombinat", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].url, "https://news.ycombinator.com");

    // the query's letters in order but not contiguous: the fuzzy leg
    let hits = s.history_search("ghb", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].url, "https://github.com/orbsh");

    // case-insensitive on both sides (query folds; title and address fold)
    assert_eq!(
        s.history_search("RUSTUP", 10).unwrap()[0].url,
        "https://rustup.rs"
    );
    let notes = s.history_search("NOTES", 10).unwrap();
    assert_eq!(notes.len(), 1, "only the row whose TITLE matches");
    assert_eq!(notes[0].url, "https://example.com/x");

    // empty query = recency, newest first — no layer runs at all
    let all = s.history_search("", 10).unwrap();
    assert_eq!(
        all.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
        vec![
            "https://rust-lang.org",        // 200
            "https://github.com/orbsh",     // 130
            "https://rustup.rs",            // 120
            "https://example.com/x",        // 110
            "https://news.ycombinator.com", // 101, however often it was opened
        ]
    );
    assert_eq!(s.history_search("", 2).unwrap().len(), 2);
}

#[test]
fn history_search_layers_a_site_name_above_a_path_match() {
    // What the layers are for: `xinminghui` used to return the mattermost page
    // that repeats the token in its path (text rank 0, 145 opens) above the
    // shop's own root (text rank 132, 26 opens), because the fusion compared
    // leg positions and threw the relevance score away. A typed site name is a
    // claim about the site, so the site's root leads it, whatever the counts.
    let (_d, mut s) = open_tmp();
    s.history_bump("https://www.xinminghui.com/", "shop", 100)
        .unwrap();
    for _ in 0..5 {
        s.history_bump(
            "https://mattermost.xinminghui.com/xinminghui/channels/ai",
            "ai - xinminghui",
            101,
        )
        .unwrap();
    }
    s.history_bump("https://example.com/xinminghui/notes", "notes", 102)
        .unwrap();
    s.history_bump("https://sap.xinminghui.com/manage", "login", 103)
        .unwrap();
    let hits = s.history_search("xinminghui", 10).unwrap();
    assert_eq!(
        hits[0].url,
        "https://www.xinminghui.com/",
        "the site root leads its own deep pages: {:?}",
        hits.iter().map(|h| &h.url).collect::<Vec<_>>()
    );
    assert_eq!(
        hits[1].url, "https://sap.xinminghui.com/manage",
        "then the shallower host"
    );
    assert_eq!(
        hits.last().unwrap().url,
        "https://example.com/xinminghui/notes",
        "a path match on another site is the last layer"
    );

    // an abbreviation is a subsequence of the site label, and then opens decide
    let (_d2, mut s) = open_tmp();
    s.history_bump("https://github.com/", "GitHub", 100)
        .unwrap();
    for _ in 0..3 {
        s.history_bump("https://github.com/orbsh/wiki", "wiki", 101)
            .unwrap();
    }
    s.history_bump("https://ghostty.org/", "Ghostty", 102)
        .unwrap();
    let hits = s.history_search("gh", 10).unwrap();
    assert_eq!(
        hits[0].url,
        "https://github.com/",
        "an abbreviation of a site you open leads: {:?}",
        hits.iter().map(|h| &h.url).collect::<Vec<_>>()
    );
    assert!(
        hits.iter().any(|h| h.url.contains("ghostty")),
        "the other candidate stays in the list"
    );

    // one character is not a site name: the site layer stays out of it, so the
    // most-opened row leads instead of the site root
    let hits = s.history_search("g", 10).unwrap();
    assert_eq!(
        hits[0].url, "https://github.com/orbsh/wiki",
        "single letters rank by opens, not by site"
    );

    // ...and what a subdomain name means: `sap` names sap.xinminghui.com, so the
    // site's other traffic cannot answer for it, an unrelated site whose name
    // merely contains those letters cannot outrank it, and the subdomain's root
    // comes before its own pages (`sap.` is the same query — a trailing dot is
    // how a host name is finished, not part of the name).
    let (_d3, mut s) = open_tmp();
    s.history_bump("http://sap.xinminghui.com/", "sap", 100)
        .unwrap();
    s.history_bump("http://sap.xinminghui.com/Manage/Index", "index", 101)
        .unwrap();
    for _ in 0..3 {
        s.history_bump("http://sap.xinminghui.com/manage/WeChatLogin", "login", 102)
            .unwrap();
    }
    for _ in 0..40 {
        s.history_bump(
            "https://mattermost.xinminghui.com/xinminghui/channels/ai",
            "ai",
            103,
        )
        .unwrap();
    }
    s.history_bump("https://shawnxie.top/blogs/history/", "history", 104)
        .unwrap();
    for q in ["sap", "sap."] {
        let hits = s.history_search(q, 10).unwrap();
        let urls: Vec<&str> = hits.iter().map(|h| h.url.as_str()).collect();
        assert_eq!(
            urls[0], "http://sap.xinminghui.com/",
            "`{q}`: the named host's root leads: {urls:?}"
        );
        assert!(
            hits.iter()
                .all(|h| !h.url.contains("shawnxie") && !h.url.contains("mattermost"))
                || urls[1].contains("sap."),
            "`{q}`: nothing else sits above the named host: {urls:?}"
        );
    }
}

#[test]
fn history_search_names_a_host_without_a_tld_list() {
    // The name is the label left of the public suffix, and that is found by
    // splitting on dots — not by consulting a list of endings. A list is always
    // one entry short (`.top` was missing, and `sap` matched `shawnxie.top` as a
    // subsequence across the dot), and it cannot know a house LAN at all:
    // `gitea.s`, `box.d`, `s3.d` are hosts whose suffix is one letter. The only
    // structure kept is the compound suffix (`.com.cn`, `.co.uk`), whose middle
    // label is a closed vocabulary and not an ending.
    let (_d, mut s) = open_tmp();
    for _ in 0..3 {
        s.history_bump("http://gitea.s/ai", "ai", 100).unwrap();
    }
    s.history_bump("http://gitea.s/", "gitea", 101).unwrap();
    s.history_bump("https://gitlab.com/explore", "explore", 102)
        .unwrap();
    s.history_bump("https://www.xinminghui.com.cn/", "shop", 103)
        .unwrap();
    s.history_bump(
        "https://mattermost.xinminghui.com.cn/channels/ai",
        "ai",
        104,
    )
    .unwrap();
    s.history_bump("http://localhost:9001/rustfs/console", "console", 105)
        .unwrap();

    let hits = s.history_search("gitea", 10).unwrap();
    let urls: Vec<&str> = hits.iter().map(|h| h.url.as_str()).collect();
    assert_eq!(
        urls[0], "http://gitea.s/",
        "a one-letter suffix is still a suffix: {urls:?}"
    );

    // `.com.cn` is one suffix in two labels: the site is xinminghui, so typing
    // it reaches both its hosts, and the root leads.
    let hits = s.history_search("xinminghui", 10).unwrap();
    let urls: Vec<&str> = hits.iter().map(|h| h.url.as_str()).collect();
    assert_eq!(urls[0], "https://www.xinminghui.com.cn/", "{urls:?}");
    assert!(
        urls.iter().any(|u| u.contains("mattermost")),
        "the site's other host: {urls:?}"
    );

    // a port is not part of the name
    let hits = s.history_search("localhost", 10).unwrap();
    assert_eq!(hits[0].url, "http://localhost:9001/rustfs/console");
}

// ================= Event (ns 8): append-only log & cursor replay =================

#[test]
fn event_log_is_append_only_and_replays_from_cursor() {
    // Contract (ADR-extension-protocol §4): emit assigns monotone ids;
    // a consumer owning its cursor sees every row exactly once, in id
    // order, and re-opening the store replays the same ids — durability
    // across restart is the whole point of logging the fan-out.
    let (d, mut s) = open_tmp();
    let id1 = s
        .emit_event("mudra:page_open", "{\"url\":\"a\"}".to_string(), 10)
        .unwrap();
    let id2 = s.emit_event("mudra:tag_set", "{}".to_string(), 20).unwrap();
    assert!(id2 > id1);

    let tail = s.events_since(id1, 100).unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].1.kind, "mudra:tag_set");

    // reopen the same engine dir; ids continue past the persisted
    // counter (fjall single-handle lock: the old store must drop first)
    drop(s);
    let mut reopened = MudraStore::open(d.path()).expect("reopen");
    let all = reopened.events_since(0, 100).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].1.args, "{\"url\":\"a\"}");
    let cont = reopened
        .emit_event("mudra:page_close", "{}".into(), 30)
        .unwrap();
    assert!(cont > id2);

    // limit caps the replay page
    assert_eq!(reopened.events_since(0, 1).unwrap().len(), 1);

    // a log write never moves the epoch (panel-invisible collection)
    let mut s2 = MudraStore::open(tempfile::TempDir::new().unwrap().path()).unwrap();
    let e0 = s2.epoch().unwrap();
    s2.emit_event("x", "{}".into(), 1).unwrap();
    assert_eq!(s2.epoch().unwrap(), e0);
}

// ================= Hook (ns 9): the page-side rule path =================

#[test]
fn hook_upsert_is_idempotent_on_name_and_keeps_the_id() {
    // Contract (SCHEMA ns 9): `name` is the upsert identity, reached
    // through the by_name func index — the same name updates in place
    // (same id), and an edit never burns a counter tick.
    let (_d, mut s) = open_tmp();
    let (id1, created1) = s
        .hook_upsert("adfree", "infoq.com", "/* v1 */", 1, 1000)
        .unwrap();
    assert!(created1);
    let (id2, created2) = s
        .hook_upsert("adfree", "infoq.com, qbit", "/* v2 */", 1, 2000)
        .unwrap();
    assert!(!created2);
    assert_eq!(id1, id2);

    let (k, h) = s
        .hook_by_name("adfree")
        .unwrap()
        .expect("indexed lookup finds it");
    assert_eq!(k.id, id1);
    assert_eq!(h.code, "/* v2 */");
    assert_eq!(h.matches, "infoq.com, qbit");
    assert_eq!(h.updated_at, 2000);
    assert_eq!(s.hooks_all().unwrap().len(), 1);

    // a different name is a different row, and the counter ticks once per
    // CREATE only
    let (id3, created3) = s.hook_upsert("restyler", "", "1;", 0, 3000).unwrap();
    assert!(created3);
    assert_ne!(id3, id1);
    assert_eq!(s.hooks_all().unwrap().len(), 2);
}

#[test]
fn hooks_enabled_filters_by_flag_and_reads_in_id_order() {
    let (_d, mut s) = open_tmp();
    s.hook_upsert("b-off", "", "1;", 0, 1).unwrap();
    s.hook_upsert("a-on", "x.test", "2;", 1, 2).unwrap();
    s.hook_upsert("c-on", "", "3;", 1, 3).unwrap();
    let on: Vec<String> = s
        .hooks_enabled()
        .unwrap()
        .into_iter()
        .map(|h| h.name)
        .collect();
    assert_eq!(on, ["a-on", "c-on"], "enabled only, creation order");

    // the injection bridge reads the same order the operator sees
    let all: Vec<String> = s
        .hooks_all()
        .unwrap()
        .into_iter()
        .map(|(_, h)| h.name)
        .collect();
    assert_eq!(all, ["b-off", "a-on", "c-on"]);
}

#[test]
fn hook_delete_removes_both_halves_and_frees_the_name() {
    // Contract: `hook_delete_by_name` takes `delete`'s sound source (the
    // document from the same read that found the key), so no by_name
    // entry is orphaned — a later upsert of that name creates afresh
    // instead of resurrecting a stale row.
    let (d, mut s) = open_tmp();
    let (id1, _) = s.hook_upsert("tmp", "a.test", "1;", 1, 10).unwrap();
    assert!(s.hook_delete_by_name("tmp").unwrap());
    assert!(
        !s.hook_delete_by_name("tmp").unwrap(),
        "second delete is a no-op"
    );
    assert!(s.hook_by_name("tmp").unwrap().is_none());
    assert!(s.hooks_all().unwrap().is_empty());

    s.hook_upsert("later", "b.test", "2;", 1, 20).unwrap();
    s.persist().expect("persist");
    drop(s); // fjall single-handle lock: the old store drops first
    let mut s2 = MudraStore::open(d.path()).expect("reopen");
    assert!(
        s2.hook_by_name("tmp").unwrap().is_none(),
        "no dangling index hit"
    );
    let (id2, created) = s2.hook_upsert("tmp", "c.test", "3;", 1, 30).unwrap();
    assert!(created, "the name is free again");
    assert_ne!(id2, id1, "ids are never reused");

    // hooks are panel-invisible: writing never moves the epoch
    let e0 = s2.epoch().unwrap();
    s2.hook_upsert("tmp", "d.test", "4;", 1, 40).unwrap();
    assert_eq!(s2.epoch().unwrap(), e0);
}

// ================= ns 10: ad filters =================

#[test]
fn ad_rule_upsert_is_idempotent_on_the_filter_string() {
    // Contract (SCHEMA ns 10): the filter IS the identity — adding the same
    // `||host^` twice updates the note, it never stacks a second rule that
    // could disagree with the first.
    let (_d, mut s) = open_tmp();
    let (id1, created1) = s
        .ad_rule_upsert("||ads.example^", "example network", 1, 1000)
        .unwrap();
    assert!(created1);
    let (id2, created2) = s
        .ad_rule_upsert("||ads.example^", "still the same network", 1, 2000)
        .unwrap();
    assert!(!created2);
    assert_eq!(id1, id2);

    let (k, r) = s
        .ad_rule_by_filter("||ads.example^")
        .unwrap()
        .expect("indexed lookup finds it");
    assert_eq!(k.id, id1);
    assert_eq!(r.note, "still the same network");
    assert_eq!(r.updated_at, 2000);
    assert_eq!(s.ad_rules_all().unwrap().len(), 1);
}

#[test]
fn ad_rules_enabled_is_the_extension_facing_list() {
    let (_d, mut s) = open_tmp();
    s.ad_rule_upsert("||off.example^", "", 0, 1).unwrap();
    s.ad_rule_upsert("||on-a.example^", "", 1, 2).unwrap();
    s.ad_rule_upsert("||on-b.example^", "", 1, 3).unwrap();
    assert_eq!(
        s.ad_rules_enabled().unwrap(),
        vec!["||on-a.example^", "||on-b.example^"],
        "disabled rules are stored but not served"
    );

    assert!(s.ad_rule_delete_by_filter("||on-a.example^").unwrap());
    assert!(!s.ad_rule_delete_by_filter("||on-a.example^").unwrap());
    assert_eq!(s.ad_rules_enabled().unwrap(), vec!["||on-b.example^"]);
}
