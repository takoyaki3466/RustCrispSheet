//! フィルター。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::address::{Axis, MAX_ROWS, Pos};
use crate::book::{Book, Used};
use crate::find::wildcard_matches;
use crate::format;
use crate::layout::Area;
use crate::style::normalize_area;
use crate::value::{Content, Value};

/// 数値の比較。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberOp {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

/// 文字の比較（大文字と小文字は区別しない）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOp {
    /// `*` `?` `~` のワイルドカードが使える全体一致。
    Equal,
    NotEqual,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
}

/// 1つの比較条件。
#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    Number(NumberOp, f64),
    Text(TextOp, String),
}

/// 2つの比較条件のつなぎ方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    And,
    Or,
}

/// 1列分のフィルター条件。
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    /// 選んだ表示文字の一覧に一致する行だけを残す。空セルは `""`。
    Values(BTreeSet<String>),
    /// 空のセルだけを残す。
    Blank,
    /// 空でないセルだけを残す。
    NotBlank,
    /// 数値または文字の比較条件（最大2つの AND・OR）。
    Custom { first: Rule, second: Option<(Join, Rule)> },
    /// 数値の上位または下位 N 件（`percent` が真なら上位・下位 N %）。
    TopBottom { top: bool, count: usize, percent: bool },
}

/// 列の値の一覧（表示文字と件数）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueCount {
    /// 表示文字。空のセルは `""`。
    pub text: String,
    pub count: usize,
}

/// 1シート分のフィルター。先頭行を見出しとして扱い、2行目以降を絞り込む。
#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    area: Area,
    columns: BTreeMap<u32, Condition>,
}

impl Filter {
    /// 範囲を指定してフィルターを作る。範囲外なら `None`。
    pub fn new(area: Area) -> Option<Self> {
        let area = normalize_area(area)?;
        Some(Self { area, columns: BTreeMap::new() })
    }

    pub fn area(&self) -> Area {
        self.area
    }

    /// 列に条件を設定する。列がフィルター範囲の外なら `false`。
    pub fn set_condition(&mut self, column: u32, condition: Condition) -> bool {
        if !(self.area.first.column..=self.area.last.column).contains(&column) {
            return false;
        }
        self.columns.insert(column, condition);
        true
    }

    pub fn clear_condition(&mut self, column: u32) -> bool {
        self.columns.remove(&column).is_some()
    }

    pub fn clear_all(&mut self) {
        self.columns.clear();
    }

    pub fn condition(&self, column: u32) -> Option<&Condition> {
        self.columns.get(&column)
    }

    /// 範囲を変えた写し。外に出た列の条件は消える。
    pub(crate) fn resized(&self, area: Area) -> Option<Self> {
        let mut next = Self::new(area)?;
        let inside = self.columns.range(area.first.column..=area.last.column);
        next.columns = inside.map(|(column, condition)| (*column, condition.clone())).collect();
        Some(next)
    }

    pub fn has_conditions(&self) -> bool {
        !self.columns.is_empty()
    }

    /// 条件に合わず隠れる行番号を返す。見出し行は常に残る。
    pub fn hidden_rows(&self, book: &Book, sheet: usize) -> BTreeSet<u32> {
        if self.columns.is_empty()
            || self.area.first.row >= self.area.last.row
            || book.sheet_names().nth(sheet).is_none()
        {
            return BTreeSet::new();
        }
        let data_first = self.area.first.row + 1;
        let (rows_data, last_used) =
            self.collect_rows(book, sheet, |col| self.columns.contains_key(&col));
        let wanted_cols: Vec<u32> = self.columns.keys().copied().collect();
        let (col_merges, merge_last_used) = self.collect_col_merges(book, sheet, &wanted_cols);
        let effective_last = self.effective_last(last_used.max(merge_last_used));
        if effective_last < data_first {
            return BTreeSet::new();
        }

        // 結合がなければそのままの速さで評価する。
        if col_merges.is_empty() {
            let thresholds: BTreeMap<u32, Option<f64>> = self
                .columns
                .iter()
                .filter_map(|(&col, cond)| match cond {
                    Condition::TopBottom { top, count, percent } => {
                        let mut nums: Vec<f64> = rows_data
                            .values()
                            .filter_map(|cols| match cols.get(&col) {
                                Some((Value::Number(n), _)) if !n.is_nan() => Some(*n),
                                _ => None,
                            })
                            .collect();
                        Some((col, compute_threshold(&mut nums, *top, *count, *percent)))
                    }
                    _ => None,
                })
                .collect();

            let empty_cell = (Value::Empty, None);
            let mut hidden = BTreeSet::new();
            for row in data_first..=effective_last {
                let row_cols = rows_data.get(&row);
                let matched = self.columns.iter().all(|(&col, cond)| {
                    let (value, fmt) = row_cols.and_then(|m| m.get(&col)).unwrap_or(&empty_cell);
                    let limit = thresholds.get(&col).copied().flatten();
                    matches_with_threshold(value, fmt.as_deref(), cond, limit)
                });
                if !matched {
                    hidden.insert(row);
                }
            }
            return hidden;
        }

        // 上位・下位 N の境目を先に求める。結合の値は1回だけ数える。
        let thresholds: BTreeMap<u32, Option<f64>> = self
            .columns
            .iter()
            .filter_map(|(&col, cond)| match cond {
                Condition::TopBottom { top, count, percent } => {
                    let merges = col_merges.get(&col).map(Vec::as_slice).unwrap_or(&[]);
                    let mut nums = Vec::new();
                    for m in merges {
                        if m.first_row > effective_last {
                            break;
                        }
                        if let Value::Number(n) = m.cell.0
                            && !n.is_nan()
                        {
                            nums.push(n);
                        }
                    }
                    let mut cursor = 0usize;
                    for (&row, cols) in &rows_data {
                        if row > effective_last {
                            break;
                        }
                        if merge_at(merges, &mut cursor, row).is_some() {
                            continue;
                        }
                        if let Some((Value::Number(n), _)) = cols.get(&col)
                            && !n.is_nan()
                        {
                            nums.push(*n);
                        }
                    }
                    Some((col, compute_threshold(&mut nums, *top, *count, *percent)))
                }
                _ => None,
            })
            .collect();

        struct ColCursor<'a> {
            col: u32,
            cond: &'a Condition,
            merges: &'a [ColMerge],
            cursor: usize,
        }

        let mut states: Vec<ColCursor<'_>> = self
            .columns
            .iter()
            .map(|(&col, cond)| ColCursor {
                col,
                cond,
                merges: col_merges.get(&col).map(Vec::as_slice).unwrap_or(&[]),
                cursor: 0,
            })
            .collect();

        let empty_cell = (Value::Empty, None);
        let mut hidden = BTreeSet::new();
        for row in data_first..=effective_last {
            let row_cols = rows_data.get(&row);
            let matched = states.iter_mut().all(|state| {
                let (value, fmt) = if let Some(merged) =
                    merge_at(state.merges, &mut state.cursor, row)
                {
                    (&merged.cell.0, &merged.cell.1)
                } else {
                    let (v, f) = row_cols.and_then(|m| m.get(&state.col)).unwrap_or(&empty_cell);
                    (v, f)
                };
                let limit = thresholds.get(&state.col).copied().flatten();
                matches_with_threshold(value, fmt.as_deref(), state.cond, limit)
            });
            if !matched {
                hidden.insert(row);
            }
        }
        hidden
    }

    /// 指定した列にある表示文字と、その件数の一覧を返す。空は末尾に置く。
    pub fn column_values(&self, book: &Book, sheet: usize, column: u32) -> Vec<ValueCount> {
        if !(self.area.first.column..=self.area.last.column).contains(&column)
            || self.area.first.row >= self.area.last.row
            || book.sheet_names().nth(sheet).is_none()
        {
            return Vec::new();
        }
        let data_first = self.area.first.row + 1;
        let (rows_data, last_used) = self.collect_rows(book, sheet, |col| col == column);
        let (col_merges, merge_last_used) = self.collect_col_merges(book, sheet, &[column]);
        let effective_last = self.effective_last(last_used.max(merge_last_used));
        if effective_last < data_first {
            return Vec::new();
        }
        let total_rows = (effective_last - data_first + 1) as usize;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut non_empty_seen = 0usize;
        let merges = col_merges.get(&column).map(Vec::as_slice).unwrap_or(&[]);
        if merges.is_empty() {
            for (&row, cols) in &rows_data {
                if row > effective_last {
                    break;
                }
                if let Some((value, fmt)) = cols.get(&column) {
                    let text = format::display(value, fmt.as_deref());
                    if !text.is_empty() {
                        *counts.entry(text).or_insert(0) += 1;
                        non_empty_seen += 1;
                    }
                }
            }
        } else {
            for m in merges {
                if m.first_row > effective_last {
                    break;
                }
                let end = m.last_row.min(effective_last);
                let span = (end - m.first_row + 1) as usize;
                let text = format::display(&m.cell.0, m.cell.1.as_deref());
                if !text.is_empty() {
                    *counts.entry(text).or_insert(0) += span;
                    non_empty_seen += span;
                }
            }
            let mut cursor = 0usize;
            for (&row, cols) in &rows_data {
                if row > effective_last {
                    break;
                }
                if merge_at(merges, &mut cursor, row).is_some() {
                    continue;
                }
                if let Some((value, fmt)) = cols.get(&column) {
                    let text = format::display(value, fmt.as_deref());
                    if !text.is_empty() {
                        *counts.entry(text).or_insert(0) += 1;
                        non_empty_seen += 1;
                    }
                }
            }
        }
        let blanks = total_rows.saturating_sub(non_empty_seen);
        let mut list: Vec<ValueCount> =
            counts.into_iter().map(|(text, count)| ValueCount { text, count }).collect();
        if blanks > 0 {
            list.push(ValueCount { text: String::new(), count: blanks });
        }
        list
    }

    /// 行または列の挿入に合わせて範囲と列番号を動かす。範囲が端から押し出されたら `false`。
    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) -> bool {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit {
            return true;
        }
        match axis {
            Axis::Rows => {
                if let Some((r1, r2)) =
                    shift_span_insert(self.area.first.row, self.area.last.row, at, count, limit)
                {
                    self.area.first.row = r1;
                    self.area.last.row = r2;
                    true
                } else {
                    self.columns.clear();
                    false
                }
            }
            Axis::Columns => {
                let Some((c1, c2)) = shift_span_insert(
                    self.area.first.column,
                    self.area.last.column,
                    at,
                    count,
                    limit,
                ) else {
                    self.columns.clear();
                    return false;
                };
                self.area.first.column = c1;
                self.area.last.column = c2;
                self.columns = std::mem::take(&mut self.columns)
                    .into_iter()
                    .filter_map(|(col, cond)| {
                        let moved = if col < at { col } else { col.checked_add(count)? };
                        (c1..=c2).contains(&moved).then_some((moved, cond))
                    })
                    .collect();
                true
            }
        }
    }

    /// 行または列の削除に合わせて範囲と列番号を縮める。範囲全体が消えたら `false`。
    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) -> bool {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit {
            return true;
        }
        let count = count.min(limit - at + 1);
        let del_last = at + count - 1;
        match axis {
            Axis::Rows => {
                if let Some((r1, r2)) =
                    shift_span_delete(self.area.first.row, self.area.last.row, at, count, limit)
                {
                    self.area.first.row = r1;
                    self.area.last.row = r2;
                    true
                } else {
                    self.columns.clear();
                    false
                }
            }
            Axis::Columns => {
                let Some((c1, c2)) = shift_span_delete(
                    self.area.first.column,
                    self.area.last.column,
                    at,
                    count,
                    limit,
                ) else {
                    self.columns.clear();
                    return false;
                };
                self.area.first.column = c1;
                self.area.last.column = c2;
                self.columns = std::mem::take(&mut self.columns)
                    .into_iter()
                    .filter_map(|(col, cond)| {
                        let moved = if col < at {
                            col
                        } else if col <= del_last {
                            return None;
                        } else {
                            col - count
                        };
                        (c1..=c2).contains(&moved).then_some((moved, cond))
                    })
                    .collect();
                true
            }
        }
    }

    fn effective_last(&self, last_used: u32) -> u32 {
        if self.area.last.row == MAX_ROWS {
            last_used.max(self.area.first.row)
        } else {
            self.area.last.row
        }
    }

    /// データ行の値と表示形式を集める。同時に範囲内の最後の使用行も返す。
    #[allow(clippy::type_complexity)]
    fn collect_rows(
        &self,
        book: &Book,
        sheet: usize,
        mut want_col: impl FnMut(u32) -> bool,
    ) -> (BTreeMap<u32, BTreeMap<u32, (Value, Option<std::sync::Arc<str>>)>>, u32) {
        let data_first = self.area.first.row + 1;
        let mut rows: BTreeMap<u32, BTreeMap<u32, (Value, Option<std::sync::Arc<str>>)>> =
            BTreeMap::new();
        let mut last_used = self.area.first.row;
        book.visit_rows(sheet, |row, used| {
            if row < data_first {
                return true;
            }
            if row > self.area.last.row {
                return false;
            }
            for item in used {
                if !(self.area.first.column..=self.area.last.column).contains(&item.column) {
                    continue;
                }
                let value = used_value(item);
                if value != Value::Empty {
                    last_used = last_used.max(row);
                }
                if want_col(item.column) {
                    rows.entry(row)
                        .or_default()
                        .insert(item.column, (value, item.cell.format.clone()));
                }
            }
            true
        });
        for (at, kept) in book.kept(sheet) {
            if at.row >= data_first && self.area.contains(at) {
                if kept.value != Value::Empty {
                    last_used = last_used.max(at.row);
                }
                if want_col(at.column) {
                    let format = book.cell(sheet, at).format;
                    rows.entry(at.row)
                        .or_default()
                        .entry(at.column)
                        .or_insert_with(|| (kept.value.clone(), format));
                }
            }
        }
        (rows, last_used)
    }

    /// 対象列に重なる結合を列ごと・行の昇順に集める。全列フィルター用に結合末尾の最大行も返す。
    fn collect_col_merges(
        &self,
        book: &Book,
        sheet: usize,
        wanted_cols: &[u32],
    ) -> (BTreeMap<u32, Vec<ColMerge>>, u32) {
        let merges = book.merges(sheet);
        if merges.is_empty() {
            return (BTreeMap::new(), self.area.first.row);
        }
        let data_first = self.area.first.row + 1;
        let full_col = self.area.last.row == MAX_ROWS;
        let mut by_col: BTreeMap<u32, Vec<ColMerge>> = BTreeMap::new();
        let mut last_used = self.area.first.row;
        for &m in merges.all() {
            if m.last.row < data_first || m.first.row > self.area.last.row {
                continue;
            }
            if m.last.column < self.area.first.column || m.first.column > self.area.last.column {
                continue;
            }
            let lo = wanted_cols.partition_point(|&c| c < m.first.column);
            let hi = wanted_cols.partition_point(|&c| c <= m.last.column);
            if lo == hi && !full_col {
                continue;
            }
            let (value, fmt) = cell_value_and_format(book, sheet, m.first);
            let clipped_last = m.last.row.min(self.area.last.row);
            if value != Value::Empty {
                last_used = last_used.max(clipped_last);
            }
            if lo < hi {
                let first_row = m.first.row.max(data_first);
                let cell = Arc::new((value, fmt));
                for &col in &wanted_cols[lo..hi] {
                    by_col.entry(col).or_default().push(ColMerge {
                        first_row,
                        last_row: clipped_last,
                        cell: Arc::clone(&cell),
                    });
                }
            }
        }
        (by_col, last_used)
    }
}

struct ColMerge {
    first_row: u32,
    last_row: u32,
    cell: Arc<(Value, Option<Arc<str>>)>,
}

/// 行の昇順にカーソルを進め、`row` を含む結合があれば返す。
fn merge_at<'a>(merges: &'a [ColMerge], cursor: &mut usize, row: u32) -> Option<&'a ColMerge> {
    while *cursor < merges.len() && merges[*cursor].last_row < row {
        *cursor += 1;
    }
    merges.get(*cursor).filter(|m| m.first_row <= row)
}

fn cell_value_and_format(book: &Book, sheet: usize, at: Pos) -> (Value, Option<Arc<str>>) {
    let cell = book.cell(sheet, at);
    let value = match &cell.content {
        Content::Empty | Content::Formula(_) => book.value(sheet, at),
        Content::Kept(kept) => kept.value.clone(),
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
    };
    (value, cell.format)
}

fn matches_with_threshold(
    value: &Value,
    fmt: Option<&str>,
    cond: &Condition,
    limit: Option<f64>,
) -> bool {
    match cond {
        Condition::TopBottom { top, .. } => {
            let Some(limit) = limit else {
                return false;
            };
            match value {
                Value::Number(n) if !n.is_nan() => {
                    if *top {
                        *n >= limit
                    } else {
                        *n <= limit
                    }
                }
                _ => false,
            }
        }
        _ => matches_condition(value, fmt, cond),
    }
}

fn used_value(item: &Used) -> Value {
    if let Some(value) = &item.result {
        return value.clone();
    }
    match &item.cell.content {
        Content::Empty => Value::Empty,
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
        Content::Formula(_) | Content::Kept(_) => Value::Empty,
    }
}

fn is_blank(value: &Value) -> bool {
    matches!(value, Value::Empty) || matches!(value, Value::Text(s) if s.is_empty())
}

fn matches_condition(value: &Value, fmt: Option<&str>, cond: &Condition) -> bool {
    match cond {
        Condition::Values(allowed) => allowed.contains(&format::display(value, fmt)),
        Condition::Blank => is_blank(value),
        Condition::NotBlank => !is_blank(value),
        Condition::Custom { first, second } => {
            let a = matches_rule(value, fmt, first);
            match second {
                None => a,
                Some((Join::And, other)) => a && matches_rule(value, fmt, other),
                Some((Join::Or, other)) => a || matches_rule(value, fmt, other),
            }
        }
        Condition::TopBottom { .. } => false,
    }
}

fn matches_rule(value: &Value, fmt: Option<&str>, rule: &Rule) -> bool {
    match rule {
        Rule::Number(op, target) => {
            if target.is_nan() {
                return false;
            }
            let Value::Number(n) = value else { return false };
            if n.is_nan() {
                return false;
            }
            match op {
                NumberOp::Equal => *n == *target,
                NumberOp::NotEqual => *n != *target,
                NumberOp::Greater => *n > *target,
                NumberOp::GreaterOrEqual => *n >= *target,
                NumberOp::Less => *n < *target,
                NumberOp::LessOrEqual => *n <= *target,
            }
        }
        Rule::Text(op, pattern) => {
            let shown = format::display(value, fmt);
            if matches!(value, Value::Empty) {
                return matches!(op, TextOp::Equal) && wildcard_matches(&shown, pattern, false);
            }
            match op {
                TextOp::Equal => wildcard_matches(&shown, pattern, false),
                TextOp::NotEqual => !wildcard_matches(&shown, pattern, false),
                TextOp::Contains => shown.to_lowercase().contains(&pattern.to_lowercase()),
                TextOp::NotContains => !shown.to_lowercase().contains(&pattern.to_lowercase()),
                TextOp::StartsWith => shown.to_lowercase().starts_with(&pattern.to_lowercase()),
                TextOp::EndsWith => shown.to_lowercase().ends_with(&pattern.to_lowercase()),
            }
        }
    }
}

fn compute_threshold(nums: &mut [f64], top: bool, count: usize, percent: bool) -> Option<f64> {
    if nums.is_empty() || count == 0 {
        return None;
    }
    if top {
        nums.sort_by(|a, b| b.total_cmp(a));
    } else {
        nums.sort_by(f64::total_cmp);
    }
    let keep = if percent {
        let ratio = (count.min(100) as f64) / 100.0;
        ((nums.len() as f64 * ratio).floor() as usize).clamp(1, nums.len())
    } else {
        count.min(nums.len())
    };
    Some(nums[keep - 1])
}

fn shift_span_insert(start: u32, end: u32, at: u32, count: u32, limit: u32) -> Option<(u32, u32)> {
    if start == 1 && end == limit {
        return Some((start, end));
    }
    let start = if start >= at { start.saturating_add(count) } else { start };
    let end = if end >= at { end.saturating_add(count) } else { end };
    (start <= limit).then(|| (start, end.min(limit)))
}

fn shift_span_delete(start: u32, end: u32, at: u32, count: u32, limit: u32) -> Option<(u32, u32)> {
    if start == 1 && end == limit {
        return Some((start, end));
    }
    let last = at.saturating_add(count).saturating_sub(1);
    let start = if start < at {
        start
    } else if start > last {
        start - count
    } else {
        at
    };
    let end = if end < at {
        end
    } else if end > last {
        end - count
    } else {
        at.checked_sub(1)?
    };
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Cell;
    use crate::value::ErrorKind;

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn sample_book() -> Book {
        let mut book = Book::new();
        let cells = vec![
            (pos("A1"), Cell::from(Content::Text("品目".into()))),
            (pos("B1"), Cell::from(Content::Text("金額".into()))),
            (pos("A2"), Cell::from(Content::Text("りんご".into()))),
            (pos("B2"), Cell { content: Content::Number(1000.0), format: Some("#,##0".into()) }),
            (pos("A3"), Cell::from(Content::Text("みかん".into()))),
            (pos("B3"), Cell { content: Content::Number(250.0), format: Some("#,##0".into()) }),
            (pos("A4"), Cell::from(Content::Text("りんごジュース".into()))),
            (pos("B4"), Cell { content: Content::Number(500.0), format: Some("#,##0".into()) }),
            (pos("A5"), Cell::from(Content::Empty)),
            (pos("B5"), Cell { content: Content::Number(1000.0), format: Some("#,##0".into()) }),
            (pos("A6"), Cell::from(Content::Text("ぶどう".into()))),
            (pos("B6"), Cell::from(Content::Error(ErrorKind::Na))),
        ];
        book.set_cells(0, "準備", cells).unwrap();
        book
    }

    #[test]
    fn values_list_and_blanks() {
        let book = sample_book();
        let mut filter = Filter::new(area("A1:B6")).unwrap();

        let vals = filter.column_values(&book, 0, 2);
        assert_eq!(
            vals,
            vec![
                ValueCount { text: "#N/A".into(), count: 1 },
                ValueCount { text: "1,000".into(), count: 2 },
                ValueCount { text: "250".into(), count: 1 },
                ValueCount { text: "500".into(), count: 1 },
            ]
        );
        let a_vals = filter.column_values(&book, 0, 1);
        assert_eq!(a_vals.last(), Some(&ValueCount { text: String::new(), count: 1 }));

        filter.set_condition(1, Condition::Values(["りんご".into(), "".into()].into()));
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([3, 4, 6]));

        filter.set_condition(1, Condition::Blank);
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 3, 4, 6]));

        filter.set_condition(1, Condition::NotBlank);
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([5]));
    }

    #[test]
    fn custom_number_and_text_rules_with_and_or() {
        let book = sample_book();
        let mut filter = Filter::new(area("A1:B6")).unwrap();

        // 300 以上 1000 未満（AND）→ 4行目（500）だけ残る。
        filter.set_condition(
            2,
            Condition::Custom {
                first: Rule::Number(NumberOp::GreaterOrEqual, 300.0),
                second: Some((Join::And, Rule::Number(NumberOp::Less, 1000.0))),
            },
        );
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 3, 5, 6]));

        // 文字条件（OR）：「りんご」で始まる、または「ぶどう」で終わる。
        filter.clear_all();
        filter.set_condition(
            1,
            Condition::Custom {
                first: Rule::Text(TextOp::StartsWith, "りんご".into()),
                second: Some((Join::Or, Rule::Text(TextOp::EndsWith, "ぶどう".into()))),
            },
        );
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([3, 5]));

        // ワイルドカード一致。
        filter.set_condition(
            1,
            Condition::Custom {
                first: Rule::Text(TextOp::Equal, "りんご*".into()), second: None
            },
        );
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([3, 5, 6]));

        // NaN の閾値でも panic しない。
        filter.set_condition(
            2,
            Condition::Custom { first: Rule::Number(NumberOp::Greater, f64::NAN), second: None },
        );
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 3, 4, 5, 6]));
    }

    #[test]
    fn top_and_bottom_n_with_ties_and_full_column() {
        let book = sample_book();
        // 全列（A:B = 1,048,576行）でも使用行までしか見ない。
        let mut filter = Filter::new(area("A:B")).unwrap();
        // 金額は [1000, 250, 500, 1000]。上位1件は同率の 1000 が2行とも残る。
        filter.set_condition(2, Condition::TopBottom { top: true, count: 1, percent: false });
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([3, 4, 6]));

        // 下位2件 → 250 と 500 が残る。
        filter.set_condition(2, Condition::TopBottom { top: false, count: 2, percent: false });
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 5, 6]));

        // 0件ならすべて隠れる。
        filter.set_condition(2, Condition::TopBottom { top: true, count: 0, percent: false });
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 3, 4, 5, 6]));
    }

    #[test]
    fn insert_and_delete_lines_update_filter() {
        let mut filter = Filter::new(area("B2:D10")).unwrap();
        assert!(!filter.set_condition(1, Condition::NotBlank));
        assert!(filter.set_condition(3, Condition::NotBlank));
        assert!(filter.has_conditions());

        // 手前に列を2本挿入 → D2:F10、条件の列 3 → 5。
        assert!(filter.insert_lines(Axis::Columns, 1, 2));
        assert_eq!(filter.area(), area("D2:F10"));
        assert_eq!(filter.condition(5), Some(&Condition::NotBlank));
        assert_eq!(filter.condition(3), None);

        // 条件の列そのものを削除 → D2:E10、条件は消える。
        assert!(filter.delete_lines(Axis::Columns, 5, 1));
        assert_eq!(filter.area(), area("D2:E10"));
        assert!(!filter.has_conditions());

        // 範囲の行をすべて削除 → フィルターが消える（false）。
        assert!(!filter.delete_lines(Axis::Rows, 2, 9));
        assert!(Filter::new(Area::cell(Pos::new(0, 1))).is_none());
    }

    #[test]
    fn merged_cells_filter_values_conditions_top_and_after_row_insert() {
        let mut book = Book::new();
        // A1:C7 の表。A2:A4="関東"（縦結合）、A5:A6="関西"（縦結合）、A7="九州"。
        // B2:B4=1000（表示形式付き・縦結合）、B5=800、B6=200、B7=500。
        // C2="x", C3="y", C4="x", C5="x", C6="y", C7="x"。
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell::from(Content::Text("地域".into()))),
                (pos("B1"), Cell::from(Content::Text("額".into()))),
                (pos("C1"), Cell::from(Content::Text("印".into()))),
                (pos("A2"), Cell::from(Content::Text("関東".into()))),
                (
                    pos("B2"),
                    Cell { content: Content::Number(1000.0), format: Some("#,##0".into()) },
                ),
                (pos("C2"), Cell::from(Content::Text("x".into()))),
                (pos("C3"), Cell::from(Content::Text("y".into()))),
                (pos("C4"), Cell::from(Content::Text("x".into()))),
                (pos("A5"), Cell::from(Content::Text("関西".into()))),
                (pos("B5"), Cell { content: Content::Number(800.0), format: Some("#,##0".into()) }),
                (pos("C5"), Cell::from(Content::Text("x".into()))),
                (pos("B6"), Cell { content: Content::Number(200.0), format: Some("#,##0".into()) }),
                (pos("C6"), Cell::from(Content::Text("y".into()))),
                (pos("A7"), Cell::from(Content::Text("九州".into()))),
                (pos("B7"), Cell { content: Content::Number(500.0), format: Some("#,##0".into()) }),
                (pos("C7"), Cell::from(Content::Text("x".into()))),
            ],
        )
        .unwrap();
        book.merge_cells(0, area("A2:A4")).unwrap();
        book.merge_cells(0, area("A5:A6")).unwrap();
        book.merge_cells(0, area("B2:B4")).unwrap();

        let mut filter = Filter::new(area("A1:C7")).unwrap();

        // 1) column_values：結合の値を範囲のすべての行が持つ（表示形式も左上のもの）。
        assert_eq!(
            filter.column_values(&book, 0, 1),
            vec![
                ValueCount { text: "九州".into(), count: 1 },
                ValueCount { text: "関東".into(), count: 3 },
                ValueCount { text: "関西".into(), count: 2 },
            ]
        );
        assert_eq!(
            filter.column_values(&book, 0, 2),
            vec![
                ValueCount { text: "1,000".into(), count: 3 },
                ValueCount { text: "200".into(), count: 1 },
                ValueCount { text: "500".into(), count: 1 },
                ValueCount { text: "800".into(), count: 1 },
            ]
        );

        // 2) 値フィルター：A="関東" なら 2〜4行目すべて残る。
        filter.set_condition(1, Condition::Values(BTreeSet::from(["関東".into()])));
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([5, 6, 7]));

        // 3) ほかの列の条件とは行ごとに「かつ」：A="関東" AND C="x" → 2行目と4行目だけ残る。
        filter.set_condition(3, Condition::Values(BTreeSet::from(["x".into()])));
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([3, 5, 6, 7]));

        // 4) 条件フィルター（数値比較）：B >= 800 → 2〜5行目が残る。
        filter.clear_all();
        filter.set_condition(
            2,
            Condition::Custom {
                first: Rule::Number(NumberOp::GreaterOrEqual, 800.0),
                second: None,
            },
        );
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([6, 7]));

        // 5) 上位・下位は結合の値を1回だけ数える。
        // B列のユニークな値は [1000(結合), 800, 200, 500]。上位2件は 1000 と 800 → 2〜5行目が残る。
        filter.set_condition(2, Condition::TopBottom { top: true, count: 2, percent: false });
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([6, 7]));

        // 下位2件は 200 と 500 → 6, 7行目だけ残る。
        filter.set_condition(2, Condition::TopBottom { top: false, count: 2, percent: false });
        assert_eq!(filter.hidden_rows(&book, 0), BTreeSet::from([2, 3, 4, 5]));

        // 6) 行の挿入の後も、広がった結合とフィルター範囲が追従して正しく絞り込める。
        filter.clear_all();
        filter.set_condition(1, Condition::Values(BTreeSet::from(["関東".into()])));
        book.set_filter(0, Some(filter)).unwrap();
        // 3行目に2行挿入 → A2:A4 が A2:A6 に広がり、フィルター範囲は A1:C9 になる。
        book.insert(0, Axis::Rows, 3, 2).unwrap();
        assert_eq!(book.hidden_rows(0), BTreeSet::from([7, 8, 9]));
        let counts = book.filter(0).unwrap().column_values(&book, 0, 1);
        assert_eq!(
            counts,
            vec![
                ValueCount { text: "九州".into(), count: 1 },
                ValueCount { text: "関東".into(), count: 5 },
                ValueCount { text: "関西".into(), count: 2 },
            ]
        );
    }
}
