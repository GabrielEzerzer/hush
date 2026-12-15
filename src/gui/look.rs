//! Colours, fonts and the line icons of the window, drawn as strokes on a 24-unit grid.

use std::sync::Arc;

use egui::epaint::{CubicBezierShape, PathShape, PathStroke, RectShape};
use egui::style::ScrollStyle;
use egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
    Ui, Vec2, pos2, vec2,
};

use hushvault::monogram::Mark;

pub const HOVER_SECONDS: f32 = 0.08;
pub const ENTER_SECONDS: f32 = 0.12;
pub const ENTER_FIRST_FRAME: f64 = 1.0 / 60.0;
pub const ENTER_SLIDE: f32 = 12.0;

pub struct Palette {
    pub bg: Color32,
    pub ink: Color32,
    pub dim: Color32,
    pub plate: Color32,
    pub sub: Color32,
    pub rule: Color32,
    pub on: Color32,
    pub blue: Color32,
    pub rose: Color32,
    pub mint: Color32,
    pub lilac: Color32,
    pub active: Color32,
    pub fill: Color32,
}

const NIGHT: Palette = Palette {
    bg: Color32::from_rgb(0x07, 0x09, 0x0e),
    ink: Color32::from_rgb(0xf7, 0xf7, 0xf5),
    dim: Color32::from_rgb(0xae, 0xb3, 0xbf),
    plate: Color32::from_rgb(0x14, 0x17, 0x1d),
    sub: Color32::from_rgb(0x1d, 0x20, 0x27),
    rule: Color32::from_rgb(0x28, 0x2b, 0x32),
    on: Color32::from_rgb(0x08, 0x09, 0x0b),
    blue: Color32::from_rgb(0x8a, 0xad, 0xff),
    rose: Color32::from_rgb(0xe7, 0xa5, 0xad),
    mint: Color32::from_rgb(0x71, 0xdc, 0xb1),
    lilac: Color32::from_rgb(0xb8, 0xaf, 0xf2),
    active: Color32::from_rgb(0x18, 0x23, 0x35),
    fill: Color32::from_rgb(0x30, 0x35, 0x40),
};

const DAY: Palette = Palette {
    bg: Color32::from_rgb(0xf8, 0xf8, 0xf4),
    ink: Color32::from_rgb(0x17, 0x18, 0x16),
    dim: Color32::from_rgb(0x59, 0x5d, 0x62),
    plate: Color32::from_rgb(0xff, 0xff, 0xff),
    sub: Color32::from_rgb(0xe9, 0xe9, 0xe4),
    rule: Color32::from_rgb(0xd8, 0xd9, 0xd3),
    on: Color32::from_rgb(0xff, 0xff, 0xff),
    blue: Color32::from_rgb(0x27, 0x4f, 0xa8),
    rose: Color32::from_rgb(0xa1, 0x41, 0x5a),
    mint: Color32::from_rgb(0x09, 0x6b, 0x51),
    lilac: Color32::from_rgb(0x70, 0x52, 0xb3),
    active: Color32::from_rgb(0xe4, 0xec, 0xfc),
    fill: Color32::from_rgb(0xff, 0xff, 0xff),
};

pub fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &NIGHT } else { &DAY }
}

pub fn scale(ui: &Ui) -> impl Fn(f32, f32) -> f32 + use<> {
    let compact = ui.ctx().content_rect().width() < 440.0;
    move |small, large| if compact { small } else { large }
}

const SEMIBOLD: &str = "semibold";

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut bold_mono = fonts.families[&FontFamily::Monospace].clone();
    let mut semibold = fonts.families[&FontFamily::Proportional].clone();
    for (name, file, family) in [
        ("ui", "segoeui.ttf", FontFamily::Proportional),
        ("ui-semibold", "seguisb.ttf", FontFamily::Name(SEMIBOLD.into())),
        ("bold-mono", "consolab.ttf", FontFamily::Name("key".into())),
        ("mono", "consola.ttf", FontFamily::Monospace),
    ] {
        let Some(data) = system_font(file) else {
            continue;
        };
        fonts.font_data.insert(name.into(), data);
        match family {
            FontFamily::Name(_) if name == "bold-mono" => bold_mono.insert(0, name.into()),
            FontFamily::Name(_) => semibold.insert(0, name.into()),
            family => fonts.families.entry(family).or_default().insert(0, name.into()),
        }
    }
    if semibold.is_empty() && fonts.font_data.contains_key("ui") {
        semibold.push("ui".into());
    }
    if bold_mono.is_empty() && fonts.font_data.contains_key("mono") {
        bold_mono.push("mono".into());
    }
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    fonts.families.insert(FontFamily::Name("key".into()), bold_mono);
    ctx.set_fonts(fonts);
}

pub fn install_style(ctx: &Context) {
    ctx.all_styles_mut(|style| {
        let colors = if style.visuals.dark_mode { &NIGHT } else { &DAY };
        style.visuals.text_cursor.stroke.color = colors.blue;
        style.visuals.selection.bg_fill = colors.blue.gamma_multiply(0.35);
        style.visuals.selection.stroke.color = colors.ink;
        style.spacing.scroll = ScrollStyle {
            floating_width: 3.0,
            bar_width: 5.0,
            dormant_background_opacity: 0.0,
            active_background_opacity: 0.0,
            interact_background_opacity: 0.0,
            active_handle_opacity: 0.25,
            interact_handle_opacity: 0.4,
            ..ScrollStyle::floating()
        };
    });
}

pub fn field(ui: &Ui, rect: Rect, focused: bool) -> Shape {
    let colors = palette(ui);
    let edge = if focused {
        Stroke::new(1.5_f32, colors.blue)
    } else {
        Stroke::new(1.0_f32, colors.rule)
    };
    Shape::Rect(RectShape::new(rect, 17.0, colors.plate, edge, StrokeKind::Inside))
}

pub fn key(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("key".into()))
}

#[cfg(windows)]
fn system_font(file: &str) -> Option<Arc<FontData>> {
    use std::collections::BTreeMap;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, GetDriveTypeW};
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};

    const DRIVE_FIXED: u32 = 3;
    static CACHE: OnceLock<Mutex<BTreeMap<String, Option<Arc<FontData>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = cache.lock().ok()?;
    if let Some(cached) = guard.get(file) {
        return cached.clone();
    }
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let path = std::path::Path::new(&windows).join("Fonts").join(file);
    let on_local_disk = || {
        let std::path::Component::Prefix(prefix) = path.components().next()? else {
            return None;
        };
        let std::path::Prefix::Disk(letter) = prefix.kind() else {
            return None;
        };
        let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: root is a NUL-terminated UTF-16 drive root that outlives the call.
        (unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED).then_some(())
    };
    let mapped = (|| {
        on_local_disk()?;
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .ok()?;
        let len = usize::try_from(handle.metadata().ok()?.len()).ok()?;
        if len == 0 {
            return None;
        }
        // SAFETY: handle is an open read-only file handle and len is its non-zero length.
        let mapping = unsafe {
            CreateFileMappingW(
                handle.as_raw_handle() as HANDLE,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return None;
        }
        // SAFETY: mapping is a valid read-only section covering len bytes; view stays mapped for process lifetime.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len) };
        // SAFETY: closing the section handle leaves the mapped view valid until process exit.
        unsafe {
            CloseHandle(mapping);
        }
        if view.Value.is_null() {
            return None;
        }
        std::mem::forget(handle);
        // SAFETY: the view holds len bytes until exit, and the leaked handle's share mode refuses every writer.
        let bytes = unsafe { std::slice::from_raw_parts(view.Value.cast::<u8>(), len) };
        Some(Arc::new(FontData::from_static(bytes)))
    })()
    .or_else(|| {
        let bytes = std::fs::read(&path).ok().filter(|bytes| !bytes.is_empty())?;
        Some(Arc::new(FontData::from_owned(bytes)))
    });
    guard.insert(file.to_owned(), mapped.clone());
    mapped
}

#[cfg(not(windows))]
fn system_font(file: &str) -> Option<Arc<FontData>> {
    let windows = std::env::var_os("WINDIR")?;
    let bytes = std::fs::read(std::path::Path::new(&windows).join("Fonts").join(file)).ok()?;
    Some(Arc::new(FontData::from_owned(bytes)))
}

pub fn ui(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

#[derive(Clone, Copy)]
pub enum Icon {
    Search,
    Plus,
    Eye,
    Copy,
    Dice,
    Back,
    Check,
    Down,
    Next,
    Hide,
    More,
    Bin,
    Close,
}

pub fn icon(painter: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    let scale = size / 24.0;
    let origin = center - Vec2::splat(size / 2.0);
    let p = |x: f32, y: f32| origin + Vec2::new(x, y) * scale;
    let width = |w: f32| Stroke::new(w * scale, color);
    let line = |points: &[(f32, f32)], w: f32| {
        let points = points.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(PathShape::line(points, PathStroke::new(w * scale, color)));
    };
    match icon {
        Icon::Search => {
            painter.circle_stroke(p(11.0, 11.0), 7.0 * scale, width(2.0));
            line(&[(20.0, 20.0), (16.5, 16.5)], 2.0);
        }
        Icon::Plus => {
            line(&[(12.0, 4.0), (12.0, 20.0)], 1.85);
            line(&[(4.0, 12.0), (20.0, 12.0)], 1.85);
        }
        Icon::Eye | Icon::Hide => {
            let curve = |a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)| {
                painter.add(CubicBezierShape::from_points_stroke(
                    [p(a.0, a.1), p(b.0, b.1), p(c.0, c.1), p(d.0, d.1)],
                    false,
                    Color32::TRANSPARENT,
                    width(2.0),
                ));
            };
            curve((2.0, 12.0), (2.0, 12.0), (5.5, 5.0), (12.0, 5.0));
            curve((12.0, 5.0), (18.5, 5.0), (22.0, 12.0), (22.0, 12.0));
            curve((22.0, 12.0), (22.0, 12.0), (18.5, 19.0), (12.0, 19.0));
            curve((12.0, 19.0), (5.5, 19.0), (2.0, 12.0), (2.0, 12.0));
            if matches!(icon, Icon::Hide) {
                line(&[(3.0, 3.0), (21.0, 21.0)], 2.0);
            } else {
                painter.circle_stroke(p(12.0, 12.0), 3.0 * scale, width(2.0));
            }
        }
        Icon::Copy => {
            let back = Rect::from_min_max(p(9.0, 9.0), p(21.0, 21.0));
            painter.rect_stroke(back, 2.0 * scale, width(2.0), egui::StrokeKind::Middle);
            line(
                &[
                    (5.0, 15.0),
                    (4.0, 15.0),
                    (3.3, 14.7),
                    (3.0, 14.0),
                    (3.0, 4.0),
                    (3.3, 3.3),
                    (4.0, 3.0),
                    (14.0, 3.0),
                    (14.7, 3.3),
                    (15.0, 4.0),
                    (15.0, 5.0),
                ],
                2.0,
            );
        }
        Icon::Dice => {
            let body = Rect::from_min_max(p(3.0, 3.0), p(21.0, 21.0));
            painter.rect_stroke(body, 4.0 * scale, width(2.0), egui::StrokeKind::Middle);
            for (x, y) in [(8.5, 8.5), (15.5, 15.5), (12.0, 12.0)] {
                painter.circle_filled(p(x, y), 1.3 * scale, color);
            }
        }
        Icon::More => {
            for x in [5.0, 12.0, 19.0] {
                painter.circle_filled(p(x, 12.0), 1.65 * scale, color);
            }
        }
        Icon::Bin => {
            line(&[(4.0, 6.5), (20.0, 6.5)], 2.0);
            line(&[(9.0, 6.5), (9.0, 4.0), (15.0, 4.0), (15.0, 6.5)], 2.0);
            line(&[(6.0, 6.5), (7.0, 20.0), (17.0, 20.0), (18.0, 6.5)], 2.0);
            line(&[(10.0, 10.5), (10.0, 16.0)], 2.0);
            line(&[(14.0, 10.5), (14.0, 16.0)], 2.0);
        }
        Icon::Close => {
            line(&[(6.0, 6.0), (18.0, 18.0)], 2.0);
            line(&[(18.0, 6.0), (6.0, 18.0)], 2.0);
        }
        Icon::Next => line(&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)], 1.85),
        Icon::Back => line(&[(15.0, 18.0), (9.0, 12.0), (15.0, 6.0)], 2.2),
        Icon::Check => line(&[(5.0, 12.5), (10.0, 17.0), (19.0, 7.0)], 2.4),
        Icon::Down => line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], 2.0),
    }
}

pub fn mark(ui: &Ui, center: Pos2, size: f32, mark: Mark, bg: Color32) {
    use std::f32::consts::TAU;
    let painter = ui.painter();
    let colors = palette(ui);
    let color = [colors.blue, colors.rose, colors.mint, colors.lilac][mark.color];
    let unit = size / 48.0;
    let point = |x, y| center + vec2(x, y) * unit;
    let polygon = |points: &[(f32, f32)]| {
        painter.add(Shape::convex_polygon(
            points.iter().map(|&(x, y)| point(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    };
    match mark.shape {
        0 => {
            painter.circle_filled(center, 16.0 * unit, color);
            let ring: Vec<_> = (0..48)
                .map(|i| {
                    let (s, c) = (TAU * i as f32 / 48.0).sin_cos();
                    point(21.2 * c + 3.7 * s, -13.2 * c + 5.9 * s)
                })
                .collect();
            painter.add(Shape::closed_line(ring.clone(), Stroke::new(unit * 5.0, bg)));
            painter.add(Shape::closed_line(ring, Stroke::new(unit * 2.5, color)));
            painter.circle_filled(point(15.0, -18.0), unit * 3.0, color);
        }
        1 => {
            for i in 0..7 {
                let (s, c) = (TAU * i as f32 / 7.0).sin_cos();
                painter.line_segment([center, point(15.0 * s, -15.0 * c)], Stroke::new(unit * 13.0, color));
                painter.circle_filled(point(15.0 * s, -15.0 * c), unit * 6.5, color);
            }
            painter.circle_filled(center, 4.3 * unit, bg);
        }
        2 => {
            polygon(&[(-23.0, 15.0), (-4.0, -18.0), (3.0, -6.0), (-9.0, 15.0)]);
            polygon(&[(-4.0, 15.0), (9.0, -8.0), (23.0, 15.0)]);
        }
        3 => {
            for y in [9.0, -1.0, -11.0] {
                painter.add(Shape::convex_polygon(
                    vec![
                        point(-20.0, y),
                        point(0.0, y - 10.0),
                        point(20.0, y),
                        point(0.0, y + 10.0),
                    ],
                    color,
                    Stroke::new(2.0 * unit, bg),
                ));
            }
        }
        4 => {
            for y in [-12.0, 0.0, 12.0] {
                let wave = (0..=24)
                    .map(|i| {
                        let t = i as f32 / 24.0;
                        point(42.0 * t - 21.0, y - 4.0 * (TAU * t).sin())
                    })
                    .collect();
                painter.add(Shape::line(wave, Stroke::new(7.0 * unit, color)));
            }
        }
        _ => {
            for i in 0..4 {
                let (s, c) = (TAU * i as f32 / 4.0).sin_cos();
                let petal = (0..=16)
                    .map(|j| {
                        let (u, v) = (TAU * j as f32 / 64.0).sin_cos();
                        point(
                            (20.0 * v + 1.5) * c - (20.0 * u + 1.5) * s,
                            (20.0 * v + 1.5) * s + (20.0 * u + 1.5) * c,
                        )
                    })
                    .chain([point(1.5 * (c - s), 1.5 * (s + c))])
                    .collect();
                painter.add(Shape::convex_polygon(petal, color, Stroke::NONE));
            }
        }
    }
}

pub fn at(rect: Rect, x: f32) -> Pos2 {
    pos2(rect.left() + x, rect.center().y)
}
