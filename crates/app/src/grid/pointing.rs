//! 打っている数式に、セル参照を入れる・選び直す・動かす操作の状態（R1）。GPUI に依存しない。

use std::ops::Range;

use rust_crisp_sheet_core::address::Pos;
use rust_crisp_sheet_core::entry::{self, Spot};
use rust_crisp_sheet_core::refs::Shape;
use rust_crisp_sheet_core::{Area, Book, Value};

use crate::grid::batch::{MoveDir, ctrl_jump, is_non_empty};
use crate::grid::document::Selection;
use crate::grid::state::{EditOrigin, EditState, WorkspaceState};
use crate::grid::style_ui::{selection_extended_for_merges, selection_for_cell};

/// 見出しを探して、上へさかのぼる行の数。
const HEADING_ROWS: u32 = 200;

/// 表を押すか矢印で入れた、最後の参照。文字を打つと消える。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointing {
    /// 数式の中の場所。
    pub range: Range<usize>,
    pub sheet: usize,
    pub selection: Selection,
}

/// 参照を入れる場所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    range: Range<usize>,
    /// 参照の前に足す文字。
    lead: &'static str,
}

/// 表の上に出す、数式の中の参照の枠。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// 数式の中の何番目の参照か。
    pub spot: usize,
    pub shape: Shape,
    pub color: usize,
    pub strong: bool,
}

impl Frame {
    pub fn area(&self) -> Area {
        self.shape.into()
    }
}

impl WorkspaceState {
    /// 打っている数式。変換中と、広い文章欄では `None`。
    pub fn formula_edit(&self) -> Option<&EditState> {
        self.editing
            .as_ref()
            .filter(|edit| edit.text.starts_with('=') && !edit.composing && !self.writing)
            .filter(|edit| edit.doc_id == self.doc().id)
    }

    /// 数式を打っている途中で、ほかのシートを見ているか。
    pub fn is_peeking(&self) -> bool {
        self.editing.as_ref().is_some_and(|edit| edit.peeking)
            && self.formula_edit().is_some_and(|edit| edit.sheet != self.doc().active_sheet)
    }

    /// 確定せずに、ほかのシートを見る。数式を打っていなければ、何もせず `false`。
    pub fn peek_sheet(&mut self, index: usize) -> bool {
        if self.formula_edit().is_none() || index >= self.doc().sheets.len() {
            return false;
        }
        self.show_other_sheet(index);
        self.suggest = None;
        if let Some(edit) = &mut self.editing {
            edit.peeking = true;
            // セルの中の欄は元のシートにしか出ないので、数式バーで続ける。
            edit.origin = EditOrigin::FormulaBar;
        }
        true
    }

    fn show_other_sheet(&mut self, index: usize) {
        if self.doc().active_sheet != index {
            self.doc_mut().active_sheet = index;
            self.hidden_cache.invalidate();
            self.filter_panel = None;
        }
    }

    /// 編集を終えるときに、数式のあるシートへ戻る。
    pub(super) fn return_from_peek(&mut self, edit: &EditState) {
        if edit.peeking && edit.doc_id == self.doc().id && edit.sheet < self.doc().sheets.len() {
            self.show_other_sheet(edit.sheet);
        }
    }

    fn sheet_name(&self, index: usize) -> Option<String> {
        self.doc().read_book(|b| b.sheet_names().nth(index).map(str::to_owned)).flatten()
    }

    /// 打っている数式の中の参照。
    pub fn formula_spots(&self) -> Vec<Spot> {
        let Some(edit) = self.editing.as_ref().filter(|edit| edit.text.starts_with('=')) else {
            return Vec::new();
        };
        entry::spots(&edit.text, &self.sheet_name(edit.sheet).unwrap_or_default())
    }

    /// 参照の指すシート。名前が見つからなければ `None`。
    fn spot_sheet(&self, spot: &Spot, home: usize) -> Option<usize> {
        let Some(name) = &spot.sheet else { return Some(home) };
        let name = name.to_lowercase();
        self.doc().read_book(|b| b.sheet_names().position(|one| one.to_lowercase() == name))?
    }

    /// 今のシートに出す枠。
    pub fn frames(&self, spots: &[Spot], strong: Option<usize>) -> Vec<Frame> {
        let Some(edit) = &self.editing else { return Vec::new() };
        let active = self.doc().active_sheet;
        let frame = |(index, spot): (usize, &Spot)| {
            (self.spot_sheet(spot, edit.sheet) == Some(active)).then_some(Frame {
                spot: index,
                shape: spot.shape,
                color: spot.color,
                strong: strong == Some(index),
            })
        };
        spots.iter().enumerate().filter_map(frame).collect()
    }

    /// 数式が、自分のセルを含む範囲を参照しているか。
    pub fn refers_to_itself(&self, spots: &[Spot]) -> bool {
        self.editing.as_ref().is_some_and(|edit| {
            spots.iter().any(|spot| {
                spot.area().contains(edit.cell)
                    && self.spot_sheet(spot, edit.sheet) == Some(edit.sheet)
            })
        })
    }

    /// 入れた直後で、選び直せる参照。
    pub fn pointing(&self, held: &Range<usize>) -> Option<&Pointing> {
        let edit = self.formula_edit()?;
        edit.pointing.as_ref().filter(|last| held.is_empty() && last.range.end == held.end)
    }

    /// 参照が入る場所。`next` なら、`,` を足して次の参照を入れる。
    pub fn slot(&self, held: &Range<usize>, next: bool) -> Option<Slot> {
        let edit = self.formula_edit()?;
        if let Some(last) = self.pointing(held) {
            let end = last.range.end;
            return Some(match next {
                true => Slot { range: end..end, lead: "," },
                false => Slot { range: last.range.clone(), lead: "" },
            });
        }
        if entry::accepts(&edit.text, held) {
            return Some(Slot { range: held.clone(), lead: "" });
        }
        let after = next
            && held.is_empty()
            && self.formula_spots().iter().any(|spot| spot.range.end == held.end);
        after.then_some(Slot { range: held.clone(), lead: "," })
    }

    /// 参照を書き込む。返すのは数式とカーソル。裏の処理でブックを読めないときは `None`。
    pub fn point(&mut self, slot: Slot, selection: Selection) -> Option<(String, usize)> {
        self.wait_for_background();
        let edit = self.formula_edit()?;
        let sheet = self.doc().active_sheet;
        let away = sheet != edit.sheet;
        let (area, name) = self.doc().read_book(|book| {
            let area = selection.area();
            // 結合したセルは、左上の番地にする。
            let one = book.merges(sheet).find(area.first) == Some(area);
            let name = book.sheet_names().nth(sheet).filter(|_| away).map(str::to_owned);
            (if one { Area::cell(area.first) } else { area }, name)
        })?;
        let mut text = edit.text.clone();
        let written = entry::reference(area, name.as_deref());
        let start = slot.range.start + slot.lead.len();
        let range = start..start + written.len();
        text.replace_range(slot.range, &format!("{}{written}", slot.lead));
        self.on_input_changed(text.clone(), false, false);
        self.suggest = None;
        let cursor = range.end;
        if let Some(edit) = &mut self.editing {
            edit.pointing = Some(Pointing { range, sheet, selection });
        }
        Some((text, cursor))
    }

    /// 押したセル、または起点からそこまでの範囲。
    pub fn pick(&self, from: Option<Selection>, pos: Pos) -> Selection {
        let sheet = self.doc().active_sheet;
        let merges = |book: &Book| match from {
            Some(from) => selection_extended_for_merges(from.anchor, pos, book.merges(sheet)),
            None => selection_for_cell(pos, book.merges(sheet)),
        };
        self.doc().read_book(merges).unwrap_or_else(|| Selection::cell(pos))
    }

    /// 矢印で、隣のセルかデータの端までを参照にする。
    pub fn point_arrow(
        &mut self,
        held: &Range<usize>,
        dir: MoveDir,
        extend: bool,
        jump: bool,
    ) -> Option<(String, usize)> {
        let slot = self.slot(held, false)?;
        let sheet = self.doc().active_sheet;
        let last = self.pointing(held).filter(|last| last.sheet == sheet).map(|p| p.selection);
        let from = last.unwrap_or_else(|| match self.formula_edit() {
            Some(edit) if edit.sheet == sheet => Selection::cell(edit.cell),
            _ => Selection::cell(self.active_cell()),
        });
        let base = if extend { from.focus } else { from.active };
        let target = self.arrow_target(base, dir, jump);
        let selection = self.pick(last.filter(|_| extend), target);
        self.point(slot, selection)
    }

    /// 入れた参照を、その列のデータの端まで下へ広げる。空のセルで止まる。
    pub fn point_to_end(&mut self, held: &Range<usize>) -> Option<(String, usize)> {
        let from = self.pointing(held)?.selection;
        let sheet = self.doc().active_sheet;
        let end = self.doc().read_book(|book| {
            let at = from.anchor;
            let below = Pos::new(at.row + 1, at.column);
            let filled = |pos| is_non_empty(book, sheet, pos);
            (filled(at) && filled(below)).then(|| ctrl_jump(book, sheet, at, MoveDir::Down))
        })??;
        let slot = self.slot(held, false)?;
        self.point(slot, self.pick(Some(from), end))
    }

    /// `spot` 番目の参照の場所を `area` に変える。`shape` は動かす前の形で、`$` を保つ。
    pub fn move_spot(
        &mut self,
        spot: usize,
        shape: Shape,
        area: Area,
    ) -> Option<(String, Range<usize>)> {
        let spots = self.formula_spots();
        let found = spots.get(spot)?;
        let new = entry::moved(shape, area).to_string();
        let start = found.range.start + found.prefix;
        let mut text = self.formula_edit()?.text.clone();
        text.replace_range(start..found.range.end, &new);
        self.on_input_changed(text.clone(), false, false);
        Some((text, found.range.start..start + new.len()))
    }

    /// `F4`：`$` の付け方を、次の形に変える。
    pub fn cycle_marks(&mut self, held: &Range<usize>) -> Option<(String, Range<usize>)> {
        let last = self.pointing(held).cloned();
        let (text, held) = entry::cycle(&self.formula_edit()?.text, held)?;
        self.on_input_changed(text.clone(), false, false);
        // 入れた直後の参照は、この後も選び直せる。
        if let Some(edit) = &mut self.editing {
            edit.pointing = last.map(|last| Pointing { range: last.range.start..held.end, ..last });
        }
        Some((text, held))
    }
}

/// 範囲の見出し。範囲の先頭か、その上の一番近い文字。複数の列なら、両端の列の見出し。
pub fn heading(book: &Book, sheet: usize, area: Area) -> Option<String> {
    let of = |column| {
        let top = area.first.row;
        (top.saturating_sub(HEADING_ROWS).max(1)..=top).rev().find_map(|row| {
            match book.value(sheet, Pos::new(row, column)) {
                Value::Text(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            }
        })
    };
    let (first, last) = (area.first.column, area.last.column);
    // 端から端までの行には、列の見出しを付けない。
    if first == last {
        of(first)
    } else if last - first < 64 {
        Some(format!("{}〜{}", of(first)?, of(last)?))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn typing(text: &str, at: &str) -> WorkspaceState {
        let mut ws = WorkspaceState::new();
        ws.select_cell(cell(at), false);
        ws.on_input_changed(text.to_owned(), false, false);
        ws
    }

    fn end(ws: &WorkspaceState) -> Range<usize> {
        let end = ws.editing.as_ref().unwrap().text.len();
        end..end
    }

    fn put(ws: &mut WorkspaceState, at: &str, next: bool) -> String {
        let slot = ws.slot(&end(ws), next).unwrap();
        let selection = ws.pick(None, cell(at));
        ws.point(slot, selection).unwrap().0
    }

    #[test]
    fn a_reference_is_replaced_until_something_is_typed() {
        let mut ws = typing("=SUM(", "D2");
        assert_eq!(put(&mut ws, "B2", false), "=SUM(B2");
        assert_eq!(put(&mut ws, "C3", false), "=SUM(C3");
        assert_eq!(put(&mut ws, "A1", true), "=SUM(C3,A1");
        assert_eq!(put(&mut ws, "A2", false), "=SUM(C3,A2");
        ws.on_input_changed("=SUM(C3,A2)".to_owned(), false, false);
        assert_eq!(ws.slot(&end(&ws), false), None);
        // 変換中と、数式でない文字には入らない。
        ws.on_input_changed("=".to_owned(), true, false);
        assert_eq!(ws.slot(&end(&ws), false), None);
        ws.on_input_changed("(".to_owned(), false, false);
        assert_eq!(ws.slot(&end(&ws), false), None);
    }

    #[test]
    fn arrows_start_from_the_formula() {
        let mut ws = typing("=", "D2");
        let mut go = |dir, extend| {
            let held = end(&ws);
            ws.point_arrow(&held, dir, extend, false).unwrap().0
        };
        assert_eq!(go(MoveDir::Left, false), "=C2");
        assert_eq!(go(MoveDir::Left, false), "=B2");
        assert_eq!(go(MoveDir::Down, true), "=B2:B3");
        assert_eq!(go(MoveDir::Down, true), "=B2:B4");
        assert_eq!(go(MoveDir::Right, false), "=C2");
        ws.on_input_changed("=C2+".to_owned(), false, false);
        let held = end(&ws);
        assert_eq!(ws.point_arrow(&held, MoveDir::Up, false, false).unwrap().0, "=C2+D1");
        // 選んだセルは動かない。
        assert_eq!(ws.active_cell(), Pos::new(2, 4));
    }

    #[test]
    fn marks_and_frames_keep_the_rest() {
        let mut ws = typing("=SUM($B$2:B6)+B2", "D2");
        let shape = ws.formula_spots()[0].shape;
        let to = Area { first: Pos::new(3, 3), last: Pos::new(7, 3) };
        let (text, range) = ws.move_spot(0, shape, to).unwrap();
        assert_eq!((text.as_str(), &text[range]), ("=SUM($C$3:C7)+B2", "$C$3:C7"));
        assert_eq!(ws.cycle_marks(&end(&ws)).unwrap().0, "=SUM($C$3:C7)+$B$2");
        assert!(!ws.refers_to_itself(&ws.formula_spots()));
        ws.on_input_changed("=SUM(D1:D3)".to_owned(), false, false);
        assert!(ws.refers_to_itself(&ws.formula_spots()));
    }

    #[test]
    fn another_sheet_gets_its_name_and_returns() {
        let mut ws = typing("", "D2");
        ws.cancel_edit();
        ws.add_sheet().unwrap();
        ws.rename_sheet(1, "売上 表").unwrap();
        ws.switch_sheet(0).unwrap();
        ws.on_input_changed("=".to_owned(), false, false);
        assert!(ws.peek_sheet(1) && ws.is_peeking());
        assert_eq!(put(&mut ws, "B2", false), "='売上 表'!B2");
        assert_eq!(ws.frames(&ws.formula_spots(), None).len(), 1);
        assert!(!ws.refers_to_itself(&ws.formula_spots()));
        ws.commit_edit().unwrap();
        assert_eq!(ws.doc().active_sheet, 0);
        assert_eq!(ws.active_cell_edit_text(), "='売上 表'!B2");
        // やめたときも戻る。数式でなければ、見に行かない。
        ws.on_input_changed("=".to_owned(), false, false);
        assert!(ws.peek_sheet(1));
        ws.cancel_edit();
        assert_eq!(ws.doc().active_sheet, 0);
        ws.on_input_changed("a".to_owned(), false, false);
        assert!(!ws.peek_sheet(1));
    }
}
