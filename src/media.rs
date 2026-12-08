mod media_abi;

use gst::prelude::*;
use gst_video::VideoFrameExt;
use media_abi::*;
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const POLL_INFO_EVERY: Duration = Duration::from_millis(200);
const VIDEO_MAX_WIDTH: i32 = 640;
const VIDEO_MAX_HEIGHT: i32 = 480;
const VIDEO_MAX_LATENESS_NS: i64 = 30 * 1_000_000;
const VOD_RENDER_QUEUE_FRAMES: u32 = 2;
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
const HANDHELD_H264_DECODER: &str = "v4l2slh264dec";

fn configure_hls(element: &gst::Element, smooth_vod: bool) {
    let (start, max, high, limit) = if smooth_vod {
        (
            VOD_START_BITRATE,
            VOD_MAX_BITRATE,
            VOD_HLS_READ_AHEAD_SECS,
            VOD_HLS_BUFFER_LIMIT_SECS,
        )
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
    } else if gizlet_os && open_flags & OPEN_SMOOTH_VOD != 0 {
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

fn build_video_sink(sink: &gst_app::AppSink, smooth_vod: bool) -> gst::Element {
    let sink_element: gst::Element = sink.clone().upcast();
    let (Ok(scale), Ok(convert)) = (
        gst::ElementFactory::make("videoscale").build(),
        gst::ElementFactory::make("videoconvert").build(),
    ) else {
        return sink_element;
    };
    if scale.has_property("n-threads", None) {
        scale.set_property("n-threads", 2u32);
    }
    if scale.has_property("method", None) {
        scale.set_property_from_str("method", "bilinear");
    }
    if scale.has_property("qos", None) {
        scale.set_property("qos", true);
    }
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
    let render_queue = smooth_vod
        .then(|| {
            gst::ElementFactory::make("queue")
                .name("palmreel-render-queue")
                .property("max-size-buffers", VOD_RENDER_QUEUE_FRAMES)
                .property("max-size-bytes", 0u32)
                .property("max-size-time", 0u64)
                .build()
                .ok()
        })
        .flatten();
    let elements = || {
        [&scale, &convert]
            .into_iter()
            .chain(render_queue.iter())
            .chain(std::iter::once(&sink_element))
    };
    let bin = gst::Bin::with_name("libretv-video-sink");
    if bin.add_many(elements()).is_err() || gst::Element::link_many(elements()).is_err() {
        let _ = bin.remove(&sink_element);
        return sink_element;
    }
    let Some(target_pad) = scale.static_pad("sink") else {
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

#[derive(Default)]
struct DecoderTracker {
    video_decoders: Vec<String>,
    audio_decoders: Vec<String>,
    used_hw_video: bool,
    video_output: Option<gst::glib::WeakRef<gst::Pad>>,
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
    pipeline: gst::Element,
    bus: gst::Bus,
    sink: gst_app::AppSink,
    decoders: Arc<Mutex<DecoderTracker>>,
    info: Info,
    failure: Option<String>,
    pending_preroll: bool,
    prerolled: bool,
    wants_playback: bool,
    requested_state: gst::State,
    last_query: Option<Instant>,
}

impl Player {
    fn open(uri: &str, open_flags: u32) -> Result<Self, String> {
        let _guard = media_op_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gst::init().map_err(|err| format!("gst-init|{err}"))?;
        let decode_mode = resolve_decode_mode(
            open_flags,
            env_flag_enabled("LIBRETV_SOFTWARE_DECODE"),
            env_flag_enabled("LIBRETV_HW_DECODE"),
            cfg!(feature = "gizlet-os"),
        );
        let smooth_vod = open_flags & OPEN_SMOOTH_VOD != 0;
        apply_decode_mode(decode_mode);
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", gst::IntRange::new(1, VIDEO_MAX_WIDTH))
            .field("height", gst::IntRange::new(1, VIDEO_MAX_HEIGHT))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        let sink = gst_app::AppSink::builder()
            .caps(&caps)
            .max_buffers(1)
            .drop(true)
            .wait_on_eos(false)
            .enable_last_sample(false)
            .sync(true)
            .build();
        sink.set_property("qos", true);
        sink.set_property("max-lateness", VIDEO_MAX_LATENESS_NS);
        let video_sink = build_video_sink(&sink, smooth_vod);
        let pipeline = gst::ElementFactory::make("playbin3")
            .build()
            .map_err(|err| format!("gst-playbin|{err}"))?;
        pipeline.set_property("uri", uri);
        pipeline.set_property("video-sink", &video_sink);
        pipeline.set_property_from_str("flags", "soft-volume+audio+video+buffering");
        if smooth_vod {
            pipeline.set_property(
                "buffer-duration",
                (VOD_HTTP_BUFFER_SECS * gst::ClockTime::SECOND.nseconds()) as i64,
            );
            pipeline.set_property("buffer-size", VOD_HTTP_BUFFER_BYTES);
        }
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
        pipeline.connect("element-setup", false, move |parameters| {
            if let Ok(element) = parameters[1].get::<gst::Element>() {
                if let Some(factory) = element.factory() {
                    let factory_name = factory.name();
                    match factory_name.as_str() {
                        "hlsdemux2" => configure_hls(&element, smooth_vod),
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
                            if let Ok(mut tracker) = decoders_cb.lock() {
                                tracker.record(factory_name.as_str(), klass);
                                if klass.contains("Video") {
                                    tracker.video_output =
                                        element.static_pad("src").map(|pad| pad.downgrade());
                                }
                            }
                            if std::env::var_os("LIBRETV_TRACE").is_some() {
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
            pipeline,
            bus,
            sink,
            decoders,
            info: Info {
                buffering: 100,
                ..Info::default()
            },
            failure: None,
            pending_preroll: true,
            prerolled: false,
            wants_playback: true,
            requested_state: gst::State::Paused,
            last_query: None,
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
        if let Ok(tracker) = self.decoders.lock() {
            if tracker.used_hw_video {
                self.info.flags |= HW_DECODER;
            }
        }
        for _ in 0..256 {
            let Some(message) = self.bus.pop() else { break };
            use gst::MessageView;
            match message.view() {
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
        if was_buffering != (self.info.buffering < 100) && env_flag_enabled("LIBRETV_TRACE") {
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
        if self
            .last_query
            .is_none_or(|last| last.elapsed() >= POLL_INFO_EVERY)
        {
            self.last_query = Some(Instant::now());
            self.update_input_size();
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
        let decoder_pad = self.decoders.lock().ok().and_then(|tracker| {
            tracker.video_output.as_ref().and_then(gst::glib::WeakRef::upgrade)
        });
        let size = decoder_pad.and_then(|pad| {
            let caps = pad.current_caps()?;
            let format = caps.structure(0)?;
            let width = format.get::<i32>("width").ok()?;
            let height = format.get::<i32>("height").ok()?;
            Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
        });
        let (width, height) = size.unwrap_or_default();
        if (width, height) != (self.info.input_width, self.info.input_height) {
            self.info.input_width = width;
            self.info.input_height = height;
            if width != 0 && env_flag_enabled("LIBRETV_TRACE") {
                eprintln!("libretv decoded-input={width}x{height}");
            }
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
        self.pending_preroll = false;
        let caps = sample.caps()?;
        let format = gst_video::VideoInfo::from_caps(caps).ok()?;
        let buffer = sample.buffer()?;
        let mapped = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &format).ok()?;
        let width = format.width();
        let height = format.height();
        let row_bytes = width as usize * 4;
        let stride = usize::try_from(mapped.plane_stride()[0]).ok()?;
        let packet = mapped.plane_data(0).ok()?;
        if width == 0 || height == 0 || stride < row_bytes {
            return None;
        }
        let ratio = format.par();
        let aspect = (width as f32 * ratio.numer() as f32 / (height as f32 * ratio.denom() as f32))
            .clamp(0.2, 5.0);
        self.info.flags |= READY;
        let fps = format.fps();
        let pts = buffer.pts();
        let position = sample
            .segment()
            .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
            .and_then(|segment| segment.to_stream_time(pts));
        let frame = Frame {
            pixels: packet.as_ptr(),
            len: packet.len(),
            stride,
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
        };
        unsafe { deliver(context, &frame) };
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
            PAUSE | PLAY => {
                self.wants_playback = command == PLAY;
                self.apply_playback()
            }
            SEEK | SEEK_EXACT if self.info.flags & SEEKABLE != 0 => {
                let flags = if command == SEEK_EXACT {
                    gst::SeekFlags::ACCURATE
                } else {
                    gst::SeekFlags::KEY_UNIT
                };
                let result = self.pipeline.seek_simple(
                    gst::SeekFlags::FLUSH | flags,
                    gst::ClockTime::from_mseconds(position),
                );
                if result.is_ok() {
                    self.info.flags &= !ENDED;
                    self.info.buffering = 100;
                    self.pending_preroll = false;
                    self.last_query = None;
                }
                result.is_ok()
            }
            _ => false,
        }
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
const _: Probe = libretv_media_probe;
const _: Decoder = libretv_media_decoder;

#[cfg(test)]
mod tests {
    use super::{
        build_video_sink, classify_gst_error, extract_debug_hint, is_hw_video_decoder,
        resolve_decode_mode, target_hw_decoder_rank, DecodeMode, DecoderTracker, GstErrorKind,
        Info, Player, HANDHELD_H264_DECODER, OPEN_SMOOTH_VOD, OPEN_SOFTWARE_DECODE, PAUSE, PLAY,
        VIDEO_MAX_HEIGHT, VIDEO_MAX_LATENESS_NS, VIDEO_MAX_WIDTH,
    };
    use gst::prelude::*;
    use std::sync::{Arc, Mutex};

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
    fn allows_the_handheld_h264_decoder_for_vod_and_honors_overrides() {
        assert_eq!(
            resolve_decode_mode(0, false, false, true),
            DecodeMode::PreferSoftware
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
            pipeline: pipeline.upcast(),
            sink: gst_app::AppSink::builder().build(),
            decoders: Arc::new(Mutex::new(DecoderTracker::default())),
            info: Info {
                buffering: 100,
                ..Info::default()
            },
            failure: None,
            pending_preroll: true,
            prerolled: false,
            wants_playback: true,
            requested_state: gst::State::Paused,
            last_query: None,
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
    fn builds_video_sink_bin_with_qos_and_r36s_caps() {
        gst::init().expect("gst init");
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", gst::IntRange::new(1, VIDEO_MAX_WIDTH))
            .field("height", gst::IntRange::new(1, VIDEO_MAX_HEIGHT))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        let sink = gst_app::AppSink::builder()
            .caps(&caps)
            .max_buffers(1)
            .drop(true)
            .wait_on_eos(false)
            .enable_last_sample(false)
            .sync(true)
            .build();
        sink.set_property("qos", true);
        sink.set_property("max-lateness", VIDEO_MAX_LATENESS_NS);

        let video_sink = build_video_sink(&sink, true);
        assert!(video_sink.static_pad("sink").is_some());
        assert!(sink.property::<bool>("qos"));
        assert_eq!(sink.property::<i64>("max-lateness"), VIDEO_MAX_LATENESS_NS);
        assert_eq!(sink.max_buffers(), 1);
        assert!(sink.is_drop());
        let Ok(bin) = video_sink.downcast::<gst::Bin>() else {
            panic!("missing VOD video sink bin");
        };
        let queue = bin.by_name("palmreel-render-queue").expect("render queue");
        assert_eq!(queue.property::<u32>("max-size-buffers"), 2);
        assert_eq!(queue.property::<u32>("max-size-bytes"), 0);
        assert_eq!(queue.property::<u64>("max-size-time"), 0);
        let source = queue.static_pad("sink").and_then(|pad| pad.peer()).unwrap();
        let target = queue.static_pad("src").and_then(|pad| pad.peer()).unwrap();
        assert_eq!(
            source.parent_element().unwrap().factory().unwrap().name(),
            "videoconvert"
        );
        assert_eq!(target.parent_element().unwrap(), sink.upcast::<gst::Element>());
    }
}
