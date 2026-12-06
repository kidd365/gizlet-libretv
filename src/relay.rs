use crate::api::{self, Error, Session};
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use url::Url;

const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;
const PROXY_PATH: &str = "/api/proxy";
const CUSTOM_PATH: &str = "/c/";
const MAX_TARGETS: usize = 2048;

pub struct Relay {
    stop: Arc<AtomicBool>,
}

enum Mode {
    LibreTv {
        server: Url,
        session: Session,
    },
    Custom {
        headers: Vec<(String, String)>,
        targets: Mutex<HashMap<String, Url>>,
    },
}

struct Route {
    local: Url,
    prefix: String,
    mode: Mode,
    http: ureq::Agent,
}

impl Relay {
    pub fn open(server: Url, session: Session, target: &Url) -> Result<(Self, Url), Error> {
        session.cookie_for(&server)?;
        Self::spawn(Mode::LibreTv { server, session }, target)
    }

    pub fn open_headers(
        target: &Url,
        headers: Vec<(String, String)>,
    ) -> Result<(Self, Url), Error> {
        Self::spawn(
            Mode::Custom {
                headers,
                targets: Mutex::new(HashMap::new()),
            },
            target,
        )
    }

    fn spawn(mode: Mode, target: &Url) -> Result<(Self, Url), Error> {
        let listener = Arc::new(Server::http("127.0.0.1:0").map_err(|_| Error::Network)?);
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|_| Error::Network)?;
        let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let local = Url::parse(&format!("http://{}/", listener.server_addr()))
            .map_err(|_| Error::Network)?;
        let route = Arc::new(Route {
            local,
            prefix: format!("/{token}"),
            mode,
            http: api::agent(Duration::from_secs(14)),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let relay = Self { stop: stop.clone() };
        for worker in 0..3 {
            let listener = listener.clone();
            let route = route.clone();
            let stop = stop.clone();
            thread::Builder::new()
                .name(format!("libretv-hls-{worker}"))
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.recv_timeout(Duration::from_millis(120)) {
                            Ok(Some(request)) => route.serve(request),
                            Ok(None) => {}
                            Err(_) => break,
                        }
                    }
                })
                .map_err(|_| Error::Network)?;
        }
        let entry = route.register_url(target).ok_or(Error::InvalidResponse)?;
        Ok((relay, entry))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Route {
    fn register_url(&self, target: &Url) -> Option<Url> {
        match &self.mode {
            Mode::LibreTv { .. } => Some(self.local_url(target)),
            Mode::Custom { targets, .. } => {
                let mut guard = targets.lock().ok()?;
                if let Some((existing, _)) = guard.iter().find(|(_, url)| *url == target) {
                    return self.custom_url(existing);
                }
                if guard.len() >= MAX_TARGETS {
                    guard.clear();
                }
                let mut raw = [0u8; 8];
                getrandom::fill(&mut raw).ok()?;
                let key: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
                guard.insert(key.clone(), target.clone());
                self.custom_url(&key)
            }
        }
    }

    fn custom_url(&self, key: &str) -> Option<Url> {
        let mut url = self.local.clone();
        url.set_path(&format!("{}{CUSTOM_PATH}{key}", self.prefix));
        Some(url)
    }

    fn local_url(&self, target: &Url) -> Url {
        let mut url = self.local.clone();
        url.set_path(&format!("{}{PROXY_PATH}", self.prefix));
        url.query_pairs_mut().append_pair("url", target.as_str());
        url
    }

    fn serve(&self, request: Request) {
        if request.method() != &Method::Get {
            let _ = request.respond(Response::empty(405));
            return;
        }
        match &self.mode {
            Mode::LibreTv { server, session } => self.serve_libretv(request, server, session),
            Mode::Custom { headers, targets } => self.serve_custom(request, headers, targets),
        }
    }

    fn serve_libretv(&self, request: Request, server: &Url, session: &Session) {
        let target = request
            .url()
            .strip_prefix(&self.prefix)
            .and_then(|path| proxy_target(server, path));
        let Some(target) = target else {
            let _ = request.respond(Response::empty(404));
            return;
        };
        let mut remote = server.join(PROXY_PATH).expect("valid proxy path");
        remote.query_pairs_mut().append_pair("url", target.as_str());
        let Ok(cookie) = session.cookie_for(&remote) else {
            let _ = request.respond(Response::empty(401));
            return;
        };
        let mut incoming = self.http.get(remote.as_str()).header("Cookie", cookie);
        if let Some(range) = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Range"))
        {
            incoming = incoming.header("Range", range.value.as_str());
        }
        let Ok(incoming) = incoming.call() else {
            let _ = request.respond(Response::empty(502));
            return;
        };
        let status = incoming.status().as_u16();
        if !(200..=299).contains(&status) {
            let status = if (400..=599).contains(&status) {
                status
            } else {
                502
            };
            let _ = request.respond(Response::empty(status));
            return;
        }
        let content_type = incoming
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let manifest = content_type.contains("mpegurl")
            || target.path().to_ascii_lowercase().ends_with(".m3u8");
        if manifest {
            let mut text = String::new();
            let result = incoming
                .into_body()
                .into_reader()
                .take(MANIFEST_LIMIT + 1)
                .read_to_string(&mut text);
            let output = result
                .ok()
                .filter(|size| *size as u64 <= MANIFEST_LIMIT)
                .and_then(|_| {
                    rewrite_manifest(&text, |value| {
                        proxy_target(server, value)
                            .map(|target| self.local_url(&target).to_string())
                    })
                });
            if let Some(output) = output {
                let response = Response::from_string(output).with_header(
                    Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl")
                        .expect("valid header"),
                );
                let _ = request.respond(response);
            } else {
                let _ = request.respond(Response::empty(502));
            }
            return;
        }
        let headers = ["Content-Type", "Accept-Ranges", "Content-Range"]
            .into_iter()
            .filter_map(|name| {
                incoming
                    .headers()
                    .get(name)
                    .and_then(|value| Header::from_bytes(name, value.as_bytes()).ok())
            })
            .collect();
        let length = incoming
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|length| length.parse().ok());
        let body = incoming.into_body().into_reader();
        let _ = request.respond(Response::new(
            StatusCode(status),
            headers,
            body,
            length,
            None,
        ));
    }

    fn serve_custom(
        &self,
        request: Request,
        headers: &[(String, String)],
        targets: &Mutex<HashMap<String, Url>>,
    ) {
        let key = request
            .url()
            .strip_prefix(&self.prefix)
            .and_then(|path| path.strip_prefix(CUSTOM_PATH))
            .and_then(|rest| rest.split('?').next());
        let target = key.and_then(|key| targets.lock().ok()?.get(key).cloned());
        let Some(target) = target else {
            let _ = request.respond(Response::empty(404));
            return;
        };
        let range = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Range"))
            .map(|header| header.value.as_str().to_owned());

        let mut current = target.clone();
        let mut incoming = None;
        for _ in 0..6 {
            let mut call = self.http.get(current.as_str());
            for (name, value) in headers {
                if name.eq_ignore_ascii_case("cookie")
                    && !cookie_allowed_for(&target, &current)
                {
                    continue;
                }
                call = call.header(name.as_str(), value.as_str());
            }
            call = call.header("Accept-Encoding", "identity");
            if let Some(range) = range.as_deref() {
                call = call.header("Range", range);
            }
            let Ok(response) = call.call() else {
                let _ = request.respond(Response::empty(502));
                return;
            };
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let Some(next) = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|loc| current.join(loc).ok())
                    .and_then(|url| api::http_url(url.as_str()))
                else {
                    let _ = request.respond(Response::empty(502));
                    return;
                };
                current = next;
                continue;
            }
            incoming = Some(response);
            break;
        }
        let Some(incoming) = incoming else {
            let _ = request.respond(Response::empty(502));
            return;
        };
        let status = incoming.status().as_u16();
        if !(200..=299).contains(&status) {
            let status = if (400..=599).contains(&status) {
                status
            } else {
                502
            };
            let _ = request.respond(Response::empty(status));
            return;
        }
        let content_type = incoming
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let manifest = content_type.contains("mpegurl")
            || current.path().to_ascii_lowercase().ends_with(".m3u8")
            || current.path().contains("/api/streaming");
        if manifest {
            let mut text = String::new();
            let result = incoming
                .into_body()
                .into_reader()
                .take(MANIFEST_LIMIT + 1)
                .read_to_string(&mut text);
            let output = result
                .ok()
                .filter(|size| *size as u64 <= MANIFEST_LIMIT)
                .and_then(|_| {
                    rewrite_manifest(&text, |value| {
                        let resolved = resolve_hls_uri(&current, value)?;
                        self.register_url(&resolved).map(|url| url.to_string())
                    })
                });
            if let Some(output) = output {
                let response = Response::from_string(output).with_header(
                    Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl")
                        .expect("valid header"),
                );
                let _ = request.respond(response);
            } else {
                let _ = request.respond(Response::empty(502));
            }
            return;
        }
        let resp_headers = ["Content-Type", "Accept-Ranges", "Content-Range"]
            .into_iter()
            .filter_map(|name| {
                incoming
                    .headers()
                    .get(name)
                    .and_then(|value| Header::from_bytes(name, value.as_bytes()).ok())
            })
            .collect();
        let length = incoming
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|length| length.parse().ok());
        let body = incoming.into_body().into_reader();
        let _ = request.respond(Response::new(
            StatusCode(status),
            resp_headers,
            body,
            length,
            None,
        ));
    }
}

fn resolve_hls_uri(base: &Url, value: &str) -> Option<Url> {
    if value.len() > 12_288 {
        return None;
    }
    let joined = base.join(value.trim()).ok()?;
    api::http_url(joined.as_str())
}

fn cookie_allowed_for(initial: &Url, current: &Url) -> bool {
    let (Some(a), Some(b)) = (initial.host_str(), current.host_str()) else {
        return false;
    };
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let same_family = |host: &str, suffixes: &[&str]| {
        suffixes
            .iter()
            .any(|suffix| host.eq_ignore_ascii_case(&suffix[1..]) || host.ends_with(suffix))
    };
    let baidu = [".baidu.com", ".baidupcs.com"];
    let quark = [".quark.cn", ".uc.cn"];
    (same_family(a, &baidu) && same_family(b, &baidu))
        || (same_family(a, &quark) && same_family(b, &quark))
}

fn proxy_target(server: &Url, address: &str) -> Option<Url> {
    if address.len() > 12_288 {
        return None;
    }
    let proxy = if address.starts_with('/') && !address.starts_with("//") {
        server.join(address).ok()?
    } else {
        api::http_url(address)?
    };
    if proxy.origin() != server.origin() || proxy.path() != PROXY_PATH || proxy.fragment().is_some()
    {
        return None;
    }
    let mut params = proxy.query_pairs();
    let (name, value) = params.next()?;
    if name != "url" || params.next().is_some() || value.len() > 4096 {
        return None;
    }
    api::http_url(&value)
}

fn rewrite_manifest(text: &str, route: impl Fn(&str) -> Option<String>) -> Option<String> {
    if text.lines().next()?.trim() != "#EXTM3U" {
        return None;
    }
    let mut result = String::with_capacity(text.len());
    for line in text.lines().map(str::trim) {
        if line.starts_with("#EXT") {
            let mut rest = line;
            while let Some((before, after)) = rest.split_once("URI=\"") {
                let (value, suffix) = after.split_once('"')?;
                result.push_str(before);
                result.push_str("URI=\"");
                result.push_str(&route(value)?);
                result.push('"');
                rest = suffix;
            }
            result.push_str(rest);
        } else if !line.is_empty() && !line.starts_with('#') {
            result.push_str(&route(line)?);
        } else {
            result.push_str(line);
        }
        result.push('\n');
        if result.len() as u64 > MANIFEST_LIMIT * 2 {
            return None;
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_only_same_origin_proxy_routes() {
        let server = Url::parse("https://libretv.test").unwrap();
        let path = "/api/proxy?url=https%3A%2F%2Fmedia.test%2Fsegment.ts";
        assert_eq!(
            proxy_target(&server, path).unwrap().as_str(),
            "https://media.test/segment.ts"
        );
        assert!(proxy_target(&server, &format!("https://other.test{path}")).is_none());
        assert!(proxy_target(&server, &format!("//other.test{path}")).is_none());
        assert!(proxy_target(&server, "/api/detail?url=https://media.test/").is_none());
        let text =
            format!("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"{path}\"\n#EXTINF:2,\n{path}\n");
        let output = rewrite_manifest(&text, |value| {
            proxy_target(&server, value).map(|_| "http://127.0.0.1/local/segment".into())
        })
        .unwrap();
        assert_eq!(output.matches("127.0.0.1").count(), 2);
        assert!(rewrite_manifest(&text, |_| None).is_none());
    }
}
