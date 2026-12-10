use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const SESSION_COOKIE: &str = "ltv_session";
const API_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidServer,
    LoginRequired,
    PasswordRejected,
    RateLimited,
    ServerNotConfigured,
    EmptySources,
    NoEpisodes,
    Network,
    Timeout,
    InvalidResponse,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    origin: Url,
    cookie: String,
    expires: u64,
}

impl Session {
    pub fn cookie_for(&self, url: &Url) -> Result<&str, Error> {
        if self.origin.origin() != url.origin() || !self.valid() {
            return Err(Error::LoginRequired);
        }
        Ok(&self.cookie)
    }

    fn valid(&self) -> bool {
        epoch_seconds().is_some_and(|now| now < self.expires)
            && self
                .cookie
                .split_once('=')
                .is_some_and(|(name, value)| name == SESSION_COOKIE && valid_cookie_value(value))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub key: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_adult: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub password_required: bool,
    pub verified: bool,
    #[serde(default)]
    pub default_sources: Vec<Source>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Film {
    pub source_key: String,
    pub source_name: String,
    pub vod_id: String,
    pub name: String,
    #[serde(default, rename = "pic", skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default)]
    pub year: Option<String>,
    #[serde(default)]
    pub remarks: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Search {
    pub list: Vec<Film>,
    #[serde(default)]
    pub failures: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailResponse {
    episodes: Vec<String>,
    #[serde(default)]
    video_info: VideoInfo,
}

#[derive(Debug, Default, Deserialize)]
struct VideoInfo {
    desc: Option<String>,
}

#[derive(Clone)]
pub struct Episode {
    pub key: usize,
    pub title: Option<String>,
    pub url: Url,
}

pub struct Detail {
    pub episodes: Vec<Episode>,
    pub synopsis: Option<String>,
}

pub fn is_valid_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn http_url(text: &str) -> Option<Url> {
    let url = Url::parse(text.trim()).ok()?;
    is_valid_http_url(&url).then_some(url)
}

pub fn server_url(text: &str) -> Result<Url, Error> {
    let url = http_url(text).ok_or(Error::InvalidServer)?;
    if url.query().is_some() || url.fragment().is_some() || url.path() != "/" {
        return Err(Error::InvalidServer);
    }
    Ok(url)
}

pub fn agent(timeout: Duration) -> ureq::Agent {
    shared_agent(timeout)
}

pub fn shared_agent(timeout: Duration) -> ureq::Agent {
    shared_redirect_agent(timeout, 0)
}

pub fn redirect_agent(timeout: Duration, max_redirects: u32) -> ureq::Agent {
    shared_redirect_agent(timeout, max_redirects)
}

pub fn shared_redirect_agent(timeout: Duration, max_redirects: u32) -> ureq::Agent {
    static POOL: OnceLock<Mutex<HashMap<(u64, u32), ureq::Agent>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (timeout.as_millis() as u64, max_redirects);
    if let Ok(mut guard) = pool.lock() {
        return guard
            .entry(key)
            .or_insert_with(|| {
                ureq::Agent::config_builder()
                    .max_redirects(max_redirects)
                    .http_status_as_error(false)
                    .timeout_global(Some(timeout))
                    .build()
                    .into()
            })
            .clone();
    }
    ureq::Agent::config_builder()
        .max_redirects(max_redirects)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

pub fn read_body_limited(
    response: ureq::http::Response<ureq::Body>,
    limit: u64,
) -> Result<Vec<u8>, Error> {
    let cap = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|len| len.trim().parse::<u64>().ok())
        .map(|len| (len + 1).min(limit + 1) as usize)
        .unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    response
        .into_body()
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                Error::Timeout
            } else {
                Error::Network
            }
        })?;
    if bytes.len() as u64 > limit {
        return Err(Error::InvalidResponse);
    }
    Ok(bytes)
}

pub fn stream_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(12)))
        .timeout_send_request(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(18)))
        .timeout_per_read(Some(Duration::from_secs(20)))
        .timeout_per_write(Some(Duration::from_secs(15)))
        .build()
        .into()
}

pub struct Client {
    pub origin: Url,
    http: ureq::Agent,
}

impl Client {
    pub fn new(origin: Url) -> Self {
        Self {
            origin,
            http: agent(Duration::from_secs(22)),
        }
    }

    pub fn status(&self, session: Option<&Session>) -> Result<Status, Error> {
        let url = self.endpoint("/api/status");
        let mut request = self.http.get(url.as_str());
        if let Some(session) = session {
            request = request.header("Cookie", session.cookie_for(&url)?);
        }
        let mut status: Status = decode(request.call().map_err(network)?)?;
        status
            .default_sources
            .retain(|source| !source.is_adult && http_url(&source.url).is_some());
        status.default_sources.truncate(24);
        Ok(status)
    }

    pub fn login(&self, password: &str) -> Result<Session, Error> {
        let payload = serde_json::to_vec(&serde_json::json!({ "password": password }))
            .map_err(|_| Error::InvalidResponse)?;
        let response = self
            .http
            .post(self.endpoint("/api/auth").as_str())
            .header("Content-Type", "application/json")
            .send(payload.as_slice())
            .map_err(network)?;
        if response.status().as_u16() == 401 {
            return Err(Error::PasswordRejected);
        }
        check_status(response.status().as_u16())?;
        let session = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|header| header.to_str().ok())
            .find_map(|header| session_cookie(&self.origin, header));
        let reply: serde_json::Value = decode(response)?;
        if reply.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
            return Err(Error::PasswordRejected);
        }
        session.ok_or(Error::InvalidResponse)
    }

    pub fn search(
        &self,
        session: &Session,
        query: &str,
        sources: &[Source],
    ) -> Result<Search, Error> {
        if sources.is_empty() {
            return Err(Error::EmptySources);
        }
        let url = self.endpoint("/api/search");
        let payload = serde_json::to_vec(&serde_json::json!({
            "wd": query,
            "sources": sources,
            "filterAdult": true
        }))
        .map_err(|_| Error::InvalidResponse)?;
        let reply = self
            .http
            .post(url.as_str())
            .header("Cookie", session.cookie_for(&url)?)
            .header("Content-Type", "application/json")
            .send(payload.as_slice())
            .map_err(network)?;
        let mut results: Search = decode(reply)?;
        results.list.retain(|film| {
            !film.vod_id.is_empty()
                && film.vod_id.len() <= 128
                && film.source_key.len() <= 128
                && !film.name.trim().is_empty()
                && sources.iter().any(|source| source.key == film.source_key)
        });
        results.list.truncate(100);
        for film in &mut results.list {
            film.poster = film.poster.take().filter(|url| url.len() <= 2048);
            film.name = display_text(&film.name, 120);
            film.source_name = display_text(&film.source_name, 40);
            film.year = film.year.as_deref().map(|year| display_text(year, 12));
            film.remarks = film.remarks.as_deref().map(|text| display_text(text, 36));
        }
        Ok(results)
    }

    pub fn detail(&self, session: &Session, film: &Film, source: &Source) -> Result<Detail, Error> {
        let mut url = self.endpoint("/api/detail");
        let source = serde_json::to_string(source).map_err(|_| Error::InvalidResponse)?;
        url.query_pairs_mut()
            .append_pair("id", &film.vod_id)
            .append_pair("source", &source);
        let reply = self
            .http
            .get(url.as_str())
            .header("Cookie", session.cookie_for(&url)?)
            .call()
            .map_err(network)?;
        if reply.status().as_u16() == 404 {
            return Err(Error::NoEpisodes);
        }
        let result: DetailResponse = decode(reply)?;
        let episodes: Vec<_> = result
            .episodes
            .iter()
            .enumerate()
            .take(500)
            .filter_map(|(key, raw)| {
                let (title, url) = match http_url(raw) {
                    Some(url) => (None, url),
                    None => {
                        let (title, address) = raw.split_once('$')?;
                        (Some(display_text(title, 55)), http_url(address)?)
                    }
                };
                (url.as_str().len() <= 4096).then_some(Episode { key, title, url })
            })
            .collect();
        if episodes.is_empty() {
            return Err(Error::NoEpisodes);
        }
        Ok(Detail {
            episodes,
            synopsis: result.video_info.desc.map(|text| display_text(&text, 300)),
        })
    }

    fn endpoint(&self, path: &str) -> Url {
        self.origin.join(path).expect("valid API path")
    }
}

pub fn display_text(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(limit)
        .collect()
}

fn network(error: ureq::Error) -> Error {
    if matches!(error, ureq::Error::Timeout(_)) {
        Error::Timeout
    } else {
        Error::Network
    }
}

fn check_status(status: u16) -> Result<(), Error> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(Error::LoginRequired),
        429 => Err(Error::RateLimited),
        503 => Err(Error::ServerNotConfigured),
        _ => Err(Error::InvalidResponse),
    }
}

fn decode<T: DeserializeOwned>(response: ureq::http::Response<ureq::Body>) -> Result<T, Error> {
    check_status(response.status().as_u16())?;
    let bytes = read_body_limited(response, API_LIMIT)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)
}

fn session_cookie(origin: &Url, header: &str) -> Option<Session> {
    let mut fields = header.split(';').map(str::trim);
    let (name, value) = fields.next()?.split_once('=')?;
    if name != SESSION_COOKIE || !valid_cookie_value(value) {
        return None;
    }
    let mut lifetime = 3600;
    for field in fields {
        if field.eq_ignore_ascii_case("secure") && origin.scheme() != "https" {
            return None;
        }
        if let Some((name, value)) = field.split_once('=') {
            if name.eq_ignore_ascii_case("max-age") {
                lifetime = value.parse::<u64>().ok()?.min(90 * 24 * 3600);
            }
        }
    }
    if lifetime == 0 {
        return None;
    }
    Some(Session {
        origin: origin.clone(),
        cookie: format!("{SESSION_COOKIE}={value}"),
        expires: epoch_seconds()?.checked_add(lifetime)?,
    })
}

fn valid_cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2048
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~%+=".contains(&byte))
}

fn epoch_seconds() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_limited_to_the_exact_origin() {
        let origin = server_url("https://example.test:8443/").unwrap();
        let session = session_cookie(&origin, "ltv_session=abc.123; Secure; Max-Age=60").unwrap();
        assert!(session
            .cookie_for(&origin.join("/api/proxy").unwrap())
            .is_ok());
        assert_eq!(
            session.cookie_for(&server_url("https://example.test").unwrap()),
            Err(Error::LoginRequired)
        );
        assert!(session_cookie(
            &server_url("http://test.lan").unwrap(),
            "ltv_session=abc; Secure"
        )
        .is_none());
        assert!(session_cookie(&origin, "ltv_session=abc; Max-Age=0").is_none());
        assert!(server_url("https://user:password@example.test/").is_err());
        assert!(server_url("https://example.test/path").is_err());
    }
}
