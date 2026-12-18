use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Video {
    pub path: PathBuf,
    pub id: String,
    pub title: String,
    pub year: String,
    pub season: u32,
    pub episode: Option<u32>,
    pub plot: String,
    pub animation: bool,
    pub bytes: u64,
    pub added: u64,
    pub cover: Option<PathBuf>,
    #[serde(default)]
    pub dimensions: (u32, u32),
    pub duration: u64,
    pub video: String,
    pub audio: String,
    stamp: u64,
}

impl Video {
    pub fn name(&self) -> String {
        if let Some(number) = self.episode {
            if self
                .path
                .ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .is_some_and(|dir| dir == "CineBox")
            {
                return format!("{} · EP{number:02}", self.title);
            }
            format!(
                "S{:02}E{number:02} · {}",
                self.season,
                self.path.file_stem().unwrap_or_default().to_string_lossy()
            )
        } else {
            format!("{} {}", self.title, self.year).trim().to_string()
        }
    }

    fn group_key(&self) -> (PathBuf, String, String) {
        let folder = self.path.parent().unwrap_or(Path::new(""));
        let root = if self.episode.is_none() {
            self.path.as_path()
        } else if season_label(folder).is_some() {
            folder.parent().unwrap_or(folder)
        } else {
            folder
        };
        (root.to_owned(), self.title.clone(), self.year.clone())
    }
}

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp4" | "mkv" | "mov" | "m4v" | "ts" | "m2ts" | "webm"
            )
        })
}

fn season_label(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let number = name
        .strip_prefix("season")
        .or_else(|| name.strip_prefix('s'))
        .or_else(|| name.strip_prefix('第')?.strip_suffix('季'))?;
    number.trim().parse().ok()
}

fn number(text: &str) -> Option<(u32, &str)> {
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=5).contains(&end) {
        return None;
    }
    Some((text[..end].parse().ok()?, &text[end..]))
}

fn episode_marker(text: &str) -> Option<(usize, Option<u32>, u32)> {
    let lowercase = text.to_ascii_lowercase();
    for (index, _) in lowercase.char_indices() {
        let rest = &lowercase[index..];
        if let Some((season, after)) = rest.strip_prefix('s').and_then(number) {
            if let Some((episode, _)) = after
                .trim_start_matches([' ', '.', '-'])
                .strip_prefix('e')
                .and_then(number)
            {
                return Some((index, Some(season), episode));
            }
        }
        if let Some((episode, _)) = rest
            .strip_prefix("ep")
            .and_then(|part| number(part.trim_start()))
        {
            return Some((index, None, episode));
        }
        if let Some((episode, after)) = rest
            .strip_prefix('第')
            .and_then(|part| number(part.trim_start()))
        {
            if after.trim_start().starts_with('集') {
                return Some((index, None, episode));
            }
        }
    }
    None
}

fn tag(text: &str, key: &str) -> Option<String> {
    let raw = text
        .split_once(&format!("<{key}>"))?
        .1
        .split_once(&format!("</{key}>"))?
        .0
        .trim();
    let value = raw
        .strip_prefix("<![CDATA[")
        .and_then(|body| body.strip_suffix("]]>"))
        .unwrap_or(raw);
    (!value.is_empty()).then(|| {
        value
            .chars()
            .take(512)
            .collect::<String>()
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
    })
}

fn sidecars(path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let folder = path.parent().unwrap_or(Path::new(""));
    let valid = |candidate: &PathBuf| {
        candidate
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
    };
    let image = ["jpg", "png", "jpeg", "JPG", "PNG"]
        .into_iter()
        .map(|ext| path.with_extension(ext))
        .chain(
            ["poster.jpg", "folder.png", "poster.png", "folder.jpg"].map(|name| folder.join(name)),
        )
        .find(valid);
    let nfo = [
        path.with_extension("nfo"),
        folder.join("movie.nfo"),
        folder.join("tvshow.nfo"),
    ]
    .into_iter()
    .find(valid);
    (image, nfo)
}

fn identify(path: &Path, nfo: &str) -> Video {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let folder = path.parent().unwrap_or(Path::new(""));
    let season_dir = season_label(folder);
    let series_dir = if season_dir.is_some() {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    };
    let marker = episode_marker(&stem);
    let mut name = marker
        .map_or(stem.as_ref(), |(index, _, _)| &stem[..index])
        .trim_matches([' ', '.', '_', '-', '[', ']', '(', ')']);
    if name.is_empty() {
        name = series_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&stem);
    }
    let mut year = tag(nfo, "year").unwrap_or_default();
    if let Some((index, value)) = name.rmatch_indices(|ch: char| !ch.is_ascii_digit()).next() {
        let digits = &name[index + value.len()..];
        if digits.len() == 4
            && digits
                .parse::<u32>()
                .is_ok_and(|year| (1888..=2100).contains(&year))
            && index > 0
            && matches!(value, " " | "." | "-" | "_" | "(" | "[")
        {
            if year.is_empty() {
                year = digits.into();
            }
            name = name[..index].trim_end_matches([' ', '.', '-', '_']);
        }
    }
    let episode = tag(nfo, "episode")
        .and_then(|text| text.parse().ok())
        .or_else(|| marker.map(|item| item.2));
    let title = tag(nfo, "showtitle")
        .or_else(|| {
            (episode.is_none() || nfo.contains("<tvshow>"))
                .then(|| tag(nfo, "title"))
                .flatten()
        })
        .unwrap_or_else(|| name.to_owned());
    let season = tag(nfo, "season")
        .and_then(|text| text.parse().ok())
        .or_else(|| marker.and_then(|item| item.1))
        .or(season_dir)
        .unwrap_or(1);
    let genre = format!(
        "{} {}",
        tag(nfo, "genre").unwrap_or_default(),
        folder.to_string_lossy()
    )
    .to_lowercase();
    Video {
        path: path.to_owned(),
        title,
        year,
        season,
        episode,
        plot: tag(nfo, "plot").unwrap_or_default(),
        animation: ["动漫", "动画", "animation", "anime"]
            .iter()
            .any(|word| genre.contains(word)),
        ..Video::default()
    }
}

fn stamp(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
        ^ meta.len()
}

fn fingerprint(path: &Path, length: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hash = crate::fnv_u64(0xcbf29ce484222325, length);
    let mut sample = [0; 8192];
    for offset in [0, length / 2, length.saturating_sub(sample.len() as u64)] {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let size = file.read(&mut sample).ok()?;
        hash = crate::fnv_mix(hash, &sample[..size]);
    }
    Some(format!("{length:x}-{hash:016x}"))
}

pub fn roots() -> Vec<PathBuf> {
    if let Some(paths) = std::env::var_os("CINEBOX_VIDEO_ROOTS") {
        return std::env::split_paths(&paths)
            .filter(|path| path.is_absolute())
            .collect();
    }
    let mut paths = if cfg!(feature = "gizlet-os") {
        ["/home", "/media", "/mnt/sdcard", "/mnt/sdcard2"]
            .map(PathBuf::from)
            .to_vec()
    } else {
        vec![PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Videos")]
    };
    if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            if parts
                .next()
                .is_some_and(|dev| dev.starts_with("/dev/mmcblk"))
            {
                if let Some(root) = parts
                    .next()
                    .filter(|root| root.starts_with("/mnt/") || root.starts_with("/media/"))
                {
                    paths.push(root.replace("\\040", " ").into());
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

pub fn allowed(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
        && path.canonicalize().is_ok_and(|actual| actual == path)
}

#[derive(Default)]
struct Listing {
    folders: Vec<PathBuf>,
    files: Vec<Video>,
    missing: bool,
}

fn scan(root: &Path, recursive: bool, previous: Vec<Video>, cache: &Path) -> Listing {
    let mut result = Listing::default();
    let mut todo = vec![root.to_owned()];
    let mut old: HashMap<_, _> = previous
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    let added = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    while let Some(dir) = todo.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            result.missing = true;
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if dir == root {
                    result.folders.push(path.clone());
                }
                if recursive && path.components().count() < 64 {
                    todo.push(path);
                }
                continue;
            }
            if !kind.is_file() || !supported(&path) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let (cover, nfo) = sidecars(&path);
            let revision = [cover.as_ref(), nfo.as_ref()]
                .into_iter()
                .flatten()
                .filter_map(|path| path.metadata().ok())
                .fold(stamp(&meta), |value, meta| {
                    value.rotate_left(1) ^ stamp(&meta)
                });
            let old_entry = old.remove(&path);
            if let Some(video) = old_entry.as_ref().filter(|item| {
                item.stamp == revision
                    && item.duration > 0
                    && item
                        .cover
                        .as_ref()
                        .is_some_and(|cover| cover.is_file() && item.dimensions.0 > 0)
            }) {
                result.files.push(video.clone());
                continue;
            }
            let Some(id) = fingerprint(&path, meta.len()) else {
                continue;
            };
            let data = nfo
                .and_then(|path| crate::store::read_text_limited(&path, 512 * 1024).ok())
                .unwrap_or_default();
            let mut video = identify(&path, &data);
            video.added = old_entry
                .filter(|item| item.id == id)
                .map_or(added, |item| item.added);
            video.stamp = revision;
            video.bytes = meta.len();
            video.id = id;
            video.cover = cover.and_then(|original| {
                let destination = cache.join(format!("cover-{}-{revision:x}.png", video.id));
                let metadata = original.metadata().ok()?;
                if metadata.len() > 16 * 1024 * 1024 {
                    return None;
                }
                let (width, height) = image::image_dimensions(&original).ok()?;
                if u64::from(width) * u64::from(height) > 16_000_000 {
                    return None;
                }
                fs::create_dir_all(cache).ok()?;
                image::open(original)
                    .ok()?
                    .thumbnail(360, 460)
                    .save(&destination)
                    .ok()?;
                Some(destination)
            });
            if let Some(info) =
                crate::playback::inspect_file(&path, cache, &video.id, video.cover.is_none())
            {
                video.duration = info.duration;
                video.video = info.video;
                video.audio = info.audio;
                if video.cover.is_none() {
                    video.cover = info.image;
                }
            }
            video.dimensions = video
                .cover
                .as_ref()
                .and_then(|path| image::image_dimensions(path).ok())
                .unwrap_or_default();
            result.files.push(video);
        }
    }
    result.files.sort_by(|left, right| {
        crate::natural_cmp(&left.path.to_string_lossy(), &right.path.to_string_lossy())
    });
    result.folders.sort();
    result
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    #[default]
    All,
    Movies,
    Series,
    Animation,
    Recent,
}

#[derive(Clone)]
pub struct Queue {
    pub files: Arc<[Video]>,
    pub index: usize,
}

#[derive(Default)]
pub struct Browser {
    pub directory: Option<PathBuf>,
    pub recursive: bool,
    pub folders: Vec<PathBuf>,
    pub videos: Arc<[Video]>,
    pub groups: Vec<Vec<usize>>,
    pub filter: Filter,
    pub group: Option<usize>,
    pub season: Option<u32>,
    pub details: Option<usize>,
    pub error: bool,
    pub loading: bool,
    pub page: usize,
    job: Option<mpsc::Receiver<Listing>>,
    last_scan: Option<Instant>,
}

impl Browser {
    pub fn browse(&mut self, path: Option<PathBuf>, recursive: bool, store: &Store) {
        self.details = None;
        self.group = None;
        self.season = None;
        self.page = 0;
        self.filter = Filter::All;
        self.recursive = recursive;
        self.directory = path;
        self.videos = Arc::default();
        self.groups.clear();
        self.folders.clear();
        self.job = None;
        self.error = false;
        self.loading = false;
        self.refresh(store);
    }

    pub fn refresh(&mut self, store: &Store) {
        if self.job.is_some() || self.details.is_some() || self.group.is_some() {
            return;
        }
        self.last_scan = Some(Instant::now());
        let Some(root) = self.directory.clone() else {
            self.folders = roots().into_iter().filter(|path| path.is_dir()).collect();
            return;
        };
        if !allowed(&root, &roots()) {
            self.error = true;
            self.folders.clear();
            self.videos = Arc::default();
            self.groups.clear();
            self.details = None;
            self.group = None;
            return;
        }
        let recursive = self.recursive;
        let store = store.clone();
        let (sender, receiver) = mpsc::channel();
        self.job = Some(receiver);
        self.loading = true;
        std::thread::spawn(move || {
            let old = store
                .read("local-index.json", 16 * 1024 * 1024)
                .ok()
                .flatten()
                .unwrap_or_default();
            let listing = scan(&root, recursive, old, &store.local_cache());
            if !listing.missing {
                let _ = store.write("local-index.json", &listing.files);
            }
            let _ = sender.send(listing);
        });
    }

    pub fn poll(&mut self, store: &Store, active: bool) -> bool {
        if let Some(job) = &self.job {
            match job.try_recv() {
                Ok(listing) => {
                    if self.group.is_some() || self.details.is_some() {
                        self.job = None;
                        self.loading = false;
                        self.last_scan = None;
                        return true;
                    }
                    self.loading = false;
                    self.job = None;
                    self.error = listing.missing;
                    self.last_scan = Some(Instant::now());
                    self.folders = listing.folders;
                    self.videos = listing.files.into();
                    self.regroup();
                    return true;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(_) => {
                    self.job = None;
                    self.loading = false;
                    self.error = true;
                    return true;
                }
            }
        }
        if active
            && self.group.is_none()
            && self.details.is_none()
            && self
                .last_scan
                .is_none_or(|last| last.elapsed().as_secs() >= 45)
        {
            self.refresh(store);
            return true;
        }
        false
    }

    pub fn regroup(&mut self) {
        let mut groups = BTreeMap::new();
        for (index, video) in self.videos.iter().enumerate() {
            let include = match self.filter {
                Filter::Movies => video.episode.is_none() && !video.animation,
                Filter::Series => video.episode.is_some() && !video.animation,
                Filter::Animation => video.animation,
                _ => true,
            };
            if include {
                groups
                    .entry(video.group_key())
                    .or_insert_with(Vec::new)
                    .push(index);
            }
        }
        self.groups = groups.into_values().collect();
        for group in &mut self.groups {
            group.sort_by_key(|index| (self.videos[*index].season, self.videos[*index].episode));
        }
        if self.filter == Filter::Recent {
            self.groups.sort_by_cached_key(|group| {
                std::cmp::Reverse(group.iter().map(|index| self.videos[*index].added).max())
            });
        }
        self.page = self.page.min(self.groups.len().saturating_sub(1) / 24);
    }

    pub fn seasons(&self, group: usize) -> Vec<u32> {
        self.groups
            .get(group)
            .map(|items| {
                let mut seen = HashSet::new();
                items
                    .iter()
                    .filter_map(|index| {
                        let season = self.videos[*index].season;
                        seen.insert(season).then_some(season)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn queue(&self, index: usize) -> Option<Queue> {
        let video = self.videos.get(index)?;
        let entries: Vec<_> = if let Some(group) = self.group {
            self.groups
                .get(group)?
                .iter()
                .map(|index| self.videos[*index].clone())
                .collect()
        } else {
            self.videos
                .iter()
                .filter(|candidate| candidate.path.parent() == video.path.parent())
                .cloned()
                .collect()
        };
        let index = entries.iter().position(|item| item.path == video.path)?;
        Some(Queue {
            files: entries.into(),
            index,
        })
    }

    pub fn back(&mut self, store: &Store) -> bool {
        if self.details.take().is_some() {
            if self
                .group
                .is_some_and(|index| self.groups.get(index).is_some_and(|items| items.len() == 1))
            {
                self.group = None;
            }
            return true;
        }
        if self.group.take().is_some() {
            self.season = None;
            return true;
        }
        let Some(root) = &self.directory else {
            return false;
        };
        if self.recursive {
            self.browse(Some(root.clone()), false, store);
        } else {
            let parent = root
                .parent()
                .filter(|path| allowed(path, &roots()))
                .map(Path::to_owned);
            self.browse(parent, false, store);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_local_video_metadata_without_guessing() {
        for (file, expected, season, episode) in [
            ("Title.S01E02.mkv", "Title", 1, Some(2)),
            ("剧名 EP02.mp4", "剧名", 1, Some(2)),
            ("剧名 第 2 集.ts", "剧名", 1, Some(2)),
            ("剧名/Season 3/EP09.webm", "剧名", 3, Some(9)),
            ("Family 2022-09-12.mov", "Family 2022-09-12", 1, None),
        ] {
            let entry = identify(Path::new(file), "");
            assert_eq!(
                (entry.title.as_str(), entry.season, entry.episode),
                (expected, season, episode)
            );
        }
        assert_eq!(identify(Path::new("Film (2021).mp4"), "").year, "2021");
        let entry = identify(
            Path::new("Film.m4v"),
            "<title>River</title><year>1999</year><genre>动画</genre>",
        );
        assert!(entry.animation);
        assert_eq!(entry.title, "River");
        for ext in ["MP4", "mkv", "MOV", "m4v", "ts", "m2ts", "WebM"] {
            assert!(supported(Path::new(&format!("x.{ext}"))));
        }
        assert!(!supported(Path::new("x.avi")));
        assert!(!supported(Path::new("x.mp3")));
    }

    #[test]
    fn groups_missing_episodes_and_seasons_but_not_namesakes() {
        let mut browser = Browser {
            videos: [
                "a/City/Season 02/EP2.mp4",
                "a/City/Season 01/EP9.mp4",
                "a/City/Season 01/EP1.mp4",
                "b/City/Season 01/EP3.mp4",
            ]
            .map(|path| identify(Path::new(path), ""))
            .into(),
            ..Default::default()
        };
        browser.regroup();
        assert_eq!(browser.groups, vec![vec![2, 1, 0], vec![3]]);
        assert_eq!(browser.seasons(0), vec![1, 2]);
    }
}
