//! chromium instance launching — the port of `mudralib/spawn.py` plus the
//! process-lifecycle helpers the daemon watchers need.
//!
//! Blood-lesson inventory carried from the Python tree (PLAN §11 R1
//! deliverable; each maps to a test in `tests/spawn_test.rs`):
//!
//! - zombie pid: liveness reads process state (see `os`: `/proc/<pid>/stat`),
//!   (space-containing) comm field — `kill(pid, 0)` succeeds for zombies
//!   and would make /open join a dead instance.
//! - SingletonLock: a stale lock pointing at a dead pid makes a new
//!   spawn hand off to the corpse and exit silently.
//! - extension caches: five separate chromium cache points keep serving
//!   old extension code after source edits; dev_mode clears them pre-spawn.
//! - WAYLAND env: a daemon started without the session env spawns
//!   chromium that dies instantly (into zombies, with stderr swallowed) —
//!   so the missing vars are surfaced before any launch.
//! - PDEATHSIG: chromium children die with mudrad (SIGTERM), so a crashed
//!   daemon never leaves orphans holding profile singletons.

use std::io;
use std::path::{Path, PathBuf};

/// The cache points chromium keeps for `--load-extension` source dirs
/// (measured in the Python tree: bumping manifest version is NOT enough).
pub const EXTENSION_CACHE_POINTS: [&str; 6] = [
    // The registration itself, not only its scripts. A registration left over
    // from an extension state chromium no longer accepts keeps `sendMessage`
    // answering "Could not establish connection. Receiving end does not exist."
    // for the whole life of the profile -- clearing ScriptCache alone cannot
    // bring the worker back (measured: the same profile works the moment this
    // directory is gone).
    "Default/Service Worker/Database",
    "Default/Service Worker/ScriptCache",
    "Default/Code Cache",
    "Default/Cache",
    "Default/Extension Scripts",
    "Default/Extension Rules",
];

/// Script caches only — no HTTP cache. These are the ones that can hand a
/// window the content script it loaded last time: chromium caches content
/// scripts per profile, so a window opened before the extension sources changed
/// keeps running the old code even after a reload.
pub const EXTENSION_SCRIPT_CACHE_POINTS: [&str; 5] = [
    "Default/Service Worker/Database",
    "Default/Service Worker/ScriptCache",
    "Default/Code Cache",
    "Default/Extension Scripts",
    "Default/Extension Rules",
];

// The desktop-session probe is the Linux backend's business (see `os.rs`);
// re-exported here because this is where callers and tests have always found it.
#[cfg(target_os = "linux")]
pub use crate::os::{SESSION_ENV, session_env_missing};

/// First bindable loopback port in `[start, start+span)`.
/// (The pkill self-match lesson has no Rust analogue: ports are probed by
/// bind, never by pattern-matching command lines.)
pub fn free_port(start: u16, span: u16) -> io::Result<u16> {
    for offset in 0..span {
        let port = start + offset;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err(io::Error::other("no free port in range"))
}

/// Add https:// when the scheme is missing (bare hosts/domains -> https;
/// http/IP keeps requiring an explicit scheme). A single-label host gains
/// `.com`: an address bar's "bing" means bing.com, not the dead host
/// `https://bing` that used to be opened (and recorded) as a visit.
pub fn normalize_url(url: &str) -> String {
    if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{}", expand_bare_host(url))
    }
}

/// `.com` for a one-label host, everything else untouched: dotted hosts and
/// IPs, a port, userinfo and `localhost` are already addresses the user can
/// mean literally. The host is whatever precedes the first `/`, `?` or `#`
/// (an address-bar input may carry a path).
fn expand_bare_host(input: &str) -> String {
    let head_len = input.find(['/', '?', '#']).unwrap_or(input.len());
    let (head, tail) = input.split_at(head_len);
    let bare = !head.is_empty()
        && !head.contains('.')
        && !head.contains('@')
        && !head.contains(':')
        && !head.eq_ignore_ascii_case("localhost");
    if bare {
        format!("{head}.com{tail}")
    } else {
        input.to_string()
    }
}

/// Liveness through the OS seam: a zombie (exited, unreaped child of mudrad)
/// counts as dead — its pid still answers `kill(pid, 0)`, the instance does not.
/// An OS that cannot tell (`None`) reads as gone, the conservative answer for a
/// lock file.
pub fn pid_alive(pid: u32) -> bool {
    crate::os::platform().pid_alive(pid).unwrap_or(false)
}

/// The dead pid behind a profile's `SingletonLock`, if any. The link
/// target is `hostname-pid`; mudrad may only launch into a profile whose
/// lock is absent or stale-cleared.
pub fn stale_singleton_lock(profile_dir: &Path) -> Option<u32> {
    singleton_pid(profile_dir).filter(|pid| !pid_alive(*pid))
}

/// The pid named by a profile's `SingletonLock`, live or not.
fn singleton_pid(profile_dir: &Path) -> Option<u32> {
    let link = profile_dir.join("SingletonLock");
    let target = std::fs::read_link(&link).ok()?;
    let name = target.file_name()?.to_str()?;
    name.rsplit('-').next()?.parse().ok()
}

/// The pid holding `profile_dir`, if that process is still alive.
///
/// Chromium's own lock is the only honest answer to "is this profile open?": a
/// store row can be stale, a pid can be reused, but the link the browser itself
/// wrote names the process that owns the directory. Zombies read as dead
/// (`pid_alive`), because an exited child answers `kill(pid, 0)` too.
pub fn profile_owner(profile_dir: &Path) -> Option<u32> {
    singleton_pid(profile_dir).filter(|pid| pid_alive(*pid))
}

/// The live browser on `profile_dir` and the devtools port it is serving.
///
/// This is the OS truth a daemon restart needs: the child can outlive the
/// process that spawned it (a systemd unit restarts, the browser keeps running),
/// and from then on the store row says one thing while the machine says another.
/// Adopting is only safe with both halves — the owning pid and a port that
/// actually answers `/json/version`.
pub fn live_instance(profile_dir: &Path) -> Option<(u32, u16)> {
    let pid = profile_owner(profile_dir)?;
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let port = port_from_cmdline(&cmdline)?;
    if crate::runtime::devtools_json(port, "/json/version").is_err() {
        return None;
    }
    Some((pid, port))
}

/// `--remote-debugging-port=N` out of a NUL-separated argv, if the process
/// carries one. Split out because argv parsing is the one part of adoption that
/// can be tested without a browser.
pub fn port_from_cmdline(cmdline: &[u8]) -> Option<u16> {
    const FLAG: &[u8] = b"--remote-debugging-port=";
    // BOTH separators. A process that is merely starting keeps the NUL-separated
    // argv it was exec'd with, but chromium rewrites its own title once it is up
    // — and the rewritten argv comes back as ONE space-separated string. Splitting
    // on NUL alone therefore finds nothing on a browser that is actually running,
    // which is exactly the case this is asked about (adoption after a daemon
    // restart, and `collect` looking for the context's live browser).
    cmdline
        .split(|b| *b == 0 || *b == b' ')
        .find_map(|arg| arg.strip_prefix(FLAG))
        .and_then(|n| std::str::from_utf8(n).ok())
        .and_then(|n| n.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
}

/// Is a browser process holding this profile right now?
///
/// Load-bearing before any cache clear: deleting `Default/Service Worker/…`
/// under a LIVE browser is not a refresh, it is a kill. The running service
/// worker loses the script it would need to restart, and from that moment every
/// extension message fails with `Receiving end does not exist` — permanently,
/// for the life of that process. Reproduced: a worker answers fine, the five
/// cache points are removed underneath it, and 45s later every call fails.
///
/// The panel is the case that matters: it outlives daemon restarts, so a
/// second `launch_panel` joins a live browser in the same profile.
pub fn profile_in_use(profile_dir: &Path) -> bool {
    singleton_pid(profile_dir).is_some_and(pid_alive)
}

/// Remove the extension cache points under a profile dir (dev_mode: source
/// edits must be visible on the next cold start).
pub fn clear_extension_caches(profile_dir: &Path) -> usize {
    clear_caches_at(profile_dir, &EXTENSION_CACHE_POINTS)
}

/// The console panel's variant: the panel is a detached window that outlives
/// daemon restarts, so it can easily be older than the extension sources on
/// disk — and a stale console looks exactly like a broken key (the command
/// simply does not exist there). Clearing the script caches on every panel
/// spawn costs one extension parse and removes that whole class of confusion;
/// the HTTP cache is left alone.
pub fn clear_extension_script_caches(profile_dir: &Path) -> usize {
    clear_caches_at(profile_dir, &EXTENSION_SCRIPT_CACHE_POINTS)
}

fn clear_caches_at(profile_dir: &Path, points: &[&str]) -> usize {
    let mut cleared = 0;
    for sub in points {
        let p = profile_dir.join(sub);
        if p.exists() && std::fs::remove_dir_all(&p).is_ok() {
            cleared += 1;
        }
    }
    cleared
}

/// Flags shared by new-instance and join launches.
fn base_args(app_url: &str, profile_dir: &Path) -> Vec<String> {
    vec![
        format!("--app={app_url}"),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--enable-extensions".into(),
        // chrome:// pages are a real destination (history, settings, downloads),
        // and an extension is otherwise refused there — the keyboard mode simply
        // does not exist on them. The switch is honoured by unbranded Chromium
        // only (Google Chrome ignores it); this build is unbranded, verified by
        // a content script landing on chrome://version. The manifest needs the
        // matching "chrome://*/*" entry: <all_urls> does not cover the scheme.
        "--extensions-on-chrome-urls".into(),
        // Paired with the switch above, which sits on chromium's bad-flag list
        // (it does hand extensions more power): without this every window wears
        // the "unsupported command-line flag … stability and security will
        // suffer" infobar, permanently, on top of the page. --test-type
        // suppresses exactly that startup prompt and the flag stays honoured
        // (crbug 40205764, 41109334) — the keyboard mode needs the power, the
        // warning is noise the user cannot dismiss for the session.
        "--test-type".into(),
        // The translate prompt is the browser's own judgement about the page's
        // language, delivered as a bubble on top of the text: it interrupts
        // reading exactly at the moment the reader has decided to read, and the
        // page has no way to dismiss it. A reader who wants a translation asks
        // for one; offering it unprompted is a second opinion nobody requested.
        // Translate is the service, TranslateUI the bubble — both off.
        "--disable-features=Translate,TranslateUI".into(),
    ]
}

/// Build the chromium command. `debug_port` only on new instances (the
/// join path deliberately has none — it is a handoff to the running one).
/// `extensions = None` uses `default_extensions`, mirroring Python's
/// `None -> DEFAULT_EXTENSIONS` rule; `Some(vec![])` means no extension.
pub fn build_command(
    app_url: &str,
    profile_dir: &Path,
    debug_port: Option<u16>,
    proxy: Option<&str>,
    extensions: Option<&[String]>,
    default_extensions: &[String],
) -> std::process::Command {
    let mut cmd = std::process::Command::new(crate::os::platform().browser());
    let mut args = base_args(app_url, profile_dir);
    if let Some(port) = debug_port {
        args.push(format!("--remote-debugging-port={port}"));
    }
    let exts: &[String] = extensions.unwrap_or(default_extensions);
    if !exts.is_empty() {
        args.push(format!("--load-extension={}", exts.join(",")));
    }
    if let Some(p) = proxy {
        args.push(format!("--proxy-server={p}"));
    }
    cmd.args(args);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        // inherit, not piped: every launch path here is `spawn_detached*`,
        // which hands the Child to nobody — a piped stderr has no reader, so
        // chromium's own FATAL lines (the ones that explain a window that never
        // appeared) are dropped on the floor. Inherited goes to the daemon's
        // stderr, i.e. the systemd journal, where they can be read.
        .stderr(std::process::Stdio::inherit());
    cmd
}

/// The same browser, with no window: it loads `url` in a headless renderer so a
/// page the reader collected from another application can be looked at (title,
/// settled picture) and closed again. The profile is the context's own — the
/// picture must be the page the reader would see, cookies included — which is
/// why a caller may only use this while no window holds that profile.
pub fn build_headless_command(
    url: &str,
    profile_dir: &Path,
    debug_port: Option<u16>,
    proxy: Option<&str>,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(crate::os::platform().browser());
    let mut args = vec![
        "--headless=new".to_string(),
        "--disable-gpu".into(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // Wide enough for `thumbWidth` at 1x: the capture is scaled by CDP, and a
        // viewport narrower than the picture would crop the page instead.
        "--window-size=1280,900".into(),
    ];
    if let Some(port) = debug_port {
        args.push(format!("--remote-debugging-port={port}"));
    }
    if let Some(p) = proxy {
        args.push(format!("--proxy-server={p}"));
    }
    args.push(url.to_string());
    cmd.args(args);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit());
    cmd
}

/// One line per launch in the daemon's journal: pid plus the exact argv.
/// A window that dies at startup otherwise leaves nothing to read, and the
/// command line is the first thing anyone needs to reproduce the launch by
/// hand — chromium's complaints about a flag are useless without it.
fn log_spawn(pid: u32, cmd: &std::process::Command) {
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    eprintln!("[mudrad] spawn {pid}: chromium {}", args.join(" "));
}

/// Detach a launch from the daemon's lifecycle while keeping it waitable: the
/// child is set to die with the daemon where the OS can express it (Linux:
/// `PR_SET_PDEATHSIG(SIGTERM)` + `setsid`, in the fork window).
pub fn spawn_detached(cmd: &mut std::process::Command) -> io::Result<u32> {
    let pid = crate::os::platform().spawn_detached(cmd)?;
    log_spawn(pid, cmd);
    Ok(pid)
}

/// True when the process's /proc cmdline contains `needle` (panel window
/// identification by process identity, never title — the Python rule).
/// Substring, not whole-arg: the panel is found by a flag that carries a
/// path (`--user-data-dir=…/panel-profile`), which no argv entry ever
/// equals — an equality test here made Win+Q open a second panel every
/// time while the running one sat there unmatched.
pub fn cmdline_has(pid: u64, needle: &str) -> bool {
    let n = needle.as_bytes();
    if n.is_empty() {
        return false;
    }
    crate::os::platform()
        .cmdline(pid as u32)
        .is_some_and(|raw| {
            raw.split(|b| *b == 0)
                .any(|arg| arg.windows(n.len()).any(|w| w == n))
        })
}

/// Detach WITHOUT the death signal: the panel window must outlive daemon
/// restarts (only the session split, not the lifetime tie).
pub fn spawn_detached_session(cmd: &mut std::process::Command) -> io::Result<u32> {
    let pid = crate::os::platform().spawn_detached_session(cmd)?;
    log_spawn(pid, cmd);
    Ok(pid)
}

thread_local! {
    /// A data directory for THIS thread only. Tests point their own thread at a
    /// temp dir instead of setting `MUDRA_HOME` for the process, which parallel
    /// tests would then fight over (and which Rust makes unsafe to write from a
    /// test at all). The daemon sets nothing: its threads all read the platform's.
    static HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Point this thread's `mudra_home()` somewhere else. Used by tests so an export
/// does not land in the reader's real notes.
pub fn set_home(dir: impl Into<PathBuf>) {
    let dir = dir.into();
    HOME.with(|h| *h.borrow_mut() = Some(dir));
}

/// Data directory: `MUDRA_HOME` override, else the platform's root
/// (`~/.local/share/mudra` on Linux). See `os::Os::data_dir` for why this is
/// fallible rather than invented.
pub fn mudra_home() -> Result<PathBuf, String> {
    if let Some(dir) = HOME.with(|h| h.borrow().clone()) {
        return Ok(dir);
    }
    crate::os::platform().data_dir()
}

pub fn profile_dir(name: &str) -> Result<PathBuf, String> {
    Ok(mudra_home()?.join("profiles").join(name))
}

#[cfg(test)]
mod tests {
    use super::port_from_cmdline;

    #[test]
    fn the_devtools_port_comes_out_of_argv() {
        let argv = b"chromium\0--app=https://a\0--remote-debugging-port=9201\0--test-type\0";
        assert_eq!(port_from_cmdline(argv), Some(9201));
    }

    #[test]
    fn a_locked_profile_names_its_live_owner() {
        // chromium's own lock is the answer this code trusts: the link is
        // `hostname-pid`, and only a live process counts
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(
            format!("host-{}", std::process::id()),
            dir.path().join("SingletonLock"),
        )
        .unwrap();
        assert_eq!(super::profile_owner(dir.path()), Some(std::process::id()));
        assert_eq!(
            super::live_instance(dir.path()),
            None,
            "no devtools port in our argv"
        );
    }

    #[test]
    fn a_running_browser_rewrites_argv_into_one_line() {
        // what /proc/<pid>/cmdline of a live chromium looks like: the process
        // title trick joins the argv with spaces, no NULs left
        let argv = b"chromium --app=https://a --remote-debugging-port=9202 --test-type";
        assert_eq!(port_from_cmdline(argv), Some(9202));
    }

    #[test]
    fn no_port_means_no_instance_to_adopt() {
        assert_eq!(port_from_cmdline(b"chromium\0--app=https://a\0"), None);
        assert_eq!(port_from_cmdline(b""), None);
        // a join launch carries no port on purpose: it has no devtools
        assert_eq!(port_from_cmdline(b"chromium\0--app=https://a\0"), None);
    }
}
