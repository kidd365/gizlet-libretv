use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Traffic(Arc<AtomicU64>);

impl Traffic {
    pub fn count<Reader: Read>(&self, source: Reader) -> impl Read {
        Counted {
            source,
            traffic: self.clone(),
        }
    }

    pub fn total(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct Counted<Reader> {
    source: Reader,
    traffic: Traffic,
}

impl<Reader: Read> Read for Counted<Reader> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let read = self.source.read(data)?;
        self.traffic.0.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

pub struct Rate {
    last: Instant,
    bytes: u64,
    previous: Option<(u64, Duration)>,
    pub value: Option<u64>,
}

impl Rate {
    pub fn new(now: Instant) -> Self {
        Self {
            last: now,
            bytes: 0,
            previous: None,
            value: None,
        }
    }

    pub fn update(&mut self, now: Instant, bytes: u64) -> bool {
        let elapsed = now.saturating_duration_since(self.last);
        if elapsed < Duration::from_secs(1) {
            return false;
        }
        let received = bytes.saturating_sub(self.bytes);
        self.last = now;
        self.bytes = bytes;
        let (older, window) = self
            .previous
            .replace((received, elapsed))
            .unwrap_or_default();
        let rate = ((received + older) as f64 / (elapsed + window).as_secs_f64()).round() as u64;
        self.value.replace(rate) != Some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_reads_and_cache_replay_count_upstream_once() {
        let counter = Traffic::default();
        let mut buffer = Vec::new();
        counter
            .count(&[0u8; 500][..])
            .read_to_end(&mut buffer)
            .unwrap();
        counter
            .clone()
            .count(&[0u8; 200][..])
            .read_to_end(&mut buffer)
            .unwrap();
        let mut cached = &buffer[..];
        io::copy(&mut cached, &mut io::sink()).unwrap();
        assert_eq!(counter.total(), 700);
        let now = Instant::now();
        let mut rate = Rate::new(now);
        assert!(!rate.update(now, 700));
        for (second, expected) in [(1, 700), (2, 350), (3, 0)] {
            assert!(rate.update(now + Duration::from_secs(second), 700));
            assert_eq!(rate.value, Some(expected));
        }
    }
}
