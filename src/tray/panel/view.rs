//! A short, stable summary for the window and for screen readers. Paths and
//! connection errors stay in the log, where there is room for the full message.

use super::{sync, Look, Outcome, Status};

#[derive(Clone)]
pub(super) struct Summary {
    pub state: Look,
    pub title: &'static str,
    pub hint: String,
    /// A complete alternative when the full message cannot fit the panel.
    pub compact_hint: Option<&'static str>,
    pub cycle: String,
    spoken_cycle: String,
    pub vpn: String,
    pub client: String,
    pub caption: &'static str,
}

impl Summary {
    pub fn new(s: &Status) -> Self {
        let state = super::super::look(&s.outcome);
        let mut compact_hint = None;
        let (title, hint) = match &s.outcome {
            None => ("Starting", "Reading the VPN and checking for a forwarded port.".into()),
            Some(o) if o.ok() && s.rebound.is_some() => {
                let r = s.rebound.as_ref().expect("checked above");
                compact_hint = Some("qBittorrent is back on the VPN adapter. See the log for both names.");
                ("Adapter fixed", format!("qBittorrent was bound to {}. It now uses {}.", r.from, r.to))
            }
            Some(Outcome::Updated { from, .. }) => {
                ("Port updated", format!("qBittorrent switched from port {from} to the forwarded port."))
            }
            Some(Outcome::InSync { .. }) => ("In sync", "The listening port matches the port Proton VPN forwards.".into()),
            Some(Outcome::Waiting(m)) if m == sync::NOT_REACHABLE => {
                ("Web UI offline", "Open qBittorrent and check that its Web UI is enabled.".into())
            }
            Some(Outcome::Waiting(m)) if m == sync::NO_PORT => {
                ("Waiting for a port", "Check port forwarding in Proton VPN and connect to a P2P server.".into())
            }
            Some(Outcome::Waiting(_)) => ("Waiting for VPN", "Connect Proton VPN. Port Sync will check again automatically.".into()),
            Some(Outcome::Problem(m)) if m == sync::BANNED => {
                ("Address banned", "Too many failed logins. Reopen qBittorrent, then click Sync now.".into())
            }
            Some(Outcome::Problem(m)) if m.starts_with(sync::LOGIN_REJECTED) => {
                let next = m.split_once(", next try at ").and_then(|(_, rest)| rest.get(..5));
                let hint = match next {
                    Some(at) => format!("Check the user name and password. Next try at {at}, or click Sync now."),
                    None => "Check the user name and password, then click Sync now to try again.".into(),
                };
                ("Login rejected", hint)
            }
            Some(Outcome::Problem(m)) if m.starts_with(sync::BAD_ADDRESS) => {
                ("Check the address", "Correct qbitUrl under Edit settings. The log gives the reason.".into())
            }
            Some(Outcome::Problem(m)) if m.starts_with(sync::TLS_FAILED) => {
                ("HTTPS problem", "Check the Web UI address and its certificate. The log gives the reason.".into())
            }
            Some(Outcome::Problem(m)) if m.starts_with(sync::IFACE_FAILED) => {
                compact_hint = Some("In qBittorrent, set Network interface to your VPN adapter.");
                ("Needs attention", "Choose the VPN adapter in qBittorrent under Options, Advanced, Network interface.".into())
            }
            Some(Outcome::Problem(m)) if m.starts_with("password file missing") || m.starts_with("can't decrypt") => {
                ("Password needed", "Run setup with your Windows account to save the Web UI password.".into())
            }
            Some(Outcome::Problem(_)) => ("Needs attention", "Open the log for details, then check your Web UI settings.".into()),
        };
        let (cycle, spoken_cycle) = if s.checked.is_empty() {
            ("First check in progress".into(), "First check in progress".into())
        } else {
            let secs = s.settings.interval_sec;
            let interval = if secs == 1 { "second" } else { "seconds" };
            (format!("Last cycle {}   /   Every {secs} s", s.checked), format!("Last cycle {}. Every {secs} {interval}", s.checked))
        };
        let vpn = s.proton.map(|p| p.to_string()).unwrap_or_else(|| "—".into());
        let client = s.qbit.map(|p| p.to_string()).unwrap_or_else(|| "—".into());
        let caption = if s.qbit.is_none() {
            "No reading"
        } else if state == Look::InSync {
            "Listening port"
        } else {
            "Last known port"
        };
        Self { state, title, hint, compact_hint, cycle, spoken_cycle, vpn, client, caption }
    }
    pub fn spoken(&self) -> String {
        let port = if self.vpn == "—" { "unknown" } else { &self.vpn };
        let client = if self.client == "—" {
            "listening port unknown".to_string()
        } else {
            format!("{} {}", self.caption.to_lowercase(), self.client)
        };
        format!("{}. {} Proton VPN, forwarded port {port}. qBittorrent, {client}. {}.", self.title, self.hint, self.spoken_cycle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::Rebound;
    fn sample(o: Outcome) -> Summary {
        Summary::new(&Status {
            outcome: Some(o),
            checked: "13:45:21".into(),
            proton: None,
            qbit: Some(46001),
            rebound: None,
            settings: Default::default(),
        })
    }
    #[test]
    fn missing_readings_are_announced_once_per_port() {
        let waiting = Summary::new(&Status {
            outcome: Some(Outcome::Waiting(sync::NO_PORT.into())),
            checked: "13:45:21".into(),
            proton: None,
            qbit: None,
            rebound: None,
            settings: Default::default(),
        });
        let report = waiting.spoken();
        assert!(report.contains("Proton VPN, forwarded port unknown. qBittorrent, listening port unknown."));
        assert!(report.ends_with("Last cycle 13:45:21. Every 15 seconds."));
        assert!(sample(Outcome::Waiting(sync::NO_PORT.into())).spoken().contains("last known port 46001"));
    }
    #[test]
    fn disconnected_ports_are_explicitly_historical() {
        for message in ["adapter unavailable", sync::NO_PORT, sync::NOT_REACHABLE] {
            let view = sample(Outcome::Waiting(message.into()));
            assert_eq!(view.state, Look::Waiting);
            assert!(view.spoken().contains("forwarded port unknown"));
            assert_eq!(view.caption, "Last known port");
        }
    }
    #[test]
    fn no_raw_errors_in_the_summary() {
        for message in [sync::LOGIN_REJECTED, "password file missing: example", "can't decrypt example", "other example"] {
            let view = sample(Outcome::Problem(message.into()));
            assert_eq!(view.state, Look::Problem);
            assert!(!view.spoken().contains(message));
        }
        let fresh = sample(Outcome::Updated { from: 46000, to: 46001 });
        assert_eq!(fresh.caption, "Listening port");
        assert!(fresh.spoken().contains("46000"));
    }
    #[test]
    fn a_refused_login_says_what_it_waits_for_and_what_to_do() {
        let next = sample(Outcome::Problem(format!("{} (wrong), next try at 14:32. Check it.", sync::LOGIN_REJECTED)));
        assert_eq!((next.state, next.title), (Look::Problem, "Login rejected"));
        assert!(next.hint.contains("14:32") && next.hint.contains("Sync now"), "{}", next.hint);
        let stopped = sample(Outcome::Problem(format!("{} (wrong), waiting for Sync now. Check it.", sync::LOGIN_REJECTED)));
        assert!(stopped.hint.contains("password, then click Sync now"), "{}", stopped.hint);
        let banned = sample(Outcome::Problem(sync::BANNED.into()));
        assert!(banned.title.contains("banned") && banned.hint.contains("Reopen qBittorrent"), "{}", banned.hint);
    }
    #[test]
    fn an_https_problem_is_named() {
        let view = sample(Outcome::Problem(format!("{}: untrusted", sync::TLS_FAILED)));
        assert_eq!((view.state, view.title), (Look::Problem, "HTTPS problem"));
        assert!(view.hint.contains("certificate"), "{}", view.hint);
        let view = sample(Outcome::Problem("qbitUrl is not a valid address. Write it".into()));
        assert_eq!((view.state, view.title), (Look::Problem, "Check the address"));
        assert!(view.hint.contains("qbitUrl"), "{}", view.hint);
    }
    #[test]
    fn an_adapter_fix_is_named() {
        let view = Summary::new(&Status {
            outcome: Some(Outcome::InSync { port: 46710 }),
            checked: "14:32:12".into(),
            proton: Some(46710),
            qbit: Some(46710),
            rebound: Some(Rebound { from: "wt0".into(), to: "ProTUN".into() }),
            settings: Default::default(),
        });
        assert_eq!(view.state, Look::InSync);
        assert_eq!(view.title, "Adapter fixed");
        assert_eq!(view.hint, "qBittorrent was bound to wt0. It now uses ProTUN.");
    }
    #[test]
    fn a_refused_adapter_change_says_where_to_fix_it() {
        let view = sample(Outcome::Problem("failed to set network interface (qBittorrent still bound to wt0)".into()));
        assert_eq!(view.state, Look::Problem);
        assert_eq!(view.title, "Needs attention");
        assert!(view.hint.contains("Network interface"), "{}", view.hint);
    }
}
