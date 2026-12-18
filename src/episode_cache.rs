use crate::api::{Episode, Film};
use crate::download::{Failure, Job};
use crate::{local, App, FavoriteSource, PlaybackSource, Route};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use url::Url;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub root: PathBuf,
    pub folder: String,
    pub name: String,
}

impl Target {
    fn directory(&self) -> PathBuf {
        self.root.join("CineBox").join(&self.folder)
    }
}

pub fn saved(directory: &Path) -> HashSet<String> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path();
            if !local::supported(&path) {
                return None;
            }
            path.file_stem()?.to_str().map(str::to_owned)
        })
        .collect()
}

struct Task {
    target: Target,
    url: Url,
}

pub struct Picker {
    pub title: String,
    pub episodes: Arc<[Episode]>,
    pub selected: HashSet<usize>,
    pub page: usize,
    pub root: Option<PathBuf>,
    pub locations: Option<Vec<PathBuf>>,
    pub blocked: bool,
    folder: String,
    prefix: String,
    complete: HashSet<String>,
}

impl Picker {
    fn new(
        film: &Film,
        episodes: Arc<[Episode]>,
        root: Option<PathBuf>,
        blocked: bool,
        page: usize,
    ) -> Self {
        let source = crate::fnv_mix(0xcbf29ce484222325, film.source_key.as_bytes());
        let id = crate::fnv_mix(
            crate::fnv_u64(source, film.source_key.len() as u64),
            film.vod_id.as_bytes(),
        );
        let prefix: String = film
            .name
            .chars()
            .filter(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_'))
            .take(34)
            .collect();
        let prefix = if prefix.trim().is_empty() {
            "Video"
        } else {
            prefix.trim()
        }
        .to_owned();
        let folder = format!("{prefix}-{id:016x}");
        let mut picker = Self {
            title: film.name.clone(),
            episodes,
            root: None,
            locations: None,
            page,
            blocked,
            prefix,
            folder,
            complete: HashSet::new(),
            selected: HashSet::new(),
        };
        if let Some(root) = root {
            picker.set_root(root);
        }
        picker
    }

    fn set_root(&mut self, root: PathBuf) {
        self.complete = saved(&root.join("CineBox").join(&self.folder));
        self.root = Some(root);
        self.locations = None;
        self.selected.clear();
    }

    fn target(&self, index: usize) -> Option<Target> {
        let episode = self.episodes.get(index)?;
        Some(Target {
            root: self.root.clone()?,
            folder: self.folder.clone(),
            name: format!("{} EP{:03}", self.prefix, episode.key.saturating_add(1)),
        })
    }
}

#[derive(Default)]
pub struct Cache {
    pub picker: Option<Picker>,
    pub running: Option<Target>,
    pub progress: u64,
    queue: VecDeque<Task>,
    failed: HashMap<Target, Failure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Available,
    Selected,
    Queued,
    Running,
    Saved,
    Failed,
}

impl Cache {
    pub fn status(&self, picker: &Picker, index: usize) -> Status {
        let Some(target) = picker.target(index) else {
            return Status::Available;
        };
        if picker.complete.contains(&target.name) {
            Status::Saved
        } else if self.running.as_ref() == Some(&target) {
            Status::Running
        } else if self.queue.iter().any(|task| task.target == target) {
            Status::Queued
        } else if picker.selected.contains(&index) {
            Status::Selected
        } else if self.failed.contains_key(&target) {
            Status::Failed
        } else {
            Status::Available
        }
    }

    pub fn pending(&self) -> usize {
        self.queue.len() + usize::from(self.running.is_some())
    }

    pub fn update_progress(&mut self, mib: u64) -> bool {
        std::mem::replace(&mut self.progress, mib) != mib
    }

    pub fn choose_folder(&mut self) {
        if let Some(picker) = self.picker.as_mut() {
            let mut locations = local::roots();
            locations.retain(|path| path.is_dir());
            if let Some(root) = &picker.root {
                if root.is_dir() && !locations.contains(root) {
                    locations.insert(0, root.clone());
                }
            }
            picker.locations = Some(locations);
        }
    }

    pub fn back(&mut self) {
        if let Some(picker) = &mut self.picker {
            if picker.locations.take().is_some() && picker.root.is_some() {
                return;
            }
        }
        self.picker = None;
    }

    fn enqueue(&mut self) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.blocked {
            return;
        }
        let mut selected: Vec<_> = picker.selected.drain().collect();
        selected.sort_unstable();
        for index in selected {
            let Some(target) = picker.target(index) else {
                continue;
            };
            if picker.complete.contains(&target.name)
                || self.running.as_ref() == Some(&target)
                || self.queue.iter().any(|item| item.target == target)
            {
                continue;
            }
            self.failed.remove(&target);
            self.queue.push_back(Task {
                target,
                url: picker.episodes[index].url.clone(),
            });
        }
    }
}

impl App {
    pub fn cache_root(&self) -> Option<&PathBuf> {
        self.library
            .episode_cache_root
            .as_ref()
            .or(self.library.local_root.as_ref())
    }

    pub fn open_cache(&mut self) {
        let per_page = self.library.display.scale.results();
        let picker = match self.route {
            Route::Details => {
                let (Some(film), Some(detail)) = (&self.film, &self.detail) else {
                    return;
                };
                let blocked = self.library.proxy
                    && matches!(self.detail_source, Some(FavoriteSource::LibreTv(_)));
                Picker::new(
                    film,
                    detail.episodes.clone().into(),
                    self.cache_root().cloned(),
                    blocked,
                    self.episode_page,
                )
            }
            Route::Playback => {
                let Some(active) = &self.active else { return };
                let PlaybackSource::Film {
                    film,
                    queue,
                    episode,
                    ..
                } = &active.source
                else {
                    return;
                };
                let index = queue
                    .iter()
                    .position(|item| item.key == *episode)
                    .unwrap_or_default();
                Picker::new(
                    film,
                    queue.clone(),
                    self.cache_root().cloned(),
                    active.request.proxy.is_some(),
                    index / per_page,
                )
            }
            _ => return,
        };
        let choose = !picker.blocked && picker.root.is_none();
        self.episode_cache.picker = Some(picker);
        if choose {
            self.episode_cache.choose_folder();
        }
    }

    pub fn set_episode_folder(&mut self, path: PathBuf) {
        if !path.is_dir() || !local::allowed(&path, &local::roots()) {
            return;
        }
        let Some(picker) = self.episode_cache.picker.as_mut() else {
            return;
        };
        if !picker
            .locations
            .as_ref()
            .is_some_and(|options| options.contains(&path))
        {
            return;
        }
        picker.set_root(path.clone());
        self.library.episode_cache_root = Some(path);
        self.save();
    }

    pub fn toggle_cached_episode(&mut self, index: usize) {
        let cache = &mut self.episode_cache;
        let Some(picker) = cache.picker.as_mut() else {
            return;
        };
        let Some(target) = picker.target(index) else {
            return;
        };
        if picker.blocked || picker.complete.contains(&target.name) {
            return;
        }
        if cache.running.as_ref() == Some(&target) {
            if let Some(job) = &self.download {
                job.cancel();
            }
        } else if let Some(at) = cache.queue.iter().position(|item| item.target == target) {
            cache.queue.remove(at);
        } else if !picker.selected.remove(&index) {
            picker.selected.insert(index);
        }
    }

    pub fn submit_episode_cache(&mut self) {
        if self.episode_cache.picker.as_ref().is_none_or(|picker| {
            picker.locations.is_some() || picker.selected.is_empty() || picker.blocked
        }) {
            return;
        }
        self.episode_cache.enqueue();
        self.begin_next_cache();
    }

    pub fn begin_next_cache(&mut self) -> bool {
        if self.download.is_some() {
            return false;
        }
        let cache = &mut self.episode_cache;
        let Some(task) = cache.queue.pop_front() else {
            return false;
        };
        let target = task.target;
        self.download = Some(Job::episode(
            target.root.clone(),
            target.folder.clone(),
            target.name.clone(),
            task.url,
        ));
        cache.running = Some(target);
        cache.progress = 0;
        true
    }

    pub fn finish_episode_cache(&mut self, result: Result<(), Failure>) {
        let cache = &mut self.episode_cache;
        let Some(target) = cache.running.take() else {
            return;
        };
        match result {
            Ok(()) => {
                if let Some(picker) = &mut cache.picker {
                    if picker.root.as_ref() == Some(&target.root) && picker.folder == target.folder
                    {
                        picker.complete.insert(target.name.clone());
                    }
                }
                if self
                    .local
                    .directory
                    .as_ref()
                    .is_some_and(|dir| target.directory().starts_with(dir))
                {
                    self.local.refresh(&self.store);
                }
                if cache.queue.is_empty() && cache.failed.is_empty() {
                    self.show_toast(if self.english {
                        "Saved · Local / Episode cache"
                    } else {
                        "缓存完成，可在「本地 → 剧集缓存」观看"
                    });
                }
            }
            Err(Failure::Cancelled) => {}
            Err(error) => {
                let message = error.label(self.english);
                if error == Failure::Disk {
                    cache.queue.retain(|item| item.target.root != target.root);
                }
                if cache.failed.len() >= 500 {
                    cache.failed.clear();
                }
                cache.failed.insert(target, error);
                self.show_toast(message);
            }
        }
        self.begin_next_cache();
    }

    pub fn open_cache_library(&mut self) {
        let Some(root) = self.cache_root() else {
            return;
        };
        let folder = root.join("CineBox");
        if !folder.is_dir() {
            self.show_toast(if self.english {
                "No cached episodes on this storage"
            } else {
                "当前存储目录还没有缓存的剧集"
            });
            return;
        }
        self.local.browse(Some(folder), true, &self.store);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker() -> Picker {
        let film: Film = serde_json::from_str(
            r#"{"sourceKey":"qa","sourceName":"example","vodId":"42","name":"My Show"}"#,
        )
        .unwrap();
        let episodes = (0..4)
            .map(|key| Episode {
                key,
                title: None,
                url: Url::parse(&format!("https://example.org/{key}.mp4")).unwrap(),
            })
            .collect::<Vec<_>>();
        Picker::new(&film, episodes.into(), Some("/home".into()), false, 0)
    }

    #[test]
    fn queues_only_confirmed_episodes_in_order_without_duplicates() {
        let mut picker = picker();
        picker.selected.extend([3, 1]);
        let mut cache = Cache {
            picker: Some(picker),
            ..Cache::default()
        };
        assert_eq!(cache.pending(), 0);
        cache.enqueue();
        cache.picker.as_mut().unwrap().selected.extend([1, 3]);
        cache.enqueue();
        assert_eq!(cache.pending(), 2);
        assert_eq!(cache.queue[0].target.name, "My Show EP002");
        assert_eq!(cache.queue[1].target.name, "My Show EP004");
        assert_eq!(
            cache.status(cache.picker.as_ref().unwrap(), 0),
            Status::Available
        );
    }

    #[test]
    fn blocks_proxy_and_previously_completed_episodes() {
        let mut picker = picker();
        picker.selected.insert(0);
        picker.blocked = true;
        let mut cache = Cache {
            picker: Some(picker),
            ..Cache::default()
        };
        cache.enqueue();
        assert_eq!(cache.pending(), 0);
        let picker = cache.picker.as_mut().unwrap();
        picker.blocked = false;
        picker.complete.insert(picker.target(0).unwrap().name);
        cache.enqueue();
        assert_eq!(cache.pending(), 0);
    }
}
