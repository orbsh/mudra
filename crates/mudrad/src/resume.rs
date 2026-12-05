//! Boot-time session resume.
//!
//! Chromium children carry PDEATHSIG and die with mudrad, so every daemon
//! restart (the update path) leaves the pages table saying "open" with no
//! target behind it. The table is already the session record: on start we take
//! the open rows, stamp them closed — the previous process's windows are gone —
//! and reopen each url through the normal `/open` path, grouped by context and
//! in the order the pages were last opened.
//!
//! Reopening revives the same page ids (`upsert_target` branch (b): a new
//! target with a closed row's url takes that row over), so tags, parents and
//! positions survive the restart. Closed rows stay closed: that is history,
//! not session.
//!
//! Grouping matters: the first page of a context spawns the instance (CDP
//! port and all), and the rest only join once that port answers.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::daemon::{Daemon, run_verb};

/// One page that was open when the last process died, before grouping.
struct Open {
    ctx: String,
    url: String,
    opened_at: u64,
    id: u64,
}

pub async fn run(d: Arc<Daemon>) {
    // the same exclusions the watcher uses: a settings/extension window the
    // last process left open is not part of the session to restore
    let hide = crate::pages::exclusions_from(&d.config_default);
    let groups = match take_session(&d, &hide).await {
        Ok(g) => g,
        Err(e) => {
            eprintln!("[mudrad] resume: {e}");
            return;
        }
    };
    for (ctx, urls) in groups {
        for (i, url) in urls.iter().enumerate() {
            // the instance exists after the first open; a join launched before
            // its devtools port answers races the profile's singleton
            if i > 0 {
                wait_ready(&d, &ctx).await;
            }
            if let Err(e) = run_verb(&d, "/open", json!({ "url": url, "ctx": ctx })).await {
                eprintln!("[mudrad] resume {ctx}: {url}: {e}");
            }
        }
    }
}

/// Read the open set, stamp it closed, and hand back the urls per context.
/// Closing first is what lets the new targets revive these very rows instead
/// of appending duplicates (upsert matches target id first, then a closed row
/// of the same instance + url).
async fn take_session(
    d: &Arc<Daemon>,
    hide: &[String],
) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut store = d.store.lock().await;
    let open = close_open(&mut store, crate::watch::now_ms(), hide)?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    store.persist().map_err(|e| e.to_string())?;
    d.publish_epoch(store.epoch().map_err(|e| e.to_string())?);
    drop(store);
    Ok(group(open))
}

/// The store half of the resume: every row the last process left open is
/// stamped closed (the windows died with it) and listed for reopening.
fn close_open(
    store: &mut mudra_store::MudraStore,
    ts: u64,
    hide: &[String],
) -> Result<Vec<Open>, String> {
    let mut open: Vec<Open> = Vec::new();
    let instances = mudra_store::all_keys(&store.instances).map_err(|e| e.to_string())?;
    for ik in instances {
        let Some(inst) = store.instances.get_row(&ik).map_err(|e| e.to_string())? else {
            continue;
        };
        for (pk, p) in store
            .pages_of_instance(ik.id, false)
            .map_err(|e| e.to_string())?
        {
            if p.closed_at != 0 || p.url.is_empty() {
                continue;
            }
            // hidden rows (settings, extension UIs) are closed and dropped:
            // restoring them would pop a window nobody asked for
            if !crate::pages::hidden_in(hide, &p.url) {
                open.push(Open {
                    ctx: inst.profile.clone(),
                    url: p.url.clone(),
                    opened_at: p.opened_at,
                    id: pk.id,
                });
            }
            // the close event is true: these windows are already gone
            let _ = store.close_page(&pk, ts);
        }
    }
    Ok(open)
}

/// Group by context, first-seen context first, pages in the order they were
/// opened (oldest first: reopening in that order rebuilds the same window
/// stacking). Contexts with an empty profile are dropped — there is nothing
/// to reopen them into.
fn group(mut open: Vec<Open>) -> Vec<(String, Vec<String>)> {
    open.sort_by_key(|p| (p.opened_at, p.id));
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for p in open {
        if p.ctx.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|(c, _)| *c == p.ctx) {
            Some((_, urls)) => urls.push(p.url),
            None => groups.push((p.ctx, vec![p.url])),
        }
    }
    groups
}

/// Poll until the context's devtools port answers, or give up after ~15s so a
/// broken context cannot stall the rest of the session.
async fn wait_ready(d: &Arc<Daemon>, ctx: &str) {
    for _ in 0..100 {
        let port = {
            let store = d.store.lock().await;
            store
                .instance_for_context(ctx)
                .ok()
                .flatten()
                .map(|(_, i)| i.port as u16)
        };
        if let Some(port) = port
            && port != 0
            && crate::runtime::devtools_json(port, "/json/version").is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    eprintln!("[mudrad] resume: {ctx} never answered on its devtools port");
}

#[cfg(test)]
mod tests {
    use super::{Open, close_open, group};
    use mudra_store::{MudraStore, TargetInfo};

    fn open(ctx: &str, url: &str, opened_at: u64, id: u64) -> Open {
        Open {
            ctx: ctx.into(),
            url: url.into(),
            opened_at,
            id,
        }
    }

    fn target(id: &str, url: &str) -> TargetInfo {
        TargetInfo {
            target_id: id.into(),
            url: url.into(),
            title: String::new(),
            opener_id: String::new(),
        }
    }

    fn hide() -> Vec<String> {
        crate::pages::BUILTINS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    #[test]
    fn open_rows_are_closed_and_listed_while_closed_ones_stay_history() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = MudraStore::open(dir.path()).unwrap();
        let ik = store
            .launch_started(None, "work", 9301, 999_999, None, None)
            .unwrap();
        store
            .sync_targets(
                ik.id,
                &[target("t1", "https://a"), target("t2", "https://b")],
                1_000,
                false,
            )
            .unwrap();
        // b was closed by the operator before the restart: history, not session
        let (pk, _) = store.page_by_target("t2").unwrap().unwrap();
        store.close_page(&pk, 1_500).unwrap();

        let session = group(close_open(&mut store, 2_000, &hide()).unwrap());
        assert_eq!(
            session,
            vec![("work".to_string(), vec!["https://a".to_string()])]
        );
        // and the stamp is on disk state, not just the returned list
        assert!(
            store
                .pages_of_instance(ik.id, true)
                .unwrap()
                .iter()
                .all(|(_, p)| p.closed_at != 0)
        );
        assert!(
            close_open(&mut store, 3_000, &hide()).unwrap().is_empty(),
            "a second boot has nothing to do"
        );
    }

    #[test]
    fn groups_keep_context_order_and_reopen_in_opening_order() {
        let g = group(vec![
            open("work", "https://b", 20, 2),
            open("home", "https://a", 10, 1),
            open("work", "https://c", 30, 3),
        ]);
        assert_eq!(
            g,
            vec![
                ("home".to_string(), vec!["https://a".to_string()]),
                (
                    "work".to_string(),
                    vec!["https://b".to_string(), "https://c".to_string()]
                ),
            ]
        );
    }

    #[test]
    fn a_settings_window_is_closed_but_never_reopened() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = MudraStore::open(dir.path()).unwrap();
        let ik = store
            .launch_started(None, "work", 9302, 999_999, None, None)
            .unwrap();
        store
            .sync_targets(
                ik.id,
                &[
                    target("t1", "https://a"),
                    target("t2", "chrome://settings/"),
                ],
                1_000,
                false,
            )
            .unwrap();

        let session = group(close_open(&mut store, 2_000, &hide()).unwrap());
        assert_eq!(
            session,
            vec![("work".to_string(), vec!["https://a".to_string()])]
        );
        assert!(
            store
                .pages_of_instance(ik.id, true)
                .unwrap()
                .iter()
                .all(|(_, p)| p.closed_at != 0),
            "the settings row is closed too"
        );
    }

    #[test]
    fn an_unknown_profile_is_dropped_not_guessed() {
        let g = group(vec![
            open("", "https://lost", 1, 1),
            open("home", "https://a", 2, 2),
        ]);
        assert_eq!(g, vec![("home".to_string(), vec!["https://a".to_string()])]);
    }
}
