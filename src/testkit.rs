//! Test helpers shared by the unit tests (src/tests.rs) and the command-line tests
//! (tests/cli.rs, which includes this file by path): temporary folders and a stand-in for
//! qBittorrent's Web UI.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("port-sync-test-{}-{}-{}", tag, std::process::id(), n));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("logs")).unwrap();
        std::fs::create_dir_all(p.join("state")).unwrap();
        TempDir(p)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }
    pub fn state(&self) -> PathBuf {
        self.0.join("state")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------
// A stand-in for qBittorrent's Web UI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum Style {
    /// qBittorrent 4.x: 200 "Ok." / 200 "Fails.", cookie SID.
    V4,
    /// qBittorrent 5.x: 204 on success, 401 "Fails.", a QBT_SID_<port> cookie.
    V5,
}

pub struct Fake {
    pub password: String,
    pub listen_port: i64,
    pub random_port: bool,
    pub upnp: bool,
    pub style: Style,
    pub banned: bool,
    /// Wrong logins since the last good one. The fifth gets the address banned.
    pub failed: u32,
    /// What a login gets instead of qBittorrent's answer: a status and header lines, as from a
    /// proxy in front of it.
    pub login_answer: Option<(u16, String)>,
    /// Paths that answer a logged-in request with this status and text instead of the usual,
    /// as another version or something in between might. An error here changes no settings.
    pub answers: HashMap<String, (u16, String)>,
    /// setPreferences is accepted but changes nothing.
    pub stuck: bool,
    /// Logins succeed but the session is forgotten at once, so every later call gets a 403.
    pub forget: bool,
    /// The network interface qBittorrent is bound to: an ID such as iftype53_32768; "" is Any.
    pub interface: String,
    /// The name saved with that ID. It stays put when Windows gives the ID to another adapter.
    pub interface_name: String,
    /// What networkInterfaceList answers: (name, ID).
    pub interfaces: Vec<(String, String)>,
    /// setPreferences ignores current_network_interface.
    pub iface_stuck: bool,
    /// networkInterfaceList answers 404, as a Web UI without it would.
    pub no_iface_list: bool,
    /// torrents/info objects, as qBittorrent answers them.
    pub torrents: Vec<serde_json::Value>,
    /// torrents/files and torrents/trackers, by hash.
    pub files: HashMap<String, Vec<serde_json::Value>>,
    pub trackers: HashMap<String, Vec<serde_json::Value>>,
    /// Every request under /api/v2/torrents/: (path, query) for a GET, (path, body) for a POST.
    pub calls: Vec<(String, String)>,
    pub comment: String,
    pub dht_nodes: i64,
    /// What app/webapiVersion answers, when not the style's own.
    pub webapi: Option<String>,
    /// What app/defaultSavePath answers, with the forward slashes qBittorrent uses.
    pub default_save_path: String,
    /// What search/plugins answers.
    pub search_plugins: Vec<serde_json::Value>,
    /// What search/results answers for every search, as qBittorrent's result objects.
    pub search_results: Vec<serde_json::Value>,
    /// Searches never finish by themselves.
    pub search_running: bool,
    /// search/start answers 409, as qBittorrent does without Python.
    pub no_python: bool,
    /// search/stop answers 500.
    pub fail_stop: bool,
    /// search/delete answers 500 this many more times.
    pub fail_delete: u32,
    /// search/results answers 500.
    pub fail_results: bool,
    /// search/status doesn't answer while the client waits for it.
    pub hold_status: bool,
    /// Searches started and not yet deleted.
    pub search_jobs: Vec<i64>,
    pub next_search_id: i64,
    /// Every request under /api/v2/search/: (path, query) for a GET, (path, body) for a POST.
    pub search_calls: Vec<(String, String)>,
    pub sessions: Vec<String>,
    pub logins: u32,
    pub logouts: u32,
    pub next_sid: u32,
}

#[derive(Clone)]
pub struct FakeQbit {
    pub url: String,
    pub state: Arc<Mutex<Fake>>,
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                Ok(v) => {
                    out.push(v);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A torrent as torrents/info lists it, with more fields than Port Sync passes on.
pub fn torrent(hash: &str, name: &str, state: &str) -> serde_json::Value {
    let downloading = state.ends_with("DL") || state == "downloading";
    serde_json::json!({
        "hash": hash, "name": name, "state": state,
        "progress": if downloading { 0.5 } else { 1.0 },
        "size": 1_000_000, "dlspeed": if downloading { 1000 } else { 0 }, "upspeed": 200,
        "num_seeds": 3, "num_complete": 25, "num_leechs": 1, "num_incomplete": 4,
        "eta": if downloading { 500 } else { 8_640_000 },
        "save_path": "D:\\Downloads", "added_on": 1_766_000_000, "category": "", "tags": "", "ratio": 0.5,
    })
}

pub const ALPHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const BETA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// A form body or query, decoded.
pub fn form(body: &str) -> HashMap<String, String> {
    body.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (url_decode(k), url_decode(v))).collect()
}

impl FakeQbit {
    pub fn start(password: &str, listen_port: i64, style: Style) -> FakeQbit {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let state = Arc::new(Mutex::new(Fake {
            password: password.into(),
            listen_port,
            random_port: true,
            upnp: true,
            style,
            banned: false,
            failed: 0,
            login_answer: None,
            answers: HashMap::new(),
            stuck: false,
            forget: false,
            interface: String::new(),
            interface_name: String::new(),
            interfaces: [("Wi-Fi", "iftype71_32768"), ("wt0", "iftype53_32768"), ("ProTUN", "iftype53_32769")]
                .map(|(n, id)| (n.to_string(), id.to_string()))
                .into(),
            iface_stuck: false,
            no_iface_list: false,
            torrents: vec![torrent(ALPHA, "Alpha", "downloading"), torrent(BETA, "Beta", "stalledUP")],
            files: HashMap::from([(
                ALPHA.to_string(),
                vec![
                    serde_json::json!({"index": 0, "name": "Alpha/alpha.mkv", "size": 900_000, "progress": 0.5, "priority": 1}),
                    serde_json::json!({"index": 1, "name": "Alpha/alpha.nfo", "size": 100_000, "progress": 1.0, "priority": 1}),
                ],
            )]),
            trackers: HashMap::from([(
                ALPHA.to_string(),
                vec![serde_json::json!({"url": "https://tracker.example/announce", "status": 2, "msg": "", "num_peers": 30, "tier": 0})],
            )]),
            calls: Vec::new(),
            comment: String::new(),
            dht_nodes: 23,
            webapi: None,
            default_save_path: "D:/Downloads".into(),
            search_plugins: vec![serde_json::json!({"name": "piratebay", "fullName": "The Pirate Bay", "version": "3.3", "enabled": true})],
            search_results: Vec::new(),
            search_running: false,
            no_python: false,
            fail_stop: false,
            fail_delete: 0,
            fail_results: false,
            hold_status: false,
            search_jobs: Vec::new(),
            next_search_id: 1,
            search_calls: Vec::new(),
            sessions: Vec::new(),
            logins: 0,
            logouts: 0,
            next_sid: 1,
        }));
        let st = Arc::clone(&state);
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let st = Arc::clone(&st);
                std::thread::spawn(move || {
                    let _ = handle(conn, &st);
                });
            }
        });
        FakeQbit { url, state }
    }
}

fn handle(conn: std::net::TcpStream, st: &Mutex<Fake>) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut r = BufReader::new(conn.try_clone()?);
    let mut out = conn;
    loop {
        let mut first = String::new();
        if r.read_line(&mut first)? == 0 {
            return Ok(());
        }
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.clone(), String::new()),
        };
        let mut headers = HashMap::new();
        loop {
            let mut h = String::new();
            r.read_line(&mut h)?;
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        let body = String::from_utf8_lossy(&body).into_owned();
        let cookie = headers.get("cookie").cloned().unwrap_or_default();

        let mut s = st.lock().unwrap();
        if path.starts_with("/api/v2/torrents/") {
            s.calls.push((path.clone(), if method == "GET" { query.clone() } else { body.clone() }));
        }
        if path.starts_with("/api/v2/search/") {
            s.search_calls.push((path.clone(), if method == "GET" { query.clone() } else { body.clone() }));
        }
        let job = |s: &Fake, fields: &HashMap<String, String>| {
            fields.get("id").and_then(|i| i.parse::<i64>().ok()).filter(|id| s.search_jobs.contains(id))
        };
        let q = form(&query);
        let json_200 = |v: serde_json::Value| (200u16, "Content-Type: application/json\r\n".to_string(), v.to_string());
        let authed = s.sessions.iter().any(|sid| cookie.split(';').any(|c| c.trim().split_once('=').map(|(_, v)| v) == Some(sid.as_str())));
        let (status, extra, text): (u16, String, String) = match (method.as_str(), path.as_str()) {
            ("POST", "/api/v2/auth/login") => {
                s.logins += 1;
                let f = form(&body);
                if let Some((status, headers)) = s.login_answer.clone() {
                    (status, headers, String::new())
                } else if s.banned {
                    (403, String::new(), "Your IP address has been banned after too many failed authentication attempts.".into())
                } else if f.get("username").map(|u| u.as_str()) == Some("admin") && f.get("password") == Some(&s.password) {
                    s.failed = 0;
                    let sid = format!("sid{}", s.next_sid);
                    s.next_sid += 1;
                    if !s.forget {
                        s.sessions.push(sid.clone());
                    }
                    match s.style {
                        Style::V4 => (200, format!("Set-Cookie: SID={}; HttpOnly; SameSite=Strict; path=/\r\n", sid), "Ok.".into()),
                        Style::V5 => (204, format!("Set-Cookie: QBT_SID_8080={}; HttpOnly; path=/\r\n", sid), String::new()),
                    }
                } else {
                    s.failed += 1;
                    s.banned = s.failed >= 5;
                    match s.style {
                        Style::V4 => (200, String::new(), "Fails.".into()),
                        Style::V5 => (401, String::new(), "Fails.".into()),
                    }
                }
            }
            ("POST", "/api/v2/auth/logout") => {
                s.logouts += 1;
                s.sessions.retain(|sid| !cookie.contains(sid.as_str()));
                (200, String::new(), String::new())
            }
            (_, "/api/v2/app/preferences") if authed => (
                200,
                "Content-Type: application/json\r\n".into(),
                serde_json::json!({
                    "listen_port": s.listen_port,
                    "random_port": s.random_port,
                    "upnp": s.upnp,
                    "web_ui_port": 8080,
                    "current_network_interface": s.interface,
                    "current_interface_name": s.interface_name,
                    "current_interface_address": "",
                })
                .to_string(),
            ),
            (_, "/api/v2/app/networkInterfaceList") if authed && s.no_iface_list => (404, String::new(), "Not Found".into()),
            (_, "/api/v2/app/networkInterfaceList") if authed => (
                200,
                "Content-Type: application/json\r\n".into(),
                serde_json::Value::from(s.interfaces.iter().map(|(n, id)| serde_json::json!({"name": n, "value": id})).collect::<Vec<_>>())
                    .to_string(),
            ),
            (_, "/api/v2/app/defaultSavePath") if authed => (200, String::new(), s.default_save_path.clone()),
            (_, "/api/v2/app/webapiVersion") if authed => {
                let style = if s.style == Style::V5 { "2.11.4" } else { "2.8.3" };
                (200, String::new(), s.webapi.clone().unwrap_or_else(|| style.into()))
            }
            (_, "/api/v2/transfer/info") if authed => {
                let sum = |k: &str| s.torrents.iter().map(|t| t[k].as_i64().unwrap_or(0)).sum::<i64>();
                json_200(serde_json::json!({
                    "connection_status": "connected", "dht_nodes": s.dht_nodes,
                    "dl_info_speed": sum("dlspeed"), "up_info_speed": sum("upspeed"),
                    "dl_info_data": 0, "up_info_data": 0,
                }))
            }
            ("GET", "/api/v2/torrents/info") if authed => {
                let filter = q.get("filter").map(|f| f.as_str()).unwrap_or("all");
                let wanted: Option<Vec<&str>> = q.get("hashes").map(|h| h.split('|').collect());
                let list: Vec<serde_json::Value> = s
                    .torrents
                    .iter()
                    .filter(|t| {
                        let state = t["state"].as_str().unwrap_or("");
                        match filter {
                            "all" => true,
                            "downloading" => ["downloading", "stalledDL", "metaDL"].contains(&state),
                            "stopped" | "paused" => state.starts_with(filter),
                            f => state == f,
                        }
                    })
                    .filter(|t| wanted.as_ref().is_none_or(|w| w.contains(&t["hash"].as_str().unwrap_or(""))))
                    .cloned()
                    .collect();
                json_200(serde_json::Value::from(list))
            }
            ("GET", p @ ("/api/v2/torrents/properties" | "/api/v2/torrents/trackers" | "/api/v2/torrents/files")) if authed => {
                let hash = q.get("hash").cloned().unwrap_or_default();
                match s.torrents.iter().find(|t| t["hash"] == hash.as_str()) {
                    None => (404, String::new(), "Not Found".into()),
                    Some(t) => json_200(match p {
                        "/api/v2/torrents/properties" => serde_json::json!({
                            "save_path": t["save_path"], "total_size": t["size"], "addition_date": t["added_on"],
                            "comment": s.comment, "peers": t["num_leechs"], "peers_total": t["num_incomplete"],
                            "seeds": t["num_seeds"], "seeds_total": t["num_complete"], "piece_size": 4_194_304,
                        }),
                        "/api/v2/torrents/trackers" => serde_json::Value::from(s.trackers.get(&hash).cloned().unwrap_or_default()),
                        _ => serde_json::Value::from(s.files.get(&hash).cloned().unwrap_or_default()),
                    }),
                }
            }
            ("POST", "/api/v2/torrents/add") if authed => (200, String::new(), "Ok.".into()),
            ("GET", "/api/v2/search/plugins") if authed => json_200(serde_json::Value::from(s.search_plugins.clone())),
            ("POST", "/api/v2/search/start") if authed && s.no_python => {
                (409, String::new(), "Python must be installed to use the Search Engine.".into())
            }
            ("POST", "/api/v2/search/start") if authed => {
                let id = s.next_search_id;
                s.next_search_id += 1;
                s.search_jobs.push(id);
                json_200(serde_json::json!({ "id": id }))
            }
            ("GET", "/api/v2/search/results") if authed && s.fail_results => (500, String::new(), "Internal Server Error".into()),
            ("POST", "/api/v2/search/stop") if authed && s.fail_stop => (500, String::new(), "Internal Server Error".into()),
            ("POST", "/api/v2/search/delete") if authed && s.fail_delete > 0 => {
                s.fail_delete -= 1;
                (500, String::new(), "Internal Server Error".into())
            }
            ("GET", p @ ("/api/v2/search/status" | "/api/v2/search/results")) if authed => match job(&s, &q) {
                None => (404, String::new(), "Not Found".into()),
                Some(id) => {
                    let status = if s.search_running { "Running" } else { "Stopped" };
                    let total = s.search_results.len();
                    json_200(if p.ends_with("status") {
                        serde_json::json!([{ "id": id, "status": status, "total": total }])
                    } else {
                        serde_json::json!({ "status": status, "results": s.search_results, "total": total })
                    })
                }
            },
            ("POST", p @ ("/api/v2/search/stop" | "/api/v2/search/delete")) if authed => match job(&s, &form(&body)) {
                None => (404, String::new(), "Not Found".into()),
                Some(id) => {
                    if p.ends_with("delete") {
                        s.search_jobs.retain(|j| *j != id);
                    }
                    (200, String::new(), String::new())
                }
            },
            ("POST", p) if authed && p.starts_with("/api/v2/torrents/") => {
                let action = &p["/api/v2/torrents/".len()..];
                let known: &[&str] = match s.style {
                    Style::V5 => &["stop", "start", "recheck", "reannounce"],
                    Style::V4 => &["pause", "resume", "recheck", "reannounce"],
                };
                if known.contains(&action) {
                    (200, String::new(), String::new())
                } else {
                    (404, String::new(), "Not Found".into())
                }
            }
            ("POST", "/api/v2/app/setPreferences") if authed => {
                let f = form(&body);
                let refused = s.answers.get(&path).is_some_and(|(status, _)| *status >= 400);
                if !s.stuck && !refused {
                    if let Some(v) = f.get("json").and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()) {
                        if let Some(p) = v.get("listen_port").and_then(|p| p.as_i64()) {
                            s.listen_port = p;
                        }
                        if let Some(b) = v.get("random_port").and_then(|p| p.as_bool()) {
                            s.random_port = b;
                        }
                        if let Some(b) = v.get("upnp").and_then(|p| p.as_bool()) {
                            s.upnp = b;
                        }
                        // qBittorrent saves the ID, and the name the ID has right now.
                        if let Some(id) = v.get("current_network_interface").and_then(|p| p.as_str()) {
                            if !s.iface_stuck {
                                let name = s.interfaces.iter().find(|(_, i)| i == id).map(|(n, _)| n.clone()).unwrap_or_default();
                                s.interface = id.to_string();
                                s.interface_name = name;
                            }
                        }
                    }
                }
                (200, String::new(), String::new())
            }
            (_, p) if p.starts_with("/api/v2/") => (403, String::new(), "Forbidden".into()),
            _ => (404, String::new(), "Not Found".into()),
        };
        let (status, extra, text) = match s.answers.get(&path) {
            Some((status, text)) if authed => (*status, String::new(), text.clone()),
            _ => (status, extra, text),
        };
        let hold = s.hold_status && path == "/api/v2/search/status";
        drop(s);
        if hold {
            // Until the client hangs up. One that doesn't gets its answer after a minute, so a
            // test of its patience fails instead of hanging.
            r.get_ref().set_read_timeout(Some(Duration::from_secs(60)))?;
            let waited_out = |e: std::io::Error| matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut);
            if !r.read(&mut [0]).is_err_and(waited_out) {
                return Ok(());
            }
        }
        let reason = match status {
            200 => "OK",
            204 => "No Content",
            401 => "Unauthorized",
            403 => "Forbidden",
            409 => "Conflict",
            500 => "Internal Server Error",
            _ => "Not Found",
        };
        let resp = if status == 204 {
            format!("HTTP/1.1 204 {}\r\n{}\r\n", reason, extra)
        } else {
            format!("HTTP/1.1 {} {}\r\n{}Content-Length: {}\r\n\r\n{}", status, reason, extra, text.len(), text)
        };
        out.write_all(resp.as_bytes())?;
        out.flush()?;
    }
}
