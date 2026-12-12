//! `mudra` — the thin CLI (Rust rewrite of mudra.py). Iron rule: the CLI
//! only parses args, asks mudrad for one verb, and prints. Zero DB access,
//! zero process operations: every state transition runs backend-side (the
//! single-control-point decision).
//!
//! The verb travels on the daemon's WebSocket (:9300), the same socket the
//! panel keeps open — one table, one transport, one answer shape
//! (ADR-console-ws-rpc). A call is one connection: connect, drain the hello,
//! send the request, read the paired answer, exit.
//!
//! Output wording mirrors the Python CLI exactly (`repr`-style quotes,
//! column widths, error lines) so muscle memory and scripts survive the
//! port. Verbs retired with the launcher (`menu`) are gone; everything
//! else has a 1:1 command.

use std::process::exit;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

/// mudrad's frame endpoint (`WS_PORT` in mudrad; hardcoded like the panel's).
const WS: &str = "127.0.0.1:9300";

/// Python f"{s!r}" for plain strings: single quotes.
fn repr(s: &str) -> String {
    format!("'{s}'")
}

/// One verb over the daemon's socket. Errors carry the line to print:
/// `mudrad not running (start: mudrad run)` for a refused connect (Python's
/// wording), `mudrad: …` for a broken exchange.
fn request(path: &str, body: Value) -> Result<Value, String> {
    use std::net::{SocketAddr, TcpStream};
    let Ok(addr) = WS.parse::<SocketAddr>() else {
        return Err(format!("mudra: bad endpoint {WS}"));
    };
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|_| "mudrad not running (start: mudrad run)".to_string())?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));
    let url = format!("ws://{WS}/");
    let (mut ws, _) = tungstenite::client::client(url.as_str(), tcp)
        .map_err(|e| format!("mudrad: connect: {e}"))?;
    // the hello: a one-shot call orders nothing against it, but reading it
    // keeps the answer unambiguous (an unsolicited text frame cannot precede)
    let _ = ws.read();
    let frame = json!({ "id": 1, "verb": path, "args": body });
    ws.send(tungstenite::Message::Text(frame.to_string().into()))
        .map_err(|e| format!("mudrad: send: {e}"))?;
    loop {
        match ws.read() {
            Ok(tungstenite::Message::Text(t)) => {
                let Ok(v) = serde_json::from_str::<Value>(&t) else {
                    continue; // a delta or hello mid-call: not the answer
                };
                if v.get("id").and_then(Value::as_u64) == Some(1) {
                    return Ok(v);
                }
            }
            Ok(tungstenite::Message::Close(_)) => {
                return Err("mudrad: closed before the answer".to_string());
            }
            Ok(_) => {}
            Err(e) => return Err(format!("mudrad: {e}")),
        }
    }
}

/// One verb; a backend error is a loud exit (Python's `_ctl` SystemExit
/// parity).
fn ctl(path: &str, body: Value) -> Value {
    let v = match request(path, body) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            exit(1);
        }
    };
    if v["ok"].as_bool() == Some(true) {
        return v;
    }
    let err = v["err"].as_str().unwrap_or("unknown").to_string();
    eprintln!("mudrad: {err}");
    exit(1);
}

/// Same but the error line is the bare message (focus prints errors on
/// stdout like Python's `print(e)` inside the command, not via _ctl).
fn ctl_soft(path: &str, body: Value) -> Result<Value, String> {
    let v = request(path, body)?;
    if v["ok"].as_bool() == Some(true) {
        return Ok(v);
    }
    Err(v["err"].as_str().unwrap_or("unknown").to_string())
}

#[derive(ValueEnum, Clone)]
enum PageOp {
    MoveHere,
    Swap,
    Close,
}

#[derive(ValueEnum, Clone)]
enum SortKind {
    Mru,
    Mtime,
    Rating,
}

#[derive(Parser)]
#[command(name = "mudra", about = "browser context manager")]
struct Opts {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// list contexts / pages of one ctx
    Ls {
        /// list pages of a context (situation leaf)
        ctx: Option<String>,
        /// filter pages by url/title substring
        #[arg(long, short = 'f')]
        filter: Option<String>,
    },
    /// open url in a context (spawn instance + first url)
    Open {
        url: String,
        /// situation leaf (default: current context)
        #[arg(long)]
        ctx: Option<String>,
        /// do not open a window: file the link as a closed row and take its
        /// title and picture in the background (exactly `collect`)
        #[arg(long)]
        background: bool,
    },
    /// add url to the list without opening a window (title + picture are taken
    /// in the background, in the context's browser or a headless one)
    Collect {
        url: String,
        /// situation leaf (default: current context)
        #[arg(long)]
        ctx: Option<String>,
        /// the title the caller already knows (an agent writing a brief)
        #[arg(long)]
        title: Option<String>,
        /// do not take a picture: a brief or a digest has nothing to look at
        #[arg(long)]
        no_thumb: bool,
    },
    /// file a brief: a markdown document whose links become rows under it
    Brief {
        /// the markdown file; omit it to read stdin
        file: Option<String>,
        /// the title (default: the document's first `# ` heading, else its name)
        #[arg(long)]
        title: Option<String>,
        /// situation leaf (default: current context)
        #[arg(long)]
        ctx: Option<String>,
        /// write the document here rather than `<data>/md`
        #[arg(long)]
        path: Option<String>,
    },
    /// open the vault extension's own window (its action popup, which an --app
    /// window has no toolbar to open)
    #[command(alias = "bw")]
    Vault {
        /// situation leaf (default: current context)
        #[arg(long)]
        ctx: Option<String>,
    },
    /// list live page targets (CDP)
    Targets { ctx: String },
    /// find page by url/title and activate (ctx optional -> current)
    Focus {
        query: String,
        #[arg(long)]
        ctx: Option<String>,
    },
    /// navigate current page to url
    Goto {
        url: String,
        #[arg(long)]
        ctx: Option<String>,
    },
    /// history back
    Back {
        #[arg(long)]
        ctx: Option<String>,
    },
    /// history forward
    Forward {
        #[arg(long)]
        ctx: Option<String>,
    },
    /// reload current page
    Reload {
        #[arg(long)]
        ctx: Option<String>,
    },
    /// page mode actions: move-here / swap / close on the selected page
    Page {
        op: PageOp,
        url: String,
        #[arg(long)]
        ctx: Option<String>,
    },
    /// move a context's windows to a workspace
    Move {
        ctx: String,
        /// target niri workspace
        workspace: String,
    },
    /// set / show current context (situation leaf)
    Ctx { ctx: Option<String> },
    /// extension dev mode: clear chromium extension caches on spawn
    Dev {
        /// on / off (omit to show current)
        on: Option<String>,
    },
    /// add a page to the running context instance
    Add {
        url: String,
        #[arg(long)]
        ctx: Option<String>,
    },
    /// close a tab (<query>) or a whole context instance
    Close {
        /// url filter -> close just that open tab
        query: Option<String>,
        #[arg(long)]
        ctx: Option<String>,
    },
    /// set per-context proxy/extensions config
    Conf {
        /// situation leaf
        ctx: String,
        /// comma-separated extension dirs, or 'default'
        #[arg(long = "ext")]
        ext: Option<String>,
    },
    /// column-width memory: remember|show
    Col {
        /// remember capture focused window width; show list
        #[arg(default_value = "show")]
        action: String,
        /// filter by site in show
        site: Option<String>,
    },
    /// tag forest: init seed / add|remove assignment to pages
    Tag {
        action: String,
        /// tag id (add/remove)
        tag_id: Option<String>,
        /// target page id (omit = currently focused page)
        page_id: Option<String>,
    },
    /// launch the management panel (focus existing window or spawn)
    Ui,
    /// page-side hooks (ns 9): set / ls / rm — JS as data, injected by mudrad
    Hook {
        /// set | ls | rm
        action: String,
        /// hook name (set/rm)
        name: Option<String>,
        /// JS source inline
        #[arg(long)]
        code: Option<String>,
        /// read the JS source from a file (wins over --code)
        #[arg(long)]
        file: Option<String>,
        /// comma-separated URL substrings; empty (the default) = every page
        #[arg(long)]
        matches: Option<String>,
        /// store the hook enabled
        #[arg(long)]
        enable: bool,
        /// store the hook disabled
        #[arg(long)]
        disable: bool,
    },
    /// ad filters (ns 10): the rules the adblock extension pulls from /adblock
    Adblock {
        /// add | ls | rm
        action: String,
        /// DNR urlFilter, e.g. "||ads.example^"
        filter: Option<String>,
        /// free-text note (add)
        #[arg(long)]
        note: Option<String>,
        /// store it disabled
        #[arg(long)]
        disable: bool,
    },
    /// set sort preference (MRU/time/rating)
    Sort { kind: SortKind },
}

fn main() {
    // `mudra https://…` — the shape a desktop `BROWSER` hook calls. `xdg-open`
    // runs `$BROWSER <url>` and nothing else, so a lone url IS the request: read
    // it as `open`. Without this the hook that makes mudra the session's browser
    // would answer with a usage error.
    let mut argv: Vec<String> = std::env::args().collect();
    if argv.len() == 2 {
        let a = argv[1].to_ascii_lowercase();
        if a.starts_with("http://") || a.starts_with("https://") {
            // A link handed over by another application is a page to KEEP, not a
            // window over the reader's work: `collect` writes the row and takes
            // the title and picture in the background.
            argv.insert(1, "collect".to_string());
        }
    }
    let opts = Opts::parse_from(argv);
    let code = match opts.cmd {
        Cmd::Ls { ctx, filter } => ls(ctx, filter),
        Cmd::Open {
            url,
            ctx,
            background,
        } => {
            if background {
                collect(&url, ctx, None, false)
            } else {
                open(&url, ctx)
            }
        }
        Cmd::Collect { url, ctx, title, no_thumb } => collect(&url, ctx, title, no_thumb),
        Cmd::Vault { ctx } => vault(ctx),
        Cmd::Targets { ctx } => targets(&ctx),
        Cmd::Focus { query, ctx } => focus(&query, ctx),
        Cmd::Goto { url, ctx } => nav("goto", Some(url), ctx),
        Cmd::Back { ctx } => nav("back", None, ctx),
        Cmd::Forward { ctx } => nav("forward", None, ctx),
        Cmd::Reload { ctx } => nav("reload", None, ctx),
        Cmd::Page { op, url, ctx } => page(op, &url, ctx),
        Cmd::Move { ctx, workspace } => mv(&ctx, &workspace),
        Cmd::Ctx { ctx } => show_set_ctx(ctx),
        Cmd::Dev { on } => dev(on),
        Cmd::Brief { file, title, ctx, path } => brief(file, title, ctx, path),
        Cmd::Add { url, ctx } => add(&url, ctx),
        Cmd::Close { query, ctx } => close(query, ctx),
        Cmd::Conf { ctx, ext } => conf(&ctx, ext),
        Cmd::Col { action, site } => col(&action, site),
        Cmd::Tag {
            action,
            tag_id,
            page_id,
        } => tag(&action, tag_id, page_id),
        Cmd::Hook {
            action,
            name,
            code,
            file,
            matches,
            enable,
            disable,
        } => hook(&action, name, code, file, matches, enable, disable),
        Cmd::Adblock {
            action,
            filter,
            note,
            disable,
        } => adblock(&action, filter, note, disable),
        Cmd::Ui => ui(),
        Cmd::Sort { kind } => {
            let kind = match kind {
                SortKind::Mru => "mru",
                SortKind::Mtime => "mtime",
                SortKind::Rating => "rating",
            };
            ctl("/sort", json!({"kind": kind}));
            println!("sort -> {kind}");
            0
        }
    };
    exit(code);
}

fn with_ctx(body: Value, ctx: Option<String>) -> Value {
    match ctx {
        Some(c) => {
            let mut v = body;
            v["ctx"] = json!(c);
            v
        }
        None => body,
    }
}

fn ls(ctx: Option<String>, filter: Option<String>) -> i32 {
    match ctx {
        Some(c) => {
            let r = ctl("/ctx_pages", json!({"ctx": c}));
            let all = r["pages"].as_array().cloned().unwrap_or_default();
            let pages: Vec<&Value> = match &filter {
                Some(f) => all
                    .iter()
                    .filter(|p| {
                        format!(
                            "{} {}",
                            p["url"].as_str().unwrap_or_default(),
                            p["title"].as_str().unwrap_or_default()
                        )
                        .contains(f.as_str())
                    })
                    .collect(),
                None => all.iter().collect(),
            };
            let open_n = pages
                .iter()
                .filter(|p| p["closed"].as_bool() != Some(true))
                .count();
            println!("ctx {}: {open_n} open / {} pages", repr(&c), pages.len());
            for p in pages {
                let mark = if p["closed"].as_bool() == Some(true) {
                    "[closed]"
                } else {
                    "[open]"
                };
                println!(
                    "  {mark} #{} {}  {}",
                    p["position"].as_i64().unwrap_or(0),
                    p["url"].as_str().unwrap_or_default(),
                    p["title"].as_str().unwrap_or_default()
                );
            }
        }
        None => {
            let r = ctl("/contexts", json!({}));
            for row in r["contexts"].as_array().cloned().unwrap_or_default() {
                let mark = if row["current"].as_bool() == Some(true) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{mark} {:<20} {} pages",
                    row["leaf"].as_str().unwrap_or_default(),
                    row["pages"].as_u64().unwrap_or(0)
                );
            }
        }
    }
    0
}

fn collect(url: &str, ctx: Option<String>, title: Option<String>, no_thumb: bool) -> i32 {
    let mut body = json!({"url": url});
    if let Some(t) = title {
        body["title"] = json!(t);
    }
    if no_thumb {
        body["no_thumb"] = json!(true);
    }
    let r = ctl("/collect", with_ctx(body, ctx));
    println!(
        "collected {} into ctx {} (page {})",
        repr(url),
        repr(r["ctx"].as_str().unwrap_or_default()),
        r["page_id"].as_u64().unwrap_or(0)
    );
    0
}

/// A brief is written by something that already has the text — an agent, a
/// script — so the CLI takes a file (or stdin) rather than arguments: markdown
/// with links is a document, and a shell-quoted document is nobody's idea of a
/// command line.
fn brief(file: Option<String>, title: Option<String>, ctx: Option<String>, path: Option<String>) -> i32 {
    let markdown = match &file {
        Some(f) => match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("brief: {f}: {e}");
                return 1;
            }
        },
        None => match std::io::read_to_string(std::io::stdin()) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("brief: stdin: {e}");
                return 1;
            }
        },
    };
    if markdown.trim().is_empty() {
        eprintln!("brief: nothing to file (empty document)");
        return 1;
    }
    // The title names the row AND the file under `<data>/md`, so it is taken in
    // this order: what the caller said, the document's own `# ` heading, the
    // file's stem. A brief with no name at all would be a row called "".
    let title = title.unwrap_or_else(|| {
        markdown
            .lines()
            .find_map(|l| l.trim().strip_prefix("# "))
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                file.as_deref().map(|f| {
                    std::path::Path::new(f)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "brief".into())
                })
            })
            .unwrap_or_else(|| "brief".into())
    });
    let mut body = json!({"title": title, "markdown": markdown});
    if let Some(p) = path {
        body["path"] = json!(p);
    }
    let r = ctl("/brief", with_ctx(body, ctx));
    println!(
        "filed {}: page {} in ctx {}, {} link(s), {}",
        repr(&title),
        r["page_id"].as_u64().unwrap_or(0),
        repr(r["ctx"].as_str().unwrap_or_default()),
        r["children"].as_u64().unwrap_or(0),
        repr(r["display"].as_str().unwrap_or_default()),
    );
    0
}

fn open(url: &str, ctx: Option<String>) -> i32 {
    let r = ctl("/open", with_ctx(json!({"url": url}), ctx));
    if r["mode"].as_str() == Some("joined") {
        println!(
            "joined running instance of {} (port {})",
            repr(r["ctx"].as_str().unwrap_or_default()),
            r["port"].as_u64().unwrap_or(0)
        );
    } else {
        println!(
            "opened {} in ctx {} (port {}, pid {})",
            repr(url),
            repr(r["ctx"].as_str().unwrap_or_default()),
            r["port"].as_u64().unwrap_or(0),
            r["pid"].as_u64().unwrap_or(0)
        );
    }
    0
}

fn targets(ctx: &str) -> i32 {
    let r = ctl("/targets", json!({"ctx": ctx}));
    for t in r["targets"].as_array().cloned().unwrap_or_default() {
        let tid = t["targetId"].as_str().unwrap_or_default();
        // char-wise truncation (Python [:8]/[:40] counts characters, not
        // bytes — titles carry CJK); manual padding for the 40-col field
        let t8: String = tid.chars().take(8).collect();
        let title = t["title"].as_str().unwrap_or_default();
        let t40: String = title.chars().take(40).collect();
        let pad = 40usize.saturating_sub(t40.chars().count());
        println!(
            "{t8}  {t40}{} {}",
            " ".repeat(pad),
            t["url"].as_str().unwrap_or_default()
        );
    }
    0
}

/// Python's cmd_focus printed the ValueError text on STDOUT and exit 1.
fn focus(query: &str, ctx: Option<String>) -> i32 {
    match ctl_soft("/focus", with_ctx(json!({"query": query}), ctx)) {
        Ok(r) => {
            println!("focused: {}", r["label"].as_str().unwrap_or_default());
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

fn nav(cmd: &str, url: Option<String>, ctx: Option<String>) -> i32 {
    let mut body = json!({"cmd": cmd});
    if let Some(u) = url {
        body["url"] = json!(u);
    }
    if let Some(c) = ctx {
        body["ctx"] = json!(c);
    }
    ctl("/nav", body);
    0
}

fn page(op: PageOp, url: &str, ctx: Option<String>) -> i32 {
    let name = match op {
        PageOp::MoveHere => "move-here",
        PageOp::Swap => "swap",
        PageOp::Close => "close",
    };
    let body = with_ctx(json!({"op": name, "url": url}), ctx);
    match ctl_soft("/page_action", body) {
        Ok(r) => {
            match name {
                "close" => println!("closed page {}", r["closed"].as_str().unwrap_or_default()),
                "move-here" => println!(
                    "moved {} to active workspace",
                    r["moved"].as_str().unwrap_or_default()
                ),
                _ => println!(
                    "swapped {} with focused window",
                    r["swapped"].as_str().unwrap_or_default()
                ),
            }
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

fn mv(ctx: &str, workspace: &str) -> i32 {
    let r = ctl("/move", json!({"ctx": ctx, "workspace": workspace}));
    println!(
        "moved {} window(s) of {} to workspace {workspace}",
        r["moved"].as_u64().unwrap_or(0),
        repr(ctx)
    );
    0
}

fn show_set_ctx(ctx: Option<String>) -> i32 {
    match ctx {
        None => {
            let r = ctl("/ctx_current", json!({}));
            let cur = r["ctx"].as_str().unwrap_or_default();
            println!(
                "current ctx: {}",
                if cur.is_empty() { "(none)" } else { cur }
            );
            0
        }
        Some(c) => match ctl_soft("/ctx", json!({"ctx": c})) {
            Ok(_) => {
                println!("current ctx -> {c}");
                0
            }
            Err(e) => {
                // Python printed the leaf-check on stdout before the POST
                println!("{e}");
                1
            }
        },
    }
}

fn dev(on: Option<String>) -> i32 {
    match on {
        None => {
            let r = ctl("/dev", json!({}));
            println!(
                "dev mode: {}",
                if r["dev"].as_bool() == Some(true) {
                    "on"
                } else {
                    "off"
                }
            );
            0
        }
        Some(v) => {
            let on = matches!(v.to_lowercase().as_str(), "on" | "1" | "true");
            let r = ctl("/dev", json!({"on": on}));
            println!(
                "dev mode -> {}",
                if r["dev"].as_bool() == Some(true) {
                    "on"
                } else {
                    "off"
                }
            );
            0
        }
    }
}

fn add(url: &str, ctx: Option<String>) -> i32 {
    let r = ctl("/add", with_ctx(json!({"url": url}), ctx));
    println!(
        "added {} to ctx {} (new window in instance, port {})",
        repr(url),
        repr(r["ctx"].as_str().unwrap_or_default()),
        r["port"].as_u64().unwrap_or(0)
    );
    0
}

fn close(query: Option<String>, ctx: Option<String>) -> i32 {
    match query {
        Some(q) => {
            let r = ctl("/close_page", with_ctx(json!({"query": q}), ctx));
            println!("closed tab {}", r["closed"].as_str().unwrap_or_default());
        }
        None => {
            let r = ctl("/close_ctx", with_ctx(json!({}), ctx));
            println!(
                "closed ctx {}",
                repr(r["closed"].as_str().unwrap_or_default())
            );
        }
    }
    0
}

fn vault(ctx: Option<String>) -> i32 {
    let mut body = json!({});
    if let Some(c) = ctx {
        body["ctx"] = json!(c);
    }
    let r = ctl("/vault", body);
    println!(
        "opened vault in ctx {} (port {})",
        repr(r["ctx"].as_str().unwrap_or_default()),
        r["port"].as_u64().unwrap_or(0)
    );
    0
}

fn conf(ctx: &str, ext: Option<String>) -> i32 {
    let mut body = json!({"ctx": ctx});
    // Python resolved the spellings CLI-side: default -> clear
    if let Some(e) = ext {
        let e = if matches!(e.to_lowercase().as_str(), "default" | "") {
            String::new()
        } else {
            e
        };
        body["extensions"] = json!(e);
    }
    let r = ctl("/conf", body);
    // The proxy is not per-context: it is one `browser { proxy … }` in
    // config.kdl, shared by every window (routing belongs to sing-box).
    let proxy = r["proxy"].as_str().unwrap_or("(none — direct)");
    let ext = r["extensions"].as_str().unwrap_or("(default)");
    println!("ctx {}: proxy={proxy}  extensions={ext}", repr(ctx));
    println!("  proxy lives in config.kdl: browser {{ proxy \"127.0.0.1:7890\" }}");
    0
}

fn col(action: &str, site: Option<String>) -> i32 {
    match action {
        "remember" => {
            let r = ctl("/col", json!({"action": "remember"}));
            println!(
                "remembered {}: {:.3} -> {}",
                r["site"].as_str().unwrap_or_default(),
                r["measured"].as_f64().unwrap_or_default(),
                r["band"].as_str().unwrap_or_default()
            );
        }
        _ => {
            let body = match site {
                Some(s) => json!({"action": "show", "site": s}),
                None => json!({"action": "show"}),
            };
            let r = ctl("/col", body);
            let rows = r["widths"].as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                println!("no remembered column widths");
            }
            for row in rows {
                println!(
                    "  {:<28} {}",
                    row["site"].as_str().unwrap_or_default(),
                    row["band"].as_str().unwrap_or_default()
                );
            }
        }
    }
    0
}

fn tag(action: &str, tag_id: Option<String>, page_id: Option<String>) -> i32 {
    match action {
        "init" => {
            let r = ctl("/tag_seed", json!({}));
            println!(
                "tag forest seeded ({} new nodes, idempotent)",
                r["seeded"].as_u64().unwrap_or(0)
            );
        }
        "add" | "remove" => {
            let Some(raw_id) = tag_id else {
                println!("tag add/remove needs a tag_id");
                return 1;
            };
            // A leading '-' is tolerated by the old python CLI, but the id
            // itself must be a plain number: parse the signed-stripped form
            // ONCE and use the result (the previous shape validated one parse
            // and unwrapped another, so "-5" passed the check and panicked on
            // the parse below).
            let Ok(id) = raw_id.strip_prefix('-').unwrap_or(&raw_id).parse::<u64>() else {
                println!("invalid tag_id {}", repr(&raw_id));
                return 1;
            };
            let mut body = json!({"tag_id": id, "on": action == "add"});
            if let Some(p) = page_id {
                match p.parse::<u64>() {
                    Ok(v) => body["page_id"] = json!(v),
                    Err(_) => {
                        println!(
                            "no page to tag (focused window is not a mudra page, or page_id is invalid)"
                        );
                        return 1;
                    }
                }
            }
            match ctl_soft("/tag_set", body) {
                Ok(r) => {
                    let verb = if action == "add" {
                        "assigned"
                    } else {
                        "removed"
                    };
                    println!(
                        "{verb} tag {} -> {} (page#{})",
                        r["tag"].as_str().unwrap_or_default(),
                        r["label"].as_str().unwrap_or_default(),
                        r["page_id"].as_u64().unwrap_or(0)
                    );
                }
                Err(e) => {
                    if e.starts_with("tag ")
                        || e.starts_with("page ")
                        || e.contains("focused window")
                    {
                        // Python printed these lookup failures, not mudrad errors
                        println!("{e}");
                    } else {
                        eprintln!("mudrad: {e}");
                    }
                    return 1;
                }
            }
        }
        _ => return 1,
    }
    0
}

fn ui() -> i32 {
    let r = ctl("/panel", json!({"action": "focus"}));
    if let Some(w) = r["focused"].as_u64() {
        println!("mudra panel: focused existing window #{w}");
    } else {
        println!(
            "mudra panel: http://127.0.0.1:9299/ (pid {})",
            r["spawned"].as_u64().unwrap_or(0)
        );
    }
    0
}

/// ns 10: the managed half of the adblock extension's rules. `add` upserts on
/// the filter string (a bare host is refused with the `||host^` spelling rather
/// than stored as a rule that matches nothing), `ls` prints id/flag/filter/note,
/// `rm` deletes. The extension picks the change up on its next `/adblock` poll.
fn adblock(action: &str, filter: Option<String>, note: Option<String>, disable: bool) -> i32 {
    match action {
        "ls" | "list" => {
            let r = ctl("/adblock_list", json!({}));
            let rules = r["rules"].as_array().cloned().unwrap_or_default();
            if rules.is_empty() {
                println!("no ad filters (the extension's built-in ruleset still applies)");
                return 0;
            }
            for rule in rules {
                let flag = if rule["enabled"].as_u64().unwrap_or(0) == 1 {
                    "on"
                } else {
                    "off"
                };
                let note = rule["note"].as_str().unwrap_or_default();
                println!(
                    "{} {} {} {}",
                    rule["id"],
                    flag,
                    rule["filter"].as_str().unwrap_or_default(),
                    note
                );
            }
            0
        }
        "rm" | "delete" => {
            let Some(filter) = filter else {
                eprintln!("adblock rm needs a filter");
                return 1;
            };
            let r = ctl("/adblock_delete", json!({ "filter": filter }));
            if r["deleted"].as_bool().unwrap_or(false) {
                println!("removed {filter}");
                0
            } else {
                println!("no such filter: {filter}");
                1
            }
        }
        "add" | "set" => {
            let Some(filter) = filter else {
                eprintln!("adblock add needs a filter (a DNR urlFilter, e.g. '||ads.example^')");
                return 1;
            };
            let mut body = json!({ "filter": filter });
            if let Some(n) = note {
                body["note"] = json!(n);
            }
            if disable {
                body["enabled"] = json!(0);
            }
            let r = ctl("/adblock_set", body);
            if r["ok"].as_bool() == Some(false) {
                eprintln!("{}", r["err"].as_str().unwrap_or("adblock add failed"));
                return 1;
            }
            println!(
                "filter {} {} id={} (the extension picks it up on its next poll)",
                r["filter"].as_str().unwrap_or_default(),
                if r["created"].as_bool().unwrap_or(false) { "added" } else { "updated" },
                r["id"].as_u64().unwrap_or(0),
            );
            0
        }
        other => {
            eprintln!("unknown adblock action {other:?} (add|ls|rm)");
            1
        }
    }
}

/// `@require <url>` — fetch and place the library ahead of the script, the way
/// Tampermonkey does at install time. Done in the CLI because it is a plain
/// blocking process: the daemon would have to do it inside an async verb holding
/// the store lock, and the page cannot do it synchronously at all.
fn inline_requires(code: &str) -> Result<String, String> {
    let mut libs = String::new();
    for line in code.lines() {
        let t = line.trim().trim_start_matches("//").trim();
        let Some(rest) = t.strip_prefix("@require") else {
            continue;
        };
        let url = rest.trim();
        if !url.starts_with("http") {
            continue;
        }
        let text = reqwest::blocking::get(url)
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|e| format!("@require {url}: {e}"))?
            .text()
            .map_err(|e| format!("@require {url}: {e}"))?;
        libs.push_str(&format!("// ---- @require {url} (inlined when stored) ----\n{text}\n"));
    }
    if libs.is_empty() {
        Ok(code.to_string())
    } else {
        Ok(format!("{libs}\n{code}"))
    }
}

/// ns 9: the hook surface. `set` takes the code inline (`--code`) or from a
/// file (`--file`, the ergonomic form for real hooks); an absent field keeps
/// its stored value server-side, so `--matches`/`--enable`/`--disable` are
/// all optional. `ls` prints name/flag/scope; `rm` deletes by name.
fn hook(
    action: &str,
    name: Option<String>,
    code: Option<String>,
    file: Option<String>,
    matches: Option<String>,
    enable: bool,
    disable: bool,
) -> i32 {
    match action {
        "ls" | "list" => {
            let r = ctl("/hook_list", json!({}));
            let hooks = r["hooks"].as_array().cloned().unwrap_or_default();
            if hooks.is_empty() {
                println!("no hooks");
                return 0;
            }
            for h in hooks {
                let name = h["name"].as_str().unwrap_or_default();
                let scope = h["scope"].as_str().unwrap_or_default();
                let scope = if scope.is_empty() {
                    h["matches"].as_str().unwrap_or_default()
                } else {
                    scope
                };
                let at = h["run_at"].as_str().unwrap_or("document-start");
                let flag = if h["enabled"].as_u64().unwrap_or(0) == 1 {
                    "on"
                } else {
                    "off"
                };
                let bytes = h["code"].as_str().unwrap_or_default().len();
                println!("{} {} {} {} {} ({}B)", h["id"], name, flag, scope, at, bytes);
            }
            0
        }
        "rm" | "delete" => {
            let Some(name) = name else {
                eprintln!("hook rm needs a name");
                return 1;
            };
            let r = ctl("/hook_delete", json!({ "name": name }));
            if r["deleted"].as_bool().unwrap_or(false) {
                println!("removed hook '{name}'");
                0
            } else {
                println!("no hook '{name}'");
                1
            }
        }
        "set" => {
            let Some(name) = name else {
                eprintln!("hook set needs a name");
                return 1;
            };
            let src = match file {
                Some(p) => match std::fs::read_to_string(&p) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("hook set: {p}: {e}");
                        return 1;
                    }
                },
                None => code.unwrap_or_default(),
            };
            // Greasemonkey's @require, resolved here and not in the page: the
            // host has the network, the page has a synchronous-fetch problem
            // (and CSP). Inlined once at store time, so what the daemon holds
            // is exactly what runs.
            let src = if src.trim().is_empty() {
                src
            } else {
                match inline_requires(&src) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("hook set: {e}");
                        return 1;
                    }
                }
            };
            let mut body = json!({ "name": name });
            if !src.trim().is_empty() {
                body["code"] = json!(src);
            }
            if let Some(m) = matches {
                body["matches"] = json!(m);
            }
            if disable {
                body["enabled"] = json!(0);
            } else if enable {
                body["enabled"] = json!(1);
            }
            let r = ctl("/hook_set", body);
            let id = r["id"].as_u64().unwrap_or(0);
            let verb = if r["created"].as_bool().unwrap_or(false) {
                "created"
            } else {
                "updated"
            };
            println!(
                "hook '{name}' {verb} id={id} enabled={} injected={}",
                r["enabled"].as_u64().unwrap_or(0),
                r["injected"].as_u64().unwrap_or(0),
            );
            0
        }
        other => {
            eprintln!("unknown hook action {other:?} (set|ls|rm)");
            1
        }
    }
}
