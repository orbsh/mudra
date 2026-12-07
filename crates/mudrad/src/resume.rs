//! Boot-time session resume: adopt what is alive, then restore what is not.
//!
//! A chromium child can outlive mudrad — the unit restarts and the window keeps
//! running — so the table cannot be trusted either way at boot. Two halves, in
//! this order:
//!
//! 1. **Adopt.** Every instance whose profile is still locked by a live browser
//!    (`spawn::live_instance`: SingletonLock → pid → `--remote-debugging-port`,
//!    confirmed by `/json/version`) is repaired to the OS's truth — pid, port,
//!    running — and its rows are left alone. The scheduler starts its watcher
//!    on the next tick and the baseline sync reopens whatever is on screen.
//! 2. **Resume the rest.** Instances that are really gone have their open rows
//!    stamped closed (their windows died with the old process) and their urls
//!    reopened through the normal `/open` path, grouped by context, in the order
//!    the pages were last opened.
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
    // The browser is the truth, not the table: a chromium child can outlive the
    // process that spawned it (the unit restarts, the window keeps running), so
    // adopt what is alive BEFORE deciding what died. Closing first and
    // reopening would spawn a second browser into a profile that is already in
    // use — the spawn dies (profile singleton), its row overwrites the live
    // one, and the real window's pages stay closed with nothing pointing at
    // them.
    let adopted = adopt_live(&d).await;
    let groups = match take_session(&d, &hide, &adopted).await {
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
/// Repair every instance row whose browser is still running, and report the ids
/// so the close-and-reopen half leaves their pages alone. The scheduler picks
/// them up on its next tick (it watches `running == 1` rows whose pid is alive),
/// and the watcher's baseline sync reopens whatever is on screen.
async fn adopt_live(d: &Arc<Daemon>) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut store = d.store.lock().await;
    let Ok(keys) = mudra_store::all_keys(&store.instances) else {
        return ids;
    };
    for k in keys {
        let Some(inst) = store.instances.get_row(&k).ok().flatten() else {
            continue;
        };
        if inst.profile.is_empty() {
            continue;
        }
        let Some((pid, port)) = crate::spawn::live_instance(&d.profiles_dir.join(&inst.profile))
        else {
            continue;
        };
        if inst.pid != pid || inst.port != port as u32 || inst.running != 1 {
            if let Err(e) =
                store.launch_started(Some(&k), &inst.profile, port as u32, pid, None, None)
            {
                eprintln!(
                    "[mudrad] resume: instance {} could not be adopted: {e}",
                    k.id
                );
                continue;
            }
            eprintln!(
                "[mudrad] resume: adopted instance {} ({}) on port {port}",
                k.id, inst.profile
            );
        }
        ids.push(k.id);
    }
    if !ids.is_empty() {
        let _ = store.persist();
        d.publish_store(&mut store);
    }
    ids
}

async fn take_session(
    d: &Arc<Daemon>,
    hide: &[String],
    adopt: &[u32],
) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut store = d.store.lock().await;
    let open = close_open(&mut store, crate::watch::now_ms(), hide, adopt)?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    store.persist().map_err(|e| e.to_string())?;
    d.publish_store(&mut store);
    drop(store);
    Ok(group(open))
}

/// The store half of the resume: every row the last process left open is
/// stamped closed (the windows died with it) and listed for reopening.
fn close_open(
    store: &mut mudra_store::MudraStore,
    ts: u64,
    hide: &[String],
    adopt: &[u32],
) -> Result<Vec<Open>, String> {
    let mut open: Vec<Open> = Vec::new();
    let instances = mudra_store::all_keys(&store.instances).map_err(|e| e.to_string())?;
    for ik in instances {
        // an adopted instance is still on screen: its rows are the session
        if adopt.contains(&ik.id) {
            continue;
        }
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

        let session = group(close_open(&mut store, 2_000, &hide(), &[]).unwrap());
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
            close_open(&mut store, 3_000, &hide(), &[])
                .unwrap()
                .is_empty(),
            "a second boot has nothing to do"
        );
    }

    #[test]
    fn an_adopted_instance_keeps_its_rows_open() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = MudraStore::open(dir.path()).unwrap();
        let live = store
            .launch_started(None, "inbox", 9200, 4242, None, None)
            .unwrap();
        store
            .sync_targets(live.id, &[target("t1", "https://a")], 1_000, false)
            .unwrap();
        let dead = store
            .launch_started(None, "work", 9201, 4343, None, None)
            .unwrap();
        store
            .sync_targets(dead.id, &[target("t2", "https://b")], 1_000, false)
            .unwrap();

        // the browser behind `live` is still running: adopt it, resume the rest
        let session = group(close_open(&mut store, 2_000, &hide(), &[live.id]).unwrap());
        assert_eq!(
            session,
            vec![("work".to_string(), vec!["https://b".to_string()])],
            "only the dead instance's urls are reopened"
        );
        assert_eq!(
            store
                .pages_of_instance(live.id, false)
                .unwrap()
                .iter()
                .filter(|(_, p)| p.closed_at == 0)
                .count(),
            1,
            "the adopted instance's page is still open"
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

        let session = group(close_open(&mut store, 2_000, &hide(), &[]).unwrap());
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
