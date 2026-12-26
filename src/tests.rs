//! The 2.x Pester tests of the sync, ported, and more. The qBittorrent tests run against a
//! stand-in Web UI here, and also against a real one when these are set (they change its
//! listening port, so don't point them at the one you use):
//!   PORT_SYNC_TEST_QBIT_URL=http://127.0.0.1:8080
//!   PORT_SYNC_TEST_QBIT_PASS=<Web UI password for admin>

use crate::config::{self, Settings};
use crate::log::Logger;
use crate::proton;
use crate::sync::{Outcome, Rebound, Syncer, IFACE_FAILED, LOGIN_REJECTED, NOT_REACHABLE, NO_PORT};
use crate::testkit::{FakeQbit, Style, TempDir};
use std::io::Write;
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn write_proton(t: &TempDir, lines: &[&str], name: &str) {
    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    std::fs::write(t.logs().join(name), text).unwrap();
}

fn proton_log(t: &TempDir, lines: &[&str]) {
    write_proton(t, lines, "client-logs.txt");
}

fn settings(t: &TempDir, url: &str) -> Settings {
    Settings {
        qbit_url: url.to_string(),
        qbit_user: "admin".into(),
        proton_logs: t.logs(),
        adapter: String::new(),
        state_dir: t.state(),
        interval_sec: 15,
        recheck_sec: 60,
        notifications: true,
        mcp: false,
        download_folders: Vec::new(),
    }
}

fn write_password(s: &Settings, plain: &str) {
    std::fs::write(s.pass_file(), crate::platform::encode_password(plain) + "\r\n").unwrap();
}

fn log_lines(s: &Settings) -> Vec<String> {
    std::fs::read_to_string(s.sync_log()).unwrap_or_default().lines().map(|l| l.to_string()).collect()
}

fn last_log(s: &Settings) -> String {
    log_lines(s).pop().unwrap_or_default()
}

fn ago(secs: u64) -> Instant {
    Instant::now().checked_sub(Duration::from_secs(secs)).expect("uptime is longer than the test's look-back")
}

/// The message about a refused login.
fn refused(o: Outcome) -> String {
    match o {
        Outcome::Problem(m) if m.starts_with(LOGIN_REJECTED) => m,
        other => panic!("not a refused login: {:?}", other),
    }
}

/// Makes the last refused login this old.
fn refused_ago(s: &Settings, age: Duration) {
    let file = std::fs::File::options().write(true).open(s.state_dir.join("login-refused.txt")).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

const MINUTE: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// The same scenarios against the stand-in and, when configured, a real qBittorrent
// ---------------------------------------------------------------------------

trait Qbit {
    fn url(&self) -> String;
    fn password(&self) -> String;
    fn set_listen_port(&self, port: i64);
    /// (listen_port, random_port, upnp)
    fn prefs(&self) -> (i64, bool, bool);
}

impl Qbit for FakeQbit {
    fn url(&self) -> String {
        self.url.clone()
    }
    fn password(&self) -> String {
        self.state.lock().unwrap().password.clone()
    }
    fn set_listen_port(&self, port: i64) {
        let mut s = self.state.lock().unwrap();
        s.listen_port = port;
        s.random_port = true;
        s.upnp = true;
    }
    fn prefs(&self) -> (i64, bool, bool) {
        let s = self.state.lock().unwrap();
        (s.listen_port, s.random_port, s.upnp)
    }
}

struct RealQbit {
    url: String,
    password: String,
}

impl RealQbit {
    fn from_env() -> Option<RealQbit> {
        let url = std::env::var("PORT_SYNC_TEST_QBIT_URL").ok().filter(|v| !v.is_empty())?;
        let password = std::env::var("PORT_SYNC_TEST_QBIT_PASS").unwrap_or_default();
        Some(RealQbit { url: url.trim_end_matches('/').to_string(), password })
    }
    fn session(&self) -> (ureq::Agent, String) {
        let a = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).proxy(None).build().new_agent();
        let login = format!("{}/api/v2/auth/login", self.url);
        let r = a.post(login).send_form([("username", "admin"), ("password", self.password.as_str())]).unwrap();
        let set = r.headers().get_all("set-cookie").iter();
        let cookie = set.filter_map(|c| c.to_str().ok()?.split(';').next()).collect::<Vec<_>>().join("; ");
        (a, cookie)
    }
}

impl Qbit for RealQbit {
    fn url(&self) -> String {
        self.url.clone()
    }
    fn password(&self) -> String {
        self.password.clone()
    }
    fn set_listen_port(&self, port: i64) {
        let (a, c) = self.session();
        a.post(format!("{}/api/v2/app/setPreferences", self.url))
            .header("Cookie", &c)
            .send_form([("json", format!("{{\"listen_port\":{}}}", port))])
            .unwrap();
    }
    fn prefs(&self) -> (i64, bool, bool) {
        let (a, c) = self.session();
        let mut r = a.get(format!("{}/api/v2/app/preferences", self.url)).header("Cookie", &c).call().unwrap();
        let v: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
        (v["listen_port"].as_i64().unwrap(), v["random_port"].as_bool().unwrap(), v["upnp"].as_bool().unwrap())
    }
}

/// The real qBittorrent is one shared instance: one scenario at a time.
static REAL: Mutex<()> = Mutex::new(());

fn fresh(q: &dyn Qbit, t: &TempDir) -> Syncer {
    let s = settings(t, &q.url());
    write_password(&s, &q.password());
    q.set_listen_port(6881);
    Syncer::new(s, false)
}

fn sets_port_and_turns_off_random_and_upnp(q: &dyn Qbit) {
    let t = TempDir::new("set");
    let mut s = fresh(q, &t);
    proton_log(&t, &["Port pair 48000->48001"]);
    assert_eq!(s.cycle(), Outcome::Updated { from: 6881, to: 48001 });
    assert_eq!(q.prefs(), (48001, false, false));
    assert!(last_log(&s.settings).ends_with("[port-sync] listening port updated: 6881 -> 48001"), "{}", last_log(&s.settings));
}

fn leaves_a_correct_port_alone(q: &dyn Qbit) {
    let t = TempDir::new("correct");
    let mut s = fresh(q, &t);
    q.set_listen_port(48100);
    proton_log(&t, &["Port pair 48100->48100"]);
    assert_eq!(s.cycle(), Outcome::InSync { port: 48100 });
    assert!(last_log(&s.settings).ends_with("listening port already correct: 48100"));
}

fn puts_the_port_back_at_the_next_recheck(q: &dyn Qbit) {
    let t = TempDir::new("recheck");
    let mut s = fresh(q, &t);
    proton_log(&t, &["Port pair 48200->48200"]);
    assert!(s.cycle().ok());
    q.set_listen_port(6999);
    assert!(s.cycle().ok(), "within recheck_sec: no API call");
    assert_eq!(q.prefs().0, 6999);
    s.last_check = Some(ago(61));
    assert_eq!(s.cycle(), Outcome::Updated { from: 6999, to: 48200 });
    assert_eq!(q.prefs().0, 48200);
}

fn follows_a_new_port_at_once(q: &dyn Qbit) {
    let t = TempDir::new("follow");
    let mut s = fresh(q, &t);
    proton_log(&t, &["Port pair 48300->48300"]);
    assert!(s.cycle().ok());
    proton_log(&t, &["Port pair 48300->48300", "Status updated to Disconnected", "Port pair 48301->48301"]);
    assert_eq!(s.cycle(), Outcome::Updated { from: 48300, to: 48301 });
    assert_eq!(q.prefs().0, 48301);
}

fn stops_after_a_rejected_login_until_the_file_changes(q: &dyn Qbit) {
    let t = TempDir::new("auth");
    let mut s = fresh(q, &t);
    proton_log(&t, &["Port pair 48400->48400"]);
    write_password(&s.settings, "definitely-wrong");
    refused(s.cycle());
    assert!(last_log(&s.settings).contains("login rejected"));
    let before = log_lines(&s.settings).len();
    s.last_check = None;
    assert!(!s.cycle().ok(), "same file: no second login attempt");
    assert_eq!(log_lines(&s.settings).len(), before);

    std::thread::sleep(Duration::from_millis(50));
    write_password(&s.settings, &q.password()); // a new file: tries again
                                                // Some filesystems keep whole-second times; make sure the stamp moves.
    let f = std::fs::File::options().write(true).open(s.settings.pass_file()).unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(2)).unwrap();
    assert!(s.cycle().ok());
    assert_eq!(q.prefs().0, 48400);
}

fn tries_again_after_a_pause(q: &dyn Qbit) {
    let t = TempDir::new("auth-pause");
    let mut s = fresh(q, &t);
    proton_log(&t, &["Port pair 48500->48500"]);
    write_password(&s.settings, "definitely-wrong");
    assert!(!s.cycle().ok());
    refused_ago(&s.settings, 11 * MINUTE);
    let before = log_lines(&s.settings).len();
    assert!(!s.cycle().ok());
    assert_eq!(log_lines(&s.settings).len(), before + 1, "it tried, and logged the rejection again");
}

macro_rules! both {
    ($fake:ident, $real:ident, $scenario:ident) => {
        #[test]
        fn $fake() {
            for style in [Style::V4, Style::V5] {
                $scenario(&FakeQbit::start("right-pass", 6881, style));
            }
        }
        #[test]
        fn $real() {
            let Some(q) = RealQbit::from_env() else { return };
            let _g = REAL.lock().unwrap_or_else(|e| e.into_inner());
            $scenario(&q);
        }
    };
}

both!(fake_sets_port, real_sets_port, sets_port_and_turns_off_random_and_upnp);
both!(fake_leaves_correct_port, real_leaves_correct_port, leaves_a_correct_port_alone);
both!(fake_recheck, real_recheck, puts_the_port_back_at_the_next_recheck);
both!(fake_follows_new_port, real_follows_new_port, follows_a_new_port_at_once);
both!(fake_auth_backoff, real_auth_backoff, stops_after_a_rejected_login_until_the_file_changes);
both!(fake_auth_retry, real_auth_retry, tries_again_after_a_pause);

// ---------------------------------------------------------------------------
// The stand-in only: things a real qBittorrent can't easily be made to do
// ---------------------------------------------------------------------------

#[test]
fn logs_out_after_every_check() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("logout");
    let mut s = fresh(&q, &t);
    proton_log(&t, &["Port pair 40100->40100"]);
    assert!(s.cycle().ok());
    s.force_check();
    assert!(s.cycle().ok());
    let st = q.state.lock().unwrap();
    assert_eq!((st.logins, st.logouts), (2, 2));
    assert!(st.sessions.is_empty(), "no session left open");
}

#[test]
fn a_banned_address_counts_as_a_rejected_login() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().banned = true;
    let t = TempDir::new("ban");
    let mut s = fresh(&q, &t);
    proton_log(&t, &["Port pair 40200->40200"]);
    refused(s.cycle());
}

#[cfg(windows)]
#[test]
fn a_failed_secure_connection_is_not_reported_as_qbittorrent_being_off() {
    use std::io::Read;
    // https in config.json, but a Web UI that only speaks plain http.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let mut c = c;
            let _ = c.read(&mut [0u8; 4096]);
            let _ = c.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
        }
    });
    let t = TempDir::new("tls");
    let mut s = Syncer::new(settings(&t, &format!("https://127.0.0.1:{}", port)), false);
    s.adapter_up = |_| true;
    write_password(&s.settings, "p");
    proton_log(&t, &["Port pair 40250->40250"]);
    for _ in 0..2 {
        match s.cycle() {
            Outcome::Problem(m) => {
                assert!(m.starts_with("Web UI secure connection failed: it doesn't answer with HTTPS"), "{}", m);
            }
            other => panic!("{:?}", other),
        }
    }
    assert_eq!(log_lines(&s.settings).len(), 1, "logged once");
    // Nothing listens on the port: still "not running".
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    s.settings.qbit_url = format!("https://127.0.0.1:{}", free);
    assert_eq!(s.cycle(), Outcome::Waiting(NOT_REACHABLE.into()));
}

#[test]
fn an_address_that_cant_work_is_named() {
    let t = TempDir::new("bad-address");
    proton_log(&t, &["Port pair 40251->40251"]);
    let mut s = Syncer::new(settings(&t, ""), false);
    write_password(&s.settings, "p");
    for url in ["http:/127.0.0.1:1", r"http:\\127.0.0.1:1", "http://127.1:1", "127.0.0.1:1", "ftp://127.0.0.1:1", "http://", ""] {
        s.settings.qbit_url = url.into();
        match s.cycle() {
            Outcome::Problem(m) => assert!(m.starts_with("qbitUrl is not a valid address") && m.contains("http://127.0.0.1:8080"), "{}", m),
            other => panic!("{:?}: {:?}", url, other),
        }
    }
    // Written right, with nothing there: still "not running".
    for url in ["http://127.0.0.1:1", "http://[::1]:1", "HTTP://localhost:1"] {
        s.settings.qbit_url = url.into();
        assert_eq!(s.cycle(), Outcome::Waiting(NOT_REACHABLE.into()), "{}", url);
    }
}

#[test]
fn a_login_that_another_server_answers_is_not_a_refused_one() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("proxy");
    proton_log(&t, &["Port pair 40252->40252"]);
    let mut s = Syncer::new(settings(&t, &q.url), false);
    write_password(&s.settings, "p");
    let mut answer = |status: u16, headers: &str| {
        q.state.lock().unwrap().login_answer = Some((status, headers.into()));
        s.cycle()
    };
    for status in [301, 302, 303, 307, 308] {
        for (to, shown) in [
            ("https://nas.lan/api/v2/auth/login", "redirects to https://nas.lan. "),
            ("https://nas.lan:8443/qbit/api/v2/auth/login", "redirects to https://nas.lan:8443/qbit. "),
            ("https://me:SECRET@nas.lan/SECRET?key=SECRET", "redirects to https://nas.lan. "),
            ("/login", "redirects to another address. "),
        ] {
            match answer(status, &format!("Location: {}\r\n", to)) {
                Outcome::Problem(m) => assert!(m.starts_with("qbitUrl ") && m.contains(shown) && !m.contains("SECRET"), "{}", m),
                other => panic!("{} {}: {:?}", status, to, other),
            }
        }
    }
    assert!(matches!(answer(404, ""), Outcome::Problem(m) if m.starts_with("qbitUrl answered 404")));
    // A proxy says qBittorrent isn't running.
    for status in [502, 503] {
        assert_eq!(answer(status, ""), Outcome::Waiting(NOT_REACHABLE.into()));
    }
    q.state.lock().unwrap().login_answer = None;
    assert!(s.cycle().ok(), "nothing to wait for");
}

#[test]
fn a_restarted_tray_waits_out_a_refused_login() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-restart");
    let set = settings(&t, &q.url);
    proton_log(&t, &["Port pair 40260->40260"]);
    write_password(&set, "wrong");
    let start = || {
        let mut s = Syncer::new(set.clone(), false);
        s.started(false);
        s
    };
    let logins = || q.state.lock().unwrap().logins;
    refused(start().cycle());
    assert_eq!(logins(), 1);

    refused(start().cycle());
    assert_eq!(logins(), 1, "no new try");
    assert!(last_log(&set).contains("login rejected"), "{}", last_log(&set));

    // After a pause it tries again.
    refused_ago(&set, 31 * MINUTE);
    refused(start().cycle());
    assert_eq!(logins(), 2);

    // A new password is tried at once.
    std::thread::sleep(Duration::from_millis(20));
    write_password(&set, "p");
    assert!(start().cycle().ok());
    assert_eq!(logins(), 3);
}

#[test]
fn a_corrected_login_is_tried_at_once() {
    for fix in ["user", "address", "password"] {
        for restart in [false, true] {
            let (q, other) = (FakeQbit::start("p", 6881, Style::V5), FakeQbit::start("another", 6881, Style::V5));
            let t = TempDir::new("refused-fix");
            proton_log(&t, &["Port pair 40261->40261"]);
            let good = settings(&t, &q.url);
            let mut bad = good.clone();
            match fix {
                "user" => bad.qbit_user = "wrong".into(),
                "address" => bad.qbit_url = other.url.clone(),
                _ => {}
            }
            write_password(&bad, if fix == "password" { "wrong" } else { "p" });
            let mut s = Syncer::new(bad, false);
            refused(s.cycle());
            refused(s.cycle());
            assert_eq!(q.state.lock().unwrap().logins + other.state.lock().unwrap().logins, 1);

            if fix == "password" {
                std::thread::sleep(Duration::from_millis(20));
                write_password(&good, "p");
            } else {
                s.reconfigure(good.clone());
            }
            if restart {
                s = Syncer::new(good.clone(), false);
                s.started(false);
            }
            let o = s.cycle();
            assert!(o.ok(), "{} corrected, restart {}: {:?}", fix, restart, o);
        }
    }
}

#[test]
fn going_back_to_an_earlier_user_name_is_tried_at_once_too() {
    let q = FakeQbit::start("new", 6881, Style::V5);
    let t = TempDir::new("refused-back");
    proton_log(&t, &["Port pair 40262->40262"]);
    let set = settings(&t, &q.url);
    write_password(&set, "p");
    let mut s = Syncer::new(set.clone(), false);
    refused(s.cycle());
    s.reconfigure(Settings { qbit_user: "root".into(), ..set.clone() });
    refused(s.cycle());
    assert_eq!(q.state.lock().unwrap().logins, 2);
    q.state.lock().unwrap().password = "p".into();
    s.reconfigure(set);
    assert!(s.cycle().ok());
}

#[test]
fn a_first_install_picks_up_a_password_typed_into_qbittorrent_late() {
    let q = FakeQbit::start("not-set-yet", 6881, Style::V5);
    let t = TempDir::new("refused-install");
    proton_log(&t, &["Port pair 40263->40263"]);
    let set = settings(&t, &q.url);
    write_password(&set, "p");
    // The installer's test run, then the tray it starts.
    let mut once = Syncer::new(set.clone(), false);
    once.sync_now();
    refused(once.cycle());
    let mut tray = Syncer::new(set.clone(), false);
    tray.started(true);
    refused(tray.cycle());
    assert_eq!(q.state.lock().unwrap().logins, 2, "a start by hand tries at once");

    q.state.lock().unwrap().password = "p".into();
    refused(tray.cycle());
    assert_eq!(q.state.lock().unwrap().logins, 2);
    refused_ago(&set, 11 * MINUTE);
    assert!(tray.cycle().ok(), "found by itself");
}

#[test]
fn a_login_that_stays_wrong_doesnt_get_this_pc_banned() {
    for style in [Style::V4, Style::V5] {
        let q = FakeQbit::start("p", 6881, style);
        let t = TempDir::new("refused-days");
        proton_log(&t, &["Port pair 40264->40264"]);
        let set = settings(&t, &q.url);
        write_password(&set, "wrong");
        // The PC runs all the time, however short this one has been on.
        let start = || {
            let mut s = Syncer::new(set.clone(), false);
            s.uptime = || 72 * 60 * MINUTE;
            s.started(false);
            s
        };
        let mut s = start();
        for hour in 1..=48 {
            refused(s.cycle());
            refused(s.cycle());
            refused_ago(&set, 61 * MINUTE);
            if hour % 5 == 0 {
                s = start();
            }
        }
        {
            let mut st = q.state.lock().unwrap();
            assert_eq!((st.logins, st.banned), (3, false));
            st.password = "wrong".into();
        }
        // The password corrected in qBittorrent only: "Sync now" tries it at once.
        s.sync_now();
        assert!(s.cycle().ok());
    }
}

#[test]
fn sync_now_tries_a_refused_login_until_qbittorrent_answers() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-now");
    proton_log(&t, &["Port pair 40265->40265"]);
    let set = settings(&t, &q.url);
    write_password(&set, "wrong");
    let mut s = Syncer::new(set.clone(), false);
    let logins = || q.state.lock().unwrap().logins;
    refused(s.cycle());
    s.sync_now();
    refused(s.cycle());
    refused(s.cycle());
    assert_eq!(logins(), 2, "one try per click");

    // Clicked while the VPN is down, and then while nothing answers.
    s.adapter_up = |_| false;
    s.sync_now();
    assert!(matches!(s.cycle(), Outcome::Waiting(_)));
    s.adapter_up = |_| true;
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    s.settings.qbit_url = format!("http://127.0.0.1:{}", free);
    assert_eq!(s.cycle(), Outcome::Waiting(NOT_REACHABLE.into()));
    s.settings.qbit_url = q.url.clone();
    refused(s.cycle());
    refused(s.cycle());
    assert_eq!(logins(), 3);
    // Picking an adapter isn't a reason to try the login.
    s.picked("");
    refused(s.cycle());
    assert_eq!(logins(), 3);
}

#[test]
fn a_banned_address_tries_again_until_the_ban_ends() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-ban");
    proton_log(&t, &["Port pair 40266->40266"]);
    let set = settings(&t, &q.url);
    write_password(&set, "wrong");
    q.state.lock().unwrap().banned = true;
    let mut s = Syncer::new(set.clone(), false);
    let first = refused(s.cycle());
    assert!(first.contains("banned") && first.contains("Sync now"), "{}", first);
    for tries in 2..8 {
        refused_ago(&set, 29 * MINUTE);
        refused(s.cycle());
        refused_ago(&set, 31 * MINUTE);
        assert_eq!(refused(s.cycle()), first, "the same message, so one notification");
        assert_eq!(q.state.lock().unwrap().logins, tries);
    }
    // The ban is over and the password still wrong: a few tries again, then no more.
    {
        let mut st = q.state.lock().unwrap();
        (st.banned, st.failed, st.logins) = (false, 0, 0);
    }
    for _ in 0..20 {
        refused_ago(&set, 61 * MINUTE);
        refused(s.cycle());
    }
    let st = q.state.lock().unwrap();
    assert_eq!((st.logins, st.banned), (3, false));
}

#[test]
fn a_refused_login_that_cant_be_saved_is_still_remembered() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-unsaved");
    proton_log(&t, &["Port pair 40267->40267"]);
    let set = settings(&t, &q.url);
    write_password(&set, "wrong");
    std::fs::create_dir(t.state().join("login-refused.txt")).unwrap();
    let mut s = Syncer::new(set, false);
    for _ in 0..6 {
        refused(s.cycle());
    }
    assert_eq!(q.state.lock().unwrap().logins, 1);
}

#[cfg(windows)]
#[test]
fn signing_in_after_a_restart_of_this_pc_tries_a_refused_login() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-boot");
    proton_log(&t, &["Port pair 40268->40268"]);
    let set = settings(&t, &q.url);
    write_password(&set, "wrong");
    let mut s = Syncer::new(set.clone(), false);
    for _ in 0..4 {
        s.sync_now();
        refused(s.cycle());
    }
    q.state.lock().unwrap().password = "wrong".into();
    let at_sign_in = |set: &Settings| {
        let mut s = Syncer::new(set.clone(), false);
        s.started(false);
        s
    };
    refused(at_sign_in(&set).cycle());
    // qBittorrent restarted with the PC, and lost its count.
    refused_ago(&set, crate::platform::uptime() + MINUTE);
    refused(s.cycle());
    // One on another device didn't.
    let nas = Settings { qbit_url: "http://nas.lan:8080".into(), ..set.clone() };
    at_sign_in(&nas);
    refused(s.cycle());
    assert!(at_sign_in(&set).cycle().ok());
}

#[test]
fn the_refused_login_message_says_what_it_waits_for_and_what_to_do() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("refused-text");
    proton_log(&t, &["Port pair 40269->40269"]);
    let set = settings(&t, &q.url);
    write_password(&set, "wrong");
    let mut s = Syncer::new(set.clone(), false);
    let mut seen = Vec::new();
    for _ in 0..3 {
        let m = refused(s.cycle());
        assert_eq!(refused(s.cycle()), m, "the same while it waits, so one notification");
        assert!(m.contains("Sync now") && m.contains("password"), "{}", m);
        assert!(m.encode_utf16().count() < 256, "a notification holds 255 characters: {}", m);
        seen.push(m);
        refused_ago(&set, 61 * MINUTE);
    }
    assert!(seen[..2].iter().all(|m| m.contains(", next try at ")), "{:?}", seen);
    assert!(seen[2].contains(", waiting for Sync now"), "{:?}", seen);
    let logged = log_lines(&set).iter().filter(|l| l.contains(LOGIN_REJECTED)).count();
    assert_eq!(logged, 3, "each try is logged, the waiting isn't: {:?}", log_lines(&set));
}

#[test]
fn says_so_when_qbittorrent_ignores_the_new_port() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().stuck = true;
    let t = TempDir::new("stuck");
    let mut s = fresh(&q, &t);
    proton_log(&t, &["Port pair 40300->40300"]);
    assert_eq!(s.cycle(), Outcome::Problem("failed to set port (qBittorrent still reports 6881)".into()));
    assert!(last_log(&s.settings).ends_with("failed to set port (qBittorrent still reports 6881)"));
}

#[test]
fn an_http_error_after_login_is_logged_as_an_error_once() {
    // Logged in, but the session is refused afterwards (as behind a proxy that drops it).
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().forget = true;
    let t = TempDir::new("err");
    let mut s = fresh(&q, &t);
    proton_log(&t, &["Port pair 40400->40400"]);
    for _ in 0..3 {
        s.force_check();
        match s.cycle() {
            Outcome::Problem(m) => assert_eq!(m, "error: qBittorrent answered 403 to /api/v2/app/preferences"),
            other => panic!("{:?}", other),
        }
    }
    assert_eq!(log_lines(&s.settings).len(), 1, "logged once");
    assert_eq!(q.state.lock().unwrap().logouts, 3, "still logs out");
}

// ---------------------------------------------------------------------------
// Keeping qBittorrent on the VPN adapter
// ---------------------------------------------------------------------------

/// The IDs the stand-in lists: Windows gave NetBird's wt0 the number ProTUN had before.
const WT0: &str = "iftype53_32768";
const PROTUN: &str = "iftype53_32769";

/// A Syncer that keeps qBittorrent on `adapter`, taken as up, with Proton forwarding 46710.
fn on_adapter(q: &FakeQbit, t: &TempDir, adapter: &str, listen_port: i64) -> Syncer {
    let mut s = fresh(q, t);
    q.set_listen_port(listen_port);
    s.settings.adapter = adapter.into();
    s.adapter_up = |_| true;
    proton_log(t, &["Port pair 46710->46710"]);
    s
}

/// What qBittorrent has saved: the interface ID, and the name it showed when it was chosen.
fn bound(q: &FakeQbit, iface: &str, name: &str) {
    let mut st = q.state.lock().unwrap();
    st.interface = iface.into();
    st.interface_name = name.into();
}

fn bound_to(q: &FakeQbit) -> String {
    q.state.lock().unwrap().interface.clone()
}

fn fixed(from: &str, to: &str) -> Option<Rebound> {
    Some(Rebound { from: from.into(), to: to.into() })
}

#[test]
fn moves_qbittorrent_back_onto_the_vpn_adapter() {
    for style in [Style::V4, Style::V5] {
        let q = FakeQbit::start("p", 6881, style);
        let t = TempDir::new("iface");
        let mut s = on_adapter(&q, &t, "ProTUN", 46710);
        // The saved name still says ProTUN; the ID is wt0's.
        bound(&q, WT0, "ProTUN");
        assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
        assert_eq!(s.rebound, fixed("wt0", "ProTUN"));
        assert_eq!(bound_to(&q), PROTUN);
        assert!(last_log(&s.settings).ends_with("[port-sync] network interface fixed: wt0 -> ProTUN"), "{}", last_log(&s.settings));

        assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
        assert_eq!(s.rebound, None, "only the cycle that fixed it says so");

        // qBittorrent restarted and took wt0's ID again: the next recheck puts it back.
        bound(&q, WT0, "ProTUN");
        s.last_check = Some(ago(61));
        assert!(s.cycle().ok());
        assert_eq!(s.rebound, fixed("wt0", "ProTUN"));
        assert_eq!(bound_to(&q), PROTUN);
    }
}

#[test]
fn fixes_the_adapter_and_the_port_in_one_check() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("iface-both");
    let mut s = on_adapter(&q, &t, "ProTUN", 6881);
    bound(&q, WT0, "ProTUN");
    assert_eq!(s.cycle(), Outcome::Updated { from: 6881, to: 46710 });
    assert_eq!(s.rebound, fixed("wt0", "ProTUN"));
    let log = log_lines(&s.settings).join("\n");
    assert!(log.contains("listening port updated: 6881 -> 46710"), "{}", log);
    assert!(log.contains("network interface fixed: wt0 -> ProTUN"), "{}", log);
}

#[test]
fn leaves_the_right_adapter_alone() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-right");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, PROTUN, "ProTUN");
    assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
    assert_eq!(s.rebound, None);
    assert_eq!(bound_to(&q), PROTUN);
    let log = log_lines(&s.settings);
    assert!(!log.iter().any(|l| l.contains("network interface") || l.contains("binding")), "{:?}", log);
}

#[test]
fn leaves_any_interface_alone() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-any");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "", "");
    assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
    assert_eq!(s.rebound, None);
    assert_eq!(bound_to(&q), "");
}

#[test]
fn skips_the_interface_check_without_an_adapter() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-none");
    let mut s = on_adapter(&q, &t, "", 46710);
    bound(&q, WT0, "ProTUN");
    assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
    assert_eq!(s.rebound, None);
    assert_eq!(bound_to(&q), WT0);
}

#[test]
fn matches_the_adapter_name_case_insensitively() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-case");
    let mut s = on_adapter(&q, &t, "protun", 46710);
    bound(&q, WT0, "ProTUN");
    assert!(s.cycle().ok());
    assert_eq!(s.rebound, fixed("wt0", "ProTUN"));
    assert_eq!(bound_to(&q), PROTUN);
}

#[test]
fn names_an_unlisted_old_interface_by_its_id() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-gone");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "iftype53_32770", "ProTUN");
    assert!(s.cycle().ok());
    assert_eq!(s.rebound, fixed("iftype53_32770", "ProTUN"));
    assert_eq!(bound_to(&q), PROTUN);
}

#[test]
fn says_so_when_qbittorrent_keeps_the_wrong_adapter() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().iface_stuck = true;
    let t = TempDir::new("iface-stuck");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, WT0, "ProTUN");
    let m = "failed to set network interface (qBittorrent still bound to wt0)";
    assert!(m.starts_with(IFACE_FAILED));
    assert_eq!(s.cycle(), Outcome::Problem(m.into()));
    assert_eq!(s.cycle(), Outcome::Problem(m.into()), "still a problem at the next cycle");
    assert_eq!(q.state.lock().unwrap().logins, 2, "the next cycle checks again");
    let log = log_lines(&s.settings);
    assert_eq!(log.iter().filter(|l| l.ends_with(m)).count(), 1, "logged once: {:?}", log);
}

#[test]
fn an_adapter_missing_from_qbittorrents_list_does_not_stop_the_port_sync() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    let t = TempDir::new("iface-unlisted");
    let mut s = on_adapter(&q, &t, "ProtonVPN", 6881);
    bound(&q, WT0, "ProTUN");
    assert_eq!(s.cycle(), Outcome::Updated { from: 6881, to: 46710 });
    assert_eq!(s.rebound, None);
    assert_eq!(bound_to(&q), WT0);
    for _ in 0..2 {
        s.last_check = Some(ago(61));
        assert!(s.cycle().ok());
    }
    let m = "adapter 'ProtonVPN' is not in qBittorrent's interface list - binding not checked";
    let log = log_lines(&s.settings);
    assert_eq!(log.iter().filter(|l| l.ends_with(m)).count(), 1, "logged once: {:?}", log);
}

#[test]
fn an_unknown_binding_does_not_stop_the_port_sync() {
    let q = FakeQbit::start("p", 46710, Style::V5);
    q.state.lock().unwrap().answers.insert("/api/v2/app/preferences".into(), (200, r#"{"listen_port":46710}"#.into()));
    let t = TempDir::new("iface-unknown");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, WT0, "ProTUN");
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), WT0, "left as it was");
    let m = "binding not checked: /api/v2/app/preferences has no current_network_interface";
    assert!(last_log(&s.settings).ends_with(m), "{}", last_log(&s.settings));
}

#[test]
fn a_refused_change_is_a_problem() {
    let refuse = |q: &FakeQbit| {
        q.state.lock().unwrap().answers.insert("/api/v2/app/setPreferences".into(), (500, String::new()));
    };
    // The port is right and the adapter is not, then the other way round.
    let q = FakeQbit::start("p", 46710, Style::V5);
    let t = TempDir::new("iface-refused");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, WT0, "ProTUN");
    refuse(&q);
    let m = format!("{} (qBittorrent answered 500 to /api/v2/app/setPreferences)", IFACE_FAILED);
    assert_eq!(s.cycle(), Outcome::Problem(m));
    assert_eq!(s.rebound, None);
    assert_eq!(bound_to(&q), WT0, "the binding stays");
    assert_eq!(q.state.lock().unwrap().listen_port, 46710, "the port stays");

    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("port-refused");
    let mut s = on_adapter(&q, &t, "", 6881);
    bound(&q, PROTUN, "ProTUN");
    refuse(&q);
    let m = "error: qBittorrent answered 500 to /api/v2/app/setPreferences";
    assert_eq!(s.cycle(), Outcome::Problem(m.into()));
    assert_eq!(bound_to(&q), PROTUN, "the binding stays");
    let state = q.state.lock().unwrap();
    assert_eq!((state.listen_port, state.random_port, state.upnp), (6881, true, true), "the port stays");
    assert_eq!(state.logouts, 1, "still logs out");
}

#[test]
fn a_picked_adapter_binds_qbittorrent_from_any_interface() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("pick-any");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "", "");
    s.picked("ProTUN");
    assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
    assert_eq!(s.rebound, fixed("Any interface", "ProTUN"));
    assert_eq!(bound_to(&q), PROTUN);
    assert_eq!(s.pick, None, "done once qBittorrent is on it");

    // Set back to Any by hand afterwards: that choice is respected again.
    bound(&q, "", "");
    s.last_check = Some(ago(61));
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), "");
    assert_eq!(s.rebound, None);
}

#[test]
fn a_pick_waits_for_qbittorrent() {
    let t = TempDir::new("pick-wait");
    proton_log(&t, &["Port pair 46710->46710"]);
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut st = settings(&t, &format!("http://127.0.0.1:{}", port));
    st.adapter = "ProTUN".into();
    write_password(&st, "p");
    let mut s = Syncer::new(st, false);
    s.adapter_up = |_| true;
    s.picked("ProTUN");
    assert_eq!(s.cycle(), Outcome::Waiting(NOT_REACHABLE.into()));
    assert_eq!(s.pick.as_deref(), Some("ProTUN"), "kept until a cycle reaches qBittorrent");
}

#[test]
fn picking_says_so_in_the_log() {
    let t = TempDir::new("pick-log");
    let mut s = Syncer::new(settings(&t, "http://127.0.0.1:1"), false);
    // The worker reloads config.json before it hands over the pick, so settings already agree.
    s.settings.adapter = "ProTUN".into();
    s.picked("ProTUN");
    assert!(last_log(&s.settings).ends_with("[port-sync] adapter set to ProTUN"), "{}", last_log(&s.settings));
    assert_eq!(s.pick.as_deref(), Some("ProTUN"));
    s.settings.adapter = String::new();
    s.picked("");
    assert!(last_log(&s.settings).ends_with("[port-sync] adapter cleared: no VPN wait, no binding check"));
    assert_eq!(s.pick, None);
}

#[test]
fn a_pick_survives_a_failed_interface_list() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("pick-nolist");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "", "");
    q.state.lock().unwrap().no_iface_list = true;
    s.picked("ProTUN");
    assert!(s.cycle().ok(), "a list that can't be read doesn't stop the port sync");
    assert_eq!(bound_to(&q), "");
    q.state.lock().unwrap().no_iface_list = false;
    s.force_check();
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), PROTUN, "the pick still applies once the list can be read");
}

#[test]
fn a_refused_pick_stays_a_problem_until_it_takes() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().iface_stuck = true;
    let t = TempDir::new("pick-stuck");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "", "");
    s.picked("ProTUN");
    let m = "failed to set network interface (qBittorrent still bound to Any interface)";
    assert_eq!(s.cycle(), Outcome::Problem(m.into()));
    assert_eq!(s.cycle(), Outcome::Problem(m.into()), "not in sync while qBittorrent stays on Any interface");
    q.state.lock().unwrap().iface_stuck = false;
    assert_eq!(s.cycle(), Outcome::InSync { port: 46710 });
    assert_eq!(bound_to(&q), PROTUN);
    // Done: Any interface set by hand afterwards is respected again.
    bound(&q, "", "");
    s.force_check();
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), "");
}

#[test]
fn a_pick_the_command_line_overrules_binds_nothing() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("pick-override");
    // The tray was started with --adapter wt0: config.json now says ProTUN, but wt0 applies.
    let mut s = on_adapter(&q, &t, "wt0", 46710);
    bound(&q, "", "");
    s.picked("ProTUN");
    let line = last_log(&s.settings);
    assert!(
        line.ends_with(
            "[port-sync] adapter set to ProTUN in config.json, but the tray was started with --adapter wt0, which still applies"
        ),
        "{}",
        line
    );
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), "", "Any interface is left alone: wt0 was not picked");
}

#[test]
fn a_pick_is_dropped_when_the_adapter_changes_before_it_takes() {
    let q = FakeQbit::start("p", 6881, Style::V5);
    let t = TempDir::new("pick-changed");
    let mut s = on_adapter(&q, &t, "ProTUN", 46710);
    bound(&q, "", "");
    s.picked("ProTUN");
    let mut changed = s.settings.clone();
    changed.adapter = "wt0".into();
    s.reconfigure(changed);
    assert!(s.cycle().ok());
    assert_eq!(bound_to(&q), "", "Any interface is left alone: wt0 was not picked");
}

#[test]
fn a_failed_interface_list_does_not_stop_the_port_sync() {
    let q = FakeQbit::start("p", 6881, Style::V4);
    q.state.lock().unwrap().no_iface_list = true;
    let t = TempDir::new("iface-404");
    let mut s = on_adapter(&q, &t, "ProTUN", 6881);
    bound(&q, WT0, "ProTUN");
    assert_eq!(s.cycle(), Outcome::Updated { from: 6881, to: 46710 });
    assert_eq!(s.rebound, None);
    let log = log_lines(&s.settings);
    assert!(
        log.iter().any(|l| l.ends_with("binding not checked: qBittorrent answered 404 to /api/v2/app/networkInterfaceList")),
        "{:?}",
        log
    );
}

// ---------------------------------------------------------------------------
// Get-ProtonPort
// ---------------------------------------------------------------------------

#[test]
fn proton_none_without_logs() {
    let t = TempDir::new("p0");
    assert_eq!(proton::forwarded_port(&t.logs()), None);
}

#[test]
fn proton_takes_the_newest_pair() {
    let t = TempDir::new("p1");
    proton_log(&t, &["a Port pair 40000->40000", "b noise", "c Port pair 40001->40002"]);
    assert_eq!(proton::forwarded_port(&t.logs()), Some(40002));
}

#[test]
fn proton_reads_the_rotated_file_first() {
    let t = TempDir::new("p2");
    write_proton(&t, &["Port pair 41000->41000"], "client-logs.1.txt");
    proton_log(&t, &["Port pair 42000->42000"]);
    assert_eq!(proton::forwarded_port(&t.logs()), Some(42000));
}

#[test]
fn proton_falls_back_to_the_rotated_file() {
    let t = TempDir::new("p3");
    write_proton(&t, &["Port pair 41000->41000"], "client-logs.1.txt");
    proton_log(&t, &["Status updated to Connecting"]);
    assert_eq!(proton::forwarded_port(&t.logs()), Some(41000));
}

#[test]
fn proton_forgets_after_a_disconnect() {
    let t = TempDir::new("p4");
    proton_log(&t, &["Port pair 43000->43000", "Status updated to Disconnected"]);
    assert_eq!(proton::forwarded_port(&t.logs()), None);
}

#[test]
fn proton_forgets_when_port_forwarding_stops() {
    let t = TempDir::new("p5");
    proton_log(&t, &["Port pair 43000->43000", "Port forwarding status changed from 'Running' to 'Stopped'"]);
    assert_eq!(proton::forwarded_port(&t.logs()), None);
}

#[test]
fn proton_picks_up_the_port_after_a_reconnect() {
    let t = TempDir::new("p6");
    proton_log(&t, &["Port pair 43000->43000", "Status updated to Disconnected", "Port pair 44000->44000"]);
    assert_eq!(proton::forwarded_port(&t.logs()), Some(44000));
}

#[test]
fn proton_rejects_a_port_out_of_range() {
    let t = TempDir::new("p7");
    proton_log(&t, &["Port pair 1->70000"]);
    assert_eq!(proton::forwarded_port(&t.logs()), None);
    proton_log(&t, &["Port pair 1->0"]);
    assert_eq!(proton::forwarded_port(&t.logs()), None);
    proton_log(&t, &["Port pair 1->99999999999999999999999"]);
    assert_eq!(proton::forwarded_port(&t.logs()), None);
}

#[test]
fn proton_finds_the_pair_past_the_256_kb_tail() {
    let t = TempDir::new("p8");
    let filler = "x".repeat(1000);
    let mut lines: Vec<&str> = (0..400).map(|_| filler.as_str()).collect();
    lines.push("Port pair 45000->45000");
    proton_log(&t, &lines);
    assert!(std::fs::metadata(t.logs().join("client-logs.txt")).unwrap().len() > proton::TAIL_BYTES);
    assert_eq!(proton::forwarded_port(&t.logs()), Some(45000));
}

#[test]
fn proton_reads_a_log_another_process_is_writing() {
    let t = TempDir::new("p9");
    let mut f = std::fs::File::create(t.logs().join("client-logs.txt")).unwrap();
    writeln!(f, "Port pair 46000->46000").unwrap();
    f.flush().unwrap();
    assert_eq!(proton::forwarded_port(&t.logs()), Some(46000));
    drop(f);
}

#[test]
fn proton_matches_case_insensitively_like_powershell() {
    assert_eq!(proton::port_pair("2026 PORT PAIR 1->2"), Some(2));
    assert_eq!(proton::port_pair("port pair x Port pair 5->6"), Some(6));
    assert_eq!(proton::port_pair("Port pair 5-> 6"), None);
    assert!(proton::is_stop("status UPDATED to disconnected"));
    assert!(!proton::is_stop("Port forwarding status changed from '' to 'Stopped'"));
    assert!(!proton::is_stop("Port forwarding status changed from 'Running' to 'Starting'"));
}

// ---------------------------------------------------------------------------
// Write-SyncLog, Get-QbitPassword, Sync-Port without qBittorrent
// ---------------------------------------------------------------------------

#[test]
fn sync_log_rotates_past_1_mb() {
    let t = TempDir::new("rot");
    let path = t.state().join("sync.log");
    std::fs::write(&path, "y".repeat(1_100_000)).unwrap();
    let mut l = Logger::new(path.clone(), false);
    l.line("after rotation");
    assert!(t.state().join("sync.log.1").exists());
    let lines: Vec<String> = std::fs::read_to_string(&path).unwrap().lines().map(String::from).collect();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].ends_with("[port-sync] after rotation"));
    // yyyy-MM-dd HH:mm:ss
    let stamp = &lines[0][..19];
    assert!(stamp.as_bytes()[4] == b'-' && stamp.as_bytes()[10] == b' ' && stamp.as_bytes()[13] == b':', "{}", stamp);
}

#[test]
fn notes_are_logged_once_until_they_change() {
    let t = TempDir::new("note");
    let mut l = Logger::new(t.state().join("sync.log"), false);
    l.note("a");
    l.note("a");
    l.note("b");
    l.note("a");
    assert_eq!(std::fs::read_to_string(t.state().join("sync.log")).unwrap().lines().count(), 3);
}

#[test]
fn password_file_missing() {
    let t = TempDir::new("pw0");
    let s = settings(&t, "http://127.0.0.1:1");
    let e = crate::platform::read_password(&s.pass_file()).unwrap_err();
    assert!(e.contains("password file missing"), "{}", e);
}

#[cfg(windows)]
#[test]
fn password_file_that_wont_decrypt_says_so() {
    let t = TempDir::new("pw1");
    let s = settings(&t, "http://127.0.0.1:1");
    for junk in ["not-a-dpapi-blob", "01000000d08c9ddf0115d1118c7a00c04fc297eb", ""] {
        std::fs::write(s.pass_file(), junk).unwrap();
        let e = crate::platform::read_password(&s.pass_file()).unwrap_err();
        assert!(e.contains("can't decrypt"), "{}", e);
    }
}

#[test]
fn password_round_trips() {
    let t = TempDir::new("pw2");
    let s = settings(&t, "http://127.0.0.1:1");
    write_password(&s, "p4ss wörd");
    assert_eq!(crate::platform::read_password(&s.pass_file()).unwrap(), "p4ss wörd");
}

/// The file 2.x's installer writes, made by Windows PowerShell's ConvertFrom-SecureString.
#[cfg(windows)]
#[test]
fn password_from_convertfrom_securestring() {
    let t = TempDir::new("pw3");
    let file = t.state().join("qbit-pass.txt");
    let cmd = format!(
        "ConvertTo-SecureString 'from-powershell' -AsPlainText -Force | ConvertFrom-SecureString | Set-Content -LiteralPath '{}'",
        file.display()
    );
    let ok = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd]).status();
    if !matches!(ok, Ok(s) if s.success()) {
        eprintln!("no Windows PowerShell here; skipped");
        return;
    }
    assert_eq!(crate::platform::read_password(&file).unwrap(), "from-powershell");
}

#[cfg(windows)]
#[test]
fn sync_reports_a_bad_password_file_as_such() {
    let t = TempDir::new("s0");
    let s = settings(&t, "http://127.0.0.1:1");
    std::fs::write(s.pass_file(), "garbage").unwrap();
    proton_log(&t, &["Port pair 47000->47000"]);
    let mut sy = Syncer::new(s, false);
    match sy.cycle() {
        Outcome::Problem(m) => assert!(m.contains("can't decrypt"), "{}", m),
        o => panic!("{:?}", o),
    }
    assert!(sy.log.last_note.contains("can't decrypt"));
}

#[test]
fn sync_waits_while_the_proton_log_has_no_port() {
    let t = TempDir::new("s1");
    proton_log(&t, &["Status updated to Disconnected"]);
    let mut sy = Syncer::new(settings(&t, "http://127.0.0.1:1"), false);
    assert_eq!(sy.cycle(), Outcome::Waiting(NO_PORT.into()));
    assert_eq!(sy.log.last_note, NO_PORT);
}

#[test]
fn sync_waits_when_nothing_listens_at_the_url() {
    let t = TempDir::new("s2");
    proton_log(&t, &["Port pair 47000->47000"]);
    // A port that was free a moment ago.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = settings(&t, &format!("http://127.0.0.1:{}", port));
    write_password(&s, "whatever");
    let mut sy = Syncer::new(s, false);
    assert_eq!(sy.cycle(), Outcome::Waiting(NOT_REACHABLE.into()));
    assert_eq!(sy.log.last_note, NOT_REACHABLE);
}

#[test]
fn sync_waits_for_the_adapter() {
    let t = TempDir::new("s3");
    proton_log(&t, &["Port pair 47000->47000"]);
    let mut s = settings(&t, "http://127.0.0.1:1");
    s.adapter = "no-such-adapter-port-sync-test".into();
    let mut sy = Syncer::new(s, false);
    assert_eq!(sy.cycle(), Outcome::Waiting("VPN adapter 'no-such-adapter-port-sync-test' is not up - waiting".into()));
}

#[test]
fn a_repeating_condition_is_logged_once() {
    let t = TempDir::new("s4");
    proton_log(&t, &["Status updated to Disconnected"]);
    let mut sy = Syncer::new(settings(&t, "http://127.0.0.1:1"), false);
    for _ in 0..5 {
        sy.cycle();
    }
    assert_eq!(log_lines(&sy.settings).len(), 1);
}

// ---------------------------------------------------------------------------
// Settings and arguments
// ---------------------------------------------------------------------------

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn flags_take_the_2x_names_and_the_new_ones() {
    let a =
        config::parse_args(&args(&["-Once", "-QbitUrl", "http://x:1/", "--proton-logs", "C:\\L", "-Adapter", "\"\"", "--recheck-sec=5"]))
            .unwrap();
    assert!(a.once);
    assert_eq!(a.qbit_url.as_deref(), Some("http://x:1/"));
    assert_eq!(a.proton_logs.as_deref(), Some("C:\\L"));
    assert_eq!(a.adapter.as_deref(), Some(""));
    assert_eq!(a.recheck_sec, Some(5));
    assert!(config::parse_args(&args(&["--interval-sec", "soon"])).is_err());
    assert!(config::parse_args(&args(&["--nope"])).is_err());
    assert!(config::parse_args(&args(&["stray"])).is_err());
    assert!(config::parse_args(&args(&["--qbit-url"])).is_err());
    assert!(config::parse_args(&args(&["-Version"])).unwrap().version);
}

#[test]
fn config_json_then_flags() {
    let t = TempDir::new("cfg");
    std::fs::write(
        t.state().join("config.json"),
        "\u{feff}{ \"qbitUrl\": \"http://127.0.0.1:9090/\", \"adapter\": \"ProtonVPN TUN\", \"intervalSec\": 0, \"notifications\": false, \"recheckSec\": \"x\", \"bogus\": 1 }",
    )
    .unwrap();
    let st = t.state().display().to_string();
    let (s, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert_eq!(s.qbit_url, "http://127.0.0.1:9090");
    assert_eq!(s.adapter, "ProtonVPN TUN");
    assert_eq!(s.interval_sec, 1, "at least a second between cycles");
    assert_eq!(s.recheck_sec, 60);
    assert!(!s.notifications);
    assert_eq!(problems.len(), 2, "{:?}", problems);

    let (s, _) = config::resolve(&config::parse_args(&args(&["--state-dir", &st, "--adapter", "", "--qbit-url", "http://a"])).unwrap());
    assert_eq!(s.adapter, "");
    assert_eq!(s.qbit_url, "http://a");

    std::fs::write(t.state().join("config.json"), "{ not json").unwrap();
    let (s, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert_eq!(s.qbit_url, config::DEFAULT_QBIT_URL);
    assert_eq!(problems.len(), 1);
}

#[test]
fn an_unencrypted_web_ui_on_another_pc_is_pointed_out() {
    let t = TempDir::new("cfg-http");
    let st = t.state().display().to_string();
    let problems = |url: &str| config::resolve(&config::parse_args(&args(&["--state-dir", &st, "--qbit-url", url])).unwrap()).1;
    for url in [
        "http://127.0.0.1:8080",
        "http://127.8.8.8",
        "http://localhost:8080/",
        "HTTP://LOCALHOST",
        "http://[::1]:8080",
        "http://user:pw@127.0.0.1:8080/qbit",
        "http://[::ffff:127.0.0.1]:8080",
        "http://localhost.:8080",
        "https://nas.lan:8080",
        "https://192.168.1.5",
    ] {
        assert!(problems(url).is_empty(), "{} {:?}", url, problems(url));
    }
    #[cfg(windows)]
    {
        let own = std::env::var("COMPUTERNAME").unwrap();
        for url in [format!("http://{}:8080", own), format!("http://{}.", own.to_lowercase())] {
            assert!(problems(&url).is_empty(), "this PC's own name: {:?}", problems(&url));
        }
        assert_eq!(problems(&format!("http://{}2", own)).len(), 1);
    }
    for url in [
        "http://192.168.1.5:8080",
        "http://nas.lan",
        "http://127.0.0.1.example.com:8080",
        "http://localhost@nas.lan/",
        "http://[fd00::1]:8080",
        "http://[::ffff:192.168.1.5]:8080",
        "http://0.0.0.0:8080",
        "Http://user:secret@nas.lan:8080",
    ] {
        let p = problems(url);
        assert_eq!(p.len(), 1, "{} {:?}", url, p);
        assert!(p[0].contains("unencrypted") && p[0].contains("https"), "{}", p[0]);
        // The address can still be one of this PC's own.
        assert!(p[0].contains("may be on another device"), "{}", p[0]);
        assert!(!p[0].contains("secret"), "{}", p[0]);
    }
}

#[test]
fn every_flag_wins_over_config_json() {
    let t = TempDir::new("cfg-flags");
    let st = t.state().display().to_string();
    let config = r#"{"qbitUrl": "http://127.0.0.1:1", "qbitUser": "file", "protonLogs": "C:\\file", "adapter": "file", "intervalSec": 100, "recheckSec": 200}"#;
    std::fs::write(t.state().join("config.json"), config).unwrap();
    let read = |s: config::Settings| (s.qbit_url, s.qbit_user, s.proton_logs, s.adapter, s.interval_sec, s.recheck_sec);
    let from_file = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert!(from_file.1.is_empty(), "{:?}", from_file.1);
    assert_eq!(read(from_file.0), ("http://127.0.0.1:1".into(), "file".into(), r"C:\file".into(), "file".into(), 100, 200));
    let mut flags = args(&["--state-dir", &st, "--qbit-url", "http://127.0.0.1:2", "--qbit-user", "flag", "--proton-logs", r"C:\flag"]);
    flags.extend(args(&["--adapter=flag", "--interval-sec", "0", "--recheck-sec=7", "--autostart", "--quit", "--help"]));
    let flags = config::parse_args(&flags).unwrap();
    assert!(flags.autostart && flags.quit && flags.help && !flags.once && !flags.mcp);
    let expected = ("http://127.0.0.1:2".into(), "flag".into(), r"C:\flag".into(), "flag".into(), 1, 7);
    assert_eq!(read(config::resolve(&flags).0), expected);
    for bad in ["-", "--", "/", "", "--interval-sec=-1", "--recheck-sec=1.5"] {
        assert!(config::parse_args(&args(&[bad])).is_err(), "{:?}", bad);
    }
}

#[test]
fn a_config_json_that_cant_be_used_is_reported_and_ai_access_stays_off() {
    let t = TempDir::new("cfg-unusable");
    let s = settings(&t, "http://127.0.0.1:8080");
    let read = || config::resolve(&config::Args { state_dir: Some(t.state().display().to_string()), ..Default::default() });
    let defaults = config::Settings { state_dir: t.state(), ..Default::default() };
    for (text, problem) in [
        (r#"[{"mcp": true}]"#, "should hold one { ... } object"),
        (r#"{"mcp": true"#, "is not valid JSON"),
        (r#"{"mcp": true} {}"#, "is not valid JSON"),
    ] {
        std::fs::write(s.config_path(), text).unwrap();
        let (read, problems) = read();
        assert_eq!(read, defaults, "{}", text);
        assert!(problems.len() == 1 && problems[0].contains(problem), "{:?}", problems);
        assert!(!config::mcp_on(&s));
    }
    // One wrong value keeps its default and leaves the others alone.
    let wrong = r#"{"mcp": 1, "qbitUser": 5, "adapter": null, "notifications": "no", "intervalSec": -3, "downloadFolders": ["E:\\A", 5], "recheckSec": 90}"#;
    std::fs::write(s.config_path(), wrong).unwrap();
    let (some, problems) = read();
    assert_eq!(some, config::Settings { recheck_sec: 90, ..defaults.clone() });
    assert_eq!(problems.len(), 6, "{:?}", problems);
    // An empty file is not a mistake.
    std::fs::write(s.config_path(), "\u{feff} \r\n").unwrap();
    assert_eq!(read(), (defaults.clone(), vec![]));
    config::set_key(&s, "mcp", serde_json::json!(true)).unwrap();
    assert!(config::mcp_on(&s));

    // Something that is there but can't be read is neither missing nor replaced.
    std::fs::remove_file(s.config_path()).unwrap();
    std::fs::create_dir(s.config_path()).unwrap();
    let (none, problems) = read();
    assert_eq!(none, defaults);
    assert!(problems.len() == 1 && problems[0].contains("can't read"), "{:?}", problems);
    assert!(config::set_key(&s, "mcp", serde_json::json!(true)).unwrap_err().contains("can't read"));
    assert!(config::toggle_mcp(&s).is_err() && !config::mcp_on(&s));
    assert!(config::write_default_config(&s).is_err());
    assert!(!t.state().join("config.json.tmp").exists(), "no half-finished file is left");
}

#[test]
fn default_config_reads_back_the_same() {
    let t = TempDir::new("cfg2");
    let mut s = settings(&t, "http://127.0.0.1:8080");
    s.adapter = "ProtonVPN".into();
    s.download_folders = vec![r"E:\Movies".into()];
    config::write_default_config(&s).unwrap();
    let st = t.state().display().to_string();
    let (back, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert!(problems.is_empty(), "{:?}", problems);
    assert_eq!(back, s);
}

#[test]
fn download_folders_are_read_and_bad_ones_skipped() {
    let t = TempDir::new("cfg-folders");
    std::fs::write(t.state().join("config.json"), r#"{"downloadFolders": ["E:\\Movies", "Movies", "e:/tv"]}"#).unwrap();
    let st = t.state().display().to_string();
    let (s, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert_eq!(s.download_folders, [r"E:\Movies", "e:/tv"]);
    assert_eq!(problems.len(), 1, "{:?}", problems);
    assert!(
        problems[0].contains("\"Movies\"") && problems[0].contains("downloadFolders") && problems[0].contains("skipped"),
        "{}",
        problems[0]
    );
}

#[test]
fn download_folders_must_be_a_list() {
    let t = TempDir::new("cfg-folders-list");
    std::fs::write(t.state().join("config.json"), r#"{"downloadFolders": "E:\\Movies"}"#).unwrap();
    let st = t.state().display().to_string();
    let (s, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert!(s.download_folders.is_empty());
    assert_eq!(problems.len(), 1, "{:?}", problems);
    assert!(problems[0].contains("downloadFolders"), "{}", problems[0]);
}

#[test]
fn toggling_ai_access_reads_the_file_not_the_snapshot() {
    let t = TempDir::new("toggle-mcp");
    let s = settings(&t, "http://127.0.0.1:8080");
    assert!(!config::mcp_on(&s));
    // The tray's snapshot (s.mcp) can lag the file; each click flips what the file says.
    assert_eq!(config::toggle_mcp(&s), Ok(true));
    assert!(config::mcp_on(&s));
    assert_eq!(config::toggle_mcp(&s), Ok(false), "a second click turns it off again");
    assert!(!config::mcp_on(&s));
    std::fs::write(s.config_path(), "{ not json").unwrap();
    assert!(config::toggle_mcp(&s).is_err(), "a broken config.json is left alone");
    assert!(!config::mcp_on(&s), "and reads as off");
}

#[test]
fn parses_the_mcp_flag() {
    for flag in ["--mcp", "-Mcp"] {
        assert!(config::parse_args(&[flag.to_string()]).unwrap().mcp, "{}", flag);
    }
    assert!(!config::parse_args(&[]).unwrap().mcp);
}

#[test]
fn iface_name_names_any_and_unknown_ids() {
    let list = [crate::qbit::Iface { name: "ProTUN".into(), value: "iftype53_32769".into() }];
    assert_eq!(crate::qbit::iface_name(&list, "iftype53_32769"), "ProTUN");
    assert_eq!(crate::qbit::iface_name(&list, ""), "Any interface");
    assert_eq!(crate::qbit::iface_name(&list, "iftype53_40000"), "iftype53_40000");
}

#[test]
fn mcp_setting_defaults_off_and_is_read() {
    let t = TempDir::new("cfg-mcp");
    let args = config::Args { state_dir: Some(t.state().display().to_string()), ..Default::default() };
    assert!(!config::resolve(&args).0.mcp, "no config.json");
    std::fs::write(t.state().join("config.json"), r#"{"mcp": true}"#).unwrap();
    assert!(config::resolve(&args).0.mcp);
    std::fs::write(t.state().join("config.json"), r#"{"mcp": "yes"}"#).unwrap();
    let (s, problems) = config::resolve(&args);
    assert!(!s.mcp);
    assert!(problems.iter().any(|p| p.contains("\"mcp\" should be true or false")), "{:?}", problems);
}

#[test]
fn set_key_keeps_other_settings() {
    let t = TempDir::new("setkey");
    let s = settings(&t, "http://127.0.0.1:8080");
    std::fs::write(s.config_path(), "\u{feff}{\"qbitUrl\":\"http://127.0.0.1:9090\",\"bogus\":1}").unwrap();
    config::set_key(&s, "adapter", serde_json::json!("ProTUN")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(s.config_path()).unwrap()).unwrap();
    assert_eq!(v["qbitUrl"], "http://127.0.0.1:9090");
    assert_eq!(v["bogus"], 1, "unknown keys are kept");
    let st = t.state().display().to_string();
    let (back, _) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert_eq!(back.adapter, "ProTUN");
    assert_eq!(back.qbit_url, "http://127.0.0.1:9090");
}

#[test]
fn set_key_creates_config_json() {
    let t = TempDir::new("setkey-new");
    let s = settings(&t, "http://127.0.0.1:8080");
    config::set_key(&s, "adapter", serde_json::json!("")).unwrap();
    let st = t.state().display().to_string();
    let (back, problems) = config::resolve(&config::parse_args(&args(&["--state-dir", &st])).unwrap());
    assert!(problems.is_empty(), "{:?}", problems);
    assert_eq!(back.adapter, "");
}

#[test]
fn set_key_leaves_invalid_json_alone() {
    let t = TempDir::new("setkey-bad");
    let s = settings(&t, "http://127.0.0.1:8080");
    std::fs::write(s.config_path(), "{ not json").unwrap();
    assert!(config::set_key(&s, "adapter", serde_json::json!("ProTUN")).is_err());
    assert_eq!(std::fs::read_to_string(s.config_path()).unwrap(), "{ not json");
    std::fs::write(s.config_path(), "[1, 2]").unwrap();
    assert!(config::set_key(&s, "adapter", serde_json::json!("ProTUN")).is_err(), "not an object");
    assert_eq!(std::fs::read_to_string(s.config_path()).unwrap(), "[1, 2]");
}

#[test]
fn set_key_never_shows_a_half_written_config_json() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let t = TempDir::new("setkey-whole");
    let s = settings(&t, "http://127.0.0.1:8080");
    config::set_key(&s, "qbitUrl", serde_json::json!("http://127.0.0.1:9090")).unwrap();
    // The tray's worker reads config.json whenever it changes; it must always find all of it.
    let stop = Arc::new(AtomicBool::new(false));
    let (path, done) = (s.config_path(), Arc::clone(&stop));
    let reader = std::thread::spawn(move || {
        let mut partial = 0;
        while !done.load(Ordering::SeqCst) {
            if let Ok(b) = std::fs::read(&path) {
                let whole = serde_json::from_slice::<serde_json::Value>(&b).map(|v| v.get("qbitUrl").is_some()).unwrap_or(false);
                partial += u32::from(!whole);
            }
        }
        partial
    });
    let long = "x".repeat(64 * 1024);
    for i in 0..200 {
        config::set_key(&s, "adapter", serde_json::json!(format!("{}{}", long, i))).unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    assert_eq!(reader.join().unwrap(), 0, "reads that found config.json part-written");
    assert!(!t.state().join("config.json.tmp").exists());
}

#[test]
fn legacy_password_is_copied_once() {
    let t = TempDir::new("legacy");
    let s = settings(&t, "http://x");
    let mut l = Logger::new(s.sync_log(), false);
    // move_legacy_state reads LOCALAPPDATA; point a copy of its logic at the temp folder.
    let old = t.path().join("proton-qbit-port-sync");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("qbit-pass.txt"), "legacy").unwrap();
    let _g = ENV.lock().unwrap();
    let saved = std::env::var_os("LOCALAPPDATA");
    std::env::set_var("LOCALAPPDATA", t.path());
    crate::sync::move_legacy_state(&s, &mut l);
    crate::sync::move_legacy_state(&s, &mut l);
    match saved {
        Some(v) => std::env::set_var("LOCALAPPDATA", v),
        None => std::env::remove_var("LOCALAPPDATA"),
    }
    assert_eq!(std::fs::read_to_string(s.pass_file()).unwrap(), "legacy");
    assert_eq!(log_lines(&s).len(), 1);
}

static ENV: Mutex<()> = Mutex::new(());

#[cfg(windows)]
#[test]
fn adapters_skip_loopback_and_agree_with_adapter_up() {
    let list = crate::platform::adapters();
    assert!(!list.is_empty());
    for a in &list {
        assert!(!a.name.to_lowercase().contains("loopback"), "{:?}", a);
        assert_eq!(crate::platform::adapter_up(&a.name), a.up, "{:?}", a);
    }
}

#[cfg(windows)]
#[test]
fn all_tray_states_have_distinct_icons_at_every_size() {
    let icons: [&[u8]; 3] =
        [include_bytes!("../assets/app.ico"), include_bytes!("../assets/waiting.ico"), include_bytes!("../assets/attention.ico")];
    let frames = icons.map(|ico| {
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 9, 0]);
        let mut entries = std::collections::BTreeMap::new();
        for e in ico[6..].as_chunks::<16>().0.iter().take(9) {
            assert_eq!(e[0], e[1]);
            let length = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
            let start = u32::from_le_bytes(e[12..16].try_into().unwrap()) as usize;
            entries.insert(e[0], &ico[start..start + length]);
        }
        entries
    });
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 0] {
        let [ok, wait, fault] = frames.each_ref().map(|f| f[&size]);
        assert!(ok != wait && wait != fault && fault != ok);
    }
}
