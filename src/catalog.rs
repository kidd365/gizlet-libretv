use crate::api::{self, Detail, Episode, Film, Search, Session, Source};
use crate::store::CUSTOM_SOURCE_LIMIT;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

const FEED_LIMIT: u64 = 2 * 1024 * 1024;
const SIXTY_PRIMARY: &str = "https://60s.crystelf.top";
const SIXTY_FALLBACK: &str = "https://60s.viki.moe";
const DOUBAN_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const PROBE_WORKERS: usize = 6;
const SEARCH_SOURCE_LIMIT: usize = 12;
const SEARCH_WORKERS: usize = 6;
const VOD_CATEGORY_LIMIT: usize = 128;
const VOD_PAGE_ITEM_LIMIT: usize = 30;
const VOD_FALLBACK_LIMIT: usize = 4;
const VOD_FALLBACK_TIMEOUT: Duration = Duration::from_secs(5);
const CACHED_PLAY_URL_MAX_BYTES: usize = 8192;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VodCategory {
    pub id: String,
    #[serde(default)]
    pub parent_id: String,
    pub name: String,
}

impl VodCategory {
    pub fn group_id(&self) -> &str {
        if self.parent_id.is_empty() || self.parent_id == "0" {
            &self.id
        } else {
            &self.parent_id
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VodCard {
    pub film: Film,
    #[serde(default)]
    pub type_id: Option<String>,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub raw_play_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VodCatalogPage {
    pub page: usize,
    pub page_count: usize,
    pub total: usize,
    pub categories: Vec<VodCategory>,
    pub items: Vec<VodCard>,
}

impl VodCatalogPage {
    pub fn has_no_titles(&self) -> bool {
        self.items.is_empty() && self.total == 0
    }
}

pub struct VodSelection {
    pub category_id: Option<String>,
    pub catalog: VodCatalogPage,
    pub empty_categories: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogCache {
    pub categories: HashMap<String, Vec<PosterItem>>,
    pub source_key: String,
    pub source_categories: Vec<VodCategory>,
    pub source_items: Vec<VodCard>,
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

    pub fn set_source_catalog(
        &mut self,
        source_key: String,
        categories: Option<Vec<VodCategory>>,
        items: &[VodCard],
    ) {
        let changed_source = self.source_key != source_key;
        self.source_key = source_key;
        if let Some(categories) = categories {
            self.source_categories = categories;
        } else if changed_source {
            self.source_categories.clear();
        }
        self.source_items = items
            .iter()
            .take(VOD_PAGE_ITEM_LIMIT)
            .cloned()
            .map(|mut card| {
                if card
                    .raw_play_url
                    .as_ref()
                    .is_some_and(|raw| raw.len() > CACHED_PLAY_URL_MAX_BYTES)
                {
                    card.raw_play_url = None;
                }
                card
            })
            .collect();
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
        parse_json_slice(bytes).map_err(|_| api::Error::InvalidResponse)?;
    let sources = collect_sources_from_json(&root);
    if sources.is_empty() {
        return Err(api::Error::EmptySources);
    }
    Ok(sources)
}

pub fn parse_custom_sources_input(raw: &str) -> Vec<Source> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(root) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let parsed = collect_sources_from_json(&root);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    let mut raw_sources = Vec::new();
    for line in trimmed.lines() {
        if let Some(source) = parse_custom_source_line(line) {
            raw_sources.push(source);
        }
    }
    finalize_sources(raw_sources)
}

pub fn format_custom_sources_text(sources: &[Source]) -> String {
    sources
        .iter()
        .map(|source| {
            let clean_name = source
                .name
                .replace([',', '\r', '\n'], " ")
                .trim()
                .to_owned();
            if clean_name.is_empty() {
                source.url.clone()
            } else {
                format!("{clean_name},{}", source.url)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn merge_direct_sources(custom: &[Source], manifest: &[Source]) -> Vec<Source> {
    let mut combined = Vec::with_capacity(custom.len() + manifest.len());
    combined.extend(custom.iter().cloned());
    combined.extend(manifest.iter().cloned());
    finalize_sources(combined)
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceProbeResult {
    pub source: Source,
    pub ok: bool,
    pub latency_ms: u64,
    pub sample_count: usize,
    pub stream_kind: String,
    pub message: String,
}

pub fn probe_direct_sources(sources: &[Source], english: bool) -> Vec<SourceProbeResult> {
    let limited: Vec<Source> = sources.iter().take(CUSTOM_SOURCE_LIMIT).cloned().collect();
    if limited.is_empty() {
        return Vec::new();
    }
    let next_index = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(limited.len()));
    let worker_count = limited.len().min(PROBE_WORKERS);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let index = next_index.fetch_add(1, Ordering::Relaxed);
                let Some(source) = limited.get(index) else {
                    break;
                };
                let probe = probe_single_source(source, english);
                if let Ok(mut guard) = results.lock() {
                    guard.push((index, probe));
                }
            });
        }
    });
    let mut ordered = results.into_inner().unwrap_or_default();
    ordered.sort_by(|(left_index, left), (right_index, right)| {
        right
            .ok
            .cmp(&left.ok)
            .then_with(|| {
                if left.ok && right.ok {
                    left.latency_ms.cmp(&right.latency_ms)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| left_index.cmp(right_index))
    });
    ordered.into_iter().map(|(_, result)| result).collect()
}

fn probe_single_source(source: &Source, english: bool) -> SourceProbeResult {
    let started = Instant::now();
    let Ok(list_url) = build_maccms_url(&source.url, &[("ac", "videolist"), ("pg", "1")]) else {
        return failed_probe(
            source,
            0,
            0,
            if english {
                "Invalid URL".to_owned()
            } else {
                "链接格式无效".to_owned()
            },
        );
    };
    let http = api::redirect_agent(Duration::from_secs(6), 5);
    let response = match http
        .get(list_url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
    {
        Ok(response) => response,
        Err(error) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let message = if matches!(error, ureq::Error::Timeout(_)) {
                if english {
                    "Connection timed out"
                } else {
                    "连接超时"
                }
            } else if english {
                "Unreachable or connection failed"
            } else {
                "连接超时或不可达"
            };
            return failed_probe(source, latency_ms, 0, message.to_owned());
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = response.status().as_u16();
    if !(200..=299).contains(&status) {
        return failed_probe(source, latency_ms, 0, format!("HTTP {status}"));
    }
    let Ok(body) = read_limited(response, FEED_LIMIT) else {
        return failed_probe(
            source,
            latency_ms,
            0,
            if english {
                "Failed to read response".to_owned()
            } else {
                "读取响应失败".to_owned()
            },
        );
    };
    let Ok(parsed) = parse_json_slice::<MacCmsList>(&body) else {
        return failed_probe(
            source,
            latency_ms,
            0,
            if english {
                "Non-JSON response".to_owned()
            } else {
                "返回非 JSON 格式".to_owned()
            },
        );
    };
    let sample_count = parsed.list.len();
    if sample_count == 0 {
        return failed_probe(
            source,
            latency_ms,
            0,
            if english {
                "Empty video list".to_owned()
            } else {
                "接口返回空列表".to_owned()
            },
        );
    }

    let mut best_episodes = pick_best_episodes(&parsed.list);
    if best_episodes.is_empty() {
        if let Some(vod_id) = parsed.list.iter().find_map(extract_vod_id) {
            if let Ok(detail_url) =
                build_maccms_url(&source.url, &[("ac", "detail"), ("ids", &vod_id)])
            {
                let detail_http = api::redirect_agent(Duration::from_secs(5), 5);
                if let Ok(detail_resp) = detail_http
                    .get(detail_url.as_str())
                    .header("User-Agent", DOUBAN_UA)
                    .header("Accept", "application/json")
                    .header("Accept-Encoding", "identity")
                    .call()
                {
                    if detail_resp.status().is_success() {
                        if let Ok(detail_body) = read_limited(detail_resp, FEED_LIMIT) {
                            if let Ok(detail_parsed) = parse_json_slice::<MacCmsList>(&detail_body)
                            {
                                best_episodes = pick_best_episodes(&detail_parsed.list);
                            }
                        }
                    }
                }
            }
        }
    }

    if best_episodes.is_empty() {
        return failed_probe(
            source,
            latency_ms,
            sample_count,
            if english {
                "No playable video URLs found".to_owned()
            } else {
                "未解析到可播视频链接".to_owned()
            },
        );
    }

    let stream_kind = classify_stream_kind(&best_episodes);
    let message = match (stream_kind.as_str(), english) {
        ("HLS" | "MP4", true) => format!("OK ({sample_count} items, {stream_kind})"),
        ("HLS" | "MP4", false) => format!("可用（{sample_count} 条样本，{stream_kind}）"),
        (_, true) => format!("Reachable ({sample_count} items, non-HLS/MP4)"),
        (_, false) => format!("可达（{sample_count} 条样本，非 m3u8/mp4 直链）"),
    };
    SourceProbeResult {
        source: source.clone(),
        ok: true,
        latency_ms,
        sample_count,
        stream_kind,
        message,
    }
}

fn failed_probe(
    source: &Source,
    latency_ms: u64,
    sample_count: usize,
    message: String,
) -> SourceProbeResult {
    SourceProbeResult {
        source: source.clone(),
        ok: false,
        latency_ms,
        sample_count,
        stream_kind: String::new(),
        message,
    }
}

fn pick_best_episodes(items: &[MacCmsItem]) -> Vec<Episode> {
    let mut fallback = Vec::new();
    for item in items.iter().take(10) {
        let episodes = parse_vod_play_url(item.vod_play_url.as_deref().unwrap_or_default());
        if episodes.is_empty() {
            continue;
        }
        let kind = classify_stream_kind(&episodes);
        if kind == "HLS" || kind == "MP4" {
            return episodes;
        }
        if fallback.is_empty() {
            fallback = episodes;
        }
    }
    fallback
}

fn classify_stream_kind(episodes: &[Episode]) -> String {
    if episodes.is_empty() {
        return String::new();
    }
    if episodes
        .iter()
        .any(|episode| contains_ascii_icase(episode.url.as_str(), b".m3u8"))
    {
        return "HLS".to_owned();
    }
    if episodes.iter().any(|episode| is_direct_video_url(&episode.url)) {
        return "MP4".to_owned();
    }
    "HTTP".to_owned()
}

fn is_direct_video_url(url: &Url) -> bool {
    is_direct_video_str(url.as_str())
}

fn contains_ascii_icase(haystack: &str, needle_lower: &[u8]) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if h.len() < n {
        return false;
    }
    h.windows(n)
        .any(|win| win.eq_ignore_ascii_case(needle_lower))
}

fn is_direct_video_str(s: &str) -> bool {
    contains_ascii_icase(s, b".mp4")
        || contains_ascii_icase(s, b".mkv")
        || contains_ascii_icase(s, b".webm")
        || contains_ascii_icase(s, b".flv")
        || contains_ascii_icase(s, b".ts")
}

fn extract_vod_id(item: &MacCmsItem) -> Option<String> {
    item.vod_id.as_non_empty_owned()
}

fn collect_sources_from_json(root: &serde_json::Value) -> Vec<Source> {
    let mut sources = Vec::new();
    if let Some(array) = root.get("sources").and_then(serde_json::Value::as_array) {
        collect_source_array(array, &mut sources);
    } else if let Some(object) = root.get("api_site").and_then(serde_json::Value::as_object) {
        for (key, value) in object {
            if let Some(source) = parse_source_object(Some(key), value) {
                sources.push(source);
            }
        }
    } else if let Some(array) = root.get("sites").and_then(serde_json::Value::as_array) {
        collect_source_array(array, &mut sources);
    } else if let Some(array) = root.as_array() {
        collect_source_array(array, &mut sources);
    }
    finalize_sources(sources)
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
    let raw_api = object
        .get("api")
        .or_else(|| object.get("url"))
        .and_then(serde_json::Value::as_str)?
        .trim();
    if raw_api.is_empty() || raw_api.starts_with("csp_") {
        return None;
    }
    let url = normalize_source_url(raw_api)?;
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

fn parse_custom_source_line(line: &str) -> Option<Source> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
        return None;
    }
    if let Some((url_start, url_end, normalized_url)) = extract_http_url_span(trimmed) {
        let before = &trimmed[..url_start];
        let after = &trimmed[url_end..];
        let name = extract_json_name_hint(before)
            .or_else(|| clean_name_segment(before))
            .or_else(|| clean_name_segment(after))
            .unwrap_or_else(|| host_label(&normalized_url));
        return Some(Source {
            key: String::new(),
            name: api::display_text(&name, 40),
            url: normalized_url,
            detail: None,
            is_adult: false,
        });
    }

    let tokens: Vec<&str> = trimmed
        .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '|' | '｜' | ';' | '；'))
        .filter(|token| !token.is_empty())
        .collect();
    for (token_index, token) in tokens.iter().enumerate().rev() {
        if let Some(normalized_url) = normalize_bare_domain_url(token) {
            let name_parts: Vec<&str> = tokens
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx != token_index)
                .map(|(_, part)| *part)
                .collect();
            let candidate_name = name_parts.join(" ");
            let name = clean_name_segment(&candidate_name)
                .unwrap_or_else(|| host_label(&normalized_url));
            return Some(Source {
                key: String::new(),
                name: api::display_text(&name, 40),
                url: normalized_url,
                detail: None,
                is_adult: false,
            });
        }
    }
    None
}

fn extract_http_url_span(line: &str) -> Option<(usize, usize, String)> {
    let lower = line.to_ascii_lowercase();
    let start = lower
        .find("https://")
        .into_iter()
        .chain(lower.find("http://"))
        .min()?;
    let tail = &line[start..];
    let relative_end = tail
        .find(|ch: char| {
            ch.is_whitespace()
                || matches!(ch, ',' | '，' | '|' | '｜' | '"' | '\'' | '`' | ')' | ']' | '>' | ';' | '；')
        })
        .unwrap_or(tail.len());
    let candidate = &tail[..relative_end];
    let normalized = normalize_source_url(candidate)?;
    Some((start, start + relative_end, normalized))
}

fn extract_json_name_hint(prefix: &str) -> Option<String> {
    let marker_index = prefix.find("\"name\"")?;
    let after_key = &prefix[marker_index + "\"name\"".len()..];
    let colon_index = after_key.find(':')?;
    let after_colon = after_key[colon_index + 1..].trim_start();
    let quoted = after_colon.strip_prefix('"')?;
    let closing = quoted.find('"')?;
    let extracted = quoted[..closing].trim();
    (!extracted.is_empty()).then(|| extracted.to_owned())
}

fn clean_name_segment(segment: &str) -> Option<String> {
    let mut text = segment.trim();
    let trim_chars: &[char] = &[
        ',', '，', '|', '｜', ':', '：', '=', '-', '—', '–', ';', '；', '"', '\'', '`', '(', ')',
        '[', ']', '{', '}', '•', '*', ' ', '\t',
    ];
    text = text.trim_matches(trim_chars);
    if let Some(rest) = strip_list_number_prefix(text) {
        text = rest.trim_matches(trim_chars);
    }
    if text.is_empty()
        || text.to_ascii_lowercase().starts_with("http://")
        || text.to_ascii_lowercase().starts_with("https://")
    {
        return None;
    }
    Some(text.to_owned())
}

fn strip_list_number_prefix(text: &str) -> Option<&str> {
    let digit_end = text
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digit_end == 0 || digit_end > 3 {
        return None;
    }
    let rest = &text[digit_end..];
    rest.strip_prefix('.')
        .or_else(|| rest.strip_prefix('、'))
        .or_else(|| rest.strip_prefix(')'))
}

fn normalize_source_url(candidate: &str) -> Option<String> {
    normalize_source_url_parts(candidate).map(|(normalized, _, _)| normalized)
}

fn normalize_source_url_parts(candidate: &str) -> Option<(String, String, String)> {
    let cleaned = candidate.trim().trim_matches(|ch: char| {
        matches!(
            ch,
            '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '，' | '；' | '。'
        )
    });
    if cleaned.is_empty() || cleaned.chars().any(char::is_whitespace) {
        return None;
    }
    let has_http = cleaned.len() >= 7
        && (cleaned[..7].eq_ignore_ascii_case("http://")
            || (cleaned.len() >= 8 && cleaned[..8].eq_ignore_ascii_case("https://")));
    let mut parsed = if has_http {
        api::http_url(cleaned)?
    } else {
        let bare = normalize_bare_domain_candidate(cleaned)?;
        let with_scheme = format!("https://{bare}");
        api::http_url(&with_scheme)?
    };
    normalize_maccms_path(&mut parsed);
    let normalized = parsed.to_string();
    let canonical = canonical_from_parsed(&parsed);
    let host = parsed.host_str().unwrap_or("Custom Source").to_owned();
    Some((normalized, canonical, host))
}

fn normalize_bare_domain_url(candidate: &str) -> Option<String> {
    let cleaned = candidate.trim().trim_matches(|ch: char| {
        matches!(
            ch,
            '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '，' | '；' | '。'
        )
    });
    let bare = normalize_bare_domain_candidate(cleaned)?;
    let with_scheme = format!("https://{bare}");
    let mut parsed = api::http_url(&with_scheme)?;
    normalize_maccms_path(&mut parsed);
    Some(parsed.to_string())
}

fn normalize_bare_domain_candidate(cleaned: &str) -> Option<&str> {
    if cleaned.is_empty()
        || cleaned.contains("://")
        || cleaned.starts_with("csp_")
        || !cleaned.is_ascii()
    {
        return None;
    }
    let host_and_port = cleaned.split('/').next().unwrap_or_default();
    let host = host_and_port.split(':').next().unwrap_or_default();
    if host.is_empty()
        || !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return None;
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
    {
        return None;
    }
    let has_path_or_port = cleaned.contains('/') || host_and_port.contains(':');
    let tld = host.rsplit('.').next().unwrap_or_default();
    let valid_tld = tld.len() >= 2 && tld.bytes().all(|byte| byte.is_ascii_alphabetic());
    if !valid_tld && !has_path_or_port {
        return None;
    }
    Some(cleaned)
}

fn canonical_from_parsed(parsed: &Url) -> String {
    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or_default();
    let path = parsed.path().trim_end_matches('/');
    let mut out = String::with_capacity(parsed.as_str().len());
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(host);
    if let Some(port) = parsed.port() {
        use std::fmt::Write;
        let _ = write!(&mut out, ":{port}");
    }
    out.push_str(path);
    if let Some(query) = parsed.query() {
        out.push('?');
        out.push_str(query);
    }
    out
}

#[inline]
fn is_maccms_query_param(key: &str) -> bool {
    key.eq_ignore_ascii_case("ac")
        || key.eq_ignore_ascii_case("wd")
        || key.eq_ignore_ascii_case("pg")
        || key.eq_ignore_ascii_case("ids")
        || key.eq_ignore_ascii_case("t")
}

fn normalize_maccms_path(parsed: &mut Url) {
    if (parsed.path().is_empty() || parsed.path() == "/") && parsed.query().is_none() {
        parsed.set_path("/api.php/provide/vod");
    }
    if parsed.query().is_some() {
        let mut drop_any = false;
        let mut keep_any = false;
        for (key, _) in parsed.query_pairs() {
            if is_maccms_query_param(&key) {
                drop_any = true;
            } else {
                keep_any = true;
            }
            if drop_any && keep_any {
                break;
            }
        }
        if drop_any {
            if !keep_any {
                parsed.set_query(None);
            } else {
                let kept_pairs: Vec<(String, String)> = parsed
                    .query_pairs()
                    .filter(|(key, _)| !is_maccms_query_param(key))
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .collect();
                let mut serializer = parsed.query_pairs_mut();
                serializer.clear();
                for (key, value) in kept_pairs {
                    serializer.append_pair(&key, &value);
                }
            }
        }
    }
    parsed.set_fragment(None);
}

fn host_label(url_text: &str) -> String {
    Url::parse(url_text)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_else(|| "Custom Source".to_owned())
}

fn unique_source_key(used_keys: &mut HashSet<String>, preferred: &str, host: &str) -> String {
    let base_raw = if preferred.trim().is_empty() {
        host
    } else {
        preferred.trim()
    };
    let mut slug = String::with_capacity(base_raw.len());
    let mut last_sep = false;
    for character in base_raw.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
            last_sep = false;
        } else if !slug.is_empty() && !last_sep {
            slug.push('_');
            last_sep = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let base = slug.trim_matches('_').to_owned();
    let base = if base.is_empty() {
        "custom_source".to_owned()
    } else {
        base
    };
    if used_keys.insert(base.clone()) {
        return base;
    }
    for suffix in 2..=999 {
        let candidate = format!("{base}_{suffix}");
        if used_keys.insert(candidate.clone()) {
            return candidate;
        }
    }
    base
}

fn finalize_sources(raw_sources: Vec<Source>) -> Vec<Source> {
    let mut seen_urls = HashSet::with_capacity(raw_sources.len().min(CUSTOM_SOURCE_LIMIT));
    let mut used_keys = HashSet::with_capacity(raw_sources.len().min(CUSTOM_SOURCE_LIMIT));
    let mut finalized = Vec::with_capacity(raw_sources.len().min(CUSTOM_SOURCE_LIMIT));
    for mut source in raw_sources {
        if source.is_adult {
            continue;
        }
        let Some((normalized_url, canonical, host)) = normalize_source_url_parts(&source.url)
        else {
            continue;
        };
        if !seen_urls.insert(canonical) {
            continue;
        }
        source.url = normalized_url;
        source.key = unique_source_key(&mut used_keys, &source.key, &host);
        if source.name.trim().is_empty() {
            source.name = api::display_text(&host, 40);
        } else {
            source.name = api::display_text(source.name.trim(), 40);
        }
        finalized.push(source);
        if finalized.len() >= CUSTOM_SOURCE_LIMIT {
            break;
        }
    }
    finalized
}

fn build_maccms_url(raw_url: &str, pairs: &[(&str, &str)]) -> Result<Url, api::Error> {
    let mut url = Url::parse(raw_url).map_err(|_| api::Error::InvalidServer)?;
    let kept_pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| {
            !matches!(
                key.to_ascii_lowercase().as_str(),
                "ac" | "wd" | "pg" | "ids" | "t"
            )
        })
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut serializer = url.query_pairs_mut();
        serializer.clear();
        for (key, value) in kept_pairs {
            serializer.append_pair(&key, &value);
        }
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
    }
    Ok(url)
}

fn parse_json_slice<T: DeserializeOwned>(body: &[u8]) -> Result<T, serde_json::Error> {
    let stripped = body.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(body);
    serde_json::from_slice(stripped)
}

pub fn search_direct_sources(sources: &[Source], query: &str) -> Result<Search, api::Error> {
    if sources.is_empty() {
        return Err(api::Error::EmptySources);
    }
    let limited: Vec<Source> = sources.iter().take(SEARCH_SOURCE_LIMIT).cloned().collect();
    let next_index = AtomicUsize::new(0);
    let outcomes = Mutex::new(Vec::with_capacity(limited.len()));
    let worker_count = limited.len().min(SEARCH_WORKERS);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let http = api::redirect_agent(Duration::from_secs(7), 5);
                loop {
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = limited.get(index) else {
                        break;
                    };
                    let result = search_single_direct_source(&http, source, query);
                    if let Ok(mut guard) = outcomes.lock() {
                        guard.push((index, result));
                    }
                }
            });
        }
    });

    let mut ordered = outcomes.into_inner().unwrap_or_default();
    ordered.sort_by_key(|(index, _)| *index);
    let mut list = Vec::new();
    let mut failures = Vec::new();
    for (_, outcome) in ordered {
        match outcome {
            Ok(films) => list.extend(films),
            Err(source_key) => failures.push(serde_json::Value::String(source_key)),
        }
    }
    list.truncate(100);
    Ok(Search { list, failures })
}

fn search_single_direct_source(
    http: &ureq::Agent,
    source: &Source,
    query: &str,
) -> Result<Vec<Film>, String> {
    let Ok(url) = build_maccms_url(&source.url, &[("ac", "videolist"), ("wd", query)]) else {
        return Err(source.key.clone());
    };
    let Ok(response) = http
        .get(url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
    else {
        return Err(source.key.clone());
    };
    if !response.status().is_success() {
        return Err(source.key.clone());
    }
    let Ok(body) = read_limited(response, FEED_LIMIT) else {
        return Err(source.key.clone());
    };
    let Ok(parsed) = parse_json_slice::<MacCmsList>(&body) else {
        return Err(source.key.clone());
    };
    let mut films = Vec::new();
    for item in parsed.list.into_iter().take(15) {
        let Some(vod_id) = extract_vod_id(&item) else {
            continue;
        };
        if item.vod_name.trim().is_empty() {
            continue;
        }
        films.push(Film {
            source_key: source.key.clone(),
            source_name: source.name.clone(),
            vod_id,
            name: api::display_text(&item.vod_name, 120),
            poster: item
                .vod_pic
                .as_deref()
                .and_then(|raw| resolve_poster_url(&source.url, raw)),
            year: json_string(item.vod_year.as_ref()).map(|year| api::display_text(&year, 12)),
            remarks: item.vod_remarks.map(|text| api::display_text(&text, 36)),
        });
    }
    Ok(films)
}

pub fn fetch_vod_selection(
    source: &Source,
    category_id: Option<&str>,
    page: usize,
    need_categories: bool,
    cached_empty: Option<VodCatalogPage>,
    child_ids: &[String],
) -> Result<VodSelection, api::Error> {
    let catalog = match cached_empty {
        Some(empty) => empty,
        None => fetch_source_catalog(source, category_id, page, need_categories)?,
    };
    let mut selection = VodSelection {
        category_id: category_id.map(str::to_owned),
        catalog,
        empty_categories: Vec::new(),
    };
    if page != 1 || !selection.catalog.has_no_titles() {
        return Ok(selection);
    }

    let deadline = Instant::now() + VOD_FALLBACK_TIMEOUT;
    for child in child_ids.iter().take(VOD_FALLBACK_LIMIT) {
        let Some(timeout) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        match fetch_source_catalog_with_timeout(source, Some(child), 1, false, timeout) {
            Ok(filtered) if filtered.has_no_titles() => {
                selection.empty_categories.push(child.clone());
            }
            Ok(mut filtered) => {
                if filtered.items.is_empty() {
                    continue;
                }
                if let Some(parent) = selection.category_id.replace(child.clone()) {
                    selection.empty_categories.push(parent);
                }
                filtered.categories = std::mem::take(&mut selection.catalog.categories);
                selection.catalog = filtered;
                break;
            }
            Err(_) => {}
        }
    }
    Ok(selection)
}

fn fetch_source_catalog(
    source: &Source,
    type_id: Option<&str>,
    page: usize,
    need_categories: bool,
) -> Result<VodCatalogPage, api::Error> {
    fetch_source_catalog_with_timeout(
        source,
        type_id,
        page,
        need_categories,
        Duration::from_secs(10),
    )
}

fn fetch_source_catalog_with_timeout(
    source: &Source,
    type_id: Option<&str>,
    page: usize,
    need_categories: bool,
    timeout: Duration,
) -> Result<VodCatalogPage, api::Error> {
    let page_num = page.max(1);
    let page_text = page_num.to_string();
    let mut query_pairs = vec![("ac", "videolist"), ("pg", page_text.as_str())];
    if let Some(category_id) = type_id.map(str::trim).filter(|value| !value.is_empty()) {
        query_pairs.push(("t", category_id));
    }
    let url = build_maccms_url(&source.url, &query_pairs)?;
    let http = api::redirect_agent(timeout, 5);
    let response = http
        .get(url.as_str())
        .header("User-Agent", DOUBAN_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|error| {
            if matches!(error, ureq::Error::Timeout(_)) {
                api::Error::Timeout
            } else {
                api::Error::Network
            }
        })?;
    if !response.status().is_success() {
        return Err(api::Error::InvalidResponse);
    }
    let body = read_limited(response, FEED_LIMIT)?;
    let parsed: MacCmsList =
        parse_json_slice(&body).map_err(|_| api::Error::InvalidResponse)?;

    let mut categories = if need_categories {
        parse_maccms_categories(&parsed.class)
    } else {
        Vec::new()
    };
    if need_categories && categories.is_empty() {
        if let Ok(list_url) = build_maccms_url(&source.url, &[("ac", "list")]) {
            let list_http = api::redirect_agent(Duration::from_secs(6), 5);
            if let Ok(list_resp) = list_http
                .get(list_url.as_str())
                .header("User-Agent", DOUBAN_UA)
                .header("Accept", "application/json")
                .header("Accept-Encoding", "identity")
                .call()
            {
                if list_resp.status().is_success() {
                    if let Ok(list_body) = read_limited(list_resp, FEED_LIMIT) {
                        if let Ok(list_parsed) = parse_json_slice::<MacCmsList>(&list_body) {
                            categories = parse_maccms_categories(&list_parsed.class);
                        }
                    }
                }
            }
        }
    }

    let mut items = Vec::new();
    for item in parsed.list.into_iter().take(VOD_PAGE_ITEM_LIMIT) {
        let Some(vod_id) = extract_vod_id(&item) else {
            continue;
        };
        if item.vod_name.trim().is_empty() {
            continue;
        }
        let poster = item
            .vod_pic
            .as_deref()
            .and_then(|raw| resolve_poster_url(&source.url, raw));
        let year = json_string(item.vod_year.as_ref())
            .map(|value| api::display_text(&value, 12))
            .filter(|value| !value.is_empty() && value != "0");
        let remarks = item
            .vod_remarks
            .as_deref()
            .map(|text| api::display_text(text, 36))
            .filter(|text| !text.is_empty());
        let type_id = item.type_id.as_ref().and_then(json_id);
        let type_name = json_string(item.type_name.as_ref())
            .map(|value| api::display_text(&value, 24))
            .filter(|value| !value.is_empty());
        let synopsis = item
            .vod_content
            .or(item.vod_blurb)
            .map(|text| strip_html(&text))
            .map(|text| api::display_text(&text, 300))
            .filter(|text| !text.trim().is_empty());
        let raw_play_url = item
            .vod_play_url
            .and_then(|raw| has_playable_vod_episode(&raw).then_some(raw));
        items.push(VodCard {
            film: Film {
                source_key: source.key.clone(),
                source_name: source.name.clone(),
                vod_id,
                name: api::display_text(&item.vod_name, 120),
                poster,
                year,
                remarks,
            },
            type_id,
            type_name,
            synopsis,
            raw_play_url,
        });
    }

    let actual_page = json_usize(parsed.page.as_ref())
        .filter(|value| *value > 0)
        .unwrap_or(page_num);
    let total = json_usize(parsed.total.as_ref()).unwrap_or(items.len());
    let raw_page_count = json_usize(parsed.pagecount.as_ref()).unwrap_or(actual_page);
    let page_count = if items.is_empty() {
        raw_page_count.max(1)
    } else {
        raw_page_count.max(actual_page)
    };

    Ok(VodCatalogPage {
        page: actual_page,
        page_count,
        total,
        categories,
        items,
    })
}

pub fn detail_from_vod_card(card: &VodCard) -> Option<Detail> {
    let raw = card.raw_play_url.as_deref()?;
    let episodes = parse_vod_play_url(raw);
    if episodes.is_empty() {
        return None;
    }
    Some(Detail {
        episodes,
        synopsis: card.synopsis.clone(),
    })
}

fn resolve_poster_url(source_url: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(url) = api::http_url(trimmed) {
        return Some(url.to_string());
    }
    if trimmed.starts_with("//") {
        let with_scheme = format!("https:{trimmed}");
        return api::http_url(&with_scheme).map(|url| url.to_string());
    }
    if trimmed.starts_with('/') {
        let base = Url::parse(source_url).ok()?;
        let joined = base.join(trimmed).ok()?;
        return api::http_url(joined.as_str()).map(|url| url.to_string());
    }
    None
}

#[derive(Default)]
struct FlexText(Option<String>);

impl FlexText {
    fn as_non_empty_owned(&self) -> Option<String> {
        let text = self.0.as_deref()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn as_usize(&self) -> Option<usize> {
        self.0.as_deref()?.trim().parse::<usize>().ok()
    }
}

impl<'de> serde::Deserialize<'de> for FlexText {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct FlexVisitor;

        impl<'de> serde::de::Visitor<'de> for FlexVisitor {
            type Value = FlexText;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string, integer, or null")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                let trimmed = value.trim();
                Ok(FlexText((!trimmed.is_empty()).then(|| trimmed.to_owned())))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    Ok(FlexText(None))
                } else if trimmed.len() == value.len() {
                    Ok(FlexText(Some(value)))
                } else {
                    Ok(FlexText(Some(trimmed.to_owned())))
                }
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(FlexText(Some(value.to_string())))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(FlexText(Some(value.to_string())))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                if value.is_finite() {
                    Ok(FlexText(Some(value.to_string())))
                } else {
                    Ok(FlexText(None))
                }
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(FlexText(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(FlexText(None))
            }

            fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
            where
                D2: serde::Deserializer<'de>,
            {
                deserializer.deserialize_any(self)
            }
        }

        deserializer.deserialize_any(FlexVisitor)
    }
}

fn json_id(value: &FlexText) -> Option<String> {
    value.as_non_empty_owned()
}

fn json_string(value: Option<&FlexText>) -> Option<String> {
    value.and_then(FlexText::as_non_empty_owned)
}

fn json_usize(value: Option<&FlexText>) -> Option<usize> {
    value.and_then(FlexText::as_usize)
}

fn is_adult_category_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("av")
        || contains_ascii_icase(trimmed, "av女".as_bytes())
        || contains_ascii_icase(trimmed, "国产av".as_bytes())
        || contains_ascii_icase(trimmed, "日本av".as_bytes())
        || contains_ascii_icase(trimmed, "欧美av".as_bytes())
        || contains_ascii_icase(trimmed, "中文字幕av".as_bytes())
    {
        return true;
    }
    const BLOCKED: &[&str] = &[
        "伦理",
        "福利",
        "里番",
        "成人",
        "色情",
        "情色",
        "写真",
        "午夜",
        "18+",
        "三级",
        "无码",
        "有码",
        "主播秀",
    ];
    BLOCKED.iter().any(|keyword| trimmed.contains(keyword))
}

fn parse_maccms_categories(entries: &[MacCmsClass]) -> Vec<VodCategory> {
    let mut seen = HashSet::new();
    let categories = entries
        .iter()
        .filter_map(|entry| {
            let id = json_id(&entry.type_id)?;
            let name = api::display_text(entry.type_name.trim(), 24);
            if id == "0"
                || name.is_empty()
                || is_adult_category_name(&name)
                || !seen.insert(id.clone())
            {
                return None;
            }
            Some(VodCategory {
                id,
                parent_id: entry
                    .type_pid
                    .as_ref()
                    .and_then(json_id)
                    .unwrap_or_default(),
                name,
            })
        })
        .take(VOD_CATEGORY_LIMIT)
        .collect();
    group_vod_categories(categories)
}

pub fn group_vod_categories(mut categories: Vec<VodCategory>) -> Vec<VodCategory> {
    let groups: Vec<_> = {
        let ids: HashSet<_> = categories
            .iter()
            .map(|category| category.id.as_str())
            .collect();
        let named_roots: HashMap<_, _> = categories
            .iter()
            .filter(|category| {
                category.group_id() == category.id || !ids.contains(category.group_id())
            })
            .filter_map(|category| {
                named_vod_group(&category.name).map(|name| (name, category.id.as_str()))
            })
            .collect();
        let parents: HashMap<_, _> = categories
            .iter()
            .filter_map(|category| {
                let explicit = category.group_id();
                let parent = if explicit != category.id && ids.contains(explicit) {
                    explicit
                } else {
                    *regional_vod_group(&category.name).and_then(|name| named_roots.get(name))?
                };
                Some((category.id.as_str(), parent))
            })
            .collect();
        categories
            .iter()
            .map(|category| {
                let mut root = category.id.as_str();
                for _ in 0..categories.len() {
                    let Some(&parent) = parents.get(root) else {
                        return if root == category.id {
                            String::new()
                        } else {
                            root.to_owned()
                        };
                    };
                    root = parent;
                }
                String::new()
            })
            .collect()
    };
    for (category, group) in categories.iter_mut().zip(groups) {
        category.parent_id = group;
    }
    categories.sort_by_key(|category| {
        if category.group_id() != category.id {
            return 5;
        }
        match named_vod_group(&category.name) {
            Some("电影") => 0,
            Some("连续剧") => 1,
            Some("综艺") => 2,
            Some("动漫") => 3,
            _ => 4,
        }
    });
    categories
}

fn named_vod_group(name: &str) -> Option<&'static str> {
    match name {
        "电影" | "电影片" | "Movies" => Some("电影"),
        "连续剧" | "电视剧" | "TV Shows" => Some("连续剧"),
        "综艺" | "综艺节目" | "综艺片" | "Variety" => Some("综艺"),
        "动漫" | "动画" | "动画片" | "Anime" => Some("动漫"),
        _ => None,
    }
}

fn regional_vod_group(name: &str) -> Option<&'static str> {
    let kind = [
        "大陆", "内地", "国产", "港台", "香港", "台湾", "日韩", "韩国", "日本", "欧美", "海外",
    ]
    .into_iter()
    .find_map(|region| name.strip_prefix(region))?;
    match kind {
        "剧" => Some("连续剧"),
        _ => named_vod_group(kind),
    }
}

pub fn detail_direct_source(film: &Film, source: &Source) -> Result<Detail, api::Error> {
    let url = build_maccms_url(&source.url, &[("ac", "detail"), ("ids", &film.vod_id)])?;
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
        parse_json_slice(&body).map_err(|_| api::Error::InvalidResponse)?;
    let item = parsed
        .list
        .into_iter()
        .find(|item| extract_vod_id(item).as_deref() == Some(film.vod_id.as_str()))
        .ok_or(api::Error::NoEpisodes)?;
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
    page: Option<FlexText>,
    #[serde(default)]
    pagecount: Option<FlexText>,
    #[serde(default)]
    total: Option<FlexText>,
    #[serde(default)]
    class: Vec<MacCmsClass>,
    #[serde(default)]
    list: Vec<MacCmsItem>,
}

#[derive(Deserialize)]
struct MacCmsClass {
    #[serde(default)]
    type_id: FlexText,
    #[serde(default)]
    type_pid: Option<FlexText>,
    #[serde(default)]
    type_name: String,
}

#[derive(Deserialize)]
struct MacCmsItem {
    #[serde(default)]
    vod_id: FlexText,
    #[serde(default)]
    vod_name: String,
    #[serde(default)]
    type_id: Option<FlexText>,
    #[serde(default)]
    type_name: Option<FlexText>,
    #[serde(default)]
    vod_pic: Option<String>,
    #[serde(default)]
    vod_year: Option<FlexText>,
    #[serde(default)]
    vod_remarks: Option<String>,
    #[serde(default)]
    vod_play_url: Option<String>,
    #[serde(default)]
    vod_content: Option<String>,
    #[serde(default)]
    vod_blurb: Option<String>,
}

fn looks_http_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() > 7 && b[..7].eq_ignore_ascii_case(b"http://"))
        || (b.len() > 8 && b[..8].eq_ignore_ascii_case(b"https://"))
}

fn has_playable_vod_episode(raw: &str) -> bool {
    for group in raw.split("$$$") {
        for entry in group.split('#').take(500) {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                continue;
            }
            let address = match trimmed.split_once('$') {
                Some((_, address)) => address.trim(),
                None => trimmed,
            };
            if looks_http_scheme(address) && api::http_url(address).is_some() {
                return true;
            }
        }
    }
    false
}

fn parse_group_episodes(group: &str) -> Vec<Episode> {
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
}

fn score_play_group(group: &str) -> u8 {
    let mut rank = 0u8;
    for entry in group.split('#').take(500) {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let address = match trimmed.split_once('$') {
            Some((_, address)) => address.trim(),
            None => trimmed,
        };
        if !looks_http_scheme(address) {
            continue;
        }
        if contains_ascii_icase(address, b".m3u8") {
            return 3;
        }
        if is_direct_video_str(address) {
            rank = rank.max(2);
        } else {
            rank = rank.max(1);
        }
    }
    rank
}

fn parse_vod_play_url(raw: &str) -> Vec<Episode> {
    let mut ranked: Vec<(&str, u8, usize)> = raw
        .split("$$$")
        .enumerate()
        .filter_map(|(idx, group)| {
            let score = score_play_group(group);
            (score > 0).then_some((group, score, idx))
        })
        .collect();
    if ranked.is_empty() {
        return raw
            .split("$$$")
            .map(parse_group_episodes)
            .find(|episodes| !episodes.is_empty())
            .unwrap_or_default();
    }
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    for (group, _, _) in ranked {
        let episodes = parse_group_episodes(group);
        if !episodes.is_empty() {
            return episodes;
        }
    }
    Vec::new()
}

fn strip_html(text: &str) -> String {
    if !text.contains('<') && !text.contains('&') {
        return text.trim().to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut inside = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'<' {
            inside = true;
            i += 1;
            continue;
        }
        if b == b'>' {
            inside = false;
            i += 1;
            continue;
        }
        if inside {
            i += 1;
            continue;
        }
        if b == b'&' {
            let rest = &text[i..];
            if rest.starts_with("&nbsp;") {
                output.push(' ');
                i += 6;
                continue;
            }
            if rest.starts_with("&amp;") {
                output.push('&');
                i += 5;
                continue;
            }
            if rest.starts_with("&quot;") {
                output.push('"');
                i += 6;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        output.push(ch);
        i += ch.len_utf8();
    }
    let trimmed = output.trim();
    if trimmed.len() == output.len() {
        output
    } else {
        trimmed.to_owned()
    }
}

fn read_limited(
    response: ureq::http::Response<ureq::Body>,
    limit: u64,
) -> Result<Vec<u8>, api::Error> {
    api::read_body_limited(response, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::Arc;
    use tiny_http::{Header, Response, Server};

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

    #[test]
    fn parses_batch_custom_sources_across_formats() {
        let batch = r#"
            # comment line
            // ignored
            演示资源A,https://a.example.test/api.php/provide/vod
            演示资源B，https://b.example.test/
            演示资源C|https://c.example.test/provide/vod?ac=list
            演示资源D d.example.test
            e.example.test
            演示资源A重复,https://a.example.test/api.php/provide/vod/
            https://f.example.test/api.php/provide/vod,名称在后
        "#;
        let parsed = parse_custom_sources_input(batch);
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0].name, "演示资源A");
        assert_eq!(parsed[0].url, "https://a.example.test/api.php/provide/vod");
        assert_eq!(parsed[1].name, "演示资源B");
        assert_eq!(parsed[1].url, "https://b.example.test/api.php/provide/vod");
        assert_eq!(parsed[2].name, "演示资源C");
        assert_eq!(parsed[2].url, "https://c.example.test/provide/vod");
        assert_eq!(parsed[3].name, "演示资源D");
        assert_eq!(parsed[3].url, "https://d.example.test/api.php/provide/vod");
        assert_eq!(parsed[4].name, "e.example.test");
        assert_eq!(parsed[4].url, "https://e.example.test/api.php/provide/vod");
        assert_eq!(parsed[5].name, "名称在后");

        let formatted = format_custom_sources_text(&parsed);
        let reparsed = parse_custom_sources_input(&formatted);
        assert_eq!(reparsed.len(), parsed.len());
        assert_eq!(reparsed[0].url, parsed[0].url);

        let tvbox = r#"{
            "sites": [
                {"key": "csp_demo", "name": "JarSpider", "type": 3, "api": "csp_Demo"},
                {"key": "vod_one", "name": "标准源", "type": 1, "api": "https://tv1.example.test"},
                {"key": "vod_adult", "name": "过滤源", "type": 1, "api": "https://tv2.example.test", "adult": true}
            ]
        }"#;
        let tvbox_sources = parse_custom_sources_input(tvbox);
        assert_eq!(tvbox_sources.len(), 1);
        assert_eq!(tvbox_sources[0].key, "vod_one");
        assert_eq!(tvbox_sources[0].name, "标准源");
        assert_eq!(
            tvbox_sources[0].url,
            "https://tv1.example.test/api.php/provide/vod"
        );
    }

    #[test]
    fn probes_direct_sources_against_mock_server() {
        let server = Server::http("127.0.0.1:0").expect("bind mock server");
        let port = server.server_addr().to_ip().expect("mock ip").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_flag.load(AtomicOrdering::Relaxed) {
                let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                let req_url = request.url().to_owned();
                let (status, content_type, body) = if req_url.starts_with("/hls") {
                    (
                        200,
                        "application/json",
                        r#"{"list":[{"vod_id":1,"vod_name":"测试片","vod_play_url":"正片$https://cdn.example.test/video.m3u8"}]}"#,
                    )
                } else if req_url.starts_with("/detail-mp4") && req_url.contains("ac=videolist") {
                    (
                        200,
                        "application/json",
                        r#"{"list":[{"vod_id":"42","vod_name":"仅列表片"}]}"#,
                    )
                } else if req_url.starts_with("/detail-mp4") && req_url.contains("ac=detail") {
                    (
                        200,
                        "application/json",
                        r#"{"list":[{"vod_id":"42","vod_name":"仅列表片","vod_play_url":"高清$https://cdn.example.test/movie.mp4"}]}"#,
                    )
                } else if req_url.starts_with("/html") {
                    (200, "text/html", "<html><body>blocked</body></html>")
                } else if req_url.starts_with("/empty") {
                    (200, "application/json", r#"{"list":[]}"#)
                } else {
                    (500, "text/plain", "server error")
                };
                let response = Response::from_string(body)
                    .with_status_code(status)
                    .with_header(
                        Header::from_bytes("Content-Type", content_type).expect("valid header"),
                    );
                let _ = request.respond(response);
            }
        });

        let sources = vec![
            Source {
                key: "err500".into(),
                name: "报错源".into(),
                url: format!("http://127.0.0.1:{port}/err500"),
                detail: None,
                is_adult: false,
            },
            Source {
                key: "hls".into(),
                name: "HLS源".into(),
                url: format!("http://127.0.0.1:{port}/hls"),
                detail: None,
                is_adult: false,
            },
            Source {
                key: "html".into(),
                name: "网页源".into(),
                url: format!("http://127.0.0.1:{port}/html"),
                detail: None,
                is_adult: false,
            },
            Source {
                key: "detail_mp4".into(),
                name: "MP4源".into(),
                url: format!("http://127.0.0.1:{port}/detail-mp4"),
                detail: None,
                is_adult: false,
            },
            Source {
                key: "empty".into(),
                name: "空源".into(),
                url: format!("http://127.0.0.1:{port}/empty"),
                detail: None,
                is_adult: false,
            },
        ];

        let results = probe_direct_sources(&sources, false);
        stop.store(true, AtomicOrdering::Relaxed);
        let _ = handle.join();

        assert_eq!(results.len(), 5);
        assert!(results[0].ok);
        assert!(results[1].ok);
        assert!(!results[2].ok);
        assert!(!results[3].ok);
        assert!(!results[4].ok);

        let hls = results.iter().find(|item| item.source.key == "hls").unwrap();
        assert_eq!(hls.stream_kind, "HLS");
        assert_eq!(hls.sample_count, 1);

        let mp4 = results
            .iter()
            .find(|item| item.source.key == "detail_mp4")
            .unwrap();
        assert_eq!(mp4.stream_kind, "MP4");
        assert_eq!(mp4.sample_count, 1);

        let err500 = results
            .iter()
            .find(|item| item.source.key == "err500")
            .unwrap();
        assert_eq!(err500.message, "HTTP 500");

        let html = results.iter().find(|item| item.source.key == "html").unwrap();
        assert_eq!(html.message, "返回非 JSON 格式");

        let empty = results
            .iter()
            .find(|item| item.source.key == "empty")
            .unwrap();
        assert_eq!(empty.message, "接口返回空列表");
    }

    #[test]
    fn searches_and_loads_details_across_merged_direct_sources() {
        let server = Server::http("127.0.0.1:0").expect("bind mock search server");
        let port = server.server_addr().to_ip().expect("mock ip").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_flag.load(AtomicOrdering::Relaxed) {
                let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(40)) else {
                    continue;
                };
                let req_url = request.url().to_owned();
                let (status, body) = if req_url.starts_with("/src1") && req_url.contains("ac=videolist") {
                    (
                        200,
                        "\u{feff}{\"list\":[{\"vod_id\":101,\"vod_name\":\"流浪地球\",\"vod_year\":\"2023\"}]}",
                    )
                } else if req_url.starts_with("/src1") && req_url.contains("ac=detail") {
                    (
                        200,
                        r#"{"list":[{"vod_id":102,"vod_name":"其他影片","vod_play_url":"正片$https://cdn.example.test/unrelated.m3u8"},{"vod_id":101,"vod_name":"流浪地球","vod_blurb":"<p>科幻&amp;太空</p>","vod_play_url":"正片$https://cdn.example.test/earth.m3u8"}]}"#,
                    )
                } else {
                    (503, "busy")
                };
                let response = Response::from_string(body)
                    .with_status_code(status)
                    .with_header(
                        Header::from_bytes("Content-Type", "application/json").expect("header"),
                    );
                let _ = request.respond(response);
            }
        });

        let custom = parse_custom_sources_input(&format!(
            "自建源A,http://127.0.0.1:{port}/src1\n故障源B,http://127.0.0.1:{port}/src2"
        ));
        let manifest = vec![Source {
            key: "dup".into(),
            name: "重复源".into(),
            url: format!("http://127.0.0.1:{port}/src1/"),
            detail: None,
            is_adult: false,
        }];
        let merged = merge_direct_sources(&custom, &manifest);
        assert_eq!(merged.len(), 2);

        let search = search_direct_sources(&merged, "流浪地球").expect("parallel search");
        assert_eq!(search.list.len(), 1);
        assert_eq!(search.failures.len(), 1);
        assert_eq!(search.list[0].name, "流浪地球");
        assert_eq!(search.list[0].source_name, "自建源A");

        let matched_source = merged
            .iter()
            .find(|source| source.key == search.list[0].source_key)
            .expect("source key matches");
        let detail = detail_direct_source(&search.list[0], matched_source).expect("detail fetch");
        stop.store(true, AtomicOrdering::Relaxed);
        let _ = handle.join();

        assert_eq!(detail.episodes.len(), 1);
        assert!(detail.episodes[0].url.as_str().ends_with("earth.m3u8"));
        assert_eq!(detail.synopsis.as_deref(), Some("科幻&太空"));
    }

    #[test]
    fn fetches_source_catalog_and_categories_with_ac_list_fallback() {
        let server = Server::http("127.0.0.1:0").expect("bind mock catalog server");
        let port = server.server_addr().to_ip().expect("mock ip").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_flag.load(AtomicOrdering::Relaxed) {
                let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(40)) else {
                    continue;
                };
                let req_url = request.url().to_owned();
                let body = if req_url.contains("ac=list") {
                    let mut classes = vec![
                        serde_json::json!({"type_id": 6, "type_pid": 1, "type_name": "动作片"}),
                        serde_json::json!({"type_id": 1, "type_pid": 0, "type_name": "电影"}),
                        serde_json::json!({"type_id": "2", "type_pid": "0", "type_name": "连续剧"}),
                        serde_json::json!({"type_id": 3, "type_pid": 0, "type_name": "综艺"}),
                        serde_json::json!({"type_id": 7, "type_pid": 3, "type_name": "港台综艺"}),
                        serde_json::json!({"type_id": 8, "type_pid": 3, "type_name": "欧美综艺"}),
                        serde_json::json!({"type_id": 99, "type_pid": 0, "type_name": "伦理片"}),
                        serde_json::json!({"type_id": 100, "type_pid": 0, "type_name": "午夜福利"}),
                        serde_json::json!({"type_id": 1, "type_pid": 0, "type_name": "重复电影"}),
                    ];
                    classes.extend((30..60).map(|id| {
                        serde_json::json!({"type_id": id, "type_name": format!("分类{id}")})
                    }));
                    classes.push(serde_json::json!({"type_id": "9", "type_name": "大陆综艺"}));
                    serde_json::json!({"class": classes, "list": []}).to_string()
                } else if req_url.contains("t=7") {
                    request.respond(Response::empty(503)).expect("error response");
                    continue;
                } else if req_url.contains("t=3") || req_url.contains("t=8") {
                    r#"{"page":1,"pagecount":0,"total":"0","list":[]}"#.to_owned()
                } else if req_url.contains("t=9") {
                    let page = if req_url.contains("pg=2") { 2 } else { 1 };
                    serde_json::json!({
                        "page": page,
                        "pagecount": 2,
                        "total": 2,
                        "list": [{
                            "vod_id": 300 + page,
                            "vod_name": format!("综艺样片{page}"),
                            "type_id": 9,
                            "type_name": "大陆综艺"
                        }]
                    })
                    .to_string()
                } else if req_url.contains("t=6") {
                    r#"{
                        "page": "1",
                        "pagecount": 1,
                        "total": "1",
                        "list": [
                            {
                                "vod_id": "201",
                                "vod_name": "疾速追杀",
                                "type_name": "动作片",
                                "vod_pic": "//img.example.test/jw.jpg",
                                "vod_year": 2023,
                                "vod_remarks": "HD",
                                "vod_play_url": "正片$https://cdn.example.test/jw.m3u8"
                            }
                        ]
                    }"#.to_owned()
                } else if req_url.contains("pg=2") {
                    r#"{
                        "page": 2,
                        "pagecount": "2",
                        "total": 2,
                        "list": [
                            {
                                "vod_id": 102,
                                "vod_name": "星际穿越",
                                "type_name": "科幻片",
                                "vod_pic": "/posters/interstellar.jpg",
                                "vod_year": "2014",
                                "vod_remarks": "BD1080P"
                            }
                        ]
                    }"#.to_owned()
                } else {
                    r#"{
                        "page": "1",
                        "pagecount": "2",
                        "total": "2",
                        "list": [
                            {
                                "vod_id": 101,
                                "vod_name": "三体",
                                "type_name": "国产剧",
                                "vod_pic": "/posters/threebody.jpg",
                                "vod_year": 2023,
                                "vod_remarks": "全30集",
                                "vod_blurb": "<p>宇宙闪烁</p>",
                                "vod_play_url": "第01集$https://cdn.example.test/ep1.m3u8#第02集$https://cdn.example.test/ep2.m3u8"
                            }
                        ]
                    }"#.to_owned()
                };
                let response = Response::from_string(body).with_header(
                    Header::from_bytes("Content-Type", "application/json").expect("header"),
                );
                let _ = request.respond(response);
            }
        });

        let source = Source {
            key: "demo_vod".into(),
            name: "测试点播源".into(),
            url: format!("http://127.0.0.1:{port}/api.php/provide/vod?t=999"),
            detail: None,
            is_adult: false,
        };

        let page1 = fetch_source_catalog(&source, None, 1, true).expect("fetch page 1");
        assert_eq!(page1.page, 1);
        assert_eq!(page1.page_count, 2);
        assert_eq!(page1.total, 2);
        let cat_names: Vec<&str> = page1.categories.iter().map(|cat| cat.name.as_str()).collect();
        assert_eq!(&cat_names[..3], &["电影", "连续剧", "综艺"]);
        assert_eq!(cat_names.len(), 37);
        assert!(!cat_names.contains(&"伦理片"));
        let child_ids: Vec<_> = page1
            .categories
            .iter()
            .filter(|category| category.id != "3" && category.group_id() == "3")
            .map(|category| category.id.clone())
            .collect();
        assert_eq!(child_ids, ["7", "8", "9"]);
        let variety = fetch_vod_selection(&source, Some("3"), 1, false, None, &child_ids)
            .expect("open empty variety group");
        assert_eq!(variety.category_id.as_deref(), Some("9"));
        assert_eq!(variety.empty_categories, ["8", "3"]);
        assert_eq!(variety.catalog.items[0].type_id.as_deref(), Some("9"));
        assert_eq!(variety.catalog.items[0].film.name, "综艺样片1");
        assert_eq!(variety.catalog.page_count, 2);
        let variety_page2 = fetch_vod_selection(&source, Some("9"), 2, false, None, &[])
            .expect("open second page of resolved category");
        assert_eq!(variety_page2.catalog.items[0].film.name, "综艺样片2");
        let variety_page1 = fetch_vod_selection(&source, Some("9"), 1, false, None, &[])
            .expect("open subcategory directly");
        assert_eq!(
            variety_page1.catalog.items[0].film.vod_id,
            variety.catalog.items[0].film.vod_id
        );
        assert_eq!(page1.items.len(), 1);
        assert_eq!(page1.items[0].film.name, "三体");
        assert_eq!(
            page1.items[0].film.poster.as_deref(),
            Some(format!("http://127.0.0.1:{port}/posters/threebody.jpg").as_str())
        );
        assert_eq!(page1.items[0].film.year.as_deref(), Some("2023"));
        assert_eq!(page1.items[0].type_name.as_deref(), Some("国产剧"));
        let instant_detail = detail_from_vod_card(&page1.items[0]).expect("0ms detail");
        assert_eq!(instant_detail.episodes.len(), 2);
        assert_eq!(instant_detail.synopsis.as_deref(), Some("宇宙闪烁"));

        let filtered = fetch_source_catalog(&source, Some("6"), 1, false).expect("fetch category 6");
        assert_eq!(filtered.items.len(), 1);
        assert_eq!(filtered.items[0].film.name, "疾速追杀");
        assert_eq!(
            filtered.items[0].film.poster.as_deref(),
            Some("https://img.example.test/jw.jpg")
        );

        let page2 = fetch_source_catalog(&source, None, 2, false).expect("fetch page 2");
        assert_eq!(page2.page, 2);
        assert_eq!(page2.page_count, 2);
        assert_eq!(page2.items.len(), 1);
        assert_eq!(page2.items[0].film.name, "星际穿越");
        assert!(detail_from_vod_card(&page2.items[0]).is_none());

        stop.store(true, AtomicOrdering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    #[ignore]
    fn perf_bench_catalog_parse_and_merge() {
        use std::time::Instant;
        let group_a: String = (1..=200)
            .map(|i| format!("第{i:03}集$https://cdn.example.test/v/{i}.mp4"))
            .collect::<Vec<_>>()
            .join("#");
        let group_b: String = (1..=200)
            .map(|i| format!("第{i:03}集$https://hls.example.test/v/{i}/index.m3u8"))
            .collect::<Vec<_>>()
            .join("#");
        let play = format!("{group_a}$$${group_b}$$${group_a}");
        let list: Vec<_> = (1..=30)
            .map(|i| {
                serde_json::json!({
                    "vod_id": i,
                    "vod_name": format!("测试剧集名称_{i}"),
                    "type_id": (i % 6) + 1,
                    "type_name": "连续剧",
                    "vod_pic": format!("https://img.example.test/{i}.jpg"),
                    "vod_year": 2026,
                    "vod_remarks": "更新至200集",
                    "vod_content": "<p>在<b>海岛</b>与群山之间&nbsp;&amp;&quot;远方来信&quot;。</p>",
                    "vod_play_url": play,
                })
            })
            .collect();
        let classes: Vec<_> = (1..=48)
            .map(|i| {
                serde_json::json!({
                    "type_id": i,
                    "type_pid": if i <= 8 { 0 } else { ((i - 1) % 8) + 1 },
                    "type_name": format!("分类_{i}"),
                })
            })
            .collect();
        let json_bytes = serde_json::to_vec(&serde_json::json!({
            "page": 1,
            "pagecount": 10,
            "total": 300,
            "class": classes,
            "list": list,
        }))
        .unwrap();

        let source = Source {
            key: "demo".into(),
            name: "演示源".into(),
            url: "https://vod.example.test/api.php/provide/vod".into(),
            detail: None,
            is_adult: false,
        };
        let t0 = Instant::now();
        let mut total_items = 0usize;
        for _ in 0..20 {
            let parsed: MacCmsList = parse_json_slice(&json_bytes).unwrap();
            let cats = group_vod_categories(parse_maccms_categories(&parsed.class));
            let mut items = Vec::with_capacity(parsed.list.len());
            for item in parsed.list.into_iter().take(VOD_PAGE_ITEM_LIMIT) {
                let vod_id = extract_vod_id(&item).unwrap();
                let synopsis = item
                    .vod_content
                    .map(|text| strip_html(&text))
                    .map(|text| api::display_text(&text, 300));
                let raw_play_url = item
                    .vod_play_url
                    .and_then(|raw| has_playable_vod_episode(&raw).then_some(raw));
                items.push(VodCard {
                    film: Film {
                        source_key: source.key.clone(),
                        source_name: source.name.clone(),
                        vod_id,
                        name: api::display_text(&item.vod_name, 120),
                        poster: item.vod_pic,
                        year: json_string(item.vod_year.as_ref()),
                        remarks: item.vod_remarks,
                    },
                    type_id: item.type_id.as_ref().and_then(json_id),
                    type_name: json_string(item.type_name.as_ref()),
                    synopsis,
                    raw_play_url,
                });
            }
            total_items += cats.len() + items.len();
        }
        let parse_elapsed = t0.elapsed();

        let custom: Vec<Source> = (0..32)
            .map(|i| Source {
                key: format!("src_{i}"),
                name: format!("片源{i}"),
                url: format!("https://vod{i}.example.test/api.php/provide/vod?ac=list"),
                detail: None,
                is_adult: false,
            })
            .collect();
        let t1 = Instant::now();
        for _ in 0..200 {
            let merged = merge_direct_sources(&custom, &[]);
            std::hint::black_box(merged.len());
        }
        let merge_elapsed = t1.elapsed();
        std::hint::black_box(total_items);
        eprintln!(
            "BENCH catalog_parse_20x30films_600eps: {:?} ({:.3} ms/catalog)",
            parse_elapsed,
            parse_elapsed.as_secs_f64() * 1000.0 / 20.0
        );
        eprintln!(
            "BENCH merge_direct_sources_200x32: {:?} ({:.3} us/call)",
            merge_elapsed,
            merge_elapsed.as_secs_f64() * 1_000_000.0 / 200.0
        );
    }

    #[test]
    #[ignore]
    fn perf_bench_http_probe_reuse() {
        use std::time::Instant;
        let payload = br#"{"page":1,"pagecount":1,"total":1,"list":[{"vod_id":1,"vod_name":"Sample","vod_play_url":"ep1$http://127.0.0.1/a.m3u8"}]}"#;
        let server = Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_srv.load(AtomicOrdering::Relaxed) {
                match server.recv_timeout(Duration::from_millis(20)) {
                    Ok(Some(req)) => {
                        let _ = req.respond(
                            Response::from_data(payload.to_vec()).with_header(
                                Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                                    .unwrap(),
                            ),
                        );
                    }
                    Ok(None) => continue,
                    Err(_) => break,
                }
            }
        });

        let sources: Vec<Source> = (0..24)
            .map(|i| Source {
                key: format!("s{i}"),
                name: format!("源{i}"),
                url: format!("http://127.0.0.1:{port}/api{i}.php/provide/vod"),
                detail: None,
                is_adult: false,
            })
            .collect();
        let t0 = Instant::now();
        let reports = probe_direct_sources(&sources, false);
        let elapsed = t0.elapsed();
        assert_eq!(reports.len(), 24);
        assert!(reports.iter().all(|r| r.ok));
        stop.store(true, AtomicOrdering::Relaxed);
        let _ = handle.join();
        eprintln!(
            "BENCH probe_24_sources_http: {:?} ({:.3} ms/source)",
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / 24.0
        );
    }
}
