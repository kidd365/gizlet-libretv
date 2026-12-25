use crate::{api, cloud, session::Timer, Active, PlaybackSource};
use std::io::Read;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub enum Prepared {
    Manifest(String),
    Cloud(cloud::Stream),
}

pub struct Pending {
    index: usize,
    receiver: Receiver<Prepared>,
}

fn near_end(position: u64, duration: u64, timer: Timer, now: Instant) -> bool {
    let remaining = duration.saturating_sub(position);
    duration >= 5000
        && remaining <= 25_000
        && !timer.expired(now + Duration::from_millis(remaining), true)
}

impl Active {
    pub fn prepare(&mut self, timer: Timer, accounts: &cloud::Accounts, screen: cloud::Quality) {
        if self.media.ended() {
            return;
        }
        let (Some(duration), Some(position)) = (self.media.duration(), self.media.position())
        else {
            return;
        };
        if self.media.target().is_some()
            || self.media.error.is_some()
            || !near_end(position, duration, timer, Instant::now())
        {
            self.pending = None;
            return;
        }
        if self.media.paused || self.pending.is_some() || self.media.info.buffering < 100 {
            return;
        }
        let Some(index) = self.adjacent(1) else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(Pending { index, receiver });
        match &self.source {
            PlaybackSource::Cloud {
                provider, siblings, preference, ..
            } => {
                let Some(account) = accounts.get(*provider) else {
                    return;
                };
                let cookie = account.cookie.clone();
                let preference = *preference;
                let provider = *provider;
                let item = siblings[index].clone();
                std::thread::spawn(move || {
                    if let Ok(stream) = cloud::resolve_stream(provider, &cookie, &item, preference, screen) {
                        let _ = sender.send(Prepared::Cloud(stream));
                    }
                });
            }
            PlaybackSource::Film { queue, .. } if self.request.proxy.is_none() => {
                let url = queue[index].url.clone();
                std::thread::spawn(move || {
                    let http = api::agent(Duration::from_secs(7));
                    if let Ok(response) = http.get(url.as_str()).call() {
                        if !response.status().is_success() {
                            return;
                        }
                        let mut text = String::new();
                        if response
                            .into_body()
                            .into_reader()
                            .take(1024 * 1024 + 1)
                            .read_to_string(&mut text)
                            .is_ok()
                            && text.len() <= 1024 * 1024
                            && text.trim_start().starts_with("#EXTM3U")
                            && text.contains("#EXT-X-ENDLIST")
                            && crate::relay::can_rewrite_manifest(&url, &text)
                        {
                            let _ = sender.send(Prepared::Manifest(text));
                        }
                    }
                });
            }
            PlaybackSource::Local(queue) => {
                let file = queue.files[index].path.clone();
                std::thread::spawn(move || {
                    if crate::local::allowed(&file, &crate::local::roots()) {
                        if let Ok(handle) = std::fs::File::open(file) {
                            let _ =
                                std::io::copy(&mut handle.take(512 * 1024), &mut std::io::sink());
                        }
                    }
                });
            }
            _ => {}
        }
    }

    pub fn prepared(&self, index: usize) -> Option<Prepared> {
        let item = self.pending.as_ref()?;
        (item.index == index)
            .then(|| item.receiver.try_recv().ok())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_only_before_natural_end() {
        let now = Instant::now();
        assert!(near_end(76_000, 100_000, Timer::Off, now));
        assert!(!near_end(74_000, 100_000, Timer::Off, now));
        assert!(!near_end(90_000, 100_000, Timer::End, now));
        assert!(!near_end(
            90_000,
            100_000,
            Timer::Minutes(15, now + Duration::from_secs(8)),
            now
        ));
    }
}
