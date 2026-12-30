//! 打っている数式へのセル参照の入力（R1）：表を押す・矢印・F4・枠の操作・色分け・範囲の中身の吹き出し。

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnyElement, App, Context, CursorStyle, Entity, Focusable, Modifiers, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Window, deferred, div, prelude::*, px,
};
use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::entry::{self, Spot};
use table_editor_core::{Area, Book, unfold};

use crate::grid::DragMode;
use crate::grid::batch::{
    MoveDir, SYNC_SUMMARY_CELLS, SelectionSummary, selection_summary_cancelable, summary_rect_cells,
};
use crate::grid::geometry::{COL_HEADER_HEIGHT, HitTarget, ROW_HEADER_WIDTH};
use crate::grid::pointing::{Frame, heading};
use crate::grid::state::{EditOrigin, EditState};
use crate::input::{Decor, Mark, TextInput};
use crate::theme::alpha;
use crate::views::Root;

/// 吹き出しの高さと、端に寄せるときに見込む幅。
const TIP_HEIGHT: f32 = 30.;
const TIP_WIDTH: f32 = 300.;

/// 参照に選んでいる範囲の中身。
pub(crate) struct Region {
    key: (u64, usize, Area),
    heading: Option<String>,
    /// まだ数え終わっていなければ `None`。
    summary: Option<SelectionSummary>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Region {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Root {
    /// いま打っている入力欄。
    pub(crate) fn editor(&self, edit: &EditState) -> &Entity<TextInput> {
        match edit.origin {
            EditOrigin::FormulaBar => &self.formula_input,
            EditOrigin::Overwrite | EditOrigin::InCell => &self.cell_input,
        }
    }

    /// 数式を打っている欄の、選んでいる範囲。
    fn held(&self, cx: &App) -> Option<Range<usize>> {
        let edit = self.workspace.formula_edit()?;
        let input = self.editor(edit).read(cx);
        (!input.is_composing()).then(|| input.selected_range())
    }

    /// 書き換えた数式を両方の入力欄に写し、打っている欄へ戻る。
    fn show_formula(
        &mut self,
        text: &str,
        held: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for input in [&self.cell_input, &self.formula_input] {
            input.update(cx, |input, cx| {
                input.set_text_silent(text, true, window, cx);
                input.select_range(held.clone(), window, cx);
            });
        }
        self.focus_editor(window, cx);
        cx.notify();
    }

    fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.workspace.editing {
            let focus = self.editor(edit).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    fn write_reference(
        &mut self,
        written: Option<(String, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match written {
            Some((text, cursor)) => self.show_formula(&text, cursor..cursor, window, cx),
            None => {
                self.workspace.set_info("裏の処理が終わるまで、お待ちください");
                cx.notify();
            }
        }
    }

    /// 数式を打っている途中なら、確定せずに `index` のシートを見せる。
    pub(crate) fn peek_sheet(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(held) = self.held(cx) else { return false };
        if !self.workspace.peek_sheet(index) {
            return false;
        }
        let text = self.workspace.editing.as_ref().map(|edit| edit.text.clone());
        self.show_formula(&text.unwrap_or_default(), held, window, cx);
        true
    }

    // ---- マウス ----

    /// 数式を打っている途中で、表を押した。受け取ったら `true`。
    pub(crate) fn point_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(held) = self.held(cx) else { return false };
        let (at, held_keys) = (event.position, event.modifiers);
        let target = self.grid.reference_target(&self.workspace, at);
        if matches!(target, HitTarget::VScrollbar | HitTarget::HScrollbar) {
            self.grid.on_mouse_down(event, &mut self.workspace);
            window.prevent_default();
            cx.notify();
            return true;
        }
        let spots = self.workspace.formula_spots();
        let frames = self.workspace.frames(&spots, None);
        // 2回目の押下は、入れたばかりの参照を広げるためのもの。
        if event.click_count < 2
            && let Some((frame, corner)) = self.grid.frame_at(&self.workspace, &frames, at)
        {
            let Frame { spot, shape, .. } = frame;
            let (area, under) = (frame.area(), self.grid.cell_at(&self.workspace, at));
            // 縁の外側をつかんでも、範囲の中のセルから数える。
            let start = Pos::new(
                under.row.clamp(area.first.row, area.last.row),
                under.column.clamp(area.first.column, area.last.column),
            );
            self.grid.drag = DragMode::Frame { spot, shape, corner, start };
            let text = self.workspace.editing.as_ref().map(|edit| edit.text.clone());
            window.prevent_default();
            self.show_formula(&text.unwrap_or_default(), spots[spot].range.clone(), window, cx);
            return true;
        }
        if event.click_count >= 2
            && matches!(target, HitTarget::Cell(_))
            && self.workspace.pointing(&held).is_some()
        {
            window.prevent_default();
            self.grid.drag = DragMode::None;
            if let Some((text, cursor)) = self.workspace.point_to_end(&held) {
                self.show_formula(&text, cursor..cursor, window, cx);
            }
            return true;
        }
        let Some(slot) = self.workspace.slot(&held, held_keys.control) else { return false };
        let last = self.workspace.pointing(&held);
        let last = last.filter(|last| last.sheet == self.workspace.doc().active_sheet);
        let from = last.map(|last| last.selection).filter(|_| held_keys.shift);
        let (drag, selection) = match target {
            HitTarget::Cell(pos) => (DragMode::PointCells, self.workspace.pick(from, pos)),
            HitTarget::ColHeader(column) => {
                let mut selection = from.unwrap_or_default();
                selection.select_col(column, from.is_some(), 1);
                (DragMode::PointCols, selection)
            }
            HitTarget::RowHeader(row) => {
                let mut selection = from.unwrap_or_default();
                selection.select_row(row, from.is_some(), 1);
                (DragMode::PointRows, selection)
            }
            // 左上の角など。打っている内容に触れない。
            _ => {
                window.prevent_default();
                return true;
            }
        };
        window.prevent_default();
        self.grid.drag = drag;
        let written = self.workspace.point(slot, selection);
        self.write_reference(written, window, cx);
        true
    }

    /// 参照や枠を選んでいる間に、マウスを動かした。受け取ったら `true`。
    pub(crate) fn point_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let drag = self.grid.drag.clone();
        if drag == DragMode::None {
            return self.point_hover(event, cx);
        }
        let ours = matches!(
            drag,
            DragMode::PointCells
                | DragMode::PointRows
                | DragMode::PointCols
                | DragMode::Frame { .. }
        );
        if !ours {
            return false;
        }
        let held = self.held(cx).filter(|_| event.dragging());
        let Some(held) = held else {
            self.grid.drag = DragMode::None;
            cx.notify();
            return true;
        };
        let under = self.grid.cell_at(&self.workspace, event.position);
        if let DragMode::Frame { spot, shape, corner, start } = drag {
            let area = dragged(shape.into(), corner, start, under);
            let now = self.workspace.formula_spots().get(spot).map(Spot::area);
            if now.is_some_and(|now| now != area)
                && let Some((text, range)) = self.workspace.move_spot(spot, shape, area)
            {
                self.show_formula(&text, range, window, cx);
            }
            return true;
        }
        let Some(last) = self.workspace.pointing(&held).map(|last| last.selection) else {
            self.grid.drag = DragMode::None;
            return true;
        };
        let mut selection = last;
        match drag {
            DragMode::PointRows => selection.select_row(under.row, true, 1),
            DragMode::PointCols => selection.select_col(under.column, true, 1),
            _ if last.focus == under => return true,
            _ => selection = self.workspace.pick(Some(last), under),
        }
        if selection != last
            && let Some(slot) = self.workspace.slot(&held, false)
        {
            let written = self.workspace.point(slot, selection);
            self.write_reference(written, window, cx);
        }
        true
    }

    /// 枠の上では、できることに合わせてマウスの形を変える。
    fn point_hover(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        if self.workspace.formula_edit().is_none() {
            return false;
        }
        let spots = self.workspace.formula_spots();
        let frames = self.workspace.frames(&spots, None);
        let grip = self.grid.frame_at(&self.workspace, &frames, event.position);
        let cursor = match grip {
            Some((_, Some((right, bottom)))) if right == bottom => {
                CursorStyle::ResizeUpLeftDownRight
            }
            Some((_, Some(_))) => CursorStyle::ResizeUpRightDownLeft,
            Some((_, None)) => CursorStyle::OpenHand,
            None => CursorStyle::Arrow,
        };
        if self.grid.cursor != cursor {
            self.grid.cursor = cursor;
            cx.notify();
        }
        true
    }

    /// マウスを離した。数式を打っている間は、入力欄に触れない。
    pub(crate) fn release_mouse(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.grid.on_mouse_up(event, &mut self.workspace) {
            if !self.workspace.is_editing() {
                self.sync_inputs(window, cx);
            }
            cx.notify();
        }
    }

    // ---- キー ----

    /// 参照の選択と F4 のキー。受け取ったら `true`。変換中は呼ばれない。
    pub(crate) fn on_point_key(
        &mut self,
        key: &str,
        keys: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if keys.alt || keys.platform {
            return false;
        }
        let Some(held) = self.held(cx) else { return false };
        if key == "f4" && !keys.control && !keys.shift {
            if let Some((text, held)) = self.workspace.cycle_marks(&held) {
                self.show_formula(&text, held, window, cx);
            }
            return true;
        }
        let dir = match key {
            "up" => MoveDir::Up,
            "down" => MoveDir::Down,
            "left" => MoveDir::Left,
            "right" => MoveDir::Right,
            _ => return false,
        };
        if self.workspace.slot(&held, false).is_none() {
            return false;
        }
        let written = self.workspace.point_arrow(&held, dir, keys.shift, keys.control);
        self.write_reference(written, window, cx);
        // 動いた先が見えるようにする。
        if let Some(edit) = &self.workspace.editing
            && let Some(last) = &edit.pointing
        {
            let focus = last.selection.focus;
            self.grid.ensure_visible(&mut self.workspace, focus);
        }
        true
    }

    // ---- 見せ方 ----

    /// 数式の色分けを入力欄に渡し、表に出す枠を返す。描くたびに呼ぶ。
    pub(crate) fn dress_formula(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<Frame> {
        let theme = self.theme;
        let spots = self.workspace.formula_spots();
        let mut decor = Decor::default();
        let mut frames = Vec::new();
        self.own_reference = self.workspace.refers_to_itself(&spots);
        if let Some(edit) = self.workspace.editing.as_ref().filter(|e| e.text.starts_with('=')) {
            let over = [&self.cell_input, &self.formula_input]
                .into_iter()
                .find_map(|input| input.read(cx).hovered())
                .filter(|_| !matches!(self.grid.drag, DragMode::Frame { .. }));
            let plain = Mark { range: 0..0, color: None, bold: false, back: None, id: None };
            decor.text.clone_from(&edit.text);
            decor.marks.extend(unfold::names(&edit.text).into_iter().map(|range| Mark {
                range,
                bold: true,
                ..plain.clone()
            }));
            decor.marks.extend(spots.iter().enumerate().map(|(index, spot)| {
                let color = theme.refs[spot.color % theme.refs.len()];
                let back = (over == Some(index)).then(|| alpha(color, 0.16).into());
                Mark {
                    range: spot.range.clone(),
                    color: Some(color),
                    back,
                    id: Some(index),
                    ..plain.clone()
                }
            }));
            frames = self.workspace.frames(&spots, over);
        }
        let decor = Rc::new(decor);
        for input in [&self.cell_input, &self.formula_input] {
            input.update(cx, |input, _| input.set_decor(decor.clone()));
        }
        self.refresh_region(&spots, window, cx);
        frames
    }

    /// いま選んでいる参照の範囲。
    fn region_area(&self, spots: &[Spot], cx: &App) -> Option<Area> {
        if let DragMode::Frame { spot, .. } = self.grid.drag {
            return spots.get(spot).map(Spot::area);
        }
        let last = self.workspace.pointing(&self.held(cx)?)?;
        let here = last.sheet == self.workspace.doc().active_sheet;
        let spot = spots.iter().find(|spot| spot.range.end == last.range.end)?;
        here.then(|| spot.area())
    }

    /// 選んでいる範囲の中身を数える。大きければ裏で数え、終わるまでは行と列の数だけを見せる。
    fn refresh_region(&mut self, spots: &[Spot], window: &Window, cx: &mut Context<Self>) {
        let Some(area) = self.region_area(spots, cx) else {
            self.region = None;
            return;
        };
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let key = (doc.id, sheet, area);
        if self.region.as_ref().is_some_and(|region| region.key == key) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let count = move |book: &Book, cancel: &AtomicBool| {
            (heading(book, sheet, area), selection_summary_cancelable(book, sheet, area, cancel))
        };
        let quick = doc.read_book(|book| {
            let small = summary_rect_cells(book, sheet, area) <= SYNC_SUMMARY_CELLS;
            small.then(|| count(book, &cancel))
        });
        let shared = doc.shared_file();
        let (heading, summary) = quick.clone().flatten().unwrap_or_default();
        self.region = Some(Region { key, heading, summary, cancel: cancel.clone() });
        if quick.flatten().is_some() {
            return;
        }
        let task = cx.background_executor().spawn(async move {
            let guard = shared.lock().ok()?;
            Some(count(&guard.book, &cancel))
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |root, cx| {
                if let Some((heading, summary)) = found
                    && let Some(region) = root.region.as_mut().filter(|region| region.key == key)
                {
                    (region.heading, region.summary) = (heading, summary);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 選んでいる範囲の中身の吹き出し。
    pub(crate) fn region_tip(&self) -> Option<AnyElement> {
        let region = self.region.as_ref()?;
        let theme = self.theme;
        let area = region.key.2;
        let (w, h) = self.grid.content_size();
        let rect = self.grid.area_rect(&self.workspace, area);
        let (right, bottom) = (ROW_HEADER_WIDTH + w, COL_HEADER_HEIGHT + h);
        let left = (rect.x + 16.).min(right - TIP_WIDTH).max(ROW_HEADER_WIDTH + 8.);
        // 範囲の下に出す。入らないか、数式のセルに重なるときは上に出す。
        let below = rect.bottom() + 8.;
        let above = rect.y - TIP_HEIGHT - 8.;
        let over_edit = self.workspace.editing.as_ref().is_some_and(|edit| {
            let cell = self.grid.area_rect(&self.workspace, Area::cell(edit.cell));
            !self.workspace.is_peeking()
                && cell.y < below + TIP_HEIGHT
                && below < cell.bottom() + 60.
                && cell.x < left + TIP_WIDTH
                && left < cell.right().max(cell.x + 120.)
        });
        let fits = below + TIP_HEIGHT <= bottom;
        let top = if (over_edit || !fits) && above >= COL_HEADER_HEIGHT { above } else { below };
        let top = top.min(bottom - TIP_HEIGHT - 8.).max(COL_HEADER_HEIGHT + 8.);
        let parts = region_text(area, region.heading.as_deref(), region.summary.as_ref());
        let tip = div()
            .id("region-tip")
            .absolute()
            .left(px(left))
            .top(px(top))
            .h(px(TIP_HEIGHT))
            .px(px(11.))
            .rounded(px(9.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(12.))
            .text_size(px(12.))
            .whitespace_nowrap()
            .children(parts.into_iter().map(|part| div().max_w(px(180.)).truncate().child(part)));
        Some(deferred(tip).into_any_element())
    }

    #[cfg(test)]
    pub(crate) fn region_parts(&self) -> Vec<String> {
        self.region.as_ref().map_or_else(Vec::new, |region| {
            region_text(region.key.2, region.heading.as_deref(), region.summary.as_ref())
        })
    }
}

fn region_text(
    area: Area,
    heading: Option<&str>,
    summary: Option<&SelectionSummary>,
) -> Vec<String> {
    let rows = area.last.row - area.first.row + 1;
    let columns = area.last.column - area.first.column + 1;
    let mut parts: Vec<String> = heading.map(str::to_owned).into_iter().collect();
    parts.push(format!("{} 行 × {} 列", grouped(rows.into()), grouped(columns.into())));
    if let Some(summary) = summary {
        let empty = u64::from(rows) * u64::from(columns) - summary.count as u64;
        parts.push(format!("数値 {} 個", grouped(summary.numeric_count as u64)));
        parts.push(format!("空 {} 個", grouped(empty)));
    }
    parts
}

/// 3桁ごとに区切る。
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// 枠を `start` から `now` まで動かした後の範囲。角なら、向かいの角を留めて大きさを変える。
fn dragged(area: Area, corner: Option<(bool, bool)>, start: Pos, now: Pos) -> Area {
    let Some((right, bottom)) = corner else {
        return entry::shifted(
            area,
            i64::from(now.row) - i64::from(start.row),
            i64::from(now.column) - i64::from(start.column),
        );
    };
    let resize = |first: u32, last: u32, at: u32, far: bool, limit: u32| {
        // 端から端までの行や列は、その向きの大きさを変えない。
        if (first, last) == (1, limit) {
            return (first, last);
        }
        let fixed = if far { first } else { last };
        (fixed.min(at), fixed.max(at))
    };
    let (top, end) = resize(area.first.row, area.last.row, now.row, bottom, MAX_ROWS);
    let (left, side) = resize(area.first.column, area.last.column, now.column, right, MAX_COLUMNS);
    Area { first: Pos::new(top, left), last: Pos::new(end, side) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    #[test]
    fn frames_move_and_resize() {
        let at = cell;
        let from = area("B2:C6");
        assert_eq!(dragged(from, None, at("B4"), at("D5")), area("D3:E7"));
        assert_eq!(dragged(from, None, at("B4"), at("A1")), area("A1:B5"));
        assert_eq!(dragged(from, Some((true, true)), at("C6"), at("D9")), area("B2:D9"));
        // 向かいの角を越えたら、裏返る。
        assert_eq!(dragged(from, Some((true, true)), at("C6"), at("A1")), area("A1:B2"));
        assert_eq!(dragged(from, Some((false, false)), at("B2"), at("C4")), area("C4:C6"));
        let columns = Area { first: at("B1"), last: Pos::new(MAX_ROWS, 2) };
        let wider = dragged(columns, Some((true, false)), at("B1"), at("D9"));
        assert_eq!(wider, Area { first: at("B1"), last: Pos::new(MAX_ROWS, 4) });
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!([0, 999, 1000, 1_048_576].map(grouped), ["0", "999", "1,000", "1,048,576"]);
    }
}
