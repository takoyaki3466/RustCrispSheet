//! 画像と図形の絵（Q5）。画面にも紙にも、同じ絵を描く。

use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{Bounds, Pixels, Point, Rgba, point, px, rgb, size};
use rust_crisp_sheet_core::figure::{Body, Figure, Picture, Shape, ShapeKind};
use rust_crisp_sheet_core::style::{CellStyle, Color};

use crate::grid::wrap::{cell_font, wrap_with_font};
use crate::imaging::Shown;
use crate::pen::{Look, Pen};

/// 1ポイントの、画面での長さ。
const POINT: f32 = 96. / 72.;
/// 文字と縁の間。
const INSET: (f32, f32) = (9.6, 4.8);

pub fn ink(color: Color) -> Rgba {
    let part = |value: u8| f32::from(value) / 255.;
    Rgba { r: part(color.r), g: part(color.g), b: part(color.b), a: 1. }
}

/// 線の、始まりと終わりの角。
pub fn ends(flip: (bool, bool), bounds: Bounds<Pixels>) -> [Point<Pixels>; 2] {
    let (first, last) = (bounds.origin, bounds.bottom_right());
    let x = if flip.0 { (last.x, first.x) } else { (first.x, last.x) };
    let y = if flip.1 { (last.y, first.y) } else { (first.y, last.y) };
    [point(x.0, y.0), point(x.1, y.1)]
}

/// `turned` は、動かしている間だけの、線の向きの裏返し。
pub fn paint(
    figure: &Figure,
    turned: (bool, bool),
    shown: Option<Shown>,
    bounds: Bounds<Pixels>,
    pen: &mut Pen,
) {
    match &figure.body {
        Body::Picture(picture) => paint_picture(picture, shown, bounds, pen),
        Body::Shape(shape) => {
            let flip = (shape.flip.0 != turned.0, shape.flip.1 != turned.1);
            paint_shape(shape, flip, bounds, pen);
        }
    }
}

fn paint_picture(picture: &Picture, shown: Option<Shown>, bounds: Bounds<Pixels>, pen: &mut Pen) {
    let Some(Shown::Ready(image)) = shown else {
        pen.fill(bounds, rgb(0xE4E4E7));
        if matches!(shown, Some(Shown::Broken)) {
            let look = Look::new(cell_font(&CellStyle::default()), 12., rgb(0x52525B));
            let line = pen.line("この画像は表示できません", &look);
            pen.clip(bounds, |pen| pen.text(&line, bounds.origin + point(px(8.), px(6.)), px(18.)));
        }
        return;
    };
    // 切り落とした分だけ、外へ広げた所に全体を置く。
    let [left, top, right, bottom] = picture.crop;
    let (seen_x, seen_y) = ((1. - left - right).max(0.01), (1. - top - bottom).max(0.01));
    let whole = size(bounds.size.width / seen_x, bounds.size.height / seen_y);
    let origin = bounds.origin - point(whole.width * left, whole.height * top);
    pen.image(bounds, Bounds::new(origin, whole), image);
}

fn paint_shape(shape: &Shape, flip: (bool, bool), bounds: Bounds<Pixels>, pen: &mut Pen) {
    let width = shape.width * POINT;
    if shape.kind.is_line() {
        let Some(color) = shape.line.map(ink) else { return };
        let [from, mut to] = ends(flip, bounds);
        let (dx, dy) = ((to.x - from.x).as_f32(), (to.y - from.y).as_f32());
        let length = dx.hypot(dy);
        if shape.kind == ShapeKind::Arrow && length > 1. {
            let head = (width * 3.).max(6.).min(length);
            let (ux, uy) = (dx / length, dy / length);
            let half = head / 2.;
            let back = to - point(px(ux * head), px(uy * head));
            let side = point(px(-uy * half), px(ux * half));
            pen.polygon(vec![to, back + side, back - side], color);
            // 線の先が、矢じりの先からはみ出さないようにする。
            to -= point(px(ux * head * 0.8), px(uy * head * 0.8));
        }
        pen.lines(vec![vec![from, to]], width, color);
        return;
    }
    let mut edge = outline(shape.kind, bounds);
    if let Some(fill) = shape.fill {
        pen.polygon(edge.clone(), ink(fill));
    }
    if let Some(line) = shape.line {
        // 始まりへ戻り、もう1つ先まで描いて、角をつなぐ。
        edge.extend([edge[0], edge[1]]);
        pen.lines(vec![edge], width, ink(line));
    }
    paint_text(shape, bounds, pen);
}

fn outline(kind: ShapeKind, bounds: Bounds<Pixels>) -> Vec<Point<Pixels>> {
    let (first, last) = (bounds.origin, bounds.bottom_right());
    let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let arc = |center: Point<Pixels>, rx: f32, ry: f32, from: f32, sweep: f32| {
        let steps = ((sweep * rx.max(ry) / 3.).ceil() as usize).clamp(6, 360);
        (0..=steps).map(move |step| {
            let angle = from + sweep * step as f32 / steps as f32;
            center + point(px(rx * angle.cos()), px(ry * angle.sin()))
        })
    };
    match kind {
        ShapeKind::Ellipse => {
            let mut points: Vec<_> =
                arc(bounds.center(), width / 2., height / 2., 0., TAU).collect();
            points.pop();
            points
        }
        ShapeKind::Rounded => {
            // Excel の既定の丸み。
            let radius = width.min(height) / 6.;
            let r = px(radius);
            [
                (point(last.x - r, last.y - r), 0.),
                (point(first.x + r, last.y - r), FRAC_PI_2),
                (point(first.x + r, first.y + r), FRAC_PI_2 * 2.),
                (point(last.x - r, first.y + r), FRAC_PI_2 * 3.),
            ]
            .into_iter()
            .flat_map(|(center, from)| arc(center, radius, radius, from, FRAC_PI_2))
            .collect()
        }
        _ => vec![first, point(last.x, first.y), last, point(first.x, last.y)],
    }
}

fn paint_text(shape: &Shape, bounds: Bounds<Pixels>, pen: &mut Pen) {
    if shape.text.trim().is_empty() {
        return;
    }
    let font = cell_font(&CellStyle::default());
    let size = shape.text_size * POINT;
    let look = Look::new(font.clone(), size, ink(shape.text_color));
    let room = (bounds.size.width.as_f32() - INSET.0 * 2.).max(4.);
    let rows = wrap_with_font(&shape.text, room, &font, size, pen.window());
    let height = size * 1.32;
    let total = height * rows.len() as f32;
    let is_box = shape.kind == ShapeKind::TextBox;
    let top = if is_box { INSET.1 } else { (bounds.size.height.as_f32() - total) / 2. };
    pen.clip(bounds, |pen| {
        for (index, row) in rows.into_iter().enumerate() {
            let y = top + height * index as f32;
            if y > bounds.size.height.as_f32() || y + height < 0. {
                continue;
            }
            let line = pen.line(&shape.text[row], &look);
            let x = if is_box { INSET.0 } else { INSET.0 + (room - line.width()) / 2. };
            pen.text(&line, bounds.origin + point(px(x), px(y)), px(height));
        }
    });
}
