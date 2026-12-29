//! 列の幅・行の高さと、隠した行・列。単位は px。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS};

pub const DEFAULT_WIDTH: f32 = 96.;
pub const DEFAULT_HEIGHT: f32 = 26.;
pub const MIN_WIDTH: f32 = 24.;
pub const MAX_WIDTH: f32 = 1800.;
pub const MIN_HEIGHT: f32 = 12.;
pub const MAX_HEIGHT: f32 = 546.;

/// 1シート分の寸法。標準と違うものだけを持つ。
/// 履歴が前後の姿を持てるよう、複製は `Arc` の参照数だけで済む。
#[derive(Clone, Debug, PartialEq)]
pub struct Sizes {
    default_width: f32,
    default_height: f32,
    widths: Arc<BTreeMap<u32, f32>>,
    heights: Arc<BTreeMap<u32, f32>>,
    hidden_columns: Arc<BTreeSet<u32>>,
    hidden_rows: Arc<BTreeSet<u32>>,
    manual_rows: Arc<BTreeSet<u32>>,
}

impl Default for Sizes {
    fn default() -> Self {
        Self::with_defaults(DEFAULT_WIDTH, DEFAULT_HEIGHT)
    }
}

impl Sizes {
    pub fn with_defaults(width: f32, height: f32) -> Self {
        Self {
            default_width: width.clamp(1., MAX_WIDTH),
            default_height: height.clamp(1., MAX_HEIGHT),
            widths: Arc::default(),
            heights: Arc::default(),
            hidden_columns: Arc::default(),
            hidden_rows: Arc::default(),
            manual_rows: Arc::default(),
        }
    }

    pub fn default_width(&self) -> f32 {
        self.default_width
    }

    pub fn default_height(&self) -> f32 {
        self.default_height
    }

    /// 見えている幅。隠した列は 0。
    pub fn col_width(&self, column: u32) -> f32 {
        if self.hidden_columns.contains(&column) { 0. } else { self.kept_width(column) }
    }

    /// 隠していても、再び見せたときの幅。
    pub fn kept_width(&self, column: u32) -> f32 {
        self.widths.get(&column).copied().unwrap_or(self.default_width)
    }

    /// 行の高さ。隠した行でも、再び見せたときの高さを返す。
    pub fn row_height(&self, row: u32) -> f32 {
        self.heights.get(&row).copied().unwrap_or(self.default_height)
    }

    /// 標準と違う列の幅。隠した列のものも含む。
    pub(crate) fn set_widths(&self) -> &BTreeMap<u32, f32> {
        &self.widths
    }

    /// 標準と違う高さの行。
    pub fn heights(&self) -> &BTreeMap<u32, f32> {
        &self.heights
    }

    pub fn hidden_columns(&self) -> &BTreeSet<u32> {
        &self.hidden_columns
    }

    pub fn hidden_rows(&self) -> &BTreeSet<u32> {
        &self.hidden_rows
    }

    /// 利用者が手で高さを決めた行か。
    pub fn is_manual_row(&self, row: u32) -> bool {
        self.manual_rows.contains(&row)
    }

    /// 利用者が手で高さを決めた行の一覧。
    pub fn manual_rows(&self) -> &BTreeSet<u32> {
        &self.manual_rows
    }

    pub(crate) fn widths(&self) -> &BTreeMap<u32, f32> {
        &self.widths
    }

    pub(crate) fn same_col_widths(&self, other: &Self) -> bool {
        self.default_width == other.default_width
            && (Arc::ptr_eq(&self.widths, &other.widths) || self.widths == other.widths)
            && (Arc::ptr_eq(&self.hidden_columns, &other.hidden_columns)
                || self.hidden_columns == other.hidden_columns)
    }

    pub fn set_col_width(&mut self, column: u32, width: f32) {
        if !(1..=MAX_COLUMNS).contains(&column) || !width.is_finite() {
            return;
        }
        self.load_width(column, width.clamp(MIN_WIDTH, MAX_WIDTH).round());
        if self.hidden_columns.contains(&column) {
            Arc::make_mut(&mut self.hidden_columns).remove(&column);
        }
    }

    pub fn set_row_height(&mut self, row: u32, height: f32) {
        if !(1..=MAX_ROWS).contains(&row) || !height.is_finite() {
            return;
        }
        self.load_row(row, height.clamp(MIN_HEIGHT, MAX_HEIGHT).round(), true);
    }

    /// ファイルにあった幅を、そのまま入れる。
    pub fn load_width(&mut self, column: u32, width: f32) {
        if (width - self.default_width).abs() < 0.5 {
            if self.widths.contains_key(&column) {
                Arc::make_mut(&mut self.widths).remove(&column);
            }
        } else {
            Arc::make_mut(&mut self.widths).insert(column, width);
        }
    }

    /// ファイルにあった高さを、そのまま入れる。
    pub fn load_row(&mut self, row: u32, height: f32, manual: bool) {
        if (height - self.default_height).abs() < 0.5 {
            if self.heights.contains_key(&row) {
                Arc::make_mut(&mut self.heights).remove(&row);
            }
        } else if self.heights.get(&row) != Some(&height) {
            Arc::make_mut(&mut self.heights).insert(row, height);
        }
        if manual {
            if !self.manual_rows.contains(&row) {
                Arc::make_mut(&mut self.manual_rows).insert(row);
            }
        } else if self.manual_rows.contains(&row) {
            Arc::make_mut(&mut self.manual_rows).remove(&row);
        }
    }

    /// 折り返しなどに合わせて行の高さを変える。手で決めた行は変えない。
    pub fn fit_row(&mut self, row: u32, height: f32) {
        if !(1..=MAX_ROWS).contains(&row) || !height.is_finite() || self.is_manual_row(row) {
            return;
        }
        let height = height.round().clamp(self.default_height, MAX_HEIGHT);
        self.load_row(row, height, false);
    }

    /// `first` から `last` までの行か列を、隠すか、再び見せる。
    pub fn set_hidden(&mut self, axis: Axis, first: u32, last: u32, hidden: bool) {
        let lines = match axis {
            Axis::Rows => &mut self.hidden_rows,
            Axis::Columns => &mut self.hidden_columns,
        };
        let last = last.min(axis.limit());
        if hidden {
            Arc::make_mut(lines).extend(first.max(1)..=last);
        } else if lines.range(first..=last.max(first)).next().is_some() {
            Arc::make_mut(lines).retain(|line| !(first..=last).contains(line));
        }
    }

    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let moved = |line: u32| {
            let line = if line < at { line } else { line.checked_add(count)? };
            (line <= axis.limit()).then_some(line)
        };
        self.move_lines(axis, moved);
    }

    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let end = at.saturating_add(count);
        let moved = |line: u32| match line {
            _ if line < at => Some(line),
            _ if line < end => None,
            _ => Some(line - count),
        };
        self.move_lines(axis, moved);
    }

    fn move_lines(&mut self, axis: Axis, moved: impl Fn(u32) -> Option<u32>) {
        let (sizes, hidden) = match axis {
            Axis::Rows => (&mut self.heights, &mut self.hidden_rows),
            Axis::Columns => (&mut self.widths, &mut self.hidden_columns),
        };
        if !sizes.is_empty() {
            let next = sizes.iter().filter_map(|(line, size)| Some((moved(*line)?, *size)));
            *sizes = Arc::new(next.collect());
        }
        if !hidden.is_empty() {
            *hidden = Arc::new(hidden.iter().filter_map(|line| moved(*line)).collect());
        }
        if axis == Axis::Rows && !self.manual_rows.is_empty() {
            self.manual_rows =
                Arc::new(self.manual_rows.iter().filter_map(|line| moved(*line)).collect());
        }
    }

    /// `column`（1から）の左端の座標。変えた列だけを見る。
    pub fn col_offset(&self, column: u32) -> f64 {
        let column = column.clamp(1, MAX_COLUMNS + 1);
        let usual = f64::from(self.default_width);
        let changed: f64 =
            self.widths.range(..column).map(|(_, width)| f64::from(*width) - usual).sum();
        let hidden: f64 =
            self.hidden_columns.range(..column).map(|c| f64::from(self.kept_width(*c))).sum();
        f64::from(column - 1) * usual + changed - hidden
    }

    /// `row`（1から）の上端の座標。隠した行も数える。
    pub fn row_offset(&self, row: u32) -> f64 {
        let row = row.clamp(1, MAX_ROWS + 1);
        let usual = f64::from(self.default_height);
        let changed: f64 =
            self.heights.range(..row).map(|(_, height)| f64::from(*height) - usual).sum();
        f64::from(row - 1) * usual + changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_columns_take_no_room_and_keep_their_width() {
        let mut sizes = Sizes::with_defaults(72., 25.);
        sizes.set_col_width(2, 100.);
        sizes.set_hidden(Axis::Columns, 2, 3, true);
        assert_eq!((sizes.col_width(2), sizes.kept_width(2)), (0., 100.));
        assert_eq!(sizes.col_offset(4), 72.);
        sizes.insert_lines(Axis::Columns, 1, 1);
        assert_eq!(sizes.col_offset(5), 144.);
        sizes.set_hidden(Axis::Columns, 1, 9, false);
        assert_eq!(sizes.col_offset(5), 72. + 72. + 100. + 72.);
        sizes.delete_lines(Axis::Columns, 3, 1);
        assert_eq!(sizes, Sizes::with_defaults(72., 25.));
    }

    #[test]
    fn rows_keep_their_height_when_hidden() {
        let mut sizes = Sizes::default();
        sizes.set_row_height(3, 40.);
        sizes.set_hidden(Axis::Rows, 3, 3, true);
        assert_eq!(sizes.row_height(3), 40.);
        assert_eq!(sizes.row_offset(4), 26. * 2. + 40.);
        assert!(sizes.hidden_rows().contains(&3));
    }
}
