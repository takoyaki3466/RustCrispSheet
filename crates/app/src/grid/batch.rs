//! 選択範囲の集計、Ctrl+矢印の移動先、大きい貼り付けの分割準備。
//! 1,048,576 行の全選択や広い範囲でも、使っているセルだけを見る。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::input::{ColumnKind, Input, interpret};
use table_editor_core::{Area, Book, Cell, Content, EditError, Value};

use crate::grid::tsv::{PasteBatch, parse_tsv};

/// そのまま同期で集計するセル数の上限。これを超える使用範囲は裏で全件計算する。
pub const SYNC_SUMMARY_CELLS: u64 = 16_384;
/// そのまま同期で貼り付けるセル数の上限。これを超えたら分割して準備する。
pub const LARGE_PASTE_CELLS: usize = 2_048;

/// 下の帯に出す、選択範囲の正確な集計（途中で打ち切らない）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectionSummary {
    pub count: usize,
    pub numeric_count: usize,
    pub sum: Option<f64>,
    pub average: Option<f64>,
}

/// 選択範囲と使用範囲が重なる矩形のセル数を O(1) で求める。
pub fn summary_rect_cells(book: &Book, sheet: usize, area: Area) -> u64 {
    let (used_rows, used_cols) = book.size(sheet);
    if used_rows == 0 || used_cols == 0 {
        return 0;
    }
    let r0 = area.first.row;
    let r1 = area.last.row.min(used_rows);
    let c0 = area.first.column;
    let c1 = area.last.column.min(used_cols);
    if r0 > r1 || c0 > c1 {
        return 0;
    }
    u64::from(r1 - r0 + 1) * u64::from(c1 - c0 + 1)
}

/// 選択範囲の合計・平均・個数を全件計算する（打ち切らない）。空の100万行は舐めない。
pub fn selection_summary(book: &Book, sheet: usize, area: Area) -> SelectionSummary {
    let never = AtomicBool::new(false);
    selection_summary_cancelable(book, sheet, area, &never).unwrap_or_default()
}

/// 裏スレッド向けの全件集計。`cancel` が真になったら途中でやめ `None` を返す。
pub fn selection_summary_cancelable(
    book: &Book,
    sheet: usize,
    area: Area,
    cancel: &AtomicBool,
) -> Option<SelectionSummary> {
    let (used_rows, used_cols) = book.size(sheet);
    if used_rows == 0 || used_cols == 0 {
        return Some(SelectionSummary::default());
    }
    let r0 = area.first.row;
    let r1 = area.last.row.min(used_rows);
    let c0 = area.first.column;
    let c1 = area.last.column.min(used_cols);
    if r0 > r1 || c0 > c1 {
        return Some(SelectionSummary::default());
    }

    let mut summary = SelectionSummary::default();
    let mut sum = 0.0f64;
    let mut cancelled = false;

    let mut record = |value: &Value| match value {
        Value::Empty => {}
        Value::Number(n) => {
            summary.count += 1;
            if n.is_finite() {
                summary.numeric_count += 1;
                sum += *n;
            }
        }
        Value::Text(_) | Value::Bool(_) | Value::Error(_) => {
            summary.count += 1;
        }
    };

    let rect_cells = u64::from(r1 - r0 + 1) * u64::from(c1 - c0 + 1);
    if rect_cells <= 4_096 {
        for row in r0..=r1 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            for col in c0..=c1 {
                let value = book.value(sheet, Pos::new(row, col));
                record(&value);
            }
        }
    } else {
        book.visit_rows(sheet, |row, used| {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                return false;
            }
            if row < r0 {
                return true;
            }
            if row > r1 {
                return false;
            }
            for entry in used {
                if entry.column < c0 || entry.column > c1 {
                    continue;
                }
                let value = entry
                    .result
                    .clone()
                    .unwrap_or_else(|| book.value(sheet, Pos::new(row, entry.column)));
                record(&value);
            }
            true
        });
    }

    if cancelled {
        return None;
    }
    if summary.numeric_count > 0 && sum.is_finite() {
        summary.sum = Some(sum);
        summary.average = Some(sum / summary.numeric_count as f64);
    }
    Some(summary)
}

/// 選択範囲の空でないセルだけを消去用に集める（全選択でも空セルを舐めない）。
pub fn collect_clear_cells(book: &Book, sheet: usize, area: Area) -> Vec<(Pos, Cell)> {
    let (used_rows, used_cols) = book.size(sheet);
    let r0 = area.first.row;
    let r1 = area.last.row.min(used_rows);
    let c0 = area.first.column;
    let c1 = area.last.column.min(used_cols);
    if r0 > r1 || c0 > c1 {
        return Vec::new();
    }
    let mut clears = Vec::new();
    book.visit_rows(sheet, |row, used| {
        if row < r0 {
            return true;
        }
        if row > r1 {
            return false;
        }
        for entry in used {
            if entry.column < c0 || entry.column > c1 {
                continue;
            }
            if entry.cell.content != Content::Empty {
                let empty = Cell { content: Content::Empty, format: entry.cell.format.clone() };
                clears.push((Pos::new(row, entry.column), empty));
            }
        }
        true
    });
    clears
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveDir {
    Up,
    Down,
    Left,
    Right,
}

fn is_non_empty(book: &Book, sheet: usize, pos: Pos) -> bool {
    book.value(sheet, pos) != Value::Empty || book.cell(sheet, pos).content != Content::Empty
}

/// Ctrl+矢印の移動先。Excel と同じ規則でデータの端へ飛び、空の100万行を舐めない。
pub fn ctrl_jump(book: &Book, sheet: usize, from: Pos, dir: MoveDir) -> Pos {
    let (used_rows, used_cols) = book.size(sheet);
    match dir {
        MoveDir::Up | MoveDir::Down => {
            let down = dir == MoveDir::Down;
            if down && from.row >= MAX_ROWS {
                return from;
            }
            if !down && from.row <= 1 {
                return from;
            }
            if down && from.row >= used_rows {
                return Pos::new(MAX_ROWS, from.column);
            }
            if !down && used_rows == 0 {
                return Pos::new(1, from.column);
            }
            let next_row = if down { from.row + 1 } else { from.row - 1 };
            let here_filled = is_non_empty(book, sheet, from);
            let next_filled = is_non_empty(book, sheet, Pos::new(next_row, from.column));
            if here_filled && next_filled {
                let mut cur = next_row;
                loop {
                    let candidate = if down {
                        if cur >= used_rows.min(MAX_ROWS) {
                            return Pos::new(cur, from.column);
                        }
                        cur + 1
                    } else {
                        if cur <= 1 {
                            return Pos::new(1, from.column);
                        }
                        cur - 1
                    };
                    if !is_non_empty(book, sheet, Pos::new(candidate, from.column)) {
                        return Pos::new(cur, from.column);
                    }
                    cur = candidate;
                }
            }
            let mut found = None;
            book.visit_rows(sheet, |row, used| {
                if down && row <= from.row {
                    return true;
                }
                if !down && row >= from.row {
                    return false;
                }
                if used.iter().any(|u| {
                    u.column == from.column
                        && (u.cell.content != Content::Empty
                            || u.result.as_ref().is_some_and(|v| *v != Value::Empty))
                }) {
                    found = Some(row);
                    if down {
                        return false;
                    }
                }
                true
            });
            match found {
                Some(row) => Pos::new(row, from.column),
                None => Pos::new(if down { MAX_ROWS } else { 1 }, from.column),
            }
        }
        MoveDir::Left | MoveDir::Right => {
            let right = dir == MoveDir::Right;
            if right && from.column >= MAX_COLUMNS {
                return from;
            }
            if !right && from.column <= 1 {
                return from;
            }
            if right && from.column >= used_cols {
                return Pos::new(from.row, MAX_COLUMNS);
            }
            if !right && used_cols == 0 {
                return Pos::new(from.row, 1);
            }
            let next_col = if right { from.column + 1 } else { from.column - 1 };
            let here_filled = is_non_empty(book, sheet, from);
            let next_filled = is_non_empty(book, sheet, Pos::new(from.row, next_col));
            if here_filled && next_filled {
                let mut cur = next_col;
                loop {
                    let candidate = if right {
                        if cur >= used_cols.min(MAX_COLUMNS) {
                            return Pos::new(from.row, cur);
                        }
                        cur + 1
                    } else {
                        if cur <= 1 {
                            return Pos::new(from.row, 1);
                        }
                        cur - 1
                    };
                    if !is_non_empty(book, sheet, Pos::new(from.row, candidate)) {
                        return Pos::new(from.row, cur);
                    }
                    cur = candidate;
                }
            }
            let limit = used_cols.min(MAX_COLUMNS);
            if right {
                for col in (from.column + 1)..=limit {
                    if is_non_empty(book, sheet, Pos::new(from.row, col)) {
                        return Pos::new(from.row, col);
                    }
                }
                Pos::new(from.row, MAX_COLUMNS)
            } else {
                for col in (1..from.column.min(limit + 1)).rev() {
                    if is_non_empty(book, sheet, Pos::new(from.row, col)) {
                        return Pos::new(from.row, col);
                    }
                }
                Pos::new(from.row, 1)
            }
        }
    }
}

/// 大きい TSV の貼り付けを、Book を複製せずに裏または分割で準備するための進行状態。
#[derive(Debug, Default)]
pub struct PasteControl {
    cancelled: AtomicBool,
    /// 1000分の1単位の進み具合。
    done: AtomicU32,
}

impl PasteControl {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / 1000.
    }

    fn set_progress(&self, ratio: f32) {
        self.done.store((ratio.clamp(0., 1.) * 1000.) as u32, Ordering::Relaxed);
    }
}

/// Book を複製せず、列の型だけを写して TSV をセル列へ変換する。
pub fn snapshot_column_kinds(
    book: &Book,
    sheet: usize,
    first_col: u32,
    count: u32,
) -> BTreeMap<u32, ColumnKind> {
    let mut kinds = BTreeMap::new();
    let end = first_col.saturating_add(count).saturating_sub(1).min(MAX_COLUMNS);
    for col in first_col..=end {
        let kind = book.column_kind(sheet, col);
        if kind != ColumnKind::Auto {
            kinds.insert(col, kind);
        }
    }
    kinds
}

/// 分割実行できる TSV 貼り付け準備器。裏スレッドでも単体テストでも使える。
pub struct PasteBuilder {
    rows: Vec<Vec<String>>,
    anchor: Pos,
    kinds: BTreeMap<u32, ColumnKind>,
    next_row: usize,
    max_cols: u32,
    writes: Vec<(Pos, Cell)>,
    control: Arc<PasteControl>,
}

impl PasteBuilder {
    pub fn new(
        tsv_text: &str,
        anchor: Pos,
        kinds: BTreeMap<u32, ColumnKind>,
        control: Arc<PasteControl>,
    ) -> Result<Self, EditError> {
        let rows = parse_tsv(tsv_text);
        let row_count = rows.len() as u32;
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
        if row_count > 0 && max_cols > 0 {
            let last_row = anchor.row.checked_add(row_count - 1).ok_or(EditError::OutOfRange)?;
            let last_col = anchor.column.checked_add(max_cols - 1).ok_or(EditError::OutOfRange)?;
            if last_row > MAX_ROWS || last_col > MAX_COLUMNS {
                return Err(EditError::OutOfRange);
            }
        }
        Ok(Self { rows, anchor, kinds, next_row: 0, max_cols, writes: Vec::new(), control })
    }

    /// 最大 `budget` セルぶんだけ解釈を進める。完了したら `Ok(Some(batch))` を返す。
    pub fn step(&mut self, budget: usize) -> Result<Option<PasteBatch>, &'static str> {
        if self.control.is_cancelled() {
            return Err("貼り付けを中止しました");
        }
        let budget = budget.max(1);
        let mut done_now = 0usize;
        let total = self.rows.len().max(1);

        while self.next_row < self.rows.len() && done_now < budget {
            let r = self.next_row;
            let row_pos = self.anchor.row + r as u32;
            let line = &self.rows[r];
            for dc in 0..self.max_cols as usize {
                let col_pos = self.anchor.column + dc as u32;
                let text = line.get(dc).map_or("", String::as_str);
                let kind = self.kinds.get(&col_pos).copied().unwrap_or(ColumnKind::Auto);
                let cell = interpret_to_cell(text, kind);
                self.writes.push((Pos::new(row_pos, col_pos), cell));
                done_now += 1;
            }
            self.next_row += 1;
            if self.control.is_cancelled() {
                return Err("貼り付けを中止しました");
            }
        }
        self.control.set_progress(self.next_row as f32 / total as f32);

        if self.next_row >= self.rows.len() {
            let area = if self.rows.is_empty() || self.max_cols == 0 {
                Area::cell(self.anchor)
            } else {
                Area {
                    first: self.anchor,
                    last: Pos::new(
                        self.anchor.row + self.rows.len() as u32 - 1,
                        self.anchor.column + self.max_cols - 1,
                    ),
                }
            };
            Ok(Some((std::mem::take(&mut self.writes), area)))
        } else {
            Ok(None)
        }
    }

    /// 最後まで進める（裏スレッド向け）。
    pub fn finish_all(mut self) -> Result<PasteBatch, &'static str> {
        loop {
            if let Some(done) = self.step(4_096)? {
                return Ok(done);
            }
        }
    }
}

fn interpret_to_cell(text: &str, kind: ColumnKind) -> Cell {
    match interpret(text, kind) {
        Input::Empty => Cell::default(),
        Input::Text(text) => Cell { content: Content::Text(text), format: None },
        Input::Bool(on) => Cell { content: Content::Bool(on), format: None },
        Input::Formula(text) => Cell { content: Content::Formula(text), format: None },
        Input::Number { value, format } => {
            Cell { content: Content::Number(value), format: format.map(Arc::from) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_over_100k_cells_without_truncating() {
        let mut book = Book::new();
        let mut cells = Vec::with_capacity(100_050);
        for row in 1..=10_005u32 {
            for col in 1..=10u32 {
                cells.push((Pos::new(row, col), Cell::from(Content::Number(2.))));
            }
        }
        book.set_cells(0, "大量入力", cells).unwrap();

        let all = Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, MAX_COLUMNS) };
        let summary = selection_summary(&book, 0, all);
        assert_eq!(summary.count, 100_050);
        assert_eq!(summary.numeric_count, 100_050);
        assert_eq!(summary.sum, Some(200_100.));
        assert_eq!(summary.average, Some(2.));
    }

    #[test]
    fn summary_handles_full_sheet_selection_and_mixed_values() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(2, 1), "20").unwrap();
        book.type_text(0, Pos::new(3, 1), "文字").unwrap();
        book.type_text(0, Pos::new(100_000, 1), "30").unwrap();

        let all = Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, MAX_COLUMNS) };
        let summary = selection_summary(&book, 0, all);
        assert_eq!(summary.count, 4);
        assert_eq!(summary.numeric_count, 3);
        assert_eq!(summary.sum, Some(60.));
        assert_eq!(summary.average, Some(20.));
    }

    #[test]
    fn ctrl_jump_skips_empty_gaps_and_stops_at_edges() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "1").unwrap();
        book.type_text(0, Pos::new(2, 1), "2").unwrap();
        book.type_text(0, Pos::new(50_000, 1), "3").unwrap();

        assert_eq!(ctrl_jump(&book, 0, Pos::new(1, 1), MoveDir::Down), Pos::new(2, 1));
        assert_eq!(ctrl_jump(&book, 0, Pos::new(2, 1), MoveDir::Down), Pos::new(50_000, 1));
        assert_eq!(ctrl_jump(&book, 0, Pos::new(50_000, 1), MoveDir::Down), Pos::new(MAX_ROWS, 1));
        assert_eq!(ctrl_jump(&book, 0, Pos::new(MAX_ROWS, 1), MoveDir::Up), Pos::new(50_000, 1));
    }

    #[test]
    fn paste_builder_steps_and_cancels() {
        let mut tsv = String::new();
        for i in 1..=20 {
            tsv.push_str(&format!("{i}\t{}\r\n", i * 10));
        }
        let control = Arc::new(PasteControl::default());
        let mut builder =
            PasteBuilder::new(&tsv, Pos::new(1, 1), BTreeMap::new(), control.clone()).unwrap();
        let first = builder.step(10).unwrap();
        assert!(first.is_none());
        assert!(control.progress() > 0. && control.progress() < 1.);
        let (writes, area) = builder.finish_all().unwrap();
        assert_eq!(writes.len(), 40);
        assert_eq!(area, Area { first: Pos::new(1, 1), last: Pos::new(20, 2) });

        let cancel_ctrl = Arc::new(PasteControl::default());
        let mut cancelled =
            PasteBuilder::new(&tsv, Pos::new(1, 1), BTreeMap::new(), cancel_ctrl.clone()).unwrap();
        cancel_ctrl.cancel();
        assert!(cancelled.step(10).is_err());
    }
}
