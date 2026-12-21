mod media_abi;
mod streams;

use gst::prelude::*;
use gst_video::VideoFrameExt;
use media_abi::*;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const POLL_INFO_EVERY: Duration = Duration::from_millis(200);
const VIDEO_MAX_WIDTH: i32 = 640;
const VIDEO_MAX_HEIGHT: i32 = 480;
const VIDEO_MAX_LATENESS_NS: i64 = 45 * 1_000_000;
const HANDHELD_LATENCY_MS: u64 = 130;
const RENDER_QUEUE_FRAMES: u32 = 2;
const APPSINK_MAX_BUFFERS: u32 = 2;
const ALLOCATION_MIN_BUFFERS: u32 = 5;
const ALSA_BUFFER_TIME_US: i64 = 400_000;
const ALSA_LATENCY_TIME_US: i64 = 40_000;
const ALSA_DRIFT_TOLERANCE_US: i64 = 60_000;
const HLS_MAX_BITRATE: u32 = 2_000_000;
const HLS_START_BITRATE: u32 = 1_000_000;
const VOD_START_BITRATE: u32 = 650_000;
const VOD_MAX_BITRATE: u32 = 850_000;
const VOD_HLS_PREROLL_SECS: u64 = 5;
const VOD_HLS_READ_AHEAD_SECS: u64 = 28;
const VOD_HLS_BUFFER_LIMIT_SECS: u64 = 30;
const VOD_HTTP_BUFFER_SECS: u64 = 24;
const VOD_HTTP_BUFFER_BYTES: i32 = 12 * 1024 * 1024;
const CLOUD_HTTP_BUFFER_SECS: u64 = 14;
const CLOUD_HTTP_BUFFER_BYTES: i32 = 16 * 1024 * 1024;
const CLOUD_HTTP_START_FRACTION: f64 = 0.35;
const HANDHELD_H264_DECODER: &str = "v4l2slh264dec";

struct DmaBufApi {
    is_dmabuf_memory: unsafe extern "C" fn(*mut c_void) -> c_int,
    dmabuf_memory_get_fd: unsafe extern "C" fn(*mut c_void) -> c_int,
}

fn dmabuf_api() -> Option<&'static DmaBufApi> {
    static API: OnceLock<Option<DmaBufApi>> = OnceLock::new();
    API.get_or_init(|| {
        #[cfg(unix)]
        unsafe {
            for name in [
                c"libgstallocators-1.0.so.0",
                c"libgstallocators-1.0.so",
            ] {
                let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if handle.is_null() {
                    continue;
                }
                let is_fn = libc::dlsym(handle, c"gst_is_dmabuf_memory".as_ptr());
                let fd_fn = libc::dlsym(handle, c"gst_dmabuf_memory_get_fd".as_ptr());
                if !is_fn.is_null() && !fd_fn.is_null() {
                    return Some(DmaBufApi {
                        is_dmabuf_memory: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void) -> c_int,
                        >(is_fn),
                        dmabuf_memory_get_fd: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void) -> c_int,
                        >(fd_fn),
                    });
                }
                libc::dlclose(handle);
            }
            None
        }
        #[cfg(not(unix))]
        {
            None
        }
    })
    .as_ref()
}

fn parse_drm_format(text: &str) -> Option<(u32, u64)> {
    let (fourcc_text, mod_text) = match text.split_once(':') {
        Some((fourcc, modifier)) => (fourcc, Some(modifier)),
        None => (text, None),
    };
    let bytes = fourcc_text.as_bytes();
    if bytes.len() != 4 {
        return None;
    }
    let fourcc = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let modifier = match mod_text {
        None => 0,
        Some(raw) => {
            let trimmed = raw
                .strip_prefix("0x")
                .or_else(|| raw.strip_prefix("0X"))
                .unwrap_or(raw);
            u64::from_str_radix(trimmed, 16).ok()?
        }
    };
    Some((fourcc, modifier))
}

fn color_flags_from_string(colorimetry: Option<&str>, height: u32) -> u32 {
    let Some(raw) = colorimetry else {
        return if height >= 720 { COLOR_BT709 } else { 0 };
    };
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("bt709")
        || trimmed.eq_ignore_ascii_case("smpte240m")
        || trimmed.eq_ignore_ascii_case("bt2020")
        || trimmed.eq_ignore_ascii_case("bt2020-10")
    {
        return COLOR_BT709;
    }
    if trimmed.eq_ignore_ascii_case("bt601")
        || trimmed.eq_ignore_ascii_case("bt601-5")
        || trimmed.eq_ignore_ascii_case("bt601-6")
    {
        return 0;
    }
    if trimmed.eq_ignore_ascii_case("bt709-full") {
        return COLOR_BT709 | COLOR_FULL_RANGE;
    }
    if trimmed.eq_ignore_ascii_case("bt601-full") || trimmed == "2:4:5:4" {
        return COLOR_FULL_RANGE;
    }
    // GStreamer numeric colorimetry format: range:matrix:transfer:primaries
    // range: 1=full (0-255), 2=limited (16-235)
    // matrix: 3=BT709, 4=FCC, 5=BT601, 6=BT2020
    let mut parts = trimmed.split(':');
    if let (Some(range), Some(matrix)) = (parts.next(), parts.next()) {
        let mut flags = 0u32;
        if range == "1" {
            flags |= COLOR_FULL_RANGE;
        }
        match matrix {
            "3" | "6" => flags |= COLOR_BT709,
            "4" | "5" => {}
            _ if height >= 720 => flags |= COLOR_BT709,
            _ => {}
        }
        return flags;
    }
    if height >= 720 {
        COLOR_BT709
    } else {
        0
    }
}

fn displayable(flags: gst::BufferFlags) -> bool {
    !flags.intersects(gst::BufferFlags::CORRUPTED | gst::BufferFlags::DECODE_ONLY)
}

fn nv12_plane_span(width: u32, height: u32, plane: usize, stride: u32) -> Option<usize> {
    let (row_bytes, rows) = match plane {
        0 => (width, height),
        1 => (width.div_ceil(2).checked_mul(2)?, height.div_ceil(2)),
        _ => return None,
    };
    if row_bytes == 0 || stride < row_bytes {
        return None;
    }
    (stride as usize)
        .checked_mul(rows.checked_sub(1)? as usize)?
        .checked_add(row_bytes as usize)
}

fn caps_has_dmabuf(caps: &gst::CapsRef) -> bool {
    caps.features(0)
        .is_some_and(|features| features.contains("memory:DMABuf"))
}

fn configure_hls(element: &gst::Element, smooth_vod: bool, cloud: bool) {
    let (start, max, high, limit) = if smooth_vod {
        (
            VOD_START_BITRATE,
            VOD_MAX_BITRATE,
            VOD_HLS_READ_AHEAD_SECS,
            VOD_HLS_BUFFER_LIMIT_SECS,
        )
    } else if cloud {
        (HLS_START_BITRATE, HLS_MAX_BITRATE, 16, 18)
    } else {
        (HLS_START_BITRATE, HLS_MAX_BITRATE, 10, 12)
    };
    let second = gst::ClockTime::SECOND.nseconds();
    element.set_property("start-bitrate", start);
    element.set_property("max-bitrate", max);
    element.set_property("max-buffering-time", limit * second);
    element.set_property("high-watermark-time", high * second);
    if smooth_vod {
        element.set_property("low-watermark-time", VOD_HLS_PREROLL_SECS * second);
        element.set_property("bandwidth-target-ratio", 0.65f32);
    }
}

fn media_op_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn saved_hw_ranks() -> &'static Mutex<Vec<(String, gst::Rank)>> {
    static RANKS: OnceLock<Mutex<Vec<(String, gst::Rank)>>> = OnceLock::new();
    RANKS.get_or_init(|| Mutex::new(Vec::new()))
}

fn is_hw_video_decoder(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("v4l2")
        || lower.contains("mpp")
        || lower.contains("vaapi")
        || lower.starts_with("omx")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeMode {
    PreferSoftware,
    SoftwareOnly,
    AllowHandheldH264,
    AllowHardware,
}

fn resolve_decode_mode(
    open_flags: u32,
    env_software: bool,
    env_hardware: bool,
    gizlet_os: bool,
) -> DecodeMode {
    if (open_flags & OPEN_SOFTWARE_DECODE != 0) || env_software {
        DecodeMode::SoftwareOnly
    } else if env_hardware {
        DecodeMode::AllowHardware
    } else if gizlet_os {
        DecodeMode::AllowHandheldH264
    } else {
        DecodeMode::PreferSoftware
    }
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| {
        let text = value.to_string_lossy();
        let trimmed = text.trim();
        !trimmed.is_empty() && trimmed != "0"
    })
}

fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| env_flag_enabled("LIBRETV_TRACE"))
}

fn target_hw_decoder_rank(mode: DecodeMode, name: &str, original: gst::Rank) -> gst::Rank {
    match mode {
        DecodeMode::SoftwareOnly => gst::Rank::NONE,
        DecodeMode::AllowHardware => original,
        DecodeMode::AllowHandheldH264 if name == HANDHELD_H264_DECODER => original,
        DecodeMode::PreferSoftware | DecodeMode::AllowHandheldH264 => {
            original.min(gst::Rank::MARGINAL)
        }
    }
}

fn apply_decode_mode(mode: DecodeMode) {
    let Ok(mut saved) = saved_hw_ranks().lock() else {
        return;
    };
    let factories = gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
        gst::Rank::NONE,
    );
    for factory in factories {
        let name = factory.name().to_string();
        if !is_hw_video_decoder(&name) {
            continue;
        }
        let original = if let Some((_, rank)) = saved.iter().find(|(saved_name, _)| saved_name == &name) {
            *rank
        } else {
            let rank = factory.rank();
            saved.push((name.clone(), rank));
            rank
        };
        let target = target_hw_decoder_rank(mode, &name, original);
        if factory.rank() != target {
            factory.set_rank(target);
        }
    }
}

fn video_sink_caps(gpu_yuv: bool, allow_dmabuf: bool) -> gst::Caps {
    if !gpu_yuv {
        return gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", gst::IntRange::new(1, VIDEO_MAX_WIDTH))
            .field("height", gst::IntRange::new(1, VIDEO_MAX_HEIGHT))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
    }
    let mut caps = gst::Caps::new_empty();
    let caps_mut = caps.get_mut().expect("unique caps");
    if allow_dmabuf && dmabuf_api().is_some() {
        caps_mut.append_structure_full(
            gst::Structure::builder("video/x-raw")
                .field("format", "DMA_DRM")
                .field("drm-format", "NV12")
                .build(),
            Some(gst::CapsFeatures::new(["memory:DMABuf"])),
        );
        caps_mut.append_structure_full(
            gst::Structure::builder("video/x-raw")
                .field("format", "NV12")
                .build(),
            Some(gst::CapsFeatures::new(["memory:DMABuf"])),
        );
    }
    caps_mut.append_structure(
        gst::Structure::builder("video/x-raw")
            .field("format", gst::List::new(["NV12", "I420"]))
            .build(),
    );
    caps_mut.append_structure(
        gst::Structure::builder("video/x-raw")
            .field("format", "RGBA")
            .build(),
    );
    caps
}

fn install_allocation_probe(sink: &gst_app::AppSink) {
    let Some(sink_pad) = sink.static_pad("sink") else {
        return;
    };
    sink_pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, |_, info| {
        if let Some(gst::PadProbeData::Query(query)) = &mut info.data {
            if let gst::QueryViewMut::Allocation(alloc) = query.view_mut() {
                alloc.add_allocation_meta::<gst_video::VideoMeta>(None);
                let (caps, need_pool) = alloc.get();
                if need_pool {
                    let size = caps
                        .and_then(|c| gst_video::VideoInfo::from_caps(c).ok())
                        .map(|vi| vi.size() as u32)
                        .unwrap_or(0);
                    alloc.add_allocation_pool(
                        None::<&gst::BufferPool>,
                        size,
                        ALLOCATION_MIN_BUFFERS,
                        0,
                    );
                }
                return gst::PadProbeReturn::Handled;
            }
        }
        gst::PadProbeReturn::Ok
    });
}

fn video_appsink(gpu_yuv: bool, allow_dmabuf: bool) -> gst_app::AppSink {
    let caps = video_sink_caps(gpu_yuv, allow_dmabuf);
    let sink = gst_app::AppSink::builder()
        .caps(&caps)
        .max_buffers(APPSINK_MAX_BUFFERS)
        .drop(true)
        .wait_on_eos(false)
        .enable_last_sample(false)
        .sync(true)
        .build();
    sink.set_property("qos", true);
    sink.set_property("max-lateness", VIDEO_MAX_LATENESS_NS);
    if gpu_yuv {
        install_allocation_probe(&sink);
    }
    sink
}

fn configure_videoconvert(convert: &gst::Element) {
    if convert.has_property("n-threads", None) {
        convert.set_property("n-threads", 2u32);
    }
    if convert.has_property("dither", None) {
        convert.set_property_from_str("dither", "none");
    }
    if convert.has_property("chroma-mode", None) {
        convert.set_property_from_str("chroma-mode", "none");
    }
    if convert.has_property("qos", None) {
        convert.set_property("qos", true);
    }
}

fn build_video_sink(sink: &gst_app::AppSink, queue_frames: bool, gpu_yuv: bool) -> gst::Element {
    let sink_element: gst::Element = sink.clone().upcast();
    let render_queue = queue_frames
        .then(|| {
            gst::ElementFactory::make("queue")
                .name("palmreel-render-queue")
                .property("max-size-buffers", RENDER_QUEUE_FRAMES)
                .property("max-size-bytes", 0u32)
                .property("max-size-time", 0u64)
                .build()
                .ok()
        })
        .flatten();

    let mut chain: Vec<gst::Element> = Vec::with_capacity(4);
    if gpu_yuv {
        // GStreamer 1.24+ videoconvert supports video/x-raw(ANY) passthrough for
        // DMA_DRM, NV12, and I420 (zero CPU work, zero copy) while still converting
        // exotic formats (e.g. 10-bit or Y42B) instead of failing negotiation.
        if let Ok(convert) = gst::ElementFactory::make("videoconvert").build() {
            configure_videoconvert(&convert);
            chain.push(convert);
        }
    } else if let Ok(combined) = gst::ElementFactory::make("videoconvertscale").build() {
        if combined.has_property("method", None) {
            combined.set_property_from_str("method", "bilinear");
        }
        configure_videoconvert(&combined);
        chain.push(combined);
    } else if let (Ok(scale), Ok(convert)) = (
        gst::ElementFactory::make("videoscale").build(),
        gst::ElementFactory::make("videoconvert").build(),
    ) {
        if scale.has_property("n-threads", None) {
            scale.set_property("n-threads", 2u32);
        }
        if scale.has_property("method", None) {
            scale.set_property_from_str("method", "bilinear");
        }
        if scale.has_property("qos", None) {
            scale.set_property("qos", true);
        }
        configure_videoconvert(&convert);
        chain.push(scale);
        chain.push(convert);
    } else {
        return sink_element;
    }

    if let Some(queue) = render_queue {
        chain.push(queue);
    }
    chain.push(sink_element.clone());

    let bin = gst::Bin::with_name("libretv-video-sink");
    let refs: Vec<&gst::Element> = chain.iter().collect();
    if bin.add_many(&refs).is_err() || gst::Element::link_many(&refs).is_err() {
        let _ = bin.remove(&sink_element);
        return sink_element;
    }
    let Some(target_pad) = chain[0].static_pad("sink") else {
        let _ = bin.remove(&sink_element);
        return sink_element;
    };
    let Ok(ghost) = gst::GhostPad::with_target(&target_pad) else {
        let _ = bin.remove(&sink_element);
        return sink_element;
    };
    if bin.add_pad(&ghost).is_err() {
        let _ = bin.remove(&sink_element);
        return sink_element;
    }
    bin.upcast()
}

fn configure_alsasink(audio: &gst::Element) {
    if audio.has_property("buffer-time", None) {
        audio.set_property("buffer-time", ALSA_BUFFER_TIME_US);
    }
    if audio.has_property("latency-time", None) {
        audio.set_property("latency-time", ALSA_LATENCY_TIME_US);
    }
    if audio.has_property("drift-tolerance", None) {
        audio.set_property("drift-tolerance", ALSA_DRIFT_TOLERANCE_US);
    }
}

fn configure_presentation_clock(pipeline: &gst::Pipeline, handheld: bool) {
    if handheld {
        pipeline.set_latency(gst::ClockTime::from_mseconds(HANDHELD_LATENCY_MS));
    }
}

#[derive(Default)]
struct DecoderTracker {
    video_decoders: Vec<String>,
    audio_decoders: Vec<String>,
    used_hw_video: bool,
    video_output: Option<gst::glib::WeakRef<gst::Pad>>,
    coded_size: Option<(u32, u32)>,
}

fn observe_decoder_size(element: &gst::Element, decoders: &Arc<Mutex<DecoderTracker>>) {
    let Some(input) = element.static_pad("sink") else { return };
    let tracker = Arc::downgrade(decoders);
    input.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, probe| {
        if let Some(gst::EventView::Caps(event)) = probe.event().map(|event| event.view()) {
            if let Some(tracker) = tracker.upgrade() {
                if let Ok(mut state) = tracker.lock() {
                    state.coded_size = video_size(event.caps());
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
}

fn video_size(caps: &gst::CapsRef) -> Option<(u32, u32)> {
    let format = caps.structure(0)?;
    let width = u32::try_from(format.get::<i32>("width").ok()?).ok()?;
    let height = u32::try_from(format.get::<i32>("height").ok()?).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

impl DecoderTracker {
    fn record(&mut self, name: &str, klass: &str) {
        if klass.contains("Video") {
            if !self.video_decoders.iter().any(|item| item == name) {
                self.video_decoders.push(name.to_owned());
            }
            if is_hw_video_decoder(name) {
                self.used_hw_video = true;
            }
        } else if klass.contains("Audio") && !self.audio_decoders.iter().any(|item| item == name) {
            self.audio_decoders.push(name.to_owned());
        }
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.video_decoders.is_empty() {
            parts.push(self.video_decoders.join(","));
        }
        if !self.audio_decoders.is_empty() {
            parts.push(self.audio_decoders.join(","));
        }
        parts.join("+")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GstErrorKind {
    NotAuthorized,
    AudioResource,
    NetworkRead,
    NotFound,
    CodecNotFound,
    Other,
}

fn is_audio_sink_source(src_name: &str, msg_text: &str) -> bool {
    let src = src_name.to_ascii_lowercase();
    if src.contains("alsa")
        || src.contains("audiosink")
        || src.contains("pulse")
        || src.contains("pipewire")
        || src.contains("autoaudiosink")
    {
        return true;
    }
    src.contains("playsink") && msg_text.to_ascii_lowercase().contains("audiosink")
}

fn classify_gst_error(kind: GstErrorKind, src_name: &str, msg_text: &str) -> &'static str {
    if is_hw_video_decoder(src_name) {
        return "gst-stream";
    }
    if is_audio_sink_source(src_name, msg_text) || kind == GstErrorKind::AudioResource {
        return "gst-audio";
    }
    match kind {
        GstErrorKind::NotAuthorized => "session",
        GstErrorKind::NetworkRead | GstErrorKind::NotFound => "network",
        GstErrorKind::CodecNotFound => "codec",
        GstErrorKind::AudioResource => "gst-audio",
        GstErrorKind::Other => "gst-stream",
    }
}

fn strip_url_queries(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("http://").or_else(|| rest.find("https://")) {
        out.push_str(&rest[..pos]);
        let url_part = &rest[pos..];
        let end = url_part
            .find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ')' | '"' | '\''))
            .unwrap_or(url_part.len());
        let token = &url_part[..end];
        if let Some(qpos) = token.find(['?', '#']) {
            out.push_str(&token[..qpos]);
            out.push_str("?...");
        } else {
            out.push_str(token);
        }
        rest = &url_part[end..];
    }
    out.push_str(rest);
    out
}

fn extract_debug_hint(debug_text: &str, msg_text: &str) -> Option<String> {
    let line = debug_text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    if line.is_empty() || line == msg_text || line.contains("/GstPlayBin3:") {
        return None;
    }
    let cleaned = strip_url_queries(line);
    let compact: String = cleaned
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect();
    (!compact.is_empty()).then_some(compact)
}

struct Player {
    streams: streams::Streams,
    speed: f64,
    pipeline: gst::Pipeline,
    bus: gst::Bus,
    sink: gst_app::AppSink,
    video_frames_in: Arc<AtomicU64>,
    used_hw_video: Arc<AtomicBool>,
    decoders: Arc<Mutex<DecoderTracker>>,
    info: Info,
    failure: Option<String>,
    pending_preroll: bool,
    prerolled: bool,
    wants_playback: bool,
    cloud: bool,
    requested_state: gst::State,
    last_query: Option<Instant>,
    last_delivered_pts: Option<u64>,
    allow_dmabuf: bool,
    dmabuf_rejected: bool,
}

impl Player {
    fn open(uri: &str, open_flags: u32) -> Result<Self, String> {
        let _guard = media_op_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gst::init().map_err(|err| format!("gst-init|{err}"))?;
        let handheld = cfg!(feature = "gizlet-os");
        let decode_mode = resolve_decode_mode(
            open_flags,
            env_flag_enabled("LIBRETV_SOFTWARE_DECODE"),
            env_flag_enabled("LIBRETV_HW_DECODE"),
            handheld,
        );
        let smooth_vod = open_flags & OPEN_SMOOTH_VOD != 0;
        let cloud = open_flags & OPEN_CLOUD != 0;
        let gpu_yuv =
            (open_flags & OPEN_GPU_YUV != 0) && !env_flag_enabled("LIBRETV_DISABLE_GPU_YUV");
        let allow_dmabuf = gpu_yuv
            && (open_flags & OPEN_DMABUF != 0)
            && !env_flag_enabled("LIBRETV_DISABLE_DMABUF");
        apply_decode_mode(decode_mode);
        let sink = video_appsink(gpu_yuv, allow_dmabuf);
        let video_sink = build_video_sink(&sink, handheld || smooth_vod || gpu_yuv, gpu_yuv);
        let video_frames_in = Arc::new(AtomicU64::new(0));
        if let Some(pad) = video_sink.static_pad("sink") {
            let counter = Arc::clone(&video_frames_in);
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                counter.fetch_add(1, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        }
        let pipeline = gst::ElementFactory::make("playbin3")
            .build()
            .map_err(|err| format!("gst-playbin|{err}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "gst-playbin|invalid pipeline".to_owned())?;
        pipeline.set_property("uri", uri);
        pipeline.set_property("video-sink", &video_sink);
        // native-video prevents playsink from inserting redundant software videoconvert/videoscale.
        let streams = streams::Streams::new(&pipeline);
        pipeline.set_property_from_str("flags", "soft-volume+audio+video+text+buffering+native-video");
        if let Ok(filter) = gst::ElementFactory::make("scaletempo").build() {
            pipeline.set_property("audio-filter", filter);
        }
        configure_presentation_clock(&pipeline, handheld);
        let (seconds, bytes) = if smooth_vod {
            (VOD_HTTP_BUFFER_SECS, VOD_HTTP_BUFFER_BYTES)
        } else if cloud {
            (CLOUD_HTTP_BUFFER_SECS, CLOUD_HTTP_BUFFER_BYTES)
        } else {
            (4, 6 * 1024 * 1024)
        };
        pipeline.set_property(
            "buffer-duration",
            (seconds * gst::ClockTime::SECOND.nseconds()) as i64,
        );
        pipeline.set_property("buffer-size", bytes);
        if std::env::var_os("GIZLET_APP_DIR").is_some()
            || std::env::var_os("LIBRETV_TEST_AUDIO").is_some()
        {
            let name = if std::env::var_os("LIBRETV_TEST_AUDIO").is_some() {
                "fakesink"
            } else {
                "alsasink"
            };
            let audio = gst::ElementFactory::make(name)
                .build()
                .map_err(|err| format!("gst-audio|{name}: {err}"))?;
            audio.set_property("sync", true);
            if name == "alsasink" {
                configure_alsasink(&audio);
            }
            pipeline.set_property("audio-sink", &audio);
        }
        let decoders = Arc::new(Mutex::new(DecoderTracker::default()));
        let decoders_cb = decoders.clone();
        let used_hw_video = Arc::new(AtomicBool::new(false));
        let used_hw_cb = used_hw_video.clone();
        pipeline.connect("element-setup", false, move |parameters| {
            if let Ok(element) = parameters[1].get::<gst::Element>() {
                if let Some(factory) = element.factory() {
                    let factory_name = factory.name();
                    match factory_name.as_str() {
                        "hlsdemux2" => configure_hls(&element, smooth_vod, cloud),
                        "urisourcebin" if cloud && element.has_property("high-watermark", None) => {
                            element.set_property("high-watermark", CLOUD_HTTP_START_FRACTION);
                        }
                        "avdec_h264" | "avdec_h265" => {
                            if element.has_property("max-threads", None) {
                                element.set_property_from_str("max-threads", "3");
                            }
                        }
                        "souphttpsrc" => {
                            if element.has_property("timeout", None) {
                                element.set_property_from_str("timeout", "25");
                            }
                            if element.has_property("retries", None) {
                                element.set_property_from_str("retries", "3");
                            }
                        }
                        _ => {}
                    }
                    if let Some(klass) = factory.metadata("klass") {
                        if klass.contains("Decoder") {
                            if klass.contains("Video") {
                                if element.has_property("discard-corrupted-frames", None) {
                                    element.set_property("discard-corrupted-frames", true);
                                }
                                if cloud {
                                    observe_decoder_size(&element, &decoders_cb);
                                }
                            }
                            if let Ok(mut tracker) = decoders_cb.lock() {
                                tracker.record(factory_name.as_str(), klass);
                                if tracker.used_hw_video {
                                    used_hw_cb.store(true, Ordering::Release);
                                }
                                if klass.contains("Video") {
                                    tracker.video_output =
                                        element.static_pad("src").map(|pad| pad.downgrade());
                                }
                            }
                            if trace_enabled() {
                                eprintln!("libretv decoder={factory_name}");
                            }
                        }
                    }
                }
            }
            None
        });
        let bus = pipeline
            .bus()
            .ok_or_else(|| "gst-playbin|missing pipeline bus".to_owned())?;
        let mut player = Self {
            streams,
            speed: 1.0,
            pipeline,
            bus,
            sink,
            video_frames_in,
            used_hw_video,
            decoders,
            info: Info {
                buffering: 100,
                ..Info::default()
            },
            failure: None,
            pending_preroll: true,
            prerolled: false,
            wants_playback: true,
            cloud,
            requested_state: gst::State::Paused,
            last_query: None,
            last_delivered_pts: None,
            allow_dmabuf,
            dmabuf_rejected: false,
        };
        match player.pipeline.set_state(gst::State::Paused) {
            Ok(gst::StateChangeSuccess::Async) => {}
            Ok(_) => player.prerolled = true,
            Err(_) => {
                player.poll();
                return Err(player
                    .failure
                    .take()
                    .unwrap_or_else(|| "gst-start|pipeline failed to start".to_owned()));
            }
        }
        Ok(player)
    }

    fn poll(&mut self) {
        let was_buffering = self.info.buffering < 100;
        let mut clock_lost = false;
        if self.used_hw_video.load(Ordering::Acquire) {
            self.info.flags |= HW_DECODER;
        }
        for _ in 0..256 {
            let Some(message) = self.bus.pop() else { break };
            use gst::MessageView;
            match message.view() {
                MessageView::StreamCollection(message) => self.streams.collect(&message.stream_collection(), &mut self.info),
                MessageView::StreamsSelected(message) => self.streams.selected(&message.streams(), &mut self.info),
                MessageView::Error(error) => {
                    let gerr = error.error();
                    let kind = if gerr.matches(gst::ResourceError::NotAuthorized) {
                        GstErrorKind::NotAuthorized
                    } else if gerr.matches(gst::ResourceError::Busy)
                        || gerr.matches(gst::ResourceError::OpenWrite)
                        || gerr.matches(gst::ResourceError::OpenReadWrite)
                        || gerr.matches(gst::ResourceError::Settings)
                        || gerr.matches(gst::ResourceError::Write)
                    {
                        GstErrorKind::AudioResource
                    } else if gerr.matches(gst::ResourceError::OpenRead)
                        || gerr.matches(gst::ResourceError::Read)
                    {
                        GstErrorKind::NetworkRead
                    } else if gerr.matches(gst::ResourceError::NotFound) {
                        GstErrorKind::NotFound
                    } else if gerr.matches(gst::StreamError::CodecNotFound) {
                        GstErrorKind::CodecNotFound
                    } else {
                        GstErrorKind::Other
                    };
                    let src_name = error
                        .src()
                        .map(|src| src.name().to_string())
                        .unwrap_or_default();
                    let msg_text = gerr.message().to_owned();
                    let category = classify_gst_error(kind, &src_name, &msg_text);
                    let debug_text = error
                        .debug()
                        .map(|debug| debug.to_string())
                        .unwrap_or_default();
                    if std::env::var_os("LIBRETV_TRACE").is_some() {
                        eprintln!(
                            "libretv gst-error category={category} src={src_name} msg={msg_text} debug={debug_text}"
                        );
                    }
                    let mut summary = if src_name.is_empty() {
                        msg_text.clone()
                    } else {
                        format!("{src_name}: {msg_text}")
                    };
                    if let Some(hint) = extract_debug_hint(&debug_text, &msg_text) {
                        summary.push_str(" (");
                        summary.push_str(&hint);
                        summary.push(')');
                    }
                    let decoder_summary = self.decoder_summary();
                    if !decoder_summary.is_empty() && !summary.contains(&decoder_summary) {
                        summary.push_str(" [dec=");
                        summary.push_str(&decoder_summary);
                        summary.push(']');
                    }
                    let compact: String = summary
                        .chars()
                        .filter(|character| !character.is_control())
                        .take(220)
                        .collect();
                    if self.failure.is_none() {
                        self.failure = Some(format!("{category}|{compact}"));
                    }
                    self.info.flags |= FAILED;
                }
                MessageView::Eos(_) => self.info.flags |= ENDED,
                MessageView::AsyncDone(done) if done.src() == Some(self.pipeline.upcast_ref()) => {
                    self.prerolled = true;
                    self.pending_preroll = true;
                    self.last_query = None;
                }
                MessageView::ClockLost(_) => clock_lost = true,
                MessageView::Buffering(message) => {
                    let (mode, _, _, _) = message.buffering_stats();
                    self.info.buffering = if mode == gst::BufferingMode::Live {
                        100
                    } else {
                        message.percent().clamp(0, 100) as u32
                    };
                }
                _ => {}
            }
        }
        self.streams.poll(&mut self.info);
        if was_buffering != (self.info.buffering < 100) && trace_enabled() {
            eprintln!(
                "libretv buffering={} position_ms={}",
                self.info.buffering, self.info.position_ms,
            );
        }
        if self.info.flags & (FAILED | ENDED) == 0 {
            if clock_lost && self.requested_state == gst::State::Playing {
                let _ = self.set_state(gst::State::Paused);
            }
            self.apply_playback();
        }
        if self.info.flags & FAILED != 0
            || self.last_query.is_none_or(|last| last.elapsed() >= POLL_INFO_EVERY)
        {
            self.last_query = Some(Instant::now());
            self.update_input_size();
            let sink_stats = self.sink.property::<gst::Structure>("stats");
            self.info.video_frames_in = self.video_frames_in.load(Ordering::Relaxed);
            self.info.video_rendered = sink_stats.get::<u64>("rendered").unwrap_or_default();
            self.info.video_dropped = sink_stats.get::<u64>("dropped").unwrap_or_default();
            self.info.position_ms = self
                .pipeline
                .query_position::<gst::ClockTime>()
                .map_or(NO_TIME, |time| time.mseconds());
            self.info.duration_ms = self
                .pipeline
                .query_duration::<gst::ClockTime>()
                .map_or(NO_TIME, |time| time.mseconds());
            let mut seeking = gst::query::Seeking::new(gst::Format::Time);
            if self.pipeline.query(&mut seeking) && seeking.result().0 {
                self.info.flags |= SEEKABLE;
            } else {
                self.info.flags &= !SEEKABLE;
            }
        }
    }

    fn update_input_size(&mut self) {
        let (decoder_pad, coded_size) = self.decoders.lock().ok().map(|tracker| {
            let pad = tracker.video_output.as_ref().and_then(gst::glib::WeakRef::upgrade);
            (pad, tracker.coded_size)
        }).unwrap_or_default();
        let (width, height) = decoder_pad
            .and_then(|pad| pad.current_caps())
            .and_then(|caps| video_size(&caps))
            .or(coded_size)
            .unwrap_or_default();
        if (width, height) != (self.info.input_width, self.info.input_height) {
            self.info.input_width = width;
            self.info.input_height = height;
            if width != 0 && trace_enabled() {
                eprintln!("libretv decoded-input={width}x{height}");
            }
        }
    }

    fn try_deliver_dmabuf(
        &mut self,
        sample: &gst::Sample,
        caps: &gst::CapsRef,
        buffer: &gst::BufferRef,
        deliver: Deliver,
        context: *mut c_void,
    ) -> Option<bool> {
        let api = dmabuf_api()?;
        let structure = caps.structure(0)?;
        let width = u32::try_from(structure.get::<i32>("width").ok()?).ok()?;
        let height = u32::try_from(structure.get::<i32>("height").ok()?).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let format_str = structure.get::<&str>("format").ok()?;
        let (fourcc, modifier) = if format_str == "DMA_DRM" {
            parse_drm_format(structure.get::<&str>("drm-format").ok()?)?
        } else if format_str == "NV12" {
            (DRM_FORMAT_NV12, 0)
        } else {
            return None;
        };
        if fourcc != DRM_FORMAT_NV12 || modifier != 0 {
            return None;
        }
        let meta = buffer.meta::<gst_video::VideoMeta>()?;
        let num_planes = meta.n_planes();
        if num_planes != 2 {
            return None;
        }
        let mut fds = [-1i32; 3];
        let mut offsets = [0u32; 3];
        let mut strides = [0u32; 3];
        for plane in 0..num_planes as usize {
            let plane_offset = *meta.offset().get(plane)?;
            let stride = u32::try_from(*meta.stride().get(plane)?).ok()?;
            let span = nv12_plane_span(width, height, plane, stride)?;
            let end = plane_offset.checked_add(span)?;
            let (mem_range, skip) = buffer.find_memory(plane_offset..end)?;
            if mem_range.len() != 1 || mem_range.start >= buffer.n_memory() {
                return None;
            }
            let memory = buffer.peek_memory(mem_range.start);
            let mem_ptr = memory.as_ptr() as *mut c_void;
            if unsafe { (api.is_dmabuf_memory)(mem_ptr) } == 0 {
                return None;
            }
            let fd = unsafe { (api.dmabuf_memory_get_fd)(mem_ptr) };
            if fd < 0 {
                return None;
            }
            let final_offset = memory.offset().checked_add(skip)?;
            fds[plane] = fd;
            offsets[plane] = u32::try_from(final_offset).ok()?;
            strides[plane] = stride;
        }
        let par = structure
            .get::<gst::Fraction>("pixel-aspect-ratio")
            .unwrap_or_else(|_| gst::Fraction::new(1, 1));
        let aspect = (width as f32 * par.numer() as f32 / (height as f32 * par.denom() as f32))
            .clamp(0.2, 5.0);
        let fps = structure
            .get::<gst::Fraction>("framerate")
            .unwrap_or_else(|_| gst::Fraction::new(0, 1));
        let color_flags =
            color_flags_from_string(structure.get::<&str>("colorimetry").ok(), height);
        let pts = buffer.pts();
        let position = sample
            .segment()
            .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
            .and_then(|segment| segment.to_stream_time(pts));
        let owned_sample = Box::into_raw(Box::new(sample.clone())).cast::<c_void>();
        let frame = Frame {
            pixel_format: PIXEL_DMABUF,
            color_flags,
            width,
            height,
            aspect,
            pts_ns: pts.map_or(NO_TIME, |pts| pts.nseconds()),
            position_ms: position.map_or(NO_TIME, |time| time.mseconds()),
            period_ns: if fps.numer() > 0 && fps.denom() > 0 {
                gst::ClockTime::SECOND.nseconds() * fps.denom() as u64 / fps.numer() as u64
            } else {
                0
            },
            discontinuity: buffer.flags().contains(gst::BufferFlags::DISCONT),
            planes: [ptr::null(); 3],
            plane_lens: [0; 3],
            strides: [0; 3],
            dmabuf_fourcc: fourcc,
            dmabuf_modifier: modifier,
            dmabuf_num_planes: num_planes,
            dmabuf_fds: fds,
            dmabuf_offsets: offsets,
            dmabuf_strides: strides,
            sample_ref: owned_sample,
        };
        let accepted = unsafe { deliver(context, &frame) };
        if accepted {
            self.info.flags |= READY | RENDER_DMABUF;
            Some(true)
        } else {
            unsafe {
                drop(Box::from_raw(owned_sample.cast::<gst::Sample>()));
            }
            Some(false)
        }
    }

    fn frame(&mut self, deliver: Deliver, context: *mut c_void) -> Option<()> {
        let mut sample = self
            .sink
            .try_pull_sample(gst::ClockTime::ZERO)
            .or_else(|| {
                if self.pending_preroll {
                    self.sink.try_pull_preroll(gst::ClockTime::ZERO)
                } else {
                    None
                }
            })?;
        for _ in 0..4 {
            let Some(newer) = self.sink.try_pull_sample(gst::ClockTime::ZERO) else {
                break;
            };
            sample = newer;
        }
        let was_pending_preroll = self.pending_preroll;
        self.pending_preroll = false;
        let caps = sample.caps()?;
        let buffer = sample.buffer()?;
        if !displayable(buffer.flags()) {
            return None;
        }
        let buffer_pts_ns = buffer.pts().map(gst::ClockTime::nseconds);
        if !was_pending_preroll
            && !buffer.flags().contains(gst::BufferFlags::DISCONT)
            && buffer_pts_ns.is_some()
            && self.last_delivered_pts == buffer_pts_ns
        {
            return None;
        }

        if self.allow_dmabuf && !self.dmabuf_rejected && caps_has_dmabuf(caps) {
            if let Some(accepted) =
                self.try_deliver_dmabuf(&sample, caps, buffer, deliver, context)
            {
                if accepted {
                    self.last_delivered_pts = buffer_pts_ns;
                    return Some(());
                }
                self.dmabuf_rejected = true;
                self.last_delivered_pts = None;
                if trace_enabled() {
                    eprintln!("libretv dmabuf-import-rejected -> fallback cpu-map");
                }
            }
        }

        let structure = caps.structure(0)?;
        let video_info = if structure.get::<&str>("format").ok()? == "DMA_DRM" {
            if parse_drm_format(structure.get::<&str>("drm-format").ok()?)? != (DRM_FORMAT_NV12, 0) {
                return None;
            }
            let width = u32::try_from(structure.get::<i32>("width").ok()?).ok()?;
            let height = u32::try_from(structure.get::<i32>("height").ok()?).ok()?;
            let par = structure
                .get::<gst::Fraction>("pixel-aspect-ratio")
                .unwrap_or_else(|_| gst::Fraction::new(1, 1));
            let fps = structure
                .get::<gst::Fraction>("framerate")
                .unwrap_or_else(|_| gst::Fraction::new(0, 1));
            gst_video::VideoInfo::builder(gst_video::VideoFormat::Nv12, width, height)
                .fps(fps)
                .par(par)
                .build()
                .ok()?
        } else {
            gst_video::VideoInfo::from_caps(caps).ok()?
        };
        let pixel_format = match video_info.format() {
            gst_video::VideoFormat::Rgba => PIXEL_RGBA,
            gst_video::VideoFormat::Nv12 => PIXEL_NV12,
            gst_video::VideoFormat::I420 => PIXEL_I420,
            _ => return None,
        };
        let mapped =
            gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &video_info).ok()?;
        let width = video_info.width();
        let height = video_info.height();
        if width == 0 || height == 0 {
            return None;
        }
        let n_planes = match pixel_format {
            PIXEL_RGBA => 1usize,
            PIXEL_NV12 => 2usize,
            PIXEL_I420 => 3usize,
            _ => return None,
        };
        let mut planes = [ptr::null::<u8>(); 3];
        let mut plane_lens = [0usize; 3];
        let mut strides = [0usize; 3];
        for plane in 0..n_planes {
            let stride = usize::try_from(mapped.plane_stride()[plane]).ok()?;
            let data = mapped.plane_data(plane as u32).ok()?;
            if stride == 0 || data.is_empty() {
                return None;
            }
            planes[plane] = data.as_ptr();
            plane_lens[plane] = data.len();
            strides[plane] = stride;
        }
        let ratio = video_info.par();
        let aspect = (width as f32 * ratio.numer() as f32 / (height as f32 * ratio.denom() as f32))
            .clamp(0.2, 5.0);
        let color_flags =
            color_flags_from_string(structure.get::<&str>("colorimetry").ok(), height);
        self.info.flags |= READY;
        if pixel_format == PIXEL_NV12 || pixel_format == PIXEL_I420 {
            self.info.flags |= RENDER_YUV;
        }
        let fps = video_info.fps();
        let pts = buffer.pts();
        let position = sample
            .segment()
            .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
            .and_then(|segment| segment.to_stream_time(pts));
        let frame = Frame {
            pixel_format,
            color_flags,
            width,
            height,
            aspect,
            pts_ns: pts.map_or(NO_TIME, |pts| pts.nseconds()),
            position_ms: position.map_or(NO_TIME, |time| time.mseconds()),
            period_ns: if fps.numer() > 0 && fps.denom() > 0 {
                gst::ClockTime::SECOND.nseconds() * fps.denom() as u64 / fps.numer() as u64
            } else {
                0
            },
            discontinuity: buffer.flags().contains(gst::BufferFlags::DISCONT),
            planes,
            plane_lens,
            strides,
            dmabuf_fourcc: 0,
            dmabuf_modifier: DRM_FORMAT_MOD_INVALID,
            dmabuf_num_planes: 0,
            dmabuf_fds: [-1; 3],
            dmabuf_offsets: [0; 3],
            dmabuf_strides: [0; 3],
            sample_ref: ptr::null_mut(),
        };
        let _ = unsafe { deliver(context, &frame) };
        self.last_delivered_pts = buffer_pts_ns;
        Some(())
    }

    fn set_state(&mut self, state: gst::State) -> bool {
        if self.requested_state == state {
            return true;
        }
        if self.pipeline.set_state(state).is_err() {
            return false;
        }
        self.requested_state = state;
        true
    }

    fn apply_playback(&mut self) -> bool {
        let state = if self.wants_playback && self.prerolled && self.info.buffering == 100 {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        self.set_state(state)
    }

    fn control(&mut self, command: u32, position: u64) -> bool {
        match command {
            SELECT_AUDIO | SELECT_TEXT => self.streams.select(&self.pipeline, &mut self.info, command, position as usize),
            TEXT_DELAY => {
                self.streams.delay(position as i64);
                true
            }
            SPEED if matches!(position, 75 | 100 | 125 | 150 | 200) => {
                let Some(at) = self.pipeline.query_position::<gst::ClockTime>() else { return false };
                let rate = position as f64 / 100.0;
                let ok = self.seek_to(rate, at, gst::SeekFlags::ACCURATE);
                if ok { self.speed = rate; }
                ok
            }
            VOLUME => {
                self.pipeline.set_property("volume", position.min(1000) as f64 / 1000.0);
                true
            }
            PAUSE | PLAY => {
                self.wants_playback = command == PLAY;
                self.last_delivered_pts = None;
                self.apply_playback()
            }
            SEEK | SEEK_EXACT if self.info.flags & SEEKABLE != 0 => {
                let flags = if command == SEEK_EXACT {
                    gst::SeekFlags::ACCURATE
                } else {
                    gst::SeekFlags::KEY_UNIT
                };
                self.seek_to(self.speed, gst::ClockTime::from_mseconds(position), flags)
            }
            _ => false,
        }
    }

    fn seek_to(&mut self, rate: f64, at: gst::ClockTime, flags: gst::SeekFlags) -> bool {
        if self.cloud && !self.set_state(gst::State::Paused) {
            return false;
        }
        if self.pipeline.seek(rate, gst::SeekFlags::FLUSH | flags, gst::SeekType::Set, at,
            gst::SeekType::None, gst::ClockTime::NONE).is_err() {
            self.apply_playback();
            return false;
        }
        if self.cloud {
            self.prerolled = self.pipeline.current_state() == gst::State::Paused
                && self.pipeline.pending_state() == gst::State::VoidPending;
        }
        self.info.flags &= !ENDED;
        self.info.buffering = 100;
        self.info.caption.fill(0);
        self.pending_preroll = false;
        self.last_query = None;
        self.last_delivered_pts = None;
        true
    }

    fn decoder_summary(&self) -> String {
        self.decoders
            .lock()
            .map(|tracker| tracker.summary())
            .unwrap_or_default()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _guard = media_op_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn message(output: *mut c_char, capacity: usize, value: &str) {
    if capacity == 0 || output.is_null() {
        return;
    }
    let mut size = value.len().min(capacity - 1);
    while size > 0 && !value.is_char_boundary(size) {
        size -= 1;
    }
    unsafe {
        ptr::copy_nonoverlapping(value.as_ptr(), output.cast::<u8>(), size);
        *output.add(size) = 0;
    }
}

#[no_mangle]
extern "C" fn libretv_media_version() -> u32 {
    ABI
}

const _: Inspect = libretv_media_inspect;

#[no_mangle]
unsafe extern "C" fn libretv_media_inspect(uri: *const c_char, output: *mut c_char, capacity: usize, pixels: *mut u8) -> u64 {
    let Ok(uri) = CStr::from_ptr(uri).to_str() else { return NO_TIME };
    if !uri.starts_with("file:///") || gst::init().is_err() { return NO_TIME; }
    let Ok(player) = gst::ElementFactory::make("playbin3").property("uri", uri).build() else { return NO_TIME };
    let caps = gst::Caps::builder("video/x-raw")
        .field("width", PREVIEW_WIDTH as i32)
        .field("height", PREVIEW_HEIGHT as i32)
        .field("format", "RGB").build();
    let sink = gst_app::AppSink::builder().max_buffers(1).sync(false).caps(&caps).build();
    player.set_property("video-sink", &sink);
    player.set_property_from_str("flags", "video");
    let result = (|| {
        player.set_state(gst::State::Paused).ok()?;
        player.state(gst::ClockTime::from_seconds(4)).0.ok()?;
        let mut sample = sink.try_pull_preroll(gst::ClockTime::from_mseconds(200))?;
        let duration = player.query_duration::<gst::ClockTime>().map_or(0, |time| time.mseconds());
        if !pixels.is_null() {
            if duration > 4000 && player.seek_simple(gst::SeekFlags::KEY_UNIT | gst::SeekFlags::FLUSH,
                gst::ClockTime::from_mseconds((duration / 5).min(60_000))).is_ok() {
                if let Some(later) = sink.try_pull_preroll(gst::ClockTime::from_seconds(2)) { sample = later; }
            }
            let buffer = sample.buffer()?.map_readable().ok()?;
            if buffer.len() < PREVIEW_BYTES { return None; }
            ptr::copy_nonoverlapping(buffer.as_ptr(), pixels, PREVIEW_BYTES);
        }
        let mut video = String::new();
        let mut tracks = Vec::new();
        if let Some(bus) = player.bus() {
            while let Some(event) = bus.pop() {
                if let gst::MessageView::StreamCollection(collection) = event.view() {
                    tracks.clear();
                    for stream in collection.stream_collection().iter() {
                        let Some(caps) = stream.caps() else { continue };
                        let Some(format) = caps.structure(0) else { continue };
                        let codec = format.name().as_str().split('/').next_back().unwrap_or("").trim_start_matches("x-");
                        if stream.stream_type().contains(gst::StreamType::VIDEO) {
                            let width = format.get::<i32>("width").unwrap_or_default();
                            let height = format.get::<i32>("height").unwrap_or_default();
                            video = format!("{width}×{height} · {}", codec.to_ascii_uppercase());
                        }
                        if stream.stream_type().contains(gst::StreamType::AUDIO) {
                            let language = stream.tags().and_then(|tags| tags.get::<gst::tags::LanguageCode>()
                                .map(|value| value.get().to_string())).unwrap_or_default();
                            let codec = if format.get::<i32>("mpegversion").ok() == Some(4) { "AAC" } else { codec };
                            tracks.push(format!("{} {language}", codec.to_ascii_uppercase()));
                        }
                    }
                }
            }
        }
        message(output, capacity, &format!("{video}\n{}", tracks.join(" / ")));
        Some(duration)
    })();
    let _ = player.set_state(gst::State::Null);
    result.unwrap_or(NO_TIME)
}

#[no_mangle]
unsafe extern "C" fn libretv_media_open(
    uri: *const c_char,
    open_flags: u32,
    error: *mut c_char,
    capacity: usize,
) -> *mut c_void {
    let result = CStr::from_ptr(uri)
        .to_str()
        .map_err(|_| "gst-uri|invalid utf-8 uri".to_owned())
        .and_then(|uri| Player::open(uri, open_flags));
    match result {
        Ok(player) => Box::into_raw(Box::new(player)).cast(),
        Err(value) => {
            message(error, capacity, &value);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
unsafe extern "C" fn libretv_media_poll(
    handle: *mut c_void,
    info: *mut Info,
    error: *mut c_char,
    capacity: usize,
) {
    let player = &mut *handle.cast::<Player>();
    player.poll();
    info.write(player.info);
    if let Some(failure) = player.failure.as_deref() {
        message(error, capacity, failure);
    }
}

#[no_mangle]
unsafe extern "C" fn libretv_media_next(
    handle: *mut c_void,
    deliver: Deliver,
    context: *mut c_void,
) -> bool {
    (&mut *handle.cast::<Player>())
        .frame(deliver, context)
        .is_some()
}

#[no_mangle]
unsafe extern "C" fn libretv_media_control(handle: *mut c_void, command: u32, value: u64) -> bool {
    (&mut *handle.cast::<Player>()).control(command, value)
}

#[no_mangle]
unsafe extern "C" fn libretv_media_close(handle: *mut c_void) {
    drop(Box::from_raw(handle.cast::<Player>()));
}

#[no_mangle]
unsafe extern "C" fn libretv_media_release_sample(sample_ref: *mut c_void) {
    if !sample_ref.is_null() {
        drop(Box::from_raw(sample_ref.cast::<gst::Sample>()));
    }
}

#[no_mangle]
unsafe extern "C" fn libretv_media_decoder(
    handle: *mut c_void,
    output: *mut c_char,
    capacity: usize,
) {
    let summary = (&*handle.cast::<Player>()).decoder_summary();
    message(output, capacity, &summary);
}

#[no_mangle]
extern "C" fn libretv_media_probe(output: *mut c_char, capacity: usize) -> bool {
    if gst::init().is_err() {
        message(output, capacity, "gst-init");
        return false;
    }
    let names = [
        "playbin3",
        "appsink",
        "souphttpsrc",
        "hlsdemux2",
        HANDHELD_H264_DECODER,
        "openh264dec",
        "avdec_h264",
        "avdec_aac",
        "faad",
        "alsasink",
    ];
    let found: Vec<_> = names
        .iter()
        .map(|name| gst::ElementFactory::find(name).is_some())
        .collect();
    let mut result = gst::version_string().to_string();
    for (name, present) in names.iter().zip(&found) {
        result.push_str(&format!("\n{name}={}", if *present { "yes" } else { "no" }));
    }
    result.push_str(&format!(
        "\ndmabuf_allocator={}",
        if dmabuf_api().is_some() { "yes" } else { "no" }
    ));
    message(output, capacity, &result);
    found[..4].iter().all(|found| *found)
        && found[4..7].iter().any(|found| *found)
        && found[7..9].iter().any(|found| *found)
        && (std::env::var_os("GIZLET_APP_DIR").is_none() || found[9])
}

const _: Version = libretv_media_version;
const _: Open = libretv_media_open;
const _: Poll = libretv_media_poll;
const _: Next = libretv_media_next;
const _: Control = libretv_media_control;
const _: Close = libretv_media_close;
const _: ReleaseSample = libretv_media_release_sample;
const _: Probe = libretv_media_probe;
const _: Decoder = libretv_media_decoder;

#[cfg(test)]
mod tests {
    use super::{
        build_video_sink, classify_gst_error, color_flags_from_string,
        configure_presentation_clock, extract_debug_hint, is_hw_video_decoder, parse_drm_format,
        resolve_decode_mode, target_hw_decoder_rank, video_appsink, DecodeMode, DecoderTracker,
        GstErrorKind, Info, Player, ALLOCATION_MIN_BUFFERS, APPSINK_MAX_BUFFERS, COLOR_BT709,
        COLOR_FULL_RANGE, DRM_FORMAT_NV12, HANDHELD_H264_DECODER, OPEN_SMOOTH_VOD,
        OPEN_SOFTWARE_DECODE, PAUSE, PLAY, VIDEO_MAX_LATENESS_NS,
    };
    use gst::prelude::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn classifies_alsa_and_playsink_audio_failures_as_gst_audio() {
        assert_eq!(
            classify_gst_error(
                GstErrorKind::AudioResource,
                "alsasink0",
                "Could not open audio device for playback."
            ),
            "gst-audio"
        );
        assert_eq!(
            classify_gst_error(
                GstErrorKind::Other,
                "alsasink0",
                "Could not open audio device for playback."
            ),
            "gst-audio"
        );
        assert_eq!(
            classify_gst_error(
                GstErrorKind::Other,
                "playsink",
                "Configured audiosink alsasink0 is not working."
            ),
            "gst-audio"
        );
        assert_eq!(
            classify_gst_error(GstErrorKind::NotFound, "souphttpsrc0", "Not Found"),
            "network"
        );
        assert_eq!(
            classify_gst_error(GstErrorKind::NotFound, "alsasink0", "Device not found"),
            "gst-audio"
        );
        assert_eq!(
            classify_gst_error(GstErrorKind::CodecNotFound, "decodebin3-0", "No decoder"),
            "codec"
        );
        assert_eq!(
            classify_gst_error(
                GstErrorKind::AudioResource,
                "v4l2slh264dec0",
                "Device or resource busy"
            ),
            "gst-stream"
        );
    }

    #[test]
    fn tracks_hw_video_decoders_and_strips_url_queries_from_debug_hint() {
        assert!(is_hw_video_decoder("v4l2slh264dec"));
        assert!(is_hw_video_decoder("v4l2h264dec"));
        assert!(!is_hw_video_decoder("avdec_h264"));
        assert!(!is_hw_video_decoder("avdec_h265"));

        let mut tracker = DecoderTracker::default();
        tracker.record("v4l2slh264dec", "Codec/Decoder/Video/Hardware");
        tracker.record("avdec_aac", "Codec/Decoder/Audio");
        assert!(tracker.used_hw_video);
        assert_eq!(tracker.summary(), "v4l2slh264dec+avdec_aac");

        let debug = "../ext/alsa/gstalsasink.c(864): gst_alsasink_open (): /GstPlayBin3:playbin3-0:\nPlayback open error on device 'default': Device or resource busy";
        assert_eq!(
            extract_debug_hint(debug, "Could not open audio device for playback.").as_deref(),
            Some("Playback open error on device 'default': Device or resource busy")
        );
        let url_debug = "../ext/soup/gstsouphttpsrc.c(2098): gst_soup_http_src_do_request (): /GstPlayBin3:playbin3-0:\nForbidden, URL: https://d.pcs.baidu.com/file/abc?sign=SECRET&bduss=TOPSECRET, Redirect to: (NULL)";
        let hint = extract_debug_hint(url_debug, "Forbidden").expect("hint extracted");
        assert!(!hint.contains("SECRET"));
        assert!(hint.contains("https://d.pcs.baidu.com/file/abc?..."));
    }

    #[test]
    fn suppresses_bad_frames_but_keeps_seek_and_keyframe_output() {
        use gst::BufferFlags;
        assert!(!super::displayable(BufferFlags::CORRUPTED | BufferFlags::DISCONT));
        assert!(!super::displayable(BufferFlags::DECODE_ONLY));
        assert!(super::displayable(BufferFlags::DISCONT));
        assert!(super::displayable(BufferFlags::empty()));
    }

    #[test]
    fn verifies_both_nv12_planes_with_padded_rows() {
        use super::nv12_plane_span;
        assert_eq!(nv12_plane_span(1920, 1080, 0, 1920), Some(1920 * 1080));
        assert_eq!(nv12_plane_span(854, 480, 1, 864), Some(239 * 864 + 854));
        assert_eq!(nv12_plane_span(853, 479, 1, 853), None);
        assert_eq!(nv12_plane_span(1920, 1080, 0, 1280), None);
        assert_eq!(nv12_plane_span(854, 0, 1, 864), None);
    }

    #[test]
    fn parses_drm_formats_and_colorimetry_flags() {
        assert_eq!(parse_drm_format("NV12"), Some((DRM_FORMAT_NV12, 0)));
        assert_eq!(
            parse_drm_format("NV12:0x0000000000000000"),
            Some((DRM_FORMAT_NV12, 0))
        );
        assert_eq!(
            parse_drm_format("NV12:0x0800000000000001"),
            Some((DRM_FORMAT_NV12, 0x0800_0000_0000_0001))
        );
        assert_eq!(parse_drm_format("BAD"), None);

        assert_eq!(color_flags_from_string(Some("bt709"), 480), COLOR_BT709);
        assert_eq!(color_flags_from_string(Some("bt601"), 1080), 0);
        assert_eq!(
            color_flags_from_string(Some("1:3:5:1"), 720),
            COLOR_BT709 | COLOR_FULL_RANGE
        );
        assert_eq!(
            color_flags_from_string(Some("1:5:5:1"), 480),
            COLOR_FULL_RANGE
        );
        assert_eq!(color_flags_from_string(None, 1080), COLOR_BT709);
        assert_eq!(color_flags_from_string(None, 480), 0);
    }

    #[test]
    fn allows_the_handheld_h264_decoder_for_cloud_and_vod_and_honors_overrides() {
        assert_eq!(
            resolve_decode_mode(0, false, false, true),
            DecodeMode::AllowHandheldH264
        );
        assert_eq!(
            resolve_decode_mode(OPEN_SMOOTH_VOD, false, false, false),
            DecodeMode::PreferSoftware
        );
        assert_eq!(
            resolve_decode_mode(OPEN_SMOOTH_VOD, false, false, true),
            DecodeMode::AllowHandheldH264
        );
        assert_eq!(
            resolve_decode_mode(0, false, true, true),
            DecodeMode::AllowHardware
        );
        assert_eq!(
            resolve_decode_mode(OPEN_SOFTWARE_DECODE | OPEN_SMOOTH_VOD, false, true, true),
            DecodeMode::SoftwareOnly
        );
        assert_eq!(
            resolve_decode_mode(0, true, true, true),
            DecodeMode::SoftwareOnly
        );

        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::PreferSoftware,
                HANDHELD_H264_DECODER,
                gst::Rank::PRIMARY,
            ),
            gst::Rank::MARGINAL
        );
        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::AllowHandheldH264,
                HANDHELD_H264_DECODER,
                gst::Rank::NONE,
            ),
            gst::Rank::NONE
        );
        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::AllowHandheldH264,
                HANDHELD_H264_DECODER,
                gst::Rank::PRIMARY,
            ),
            gst::Rank::PRIMARY
        );
        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::AllowHandheldH264,
                "v4l2slvp8dec",
                gst::Rank::PRIMARY,
            ),
            gst::Rank::MARGINAL
        );
        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::SoftwareOnly,
                HANDHELD_H264_DECODER,
                gst::Rank::PRIMARY,
            ),
            gst::Rank::NONE
        );
        assert_eq!(
            target_hw_decoder_rank(
                DecodeMode::AllowHardware,
                "v4l2slvp8dec",
                gst::Rank::PRIMARY,
            ),
            gst::Rank::PRIMARY
        );
    }

    #[test]
    fn playback_waits_for_buffering_and_honors_user_pause() {
        gst::init().expect("gst init");
        let pipeline = gst::Pipeline::new();
        pipeline.set_state(gst::State::Paused).unwrap();
        let mut player = Player {
            bus: pipeline.bus().unwrap(),
            pipeline,
            sink: gst_app::AppSink::builder().build(),
            video_frames_in: Arc::new(AtomicU64::new(0)),
            used_hw_video: Arc::new(AtomicBool::new(false)),
            decoders: Arc::new(Mutex::new(DecoderTracker::default())),
            streams: Default::default(),
            speed: 1.0,
            info: Info {
                buffering: 100,
                ..Info::default()
            },
            failure: None,
            pending_preroll: true,
            prerolled: false,
            wants_playback: true,
            cloud: false,
            requested_state: gst::State::Paused,
            last_query: None,
            last_delivered_pts: None,
            allow_dmabuf: false,
            dmabuf_rejected: false,
        };
        let post_buffering = |player: &Player, percent| {
            player
                .bus
                .post(gst::message::Buffering::new(percent))
                .unwrap();
        };
        player
            .bus
            .post(
                gst::message::AsyncDone::builder()
                    .src(&player.pipeline)
                    .build(),
            )
            .unwrap();
        post_buffering(&player, 25);
        player.poll();
        assert_eq!(player.info.buffering, 25);
        assert_eq!(player.requested_state, gst::State::Paused);

        post_buffering(&player, 100);
        player.poll();
        assert_eq!(player.requested_state, gst::State::Playing);

        post_buffering(&player, 10);
        player.poll();
        assert_eq!(player.requested_state, gst::State::Paused);
        assert!(player.control(PAUSE, 0));
        post_buffering(&player, 100);
        player.poll();
        assert_eq!(player.requested_state, gst::State::Paused);
        assert!(player.control(PLAY, 0));
        assert_eq!(player.requested_state, gst::State::Playing);
    }

    #[test]
    fn builds_gpu_yuv_video_sink_without_videoscale_and_advertises_videometa_allocation() {
        gst::init().expect("gst init");
        let sink = video_appsink(true, true);
        let video_sink = build_video_sink(&sink, true, true);
        assert!(video_sink.static_pad("sink").is_some());
        assert!(sink.property::<bool>("qos"));
        assert_eq!(sink.property::<i64>("max-lateness"), VIDEO_MAX_LATENESS_NS);
        assert_eq!(sink.max_buffers(), APPSINK_MAX_BUFFERS);
        assert!(sink.is_drop());

        let bin = video_sink.clone().downcast::<gst::Bin>().expect("video sink bin");
        let queue = bin.by_name("palmreel-render-queue").expect("render queue");
        assert_eq!(queue.property::<u32>("max-size-buffers"), 2);
        let source = queue.static_pad("sink").and_then(|pad| pad.peer()).unwrap();
        let target = queue.static_pad("src").and_then(|pad| pad.peer()).unwrap();
        assert_eq!(
            source.parent_element().unwrap().factory().unwrap().name(),
            "videoconvert"
        );
        assert_eq!(target.parent_element().unwrap(), sink.clone().upcast::<gst::Element>());

        // Verify ALLOCATION query advertises VideoMeta + min_buffers for V4L2 DMABuf.
        let sink_pad = sink.static_pad("sink").unwrap();
        let dmabuf_caps = gst::Caps::builder_full()
            .structure_with_features(
                gst::Structure::builder("video/x-raw")
                    .field("format", "DMA_DRM")
                    .field("drm-format", "NV12")
                    .field("width", 1920i32)
                    .field("height", 1080i32)
                    .build(),
                gst::CapsFeatures::new(["memory:DMABuf"]),
            )
            .build();
        let mut query = gst::query::Allocation::new(Some(&dmabuf_caps), true);
        assert!(sink_pad.query(&mut query));
        assert!(query.find_allocation_meta::<gst_video::VideoMeta>().is_some());
        let pools = query.allocation_pools();
        assert!(!pools.is_empty());
        assert!(pools[0].2 >= ALLOCATION_MIN_BUFFERS);

        // Also verify DMA_DRM caps + ALLOCATION query propagate through the FULL bin
        // (videoconvert -> queue -> appsink) when videoconvert enters passthrough mode.
        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("appsrc").build().unwrap();
        let full_caps = gst::Caps::builder_full()
            .structure_with_features(
                gst::Structure::builder("video/x-raw")
                    .field("format", "DMA_DRM")
                    .field("drm-format", "NV12")
                    .field("width", 1920i32)
                    .field("height", 1080i32)
                    .field("framerate", gst::Fraction::new(30, 1))
                    .build(),
                gst::CapsFeatures::new(["memory:DMABuf"]),
            )
            .build();
        src.set_property("caps", &full_caps);
        sink.set_property("sync", false);
        pipeline.add_many([&src, &video_sink]).unwrap();
        src.link(&video_sink).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let appsrc = src.clone().downcast::<gst_app::AppSrc>().unwrap();
        appsrc.push_buffer(gst::Buffer::with_size(16).unwrap()).unwrap();
        let sample = sink
            .try_pull_sample(gst::ClockTime::from_seconds(2))
            .expect("DMA_DRM sample passed through videoconvert -> queue -> appsink");
        assert!(super::caps_has_dmabuf(sample.caps().unwrap()));
        let mut bin_alloc = gst::query::Allocation::new(Some(&full_caps), true);
        let ok = src.static_pad("src").unwrap().peer_query(&mut bin_alloc);
        assert!(ok, "DMA_DRM ALLOCATION query through bin must succeed");
        assert!(
            bin_alloc.find_allocation_meta::<gst_video::VideoMeta>().is_some(),
            "DMA_DRM ALLOCATION query through bin must carry VideoMeta"
        );
        let bin_pools = bin_alloc.allocation_pools();
        assert!(
            !bin_pools.is_empty() && bin_pools[0].2 >= ALLOCATION_MIN_BUFFERS,
            "DMA_DRM ALLOCATION query through bin must request >= {ALLOCATION_MIN_BUFFERS} buffers: {bin_pools:?}"
        );
        pipeline.set_state(gst::State::Null).unwrap();
    }

    #[test]
    fn gpu_yuv_sink_passes_through_1080p_nv12_and_converts_exotic_formats() {
        gst::init().expect("gst init");
        // 1. 1920x1080 NV12 stays native NV12 at full resolution (no CPU scale, no RGBA).
        for (src_caps, expected_fmt, expected_w, expected_h) in [
            (
                "video/x-raw,format=NV12,width=1920,height=1080,framerate=25/1",
                "NV12",
                1920i32,
                1080i32,
            ),
            (
                "video/x-raw,format=I420,width=1280,height=720,framerate=25/1",
                "I420",
                1280i32,
                720i32,
            ),
            // Exotic format (YUY2) converts cleanly without failing negotiation.
            (
                "video/x-raw,format=YUY2,width=640,height=360,framerate=25/1",
                "ANY_SUPPORTED",
                640i32,
                360i32,
            ),
        ] {
            let pipeline = gst::parse::launch(&format!(
                "videotestsrc num-buffers=3 ! {src_caps} ! identity name=out"
            ))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
            let sink = video_appsink(true, false);
            sink.set_property("sync", false);
            let video_sink = build_video_sink(&sink, true, true);
            pipeline.add(&video_sink).unwrap();
            let out = pipeline.by_name("out").unwrap();
            out.link(&video_sink).unwrap();
            let saw_videometa = Arc::new(AtomicU64::new(0));
            let saw_cb = Arc::clone(&saw_videometa);
            out.static_pad("src").unwrap().add_probe(
                gst::PadProbeType::QUERY_DOWNSTREAM | gst::PadProbeType::PUSH,
                move |_, _| gst::PadProbeReturn::Ok,
            );
            pipeline.set_state(gst::State::Playing).unwrap();
            let sample = sink.pull_sample().expect("sample received");
            let negotiated = sample.caps().unwrap().structure(0).unwrap();
            let got_fmt = negotiated.get::<&str>("format").unwrap();
            if expected_fmt == "ANY_SUPPORTED" {
                assert!(matches!(got_fmt, "NV12" | "I420" | "RGBA"), "got {got_fmt}");
            } else {
                assert_eq!(got_fmt, expected_fmt);
            }
            assert_eq!(negotiated.get::<i32>("width").unwrap(), expected_w);
            assert_eq!(negotiated.get::<i32>("height").unwrap(), expected_h);
            // Verify ALLOCATION query through the full bin (videoconvert -> queue -> appsink)
            // propagates VideoMeta and min_buffers >= ALLOCATION_MIN_BUFFERS to upstream.
            if expected_fmt == "NV12" && expected_w == 1920 {
                let caps_owned = sample.caps_owned();
                let mut alloc = gst::query::Allocation::new(caps_owned.as_ref(), true);
                let ok = video_sink.static_pad("sink").unwrap().query(&mut alloc);
                assert!(ok, "bin allocation query should succeed");
                assert!(
                    alloc.find_allocation_meta::<gst_video::VideoMeta>().is_some(),
                    "bin allocation query must propagate VideoMeta"
                );
                let pools = alloc.allocation_pools();
                assert!(
                    !pools.is_empty() && pools[0].2 >= ALLOCATION_MIN_BUFFERS,
                    "bin allocation query must request >= {ALLOCATION_MIN_BUFFERS} buffers: {pools:?}"
                );
                saw_cb.store(1, Ordering::Relaxed);
            }
            pipeline.set_state(gst::State::Null).unwrap();
            if expected_fmt == "NV12" && expected_w == 1920 {
                assert_eq!(saw_videometa.load(Ordering::Relaxed), 1);
            }
        }
    }

    #[test]
    fn handheld_clock_absorbs_video_processing_lag_without_desync() {
        gst::init().expect("gst init");
        let observed_pts = gst::ClockTime::from_mseconds(720);
        let delay = gst::ClockTime::from_mseconds(100);
        let pipeline = gst::parse::launch(
            "videotestsrc num-buffers=30 ! video/x-raw,format=NV12,width=960,height=540,framerate=25/1 ! identity name=lag \
             audiotestsrc num-buffers=60 samplesperbuffer=960 ! audio/x-raw,rate=48000 ! fakesink name=audio sync=true signal-handoffs=true",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = video_appsink(true, false);
        let video_sink = build_video_sink(&sink, true, true);
        let lag = pipeline.by_name("lag").unwrap();
        pipeline.add(&video_sink).unwrap();
        lag.link(&video_sink).unwrap();
        lag.static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                if let Some(pts) = info.buffer().and_then(|buffer| buffer.pts()) {
                    if pts != gst::ClockTime::ZERO {
                        if let Some(element) = pad.parent_element() {
                            if let (Some(clock), Some(base)) = (element.clock(), element.base_time()) {
                                let _ = clock.new_single_shot_id(base + pts + delay).wait();
                            }
                        }
                    }
                }
                gst::PadProbeReturn::Ok
            });
        let audio_at = Arc::new(Mutex::new(None));
        let video_at = Arc::new(Mutex::new(None));
        let audio_at_cb = Arc::clone(&audio_at);
        pipeline
            .by_name("audio")
            .unwrap()
            .connect("handoff", false, move |values| {
                if values[1].get::<gst::Buffer>().unwrap().pts() == Some(observed_pts) {
                    *audio_at_cb.lock().unwrap() = Some(Instant::now());
                }
                None
            });
        let video_at_cb = Arc::clone(&video_at);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if sample.buffer().unwrap().pts() == Some(observed_pts) {
                        *video_at_cb.lock().unwrap() = Some(Instant::now());
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        configure_presentation_clock(&pipeline, true);
        pipeline.set_state(gst::State::Playing).unwrap();
        let terminal = pipeline.bus().unwrap().timed_pop_filtered(
            gst::ClockTime::from_seconds(8),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        let stats = sink.property::<gst::Structure>("stats");
        pipeline.set_state(gst::State::Null).unwrap();

        assert_eq!(terminal.unwrap().type_(), gst::MessageType::Eos);
        assert!(stats.get::<u64>("rendered").unwrap() >= 28, "{stats}");
        let audio_at = audio_at.lock().unwrap().expect("expected audio sample");
        let video_at = video_at.lock().unwrap().expect("expected video sample");
        let skew = audio_at.max(video_at).duration_since(audio_at.min(video_at));
        assert!(skew < Duration::from_millis(40), "audio/video skew: {skew:?}");
    }

    #[test]
    #[ignore]
    fn perf_bench_media_per_frame() {
        let hw_flag = AtomicBool::new(false);
        let inputs = [Some("bt709"), Some("bt601-full"), Some("1:3:1:1"), Some("BT709"), None];
        let t0 = Instant::now();
        let mut acc = 0u64;
        for i in 0..500_000usize {
            let flags = color_flags_from_string(inputs[i % inputs.len()], 1080);
            let hw = hw_flag.load(Ordering::Acquire) as u32;
            acc = acc.wrapping_add(u64::from(flags | hw));
        }
        let elapsed = t0.elapsed();
        std::hint::black_box(acc);
        eprintln!(
            "BENCH media_per_frame_500k: {:?} ({:.1} ns/frame)",
            elapsed,
            elapsed.as_nanos() as f64 / 500_000.0
        );
    }
}
