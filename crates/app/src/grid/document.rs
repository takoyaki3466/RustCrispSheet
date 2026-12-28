//! 選択範囲・シート表示状態・描画キャッシュ・1つのブックの状態（履歴はブックごとに独立）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::{Area, Book, Content, Value, format};

use crate::files;
use crate::grid::geometry::{ScrollState, SheetSizes};

/// `crates/core/src/history.rs` の履歴上限。これを超える変更は保存地点へ戻れないとみなす。
const HISTORY_LIMIT: i64 = 1_000;

/// 選択範囲。範囲の2端（`anchor`・`focus`）と、入力先セル（`active`）を別に持つ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// 範囲の固定端。
    pub anchor: Pos,
    /// Shift やドラッグで動く端。
    pub focus: Pos,
    /// 入力先のセル。常に `area()` の中にある。
    pub active: Pos,
}

impl Default for Selection {
    fn default() -> Self {
        Self::cell(Pos::new(1, 1))
    }
}

impl Selection {
    pub fn cell(pos: Pos) -> Self {
        let pos = clamp_pos(pos);
        Self { anchor: pos, focus: pos, active: pos }
    }

    pub fn from_area(area: Area) -> Self {
        let first = clamp_pos(area.first);
        let last = clamp_pos(area.last);
        Self { anchor: first, focus: last, active: first }
    }

    /// 選択範囲（`anchor` と `focus` で決まり、範囲内での `active` 移動では縮まない）。
    pub fn area(self) -> Area {
        Area {
            first: Pos::new(
                self.anchor.row.min(self.focus.row),
                self.anchor.column.min(self.focus.column),
            ),
            last: Pos::new(
                self.anchor.row.max(self.focus.row),
                self.anchor.column.max(self.focus.column),
            ),
        }
    }

    pub fn move_to(&mut self, pos: Pos) {
        let pos = clamp_pos(pos);
        self.anchor = pos;
        self.focus = pos;
        self.active = pos;
    }

    /// Shift やドラッグで範囲の動く端だけ伸ばす。入力先のセルは起点に保つ。
    pub fn extend_to(&mut self, pos: Pos) {
        self.focus = clamp_pos(pos);
        if !self.area().contains(self.active) {
            self.active = self.anchor;
        }
    }

    /// 行見出しの選択。入力先は画面に見えている左端の列（最低1列目）に置く。
    pub fn select_row(&mut self, row: u32, extend: bool, first_visible_col: u32) {
        let row = row.clamp(1, MAX_ROWS);
        let col = first_visible_col.clamp(1, MAX_COLUMNS);
        if extend {
            self.anchor.column = 1;
            self.focus = Pos::new(row, MAX_COLUMNS);
            if !self.area().contains(self.active) {
                self.active = Pos::new(self.anchor.row, col);
            }
        } else {
            self.anchor = Pos::new(row, 1);
            self.focus = Pos::new(row, MAX_COLUMNS);
            self.active = Pos::new(row, col);
        }
    }

    /// 列見出しの選択。入力先は画面に見えている上端の行（最低1行目）に置く。
    pub fn select_col(&mut self, col: u32, extend: bool, first_visible_row: u32) {
        let col = col.clamp(1, MAX_COLUMNS);
        let row = first_visible_row.clamp(1, MAX_ROWS);
        if extend {
            self.anchor.row = 1;
            self.focus = Pos::new(MAX_ROWS, col);
            if !self.area().contains(self.active) {
                self.active = Pos::new(row, self.anchor.column);
            }
        } else {
            self.anchor = Pos::new(1, col);
            self.focus = Pos::new(MAX_ROWS, col);
            self.active = Pos::new(row, col);
        }
    }

    /// 全選択。入力先は画面に見えている先頭セル（最低 A1）に置く。
    pub fn select_all(&mut self, first_visible: Pos) {
        self.anchor = Pos::new(1, 1);
        self.focus = Pos::new(MAX_ROWS, MAX_COLUMNS);
        self.active = clamp_pos(first_visible);
    }

    /// Enter / Shift+Enter の移動。複数選択中なら範囲を保ったまま `active` だけ中を巡る。
    pub fn step_enter(&mut self, backward: bool) {
        let area = self.area();
        if area.first == area.last {
            let row = if backward {
                self.active.row.saturating_sub(1).max(1)
            } else {
                self.active.row.saturating_add(1).min(MAX_ROWS)
            };
            self.move_to(Pos::new(row, self.active.column));
            return;
        }
        let Pos { mut row, mut column } = self.active;
        if backward {
            if row > area.first.row {
                row -= 1;
            } else {
                row = area.last.row;
                column = if column > area.first.column { column - 1 } else { area.last.column };
            }
        } else if row < area.last.row {
            row += 1;
        } else {
            row = area.first.row;
            column = if column < area.last.column { column + 1 } else { area.first.column };
        }
        self.active = Pos::new(row, column);
    }

    /// Tab / Shift+Tab の移動。複数選択中なら範囲を保ったまま `active` だけ中を巡る。
    pub fn step_tab(&mut self, backward: bool) {
        let area = self.area();
        if area.first == area.last {
            let col = if backward {
                self.active.column.saturating_sub(1).max(1)
            } else {
                self.active.column.saturating_add(1).min(MAX_COLUMNS)
            };
            self.move_to(Pos::new(self.active.row, col));
            return;
        }
        let Pos { mut row, mut column } = self.active;
        if backward {
            if column > area.first.column {
                column -= 1;
            } else {
                column = area.last.column;
                row = if row > area.first.row { row - 1 } else { area.last.row };
            }
        } else if column < area.last.column {
            column += 1;
        } else {
            column = area.first.column;
            row = if row < area.last.row { row + 1 } else { area.first.row };
        }
        self.active = Pos::new(row, column);
    }
}

fn clamp_pos(pos: Pos) -> Pos {
    Pos::new(pos.row.clamp(1, MAX_ROWS), pos.column.clamp(1, MAX_COLUMNS))
}

/// セルの描画用の種類（配置と色の判定に使う）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Number,
    Text,
    Bool,
    Error,
}

/// 直前に見えていた1セルの描画内容。裏で保存中でも表を空白にしないために持つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedCell {
    pub text: String,
    pub kind: CellKind,
}

impl CachedCell {
    pub fn from_value(value: &Value, format_str: Option<&str>) -> Option<Self> {
        let kind = match value {
            Value::Empty => return None,
            Value::Number(_) => CellKind::Number,
            Value::Text(_) => CellKind::Text,
            Value::Bool(_) => CellKind::Bool,
            Value::Error(_) => CellKind::Error,
        };
        let text = format::display(value, format_str);
        if text.is_empty() {
            return None;
        }
        Some(Self { text, kind })
    }
}

/// 直前のフレームで見えていた表の控え。保存中（Mutex 占有中）の描画に使う。
#[derive(Clone, Debug, Default)]
pub struct VisibleCache {
    pub doc_id: u64,
    pub sheet: usize,
    pub used_rows: u32,
    pub used_cols: u32,
    pub cells: BTreeMap<Pos, CachedCell>,
}

impl VisibleCache {
    pub fn matches(&self, doc_id: u64, sheet: usize) -> bool {
        self.doc_id == doc_id && self.sheet == sheet
    }

    pub fn update_from_book(
        &mut self,
        doc_id: u64,
        sheet: usize,
        book: &Book,
        rows: std::ops::RangeInclusive<u32>,
        cols: std::ops::RangeInclusive<u32>,
    ) {
        let (used_rows, used_cols) = book.size(sheet);
        self.doc_id = doc_id;
        self.sheet = sheet;
        self.used_rows = used_rows;
        self.used_cols = used_cols;
        self.cells.clear();
        let max_r = (*rows.end()).min(used_rows);
        let max_c = (*cols.end()).min(used_cols);
        if *rows.start() > max_r || *cols.start() > max_c {
            return;
        }
        for row in *rows.start()..=max_r {
            for col in *cols.start()..=max_c {
                let pos = Pos::new(row, col);
                let value = book.value(sheet, pos);
                if value != Value::Empty {
                    let fmt = book.cell(sheet, pos).format;
                    if let Some(cell) = CachedCell::from_value(&value, fmt.as_deref()) {
                        self.cells.insert(pos, cell);
                    }
                }
            }
        }
    }
}

/// シートごとの表示状態。
#[derive(Clone, Debug, Default)]
pub struct SheetView {
    pub selection: Selection,
    pub scroll: ScrollState,
    pub sizes: SheetSizes,
}

/// 開いている1つのブック。履歴は `Book` の中にブックごとに独立して持つ（P5）。
pub struct Document {
    pub id: u64,
    book: Arc<Mutex<Book>>,
    pub path: Option<PathBuf>,
    pub title: String,
    pub active_sheet: usize,
    pub sheets: Vec<SheetView>,
    /// 集計キャッシュ無効化用の単調増加番号。
    pub revision: u64,
    /// 保存地点から進んだ履歴の段数（0 なら保存済み。`None` は到達不能・安全側で変更あり）。
    saved_undo_distance: Option<i64>,
}

impl Document {
    pub fn new(id: u64, book: Book, path: Option<PathBuf>, untitled_number: usize) -> Self {
        let count = book.sheet_names().count().max(1);
        let title = files::display_name(path.as_deref(), untitled_number);
        Self {
            id,
            book: Arc::new(Mutex::new(book)),
            path,
            title,
            active_sheet: 0,
            sheets: vec![SheetView::default(); count],
            revision: 0,
            saved_undo_distance: Some(0),
        }
    }

    pub fn shared_book(&self) -> Arc<Mutex<Book>> {
        self.book.clone()
    }

    /// 変更があるか。履歴の上限で保存地点をたどれなくなったときは安全側で変更ありとする。
    pub fn is_dirty(&self) -> bool {
        self.saved_undo_distance != Some(0)
    }

    pub fn mark_saved(&mut self, path: Option<PathBuf>, untitled_number: usize) {
        if let Some(path) = path {
            self.title = files::display_name(Some(&path), untitled_number);
            self.path = Some(path);
        }
        self.saved_undo_distance = Some(0);
    }

    /// 履歴に実際に1段積まれたときだけ進める。
    pub(crate) fn record_edit(&mut self, changed: bool) {
        if !changed {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        self.saved_undo_distance = match self.saved_undo_distance {
            // 保存地点より戻したあとの新規編集はやり直し履歴を消すため、もう保存地点へ戻らない。
            Some(d) if d < 0 => None,
            // 履歴上限を超えると古い段が捨てられ、保存地点へ戻れなくなる。
            Some(d) if d + 1 > HISTORY_LIMIT => None,
            Some(d) => Some(d + 1),
            None => None,
        };
    }

    /// 元に戻すで1段戻った。履歴が空になったのに保存地点より前なら安全側で変更ありにする。
    pub(crate) fn record_undo(&mut self, undo_stack_empty: bool) {
        self.revision = self.revision.wrapping_add(1);
        self.saved_undo_distance = match self.saved_undo_distance {
            Some(d) => {
                let next = d - 1;
                if undo_stack_empty && next > 0 { None } else { Some(next) }
            }
            None => None,
        };
    }

    pub(crate) fn record_redo(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.saved_undo_distance = self.saved_undo_distance.map(|d| d + 1);
    }

    pub fn read_book<R>(&self, f: impl FnOnce(&Book) -> R) -> Option<R> {
        self.book.try_lock().ok().map(|guard| f(&guard))
    }

    pub fn write_book<R>(&mut self, f: impl FnOnce(&mut Book) -> R) -> Option<R> {
        self.book.try_lock().ok().map(|mut guard| f(&mut guard))
    }

    pub fn sheet_view(&self) -> &SheetView {
        let index = self.active_sheet.min(self.sheets.len().saturating_sub(1));
        &self.sheets[index]
    }

    pub fn sheet_view_mut(&mut self) -> &mut SheetView {
        let index = self.active_sheet.min(self.sheets.len().saturating_sub(1));
        &mut self.sheets[index]
    }

    /// Book のシート数に合わせて `sheets` の長さを整える。
    pub fn sync_sheet_views(&mut self) {
        let count = self.read_book(|b| b.sheet_names().count()).unwrap_or(1).max(1);
        if self.sheets.len() < count {
            self.sheets.resize_with(count, SheetView::default);
        } else if self.sheets.len() > count {
            self.sheets.truncate(count);
        }
        if self.active_sheet >= count {
            self.active_sheet = count - 1;
        }
    }
}

/// セルの中身を、編集欄（セル内・数式バー）で見せる文字にする。
pub fn cell_edit_text(book: &Book, sheet: usize, pos: Pos) -> String {
    if let Some(formula) = book.formula(sheet, pos) {
        return formula;
    }
    match book.cell(sheet, pos).content {
        Content::Empty => String::new(),
        Content::Number(n) => format::plain(n),
        Content::Text(s) => s,
        Content::Bool(b) => if b { "TRUE" } else { "FALSE" }.to_owned(),
        Content::Error(e) => e.to_string(),
        Content::Formula(f) => f,
        Content::Kept(k) => k.text.clone(),
    }
}
