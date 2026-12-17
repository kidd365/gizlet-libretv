use crate::{App, Detail, Favorite, MediaData, MediaIntent, Store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Default, Serialize, Deserialize)]
struct Episodes {
    seen: HashSet<u64>,
    unread: usize,
}

fn id(favorite: &Favorite) -> String {
    let bytes = serde_json::to_vec(&(
        &favorite.source,
        &favorite.film.source_key,
        &favorite.film.vod_id,
    ))
    .unwrap_or_default();
    format!("{:016x}", crate::fnv_mix(0xcbf29ce484222325, &bytes))
}

fn episodes(detail: &Detail) -> HashSet<u64> {
    detail
        .episodes
        .iter()
        .map(|episode| {
            let text = episode.title.as_deref().unwrap_or("").trim();
            if text.is_empty() {
                episode.key as u64
            } else {
                crate::fnv_mix(0xcbf29ce484222325, text.as_bytes())
            }
        })
        .collect()
}

#[derive(Default)]
pub struct Updates {
    entries: HashMap<String, Episodes>,
    checked: Option<Instant>,
    pending: Option<mpsc::Receiver<(String, HashSet<u64>)>>,
}

impl Updates {
    pub fn load(store: &Store) -> Self {
        Self {
            entries: store
                .read("updates.json", 4 * 1024 * 1024)
                .ok()
                .flatten()
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    fn observe(&mut self, key: String, now: HashSet<u64>) {
        let entry = self.entries.entry(key).or_default();
        if !entry.seen.is_empty() {
            entry.unread += now.difference(&entry.seen).count();
        }
        entry.seen.extend(now);
    }

    pub fn count(&self, favorite: &Favorite) -> usize {
        if favorite.episode.is_some() {
            return 0;
        }
        self.entries
            .get(&id(favorite))
            .map_or(0, |item| item.unread)
    }

    pub fn read(&mut self, store: &Store, favorite: &Favorite, detail: Option<&Detail>) {
        let key = id(favorite);
        if let Some(detail) = detail {
            self.observe(key.clone(), episodes(detail));
        }
        if let Some(item) = self.entries.get_mut(&key) {
            item.unread = 0;
            let _ = store.write("updates.json", &self.entries);
        }
    }

    pub fn poll(&mut self, store: &Store) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        let mut results = Vec::new();
        let finished = loop {
            match receiver.try_recv() {
                Ok(entry) => results.push(entry),
                Err(mpsc::TryRecvError::Disconnected) => break true,
                Err(mpsc::TryRecvError::Empty) => break false,
            }
        };
        if finished {
            self.pending = None;
        }
        if results.is_empty() {
            return finished;
        }
        for (key, available) in results {
            self.observe(key, available);
        }
        let _ = store.write("updates.json", &self.entries);
        true
    }
}

impl App {
    pub fn check_updates(&mut self, force: bool) {
        if self.session_ui.private
            || self.updates.pending.is_some()
            || self.favorites.is_empty()
            || (!force
                && self
                    .updates
                    .checked
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(1800)))
        {
            return;
        }
        let server = self.library.server.clone();
        let custom = self.library.custom_sources.clone();
        let cached = self.direct_sources.clone();
        let session = self.session.clone();
        let english = self.english;
        let titles: HashMap<_, _> = self
            .favorites
            .iter()
            .filter(|favorite| favorite.episode.is_none())
            .map(|favorite| (id(favorite), favorite.clone()))
            .collect();
        self.updates
            .entries
            .retain(|key, _| titles.contains_key(key));
        self.updates.checked = Some(Instant::now());
        let (sender, receiver) = mpsc::channel();
        self.updates.pending = Some(receiver);
        std::thread::spawn(move || {
            for (key, favorite) in titles {
                let intent = MediaIntent::Details {
                    film: favorite.film,
                    resume: None,
                    favorite_source: Some(favorite.source),
                };
                let remote = crate::run_media_intent(
                    &server,
                    "",
                    custom.clone(),
                    cached.clone(),
                    session.clone(),
                    None,
                    english,
                    intent,
                );
                if let Ok(MediaData::Details { detail, .. }) = remote.data {
                    if sender.send((key, episodes(&detail))).is_err() {
                        break;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unseen_episodes_increment_badge_even_after_a_partial_response() {
        let mut updates = Updates::default();
        let key = String::from("show");
        for (set, expected) in [
            (vec![1, 2], 0),
            (vec![3, 2, 1], 1),
            (vec![2], 1),
            (vec![1, 2, 3, 4], 2),
        ] {
            updates.observe(key.clone(), set.into_iter().collect());
            assert_eq!(updates.entries[&key].unread, expected);
        }
    }
}
