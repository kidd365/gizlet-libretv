use crate::api;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageReader, Limits};
#[cfg(test)]
use image::ImageFormat;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};
use url::Url;

const MAX_BODY: u64 = 1536 * 1024;
const MAX_CACHE_FILES: usize = 120;
const KEEP_CACHE_FILES: usize = 96;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Clone)]
pub struct CoverJob {
    pub url: String,
    pub fallback: Option<String>,
    pub headers: Vec<(String, String)>,
    pub portrait: bool,
}

#[derive(Clone)]
struct CachedPoster {
    path: PathBuf,
    width: u32,
    height: u32,
}

pub struct Posters {
    dir: PathBuf,
    ready: HashMap<String, CachedPoster>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    sender: Option<Sender<CoverJob>>,
    receiver: Receiver<(String, Option<CachedPoster>)>,
    _workers: Vec<JoinHandle<()>>,
}

impl Posters {
    pub fn new(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        let (job_tx, job_rx) = mpsc::channel::<CoverJob>();
        let (done_tx, done_rx) = mpsc::channel::<(String, Option<CachedPoster>)>();
        let shared_rx = Arc::new(Mutex::new(job_rx));
        let mut workers = Vec::new();
        for index in 0..3 {
            let rx = shared_rx.clone();
            let tx = done_tx.clone();
            let out_dir = dir.clone();
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("libretv-cover-{index}"))
                .spawn(move || {
                    if index == 0 {
                        prune_cache(&out_dir);
                    }
                    let http = api::agent(Duration::from_secs(7));
                    let mut saved_count = 0usize;
                    loop {
                        let job = match rx.lock() {
                            Ok(guard) => guard.recv().ok(),
                            Err(_) => None,
                        };
                        let Some(job) = job else {
                            break;
                        };
                        let result = fetch_and_store(&http, &out_dir, &job, index);
                        if result.is_some() {
                            saved_count += 1;
                            if saved_count % 20 == 0 {
                                prune_cache(&out_dir);
                            }
                        }
                        if tx.send((job.url, result)).is_err() {
                            break;
                        }
                    }
                })
            {
                workers.push(handle);
            }
        }
        Self {
            dir,
            ready: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            sender: (!workers.is_empty()).then_some(job_tx),
            receiver: done_rx,
            _workers: workers,
        }
    }

    pub fn request(&mut self, job: CoverJob) {
        if job.url.trim().is_empty()
            || self.ready.contains_key(&job.url)
            || self.pending.contains(&job.url)
            || self.failed.contains(&job.url)
        {
            return;
        }
        let path = self.dir.join(cache_filename(&job.url));
        if let Some((width, height)) = read_png_dimensions(&path) {
            self.ready.insert(job.url, CachedPoster { path, width, height });
            return;
        }
        if let Some(sender) = self.sender.as_ref() {
            self.pending.insert(job.url.clone());
            let _ = sender.send(job);
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((url, cached)) = self.receiver.try_recv() {
            self.pending.remove(&url);
            if let Some(cached) = cached {
                self.ready.insert(url, cached);
                changed = true;
            } else {
                self.failed.insert(url);
            }
        }
        changed
    }

    #[allow(dead_code)]
    pub fn path(&self, url: &str) -> Option<&Path> {
        self.ready.get(url).map(|cached| cached.path.as_path())
    }

    pub fn entry(&self, url: &str) -> Option<(&Path, u32, u32)> {
        self.ready
            .get(url)
            .map(|cached| (cached.path.as_path(), cached.width, cached.height))
    }

    pub fn clear_failed(&mut self) {
        self.failed.clear();
    }
}

fn read_png_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).ok()?;
    parse_png_dimensions(&header)
}

fn parse_png_dimensions(header: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if header.len() < 24 || &header[..8] != PNG_SIG || &header[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let height = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

fn cache_filename(url: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in url.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.png")
}

fn fetch_and_store(
    http: &ureq::Agent,
    dir: &Path,
    job: &CoverJob,
    worker_id: usize,
) -> Option<CachedPoster> {
    let final_path = dir.join(cache_filename(&job.url));
    if let Some((width, height)) = read_png_dimensions(&final_path) {
        return Some(CachedPoster {
            path: final_path,
            width,
            height,
        });
    }
    let mut candidates = Vec::new();
    push_candidates(&mut candidates, &job.url);
    if let Some(fallback) = job.fallback.as_deref() {
        push_candidates(&mut candidates, fallback);
    }
    let mut decoded = None;
    for candidate in candidates {
        if let Some(url) = api::http_url(&candidate) {
            if let Some(image) = download(http, &url, &job.headers) {
                decoded = Some(image);
                break;
            }
        }
    }
    let image = decoded?;
    let (max_w, max_h) = if job.portrait { (280, 420) } else { (360, 225) };
    let resized = image.thumbnail(max_w, max_h);
    let width = resized.width();
    let height = resized.height();
    let _ = fs::create_dir_all(dir);
    let temp_path = dir.join(format!(".tmp-{worker_id}-{}", cache_filename(&job.url)));
    if save_thumbnail_png(&temp_path, &resized).is_err() {
        let _ = fs::remove_file(&temp_path);
        return None;
    }
    if fs::rename(&temp_path, &final_path).is_err() {
        let _ = fs::remove_file(&temp_path);
        return None;
    }
    Some(CachedPoster {
        path: final_path,
        width,
        height,
    })
}

fn push_candidates(out: &mut Vec<String>, url: &str) {
    let trimmed = url.trim();
    if !trimmed.is_empty() {
        if let Ok(mut parsed) = Url::parse(trimmed) {
            let path = parsed.path().to_owned();
            if path.len() > 5 && path[path.len() - 5..].eq_ignore_ascii_case(".webp") {
                let jpg_path = format!("{}.jpg", &path[..path.len() - 5]);
                parsed.set_path(&jpg_path);
                out.push(parsed.to_string());
            }
        } else if trimmed.len() > 5
            && trimmed[trimmed.len() - 5..].eq_ignore_ascii_case(".webp")
        {
            out.push(format!("{}.jpg", &trimmed[..trimmed.len() - 5]));
        }
        out.push(trimmed.to_owned());
    }
}

fn download(
    http: &ureq::Agent,
    url: &Url,
    extra_headers: &[(String, String)],
) -> Option<image::DynamicImage> {
    let has_ua = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("user-agent"));
    let has_referer = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("referer"));
    let mut current = url.clone();
    let mut incoming = None;
    for _ in 0..6 {
        let mut request = http
            .get(current.as_str())
            .header("Accept", "image/jpeg, image/png, */*;q=0.1")
            .header("Accept-Encoding", "identity");
        if !has_ua {
            request = request.header("User-Agent", BROWSER_UA);
        }
        if !has_referer {
            if let Some(host) = current.host_str() {
                if host.ends_with("doubanio.com") || host.ends_with("douban.com") {
                    request = request.header("Referer", "https://movie.douban.com/");
                }
            }
        }
        for (name, value) in extra_headers {
            if name.eq_ignore_ascii_case("cookie")
                && !crate::relay::cookie_allowed_for(url, &current)
            {
                continue;
            }
            request = request.header(name, value);
        }
        let response = request.call().ok()?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let next = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .and_then(|loc| current.join(loc).ok())
                .and_then(|next| api::http_url(next.as_str()))?;
            current = next;
            continue;
        }
        incoming = Some(response);
        break;
    }
    let response = incoming?;
    if !response.status().is_success() {
        return None;
    }
    let content_len = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_BODY as usize);
    let mut bytes = Vec::with_capacity(content_len);
    response
        .into_body()
        .into_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BODY {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn save_thumbnail_png(path: &Path, image: &image::DynamicImage) -> std::io::Result<()> {
    let file = fs::File::create(path)?;
    let writer = BufWriter::with_capacity(32 * 1024, file);
    let encoder = PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::Sub);
    match image {
        image::DynamicImage::ImageRgb8(rgb) => encoder
            .write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                ExtendedColorType::Rgb8,
            )
            .map_err(std::io::Error::other),
        image::DynamicImage::ImageRgba8(rgba) => encoder
            .write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                ExtendedColorType::Rgba8,
            )
            .map_err(std::io::Error::other),
        other => {
            let rgba = other.to_rgba8();
            encoder
                .write_image(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    ExtendedColorType::Rgba8,
                )
                .map_err(std::io::Error::other)
        }
    }
}

fn prune_cache(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    if files.len() <= MAX_CACHE_FILES {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let remove_count = files.len().saturating_sub(KEEP_CACHE_FILES);
    for (_, path) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn reads_png_dimensions_from_ihdr_and_rejects_invalid_headers() {
        assert_eq!(parse_png_dimensions(b"not a png file at all!!"), None);
        assert_eq!(parse_png_dimensions(&[0u8; 10]), None);

        let mut random = [0u8; 8];
        let _ = getrandom::fill(&mut random);
        let dir = std::env::temp_dir().join(format!(
            "palmreel-poster-dim-{}",
            u64::from_ne_bytes(random)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.png");
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(280, 420);
        img.save_with_format(&path, ImageFormat::Png).unwrap();
        assert_eq!(read_png_dimensions(&path), Some((280, 420)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn perf_bench_poster_thumbnail_encode() {
        use std::time::Instant;
        let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(400, 600);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([
                ((x * 7 + y * 3) & 0xff) as u8,
                ((x * 13 ^ y * 5) & 0xff) as u8,
                ((x + y * 11) & 0xff) as u8,
                255,
            ]);
        }
        let dyn_img = image::DynamicImage::ImageRgba8(img);
        let dir = std::env::temp_dir().join("palmreel-perf-posters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bench.png");
        let t0 = Instant::now();
        for _ in 0..20 {
            let resized = dyn_img.thumbnail(280, 420);
            save_thumbnail_png(&path, &resized).unwrap();
            let dims = std::hint::black_box(read_png_dimensions(&path));
            assert_eq!(dims, Some((280, 420)));
        }
        let elapsed = t0.elapsed();
        let _ = fs::remove_dir_all(&dir);
        eprintln!(
            "BENCH poster_thumbnail_encode_20x: {:?} ({:.3} ms/poster)",
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / 20.0
        );
    }
}
