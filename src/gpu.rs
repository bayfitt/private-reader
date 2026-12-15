//! Native EGL + GLES3. Only glyph coverage is rasterized on the CPU; all reader
//! compositing and text painting uses the atlas shader and batched GPU triangles.
use crate::{Fonts, Result, Scene};
use std::collections::HashMap;
#[cfg(not(target_os = "windows"))]
mod egl {
    use super::*;
    use std::{
        ffi::{c_char, c_void, CString},
        ptr,
    };
    pub(super) type P = *mut c_void;
    #[link(name = "EGL")]
    unsafe extern "C" {
        fn eglGetDisplay(native: P) -> P;
        fn eglInitialize(d: P, major: *mut i32, minor: *mut i32) -> u32;
        fn eglBindAPI(api: u32) -> u32;
        fn eglChooseConfig(
            d: P,
            attrs: *const i32,
            configs: *mut P,
            n: i32,
            count: *mut i32,
        ) -> u32;
        #[cfg(target_os = "android")]
        fn eglGetConfigAttrib(d: P, c: P, attr: i32, value: *mut i32) -> u32;
        fn eglCreateWindowSurface(d: P, c: P, window: P, attrs: *const i32) -> P;
        fn eglCreatePbufferSurface(d: P, c: P, attrs: *const i32) -> P;
        fn eglCreateContext(d: P, c: P, share: P, attrs: *const i32) -> P;
        fn eglMakeCurrent(d: P, draw: P, read: P, ctx: P) -> u32;
        fn eglSwapInterval(d: P, i: i32) -> u32;
        fn eglSwapBuffers(d: P, s: P) -> u32;
        pub(super) fn eglGetProcAddress(name: *const c_char) -> Option<unsafe extern "C" fn()>;
        fn eglDestroySurface(d: P, s: P) -> u32;
        fn eglDestroyContext(d: P, c: P) -> u32;
        fn eglTerminate(d: P) -> u32;
        fn eglGetError() -> u32;
    }
    #[cfg_attr(target_os = "android", link(name = "GLESv3"))]
    #[cfg_attr(not(target_os = "android"), link(name = "GLESv2"))]
    unsafe extern "C" {
        pub(super) fn glGetString(p: u32) -> *const u8;
        pub(super) fn glGetStringi(p: u32, index: u32) -> *const u8;
        pub(super) fn glGetIntegerv(p: u32, v: *mut i32);
        pub(super) fn glGetError() -> u32;
        pub(super) fn glCreateShader(t: u32) -> u32;
        pub(super) fn glShaderSource(s: u32, n: i32, src: *const *const c_char, len: *const i32);
        pub(super) fn glCompileShader(s: u32);
        pub(super) fn glGetShaderiv(s: u32, p: u32, v: *mut i32);
        pub(super) fn glGetShaderInfoLog(s: u32, n: i32, len: *mut i32, out: *mut c_char);
        pub(super) fn glDeleteShader(s: u32);
        pub(super) fn glCreateProgram() -> u32;
        pub(super) fn glAttachShader(p: u32, s: u32);
        pub(super) fn glLinkProgram(p: u32);
        pub(super) fn glGetProgramiv(p: u32, n: u32, v: *mut i32);
        pub(super) fn glGetProgramInfoLog(p: u32, n: i32, len: *mut i32, out: *mut c_char);
        pub(super) fn glDeleteProgram(p: u32);
        pub(super) fn glUseProgram(p: u32);
        pub(super) fn glGetUniformLocation(p: u32, n: *const c_char) -> i32;
        pub(super) fn glUniform2f(l: i32, x: f32, y: f32);
        pub(super) fn glUniform4f(l: i32, x: f32, y: f32, z: f32, w: f32);
        pub(super) fn glUniform1i(l: i32, x: i32);
        pub(super) fn glGenTextures(n: i32, v: *mut u32);
        pub(super) fn glDeleteTextures(n: i32, v: *const u32);
        pub(super) fn glActiveTexture(t: u32);
        pub(super) fn glBindTexture(t: u32, v: u32);
        pub(super) fn glTexParameteri(t: u32, p: u32, v: i32);
        pub(super) fn glPixelStorei(p: u32, v: i32);
        pub(super) fn glTexImage2D(
            t: u32,
            level: i32,
            format: i32,
            w: i32,
            h: i32,
            border: i32,
            fmt: u32,
            ty: u32,
            data: *const c_void,
        );
        pub(super) fn glTexSubImage2D(
            t: u32,
            l: i32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            fmt: u32,
            ty: u32,
            data: *const c_void,
        );
        pub(super) fn glGenVertexArrays(n: i32, a: *mut u32);
        pub(super) fn glBindVertexArray(a: u32);
        pub(super) fn glDeleteVertexArrays(n: i32, a: *const u32);
        pub(super) fn glGenBuffers(n: i32, b: *mut u32);
        pub(super) fn glBindBuffer(t: u32, b: u32);
        pub(super) fn glBufferData(t: u32, n: isize, p: *const c_void, usage: u32);
        pub(super) fn glDeleteBuffers(n: i32, b: *const u32);
        pub(super) fn glEnableVertexAttribArray(i: u32);
        pub(super) fn glVertexAttribPointer(
            i: u32,
            n: i32,
            ty: u32,
            norm: u8,
            stride: i32,
            p: *const c_void,
        );
        pub(super) fn glViewport(x: i32, y: i32, w: i32, h: i32);
        pub(super) fn glClearColor(r: f32, g: f32, b: f32, a: f32);
        pub(super) fn glClear(mask: u32);
        pub(super) fn glEnable(cap: u32);
        pub(super) fn glBlendFunc(s: u32, d: u32);
        pub(super) fn glDrawArrays(mode: u32, first: i32, count: i32);
        pub(super) fn glReadPixels(
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            fmt: u32,
            ty: u32,
            data: *mut c_void,
        );
        pub(super) fn glFinish();
    }
    #[cfg(target_os = "android")]
    #[link(name = "android")]
    unsafe extern "C" {
        fn ANativeWindow_setBuffersGeometry(w: P, width: i32, height: i32, format: i32) -> i32;
    }
    const NONE: i32 = 0x3038;
    pub struct Egl {
        d: P,
        s: P,
        c: P,
    }
    impl Egl {
        pub unsafe fn create(window: Option<P>, width: i32, height: i32) -> Result<Self> {
            let d = eglGetDisplay(ptr::null_mut());
            if d.is_null() {
                return Err("EGL display unavailable".into());
            }
            let mut egl = Self {
                d,
                s: ptr::null_mut(),
                c: ptr::null_mut(),
            };
            if eglInitialize(d, ptr::null_mut(), ptr::null_mut()) == 0 || eglBindAPI(0x30a0) == 0 {
                return Err(format!("EGL initialize failed: {:x}", eglGetError()));
            }
            let attrs = [
                0x3024,
                8,
                0x3023,
                8,
                0x3022,
                8,
                0x3021,
                8,
                0x3040,
                0x40,
                0x3033,
                if window.is_some() { 4 } else { 1 },
                NONE,
            ];
            let mut config = ptr::null_mut();
            let mut count = 0;
            if eglChooseConfig(d, attrs.as_ptr(), &mut config, 1, &mut count) == 0 || count == 0 {
                return Err("OpenGL ES 3 EGL config unavailable".into());
            }
            egl.s = if let Some(w) = window {
                #[cfg(target_os = "android")]
                {
                    let mut format = 0;
                    eglGetConfigAttrib(d, config, 0x302e, &mut format);
                    if ANativeWindow_setBuffersGeometry(w, 0, 0, format) != 0 {
                        return Err("Native window format rejected".into());
                    }
                }
                eglCreateWindowSurface(d, config, w, [NONE].as_ptr())
            } else {
                eglCreatePbufferSurface(d, config, [0x3057, width, 0x3056, height, NONE].as_ptr())
            };
            if egl.s.is_null() {
                return Err(format!("EGL surface failed: {:x}", eglGetError()));
            }
            egl.c = eglCreateContext(d, config, ptr::null_mut(), [0x3098, 3, NONE].as_ptr());
            if egl.c.is_null() || eglMakeCurrent(d, egl.s, egl.s, egl.c) == 0 {
                return Err(format!("EGL ES3 context failed: {:x}", eglGetError()));
            }
            eglSwapInterval(d, 1);
            Ok(egl)
        }
        pub fn swap(&self) -> Result<()> {
            unsafe {
                if eglSwapBuffers(self.d, self.s) == 0 {
                    Err(format!("EGL swap failed: {:x}", eglGetError()))
                } else {
                    Ok(())
                }
            }
        }
    }
    impl Drop for Egl {
        fn drop(&mut self) {
            unsafe {
                if !self.d.is_null() {
                    eglMakeCurrent(self.d, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
                    if !self.c.is_null() {
                        eglDestroyContext(self.d, self.c);
                    }
                    if !self.s.is_null() {
                        eglDestroySurface(self.d, self.s);
                    }
                    eglTerminate(self.d);
                }
            }
        }
    }
    pub(super) unsafe fn shader(ty: u32, src: &str) -> Result<u32> {
        let s = glCreateShader(ty);
        let c = CString::new(src).unwrap();
        glShaderSource(s, 1, &c.as_ptr(), ptr::null());
        glCompileShader(s);
        let mut ok = 0;
        glGetShaderiv(s, 0x8b81, &mut ok);
        if ok == 0 {
            let mut out = vec![0u8; 2048];
            glGetShaderInfoLog(s, 2048, ptr::null_mut(), out.as_mut_ptr() as _);
            glDeleteShader(s);
            return Err(format!(
                "GLES shader: {}",
                String::from_utf8_lossy(&out).trim_end_matches('\0')
            ));
        }
        Ok(s)
    }
}
#[cfg(not(target_os = "windows"))]
pub use egl::Egl;

#[derive(Clone, Copy, Debug)]
pub struct AtlasGlyph {
    pub u: f32,
    pub v: f32,
    pub w: f32,
    pub h: f32,
    pub xmin: f32,
    pub top: f32,
}
pub struct Atlas {
    pub side: usize,
    pub pixels: Vec<u8>,
    x: usize,
    y: usize,
    shelf: usize,
    dirty: Option<[usize; 4]>,
    pub entries: HashMap<(usize, u16, u32), AtlasGlyph>,
}
impl Atlas {
    pub fn new(side: usize) -> Self {
        let mut pixels = vec![0; side * side];
        pixels[0] = 255;
        Self {
            side,
            pixels,
            x: 2,
            y: 2,
            shelf: 0,
            dirty: Some([0, 0, 1, 1]),
            entries: HashMap::new(),
        }
    }
    /// The bounding rectangle of the most recently inserted raster glyphs.
    pub fn take_dirty(&mut self) -> Option<[usize; 4]> {
        self.dirty
            .take()
            .map(|[left, top, right, bottom]| [left, top, right - left, bottom - top])
    }

    pub fn insert(
        &mut self,
        fonts: &Fonts,
        font: usize,
        gid: u16,
        size: f32,
    ) -> Result<(AtlasGlyph, bool)> {
        let key = (font, gid, size.to_bits());
        if let Some(g) = self.entries.get(&key) {
            return Ok((*g, false));
        }
        if font >= fonts.0.len() || gid == 0 {
            return Err("Invalid atlas glyph identity".into());
        }
        let (m, pixels) = fonts.0[font].raster()?.rasterize_indexed(gid, size);
        if m.width + 4 > self.side || m.height + 4 > self.side {
            return Err("Glyph exceeds atlas limits".into());
        }
        if self.x + m.width + 2 > self.side {
            self.x = 2;
            self.y += self.shelf + 2;
            self.shelf = 0
        }
        if self.y + m.height + 2 > self.side {
            return Err("GPU atlas capacity reached; reduce text size".into());
        }
        let g = AtlasGlyph {
            u: self.x as f32 / self.side as f32,
            v: self.y as f32 / self.side as f32,
            w: m.width as f32,
            h: m.height as f32,
            xmin: m.xmin as f32,
            top: -(m.ymin as f32) - m.height as f32,
        };
        for row in 0..m.height {
            let at = (self.y + row) * self.side + self.x;
            self.pixels[at..at + m.width]
                .copy_from_slice(&pixels[row * m.width..(row + 1) * m.width]);
        }
        if m.width > 0 && m.height > 0 {
            let [x, y, right, bottom] = self.dirty.unwrap_or([self.x, self.y, self.x, self.y]);
            self.dirty = Some([
                x.min(self.x),
                y.min(self.y),
                right.max(self.x + m.width),
                bottom.max(self.y + m.height),
            ]);
        }
        self.x += m.width + 2;
        self.shelf = self.shelf.max(m.height);
        self.entries.insert(key, g);
        Ok((g, true))
    }
}
fn quad(out: &mut Vec<f32>, xy: [f32; 4], uv: [f32; 4], color: [f32; 4]) {
    let [x, y, w, h] = xy;
    let [u, v, uw, vh] = uv;
    for (a, b, c, d) in [
        (x, y, u, v),
        (x + w, y, u + uw, v),
        (x, y + h, u, v + vh),
        (x, y + h, u, v + vh),
        (x + w, y, u + uw, v),
        (x + w, y + h, u + uw, v + vh),
    ] {
        out.extend_from_slice(&[a, b, c, d, color[0], color[1], color[2], color[3]])
    }
}
pub fn vertices(scene: &Scene, fonts: &Fonts, atlas: &mut Atlas) -> Result<(Vec<f32>, bool)> {
    let (out, dirty, _) = build_vertices(scene, fonts, atlas, false)?;
    Ok((out, dirty))
}

fn build_vertices(
    scene: &Scene,
    fonts: &Fonts,
    atlas: &mut Atlas,
    retained: bool,
) -> Result<(Vec<f32>, bool, usize)> {
    let mut out = Vec::new();
    let mut dirty = false;
    let mut moving = 0;
    let side = atlas.side as f32;
    for (body, items, clip_top, transform) in [
        (
            true,
            &scene.text,
            if retained { f32::MIN } else { scene.clip_top },
            scene.body_transform,
        ),
        (false, &scene.overlay, 0., None),
    ] {
        // For a moving page the opaque header covers the body, including
        // glyphs entering from above. Headings always stay in screen space.
        // Non-retained scenes keep their normal highlight/clip ordering.
        if body != retained {
            for (rect, color) in &scene.rects {
                quad(&mut out, *rect, [0.5 / side, 0.5 / side, 0., 0.], *color)
            }
        }
        let [zoom, pan_x, pan_y, head] = transform.unwrap_or([1., 0., 0., 0.]);
        for placed in items {
            for glyph in &placed.shape.glyphs {
                if placed.shape.font_digest != fonts.0[placed.shape.font].hash {
                    return Err("Glyph plan / raster font digest mismatch".into());
                }
                let (g, new) = atlas.insert(fonts, glyph.font, glyph.gid, placed.shape.size)?;
                dirty |= new;
                if g.w == 0. || g.h == 0. {
                    continue;
                }
                let y = head + (placed.baseline + glyph.y + g.top - head) * zoom + pan_y;
                let clipped = (clip_top - y).clamp(0., g.h * zoom);
                if clipped >= g.h * zoom {
                    continue;
                }
                quad(
                    &mut out,
                    [
                        (placed.x + (glyph.x + g.xmin) * placed.scale_x) * zoom + pan_x,
                        y + clipped,
                        g.w * placed.scale_x * zoom,
                        g.h * zoom - clipped,
                    ],
                    [
                        g.u,
                        g.v + clipped / zoom / side,
                        g.w / side,
                        (g.h - clipped / zoom) / side,
                    ],
                    placed.color,
                )
            }
        }
        if body && retained {
            moving = out.len() / 8;
        }
    }
    Ok((out, dirty, moving))
}
#[cfg(not(target_os = "windows"))]
#[path = "gpu/timer.rs"]
mod timer;

#[cfg(not(target_os = "windows"))]
mod gles {
    use super::egl::*;
    use super::timer::TimerQueries;
    use super::*;
    use std::{
        ffi::{c_void, CStr},
        ptr,
        time::Instant,
    };

    pub struct Gpu {
        program: u32,
        texture: u32,
        vao: u32,
        vbo: u32,
        view: i32,
        motion: i32,
        // Total vertices, body vertices and paper in the current VBO.
        retained: Option<(usize, usize, [f32; 4])>,
        pub atlas: Atlas,
        pub renderer: String,
        pub version: String,
        timer: TimerQueries,
        upload_bytes: u64,
        atlas_resets: u64,
    }
    impl Gpu {
        pub fn new() -> Result<Self> {
            unsafe {
                let get = |n| {
                    let p = glGetString(n);
                    if p.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(p as _).to_string_lossy().into_owned()
                    }
                };
                let version = get(0x1f02);
                if !version.starts_with("OpenGL ES 3") {
                    return Err(format!("GLES3 required; reported {version}"));
                }
                let vs = shader(
                    0x8b31,
                    "#version 300 es
layout(location=0) in vec2 pos;
layout(location=1) in vec2 uv;
layout(location=2) in vec4 color;
uniform vec2 view;
uniform vec4 motion;
out vec2 tex;
out vec4 ink;
void main() {
    vec2 p = gl_VertexID < int(motion.w) ? pos * motion.z + motion.xy : pos;
    gl_Position=vec4(p.x*2.0/view.x-1.0,1.0-p.y*2.0/view.y,0.0,1.0);
    tex=uv;
    ink=color;
}",
                )?;
                let fs=shader(0x8b30,"#version 300 es\nprecision highp float;in vec2 tex;in vec4 ink;uniform sampler2D atlas;out vec4 frag;void main(){frag=vec4(ink.rgb,ink.a*texture(atlas,tex).r);}")?;
                let program = glCreateProgram();
                glAttachShader(program, vs);
                glAttachShader(program, fs);
                glLinkProgram(program);
                glDeleteShader(vs);
                glDeleteShader(fs);
                let mut linked = 0;
                glGetProgramiv(program, 0x8b82, &mut linked);
                if linked == 0 {
                    let mut b = vec![0u8; 2048];
                    glGetProgramInfoLog(program, 2048, ptr::null_mut(), b.as_mut_ptr() as _);
                    glDeleteProgram(program);
                    return Err(format!("GLES link {}", String::from_utf8_lossy(&b)));
                }
                let mut max = 0;
                glGetIntegerv(0x0d33, &mut max);
                let side = 2048usize.min(max as usize);
                if side < 1024 {
                    return Err("Insufficient GLES atlas size".into());
                }
                let mut texture = 0;
                glGenTextures(1, &mut texture);
                glActiveTexture(0x84c0);
                glBindTexture(0x0de1, texture);
                glTexParameteri(0x0de1, 0x2801, 0x2601);
                glTexParameteri(0x0de1, 0x2800, 0x2601);
                glTexParameteri(0x0de1, 0x2802, 0x812f);
                glTexParameteri(0x0de1, 0x2803, 0x812f);
                glPixelStorei(0x0cf5, 1);
                let atlas = Atlas::new(side);
                glTexImage2D(
                    0x0de1,
                    0,
                    0x8229,
                    side as i32,
                    side as i32,
                    0,
                    0x1903,
                    0x1401,
                    atlas.pixels.as_ptr() as _,
                );
                let (mut vao, mut vbo) = (0, 0);
                glGenVertexArrays(1, &mut vao);
                glBindVertexArray(vao);
                glGenBuffers(1, &mut vbo);
                glBindBuffer(0x8892, vbo);
                for (i, n, offset) in [(0, 2, 0), (1, 2, 8), (2, 4, 16)] {
                    glEnableVertexAttribArray(i);
                    glVertexAttribPointer(i, n, 0x1406, 0, 32, offset as *const c_void)
                }
                glUseProgram(program);
                let view = glGetUniformLocation(program, c"view".as_ptr());
                let motion = glGetUniformLocation(program, c"motion".as_ptr());
                glUniform1i(glGetUniformLocation(program, c"atlas".as_ptr()), 0);
                let error = glGetError();
                if error != 0 {
                    return Err(format!("GLES init error {error:x}"));
                }
                let timer = TimerQueries::new();
                Ok(Self {
                    program,
                    texture,
                    vao,
                    vbo,
                    view,
                    motion,
                    retained: None,
                    atlas,
                    renderer: get(0x1f01),
                    version,
                    timer,
                    upload_bytes: (side as u64).saturating_mul(side as u64),
                    atlas_resets: 0,
                })
            }
        }
        /// Whether this GLES context exposes a usable disjoint timer query.
        pub fn timer_supported(&self) -> bool {
            self.timer.supported()
        }
        /// Takes the latest completed GPU elapsed-time sample, if one was polled.
        /// Samples are collected only during draws, at most once per second.
        pub fn take_gpu_ns(&mut self) -> Option<u64> {
            self.timer.take_latest()
        }
        /// Bytes submitted to GL for atlas storage/uploads and streamed vertices.
        pub fn upload_bytes(&self) -> u64 {
            self.upload_bytes
        }
        /// Number of atlas clears/rebuilds since this GLES context was created.
        pub fn atlas_resets(&self) -> u64 {
            self.atlas_resets
        }
        pub fn clear_atlas(&mut self) {
            self.retained = None;
            self.atlas = Atlas::new(self.atlas.side);
            unsafe {
                glBindTexture(0x0de1, self.texture);
                glTexSubImage2D(
                    0x0de1,
                    0,
                    0,
                    0,
                    self.atlas.side as _,
                    self.atlas.side as _,
                    0x1903,
                    0x1401,
                    self.atlas.pixels.as_ptr() as _,
                );
            }
            let bytes = (self.atlas.side as u64).saturating_mul(self.atlas.side as u64);
            self.upload_bytes = self.upload_bytes.saturating_add(bytes);
            self.atlas_resets = self.atlas_resets.saturating_add(1);
            self.atlas.take_dirty();
        }
        pub fn draw(
            &mut self,
            scene: &Scene,
            fonts: &Fonts,
            width: i32,
            height: i32,
        ) -> Result<usize> {
            self.submit(Some(scene), fonts, width, height, None)
        }
        #[cfg(any(test, target_os = "android"))]
        pub(crate) fn draw_page(
            &mut self,
            scene: Option<&Scene>,
            fonts: &Fonts,
            width: i32,
            height: i32,
            motion: [f32; 3],
        ) -> Result<usize> {
            self.submit(scene, fonts, width, height, Some(motion))
        }
        fn submit(
            &mut self,
            scene: Option<&Scene>,
            fonts: &Fonts,
            width: i32,
            height: i32,
            motion: Option<[f32; 3]>,
        ) -> Result<usize> {
            let mut data = None;
            let mut dirty = false;
            let retain = motion.is_some();
            let (count, moving, paper) = if let Some(scene) = scene {
                self.retained = None;
                let (verts, changed, moving) =
                    match build_vertices(scene, fonts, &mut self.atlas, retain) {
                        Err(error) if error.starts_with("GPU atlas capacity reached") => {
                            // Rebuild only visible glyphs; accumulated chapter glyphs at a
                            // large zoom must not force a surface/context recreation.
                            self.clear_atlas();
                            build_vertices(scene, fonts, &mut self.atlas, retain)?
                        }
                        result => result?,
                    };
                let count = verts.len() / 8;
                if count > 1 << 24 {
                    return Err("GLES glyph buffer too large".into());
                }
                data = Some(verts);
                dirty = changed;
                (count, moving, scene.background)
            } else {
                self.retained
                    .ok_or("GLES glyph buffer no longer available")?
            };
            let [dx, dy, scale] = motion.unwrap_or([0., 0., 1.]);
            self.timer.poll_completed();
            let sample_timer = self.timer.begin_if_due(Instant::now());
            unsafe {
                glViewport(0, 0, width, height);
                glClearColor(paper[0], paper[1], paper[2], 1.);
                glClear(0x4000);
                glUseProgram(self.program);
                glUniform2f(self.view, width as f32, height as f32);
                glUniform4f(self.motion, dx, dy, scale, moving as f32);
                glActiveTexture(0x84c0);
                glBindTexture(0x0de1, self.texture);
                if dirty {
                    if let Some([x, y, w, h]) = self.atlas.take_dirty() {
                        glPixelStorei(0x0cf2, self.atlas.side as _);
                        glTexSubImage2D(
                            0x0de1,
                            0,
                            x as _,
                            y as _,
                            w as _,
                            h as _,
                            0x1903,
                            0x1401,
                            self.atlas.pixels.as_ptr().add(y * self.atlas.side + x) as _,
                        );
                        self.upload_bytes = self
                            .upload_bytes
                            .saturating_add((w as u64).saturating_mul(h as u64));
                        glPixelStorei(0x0cf2, 0);
                    }
                }
                glBindVertexArray(self.vao);
                if let Some(verts) = data {
                    glBindBuffer(0x8892, self.vbo);
                    glBufferData(0x8892, (verts.len() * 4) as _, verts.as_ptr() as _, 0x88e8);
                    self.upload_bytes = self.upload_bytes.saturating_add(verts.len() as u64 * 4);
                }
                glEnable(0x0be2);
                glBlendFunc(0x0302, 0x0303);
                glDrawArrays(0x0004, 0, count as i32);
                let err = glGetError();
                self.timer.end_sample(sample_timer);
                if err != 0 {
                    self.retained = None;
                    return Err(format!("GLES draw error {err:x}"));
                }
            }
            self.retained = retain.then_some((count, moving, paper));
            Ok(count)
        }
        pub fn read_rgba(&self, w: i32, h: i32) -> Result<Vec<u8>> {
            let mut bytes = vec![0u8; w as usize * h as usize * 4];
            unsafe {
                glFinish();
                glReadPixels(0, 0, w, h, 0x1908, 0x1401, bytes.as_mut_ptr() as _);
                if glGetError() != 0 {
                    return Err("GLES readback failed".into());
                }
            }
            Ok(bytes)
        }
    }
    impl Drop for Gpu {
        fn drop(&mut self) {
            unsafe {
                glDeleteBuffers(1, &self.vbo);
                glDeleteVertexArrays(1, &self.vao);
                glDeleteTextures(1, &self.texture);
                glDeleteProgram(self.program);
            }
        }
    }
}
#[cfg(not(target_os = "windows"))]
pub use gles::Gpu;
