// SPDX-License-Identifier: GPL-3.0-only
//! Minimal hand-written bindings for the EGL, GLES 3 and wayland-egl entry points the renderer uses.
//! Linked directly against Mesa's libEGL / libGLESv2 / libwayland-egl (no binding crates).
#![allow(non_camel_case_types, non_snake_case, dead_code, clippy::upper_case_acronyms)]
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};

pub type EGLDisplay = *mut c_void;
pub type EGLConfig = *mut c_void;
pub type EGLContext = *mut c_void;
pub type EGLSurface = *mut c_void;
pub type EGLint = i32;
pub type EGLBoolean = c_uint;
pub type EGLenum = c_uint;

pub const EGL_PLATFORM_WAYLAND_KHR: EGLenum = 0x31D8;
pub const EGL_SURFACE_TYPE: EGLint = 0x3033;
pub const EGL_WINDOW_BIT: EGLint = 0x0004;
pub const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
pub const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;
pub const EGL_RED_SIZE: EGLint = 0x3024;
pub const EGL_GREEN_SIZE: EGLint = 0x3023;
pub const EGL_BLUE_SIZE: EGLint = 0x3022;
pub const EGL_ALPHA_SIZE: EGLint = 0x3021;
pub const EGL_NONE: EGLint = 0x3038;
pub const EGL_CONTEXT_MAJOR_VERSION: EGLint = 0x3098;
pub const EGL_OPENGL_ES_API: EGLenum = 0x30A0;

#[link(name = "EGL")]
extern "C" {
    pub fn eglGetProcAddress(name: *const c_char) -> *mut c_void;
    pub fn eglGetPlatformDisplay(platform: EGLenum, native: *mut c_void, attribs: *const isize) -> EGLDisplay;
    pub fn eglInitialize(d: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    pub fn eglBindAPI(api: EGLenum) -> EGLBoolean;
    pub fn eglChooseConfig(d: EGLDisplay, attribs: *const EGLint, configs: *mut EGLConfig, size: EGLint, n: *mut EGLint) -> EGLBoolean;
    pub fn eglGetConfigAttrib(d: EGLDisplay, c: EGLConfig, attr: EGLint, v: *mut EGLint) -> EGLBoolean;
    pub fn eglCreateContext(d: EGLDisplay, c: EGLConfig, share: EGLContext, attribs: *const EGLint) -> EGLContext;
    pub fn eglCreateWindowSurface(d: EGLDisplay, c: EGLConfig, win: *mut c_void, attribs: *const EGLint) -> EGLSurface;
    pub fn eglMakeCurrent(d: EGLDisplay, draw: EGLSurface, read: EGLSurface, ctx: EGLContext) -> EGLBoolean;
    pub fn eglSwapInterval(d: EGLDisplay, interval: EGLint) -> EGLBoolean;
    pub fn eglSwapBuffers(d: EGLDisplay, s: EGLSurface) -> EGLBoolean;
    pub fn eglDestroySurface(d: EGLDisplay, s: EGLSurface) -> EGLBoolean;
    pub fn eglDestroyContext(d: EGLDisplay, c: EGLContext) -> EGLBoolean;
    pub fn eglTerminate(d: EGLDisplay) -> EGLBoolean;
    pub fn eglGetError() -> EGLint;
}

#[repr(C)]
pub struct wl_egl_window { _p: [u8; 0] }
#[link(name = "wayland-egl")]
extern "C" {
    pub fn wl_egl_window_create(surface: *mut c_void, w: c_int, h: c_int) -> *mut wl_egl_window;
    pub fn wl_egl_window_resize(w: *mut wl_egl_window, width: c_int, height: c_int, dx: c_int, dy: c_int);
    pub fn wl_egl_window_destroy(w: *mut wl_egl_window);
}

pub type GLuint = c_uint;
pub type GLint = c_int;
pub type GLenum = c_uint;
pub type GLsizei = c_int;
pub type GLfloat = f32;
pub type GLbitfield = c_uint;
pub type GLsync = *mut c_void;

pub const GL_TEXTURE_2D: GLenum = 0x0DE1;
pub const GL_TEXTURE0: GLenum = 0x84C0;
pub const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
pub const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
pub const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
pub const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
pub const GL_CLAMP_TO_EDGE: GLint = 0x812F;
pub const GL_LINEAR: GLint = 0x2601;
pub const GL_NEAREST: GLint = 0x2600;
pub const GL_R8: GLenum = 0x8229;
pub const GL_RG8: GLenum = 0x822B;
pub const GL_RGBA8: GLenum = 0x8058;
pub const GL_RED: GLenum = 0x1903;
pub const GL_RG: GLenum = 0x8227;
pub const GL_RGBA: GLenum = 0x1908;
pub const GL_UNSIGNED_BYTE: GLenum = 0x1401;
pub const GL_PIXEL_UNPACK_BUFFER: GLenum = 0x88EC;
pub const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
pub const GL_PACK_ALIGNMENT: GLenum = 0x0D05;
pub const GL_STREAM_DRAW: GLenum = 0x88E0;
pub const GL_MAP_WRITE_BIT: GLbitfield = 0x0002;
pub const GL_MAP_PERSISTENT_BIT_EXT: GLbitfield = 0x0040;
pub const GL_MAP_COHERENT_BIT_EXT: GLbitfield = 0x0080;
pub const GL_FRAMEBUFFER: GLenum = 0x8D40;
pub const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
pub const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;
pub const GL_COLOR_BUFFER_BIT: GLbitfield = 0x4000;
pub const GL_TRIANGLE_STRIP: GLenum = 0x0005;
pub const GL_TRIANGLES: GLenum = 0x0004;
pub const GL_VERTEX_SHADER: GLenum = 0x8B31;
pub const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
pub const GL_COMPILE_STATUS: GLenum = 0x8B81;
pub const GL_LINK_STATUS: GLenum = 0x8B82;
pub const GL_BLEND: GLenum = 0x0BE2;
pub const GL_ONE: GLenum = 1;
pub const GL_ONE_MINUS_SRC_ALPHA: GLenum = 0x0303;
pub const GL_SCISSOR_TEST: GLenum = 0x0C11;
pub const GL_SYNC_GPU_COMMANDS_COMPLETE: GLenum = 0x9117;
pub const GL_ALREADY_SIGNALED: GLenum = 0x911A;
pub const GL_CONDITION_SATISFIED: GLenum = 0x911C;
pub const GL_SYNC_FLUSH_COMMANDS_BIT: GLbitfield = 0x0001;
pub const GL_RENDERER: GLenum = 0x1F01;
pub const GL_VERSION: GLenum = 0x1F02;
pub const GL_EXTENSIONS: GLenum = 0x1F03;
pub const GL_NO_ERROR: GLenum = 0;

#[link(name = "GLESv2")]
extern "C" {
    pub fn glGetString(name: GLenum) -> *const u8;
    pub fn glGetError() -> GLenum;
    pub fn glGenTextures(n: GLsizei, t: *mut GLuint);
    pub fn glDeleteTextures(n: GLsizei, t: *const GLuint);
    pub fn glBindTexture(target: GLenum, t: GLuint);
    pub fn glActiveTexture(unit: GLenum);
    pub fn glTexStorage2D(target: GLenum, levels: GLsizei, ifmt: GLenum, w: GLsizei, h: GLsizei);
    pub fn glTexParameteri(target: GLenum, p: GLenum, v: GLint);
    pub fn glTexSubImage2D(target: GLenum, level: GLint, x: GLint, y: GLint, w: GLsizei, h: GLsizei, fmt: GLenum, ty: GLenum, data: *const c_void);
    pub fn glPixelStorei(p: GLenum, v: GLint);
    pub fn glGenBuffers(n: GLsizei, b: *mut GLuint);
    pub fn glBindBuffer(target: GLenum, b: GLuint);
    pub fn glBufferData(target: GLenum, size: isize, data: *const c_void, usage: GLenum);
    pub fn glMapBufferRange(target: GLenum, off: isize, len: isize, access: GLbitfield) -> *mut c_void;
    pub fn glGenFramebuffers(n: GLsizei, f: *mut GLuint);
    pub fn glBindFramebuffer(target: GLenum, f: GLuint);
    pub fn glFramebufferTexture2D(target: GLenum, att: GLenum, tt: GLenum, t: GLuint, level: GLint);
    pub fn glCheckFramebufferStatus(target: GLenum) -> GLenum;
    pub fn glViewport(x: GLint, y: GLint, w: GLsizei, h: GLsizei);
    pub fn glScissor(x: GLint, y: GLint, w: GLsizei, h: GLsizei);
    pub fn glClearColor(r: GLfloat, g: GLfloat, b: GLfloat, a: GLfloat);
    pub fn glClear(mask: GLbitfield);
    pub fn glEnable(cap: GLenum);
    pub fn glDisable(cap: GLenum);
    pub fn glBlendFunc(s: GLenum, d: GLenum);
    pub fn glCreateShader(kind: GLenum) -> GLuint;
    pub fn glShaderSource(s: GLuint, n: GLsizei, src: *const *const c_char, len: *const GLint);
    pub fn glCompileShader(s: GLuint);
    pub fn glGetShaderiv(s: GLuint, p: GLenum, v: *mut GLint);
    pub fn glGetShaderInfoLog(s: GLuint, max: GLsizei, len: *mut GLsizei, log: *mut c_char);
    pub fn glCreateProgram() -> GLuint;
    pub fn glAttachShader(p: GLuint, s: GLuint);
    pub fn glLinkProgram(p: GLuint);
    pub fn glGetProgramiv(p: GLuint, pn: GLenum, v: *mut GLint);
    pub fn glGetProgramInfoLog(p: GLuint, max: GLsizei, len: *mut GLsizei, log: *mut c_char);
    pub fn glUseProgram(p: GLuint);
    pub fn glGetUniformLocation(p: GLuint, name: *const c_char) -> GLint;
    pub fn glUniform1i(l: GLint, v: GLint);
    pub fn glUniform2f(l: GLint, a: GLfloat, b: GLfloat);
    pub fn glUniform4f(l: GLint, a: GLfloat, b: GLfloat, c: GLfloat, d: GLfloat);
    pub fn glGenVertexArrays(n: GLsizei, v: *mut GLuint);
    pub fn glBindVertexArray(v: GLuint);
    pub fn glDrawArrays(mode: GLenum, first: GLint, count: GLsizei);
    pub fn glReadPixels(x: GLint, y: GLint, w: GLsizei, h: GLsizei, fmt: GLenum, ty: GLenum, data: *mut c_void);
    pub fn glFenceSync(cond: GLenum, flags: GLbitfield) -> GLsync;
    pub fn glClientWaitSync(s: GLsync, flags: GLbitfield, timeout: u64) -> GLenum;
    pub fn glDeleteSync(s: GLsync);
    pub fn glFlush();
    pub fn glFinish();
}

/// `glBufferStorageEXT` (GL_EXT_buffer_storage), resolved at run time.
pub type PfnBufferStorage = unsafe extern "C" fn(target: GLenum, size: isize, data: *const c_void, flags: GLbitfield);

pub fn proc_addr(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { eglGetProcAddress(c.as_ptr()) }
}

pub fn gl_str(name: GLenum) -> String {
    let p = unsafe { glGetString(name) };
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p as *const c_char) }.to_string_lossy().into_owned()
}

fn shader(kind: GLenum, src: &str) -> Result<GLuint, String> {
    unsafe {
        let s = glCreateShader(kind);
        let c = CString::new(src).unwrap();
        let p = c.as_ptr();
        glShaderSource(s, 1, &p, std::ptr::null());
        glCompileShader(s);
        let mut ok = 0;
        glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut buf = vec![0u8; 2048];
            let mut n = 0;
            glGetShaderInfoLog(s, buf.len() as i32, &mut n, buf.as_mut_ptr() as *mut c_char);
            return Err(format!("shader compile: {}", String::from_utf8_lossy(&buf[..n.max(0) as usize])));
        }
        Ok(s)
    }
}

pub fn program(vs: &str, fs: &str) -> Result<GLuint, String> {
    unsafe {
        let p = glCreateProgram();
        glAttachShader(p, shader(GL_VERTEX_SHADER, vs)?);
        glAttachShader(p, shader(GL_FRAGMENT_SHADER, fs)?);
        glLinkProgram(p);
        let mut ok = 0;
        glGetProgramiv(p, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            let mut buf = vec![0u8; 2048];
            let mut n = 0;
            glGetProgramInfoLog(p, buf.len() as i32, &mut n, buf.as_mut_ptr() as *mut c_char);
            return Err(format!("program link: {}", String::from_utf8_lossy(&buf[..n.max(0) as usize])));
        }
        Ok(p)
    }
}

pub fn uniform(p: GLuint, name: &str) -> GLint {
    let c = CString::new(name).unwrap();
    unsafe { glGetUniformLocation(p, c.as_ptr()) }
}

pub fn tex(ifmt: GLenum, w: i32, h: i32, filter: GLint) -> GLuint {
    unsafe {
        let mut t = 0;
        glGenTextures(1, &mut t);
        glBindTexture(GL_TEXTURE_2D, t);
        glTexStorage2D(GL_TEXTURE_2D, 1, ifmt, w, h);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        t
    }
}
