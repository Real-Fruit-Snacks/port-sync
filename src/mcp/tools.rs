//! The tools: what each one reads from qBittorrent or asks it to do.

use super::Ctx;
use crate::config::Settings;
use crate::log::Logger;
use crate::{platform, proton, qbit, sync};
use serde_json::{json, Value};

const MAX_TORRENTS: usize = 200;
const MAX_FILES: usize = 200;
const TORRENT_FIELDS: [&str; 12] =
    ["hash", "name", "state", "progress", "size", "dlspeed", "upspeed", "num_seeds", "num_complete", "num_leechs", "num_incomplete", "eta"];
const PROPERTY_FIELDS: [&str; 8] = ["save_path", "total_size", "addition_date", "comment", "peers", "peers_total", "seeds", "seeds_total"];

const REFUSED: &str = "qBittorrent refused the Web UI login (wrong password, or address banned). Port Sync will not try again until its password file changes or 30 minutes pass.";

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

/// Logs in with Port Sync's saved password. After a refusal, by this or any other process,
/// it doesn't try again until the password file changes or 30 minutes pass: qBittorrent bans
/// an address after 5 failures, and each AI session runs its own `--mcp`.
pub fn session(s: &Settings, _ctx: &mut Ctx) -> Result<qbit::Session, String> {
    if sync::login_refused_recently(s) {
        return Err(REFUSED.into());
    }
    let password = platform::read_password(&s.pass_file())?;
    match qbit::login(&s.qbit_url, &s.qbit_user, &password) {
        Ok(session) => {
            sync::clear_login_refused(s);
            Ok(session)
        }
        Err(qbit::LoginError::Rejected) => {
            sync::note_login_refused(s);
            Err(REFUSED.into())
        }
        Err(qbit::LoginError::Unreachable) => {
            Err(format!("qBittorrent's Web UI did not answer at {}. Is qBittorrent running with the Web UI on?", s.qbit_url))
        }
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
        let torrents: Vec<Value> = all.iter().take(MAX_TORRENTS).map(|t| pick(t, &TORRENT_FIELDS)).collect();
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
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let clean = clean.trim();
    if clean.chars().count() > 80 {
        clean.chars().take(79).collect::<String>() + "…"
    } else {
        clean.to_string()
    }
}

/// A magnet link's display name (`dn`), for the log in place of the link and its trackers.
fn magnet_name(url: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let dn = query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case("dn")).map(|(_, v)| v))?;
    Some(one_line(&decode(dn))).filter(|n| !n.is_empty())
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

fn add_torrent(args: &Value, s: &Settings, ctx: &mut Ctx) -> Result<String, String> {
    let url = args.get("url").and_then(Value::as_str).unwrap_or("").trim();
    // qBittorrent reads each line of `urls` as its own link or file path.
    if url.chars().any(char::is_control) {
        return Err("Add one link at a time, with no line breaks in it.".into());
    }
    let lower = url.to_ascii_lowercase();
    let magnet = lower.starts_with("magnet:");
    if !(magnet || lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("Only magnet, http and https links can be added.".into());
    }
    let answer = with_session(s, ctx, |q| q.post_form("/api/v2/torrents/add", &[("urls", url)]))?;
    if answer.contains("Fails") {
        return Err("qBittorrent did not add the torrent.".into());
    }
    let (line, text) = match (magnet, magnet_name(url)) {
        (true, Some(name)) => (format!("mcp: added magnet \"{}\"", name), format!("Added \"{}\" to qBittorrent.", name)),
        (true, None) => ("mcp: added a magnet link".to_string(), "Added the magnet link to qBittorrent.".to_string()),
        (false, _) => (format!("mcp: added a torrent link from {}", link_host(url)), "Added the torrent link to qBittorrent.".to_string()),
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
                    .map(|t| one_line(t["name"].as_str().unwrap_or(h)))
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
                json!({ "tracker": address, "status": tracker_status(tr["status"].as_i64()), "msg": tr["msg"], "num_peers": tr["num_peers"] })
            })
            .collect();
        let files = files.as_array().cloned().unwrap_or_default();
        let mut v = json!({
            "hash": hash,
            "name": t["name"],
            "state": t["state"],
            "progress": t["progress"],
            "properties": pick(&props, &PROPERTY_FIELDS),
            "trackers": trackers,
            "files": files.iter().take(MAX_FILES).map(|f| pick(f, &["name", "size", "progress"])).collect::<Vec<_>>(),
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
        assert!(tool(&mut c, "add_torrent", json!({})).0, "no url");
        assert!(actions(&q).is_empty());
        let (failed, text) = tool(&mut c, "add_torrent", json!({"url": format!("MAGNET:?xt=urn:btih:{}", "f".repeat(40))}));
        assert!(!failed, "{}", text);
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
        assert_eq!(tray.cycle(), crate::sync::Outcome::Problem(crate::sync::LOGIN_REJECTED.into()));
        let v = tool_json(&mut c, "status", json!({}));
        assert!(v["qbittorrent_error"].as_str().unwrap().contains("refused"), "{}", v);
        assert_eq!(q.state.lock().unwrap().logins, 1, "only the tray's try");
        // A new password file: try again, and a good login clears the refusal for everyone.
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_password(&t, "p");
        assert_eq!(tool_json(&mut c, "status", json!({}))["listen_port"], 6881);
        assert!(!t.state().join("login-refused.txt").exists());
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
