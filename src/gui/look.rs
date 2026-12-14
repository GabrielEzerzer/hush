//! Colours, fonts and the line icons of the window, drawn as strokes on a 24-unit grid.

use std::sync::Arc;

use eframe::egui::epaint::{CubicBezierShape, PathShape, PathStroke, RectShape, Shadow};
use eframe::egui::style::ScrollStyle;
use eframe::egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
    Vec2, pos2,
};

pub const BG: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x11);
pub const CARD: Color32 = Color32::from_rgb(0x19, 0x1b, 0x20);
pub const CARD2: Color32 = Color32::from_rgb(0x23, 0x26, 0x2d);
pub const LINE: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x34);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xee, 0xf2);
pub const DIM: Color32 = Color32::from_rgb(0x9a, 0x9f, 0xa9);
pub const GHOST: Color32 = Color32::from_rgb(0x77, 0x7d, 0x8b);
pub const FIELD: Color32 = Color32::from_rgb(0x15, 0x17, 0x1c);
pub const PRIMARY: Color32 = Color32::from_rgb(0xaf, 0xa3, 0xfa);
pub const PRIMARY_HOVER: Color32 = Color32::from_rgb(0xc0, 0xb6, 0xff);
pub const PRIMARY_PRESSED: Color32 = Color32::from_rgb(0x96, 0x89, 0xe3);
pub const ON_PRIMARY: Color32 = Color32::from_rgb(0x19, 0x17, 0x2a);
pub const FOCUS: Color32 = Color32::from_rgb(0x75, 0x6e, 0x9e);
pub const SELECTED: Color32 = Color32::from_rgb(0x56, 0x51, 0x6f);
pub const OK: Color32 = Color32::from_rgb(0x57, 0xd9, 0xa3);
pub const ERROR: Color32 = Color32::from_rgb(0xff, 0x8a, 0x9a);
pub const CHIP_ON: Color32 = Color32::from_rgb(0x30, 0x2d, 0x43);
pub const CHIP_ON_TEXT: Color32 = Color32::from_rgb(0xd0, 0xc9, 0xf7);
pub const RADIUS: f32 = 10.0;
pub const HOVER_SECONDS: f32 = 0.08;

const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(10, 10, 10, 10);
const SHADOW: Shadow = Shadow {
    offset: [0, 2],
    blur: 5,
    spread: 0,
    color: Color32::from_black_alpha(65),
};
const MONOGRAM_BASE: Color32 = Color32::from_rgb(0x21, 0x23, 0x2a);

const SEMIBOLD: &str = "semibold";

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut semibold = fonts.families[&FontFamily::Proportional].clone();
    for (name, file, family) in [
        ("ui", "segoeui.ttf", FontFamily::Proportional),
        ("ui-semibold", "seguisb.ttf", FontFamily::Name(SEMIBOLD.into())),
        ("mono", "consola.ttf", FontFamily::Monospace),
    ] {
        let Some(bytes) = system_font(file) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        match family {
            FontFamily::Name(_) => semibold.insert(0, name.into()),
            family => fonts.families.entry(family).or_default().insert(0, name.into()),
        }
    }
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    ctx.set_fonts(fonts);
}

pub fn install_style(ctx: &Context) {
    ctx.all_styles_mut(|style| {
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

#[derive(Clone, Copy)]
pub enum Edge {
    Hairline,
    Selected,
    None,
}

pub fn surface(painter: &Painter, rect: Rect, fill: Color32, edge: Edge) {
    painter.add(SHADOW.as_shape(rect, RADIUS));
    let stroke = match edge {
        Edge::Hairline => Stroke::new(1.0_f32, HAIRLINE),
        Edge::Selected => Stroke::new(1.0_f32, SELECTED),
        Edge::None => Stroke::NONE,
    };
    painter.rect(rect, RADIUS, fill, stroke, StrokeKind::Inside);
}

pub fn field(rect: Rect, focused: bool) -> Shape {
    let edge = if focused { FOCUS } else { LINE };
    Shape::Rect(RectShape::new(
        rect,
        RADIUS,
        FIELD,
        Stroke::new(1.0_f32, edge),
        StrokeKind::Inside,
    ))
}

fn mix(a: Color32, b: Color32, a_share: f32) -> Color32 {
    b.lerp_to_gamma(a, a_share)
}

fn system_font(file: &str) -> Option<Vec<u8>> {
    let windows = std::env::var_os("WINDIR")?;
    std::fs::read(std::path::Path::new(&windows).join("Fonts").join(file)).ok()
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
            line(&[(12.0, 5.0), (12.0, 19.0)], 2.2);
            line(&[(5.0, 12.0), (19.0, 12.0)], 2.2);
        }
        Icon::Eye => {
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
            painter.circle_stroke(p(12.0, 12.0), 3.0 * scale, width(2.0));
        }
        Icon::Copy => {
            let back = Rect::from_min_max(p(9.0, 9.0), p(21.0, 21.0));
            painter.rect_stroke(back, 2.0 * scale, width(2.0), eframe::egui::StrokeKind::Middle);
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
            painter.rect_stroke(body, 4.0 * scale, width(2.0), eframe::egui::StrokeKind::Middle);
            for (x, y) in [(8.5, 8.5), (15.5, 15.5), (12.0, 12.0)] {
                painter.circle_filled(p(x, y), 1.3 * scale, color);
            }
        }
        Icon::Back => line(&[(15.0, 18.0), (9.0, 12.0), (15.0, 6.0)], 2.2),
        Icon::Check => line(&[(5.0, 12.5), (10.0, 17.0), (19.0, 7.0)], 2.4),
        Icon::Down => line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], 2.0),
    }
}

pub fn monogram(painter: &Painter, rect: Rect, name: &str) {
    let ([br, bg, bb], [fr, fg, fb]) = hushvault::monogram::colours(name);
    painter.rect_filled(rect, 8.0, mix(Color32::from_rgb(br, bg, bb), MONOGRAM_BASE, 0.36));
    painter.text(
        rect.center(),
        eframe::egui::Align2::CENTER_CENTER,
        hushvault::monogram::letter(name),
        semibold(15.0),
        mix(Color32::from_rgb(fr, fg, fb), TEXT, 0.65),
    );
}

pub fn at(rect: Rect, x: f32) -> Pos2 {
    pos2(rect.left() + x, rect.center().y)
}
