use crate::api::{self, Detail, Episode, Film, Search, Session, Source};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;
use url::Url;

const FEED_LIMIT: u64 = 2 * 1024 * 1024;
const SIXTY_PRIMARY: &str = "https://60s.crystelf.top";
const SIXTY_FALLBACK: &str = "https://60s.viki.moe";
const DOUBAN_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Category {
    MovieWeekly,
    TvChinese,
    TvGlobal,
    ShowChinese,
    BaiduTeleplay,
}

impl Category {
    pub const ALL: [Category; 5] = [
        Category::MovieWeekly,
        Category::TvChinese,
        Category::TvGlobal,
        Category::ShowChinese,
        Category::BaiduTeleplay,
    ];

    pub fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Category::MovieWeekly, false) => "热门电影",
            (Category::MovieWeekly, true) => "Movies",
            (Category::TvChinese, false) => "华语剧集",
            (Category::TvChinese, true) => "CN Drama",
            (Category::TvGlobal, false) => "海外剧集",
            (Category::TvGlobal, true) => "Global TV",
            (Category::ShowChinese, false) => "热门综艺",
            (Category::ShowChinese, true) => "Variety",
            (Category::BaiduTeleplay, false) => "热播剧",
            (Category::BaiduTeleplay, true) => "Trending",
        }
    }

    pub fn hot_list_id(self) -> &'static str {
        match self {
            Category::MovieWeekly => "douban_movie_weekly",
            Category::TvChinese => "douban_tv_chinese",
            Category::TvGlobal => "douban_tv_global",
            Category::ShowChinese => "douban_show_chinese",
            Category::BaiduTeleplay => "baidu_teleplay",
        }
    }

    fn sixty_path(self) -> &'static str {
        match self {
            Category::MovieWeekly => "/v2/douban/weekly/movie",
            Category::TvChinese => "/v2/douban/weekly/tv_chinese",
            Category::TvGlobal => "/v2/douban/weekly/tv_global",
            Category::ShowChinese => "/v2/douban/weekly/show_chinese",
            Category::BaiduTeleplay => "/v2/baidu/teleplay",
        }
    }

    fn douban_params(self) -> (&'static str, &'static str) {
        match self {
            Category::MovieWeekly => ("movie", "热门"),
            Category::TvChinese => ("tv", "国产剧"),
            Category::TvGlobal => ("tv", "美剧"),
            Category::ShowChinese => ("tv", "综艺"),
            Category::BaiduTeleplay => ("tv", "热门"),
        }
    }

    pub fn is_tv(self) -> bool {
        !matches!(self, Category::MovieWeekly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PosterItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub rating: Option<String>,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: Option<String>,
    pub cover: String,
    #[serde(default)]
    pub cover_fallback: Option<String>,
    #[serde(default)]
    pub is_tv: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct CatalogCache {
    pub categories: HashMap<String, Vec<PosterItem>>,
}

impl CatalogCache {
    pub fn get(&self, category: Category) -> &[PosterItem] {
        self.categories
            .get(category.hot_list_id())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn set(&mut self, category: Category, items: Vec<PosterItem>) {
        self.categories
            .insert(category.hot_list_id().to_owned(), items);
    }
}

pub fn fetch_category(
    category: Category,
    server: Option<(&Url, Option<&Session>)>,
) -> Result<Vec<PosterItem>, api::Error> {
    let http = api::agent(Duration::from_secs(10));
    let public_http = api::redirect_agent(Duration::from_secs(10), 5);

    if let Some((origin, session)) = server {
        if let Ok(items) = fetch_via_libretv(&http, origin, session, category) {
            if !items.is_empty() {
                return Ok(items);
            }
        }
    }

    for base in [SIXTY_PRIMARY, SIXTY_FALLBACK] {
        if let Ok(items) = fetch_via_sixty(&public_http, base, category) {
            if !items.is_empty() {
                return Ok(items);
            }
        }
    }

    let items = fetch_via_douban(&public_http, category)?;
    if items.is_empty() {
        return Err(api::Error::InvalidResponse);
    }
    Ok(items)
}

#[derive(Deserialize)]
struct LibreTvHotList {
    #[serde(default)]
    items: Vec<LibreTvHotItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibreTvHotItem {
    id: String,
    title: String,
    cover: String,
    #[serde(default)]
    rating: Option<String>,
    #[serde(default)]
    is_tv: bool,
}

fn fetch_via_libretv(
    http: &ureq::Agent,
    origin: &Url,
    session: Option<&Session>,
    category: Category,
) -> Result<Vec<PosterItem>, api::Error> {
    let mut url = origin
        .join("/api/hot-list")
        .map_err(|_| api::Error::InvalidServer)?;
    url.query_pairs_mut()
        .append_pair("id", category.hot_list_id());
    let mut request = http
        .get(url.as_str())
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity");
    if let Some(session) = session {
        if let Ok(cookie) = session.cookie_for(&url) {
            request = request.header("Cookie", cookie);
        }
    }
    let response = request.call().map_err(|_| api::Error::Network)?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    let parsed: LibreTvHotList =
        serde_json::from_slice(&body).map_err(|_| api::Error::InvalidResponse)?;
    let mut items = Vec::new();
    for entry in parsed.items.into_iter().take(24) {
        if entry.title.trim().is_empty() || api::http_url(&entry.cover).is_none() {
            continue;
        }
        items.push(PosterItem {
            id: entry.id,
            title: api::display_text(&entry.title, 48),
            rating: entry.rating.filter(|value| !value.trim().is_empty()),
            subtitle: category.label(false).to_owned(),
            description: None,
            cover: entry.cover,
            cover_fallback: None,
            is_tv: entry.is_tv || category.is_tv(),
        });
    }
    Ok(items)
}

#[derive(Deserialize)]
struct SixtyEnvelope {
    #[serde(default)]
    data: Vec<SixtyItem>,
}

#[derive(Deserialize)]
struct SixtyItem {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    rating: Option<serde_json::Value>,
    #[serde(default)]
    card_subtitle: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    cover_proxy: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

fn fetch_via_sixty(
    http: &ureq::Agent,
    base: &str,
    category: Category,
) -> Result<Vec<PosterItem>, api::Error> {
    let url = format!("{base}{}", category.sixty_path());
    let response = http
        .get(&url)
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| api::Error::Network)?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    let parsed: SixtyEnvelope =
        serde_json::from_slice(&body).map_err(|_| api::Error::InvalidResponse)?;
    let mut items = Vec::new();
    for (index, entry) in parsed.data.into_iter().take(24).enumerate() {
        let Some(title) = entry.title.filter(|text| !text.trim().is_empty()) else {
            continue;
        };
        let primary = entry.cover.filter(|value| api::http_url(value).is_some());
        let fallback = entry
            .cover_proxy
            .filter(|value| api::http_url(value).is_some());
        let (cover, cover_fallback) = match (primary, fallback) {
            (Some(primary), fallback) => (primary, fallback),
            (None, Some(fallback)) => (fallback, None),
            (None, None) => continue,
        };
        let id = match entry.id {
            Some(serde_json::Value::String(value)) if !value.is_empty() => value,
            Some(serde_json::Value::Number(value)) => value.to_string(),
            _ => format!("{}_{}", category.hot_list_id(), index),
        };
        let rating = match entry.rating {
            Some(serde_json::Value::Number(number)) => number
                .as_f64()
                .filter(|&value| value > 0.0)
                .map(|value| format!("{value:.1}")),
            Some(serde_json::Value::String(text)) => {
                let trimmed = text.trim();
                (!trimmed.is_empty() && trimmed != "0" && trimmed != "0.0")
                    .then(|| trimmed.to_owned())
            }
            _ => None,
        };
        let subtitle = entry
            .card_subtitle
            .as_deref()
            .map(compact_subtitle)
            .filter(|text| !text.is_empty())
            .or_else(|| {
                (!entry.tags.is_empty()).then(|| {
                    entry
                        .tags
                        .iter()
                        .take(2)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
            })
            .unwrap_or_else(|| category.label(false).to_owned());
        items.push(PosterItem {
            id,
            title: api::display_text(&title, 48),
            rating,
            subtitle: api::display_text(&subtitle, 44),
            description: entry
                .description
                .as_deref()
                .map(|text| api::display_text(text, 260))
                .filter(|text| !text.trim().is_empty()),
            cover,
            cover_fallback,
            is_tv: category.is_tv(),
        });
    }
    Ok(items)
}

#[derive(Deserialize)]
struct DoubanResponse {
    #[serde(default)]
    subjects: Vec<DoubanSubject>,
}

#[derive(Deserialize)]
struct DoubanSubject {
    id: String,
    title: String,
    cover: String,
    #[serde(default)]
    rate: String,
}

fn fetch_via_douban(http: &ureq::Agent, category: Category) -> Result<Vec<PosterItem>, api::Error> {
    let (kind, tag) = category.douban_params();
    let mut url = Url::parse("https://movie.douban.com/j/search_subjects")
        .map_err(|_| api::Error::InvalidResponse)?;
    url.query_pairs_mut()
        .append_pair("type", kind)
        .append_pair("tag", tag)
        .append_pair("sort", "recommend")
        .append_pair("page_limit", "24")
        .append_pair("page_start", "0");
    let response = http
        .get(url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Referer", "https://movie.douban.com/")
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| api::Error::Network)?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    let parsed: DoubanResponse =
        serde_json::from_slice(&body).map_err(|_| api::Error::InvalidResponse)?;
    let mut items = Vec::new();
    for subject in parsed.subjects.into_iter().take(24) {
        if subject.title.trim().is_empty() || api::http_url(&subject.cover).is_none() {
            continue;
        }
        let rating = (!subject.rate.trim().is_empty() && subject.rate.trim() != "0")
            .then(|| subject.rate.trim().to_owned());
        items.push(PosterItem {
            id: subject.id,
            title: api::display_text(&subject.title, 48),
            rating,
            subtitle: category.label(false).to_owned(),
            description: None,
            cover: subject.cover,
            cover_fallback: None,
            is_tv: category.is_tv(),
        });
    }
    Ok(items)
}

fn compact_subtitle(raw: &str) -> String {
    raw.split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn fetch_direct_sources(manifest_url: &str) -> Result<Vec<Source>, api::Error> {
    let url = api::http_url(manifest_url).ok_or(api::Error::InvalidServer)?;
    let http = api::redirect_agent(Duration::from_secs(12), 5);
    let response = http
        .get(url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| api::Error::Network)?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    parse_source_manifest(&body)
}

pub fn parse_source_manifest(bytes: &[u8]) -> Result<Vec<Source>, api::Error> {
    let root: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| api::Error::InvalidResponse)?;
    let mut sources = Vec::new();
    if let Some(array) = root.get("sources").and_then(serde_json::Value::as_array) {
        collect_source_array(array, &mut sources);
    } else if let Some(object) = root.get("api_site").and_then(serde_json::Value::as_object) {
        for (key, value) in object {
            if let Some(source) = parse_source_object(Some(key), value) {
                sources.push(source);
            }
        }
    } else if let Some(array) = root.as_array() {
        collect_source_array(array, &mut sources);
    }
    sources.retain(|source| !source.is_adult && api::http_url(&source.url).is_some());
    sources.truncate(16);
    if sources.is_empty() {
        return Err(api::Error::EmptySources);
    }
    Ok(sources)
}

fn collect_source_array(array: &[serde_json::Value], out: &mut Vec<Source>) {
    for (index, value) in array.iter().enumerate() {
        let fallback_key = format!("src_{index}");
        if let Some(source) = parse_source_object(Some(&fallback_key), value) {
            out.push(source);
        }
    }
}

fn parse_source_object(default_key: Option<&str>, value: &serde_json::Value) -> Option<Source> {
    let object = value.as_object()?;
    let url = object
        .get("api")
        .or_else(|| object.get("url"))
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
    api::http_url(&url)?;
    let key = object
        .get("key")
        .or_else(|| object.get("id"))
        .and_then(serde_json::Value::as_str)
        .or(default_key)?
        .trim()
        .to_owned();
    if key.is_empty() {
        return None;
    }
    let name = object
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&key);
    let detail = object
        .get("detail")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let is_adult = object
        .get("adult")
        .or_else(|| object.get("isAdult"))
        .or_else(|| object.get("is_adult"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some(Source {
        key: api::display_text(&key, 64),
        name: api::display_text(name, 40),
        url,
        detail,
        is_adult,
    })
}

pub fn search_direct_sources(sources: &[Source], query: &str) -> Result<Search, api::Error> {
    if sources.is_empty() {
        return Err(api::Error::EmptySources);
    }
    let http = api::redirect_agent(Duration::from_secs(7), 5);
    let mut list = Vec::new();
    let mut failures = Vec::new();

    for source in sources.iter().take(8) {
        let Ok(mut url) = Url::parse(&source.url) else {
            failures.push(serde_json::Value::String(source.key.clone()));
            continue;
        };
        url.query_pairs_mut()
            .append_pair("ac", "videolist")
            .append_pair("wd", query);
        let Ok(response) = http
            .get(url.as_str())
            .header("User-Agent", DOUBAN_UA)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .call()
        else {
            failures.push(serde_json::Value::String(source.key.clone()));
            continue;
        };
        if !response.status().is_success() {
            failures.push(serde_json::Value::String(source.key.clone()));
            continue;
        }
        let Ok(body) = read_limited(response, FEED_LIMIT) else {
            failures.push(serde_json::Value::String(source.key.clone()));
            continue;
        };
        let Ok(parsed) = serde_json::from_slice::<MacCmsList>(&body) else {
            failures.push(serde_json::Value::String(source.key.clone()));
            continue;
        };
        for item in parsed.list.into_iter().take(15) {
            let vod_id = match item.vod_id {
                serde_json::Value::Number(number) => number.to_string(),
                serde_json::Value::String(text) => text,
                _ => continue,
            };
            if vod_id.is_empty() || item.vod_name.trim().is_empty() {
                continue;
            }
            list.push(Film {
                source_key: source.key.clone(),
                source_name: source.name.clone(),
                vod_id,
                name: api::display_text(&item.vod_name, 120),
                poster: item.vod_pic.filter(|url| api::http_url(url).is_some()),
                year: item.vod_year.map(|year| api::display_text(&year, 12)),
                remarks: item.vod_remarks.map(|text| api::display_text(&text, 36)),
            });
        }
    }
    list.truncate(100);
    Ok(Search { list, failures })
}

pub fn detail_direct_source(film: &Film, source: &Source) -> Result<Detail, api::Error> {
    let mut url = Url::parse(&source.url).map_err(|_| api::Error::InvalidServer)?;
    url.query_pairs_mut()
        .append_pair("ac", "detail")
        .append_pair("ids", &film.vod_id);
    let http = api::redirect_agent(Duration::from_secs(10), 5);
    let response = http
        .get(url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| api::Error::Network)?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    let parsed: MacCmsList =
        serde_json::from_slice(&body).map_err(|_| api::Error::InvalidResponse)?;
    let item = parsed.list.into_iter().next().ok_or(api::Error::NoEpisodes)?;
    let episodes = parse_vod_play_url(item.vod_play_url.as_deref().unwrap_or_default());
    if episodes.is_empty() {
        return Err(api::Error::NoEpisodes);
    }
    let synopsis = item
        .vod_content
        .or(item.vod_blurb)
        .map(|text| strip_html(&text))
        .map(|text| api::display_text(&text, 300))
        .filter(|text| !text.trim().is_empty());
    Ok(Detail { episodes, synopsis })
}

#[derive(Deserialize)]
struct MacCmsList {
    #[serde(default)]
    list: Vec<MacCmsItem>,
}

#[derive(Deserialize)]
struct MacCmsItem {
    vod_id: serde_json::Value,
    #[serde(default)]
    vod_name: String,
    #[serde(default)]
    vod_pic: Option<String>,
    #[serde(default)]
    vod_year: Option<String>,
    #[serde(default)]
    vod_remarks: Option<String>,
    #[serde(default)]
    vod_play_url: Option<String>,
    #[serde(default)]
    vod_content: Option<String>,
    #[serde(default)]
    vod_blurb: Option<String>,
}

fn parse_vod_play_url(raw: &str) -> Vec<Episode> {
    let groups: Vec<Vec<Episode>> = raw
        .split("$$$")
        .map(|group| {
            group
                .split('#')
                .enumerate()
                .take(500)
                .filter_map(|(key, entry)| {
                    let trimmed = entry.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let (title, address) = match trimmed.split_once('$') {
                        Some((title, address)) => {
                            (Some(api::display_text(title.trim(), 55)), address.trim())
                        }
                        None => (None, trimmed),
                    };
                    let url = api::http_url(address)?;
                    Some(Episode { key, title, url })
                })
                .collect()
        })
        .filter(|episodes: &Vec<Episode>| !episodes.is_empty())
        .collect();

    groups
        .iter()
        .find(|group| {
            group
                .iter()
                .any(|episode| episode.url.as_str().to_ascii_lowercase().contains(".m3u8"))
        })
        .or_else(|| groups.first())
        .cloned()
        .unwrap_or_default()
}

fn strip_html(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut inside = false;
    for ch in text.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => output.push(ch),
            _ => {}
        }
    }
    output
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .trim()
        .to_owned()
}

fn read_limited(
    response: ureq::http::Response<ureq::Body>,
    limit: u64,
) -> Result<Vec<u8>, api::Error> {
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| api::Error::Network)?;
    if bytes.len() as u64 > limit {
        return Err(api::Error::InvalidResponse);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_and_maccms_episodes() {
        let json = br#"{
            "api_site": {
                "demo": { "name": "Demo Source", "api": "https://vod.example.test/api.php/provide/vod" },
                "adult": { "name": "Filtered", "api": "https://x.example.test/api", "adult": true }
            }
        }"#;
        let sources = parse_source_manifest(json).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].key, "demo");

        let episodes = parse_vod_play_url(
            "网页$https://vod.example.test/page$$$第1集$https://cdn.example.test/1.m3u8#第2集$https://cdn.example.test/2.m3u8",
        );
        assert_eq!(episodes.len(), 2);
        assert_eq!(episodes[0].title.as_deref(), Some("第1集"));
        assert!(episodes[0].url.as_str().ends_with("1.m3u8"));
    }
}
