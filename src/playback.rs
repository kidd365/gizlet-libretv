use crate::api::{self, Session};
use crate::media_abi::{self as abi, Frame, Info};
use crate::relay::Relay;
use libloading::Library;
use rayui::ffi;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::mpsc::{self, Receiver};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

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
    open: abi::Open,
    poll: abi::Poll,
    next: abi::Next,
    control: abi::Control,
    close: abi::Close,
    probe: abi::Probe,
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
                open: symbol(&library, b"libretv_media_open")?,
                poll: symbol(&library, b"libretv_media_poll")?,
                next: symbol(&library, b"libretv_media_next")?,
                control: symbol(&library, b"libretv_media_control")?,
                close: symbol(&library, b"libretv_media_close")?,
                probe: symbol(&library, b"libretv_media_probe")?,
                _library: library,
            })
        }
    }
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
}

struct Native {
    media: &'static Media,
    handle: NonNull<c_void>,
    relay: Option<Relay>,
}

unsafe impl Send for Native {}

impl Native {
    fn open(request: Request) -> Result<Self, (Error, Option<String>)> {
        let media = Media::get().map_err(|err| (err, None))?;
        let (relay, uri) = if let Some((server, session)) = request.proxy {
            let (relay, uri) = Relay::open(server, session, &request.url).map_err(|error| {
                if error == api::Error::LoginRequired {
                    (Error::Session, Some("LibreTV session required".into()))
                } else {
                    (Error::Connection, Some("Failed to start local relay".into()))
                }
            })?;
            (Some(relay), uri)
        } else if !request.headers.is_empty() || request.manifest.is_some() {
            let (relay, uri) =
                Relay::open_headers_with_manifest(&request.url, request.headers, request.manifest)
                    .map_err(|_| (Error::Connection, Some("Failed to start local relay".into())))?;
            (Some(relay), uri)
        } else {
            (None, request.url)
        };
        let uri = CString::new(uri.as_str())
            .map_err(|_| (Error::Format, Some("Invalid playback URI".into())))?;
        let mut code = [0 as c_char; 256];
        let handle = unsafe { (media.open)(uri.as_ptr(), code.as_mut_ptr(), code.len()) };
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
        })
    }

    fn control(&mut self, command: u32, time: u64) -> bool {
        unsafe { (self.media.control)(self.handle.as_ptr(), command, time) }
    }

    fn poll(&mut self, info: &mut Info) -> Option<(Error, Option<String>)> {
        let mut code = [0 as c_char; 256];
        unsafe { (self.media.poll)(self.handle.as_ptr(), info, code.as_mut_ptr(), code.len()) };
        (info.flags & abi::FAILED != 0).then(|| {
            let (err, gst_detail) = parse_error_report(&read_code(&code));
            let relay_detail = self.relay_error();
            let final_err = classify_with_relay(err, relay_detail.as_deref());
            (final_err, combine_details(relay_detail, gst_detail))
        })
    }

    fn relay_error(&self) -> Option<String> {
        self.relay.as_ref().and_then(Relay::last_error)
    }

    fn next(&mut self, callback: abi::Deliver, context: *mut c_void) -> bool {
        unsafe { (self.media.next)(self.handle.as_ptr(), callback, context) }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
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
    texture: Option<ffi::Texture2D>,
    padded: Vec<u8>,
    aspect: f32,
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
    fn update(&mut self, frame: &Frame) {
        if self.frames.duplicate(frame.pts_ns)
            && self.texture.is_some_and(|texture| {
                texture.width as u32 == frame.width && texture.height as u32 == frame.height
            })
        {
            return;
        }
        let Some(row) = (frame.width as usize).checked_mul(4) else {
            return;
        };
        let Ok(width) = i32::try_from(frame.width) else {
            return;
        };
        let Ok(height) = i32::try_from(frame.height) else {
            return;
        };
        let Some(required) = frame
            .stride
            .checked_mul(frame.height.saturating_sub(1) as usize)
            .and_then(|length| length.checked_add(row))
        else {
            return;
        };
        if row == 0
            || height <= 0
            || frame.stride < row
            || required > frame.len
            || frame.pixels.is_null()
            || frame.len > isize::MAX as usize
        {
            return;
        }
        let source = unsafe { std::slice::from_raw_parts(frame.pixels, frame.len) };
        let packed = if frame.stride == row {
            &source[..required]
        } else {
            self.padded.resize(row * height as usize, 0);
            for (index, output) in self.padded.chunks_exact_mut(row).enumerate() {
                let start = index * frame.stride;
                output.copy_from_slice(&source[start..start + row]);
            }
            &self.padded
        };
        if self
            .texture
            .is_some_and(|texture| texture.width != width || texture.height != height)
        {
            if let Some(texture) = self.texture.take() {
                unsafe { ffi::UnloadTexture(texture) };
            }
        }
        if let Some(texture) = self.texture {
            unsafe { ffi::UpdateTexture(texture, packed.as_ptr().cast()) };
        } else {
            let image = ffi::Image {
                data: packed.as_ptr().cast_mut().cast(),
                width,
                height,
                mipmaps: 1,
                format: ffi::PixelFormat::PIXELFORMAT_UNCOMPRESSED_R8G8B8A8 as i32,
            };
            let texture = unsafe { ffi::LoadTextureFromImage(image) };
            if texture.id == 0 {
                return;
            }
            unsafe {
                ffi::SetTextureFilter(texture, ffi::TextureFilter::TEXTURE_FILTER_BILINEAR as i32)
            };
            self.texture = Some(texture);
        }
        self.aspect = frame.aspect;
        self.frames
            .track(frame.pts_ns, frame.period_ns, frame.discontinuity);
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let Some(texture) = self.texture.take() {
            unsafe { ffi::UnloadTexture(texture) };
        }
    }
}

unsafe extern "C" fn upload(context: *mut c_void, frame: *const Frame) {
    (&mut *context.cast::<Surface>()).update(&*frame);
}

pub struct Playback {
    opening: Option<Receiver<Result<Native, (Error, Option<String>)>>>,
    native: Option<Native>,
    surface: Surface,
    hold: PowerHold,
    pub info: Info,
    pub paused: bool,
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
}

impl Playback {
    pub fn open(request: Request, resume_ms: u64) -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        let spawned = thread::Builder::new()
            .name("libretv-open".into())
            .spawn(move || {
                let _ = sender.send(Native::open(request));
            });
        let now = Instant::now();
        Self {
            opening: spawned.is_ok().then_some(receiver),
            native: None,
            surface: Surface::default(),
            hold: PowerHold::default(),
            info: Info::default(),
            paused: false,
            error: spawned.is_err().then_some(Error::Runtime),
            error_detail: None,
            seek_failed: false,
            elapsed: now,
            pending_resume: (resume_ms >= 1000).then_some(resume_ms),
            seeking: None,
            ready_at: None,
            last_position: None,
            last_motion: now,
            decoder_ready: false,
        }
    }

    pub fn tick(&mut self) -> bool {
        let previous = (self.info, self.error, self.seek_failed);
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
                        if self.paused {
                            native.control(abi::PAUSE, 0);
                        }
                        self.native = Some(native);
                    }
                    Err((error, detail)) => {
                        self.error = Some(error);
                        self.error_detail = detail;
                    }
                }
            }
        }
        let mut drew_frame = false;
        if let Some(native) = self.native.as_mut().filter(|_| self.error.is_none()) {
            if let Some((error, detail)) = native.poll(&mut self.info) {
                self.error = Some(error);
                self.error_detail = detail;
            }
            if self.error.is_none() {
                let was_uploaded = self.surface.frames.uploaded;
                native.next(upload, (&mut self.surface as *mut Surface).cast());
                drew_frame = self.surface.frames.uploaded != was_uploaded;
                if drew_frame && !self.decoder_ready {
                    self.decoder_ready = true;
                    self.ready_at = Some(Instant::now());
                    trace(format_args!(
                        "first-frame-ms={}",
                        self.elapsed.elapsed().as_millis()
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
            && ((!self.decoder_ready && self.elapsed.elapsed() >= Duration::from_secs(30))
                || (!self.paused
                    && self.decoder_ready
                    && self.last_motion.elapsed() >= Duration::from_secs(24)))
        {
            self.error = Some(Error::Timeout);
            if self.error_detail.is_none() {
                self.error_detail = self.native.as_ref().and_then(Native::relay_error);
            }
        }
        if let Some(error) = self.error {
            if previous.1 != self.error {
                trace(format_args!(
                    "playback-error={error:?} detail={}",
                    self.error_detail.as_deref().unwrap_or("-")
                ));
            }
            self.opening = None;
            self.close_async();
        }
        self.hold
            .update(!self.paused && !self.ended() && self.error.is_none());
        drew_frame || previous != (self.info, self.error, self.seek_failed)
    }

    pub fn toggle(&mut self) {
        if self.error.is_some() || self.ended() {
            return;
        }
        let command = if self.paused { abi::PLAY } else { abi::PAUSE };
        if self
            .native
            .as_mut()
            .is_none_or(|native| native.control(command, 0))
        {
            self.paused = !self.paused;
            self.hold.update(!self.paused);
            self.last_motion = Instant::now();
        }
    }

    pub fn skip(&mut self, delta_ms: i64) {
        let Some(position) = self
            .seeking
            .map(|(target, _)| target)
            .or_else(|| self.position())
        else {
            return;
        };
        self.seek(position.saturating_add_signed(delta_ms), abi::SEEK);
    }

    fn seek(&mut self, target: u64, command: u32) {
        let target = clamp_target(target, self.duration());
        self.seek_failed = !self
            .native
            .as_mut()
            .is_some_and(|native| native.control(command, target));
        if !self.seek_failed {
            self.seeking = Some((target, Instant::now()));
            self.surface.frames.last_pts = None;
        }
        self.last_motion = Instant::now();
    }

    pub fn retry_position(&self) -> u64 {
        self.pending_resume
            .or_else(|| self.seeking.map(|(position, _)| position))
            .or_else(|| self.position())
            .unwrap_or(0)
    }

    pub fn can_persist(&self) -> bool {
        self.decoder_ready && self.pending_resume.is_none() && self.seeking.is_none()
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

    pub fn texture(&self) -> Option<(ffi::Texture2D, f32)> {
        self.surface
            .texture
            .map(|texture| (texture, self.surface.aspect))
    }

    fn close_async(&mut self) {
        if let Some(native) = self.native.take() {
            let _ = thread::Builder::new()
                .name("libretv-close".into())
                .spawn(move || drop(native));
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.hold.update(false);
        self.close_async();
        trace(format_args!(
            "uploaded-frames={} missing-pts-frames={} pts-discontinuities={}",
            self.surface.frames.uploaded,
            self.surface.frames.missing,
            self.surface.frames.discontinuities,
        ));
    }
}

fn clamp_target(target: u64, duration: Option<u64>) -> u64 {
    duration.map_or(target, |duration| target.min(duration.saturating_sub(750)))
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
    if std::env::var_os("LIBRETV_TRACE").is_some() {
        eprintln!("libretv {message}");
    }
}

pub fn probe() -> Result<(), Error> {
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

unsafe extern "C" fn count_frame(context: *mut c_void, frame: *const Frame) {
    let info = &mut *context.cast::<Stats>();
    let frame = &*frame;
    if frame.width > 0 && frame.height > 0 && info.last_pts != Some(frame.pts_ns) {
        info.frames += 1;
        info.width = frame.width;
        info.height = frame.height;
        info.last_pts = (frame.pts_ns != abi::NO_TIME).then_some(frame.pts_ns);
        info.position_ms = (frame.position_ms != abi::NO_TIME).then_some(frame.position_ms);
    }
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
                            "{}x{}, first_frame_ms={first_frame_ms}, frames={}, seek_position_ms={position}, seek_elapsed_ms={seek_ms}",
                            stats.width, stats.height, stats.frames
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
    use super::{classify_with_relay, Error, FrameMetrics};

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
        });
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert_eq!(hls_result, Ok(()), "HLS via Relay failed: {hls_result:?}");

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
