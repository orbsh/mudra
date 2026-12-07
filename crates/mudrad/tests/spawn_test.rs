//! spawn tests — the blood-lesson port from the Python tree, each test
//! demonstrating one lifecycle contract (PLAN §11 R1 deliverable).
//! Real processes and real files; no mocks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use mudrad::spawn::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Contract: "in use" is the question a cache clear must ask first. Deleting a
/// profile's extension caches under a live browser evicts the service worker's
/// script and kills it for the life of that process, so the live case must be
/// distinguishable from the stale one before anything is removed.
#[test]
fn a_live_browser_makes_the_profile_in_use() {
    let dir = std::env::temp_dir().join(format!("mudra-inuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // absent lock: nobody holds it (fresh profile, safe to clear)
    assert!(!profile_in_use(&dir));
    // live pid: this test process
    std::os::unix::fs::symlink(
        format!("testhost-{}", std::process::id()),
        dir.join("SingletonLock"),
    )
    .unwrap();
    assert!(
        profile_in_use(&dir),
        "a live pid means the browser holds the profile"
    );
    // dead pid: the lock is stale, the profile is free
    std::fs::remove_file(dir.join("SingletonLock")).unwrap();
    std::os::unix::fs::symlink(format!("testhost-{}", u32::MAX), dir.join("SingletonLock"))
        .unwrap();
    assert!(!profile_in_use(&dir), "a dead pid is stale, not in use");
    let _ = std::fs::remove_dir_all(&dir);
}

// ================= zombie liveness (the /proc lesson) =================

#[test]
fn zombie_pid_is_dead() {
    // Contract: an exited-but-unreaped child answers kill(pid,0) and
    // /proc — but it is DEAD. The Python bug: /open joined instances
    // whose pid had become a zombie. Unreaped here via mem::forget, so
    // the child parks in Z state.
    let child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit"])
        .spawn()
        .unwrap();
    let pid = child.id();
    std::mem::forget(child); // never wait() -> the exit becomes a zombie

    for _ in 0..100 {
        if let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat"))
            && stat.windows(3).any(|w| w == b") Z")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!pid_alive(pid), "zombie pid must count as dead");
}

#[test]
#[allow(unsafe_code)] // test cleanup: signal the sh babysitter directly
fn comm_containing_parens_does_not_shift_the_state_field() {
    // Contract: parse from the LAST ')' — comm is `basename(1)` of the
    // executable and may itself contain ')' (Python split at the first,
    // working only by accident). A binary literally named `z)ombie)`
    // proves the robust parse: zombie -> dead, never misread.
    //
    // Shape: an sh child backgrounds the named binary (exits instantly)
    // and then sleeps without reaping -> stable zombie whose parent is
    // sh, not the test process (the Rust runtime's SIGCHLD reaper can
    // never race us, and no raw fork inside a threaded test binary).
    let dir = std::env::temp_dir().join(format!("mudra-spawn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("z)ombie)");
    std::fs::copy("/bin/sh", &exe).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let report = dir.join("pid");

    let script = format!(
        "'{exe}' -c 'exit 0' & echo $! > '{report}'; sleep 60",
        exe = exe.display(),
        report = report.display(),
    );
    let mut sh = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .spawn()
        .expect("spawn sh");

    let zpid = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Ok(s) = std::fs::read_to_string(&report) {
                let t = s.trim();
                if !t.is_empty() {
                    break t.parse::<u32>().expect("pid reported");
                }
            }
            assert!(
                deadline.elapsed() < std::time::Duration::from_secs(5),
                "sh never reported the child pid"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };

    // $! is reported when BACKGROUNDED, not when exited: poll until the
    // named child finishes and parks in Z (sh never waits, so the zombie
    // persists once formed).
    let stat = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let s = std::fs::read(format!("/proc/{zpid}/stat")).unwrap_or_default();
            if s.windows(3).any(|w| w == b") Z") {
                break s;
            }
            assert!(
                deadline.elapsed() < std::time::Duration::from_secs(3),
                "test setup: the named child must sit in Z (comm has a paren)"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(
            stat.windows(3).any(|w| w == b") Z"),
            "test setup: the named child must sit in Z (comm has a paren)"
        );
        assert!(
            !pid_alive(zpid),
            "paren-containing comm must not fool the parser"
        );
    }));

    // cleanup: kill sh; the zombie reparents to init and gets reaped
    unsafe {
        libc::kill(sh.id() as libc::pid_t, libc::SIGKILL);
        let _ = sh.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);
    outcome.unwrap_or_else(|e| std::panic::resume_unwind(e));
}

#[test]
fn own_pid_is_alive_and_missing_pid_is_dead() {
    assert!(pid_alive(std::process::id()));
    // pid 0 is never a real instance pid; an absurdly high pid is absent
    assert!(!pid_alive(0));
    assert!(!pid_alive(u32::MAX));
}

// ================= SingletonLock (the silent handoff lesson) =================

#[test]
fn stale_singleton_lock_is_reported_but_live_one_is_not() {
    // Contract: a profile whose SingletonLock points at a dead pid must
    // be surfaced BEFORE launching — launching into it is the silent
    // handoff + instant exit the Python tree hit.
    let dir = std::env::temp_dir().join(format!("mudra-lock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // dead pid: nothing owns pid u32::MAX
    std::os::unix::fs::symlink(format!("testhost-{}", u32::MAX), dir.join("SingletonLock"))
        .unwrap();
    assert_eq!(stale_singleton_lock(&dir), Some(u32::MAX));

    // live pid: this process itself
    std::fs::remove_file(dir.join("SingletonLock")).unwrap();
    std::os::unix::fs::symlink(
        format!("testhost-{}", std::process::id()),
        dir.join("SingletonLock"),
    )
    .unwrap();
    assert_eq!(stale_singleton_lock(&dir), None);

    // absent lock: nothing to report
    std::fs::remove_file(dir.join("SingletonLock")).unwrap();
    assert_eq!(stale_singleton_lock(&dir), None);
    let _ = std::fs::remove_dir_all(&dir);
}

// ================= extension cache points (dev_mode lesson) =================

#[test]
fn clear_extension_caches_removes_every_measured_point() {
    // Contract: dev_mode clears exactly the measured cache points; bumping the
    // manifest version is not enough (chromium serves old SW/content code from
    // them). The worker's registration lives in `Service Worker/Database` and
    // is the one that matters most: a registration chromium no longer accepts
    // keeps `sendMessage` answering "Receiving end does not exist" for the life
    // of the profile, and no amount of ScriptCache wiping fixes it.
    let dir = std::env::temp_dir().join(format!("mudra-cache-{}", std::process::id()));
    for sub in EXTENSION_CACHE_POINTS {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(dir.join(sub).join("blob"), b"cached").unwrap();
    }
    assert_eq!(
        EXTENSION_CACHE_POINTS.len(),
        EXTENSION_CACHE_POINTS
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        "no duplicates in the list"
    );
    assert!(
        EXTENSION_CACHE_POINTS.contains(&"Default/Service Worker/Database"),
        "the registration counts"
    );

    let cleared = clear_extension_caches(&dir);
    assert_eq!(cleared, 6);
    for sub in EXTENSION_CACHE_POINTS {
        assert!(!dir.join(sub).exists(), "{sub} must be gone");
    }

    // missing dirs are a no-op (not an error)
    assert_eq!(clear_extension_caches(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clear_extension_script_caches_spares_the_http_cache() {
    // Contract: the console panel is a detached window that outlives daemon
    // restarts, so every panel spawn re-reads the extension sources — but only
    // the script caches. Wiping the HTTP cache would make the panel refetch
    // what it already has.
    let dir = std::env::temp_dir().join(format!("mudra-script-cache-{}", std::process::id()));
    for sub in EXTENSION_CACHE_POINTS {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(dir.join(sub).join("blob"), b"cached").unwrap();
    }

    assert_eq!(clear_extension_script_caches(&dir), 5);
    assert!(
        !dir.join("Default/Service Worker/Database").exists(),
        "the registration goes with the scripts"
    );
    for sub in EXTENSION_SCRIPT_CACHE_POINTS {
        assert!(!dir.join(sub).exists(), "{sub} must be gone");
    }
    assert!(dir.join("Default/Cache").exists(), "the HTTP cache stays");

    let _ = std::fs::remove_dir_all(&dir);
}

// ================= session env (WAYLAND lesson) =================

#[test]
fn session_env_gaps_are_listed_before_launch() {
    // Contract: the missing-vars diagnostic is a pure lookup — the
    // zombie-on-launch failure needs the gap surfaced first, not a
    // post-mortem. (Production callers pass std::env::var.)
    let full = |k: &str| (k != "NOPE").then(|| format!("<{k}>"));
    assert!(session_env_missing(full).is_empty());

    let gaps = session_env_missing(|k| {
        (k != "WAYLAND_DISPLAY" && k != "DBUS_SESSION_BUS_ADDRESS").then(|| "x".into())
    });
    assert_eq!(gaps, ["WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"]);

    // the real environment on a desktop session may legitimately vary,
    // but the four names are the fixed set
    assert_eq!(SESSION_ENV.len(), 4);
}

// ================= url / port helpers =================

#[test]
fn normalize_url_adds_https_only_when_scheme_missing() {
    assert_eq!(normalize_url("example.com"), "https://example.com");
    assert_eq!(
        normalize_url("http://10.0.0.1:8080"),
        "http://10.0.0.1:8080"
    );
    assert_eq!(normalize_url("https://a.test/x"), "https://a.test/x");
}

#[test]
fn normalize_url_expands_a_single_label_host_to_com() {
    // An address-bar word is a domain, not a dead host: `:open bing` used to
    // open https://bing and record that junk row in history.
    assert_eq!(normalize_url("bing"), "https://bing.com");
    assert_eq!(normalize_url("bing/"), "https://bing.com/");
    assert_eq!(normalize_url("bing?q=1"), "https://bing.com?q=1");
    assert_eq!(normalize_url("bing#top"), "https://bing.com#top");
    assert_eq!(normalize_url("Bing"), "https://Bing.com");
    // ...and these are already literal addresses, never expanded
    assert_eq!(
        normalize_url("news.ycombinator.com"),
        "https://news.ycombinator.com"
    );
    assert_eq!(normalize_url("localhost"), "https://localhost");
    assert_eq!(normalize_url("localhost:3000"), "https://localhost:3000");
    assert_eq!(normalize_url("u@host"), "https://u@host");
    assert_eq!(normalize_url("192.168.0.1"), "https://192.168.0.1");
}

#[test]
fn free_port_probes_by_bind_and_errors_on_an_exhausted_span() {
    // Contract (prototype TOCTOU accepted, same as the Python probe-by-
    // bind): a port is returned because binding it just succeeded.
    // The deterministic assertion is the EXHAUSTION path: occupy a port
    // via bind(0) (kernel-assigned, so no other test can collide into a
    // fixed range), then ask free_port for a span that can only pick
    // that one occupied port — it must Err, never hand back a bound port.
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    assert!(
        free_port(port, 1).is_err(),
        "the only candidate is occupied: exhaustion is an error"
    );
    // the next port is almost certainly free; the call either finds it
    // or errors if the box happens to be crowded — both are honest,
    // so no assertion on the success VALUE, only on the Err shape above.
    drop(occupied);
}

// ================= command assembly =================

fn args_of(cmd: &std::process::Command) -> Vec<String> {
    cmd.get_args()
        .map(|a| a.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn new_instance_command_carries_debug_port_and_extension_defaults() {
    let profile = Path::new("/tmp/prof/work");
    let exts = vec!["/repo/frontend".to_string()];
    let cmd = build_command(
        "https://a.test",
        profile,
        Some(9201),
        Some("http://127.0.0.1:7890"),
        None, // None -> default extensions (the join path's recorded ext may be None too)
        &exts,
    );
    let args = args_of(&cmd);
    assert!(args.contains(&"--app=https://a.test".to_string()));
    assert!(args.contains(&"--user-data-dir=/tmp/prof/work".to_string()));
    assert!(args.iter().any(|a| a == "--remote-debugging-port=9201"));
    assert!(args.iter().any(|a| a == "--load-extension=/repo/frontend"));
    assert!(
        args.iter()
            .any(|a| a == "--proxy-server=http://127.0.0.1:7890")
    );
    // chrome:// pages get the keyboard mode too; the switch is what the
    // content script's "chrome://*/*" match pattern needs to be honoured.
    assert!(args.iter().any(|a| a == "--extensions-on-chrome-urls"));
    // …and the bad-flag infobar it earns is suppressed by --test-type: the
    // switch is honoured either way, but without this every window carries a
    // permanent "Stability and security will suffer" bar over the page.
    assert!(args.iter().any(|a| a == "--test-type"));
    // The translate bubble is browser UI, not page content: it can only be kept
    // out at launch. Asserting the flag here is the only automated check there
    // is — the bubble itself never touches the DOM.
    assert!(
        args.iter()
            .any(|a| a == "--disable-features=Translate,TranslateUI")
    );
    // (stderr policy is fixed inside build_command — std exposes no Stdio
    // query. It is inherited, so a chromium FATAL reaches the daemon's journal
    // instead of dying in a pipe with no reader.)
}

#[test]
fn join_command_omits_debug_port_and_explicit_empty_extensions_suppress_flag() {
    let cmd = build_command(
        "https://b.test",
        Path::new("/tmp/prof/inbox"),
        None,
        None,
        Some(&[]), // Some(empty): "no extensions", distinct from None=default
        &["/default/ext".to_string()],
    );
    let args = args_of(&cmd);
    assert!(
        !args
            .iter()
            .any(|a| a.starts_with("--remote-debugging-port"))
    );
    assert!(!args.iter().any(|a| a.starts_with("--load-extension")));
    assert!(!args.iter().any(|a| a.starts_with("--proxy-server")));
}

// ================= PDEATHSIG (the orphan lesson) =================

#[test]
#[allow(unsafe_code)] // test harness: bare fork to exercise parent-death signal
fn detached_child_dies_when_its_parent_thread_exits() {
    // Contract: spawn_detached arms PR_SET_PDEATHSIG(SIGTERM); a crashed
    // or restarted daemon leaves no chromium orphans holding profile
    // singletons. Test shape: fork a sub-parent that spawns `sleep 30`
    // through spawn_detached and reports the grandchild pid, then exits;
    // the grandchild must be gone shortly after.
    let report = std::env::temp_dir().join(format!("mudra-pdeath-{}", std::process::id()));
    let _ = std::fs::remove_file(&report);

    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // sub-parent: spawn detached, report, exit -> grandchild gets SIGTERM
        let mut cmd = std::process::Command::new("sleep"); // PATH lookup (NixOS: no /bin/sleep)
        cmd.arg("30");
        match spawn_detached(&mut cmd) {
            Ok(gp) => {
                let _ = std::fs::write(&report, gp.to_string());
                unsafe { libc::_exit(0) };
            }
            Err(e) => {
                let _ = std::fs::write(&report, format!("ERR {e}"));
                unsafe { libc::_exit(1) };
            }
        }
    }
    assert!(pid > 0, "fork failed");
    let mut status = 0;
    unsafe { libc::waitpid(pid, &mut status, 0) };

    let grand: u32 = std::fs::read_to_string(&report)
        .expect("report written")
        .trim()
        .parse()
        .expect("pid reported");
    let _ = std::fs::remove_file(&report);

    // poll up to 3s for the death signal to land
    for _ in 0..300 {
        if !pid_alive(grand) {
            return; // PDEATHSIG fired: the contract holds
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    unsafe { libc::kill(grand as libc::pid_t, libc::SIGKILL) }; // cleanup on failure
    panic!("detached child survived its parent: PDEATHSIG not armed");
}

// ================= cmdline identification (the panel is a singleton) =========

#[test]
fn cmdline_has_matches_a_substring_of_an_argv_entry() {
    // Contract: `cmdline_has` answers "does this process's cmdline contain
    // the needle". The panel is found by `panel-profile`, which only ever
    // appears INSIDE an argv entry (`--user-data-dir=…/panel-profile`) —
    // whole-arg equality matched nothing, so /panel focus never saw the
    // running console and Win+Q spawned a second one every time.
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "while :; do sleep 1; done"]);
    cmd.arg("--user-data-dir=/tmp/mudra-test/panel-profile");
    let mut child = cmd.spawn().unwrap();
    let pid = child.id() as u64;

    // /proc can lag a beat behind spawn on a cold cache; poll instead of
    // racing it (same reason pid_alive polls).
    let mut hit = false;
    for _ in 0..100 {
        if cmdline_has(pid, "panel-profile") {
            hit = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();

    assert!(hit, "substring of an argv entry must match");
    assert!(!cmdline_has(
        std::process::id() as u64,
        "panel-profile-not-ours"
    ));
    assert!(!cmdline_has(1, ""), "an empty needle is not a match");
}
