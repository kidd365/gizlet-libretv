use std::ffi::{c_char, c_void};

pub const ABI: u32 = 6;
pub const PAUSE: u32 = 1;
pub const PLAY: u32 = 2;
pub const SEEK: u32 = 3;
pub const SEEK_EXACT: u32 = 4;
pub const NO_TIME: u64 = u64::MAX;

pub const OPEN_SOFTWARE_DECODE: u32 = 1 << 0;
pub const OPEN_SMOOTH_VOD: u32 = 1 << 1;

pub const READY: u32 = 1;
pub const SEEKABLE: u32 = 1 << 1;
pub const ENDED: u32 = 1 << 2;
pub const FAILED: u32 = 1 << 3;
pub const HW_DECODER: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub flags: u32,
    pub buffering: u32,
    pub input_width: u32,
    pub input_height: u32,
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
        }
    }
}

#[repr(C)]
pub struct Frame {
    pub pixels: *const u8,
    pub len: usize,
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub aspect: f32,
    pub pts_ns: u64,
    pub position_ms: u64,
    pub period_ns: u64,
    pub discontinuity: bool,
}

pub type Version = unsafe extern "C" fn() -> u32;
pub type Open = unsafe extern "C" fn(*const c_char, u32, *mut c_char, usize) -> *mut c_void;
pub type Poll = unsafe extern "C" fn(*mut c_void, *mut Info, *mut c_char, usize);
pub type Deliver = unsafe extern "C" fn(*mut c_void, *const Frame);
pub type Next = unsafe extern "C" fn(*mut c_void, Deliver, *mut c_void) -> bool;
pub type Control = unsafe extern "C" fn(*mut c_void, u32, u64) -> bool;
pub type Close = unsafe extern "C" fn(*mut c_void);
pub type Probe = unsafe extern "C" fn(*mut c_char, usize) -> bool;
pub type Decoder = unsafe extern "C" fn(*mut c_void, *mut c_char, usize);
