//! One sync cycle, as 2.x's `Sync-Port` did it: VPN up, forwarded port known, then make
//! qBittorrent listen on it. The tray runs a cycle every `interval_sec`; `--once` runs one.

use crate::config::Settings;
use crate::log::Logger;
use crate::{platform, proton, qbit};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// After a rejected login, try again after 30 minutes even if the password file is
/// unchanged (qBittorrent bans an address after 5 failed logins in a row).
pub const AUTH_RETRY: Duration = Duration::from_secs(1800);

pub const LOGIN_REJECTED: &str = "Web UI login rejected (wrong password, or address banned). Fix the password, fully quit and reopen qBittorrent; next try when the password file changes or in 30 min.";
pub const NOT_REACHABLE: &str = "qBittorrent Web UI not reachable (not running?) - will retry";
/// How the message starts when an https Web UI can't be trusted or doesn't speak TLS.
pub const TLS_FAILED: &str = "Web UI secure connection failed";
pub const NO_PORT: &str = "no forwarded port in the Proton VPN log yet - waiting";
/// How the message starts when qBittorrent doesn't take the VPN adapter.
pub const IFACE_FAILED: &str = "failed to set network interface";

/// A refused login, shared through the state folder by the tray and every `--mcp` process:
/// qBittorrent counts failed logins per address, whoever made them, and bans it after 5.
/// The file holds the password file's time when the login was refused.
fn refused_file(s: &Settings) -> PathBuf {
    s.state_dir.join("login-refused.txt")
}

fn stamp_text(t: Option<SystemTime>) -> String {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string()).unwrap_or_default()
}

/// Refused in the last 30 minutes, with the same password file.
pub fn login_refused_recently(s: &Settings) -> bool {
    let file = refused_file(s);
    let Ok(text) = std::fs::read_to_string(&file) else { return false };
    let recent = crate::config::modified(&file).and_then(|t| t.elapsed().ok()).is_some_and(|age| age < AUTH_RETRY);
    recent && text.trim() == stamp_text(crate::config::modified(&s.pass_file()))
}

pub fn note_login_refused(s: &Settings) {
    let _ = std::fs::write(refused_file(s), stamp_text(crate::config::modified(&s.pass_file())));
}

pub fn clear_login_refused(s: &Settings) {
    let file = refused_file(s);
    if file.exists() {
        let _ = std::fs::remove_file(file);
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
    pub auth_failed_for: Option<SystemTime>,
    pub auth_failed_at: Option<Instant>,
    /// What the last cycle saw, for the tray.
    pub proton_port: Option<u32>,
    pub qbit_port: Option<i64>,
    /// Set in the cycle that moved qBittorrent back to the VPN adapter.
    pub rebound: Option<Rebound>,
    /// Is the named adapter up? The tests stand in for Windows here.
    pub adapter_up: fn(&str) -> bool,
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
            auth_failed_for: None,
            auth_failed_at: None,
            proton_port: None,
            qbit_port: None,
            rebound: None,
            adapter_up: platform::adapter_up,
            pick: None,
            iface_note: String::new(),
        }
    }

    /// New settings from config.json: keep the state, re-read qBittorrent at the next cycle.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
    pub fn reconfigure(&mut self, settings: Settings) {
        self.log.path = settings.sync_log();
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

    /// At the tray's start: a login refused less than 30 minutes ago, with the password file
    /// unchanged, still counts. Another try would bring qBittorrent's ban closer.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
    pub fn resume_refused_login(&mut self) {
        if !login_refused_recently(&self.settings) {
            return;
        }
        let age = crate::config::modified(&refused_file(&self.settings)).and_then(|t| t.elapsed().ok()).unwrap_or_default();
        // None when the PC started after the refusal: qBittorrent has restarted too, and with
        // it its count, so try again.
        self.auth_failed_at = Instant::now().checked_sub(age);
        self.auth_failed_for = crate::config::modified(&self.settings.pass_file());
        if self.auth_failed_at.is_some() {
            let left = (AUTH_RETRY.saturating_sub(age).as_secs() / 60).max(1);
            self.log
                .line(&format!("Web UI login was refused before the restart; next try when the password file changes or in {} min", left));
        }
    }

    /// Make the next cycle ask qBittorrent even if Proton's port hasn't changed.
    #[cfg_attr(not(windows), allow(dead_code))] // the tray only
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

        // After a rejected login, wait for the password file to change or 30 minutes to pass.
        let pass_file = self.settings.pass_file();
        let stamp = crate::config::modified(&pass_file);
        if let (Some(failed_for), Some(at)) = (self.auth_failed_for, self.auth_failed_at) {
            if Some(failed_for) == stamp && at.elapsed() < AUTH_RETRY {
                return Ok(Outcome::Problem(LOGIN_REJECTED.into()));
            }
        }

        let password = match platform::read_password(&pass_file) {
            Ok(p) => p,
            Err(m) => {
                self.log.note(&m);
                return Ok(Outcome::Problem(m));
            }
        };
        let session = match qbit::login(&self.settings.qbit_url, &self.settings.qbit_user, &password) {
            Ok(s) => s,
            Err(qbit::LoginError::Rejected) => {
                self.auth_failed_for = stamp;
                self.auth_failed_at = Some(Instant::now());
                note_login_refused(&self.settings);
                self.log.line(LOGIN_REJECTED);
                return Ok(Outcome::Problem(LOGIN_REJECTED.into()));
            }
            Err(qbit::LoginError::Unreachable) => {
                self.auth_failed_for = None;
                self.log.note(NOT_REACHABLE);
                self.qbit_port = None;
                return Ok(Outcome::Waiting(NOT_REACHABLE.into()));
            }
            Err(qbit::LoginError::Tls(reason)) => {
                let m = format!("{}: {}. Check qbitUrl and the Web UI's certificate - will retry", TLS_FAILED, reason);
                self.log.note(&m);
                self.qbit_port = None;
                return Ok(Outcome::Problem(m));
            }
        };
        self.auth_failed_for = None;
        clear_login_refused(&self.settings);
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
