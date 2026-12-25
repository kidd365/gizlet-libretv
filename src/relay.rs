use crate::api::{self, Error, Session};
use crate::cloud::Quality;
use crate::prefetch::Prefetch;
use crate::traffic::Traffic;
use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use url::Url;

const MANIFEST_LIMIT: u64 = 6 * 1024 * 1024;
const PROXY_PATH: &str = "/api/proxy";
const CUSTOM_PATH: &str = "/c/";
const MAX_TARGETS: usize = 32_768;
const RELAY_WORKERS: usize = 8;
const PEEK_BYTES: usize = 512;

pub(crate) fn fits_handheld(width: u32, height: u32) -> bool {
    (1..=540).contains(&width.min(height)) && width.max(height) <= 960
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Direct,
    Vod(Quality),
    Variant(Variant),
    Cloud(Quality),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    pub width: u32,
    pub height: u32,
    bitrate: u64,
}

impl Variant {
    fn parse(attributes: &str) -> Self {
        let (width, height) = hls_resolution(attributes).unwrap_or_default();
        let bitrate = hls_attribute(attributes, "BANDWIDTH=")
            .and_then(|value| value.parse().ok()).unwrap_or(0);
        Self { width, height, bitrate }
    }

    pub fn label(self) -> String {
        if self.width == 0 {
            format!("{} kbps", self.bitrate / 1000)
        } else {
            format!("{}×{} · {} kbps", self.width, self.height, self.bitrate / 1000)
        }
    }
}

pub struct Relay {
    route: Arc<Route>,
}

struct TargetStore {
    max_targets: usize,
    secret: u64,
    seq: u64,
    by_key: HashMap<Arc<str>, Url>,
    by_url: HashMap<String, Arc<str>>,
    order: VecDeque<Arc<str>>,
    pinned: Option<Arc<str>>,
}

impl TargetStore {
    fn new(max_targets: usize) -> Self {
        let mut seed_bytes = [0u8; 8];
        let _ = getrandom::fill(&mut seed_bytes);
        Self {
            max_targets: max_targets.max(2),
            secret: u64::from_le_bytes(seed_bytes),
            seq: 0,
            by_key: HashMap::new(),
            by_url: HashMap::new(),
            order: VecDeque::new(),
            pinned: None,
        }
    }

    #[inline]
    fn next_key(&mut self) -> Arc<str> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.seq = self.seq.wrapping_add(1);
        let mut x = self.secret ^ self.seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        let bytes = x.to_le_bytes();
        let mut buf = [0u8; 16];
        for (i, &b) in bytes.iter().enumerate() {
            buf[i * 2] = HEX[(b >> 4) as usize];
            buf[i * 2 + 1] = HEX[(b & 0x0f) as usize];
        }
        Arc::<str>::from(std::str::from_utf8(&buf).unwrap())
    }

    fn register(&mut self, target: &Url, pin: bool) -> Option<Arc<str>> {
        if let Some(existing) = self.by_url.get(target.as_str()).cloned() {
            if pin {
                self.pinned = Some(existing.clone());
            }
            return Some(existing);
        }
        self.register_owned(target.clone(), pin)
    }

    fn register_owned(&mut self, target: Url, pin: bool) -> Option<Arc<str>> {
        if let Some(existing) = self.by_url.get(target.as_str()).cloned() {
            if pin {
                self.pinned = Some(existing.clone());
            }
            return Some(existing);
        }
        self.evict_if_full();
        let key = self.next_key();
        self.by_url.insert(target.as_str().to_owned(), key.clone());
        self.by_key.insert(key.clone(), target);
        self.order.push_back(key.clone());
        if pin {
            self.pinned = Some(key.clone());
        }
        Some(key)
    }

    fn evict_if_full(&mut self) {
        let mut guard_steps = 0usize;
        while self.by_key.len() >= self.max_targets {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if self.pinned.as_deref() == Some(oldest.as_ref()) {
                self.order.push_back(oldest);
                guard_steps += 1;
                if guard_steps >= self.order.len() {
                    break;
                }
                continue;
            }
            if let Some(url) = self.by_key.remove(oldest.as_ref()) {
                self.by_url.remove(url.as_str());
            }
        }
    }

    fn get(&self, key: &str) -> Option<Url> {
        self.by_key.get(key).cloned()
    }
}

struct InlineManifest {
    key: Arc<str>,
    body: Arc<str>,
    is_vod: bool,
}

enum Mode {
    File(std::path::PathBuf),
    LibreTv {
        server: Url,
        session: Session,
    },
    Custom {
        source: Arc<MediaSource>,
        targets: Mutex<TargetStore>,
        inline_manifest: Mutex<Option<InlineManifest>>,
    },
}

struct Route {
    peer: Option<std::net::IpAddr>,
    traffic: Traffic,
    local: Url,
    prefix: String,
    mode: Mode,
    http: ureq::Agent,
    profile: Profile,
    variants: Mutex<Vec<Variant>>,
    prefetch: Option<Prefetch>,
    stop: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl Relay {
    pub fn open(
        server: Url,
        session: Session,
        target: &Url,
        profile: Profile,
    ) -> Result<(Self, Url), Error> {
        session.cookie_for(&server)?;
        Self::spawn(
            Mode::LibreTv { server, session },
            target,
            None,
            profile,
            None,
        )
    }

    pub fn open_headers_with_manifest(
        target: &Url,
        headers: Vec<(String, String)>,
        initial_manifest: Option<String>,
        profile: Profile,
    ) -> Result<(Self, Url), Error> {
        Self::spawn(
            Mode::Custom {
                source: MediaSource::new(target, headers),
                targets: Mutex::new(TargetStore::new(MAX_TARGETS)),
                inline_manifest: Mutex::new(None),
            },
            target,
            initial_manifest,
            profile,
            None,
        )
    }

    pub fn for_tv(request: &crate::playback::Request, receiver: std::net::SocketAddr) -> Result<(Self, Url), Error> {
        let mode = if let Ok(path) = request.url.to_file_path() {
            if !crate::local::allowed(&path, &crate::local::roots()) || !crate::local::supported(&path) {
                return Err(Error::InvalidResponse);
            }
            Mode::File(path)
        } else if request.proxy.is_none() && api::is_valid_http_url(&request.url) {
            Mode::Custom {
                source: MediaSource::new(&request.url, request.headers.clone()),
                targets: Mutex::new(TargetStore::new(MAX_TARGETS)),
                inline_manifest: Mutex::new(None),
            }
        } else {
            return Err(Error::InvalidResponse);
        };
        Self::spawn(mode, &request.url, request.manifest.clone(), Profile::Direct, Some(receiver))
    }

    pub fn variants(&self) -> Vec<Variant> {
        self.route.variants.lock().map(|items| items.clone()).unwrap_or_default()
    }

    pub fn last_error(&self) -> Option<String> {
        self.route.last_error.lock().ok().and_then(|guard| guard.clone())
    }

    pub fn prefetch_stats(&self) -> Option<(u32, u32, u32)> {
        self.route.prefetch.as_ref()?.stats()
    }

    pub fn downloaded(&self) -> u64 {
        self.route.traffic.total()
    }

    pub fn stop(&self) {
        self.route.stop.store(true, Ordering::Relaxed);
        if let Some(prefetch) = &self.route.prefetch {
            prefetch.stop();
        }
    }

    fn spawn(
        mode: Mode,
        target: &Url,
        initial_manifest: Option<String>,
        profile: Profile,
        receiver: Option<std::net::SocketAddr>,
    ) -> Result<(Self, Url), Error> {
        let bind = if let Some(receiver) = receiver {
            let socket = std::net::UdpSocket::bind("0.0.0.0:0").map_err(|_| Error::Network)?;
            socket.connect(receiver).map_err(|_| Error::Network)?;
            std::net::SocketAddr::new(socket.local_addr().map_err(|_| Error::Network)?.ip(), 0)
        } else {
            std::net::SocketAddr::from(([127, 0, 0, 1], 0))
        };
        let listener = Arc::new(Server::http(bind).map_err(|_| Error::Network)?);
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|_| Error::Network)?;
        let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let local = Url::parse(&format!("http://{}/", listener.server_addr()))
            .map_err(|_| Error::Network)?;
        let traffic = Traffic::default();
        let prefetch = match &mode {
            Mode::Custom { source, .. } if receiver.is_none() && !source.headers.is_empty() => {
                Some(Prefetch::new(traffic.clone(), Some(source.clone())))
            }
            Mode::Custom { .. } if matches!(profile, Profile::Vod(_) | Profile::Variant(_)) => {
                Some(Prefetch::new(traffic.clone(), None))
            }
            _ => None,
        };
        let route = Arc::new(Route {
            peer: receiver.map(|address| address.ip()),
            traffic,
            local,
            prefix: format!("/{token}"),
            mode,
            http: api::stream_agent(),
            profile,
            variants: Mutex::new(Vec::new()),
            prefetch,
            stop: AtomicBool::new(false),
            last_error: Mutex::new(None),
        });
        let (entry_key, entry) = route
            .register_entry(target)
            .ok_or(Error::InvalidResponse)?;
        if let (Some(manifest_text), Some(key)) = (initial_manifest, entry_key) {
            let is_vod = manifest_text
                .trim_start_matches('\u{feff}')
                .lines()
                .any(|line| line.trim() == "#EXT-X-ENDLIST");
            if let Some(rewritten) = route.rewrite_custom_manifest(target, &manifest_text) {
                if let Some(prefetch) = &route.prefetch {
                    prefetch.install(&manifest_text, |value| resolve_hls_uri(target, value));
                }
                if let Mode::Custom {
                    inline_manifest, ..
                } = &route.mode
                {
                    if let Ok(mut guard) = inline_manifest.lock() {
                        *guard = Some(InlineManifest {
                            key,
                            body: Arc::from(rewritten),
                            is_vod,
                        });
                    }
                }
            } else {
                return Err(Error::InvalidResponse);
            }
        }
        let relay = Self { route: route.clone() };
        for worker in 0..RELAY_WORKERS {
            let listener = listener.clone();
            let route = route.clone();
            thread::Builder::new()
                .name(format!("libretv-hls-{worker}"))
                .spawn(move || {
                    while !route.stop.load(Ordering::Relaxed) {
                        match listener.recv_timeout(Duration::from_millis(120)) {
                            Ok(Some(request)) => route.serve(request),
                            Ok(None) => {}
                            Err(_) => break,
                        }
                    }
                })
                .map_err(|_| Error::Network)?;
        }
        Ok((relay, entry))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Route {
    fn rewrite_for_playback(
        &self,
        text: &str,
        forward: impl FnMut(&str, &mut String) -> Option<()>,
    ) -> Option<String> {
        if matches!(self.profile, Profile::Vod(_) | Profile::Variant(_)) && text.contains("#EXT-X-STREAM-INF:") {
            let mut variants = text.lines().filter_map(hls_variant_attributes)
                .map(Variant::parse).take(64).collect::<Vec<_>>();
            variants.sort_by_key(|item| (item.height, item.width, item.bitrate));
            variants.dedup();
            *self.variants.lock().ok()? = variants;
        }
        let filtered = match self.profile {
            Profile::Cloud(quality) => cloud_hls_variant(text, quality).ok()?,
            Profile::Variant(wanted) => pin_variant(text, wanted).ok()?,
            Profile::Vod(quality) => cloud_hls_variant(text, quality)
                .unwrap_or_else(|_| handheld_hls_variants(text)),
            Profile::Direct => None,
        };
        rewrite_manifest(filtered.as_deref().unwrap_or(text), forward)
    }

    fn rewrite_custom_manifest(&self, base: &Url, text: &str) -> Option<String> {
        let Mode::Custom { targets, .. } = &self.mode else {
            return None;
        };
        let mut custom_base = self.local.origin().ascii_serialization();
        custom_base.push_str(&self.prefix);
        custom_base.push_str(CUSTOM_PATH);
        let mut guard = targets.lock().ok()?;
        self.rewrite_for_playback(text, |value, dst| {
            let trimmed = value.trim();
            if let Some(existing) = guard.by_url.get(trimmed) {
                dst.push_str(&custom_base);
                dst.push_str(existing);
                return Some(());
            }
            let resolved = resolve_hls_uri(base, trimmed)?;
            let key = guard.register_owned(resolved, false)?;
            dst.push_str(&custom_base);
            dst.push_str(&key);
            Some(())
        })
    }

    fn record_error(&self, message: impl Into<String>) {
        static TRACE_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let clean = api::display_text(&message.into(), 140);
        if clean.is_empty() {
            return;
        }
        if *TRACE_ON.get_or_init(|| std::env::var_os("LIBRETV_TRACE").is_some()) {
            eprintln!("libretv relay-error={clean}");
        }
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = Some(clean);
        }
    }

    fn register_entry(&self, target: &Url) -> Option<(Option<Arc<str>>, Url)> {
        match &self.mode {
            Mode::File(_) => {
                let mut url = self.local.clone();
                url.set_path(&self.prefix);
                Some((None, url))
            }
            Mode::LibreTv { .. } => Some((None, self.local_url(target))),
            Mode::Custom { targets, .. } => {
                let key = targets.lock().ok()?.register(target, true)?;
                let url = self.custom_url(&key)?;
                Some((Some(key), url))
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
        if self.peer.is_some_and(|peer| request.remote_addr().is_none_or(|addr| addr.ip() != peer)) {
            let _ = request.respond(Response::empty(403));
            return;
        }
        let is_head = match request.method() {
            Method::Get => false,
            Method::Head => true,
            _ => {
                let _ = request.respond(Response::empty(405));
                return;
            }
        };
        match &self.mode {
            Mode::File(path) => crate::airplay::serve_file(request, &self.prefix, path),
            Mode::LibreTv { server, session } => {
                self.serve_libretv(request, is_head, server, session)
            }
            Mode::Custom {
                source,
                targets,
                inline_manifest,
            } => self.serve_custom(request, is_head, source, targets, inline_manifest),
        }
    }

    fn serve_libretv(&self, request: Request, is_head: bool, server: &Url, session: &Session) {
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
            self.record_error("LibreTV session expired");
            let _ = request.respond(Response::empty(401));
            return;
        };
        let range = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Range"))
            .map(|header| header.value.as_str().to_owned());
        let incoming = self.fetch_libretv(&remote, cookie, range.as_deref(), is_head);
        let Ok(incoming) = incoming else {
            self.record_error("LibreTV proxy request failed");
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
            self.record_error(format!("LibreTV proxy HTTP {status}"));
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
        if is_head {
            let headers = copy_media_headers(incoming.headers(), manifest, false);
            let length = incoming
                .headers()
                .get("content-length")
                .and_then(|value| value.to_str().ok())
                .and_then(|length| length.parse().ok());
            let _ = request.respond(Response::new(
                StatusCode(status),
                headers,
                std::io::empty(),
                length,
                None,
            )
            .with_chunked_threshold(usize::MAX));
            return;
        }
        if manifest {
            let mut text = String::new();
            let result = self.traffic.count(incoming.into_body().into_reader())
                .take(MANIFEST_LIMIT + 1)
                .read_to_string(&mut text);
            let output = result
                .ok()
                .filter(|size| *size as u64 <= MANIFEST_LIMIT)
                .and_then(|_| {
                    self.rewrite_for_playback(&text, |value, dst| {
                        let target = proxy_target(server, value)?;
                        dst.push_str(self.local_url(&target).as_str());
                        Some(())
                    })
                });
            if let Some(output) = output {
                let bytes = output.into_bytes();
                let len = bytes.len();
                let response = Response::new(
                    StatusCode(200),
                    vec![
                        Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl")
                            .expect("valid header"),
                    ],
                    Cursor::new(bytes),
                    Some(len),
                    None,
                )
                .with_chunked_threshold(usize::MAX);
                let _ = request.respond(response);
            } else {
                self.record_error("Invalid HLS manifest from server");
                let _ = request.respond(Response::empty(502));
            }
            return;
        }
        let headers = copy_media_headers(incoming.headers(), false, range.is_some() && status == 200);
        let length = incoming
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|length| length.parse().ok());
        let body = self.traffic.count(incoming.into_body().into_reader());
        let _ = request.respond(Response::new(
            StatusCode(status),
            headers,
            body,
            length,
            None,
        )
        .with_chunked_threshold(usize::MAX));
    }

    fn fetch_libretv(
        &self,
        remote: &Url,
        cookie: &str,
        range: Option<&str>,
        is_head: bool,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        if is_head {
            let mut call = self.http.head(remote.as_str()).header("Cookie", cookie);
            if let Some(range) = range {
                call = call.header("Range", range);
            }
            let response = call.call()?;
            if !matches!(response.status().as_u16(), 405 | 501) {
                return Ok(response);
            }
        }
        let mut call = self.http.get(remote.as_str()).header("Cookie", cookie);
        if let Some(range) = range {
            call = call.header("Range", range);
        }
        call.call()
    }

    fn serve_custom(
        &self,
        request: Request,
        is_head: bool,
        source: &MediaSource,
        targets: &Mutex<TargetStore>,
        inline_manifest: &Mutex<Option<InlineManifest>>,
    ) {
        let key = request
            .url()
            .strip_prefix(&self.prefix)
            .and_then(|path| path.strip_prefix(CUSTOM_PATH))
            .and_then(|rest| rest.split('?').next());
        let Some(key) = key else {
            let _ = request.respond(Response::empty(404));
            return;
        };
        let cached_manifest = inline_manifest.lock().ok().and_then(|mut guard| {
            let matches = guard.as_ref().is_some_and(|entry| entry.key.as_ref() == key);
            if !matches {
                return None;
            }
            if is_head || guard.as_ref().is_some_and(|entry| entry.is_vod) {
                guard.as_ref().map(|entry| entry.body.clone())
            } else {
                guard.take().map(|entry| entry.body)
            }
        });
        if let Some(body) = cached_manifest {
            let header = Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl")
                .expect("valid header");
            if is_head {
                let _ = request.respond(Response::new(
                    StatusCode(200),
                    vec![header],
                    std::io::empty(),
                    Some(body.len()),
                    None,
                )
                .with_chunked_threshold(usize::MAX));
            } else {
                let len = body.len();
                let owned: Vec<u8> = body.as_bytes().to_vec();
                let _ = request.respond(Response::new(
                    StatusCode(200),
                    vec![header],
                    Cursor::new(owned),
                    Some(len),
                    None,
                )
                .with_chunked_threshold(usize::MAX));
            }
            return;
        }
        let target = targets.lock().ok().and_then(|guard| guard.get(key));
        let Some(target) = target else {
            self.record_error("Media segment key expired");
            let _ = request.respond(Response::empty(404));
            return;
        };
        let range = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Range"))
            .map(|header| header.value.as_str().to_owned());

        if !is_head && range.is_none() {
            if let Some(bytes) = self.prefetch.as_ref().and_then(|prefetch| prefetch.segment(&target)) {
                let size = bytes.len();
                let _ = request.respond(
                    Response::new(
                        StatusCode(200),
                        vec![Header::from_bytes("Content-Type", "video/mp2t").expect("valid header")],
                        Cursor::new(bytes),
                        Some(size),
                        None,
                    )
                    .with_chunked_threshold(usize::MAX),
                );
                return;
            }
        }
        if self.stop.load(Ordering::Relaxed) {
            let _ = request.respond(Response::empty(503));
            return;
        }
        let (current, incoming) =
            match source.fetch(&self.http, &target, range.as_deref(), is_head) {
                Ok(pair) => pair,
                Err(detail) => {
                    self.record_error(detail);
                    let _ = request.respond(Response::empty(502));
                    return;
                }
            };
        let status = incoming.status().as_u16();
        if !(200..=299).contains(&status) {
            let host = current.host_str().unwrap_or("upstream");
            let snippet = read_error_snippet(incoming);
            let detail = match snippet {
                Some(note) => format!("HTTP {status} ({host}): {note}"),
                None => format!("HTTP {status} from {host}"),
            };
            self.record_error(detail);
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
        let strip_accept_ranges = range.is_some() && status == 200;
        let resp_headers = copy_media_headers(incoming.headers(), false, strip_accept_ranges);
        let length = incoming
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|length| length.parse().ok());
        if is_head {
            let _ = request.respond(Response::new(
                StatusCode(status),
                resp_headers,
                std::io::empty(),
                length,
                None,
            )
            .with_chunked_threshold(usize::MAX));
            return;
        }

        if status == 206
            && range.is_some()
            && !content_type.contains("mpegurl")
            && !current.path().to_ascii_lowercase().ends_with(".m3u8")
            && !content_type.contains("json")
            && !content_type.contains("html")
        {
            let body = self.traffic.count(incoming.into_body().into_reader());
            let _ = request.respond(Response::new(
                StatusCode(status),
                resp_headers,
                body,
                length,
                None,
            )
            .with_chunked_threshold(usize::MAX));
            return;
        }

        let mut reader = self.traffic.count(incoming.into_body().into_reader());
        let prefix = read_prefix(&mut reader, PEEK_BYTES);
        match classify_prefix(&prefix, &content_type, current.path()) {
            PrefixKind::Manifest => {
                let mut raw = prefix;
                let remaining = (MANIFEST_LIMIT + 1).saturating_sub(raw.len() as u64);
                let read_ok = reader.take(remaining).read_to_end(&mut raw).is_ok();
                let output = if read_ok && raw.len() as u64 <= MANIFEST_LIMIT {
                    String::from_utf8(raw).ok().and_then(|text| {
                        let rewritten = self.rewrite_custom_manifest(&current, &text)?;
                        if let Some(prefetch) = &self.prefetch {
                            prefetch.install(&text, |value| resolve_hls_uri(&current, value));
                        }
                        Some(rewritten)
                    })
                } else {
                    None
                };
                if let Some(output) = output {
                    let bytes = output.into_bytes();
                    let len = bytes.len();
                    let response = Response::new(
                        StatusCode(200),
                        vec![
                            Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl")
                                .expect("valid header"),
                        ],
                        Cursor::new(bytes),
                        Some(len),
                        None,
                    )
                    .with_chunked_threshold(usize::MAX);
                    let _ = request.respond(response);
                } else {
                    self.record_error("Manifest parse/rewrite failed");
                    let _ = request.respond(Response::empty(502));
                }
            }
            PrefixKind::ErrorPayload => {
                let mut raw = prefix;
                let _ = reader.take(512).read_to_end(&mut raw);
                let host = current.host_str().unwrap_or("upstream");
                let note = extract_error_note(&raw).unwrap_or_else(|| "non-media response".into());
                self.record_error(format!("{host}: {note}"));
                let _ = request.respond(Response::empty(502));
            }
            PrefixKind::Media => {
                let body = Cursor::new(prefix).chain(reader);
                let _ = request.respond(Response::new(
                    StatusCode(status),
                    resp_headers,
                    body,
                    length,
                    None,
                )
                .with_chunked_threshold(usize::MAX));
            }
        }
    }
}

pub(crate) struct MediaSource {
    origin: Url,
    headers: Vec<(String, String)>,
}

impl MediaSource {
    fn new(origin: &Url, headers: Vec<(String, String)>) -> Arc<Self> {
        Arc::new(Self {
            origin: origin.clone(),
            headers,
        })
    }

    fn can_send(&self, name: &str, destination: &Url) -> bool {
        if name.eq_ignore_ascii_case("authorization") {
            return self.origin.origin() == destination.origin();
        }
        if name.eq_ignore_ascii_case("cookie") {
            return (self.origin.scheme() != "https" || destination.scheme() == "https")
                && cookie_allowed_for(&self.origin, destination);
        }
        true
    }

    pub(crate) fn fetch(
        &self,
        http: &ureq::Agent,
        target: &Url,
        range: Option<&str>,
        is_head: bool,
    ) -> Result<(Url, ureq::http::Response<ureq::Body>), String> {
        if is_head {
            let (url, response) = self.follow(http, target, range, true)?;
            if !matches!(response.status().as_u16(), 400 | 403 | 405 | 501) {
                return Ok((url, response));
            }
        }
        self.follow(http, target, range, false)
    }

    fn follow(
        &self,
        http: &ureq::Agent,
        target: &Url,
        range: Option<&str>,
        is_head: bool,
    ) -> Result<(Url, ureq::http::Response<ureq::Body>), String> {
        let mut current = target.clone();
        for _ in 0..6 {
            let mut call = if is_head {
                http.head(current.as_str())
            } else {
                http.get(current.as_str())
            };
            for (name, value) in &self.headers {
                if self.can_send(name, &current) {
                    call = call.header(name.as_str(), value.as_str());
                }
            }
            if let Some(range) = range {
                call = call.header("Range", range);
            }
            let response = call.header("Accept-Encoding", "identity").call().map_err(|err| {
                let host = current.host_str().unwrap_or("upstream");
                if matches!(err, ureq::Error::Timeout(_)) {
                    format!("Timeout connecting to {host}")
                } else {
                    format!("Network error from {host}")
                }
            })?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let next = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|loc| current.join(loc).ok())
                    .and_then(|url| api::http_url(url.as_str()))
                    .ok_or_else(|| "Invalid redirect Location".to_owned())?;
                current = next;
                continue;
            }
            return Ok((current, response));
        }
        Err("Too many redirects".to_owned())
    }
}

fn copy_media_headers(
    headers: &ureq::http::HeaderMap,
    force_m3u8: bool,
    strip_accept_ranges: bool,
) -> Vec<Header> {
    let mut out: Vec<Header> = ["Content-Type", "Accept-Ranges", "Content-Range"]
        .into_iter()
        .filter_map(|name| {
            if strip_accept_ranges && name.eq_ignore_ascii_case("Accept-Ranges") {
                return Header::from_bytes("Accept-Ranges", "none").ok();
            }
            if force_m3u8 && name.eq_ignore_ascii_case("Content-Type") {
                return Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl").ok();
            }
            headers
                .get(name)
                .and_then(|value| Header::from_bytes(name, value.as_bytes()).ok())
        })
        .collect();
    if strip_accept_ranges
        && !out
            .iter()
            .any(|header| header.field.equiv("Accept-Ranges"))
    {
        if let Ok(header) = Header::from_bytes("Accept-Ranges", "none") {
            out.push(header);
        }
    }
    if force_m3u8
        && !out
            .iter()
            .any(|header| header.field.equiv("Content-Type"))
    {
        if let Ok(header) = Header::from_bytes("Content-Type", "application/vnd.apple.mpegurl") {
            out.push(header);
        }
    }
    out
}

fn read_prefix(reader: &mut impl Read, limit: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(limit);
    let mut chunk = [0u8; PEEK_BYTES];
    while buf.len() < limit {
        let want = (limit - buf.len()).min(chunk.len());
        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(read_len) => buf.extend_from_slice(&chunk[..read_len]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrefixKind {
    Manifest,
    ErrorPayload,
    Media,
}

fn classify_prefix(prefix: &[u8], content_type: &str, path: &str) -> PrefixKind {
    let stripped = strip_bom_and_ws(prefix);
    if stripped.starts_with(b"#EXTM3U") {
        return PrefixKind::Manifest;
    }
    let lower_path = path.to_ascii_lowercase();
    let looks_manifest_url = content_type.contains("mpegurl")
        || lower_path.ends_with(".m3u8")
        || lower_path.contains("/api/streaming");
    let looks_text_error = content_type.contains("json")
        || content_type.contains("html")
        || content_type.starts_with("text/");
    if stripped.starts_with(b"{")
        && (looks_manifest_url || looks_text_error || looks_json_error(stripped))
    {
        return PrefixKind::ErrorPayload;
    }
    if stripped.starts_with(b"<")
        && (looks_manifest_url
            || content_type.contains("html")
            || starts_with_ignore_ascii_case(stripped, b"<!doctype")
            || starts_with_ignore_ascii_case(stripped, b"<html"))
    {
        return PrefixKind::ErrorPayload;
    }
    PrefixKind::Media
}

fn strip_bom_and_ws(bytes: &[u8]) -> &[u8] {
    let without_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let first = without_bom
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(without_bom.len());
    &without_bom[first..]
}

fn looks_json_error(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    text.contains("\"errno\"")
        || text.contains("\"error_code\"")
        || text.contains("\"error_msg\"")
        || text.contains("\"status\"")
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn read_error_snippet(response: ureq::http::Response<ureq::Body>) -> Option<String> {
    let mut raw = Vec::new();
    let _ = response
        .into_body()
        .into_reader()
        .take(512)
        .read_to_end(&mut raw);
    extract_error_note(&raw)
}

fn extract_error_note(raw: &[u8]) -> Option<String> {
    let trimmed = strip_bom_and_ws(raw);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(b"{") {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(trimmed) {
            let code = value
                .get("errno")
                .or_else(|| value.get("error_code"))
                .or_else(|| value.get("code"))
                .and_then(serde_json::Value::as_i64);
            let msg = value
                .get("errmsg")
                .or_else(|| value.get("error_msg"))
                .or_else(|| value.get("message"))
                .and_then(serde_json::Value::as_str);
            match (code, msg) {
                (Some(code_val), Some(msg_val)) if !msg_val.trim().is_empty() => {
                    return Some(api::display_text(&format!("code={code_val} {msg_val}"), 96));
                }
                (Some(code_val), _) => return Some(format!("code={code_val}")),
                (None, Some(msg_val)) if !msg_val.trim().is_empty() => {
                    return Some(api::display_text(msg_val, 96));
                }
                _ => {}
            }
        }
    }
    let text = String::from_utf8_lossy(trimmed);
    let first_line = text.lines().next().unwrap_or_default().trim();
    (!first_line.is_empty()).then(|| api::display_text(first_line, 80))
}

fn resolve_hls_uri(base: &Url, value: &str) -> Option<Url> {
    if value.len() > 12_288 {
        return None;
    }
    let trimmed = value.trim();
    let parsed = if trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        Url::parse(trimmed).ok()?
    } else {
        base.join(trimmed).ok()?
    };
    api::is_valid_http_url(&parsed).then_some(parsed)
}

pub(crate) fn cookie_allowed_for(initial: &Url, current: &Url) -> bool {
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

pub(crate) fn can_rewrite_manifest(base: &Url, text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if !trimmed.starts_with("#EXTM3U") {
        return false;
    }
    for line in trimmed.lines().map(str::trim) {
        if line.starts_with("#EXT") {
            let mut rest = line;
            while let Some((_, after)) = rest.split_once("URI=\"") {
                let Some((value, suffix)) = after.split_once('"') else {
                    return false;
                };
                if resolve_hls_uri(base, value).is_none() {
                    return false;
                }
                rest = suffix;
            }
        } else if !line.is_empty() && !line.starts_with('#') && resolve_hls_uri(base, line).is_none()
        {
            return false;
        }
    }
    true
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

fn hls_attribute<'text>(attributes: &'text str, key: &str) -> Option<&'text str> {
    let mut in_quotes = false;
    attributes
        .split(|character| match character {
            '"' => {
                in_quotes = !in_quotes;
                false
            }
            ',' => !in_quotes,
            _ => false,
        })
        .find_map(|attribute| attribute.trim().strip_prefix(key))
}

fn hls_resolution(attributes: &str) -> Option<(u32, u32)> {
    let resolution = hls_attribute(attributes, "RESOLUTION=")?;
    let (width, height) = resolution.split_once('x')?;
    let (width, height) = (width.parse::<u32>().ok()?, height.parse::<u32>().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn hls_variant_attributes(line: &str) -> Option<&str> {
    line.trim().strip_prefix("#EXT-X-STREAM-INF:")
}

fn pin_variant(text: &str, wanted: Variant) -> Result<Option<String>, Error> {
    let mut entries = text.lines().filter_map(hls_variant_attributes).peekable();
    if entries.peek().is_none() {
        return Ok(None);
    }
    let chosen = entries.position(|attributes| Variant::parse(attributes) == wanted)
        .ok_or(Error::InvalidResponse)?;
    Ok(Some(filter_hls_variants(text, |index, _| index == chosen)))
}

pub(crate) fn cloud_hls_variant(text: &str, quality: Quality) -> Result<Option<String>, Error> {
    if quality == Quality::Original { return Err(Error::InvalidResponse); }
    let mut variants = 0;
    let selected = text
        .lines()
        .filter_map(hls_variant_attributes)
        .enumerate()
        .filter_map(|(index, attributes)| {
            variants += 1;
            let (width, height) = hls_resolution(attributes).unwrap_or_default();
            if !quality.allows_size(width, height) {
                return None;
            }
            let bitrate = hls_attribute(attributes, "BANDWIDTH=")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            let codecs = hls_attribute(attributes, "CODECS=").unwrap_or_default();
            let compatible = !["hvc1", "hev1", "av01", "vp09"]
                .iter()
                .any(|codec| codecs.contains(codec));
            let score = (
                width > 0 && width.max(height) <= 1920 && width.min(height) <= 1080,
                compatible,
                u64::from(width) * u64::from(height),
                std::cmp::Reverse(bitrate),
            );
            Some((index, score))
        })
        .max_by_key(|(_, score)| *score);
    if variants == 0 {
        return Ok(None);
    }
    let (selected, _) = selected.ok_or(Error::InvalidResponse)?;
    if variants == 1 {
        return Ok(None);
    }
    Ok(Some(filter_hls_variants(text, |index, _| index == selected)))
}

fn handheld_hls_resolution(attributes: &str) -> bool {
    hls_resolution(attributes).is_some_and(|(width, height)| fits_handheld(width, height))
}

fn handheld_hls_variants(text: &str) -> Option<String> {
    let mut any_fit = false;
    let mut all_fit = true;
    for attributes in text.lines().filter_map(hls_variant_attributes) {
        if handheld_hls_resolution(attributes) {
            any_fit = true;
        } else {
            all_fit = false;
        }
    }
    if !any_fit || all_fit {
        return None;
    }
    Some(filter_hls_variants(text, |_, attributes| handheld_hls_resolution(attributes)))
}

fn filter_hls_variants(text: &str, keep: impl Fn(usize, &str) -> bool) -> String {
    let mut index = 0;
    let mut output = String::with_capacity(text.len());
    let mut skip_uri = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(attributes) = hls_variant_attributes(line) {
            skip_uri = !keep(index, attributes);
            index += 1;
            if skip_uri {
                continue;
            }
        } else if skip_uri && !trimmed.is_empty() && !trimmed.starts_with('#') {
            skip_uri = false;
            continue;
        }
        output.push_str(line);
        output.push('\n');
    }
    output
}

pub(crate) fn offline_variant(base: &Url, text: &str) -> Option<Url> {
    if text.contains("#EXT-X-SESSION-KEY") || text.contains("#EXT-X-KEY") {
        return None;
    }
    let filtered = handheld_hls_variants(text);
    let mut expect_url = false;
    for line in filtered.as_deref().unwrap_or(text).lines().map(str::trim) {
        if let Some(attributes) = hls_variant_attributes(line) {
            expect_url = !attributes.contains("AUDIO=");
        } else if expect_url && !line.is_empty() && !line.starts_with('#') {
            return resolve_hls_uri(base, line);
        }
    }
    None
}

fn rewrite_manifest(
    text: &str,
    mut route: impl FnMut(&str, &mut String) -> Option<()>,
) -> Option<String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if !trimmed.starts_with("#EXTM3U") {
        return None;
    }
    let mut result = String::with_capacity(trimmed.len().saturating_mul(2));
    for line in trimmed.lines().map(str::trim) {
        if line.starts_with("#EXT") {
            let mut rest = line;
            while let Some((before, after)) = rest.split_once("URI=\"") {
                let (value, suffix) = after.split_once('"')?;
                result.push_str(before);
                result.push_str("URI=\"");
                route(value, &mut result)?;
                result.push('"');
                rest = suffix;
            }
            result.push_str(rest);
        } else if !line.is_empty() && !line.starts_with('#') {
            route(line, &mut result)?;
        } else {
            result.push_str(line);
        }
        result.push('\n');
        if result.len() as u64 > MANIFEST_LIMIT * 6 {
            return None;
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_credentials_are_checked_for_every_segment_and_redirect() {
        let base = Url::parse("https://pan.baidu.com/video").unwrap();
        let source = MediaSource::new(&base, Vec::new());
        let cdn = Url::parse("https://file.baidupcs.com/a.ts").unwrap();
        assert!(source.can_send("Cookie", &cdn));
        assert!(!source.can_send("Authorization", &cdn));
        assert!(!source.can_send("cookie", &Url::parse("http://pan.baidu.com/a").unwrap()));
        let other = Url::parse("https://pan.baidu.com.other.test/video").unwrap();
        assert!(!source.can_send("COOKIE", &other));
        assert!(source.can_send("User-Agent", &other));
    }

    #[test]
    fn cloud_segments_overlap_preserve_headers_and_fall_back_after_rate_limit() {
        let upstream = Server::http("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/vod.m3u8", upstream.server_addr())).unwrap();
        let manifest = "#EXTM3U\n#EXTINF:2,\nfirst.ts\n#EXTINF:2,\nnext.ts\n#EXTINF:2,\nlast.ts\n#EXT-X-ENDLIST\n";
        let headers = vec![
            ("Cookie".into(), "fixture=yes".into()),
            ("Referer".into(), "https://example.test/".into()),
            ("User-Agent".into(), "CineBox-test".into()),
        ];
        let (relay, entry) = Relay::open_headers_with_manifest(
            &base, headers, Some(manifest.into()), Profile::Direct,
        ).unwrap();
        let http = api::agent(Duration::from_secs(5));
        let playlist = http.get(entry.as_str()).call().unwrap()
            .into_body().read_to_string().unwrap();
        let links: Vec<_> = playlist.lines().filter(|line| line.starts_with("http")).collect();
        assert_eq!(links.len(), 3);
        let receive = || {
            let request = upstream.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            for (name, expected) in [
                ("Cookie", "fixture=yes"),
                ("Referer", "https://example.test/"),
                ("User-Agent", "CineBox-test"),
            ] {
                assert!(request.headers().iter().any(|header| {
                    header.field.equiv(name) && header.value.as_str() == expected
                }));
            }
            request
        };
        let get = |url: &str| http.get(url).call().unwrap().into_body().read_to_vec().unwrap();
        let bytes = vec![0x47; 188 * 3];
        thread::scope(|scope| {
            let first = scope.spawn(|| get(links[0]));
            let mut requests = [receive(), receive(), receive()];
            requests.sort_by(|left, right| left.url().cmp(right.url()));
            let [current, last, next] = requests;
            assert_eq!(current.url(), "/first.ts");
            assert_eq!(next.url(), "/next.ts");
            assert_eq!(last.url(), "/last.ts");
            next.respond(Response::from_data(bytes.clone())).unwrap();
            last.respond(Response::empty(429)).unwrap();
            current.respond(Response::from_data(bytes.clone())).unwrap();
            assert_eq!(first.join().unwrap(), bytes);
            assert_eq!(get(links[1]), bytes);
            let fallback = scope.spawn(|| get(links[2]));
            let retry = receive();
            assert_eq!(retry.url(), "/last.ts");
            retry.respond(Response::from_data(bytes.clone())).unwrap();
            assert_eq!(fallback.join().unwrap(), bytes);
        });
        assert_eq!(relay.prefetch_stats().unwrap().0, 1);
        assert_eq!(relay.downloaded(), (bytes.len() * 3) as u64);
    }

    #[test]
    fn manual_variant_survives_reordering_and_rejects_a_missing_track() {
        let audio = "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"audio.m3u8\"\n";
        let high = "#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=1280x720,AUDIO=\"a\"\nhd.m3u8\n";
        let low = "#EXT-X-STREAM-INF:BANDWIDTH=900,RESOLUTION=854x480\nlow.m3u8\n";
        let choice = Variant::parse("BANDWIDTH=1000,RESOLUTION=1280x720");
        for master in [format!("#EXTM3U\n{audio}{high}{low}"), format!("#EXTM3U\n{audio}{low}{high}")] {
            let filtered = pin_variant(&master, choice).unwrap().unwrap();
            assert!(filtered.contains("hd.m3u8") && filtered.contains("audio.m3u8"));
            assert!(!filtered.contains("low.m3u8"));
        }
        assert!(pin_variant(low, choice).is_err());
        assert!(pin_variant("#EXTM3U\n#EXTINF:1,\nclip.ts\n", choice).unwrap().is_none());
    }

    #[test]
    fn cloud_master_pins_one_compatible_track_and_retains_audio() {
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"main\",URI=\"audio.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=3840x2160\n4k.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=1920x1080\n1080.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=700000,RESOLUTION=1280x720,CODECS=\"hvc1,mp4a\"\nhevc.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=4800000,RESOLUTION=1280x720,AUDIO=\"main\"\n720.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=854x480,AUDIO=\"main\"\n480.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=100000\nunknown.m3u8\n",
        );
        for (quality, expected) in [(Quality::Smooth480, "480.m3u8"), (Quality::Hd720, "720.m3u8")] {
            let filtered = cloud_hls_variant(master, quality).unwrap().unwrap();
            assert_eq!(filtered.matches("#EXT-X-STREAM-INF:").count(), 1);
            assert!(filtered.contains("audio.m3u8"));
            assert_eq!(filtered.lines().last(), Some(expected));
            assert!(cloud_hls_variant(&filtered, quality).unwrap().is_none());
        }
        let full_hd = cloud_hls_variant(master, Quality::Full1080).unwrap().unwrap();
        assert!(full_hd.contains("1080.m3u8") && !full_hd.contains("4k.m3u8"));
        assert!(cloud_hls_variant(master, Quality::Original).is_err());
    }

    #[test]
    fn cloud_master_rejects_only_oversize_tracks_and_preserves_media_segments() {
        let high = "#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1080x1920\nhigh.m3u8\n";
        assert!(cloud_hls_variant(high, Quality::Hd720).is_err());
        let media = "#EXTM3U\n#EXTINF:2,\nclip.ts\n#EXT-X-ENDLIST\n";
        assert!(cloud_hls_variant(media, Quality::Smooth480).unwrap().is_none());
        let unknown = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=4000000\nbig.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nsmall.m3u8\n";
        let filtered = cloud_hls_variant(unknown, Quality::Smooth480).unwrap().unwrap();
        assert!(filtered.contains("small.m3u8") && !filtered.contains("big.m3u8"));
    }

    #[test]
    fn filters_high_hls_variants_before_gstreamer_sees_misleading_bitrates() {
        let base = Url::parse("https://example.test/master.m3u8").unwrap();
        let manifest = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"stereo\",NAME=\"Main\",URI=\"audio.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=404,RESOLUTION=1920x1080\n",
            "1080p.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1700000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=960x540,AUDIO=\"stereo\"\n",
            "540p.m3u8?auth=test\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=854x480\n",
            "480p.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=700000\n",
            "unknown.m3u8\n",
        );
        let (_relay, entry) =
            Relay::open_headers_with_manifest(&base, vec![], Some(manifest.into()), Profile::Vod(Quality::Smooth480)).unwrap();
        let mut playlist = String::new();
        api::agent(Duration::from_secs(5))
            .get(entry.as_str())
            .call()
            .unwrap()
            .into_body()
            .into_reader()
            .read_to_string(&mut playlist)
            .unwrap();
        assert!(!playlist.contains("RESOLUTION=960x540"));
        assert!(playlist.contains("RESOLUTION=854x480"));
        assert!(playlist.contains("NAME=\"Main\",URI=\"http://127.0.0.1:"));
        assert_eq!(playlist.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert!(!playlist.contains("1920x1080"));
        assert!(!playlist.contains("BANDWIDTH=700000"));
    }

    #[test]
    fn leaves_single_high_and_media_playlists_unchanged() {
        for manifest in [
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=404,RESOLUTION=1920x1080\n1080p.m3u8\n",
            "#EXTM3U\n#EXTINF:2.0,\nsegment.ts\n#EXT-X-ENDLIST\n",
        ] {
            assert!(handheld_hls_variants(manifest).is_none());
        }
    }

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
        let output = rewrite_manifest(&text, |value, dst| {
            proxy_target(&server, value)?;
            dst.push_str("http://127.0.0.1/local/segment");
            Some(())
        })
        .unwrap();
        assert_eq!(output.matches("127.0.0.1").count(), 2);
        assert!(rewrite_manifest(&text, |_, _| None).is_none());
    }

    #[test]
    fn rewrites_bom_and_leading_blank_manifest() {
        let raw = "\u{feff}\r\n\n#EXTM3U\r\n#EXT-X-VERSION:3\r\n#EXTINF:4.0,\r\nseg0.ts\r\n";
        let out = rewrite_manifest(raw, |value, dst| {
            dst.push_str("http://127.0.0.1/");
            dst.push_str(value);
            Some(())
        })
        .unwrap();
        assert!(out.starts_with("#EXTM3U\n"));
        assert!(out.contains("http://127.0.0.1/seg0.ts\n"));
    }

    #[test]
    fn target_store_evicts_fifo_and_preserves_pinned_entry() {
        let mut store = TargetStore::new(3);
        let entry = Url::parse("https://pan.baidu.com/api/streaming?path=/a.mp4").unwrap();
        let seg0 = Url::parse("https://cdn.baidupcs.com/seg0.ts").unwrap();
        let seg1 = Url::parse("https://cdn.baidupcs.com/seg1.ts").unwrap();
        let seg2 = Url::parse("https://cdn.baidupcs.com/seg2.ts").unwrap();
        let key_entry = store.register(&entry, true).unwrap();
        let key0 = store.register(&seg0, false).unwrap();
        let key1 = store.register(&seg1, false).unwrap();
        assert_eq!(store.register(&seg0, false).unwrap(), key0);
        let key2 = store.register(&seg2, false).unwrap();
        assert_eq!(store.get(&key_entry).as_ref(), Some(&entry));
        assert!(store.get(&key0).is_none());
        assert_eq!(store.get(&key1).as_ref(), Some(&seg1));
        assert_eq!(store.get(&key2).as_ref(), Some(&seg2));
    }

    #[test]
    fn serves_inline_manifest_head_and_large_playlist_without_evicting_seg0() {
        let base = Url::parse("https://pan.baidu.com/api/streaming?path=/movie.mp4").unwrap();
        let mut manifest = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
        for idx in 0..2600 {
            manifest.push_str(&format!(
                "#EXTINF:4.0,\nhttps://cdn.baidupcs.com/seg_{idx}.ts\n"
            ));
        }
        let (_relay, entry) =
            Relay::open_headers_with_manifest(&base, vec![], Some(manifest), Profile::Direct).unwrap();
        let http = api::agent(Duration::from_secs(5));
        let head = http.head(entry.as_str()).call().unwrap();
        assert_eq!(head.status().as_u16(), 200);
        let head_len: usize = head
            .headers()
            .get("content-length")
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let get = http.get(entry.as_str()).call().unwrap();
        assert_eq!(get.status().as_u16(), 200);
        let mut body = String::new();
        get.into_body()
            .into_reader()
            .read_to_string(&mut body)
            .unwrap();
        assert_eq!(body.len(), head_len);
        let seg_lines: Vec<&str> = body
            .lines()
            .filter(|line| line.starts_with("http://127.0.0.1"))
            .collect();
        assert_eq!(seg_lines.len(), 2600);
        assert_ne!(seg_lines[0], seg_lines[2599]);
    }

    #[test]
    fn classifies_binary_ts_on_streaming_path_as_media_and_json_as_error() {
        let ts_bytes = [0x47u8, 0x40, 0x00, 0x10, 0x00, 0xFF];
        assert_eq!(
            classify_prefix(&ts_bytes, "application/octet-stream", "/api/streaming"),
            PrefixKind::Media
        );
        let json_bytes = br#"{"errno":133,"adToken":"abc","ltime":15}"#;
        assert_eq!(
            classify_prefix(json_bytes, "application/json", "/api/streaming"),
            PrefixKind::ErrorPayload
        );
        let bom_m3u8 = b"\xEF\xBB\xBF#EXTM3U\n#EXTINF:2,\na.ts\n";
        assert_eq!(
            classify_prefix(bom_m3u8, "application/octet-stream", "/api/streaming"),
            PrefixKind::Manifest
        );
    }

    #[test]
    fn head_403_falls_back_to_get_and_range_200_strips_accept_ranges() {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let addr = server.server_addr();
        let upstream_url = Url::parse(&format!("http://{addr}/video.ts?range=0-15")).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let server_bg = server.clone();
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(Some(req)) = server_bg.recv_timeout(Duration::from_millis(50)) {
                    if *req.method() == Method::Head {
                        let _ = req.respond(Response::empty(403));
                    } else {
                        let body = vec![0x47u8; 32];
                        let resp = Response::new(
                            StatusCode(200),
                            vec![
                                Header::from_bytes("Content-Type", "application/octet-stream")
                                    .unwrap(),
                                Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
                            ],
                            Cursor::new(body.clone()),
                            Some(body.len()),
                            None,
                        );
                        let _ = req.respond(resp);
                    }
                }
            }
        });
        let (_relay, entry) = Relay::open_headers_with_manifest(
            &upstream_url,
            vec![("User-Agent".into(), "pan.baidu.com".into())],
            None,
            Profile::Direct,
        )
        .unwrap();
        let http = api::agent(Duration::from_secs(5));
        let head = http.head(entry.as_str()).call().unwrap();
        assert_eq!(head.status().as_u16(), 200);
        let ranged = http
            .get(entry.as_str())
            .header("Range", "bytes=10-20")
            .call()
            .unwrap();
        assert_eq!(ranged.status().as_u16(), 200);
        assert_eq!(
            ranged
                .headers()
                .get("accept-ranges")
                .and_then(|v| v.to_str().ok()),
            Some("none")
        );
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn vod_inline_manifest_stays_cached_while_live_manifest_refreshes_upstream() {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let addr = server.server_addr().to_ip().unwrap();
        let upstream_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let saw_cookie = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let server_bg = server.clone();
        let hits_bg = upstream_hits.clone();
        let cookie_bg = saw_cookie.clone();
        let stop_bg = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(Some(req)) = server_bg.recv_timeout(Duration::from_millis(50)) {
                    hits_bg.fetch_add(1, Ordering::Relaxed);
                    if req
                        .headers()
                        .iter()
                        .any(|h| h.field.equiv("Cookie") && h.value.as_str().contains("BDUSS=vip"))
                    {
                        cookie_bg.store(true, Ordering::Relaxed);
                    }
                    if req.url() == "/vod.m3u8" {
                        let _ = req.respond(Response::empty(500));
                    } else {
                        let grown = format!(
                            "#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts\n#EXTINF:4.0,\nhttp://{addr}/seg1.ts\n#EXTINF:4.0,\nhttp://{addr}/seg2.ts\n#EXT-X-ENDLIST\n"
                        );
                        let _ = req.respond(Response::from_string(grown));
                    }
                }
            }
        });

        let http = api::agent(Duration::from_secs(5));
        let vod_url = Url::parse(&format!("http://{addr}/vod.m3u8")).unwrap();
        let vod_manifest =
            format!("#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts\n#EXT-X-ENDLIST\n");
        let (_vod_relay, vod_entry) =
            Relay::open_headers_with_manifest(&vod_url, vec![], Some(vod_manifest), Profile::Direct).unwrap();
        assert_eq!(http.head(vod_entry.as_str()).call().unwrap().status().as_u16(), 200);
        for _ in 0..2 {
            let resp = http.get(vod_entry.as_str()).call().unwrap();
            assert_eq!(resp.status().as_u16(), 200);
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        let live_url = Url::parse(&format!("http://{addr}/live.m3u8")).unwrap();
        let live_manifest = format!(
            "#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts\n#EXTINF:4.0,\nhttp://{addr}/seg1.ts\n"
        );
        let (_live_relay, live_entry) = Relay::open_headers_with_manifest(
            &live_url,
            vec![("Cookie".into(), "BDUSS=vip".into())],
            Some(live_manifest),
            Profile::Direct,
        )
        .unwrap();

        assert_eq!(http.head(live_entry.as_str()).call().unwrap().status().as_u16(), 200);
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        let mut first_body = String::new();
        http.get(live_entry.as_str())
            .call()
            .unwrap()
            .into_body()
            .into_reader()
            .read_to_string(&mut first_body)
            .unwrap();
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
        let first_urls: Vec<&str> = first_body
            .lines()
            .filter(|line| line.starts_with("http://127.0.0.1"))
            .collect();
        assert_eq!(first_urls.len(), 2);

        let mut second_body = String::new();
        http.get(live_entry.as_str())
            .call()
            .unwrap()
            .into_body()
            .into_reader()
            .read_to_string(&mut second_body)
            .unwrap();
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 1);
        assert!(saw_cookie.load(Ordering::Relaxed));
        let second_urls: Vec<&str> = second_body
            .lines()
            .filter(|line| line.starts_with("http://127.0.0.1"))
            .collect();
        assert_eq!(second_urls.len(), 3);
        assert_eq!(second_urls[0], first_urls[0]);
        assert_eq!(second_urls[1], first_urls[1]);
        assert_ne!(second_urls[2], first_urls[1]);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    #[ignore]
    fn perf_bench_relay_rewrite_1000_segments() {
        use std::time::Instant;
        let mut manifest = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:1\n");
        for i in 0..1000 {
            manifest.push_str(&format!("#EXTINF:6.0,\nhttps://cdn.example.test/seg_{i}.ts\n"));
        }
        manifest.push_str("#EXT-X-ENDLIST\n");
        let base = Url::parse("https://cdn.example.test/live/index.m3u8").unwrap();
        let route = Route {
            peer: None,
            traffic: Default::default(),
            local: Url::parse("http://127.0.0.1:18080/r/").unwrap(),
            prefix: "/r".to_owned(),
            mode: Mode::Custom {
                source: MediaSource::new(&base, Vec::new()),
                targets: Mutex::new(TargetStore::new(MAX_TARGETS)),
                inline_manifest: Mutex::new(None),
            },
            http: api::stream_agent(),
            profile: Profile::Vod(Quality::Smooth480),
            variants: Mutex::new(Vec::new()),
            prefetch: None,
            stop: AtomicBool::new(false),
            last_error: Mutex::new(None),
        };
        let t0 = Instant::now();
        let mut total_bytes = 0usize;
        for _ in 0..20 {
            let rewritten = route.rewrite_custom_manifest(&base, &manifest).unwrap();
            total_bytes += rewritten.len();
        }
        let rewrite_elapsed = t0.elapsed();

        let inline = InlineManifest {
            key: Arc::<str>::from("k0"),
            body: Arc::from(manifest),
            is_vod: true,
        };
        let t1 = Instant::now();
        for _ in 0..2000 {
            let cloned = inline.body.clone();
            total_bytes = total_bytes.wrapping_add(cloned.len());
            std::hint::black_box(&cloned);
        }
        let inline_elapsed = t1.elapsed();
        std::hint::black_box(total_bytes);
        eprintln!(
            "BENCH relay_rewrite_1000seg_20x: {:?} ({:.3} ms/playlist)",
            rewrite_elapsed,
            rewrite_elapsed.as_secs_f64() * 1000.0 / 20.0
        );
        eprintln!(
            "BENCH relay_inline_manifest_2000x: {:?} ({:.3} us/op)",
            inline_elapsed,
            inline_elapsed.as_secs_f64() * 1_000_000.0 / 2000.0
        );
    }
}
