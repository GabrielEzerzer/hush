//! Software rasteriser and native Win32 layered-window runner for the egui window. Draws egui meshes into a 32-bit
//! premultiplied BGRA DIB section and presents dirty regions with UpdateLayeredWindowIndirect.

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

pub mod win {
    use std::cell::{RefCell, RefMut};
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use egui::accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
    use egui::epaint::{ClippedPrimitive, Mesh, Primitive};
    use egui::{
        CursorIcon, Event, Key, Modifiers, MouseWheelUnit, OutputCommand, PointerButton, Pos2, RawInput, Rect, Vec2,
        ViewportCommand, ViewportId, ViewportInfo, pos2, vec2,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_OBJECT_0, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow, SelectObject,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{INFINITE, OpenEventW, OpenProcess};
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK,
        VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
        VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
        GetWindowLongPtrW, GetWindowRect, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_IBEAM, LoadCursorW, MSG,
        MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage,
        QS_ALLINPUT, RegisterClassExW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
        UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WM_APP, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_GETOBJECT,
        WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SYSKEYDOWN,
        WM_SYSKEYUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use crate::app::{App, Shared};
    use crate::preferences::Preferences;
    use crate::software::Rasterizer;
    use crate::{look, window};

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: self exclusively owns this Win32 kernel handle.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct ControlHandles {
        _owned: Vec<OwnedHandle>,
        raw: Vec<HANDLE>,
    }

    impl ControlHandles {
        fn open(prefix: &str, parent_pid: u32) -> Option<Self> {
            let show_name: Vec<u16> = format!("{prefix}-s\0").encode_utf16().collect();
            let hide_name: Vec<u16> = format!("{prefix}-h\0").encode_utf16().collect();
            // SAFETY: OpenEventW takes a valid UTF-16 event name and returns a handle or null.
            let show = unsafe { OpenEventW(SYNCHRONIZE, 0, show_name.as_ptr()) };
            if show.is_null() {
                return None;
            }
            let show = OwnedHandle(show);
            // SAFETY: OpenEventW takes a valid UTF-16 event name and returns a handle or null.
            let hide = unsafe { OpenEventW(SYNCHRONIZE, 0, hide_name.as_ptr()) };
            if hide.is_null() {
                return None;
            }
            let hide = OwnedHandle(hide);
            // SAFETY: OpenProcess with SYNCHRONIZE opens a waitable handle to the parent process.
            let parent = unsafe { OpenProcess(SYNCHRONIZE, 0, parent_pid) };
            if parent.is_null() {
                return None;
            }
            let owned = vec![show, hide, OwnedHandle(parent)];
            let raw = vec![owned[0].0, owned[1].0, owned[2].0];
            Some(Self { _owned: owned, raw })
        }
    }

    const WM_APP_REPAINT: u32 = WM_APP + 2;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const UIA_ROOT_OBJECT_ID: i32 = -25;
    const OBJID_CLIENT: i32 = -4;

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
            // SAFETY: hwnd is this process's layered window and info points to valid stack values.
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

    struct PendingActions {
        hwnd: isize,
        alive: Arc<AtomicBool>,
        queue: Arc<Mutex<Vec<ActionRequest>>>,
    }

    impl ActionHandler for PendingActions {
        fn do_action(&mut self, request: ActionRequest) {
            if !self.alive.load(Ordering::SeqCst) {
                return;
            }
            if let Ok(mut q) = self.queue.lock() {
                q.push(request);
            }
            // SAFETY: posts a wake notification to this process's live window handle.
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_APP_REPAINT, 0, 0);
            }
        }
    }

    struct DeferredActivation;

    impl ActivationHandler for DeferredActivation {
        fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
            None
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

    fn current_modifiers() -> Modifiers {
        let down = |vk: u16| -> bool {
            // SAFETY: GetKeyState takes a virtual key code and no pointers.
            unsafe { (GetKeyState(i32::from(vk)) as u16) & 0x8000 != 0 }
        };
        let ctrl = down(VK_CONTROL);
        Modifiers {
            alt: down(VK_MENU),
            ctrl,
            shift: down(VK_SHIFT),
            mac_cmd: false,
            command: ctrl,
        }
    }

    const DIGITS: [Key; 10] = [
        Key::Num0,
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    const LETTERS: [Key; 26] = [
        Key::A,
        Key::B,
        Key::C,
        Key::D,
        Key::E,
        Key::F,
        Key::G,
        Key::H,
        Key::I,
        Key::J,
        Key::K,
        Key::L,
        Key::M,
        Key::N,
        Key::O,
        Key::P,
        Key::Q,
        Key::R,
        Key::S,
        Key::T,
        Key::U,
        Key::V,
        Key::W,
        Key::X,
        Key::Y,
        Key::Z,
    ];

    fn map_vk(vk: u16) -> Option<Key> {
        Some(match vk {
            VK_DOWN => Key::ArrowDown,
            VK_LEFT => Key::ArrowLeft,
            VK_RIGHT => Key::ArrowRight,
            VK_UP => Key::ArrowUp,
            VK_ESCAPE => Key::Escape,
            VK_TAB => Key::Tab,
            VK_BACK => Key::Backspace,
            VK_RETURN => Key::Enter,
            VK_SPACE => Key::Space,
            VK_DELETE => Key::Delete,
            VK_HOME => Key::Home,
            VK_END => Key::End,
            VK_PRIOR => Key::PageUp,
            VK_NEXT => Key::PageDown,
            0x30..=0x39 => DIGITS[usize::from(vk - 0x30)],
            0x41..=0x5A => LETTERS[usize::from(vk - 0x41)],
            _ => return None,
        })
    }

    fn point_from_lparam(lparam: LPARAM, ppp: f32) -> Pos2 {
        let x = (lparam & 0xffff) as i16 as f32 / ppp;
        let y = ((lparam >> 16) & 0xffff) as i16 as f32 / ppp;
        pos2(x, y)
    }

    fn monitor_rect(monitor: HMONITOR) -> RECT {
        let fallback = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: fallback,
            rcWork: fallback,
            dwFlags: 0,
        };
        // SAFETY: GetMonitorInfoW writes into info, whose cbSize is set, and fails harmlessly on a null monitor.
        unsafe {
            GetMonitorInfoW(monitor, &mut info);
        }
        info.rcMonitor
    }

    fn monitor_rect_for_window(hwnd: HWND) -> RECT {
        // SAFETY: MonitorFromWindow takes a window handle and no pointers.
        monitor_rect(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
    }

    fn cursor_monitor_rect() -> RECT {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: GetCursorPos writes the cursor position into pt.
        unsafe {
            GetCursorPos(&mut pt);
        }
        // SAFETY: MonitorFromPoint takes a point by value and no pointers.
        monitor_rect(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) })
    }

    struct ActiveWindow {
        hwnd: HWND,
        egui_ctx: egui::Context,
        app: App,
        rasterizer: Rasterizer,
        surface: Option<Surface>,
        prev_primitives: Vec<ClippedPrimitive>,
        prev_ppp: f32,
        width_px: u32,
        height_px: u32,
        ppp: f32,
        focused: bool,
        tracking_mouse: bool,
        high_surrogate: Option<u16>,
        events: Vec<Event>,
        cursor_icon: CursorIcon,
        start: Instant,
        last_paint: Instant,
        next_repaint: Option<Instant>,
        needs_paint: bool,
        revealed_once: bool,
        accesskit: Option<accesskit_windows::Adapter>,
        ak_events: Vec<accesskit_windows::QueuedEvents>,
        ak_actions: Arc<Mutex<Vec<ActionRequest>>>,
        alive: Arc<AtomicBool>,
        in_paint: Arc<AtomicBool>,
    }

    impl ActiveWindow {
        fn schedule_repaint(&mut self, delay: Duration) {
            if delay.is_zero() {
                let target = self.last_paint + Duration::from_millis(16);
                if Instant::now() >= target {
                    self.next_repaint = None;
                    self.needs_paint = true;
                } else {
                    self.next_repaint = Some(self.next_repaint.map_or(target, |old| old.min(target)));
                }
            } else if delay < Duration::from_secs(3600) {
                let when = Instant::now() + delay + Duration::from_millis(18);
                self.next_repaint = Some(self.next_repaint.map_or(when, |old| old.min(when)));
            }
        }

        fn viewport_info(&self) -> ViewportInfo {
            let mut wr = RECT {
                left: 0,
                top: 0,
                right: self.width_px as i32,
                bottom: self.height_px as i32,
            };
            // SAFETY: GetWindowRect writes the bounds of our own window into wr.
            unsafe {
                GetWindowRect(self.hwnd, &mut wr);
            }
            let mon = monitor_rect_for_window(self.hwnd);
            let outer = Rect::from_min_max(
                pos2(wr.left as f32 / self.ppp, wr.top as f32 / self.ppp),
                pos2(wr.right as f32 / self.ppp, wr.bottom as f32 / self.ppp),
            );
            ViewportInfo {
                focused: Some(self.focused),
                native_pixels_per_point: Some(self.ppp),
                monitor_size: Some(vec2(
                    (mon.right - mon.left) as f32 / self.ppp,
                    (mon.bottom - mon.top) as f32 / self.ppp,
                )),
                outer_rect: Some(outer),
                inner_rect: Some(outer),
                ..Default::default()
            }
        }

        fn paint(&mut self) {
            self.last_paint = Instant::now();
            self.next_repaint = None;
            self.needs_paint = false;

            if let Ok(mut pending) = self.ak_actions.lock() {
                for req in pending.drain(..) {
                    self.events.push(Event::AccessKitActionRequest(req));
                }
            }

            let info = self.viewport_info();
            let screen = Rect::from_min_size(
                Pos2::ZERO,
                vec2(self.width_px as f32 / self.ppp, self.height_px as f32 / self.ppp),
            );
            let raw_input = RawInput {
                screen_rect: Some(screen),
                max_texture_side: Some(1024),
                time: Some(self.start.elapsed().as_secs_f64()),
                modifiers: current_modifiers(),
                events: std::mem::take(&mut self.events),
                focused: self.focused,
                viewport_id: ViewportId::ROOT,
                viewports: [(ViewportId::ROOT, info)].into_iter().collect(),
                ..Default::default()
            };

            self.in_paint.store(true, Ordering::SeqCst);
            let full_output = self.egui_ctx.run(raw_input, |ctx| {
                self.app.update_ui(ctx);
            });
            self.in_paint.store(false, Ordering::SeqCst);

            self.cursor_icon = full_output.platform_output.cursor_icon;
            for cmd in full_output.platform_output.commands {
                if let OutputCommand::CopyText(text) = cmd {
                    write_clipboard_text(text);
                }
            }
            if let Some(update) = full_output.platform_output.accesskit_update
                && let Some(ak) = self.accesskit.as_mut()
                && let Some(events) = ak.update_if_active(|| update)
            {
                self.ak_events.push(events);
            }

            let textures_changed = !full_output.textures_delta.is_empty();
            if textures_changed {
                self.rasterizer.apply_textures(&full_output.textures_delta);
            }
            if self.width_px > 0 && self.height_px > 0 {
                let needs_new = self
                    .surface
                    .as_ref()
                    .is_none_or(|s| s.width != self.width_px || s.height != self.height_px);
                if needs_new {
                    self.surface = Surface::new(self.width_px, self.height_px);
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
                            self.width_px as usize,
                            self.height_px as usize,
                            surface.pixels_mut(),
                        );
                        surface.present(self.hwnd, None);
                    } else if let Some(dirty) = dirty_region(
                        &self.prev_primitives,
                        &primitives,
                        full_output.pixels_per_point,
                        self.width_px as i32,
                        self.height_px as i32,
                    ) {
                        self.rasterizer.paint_region(
                            &primitives,
                            full_output.pixels_per_point,
                            self.width_px as usize,
                            self.height_px as usize,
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
                for cmd in &viewport_output.commands {
                    match cmd {
                        ViewportCommand::Close => should_close = true,
                        ViewportCommand::Visible(visible) => {
                            // SAFETY: toggles visibility of this process's own window.
                            unsafe {
                                ShowWindow(self.hwnd, if *visible { SW_SHOW } else { SW_HIDE });
                            }
                        }
                        ViewportCommand::Focus => {
                            // SAFETY: focuses this process's own window.
                            unsafe {
                                SetForegroundWindow(self.hwnd);
                                SetFocus(self.hwnd);
                            }
                        }
                        ViewportCommand::InnerSize(size) => {
                            self.resize_to(*size);
                        }
                        ViewportCommand::OuterPosition(pos) => {
                            let x = (pos.x * self.ppp).round() as i32;
                            let y = (pos.y * self.ppp).round() as i32;
                            // SAFETY: repositions this process's own window.
                            unsafe {
                                SetWindowPos(
                                    self.hwnd,
                                    std::ptr::null_mut(),
                                    x,
                                    y,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                self.schedule_repaint(viewport_output.repaint_delay);
            }

            if !self.revealed_once {
                self.revealed_once = true;
                // SAFETY: reveals and focuses this process's own layered window after first paint.
                unsafe {
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                    SetFocus(self.hwnd);
                }
            }

            if should_close {
                // SAFETY: terminates this thread's Win32 message loop cleanly.
                unsafe {
                    PostQuitMessage(0);
                }
            }
        }

        fn resize_to(&mut self, size: Vec2) {
            let w = (size.x * self.ppp).round().max(1.0) as u32;
            let h = (size.y * self.ppp).round().max(1.0) as u32;
            if w != self.width_px || h != self.height_px {
                self.width_px = w;
                self.height_px = h;
                self.surface = None;
                self.prev_primitives.clear();
                self.needs_paint = true;
                // SAFETY: resizes this process's own window.
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        w as i32,
                        h as i32,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }

        fn handle_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
            match msg {
                WM_APP_REPAINT => {
                    let delay_ms = wparam as u64;
                    if delay_ms == 0 {
                        self.needs_paint = true;
                    } else {
                        self.schedule_repaint(Duration::from_millis(delay_ms));
                    }
                    Some(0)
                }
                WM_CLOSE => {
                    // SAFETY: exits the Win32 message loop cleanly.
                    unsafe {
                        PostQuitMessage(0);
                    }
                    Some(0)
                }
                WM_SETFOCUS => {
                    self.focused = true;
                    self.events.push(Event::WindowFocused(true));
                    if let Some(ak) = self.accesskit.as_mut()
                        && let Some(ev) = ak.update_window_focus_state(true)
                    {
                        self.ak_events.push(ev);
                    }
                    self.needs_paint = true;
                    Some(0)
                }
                WM_KILLFOCUS => {
                    self.focused = false;
                    self.events.push(Event::WindowFocused(false));
                    if let Some(ak) = self.accesskit.as_mut()
                        && let Some(ev) = ak.update_window_focus_state(false)
                    {
                        self.ak_events.push(ev);
                    }
                    self.needs_paint = true;
                    Some(0)
                }
                WM_MOUSEMOVE => {
                    if !self.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        // SAFETY: requests WM_MOUSELEAVE for our own window handle.
                        unsafe {
                            TrackMouseEvent(&mut tme);
                        }
                        self.tracking_mouse = true;
                    }
                    self.events
                        .push(Event::PointerMoved(point_from_lparam(lparam, self.ppp)));
                    self.needs_paint = true;
                    Some(0)
                }
                WM_MOUSELEAVE => {
                    self.tracking_mouse = false;
                    self.events.push(Event::PointerGone);
                    self.needs_paint = true;
                    Some(0)
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => {
                    let (button, pressed) = match msg {
                        WM_LBUTTONDOWN => (PointerButton::Primary, true),
                        WM_LBUTTONUP => (PointerButton::Primary, false),
                        WM_RBUTTONDOWN => (PointerButton::Secondary, true),
                        WM_RBUTTONUP => (PointerButton::Secondary, false),
                        WM_MBUTTONDOWN => (PointerButton::Middle, true),
                        _ => (PointerButton::Middle, false),
                    };
                    // SAFETY: captures or releases mouse on our own window during button press.
                    unsafe {
                        if pressed {
                            SetCapture(self.hwnd);
                        } else {
                            ReleaseCapture();
                        }
                    }
                    self.events.push(Event::PointerButton {
                        pos: point_from_lparam(lparam, self.ppp),
                        button,
                        pressed,
                        modifiers: current_modifiers(),
                    });
                    self.needs_paint = true;
                    Some(0)
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    let delta = ((wparam >> 16) & 0xffff) as i16 as f32 / 120.0;
                    let vec = if msg == WM_MOUSEWHEEL {
                        vec2(0.0, delta)
                    } else {
                        vec2(-delta, 0.0)
                    };
                    self.events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: vec,
                        modifiers: current_modifiers(),
                    });
                    self.needs_paint = true;
                    Some(0)
                }
                WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                    let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                    let repeat = pressed && (lparam & (1 << 30)) != 0;
                    let modifiers = current_modifiers();
                    if let Some(key) = map_vk(wparam as u16) {
                        if pressed && modifiers.ctrl && !modifiers.alt {
                            match key {
                                Key::C => {
                                    self.events.push(Event::Copy);
                                    self.needs_paint = true;
                                    return Some(0);
                                }
                                Key::X => {
                                    self.events.push(Event::Cut);
                                    self.needs_paint = true;
                                    return Some(0);
                                }
                                Key::V => {
                                    if let Some(contents) = read_clipboard_text() {
                                        self.events.push(Event::Paste(contents));
                                        self.needs_paint = true;
                                    }
                                    return Some(0);
                                }
                                _ => {}
                            }
                        }
                        self.events.push(Event::Key {
                            key,
                            physical_key: Some(key),
                            pressed,
                            repeat,
                            modifiers,
                        });
                        self.needs_paint = true;
                    }
                    Some(0)
                }
                WM_CHAR => {
                    let code = wparam as u16;
                    if (0xD800..=0xDBFF).contains(&code) {
                        self.high_surrogate = Some(code);
                        return Some(0);
                    }
                    let ch = if (0xDC00..=0xDFFF).contains(&code) {
                        self.high_surrogate.take().and_then(|hi| {
                            let cp = 0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(code) - 0xDC00);
                            char::from_u32(cp)
                        })
                    } else {
                        self.high_surrogate = None;
                        char::from_u32(u32::from(code))
                    };
                    if let Some(ch) = ch
                        && !ch.is_control()
                    {
                        let mods = current_modifiers();
                        if !(mods.ctrl && !mods.alt) {
                            self.events.push(Event::Text(ch.to_string()));
                            self.needs_paint = true;
                        }
                    }
                    Some(0)
                }
                WM_SETCURSOR => {
                    if (lparam & 0xffff) as u32 == HTCLIENT {
                        let cursor_id = match self.cursor_icon {
                            CursorIcon::PointingHand => IDC_HAND,
                            CursorIcon::Text => IDC_IBEAM,
                            _ => IDC_ARROW,
                        };
                        // SAFETY: LoadCursorW with a standard system cursor resource and SetCursor.
                        unsafe {
                            SetCursor(LoadCursorW(std::ptr::null_mut(), cursor_id));
                        }
                        return Some(1);
                    }
                    None
                }
                WM_DPICHANGED => {
                    let dpi = (wparam & 0xffff) as u32;
                    if dpi > 0 {
                        self.ppp = dpi as f32 / 96.0;
                        // SAFETY: lparam in WM_DPICHANGED points to the suggested RECT provided by Windows.
                        let suggested = unsafe { &*(lparam as *const RECT) };
                        self.width_px = (suggested.right - suggested.left).max(1) as u32;
                        self.height_px = (suggested.bottom - suggested.top).max(1) as u32;
                        self.surface = None;
                        self.prev_primitives.clear();
                        // SAFETY: updates our window bounds to match the new DPI rect.
                        unsafe {
                            SetWindowPos(
                                self.hwnd,
                                std::ptr::null_mut(),
                                suggested.left,
                                suggested.top,
                                self.width_px as i32,
                                self.height_px as i32,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        self.needs_paint = true;
                    }
                    Some(0)
                }
                _ => None,
            }
        }

        fn accessibility_object(
            &mut self,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> Option<impl Into<accesskit_windows::LRESULT> + use<>> {
            let objid = lparam as i32;
            if objid != UIA_ROOT_OBJECT_ID && objid != OBJID_CLIENT {
                return None;
            }
            let adapter = self.accesskit.get_or_insert_with(|| {
                let handler = PendingActions {
                    hwnd: self.hwnd as isize,
                    alive: self.alive.clone(),
                    queue: self.ak_actions.clone(),
                };
                accesskit_windows::Adapter::new(accesskit_windows::HWND(self.hwnd), self.focused, handler)
            });
            self.egui_ctx.enable_accesskit();
            self.needs_paint = true;
            adapter.handle_wm_getobject(
                accesskit_windows::WPARAM(wparam),
                accesskit_windows::LPARAM(lparam),
                &mut DeferredActivation,
            )
        }
    }

    struct Slot {
        window: RefCell<ActiveWindow>,
        deferred: RefCell<Vec<(u32, WPARAM, LPARAM)>>,
    }

    impl Slot {
        fn settle(&self) {
            loop {
                let batch = std::mem::take(&mut *self.deferred.borrow_mut());
                if batch.is_empty() {
                    return;
                }
                for (msg, wparam, lparam) in batch {
                    let mut window = self.window.borrow_mut();
                    window.handle_message(msg, wparam, lparam);
                    raise_events(window);
                }
            }
        }
    }

    fn raise_events(mut window: RefMut<'_, ActiveWindow>) {
        let events = std::mem::take(&mut window.ak_events);
        drop(window);
        for event in events {
            event.raise();
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: GetWindowLongPtrW reads the user data of the window this procedure was called for.
        let slot = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Slot;
        // SAFETY: null, or the Slot run() keeps alive until it clears GWLP_USERDATA; only shared refs are made.
        if let Some(slot) = unsafe { slot.as_ref() } {
            match slot.window.try_borrow_mut() {
                Ok(mut window) if msg == WM_GETOBJECT => {
                    let object = window.accessibility_object(wparam, lparam);
                    drop(window);
                    if let Some(object) = object {
                        let result: accesskit_windows::LRESULT = object.into();
                        return result.0;
                    }
                }
                Ok(mut window) => {
                    let handled = window.handle_message(msg, wparam, lparam);
                    raise_events(window);
                    if let Some(res) = handled {
                        return res;
                    }
                }
                Err(_) if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS | WM_CLOSE) => {
                    slot.deferred.borrow_mut().push((msg, wparam, lparam));
                    return 0;
                }
                Err(_) => {}
            }
        }
        // SAFETY: forwards unhandled messages to the default window procedure with the arguments Windows gave.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn run(home: Result<PathBuf, String>, control: Option<(String, u32)>) -> ExitCode {
        // SAFETY: enables per-monitor DPI awareness before any window is created.
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let class_name: Vec<u16> = "hush_window\0".encode_utf16().collect();
        let title: Vec<u16> = "hush\0".encode_utf16().collect();
        // SAFETY: GetModuleHandleW(null) returns the current executable's HINSTANCE.
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // SAFETY: registers our window class with valid UTF-16 name and wnd_proc.
        unsafe {
            RegisterClassExW(&wc);
        }

        let preferences = Preferences::load();
        let mon = cursor_monitor_rect();
        let size = preferences.size(None);
        let init_w = size.x.round() as i32;
        let init_h = size.y.round() as i32;
        let init_x = mon.left + (mon.right - mon.left - init_w) / 2;
        let init_y = mon.top + (mon.bottom - mon.top - init_h) / 2;

        // SAFETY: creates a top-level borderless layered tool window owned by this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                init_x,
                init_y,
                init_w,
                init_h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return ExitCode::FAILURE;
        }

        // SAFETY: GetDpiForWindow queries the monitor DPI for our newly created window.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let ppp = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let mon = monitor_rect_for_window(hwnd);
        let mon_size = vec2((mon.right - mon.left) as f32 / ppp, (mon.bottom - mon.top) as f32 / ppp);
        let logical = preferences.size(Some(mon_size));
        let width_px = (logical.x * ppp).round().max(1.0) as u32;
        let height_px = (logical.y * ppp).round().max(1.0) as u32;
        let x = mon.left + (mon.right - mon.left - width_px as i32) / 2;
        let y = mon.top + (mon.bottom - mon.top - height_px as i32) / 2;
        // SAFETY: centers and sizes our window in physical pixels before showing.
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                x,
                y,
                width_px as i32,
                height_px as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        let egui_ctx = egui::Context::default();
        egui_ctx.set_theme(preferences.theme());
        look::install_fonts(&egui_ctx);
        look::install_style(&egui_ctx);
        let hwnd_raw = hwnd as isize;
        let alive = Arc::new(AtomicBool::new(true));
        let alive_cb = alive.clone();
        let in_paint = Arc::new(AtomicBool::new(false));
        let in_paint_cb = in_paint.clone();
        egui_ctx.set_request_repaint_callback(move |info| {
            if in_paint_cb.load(Ordering::SeqCst) || !alive_cb.load(Ordering::SeqCst) {
                return;
            }
            let ms = info.delay.as_millis().min(u32::MAX as u128) as usize;
            // SAFETY: posts a repaint notification to this process's live window handle from any thread.
            unsafe {
                PostMessageW(hwnd_raw as HWND, WM_APP_REPAINT, ms, 0);
            }
        });

        let shared = Shared::new(egui_ctx.clone(), window::Window::from_hwnd(hwnd_raw), true);
        let mut control_handles = if let Some((prefix, parent_pid)) = control {
            match ControlHandles::open(&prefix, parent_pid) {
                Some(handles) => Some(handles),
                None => {
                    shared.request_hide();
                    None
                }
            }
        } else {
            None
        };
        let app = App::new(shared.clone(), home, preferences);

        let window = ActiveWindow {
            hwnd,
            egui_ctx,
            app,
            rasterizer: Rasterizer::default(),
            surface: None,
            prev_primitives: Vec::new(),
            prev_ppp: 0.0,
            width_px,
            height_px,
            ppp,
            focused: false,
            tracking_mouse: false,
            high_surrogate: None,
            events: Vec::new(),
            cursor_icon: CursorIcon::Default,
            start: Instant::now(),
            last_paint: Instant::now(),
            next_repaint: None,
            needs_paint: true,
            revealed_once: false,
            accesskit: None,
            ak_events: Vec::new(),
            ak_actions: Arc::new(Mutex::new(Vec::new())),
            alive: alive.clone(),
            in_paint,
        };
        let slot = Slot {
            window: RefCell::new(window),
            deferred: RefCell::new(Vec::new()),
        };
        // SAFETY: slot outlives the message loop below and GWLP_USERDATA is cleared before it is dropped.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &raw const slot as isize);
        }

        // SAFETY: MSG is a plain Win32 struct whose all-zero representation is valid.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        'run: loop {
            // SAFETY: PeekMessageW writes the next pending message for this thread into msg.
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                // SAFETY: msg was filled in by PeekMessageW above.
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            slot.settle();
            let next_repaint = {
                let mut window = slot.window.borrow_mut();
                if window.needs_paint || window.next_repaint.is_some_and(|t| Instant::now() >= t) {
                    window.paint();
                    raise_events(window);
                    continue;
                }
                window.next_repaint
            };
            let timeout = next_repaint.map_or(INFINITE, |t| {
                t.saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, u32::MAX as u128) as u32
            });
            let handles: &[HANDLE] = control_handles.as_ref().map_or(&[], |c| c.raw.as_slice());
            // SAFETY: open handles owned by control_handles, or an empty slice that is never read.
            let wait = unsafe {
                MsgWaitForMultipleObjectsEx(
                    handles.len() as u32,
                    handles.as_ptr(),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if handles.is_empty() {
                continue;
            }
            if wait == WAIT_OBJECT_0 {
                shared.summon();
            } else if wait == WAIT_OBJECT_0 + 1 || wait == WAIT_OBJECT_0 + 2 {
                control_handles = None;
                shared.request_hide();
            } else {
                continue;
            }
            slot.window.borrow_mut().needs_paint = true;
        }

        alive.store(false, Ordering::SeqCst);
        // SAFETY: clears the Slot pointer before the window is destroyed and slot is dropped.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
        ExitCode::SUCCESS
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
