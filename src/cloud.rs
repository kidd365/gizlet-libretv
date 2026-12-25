use crate::api;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const BODY_LIMIT: u64 = 4 * 1024 * 1024;
const MANIFEST_LIMIT: u64 = 6 * 1024 * 1024;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const QUARK_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
const BAIDU_PAN_UA: &str = "pan.baidu.com";
const BAIDU_NETDISK_UA: &str = "netdisk";
const BAIDU_P2SP_UA: &str = "netdisk;P2SP;3.0.0.8";
const BAIDU_SOFTXM_UA: &str = "softxm;netdisk";
const BAIDU_CRACK_CHANNEL: &str = "android_15_25010PN30C_bd-netdisk_1523a";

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
    Low360,
    #[default]
    Smooth480,
    Hd720,
    Full1080,
    Original,
}

impl Quality {
    pub const CHOICES: [Option<Self>; 6] = [
        None, Some(Self::Low360), Some(Self::Smooth480), Some(Self::Hd720),
        Some(Self::Full1080), Some(Self::Original),
    ];

    pub fn cycle(current: Option<Self>, step: i8) -> Option<Self> {
        let index = Self::CHOICES.iter().position(|value| *value == current).unwrap_or(0);
        Self::CHOICES[(index as isize + step as isize).rem_euclid(Self::CHOICES.len() as isize) as usize]
    }

    pub fn label(choice: Option<Self>, english: bool) -> &'static str {
        match choice {
            None => if english { "Auto" } else { "自动" },
            Some(Self::Low360) => "360p",
            Some(Self::Smooth480) => "480p",
            Some(Self::Hd720) => "720p",
            Some(Self::Full1080) => "1080p",
            Some(Self::Original) => if english { "Original" } else { "原画直连" },
        }
    }

    pub(crate) fn for_screen(width: i32, height: i32) -> Self {
        if width.min(height) >= 720 {
            Self::Hd720
        } else {
            Self::Smooth480
        }
    }

    pub(crate) fn allows_size(self, width: u32, height: u32) -> bool {
        let (short, long) = (width.min(height), width.max(height));
        match self {
            Self::Low360 => short <= 360 && long <= 720,
            Self::Smooth480 => short <= 480 && long <= 960,
            Self::Hd720 => short <= 720 && long <= 1280,
            Self::Full1080 => short <= 1080 && long <= 1920,
            Self::Original => true,
        }
    }

    fn baidu_profiles(self) -> &'static [(&'static str, &'static str, Quality)] {
        match self {
            Self::Low360 => &[("M3U8_AUTO_360", "360p 流畅", Self::Low360)],
            Self::Smooth480 => &[
                ("M3U8_AUTO_480", "480p 流畅", Self::Smooth480),
                ("M3U8_FLV_264_480", "480p 兼容", Self::Smooth480),
                ("M3U8_AUTO_360", "360p 流畅", Self::Low360),
            ],
            Self::Hd720 => &[
                ("M3U8_AUTO_720", "720p 高清", Self::Hd720),
                ("M3U8_AUTO_480", "480p 流畅", Self::Smooth480),
                ("M3U8_FLV_264_480", "480p 兼容", Self::Smooth480),
                ("M3U8_AUTO_360", "360p 流畅", Self::Low360),
            ],
            Self::Full1080 => &[("M3U8_AUTO_1080", "1080p 超清", Self::Full1080)],
            Self::Original => &[],
        }
    }

    fn quark_profiles(self) -> &'static [&'static str] {
        match self {
            Self::Low360 => &["low"],
            Self::Smooth480 => &["normal", "low"],
            Self::Hd720 => &["high", "normal", "low"],
            Self::Full1080 => &["super"],
            Self::Original => &[],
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
    pub manifest: Option<String>,
    pub quality: Quality,
    pub quality_label: String,
    pub updated_cookie: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    AuthExpired,
    Network,
    Timeout,
    RateLimited,
    Transcoding,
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
    const EXTS: [&str; 15] = [
        ".mp4", ".mkv", ".mov", ".avi", ".ts", ".m2ts", ".flv", ".webm", ".m3u8", ".rmvb",
        ".wmv", ".mpg", ".mpeg", ".m4v", ".3gp",
    ];
    let bytes = name.as_bytes();
    EXTS.iter().any(|ext| {
        let ext_bytes = ext.as_bytes();
        bytes.len() >= ext_bytes.len()
            && bytes[bytes.len() - ext_bytes.len()..].eq_ignore_ascii_case(ext_bytes)
    })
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
    preference: Option<Quality>,
    screen: Quality,
) -> Result<Stream, Error> {
    let quality = preference.unwrap_or(screen);
    match provider {
        Provider::Baidu => baidu_stream(cookie, item, quality, preference.is_some()),
        Provider::Quark => quark_stream(cookie, item, quality, preference.is_some()),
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

    let (cookie, _) =
        refresh_baidu_pan_cookies_from(&http, "https://pan.baidu.com/disk/main", &cookie);
    baidu_verify_cookie(&cookie)
}

fn cookie_has_nonempty(cookie: &str, target: &str) -> bool {
    cookie.split(';').any(|part| {
        let Some((name, value)) = part.trim().split_once('=') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case(target) && !value.trim().is_empty()
    })
}

fn baidu_needs_pan_cookie_refresh(cookie: &str) -> bool {
    cookie_has_nonempty(cookie, "BDUSS")
        && (!cookie_has_nonempty(cookie, "STOKEN") || !cookie_has_nonempty(cookie, "PANPSC"))
}

fn refresh_baidu_pan_cookies_from(
    http: &ureq::Agent,
    entry_url: &str,
    cookie: &str,
) -> (String, bool) {
    let Ok(mut current) = Url::parse(entry_url) else {
        return (cookie.to_owned(), false);
    };
    let mut merged = cookie.to_owned();
    for _ in 0..6 {
        let Ok(response) = http
            .get(current.as_str())
            .header("User-Agent", BROWSER_UA)
            .header("Cookie", &merged)
            .header("Accept-Encoding", "identity")
            .call()
        else {
            break;
        };
        let set = collect_set_cookies(&response);
        if !set.is_empty() {
            merged = merge_cookies(&merged, &set);
        }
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
    let changed = merged != cookie;
    (merged, changed)
}

fn baidu_verify_cookie(cookie: &str) -> Result<Account, Error> {
    let http = api::agent(Duration::from_secs(10));
    let mut merged = cookie.to_owned();
    if baidu_needs_pan_cookie_refresh(&merged) {
        let (refreshed, _) =
            refresh_baidu_pan_cookies_from(&http, "https://pan.baidu.com/disk/main", &merged);
        merged = refreshed;
    }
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

fn baidu_stream(cookie: &str, item: &Item, quality: Quality, manual: bool) -> Result<Stream, Error> {
    let http = api::agent(Duration::from_secs(14));
    let probe_http = api::agent(Duration::from_secs(5));
    let mut active_cookie = cookie.to_owned();
    let mut cookie_changed = false;
    if baidu_needs_pan_cookie_refresh(&active_cookie) {
        let (refreshed, refreshed_changed) = refresh_baidu_pan_cookies_from(
            &http,
            "https://pan.baidu.com/disk/main",
            &active_cookie,
        );
        if refreshed_changed {
            active_cookie = refreshed;
            cookie_changed = true;
        }
    }
    let mut last_error: Option<Error> = None;
    let item_path = normalize_baidu_path(&item.path);

    if quality == Quality::Original {
        return baidu_dlink(
            &http,
            &probe_http,
            &mut active_cookie,
            &mut cookie_changed,
            &item_path,
            &item.id,
        );
    }

    let mut waited_for_ad = false;
    let mut waited_for_transcode = false;
    let primary_variants: &[(Option<&str>, &str)] = &[
        (Some("2"), "1"),
        (Some("2"), "0"),
        (Some("1"), "1"),
        (Some("0"), "1"),
        (None, "1"),
    ];
    let fallback_variants: &[(Option<&str>, &str)] = &[
        (Some("2"), "1"),
        (Some("0"), "1"),
        (None, "1"),
    ];
    for (profile_idx, &(kind, label, limit)) in quality.baidu_profiles().iter().enumerate() {
        if manual && limit != quality {
            continue;
        }
        let variants = if profile_idx == 0 {
            primary_variants
        } else {
            fallback_variants
        };
        let mut candidate_urls: Vec<Url> = variants
            .iter()
            .map(|&(vip, isplayer)| {
                build_baidu_streaming_url_with_player(
                    "https://pan.baidu.com/api/streaming",
                    &item_path,
                    kind,
                    vip,
                    isplayer,
                    None,
                )
            })
            .collect();
        candidate_urls.push(build_baidu_pcs_streaming_url(&item_path, kind));

        match resolve_baidu_profile_candidates(
            &http,
            &probe_http,
            candidate_urls,
            &mut active_cookie,
            &mut cookie_changed,
            (label, limit),
            Duration::from_millis(2500),
            &mut waited_for_transcode,
            &mut waited_for_ad,
            &mut last_error,
        ) {
            ProfileAttempt::Stream(stream) => return Ok(stream),
            ProfileAttempt::AuthExpired => return Err(Error::AuthExpired),
            ProfileAttempt::RateLimited => return Err(Error::RateLimited),
            ProfileAttempt::Continue => {}
        }
    }

    Err(last_error.unwrap_or(Error::NotPlayable))
}

enum ProfileAttempt {
    Stream(Stream),
    AuthExpired,
    RateLimited,
    Continue,
}

#[allow(clippy::too_many_arguments)]
fn resolve_baidu_profile_candidates(
    http: &ureq::Agent,
    probe_http: &ureq::Agent,
    candidate_urls: Vec<Url>,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
    profile: (&str, Quality),
    transcode_wait: Duration,
    waited_for_transcode: &mut bool,
    waited_for_ad: &mut bool,
    last_error: &mut Option<Error>,
) -> ProfileAttempt {
    let mut pending_ad: Option<(Url, String, u64)> = None;
    let mut pending_transcode: Vec<Url> = Vec::new();

    for base_url in candidate_urls {
        match resolve_baidu_streaming_url(http, &base_url, active_cookie, cookie_changed, false) {
            Ok((final_url, manifest)) => {
                if let Some(stream) = finalize_baidu_hls_stream(
                    http,
                    probe_http,
                    &final_url,
                    manifest,
                    active_cookie,
                    cookie_changed,
                    profile,
                ) {
                    return ProfileAttempt::Stream(stream);
                }
                *last_error = Some(prioritize_error(*last_error, Error::NotPlayable));
            }
            Err(BaiduResolveErr::AuthExpired) => return ProfileAttempt::AuthExpired,
            Err(BaiduResolveErr::RateLimited) => {
                *last_error = Some(prioritize_error(*last_error, Error::RateLimited));
                return ProfileAttempt::RateLimited;
            }
            Err(BaiduResolveErr::Transcoding) => {
                *last_error = Some(prioritize_error(*last_error, Error::Transcoding));
                let same_host = pending_transcode
                    .iter()
                    .any(|existing| existing.host_str() == base_url.host_str());
                if !same_host {
                    pending_transcode.push(base_url);
                }
            }
            Err(BaiduResolveErr::AdWaitNeeded { token, wait_secs }) => {
                if pending_ad.is_none() {
                    pending_ad = Some((base_url, token, wait_secs));
                }
            }
            Err(BaiduResolveErr::AdGateExhausted) => {}
            Err(BaiduResolveErr::Transport(err)) => {
                *last_error = Some(prioritize_error(*last_error, err));
            }
            Err(BaiduResolveErr::RetryOther) => {}
        }
    }

    if !*waited_for_transcode && !pending_transcode.is_empty() {
        *waited_for_transcode = true;
        trace_cloud(format_args!(
            "baidu-transcode waiting={}ms urls={}",
            transcode_wait.as_millis(),
            pending_transcode.len()
        ));
        if !transcode_wait.is_zero() {
            std::thread::sleep(transcode_wait);
        }
        for retry_url in pending_transcode {
            match resolve_baidu_streaming_url(
                http,
                &retry_url,
                active_cookie,
                cookie_changed,
                false,
            ) {
                Ok((final_url, manifest)) => {
                    if let Some(stream) = finalize_baidu_hls_stream(
                        http,
                        probe_http,
                        &final_url,
                        manifest,
                        active_cookie,
                        cookie_changed,
                        profile,
                    ) {
                        return ProfileAttempt::Stream(stream);
                    }
                    *last_error = Some(prioritize_error(*last_error, Error::NotPlayable));
                }
                Err(BaiduResolveErr::AuthExpired) => return ProfileAttempt::AuthExpired,
                Err(BaiduResolveErr::RateLimited) => {
                    *last_error = Some(prioritize_error(*last_error, Error::RateLimited));
                    return ProfileAttempt::RateLimited;
                }
                Err(BaiduResolveErr::Transcoding) => {
                    *last_error = Some(prioritize_error(*last_error, Error::Transcoding));
                }
                Err(BaiduResolveErr::AdWaitNeeded { token, wait_secs }) => {
                    if pending_ad.is_none() {
                        pending_ad = Some((retry_url, token, wait_secs));
                    }
                }
                Err(BaiduResolveErr::Transport(err)) => {
                    *last_error = Some(prioritize_error(*last_error, err));
                }
                Err(_) => {}
            }
        }
    }

    if !*waited_for_ad {
        if let Some((ad_base, token, wait_secs)) = pending_ad {
            *waited_for_ad = true;
            match finish_baidu_ad_wait(
                http,
                &ad_base,
                &token,
                wait_secs,
                active_cookie,
                cookie_changed,
            ) {
                Ok((final_url, manifest)) => {
                    if let Some(stream) = finalize_baidu_hls_stream(
                        http,
                        probe_http,
                        &final_url,
                        manifest,
                        active_cookie,
                        cookie_changed,
                        profile,
                    ) {
                        return ProfileAttempt::Stream(stream);
                    }
                    *last_error = Some(prioritize_error(*last_error, Error::NotPlayable));
                }
                Err(BaiduResolveErr::AuthExpired) => return ProfileAttempt::AuthExpired,
                Err(BaiduResolveErr::RateLimited) => {
                    *last_error = Some(prioritize_error(*last_error, Error::RateLimited));
                    return ProfileAttempt::RateLimited;
                }
                Err(BaiduResolveErr::Transcoding) => {
                    *last_error = Some(prioritize_error(*last_error, Error::Transcoding));
                }
                Err(BaiduResolveErr::Transport(err)) => {
                    *last_error = Some(prioritize_error(*last_error, err));
                }
                Err(_) => {
                    *last_error = Some(prioritize_error(*last_error, Error::NotPlayable));
                }
            }
        }
    }

    ProfileAttempt::Continue
}

fn normalize_baidu_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        "/".to_owned()
    } else if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    }
}

fn baidu_segment_header_candidates(cookie: &str, prefer_cookie: bool) -> Vec<Vec<(String, String)>> {
    let with_cookie = vec![
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BROWSER_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/".into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BROWSER_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/disk/main".into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BROWSER_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/play/video".into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BAIDU_PAN_UA.into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BAIDU_NETDISK_UA.into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BAIDU_P2SP_UA.into()),
        ],
        vec![
            ("Cookie".into(), cookie.to_owned()),
            ("User-Agent".into(), BAIDU_SOFTXM_UA.into()),
        ],
    ];
    let without_cookie = vec![
        vec![
            ("User-Agent".into(), BROWSER_UA.into()),
            ("Referer".into(), "https://pan.baidu.com/".into()),
        ],
        vec![("User-Agent".into(), BAIDU_PAN_UA.into())],
        vec![("User-Agent".into(), BAIDU_NETDISK_UA.into())],
        vec![("User-Agent".into(), BROWSER_UA.into())],
    ];
    let mut ordered = Vec::with_capacity(with_cookie.len() + without_cookie.len());
    if prefer_cookie {
        ordered.extend(with_cookie);
        ordered.extend(without_cookie);
    } else {
        let mut no_cookie_iter = without_cookie.into_iter();
        if let Some(first) = no_cookie_iter.next() {
            ordered.push(first);
        }
        ordered.extend(with_cookie);
        ordered.extend(no_cookie_iter);
    }
    ordered
}

#[cfg(test)]
fn build_baidu_streaming_url(
    endpoint: &str,
    path: &str,
    kind: &str,
    vip: Option<&str>,
    ad_token: Option<&str>,
) -> Url {
    build_baidu_streaming_url_with_player(endpoint, path, kind, vip, "1", ad_token)
}

fn build_baidu_streaming_url_with_player(
    endpoint: &str,
    path: &str,
    kind: &str,
    vip: Option<&str>,
    isplayer: &str,
    ad_token: Option<&str>,
) -> Url {
    let mut url = Url::parse(endpoint).expect("valid url");
    {
        let mut pairs = url.query_pairs_mut();
        pairs
            .append_pair("path", path)
            .append_pair("type", kind)
            .append_pair("app_id", "250528")
            .append_pair("clienttype", "0")
            .append_pair("isplayer", isplayer)
            .append_pair("check_blue", "1");
        if let Some(vip) = vip {
            pairs.append_pair("vip", vip);
        }
        if let Some(token) = ad_token {
            pairs.append_pair("adToken", token);
        }
    }
    url
}

fn build_baidu_pcs_streaming_url(path: &str, kind: &str) -> Url {
    let mut url = Url::parse("https://pcs.baidu.com/rest/2.0/pcs/file").expect("valid url");
    url.query_pairs_mut()
        .append_pair("method", "streaming")
        .append_pair("path", path)
        .append_pair("type", kind)
        .append_pair("app_id", "250528");
    url
}

#[derive(Debug, PartialEq, Eq)]
enum HlsManifestKind {
    Master {
        variants: Vec<Url>,
    },
    Media {
        first_segment: Url,
        key_uri: Option<Url>,
        segment_count: usize,
    },
    Empty,
}

fn inspect_hls_manifest(base: &Url, text: &str) -> HlsManifestKind {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if !trimmed.starts_with("#EXTM3U") {
        return HlsManifestKind::Empty;
    }
    let mut is_master = false;
    let mut expect_variant_uri = false;
    let mut variants = Vec::new();
    let mut first_segment: Option<Url> = None;
    let mut key_uri: Option<Url> = None;
    let mut segment_count = 0usize;

    for line in trimmed.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-STREAM-INF") {
            is_master = true;
            expect_variant_uri = true;
            continue;
        }
        if line.starts_with("#EXT-X-KEY") && key_uri.is_none() {
            if let Some(after) = line.split_once("URI=\"").map(|(_, after)| after) {
                if let Some((raw, _)) = after.split_once('"') {
                    if let Some(resolved) =
                        base.join(raw.trim()).ok().and_then(|u| api::http_url(u.as_str()))
                    {
                        key_uri = Some(resolved);
                    }
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if expect_variant_uri {
            let resolved = base
                .join(line)
                .ok()
                .and_then(|u| api::http_url(u.as_str()));
            expect_variant_uri = false;
            if let Some(resolved) = resolved {
                variants.push(resolved);
            }
        } else if !is_master && first_segment.is_some() {
            segment_count += 1;
        } else {
            let Some(resolved) = base
                .join(line)
                .ok()
                .and_then(|u| api::http_url(u.as_str()))
            else {
                continue;
            };
            if first_segment.is_none() {
                first_segment = Some(resolved);
            }
            segment_count += 1;
        }
    }

    if is_master {
        if variants.is_empty() {
            HlsManifestKind::Empty
        } else {
            HlsManifestKind::Master { variants }
        }
    } else if let Some(first_segment) = first_segment {
        HlsManifestKind::Media {
            first_segment,
            key_uri,
            segment_count,
        }
    } else {
        HlsManifestKind::Empty
    }
}

fn manifest_has_entries(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .any(|line| !line.is_empty() && !line.starts_with('#'))
}

#[derive(Debug, PartialEq, Eq)]
enum BaiduStreamReply {
    Manifest(String),
    AdGate { token: String, wait_secs: u64 },
    AuthExpired,
    RateLimited,
    Transcoding,
    OtherError(i64),
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
enum BaiduResolveErr {
    AuthExpired,
    RateLimited,
    Transcoding,
    AdWaitNeeded { token: String, wait_secs: u64 },
    AdGateExhausted,
    Transport(Error),
    RetryOther,
}

fn parse_baidu_streaming_body(body: &[u8]) -> BaiduStreamReply {
    let stripped = strip_bom_and_ws(body);
    if stripped.starts_with(b"#EXTM3U") {
        let text = String::from_utf8_lossy(stripped).into_owned();
        if !manifest_has_entries(&text) {
            trace_cloud(format_args!("baidu-streaming empty-manifest"));
            return BaiduStreamReply::Invalid;
        }
        return BaiduStreamReply::Manifest(text);
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(stripped) else {
        return BaiduStreamReply::Invalid;
    };
    let Some(errno) = value
        .get("errno")
        .or_else(|| value.get("error_code"))
        .and_then(serde_json::Value::as_i64)
    else {
        return BaiduStreamReply::Invalid;
    };
    match errno {
        133 => {
            let token = value
                .get("adToken")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|token| !token.is_empty());
            if let Some(token) = token {
                let wait_secs = value
                    .get("ltime")
                    .or_else(|| value.get("adTime"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(10)
                    .clamp(1, 16);
                BaiduStreamReply::AdGate {
                    token: token.to_owned(),
                    wait_secs,
                }
            } else {
                BaiduStreamReply::OtherError(133)
            }
        }
        -6 | 111 => BaiduStreamReply::AuthExpired,
        31034 => BaiduStreamReply::RateLimited,
        31341 => BaiduStreamReply::Transcoding,
        other => BaiduStreamReply::OtherError(other),
    }
}

fn resolve_baidu_streaming_url(
    http: &ureq::Agent,
    base_url: &Url,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
    allow_wait: bool,
) -> Result<(Url, String), BaiduResolveErr> {
    let (resolved_url, reply) =
        fetch_baidu_streaming_once(http, base_url, active_cookie, cookie_changed)?;
    match reply {
        BaiduStreamReply::Manifest(manifest) => Ok((resolved_url, manifest)),
        BaiduStreamReply::AuthExpired => Err(BaiduResolveErr::AuthExpired),
        BaiduStreamReply::RateLimited => Err(BaiduResolveErr::RateLimited),
        BaiduStreamReply::Transcoding => Err(BaiduResolveErr::Transcoding),
        BaiduStreamReply::AdGate { token, wait_secs } => {
            let mut with_token = base_url.clone();
            with_token.query_pairs_mut().append_pair("adToken", &token);
            match fetch_baidu_streaming_once(http, &with_token, active_cookie, cookie_changed)? {
                (token_url, BaiduStreamReply::Manifest(manifest)) => Ok((token_url, manifest)),
                (_, BaiduStreamReply::AuthExpired) => Err(BaiduResolveErr::AuthExpired),
                (_, BaiduStreamReply::RateLimited) => Err(BaiduResolveErr::RateLimited),
                (_, BaiduStreamReply::Transcoding) => Err(BaiduResolveErr::Transcoding),
                (_, next_reply) => {
                    let (retry_token, retry_wait) = match next_reply {
                        BaiduStreamReply::AdGate {
                            token: next_token,
                            wait_secs: next_wait,
                        } => (next_token, next_wait),
                        _ => (token, wait_secs),
                    };
                    if !allow_wait {
                        return Err(BaiduResolveErr::AdWaitNeeded {
                            token: retry_token,
                            wait_secs: retry_wait,
                        });
                    }
                    finish_baidu_ad_wait(
                        http,
                        base_url,
                        &retry_token,
                        retry_wait,
                        active_cookie,
                        cookie_changed,
                    )
                }
            }
        }
        BaiduStreamReply::OtherError(code) => {
            trace_cloud(format_args!("baidu-streaming errno={code}"));
            Err(BaiduResolveErr::RetryOther)
        }
        BaiduStreamReply::Invalid => Err(BaiduResolveErr::RetryOther),
    }
}

fn finish_baidu_ad_wait(
    http: &ureq::Agent,
    base_url: &Url,
    retry_token: &str,
    retry_wait: u64,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
) -> Result<(Url, String), BaiduResolveErr> {
    let wait_secs = retry_wait.clamp(1, 16);
    trace_cloud(format_args!("baidu-adgate waiting={wait_secs}s"));
    std::thread::sleep(Duration::from_secs(wait_secs));
    let mut delayed_url = base_url.clone();
    delayed_url
        .query_pairs_mut()
        .append_pair("adToken", retry_token);
    match fetch_baidu_streaming_once(http, &delayed_url, active_cookie, cookie_changed)? {
        (final_url, BaiduStreamReply::Manifest(manifest)) => Ok((final_url, manifest)),
        (_, BaiduStreamReply::AuthExpired) => Err(BaiduResolveErr::AuthExpired),
        (_, BaiduStreamReply::RateLimited) => Err(BaiduResolveErr::RateLimited),
        (_, BaiduStreamReply::Transcoding) => Err(BaiduResolveErr::Transcoding),
        _ => Err(BaiduResolveErr::AdGateExhausted),
    }
}

fn fetch_baidu_streaming_once(
    http: &ureq::Agent,
    url: &Url,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
) -> Result<(Url, BaiduStreamReply), BaiduResolveErr> {
    let mut current = url.clone();
    for _ in 0..6 {
        let mut call = http
            .get(current.as_str())
            .header("User-Agent", BROWSER_UA)
            .header("Referer", "https://pan.baidu.com/disk/main")
            .header("Accept-Encoding", "identity");
        if crate::relay::cookie_allowed_for(url, &current) {
            call = call.header("Cookie", active_cookie.as_str());
        }
        let response = call
            .call()
            .map_err(|err| BaiduResolveErr::Transport(map_ureq(err)))?;
        let set = collect_set_cookies(&response);
        if !set.is_empty() {
            *active_cookie = merge_cookies(active_cookie, &set);
            *cookie_changed = true;
        }
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(next) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .and_then(|loc| current.join(loc).ok())
                .and_then(|next| api::http_url(next.as_str()))
            else {
                return Ok((current, BaiduStreamReply::Invalid));
            };
            current = next;
            continue;
        }
        if status == 401 {
            return Ok((current, BaiduStreamReply::AuthExpired));
        }
        let body =
            read_body_limit(response, MANIFEST_LIMIT).map_err(BaiduResolveErr::Transport)?;
        if !(200..=299).contains(&status) {
            trace_cloud(format_args!("baidu-streaming http={status}"));
            let parsed = parse_baidu_streaming_body(&body);
            return match parsed {
                BaiduStreamReply::AuthExpired
                | BaiduStreamReply::RateLimited
                | BaiduStreamReply::Transcoding
                | BaiduStreamReply::AdGate { .. }
                | BaiduStreamReply::OtherError(_) => Ok((current, parsed)),
                _ => Ok((current, BaiduStreamReply::Invalid)),
            };
        }
        return Ok((current, parse_baidu_streaming_body(&body)));
    }
    Ok((current, BaiduStreamReply::Invalid))
}

fn finalize_baidu_hls_stream(
    http: &ureq::Agent,
    probe_http: &ureq::Agent,
    manifest_url: &Url,
    manifest: String,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
    (label, quality): (&str, Quality),
) -> Option<Stream> {
    let manifest = crate::relay::cloud_hls_variant(&manifest, quality)
        .ok()?
        .unwrap_or(manifest);
    let (media_url, media_manifest, first_segment, key_uri) =
        match inspect_hls_manifest(manifest_url, &manifest) {
            HlsManifestKind::Empty => return None,
            HlsManifestKind::Media {
                first_segment,
                key_uri,
                segment_count,
            } => {
                trace_cloud(format_args!(
                    "baidu-hls-media segments={segment_count} host={}",
                    first_segment.host_str().unwrap_or("unknown")
                ));
                (manifest_url.clone(), manifest, first_segment, key_uri)
            }
            HlsManifestKind::Master { variants } => {
                let mut resolved_media = None;
                for variant in variants.into_iter().take(3) {
                    let Ok((var_url, BaiduStreamReply::Manifest(var_manifest))) =
                        fetch_baidu_streaming_once(http, &variant, active_cookie, cookie_changed)
                    else {
                        continue;
                    };
                    if let HlsManifestKind::Media {
                        first_segment,
                        key_uri,
                        segment_count,
                    } = inspect_hls_manifest(&var_url, &var_manifest)
                    {
                        trace_cloud(format_args!(
                            "baidu-hls-variant segments={segment_count} host={}",
                            first_segment.host_str().unwrap_or("unknown")
                        ));
                        resolved_media = Some((var_url, var_manifest, first_segment, key_uri));
                        break;
                    }
                }
                resolved_media?
            }
        };

    if !crate::relay::can_rewrite_manifest(&media_url, &media_manifest) {
        trace_cloud(format_args!("baidu-hls rewrite-rejected"));
        return None;
    }

    let has_endlist = media_manifest
        .trim_start_matches('\u{feff}')
        .lines()
        .any(|line| line.trim() == "#EXT-X-ENDLIST");
    for headers in baidu_segment_header_candidates(active_cookie, !has_endlist) {
        match probe_baidu_stream_url(probe_http, &first_segment, &headers, false) {
            ProbeResult::Hit(hit) if !hit.is_manifest => {}
            ProbeResult::TransportError => break,
            _ => continue,
        }
        if let Some(key) = key_uri.as_ref() {
            match probe_baidu_stream_url(probe_http, key, &headers, false) {
                ProbeResult::Hit(hit) if !hit.is_manifest => {}
                ProbeResult::TransportError => break,
                _ => continue,
            }
        }
        trace_cloud(format_args!(
            "baidu-hls-probe-ok host={} ua={}",
            first_segment.host_str().unwrap_or("unknown"),
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("-")
        ));
        return Some(Stream {
            url: media_url,
            headers,
            manifest: Some(media_manifest),
            quality,
            quality_label: label.to_owned(),
            updated_cookie: (*cookie_changed).then(|| active_cookie.clone()),
        });
    }

    trace_cloud(format_args!(
        "baidu-hls-probe-failed host={}",
        first_segment.host_str().unwrap_or("unknown")
    ));
    None
}

fn baidu_dlink(
    http: &ureq::Agent,
    probe_http: &ureq::Agent,
    active_cookie: &mut String,
    cookie_changed: &mut bool,
    path: &str,
    fs_id: &str,
) -> Result<Stream, Error> {
    let mut last_error: Option<Error> = None;
    let numeric_fs_id = (!fs_id.is_empty() && fs_id.bytes().all(|b| b.is_ascii_digit()))
        .then_some(fs_id);

    let mut media_url = Url::parse("https://pan.baidu.com/api/mediainfo").expect("valid url");
    {
        let mut pairs = media_url.query_pairs_mut();
        pairs
            .append_pair("type", "VideoURL")
            .append_pair("path", path)
            .append_pair("devuid", "0%1")
            .append_pair("clienttype", "1")
            .append_pair("channel", BAIDU_CRACK_CHANNEL)
            .append_pair("nom3u8", "1")
            .append_pair("dlink", "1")
            .append_pair("media", "1")
            .append_pair("origin", "dlna");
        if let Some(id) = numeric_fs_id {
            pairs.append_pair("fs_id", id);
        }
    }
    for media_ua in [BAIDU_NETDISK_UA, BROWSER_UA] {
        match http
            .get(media_url.as_str())
            .header("User-Agent", media_ua)
            .header("Referer", "https://pan.baidu.com/disk/main")
            .header("Cookie", active_cookie.as_str())
            .header("Accept-Encoding", "identity")
            .call()
        {
            Ok(response) => {
                let set = collect_set_cookies(&response);
                if !set.is_empty() {
                    *active_cookie = merge_cookies(active_cookie, &set);
                    *cookie_changed = true;
                }
                if let Ok(body) = read_body(response) {
                    match parse_baidu_mediainfo(&body) {
                        Ok(candidates) => {
                            if let Some(stream) = try_baidu_candidates(
                                probe_http,
                                &candidates,
                                active_cookie,
                                cookie_changed,
                            ) {
                                return Ok(stream);
                            }
                        }
                        Err(Error::AuthExpired) => return Err(Error::AuthExpired),
                        Err(err) => last_error = Some(prioritize_error(last_error, err)),
                    }
                }
            }
            Err(err) => last_error = Some(prioritize_error(last_error, map_ureq(err))),
        }
    }

    let mut locate_url =
        Url::parse("https://d.pcs.baidu.com/rest/2.0/pcs/file").expect("valid url");
    locate_url
        .query_pairs_mut()
        .append_pair("method", "locatedownload")
        .append_pair("app_id", "250528")
        .append_pair("ver", "4.0")
        .append_pair("path", path);
    for locate_ua in [
        BAIDU_NETDISK_UA,
        BAIDU_PAN_UA,
        BAIDU_SOFTXM_UA,
        BAIDU_P2SP_UA,
    ] {
        match http
            .get(locate_url.as_str())
            .header("User-Agent", locate_ua)
            .header("Cookie", active_cookie.as_str())
            .header("Accept-Encoding", "identity")
            .call()
        {
            Ok(response) => {
                let set = collect_set_cookies(&response);
                if !set.is_empty() {
                    *active_cookie = merge_cookies(active_cookie, &set);
                    *cookie_changed = true;
                }
                if let Ok(body) = read_body(response) {
                    match parse_baidu_locatedownload(&body) {
                        Ok(candidates) => {
                            if let Some(stream) = try_baidu_candidates(
                                probe_http,
                                &candidates,
                                active_cookie,
                                cookie_changed,
                            ) {
                                return Ok(stream);
                            }
                        }
                        Err(Error::AuthExpired) => return Err(Error::AuthExpired),
                        Err(err) => last_error = Some(prioritize_error(last_error, err)),
                    }
                }
            }
            Err(err) => last_error = Some(prioritize_error(last_error, map_ureq(err))),
        }
    }

    let target = serde_json::to_string(&[path]).map_err(|_| Error::InvalidResponse)?;
    let mut meta_urls = Vec::new();
    {
        let mut meta_dlna = Url::parse("https://pan.baidu.com/api/filemetas").expect("valid url");
        meta_dlna
            .query_pairs_mut()
            .append_pair("target", &target)
            .append_pair("dlink", "1")
            .append_pair("web", "5")
            .append_pair("origin", "dlna");
        meta_urls.push(meta_dlna);
    }
    {
        let mut meta_web = Url::parse("https://pan.baidu.com/api/filemetas").expect("valid url");
        meta_web
            .query_pairs_mut()
            .append_pair("target", &target)
            .append_pair("dlink", "1")
            .append_pair("web", "1");
        meta_urls.push(meta_web);
    }
    if let Some(id) = numeric_fs_id {
        let mut xpan = Url::parse("https://pan.baidu.com/rest/2.0/xpan/multimedia")
            .expect("valid url");
        xpan.query_pairs_mut()
            .append_pair("method", "filemetas")
            .append_pair("fsids", &format!("[{id}]"))
            .append_pair("dlink", "1");
        meta_urls.push(xpan);
    }
    for meta_url in meta_urls {
        match http
            .get(meta_url.as_str())
            .header("User-Agent", BROWSER_UA)
            .header("Referer", "https://pan.baidu.com/disk/main")
            .header("Cookie", active_cookie.as_str())
            .header("Accept-Encoding", "identity")
            .call()
        {
            Ok(response) => {
                let set = collect_set_cookies(&response);
                if !set.is_empty() {
                    *active_cookie = merge_cookies(active_cookie, &set);
                    *cookie_changed = true;
                }
                match read_body(response).and_then(|body| parse_baidu_filemetas(&body)) {
                    Ok(candidates) => {
                        if let Some(stream) = try_baidu_candidates(
                            probe_http,
                            &candidates,
                            active_cookie,
                            cookie_changed,
                        ) {
                            return Ok(stream);
                        }
                    }
                    Err(Error::AuthExpired) => return Err(Error::AuthExpired),
                    Err(err) => last_error = Some(prioritize_error(last_error, err)),
                }
            }
            Err(err) => last_error = Some(prioritize_error(last_error, map_ureq(err))),
        }
    }

    Err(last_error.unwrap_or(Error::NotPlayable))
}

fn parse_baidu_locatedownload(body: &[u8]) -> Result<Vec<Url>, Error> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)?;
    if let Some(code) = value
        .get("error_code")
        .or_else(|| value.get("errno"))
        .and_then(serde_json::Value::as_i64)
        .filter(|&code| code != 0)
    {
        trace_cloud(format_args!("baidu-locatedownload code={code}"));
        return Err(map_baidu_errno(code));
    }
    let mut urls = Vec::new();
    if let Some(items) = value.get("urls").and_then(serde_json::Value::as_array) {
        for entry in items {
            if let Some(url) = entry
                .get("url")
                .and_then(serde_json::Value::as_str)
                .and_then(api::http_url)
            {
                urls.push(url);
            }
        }
    }
    if urls.is_empty() {
        if let (Some(servers), Some(path)) = (
            value.get("server").and_then(serde_json::Value::as_array),
            value.get("path").and_then(serde_json::Value::as_str),
        ) {
            for server in servers {
                if let Some(host) = server.as_str() {
                    let raw = if host.starts_with("http://") || host.starts_with("https://") {
                        format!("{host}{path}")
                    } else {
                        format!("https://{host}{path}")
                    };
                    if let Some(url) = api::http_url(&raw) {
                        urls.push(url);
                    }
                }
            }
        }
    }
    if urls.is_empty() {
        Err(Error::NotPlayable)
    } else {
        Ok(urls)
    }
}

fn parse_baidu_mediainfo(body: &[u8]) -> Result<Vec<Url>, Error> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)?;
    if let Some(code) = value
        .get("errno")
        .or_else(|| value.get("error_code"))
        .and_then(serde_json::Value::as_i64)
        .filter(|&code| code != 0)
    {
        trace_cloud(format_args!("baidu-mediainfo code={code}"));
        return Err(map_baidu_errno(code));
    }
    let mut urls = Vec::new();
    for ptr in ["/info/dlink", "/dlink"] {
        if let Some(url) = value
            .pointer(ptr)
            .and_then(serde_json::Value::as_str)
            .and_then(api::http_url)
        {
            urls.push(url);
        }
    }
    if urls.is_empty() {
        Err(Error::NotPlayable)
    } else {
        Ok(urls)
    }
}

fn parse_baidu_filemetas(body: &[u8]) -> Result<Vec<Url>, Error> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)?;
    if let Some(code) = value
        .get("errno")
        .or_else(|| value.get("error_code"))
        .and_then(serde_json::Value::as_i64)
        .filter(|&code| code != 0)
    {
        trace_cloud(format_args!("baidu-filemetas code={code}"));
        return Err(map_baidu_errno(code));
    }
    for ptr in ["/info/0/dlink", "/list/0/dlink"] {
        if let Some(dlink) = value
            .pointer(ptr)
            .and_then(serde_json::Value::as_str)
            .and_then(api::http_url)
        {
            return Ok(vec![dlink]);
        }
    }
    Err(Error::NotPlayable)
}

fn map_baidu_errno(code: i64) -> Error {
    match code {
        -6 | 111 | 31045 => Error::AuthExpired,
        31034 | 31326 => Error::RateLimited,
        31341 => Error::Transcoding,
        _ => Error::NotPlayable,
    }
}

fn may_send_account_cookie(provider: Provider, url: &Url) -> bool {
    if url.scheme() != "https" { return false; }
    let origin = match provider {
        Provider::Baidu => "https://pan.baidu.com/",
        Provider::Quark => "https://pan.quark.cn/",
    };
    crate::relay::cookie_allowed_for(&Url::parse(origin).expect("cloud origin"), url)
}

fn try_baidu_candidates(
    probe_http: &ureq::Agent,
    candidates: &[Url],
    active_cookie: &mut String,
    cookie_changed: &mut bool,
) -> Option<Stream> {
    let profiles: [(&str, bool); 7] = [
        (BAIDU_NETDISK_UA, true),
        (BAIDU_PAN_UA, true),
        (BAIDU_P2SP_UA, true),
        (BAIDU_SOFTXM_UA, true),
        (BAIDU_NETDISK_UA, false),
        (BAIDU_PAN_UA, false),
        (BROWSER_UA, true),
    ];
    for candidate in candidates.iter().take(4) {
        for (ua, with_cookie) in profiles {
            if with_cookie && !may_send_account_cookie(Provider::Baidu, candidate) { continue; }
            let mut headers = Vec::with_capacity(2);
            if with_cookie {
                headers.push(("Cookie".into(), active_cookie.clone()));
            }
            headers.push(("User-Agent".into(), ua.to_owned()));
            let probe = match probe_baidu_stream_url(probe_http, candidate, &headers, true) {
                ProbeResult::Hit(hit) => hit,
                ProbeResult::TransportError => break,
                ProbeResult::Rejected => continue,
            };
            {
                if probe.is_manifest {
                    break;
                }
                let mut final_headers = Vec::with_capacity(2);
                if with_cookie && may_send_account_cookie(Provider::Baidu, &probe.resolved_url) {
                    final_headers.push(("Cookie".into(), active_cookie.clone()));
                }
                final_headers.push(("User-Agent".into(), ua.to_owned()));
                trace_cloud(format_args!(
                    "baidu-dlink-probe-ok ua={ua} cookie={with_cookie} host={}",
                    probe.resolved_url.host_str().unwrap_or("unknown")
                ));
                return Some(Stream {
                    url: probe.resolved_url,
                    headers: final_headers,
                    manifest: None,
                    quality: Quality::Original,
                    quality_label: "原画直连".to_owned(),
                    updated_cookie: (*cookie_changed).then(|| active_cookie.clone()),
                });
            }
        }
    }
    None
}

struct ProbeHit {
    resolved_url: Url,
    is_manifest: bool,
}

enum ProbeResult {
    Hit(ProbeHit),
    Rejected,
    TransportError,
}

fn probe_baidu_stream_url(
    http: &ureq::Agent,
    candidate: &Url,
    headers: &[(String, String)],
    use_range: bool,
) -> ProbeResult {
    if use_range {
        match probe_baidu_once(http, candidate, headers, Some("bytes=0-")) {
            ProbeOutcome::Hit(hit) => return ProbeResult::Hit(hit),
            ProbeOutcome::RetryWithoutRange => {}
            ProbeOutcome::Rejected => return ProbeResult::Rejected,
            ProbeOutcome::TransportError => return ProbeResult::TransportError,
        }
    }
    match probe_baidu_once(http, candidate, headers, None) {
        ProbeOutcome::Hit(hit) => ProbeResult::Hit(hit),
        ProbeOutcome::RetryWithoutRange | ProbeOutcome::Rejected => ProbeResult::Rejected,
        ProbeOutcome::TransportError => ProbeResult::TransportError,
    }
}

enum ProbeOutcome {
    Hit(ProbeHit),
    RetryWithoutRange,
    Rejected,
    TransportError,
}

fn probe_baidu_once(
    http: &ureq::Agent,
    candidate: &Url,
    headers: &[(String, String)],
    range: Option<&str>,
) -> ProbeOutcome {
    let mut current = candidate.clone();
    for _ in 0..6 {
        let mut call = http
            .get(current.as_str())
            .header("Accept-Encoding", "identity");
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("cookie")
                && ((candidate.scheme() == "https" && current.scheme() != "https")
                    || !crate::relay::cookie_allowed_for(candidate, &current))
            {
                continue;
            }
            call = call.header(name.as_str(), value.as_str());
        }
        if let Some(range) = range {
            call = call.header("Range", range);
        }
        let Ok(response) = call.call() else {
            return ProbeOutcome::TransportError;
        };
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(next) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .and_then(|loc| current.join(loc).ok())
                .and_then(|url| api::http_url(url.as_str()))
            else {
                return ProbeOutcome::Rejected;
            };
            current = next;
            continue;
        }
        if range.is_some() && matches!(status, 400 | 416) {
            return ProbeOutcome::RetryWithoutRange;
        }
        if !matches!(status, 200 | 206) {
            trace_cloud(format_args!(
                "baidu-probe status={status} host={}",
                current.host_str().unwrap_or("unknown")
            ));
            return ProbeOutcome::Rejected;
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if content_type.contains("json") || content_type.contains("html") {
            return ProbeOutcome::Rejected;
        }
        let mut sample = Vec::new();
        let _ = response
            .into_body()
            .into_reader()
            .take(64)
            .read_to_end(&mut sample);
        if sample.is_empty() {
            return ProbeOutcome::Rejected;
        }
        let trimmed = strip_bom_and_ws(&sample);
        if trimmed.starts_with(b"#EXTM3U") {
            return ProbeOutcome::Hit(ProbeHit {
                resolved_url: current,
                is_manifest: true,
            });
        }
        if trimmed.starts_with(b"{")
            || (trimmed.starts_with(b"<")
                && (trimmed.len() >= 5
                    && (trimmed[..5].eq_ignore_ascii_case(b"<html")
                        || trimmed
                            .get(..9)
                            .is_some_and(|head| head.eq_ignore_ascii_case(b"<!doctype")))))
        {
            return ProbeOutcome::Rejected;
        }
        return ProbeOutcome::Hit(ProbeHit {
            resolved_url: current,
            is_manifest: false,
        });
    }
    ProbeOutcome::Rejected
}

fn prioritize_error(existing: Option<Error>, next: Error) -> Error {
    let rank = |error: Error| match error {
        Error::AuthExpired => 6,
        Error::Transcoding => 5,
        Error::RateLimited => 4,
        Error::Timeout => 3,
        Error::Network => 2,
        Error::NotPlayable => 1,
        Error::InvalidResponse => 0,
    };
    match existing {
        Some(current) if rank(current) >= rank(next) => current,
        _ => next,
    }
}

fn strip_bom_and_ws(bytes: &[u8]) -> &[u8] {
    let without_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let first = without_bom
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(without_bom.len());
    &without_bom[first..]
}

fn trace_cloud(message: std::fmt::Arguments<'_>) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("LIBRETV_TRACE").is_some()) {
        eprintln!("libretv {message}");
    }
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

fn quark_headers(url: &Url, cookie: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("User-Agent".into(), QUARK_UA.into()),
        ("Referer".into(), "https://pan.quark.cn/".into()),
        ("Origin".into(), "https://pan.quark.cn".into()),
    ];
    if may_send_account_cookie(Provider::Quark, url) {
        headers.push(("Cookie".into(), cookie.to_owned()));
    }
    headers
}

fn quark_stream(cookie: &str, item: &Item, quality: Quality, manual: bool) -> Result<Stream, Error> {
    let http = api::agent(Duration::from_secs(12));
    let mut active_cookie = cookie.to_owned();
    let mut cookie_changed = false;

    if quality == Quality::Original {
        return quark_download_stream(&http, &active_cookie, &item.id);
    }

    let profiles = quality.quark_profiles();
    let requested = if manual { &profiles[..1] } else { profiles };
    let payload = serde_json::to_vec(&serde_json::json!({
        "fid": item.id,
        "resolutions": requested.join(","),
        "supports": "fmp4,m3u8,fmp4_av"
    }))
    .map_err(|_| Error::InvalidResponse)?;

    let endpoints = [
        "https://drive-pc.quark.cn/1/clouddrive/file/v2/play?pr=ucpro&fr=pc&uc_param_str=",
        "https://drive.quark.cn/1/clouddrive/file/v2/play/project?pr=ucpro&fr=pc&uc_param_str=",
    ];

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
        if let Some((url, resolution)) = pick_quark_video(&body, quality) {
            if !requested.contains(&resolution.as_str()) {
                continue;
            }
            let label = match resolution.as_str() {
                "low" => "360p 流畅",
                "normal" => "480p 流畅",
                "high" => "720p 高清",
                "super" => "1080p 超清",
                other => other,
            };
            return Ok(Stream {
                headers: quark_headers(&url, &active_cookie),
                url,
                manifest: None,
                quality: match resolution.as_str() {
                    "low" => Quality::Low360,
                    "normal" => Quality::Smooth480,
                    "high" => Quality::Hd720,
                    _ => Quality::Full1080,
                },
                quality_label: label.to_owned(),
                updated_cookie: cookie_changed.then_some(active_cookie),
            });
        }
    }

    Err(Error::NotPlayable)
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
        .filter(|url| !url.path().to_ascii_lowercase().ends_with(".m3u8"))
        .ok_or(Error::NotPlayable)?;
    Ok(Stream {
        headers: quark_headers(&download_url, &active_cookie),
        url: download_url,
        manifest: None,
        quality: Quality::Original,
        quality_label: "原画直连".to_owned(),
        updated_cookie: (!set.is_empty()).then_some(active_cookie),
    })
}

fn pick_quark_video(body: &[u8], quality: Quality) -> Option<(Url, String)> {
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
                .unwrap_or("unknown")
                .to_ascii_lowercase();
            let dimensions = entry.get("video_info")?;
            let dimension = |key: &str| {
                let value = dimensions.get(key).or_else(|| entry.get(key))?;
                value.as_u64().and_then(|number| u32::try_from(number).ok())
                    .or_else(|| value.as_str()?.parse::<u32>().ok())
            };
            if let (Some(width), Some(height)) = (dimension("width"), dimension("height")) {
                if !quality.allows_size(width, height) {
                    return None;
                }
            }
            let url = entry
                .pointer("/video_info/url")
                .and_then(serde_json::Value::as_str)
                .and_then(api::http_url)?;
            Some((resolution, url))
        })
        .collect();
    for &wanted in quality.quark_profiles() {
        if let Some((resolution, url)) = candidates.iter().find(|(res, _)| res == wanted) {
            return Some((url.clone(), resolution.clone()));
        }
    }
    None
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
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &text[i..];
            if rest.starts_with("&amp;") {
                out.push('&');
                i += 5;
                continue;
            }
            if rest.starts_with("&lt;") {
                out.push('<');
                i += 4;
                continue;
            }
            if rest.starts_with("&gt;") {
                out.push('>');
                i += 4;
                continue;
            }
            if rest.starts_with("&quot;") {
                out.push('"');
                i += 6;
                continue;
            }
            if rest.starts_with("&#39;") {
                out.push('\'');
                i += 5;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn read_body(response: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, Error> {
    read_body_limit(response, BODY_LIMIT)
}

fn read_body_limit(
    response: ureq::http::Response<ureq::Body>,
    limit: u64,
) -> Result<Vec<u8>, Error> {
    api::read_body_limited(response, limit).map_err(|error| match error {
        api::Error::Timeout => Error::Timeout,
        api::Error::InvalidResponse | api::Error::EmptySources | api::Error::NoEpisodes => {
            Error::InvalidResponse
        }
        _ => Error::Network,
    })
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
    fn display_short_edge_sets_the_stream_preference() {
        for (width, height) in [(0, 0), (-1, 1080), (640, 480), (854, 480), (1280, 719)] {
            assert_eq!(Quality::for_screen(width, height), Quality::Smooth480);
            assert_eq!(Quality::for_screen(height, width), Quality::Smooth480);
        }
        for (width, height) in [(720, 720), (960, 720), (1280, 720), (1920, 1080)] {
            assert_eq!(Quality::for_screen(width, height), Quality::Hd720);
            assert_eq!(Quality::for_screen(height, width), Quality::Hd720);
        }
    }

    #[test]
    fn cloud_profiles_do_not_escalate_to_original_or_higher_resolutions() {
        use Quality::{Hd720, Original, Smooth480};
        for quality in [Smooth480, Hd720] {
            let profiles = quality.baidu_profiles();
            assert_eq!(profiles[0].2, quality);
            assert!(profiles.iter().all(|(kind, _, limit)| {
                *limit != Original && !kind.contains("1080")
                    && (quality == Hd720 || !kind.contains("720"))
            }));
        }
        let high_only = br#"{"data":{"video_list":[
            {"resolution":"super","video_info":{"url":"https://example.test/1080.mp4"}},
            {"video_info":{"url":"https://example.test/unknown.mp4"}},
            {"resolution":"normal","video_info":{"width":3840,"height":"2160","url":"https://example.test/4k.mp4"}}
        ]}}"#;
        assert!(pick_quark_video(high_only, Smooth480).is_none());
        assert!(pick_quark_video(high_only, Hd720).is_none());
        assert!(pick_quark_video(high_only, Original).is_none());
        assert_eq!(pick_quark_video(high_only, Quality::Full1080).unwrap().1, "super");
        assert!(Original.baidu_profiles().is_empty());
        assert!(Original.quark_profiles().is_empty());
        assert!(parse_baidu_mediainfo(br#"{"info":{"video_url":"https://example.test/video.m3u8"}}"#).is_err());
        assert_eq!(Quality::cycle(None, -1), Some(Original));
        assert_eq!(Quality::cycle(Some(Original), 1), None);
    }

    #[test]
    fn original_candidates_reject_playlists_and_keep_credentials_at_the_drive() {
        let upstream = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/test", upstream.server_addr())).unwrap();
        let worker = std::thread::spawn(move || {
            for response in ["#EXTM3U\n#EXTINF:2,\nvideo.ts\n", "video data"] {
                let request = upstream.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                assert!(!request.headers().iter().any(|header| header.field.equiv("cookie")));
                request.respond(tiny_http::Response::from_string(response)).unwrap();
            }
        });
        let http = api::agent(Duration::from_secs(3));
        let mut cookie = "test=private".to_string();
        let mut changed = false;
        let candidates = std::slice::from_ref(&url);
        assert!(try_baidu_candidates(&http, candidates, &mut cookie, &mut changed).is_none());
        let stream = try_baidu_candidates(&http, candidates, &mut cookie, &mut changed).unwrap();
        assert_eq!(stream.quality, Quality::Original);
        assert!(stream.manifest.is_none());
        worker.join().unwrap();
        for address in ["https://pan.quark.cn.example.test", "http://pan.quark.cn", "https://pan.baidu.com"] {
            let headers = quark_headers(&Url::parse(address).unwrap(), &cookie);
            assert!(!headers.iter().any(|(name, _)| name == "Cookie"));
        }
        assert!(may_send_account_cookie(Provider::Quark, &Url::parse("https://cdn.quark.cn/").unwrap()));
    }

    #[test]
    fn quark_prefers_the_requested_rendition_even_if_low_is_first() {
        let body = br#"{"data":{"video_list":[
            {"resolution":"low","video_info":{"url":"https://example.test/360.mp4"}},
            {"resolution":"normal","video_info":{"url":"https://example.test/480.mp4"}},
            {"resolution":"high","video_info":{"url":"https://example.test/720.mp4"}}
        ]}}"#;
        assert_eq!(pick_quark_video(body, Quality::Smooth480).unwrap().1, "normal");
        assert_eq!(pick_quark_video(body, Quality::Hd720).unwrap().1, "high");
    }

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
        let (url, res) = pick_quark_video(body, Quality::Smooth480).unwrap();
        assert_eq!(res, "normal");
        assert!(url.as_str().ends_with("480.m3u8"));
        assert_eq!(
            extract_netdisk_stoken(r#"{"stokenList":["netdisk#abc123XYZ","tieba#zzz"]}"#).as_deref(),
            Some("abc123XYZ")
        );
    }

    #[test]
    fn parses_baidu_streaming_and_direct_download_payloads() {
        assert_eq!(
            parse_baidu_streaming_body(b"\xEF\xBB\xBF\n#EXTM3U\n#EXTINF:4,\nseg0.ts\n"),
            BaiduStreamReply::Manifest("#EXTM3U\n#EXTINF:4,\nseg0.ts\n".into())
        );
        assert_eq!(
            parse_baidu_streaming_body(br#"{"errno":133,"adToken":"tok123","ltime":12}"#),
            BaiduStreamReply::AdGate {
                token: "tok123".into(),
                wait_secs: 12,
            }
        );
        assert_eq!(
            parse_baidu_streaming_body(br#"{"errno":-6}"#),
            BaiduStreamReply::AuthExpired
        );
        assert_eq!(
            parse_baidu_streaming_body(br#"{"errno":31341}"#),
            BaiduStreamReply::Transcoding
        );
        assert_eq!(
            parse_baidu_streaming_body(br#"{"errno":31034}"#),
            BaiduStreamReply::RateLimited
        );

        let located = parse_baidu_locatedownload(
            br#"{"urls":[{"url":"https://d1.baidupcs.com/file/abc"},{"url":"https://d2.baidupcs.com/file/abc"}]}"#,
        )
        .unwrap();
        assert_eq!(located.len(), 2);
        assert_eq!(
            parse_baidu_locatedownload(br#"{"error_code":31045}"#),
            Err(Error::AuthExpired)
        );

        let media = parse_baidu_mediainfo(
            br#"{"errno":0,"info":{"dlink":"https://d.pcs.baidu.com/file/demo"}}"#,
        )
        .unwrap();
        assert_eq!(media[0].as_str(), "https://d.pcs.baidu.com/file/demo");

        let metas = parse_baidu_filemetas(
            br#"{"errno":0,"info":[{"dlink":"https://d.pcs.baidu.com/file/meta"}]}"#,
        )
        .unwrap();
        assert_eq!(metas[0].as_str(), "https://d.pcs.baidu.com/file/meta");

        let xpan_metas = parse_baidu_filemetas(
            br#"{"errno":0,"list":[{"dlink":"https://d.pcs.baidu.com/file/xpan"}]}"#,
        )
        .unwrap();
        assert_eq!(xpan_metas[0].as_str(), "https://d.pcs.baidu.com/file/xpan");

        assert_eq!(
            parse_baidu_streaming_body(b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-ENDLIST\n"),
            BaiduStreamReply::Invalid
        );
    }

    #[test]
    fn baidu_streaming_retries_ad_token_and_preserves_manifest() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let req = server.recv().unwrap();
                if req.url().contains("adToken=vip_ok") {
                    let resp = tiny_http::Response::from_string(
                        "\u{feff}#EXTM3U\n#EXTINF:4.0,\nhttps://cdn.baidupcs.com/0.ts\n",
                    )
                    .with_header(
                        tiny_http::Header::from_bytes("Set-Cookie", "PANPSC=fresh; Path=/")
                            .unwrap(),
                    );
                    let _ = req.respond(resp);
                } else {
                    let resp = tiny_http::Response::from_string(
                        r#"{"errno":133,"adToken":"vip_ok","ltime":1}"#,
                    );
                    let _ = req.respond(resp);
                }
            }
        });
        let endpoint = format!("http://{addr}/api/streaming");
        let url = build_baidu_streaming_url(&endpoint, "/movie.mp4", "M3U8_AUTO_480", None, None);
        let http = api::agent(Duration::from_secs(5));
        let mut cookie = "BDUSS=test".to_owned();
        let mut changed = false;
        let (final_url, manifest) = resolve_baidu_streaming_url(
            &http,
            &url,
            &mut cookie,
            &mut changed,
            true,
        )
        .unwrap();
        handle.join().unwrap();
        assert!(final_url.as_str().contains("adToken=vip_ok"));
        assert!(manifest.starts_with("#EXTM3U"));
        assert!(changed);
        assert!(cookie.contains("PANPSC=fresh"));
    }

    #[test]
    fn baidu_hls_probe_switches_to_pan_ua_when_browser_ua_gets_403() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..16 {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_secs(2)) else {
                    break;
                };
                let ua = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("User-Agent"))
                    .map(|h| h.value.as_str())
                    .unwrap_or("");
                if req.url() == "/master.m3u8" {
                    let body = format!(
                        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=3840x2160\n4k.m3u8\n\
                         #EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=1920x1080\n1080.m3u8\n\
                         #EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=1280x720\n720.m3u8\n\
                         #EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=854x480\nhttp://{addr}/media.m3u8\n"
                    );
                    let _ = req.respond(tiny_http::Response::from_string(body));
                } else if req.url() == "/media.m3u8" {
                    let body = format!(
                        "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts?range=0-63\n"
                    );
                    let _ = req.respond(tiny_http::Response::from_string(body));
                } else if req.url().starts_with("/seg0.ts") {
                    if ua == BAIDU_PAN_UA {
                        let ts = vec![0x47u8; 64];
                        let _ = req.respond(tiny_http::Response::from_data(ts));
                        break;
                    } else {
                        let _ = req.respond(tiny_http::Response::empty(403));
                    }
                }
            }
        });
        let http = api::agent(Duration::from_secs(5));
        let probe_http = api::agent(Duration::from_secs(5));
        let master_url = Url::parse(&format!("http://{addr}/master.m3u8")).unwrap();
        let mut cookie = "BDUSS=vip; STOKEN=abc".to_owned();
        let mut changed = false;
        let (resolved_url, manifest) =
            resolve_baidu_streaming_url(&http, &master_url, &mut cookie, &mut changed, false)
                .unwrap();
        let stream = finalize_baidu_hls_stream(
            &http,
            &probe_http,
            &resolved_url,
            manifest,
            &mut cookie,
            &mut changed,
            ("480p 流畅", Quality::Smooth480),
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(stream.url.path(), "/media.m3u8");
        assert!(stream
            .manifest
            .as_deref()
            .unwrap()
            .contains("/seg0.ts?range=0-63"));
        assert!(stream
            .headers
            .iter()
            .any(|(k, v)| k == "User-Agent" && v == BAIDU_PAN_UA));
        assert!(!stream.headers.iter().any(|(k, _)| k == "Referer"));
    }

    #[test]
    fn baidu_probe_rejects_hitcode104_open_range_trap() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_secs(2)) else {
                    break;
                };
                let range = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Range"))
                    .map(|h| h.value.as_str().to_owned());
                if req.url() == "/trap.mp4" {
                    if range.as_deref() == Some("bytes=0-63") {
                        let resp = tiny_http::Response::from_data(vec![0u8; 64])
                            .with_status_code(206);
                        let _ = req.respond(resp);
                    } else {
                        let resp = tiny_http::Response::from_string(
                            r#"{"error_code":31326,"error_msg":"user is not authorized, hitcode:104"}"#,
                        )
                        .with_status_code(403);
                        let _ = req.respond(resp);
                    }
                } else if req.url() == "/good.mp4" {
                    if range.as_deref() == Some("bytes=0-") {
                        let resp = tiny_http::Response::from_data(vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p'])
                            .with_status_code(206);
                        let _ = req.respond(resp);
                        break;
                    } else {
                        let _ = req.respond(tiny_http::Response::empty(403));
                    }
                }
            }
        });
        let http = api::agent(Duration::from_secs(5));
        let headers = vec![("User-Agent".into(), BAIDU_NETDISK_UA.into())];
        let trap_url = Url::parse(&format!("http://{addr}/trap.mp4")).unwrap();
        let good_url = Url::parse(&format!("http://{addr}/good.mp4")).unwrap();
        assert!(matches!(
            probe_baidu_stream_url(&http, &trap_url, &headers, true),
            ProbeResult::Rejected
        ));
        assert!(matches!(
            probe_baidu_stream_url(&http, &good_url, &headers, true),
            ProbeResult::Hit(ProbeHit { is_manifest: false, .. })
        ));
        handle.join().unwrap();
    }

    #[test]
    fn baidu_hls_non_endlist_keeps_cookie_for_live_refresh() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_secs(2)) else {
                    break;
                };
                let _ = req.respond(tiny_http::Response::from_data(vec![0x47u8; 64]));
            }
        });
        let http = api::agent(Duration::from_secs(5));
        let probe_http = api::agent(Duration::from_secs(5));
        let media_url = Url::parse(&format!("http://{addr}/api/streaming")).unwrap();
        let mut cookie = "BDUSS=vip; STOKEN=abc".to_owned();
        let mut changed = false;

        let live_manifest = format!("#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts\n");
        let live_stream = finalize_baidu_hls_stream(
            &http,
            &probe_http,
            &media_url,
            live_manifest,
            &mut cookie,
            &mut changed,
            ("720p 超清", Quality::Hd720),
        )
        .unwrap();
        assert!(live_stream
            .headers
            .iter()
            .any(|(k, v)| k == "Cookie" && v.contains("BDUSS=vip")));

        let vod_manifest =
            format!("#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg0.ts\n#EXT-X-ENDLIST\n");
        let vod_stream = finalize_baidu_hls_stream(
            &http,
            &probe_http,
            &media_url,
            vod_manifest,
            &mut cookie,
            &mut changed,
            ("720p 超清", Quality::Hd720),
        )
        .unwrap();
        assert!(!vod_stream.headers.iter().any(|(k, _)| k == "Cookie"));
        drop(handle);
    }

    #[test]
    fn baidu_profile_31341_continues_to_next_candidate_and_retries_after_wait() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            let mut slow_hits = 0usize;
            for _ in 0..16 {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_secs(2)) else {
                    break;
                };
                match req.url() {
                    "/fast-31341" => {
                        let resp = tiny_http::Response::from_string(
                            r#"{"errno":31341,"errmsg":"be transcoding"}"#,
                        )
                        .with_status_code(400);
                        let _ = req.respond(resp);
                    }
                    "/fast-ok" => {
                        let body = format!(
                            "#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg.ts\n#EXT-X-ENDLIST\n"
                        );
                        let _ = req.respond(tiny_http::Response::from_string(body));
                    }
                    "/slow-transcode" => {
                        slow_hits += 1;
                        if slow_hits == 1 {
                            let resp = tiny_http::Response::from_string(
                                r#"{"errno":31341,"errmsg":"be transcoding"}"#,
                            )
                            .with_status_code(400);
                            let _ = req.respond(resp);
                        } else {
                            let body = format!("#EXTM3U\n#EXTINF:4.0,\nhttp://{addr}/seg.ts\n");
                            let _ = req.respond(tiny_http::Response::from_string(body));
                        }
                    }
                    "/seg.ts" => {
                        let _ = req.respond(tiny_http::Response::from_data(vec![0x47u8; 64]));
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::empty(404));
                    }
                }
            }
        });
        let http = api::agent(Duration::from_secs(5));
        let probe_http = api::agent(Duration::from_secs(5));
        let mut cookie = "BDUSS=vip".to_owned();
        let mut changed = false;
        let mut waited_transcode = false;
        let mut waited_ad = false;
        let mut last_error = None;

        let fast_attempt = resolve_baidu_profile_candidates(
            &http,
            &probe_http,
            vec![
                Url::parse(&format!("http://{addr}/fast-31341")).unwrap(),
                Url::parse(&format!("http://{addr}/fast-ok")).unwrap(),
            ],
            &mut cookie,
            &mut changed,
            ("720p 超清", Quality::Hd720),
            Duration::from_millis(20),
            &mut waited_transcode,
            &mut waited_ad,
            &mut last_error,
        );
        assert!(matches!(fast_attempt, ProfileAttempt::Stream(_)));
        assert!(!waited_transcode);

        let slow_attempt = resolve_baidu_profile_candidates(
            &http,
            &probe_http,
            vec![Url::parse(&format!("http://{addr}/slow-transcode")).unwrap()],
            &mut cookie,
            &mut changed,
            ("720p 超清", Quality::Hd720),
            Duration::from_millis(20),
            &mut waited_transcode,
            &mut waited_ad,
            &mut last_error,
        );
        assert!(matches!(slow_attempt, ProfileAttempt::Stream(_)));
        assert!(waited_transcode);
        drop(handle);
    }

    #[test]
    fn baidu_cookie_refresh_detects_missing_pan_tokens_and_follows_redirects() {
        assert!(baidu_needs_pan_cookie_refresh("BDUSS=abc"));
        assert!(baidu_needs_pan_cookie_refresh("BDUSS=abc; STOKEN=def"));
        assert!(baidu_needs_pan_cookie_refresh("BDUSS=abc; PANPSC=ghi"));
        assert!(!baidu_needs_pan_cookie_refresh(
            "BDUSS=abc; STOKEN=def; PANPSC=ghi"
        ));
        assert!(!baidu_needs_pan_cookie_refresh("STOKEN=def"));

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok(req) = server.recv() else { break };
                match req.url() {
                    "/disk/main" => {
                        let resp = tiny_http::Response::empty(302)
                            .with_header(
                                tiny_http::Header::from_bytes(
                                    "Set-Cookie",
                                    "STOKEN=pan_stoken_123; Path=/",
                                )
                                .unwrap(),
                            )
                            .with_header(
                                tiny_http::Header::from_bytes("Location", "/disk/home").unwrap(),
                            );
                        let _ = req.respond(resp);
                    }
                    "/disk/home" => {
                        let resp = tiny_http::Response::from_string("ok").with_header(
                            tiny_http::Header::from_bytes(
                                "Set-Cookie",
                                "PANPSC=pan_psc_456; Path=/",
                            )
                            .unwrap(),
                        );
                        let _ = req.respond(resp);
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::empty(404));
                    }
                }
            }
        });
        let http = api::agent(Duration::from_secs(5));
        let (refreshed, changed) =
            refresh_baidu_pan_cookies_from(&http, &format!("http://{addr}/disk/main"), "BDUSS=abc");
        assert!(changed);
        assert!(refreshed.contains("BDUSS=abc"));
        assert!(refreshed.contains("STOKEN=pan_stoken_123"));
        assert!(refreshed.contains("PANPSC=pan_psc_456"));
        assert!(!baidu_needs_pan_cookie_refresh(&refreshed));
        drop(handle);
    }
}
