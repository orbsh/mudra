//! The window-manager seam, in our words.
//!
//! Above this file nothing knows which compositor is running: a window is an
//! opaque `WmId` with a pid, a title, the workspace it sits on and the width it
//! occupies; a workspace is an id plus the reference its own WM accepts. niri
//! says `workspace_id` (and moves the *focused* window, so a move is
//! focus-then-move there); Hyprland says `workspace.id` and takes a pid — that
//! difference is supposed to die in the impl, not reach `control.rs`.
//!
//! Two rules the seam exists to enforce:
//!
//! - **A missing ability is a capability, not an error.** A tiling WM without
//!   columns has no width to set; the verb says so in words instead of failing
//!   with a transport error from a CLI it never had.
//! - **Absence of a backend is survivable.** With no WM detected every verb
//!   here answers `Err`, and the browser keeps working: spawn, CDP, the
//!   extension plane and the store never touch this module (that is why a
//!   Hyprland box can browse today, minus the window verbs).

use std::path::PathBuf;

/// A window as the WM numbers it. Opaque on purpose: niri's ids, Hyprland's
/// addresses as u64, whatever the backend hands out.
pub type WmId = u64;

#[derive(Clone, Debug, PartialEq)]
pub struct WmWindow {
    pub id: WmId,
    pub pid: u32,
    pub title: String,
    /// the compositor's app id. Chromium's `--app` windows carry a URL-derived
    /// one (`chrome-example.net__-Default`), which is the only field that tells
    /// two windows of one browser apart when both pages are titled the same —
    /// Web apps commonly title every window with the site name, and a raise that
    /// matched on title alone would move the wrong window forward.
    pub app_id: String,
    /// the workspace this window sits on (`WmWorkspace::id`)
    pub workspace: Option<u64>,
    pub focused: bool,
    /// width in output pixels when the WM has such a thing: niri's column
    /// width, a Hyprland floating window's width. `None` where the concept
    /// does not exist.
    pub width: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WmWorkspace {
    pub id: u64,
    /// what this WM's move verb takes: niri's idx-or-name, Hyprland's name
    pub reference: String,
    pub focused: bool,
}

/// One read pass. Fetched at once because every caller that needs windows also
/// needs the workspace they are on — two round trips would let them disagree.
#[derive(Clone, Debug, Default)]
pub struct WmSnapshot {
    pub windows: Vec<WmWindow>,
    pub workspaces: Vec<WmWorkspace>,
    pub output_width: f64,
}

impl WmSnapshot {
    pub fn focused_window(&self) -> Option<&WmWindow> {
        self.windows.iter().find(|w| w.focused)
    }
    /// The windows of one browser instance (its pid is the instance).
    pub fn windows_of(&self, pid: u32) -> impl Iterator<Item = &WmWindow> {
        self.windows.iter().filter(move |w| w.pid == pid)
    }
    pub fn window(&self, id: WmId) -> Option<&WmWindow> {
        self.windows.iter().find(|w| w.id == id)
    }
    pub fn workspace(&self, id: u64) -> Option<&WmWorkspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }
    pub fn workspace_of(&self, win: WmId) -> Option<&WmWorkspace> {
        let id = self.window(win)?.workspace?;
        self.workspace(id)
    }
    pub fn active_workspace(&self) -> Option<&WmWorkspace> {
        self.workspaces.iter().find(|w| w.focused)
    }
    /// Which window of `pid` is the page.
    ///
    /// Order matters, and each step exists because the one before it fails in a
    /// real shape:
    ///
    /// 1. **The url slug.** Chromium derives a `--app` window's app id from the
    ///    URL it was launched with (`chrome-mp.weixin.qq.com__s_3NsTMH…-Default`),
    ///    so normalising both sides to letters and digits makes the URL a
    ///    substring of the app id. This is the only field that separates windows
    ///    of one browser on one site — ten articles from one domain share host,
    ///    and Web apps title every window with the site name.
    /// 2. **The title.** Catches pages the reader navigated inside a window
    ///    (the app id still names where it was launched) and single-page sites
    ///    whose app id carries no path.
    /// 3. **The only window.** With one window there is nothing to confuse.
    ///
    /// There is no "first window of that pid" fallback: with several windows it
    /// is list order, so a verb could answer `focused: N` and raise a different
    /// window. A miss is now no raise, which reads as a failure the reader can
    /// see instead of a success in the wrong place.
    pub fn page_window(&self, pid: u32, title: &str, url: &str) -> Option<&WmWindow> {
        /// letters and digits, lowercased: `https://mp.weixin.qq.com/s/Ab-c` and
        /// `chrome-mp.weixin.qq.com__s_Ab-c-Default` both keep `mpweixinqqcomsabc`.
        fn slug(s: &str) -> String {
            s.chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_lowercase())
                .collect()
        }
        let mine: Vec<&WmWindow> = self.windows_of(pid).collect();
        let want = slug(url.split("://").nth(1).unwrap_or(url));
        let by_url = (!want.is_empty())
            .then(|| {
                mine.iter()
                    .copied()
                    .find(|w| slug(&w.app_id).contains(&want))
            })
            .flatten();
        let by_title = (!title.is_empty())
            .then(|| mine.iter().copied().find(|w| w.title == title))
            .flatten();
        if let Some(w) = by_url.or(by_title) {
            return Some(w);
        }
        if let Some(w) = (mine.len() == 1).then(|| mine[0]) {
            return Some(w);
        }
        // The process we spawned is not always the one that owns the window:
        // chromium re-execs, and the pid recorded for an instance can hold no
        // windows at all while the page is plainly on screen. The app id still
        // carries the origin, so fall back to it — but only when exactly one
        // window anywhere carries it: with two, the answer would be list order,
        // and a raise in the wrong place is worse than no raise.
        if want.is_empty() {
            return None;
        }
        let hits: Vec<&WmWindow> = self
            .windows
            .iter()
            .filter(|w| slug(&w.app_id).contains(&want))
            .collect();
        match hits.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }
}

/// What a backend can actually do. Callers ask before offering the verb.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// list windows, focus one
    Windows,
    /// move a window to a workspace
    Workspaces,
    /// set a window's width (niri columns; nothing on a plain tiler)
    Width,
}

/// `Send` is a supertrait because the verb surface is driven from spawned
/// tasks: a backend that cannot cross a thread boundary cannot be held by the
/// daemon at all.
pub trait Wm: Send {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> &'static [Capability];
    fn supports(&self, capability: Capability) -> bool {
        self.capabilities().contains(&capability)
    }
    fn snapshot(&mut self) -> Result<WmSnapshot, String>;
    fn focus(&mut self, win: WmId) -> Result<(), String>;
    /// Move `win` to the workspace whose `WmWorkspace::reference` is this text.
    /// The focus-then-move dance some WMs require belongs in the impl.
    fn move_to_workspace(&mut self, win: WmId, workspace: &str) -> Result<(), String>;
    /// `proportion` is 0..=1 of the output width.
    fn set_width(&mut self, win: WmId, proportion: f64) -> Result<(), String>;
}

// ---- niri ----

pub struct Niri {
    socket: Option<PathBuf>,
}

impl Niri {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self { socket }
    }

    fn run(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        // the CLI subcommand is `msg` (Python: ["niri","msg"]+args) —
        // `niri -j windows` is NOT a thing; every call silently failed
        // until the live-fire panel verb surfaced it.
        let mut cmd = std::process::Command::new("niri");
        cmd.arg("msg");
        cmd.args(args);
        if let Some(sock) = &self.socket {
            cmd.env("NIRI_SOCKET", sock);
        }
        cmd.output()
    }

    fn read(&self, args: &[&str]) -> Result<serde_json::Value, String> {
        let out = self.run(args).map_err(|e| format!("niri {args:?}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "niri {args:?}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        serde_json::from_slice(&out.stdout).map_err(|e| format!("niri {args:?} json: {e}"))
    }

    fn action(&self, args: &[&str]) -> Result<(), String> {
        let argv: Vec<&str> = std::iter::once("action")
            .chain(args.iter().copied())
            .collect();
        let out = self.run(&argv).map_err(|e| format!("niri action: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "niri action: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// The niri→neutral mapping, kept pure so it is testable without a compositor.
    pub fn map_snapshot(
        windows: &serde_json::Value,
        workspaces: &serde_json::Value,
        output: &serde_json::Value,
    ) -> Result<WmSnapshot, String> {
        let ws: Vec<WmWorkspace> = workspaces
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|w| {
                        Some(WmWorkspace {
                            id: w["id"].as_u64()?,
                            // move refs are idx-or-name; idx is what the
                            // workspace list pairs with the windows' id
                            reference: w["idx"].as_u64()?.to_string(),
                            focused: w["is_focused"].as_bool() == Some(true),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        // windows carry an internal workspace_id; the neutral field is the
        // workspace id the list above uses, so a caller never has to know which
        // of the two niri means
        let windows: Vec<WmWindow> = windows
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|w| {
                        Some(WmWindow {
                            id: w["id"].as_u64()?,
                            pid: w["pid"].as_u64()? as u32,
                            title: w["title"].as_str().unwrap_or_default().to_string(),
                            app_id: w["app_id"].as_str().unwrap_or_default().to_string(),
                            workspace: w["workspace_id"].as_u64(),
                            focused: w["is_focused"].as_bool() == Some(true),
                            width: w["layout"]["tile_size"]
                                .as_array()
                                .and_then(|a| a.first())
                                .and_then(serde_json::Value::as_f64),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let width = output["logical"]["width"]
            .as_f64()
            .ok_or("focused-output has no logical.width")?;
        Ok(WmSnapshot {
            windows,
            workspaces: ws,
            output_width: width,
        })
    }
}

impl Wm for Niri {
    fn name(&self) -> &'static str {
        "niri"
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[
            Capability::Windows,
            Capability::Workspaces,
            Capability::Width,
        ]
    }

    fn snapshot(&mut self) -> Result<WmSnapshot, String> {
        let windows = self.read(&["-j", "windows"])?;
        let workspaces = self.read(&["-j", "workspaces"])?;
        let output = self.read(&["-j", "focused-output"])?;
        Self::map_snapshot(&windows, &workspaces, &output)
    }

    fn focus(&mut self, win: WmId) -> Result<(), String> {
        self.action(&["focus-window", "--id", &win.to_string()])
    }

    /// niri's move acts on the focused window, so focusing is part of moving —
    /// that is exactly the kind of chore this seam keeps out of `control.rs`.
    fn move_to_workspace(&mut self, win: WmId, workspace: &str) -> Result<(), String> {
        self.focus(win)?;
        self.action(&["move-window-to-workspace", workspace])
    }

    fn set_width(&mut self, win: WmId, proportion: f64) -> Result<(), String> {
        let pct = (proportion * 100.0).clamp(1.0, 99.0).round() as u32;
        self.focus(win)?;
        self.action(&["set-column-width", &format!("{pct}%")])
    }
}

// ---- no backend ----

/// Every window verb fails, and says why. The rest of the daemon does not care:
/// spawn, CDP, the extension plane and the store never ask the WM anything.
pub struct NoWm;

impl Wm for NoWm {
    fn name(&self) -> &'static str {
        "none"
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[]
    }

    fn snapshot(&mut self) -> Result<WmSnapshot, String> {
        Err(
            "no window-manager backend: window verbs are unavailable here \
             (niri is the only one implemented; see wm.rs)"
                .into(),
        )
    }

    fn focus(&mut self, _win: WmId) -> Result<(), String> {
        self.snapshot().map(|_| ())
    }

    fn move_to_workspace(&mut self, _win: WmId, _workspace: &str) -> Result<(), String> {
        self.snapshot().map(|_| ())
    }

    fn set_width(&mut self, _win: WmId, _proportion: f64) -> Result<(), String> {
        self.snapshot().map(|_| ())
    }
}

/// `NIRI_SOCKET`: env wins, else scan `/run/user/<uid>/niri*.sock` (the
/// agent-shell lesson: the niri CLI needs the socket, and a session started
/// from a service has no env to inherit it from).
#[cfg(target_os = "linux")]
pub fn niri_socket() -> Option<PathBuf> {
    if let Ok(sock) = std::env::var("NIRI_SOCKET")
        && !sock.is_empty()
    {
        return Some(PathBuf::from(sock));
    }
    let uid = std::fs::read_dir("/run/user").ok()?;
    for entry in uid.flatten() {
        let dir = entry.path();
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("niri") && name.ends_with(".sock") {
                return Some(f.path());
            }
        }
    }
    None
}

/// Pick a backend once, at startup. Detection is by what the compositor leaves
/// on the filesystem/env, not by a config knob: a laptop that boots into a
/// different session should not need an edit to keep browsing.
///
/// Hyprland is not wired yet (its scroll mode would make the one-window-per-
/// page shape behave, and that needs a box to test on); Windows has no such
/// thing to detect at all — the platform layer there is a separate job.
pub fn detect() -> Box<dyn Wm> {
    #[cfg(target_os = "linux")]
    if let Some(sock) = niri_socket() {
        return Box::new(Niri::new(Some(sock)));
    }
    Box::new(NoWm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn niri_rows() -> (serde_json::Value, serde_json::Value, serde_json::Value) {
        (
            json!([
                {"id": 7, "pid": 4242, "title": "Example Domain", "is_focused": true,
                 "app_id": "chrome-example.com__-Default",
                 "workspace_id": 11, "layout": {"tile_size": [960, 800]}},
                {"id": 8, "pid": 4242, "title": "Example Domain", "is_focused": false,
                 "app_id": "chrome-example.net__-Default",
                 "workspace_id": 11},
                {"id": 9, "pid": 99, "title": "panel", "is_focused": false,
                 "app_id": "chrome-127.0.0.1__-Default",
                 "workspace_id": 12},
            ]),
            json!([
                {"id": 11, "idx": 1, "is_focused": true},
                {"id": 12, "idx": 2, "is_focused": false},
            ]),
            json!({"logical": {"width": 1920.0}}),
        )
    }

    #[test]
    fn niri_maps_to_the_neutral_shape() {
        let (w, ws, out) = niri_rows();
        let snap = Niri::map_snapshot(&w, &ws, &out).unwrap();
        assert_eq!(snap.output_width, 1920.0);
        let focused = snap.focused_window().unwrap();
        assert_eq!((focused.id, focused.pid), (7, 4242));
        assert_eq!(focused.width, Some(960.0));
        // the workspace is the one move refs use, not niri's internal id
        assert_eq!(focused.workspace, Some(11));
        assert_eq!(snap.workspace_of(7).unwrap().reference, "1");
        assert_eq!(snap.active_workspace().unwrap().id, 11);
        assert_eq!(snap.windows_of(4242).count(), 2);
        // both windows are titled the same (the shape every Web app produces):
        // the url, normalised into the app id, is what tells them apart
        assert_eq!(
            snap.page_window(4242, "Example Domain", "https://example.net/")
                .unwrap()
                .id,
            8
        );
        assert_eq!(
            snap.page_window(4242, "Example Domain", "https://example.com/")
                .unwrap()
                .id,
            7
        );
        // no url match, one title on both: the first is the answer (the caller
        // had nothing more specific to say)
        assert_eq!(snap.page_window(4242, "Example Domain", "").unwrap().id, 7);
        // nothing matched and the browser has two windows: no raise, rather than
        // the wrong one (this used to answer `first` and move another window)
        assert!(
            snap.page_window(4242, "Nope", "https://other.test/x")
                .is_none()
        );
        // one window: it is the page by elimination
        assert_eq!(snap.page_window(99, "Nope", "").unwrap().id, 9);
        // a window without tile_size has no width rather than width 0
        assert_eq!(snap.window(9).unwrap().width, None);
    }

    #[test]
    fn a_page_is_found_even_when_its_pid_is_not_the_instance_pid() {
        // chromium re-execs: the pid an instance records can own no windows while
        // the page is on screen. The app id is URL-derived, so it still answers —
        // but only when one window carries it (two would be list order).
        let snap = WmSnapshot {
            windows: vec![
                WmWindow {
                    id: 5,
                    pid: 1000,
                    title: "Example Domain".into(),
                    app_id: "chrome-example.com__focus-g-Default".into(),
                    workspace: None,
                    focused: false,
                    width: None,
                },
                WmWindow {
                    id: 6,
                    pid: 2000,
                    title: "console".into(),
                    app_id: "chrome-127.0.0.1__-Default".into(),
                    workspace: None,
                    focused: true,
                    width: None,
                },
            ],
            workspaces: Vec::new(),
            output_width: 1920.0,
        };
        assert_eq!(
            snap.page_window(999, "", "https://example.com/focus-g")
                .map(|w| w.id),
            Some(5),
            "the instance pid knows nothing, the url does"
        );
        // a second copy of the same page makes the fallback refuse to guess
        let mut two = snap.clone();
        two.windows.push(WmWindow {
            id: 7,
            pid: 3000,
            title: "Example Domain".into(),
            app_id: "chrome-example.com__focus-g-Default".into(),
            workspace: None,
            focused: false,
            width: None,
        });
        assert_eq!(
            two.page_window(999, "", "https://example.com/focus-g")
                .map(|w| w.id),
            None
        );
    }

    #[test]
    fn windows_of_one_site_are_told_apart_by_the_path() {
        // The inbox shape: a dozen articles from one domain in one browser. The
        // title is the page's own and the host is shared, so only the path in
        // the app id separates them. Measured live: matching on the domain alone
        // raised the first weixin window no matter which page was asked for.
        let snap = WmSnapshot {
            windows: vec![
                WmWindow {
                    id: 1,
                    pid: 7,
                    title: "Article A".into(),
                    app_id: "chrome-mp.weixin.qq.com__s_AAAAAAAA-Default".into(),
                    workspace: None,
                    focused: false,
                    width: None,
                },
                WmWindow {
                    id: 2,
                    pid: 7,
                    title: "Article B".into(),
                    app_id: "chrome-mp.weixin.qq.com__s_BBBBBBBB-Default".into(),
                    workspace: None,
                    focused: true,
                    width: None,
                },
            ],
            workspaces: Vec::new(),
            output_width: 1000.0,
        };
        let b = snap
            .page_window(7, "Article B", "https://mp.weixin.qq.com/s/BBBBBBBB")
            .unwrap();
        assert_eq!(b.id, 2);
        let a = snap
            .page_window(7, "Article A", "https://mp.weixin.qq.com/s/AAAAAAAA")
            .unwrap();
        assert_eq!(a.id, 1);
        // a page the reader navigated away from: the app id still names where it
        // was launched, so the title is what is left
        let moved = snap
            .page_window(7, "Article B", "https://mp.weixin.qq.com/s/ZZZZZZZZ")
            .unwrap();
        assert_eq!(
            moved.id, 2,
            "title picks the window the url no longer names"
        );
    }

    #[test]
    fn niri_declares_what_it_can_do() {
        let niri = Niri::new(None);
        assert_eq!(niri.name(), "niri");
        for c in [
            Capability::Windows,
            Capability::Workspaces,
            Capability::Width,
        ] {
            assert!(niri.supports(c));
        }
    }

    #[test]
    fn no_backend_answers_in_words_and_supports_nothing() {
        let mut none = NoWm;
        assert_eq!(none.name(), "none");
        assert!(!none.supports(Capability::Windows));
        let err = none.snapshot().unwrap_err();
        assert!(err.contains("no window-manager backend"), "{err}");
        assert!(none.focus(1).is_err());
        assert!(none.move_to_workspace(1, "1").is_err());
    }

    #[test]
    fn detect_never_panics_and_names_itself() {
        let wm = detect();
        assert!(["niri", "none"].contains(&wm.name()));
    }
}
