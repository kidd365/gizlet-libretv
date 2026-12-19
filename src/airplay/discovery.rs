use crate::api;
use if_addrs::{IfAddr, Ifv4Addr};
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use simple_dns::{rdata::RData, Name, Packet, PacketFlag, Question, CLASS, RCODE, TYPE};
use socket2::SockRef;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const VIDEO_SERVICE: &str = "_airplay._tcp.local.";
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
const LIMIT: usize = 64;
const REFRESH: Duration = Duration::from_secs(5);
const INITIAL_SEARCH: Duration = Duration::from_secs(6);

#[derive(Clone, PartialEq, Eq)]
pub struct Television {
    service: String,
    pub name: String,
    pub peer: SocketAddr,
}

fn lan(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

fn same_network(ip: Ipv4Addr, local: &Ifv4Addr) -> bool {
    (ip.to_bits() ^ local.ip.to_bits()) & local.netmask.to_bits() == 0
}

impl Television {
    fn new(service: String, ip: Ipv4Addr, port: u16) -> Option<Self> {
        if !lan(ip) || port == 0 {
            return None;
        }
        let label = mdns_sd::instance_name_unescaped(&service);
        let name = api::display_text(label.trim(), 64);
        if name.is_empty() {
            return None;
        }
        Some(Self {
            service,
            name,
            peer: SocketAddr::new(ip.into(), port),
        })
    }

    fn resolve(info: &ResolvedService, networks: &[Ifv4Addr]) -> Option<Self> {
        if !info.ty_domain.eq_ignore_ascii_case(VIDEO_SERVICE) {
            return None;
        }
        let ip = info
            .get_addresses_v4()
            .into_iter()
            .filter(|ip| lan(*ip))
            .min_by_key(|ip| {
                (
                    !networks.iter().any(|net| same_network(*ip, net)),
                    ip.is_link_local(),
                    *ip,
                )
            })?;
        Self::new(info.get_fullname().to_owned(), ip, info.get_port())
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
struct List {
    devices: Vec<Television>,
    failed: bool,
}

impl List {
    fn upsert(&mut self, tv: Television) {
        if let Some(current) = self
            .devices
            .iter_mut()
            .find(|item| item.peer == tv.peer || item.service.eq_ignore_ascii_case(&tv.service))
        {
            *current = tv;
        } else if self.devices.len() < LIMIT {
            self.devices.push(tv);
        }
    }

    fn remove(&mut self, service: &str) {
        self.devices
            .retain(|item| !item.service.eq_ignore_ascii_case(service));
    }
}

struct Browser {
    daemon: ServiceDaemon,
    events: mdns_sd::Receiver<ServiceEvent>,
}

impl Browser {
    fn open() -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        let _ = daemon.set_ip_check_interval(2);
        match daemon.browse(VIDEO_SERVICE) {
            Ok(events) => Some(Self { daemon, events }),
            Err(_) => {
                let _ = daemon.shutdown();
                None
            }
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(VIDEO_SERVICE);
        let _ = self.daemon.shutdown();
    }
}

struct Instance {
    name: Name<'static>,
    target: Option<(Name<'static>, u16)>,
    address: Option<Ipv4Addr>,
    expires: Instant,
    retry: Instant,
}

impl Instance {
    fn service(&self) -> String {
        format!("{}.", self.name)
    }

    fn missing(&self) -> Option<(&Name<'static>, TYPE)> {
        match &self.target {
            None => Some((&self.name, TYPE::SRV)),
            Some((host, _)) if self.address.is_none() => Some((host, TYPE::A)),
            _ => None,
        }
    }

    fn television(&self) -> Option<Television> {
        Television::new(self.service(), self.address?, self.target.as_ref()?.1)
    }
}

#[derive(Default)]
struct Responses(Vec<Instance>);

impl Responses {
    fn ingest(&mut self, bytes: &[u8], now: Instant, local: &Ifv4Addr) {
        let Ok(packet) = Packet::parse(bytes) else {
            return;
        };
        if !packet.has_flags(PacketFlag::RESPONSE) || packet.rcode() != RCODE::NoError {
            return;
        }
        let service = Name::new_unchecked(VIDEO_SERVICE);
        let records = || {
            packet
                .answers
                .iter()
                .chain(&packet.additional_records)
                .filter(|record| record.class == CLASS::IN)
        };
        for record in records() {
            let RData::PTR(ptr) = &record.rdata else {
                continue;
            };
            if record.name != service
                || !ptr.is_subdomain_of(&service)
                || ptr.get_labels().len() != 4
            {
                continue;
            }
            let expires = now + Duration::from_secs(u64::from(record.ttl.min(20)));
            if let Some(instance) = self.0.iter_mut().find(|entry| entry.name == ptr.0) {
                instance.expires = expires;
            } else if record.ttl > 0 && self.0.len() < LIMIT {
                self.0.push(Instance {
                    name: ptr.0.clone().into_owned(),
                    target: None,
                    address: None,
                    expires,
                    retry: now,
                });
            }
        }
        for record in records() {
            let RData::SRV(srv) = &record.rdata else {
                continue;
            };
            let Some(entry) = self.0.iter_mut().find(|entry| entry.name == record.name) else {
                continue;
            };
            if record.ttl == 0 || srv.port == 0 || !srv.target.is_link_local() {
                entry.expires = now;
                continue;
            }
            if entry
                .target
                .as_ref()
                .is_none_or(|(host, _)| *host != srv.target)
            {
                entry.address = None;
                entry.retry = now;
            }
            entry.target = Some((srv.target.clone().into_owned(), srv.port));
        }
        for record in records() {
            let RData::A(address) = &record.rdata else {
                continue;
            };
            let ip = Ipv4Addr::from(address.address);
            if !lan(ip) || !same_network(ip, local) {
                continue;
            }
            for entry in &mut self.0 {
                if entry
                    .target
                    .as_ref()
                    .is_some_and(|(host, _)| *host == record.name)
                {
                    if record.ttl > 0 {
                        entry.address = Some(ip);
                    } else if entry.address == Some(ip) {
                        entry.address = None;
                    }
                }
            }
        }
        self.0.retain(|entry| entry.expires > now);
    }
}

struct Probe {
    local: Ifv4Addr,
    socket: UdpSocket,
    replies: Responses,
    next: Instant,
    delay: Duration,
}

impl Probe {
    fn open(local: Ifv4Addr) -> std::io::Result<Self> {
        let socket = UdpSocket::bind((local.ip, 0))?;
        socket.set_nonblocking(true)?;
        let _ = socket.set_multicast_ttl_v4(255);
        let _ = SockRef::from(&socket).set_multicast_if_v4(&local.ip);
        Ok(Self {
            local,
            socket,
            replies: Responses::default(),
            next: Instant::now(),
            delay: Duration::from_secs(1),
        })
    }

    fn ask(socket: &UdpSocket, name: &Name<'_>, kind: TYPE) -> bool {
        let mut packet = Packet::new_query(0);
        packet.questions.push(Question::new(
            name.clone(),
            kind.into(),
            CLASS::IN.into(),
            true,
        ));
        packet
            .build_bytes_vec()
            .is_ok_and(|bytes| socket.send_to(&bytes, GROUP).is_ok())
    }

    fn poll(&mut self, now: Instant, buffer: &mut [u8]) -> bool {
        if now >= self.next {
            if !Self::ask(&self.socket, &Name::new_unchecked(VIDEO_SERVICE), TYPE::PTR) {
                return false;
            }
            self.next = now + self.delay;
            self.delay = (self.delay * 2).min(REFRESH);
        }
        for _ in 0..16 {
            match self.socket.recv_from(buffer) {
                Ok((size, SocketAddr::V4(peer)))
                    if peer.port() == GROUP.1 && same_network(*peer.ip(), &self.local) =>
                {
                    self.replies.ingest(&buffer[..size], now, &self.local);
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }
        self.replies.0.retain(|entry| entry.expires > now);
        for entry in self
            .replies
            .0
            .iter_mut()
            .filter(|entry| entry.retry <= now && entry.missing().is_some())
            .take(4)
        {
            if let Some((name, kind)) = entry.missing() {
                Self::ask(&self.socket, name, kind);
                entry.retry = now + Duration::from_secs(2);
            }
        }
        true
    }
}

fn networks() -> Vec<Ifv4Addr> {
    let mut locals: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.is_loopback() && !interface.is_p2p())
        .filter_map(|interface| match interface.addr {
            IfAddr::V4(local) if !local.ip.is_unspecified() => Some(local),
            _ => None,
        })
        .collect();
    locals.sort_by_key(|local| local.ip);
    locals.dedup();
    locals
}

#[derive(Default)]
struct Scanner {
    browser: Option<Browser>,
    networks: Vec<Ifv4Addr>,
    probes: Vec<Probe>,
    multicast: List,
}

impl Scanner {
    fn reconnect(&mut self) {
        let locals = networks();
        if self.networks != locals {
            self.browser = None;
            self.multicast.devices.clear();
            self.probes.clear();
            self.networks = locals;
        }
        if self.browser.is_none() {
            self.browser = Browser::open();
        }
        for local in &self.networks {
            if !self.probes.iter().any(|probe| &probe.local == local) {
                if let Ok(probe) = Probe::open(local.clone()) {
                    self.probes.push(probe);
                }
            }
        }
    }

    fn multicast_events(&mut self) {
        let Some(browser) = self.browser.as_ref() else {
            return;
        };
        for _ in 0..32 {
            match browser.events.try_recv() {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    if let Some(tv) = Television::resolve(&info, &self.networks) {
                        self.multicast.upsert(tv);
                    }
                }
                Ok(ServiceEvent::ServiceRemoved(_, service)) => {
                    self.multicast.remove(&service);
                    for probe in &mut self.probes {
                        probe
                            .replies
                            .0
                            .retain(|entry| !entry.service().eq_ignore_ascii_case(&service));
                    }
                }
                Ok(_) => {}
                Err(mdns_sd::TryRecvError::Empty) => break,
                Err(mdns_sd::TryRecvError::Disconnected) => {
                    self.browser = None;
                    self.multicast.devices.clear();
                    break;
                }
            }
        }
    }

    fn snapshot(&self) -> List {
        let mut list = self.multicast.clone();
        for probe in &self.probes {
            for tv in probe.replies.0.iter().filter_map(Instance::television) {
                list.upsert(tv);
            }
        }
        list.failed =
            self.networks.is_empty() || (self.browser.is_none() && self.probes.is_empty());
        list
    }

    fn run(mut self, sender: mpsc::SyncSender<List>, cancel: mpsc::Receiver<()>) {
        let mut next_check = Instant::now();
        let mut buffer = [0; 9000];
        let mut previous = List::default();
        loop {
            let now = Instant::now();
            if now >= next_check {
                self.reconnect();
                next_check = now + Duration::from_secs(2);
            }
            self.probes.retain_mut(|probe| probe.poll(now, &mut buffer));
            self.multicast_events();
            let current = self.snapshot();
            if current != previous {
                match sender.try_send(current.clone()) {
                    Ok(()) => previous = current,
                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                    Err(mpsc::TrySendError::Full(_)) => {}
                }
            }
            if !matches!(
                cancel.recv_timeout(Duration::from_millis(100)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    }
}

pub struct Discovery {
    _cancel: mpsc::Sender<()>,
    updates: mpsc::Receiver<List>,
    initial: Option<Instant>,
    pub devices: Vec<Television>,
    pub failed: bool,
}

impl Discovery {
    pub fn start() -> Self {
        let (cancel, cancelled) = mpsc::channel();
        let (sender, updates) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("cinebox-airplay".into())
            .spawn(move || Scanner::default().run(sender, cancelled));
        Self {
            _cancel: cancel,
            updates,
            initial: Some(Instant::now() + INITIAL_SEARCH),
            devices: Vec::new(),
            failed: worker.is_err(),
        }
    }

    pub fn searching(&self) -> bool {
        self.initial.is_some()
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if self.initial.is_some_and(|until| Instant::now() >= until) {
            self.initial = None;
            changed = true;
        }
        match self.updates.try_recv() {
            Ok(list) => {
                self.devices = list.devices;
                self.failed = list.failed;
                true
            }
            Err(mpsc::TryRecvError::Disconnected) if !self.failed => {
                self.failed = true;
                self.devices.clear();
                true
            }
            _ => changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_uses_the_advertised_port_and_deduplicates_receivers() {
        let mut results = List::default();
        let resolve = |name: &str, ip: &str, port| {
            let info =
                mdns_sd::ServiceInfo::new(VIDEO_SERVICE, name, "screen.local.", ip, port, None)
                    .unwrap();
            Television::resolve(&info.as_resolved_service(), &[])
        };
        assert!(resolve("Outside", "203.0.113.2", 7000).is_none());
        assert!(resolve("Loopback", "127.0.0.1", 7000).is_none());
        assert!(resolve("No port", "192.168.2.9", 0).is_none());
        results.upsert(resolve("客厅电视", "192.168.2.9", 7102).unwrap());
        results.upsert(resolve("客厅电视", "192.168.2.9", 7102).unwrap());
        assert_eq!(results.devices.len(), 1);
        assert_eq!(results.devices[0].peer.port(), 7102);
        assert_eq!(results.devices[0].name, "客厅电视");
        let key = results.devices[0].service.clone();
        results.remove(&key.to_ascii_uppercase());
        assert!(results.devices.is_empty());
    }

    fn wireless() -> Ifv4Addr {
        Ifv4Addr {
            ip: Ipv4Addr::new(192, 168, 2, 4),
            netmask: Ipv4Addr::new(255, 255, 255, 0),
            prefixlen: 24,
            broadcast: Some(Ipv4Addr::new(192, 168, 2, 255)),
        }
    }

    fn response(kinds: &[TYPE], ttl: u32, ip: Ipv4Addr) -> Vec<u8> {
        use simple_dns::{rdata::SRV, ResourceRecord};
        let service = Name::new_unchecked(VIDEO_SERVICE);
        let name = Name::new(r"客厅\.电视._airplay._tcp.local.").unwrap();
        let host = Name::new_unchecked("Living-Room.local.");
        let mut packet = Packet::new_reply(0);
        packet.questions.push(Question::new(
            service.clone(),
            TYPE::PTR.into(),
            CLASS::IN.into(),
            true,
        ));
        for kind in kinds {
            let (owner, data) = match *kind {
                TYPE::PTR => (service.clone(), RData::PTR(name.clone().into())),
                TYPE::SRV => (
                    name.clone(),
                    RData::SRV(SRV {
                        priority: 0,
                        weight: 0,
                        port: 7733,
                        target: host.clone(),
                    }),
                ),
                TYPE::A => (host.clone(), RData::A(ip.into())),
                _ => unreachable!(),
            };
            let rr = ResourceRecord::new(owner, CLASS::IN, ttl, data);
            if *kind == TYPE::PTR {
                packet.answers.push(rr);
            } else {
                packet.additional_records.push(rr);
            }
        }
        packet.build_bytes_vec_compressed().unwrap()
    }

    #[test]
    fn follows_partial_replies_and_removes_departed_receivers() {
        let now = Instant::now();
        let ip = Ipv4Addr::new(192, 168, 2, 9);
        let mut replies = Responses::default();
        let ingest = |replies: &mut Responses, kind, ttl| {
            replies.ingest(&response(&[kind], ttl, ip), now, &wireless());
        };
        ingest(&mut replies, TYPE::PTR, 10);
        assert_eq!(replies.0[0].missing().unwrap().1, TYPE::SRV);
        ingest(&mut replies, TYPE::SRV, 10);
        assert_eq!(replies.0[0].missing().unwrap().1, TYPE::A);
        assert!(replies.0[0].television().is_none());
        ingest(&mut replies, TYPE::A, 10);
        let tv = replies.0[0].television().unwrap();
        assert_eq!(tv.name, "客厅.电视");
        assert_eq!(tv.peer, SocketAddr::new(ip.into(), 7733));
        ingest(&mut replies, TYPE::PTR, 0);
        assert!(replies.0.is_empty());
    }

    #[test]
    fn compressed_answers_require_a_local_address_and_a_valid_response() {
        let now = Instant::now();
        let mut replies = Responses::default();
        let records = [TYPE::PTR, TYPE::SRV, TYPE::A];
        let bytes = response(&records, 10, Ipv4Addr::new(192, 168, 2, 9));
        let mut query = bytes.clone();
        query[2] &= 0x7f;
        replies.ingest(&query, now, &wireless());
        replies.ingest(&bytes[..bytes.len() - 1], now, &wireless());
        assert!(replies.0.is_empty());
        for ip in [
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(192, 168, 3, 9),
            Ipv4Addr::new(203, 0, 113, 7),
        ] {
            replies.ingest(&response(&records, 10, ip), now, &wireless());
            assert!(replies.0[0].television().is_none());
        }
        replies.ingest(&bytes, now, &wireless());
        replies.ingest(&bytes, now, &wireless());
        assert_eq!(replies.0.len(), 1);
        assert!(replies.0[0].television().is_some());
        assert_eq!(replies.0[0].expires, now + Duration::from_secs(10));
    }

    #[test]
    fn picker_accepts_new_devices_after_initial_hint_and_cancels_on_drop() {
        let (cancel, cancelled) = mpsc::channel();
        let (sender, updates) = mpsc::sync_channel(1);
        let mut search = Discovery {
            _cancel: cancel,
            updates,
            initial: Some(Instant::now()),
            devices: Vec::new(),
            failed: false,
        };
        assert!(search.poll());
        assert!(!search.searching());
        let mut list = List::default();
        let info = mdns_sd::ServiceInfo::new(
            VIDEO_SERVICE,
            "Bedroom",
            "bedroom.local.",
            "10.0.0.8,192.168.2.9",
            7777,
            None,
        )
        .unwrap();
        let tv = Television::resolve(&info.as_resolved_service(), &[wireless()]).unwrap();
        assert_eq!(tv.peer.ip(), Ipv4Addr::new(192, 168, 2, 9));
        list.upsert(tv);
        sender.send(list).unwrap();
        assert!(search.poll());
        assert_eq!(search.devices[0].name, "Bedroom");
        drop(search);
        assert!(matches!(
            cancelled.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }
}
