use std::ffi::{c_char, c_void};

pub const ABI: u32 = 9;
pub const PAUSE: u32 = 1;
pub const PLAY: u32 = 2;
pub const SEEK: u32 = 3;
pub const SEEK_EXACT: u32 = 4;
pub const VOLUME: u32 = 5;
pub const SPEED: u32 = 6;
pub const SELECT_AUDIO: u32 = 7;
pub const SELECT_TEXT: u32 = 8;
pub const TEXT_DELAY: u32 = 9;
pub const NO_TIME: u64 = u64::MAX;

pub const OPEN_SOFTWARE_DECODE: u32 = 1 << 0;
pub const OPEN_SMOOTH_VOD: u32 = 1 << 1;
pub const OPEN_GPU_YUV: u32 = 1 << 2;
pub const OPEN_DMABUF: u32 = 1 << 3;
pub const OPEN_CLOUD: u32 = 1 << 4;

pub const READY: u32 = 1;
pub const SEEKABLE: u32 = 1 << 1;
pub const ENDED: u32 = 1 << 2;
pub const FAILED: u32 = 1 << 3;
pub const HW_DECODER: u32 = 1 << 4;
#[allow(dead_code)]
pub const RENDER_DMABUF: u32 = 1 << 5;
#[allow(dead_code)]
pub const RENDER_YUV: u32 = 1 << 6;

pub const PIXEL_RGBA: u32 = 0;
pub const PIXEL_NV12: u32 = 1;
pub const PIXEL_I420: u32 = 2;
pub const PIXEL_DMABUF: u32 = 3;

pub const COLOR_BT709: u32 = 1 << 0;
pub const COLOR_FULL_RANGE: u32 = 1 << 1;

pub const DRM_FORMAT_NV12: u32 = 0x3231_564E;
pub const DRM_FORMAT_MOD_INVALID: u64 = u64::MAX;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub flags: u32,
    pub buffering: u32,
    pub input_width: u32,
    pub input_height: u32,
    pub video_frames_in: u64,
    pub video_rendered: u64,
    pub video_dropped: u64,
    pub audio_count: u32,
    pub text_count: u32,
    pub audio_index: u32,
    pub text_index: u32,
    pub audio_label: [u8; 48],
    pub caption: [u8; 768],
    pub caption_end: u64,
}

impl Default for Info {
    fn default() -> Self {
        Self {
            position_ms: NO_TIME,
            duration_ms: NO_TIME,
            flags: 0,
            buffering: 0,
            input_width: 0,
            input_height: 0,
            video_frames_in: 0,
            video_rendered: 0,
            video_dropped: 0,
            audio_count: 0,
            text_count: 0,
            audio_index: 0,
            text_index: 0,
            audio_label: [0; 48],
            caption: [0; 768],
            caption_end: 0,
        }
    }
}

#[repr(C)]
pub struct Frame {
    pub pixel_format: u32,
    pub color_flags: u32,
    pub width: u32,
    pub height: u32,
    pub aspect: f32,
    pub pts_ns: u64,
    pub position_ms: u64,
    pub period_ns: u64,
    pub discontinuity: bool,
    pub planes: [*const u8; 3],
    pub plane_lens: [usize; 3],
    pub strides: [usize; 3],
    pub dmabuf_fourcc: u32,
    pub dmabuf_modifier: u64,
    pub dmabuf_num_planes: u32,
    pub dmabuf_fds: [i32; 3],
    pub dmabuf_offsets: [u32; 3],
    pub dmabuf_strides: [u32; 3],
    pub sample_ref: *mut c_void,
}

pub type Version = unsafe extern "C" fn() -> u32;
pub const PREVIEW_WIDTH: usize = 240;
pub const PREVIEW_HEIGHT: usize = 136;
pub const PREVIEW_BYTES: usize = PREVIEW_WIDTH * PREVIEW_HEIGHT * 3;
pub type Inspect = unsafe extern "C" fn(*const c_char, *mut c_char, usize, *mut u8) -> u64;
pub type Open = unsafe extern "C" fn(*const c_char, u32, *mut c_char, usize) -> *mut c_void;
pub type Poll = unsafe extern "C" fn(*mut c_void, *mut Info, *mut c_char, usize);
pub type Deliver = unsafe extern "C" fn(*mut c_void, *const Frame) -> bool;
pub type Next = unsafe extern "C" fn(*mut c_void, Deliver, *mut c_void) -> bool;
pub type Control = unsafe extern "C" fn(*mut c_void, u32, u64) -> bool;
pub type Close = unsafe extern "C" fn(*mut c_void);
pub type ReleaseSample = unsafe extern "C" fn(*mut c_void);
pub type Probe = unsafe extern "C" fn(*mut c_char, usize) -> bool;
pub type Decoder = unsafe extern "C" fn(*mut c_void, *mut c_char, usize);
