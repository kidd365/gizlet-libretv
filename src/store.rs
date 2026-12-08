use crate::api::{Episode, Film, Session, Source};
use crate::catalog::CatalogCache;
use crate::cloud;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use url::Url;

const HISTORY_LIMIT: usize = 24;
pub const CUSTOM_SOURCE_LIMIT: usize = 32;
pub const FAVORITES_LIMIT: usize = 128;
const FAVORITES_FILE_LIMIT: u64 = 2 * 1024 * 1024;
const FILE_LIMIT: u64 = 128 * 1024;
const CACHE_LIMIT: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub server: String,
    pub source_manifest: String,
    pub custom_sources: Vec<Source>,
    pub home_source_key: Option<String>,
    pub proxy: bool,
    pub quality: cloud::Quality,
    pub cloud_video_only: bool,
    pub cloud_grid: bool,
    pub history: Vec<Watch>,
    pub cloud_history: Vec<CloudWatch>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            server: String::new(),
            source_manifest: String::new(),
            custom_sources: Vec::new(),
            home_source_key: None,
            proxy: false,
            quality: cloud::Quality::Smooth480,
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
        if library.home_source_key.as_deref() == Some("__hot__") {
            library.home_source_key = None;
        }
        library.custom_sources.truncate(CUSTOM_SOURCE_LIMIT);
        library.history.truncate(HISTORY_LIMIT);
        library.cloud_history.truncate(HISTORY_LIMIT);
        Ok(library)
    }

    pub fn save(&self, library: &Library) -> io::Result<()> {
        self.write("library.json", library)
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

    fn read<T: DeserializeOwned>(&self, name: &str, limit: u64) -> io::Result<Option<T>> {
        let file = match File::open(self.directory.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "saved file too large",
            ));
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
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
        let mut file = options.open(&temporary)?;
        let result = (|| {
            serde_json::to_writer(&mut file, value)?;
            file.write_all(b"\n")?;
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

pub fn read_text_limited(path: &Path, limit: u64) -> io::Result<String> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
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
        self.history.retain(|old| {
            old.server != watch.server
                || old.film.source_key != watch.film.source_key
                || old.film.vod_id != watch.film.vod_id
        });
        self.history.insert(0, watch);
        self.history.truncate(HISTORY_LIMIT);
    }

    pub fn record_cloud(&mut self, watch: CloudWatch) {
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
    use crate::cloud::Quality;

    #[test]
    fn deserializes_v012_library_with_handheld_defaults() {
        let raw = r#"{"server":"https://tv.example.com","proxy":true,"history":[]}"#;
        let lib: Library = serde_json::from_str(raw).expect("v0.1.2 library parses");
        assert_eq!(lib.server, "https://tv.example.com");
        assert!(lib.proxy);
        assert_eq!(lib.quality, Quality::Smooth480);
        assert!(lib.cloud_video_only);
        assert!(lib.cloud_grid);
        assert!(lib.source_manifest.is_empty());
        assert!(lib.custom_sources.is_empty());
        assert!(lib.home_source_key.is_none());
        assert!(lib.cloud_history.is_empty());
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
            "palmreel-favorites-test-{:016x}",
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
}
