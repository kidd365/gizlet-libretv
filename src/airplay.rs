use crate::{api, playback::Request, relay::Relay, session::Mode, App};
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Response, StatusCode};

const VIDEO_SERVICE: &str = "_airplay._tcp.local.";
const SEARCH_TIME: Duration = Duration::from_secs(6);

#[derive(PartialEq, Eq)]
pub struct Television {
    service: String,
    pub name: String,
    pub peer: SocketAddr,
}

impl Television {
    fn resolve(info: &ResolvedService) -> Option<Self> {
        if info.get_port() == 0 || !info.ty_domain.eq_ignore_ascii_case(VIDEO_SERVICE) {
            return None;
        }
        let ip = info
            .get_addresses_v4()
            .into_iter()
            .filter(|ip| ip.is_private() || ip.is_link_local())
            .min_by_key(|ip| (ip.is_link_local(), *ip))?;
        let service = info.get_fullname().to_owned();
        let name = api::display_text(&mdns_sd::instance_name_unescaped(&service), 64);
        Some(Self {
            name: if name.is_empty() {
                ip.to_string()
            } else {
                name
            },
            service,
            peer: SocketAddr::new(ip.into(), info.get_port()),
        })
    }
}

struct Browser {
    daemon: ServiceDaemon,
    events: mdns_sd::Receiver<ServiceEvent>,
    deadline: Instant,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(VIDEO_SERVICE);
        let _ = self.daemon.shutdown();
    }
}

#[derive(Default)]
pub struct Discovery {
    browser: Option<Browser>,
    pub devices: Vec<Television>,
    pub failed: bool,
}

impl Discovery {
    pub fn start() -> Self {
        let browser = ServiceDaemon::new().and_then(|daemon| match daemon.browse(VIDEO_SERVICE) {
            Ok(events) => Ok(Browser {
                daemon,
                events,
                deadline: Instant::now() + SEARCH_TIME,
            }),
            Err(error) => {
                let _ = daemon.shutdown();
                Err(error)
            }
        });
        Self {
            failed: browser.is_err(),
            browser: browser.ok(),
            devices: Vec::new(),
        }
    }

    pub fn searching(&self) -> bool {
        self.browser.is_some()
    }

    fn update(&mut self, event: ServiceEvent) -> bool {
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let Some(tv) = Television::resolve(&info) else {
                    return false;
                };
                if let Some(current) = self
                    .devices
                    .iter_mut()
                    .find(|item| item.peer == tv.peer || item.service == tv.service)
                {
                    if *current == tv {
                        return false;
                    }
                    *current = tv;
                } else if self.devices.len() < 64 {
                    self.devices.push(tv);
                } else {
                    return false;
                }
                true
            }
            ServiceEvent::ServiceRemoved(_, service) => {
                let count = self.devices.len();
                self.devices.retain(|item| item.service != service);
                self.devices.len() != count
            }
            _ => false,
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..32 {
            let Some(browser) = self.browser.as_ref() else {
                break;
            };
            if Instant::now() >= browser.deadline {
                self.browser = None;
                return true;
            }
            match browser.events.try_recv() {
                Ok(event) => changed |= self.update(event),
                Err(mdns_sd::TryRecvError::Empty) => break,
                Err(mdns_sd::TryRecvError::Disconnected) => {
                    self.browser = None;
                    self.failed = true;
                    return true;
                }
            }
        }
        changed
    }
}

pub fn address(value: &str) -> Option<SocketAddr> {
    let input = value.trim();
    let addr = input.parse::<SocketAddr>().ok().or_else(|| {
        input
            .parse::<Ipv4Addr>()
            .ok()
            .map(|ip| SocketAddr::new(ip.into(), 7000))
    })?;
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_private() && addr.port() != 0 => Some(addr),
        _ => None,
    }
}

fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    if start.is_empty() {
        let length = end.parse::<u64>().ok()?;
        return (length > 0).then_some((size.saturating_sub(length), last));
    }
    let start = start.parse::<u64>().ok()?;
    let end = if end.is_empty() {
        last
    } else {
        last.min(end.parse().ok()?)
    };
    (start <= end).then_some((start, end))
}

pub fn serve_file(request: tiny_http::Request, token: &str, path: &Path) {
    if request.url() != token {
        let _ = request.respond(Response::empty(404));
        return;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        let _ = request.respond(Response::empty(410));
        return;
    };
    let size = file.metadata().map_or(0, |meta| meta.len());
    let header = request
        .headers()
        .iter()
        .find(|item| item.field.equiv("Range"));
    let (status, start, end) = match header {
        Some(item) => match range(item.value.as_str(), size) {
            Some((start, end)) => (206, start, end),
            None => {
                let _ = request.respond(Response::empty(416));
                return;
            }
        },
        None => (200, 0, size.saturating_sub(1)),
    };
    if size == 0 || file.seek(SeekFrom::Start(start)).is_err() {
        let _ = request.respond(Response::empty(410));
        return;
    }
    let mime = match path
        .extension()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .to_str()
    {
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("ts" | "m2ts") => "video/mp2t",
        Some("mov") => "video/quicktime",
        _ => "video/mp4",
    };
    let mut headers = vec![
        Header::from_bytes("Content-Type", mime).unwrap(),
        Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
    ];
    if status == 206 {
        headers.push(
            Header::from_bytes("Content-Range", format!("bytes {start}-{end}/{size}")).unwrap(),
        );
    }
    let length = end - start + 1;
    let body = file.take(if request.method() == &Method::Head {
        0
    } else {
        length
    });
    let _ = request.respond(
        Response::new(
            StatusCode(status),
            headers,
            body,
            Some(length as usize),
            None,
        )
        .with_chunked_threshold(usize::MAX),
    );
}

fn position(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (key, number) = line.split_once(':')?;
        let seconds = number.trim().parse::<f64>().ok()?;
        (key.trim().eq_ignore_ascii_case("position") && seconds.is_finite() && seconds >= 0.0)
            .then_some((seconds * 1000.0) as u64)
    })
}

#[derive(Debug, PartialEq)]
enum Problem {
    Pairing,
    Unsupported,
    Disconnected,
}

impl Problem {
    fn label(&self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Pairing, true) => "Receiver requires pairing or authentication",
            (Self::Pairing, false) => "接收端要求配对或认证，无法直投",
            (Self::Unsupported, true) => "This receiver or source does not support direct playback",
            (Self::Unsupported, false) => "接收端或片源不支持视频直投",
            (Self::Disconnected, true) => "Disconnected. Retry or resume here",
            (Self::Disconnected, false) => "电视已断开，可重连或回掌机继续",
        }
    }
}

fn stream(
    peer: SocketAddr,
    request: Request,
    start: u64,
    duration: u64,
    updates: &mpsc::Sender<Result<u64, Problem>>,
    stop: mpsc::Receiver<()>,
) -> Result<(), Problem> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| Problem::Unsupported)?;
    random[6] = (random[6] & 15) | 64;
    random[8] = (random[8] & 63) | 128;
    let id = random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let session = format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    );
    let http = api::agent(Duration::from_secs(4));
    let base = format!("http://{peer}");
    let direct = request.proxy.is_none()
        && request.headers.is_empty()
        && request.manifest.is_none()
        && api::is_valid_http_url(&request.url)
        && request.url.query().is_none();
    let (_relay, url) = if direct {
        (None, request.url)
    } else {
        let (relay, url) = Relay::for_tv(&request, peer).map_err(|_| Problem::Unsupported)?;
        (Some(relay), url)
    };
    let fraction = if duration == 0 {
        0.0
    } else {
        (start as f64 / duration as f64).min(1.0)
    };
    let response = http
        .post(format!("{base}/play"))
        .header("X-Apple-Session-ID", &session)
        .header("Content-Type", "text/parameters")
        .send(format!("Content-Location: {url}\r\nStart-Position: {fraction:.6}\r\n").as_bytes())
        .map_err(|_| Problem::Disconnected)?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 | 470 => return Err(Problem::Pairing),
        _ => return Err(Problem::Unsupported),
    }
    drop(response);
    let mut misses = 0;
    let mut established = false;
    let outcome = loop {
        if !matches!(
            stop.recv_timeout(Duration::from_millis(1200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break Ok(());
        }
        let current = http
            .get(format!("{base}/scrub"))
            .header("X-Apple-Session-ID", &session)
            .call()
            .ok()
            .filter(|response| response.status().is_success())
            .and_then(|response| {
                response
                    .into_body()
                    .with_config()
                    .limit(4096)
                    .read_to_string()
                    .ok()
            })
            .and_then(|data| position(&data));
        if let Some(at) = current {
            established = true;
            misses = 0;
            if updates.send(Ok(at)).is_err() {
                break Ok(());
            }
        } else {
            misses += 1;
            if misses >= 3 {
                break Err(if established {
                    Problem::Disconnected
                } else {
                    Problem::Unsupported
                });
            }
        }
    };
    let _ = http
        .post(format!("{base}/stop"))
        .header("X-Apple-Session-ID", &session)
        .send_empty();
    outcome
}

pub struct Cast {
    stop: mpsc::Sender<()>,
    updates: mpsc::Receiver<Result<u64, Problem>>,
    pub at: u64,
    pub connected: bool,
}

impl Drop for Cast {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl App {
    pub fn discover_tvs(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.cast.is_some() || active.media.ended() || active.media.error.is_some() {
            return;
        }
        active.drawer_open = false;
        active.discovery = None;
        active.discovery = Some(Discovery::start());
    }

    pub fn start_cast(&mut self, peer: SocketAddr) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.cast.is_some() || active.media.ended() || active.media.error.is_some() {
            return;
        }
        active.discovery = None;
        let request = active.request.clone();
        let start = active
            .media
            .target()
            .or_else(|| active.media.position())
            .unwrap_or(0);
        let duration = active.media.duration().unwrap_or(0);
        if !active.media.paused {
            active.media.toggle();
        }
        active.drawer_open = false;
        let (stop, cancelled) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        std::thread::spawn(move || {
            if let Err(error) = stream(peer, request, start, duration, &sender, cancelled) {
                let _ = sender.send(Err(error));
            }
        });
        active.cast = Some(Cast {
            stop,
            updates,
            at: start,
            connected: false,
        });
    }

    pub fn finish_cast(&mut self, resume: bool) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(cast) = active.cast.take() else {
            return;
        };
        active.media.seek_absolute(cast.at);
        if resume && active.media.paused {
            active.media.toggle();
        }
        self.switch_view(Mode::Full);
    }

    pub fn poll_cast(&mut self) -> bool {
        let Some(cast) = self.active.as_mut().and_then(|active| active.cast.as_mut()) else {
            return false;
        };
        match cast.updates.try_recv() {
            Ok(Ok(at)) => {
                cast.at = at;
                cast.connected = true;
                if self
                    .active
                    .as_ref()
                    .is_some_and(|active| active.last_saved.elapsed().as_secs() > 14)
                {
                    self.record_async();
                }
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            event => {
                let problem = event
                    .ok()
                    .and_then(Result::err)
                    .unwrap_or(Problem::Disconnected);
                self.record();
                self.finish_cast(false);
                self.show_toast(problem.label(self.english));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_uses_the_advertised_port_and_deduplicates_receivers() {
        let mut search = Discovery::default();
        let resolve = |name: &str, ip: &str, port| {
            let info =
                mdns_sd::ServiceInfo::new(VIDEO_SERVICE, name, "screen.local.", ip, port, None)
                    .unwrap();
            ServiceEvent::ServiceResolved(Box::new(info.as_resolved_service()))
        };
        assert!(!search.update(resolve("Outside", "203.0.113.2", 7000)));
        assert!(!search.update(resolve("Loopback", "127.0.0.1", 7000)));
        assert!(search.update(resolve("客厅电视", "192.168.2.9", 7102)));
        assert!(!search.update(resolve("客厅电视", "192.168.2.9", 7102)));
        assert_eq!(search.devices.len(), 1);
        assert_eq!(search.devices[0].peer.port(), 7102);
        assert_eq!(search.devices[0].name, "客厅电视");
        let key = search.devices[0].service.clone();
        assert!(search.update(ServiceEvent::ServiceRemoved(VIDEO_SERVICE.into(), key)));
        assert!(search.devices.is_empty());
    }

    #[test]
    fn validates_recipients_ranges_and_remote_time() {
        assert_eq!(address("192.168.1.9").unwrap().port(), 7000);
        assert!(address("example.com:7000").is_none());
        assert!(address("127.0.0.1:7000").is_none());
        assert_eq!(range("bytes=5-14", 12), Some((5, 11)));
        assert_eq!(range("bytes=12-", 12), None);
        assert_eq!(range("bytes=-4", 12), Some((8, 11)));
        assert_eq!(
            position("duration: 90.0\r\nposition: 12.375\r\n"),
            Some(12375)
        );
        assert_eq!(position("position: NaN"), None);
    }

    #[test]
    fn authenticated_stream_uses_a_temporary_url_and_keeps_credentials_on_device() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let peer = server.server_addr().to_ip().unwrap();
        let request = Request {
            url: url::Url::parse("https://example.org/private.mp4?access=temporary").unwrap(),
            proxy: None,
            headers: vec![("Cookie".into(), "credential=secret".into())],
            manifest: None,
            smooth_vod: false,
        };
        let (_stop, cancelled) = mpsc::channel();
        let (sender, _) = mpsc::channel();
        let worker =
            std::thread::spawn(move || stream(peer, request, 0, 10_000, &sender, cancelled));
        let mut incoming = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let mut data = String::new();
        incoming.as_reader().read_to_string(&mut data).unwrap();
        assert!(data.starts_with("Content-Location: http://127.0.0.1:"));
        assert!(
            !data.contains("secret")
                && !data.contains("temporary")
                && !data.contains("private.mp4")
        );
        assert!(!incoming
            .headers()
            .iter()
            .any(|header| header.field.equiv("Cookie")));
        incoming.respond(Response::empty(403)).unwrap();
        assert_eq!(worker.join().unwrap(), Err(Problem::Pairing));
    }

    #[test]
    fn direct_video_preserves_session_position_and_does_not_forward_cookies() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let peer = server.server_addr().to_ip().unwrap();
        let (stop, cancelled) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let request = Request {
            url: url::Url::parse("https://example.org/movie.mp4").unwrap(),
            proxy: None,
            headers: vec![],
            manifest: None,
            smooth_vod: true,
        };
        let worker =
            std::thread::spawn(move || stream(peer, request, 10_000, 40_000, &sender, cancelled));
        for path in ["/play", "/scrub", "/stop"] {
            let mut incoming = server
                .recv_timeout(Duration::from_secs(6))
                .unwrap()
                .unwrap();
            assert_eq!(incoming.url(), path);
            assert!(!incoming
                .headers()
                .iter()
                .any(|header| header.field.equiv("Cookie")));
            if path == "/play" {
                let mut body = String::new();
                incoming.as_reader().read_to_string(&mut body).unwrap();
                assert!(body.contains("Content-Location: https://example.org/movie.mp4"));
                assert!(body.contains("Start-Position: 0.250000"));
            }
            incoming
                .respond(Response::from_string("position: 14.125\r\n"))
                .unwrap();
            if path == "/scrub" {
                assert_eq!(
                    updates.recv_timeout(Duration::from_secs(4)).unwrap(),
                    Ok(14125)
                );
                stop.send(()).unwrap();
            }
        }
        assert!(worker.join().unwrap().is_ok());
    }
}
