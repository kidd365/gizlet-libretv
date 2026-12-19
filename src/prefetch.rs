use crate::api;
use crate::relay::MediaSource;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

const WORKERS: usize = 4;
const WINDOW: usize = 8;
const SEGMENT_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_CACHE_BYTES: usize = 12 * 1024 * 1024;
const CLOUD_LOOKAHEAD: usize = 2;
const CLOUD_SEGMENT_LIMIT: u64 = (MAX_CACHE_BYTES / CLOUD_LOOKAHEAD) as u64;
const CLOUD_WAIT: Duration = Duration::from_secs(4);
const CLOUD_BACKOFF: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
const WAIT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Prefetch {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    traffic: crate::traffic::Traffic,
    source: Option<Arc<MediaSource>>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    stopped: bool,
    workers: usize,
    playlist: Option<Playlist>,
    generation: u64,
    current: Option<usize>,
    retry_after: Option<Instant>,
    entries: HashMap<usize, Segment>,
    served: u32,
    ready_hits: u32,
    misses: u32,
}

struct Playlist {
    segments: Vec<Url>,
    indices: HashMap<Url, usize>,
}

#[derive(Clone)]
pub(crate) struct SharedBytes(Arc<Vec<u8>>);

impl SharedBytes {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

impl AsRef<[u8]> for SharedBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl std::ops::Deref for SharedBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0.as_slice()
    }
}

enum Segment {
    Downloading,
    Ready(SharedBytes),
    Unavailable,
}

struct Job {
    generation: u64,
    index: usize,
    url: Url,
}

impl Prefetch {
    pub(crate) fn new(traffic: crate::traffic::Traffic, source: Option<Arc<MediaSource>>) -> Self {
        Self {
            shared: Arc::new(Shared {
                traffic,
                source,
                ..Default::default()
            }),
        }
    }

    pub(crate) fn install(&self, text: &str, resolve: impl Fn(&str) -> Option<Url>) {
        let Some(playlist) = Playlist::parse(text, resolve) else {
            return;
        };
        let Ok(mut state) = self.shared.state.lock() else {
            return;
        };
        if state.stopped
            || state
                .playlist
                .as_ref()
                .is_some_and(|previous| previous.segments == playlist.segments)
        {
            return;
        }
        state.playlist = Some(playlist);
        state.generation += 1;
        state.current = None;
        state.retry_after = None;
        state.entries.clear();
        if state.workers == 0 {
            let cloud = self.shared.source.is_some();
            let (workers, redirects) = if cloud {
                (CLOUD_LOOKAHEAD, 0)
            } else {
                (WORKERS, 5)
            };
            let http = api::redirect_agent(FETCH_TIMEOUT, redirects);
            for index in 0..workers {
                let shared = self.shared.clone();
                let http = http.clone();
                if thread::Builder::new()
                    .name(format!("palmreel-prefetch-{index}"))
                    .spawn(move || worker(&shared, &http))
                    .is_ok()
                {
                    state.workers += 1;
                }
            }
        }
        self.shared.changed.notify_all();
    }

    pub(crate) fn segment(&self, url: &Url) -> Option<SharedBytes> {
        let mut state = self.shared.state.lock().ok()?;
        if state.stopped || state.workers == 0 {
            return None;
        }
        let index = *state.playlist.as_ref()?.indices.get(url)?;
        let cloud = self.shared.source.is_some();
        let window = if cloud { CLOUD_LOOKAHEAD + 1 } else { WINDOW };
        let jumped = state
            .current
            .is_some_and(|current| index < current || index >= current + window);
        if jumped {
            state.generation += 1;
            state.entries.clear();
            state.entries.insert(index, Segment::Unavailable);
        }
        state.current = Some(index);
        state
            .entries
            .retain(|entry, _| *entry >= index && *entry < index + window);
        self.shared.changed.notify_all();
        if cloud && !state.entries.contains_key(&index) {
            return None;
        }
        let generation = state.generation;
        let deadline = Instant::now() + if cloud { CLOUD_WAIT } else { WAIT_TIMEOUT };
        let already_ready = matches!(state.entries.get(&index), Some(Segment::Ready(_)));
        while !state.stopped && state.generation == generation && state.current == Some(index) {
            match state.entries.get(&index) {
                Some(Segment::Ready(bytes)) => {
                    let bytes = bytes.clone();
                    if cloud {
                        state.entries.remove(&index);
                        self.shared.changed.notify_all();
                    }
                    state.served = state.served.saturating_add(1);
                    if already_ready {
                        state.ready_hits = state.ready_hits.saturating_add(1);
                    }
                    return Some(bytes);
                }
                Some(Segment::Unavailable) => break,
                _ => {}
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                if cloud {
                    state.entries.remove(&index);
                    state.retry_after = Some(Instant::now() + CLOUD_BACKOFF);
                }
                break;
            };
            let (next, _) = self.shared.changed.wait_timeout(state, remaining).ok()?;
            state = next;
        }
        state.misses = state.misses.saturating_add(1);
        None
    }

    pub(crate) fn stats(&self) -> Option<(u32, u32, u32)> {
        let state = self.shared.state.lock().ok()?;
        state.playlist.as_ref()?;
        Some((state.served, state.ready_hits, state.misses))
    }

    pub(crate) fn stop(&self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.stopped = true;
            state.playlist = None;
            state.entries.clear();
            self.shared.changed.notify_all();
        }
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Playlist {
    fn parse(text: &str, resolve: impl Fn(&str) -> Option<Url>) -> Option<Self> {
        if !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") {
            return None;
        }
        let mut ended = false;
        let mut expect_segment = false;
        let mut segments = Vec::new();
        let mut indices = HashMap::new();
        for line in text.lines().map(str::trim) {
            let tag = line.split(':').next()?;
            match tag {
                "#EXTINF" => expect_segment = true,
                "#EXT-X-ENDLIST" => ended = true,
                "#EXT-X-STREAM-INF" | "#EXT-X-BYTERANGE" | "#EXT-X-KEY" | "#EXT-X-MAP"
                | "#EXT-X-GAP" | "#EXT-X-PART" => return None,
                _ if !line.is_empty() && !line.starts_with('#') => {
                    if !expect_segment || segments.len() >= 16_384 {
                        return None;
                    }
                    expect_segment = false;
                    let url = resolve(line)?;
                    if indices.insert(url.clone(), segments.len()).is_some() {
                        return None;
                    }
                    segments.push(url);
                }
                _ => {}
            }
        }
        (ended && !expect_segment && segments.len() > 1).then_some(Self { segments, indices })
    }
}

impl State {
    fn cached_bytes(&self) -> usize {
        self.entries
            .values()
            .map(|seg| match seg {
                Segment::Ready(bytes) => bytes.len(),
                Segment::Downloading | Segment::Unavailable => 0,
            })
            .sum()
    }

    fn next_job(&mut self, cloud: bool) -> Option<Job> {
        let current = self.current?;
        let playlist = self.playlist.as_ref()?;
        let (first, count) = if cloud {
            let reserved = self
                .entries
                .values()
                .filter(|entry| !matches!(entry, Segment::Unavailable))
                .count();
            if reserved >= CLOUD_LOOKAHEAD || self.retry_after.is_some_and(|at| Instant::now() < at)
            {
                return None;
            }
            (current + 1, CLOUD_LOOKAHEAD)
        } else {
            (current, WINDOW)
        };
        let last = (first + count).min(playlist.segments.len());
        let cached = self.cached_bytes();
        let index = (first..last).find(|&index| {
            !self.entries.contains_key(&index) && (index == current || cached < MAX_CACHE_BYTES)
        })?;
        self.entries.insert(index, Segment::Downloading);
        Some(Job {
            generation: self.generation,
            index,
            url: playlist.segments[index].clone(),
        })
    }
}

fn worker(shared: &Shared, http: &ureq::Agent) {
    while let Ok(mut state) = shared.state.lock() {
        let job = loop {
            if state.stopped {
                return;
            }
            if let Some(job) = state.next_job(shared.source.is_some()) {
                break job;
            }
            let Ok(next) = shared.changed.wait(state) else {
                return;
            };
            state = next;
        };
        drop(state);
        let result = fetch(http, &job, shared)
            .map(Segment::Ready)
            .unwrap_or(Segment::Unavailable);
        if let Ok(mut state) = shared.state.lock() {
            if !state.stopped && state.generation == job.generation {
                let result = match result {
                    Segment::Ready(bytes) if state.cached_bytes() + bytes.len() > MAX_CACHE_BYTES => Segment::Unavailable,
                    value => value,
                };
                if let Some(entry) = state.entries.get_mut(&job.index) {
                    let backoff = shared.source.is_some() && matches!(result, Segment::Unavailable);
                    *entry = result;
                    if backoff {
                        state.retry_after = Some(Instant::now() + CLOUD_BACKOFF);
                    }
                }
            }
            shared.changed.notify_all();
        }
    }
}

fn fetch(http: &ureq::Agent, job: &Job, shared: &Shared) -> Option<SharedBytes> {
    let (response, limit) = if let Some(source) = &shared.source {
        let (_, response) = source.fetch(http, &job.url, None, false).ok()?;
        (response, CLOUD_SEGMENT_LIMIT)
    } else {
        let response = http
            .get(job.url.as_str())
            .header("Accept-Encoding", "identity")
            .call()
            .ok()?;
        (response, SEGMENT_LIMIT)
    };
    if response.status().as_u16() != 200 {
        return None;
    }
    let length = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|length| length.parse::<u64>().ok());
    if length.is_some_and(|length| length > limit) {
        return None;
    }
    let mut body = shared.traffic.count(response.into_body().into_reader());
    let mut prefix = [0; 188 * 3];
    body.read_exact(&mut prefix).ok()?;
    if prefix.chunks_exact(188).any(|packet| packet[0] != 0x47) {
        return None;
    }
    let mut data = Vec::with_capacity(length.unwrap_or(128 * 1024) as usize);
    data.extend_from_slice(&prefix);
    if shared.source.is_some() {
        let mut chunk = [0; 32 * 1024];
        while (data.len() as u64) < length.unwrap_or(limit + 1) {
            let state = shared.state.lock().ok()?;
            if state.stopped
                || state.generation != job.generation
                || !state.entries.contains_key(&job.index)
            {
                return None;
            }
            drop(state);
            let read = body.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            if data.len() + read > limit as usize {
                return None;
            }
            if data.len() + read > data.capacity() {
                let capacity = (data.capacity() * 2).min(limit as usize);
                data.reserve_exact(capacity - data.len());
            }
            data.extend_from_slice(&chunk[..read]);
        }
    } else {
        body.take(limit + 1 - prefix.len() as u64)
            .read_to_end(&mut data)
            .ok()?;
    }
    if data.len() as u64 > limit
        || length.is_some_and(|length| data.len() as u64 != length)
        || data.len() % 188 != 0
    {
        return None;
    }
    Some(SharedBytes(Arc::new(data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use tiny_http::{Response, Server};

    #[test]
    fn cloud_window_reserves_space_for_inflight_segments_and_backs_off() {
        let base = Url::parse("https://example.test/video/").unwrap();
        let manifest = "#EXTM3U\n#EXTINF:2,\na.ts\n#EXTINF:2,\nb.ts\n#EXTINF:2,\nc.ts\n#EXTINF:2,\nd.ts\n#EXT-X-ENDLIST";
        let mut state = State {
            current: Some(0),
            playlist: Playlist::parse(manifest, |path| base.join(path).ok()),
            ..State::default()
        };
        assert_eq!(state.next_job(true).unwrap().index, 1);
        assert_eq!(state.next_job(true).unwrap().index, 2);
        state.current = Some(1);
        assert!(state.next_job(true).is_none());
        state.entries.remove(&1);
        state.retry_after = Some(Instant::now() + CLOUD_BACKOFF);
        assert!(state.next_job(true).is_none());
        state.retry_after = Some(Instant::now());
        assert_eq!(state.next_job(true).unwrap().index, 3);
        assert!(state.entries.len() * CLOUD_SEGMENT_LIMIT as usize <= MAX_CACHE_BYTES);
    }

    #[test]
    fn prefetch_overlaps_downloads_and_discards_stale_work_after_a_seek() {
        let upstream = Server::http("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", upstream.server_addr())).unwrap();
        let manifest = format!(
            "#EXTM3U\n{}#EXT-X-ENDLIST\n",
            (0..20)
                .map(|index| format!("#EXTINF:2,\n{index}.ts\n"))
                .collect::<String>()
        );
        let cache = Prefetch::default();
        cache.install(&manifest, |path| base.join(path).ok());
        let (results, completed) = mpsc::channel();
        thread::scope(|scope| {
            let first = base.join("0.ts").unwrap();
            let cache_ref = &cache;
            scope.spawn(move || results.send(cache_ref.segment(&first)).unwrap());
            let mut requests = (0..WORKERS)
                .map(|_| upstream.recv_timeout(Duration::from_secs(3)).unwrap().unwrap())
                .collect::<Vec<_>>();
            requests.sort_by(|left, right| left.url().cmp(right.url()));
            for (index, request) in requests.into_iter().enumerate() {
                assert_eq!(request.url(), format!("/{index}.ts"));
                let mut data = vec![index as u8; 188 * 3];
                for packet in data.chunks_exact_mut(188) {
                    packet[0] = 0x47;
                }
                request.respond(Response::from_data(data)).unwrap();
            }
            let first = completed.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(first[1], 0);
        });
        let second = cache.segment(&base.join("1.ts").unwrap()).unwrap();
        assert_eq!(second[1], 1);
        assert!(cache.segment(&base.join("16.ts").unwrap()).is_none());
        assert_eq!(cache.stats().map(|stats| (stats.0, stats.2)), Some((2, 1)));
        cache.stop();
        assert!(cache.segment(&base.join("17.ts").unwrap()).is_none());
    }

    #[test]
    fn live_encrypted_and_byte_range_manifests_keep_the_original_download_path() {
        let base = Url::parse("https://example.test/playlist").unwrap();
        let media = "#EXTINF:2,\none.ts\n#EXTINF:2,\ntwo.ts\n";
        for tag in [
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n",
            "#EXT-X-MAP:URI=\"init.mp4\"\n",
            "#EXT-X-BYTERANGE:512@0\n",
        ] {
            let manifest = format!("#EXTM3U\n{tag}{media}#EXT-X-ENDLIST\n");
            assert!(Playlist::parse(&manifest, |path| base.join(path).ok()).is_none());
        }
        let live = format!("#EXTM3U\n{media}");
        assert!(Playlist::parse(&live, |path| base.join(path).ok()).is_none());
    }

    #[test]
    fn prefetch_supports_large_1080p_segments_and_caps_total_cache_bytes() {
        let base = Url::parse("https://example.test/vod/").unwrap();
        let manifest = format!(
            "#EXTM3U\n{}#EXT-X-ENDLIST\n",
            (0..8)
                .map(|index| format!("#EXTINF:4,\n{index}.ts\n"))
                .collect::<String>()
        );
        let playlist = Playlist::parse(&manifest, |path| base.join(path).ok()).unwrap();
        let mut state = State {
            playlist: Some(playlist),
            current: Some(0),
            ..State::default()
        };
        // Fill 4 segments x 3.2 MiB = 12.8 MiB (> MAX_CACHE_BYTES = 12 MiB).
        let big = SharedBytes(Arc::new(vec![0x47; 3_200_000]));
        for idx in 0..4 {
            state.entries.insert(idx, Segment::Ready(big.clone()));
        }
        assert!(state.cached_bytes() >= MAX_CACHE_BYTES);
        // Lookahead segments pause while cached bytes exceed the budget.
        assert!(state.next_job(false).is_none());
        // Advancing past index 0..3 frees budget and resumes lookahead.
        state.current = Some(4);
        state.entries.retain(|entry, _| *entry >= 4);
        let job = state.next_job(false).expect("lookahead resumes once cache drains");
        assert_eq!(job.index, 4);
    }

    #[test]
    #[ignore]
    fn perf_bench_prefetch_4mb_wrap() {
        let mut raw = vec![0x47u8; 4 * 1024 * 1024];
        raw[1024] = 0x55;
        let t0 = Instant::now();
        for _ in 0..100 {
            let owned = raw.clone();
            let seg = Segment::Ready(SharedBytes(Arc::new(owned)));
            if let Segment::Ready(buf) = seg {
                std::hint::black_box(buf[1024]);
            }
        }
        let elapsed = t0.elapsed();
        eprintln!(
            "BENCH prefetch_4mb_wrap_100x: {:?} ({:.3} ms/op)",
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / 100.0
        );
    }
}
