// SPDX-License-Identifier: GPL-3.0-only
//! GL resources on the render thread: the persistent canvas (RGBA8 texture + FBO), NV12/BGRA staging
//! textures, the PBO ring, and the draws that apply rects and present the canvas.
use super::font::Image;
use super::gles::*;
use std::ffi::c_void;

const VS: &str = "#version 300 es
uniform vec4 r; // NDC: x0, y0 (top), x1, y1 (bottom)
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = p;
    gl_Position = vec4(mix(r.x, r.z, p.x), mix(r.y, r.w, p.y), 0.0, 1.0);
}";

// NV12 -> RGB, BT.709 full range, chroma centred on 128 (PROTOCOL.md §6.3). Luma is fetched exactly;
// chroma is sampled bilinearly at the luma position (centre siting: chroma texel k sits at luma 2k+1),
// clamped to this rect's chroma so neighbouring stale staging data never bleeds in.
const FS_NV12: &str = "#version 300 es
precision highp float;
uniform sampler2D ty;
uniform sampler2D tuv;
uniform vec2 org;   // rect origin on the canvas (px)
uniform vec2 wh;    // rect size (px)
uniform vec2 uvsz;  // chroma staging texture size (texels)
out vec4 o;
void main() {
    vec2 l = gl_FragCoord.xy - org;
    float y = texelFetch(ty, ivec2(l), 0).r;
    vec2 c = clamp(l * 0.5, vec2(0.5), wh * 0.5 - 0.5);
    vec2 cc = texture(tuv, c / uvsz).rg - 128.0 / 255.0;
    float r = y + 1.5748 * cc.y;
    float b = y + 1.8556 * cc.x;
    float g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    o = vec4(clamp(vec3(r, g, b), 0.0, 1.0), 1.0);
}";

// BGRA rect uploaded as RGBA bytes: swizzle back, ignore alpha.
const FS_BGRA: &str = "#version 300 es
precision highp float;
uniform sampler2D tb;
uniform vec2 org;
out vec4 o;
void main() {
    vec4 t = texelFetch(tb, ivec2(gl_FragCoord.xy - org), 0);
    o = vec4(t.b, t.g, t.r, 1.0);
}";

const FS_TEX: &str = "#version 300 es
precision highp float;
uniform sampler2D t;
in vec2 uv;
out vec4 o;
void main() { o = texture(t, uv); }";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt { Nv12, Bgra }

#[derive(Clone, Copy, Debug)]
/// One rect to upload: `off` is a PBO offset (`pbo`) or an offset into the client buffer passed to `apply`.
pub struct RectUp { pub fmt: Fmt, pub x: u32, pub y: u32, pub w: u32, pub h: u32, pub off: usize, pub pbo: bool }

pub struct Gpu {
    pub w: i32,
    pub h: i32,
    canvas: GLuint,
    fbo: GLuint,
    ty: GLuint,
    tuv: GLuint,
    tb: GLuint,
    p_nv12: GLuint,
    p_bgra: GLuint,
    p_tex: GLuint,
    u_nv12: (GLint, GLint, GLint, GLint),
    u_bgra: (GLint, GLint),
    u_tex: GLint,
    pub pbo: GLuint,
    /// Persistently mapped PBO (GL_EXT_buffer_storage), or null when unavailable.
    pub ring_ptr: *mut u8,
    image: Option<(GLuint, usize, usize)>,
    /// The control strip, drawn above everything when shown.
    strip: Option<(GLuint, usize, usize)>,
}

impl Gpu {
    pub fn new(w: i32, h: i32, ring_size: usize) -> Result<Self, String> {
        unsafe {
            let p_nv12 = program(VS, FS_NV12)?;
            let p_bgra = program(VS, FS_BGRA)?;
            let p_tex = program(VS, FS_TEX)?;
            let mut vao = 0;
            glGenVertexArrays(1, &mut vao);
            glBindVertexArray(vao);
            let canvas = tex(GL_RGBA8, w, h, GL_NEAREST);
            let mut fbo = 0;
            glGenFramebuffers(1, &mut fbo);
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, canvas, 0);
            if glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE { return Err("canvas framebuffer incomplete".into()); }
            glClearColor(0.0, 0.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            let ty = tex(GL_R8, w, h, GL_NEAREST);
            let tuv = tex(GL_RG8, w / 2, h / 2, GL_LINEAR);
            let tb = tex(GL_RGBA8, w, h, GL_NEAREST);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glPixelStorei(GL_PACK_ALIGNMENT, 1);
            glUseProgram(p_nv12);
            glUniform1i(uniform(p_nv12, "ty"), 0);
            glUniform1i(uniform(p_nv12, "tuv"), 1);
            let u_nv12 = (uniform(p_nv12, "r"), uniform(p_nv12, "org"), uniform(p_nv12, "wh"), uniform(p_nv12, "uvsz"));
            glUniform2f(u_nv12.3, (w / 2) as f32, (h / 2) as f32);
            glUniform4f(u_nv12.0, -1.0, -1.0, 1.0, 1.0);
            glUseProgram(p_bgra);
            glUniform1i(uniform(p_bgra, "tb"), 2);
            let u_bgra = (uniform(p_bgra, "r"), uniform(p_bgra, "org"));
            glUniform4f(u_bgra.0, -1.0, -1.0, 1.0, 1.0);
            glUseProgram(p_tex);
            glUniform1i(uniform(p_tex, "t"), 3);
            let u_tex = uniform(p_tex, "r");

            // PBO ring: one persistently mapped, coherent buffer the frame thread writes into directly.
            let mut pbo = 0;
            let mut ring_ptr = std::ptr::null_mut();
            let exts = gl_str(GL_EXTENSIONS);
            let bs = proc_addr("glBufferStorageEXT");
            if exts.split(' ').any(|e| e == "GL_EXT_buffer_storage") && !bs.is_null() {
                let buffer_storage: PfnBufferStorage = std::mem::transmute(bs);
                glGenBuffers(1, &mut pbo);
                glBindBuffer(GL_PIXEL_UNPACK_BUFFER, pbo);
                let fl = GL_MAP_WRITE_BIT | GL_MAP_PERSISTENT_BIT_EXT | GL_MAP_COHERENT_BIT_EXT;
                buffer_storage(GL_PIXEL_UNPACK_BUFFER, ring_size as isize, std::ptr::null(), fl);
                ring_ptr = glMapBufferRange(GL_PIXEL_UNPACK_BUFFER, 0, ring_size as isize, fl) as *mut u8;
                glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
                if ring_ptr.is_null() { log::warn!("persistent PBO map failed (GL error {:#x}); uploading from client memory", glGetError()); }
            } else {
                log::warn!("GL_EXT_buffer_storage missing; uploading from client memory");
            }
            let e = glGetError();
            if e != GL_NO_ERROR { return Err(format!("GL init error {e:#x}")); }
            Ok(Self { w, h, canvas, fbo, ty, tuv, tb, p_nv12, p_bgra, p_tex, u_nv12, u_bgra, u_tex, pbo, ring_ptr, image: None, strip: None })
        }
    }

    pub fn clear_canvas(&self) {
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo);
            glViewport(0, 0, self.w, self.h);
            glClearColor(0.0, 0.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
        }
    }

    /// Apply one frame's rects to the canvas. Each rect reads from the PBO ring or from `base` (client memory).
    pub fn apply(&self, rects: &[RectUp], base: *const u8) {
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo);
            for r in rects {
                let from_pbo = r.pbo;
                glBindBuffer(GL_PIXEL_UNPACK_BUFFER, if from_pbo { self.pbo } else { 0 });
                let src = |o: usize| -> *const c_void { if from_pbo { o as *const c_void } else { base.add(o) as *const c_void } };
                let (w, h) = (r.w as i32, r.h as i32);
                match r.fmt {
                    Fmt::Nv12 => {
                        glActiveTexture(GL_TEXTURE0);
                        glBindTexture(GL_TEXTURE_2D, self.ty);
                        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, GL_RED, GL_UNSIGNED_BYTE, src(r.off));
                        glActiveTexture(GL_TEXTURE0 + 1);
                        glBindTexture(GL_TEXTURE_2D, self.tuv);
                        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w / 2, h / 2, GL_RG, GL_UNSIGNED_BYTE, src(r.off + (r.w * r.h) as usize));
                        glUseProgram(self.p_nv12);
                        glUniform2f(self.u_nv12.1, r.x as f32, r.y as f32);
                        glUniform2f(self.u_nv12.2, w as f32, h as f32);
                    }
                    Fmt::Bgra => {
                        glActiveTexture(GL_TEXTURE0 + 2);
                        glBindTexture(GL_TEXTURE_2D, self.tb);
                        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, src(r.off));
                        glUseProgram(self.p_bgra);
                        glUniform2f(self.u_bgra.1, r.x as f32, r.y as f32);
                    }
                }
                // Canvas row 0 is the top row of the picture, so canvas y maps straight to FBO y.
                glViewport(r.x as i32, r.y as i32, w, h);
                glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            }
            glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
        }
    }

    /// Replace the overlay/screen image.
    pub fn set_image(&mut self, im: &Image) {
        unsafe {
            if let Some((t, _, _)) = self.image.take() { glDeleteTextures(1, &t); }
            let t = tex(GL_RGBA8, im.w as i32, im.h as i32, GL_NEAREST);
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, im.w as i32, im.h as i32, GL_RGBA, GL_UNSIGNED_BYTE, im.px.as_ptr() as *const c_void);
            self.image = Some((t, im.w, im.h));
        }
    }
    pub fn image_size(&self) -> Option<(usize, usize)> { self.image.map(|(_, w, h)| (w, h)) }
    /// Replace the control strip image.
    pub fn set_strip(&mut self, im: &Image) {
        unsafe {
            if let Some((t, _, _)) = self.strip.take() { glDeleteTextures(1, &t); }
            let t = tex(GL_RGBA8, im.w as i32, im.h as i32, GL_NEAREST);
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, im.w as i32, im.h as i32, GL_RGBA, GL_UNSIGNED_BYTE, im.px.as_ptr() as *const c_void);
            self.strip = Some((t, im.w, im.h));
        }
    }

    fn quad(&self, t: GLuint, win: (i32, i32), x: i32, y: i32, w: i32, h: i32) {
        let (ww, wh) = (win.0 as f32, win.1 as f32);
        unsafe {
            glUseProgram(self.p_tex);
            glActiveTexture(GL_TEXTURE0 + 3);
            glBindTexture(GL_TEXTURE_2D, t);
            glUniform4f(self.u_tex, x as f32 / ww * 2.0 - 1.0, 1.0 - y as f32 / wh * 2.0, (x + w) as f32 / ww * 2.0 - 1.0, 1.0 - (y + h) as f32 / wh * 2.0);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
    }

    /// Draw the window: the canvas (or a solid background) and optionally the image at (x, y) (top-left, px).
    pub fn draw_window(&self, win: (i32, i32), show_canvas: bool, bg: [f32; 3], image_at: Option<(i32, i32)>, strip: bool) {
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, win.0, win.1);
            if show_canvas {
                self.quad(self.canvas, win, 0, 0, win.0, win.1);
            } else {
                glClearColor(bg[0], bg[1], bg[2], 1.0);
                glClear(GL_COLOR_BUFFER_BIT);
            }
            if let (Some((x, y)), Some((t, w, h))) = (image_at, self.image) {
                glEnable(GL_BLEND);
                glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                self.quad(t, win, x, y, w as i32, h as i32);
                glDisable(GL_BLEND);
            }
            if let (true, Some((t, w, h))) = (strip, self.strip) {
                glEnable(GL_BLEND);
                glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
                self.quad(t, win, 0, 0, w as i32, h as i32);
                glDisable(GL_BLEND);
            }
        }
    }

    /// Read a crop of the canvas as RGB rows, top to bottom.
    pub fn read_canvas(&self, x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo);
            glReadPixels(x, y, w, h, GL_RGBA, GL_UNSIGNED_BYTE, rgba.as_mut_ptr() as *mut c_void);
        }
        rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
    }

    /// Read the window back buffer, downscaled by `div` (nearest), as RGB rows top to bottom.
    pub fn read_window(&self, win: (i32, i32), div: usize) -> (usize, usize, Vec<u8>) {
        let (w, h) = (win.0 as usize, win.1 as usize);
        let mut rgba = vec![0u8; w * h * 4];
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glReadPixels(0, 0, w as i32, h as i32, GL_RGBA, GL_UNSIGNED_BYTE, rgba.as_mut_ptr() as *mut c_void);
        }
        let (ow, oh) = (w / div, h / div);
        let mut out = Vec::with_capacity(ow * oh * 3);
        for oy in 0..oh {
            let sy = h - 1 - oy * div; // GL rows are bottom-up
            for ox in 0..ow { let i = (sy * w + ox * div) * 4; out.extend_from_slice(&rgba[i..i + 3]); }
        }
        (ow, oh, out)
    }
}
