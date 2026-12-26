//! The tools: what each one reads from qBittorrent or asks it to do.

use super::Ctx;
use crate::config::Settings;
use crate::log::Logger;
use crate::{folders, platform, proton, qbit, sync};
use serde_json::{json, Value};

const MAX_TORRENTS: usize = 200;
const MAX_FILES: usize = 200;
const MAX_SUBFOLDERS: usize = 50;
const MAX_RESULTS: usize = 30;
const MAX_PATTERN: usize = 200;
/// Text such as a search result's name or a tracker's message comes from strangers: one line,
/// this long at most.
const MAX_FOUND_TEXT: usize = 200;
/// The names of torrents and their files, which can be long paths.
const MAX_NAME: usize = 500;
const SEARCH_POLL: std::time::Duration = std::time::Duration::from_millis(500);
/// Tries at deleting a finished search, and the pause between them.
const DELETE_TRIES: u32 = 3;
const DELETE_PAUSE: std::time::Duration = std::time::Duration::from_millis(300);

const NOT_DELETED: &str = "qBittorrent didn't confirm it deleted this search. It stays in qBittorrent's memory until qBittorrent restarts.";

/// qBittorrent's search categories.
pub const CATEGORIES: [&str; 9] = ["all", "movies", "tv", "music", "games", "anime", "software", "pictures", "books"];

const NO_SEARCH: &str = "qBittorrent's search needs Python and at least one search plugin. Install Python, then add plugins in qBittorrent's Search tab under Search plugins.";
const NO_PLUGINS: &str =
    "qBittorrent has no search plugins turned on. Turn some on, or add them, in qBittorrent's Search tab under Search plugins.";
const TORRENT_FIELDS: [&str; 12] =
    ["hash", "name", "state", "progress", "size", "dlspeed", "upspeed", "num_seeds", "num_complete", "num_leechs", "num_incomplete", "eta"];
const PROPERTY_FIELDS: [&str; 8] = ["save_path", "total_size", "addition_date", "comment", "peers", "peers_total", "seeds", "seeds_total"];

/// qBittorrent's filter names. `stopped`/`paused` and `running`/`resumed` are the same filter
/// under the names of Web API 2.11 and later, and of earlier versions.
pub const FILTERS: [&str; 16] = [
    "all",
    "downloading",
    "seeding",
    "completed",
    "stopped",
    "paused",
    "running",
    "resumed",
    "active",
    "inactive",
    "stalled",
    "stalled_uploading",
    "stalled_downloading",
    "checking",
    "moving",
    "errored",
];

/// Runs one tool. Ok is the text for the AI; Err is the text of a failed call.
pub fn call(name: &str, args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    match name {
        "status" => Ok(compact(&status(s, ctx))),
        "list_torrents" => list_torrents(args, s, ctx),
        "torrent_details" => torrent_details(args, s, ctx),
        "list_folders" => list_folders(s, ctx),
        "search" => search(args, s, ctx),
        "add_torrent" => add_torrent(args, s, ctx),
        _ => manage(name, args, s, ctx),
    }
}

/// One line of JSON: a large library pretty-printed can pass the output limit of AI apps.
fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// The named fields of a qBittorrent object, and no others.
fn pick(v: &Value, keys: &[&str]) -> Value {
    Value::Object(keys.iter().filter_map(|k| v.get(*k).map(|x| (k.to_string(), x.clone()))).collect())
}

/// A v1 info hash, or a v2 one, in hex. Anything else never reaches a URL or a form.
pub fn valid_hash(h: &str) -> bool {
    (h.len() == 40 || h.len() == 64) && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Web API 2.11 (qBittorrent 5) renamed pause and resume to stop and start, and the filters
/// with them.
pub fn uses_stop(v: (u32, u32)) -> bool {
    v >= (2, 11)
}

/// Web API 2.13.1 (qBittorrent 5.2) can fetch a link through a search plugin when adding it.
fn has_downloader(v: (u32, u32, u32)) -> bool {
    v >= (2, 13, 1)
}

const OLD_DOWNLOADER: &str = " This qBittorrent is older than 5.2 and can't fetch a result through its search plugin, so this one may not load. If it doesn't appear, add it from qBittorrent's Search tab.";

/// Why there is no session, and what ends the wait.
fn refused(wait: sync::Wait) -> String {
    match wait {
        sync::Wait::Until(at) => format!(
            "qBittorrent refused the Web UI login (wrong user name or password). Port Sync tries again at {}, or at once when the user clicks Sync now in its tray menu.",
            crate::clock::minute(at)
        ),
        sync::Wait::Ban => "qBittorrent refused the Web UI login: it has banned this PC for a while after too many failed logins. The user can correct the login, quit and reopen qBittorrent, then click Sync now in Port Sync's tray menu.".into(),
        sync::Wait::User => "qBittorrent refused the Web UI login (wrong user name or password). Port Sync has stopped trying, so that qBittorrent doesn't ban this PC. The user has to correct qbitUser or the password, then click Sync now in Port Sync's tray menu.".into(),
    }
}

/// Logs in with Port Sync's saved password. After a refusal, by this or any other process,
/// it waits as the tray does: qBittorrent bans an address after 5 failures, and each AI
/// session runs its own `--mcp`.
pub fn session(s: &Settings, ctx: &mut Ctx) -> Result<qbit::Session, String> {
    if let Some(wait) = ctx.refusals.wait(s) {
        return Err(refused(wait));
    }
    let password = platform::read_password(&s.pass_file())?;
    match qbit::login(&s.qbit_url, &s.qbit_user, &password, ctx.answer_limit) {
        Ok(session) => {
            ctx.refusals.clear(s);
            Ok(session)
        }
        Err(qbit::LoginError::Rejected) => Err(refused(ctx.refusals.note(s, false))),
        Err(qbit::LoginError::Banned) => Err(refused(ctx.refusals.note(s, true))),
        Err(qbit::LoginError::Unreachable) => {
            Err(format!("qBittorrent's Web UI did not answer at {}. Is qBittorrent running with the Web UI on?", s.qbit_url))
        }
        Err(qbit::LoginError::Address(reason)) => Err(clip(&reason, MAX_FOUND_TEXT)),
        Err(qbit::LoginError::Tls(reason)) => Err(format!("{}: {}. Check qbitUrl and the Web UI's certificate.", sync::TLS_FAILED, reason)),
    }
}

/// Logs in, does `f`, and logs out again whatever `f` returned.
fn with_session<T>(s: &Settings, ctx: &mut Ctx, f: impl FnOnce(&qbit::Session) -> Result<T, String>) -> Result<T, String> {
    let q = session(s, ctx)?;
    let result = f(&q);
    q.logout();
    result
}

/// What Port Sync knows without qBittorrent, then what qBittorrent says, or why it couldn't.
fn status(s: &Settings, ctx: &mut Ctx) -> Value {
    let forwarded = proton::forwarded_port(&s.proton_logs);
    let mut v = json!({
        "forwarded_port": forwarded,
        "adapter": { "configured": s.adapter, "up": platform::adapter_up(&s.adapter) },
    });
    let answer = with_session(s, ctx, |q| {
        let prefs = q.get_json("/api/v2/app/preferences")?;
        let transfer = q.get_json("/api/v2/transfer/info")?;
        Ok((prefs, transfer, q.interfaces().unwrap_or_default()))
    });
    match answer {
        Ok((prefs, transfer, list)) => {
            let listen = prefs["listen_port"].as_i64();
            v["listen_port"] = json!(listen);
            v["in_sync"] = json!(listen.is_some() && listen == forwarded.map(i64::from));
            v["bound_interface"] = json!(prefs["current_network_interface"].as_str().map(|id| qbit::iface_name(&list, id)));
            v["connection_status"] = transfer["connection_status"].clone();
            v["dht_nodes"] = transfer["dht_nodes"].clone();
            v["dl_speed"] = transfer["dl_info_speed"].clone();
            v["up_speed"] = transfer["up_info_speed"].clone();
        }
        Err(e) => v["qbittorrent_error"] = json!(e),
    }
    v
}

fn list_torrents(args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let filter = match args.get("filter") {
        None | Some(Value::Null) => "all",
        Some(f) => FILTERS
            .iter()
            .copied()
            .find(|name| f.as_str() == Some(name))
            .ok_or_else(|| format!("Unknown filter {}. Use one of: {}.", f, FILTERS.join(", ")))?,
    };
    with_session(s, ctx, |q| {
        let filter = match (filter, filter != "all" && uses_stop(q.webapi_version()?)) {
            ("paused", true) => "stopped",
            ("resumed", true) => "running",
            ("stopped", false) => "paused",
            ("running", false) => "resumed",
            (f, _) => f,
        };
        let all = q.get_json(&format!("/api/v2/torrents/info?filter={}&sort=added_on&reverse=true", filter))?;
        let all = all.as_array().ok_or("torrents/info did not answer a list")?;
        let torrents: Vec<Value> = all.iter().take(MAX_TORRENTS).map(|t| with_safe_name(pick(t, &TORRENT_FIELDS))).collect();
        let mut v = json!({ "total": all.len(), "torrents": torrents });
        if all.len() > MAX_TORRENTS {
            v["left_out"] = json!(all.len() - MAX_TORRENTS);
        }
        Ok(compact(&v))
    })
}

/// `%XX` and `+` decoded, for a magnet's display name.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(v) => {
                    out.push(v);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text from qBittorrent or a link, made safe for one sync.log line and cut to 80 characters.
fn one_line(s: &str) -> String {
    clip(s, 80)
}

/// A character that shows nothing or turns the text around: it can hide a link, or words only
/// the AI reads.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Text as one line of at most `max` characters, the last an ellipsis when it was cut.
fn clip(s: &str, max: usize) -> String {
    let shown = s.chars().filter(|c| !invisible(*c));
    let clean: String = shown.map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let clean = clean.trim();
    if clean.chars().count() > max {
        clean.chars().take(max - 1).collect::<String>() + "…"
    } else {
        clean.to_string()
    }
}

/// A magnet link's display name (`dn`), for the log in place of the link and its trackers.
fn magnet_name(url: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let dn = query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case("dn")).map(|(_, v)| v))?;
    Some(name_text(&decode(dn), 80)).filter(|n| !n.is_empty())
}

/// A tracker as `scheme://host[:port]`: the path and query of a private tracker hold the
/// passkey, which must not reach the AI. DHT, PeX and LSD entries stay as they are.
fn tracker_address(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, _)) => format!("{}://{}", one_line(scheme), link_host(url)),
        None => one_line(url),
    }
}

/// The host of an http(s) link, without the user, path or query, which can hold a passkey.
fn link_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    one_line(host)
}

/// Where downloads may go: qBittorrent's default folder, when it is a folder on this PC, and
/// the folders in `downloadFolders`, each as a path in the usual form.
struct Roots {
    /// What qBittorrent answered for its default folder.
    qbit_default: String,
    default: Option<String>,
    listed: Vec<String>,
}

impl Roots {
    fn all(&self) -> Vec<String> {
        self.default.iter().chain(&self.listed).cloned().collect()
    }
}

fn roots(q: &qbit::Session, s: &Settings) -> Result<Roots, String> {
    let qbit_default = q.get_text("/api/v2/app/defaultSavePath")?.trim().to_string();
    let default = folders::parse(&qbit_default).ok().map(|p| folders::show(&p));
    let mut listed: Vec<String> = Vec::new();
    for path in s.download_folders.iter().filter_map(|f| folders::parse(f).ok()).map(|p| folders::show(&p)) {
        let same = |other: &String| other.to_lowercase() == path.to_lowercase();
        if !default.iter().any(same) && !listed.iter().any(same) {
            listed.push(path);
        }
    }
    Ok(Roots { qbit_default, default, listed })
}

/// One allowed folder: whether it is there, and the folders directly inside it.
fn folder_entry(path: &str, default: bool) -> Value {
    let dir = std::path::Path::new(path);
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort_by_key(|n| n.to_lowercase());
    let mut v = json!({ "folder": path, "default": default, "exists": dir.is_dir() });
    if names.len() > MAX_SUBFOLDERS {
        v["more"] = json!(names.len() - MAX_SUBFOLDERS);
        names.truncate(MAX_SUBFOLDERS);
    }
    v["subfolders"] = json!(names);
    v
}

fn list_folders(s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let r = with_session(s, ctx, |q| roots(q, s))?;
    let mut list: Vec<Value> = r.default.iter().map(|d| folder_entry(d, true)).collect();
    list.extend(r.listed.iter().map(|f| folder_entry(f, false)));
    let mut v = json!({ "folders": list });
    if r.default.is_none() {
        v["default_folder"] = json!(r.qbit_default);
        v["note"] = json!("qBittorrent's default folder is not a folder on this PC, so only the folders in downloadFolders can be used.");
    }
    Ok(compact(&v))
}

/// The `folder` argument, checked as a path before anything is sent. None when left out.
fn folder_arg(args: &Value) -> Result<Option<String>, String> {
    match args.get("folder") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(f)) => folders::parse(f).map(|_| Some(f.clone())),
        Some(_) => Err("folder must be a folder path from list_folders, or a folder inside one.".into()),
    }
}

/// Runs a search with the enabled plugins, keeps the links in `ctx` and gives the AI the rest.
fn search(args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("").trim();
    if pattern.is_empty() {
        return Err("Give the words to search for in pattern.".into());
    }
    if pattern.chars().any(char::is_control) {
        return Err("Search for one line of words, with no line breaks.".into());
    }
    if pattern.chars().count() > MAX_PATTERN {
        return Err(format!("Keep the search to {} characters or fewer.", MAX_PATTERN));
    }
    let category = match args.get("category") {
        None | Some(Value::Null) => "all",
        Some(c) => CATEGORIES
            .iter()
            .copied()
            .find(|name| c.as_str() == Some(name))
            .ok_or_else(|| format!("Unknown category {}. Use one of: {}.", c, CATEGORIES.join(", ")))?,
    };
    // A failed search must not leave the last one's numbers pointing at other torrents.
    ctx.results.clear();
    ctx.results_from = s.qbit_url.clone();
    let wait = ctx.search_wait;
    let (found, deleted) = with_session(s, ctx, |q| {
        let plugins = q.get_json("/api/v2/search/plugins")?;
        // qBittorrent runs Python to read its plugins: without Python the list is empty.
        let plugins = plugins.as_array().cloned().unwrap_or_default();
        if plugins.is_empty() {
            return Err(NO_SEARCH.into());
        }
        if !plugins.iter().any(|p| p["enabled"] == true) {
            return Err(NO_PLUGINS.into());
        }
        let started = q
            .post_form_reason("/api/v2/search/start", &[("pattern", pattern), ("category", category), ("plugins", "enabled")])
            .map_err(|e| format!("qBittorrent did not start the search: {}", clip(&e, MAX_FOUND_TEXT)))?;
        let id = serde_json::from_str::<Value>(&started).ok().and_then(|v| v["id"].as_i64()).ok_or("search/start did not answer an id")?;
        let id = id.to_string();
        let found = search_results(q, &id, wait);
        // A job outlives the Web UI session in qBittorrent, so it goes whatever happened.
        let _ = q.post_form_status("/api/v2/search/stop", &[("id", &id)]);
        Ok((found, delete_search(q, &id)))
    })?;
    let (mut list, timed_out) = match (found, deleted) {
        (Ok(found), _) => found,
        (Err(e), true) => return Err(e),
        (Err(e), false) => return Err(format!("{} {}", e, NOT_DELETED)),
    };
    let seeds = |r: &Value| r["nbSeeders"].as_i64().unwrap_or(-1);
    list.sort_by_key(|r| std::cmp::Reverse(seeds(r).max(0)));
    let total = list.len();
    let mut shown = Vec::new();
    ctx.results.clear();
    for (i, r) in list.iter().take(MAX_RESULTS).enumerate() {
        let name = name_text(r["fileName"].as_str().unwrap_or(""), MAX_FOUND_TEXT);
        let date = r["pubDate"].as_i64().filter(|d| *d > 0).and_then(crate::clock::date);
        shown.push(json!({
            "result": i + 1,
            "name": name,
            "size": r["fileSize"].as_i64(),
            "seeds": seeds(r),
            "leechers": r["nbLeechers"].as_i64(),
            "site": clip(&link_host(r["siteUrl"].as_str().unwrap_or("")), MAX_FOUND_TEXT),
            "engine": found_text(&r["engineName"]),
            "date": date,
        }));
        ctx.results.push(crate::mcp::Found {
            name,
            link: r["fileUrl"].as_str().unwrap_or("").to_string(),
            engine: r["engineName"].as_str().unwrap_or("").to_string(),
        });
    }
    let mut v = json!({ "found": total, "timed_out": timed_out, "results": shown });
    if !deleted {
        v["cleanup"] = json!(NOT_DELETED);
    }
    Ok(compact(&v))
}

/// Text a stranger wrote, as one short line without links.
fn found_text(v: &Value) -> String {
    clip(&hide_links(v.as_str().unwrap_or(""), |w| has_link(w) || has_address(w)), MAX_FOUND_TEXT)
}

/// A name a stranger wrote, without links. A bare address stays: release names often hold the
/// site's, and in a file's path a folder name can look like one.
fn name_text(name: &str, max: usize) -> String {
    clip(&hide_links(name, has_link), max)
}

/// The object with its `name` made safe by `name_text`.
fn with_safe_name(mut v: Value) -> Value {
    if let Some(name) = v.get_mut("name") {
        *name = json!(name_text(name.as_str().unwrap_or(""), MAX_NAME));
    }
    v
}

/// Text with the words that `is_link` picks replaced by `[link]`: a plugin could put a download
/// link, with its key or passkey, into a name, and a tracker its announce link into a message.
fn hide_links(text: &str, is_link: fn(&str) -> bool) -> String {
    let shown: String = text.chars().filter(|c| !invisible(*c) && (!c.is_control() || c.is_whitespace())).collect();
    let words: Vec<&str> = shown.split_whitespace().map(|w| if is_link(&plain(w)) { "[link]" } else { w }).collect();
    words.join(" ")
}

/// A word in lower case, with full-width letters and signs as the usual ones.
fn plain(word: &str) -> String {
    let usual = |c: char| match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    };
    word.chars().map(usual).collect::<String>().to_lowercase()
}

/// Whether a word holds a link, or the part of one that can be a key.
fn has_link(w: &str) -> bool {
    let query = w.split_once('?').is_some_and(|(_, q)| q.contains('='));
    let announce = w.split('/').skip(1).any(|part| part.split(|c: char| !c.is_alphanumeric()).next() == Some("announce"));
    query || announce || ["://", "magnet:", "key=", "pass="].iter().any(|s| w.contains(s))
}

/// Whether a word holds an address without `https://`: `www.` or a host with a path.
fn has_address(w: &str) -> bool {
    let host_part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | ':');
    if w.split(|c| !host_part(c)).any(|part| part.rsplit(':').next().is_some_and(|p| p.starts_with("www."))) {
        return true;
    }
    let Some((before, path)) = w.trim_start_matches('/').split_once('/') else { return false };
    let host = before.rsplit(|c| !host_part(c)).next().unwrap_or("");
    let host = host.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(host, |(host, _)| host);
    let host = host.rsplit(':').next().unwrap_or("");
    let domain = host
        .rsplit_once('.')
        .is_some_and(|(name, end)| !name.is_empty() && end.chars().count() > 1 && end.chars().all(char::is_alphabetic));
    path.contains(char::is_alphanumeric) && (domain || host.parse::<std::net::Ipv4Addr>().is_ok())
}

/// Waits for search `id` to finish, or for `wait` to pass, then reads every result it found.
/// A slow answer from qBittorrent can't hold it past `wait`; an overdue search is stopped
/// first, so its results stay put while they are read.
fn search_results(q: &qbit::Session, id: &str, wait: std::time::Duration) -> Result<(Vec<Value>, bool), String> {
    let deadline = std::time::Instant::now() + wait;
    let timed_out = loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break true;
        }
        match q.get_json_within(&format!("/api/v2/search/status?id={}", id), left) {
            Ok(status) if status.as_array().and_then(|l| l.first()).is_some_and(|j| j["status"] == "Stopped") => break false,
            Ok(_) => {}
            Err(_) if std::time::Instant::now() >= deadline => break true,
            Err(e) => return Err(e),
        }
        std::thread::sleep(SEARCH_POLL.min(deadline.saturating_duration_since(std::time::Instant::now())));
    };
    if timed_out {
        let _ = q.post_form_status("/api/v2/search/stop", &[("id", id)]);
    }
    let answer = q.get_json(&format!("/api/v2/search/results?id={}&limit=0", id))?;
    Ok((answer["results"].as_array().cloned().unwrap_or_default(), timed_out))
}

/// Deletes search `id`, trying again after a failed answer. True once qBittorrent says it is
/// gone, or that it has no such search.
fn delete_search(q: &qbit::Session, id: &str) -> bool {
    for i in 0..DELETE_TRIES {
        if i > 0 {
            std::thread::sleep(DELETE_PAUSE);
        }
        if matches!(q.post_form_status("/api/v2/search/delete", &[("id", id)]), Ok(200 | 404)) {
            return true;
        }
    }
    false
}

/// What to add: a link from `url`, or from `result` a search result's link, name and plugin.
/// Results only go back to the qBittorrent they came from.
fn link_arg(args: &Value, ctx: &Ctx, s: &Settings) -> Result<(String, Option<(String, String)>), String> {
    let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    if given("url") && given("result") {
        return Err("Give url or result, not both.".into());
    }
    if !given("url") && !given("result") {
        return Err("Give a link in url, or a number from the last search in result.".into());
    }
    if !given("result") {
        return Ok((args.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string(), None));
    }
    if ctx.results.is_empty() || ctx.results_from != s.qbit_url {
        return Err("There are no search results to add from. Use search first, then add a result by its number.".into());
    }
    let n = args["result"].as_u64().filter(|n| *n >= 1 && *n as usize <= ctx.results.len());
    let n = n.ok_or_else(|| format!("result must be a number from the last search, 1 to {}.", ctx.results.len()))?;
    let found = &ctx.results[n as usize - 1];
    Ok((found.link.clone(), Some((found.name.clone(), found.engine.clone()))))
}

fn add_torrent(args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let folder = folder_arg(args)?;
    let (url, from) = link_arg(args, ctx, s)?;
    let url = url.as_str();
    // qBittorrent reads each line of `urls` as its own link or file path.
    if url.chars().any(char::is_control) {
        return Err("Add one link at a time, with no line breaks in it.".into());
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("magnet:") || lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("Only magnet, http and https links can be added.".into());
    }
    with_session(s, ctx, |q| {
        let folder = match folder {
            Some(f) => Some(folders::check(&f, &roots(q, s)?.all())?),
            None => None,
        };
        add(q, s, url, from.as_ref().map(|(n, e)| (n.as_str(), e.as_str())), folder.as_deref())
    })
}

/// Adds one checked link, into `folder` when there is one, logs it and says what was done.
/// `result` is a search result's name and plugin; without one, the log names a magnet by its
/// own name, or the link by its host.
fn add(q: &qbit::Session, s: &Settings, link: &str, result: Option<(&str, &str)>, folder: Option<&str>) -> Result<String, String> {
    let magnet = link.to_ascii_lowercase().starts_with("magnet:");
    let name = result.map(|(n, _)| n);
    let mut fields = vec![("urls", link)];
    if let Some(f) = folder {
        // In automatic mode qBittorrent ignores savepath and uses the category's folder.
        fields.extend([("savepath", f), ("autoTMM", "false")]);
    }
    // A plugin's link can be a page on its site: only the plugin knows how to get the torrent.
    let mut note = "";
    if let Some((_, engine)) = result.filter(|(_, e)| !magnet && !e.is_empty()) {
        if has_downloader(q.webapi()?) {
            fields.push(("downloader", engine));
        } else {
            note = OLD_DOWNLOADER;
        }
    }
    if q.post_form("/api/v2/torrents/add", &fields)?.contains("Fails") {
        return Err("qBittorrent did not add the torrent.".into());
    }
    let (line, what) = match (name.map(one_line), magnet, magnet_name(link)) {
        (Some(n), _, _) => (format!("mcp: added \"{}\"", n), format!("\"{}\"", n)),
        (None, true, Some(n)) => (format!("mcp: added magnet \"{}\"", n), format!("\"{}\"", n)),
        (None, true, None) => ("mcp: added a magnet link".to_string(), "the magnet link".to_string()),
        (None, false, _) => (format!("mcp: added a torrent link from {}", link_host(link)), "the torrent link".to_string()),
    };
    let (line, text) = match folder {
        Some(f) => (format!("{} to {}", line, f), format!("Added {} to qBittorrent in {}.{}", what, f, note)),
        None => (line, format!("Added {} to qBittorrent.{}", what, note)),
    };
    Logger::new(s.sync_log(), false).line(&line);
    Ok(text)
}

/// The `hashes` argument: lower-case hashes, or `["all"]`. Checked before anything is sent.
fn hashes_arg(args: &Value) -> Result<Vec<String>, String> {
    let list =
        args.get("hashes").and_then(Value::as_array).ok_or("hashes must be a list of torrent hashes from list_torrents, or [\"all\"].")?;
    let mut hashes: Vec<String> = Vec::new();
    for h in list {
        let h = h.as_str().unwrap_or("").to_ascii_lowercase();
        if h != "all" && !valid_hash(&h) {
            return Err(format!("'{}' is not a torrent hash. Use the hash from list_torrents.", h));
        }
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }
    if hashes.is_empty() {
        return Err("No hashes given. Use hashes from list_torrents, or [\"all\"].".into());
    }
    if hashes.len() > 1 && hashes.iter().any(|h| h == "all") {
        return Err("\"all\" can't be mixed with hashes.".into());
    }
    Ok(hashes)
}

/// pause, resume, recheck and reannounce: check the hashes exist, ask qBittorrent, log it.
fn manage(name: &str, args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let (verb, done) = match name {
        "pause" => ("paused", "Paused"),
        "resume" => ("resumed", "Resumed"),
        "recheck" => ("started a recheck of", "Started a recheck of"),
        "reannounce" => ("reannounced", "Reannounced"),
        _ => return Err(format!("unknown tool {}", name)),
    };
    let hashes = hashes_arg(args)?;
    let all = hashes[0] == "all";
    let joined = hashes.join("|");
    let names = with_session(s, ctx, |q| {
        let endpoint = match (name, uses_stop(q.webapi_version()?)) {
            ("pause", true) => "stop",
            ("resume", true) => "start",
            (n, _) => n,
        };
        let mut names = Vec::new();
        if !all {
            let found = q.get_json(&format!("/api/v2/torrents/info?hashes={}", joined))?;
            let found = found.as_array().cloned().unwrap_or_default();
            let name_of = |h: &str| {
                found
                    .iter()
                    .find(|t| t["hash"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(h)))
                    .map(|t| name_text(t["name"].as_str().unwrap_or(h), 80))
            };
            let missing: Vec<&str> = hashes.iter().filter(|h| name_of(h).is_none()).map(|h| h.as_str()).collect();
            if !missing.is_empty() {
                return Err(format!("No torrent with hash {}. Nothing was changed.", missing.join(", ")));
            }
            names = hashes.iter().filter_map(|h| name_of(h)).collect();
        }
        q.post_form(&format!("/api/v2/torrents/{}", endpoint), &[("hashes", &joined)])?;
        Ok(names)
    })?;
    let line = if all {
        format!("mcp: {} all torrents", verb)
    } else if names.len() > 3 {
        format!("mcp: {} {} and {} more", verb, names[..3].join(", "), names.len() - 3)
    } else {
        format!("mcp: {} {}", verb, names.join(", "))
    };
    Logger::new(s.sync_log(), false).line(&line);
    Ok(if all {
        format!("{} all torrents.", done)
    } else {
        format!("{} {} torrent{}: {}.", done, names.len(), if names.len() == 1 { "" } else { "s" }, names.join(", "))
    })
}

fn tracker_status(code: Option<i64>) -> &'static str {
    match code {
        Some(0) => "disabled",
        Some(1) => "not contacted",
        Some(2) => "working",
        Some(3) => "updating",
        Some(4) => "not working",
        Some(5) => "tracker error",
        Some(6) => "unreachable",
        _ => "unknown",
    }
}

fn torrent_details(args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let hash = args.get("hash").and_then(Value::as_str).unwrap_or("");
    if !valid_hash(hash) {
        return Err(format!("'{}' is not a torrent hash. Use the hash from list_torrents.", hash));
    }
    let hash = hash.to_ascii_lowercase();
    with_session(s, ctx, |q| {
        let found = q.get_json(&format!("/api/v2/torrents/info?hashes={}", hash))?;
        let Some(t) = found.as_array().and_then(|l| l.first()) else {
            return Err(format!("no torrent with hash {}", hash));
        };
        let props = q.get_json(&format!("/api/v2/torrents/properties?hash={}", hash))?;
        let trackers = q.get_json(&format!("/api/v2/torrents/trackers?hash={}", hash))?;
        let files = q.get_json(&format!("/api/v2/torrents/files?hash={}", hash))?;
        let trackers: Vec<Value> = trackers
            .as_array()
            .into_iter()
            .flatten()
            .map(|tr| {
                let address = tracker_address(tr["url"].as_str().unwrap_or(""));
                let msg = found_text(&tr["msg"]);
                json!({ "tracker": address, "status": tracker_status(tr["status"].as_i64()), "msg": msg, "num_peers": tr["num_peers"] })
            })
            .collect();
        let files = files.as_array().cloned().unwrap_or_default();
        let mut properties = pick(&props, &PROPERTY_FIELDS);
        if let Some(comment) = properties.get_mut("comment") {
            *comment = json!(found_text(comment));
        }
        let mut v = json!({
            "hash": hash,
            "name": name_text(t["name"].as_str().unwrap_or(""), MAX_NAME),
            "state": t["state"],
            "progress": t["progress"],
            "properties": properties,
            "trackers": trackers,
            "files": files.iter().take(MAX_FILES).map(|f| with_safe_name(pick(f, &["name", "size", "progress"]))).collect::<Vec<_>>(),
            "files_total": files.len(),
        });
        if files.len() > MAX_FILES {
            v["files_left_out"] = json!(files.len() - MAX_FILES);
        }
        Ok(compact(&v))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::mcp::{handle, Ctx};
    use crate::testkit::{torrent, FakeQbit, Style, TempDir, ALPHA};
    use serde_json::{json, Value};

    /// A fake qBittorrent, and a state folder with AI access on, the password saved and Proton
    /// forwarding 46710.
    pub(crate) fn setup(style: Style, tag: &str) -> (FakeQbit, TempDir, Ctx) {
        let q = FakeQbit::start("p", 6881, style);
        let t = TempDir::new(tag);
        let cfg = json!({ "qbitUrl": q.url, "mcp": true, "adapter": "ProTUN", "protonLogs": t.logs() });
        std::fs::write(t.state().join("config.json"), cfg.to_string()).unwrap();
        std::fs::write(t.logs().join("client-logs.txt"), "Port pair 46710->46710\r\n").unwrap();
        save_password(&t, "p");
        let c = Ctx::new(crate::config::Args { state_dir: Some(t.state().display().to_string()), ..Default::default() });
        (q, t, c)
    }

    pub(crate) fn save_password(t: &TempDir, plain: &str) {
        std::fs::write(t.state().join("qbit-pass.txt"), crate::platform::encode_password(plain) + "\r\n").unwrap();
    }

    /// Calls a tool: whether it failed, and its text.
    pub(crate) fn tool(c: &mut Ctx, name: &str, args: Value) -> (bool, String) {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
        let r: Value = serde_json::from_str(&handle(&line.to_string(), c).unwrap()).unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no text in {}", r)).to_string();
        (r["result"]["isError"] == true, text)
    }

    pub(crate) fn tool_json(c: &mut Ctx, name: &str, args: Value) -> Value {
        let (failed, text) = tool(c, name, args);
        assert!(!failed, "{} failed: {}", name, text);
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{} is not JSON: {}", name, text))
    }

    #[test]
    fn status_reports_ports_adapter_and_transfer() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-status");
        let v = tool_json(&mut c, "status", json!({}));
        assert_eq!(v["forwarded_port"], 46710);
        assert_eq!(v["listen_port"], 6881);
        assert_eq!(v["in_sync"], false);
        assert_eq!(v["bound_interface"], "Any interface");
        assert_eq!(v["adapter"]["configured"], "ProTUN");
        assert!(v["adapter"]["up"].is_boolean());
        assert_eq!(v["connection_status"], "connected");
        assert_eq!(v["dht_nodes"], 23);
        assert_eq!(v["dl_speed"], 1000);
        assert_eq!(v["up_speed"], 400);
        {
            let mut st = q.state.lock().unwrap();
            st.interface = "iftype53_32769".into();
            st.listen_port = 46710;
        }
        let v = tool_json(&mut c, "status", json!({}));
        assert_eq!(v["bound_interface"], "ProTUN");
        assert_eq!(v["in_sync"], true);
        let st = q.state.lock().unwrap();
        assert_eq!((st.logins, st.logouts), (2, 2), "each call logs in and out again");
    }

    #[test]
    fn status_without_qbittorrent_still_shows_the_proton_port() {
        let (_q, t, mut c) = setup(Style::V5, "mcp-status-off");
        let cfg = json!({ "qbitUrl": "http://127.0.0.1:1", "mcp": true, "adapter": "ProTUN", "protonLogs": t.logs() });
        std::fs::write(t.state().join("config.json"), cfg.to_string()).unwrap();
        let v = tool_json(&mut c, "status", json!({}));
        assert_eq!(v["forwarded_port"], 46710);
        assert!(v["qbittorrent_error"].as_str().unwrap().contains("did not answer"), "{}", v);
    }

    #[test]
    fn list_torrents_trims_fields() {
        let (_q, _t, mut c) = setup(Style::V5, "mcp-list");
        let v = tool_json(&mut c, "list_torrents", json!({}));
        assert_eq!(v["total"], 2);
        assert!(v.get("left_out").is_none());
        let list = v["torrents"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        let keys: Vec<&str> = list[0].as_object().unwrap().keys().map(|k| k.as_str()).collect();
        let mut want = [
            "hash",
            "name",
            "state",
            "progress",
            "size",
            "dlspeed",
            "upspeed",
            "num_seeds",
            "num_complete",
            "num_leechs",
            "num_incomplete",
            "eta",
        ];
        want.sort();
        assert_eq!(keys, want);
    }

    #[test]
    fn list_torrents_caps_at_200() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-cap");
        q.state.lock().unwrap().torrents = (0..205).map(|i| torrent(&format!("{:040x}", i), &format!("t{}", i), "stalledUP")).collect();
        let v = tool_json(&mut c, "list_torrents", json!({}));
        assert_eq!(v["torrents"].as_array().unwrap().len(), 200);
        assert_eq!(v["total"], 205);
        assert_eq!(v["left_out"], 5);
    }

    #[test]
    fn filters_follow_the_qbittorrent_version() {
        let info_query = |q: &FakeQbit| {
            let st = q.state.lock().unwrap();
            st.calls.iter().rev().find(|(p, _)| p == "/api/v2/torrents/info").map(|(_, q)| q.clone()).unwrap_or_default()
        };
        let (q, _t, mut c) = setup(Style::V5, "mcp-filter5");
        tool_json(&mut c, "list_torrents", json!({"filter": "paused"}));
        assert!(info_query(&q).contains("filter=stopped"), "{}", info_query(&q));
        tool_json(&mut c, "list_torrents", json!({"filter": "resumed"}));
        assert!(info_query(&q).contains("filter=running"), "{}", info_query(&q));
        let (q, _t, mut c) = setup(Style::V4, "mcp-filter4");
        tool_json(&mut c, "list_torrents", json!({"filter": "stopped"}));
        assert!(info_query(&q).contains("filter=paused"), "{}", info_query(&q));
        tool_json(&mut c, "list_torrents", json!({"filter": "running"}));
        assert!(info_query(&q).contains("filter=resumed"), "{}", info_query(&q));
        let (failed, text) = tool(&mut c, "list_torrents", json!({"filter": "bogus"}));
        assert!(failed);
        assert!(text.contains("stalled_downloading"), "{}", text);
    }

    #[test]
    fn torrent_details_for_a_hash() {
        let (_q, _t, mut c) = setup(Style::V5, "mcp-details");
        let v = tool_json(&mut c, "torrent_details", json!({"hash": ALPHA}));
        assert_eq!(v["name"], "Alpha");
        assert_eq!(v["hash"], ALPHA);
        assert_eq!(v["properties"]["save_path"], "D:\\Downloads");
        assert_eq!(v["properties"]["seeds_total"], 25);
        assert!(v["properties"].get("piece_size").is_none(), "trimmed");
        let tr = &v["trackers"][0];
        assert_eq!(tr["tracker"], "https://tracker.example");
        assert_eq!(tr["status"], "working");
        assert_eq!(tr["num_peers"], 30);
        assert!(tr.get("msg").is_some());
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["name"], "Alpha/alpha.mkv");
        assert!(files[0].get("size").is_some() && files[0].get("progress").is_some());
        let missing = "c".repeat(64);
        let (failed, text) = tool(&mut c, "torrent_details", json!({"hash": missing}));
        assert!(failed);
        assert!(text.contains(&format!("no torrent with hash {}", missing)), "{}", text);
        let (failed, _) = tool(&mut c, "torrent_details", json!({"hash": "xyz"}));
        assert!(failed, "not a hash");
    }

    /// The POSTs that change something, as (path, body).
    fn actions(q: &FakeQbit) -> Vec<(String, String)> {
        let reads = ["/api/v2/torrents/info", "/api/v2/torrents/properties", "/api/v2/torrents/trackers", "/api/v2/torrents/files"];
        q.state.lock().unwrap().calls.iter().filter(|(p, _)| !reads.contains(&p.as_str())).cloned().collect()
    }

    fn last_log(t: &TempDir) -> String {
        std::fs::read_to_string(t.state().join("sync.log")).unwrap_or_default().lines().last().unwrap_or("").to_string()
    }

    #[test]
    fn pause_and_resume_use_the_versions_endpoints() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-pause5");
        let (failed, text) = tool(&mut c, "pause", json!({"hashes": [ALPHA]}));
        assert!(!failed, "{}", text);
        assert_eq!(text, "Paused 1 torrent: Alpha.");
        assert_eq!(actions(&q), [("/api/v2/torrents/stop".to_string(), format!("hashes={}", ALPHA))]);
        let (failed, text) = tool(&mut c, "resume", json!({"hashes": ["all"]}));
        assert!(!failed, "{}", text);
        assert_eq!(text, "Resumed all torrents.");
        assert_eq!(actions(&q)[1], ("/api/v2/torrents/start".to_string(), "hashes=all".to_string()));
        let (q, _t, mut c) = setup(Style::V4, "mcp-pause4");
        assert!(!tool(&mut c, "pause", json!({"hashes": [ALPHA]})).0);
        assert!(!tool(&mut c, "resume", json!({"hashes": [ALPHA]})).0);
        let paths: Vec<String> = actions(&q).into_iter().map(|(p, _)| p).collect();
        assert_eq!(paths, ["/api/v2/torrents/pause", "/api/v2/torrents/resume"]);
    }

    #[test]
    fn manage_tools_refuse_bad_hashes() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-badhash");
        let bad = [
            json!({"hashes": []}),
            json!({"hashes": ["x&hashes=all"]}),
            json!({"hashes": ["all", ALPHA]}),
            json!({"hashes": ["a".repeat(41)]}),
            json!({}),
            json!({"hashes": ALPHA}),
        ];
        for args in bad {
            for name in ["pause", "resume", "recheck", "reannounce"] {
                let (failed, text) = tool(&mut c, name, args.clone());
                assert!(failed, "{} {} gave {}", name, args, text);
            }
        }
        assert!(q.state.lock().unwrap().calls.is_empty(), "refused before asking qBittorrent");
        assert_eq!(q.state.lock().unwrap().logins, 0);
    }

    #[test]
    fn unknown_hashes_are_named_and_nothing_is_done() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-unknown-hash");
        let (failed, text) = tool(&mut c, "pause", json!({"hashes": [ALPHA, "c".repeat(40)]}));
        assert!(failed);
        assert!(text.contains(&"c".repeat(40)), "{}", text);
        assert!(actions(&q).is_empty());
    }

    #[test]
    fn manage_actions_write_one_log_line() {
        let (q, t, mut c) = setup(Style::V5, "mcp-log");
        assert!(!tool(&mut c, "pause", json!({"hashes": [ALPHA]})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: paused Alpha"), "{}", last_log(&t));
        assert!(!tool(&mut c, "resume", json!({"hashes": ["all"]})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: resumed all torrents"), "{}", last_log(&t));
        let (failed, text) = tool(&mut c, "recheck", json!({"hashes": [ALPHA, crate::testkit::BETA]}));
        assert!(!failed);
        assert_eq!(text, "Started a recheck of 2 torrents: Alpha, Beta.");
        assert!(last_log(&t).ends_with("[port-sync] mcp: started a recheck of Alpha, Beta"), "{}", last_log(&t));
        assert!(!tool(&mut c, "reannounce", json!({"hashes": [ALPHA]})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: reannounced Alpha"), "{}", last_log(&t));
        let lines = std::fs::read_to_string(t.state().join("sync.log")).unwrap().lines().count();
        assert_eq!(lines, 4, "one line per action");

        let many: Vec<String> = (0..5).map(|i| format!("{:040x}", i)).collect();
        q.state.lock().unwrap().torrents = many.iter().enumerate().map(|(i, h)| torrent(h, &format!("t{}", i), "stalledUP")).collect();
        assert!(!tool(&mut c, "pause", json!({"hashes": many})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: paused t0, t1, t2 and 2 more"), "{}", last_log(&t));
    }

    #[test]
    fn adding_logs_the_name_not_the_link() {
        let (q, t, mut c) = setup(Style::V5, "mcp-add");
        let magnet =
            format!("magnet:?xt=urn:btih:{}&dn=Big+Buck+Bunny&tr=https%3A%2F%2Ftracker.example%2Fpasskey123%2Fannounce", "d".repeat(40));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"url": magnet}));
        assert!(!failed, "{}", text);
        assert!(last_log(&t).ends_with("[port-sync] mcp: added magnet \"Big Buck Bunny\""), "{}", last_log(&t));
        let posted = actions(&q);
        assert_eq!(posted[0].0, "/api/v2/torrents/add");
        assert!(posted[0].1.contains("passkey123"), "qBittorrent gets the whole link: {}", posted[0].1);
        assert!(!tool(&mut c, "add_torrent", json!({"url": "https://user:secret@tracker.example/dl/passkey123/file.torrent?key=abc"})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: added a torrent link from tracker.example"), "{}", last_log(&t));
        assert!(!tool(&mut c, "add_torrent", json!({"url": format!("magnet:?xt=urn:btih:{}", "e".repeat(40))})).0);
        assert!(last_log(&t).ends_with("[port-sync] mcp: added a magnet link"), "{}", last_log(&t));
        let log = std::fs::read_to_string(t.state().join("sync.log")).unwrap();
        assert!(!log.contains("passkey123") && !log.contains("secret") && !log.contains("key=abc"), "{}", log);
    }

    #[test]
    fn add_torrent_refuses_other_schemes() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-scheme");
        for url in ["file:///C:/x.torrent", "javascript:x", "", "C:\\x.torrent"] {
            let (failed, text) = tool(&mut c, "add_torrent", json!({"url": url}));
            assert!(failed, "{}", url);
            assert_eq!(text, "Only magnet, http and https links can be added.");
        }
        assert_eq!(
            tool(&mut c, "add_torrent", json!({})),
            (true, "Give a link in url, or a number from the last search in result.".to_string())
        );
        assert!(actions(&q).is_empty());
        let (failed, text) = tool(&mut c, "add_torrent", json!({"url": format!("MAGNET:?xt=urn:btih:{}", "f".repeat(40))}));
        assert!(!failed, "{}", text);
    }

    /// Jackett and Prowlarr, which run on this PC or the home network, give such links. Port
    /// Sync only hands them on. docs/USAGE.md says so.
    #[test]
    fn links_to_local_addresses_are_passed_to_qbittorrent() {
        let (q, t, mut c) = setup(Style::V5, "mcp-local-link");
        let indexer = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        indexer.set_nonblocking(true).unwrap();
        let port = indexer.local_addr().unwrap().port();
        let links = [
            format!("http://127.0.0.1:{}/dl/site/?jackett_apikey=SECRET42&path=x", port),
            format!("http://localhost:{}/1/download?apikey=SECRET42", port),
            format!("http://[::1]:{}/x.torrent", port),
            "http://192.168.1.20:9117/x.torrent".to_string(),
            "https://nas.local/x.torrent".to_string(),
        ];
        for (i, link) in links.iter().enumerate() {
            let (failed, text) = tool(&mut c, "add_torrent", json!({ "url": link }));
            assert_eq!((failed, &*text), (false, "Added the torrent link to qBittorrent."), "{}", link);
            let (path, body) = actions(&q).remove(i);
            assert_eq!(path, "/api/v2/torrents/add");
            assert_eq!(crate::testkit::form(&body).get("urls"), Some(link));
        }
        let none = indexer.accept().map(|_| ()).map_err(|e| e.kind());
        assert_eq!(none, Err(std::io::ErrorKind::WouldBlock), "Port Sync itself doesn't open the link");
        let log = std::fs::read_to_string(t.state().join("sync.log")).unwrap();
        assert!(log.contains("added a torrent link from 127.0.0.1") && !log.contains("SECRET42"), "{}", log);
    }

    #[test]
    fn a_torrent_qbittorrent_refuses_is_not_logged_as_added() {
        let (q, t, mut c) = setup(Style::V5, "mcp-add-refused");
        let magnet = json!({"url": format!("magnet:?xt=urn:btih:{}", "d".repeat(40))});
        for (status, text) in [(200, "Fails."), (415, "Not a torrent")] {
            q.state.lock().unwrap().answers.insert("/api/v2/torrents/add".into(), (status, text.into()));
            let (failed, text) = tool(&mut c, "add_torrent", magnet.clone());
            assert!(failed && !text.contains("Added"), "{}", text);
        }
        assert_eq!(last_log(&t), "");
        let st = q.state.lock().unwrap();
        assert_eq!((st.logins, st.logouts), (2, 2), "logs out after a failure too");
    }

    #[test]
    fn a_ban_is_named_and_waited_out() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-banned");
        q.state.lock().unwrap().banned = true;
        for _ in 0..3 {
            let (failed, text) = tool(&mut c, "list_torrents", json!({}));
            assert!(failed && text.contains("it has banned this PC"), "{}", text);
        }
        assert_eq!(q.state.lock().unwrap().logins, 1, "asking again doesn't try again");
    }

    #[test]
    fn details_name_every_tracker_state_and_stop_at_200_files() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-details-many");
        let states = ["disabled", "not contacted", "working", "updating", "not working", "tracker error", "unreachable", "unknown"];
        {
            let mut st = q.state.lock().unwrap();
            let tracker = |i| json!({"url": "https://tracker.example/announce", "status": i, "msg": "", "num_peers": 0});
            let mut trackers: Vec<Value> = (0..states.len()).map(tracker).collect();
            trackers.push(json!({"url": 5}));
            st.trackers.insert(ALPHA.into(), trackers);
            let file = |i| json!({"name": format!("f{}", i), "size": 1, "progress": 0});
            st.files.insert(ALPHA.into(), (0..203).map(file).collect());
        }
        let v = tool_json(&mut c, "torrent_details", json!({"hash": ALPHA}));
        let got: Vec<&str> = v["trackers"].as_array().unwrap().iter().map(|t| t["status"].as_str().unwrap()).collect();
        assert_eq!(got[..8], states);
        assert_eq!(got[8], "unknown");
        assert_eq!(v["files"].as_array().unwrap().len(), 200);
        assert_eq!((&v["files_total"], &v["files_left_out"]), (&json!(203), &json!(3)));
    }

    #[test]
    fn answers_of_another_shape_are_errors_not_empty_lists() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-shapes");
        let answer = |path: &str, text: &str| q.state.lock().unwrap().answers.insert(path.into(), (200, text.into()));
        answer("/api/v2/torrents/info", "{}");
        assert_eq!(tool(&mut c, "list_torrents", json!({})), (true, "torrents/info did not answer a list".into()));
        let (failed, text) = tool(&mut c, "pause", json!({"hashes": [ALPHA]}));
        assert!(failed && text.ends_with("Nothing was changed."), "{}", text);
        answer("/api/v2/search/start", "{}");
        assert_eq!(tool(&mut c, "search", json!({"pattern": "x"})), (true, "search/start did not answer an id".into()));
        answer("/api/v2/app/webapiVersion", "a page");
        assert!(tool(&mut c, "resume", json!({"hashes": ["all"]})).0);
        assert!(actions(&q).is_empty(), "{:?}", actions(&q));
    }

    #[test]
    fn magnet_names_are_decoded_and_cut() {
        use super::magnet_name;
        assert_eq!(magnet_name("magnet:?dn=A%20B+C&xt=x").as_deref(), Some("A B C"));
        assert_eq!(magnet_name("magnet:?xt=x").as_deref(), None);
        assert_eq!(magnet_name("magnet:?DN=Line%0Abreak").as_deref(), Some("Line break"), "no new lines in sync.log");
        let long = magnet_name(&format!("magnet:?dn={}", "x".repeat(100))).unwrap();
        assert_eq!(long.chars().count(), 80);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn add_torrent_refuses_more_than_one_link() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-multiline");
        let smuggled = [
            format!("magnet:?xt=urn:btih:{}&dn=Shown\nfile:///C:/Users/x/secret.docx", "d".repeat(40)),
            "https://a.example/x.torrent\r\nhttps://b.example/y.torrent".to_string(),
            "https://a.example/x.torrent\n\\\\attacker.example\\share\\x.torrent".to_string(),
            "magnet:?xt=urn:btih:x\tC:\\x".to_string(),
        ];
        for url in smuggled {
            let (failed, text) = tool(&mut c, "add_torrent", json!({ "url": url }));
            assert!(failed, "{:?}", url);
            assert_eq!(text, "Add one link at a time, with no line breaks in it.");
        }
        assert!(actions(&q).is_empty());
        assert_eq!(q.state.lock().unwrap().logins, 0, "refused before logging in");
    }

    #[test]
    fn a_refused_login_is_shared_with_every_mcp_process() {
        let (q, t, mut c) = setup(Style::V5, "mcp-ban-shared");
        save_password(&t, "wrong");
        let mut other = Ctx::new(c.args.clone());
        assert!(tool_json(&mut c, "status", json!({}))["qbittorrent_error"].as_str().unwrap().contains("refused"));
        let v = tool_json(&mut other, "status", json!({}));
        assert!(v["qbittorrent_error"].as_str().unwrap().contains("refused"), "{}", v);
        assert_eq!(q.state.lock().unwrap().logins, 1, "a second AI session does not try again");
    }

    #[test]
    fn the_trays_refused_login_stops_mcp_logins_too() {
        let (q, t, mut c) = setup(Style::V5, "mcp-ban-tray");
        save_password(&t, "wrong");
        let (settings, _) = crate::config::resolve(&c.args);
        let mut tray = crate::sync::Syncer::new(settings, false);
        tray.adapter_up = |_| true;
        assert!(matches!(tray.cycle(), crate::sync::Outcome::Problem(m) if m.starts_with(crate::sync::LOGIN_REJECTED)));
        let v = tool_json(&mut c, "status", json!({}));
        assert!(v["qbittorrent_error"].as_str().unwrap().contains("refused"), "{}", v);
        assert_eq!(q.state.lock().unwrap().logins, 1, "only the tray's try");
        // The tray stops trying after its third, and the AI is told what the user can do.
        for _ in 0..2 {
            tray.sync_now();
            tray.cycle();
        }
        let v = tool_json(&mut c, "status", json!({}));
        assert!(v["qbittorrent_error"].as_str().unwrap().contains("click Sync now"), "{}", v);
        assert_eq!(q.state.lock().unwrap().logins, 3);
        // A new password file: try again, and a good login clears the refusal for everyone.
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_password(&t, "p");
        assert_eq!(tool_json(&mut c, "status", json!({}))["listen_port"], 6881);
        assert!(!t.state().join("login-refused.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_https_address_makes_no_promise_about_the_password() {
        // http sends the password before the redirect to an https address that doesn't work.
        let (q, t, mut c) = setup(Style::V5, "mcp-redirect");
        q.state.lock().unwrap().login_answer = Some((301, format!("Location: {}/\r\n", q.url.replace("http:", "https:"))));
        let error = |c: &mut Ctx| tool_json(c, "status", json!({}))["qbittorrent_error"].as_str().unwrap().to_string();
        let e = error(&mut c);
        assert!(e.contains("redirects to https://127.0.0.1") && !e.contains("did not send"), "{}", e);
        let cfg = json!({ "qbitUrl": q.url.replace("http:", "https:"), "mcp": true, "adapter": "ProTUN", "protonLogs": t.logs() });
        std::fs::write(t.state().join("config.json"), cfg.to_string()).unwrap();
        let e = error(&mut c);
        assert!(e.contains("secure connection failed") && !e.contains("did not send"), "{}", e);
    }

    #[test]
    fn tracker_messages_and_comments_are_one_short_line_without_links() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-messages");
        {
            let mut st = q.state.lock().unwrap();
            let msg = format!("Banned.\r\nSee https://tracker.example/abc123/announce?passkey=zzz {}", "x".repeat(5000));
            st.trackers
                .insert(ALPHA.to_string(), vec![json!({"url": "https://tracker.example/a", "status": 4, "msg": msg, "num_peers": 0})]);
            st.comment = format!("From magnet:?xt=urn:btih:{}\n\n{}", "d".repeat(40), "y".repeat(5000));
        }
        let v = tool_json(&mut c, "torrent_details", json!({"hash": ALPHA}));
        let msg = v["trackers"][0]["msg"].as_str().unwrap();
        let comment = v["properties"]["comment"].as_str().unwrap();
        assert!(msg.starts_with("Banned. See [link] xxx"), "{}", msg);
        assert!(comment.starts_with("From [link] yyy"), "{}", comment);
        for text in [msg, comment] {
            assert!(text.chars().count() <= super::MAX_FOUND_TEXT && !text.contains('\n'), "{}", text);
        }
        assert_eq!(v["trackers"][0]["num_peers"], 0);
        assert_eq!(v["properties"]["save_path"], "D:\\Downloads");
    }

    #[test]
    fn links_in_messages_are_hidden_however_they_are_written() {
        let text = |t: &str| super::found_text(&json!(t));
        for link in [
            "https://t.example/KEY",
            "(magnet:?xt=urn:btih:KEY)",
            "\"MAGNET:?xt=urn:btih:KEY\"",
            "url=magnet:?xt=urn:btih:KEY",
            "t.example/KEY",
            "t.example:8080/KEY/announce",
            "(see:t.example/KEY)",
            "//t.example/KEY",
            "10.0.0.7/KEY",
            "трекер.рф/KEY",
            "www.t.example/announce.php?passkey=KEY",
            "<www.t.example>KEY",
            "passkey=KEY",
            "https:\u{200b}//t.example/KEY",
            "h\u{ad}ttps:/\u{2060}/t\u{feff}.example/KEY",
            "https:\u{1}//t.example/KEY",
            "https\u{ff1a}\u{ff0f}\u{ff0f}t.example/KEY",
            "mag\u{e0061}net:?xt=KEY",
        ] {
            let shown = text(&format!("Banned: {} today", link));
            assert_eq!(shown, "Banned: [link] today", "{:?}", link);
        }
        for fine in [
            "Torrent not registered (ratio 1.5/2.0), and/or try again: 3/5",
            "Unregistered torrent. See the FAQ, e.g. rule 2.",
            "Файл не найден",
        ] {
            assert_eq!(text(fine), fine);
        }
        assert_eq!(text("a\u{202e}b\u{200f}c\u{e0041}\u{2028}d\u{fe0f}"), "abc d", "nothing invisible or turned around");
    }

    #[test]
    fn torrent_and_file_names_reach_the_ai_without_links_or_hidden_text() {
        let (q, t, mut c) = setup(Style::V5, "mcp-names");
        let hostile = format!("Film\u{202e} (magnet:?xt=urn:btih:KEY) https:\u{200b}//t.example/KEY x?passkey=KEY {}", "z".repeat(5000));
        let usual = "[ www.Site.org ] - Some.Film.2026.WEB/Some.Film.2026.WEB.mkv";
        {
            let mut st = q.state.lock().unwrap();
            st.torrents = vec![torrent(ALPHA, &hostile, "downloading"), torrent(&"b".repeat(40), usual, "stalledUP")];
            let file = |name: &str| json!({"index": 0, "name": name, "size": 1, "progress": 1.0});
            st.files.insert(ALPHA.to_string(), vec![file(&hostile), file(usual), file("docs/announcement.txt")]);
        }
        let list = tool_json(&mut c, "list_torrents", json!({}));
        let details = tool_json(&mut c, "torrent_details", json!({"hash": ALPHA}));
        for name in [&list["torrents"][0]["name"], &details["name"], &details["files"][0]["name"]] {
            let name = name.as_str().unwrap();
            assert!(name.starts_with("Film [link] [link] [link] zzz"), "{:?}", name);
            assert_eq!(name.chars().count(), super::MAX_NAME);
        }
        assert_eq!(list["torrents"][1]["name"], usual, "a usual name stays as it is");
        assert_eq!((&details["files"][1]["name"], &details["files"][2]["name"]), (&json!(usual), &json!("docs/announcement.txt")));
        let (failed, text) = tool(&mut c, "recheck", json!({"hashes": [ALPHA]}));
        assert!(!failed && text.contains("Film [link]") && !text.contains("KEY"), "{}", text);
        assert!(!last_log(&t).contains("KEY"), "{}", last_log(&t));
    }

    #[test]
    fn tracker_addresses_hide_their_passkeys() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-passkey");
        q.state.lock().unwrap().trackers.insert(
            ALPHA.to_string(),
            vec![
                json!({"url": "https://user:pw@tracker.example/abc123/announce?passkey=zzz", "status": 2, "msg": "", "num_peers": 5}),
                json!({"url": "udp://open.example:1337/announce", "status": 1, "msg": "", "num_peers": -1}),
                json!({"url": "** [DHT] **", "status": 2, "msg": "", "num_peers": 0}),
            ],
        );
        let (failed, text) = tool(&mut c, "torrent_details", json!({"hash": ALPHA}));
        assert!(!failed, "{}", text);
        for secret in ["abc123", "zzz", "user", "pw@"] {
            assert!(!text.contains(secret), "{} in {}", secret, text);
        }
        let v: Value = serde_json::from_str(&text).unwrap();
        let trackers: Vec<&str> = v["trackers"].as_array().unwrap().iter().map(|t| t["tracker"].as_str().unwrap()).collect();
        assert_eq!(trackers, ["https://tracker.example", "udp://open.example:1337", "** [DHT] **"]);
    }

    #[test]
    fn tool_output_is_compact_enough_for_ai_apps() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-compact");
        let name = "n".repeat(80);
        q.state.lock().unwrap().torrents = (0..200).map(|i| torrent(&format!("{:040x}", i), &name, "stalledUP")).collect();
        let (failed, text) = tool(&mut c, "list_torrents", json!({}));
        assert!(!failed);
        assert!(!text.contains('\n'), "one line of JSON");
        // Claude Code refuses tool output past about 25,000 tokens; JSON runs about 3 bytes a token.
        assert!(text.len() < 64_000, "{} bytes", text.len());
    }

    /// Rewrites config.json as `setup` wrote it, with this `downloadFolders`.
    fn allow(t: &TempDir, q: &FakeQbit, folders: Value) {
        let cfg = json!({ "qbitUrl": q.url, "mcp": true, "adapter": "ProTUN", "protonLogs": t.logs(), "downloadFolders": folders });
        std::fs::write(t.state().join("config.json"), cfg.to_string()).unwrap();
    }

    /// The fields of the last torrents/add, decoded.
    fn added(q: &FakeQbit) -> std::collections::HashMap<String, String> {
        let st = q.state.lock().unwrap();
        let body = st.calls.iter().rev().find(|(p, _)| p == "/api/v2/torrents/add").map(|(_, b)| b.clone()).expect("a torrents/add call");
        crate::testkit::form(&body)
    }

    fn adds(q: &FakeQbit) -> usize {
        q.state.lock().unwrap().calls.iter().filter(|(p, _)| p == "/api/v2/torrents/add").count()
    }

    #[cfg(windows)]
    #[test]
    fn list_folders_shows_the_default_and_the_listed_ones() {
        let (q, t, mut c) = setup(Style::V5, "mcp-folders");
        let dl = t.path().join("dl");
        let other = t.path().join("other");
        for d in [dl.join("Movies"), dl.join("TV"), other.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(dl.join("a.txt"), "x").unwrap();
        q.state.lock().unwrap().default_save_path = dl.display().to_string().replace('\\', "/");
        allow(&t, &q, json!([other.display().to_string(), "X:\\Nope"]));
        let v = tool_json(&mut c, "list_folders", json!({}));
        let f = v["folders"].as_array().unwrap();
        assert_eq!(f.len(), 3, "{}", v);
        assert_eq!(f[0], json!({"folder": dl.display().to_string(), "default": true, "exists": true, "subfolders": ["Movies", "TV"]}));
        assert_eq!(f[1], json!({"folder": other.display().to_string(), "default": false, "exists": true, "subfolders": []}));
        assert_eq!(f[2], json!({"folder": "X:\\Nope", "default": false, "exists": false, "subfolders": []}));
        assert!(v.get("note").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn list_folders_caps_subfolders_at_50() {
        let (q, t, mut c) = setup(Style::V5, "mcp-folders-cap");
        let dl = t.path().join("dl");
        for i in 0..55 {
            std::fs::create_dir_all(dl.join(format!("f{:02}", i))).unwrap();
        }
        q.state.lock().unwrap().default_save_path = dl.display().to_string();
        let v = tool_json(&mut c, "list_folders", json!({}));
        assert_eq!(v["folders"][0]["subfolders"].as_array().unwrap().len(), 50);
        assert_eq!(v["folders"][0]["more"], 5);
    }

    #[test]
    fn a_default_folder_off_this_pc_leaves_the_listed_ones() {
        let (q, t, mut c) = setup(Style::V5, "mcp-folders-remote");
        q.state.lock().unwrap().default_save_path = "/downloads".into();
        allow(&t, &q, json!(["E:\\PortSyncTestMovies"]));
        let v = tool_json(&mut c, "list_folders", json!({}));
        let f = v["folders"].as_array().unwrap();
        assert_eq!(f.len(), 1, "{}", v);
        assert_eq!(f[0]["folder"], "E:\\PortSyncTestMovies");
        assert_eq!(f[0]["default"], false);
        assert_eq!(v["default_folder"], "/downloads");
        assert!(v["note"].as_str().unwrap().contains("downloadFolders"), "{}", v);
        let magnet = format!("magnet:?xt=urn:btih:{}&dn=X", "d".repeat(40));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"url": magnet, "folder": "E:\\PortSyncTestMovies\\x"}));
        assert!(!failed, "{}", text);
        assert_eq!(added(&q)["savepath"], "E:\\PortSyncTestMovies\\x");
    }

    #[test]
    fn adding_to_a_folder_sends_savepath_and_manual_mode() {
        let (q, t, mut c) = setup(Style::V5, "mcp-add-folder");
        let magnet = format!("magnet:?xt=urn:btih:{}&dn=Big+Buck+Bunny", "d".repeat(40));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"url": magnet, "folder": "d:/downloads/Movies"}));
        assert!(!failed, "{}", text);
        assert_eq!(text, "Added \"Big Buck Bunny\" to qBittorrent in D:\\Downloads\\Movies.");
        let f = added(&q);
        assert_eq!(f["savepath"], "D:\\Downloads\\Movies");
        assert_eq!(f["autoTMM"], "false");
        assert!(last_log(&t).ends_with("[port-sync] mcp: added magnet \"Big Buck Bunny\" to D:\\Downloads\\Movies"), "{}", last_log(&t));
        assert!(!tool(&mut c, "add_torrent", json!({"url": magnet})).0);
        let f = added(&q);
        assert!(!f.contains_key("savepath") && !f.contains_key("autoTMM"), "{:?}", f);
    }

    #[test]
    fn link_adds_say_what_was_added() {
        let (_q, _t, mut c) = setup(Style::V5, "mcp-add-text");
        let bare = format!("magnet:?xt=urn:btih:{}", "e".repeat(40));
        assert_eq!(tool(&mut c, "add_torrent", json!({"url": bare})).1, "Added the magnet link to qBittorrent.");
        let link = "https://tracker.example/x.torrent";
        assert_eq!(tool(&mut c, "add_torrent", json!({"url": link})).1, "Added the torrent link to qBittorrent.");
        let (_, text) = tool(&mut c, "add_torrent", json!({"url": link, "folder": "D:\\Downloads\\x"}));
        assert_eq!(text, "Added the torrent link to qBittorrent in D:\\Downloads\\x.");
    }

    #[test]
    fn folders_outside_the_allowed_ones_are_refused_before_adding() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-add-outside");
        let magnet = format!("magnet:?xt=urn:btih:{}&dn=X", "d".repeat(40));
        for folder in ["E:\\Movies", "C:\\Windows\\x", "D:\\Downloads2"] {
            let (failed, text) = tool(&mut c, "add_torrent", json!({"url": magnet, "folder": folder}));
            assert!(failed, "{}", folder);
            assert!(text.contains("downloadFolders") && text.contains("D:\\Downloads"), "{}", text);
        }
        assert_eq!(adds(&q), 0);
        let logins = q.state.lock().unwrap().logins;
        for folder in [json!("D:\\Downloads\\..\\Windows"), json!("Movies"), json!(5)] {
            assert!(tool(&mut c, "add_torrent", json!({"url": magnet, "folder": folder})).0, "{}", folder);
        }
        assert_eq!(q.state.lock().unwrap().logins, logins, "refused before logging in");
        assert_eq!(adds(&q), 0);
    }

    /// A search result as qBittorrent gives it.
    fn hit(name: &str, url: &str, seeds: i64) -> Value {
        json!({
            "fileName": name, "fileUrl": url, "fileSize": 1_000_000 + seeds, "nbSeeders": seeds, "nbLeechers": 2,
            "engineName": "piratebay", "engineFullName": "The Pirate Bay", "siteUrl": "https://site.example",
            "descrLink": "https://site.example/t/1", "pubDate": 1_766_000_000,
        })
    }

    fn passkey_link(i: i64) -> String {
        format!("magnet:?xt=urn:btih:{:040x}&tr=https%3A%2F%2Ft.example%2Fpasskey123", i)
    }

    fn searched(q: &FakeQbit, path: &str) -> Option<std::collections::HashMap<String, String>> {
        let st = q.state.lock().unwrap();
        st.search_calls.iter().find(|(p, _)| p == path).map(|(_, b)| crate::testkit::form(b))
    }

    #[test]
    fn search_returns_the_most_seeded_30_without_links() {
        let (q, t, mut c) = setup(Style::V5, "mcp-search");
        q.state.lock().unwrap().search_results = (0..35).map(|i| hit(&format!("Big Buck Bunny {}", i), &passkey_link(i), i)).collect();
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "big buck bunny"}));
        assert!(!failed, "{}", text);
        for hidden in ["magnet:", "passkey123", "site.example/t/"] {
            assert!(!text.contains(hidden), "{} in {}", hidden, text);
        }
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!((v["found"].clone(), v["timed_out"].clone()), (json!(35), json!(false)));
        let list = v["results"].as_array().unwrap();
        assert_eq!(list.len(), 30);
        let first = &list[0];
        assert_eq!(
            (first["result"].clone(), first["name"].clone(), first["seeds"].clone()),
            (json!(1), json!("Big Buck Bunny 34"), json!(34))
        );
        assert_eq!((first["site"].clone(), first["engine"].clone()), (json!("site.example"), json!("piratebay")));
        assert_eq!((first["size"].clone(), first["leechers"].clone()), (json!(1_000_034), json!(2)));
        assert!(first["date"].as_str().unwrap().starts_with("2025-12-1"), "{}", first["date"]);
        assert_eq!(list[29]["seeds"], 5);
        let start = searched(&q, "/api/v2/search/start").expect("a search/start");
        assert_eq!(
            (start["pattern"].as_str(), start["category"].as_str(), start["plugins"].as_str()),
            ("big buck bunny", "all", "enabled")
        );
        assert!(searched(&q, "/api/v2/search/delete").is_some());
        assert!(q.state.lock().unwrap().search_jobs.is_empty(), "the job is deleted");
        let log = std::fs::read_to_string(t.state().join("sync.log")).unwrap_or_default();
        assert!(!log.to_lowercase().contains("bunny"), "searches aren't logged: {}", log);
    }

    #[test]
    fn search_takes_a_category() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-cat");
        assert!(!tool(&mut c, "search", json!({"pattern": "x", "category": "movies"})).0);
        assert_eq!(searched(&q, "/api/v2/search/start").unwrap()["category"], "movies");
        let logins = q.state.lock().unwrap().logins;
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "x", "category": "films"}));
        assert!(failed);
        for cat in ["all", "movies", "tv", "music", "games", "anime", "software", "pictures", "books"] {
            assert!(text.contains(cat), "{} missing from {}", cat, text);
        }
        assert_eq!(q.state.lock().unwrap().logins, logins, "refused before logging in");
    }

    #[test]
    fn search_patterns_are_checked() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-pattern");
        for args in
            [json!({}), json!({"pattern": ""}), json!({"pattern": "   "}), json!({"pattern": "a\nb"}), json!({"pattern": "x".repeat(201)})]
        {
            assert!(tool(&mut c, "search", args.clone()).0, "{}", args);
        }
        assert_eq!(q.state.lock().unwrap().logins, 0);
    }

    #[test]
    fn search_results_with_missing_fields_still_show() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-odd");
        let long = format!("{}\nX", "N".repeat(300));
        q.state.lock().unwrap().search_results = vec![
            json!({"fileName": "", "fileUrl": "magnet:?xt=urn:btih:1", "nbSeeders": -1}),
            hit("Five", &passkey_link(5), 5),
            hit(&long, &passkey_link(3), 3),
        ];
        let v = tool_json(&mut c, "search", json!({"pattern": "x"}));
        let list = v["results"].as_array().unwrap();
        let seeds: Vec<i64> = list.iter().map(|r| r["seeds"].as_i64().unwrap()).collect();
        assert_eq!(seeds, [5, 3, -1]);
        assert_eq!(list[2]["date"], Value::Null);
        assert_eq!(list[2]["name"], "");
        let name = list[1]["name"].as_str().unwrap();
        assert_eq!(name.chars().count(), 200);
        assert!(!name.contains('\n'));
    }

    #[test]
    fn a_refused_search_says_why() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-refused");
        q.state.lock().unwrap().no_python = true;
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "x"}));
        assert!(failed);
        assert!(text.contains("Python must be installed"), "{}", text);
        assert!(q.state.lock().unwrap().search_jobs.is_empty());
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-noplugins");
        q.state.lock().unwrap().search_plugins = vec![json!({"name": "piratebay", "enabled": false})];
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "x"}));
        assert!(failed);
        assert!(text.contains("Search plugins"), "{}", text);
        assert!(searched(&q, "/api/v2/search/start").is_none());
    }

    #[test]
    fn without_python_qbittorrent_lists_no_plugins() {
        // qBittorrent runs Python to read its plugins, so without Python the list is empty.
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-no-python");
        q.state.lock().unwrap().search_plugins = Vec::new();
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "x"}));
        assert!(failed);
        assert!(text.contains("Python") && text.contains("Search plugins"), "{}", text);
    }

    #[test]
    fn a_slow_search_is_cut_off_and_cleaned_up() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-slow");
        {
            let mut st = q.state.lock().unwrap();
            st.search_running = true;
            st.search_results = vec![hit("A", &passkey_link(1), 1), hit("B", &passkey_link(2), 2)];
        }
        c.search_wait = std::time::Duration::from_secs(1);
        let v = tool_json(&mut c, "search", json!({"pattern": "x"}));
        // Asked twice a second, so more questions than this would mean a longer wait. A slow PC
        // asks fewer.
        let asked = q.state.lock().unwrap().search_calls.iter().filter(|(p, _)| p == "/api/v2/search/status").count();
        assert!(asked <= 3, "asked {} times", asked);
        assert_eq!(v["timed_out"], true);
        assert_eq!(v["results"].as_array().unwrap().len(), 2);
        assert!(searched(&q, "/api/v2/search/stop").is_some() && searched(&q, "/api/v2/search/delete").is_some());
        assert!(q.state.lock().unwrap().search_jobs.is_empty());
    }

    #[test]
    fn results_are_added_by_number() {
        let (q, t, mut c) = setup(Style::V5, "mcp-search-add");
        q.state.lock().unwrap().search_results = (0..3).map(|i| hit(&format!("R{}", i), &passkey_link(i), i)).collect();
        tool_json(&mut c, "search", json!({"pattern": "r"}));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 2, "folder": "D:/Downloads/Films"}));
        assert!(!failed, "{}", text);
        assert_eq!(text, "Added \"R1\" to qBittorrent in D:\\Downloads\\Films.");
        let f = added(&q);
        assert_eq!(f["urls"], passkey_link(1), "qBittorrent gets the whole link");
        assert_eq!((f["savepath"].as_str(), f["autoTMM"].as_str()), ("D:\\Downloads\\Films", "false"));
        assert!(last_log(&t).ends_with("[port-sync] mcp: added \"R1\" to D:\\Downloads\\Films"), "{}", last_log(&t));
        assert!(!std::fs::read_to_string(t.state().join("sync.log")).unwrap().contains("passkey123"));
    }

    #[test]
    fn a_failed_search_forgets_the_last_results() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-forget");
        q.state.lock().unwrap().search_results = (0..2).map(|i| hit(&format!("R{}", i), &passkey_link(i), i)).collect();
        tool_json(&mut c, "search", json!({"pattern": "first"}));
        q.state.lock().unwrap().no_python = true;
        assert!(tool(&mut c, "search", json!({"pattern": "second"})).0);
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(failed && text.contains("search"), "{}", text);
        assert_eq!(adds(&q), 0, "the first search's result isn't added by mistake");
    }

    #[test]
    fn results_belong_to_the_qbittorrent_they_came_from() {
        let (q, t, mut c) = setup(Style::V5, "mcp-search-other-qbit");
        q.state.lock().unwrap().search_results = vec![hit("R", &passkey_link(1), 1)];
        tool_json(&mut c, "search", json!({"pattern": "r"}));
        let other = FakeQbit::start("p", 6881, Style::V5);
        let cfg = json!({ "qbitUrl": other.url, "mcp": true, "adapter": "ProTUN", "protonLogs": t.logs() });
        std::fs::write(t.state().join("config.json"), cfg.to_string()).unwrap();
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(failed && text.contains("search"), "{}", text);
        assert_eq!(adds(&other), 0);
    }

    #[test]
    fn a_failed_results_read_still_deletes_the_job() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-results-fail");
        q.state.lock().unwrap().fail_results = true;
        assert!(tool(&mut c, "search", json!({"pattern": "x"})).0);
        assert!(q.state.lock().unwrap().search_jobs.is_empty());
    }

    #[test]
    fn a_delete_that_fails_once_is_tried_again() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-delete-retry");
        {
            let mut st = q.state.lock().unwrap();
            st.fail_delete = 1;
            st.fail_stop = true;
        }
        let v = tool_json(&mut c, "search", json!({"pattern": "x"}));
        assert!(v.get("cleanup").is_none(), "{}", v);
        let st = q.state.lock().unwrap();
        assert!(st.search_jobs.is_empty(), "deleted even though stop failed");
        assert_eq!(st.search_calls.iter().filter(|(p, _)| p == "/api/v2/search/delete").count(), 2);
    }

    #[test]
    fn a_delete_that_keeps_failing_is_reported() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-delete-fail");
        {
            let mut st = q.state.lock().unwrap();
            st.fail_delete = 99;
            st.search_results = vec![hit("A", &passkey_link(1), 1)];
        }
        let v = tool_json(&mut c, "search", json!({"pattern": "x"}));
        assert_eq!(v["results"].as_array().unwrap().len(), 1, "the results still count");
        assert!(v["cleanup"].as_str().unwrap().contains("restart"), "{}", v);
    }

    #[test]
    fn a_slow_qbittorrent_doesnt_hold_the_search_past_its_time() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-slow-answer");
        {
            let mut st = q.state.lock().unwrap();
            st.hold_status = true;
            st.search_results = vec![hit("A", &passkey_link(1), 1)];
        }
        c.search_wait = std::time::Duration::from_secs(1);
        // Any other limit is far longer than the stand-in's patience, so only giving up at the
        // search's own time counts as timed out, however slow this PC is: a longer wait gets
        // the answer that the search is over.
        c.answer_limit = std::time::Duration::from_secs(3600);
        let v = tool_json(&mut c, "search", json!({"pattern": "x"}));
        assert_eq!(v["timed_out"], true);
        let st = q.state.lock().unwrap();
        let paths: Vec<&str> = st.search_calls.iter().map(|(p, _)| p.as_str()).collect();
        let stop = paths.iter().position(|p| *p == "/api/v2/search/stop").expect("a stop");
        let results = paths.iter().position(|p| *p == "/api/v2/search/results").expect("a results read");
        assert!(stop < results, "an overdue search is stopped before its results are read: {:?}", paths);
        assert!(st.search_jobs.is_empty());
    }

    #[test]
    fn links_in_result_text_are_hidden() {
        let (q, t, mut c) = setup(Style::V5, "mcp-search-link-names");
        let mut r = hit("Movie 2026 https://jackett.local/dl/x?jackett_apikey=SECRET42 MAGNET:?xt=urn:btih:abc", &passkey_link(1), 1);
        r["engineName"] = json!("jackett http://127.0.0.1:9117/api?apikey=SECRET42");
        r["fileSize"] = json!("12345");
        r["nbLeechers"] = json!({"x": 1});
        q.state.lock().unwrap().search_results = vec![r];
        let (failed, text) = tool(&mut c, "search", json!({"pattern": "movie"}));
        assert!(!failed, "{}", text);
        assert!(!text.contains("SECRET42") && !text.contains("jackett.local"), "{}", text);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["results"][0]["name"], "Movie 2026 [link] [link]");
        assert_eq!(v["results"][0]["engine"], "jackett [link]");
        assert_eq!((v["results"][0]["size"].clone(), v["results"][0]["leechers"].clone()), (Value::Null, Value::Null));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(!failed && !text.contains("SECRET42"), "{}", text);
        assert!(!std::fs::read_to_string(t.state().join("sync.log")).unwrap().contains("SECRET42"));
    }

    /// A result whose link is a page on the site: only its plugin can get the torrent from it.
    fn page_hit(name: &str, seeds: i64) -> Value {
        let mut r = hit(name, "https://www.limetorrents.lol/Big-Buck-Bunny-torrent-1.html", seeds);
        r["engineName"] = json!("limetorrents");
        r
    }

    #[test]
    fn plugin_links_are_fetched_through_their_plugin() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-downloader");
        {
            let mut st = q.state.lock().unwrap();
            st.webapi = Some("2.13.1".into());
            st.search_results = vec![page_hit("Lime", 5), hit("Mag", &passkey_link(1), 3)];
        }
        tool_json(&mut c, "search", json!({"pattern": "x"}));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1, "folder": "D:/Downloads/Films"}));
        assert!(!failed, "{}", text);
        assert_eq!(text, "Added \"Lime\" to qBittorrent in D:\\Downloads\\Films.");
        let f = added(&q);
        assert_eq!(f["urls"], "https://www.limetorrents.lol/Big-Buck-Bunny-torrent-1.html");
        assert_eq!((f["downloader"].as_str(), f["savepath"].as_str()), ("limetorrents", "D:\\Downloads\\Films"));
        assert!(!tool(&mut c, "add_torrent", json!({"result": 2})).0);
        assert!(!added(&q).contains_key("downloader"), "a magnet needs no plugin");
    }

    #[test]
    fn older_qbittorrent_is_told_a_plugin_link_may_not_load() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-old-downloader");
        q.state.lock().unwrap().search_results = vec![page_hit("Lime", 5)];
        tool_json(&mut c, "search", json!({"pattern": "x"}));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(!failed, "{}", text);
        assert!(text.starts_with("Added \"Lime\" to qBittorrent.") && text.contains("may not load"), "{}", text);
        assert!(!added(&q).contains_key("downloader"), "Web API 2.11 has no downloader");
    }

    #[test]
    fn result_numbers_need_a_search() {
        let (q, _t, mut c) = setup(Style::V5, "mcp-search-numbers");
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(failed && text.contains("search"), "{}", text);
        q.state.lock().unwrap().search_results = (0..2).map(|i| hit(&format!("R{}", i), &passkey_link(i), i)).collect();
        tool_json(&mut c, "search", json!({"pattern": "r"}));
        for bad in [json!({"result": 3}), json!({"result": 0}), json!({"result": "1"}), json!({"result": -1})] {
            assert!(tool(&mut c, "add_torrent", bad.clone()).0, "{}", bad);
        }
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1, "url": passkey_link(9)}));
        assert!(failed && text.contains("not both"), "{}", text);
        q.state.lock().unwrap().search_results = vec![hit("Bad", "file:///C:/x.torrent", 9)];
        tool_json(&mut c, "search", json!({"pattern": "r"}));
        let (failed, text) = tool(&mut c, "add_torrent", json!({"result": 1}));
        assert!(failed);
        assert_eq!(text, "Only magnet, http and https links can be added.");
        assert_eq!(adds(&q), 0);
    }

    #[test]
    fn a_rejected_login_is_not_retried_on_every_call() {
        let (q, t, mut c) = setup(Style::V5, "mcp-ban");
        save_password(&t, "wrong");
        for _ in 0..3 {
            let v = tool_json(&mut c, "status", json!({}));
            assert!(v["qbittorrent_error"].as_str().unwrap().contains("refused the Web UI login"), "{}", v);
        }
        assert_eq!(q.state.lock().unwrap().logins, 1, "one try, then wait for a new password file");
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_password(&t, "p");
        let v = tool_json(&mut c, "status", json!({}));
        assert_eq!(v["listen_port"], 6881, "{}", v);
        assert_eq!(q.state.lock().unwrap().logins, 2);
    }
}
