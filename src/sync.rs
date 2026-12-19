use crate::store::{CloudWatch, Favorite, FavoriteSource, Library, Watch, FAVORITES_LIMIT};
use crate::{api, cloud::Accounts, App};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Key = [u8; 16];
type Result<Value> = std::result::Result<Value, ()>;
const MAX_PACKET: usize = 4 * 1024 * 1024;
const REQUEST: &[u8] = b"CineBox sync 1 client";
const REPLY: &[u8] = b"CineBox sync 1 host";

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Clock {
    times: BTreeMap<String, u64>,
    removed: BTreeMap<String, u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn key(prefix: &str, data: impl Serialize) -> String {
    let encoded = serde_json::to_vec(&data).unwrap_or_default();
    format!(
        "{prefix}{:016x}",
        crate::fnv_mix(0xcbf29ce484222325, &encoded)
    )
}

fn favorite_id(item: &Favorite) -> String {
    key(
        "f",
        (
            &item.source,
            &item.film.source_key,
            &item.film.vod_id,
            item.episode.as_ref().map(|item| item.key),
        ),
    )
}

fn watch_id(item: &Watch) -> String {
    key(
        "w",
        (&item.server, &item.film.source_key, &item.film.vod_id),
    )
}

fn cloud_id(item: &CloudWatch) -> String {
    key("c", (item.provider, &item.item.id))
}

impl Clock {
    fn record(&mut self, id: String) {
        let stamp = now().max(
            self.times
                .get(&id)
                .copied()
                .unwrap_or_default()
                .saturating_add(1),
        );
        self.times.insert(id, stamp);
    }

    pub fn favorite(&mut self, favorite: &Favorite, removed: bool) {
        let id = favorite_id(favorite);
        self.record(id.clone());
        if removed {
            self.removed.insert(id.clone(), self.times[&id]);
        } else {
            self.removed.remove(&id);
        }
    }

    pub fn watch(&mut self, item: &Watch) {
        self.record(watch_id(item));
    }
    pub fn drive(&mut self, item: &CloudWatch) {
        self.record(cloud_id(item));
    }
    pub fn local(&mut self, id: &str) {
        self.record(key("l", id));
    }
}

#[derive(Serialize, Deserialize, Clone)]
enum Item {
    Favorite(Favorite),
    Removed,
    Watch(Watch),
    Drive(String, CloudWatch),
    Local(String, u64),
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Packet(BTreeMap<String, (u64, Item)>);

fn safe_address(value: &str) -> bool {
    api::http_url(value).is_some_and(|url| url.query().is_none() && url.fragment().is_none())
}

fn clean_film(film: &mut api::Film) {
    if film.poster.as_ref().is_some_and(|url| !safe_address(url)) {
        film.poster = None;
    }
}

fn account_id(accounts: &Accounts, item: &CloudWatch) -> Option<String> {
    let username = &accounts.get(item.provider)?.username;
    (!username.is_empty()).then(|| key("u", username))
}

impl Packet {
    fn collect(library: &Library, favorites: &[Favorite], accounts: &Accounts) -> Self {
        let mut data = BTreeMap::new();
        let mut insert = |id: String, entry| {
            let stamp = library.clock.times.get(&id).copied().unwrap_or(1);
            data.insert(id, (stamp, entry));
        };
        for item in favorites {
            let (FavoriteSource::LibreTv(url) | FavoriteSource::Direct(url)) = &item.source;
            if !safe_address(url) {
                continue;
            }
            let mut item = item.clone();
            clean_film(&mut item.film);
            insert(favorite_id(&item), Item::Favorite(item));
        }
        for entry in &library.history {
            let mut watch = entry.clone();
            if watch.server.starts_with("manifest:") {
                watch.server = "custom-sources".to_string();
            }
            if watch.server.contains("://") && !safe_address(&watch.server) {
                continue;
            }
            clean_film(&mut watch.film);
            insert(watch_id(&watch), Item::Watch(watch));
        }
        for item in &library.cloud_history {
            let Some(account) = account_id(accounts, item) else {
                continue;
            };
            let mut watch = item.clone();
            watch.item.thumb = None;
            insert(cloud_id(item), Item::Drive(account, watch));
        }
        for (id, position) in &library.local_progress {
            insert(key("l", id), Item::Local(id.clone(), *position));
        }
        for (id, stamp) in &library.clock.removed {
            data.insert(id.clone(), (*stamp, Item::Removed));
        }
        Packet(data)
    }

    fn merge(
        self,
        library: &mut Library,
        favorites: &mut Vec<Favorite>,
        accounts: &Accounts,
    ) -> Result<()> {
        let local = Self::collect(library, favorites, accounts);
        for (id, (stamp, incoming)) in self.0 {
            if stamp > now() + 24 * 3600 * 1000 || id.len() != 17 {
                continue;
            }
            if let Some((before, item)) = local.0.get(&id) {
                if *before > stamp
                    || (*before == stamp
                        && serde_json::to_vec(item).ok() >= serde_json::to_vec(&incoming).ok())
                {
                    continue;
                }
            }
            match incoming {
                Item::Favorite(favorite) if favorite_id(&favorite) == id => {
                    let (FavoriteSource::Direct(url) | FavoriteSource::LibreTv(url)) =
                        &favorite.source;
                    if !safe_address(url) {
                        continue;
                    }
                    favorites.retain(|old| favorite_id(old) != id);
                    favorites.insert(0, favorite);
                    library.clock.removed.remove(&id);
                }
                Item::Removed if id.starts_with('f') => {
                    favorites.retain(|old| favorite_id(old) != id);
                    library.clock.removed.insert(id.clone(), stamp);
                }
                Item::Watch(watch) if watch_id(&watch) == id => {
                    library.record(watch);
                }
                Item::Drive(account, watch) if cloud_id(&watch) == id => {
                    if account_id(accounts, &watch).as_ref() != Some(&account) {
                        continue;
                    }
                    library.record_cloud(watch);
                }
                Item::Local(file, position) if file.len() <= 64 && key("l", &file) == id => {
                    library.local_progress.insert(file, position);
                }
                _ => continue,
            }
            library.clock.times.insert(id, stamp);
        }
        if favorites.len() > FAVORITES_LIMIT {
            return Err(());
        }
        library.history.sort_by_cached_key(|item| {
            std::cmp::Reverse(library.clock.times.get(&watch_id(item)).copied())
        });
        library.cloud_history.sort_by_cached_key(|item| {
            std::cmp::Reverse(library.clock.times.get(&cloud_id(item)).copied())
        });
        Ok(())
    }
}

fn cipher(secret: &Key) -> Result<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_128_GCM, secret).map_err(|_| ())?,
    ))
}

fn send(stream: &mut TcpStream, secret: &Key, packet: &Packet, role: &[u8]) -> Result<()> {
    let mut data = serde_json::to_vec(packet).map_err(|_| ())?;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|_| ())?;
    cipher(secret)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(role),
            &mut data,
        )
        .map_err(|_| ())?;
    if data.len() > MAX_PACKET {
        return Err(());
    }
    stream
        .write_all(&(data.len() as u32).to_be_bytes())
        .map_err(|_| ())?;
    stream.write_all(&nonce).map_err(|_| ())?;
    stream.write_all(&data).map_err(|_| ())
}

fn receive(stream: &mut TcpStream, secret: &Key, role: &[u8]) -> Result<Packet> {
    let mut length = [0; 4];
    let mut nonce = [0; 12];
    stream.read_exact(&mut length).map_err(|_| ())?;
    stream.read_exact(&mut nonce).map_err(|_| ())?;
    let size = u32::from_be_bytes(length) as usize;
    if !(16..=MAX_PACKET).contains(&size) {
        return Err(());
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data).map_err(|_| ())?;
    let clear = cipher(secret)?
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(role),
            &mut data,
        )
        .map_err(|_| ())?;
    serde_json::from_slice(clear).map_err(|_| ())
}

fn exchange(
    mut connection: TcpStream,
    secret: &Key,
    packet: &Packet,
    host: bool,
) -> Result<Packet> {
    connection
        .set_read_timeout(Some(Duration::from_secs(6)))
        .map_err(|_| ())?;
    connection
        .set_write_timeout(Some(Duration::from_secs(6)))
        .map_err(|_| ())?;
    if host {
        let other = receive(&mut connection, secret, REQUEST)?;
        send(&mut connection, secret, packet, REPLY)?;
        Ok(other)
    } else {
        send(&mut connection, secret, packet, REQUEST)?;
        receive(&mut connection, secret, REPLY)
    }
}

fn pairing_address(value: &str) -> Option<SocketAddr> {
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

fn pair_code(value: &str) -> Option<(SocketAddr, Key)> {
    let (prefix, secret) = value.trim().split_once('/')?;
    if !secret.is_ascii() || secret.len() != 32 {
        return None;
    }
    let mut key = [0; 16];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&secret[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some((pairing_address(prefix)?, key))
}

pub struct Transfer {
    pub code: String,
    result: mpsc::Receiver<Result<Packet>>,
    cancel: mpsc::Sender<()>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let _ = self.cancel.send(());
    }
}

impl Transfer {
    fn start(local: Packet, peer: Option<(SocketAddr, Key)>) -> Result<Self> {
        let (sender, result) = mpsc::channel();
        let (cancel, cancelled) = mpsc::channel();
        let code = if let Some((peer, key)) = peer {
            std::thread::spawn(move || {
                let connection =
                    TcpStream::connect_timeout(&peer, Duration::from_secs(5)).map_err(|_| ());
                let _ = sender
                    .send(connection.and_then(|socket| exchange(socket, &key, &local, false)));
            });
            String::new()
        } else {
            let ip = crate::companion::local_ipv4().ok_or(())?;
            let listener = TcpListener::bind((ip.as_str(), 0)).map_err(|_| ())?;
            let address = listener.local_addr().map_err(|_| ())?;
            listener.set_nonblocking(true).map_err(|_| ())?;
            let mut key = [0; 16];
            getrandom::fill(&mut key).map_err(|_| ())?;
            let code = format!(
                "{address}/{}",
                key.iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            );
            std::thread::spawn(move || {
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(180) {
                    if !matches!(
                        cancelled.recv_timeout(Duration::from_millis(150)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                    if let Ok((socket, _)) = listener.accept() {
                        if let Ok(packet) = exchange(socket, &key, &local, true) {
                            let _ = sender.send(Ok(packet));
                            return;
                        }
                    }
                }
                let _ = sender.send(Err(()));
            });
            code
        };
        Ok(Self {
            code,
            result,
            cancel,
        })
    }
}

impl App {
    pub fn pair(&mut self, code: Option<&str>) -> bool {
        if self.session_ui.private {
            return false;
        }
        let peer = match code {
            Some(value) => match pair_code(value) {
                Some(peer) => Some(peer),
                None => return false,
            },
            None => None,
        };
        self.record();
        let packet = Packet::collect(&self.library, &self.favorites, &self.cloud_accounts);
        match Transfer::start(packet, peer) {
            Ok(transfer) => {
                self.transfer = Some(transfer);
                true
            }
            Err(()) => false,
        }
    }

    pub fn poll_pair(&mut self) -> bool {
        let Some(transfer) = &self.transfer else {
            return false;
        };
        let packet = match transfer.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(_) => Err(()),
        };
        self.transfer = None;
        let saved = packet.and_then(|packet| {
            let mut library = self.library.clone();
            let mut favorites = self.favorites.clone();
            packet.merge(&mut library, &mut favorites, &self.cloud_accounts)?;
            self.store.save_favorites(&favorites).map_err(|_| ())?;
            if self.store.save(&library).is_err() {
                let _ = self.store.save_favorites(&self.favorites);
                return Err(());
            }
            self.library = library;
            self.favorites = favorites;
            self.details_ui_cache = Default::default();
            self.enqueue_favorite_and_recent_covers();
            Ok(())
        });
        self.show_toast(match (saved, self.english) {
            (Ok(()), true) => "Favorites and progress synced",
            (Ok(()), false) => "收藏和进度已同步",
            (_, true) => "Sync incomplete. Check pairing and retry",
            (_, false) => "同步未完成，请检查配对后重试",
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_addresses_stay_on_the_lan() {
        assert_eq!(pairing_address("192.168.1.9").unwrap().port(), 7000);
        assert_eq!(pairing_address("192.168.1.9:9123").unwrap().port(), 9123);
        assert!(pairing_address("example.com:7000").is_none());
        assert!(pairing_address("127.0.0.1:7000").is_none());
        assert!(pairing_address("192.168.1.9:0").is_none());
    }

    #[test]
    fn offline_removal_wins_over_a_stale_favorite() {
        let favorite = Favorite {
            source: FavoriteSource::Direct("https://example.org/index".into()),
            film: api::Film {
                source_key: "catalog".into(),
                source_name: "Catalog".into(),
                vod_id: "42".into(),
                name: "Title".into(),
                year: None,
                remarks: None,
                poster: Some("https://example.org/poster.jpg?ticket=private".into()),
            },
            episode: None,
        };
        let mut left = Library::default();
        let mut right = Library::default();
        let accounts = Accounts::default();
        let mut favorites = Vec::new();
        left.clock.favorite(&favorite, false);
        let original = Packet::collect(&left, std::slice::from_ref(&favorite), &accounts);
        assert!(!serde_json::to_string(&original)
            .unwrap()
            .contains("private"));
        original
            .clone()
            .merge(&mut right, &mut favorites, &accounts)
            .unwrap();
        assert_eq!(favorites.len(), 1);
        left.clock.favorite(&favorite, true);
        Packet::collect(&left, &[], &accounts)
            .merge(&mut right, &mut favorites, &accounts)
            .unwrap();
        original
            .merge(&mut right, &mut favorites, &accounts)
            .unwrap();
        assert!(favorites.is_empty());
    }

    #[test]
    fn incorrect_pairing_secret_cannot_read_or_change_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            exchange(
                listener.accept().unwrap().0,
                &[9; 16],
                &Packet::default(),
                true,
            )
        });
        assert!(exchange(
            TcpStream::connect(addr).unwrap(),
            &[1; 16],
            &Packet::default(),
            false
        )
        .is_err());
        assert!(host.join().unwrap().is_err());
    }

    #[test]
    fn encrypted_exchange_merges_progress_but_excludes_private_configuration() {
        let mut left = Library {
            server: "https://secret.invalid".into(),
            ..Library::default()
        };
        let mut right = Library::default();
        let accounts = Accounts::default();
        left.local_progress.insert("video".into(), 4000);
        right.local_progress.insert("video".into(), 10_000);
        left.clock.times.insert(key("l", "video"), 1000);
        right.clock.times.insert(key("l", "video"), 2000);
        let first = Packet::collect(&left, &[], &accounts);
        let second = Packet::collect(&right, &[], &accounts);
        assert!(!serde_json::to_string(&first).unwrap().contains("secret"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            exchange(listener.accept().unwrap().0, &[3; 16], &first, true).unwrap()
        });
        let incoming =
            exchange(TcpStream::connect(addr).unwrap(), &[3; 16], &second, false).unwrap();
        incoming.merge(&mut right, &mut vec![], &accounts).unwrap();
        host.join()
            .unwrap()
            .merge(&mut left, &mut vec![], &accounts)
            .unwrap();
        assert_eq!(left.local_progress["video"], 10000);
        assert_eq!(left.local_progress, right.local_progress);
    }
}
