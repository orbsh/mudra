//! Watcher tests — the port of `mudrad.py::_watch`'s contracts against a
//! scripted mock CDP endpoint (real sockets; the mock answers getTargets/
//! setDiscoverTargets, pushes lifecycle events, and optionally hangs up).
//! Tests drive `WatchSession` exactly the way the daemon task does:
//! await the event OUTSIDE the store borrow, apply it inside.
//! Run: `cargo test -p mudrad --test watcher_test`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use futures_util::{SinkExt, StreamExt};
use mudra_store::{MudraStore, TargetInfo};
use mudrad::watch::{WatchSession, connect_ready, now_ms, page_infos};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

/// Scripted mock. One accepted ws: answers `Target.getTargets` with
/// `target_infos`; on `Target.setDiscoverTargets` answers, pushes the
/// scripted `events`, then stays open forever (the caller parks the
/// watcher under a timeout) unless `hangup_after` elapses and closes it.
async fn start_scripted_cdp(
    target_infos: Vec<Value>,
    events: Vec<Value>,
    hangup_after: Option<Duration>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let target_infos = target_infos.clone();
            let events = events.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                    return;
                };
                while let Some(Ok(Message::Text(t))) = ws.next().await {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    let Some(id) = v.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    match v.get("method").and_then(Value::as_str) {
                        Some("Target.getTargets") => {
                            let r = json!({"id": id, "result": {"targetInfos": target_infos}});
                            let _ = ws.send(Message::Text(r.to_string().into())).await;
                        }
                        Some("Target.setDiscoverTargets") => {
                            let r = json!({"id": id, "result": {}});
                            let _ = ws.send(Message::Text(r.to_string().into())).await;
                            for e in events.clone() {
                                let _ = ws.send(Message::Text(e.to_string().into())).await;
                            }
                            if let Some(d) = hangup_after {
                                tokio::time::sleep(d).await;
                                let _ = ws.close(None).await;
                                return;
                            }
                            // stay open: the caller's timeout parks the loop
                            std::future::pending::<()>().await;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    addr
}

fn page_target(id: &str, url: &str, title: &str, opener: Option<&str>) -> Value {
    json!({ "targetId": id, "type": "page", "url": url, "title": title, "openerId": opener.unwrap_or("") })
}

fn mk_store() -> (tempfile::TempDir, MudraStore) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = MudraStore::open(dir.path()).unwrap(); // borrow before the move
    (dir, store)
}

/// Collect injections and notifies from a session step. Closures below
/// capture the two fields separately (disjoint closure captures), so one
/// Recorder serves both callback slots without borrow conflicts.
#[derive(Default)]
struct Recorder {
    injected: Vec<String>,
    epochs: Vec<u64>,
}

// ================= never-ready retry ring =================

#[tokio::test]
async fn connect_ready_gives_up_after_the_retry_budget() {
    // Contract (the never-ready lesson): a port that never binds within
    // attempts*delay -> None, so the caller marks down and the main loop
    // stays free to retry later. Port 1: nothing listens.
    let got = connect_ready(1, 2, Duration::from_millis(30)).await;
    assert!(got.is_none(), "no endpoint must yield no connection");
}

#[tokio::test]
async fn connect_ready_succeeds_once_the_endpoint_appears() {
    // The retry ring exists for the spawn race: the debug port shows up
    // between attempts. Two listeners: the ws side is always alive (like
    // chromium, where /json/version and the ws share one port, but the
    // test splits them); the HTTP side binds late.
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = probe.local_addr().unwrap();
    drop(probe); // freed until the late re-bind: first attempts get refused

    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((sock, _)) = ws_listener.accept().await {
            tokio::spawn(async move {
                // complete the handshake, then idle (never answer commands —
                // this test only exercises connection establishment)
                if let Ok(ws) = tokio_tungstenite::accept_async(sock).await {
                    let _ = ws;
                    std::future::pending::<()>().await;
                }
            });
        }
    });

    let late = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let l = TcpListener::bind(http_addr).await.expect("late rebind");
        while let Ok((mut sock, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = json!({"webSocketDebuggerUrl": format!("ws://{ws_addr}/")}).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let conn = connect_ready(http_addr.port(), 8, Duration::from_millis(50))
        .await
        .expect("a later attempt finds the late endpoint");
    drop(conn);
    late.abort();
}

// ================= filtering =================

#[test]
fn page_infos_drops_non_page_targets() {
    // Contract: workers/iframes never enter the pages table.
    let arr = json!([
        page_target("T1", "https://a.test", "A", None),
        {"targetId": "W1", "type": "service_worker", "url": "chrome-extension://x"},
        {"targetId": "F1", "type": "iframe", "url": "about:blank"}
    ]);
    let pages = page_infos(&arr);
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].target_id, "T1");
}

// ================= baseline =================

#[tokio::test]
async fn baseline_sync_injects_pages_and_notifies_epoch_once() {
    // Contract: getTargets first (baseline), inject per page, one epoch
    // notify for the whole batch; openerId backfills through the batch map.
    let (_d, mut store) = mk_store();
    let inst = store
        .launch_started(None, "work", 9210, 4242, None, None)
        .unwrap();
    let addr = start_scripted_cdp(
        vec![
            page_target("T1", "https://a.test", "A", None),
            page_target("T2", "https://b.test", "B", Some("T1")),
        ],
        vec![],
        None,
    )
    .await;
    let conn = mudrad::cdp::CdpConn::connect(&format!("ws://{addr}/"))
        .await
        .unwrap();

    let mut session = WatchSession::new(inst.id, addr.port(), "work");
    let infos: Vec<TargetInfo> = session.start(&conn).await.expect("baseline snapshot");
    assert!(session.ready(), "discovery armed");
    let mut rec = Recorder::default();
    let epoch = session
        .apply_baseline(
            &mut store,
            &infos,
            &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
            &mut |e: u64| rec.epochs.push(e),
        )
        .unwrap();

    assert_eq!(epoch, Some(1), "batch = one epoch bump");
    assert_eq!(rec.injected, vec!["T1", "T2"]); // baseline injects every page
    assert_eq!(store.pages_of_instance(inst.id, false).unwrap().len(), 2);
    let (_, t2) = store.page_by_target("T2").unwrap().unwrap();
    let (t1k, _) = store.page_by_target("T1").unwrap().unwrap();
    assert_eq!(t2.parent_id, t1k.id); // openerId resolved batch-locally
}

#[tokio::test]
async fn events_drive_the_store_through_the_daemon_step_shape() {
    // Contract: created (page) -> inject + sync + notify; infoChanged ->
    // sync only (no re-inject); non-page -> Ignored; destroyed ->
    // close_target + notify. Driven exactly as the daemon task does it.
    let (_d, mut store) = mk_store();
    let inst = store
        .launch_started(None, "work", 9211, 4242, None, None)
        .unwrap();
    let events = vec![
        json!({"method": "Target.targetCreated", "params": {"targetInfo": page_target("T2", "https://c.test", "C", None)}}),
        json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "W9", "type": "service_worker", "url": "chrome-extension://x"}}}),
        json!({"method": "Target.targetInfoChanged", "params": {"targetInfo": page_target("T1", "https://a.test/next", "A new", None)}}),
        json!({"method": "Target.targetDestroyed", "params": {"targetId": "T2"}}),
    ];
    let addr = start_scripted_cdp(
        vec![page_target("T1", "https://a.test", "A", None)],
        events.clone(),
        None,
    )
    .await;
    let conn = mudrad::cdp::CdpConn::connect(&format!("ws://{addr}/"))
        .await
        .unwrap();

    let mut session = WatchSession::new(inst.id, addr.port(), "work");
    let infos = session.start(&conn).await.expect("baseline");
    let mut rec = Recorder::default();
    session
        .apply_baseline(
            &mut store,
            &infos,
            &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
            &mut |e: u64| rec.epochs.push(e),
        )
        .unwrap();

    // drain the scripted events as the daemon loop does: await OUTSIDE
    // the store, step INSIDE it
    for _ in 0..events.len() {
        let ev = tokio::time::timeout(Duration::from_secs(5), conn.next_event())
            .await
            .expect("event arrives")
            .expect("stream open");
        session
            .on_event(
                &mut store,
                &ev,
                &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
                &mut |e: u64| rec.epochs.push(e),
            )
            .unwrap();
    }

    assert_eq!(rec.injected, vec!["T1", "T2"]); // worker skipped, changed not re-injected
    let (_, t1) = store.page_by_target("T1").unwrap().expect("changed row");
    assert_eq!(t1.url, "https://a.test/next"); // infoChanged refreshed
    assert!(store.page_by_target("T2").unwrap().is_none()); // destroyed -> out of live view
    assert!(
        store
            .pages_of_instance(inst.id, true)
            .unwrap()
            .iter()
            .any(|(_, p)| p.target_id == "T2" && p.closed_at != 0)
    ); // still in history
    // epochs: baseline, T2 create, T1 change, T2 destroy — consecutive
    assert_eq!(rec.epochs.len(), 4, "{:?}", rec.epochs);
    assert!(rec.epochs.windows(2).all(|w| w[1] == w[0] + 1));

    // a non-lifecycle event reports Ignored
    let step = session
        .on_event(
            &mut store,
            &json!({"method": "Storage.watcher.updated"}),
            &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
            &mut |e: u64| rec.epochs.push(e),
        )
        .unwrap();
    assert!(matches!(step, mudrad::watch::Step::Ignored));
}

// ================= parent links for mudrad-spawned windows =================

#[tokio::test]
async fn open_hand_off_links_the_new_window_to_the_page_that_asked() {
    // A window mudrad spawns has no CDP openerId, so the only way the page
    // tree learns its parent is /open's hand-off (port + url + parent id).
    // A hand-off that does not match (wrong url) must leave the row flat
    // rather than guess — a wrong parent is worse than no nesting.
    let (_d, mut store) = mk_store();
    let inst = store
        .launch_started(None, "work", 9211, 4242, None, None)
        .unwrap();
    let addr = start_scripted_cdp(
        vec![page_target("T1", "https://a.test", "A", None)],
        vec![
            json!({"method": "Target.targetCreated", "params": {"targetInfo": page_target("T2", "https://b.test", "B", None)}}),
            json!({"method": "Target.targetCreated", "params": {"targetInfo": page_target("T3", "https://c.test", "C", None)}}),
        ],
        None,
    )
    .await;
    let conn = mudrad::cdp::CdpConn::connect(&format!("ws://{addr}/"))
        .await
        .unwrap();

    let mut session = WatchSession::new(inst.id, addr.port(), "work");
    let infos = session.start(&conn).await.expect("baseline");
    let mut rec = Recorder::default();
    session
        .apply_baseline(
            &mut store,
            &infos,
            &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
            &mut |e: u64| rec.epochs.push(e),
        )
        .unwrap();
    let (parent, _) = store.page_by_target("T1").unwrap().expect("parent row");

    let queue = std::sync::Arc::new(std::sync::Mutex::new(vec![
        mudrad::watch::PendingParent {
            port: addr.port(),
            url: "https://b.test".into(),
            parent: parent.id,
            ts: mudrad::watch::now_ms(),
        },
        // stale (past the ttl): must never be claimed
        mudrad::watch::PendingParent {
            port: addr.port(),
            url: "https://c.test".into(),
            parent: parent.id,
            ts: mudrad::watch::now_ms() - 60_000,
        },
    ]));
    session.pending = Some(std::sync::Arc::clone(&queue));

    for _ in 0..2 {
        let ev = tokio::time::timeout(Duration::from_secs(5), conn.next_event())
            .await
            .expect("event arrives")
            .expect("stream open");
        session
            .on_event(
                &mut store,
                &ev,
                &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
                &mut |e: u64| rec.epochs.push(e),
            )
            .unwrap();
    }

    let (_, b) = store.page_by_target("T2").unwrap().expect("child row");
    assert_eq!(
        b.parent_id, parent.id,
        "the hand-off lands as the parent link"
    );
    let (_, c) = store.page_by_target("T3").unwrap().expect("stale row");
    assert_eq!(c.parent_id, 0, "a stale hand-off must not be claimed");
    assert!(queue.lock().unwrap().is_empty(), "stale entries are pruned");
}

// ================= teardown =================

#[tokio::test]
async fn disconnect_marks_down_and_notifies_teardown() {
    // Contract (the recv-exception -> finally teardown path): when the
    // event stream ends, the daemon calls teardown: instance down, every
    // open page closed, final epoch notified. The mock hangs up on schedule.
    let (_d, mut store) = mk_store();
    let inst = store
        .launch_started(None, "work", 9212, 4242, None, None)
        .unwrap();
    let addr = start_scripted_cdp(
        vec![page_target("T1", "https://a.test", "A", None)],
        vec![],
        Some(Duration::from_millis(120)), // mock hangs up after discovery
    )
    .await;
    let conn = mudrad::cdp::CdpConn::connect(&format!("ws://{addr}/"))
        .await
        .unwrap();

    let mut session = WatchSession::new(inst.id, addr.port(), "work");
    let infos = session.start(&conn).await.expect("baseline");
    let mut rec = Recorder::default();
    session
        .apply_baseline(
            &mut store,
            &infos,
            &mut |_p: u16, t: &str, _c: &str| rec.injected.push(t.to_string()),
            &mut |e: u64| rec.epochs.push(e),
        )
        .unwrap();

    // the daemon event loop: ends when next_event returns None
    while let Some(_ev) = tokio::time::timeout(Duration::from_secs(5), conn.next_event())
        .await
        .unwrap()
    {
        // no scripted events; only the hangup matters
    }
    WatchSession::teardown(&mut store, inst.id, &mut |e: u64| rec.epochs.push(e)).unwrap();

    let (_, inst_row) = store.instance_for_context("work").unwrap().unwrap();
    assert_eq!(inst_row.running, 0, "disconnect marks the instance down");
    assert!(
        store
            .pages_of_instance(inst.id, false)
            .unwrap()
            .iter()
            .all(|(_, p)| p.closed_at != 0)
    );
    assert_eq!(rec.injected, vec!["T1"]);
    assert_eq!(rec.epochs.len(), 2, "{:?}", rec.epochs); // baseline + teardown
    assert_eq!(store.epoch().unwrap(), *rec.epochs.last().unwrap());
}

#[tokio::test]
async fn command_failure_before_baseline_means_teardown_and_stop() {
    // Contract (the never-ready variant after connect): the endpoint dies
    // between handshake and baseline. A ws that completes the handshake
    // then drops: start() fails -> the daemon tears down and never
    // touches the pages table.
    let (_d, mut store) = mk_store();
    let inst = store
        .launch_started(None, "work", 9213, 4242, None, None)
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(ws) = tokio_tungstenite::accept_async(sock).await {
                    drop(ws); // handshake, then hang up: every command fails
                }
            });
        }
    });
    let conn = mudrad::cdp::CdpConn::connect(&format!("ws://{addr}/"))
        .await
        .unwrap();

    let mut session = WatchSession::new(inst.id, addr.port(), "work");
    let start = tokio::time::timeout(Duration::from_secs(15), session.start(&conn))
        .await
        .expect("call fails fast (reader drops waiters), not a hung timeout");
    assert!(start.is_err(), "dead baseline must not yield a snapshot");
    assert!(!session.ready());
    let mut rec = Recorder::default();
    WatchSession::teardown(&mut store, inst.id, &mut |e: u64| rec.epochs.push(e)).unwrap();

    let (_, inst_row) = store.instance_for_context("work").unwrap().unwrap();
    assert_eq!(inst_row.running, 0);
    assert!(rec.injected.is_empty());
    assert_eq!(rec.epochs.len(), 1); // teardown epoch only
    assert!(store.pages_of_instance(inst.id, true).unwrap().is_empty());
}

#[test]
fn now_ms_is_wall_clock_millis() {
    // Contract: the daemon's clock feed — millis since epoch, sane bound.
    let ms = now_ms();
    assert!(ms > 1_700_000_000_000, "after 2023: {ms}");
}
