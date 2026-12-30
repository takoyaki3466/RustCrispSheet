//! 表に重ねる画像と図形（Q5）。

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::address::{Axis, Pos};
use crate::book::{Book, EditError, Result};
use crate::chart::{Placement, clamp_pos_after_delete, clamp_pos_after_insert};
use crate::extras::SheetExtras;
use crate::style::Color;

/// 画像の形式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
}

#[derive(Clone, PartialEq)]
pub struct Picture {
    pub kind: PictureKind,
    pub bytes: Arc<[u8]>,
    /// 切り落とした割合（左・上・右・下）。
    pub crop: [f32; 4],
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({:?}, {} バイト, {:?})", self.kind, self.bytes.len(), self.crop)
    }
}

/// PNG か JPEG として読める中身か。大きさは問わない。
pub fn is_known(bytes: &[u8]) -> bool {
    measure(bytes).is_some()
}

/// 入れられる画像の大きさ。
pub const MAX_PICTURE: usize = 32 << 20;
/// 展開した画像が大きすぎると、メモリが足りなくなる。
const MAX_PIXELS: u64 = 120_000_000;
/// 画面に出せる、1辺の点の数。
const MAX_SIDE: u32 = 16_384;

impl Picture {
    /// 中身から形式を見分ける。PNG と JPEG だけを受け取る。
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> std::result::Result<Self, String> {
        let bytes = bytes.into();
        if bytes.len() > MAX_PICTURE {
            return Err("32MB より大きい画像は入れられません".to_owned());
        }
        let (kind, width, height) = measure(&bytes).ok_or("PNG か JPEG の画像を選んでください")?;
        if u64::from(width) * u64::from(height) > MAX_PIXELS || width.max(height) > MAX_SIDE {
            return Err("縦と横が大きすぎる画像です".to_owned());
        }
        Ok(Self { kind, bytes, crop: [0.; 4] })
    }

    /// 縦と横の点の数。
    pub fn pixels(&self) -> (u32, u32) {
        measure(&self.bytes).map_or((1, 1), |(_, width, height)| (width, height))
    }
}

/// 画像の形式と、幅と高さ。
fn measure(bytes: &[u8]) -> Option<(PictureKind, u32, u32)> {
    let large = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let small = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let real =
        |kind, width: u32, height: u32| (width > 0 && height > 0).then_some((kind, width, height));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return real(PictureKind::Png, large(16)?, large(20)?);
    }
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2;
    loop {
        while *bytes.get(at)? != 0xFF {
            at += 1;
        }
        while *bytes.get(at)? == 0xFF {
            at += 1;
        }
        let mark = bytes[at];
        at += 1;
        match mark {
            0x01 | 0xD0..=0xD8 => {}
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return real(PictureKind::Jpeg, small(at + 5)?.into(), small(at + 3)?.into());
            }
            0xD9 | 0xDA => return None,
            _ => at += usize::from(small(at)?),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShapeKind {
    Rect,
    Rounded,
    Ellipse,
    Line,
    Arrow,
    TextBox,
}

impl ShapeKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rect => "四角",
            Self::Rounded => "角丸の四角",
            Self::Ellipse => "楕円",
            Self::Line => "線",
            Self::Arrow => "矢印",
            Self::TextBox => "文字の箱",
        }
    }

    /// 塗りも文字もない、2つの端を結ぶもの。
    pub fn is_line(self) -> bool {
        matches!(self, Self::Line | Self::Arrow)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub fill: Option<Color>,
    pub line: Option<Color>,
    /// 線の太さ（ポイント）。
    pub width: f32,
    pub text: String,
    pub text_color: Color,
    /// 文字の大きさ（ポイント）。
    pub text_size: f32,
    /// 線の向き。左右と上下を裏返す。
    pub flip: (bool, bool),
}

impl Shape {
    pub fn new(kind: ShapeKind) -> Self {
        let blue = Color::new(0x44, 0x72, 0xC4);
        let (fill, line) = match kind {
            ShapeKind::Line | ShapeKind::Arrow => (None, Some(blue)),
            ShapeKind::TextBox => (Some(Color::WHITE), Some(Color::new(0xBF, 0xBF, 0xBF))),
            _ => (Some(Color::new(0xD9, 0xE2, 0xF3)), Some(blue)),
        };
        Self {
            kind,
            fill,
            line,
            width: if kind.is_line() { 1.5 } else { 1. },
            text: String::new(),
            text_color: Color::BLACK,
            text_size: 11.,
            flip: (false, false),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Picture(Picture),
    Shape(Shape),
}

/// 表に重ねる1つの図。後ろにあるものほど、手前に重なる。
#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    /// シートの中での番号。
    pub id: u32,
    pub name: String,
    pub placement: Placement,
    pub body: Body,
    /// 開いたファイルの、図の部品の中で何番目か。
    pub origin: Option<usize>,
}

/// 重なりの順の動かし方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Front,
    Forward,
    Backward,
    Back,
}

impl Figure {
    pub(crate) fn without_origin(&self) -> Self {
        Self { id: 0, origin: None, ..self.clone() }
    }
}

pub(crate) fn insert_lines(figures: &mut [Figure], axis: Axis, at: u32, count: u32) {
    for figure in figures {
        let anchor = &mut figure.placement.anchor;
        *anchor = clamp_pos_after_insert(*anchor, axis, at, count);
    }
}

pub(crate) fn delete_lines(figures: &mut [Figure], axis: Axis, at: u32, count: u32) {
    for figure in figures {
        let anchor = &mut figure.placement.anchor;
        *anchor = clamp_pos_after_delete(*anchor, axis, at, count);
    }
}

impl Book {
    pub fn figures(&self, sheet: usize) -> &[Figure] {
        &self.extras(sheet).figures
    }

    pub fn figure(&self, sheet: usize, id: u32) -> Option<&Figure> {
        self.figures(sheet).iter().find(|figure| figure.id == id)
    }

    /// 図を足し、番号を返す。
    pub fn add_figure(&mut self, sheet: usize, placement: Placement, body: Body) -> Result<u32> {
        self.check_placement(placement)?;
        let id = self.figures(sheet).iter().map(|figure| figure.id).max().unwrap_or(0) + 1;
        let (stem, label) = match &body {
            Body::Picture(_) => ("画像", "画像を追加"),
            Body::Shape(shape) => (shape.kind.name(), "図形を追加"),
        };
        let taken: BTreeSet<&str> =
            self.figures(sheet).iter().map(|figure| figure.name.as_str()).collect();
        let name = (1..)
            .map(|number| format!("{stem} {number}"))
            .find(|name| !taken.contains(name.as_str()))
            .unwrap_or_default();
        let figure = Figure { id, name, placement, body, origin: None };
        self.change_figures(sheet, label, |figures| figures.push(figure))?;
        Ok(id)
    }

    /// 図を変える。
    pub fn change_figure(
        &mut self,
        sheet: usize,
        id: u32,
        label: &'static str,
        change: impl FnOnce(&mut Figure),
    ) -> Result<()> {
        let Some(old) = self.figure(sheet, id) else { return Err(EditError::OutOfRange) };
        let mut new = old.clone();
        change(&mut new);
        (new.id, new.origin) = (old.id, old.origin);
        if new == *old {
            return Ok(());
        }
        self.check_placement(new.placement)?;
        self.change_figures(sheet, label, |figures| {
            if let Some(figure) = figures.iter_mut().find(|figure| figure.id == id) {
                *figure = new;
            }
        })
    }

    pub fn remove_figure(&mut self, sheet: usize, id: u32) -> Result<()> {
        if self.figure(sheet, id).is_none() {
            return Err(EditError::OutOfRange);
        }
        self.change_figures(sheet, "図を削除", |figures| {
            figures.retain(|figure| figure.id != id)
        })
    }

    /// 重なりの順を変える。
    pub fn order_figure(&mut self, sheet: usize, id: u32, order: Order) -> Result<()> {
        let figures = self.figures(sheet);
        let Some(at) = figures.iter().position(|figure| figure.id == id) else {
            return Err(EditError::OutOfRange);
        };
        let last = figures.len() - 1;
        let to = match order {
            Order::Front => last,
            Order::Forward => (at + 1).min(last),
            Order::Backward => at.saturating_sub(1),
            Order::Back => 0,
        };
        if to == at {
            return Ok(());
        }
        self.change_figures(sheet, "重なりの順", |figures| {
            let figure = figures.remove(at);
            figures.insert(to, figure);
        })
    }

    fn check_placement(&self, place: Placement) -> Result<()> {
        let numbers = [place.offset_x, place.offset_y, place.width, place.height];
        if numbers.iter().any(|n| !n.is_finite() || *n < 0. || *n > 1e6) || !place.anchor.is_valid()
        {
            return Err(EditError::OutOfRange);
        }
        Ok(())
    }

    fn change_figures(
        &mut self,
        sheet: usize,
        label: &'static str,
        change: impl FnOnce(&mut Vec<Figure>),
    ) -> Result<()> {
        self.update_sheet_extras(sheet, label, |extras| change(Arc::make_mut(&mut extras.figures)))
    }

    /// ほかのブックから移す図を、このブックのファイルにある図と名前で対応させる。
    pub fn match_figures(&self, sheets: &mut [(usize, SheetExtras)]) {
        for (sheet, extras) in sheets {
            if extras.figures.is_empty() {
                continue;
            }
            let here = self.figures(*sheet);
            let mut used = BTreeSet::new();
            let mut next = here.iter().map(|figure| figure.id).max().unwrap_or(0);
            for figure in Arc::make_mut(&mut extras.figures) {
                let same = |known: &&Figure| {
                    known.name == figure.name
                        && std::mem::discriminant(&known.body)
                            == std::mem::discriminant(&figure.body)
                        && !used.contains(&known.id)
                };
                let known =
                    here.iter().filter(same).max_by_key(|known| known.origin == figure.origin);
                (figure.id, figure.origin) = match known {
                    Some(known) => (known.id, known.origin),
                    None => {
                        next += 1;
                        (next, None)
                    }
                };
                used.insert(figure.id);
            }
        }
    }
}

/// 範囲の左上に置く。
pub fn placed(at: Pos, width: f32, height: f32) -> Placement {
    Placement { anchor: at, offset_x: 0., offset_y: 0., width, height }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn pictures_are_told_by_their_content() {
        assert_eq!(Picture::new(png(640, 480)).unwrap().pixels(), (640, 480));
        // 先に別の印があり、その後に大きさの印がある JPEG。
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC0, 0, 11, 8, 1, 0x2C, 2, 0x58, 1, 1, 1, 1,
        ];
        let picture = Picture::new(jpeg.to_vec()).unwrap();
        assert_eq!((picture.kind, picture.pixels()), (PictureKind::Jpeg, (600, 300)));
        for bad in
            [b"GIF89a".to_vec(), Vec::new(), png(0, 5), vec![0xFF, 0xD8, 0xFF], png(20_000, 20_000)]
        {
            assert!(Picture::new(bad).is_err());
        }
    }

    #[test]
    fn figures_are_changed_and_undone() {
        let mut book = Book::new();
        let shape = |kind| Body::Shape(Shape::new(kind));
        let at = placed(Pos::new(5, 2), 100., 50.);
        let a = book.add_figure(0, at, shape(ShapeKind::Rect)).unwrap();
        let b = book.add_figure(0, at, shape(ShapeKind::Rect)).unwrap();
        let names = |book: &Book| -> Vec<String> {
            book.figures(0).iter().map(|figure| figure.name.clone()).collect()
        };
        assert_eq!(names(&book), ["四角 1", "四角 2"]);
        book.order_figure(0, a, Order::Front).unwrap();
        assert_eq!(names(&book), ["四角 2", "四角 1"]);
        book.change_figure(0, b, "文字", |figure| {
            if let Body::Shape(shape) = &mut figure.body {
                shape.text = "注意".to_owned();
            }
        })
        .unwrap();
        book.insert(0, Axis::Rows, 2, 3).unwrap();
        assert_eq!(book.figure(0, b).unwrap().placement.anchor, Pos::new(8, 2));
        book.remove_figure(0, a).unwrap();
        for _ in 0..4 {
            book.undo().unwrap();
        }
        assert_eq!(names(&book), ["四角 1", "四角 2"]);
        assert_eq!(book.figure(0, b).unwrap().placement.anchor, Pos::new(5, 2));
        assert!(
            book.add_figure(0, placed(Pos::new(1, 1), f32::NAN, 1.), shape(ShapeKind::Line))
                .is_err()
        );
    }
}
