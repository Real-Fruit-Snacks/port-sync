//! One sync cycle, as 2.x's `Sync-Port` did it: VPN up, forwarded port known, then make
//! qBittorrent listen on it. The tray runs a cycle every `interval_sec`; `--once` runs one.

use crate::config::Settings;
use crate::log::Logger;
use crate::{platform, proton, qbit};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// The pauses before a refused login is tried again by itself. qBittorrent bans an address at
/// its 5th failed login, and only a good login, a restart or the end of the ban clears that
/// count. So after these there are no more tries until the user changes something or asks.
const RETRY_PAUSES: [Duration; 2] = [Duration::from_secs(120), Duration::from_secs(600)];
/// While the address is banned a try isn't counted, so these go on until the ban ends.
const BAN_RETRY: Duration = Duration::from_secs(1800);

/// How the message about a refused login starts.
pub const LOGIN_REJECTED: &str = "Web UI login rejected";
pub const BANNED: &str = "Web UI login rejected (address banned), next try within 30 min. qBittorrent blocks this PC for a while after too many failed logins. Check qbitUser and the password, then quit and reopen qBittorrent and click Sync now.";
pub const NOT_REACHABLE: &str = "qBittorrent Web UI not reachable (not running?) - will retry";
/// How the message starts when qbitUrl isn't the Web UI's address.
#[cfg_attr(not(windows), allow(dead_code))] // the status window
pub const BAD_ADDRESS: &str = "qbitUrl ";
/// How the message starts when an https Web UI can't be trusted or doesn't speak TLS.
pub const TLS_FAILED: &str = "Web UI secure connection failed";
pub const NO_PORT: &str = "no forwarded port in the Proton VPN log yet - waiting";
/// How the message starts when qBittorrent doesn't take the VPN adapter.
pub const IFACE_FAILED: &str = "failed to set network interface";

/// What a refused login is waiting for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait {
    /// The next try by itself.
    Until(SystemTime),
    /// The end of qBittorrent's ban, looked for every 30 minutes.
    Ban,
    /// The user: another try by itself could bring the ban.
    User,
}

/// The logins refused since the last good one, shared through the state folder by the tray,
/// `--once` and every `--mcp` process: qBittorrent counts them per address, whoever made them.
/// `login-refused.txt` has a line for each, with the stamp of the login that was refused, after
/// "banned " when the address was. The file's time is the last refusal's.
#[derive(Default)]
pub struct Refusals {
    /// The same, when the file can't be written.
    unsaved: Option<(String, SystemTime)>,
}

fn refused_file(s: &Settings) -> PathBuf {
    s.state_dir.join("login-refused.txt")
}

/// Changes with the address, the user name and the password file. Hashed, so the file doesn't
/// repeat any of them.
fn login_stamp(s: &Settings) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (&s.qbit_url, &s.qbit_user, crate::config::modified(&s.pass_file())).hash(&mut h);
    format!("{:016x}", h.finish())
}

impl Refusals {
    fn read(&self, s: &Settings) -> (String, Option<SystemTime>) {
        if let Some((text, at)) = &self.unsaved {
            return (text.clone(), Some(*at));
        }
        let file = refused_file(s);
        (std::fs::read_to_string(&file).unwrap_or_default(), crate::config::modified(&file))
    }

    /// Why this login shouldn't be tried now, or None when it may be: nothing was refused, it
    /// isn't the login that was, or its pause is over.
    pub fn wait(&self, s: &Settings) -> Option<Wait> {
        let (text, at) = self.read(s);
        let stamp = login_stamp(s);
        if !text.lines().any(|l| l.trim_start_matches("banned ") == stamp) {
            return None;
        }
        let failed = text.lines().filter(|l| !l.starts_with("banned ")).count();
        let pause = match failed {
            0 => BAN_RETRY,
            n => match RETRY_PAUSES.get(n - 1) {
                Some(pause) => *pause,
                None => return Some(Wait::User),
            },
        };
        let at = at.filter(|at| at.elapsed().is_ok_and(|age| age < pause))?;
        Some(if failed == 0 { Wait::Ban } else { Wait::Until(at + pause) })
    }

    /// qBittorrent refused the login. Gives what the next try waits for.
    pub fn note(&mut self, s: &Settings, banned: bool) -> Wait {
        let (text, _) = self.read(s);
        let stamp = login_stamp(s);
        let text = if banned {
            // The end of a ban clears qBittorrent's count, so only the bans stay.
            let line = format!("banned {stamp}");
            let bans = text.lines().filter(|l| l.starts_with("banned ") && *l != line);
            bans.chain([line.as_str()]).map(|l| format!("{l}\n")).collect()
        } else {
            format!("{text}{stamp}\n")
        };
        let file = refused_file(s);
        let saved = if banned || self.unsaved.is_some() {
            std::fs::write(&file, &text)
        } else {
            // Appended, so two processes refused at the same moment both count.
            let open = std::fs::OpenOptions::new().create(true).append(true).open(&file);
            open.and_then(|mut f| f.write_all(format!("{stamp}\n").as_bytes()))
        };
        self.unsaved = saved.err().map(|_| (text, SystemTime::now()));
        self.wait(s).unwrap_or(Wait::Until(SystemTime::now()))
    }

    /// A good login: qBittorrent starts counting from none again.
    pub fn clear(&mut self, s: &Settings) {
        self.unsaved = None;
        let file = refused_file(s);
        if file.is_file() {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// The message about a refused login: what it waits for, then what the user can do.
fn rejected(wait: Wait) -> String {
    match wait {
        Wait::Until(at) => format!(
            "{LOGIN_REJECTED} (wrong user name or password), next try at {}. Check qbitUser and the password, then click Sync now to try at once.",
            crate::clock::minute(at)
        ),
        Wait::Ban => BANNED.into(),
        Wait::User => format!(
            "{LOGIN_REJECTED} (wrong user name or password), waiting for Sync now. Port Sync stopped trying by itself, so that qBittorrent doesn't ban this PC. Check qbitUser and the password, then click Sync now."
        ),
    }
}

/// qBittorrent was bound to another adapter, and this cycle moved it back.
#[derive(Clone, Debug, PartialEq)]
pub struct Rebound {
    /// The adapter it was on: its name, or qBittorrent's ID when no adapter has that ID now.
    pub from: String,
    /// The VPN adapter, named as qBittorrent lists it.
    pub to: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// qBittorrent listens on Proton's port.
    InSync { port: u32 },
    /// It didn't; port-sync set it.
    Updated { from: i64, to: u32 },
    /// Nothing to do until the VPN, Proton or qBittorrent comes up.
    Waiting(String),
    /// Something the user has to fix (or an error); the message says what.
    Problem(String),
}

impl Outcome {
    pub fn ok(&self) -> bool {
        matches!(self, Outcome::InSync { .. } | Outcome::Updated { .. })
    }
}

pub struct Syncer {
    pub settings: Settings,
    pub log: Logger,
    pub last_port: Option<u32>,
    pub last_check: Option<Instant>,
    refusals: Refusals,
    /// Try the login even if a refused one is waiting: the user asked, or changed it. Kept
    /// until qBittorrent answers a login.
    try_login: bool,
    /// What the last cycle saw, for the tray.
    pub proton_port: Option<u32>,
    pub qbit_port: Option<i64>,
    /// Set in the cycle that moved qBittorrent back to the VPN adapter.
    pub rebound: Option<Rebound>,
    /// Is the named adapter up? The tests stand in for Windows here.
    pub adapter_up: fn(&str) -> bool,
    /// How long this PC has been running. The tests stand in for it too.
    pub uptime: fn() -> Duration,
    /// The adapter just picked in the status window: bind qBittorrent to it even from "Any
    /// interface", which is otherwise left alone. Kept until qBittorrent is on it, so a failed
    /// check tries again; dropped when the adapter in use is no longer the one picked.
    pub pick: Option<String>,
    /// The last network interface message logged, so a repeating one is logged once. It can't
    /// share `log.last_note`: the port check clears that whenever the port is right.
    iface_note: String,
}

impl Syncer {
    pub fn new(settings: Settings, echo: bool) -> Self {
        let log = Logger::new(settings.sync_log(), echo);
        Syncer {
            settings,
            log,
            last_port: None,
            last_check: None,
            refusals: Refusals::default(),
            try_login: false,
            proton_port: None,
            qbit_port: None,
            rebound: None,
            adapter_up: platform::adapter_up,
            uptime: platform::uptime,
            pick: None,
            iface_note: String::new(),
        }
    }

    /// New settings from config.json: keep the state, re-read qBittorrent at the next cycle.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
    pub fn reconfigure(&mut self, settings: Settings) {
        self.log.path = settings.sync_log();
        let old = &self.settings;
        self.try_login |= (&settings.qbit_url, &settings.qbit_user) != (&old.qbit_url, &old.qbit_user);
        self.settings = settings;
        self.last_check = None;
    }

    /// The adapter was picked in the status window and config.json, reloaded, says so: log it,
    /// and bind qBittorrent to it at the next check, even from "Any interface". A `--adapter`
    /// the tray was started with still wins over config.json, so then the pick changes nothing.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
    pub fn picked(&mut self, adapter: &str) {
        self.pick = None;
        if !adapter.eq_ignore_ascii_case(&self.settings.adapter) {
            let saved = if adapter.is_empty() { "adapter cleared".to_string() } else { format!("adapter set to {}", adapter) };
            let used = if self.settings.adapter.is_empty() { "\"\"" } else { &self.settings.adapter };
            self.log.line(&format!("{} in config.json, but the tray was started with --adapter {}, which still applies", saved, used));
        } else if adapter.is_empty() {
            self.log.line("adapter cleared: no VPN wait, no binding check");
        } else {
            self.log.line(&format!("adapter set to {}", adapter));
            self.pick = Some(adapter.to_string());
        }
        self.force_check();
    }

    /// At the tray's start. Started by hand, it tries the login whatever was refused before. At
    /// sign-in a refused login goes on waiting, unless the PC has started since: a qBittorrent
    /// on this PC has too then, and lost its count.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
    pub fn started(&mut self, by_hand: bool) {
        let refused = crate::config::modified(&refused_file(&self.settings)).and_then(|t| t.elapsed().ok());
        if by_hand {
            self.try_login = true;
        } else if refused.is_some_and(|age| age > (self.uptime)()) && crate::config::on_this_pc(&self.settings.qbit_url) {
            self.refusals.clear(&self.settings);
        }
    }

    /// The user asked for a sync: ask qBittorrent at once, even if a refused login is waiting.
    pub fn sync_now(&mut self) {
        self.try_login = true;
        self.force_check();
    }

    /// Make the next cycle ask qBittorrent even if Proton's port hasn't changed.
    pub fn force_check(&mut self) {
        self.last_check = None;
    }

    /// One cycle. Errors become a logged `error: ...` line, as 2.x's loop did.
    pub fn cycle(&mut self) -> Outcome {
        self.rebound = None;
        match self.sync_port() {
            Ok(o) => o,
            Err(e) => {
                let m = format!("error: {}", e);
                self.log.note(&m);
                Outcome::Problem(m)
            }
        }
    }

    fn sync_port(&mut self) -> Result<Outcome, String> {
        if !(self.adapter_up)(&self.settings.adapter) {
            let m = format!("VPN adapter '{}' is not up - waiting", self.settings.adapter);
            self.log.note(&m);
            self.proton_port = None;
            return Ok(Outcome::Waiting(m));
        }
        let Some(port) = proton::forwarded_port(&self.settings.proton_logs) else {
            self.log.note(NO_PORT);
            self.proton_port = None;
            return Ok(Outcome::Waiting(NO_PORT.into()));
        };
        self.proton_port = Some(port);

        let due = self.last_check.map(|t| t.elapsed() >= Duration::from_secs(self.settings.recheck_sec)).unwrap_or(true);
        if self.last_port == Some(port) && !due {
            return Ok(Outcome::InSync { port });
        }

        if let Some(wait) = self.refusals.wait(&self.settings).filter(|_| !self.try_login) {
            let m = rejected(wait);
            self.log.note(&m);
            return Ok(Outcome::Problem(m));
        }

        let password = match platform::read_password(&self.settings.pass_file()) {
            Ok(p) => p,
            Err(m) => {
                self.log.note(&m);
                return Ok(Outcome::Problem(m));
            }
        };
        let session = match qbit::login(&self.settings.qbit_url, &self.settings.qbit_user, &password, qbit::ANSWER_LIMIT) {
            Ok(s) => s,
            Err(e @ (qbit::LoginError::Rejected | qbit::LoginError::Banned)) => {
                self.try_login = false;
                let m = rejected(self.refusals.note(&self.settings, matches!(e, qbit::LoginError::Banned)));
                self.log.line(&m);
                self.log.last_note = m.clone();
                return Ok(Outcome::Problem(m));
            }
            Err(qbit::LoginError::Unreachable) => {
                self.log.note(NOT_REACHABLE);
                self.qbit_port = None;
                return Ok(Outcome::Waiting(NOT_REACHABLE.into()));
            }
            Err(qbit::LoginError::Address(m)) => {
                self.log.note(&m);
                self.qbit_port = None;
                return Ok(Outcome::Problem(m));
            }
            Err(qbit::LoginError::Tls(reason)) => {
                let m = format!("{}: {}. Check qbitUrl and the Web UI's certificate - will retry", TLS_FAILED, reason);
                self.log.note(&m);
                self.qbit_port = None;
                return Ok(Outcome::Problem(m));
            }
        };
        self.try_login = false;
        self.refusals.clear(&self.settings);
        let mut result = self.set_if_needed(&session, port);
        if matches!(&result, Ok(o) if o.ok()) {
            if let Err(m) = self.keep_on_adapter(&session) {
                // Look again at the next cycle rather than after recheck_sec.
                self.last_check = None;
                result = Ok(Outcome::Problem(m));
            }
        }
        session.logout();
        result
    }

    /// Windows numbers tunnel adapters in the order they come up, and qBittorrent saves the
    /// number. When another tunnel comes up first it takes the number, and qBittorrent follows
    /// it there. Put qBittorrent back on `settings.adapter`. "Any interface", an empty `adapter`
    /// or a check that can't be made change nothing; Err is the message when qBittorrent
    /// doesn't take the adapter.
    fn keep_on_adapter(&mut self, session: &qbit::Session) -> Result<(), String> {
        // A pick counts only while the adapter in use is the one picked.
        if self.pick.as_ref().is_some_and(|p| !p.eq_ignore_ascii_case(&self.settings.adapter)) {
            self.pick = None;
        }
        if self.settings.adapter.is_empty() {
            return Ok(());
        }
        let current = match session.bound_interface() {
            Ok(c) => c,
            Err(e) => {
                self.note_iface(&format!("binding not checked: {}", e));
                return Ok(());
            }
        };
        if current.is_empty() && self.pick.is_none() {
            self.iface_note.clear();
            return Ok(());
        }
        let list = match session.interfaces() {
            Ok(l) => l,
            Err(e) => {
                self.note_iface(&format!("binding not checked: {}", e));
                return Ok(());
            }
        };
        let want = self.settings.adapter.to_lowercase();
        let Some(target) = list.iter().find(|i| i.name.to_lowercase() == want) else {
            let m = format!("adapter '{}' is not in qBittorrent's interface list - binding not checked", self.settings.adapter);
            self.note_iface(&m);
            return Ok(());
        };
        if target.value == current {
            self.iface_note.clear();
            self.pick = None;
            return Ok(());
        }
        let name_of = |id: &str| qbit::iface_name(&list, id);
        let from = name_of(&current);
        let failed = match session.set_interface(&target.value).and_then(|_| session.bound_interface()) {
            Ok(after) if after == target.value => {
                self.log.line(&format!("network interface fixed: {} -> {}", from, target.name));
                self.iface_note.clear();
                self.pick = None;
                self.rebound = Some(Rebound { from, to: target.name.clone() });
                return Ok(());
            }
            Ok(after) => format!("{} (qBittorrent still bound to {})", IFACE_FAILED, name_of(&after)),
            Err(e) => format!("{} ({})", IFACE_FAILED, e),
        };
        self.note_iface(&failed);
        Err(failed)
    }

    fn note_iface(&mut self, message: &str) {
        if message != self.iface_note {
            self.log.line(message);
            self.iface_note = message.to_string();
        }
    }

    fn set_if_needed(&mut self, session: &qbit::Session, port: u32) -> Result<Outcome, String> {
        let current = session.listen_port()?;
        self.last_check = Some(Instant::now());
        self.qbit_port = Some(current);
        if current == port as i64 {
            if self.last_port != Some(port) {
                self.log.line(&format!("listening port already correct: {}", port));
            }
            self.last_port = Some(port);
            self.log.last_note.clear();
            return Ok(Outcome::InSync { port });
        }
        session.set_port(port)?;
        let after = session.listen_port()?;
        self.qbit_port = Some(after);
        if after == port as i64 {
            self.log.line(&format!("listening port updated: {} -> {}", current, port));
            self.last_port = Some(port);
            self.log.last_note.clear();
            return Ok(Outcome::Updated { from: current, to: port });
        }
        let m = format!("failed to set port (qBittorrent still reports {})", after);
        self.log.line(&m);
        Ok(Outcome::Problem(m))
    }
}

/// Settle into the 2.x state folder name. 1.x kept its files in
/// %LOCALAPPDATA%\proton-qbit-port-sync.
pub fn move_legacy_state(s: &Settings, log: &mut Logger) {
    let Some(base) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) else { return };
    let old = std::path::PathBuf::from(base).join("proton-qbit-port-sync");
    let old_pass = old.join("qbit-pass.txt");
    let pass = s.pass_file();
    if old_pass.exists() && !pass.exists() && std::fs::copy(&old_pass, &pass).is_ok() {
        log.line(&format!("copied the 1.x password file from {}", old.display()));
    }
}
