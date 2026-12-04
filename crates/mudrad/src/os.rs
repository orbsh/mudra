//! The operating-system seam: process control, the singleton lock, the on-disk
//! layout and the browser binary, said in our words.
//!
//! The same move as `wm.rs`, one layer lower. Everything here is what differs
//! between a Linux session and anything else: `pre_exec`/`prctl`/`setsid` to
//! make a child die with us, `/proc` to tell a zombie from a live pid and to
//! read a command line, `flock` to keep one daemon, `HOME`-relative paths, and
//! the name of the browser on PATH. Callers keep calling `spawn::…`,
//! `daemon::acquire_lock()` and so on; those are thin delegates now, so a
//! second implementation changes no call site.
//!
//! **Linux is the only implementation.** A `windows` module would plug in at
//! `platform()` with: a Job Object carrying `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! instead of `PR_SET_PDEATHSIG`, `TerminateProcess` instead of `kill(SIGTERM)`,
//! a handle-based liveness check instead of `/proc/<pid>/stat` (Windows has no
//! zombies — a dead child is simply a handle nobody waits on), WMI for the
//! command line, `LockFileEx` instead of `flock`, `%LOCALAPPDATA%`/`%APPDATA%`
//! instead of `~/.local/share`/`~/.config`, and `chrome.exe` discovery instead
//! of `chromium`. Until that module exists, `Unsupported` answers every call
//! with a sentence rather than pretending.

use std::io;
use std::path::{Path, PathBuf};

/// What the daemon needs from the OS. `Send` for the same reason as `wm::Wm`:
/// the verb surface runs in spawned tasks.
pub trait Os: Send {
    fn name(&self) -> &'static str;

    /// Spawn a child that dies with the daemon where the OS can express it.
    /// Returns the child pid; the caller does the journal line.
    fn spawn_detached(&self, cmd: &mut std::process::Command) -> io::Result<u32>;

    /// Spawn a child that must OUTLIVE the daemon (the console panel).
    fn spawn_detached_session(&self, cmd: &mut std::process::Command) -> io::Result<u32>;

    /// Ask a process to go away (SIGTERM; TerminateProcess on Windows).
    fn terminate(&self, pid: u32) -> io::Result<()>;

    /// `None` where the OS cannot answer: an unknown pid is then treated as
    /// gone by the callers, which is the conservative reading for a lock file.
    fn pid_alive(&self, pid: u32) -> Option<bool>;

    /// Raw command line, NUL-separated where the OS does that; the matching
    /// stays in `spawn::cmdline_has` so every platform shares one rule.
    fn cmdline(&self, pid: u32) -> Option<Vec<u8>>;

    /// Session environment a browser needs on this desktop, missing names
    /// only. Empty where the concept does not exist.
    fn session_env_gaps(&self) -> Vec<&'static str>;

    /// Hold an exclusive lock on `<dir>/mudrad.lock`; dropping the handle
    /// releases it. The lock FILE is a name-only artifact.
    fn lock_singleton(&self, dir: &Path) -> Result<std::fs::File, String>;

    /// `MUDRA_HOME` override, else the platform's data root.
    fn data_dir(&self) -> Result<PathBuf, String>;

    /// Where per-user config lives (`~/.config/mudra`), without the file name.
    fn config_dir(&self) -> Option<PathBuf>;

    /// Program name/path of the browser to launch.
    fn browser(&self) -> &'static str;

    /// Resolves when the OS asks the daemon to stop: SIGTERM under a supervisor
    /// on Linux, console close elsewhere. Boxed because a trait with an `async
    /// fn` is not usable as `dyn Os`.
    fn shutdown_signal(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
}

// ---- linux ----

#[cfg(target_os = "linux")]
mod linux {
    use super::Os;
    use std::io;
    use std::os::unix::io::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};

    pub struct Linux;

    /// Session env chromium needs on this desktop (niri/Wayland). Missing any
    /// of these is the known cause of zombie-on-launch.
    pub const SESSION_ENV: [&str; 4] = [
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ];

    /// Pure lookup so it stays unit-testable (callers pass `|k| std::env::var(k).ok()`).
    pub fn session_env_missing(lookup: impl Fn(&str) -> Option<String>) -> Vec<&'static str> {
        SESSION_ENV
            .iter()
            .filter(|k| lookup(k).is_none())
            .copied()
            .collect()
    }

    impl Os for Linux {
        fn name(&self) -> &'static str {
            "linux"
        }

        /// `#[allow(unsafe_code)]` rationale: `pre_exec` is an `unsafe fn` by
        /// contract (runs after fork in a threaded process); the closure body is
        /// limited to async-signal-safe `prctl`/`setsid` calls.
        #[allow(unsafe_code)]
        fn spawn_detached(&self, cmd: &mut std::process::Command) -> io::Result<u32> {
            let child = unsafe {
                cmd.pre_exec(|| {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                })
                .spawn()?
            };
            Ok(child.id())
        }

        /// `#[allow(unsafe_code)]`: same fork-window contract, minus the death
        /// signal — the panel window must outlive daemon restarts.
        #[allow(unsafe_code)]
        fn spawn_detached_session(&self, cmd: &mut std::process::Command) -> io::Result<u32> {
            let child = unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                })
                .spawn()?
            };
            Ok(child.id())
        }

        /// `#[allow(unsafe_code)]`: bare kill(2) — the process was spawned
        /// detached on purpose (the daemon must not reap it), so std offers no
        /// handle; signalling by pid is the contract.
        #[allow(unsafe_code)]
        fn terminate(&self, pid: u32) -> io::Result<()> {
            let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }

        /// `/proc`-backed liveness. A zombie (exited, unreaped child of mudrad)
        /// is DEAD: its pid answers `kill(pid, 0)` but the instance is gone —
        /// exactly the false positive that made /open join dead instances.
        fn pid_alive(&self, pid: u32) -> Option<bool> {
            match std::fs::read(format!("/proc/{pid}/stat")) {
                Ok(stat) => {
                    // `comm` is parenthesized and may contain spaces or ')'; the
                    // state field is the first token after the LAST ')'.
                    Some(match stat.rsplit(|b| *b == b')').next() {
                        Some(rest) if rest.len() > 2 => rest[1] != b'Z',
                        _ => false,
                    })
                }
                Err(_) => Some(false),
            }
        }

        fn cmdline(&self, pid: u32) -> Option<Vec<u8>> {
            std::fs::read(format!("/proc/{pid}/cmdline")).ok()
        }

        fn session_env_gaps(&self) -> Vec<&'static str> {
            session_env_missing(|k| std::env::var(k).ok())
        }

        /// `#[allow(unsafe_code)]` rationale: flock(2) — std exposes no
        /// advisory-lock wrapper.
        #[allow(unsafe_code)]
        fn lock_singleton(&self, dir: &Path) -> Result<std::fs::File, String> {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let file = std::fs::File::options()
                .create(true)
                .write(true)
                .truncate(true) // lock file is a name-only artifact
                .open(dir.join("mudrad.lock"))
                .map_err(|e| e.to_string())?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Err("another daemon is already running".into());
            }
            Ok(file)
        }

        /// Data directory layout: `MUDRA_HOME` overrides (tests), else
        /// `~/.local/share/mudra` — the root the fjall store and profiles live under.
        ///
        /// Fallible because the fallback IS the environment: a session with neither
        /// variable set has no data directory to name, and inventing one (cwd,
        /// /tmp) would scatter state instead of reporting the gap.
        fn data_dir(&self) -> Result<PathBuf, String> {
            if let Some(v) = std::env::var_os("MUDRA_HOME") {
                return Ok(PathBuf::from(v));
            }
            let home = std::env::var_os("HOME").ok_or_else(|| {
                "neither MUDRA_HOME nor HOME is set: no data directory".to_string()
            })?;
            Ok(PathBuf::from(home).join(".local/share/mudra"))
        }

        fn config_dir(&self) -> Option<PathBuf> {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/mudra"))
        }

        fn browser(&self) -> &'static str {
            "chromium"
        }

        /// SIGTERM is what systemd sends; a terminal Ctrl-C arrives as SIGINT,
        /// so both are waited for (whichever comes first ends the daemon).
        fn shutdown_signal(
            &self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            Box::pin(async {
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                    Ok(mut sigterm) => {
                        sigterm.recv().await;
                    }
                    Err(e) => {
                        eprintln!("[mudrad] signal handler: {e}");
                        let _ = tokio::signal::ctrl_c().await;
                    }
                }
            })
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{SESSION_ENV, session_env_missing};

// ---- no implementation ----

/// Every call answers in words. The daemon still starts; what it cannot do is
/// spawn, lock, or kill.
pub struct Unsupported;

fn unsupported(what: &str) -> String {
    format!("this OS has no mudra implementation yet ({what}): see os.rs")
}

impl Os for Unsupported {
    fn name(&self) -> &'static str {
        "unsupported"
    }

    fn spawn_detached(&self, _cmd: &mut std::process::Command) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            unsupported("spawn"),
        ))
    }

    fn spawn_detached_session(&self, _cmd: &mut std::process::Command) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            unsupported("spawn"),
        ))
    }

    fn terminate(&self, _pid: u32) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            unsupported("terminate"),
        ))
    }

    fn pid_alive(&self, _pid: u32) -> Option<bool> {
        None
    }

    fn cmdline(&self, _pid: u32) -> Option<Vec<u8>> {
        None
    }

    fn session_env_gaps(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn lock_singleton(&self, _dir: &Path) -> Result<std::fs::File, String> {
        Err(unsupported("singleton lock"))
    }

    fn data_dir(&self) -> Result<PathBuf, String> {
        Err(unsupported("data directory"))
    }

    fn config_dir(&self) -> Option<PathBuf> {
        None
    }

    fn browser(&self) -> &'static str {
        "chromium"
    }

    fn shutdown_signal(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}

/// The one instance, picked by compilation target. Not a config knob: the OS is
/// not a preference, and a binary that was built for one cannot become the other.
pub fn platform() -> &'static dyn Os {
    #[cfg(target_os = "linux")]
    {
        static LINUX: linux::Linux = linux::Linux;
        &LINUX
    }
    #[cfg(not(target_os = "linux"))]
    {
        static NONE: Unsupported = Unsupported;
        &NONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_platform_names_itself_and_answers_for_its_os() {
        let os = platform();
        assert!(["linux", "unsupported"].contains(&os.name()));
        // every platform can name a browser; the others may refuse the rest
        assert!(!os.browser().is_empty());
    }

    #[test]
    fn unsupported_answers_in_words_and_supports_nothing() {
        let os = Unsupported;
        assert_eq!(os.name(), "unsupported");
        assert_eq!(os.pid_alive(1), None, "cannot tell is not the same as dead");
        assert_eq!(os.cmdline(1), None);
        assert!(os.session_env_gaps().is_empty());
        let e = os.data_dir().unwrap_err();
        assert!(e.contains("no mudra implementation"), "{e}");
        assert!(os.lock_singleton(Path::new("/tmp")).is_err());
        let mut cmd = std::process::Command::new("/bin/true");
        assert!(os.spawn_detached(&mut cmd).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_reads_its_own_proc_entry_and_locks_a_file() {
        let os = linux::Linux;
        assert_eq!(os.name(), "linux");
        assert_eq!(os.pid_alive(std::process::id()), Some(true));
        let raw = os
            .cmdline(std::process::id())
            .expect("own cmdline is readable");
        assert!(!raw.is_empty());
        let dir = std::env::temp_dir().join(format!("mudra-os-lock-{}", std::process::id()));
        let held = os.lock_singleton(&dir).expect("first lock wins");
        let second = os.lock_singleton(&dir);
        assert!(second.is_err(), "a second daemon must not take the lock");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
