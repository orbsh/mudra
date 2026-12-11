//! Markdown export — rules, host matching and the file on disk.
//!
//! The extension does the DOM half (only it can see the page); this side owns
//! what the page must not decide: where a file lands, what a title becomes, and
//! the frontmatter that keeps provenance. Rules are read from `config.kdl` per
//! request (three small files, human-paced), so an edit takes effect on the
//! next `m` without a daemon restart.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Where exports land when the config says nothing. `~` is expanded against
/// `HOME`; a relative path is taken as-is (the daemon's cwd).
/// Where the notes go when the config names no directory: `md/` under mudra's
/// own data directory, next to `thumbs/`. The daemon owns both — an exported
/// page is mudra's record of what it holds, not a file dropped somewhere in the
/// reader's home.
pub const SUBDIR: &str = "md";
const DEFAULT_CONTENT: &str = "article, main, [role=main]";
const DEFAULT_DROP: &str = "nav, aside, footer, header, form, .ad, [aria-hidden=true]";
/// Long enough for a headline, short enough that a file manager still shows
/// the end of the name.
const MAX_TITLE_CHARS: usize = 80;
const MAX_COLLISIONS: u32 = 999;

/// The rule shape the extension reads. Also the built-in fallback: a config
/// file that never mentions `export` still exports something reasonable.
pub fn defaults() -> Value {
    json!({
        "content": DEFAULT_CONTENT,
        "drop": DEFAULT_DROP,
        "images": "keep",
        "minWidth": 120,
        "minHeight": 120,
        "maxImages": 200,
        // shape: what the document looks like once it exists. These are the
        // fields a template (or a site, overriding its template) changes.
        "template": "article",
        "h1": false,
        "meta": "site",
        "links": "keep",
        "filename": "{title}",
    })
}

/// The rules for one url: defaults, then the global `export` scalars, then every
/// matching site rule from the broadest suffix to the longest — a rule on
/// `weixin.qq.com` shapes all its subdomains, and a rule on `mp.weixin.qq.com`
/// refines just that one. Then the managed table from the store does the same
/// thing once more on top (config file first, console second — the hand that
/// can only write files ships defaults, the hand that can click wins).
///
/// `dir` and `frontmatter` stay daemon-side — they never travel to the extension.
pub fn rules_for(cfg: &Value, url: &str, rows: &[mudra_store::ExtractRule]) -> Value {
    let mut out = defaults();
    if let Some(group) = cfg.get("extract").and_then(Value::as_object) {
        merge_rule(&mut out, group);
        if let (Some(sites), Some(host)) =
            (group.get("sites").and_then(Value::as_object), host_of(url))
        {
            let mut matched: Vec<(usize, &Value)> = sites
                .iter()
                .filter_map(|(name, rule)| {
                    let n = name.to_lowercase();
                    let hit = host == n || host.ends_with(&format!(".{n}"));
                    hit.then_some((n.len(), rule))
                })
                .collect();
            matched.sort_by_key(|(len, _)| *len);
            for (_, rule) in matched {
                if let Value::Object(rule) = rule {
                    merge_rule(&mut out, rule);
                }
            }
        }
    }
    if let Some(host) = host_of(url) {
        apply_store_rules(&mut out, &host, rows);
    }
    out
}

/// The managed table, applied over the config file: the template the site names
/// (or `article`), then the site's own overrides from the broadest suffix to the
/// longest. A site row that fills a field wins over its template's field; one
/// that leaves it empty keeps whatever the layer below said.
fn apply_store_rules(out: &mut Value, host: &str, rows: &[mudra_store::ExtractRule]) {
    let mut sites: Vec<&mudra_store::ExtractRule> = rows
        .iter()
        .filter(|r| r.enabled == 1)
        .filter(|r| {
            r.key.strip_prefix("site:").is_some_and(|name| {
                let n = name.to_lowercase();
                host == n || host.ends_with(&format!(".{n}"))
            })
        })
        .collect();
    sites.sort_by_key(|r| r.key.len());
    let template = sites
        .iter()
        .rev()
        .map(|r| r.template.as_str())
        .find(|t| !t.is_empty())
        .unwrap_or("article")
        .to_string();
    let key = format!("tpl:{template}");
    if let Some(t) = rows.iter().find(|r| r.key == key && r.enabled == 1) {
        merge_row(out, t);
    }
    out["template"] = json!(template);
    for r in sites {
        merge_row(out, r);
    }
}

/// Fields a row sets are written; empty text and zero numbers mean "not set
/// here" so a site that only changes `images` does not resend the selectors.
fn merge_row(dst: &mut Value, r: &mudra_store::ExtractRule) {
    let Value::Object(dst) = dst else { return };
    for (key, value) in [
        ("content", &r.content),
        ("drop", &r.drop),
        ("images", &r.images),
        ("links", &r.links),
        ("meta", &r.meta),
        ("filename", &r.filename),
    ] {
        if !value.is_empty() {
            dst.insert(key.to_string(), json!(value));
        }
    }
    if r.min_width != 0 {
        dst.insert("minWidth".to_string(), json!(r.min_width));
    }
    if r.h1 != 0 {
        dst.insert("h1".to_string(), json!(true));
    }
}

/// Copy only the keys a rule may carry. Absent fields keep the layer below —
/// a site that changes `images` must not reset the global `drop`.
fn merge_rule(dst: &mut Value, rule: &serde_json::Map<String, Value>) {
    let Value::Object(dst) = dst else { return };
    for key in [
        "content",
        "drop",
        "images",
        "minWidth",
        "minHeight",
        "maxImages",
    ] {
        if let Some(v) = rule.get(key) {
            dst.insert(key.to_string(), v.clone());
        }
    }
}

/// The configured directory: `~` expanded, a relative path resolved against
/// home (the same rule as the history interchange — the daemon's cwd is
/// nobody's idea of "here"), defaulted and never empty.
/// The least text worth a note. An extractor that found almost nothing did not
/// find a document: it found a login wall, a captcha, a "please enable
/// JavaScript" interstitial or an error page, and saving that writes a note the
/// reader has to notice and delete. `extract { minChars 0 }` turns the floor off.
pub fn min_chars(cfg: &Value) -> usize {
    cfg.get("extract")
        .and_then(|e| e.get("minChars"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(MIN_CHARS)
}

/// Small enough that a one-paragraph page still passes, large enough that the
/// wall pages (a captcha reads as ~30 characters) do not.
pub const MIN_CHARS: usize = 120;

pub fn dir_of(cfg: &Value, data_dir: &Path) -> PathBuf {
    match cfg
        .get("extract")
        .and_then(|e| e.get("dir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => crate::interchange::resolve_path(raw).unwrap_or_else(|_| PathBuf::from(raw)),
        None => data_dir.join(SUBDIR),
    }
}

/// Hostname of an http(s) url: scheme and path off, userinfo and port off,
/// a trailing dot off, case folded. `None` for anything that is not a url —
/// the caller then falls back to "page" as the base name.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = if let Some(inner) = authority.strip_prefix('[') {
        inner.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// A title turned into a file name: filesystem metacharacters and whitespace
/// become one dash, runs collapse, the edges lose their dashes and dots, and
/// the result stops at `MAX_TITLE_CHARS`. Chinese is kept as-is (a title that
/// is already a name should not be transliterated).
pub fn slug(title: &str, url: &str) -> String {
    let trimmed = title.trim();
    let source = if trimmed.is_empty() {
        host_of(url).unwrap_or_else(|| "page".into())
    } else {
        trimmed.to_string()
    };
    let mut out = String::new();
    let mut last_dash = false;
    for c in source.chars() {
        let bad =
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
        let ch = if bad || c.is_whitespace() { '-' } else { c };
        if ch == '-' {
            if last_dash {
                continue;
            }
            last_dash = true;
        } else {
            last_dash = false;
        }
        out.push(ch);
        if out.chars().count() >= MAX_TITLE_CHARS {
            break;
        }
    }
    let out = out.trim_matches(|c: char| c == '-' || c == '.').to_string();
    if out.is_empty() { "page".into() } else { out }
}

/// Write one page under the configured directory and answer where it landed
/// (`display` shortens `$HOME` to `~` for the status bar). The file is built
/// beside the target and renamed, so a reader never sees a half-written page —
/// the same discipline as the history interchange.
pub fn write_page(
    cfg: &Value,
    data_dir: &Path,
    url: &str,
    title: &str,
    markdown: &str,
) -> Result<(PathBuf, String), String> {
    write_with(cfg, data_dir, url, title, markdown, &Value::Null, &defaults(), 0)
}

/// The same export, shaped by a rule set: the file name comes from the template's
/// pattern, and the frontmatter carries the page facts the template asked for
/// (`meta author, published, site`). What the template did not ask for stays out —
/// a document with fields nobody reads is a document nobody trusts.
pub fn write_with(
    cfg: &Value,
    data_dir: &Path,
    url: &str,
    title: &str,
    markdown: &str,
    meta: &Value,
    rules: &Value,
    id: u64,
) -> Result<(PathBuf, String), String> {
    let dir = dir_of(cfg, data_dir);
    // One page, one file: if an export of this page already exists, that path is
    // the page's copy and a re-export overwrites it (even if the title has moved
    // on — a renamed file would leave the old copy looking like a second page).
    let existing = find_for(&dir, id);
    let base = existing
        .as_ref()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| page_base(id, rules, title, url));
    let mut body = String::new();
    if frontmatter(cfg) {
        body.push_str("---\n");
        body.push_str(&format!("title: \"{}\"\n", yaml_title(title)));
        if !url.trim().is_empty() {
            body.push_str(&format!("url: {}\n", url.trim()));
        }
        for field in ["author", "published", "site"] {
            let asked = rules
                .get("meta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .split(',')
                .any(|f| f.trim() == field);
            let value = meta.get(field).and_then(Value::as_str).unwrap_or("").trim();
            if asked && !value.is_empty() {
                body.push_str(&format!("{}: {}\n", field, yaml_title(value)));
            }
        }
        body.push_str(&format!(
            "exported: {}\n",
            crate::interchange::rfc3339(crate::watch::now_ms())
        ));
        body.push_str("---\n\n");
    }
    body.push_str(markdown.trim_end());
    body.push('\n');
    // An existing copy is overwritten in place: the page's file is the page's, and
    // a second file numbered `-2` would read as a second page.
    let (path, _) = match existing {
        Some(path) => {
            put_file(&path, &body)?;
            (path.clone(), String::new())
        }
        None => write_at(&dir, &base, &body)?,
    };
    Ok((path.clone(), crate::interchange::display_path(&path)))
}

/// Write beside the target and rename over it: a reader never sees half a file.
fn put_file(path: &Path, body: &str) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export.md".into());
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, body).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A document the caller wrote: no frontmatter of ours is added, because its head
/// is its own. With `path` the file is overwritten in place (a brief that got
/// rewritten is the same brief, and the same row); without it the document lands
/// under the export directory next to the other notes.
pub fn write_document(
    cfg: &Value,
    data_dir: &Path,
    title: &str,
    text: &str,
    path: Option<&Path>,
) -> Result<(PathBuf, String), String> {
    let body = format!("{}\n", text.trim_end());
    if let Some(p) = path {
        if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{}: not a file name", p.display()))?;
        let tmp = p.with_file_name(format!(".{name}.tmp"));
        std::fs::write(&tmp, &body).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))?;
        return Ok((p.to_path_buf(), crate::interchange::display_path(p)));
    }
    let dir = dir_of(cfg, data_dir);
    write_at(&dir, &slug(title, ""), &body)
}

/// `<id>-<what the template said>`. The id leads because it is the one part that
/// cannot drift: a page is one file for its whole life, and finding that file again
/// is reading a prefix, not consulting a record that can fall out of step with the
/// disk.
fn page_base(id: u64, rules: &Value, title: &str, url: &str) -> String {
    let rest = file_base(rules, title, url);
    if id == 0 {
        rest
    } else {
        format!("{id}-{rest}")
    }
}

/// The file an export of this page would be, by looking rather than by remembering:
/// `<id>.md` or `<id>-<anything>.md` in `dir` (the export directory, wherever the
/// config put it).
pub fn find_for(dir: &Path, id: u64) -> Option<PathBuf> {
    if id == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let head = format!("{id}-");
    let exact = format!("{id}.md");
    let mut found: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let hit = name == exact || (name.starts_with(&head) && name.ends_with(".md"));
        if hit {
            found = Some(entry.path());
            break;
        }
    }
    found
}

/// The file name from the template's pattern: `{title}` (slugged), `{date}`
/// (yyyy-mm-dd), `{host}`. A pattern that leaves all three out, or whose result is
/// empty, is treated as absent — an export with no name cannot be found again.
pub fn file_base(rules: &Value, title: &str, url: &str) -> String {
    let pattern = rules
        .get("filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if pattern.is_empty() {
        return slug(title, url);
    }
    let date = crate::interchange::rfc3339(crate::watch::now_ms());
    let date = date.get(..10).unwrap_or_default().to_string();
    let host = host_of(url).unwrap_or_else(|| "page".into());
    let mut out = String::new();
    let mut used = false;
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find('}') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        match &tail[1..end] {
            "title" => {
                out.push_str(&slug(title, url));
                used = true;
            }
            "date" => {
                out.push_str(&date);
                used = true;
            }
            "host" => {
                out.push_str(&host);
                used = true;
            }
            other => {
                // an unknown field is left as written: the name shows what the
                // template asked for instead of quietly eating it
                out.push('{');
                out.push_str(other);
                out.push('}');
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    let cleaned = name_chars(&out);
    if !used || cleaned.is_empty() {
        return slug(title, url);
    }
    cleaned
}

/// A file name a person can read: letters, digits, `-` and `_` survive, every run
/// of anything else becomes one `-`. Not `slug`: that lowercases and drops the
/// separators a date pattern needs.
fn name_chars(s: &str) -> String {
    let mut out = String::new();
    let mut pending = false;
    for c in s.chars() {
        if c.is_alphanumeric() || c == '_' {
            if pending && !out.is_empty() {
                out.push('-');
            }
            pending = false;
            out.push(c);
        } else if c == '-' && !out.is_empty() {
            out.push('-');
            pending = false;
        } else {
            pending = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Write `body` as `<dir>/<base>.md`, numbering collisions. Built beside the
/// target and renamed, so a reader never sees a half-written file.
fn write_at(dir: &Path, base: &str, body: &str) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut path = dir.join(format!("{base}.md"));
    let mut n = 2u32;
    while path.exists() {
        if n > MAX_COLLISIONS {
            return Err(format!("{base}: too many files with this name"));
        }
        path = dir.join(format!("{base}-{n}.md"));
        n += 1;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "page.md".into());
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, body).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path.clone(), crate::interchange::display_path(&path)))
}

/// Every http(s) link in a markdown document, in order, each with the text the
/// document gave it. `[text](url)`, an autolink `<url>` and a bare url are the
/// same thing to a reader, so they are the same thing here.
///
/// Deliberately not a markdown parser: a brief is written by an agent and the
/// links in it are the plain shapes. Code is skipped, though — a url inside a
/// fence or a backtick span is something to read, not something to open. Nested
/// brackets (`[a [b]](url)`) and a url with a literal `)` in it stay outside.
pub fn links_in(markdown: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let bytes = markdown.as_bytes();
    let code = code_mask(markdown);
    let mut i = 0;
    while i < bytes.len() {
        // `i` walks characters, not bytes: a link scan that stepped by byte would
        // slice inside a Chinese character and panic
        let step = markdown[i..].chars().next().map_or(1, char::len_utf8);
        if code[i] {
            i += step;
            continue;
        }
        let rest = &markdown[i..];
        if bytes[i] == b'[' {
            if let Some((text, url, used)) = md_link(rest) {
                push_link(&mut out, &mut seen, &text, &url);
                i += used;
                continue;
            }
        } else if bytes[i] == b'<' {
            if let Some((url, used)) = angle_link(rest) {
                push_link(&mut out, &mut seen, "", &url);
                i += used;
                continue;
            }
        } else if rest.starts_with("http://") || rest.starts_with("https://") {
            let (url, used) = bare_link(rest);
            push_link(&mut out, &mut seen, "", &url);
            i += used;
            continue;
        }
        i += step;
    }
    out
}

/// Where the code is: fenced blocks (``` or ~~~, closed by the same run) and
/// backtick spans. Marked per byte so the link scan keeps its own indexes.
fn code_mask(md: &str) -> Vec<bool> {
    let b = md.as_bytes();
    let mut mask = vec![false; b.len()];
    let mut fence: Option<(u8, usize)> = None;
    let mut i = 0;
    while i < b.len() {
        let at_line_start = i == 0 || b[i - 1] == b'\n';
        if at_line_start && (b[i] == b'`' || b[i] == b'~') {
            let run = b[i..].iter().take_while(|c| **c == b[i]).count();
            if run >= 3 {
                match fence {
                    Some((ch, n)) if ch == b[i] && n == run => fence = None,
                    Some(_) => {}
                    None => fence = Some((b[i], run)),
                }
                for m in mask.iter_mut().take(i + run).skip(i) {
                    *m = true;
                }
                i += run;
                continue;
            }
        }
        if fence.is_some() {
            mask[i] = true;
            i += 1;
            continue;
        }
        if b[i] == b'`' {
            let run = b[i..].iter().take_while(|c| **c == b'`').count();
            let mut j = i + run;
            let mut close = None;
            while j < b.len() {
                if b[j] == b'`' {
                    let n = b[j..].iter().take_while(|c| **c == b'`').count();
                    if n == run {
                        close = Some(j);
                        break;
                    }
                    j += n;
                    continue;
                }
                j += 1;
            }
            if let Some(end) = close {
                for m in mask.iter_mut().take(end + run).skip(i) {
                    *m = true;
                }
                i = end + run;
                continue;
            }
        }
        i += 1;
    }
    mask
}

fn push_link(
    out: &mut Vec<(String, String)>,
    seen: &mut std::collections::HashSet<String>,
    text: &str,
    url: &str,
) {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    // a url that ends a sentence keeps the sentence's full stop out of the link
    let url = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']);
    if url.len() < 8 || !seen.insert(url.to_string()) {
        return;
    }
    out.push((text.trim().to_string(), url.to_string()));
}

/// `[text](url)` at the start of `s`; answers what was consumed.
fn md_link(s: &str) -> Option<(String, String, usize)> {
    let close = s.find("](")?;
    let text = &s[1..close];
    if text.contains('[') {
        return None;
    }
    let rest = &s[close + 2..];
    let end = rest.find(')')?;
    // `](url "title")`: the title is not part of the url
    let url = rest[..end].split_whitespace().next().unwrap_or("");
    Some((text.to_string(), url.to_string(), close + 2 + end + 1))
}

fn angle_link(s: &str) -> Option<(String, usize)> {
    let end = s[1..].find('>')? + 1;
    let inner = &s[1..end];
    if inner.starts_with("http://") || inner.starts_with("https://") {
        Some((inner.to_string(), end + 1))
    } else {
        None
    }
}

fn bare_link(s: &str) -> (String, usize) {
    let end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | ')' | ']' | '(' | '['))
        .unwrap_or(s.len());
    // a trailing `)` is the sentence's, not the url's — but a url may carry a
    // balanced pair (`.../Foo_(bar)`), and that one is kept
    (s[..end].to_string(), end)
}

fn frontmatter(cfg: &Value) -> bool {
    cfg.get("extract")
        .and_then(|e| e.get("frontmatter"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// A YAML double-quoted scalar: backslashes and quotes escaped, line breaks
/// collapsed (a title is one line even when the page's is not).
fn yaml_title(title: &str) -> String {
    title
        .trim()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r', '\t'], " ")
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[test]
    fn a_page_is_one_file_and_a_re_export_overwrites_it() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let dir = tmp.path().join("notes");
        let cfg = json!({"extract": {"dir": dir.to_string_lossy(), "frontmatter": false}});
        let rules = json!({"filename": "{title}"});
        let (first, _) = write_with(
            &cfg, tmp.path(), "https://a.test/x", "A", "one body long enough here for the test",
            &Value::Null, &rules, 42,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            first.file_name().unwrap().to_string_lossy(),
            "42-A.md",
            "the id leads: this is how the copy is found again"
        );

        // same page, a different title: the copy keeps its first name rather than
        // leaving a second file that looks like a second page
        let (again, _) = write_with(
            &cfg, tmp.path(), "https://a.test/x", "A renamed", "two body long enough here for it",
            &Value::Null, &rules, 42,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(again, first);
        assert_eq!(find_for(&dir, 42), Some(first.clone()));
        let files = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
            .count();
        assert_eq!(files, 1, "one page, one file");
    }

    #[test]
    fn a_deleted_file_is_no_longer_a_copy() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let dir = tmp.path().join("notes");
        let cfg = json!({"extract": {"dir": dir.to_string_lossy(), "frontmatter": false}});
        let (path, _) = write_with(
            &cfg, tmp.path(), "https://b.test/y", "B", "body long enough here for the test",
            &Value::Null, &json!({}), 7,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        std::fs::remove_file(&path).unwrap();
        assert!(find_for(&dir, 7).is_none(), "found by looking, so a missing file is a miss");
        assert!(find_for(&dir, 99).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> Value {
        crate::config::parse(text).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_brief_s_links_come_out_in_order() {
        let md = "# done\n\n- [Rust 2026](https://blog.rust-lang.org/2026/01/01/x.html)\n- <https://a.test/auto>\n- see https://b.test/bare.\n- [again](https://blog.rust-lang.org/2026/01/01/x.html)\n- [rel](./local.md)\n\n```\nhttps://c.test/in-code\n```\n";
        let links = links_in(md);
        let urls: Vec<&str> = links.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://blog.rust-lang.org/2026/01/01/x.html",
                "https://a.test/auto",
                "https://b.test/bare",
            ],
            "in order, deduped, punctuation off the end; a relative link is not a page \
             and a url in a fence is not a link"
        );
        assert_eq!(links[0].0, "Rust 2026", "the text the brief gave it");
        assert_eq!(links[1].0, "", "an autolink has no text of its own");
    }

    #[test]
    fn notes_land_under_the_data_directory_by_default() {
        // The daemon owns the store, the pictures and the notes: `md/` sits next
        // to `thumbs/` unless the config names somewhere else.
        let data = std::path::Path::new("/data/mudra");
        assert_eq!(dir_of(&json!({}), data), data.join("md"));
        let set = cfg("extract {\n    dir \"/tmp/notes\"\n}\n");
        assert_eq!(dir_of(&set, data), std::path::PathBuf::from("/tmp/notes"));
    }

    #[test]
    fn defaults_apply_when_the_group_is_absent() {
        let rules = rules_for(&json!({}), "https://example.com/x", &[]);
        assert_eq!(rules["content"], json!(DEFAULT_CONTENT));
        assert_eq!(rules["images"], json!("keep"));
        assert_eq!(rules["minWidth"], json!(120));
    }

    #[test]
    fn a_site_rule_overrides_only_the_fields_it_names() {
        let c = cfg(r##"extract {
                content "main"
                images "keep"
                "mp.weixin.qq.com" { content "#js_content"; images "drop" }
            }"##);
        let rules = rules_for(&c, "https://mp.weixin.qq.com/s/abc", &[]);
        assert_eq!(rules["content"], json!("#js_content"));
        assert_eq!(rules["images"], json!("drop"));
        // untouched fields keep the global value
        assert_eq!(rules["minWidth"], json!(120));
        assert_eq!(rules["drop"], json!(DEFAULT_DROP));
    }

    #[test]
    fn a_managed_template_is_what_the_site_names_and_a_site_row_wins_over_it() {
        // The config file ships nothing here: this is the console's table, and it
        // has to be able to say "wechat looks like this" without a rebuild.
        let c = cfg("extract {}");
        let rows = vec![
            mudra_store::ExtractRule {
                key: "tpl:wechat".into(),
                content: "#js_content".into(),
                images: "drop".into(),
                meta: "author, published".into(),
                filename: "{date}-{title}".into(),
                h1: 1,
                enabled: 1,
                ..Default::default()
            },
            mudra_store::ExtractRule {
                key: "site:mp.weixin.qq.com".into(),
                template: "wechat".into(),
                enabled: 1,
                ..Default::default()
            },
        ];
        let rules = rules_for(&c, "https://mp.weixin.qq.com/s/abc", &rows);
        assert_eq!(rules["template"], json!("wechat"));
        assert_eq!(rules["content"], json!("#js_content"));
        assert_eq!(rules["images"], json!("drop"));
        assert_eq!(rules["meta"], json!("author, published"));
        assert_eq!(rules["filename"], json!("{date}-{title}"));
        assert_eq!(rules["h1"], json!(true));

        // a host that binds nothing gets the built-in template and the defaults
        let other = rules_for(&c, "https://example.com/x", &rows);
        assert_eq!(other["template"], json!("article"));
        assert_eq!(other["content"], json!(DEFAULT_CONTENT));

        // and the site row's own fields beat its template's
        let mut narrow = rows.clone();
        narrow.push(mudra_store::ExtractRule {
            key: "site:mp.weixin.qq.com".into(),
            template: "wechat".into(),
            images: "keep".into(),
            enabled: 1,
            ..Default::default()
        });
        let rules = rules_for(&c, "https://mp.weixin.qq.com/s/abc", &narrow);
        assert_eq!(rules["images"], json!("keep"), "the site's field wins");
        assert_eq!(
            rules["content"],
            json!("#js_content"),
            "the template still supplies what the site left out"
        );
    }

    #[test]
    fn site_rules_stack_from_broad_to_specific() {
        let c = cfg(r##"extract {
                "weixin.qq.com" { images "drop" }
                "mp.weixin.qq.com" { content "#js_content" }
            }"##);
        let rules = rules_for(&c, "https://mp.weixin.qq.com/s/abc", &[]);
        assert_eq!(rules["content"], json!("#js_content"));
        // the shorter rule still applies for the field the longer one omits
        assert_eq!(rules["images"], json!("drop"));
        // and a sibling host only gets the shorter one
        let other = rules_for(&c, "https://open.weixin.qq.com/x", &[]);
        assert_eq!(other["images"], json!("drop"));
        assert_eq!(other["content"], json!(DEFAULT_CONTENT));
    }

    #[test]
    fn non_matching_hosts_and_bare_urls_fall_back_to_defaults() {
        let c = cfg(r#"extract { "example.com" { images "drop" } }"#);
        assert_eq!(
            rules_for(&c, "https://notexample.com/x", &[])["images"],
            json!("keep")
        );
        assert_eq!(rules_for(&c, "not a url", &[])["images"], json!("keep"));
    }

    #[test]
    fn host_parsing_strips_scheme_userinfo_port_and_a_trailing_dot() {
        assert_eq!(
            host_of("https://user:pw@EXAMPLE.com.:8443/a?b#c").as_deref(),
            Some("example.com")
        );
        assert_eq!(host_of("http://[::1]:8899/x").as_deref(), Some("::1"));
        assert_eq!(host_of("about:blank"), None);
    }

    #[test]
    fn titles_become_safe_bounded_names() {
        assert_eq!(
            slug("Hello / world: a*test?", "https://x/"),
            "Hello-world-a-test"
        );
        assert_eq!(
            slug("   ", "https://news.ycombinator.com/item"),
            "news.ycombinator.com"
        );
        assert_eq!(slug("..--", "https://x/"), "page");
        let long = "字".repeat(200);
        assert_eq!(slug(&long, "https://x/").chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn write_page_creates_the_dir_adds_frontmatter_and_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let target = dir.path().join("notes");
        let c = json!({"extract": {"dir": target.to_string_lossy()}});
        // the data dir is where the export record lives, so it must be real too
        let data = dir.path().join("data");
        let (first, _) = write_page(&c, &data, "https://example.com/a", "A page", "body\n")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            first
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .as_deref(),
            Some("A-page.md")
        );
        let text = std::fs::read_to_string(&first).unwrap_or_else(|e| panic!("{e}"));
        assert!(text.starts_with("---\ntitle: \"A page\"\nurl: https://example.com/a\nexported: "));
        assert!(text.ends_with("---\n\nbody\n"));
        let (second, _) = write_page(&c, &data, "https://example.com/a", "A page", "more\n")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            second
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .as_deref(),
            Some("A-page-2.md")
        );
    }

    #[test]
    fn a_template_names_the_file_and_picks_the_frontmatter_fields() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let dir = tmp.path().join("notes");
        let data = tmp.path().join("data");
        let cfg = json!({"extract": {"dir": dir.to_string_lossy()}});
        let rules = json!({"filename": "{date}-{host}-{title}", "meta": "author, published"});
        let meta = json!({
            "author": "张三", "published": "2026-12-10T08:00:00Z", "site": "example.com",
        });
        let (path, _) = write_with(
            &cfg, &data, "https://example.com/a/b", "一篇 长文", "正文内容够长了不会被拒", &meta, &rules, 314,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("314-20"), "{name}");
        assert!(name.contains("example-com"), "{name}");
        assert!(name.contains("一篇-长文"), "{name}");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(text.contains("author: 张三"), "{text}");
        assert!(text.contains("published: 2026-12-10T08:00:00Z"), "{text}");
        assert!(!text.contains("site: "), "not asked for, not written: {text}");
        assert!(text.contains("url: https://example.com/a/b"), "{text}");

        // a template that asks for nothing gets the plain name
        assert_eq!(file_base(&json!({"filename": "{nope}"}), "标题", "https://x/y"), "标题");
        assert_eq!(file_base(&json!({}), "标题", "https://x/y"), "标题");
    }

    #[test]
    fn frontmatter_can_be_switched_off() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let c = json!({"extract": {"dir": dir.path().to_string_lossy(), "frontmatter": false}});
        let data = dir.path().join("data");
        let (path, _) = write_page(&c, &data, "https://example.com/a", "Plain", "body")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(std::fs::read_to_string(path).unwrap_or_default(), "body\n");
    }

    #[test]
    fn tilde_expands_against_home() {
        let home = std::env::var("HOME").unwrap_or_default();
        let p = dir_of(&json!({"extract": {"dir": "~/notes/x"}}), std::path::Path::new("/data"));
        assert!(p.starts_with(&home), "{p:?} not under {home}");
    }
}
