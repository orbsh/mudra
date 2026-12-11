//! mudra-store — the okm collection layer for mudrad, implementing the
//! layout contract in `docs/SCHEMA.md` (R1 acceptance spec).
//!
//! Namespaces follow the SCHEMA declaration order. The page_tag link is a
//! relation table of its own (ns 3): the pair is the key and the reverse read
//! is a lead face over the same bytes (okm ADR-0051 + ADR-0054), so neither
//! direction carries a copy of identity and no row has to be kept in step.
//!
//! Payload notes that bind to okm's field whitelist (u8/u16/u32/u64,
//! i8/i16/i32/i64, String, Bytes, [u8;N], Quant, VarInt, Enum, Offset):
//! there is no `bool` and no payload `Option`, so flags are `u8` 0/1 and
//! "absent" timestamps are the `0` sentinel (real epoch-zero is outside
//! the wall-clock domain).
//!
//! Engine note: `FjallStore` clones share the underlying keyspace
//! (Arc-inner), so one `Database` fans out to every `Collection` handle.
//!
//! Feature note: the `engine` feature (default) adds the fjall assembly
//! points and lifecycle. Without it (`default-features = false`, how the
//! wasm panel consumes this crate) the crate is the schema layer only —
//! keys, documents, junction type, index markers, ns constants — every
//! byte-level fact shared single-source with mudrad, no engine types
//! (fjall does not compile for wasm32).

use okm_core::{Bytes, DocumentEncode, KeyEncode, Quant};
#[cfg(feature = "engine")]
use okm_core::{Collection, FjallStore, PrefixProbe, parts};

#[cfg(feature = "engine")]
use std::path::Path;

#[cfg(feature = "engine")]
pub mod lifecycle;
#[cfg(feature = "engine")]
pub use lifecycle::{TargetInfo, UpsertMode};

/// The store's error: okm's own refusal (ADR-0037/0038), re-exported so
/// the store's signatures name one type.
///
/// Absence and failure are different answers: every read verb here
/// answers `StoreResult<Option<_>>` / `StoreResult<Vec<_>>`, and every
/// write verb answers `StoreResult<()>` or `StoreResult<bool>`. mudrad's
/// verb layer answers `Result<_, String>`, so the daemon maps this into
/// its own error at the boundary (`.map_err(err_text)?`) — the typed
/// refusal stays visible all the way to the HTTP edge.
#[cfg(feature = "engine")]
pub use okm_core::Error as StoreError;

/// `Result` in the store's spelling — see [`StoreError`].
#[cfg(feature = "engine")]
pub type StoreResult<T> = std::result::Result<T, StoreError>;

// ================= keys =================

/// Tag identity: surrogate id only (tree position lives on the row).
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct TagKey {
    pub id: u32,
}

/// Page identity: surrogate id.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct PageKey {
    pub id: u64,
}

/// Instance identity: surrogate id (profile is an attribute, not identity).
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct InstanceKey {
    pub id: u32,
}

/// SiteWidth identity: surrogate id (`site` is indexed, never a key).
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct SiteWidthKey {
    pub id: u32,
}

/// History identity: surrogate id (`url` is indexed, never key materialized).
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct HistoryKey {
    pub id: u64,
}

/// Event identity: surrogate id, monotone — the replay cursor domain
/// (ADR-extension-protocol §4: consumers own their cursor, the log never
/// reorders what the single writer assigned).
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct EventKey {
    pub id: u64,
}

/// Hook identity: surrogate id. `name` is the upsert identity (indexed),
/// never key materialized — the surrogate key discipline every table here
/// follows.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct HookKey {
    pub id: u64,
}

/// Ad-filter identity: surrogate id, `filter` is the upsert identity
/// (indexed) — same discipline as `HookKey`.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct AdRuleKey {
    pub id: u64,
}

/// State identity: a fixed slot from the closed set in [`state`].
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct StateKey {
    pub slot: u8,
}

// ================= Tag (ns 1) =================

/// Bare-name addressing is a func index: the query side calls the same
/// path, so normalization cannot drift between write and read.
fn tag_name(tag: &Tag) -> [String; 1] {
    [tag.name.clone()]
}

/// A tag-forest node. `parent_id = -1` is the root sentinel (no real
/// parent). Flags are u8 0/1. `rank` orders siblings (`0` = unranked).
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(TagKey)]
#[ok_ns(1)]
#[ok_index(by_parent { fields(parent_id) })]
#[ok_index(by_name { func(tag_name) })]
pub struct Tag {
    pub parent_id: i32,
    pub name: String,
    pub alias: String,
    pub isolated: u8,
    pub required: u8,
    pub hidden: u8,
    pub deleted: u8,
    pub rank: i32,
    pub note: String,
}

// ============ addressing text (shared by Page and History) ============

/// The address as a human types it: the scheme and a leading `www.` come
/// off; host, path and query stay ("github.com/orbsh", never
/// "https://www.github.com/orbsh"). This is the url half of every row's
/// addressing text. The scheme is the one part of a URL that says nothing
/// about *which* page it is — it is the same on every row, so as text it
/// can only add noise — and it is not something anyone types in the bar.
pub fn typing_surface(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.strip_prefix("www.").unwrap_or(rest).to_lowercase()
}

/// One row's addressing text as the two halves the laws consume: the
/// typing surface and the lowercased title. Containment and BM25 treat
/// the pair as one text (the counts are all that matters); the
/// subsequence leg keeps them apart, because a title match must keep the
/// head-anchor bonus it would lose behind a long url prefix.
fn addressing_parts(url: &str, title: &str) -> (String, String) {
    (typing_surface(url), title.to_lowercase())
}

/// The query side of both ranked lookups: lowercased, whitespace-split.
/// A token is whatever was typed, one character included — that is what
/// keeps recall free of a length floor.
fn query_tokens(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// BM25 over the query's tokens, matched by substring containment in each
/// row's addressing text (`addr` + `title`). One home for the law both
/// ranked lookups call.
///
/// The statistics are EXACT, not an index's approximation of them: the
/// caller's scan IS the corpus census, so `N`, `df` (rows containing the
/// token) and `avgdl` (mean addressing-text length) come from the rows in
/// hand — no counter stand-in, no average over the recalled set. Recall
/// is exact and floor-free as well: a row qualifies iff it contains a
/// token, so a query of any length is answerable, and the ranking is the
/// usual BM25 shape — how rare the token is (idf), how often it occurs
/// (tf), how long the text is.
///
/// `rows` is `(id, addr, title, addressing length)` — the length rides in the
/// row because both callers already have it (the history corpus stores it, the
/// page path measures it once) and the law needs it twice; the result is
/// `(id, score)` ordered by score desc, id asc (an explicit tiebreak — a caller
/// walking the ranking must not have its first hit depend on scan order), and
/// rows containing no token are absent: a candidate no leg recalled
/// contributes nothing to the fusion.
fn token_bm25(rows: &[(u64, &str, &str, f64, CharMask)], tokens: &[String]) -> Vec<(u64, f64)> {
    let n = rows.len() as f64;
    // each row carries its addressing-text length: the corpus stores it, and
    // the page path measures it once per call — measuring it twice inside the
    // score pass walked every character of the corpus twice per query
    let avgdl = if rows.is_empty() {
        1.0
    } else {
        rows.iter().map(|(_, _, _, dl, _)| *dl).sum::<f64>() / n
    };
    // one pass per token: tf is this row's occurrence count, df the corpus
    //
    // The mask prune is exact for this law as well: a row missing one of the
    // token's characters cannot contain the token, so the row's tf is zero and
    // it stays out of the candidate set — while `n` and `avgdl` still count it,
    // because the corpus statistics are the corpus's, not the candidates'.
    let qmask = tokens.iter().fold(0 as CharMask, |m, t| m | mask_of(t));
    let mut by_token: Vec<(f64, Vec<f64>)> = Vec::with_capacity(tokens.len());
    for tok in tokens {
        let needle = tok.as_bytes();
        let mut counts = Vec::with_capacity(rows.len());
        let mut df = 0.0;
        for (_, addr, title, _, mask) in rows {
            let tf = if mask & qmask != qmask {
                0.0
            } else {
                (count_occurrences(addr.as_bytes(), needle)
                    + count_occurrences(title.as_bytes(), needle)) as f64
            };
            if tf > 0.0 {
                df += 1.0;
            }
            counts.push(tf);
        }
        by_token.push((df, counts));
    }
    let mut scored: Vec<(u64, f64)> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, (id, _, _, dl, _))| {
            let mut score = 0.0;
            for (df, counts) in &by_token {
                if counts[i] > 0.0 {
                    score += okm_ngram::bm25_score(counts[i], *dl, avgdl, *df, n);
                }
            }
            (score > 0.0).then_some((*id, score))
        })
        .collect();
    // bounded depth: the caller only asks whether a row is recalled, and a
    // one-letter query recalls the corpus — the rest is ordered away in one
    // pass instead of being sorted (sorting it per keystroke was the cost)
    if scored.len() > LEG_DEPTH {
        scored.select_nth_unstable_by(LEG_DEPTH - 1, by_score);
        scored.truncate(LEG_DEPTH);
    }
    scored.sort_by(by_score);
    scored
}

// ================= Page (ns 2) =================

/// Target reverse lookup is a func index over the CDP string id
/// (`/open {tabId}` and `focus_page` resolve rows by it).
fn page_target(page: &Page) -> [String; 1] {
    [page.target_id.clone()]
}

/// Host substring of a URL — the site-width join key.
pub fn url_site(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    after_scheme.split('/').next().unwrap_or("").to_string()
}

/// An open (or historically closed) browser page.
///
/// Timestamps are u64 wall-clock millis with `0` = never/absent.
/// `deleted_at != 0` is the soft-delete marker; only closed pages may be
/// deleted (an app-layer rule — every read path carries the filter).
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(PageKey)]
#[ok_ns(2)]
#[ok_index(by_instance { fields(instance_id) })]
#[ok_index(by_parent { fields(parent_id) })]
#[ok_index(by_target { func(page_target) })]
pub struct Page {
    pub instance_id: u32,
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub position: u32,
    pub opened_at: u64,
    pub closed_at: u64,
    pub deleted_at: u64,
    pub parent_id: u64,
}

// ================= page_tag relation (ns 3) =================

/// Page↔Tag link: the pair IS the key (okm ADR-0051). `page` leads, so "tags
/// of a page" is one prefix read; the declared lead face orders the same key
/// bytes by `tag` for the reverse read, so `tag` is never copied into a
/// payload column and cannot disagree with the key.
/// Cross-tree multi-select = multiple links; within-tree single-select is
/// app law.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct PageTagKey {
    pub page: u64,
    pub tag: u32,
}

/// The link owns no payload: it exists, or it does not.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(PageTagKey)]
#[ok_ns(3)]
#[ok_lead(by_tag { fields(tag) })]
pub struct PageTag {}

// ================= Instance (ns 4) =================

fn instance_profile(inst: &Instance) -> [String; 1] {
    [inst.profile.clone()]
}

/// A chromium instance bound to one situation leaf. `running` is 0/1;
/// the row is advisory — `/proc` liveness probes are mudrad's job.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(InstanceKey)]
#[ok_ns(4)]
#[ok_index(by_profile { func(instance_profile) })]
pub struct Instance {
    pub profile: String,
    pub port: u32,
    pub pid: u32,
    pub running: u8,
    pub proxy: String,
    pub extensions: String,
}

// ================= SiteWidth (ns 5) =================

fn site_name(sw: &SiteWidth) -> [String; 1] {
    [sw.site.clone()]
}

/// Remembered window width per site. `site` stays a func index (variable
/// length, never key materialized); `proportion` is a 0..1 float on the
/// Quant fixed-point wire.
#[derive(DocumentEncode, Clone, PartialEq, Debug, Default)]
#[ok_ref(SiteWidthKey)]
#[ok_ns(5)]
#[ok_index(by_site { func(site_name) })]
pub struct SiteWidth {
    pub site: String,
    pub proportion: Quant<4>,
}

// ================= State (ns 6) =================

pub mod state {
    //! Closed slot set for the State collection. Slot ids are a
    //! persistent contract — append only, never renumber.
    pub const CURRENT_CONTEXT: u8 = 1;
    pub const WALKER_MODE: u8 = 2;
    pub const OP_MOD: u8 = 3;
    pub const SORT: u8 = 4;
    pub const DEV_MODE: u8 = 5;
    pub const EPOCH: u8 = 6;
    pub const PAGE_ID: u8 = 7;
    pub const TAG_ID: u8 = 8;
    pub const INSTANCE_ID: u8 = 9;
    pub const SITE_WIDTH_ID: u8 = 10;
    pub const PANEL_PID: u8 = 11;
    pub const HISTORY_ID: u8 = 12;
    pub const EVENT_ID: u8 = 13;
    pub const HOOK_ID: u8 = 14;
    pub const AD_RULE_ID: u8 = 15;
    pub const EXTRACT_RULE_ID: u8 = 16;
    pub const SETTING_ID: u8 = 17;
}

/// One opaque raw value per State slot (text settings, u64 counters, the
/// epoch). The slot decides the interpretation; the codec stays generic.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(StateKey)]
#[ok_ns(6)]
pub struct State {
    pub value: Bytes,
}

// ================= History (ns 7) =================

fn history_url(h: &History) -> [String; 1] {
    [h.url.clone()]
}

/// One open-history entry: an address-bar visit accumulator. `visits`
/// counts open-verb calls; `title` carries the last-known title for
/// candidate labels. One access method: `by_url` (keyed, variable length,
/// never key materialized) lets the write path find the row to bump by
/// exact url without a scan. The ranked read (`history_search`) has no
/// index on either half of its addressing text and cannot have one — see
/// [`HistoryIndex`], which is how that scan is paid for without touching
/// the engine per query.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(HistoryKey)]
#[ok_ns(7)]
#[ok_index(by_url { func(history_url) })]
pub struct History {
    pub url: String,
    pub title: String,
    pub visits: u64,
    pub last_at: u64,
}

// ================= History read model =================

/// One bit per ASCII byte value (0..=127): what an addressing text contains.
///
/// Both recall legs need every character of the query to be present — a
/// contained token has all of its characters in the row, and a found subsequence
/// is made of them — so a row whose mask lacks a query bit is not a cheaper
/// match, it is no match at all. The test is one AND, and it runs before any
/// string of the row is touched. Non-ASCII characters have no bit (they are
/// multi-byte UTF-8); a query carrying one is pruned on its ASCII side only,
/// which stays sound.
type CharMask = u128;

fn mask_of(s: &str) -> CharMask {
    let mut m: CharMask = 0;
    for b in s.bytes() {
        if b < 128 {
            m |= 1u128 << b;
        }
    }
    m
}

/// How many rows one recall leg may hand to the fusion.
///
/// The bar shows `limit` (≤50) rows, and the fusion only re-orders what the legs
/// recalled. A depth this far past the display is not a cutoff anyone can see;
/// it is what keeps a one-letter query — which recalls the whole corpus — from
/// sorting the whole corpus to pick thirty rows.
const LEG_DEPTH: usize = 1024;

/// Best score first, then id — one definition for every ranked leg, so no leg's
/// tiebreak can drift from another's.
fn by_score(a: &(u64, f64), b: &(u64, f64)) -> std::cmp::Ordering {
    b.1.partial_cmp(&a.1)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then(a.0.cmp(&b.0))
}

/// Non-overlapping occurrences of `needle` in `hay`, counted as bytes.
///
/// For valid UTF-8 this counts exactly what `str::matches(needle).count()`
/// counts (a multi-byte needle is still one contiguous byte run, and a match
/// never starts inside a character), while skipping the char-boundary
/// machinery: the token pass over the corpus is one byte scan per token.
fn count_occurrences(hay: &[u8], needle: &[u8]) -> u32 {
    if needle.is_empty() || hay.len() < needle.len() {
        return 0;
    }
    // A one-byte needle is the common case (a short query) and it is a plain
    // count: LLVM vectorizes this loop, where the general scan pays a compare
    // per occurrence.
    if needle.len() == 1 {
        let c = needle[0];
        return hay.iter().filter(|&&b| b == c).count() as u32;
    }
    let first = needle[0];
    let second = needle[1];
    let last = hay.len() - needle.len();
    let mut n = 0u32;
    let mut i = 0usize;
    while i <= last {
        // the second byte costs one compare and rejects almost every candidate
        // the first byte lets through, which is what keeps the slice compare
        // (a memcmp call) rare on a long token
        if hay[i] == first && hay[i + 1] == second && &hay[i..i + needle.len()] == needle {
            n += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    n
}

/// [`sim_chars`] over bytes, for a row whose addressing text is ASCII: there a
/// byte index is a char index, so the arithmetic is identical and the loop skips
/// the UTF-8 decode that dominated the pass.
fn sim_bytes(q: &[u8], target: &[u8]) -> f64 {
    if q.is_empty() || target.is_empty() {
        return 0.0;
    }
    let mut qi = 0usize;
    let mut score = 0.0f64;
    let mut prev_match: Option<usize> = None;
    for (ti, &tc) in target.iter().enumerate() {
        if qi < q.len() && tc == q[qi] {
            let mut s = 1.0;
            if ti > 0 && prev_match == Some(ti - 1) {
                s += 1.0;
            }
            if ti == qi {
                s += 1.0;
            }
            score += s;
            prev_match = Some(ti);
            qi += 1;
            // every query character is placed: the rest of the text can only
            // fail to add anything, and a short query usually matches in the
            // first few bytes of a URL — stopping here is most of the pass
            if qi == q.len() {
                break;
            }
        }
    }
    if qi < q.len() {
        return 0.0;
    }
    let max = 3.0 * q.len() as f64;
    let span = prev_match.map_or(1, |last| last + 1).max(q.len()) as f64;
    (score / max).min(1.0) * (q.len() as f64 / span).sqrt()
}

/// One history row with its addressing text precomputed.
///
/// The precomputation is the point: `addressing_parts` folds and allocates,
/// and the bar asks once per typing pause — doing it per query meant two
/// `String`s per row per keystroke. `dl` is the BM25 length kept beside them
/// because the law reads that number twice (corpus average, then the row).
struct HistoryText {
    id: u64,
    url: String,
    title: String,
    /// `typing_surface(url)`: scheme and `www.` stripped, lowercased.
    addr: String,
    /// The lowercased title, kept apart from `addr` on purpose: the
    /// subsequence leg must not hand a title match the address's head anchor.
    title_lc: String,
    /// `addr` + `title_lc` character count — the BM25 document length.
    dl: f64,
    /// ASCII bytes present in `addr` + `title_lc` — see [`CharMask`].
    mask: CharMask,
    /// Both halves are ASCII, so the subsequence leg may run over bytes (where a
    /// byte index IS a char index) instead of decoding every character.
    ascii: bool,
    /// The site this row belongs to — the label left of the TLD
    /// (`mattermost.xinminghui.com` → `xinminghui`). Site popularity is keyed
    /// on it.
    site: String,
    /// The host's labels without `www.` and without the TLD
    /// (`mattermost.xinminghui.com` → `mattermost.xinminghui`): what a person
    /// could have typed to name this host, label by label. Precomputed for the
    /// same reason as `addr` — the law asks it once per row per keystroke.
    host: String,
    /// Host labels with a leading `www.` not counted: the root of a site is
    /// the shallowest address (`www.x.` and `x.` tie, `m.x.` is deeper).
    labels: u16,
    /// Path segments of `addr` — the root of a site has none.
    segs: u16,
    visits: u64,
    last_at: u64,
}

/// `(site, host labels, path segments)` from the folded address.
///
/// The TLD is what makes "the site" a thing: it is the label in front of it,
/// so every `*.xinminghui.com` row shares the site `xinminghui` and a bare
/// host (an IP, `localhost`, a single-label lan name) is its own site. A
/// one-letter last label counts as a TLD — this machine's services live on
/// `.d` and `.s`.
fn site_parts(addr: &str) -> (String, String, u16, u16) {
    // The middle labels of a COMPOUND suffix (`.com.cn`, `.co.uk`, `.gov.cn`).
    // This is not a list of endings — those are open-ended (`.s`, `.d` on a
    // house LAN, `.top`, `.shop`, and every new gTLD) and a list of them is
    // always one entry short. These few words are the closed vocabulary that
    // makes a suffix take two labels; anything else simply isn't compound.
    const COMPOUND: &[&str] = &[
        "com", "co", "net", "org", "gov", "edu", "ac", "or", "ne", "go",
    ];
    let (host, rest) = match addr.find('/') {
        Some(i) => (&addr[..i], &addr[i..]),
        None => (addr, ""),
    };
    // Path SEGMENTS, not slashes: `/` is the root and `/ai` is one segment
    // below it, so the root sorts first for its own site name.
    let segs = rest.split('/').filter(|s| !s.is_empty()).count() as u16;
    // A port is not part of the name: `localhost:9001` is the host `localhost`.
    let name = match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    let mut labels: Vec<&str> = name.split('.').filter(|l| !l.is_empty()).collect();
    if labels.first() == Some(&"www") {
        labels.remove(0);
    }
    let numeric = !name.is_empty() && name.chars().all(|c| c.is_ascii_digit() || c == '.');
    // Which label carries the name: the one left of the public suffix. Split on
    // dots and count: `gitea.s` → gitea, `sap.xinminghui.com` → xinminghui,
    // `xinminghui.com.cn` → xinminghui.
    let depth = if numeric || labels.len() < 2 {
        0
    } else if labels.len() >= 3
        && labels[labels.len() - 1].chars().count() <= 2
        && COMPOUND.contains(&labels[labels.len() - 2])
    {
        2
    } else {
        1
    };
    // `site` is the name — what site popularity is keyed on. `named` is what a
    // person could have typed: every label the name does not sit under, so
    // `news.ycombinator.com` answers to "news" as well as to "ycombinator".
    let site = if depth == 0 {
        host.to_string()
    } else {
        labels[labels.len() - 1 - depth].to_string()
    };
    let named = if depth == 0 {
        host.to_string()
    } else {
        labels[..labels.len() - depth].join(".")
    };
    (site, named, labels.len().max(1) as u16, segs)
}

/// How well a label answers to the typed text: 0 the same word, 1 its prefix,
/// 2 its letters in order, 3 not at all.
///
/// Letters-in-order is an ABBREVIATION model, so it only applies to short
/// queries: `ghb` → github yes, but `notes` must not become
/// `nappyonsetstiffness` just because those five letters appear in that order.
/// Longer inputs get exact and prefix only.
fn label_match(q: &str, qc: &[char], label: &str, abbrev: bool) -> u8 {
    if label == q {
        0
    } else if label.starts_with(q) {
        1
    } else if abbrev && is_subsequence(qc, label) {
        2
    } else {
        3
    }
}

/// Every character of `q` appears in `s`, in order. The site label is short,
/// so this is a per-row pass over a handful of bytes, not a corpus walk.
fn is_subsequence(q: &[char], s: &str) -> bool {
    let mut want = q.iter();
    let mut cur = want.next();
    for c in s.chars() {
        if let Some(w) = cur {
            if *w == c {
                cur = want.next();
            }
        } else {
            return true;
        }
    }
    cur.is_none()
}

impl HistoryText {
    fn of(id: u64, h: &History) -> Self {
        let (addr, title_lc) = addressing_parts(&h.url, &h.title);
        let dl = (addr.chars().count() + title_lc.chars().count()) as f64;
        let mask = mask_of(&addr) | mask_of(&title_lc);
        let (site, host, labels, segs) = site_parts(&addr);
        Self {
            id,
            url: h.url.clone(),
            title: h.title.clone(),
            ascii: addr.is_ascii() && title_lc.is_ascii(),
            addr,
            title_lc,
            dl,
            mask,
            site,
            host,
            labels,
            segs,
            visits: h.visits,
            last_at: h.last_at,
        }
    }

    fn history(&self) -> History {
        History {
            url: self.url.clone(),
            title: self.title.clone(),
            visits: self.visits,
            last_at: self.last_at,
        }
    }
}

/// The address bar's corpus: every History row, resident, addressing text
/// already folded (see [`HistoryText`]).
///
/// Why resident: the ranked read is a full-corpus pass by construction — the
/// fuzzy leg is a subsequence test and no index answers "ghb" (SCHEMA.md,
/// History). Paying that pass with a table read cost one point read and one
/// payload decode per row on top of the per-row folding the law used to
/// repeat; on a 60k-row store that measured 490ms per query, and the bar
/// issues one per keystroke. Over resident rows the same law reads borrowed
/// text: no engine access, no per-row allocation.
///
/// Coherence is structural, not conventional: the daemon is the store's only
/// writer, so the two write paths (`history_bump`, `history_absorb`) update
/// the row here in the same call, and History has no delete path (ids are
/// never reused), so the corpus only grows. Built on the first read rather
/// than in `open`: a store that never shows the bar pays nothing.
#[derive(Default)]
struct HistoryIndex {
    rows: Vec<HistoryText>,
    /// id -> position in `rows`: the write path's O(1) update.
    at: std::collections::HashMap<u64, usize>,
    /// site -> its busiest row. The layer law asks "which site do I use", and
    /// one row's count cannot answer that: `gh` must reach github.com, whose
    /// own root was opened once, over a site whose one page was opened once.
    /// The PEAK, not the sum: a sum rewards a site for having been crawled
    /// into a hundred one-visit rows (`nfnews` beat `news` that way).
    site_peak: std::collections::HashMap<String, u64>,
    /// host -> its busiest row. Same question, smaller unit: when the query
    /// names a SUBDOMAIN (`sap` → `sap.xinminghui.com`), the host is what was
    /// asked about, and the site's traffic (mattermost, on the same site)
    /// must not answer for it.
    host_peak: std::collections::HashMap<String, u64>,
}

impl HistoryIndex {
    fn upsert(&mut self, id: u64, h: &History) {
        let row = HistoryText::of(id, h);
        match self.at.get(&id).copied() {
            Some(i) => self.rows[i] = row,
            None => {
                self.at.insert(id, self.rows.len());
                self.rows.push(row);
            }
        }
        let row = &self.rows[self.at[&id]];
        let peak = self.site_peak.entry(row.site.clone()).or_insert(0);
        *peak = (*peak).max(row.visits);
        let peak = self.host_peak.entry(row.host.clone()).or_insert(0);
        *peak = (*peak).max(row.visits);
    }

    /// The empty query's answer: the most recently opened rows, newest first.
    ///
    /// No recall leg runs. The bar opens on an empty line, and that state asks
    /// "where was I", not "what matches" — so recency alone answers it, and it
    /// answers with a bounded heap: one pass, `limit` memory, no sort.
    fn recent(&self, limit: usize) -> Vec<History> {
        use std::cmp::Reverse;
        if limit == 0 {
            return Vec::new();
        }
        let mut top: std::collections::BinaryHeap<Reverse<(u64, u64, u64)>> =
            std::collections::BinaryHeap::with_capacity(limit + 1);
        for r in &self.rows {
            top.push(Reverse((r.last_at, r.visits, r.id)));
            if top.len() > limit {
                top.pop();
            }
        }
        // sorted ascending by `Reverse`, i.e. newest first
        top.into_sorted_vec()
            .into_iter()
            .map(|Reverse((_, _, id))| self.rows[self.at[&id]].history())
            .collect()
    }

    /// The layered ranking over the resident corpus — the law
    /// [`MudraStore::history_search`] documents.
    ///
    /// Two recall sets (tokens contained, query letters in order) say *which*
    /// rows are candidates; the layers say in what order. A layer is a claim
    /// about what the user meant, strongest first:
    ///
    ///   0. a host label IS the query (`sap` → `sap.xinminghui.com`, `news` →
    ///      `news.ycombinator.com`, `xinminghui` → `xinminghui.com`). The most
    ///      literal claim there is: it names that host and nothing else,
    ///      whoever owns the domain;
    ///   1. the SITE's name starts like the query — a prefix of the registrable
    ///      label (`xinminghui` → `xinminghui.com`, whatever subdomain) or, for
    ///      a two/three-letter query, its letters in order (`gh` → `github`).
    ///      Both spellings are one claim, "the site I mean": splitting them by
    ///      kind handed the top to whichever one happened to be a prefix. One
    ///      letter is not a site name;
    ///   2. a SUBDOMAIN's name starts like it (`news` → `news.ycombinator.com`,
    ///      `rust` → `rustpython.github.io`) — weaker, which is what keeps a
    ///      page hosted on github below `rust-lang.org`;
    ///   3. the query's tokens are contained in the address or the title;
    ///   4. the query's letters are in one of them, in order.
    ///
    /// Inside 0..=2 the unit you open most comes first — the host when the query
    /// named a subdomain (the site's other traffic must not answer for it), the
    /// site when it named the site — then that unit's root (fewest host labels,
    /// fewest path segments), then this row's own opens: a site name means the
    /// site, not the deepest page of it. Inside 3/4 it is opens, then recency,
    /// then the shorter address.
    fn search(&self, q: &str, limit: usize) -> Vec<History> {
        // A trailing dot is how people finish a host name (`sap.` says "this
        // host, its root"); it is part of the address, not of the name.
        let ql = q.trim().to_lowercase();
        let ql = ql.trim_end_matches('.').to_string();
        if ql.is_empty() {
            return self.recent(limit);
        }
        let rows = &self.rows;
        let texts: Vec<(u64, &str, &str, f64, CharMask)> = rows
            .iter()
            .map(|r| (r.id, r.addr.as_str(), r.title_lc.as_str(), r.dl, r.mask))
            .collect();
        // ---- recall: which rows are candidates at all ----
        // Sets, not ranks: nothing is fused any more, so the score only has to
        // answer "is this row recalled", and `token_bm25` stays the one home of
        // that law (it is also what the page fragment path uses).
        let text: std::collections::HashSet<u64> = token_bm25(&texts, &query_tokens(&ql))
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let qmask = mask_of(&ql);
        let q_ascii = ql.is_ascii();
        let qb = ql.as_bytes();
        let qc: Vec<char> = ql.chars().collect();
        let fuzzy: std::collections::HashSet<u64> = rows
            .iter()
            .filter(|r| r.mask & qmask == qmask)
            .filter_map(|r| {
                let s = if q_ascii && r.ascii {
                    sim_bytes(qb, r.addr.as_bytes()).max(sim_bytes(qb, r.title_lc.as_bytes()))
                } else {
                    sim_chars(&qc, &r.addr).max(sim_chars(&qc, &r.title_lc))
                };
                (s > 0.0).then_some(r.id)
            })
            .collect();
        // ---- the layers ----
        let qlen = ql.chars().count();
        let site_query = qlen >= 2;
        // two or three letters is how people abbreviate a site name
        let abbrev = qlen <= 3;
        let mut hits: Vec<(u8, u8, u64, &HistoryText)> = Vec::new();
        for r in rows {
            // One site layer for prefix and abbreviation: `gh` is a prefix of
            // ghostty and a subsequence of github, both the same claim ("this is
            // a site I might mean") — splitting them by kind handed the top to
            // whichever spelling happened to be a prefix.
            let site_q = if site_query {
                label_match(&ql, &qc, &r.site, abbrev)
            } else {
                3
            };
            let label_q = if site_query {
                r.host
                    .split('.')
                    .map(|l| label_match(&ql, &qc, l, abbrev))
                    .min()
                    .unwrap_or(3)
            } else {
                3
            };
            // Exactness outranks everything: a label that IS the query names
            // that host and nothing else, whoever owns the domain
            // (`sap` → `sap.xinminghui.com`, not `shawnxie.top`).
            let layer = if label_q == 0 {
                0
            } else if site_q < 3 {
                1 // the site's own name starts like the query
            } else if label_q < 3 {
                2 // a subdomain's name starts like it (`rustpython.github.io`)
            } else if text.contains(&r.id) {
                3
            } else if fuzzy.contains(&r.id) {
                4
            } else {
                continue; // no claim on this query at all
            };
            // Which traffic answers for this row: the host it named when the
            // name was a subdomain, the site when it was the site's own name.
            let peak = match layer {
                0 if site_q != 0 => self.host_peak.get(&r.host),
                _ => self.site_peak.get(&r.site),
            }
            .copied()
            .unwrap_or(0);
            hits.push((layer, site_q.min(label_q), peak, r));
        }
        hits.sort_by(|a, b| {
            let (la, qa, pa, ra) = a;
            let (lb, qb_, pb, rb) = b;
            la.cmp(lb).then_with(|| match la {
                // "I typed a site": the site (or host) you open most first,
                // which is how `gh` reaches github.com whose own root was opened
                // once, then that unit's root (fewest labels, fewest segments),
                // then this row's own count — a site name means the site, not
                // the deepest page of it.
                0..=2 => pb
                    .cmp(pa)
                    // same popularity: the closer spelling first ("news" is
                    // news.cn's own name, and only letters-in-order of nfnews)
                    .then_with(|| qa.cmp(qb_))
                    .then_with(|| ra.labels.cmp(&rb.labels))
                    .then_with(|| ra.segs.cmp(&rb.segs))
                    .then_with(|| rb.visits.cmp(&ra.visits))
                    .then_with(|| rb.last_at.cmp(&ra.last_at))
                    .then_with(|| ra.url.len().cmp(&rb.url.len()))
                    .then_with(|| ra.id.cmp(&rb.id)),
                // "something that mentions it": what you open most, newest first
                _ => rb
                    .visits
                    .cmp(&ra.visits)
                    .then_with(|| rb.last_at.cmp(&ra.last_at))
                    .then_with(|| ra.url.len().cmp(&rb.url.len()))
                    .then_with(|| ra.id.cmp(&rb.id)),
            })
        });
        hits.truncate(limit);
        hits.into_iter().map(|(_, _, _, r)| r.history()).collect()
    }
}

// ================= Event (ns 8) =================

/// One extension-protocol event: the append-only log half of the
/// observe plane (ADR-extension-protocol §4). `args` is the
/// self-describing JSON snapshot — consumers never call back into mudra
/// to interpret an event. No indexes: the replay path is a primary-order
/// cursor scan and nothing else reads this collection. Writing does NOT
/// bump the epoch — the log is panel-invisible (same discipline as
/// History). Retention is deferred (compaction design awaits a measured
/// need); ids never reused, the log is monotone by construction.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(EventKey)]
#[ok_ns(8)]
pub struct Event {
    pub kind: String,
    pub args: String,
    pub at: u64,
}

// ================= Hook (ns 9) =================

fn hook_name(h: &Hook) -> [String; 1] {
    [h.name.clone()]
}

/// One page-side hook: JS as *data* — the light-weight rule path of
/// ADR-extension-protocol §5 (no process, no pipe). Governance is the
/// 8899 verb surface; execution is the existing `INJECT_JS` injection
/// bridge, which composes one guarded source per enabled hook. `name` is
/// both the human handle and the upsert identity (`hook_upsert` is
/// idempotent on it, the `create_tag` rule). `matches` is a comma-
/// separated URL-substring list — empty matches every page. `enabled` is
/// u8 (okm's derive has no bool). Writing does NOT bump the epoch
/// (panel-invisible, same discipline as History and Event); the effect
/// path is a best-effort re-inject into live pages, which is a runtime
/// concern, not a store one.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(HookKey)]
#[ok_ns(9)]
#[ok_index(by_name { func(hook_name) })]
pub struct Hook {
    pub name: String,
    pub matches: String,
    pub code: String,
    pub enabled: u8,
    pub updated_at: u64,
}

fn ad_filter(a: &AdRule) -> [String; 1] {
    [a.filter.clone()]
}

/// One ad filter: a `declarativeNetRequest` `urlFilter` string, managed from
/// mudra instead of a text file. The extension keeps its curated static ruleset
/// (that is what works while the daemon is down); this collection is the part a
/// person edits — one home, one verb surface, and the panel can grow a view over
/// it later.
///
/// `filter` is the upsert identity (`||ads.example^`, `*$image,domain=x`), so a
/// second `adblock add` of the same string updates the note instead of stacking
/// duplicates. `enabled` is u8 (the derive has no bool). Writing does NOT bump
/// the epoch — the extension polls `/adblock`, so there is no panel to wake.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(AdRuleKey)]
#[ok_ns(10)]
#[ok_index(by_ad_filter { func(ad_filter) })]
pub struct AdRule {
    pub filter: String,
    pub note: String,
    pub enabled: u8,
    pub updated_at: u64,
}

// ================= ExtractRule (ns 15) =================

/// Identity of one extraction rule: surrogate id, `key` is the upsert identity
/// (indexed) — the discipline every table here follows.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct ExtractRuleKey {
    pub id: u64,
}

fn extract_rule_key(rule: &ExtractRule) -> [String; 1] {
    [rule.key.clone()]
}

/// One table, two kinds of row, because one hand edits them and one read answers
/// both: `tpl:<name>` is a template for EXTRACTING a page's content, `site:<host>`
/// binds a host to a template. A site row may fill the same fields as a template
/// and win over it — the exception is written where the exception is, not as a
/// second template.
///
/// In the store, not in the config file: templates are edited from the console,
/// and the config file is for what NixOS has to own. That is the same split
/// `/adblock` already makes (managed rules in ns 10, the hand-written list in
/// `<config>/adblock.txt`).
///
/// Empty string means "not set here" for every text field, so a site row that
/// only changes `images` does not have to repeat the template's selectors.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(ExtractRuleKey)]
#[ok_ns(15)]
#[ok_index(by_key { func(extract_rule_key) })]
pub struct ExtractRule {
    /// `tpl:<name>` or `site:<host>` — the upsert identity.
    pub key: String,
    /// site rows: the template this host starts from. Template rows leave it "".
    pub template: String,
    /// CSS chain, first hit wins ("" = built-in `article, main, [role=main]`).
    pub content: String,
    /// selectors to remove from the root ("" = built-in list).
    pub drop: String,
    /// pictures narrower or shorter than this are not content.
    pub min_width: u32,
    /// keep | drop | link
    pub images: String,
    /// keep | strip
    pub links: String,
    /// comma list drawn from `author, published, site, url`
    pub meta: String,
    /// write the title as the document's first `# ` line
    pub h1: u8,
    /// file name pattern: `{date}-{title}`, `{host}-{title}`, `{title}`
    pub filename: String,
    pub enabled: u8,
    pub updated_at: u64,
}

// ================= Setting (ns 14) =================

/// Identity of one setting row: surrogate id, `key` is the upsert identity.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct SettingKey {
    pub id: u64,
}

fn setting_key(s: &Setting) -> [String; 1] {
    [s.key.clone()]
}

/// One override of an extension-facing config key — `hintOpacity`, `seqTimeout`,
/// `statusBg`. This is the half of `config.kdl` a person changes to see the
/// effect; the other half (proxy, search URL, ports, guests) decides a launch and
/// stays in the file.
///
/// A table, not a blob in a State slot: the console edits one key at a time, and
/// one row per key means that edit touches one row. A single JSON blob would turn
/// every change into a read-modify-write of the whole set — two windows saving
/// different keys lose one — and would leave nothing in the store that can say
/// which keys are overridden.
///
/// `value` is text and the KEY carries the type (`config::kind_of`), so no second
/// column says "this is a number" in a way that could disagree with the key.
#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(SettingKey)]
#[ok_ns(14)]
#[ok_index(by_key { func(setting_key) })]
pub struct Setting {
    pub key: String,
    pub value: String,
    pub updated_at: u64,
}

// ================= PageState (ns 12) =================

/// Everything about a page that is neither structure (ns 2) nor a tag: the two
/// decisions, when it was finished, and every time it was opened.
///
/// Keyed by page id, and stored as ONE bytes field. That is not laziness: okm
/// compares a collection's declared field count against the stored one at open,
/// so a fourth column added next month would make every existing store refuse to
/// open (`SchemaMismatch`). One column keeps the schema still while the layout
/// inside it evolves, and the layout carries its own version byte so a reader
/// that meets an unknown one says so instead of guessing.
#[derive(KeyEncode, Clone, PartialEq, Eq, Debug, Default)]
pub struct PageStateKey {
    pub page: u64,
}

#[derive(DocumentEncode, Clone, PartialEq, Eq, Debug, Default)]
#[ok_ref(PageStateKey)]
#[ok_ns(12)]
pub struct PageState {
    /// mirrors the key, so a row is readable without decoding its key twice
    pub page: u64,
    /// the versioned layout, see [`PageStateBlob`]
    pub blob: Bytes,
}

/// The bytes under [`PageState::blob`].
///
/// ```text
/// { ver u8 }{ flags u8 }{ done u64 }{ times... }
///   ver    = 1 (a reader refuses what it does not know)
///   flags  = importance << 4 | urgency   (both 0..=5, so a nibble each)
///   done   = millis, 0 = not finished
///   times  = Times<Millis>: eight bytes an instant, no head of its own
/// ```
///
/// `done` is written only by a deliberate act — `z`/`:q` inside the page, or the
/// console's ⨯ — never by the watcher noticing a window disappear. A window the
/// WM closed or a process that died leaves the row unread; the log says "closed",
/// the reader never said "I am done with this".
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PageStateBlob {
    pub importance: u8,
    pub urgency: u8,
    /// when the reader pinned it, millis; 0 = not pinned
    pub pinned: u64,
    /// when the reader finished it, millis; 0 = unread
    pub done: u64,
    /// every time this page was opened, oldest first
    pub opens: okm_core::okm_value::Times<okm_core::okm_value::Millis>,
}

impl PageStateBlob {
    pub const VERSION: u8 = 2;
    /// version 1 was `ver + flags + done`; the pin came second and took a
    /// column of its own, so a v1 row decodes at a different head
    const HEAD_V1: usize = 10;
    /// ver + flags + pinned + done; the instants follow.
    pub const HEAD: usize = 18;

    pub fn read(&self) -> bool {
        self.done != 0
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned != 0
    }

    /// Opening a page: append the instant, and keep the order (a clock that went
    /// backwards loses the record rather than corrupting the series).
    pub fn note_open(&mut self, ts: u64) {
        if self.opens.is_empty() {
            self.opens.push(ts);
        } else if !self.opens.push(ts) {
            // the clock stepped back; the series stays sorted
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEAD + self.opens.count() * 8);
        out.push(Self::VERSION);
        out.push((self.importance.min(5) << 4) | self.urgency.min(5));
        out.extend_from_slice(&self.pinned.to_be_bytes());
        out.extend_from_slice(&self.done.to_be_bytes());
        out.extend_from_slice(&self.opens.encode());
        out
    }

    /// `None` for bytes this build cannot read: a short head, an unknown version,
    /// a torn instant or an out-of-order series. The caller treats that as "no
    /// state" — the same answer an absent row gives.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let flags = *bytes.get(1)?;
        let (pinned, done, rest) = match *bytes.first()? {
            1 => {
                if bytes.len() < Self::HEAD_V1 {
                    return None;
                }
                let done = u64::from_be_bytes(bytes[2..Self::HEAD_V1].try_into().ok()?);
                (0, done, &bytes[Self::HEAD_V1..])
            }
            v if v == Self::VERSION => {
                if bytes.len() < Self::HEAD {
                    return None;
                }
                let pinned = u64::from_be_bytes(bytes[2..10].try_into().ok()?);
                let done = u64::from_be_bytes(bytes[10..Self::HEAD].try_into().ok()?);
                (pinned, done, &bytes[Self::HEAD..])
            }
            _ => return None,
        };
        Some(Self {
            importance: flags >> 4,
            urgency: flags & 0x0f,
            pinned,
            done,
            opens: okm_core::okm_value::Times::decode(rest)?,
        })
    }
}

/// The three states a page's mark can be in. `Pinned` is the third: the reader
/// is keeping this page, so its log stops moving — coming back to it is not news.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageMark {
    Unread,
    Read,
    Pinned,
}

impl PageMark {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unread" => Some(Self::Unread),
            "read" => Some(Self::Read),
            "pinned" => Some(Self::Pinned),
            _ => None,
        }
    }
}

/// Which of the two numbers a write means. The daemon's `/set_rank` names it as a
/// string; the store only ever sees this. The reader's rating used to be a third
/// one and is gone: attention (how often a page is opened, whether it is ever
/// finished) is measured, not asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RankAxis {
    Importance,
    Urgency,
}

impl RankAxis {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "importance" => Some(Self::Importance),
            "urgency" => Some(Self::Urgency),
            _ => None,
        }
    }
}

/// Address-bar style similarity: subsequence match of `query` over
/// `target` (case-insensitive), rewarding contiguous runs and early
/// matches. Returns 0.0..=1.0; a query that is not a subsequence is 0.
/// Pure function — the ranking lives here so mudrad, tests, and any
/// future consumer share one definition.
///
/// This is the bar's fuzzy leg (`history_search`): it answers the query
/// whose letters are in the address but not contiguous — no index can
/// look that up (the letters are not a substring of anything), so this is
/// the one leg that has to be paid for with a scan.
pub fn sim_score(query: &str, target: &str) -> f64 {
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let t: String = target.chars().flat_map(char::to_lowercase).collect();
    sim_chars(&q, &t)
}

/// The law behind [`sim_score`], over an already-folded target.
///
/// The ranked read needs it this way: the corpus halves are folded once
/// when the row enters the corpus (`addressing_parts`), so a query must
/// not fold them again — the per-row `Vec<char>` was the read's dominant
/// allocation (2 halves x 2 allocs x N rows per keystroke). Folding an
/// already-folded string is the identity, so the two entry points agree
/// on every input.
fn sim_chars(q: &[char], target: &str) -> f64 {
    if q.is_empty() {
        return 0.0;
    }
    if target.is_empty() {
        return 0.0;
    }
    // greedy scan with run/position accounting: find q[] in t[] left-to-
    // right; every matched char scores 1, an extension of the previous
    // contiguous run scores +1 extra, matching at the very start scores
    // +1 extra (prefix bias).
    let mut qi = 0usize;
    let mut score = 0.0f64;
    let mut prev_match: Option<usize> = None;
    for (ti, tc) in target.chars().enumerate() {
        if qi < q.len() && tc == q[qi] {
            let mut s = 1.0;
            if ti > 0 && prev_match == Some(ti - 1) {
                s += 1.0; // contiguous run bonus
            }
            if ti == qi {
                s += 1.0; // prefix alignment bonus (matched at the head)
            }
            score += s;
            prev_match = Some(ti);
            qi += 1;
            if qi == q.len() {
                break; // all placed: the tail cannot change the score (see sim_bytes)
            }
        }
    }
    if qi < q.len() {
        return 0.0; // not a subsequence
    }
    // normalize: max achievable is 3 per query char (run + prefix),
    // floor is 1; divide by the span actually consumed so a match
    // crammed at the head beats one scattered over the tail.
    let max = 3.0 * q.len() as f64;
    let span = prev_match.map_or(1, |last| last + 1).max(q.len()) as f64;
    (score / max).min(1.0) * (q.len() as f64 / span).sqrt()
}

// The two ranked laws (the address bar's `history_search`, the page
// fragment's `pages_by_fragment`) live on the store because they read the
// corpus. What stays free are the pieces they share: the text leg's
// `token_bm25` and the fuzzy leg's `sim_score`.
//
// Reciprocal-rank fusion used to live here and is gone on purpose. It ranked
// four legs (text, fuzzy, visits, recency) by position, so a site-name query
// whose true answer sat at text-rank 132 lost to a page that merely repeated
// the token in its path — and lowering the popularity weights made it worse:
// for `gh` the popularity leg was the only one that knew github from ghostty.
// The layers in `HistoryIndex::search` replace it with a claim about what was
// typed, and visits/recency became tiebreaks inside a layer instead of legs.

// ================= generated index markers =================

// `DocumentEncode` names each access-method marker
// `__OkmIndex_<Row>_<index>`. Aliases give scan call sites readable
// types; `Collection::scan::<I>` takes the marker as a type parameter.
// `pub` so the wasm panel (frame-level scans) addresses the same markers.
pub use __OkmIndex_AdRule_by_ad_filter as ByAdFilter;
pub use __OkmIndex_ExtractRule_by_key as ByExtractKey;
pub use __OkmIndex_History_by_url as ByHistoryUrl;
pub use __OkmIndex_Hook_by_name as ByHookName;
pub use __OkmIndex_Instance_by_profile as ByProfile;
pub use __OkmIndex_Page_by_instance as ByInstance;
pub use __OkmIndex_Page_by_parent as ByPageParent;
pub use __OkmIndex_Page_by_target as ByTarget;
pub use __OkmIndex_SiteWidth_by_site as BySite;
pub use __OkmIndex_Setting_by_key as BySettingKey;
pub use __OkmIndex_Tag_by_name as ByTagName;
pub use __OkmIndex_Tag_by_parent as ByTagParent;

// ================= engine-free byte layout =================

/// The table's key header, byte-identical to `Collection::header`
/// (engine-free mirror for the wasm panel's frame-level scans):
/// `[0xFF][part 1B] (if declared)[ns 2B]`. A layout-only reader that
/// never opens a `Collection` still addresses the same keyspace —
/// `PARTITION_PREFIX`/`NS_PREFIX` are the derive's single source.
pub fn primary_header<R: okm_core::Document>() -> Vec<u8> {
    let mut buf = Vec::with_capacity(4);
    buf.extend_from_slice(R::PARTITION_PREFIX);
    buf.extend_from_slice(R::NS_PREFIX);
    buf
}

/// Primary key entry (slot 0): `[header][slot 0][key payload]` — the
/// same assembly as `Collection::primary_key` (document.rs), no engine.
pub fn primary_key<R: okm_core::Document>(key: &R::Key) -> Vec<u8> {
    let mut buf = primary_header::<R>();
    // The slot carries its own width (ADR-0030: one byte for a fixed face, two
    // for a counting family) — hand-rolling `to_be_bytes` drifts the moment the
    // slot is a fixed face, which the primary face is.
    okm_core::write_slot(&mut buf, okm_core::PRIMARY_SLOT);
    buf.extend_from_slice(&key.encode());
    buf
}

/// Every key in one table, in key order.
///
/// `scan_keys` is a prefix read (okm ADR-0049) and takes its probe, so a
/// whole-table walk is that read with an empty prefix — one helper so the
/// "empty probe means every primary entry" detail is written once. Public
/// because mudrad walks its tables the same way.
#[cfg(feature = "engine")]
pub fn all_keys<K, R>(col: &Collection<FjallStore, K, R>) -> StoreResult<Vec<K>>
where
    K: KeyEncode,
    R: okm_core::Document<Key = K>,
{
    let mut out = Vec::new();
    for key in col.scan_keys(&PrefixProbe::<K>::empty()) {
        out.push(key?);
    }
    Ok(out)
}

// ================= store assembly =================

/// The row ids one write burst touched, drained by the caller that owns the
/// guard (the daemon) to shape its delta frame (ADR-console-delta-push).
///
/// The store deliberately stops here: it says *which rows moved*, never what a
/// client should render for them. A page's tag edges ride its page id — the
/// panel draws them as part of the row — so `tags` only carries tag rows.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    pub pages: std::collections::BTreeSet<u64>,
    pub tags: std::collections::BTreeSet<u32>,
}

impl Touched {
    /// Nothing moved (a write that only advanced the epoch).
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.tags.is_empty()
    }
}

/// One fjall `Database`, every collection handle cloned from it. `put`
/// takes `&mut Collection`; mudrad is the single writer.
#[cfg(feature = "engine")]
pub struct MudraStore {
    pub tags: Collection<FjallStore, TagKey, Tag>,
    pub pages: Collection<FjallStore, PageKey, Page>,
    pub page_tags: Collection<FjallStore, PageTagKey, PageTag>,
    pub instances: Collection<FjallStore, InstanceKey, Instance>,
    pub site_widths: Collection<FjallStore, SiteWidthKey, SiteWidth>,
    pub state: Collection<FjallStore, StateKey, State>,
    pub history: Collection<FjallStore, HistoryKey, History>,
    pub events: Collection<FjallStore, EventKey, Event>,
    pub hooks: Collection<FjallStore, HookKey, Hook>,
    pub ad_rules: Collection<FjallStore, AdRuleKey, AdRule>,
    pub extract_rules: Collection<FjallStore, ExtractRuleKey, ExtractRule>,
    pub settings: Collection<FjallStore, SettingKey, Setting>,
    pub states: Collection<FjallStore, PageStateKey, PageState>,
    db: FjallStore,
    /// Ids the writes since the last drain touched — the daemon shapes its
    /// delta from this (ADR-console-delta-push). The store never learns the
    /// wire shape; it only says which rows moved.
    pub(crate) touched: Touched,
    /// The bar's resident corpus, built on first read and kept in step by the
    /// two history write paths (see [`HistoryIndex`]). Interior mutability
    /// because a read populates it: the store lives behind one mutex and has
    /// one writer, so no borrow is ever concurrent.
    history_index: std::cell::RefCell<HistoryIndex>,
    history_index_built: std::cell::Cell<bool>,
}

#[cfg(feature = "engine")]
impl MudraStore {
    /// Open every collection: `Collection::open` is the only entry point now —
    /// it attaches the declaration to the store's meta row (okm ADR-0074), so
    /// the assembly is fallible even when the engine opened.
    pub fn open(path: &Path) -> StoreResult<Self> {
        let store = FjallStore::open(path, "mudra")
            .map_err(|e| StoreError::Engine(format!("fjall open: {e}")))?;
        Ok(Self {
            tags: Collection::open(store.clone())?,
            pages: Collection::open(store.clone())?,
            page_tags: Collection::open(store.clone())?,
            instances: Collection::open(store.clone())?,
            site_widths: Collection::open(store.clone())?,
            state: Collection::open(store.clone())?,
            history: Collection::open(store.clone())?,
            events: Collection::open(store.clone())?,
            hooks: Collection::open(store.clone())?,
            ad_rules: Collection::open(store.clone())?,
            extract_rules: Collection::open(store.clone())?,
            settings: Collection::open(store.clone())?,
            states: Collection::open(store.clone())?,
            db: store,
            touched: Touched::default(),
            history_index: std::cell::RefCell::new(HistoryIndex::default()),
            history_index_built: std::cell::Cell::new(false),
        })
    }

    /// Persist the fjall database (Buffer mode: flush at a durable point).
    pub fn persist(&self) -> fjall::Result<()> {
        self.db.persist()
    }

    /// The shared engine handle (FjallStore clones are Arc-handle views
    /// of the same keyspace). The daemon's panel WS receiver builds a
    /// bare `NestStorage` over this — frames execute byte-identical in
    /// the collections' keyspace (SCHEMA's wire-protocol section).
    pub fn engine(&self) -> FjallStore {
        self.db.clone()
    }
}

// ================= counters & epoch =================

#[cfg(feature = "engine")]
impl MudraStore {
    /// Record a page row as touched (inserted, refreshed, closed, deleted, or
    /// given a different tag set — the panel renders `tag_ids` with the row).
    pub(crate) fn touch_page(&mut self, id: u64) {
        self.touched.pages.insert(id);
    }

    /// Record a tag row as touched (created). A tag edge does NOT touch its
    /// tag: the edge is part of the page's row.
    pub(crate) fn touch_tag(&mut self, id: u32) {
        self.touched.tags.insert(id);
    }

    /// Drain the touched set. Every call is a hand-off: the caller shapes the
    /// delta and the store starts collecting the next burst.
    pub fn take_touched(&mut self) -> Touched {
        std::mem::take(&mut self.touched)
    }

    fn state_u64(&self, slot: u8) -> StoreResult<u64> {
        // `0` is the absent sentinel for every counter/setting slot, so a
        // missing row is absence — a failed read is the `?`.
        let Some(s) = self.state.get_row(&StateKey { slot })? else {
            return Ok(0);
        };
        let mut b = [0u8; 8];
        b.copy_from_slice(&s.value.0[..8]);
        Ok(u64::from_be_bytes(b))
    }

    fn put_state_u64(&mut self, slot: u8, v: u64) -> StoreResult<()> {
        self.state.put(
            &StateKey { slot },
            &State {
                value: Bytes(v.to_be_bytes().to_vec()),
            },
        )
    }

    /// Allocate the next id from a per-table counter row. Under the
    /// single-writer model this is contention-free — chosen over a
    /// `HighWater` reduce for its simplicity (SCHEMA decision).
    pub fn next_id(&mut self, slot: u8) -> StoreResult<u64> {
        let v = self.state_u64(slot)? + 1;
        self.put_state_u64(slot, v)?;
        Ok(v)
    }

    /// Invalidations seen so far.
    pub fn epoch(&self) -> StoreResult<u64> {
        self.state_u64(state::EPOCH)
    }

    /// Bump after every CDP-driven write; return the new epoch. The panel
    /// re-scans on a changed number; the value never rides payloads.
    pub fn bump_epoch(&mut self) -> StoreResult<u64> {
        let v = self.state_u64(state::EPOCH)? + 1;
        self.put_state_u64(state::EPOCH, v)?;
        Ok(v)
    }

    /// Read a text setting slot; empty when unset.
    pub fn state_text(&self, slot: u8) -> StoreResult<String> {
        match self.state.get_row(&StateKey { slot })? {
            Some(s) => Ok(String::from_utf8_lossy(&s.value.0).into_owned()),
            None => Ok(String::new()),
        }
    }

    pub fn put_state_text(&mut self, slot: u8, text: &str) -> StoreResult<()> {
        self.state.put(
            &StateKey { slot },
            &State {
                value: Bytes(text.as_bytes().to_vec()),
            },
        )
    }
}

// ================= typed query surface =================

// Probe encodings mirror the write side: integer fields go big-endian
// (`fields(...)` encoding = the raw BE bytes), `func`-index String
// probes are the function result's naked bytes (one gram per prefix
// scan, like `okm-core/tests/index_test.rs` drives `ByLower`). Recall is
// the index's job; precision filters (deleted/hidden flags) run on the
// fetched rows — cheap over hundreds of tags / thousands of pages.
#[cfg(feature = "engine")]
impl MudraStore {
    /// Children of a tag node, rank-ordered (root: `parent_id == -1`).
    /// Soft-deleted nodes drop out here — the tree column never shows them —
    /// and so does a row whose `parent_id` no longer says so: an index entry
    /// is left behind when the indexed field moves (`tag_move`), so the entry
    /// is only an entry; the row is the truth.
    pub fn tag_children(&self, parent_id: i32) -> StoreResult<Vec<(TagKey, Tag)>> {
        let mut rows: Vec<(TagKey, Tag)> = self
            .tags
            .scan::<ByTagParent>(&parent_id.to_be_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| {
                row.filter(|t| t.deleted == 0 && t.parent_id == parent_id)
                    .map(|t| (pk.decoded, t))
            })
            .collect();
        rows.sort_by_key(|(_, t)| t.rank);
        Ok(rows)
    }

    /// One page's state, or the default (unranked, unread, never opened) when it
    /// has no row yet — a page nobody has decided anything about is not an error.
    pub fn page_state(&self, page: u64) -> StoreResult<PageStateBlob> {
        Ok(self
            .states
            .get_row(&PageStateKey { page })?
            .and_then(|row| PageStateBlob::decode(&row.blob.0))
            .unwrap_or_default())
    }

    /// Every page's state, keyed by page id — one pass for a whole list.
    pub fn page_states(&self) -> StoreResult<std::collections::HashMap<u64, PageStateBlob>> {
        let mut out = std::collections::HashMap::new();
        for k in all_keys(&self.states)? {
            if let Some(row) = self.states.get_row(&k)?
                && let Some(blob) = PageStateBlob::decode(&row.blob.0)
            {
                out.insert(k.page, blob);
            }
        }
        Ok(out)
    }

    fn put_state(&mut self, page: u64, blob: &PageStateBlob) -> StoreResult<()> {
        self.states.put(
            &PageStateKey { page },
            &PageState {
                page,
                blob: Bytes(blob.encode()),
            },
        )?;
        self.touch_page(page);
        Ok(())
    }

    /// Write one of the page's two numbers (1..=5, 0 clears).
    pub fn set_page_rank(&mut self, page: u64, axis: RankAxis, value: u8) -> StoreResult<u64> {
        let value = value.min(5);
        let mut blob = self.page_state(page)?;
        match axis {
            RankAxis::Importance => blob.importance = value,
            RankAxis::Urgency => blob.urgency = value,
        }
        self.put_state(page, &blob)?;
        self.bump_epoch()
    }

    /// Set the mark outright — what the console's click does. The open log is
    /// never touched here: the mark is what the reader says, the log is what
    /// happened, and a pin freezes the second without erasing it.
    pub fn set_mark(&mut self, page: u64, mark: PageMark, ts: u64) -> StoreResult<u64> {
        let mut blob = self.page_state(page)?;
        let (pinned, done) = match mark {
            PageMark::Unread => (0, 0),
            // already finished keeps the first answer: finishing twice is not
            // two facts
            PageMark::Read => (0, if blob.done != 0 { blob.done } else { ts.max(1) }),
            PageMark::Pinned => (ts.max(1), blob.done),
        };
        if (blob.pinned, blob.done) == (pinned, done) {
            // no change: a double click must stay silent to anyone watching the
            // epoch
            return self.epoch();
        }
        blob.pinned = pinned;
        blob.done = done;
        self.put_state(page, &blob)?;
        self.bump_epoch()
    }

    /// The page was finished by an act of closing it (`z`/`:q`, the console's ⨯).
    /// A pinned page does not take the mark from a close: the reader said "keep
    /// this", and closing the window is not an answer to that.
    pub fn mark_done(&mut self, page: u64, ts: u64) -> StoreResult<u64> {
        let blob = self.page_state(page)?;
        if blob.is_pinned() || blob.done != 0 {
            return self.epoch();
        }
        self.set_mark(page, PageMark::Read, ts)
    }

    /// Back to unread — the manual toggle. The open log stays: "I finished it
    /// once" and "it is unread now" are both true.
    pub fn mark_unread(&mut self, page: u64) -> StoreResult<u64> {
        self.set_mark(page, PageMark::Unread, 0)
    }

    /// The open page at `url`, if there is one — the extension's close path
    /// names the page by address (it has a chrome tab id, not a CDP target).
    pub fn open_page_by_url(&self, url: &str) -> StoreResult<Option<PageKey>> {
        for k in all_keys(&self.pages)? {
            if let Some(p) = self.pages.get_row(&k)?
                && p.deleted_at == 0
                && p.closed_at == 0
                && p.url == url
            {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// A page was opened (a new window, or a closed one revived): append the
    /// instant. Not called for focus changes — those are not opens.
    pub fn note_open(&mut self, page: u64, ts: u64) -> StoreResult<()> {
        let mut blob = self.page_state(page)?;
        if blob.is_pinned() {
            // pinned: the record is frozen. Opening it again says nothing about
            // how the reader keeps this page, which is what the pin is for.
            return Ok(());
        }
        blob.note_open(ts);
        self.put_state(page, &blob)
    }

    /// Rows addressed by bare tag name (the `/tags` API semantics). The row
    /// must still carry that name: a rename leaves the old index entry behind,
    /// and answering it would report a tag under a name it no longer has.
    pub fn tag_by_name(&self, name: &str) -> StoreResult<Vec<(TagKey, Tag)>> {
        Ok(self
            .tags
            .scan::<ByTagName>(name.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| {
                row.filter(|t| t.deleted == 0 && t.name == name)
                    .map(|t| (pk.decoded, t))
            })
            .collect())
    }

    /// Pages of one instance. Live by default; `include_deleted` widens
    /// to the closed-and-soft-deleted history.
    pub fn pages_of_instance(
        &self,
        instance_id: u32,
        include_deleted: bool,
    ) -> StoreResult<Vec<(PageKey, Page)>> {
        Ok(self
            .pages
            .scan::<ByInstance>(&instance_id.to_be_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| {
                // The index entry names a value the row may not carry any more:
                // okm derives entries per document and lets the old one dangle
                // when an indexed field moves (its `purge` exists for exactly
                // that). A revived page can move instances, so the row decides —
                // the entry is only the way in.
                row.filter(|p| {
                    p.instance_id == instance_id && (include_deleted || p.deleted_at == 0)
                })
                .map(|p| (pk.decoded, p))
            })
            .collect())
    }

    /// Every live page row, in one scan; the caller groups by instance.
    ///
    /// A per-instance index probe costs O(keyspace) per call (the LSM has to
    /// build its iterator regardless of how many rows match — measured ~2 ms
    /// warm, 67 ms cold on a 67k-key store), so thirteen instances made
    /// `/ctx_pages` pay thirteen times for a list it needs once.
    pub fn live_pages(&self) -> StoreResult<Vec<(PageKey, Page)>> {
        let mut out = Vec::new();
        for k in all_keys(&self.pages)? {
            if let Some(p) = self.pages.get_row(&k)?
                && p.deleted_at == 0
            {
                out.push((k, p));
            }
        }
        Ok(out)
    }

    /// Every page's tag ids in one scan: `page_tag` holds one row per edge, so
    /// one pass answers the whole list. The per-page `tags_of_page` probe has
    /// the same O(keyspace) setup cost, which is what made `/ctx_pages`
    /// quadratic in the archive (measured: 125 rows → 125 probes ≈ 250 ms).
    pub fn tags_of_all_pages(&self) -> StoreResult<std::collections::HashMap<u64, Vec<u32>>> {
        let mut out: std::collections::HashMap<u64, Vec<u32>> = std::collections::HashMap::new();
        for k in all_keys(&self.page_tags)? {
            out.entry(k.page).or_default().push(k.tag);
        }
        Ok(out)
    }

    /// The tag tree's first `depth` levels, one list per level, each entry
    /// `(id, path)`. A level is the path's segment count — what a reader sees —
    /// not the row's nesting: a root tag's parent is the synthetic root, so the
    /// rows alone never say how deep a tag is.
    ///
    /// This exists because a picker over the whole tree has no "current level" to
    /// centre a neighbourhood on: it asks for the levels themselves and gets the
    /// three columns it draws, in one scan, without the caller re-deriving
    /// parents.
    pub fn tag_layers(&self, depth: usize) -> StoreResult<Vec<Vec<(u32, String)>>> {
        let mut rows: Vec<(u32, i32, String)> = Vec::new();
        for k in all_keys(&self.tags)? {
            if let Some(t) = self.tags.get_row(&k)?
                && t.deleted == 0
                // rank axes are not tags: they order pages, they are not chosen
                && t.rank == 0
            {
                rows.push((k.id, t.parent_id, t.name.clone()));
            }
        }
        rows.sort_by_key(|(id, _, _)| *id);
        let by_id: std::collections::HashMap<u32, (i32, String)> = rows
            .iter()
            .map(|(id, p, n)| (*id, (*p, n.clone())))
            .collect();
        let mut out: Vec<Vec<(u32, String)>> = vec![Vec::new(); depth.max(1)];
        for (id, parent, name) in rows {
            let mut segs = vec![name];
            let mut up = parent;
            // a chain that does not end (a cycle written by hand) stops at the
            // depth we would not show anyway, instead of hanging the daemon
            for _ in 0..depth {
                if up < 0 {
                    break;
                }
                let Some((p, n)) = by_id.get(&(up as u32)) else {
                    break;
                };
                segs.push(n.clone());
                up = *p;
            }
            segs.reverse();
            let path = segs.join("::");
            let level = path.split("::").count();
            if level <= depth {
                out[level - 1].push((id, path));
            }
        }
        Ok(out)
    }

    /// Mark a page row as moved by a write that did not touch it
    /// (`/focus_page` records the click in `history`, which is not a page row)
    /// and return the new epoch, so the panel's delta carries the row again.
    pub fn mark_page_dirty(&mut self, id: u64) -> StoreResult<u64> {
        self.touch_page(id);
        self.bump_epoch()
    }

    /// The recorded activations of one url: `(hits, last_at)` from `history`,
    /// or zero when the url was never opened. One index probe, exact row only
    /// (the index is a prefix scan, so a short url also matches its longer
    /// children).
    pub fn history_hits(&self, url: &str) -> StoreResult<(u32, u64)> {
        Ok(self
            .history
            .scan::<ByHistoryUrl>(url.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .find_map(|(_, _, row)| {
                row.filter(|r| r.url == url)
                    .map(|r| (r.visits.min(u32::MAX as u64) as u32, r.last_at))
            })
            .unwrap_or((0, 0)))
    }

    /// Subtree of pages opened by `parent` (CDP openerId sorting).
    pub fn page_children(&self, parent_id: u64) -> StoreResult<Vec<(PageKey, Page)>> {
        Ok(self
            .pages
            .scan::<ByPageParent>(&parent_id.to_be_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| {
                // same guard as `pages_of_instance`: the parent link moves
                // (openerId backfill), the old entry stays
                row.filter(|p| p.parent_id == parent_id && p.deleted_at == 0)
                    .map(|p| (pk.decoded, p))
            })
            .collect())
    }

    /// The live row whose CDP target id is exactly `target_id`. Consumers
    /// are CDP-driven (`/open {tabId}`, focus): a target that exists is
    /// an open page, so closed rows do not match.
    ///
    /// A rebind of target_id does NOT move the index entry: okm writes one
    /// entry per document per write and lets the previous one dangle, so a
    /// revived row leaves its old target behind in the index. Hence the row
    /// equality check below — without it a lookup for a target the row has
    /// lost would still answer with that row.
    pub fn page_by_target(&self, target_id: &str) -> StoreResult<Option<(PageKey, Page)>> {
        Ok(self
            .pages
            .scan::<ByTarget>(target_id.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| {
                row.filter(|p| p.target_id == target_id && p.closed_at == 0 && p.deleted_at == 0)
                    .map(|p| (pk.decoded, p))
            })
            .max_by_key(|(_, p)| p.opened_at))
    }

    /// Ranked page recall by a fragment of the addressing text (url or
    /// title) — the rerank `url_search` used to leave to the caller, done
    /// here so the law has one home (the `token_bm25` it shares with the
    /// address bar).
    ///
    /// Recall is substring containment and has no floor: a fragment
    /// shorter than any gram window is still a token, and the page a
    /// caller is about to look for is not less real for having been typed
    /// with two letters. Soft-deleted rows are filtered and are not part
    /// of the corpus statistics; liveness and context filters belong to
    /// the caller, which applies them in ranked order.
    ///
    /// No `limit`, deliberately: the ranking must not be cut before the
    /// caller's filters run — the row a context is looking for can sit
    /// below any fixed depth — so the caller's own walk bounds the work.
    pub fn pages_by_fragment(&self, query: &str) -> StoreResult<Vec<(PageKey, Page)>> {
        let tokens = query_tokens(query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let mut rows: Vec<(PageKey, Page)> = Vec::new();
        for k in all_keys(&self.pages)? {
            // a row that vanished mid-walk is absence, not a shorter corpus
            if let Some(p) = self.pages.get_row(&k)?
                && p.deleted_at == 0
            {
                rows.push((k, p));
            }
        }
        let texts: Vec<(u64, String, String)> = rows
            .iter()
            .map(|(k, p)| {
                let (addr, title) = addressing_parts(&p.url, &p.title);
                (k.id, addr, title)
            })
            .collect();
        let view: Vec<(u64, &str, &str, f64, CharMask)> = texts
            .iter()
            .map(|(id, addr, title)| {
                (
                    *id,
                    addr.as_str(),
                    title.as_str(),
                    (addr.chars().count() + title.chars().count()) as f64,
                    mask_of(addr) | mask_of(title),
                )
            })
            .collect();
        let at: std::collections::HashMap<u64, usize> = rows
            .iter()
            .enumerate()
            .map(|(i, (k, _))| (k.id, i))
            .collect();
        Ok(token_bm25(&view, &tokens)
            .into_iter()
            .map(|(id, _)| rows[at[&id]].clone())
            .collect())
    }

    /// Instance rows for a situation leaf name.
    pub fn instance_by_profile(&self, profile: &str) -> StoreResult<Vec<(InstanceKey, Instance)>> {
        Ok(self
            .instances
            .scan::<ByProfile>(profile.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| row.map(|r| (pk.decoded, r)))
            .collect())
    }

    /// Every remembered width, site-ordered (port of `col show`'s SQL
    /// ORDER BY site; the scan yields id order, so re-sort on the name).
    pub fn site_widths_all(&self) -> StoreResult<Vec<SiteWidth>> {
        let mut rows: Vec<SiteWidth> = Vec::new();
        for k in all_keys(&self.site_widths)? {
            if let Some(row) = self.site_widths.get_row(&k)? {
                rows.push(row);
            }
        }
        rows.sort_by(|a, b| a.site.cmp(&b.site));
        Ok(rows)
    }

    /// Remember (or replace) a site's proportion; returns the bumped
    /// epoch when the stored value actually changed (epoch discipline:
    /// writing the same proportion again is a silent no-op).
    pub fn site_width_put(&mut self, site: &str, proportion: f64) -> StoreResult<Option<u64>> {
        let q = okm_core::Quant::<4>::new(proportion);
        if let Some((k, mut row)) = self.site_width(site)? {
            if row.proportion == q {
                return Ok(None);
            }
            row.proportion = q;
            self.site_widths.put(&k, &row)?;
        } else {
            let k = SiteWidthKey {
                id: self.next_id(state::SITE_WIDTH_ID)? as u32,
            };
            self.site_widths.put(
                &k,
                &SiteWidth {
                    site: site.to_string(),
                    proportion: q,
                },
            )?;
        }
        Ok(Some(self.bump_epoch()?))
    }

    /// The SiteWidth row for a host, if remembered.
    pub fn site_width(&self, site: &str) -> StoreResult<Option<(SiteWidthKey, SiteWidth)>> {
        Ok(self
            .site_widths
            .scan::<BySite>(site.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .find_map(|(_, pk, row)| row.map(|r| (pk.decoded, r))))
    }

    /// One open-verb visit: bump the History row for `url` (create on
    /// first sight). Visits always count — no epoch-bump discipline here:
    /// History is not a panel-visible collection (nothing re-scans on it),
    /// and the open write's own notification already rides the verb.
    pub fn history_bump(&mut self, url: &str, title: &str, ts: u64) -> StoreResult<()> {
        let hit = self
            .history
            .scan::<ByHistoryUrl>(url.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            // The index is a prefix scan, so a short url also matches every
            // longer url that starts with it (`/` vs `/a/b`). Taking the first
            // hit merged unrelated rows; the row must be the exact one.
            .find_map(|(_, pk, row)| row.filter(|r| r.url == url).map(|r| (pk.decoded, r)));
        match hit {
            Some((k, mut row)) => {
                row.visits += 1;
                row.last_at = ts;
                if !title.is_empty() {
                    row.title = title.to_string();
                }
                self.history.put(&k, &row)?;
                self.sync_history_index(k.id, &row);
            }
            None => {
                let k = HistoryKey {
                    id: self.next_id(state::HISTORY_ID)?,
                };
                let row = History {
                    url: url.to_string(),
                    title: title.to_string(),
                    visits: 1,
                    last_at: ts,
                };
                self.history.put(&k, &row)?;
                self.sync_history_index(k.id, &row);
            }
        }
        Ok(())
    }

    /// One imported history row: fold an interchange record into the table.
    ///
    /// `max` rather than `+=` or assignment, because an import file describes a
    /// world state, not a stream of events: re-running the same import must be a
    /// no-op, while a fresher file still wins. It also keeps a stale export from
    /// walking a live row's counter or timestamp backwards. Returns whether the
    /// row was created (as opposed to folded into an existing one).
    pub fn history_absorb(
        &mut self,
        url: &str,
        title: &str,
        visits: u64,
        last_at: u64,
    ) -> StoreResult<bool> {
        let hit = self
            .history
            .scan::<ByHistoryUrl>(url.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            // Exact url only: the index entry is a prefix of longer urls too.
            .find_map(|(_, pk, row)| row.filter(|r| r.url == url).map(|r| (pk.decoded, r)));
        match hit {
            Some((k, mut row)) => {
                row.visits = row.visits.max(visits);
                row.last_at = row.last_at.max(last_at);
                if !title.is_empty() {
                    row.title = title.to_string();
                }
                self.history.put(&k, &row)?;
                self.sync_history_index(k.id, &row);
                Ok(false)
            }
            None => {
                let k = HistoryKey {
                    id: self.next_id(state::HISTORY_ID)?,
                };
                let row = History {
                    url: url.to_string(),
                    title: title.to_string(),
                    visits: visits.max(1),
                    last_at,
                };
                self.history.put(&k, &row)?;
                self.sync_history_index(k.id, &row);
                Ok(true)
            }
        }
    }

    /// Every history row (id order; the caller ranks).
    pub fn history_all(&self) -> StoreResult<Vec<History>> {
        let mut rows: Vec<History> = Vec::new();
        for k in all_keys(&self.history)? {
            if let Some(h) = self.history.get_row(&k)? {
                rows.push(h);
            }
        }
        Ok(rows)
    }

    /// The resident corpus, built from the table on first use.
    ///
    /// Built here rather than in `open` so a store that never serves the bar
    /// pays nothing. This is the table's only scan left: point reads +
    /// payload decodes, once, instead of once per keystroke.
    fn ensure_history_index(&self) -> StoreResult<()> {
        if self.history_index_built.get() {
            return Ok(());
        }
        let mut idx = HistoryIndex::default();
        for k in all_keys(&self.history)? {
            if let Some(h) = self.history.get_row(&k)? {
                idx.upsert(k.id, &h);
            }
        }
        *self.history_index.borrow_mut() = idx;
        self.history_index_built.set(true);
        Ok(())
    }

    /// Keep the corpus in step with a write. An index that was never built has
    /// nothing to keep: its first build reads the table, which already carries
    /// the row.
    fn sync_history_index(&mut self, id: u64, row: &History) {
        if self.history_index_built.get() {
            self.history_index.get_mut().upsert(id, row);
        }
    }

    /// The address bar's ranking over the History log: layers, not weights
    /// (it was four legs fused with RRF until 2026-12-02 — see
    /// [`HistoryIndex::search`] for why that had to go, and for the order
    /// inside each layer):
    ///   0. a host label IS the query: `sap` → `sap.xinminghui.com`, `news` →
    ///      `news.ycombinator.com`, `xinminghui` → `xinminghui.com`;
    ///   1. the site's name starts like the query — the registrable host label
    ///      as its prefix or (two/three letters) its letters in order:
    ///      `xinminghui` → `xinminghui.com`, `gh` → `github`;
    ///   2. a subdomain's name starts like it (`news.ycombinator.com`,
    ///      `rustpython.github.io`);
    ///   3. the query's tokens are contained in the scheme-stripped address or
    ///      the title — BM25 decides membership here, weighted by how rare each
    ///      token is (idf is what keeps a URL's noise from scoring: what every
    ///      address shares weighs nothing);
    ///   4. the query's letters are in order in one of the two halves
    ///      (`sim_score`: "ghb" → github).
    ///
    /// Visits and recency order the list within a layer; they never put a row
    /// into it, so a heavily visited but unmatched address stays out of a
    /// non-empty query's answer.
    ///
    /// Recall is still a pass over every row — the fuzzy half is what forces
    /// it, and a subsequence is not a substring of anything, so no index can
    /// answer "ghb" (a character-set index answers by recalling most of the
    /// log: the same pass with worse locality). Three things make the pass
    /// affordable, and none of them changes the order:
    ///   - the row's [`CharMask`] rejects a row before either half is read (a
    ///     row missing one query character cannot contain the token nor hold the
    ///     subsequence);
    ///   - an ASCII query over an ASCII row (nearly all rows) runs on bytes, not
    ///     chars, and the subsequence stops once every query char is placed;
    ///   - the token half hands back at most [`LEG_DEPTH`] rows (it is only a
    ///     membership set now), ordered with a selection pass instead of a full
    ///     sort. The site layer needs no recall at all: it reads the label it
    ///     already carries.
    ///
    /// On the 60k-row log those took one query from ~150ms to 40–80ms; the rest
    /// is the scan itself. Where it runs is the other half: over the resident
    /// corpus ([`HistoryIndex`]), with the addressing text already folded — not
    /// over the table. That is also why the two read indexes this law once had
    /// (`by_addr`, `by_title`) stay gone: they had nothing left to prune once
    /// the pass became the recall, and a `by_last_at` index would only serve the
    /// empty query, which the corpus answers from memory.
    ///
    /// The empty query is not a search: it answers the most recently opened
    /// rows, newest first — the bar's first state asks where you were, not
    /// what matches.
    pub fn history_search(&self, query: &str, limit: usize) -> StoreResult<Vec<History>> {
        self.ensure_history_index()?;
        let q = query.trim().to_lowercase();
        let idx = self.history_index.borrow();
        Ok(if q.is_empty() {
            idx.recent(limit)
        } else {
            idx.search(&q, limit)
        })
    }

    /// Append one event to the log; returns the assigned id (the live
    /// fan-out rides it — a replayed consumer and a live consumer see
    /// the same id). Append-only: no update or delete path exists, and
    /// the epoch never moves for a log write (panel-invisible collection).
    pub fn emit_event(&mut self, kind: &str, args: String, at: u64) -> StoreResult<u64> {
        let id = self.next_id(state::EVENT_ID)?;
        self.events.put(
            &EventKey { id },
            &Event {
                kind: kind.to_string(),
                args,
                at,
            },
        )?;
        Ok(id)
    }

    /// Replay the log after `cursor` (id-ordered, capped). A consumer
    /// owns its checkpoint: it advances the cursor only past the rows it
    /// has durably handled.
    pub fn events_since(&self, cursor: u64, limit: usize) -> StoreResult<Vec<(u64, Event)>> {
        let mut out = Vec::new();
        for k in all_keys(&self.events)?
            .into_iter()
            .filter(|k| k.id > cursor)
            .take(limit)
        {
            if let Some(e) = self.events.get_row(&k)? {
                out.push((k.id, e));
            }
        }
        Ok(out)
    }

    /// The log's current head id (the counter, no allocation) — an
    /// extension session starts its cursor here: a fresh subscriber does
    /// not replay history (the aura ADR-0014 subscribe rule; a consumer
    /// that wants the past advances its own cursor through `/events`).
    pub fn event_head(&self) -> StoreResult<u64> {
        self.state_u64(state::EVENT_ID)
    }

    // ---- hooks (ns 9): the page-side rule path --------------------------

    /// One hook by its upsert identity (`name`), through the by_name func
    /// index — the write path's lookup, so the probe encoding cannot drift
    /// from the index's.
    pub fn hook_by_name(&self, name: &str) -> StoreResult<Option<(HookKey, Hook)>> {
        Ok(self
            .hooks
            .scan::<ByHookName>(name.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| row.map(|h| (pk.decoded, h)))
            .next())
    }

    /// Idempotent upsert on `name`: an existing hook is updated in place
    /// (same id, new payload), `updated_at` advances either way. Returns
    /// `(id, created)`. No epoch bump — hooks are panel-invisible
    /// (SCHEMA ns 9, the History/Event discipline).
    pub fn hook_upsert(
        &mut self,
        name: &str,
        matches: &str,
        code: &str,
        enabled: u8,
        at: u64,
    ) -> StoreResult<(u64, bool)> {
        let row = Hook {
            name: name.to_string(),
            matches: matches.to_string(),
            code: code.to_string(),
            enabled,
            updated_at: at,
        };
        match self.hook_by_name(name)? {
            Some((k, _)) => {
                self.hooks.put(&k, &row)?;
                Ok((k.id, false))
            }
            None => {
                let k = HookKey {
                    id: self.next_id(state::HOOK_ID)?,
                };
                self.hooks.put(&k, &row)?;
                Ok((k.id, true))
            }
        }
    }

    /// Every hook, id order (the operator-facing read).
    pub fn hooks_all(&self) -> StoreResult<Vec<(HookKey, Hook)>> {
        let mut rows: Vec<(HookKey, Hook)> = Vec::new();
        for k in all_keys(&self.hooks)? {
            if let Some(h) = self.hooks.get_row(&k)? {
                rows.push((k, h));
            }
        }
        rows.sort_by_key(|(k, _)| k.id);
        Ok(rows)
    }

    /// The enabled hooks, id order — exactly what the injection bridge
    /// composes into guarded sources.
    pub fn hooks_enabled(&self) -> StoreResult<Vec<Hook>> {
        Ok(self
            .hooks_all()?
            .into_iter()
            .filter(|(_, h)| h.enabled == 1)
            .map(|(_, h)| h)
            .collect())
    }

    /// Delete by name; `false` when there was nothing to delete. The row does
    /// not have to be in hand: `purge` derives its removal set from the STORED
    /// row, so the lookup is only the existence check and the name-to-key hop.
    pub fn hook_delete_by_name(&mut self, name: &str) -> StoreResult<bool> {
        match self.hook_by_name(name)? {
            Some((k, _)) => self.hooks.purge(&k),
            None => Ok(false),
        }
    }

    // ---- ad filters (ns 10): the rules the adblock extension pulls ---------

    pub fn ad_rule_by_filter(&self, filter: &str) -> StoreResult<Option<(AdRuleKey, AdRule)>> {
        Ok(self
            .ad_rules
            .scan::<ByAdFilter>(filter.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| row.map(|r| (pk.decoded, r)))
            .next())
    }

    /// Idempotent upsert on `filter`; returns `(id, created)`.
    pub fn ad_rule_upsert(
        &mut self,
        filter: &str,
        note: &str,
        enabled: u8,
        at: u64,
    ) -> StoreResult<(u64, bool)> {
        let row = AdRule {
            filter: filter.to_string(),
            note: note.to_string(),
            enabled,
            updated_at: at,
        };
        match self.ad_rule_by_filter(filter)? {
            Some((k, _)) => {
                self.ad_rules.put(&k, &row)?;
                Ok((k.id, false))
            }
            None => {
                let k = AdRuleKey {
                    id: self.next_id(state::AD_RULE_ID)?,
                };
                self.ad_rules.put(&k, &row)?;
                Ok((k.id, true))
            }
        }
    }

    pub fn ad_rules_all(&self) -> StoreResult<Vec<(AdRuleKey, AdRule)>> {
        let mut rows: Vec<(AdRuleKey, AdRule)> = Vec::new();
        for k in all_keys(&self.ad_rules)? {
            if let Some(r) = self.ad_rules.get_row(&k)? {
                rows.push((k, r));
            }
        }
        rows.sort_by_key(|(k, _)| k.id);
        Ok(rows)
    }

    /// The enabled filters, id order — what `/adblock` serves the extension.
    pub fn ad_rules_enabled(&self) -> StoreResult<Vec<String>> {
        Ok(self
            .ad_rules_all()?
            .into_iter()
            .filter(|(_, r)| r.enabled == 1)
            .map(|(_, r)| r.filter)
            .collect())
    }

    pub fn ad_rule_delete_by_filter(&mut self, filter: &str) -> StoreResult<bool> {
        match self.ad_rule_by_filter(filter)? {
            Some((k, _)) => self.ad_rules.purge(&k),
            None => Ok(false),
        }
    }

    // ---- export rules (ns 13): templates and per-site bindings ------------

    pub fn extract_rule_by_key(&self, key: &str) -> StoreResult<Option<(ExtractRuleKey, ExtractRule)>> {
        Ok(self
            .extract_rules
            .scan::<ByExtractKey>(key.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| row.map(|r| (pk.decoded, r)))
            .next())
    }

    /// Upsert on `key`. The whole row is passed because a template is ten fields
    /// and a positional call of that length says nothing at the call site.
    pub fn extract_rule_put(&mut self, row: &ExtractRule) -> StoreResult<(u64, bool)> {
        match self.extract_rule_by_key(&row.key)? {
            Some((k, _)) => {
                self.extract_rules.put(&k, row)?;
                Ok((k.id, false))
            }
            None => {
                let k = ExtractRuleKey {
                    id: self.next_id(state::EXTRACT_RULE_ID)?,
                };
                self.extract_rules.put(&k, row)?;
                Ok((k.id, true))
            }
        }
    }

    pub fn extract_rules_all(&self) -> StoreResult<Vec<(ExtractRuleKey, ExtractRule)>> {
        let mut rows: Vec<(ExtractRuleKey, ExtractRule)> = Vec::new();
        for k in all_keys(&self.extract_rules)? {
            if let Some(r) = self.extract_rules.get_row(&k)? {
                rows.push((k, r));
            }
        }
        rows.sort_by_key(|(k, _)| k.id);
        Ok(rows)
    }

    pub fn extract_rule_delete(&mut self, key: &str) -> StoreResult<bool> {
        match self.extract_rule_by_key(key)? {
            Some((k, _)) => self.extract_rules.purge(&k),
            None => Ok(false),
        }
    }

    /// The row that IS this url (the newest live one). Used where the url is the
    /// only handle the caller has — an export arrives with a url, and the file it
    /// writes is named after the row.
    pub fn page_id_for_url(&self, url: &str) -> StoreResult<Option<u64>> {
        let mut best: Option<(u64, u64)> = None;
        for k in all_keys(&self.pages)? {
            if let Some(p) = self.pages.get_row(&k)?
                && p.url == url
                && p.deleted_at == 0
                && best.is_none_or(|(_, opened)| p.opened_at > opened)
            {
                best = Some((k.id, p.opened_at));
            }
        }
        Ok(best.map(|(id, _)| id))
    }

    pub fn setting_by_key(&self, key: &str) -> StoreResult<Option<(SettingKey, Setting)>> {
        Ok(self
            .settings
            .scan::<BySettingKey>(key.as_bytes())
            .collect::<okm_core::error::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(_, pk, row)| row.map(|r| (pk.decoded, r)))
            .next())
    }

    /// Upsert on `key`: one row per key, so a save cannot leave a second copy of
    /// the same override behind for a reader to find instead.
    pub fn setting_put(&mut self, key: &str, value: &str, now_ms: u64) -> StoreResult<(u64, bool)> {
        let row = Setting {
            key: key.to_string(),
            value: value.to_string(),
            updated_at: now_ms,
        };
        match self.setting_by_key(key)? {
            Some((k, _)) => {
                self.settings.put(&k, &row)?;
                Ok((k.id, false))
            }
            None => {
                let k = SettingKey {
                    id: self.next_id(state::SETTING_ID)?,
                };
                self.settings.put(&k, &row)?;
                Ok((k.id, true))
            }
        }
    }

    pub fn setting_delete(&mut self, key: &str) -> StoreResult<bool> {
        match self.setting_by_key(key)? {
            Some((k, _)) => self.settings.purge(&k),
            None => Ok(false),
        }
    }

    pub fn settings_all(&self) -> StoreResult<Vec<(SettingKey, Setting)>> {
        let mut rows: Vec<(SettingKey, Setting)> = Vec::new();
        for k in all_keys(&self.settings)? {
            if let Some(r) = self.settings.get_row(&k)? {
                rows.push((k, r));
            }
        }
        rows.sort_by(|a, b| a.1.key.cmp(&b.1.key));
        Ok(rows)
    }

    /// Last-known title for a URL from any live page row (the open verb
    /// uses it to refresh the history label). Full-table scan: acceptable
    /// at page scale, and this runs inside the verb's short lock anyway.
    pub fn page_title_for_url(&self, url: &str) -> StoreResult<Option<String>> {
        let mut best: Option<Page> = None;
        for k in all_keys(&self.pages)? {
            if let Some(p) = self.pages.get_row(&k)?
                && p.url == url
                && p.deleted_at == 0
                && !p.title.is_empty()
                && best.as_ref().is_none_or(|b| p.opened_at > b.opened_at)
            {
                best = Some(p);
            }
        }
        Ok(best.map(|p| p.title))
    }

    /// Tag ids linked to a page — the forward direction, one prefix read on
    /// the relation table's own key (`page` leads it).
    pub fn tags_of_page(&self, page: &PageKey) -> StoreResult<Vec<TagKey>> {
        let probe = PrefixProbe::<PageTagKey>::new(page.id.to_be_bytes().to_vec());
        let mut out = Vec::new();
        for key in self.page_tags.scan_keys(&probe) {
            out.push(TagKey { id: key?.tag });
        }
        Ok(out)
    }

    /// Pages carrying a tag — the reverse direction, read through the declared
    /// lead face (`by_tag`). Its segment is the key's own `tag` bytes, so the
    /// tail is the whole pair and the page id comes straight out of it.
    pub fn pages_of_tag(&self, tag: &TagKey) -> StoreResult<Vec<PageKey>> {
        // Keys, not documents: the answer is the key tail of every entry and
        // nothing in the payload, so the payload tuple names `parts::Key` alone
        // and no row is ever fetched (the face's segment is the key's own bytes,
        // exactly the probe).
        self.page_tags
            .scan_exact::<__OkmLead_PageTag_by_tag>(&tag.id.to_be_bytes()[..])
            .parts::<(parts::Key,)>()
            .map(|hit| {
                hit.map(|(pk,)| PageKey {
                    id: pk.decoded.page,
                })
            })
            .collect::<okm_core::error::Result<Vec<_>>>()
    }

    /// Link a page to a tag (idempotent: the pair is the key, so a repeat
    /// write is the same entry).
    pub fn link_page_tag(&mut self, page: &PageKey, tag: &TagKey) -> StoreResult<()> {
        self.page_tags.put(
            &PageTagKey {
                page: page.id,
                tag: tag.id,
            },
            &PageTag {},
        )?;
        // the row renders its tag ids, so an edge change is a page-row change
        self.touch_page(page.id);
        Ok(())
    }

    pub fn unlink_page_tag(&mut self, page: &PageKey, tag: &TagKey) -> StoreResult<()> {
        self.page_tags.purge(&PageTagKey {
            page: page.id,
            tag: tag.id,
        })?;
        self.touch_page(page.id);
        Ok(())
    }
}
