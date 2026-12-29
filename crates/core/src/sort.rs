//! 範囲の並べ替え。

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::address::{MAX_COLUMNS, Pos};
use crate::book::{Book, Cell};
use crate::layout::Area;
use crate::refs;
use crate::style::{Merges, normalize_area};
use crate::value::{Content, Kept, Value};

/// 並べ替えの向き。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Ascending,
    Descending,
}

/// 並べ替えの基準にする列と向き。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// シートの列番号（1から）。
    pub column: u32,
    pub order: Order,
}

/// 並べ替えの条件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// 先頭の行を見出しとして動かさないか。
    pub has_header: bool,
    /// 文字の大文字と小文字を区別するか。
    pub case_sensitive: bool,
}

/// 並べ替えを断る理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SortError {
    NoSuchSheet,
    OutOfRange,
    EmptyKeys,
    KeyOutOfRange(u32),
    /// 結合セルが範囲に含まれるため、並べ替えできない（SPEC の P8）。
    HasMerges {
        reason: String,
        merges: Vec<Area>,
    },
}

impl fmt::Display for SortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SortError::NoSuchSheet => f.write_str("シートがありません"),
            SortError::OutOfRange => f.write_str("並べ替える範囲が表の端を超えています"),
            SortError::EmptyKeys => f.write_str("並べ替えの基準にする列を選んでください"),
            SortError::KeyOutOfRange(col) => {
                write!(f, "基準の列（{col}列目）が選択範囲の外にあります")
            }
            SortError::HasMerges { reason, .. } => f.write_str(reason),
        }
    }
}

impl std::error::Error for SortError {}

/// 並べ替えの計画。
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// 実際に並べ替えるデータ行の範囲（見出し行は含まない）。
    pub area: Area,
    /// 元の位置から動くデータ行の `(元の行, 新しい行)`。新しい行の昇順。
    pub moves: Vec<(u32, u32)>,
    /// `Book::set_cells` にそのまま渡せる変更の一覧。
    pub cells: Vec<(Pos, Cell)>,
    /// キーに空以外の値を持つ行の、新しい順番（`dest = area.first.row + index`）。
    ranked: Vec<u32>,
    /// `(元の行, 新しい位置のオフセット)` を元の行の昇順に並べたもの。
    /// 元の行→新しい行と、空キー行の移動先を対数時間で求めるために使う。
    ranked_dest: Vec<(u32, u32)>,
}

impl Plan {
    /// 新しい行番号 `dest` に移動してくる、元の行番号を返す。
    pub fn source_row(&self, dest: u32) -> u32 {
        if dest < self.area.first.row || dest > self.area.last.row {
            return dest;
        }
        let offset = (dest - self.area.first.row) as usize;
        if offset < self.ranked.len() {
            return self.ranked[offset];
        }
        let rank = (offset - self.ranked.len()) as u32;
        // `ranked_dest` に含まれない行のうち、`rank` 番目（0始まり）を二分探索する。
        let mut lo = 0;
        let mut hi = self.ranked_dest.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let skipped = (self.ranked_dest[mid].0 - self.area.first.row) - mid as u32;
            if skipped <= rank {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        self.area.first.row + rank + lo as u32
    }

    /// 元の行番号 `source` が移動する、新しい行番号を返す。
    pub fn dest_row(&self, source: u32) -> u32 {
        if source < self.area.first.row || source > self.area.last.row {
            return source;
        }
        match self.ranked_dest.binary_search_by_key(&source, |&(row, _)| row) {
            Ok(idx) => self.area.first.row + self.ranked_dest[idx].1,
            Err(idx) => source + (self.ranked_dest.len() - idx) as u32,
        }
    }

    /// 狭い範囲の並べ替え結果を確認するための、新しい行番号の並び（元の行番号の一覧）。
    /// `area` が空のときは空を返す。
    pub fn row_order(&self, range: std::ops::RangeInclusive<u32>) -> Vec<u32> {
        range.map(|dest| self.source_row(dest)).collect()
    }

    /// 元の行の連続区間 `first..=last` が移動する先の連続区間（昇順・隣接マージ済み）を返す。
    fn dest_spans(&self, first: u32, last: u32) -> Vec<(u32, u32)> {
        if first > last {
            return Vec::new();
        }
        let mut spans: Vec<(u32, u32)> = Vec::new();
        let start_idx = self.ranked_dest.partition_point(|&(row, _)| row < first);
        let mut cursor = first;
        let mut idx = start_idx;
        while idx < self.ranked_dest.len() && self.ranked_dest[idx].0 <= last {
            let (r, offset) = self.ranked_dest[idx];
            if cursor < r {
                let shift = (self.ranked_dest.len() - idx) as u32;
                spans.push((cursor + shift, (r - 1) + shift));
            }
            let dest = self.area.first.row + offset;
            spans.push((dest, dest));
            cursor = r + 1;
            idx += 1;
        }
        if cursor <= last {
            let shift = (self.ranked_dest.len() - idx) as u32;
            spans.push((cursor + shift, last + shift));
        }
        spans.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(spans.len());
        for (s, e) in spans {
            if let Some(prev) = merged.last_mut()
                && s <= prev.1.saturating_add(1)
            {
                prev.1 = prev.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        merged
    }
}

/// 結合セルを保ったまま並べ替える計画。
#[derive(Clone, Debug, PartialEq)]
pub struct MergedPlan {
    /// 行の移動とセルの変更内容。
    pub plan: Plan,
    /// 並べ替え後にデータ範囲へ設定し直す結合の一覧。
    pub merges: Vec<Area>,
    /// 並べ替え後に行が離れて元の形に戻せなくなる結合（元の場所）。
    pub breaks: Vec<Area>,
}

/// 範囲の並べ替えを計画する。シート自体は変えない。
pub fn plan(
    book: &Book,
    sheet: usize,
    area: Area,
    keys: &[Key],
    options: Options,
    merges: &Merges,
) -> Result<Plan, SortError> {
    if book.sheet_names().nth(sheet).is_none() {
        return Err(SortError::NoSuchSheet);
    }
    let area = normalize_area(area).ok_or(SortError::OutOfRange)?;
    if keys.is_empty() {
        return Err(SortError::EmptyKeys);
    }
    for key in keys {
        if !(area.first.column..=area.last.column).contains(&key.column) {
            return Err(SortError::KeyOutOfRange(key.column));
        }
    }
    let blocking = merges.intersecting(area);
    if !blocking.is_empty() {
        return Err(SortError::HasMerges {
            reason: "範囲に結合セルが含まれているため、並べ替えできません。結合を解除してからやり直してください"
                .to_owned(),
            merges: blocking,
        });
    }

    let first_row =
        if options.has_header { area.first.row.saturating_add(1) } else { area.first.row };
    if first_row >= area.last.row {
        return Ok(Plan {
            area: Area {
                first: Pos::new(first_row.min(area.last.row), area.first.column),
                last: area.last,
            },
            moves: Vec::new(),
            cells: Vec::new(),
            ranked: Vec::new(),
            ranked_dest: Vec::new(),
        });
    }
    let data_area = Area { first: Pos::new(first_row, area.first.column), last: area.last };

    // 使っている行だけを集める。全列（1,048,576行）でも空行は舐めない。
    let mut key_cols: Vec<u32> = keys.iter().map(|k| k.column).collect();
    key_cols.sort_unstable();
    key_cols.dedup();

    let mut active_cells: BTreeMap<u32, BTreeMap<u32, Cell>> = BTreeMap::new();
    let mut key_values: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    let mut put_key = |row: u32, col: u32, val: Value| {
        if val != Value::Empty
            && let Ok(index) = key_cols.binary_search(&col)
        {
            let entry = key_values.entry(row).or_insert_with(|| vec![Value::Empty; key_cols.len()]);
            entry[index] = val;
        }
    };

    book.visit_rows(sheet, |row, used| {
        if row < first_row {
            return true;
        }
        if row > area.last.row {
            return false;
        }
        for item in used {
            if !(area.first.column..=area.last.column).contains(&item.column) {
                continue;
            }
            let value = used_value(item);
            put_key(row, item.column, value);
            if item.cell != Cell::default() {
                active_cells.entry(row).or_default().insert(item.column, item.cell.clone());
            }
        }
        true
    });
    // 結果が空の Kept 数式も落とさずに拾う。
    for (at, kept) in book.kept(sheet) {
        if data_area.contains(at) {
            put_key(at.row, at.column, kept.value.clone());
            active_cells
                .entry(at.row)
                .or_default()
                .entry(at.column)
                .or_insert_with(|| book.cell(sheet, at));
        }
    }

    // どれか1つでも空でないキーを持つ行だけを安定ソートする。
    // 全キーが空の行と空行は、常に後ろに元の順で並ぶ。
    let mut ranked: Vec<u32> = key_values.keys().copied().collect();
    let lookup = |row: u32, col: u32| -> &Value {
        let index = key_cols.binary_search(&col).unwrap_or(0);
        key_values.get(&row).and_then(|vals| vals.get(index)).unwrap_or(&Value::Empty)
    };
    ranked.sort_by(|&a, &b| {
        for key in keys {
            let ord = cmp_values(
                lookup(a, key.column),
                lookup(b, key.column),
                key.order,
                options.case_sensitive,
            );
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    });
    let mut ranked_dest: Vec<(u32, u32)> =
        ranked.iter().enumerate().map(|(offset, &row)| (row, offset as u32)).collect();
    ranked_dest.sort_unstable_by_key(|&(row, _)| row);

    let plan_stub =
        Plan { area: data_area, moves: Vec::new(), cells: Vec::new(), ranked, ranked_dest };

    // 値が入っていた行と、その移動先だけを調べれば、必要な書き込みと消去がすべてそろう。
    let mut touched_dests: BTreeSet<u32> = BTreeSet::new();
    for &row in active_cells.keys() {
        touched_dests.insert(row);
        touched_dests.insert(plan_stub.dest_row(row));
    }
    for (offset, &src) in plan_stub.ranked.iter().enumerate() {
        let dest = first_row + offset as u32;
        touched_dests.insert(dest);
        touched_dests.insert(src);
    }

    let mut moves = Vec::new();
    let mut cells = Vec::new();
    let empty_row = BTreeMap::new();
    for dest in touched_dests {
        let src = plan_stub.source_row(dest);
        if src == dest {
            continue;
        }
        moves.push((src, dest));
        let src_cells = active_cells.get(&src).unwrap_or(&empty_row);
        let dest_cells = active_cells.get(&dest).unwrap_or(&empty_row);
        let mut columns: BTreeSet<u32> = src_cells.keys().copied().collect();
        columns.extend(dest_cells.keys().copied());
        for column in columns {
            if column > MAX_COLUMNS {
                continue;
            }
            let from = Pos::new(src, column);
            let to = Pos::new(dest, column);
            let moved = match src_cells.get(&column) {
                Some(cell) => translate_cell(cell, from, to),
                None => Cell::default(),
            };
            let current = dest_cells.get(&column).cloned().unwrap_or_default();
            if moved != current {
                cells.push((to, moved));
            }
        }
    }

    Ok(Plan {
        area: plan_stub.area,
        moves,
        cells,
        ranked: plan_stub.ranked,
        ranked_dest: plan_stub.ranked_dest,
    })
}

/// 結合セルを保ったまま範囲の並べ替えを計画する。シート自体は変えない。
/// 範囲の外にはみ出す結合、または見出し行とデータ行にまたがる結合は `SortError::HasMerges` で断る。
pub fn plan_merged(
    book: &Book,
    sheet: usize,
    area: Area,
    keys: &[Key],
    options: Options,
    merges: &Merges,
) -> Result<MergedPlan, SortError> {
    if book.sheet_names().nth(sheet).is_none() {
        return Err(SortError::NoSuchSheet);
    }
    let area = normalize_area(area).ok_or(SortError::OutOfRange)?;
    if keys.is_empty() {
        return Err(SortError::EmptyKeys);
    }
    for key in keys {
        if !(area.first.column..=area.last.column).contains(&key.column) {
            return Err(SortError::KeyOutOfRange(key.column));
        }
    }

    let first_row =
        if options.has_header { area.first.row.saturating_add(1) } else { area.first.row };
    let mut blocking = Vec::new();
    let mut data_merges = Vec::new();
    for m in merges.intersecting(area) {
        let inside = area.contains(m.first) && area.contains(m.last);
        let crosses_header =
            options.has_header && m.first.row == area.first.row && m.last.row > area.first.row;
        if !inside || crosses_header {
            blocking.push(m);
        } else if m.first.row >= first_row {
            data_merges.push(m);
        }
    }
    if !blocking.is_empty() {
        return Err(SortError::HasMerges {
            reason: "範囲の外にはみ出す結合、または見出しとデータにまたがる結合があるため、並べ替えできません"
                .to_owned(),
            merges: blocking,
        });
    }

    if data_merges.is_empty() {
        let plain = plan(book, sheet, area, keys, options, &Merges::new())?;
        return Ok(MergedPlan { plan: plain, merges: Vec::new(), breaks: Vec::new() });
    }
    if first_row >= area.last.row {
        return Ok(MergedPlan {
            plan: Plan {
                area: Area {
                    first: Pos::new(first_row.min(area.last.row), area.first.column),
                    last: area.last,
                },
                moves: Vec::new(),
                cells: Vec::new(),
                ranked: Vec::new(),
                ranked_dest: Vec::new(),
            },
            merges: data_merges,
            breaks: Vec::new(),
        });
    }

    let data_area = Area { first: Pos::new(first_row, area.first.column), last: area.last };
    let merge_index = MergeIndex::new(&data_merges);

    let merge_origins: Vec<(Area, Cell, Value)> = data_merges
        .iter()
        .map(|&m| {
            let cell = book.cell(sheet, m.first);
            let value = cell_value(book, sheet, m.first, &cell);
            (m, cell, value)
        })
        .collect();

    let mut key_cols: Vec<u32> = keys.iter().map(|k| k.column).collect();
    key_cols.sort_unstable();
    key_cols.dedup();
    let key_indices: Vec<usize> =
        keys.iter().map(|k| key_cols.binary_search(&k.column).unwrap_or(0)).collect();

    // キー列ごとの結合一覧（同一列内の結合は非重複かつ `first.row` 昇順）。
    let mut key_col_merges: Vec<Vec<usize>> = vec![Vec::new(); key_cols.len()];
    for (m_idx, m) in data_merges.iter().enumerate() {
        let lo = key_cols.partition_point(|&c| c < m.first.column);
        let hi = key_cols.partition_point(|&c| c <= m.last.column);
        for list in &mut key_col_merges[lo..hi] {
            list.push(m_idx);
        }
    }

    let mut active_cells: BTreeMap<u32, BTreeMap<u32, Cell>> = BTreeMap::new();
    let mut raw_keys: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    let mut put_raw_key = |row: u32, col: u32, val: Value| {
        if val != Value::Empty
            && let Ok(index) = key_cols.binary_search(&col)
        {
            let entry = raw_keys.entry(row).or_insert_with(|| vec![Value::Empty; key_cols.len()]);
            entry[index] = val;
        }
    };

    book.visit_rows(sheet, |row, used| {
        if row < first_row {
            return true;
        }
        if row > area.last.row {
            return false;
        }
        for item in used {
            if !(area.first.column..=area.last.column).contains(&item.column) {
                continue;
            }
            if item.cell != Cell::default() {
                active_cells.entry(row).or_default().insert(item.column, item.cell.clone());
            }
            if merge_index.find(Pos::new(row, item.column)).is_none() {
                put_raw_key(row, item.column, used_value(item));
            }
        }
        true
    });
    for (at, kept) in book.kept(sheet) {
        if data_area.contains(at) {
            active_cells
                .entry(at.row)
                .or_default()
                .entry(at.column)
                .or_insert_with(|| book.cell(sheet, at));
            if merge_index.find(at).is_none() {
                put_raw_key(at.row, at.column, kept.value.clone());
            }
        }
    }

    // どれか1つでも空でないキーを持つ行（非結合セルまたはキー列を含む非空結合）を昇順に集める。
    let mut key_intervals: Vec<(u32, u32)> = merge_origins
        .iter()
        .filter(|(m, _, val)| {
            *val != Value::Empty
                && key_cols.iter().any(|col| (m.first.column..=m.last.column).contains(col))
        })
        .map(|(m, _, _)| (m.first.row, m.last.row))
        .collect();
    key_intervals.sort_unstable();
    let mut merged_intervals: Vec<(u32, u32)> = Vec::new();
    for (s, e) in key_intervals {
        if let Some(prev) = merged_intervals.last_mut()
            && s <= prev.1.saturating_add(1)
        {
            prev.1 = prev.1.max(e);
        } else {
            merged_intervals.push((s, e));
        }
    }

    let mut ranked: Vec<u32> = Vec::with_capacity(raw_keys.len());
    let mut raw_iter = raw_keys.keys().copied().peekable();
    for (s, e) in merged_intervals {
        while let Some(&r) = raw_iter.peek() {
            if r < s {
                ranked.push(r);
                raw_iter.next();
            } else if r <= e {
                raw_iter.next();
            } else {
                break;
            }
        }
        ranked.extend(s..=e);
    }
    ranked.extend(raw_iter);

    let lookup = |row: u32, key_idx: usize| -> &Value {
        if let Some(m_idx) = find_col_merge(&key_col_merges[key_idx], &data_merges, row) {
            return &merge_origins[m_idx].2;
        }
        raw_keys.get(&row).and_then(|vals| vals.get(key_idx)).unwrap_or(&Value::Empty)
    };
    ranked.sort_by(|&a, &b| {
        for (key, &key_idx) in keys.iter().zip(&key_indices) {
            let ord = cmp_values(
                lookup(a, key_idx),
                lookup(b, key_idx),
                key.order,
                options.case_sensitive,
            );
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    });
    let mut ranked_dest: Vec<(u32, u32)> =
        ranked.iter().enumerate().map(|(offset, &row)| (row, offset as u32)).collect();
    ranked_dest.sort_unstable_by_key(|&(row, _)| row);

    let plan_stub =
        Plan { area: data_area, moves: Vec::new(), cells: Vec::new(), ranked, ranked_dest };

    // 各結合の移動先から、結合し直す範囲と分かれた結合（breaks）を求める。
    let mut new_merges: Vec<Area> = Vec::new();
    let mut breaks: Vec<Area> = Vec::new();
    let mut new_merge_heads: BTreeMap<Pos, usize> = BTreeMap::new();
    for (m_idx, &m) in data_merges.iter().enumerate() {
        let runs = plan_stub.dest_spans(m.first.row, m.last.row);
        if runs.len() > 1 {
            breaks.push(m);
        }
        for (d_start, d_end) in runs {
            let run_area = Area {
                first: Pos::new(d_start, m.first.column),
                last: Pos::new(d_end, m.last.column),
            };
            if run_area.first != run_area.last {
                new_merges.push(run_area);
            }
            new_merge_heads.insert(run_area.first, m_idx);
        }
    }
    new_merges.sort_by_key(|a| (a.first, a.last));

    let mut touched_dests: BTreeSet<u32> = BTreeSet::new();
    for &row in active_cells.keys() {
        touched_dests.insert(row);
        touched_dests.insert(plan_stub.dest_row(row));
    }
    for (offset, &src) in plan_stub.ranked.iter().enumerate() {
        let dest = first_row + offset as u32;
        touched_dests.insert(dest);
        touched_dests.insert(src);
    }
    for &head in new_merge_heads.keys() {
        touched_dests.insert(head.row);
    }
    for &m in &data_merges {
        touched_dests.insert(m.first.row);
        touched_dests.insert(plan_stub.dest_row(m.first.row));
    }

    let mut moves = Vec::new();
    for &dest in &touched_dests {
        let src = plan_stub.source_row(dest);
        if src != dest {
            moves.push((src, dest));
        }
    }

    // 変更が生じうるセルだけを集めて、元の内容と違うものだけ出力する。
    let mut candidate_cells: BTreeSet<Pos> = BTreeSet::new();
    for (&row, cols) in &active_cells {
        let dest = plan_stub.dest_row(row);
        for &col in cols.keys() {
            if col <= MAX_COLUMNS {
                candidate_cells.insert(Pos::new(row, col));
                candidate_cells.insert(Pos::new(dest, col));
            }
        }
    }
    for &head in new_merge_heads.keys() {
        candidate_cells.insert(head);
    }
    for &m in &data_merges {
        candidate_cells.insert(m.first);
    }

    let mut cells = Vec::new();
    for pos in candidate_cells {
        if pos.column > MAX_COLUMNS {
            continue;
        }
        let src = plan_stub.source_row(pos.row);
        let src_pos = Pos::new(src, pos.column);
        let wanted = if let Some(&m_idx) = new_merge_heads.get(&pos) {
            translate_cell(&merge_origins[m_idx].1, merge_origins[m_idx].0.first, pos)
        } else if merge_index.find(src_pos).is_some() {
            Cell::default()
        } else {
            active_cells
                .get(&src)
                .and_then(|cols| cols.get(&pos.column))
                .map(|cell| translate_cell(cell, src_pos, pos))
                .unwrap_or_default()
        };
        let current = active_cells
            .get(&pos.row)
            .and_then(|cols| cols.get(&pos.column))
            .cloned()
            .unwrap_or_default();
        if wanted != current {
            cells.push((pos, wanted));
        }
    }

    Ok(MergedPlan {
        plan: Plan {
            area: plan_stub.area,
            moves,
            cells,
            ranked: plan_stub.ranked,
            ranked_dest: plan_stub.ranked_dest,
        },
        merges: new_merges,
        breaks,
    })
}

struct MergeIndex<'a> {
    merges: &'a [Area],
    prefix_max_last_row: Vec<u32>,
}

impl<'a> MergeIndex<'a> {
    fn new(merges: &'a [Area]) -> Self {
        let mut prefix_max_last_row = Vec::with_capacity(merges.len());
        let mut max_row = 0u32;
        for m in merges {
            max_row = max_row.max(m.last.row);
            prefix_max_last_row.push(max_row);
        }
        Self { merges, prefix_max_last_row }
    }

    fn find(&self, at: Pos) -> Option<usize> {
        let hi = self.merges.partition_point(|m| m.first.row <= at.row);
        if hi == 0 {
            return None;
        }
        let lo = self.prefix_max_last_row[..hi].partition_point(|&max_r| max_r < at.row);
        (lo..hi).find(|&i| self.merges[i].contains(at))
    }
}

fn find_col_merge(col_merges: &[usize], data_merges: &[Area], row: u32) -> Option<usize> {
    let idx = col_merges.partition_point(|&m_idx| data_merges[m_idx].first.row <= row);
    if idx == 0 {
        return None;
    }
    let m_idx = col_merges[idx - 1];
    (data_merges[m_idx].last.row >= row).then_some(m_idx)
}

fn cell_value(book: &Book, sheet: usize, at: Pos, cell: &Cell) -> Value {
    match &cell.content {
        Content::Empty | Content::Formula(_) => book.value(sheet, at),
        Content::Kept(kept) => kept.value.clone(),
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
    }
}

fn used_value(item: &crate::book::Used) -> Value {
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

fn translate_cell(cell: &Cell, from: Pos, to: Pos) -> Cell {
    let content = match &cell.content {
        Content::Formula(text) => Content::Formula(refs::translate(text, from, to)),
        Content::Kept(kept) => Content::Kept(Arc::new(Kept {
            text: refs::translate(&kept.text, from, to),
            value: kept.value.clone(),
            reason: kept.reason.clone(),
            since: kept.since,
            home: kept.home,
        })),
        other => other.clone(),
    };
    Cell { content, format: cell.format.clone() }
}

/// Excel と同じ並べ替え順（昇順：数値→文字→FALSE→TRUE→エラー、空は常に最後）。
pub(crate) fn cmp_values(a: &Value, b: &Value, order: Order, case_sensitive: bool) -> Ordering {
    match (a, b) {
        (Value::Empty, Value::Empty) => Ordering::Equal,
        (Value::Empty, _) => Ordering::Greater,
        (_, Value::Empty) => Ordering::Less,
        _ => {
            let asc = cmp_non_empty(a, b, case_sensitive);
            match order {
                Order::Ascending => asc,
                Order::Descending => asc.reverse(),
            }
        }
    }
}

fn cmp_non_empty(a: &Value, b: &Value, case_sensitive: bool) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Number(_) => 0u8,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Error(_) => 3,
        Value::Empty => 4,
    };
    let by_kind = rank(a).cmp(&rank(b));
    if by_kind != Ordering::Equal {
        return by_kind;
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => cmp_f64(*x, *y),
        (Value::Text(x), Value::Text(y)) => cmp_text(x, y, case_sensitive),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        // Excel と同じく、すべてのエラー値は同じ順位にして元の順を保つ。
        (Value::Error(_), Value::Error(_)) => Ordering::Equal,
        _ => Ordering::Equal,
    }
}

fn cmp_f64(a: f64, b: f64) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.total_cmp(&b),
    }
}

fn cmp_text(a: &str, b: &str, case_sensitive: bool) -> Ordering {
    let fold = a.to_lowercase().cmp(&b.to_lowercase());
    if !case_sensitive || fold != Ordering::Equal {
        return fold;
    }
    // Excel と同じく、同じ文字なら小文字を大文字より前に置く（a < A < b < B）。
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            let by_case = ca.is_uppercase().cmp(&cb.is_uppercase());
            return if by_case != Ordering::Equal { by_case } else { ca.cmp(&cb) };
        }
    }
    a.cmp(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::MAX_ROWS;
    use crate::value::ErrorKind;

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    #[test]
    fn excel_type_order_asc_and_desc_and_blanks_always_last() {
        let mut book = Book::new();
        let cells = vec![
            (pos("A1"), Cell::from(Content::Empty)),
            (pos("A2"), Cell::from(Content::Error(ErrorKind::Div))),
            (pos("A3"), Cell::from(Content::Bool(true))),
            (pos("A4"), Cell::from(Content::Bool(false))),
            (pos("A5"), Cell::from(Content::Text("beta".into()))),
            (pos("A6"), Cell::from(Content::Text("Alpha".into()))),
            (pos("A7"), Cell::from(Content::Number(10.0))),
            (pos("A8"), Cell::from(Content::Number(-2.5))),
            (pos("A9"), Cell::from(Content::Error(ErrorKind::Na))),
        ];
        book.set_cells(0, "準備", cells).unwrap();

        let merges = Merges::new();
        let asc = plan(
            &book,
            0,
            area("A1:A9"),
            &[Key { column: 1, order: Order::Ascending }],
            Options::default(),
            &merges,
        )
        .unwrap();
        assert_eq!(asc.row_order(1..=9), vec![8, 7, 6, 5, 4, 3, 2, 9, 1]);

        let desc = plan(
            &book,
            0,
            area("A1:A9"),
            &[Key { column: 1, order: Order::Descending }],
            Options::default(),
            &merges,
        )
        .unwrap();
        // エラー同士（2行目と9行目）は安定で順を保ち、空（1行目）は降順でも最後。
        assert_eq!(desc.row_order(1..=9), vec![2, 9, 3, 4, 5, 6, 7, 8, 1]);

        book.set_cells(0, "並べ替え", asc.cells).unwrap();
        assert_eq!(book.value(0, pos("A1")), Value::Number(-2.5));
        assert_eq!(book.value(0, pos("A2")), Value::Number(10.0));
        assert_eq!(book.value(0, pos("A3")), Value::Text("Alpha".into()));
        assert_eq!(book.value(0, pos("A4")), Value::Text("beta".into()));
        assert_eq!(book.value(0, pos("A5")), Value::Bool(false));
        assert_eq!(book.value(0, pos("A6")), Value::Bool(true));
        assert_eq!(book.value(0, pos("A7")), Value::Error(ErrorKind::Div));
        assert_eq!(book.value(0, pos("A8")), Value::Error(ErrorKind::Na));
        assert_eq!(book.value(0, pos("A9")), Value::Empty);
    }

    #[test]
    fn multi_key_header_stability_and_case_sensitivity() {
        let mut book = Book::new();
        let rows = [
            ("部署", "名前", "順"),
            ("A", "b", "1"),
            ("a", "a", "2"),
            ("A", "a", "3"),
            ("a", "A", "4"),
        ];
        let mut cells = Vec::new();
        for (i, (dept, name, tag)) in rows.iter().enumerate() {
            let r = i as u32 + 1;
            cells.push((Pos::new(r, 1), Cell::from(Content::Text((*dept).into()))));
            cells.push((Pos::new(r, 2), Cell::from(Content::Text((*name).into()))));
            cells.push((Pos::new(r, 3), Cell::from(Content::Text((*tag).into()))));
        }
        book.set_cells(0, "準備", cells).unwrap();
        let merges = Merges::new();

        // 大文字と小文字を区別しない：部署はすべて同順なので、名前→元の順で並ぶ。
        let insensitive = plan(
            &book,
            0,
            area("A1:C5"),
            &[
                Key { column: 1, order: Order::Ascending },
                Key { column: 2, order: Order::Ascending },
            ],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap();
        assert_eq!(insensitive.row_order(2..=5), vec![3, 4, 5, 2]);

        // 区別する：小文字 "a" が大文字 "A" より前。
        let sensitive = plan(
            &book,
            0,
            area("A1:C5"),
            &[
                Key { column: 1, order: Order::Ascending },
                Key { column: 2, order: Order::Ascending },
            ],
            Options { has_header: true, case_sensitive: true },
            &merges,
        )
        .unwrap();
        assert_eq!(sensitive.row_order(2..=5), vec![3, 5, 4, 2]);
    }

    #[test]
    fn translates_relative_formulas_in_sorted_rows() {
        let mut book = Book::new();
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("D1"), Cell::from(Content::Number(10.0))),
                (pos("A1"), Cell::from(Content::Number(30.0))),
                (pos("B1"), Cell::from(Content::Formula("=A1+$D$1".into()))),
                (pos("A2"), Cell::from(Content::Number(10.0))),
                (pos("B2"), Cell::from(Content::Formula("=A2+$D$1".into()))),
                (pos("A3"), Cell::from(Content::Number(20.0))),
                (pos("B3"), Cell::from(Content::Formula("=A3+$D$1".into()))),
            ],
        )
        .unwrap();

        let planned = plan(
            &book,
            0,
            area("A1:B3"),
            &[Key { column: 1, order: Order::Ascending }],
            Options::default(),
            &Merges::new(),
        )
        .unwrap();
        assert_eq!(planned.row_order(1..=3), vec![2, 3, 1]);
        book.set_cells(0, "並べ替え", planned.cells).unwrap();
        assert_eq!(book.formula(0, pos("B1")).as_deref(), Some("=A1+$D$1"));
        assert_eq!(book.formula(0, pos("B2")).as_deref(), Some("=A2+$D$1"));
        assert_eq!(book.formula(0, pos("B3")).as_deref(), Some("=A3+$D$1"));
        assert_eq!(book.value(0, pos("B1")), Value::Number(20.0));
        assert_eq!(book.value(0, pos("B2")), Value::Number(30.0));
        assert_eq!(book.value(0, pos("B3")), Value::Number(40.0));
    }

    #[test]
    fn rejects_merges_and_handles_full_column_sparsely() {
        let mut book = Book::new();
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell::from(Content::Text("見出し".into()))),
                (Pos::new(MAX_ROWS, 1), Cell::from(Content::Number(5.0))),
                (Pos::new(MAX_ROWS, 2), Cell::from(Content::Text("末尾".into()))),
                (pos("A3"), Cell::from(Content::Number(1.0))),
            ],
        )
        .unwrap();

        let mut merges = Merges::new();
        merges.add(area("A2:B3")).unwrap();
        let err = plan(
            &book,
            0,
            area("A:B"),
            &[Key { column: 1, order: Order::Ascending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap_err();
        assert!(matches!(err, SortError::HasMerges { merges: m, .. } if m == vec![area("A2:B3")]));

        // 結合を解除すれば、1,048,576行の全列でも速く並べ替えられる。
        merges.remove(area("A2:B3"));
        let planned = plan(
            &book,
            0,
            area("A:B"),
            &[Key { column: 1, order: Order::Ascending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap();
        assert_eq!(planned.source_row(2), 3);
        assert_eq!(planned.source_row(3), MAX_ROWS);
        assert_eq!(planned.dest_row(MAX_ROWS), 3);
        assert!(planned.cells.len() <= 6);

        book.set_cells(0, "並べ替え", planned.cells).unwrap();
        assert_eq!(book.value(0, pos("A2")), Value::Number(1.0));
        assert_eq!(book.value(0, pos("A3")), Value::Number(5.0));
        assert_eq!(book.value(0, pos("B3")), Value::Text("末尾".into()));
        assert_eq!(book.value(0, Pos::new(MAX_ROWS, 1)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(MAX_ROWS, 2)), Value::Empty);
    }

    #[test]
    fn nan_and_error_validation_never_panic() {
        assert_eq!(
            cmp_values(&Value::Number(f64::NAN), &Value::Number(1.0), Order::Ascending, false),
            Ordering::Greater
        );
        assert_eq!(
            cmp_values(&Value::Number(-0.0), &Value::Number(0.0), Order::Ascending, false),
            Ordering::Equal
        );
        let book = Book::new();
        let merges = Merges::new();
        assert_eq!(
            plan(
                &book,
                5,
                area("A1:B2"),
                &[Key { column: 1, order: Order::Ascending }],
                Options::default(),
                &merges
            ),
            Err(SortError::NoSuchSheet)
        );
        assert_eq!(
            plan(&book, 0, area("A1:B2"), &[], Options::default(), &merges),
            Err(SortError::EmptyKeys)
        );
        assert_eq!(
            plan(
                &book,
                0,
                area("A1:B2"),
                &[Key { column: 3, order: Order::Ascending }],
                Options::default(),
                &merges
            ),
            Err(SortError::KeyOutOfRange(3))
        );
    }

    #[test]
    fn plan_merged_rejects_outside_and_header_crossing_merges() {
        let mut book = Book::new();
        book.type_text(0, pos("A1"), "見出し").unwrap();
        book.type_text(0, pos("A2"), "1").unwrap();
        book.type_text(0, pos("A3"), "2").unwrap();

        // 範囲の外にはみ出す結合は HasMerges で断る。
        let mut merges = Merges::new();
        merges.add(area("B2:C2")).unwrap();
        let err = plan_merged(
            &book,
            0,
            area("A1:B3"),
            &[Key { column: 1, order: Order::Ascending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap_err();
        assert!(matches!(err, SortError::HasMerges { merges: m, .. } if m == vec![area("B2:C2")]));

        // 見出し行とデータ行にまたがる結合も HasMerges で断る。
        let mut merges = Merges::new();
        merges.add(area("A1:A2")).unwrap();
        let err = plan_merged(
            &book,
            0,
            area("A1:B3"),
            &[Key { column: 1, order: Order::Ascending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap_err();
        assert!(matches!(err, SortError::HasMerges { merges: m, .. } if m == vec![area("A1:A2")]));

        // 見出し行の中だけの横結合は許される。
        let mut merges = Merges::new();
        merges.add(area("A1:B1")).unwrap();
        let ok = plan_merged(
            &book,
            0,
            area("A1:B3"),
            &[Key { column: 1, order: Order::Descending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap();
        assert!(ok.breaks.is_empty());
        assert_eq!(ok.plan.row_order(2..=3), vec![3, 2]);
    }

    #[test]
    fn plan_merged_remerges_keeps_separate_same_value_and_reports_breaks() {
        let mut book = Book::new();
        // A2:A3="東京"(B=30,40), A4:A5="東京"(B=10,20) の別々の2結合。
        book.set_cells(
            0,
            "準備",
            vec![
                (pos("A1"), Cell::from(Content::Text("拠点".into()))),
                (pos("B1"), Cell::from(Content::Text("値".into()))),
                (pos("A2"), Cell::from(Content::Text("東京".into()))),
                (pos("B2"), Cell::from(Content::Number(30.0))),
                (pos("B3"), Cell::from(Content::Number(40.0))),
                (pos("A4"), Cell::from(Content::Text("東京".into()))),
                (pos("B4"), Cell::from(Content::Number(10.0))),
                (pos("B5"), Cell::from(Content::Number(20.0))),
            ],
        )
        .unwrap();
        let mut merges = Merges::new();
        merges.add(area("A2:A3")).unwrap();
        merges.add(area("A4:A5")).unwrap();

        // 2キー（拠点昇順・値昇順）：同じ値の別結合が隣り合っても別々のまま。
        let planned = plan_merged(
            &book,
            0,
            area("A1:B5"),
            &[
                Key { column: 1, order: Order::Ascending },
                Key { column: 2, order: Order::Ascending },
            ],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap();
        assert!(planned.breaks.is_empty());
        assert_eq!(planned.merges, vec![area("A2:A3"), area("A4:A5")]);
        assert_eq!(planned.plan.row_order(2..=5), vec![4, 5, 2, 3]);

        // 3行目の値を 5 にすると、A2:A3 の行が 2行目と5行目に分かれて壊れる。
        book.type_text(0, pos("B3"), "5").unwrap();
        let broken = plan_merged(
            &book,
            0,
            area("A1:B5"),
            &[Key { column: 2, order: Order::Ascending }],
            Options { has_header: true, case_sensitive: false },
            &merges,
        )
        .unwrap();
        assert_eq!(broken.breaks, vec![area("A2:A3")]);
        assert_eq!(broken.plan.row_order(2..=5), vec![3, 4, 5, 2]);
        // A4:A5 は 3..=4 にまとまって残り、A2:A3 は 2行目と5行目に分かれて結合なしになる。
        assert_eq!(broken.merges, vec![area("A3:A4")]);
    }
}
