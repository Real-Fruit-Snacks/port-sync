//! qBittorrent's Web UI API: log in, read and set the listening port and the network
//! interface, log out.

use std::time::Duration;

pub enum LoginError {
    /// qBittorrent answered, and refused: a wrong user name or password. It counts these.
    Rejected,
    /// It refuses this address for now, after too many failed logins. It doesn't count these.
    Banned,
    /// Nothing answered, or a proxy said so: qBittorrent isn't running, or the Web UI is off.
    Unreachable,
    /// qbitUrl isn't the Web UI's address. The text says why.
    Address(String),
    /// Something answered, but not with a secure connection Windows accepts. The text is the
    /// reason.
    #[cfg_attr(not(windows), allow(dead_code))] // https is for Windows only
    Tls(String),
}

/// The reason in a TLS error's text, or None when the network failed instead. native-tls
/// gives no error code, only Windows' message, which ends in "(os error N)": negative for
/// TLS and certificate errors, positive for network ones.
#[cfg_attr(not(windows), allow(dead_code))]
fn tls_reason(text: &str) -> Option<String> {
    let code = text.rsplit_once("(os error ").and_then(|(_, n)| n.trim_end_matches(')').parse::<i32>().ok());
    if code.is_some_and(|c| c > 0) {
        return None;
    }
    Some(match code.unwrap_or(0) as u32 {
        // CERT_E_UNTRUSTEDROOT, CERT_E_CHAINING, SEC_E_UNTRUSTED_ROOT
        0x800B_0109 | 0x800B_010A | 0x8009_0325 => "Windows doesn't trust its certificate".into(),
        // CERT_E_CN_NO_MATCH, SEC_E_WRONG_PRINCIPAL
        0x800B_010F | 0x8009_0322 => "its certificate is for another address".into(),
        // CERT_E_EXPIRED, SEC_E_CERT_EXPIRED
        0x800B_0101 | 0x8009_0328 => "its certificate has expired or isn't valid yet".into(),
        // SEC_E_INVALID_TOKEN
        0x8009_0308 => "it doesn't answer with HTTPS".into(),
        _ => text.trim().to_string(),
    })
}

/// Why the secure connection failed, when that is what failed.
fn tls_failure(e: &ureq::Error) -> Option<String> {
    match e {
        #[cfg(windows)]
        ureq::Error::NativeTls(e) => tls_reason(&e.to_string()),
        _ => None,
    }
}

/// An adapter from qBittorrent's networkInterfaceList: the Windows name and qBittorrent's ID.
pub struct Iface {
    pub name: String,
    pub value: String,
}

/// An adapter ID as a person reads it: the adapter that has the ID now, "Any interface" for
/// none, or the ID itself when no adapter has it.
pub fn iface_name(list: &[Iface], id: &str) -> String {
    match list.iter().find(|i| i.value == id) {
        Some(i) => i.name.clone(),
        None if id.is_empty() => "Any interface".to_string(),
        None => id.to_string(),
    }
}

pub struct Session {
    agent: ureq::Agent,
    base: String,
    cookies: String,
}

/// How long qBittorrent may take to answer.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(20);

fn agent(limit: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(limit))
        .user_agent(concat!("port-sync/", env!("CARGO_PKG_VERSION")))
        // An error status is an answer: a refused login, or a reason in the body.
        .http_status_as_error(false)
        // ureq reads HTTP_PROXY by default. The password goes to the Web UI and nowhere else.
        .proxy(None);
    // SChannel, with the certificates Windows trusts.
    #[cfg(windows)]
    let config = config.tls_config(
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    );
    config.build().new_agent()
}

type Response = ureq::http::Response<ureq::Body>;

fn cookie_pairs(resp: &Response) -> String {
    resp.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|c| c.to_str().ok()?.split(';').next())
        .map(|c| c.trim())
        .filter(|c| c.contains('=') && !c.ends_with('='))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The answer, unless nothing answered or its status is an error.
fn answered(path: &str, r: Result<Response, ureq::Error>) -> Result<Response, String> {
    match r {
        Ok(r) if r.status().as_u16() >= 400 => Err(format!("qBittorrent answered {} to {}", r.status().as_u16(), path)),
        Ok(r) => Ok(r),
        Err(e) => Err(format!("{} failed: {}", path, e)),
    }
}

fn body_text(path: &str, mut r: Response) -> Result<String, String> {
    r.body_mut().read_to_string().map_err(|e| format!("{}: {}", path, e))
}

const LOGIN: &str = "/api/v2/auth/login";

/// Whether an address that failed could have worked. Browsers complete one such as
/// `http://127.1`; ureq takes it as it is.
fn valid_address(base: &str) -> bool {
    let Ok(uri) = base.parse::<ureq::http::Uri>() else { return false };
    let host = uri.host().unwrap_or("");
    let number = host.rsplit('.').next().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()));
    let scheme = uri.scheme_str().unwrap_or("").to_ascii_lowercase();
    ["http", "https"].contains(&scheme.as_str()) && (!number || host.parse::<std::net::Ipv4Addr>().is_ok())
}

/// Where a redirected login should have gone, without the user, or a path and query that
/// could hold a key.
fn redirect_target(resp: &Response) -> Option<String> {
    let uri = resp.headers().get("location")?.to_str().ok()?.parse::<ureq::http::Uri>().ok()?;
    let port = uri.port_u16().map(|p| format!(":{p}")).unwrap_or_default();
    // A Web UI behind a proxy can have a path of its own.
    let path = uri.path().strip_suffix(LOGIN).unwrap_or("");
    Some(format!("{}://{}{}{}", uri.scheme_str()?, uri.host()?, port, path))
}

/// Logs in. Each answer of the session may take `limit`.
pub fn login(base: &str, user: &str, password: &str, limit: Duration) -> Result<Session, LoginError> {
    let a = agent(limit);
    // A redirect isn't followed: the user name and password don't go along.
    let request = a.post(format!("{}{}", base, LOGIN)).config().max_redirects(0).max_redirects_will_error(false).build();
    let mut r = match request.send_form([("username", user), ("password", password)]) {
        Ok(r) => r,
        Err(_) if !valid_address(base) => {
            return Err(LoginError::Address("qbitUrl is not a valid address. Write it like http://127.0.0.1:8080".into()))
        }
        Err(e) => return Err(tls_failure(&e).map_or(LoginError::Unreachable, LoginError::Tls)),
    };
    match r.status().as_u16() {
        ..=299 => {
            let cookies = cookie_pairs(&r);
            // qBittorrent 4.x answers 200 "Ok." / 200 "Fails."; 5.x answers an empty 204.
            let body = r.body_mut().read_to_string().unwrap_or_default();
            if body.contains("Fails") {
                return Err(LoginError::Rejected);
            }
            Ok(Session { agent: a, base: base.to_string(), cookies })
        }
        300..=399 => {
            let to = redirect_target(&r).unwrap_or_else(|| "another address".into());
            Err(LoginError::Address(format!("qbitUrl redirects to {to}. Put the address it leads to in qbitUrl")))
        }
        401 => Err(LoginError::Rejected),
        403 => Err(LoginError::Banned),
        500.. => Err(LoginError::Unreachable),
        status => Err(LoginError::Address(format!("qbitUrl answered {status}. Check that it is the Web UI's address"))),
    }
}

impl Session {
    fn get(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        let r = self.agent.get(format!("{}{}", self.base, path));
        if self.cookies.is_empty() {
            r
        } else {
            r.header("Cookie", &self.cookies)
        }
    }

    fn post(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
        let r = self.agent.post(format!("{}{}", self.base, path));
        if self.cookies.is_empty() {
            r
        } else {
            r.header("Cookie", &self.cookies)
        }
    }

    /// A GET's body as text. `path` may carry a query.
    pub fn get_text(&self, path: &str) -> Result<String, String> {
        body_text(path, answered(path, self.get(path).call())?)
    }

    pub fn get_json(&self, path: &str) -> Result<serde_json::Value, String> {
        serde_json::from_str(&self.get_text(path)?).map_err(|_| format!("{} did not answer JSON", path))
    }

    /// Like `get_json`, giving up after `limit` instead of the session's own.
    pub fn get_json_within(&self, path: &str, limit: Duration) -> Result<serde_json::Value, String> {
        let request = self.get(path).config().timeout_global(Some(limit)).build();
        let text = body_text(path, answered(path, request.call())?)?;
        serde_json::from_str(&text).map_err(|_| format!("{} did not answer JSON", path))
    }

    /// A form POST's HTTP status: 200, or the error status qBittorrent answered. Err only when
    /// nothing answered.
    pub fn post_form_status(&self, path: &str, fields: &[(&str, &str)]) -> Result<u16, String> {
        match self.post(path).send_form(fields.iter().copied()) {
            Ok(r) => Ok(r.status().as_u16()),
            Err(e) => Err(format!("{} failed: {}", path, e)),
        }
    }

    /// A form POST; the body of the answer.
    pub fn post_form(&self, path: &str, fields: &[(&str, &str)]) -> Result<String, String> {
        body_text(path, answered(path, self.post(path).send_form(fields.iter().copied()))?)
    }

    /// Like `post_form`, but a 409 answer gives qBittorrent's own reason, such as "Python must
    /// be installed to use the Search Engine."
    pub fn post_form_reason(&self, path: &str, fields: &[(&str, &str)]) -> Result<String, String> {
        match self.post(path).send_form(fields.iter().copied()) {
            Ok(r) if r.status().as_u16() == 409 => Err(body_text(path, r)
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| format!("qBittorrent answered 409 to {}", path))),
            r => body_text(path, answered(path, r)?),
        }
    }

    /// The Web API version as (major, minor): 2.11 and later is qBittorrent 5.
    pub fn webapi_version(&self) -> Result<(u32, u32), String> {
        self.webapi().map(|(major, minor, _)| (major, minor))
    }

    /// The Web API version as (major, minor, patch); a version without a patch number is .0.
    /// qBittorrent has no fourth number so far. One would be a step within the same patch, so
    /// it is left out, but it has to be a number as well.
    pub fn webapi(&self) -> Result<(u32, u32, u32), String> {
        let path = "/api/v2/app/webapiVersion";
        let text = self.get_text(path)?;
        let parts: Result<Vec<u32>, _> = text.trim().split('.').map(str::parse).collect();
        match parts.as_deref() {
            Ok([major, minor]) => Ok((*major, *minor, 0)),
            Ok([major, minor, patch, ..]) => Ok((*major, *minor, *patch)),
            _ => Err(format!("{} answered '{}', not a version", path, text.trim())),
        }
    }

    pub fn listen_port(&self) -> Result<i64, String> {
        let path = "/api/v2/app/preferences";
        self.get_json(path)?.get("listen_port").and_then(|p| p.as_i64()).ok_or_else(|| format!("{} has no listen_port", path))
    }

    /// The ID of the adapter qBittorrent is bound to, such as `iftype53_32768`; empty for
    /// "Any interface". The name qBittorrent saved beside it can be stale, so it isn't read.
    pub fn bound_interface(&self) -> Result<String, String> {
        let path = "/api/v2/app/preferences";
        self.get_json(path)?
            .get("current_network_interface")
            .and_then(|p| p.as_str())
            .map(|p| p.to_string())
            .ok_or_else(|| format!("{} has no current_network_interface", path))
    }

    /// The adapters qBittorrent can bind to, as it names and identifies them now.
    pub fn interfaces(&self) -> Result<Vec<Iface>, String> {
        let path = "/api/v2/app/networkInterfaceList";
        let v = self.get_json(path)?;
        let list = v.as_array().ok_or_else(|| format!("{} did not answer a list", path))?;
        Ok(list
            .iter()
            .filter_map(|i| Some(Iface { name: i.get("name")?.as_str()?.to_string(), value: i.get("value")?.as_str()?.to_string() }))
            .collect())
    }

    /// Binds qBittorrent to the adapter with this ID. It takes effect without a restart.
    pub fn set_interface(&self, value: &str) -> Result<(), String> {
        let path = "/api/v2/app/setPreferences";
        let json = serde_json::json!({ "current_network_interface": value }).to_string();
        self.post_form(path, &[("json", &json)])?;
        Ok(())
    }

    /// Sets the port, and turns off the random port and UPnP, which would change it again.
    pub fn set_port(&self, port: u32) -> Result<(), String> {
        let path = "/api/v2/app/setPreferences";
        let json = format!("{{\"listen_port\":{},\"random_port\":false,\"upnp\":false}}", port);
        self.post_form(path, &[("json", &json)])?;
        Ok(())
    }

    /// Each check logs in; log out again so qBittorrent doesn't hold an hour-long session
    /// per check.
    pub fn logout(&self) {
        let _ = self.post("/api/v2/auth/logout").send_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeQbit, Style};

    #[test]
    fn tls_errors_are_told_from_network_errors() {
        // CERT_E_UNTRUSTEDROOT, CERT_E_CN_NO_MATCH, CERT_E_EXPIRED, then connection reset.
        for (code, expected) in
            [(0x800B_0109u32, Some("trust")), (0x800B_010F, Some("another address")), (0x800B_0101, Some("expired")), (10054, None)]
        {
            let reason = tls_reason(&std::io::Error::from_raw_os_error(code as i32).to_string());
            assert_eq!(reason.is_some(), expected.is_some(), "{:?}", reason);
            assert!(reason.unwrap_or_default().contains(expected.unwrap_or("")));
        }
        assert_eq!(tls_reason("handshake cut short"), Some("handshake cut short".into()));
    }

    /// Logged in to a stand-in that gives the answers put into it.
    fn session(q: &FakeQbit) -> Session {
        login(&q.url, "admin", "p", ANSWER_LIMIT).ok().expect("logged in")
    }

    fn answer(q: &FakeQbit, path: &str, status: u16, text: &str) {
        q.state.lock().unwrap().answers.insert(path.into(), (status, text.into()));
    }

    #[test]
    fn a_version_is_read_or_refused_whole() {
        let q = FakeQbit::start("p", 6881, Style::V5);
        let s = session(&q);
        let path = "/api/v2/app/webapiVersion";
        let versions = [("2.11.4\n", (2, 11, 4)), ("2.9", (2, 9, 0)), ("2.13.1", (2, 13, 1)), ("2.11.4.5", (2, 11, 4))];
        for (text, expected) in versions {
            answer(&q, path, 200, text);
            assert_eq!(s.webapi(), Ok(expected), "{}", text);
        }
        for text in ["", "2", "v2.11", "2.x.1", "2.11.4-beta", "2.11.4.beta", "2.11.4.", "99999999999.1", "<html>Sign in</html>"] {
            answer(&q, path, 200, text);
            assert_eq!(s.webapi(), Err(format!("{} answered '{}', not a version", path, text)));
        }
    }

    #[test]
    fn preferences_without_the_expected_fields_change_nothing() {
        let q = FakeQbit::start("p", 6881, Style::V5);
        let s = session(&q);
        let path = "/api/v2/app/preferences";
        for text in ["{}", "[]", "null", r#"{"listen_port":"6881","current_network_interface":5}"#] {
            answer(&q, path, 200, text);
            assert_eq!(s.listen_port(), Err(format!("{} has no listen_port", path)), "{}", text);
            assert_eq!(s.bound_interface(), Err(format!("{} has no current_network_interface", path)), "{}", text);
        }
        for text in ["", "<html>", r#"{"listen_port":6881"#] {
            answer(&q, path, 200, text);
            assert_eq!(s.listen_port(), Err(format!("{} did not answer JSON", path)), "{}", text);
        }
        answer(&q, path, 500, r#"{"listen_port":6881}"#);
        assert_eq!(s.listen_port(), Err(format!("qBittorrent answered 500 to {}", path)));

        let path = "/api/v2/app/networkInterfaceList";
        answer(&q, path, 200, "{}");
        assert_eq!(s.interfaces().err(), Some(format!("{} did not answer a list", path)));
        // An entry that lacks something is left out, not the whole list.
        answer(&q, path, 200, r#"[{"name":"a"},{"name":"b","value":"1"},5,{"value":"2"}]"#);
        let list = s.interfaces().unwrap();
        assert_eq!(list.iter().map(|i| (&*i.name, &*i.value)).collect::<Vec<_>>(), [("b", "1")]);
    }

    #[test]
    fn a_conflict_gives_the_reason_when_there_is_one() {
        let q = FakeQbit::start("p", 6881, Style::V5);
        let s = session(&q);
        let path = "/api/v2/search/start";
        for (text, expected) in
            [(" Too many searches.\n", "Too many searches."), (" \n", "qBittorrent answered 409 to /api/v2/search/start")]
        {
            answer(&q, path, 409, text);
            assert_eq!(s.post_form_reason(path, &[]), Err(expected.into()));
        }
        // Any other error could hold anything, so only its number is passed on.
        answer(&q, path, 500, "a page");
        assert_eq!(s.post_form_reason(path, &[]), Err(format!("qBittorrent answered 500 to {}", path)));
    }
}
