//! Software rasteriser and Win32 layered-window runner for the egui window. Draws egui meshes straight into a 32-bit
//! premultiplied BGRA DIB section and presents it with UpdateLayeredWindow, avoiding the OpenGL driver stack.

use std::collections::BTreeMap;

use egui::epaint::{ClippedPrimitive, ImageData, Primitive, TextureId, Vertex, WHITE_UV};
use egui::{Color32, Pos2, TexturesDelta};

enum TexturePixels {
    Alpha(Vec<u8>),
    Rgba(Vec<Color32>),
}

struct Texture {
    width: usize,
    height: usize,
    pixels: TexturePixels,
}

impl Texture {
    fn from_slice(width: usize, height: usize, pixels: &[Color32]) -> Self {
        let alpha_only = pixels
            .iter()
            .all(|c| c.r() == c.a() && c.g() == c.a() && c.b() == c.a());
        let data = if alpha_only {
            TexturePixels::Alpha(pixels.iter().map(Color32::a).collect())
        } else {
            TexturePixels::Rgba(pixels.to_vec())
        };
        Self {
            width,
            height,
            pixels: data,
        }
    }

    fn patch(&mut self, px: usize, py: usize, iw: usize, ih: usize, src: &[Color32]) {
        if let TexturePixels::Alpha(alpha) = &self.pixels
            && !src.iter().all(|c| c.r() == c.a() && c.g() == c.a() && c.b() == c.a())
        {
            let upgraded = alpha
                .iter()
                .map(|&a| Color32::from_rgba_premultiplied(a, a, a, a))
                .collect();
            self.pixels = TexturePixels::Rgba(upgraded);
        }
        match &mut self.pixels {
            TexturePixels::Alpha(dst) => {
                for row in 0..ih {
                    let dst_start = (py + row) * self.width + px;
                    let src_start = row * iw;
                    for col in 0..iw {
                        dst[dst_start + col] = src[src_start + col].a();
                    }
                }
            }
            TexturePixels::Rgba(dst) => {
                for row in 0..ih {
                    let dst_start = (py + row) * self.width + px;
                    let src_start = row * iw;
                    dst[dst_start..dst_start + iw].copy_from_slice(&src[src_start..src_start + iw]);
                }
            }
        }
    }

    #[inline(always)]
    fn sample_alpha(&self, alpha: &[u8], u: f32, v: f32) -> u8 {
        let w = self.width as i32;
        let h = self.height as i32;
        if w == 0 || h == 0 {
            return 255;
        }
        let fx = (u * self.width as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let fy = (v * self.height as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let x0 = fx as i32;
        let y0 = fy as i32;
        let wx = ((fx - x0 as f32) * 256.0 + 0.5) as u32;
        let wy = ((fy - y0 as f32) * 256.0 + 0.5) as u32;
        let row0 = y0 as usize * self.width;
        if wx == 0 && wy == 0 {
            return alpha[row0 + x0 as usize];
        }
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let row1 = y1 as usize * self.width;
        let ix = 256 - wx;
        let iy = 256 - wy;
        let a00 = u32::from(alpha[row0 + x0 as usize]);
        let a10 = u32::from(alpha[row0 + x1 as usize]);
        let a01 = u32::from(alpha[row1 + x0 as usize]);
        let a11 = u32::from(alpha[row1 + x1 as usize]);
        ((a00 * (ix * iy) + a10 * (wx * iy) + a01 * (ix * wy) + a11 * (wx * wy) + 32768) >> 16) as u8
    }

    fn sample_rgba(&self, pixels: &[Color32], u: f32, v: f32) -> [u8; 4] {
        let w = self.width as i32;
        let h = self.height as i32;
        if w == 0 || h == 0 {
            return [255, 255, 255, 255];
        }
        let fx = (u * self.width as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let fy = (v * self.height as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let x0 = fx as i32;
        let y0 = fy as i32;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let wx = ((fx - x0 as f32) * 256.0 + 0.5) as u32;
        let wy = ((fy - y0 as f32) * 256.0 + 0.5) as u32;
        let ix = 256 - wx;
        let iy = 256 - wy;

        let row0 = y0 as usize * self.width;
        let row1 = y1 as usize * self.width;
        let c00 = pixels[row0 + x0 as usize].to_array();
        let c10 = pixels[row0 + x1 as usize].to_array();
        let c01 = pixels[row1 + x0 as usize].to_array();
        let c11 = pixels[row1 + x1 as usize].to_array();

        let w00 = ix * iy;
        let w10 = wx * iy;
        let w01 = ix * wy;
        let w11 = wx * wy;

        let blend = |i: usize| -> u8 {
            ((u32::from(c00[i]) * w00
                + u32::from(c10[i]) * w10
                + u32::from(c01[i]) * w01
                + u32::from(c11[i]) * w11
                + 32768)
                >> 16) as u8
        };
        [blend(0), blend(1), blend(2), blend(3)]
    }
}

#[derive(Default)]
pub struct Rasterizer {
    textures: BTreeMap<TextureId, Texture>,
}

impl Rasterizer {
    pub fn apply_textures(&mut self, delta: &TexturesDelta) {
        for (id, image_delta) in &delta.set {
            let ImageData::Color(image) = &image_delta.image;
            let [iw, ih] = image.size;
            if let Some([px, py]) = image_delta.pos
                && let Some(existing) = self.textures.get_mut(id)
                && px + iw <= existing.width
                && py + ih <= existing.height
            {
                existing.patch(px, py, iw, ih, &image.pixels);
                continue;
            }
            self.textures.insert(*id, Texture::from_slice(iw, ih, &image.pixels));
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    pub fn paint(&self, primitives: &[ClippedPrimitive], ppp: f32, width: usize, height: usize, fb: &mut [u32]) {
        self.paint_region(primitives, ppp, width, height, [0, 0, width as i32, height as i32], fb);
    }

    pub fn paint_region(
        &self,
        primitives: &[ClippedPrimitive],
        ppp: f32,
        width: usize,
        height: usize,
        region: [i32; 4],
        fb: &mut [u32],
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let rx0 = region[0].clamp(0, width as i32);
        let ry0 = region[1].clamp(0, height as i32);
        let rx1 = region[2].clamp(0, width as i32);
        let ry1 = region[3].clamp(0, height as i32);
        if rx0 >= rx1 || ry0 >= ry1 {
            return;
        }
        if rx0 == 0 && ry0 == 0 && rx1 == width as i32 && ry1 == height as i32 {
            fb.fill(0);
        } else {
            for y in ry0..ry1 {
                let start = y as usize * width + rx0 as usize;
                let end = y as usize * width + rx1 as usize;
                fb[start..end].fill(0);
            }
        }
        for ClippedPrimitive { clip_rect, primitive } in primitives {
            let Primitive::Mesh(mesh) = primitive else {
                continue;
            };
            let clip_min_x = ((clip_rect.min.x * ppp).floor() as i32).max(rx0);
            let clip_min_y = ((clip_rect.min.y * ppp).floor() as i32).max(ry0);
            let clip_max_x = ((clip_rect.max.x * ppp).ceil() as i32).min(rx1);
            let clip_max_y = ((clip_rect.max.y * ppp).ceil() as i32).min(ry1);
            if clip_min_x >= clip_max_x || clip_min_y >= clip_max_y {
                continue;
            }
            let target = Target {
                fb,
                width,
                clip: [clip_min_x, clip_min_y, clip_max_x, clip_max_y],
                ppp,
            };
            let tex = self.textures.get(&mesh.texture_id);
            for tri in mesh.indices.as_chunks::<3>().0 {
                let (Some(&v0), Some(&v1), Some(&v2)) = (
                    mesh.vertices.get(tri[0] as usize),
                    mesh.vertices.get(tri[1] as usize),
                    mesh.vertices.get(tri[2] as usize),
                ) else {
                    continue;
                };
                rasterize_triangle(
                    v0,
                    v1,
                    v2,
                    tex,
                    &mut Target {
                        fb: target.fb,
                        ..target
                    },
                );
            }
        }
    }
}

#[inline(always)]
fn pack_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    u32::from(b) | (u32::from(g) << 8) | (u32::from(r) << 16) | (u32::from(a) << 24)
}

#[inline(always)]
fn div255(x: u32) -> u32 {
    (x + 1 + (x >> 8)) >> 8
}

#[inline(always)]
fn blend_over(dst: u32, sr: u8, sg: u8, sb: u8, sa: u8) -> u32 {
    if sa == 255 {
        return pack_bgra(sr, sg, sb, 255);
    }
    if sa == 0 && sr == 0 && sg == 0 && sb == 0 {
        return dst;
    }
    let inv = 255 - u32::from(sa);
    let db = dst & 0xff;
    let dg = (dst >> 8) & 0xff;
    let dr = (dst >> 16) & 0xff;
    let da = (dst >> 24) & 0xff;
    let ob = (u32::from(sb) + div255(db * inv)).min(255) as u8;
    let og = (u32::from(sg) + div255(dg * inv)).min(255) as u8;
    let or = (u32::from(sr) + div255(dr * inv)).min(255) as u8;
    let oa = (u32::from(sa) + div255(da * inv)).min(255) as u8;
    pack_bgra(or, og, ob, oa)
}

#[inline(always)]
fn is_top_left(a: Pos2, b: Pos2) -> bool {
    b.y < a.y || (b.y == a.y && b.x > a.x)
}

struct Edge {
    a_coeff: f32,
    b_coeff: f32,
    c_base: f32,
    top_left: bool,
}

impl Edge {
    #[inline(always)]
    fn new(a: Pos2, b: Pos2) -> Self {
        let a_coeff = a.y - b.y;
        let b_coeff = b.x - a.x;
        let c_base = a_coeff * (0.5 - a.x) - b_coeff * a.y;
        Self {
            a_coeff,
            b_coeff,
            c_base,
            top_left: is_top_left(a, b),
        }
    }

    #[inline(always)]
    fn clip_span(&self, py: f32, x_start: &mut i32, x_end: &mut i32) {
        let cy = self.b_coeff * py + self.c_base;
        if self.a_coeff == 0.0 {
            if (self.top_left && cy < 0.0) || (!self.top_left && cy <= 0.0) {
                *x_start = *x_end;
            }
            return;
        }
        let t = -cy / self.a_coeff;
        if self.a_coeff > 0.0 {
            let lo = if self.top_left {
                t.ceil() as i32
            } else {
                t.floor() as i32 + 1
            };
            if lo > *x_start {
                *x_start = lo;
            }
        } else {
            let hi = if self.top_left {
                t.floor() as i32 + 1
            } else {
                t.ceil() as i32
            };
            if hi < *x_end {
                *x_end = hi;
            }
        }
    }

    #[inline(always)]
    fn eval(&self, x: i32, py: f32) -> f32 {
        self.a_coeff * x as f32 + self.b_coeff * py + self.c_base
    }
}

struct Target<'a> {
    fb: &'a mut [u32],
    width: usize,
    clip: [i32; 4],
    ppp: f32,
}

fn rasterize_triangle(v0: Vertex, mut v1: Vertex, mut v2: Vertex, tex: Option<&Texture>, target: &mut Target<'_>) {
    let ppp = target.ppp;
    let clip = target.clip;
    let width = target.width;
    let fb = &mut *target.fb;
    let p0 = Pos2::new(v0.pos.x * ppp, v0.pos.y * ppp);
    let mut p1 = Pos2::new(v1.pos.x * ppp, v1.pos.y * ppp);
    let mut p2 = Pos2::new(v2.pos.x * ppp, v2.pos.y * ppp);

    let mut area = (p1.x - p0.x) * (p2.y - p0.y) - (p1.y - p0.y) * (p2.x - p0.x);
    if area.abs() < 1e-4 {
        return;
    }
    if area < 0.0 {
        std::mem::swap(&mut p1, &mut p2);
        std::mem::swap(&mut v1, &mut v2);
        area = -area;
    }

    let min_x = (p0.x.min(p1.x).min(p2.x).floor() as i32).max(clip[0]);
    let min_y = (p0.y.min(p1.y).min(p2.y).floor() as i32).max(clip[1]);
    let max_x = (p0.x.max(p1.x).max(p2.x).ceil() as i32).min(clip[2]);
    let max_y = (p0.y.max(p1.y).max(p2.y).ceil() as i32).min(clip[3]);
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let e0 = Edge::new(p1, p2);
    let e1 = Edge::new(p2, p0);
    let e2 = Edge::new(p0, p1);

    let untextured = v0.uv == WHITE_UV && v1.uv == WHITE_UV && v2.uv == WHITE_UV;
    let flat_color = v0.color == v1.color && v1.color == v2.color;

    if untextured && flat_color {
        let [sr, sg, sb, sa] = v0.color.to_array();
        if sa == 0 && sr == 0 && sg == 0 && sb == 0 {
            return;
        }
        let packed = pack_bgra(sr, sg, sb, sa);
        for y in min_y..max_y {
            let py = y as f32 + 0.5;
            let mut xs = min_x;
            let mut xe = max_x;
            e0.clip_span(py, &mut xs, &mut xe);
            e1.clip_span(py, &mut xs, &mut xe);
            e2.clip_span(py, &mut xs, &mut xe);
            if xs >= xe {
                continue;
            }
            let row = &mut fb[y as usize * width + xs as usize..y as usize * width + xe as usize];
            if sa == 255 {
                row.fill(packed);
            } else {
                for dst in row {
                    *dst = blend_over(*dst, sr, sg, sb, sa);
                }
            }
        }
        return;
    }

    let inv_area = 1.0 / area;
    let dw0_dx = e0.a_coeff * inv_area;
    let dw1_dx = e1.a_coeff * inv_area;

    if untextured {
        let c0 = v0.color.to_array().map(f32::from);
        let c1 = v1.color.to_array().map(f32::from);
        let c2 = v2.color.to_array().map(f32::from);
        for y in min_y..max_y {
            let py = y as f32 + 0.5;
            let mut xs = min_x;
            let mut xe = max_x;
            e0.clip_span(py, &mut xs, &mut xe);
            e1.clip_span(py, &mut xs, &mut xe);
            e2.clip_span(py, &mut xs, &mut xe);
            if xs >= xe {
                continue;
            }
            let mut w0 = e0.eval(xs, py) * inv_area;
            let mut w1 = e1.eval(xs, py) * inv_area;
            let row = &mut fb[y as usize * width + xs as usize..y as usize * width + xe as usize];
            for dst in row {
                let w2 = 1.0 - w0 - w1;
                let sr = (c0[0] * w0 + c1[0] * w1 + c2[0] * w2 + 0.5).clamp(0.0, 255.0) as u8;
                let sg = (c0[1] * w0 + c1[1] * w1 + c2[1] * w2 + 0.5).clamp(0.0, 255.0) as u8;
                let sb = (c0[2] * w0 + c1[2] * w1 + c2[2] * w2 + 0.5).clamp(0.0, 255.0) as u8;
                let sa = (c0[3] * w0 + c1[3] * w1 + c2[3] * w2 + 0.5).clamp(0.0, 255.0) as u8;
                *dst = blend_over(*dst, sr, sg, sb, sa);
                w0 += dw0_dx;
                w1 += dw1_dx;
            }
        }
        return;
    }

    let Some(tex) = tex else {
        return;
    };
    let du_dx = (v0.uv.x - v2.uv.x) * dw0_dx + (v1.uv.x - v2.uv.x) * dw1_dx;
    let dv_dx = (v0.uv.y - v2.uv.y) * dw0_dx + (v1.uv.y - v2.uv.y) * dw1_dx;
    let [fr, fg, fb_c, fa] = v0.color.to_array();

    if flat_color && let TexturePixels::Alpha(alpha) = &tex.pixels {
        let (r32, g32, b32, a32) = (u32::from(fr), u32::from(fg), u32::from(fb_c), u32::from(fa));
        for y in min_y..max_y {
            let py = y as f32 + 0.5;
            let mut xs = min_x;
            let mut xe = max_x;
            e0.clip_span(py, &mut xs, &mut xe);
            e1.clip_span(py, &mut xs, &mut xe);
            e2.clip_span(py, &mut xs, &mut xe);
            if xs >= xe {
                continue;
            }
            let w0 = e0.eval(xs, py) * inv_area;
            let w1 = e1.eval(xs, py) * inv_area;
            let w2 = 1.0 - w0 - w1;
            let mut u = v0.uv.x * w0 + v1.uv.x * w1 + v2.uv.x * w2;
            let mut v = v0.uv.y * w0 + v1.uv.y * w1 + v2.uv.y * w2;
            let row = &mut fb[y as usize * width + xs as usize..y as usize * width + xe as usize];
            for dst in row {
                let ta = tex.sample_alpha(alpha, u, v);
                if ta == 255 {
                    *dst = blend_over(*dst, fr, fg, fb_c, fa);
                } else if ta != 0 {
                    let ta32 = u32::from(ta);
                    *dst = blend_over(
                        *dst,
                        div255(r32 * ta32) as u8,
                        div255(g32 * ta32) as u8,
                        div255(b32 * ta32) as u8,
                        div255(a32 * ta32) as u8,
                    );
                }
                u += du_dx;
                v += dv_dx;
            }
        }
        return;
    }

    let c0 = v0.color.to_array().map(f32::from);
    let c1 = v1.color.to_array().map(f32::from);
    let c2 = v2.color.to_array().map(f32::from);

    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        let mut xs = min_x;
        let mut xe = max_x;
        e0.clip_span(py, &mut xs, &mut xe);
        e1.clip_span(py, &mut xs, &mut xe);
        e2.clip_span(py, &mut xs, &mut xe);
        if xs >= xe {
            continue;
        }
        let mut w0 = e0.eval(xs, py) * inv_area;
        let mut w1 = e1.eval(xs, py) * inv_area;
        let w2_start = 1.0 - w0 - w1;
        let mut u = v0.uv.x * w0 + v1.uv.x * w1 + v2.uv.x * w2_start;
        let mut v = v0.uv.y * w0 + v1.uv.y * w1 + v2.uv.y * w2_start;
        let row = &mut fb[y as usize * width + xs as usize..y as usize * width + xe as usize];
        for dst in row {
            let [tr, tg, tb, ta] = match &tex.pixels {
                TexturePixels::Alpha(alpha) => {
                    let a = tex.sample_alpha(alpha, u, v);
                    [a, a, a, a]
                }
                TexturePixels::Rgba(pixels) => tex.sample_rgba(pixels, u, v),
            };
            if ta != 0 || tr != 0 || tg != 0 || tb != 0 {
                let (vr, vg, vb, va) = if flat_color {
                    (fr, fg, fb_c, fa)
                } else {
                    let w2 = 1.0 - w0 - w1;
                    (
                        (c0[0] * w0 + c1[0] * w1 + c2[0] * w2 + 0.5).clamp(0.0, 255.0) as u8,
                        (c0[1] * w0 + c1[1] * w1 + c2[1] * w2 + 0.5).clamp(0.0, 255.0) as u8,
                        (c0[2] * w0 + c1[2] * w1 + c2[2] * w2 + 0.5).clamp(0.0, 255.0) as u8,
                        (c0[3] * w0 + c1[3] * w1 + c2[3] * w2 + 0.5).clamp(0.0, 255.0) as u8,
                    )
                };
                let sr = div255(u32::from(vr) * u32::from(tr)) as u8;
                let sg = div255(u32::from(vg) * u32::from(tg)) as u8;
                let sb = div255(u32::from(vb) * u32::from(tb)) as u8;
                let sa = div255(u32::from(va) * u32::from(ta)) as u8;
                *dst = blend_over(*dst, sr, sg, sb, sa);
            }
            w0 += dw0_dx;
            w1 += dw1_dx;
            u += du_dx;
            v += dv_dx;
        }
    }
}

#[cfg(windows)]
pub mod win {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use egui::epaint::{ClippedPrimitive, Mesh, Primitive};
    use egui::{OutputCommand, Rect, ViewportCommand, ViewportId, ViewportInfo};
    use egui_winit::accesskit_winit;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, SelectObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongW, SW_SHOW, SetForegroundWindow, SetWindowLongW, ShowWindow, ULW_ALPHA,
        UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    };
    use winit::application::ApplicationHandler;
    use winit::dpi::{LogicalSize, PhysicalPosition};
    use winit::event::{ElementState, StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::keyboard::{KeyCode, PhysicalKey};
    use winit::platform::windows::WindowAttributesExtWindows;
    use winit::window::{Window, WindowId, WindowLevel};

    use crate::app::{App, Shared};
    use crate::instance::Instance;
    use crate::preferences::Preferences;
    use crate::software::Rasterizer;
    use crate::{look, spawn_control_reader, window};

    enum UserEvent {
        Repaint { delay: Duration, pass: u64 },
        AccessKit(accesskit_winit::Event),
    }

    impl From<accesskit_winit::Event> for UserEvent {
        fn from(event: accesskit_winit::Event) -> Self {
            Self::AccessKit(event)
        }
    }

    struct Surface {
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u32,
        width: u32,
        height: u32,
    }

    impl Surface {
        fn new(width: u32, height: u32) -> Option<Self> {
            if width == 0 || height == 0 {
                return None;
            }
            // SAFETY: CreateCompatibleDC with null creates a memory DC compatible with the screen.
            let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
            if dc.is_null() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default()],
            };
            let mut bits = std::ptr::null_mut();
            // SAFETY: CreateDIBSection allocates a top-down 32-bit BGRA bitmap owned by this handle.
            let bitmap = unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
            if bitmap.is_null() || bits.is_null() {
                // SAFETY: dc is a valid memory DC created above.
                unsafe {
                    DeleteDC(dc);
                }
                return None;
            }
            // SAFETY: SelectObject selects our newly created bitmap into our memory DC.
            let old = unsafe { SelectObject(dc, bitmap as HGDIOBJ) };
            Some(Self {
                dc,
                bitmap,
                old,
                bits: bits as *mut u32,
                width,
                height,
            })
        }

        fn pixels_mut(&mut self) -> &mut [u32] {
            let len = self.width as usize * self.height as usize;
            // SAFETY: CreateDIBSection guarantees width * height 32-bit pixels valid until DeleteObject.
            unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
        }

        fn present(&self, hwnd: HWND, dirty: Option<[i32; 4]>) {
            let size = SIZE {
                cx: self.width as i32,
                cy: self.height as i32,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let dirty_rect = dirty.map(|[l, t, r, b]| RECT {
                left: l,
                top: t,
                right: r,
                bottom: b,
            });
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: std::ptr::null_mut(),
                pptDst: std::ptr::null(),
                psize: &size,
                hdcSrc: self.dc,
                pptSrc: &src,
                crKey: 0,
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: dirty_rect.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            };
            // SAFETY: hwnd is this process's layered window and info points to stack values valid for the call.
            unsafe {
                UpdateLayeredWindowIndirect(hwnd, &info);
            }
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            // SAFETY: restores the original GDI object and releases our bitmap and memory DC.
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap as HGDIOBJ);
                DeleteDC(self.dc);
            }
        }
    }

    fn add_tri_bounds(bounds: &mut Rect, mesh: &Mesh, tri: [u32; 3], clip: Rect) {
        for idx in tri {
            if let Some(v) = mesh.vertices.get(idx as usize) {
                bounds.extend_with(v.pos.clamp(clip.min, clip.max));
            }
        }
    }

    fn add_mesh_bounds(bounds: &mut Rect, mesh: &Mesh, clip: Rect) {
        for &tri in mesh.indices.as_chunks::<3>().0 {
            add_tri_bounds(bounds, mesh, tri, clip);
        }
    }

    fn diff_meshes(bounds: &mut Rect, a: &Mesh, b: &Mesh, clip: Rect) {
        let ta = a.indices.as_chunks::<3>().0;
        let tb = b.indices.as_chunks::<3>().0;
        let tri_eq = |i: usize, j: usize| {
            let ea = ta[i];
            let eb = tb[j];
            a.vertices.get(ea[0] as usize) == b.vertices.get(eb[0] as usize)
                && a.vertices.get(ea[1] as usize) == b.vertices.get(eb[1] as usize)
                && a.vertices.get(ea[2] as usize) == b.vertices.get(eb[2] as usize)
        };
        let mut prefix = 0;
        let min_len = ta.len().min(tb.len());
        while prefix < min_len && tri_eq(prefix, prefix) {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < min_len - prefix && tri_eq(ta.len() - 1 - suffix, tb.len() - 1 - suffix) {
            suffix += 1;
        }
        for &tri in &ta[prefix..ta.len() - suffix] {
            add_tri_bounds(bounds, a, tri, clip);
        }
        for &tri in &tb[prefix..tb.len() - suffix] {
            add_tri_bounds(bounds, b, tri, clip);
        }
    }

    fn dirty_region(
        prev: &[ClippedPrimitive],
        curr: &[ClippedPrimitive],
        ppp: f32,
        width: i32,
        height: i32,
    ) -> Option<[i32; 4]> {
        let mut bounds = Rect::NOTHING;
        let common = prev.len().min(curr.len());
        for i in 0..common {
            let p = &prev[i];
            let c = &curr[i];
            match (&p.primitive, &c.primitive) {
                (Primitive::Mesh(pm), Primitive::Mesh(cm))
                    if p.clip_rect == c.clip_rect && pm.texture_id == cm.texture_id =>
                {
                    if pm != cm {
                        diff_meshes(&mut bounds, pm, cm, p.clip_rect);
                    }
                }
                (Primitive::Mesh(pm), Primitive::Mesh(cm)) => {
                    add_mesh_bounds(&mut bounds, pm, p.clip_rect);
                    add_mesh_bounds(&mut bounds, cm, c.clip_rect);
                }
                (Primitive::Mesh(pm), _) => add_mesh_bounds(&mut bounds, pm, p.clip_rect),
                (_, Primitive::Mesh(cm)) => add_mesh_bounds(&mut bounds, cm, c.clip_rect),
                _ => {}
            }
        }
        for p in &prev[common..] {
            if let Primitive::Mesh(pm) = &p.primitive {
                add_mesh_bounds(&mut bounds, pm, p.clip_rect);
            }
        }
        for c in &curr[common..] {
            if let Primitive::Mesh(cm) = &c.primitive {
                add_mesh_bounds(&mut bounds, cm, c.clip_rect);
            }
        }
        if !bounds.is_positive() {
            return None;
        }
        let x0 = ((bounds.min.x * ppp).floor() as i32 - 1).clamp(0, width);
        let y0 = ((bounds.min.y * ppp).floor() as i32 - 1).clamp(0, height);
        let x1 = ((bounds.max.x * ppp).ceil() as i32 + 1).clamp(0, width);
        let y1 = ((bounds.max.y * ppp).ceil() as i32 + 1).clamp(0, height);
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1, y1])
    }

    fn read_clipboard_text() -> Option<String> {
        let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
        let normalized = text.replace("\r\n", "\n");
        (!normalized.is_empty()).then_some(normalized)
    }

    fn write_clipboard_text(text: String) {
        if let Ok(mut board) = arboard::Clipboard::new() {
            let _ = board.set_text(text);
        }
    }

    struct Runner {
        home: Option<Result<PathBuf, String>>,
        preferences: Preferences,
        hidden: bool,
        exit_on_hide: bool,
        control_port: Option<u16>,
        instance: Option<Instance>,
        proxy: EventLoopProxy<UserEvent>,
        state: Option<ActiveWindow>,
    }

    struct ActiveWindow {
        window: Arc<Window>,
        hwnd: HWND,
        egui_ctx: egui::Context,
        egui_winit: egui_winit::State,
        viewport_info: ViewportInfo,
        app: App,
        rasterizer: Rasterizer,
        surface: Option<Surface>,
        prev_primitives: Vec<ClippedPrimitive>,
        prev_ppp: f32,
        last_paint: Instant,
        next_repaint: Option<Instant>,
        revealed_once: bool,
        _lock: Option<std::fs::File>,
    }

    impl ActiveWindow {
        fn schedule_repaint(&mut self, delay: Duration) {
            if delay.is_zero() {
                let target = self.last_paint + Duration::from_millis(16);
                if Instant::now() >= target {
                    self.next_repaint = None;
                    self.window.request_redraw();
                } else {
                    self.next_repaint = Some(self.next_repaint.map_or(target, |old| old.min(target)));
                }
            } else if delay < Duration::from_secs(3600) {
                let when = Instant::now() + delay + Duration::from_millis(18);
                self.next_repaint = Some(self.next_repaint.map_or(when, |old| old.min(when)));
            }
        }

        fn paint(&mut self, event_loop: &ActiveEventLoop) {
            self.last_paint = Instant::now();
            self.next_repaint = None;
            egui_winit::update_viewport_info(&mut self.viewport_info, &self.egui_ctx, &self.window, false);
            let mut raw_input = self.egui_winit.take_egui_input(&self.window);
            raw_input.viewports = [(ViewportId::ROOT, self.viewport_info.clone())].into_iter().collect();

            let mut full_output = self.egui_ctx.run(raw_input, |ctx| {
                self.app.update_ui(ctx);
            });

            self.viewport_info.events.clear();
            for cmd in &full_output.platform_output.commands {
                if let OutputCommand::CopyText(text) = cmd {
                    write_clipboard_text(text.clone());
                }
            }
            full_output
                .platform_output
                .commands
                .retain(|c| !matches!(c, OutputCommand::CopyText(_)));
            self.egui_winit
                .handle_platform_output(&self.window, full_output.platform_output);

            let textures_changed = !full_output.textures_delta.is_empty();
            if textures_changed {
                self.rasterizer.apply_textures(&full_output.textures_delta);
            }
            let size = self.window.inner_size();
            if size.width > 0 && size.height > 0 {
                let needs_new = self
                    .surface
                    .as_ref()
                    .is_none_or(|s| s.width != size.width || s.height != size.height);
                if needs_new {
                    self.surface = Surface::new(size.width, size.height);
                    self.prev_primitives.clear();
                }
                if let Some(surface) = self.surface.as_mut() {
                    let primitives = self
                        .egui_ctx
                        .tessellate(full_output.shapes, full_output.pixels_per_point);
                    let full_redraw = textures_changed
                        || self.prev_primitives.is_empty()
                        || self.prev_ppp != full_output.pixels_per_point;
                    if full_redraw {
                        self.rasterizer.paint(
                            &primitives,
                            full_output.pixels_per_point,
                            size.width as usize,
                            size.height as usize,
                            surface.pixels_mut(),
                        );
                        surface.present(self.hwnd, None);
                    } else if let Some(dirty) = dirty_region(
                        &self.prev_primitives,
                        &primitives,
                        full_output.pixels_per_point,
                        size.width as i32,
                        size.height as i32,
                    ) {
                        self.rasterizer.paint_region(
                            &primitives,
                            full_output.pixels_per_point,
                            size.width as usize,
                            size.height as usize,
                            dirty,
                            surface.pixels_mut(),
                        );
                        surface.present(self.hwnd, Some(dirty));
                    }
                    self.prev_primitives = primitives;
                    self.prev_ppp = full_output.pixels_per_point;
                }
            }

            let mut should_close = false;
            if let Some(viewport_output) = full_output.viewport_output.get(&ViewportId::ROOT) {
                let mut actions = Vec::new();
                for cmd in &viewport_output.commands {
                    if matches!(cmd, ViewportCommand::Close) {
                        should_close = true;
                    }
                }
                egui_winit::process_viewport_commands(
                    &self.egui_ctx,
                    &mut self.viewport_info,
                    viewport_output.commands.iter().cloned(),
                    &self.window,
                    &mut actions,
                );
                for action in actions {
                    match action {
                        egui_winit::ActionRequested::Cut => {
                            self.egui_winit.egui_input_mut().events.push(egui::Event::Cut);
                        }
                        egui_winit::ActionRequested::Copy => {
                            self.egui_winit.egui_input_mut().events.push(egui::Event::Copy);
                        }
                        egui_winit::ActionRequested::Paste => {
                            if let Some(contents) = read_clipboard_text() {
                                self.egui_winit
                                    .egui_input_mut()
                                    .events
                                    .push(egui::Event::Paste(contents));
                            }
                        }
                        egui_winit::ActionRequested::Screenshot(_) => {}
                    }
                }
                self.schedule_repaint(viewport_output.repaint_delay);
            }

            if !self.revealed_once {
                self.revealed_once = true;
                // SAFETY: hwnd is this process's own top-level layered window.
                unsafe {
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                }
                self.window.focus_window();
            }

            if should_close {
                event_loop.exit();
            }
        }
    }

    impl ApplicationHandler<UserEvent> for Runner {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.state.is_some() {
                return;
            }
            let size = self.preferences.size(None);
            let attrs = Window::default_attributes()
                .with_title("hush")
                .with_inner_size(LogicalSize::new(size.x, size.y))
                .with_resizable(false)
                .with_decorations(false)
                .with_transparent(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_drag_and_drop(false)
                .with_visible(false);
            let Ok(window) = event_loop.create_window(attrs) else {
                event_loop.exit();
                return;
            };
            let window = Arc::new(window);
            if let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) {
                let mpos = monitor.position();
                let msize = monitor.size();
                let wsize = window.outer_size();
                let x = mpos.x + (msize.width as i32 - wsize.width as i32) / 2;
                let y = mpos.y + (msize.height as i32 - wsize.height as i32) / 2;
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
            let hwnd = match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as HWND,
                _ => std::ptr::null_mut(),
            };
            if !hwnd.is_null() {
                // SAFETY: sets WS_EX_LAYERED for per-pixel alpha and WS_EX_TOOLWINDOW to hide from the taskbar.
                unsafe {
                    let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                    SetWindowLongW(hwnd, GWL_EXSTYLE, style | (WS_EX_LAYERED | WS_EX_TOOLWINDOW) as i32);
                }
            }

            let egui_ctx = egui::Context::default();
            egui_ctx.set_theme(self.preferences.theme());
            look::install_fonts(&egui_ctx);
            look::install_style(&egui_ctx);
            let repaint_proxy = self.proxy.clone();
            egui_ctx.set_request_repaint_callback(move |info| {
                let _ = repaint_proxy.send_event(UserEvent::Repaint {
                    delay: info.delay,
                    pass: info.current_cumulative_pass_nr,
                });
            });

            let mut egui_winit = egui_winit::State::new(
                egui_ctx.clone(),
                ViewportId::ROOT,
                event_loop,
                Some(window.scale_factor() as f32),
                window.theme(),
                Some(1024),
            );
            egui_winit.init_accesskit(event_loop, &window, self.proxy.clone());

            let shared = Shared::new(egui_ctx.clone(), window::Window::from_hwnd(hwnd as isize), !self.hidden);
            if let Some(port) = self.control_port.take() {
                spawn_control_reader(port, shared.clone());
            }
            let lock = self.instance.take().map(|i| {
                let on_launch = shared.clone();
                i.listen(move || on_launch.summon())
            });
            let home = self.home.take().unwrap_or_else(|| Err("missing vault path".into()));
            let app = App::new(shared, home, self.preferences, self.exit_on_hide);

            let mut active = ActiveWindow {
                window,
                hwnd,
                egui_ctx,
                egui_winit,
                viewport_info: ViewportInfo::default(),
                app,
                rasterizer: Rasterizer::default(),
                surface: None,
                prev_primitives: Vec::new(),
                prev_ppp: 0.0,
                last_paint: Instant::now(),
                next_repaint: None,
                revealed_once: self.hidden,
                _lock: lock,
            };
            active.paint(event_loop);
            self.state = Some(active);
        }

        fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
            if let StartCause::ResumeTimeReached { .. } = cause
                && let Some(state) = self.state.as_mut()
                && state.next_repaint.take().is_some()
            {
                state.window.request_redraw();
            }
        }

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
            let Some(state) = self.state.as_mut() else {
                return;
            };
            match event {
                UserEvent::Repaint { delay, pass } => {
                    let current = state.egui_ctx.cumulative_pass_nr_for(ViewportId::ROOT);
                    if current == pass || current == pass + 1 {
                        state.schedule_repaint(delay);
                    }
                }
                UserEvent::AccessKit(ak) => match &ak.window_event {
                    accesskit_winit::WindowEvent::InitialTreeRequested => {
                        state.egui_ctx.enable_accesskit();
                        state.paint(event_loop);
                    }
                    accesskit_winit::WindowEvent::ActionRequested(req) => {
                        state.egui_winit.on_accesskit_action_request(req.clone());
                        state.window.request_redraw();
                    }
                    accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                        state.egui_ctx.disable_accesskit();
                    }
                },
            }
        }

        fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
            let Some(state) = self.state.as_mut() else {
                return;
            };
            match event {
                WindowEvent::CloseRequested => event_loop.exit(),
                WindowEvent::RedrawRequested => state.paint(event_loop),
                WindowEvent::KeyboardInput {
                    event: ref key_event, ..
                } if key_event.state == ElementState::Pressed
                    && matches!(key_event.physical_key, PhysicalKey::Code(KeyCode::KeyV))
                    && state.egui_winit.egui_input().modifiers.ctrl
                    && !state.egui_winit.egui_input().modifiers.alt =>
                {
                    if let Some(contents) = read_clipboard_text() {
                        state
                            .egui_winit
                            .egui_input_mut()
                            .events
                            .push(egui::Event::Paste(contents));
                        state.window.request_redraw();
                    }
                }
                other => {
                    let response = state.egui_winit.on_window_event(&state.window, &other);
                    if response.repaint {
                        state.window.request_redraw();
                    }
                }
            }
        }

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            let flow = self
                .state
                .as_ref()
                .and_then(|s| s.next_repaint)
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
            event_loop.set_control_flow(flow);
        }
    }

    pub fn run(
        home: Result<PathBuf, String>,
        hidden: bool,
        exit_on_hide: bool,
        control_port: Option<u16>,
        instance: Option<Instance>,
    ) -> ExitCode {
        let Ok(event_loop) = EventLoop::<UserEvent>::with_user_event().build() else {
            return ExitCode::FAILURE;
        };
        let proxy = event_loop.create_proxy();
        let mut runner = Runner {
            home: Some(home),
            preferences: Preferences::load(),
            hidden,
            exit_on_hide,
            control_port,
            instance,
            proxy,
            state: None,
        };
        if event_loop.run_app(&mut runner).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::{ColorImage, ImageDelta, Mesh, Rect};

    fn solid_quad(rect: Rect, color: Color32) -> ClippedPrimitive {
        let mesh = Mesh {
            vertices: vec![
                Vertex {
                    pos: rect.left_top(),
                    uv: WHITE_UV,
                    color,
                },
                Vertex {
                    pos: rect.right_top(),
                    uv: WHITE_UV,
                    color,
                },
                Vertex {
                    pos: rect.right_bottom(),
                    uv: WHITE_UV,
                    color,
                },
                Vertex {
                    pos: rect.left_bottom(),
                    uv: WHITE_UV,
                    color,
                },
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            ..Default::default()
        };
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn shared_triangle_edges_blend_once_without_seams() {
        let raster = Rasterizer::default();
        let semi = Color32::from_rgba_premultiplied(100, 50, 25, 128);
        let prim = solid_quad(Rect::from_min_max(Pos2::new(2.0, 2.0), Pos2::new(10.0, 10.0)), semi);
        let mut fb = vec![0u32; 16 * 16];
        raster.paint(&[prim], 1.0, 16, 16, &mut fb);
        let expected = pack_bgra(100, 50, 25, 128);
        for y in 2..10 {
            for x in 2..10 {
                assert_eq!(fb[y * 16 + x], expected, "pixel ({x}, {y}) mismatch");
            }
        }
        assert_eq!(fb[0], 0);
    }

    #[test]
    fn textured_triangles_modulate_alpha_from_atlas() {
        let mut raster = Rasterizer::default();
        let mut img = ColorImage::filled([2, 2], Color32::TRANSPARENT);
        img.pixels = vec![Color32::from_rgba_premultiplied(128, 128, 128, 128); 4];
        let mut delta = TexturesDelta::default();
        delta
            .set
            .push((TextureId::Managed(0), ImageDelta::full(img, Default::default())));
        raster.apply_textures(&delta);

        let mut mesh = Mesh::with_texture(TextureId::Managed(0));
        let ink = Color32::from_rgb(200, 100, 50);
        mesh.vertices = vec![
            Vertex {
                pos: Pos2::new(0.0, 0.0),
                uv: Pos2::new(0.25, 0.25),
                color: ink,
            },
            Vertex {
                pos: Pos2::new(4.0, 0.0),
                uv: Pos2::new(0.75, 0.25),
                color: ink,
            },
            Vertex {
                pos: Pos2::new(4.0, 4.0),
                uv: Pos2::new(0.75, 0.75),
                color: ink,
            },
            Vertex {
                pos: Pos2::new(0.0, 4.0),
                uv: Pos2::new(0.25, 0.75),
                color: ink,
            },
        ];
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        let prim = ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        };
        let mut fb = vec![0u32; 4 * 4];
        raster.paint(&[prim], 1.0, 4, 4, &mut fb);
        assert_eq!(fb[0], pack_bgra(100, 50, 25, 128));
    }
}
