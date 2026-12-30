//! 表の画面部品・キー操作の割り当て・マウス操作。

pub mod batch;
pub mod commands;
pub mod document;
pub mod figures;
pub mod fill;
pub mod fit;
pub mod geometry;
pub mod m4;
pub mod m5;
pub mod m6;
pub mod paint;
pub mod pointing;
pub mod sections;
pub mod state;
mod state_m4;
pub mod style_ui;
pub mod tsv;
pub mod wrap;

use std::cell::{Cell as StdCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, Div, Entity, FocusHandle, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, actions,
    canvas, div, prelude::*, px,
};
use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::refs::Shape;
use rust_crisp_sheet_core::{Area, Axis, ChartId};

use crate::grid::document::VisibleCache;
use crate::grid::figures::{FigureCache, FigureMove};
use crate::grid::fill::autofill_target;
use crate::grid::geometry::{
    COL_HEADER_HEIGHT, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, GridRect, HitTarget,
    ROW_HEADER_WIDTH, SCROLLBAR_SIZE, hit_test_view, scroll_extent_view, scrollbar_thumb,
};
use crate::grid::m6::{ChartBox, ChartCache, Grip};
use crate::grid::paint::{PaintContext, paint_grid};
use crate::grid::pointing::Frame;
use crate::grid::state::{EditOrigin, WorkspaceState};
use crate::input::TextInput;
use crate::theme::Theme;

actions!(
    grid,
    [
        MoveUp,
        MoveDown,
        MoveLeft,
        MoveRight,
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        JumpUp,
        JumpDown,
        JumpLeft,
        JumpRight,
        SelectJumpUp,
        SelectJumpDown,
        SelectJumpLeft,
        SelectJumpRight,
        TabNext,
        TabPrev,
        EnterNext,
        EnterPrev,
        Home,
        SelectHome,
        CtrlHome,
        SelectCtrlHome,
        CtrlEnd,
        SelectCtrlEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        EditCell,
        ClearCells,
        Cancel,
        Copy,
        Cut,
        Paste,
        FillDown,
        FillRight,
        OpenList,
        Undo,
        Redo,
        SelectAll,
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        ToggleStrikethrough,
        OpenFormat,
        EditNote,
        ShowNames,
        MakeTable,
        RefreshPivot,
        Print,
        OpenWriting,
        ToggleFormula,
        OpenFind,
        OpenReplace,
        ToggleFilter,
        OpenCommandPalette,
        Save,
        SaveAs,
        Open,
        NewBook
    ]
);

pub const GRID_CONTEXT: &str = "Grid";
pub const WORKSPACE_CONTEXT: &str = "Workspace";

/// Excel と同じキー操作を登録する。
pub fn bind_keys(cx: &mut App) {
    let grid = Some(GRID_CONTEXT);
    let ws = Some(WORKSPACE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", MoveUp, grid),
        KeyBinding::new("down", MoveDown, grid),
        KeyBinding::new("left", MoveLeft, grid),
        KeyBinding::new("right", MoveRight, grid),
        KeyBinding::new("shift-up", SelectUp, grid),
        KeyBinding::new("shift-down", SelectDown, grid),
        KeyBinding::new("shift-left", SelectLeft, grid),
        KeyBinding::new("shift-right", SelectRight, grid),
        KeyBinding::new("ctrl-up", JumpUp, grid),
        KeyBinding::new("ctrl-down", JumpDown, grid),
        KeyBinding::new("ctrl-left", JumpLeft, grid),
        KeyBinding::new("ctrl-right", JumpRight, grid),
        KeyBinding::new("ctrl-shift-up", SelectJumpUp, grid),
        KeyBinding::new("ctrl-shift-down", SelectJumpDown, grid),
        KeyBinding::new("ctrl-shift-left", SelectJumpLeft, grid),
        KeyBinding::new("ctrl-shift-right", SelectJumpRight, grid),
        KeyBinding::new("tab", TabNext, grid),
        KeyBinding::new("shift-tab", TabPrev, grid),
        KeyBinding::new("enter", EnterNext, grid),
        KeyBinding::new("shift-enter", EnterPrev, grid),
        KeyBinding::new("home", Home, grid),
        KeyBinding::new("shift-home", SelectHome, grid),
        KeyBinding::new("ctrl-home", CtrlHome, grid),
        KeyBinding::new("ctrl-shift-home", SelectCtrlHome, grid),
        KeyBinding::new("ctrl-end", CtrlEnd, grid),
        KeyBinding::new("ctrl-shift-end", SelectCtrlEnd, grid),
        KeyBinding::new("pageup", PageUp, grid),
        KeyBinding::new("pagedown", PageDown, grid),
        KeyBinding::new("shift-pageup", SelectPageUp, grid),
        KeyBinding::new("shift-pagedown", SelectPageDown, grid),
        KeyBinding::new("f2", EditCell, grid),
        KeyBinding::new("delete", ClearCells, grid),
        KeyBinding::new("backspace", ClearCells, grid),
        KeyBinding::new("escape", Cancel, grid),
        KeyBinding::new("ctrl-c", Copy, grid),
        KeyBinding::new("ctrl-x", Cut, grid),
        KeyBinding::new("ctrl-v", Paste, grid),
        KeyBinding::new("ctrl-d", FillDown, grid),
        KeyBinding::new("ctrl-r", FillRight, grid),
        KeyBinding::new("alt-down", OpenList, grid),
        KeyBinding::new("ctrl-z", Undo, grid),
        KeyBinding::new("ctrl-y", Redo, grid),
        KeyBinding::new("ctrl-shift-z", Redo, grid),
        KeyBinding::new("ctrl-a", SelectAll, grid),
        // M4：書式・検索・フィルター・コマンド検索（ワークスペース全体で受け付ける）
        KeyBinding::new("ctrl-b", ToggleBold, ws),
        KeyBinding::new("ctrl-i", ToggleItalic, ws),
        KeyBinding::new("ctrl-u", ToggleUnderline, ws),
        KeyBinding::new("ctrl-5", ToggleStrikethrough, ws),
        KeyBinding::new("ctrl-1", OpenFormat, ws),
        KeyBinding::new("shift-f2", EditNote, ws),
        KeyBinding::new("ctrl-f3", ShowNames, ws),
        KeyBinding::new("ctrl-t", MakeTable, ws),
        KeyBinding::new("alt-f5", RefreshPivot, ws),
        KeyBinding::new("ctrl-p", Print, ws),
        KeyBinding::new("ctrl-e", OpenWriting, ws),
        KeyBinding::new("ctrl-shift-u", ToggleFormula, ws),
        KeyBinding::new("ctrl-f", OpenFind, ws),
        KeyBinding::new("ctrl-h", OpenReplace, ws),
        KeyBinding::new("ctrl-shift-l", ToggleFilter, ws),
        KeyBinding::new("ctrl-k", OpenCommandPalette, ws),
        KeyBinding::new("ctrl-s", Save, ws),
        KeyBinding::new("ctrl-shift-s", SaveAs, ws),
        KeyBinding::new("ctrl-o", Open, ws),
        KeyBinding::new("ctrl-n", NewBook, ws),
    ]);
}

/// マウスでつかめる、表に重ねたもの。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Chart(ChartId),
    Figure(u32),
}

/// 枠の縁と角の、つかめる幅。
const FRAME_EDGE: f32 = 4.;
const FRAME_CORNER: f32 = 6.;

/// マウスでドラッグ中の種類。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DragMode {
    #[default]
    None,
    SelectCells,
    SelectRows,
    SelectCols,
    ResizeCol {
        col: u32,
        start_x: f32,
        start_width: f32,
    },
    ResizeRow {
        row: u32,
        start_y: f32,
        start_height: f32,
    },
    FillHandle {
        source: Area,
        target: Area,
    },
    Chart {
        id: ChartId,
        grip: Grip,
        from: ChartBox,
        start_x: f32,
        start_y: f32,
    },
    Figure {
        id: u32,
        grip: Grip,
        from: ChartBox,
        start_x: f32,
        start_y: f32,
    },
    /// 数式に入れる参照を選んでいる。
    PointCells,
    PointRows,
    PointCols,
    /// 数式の参照の枠を動かしている。`corner` は、つかんだ角が右か、下か。
    Frame {
        spot: usize,
        shape: Shape,
        corner: Option<(bool, bool)>,
        start: Pos,
    },
    VScrollbar {
        start_y: f32,
        start_scroll: f64,
    },
    HScrollbar {
        start_x: f32,
        start_scroll: f64,
    },
}

/// マウス押下で表に起きた出来事。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridMouseOutcome {
    None,
    FocusGrid,
    DoubleClickCell,
    SelectionChanged,
    FilterButton(u32),
    Chart,
    DoubleClickChart,
    Figure,
    DoubleClickFigure,
}

/// 表の画面操作の状態（描画枠・ドラッグ・カーソル・保存中用の直前キャッシュ）。
pub struct GridInteraction {
    pub bounds: Rc<StdCell<Bounds<Pixels>>>,
    pub visible_cache: Rc<RefCell<VisibleCache>>,
    pub charts: Rc<RefCell<ChartCache>>,
    pub figures: Rc<RefCell<FigureCache>>,
    pub drag: DragMode,
    pub cursor: CursorStyle,
}

impl Default for GridInteraction {
    fn default() -> Self {
        Self {
            bounds: Rc::new(StdCell::new(Bounds::default())),
            visible_cache: Rc::new(RefCell::new(VisibleCache::default())),
            charts: Rc::default(),
            figures: Rc::default(),
            drag: DragMode::None,
            cursor: CursorStyle::Arrow,
        }
    }
}

impl GridInteraction {
    pub fn content_size(&self) -> (f32, f32) {
        let b = self.bounds.get();
        let w = (b.size.width.as_f32() - ROW_HEADER_WIDTH - SCROLLBAR_SIZE).max(0.);
        let h = (b.size.height.as_f32() - COL_HEADER_HEIGHT - SCROLLBAR_SIZE).max(0.);
        (w, h)
    }

    pub fn page_rows(&self) -> u32 {
        let (_, h) = self.content_size();
        ((h / DEFAULT_ROW_HEIGHT).floor() as u32).max(1)
    }

    /// 画面に見えている先頭セル（最低でも 1行目・1列目）。
    pub fn first_visible_pos(&self, ws: &WorkspaceState) -> Pos {
        let (w, h) = self.content_size();
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index();
        let view = ws.doc().sheet_view();
        let row = view.sizes.row_at_local_y(0., view.scroll.y, frozen, hidden, h);
        let col = view.sizes.col_at_local_x(0., view.scroll.x, frozen, w);
        Pos::new(row.max(1), col.max(1))
    }

    pub fn ensure_active_visible(&self, ws: &mut WorkspaceState) {
        let active = ws.active_cell();
        self.ensure_visible(ws, active);
    }

    /// Shift による範囲拡張のときは、伸びた先の端を見えるようにする。
    pub fn ensure_focus_visible(&self, ws: &mut WorkspaceState) {
        let focus = ws.doc().sheet_view().selection.focus;
        self.ensure_visible(ws, focus);
    }

    pub fn ensure_visible(&self, ws: &mut WorkspaceState, pos: Pos) {
        let (w, h) = self.content_size();
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index().clone();
        let view = ws.doc_mut().sheet_view_mut();
        view.sizes.ensure_visible_view(pos, &mut view.scroll, frozen, &hidden, w, h);
    }

    fn local_xy(&self, position: Point<Pixels>) -> (f32, f32, f32, f32) {
        let b = self.bounds.get();
        let x = (position.x - b.origin.x).as_f32();
        let y = (position.y - b.origin.y).as_f32();
        (x, y, b.size.width.as_f32(), b.size.height.as_f32())
    }

    /// その場所にある図かグラフ。重なっていれば、手前のもの。
    fn held_at(&self, ws: &WorkspaceState, x: f32, y: f32) -> Option<(Held, Grip, ChartBox)> {
        let (w, h) = self.content_size();
        let view = ws.doc().sheet_view();
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index();
        let (_, fw) = view.sizes.frozen_cols_layout(frozen, w);
        let (_, fh) = view.sizes.frozen_rows_layout(frozen, hidden, h);
        let (local_x, local_y) = (x - ROW_HEADER_WIDTH, y - COL_HEADER_HEIGHT);
        if !(0. ..w).contains(&local_x) || !(0. ..h).contains(&local_y) {
            return None;
        }
        // 固定した枠の下に隠れた部分は、つかめない。
        let shown = |fixed: (bool, bool)| (fixed.0 || local_x >= fw) && (fixed.1 || local_y >= fh);
        let figure = self.figures.borrow().items.iter().rev().find_map(|figure| {
            let place = ChartBox::of(&figure.placement, &view.sizes, hidden);
            let (left, top, fixed) = place.on_screen(&view.sizes, view.scroll, frozen, hidden);
            let (width, height) = (place.width as f32, place.height as f32);
            let grip = figures::grip(figure, x - left, y - top, width, height)?;
            shown(fixed).then_some((Held::Figure(figure.id), grip, place))
        });
        if figure.is_some() {
            return figure;
        }
        self.charts.borrow().items.iter().rev().find_map(|(id, chart, _)| {
            let place = ChartBox::of(&chart.placement, &view.sizes, hidden);
            let (left, top, fixed) = place.on_screen(&view.sizes, view.scroll, frozen, hidden);
            let (width, height) = (place.width as f32, place.height as f32);
            let inside = (left..left + width).contains(&x)
                && (top..top + height).contains(&y)
                && shown(fixed);
            inside.then(|| (Held::Chart(*id), Grip::at(x - left, y - top, width, height), place))
        })
    }

    /// 参照を選ぶために押した所。列や行の幅を変える所も、見出しとして扱う。
    pub fn reference_target(&self, ws: &WorkspaceState, at: Point<Pixels>) -> HitTarget {
        let (x, y, width, height) = self.local_xy(at);
        let view = ws.doc().sheet_view();
        let away = Area::cell(Pos::new(MAX_ROWS, MAX_COLUMNS));
        let (frozen, hidden) = (ws.current_frozen(), ws.hidden_index());
        let target = hit_test_view(
            &view.sizes,
            view.scroll,
            away,
            frozen,
            hidden,
            None,
            width,
            height,
            x,
            y,
        );
        let under = self.cell_at(ws, at);
        match target {
            HitTarget::ColResize(_) => HitTarget::ColHeader(under.column),
            HitTarget::RowResize(_) => HitTarget::RowHeader(under.row),
            HitTarget::FillHandle => HitTarget::Cell(under),
            target => target,
        }
    }

    /// その場所のセル。表の外なら、一番近い端のセル。
    pub fn cell_at(&self, ws: &WorkspaceState, at: Point<Pixels>) -> Pos {
        let (x, y, ..) = self.local_xy(at);
        let (w, h) = self.content_size();
        let view = ws.doc().sheet_view();
        let (frozen, hidden) = (ws.current_frozen(), ws.hidden_index());
        let column = view.sizes.col_at_local_x(x - ROW_HEADER_WIDTH, view.scroll.x, frozen, w);
        let top = y - COL_HEADER_HEIGHT;
        Pos::new(view.sizes.row_at_local_y(top, view.scroll.y, frozen, hidden, h), column)
    }

    /// 押した所にある参照の枠と、つかんだ角。重なっていれば、後の参照を先に見る。
    pub fn frame_at(
        &self,
        ws: &WorkspaceState,
        frames: &[Frame],
        at: Point<Pixels>,
    ) -> Option<(Frame, Option<(bool, bool)>)> {
        let (x, y, ..) = self.local_xy(at);
        let (w, h) = self.content_size();
        let (x, y) = (x - ROW_HEADER_WIDTH, y - COL_HEADER_HEIGHT);
        if !(0. ..w).contains(&x) || !(0. ..h).contains(&y) {
            return None;
        }
        frames.iter().rev().find_map(|frame| {
            let rect = self.area_rect(ws, frame.area());
            let (left, top) = (rect.x - ROW_HEADER_WIDTH, rect.y - COL_HEADER_HEIGHT);
            let (right, bottom) = (left + rect.width, top + rect.height);
            let near = |a: f32, b: f32, reach: f32| (a - b).abs() <= reach;
            let across = near(x, left, FRAME_CORNER) || near(x, right, FRAME_CORNER);
            let down = near(y, top, FRAME_CORNER) || near(y, bottom, FRAME_CORNER);
            if across && down {
                let corner = (near(x, right, FRAME_CORNER), near(y, bottom, FRAME_CORNER));
                return Some((*frame, Some(corner)));
            }
            let (inside_x, inside_y) = ((left..right).contains(&x), (top..bottom).contains(&y));
            let side = near(x, left, FRAME_EDGE) || near(x, right, FRAME_EDGE);
            let level = near(y, top, FRAME_EDGE) || near(y, bottom, FRAME_EDGE);
            (side && inside_y || level && inside_x).then_some((*frame, None))
        })
    }

    /// 範囲の、表の画面での位置。画面の外にはみ出すこともある。
    pub fn area_rect(&self, ws: &WorkspaceState, area: Area) -> GridRect {
        let (w, h) = self.content_size();
        let view = ws.doc().sheet_view();
        let (sizes, frozen, hidden) = (&view.sizes, ws.current_frozen(), ws.hidden_index());
        let (_, fw) = sizes.frozen_cols_layout(frozen, w);
        let (_, fh) = sizes.frozen_rows_layout(frozen, hidden, h);
        let across = |column: u32| {
            let offset = sizes.col_offset(column);
            if column <= frozen.columns {
                offset as f32
            } else {
                fw + (offset - sizes.col_offset(frozen.columns + 1) - view.scroll.x) as f32
            }
        };
        let down = |row: u32| {
            let offset = sizes.row_offset_visible(row, hidden);
            if row <= frozen.rows {
                offset as f32
            } else {
                fh + (offset - sizes.row_offset_visible(frozen.rows + 1, hidden) - view.scroll.y)
                    as f32
            }
        };
        let last_height =
            if hidden.contains(area.last.row) { 0. } else { sizes.row_height(area.last.row) };
        let (left, top) = (across(area.first.column), down(area.first.row));
        GridRect {
            x: ROW_HEADER_WIDTH + left,
            y: COL_HEADER_HEIGHT + top,
            width: across(area.last.column) + sizes.col_width(area.last.column) - left,
            height: down(area.last.row) + last_height - top,
        }
    }

    pub fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        ws: &mut WorkspaceState,
    ) -> GridMouseOutcome {
        if event.button != MouseButton::Left {
            return GridMouseOutcome::None;
        }
        let (x, y, gw, gh) = self.local_xy(event.position);
        let held = self.held_at(ws, x, y);
        if let Some((Held::Figure(id), grip, from)) = held {
            ws.select_figure(id);
            if event.click_count >= 2 {
                self.drag = DragMode::None;
                return GridMouseOutcome::DoubleClickFigure;
            }
            self.drag = DragMode::Figure { id, grip, from, start_x: x, start_y: y };
            return GridMouseOutcome::Figure;
        }
        if let Some((Held::Chart(id), grip, from)) = held {
            ws.select_chart(Some(id));
            if event.click_count >= 2 {
                self.drag = DragMode::None;
                return GridMouseOutcome::DoubleClickChart;
            }
            self.drag = DragMode::Chart { id, grip, from, start_x: x, start_y: y };
            return GridMouseOutcome::Chart;
        }
        ws.select_chart(None);
        let shift = event.modifiers.shift;
        let first_visible = self.first_visible_pos(ws);
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index().clone();
        let filter_area = {
            let doc = ws.doc();
            doc.read_book(|b| b.filter(doc.active_sheet).map(|f| f.area())).flatten()
        };
        let view = ws.doc().sheet_view();
        let target = hit_test_view(
            &view.sizes,
            view.scroll,
            view.selection.area(),
            frozen,
            &hidden,
            filter_area,
            gw,
            gh,
            x,
            y,
        );

        match target {
            HitTarget::SelectAll => {
                ws.select_all(first_visible);
                GridMouseOutcome::SelectionChanged
            }
            HitTarget::FilterButton(col) => {
                self.drag = DragMode::None;
                GridMouseOutcome::FilterButton(col)
            }
            HitTarget::ColResize(col) => {
                let start_width = ws.doc().sheet_view().sizes.col_width(col);
                self.drag = DragMode::ResizeCol { col, start_x: x, start_width };
                GridMouseOutcome::FocusGrid
            }
            HitTarget::RowResize(row) => {
                let start_height = ws.doc().sheet_view().sizes.row_height(row);
                self.drag = DragMode::ResizeRow { row, start_y: y, start_height };
                GridMouseOutcome::FocusGrid
            }
            HitTarget::ColHeader(col) => {
                ws.doc_mut().sheet_view_mut().selection.select_col(col, shift, first_visible.row);
                self.drag = DragMode::SelectCols;
                GridMouseOutcome::SelectionChanged
            }
            HitTarget::RowHeader(row) => {
                ws.doc_mut().sheet_view_mut().selection.select_row(
                    row,
                    shift,
                    first_visible.column,
                );
                self.drag = DragMode::SelectRows;
                GridMouseOutcome::SelectionChanged
            }
            HitTarget::FillHandle => {
                let area = ws.selection_area();
                self.drag = DragMode::FillHandle { source: area, target: area };
                GridMouseOutcome::FocusGrid
            }
            HitTarget::Cell(pos) => {
                if event.click_count >= 2 {
                    ws.select_cell(pos, false);
                    self.drag = DragMode::None;
                    return GridMouseOutcome::DoubleClickCell;
                }
                ws.select_cell(pos, shift);
                self.drag = DragMode::SelectCells;
                GridMouseOutcome::SelectionChanged
            }
            HitTarget::VScrollbar => {
                let (cw, ch) = self.content_size();
                let doc = ws.doc();
                let (ur, uc) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
                let view = doc.sheet_view();
                let (_, max_y) = scroll_extent_view(
                    &view.sizes,
                    ur,
                    uc,
                    view.selection.active,
                    view.scroll,
                    frozen,
                    &hidden,
                    cw,
                    ch,
                );
                let (ty, th) = scrollbar_thumb(ch, ch, max_y, view.scroll.y);
                let local_y = y - COL_HEADER_HEIGHT;
                if local_y < ty || local_y > ty + th {
                    let ratio = ((local_y - th * 0.5) / (ch - th).max(1.)).clamp(0., 1.);
                    ws.doc_mut().sheet_view_mut().scroll.y = f64::from(ratio) * max_y;
                }
                self.drag = DragMode::VScrollbar {
                    start_y: y,
                    start_scroll: ws.doc().sheet_view().scroll.y,
                };
                GridMouseOutcome::FocusGrid
            }
            HitTarget::HScrollbar => {
                let (cw, ch) = self.content_size();
                let doc = ws.doc();
                let (ur, uc) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
                let view = doc.sheet_view();
                let (max_x, _) = scroll_extent_view(
                    &view.sizes,
                    ur,
                    uc,
                    view.selection.active,
                    view.scroll,
                    frozen,
                    &hidden,
                    cw,
                    ch,
                );
                let (tx, tw) = scrollbar_thumb(cw, cw, max_x, view.scroll.x);
                let local_x = x - ROW_HEADER_WIDTH;
                if local_x < tx || local_x > tx + tw {
                    let ratio = ((local_x - tw * 0.5) / (cw - tw).max(1.)).clamp(0., 1.);
                    ws.doc_mut().sheet_view_mut().scroll.x = f64::from(ratio) * max_x;
                }
                self.drag = DragMode::HScrollbar {
                    start_x: x,
                    start_scroll: ws.doc().sheet_view().scroll.x,
                };
                GridMouseOutcome::FocusGrid
            }
            HitTarget::Outside => GridMouseOutcome::None,
        }
    }

    pub fn on_mouse_move(&mut self, event: &MouseMoveEvent, ws: &mut WorkspaceState) -> bool {
        let (x, y, gw, gh) = self.local_xy(event.position);
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index().clone();
        if self.drag == DragMode::None {
            let filter_area = {
                let doc = ws.doc();
                doc.read_book(|b| b.filter(doc.active_sheet).map(|f| f.area())).flatten()
            };
            let view = ws.doc().sheet_view();
            let hit = hit_test_view(
                &view.sizes,
                view.scroll,
                view.selection.area(),
                frozen,
                &hidden,
                filter_area,
                gw,
                gh,
                x,
                y,
            );
            let on_chart = self.held_at(ws, x, y).map(|(_, grip, _)| match grip {
                Grip { left: true, top: true, .. } | Grip { right: true, bottom: true, .. } => {
                    CursorStyle::ResizeUpLeftDownRight
                }
                Grip { left: true, bottom: true, .. } | Grip { right: true, top: true, .. } => {
                    CursorStyle::ResizeUpRightDownLeft
                }
                Grip { left: true, .. } | Grip { right: true, .. } => CursorStyle::ResizeLeftRight,
                Grip { top: true, .. } | Grip { bottom: true, .. } => CursorStyle::ResizeUpDown,
                _ => CursorStyle::PointingHand,
            });
            let next_cursor = match hit {
                _ if on_chart.is_some() => on_chart.unwrap_or(CursorStyle::Arrow),
                HitTarget::ColResize(_) => CursorStyle::ResizeLeftRight,
                HitTarget::RowResize(_) => CursorStyle::ResizeUpDown,
                HitTarget::FillHandle => CursorStyle::Crosshair,
                HitTarget::FilterButton(_) => CursorStyle::PointingHand,
                _ => CursorStyle::Arrow,
            };
            if next_cursor != self.cursor {
                self.cursor = next_cursor;
                return true;
            }
            return false;
        }
        if !event.dragging() {
            self.drag = DragMode::None;
            ws.chart_preview = None;
            ws.figure_preview = None;
            return true;
        }

        let (cw, ch) = self.content_size();
        let first_visible = self.first_visible_pos(ws);
        match self.drag.clone() {
            // 数式の参照は、画面の側で扱う。
            DragMode::None
            | DragMode::PointCells
            | DragMode::PointRows
            | DragMode::PointCols
            | DragMode::Frame { .. } => false,
            DragMode::SelectCells => {
                let (col, row) = {
                    let view = ws.doc().sheet_view();
                    let col =
                        view.sizes.col_at_local_x(x - ROW_HEADER_WIDTH, view.scroll.x, frozen, cw);
                    let row = view.sizes.row_at_local_y(
                        y - COL_HEADER_HEIGHT,
                        view.scroll.y,
                        frozen,
                        &hidden,
                        ch,
                    );
                    (col, row)
                };
                ws.select_cell(Pos::new(row, col), true);
                true
            }
            DragMode::SelectRows => {
                let view = ws.doc_mut().sheet_view_mut();
                let row = view.sizes.row_at_local_y(
                    y - COL_HEADER_HEIGHT,
                    view.scroll.y,
                    frozen,
                    &hidden,
                    ch,
                );
                view.selection.select_row(row, true, first_visible.column);
                true
            }
            DragMode::SelectCols => {
                let view = ws.doc_mut().sheet_view_mut();
                let col =
                    view.sizes.col_at_local_x(x - ROW_HEADER_WIDTH, view.scroll.x, frozen, cw);
                view.selection.select_col(col, true, first_visible.row);
                true
            }
            DragMode::ResizeCol { col, start_x, start_width } => {
                ws.doc_mut().sheet_view_mut().sizes.set_col_width(col, start_width + (x - start_x));
                true
            }
            DragMode::ResizeRow { row, start_y, start_height } => {
                ws.doc_mut()
                    .sheet_view_mut()
                    .sizes
                    .set_row_height(row, start_height + (y - start_y));
                true
            }
            DragMode::FillHandle { source, .. } => {
                let view = ws.doc().sheet_view();
                let col =
                    view.sizes.col_at_local_x(x - ROW_HEADER_WIDTH, view.scroll.x, frozen, cw);
                let row = view.sizes.row_at_local_y(
                    y - COL_HEADER_HEIGHT,
                    view.scroll.y,
                    frozen,
                    &hidden,
                    ch,
                );
                let target = autofill_target(source, Pos::new(row, col));
                self.drag = DragMode::FillHandle { source, target };
                true
            }
            DragMode::Chart { id, grip, from, start_x, start_y } => {
                let (dx, dy) = (f64::from(x - start_x), f64::from(y - start_y));
                // 選ぶだけのときに、わずかに動かさない。
                if ws.chart_preview.is_none() && dx.abs().max(dy.abs()) < 3. {
                    return false;
                }
                ws.chart_preview = Some((id, from.dragged(grip, dx, dy, m6::SMALLEST)));
                true
            }
            DragMode::Figure { id, grip, from, start_x, start_y } => {
                let (dx, dy) = (f64::from(x - start_x), f64::from(y - start_y));
                if ws.figure_preview.is_none() && dx.abs().max(dy.abs()) < 3. {
                    return false;
                }
                let cache = self.figures.borrow();
                let Some(figure) = cache.items.iter().find(|figure| figure.id == id) else {
                    return false;
                };
                let (place, turned) = figures::dragged(&figure.body, from, grip, dx, dy);
                ws.figure_preview = Some(FigureMove { id, place, turned });
                true
            }
            DragMode::VScrollbar { start_y, start_scroll } => {
                let doc = ws.doc();
                let (ur, uc) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
                let view = doc.sheet_view();
                let (_, max_y) = scroll_extent_view(
                    &view.sizes,
                    ur,
                    uc,
                    view.selection.active,
                    view.scroll,
                    frozen,
                    &hidden,
                    cw,
                    ch,
                );
                let (_, th) = scrollbar_thumb(ch, ch, max_y, start_scroll);
                let travel = (ch - th).max(1.);
                let delta = f64::from(y - start_y) / f64::from(travel) * max_y;
                ws.doc_mut().sheet_view_mut().scroll.y = (start_scroll + delta).clamp(0., max_y);
                true
            }
            DragMode::HScrollbar { start_x, start_scroll } => {
                let doc = ws.doc();
                let (ur, uc) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
                let view = doc.sheet_view();
                let (max_x, _) = scroll_extent_view(
                    &view.sizes,
                    ur,
                    uc,
                    view.selection.active,
                    view.scroll,
                    frozen,
                    &hidden,
                    cw,
                    ch,
                );
                let (_, tw) = scrollbar_thumb(cw, cw, max_x, start_scroll);
                let travel = (cw - tw).max(1.);
                let delta = f64::from(x - start_x) / f64::from(travel) * max_x;
                ws.doc_mut().sheet_view_mut().scroll.x = (start_scroll + delta).clamp(0., max_x);
                true
            }
        }
    }

    pub fn on_mouse_up(&mut self, _: &MouseUpEvent, ws: &mut WorkspaceState) -> bool {
        let drag = std::mem::take(&mut self.drag);
        if let DragMode::FillHandle { source, target } = drag
            && source != target
            && let Err(err) = ws.autofill(source, target)
        {
            ws.set_error(err.to_string());
        }
        if matches!(drag, DragMode::Chart { .. })
            && let Err(err) = ws.drop_chart()
        {
            ws.set_error(err.to_string());
        }
        if matches!(drag, DragMode::Figure { .. })
            && let Err(err) = ws.drop_figure()
        {
            ws.set_error(err.to_string());
        }
        let axis = match drag {
            DragMode::ResizeCol { .. } => Some(Axis::Columns),
            DragMode::ResizeRow { .. } => Some(Axis::Rows),
            _ => None,
        };
        if let Some(axis) = axis
            && let Err(err) = ws.commit_sizes(axis)
        {
            ws.doc_mut().sync_sizes();
            ws.set_error(err.to_string());
        }
        drag != DragMode::None
    }

    pub fn on_scroll(&self, event: &ScrollEvent, ws: &mut WorkspaceState) {
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(p) => (p.x.as_f32(), p.y.as_f32()),
            ScrollDelta::Lines(l) => (l.x * DEFAULT_COL_WIDTH * 0.5, l.y * DEFAULT_ROW_HEIGHT * 3.),
        };
        let (sx, sy) = if event.modifiers.shift && dx.abs() < 0.01 { (dy, 0.) } else { (dx, dy) };
        let (cw, ch) = self.content_size();
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index().clone();
        let doc = ws.doc();
        let (ur, uc) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
        let view = doc.sheet_view();
        let (max_x, max_y) = scroll_extent_view(
            &view.sizes,
            ur,
            uc,
            view.selection.active,
            view.scroll,
            frozen,
            &hidden,
            cw,
            ch,
        );
        let scroll = &mut ws.doc_mut().sheet_view_mut().scroll;
        scroll.x = (scroll.x - f64::from(sx)).clamp(0., max_x.max(scroll.x));
        scroll.y = (scroll.y - f64::from(sy)).clamp(0., max_y.max(scroll.y));
    }
}

/// 表のセルの上に重ねるもの。
pub struct Layers {
    pub charts: Vec<AnyElement>,
    pub frames: Vec<Frame>,
}

/// 編集欄の1行の高さ。
pub const EDIT_LINE: f32 = 20.;

/// 表のキャンバスと、セル内の編集欄（編集中のみ）を組み立てる。
/// 広い文章欄で編集しているときは、セルの上に編集欄を出さない。
pub fn render_grid_canvas(
    ws: &WorkspaceState,
    interaction: &GridInteraction,
    grid_focus: &FocusHandle,
    cell_input: &Entity<TextInput>,
    theme: Theme,
    Layers { charts, frames }: Layers,
    cx: &mut App,
) -> Div {
    let doc = ws.doc();
    let doc_id = doc.id;
    let sheet = doc.active_sheet;
    let shared_file = doc.shared_file();
    let view = doc.sheet_view().clone();
    let hidden = ws.hidden_index().clone();
    let frozen = ws.current_frozen();
    let fill_preview = match &interaction.drag {
        DragMode::FillHandle { target, .. } => Some(*target),
        _ => None,
    };
    let marquee = ws
        .clipboard
        .as_ref()
        .filter(|c| c.source_doc_id == doc_id && c.source_sheet == sheet)
        .map(|c| c.source_area);
    let find_matches: Vec<Pos> = if ws.side_panel == Some(crate::grid::m4::SidePanel::FindReplace) {
        ws.find_replace.matches.iter().filter(|m| m.sheet == sheet).map(|m| m.at).collect()
    } else {
        Vec::new()
    };
    let dragging_vbar = matches!(interaction.drag, DragMode::VScrollbar { .. });
    let dragging_hbar = matches!(interaction.drag, DragMode::HScrollbar { .. });
    let editing_in_cell = ws.editing.as_ref().filter(|e| {
        e.doc_id == doc_id
            && e.sheet == sheet
            && matches!(e.origin, EditOrigin::Overwrite | EditOrigin::InCell)
    });
    let is_editing_in_cell = editing_in_cell.is_some();
    let is_peeking = ws.is_peeking();

    let mut pending = BTreeMap::new();
    for item in &ws.pending_commits {
        if item.doc_id == doc_id && item.sheet == sheet {
            pending.insert(item.cell, item.text.clone());
        }
    }

    let bounds_cell = interaction.bounds.clone();
    let cache_cell = interaction.visible_cache.clone();
    let focus_clone = grid_focus.clone();
    let input_clone = cell_input.clone();
    let hidden_for_paint = hidden.clone();

    let grid_canvas = canvas(
        move |bounds, window, _| {
            let before = bounds_cell.replace(bounds);
            // グラフと入力欄の位置は、前に測った大きさで決めてある。変わったら描き直す。
            if before.size != bounds.size {
                window.on_next_frame(|window, _| window.refresh());
            }
            bounds
        },
        move |bounds, _, window, cx| {
            let guard = shared_file.try_lock().ok();
            let mut cache = cache_cell.borrow_mut();
            let ctx = PaintContext {
                doc_id,
                book: guard.as_deref().map(|file| &file.book),
                sheet,
                selection: view.selection,
                scroll: view.scroll,
                sizes: &view.sizes,
                hidden: &hidden_for_paint,
                theme,
                fill_preview,
                frames: &frames,
                is_peeking,
                marquee,
                find_matches: &find_matches,
                dragging_vbar,
                dragging_hbar,
                is_editing_in_cell,
                grid_focus: &focus_clone,
                cell_input: &input_clone,
                pending: &pending,
            };
            paint_grid(bounds, &ctx, &mut cache, window, cx);
        },
    )
    .size_full();

    // セル内編集欄を、選択セル（結合セルなら左上）の場所に重ねる。変換中の文字もここに出る（P11）。
    let (cw, ch) = interaction.content_size();
    let editor_overlay = editing_in_cell.filter(|_| !ws.writing).map(|edit| {
        let rect = doc
            .sheet_view()
            .sizes
            .cell_rect_view(edit.cell, doc.sheet_view().scroll, frozen, &hidden, cw, ch)
            .unwrap_or_else(|| {
                doc.sheet_view().sizes.cell_rect(edit.cell, doc.sheet_view().scroll)
            });
        cell_input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
        let border_color = if edit.error.is_some() { theme.danger } else { theme.accent };
        let error_tip = edit.error.clone();
        // 列の幅で折り返し、下へ広がる。下に入らなければ、上へずらす。
        let lines = cell_input.read(cx).line_count() as f32;
        let height = rect.height.max(lines * EDIT_LINE + 6.);
        let top = rect.y.min(COL_HEADER_HEIGHT + ch - height).max(COL_HEADER_HEIGHT);
        div()
            .absolute()
            .left(px(rect.x.max(ROW_HEADER_WIDTH)))
            .top(px(top))
            .w(px(rect.width.max(120.)))
            // 右端のセルでは、理由の文が切れないように左へ寄せる。
            .when(error_tip.is_some(), |d| {
                d.left(px(rect.x.min(ROW_HEADER_WIDTH + cw - 240.).max(ROW_HEADER_WIDTH)))
                    .w(px(rect.width.max(240.)))
            })
            // 欄の中を押したときに、表が確定しないようにする。
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .min_h(px(rect.height.max(26.)))
                    .line_height(px(EDIT_LINE))
                    .px(px(6.))
                    .bg(theme.card)
                    .border_2()
                    .border_color(border_color)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .child(cell_input.clone()),
            )
            .when_some(error_tip, |d, message| {
                d.child(
                    div()
                        .mt(px(4.))
                        .max_w(px(360.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(theme.card)
                        .border_1()
                        .border_color(theme.danger)
                        .shadow_md()
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .child(message),
                )
            })
    });

    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .cursor(interaction.cursor)
        .child(grid_canvas)
        .children(charts)
        .children(editor_overlay)
}
