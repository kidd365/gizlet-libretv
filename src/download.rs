use crate::{api, local, Active, App, PlaybackSource};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use url::Url;

#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    cancel: AtomicBool,
}

pub struct Job {
    progress: Arc<Progress>,
    result: mpsc::Receiver<Result<(), Failure>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Unsupported,
    Disk,
    Network,
    Cancelled,
}

impl Failure {
    pub(crate) fn label(&self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Unsupported, true) => {
                "Only downloadable video files and unencrypted TS VOD are supported"
            }
            (Self::Unsupported, false) => "仅支持允许下载的视频文件和未加密 TS 点播",
            (Self::Disk, true) => "Check folder permissions and free space",
            (Self::Disk, false) => "请检查目录权限和剩余空间",
            (Self::Network, true) => "Download interrupted or denied",
            (Self::Network, false) => "下载中断或片源拒绝下载",
            (Self::Cancelled, true) => "Download cancelled",
            (Self::Cancelled, false) => "已取消离线保存",
        }
    }
}

struct Partial(PathBuf);

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn copy_file(
    response: ureq::http::Response<ureq::Body>,
    file: &mut fs::File,
    progress: &Progress,
) -> Result<(), Failure> {
    if response.status() != 200 {
        return Err(Failure::Network);
    }
    let expected: Option<u64> = response
        .headers()
        .get("content-length")
        .and_then(|length| length.to_str().ok()?.parse().ok());
    let mut total = 0;
    let mut reader = response.into_body().into_reader();
    let mut buffer = [0; 64 * 1024];
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        let count = reader.read(&mut buffer).map_err(|_| Failure::Network)?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])
            .map_err(|_| Failure::Disk)?;
        total += count as u64;
        progress.bytes.fetch_add(count as u64, Ordering::Relaxed);
    }
    if total == 0 || expected.is_some_and(|size| size != total) {
        return Err(Failure::Network);
    }
    Ok(())
}

fn ts_segments(url: &Url, text: &str) -> Result<Vec<Url>, Failure> {
    if !text.trim_start().starts_with("#EXTM3U")
        || !text.contains("#EXT-X-ENDLIST")
        || [
            "#EXT-X-KEY",
            "#EXT-X-SESSION-KEY",
            "#EXT-X-MAP",
            "#EXT-X-BYTERANGE",
            "#EXT-X-STREAM-INF",
        ]
        .iter()
        .any(|marker| text.contains(marker))
    {
        return Err(Failure::Unsupported);
    }
    let mut items = Vec::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let item = url.join(line).map_err(|_| Failure::Unsupported)?;
        if !api::is_valid_http_url(&item)
            || !item.path().to_lowercase().ends_with(".ts")
            || items.len() >= 20_000
        {
            return Err(Failure::Unsupported);
        }
        items.push(item);
    }
    if items.is_empty() {
        return Err(Failure::Unsupported);
    }
    Ok(items)
}

fn media_segments(
    http: &ureq::Agent,
    url: &Url,
    response: ureq::http::Response<ureq::Body>,
) -> Result<Vec<Url>, Failure> {
    let read = |response: ureq::http::Response<ureq::Body>| {
        response
            .into_body()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| Failure::Network)
    };
    let text = read(response)?;
    if !text.contains("#EXT-X-STREAM-INF") {
        return ts_segments(url, &text);
    }
    let variant = crate::relay::offline_variant(url, &text).ok_or(Failure::Unsupported)?;
    let child = http
        .get(variant.as_str())
        .call()
        .map_err(|_| Failure::Network)?;
    if child.status() != 200 {
        return Err(Failure::Network);
    }
    ts_segments(&variant, &read(child)?)
}

fn download(
    root: &Path,
    name: &str,
    url: &Url,
    headers: &[(String, String)],
    progress: &Progress,
    episode: bool,
) -> Result<(), Failure> {
    let http = api::agent(Duration::from_secs(300));
    let mut request = http.get(url.as_str());
    for (key, value) in headers {
        request = request.header(key, value);
    }
    let response = request.call().map_err(|_| Failure::Network)?;
    if response.status() != 200 {
        return Err(Failure::Network);
    }
    let mime = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let path = Path::new(url.path());
    let hls = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("m3u8"))
        || mime.contains("mpegurl");
    let extension = if hls {
        "ts"
    } else if mime.starts_with("text/") || mime.contains("json") {
        return Err(Failure::Unsupported);
    } else if local::supported(path) {
        path.extension()
            .and_then(|value| value.to_str())
            .ok_or(Failure::Unsupported)?
    } else if mime.contains("video/mp4") {
        "mp4"
    } else if local::supported(Path::new(name)) {
        Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .ok_or(Failure::Unsupported)?
    } else {
        return Err(Failure::Unsupported);
    };
    let title: String = name
        .chars()
        .filter(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_'))
        .take(48)
        .collect();
    let mut random = [0u8; 6];
    getrandom::fill(&mut random).map_err(|_| Failure::Disk)?;
    let suffix = random
        .iter()
        .map(|value| format!("{value:02x}"))
        .collect::<String>();
    let destination = if episode {
        root.join(format!("{}.{extension}", title.trim()))
    } else {
        root.join(format!("{}-{suffix}.{extension}", title.trim()))
    };
    let partial = root.join(format!(".cinebox-{suffix}.part"));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&partial)
        .map_err(|_| Failure::Disk)?;
    let staging = Partial(partial);
    if hls {
        if !headers.is_empty() {
            return Err(Failure::Unsupported);
        }
        for segment in media_segments(&http, url, response)? {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            let response = http
                .get(segment.as_str())
                .call()
                .map_err(|_| Failure::Network)?;
            copy_file(response, &mut file, progress)?;
        }
    } else {
        copy_file(response, &mut file, progress)?;
    }
    file.sync_all().map_err(|_| Failure::Disk)?;
    drop(file);
    if progress.cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled);
    }
    if destination.try_exists().map_err(|_| Failure::Disk)? {
        return Err(Failure::Disk);
    }
    fs::rename(&staging.0, destination).map_err(|_| Failure::Disk)
}

impl Job {
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }

    pub fn episode(root: PathBuf, folder: String, name: String, url: Url) -> Self {
        let progress = Arc::new(Progress::default());
        let state = progress.clone();
        let (sender, result) = mpsc::channel();
        std::thread::spawn(move || {
            let outcome = (|| {
                let roots = local::roots();
                if !api::is_valid_http_url(&url) {
                    return Err(Failure::Unsupported);
                }
                if !root.is_dir() || !local::allowed(&root, &roots) {
                    return Err(Failure::Disk);
                }
                let directory = root.join("CineBox");
                let series = directory.join(folder);
                for path in [&directory, &series] {
                    if !path.exists() {
                        fs::create_dir(path).map_err(|_| Failure::Disk)?;
                    }
                    if !path.is_dir() || !local::allowed(path, &roots) {
                        return Err(Failure::Disk);
                    }
                }
                if crate::episode_cache::saved(&series).contains(&name) {
                    return Ok(());
                }
                download(&series, &name, &url, &[], &state, true)
            })();
            let _ = sender.send(outcome);
        });
        Self { progress, result }
    }

    pub fn mib(&self) -> u64 {
        self.progress.bytes.load(Ordering::Relaxed) >> 20
    }

    fn start(active: &Active, root: &Path) -> Result<Self, Failure> {
        if active.request.proxy.is_some()
            || active.request.manifest.is_some()
            || !api::is_valid_http_url(&active.request.url)
        {
            return Err(Failure::Unsupported);
        }
        if !root.is_dir() || !local::allowed(root, &local::roots()) {
            return Err(Failure::Disk);
        }
        let root = root.to_owned();
        let request = active.request.clone();
        let name = match &active.source {
            PlaybackSource::Film { film, episode, .. } => format!("{} EP{episode}", film.name),
            _ => active.title(),
        };
        let progress = Arc::new(Progress::default());
        let state = progress.clone();
        let (sender, result) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(download(
                &root,
                &name,
                &request.url,
                &request.headers,
                &state,
                false,
            ));
        });
        Ok(Self { progress, result })
    }
}

impl App {
    pub fn save_offline(&mut self) {
        if let Some(job) = &self.download {
            if self.episode_cache.running.is_none() {
                job.cancel();
            }
            return;
        }
        let Some(active) = &self.active else { return };
        let Some(root) = self.library.local_root.as_ref() else {
            self.show_toast(if self.english {
                "Choose a library folder in Local first"
            } else {
                "请先在本地页选择影视库目录"
            });
            return;
        };
        match Job::start(active, root) {
            Ok(job) => self.download = Some(job),
            Err(error) => self.show_toast(error.label(self.english)),
        }
    }

    pub fn poll_download(&mut self) -> bool {
        let Some(job) = &self.download else {
            return self.begin_next_cache();
        };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return self.episode_cache.update_progress(job.mib()),
            Err(_) => Err(Failure::Network),
        };
        self.download = None;
        if self.episode_cache.running.is_some() {
            self.finish_episode_cache(result);
            return true;
        }
        match result {
            Ok(()) => {
                self.show_toast(if self.english {
                    "Saved to local library"
                } else {
                    "已保存到本地影视库"
                });
                if self.local.directory == self.library.local_root {
                    self.local.refresh(&self.store);
                }
            }
            Err(error) => self.show_toast(error.label(self.english)),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_a_handheld_playlist_and_rejects_protected_or_separate_audio() {
        let base = Url::parse("https://example.test/movie/master.m3u8").unwrap();
        let list = "#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1920x1080\nhigh.m3u8\n#EXT-X-STREAM-INF:RESOLUTION=640x480\nlow/index.m3u8";
        assert_eq!(
            crate::relay::offline_variant(&base, list).unwrap().path(),
            "/movie/low/index.m3u8"
        );
        assert!(crate::relay::offline_variant(
            &base,
            &format!("#EXT-X-SESSION-KEY:METHOD=AES-128\n{list}")
        )
        .is_none());
        assert!(crate::relay::offline_variant(
            &base,
            "#EXTM3U\n#EXT-X-STREAM-INF:AUDIO=\"en\"\nvideo.m3u8"
        )
        .is_none());
    }

    #[test]
    fn only_plain_finite_ts_playlists() {
        let url = Url::parse("https://example.org/media/index.m3u8").unwrap();
        let text = "#EXTM3U\nclip.ts\n#EXT-X-ENDLIST\n";
        assert_eq!(ts_segments(&url, text).unwrap()[0].path(), "/media/clip.ts");
        for bad in [
            "#EXT-X-KEY:METHOD=AES-128",
            "file:///tmp/a.ts",
            "#EXT-X-MAP",
            "#EXT-X-BYTERANGE",
        ] {
            assert!(ts_segments(&url, &format!("{text}{bad}")).is_err());
        }
        assert!(ts_segments(&url, "#EXTM3U\nclip.ts").is_err());
    }

    #[test]
    fn offline_copy_publishes_only_completed_files() {
        let dir = std::env::temp_dir().join(format!("cinebox-download-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/test.mp4", server.server_addr())).unwrap();
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let _ = request.respond(tiny_http::Response::from_data(vec![1; 4096]));
            }
        });
        let progress = Progress::default();
        download(&dir, "title", &url, &[], &progress, false).unwrap();
        progress.cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            download(&dir, "title", &url, &[], &progress, false),
            Err(Failure::Cancelled)
        );
        worker.join().unwrap();
        let files: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(files[0].path()).unwrap(), vec![1; 4096]);
        fs::remove_file(files[0].path()).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
