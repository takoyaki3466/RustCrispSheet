//! 選択範囲・シート表示状態・描画キャッシュ・1つのブックの状態（履歴はブックごとに独立）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::condition::{self, Bar, Evaluator, Resolved};
use rust_crisp_sheet_core::style::{CellStyle, Color};
use rust_crisp_sheet_core::{Area, Book, Content, Frozen, Value, format, pivot, table};
use rust_crisp_sheet_io::Document as FileDocument;
use rust_crisp_sheet_io::csv::CsvStyle;

use crate::files;
use crate::grid::geometry::{ScrollState, SheetSizes};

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
#[derive(Clone, Debug, PartialEq)]
pub struct CachedCell {
    pub text: String,
    pub kind: CellKind,
    pub is_date: bool,
    /// 表示形式のない数。列に入らなければ、小数を丸めて見せる。
    pub general: Option<f64>,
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
        let is_date = kind == CellKind::Number && format_str.is_some_and(format::is_date);
        let text = format::display(value, format_str);
        if text.is_empty() {
            return None;
        }
        let general = match value {
            Value::Number(n) if format_str.is_none_or(|f| f.eq_ignore_ascii_case("general")) => {
                Some(*n)
            }
            _ => None,
        };
        Some(Self { text, kind, is_date, general })
    }
}

/// 見える範囲キャッシュの一致判定鍵。版と見える行・列が同じなら再構築を省く。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleCacheKey {
    pub doc_id: u64,
    pub sheet: usize,
    pub revision: u64,
    pub rows: Vec<u32>,
    pub cols: Vec<u32>,
}

/// 直前のフレームで見えていた表の控え。保存中（Mutex 占有中）や再描画の高速化に使う。
#[derive(Clone, Debug)]
pub struct VisibleCache {
    pub doc_id: u64,
    pub sheet: usize,
    pub revision: u64,
    pub key: VisibleCacheKey,
    pub used_rows: u32,
    pub used_cols: u32,
    pub frozen: Frozen,
    pub default_style: Arc<CellStyle>,
    pub cells: BTreeMap<Pos, CachedCell>,
    pub styles: BTreeMap<Pos, Arc<CellStyle>>,
    pub merges: Vec<Area>,
    pub filter_area: Option<Area>,
    pub filter_active_cols: BTreeSet<u32>,
    /// 条件付き書式のデータバー。塗りと文字は `styles` に混ぜてある。
    pub bars: BTreeMap<Pos, Bar>,
    /// コメントのあるセル。
    pub notes: Vec<Pos>,
    /// 範囲の集計を含むので、版が同じ間は使い回す。
    evaluator: Option<(u64, usize, u64, Rc<Evaluator>)>,
}

impl Default for VisibleCache {
    fn default() -> Self {
        Self {
            doc_id: 0,
            sheet: 0,
            revision: u64::MAX,
            key: VisibleCacheKey::default(),
            used_rows: 0,
            used_cols: 0,
            frozen: Frozen::default(),
            default_style: Arc::new(CellStyle::default()),
            cells: BTreeMap::new(),
            styles: BTreeMap::new(),
            merges: Vec::new(),
            filter_area: None,
            filter_active_cols: BTreeSet::new(),
            bars: BTreeMap::new(),
            notes: Vec::new(),
            evaluator: None,
        }
    }
}

impl VisibleCache {
    pub fn matches(&self, doc_id: u64, sheet: usize) -> bool {
        self.doc_id == doc_id && self.sheet == sheet
    }

    pub fn style_at(&self, pos: Pos) -> &Arc<CellStyle> {
        self.styles.get(&pos).unwrap_or(&self.default_style)
    }

    /// 既存テスト・単純な範囲向けの更新。
    pub fn update_from_book(
        &mut self,
        doc_id: u64,
        sheet: usize,
        book: &Book,
        rows: std::ops::RangeInclusive<u32>,
        cols: std::ops::RangeInclusive<u32>,
    ) {
        let row_list: Vec<u32> = rows.collect();
        let col_list: Vec<u32> = cols.collect();
        self.update_for_lists(doc_id, sheet, book, &row_list, &col_list);
    }

    /// 固定枠と隠れ行を反映した行・列リストからキャッシュを更新する。
    /// ブック・シート・版・表示行列が同じなら何もしない。
    pub fn update_for_lists(
        &mut self,
        doc_id: u64,
        sheet: usize,
        book: &Book,
        rows: &[u32],
        cols: &[u32],
    ) {
        let rev = book.revision();
        if self.key.doc_id == doc_id
            && self.key.sheet == sheet
            && self.key.revision == rev
            && self.key.rows == rows
            && self.key.cols == cols
        {
            return;
        }
        let (used_rows, used_cols) = book.size(sheet);
        self.doc_id = doc_id;
        self.sheet = sheet;
        self.revision = rev;
        self.key = VisibleCacheKey {
            doc_id,
            sheet,
            revision: rev,
            rows: rows.to_vec(),
            cols: cols.to_vec(),
        };
        self.used_rows = used_rows;
        self.used_cols = used_cols;
        self.frozen = book.frozen(sheet);
        let style_sheet = book.style(sheet);
        self.default_style = style_sheet.default_style();
        self.cells.clear();
        self.styles.clear();
        self.merges.clear();
        self.bars.clear();
        self.notes.clear();
        if let (Some(first), Some(last)) = (rows.first(), rows.last())
            && !book.notes(sheet).is_empty()
        {
            // 固定した枠と、スクロールする部分の間も含む。描くときに、見える所だけが残る。
            let range = Pos::new(*first, 1)..=Pos::new(*last, u32::MAX);
            self.notes.extend(book.notes(sheet).range(range).map(|(at, _)| *at));
        }
        let rules = book.conditions(sheet);
        let evaluator = match &self.evaluator {
            _ if rules.is_empty() => None,
            Some((doc, at, seen, made)) if (*doc, *at, *seen) == (doc_id, sheet, rev) => {
                Some(made.clone())
            }
            _ => Some(Rc::new(Evaluator::new(book, sheet, rules))),
        };
        self.evaluator = evaluator.clone().map(|made| (doc_id, sheet, rev, made));

        if let Some(filter) = book.filter(sheet) {
            let area = filter.area();
            self.filter_area = Some(area);
            self.filter_active_cols = (area.first.column..=area.last.column)
                .filter(|&c| filter.condition(c).is_some())
                .collect();
        } else {
            self.filter_area = None;
            self.filter_active_cols.clear();
        }

        if rows.is_empty() || cols.is_empty() {
            return;
        }

        let min_r = *rows.iter().min().unwrap_or(&1);
        let max_r = *rows.iter().max().unwrap_or(&1);
        let min_c = *cols.iter().min().unwrap_or(&1);
        let max_c = *cols.iter().max().unwrap_or(&1);

        // 見える範囲に交わる結合を集め、結合の左上セルも確実にキャッシュへ入れる。
        let vis_area = Area { first: Pos::new(min_r, min_c), last: Pos::new(max_r, max_c) };
        self.merges = book.merges(sheet).intersecting(vis_area);

        // 左隣・右隣のはみ出しや選択範囲内で中央の判定に使うため、少し左側の列も拾う。
        let mut extra_cols: Vec<u32> = Vec::new();
        for &c in cols {
            if c > 1 && !cols.contains(&(c - 1)) {
                extra_cols.push(c - 1);
            }
            if c < MAX_COLUMNS && !cols.contains(&(c + 1)) {
                extra_cols.push(c + 1);
            }
        }
        extra_cols.sort_unstable();
        extra_cols.dedup();

        let (tables, pivots) = (book.tables(sheet), book.pivots(sheet));
        let mut fetch_cell = |pos: Pos| {
            let mut st = style_sheet.get(pos);
            if let Some(found) = tables.iter().find(|table| table.area.contains(pos)) {
                st = Arc::new(table::styled(&st, &table::look(found, pos)));
            }
            if let Some(found) = pivots.iter().find(|pivot| pivot.whole().contains(pos)) {
                st = Arc::new(table::styled(&st, &pivot::look(found, pos)));
            }
            if let Some(found) = evaluator.as_ref().and_then(|e| e.evaluate(book, sheet, pos)) {
                st = Arc::new(conditional_style(&st, &found));
                if let Some(bar) = found.bar {
                    self.bars.insert(pos, bar);
                }
            }
            if !Arc::ptr_eq(&st, &self.default_style) && st != self.default_style {
                self.styles.insert(pos, st);
            }
            if pos.row <= used_rows && pos.column <= used_cols {
                let value = book.value(sheet, pos);
                if value != Value::Empty {
                    let fmt = book.cell(sheet, pos).format;
                    if let Some(cell) = CachedCell::from_value(&value, fmt.as_deref()) {
                        self.cells.insert(pos, cell);
                    }
                }
            }
        };

        for &row in rows {
            for &col in cols {
                fetch_cell(Pos::new(row, col));
            }
            for &col in &extra_cols {
                fetch_cell(Pos::new(row, col));
            }
        }
        for &merge in &self.merges {
            fetch_cell(merge.first);
            // 外周の罫線を取るため四隅もキャッシュする。
            fetch_cell(merge.last);
            fetch_cell(Pos::new(merge.first.row, merge.last.column));
            fetch_cell(Pos::new(merge.last.row, merge.first.column));
        }
    }
}

pub fn style_color(color: condition::Color) -> Color {
    Color::new(color.r, color.g, color.b)
}

/// 条件付き書式を重ねた書式。
fn conditional_style(style: &CellStyle, found: &Resolved) -> CellStyle {
    CellStyle {
        text_color: found.text.map(style_color).or(style.text_color),
        fill: found.background().map(style_color).or(style.fill),
        bold: found.bold.unwrap_or(style.bold),
        italic: found.italic.unwrap_or(style.italic),
        underline: found.underline.unwrap_or(style.underline),
        strikethrough: found.strike.unwrap_or(style.strikethrough),
        ..style.clone()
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
    file: Arc<Mutex<FileDocument>>,
    pub path: Option<PathBuf>,
    pub title: String,
    pub active_sheet: usize,
    pub sheets: Vec<SheetView>,
    /// 最後に確認した `Book::revision()`。ロック中でも版を参照できるように持つ。
    pub revision: u64,
    /// 保存した時点の `Book::revision()`。現在の版と異なれば「変更あり」。
    /// 控えから戻したものは、保存するまで `None`。
    saved_revision: Option<u64>,
}

impl Document {
    pub fn new(id: u64, file: FileDocument, untitled_number: usize) -> Self {
        let count = file.book.sheet_names().count().max(1);
        let path = file.path().map(PathBuf::from);
        let title = files::display_name(path.as_deref(), untitled_number);
        let rev = file.book.revision();
        let mut document = Self {
            id,
            saved_revision: (!file.is_changed()).then_some(rev),
            file: Arc::new(Mutex::new(file)),
            path,
            title,
            active_sheet: 0,
            sheets: vec![SheetView::default(); count],
            revision: rev,
        };
        document.sync_sizes();
        document
    }

    /// 裏の読み書きと計算に渡す。使っている間は、ほかの読み書きができない。
    pub fn shared_file(&self) -> Arc<Mutex<FileDocument>> {
        self.file.clone()
    }

    /// CSV と TSV のときの書き方。ほかの形式なら `None`。
    pub fn csv_style(&self) -> Option<CsvStyle> {
        self.file.try_lock().ok()?.csv_style().cloned()
    }

    /// 次の保存で使う書き方を変える。使っている間は変えられず、`false` を返す。
    pub fn set_csv_style(&mut self, style: CsvStyle) -> bool {
        let Ok(mut file) = self.file.try_lock() else { return false };
        if file.csv_style() != Some(&style) {
            file.set_csv_style(style);
            // 中身が同じでも、保存するまでは変更がある。
            self.saved_revision = None;
        }
        true
    }

    /// 現在の `Book::revision()`。保存中（ロック中）は直前の版を返す。
    pub fn current_revision(&self) -> u64 {
        self.read_book(Book::revision).unwrap_or(self.revision)
    }

    /// 変更があるか。保存した時点の `Book::revision()` と今の版を比べる。
    pub fn is_dirty(&self) -> bool {
        self.saved_revision != Some(self.current_revision())
    }

    /// 現在の版を保存済みとして記録する。
    pub fn mark_saved(&mut self, path: Option<PathBuf>, untitled_number: usize) {
        let rev = self.current_revision();
        self.mark_saved_revision(rev, path, untitled_number);
    }

    /// 保存を始めた時点の版 `saved_revision` を保存済みとして記録する。
    /// 保存中に編集が進んでいた場合は、今の版と異なるため変更ありのまま残る。
    pub fn mark_saved_revision(
        &mut self,
        saved_revision: u64,
        path: Option<PathBuf>,
        untitled_number: usize,
    ) {
        if let Some(path) = path {
            self.title = files::display_name(Some(&path), untitled_number);
            self.path = Some(path);
        }
        self.saved_revision = Some(saved_revision);
        self.sync_revision();
    }

    /// `Book::revision()` を `self.revision` へ同期する。
    pub fn sync_revision(&mut self) {
        if let Some(rev) = self.read_book(Book::revision) {
            self.revision = rev;
        }
    }

    pub fn read_book<R>(&self, f: impl FnOnce(&Book) -> R) -> Option<R> {
        self.file.try_lock().ok().map(|guard| f(&guard.book))
    }

    pub fn write_book<R>(&mut self, f: impl FnOnce(&mut Book) -> R) -> Option<R> {
        let mut guard = self.file.try_lock().ok()?;
        let out = f(&mut guard.book);
        let rev = guard.book.revision();
        drop(guard);
        self.revision = rev;
        self.sync_sizes();
        Some(out)
    }

    /// 列幅と行高を、ブックにあるものに合わせる。
    pub fn sync_sizes(&mut self) {
        let Ok(guard) = self.file.try_lock() else { return };
        for (sheet, view) in self.sheets.iter_mut().enumerate() {
            view.sizes.lines = guard.book.sizes(sheet).clone();
        }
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
        self.sync_sizes();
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
