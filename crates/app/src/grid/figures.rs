//! 画像と図形の、選択・移動・大きさの変更（Q5）。GPUI に依存しない。

use rust_crisp_sheet_core::figure::{Body, Figure, Order, ShapeKind};
use rust_crisp_sheet_core::{EditError, chart::Placement};

use crate::grid::document::Document;
use crate::grid::m6::{ChartBox, Grip};
use crate::grid::state::WorkspaceState;

/// 図形と画像の、いちばん小さい大きさ。
pub const SMALLEST: f64 = 6.;
/// 線をつかめる、線からの近さ。
const NEAR: f32 = 6.;

/// 動かしている図。離すまで、ブックは変えない。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FigureMove {
    pub id: u32,
    pub place: ChartBox,
    /// 線の端が反対の端を越えて、裏返った。
    pub turned: (bool, bool),
}

/// 描くために読んだ図。版が同じ間は使い回し、保存中は直前のものを使う。
#[derive(Debug, Default)]
pub struct FigureCache {
    key: Option<(u64, usize, u64)>,
    pub items: Vec<Figure>,
}

impl FigureCache {
    pub fn update(&mut self, doc: &Document) {
        let place = (doc.id, doc.active_sheet);
        let read = doc.read_book(|book| {
            let key = (place.0, place.1, book.revision());
            if self.key != Some(key) {
                self.key = Some(key);
                self.items = book.figures(place.1).to_vec();
            }
        });
        if read.is_none() && self.key.is_none_or(|(doc, sheet, _)| (doc, sheet) != place) {
            self.key = None;
            self.items.clear();
        }
    }
}

/// 図の中の場所から、つかんだ所を決める。つかめなければ `None`。
pub fn grip(figure: &Figure, x: f32, y: f32, width: f32, height: f32) -> Option<Grip> {
    let Body::Shape(shape) = &figure.body else {
        return inside(x, y, width, height).then(|| edges(x, y, width, height));
    };
    if !shape.kind.is_line() {
        return inside(x, y, width, height).then(|| edges(x, y, width, height));
    }
    let across = if shape.flip.0 { (width, 0.) } else { (0., width) };
    let down = if shape.flip.1 { (height, 0.) } else { (0., height) };
    let near = |ex: f32, ey: f32| (x - ex).hypot(y - ey) <= NEAR + 1.;
    let end = |right: bool, bottom: bool| Some(Grip { left: !right, right, top: !bottom, bottom });
    if near(across.1, down.1) {
        return end(!shape.flip.0, !shape.flip.1);
    }
    if near(across.0, down.0) {
        return end(shape.flip.0, shape.flip.1);
    }
    let (dx, dy) = (across.1 - across.0, down.1 - down.0);
    let length = (dx * dx + dy * dy).max(1e-3);
    let along = (((x - across.0) * dx + (y - down.0) * dy) / length).clamp(0., 1.);
    let away = (x - across.0 - along * dx).hypot(y - down.0 - along * dy);
    (away <= NEAR + shape.width / 2.).then(Grip::default)
}

fn inside(x: f32, y: f32, width: f32, height: f32) -> bool {
    (0. ..width).contains(&x) && (0. ..height).contains(&y)
}

/// 小さい図でも、真ん中をつかんで動かせるようにする。
fn edges(x: f32, y: f32, width: f32, height: f32) -> Grip {
    let mut grip = Grip::at(x, y, width, height);
    if width < 24. && x > width * 0.25 && x < width * 0.75 {
        (grip.left, grip.right) = (false, false);
    }
    if height < 24. && y > height * 0.25 && y < height * 0.75 {
        (grip.top, grip.bottom) = (false, false);
    }
    grip
}

/// つかんだ所を動かした後の、場所と線の裏返り。
pub fn dragged(
    body: &Body,
    from: ChartBox,
    grip: Grip,
    dx: f64,
    dy: f64,
) -> (ChartBox, (bool, bool)) {
    let still = (false, false);
    if grip.is_move() {
        return (from.dragged(grip, dx, dy, (0., 0.)), still);
    }
    match body {
        Body::Shape(shape) if shape.kind.is_line() => {
            let axis = |low: bool, start: f64, size: f64, by: f64| {
                let (moving, fixed) =
                    if low { (start, start + size) } else { (start + size, start) };
                let to = (moving + by).max(0.);
                let turned = if low { to > fixed } else { to < fixed };
                (to.min(fixed), (to - fixed).abs(), turned)
            };
            let (x, width, over_x) = axis(grip.left, from.x, from.width, dx);
            let (y, height, over_y) = axis(grip.top, from.y, from.height, dy);
            (ChartBox { x, y, width, height }, (over_x, over_y))
        }
        // 画像は、角を動かしても縦と横の比を変えない。
        Body::Picture(_) if (grip.left || grip.right) && (grip.top || grip.bottom) => {
            let dx = if grip.left { -dx } else { dx };
            let dy = if grip.top { -dy } else { dy };
            let (width, height) = (from.width.max(1.), from.height.max(1.));
            let least = (SMALLEST / width).max(SMALLEST / height);
            let mut scale = ((width + dx) / width).max((height + dy) / height).max(least);
            // 左上には、シートの端より先へ広がらない。
            if grip.left {
                scale = scale.min((from.x + width) / width);
            }
            if grip.top {
                scale = scale.min((from.y + height) / height);
            }
            let (new_width, new_height) = (width * scale, height * scale);
            let x = if grip.left { from.x + width - new_width } else { from.x };
            let y = if grip.top { from.y + height - new_height } else { from.y };
            let to = ChartBox { x: x.max(0.), y: y.max(0.), width: new_width, height: new_height };
            (to, still)
        }
        _ => (from.dragged(grip, dx, dy, (SMALLEST, SMALLEST)), still),
    }
}

fn busy() -> EditError {
    EditError::Engine("保存中のため変更できません".to_owned())
}

impl WorkspaceState {
    pub fn selected_figure(&self) -> Option<Figure> {
        let (id, doc) = (self.selected_figure?, self.doc());
        doc.read_book(|b| b.figure(doc.active_sheet, id).cloned()).flatten()
    }

    /// 図を選ぶ。グラフを選ぶのはやめる。
    pub fn select_figure(&mut self, id: u32) {
        self.select_chart(None);
        self.selected_figure = Some(id);
    }

    /// 図を足して選ぶ。`place` がなければ、選んでいるセルの左上に置く。
    pub fn insert_figure(
        &mut self,
        body: Body,
        size: (f32, f32),
        place: Option<Placement>,
    ) -> Result<(), EditError> {
        self.commit_before_action()?;
        let (sheet, at) = (self.doc().active_sheet, self.selection_area().first);
        let mut place = place.unwrap_or_else(|| rust_crisp_sheet_core::figure::placed(at, 0., 0.));
        (place.width, place.height) = size;
        let id =
            self.doc_mut().write_book(|b| b.add_figure(sheet, place, body)).ok_or_else(busy)??;
        self.select_figure(id);
        Ok(())
    }

    pub fn insert_shape(&mut self, kind: ShapeKind) -> Result<(), EditError> {
        let size = if kind.is_line() { (160., 0.) } else { (160., 80.) };
        self.insert_figure(Body::Shape(rust_crisp_sheet_core::figure::Shape::new(kind)), size, None)
    }

    /// 選んだ図を変える。
    pub fn change_figure(
        &mut self,
        label: &'static str,
        change: impl FnOnce(&mut Figure),
    ) -> Result<(), EditError> {
        self.commit_before_action()?;
        let Some(id) = self.selected_figure else { return Ok(()) };
        let sheet = self.doc().active_sheet;
        self.doc_mut().write_book(|b| b.change_figure(sheet, id, label, change)).ok_or_else(busy)?
    }

    pub fn order_figure(&mut self, order: Order) -> Result<(), EditError> {
        self.commit_before_action()?;
        let Some(id) = self.selected_figure else { return Ok(()) };
        let sheet = self.doc().active_sheet;
        self.doc_mut().write_book(|b| b.order_figure(sheet, id, order)).ok_or_else(busy)?
    }

    /// 選んだ図を消す。選んでいなければ `false`。
    pub fn remove_figure(&mut self) -> Result<bool, EditError> {
        let Some(id) = self.selected_figure else { return Ok(false) };
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let found = self.doc().read_book(|b| b.figure(sheet, id).is_some()).ok_or_else(busy)?;
        self.selected_figure = None;
        if !found {
            return Ok(false);
        }
        self.doc_mut().write_book(|b| b.remove_figure(sheet, id)).ok_or_else(busy)??;
        Ok(true)
    }

    /// 動かし終えた図の場所を、1回の操作として入れる。
    pub fn drop_figure(&mut self) -> Result<(), EditError> {
        let Some(FigureMove { id, place, turned }) = self.figure_preview.take() else {
            return Ok(());
        };
        let placement = place.placement(&self.doc().sheet_view().sizes, self.hidden_index());
        self.select_figure(id);
        self.change_figure("図の場所", |figure| {
            figure.placement = placement;
            if let Body::Shape(shape) = &mut figure.body {
                shape.flip = (shape.flip.0 != turned.0, shape.flip.1 != turned.1);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_crisp_sheet_core::figure::{Shape, placed};
    use rust_crisp_sheet_core::{ChartId, Pos};

    fn figure(kind: ShapeKind, flip: (bool, bool)) -> Figure {
        let mut shape = Shape::new(kind);
        shape.flip = flip;
        let placement = placed(Pos::new(1, 1), 100., 50.);
        Figure { id: 1, name: String::new(), placement, body: Body::Shape(shape), origin: None }
    }

    #[test]
    fn a_line_is_held_near_it_and_by_its_ends() {
        let line = figure(ShapeKind::Line, (false, true));
        // 左下から右上へ。
        assert_eq!(grip(&line, 50., 25., 100., 50.), Some(Grip::default()));
        assert_eq!(grip(&line, 20., 10., 100., 50.), None);
        let end = grip(&line, 100., 0., 100., 50.).unwrap();
        assert_eq!((end.right, end.top), (true, true));
        // 端を、反対の端の向こうへ動かす。
        let from = ChartBox { x: 100., y: 100., width: 100., height: 50. };
        let (to, turned) = dragged(&line.body, from, end, -150., 70.);
        assert_eq!(to, ChartBox { x: 50., y: 150., width: 50., height: 20. });
        assert_eq!(turned, (true, true));
    }

    #[test]
    fn a_shape_stays_big_enough_to_hold() {
        let shape = figure(ShapeKind::Rect, (false, false));
        let corner = grip(&shape, 99., 49., 100., 50.).unwrap();
        let from = ChartBox { x: 0., y: 0., width: 100., height: 50. };
        let (to, _) = dragged(&shape.body, from, corner, -500., -500.);
        assert_eq!((to.width, to.height), (SMALLEST, SMALLEST));
        assert!(grip(&shape, 5., 5., 10., 10.).unwrap().is_move());
    }

    #[test]
    fn a_figure_is_added_moved_and_removed() {
        let mut ws = WorkspaceState::new();
        ws.selected_chart = Some(ChartId::default());
        ws.insert_shape(ShapeKind::Arrow).unwrap();
        assert_eq!((ws.selected_chart, ws.selected_figure), (None, Some(1)));
        let place = ChartBox { x: 200., y: 100., width: 30., height: 20. };
        ws.figure_preview = Some(FigureMove { id: 1, place, turned: (true, false) });
        ws.drop_figure().unwrap();
        let now = ws.selected_figure().unwrap();
        let sizes = ws.doc().sheet_view().sizes.clone();
        assert_eq!(ChartBox::of(&now.placement, &sizes, ws.hidden_index()), place);
        assert!(matches!(&now.body, Body::Shape(shape) if shape.flip == (true, false)));
        ws.undo().unwrap();
        assert_ne!(ws.selected_figure().unwrap().placement, now.placement);
        assert!(ws.remove_figure().unwrap() && !ws.remove_figure().unwrap());
    }
}
