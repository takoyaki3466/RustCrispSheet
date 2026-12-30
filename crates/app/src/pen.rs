//! 画面にも紙にも同じ絵を描く「ペン」。画面にはそのまま描き、紙の分は命令として記録する。

use std::f32::consts::TAU;
use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Font, Hsla, PathBuilder, Pixels, Point, ShapedLine, SharedString,
    StrikethroughStyle, TextAlign, TextRun, UnderlineStyle, Window, fill, point, px,
};

/// 記録した命令。長さは、見本の左上を原点とする 1/96 インチ。
#[derive(Clone, Debug)]
pub struct Mark {
    pub clip: Option<Bounds<Pixels>>,
    pub shape: Shape,
}

#[derive(Clone, Debug)]
pub enum Shape {
    Fill(Bounds<Pixels>, Hsla),
    Polygon(Vec<Point<Pixels>>, Hsla),
    Lines(Vec<Vec<Point<Pixels>>>, f32, Hsla),
    Text(Text),
}

/// 1行の文字。`origin` は行の左上、`height` は行の高さ。
#[derive(Clone, Debug)]
pub struct Text {
    pub text: SharedString,
    pub look: Look,
    pub origin: Point<Pixels>,
    pub height: f32,
    /// 画面の書体で測った幅。紙でも、この幅に収める。
    pub width: f32,
}

/// 文字の見た目。
#[derive(Clone, Debug)]
pub struct Look {
    pub font: Font,
    pub size: f32,
    pub color: Hsla,
    pub underline: bool,
    pub strikethrough: bool,
}

impl Look {
    pub fn new(font: Font, size: f32, color: impl Into<Hsla>) -> Self {
        Self { font, size, color: color.into(), underline: false, strikethrough: false }
    }
}

/// 幅を測り終えた1行。
pub struct Line {
    shaped: ShapedLine,
    text: SharedString,
    look: Look,
}

impl Line {
    pub fn width(&self) -> f32 {
        self.shaped.width().as_f32()
    }
}

pub struct Pen<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    marks: Option<&'a mut Vec<Mark>>,
    clip: Option<Bounds<Pixels>>,
}

impl<'a> Pen<'a> {
    /// 画面に描く。
    pub fn screen(window: &'a mut Window, cx: &'a mut App) -> Self {
        Self { window, cx, marks: None, clip: None }
    }

    /// 命令を記録する。`window` は、文字の幅を測るためだけに使う。
    pub fn record(marks: &'a mut Vec<Mark>, window: &'a mut Window, cx: &'a mut App) -> Self {
        Self { window, cx, marks: Some(marks), clip: None }
    }

    pub fn window(&self) -> &Window {
        self.window
    }

    /// 記録しているときだけ、命令を残す。画面に描くときは `false`。
    fn keep(&mut self, shape: impl FnOnce() -> Shape) -> bool {
        let Some(marks) = &mut self.marks else { return false };
        // 何も見えない所には、残さない。
        if self.clip.is_none_or(|clip| !clip.is_empty()) {
            marks.push(Mark { clip: self.clip, shape: shape() });
        }
        true
    }

    /// `bounds` の中だけに描く。
    pub fn clip(&mut self, bounds: Bounds<Pixels>, draw: impl FnOnce(&mut Pen)) {
        if self.marks.is_some() {
            let before = self.clip;
            self.clip = Some(before.map_or(bounds, |before| before.intersect(&bounds)));
            draw(self);
            self.clip = before;
        } else {
            let cx = &mut *self.cx;
            self.window.with_content_mask(Some(ContentMask { bounds }), |window| {
                draw(&mut Pen::screen(window, cx));
            });
        }
    }

    pub fn fill(&mut self, bounds: Bounds<Pixels>, color: impl Into<Hsla>) {
        let color = color.into();
        if !self.keep(|| Shape::Fill(bounds, color)) {
            self.window.paint_quad(fill(bounds, color));
        }
    }

    /// 閉じた形を塗る。
    pub fn polygon(&mut self, points: Vec<Point<Pixels>>, color: impl Into<Hsla>) {
        let color = color.into();
        if points.len() < 3 || self.keep(|| Shape::Polygon(points.clone(), color)) {
            return;
        }
        let mut path = PathBuilder::fill();
        path.move_to(points[0]);
        points[1..].iter().for_each(|point| path.line_to(*point));
        path.close();
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    /// 折れ線。いくつかの続きに分けられる。
    pub fn lines(&mut self, runs: Vec<Vec<Point<Pixels>>>, width: f32, color: impl Into<Hsla>) {
        let color = color.into();
        let runs: Vec<_> = runs.into_iter().filter(|run| run.len() > 1).collect();
        if runs.is_empty() || self.keep(|| Shape::Lines(runs.clone(), width, color)) {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        for run in &runs {
            path.move_to(run[0]);
            run[1..].iter().for_each(|point| path.line_to(*point));
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    /// 扇形。角度は、右を0として時計回りのラジアン。
    pub fn wedge(
        &mut self,
        center: Point<Pixels>,
        radius: f32,
        [start, end]: [f32; 2],
        color: impl Into<Hsla>,
    ) {
        let sweep = (end - start).min(TAU);
        // 1つの辺を 2 くらいの長さにすれば、丸く見える。
        let steps = ((sweep * radius / 2.).ceil() as usize).clamp(8, 720);
        let edge = |index: usize| {
            let angle = start + sweep * index as f32 / steps as f32;
            center + point(px(radius * angle.cos()), px(radius * angle.sin()))
        };
        let mut points: Vec<_> = (0..=steps).map(edge).collect();
        if sweep < TAU - 1e-3 {
            points.push(center);
        }
        self.polygon(points, color);
    }

    /// 1行の文字を測る。改行は空白にする（GPUI は改行のある行を扱えない）。
    pub fn line(&self, text: &str, look: &Look) -> Line {
        let text: SharedString = if text.contains(['\r', '\n']) {
            text.replace(['\r', '\n'], " ").into()
        } else {
            text.to_owned().into()
        };
        let thickness = px(1.);
        let run = TextRun {
            len: text.len(),
            font: look.font.clone(),
            color: look.color,
            background_color: None,
            underline: look.underline.then_some(UnderlineStyle {
                thickness,
                color: Some(look.color),
                wavy: false,
            }),
            strikethrough: look
                .strikethrough
                .then_some(StrikethroughStyle { thickness, color: Some(look.color) }),
        };
        let system = self.window.text_system();
        let shaped = system.shape_line(text.clone(), px(look.size), &[run], None);
        Line { shaped, text, look: look.clone() }
    }

    /// `origin` を左上とする、高さ `height` の行に書く。
    pub fn text(&mut self, line: &Line, origin: Point<Pixels>, height: Pixels) {
        let text = || {
            Shape::Text(Text {
                text: line.text.clone(),
                look: line.look.clone(),
                origin,
                height: height.as_f32(),
                width: line.width(),
            })
        };
        if !self.keep(text) {
            let (window, cx) = (&mut *self.window, &mut *self.cx);
            let _ = line.shaped.paint(origin, height, TextAlign::Left, None, window, cx);
        }
    }
}

impl Mark {
    /// `scale` 倍にして、`origin` に動かす。
    pub fn moved(&self, origin: Point<Pixels>, scale: f32) -> Self {
        let place = |at: Point<Pixels>| origin + point(at.x * scale, at.y * scale);
        let area = |bounds: Bounds<Pixels>| {
            Bounds::from_corners(place(bounds.origin), place(bounds.bottom_right()))
        };
        let all = |points: &Vec<Point<Pixels>>| points.iter().map(|at| place(*at)).collect();
        let shape = match &self.shape {
            Shape::Fill(bounds, color) => Shape::Fill(area(*bounds), *color),
            Shape::Polygon(points, color) => Shape::Polygon(all(points), *color),
            Shape::Lines(runs, width, color) => {
                Shape::Lines(runs.iter().map(all).collect(), width * scale, *color)
            }
            Shape::Text(text) => Shape::Text(Text {
                text: text.text.clone(),
                look: Look { size: text.look.size * scale, ..text.look.clone() },
                origin: place(text.origin),
                height: text.height * scale,
                width: text.width * scale,
            }),
        };
        Self { clip: self.clip.map(area), shape }
    }

    fn paint(&self, pen: &mut Pen) {
        match &self.shape {
            Shape::Fill(bounds, color) => pen.fill(*bounds, *color),
            Shape::Polygon(points, color) => pen.polygon(points.clone(), *color),
            Shape::Lines(runs, width, color) => pen.lines(runs.clone(), width.max(0.5), *color),
            // 読めないほど小さい文字は、帯で見せる。
            Shape::Text(text) if text.look.size < 2.5 => {
                let bounds = Bounds::new(
                    text.origin + point(px(0.), px(text.height * 0.3)),
                    gpui::size(px(text.width), px(text.height * 0.4)),
                );
                pen.fill(bounds, text.look.color.opacity(0.35));
            }
            Shape::Text(text) => {
                let line = pen.line(&text.text, &text.look);
                pen.text(&line, text.origin, px(text.height));
            }
        }
    }
}

/// 記録した命令を、`origin` に `scale` 倍で画面に描く。
pub fn replay(
    marks: &[Mark],
    origin: Point<Pixels>,
    scale: f32,
    window: &mut Window,
    cx: &mut App,
) {
    for mark in marks {
        let mark = mark.moved(origin, scale);
        let mut pen = Pen::screen(window, cx);
        match mark.clip {
            Some(clip) => pen.clip(clip, |pen| mark.paint(pen)),
            None => mark.paint(&mut pen),
        }
    }
}

/// 紙ごとの命令。描いた後は変えない。
pub type Drawing = Arc<Vec<Mark>>;
