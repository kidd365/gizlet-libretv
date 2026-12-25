mod api;
mod airplay;
mod catalog;
mod cloud;
mod companion;
mod display;
mod download;
mod episode_cache;
mod input;
mod local;
mod media_abi;
mod network;
mod options;
mod playback;
mod posters;
mod prefetch;
mod prepare;
mod qr;
mod relay;
mod session;
mod store;
mod sync;
mod traffic;
mod ui;
mod updates;
mod video_gl;

use crate::api::{Client, Detail, Episode, Film, Session, Source};
use crate::catalog::{
    CatalogCache, Category, PosterItem, VodCard, VodCatalogPage, VodCategory, VodSelection,
};
use crate::cloud::{Account, Accounts, Item as CloudItem, Listing, Provider, QrStart, QrStatus, Stream};
use crate::companion::{Companion, ConfigUpdate};
use crate::input::{CategoryTriggers, Dictionary, Editor, Purpose};
use crate::playback::{Playback, Request};
use crate::relay::Profile;
use crate::posters::{CoverJob, Posters};
use crate::store::{
    CloudWatch, Favorite, FavoriteSource, Library, SavedEpisode, Store, Watch, FAVORITES_LIMIT,
};
use rayui::prelude::{Cx, KeyboardEvent, KeyboardMsg};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAVE_EVERY: Duration = Duration::from_secs(15);
const QR_POLL_EVERY: Duration = Duration::from_secs(2);
const AUTO_NEXT_DELAY: Duration = Duration::from_secs(3);
const TOAST_TTL: Duration = Duration::from_secs(3);
static EXIT: AtomicBool = AtomicBool::new(false);
const BTN_MODE: usize = 0x13c;

pub(crate) fn app_name(english: bool) -> &'static str {
    if english {
        "CineBox"
    } else {
        "影盒"
    }
}

struct FnEdgeDetector {
    was_down: bool,
}

impl FnEdgeDetector {
    fn new(initial_down: bool) -> Self {
        Self {
            was_down: initial_down,
        }
    }

    fn update(&mut self, now_down: bool) -> bool {
        let pressed = !self.was_down && now_down;
        self.was_down = now_down;
        pressed
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn key_bit_is_set(bits: &[u8], code: usize) -> bool {
    bits.get(code / 8)
        .is_some_and(|byte| byte & (1 << (code % 8)) != 0)
}

#[cfg(target_os = "linux")]
struct FnExitWatcher {
    devices: std::collections::HashMap<PathBuf, fs::File>,
    ignored: std::collections::HashSet<PathBuf>,
    scanned: Option<Instant>,
    last_sample: Option<Instant>,
    edge: FnEdgeDetector,
}

#[cfg(target_os = "linux")]
impl FnExitWatcher {
    const EV_KEY: u16 = 0x01;
    const KEY_BYTES: usize = 0x300 / 8;
    const EVIOCGKEY: libc::c_ulong =
        (2 << 30) | ((Self::KEY_BYTES as libc::c_ulong) << 16) | (0x45 << 8) | 0x18;
    const EVIOCGBIT_KEY: libc::c_ulong =
        (2 << 30) | ((Self::KEY_BYTES as libc::c_ulong) << 16) | (0x45 << 8) | 0x21;

    fn open() -> Self {
        let mut watcher = Self {
            devices: std::collections::HashMap::new(),
            ignored: std::collections::HashSet::new(),
            scanned: None,
            last_sample: None,
            edge: FnEdgeDetector::new(false),
        };
        watcher.scan();
        let (initial, _) = watcher.sample_state();
        watcher.last_sample = Some(Instant::now());
        watcher.edge = FnEdgeDetector::new(initial);
        watcher
    }

    fn scan(&mut self) {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        self.scanned = Some(Instant::now());
        self.devices.retain(|path, _| path.exists());
        self.ignored.retain(|path| path.exists());
        let Ok(entries) = fs::read_dir("/dev/input") else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_name().to_string_lossy().starts_with("event")
                || self.devices.contains_key(&path)
                || self.ignored.contains(&path)
            {
                continue;
            }
            let Ok(file) = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path)
            else {
                continue;
            };
            let mut key_bits = [0u8; Self::KEY_BYTES];
            let ok = unsafe {
                libc::ioctl(
                    file.as_raw_fd(),
                    Self::EVIOCGBIT_KEY as _,
                    key_bits.as_mut_ptr(),
                )
            } >= 0;
            if ok && key_bit_is_set(&key_bits, BTN_MODE) {
                self.devices.insert(path, file);
            } else {
                self.ignored.insert(path);
            }
        }
    }

    fn sample_state(&mut self) -> (bool, bool) {
        use std::os::fd::AsRawFd;

        let mut down = false;
        let mut event_pressed = false;
        let mut gone = Vec::new();
        for (path, file) in &self.devices {
            let fd = file.as_raw_fd();
            let mut bits = [0u8; Self::KEY_BYTES];
            if unsafe {
                libc::ioctl(fd, Self::EVIOCGKEY as _, bits.as_mut_ptr())
            } < 0
            {
                gone.push(path.clone());
                continue;
            }
            if key_bit_is_set(&bits, BTN_MODE) {
                down = true;
            }
            let mut ev: libc::input_event = unsafe { std::mem::zeroed() };
            let ev_size = std::mem::size_of::<libc::input_event>();
            for _ in 0..64 {
                let read = unsafe {
                    libc::read(fd, (&mut ev as *mut libc::input_event).cast(), ev_size)
                };
                if read as usize == ev_size {
                    if ev.type_ == Self::EV_KEY && ev.code as usize == BTN_MODE && ev.value == 1 {
                        event_pressed = true;
                    }
                } else {
                    break;
                }
            }
        }
        for path in gone {
            self.devices.remove(&path);
        }
        (down, event_pressed)
    }

    fn poll_pressed(&mut self) -> bool {
        let scan_every = if self.devices.is_empty() {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(5)
        };
        if self.scanned.is_none_or(|at| at.elapsed() >= scan_every) {
            self.scan();
        }
        if self
            .last_sample
            .is_some_and(|at| at.elapsed() < Duration::from_millis(50))
        {
            return false;
        }
        self.last_sample = Some(Instant::now());
        let (down, event_pressed) = self.sample_state();
        self.edge.update(down) || event_pressed
    }
}

#[cfg(not(target_os = "linux"))]
struct FnExitWatcher;

#[cfg(not(target_os = "linux"))]
impl FnExitWatcher {
    fn open() -> Self {
        Self
    }

    fn poll_pressed(&mut self) -> bool {
        false
    }
}

fn runtime_font_fallback(
    configured: Option<&std::path::Path>,
    plugins: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let has_pair = |dir: &std::path::Path| {
        dir.join("GizletSans-Regular.ttf").is_file() && dir.join("GizletSans-Bold.ttf").is_file()
    };
    if configured.is_some_and(has_pair) {
        return None;
    }
    std::env::split_paths(plugins?)
        .filter(|path| path.is_absolute() && path.ends_with("lib/gstreamer-1.0"))
        .filter_map(|path| Some(path.parent()?.parent()?.join("share/fonts")))
        .find(|dir| has_pair(dir))
}

fn main() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
    if cfg!(feature = "gizlet-os") {
        let configured = std::env::var_os("GIZLET_FONT_DIR").map(PathBuf::from);
        let plugins = std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0");
        if let Some(fonts) = runtime_font_fallback(configured.as_deref(), plugins.as_deref()) {
            std::env::set_var("GIZLET_FONT_DIR", fonts);
        }
    }
    let mut arguments = std::env::args().skip(1);
    let result = match arguments.next().as_deref() {
        None => {
            #[cfg(target_os = "linux")]
            unsafe {
                libc::prctl(
                    libc::PR_SET_NAME,
                    c"gizlet-libretv".as_ptr() as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                );
            }
            install_exit();
            let start = std::env::var_os("LIBRETV_TRACE").map(|_| Instant::now());
            rayui::run(App::new(start));
            return;
        }
        Some("--probe") if arguments.next().is_none() => playback::probe(),
        Some("--smoke-file") => {
            let path = arguments.next().and_then(|name| PathBuf::from(name).canonicalize().ok());
            if arguments.next().is_some() { usage(); }
            path.filter(|file| local::supported(file) && file.is_file() && local::allowed(file, &local::roots()))
                .and_then(|file| url::Url::from_file_path(file).ok())
                .ok_or(playback::Error::Format)
                .and_then(|url| playback::smoke(Request {
                    url, proxy: None, headers: Vec::new(), manifest: None, profile: Profile::Direct,
                }))
        }
        Some("--smoke") => {
            let url = arguments.next();
            if arguments.next().is_some() {
                usage();
            }
            url.as_deref()
                .and_then(api::http_url)
                .ok_or(playback::Error::Format)
                .and_then(|url| {
                    playback::smoke(Request {
                        url,
                        proxy: None,
                        headers: Vec::new(),
                        manifest: None,
                        profile: Profile::Vod(cloud::Quality::default()),
                    })
                })
        }
        _ => {
            usage();
        }
    };
    if let Err(error) = result {
        eprintln!("libretv media: {error:?}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!("usage: gizlet-libretv [--probe | --smoke HTTP_URL | --smoke-file VIDEO]");
    std::process::exit(2);
}

#[cfg(unix)]
extern "C" fn signal(_: libc::c_int) {
    EXIT.store(true, AtomicOrdering::Relaxed);
}

fn install_exit() {
    #[cfg(unix)]
    unsafe {
        let mut action = std::mem::zeroed::<libc::sigaction>();
        action.sa_sigaction = signal as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tab {
    Discover = 0,
    Favorites = 1,
    Baidu = 2,
    Quark = 3,
    Recent = 4,
    Local = 5,
    Settings = 6,
}

impl Tab {
    pub(crate) fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn from_index(index: usize) -> Self {
        match index {
            0 => Tab::Discover,
            1 => Tab::Favorites,
            2 => Tab::Baidu,
            3 => Tab::Quark,
            4 => Tab::Recent,
            5 => Tab::Local,
            _ => Tab::Settings,
        }
    }

    fn for_provider(provider: Provider) -> Self {
        match provider {
            Provider::Baidu => Tab::Baidu,
            Provider::Quark => Tab::Quark,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Route {
    Home,
    Network,
    DeleteVideo(usize),
    PosterDetail,
    QrLogin,
    Companion,
    Results,
    Details,
    Playback,
}

#[derive(Clone)]
pub(crate) struct CloudFolder {
    pub id_or_path: String,
    pub label: String,
}

#[derive(Clone)]
pub(crate) struct FailedResolve {
    pub preference: Option<cloud::Quality>,
    pub item: CloudItem,
    pub folder_path: String,
    pub folder_name: String,
    pub siblings: Vec<CloudItem>,
    pub resume_ms: u64,
}

pub(crate) struct CloudPane {
    pub provider: Provider,
    pub stack: Vec<CloudFolder>,
    pub search_query: Option<String>,
    pub items: Vec<CloudItem>,
    pub page: usize,
    pub has_more: bool,
    pub loaded: bool,
    pub loading: bool,
    pub resolving: Option<String>,
    pub error: Option<cloud::Error>,
    pub last_failed_resolve: Option<FailedResolve>,
}

impl CloudPane {
    fn new(provider: Provider, english: bool) -> Self {
        Self {
            provider,
            stack: vec![root_folder(provider, english)],
            search_query: None,
            items: Vec::new(),
            page: 1,
            has_more: false,
            loaded: false,
            loading: false,
            resolving: None,
            error: None,
            last_failed_resolve: None,
        }
    }

    fn reset(&mut self, english: bool) {
        self.stack = vec![root_folder(self.provider, english)];
        self.search_query = None;
        self.items.clear();
        self.page = 1;
        self.has_more = false;
        self.loaded = false;
        self.loading = false;
        self.resolving = None;
        self.error = None;
        self.last_failed_resolve = None;
    }

    pub(crate) fn can_go_up(&self) -> bool {
        self.search_query.is_some() || self.stack.len() > 1
    }

    pub(crate) fn current_folder(&self) -> &CloudFolder {
        self.stack.last().expect("cloud folder stack is non-empty")
    }

    pub(crate) fn breadcrumb(&self, english: bool) -> String {
        if let Some(query) = self.search_query.as_deref() {
            return if english {
                format!("Search: {query}")
            } else {
                format!("搜索：{query}")
            };
        }
        self.stack
            .iter()
            .map(|folder| folder.label.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    }

    fn video_siblings(&self) -> Vec<CloudItem> {
        self.items
            .iter()
            .filter(|item| !item.is_dir && item.is_video)
            .cloned()
            .collect()
    }
}

fn root_folder(provider: Provider, english: bool) -> CloudFolder {
    CloudFolder {
        id_or_path: match provider {
            Provider::Baidu => "/".to_owned(),
            Provider::Quark => "0".to_owned(),
        },
        label: if english {
            "Root".to_owned()
        } else {
            "根目录".to_owned()
        },
    }
}

fn provider_index(provider: Provider) -> usize {
    match provider {
        Provider::Baidu => 0,
        Provider::Quark => 1,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QrPhase {
    Starting,
    Waiting,
    Scanned,
    Finishing,
    Expired,
    Canceled,
    Failed,
}

pub(crate) struct QrState {
    pub provider: Provider,
    pub token: Option<String>,
    pub initial_cookie: String,
    pub png_path: Option<PathBuf>,
    pub phase: QrPhase,
    pub error: Option<cloud::Error>,
    pub last_poll: Instant,
    pub poll_inflight: bool,
}

pub(crate) struct CompanionState {
    pub server: Companion,
    pub png_path: Option<PathBuf>,
    pub messages: Vec<(bool, String)>,
    pub verifying: Vec<Provider>,
}

#[derive(Clone)]
enum ResumeEpisode {
    Recent { key: usize, position_ms: u64 },
    Favorite(SavedEpisode),
}

#[derive(Clone)]
enum MediaIntent {
    Connect,
    LoadManifest,
    TestCustomSources,
    Search(String),
    Details {
        film: Film,
        resume: Option<ResumeEpisode>,
        favorite_source: Option<FavoriteSource>,
    },
}

enum MediaData {
    Connected(usize),
    ManifestLoaded(Vec<Source>),
    CustomSourcesTested {
        passed: usize,
        total: usize,
    },
    Results {
        search: api::Search,
        sources: Option<Vec<Source>>,
    },
    Details {
        detail: Detail,
        sources: Option<Vec<Source>>,
        origin: FavoriteSource,
    },
}

struct MediaRemote {
    session: Option<Session>,
    data: Result<MediaData, api::Error>,
}

struct MediaTask {
    generation: u64,
    intent: MediaIntent,
    receiver: Receiver<MediaRemote>,
}

enum CloudIntent {
    List {
        append: bool,
        page: usize,
    },
    Search,
    Resolve {
        preference: Option<cloud::Quality>,
        item: CloudItem,
        folder_path: String,
        folder_name: String,
        siblings: Vec<CloudItem>,
        resume_ms: u64,
    },
}

enum CloudOutcome {
    Listing(Result<Listing, cloud::Error>),
    Stream(Result<Stream, cloud::Error>, Option<Vec<CloudItem>>),
}

struct CloudTask {
    generation: u64,
    intent: CloudIntent,
    receiver: Receiver<CloudOutcome>,
}

enum QrTaskKind {
    Start,
    Poll,
    Finish,
}

enum QrOutcome {
    Started(Result<QrStart, cloud::Error>),
    Polled(Result<QrStatus, cloud::Error>),
    Finished(Result<Account, cloud::Error>),
}

struct QrTask {
    generation: u64,
    kind: QrTaskKind,
    receiver: Receiver<QrOutcome>,
}

#[derive(Clone, Copy)]
pub(crate) enum Notice {
    Api,
    Save,
    BadUrl,
    ProxyWithoutSession,
    EpisodeMissing,
    FavoriteServerChanged,
    AllSourcesFailed,
    SignedOut,
    NoMediaSource,
    ManifestUpdated,
    CustomSourcesCleared,
    CloudSignedOut(Provider),
}

pub(crate) enum PlaybackSource {
    Direct,
    Network,
    Local(local::Queue),
    Film {
        server_key: String,
        film: Film,
        episode: usize,
        queue: Arc<[Episode]>,
    },
    Cloud {
        provider: Provider,
        preference: Option<cloud::Quality>,
        item: CloudItem,
        folder_path: String,
        folder_name: String,
        siblings: Vec<CloudItem>,
    },
}

struct QualitySwitch {
    preference: Option<cloud::Quality>,
    receiver: Receiver<Result<Stream, cloud::Error>>,
}

fn cloud_label(provider: Provider, quality: cloud::Quality, english: bool) -> String {
    format!("{} · {}", provider.label(english), cloud::Quality::label(Some(quality), english))
}

pub(crate) struct Active {
    switching: Option<QualitySwitch>,
    unavailable: Vec<cloud::Quality>,
    quality_error: Option<String>,
    discovery: Option<airplay::Discovery>,
    cast: Option<airplay::Cast>,
    pending: Option<prepare::Pending>,
    options: options::Options,
    pub media: Playback,
    pub request: Request,
    pub source: PlaybackSource,
    pub label: String,
    pub last_saved: Instant,
    hud_started: Option<Instant>,
    hud_timeout: Option<Duration>,
    pub hud_was_shown: bool,
    pub drawer_open: bool,
    pub drawer_tab: u8,
    pub auto_next_at: Option<Instant>,
    pub last_countdown_sec: Option<u64>,
}

impl Active {
    fn change_stream(&mut self, request: Request) {
        let position = self.media.retry_position();
        let paused = self.media.paused;
        self.media.stop();
        self.pending = None;
        self.options = options::Options::new(None);
        self.request = request;
        self.media = Playback::open(self.request.clone(), position);
        if paused {
            self.media.restore_pause();
        }
        self.drawer_open = false;
        self.quality_error = None;
        self.show_hud();
    }

    fn tab_count(&self) -> u8 {
        if self.is_cloud() || (!matches!(self.source, PlaybackSource::Local(_))
            && (self.media.variants().len() > 1 || matches!(self.request.profile, Profile::Variant(_)))) {
            5
        } else {
            4
        }
    }

    pub(crate) fn hud_shown(&self) -> bool {
        if self.media.error.is_some() || self.media.ended() || self.drawer_open {
            return true;
        }
        if self.media.paused
            || !self.media.has_frame()
            || self.media.info.buffering < 100
            || self.media.seek_failed
        {
            return true;
        }
        self.hud_started
            .is_some_and(|start| self.hud_timeout.is_none_or(|timeout| start.elapsed() < timeout))
    }

    fn show_hud(&mut self) {
        self.hud_started = Some(Instant::now());
    }

    pub(crate) fn toggle_hud(&mut self) {
        if self.hud_shown() && !self.media.paused && self.media.has_frame() {
            self.hud_started = None;
        } else {
            self.show_hud();
        }
    }

    pub(crate) fn auto_next_remaining_secs(&self) -> Option<u64> {
        let deadline = self.auto_next_at?;
        let now = Instant::now();
        if now >= deadline {
            Some(0)
        } else {
            Some(((deadline - now).as_millis() as u64).div_ceil(1000).clamp(1, 9))
        }
    }

    pub(crate) fn is_film(&self) -> bool {
        matches!(self.source, PlaybackSource::Film { .. })
    }

    pub(crate) fn is_cloud(&self) -> bool {
        matches!(self.source, PlaybackSource::Cloud { .. })
    }

    pub(crate) fn title(&self) -> String {
        match &self.source {
            PlaybackSource::Film { film, .. } => film.name.clone(),
            PlaybackSource::Cloud { item, .. } => item.name.clone(),
            PlaybackSource::Direct | PlaybackSource::Network => self.label.clone(),
            PlaybackSource::Local(queue) => queue.files[queue.index].title.clone(),
        }
    }

    pub(crate) fn adjacent(&self, offset: isize) -> Option<usize> {
        let (index, count) = match &self.source {
            PlaybackSource::Film { episode, queue, .. } =>
                (queue.iter().position(|entry| entry.key == *episode)?, queue.len()),
            PlaybackSource::Cloud { item, siblings, .. } =>
                (siblings.iter().position(|entry| entry.id == item.id)?, siblings.len()),
            PlaybackSource::Direct | PlaybackSource::Network => return None,
            PlaybackSource::Local(queue) => (queue.index, queue.files.len()),
        };
        index.checked_add_signed(offset).filter(|next| *next < count)
    }
}

struct Startup {
    start: Instant,
    drew: bool,
}

#[derive(Default)]
struct DirectSourcesCache {
    stamp: u64,
    sources: Rc<[Source]>,
}

#[derive(Clone)]
pub(crate) struct VodUiSnapshot {
    pub(crate) groups: Rc<[(String, String)]>,
    pub(crate) group_id: Option<String>,
    pub(crate) direct_nonempty: bool,
    pub(crate) children: Rc<[(String, String)]>,
    pub(crate) cards: Rc<[ui::CardUi]>,
    pub(crate) home_ready: bool,
    pub(crate) source_label: String,
    pub(crate) page_num: usize,
    pub(crate) page_count: usize,
}

#[derive(Default)]
struct VodUiCache {
    stamp: u64,
    snapshot: Option<VodUiSnapshot>,
}

#[derive(Default)]
struct HotUiCache {
    stamp: u64,
    cards: Rc<[ui::CardUi]>,
}

#[derive(Clone)]
pub(crate) struct DetailsUiSnapshot {
    pub(crate) last_watched: Option<(usize, u64)>,
    pub(crate) saved_title: bool,
    pub(crate) saved_episodes: Rc<HashSet<usize>>,
}

#[derive(Default)]
struct DetailsUiCache {
    stamp: u64,
    snapshot: Option<DetailsUiSnapshot>,
}

#[inline]
fn fnv_mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[inline]
fn fnv_u64(hash: u64, value: u64) -> u64 {
    fnv_mix(hash, &value.to_le_bytes())
}

fn sources_stamp(custom: &[Source], direct: &[Source]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    h = fnv_u64(h, custom.len() as u64);
    h = fnv_u64(h, direct.len() as u64);
    for src in custom.iter().chain(direct.iter()) {
        h = fnv_mix(h, src.key.as_bytes());
        h = fnv_u64(h, 0xff);
        h = fnv_mix(h, src.name.as_bytes());
        h = fnv_u64(h, 0xfe);
        h = fnv_mix(h, src.url.as_bytes());
        h = fnv_u64(h, u64::from(src.is_adult));
        if let Some(detail) = src.detail.as_deref() {
            h = fnv_mix(h, detail.as_bytes());
        }
    }
    h
}

pub(crate) struct App {
    store: Store,
    pub(crate) library: Library,
    screen_quality: cloud::Quality,
    display_edit: Option<(display::Field, display::Display)>,
    pub(crate) favorites: Vec<Favorite>,
    pub(crate) cloud_accounts: Accounts,
    pub(crate) route: Route,
    pub(crate) tab: Tab,
    pub(crate) rail_expanded: bool,
    detail_origin: Route,
    play_origin: Route,
    qr_origin: Route,
    companion_origin: Route,
    pub(crate) english: bool,
    swap_ab: bool,
    // Discover
    pub(crate) category: Category,
    category_triggers: CategoryTriggers,
    pub(crate) category_focus: Option<bool>,
    pub(crate) home_source_picker_open: bool,
    pub(crate) catalog_cache: CatalogCache,
    discover_fetched: HashSet<Category>,
    pub(crate) discover_loading: bool,
    pub(crate) discover_error: Option<api::Error>,
    discover_gen: u64,
    discover_task: Option<(u64, Category, Receiver<Result<Vec<PosterItem>, api::Error>>)>,
    pub(crate) selected_poster: Option<PosterItem>,
    vod_categories: HashMap<String, Vec<VodCategory>>,
    vod_empty_categories: HashMap<String, HashSet<String>>,
    vod_pages: HashMap<(String, Option<String>, usize), VodCatalogPage>,
    pub(crate) vod_selected_category: Option<String>,
    pub(crate) vod_page: usize,
    pub(crate) vod_loading: bool,
    pub(crate) vod_error: Option<api::Error>,
    vod_gen: u64,
    vod_task: Option<(
        u64,
        String,
        Option<String>,
        usize,
        Receiver<Result<VodSelection, api::Error>>,
    )>,
    // Cloud drives
    pub(crate) cloud_panes: [CloudPane; 2],
    cloud_gen: [u64; 2],
    cloud_tasks: [Option<CloudTask>; 2],
    pending_cloud_search: Option<(Provider, String)>,
    // QR Login & Companion
    pub(crate) qr_state: Option<QrState>,
    qr_gen: u64,
    qr_task: Option<QrTask>,
    qr_seq: u64,
    pub(crate) companion: Option<CompanionState>,
    verify_tasks: Vec<(Provider, Receiver<Result<Account, cloud::Error>>)>,
    // Media / LibreTV / Direct sources
    media_gen: u64,
    pub(crate) media_task_busy: bool,
    media_task: Option<MediaTask>,
    pub(crate) retry: Option<MediaIntent>,
    pub(crate) session: Option<Session>,
    pub(crate) direct_sources: Vec<Source>,
    pub(crate) connected_sources: Option<usize>,
    pub(crate) editor: Option<Editor>,
    pub(crate) dictionary: Option<Dictionary>,
    pub(crate) query: String,
    pub(crate) results: Vec<Film>,
    pub(crate) result_page: usize,
    pub(crate) failures: usize,
    pub(crate) film: Option<Film>,
    pub(crate) detail: Option<Detail>,
    detail_source: Option<FavoriteSource>,
    pub(crate) episode_page: usize,
    // Covers, Playback, Status
    pub(crate) posters: Posters,
    pub(crate) active: Option<Active>,
    session_ui: session::Session,
    local: local::Browser,
    download: Option<download::Job>,
    episode_cache: episode_cache::Cache,
    updates: updates::Updates,
    transfer: Option<sync::Transfer>,
    pub(crate) notice: Option<(Notice, Option<api::Error>)>,
    pub(crate) toast: Option<(u64, String, Instant)>,
    toast_seq: u64,
    fn_exit: FnExitWatcher,
    startup: Option<Startup>,
    direct_sources_cache: RefCell<DirectSourcesCache>,
    vod_ui_cache: RefCell<VodUiCache>,
    hot_ui_cache: RefCell<HotUiCache>,
    details_ui_cache: RefCell<DetailsUiCache>,
}

#[derive(Clone)]
pub(crate) enum Msg {
    NetworkVideos,
    PlayNetwork(usize),
    StarNetwork(usize),
    DeleteNetwork(usize),
    ConfirmDeleteNetwork(usize),
    Back,
    EditDisplay(display::Field),
    AdjustDisplay(i8),
    SaveDisplay,
    ChangeView(session::Mode),
    FocusPicture,
    Timer,
    Private,
    ScreenOff,
    Stop,
    PreviousVideo,
    QueueItem(usize),
    AdjustOption(options::OptionKey, i8),
    Browse(Option<PathBuf>, bool),
    LocalPage(i8),
    LocalGroup(usize),
    LocalSeason(u32),
    LocalDetails(usize),
    FilterLocal,
    SaveOffline,
    OpenCache,
    CachePage(i8),
    CacheSelect(usize),
    CacheSubmit,
    CacheLocation,
    CacheDirectory(PathBuf),
    CacheLibrary,
    CheckUpdates,
    HostSync,
    CancelSync,
    SearchTvs,
    CastTo(std::net::SocketAddr),
    PlayerShortcut(i8),
    ReturnCast,
    PlayLocal(usize, bool),
    Tab(Tab),
    TabDelta(i8),
    ToggleRail,
    SelectCategory(Category),
    OpenHomeSources,
    CloseHomeSources,
    SelectHomeSource(String),
    SelectVodCategory(Option<String>),
    VodPageDelta(i8),
    OpenVodCard(usize),
    RefreshDiscover,
    OpenPoster(usize),
    SearchPosterMedia,
    SearchPosterCloud(Provider),
    SearchQueryInCloud(Provider),
    StartQrLogin(Provider),
    RefreshQr,
    CloudOpen(Provider, usize),
    CloudUp(Provider),
    CloudRefresh(Provider),
    CloudRetryResolve(Provider),
    CloudFallback(Provider, Option<cloud::Quality>),
    DefaultQuality(i8),
    SwitchQuality(Option<cloud::Quality>),
    SwitchVariant(Option<relay::Variant>),
    CloudNextPage(Provider),
    CloudEditSearch(Provider),
    CloudSignOut(Provider),
    ToggleCloudGrid,
    ToggleCloudVideoOnly,
    OpenCompanion,
    Edit(Purpose),
    Type(KeyboardMsg),
    Commit(char),
    Candidates(i8),
    CancelEdit,
    TestConnection,
    ClearCustomSources,
    SignOut,
    ToggleProxy,
    Retry,
    Film(usize),
    ResultPage(i8),
    EpisodePage(i8),
    ToggleFavorite(Option<usize>),
    OpenFavorite(usize),
    RemoveFavorite(usize),
    ContinueFilm(usize),
    ContinueCloud(usize),
    Play(usize),
    Pause,
    Skip(i8),
    ToggleHud,
    TogglePlayerDrawer,
    PlayerDrawerTab(i8),
    SetPlayerDrawerTab(u8),
    PlayCloudSibling(usize),
    ReplayVideo,
    RetryPlayback,
    RetryWithProxy,
    NextVideo,
}

impl App {
    fn new(start: Option<Instant>) -> Self {
        let store = Store::discover();
        let read_start = Instant::now();
        let (library, mut notice) = match store.load() {
            Ok(library) => (library, None),
            Err(_) => (Library::default(), Some((Notice::Save, None))),
        };
        let favorites = match store.favorites() {
            Ok(favorites) => favorites,
            Err(_) => {
                notice = Some((Notice::Save, None));
                Vec::new()
            }
        };
        let session = api::server_url(&library.server)
            .ok()
            .and_then(|origin| store.session(&origin));
        let cloud_accounts = store.cloud_accounts();
        let catalog_cache = store.catalog_cache();
        let posters = Posters::new(store.poster_dir());
        let english = std::env::var("GIZLET_LANG")
            .ok()
            .is_some_and(|language| language.starts_with("en"));
        playback::trace(format_args!(
            "store-read-ms={}",
            read_start.elapsed().as_millis()
        ));
        let mut app = Self {
            updates: updates::Updates::load(&store),
            transfer: None,
            store,
            library,
            screen_quality: Default::default(),
            display_edit: None,
            swap_ab: std::env::var("GIZLET_SWAP_AB").is_ok_and(|value| value == "1"),
            favorites,
            cloud_accounts,
            route: Route::Home,
            tab: Tab::Discover,
            rail_expanded: false,
            detail_origin: Route::Home,
            play_origin: Route::Home,
            qr_origin: Route::Home,
            companion_origin: Route::Home,
            english,
            category: Category::MovieWeekly,
            category_triggers: CategoryTriggers::default(),
            category_focus: None,
            home_source_picker_open: false,
            catalog_cache,
            discover_fetched: HashSet::new(),
            discover_loading: false,
            discover_error: None,
            discover_gen: 0,
            discover_task: None,
            selected_poster: None,
            vod_categories: HashMap::new(),
            vod_empty_categories: HashMap::new(),
            vod_pages: HashMap::new(),
            vod_selected_category: None,
            vod_page: 1,
            vod_loading: false,
            vod_error: None,
            vod_gen: 0,
            vod_task: None,
            cloud_panes: [
                CloudPane::new(Provider::Baidu, english),
                CloudPane::new(Provider::Quark, english),
            ],
            cloud_gen: [0, 0],
            cloud_tasks: [None, None],
            pending_cloud_search: None,
            qr_state: None,
            qr_gen: 0,
            qr_task: None,
            qr_seq: 0,
            companion: None,
            verify_tasks: Vec::new(),
            media_gen: 0,
            media_task_busy: false,
            media_task: None,
            retry: None,
            session,
            direct_sources: Vec::new(),
            connected_sources: None,
            editor: None,
            dictionary: None,
            query: String::new(),
            results: Vec::new(),
            result_page: 0,
            failures: 0,
            film: None,
            detail: None,
            detail_source: None,
            episode_page: 0,
            posters,
            active: None,
            session_ui: Default::default(),
            local: Default::default(),
            download: None,
            episode_cache: Default::default(),
            notice,
            toast: None,
            toast_seq: 0,
            fn_exit: FnExitWatcher::open(),
            startup: start.map(|start| Startup { start, drew: false }),
            direct_sources_cache: RefCell::new(DirectSourcesCache::default()),
            vod_ui_cache: RefCell::new(VodUiCache::default()),
            hot_ui_cache: RefCell::new(HotUiCache::default()),
            details_ui_cache: RefCell::new(DetailsUiCache::default()),
        };
        let loading_manifest = !app.library.source_manifest.is_empty();
        if let Some(active_source) = app.active_home_source() {
            app.restore_cached_vod_home(&active_source.key);
            app.load_vod_home(false);
        } else {
            app.enqueue_discover_covers(Category::MovieWeekly);
            if !loading_manifest {
                app.load_discover(Category::MovieWeekly);
            }
        }
        if loading_manifest {
            app.start_media(MediaIntent::LoadManifest, None);
        }
        app
    }

    fn show_toast(&mut self, message: impl Into<String>) {
        self.toast_seq += 1;
        self.toast = Some((self.toast_seq, message.into(), Instant::now()));
    }

    pub(crate) fn current_posters(&self) -> &[PosterItem] {
        self.catalog_cache.get(self.category)
    }

    pub(crate) fn cached_direct_home_sources(&self) -> Rc<[Source]> {
        let stamp = sources_stamp(&self.library.custom_sources, &self.direct_sources);
        {
            let cache = self.direct_sources_cache.borrow();
            if cache.stamp == stamp
                && (!cache.sources.is_empty()
                    || (self.library.custom_sources.is_empty() && self.direct_sources.is_empty()))
            {
                return Rc::clone(&cache.sources);
            }
        }
        let merged: Rc<[Source]> =
            catalog::merge_direct_sources(&self.library.custom_sources, &self.direct_sources)
                .into();
        let mut cache = self.direct_sources_cache.borrow_mut();
        cache.stamp = stamp;
        cache.sources = Rc::clone(&merged);
        merged
    }

    pub(crate) fn active_home_source_in<'a>(
        sources: &'a [Source],
        selected: Option<&str>,
    ) -> Option<&'a Source> {
        let index = sources
            .iter()
            .position(|source| Some(source.key.as_str()) == selected)
            .unwrap_or(0);
        sources.get(index)
    }

    pub(crate) fn direct_home_sources(&self) -> Vec<Source> {
        self.cached_direct_home_sources().to_vec()
    }

    pub(crate) fn active_home_source(&self) -> Option<Source> {
        let sources = self.cached_direct_home_sources();
        Self::active_home_source_in(&sources, self.library.home_source_key.as_deref()).cloned()
    }

    pub(crate) fn is_vod_home_active(&self) -> bool {
        !self.cached_direct_home_sources().is_empty()
    }

    fn source_vod_categories(&self, source_key: &str) -> &[VodCategory] {
        self.vod_categories
            .get(source_key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn current_vod_group(&self, source_key: &str) -> Option<&str> {
        let selected = self.vod_selected_category.as_deref()?;
        self.source_vod_categories(source_key)
            .iter()
            .find(|category| category.id == selected)
            .map(|category| category.group_id())
    }

    fn is_vod_category_empty(&self, source_key: &str, category_id: &str) -> bool {
        self.vod_empty_categories
            .get(source_key)
            .is_some_and(|empty| empty.contains(category_id))
    }

    pub(crate) fn vod_groups(&self, source_key: &str) -> Vec<&VodCategory> {
        let categories = self.source_vod_categories(source_key);
        let selected = self.current_vod_group(source_key);
        categories
            .iter()
            .filter(|category| {
                category.group_id() == category.id
                    && (selected == Some(category.id.as_str())
                        || !self.is_vod_category_empty(source_key, &category.id)
                        || categories.iter().any(|child| {
                            child.id != category.id
                                && child.group_id() == category.id
                                && !self.is_vod_category_empty(source_key, &child.id)
                        }))
            })
            .collect()
    }

    pub(crate) fn vod_children(&self, source_key: &str, group_id: &str) -> Vec<&VodCategory> {
        let mut children: Vec<_> = self.source_vod_categories(source_key)
            .iter()
            .filter(|category| {
                category.id != group_id
                    && category.group_id() == group_id
                    && (Some(category.id.as_str()) == self.vod_selected_category.as_deref()
                        || !self.is_vod_category_empty(source_key, &category.id))
            })
            .collect();
        if let Some(first_page) = self.vod_pages.get(&(source_key.to_owned(), None, 1)) {
            children.sort_by_key(|category| {
                !first_page
                    .items
                    .iter()
                    .any(|item| match item.type_id.as_deref() {
                        Some(id) => id == category.id,
                        None => item.type_name.as_deref() == Some(category.name.as_str()),
                    })
            });
        }
        children
    }

    pub(crate) fn current_vod_page(&self) -> Option<&VodCatalogPage> {
        let source = self.active_home_source()?;
        self.vod_pages
            .get(&(source.key, self.vod_selected_category.clone(), self.vod_page))
    }

    pub(crate) fn vod_home_ready(&self, source_key: &str) -> bool {
        self.vod_pages
            .iter()
            .any(|((key, cat, page), val)| {
                key == source_key && cat.is_none() && *page == 1 && !val.items.is_empty()
            })
    }

    pub(crate) fn vod_ui_snapshot(&self, source: &Source) -> VodUiSnapshot {
        let categories = self.source_vod_categories(&source.key);
        let empty = self.vod_empty_categories.get(&source.key);
        let current_page = self.current_vod_page_for(&source.key);
        let first_page_len = self
            .vod_pages
            .iter()
            .find(|((k, c, p), _)| k == &source.key && c.is_none() && *p == 1)
            .map(|(_, v)| v.items.len())
            .unwrap_or(0);
        let mut h: u64 = 0xcbf29ce484222325;
        h = fnv_mix(h, source.key.as_bytes());
        h = fnv_u64(h, 0xff);
        h = fnv_mix(h, source.name.as_bytes());
        h = fnv_u64(h, self.vod_page as u64);
        h = fnv_u64(h, u64::from(self.english));
        if let Some(sel) = self.vod_selected_category.as_deref() {
            h = fnv_u64(h, 1);
            h = fnv_mix(h, sel.as_bytes());
        } else {
            h = fnv_u64(h, 0);
        }
        h = fnv_u64(h, categories.as_ptr() as usize as u64);
        h = fnv_u64(h, categories.len() as u64);
        h = fnv_u64(h, empty.map_or(0, HashSet::len) as u64);
        h = fnv_u64(h, self.vod_pages.len() as u64);
        h = fnv_u64(h, first_page_len as u64);
        if let Some(page) = current_page {
            h = fnv_u64(h, page.page as u64);
            h = fnv_u64(h, page.page_count as u64);
            h = fnv_u64(h, page.items.as_ptr() as usize as u64);
            h = fnv_u64(h, page.items.len() as u64);
            if let Some(first) = page.items.first() {
                h = fnv_mix(h, first.film.vod_id.as_bytes());
            }
            if let Some(last) = page.items.last() {
                h = fnv_mix(h, last.film.vod_id.as_bytes());
            }
        }
        {
            let cache = self.vod_ui_cache.borrow();
            if cache.stamp == h {
                if let Some(snap) = cache.snapshot.as_ref() {
                    return snap.clone();
                }
            }
        }

        let group_id = self
            .current_vod_group(&source.key)
            .map(ToOwned::to_owned);
        let groups: Rc<[(String, String)]> = self
            .vod_groups(&source.key)
            .into_iter()
            .map(|cat| (cat.id.clone(), ui::short(&cat.name, 8)))
            .collect();
        let mut child_cats: Vec<&VodCategory> = match group_id.as_deref() {
            Some(gid) => categories
                .iter()
                .filter(|category| {
                    category.id != gid
                        && category.group_id() == gid
                        && (Some(category.id.as_str()) == self.vod_selected_category.as_deref()
                            || !empty.is_some_and(|set| set.contains(&category.id)))
                })
                .collect(),
            None => Vec::new(),
        };
        if !child_cats.is_empty() {
            if let Some(first_page) = self
                .vod_pages
                .iter()
                .find(|((k, c, p), _)| k == &source.key && c.is_none() && *p == 1)
                .map(|(_, v)| v)
            {
                let mut seen_ids = HashSet::with_capacity(first_page.items.len());
                let mut seen_names = HashSet::with_capacity(first_page.items.len());
                for item in &first_page.items {
                    if let Some(id) = item.type_id.as_deref() {
                        seen_ids.insert(id);
                    } else if let Some(name) = item.type_name.as_deref() {
                        seen_names.insert(name);
                    }
                }
                child_cats.sort_by_key(|cat| {
                    !(seen_ids.contains(cat.id.as_str()) || seen_names.contains(cat.name.as_str()))
                });
            }
        }
        let children: Rc<[(String, String)]> = child_cats
            .into_iter()
            .map(|cat| (cat.id.clone(), ui::short(&cat.name, 10)))
            .collect();
        let direct_nonempty = group_id
            .as_deref()
            .is_some_and(|gid| !empty.is_some_and(|set| set.contains(gid)));

        let cards: Rc<[ui::CardUi]> = current_page
            .map(|page| {
                page.items
                    .iter()
                    .map(|card| {
                        let subtitle: Arc<str> = match (
                            card.type_name.as_deref().filter(|t| !t.is_empty()),
                            card.film.year.as_deref().filter(|t| !t.is_empty()),
                        ) {
                            (Some(k), Some(y)) => {
                                let joined = format!("{k} · {y}");
                                Arc::from(ui::short(&joined, 16))
                            }
                            (Some(k), None) => Arc::from(ui::short(k, 16)),
                            (None, Some(y)) => Arc::from(ui::short(y, 16)),
                            (None, None) => Arc::from(""),
                        };
                        let badge: Option<Arc<str>> = card
                            .film
                            .remarks
                            .as_deref()
                            .filter(|text| !text.is_empty())
                            .map(|text| Arc::from(ui::short(text, 10)));
                        ui::CardUi {
                            title: Arc::from(ui::short(&card.film.name, 18)),
                            subtitle,
                            badge,
                            monogram: Arc::from(ui::poster_monogram(&card.film.name)),
                            accent: ui::accent_color(&card.film.name),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let home_ready = self.vod_home_ready(&source.key);
        let page_num = current_page
            .map(|page| page.page.max(1))
            .unwrap_or(self.vod_page.max(1));
        let page_count = current_page
            .map(|page| page.page_count.max(page_num))
            .unwrap_or(page_num);
        let snapshot = VodUiSnapshot {
            groups,
            group_id,
            direct_nonempty,
            children,
            cards,
            home_ready,
            source_label: ui::short(&source.name, 10),
            page_num,
            page_count,
        };
        let mut cache = self.vod_ui_cache.borrow_mut();
        cache.stamp = h;
        cache.snapshot = Some(snapshot.clone());
        snapshot
    }

    pub(crate) fn current_vod_page_for(&self, source_key: &str) -> Option<&VodCatalogPage> {
        let sel = self.vod_selected_category.as_deref();
        let page = self.vod_page;
        self.vod_pages
            .iter()
            .find(|((k, c, p), _)| k == source_key && c.as_deref() == sel && *p == page)
            .map(|(_, v)| v)
    }

    pub(crate) fn hot_ui_cards(&self) -> Rc<[ui::CardUi]> {
        let posters = self.current_posters();
        let mut h: u64 = 0xcbf29ce484222325;
        h = fnv_u64(h, self.category as u64);
        h = fnv_u64(h, posters.as_ptr() as usize as u64);
        h = fnv_u64(h, posters.len() as u64);
        if let Some(first) = posters.first() {
            h = fnv_mix(h, first.title.as_bytes());
        }
        {
            let cache = self.hot_ui_cache.borrow();
            if cache.stamp == h {
                return Rc::clone(&cache.cards);
            }
        }
        let cards: Rc<[ui::CardUi]> = posters
            .iter()
            .map(|item| ui::CardUi {
                title: Arc::from(ui::short(&item.title, 18)),
                subtitle: if item.subtitle.is_empty() {
                    Arc::from("")
                } else {
                    Arc::from(ui::short(&item.subtitle, 16))
                },
                badge: item
                    .rating
                    .as_deref()
                    .map(|rating| Arc::from(format!("★ {rating}"))),
                monogram: Arc::from(ui::poster_monogram(&item.title)),
                accent: ui::accent_color(&item.title),
            })
            .collect();
        let mut cache = self.hot_ui_cache.borrow_mut();
        cache.stamp = h;
        cache.cards = Rc::clone(&cards);
        cards
    }

    pub(crate) fn details_ui_snapshot(&self, film: &Film, detail: Option<&Detail>) -> DetailsUiSnapshot {
        let ep_len = detail.map_or(0, |d| d.episodes.len());
        let mut h: u64 = 0xcbf29ce484222325;
        h = fnv_mix(h, film.source_key.as_bytes());
        h = fnv_u64(h, 0xff);
        h = fnv_mix(h, film.vod_id.as_bytes());
        h = fnv_u64(h, ep_len as u64);
        h = fnv_u64(h, self.favorites.as_ptr() as usize as u64);
        h = fnv_u64(h, self.favorites.len() as u64);
        if let Some(first) = self.favorites.first() {
            h = fnv_mix(h, first.film.vod_id.as_bytes());
            if let Some(ep) = &first.episode {
                h = fnv_u64(h, ep.key as u64);
            }
        }
        h = fnv_u64(h, self.library.history.as_ptr() as usize as u64);
        h = fnv_u64(h, self.library.history.len() as u64);
        if let Some(first) = self.library.history.first() {
            h = fnv_mix(h, first.film.vod_id.as_bytes());
            h = fnv_u64(h, first.position_ms);
            h = fnv_u64(h, first.episode as u64);
        }
        {
            let cache = self.details_ui_cache.borrow();
            if cache.stamp == h {
                if let Some(snap) = cache.snapshot.as_ref() {
                    return snap.clone();
                }
            }
        }
        let last_watched = self.last_watched_for_film(film);
        let mut saved_title = false;
        let mut saved_episodes = HashSet::new();
        if let Some(source) = self.detail_source.as_ref() {
            for fav in &self.favorites {
                if !fav.matches_title(source, film) {
                    continue;
                }
                match (&fav.episode, detail) {
                    (None, _) => saved_title = true,
                    (Some(saved), Some(d)) => {
                        if let Some(matched) = saved.resolve(&d.episodes) {
                            saved_episodes.insert(matched.key);
                        }
                    }
                    _ => {}
                }
            }
        }
        let snapshot = DetailsUiSnapshot {
            last_watched,
            saved_title,
            saved_episodes: Rc::new(saved_episodes),
        };
        let mut cache = self.details_ui_cache.borrow_mut();
        cache.stamp = h;
        cache.snapshot = Some(snapshot.clone());
        snapshot
    }

    fn restore_cached_vod_home(&mut self, source_key: &str) {
        if self.catalog_cache.source_key != source_key {
            return;
        }
        if !self.catalog_cache.source_categories.is_empty() {
            self.vod_categories.insert(
                source_key.to_owned(),
                catalog::group_vod_categories(self.catalog_cache.source_categories.clone()),
            );
        }
        if !self.catalog_cache.source_items.is_empty() {
            let cached_items = self.catalog_cache.source_items.clone();
            self.vod_pages.insert(
                (source_key.to_owned(), None, 1),
                VodCatalogPage {
                    page: 1,
                    page_count: 1,
                    total: cached_items.len(),
                    items: cached_items.clone(),
                    ..VodCatalogPage::default()
                },
            );
            self.enqueue_vod_covers(&cached_items);
        }
    }

    fn reset_vod_home_state(&mut self, clear_cache: bool) {
        self.vod_gen += 1;
        self.vod_task = None;
        self.vod_loading = false;
        self.vod_error = None;
        self.vod_selected_category = None;
        self.vod_page = 1;
        self.category_focus = None;
        if clear_cache {
            self.vod_pages.clear();
            self.vod_categories.clear();
            self.vod_empty_categories.clear();
        }
    }

    fn enqueue_vod_covers(&mut self, items: &[VodCard]) {
        let urls: Vec<String> = items
            .iter()
            .filter_map(|card| card.film.poster.clone())
            .collect();
        for url in urls {
            self.posters.request(CoverJob {
                url,
                fallback: None,
                headers: Vec::new(),
                portrait: true,
            });
        }
    }

    fn load_vod_home(&mut self, force_categories: bool) {
        let Some(source) = self.active_home_source() else {
            return;
        };
        let source_key = source.key.clone();
        let category_id = self.vod_selected_category.clone();
        let page = self.vod_page.max(1);
        let need_categories = force_categories
            || (page == 1 && category_id.is_none())
            || self
                .vod_categories
                .get(&source_key)
                .is_none_or(Vec::is_empty);
        let child_ids: Vec<_> = category_id
            .as_deref()
            .filter(|_| page == 1)
            .into_iter()
            .flat_map(|group_id| self.vod_children(&source_key, group_id))
            .map(|category| category.id.clone())
            .collect();
        let cached_empty = category_id
            .as_deref()
            .filter(|category| {
                page == 1 && !need_categories && self.is_vod_category_empty(&source_key, category)
            })
            .map(|_| VodCatalogPage {
                page: 1,
                page_count: 1,
                ..VodCatalogPage::default()
            });
        self.vod_gen += 1;
        let generation = self.vod_gen;
        self.vod_loading = true;
        self.vod_error = None;
        let category_for_thread = category_id.clone();
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-vod-home".into())
            .spawn(move || {
                let result = catalog::fetch_vod_selection(
                    &source,
                    category_for_thread.as_deref(),
                    page,
                    need_categories,
                    cached_empty,
                    &child_ids,
                );
                let _ = sender.send(result);
            });
        if spawn.is_ok() {
            self.vod_task = Some((generation, source_key, category_id, page, receiver));
        } else {
            self.vod_loading = false;
            self.vod_error = Some(api::Error::Network);
        }
    }

    fn finish_vod_home(
        &mut self,
        source_key: String,
        category_id: Option<String>,
        page: usize,
        result: Result<VodSelection, api::Error>,
    ) {
        self.vod_loading = false;
        let is_current = self
            .active_home_source()
            .is_some_and(|source| source.key == source_key)
            && self.vod_selected_category == category_id
            && self.vod_page == page;
        match result {
            Ok(VodSelection {
                category_id: resolved_category,
                catalog: mut catalog_page,
                empty_categories,
            }) => {
                self.vod_error = None;
                if !catalog_page.categories.is_empty() {
                    self.vod_categories
                        .insert(source_key.clone(), std::mem::take(&mut catalog_page.categories));
                }
                let empty = self
                    .vod_empty_categories
                    .entry(source_key.clone())
                    .or_default();
                empty.extend(empty_categories);
                if let Some(resolved_id) = resolved_category.as_ref() {
                    if page == 1 && catalog_page.has_no_titles() {
                        empty.insert(resolved_id.clone());
                    } else if !catalog_page.items.is_empty() {
                        empty.remove(resolved_id);
                    }
                }
                let items_for_covers = catalog_page.items.clone();
                self.vod_pages.insert(
                    (source_key.clone(), resolved_category.clone(), page),
                    catalog_page,
                );
                if category_id.is_none() && page == 1 {
                    let cached_categories = self.vod_categories.get(&source_key).cloned();
                    self.catalog_cache.set_source_catalog(
                        source_key,
                        cached_categories,
                        &items_for_covers,
                    );
                    let _ = self.store.save_catalog_cache(&self.catalog_cache);
                }
                if is_current {
                    self.vod_selected_category = resolved_category;
                    self.enqueue_vod_covers(&items_for_covers);
                }
            }
            Err(error) => {
                if is_current
                    && !self
                        .vod_pages
                        .contains_key(&(source_key, category_id, page))
                {
                    self.vod_error = Some(error);
                }
            }
        }
    }

    fn ensure_hot_discover_loaded(&mut self) {
        self.enqueue_discover_covers(self.category);
        if !self.discover_fetched.contains(&self.category) && !self.discover_loading {
            self.load_discover(self.category);
        }
    }

    fn select_home_source(&mut self, key: String) {
        self.home_source_picker_open = false;
        let Some(selected) = self
            .direct_home_sources()
            .into_iter()
            .find(|source| source.key == key)
        else {
            return;
        };
        let changed = self.active_home_source().is_none_or(|source| source.key != key);
        if self.library.home_source_key.as_deref() != Some(key.as_str()) {
            self.library.home_source_key = Some(key);
            self.save();
        }
        if !changed {
            return;
        }
        self.reset_vod_home_state(false);
        let Source {
            key: source_key,
            name: source_name,
            ..
        } = selected;
        self.show_toast(if self.english {
            format!("Source: {source_name}")
        } else {
            format!("已切换片源：{source_name}")
        });
        if let Some(items) = self
            .vod_pages
            .get(&(source_key.clone(), None, 1))
            .map(|page| page.items.clone())
        {
            self.enqueue_vod_covers(&items);
            if self.vod_categories.get(&source_key).is_none_or(Vec::is_empty) {
                self.load_vod_home(true);
            }
        } else {
            self.restore_cached_vod_home(&source_key);
            self.load_vod_home(false);
        }
    }

    fn select_hot_category(&mut self, category: Category) {
        self.category = category;
        self.discover_error = None;
        self.enqueue_discover_covers(category);
        if !self.discover_fetched.contains(&category) {
            self.load_discover(category);
        }
    }

    fn select_vod_category(&mut self, category_id: Option<String>) {
        let category_id = self
            .active_home_source()
            .zip(category_id.as_deref())
            .and_then(|(source, category)| {
                if !self.is_vod_category_empty(&source.key, category) {
                    return None;
                }
                self.vod_children(&source.key, category)
                    .into_iter()
                    .find(|child| {
                        self.vod_pages
                            .get(&(source.key.clone(), Some(child.id.clone()), 1))
                            .is_some_and(|page| !page.items.is_empty())
                    })
                    .map(|child| child.id.clone())
            })
            .or(category_id);
        if self.vod_selected_category == category_id
            && self.vod_page == 1
            && (self.vod_loading || self.current_vod_page().is_some())
        {
            return;
        }
        self.vod_gen += 1;
        self.vod_task = None;
        self.vod_loading = false;
        self.vod_error = None;
        self.vod_selected_category = category_id;
        self.vod_page = 1;
        if let Some(items) = self
            .current_vod_page()
            .filter(|page| !page.has_no_titles() || self.vod_selected_category.is_none())
            .map(|page| page.items.clone())
        {
            self.enqueue_vod_covers(&items);
        } else {
            self.load_vod_home(false);
        }
    }

    fn step_discover_category(&mut self, step: i8) -> bool {
        if let Some(source) = self.active_home_source() {
            let categories = self.vod_groups(&source.key);
            if categories.is_empty() {
                return false;
            }
            let selected = self
                .current_vod_group(&source.key)
                .and_then(|id| categories.iter().position(|category| category.id == id))
                .map_or(0, |index| index + 1);
            let next = step_category(selected, step, categories.len() + 1);
            let category_id = next
                .checked_sub(1)
                .map(|index| categories[index].id.clone());
            self.select_vod_category(category_id);
        } else {
            let index = Category::ALL
                .iter()
                .position(|category| *category == self.category)
                .unwrap_or(0);
            self.select_hot_category(
                Category::ALL[step_category(index, step, Category::ALL.len())],
            );
        }
        self.category_focus = Some(!self.category_focus.unwrap_or(false));
        true
    }

    fn open_vod_card(&mut self, index: usize) {
        let Some(card) = self
            .current_vod_page()
            .and_then(|page| page.items.get(index))
            .cloned()
        else {
            return;
        };
        if let Some(url) = card.film.poster.as_deref() {
            self.posters.request(CoverJob {
                url: url.to_owned(),
                fallback: None,
                headers: Vec::new(),
                portrait: true,
            });
        }
        if let Some(detail) = catalog::detail_from_vod_card(&card) {
            self.detail_origin = self.route;
            self.route = Route::Details;
            self.film = Some(card.film);
            self.detail = Some(detail);
            self.detail_source = self
                .active_home_source()
                .map(|source| FavoriteSource::Direct(source.url));
            self.episode_page = 0;
            self.notice = None;
            self.retry = None;
            self.media_task = None;
            self.media_task_busy = false;
        } else {
            self.open_details(card.film, None, None);
        }
    }

    pub(crate) fn cloud_pane(&self, provider: Provider) -> &CloudPane {
        &self.cloud_panes[provider_index(provider)]
    }

    fn cloud_pane_mut(&mut self, provider: Provider) -> &mut CloudPane {
        &mut self.cloud_panes[provider_index(provider)]
    }

    pub(crate) fn has_media_source(&self) -> bool {
        !self.library.server.is_empty()
            || !self.library.source_manifest.is_empty()
            || !self.library.custom_sources.is_empty()
    }

    pub(crate) fn active_server_key(&self) -> String {
        if !self.library.server.is_empty() {
            self.library.server.clone()
        } else if !self.library.custom_sources.is_empty() {
            "custom-sources".to_owned()
        } else if !self.library.source_manifest.is_empty() {
            format!("manifest:{}", self.library.source_manifest)
        } else {
            String::new()
        }
    }

    fn enqueue_favorite_and_recent_covers(&mut self) {
        let mut urls: Vec<String> = self
            .favorites
            .iter()
            .filter_map(|fav| fav.film.poster.clone())
            .collect();
        for watch in &self.library.history {
            if let Some(url) = watch.film.poster.as_ref() {
                urls.push(url.clone());
            }
        }
        for url in urls {
            self.posters.request(CoverJob {
                url,
                fallback: None,
                headers: Vec::new(),
                portrait: true,
            });
        }
    }

    pub(crate) fn last_watched_for_film(&self, film: &Film) -> Option<(usize, u64)> {
        self.library
            .history
            .iter()
            .find(|watch| {
                (watch.film.vod_id == film.vod_id && watch.film.source_key == film.source_key)
                    || (!film.name.is_empty() && watch.film.name == film.name)
            })
            .map(|watch| (watch.episode, watch.position_ms))
    }

    pub(crate) fn recent_films(&self) -> Vec<&Watch> {
        let key = self.active_server_key();
        self.library.recent_for(&key)
    }

    fn favorite_index(&self, episode: Option<&Episode>) -> Option<usize> {
        let source = self.detail_source.as_ref()?;
        let film = self.film.as_ref()?;
        self.favorites.iter().position(|favorite| {
            favorite.matches_title(source, film)
                && match (&favorite.episode, episode, &self.detail) {
                    (None, None, _) => true,
                    (Some(saved), Some(episode), Some(detail)) => saved
                        .resolve(&detail.episodes)
                        .is_some_and(|matched| matched.key == episode.key),
                    _ => false,
                }
        })
    }

    fn toggle_favorite(&mut self, key: Option<usize>) {
        let Some(source) = self.detail_source.as_ref() else {
            return;
        };
        let Some(film) = self.film.as_ref() else {
            return;
        };
        let episode = match key {
            Some(key) => match self.episode(key) {
                Some(episode) => Some(episode),
                None => return,
            },
            None => None,
        };
        if let Some(index) = self.favorite_index(episode) {
            self.remove_favorite(index);
            return;
        }
        if self.favorites.len() >= FAVORITES_LIMIT {
            self.show_toast(if self.english {
                "Favorites list is full"
            } else {
                "收藏夹已满"
            });
            return;
        }
        self.favorites.insert(0, Favorite {
            source: source.clone(),
            film: film.clone(),
            episode: episode.map(|episode| SavedEpisode {
                key: episode.key,
                title: episode.title.clone(),
            }),
        });
        if self.store.save_favorites(&self.favorites).is_ok() {
            if key.is_none() { self.updates.read(&self.store, &self.favorites[0], self.detail.as_ref()); }
            self.library.clock.favorite(&self.favorites[0], false);
            self.save();
            self.show_toast(if self.english { "Added to Favorites" } else { "已加入收藏夹" });
        } else {
            self.favorites.remove(0);
            self.notice = Some((Notice::Save, None));
        }
    }

    fn remove_favorite(&mut self, index: usize) {
        if index >= self.favorites.len() {
            return;
        }
        let favorite = self.favorites.remove(index);
        if self.store.save_favorites(&self.favorites).is_ok() {
            self.library.clock.favorite(&favorite, true);
            self.save();
            self.show_toast(if self.english { "Removed from Favorites" } else { "已取消收藏" });
        } else {
            self.favorites.insert(index, favorite);
            self.notice = Some((Notice::Save, None));
        }
    }

    fn open_favorite(&mut self, index: usize) {
        let Some(favorite) = self.favorites.get(index).cloned() else {
            return;
        };
        if matches!(&favorite.source, FavoriteSource::LibreTv(server) if server != &self.library.server) {
            self.notice = Some((Notice::FavoriteServerChanged, None));
            return;
        }
        if !self.session_ui.private { self.updates.read(&self.store, &favorite, None); }
        self.open_details(
            favorite.film,
            favorite.episode.map(ResumeEpisode::Favorite),
            Some(favorite.source),
        );
    }

    fn save(&mut self) -> bool {
        if self.store.save(&self.library).is_err() {
            self.notice = Some((Notice::Save, None));
            false
        } else {
            true
        }
    }

    fn save_cloud_accounts(&mut self) -> bool {
        if self.store.save_cloud_accounts(&self.cloud_accounts).is_err() {
            self.notice = Some((Notice::Save, None));
            false
        } else {
            true
        }
    }

    // -------------------- Discover --------------------

    fn enqueue_discover_covers(&mut self, category: Category) {
        let items: Vec<(String, Option<String>)> = self
            .catalog_cache
            .get(category)
            .iter()
            .map(|item| (item.cover.clone(), item.cover_fallback.clone()))
            .collect();
        for (url, fallback) in items {
            self.posters.request(CoverJob {
                url,
                fallback,
                headers: Vec::new(),
                portrait: true,
            });
        }
    }

    fn load_discover(&mut self, category: Category) {
        self.discover_gen += 1;
        let generation = self.discover_gen;
        self.discover_loading = true;
        self.discover_error = None;
        let server = api::server_url(&self.library.server).ok();
        let session = self.session.clone();
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-discover".into())
            .spawn(move || {
                let server_arg = server.as_ref().map(|origin| (origin, session.as_ref()));
                let _ = sender.send(catalog::fetch_category(category, server_arg));
            });
        if spawn.is_ok() {
            self.discover_task = Some((generation, category, receiver));
        } else {
            self.discover_loading = false;
            self.discover_error = Some(api::Error::Network);
        }
    }

    fn finish_discover(&mut self, category: Category, result: Result<Vec<PosterItem>, api::Error>) {
        self.discover_loading = false;
        match result {
            Ok(items) if !items.is_empty() => {
                self.discover_error = None;
                self.discover_fetched.insert(category);
                self.catalog_cache.set(category, items);
                let _ = self.store.save_catalog_cache(&self.catalog_cache);
                if self.category == category {
                    self.enqueue_discover_covers(category);
                }
            }
            Ok(_) => {
                if self.catalog_cache.get(category).is_empty() {
                    self.discover_error = Some(api::Error::InvalidResponse);
                }
            }
            Err(error) => {
                if self.catalog_cache.get(category).is_empty() {
                    self.discover_error = Some(error);
                }
            }
        }
    }

    // -------------------- Cloud Drives --------------------

    fn ensure_cloud_loaded(&mut self, provider: Provider) {
        if self.cloud_accounts.get(provider).is_none() {
            return;
        }
        let pane = self.cloud_pane(provider);
        if !pane.loaded && !pane.loading {
            self.load_cloud_dir(provider, false);
        }
    }

    fn load_cloud_dir(&mut self, provider: Provider, append: bool) {
        let Some(cookie) = self.cloud_accounts.get(provider).map(|acc| acc.cookie.clone()) else {
            return;
        };
        let idx = provider_index(provider);
        let next_page = if append {
            self.cloud_panes[idx].page + 1
        } else {
            1
        };
        let folder_id = self.cloud_panes[idx].current_folder().id_or_path.clone();
        let video_only = self.library.cloud_video_only;
        self.cloud_gen[idx] += 1;
        let generation = self.cloud_gen[idx];
        self.cloud_panes[idx].loading = true;
        self.cloud_panes[idx].error = None;
        self.cloud_panes[idx].last_failed_resolve = None;
        if !append {
            self.cloud_panes[idx].search_query = None;
        }
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name(format!("libretv-cloud-{idx}"))
            .spawn(move || {
                let result = cloud::list_dir(provider, &cookie, &folder_id, next_page, video_only);
                let _ = sender.send(CloudOutcome::Listing(result));
            });
        if spawn.is_ok() {
            self.cloud_tasks[idx] = Some(CloudTask {
                generation,
                intent: CloudIntent::List {
                    append,
                    page: next_page,
                },
                receiver,
            });
        } else {
            self.cloud_panes[idx].loading = false;
            self.cloud_panes[idx].error = Some(cloud::Error::Network);
        }
    }

    fn search_cloud(&mut self, provider: Provider, keyword: String) {
        let trimmed = keyword.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let Some(cookie) = self.cloud_accounts.get(provider).map(|acc| acc.cookie.clone()) else {
            self.pending_cloud_search = Some((provider, trimmed));
            self.start_qr_login(provider);
            return;
        };
        let idx = provider_index(provider);
        let video_only = self.library.cloud_video_only;
        self.cloud_gen[idx] += 1;
        let generation = self.cloud_gen[idx];
        self.cloud_panes[idx].search_query = Some(trimmed.clone());
        self.cloud_panes[idx].items.clear();
        self.cloud_panes[idx].page = 1;
        self.cloud_panes[idx].has_more = false;
        self.cloud_panes[idx].loading = true;
        self.cloud_panes[idx].error = None;
        self.cloud_panes[idx].last_failed_resolve = None;
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name(format!("libretv-cloud-search-{idx}"))
            .spawn(move || {
                let result = cloud::search(provider, &cookie, &trimmed, video_only);
                let _ = sender.send(CloudOutcome::Listing(result));
            });
        if spawn.is_ok() {
            self.cloud_tasks[idx] = Some(CloudTask {
                generation,
                intent: CloudIntent::Search,
                receiver,
            });
        } else {
            self.cloud_panes[idx].loading = false;
            self.cloud_panes[idx].error = Some(cloud::Error::Network);
        }
    }

    fn cloud_up(&mut self, provider: Provider) {
        let pane = self.cloud_pane_mut(provider);
        if pane.search_query.take().is_some() {
            pane.items.clear();
            pane.loaded = false;
            self.load_cloud_dir(provider, false);
            return;
        }
        if pane.stack.len() > 1 {
            pane.stack.pop();
            pane.items.clear();
            pane.loaded = false;
            self.load_cloud_dir(provider, false);
        }
    }

    fn resolve_cloud_video(
        &mut self,
        provider: Provider,
        item: CloudItem,
        folder_path: String,
        folder_name: String,
        siblings: Vec<CloudItem>,
        resume_ms: u64,
        preference: Option<cloud::Quality>,
    ) {
        let Some(cookie) = self.cloud_accounts.get(provider).map(|acc| acc.cookie.clone()) else {
            self.start_qr_login(provider);
            return;
        };
        let idx = provider_index(provider);
        let quality = self.screen_quality;
        playback::diag_log(&format!(
            "cloud-resolve provider={provider:?} preference={preference:?} screen={quality:?} resume_ms={resume_ms}"
        ));
        self.cloud_gen[idx] += 1;
        let generation = self.cloud_gen[idx];
        self.cloud_panes[idx].resolving = Some(item.name.clone());
        self.cloud_panes[idx].error = None;
        self.cloud_panes[idx].last_failed_resolve = None;
        let item_for_thread = item.clone();
        let need_siblings = siblings.is_empty() && !folder_path.is_empty();
        let folder_for_thread = folder_path.clone();
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name(format!("libretv-cloud-play-{idx}"))
            .spawn(move || {
                let result = cloud::resolve_stream(provider, &cookie, &item_for_thread, preference, quality);
                let fetched_siblings = if result.is_ok() && need_siblings {
                    let list_cookie = result
                        .as_ref()
                        .ok()
                        .and_then(|stream| stream.updated_cookie.as_deref())
                        .unwrap_or(cookie.as_str());
                    cloud::list_dir(provider, list_cookie, &folder_for_thread, 1, true)
                        .ok()
                        .map(|mut listing| {
                            sort_cloud_items(&mut listing.items);
                            listing
                                .items
                                .into_iter()
                                .filter(|entry| !entry.is_dir && entry.is_video)
                                .collect::<Vec<_>>()
                        })
                        .filter(|list| !list.is_empty())
                } else {
                    None
                };
                let _ = sender.send(CloudOutcome::Stream(result, fetched_siblings));
            });
        if spawn.is_ok() {
            self.cloud_tasks[idx] = Some(CloudTask {
                generation,
                intent: CloudIntent::Resolve {
                    preference,
                    item,
                    folder_path,
                    folder_name,
                    siblings,
                    resume_ms,
                },
                receiver,
            });
        } else {
            self.cloud_panes[idx].resolving = None;
            self.cloud_panes[idx].error = Some(cloud::Error::Network);
        }
    }

    fn update_cloud_cookie(&mut self, provider: Provider, updated: Option<String>) {
        let Some(updated) = updated else {
            return;
        };
        if let Some(account) = match provider {
            Provider::Baidu => self.cloud_accounts.baidu.as_mut(),
            Provider::Quark => self.cloud_accounts.quark.as_mut(),
        } {
            if account.cookie != updated {
                account.cookie = updated;
                let _ = self.store.save_cloud_accounts(&self.cloud_accounts);
            }
        }
    }

    fn enqueue_cloud_thumbs(&mut self, provider: Provider) {
        let Some(cookie) = self.cloud_accounts.get(provider).map(|acc| acc.cookie.clone()) else {
            return;
        };
        let headers = cloud::thumb_headers(provider, &cookie);
        let thumbs: Vec<String> = self
            .cloud_pane(provider)
            .items
            .iter()
            .filter_map(|item| item.thumb.clone())
            .collect();
        for url in thumbs {
            self.posters.request(CoverJob {
                url,
                fallback: None,
                headers: headers.clone(),
                portrait: false,
            });
        }
    }

    fn finish_cloud(&mut self, provider: Provider, intent: CloudIntent, outcome: CloudOutcome) {
        let idx = provider_index(provider);
        match (intent, outcome) {
            (CloudIntent::List { append, page }, CloudOutcome::Listing(result)) => {
                self.cloud_panes[idx].loading = false;
                match result {
                    Ok(mut listing) => {
                        self.update_cloud_cookie(provider, listing.updated_cookie);
                        sort_cloud_items(&mut listing.items);
                        if append {
                            for item in listing.items {
                                if !self.cloud_panes[idx]
                                    .items
                                    .iter()
                                    .any(|existing| existing.id == item.id)
                                {
                                    self.cloud_panes[idx].items.push(item);
                                }
                            }
                        } else {
                            self.cloud_panes[idx].items = listing.items;
                        }
                        self.cloud_panes[idx].page = page;
                        self.cloud_panes[idx].has_more = listing.has_more;
                        self.cloud_panes[idx].loaded = true;
                        self.cloud_panes[idx].error = None;
                        self.enqueue_cloud_thumbs(provider);
                    }
                    Err(error) => {
                        self.cloud_panes[idx].error = Some(error);
                    }
                }
            }
            (CloudIntent::Search, CloudOutcome::Listing(result)) => {
                self.cloud_panes[idx].loading = false;
                match result {
                    Ok(mut listing) => {
                        self.update_cloud_cookie(provider, listing.updated_cookie);
                        sort_cloud_items(&mut listing.items);
                        self.cloud_panes[idx].items = listing.items;
                        self.cloud_panes[idx].has_more = false;
                        self.cloud_panes[idx].loaded = true;
                        self.cloud_panes[idx].error = None;
                        self.enqueue_cloud_thumbs(provider);
                    }
                    Err(error) => {
                        self.cloud_panes[idx].error = Some(error);
                    }
                }
            }
            (
                CloudIntent::Resolve {
                    preference,
                    item,
                    folder_path,
                    folder_name,
                    siblings,
                    resume_ms,
                },
                CloudOutcome::Stream(result, fetched_siblings),
            ) => {
                self.cloud_panes[idx].resolving = None;
                match result {
                    Ok(stream) => {
                        self.cloud_panes[idx].last_failed_resolve = None;
                        self.update_cloud_cookie(provider, stream.updated_cookie);
                        playback::diag_log(&format!(
                            "cloud-resolved provider={provider:?} quality={} host={} manifest={}",
                            stream.quality_label,
                            playback::sanitize_url_for_log(&stream.url),
                            stream.manifest.is_some()
                        ));
                        let label = cloud_label(provider, stream.quality, self.english);
                        let request = Request {
                            url: stream.url,
                            proxy: None,
                            headers: stream.headers,
                            manifest: stream.manifest,
                            profile: Profile::Cloud(stream.quality),
                        };
                        let source = PlaybackSource::Cloud {
                            provider,
                            preference,
                            item,
                            folder_path,
                            folder_name,
                            siblings: fetched_siblings.unwrap_or(siblings),
                        };
                        self.open_media(request, source, label, resume_ms);
                    }
                    Err(error) => {
                        if self.session_ui.advancing {
                            self.session_ui.advancing = false;
                            self.show_toast(if self.english { "Next episode unavailable" } else { "下一集暂不可用" });
                        }
                        playback::diag_log(&format!(
                            "cloud-resolve-err provider={provider:?} err={error:?}"
                        ));
                        self.cloud_panes[idx].error = Some(error);
                        self.cloud_panes[idx].last_failed_resolve = Some(FailedResolve {
                            preference,
                            item,
                            folder_path,
                            folder_name,
                            siblings,
                            resume_ms,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // -------------------- QR Login --------------------

    fn write_qr_png(&mut self, prefix: &str, bytes: &[u8]) -> Option<PathBuf> {
        let dir = self.store.qr_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(prefix) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        self.qr_seq += 1;
        let seq = self.qr_seq;
        let temp = dir.join(format!(".tmp-{prefix}-{seq}.png"));
        let final_path = dir.join(format!("{prefix}-{seq}.png"));
        if fs::write(&temp, bytes).is_err() {
            let _ = fs::remove_file(&temp);
            return None;
        }
        if fs::rename(&temp, &final_path).is_err() {
            let _ = fs::remove_file(&temp);
            return None;
        }
        Some(final_path)
    }

    fn start_qr_login(&mut self, provider: Provider) {
        if self.route != Route::QrLogin {
            self.qr_origin = self.route;
        }
        self.route = Route::QrLogin;
        self.qr_gen += 1;
        let generation = self.qr_gen;
        self.qr_state = Some(QrState {
            provider,
            token: None,
            initial_cookie: String::new(),
            png_path: None,
            phase: QrPhase::Starting,
            error: None,
            last_poll: Instant::now(),
            poll_inflight: false,
        });
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-qr-start".into())
            .spawn(move || {
                let _ = sender.send(QrOutcome::Started(cloud::qr_start(provider)));
            });
        if spawn.is_ok() {
            self.qr_task = Some(QrTask {
                generation,
                kind: QrTaskKind::Start,
                receiver,
            });
        } else if let Some(state) = self.qr_state.as_mut() {
            state.phase = QrPhase::Failed;
            state.error = Some(cloud::Error::Network);
        }
    }

    fn poll_qr_status(&mut self) {
        let Some(state) = self.qr_state.as_mut() else {
            return;
        };
        let Some(token) = state.token.clone() else {
            return;
        };
        let provider = state.provider;
        let initial_cookie = state.initial_cookie.clone();
        state.poll_inflight = true;
        state.last_poll = Instant::now();
        let generation = self.qr_gen;
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-qr-poll".into())
            .spawn(move || {
                let _ = sender.send(QrOutcome::Polled(cloud::qr_poll(
                    provider,
                    &token,
                    &initial_cookie,
                )));
            });
        if spawn.is_ok() {
            self.qr_task = Some(QrTask {
                generation,
                kind: QrTaskKind::Poll,
                receiver,
            });
        } else if let Some(state) = self.qr_state.as_mut() {
            state.poll_inflight = false;
        }
    }

    fn finish_qr_login(&mut self, secret: String) {
        let Some(state) = self.qr_state.as_mut() else {
            return;
        };
        let provider = state.provider;
        let initial_cookie = state.initial_cookie.clone();
        state.phase = QrPhase::Finishing;
        state.poll_inflight = false;
        let generation = self.qr_gen;
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-qr-finish".into())
            .spawn(move || {
                let _ = sender.send(QrOutcome::Finished(cloud::qr_finish(
                    provider,
                    &secret,
                    &initial_cookie,
                )));
            });
        if spawn.is_ok() {
            self.qr_task = Some(QrTask {
                generation,
                kind: QrTaskKind::Finish,
                receiver,
            });
        } else if let Some(state) = self.qr_state.as_mut() {
            state.phase = QrPhase::Failed;
            state.error = Some(cloud::Error::Network);
        }
    }

    fn handle_qr_outcome(&mut self, kind: QrTaskKind, outcome: QrOutcome) {
        match (kind, outcome) {
            (QrTaskKind::Start, QrOutcome::Started(Ok(started))) => {
                let png_path = self.write_qr_png("qr", &started.qr_png);
                if let Some(state) = self.qr_state.as_mut() {
                    state.token = Some(started.token);
                    state.initial_cookie = started.initial_cookie;
                    state.png_path = png_path;
                    state.phase = QrPhase::Waiting;
                    state.error = None;
                    state.last_poll = Instant::now();
                    state.poll_inflight = false;
                }
            }
            (QrTaskKind::Start, QrOutcome::Started(Err(error))) => {
                if let Some(state) = self.qr_state.as_mut() {
                    state.phase = QrPhase::Failed;
                    state.error = Some(error);
                }
            }
            (QrTaskKind::Poll, QrOutcome::Polled(result)) => {
                if let Some(state) = self.qr_state.as_mut() {
                    state.poll_inflight = false;
                    state.last_poll = Instant::now();
                }
                match result {
                    Ok(QrStatus::Waiting) => {}
                    Ok(QrStatus::Scanned) => {
                        if let Some(state) = self.qr_state.as_mut() {
                            state.phase = QrPhase::Scanned;
                        }
                    }
                    Ok(QrStatus::Expired) => {
                        if let Some(state) = self.qr_state.as_mut() {
                            state.phase = QrPhase::Expired;
                        }
                    }
                    Ok(QrStatus::Canceled) => {
                        if let Some(state) = self.qr_state.as_mut() {
                            state.phase = QrPhase::Canceled;
                        }
                    }
                    Ok(QrStatus::Confirmed(secret)) => {
                        self.finish_qr_login(secret);
                    }
                    Err(cloud::Error::Timeout | cloud::Error::Network) => {}
                    Err(error) => {
                        if let Some(state) = self.qr_state.as_mut() {
                            state.phase = QrPhase::Failed;
                            state.error = Some(error);
                        }
                    }
                }
            }
            (QrTaskKind::Finish, QrOutcome::Finished(Ok(account))) => {
                let Some(provider) = self.qr_state.as_ref().map(|state| state.provider) else {
                    return;
                };
                self.cloud_accounts.set(provider, Some(account));
                self.save_cloud_accounts();
                self.qr_state = None;
                self.qr_task = None;
                let english = self.english;
                self.cloud_pane_mut(provider).reset(english);
                self.tab = Tab::for_provider(provider);
                self.route = Route::Home;
                let pending = self
                    .pending_cloud_search
                    .take_if(|(target, _)| *target == provider);
                if let Some((_, query)) = pending {
                    self.search_cloud(provider, query);
                } else {
                    self.load_cloud_dir(provider, false);
                }
            }
            (QrTaskKind::Finish, QrOutcome::Finished(Err(error))) => {
                if let Some(state) = self.qr_state.as_mut() {
                    state.phase = QrPhase::Failed;
                    state.error = Some(error);
                }
            }
            _ => {}
        }
    }

    // -------------------- Companion --------------------

    fn open_companion(&mut self) {
        if self.route != Route::Companion {
            self.companion_origin = self.route;
        }
        self.route = Route::Companion;
        if self.companion.is_some() {
            return;
        }
        let has_baidu = self.cloud_accounts.baidu.is_some();
        let has_quark = self.cloud_accounts.quark.is_some();
        if let Some(server) = Companion::start(
            self.library.server.clone(),
            self.library.source_manifest.clone(),
            self.library.custom_sources.clone(),
            has_baidu,
            has_quark,
            self.english,
            self.store.playback_log_path(),
        ) {
            let png_path = self.write_qr_png("companion", &server.qr_png);
            self.companion = Some(CompanionState {
                server,
                png_path,
                messages: Vec::new(),
                verifying: Vec::new(),
            });
        }
    }

    fn close_companion(&mut self) {
        self.companion = None;
    }

    fn apply_companion_update(&mut self, update: ConfigUpdate) {
        let mut notes: Vec<(bool, String)> = Vec::new();
        if let Some(import) = update.videos {
            let result = self.import_videos(import.entries);
            let _ = import.reply.send(result);
            match result {
                Ok(count) => notes.push((false, if self.english { format!("Network videos updated: {count}") }
                    else { format!("新增或更新 {count} 条网络视频") })),
                Err(error) => notes.push((true, error.to_owned())),
            }
        }
        if let Some(server) = update.server {
            if server.is_empty() {
                self.library.server.clear();
                self.session = None;
                let _ = self.store.set_session(None);
                self.save();
                notes.push((
                    false,
                    if self.english {
                        "LibreTV server cleared".to_owned()
                    } else {
                        "已清空 LibreTV 服务地址".to_owned()
                    },
                ));
            } else if let Ok(origin) = api::server_url(&server) {
                if origin.as_str() != self.library.server {
                    self.session = None;
                    self.connected_sources = None;
                    let _ = self.store.set_session(None);
                }
                self.library.server = origin.to_string();
                self.save();
                notes.push((
                    false,
                    if self.english {
                        "LibreTV server saved".to_owned()
                    } else {
                        "已保存 LibreTV 服务地址".to_owned()
                    },
                ));
            } else {
                notes.push((
                    true,
                    if self.english {
                        "Invalid LibreTV server URL".to_owned()
                    } else {
                        "LibreTV 服务地址格式无效".to_owned()
                    },
                ));
            }
        }
        if let Some(manifest) = update.source_manifest {
            if manifest.is_empty() {
                self.library.source_manifest.clear();
                self.direct_sources.clear();
                self.reset_vod_home_state(true);
                self.save();
                if self.active_home_source().is_some() {
                    self.load_vod_home(true);
                } else {
                    self.ensure_hot_discover_loaded();
                }
            } else if let Some(url) = api::http_url(&manifest) {
                self.library.source_manifest = url.to_string();
                self.direct_sources.clear();
                self.save();
                self.start_media(MediaIntent::LoadManifest, None);
                notes.push((
                    false,
                    if self.english {
                        "Source JSON URL saved".to_owned()
                    } else {
                        "已保存直连片源地址".to_owned()
                    },
                ));
            } else {
                notes.push((
                    true,
                    if self.english {
                        "Invalid source JSON URL".to_owned()
                    } else {
                        "片源 JSON 地址格式无效".to_owned()
                    },
                ));
            }
        }
        if let Some(custom_sources) = update.custom_sources {
            let count = custom_sources.len();
            self.library.custom_sources = custom_sources;
            self.connected_sources = None;
            self.reset_vod_home_state(true);
            if count > 0 {
                let merged = self.direct_home_sources();
                let keep_existing = self
                    .library
                    .home_source_key
                    .as_deref()
                    .is_some_and(|key| merged.iter().any(|source| source.key == key));
                if !keep_existing {
                    self.library.home_source_key = None;
                }
            }
            self.save();
            if self.active_home_source().is_some() {
                self.load_vod_home(true);
            } else {
                self.ensure_hot_discover_loaded();
            }
            notes.push((
                false,
                if count > 0 {
                    if self.english {
                        format!("Saved {count} VOD sources; loading home catalog")
                    } else {
                        format!("已保存 {count} 个点播源，首页正在自动加载片库")
                    }
                } else if self.english {
                    "Custom VOD sources cleared".to_owned()
                } else {
                    "已清空自定义点播源".to_owned()
                },
            ));
        }
        if let Some(cookie) = update.baidu_cookie {
            self.spawn_cookie_verify(Provider::Baidu, cookie);
            notes.push((
                false,
                if self.english {
                    "Verifying Baidu cookie…".to_owned()
                } else {
                    "正在校验百度网盘 Cookie…".to_owned()
                },
            ));
        }
        if let Some(cookie) = update.quark_cookie {
            self.spawn_cookie_verify(Provider::Quark, cookie);
            notes.push((
                false,
                if self.english {
                    "Verifying Quark cookie…".to_owned()
                } else {
                    "正在校验夸克网盘 Cookie…".to_owned()
                },
            ));
        }
        if let Some(state) = self.companion.as_mut() {
            for item in notes {
                state.messages.push(item);
            }
            if state.messages.len() > 4 {
                let drain = state.messages.len() - 4;
                state.messages.drain(0..drain);
            }
        }
    }

    fn spawn_cookie_verify(&mut self, provider: Provider, cookie: String) {
        let (sender, receiver) = mpsc::channel();
        if std::thread::Builder::new()
            .name("libretv-verify".into())
            .spawn(move || {
                let _ = sender.send(cloud::verify_cookie(provider, &cookie));
            })
            .is_ok()
        {
            self.verify_tasks.push((provider, receiver));
            if let Some(state) = self.companion.as_mut() {
                if !state.verifying.contains(&provider) {
                    state.verifying.push(provider);
                }
            }
        }
    }

    // -------------------- LibreTV & Direct Sources --------------------

    fn start_media(&mut self, intent: MediaIntent, password: Option<String>) {
        self.notice = None;
        self.retry = None;
        self.media_gen += 1;
        let generation = self.media_gen;
        let server = self.library.server.clone();
        let manifest = self.library.source_manifest.clone();
        let custom_sources = self.library.custom_sources.clone();
        let cached_sources = self.direct_sources.clone();
        let session = self.session.clone();
        let english = self.english;
        let intent_for_thread = intent.clone();

        if matches!(intent, MediaIntent::Connect) {
            if api::server_url(&server).is_err() {
                self.set_error(api::Error::InvalidServer);
                return;
            }
        }
        if matches!(intent, MediaIntent::LoadManifest) {
            if api::http_url(&manifest).is_none() {
                self.set_error(api::Error::InvalidServer);
                return;
            }
        }

        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("libretv-media-api".into())
            .spawn(move || {
                let remote = run_media_intent(
                    &server,
                    &manifest,
                    custom_sources,
                    cached_sources,
                    session,
                    password,
                    english,
                    intent_for_thread,
                );
                let _ = sender.send(remote);
            });
        if spawn.is_ok() {
            self.media_task_busy = true;
            self.media_task = Some(MediaTask {
                generation,
                intent,
                receiver,
            });
        } else {
            self.set_error(api::Error::Network);
        }
    }

    fn finish_media(&mut self, intent: MediaIntent, remote: MediaRemote) {
        self.media_task_busy = false;
        if remote.session != self.session {
            self.session = remote.session;
            if self.store.set_session(self.session.as_ref()).is_err() {
                self.notice = Some((Notice::Save, None));
            }
        }
        match remote.data {
            Ok(MediaData::Connected(sources)) => {
                self.connected_sources = Some(sources);
            }
            Ok(MediaData::ManifestLoaded(sources)) => {
                let previous = self.active_home_source().map(|source| source.key);
                let count = sources.len();
                self.direct_sources = sources;
                self.connected_sources = Some(count);
                self.notice = Some((Notice::ManifestUpdated, None));
                if let Some(source) = self.active_home_source() {
                    if previous.as_deref() != Some(source.key.as_str()) {
                        self.reset_vod_home_state(false);
                        self.restore_cached_vod_home(&source.key);
                        self.load_vod_home(false);
                    } else if self.current_vod_page().is_none() && !self.vod_loading {
                        self.reset_vod_home_state(false);
                        self.load_vod_home(true);
                    }
                } else {
                    if previous.is_some() {
                        self.reset_vod_home_state(false);
                    }
                    self.ensure_hot_discover_loaded();
                }
            }
            Ok(MediaData::CustomSourcesTested { passed, total }) => {
                if passed > 0 {
                    self.connected_sources = Some(passed);
                    self.show_toast(if self.english {
                        format!("Tested: {passed}/{total} sources OK")
                    } else {
                        format!("测源完成：{passed} / {total} 个点播源可用")
                    });
                } else {
                    self.connected_sources = None;
                    self.notice = Some((Notice::AllSourcesFailed, None));
                }
            }
            Ok(MediaData::Results { search, sources }) => {
                if let Some(sources) = sources {
                    self.direct_sources = sources;
                }
                self.failures = search.failures.len();
                self.results = search.list;
                self.result_page = 0;
                if self.results.is_empty() && self.failures > 0 {
                    self.retry = Some(intent);
                    self.notice = Some((Notice::AllSourcesFailed, None));
                }
                self.enqueue_result_posters();
            }
            Ok(MediaData::Details { detail, sources, origin }) => {
                if let Some(sources) = sources {
                    self.direct_sources = sources;
                }
                if let MediaIntent::Details { film, resume, .. } = intent {
                    if let Some(url) = film.poster.as_deref() {
                        self.posters.request(CoverJob {
                            url: url.to_owned(),
                            fallback: None,
                            headers: Vec::new(),
                            portrait: true,
                        });
                    }
                    self.film = Some(film);
                    self.detail = Some(detail);
                    self.detail_source = Some(origin);
                    if let Some(resume) = resume {
                        self.resume_episode(resume);
                    }
                }
            }
            Err(error @ (api::Error::LoginRequired | api::Error::PasswordRejected)) => {
                self.retry = Some(intent);
                self.set_error(error);
                self.edit(Purpose::Password);
            }
            Err(error) => {
                self.retry = Some(intent);
                self.connected_sources = None;
                self.set_error(error);
                if matches!(self.retry, Some(MediaIntent::LoadManifest))
                    && self.active_home_source().is_none()
                {
                    self.ensure_hot_discover_loaded();
                }
            }
        }
    }

    fn enqueue_result_posters(&mut self) {
        let count = self.library.display.scale.results();
        let first = self.result_page * count;
        let end = (first + count).min(self.results.len());
        let urls: Vec<String> = self.results[first..end]
            .iter()
            .filter_map(|film| film.poster.clone())
            .collect();
        for url in urls {
            self.posters.request(CoverJob {
                url,
                fallback: None,
                headers: Vec::new(),
                portrait: true,
            });
        }
    }

    fn set_error(&mut self, error: api::Error) {
        self.notice = Some((Notice::Api, Some(error)));
    }

    fn edit(&mut self, purpose: Purpose) {
        let value = match purpose {
            Purpose::NetworkName(index) => self.library.network_videos.get(index)
                .map(|video| video.name.clone()).unwrap_or_default(),
            Purpose::Server => self.library.server.clone(),
            Purpose::Manifest => self.library.source_manifest.clone(),
            Purpose::Search => self.query.clone(),
            Purpose::BaiduSearch => self
                .cloud_pane(Provider::Baidu)
                .search_query
                .clone()
                .unwrap_or_default(),
            Purpose::QuarkSearch => self
                .cloud_pane(Provider::Quark)
                .search_query
                .clone()
                .unwrap_or_default(),
            _ => String::new(),
        };
        if purpose.supports_pinyin() && self.dictionary.is_none() {
            self.dictionary = Dictionary::load().ok();
        }
        let chinese = !self.english && self.dictionary.is_some();
        self.editor = Some(Editor::new(purpose, value, chinese));
    }

    fn trigger_media_search(&mut self, query: String) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.query = query.clone();
        self.route = Route::Results;
        self.results.clear();
        self.failures = 0;
        if !self.has_media_source() {
            self.notice = Some((Notice::NoMediaSource, None));
            return;
        }
        self.start_media(MediaIntent::Search(query), None);
    }

    fn submit(&mut self, purpose: Purpose, value: String) -> bool {
        match purpose {
            Purpose::NetworkName(index) => {
                let Some(name) = network::title(&value) else { return false };
                let Some(item) = self.library.network_videos.get_mut(index) else { return false };
                let previous = std::mem::replace(&mut item.name, name);
                if !self.save() {
                    self.library.network_videos[index].name = previous;
                    return false;
                }
            }
            Purpose::NetworkAddress => {
                let Ok(entries) = network::parse(&value) else {
                    self.notice = Some((Notice::BadUrl, None));
                    return false;
                };
                match self.import_videos(entries) {
                    Ok(0) => self.show_toast(if self.english { "Already saved" } else { "此链接已保存" }),
                    Ok(_) => self.show_toast(if self.english { "Video saved" } else { "已添加网络视频" }),
                    Err(message) => {
                        self.show_toast(message);
                        return false;
                    }
                }
            }
            Purpose::Pair => {
                if !self.pair(Some(&value)) {
                    self.show_toast(if self.english { "Invalid pairing code" } else { "配对码无效" });
                    return false;
                }
            }
            Purpose::Server => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.library.server.clear();
                    self.session = None;
                    self.connected_sources = None;
                    let _ = self.store.set_session(None);
                    self.notice = None;
                    self.save();
                    return true;
                }
                match api::server_url(trimmed) {
                    Ok(origin) => {
                        if origin.as_str() != self.library.server {
                            self.session = None;
                            self.connected_sources = None;
                            let _ = self.store.set_session(None);
                        }
                        self.library.server = origin.to_string();
                        self.notice = None;
                        if self.save() {
                            let intent = self.retry.take().unwrap_or(MediaIntent::Connect);
                            match intent {
                                MediaIntent::Connect => {
                                    self.route = Route::Home;
                                    self.tab = Tab::Settings;
                                }
                                MediaIntent::Search(_) => self.route = Route::Results,
                                MediaIntent::Details { .. } => self.route = Route::Details,
                                MediaIntent::LoadManifest | MediaIntent::TestCustomSources => {}
                            }
                            self.start_media(intent, None);
                        }
                    }
                    Err(error) => {
                        self.set_error(error);
                        return false;
                    }
                }
            }
            Purpose::Manifest => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.library.source_manifest.clear();
                    self.direct_sources.clear();
                    self.reset_vod_home_state(true);
                    self.save();
                    if self.active_home_source().is_some() {
                        self.load_vod_home(true);
                    } else {
                        self.ensure_hot_discover_loaded();
                    }
                    return true;
                }
                let Some(url) = api::http_url(trimmed) else {
                    self.notice = Some((Notice::BadUrl, None));
                    return false;
                };
                self.library.source_manifest = url.to_string();
                self.direct_sources.clear();
                self.notice = None;
                if self.save() {
                    self.start_media(MediaIntent::LoadManifest, None);
                }
            }
            Purpose::Password => {
                if value.is_empty() {
                    return false;
                }
                let intent = self.retry.take().unwrap_or(MediaIntent::Connect);
                self.start_media(intent, Some(value));
            }
            Purpose::Search => {
                let query = value.trim();
                if query.is_empty() || query.chars().count() > 80 {
                    return false;
                }
                self.trigger_media_search(query.to_owned());
            }
            Purpose::BaiduSearch => {
                let query = value.trim();
                if query.is_empty() || query.chars().count() > 80 {
                    return false;
                }
                self.route = Route::Home;
                self.tab = Tab::Baidu;
                self.search_cloud(Provider::Baidu, query.to_owned());
            }
            Purpose::QuarkSearch => {
                let query = value.trim();
                if query.is_empty() || query.chars().count() > 80 {
                    return false;
                }
                self.route = Route::Home;
                self.tab = Tab::Quark;
                self.search_cloud(Provider::Quark, query.to_owned());
            }
            Purpose::Address => {
                let Some(url) = api::http_url(&value) else {
                    self.notice = Some((Notice::BadUrl, None));
                    return false;
                };
                let label = if self.english {
                    "Direct stream"
                } else {
                    "直连视频"
                };
                self.open_media(
                    Request {
                        url,
                        proxy: None,
                        headers: Vec::new(),
                        manifest: None,
                        profile: Profile::Vod(self.screen_quality),
                    },
                    PlaybackSource::Direct,
                    label.to_owned(),
                    0,
                );
            }
        }
        true
    }

    fn open_details(
        &mut self,
        film: Film,
        resume: Option<ResumeEpisode>,
        favorite_source: Option<FavoriteSource>,
    ) {
        self.detail_origin = self.route;
        self.route = Route::Details;
        if let Some(url) = film.poster.as_deref() {
            self.posters.request(CoverJob {
                url: url.to_owned(),
                fallback: None,
                headers: Vec::new(),
                portrait: true,
            });
        }
        self.film = Some(film.clone());
        self.detail = None;
        self.detail_source = None;
        self.episode_page = 0;
        self.start_media(MediaIntent::Details { film, resume, favorite_source }, None);
    }

    fn resume_episode(&mut self, resume: ResumeEpisode) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let (key, position_ms) = match resume {
            ResumeEpisode::Recent { key, position_ms } => (Some(key), position_ms),
            ResumeEpisode::Favorite(saved) => {
                (saved.resolve(&detail.episodes).map(|episode| episode.key), 0)
            }
        };
        if let Some(index) = detail.episodes.iter().position(|episode| Some(episode.key) == key) {
            self.episode_page = index / self.library.display.scale.episodes();
            self.play_episode(detail.episodes[index].key, position_ms);
        } else {
            self.notice = Some((Notice::EpisodeMissing, None));
        }
    }

    fn episode(&self, key: usize) -> Option<&Episode> {
        self.detail
            .as_ref()?
            .episodes
            .iter()
            .find(|episode| episode.key == key)
    }

    fn play_episode(&mut self, key: usize, start_ms: u64) {
        let Some(film) = self.film.clone() else {
            return;
        };
        let Some(episode) = self.episode(key).cloned() else {
            self.notice = Some((Notice::EpisodeMissing, None));
            return;
        };
        let url = episode.url.clone();
        let proxy = if self.library.proxy
            && matches!(&self.detail_source, Some(FavoriteSource::LibreTv(_)))
        {
            let Ok(server) = api::server_url(&self.library.server) else {
                self.set_error(api::Error::InvalidServer);
                return;
            };
            let Some(session) = self.session.clone() else {
                self.notice = Some((Notice::ProxyWithoutSession, None));
                return;
            };
            Some((server, session))
        } else {
            None
        };
        let label = ui::episode_title(&episode, self.english);
        let source = PlaybackSource::Film {
            server_key: self.active_server_key(),
            film,
            episode: episode.key,
            queue: self.detail.as_ref().map(|detail| detail.episodes.clone()).unwrap_or_default().into(),
        };
        self.open_media(
            Request {
                url,
                proxy,
                headers: Vec::new(),
                manifest: None,
                profile: Profile::Vod(self.screen_quality),
            },
            source,
            label,
            start_ms,
        );
    }

    fn open_media(
        &mut self,
        request: Request,
        source: PlaybackSource,
        label: String,
        start_ms: u64,
    ) {
        if self.active.is_some() {
            self.record();
        }
        let advancing = std::mem::take(&mut self.session_ui.advancing);
        if !advancing {
            self.session_ui.mode = session::Mode::Full;
            self.session_ui.picture_focus = false;
        }
        self.session_ui.end_item();
        if self.route != Route::Playback && self.session_ui.mode == session::Mode::Full {
            self.play_origin = self.route;
        }
        if self.session_ui.mode == session::Mode::Full {
            self.route = Route::Playback;
        }
        self.notice = None;
        self.active = None;
        self.active = Some(Active {
            switching: None,
            unavailable: Vec::new(),
            quality_error: None,
            discovery: None,
            cast: None,
            pending: None,
            options: options::Options::new(request.url.to_file_path().ok().as_deref()),
            media: Playback::open(request.clone(), start_ms),
            request,
            source,
            label,
            last_saved: Instant::now(),
            hud_started: Some(Instant::now()),
            hud_timeout: self.library.display.timeout(),
            hud_was_shown: true,
            drawer_open: false,
            drawer_tab: 0,
            auto_next_at: None,
            last_countdown_sec: None,
        });
    }

    fn switch_quality(&mut self, choice: Option<cloud::Quality>) {
        let Some(active) = self.active.as_mut() else { return };
        let PlaybackSource::Cloud { provider, item, preference, .. } = &active.source else { return };
        if active.switching.is_some() || active.cast.is_some() { return; }
        if choice == *preference && active.media.error.is_none() {
            active.drawer_open = false;
            return;
        }
        let Some(account) = self.cloud_accounts.get(*provider) else { return };
        let cookie = account.cookie.clone();
        let provider = *provider;
        let item = item.clone();
        let screen = self.screen_quality;
        let (sender, receiver) = mpsc::channel();
        active.switching = Some(QualitySwitch { preference: choice, receiver });
        active.quality_error = None;
        std::thread::spawn(move || {
            let _ = sender.send(cloud::resolve_stream(provider, &cookie, &item, choice, screen));
        });
    }

    fn poll_quality(&mut self) -> bool {
        let Some(active) = self.active.as_mut() else { return false };
        let Some(task) = &active.switching else { return false };
        let choice = task.preference;
        let result = match task.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => Err(cloud::Error::Network),
            Err(mpsc::TryRecvError::Empty) => return false,
        };
        active.switching = None;
        let PlaybackSource::Cloud { provider, preference, .. } = &mut active.source else { return false };
        if active.cast.is_some() || active.media.ended() { return true; }
        let provider = *provider;
        match result {
            Ok(stream) => {
                *preference = choice;
                active.label = cloud_label(provider, stream.quality, self.english);
                self.session_ui.end_item();
                active.change_stream(Request {
                    url: stream.url, headers: stream.headers, manifest: stream.manifest,
                    proxy: None, profile: Profile::Cloud(stream.quality),
                });
                self.update_cloud_cookie(provider, stream.updated_cookie);
            }
            Err(error) => {
                if let (Some(quality), cloud::Error::NotPlayable) = (choice, error) {
                    active.unavailable.push(quality);
                }
                active.quality_error = Some(format!("{} · {}",
                    cloud::Quality::label(choice, self.english),
                    ui::cloud_error_text(self.english, error)));
            }
        }
        true
    }

    fn retry_playback(&mut self, with_proxy: bool) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        if !with_proxy {
            if let PlaybackSource::Cloud {
                provider,
                preference,
                item,
                folder_path,
                folder_name,
                siblings,
            } = &active.source
            {
                let provider = *provider;
                let item = item.clone();
                let folder_path = folder_path.clone();
                let folder_name = folder_name.clone();
                let siblings = siblings.clone();
                let position_ms = active.media.retry_position();
                let preference = *preference;
                self.active = None;
                self.route = Route::Home;
                self.tab = Tab::for_provider(provider);
                self.resolve_cloud_video(
                    provider,
                    item,
                    folder_path,
                    folder_name,
                    siblings,
                    position_ms,
                    preference,
                );
                return;
            }
        }
        let mut request = active.request.clone();
        if with_proxy {
            let Ok(server) = api::server_url(&self.library.server) else {
                self.set_error(api::Error::InvalidServer);
                return;
            };
            let Some(session) = self.session.clone() else {
                self.notice = Some((Notice::ProxyWithoutSession, None));
                return;
            };
            request.proxy = Some((server, session));
        }
        let start_ms = active.media.retry_position();
        if let Some(active) = self.active.as_mut() {
            active.media.stop();
            active.request = request.clone();
            active.media = Playback::open(request, start_ms);
            active.last_saved = Instant::now();
            active.show_hud();
            active.hud_was_shown = true;
            active.drawer_open = false;
            active.auto_next_at = None;
            active.last_countdown_sec = None;
        }
    }

    fn replay_video(&mut self) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        if let PlaybackSource::Cloud {
            provider,
            preference,
            item,
            folder_path,
            folder_name,
            siblings,
        } = &active.source
        {
            let provider = *provider;
            let item = item.clone();
            let folder_path = folder_path.clone();
            let folder_name = folder_name.clone();
            let siblings = siblings.clone();
            let preference = *preference;
            self.active = None;
            self.route = Route::Home;
            self.tab = Tab::for_provider(provider);
            self.resolve_cloud_video(provider, item, folder_path, folder_name, siblings, 0, preference);
            return;
        }
        let request = active.request.clone();
        if let Some(active) = self.active.as_mut() {
            active.media.stop();
            active.media = Playback::open(request, 0);
            active.last_saved = Instant::now();
            active.show_hud();
            active.hud_was_shown = true;
            active.drawer_open = false;
            active.auto_next_at = None;
            active.last_countdown_sec = None;
        }
    }

    fn play_next_video(&mut self) {
        if let Some(index) = self.active.as_ref().and_then(|active| active.adjacent(1)) {
            self.change_item(index);
        }
    }

    fn play_local(&mut self, queue: local::Queue, resume: bool) {
        let Some(item) = queue.files.get(queue.index) else { return };
        if !local::allowed(&item.path, &local::roots()) || !item.path.is_file() || !local::supported(&item.path) {
            self.show_toast(if self.english { "File unavailable" } else { "文件已移除或存储卡不可用" });
            self.session_ui.advancing = false;
            return;
        }
        let Ok(url) = url::Url::from_file_path(&item.path) else { return };
        let position = if resume { self.library.local_progress.get(&item.id).copied().unwrap_or(0) } else { 0 };
        let label = item.name();
        let request = Request { url, proxy: None, headers: vec![], manifest: None, profile: Profile::Direct };
        self.open_media(request, PlaybackSource::Local(queue), label, position);
    }

    fn change_item(&mut self, index: usize) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        match &active.source {
            PlaybackSource::Local(queue) => {
                let item = local::Queue { files: queue.files.clone(), index };
                self.session_ui.advancing = true;
                self.play_local(item, false);
            }
            PlaybackSource::Film { film, server_key, queue, .. } => {
                let Some(episode) = queue.get(index) else { return };
                let source = PlaybackSource::Film {
                    film: film.clone(),
                    server_key: server_key.clone(),
                    queue: queue.clone(),
                    episode: episode.key,
                };
                let mut request = active.request.clone();
                request.url = episode.url.clone();
                request.profile = Profile::Vod(self.screen_quality);
                request.manifest = match active.prepared(index) {
                    Some(prepare::Prepared::Manifest(text)) => Some(text),
                    _ => None,
                };
                let label = ui::episode_title(episode, self.english);
                self.session_ui.advancing = true;
                self.open_media(request, source, label, 0);
            }
            PlaybackSource::Cloud {
                provider,
                preference,
                folder_path,
                folder_name,
                siblings,
                ..
            } => {
                let next = siblings.get(index).cloned();
                if let Some(next_item) = next {
                    let provider = *provider;
                    let preference = *preference;
                    let folder_path = folder_path.clone();
                    let folder_name = folder_name.clone();
                    let siblings = siblings.clone();
                    if let Some(prepare::Prepared::Cloud(stream)) = active.prepared(index) {
                        self.session_ui.advancing = true;
                        self.finish_cloud(provider, CloudIntent::Resolve {
                            preference,
                            item: next_item, folder_path, folder_name, siblings, resume_ms: 0,
                        }, CloudOutcome::Stream(Ok(stream), None));
                        return;
                    }
                    self.record();
                    self.session_ui.advancing = true;
                    if let Some(active) = self.active.as_mut() {
                        active.auto_next_at = None;
                        if !active.media.paused { active.media.toggle(); }
                    }
                    self.resolve_cloud_video(
                        provider,
                        next_item,
                        folder_path,
                        folder_name,
                        siblings,
                        0,
                        preference,
                    );
                }
            }
            PlaybackSource::Direct | PlaybackSource::Network => {}
        }
    }

    fn record(&mut self) {
        self.record_inner(false);
    }

    fn record_async(&mut self) {
        self.record_inner(true);
    }

    fn record_inner(&mut self, async_save: bool) {
        if self.session_ui.private {
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if !active.media.can_persist() {
            return;
        }
        let duration_ms = active.media.duration().unwrap_or(0);
        let position_ms = if let Some(cast) = &active.cast {
            cast.at
        } else if active.media.ended() {
            0
        } else {
            active.media.position().unwrap_or(0)
        };
        active.last_saved = Instant::now();
        let updated = match &active.source {
            PlaybackSource::Local(queue) => {
                let id = &queue.files[queue.index].id;
                self.library.clock.local(id);
                self.library.local_progress.insert(id.clone(), position_ms);
                true
            }
            PlaybackSource::Film {
                server_key,
                film,
                episode,
                ..
            } => {
                self.library.record(Watch {
                    server: server_key.clone(),
                    film: film.clone(),
                    episode: *episode,
                    position_ms,
                    duration_ms,
                });
                true
            }
            PlaybackSource::Cloud {
                provider,
                item,
                folder_path,
                folder_name,
                ..
            } => {
                self.library.record_cloud(CloudWatch {
                    provider: *provider,
                    item: item.clone(),
                    folder_path: folder_path.clone(),
                    folder_name: folder_name.clone(),
                    position_ms,
                    duration_ms,
                });
                true
            }
            PlaybackSource::Network => {
                if duration_ms == 0 || !active.media.seekable() { return; }
                let Some(video) = self.library.network_videos.iter_mut()
                    .find(|item| item.url == active.request.url) else { return };
                video.position_ms = position_ms;
                true
            }
            PlaybackSource::Direct => false,
        };
        if updated {
            if async_save {
                self.store.save_async(self.library.clone());
            } else {
                let _ = self.store.save(&self.library);
            }
        }
    }
}

impl rayui::App for App {
    type Msg = Msg;

    fn theme(&self) -> rayui::prelude::Theme {
        ui::app_theme()
    }

    fn zoom(&self) -> f32 {
        match self.display_edit {
            Some((display::Field::Controls, draft)) => draft.hud(),
            Some((_, draft)) => draft.scale,
            None if self.route == Route::Playback => self.library.display.hud(),
            None => self.library.display.scale,
        }.factor()
    }

    fn title(&self) -> String {
        app_name(self.english).into()
    }

    fn sounds(&self) -> bool {
        false
    }

    fn view(&self) -> rayui::prelude::Element<Msg> {
        ui::view(self)
    }

    fn update(&mut self, message: Msg, _cx: &mut Cx) {
        if self.session_ui.dark.is_some() {
            self.session_ui.wake();
            return;
        }
        match message {
            Msg::ChangeView(mode) => self.switch_view(mode),
            Msg::FocusPicture => self.session_ui.picture_focus = !self.session_ui.picture_focus,
            Msg::Back if self.session_ui.picture_focus => self.session_ui.picture_focus = false,
            Msg::Stop => self.stop_session(),
            Msg::QueueItem(index) => self.change_item(index),
            Msg::AdjustOption(key, delta) => {
                if let Some(active) = &mut self.active {
                    if !active.options.change(key, delta, &mut active.media) {
                        self.show_toast(if self.english { "Unavailable for this stream" } else { "当前视频不支持此操作" });
                    }
                }
            }
            Msg::Browse(path, recursive) => {
                if recursive && !(self.local.recursive && self.local.directory == path) {
                    self.library.local_root = path.clone();
                    self.save();
                }
                self.local.browse(path, recursive, &self.store);
            }
            Msg::LocalPage(delta) => {
                let pages = self.local.groups.len().div_ceil(24);
                self.local.page = change_page(self.local.page, delta, pages);
            }
            Msg::LocalGroup(index) => {
                if let Some(group) = self.local.groups.get(index) {
                    self.local.group = Some(index);
                    self.local.season = self.local.seasons(index).first().copied();
                    if group.len() == 1 { self.local.details = group.first().copied(); }
                }
            }
            Msg::LocalSeason(season) => self.local.season = Some(season),
            Msg::LocalDetails(index) => self.local.details = Some(index),
            Msg::FilterLocal => {
                use local::Filter;
                self.local.filter = match self.local.filter {
                    Filter::All => Filter::Movies,
                    Filter::Movies => Filter::Series,
                    Filter::Series => Filter::Animation,
                    Filter::Animation => Filter::Recent,
                    Filter::Recent => Filter::All,
                };
                self.local.page = 0;
                self.local.regroup();
            }
            Msg::SaveOffline => self.save_offline(),
            Msg::OpenCache => self.open_cache(),
            Msg::CacheSelect(index) => self.toggle_cached_episode(index),
            Msg::CachePage(delta) => {
                if let Some(picker) = self.episode_cache.picker.as_mut() {
                    let pages = picker.episodes.len().div_ceil(self.library.display.scale.results());
                    picker.page = change_page(picker.page, delta, pages);
                }
            }
            Msg::CacheSubmit => self.submit_episode_cache(),
            Msg::CacheLocation => self.episode_cache.choose_folder(),
            Msg::CacheDirectory(directory) => self.set_episode_folder(directory),
            Msg::CacheLibrary => self.open_cache_library(),
            Msg::CheckUpdates => self.check_updates(true),
            Msg::CancelSync => self.transfer = None,
            Msg::HostSync => {
                if !self.pair(None) {
                    self.show_toast(if self.english { "Connect to Wi-Fi first" } else { "请先连接局域网" });
                }
            }
            Msg::SearchTvs => self.discover_tvs(),
            Msg::PlayerShortcut(delta) => {
                if delta > 0 {
                    self.discover_tvs();
                } else if self.active.as_ref().is_some_and(Active::is_film) {
                    self.open_cache();
                }
            }
            Msg::CastTo(peer) => {
                if self.active.as_ref().and_then(|active| active.discovery.as_ref())
                    .is_some_and(|search| search.devices.iter().any(|tv| tv.peer == peer)) {
                    self.start_cast(peer);
                }
            }
            Msg::ReturnCast => self.finish_cast(true),
            Msg::PlayLocal(index, resume) => {
                if let Some(queue) = self.local.queue(index) {
                    self.play_local(queue, resume);
                }
            }
            Msg::PreviousVideo => {
                if let Some(index) = self.active.as_ref().and_then(|active| active.adjacent(-1)) {
                    self.change_item(index);
                }
            }
            Msg::Private => {
                if !self.session_ui.private { self.record(); }
                self.session_ui.private = !self.session_ui.private;
                playback::set_private(self.session_ui.private);
                self.session_ui.end_item();
            }
            Msg::Timer => {
                self.session_ui.timer = self.session_ui.timer.step(Instant::now());
            }
            Msg::ScreenOff => {
                if let Some(active) = &mut self.active { active.drawer_open = false; }
                if self.session_ui.screen_off().is_err() {
                    self.show_toast(if self.english { "Screen control unavailable" } else { "当前系统不支持息屏" });
                }
            }
            Msg::EditDisplay(field) => self.display_edit = Some((field, self.library.display)),
            Msg::AdjustDisplay(delta) => {
                if let Some((field, draft)) = self.display_edit.as_mut() {
                    draft.step(*field, delta);
                }
            }
            Msg::Back if self.display_edit.is_some() => self.display_edit = None,
            Msg::SaveDisplay => {
                if let Some((_, draft)) = self.display_edit {
                    let old = std::mem::replace(&mut self.library.display, draft);
                    if self.save() {
                        self.result_page = self.result_page * old.scale.results() / draft.scale.results();
                        self.episode_page = self.episode_page * old.scale.episodes() / draft.scale.episodes();
                        if let Some(active) = &mut self.active {
                            active.hud_timeout = draft.timeout();
                        }
                        self.display_edit = None;
                    } else {
                        self.library.display = old;
                    }
                }
            }
            Msg::Back if self.episode_cache.picker.is_some() => {
                self.episode_cache.back();
                if let Some(active) = self.active.as_mut() { active.show_hud(); }
            }
            Msg::NetworkVideos => self.route = Route::Network,
            Msg::PlayNetwork(index) => self.play_network(index),
            Msg::StarNetwork(index) => self.edit_network(index, false),
            Msg::DeleteNetwork(index) => self.route = Route::DeleteVideo(index),
            Msg::ConfirmDeleteNetwork(index) => self.edit_network(index, true),
            Msg::Back => match self.route {
                Route::Network => self.route = Route::Home,
                Route::DeleteVideo(_) => self.route = Route::Network,
                Route::Home => {
                    if self.home_source_picker_open {
                        self.home_source_picker_open = false;
                    } else if self.rail_expanded {
                        self.rail_expanded = false;
                    } else if self.tab == Tab::Baidu && self.cloud_pane(Provider::Baidu).can_go_up()
                    {
                        self.cloud_up(Provider::Baidu);
                    } else if self.tab == Tab::Quark
                        && self.cloud_pane(Provider::Quark).can_go_up()
                    {
                        self.cloud_up(Provider::Quark);
                    } else if self.tab == Tab::Local && self.local.back(&self.store) {
                        self.notice = None;
                    } else if self.tab != Tab::Discover {
                        self.tab = Tab::Discover;
                        self.notice = None;
                        self.enqueue_discover_covers(self.category);
                    }
                }
                Route::PosterDetail => {
                    self.route = Route::Home;
                    self.notice = None;
                }
                Route::QrLogin => {
                    self.qr_gen += 1;
                    self.qr_state = None;
                    self.qr_task = None;
                    self.pending_cloud_search = None;
                    self.route = self.qr_origin;
                }
                Route::Companion => {
                    self.close_companion();
                    self.route = self.companion_origin;
                }
                Route::Results => {
                    self.media_task = None;
                    self.media_task_busy = false;
                    self.route = Route::Home;
                    self.notice = None;
                }
                Route::Details => {
                    self.media_task = None;
                    self.media_task_busy = false;
                    self.route = self.detail_origin;
                    self.notice = None;
                }
                Route::Playback => {
                    if let Some(active) = self.active.as_mut() {
                        if active.discovery.take().is_some() {
                            active.show_hud();
                            return;
                        }
                        if active.drawer_open {
                            active.switching = None;
                            active.drawer_open = false;
                            active.show_hud();
                            return;
                        }
                    }
                    self.stop_session();
                }
            },
            Msg::Tab(tab) => {
                self.home_source_picker_open = false;
                self.rail_expanded = false;
                self.tab = tab;
                if tab == Tab::Favorites { self.check_updates(false); }
                self.route = Route::Home;
                self.notice = None;
                match tab {
                    Tab::Discover => {
                        if self.is_vod_home_active() {
                            if let Some(items) =
                                self.current_vod_page().map(|page| page.items.clone())
                            {
                                self.enqueue_vod_covers(&items);
                            } else if !self.vod_loading {
                                self.load_vod_home(false);
                            }
                        } else {
                            self.ensure_hot_discover_loaded();
                        }
                    }
                    Tab::Baidu => self.ensure_cloud_loaded(Provider::Baidu),
                    Tab::Quark => self.ensure_cloud_loaded(Provider::Quark),
                    Tab::Favorites | Tab::Recent => self.enqueue_favorite_and_recent_covers(),
                    Tab::Local => self.local.refresh(&self.store),
                    Tab::Settings => {}
                }
            }
            Msg::TabDelta(delta) => {
                let count = 7isize;
                let next = (self.tab.index() as isize + isize::from(delta)).rem_euclid(count) as usize;
                let target = Tab::from_index(next);
                self.home_source_picker_open = false;
                self.tab = target;
                if target == Tab::Favorites { self.check_updates(false); }
                self.route = Route::Home;
                self.notice = None;
                match target {
                    Tab::Discover => {
                        if self.is_vod_home_active() {
                            if let Some(items) =
                                self.current_vod_page().map(|page| page.items.clone())
                            {
                                self.enqueue_vod_covers(&items);
                            } else if !self.vod_loading {
                                self.load_vod_home(false);
                            }
                        } else {
                            self.ensure_hot_discover_loaded();
                        }
                    }
                    Tab::Baidu => self.ensure_cloud_loaded(Provider::Baidu),
                    Tab::Quark => self.ensure_cloud_loaded(Provider::Quark),
                    Tab::Favorites | Tab::Recent => self.enqueue_favorite_and_recent_covers(),
                    Tab::Local => self.local.refresh(&self.store),
                    Tab::Settings => {}
                }
            }
            Msg::ToggleRail => {
                self.rail_expanded = !self.rail_expanded;
            }
            Msg::SelectCategory(category) => self.select_hot_category(category),
            Msg::OpenHomeSources => {
                self.home_source_picker_open = self.route == Route::Home
                    && self.tab == Tab::Discover
                    && self.active_home_source().is_some();
            }
            Msg::CloseHomeSources => self.home_source_picker_open = false,
            Msg::SelectHomeSource(key) => self.select_home_source(key),
            Msg::SelectVodCategory(category_id) => self.select_vod_category(category_id),
            Msg::VodPageDelta(delta) => {
                let target_page = if delta < 0 {
                    self.vod_page.saturating_sub(1).max(1)
                } else {
                    let max_page = self
                        .current_vod_page()
                        .map(|page| page.page_count.max(1))
                        .unwrap_or(self.vod_page);
                    self.vod_page.saturating_add(1).min(max_page)
                };
                if target_page == self.vod_page {
                    return;
                }
                self.vod_gen += 1;
                self.vod_task = None;
                self.vod_loading = false;
                self.vod_error = None;
                self.vod_page = target_page;
                if let Some(items) = self.current_vod_page().map(|page| page.items.clone()) {
                    self.enqueue_vod_covers(&items);
                } else {
                    self.load_vod_home(false);
                }
            }
            Msg::OpenVodCard(index) => self.open_vod_card(index),
            Msg::RefreshDiscover => {
                self.posters.clear_failed();
                if let Some(source) = self.active_home_source() {
                    self.vod_empty_categories.remove(&source.key);
                    self.vod_pages.retain(|(key, _, _), page| {
                        key != &source.key || !page.has_no_titles()
                    });
                    self.load_vod_home(true);
                } else {
                    self.discover_fetched.remove(&self.category);
                    self.load_discover(self.category);
                }
            }
            Msg::OpenPoster(index) => {
                if let Some(poster) = self.current_posters().get(index).cloned() {
                    self.posters.request(CoverJob {
                        url: poster.cover.clone(),
                        fallback: poster.cover_fallback.clone(),
                        headers: Vec::new(),
                        portrait: true,
                    });
                    self.selected_poster = Some(poster);
                    self.notice = None;
                    self.route = Route::PosterDetail;
                }
            }
            Msg::SearchPosterMedia => {
                if let Some(poster) = self.selected_poster.as_ref() {
                    let title = poster.title.clone();
                    self.trigger_media_search(title);
                }
            }
            Msg::SearchPosterCloud(provider) => {
                if let Some(poster) = self.selected_poster.as_ref() {
                    let title = poster.title.clone();
                    if self.cloud_accounts.get(provider).is_some() {
                        self.route = Route::Home;
                        self.tab = Tab::for_provider(provider);
                        self.search_cloud(provider, title);
                    } else {
                        self.pending_cloud_search = Some((provider, title));
                        self.start_qr_login(provider);
                    }
                }
            }
            Msg::SearchQueryInCloud(provider) => {
                let query = self.query.trim().to_owned();
                if self.cloud_accounts.get(provider).is_some() {
                    self.route = Route::Home;
                    self.tab = Tab::for_provider(provider);
                    if query.is_empty() {
                        self.ensure_cloud_loaded(provider);
                    } else {
                        self.search_cloud(provider, query);
                    }
                } else {
                    if !query.is_empty() {
                        self.pending_cloud_search = Some((provider, query));
                    }
                    self.start_qr_login(provider);
                }
            }
            Msg::StartQrLogin(provider) => self.start_qr_login(provider),
            Msg::RefreshQr => {
                if let Some(provider) = self.qr_state.as_ref().map(|state| state.provider) {
                    self.start_qr_login(provider);
                }
            }
            Msg::CloudOpen(provider, index) => {
                let item = self.cloud_pane(provider).items.get(index).cloned();
                let Some(item) = item else {
                    return;
                };
                if item.is_dir {
                    let pane = self.cloud_pane_mut(provider);
                    let folder_id = match provider {
                        Provider::Baidu => item.path.clone(),
                        Provider::Quark => item.id.clone(),
                    };
                    pane.search_query = None;
                    pane.stack.push(CloudFolder {
                        id_or_path: folder_id,
                        label: item.name,
                    });
                    pane.items.clear();
                    pane.loaded = false;
                    self.load_cloud_dir(provider, false);
                } else if item.is_video {
                    let pane = self.cloud_pane(provider);
                    let folder = pane.current_folder().clone();
                    let siblings = pane.video_siblings();
                    let resume_ms = self
                        .library
                        .cloud_history
                        .iter()
                        .find(|entry| entry.provider == provider && entry.item.id == item.id)
                        .map_or(0, |entry| entry.position_ms);
                    self.resolve_cloud_video(
                        provider,
                        item,
                        folder.id_or_path,
                        folder.label,
                        siblings,
                        resume_ms,
                        self.library.cloud_quality,
                    );
                }
            }
            Msg::CloudUp(provider) => self.cloud_up(provider),
            Msg::CloudRefresh(provider) => {
                self.posters.clear_failed();
                let query = self.cloud_pane(provider).search_query.clone();
                if let Some(query) = query {
                    self.search_cloud(provider, query);
                } else {
                    self.load_cloud_dir(provider, false);
                }
            }
            Msg::DefaultQuality(step) => {
                let previous = self.library.cloud_quality;
                self.library.cloud_quality = cloud::Quality::cycle(previous, step);
                if !self.save() { self.library.cloud_quality = previous; }
            }
            Msg::SwitchQuality(preference) => self.switch_quality(preference),
            Msg::SwitchVariant(variant) => {
                if let Some(active) = self.active.as_mut().filter(|active| !active.is_cloud() && active.cast.is_none()) {
                    let mut request = active.request.clone();
                    request.profile = variant.map(Profile::Variant).unwrap_or(Profile::Vod(self.screen_quality));
                    if active.request.profile != request.profile || active.media.error.is_some() {
                        self.session_ui.end_item();
                        active.change_stream(request);
                    } else {
                        active.drawer_open = false;
                    }
                }
            }
            Msg::CloudRetryResolve(provider) | Msg::CloudFallback(provider, _) => {
                if let Some(failed) = self.cloud_pane_mut(provider).last_failed_resolve.take() {
                    self.resolve_cloud_video(
                        provider,
                        failed.item,
                        failed.folder_path,
                        failed.folder_name,
                        failed.siblings,
                        failed.resume_ms,
                        match message {
                            Msg::CloudFallback(_, choice) => choice,
                            _ => failed.preference,
                        },
                    );
                } else {
                    self.load_cloud_dir(provider, false);
                }
            }
            Msg::CloudNextPage(provider) => {
                if self.cloud_pane(provider).has_more && !self.cloud_pane(provider).loading {
                    self.load_cloud_dir(provider, true);
                }
            }
            Msg::CloudEditSearch(provider) => {
                let purpose = match provider {
                    Provider::Baidu => Purpose::BaiduSearch,
                    Provider::Quark => Purpose::QuarkSearch,
                };
                self.edit(purpose);
            }
            Msg::CloudSignOut(provider) => {
                self.cloud_accounts.set(provider, None);
                self.save_cloud_accounts();
                let english = self.english;
                self.cloud_pane_mut(provider).reset(english);
                self.notice = Some((Notice::CloudSignedOut(provider), None));
            }
            Msg::ToggleCloudGrid => {
                self.library.cloud_grid = !self.library.cloud_grid;
                self.save();
            }
            Msg::ToggleCloudVideoOnly => {
                self.library.cloud_video_only = !self.library.cloud_video_only;
                self.save();
                for provider in [Provider::Baidu, Provider::Quark] {
                    if self.cloud_pane(provider).loaded {
                        self.load_cloud_dir(provider, false);
                    }
                }
            }
            Msg::OpenCompanion => self.open_companion(),
            Msg::Edit(purpose) => {
                self.notice = None;
                self.edit(purpose);
            }
            Msg::Type(message) => {
                let event = self
                    .editor
                    .as_mut()
                    .and_then(|editor| editor.key(message, self.dictionary.as_ref()));
                match event {
                    Some(KeyboardEvent::Submit(value)) => {
                        if let Some(purpose) = self.editor.as_ref().map(|editor| editor.purpose) {
                            if self.submit(purpose, value) {
                                self.editor = None;
                            }
                        }
                    }
                    Some(KeyboardEvent::Cancel) => {
                        self.editor = None;
                    }
                    None => {}
                }
            }
            Msg::Commit(character) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.commit(character);
                }
            }
            Msg::Candidates(delta) => {
                if let Some(editor) = self.editor.as_mut() {
                    let count = editor.candidates(self.dictionary.as_ref()).len();
                    let pages = count.div_ceil(ui::CANDIDATES);
                    editor.page = change_page(editor.page, delta, pages);
                }
            }
            Msg::CancelEdit => {
                self.editor = None;
            }
            Msg::TestConnection => {
                if !self.library.server.is_empty() {
                    self.start_media(MediaIntent::Connect, None);
                } else if !self.library.custom_sources.is_empty() {
                    self.start_media(MediaIntent::TestCustomSources, None);
                } else if !self.library.source_manifest.is_empty() {
                    self.start_media(MediaIntent::LoadManifest, None);
                }
            }
            Msg::ClearCustomSources => {
                self.library.custom_sources.clear();
                self.connected_sources = None;
                self.reset_vod_home_state(true);
                if self.save() {
                    self.notice = Some((Notice::CustomSourcesCleared, None));
                }
                if self.active_home_source().is_some() {
                    self.load_vod_home(true);
                } else {
                    self.ensure_hot_discover_loaded();
                }
            }
            Msg::SignOut => {
                self.session = None;
                self.connected_sources = None;
                let _ = self.store.set_session(None);
                self.notice = Some((Notice::SignedOut, None));
            }
            Msg::ToggleProxy => {
                self.library.proxy = !self.library.proxy;
                self.save();
            }
            Msg::Retry => {
                if let Some(intent) = self.retry.take() {
                    self.start_media(intent, None);
                }
            }
            Msg::Film(index) => {
                if let Some(film) = self.results.get(index).cloned() {
                    self.open_details(film, None, None);
                }
            }
            Msg::ResultPage(delta) => {
                let pages = self.results.len().div_ceil(self.library.display.scale.results());
                let page = change_page(self.result_page, delta, pages);
                if self.result_page != page {
                    self.result_page = page;
                    self.enqueue_result_posters();
                }
            }
            Msg::EpisodePage(delta) => {
                if let Some(detail) = self.detail.as_ref() {
                    let pages = detail.episodes.len().div_ceil(self.library.display.scale.episodes());
                    self.episode_page = change_page(self.episode_page, delta, pages);
                }
            }
            Msg::ToggleFavorite(key) => self.toggle_favorite(key),
            Msg::OpenFavorite(index) => self.open_favorite(index),
            Msg::RemoveFavorite(index) => self.remove_favorite(index),
            Msg::ContinueFilm(index) => {
                let watch = self.recent_films().get(index).copied().cloned();
                if let Some(watch) = watch {
                    self.open_details(
                        watch.film,
                        Some(ResumeEpisode::Recent { key: watch.episode, position_ms: watch.position_ms }),
                        None,
                    );
                }
            }
            Msg::ContinueCloud(index) => {
                let watch = self.library.cloud_history.get(index).cloned();
                if let Some(watch) = watch {
                    let provider = watch.provider;
                    let existing_siblings = {
                        let pane = self.cloud_pane(provider);
                        if pane.loaded
                            && pane.search_query.is_none()
                            && pane.current_folder().id_or_path == watch.folder_path
                        {
                            pane.video_siblings()
                        } else {
                            Vec::new()
                        }
                    };
                    self.route = Route::Home;
                    self.tab = Tab::for_provider(provider);
                    self.resolve_cloud_video(
                        provider,
                        watch.item,
                        watch.folder_path,
                        watch.folder_name,
                        existing_siblings,
                        watch.position_ms,
                        self.library.cloud_quality,
                    );
                }
            }
            Msg::Play(key) => self.play_episode(key, 0),
            Msg::Pause => {
                if let Some(active) = self.active.as_mut() {
                    active.media.toggle();
                    active.show_hud();
                }
                self.record();
            }
            Msg::Skip(direction) => {
                if let Some(active) = self.active.as_mut() {
                    active.media.skip(i64::from(direction) * i64::from(self.library.display.skip_seconds) * 1000);
                    active.show_hud();
                }
            }
            Msg::ToggleHud => {
                if let Some(active) = self.active.as_mut() {
                    if active.drawer_open {
                        active.switching = None;
                        active.drawer_open = false;
                    }
                    active.toggle_hud();
                }
            }
            Msg::TogglePlayerDrawer => {
                if let Some(active) = self.active.as_mut() {
                    active.drawer_open = !active.drawer_open;
                    if !active.drawer_open { active.switching = None; }
                    if active.drawer_tab >= active.tab_count() { active.drawer_tab = 0; }
                    active.show_hud();
                }
            }
            Msg::PlayerDrawerTab(delta) => {
                if let Some(active) = self.active.as_mut() {
                    if active.drawer_open {
                        active.switching = None;
                        active.drawer_tab = (active.drawer_tab as i8 + delta)
                            .rem_euclid(active.tab_count() as i8) as u8;
                    }
                }
            }
            Msg::SetPlayerDrawerTab(tab) => {
                if let Some(active) = self.active.as_mut() {
                    if tab != active.drawer_tab { active.switching = None; }
                    active.drawer_tab = tab.min(active.tab_count() - 1);
                    active.drawer_open = true;
                }
            }
            Msg::PlayCloudSibling(index) => {
                let sibling_info = self.active.as_ref().and_then(|active| match &active.source {
                    PlaybackSource::Cloud {
                        provider,
                        preference,
                        folder_path,
                        folder_name,
                        siblings,
                        ..
                    } => siblings.get(index).cloned().map(|item| {
                        (
                            *provider,
                            *preference,
                            item,
                            folder_path.clone(),
                            folder_name.clone(),
                            siblings.clone(),
                        )
                    }),
                    _ => None,
                });
                if let Some((provider, preference, item, folder_path, folder_name, siblings)) = sibling_info {
                    self.record();
                    self.active = None;
                    self.route = Route::Home;
                    self.tab = Tab::for_provider(provider);
                    self.resolve_cloud_video(
                        provider,
                        item,
                        folder_path,
                        folder_name,
                        siblings,
                        0,
                        preference,
                    );
                }
            }
            Msg::ReplayVideo => self.replay_video(),
            Msg::RetryPlayback => self.retry_playback(false),
            Msg::RetryWithProxy => self.retry_playback(true),
            Msg::NextVideo => self.play_next_video(),
        }
    }

    fn tick(&mut self, cx: &mut Cx) -> bool {
        if let Some(startup) = self.startup.as_mut() {
            if startup.drew {
                playback::trace(format_args!(
                    "first-ui-frame-ms={}",
                    startup.start.elapsed().as_millis()
                ));
                self.startup = None;
            } else {
                startup.drew = true;
            }
        }
        if EXIT.load(AtomicOrdering::Relaxed) || (!rayui::media::available() && self.fn_exit.poll_pressed()) {
            self.record();
            self.active = None;
            self.close_companion();
            cx.quit();
            return true;
        }
        let (width, height) = unsafe {
            (rayui::ffi::GetRenderWidth(), rayui::ffi::GetRenderHeight())
        };
        let quality = cloud::Quality::for_screen(width, height);
        let screen_changed = self.screen_quality != quality;
        if screen_changed || self.startup.is_some() {
            playback::trace(format_args!("display={width}x{height} preferred={quality:?}"));
        }
        if screen_changed {
            self.screen_quality = quality;
            if let Some(active) = self.active.as_mut().filter(|active| active.is_cloud()) {
                active.pending = None;
            }
        }
        let mut changed = self.process_session(cx) || screen_changed;
        changed |= self.poll_quality();
        changed |= self.poll_cast();
        changed |= self.poll_download();
        changed |= self.updates.poll(&self.store);
        changed |= self.poll_pair();
        changed |= self.local.poll(&self.store, self.tab == Tab::Local && self.route == Route::Home);
        changed |= self.route != Route::Playback && self.posters.poll();
        let can_step_category = self.route == Route::Home
            && self.tab == Tab::Discover
            && self.editor.is_none()
            && !self.home_source_picker_open;
        if let Some(step) = self.category_triggers.poll(cx.now, can_step_category) {
            changed |= self.step_discover_category(step);
        }

        // Discover task
        if let Some((generation, category, receiver)) = self.discover_task.as_ref() {
            let done = match receiver.try_recv() {
                Ok(result) => Some((*generation, *category, result)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some((*generation, *category, Err(api::Error::Network)))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some((generation, category, result)) = done {
                self.discover_task = None;
                if generation == self.discover_gen {
                    self.finish_discover(category, result);
                    changed = true;
                }
            }
        }

        if let Some((generation, source_key, category_id, page, receiver)) = self.vod_task.as_ref()
        {
            let done = match receiver.try_recv() {
                Ok(result) => Some((
                    *generation,
                    source_key.clone(),
                    category_id.clone(),
                    *page,
                    result,
                )),
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    *generation,
                    source_key.clone(),
                    category_id.clone(),
                    *page,
                    Err(api::Error::Network),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some((generation, source_key, category_id, page, result)) = done {
                self.vod_task = None;
                if generation == self.vod_gen {
                    self.finish_vod_home(source_key, category_id, page, result);
                    changed = true;
                }
            }
        }

        // Media (LibreTV / direct source) task
        if let Some(task) = self.media_task.as_ref() {
            let done = match task.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(MediaRemote {
                    session: self.session.clone(),
                    data: Err(api::Error::Network),
                }),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = done {
                if let Some(task) = self.media_task.take() {
                    if task.generation == self.media_gen {
                        self.finish_media(task.intent, result);
                        changed = true;
                    }
                }
            }
        }

        // Cloud drive tasks
        for idx in 0..2 {
            let provider = if idx == 0 {
                Provider::Baidu
            } else {
                Provider::Quark
            };
            if let Some(task) = self.cloud_tasks[idx].as_ref() {
                let done = match task.receiver.try_recv() {
                    Ok(outcome) => Some(outcome),
                    Err(mpsc::TryRecvError::Disconnected) => match task.intent {
                        CloudIntent::Resolve { .. } => {
                            Some(CloudOutcome::Stream(Err(cloud::Error::Network), None))
                        }
                        CloudIntent::List { .. } | CloudIntent::Search => {
                            Some(CloudOutcome::Listing(Err(cloud::Error::Network)))
                        }
                    },
                    Err(mpsc::TryRecvError::Empty) => None,
                };
                if let Some(outcome) = done {
                    if let Some(task) = self.cloud_tasks[idx].take() {
                        if task.generation == self.cloud_gen[idx] {
                            self.finish_cloud(provider, task.intent, outcome);
                            changed = true;
                        }
                    }
                }
            }
        }

        // QR Login task & polling timer
        if let Some(task) = self.qr_task.as_ref() {
            let done = match task.receiver.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(QrOutcome::Polled(Err(cloud::Error::Network)))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(outcome) = done {
                if let Some(task) = self.qr_task.take() {
                    if task.generation == self.qr_gen {
                        self.handle_qr_outcome(task.kind, outcome);
                        changed = true;
                    }
                }
            }
        } else if self.route == Route::QrLogin {
            let should_poll = self.qr_state.as_ref().is_some_and(|state| {
                matches!(state.phase, QrPhase::Waiting | QrPhase::Scanned)
                    && !state.poll_inflight
                    && state.token.is_some()
                    && state.last_poll.elapsed() >= QR_POLL_EVERY
            });
            if should_poll {
                self.poll_qr_status();
            }
        }

        // Phone LAN Companion polling & cookie verification
        if let Some(update) = self.companion.as_ref().and_then(|state| state.server.poll()) {
            self.apply_companion_update(update);
            changed = true;
        }
        if !self.verify_tasks.is_empty() {
            let mut completed = Vec::new();
            let mut pending = Vec::new();
            for (provider, receiver) in std::mem::take(&mut self.verify_tasks) {
                match receiver.try_recv() {
                    Ok(result) => completed.push((provider, result)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        completed.push((provider, Err(cloud::Error::Network)))
                    }
                    Err(mpsc::TryRecvError::Empty) => pending.push((provider, receiver)),
                }
            }
            self.verify_tasks = pending;
            for (provider, result) in completed {
                let label = provider.label(self.english);
                let (is_error, message) = match result {
                    Ok(account) => {
                        let username = account.username.clone();
                        self.cloud_accounts.set(provider, Some(account));
                        self.save_cloud_accounts();
                        let english = self.english;
                        self.cloud_pane_mut(provider).reset(english);
                        if self.route == Route::Home && self.tab == Tab::for_provider(provider) {
                            self.ensure_cloud_loaded(provider);
                        }
                        (
                            false,
                            if self.english {
                                format!("{label} connected ({username})")
                            } else {
                                format!("已连接 {label}（{username}）")
                            },
                        )
                    }
                    Err(_) => (
                        true,
                        if self.english {
                            format!("{label} cookie invalid or expired")
                        } else {
                            format!("{label} Cookie 无效或已过期")
                        },
                    ),
                };
                self.show_toast(message.clone());
                if let Some(state) = self.companion.as_mut() {
                    state.verifying.retain(|item| *item != provider);
                    state.messages.push((is_error, message));
                    if state.messages.len() > 4 {
                        let drain = state.messages.len() - 4;
                        state.messages.drain(0..drain);
                    }
                }
                changed = true;
            }
        }

        // Active video playback tick & resume persistence
        let mut trigger_auto_next = false;
        let mut should_record = false;
        let mut should_record_async = false;
        if let Some(active) = self.active.as_mut() {
            let ended = active.media.ended();
            let waiting = !active.media.has_frame() || active.media.info.buffering < 100;
            let hud_visible = active.hud_shown();
            let foreground = !cfg!(feature = "gizlet-os") || !unsafe { rayui::ffi::IsWindowHidden() };
            let render = foreground && self.session_ui.dark.is_none() && self.session_ui.mode != session::Mode::Listen;
            changed |= active.media.tick(hud_visible, render, foreground && self.session_ui.dark.is_none());
            if active.media.error.is_some() || active.media.ended() {
                active.discovery = None;
            } else if let Some(search) = active.discovery.as_mut() {
                changed |= search.poll();
            }
            if waiting && active.media.has_frame() && active.media.info.buffering == 100 {
                active.show_hud();
            }
            active.prepare(self.session_ui.timer, &self.cloud_accounts, self.screen_quality);
            if !ended && active.media.ended() {
                should_record = true;
                if active.adjacent(1).is_some() && self.session_ui.timer != session::Timer::End {
                    active.auto_next_at = Some(Instant::now() + AUTO_NEXT_DELAY);
                    active.last_countdown_sec = Some(AUTO_NEXT_DELAY.as_secs());
                }
                changed = true;
            } else if !self.session_ui.private && active.media.can_persist()
                && !active.media.paused
                && !active.media.ended()
                && active.media.error.is_none()
                && active.last_saved.elapsed() >= SAVE_EVERY
            {
                should_record_async = true;
            }
            if let Some(rem) = active.auto_next_remaining_secs() {
                if rem == 0 {
                    active.auto_next_at = None;
                    active.last_countdown_sec = None;
                    trigger_auto_next = true;
                    changed = true;
                } else if active.last_countdown_sec != Some(rem) {
                    active.last_countdown_sec = Some(rem);
                    changed = true;
                }
            }
            let shown = active.hud_shown();
            if shown != active.hud_was_shown {
                active.hud_was_shown = shown;
                changed = true;
            }
        }
        if should_record {
            self.record();
        } else if should_record_async {
            self.record_async();
        }
        if trigger_auto_next {
            self.play_next_video();
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, _, shown)| shown.elapsed() >= TOAST_TTL)
        {
            self.toast = None;
            changed = true;
        }
        changed
    }
}

fn run_media_intent(
    server: &str,
    manifest: &str,
    custom_sources: Vec<Source>,
    mut cached_sources: Vec<Source>,
    mut session: Option<Session>,
    password: Option<String>,
    english: bool,
    intent: MediaIntent,
) -> MediaRemote {
    if matches!(intent, MediaIntent::LoadManifest) {
        return MediaRemote {
            session,
            data: catalog::fetch_direct_sources(manifest).map(MediaData::ManifestLoaded),
        };
    }
    if matches!(intent, MediaIntent::TestCustomSources) {
        if custom_sources.is_empty() {
            return MediaRemote {
                session,
                data: Err(api::Error::EmptySources),
            };
        }
        let results = catalog::probe_direct_sources(&custom_sources, english);
        let total = results.len();
        let passed = results.iter().filter(|item| item.ok).count();
        return MediaRemote {
            session,
            data: Ok(MediaData::CustomSourcesTested { passed, total }),
        };
    }

    if let MediaIntent::Details { film, favorite_source, .. } = &intent {
        let combined_direct = catalog::merge_direct_sources(&custom_sources, &cached_sources);
        let direct = match favorite_source {
            Some(FavoriteSource::Direct(url)) => Some(Source {
                key: film.source_key.clone(),
                name: film.source_name.clone(),
                url: url.clone(),
                detail: None,
                is_adult: false,
            }),
            Some(FavoriteSource::LibreTv(saved_server)) if saved_server != server => {
                return MediaRemote { session, data: Err(api::Error::InvalidServer) };
            }
            Some(FavoriteSource::LibreTv(_)) => None,
            None => combined_direct.into_iter().find(|source| source.key == film.source_key),
        };
        if let Some(source) = direct {
            return MediaRemote {
                session,
                data: catalog::detail_direct_source(film, &source).map(|detail| MediaData::Details {
                    detail,
                    sources: None,
                    origin: FavoriteSource::Direct(source.url),
                }),
            };
        }
    }

    if !server.is_empty() {
        let Ok(origin) = api::server_url(server) else {
            return MediaRemote {
                session,
                data: Err(api::Error::InvalidServer),
            };
        };
        let client = Client::new(origin);
        if let Some(password) = password {
            match client.login(&password) {
                Ok(fresh) => session = Some(fresh),
                Err(error) => {
                    return MediaRemote {
                        session,
                        data: Err(error),
                    };
                }
            }
        }
        let status = match client.status(session.as_ref()) {
            Ok(status) => status,
            Err(error) => {
                return MediaRemote {
                    session,
                    data: Err(error),
                };
            }
        };
        if !status.password_required {
            return MediaRemote {
                session,
                data: Err(api::Error::ServerNotConfigured),
            };
        }
        if !status.verified {
            return MediaRemote {
                session,
                data: Err(api::Error::LoginRequired),
            };
        }
        let Some(active_session) = session.as_ref() else {
            return MediaRemote {
                session,
                data: Err(api::Error::LoginRequired),
            };
        };
        let data = match intent {
            MediaIntent::Connect => {
                if status.default_sources.is_empty() {
                    Err(api::Error::EmptySources)
                } else {
                    Ok(MediaData::Connected(status.default_sources.len()))
                }
            }
            MediaIntent::Search(query) => client
                .search(active_session, &query, &status.default_sources)
                .map(|search| MediaData::Results {
                    search,
                    sources: None,
                }),
            MediaIntent::Details { film, .. } => {
                match status
                    .default_sources
                    .iter()
                    .find(|source| source.key == film.source_key)
                {
                    Some(source) => client
                        .detail(active_session, &film, source)
                        .map(|detail| MediaData::Details {
                            detail,
                            sources: None,
                            origin: FavoriteSource::LibreTv(server.to_owned()),
                        }),
                    None => Err(api::Error::NoEpisodes),
                }
            }
            MediaIntent::LoadManifest | MediaIntent::TestCustomSources => unreachable!(),
        };
        return MediaRemote { session, data };
    }

    if !custom_sources.is_empty() || !manifest.is_empty() {
        let mut updated_sources = None;
        if !manifest.is_empty() && cached_sources.is_empty() {
            match catalog::fetch_direct_sources(manifest) {
                Ok(sources) => {
                    cached_sources = sources.clone();
                    updated_sources = Some(sources);
                }
                Err(error) => {
                    if custom_sources.is_empty() {
                        return MediaRemote {
                            session,
                            data: Err(error),
                        };
                    }
                }
            }
        }
        let combined = catalog::merge_direct_sources(&custom_sources, &cached_sources);
        if combined.is_empty() {
            return MediaRemote {
                session,
                data: Err(api::Error::EmptySources),
            };
        }
        let data = match intent {
            MediaIntent::Connect => Ok(MediaData::Connected(combined.len())),
            MediaIntent::Search(query) => catalog::search_direct_sources(&combined, &query)
                .map(|search| MediaData::Results {
                    search,
                    sources: updated_sources,
                }),
            MediaIntent::Details { film, .. } => {
                let source = combined
                    .iter()
                    .find(|src| src.key == film.source_key);
                match source {
                    Some(source) => catalog::detail_direct_source(&film, source).map(|detail| {
                        MediaData::Details {
                            detail,
                            sources: updated_sources,
                            origin: FavoriteSource::Direct(source.url.clone()),
                        }
                    }),
                    None => Err(api::Error::NoEpisodes),
                }
            }
            MediaIntent::LoadManifest | MediaIntent::TestCustomSources => unreachable!(),
        };
        return MediaRemote { session, data };
    }

    MediaRemote {
        session,
        data: Err(api::Error::EmptySources),
    }
}

fn sort_cloud_items(items: &mut [CloudItem]) {
    items.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| natural_cmp(&left.name, &right.name))
    });
}

fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut li = left.chars().peekable();
    let mut ri = right.chars().peekable();
    loop {
        match (li.peek().copied(), ri.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(lc), Some(rc)) if lc.is_ascii_digit() && rc.is_ascii_digit() => {
                let mut ln: u64 = 0;
                while let Some(d) = li.peek().copied().filter(char::is_ascii_digit) {
                    ln = ln.saturating_mul(10).saturating_add((d as u8 - b'0') as u64);
                    li.next();
                }
                let mut rn: u64 = 0;
                while let Some(d) = ri.peek().copied().filter(char::is_ascii_digit) {
                    rn = rn.saturating_mul(10).saturating_add((d as u8 - b'0') as u64);
                    ri.next();
                }
                match ln.cmp(&rn) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(lc), Some(rc)) => {
                li.next();
                ri.next();
                match lc.to_ascii_lowercase().cmp(&rc.to_ascii_lowercase()) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
        }
    }
}

fn change_page(page: usize, delta: i8, count: usize) -> usize {
    page.saturating_add_signed(delta as isize)
        .min(count.saturating_sub(1))
}

fn step_category(index: usize, delta: i8, count: usize) -> usize {
    (index as isize + isize::from(delta)).rem_euclid(count as isize) as usize
}

impl Drop for App {
    fn drop(&mut self) {
        self.record();
        self.close_companion();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        key_bit_is_set, natural_cmp, step_category, App, CloudPane, FnEdgeDetector, FnExitWatcher,
        Route, Tab, BTN_MODE,
    };
    use crate::catalog::{CatalogCache, Category};
    use crate::cloud::{Accounts, Provider};
    use crate::input::CategoryTriggers;
    use crate::posters::Posters;
    use crate::store::{Library, Store};
    use rayui::App as RayuiApp;
    use std::cmp::Ordering;
    use std::collections::{HashMap, HashSet};

    fn headless_test_app() -> App {
        let store = Store::discover();
        let posters = Posters::new(std::env::temp_dir().join("libretv-test-posters"));
        App {
            store,
            library: Library::default(),
            screen_quality: Default::default(),
            display_edit: None,
            swap_ab: false,
            favorites: Vec::new(),
            cloud_accounts: Accounts::default(),
            route: Route::Home,
            tab: Tab::Discover,
            rail_expanded: false,
            detail_origin: Route::Home,
            play_origin: Route::Home,
            qr_origin: Route::Home,
            companion_origin: Route::Home,
            english: false,
            category: Category::MovieWeekly,
            category_triggers: CategoryTriggers::default(),
            category_focus: None,
            home_source_picker_open: false,
            catalog_cache: CatalogCache::default(),
            discover_fetched: HashSet::new(),
            discover_loading: false,
            discover_error: None,
            discover_gen: 0,
            discover_task: None,
            selected_poster: None,
            vod_categories: HashMap::new(),
            vod_empty_categories: HashMap::new(),
            vod_pages: HashMap::new(),
            vod_selected_category: None,
            vod_page: 1,
            vod_loading: false,
            vod_error: None,
            vod_gen: 0,
            vod_task: None,
            cloud_panes: [
                CloudPane::new(Provider::Baidu, false),
                CloudPane::new(Provider::Quark, false),
            ],
            cloud_gen: [0, 0],
            cloud_tasks: [None, None],
            pending_cloud_search: None,
            qr_state: None,
            qr_gen: 0,
            qr_task: None,
            qr_seq: 0,
            companion: None,
            verify_tasks: Vec::new(),
            media_gen: 0,
            media_task_busy: false,
            media_task: None,
            retry: None,
            session: None,
            direct_sources: Vec::new(),
            connected_sources: None,
            editor: None,
            dictionary: None,
            query: String::new(),
            results: Vec::new(),
            result_page: 0,
            failures: 0,
            film: None,
            detail: None,
            detail_source: None,
            episode_page: 0,
            posters,
            active: None,
            session_ui: Default::default(),
            local: Default::default(),
            download: None,
            episode_cache: Default::default(),
            updates: Default::default(),
            transfer: None,
            notice: None,
            toast: None,
            toast_seq: 0,
            fn_exit: FnExitWatcher::open(),
            startup: None,
            direct_sources_cache: std::cell::RefCell::new(super::DirectSourcesCache::default()),
            vod_ui_cache: std::cell::RefCell::new(super::VodUiCache::default()),
            hot_ui_cache: std::cell::RefCell::new(super::HotUiCache::default()),
            details_ui_cache: std::cell::RefCell::new(super::DetailsUiCache::default()),
        }
    }

    #[test]
    fn runtime_font_pair_prefers_launcher_then_recovers_from_runtime() {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let root = std::env::temp_dir().join(format!("cinebox-fonts-{:016x}", u64::from_le_bytes(suffix)));
        let fonts = root.join("share/fonts");
        let plugins = root.join("lib/gstreamer-1.0");
        let paths = std::env::join_paths([root.join("irrelevant"), plugins]).unwrap();
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::write(fonts.join("GizletSans-Regular.ttf"), []).unwrap();
        assert_eq!(super::runtime_font_fallback(None, Some(&paths)), None);
        std::fs::write(fonts.join("GizletSans-Bold.ttf"), []).unwrap();
        assert_eq!(super::runtime_font_fallback(Some(&fonts), Some(&paths)), None);
        assert_eq!(super::runtime_font_fallback(None, Some(&paths)), Some(fonts.clone()));
        assert_eq!(super::runtime_font_fallback(Some(&root), Some(&paths)), Some(fonts));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disables_rayui_ui_sounds_so_alsa_remains_free_for_video_playback() {
        let app = headless_test_app();
        assert!(!<App as RayuiApp>::sounds(&app));
    }

    #[test]
    fn natural_episode_ordering() {
        assert_eq!(natural_cmp("EP2.mp4", "EP10.mp4"), Ordering::Less);
        assert_eq!(natural_cmp("第03集.mkv", "第12集.mkv"), Ordering::Less);
    }

    #[test]
    fn discover_category_steps_wrap_in_both_directions() {
        assert_eq!(step_category(0, -1, 5), 4);
        assert_eq!(step_category(4, 1, 5), 0);
        assert_eq!(step_category(1, -1, 5), 0);
        assert_eq!(step_category(1, 1, 5), 2);
    }

    #[test]
    fn fn_key_bitmask_and_rising_edge_detector() {
        let mut bits = [0u8; 0x300 / 8];
        assert!(!key_bit_is_set(&bits, BTN_MODE));
        bits[BTN_MODE / 8] |= 1 << (BTN_MODE % 8);
        assert!(key_bit_is_set(&bits, BTN_MODE));
        assert!(!key_bit_is_set(&bits, BTN_MODE + 1));

        let mut detector = FnEdgeDetector::new(true);
        assert!(!detector.update(true));
        assert!(!detector.update(false));
        assert!(detector.update(true));
        assert!(!detector.update(true));
        assert!(!detector.update(false));
        assert!(detector.update(true));
    }

    #[test]
    fn active_home_source_restores_a_saved_source_or_uses_the_first() {
        use crate::api::Source;

        let mut app = headless_test_app();
        assert!(app.active_home_source().is_none());

        app.library.custom_sources = vec![
            Source {
                key: "vod_a".into(),
                name: "源A".into(),
                url: "https://a.example.test/api.php/provide/vod".into(),
                detail: None,
                is_adult: false,
            },
            Source {
                key: "vod_b".into(),
                name: "源B".into(),
                url: "https://b.example.test/api.php/provide/vod".into(),
                detail: None,
                is_adult: false,
            },
        ];
        assert_eq!(
            app.active_home_source().map(|source| source.key),
            Some("vod_a".to_owned())
        );

        app.library.home_source_key = Some("vod_b".to_owned());
        assert_eq!(
            app.active_home_source().map(|source| source.key),
            Some("vod_b".to_owned())
        );

        app.library.home_source_key = Some("removed_key".to_owned());
        assert_eq!(
            app.active_home_source().map(|source| source.key),
            Some("vod_a".to_owned())
        );

        app.library.home_source_key = Some("__hot__".to_owned());
        assert_eq!(
            app.active_home_source().map(|source| source.key),
            Some("vod_a".to_owned())
        );
    }

    #[test]
    fn vod_discover_focus_moves_to_first_poster_when_catalog_loads() {
        use super::{ui, Film, Msg, VodCatalogPage, VodCategory};
        use crate::api::Source;
        use crate::catalog::VodCard;
        use rayui::geom::{Dir, Rect};
        use rayui::layout::{layout, LayoutCx};
        use rayui::paint::Measure;
        use rayui::platform::fonts::Weight;
        use rayui::platform::input::{Action, Input, RawPad};
        use rayui::runtime::Runtime;
        use rayui::shell::Strings;

        struct StubMeasure;
        impl Measure for StubMeasure {
            fn text_width(&mut self, text: &str, size: f32, _weight: Weight) -> f32 {
                text.chars().count() as f32 * size * 0.55
            }
        }

        let mut app = headless_test_app();
        app.library.custom_sources = vec![Source {
            key: "demo".into(),
            name: "演示片库".into(),
            url: "http://127.0.0.1:9999/vod".into(),
            detail: None,
            is_adult: false,
        }];
        app.library.home_source_key = Some("demo".into());
        app.vod_loading = true;

        let theme = ui::app_theme();
        let screen = Rect::new(0.0, 0.0, 640.0, 480.0);
        let mut measure = StubMeasure;
        let mut rt = Runtime::new();
        let make_input = |actions: Vec<Action>| Input {
            actions,
            pointer: Vec::new(),
            text: Vec::new(),
            busy: false,
            raw: RawPad::default(),
            hover: None,
        };

        // Frame 1: loading empty page -> focus falls onto top bar since grid is empty.
        let tree_loading = <App as RayuiApp>::view(&app);
        {
            let mut cx = LayoutCx {
                theme: &theme,
                measure: &mut measure,
                offset: &|_| 0.0,
            };
            let lay = layout(&tree_loading, screen, &mut cx);
            rt.validate_focus(&lay, 0.0);
        }

        // Frame 2: catalog loads -> focus must jump to Poster #0 ("选集播放"), not OpenHomeSources.
        app.vod_loading = false;
        app.vod_categories.insert(
            "demo".into(),
            vec![VodCategory {
                id: "1".into(),
                name: "电影".into(),
                parent_id: String::new(),
            }],
        );
        app.vod_pages.insert(
            ("demo".into(), None, 1),
            VodCatalogPage {
                page: 1,
                page_count: 2,
                total: 2,
                categories: Vec::new(),
                items: vec![
                    VodCard {
                        film: Film {
                            source_key: "demo".into(),
                            source_name: "演示片库".into(),
                            vod_id: "101".into(),
                            name: "群岛之声".into(),
                            poster: None,
                            year: Some("2026".into()),
                            remarks: Some("4K".into()),
                        },
                        type_id: Some("1".into()),
                        type_name: Some("电影".into()),
                        synopsis: None,
                        raw_play_url: None,
                    },
                    VodCard {
                        film: Film {
                            source_key: "demo".into(),
                            source_name: "演示片库".into(),
                            vod_id: "102".into(),
                            name: "山路现场巡演".into(),
                            poster: None,
                            year: Some("2026".into()),
                            remarks: None,
                        },
                        type_id: Some("3".into()),
                        type_name: Some("综艺".into()),
                        synopsis: None,
                        raw_play_url: None,
                    },
                ],
            },
        );

        let tree_loaded = <App as RayuiApp>::view(&app);
        let mut cx = LayoutCx {
            theme: &theme,
            measure: &mut measure,
            offset: &|_| 0.0,
        };
        let lay = layout(&tree_loaded, screen, &mut cx);
        let focused_idx = rt.validate_focus(&lay, 0.1).expect("a widget should have focus");
        let focused_rect = lay.nodes[focused_idx].rect;
        let hints: Vec<String> = rt
            .hints(&lay, &Strings::EN)
            .into_iter()
            .map(|h| h.label)
            .collect();
        let msgs = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.1);
        assert!(
            matches!(msgs.as_slice(), [Msg::OpenVodCard(0)]),
            "expected Activate on initial loaded frame to emit Msg::OpenVodCard(0) (focused rect={focused_rect:?}, hints={hints:?})"
        );

        // Also check Right -> Left returns to Poster #0, then Left enters the left rail.
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Right)]), &theme, 0.2);
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Left)]), &theme, 0.3);
        let msgs_back = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.35);
        assert!(
            matches!(msgs_back.as_slice(), [Msg::OpenVodCard(0)]),
            "expected Right -> Left to return to Poster #0"
        );
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Left)]), &theme, 0.45);
        let msgs_after_left = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.5);
        assert!(
            matches!(msgs_after_left.as_slice(), [Msg::Tab(_) | Msg::ToggleRail]),
            "expected Left at column 0 to move focus into the left navigation rail"
        );
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Right)]), &theme, 0.52);
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Up)]), &theme, 0.55);
        let msgs_after_up = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.6);
        assert!(
            !matches!(msgs_after_up.as_slice(), [Msg::OpenVodCard(0)]),
            "expected Up from Poster #0 to move focus into top filter bar"
        );
    }

    #[test]
    fn cloud_tab_grid_focuses_first_item_and_left_stays_on_column_zero() {
        use super::{ui, Msg};
        use crate::cloud::{Account, Item, Provider};
        use rayui::geom::{Dir, Rect};
        use rayui::layout::{layout, LayoutCx};
        use rayui::paint::Measure;
        use rayui::platform::fonts::Weight;
        use rayui::platform::input::{Action, Input, RawPad};
        use rayui::runtime::Runtime;

        struct StubMeasure;
        impl Measure for StubMeasure {
            fn text_width(&mut self, text: &str, size: f32, _weight: Weight) -> f32 {
                text.chars().count() as f32 * size * 0.55
            }
        }

        let mut app = headless_test_app();
        app.tab = Tab::Baidu;
        app.cloud_accounts.baidu = Some(Account {
            cookie: "BDUSS=demo".into(),
            username: "演示账号".into(),
        });
        app.library.cloud_grid = true;
        app.cloud_panes[0].items = vec![
            Item {
                provider: Provider::Baidu,
                id: "1".into(),
                path: "/电影合集".into(),
                name: "4K 电影合集".into(),
                is_dir: true,
                is_video: false,
                size: 0,
                duration_sec: None,
                thumb: None,
            },
            Item {
                provider: Provider::Baidu,
                id: "2".into(),
                path: "/纪录片.mp4".into(),
                name: "山河岁月.mp4".into(),
                is_dir: false,
                is_video: true,
                size: 1_500_000_000,
                duration_sec: Some(3600),
                thumb: None,
            },
            Item {
                provider: Provider::Baidu,
                id: "3".into(),
                path: "/动画.mp4".into(),
                name: "星海奇航.mp4".into(),
                is_dir: false,
                is_video: true,
                size: 900_000_000,
                duration_sec: Some(1800),
                thumb: None,
            },
        ];

        let theme = ui::app_theme();
        let screen = Rect::new(0.0, 0.0, 640.0, 480.0);
        let mut measure = StubMeasure;
        let mut rt = Runtime::new();
        let make_input = |actions: Vec<Action>| Input {
            actions,
            pointer: Vec::new(),
            text: Vec::new(),
            busy: false,
            raw: RawPad::default(),
            hover: None,
        };

        let tree = <App as RayuiApp>::view(&app);
        let mut cx = LayoutCx {
            theme: &theme,
            measure: &mut measure,
            offset: &|_| 0.0,
        };
        let lay = layout(&tree, screen, &mut cx);
        rt.validate_focus(&lay, 0.0);
        let msgs = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.1);
        assert!(
            matches!(msgs.as_slice(), [Msg::CloudOpen(Provider::Baidu, 0)]),
            "expected Cloud tab grid to autofocus item 0"
        );
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Left)]), &theme, 0.2);
        let msgs_after_left = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.3);
        assert!(
            matches!(msgs_after_left.as_slice(), [Msg::Tab(_) | Msg::ToggleRail]),
            "expected Left on column 0 in Cloud grid to enter the left navigation rail"
        );
        rt.process(&lay, &make_input(vec![Action::Move(Dir::Right)]), &theme, 0.4);
        let msgs_after_right = rt.process(&lay, &make_input(vec![Action::Activate]), &theme, 0.5);
        assert!(
            matches!(msgs_after_right.as_slice(), [Msg::CloudOpen(Provider::Baidu, 0)]),
            "expected Right from left rail to return focus to Cloud item 0"
        );
    }

    #[test]
    #[ignore]
    fn perf_bench_ui_discover_and_details() {
        use super::{ui, Detail, Episode, FavoriteSource, Film, VodCatalogPage, VodCategory};
        use crate::api::Source;
        use crate::catalog::VodCard;
        use crate::store::{Favorite, SavedEpisode, Watch};
        use rayui::geom::Rect;
        use rayui::layout::{layout, LayoutCx};
        use rayui::paint::Measure;
        use rayui::platform::fonts::Weight;
        use std::time::Instant;
        use url::Url;

        struct StubMeasure;
        impl Measure for StubMeasure {
            fn text_width(&mut self, text: &str, size: f32, _weight: Weight) -> f32 {
                text.chars().count() as f32 * size * 0.55
            }
        }

        let mut app = headless_test_app();
        app.library.custom_sources = (0..32)
            .map(|i| Source {
                key: format!("src_{i}"),
                name: format!("演示片库_{i}"),
                url: format!("https://vod{i}.example.test/api.php/provide/vod?ac=list"),
                detail: None,
                is_adult: false,
            })
            .collect();
        app.library.home_source_key = Some("src_5".into());
        let mut cats = Vec::new();
        for g in 1..=4 {
            cats.push(VodCategory {
                id: format!("{g}"),
                name: format!("主类{g}"),
                parent_id: String::new(),
            });
            for c in 1..=5 {
                cats.push(VodCategory {
                    id: format!("{g}_{c}"),
                    name: format!("子类{g}-{c}"),
                    parent_id: format!("{g}"),
                });
            }
        }
        app.vod_categories.insert("src_5".into(), cats);
        app.vod_selected_category = Some("1_2".into());
        let items: Vec<VodCard> = (0..24)
            .map(|i| VodCard {
                film: Film {
                    source_key: "src_5".into(),
                    source_name: "演示片库_5".into(),
                    vod_id: format!("vid_{i}"),
                    name: format!("电影标题长名字测试样本_{i}"),
                    poster: Some(format!("https://img.example.test/{i}.jpg")),
                    year: Some("2026".into()),
                    remarks: Some("更新至24集".into()),
                },
                type_id: Some(format!("1_{}", (i % 5) + 1)),
                type_name: Some("科幻片".into()),
                synopsis: Some("一段用来模拟详情与卡片性能测试的简介文案。".into()),
                raw_play_url: None,
            })
            .collect();
        app.vod_pages.insert(
            ("src_5".into(), Some("1_2".into()), 1),
            VodCatalogPage {
                page: 1,
                page_count: 5,
                total: 120,
                categories: Vec::new(),
                items: items.clone(),
            },
        );
        app.vod_pages.insert(
            ("src_5".into(), None, 1),
            VodCatalogPage {
                page: 1,
                page_count: 5,
                total: 120,
                categories: Vec::new(),
                items,
            },
        );

        let theme = ui::app_theme();
        let screen = Rect::new(0.0, 0.0, 640.0, 480.0);
        let mut measure = StubMeasure;

        let t0 = Instant::now();
        for _ in 0..600 {
            let tree = <App as RayuiApp>::view(&app);
            std::hint::black_box(&tree);
        }
        let discover_view = t0.elapsed();

        let t1 = Instant::now();
        for _ in 0..200 {
            let tree = <App as RayuiApp>::view(&app);
            let mut cx = LayoutCx {
                theme: &theme,
                measure: &mut measure,
                offset: &|_| 0.0,
            };
            let lay = layout(&tree, screen, &mut cx);
            std::hint::black_box(lay.nodes.len());
        }
        let discover_full = t1.elapsed();

        // Populate Details scenario: 128 favorites, 64 history, 200 episodes
        let target_film = Film {
            source_key: "src_5".into(),
            source_name: "演示片库_5".into(),
            vod_id: "target".into(),
            name: "目标高清大片".into(),
            poster: None,
            year: Some("2026".into()),
            remarks: Some("200集全".into()),
        };
        app.favorites = (0..128)
            .map(|i| Favorite {
                source: FavoriteSource::Direct(
                    "https://vod5.example.test/api.php/provide/vod".into(),
                ),
                film: if i % 8 == 0 {
                    target_film.clone()
                } else {
                    Film {
                        source_key: "src_5".into(),
                        source_name: "演示片库_5".into(),
                        vod_id: format!("other_{i}"),
                        name: format!("收藏影片_{i}"),
                        poster: None,
                        year: None,
                        remarks: None,
                    }
                },
                episode: (i > 0).then(|| SavedEpisode {
                    key: i % 16,
                    title: Some(format!("第{:02}集", (i % 16) + 1)),
                }),
            })
            .collect();
        app.library.history = (0..64)
            .map(|i| Watch {
                server: String::new(),
                film: if i == 63 {
                    target_film.clone()
                } else {
                    Film {
                        source_key: "src_5".into(),
                        source_name: "演示片库_5".into(),
                        vod_id: format!("hist_{i}"),
                        name: format!("历史影片_{i}"),
                        poster: None,
                        year: None,
                        remarks: None,
                    }
                },
                episode: 2,
                position_ms: 185_000,
                duration_ms: 1_400_000,
            })
            .collect();
        app.route = Route::Details;
        app.film = Some(target_film);
        app.detail = Some(Detail {
            episodes: (0..200)
                .map(|i| Episode {
                    key: i,
                    title: Some(format!("第{:02}集", i + 1)),
                    url: Url::parse(&format!("https://cdn.example.test/ep_{i}.mp4")).unwrap(),
                })
                .collect(),
            synopsis: Some("一段用于详情页基准测试的影片剧情简介内容。".into()),
        });

        let t2 = Instant::now();
        for _ in 0..600 {
            let tree = <App as RayuiApp>::view(&app);
            std::hint::black_box(&tree);
        }
        let details_view = t2.elapsed();

        let t3 = Instant::now();
        for _ in 0..200 {
            let tree = <App as RayuiApp>::view(&app);
            let mut cx = LayoutCx {
                theme: &theme,
                measure: &mut measure,
                offset: &|_| 0.0,
            };
            let lay = layout(&tree, screen, &mut cx);
            std::hint::black_box(lay.nodes.len());
        }
        let details_full = t3.elapsed();

        eprintln!(
            "BENCH ui_discover_view_600x: {:?} ({:.3} us/frame)",
            discover_view,
            discover_view.as_secs_f64() * 1_000_000.0 / 600.0
        );
        eprintln!(
            "BENCH ui_discover_view_layout_200x: {:?} ({:.3} us/frame)",
            discover_full,
            discover_full.as_secs_f64() * 1_000_000.0 / 200.0
        );
        eprintln!(
            "BENCH ui_details_view_600x: {:?} ({:.3} us/frame)",
            details_view,
            details_view.as_secs_f64() * 1_000_000.0 / 600.0
        );
        eprintln!(
            "BENCH ui_details_view_layout_200x: {:?} ({:.3} us/frame)",
            details_full,
            details_full.as_secs_f64() * 1_000_000.0 / 200.0
        );
    }

    #[test]
    #[ignore]
    fn perf_bench_store_and_dict() {
        use super::Film;
        use crate::api::Source;
        use crate::input::Dictionary;
        use crate::store::Watch;
        use std::time::Instant;

        let t0 = Instant::now();
        for _ in 0..100 {
            let dict = Dictionary::load().expect("pinyin.tsv present under build/ or GIZLET_APP_DIR");
            std::hint::black_box(&dict);
        }
        let dict_elapsed = t0.elapsed();

        let dir = std::env::temp_dir().join("cinebox-perf-store");
        let _ = std::fs::remove_dir_all(&dir);
        let prev_save = std::env::var_os("GIZLET_SAVE_DIR");
        std::env::set_var("GIZLET_SAVE_DIR", &dir);
        let store = Store::discover();
        let mut lib = Library::default();
        lib.custom_sources = (0..32)
            .map(|i| Source {
                key: format!("s{i}"),
                name: format!("片源{i}"),
                url: format!("https://vod{i}.example.test/vod"),
                detail: None,
                is_adult: false,
            })
            .collect();
        lib.history = (0..64)
            .map(|i| Watch {
                server: String::new(),
                film: Film {
                    source_key: "s0".into(),
                    source_name: "片源0".into(),
                    vod_id: format!("{i}"),
                    name: format!("影片{i}"),
                    poster: Some(format!("https://img.example.test/{i}.jpg")),
                    year: Some("2026".into()),
                    remarks: Some("HD".into()),
                },
                episode: i % 10,
                position_ms: 120_000,
                duration_ms: 1_500_000,
            })
            .collect();
        let t1 = Instant::now();
        for _ in 0..20 {
            store.save(&lib).unwrap();
            let loaded = store.load().unwrap();
            std::hint::black_box(loaded.history.len());
        }
        let store_elapsed = t1.elapsed();
        match prev_save {
            Some(prev) => std::env::set_var("GIZLET_SAVE_DIR", prev),
            None => std::env::remove_var("GIZLET_SAVE_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!(
            "BENCH dict_load_100x: {:?} ({:.3} ms/load)",
            dict_elapsed,
            dict_elapsed.as_secs_f64() * 1000.0 / 100.0
        );
        eprintln!(
            "BENCH store_save_load_20x: {:?} ({:.3} ms/roundtrip)",
            store_elapsed,
            store_elapsed.as_secs_f64() * 1000.0 / 20.0
        );
    }
}
