use crate::media_abi::{self as abi, Frame};
use libloading::Library;
use rayui::ffi;
use rayui::geom::Rect;
use rayui::paint::Painter;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::ptr;

const GL_TEXTURE_2D: c_uint = 0x0DE1;
const GL_TEXTURE_EXTERNAL_OES: c_uint = 0x8D65;
const GL_TEXTURE0: c_uint = 0x84C0;
const GL_TEXTURE1: c_uint = 0x84C1;
const GL_TEXTURE2: c_uint = 0x84C2;
const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
const GL_LINEAR: c_int = 0x2601;
const GL_CLAMP_TO_EDGE: c_int = 0x812F;
const GL_UNPACK_ALIGNMENT: c_uint = 0x0CF5;
const GL_UNPACK_ROW_LENGTH: c_uint = 0x0CF2;
const GL_UNSIGNED_BYTE: c_uint = 0x1401;
const GL_RED: c_uint = 0x1903;
const GL_RG: c_uint = 0x8227;
const GL_R8: c_int = 0x8229;
const GL_RG8: c_int = 0x822B;
const GL_EXTENSIONS: c_uint = 0x1F03;
const GL_NUM_EXTENSIONS: c_uint = 0x821D;

const EGL_EXTENSIONS: c_int = 0x3055;
const EGL_NONE: c_int = 0x3038;
const EGL_HEIGHT: c_int = 0x3056;
const EGL_WIDTH: c_int = 0x3057;
const EGL_LINUX_DMA_BUF_EXT: c_uint = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: c_int = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: c_int = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: c_int = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: c_int = 0x3274;
const EGL_DMA_BUF_PLANE1_FD_EXT: c_int = 0x3275;
const EGL_DMA_BUF_PLANE1_OFFSET_EXT: c_int = 0x3276;
const EGL_DMA_BUF_PLANE1_PITCH_EXT: c_int = 0x3277;
const EGL_DMA_BUF_PLANE2_FD_EXT: c_int = 0x3278;
const EGL_DMA_BUF_PLANE2_OFFSET_EXT: c_int = 0x3279;
const EGL_DMA_BUF_PLANE2_PITCH_EXT: c_int = 0x327A;
const EGL_YUV_COLOR_SPACE_HINT_EXT: c_int = 0x327B;
const EGL_SAMPLE_RANGE_HINT_EXT: c_int = 0x327C;
const EGL_ITU_REC601_EXT: c_int = 0x327F;
const EGL_ITU_REC709_EXT: c_int = 0x3280;
const EGL_YUV_FULL_RANGE_EXT: c_int = 0x3282;
const EGL_YUV_NARROW_RANGE_EXT: c_int = 0x3283;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: c_int = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: c_int = 0x3444;
const EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT: c_int = 0x3445;
const EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT: c_int = 0x3446;
const EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT: c_int = 0x3447;
const EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT: c_int = 0x3448;

const RL_OPENGL_33: c_int = 3;
const RL_OPENGL_ES_20: c_int = 5;
const RL_OPENGL_ES_30: c_int = 6;

const YUV_COLOR_BODY: &str = r#"
vec3 yuvToRgb(float yRaw, float uRaw, float vRaw, int mode) {
    bool fullRange = (mode >= 2);
    bool bt709 = (mode == 1 || mode == 3);
    float y = fullRange ? yRaw : (yRaw - 0.0627451) * 1.1643836;
    float u = fullRange ? (uRaw - 0.5) : (uRaw - 0.5019608) * 1.1383929;
    float v = fullRange ? (vRaw - 0.5) : (vRaw - 0.5019608) * 1.1383929;
    vec3 rgb;
    if (bt709) {
        rgb = vec3(
            y + 1.5748 * v,
            y - 0.187324 * u - 0.468124 * v,
            y + 1.8556 * u
        );
    } else {
        rgb = vec3(
            y + 1.402 * v,
            y - 0.344136 * u - 0.714136 * v,
            y + 1.772 * u
        );
    }
    return clamp(rgb, 0.0, 1.0);
}
"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoCaps {
    pub gpu_yuv: bool,
    pub dmabuf: bool,
}

struct GlApi {
    _lib: Library,
    gen_textures: unsafe extern "C" fn(c_int, *mut c_uint),
    delete_textures: unsafe extern "C" fn(c_int, *const c_uint),
    bind_texture: unsafe extern "C" fn(c_uint, c_uint),
    active_texture: unsafe extern "C" fn(c_uint),
    tex_parameteri: unsafe extern "C" fn(c_uint, c_uint, c_int),
    tex_image_2d: unsafe extern "C" fn(
        c_uint,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
        *const c_void,
    ),
    tex_sub_image_2d: unsafe extern "C" fn(
        c_uint,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
        *const c_void,
    ),
    pixel_storei: unsafe extern "C" fn(c_uint, c_int),
    get_string: unsafe extern "C" fn(c_uint) -> *const c_char,
    get_stringi: Option<unsafe extern "C" fn(c_uint, c_uint) -> *const c_char>,
    get_integerv: Option<unsafe extern "C" fn(c_uint, *mut c_int)>,
}

type EglGetCurrentDisplay = unsafe extern "C" fn() -> *mut c_void;
type EglQueryString = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;
type EglGetProcAddress = unsafe extern "C" fn(*const c_char) -> *const c_void;
type EglCreateImageKhr = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    c_uint,
    *mut c_void,
    *const c_int,
) -> *mut c_void;
type EglDestroyImageKhr = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_uint;
type EglQueryDmaBufFormatsExt =
    unsafe extern "C" fn(*mut c_void, c_int, *mut c_int, *mut c_int) -> c_uint;
type GlEglImageTargetTexture2dOes = unsafe extern "C" fn(c_uint, *mut c_void);

struct EglDmaBufApi {
    _lib: Library,
    display: *mut c_void,
    create_image: EglCreateImageKhr,
    destroy_image: EglDestroyImageKhr,
    target_texture_2d: GlEglImageTargetTexture2dOes,
    supports_modifiers: bool,
}

#[derive(Clone, Copy)]
struct CompiledShader {
    shader: ffi::Shader,
    loc_color_mode: c_int,
    last_color_mode: Option<c_int>,
}

struct GlRuntime {
    gl: GlApi,
    egl: Option<EglDmaBufApi>,
    supports_unpack_row_length: bool,
    nv12: Option<CompiledShader>,
    i420: Option<CompiledShader>,
    external: Option<(ffi::Shader, c_int)>,
    dummy_tex: ffi::Texture2D,
}

thread_local! {
    static GL_RUNTIME: RefCell<Option<Option<GlRuntime>>> = const { RefCell::new(None) };
}

fn env_disabled(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| {
        let text = value.to_string_lossy();
        let trimmed = text.trim();
        !trimmed.is_empty() && trimmed != "0"
    })
}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &[u8]) -> Option<T> {
    lib.get::<T>(name).ok().map(|s| *s)
}

impl GlApi {
    fn load(is_es: bool) -> Option<Self> {
        let candidates: &[&str] = if is_es {
            &["libGLESv2.so.2", "libGLESv2.so", "libGL.so.1"]
        } else {
            &["libGL.so.1", "libGL.so", "libGLESv2.so.2"]
        };
        for name in candidates {
            let Ok(lib) = (unsafe { Library::new(name) }) else {
                continue;
            };
            unsafe {
                let (
                    Some(gen_textures),
                    Some(delete_textures),
                    Some(bind_texture),
                    Some(active_texture),
                    Some(tex_parameteri),
                    Some(tex_image_2d),
                    Some(tex_sub_image_2d),
                    Some(pixel_storei),
                    Some(get_string),
                ) = (
                    load_sym(&lib, b"glGenTextures\0"),
                    load_sym(&lib, b"glDeleteTextures\0"),
                    load_sym(&lib, b"glBindTexture\0"),
                    load_sym(&lib, b"glActiveTexture\0"),
                    load_sym(&lib, b"glTexParameteri\0"),
                    load_sym(&lib, b"glTexImage2D\0"),
                    load_sym(&lib, b"glTexSubImage2D\0"),
                    load_sym(&lib, b"glPixelStorei\0"),
                    load_sym(&lib, b"glGetString\0"),
                )
                else {
                    continue;
                };
                let get_stringi = load_sym(&lib, b"glGetStringi\0");
                let get_integerv = load_sym(&lib, b"glGetIntegerv\0");
                return Some(Self {
                    _lib: lib,
                    gen_textures,
                    delete_textures,
                    bind_texture,
                    active_texture,
                    tex_parameteri,
                    tex_image_2d,
                    tex_sub_image_2d,
                    pixel_storei,
                    get_string,
                    get_stringi,
                    get_integerv,
                });
            }
        }
        None
    }

    fn has_extension(&self, wanted: &str) -> bool {
        unsafe {
            if let (Some(get_stringi), Some(get_integerv)) = (self.get_stringi, self.get_integerv) {
                let mut count: c_int = 0;
                get_integerv(GL_NUM_EXTENSIONS, &mut count);
                if count > 0 {
                    for idx in 0..count as c_uint {
                        let ptr = get_stringi(GL_EXTENSIONS, idx);
                        if !ptr.is_null() {
                            if let Ok(ext) = CStr::from_ptr(ptr).to_str() {
                                if ext == wanted {
                                    return true;
                                }
                            }
                        }
                    }
                    return false;
                }
            }
            let ptr = (self.get_string)(GL_EXTENSIONS);
            if ptr.is_null() {
                return false;
            }
            CStr::from_ptr(ptr)
                .to_str()
                .is_ok_and(|list| list.split_whitespace().any(|ext| ext == wanted))
        }
    }
}

impl EglDmaBufApi {
    fn probe(gl: &GlApi, is_es3: bool) -> Option<Self> {
        let required_gl_ext = if is_es3 {
            "GL_OES_EGL_image_external_essl3"
        } else {
            "GL_OES_EGL_image_external"
        };
        if !gl.has_extension(required_gl_ext) {
            return None;
        }
        let lib = unsafe {
            Library::new("libEGL.so.1")
                .or_else(|_| Library::new("libEGL.so"))
                .ok()?
        };
        unsafe {
            let get_display: EglGetCurrentDisplay = load_sym(&lib, b"eglGetCurrentDisplay\0")?;
            let query_string: EglQueryString = load_sym(&lib, b"eglQueryString\0")?;
            let get_proc: EglGetProcAddress = load_sym(&lib, b"eglGetProcAddress\0")?;
            let display = get_display();
            if display.is_null() {
                return None;
            }
            let ext_ptr = query_string(display, EGL_EXTENSIONS);
            if ext_ptr.is_null() {
                return None;
            }
            let exts = CStr::from_ptr(ext_ptr).to_str().ok()?;
            if !exts
                .split_whitespace()
                .any(|ext| ext == "EGL_EXT_image_dma_buf_import")
            {
                return None;
            }
            let supports_modifiers = exts
                .split_whitespace()
                .any(|ext| ext == "EGL_EXT_image_dma_buf_import_modifiers");

            let create_ptr = get_proc(c"eglCreateImageKHR".as_ptr());
            let destroy_ptr = get_proc(c"eglDestroyImageKHR".as_ptr());
            let target_ptr = get_proc(c"glEGLImageTargetTexture2DOES".as_ptr());
            if create_ptr.is_null() || destroy_ptr.is_null() || target_ptr.is_null() {
                return None;
            }

            // If driver exposes eglQueryDmaBufFormatsEXT, confirm DRM_FORMAT_NV12 is supported.
            let query_formats_ptr = get_proc(c"eglQueryDmaBufFormatsEXT".as_ptr());
            if !query_formats_ptr.is_null() {
                let query_formats: EglQueryDmaBufFormatsExt =
                    std::mem::transmute(query_formats_ptr);
                let mut count: c_int = 0;
                if query_formats(display, 0, ptr::null_mut(), &mut count) != 0 && count > 0 {
                    let mut formats = vec![0i32; count as usize];
                    let mut written: c_int = 0;
                    if query_formats(display, count, formats.as_mut_ptr(), &mut written) != 0 {
                        let has_nv12 = formats[..written.max(0) as usize]
                            .iter()
                            .any(|&fmt| fmt as u32 == abi::DRM_FORMAT_NV12);
                        if !has_nv12 {
                            return None;
                        }
                    }
                }
            }

            Some(Self {
                _lib: lib,
                display,
                create_image: std::mem::transmute::<*const c_void, EglCreateImageKhr>(create_ptr),
                destroy_image: std::mem::transmute::<*const c_void, EglDestroyImageKhr>(
                    destroy_ptr,
                ),
                target_texture_2d: std::mem::transmute::<
                    *const c_void,
                    GlEglImageTargetTexture2dOes,
                >(target_ptr),
                supports_modifiers,
            })
        }
    }
}

fn compile_fragment_shader(frag_src: &str, probe_uniform: &str) -> Option<(ffi::Shader, c_int)> {
    let frag = CString::new(frag_src).ok()?;
    let probe = CString::new(probe_uniform).ok()?;
    unsafe {
        let shader = ffi::LoadShaderFromMemory(ptr::null(), frag.as_ptr());
        if shader.id == 0 {
            return None;
        }
        // raylib falls back to the default shader if compilation fails; verifying our
        // custom uniform exists guarantees our shader actually compiled and linked.
        let loc = ffi::GetShaderLocation(shader, probe.as_ptr());
        if loc < 0 {
            return None;
        }
        Some((shader, loc))
    }
}

fn nv12_fragment_source(is_es3: bool) -> String {
    let header = if is_es3 {
        "#version 300 es\nprecision mediump float;\n"
    } else {
        "#version 330\n"
    };
    format!(
        "{header}in vec2 fragTexCoord;\nin vec4 fragColor;\nout vec4 finalColor;\n\
         uniform sampler2D texture0;\nuniform sampler2D uPlaneUV;\nuniform int uColorMode;\n\
         {YUV_COLOR_BODY}\n\
         void main() {{\n\
             float y = texture(texture0, fragTexCoord).r;\n\
             vec2 uv = texture(uPlaneUV, fragTexCoord).rg;\n\
             finalColor = vec4(yuvToRgb(y, uv.x, uv.y, uColorMode), 1.0) * fragColor;\n\
         }}\n"
    )
}

fn i420_fragment_source(is_es3: bool) -> String {
    let header = if is_es3 {
        "#version 300 es\nprecision mediump float;\n"
    } else {
        "#version 330\n"
    };
    format!(
        "{header}in vec2 fragTexCoord;\nin vec4 fragColor;\nout vec4 finalColor;\n\
         uniform sampler2D texture0;\nuniform sampler2D uPlaneU;\nuniform sampler2D uPlaneV;\n\
         uniform int uColorMode;\n\
         {YUV_COLOR_BODY}\n\
         void main() {{\n\
             float y = texture(texture0, fragTexCoord).r;\n\
             float u = texture(uPlaneU, fragTexCoord).r;\n\
             float v = texture(uPlaneV, fragTexCoord).r;\n\
             finalColor = vec4(yuvToRgb(y, u, v, uColorMode), 1.0) * fragColor;\n\
         }}\n"
    )
}

fn external_oes_fragment_source(is_es3: bool) -> String {
    if is_es3 {
        "#version 300 es\n\
         #extension GL_OES_EGL_image_external_essl3 : require\n\
         precision mediump float;\n\
         in vec2 fragTexCoord;\n\
         in vec4 fragColor;\n\
         out vec4 finalColor;\n\
         uniform samplerExternalOES uExternalTex;\n\
         void main() {\n\
             finalColor = vec4(texture(uExternalTex, fragTexCoord).rgb, 1.0) * fragColor;\n\
         }\n"
        .to_owned()
    } else {
        "#version 100\n\
         #extension GL_OES_EGL_image_external : require\n\
         precision mediump float;\n\
         varying vec2 fragTexCoord;\n\
         varying vec4 fragColor;\n\
         uniform samplerExternalOES uExternalTex;\n\
         void main() {\n\
             gl_FragColor = vec4(texture2D(uExternalTex, fragTexCoord).rgb, 1.0) * fragColor;\n\
         }\n"
        .to_owned()
    }
}

impl GlRuntime {
    fn init() -> Option<Self> {
        if !unsafe { ffi::IsWindowReady() } {
            return None;
        }
        let version = unsafe { ffi::rlGetVersion() };
        let is_es3 = version == RL_OPENGL_ES_30;
        let is_es2 = version == RL_OPENGL_ES_20;
        let is_es = is_es3 || is_es2;
        let is_gl33 = version == RL_OPENGL_33 || (!is_es && version >= RL_OPENGL_33);
        let gl = GlApi::load(is_es)?;

        // Planar GL_R8/GL_RG8 shaders require OpenGL 3.3+ or OpenGL ES 3.0+.
        let (nv12, i420) = if (is_es3 || is_gl33) && !env_disabled("LIBRETV_DISABLE_GPU_YUV") {
            let nv12 = compile_fragment_shader(&nv12_fragment_source(is_es3), "uPlaneUV").map(
                |(shader, loc_uv)| {
                    let loc_color =
                        unsafe { ffi::GetShaderLocation(shader, c"uColorMode".as_ptr()) };
                    let slot1: c_int = 1;
                    unsafe {
                        ffi::SetShaderValue(
                            shader,
                            loc_uv,
                            (&slot1 as *const c_int).cast(),
                            ffi::ShaderUniformDataType::SHADER_UNIFORM_INT as c_int,
                        );
                    }
                    CompiledShader {
                        shader,
                        loc_color_mode: loc_color,
                        last_color_mode: None,
                    }
                },
            );
            let i420 = compile_fragment_shader(&i420_fragment_source(is_es3), "uPlaneU").and_then(
                |(shader, loc_u)| {
                    let loc_v = unsafe { ffi::GetShaderLocation(shader, c"uPlaneV".as_ptr()) };
                    if loc_v < 0 {
                        return None;
                    }
                    let loc_color =
                        unsafe { ffi::GetShaderLocation(shader, c"uColorMode".as_ptr()) };
                    let slot1: c_int = 1;
                    let slot2: c_int = 2;
                    unsafe {
                        ffi::SetShaderValue(
                            shader,
                            loc_u,
                            (&slot1 as *const c_int).cast(),
                            ffi::ShaderUniformDataType::SHADER_UNIFORM_INT as c_int,
                        );
                        ffi::SetShaderValue(
                            shader,
                            loc_v,
                            (&slot2 as *const c_int).cast(),
                            ffi::ShaderUniformDataType::SHADER_UNIFORM_INT as c_int,
                        );
                    }
                    Some(CompiledShader {
                        shader,
                        loc_color_mode: loc_color,
                        last_color_mode: None,
                    })
                },
            );
            (nv12, i420)
        } else {
            (None, None)
        };

        let (egl, external) = if is_es && !env_disabled("LIBRETV_DISABLE_DMABUF") {
            if let Some(egl_api) = EglDmaBufApi::probe(&gl, is_es3) {
                if let Some((shader, loc_ext)) =
                    compile_fragment_shader(&external_oes_fragment_source(is_es3), "uExternalTex")
                {
                    let slot1: c_int = 1;
                    unsafe {
                        ffi::SetShaderValue(
                            shader,
                            loc_ext,
                            (&slot1 as *const c_int).cast(),
                            ffi::ShaderUniformDataType::SHADER_UNIFORM_INT as c_int,
                        );
                    }
                    (Some(egl_api), Some((shader, loc_ext)))
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        let mut pixel = [255u8; 4];
        let dummy_tex = unsafe {
            ffi::LoadTextureFromImage(ffi::Image {
                data: pixel.as_mut_ptr().cast(),
                width: 1,
                height: 1,
                mipmaps: 1,
                format: ffi::PixelFormat::PIXELFORMAT_UNCOMPRESSED_R8G8B8A8 as c_int,
            })
        };

        Some(Self {
            gl,
            egl,
            supports_unpack_row_length: is_es3 || is_gl33,
            nv12,
            i420,
            external,
            dummy_tex,
        })
    }

    fn caps(&self) -> VideoCaps {
        let gpu_yuv = self.nv12.is_some() && self.i420.is_some();
        let dmabuf = gpu_yuv && self.egl.is_some() && self.external.is_some() && self.dummy_tex.id != 0;
        VideoCaps { gpu_yuv, dmabuf }
    }
}

fn with_gl_runtime<R>(f: impl FnOnce(&GlRuntime) -> R) -> Option<R> {
    GL_RUNTIME.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let rt = borrow.get_or_insert_with(GlRuntime::init);
        rt.as_ref().map(f)
    })
}

fn with_gl_runtime_mut<R>(f: impl FnOnce(&mut GlRuntime) -> R) -> Option<R> {
    GL_RUNTIME.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let rt = borrow.get_or_insert_with(GlRuntime::init);
        rt.as_mut().map(f)
    })
}

pub fn probe_caps() -> VideoCaps {
    with_gl_runtime(GlRuntime::caps).unwrap_or_default()
}

#[derive(Default)]
struct PlanarSlot {
    tex: [c_uint; 3],
    width: i32,
    height: i32,
    format: u32,
}

struct DmaBufSlot {
    tex: c_uint,
    image: *mut c_void,
    sample_ref: *mut c_void,
    release_fn: Option<abi::ReleaseSample>,
    width: i32,
    height: i32,
}

impl Default for DmaBufSlot {
    fn default() -> Self {
        Self {
            tex: 0,
            image: ptr::null_mut(),
            sample_ref: ptr::null_mut(),
            release_fn: None,
            width: 0,
            height: 0,
        }
    }
}

impl DmaBufSlot {
    fn release_image_and_sample(&mut self) {
        if !self.image.is_null() {
            let img = self.image;
            self.image = ptr::null_mut();
            with_gl_runtime(|rt| {
                if let Some(egl) = &rt.egl {
                    unsafe {
                        (egl.destroy_image)(egl.display, img);
                    }
                }
            });
        }
        if !self.sample_ref.is_null() {
            let sample = self.sample_ref;
            self.sample_ref = ptr::null_mut();
            if let Some(release) = self.release_fn.take() {
                unsafe { release(sample) };
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum VideoDrawKind {
    Rgba(ffi::Texture2D),
    Nv12 {
        y_tex: c_uint,
        uv_tex: c_uint,
        width: i32,
        height: i32,
        color_mode: c_int,
    },
    I420 {
        y_tex: c_uint,
        u_tex: c_uint,
        v_tex: c_uint,
        width: i32,
        height: i32,
        color_mode: c_int,
    },
    DmaBuf {
        ext_tex: c_uint,
    },
}

#[derive(Clone, Copy)]
pub struct VideoDraw {
    pub kind: VideoDrawKind,
    pub aspect: f32,
}

impl VideoDraw {
    pub fn draw(&self, painter: &Painter, rect: Rect, mode: usize) {
        if rect.w <= 0.0 || rect.h <= 0.0 || self.aspect <= 0.0 {
            return;
        }
        let aspect = match mode {
            1 => rect.w / rect.h,
            3 => 4.0 / 3.0,
            4 => 16.0 / 9.0,
            _ => self.aspect,
        };
        let width = if mode == 2 { rect.w.max(rect.h * aspect) } else { rect.w.min(rect.h * aspect) };
        let height = width / aspect;
        let x = rect.cx() - width / 2.0;
        let y = rect.cy() - height / 2.0;

        match self.kind {
            VideoDrawKind::Rgba(texture) => {
                painter.texture(texture, x, y, width, height, rayui::theme::rgb(0xffffff));
            }
            VideoDrawKind::Nv12 {
                y_tex,
                uv_tex,
                width: tex_w,
                height: tex_h,
                color_mode,
            } => {
                let dst = painter_rect(painter, x, y, width, height);
                let alpha = (255.0 * painter.opacity.clamp(0.0, 1.0)).round() as u8;
                with_gl_runtime_mut(|rt| {
                    let gl = &rt.gl;
                    let Some(sh) = rt.nv12.as_mut() else { return };
                    draw_yuv_shader(gl, sh, y_tex, uv_tex, 0, tex_w, tex_h, color_mode, dst, alpha);
                });
            }
            VideoDrawKind::I420 {
                y_tex,
                u_tex,
                v_tex,
                width: tex_w,
                height: tex_h,
                color_mode,
            } => {
                let dst = painter_rect(painter, x, y, width, height);
                let alpha = (255.0 * painter.opacity.clamp(0.0, 1.0)).round() as u8;
                with_gl_runtime_mut(|rt| {
                    let gl = &rt.gl;
                    let Some(sh) = rt.i420.as_mut() else { return };
                    draw_yuv_shader(gl, sh, y_tex, u_tex, v_tex, tex_w, tex_h, color_mode, dst, alpha);
                });
            }
            VideoDrawKind::DmaBuf { ext_tex } => {
                let dst = painter_rect(painter, x, y, width, height);
                with_gl_runtime(|rt| {
                    let Some((shader, _)) = rt.external else {
                        return;
                    };
                    if rt.dummy_tex.id == 0 || ext_tex == 0 {
                        return;
                    }
                    unsafe {
                        ffi::rlDrawRenderBatchActive();
                        ffi::BeginShaderMode(shader);
                        (rt.gl.active_texture)(GL_TEXTURE1);
                        (rt.gl.bind_texture)(GL_TEXTURE_EXTERNAL_OES, ext_tex);
                        (rt.gl.active_texture)(GL_TEXTURE0);
                        let src = ffi::Rectangle {
                            x: 0.0,
                            y: 0.0,
                            width: 1.0,
                            height: 1.0,
                        };
                        ffi::DrawTexturePro(
                            rt.dummy_tex,
                            src,
                            dst,
                            ffi::Vector2 { x: 0.0, y: 0.0 },
                            0.0,
                            ffi::Color {
                                r: 255,
                                g: 255,
                                b: 255,
                                a: (255.0 * painter.opacity.clamp(0.0, 1.0)).round() as u8,
                            },
                        );
                        ffi::rlDrawRenderBatchActive();
                        ffi::EndShaderMode();
                        (rt.gl.active_texture)(GL_TEXTURE1);
                        (rt.gl.bind_texture)(GL_TEXTURE_EXTERNAL_OES, 0);
                        (rt.gl.active_texture)(GL_TEXTURE0);
                    }
                });
            }
        }
    }
}

fn painter_rect(painter: &Painter, x: f32, y: f32, w: f32, h: f32) -> ffi::Rectangle {
    let s = painter.scale;
    ffi::Rectangle {
        x: (x + painter.origin.0) * s,
        y: (y + painter.origin.1) * s,
        width: w * s,
        height: h * s,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_yuv_shader(
    gl: &GlApi,
    sh: &mut CompiledShader,
    tex0: c_uint,
    tex1: c_uint,
    tex2: c_uint,
    tex_w: i32,
    tex_h: i32,
    color_mode: c_int,
    dst: ffi::Rectangle,
    alpha: u8,
) {
    if tex0 == 0 || tex1 == 0 || tex_w <= 0 || tex_h <= 0 {
        return;
    }
    let carrier = ffi::Texture2D {
        id: tex0,
        width: tex_w,
        height: tex_h,
        mipmaps: 1,
        format: ffi::PixelFormat::PIXELFORMAT_UNCOMPRESSED_GRAYSCALE as c_int,
    };
    let src = ffi::Rectangle {
        x: 0.0,
        y: 0.0,
        width: tex_w as f32,
        height: tex_h as f32,
    };
    unsafe {
        ffi::rlDrawRenderBatchActive();
        ffi::BeginShaderMode(sh.shader);
        if sh.loc_color_mode >= 0 && sh.last_color_mode != Some(color_mode) {
            ffi::SetShaderValue(
                sh.shader,
                sh.loc_color_mode,
                (&color_mode as *const c_int).cast(),
                ffi::ShaderUniformDataType::SHADER_UNIFORM_INT as c_int,
            );
            sh.last_color_mode = Some(color_mode);
        }
        (gl.active_texture)(GL_TEXTURE1);
        (gl.bind_texture)(GL_TEXTURE_2D, tex1);
        if tex2 != 0 {
            (gl.active_texture)(GL_TEXTURE2);
            (gl.bind_texture)(GL_TEXTURE_2D, tex2);
        }
        (gl.active_texture)(GL_TEXTURE0);
        ffi::DrawTexturePro(
            carrier,
            src,
            dst,
            ffi::Vector2 { x: 0.0, y: 0.0 },
            0.0,
            ffi::Color {
                r: 255,
                g: 255,
                b: 255,
                a: alpha,
            },
        );
        ffi::rlDrawRenderBatchActive();
        ffi::EndShaderMode();
        if tex2 != 0 {
            (gl.active_texture)(GL_TEXTURE2);
            (gl.bind_texture)(GL_TEXTURE_2D, 0);
        }
        (gl.active_texture)(GL_TEXTURE1);
        (gl.bind_texture)(GL_TEXTURE_2D, 0);
        (gl.active_texture)(GL_TEXTURE0);
    }
}

fn color_mode_from_flags(flags: u32) -> c_int {
    let bt709 = (flags & abi::COLOR_BT709) != 0;
    let full = (flags & abi::COLOR_FULL_RANGE) != 0;
    match (full, bt709) {
        (false, false) => 0,
        (false, true) => 1,
        (true, false) => 2,
        (true, true) => 3,
    }
}

#[derive(Default)]
pub struct VideoSurface {
    rgba: Option<ffi::Texture2D>,
    planar: [PlanarSlot; 2],
    planar_active: usize,
    dmabuf: [DmaBufSlot; 2],
    dmabuf_active: usize,
    current: Option<VideoDraw>,
    padded: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub render_path: &'static str,
}

impl VideoSurface {
    pub fn release_dmabuf_and_clear(&mut self) {
        self.release_dmabuf_samples();
        if matches!(
            self.current,
            Some(VideoDraw {
                kind: VideoDrawKind::DmaBuf { .. },
                ..
            })
        ) {
            self.current = None;
        }
    }

    pub fn draw_handle(&self) -> Option<VideoDraw> {
        self.current
    }

    fn release_dmabuf_samples(&mut self) {
        for slot in &mut self.dmabuf {
            slot.release_image_and_sample();
        }
    }

    pub fn upload(&mut self, frame: &Frame, release_sample: Option<abi::ReleaseSample>) -> bool {
        match frame.pixel_format {
            abi::PIXEL_DMABUF => self.upload_dmabuf(frame, release_sample),
            abi::PIXEL_NV12 => {
                self.release_dmabuf_samples();
                self.upload_nv12(frame)
            }
            abi::PIXEL_I420 => {
                self.release_dmabuf_samples();
                self.upload_i420(frame)
            }
            abi::PIXEL_RGBA => {
                self.release_dmabuf_samples();
                self.upload_rgba(frame)
            }
            _ => false,
        }
    }

    fn upload_dmabuf(&mut self, frame: &Frame, release_sample: Option<abi::ReleaseSample>) -> bool {
        let Ok(width) = i32::try_from(frame.width) else {
            return false;
        };
        let Ok(height) = i32::try_from(frame.height) else {
            return false;
        };
        if width <= 0
            || height <= 0
            || frame.dmabuf_num_planes == 0
            || frame.dmabuf_num_planes > 3
            || frame.sample_ref.is_null()
        {
            return false;
        }
        let next_idx = 1 - self.dmabuf_active;
        let result = with_gl_runtime(|rt| {
            let egl = rt.egl.as_ref()?;
            let _ = rt.external?;
            let has_mod = egl.supports_modifiers
                && frame.dmabuf_modifier != abi::DRM_FORMAT_MOD_INVALID;
            let (attribs, _) = build_dmabuf_attribs(frame, width, height, has_mod)?;
            let mut image = unsafe {
                (egl.create_image)(
                    egl.display,
                    ptr::null_mut(),
                    EGL_LINUX_DMA_BUF_EXT,
                    ptr::null_mut(),
                    attribs.as_ptr(),
                )
            };
            if image.is_null() && has_mod && frame.dmabuf_modifier == 0 {
                if let Some((linear_attribs, _)) = build_dmabuf_attribs(frame, width, height, false) {
                    image = unsafe {
                        (egl.create_image)(
                            egl.display,
                            ptr::null_mut(),
                            EGL_LINUX_DMA_BUF_EXT,
                            ptr::null_mut(),
                            linear_attribs.as_ptr(),
                        )
                    };
                }
            }
            if image.is_null() {
                return None;
            }
            let slot = &mut self.dmabuf[next_idx];
            let newly_created = slot.tex == 0;
            if newly_created {
                unsafe { (rt.gl.gen_textures)(1, &mut slot.tex) };
            }
            if slot.tex == 0 {
                unsafe { (egl.destroy_image)(egl.display, image) };
                return None;
            }
            unsafe {
                (rt.gl.bind_texture)(GL_TEXTURE_EXTERNAL_OES, slot.tex);
                if newly_created {
                    (rt.gl.tex_parameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                    (rt.gl.tex_parameteri)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                    (rt.gl.tex_parameteri)(
                        GL_TEXTURE_EXTERNAL_OES,
                        GL_TEXTURE_WRAP_S,
                        GL_CLAMP_TO_EDGE,
                    );
                    (rt.gl.tex_parameteri)(
                        GL_TEXTURE_EXTERNAL_OES,
                        GL_TEXTURE_WRAP_T,
                        GL_CLAMP_TO_EDGE,
                    );
                }
                (egl.target_texture_2d)(GL_TEXTURE_EXTERNAL_OES, image);
                (rt.gl.bind_texture)(GL_TEXTURE_EXTERNAL_OES, 0);
            }
            Some((image, slot.tex))
        });

        let Some(Some((image, ext_tex))) = result else {
            return false;
        };

        // Release old slot's EGLImage + GstSample cleanly, then activate the new slot.
        let prev_idx = self.dmabuf_active;
        self.dmabuf[next_idx].release_image_and_sample();
        self.dmabuf[next_idx].image = image;
        self.dmabuf[next_idx].sample_ref = frame.sample_ref;
        self.dmabuf[next_idx].release_fn = release_sample;
        self.dmabuf[next_idx].width = width;
        self.dmabuf[next_idx].height = height;
        self.dmabuf_active = next_idx;
        if prev_idx != next_idx {
            // Destroy previous displayed frame's EGLImage & return its V4L2 buffer immediately
            // so we keep at most 1 capture buffer held between frames.
            self.dmabuf[prev_idx].release_image_and_sample();
        }
        self.width = width;
        self.height = height;
        self.render_path = "dmabuf";
        self.current = Some(VideoDraw {
            kind: VideoDrawKind::DmaBuf { ext_tex },
            aspect: frame.aspect,
        });
        true
    }

    fn upload_nv12(&mut self, frame: &Frame) -> bool {
        let Ok(width) = i32::try_from(frame.width) else {
            return false;
        };
        let Ok(height) = i32::try_from(frame.height) else {
            return false;
        };
        if width <= 0 || height <= 0 {
            return false;
        }
        let cw = (width + 1) / 2;
        let ch = (height + 1) / 2;
        if !validate_plane(frame.planes[0], frame.plane_lens[0], frame.strides[0], width as usize, height as usize)
            || !validate_plane(frame.planes[1], frame.plane_lens[1], frame.strides[1], cw as usize * 2, ch as usize)
        {
            return false;
        }
        let next_idx = 1 - self.planar_active;
        let uploaded = with_gl_runtime(|rt| {
            rt.nv12?;
            let slot = &mut self.planar[next_idx];
            let realloc = slot.tex[0] == 0
                || slot.tex[1] == 0
                || slot.width != width
                || slot.height != height
                || slot.format != abi::PIXEL_NV12;
            if realloc {
                allocate_planar_slot(&rt.gl, slot, width, height, abi::PIXEL_NV12);
            }
            unsafe { (rt.gl.pixel_storei)(GL_UNPACK_ALIGNMENT, 1) };
            upload_plane_2d(
                &rt.gl,
                rt.supports_unpack_row_length,
                &mut self.padded,
                slot.tex[0],
                width,
                height,
                1,
                GL_R8,
                GL_RED,
                frame.planes[0],
                frame.plane_lens[0],
                frame.strides[0],
                realloc,
            );
            upload_plane_2d(
                &rt.gl,
                rt.supports_unpack_row_length,
                &mut self.padded,
                slot.tex[1],
                cw,
                ch,
                2,
                GL_RG8,
                GL_RG,
                frame.planes[1],
                frame.plane_lens[1],
                frame.strides[1],
                realloc,
            );
            unsafe {
                (rt.gl.pixel_storei)(GL_UNPACK_ALIGNMENT, 4);
                (rt.gl.bind_texture)(GL_TEXTURE_2D, 0);
            }
            Some((slot.tex[0], slot.tex[1]))
        });
        let Some(Some((y_tex, uv_tex))) = uploaded else {
            return false;
        };
        self.planar_active = next_idx;
        self.width = width;
        self.height = height;
        self.render_path = "yuv-nv12";
        self.current = Some(VideoDraw {
            kind: VideoDrawKind::Nv12 {
                y_tex,
                uv_tex,
                width,
                height,
                color_mode: color_mode_from_flags(frame.color_flags),
            },
            aspect: frame.aspect,
        });
        true
    }

    fn upload_i420(&mut self, frame: &Frame) -> bool {
        let Ok(width) = i32::try_from(frame.width) else {
            return false;
        };
        let Ok(height) = i32::try_from(frame.height) else {
            return false;
        };
        if width <= 0 || height <= 0 {
            return false;
        }
        let cw = (width + 1) / 2;
        let ch = (height + 1) / 2;
        if !validate_plane(frame.planes[0], frame.plane_lens[0], frame.strides[0], width as usize, height as usize)
            || !validate_plane(frame.planes[1], frame.plane_lens[1], frame.strides[1], cw as usize, ch as usize)
            || !validate_plane(frame.planes[2], frame.plane_lens[2], frame.strides[2], cw as usize, ch as usize)
        {
            return false;
        }
        let next_idx = 1 - self.planar_active;
        let uploaded = with_gl_runtime(|rt| {
            rt.i420?;
            let slot = &mut self.planar[next_idx];
            let realloc = slot.tex[0] == 0
                || slot.tex[1] == 0
                || slot.tex[2] == 0
                || slot.width != width
                || slot.height != height
                || slot.format != abi::PIXEL_I420;
            if realloc {
                allocate_planar_slot(&rt.gl, slot, width, height, abi::PIXEL_I420);
            }
            unsafe { (rt.gl.pixel_storei)(GL_UNPACK_ALIGNMENT, 1) };
            upload_plane_2d(
                &rt.gl,
                rt.supports_unpack_row_length,
                &mut self.padded,
                slot.tex[0],
                width,
                height,
                1,
                GL_R8,
                GL_RED,
                frame.planes[0],
                frame.plane_lens[0],
                frame.strides[0],
                realloc,
            );
            upload_plane_2d(
                &rt.gl,
                rt.supports_unpack_row_length,
                &mut self.padded,
                slot.tex[1],
                cw,
                ch,
                1,
                GL_R8,
                GL_RED,
                frame.planes[1],
                frame.plane_lens[1],
                frame.strides[1],
                realloc,
            );
            upload_plane_2d(
                &rt.gl,
                rt.supports_unpack_row_length,
                &mut self.padded,
                slot.tex[2],
                cw,
                ch,
                1,
                GL_R8,
                GL_RED,
                frame.planes[2],
                frame.plane_lens[2],
                frame.strides[2],
                realloc,
            );
            unsafe {
                (rt.gl.pixel_storei)(GL_UNPACK_ALIGNMENT, 4);
                (rt.gl.bind_texture)(GL_TEXTURE_2D, 0);
            }
            Some((slot.tex[0], slot.tex[1], slot.tex[2]))
        });
        let Some(Some((y_tex, u_tex, v_tex))) = uploaded else {
            return false;
        };
        self.planar_active = next_idx;
        self.width = width;
        self.height = height;
        self.render_path = "yuv-i420";
        self.current = Some(VideoDraw {
            kind: VideoDrawKind::I420 {
                y_tex,
                u_tex,
                v_tex,
                width,
                height,
                color_mode: color_mode_from_flags(frame.color_flags),
            },
            aspect: frame.aspect,
        });
        true
    }

    fn upload_rgba(&mut self, frame: &Frame) -> bool {
        let Some(row) = (frame.width as usize).checked_mul(4) else {
            return false;
        };
        let Ok(width) = i32::try_from(frame.width) else {
            return false;
        };
        let Ok(height) = i32::try_from(frame.height) else {
            return false;
        };
        if !validate_plane(frame.planes[0], frame.plane_lens[0], frame.strides[0], row, height as usize) {
            return false;
        }
        let required = frame.strides[0] * (height as usize - 1) + row;
        let source = unsafe { std::slice::from_raw_parts(frame.planes[0], frame.plane_lens[0]) };
        let packed = if frame.strides[0] == row {
            &source[..required]
        } else {
            self.padded.resize(row * height as usize, 0);
            for (index, output) in self.padded.chunks_exact_mut(row).enumerate() {
                let start = index * frame.strides[0];
                output.copy_from_slice(&source[start..start + row]);
            }
            &self.padded
        };
        if self
            .rgba
            .is_some_and(|texture| texture.width != width || texture.height != height)
        {
            if let Some(texture) = self.rgba.take() {
                unsafe { ffi::UnloadTexture(texture) };
            }
        }
        if let Some(texture) = self.rgba {
            unsafe { ffi::UpdateTexture(texture, packed.as_ptr().cast()) };
        } else {
            let image = ffi::Image {
                data: packed.as_ptr().cast_mut().cast(),
                width,
                height,
                mipmaps: 1,
                format: ffi::PixelFormat::PIXELFORMAT_UNCOMPRESSED_R8G8B8A8 as c_int,
            };
            let texture = unsafe { ffi::LoadTextureFromImage(image) };
            if texture.id == 0 {
                return false;
            }
            unsafe {
                ffi::SetTextureFilter(texture, ffi::TextureFilter::TEXTURE_FILTER_BILINEAR as c_int)
            };
            self.rgba = Some(texture);
        }
        if let Some(texture) = self.rgba {
            self.width = width;
            self.height = height;
            self.render_path = "rgba";
            self.current = Some(VideoDraw {
                kind: VideoDrawKind::Rgba(texture),
                aspect: frame.aspect,
            });
            true
        } else {
            false
        }
    }
}

impl Drop for VideoSurface {
    fn drop(&mut self) {
        for slot in &mut self.dmabuf {
            slot.release_image_and_sample();
            if slot.tex != 0 {
                let tex = slot.tex;
                slot.tex = 0;
                with_gl_runtime(|rt| unsafe {
                    (rt.gl.delete_textures)(1, &tex);
                });
            }
        }
        for slot in &mut self.planar {
            for tex in &mut slot.tex {
                if *tex != 0 {
                    let id = *tex;
                    *tex = 0;
                    with_gl_runtime(|rt| unsafe {
                        (rt.gl.delete_textures)(1, &id);
                    });
                }
            }
        }
        if let Some(texture) = self.rgba.take() {
            unsafe { ffi::UnloadTexture(texture) };
        }
    }
}

fn validate_plane(ptr: *const u8, len: usize, stride: usize, row_bytes: usize, rows: usize) -> bool {
    if ptr.is_null() || row_bytes == 0 || rows == 0 || stride < row_bytes || len > isize::MAX as usize {
        return false;
    }
    let Some(required) = stride
        .checked_mul(rows - 1)
        .and_then(|total| total.checked_add(row_bytes))
    else {
        return false;
    };
    required <= len
}

fn configure_2d_tex(gl: &GlApi, tex: c_uint) {
    unsafe {
        (gl.bind_texture)(GL_TEXTURE_2D, tex);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }
}

fn allocate_planar_slot(gl: &GlApi, slot: &mut PlanarSlot, width: i32, height: i32, format: u32) {
    let count = if format == abi::PIXEL_I420 { 3 } else { 2 };
    for i in 0..count {
        if slot.tex[i] == 0 {
            unsafe { (gl.gen_textures)(1, &mut slot.tex[i]) };
            configure_2d_tex(gl, slot.tex[i]);
        }
    }
    if count < 3 && slot.tex[2] != 0 {
        unsafe { (gl.delete_textures)(1, &slot.tex[2]) };
        slot.tex[2] = 0;
    }
    slot.width = width;
    slot.height = height;
    slot.format = format;
}

fn build_dmabuf_attribs(
    frame: &Frame,
    width: c_int,
    height: c_int,
    include_mod: bool,
) -> Option<([c_int; 44], usize)> {
    const PLANE_TAGS: [(c_int, c_int, c_int, c_int, c_int); 3] = [
        (
            EGL_DMA_BUF_PLANE0_FD_EXT,
            EGL_DMA_BUF_PLANE0_OFFSET_EXT,
            EGL_DMA_BUF_PLANE0_PITCH_EXT,
            EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
        ),
        (
            EGL_DMA_BUF_PLANE1_FD_EXT,
            EGL_DMA_BUF_PLANE1_OFFSET_EXT,
            EGL_DMA_BUF_PLANE1_PITCH_EXT,
            EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT,
            EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT,
        ),
        (
            EGL_DMA_BUF_PLANE2_FD_EXT,
            EGL_DMA_BUF_PLANE2_OFFSET_EXT,
            EGL_DMA_BUF_PLANE2_PITCH_EXT,
            EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT,
            EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT,
        ),
    ];
    let n_planes = frame.dmabuf_num_planes as usize;
    if n_planes == 0 || n_planes > 3 {
        return None;
    }
    let mut attribs = [EGL_NONE; 44];
    let mut len = 0usize;
    let push_pair = |buf: &mut [c_int; 44], len: &mut usize, k: c_int, v: c_int| {
        buf[*len] = k;
        buf[*len + 1] = v;
        *len += 2;
    };
    push_pair(&mut attribs, &mut len, EGL_WIDTH, width);
    push_pair(&mut attribs, &mut len, EGL_HEIGHT, height);
    push_pair(
        &mut attribs,
        &mut len,
        EGL_LINUX_DRM_FOURCC_EXT,
        frame.dmabuf_fourcc as c_int,
    );
    for p in 0..n_planes {
        let fd = frame.dmabuf_fds[p];
        if fd < 0 {
            return None;
        }
        let (t_fd, t_off, t_pitch, t_mod_lo, t_mod_hi) = PLANE_TAGS[p];
        push_pair(&mut attribs, &mut len, t_fd, fd);
        push_pair(&mut attribs, &mut len, t_off, frame.dmabuf_offsets[p] as c_int);
        push_pair(&mut attribs, &mut len, t_pitch, frame.dmabuf_strides[p] as c_int);
        if include_mod {
            push_pair(
                &mut attribs,
                &mut len,
                t_mod_lo,
                (frame.dmabuf_modifier & 0xffff_ffff) as u32 as c_int,
            );
            push_pair(
                &mut attribs,
                &mut len,
                t_mod_hi,
                (frame.dmabuf_modifier >> 32) as u32 as c_int,
            );
        }
    }
    push_pair(
        &mut attribs,
        &mut len,
        EGL_YUV_COLOR_SPACE_HINT_EXT,
        if frame.color_flags & abi::COLOR_BT709 != 0 {
            EGL_ITU_REC709_EXT
        } else {
            EGL_ITU_REC601_EXT
        },
    );
    push_pair(
        &mut attribs,
        &mut len,
        EGL_SAMPLE_RANGE_HINT_EXT,
        if frame.color_flags & abi::COLOR_FULL_RANGE != 0 {
            EGL_YUV_FULL_RANGE_EXT
        } else {
            EGL_YUV_NARROW_RANGE_EXT
        },
    );
    attribs[len] = EGL_NONE;
    len += 1;
    Some((attribs, len))
}

#[allow(clippy::too_many_arguments)]
fn upload_plane_2d(
    gl: &GlApi,
    supports_row_length: bool,
    scratch: &mut Vec<u8>,
    tex: c_uint,
    width: i32,
    height: i32,
    bpp: usize,
    internal_format: c_int,
    format: c_uint,
    data: *const u8,
    data_len: usize,
    stride: usize,
    realloc: bool,
) {
    let row_bytes = width as usize * bpp;
    let (upload_ptr, unpack_row_pixels) = if stride == row_bytes {
        (data, 0i32)
    } else if supports_row_length && stride % bpp == 0 {
        (data, (stride / bpp) as i32)
    } else {
        scratch.resize(row_bytes * height as usize, 0);
        let src = unsafe { std::slice::from_raw_parts(data, data_len) };
        for (row, dst_row) in scratch.chunks_exact_mut(row_bytes).enumerate() {
            let start = row * stride;
            dst_row.copy_from_slice(&src[start..start + row_bytes]);
        }
        (scratch.as_ptr(), 0i32)
    };
    unsafe {
        (gl.bind_texture)(GL_TEXTURE_2D, tex);
        if supports_row_length {
            (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, unpack_row_pixels);
        }
        if realloc {
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                internal_format,
                width,
                height,
                0,
                format,
                GL_UNSIGNED_BYTE,
                upload_ptr.cast(),
            );
        } else {
            (gl.tex_sub_image_2d)(
                GL_TEXTURE_2D,
                0,
                0,
                0,
                width,
                height,
                format,
                GL_UNSIGNED_BYTE,
                upload_ptr.cast(),
            );
        }
        if supports_row_length && unpack_row_pixels != 0 {
            (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_color_flags_to_shader_modes() {
        assert_eq!(color_mode_from_flags(0), 0);
        assert_eq!(color_mode_from_flags(abi::COLOR_BT709), 1);
        assert_eq!(color_mode_from_flags(abi::COLOR_FULL_RANGE), 2);
        assert_eq!(
            color_mode_from_flags(abi::COLOR_BT709 | abi::COLOR_FULL_RANGE),
            3
        );
    }

    #[test]
    fn generates_valid_glsl_for_desktop_and_es3() {
        let es3_nv12 = nv12_fragment_source(true);
        assert!(es3_nv12.starts_with("#version 300 es"));
        assert!(es3_nv12.contains("uPlaneUV"));
        let gl33_i420 = i420_fragment_source(false);
        assert!(gl33_i420.starts_with("#version 330"));
        assert!(gl33_i420.contains("uPlaneU") && gl33_i420.contains("uPlaneV"));
        let ext_es3 = external_oes_fragment_source(true);
        assert!(ext_es3.contains("GL_OES_EGL_image_external_essl3"));
        assert!(ext_es3.contains("samplerExternalOES"));
    }

    #[test]
    fn validates_plane_bounds_safely() {
        let buf = [0u8; 64];
        assert!(validate_plane(buf.as_ptr(), 64, 16, 12, 4));
        assert!(!validate_plane(buf.as_ptr(), 64, 10, 12, 4));
        assert!(!validate_plane(buf.as_ptr(), 50, 16, 12, 4));
        assert!(!validate_plane(ptr::null(), 64, 16, 12, 4));
    }

    #[test]
    #[ignore]
    fn perf_bench_dmabuf_attribs() {
        use std::time::Instant;
        let frame = abi::Frame {
            pixel_format: abi::PIXEL_DMABUF,
            color_flags: abi::COLOR_BT709,
            width: 1280,
            height: 720,
            aspect: 16.0 / 9.0,
            pts_ns: 0,
            position_ms: 0,
            period_ns: 33_333_333,
            discontinuity: false,
            planes: [ptr::null(); 3],
            plane_lens: [0; 3],
            strides: [0; 3],
            dmabuf_fourcc: 0x3231_564e,
            dmabuf_modifier: 0x0100_0000_0000_0001,
            dmabuf_num_planes: 2,
            dmabuf_fds: [11, 12, -1],
            dmabuf_offsets: [0, 921_600, 0],
            dmabuf_strides: [1280, 1280, 0],
            sample_ref: ptr::null_mut(),
        };
        let t0 = Instant::now();
        let mut acc = 0i64;
        for _ in 0..500_000 {
            let (attribs, len) = build_dmabuf_attribs(&frame, 1280, 720, true).unwrap();
            acc += attribs[0] as i64 + len as i64;
            std::hint::black_box(&attribs[..len]);
        }
        let elapsed = t0.elapsed();
        std::hint::black_box(acc);
        eprintln!(
            "BENCH dmabuf_attribs_500k: {:?} ({:.1} ns/frame)",
            elapsed,
            elapsed.as_nanos() as f64 / 500_000.0
        );
    }
}
