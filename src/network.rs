use crate::{api, relay, App, PlaybackSource, Profile, Request, Route};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use url::Url;

pub const LIMIT: usize = 64;
pub const URL_LIMIT: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Video {
    pub name: String,
    pub url: Url,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub position_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Input {
    pub name: Option<String>,
    pub url: Url,
}

pub fn title(raw: &str) -> Option<String> {
    let name = raw.trim();
    (!name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

pub fn parse(raw: &str) -> Result<Vec<Input>, usize> {
    let mut items = Vec::new();
    for (index, line) in raw.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() { continue; }
        let row = index + 1;
        let (name, address) = if line.get(..7).is_some_and(|value| value.eq_ignore_ascii_case("http://"))
            || line.get(..8).is_some_and(|value| value.eq_ignore_ascii_case("https://"))
        {
            (None, line)
        } else {
            let (name, value) = line.split_once([',', '，']).ok_or(row)?;
            (Some(title(name).ok_or(row)?), value.trim())
        };
        let url = api::http_url(address).ok_or(row)?;
        if items.len() == LIMIT || url.as_str().len() > URL_LIMIT || address.chars().any(char::is_control) {
            return Err(row);
        }
        items.push(Input { name, url });
    }
    if items.is_empty() { return Err(1); }
    Ok(items)
}

fn merge(videos: &mut Vec<Video>, entries: Vec<Input>) -> Result<usize, ()> {
    let mut next = videos.clone();
    let mut changed = 0;
    for entry in entries {
        if let Some(old) = next.iter_mut().find(|item| item.url == entry.url) {
            if let Some(name) = entry.name.filter(|name| name != &old.name) {
                old.name = name;
                changed += 1;
            }
        } else {
            if next.len() >= LIMIT { return Err(()); }
            next.push(Video {
                name: entry.name.unwrap_or_else(|| entry.url.host_str().unwrap_or("HLS").chars().take(80).collect()),
                url: entry.url,
                starred: false,
                position_ms: 0,
            });
            changed += 1;
        }
    }
    *videos = next;
    Ok(changed)
}

pub fn probe(url: &Url) -> Option<usize> {
    let response = api::redirect_agent(Duration::from_secs(6), 4)
        .get(url.as_str()).header("Accept-Encoding", "identity").call().ok()?;
    if !response.status().is_success() { return None; }
    let bytes = api::read_body_limited(response, 2 * 1024 * 1024).ok()?;
    let body = std::str::from_utf8(&bytes).ok()?;
    if !relay::can_rewrite_manifest(url, body) { return None; }
    let mut lines = body.lines().map(str::trim);
    if !lines.any(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('\u{feff}')) {
        return None;
    }
    let count = body.lines().filter(|line| line.trim().starts_with("#EXT-X-STREAM-INF:")).count();
    if count > 0 { return Some(count); }
    (body.contains("#EXTINF:") && body.contains("#EXT-X-TARGETDURATION:")).then_some(1)
}

impl App {
    pub fn import_videos(&mut self, entries: Vec<Input>) -> Result<usize, &'static str> {
        let previous = self.library.network_videos.clone();
        let count = merge(&mut self.library.network_videos, entries)
            .map_err(|_| if self.english { "Limit of 64 videos" } else { "最多保存 64 条视频" })?;
        if count != 0 && !self.save() {
            self.library.network_videos = previous;
            return Err(if self.english { "Could not save" } else { "保存失败" });
        }
        Ok(count)
    }

    pub fn play_network(&mut self, index: usize) {
        let Some(video) = self.library.network_videos.get(index) else { return };
        let request = Request {
            url: video.url.clone(), headers: Vec::new(), proxy: None, manifest: None,
            profile: Profile::Vod(self.screen_quality),
        };
        self.open_media(request, PlaybackSource::Network, video.name.clone(), video.position_ms);
    }

    pub fn edit_network(&mut self, index: usize, delete: bool) {
        let previous = self.library.network_videos.clone();
        let Some(video) = self.library.network_videos.get_mut(index) else { return };
        if delete {
            if self.route != Route::DeleteVideo(index) { return; }
            self.library.network_videos.remove(index);
            self.route = Route::Network;
        } else {
            video.starred = !video.starred;
        }
        if !self.save() { self.library.network_videos = previous; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_are_atomic_and_preserve_signed_urls_and_progress() {
        let address = "https://example.test/v.m3u8?token=a%2Bb,2&key=3";
        let mut videos = Vec::new();
        let batch = format!("\u{feff}示例，{address}\r\n{address}");
        assert_eq!(merge(&mut videos, parse(&batch).unwrap()), Ok(1));
        videos[0].starred = true;
        videos[0].position_ms = 3123;
        merge(&mut videos, parse(&format!("Rename,{address}")).unwrap()).unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].name, "Rename");
        assert_eq!(videos[0].url.as_str(), address);
        assert!(videos[0].starred);
        assert_eq!(videos[0].position_ms, 3123);
        for invalid in ["file:///tmp/clip", "https://name:pw@host/a", "foo", "data:text/plain,hello"] {
            assert!(matches!(parse(&format!("{address}\n{invalid}")), Err(2)));
        }
        videos.resize(LIMIT, videos[0].clone());
        assert!(merge(&mut videos, parse(&format!("Changed,{address}\nhttps://example.test/b")).unwrap()).is_err());
        assert_eq!(videos[0].name, "Rename");
    }
}
