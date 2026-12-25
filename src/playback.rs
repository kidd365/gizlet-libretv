use crate::api::{self, Session};
use crate::media_abi::{self as abi, Frame, Info};
use crate::relay::{fits_handheld, Profile, Relay};
use crate::video_gl::{self, VideoCaps, VideoDraw, VideoSurface};
use libloading::Library;
use std::ffi::{c_char, c_void, CStr, CString};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

const MAX_AUDIO_RETRIES: u8 = 2;
const AUDIO_RETRY_DELAYS_MS: [u64; 2] = [300, 700];
const CLOSE_WAIT_CAP: Duration = Duration::from_secs(6);
const DIAG_LOG_MAX_LINES: usize = 40;
const DECODE_RATE_WINDOW: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Runtime,
    MissingPlugin,
    Incompatible,
    NoAudio,
    Codec,
    Session,
    Connection,
    Timeout,
    QualityMismatch,
    Format,
}

fn error_code(code: &str) -> Error {
    match code {
        "gst-init" | "gst-playbin" => Error::Runtime,
        "gst-audio" => Error::NoAudio,
        "codec" => Error::Codec,
        "session" => Error::Session,
        "network" => Error::Connection,
        _ => Error::Format,
    }
}

fn parse_error_report(raw: &str) -> (Error, Option<String>) {
    let (code, detail) = match raw.split_once('|') {
        Some((code, detail)) => (code.trim(), Some(detail.trim())),
        None => (raw.trim(), None),
    };
    let detail = detail
        .filter(|text| !text.is_empty())
        .map(|text| api::display_text(text, 160));
    (error_code(code), detail)
}

fn combine_details(relay: Option<String>, gst: Option<String>) -> Option<String> {
    match (relay, gst) {
        (Some(relay), Some(gst)) => Some(api::display_text(&format!("{relay} | {gst}"), 180)),
        (Some(relay), None) => Some(relay),
        (None, Some(gst)) => Some(gst),
        (None, None) => None,
    }
}

fn should_fallback_software(error: Error, info_flags: u32, detail: Option<&str>) -> bool {
    if !matches!(error, Error::Format | Error::Codec) {
        return false;
    }
    if info_flags & abi::HW_DECODER != 0 {
        return true;
    }
    let Some(text) = detail else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("v4l2")
        || lower.contains("dmabuf")
        || lower.contains("videometa")
        || lower.contains("not-negotiated")
        || lower.contains("negotiation")
        || lower.contains("driver did not accept")
}

fn can_retry_software(
    error: Error,
    info: Info,
    detail: Option<&str>,
    decoder_ready: bool,
) -> bool {
    let used_hw = info.flags & abi::HW_DECODER != 0;
    if error == Error::Timeout {
        return used_hw && info.buffering == 100 && !decoder_ready;
    }
    (!decoder_ready || used_hw) && should_fallback_software(error, info.flags, detail)
}

#[derive(Default)]
struct DecodeRate {
    sample: Option<(Instant, u64, u64)>,
}

impl DecodeRate {
    fn stalled(&mut self, now: Instant, position_ms: u64, delivered: u64, period_ns: u64) -> bool {
        let (started, initial_position, initial_frames) =
            *self.sample.get_or_insert((now, position_ms, delivered));
        let elapsed = now.duration_since(started);
        if elapsed < DECODE_RATE_WINDOW {
            return false;
        }
        self.sample = Some((now, position_ms, delivered));
        let motion = position_ms.saturating_sub(initial_position);
        if motion < 3_000 || period_ns == 0 {
            return false;
        }
        let elapsed_ms = elapsed.as_millis() as u64;
        let expected = motion.min(elapsed_ms).saturating_mul(1_000_000) / period_ns;
        expected >= 24 && delivered.saturating_sub(initial_frames).saturating_mul(2) < expected
    }
}

struct PipelineGate {
    pending_closes: Mutex<usize>,
    ready: Condvar,
}

impl PipelineGate {
    fn new() -> Self {
        Self {
            pending_closes: Mutex::new(0),
            ready: Condvar::new(),
        }
    }

    fn begin_close(&self) {
        let mut count = self
            .pending_closes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *count += 1;
    }

    fn end_close(&self) {
        let mut count = self
            .pending_closes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.ready.notify_all();
        }
    }

    fn wait_closed(&self, max_wait: Duration) -> bool {
        let deadline = Instant::now() + max_wait;
        let mut count = self
            .pending_closes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *count > 0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, timeout) = self
                .ready
                .wait_timeout(count, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            count = next;
            if timeout.timed_out() && *count > 0 {
                return false;
            }
        }
        true
    }
}

fn pipeline_gate() -> &'static PipelineGate {
    static GATE: OnceLock<PipelineGate> = OnceLock::new();
    GATE.get_or_init(PipelineGate::new)
}

struct CloseGuard;

impl Drop for CloseGuard {
    fn drop(&mut self) {
        pipeline_gate().end_close();
    }
}

struct PendingClose {
    _native: Native,
    _guard: CloseGuard,
}

pub fn sanitize_url_for_log(url: &Url) -> String {
    if url.scheme() == "file" { return "local-media".to_owned(); }
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("-");
    let path = url.path();
    let base = if path.is_empty() || path == "/" {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}{path}")
    };
    api::display_text(&base, 96)
}

pub fn sanitize_diag_text(input: &str) -> String {
    if input.contains("file:///") { return "Local media diagnostic".into(); }
    let mut stripped_urls = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("http://").or_else(|| rest.find("https://")) {
        stripped_urls.push_str(&rest[..pos]);
        let url_part = &rest[pos..];
        let end = url_part
            .find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ')' | '"' | '\''))
            .unwrap_or(url_part.len());
        let token = &url_part[..end];
        if let Some(qpos) = token.find(['?', '#']) {
            stripped_urls.push_str(&token[..qpos]);
            stripped_urls.push_str("?...");
        } else {
            stripped_urls.push_str(token);
        }
        rest = &url_part[end..];
    }
    stripped_urls.push_str(rest);

    let mut redacted = stripped_urls;
    for secret_key in [
        "bduss=",
        "stoken=",
        "panpsc=",
        "__pus=",
        "__kps=",
        "__uid=",
        "cookie:",
        "authorization:",
        "sign=",
        "token=",
        "password=",
    ] {
        redacted = redact_key_values(&redacted, secret_key);
    }
    let cleaned: String = redacted
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    api::display_text(cleaned.trim(), 240)
}

fn redact_key_values(input: &str, key_lower: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let key_len = key_lower.len();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let Some(rel) = lower[cursor..].find(key_lower) else {
            out.push_str(&input[cursor..]);
            break;
        };
        let start = cursor + rel;
        let val_start = start + key_len;
        out.push_str(&input[cursor..val_start]);
        let mut val_end = val_start;
        let rest = &input[val_start..];
        let leading_ws = rest.len() - rest.trim_start().len();
        if leading_ws > 0 {
            out.push_str(&rest[..leading_ws]);
            val_end += leading_ws;
        }
        let tail = &input[val_end..];
        let stop = tail
            .find(|ch: char| ch.is_whitespace() || matches!(ch, ';' | '&' | ',' | '"' | '\'' | ')'))
            .unwrap_or(tail.len());
        out.push_str("[REDACTED]");
        cursor = val_end + stop;
    }
    out
}

fn append_diag_line(path: &Path, line: &str) {
    static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = LOG_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let existing = crate::store::read_text_limited(path, 32 * 1024).unwrap_or_default();
    let mut lines: Vec<&str> = existing.lines().filter(|row| !row.trim().is_empty()).collect();
    lines.push(line);
    if lines.len() > DIAG_LOG_MAX_LINES {
        let drop_count = lines.len() - DIAG_LOG_MAX_LINES;
        lines.drain(0..drop_count);
    }
    let mut payload = lines.join("\n");
    payload.push('\n');
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Ok(mut file) = options.open(path) {
        let _ = file.write_all(payload.as_bytes());
    }
}

static PRIVATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_private(enabled: bool) {
    PRIVATE.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

pub fn diag_log(event: &str) {
    if PRIVATE.load(std::sync::atomic::Ordering::Relaxed) { return; }
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed();
    let clean = sanitize_diag_text(event);
    if clean.is_empty() {
        return;
    }
    let line = format!("[+{}.{:03}s] {clean}", elapsed.as_secs(), elapsed.subsec_millis());
    trace(format_args!("diag {line}"));
    if cfg!(test) && std::env::var_os("GIZLET_SAVE_DIR").is_none() {
        return;
    }
    let path = crate::store::Store::discover().playback_log_path();
    append_diag_line(&path, &line);
}
fn classify_with_relay(gst_error: Error, relay_detail: Option<&str>) -> Error {
    if gst_error != Error::Format {
        return gst_error;
    }
    let Some(detail) = relay_detail else {
        return gst_error;
    };
    if detail.contains("HTTP 401") || detail.contains("code=-6") || detail.contains("code=111") {
        return Error::Session;
    }
    if detail.starts_with("Timeout") {
        return Error::Timeout;
    }
    if detail.starts_with("HTTP 4")
        || detail.starts_with("HTTP 5")
        || detail.starts_with("Network error")
    {
        return Error::Connection;
    }
    gst_error
}

struct Media {
    inspect: abi::Inspect,
    open: abi::Open,
    poll: abi::Poll,
    next: abi::Next,
    control: abi::Control,
    close: abi::Close,
    release_sample: abi::ReleaseSample,
    probe: abi::Probe,
    decoder: abi::Decoder,
    _library: Library,
}

impl Media {
    fn get() -> Result<&'static Self, Error> {
        static MEDIA: OnceLock<Result<Media, Error>> = OnceLock::new();
        MEDIA
            .get_or_init(Self::load)
            .as_ref()
            .map_err(|error| *error)
    }

    fn load() -> Result<Self, Error> {
        let filename = format!(
            "{}gizlet_libretv_media{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let mut candidates = Vec::new();
        if let Some(app_dir) = std::env::var_os("GIZLET_APP_DIR") {
            let base = PathBuf::from(app_dir);
            candidates.push(base.join("lib").join(&filename));
            candidates.push(base.join(&filename));
        }
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(ToOwned::to_owned))
        {
            candidates.push(exe_dir.join(&filename));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("lib").join(&filename));
            }
        }
        let path = candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or(Error::MissingPlugin)?;
        unsafe {
            let library = Library::new(path).map_err(|_| Error::Runtime)?;
            let version = symbol::<abi::Version>(&library, b"libretv_media_version")?;
            if version() != abi::ABI {
                return Err(Error::Incompatible);
            }
            Ok(Self {
                inspect: symbol(&library, b"libretv_media_inspect")?,
                open: symbol(&library, b"libretv_media_open")?,
                poll: symbol(&library, b"libretv_media_poll")?,
                next: symbol(&library, b"libretv_media_next")?,
                control: symbol(&library, b"libretv_media_control")?,
                close: symbol(&library, b"libretv_media_close")?,
                release_sample: symbol(&library, b"libretv_media_release_sample")?,
                probe: symbol(&library, b"libretv_media_probe")?,
                decoder: symbol(&library, b"libretv_media_decoder")?,
                _library: library,
            })
        }
    }
}

pub struct FileInfo {
    pub duration: u64,
    pub video: String,
    pub audio: String,
    pub image: Option<PathBuf>,
}

pub fn inspect_file(path: &Path, cache: &Path, id: &str, screenshot: bool) -> Option<FileInfo> {
    let media = Media::get().ok()?;
    let uri = CString::new(Url::from_file_path(path).ok()?.as_str()).ok()?;
    let mut metadata = [0 as c_char; 1024];
    let output = cache.join(format!("{id}.png"));
    let mut pixels = Vec::new();
    if screenshot && !output.is_file() {
        pixels.resize(abi::PREVIEW_BYTES, 0);
    }
    let destination = if pixels.is_empty() { std::ptr::null_mut() } else { pixels.as_mut_ptr() };
    let duration = unsafe { (media.inspect)(uri.as_ptr(), metadata.as_mut_ptr(), metadata.len(), destination) };
    if duration == abi::NO_TIME { return None; }
    let description = read_code(&metadata);
    let (video, audio) = description.split_once('\n')?;
    if !pixels.is_empty() && std::fs::create_dir_all(cache).is_ok() {
        let _ = image::save_buffer(&output, &pixels, abi::PREVIEW_WIDTH as u32, abi::PREVIEW_HEIGHT as u32, image::ColorType::Rgb8);
    }
    Some(FileInfo {
        duration,
        video: video.to_string(),
        audio: audio.to_string(),
        image: (screenshot && output.is_file()).then_some(output),
    })
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, Error> {
    library
        .get::<T>(name)
        .map(|symbol| *symbol)
        .map_err(|_| Error::Incompatible)
}

#[derive(Clone)]
pub struct Request {
    pub url: Url,
    pub proxy: Option<(Url, Session)>,
    pub headers: Vec<(String, String)>,
    pub manifest: Option<String>,
    pub profile: Profile,
}

struct Native {
    media: &'static Media,
    handle: NonNull<c_void>,
    relay: Option<Relay>,
    profile: Profile,
}

unsafe impl Send for Native {}

impl Native {
    fn open(request: Request) -> Result<Self, (Error, Option<String>)> {
        Self::open_with_options(request, false, VideoCaps::default())
    }

    fn open_with_options(
        request: Request,
        software_decode: bool,
        video_caps: VideoCaps,
    ) -> Result<Self, (Error, Option<String>)> {
        if !pipeline_gate().wait_closed(CLOSE_WAIT_CAP) {
            diag_log("warn previous pipeline close timed out after 6s");
        }
        let media = Media::get().map_err(|err| (err, None))?;
        let cloud = matches!(request.profile, Profile::Cloud(_));
        let (relay, uri) = if let Some((server, session)) = request.proxy {
            let (relay, uri) = Relay::open(server, session, &request.url, request.profile)
                .map_err(|error| {
                    if error == api::Error::LoginRequired {
                        (Error::Session, Some("LibreTV session required".into()))
                    } else {
                        (
                            Error::Connection,
                            Some("Failed to start local relay".into()),
                        )
                    }
                })?;
            (Some(relay), uri)
        } else if request.profile != Profile::Direct
            || !request.headers.is_empty()
            || request.manifest.is_some()
        {
            let (relay, uri) = Relay::open_headers_with_manifest(
                &request.url,
                request.headers,
                request.manifest,
                request.profile,
            )
            .map_err(|_| {
                (
                    Error::Connection,
                    Some("Failed to start local relay".into()),
                )
            })?;
            (Some(relay), uri)
        } else {
            (None, request.url)
        };
        let uri = CString::new(uri.as_str())
            .map_err(|_| (Error::Format, Some("Invalid playback URI".into())))?;
        let mut open_flags = if software_decode {
            abi::OPEN_SOFTWARE_DECODE
        } else {
            0
        };
        if matches!(request.profile, Profile::Vod(_) | Profile::Variant(_)) {
            open_flags |= abi::OPEN_SMOOTH_VOD;
        } else if cloud {
            open_flags |= abi::OPEN_CLOUD;
        }
        if video_caps.gpu_yuv {
            open_flags |= abi::OPEN_GPU_YUV;
        }
        if video_caps.dmabuf {
            open_flags |= abi::OPEN_DMABUF;
        }
        let mut code = [0 as c_char; 256];
        let handle = unsafe { (media.open)(uri.as_ptr(), open_flags, code.as_mut_ptr(), code.len()) };
        let handle = NonNull::new(handle).ok_or_else(|| {
            let (err, gst_detail) = parse_error_report(&read_code(&code));
            let relay_detail = relay.as_ref().and_then(Relay::last_error);
            let final_err = classify_with_relay(err, relay_detail.as_deref());
            (final_err, combine_details(relay_detail, gst_detail))
        })?;
        Ok(Self {
            media,
            handle,
            relay,
            profile: request.profile,
        })
    }

    fn control(&mut self, command: u32, time: u64) -> bool {
        unsafe { (self.media.control)(self.handle.as_ptr(), command, time) }
    }

    fn poll(&mut self, info: &mut Info) -> Option<(Error, Option<String>)> {
        let mut code = [0 as c_char; 256];
        unsafe { (self.media.poll)(self.handle.as_ptr(), info, code.as_mut_ptr(), code.len()) };
        let failure = (info.flags & abi::FAILED != 0).then(|| {
            let (err, gst_detail) = parse_error_report(&read_code(&code));
            let relay_detail = self.relay_error();
            let final_err = classify_with_relay(err, relay_detail.as_deref());
            (final_err, combine_details(relay_detail, gst_detail))
        });
        if let Profile::Cloud(quality) = self.profile {
            let (width, height) = (info.input_width, info.input_height);
            let decode_error = matches!(failure, Some((Error::Format | Error::Codec, _)));
            let unsupported_4k = cfg!(feature = "gizlet-os")
                && width.max(height) >= 3840
                && (decode_error || info.flags & abi::HW_DECODER == 0);
            if (failure.is_none() || decode_error) && width != 0 && height != 0
                && (!quality.allows_size(width, height) || unsupported_4k)
            {
                let detail = format!("{width}x{height} ({quality:?})");
                return Some((Error::QualityMismatch, Some(detail)));
            }
        }
        failure
    }

    fn relay_error(&self) -> Option<String> {
        self.relay.as_ref().and_then(Relay::last_error)
    }

    fn decoder_name(&self) -> String {
        let mut buf = [0 as c_char; 128];
        unsafe { (self.media.decoder)(self.handle.as_ptr(), buf.as_mut_ptr(), buf.len()) };
        read_code(&buf)
    }

    fn next(&mut self, callback: abi::Deliver, context: *mut c_void) -> bool {
        unsafe { (self.media.next)(self.handle.as_ptr(), callback, context) }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        if let Some(relay) = self.relay.as_ref() {
            relay.stop();
        }
        unsafe { (self.media.close)(self.handle.as_ptr()) };
        drop(self.relay.take());
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        unsafe {
            libc::malloc_trim(0);
        }
    }
}

fn read_code(buffer: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

#[derive(Default)]
struct Surface {
    video: VideoSurface,
    frames: FrameMetrics,
}

#[derive(Default)]
struct FrameMetrics {
    last_pts: Option<u64>,
    period: u64,
    uploaded: u64,
    missing: u64,
    discontinuities: u64,
}

impl FrameMetrics {
    fn duplicate(&self, pts: u64) -> bool {
        self.last_pts == Some(pts)
    }

    fn track(&mut self, pts: u64, period: u64, discontinuity: bool) {
        if let Some(last) = self.last_pts {
            if discontinuity || (self.period > 0 && period != self.period) || pts < last {
                self.discontinuities += 1;
            } else if pts != abi::NO_TIME && period > 0 && self.period == period {
                let distance = pts - last;
                let steps = distance.saturating_add(period / 2) / period;
                if distance.abs_diff(steps.saturating_mul(period)) <= period / 4 {
                    self.missing += steps.saturating_sub(1);
                }
            }
        }
        self.last_pts = (pts != abi::NO_TIME).then_some(pts);
        self.period = period;
        self.uploaded += 1;
    }
}

impl Surface {
    fn update(&mut self, frame: &Frame, release_sample: abi::ReleaseSample) -> bool {
        if self.frames.duplicate(frame.pts_ns)
            && self.video.draw_handle().is_some()
            && self.video.width as u32 == frame.width
            && self.video.height as u32 == frame.height
        {
            if frame.pixel_format == abi::PIXEL_DMABUF && !frame.sample_ref.is_null() {
                unsafe { release_sample(frame.sample_ref) };
            }
            return true;
        }
        if !self.video.upload(frame, Some(release_sample)) {
            return false;
        }
        self.frames
            .track(frame.pts_ns, frame.period_ns, frame.discontinuity);
        true
    }
}

struct UploadCtx<'a> {
    surface: &'a mut Surface,
    release_sample: abi::ReleaseSample,
}

unsafe extern "C" fn upload(context: *mut c_void, frame: *const Frame) -> bool {
    let ctx = &mut *context.cast::<UploadCtx<'_>>();
    ctx.surface.update(&*frame, ctx.release_sample)
}

fn spawn_open(
    request: Request,
    software_decode: bool,
    video_caps: VideoCaps,
) -> Option<Receiver<Result<Native, (Error, Option<String>)>>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let spawned = thread::Builder::new()
        .name("libretv-open".into())
        .spawn(move || {
            let result = Native::open_with_options(request, software_decode, video_caps);
            if let Err(mpsc::SendError(Ok(native))) = sender.send(result) {
                pipeline_gate().begin_close();
                let _guard = CloseGuard;
                drop(native);
            }
        });
    spawned.is_ok().then_some(receiver)
}

pub struct Playback {
    pub rate: crate::traffic::Rate,
    skips: SkipQueue,
    request: Request,
    video_caps: VideoCaps,
    opening: Option<Receiver<Result<Native, (Error, Option<String>)>>>,
    native: Option<Native>,
    surface: Surface,
    hold: PowerHold,
    pub info: Info,
    pub paused: bool,
    pause_after_seek: bool,
    volume: u64,
    pub error: Option<Error>,
    pub error_detail: Option<String>,
    pub seek_failed: bool,
    elapsed: Instant,
    pending_resume: Option<u64>,
    seeking: Option<(u64, Instant)>,
    ready_at: Option<Instant>,
    last_position: Option<u64>,
    last_motion: Instant,
    decoder_ready: bool,
    decode_rate: DecodeRate,
    rebuffer_count: u32,
    software_decode: bool,
    sw_fallback_used: bool,
    audio_retries: u8,
    retry_at: Option<(Instant, bool)>,
    last_idle_poll: Option<Instant>,
}

impl Playback {
    pub fn open(request: Request, resume_ms: u64) -> Self {
        let force_sw = std::env::var_os("LIBRETV_SOFTWARE_DECODE").is_some();
        let video_caps = video_gl::probe_caps();
        diag_log(&format!(
            "open host={} manifest={} profile={:?} sw={} gpu_yuv={} dmabuf={} resume_ms={} version={}",
            sanitize_url_for_log(&request.url),
            request.manifest.is_some(),
            request.profile,
            force_sw,
            video_caps.gpu_yuv,
            video_caps.dmabuf,
            resume_ms,
            env!("CARGO_PKG_VERSION")
        ));
        let opening = spawn_open(request.clone(), force_sw, video_caps);
        let now = Instant::now();
        Self {
            rate: crate::traffic::Rate::new(now),
            skips: SkipQueue::default(),
            request,
            video_caps,
            opening: opening.as_ref().map(|_| ()).and(opening),
            native: None,
            surface: Surface::default(),
            hold: PowerHold::default(),
            info: Info::default(),
            paused: false,
            pause_after_seek: false,
            volume: 1000,
            error: None,
            error_detail: None,
            seek_failed: false,
            elapsed: now,
            pending_resume: (resume_ms >= 1000).then_some(resume_ms),
            seeking: None,
            ready_at: None,
            last_position: None,
            last_motion: now,
            decoder_ready: false,
            decode_rate: DecodeRate::default(),
            rebuffer_count: 0,
            software_decode: force_sw,
            sw_fallback_used: force_sw,
            audio_retries: 0,
            retry_at: None,
            last_idle_poll: None,
        }
        .finalize_initial_open()
    }

    fn finalize_initial_open(mut self) -> Self {
        if self.opening.is_none() {
            self.error = Some(Error::Runtime);
        }
        self
    }

    pub fn stop(&mut self) {
        self.opening = None;
        self.retry_at = None;
        self.last_idle_poll = None;
        self.hold.update(false);
        self.close_async();
    }

    fn try_recover(&mut self, error: Error, detail: Option<&str>) -> bool {
        if !self.decoder_ready && error == Error::NoAudio && self.audio_retries < MAX_AUDIO_RETRIES
        {
            let delay_ms = AUDIO_RETRY_DELAYS_MS[self.audio_retries as usize];
            self.audio_retries += 1;
            diag_log(&format!(
                "alsa-retry attempt={}/{} delay_ms={} detail={}",
                self.audio_retries,
                MAX_AUDIO_RETRIES,
                delay_ms,
                detail.unwrap_or("-")
            ));
            self.close_async();
            self.retry_at = Some((
                Instant::now() + Duration::from_millis(delay_ms),
                self.software_decode,
            ));
            return true;
        }
        if !self.software_decode
            && !self.sw_fallback_used
            && can_retry_software(error, self.info, detail, self.decoder_ready)
        {
            let dec = self
                .native
                .as_ref()
                .map(Native::decoder_name)
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "hw".to_owned());
            diag_log(&format!(
                "hw-fallback decoder={} err={:?} video_in={} sink_rendered={} sink_dropped={} detail={} -> sw",
                dec,
                error,
                self.info.video_frames_in,
                self.info.video_rendered,
                self.info.video_dropped,
                detail.unwrap_or("-")
            ));
            self.software_decode = true;
            self.sw_fallback_used = true;
            if self.decoder_ready {
                let resume_ms = self.retry_position();
                self.pending_resume = (resume_ms >= 1000).then_some(resume_ms);
                self.seeking = None;
                self.decoder_ready = false;
                self.ready_at = None;
                self.surface.frames.last_pts = None;
            }
            self.close_async();
            self.last_idle_poll = None;
            self.retry_at = Some((Instant::now(), true));
            return true;
        }
        false
    }

    pub fn tick(&mut self, hud_visible: bool, render: bool, awake: bool) -> bool {
        let now = Instant::now();
        if let Some((target, command)) = self.skips.take_due(now) {
            self.seek(target, command);
        }
        let rate_changed = self.native.as_ref()
            .and_then(|native| native.relay.as_ref())
            .is_some_and(|relay| self.rate.update(now, relay.downloaded()));
        let previous = (self.info, self.error, self.seek_failed);
        let previous_visible = (
            self.info.buffering < 100,
            self.info.flags & (abi::READY | abi::ENDED | abi::FAILED),
            self.error,
            self.seek_failed,
        );
        if let Some((due, sw)) = self.retry_at {
            if Instant::now() >= due {
                self.retry_at = None;
                self.info = Info::default();
                self.elapsed = Instant::now();
                self.last_motion = Instant::now();
                self.opening = spawn_open(self.request.clone(), sw, self.video_caps);
                if self.opening.is_none() {
                    self.error = Some(Error::Runtime);
                }
            }
        }
        if let Some(receiver) = self.opening.as_ref() {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err((Error::Runtime, None))),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.opening = None;
                match result {
                    Ok(mut native) => {
                        self.rate = crate::traffic::Rate::new(self.elapsed);
                        if self.pause_after_seek {
                            native.control(abi::VOLUME, 0);
                        } else if self.paused {
                            native.control(abi::PAUSE, 0);
                        } else if self.volume != 1000 {
                            native.control(abi::VOLUME, self.volume);
                        }
                        self.native = Some(native);
                    }
                    Err((error, detail)) => {
                        if !self.try_recover(error, detail.as_deref()) {
                            self.error = Some(error);
                            self.error_detail = detail;
                        }
                    }
                }
            }
        }
        let mut drew_frame = false;
        let idle = (self.paused || self.ended())
            && self.seeking.is_none()
            && self.pending_resume.is_none()
            && self.decoder_ready
            && self.info.buffering >= 100
            && self.error.is_none();
        let should_poll = if idle {
            if self
                .last_idle_poll
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(500))
            {
                self.last_idle_poll = Some(Instant::now());
                true
            } else {
                false
            }
        } else {
            self.last_idle_poll = None;
            true
        };
        if should_poll {
            if let Some(native) = self.native.as_mut().filter(|_| self.error.is_none()) {
                if let Some((error, detail)) = native.poll(&mut self.info) {
                    self.last_idle_poll = None;
                    if !self.try_recover(error, detail.as_deref()) {
                        self.error = Some(error);
                        self.error_detail = detail;
                    }
                }
            }
        }
        if !idle
            && self.decoder_ready
            && !self.paused
            && self.seeking.is_none()
            && previous.0.buffering == 100
            && self.info.buffering < 100
        {
            self.rebuffer_count = self.rebuffer_count.saturating_add(1);
        }
        if !idle {
            if let Some(native) = self.native.as_mut().filter(|_| self.error.is_none()) {
                {
                    let was_uploaded = self.surface.frames.uploaded;
                    let mut ctx = UploadCtx {
                        surface: &mut self.surface,
                        release_sample: native.media.release_sample,
                    };
                    if render || !self.decoder_ready || self.seeking.is_some() {
                        native.next(upload, (&mut ctx as *mut UploadCtx<'_>).cast());
                    }
                    drew_frame = self.surface.frames.uploaded != was_uploaded;
                    if drew_frame && !self.decoder_ready {
                        self.decoder_ready = true;
                        self.ready_at = Some(Instant::now());
                        let decoder = native.decoder_name();
                        let first_ms = self.elapsed.elapsed().as_millis();
                        let path = if self.surface.video.render_path.is_empty() {
                            "unknown"
                        } else {
                            self.surface.video.render_path
                        };
                        trace(format_args!(
                            "first-frame-ms={first_ms} decoder={} sw={} path={path}",
                            if decoder.is_empty() { "-" } else { &decoder },
                            self.software_decode
                        ));
                        diag_log(&format!(
                            "ready decoder={} hw={} sw_mode={} path={path} input={}x{} size={}x{} first_frame_ms={}",
                            if decoder.is_empty() { "-" } else { &decoder },
                            self.info.flags & abi::HW_DECODER != 0,
                            self.software_decode,
                            self.info.input_width,
                            self.info.input_height,
                            self.surface.video.width,
                            self.surface.video.height,
                            first_ms
                        ));
                    }
                    if let Some(resume) = self.pending_resume {
                        if self.seekable() && self.decoder_ready {
                            self.pending_resume = None;
                            self.seek(resume, abi::SEEK_EXACT);
                        } else if self
                            .ready_at
                            .is_some_and(|start| start.elapsed() > Duration::from_secs(4))
                        {
                            self.pending_resume = None;
                            self.seek_failed = true;
                        }
                    }
                }
            }
        }
        if render { self.check_handheld_decode_rate(); }
        else { self.decode_rate.sample = None; }
        if let Some((target, started)) = self.seeking {
            if drew_frame
                && self
                    .position()
                    .is_some_and(|position| position.abs_diff(target) <= 2500)
            {
                self.seeking = None;
                trace(format_args!(
                    "seek-position-ms={} target-ms={target} elapsed-ms={}",
                    self.info.position_ms,
                    started.elapsed().as_millis()
                ));
            } else if started.elapsed() >= Duration::from_secs(8) {
                self.seeking = None;
                self.seek_failed = true;
            }
        }
        if self.pause_after_seek && self.decoder_ready && self.pending_resume.is_none() && self.seeking.is_none() {
            if let Some(native) = self.native.as_mut() {
                native.control(abi::PAUSE, 0);
                native.control(abi::VOLUME, self.volume);
                self.pause_after_seek = false;
            }
        }
        let position = (self.info.position_ms != abi::NO_TIME).then_some(self.info.position_ms);
        if drew_frame
            || position.is_some_and(|current| self.last_position != Some(current))
            || self.paused
        {
            self.last_motion = Instant::now();
        }
        if position.is_some() {
            self.last_position = position;
        }
        if !self.ended()
            && self.error.is_none()
            && self.retry_at.is_none()
            && ((!self.decoder_ready && self.elapsed.elapsed() >= Duration::from_secs(30))
                || (!self.paused
                    && self.decoder_ready
                    && self.last_motion.elapsed() >= Duration::from_secs(24)))
        {
            let detail = self.native.as_ref().and_then(Native::relay_error);
            if !self.try_recover(Error::Timeout, detail.as_deref()) {
                self.error = Some(Error::Timeout);
                if self.error_detail.is_none() {
                    self.error_detail = detail;
                }
            }
        }
        if let Some(error) = self.error {
            if previous.1 != self.error {
                let decoder = self
                    .native
                    .as_ref()
                    .map(Native::decoder_name)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "-".to_owned());
                trace(format_args!(
                    "playback-error={error:?} decoder={decoder} detail={}",
                    self.error_detail.as_deref().unwrap_or("-")
                ));
                diag_log(&format!(
                    "error kind={error:?} decoder={decoder} sw_mode={} audio_retries={} detail={}",
                    self.software_decode,
                    self.audio_retries,
                    self.error_detail.as_deref().unwrap_or("-")
                ));
            }
            self.opening = None;
            self.retry_at = None;
            self.close_async();
        }
        self.hold
            .update(awake && !self.paused && !self.ended() && self.error.is_none());
        if (hud_visible && render) || !self.decoder_ready || self.seeking.is_some() {
            drew_frame || rate_changed || previous != (self.info, self.error, self.seek_failed)
        } else {
            let current_visible = (
                self.info.buffering < 100,
                self.info.flags & (abi::READY | abi::ENDED | abi::FAILED),
                self.error,
                self.seek_failed,
            );
            drew_frame || previous_visible != current_visible
        }
    }

    fn check_handheld_decode_rate(&mut self) {
        let required = abi::HW_DECODER | abi::SEEKABLE;
        let period = self.surface.frames.period;
        if self.sw_fallback_used
            || self.info.flags & required != required
            || !fits_handheld(self.info.input_width, self.info.input_height)
            || self.info.buffering < 100
            || self.info.position_ms == abi::NO_TIME
            || !self.decoder_ready
            || self.paused
            || !self.can_persist()
            || self.error.is_some()
            || self.ended()
            || self.retry_at.is_some()
            || period == 0
            || self.duration().is_some_and(|end| end.saturating_sub(self.info.position_ms) < 1_000)
        {
            self.decode_rate.sample = None;
            return;
        }
        if self.decode_rate.stalled(
            Instant::now(),
            self.info.position_ms,
            self.surface.frames.uploaded,
            period,
        ) {
            self.try_recover(Error::Format, Some("Too few video frames despite a full buffer"));
        }
    }

    pub fn toggle(&mut self) {
        if self.error.is_some() || self.ended() {
            return;
        }
        if self.pause_after_seek {
            self.pause_after_seek = false;
            if let Some(native) = self.native.as_mut() {
                native.control(abi::VOLUME, self.volume);
            }
        }
        let command = if self.paused { abi::PLAY } else { abi::PAUSE };
        if self
            .native
            .as_mut()
            .is_none_or(|native| native.control(command, 0))
        {
            self.paused = !self.paused;
            self.last_idle_poll = None;
            self.decode_rate.sample = None;
            self.hold.update(!self.paused);
            self.last_motion = Instant::now();
        }
    }

    pub fn restore_pause(&mut self) {
        self.paused = true;
        self.pause_after_seek = true;
    }

    pub fn set_volume(&mut self, volume: u64) -> bool {
        self.volume = volume;
        self.pause_after_seek || self.native.as_mut().is_some_and(|native| native.control(abi::VOLUME, volume))
    }

    pub fn configure(&mut self, command: u32, value: u64) -> bool {
        self.native.as_mut().is_some_and(|native| native.control(command, value))
    }

    pub fn seek_absolute(&mut self, position_ms: u64) {
        if self.seekable() {
            self.skips = SkipQueue::default();
            self.seek(position_ms, abi::SEEK_EXACT);
        }
    }

    pub fn skip(&mut self, delta_ms: i64) {
        if !self.seekable() || self.error.is_some() || self.pending_resume.is_some() {
            return;
        }
        let Some(position) = self.target().or_else(|| self.position()) else { return };
        let target = clamp_target(position.saturating_add_signed(delta_ms), self.duration());
        let command = if self.paused || delta_ms.unsigned_abs() <= 2500 {
            abi::SEEK_EXACT
        } else {
            abi::SEEK
        };
        if self.skips.push(Instant::now(), target, command) {
            self.seek(target, command);
        }
    }

    pub fn target(&self) -> Option<u64> {
        self.skips.pending.map(|(target, _)| target)
            .or_else(|| self.seeking.map(|(target, _)| target))
    }

    fn seek(&mut self, target: u64, command: u32) {
        let target = clamp_target(target, self.duration());
        self.seek_failed = !self
            .native
            .as_mut()
            .is_some_and(|native| native.control(command, target));
        if !self.seek_failed {
            self.seeking = Some((target, Instant::now()));
            self.last_idle_poll = None;
            self.surface.frames.last_pts = None;
            self.decode_rate.sample = None;
        }
        self.last_motion = Instant::now();
    }

    pub fn variants(&self) -> Vec<crate::relay::Variant> {
        self.native.as_ref().and_then(|native| native.relay.as_ref())
            .map(Relay::variants).unwrap_or_default()
    }

    pub fn video_format(&self) -> String {
        let name = self.native.as_ref().map(Native::decoder_name).unwrap_or_default();
        let codec = if name.contains("264") { "H.264" }
            else if name.contains("265") || name.contains("hevc") { "H.265" }
            else if name.contains("vp9") { "VP9" }
            else if name.contains("av1") { "AV1" }
            else { name.split([',', '+', ' ']).next().unwrap_or("") };
        if self.info.input_width == 0 { return "—".into(); }
        format!("{}×{}  {codec}", self.info.input_width, self.info.input_height)
    }

    pub fn retry_position(&self) -> u64 {
        self.pending_resume
            .or_else(|| self.target())
            .or_else(|| self.position())
            .unwrap_or(0)
    }

    pub fn can_persist(&self) -> bool {
        self.decoder_ready && self.pending_resume.is_none() && self.target().is_none() && !self.seek_failed
    }

    pub fn position(&self) -> Option<u64> {
        (self.info.position_ms != abi::NO_TIME)
            .then_some(self.info.position_ms)
            .or(self.last_position)
    }

    pub fn duration(&self) -> Option<u64> {
        (self.info.duration_ms != abi::NO_TIME).then_some(self.info.duration_ms)
    }

    pub fn ended(&self) -> bool {
        self.info.flags & abi::ENDED != 0
    }

    pub fn seekable(&self) -> bool {
        self.info.flags & (abi::READY | abi::SEEKABLE) == (abi::READY | abi::SEEKABLE)
    }

    pub fn has_frame(&self) -> bool {
        self.surface.video.draw_handle().is_some()
    }

    pub fn video_frame(&self) -> Option<VideoDraw> {
        self.surface.video.draw_handle()
    }

    fn close_async(&mut self) {
        // Release any active DMABuf EGLImage/GstSample before closing the V4L2 pipeline
        // so all capture buffers return cleanly to the driver pool.
        self.surface.video.release_dmabuf_and_clear();
        if let Some(native) = self.native.take() {
            pipeline_gate().begin_close();
            let pending = PendingClose {
                _native: native,
                _guard: CloseGuard,
            };
            let _ = thread::Builder::new()
                .name("libretv-close".into())
                .spawn(move || {
                    drop(pending);
                });
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.hold.update(false);
        let prefetch = self
            .native
            .as_ref()
            .and_then(|native| native.relay.as_ref())
            .and_then(Relay::prefetch_stats);
        self.close_async();
        trace(format_args!(
            "uploaded-frames={} missing-pts-frames={} pts-discontinuities={}",
            self.surface.frames.uploaded,
            self.surface.frames.missing,
            self.surface.frames.discontinuities,
        ));
        let path = if self.surface.video.render_path.is_empty() {
            "none"
        } else {
            self.surface.video.render_path
        };
        diag_log(&format!(
            "close uploaded={} missing={} discont={} rebuffer_count={} sw_mode={} hw={} path={path}",
            self.surface.frames.uploaded,
            self.surface.frames.missing,
            self.surface.frames.discontinuities,
            self.rebuffer_count,
            self.software_decode,
            self.info.flags & abi::HW_DECODER != 0,
        ));
        if self.info.video_frames_in > 0 {
            diag_log(&format!(
                "video in={} sink_rendered={} sink_dropped={}",
                self.info.video_frames_in, self.info.video_rendered, self.info.video_dropped,
            ));
        }
        if let Some((served, ready, missed)) = prefetch {
            diag_log(&format!("prefetch served={served} ready={ready} fallback={missed}"));
        }
    }
}

fn clamp_target(target: u64, duration: Option<u64>) -> u64 {
    duration.map_or(target, |duration| target.min(duration.saturating_sub(750)))
}

#[derive(Default)]
struct SkipQueue {
    until: Option<Instant>,
    pending: Option<(u64, u32)>,
}

impl SkipQueue {
    fn push(&mut self, now: Instant, target: u64, command: u32) -> bool {
        let immediate = self.until.is_none_or(|until| now >= until);
        self.until = Some(now + Duration::from_millis(180));
        self.pending = (!immediate).then_some((target, command));
        immediate
    }

    fn take_due(&mut self, now: Instant) -> Option<(u64, u32)> {
        if self.until.is_some_and(|until| now >= until) {
            self.until = None;
            return self.pending.take();
        }
        None
    }
}

#[derive(Default)]
struct PowerHold {
    #[cfg(unix)]
    connection: Option<std::os::unix::net::UnixStream>,
    attempted: bool,
}

impl PowerHold {
    fn update(&mut self, enabled: bool) {
        if enabled == self.attempted || !cfg!(feature = "gizlet-os") {
            return;
        }
        self.attempted = enabled;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::net::UnixStream;
            self.connection = None;
            if enabled {
                if let Ok(mut socket) = UnixStream::connect("/run/gizlet/power.sock") {
                    if socket.write_all(b"awake\n").is_ok() {
                        self.connection = Some(socket);
                    }
                }
            }
        }
    }
}

pub fn trace(message: std::fmt::Arguments<'_>) {
    if PRIVATE.load(std::sync::atomic::Ordering::Relaxed) { return; }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("LIBRETV_TRACE").is_some()) {
        eprintln!("libretv {message}");
    }
}

pub fn probe() -> Result<(), Error> {
    let system_fonts = rayui::platform::fonts::Fonts::new(["影盒"]).has_phosphor();
    println!("gizlet_sans={}", if system_fonts { "yes" } else { "no" });
    if let Some(runtime_tag) = std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0")
        .map(PathBuf::from)
        .and_then(|plugins| {
            let runtime = plugins.parent()?.parent()?;
            std::fs::read_to_string(runtime.join("release-tag")).ok()
        })
    {
        println!("runtime-tag={}", runtime_tag.trim());
    }
    let media = Media::get()?;
    let mut output = [0 as c_char; 512];
    let success = unsafe { (media.probe)(output.as_mut_ptr(), output.len()) };
    println!("{}", read_code(&output));
    if success {
        Ok(())
    } else {
        Err(Error::Runtime)
    }
}

unsafe extern "C" fn count_frame(context: *mut c_void, frame: *const Frame) -> bool {
    let info = &mut *context.cast::<Stats>();
    let frame = &*frame;
    if frame.width > 0 && frame.height > 0 && info.last_pts != Some(frame.pts_ns) {
        info.frames += 1;
        info.width = frame.width;
        info.height = frame.height;
        info.last_pts = (frame.pts_ns != abi::NO_TIME).then_some(frame.pts_ns);
        info.position_ms = (frame.position_ms != abi::NO_TIME).then_some(frame.position_ms);
    }
    true
}

#[derive(Default)]
struct Stats {
    frames: u64,
    width: u32,
    height: u32,
    last_pts: Option<u64>,
    position_ms: Option<u64>,
}

pub fn smoke(request: Request) -> Result<(), Error> {
    const SEEK_TARGET_MS: u64 = 6000;
    let started = Instant::now();
    let mut native = Native::open(request).map_err(|(err, detail)| {
        if let Some(detail) = detail {
            trace(format_args!("smoke-open-error={detail}"));
        }
        err
    })?;
    let mut info = Info::default();
    let mut stats = Stats::default();
    let mut seek_started: Option<Instant> = None;
    let mut first_frame_ms = None;
    let mut seek_frame = None;
    while started.elapsed() < Duration::from_secs(24) {
        if let Some((error, detail)) = native.poll(&mut info) {
            if let Some(detail) = detail {
                trace(format_args!("smoke-poll-error={detail}"));
            }
            return Err(error);
        }
        let previous_frames = stats.frames;
        native.next(count_frame, (&mut stats as *mut Stats).cast());
        if stats.frames > previous_frames {
            let first_frame_ms =
                *first_frame_ms.get_or_insert_with(|| started.elapsed().as_millis());
            if let Some(seek_started) = seek_started {
                if let Some(position) = stats
                    .position_ms
                    .filter(|position| position.abs_diff(SEEK_TARGET_MS) <= 500)
                {
                    seek_frame.get_or_insert_with(|| {
                        (position, seek_started.elapsed().as_millis(), stats.frames)
                    });
                }
                if let Some((position, seek_ms, first_after_seek)) = seek_frame {
                    if stats.frames >= first_after_seek + 5 {
                        println!(
                            "{}x{}, first_frame_ms={first_frame_ms}, frames={}, seek_position_ms={position}, seek_elapsed_ms={seek_ms}, input={}x{}",
                            stats.width, stats.height, stats.frames, info.input_width, info.input_height
                        );
                        return Ok(());
                    }
                }
            } else if stats.frames >= 8 && info.flags & abi::SEEKABLE != 0 {
                let before_seek = Instant::now();
                if native.control(abi::SEEK_EXACT, SEEK_TARGET_MS) {
                    seek_started = Some(before_seek);
                    stats.last_pts = None;
                }
            }
        }
        if info.flags & abi::ENDED != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(12));
    }
    Err(Error::Timeout)
}

#[cfg(test)]
mod tests {
    use super::{
        append_diag_line, can_retry_software, classify_with_relay, parse_error_report,
        sanitize_diag_text, sanitize_url_for_log, should_fallback_software, DecodeRate, Error,
        FrameMetrics, PipelineGate, DECODE_RATE_WINDOW,
    };
    use crate::media_abi as abi;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::thread;
    use std::time::{Duration, Instant};
    use url::Url;

    #[test]
    fn rapid_skip_coalesces_and_clamps() {
        let mut queue = super::SkipQueue::default();
        let now = std::time::Instant::now();
        let after = |ms| now + std::time::Duration::from_millis(ms);
        assert!(queue.push(now, 15_000, 3));
        assert!(!queue.push(after(100), 30_000, 3));
        assert!(!queue.push(after(200), 45_000, 3));
        assert_eq!(queue.take_due(after(350)), None);
        assert_eq!(queue.take_due(after(380)), Some((45_000, 3)));
        assert_eq!(queue.take_due(after(500)), None);
        assert_eq!(super::clamp_target(45_000, Some(40_000)), 39_250);
        assert_eq!(super::clamp_target(0, Some(200)), 0);
    }

    #[test]
    fn classifies_relay_http_and_auth_errors_over_generic_format() {
        assert_eq!(
            classify_with_relay(Error::Format, Some("HTTP 403 from bdct06.baidupcs.com")),
            Error::Connection
        );
        assert_eq!(
            classify_with_relay(Error::Format, Some("HTTP 401 from pan.baidu.com")),
            Error::Session
        );
        assert_eq!(
            classify_with_relay(Error::Format, Some("pan.baidu.com: code=-6")),
            Error::Session
        );
        assert_eq!(
            classify_with_relay(Error::Format, Some("Timeout connecting to baidupcs.com")),
            Error::Timeout
        );
        assert_eq!(
            classify_with_relay(Error::Codec, Some("HTTP 403 from cdn")),
            Error::Codec
        );
    }

    #[test]
    fn parses_alsa_audio_errors_as_no_audio_not_format() {
        let (err, detail) = parse_error_report(
            "gst-audio|alsasink0: Could not open audio device for playback. (Device or resource busy)",
        );
        assert_eq!(err, Error::NoAudio);
        assert!(detail.as_deref().unwrap_or("").contains("alsasink0"));
        assert_eq!(classify_with_relay(err, None), Error::NoAudio);
    }

    #[test]
    fn triggers_software_fallback_for_hw_decoder_or_v4l2_negotiation_errors() {
        assert!(should_fallback_software(
            Error::Format,
            abi::HW_DECODER,
            Some("v4l2slh264dec0: Failed to configure H264 decoder")
        ));
        assert!(should_fallback_software(
            Error::Codec,
            abi::HW_DECODER,
            None
        ));
        assert!(should_fallback_software(
            Error::Format,
            0,
            Some("qtdemux0: Internal data stream error. (streaming stopped, reason not-negotiated (-4))")
        ));
        assert!(should_fallback_software(
            Error::Format,
            0,
            Some("DMABuf caps negotiated without VideoMeta")
        ));
        assert!(!should_fallback_software(
            Error::NoAudio,
            abi::HW_DECODER,
            Some("alsasink0: Could not open audio device")
        ));
        assert!(!should_fallback_software(
            Error::Connection,
            abi::HW_DECODER,
            Some("HTTP 403 from baidupcs.com")
        ));
        assert!(!should_fallback_software(
            Error::Format,
            0,
            Some("generic invalid container")
        ));
    }

    #[test]
    fn retries_a_handheld_decoder_failure_without_retrying_network_stalls() {
        let hardware = abi::Info {
            flags: abi::HW_DECODER,
            buffering: 100,
            ..abi::Info::default()
        };
        for (error, ready, can_retry) in [
            (Error::Format, true, true),
            (Error::Codec, false, true),
            (Error::Connection, true, false),
            (Error::Timeout, true, false),
            (Error::Timeout, false, true),
        ] {
            assert_eq!(can_retry_software(error, hardware, None, ready), can_retry);
        }
        assert!(!can_retry_software(
            Error::Timeout,
            abi::Info {
                buffering: 50,
                ..hardware
            },
            None,
            false,
        ));
        assert!(!can_retry_software(
            Error::Format,
            abi::Info::default(),
            Some("not-negotiated"),
            true,
        ));
    }

    #[test]
    fn detects_slow_video_only_while_the_media_clock_advances() {
        let start = Instant::now();
        let period = 40_000_000;
        for (position, frames, stalled) in [(6_000, 150, false), (6_000, 9, true), (100, 0, false)] {
            let mut rate = DecodeRate::default();
            assert!(!rate.stalled(start, 0, 0, period));
            assert_eq!(
                rate.stalled(start + DECODE_RATE_WINDOW, position, frames, period),
                stalled
            );
        }
    }

    #[test]
    fn pipeline_gate_blocks_open_until_async_close_completes() {
        let gate = Arc::new(PipelineGate::new());
        let closed = Arc::new(AtomicBool::new(false));
        gate.begin_close();
        let gate_bg = gate.clone();
        let closed_bg = closed.clone();
        let closer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            closed_bg.store(true, Ordering::SeqCst);
            gate_bg.end_close();
        });
        let started = Instant::now();
        assert!(gate.wait_closed(Duration::from_secs(2)));
        assert!(closed.load(Ordering::SeqCst));
        assert!(started.elapsed() >= Duration::from_millis(60));
        closer.join().unwrap();
    }

    #[test]
    fn sanitizes_diagnostic_urls_and_cookies_and_bounds_log_lines() {
        let url = Url::parse("https://d.pcs.baidu.com/file/abc?sign=SECRET123&bduss=TOPSECRET#frag")
            .unwrap();
        let safe_url = sanitize_url_for_log(&url);
        assert_eq!(safe_url, "https://d.pcs.baidu.com/file/abc");
        assert!(!safe_url.contains("SECRET"));

        let raw = "open https://pan.baidu.com/api/streaming?path=/a.mp4&sign=XYZ Cookie: BDUSS=MYBDUSS; STOKEN=MYSTOKEN; __pus=QUARKSECRET";
        let safe = sanitize_diag_text(raw);
        assert!(!safe.contains("XYZ"));
        assert!(!safe.contains("MYBDUSS"));
        assert!(!safe.contains("MYSTOKEN"));
        assert!(!safe.contains("QUARKSECRET"));
        assert!(safe.contains("https://pan.baidu.com/api/streaming?..."));
        assert!(safe.contains("[REDACTED]"));

        let temp_dir = std::env::temp_dir().join(format!(
            "libretv-diag-test-{}",
            std::process::id()
        ));
        let log_path = temp_dir.join("last-playback.log");
        let _ = std::fs::remove_dir_all(&temp_dir);
        for idx in 0..55 {
            append_diag_line(&log_path, &format!("[+0.{idx:03}s] line-{idx}"));
        }
        let content = std::fs::read_to_string(&log_path).expect("diag log written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 40);
        assert!(lines[0].contains("line-15"));
        assert!(lines[39].contains("line-54"));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn detects_timestamp_gaps_without_counting_seek_or_duplicate_frames() {
        let period = 33_333_333;
        let mut metric = FrameMetrics::default();
        metric.track(0, period, false);
        assert!(metric.duplicate(0));
        metric.track(period, period, false);
        metric.track(period * 4 + 1, period, false);
        metric.last_pts = None;
        metric.track(period * 100, period, true);
        metric.track(period * 101, period, false);
        assert_eq!(metric.missing, 2);
        assert_eq!(metric.uploaded, 5);
    }

    #[test]
    fn relay_e2e_plays_hls_and_range_mp4_when_media_dir_set() {
        use std::io::Cursor;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;
        use std::time::{Duration, Instant};
        use tiny_http::{Header, Method, Response, Server, StatusCode};
        use url::Url;

        let Ok(media_dir) = std::env::var("LIBRETV_E2E_MEDIA_DIR") else {
            return;
        };
        let media_root = PathBuf::from(media_dir);
        let hls_dir = media_root.join("hls480");
        let manifest_path = hls_dir.join("index.m3u8");
        if !manifest_path.exists() {
            return;
        }
        let raw_manifest = std::fs::read_to_string(&manifest_path).expect("read hls480 manifest");

        // 1. HLS through Relay with custom UA (pan.baidu.com) and HEAD -> 403.
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let addr = server.server_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let server_bg = server.clone();
        let hls_bg = hls_dir.clone();
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(Some(req)) = server_bg.recv_timeout(Duration::from_millis(40)) {
                    let ua_ok = req.headers().iter().any(|header| {
                        header.field.equiv("User-Agent")
                            && header.value.as_str() == "pan.baidu.com"
                    });
                    if !ua_ok || *req.method() == Method::Head {
                        let _ = req.respond(Response::empty(403));
                        continue;
                    }
                    let name = req.url().trim_start_matches('/');
                    let file_path = hls_bg.join(name);
                    if let Ok(bytes) = std::fs::read(&file_path) {
                        let resp = Response::new(
                            StatusCode(200),
                            vec![
                                Header::from_bytes("Content-Type", "application/octet-stream")
                                    .unwrap(),
                            ],
                            Cursor::new(bytes.clone()),
                            Some(bytes.len()),
                            None,
                        );
                        let _ = req.respond(resp);
                    } else {
                        let _ = req.respond(Response::empty(404));
                    }
                }
            }
        });
        let entry_url = Url::parse(&format!("http://{addr}/index.m3u8")).unwrap();
        let hls_result = super::smoke(super::Request {
            url: entry_url,
            proxy: None,
            headers: vec![("User-Agent".into(), "pan.baidu.com".into())],
            manifest: Some(raw_manifest),
            profile: super::Profile::Cloud(crate::cloud::Quality::Smooth480),
        });
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=1920x1080\nmissing.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=854x480\nindex.m3u8\n",
        );
        let multi_result = super::smoke(super::Request {
            url: Url::parse(&format!("http://{addr}/master.m3u8")).unwrap(),
            proxy: None,
            headers: vec![("User-Agent".into(), "pan.baidu.com".into())],
            manifest: Some(master.into()),
            profile: super::Profile::Cloud(crate::cloud::Quality::Smooth480),
        });
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert_eq!(hls_result, Ok(()), "HLS via Relay failed: {hls_result:?}");
        assert_eq!(multi_result, Ok(()), "Cloud master failed: {multi_result:?}");

        // 2. Direct MP4 with Range -> 206 Partial Content + HEAD -> 403 + custom UA (netdisk).
        let mp4_moov = media_root.join("480p_moov_end.mp4");
        if mp4_moov.exists() {
            let data = Arc::new(std::fs::read(&mp4_moov).expect("read mp4"));
            let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
            let addr = server.server_addr();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = stop.clone();
            let server_bg = server.clone();
            let data_bg = data.clone();
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    if let Ok(Some(req)) = server_bg.recv_timeout(Duration::from_millis(40)) {
                        let data_req = data_bg.clone();
                        thread::spawn(move || {
                            let ua_ok = req.headers().iter().any(|header| {
                                header.field.equiv("User-Agent")
                                    && header.value.as_str() == "netdisk"
                            });
                            if !ua_ok || *req.method() == Method::Head {
                                let _ = req.respond(Response::empty(403));
                                return;
                            }
                            let total = data_req.len();
                            let range_hdr = req
                                .headers()
                                .iter()
                                .find(|h| h.field.equiv("Range"))
                                .map(|h| h.value.as_str().to_owned());
                            if let Some(range) = range_hdr.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned)) {
                                let (s, e) = range.split_once('-').unwrap_or(("0", ""));
                                let start: usize = s.parse().unwrap_or(0);
                                let end: usize = if e.is_empty() {
                                    total.saturating_sub(1)
                                } else {
                                    e.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                                };
                                if start <= end && start < total {
                                    let slice = data_req[start..=end].to_vec();
                                    let len = slice.len();
                                    let resp = Response::new(
                                        StatusCode(206),
                                        vec![
                                            Header::from_bytes("Content-Type", "video/mp4").unwrap(),
                                            Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
                                            Header::from_bytes(
                                                "Content-Range",
                                                format!("bytes {start}-{end}/{total}"),
                                            )
                                            .unwrap(),
                                        ],
                                        Cursor::new(slice),
                                        Some(len),
                                        None,
                                )
                                .with_chunked_threshold(usize::MAX);
                                    let _ = req.respond(resp);
                                    return;
                                }
                            }
                            let resp = Response::new(
                                StatusCode(200),
                                vec![
                                    Header::from_bytes("Content-Type", "video/mp4").unwrap(),
                                    Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
                                ],
                                Cursor::new(data_req.as_ref().clone()),
                                Some(total),
                                None,
                        )
                        .with_chunked_threshold(usize::MAX);
                            let _ = req.respond(resp);
                        });
                    }
                }
            });
            let mp4_url = Url::parse(&format!("http://{addr}/file/movie")).unwrap();
            let mp4_result = super::smoke(super::Request {
                url: mp4_url,
                proxy: None,
                headers: vec![("User-Agent".into(), "netdisk".into())],
                manifest: None,
                profile: super::Profile::Cloud(crate::cloud::Quality::Original),
            });
            stop.store(true, Ordering::Relaxed);
            let _ = handle.join();
            assert_eq!(mp4_result, Ok(()), "Range MP4 via Relay failed: {mp4_result:?}");
        }

        // 3. Direct MP4 where upstream ignores Range (returns 200 + Accept-Ranges: bytes).
        let mp4_fast = media_root.join("480p_faststart.mp4");
        if mp4_fast.exists() {
            let data = Arc::new(std::fs::read(&mp4_fast).expect("read faststart mp4"));
            let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
            let addr = server.server_addr();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = stop.clone();
            let server_bg = server.clone();
            let data_bg = data.clone();
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    if let Ok(Some(req)) = server_bg.recv_timeout(Duration::from_millis(40)) {
                        let data_req = data_bg.clone();
                        thread::spawn(move || {
                            if *req.method() == Method::Head {
                                let _ = req.respond(Response::empty(403));
                                return;
                            }
                            let resp = Response::new(
                                StatusCode(200),
                                vec![
                                    Header::from_bytes("Content-Type", "video/mp4").unwrap(),
                                    Header::from_bytes("Accept-Ranges", "bytes").unwrap(),
                                ],
                                Cursor::new(data_req.as_ref().clone()),
                                Some(data_req.len()),
                                None,
                        )
                        .with_chunked_threshold(usize::MAX);
                            let _ = req.respond(resp);
                        });
                    }
                }
            });
            let mp4_url = Url::parse(&format!("http://{addr}/file/nonseekable")).unwrap();
            let mut native = super::Native::open(super::Request {
                url: mp4_url,
                proxy: None,
                headers: vec![("User-Agent".into(), "netdisk".into())],
                manifest: None,
                profile: super::Profile::Cloud(crate::cloud::Quality::Original),
            })
            .expect("open non-seekable MP4 through Relay");
            let mut info = super::Info::default();
            let mut stats = super::Stats::default();
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(12) && stats.frames < 10 {
                if let Some((err, detail)) = native.poll(&mut info) {
                    panic!("non-seekable MP4 failed: {err:?} detail={detail:?}");
                }
                native.next(super::count_frame, (&mut stats as *mut super::Stats).cast());
                thread::sleep(Duration::from_millis(12));
            }
            stop.store(true, Ordering::Relaxed);
            let _ = handle.join();
            assert!(stats.frames >= 10, "expected >=10 frames, got {}", stats.frames);
        }
    }
}
