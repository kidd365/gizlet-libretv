use crate::api;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const QUARK_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
const BAIDU_DL_UA: &str = "netdisk;P2SP;3.0.0.8;netdisk;11.12.3;PC;PC-Windows;android-android;11.0;JSbridge4.4.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provider {
    Baidu,
    Quark,
}

impl Provider {
    pub fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Provider::Baidu, false) => "百度网盘",
            (Provider::Baidu, true) => "Baidu Netdisk",
            (Provider::Quark, false) => "夸克网盘",
            (Provider::Quark, true) => "Quark Drive",
        }
    }

    pub fn app_name(self, english: bool) -> &'static str {
        match (self, english) {
            (Provider::Baidu, false) => "手机百度网盘 App",
            (Provider::Baidu, true) => "Baidu Netdisk app",
            (Provider::Quark, false) => "手机夸克 App",
            (Provider::Quark, true) => "Quark app",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Quality {
    #[default]
    Smooth480,
    Hd720,
    Original,
}

impl Quality {
    pub fn next(self) -> Self {
        match self {
            Quality::Smooth480 => Quality::Hd720,
            Quality::Hd720 => Quality::Original,
            Quality::Original => Quality::Smooth480,
        }
    }

    pub fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Quality::Smooth480, false) => "480p 流畅 (推荐掌机)",
            (Quality::Smooth480, true) => "480p Smooth (Handheld)",
            (Quality::Hd720, false) => "720p 高清",
            (Quality::Hd720, true) => "720p HD",
            (Quality::Original, false) => "原画直连",
            (Quality::Original, true) => "Original Direct",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub cookie: String,
    pub username: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Accounts {
    pub baidu: Option<Account>,
    pub quark: Option<Account>,
}

impl Accounts {
    pub fn get(&self, provider: Provider) -> Option<&Account> {
        match provider {
            Provider::Baidu => self.baidu.as_ref(),
            Provider::Quark => self.quark.as_ref(),
        }
    }

    pub fn set(&mut self, provider: Provider, account: Option<Account>) {
        match provider {
            Provider::Baidu => self.baidu = account,
            Provider::Quark => self.quark = account,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub provider: Provider,
    pub id: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub is_video: bool,
    pub size: u64,
    #[serde(default)]
    pub duration_sec: Option<u64>,
    #[serde(default)]
    pub thumb: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Listing {
    pub items: Vec<Item>,
    pub has_more: bool,
    pub updated_cookie: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Stream {
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub quality_label: String,
    pub updated_cookie: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    AuthExpired,
    Network,
    Timeout,
    RateLimited,
    NotPlayable,
    InvalidResponse,
}

#[derive(Debug, Clone)]
pub struct QrStart {
    pub token: String,
    pub initial_cookie: String,
    pub qr_png: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrStatus {
    Waiting,
    Scanned,
    Expired,
    Canceled,
    Confirmed(String),
}

pub fn thumb_headers(provider: Provider, cookie: &str) -> Vec<(String, String)> {
    match provider {
        Provider::Baidu => vec![
            ("User-Agent".into(), BROWSER_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/disk/main".into()),
            ("Cookie".into(), cookie.to_owned()),
        ],
        Provider::Quark => vec![
            ("User-Agent".into(), QUARK_UA.into()),
            ("Referer".into(), "https://pan.quark.cn/".into()),
            ("Cookie".into(), cookie.to_owned()),
        ],
    }
}

pub fn is_video_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".mp4", ".mkv", ".mov", ".avi", ".ts", ".m2ts", ".flv", ".webm", ".m3u8", ".rmvb",
        ".wmv", ".mpg", ".mpeg", ".m4v", ".3gp",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn format_size(size: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let bytes = size as f64;
    if bytes >= GB {
        format!("{:.1} GB", bytes / GB)
    } else if bytes >= MB {
        format!("{:.0} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes / KB)
    } else {
        format!("{size} B")
    }
}

pub fn qr_start(provider: Provider) -> Result<QrStart, Error> {
    match provider {
        Provider::Baidu => baidu_qr_start(),
        Provider::Quark => quark_qr_start(),
    }
}

pub fn qr_poll(provider: Provider, token: &str, initial_cookie: &str) -> Result<QrStatus, Error> {
    match provider {
        Provider::Baidu => baidu_qr_poll(token, initial_cookie),
        Provider::Quark => quark_qr_poll(token),
    }
}

pub fn qr_finish(
    provider: Provider,
    secret: &str,
    initial_cookie: &str,
) -> Result<Account, Error> {
    match provider {
        Provider::Baidu => baidu_qr_finish(secret, initial_cookie),
        Provider::Quark => quark_qr_finish(secret),
    }
}

pub fn verify_cookie(provider: Provider, cookie: &str) -> Result<Account, Error> {
    let clean = normalize_cookie(cookie);
    if clean.is_empty() {
        return Err(Error::AuthExpired);
    }
    match provider {
        Provider::Baidu => baidu_verify_cookie(&clean),
        Provider::Quark => quark_verify_cookie(&clean),
    }
}

pub fn list_dir(
    provider: Provider,
    cookie: &str,
    folder_id_or_path: &str,
    page: usize,
    video_only: bool,
) -> Result<Listing, Error> {
    match provider {
        Provider::Baidu => baidu_list(cookie, folder_id_or_path, page, video_only),
        Provider::Quark => quark_list(cookie, folder_id_or_path, page, video_only),
    }
}

pub fn search(
    provider: Provider,
    cookie: &str,
    keyword: &str,
    video_only: bool,
) -> Result<Listing, Error> {
    match provider {
        Provider::Baidu => baidu_search(cookie, keyword, video_only),
        Provider::Quark => quark_search(cookie, keyword, video_only),
    }
}

pub fn resolve_stream(
    provider: Provider,
    cookie: &str,
    item: &Item,
    quality: Quality,
) -> Result<Stream, Error> {
    match provider {
        Provider::Baidu => baidu_stream(cookie, item, quality),
        Provider::Quark => quark_stream(cookie, item, quality),
    }
}

// ======================== BAIDU NETDISK ========================

fn baidu_qr_start() -> Result<QrStart, Error> {
    let http = api::agent(Duration::from_secs(10));
    let ts = now_ms();
    let url = format!(
        "https://passport.baidu.com/v2/api/getqrcode?lp=pc&qrloginfrom=pc&apiver=v3&tpl=netdisk&tt={ts}"
    );
    let response = http
        .get(&url)
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let mut cookies = collect_set_cookies(&response);
    let body = read_body(response)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
    let sign = value
        .get("sign")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or(Error::InvalidResponse)?
        .to_owned();
    let imgurl = value
        .get("imgurl")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or(Error::InvalidResponse)?;
    let image_url = if imgurl.starts_with("http://") || imgurl.starts_with("https://") {
        imgurl.to_owned()
    } else {
        format!("https://{imgurl}")
    };
    let img_response = http
        .get(&image_url)
        .header("User-Agent", BROWSER_UA)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    cookies.extend(collect_set_cookies(&img_response));
    let qr_png = read_body(img_response)?;
    if qr_png.len() < 32 {
        return Err(Error::InvalidResponse);
    }
    let qr_png = pad_qr_png(&qr_png).unwrap_or(qr_png);
    let initial_cookie = merge_cookies("", &cookies);
    Ok(QrStart {
        token: sign,
        initial_cookie,
        qr_png,
    })
}

fn pad_qr_png(raw: &[u8]) -> Option<Vec<u8>> {
    use image::imageops::{self, FilterType};
    use image::{ImageFormat, ImageReader, Rgba, RgbaImage};
    use std::io::Cursor;
    let decoded = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgba8();
    let inner = 212u32;
    let margin = 18u32;
    let total = inner + margin * 2;
    let scaled = imageops::resize(&decoded, inner, inner, FilterType::Nearest);
    let mut canvas = RgbaImage::from_pixel(total, total, Rgba([255, 255, 255, 255]));
    imageops::overlay(&mut canvas, &scaled, i64::from(margin), i64::from(margin));
    let mut out = Cursor::new(Vec::new());
    canvas.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn baidu_qr_poll(sign: &str, initial_cookie: &str) -> Result<QrStatus, Error> {
    let http = api::agent(Duration::from_secs(7));
    let ts = now_ms();
    let mut url = Url::parse("https://passport.baidu.com/channel/unicast")
        .map_err(|_| Error::InvalidResponse)?;
    url.query_pairs_mut()
        .append_pair("channel_id", sign)
        .append_pair("tpl", "netdisk")
        .append_pair("apiver", "v3")
        .append_pair("tt", &ts.to_string())
        .append_pair("_", &ts.to_string());
    let mut request = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Accept-Encoding", "identity");
    if !initial_cookie.is_empty() {
        request = request.header("Cookie", initial_cookie);
    }
    let response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::Timeout(_)) => return Ok(QrStatus::Waiting),
        Err(other) => return Err(map_ureq(other)),
    };
    let body = read_body(response)?;
    let text = String::from_utf8_lossy(&body);
    let json_text = strip_jsonp(text.trim());
    let value: serde_json::Value = match serde_json::from_str(json_text) {
        Ok(value) => value,
        Err(_) => return Ok(QrStatus::Waiting),
    };
    let errno = value
        .get("errno")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(1);
    if errno != 0 {
        return Ok(QrStatus::Waiting);
    }
    let channel_raw = value
        .get("channel_v")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let channel: serde_json::Value = match serde_json::from_str(channel_raw) {
        Ok(value) => value,
        Err(_) => return Ok(QrStatus::Waiting),
    };
    match channel.get("status").and_then(serde_json::Value::as_i64) {
        Some(0) => {
            if let Some(bduss) = channel
                .get("v")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
            {
                Ok(QrStatus::Confirmed(bduss.to_owned()))
            } else {
                Ok(QrStatus::Waiting)
            }
        }
        Some(1) => Ok(QrStatus::Scanned),
        Some(2) => Ok(QrStatus::Canceled),
        Some(3) => Ok(QrStatus::Expired),
        _ => Ok(QrStatus::Waiting),
    }
}

fn baidu_qr_finish(bduss: &str, initial_cookie: &str) -> Result<Account, Error> {
    let http = api::agent(Duration::from_secs(12));
    let ts = now_ms();
    let sec = ts / 1000;
    let mut cookie = merge_cookies(initial_cookie, &[format!("BDUSS={bduss}")]);

    let mut login_url = Url::parse("https://passport.baidu.com/v3/login/main/qrbdusslogin")
        .map_err(|_| Error::InvalidResponse)?;
    login_url
        .query_pairs_mut()
        .append_pair("v", &ts.to_string())
        .append_pair("bduss", bduss)
        .append_pair("u", "https://pan.baidu.com/disk/main")
        .append_pair("loginVersion", "v4")
        .append_pair("qrcode", "1")
        .append_pair("tpl", "netdisk")
        .append_pair("apiver", "v3")
        .append_pair("tt", &ts.to_string())
        .append_pair("alg", "v3")
        .append_pair("time", &sec.to_string());

    if let Ok(response) = http
        .get(login_url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Cookie", &cookie)
        .header("Accept-Encoding", "identity")
        .call()
    {
        let set = collect_set_cookies(&response);
        cookie = merge_cookies(&cookie, &set);
        if let Ok(body) = read_body(response) {
            let text = String::from_utf8_lossy(&body);
            if let Some(stoken) = extract_netdisk_stoken(&text) {
                cookie = merge_cookies(&cookie, &[format!("STOKEN={stoken}")]);
            }
        }
    }

    // Follow redirects on pan.baidu.com to pick up pan-scoped STOKEN and PANPSC.
    let mut current = Url::parse("https://pan.baidu.com/disk/main").expect("valid url");
    for _ in 0..6 {
        let Ok(response) = http
            .get(current.as_str())
            .header("User-Agent", BROWSER_UA)
            .header("Cookie", &cookie)
            .header("Accept-Encoding", "identity")
            .call()
        else {
            break;
        };
        let set = collect_set_cookies(&response);
        cookie = merge_cookies(&cookie, &set);
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .and_then(|location| current.join(location).ok())
            else {
                break;
            };
            current = location;
        } else {
            break;
        }
    }

    baidu_verify_cookie(&cookie)
}

fn baidu_verify_cookie(cookie: &str) -> Result<Account, Error> {
    let http = api::agent(Duration::from_secs(10));
    let mut merged = cookie.to_owned();
    let mut username = String::new();

    if let Ok(response) = http
        .get("https://pan.baidu.com/api/loginStatus?clienttype=0&app_id=250528&web=1")
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://pan.baidu.com/disk/main")
        .header("Cookie", &merged)
        .header("Accept-Encoding", "identity")
        .call()
    {
        let set = collect_set_cookies(&response);
        merged = merge_cookies(&merged, &set);
        if let Ok(body) = read_body(response) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) {
                if value.get("errno").and_then(serde_json::Value::as_i64) == Some(0) {
                    username = value
                        .pointer("/login_info/username")
                        .or_else(|| value.pointer("/login_info/display_name"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                }
            }
        }
    }

    let listing = baidu_list(&merged, "/", 1, false)?;
    if let Some(updated) = listing.updated_cookie {
        merged = updated;
    }
    if username.is_empty() {
        username = "百度网盘用户".to_owned();
    }
    Ok(Account {
        cookie: merged,
        username: api::display_text(&username, 32),
    })
}

fn baidu_list(
    cookie: &str,
    dir: &str,
    page: usize,
    video_only: bool,
) -> Result<Listing, Error> {
    let http = api::agent(Duration::from_secs(12));
    let page = page.max(1);
    let dir = if dir.is_empty() { "/" } else { dir };
    let mut url = Url::parse("https://pan.baidu.com/api/list").expect("valid url");
    url.query_pairs_mut()
        .append_pair("dir", dir)
        .append_pair("order", "name")
        .append_pair("desc", "0")
        .append_pair("web", "web")
        .append_pair("folder", "0")
        .append_pair("page", &page.to_string())
        .append_pair("num", "60")
        .append_pair("showempty", "0");
    let response = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://pan.baidu.com/disk/main")
        .header("Cookie", cookie)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let set = collect_set_cookies(&response);
    let updated_cookie = (!set.is_empty()).then(|| merge_cookies(cookie, &set));
    let body = read_body(response)?;
    parse_baidu_list(&body, video_only, updated_cookie)
}

fn baidu_search(cookie: &str, keyword: &str, video_only: bool) -> Result<Listing, Error> {
    let http = api::agent(Duration::from_secs(12));
    let mut url = Url::parse("https://pan.baidu.com/api/search").expect("valid url");
    url.query_pairs_mut()
        .append_pair("key", keyword)
        .append_pair("dir", "/")
        .append_pair("page", "1")
        .append_pair("num", "50")
        .append_pair("recursion", "1")
        .append_pair("web", "1");
    let response = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://pan.baidu.com/disk/main")
        .header("Cookie", cookie)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let set = collect_set_cookies(&response);
    let updated_cookie = (!set.is_empty()).then(|| merge_cookies(cookie, &set));
    let body = read_body(response)?;
    parse_baidu_list(&body, video_only, updated_cookie)
}

#[derive(Deserialize)]
struct BaiduListResp {
    #[serde(default)]
    errno: i64,
    #[serde(default)]
    list: Vec<BaiduEntry>,
}

#[derive(Deserialize)]
struct BaiduEntry {
    #[serde(default)]
    fs_id: serde_json::Value,
    #[serde(default)]
    path: String,
    #[serde(default)]
    server_filename: String,
    #[serde(default)]
    isdir: i64,
    #[serde(default)]
    category: i64,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    thumbs: Option<BaiduThumbs>,
}

#[derive(Deserialize)]
struct BaiduThumbs {
    #[serde(default)]
    url3: Option<String>,
    #[serde(default)]
    url2: Option<String>,
    #[serde(default)]
    url1: Option<String>,
    #[serde(default)]
    icon: Option<String>,
}

fn parse_baidu_list(
    body: &[u8],
    video_only: bool,
    updated_cookie: Option<String>,
) -> Result<Listing, Error> {
    let parsed: BaiduListResp = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)?;
    match parsed.errno {
        0 => {}
        -6 | 2 => return Err(Error::AuthExpired),
        31034 => return Err(Error::RateLimited),
        _ => return Err(Error::InvalidResponse),
    }
    let raw_count = parsed.list.len();
    let mut items = Vec::new();
    for entry in parsed.list {
        let is_dir = entry.isdir == 1;
        let is_video = !is_dir && (entry.category == 1 || is_video_name(&entry.server_filename));
        if video_only && !is_dir && !is_video {
            continue;
        }
        let id = match entry.fs_id {
            serde_json::Value::Number(number) => number.to_string(),
            serde_json::Value::String(text) => text,
            _ => entry.path.clone(),
        };
        let thumb = entry.thumbs.and_then(|thumbs| {
            [thumbs.url3, thumbs.url2, thumbs.url1, thumbs.icon]
                .into_iter()
                .flatten()
                .find(|url| api::http_url(url).is_some())
        });
        items.push(Item {
            provider: Provider::Baidu,
            id,
            path: entry.path,
            name: api::display_text(&entry.server_filename, 90),
            is_dir,
            is_video,
            size: entry.size,
            duration_sec: None,
            thumb,
        });
    }
    items.sort_by(|left, right| right.is_dir.cmp(&left.is_dir));
    Ok(Listing {
        items,
        has_more: raw_count >= 60,
        updated_cookie,
    })
}

fn baidu_stream(cookie: &str, item: &Item, quality: Quality) -> Result<Stream, Error> {
    let http = api::agent(Duration::from_secs(12));
    let headers = vec![
        ("Cookie".into(), cookie.to_owned()),
        ("User-Agent".into(), BROWSER_UA.into()),
        ("Referer".into(), "https://pan.baidu.com/disk/main".into()),
    ];

    if quality == Quality::Original {
        if let Ok(direct) = baidu_dlink(&http, cookie, &item.path) {
            return Ok(direct);
        }
    }

    let profiles: &[(&str, &str)] = match quality {
        Quality::Smooth480 => &[
            ("M3U8_AUTO_480", "480p 流畅"),
            ("M3U8_AUTO_360", "360p 流畅"),
            ("M3U8_AUTO_720", "720p 高清"),
        ],
        Quality::Hd720 => &[
            ("M3U8_AUTO_720", "720p 高清"),
            ("M3U8_AUTO_480", "480p 流畅"),
            ("M3U8_AUTO_1080", "1080p 超清"),
        ],
        Quality::Original => &[
            ("M3U8_AUTO_720", "720p 高清"),
            ("M3U8_AUTO_480", "480p 流畅"),
        ],
    };

    for &(kind, label) in profiles {
        let mut url = Url::parse("https://pan.baidu.com/api/streaming").expect("valid url");
        url.query_pairs_mut()
            .append_pair("path", &item.path)
            .append_pair("type", kind)
            .append_pair("app_id", "250528")
            .append_pair("clienttype", "0")
            .append_pair("vip", "2");
        let Ok(response) = http
            .get(url.as_str())
            .header("User-Agent", BROWSER_UA)
            .header("Referer", "https://pan.baidu.com/disk/main")
            .header("Cookie", cookie)
            .header("Accept-Encoding", "identity")
            .call()
        else {
            continue;
        };
        if response.status().is_success() {
            let mut probe = Vec::new();
            let _ = response
                .into_body()
                .into_reader()
                .take(128)
                .read_to_end(&mut probe);
            if probe.starts_with(b"#EXTM3U") {
                return Ok(Stream {
                    url,
                    headers,
                    quality_label: label.to_owned(),
                    updated_cookie: None,
                });
            }
        }
    }

    baidu_dlink(&http, cookie, &item.path).map_err(|_| Error::NotPlayable)
}

fn baidu_dlink(http: &ureq::Agent, cookie: &str, path: &str) -> Result<Stream, Error> {
    let target = serde_json::to_string(&[path]).map_err(|_| Error::InvalidResponse)?;
    let mut url = Url::parse("https://pan.baidu.com/api/filemetas").expect("valid url");
    url.query_pairs_mut()
        .append_pair("target", &target)
        .append_pair("dlink", "1")
        .append_pair("web", "5")
        .append_pair("origin", "dlna");
    let response = http
        .get(url.as_str())
        .header("User-Agent", BAIDU_DL_UA)
        .header("Referer", "https://pan.baidu.com/disk/main")
        .header("Cookie", cookie)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let body = read_body(response)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
    let dlink = value
        .pointer("/info/0/dlink")
        .and_then(serde_json::Value::as_str)
        .and_then(api::http_url)
        .ok_or(Error::NotPlayable)?;
    Ok(Stream {
        url: dlink,
        headers: vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BAIDU_DL_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/disk/main".into()),
        ],
        quality_label: "原画直连".to_owned(),
        updated_cookie: None,
    })
}

// ======================== QUARK DRIVE ========================

fn quark_qr_start() -> Result<QrStart, Error> {
    let http = api::agent(Duration::from_secs(10));
    let request_id = random_uuid()?;
    let mut url = Url::parse("https://uop.quark.cn/cas/ajax/getTokenForQrcodeLogin")
        .expect("valid url");
    url.query_pairs_mut()
        .append_pair("client_id", "532")
        .append_pair("v", "1.2")
        .append_pair("request_id", &request_id);
    let response = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let body = read_body(response)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
    if value.get("status").and_then(serde_json::Value::as_i64) != Some(2_000_000) {
        return Err(Error::InvalidResponse);
    }
    let token = value
        .pointer("/data/members/token")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or(Error::InvalidResponse)?
        .to_owned();
    let mut qr_url = Url::parse("https://su.quark.cn/4_eMHBJ").expect("valid url");
    qr_url
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("client_id", "532")
        .append_pair("ssb", "weblogin")
        .append_pair("uc_param_str", "")
        .append_pair(
            "uc_biz_str",
            "S:custom|OPT:SAREA@0|OPT:IMMERSIVE@1|OPT:BACK_BTN_STYLE@0",
        );
    let matrix = crate::qr::encode(qr_url.as_str()).ok_or(Error::InvalidResponse)?;
    let qr_png = matrix.to_png(240, 4).ok_or(Error::InvalidResponse)?;
    Ok(QrStart {
        token,
        initial_cookie: String::new(),
        qr_png,
    })
}

fn quark_qr_poll(token: &str) -> Result<QrStatus, Error> {
    let http = api::agent(Duration::from_secs(8));
    let request_id = random_uuid()?;
    let mut url = Url::parse("https://uop.quark.cn/cas/ajax/getServiceTicketByQrcodeToken")
        .expect("valid url");
    url.query_pairs_mut()
        .append_pair("client_id", "532")
        .append_pair("v", "1.2")
        .append_pair("token", token)
        .append_pair("request_id", &request_id);
    let response = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let body = read_body(response)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
    match value.get("status").and_then(serde_json::Value::as_i64) {
        Some(2_000_000) => {
            if let Some(ticket) = value
                .pointer("/data/members/service_ticket")
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())
            {
                Ok(QrStatus::Confirmed(ticket.to_owned()))
            } else {
                Ok(QrStatus::Waiting)
            }
        }
        Some(50_004_001) => Ok(QrStatus::Waiting),
        Some(50_004_002) => Ok(QrStatus::Expired),
        Some(50_004_004) => Ok(QrStatus::Canceled),
        _ => Ok(QrStatus::Waiting),
    }
}

fn quark_qr_finish(ticket: &str) -> Result<Account, Error> {
    let http = api::agent(Duration::from_secs(12));
    let mut url = Url::parse("https://pan.quark.cn/account/info").expect("valid url");
    url.query_pairs_mut()
        .append_pair("st", ticket)
        .append_pair("lw", "scan");
    let response = http
        .get(url.as_str())
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let mut cookie = merge_cookies("", &collect_set_cookies(&response));
    let body = read_body(response)?;
    let nickname = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/data/nickname")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();

    // Hit clouddrive config to obtain __puus if issued separately.
    if let Ok(cfg) = http
        .get("https://drive-pc.quark.cn/1/clouddrive/config?pr=ucpro&fr=pc&uc_param_str=")
        .header("User-Agent", QUARK_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Cookie", &cookie)
        .header("Accept-Encoding", "identity")
        .call()
    {
        cookie = merge_cookies(&cookie, &collect_set_cookies(&cfg));
    }

    let mut account = quark_verify_cookie(&cookie)?;
    if !nickname.trim().is_empty() {
        account.username = api::display_text(&nickname, 32);
    }
    Ok(account)
}

fn quark_verify_cookie(cookie: &str) -> Result<Account, Error> {
    let http = api::agent(Duration::from_secs(10));
    let mut merged = cookie.to_owned();
    let mut nickname = String::new();

    if let Ok(response) = http
        .get("https://pan.quark.cn/account/info?fr=pc&platform=pc")
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Cookie", &merged)
        .header("Accept-Encoding", "identity")
        .call()
    {
        merged = merge_cookies(&merged, &collect_set_cookies(&response));
        if let Ok(body) = read_body(response) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) {
                nickname = value
                    .pointer("/data/nickname")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
        }
    }

    let listing = quark_list(&merged, "0", 1, false)?;
    if let Some(updated) = listing.updated_cookie {
        merged = updated;
    }
    if nickname.trim().is_empty() {
        nickname = "夸克网盘用户".to_owned();
    }
    Ok(Account {
        cookie: merged,
        username: api::display_text(&nickname, 32),
    })
}

fn quark_list(
    cookie: &str,
    folder_id: &str,
    page: usize,
    video_only: bool,
) -> Result<Listing, Error> {
    let http = api::agent(Duration::from_secs(12));
    let folder_id = if folder_id.is_empty() { "0" } else { folder_id };
    let page = page.max(1);
    let mut url =
        Url::parse("https://drive-pc.quark.cn/1/clouddrive/file/sort").expect("valid url");
    url.query_pairs_mut()
        .append_pair("pr", "ucpro")
        .append_pair("fr", "pc")
        .append_pair("uc_param_str", "")
        .append_pair("pdir_fid", folder_id)
        .append_pair("_page", &page.to_string())
        .append_pair("_size", "60")
        .append_pair("_fetch_total", "1")
        .append_pair("fetch_all_file", "1")
        .append_pair("fetch_risk_file_name", "1")
        .append_pair("_sort", "file_type:asc,file_name:asc");
    let response = http
        .get(url.as_str())
        .header("User-Agent", QUARK_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Origin", "https://pan.quark.cn")
        .header("Cookie", cookie)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let status = response.status().as_u16();
    let set = collect_set_cookies(&response);
    let updated_cookie = (!set.is_empty()).then(|| merge_cookies(cookie, &set));
    if status == 401 || status == 403 {
        return Err(Error::AuthExpired);
    }
    let body = read_body(response)?;
    parse_quark_list(&body, page, video_only, updated_cookie)
}

fn quark_search(cookie: &str, keyword: &str, video_only: bool) -> Result<Listing, Error> {
    let http = api::agent(Duration::from_secs(12));
    let mut url =
        Url::parse("https://drive-pc.quark.cn/1/clouddrive/file/search").expect("valid url");
    url.query_pairs_mut()
        .append_pair("pr", "ucpro")
        .append_pair("fr", "pc")
        .append_pair("uc_param_str", "")
        .append_pair("q", keyword)
        .append_pair("_page", "1")
        .append_pair("_size", "50")
        .append_pair("_fetch_total", "1")
        .append_pair("_sort", "file_name:asc");
    let response = http
        .get(url.as_str())
        .header("User-Agent", QUARK_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Origin", "https://pan.quark.cn")
        .header("Cookie", cookie)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(map_ureq)?;
    let status = response.status().as_u16();
    let set = collect_set_cookies(&response);
    let updated_cookie = (!set.is_empty()).then(|| merge_cookies(cookie, &set));
    if status == 401 || status == 403 {
        return Err(Error::AuthExpired);
    }
    let body = read_body(response)?;
    parse_quark_list(&body, 1, video_only, updated_cookie)
}

#[derive(Deserialize)]
struct QuarkListResp {
    #[serde(default)]
    status: i64,
    #[serde(default)]
    code: i64,
    #[serde(default)]
    data: QuarkListData,
    #[serde(default)]
    metadata: QuarkMeta,
}

#[derive(Default, Deserialize)]
struct QuarkListData {
    #[serde(default)]
    list: Vec<QuarkFile>,
}

#[derive(Default, Deserialize)]
struct QuarkMeta {
    #[serde(rename = "_total", default)]
    total: usize,
}

#[derive(Deserialize)]
struct QuarkFile {
    fid: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    file: bool,
    #[serde(default)]
    dir: bool,
    #[serde(default)]
    category: i64,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    duration: Option<u64>,
    #[serde(default)]
    preview_url: Option<String>,
    #[serde(default)]
    big_raw_pic: Option<String>,
    #[serde(default)]
    thumbnail: Option<String>,
}

fn parse_quark_list(
    body: &[u8],
    page: usize,
    video_only: bool,
    updated_cookie: Option<String>,
) -> Result<Listing, Error> {
    let parsed: QuarkListResp =
        serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)?;
    if parsed.status == 401 || parsed.status == 403 || parsed.code == 31001 {
        return Err(Error::AuthExpired);
    }
    if parsed.status >= 400 || (parsed.code != 0 && parsed.status != 200) {
        return Err(Error::InvalidResponse);
    }
    let mut items = Vec::new();
    for entry in parsed.data.list {
        let is_dir = entry.dir || !entry.file;
        let clean_name = unescape_basic(&entry.file_name);
        let is_video = !is_dir && (entry.category == 1 || is_video_name(&clean_name));
        if video_only && !is_dir && !is_video {
            continue;
        }
        let thumb = [entry.preview_url, entry.big_raw_pic, entry.thumbnail]
            .into_iter()
            .flatten()
            .find(|url| api::http_url(url).is_some());
        items.push(Item {
            provider: Provider::Quark,
            id: entry.fid.clone(),
            path: entry.fid,
            name: api::display_text(&clean_name, 90),
            is_dir,
            is_video,
            size: entry.size,
            duration_sec: entry.duration.filter(|&seconds| seconds > 0),
            thumb,
        });
    }
    items.sort_by(|left, right| right.is_dir.cmp(&left.is_dir));
    let has_more = parsed.metadata.total > page * 60;
    Ok(Listing {
        items,
        has_more,
        updated_cookie,
    })
}

fn quark_stream(cookie: &str, item: &Item, quality: Quality) -> Result<Stream, Error> {
    let http = api::agent(Duration::from_secs(12));
    let mut active_cookie = cookie.to_owned();
    let mut cookie_changed = false;

    if quality == Quality::Original {
        if let Ok(stream) = quark_download_stream(&http, &active_cookie, &item.id) {
            return Ok(stream);
        }
    }

    let payload = serde_json::to_vec(&serde_json::json!({
        "fid": item.id,
        "resolutions": "low,normal,high,super,2k,4k",
        "supports": "fmp4,m3u8,fmp4_av"
    }))
    .map_err(|_| Error::InvalidResponse)?;

    let endpoints = [
        "https://drive-pc.quark.cn/1/clouddrive/file/v2/play?pr=ucpro&fr=pc&uc_param_str=",
        "https://drive.quark.cn/1/clouddrive/file/v2/play/project?pr=ucpro&fr=pc&uc_param_str=",
    ];
    let preference: &[&str] = match quality {
        Quality::Smooth480 => &["low", "normal", "high", "super"],
        Quality::Hd720 => &["high", "normal", "low", "super"],
        Quality::Original => &["super", "high", "normal", "low"],
    };

    for endpoint in endpoints {
        let Ok(response) = http
            .post(endpoint)
            .header("User-Agent", QUARK_UA)
            .header("Referer", "https://pan.quark.cn/")
            .header("Origin", "https://pan.quark.cn")
            .header("Cookie", &active_cookie)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/plain, */*")
            .header("Accept-Encoding", "identity")
            .send(payload.as_slice())
        else {
            continue;
        };
        let set = collect_set_cookies(&response);
        if !set.is_empty() {
            active_cookie = merge_cookies(&active_cookie, &set);
            cookie_changed = true;
        }
        if response.status().as_u16() == 401 || response.status().as_u16() == 403 {
            return Err(Error::AuthExpired);
        }
        let Ok(body) = read_body(response) else {
            continue;
        };
        if let Some((url, resolution)) = pick_quark_video(&body, preference) {
            let label = match resolution.as_str() {
                "low" => "360p 流畅",
                "normal" => "480p 流畅",
                "high" => "720p 高清",
                "super" => "1080p 超清",
                other => other,
            };
            return Ok(Stream {
                url,
                headers: vec![
                    ("Cookie".into(), active_cookie.clone()),
                    ("User-Agent".into(), QUARK_UA.into()),
                    ("Referer".into(), "https://pan.quark.cn/".into()),
                    ("Origin".into(), "https://pan.quark.cn".into()),
                ],
                quality_label: label.to_owned(),
                updated_cookie: cookie_changed.then_some(active_cookie),
            });
        }
    }

    quark_download_stream(&http, &active_cookie, &item.id)
}

fn quark_download_stream(
    http: &ureq::Agent,
    cookie: &str,
    fid: &str,
) -> Result<Stream, Error> {
    let payload = serde_json::to_vec(&serde_json::json!({ "fids": [fid] }))
        .map_err(|_| Error::InvalidResponse)?;
    let response = http
        .post("https://drive-pc.quark.cn/1/clouddrive/file/download?pr=ucpro&fr=pc&uc_param_str=")
        .header("User-Agent", QUARK_UA)
        .header("Referer", "https://pan.quark.cn/")
        .header("Origin", "https://pan.quark.cn")
        .header("Cookie", cookie)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Encoding", "identity")
        .send(payload.as_slice())
        .map_err(map_ureq)?;
    let set = collect_set_cookies(&response);
    let active_cookie = if set.is_empty() {
        cookie.to_owned()
    } else {
        merge_cookies(cookie, &set)
    };
    if response.status().as_u16() == 401 || response.status().as_u16() == 403 {
        return Err(Error::AuthExpired);
    }
    let body = read_body(response)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
    let download_url = value
        .pointer("/data/0/download_url")
        .and_then(serde_json::Value::as_str)
        .and_then(api::http_url)
        .ok_or(Error::NotPlayable)?;
    Ok(Stream {
        url: download_url,
        headers: vec![
            ("Cookie".into(), active_cookie.clone()),
            ("User-Agent".into(), QUARK_UA.into()),
            ("Referer".into(), "https://pan.quark.cn/".into()),
            ("Origin".into(), "https://pan.quark.cn".into()),
        ],
        quality_label: "原画直连".to_owned(),
        updated_cookie: (!set.is_empty()).then_some(active_cookie),
    })
}

fn pick_quark_video(body: &[u8], preference: &[&str]) -> Option<(Url, String)> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let list = value
        .pointer("/data/video_list")
        .and_then(serde_json::Value::as_array)?;
    let candidates: Vec<(String, Url)> = list
        .iter()
        .filter_map(|entry| {
            let resolution = entry
                .get("resolution")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("normal")
                .to_ascii_lowercase();
            let url = entry
                .pointer("/video_info/url")
                .and_then(serde_json::Value::as_str)
                .and_then(api::http_url)?;
            Some((resolution, url))
        })
        .collect();
    for &wanted in preference {
        if let Some((resolution, url)) = candidates.iter().find(|(res, _)| res == wanted) {
            return Some((url.clone(), resolution.clone()));
        }
    }
    candidates
        .into_iter()
        .next()
        .map(|(resolution, url)| (url, resolution))
}

// ======================== HELPERS ========================

pub fn normalize_cookie(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|character| !matches!(character, '\r' | '\n' | '\0'))
        .collect();
    merge_cookies(&cleaned, &[])
}

pub fn merge_cookies(existing: &str, set_cookies: &[String]) -> String {
    let mut map = BTreeMap::<String, String>::new();
    for part in existing.split(';') {
        if let Some((name, value)) = part.trim().split_once('=') {
            let name = name.trim();
            let value = value.trim();
            if !name.is_empty() && !value.is_empty() {
                map.insert(name.to_owned(), value.to_owned());
            }
        }
    }
    for header in set_cookies {
        if let Some(first) = header.split(';').next() {
            if let Some((name, value)) = first.trim().split_once('=') {
                let name = name.trim();
                let value = value.trim();
                if !name.is_empty()
                    && !value.is_empty()
                    && !value.eq_ignore_ascii_case("deleted")
                {
                    map.insert(name.to_owned(), value.to_owned());
                }
            }
        }
    }
    map.into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn collect_set_cookies(response: &ureq::http::Response<ureq::Body>) -> Vec<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|header| header.to_str().ok().map(str::to_owned))
        .collect()
}

fn extract_netdisk_stoken(text: &str) -> Option<String> {
    let marker = "netdisk#";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest
        .find(|ch: char| ch == '"' || ch == '\'' || ch == ',' || ch == '&' || ch.is_whitespace())
        .unwrap_or(rest.len());
    let token = &rest[..end];
    (!token.is_empty() && token.len() <= 512).then(|| token.to_owned())
}

fn strip_jsonp(text: &str) -> &str {
    if text.starts_with('{') {
        return text;
    }
    if let (Some(open), Some(close)) = (text.find('('), text.rfind(')')) {
        if open < close {
            return text[open + 1..close].trim();
        }
    }
    text
}

fn unescape_basic(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn read_body(response: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Network)?;
    if bytes.len() as u64 > BODY_LIMIT {
        return Err(Error::InvalidResponse);
    }
    Ok(bytes)
}

fn map_ureq(error: ureq::Error) -> Error {
    if matches!(error, ureq::Error::Timeout(_)) {
        Error::Timeout
    } else {
        Error::Network
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn random_uuid() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::InvalidResponse)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_cookies_and_parses_quark_video_priority() {
        let merged = merge_cookies(
            "__pus=old; __uid=123",
            &[
                "__puus=fresh_token; Path=/; HttpOnly".into(),
                "__pus=new_pus; Domain=.quark.cn".into(),
            ],
        );
        assert!(merged.contains("__pus=new_pus"));
        assert!(merged.contains("__puus=fresh_token"));
        assert!(merged.contains("__uid=123"));

        let body = br#"{
            "data": {
                "video_list": [
                    { "resolution": "high", "video_info": { "url": "https://cdn.quark.cn/720.m3u8" } },
                    { "resolution": "normal", "video_info": { "url": "https://cdn.quark.cn/480.m3u8" } }
                ]
            }
        }"#;
        let (url, res) = pick_quark_video(body, &["low", "normal", "high"]).unwrap();
        assert_eq!(res, "normal");
        assert!(url.as_str().ends_with("480.m3u8"));
        assert_eq!(
            extract_netdisk_stoken(r#"{"stokenList":["netdisk#abc123XYZ","tieba#zzz"]}"#).as_deref(),
            Some("abc123XYZ")
        );
    }
}
