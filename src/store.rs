use crate::api::{Episode, Film, Session, Source};
use crate::catalog::CatalogCache;
use crate::cloud;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use url::Url;

const HISTORY_LIMIT: usize = 24;
pub const CUSTOM_SOURCE_LIMIT: usize = 32;
pub const FAVORITES_LIMIT: usize = 128;
const FAVORITES_FILE_LIMIT: u64 = 2 * 1024 * 1024;
const FILE_LIMIT: u64 = 2 * 1024 * 1024;
const CACHE_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub display: crate::display::Display,
    pub clock: crate::sync::Clock,
    pub local_root: Option<PathBuf>,
    pub episode_cache_root: Option<PathBuf>,
    pub local_progress: HashMap<String, u64>,
    pub server: String,
    pub source_manifest: String,
    pub custom_sources: Vec<Source>,
    pub network_videos: Vec<crate::network::Video>,
    pub home_source_key: Option<String>,
    pub proxy: bool,
    pub cloud_quality: Option<cloud::Quality>,
    pub cloud_video_only: bool,
    pub cloud_grid: bool,
    pub history: Vec<Watch>,
    pub cloud_history: Vec<CloudWatch>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            display: Default::default(),
            clock: Default::default(),
            local_root: None,
            episode_cache_root: None,
            local_progress: HashMap::new(),
            server: String::new(),
            source_manifest: String::new(),
            custom_sources: Vec::new(),
            network_videos: Vec::new(),
            home_source_key: None,
            proxy: false,
            cloud_quality: None,
            cloud_video_only: true,
            cloud_grid: true,
            history: Vec::new(),
            cloud_history: Vec::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Watch {
    pub server: String,
    pub film: Film,
    pub episode: usize,
    pub position_ms: u64,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FavoriteSource {
    Direct(String),
    LibreTv(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SavedEpisode {
    pub key: usize,
    pub title: Option<String>,
}

impl SavedEpisode {
    pub fn resolve<'a>(&self, episodes: &'a [Episode]) -> Option<&'a Episode> {
        let title = self.title.as_deref().filter(|title| !title.trim().is_empty());
        if let Some(episode) = episodes.iter().find(|episode| {
            episode.key == self.key
                && title.is_none_or(|title| episode.title.as_deref() == Some(title))
        }) {
            return Some(episode);
        }
        let title = title?;
        let mut matches = episodes
            .iter()
            .filter(|episode| episode.title.as_deref() == Some(title));
        let episode = matches.next()?;
        matches.next().is_none().then_some(episode)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorite {
    pub source: FavoriteSource,
    pub film: Film,
    pub episode: Option<SavedEpisode>,
}

impl Favorite {
    pub fn matches_title(&self, source: &FavoriteSource, film: &Film) -> bool {
        self.source == *source
            && self.film.source_key == film.source_key
            && self.film.vod_id == film.vod_id
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CloudWatch {
    pub provider: cloud::Provider,
    pub item: cloud::Item,
    pub folder_path: String,
    pub folder_name: String,
    pub position_ms: u64,
    pub duration_ms: u64,
}

#[derive(Clone)]
pub struct Store {
    directory: PathBuf,
}

impl Store {
    pub fn discover() -> Self {
        let directory = std::env::var_os("GIZLET_SAVE_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_DATA_HOME")
                    .filter(|path| !path.is_empty())
                    .map(|path| PathBuf::from(path).join("gizlet-libretv"))
            })
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|path| Path::new(&path).join(".local/share/gizlet-libretv"))
            })
            .unwrap_or_else(|| PathBuf::from(".gizlet-libretv"));
        Self { directory }
    }

    pub fn load(&self) -> io::Result<Library> {
        let mut library: Library = self.read("library.json", FILE_LIMIT)?.unwrap_or_default();
        library.display.validate();
        if library.home_source_key.as_deref() == Some("__hot__") {
            library.home_source_key = None;
        }
        library.custom_sources.truncate(CUSTOM_SOURCE_LIMIT);
        library.network_videos.retain(|video| {
            crate::api::is_valid_http_url(&video.url)
                && video.url.as_str().len() <= crate::network::URL_LIMIT
                && crate::network::title(&video.name).is_some()
        });
        library.network_videos.truncate(crate::network::LIMIT);
        library.history.truncate(HISTORY_LIMIT);
        library.cloud_history.truncate(HISTORY_LIMIT);
        Ok(library)
    }

    pub fn save(&self, library: &Library) -> io::Result<()> {
        let saver = background_library_saver();
        let seq = saver.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut written = saver
            .written_seq
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Ok(mut pending) = saver.pending.lock() {
            if pending
                .as_ref()
                .is_some_and(|(store, _, _)| store.directory == self.directory)
            {
                *pending = None;
            }
        }
        let result = self.write("library.json", library);
        if result.is_ok() {
            let entry = written.entry(self.directory.clone()).or_insert(0);
            *entry = (*entry).max(seq);
        }
        result
    }

    pub fn save_async(&self, library: Library) {
        let saver = background_library_saver();
        let seq = saver.seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut pending) = saver.pending.lock() {
            *pending = Some((self.clone(), library, seq));
            saver.ready.notify_one();
        }
    }

    pub fn favorites(&self) -> io::Result<Vec<Favorite>> {
        let mut favorites: Vec<Favorite> = self
            .read("favorites.json", FAVORITES_FILE_LIMIT)?
            .unwrap_or_default();
        favorites.truncate(FAVORITES_LIMIT);
        Ok(favorites)
    }

    pub fn save_favorites(&self, favorites: &[Favorite]) -> io::Result<()> {
        self.write("favorites.json", &favorites)
    }

    pub fn poster_dir(&self) -> PathBuf {
        self.directory.join("posters")
    }

    pub fn qr_dir(&self) -> PathBuf {
        self.directory.join("qr")
    }

    pub fn playback_log_path(&self) -> PathBuf {
        self.directory.join("last-playback.log")
    }

    pub fn cloud_accounts(&self) -> cloud::Accounts {
        self.read("cloud.json", FILE_LIMIT)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save_cloud_accounts(&self, accounts: &cloud::Accounts) -> io::Result<()> {
        self.write("cloud.json", accounts)
    }

    pub fn catalog_cache(&self) -> CatalogCache {
        self.read("catalog_cache.json", CACHE_LIMIT)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save_catalog_cache(&self, cache: &CatalogCache) -> io::Result<()> {
        self.write("catalog_cache.json", cache)
    }

    pub fn session(&self, origin: &Url) -> Option<Session> {
        let session: Session = self.read("session.json", 4096).ok().flatten()?;
        session.cookie_for(origin).ok()?;
        Some(session)
    }

    pub fn set_session(&self, session: Option<&Session>) -> io::Result<()> {
        if let Some(session) = session {
            self.write("session.json", session)
        } else {
            match fs::remove_file(self.directory.join("session.json")) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    pub fn local_cache(&self) -> PathBuf {
        self.directory.join("frames")
    }

    pub(crate) fn read<T: DeserializeOwned>(&self, name: &str, limit: u64) -> io::Result<Option<T>> {
        let file = match File::open(self.directory.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let cap = file
            .metadata()
            .map(|meta| (meta.len() + 1).min(limit + 1) as usize)
            .unwrap_or(0);
        let mut bytes = Vec::with_capacity(cap);
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "saved file too large",
            ));
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    pub(crate) fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let suffix = u64::from_ne_bytes(random);
        let temporary = self.directory.join(format!(".{name}.{suffix:016x}.new"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&temporary)?;
        let result = (|| {
            let mut writer = BufWriter::with_capacity(16 * 1024, file);
            serde_json::to_writer(&mut writer, value)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
            let file = writer
                .into_inner()
                .map_err(|error| error.into_error())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, self.directory.join(name))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
            return result;
        }
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

struct BackgroundLibrarySaver {
    seq: AtomicU64,
    written_seq: Mutex<HashMap<PathBuf, u64>>,
    pending: Mutex<Option<(Store, Library, u64)>>,
    ready: Condvar,
}

fn background_library_saver() -> &'static BackgroundLibrarySaver {
    static SAVER: OnceLock<BackgroundLibrarySaver> = OnceLock::new();
    SAVER.get_or_init(|| {
        let saver = BackgroundLibrarySaver {
            seq: AtomicU64::new(0),
            written_seq: Mutex::new(HashMap::new()),
            pending: Mutex::new(None),
            ready: Condvar::new(),
        };
        let _ = thread::Builder::new()
            .name("cinebox-save".into())
            .spawn(|| {
                let saver = background_library_saver();
                let mut guard = saver
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                loop {
                    while guard.is_none() {
                        guard = saver
                            .ready
                            .wait(guard)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    let Some((store, library, seq)) = guard.take() else {
                        continue;
                    };
                    drop(guard);
                    {
                        let mut written = saver
                            .written_seq
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let last = written.get(&store.directory).copied().unwrap_or(0);
                        if seq > last && store.write("library.json", &library).is_ok() {
                            written.insert(store.directory.clone(), seq);
                        }
                    }
                    guard = saver
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            });
        saver
    })
}

pub fn read_text_limited(path: &Path, limit: u64) -> io::Result<String> {
    let file = File::open(path)?;
    let cap = file
        .metadata()
        .map(|meta| meta.len().min(limit) as usize)
        .unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl Library {
    pub fn recent_for(&self, server_key: &str) -> Vec<&Watch> {
        self.history
            .iter()
            .filter(move |watch| {
                server_key.is_empty()
                    || watch.server == server_key
                    || watch.server == self.server
            })
            .collect()
    }

    pub fn record(&mut self, watch: Watch) {
        self.clock.watch(&watch);
        self.history.retain(|old| {
            old.server != watch.server
                || old.film.source_key != watch.film.source_key
                || old.film.vod_id != watch.film.vod_id
        });
        self.history.insert(0, watch);
        self.history.truncate(HISTORY_LIMIT);
    }

    pub fn record_cloud(&mut self, watch: CloudWatch) {
        self.clock.drive(&watch);
        self.cloud_history.retain(|old| {
            old.provider != watch.provider || old.item.id != watch.item.id
        });
        self.cloud_history.insert(0, watch);
        self.cloud_history.truncate(HISTORY_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::{Favorite, FavoriteSource, Library, SavedEpisode, Store, CUSTOM_SOURCE_LIMIT};
    use crate::api::{self, Episode, Film, Source};

    #[test]
    fn deserializes_v012_library_with_handheld_defaults() {
        let raw = r#"{"server":"https://tv.example.com","proxy":true,"history":[]}"#;
        let lib: Library = serde_json::from_str(raw).expect("v0.1.2 library parses");
        assert_eq!(lib.server, "https://tv.example.com");
        assert!(lib.proxy);
        assert!(lib.cloud_video_only);
        assert!(lib.cloud_grid);
        assert!(lib.source_manifest.is_empty());
        assert!(lib.custom_sources.is_empty());
        assert!(lib.home_source_key.is_none());
        assert!(lib.cloud_history.is_empty());
    }

    #[test]
    fn legacy_quality_does_not_override_the_display_or_reset_saved_settings() {
        let raw = r#"{"quality":"Original","proxy":true,"cloud_grid":false}"#;
        let library: Library = serde_json::from_str(raw).unwrap();
        assert!(library.proxy);
        assert!(!library.cloud_grid);
        assert_eq!(library.cloud_quality, None);
        assert!(serde_json::to_value(library).unwrap().get("quality").is_none());
    }

    #[test]
    fn persists_quality_and_network_video_without_changing_catalog_or_cloud_settings() {
        for choice in crate::cloud::Quality::CHOICES {
            let mut library = Library { cloud_quality: choice, ..Library::default() };
            library.network_videos.push(crate::network::Video {
                url: api::http_url("https://example.test/a.m3u8?auth=a%2B").unwrap(),
                name: "Sample".to_owned(), position_ms: 3200, starred: true,
            });
            let copy: Library = serde_json::from_value(serde_json::to_value(library).unwrap()).unwrap();
            assert_eq!(copy.cloud_quality, choice);
            assert_eq!(copy.network_videos[0].position_ms, 3200);
            assert!(copy.network_videos[0].starred && copy.custom_sources.is_empty());
        }
    }

    #[test]
    fn persists_custom_sources_round_trip_and_enforces_limit() {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).expect("random suffix");
        let dir = std::env::temp_dir().join(format!(
            "gizlet-libretv-store-test-{:016x}",
            u64::from_ne_bytes(random)
        ));
        let store = Store {
            directory: dir.clone(),
        };
        let mut library = Library::default();
        library.home_source_key = Some("__hot__".to_owned());
        for index in 0..(CUSTOM_SOURCE_LIMIT + 5) {
            library.custom_sources.push(Source {
                key: format!("src_{index}"),
                name: format!("演示源 {index}"),
                url: format!("https://vod{index}.example.test/api.php/provide/vod"),
                detail: None,
                is_adult: false,
            });
        }
        store.save(&library).expect("save library");
        let loaded = store.load().expect("load library");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(loaded.custom_sources.len(), CUSTOM_SOURCE_LIMIT);
        assert_eq!(loaded.custom_sources[0].name, "演示源 0");
        assert_eq!(loaded.custom_sources[0].key, "src_0");
        assert!(loaded.home_source_key.is_none());
    }

    #[test]
    fn favorites_resolve_fresh_episode_urls_and_preserve_the_source() {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).expect("random suffix");
        let directory = std::env::temp_dir().join(format!(
            "cinebox-favorites-test-{:016x}",
            u64::from_ne_bytes(random)
        ));
        let store = Store {
            directory: directory.clone(),
        };
        assert!(store.favorites().unwrap().is_empty());
        let source = FavoriteSource::Direct("https://api.example.test/vod".into());
        let film = Film {
            source_key: "example".into(),
            source_name: "Example".into(),
            vod_id: "42".into(),
            name: "Test show".into(),
            poster: None,
            year: None,
            remarks: None,
        };
        let show = Favorite {
            source: source.clone(),
            film: film.clone(),
            episode: None,
        };
        let saved = SavedEpisode {
            key: 0,
            title: Some("Pilot".into()),
        };
        let favorite = Favorite {
            source: source.clone(),
            film: film.clone(),
            episode: Some(saved.clone()),
        };
        store.save_favorites(&[favorite.clone(), show.clone()]).unwrap();
        assert_eq!(store.favorites().unwrap(), [favorite, show]);
        let episodes = [
            Episode {
                key: 0,
                title: Some("Preview".into()),
                url: api::http_url("https://example.test/preview.m3u8").unwrap(),
            },
            Episode {
                key: 1,
                title: Some("Pilot".into()),
                url: api::http_url("https://example.test/fresh.m3u8").unwrap(),
            },
        ];
        assert_eq!(saved.resolve(&episodes).unwrap().key, 1);
        assert!(saved.resolve(&episodes[..1]).is_none());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn async_save_persists_without_overwriting_newer_sync_save() {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "cinebox-async-save-{:016x}",
            u64::from_ne_bytes(random)
        ));
        let store = Store {
            directory: directory.clone(),
        };
        let mut first = Library::default();
        first.server = "https://first.example".into();
        store.save_async(first);

        let mut newer = Library::default();
        newer.server = "https://newer.example".into();
        store.save(&newer).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(80));
        let loaded = store.load().unwrap();
        assert_eq!(loaded.server, "https://newer.example");

        let mut latest = Library::default();
        latest.server = "https://latest.example".into();
        store.save_async(latest);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if store.load().is_ok_and(|lib| lib.server == "https://latest.example") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "async save did not flush within timeout"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(directory);
    }
}
