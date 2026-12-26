//! qBittorrent's Web UI API: log in, read and set the listening port and the network
//! interface, log out.

use std::time::Duration;

pub enum LoginError {
    /// qBittorrent answered, and refused: a wrong user name or password. It counts these.
    Rejected,
    /// It refuses this address for now, after too many failed logins. It doesn't count these.
    Banned,
    /// Nothing answered: qBittorrent isn't running, or the Web UI is off.
    Unreachable,
    /// Something answered, but not with a secure connection Windows accepts, so the password
    /// wasn't sent. The text is the reason.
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

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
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

pub fn login(base: &str, user: &str, password: &str) -> Result<Session, LoginError> {
    let a = agent();
    match a.post(format!("{}/api/v2/auth/login", base)).send_form([("username", user), ("password", password)]) {
        Ok(r) if r.status().as_u16() == 403 => Err(LoginError::Banned),
        // Any other HTTP error (401) means it answered: a bad login.
        Ok(r) if r.status().as_u16() >= 400 => Err(LoginError::Rejected),
        Ok(mut r) => {
            let cookies = cookie_pairs(&r);
            // qBittorrent 4.x answers 200 "Ok." / 200 "Fails."; 5.x answers an empty 204.
            let body = r.body_mut().read_to_string().unwrap_or_default();
            if body.contains("Fails") {
                return Err(LoginError::Rejected);
            }
            Ok(Session { agent: a, base: base.to_string(), cookies })
        }
        Err(e) => Err(tls_failure(&e).map_or(LoginError::Unreachable, LoginError::Tls)),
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

    /// Like `get_json`, giving up after `limit` instead of the usual 20 seconds.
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
    pub fn webapi(&self) -> Result<(u32, u32, u32), String> {
        let path = "/api/v2/app/webapiVersion";
        let text = self.get_text(path)?;
        let mut parts = text.trim().split('.').map(|p| p.parse::<u32>());
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Ok(major)), Some(Ok(minor)), None) => Ok((major, minor, 0)),
            (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch))) => Ok((major, minor, patch)),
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
}
