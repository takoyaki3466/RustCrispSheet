//! 表の寸法・見える範囲の計算・当たり判定。GPUI に依存せず、100万行でも全行を舐めない。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use table_editor_core::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::{Area, Frozen};

pub const DEFAULT_COL_WIDTH: f32 = 96.;
pub const DEFAULT_ROW_HEIGHT: f32 = 26.;
const MIN_COL_WIDTH: f32 = 24.;
const MAX_COL_WIDTH: f32 = 800.;
const MIN_ROW_HEIGHT: f32 = 18.;
const MAX_ROW_HEIGHT: f32 = 400.;
pub const ROW_HEADER_WIDTH: f32 = 52.;
pub const COL_HEADER_HEIGHT: f32 = 26.;
pub const SCROLLBAR_SIZE: f32 = 12.;
pub const FILL_HANDLE_SIZE: f32 = 7.;
pub const FILTER_BUTTON_SIZE: f32 = 18.;
const RESIZE_HIT_MARGIN: f32 = 4.;

/// 隠れた行を対数時間で飛ばすための索引。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HiddenIndex {
    set: Arc<BTreeSet<u32>>,
    sorted: Arc<Vec<u32>>,
}

impl HiddenIndex {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_set(set: BTreeSet<u32>) -> Self {
        let sorted: Vec<u32> = set.iter().copied().collect();
        Self { set: Arc::new(set), sorted: Arc::new(sorted) }
    }

    pub fn from_arc(set: Arc<BTreeSet<u32>>) -> Self {
        let sorted: Vec<u32> = set.iter().copied().collect();
        Self { set, sorted: Arc::new(sorted) }
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn contains(&self, row: u32) -> bool {
        self.set.contains(&row)
    }

    pub fn set(&self) -> &BTreeSet<u32> {
        &self.set
    }

    pub fn arc(&self) -> Arc<BTreeSet<u32>> {
        Arc::clone(&self.set)
    }

    /// `row` より手前（`1..row`）にある隠れた行の本数。O(log H)。
    pub fn count_before(&self, row: u32) -> u32 {
        self.sorted.partition_point(|&r| r < row) as u32
    }

    /// `row` 以降で最初に見えている行。すべて隠れていれば `None`。
    pub fn next_visible_at_or_after(&self, mut row: u32) -> Option<u32> {
        row = row.max(1);
        while row <= MAX_ROWS && self.set.contains(&row) {
            row += 1;
        }
        (row <= MAX_ROWS).then_some(row)
    }

    /// `row` 以前で最後に見えている行。すべて隠れていれば `None`。
    pub fn prev_visible_at_or_before(&self, mut row: u32) -> Option<u32> {
        row = row.min(MAX_ROWS);
        while row >= 1 && self.set.contains(&row) {
            row -= 1;
        }
        (row >= 1).then_some(row)
    }
}

/// 画面に並ぶ1行の描画位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowLayoutItem {
    pub row: u32,
    /// ペイン上端からの相対 Y 座標。
    pub y: f32,
    pub height: f32,
}

/// 画面に並ぶ1列の描画位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColLayoutItem {
    pub col: u32,
    /// ペイン左端からの相対 X 座標。
    pub x: f32,
    pub width: f32,
}

/// 表の中の矩形（表の左上からの相対座標）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl GridRect {
    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }
}

/// 画面に映っている行または列の範囲。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisibleSpan {
    /// 最初に見える1始まりの番号。
    pub first: u32,
    /// 最後に見える1始まりの番号（両端を含む）。
    pub last: u32,
    /// `first` の先頭が、内容領域の端からどれだけずれているか（0以下になりうる）。
    pub start_offset: f32,
}

/// スクロール位置。100万行では f32 の精度が足りないため f64 で持つ。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollState {
    pub x: f64,
    pub y: f64,
}

/// 列幅と行高。既定と違うものだけを疎に持つ。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetSizes {
    col_widths: BTreeMap<u32, f32>,
    row_heights: BTreeMap<u32, f32>,
}

impl SheetSizes {
    pub fn col_width(&self, col: u32) -> f32 {
        self.col_widths.get(&col).copied().unwrap_or(DEFAULT_COL_WIDTH)
    }

    pub fn row_height(&self, row: u32) -> f32 {
        self.row_heights.get(&row).copied().unwrap_or(DEFAULT_ROW_HEIGHT)
    }

    pub fn set_col_width(&mut self, col: u32, width: f32) {
        if !(1..=MAX_COLUMNS).contains(&col) || !width.is_finite() {
            return;
        }
        let clamped = width.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH).round();
        if (clamped - DEFAULT_COL_WIDTH).abs() < 0.5 {
            self.col_widths.remove(&col);
        } else {
            self.col_widths.insert(col, clamped);
        }
    }

    pub fn set_row_height(&mut self, row: u32, height: f32) {
        if !(1..=MAX_ROWS).contains(&row) || !height.is_finite() {
            return;
        }
        let clamped = height.clamp(MIN_ROW_HEIGHT, MAX_ROW_HEIGHT).round();
        if (clamped - DEFAULT_ROW_HEIGHT).abs() < 0.5 {
            self.row_heights.remove(&row);
        } else {
            self.row_heights.insert(row, clamped);
        }
    }

    /// 行または列の挿入に合わせて、変更した幅・高さをずらす。
    pub fn insert(&mut self, axis: Axis, at: u32, count: u32) {
        let (map, limit) = match axis {
            Axis::Rows => (&mut self.row_heights, MAX_ROWS),
            Axis::Columns => (&mut self.col_widths, MAX_COLUMNS),
        };
        *map = std::mem::take(map)
            .into_iter()
            .filter_map(|(line, size)| {
                let next = if line < at { line } else { line.checked_add(count)? };
                (next <= limit).then_some((next, size))
            })
            .collect();
    }

    /// 行または列の削除に合わせて、変更した幅・高さを詰める。
    pub fn delete(&mut self, axis: Axis, at: u32, count: u32) {
        let map = match axis {
            Axis::Rows => &mut self.row_heights,
            Axis::Columns => &mut self.col_widths,
        };
        let end = at.saturating_add(count);
        *map = std::mem::take(map)
            .into_iter()
            .filter_map(|(line, size)| {
                if line < at {
                    Some((line, size))
                } else if line < end {
                    None
                } else {
                    Some((line - count, size))
                }
            })
            .collect();
    }

    /// `col`（1始まり）の左端の座標。変更した列だけを見るため O(変更数)。
    pub fn col_offset(&self, col: u32) -> f64 {
        let col = col.clamp(1, MAX_COLUMNS + 1);
        let base = f64::from(col - 1) * f64::from(DEFAULT_COL_WIDTH);
        let delta: f64 = self
            .col_widths
            .range(..col)
            .map(|(_, &w)| f64::from(w) - f64::from(DEFAULT_COL_WIDTH))
            .sum();
        base + delta
    }

    /// `row`（1始まり）の上端の座標。変更した行だけを見るため O(変更数)。
    pub fn row_offset(&self, row: u32) -> f64 {
        let row = row.clamp(1, MAX_ROWS + 1);
        let base = f64::from(row - 1) * f64::from(DEFAULT_ROW_HEIGHT);
        let delta: f64 = self
            .row_heights
            .range(..row)
            .map(|(_, &h)| f64::from(h) - f64::from(DEFAULT_ROW_HEIGHT))
            .sum();
        base + delta
    }

    /// 隠れた行の高さを 0 として数えた、`row` の上端の座標。O(log H + 変更行数)。
    pub fn row_offset_visible(&self, row: u32, hidden: &HiddenIndex) -> f64 {
        if hidden.is_empty() {
            return self.row_offset(row);
        }
        let row = row.clamp(1, MAX_ROWS + 1);
        let hidden_count = hidden.count_before(row);
        let hidden_custom_delta: f64 = self
            .row_heights
            .range(..row)
            .filter(|(r, _)| hidden.contains(**r))
            .map(|(_, &h)| f64::from(h) - f64::from(DEFAULT_ROW_HEIGHT))
            .sum();
        let hidden_total =
            f64::from(hidden_count) * f64::from(DEFAULT_ROW_HEIGHT) + hidden_custom_delta;
        (self.row_offset(row) - hidden_total).max(0.)
    }

    pub fn total_width(&self, max_col: u32) -> f64 {
        self.col_offset(max_col.clamp(1, MAX_COLUMNS) + 1)
    }

    pub fn total_height(&self, max_row: u32) -> f64 {
        self.row_offset(max_row.clamp(1, MAX_ROWS) + 1)
    }

    pub fn total_height_visible(&self, max_row: u32, hidden: &HiddenIndex) -> f64 {
        self.row_offset_visible(max_row.clamp(1, MAX_ROWS) + 1, hidden)
    }

    /// 座標 `x` を含む列（1始まり）。二分探索で最大14回。
    pub fn col_at_offset(&self, x: f64) -> u32 {
        if !x.is_finite() || x <= 0. {
            return 1;
        }
        let (mut lo, mut hi) = (1u32, MAX_COLUMNS);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let end = self.col_offset(mid) + f64::from(self.col_width(mid));
            if x < end {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    }

    /// 座標 `y` を含む行（1始まり）。二分探索で最大20回。
    pub fn row_at_offset(&self, y: f64) -> u32 {
        if !y.is_finite() || y <= 0. {
            return 1;
        }
        let (mut lo, mut hi) = (1u32, MAX_ROWS);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let end = self.row_offset(mid) + f64::from(self.row_height(mid));
            if y < end {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    }

    /// 隠れた行を除いた座標 `y`（1行目先頭基準）を含む、見えている行を返す。
    pub fn row_at_offset_visible(&self, y: f64, min_row: u32, hidden: &HiddenIndex) -> u32 {
        let min_row = min_row.clamp(1, MAX_ROWS);
        if hidden.is_empty() {
            return self.row_at_offset(y).max(min_row);
        }
        if !y.is_finite() || y <= 0. {
            return hidden.next_visible_at_or_after(min_row).unwrap_or(min_row);
        }
        let (mut lo, mut hi) = (min_row, MAX_ROWS);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let vis_h = if hidden.contains(mid) { 0.0 } else { f64::from(self.row_height(mid)) };
            let end = self.row_offset_visible(mid, hidden) + vis_h;
            if y < end {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        hidden
            .next_visible_at_or_after(lo)
            .or_else(|| hidden.prev_visible_at_or_before(lo))
            .unwrap_or(min_row)
    }

    /// 見える列の範囲を計算する。
    pub fn visible_cols(&self, scroll_x: f64, viewport_width: f32) -> VisibleSpan {
        let scroll_x = if scroll_x.is_finite() { scroll_x.max(0.) } else { 0. };
        let viewport_width = if viewport_width.is_finite() { viewport_width.max(0.) } else { 0. };
        let first = self.col_at_offset(scroll_x);
        let start_offset = (self.col_offset(first) - scroll_x) as f32;
        let mut last = first;
        let mut right = start_offset + self.col_width(first);
        while last < MAX_COLUMNS && right < viewport_width {
            last += 1;
            right += self.col_width(last);
        }
        VisibleSpan { first, last, start_offset }
    }

    /// 見える行の範囲を計算する（隠れた行がないとき用）。
    pub fn visible_rows(&self, scroll_y: f64, viewport_height: f32) -> VisibleSpan {
        let scroll_y = if scroll_y.is_finite() { scroll_y.max(0.) } else { 0. };
        let viewport_height =
            if viewport_height.is_finite() { viewport_height.max(0.) } else { 0. };
        let first = self.row_at_offset(scroll_y);
        let start_offset = (self.row_offset(first) - scroll_y) as f32;
        let mut last = first;
        let mut bottom = start_offset + self.row_height(first);
        while last < MAX_ROWS && bottom < viewport_height {
            last += 1;
            bottom += self.row_height(last);
        }
        VisibleSpan { first, last, start_offset }
    }

    /// 固定列の描画リストと合計幅（`content_w` に収まる範囲）。
    pub fn frozen_cols_layout(&self, frozen: Frozen, content_w: f32) -> (Vec<ColLayoutItem>, f32) {
        if frozen.columns == 0 || content_w <= 0. {
            return (Vec::new(), 0.);
        }
        let max_w = (content_w - 24.).max(0.);
        let mut items = Vec::new();
        let mut x = 0.0f32;
        for col in 1..=frozen.columns.min(MAX_COLUMNS) {
            let w = self.col_width(col);
            items.push(ColLayoutItem { col, x, width: w });
            x += w;
            if x >= max_w {
                x = max_w;
                break;
            }
        }
        (items, x)
    }

    /// 固定行（隠れた行は除く）の描画リストと合計高さ（`content_h` に収まる範囲）。
    pub fn frozen_rows_layout(
        &self,
        frozen: Frozen,
        hidden: &HiddenIndex,
        content_h: f32,
    ) -> (Vec<RowLayoutItem>, f32) {
        if frozen.rows == 0 || content_h <= 0. {
            return (Vec::new(), 0.);
        }
        let max_h = (content_h - 24.).max(0.);
        let mut items = Vec::new();
        let mut y = 0.0f32;
        for row in 1..=frozen.rows.min(MAX_ROWS) {
            if hidden.contains(row) {
                continue;
            }
            let h = self.row_height(row);
            items.push(RowLayoutItem { row, y, height: h });
            y += h;
            if y >= max_h {
                y = max_h;
                break;
            }
        }
        (items, y)
    }

    /// スクロール領域（`frozen.columns + 1` 以降）に見える列のリスト。
    pub fn scroll_cols_layout(
        &self,
        frozen: Frozen,
        scroll_x: f64,
        scroll_viewport_w: f32,
    ) -> Vec<ColLayoutItem> {
        let start_col = frozen.columns.saturating_add(1);
        if start_col > MAX_COLUMNS || scroll_viewport_w <= 0. {
            return Vec::new();
        }
        let scroll_x = if scroll_x.is_finite() { scroll_x.max(0.) } else { 0. };
        let base_x = self.col_offset(start_col);
        let first = self.col_at_offset(base_x + scroll_x).max(start_col);
        let mut x = (self.col_offset(first) - (base_x + scroll_x)) as f32;
        let mut items = Vec::new();
        let mut col = first;
        while col <= MAX_COLUMNS && x < scroll_viewport_w {
            let w = self.col_width(col);
            items.push(ColLayoutItem { col, x, width: w });
            x += w;
            col += 1;
        }
        items
    }

    /// スクロール領域（`frozen.rows + 1` 以降）に見える行のリスト（隠れた行は飛ばす）。
    pub fn scroll_rows_layout(
        &self,
        frozen: Frozen,
        scroll_y: f64,
        scroll_viewport_h: f32,
        hidden: &HiddenIndex,
    ) -> Vec<RowLayoutItem> {
        let start_row = frozen.rows.saturating_add(1);
        if start_row > MAX_ROWS || scroll_viewport_h <= 0. {
            return Vec::new();
        }
        let scroll_y = if scroll_y.is_finite() { scroll_y.max(0.) } else { 0. };
        let base_y = self.row_offset_visible(start_row, hidden);
        let first = self.row_at_offset_visible(base_y + scroll_y, start_row, hidden);
        let mut y = (self.row_offset_visible(first, hidden) - (base_y + scroll_y)) as f32;
        let mut items = Vec::new();
        let mut row = first;
        while row <= MAX_ROWS && y < scroll_viewport_h {
            if !hidden.contains(row) {
                let h = self.row_height(row);
                items.push(RowLayoutItem { row, y, height: h });
                y += h;
            }
            if row == MAX_ROWS {
                break;
            }
            row += 1;
        }
        items
    }

    /// セルの矩形（表全体の左上を原点とする。見出しのぶんを含む）。
    pub fn cell_rect(&self, pos: Pos, scroll: ScrollState) -> GridRect {
        let x = ROW_HEADER_WIDTH + (self.col_offset(pos.column) - scroll.x) as f32;
        let y = COL_HEADER_HEIGHT + (self.row_offset(pos.row) - scroll.y) as f32;
        GridRect { x, y, width: self.col_width(pos.column), height: self.row_height(pos.row) }
    }

    /// 枠の固定と隠れた行を考慮した、1セルの矩形（表全体の左上基準）。隠れた行なら `None`。
    pub fn cell_rect_view(
        &self,
        pos: Pos,
        scroll: ScrollState,
        frozen: Frozen,
        hidden: &HiddenIndex,
        content_w: f32,
        content_h: f32,
    ) -> Option<GridRect> {
        if hidden.contains(pos.row) {
            return None;
        }
        let (_, fw) = self.frozen_cols_layout(frozen, content_w);
        let (_, fh) = self.frozen_rows_layout(frozen, hidden, content_h);
        let x = if pos.column <= frozen.columns {
            ROW_HEADER_WIDTH + self.col_offset(pos.column) as f32
        } else {
            let base = self.col_offset(frozen.columns + 1);
            ROW_HEADER_WIDTH + fw + (self.col_offset(pos.column) - base - scroll.x) as f32
        };
        let y = if pos.row <= frozen.rows {
            COL_HEADER_HEIGHT + self.row_offset_visible(pos.row, hidden) as f32
        } else {
            let base = self.row_offset_visible(frozen.rows + 1, hidden);
            COL_HEADER_HEIGHT
                + fh
                + (self.row_offset_visible(pos.row, hidden) - base - scroll.y) as f32
        };
        Some(GridRect { x, y, width: self.col_width(pos.column), height: self.row_height(pos.row) })
    }

    /// 範囲の矩形（表全体の左上を原点とする）。
    pub fn area_rect(&self, area: Area, scroll: ScrollState) -> GridRect {
        let left = self.col_offset(area.first.column);
        let right = self.col_offset(area.last.column) + f64::from(self.col_width(area.last.column));
        let top = self.row_offset(area.first.row);
        let bottom = self.row_offset(area.last.row) + f64::from(self.row_height(area.last.row));
        GridRect {
            x: ROW_HEADER_WIDTH + (left - scroll.x) as f32,
            y: COL_HEADER_HEIGHT + (top - scroll.y) as f32,
            width: (right - left) as f32,
            height: (bottom - top) as f32,
        }
    }

    /// 指定のセルが画面に入るようにスクロール位置を動かす。
    pub fn ensure_visible(
        &self,
        pos: Pos,
        scroll: &mut ScrollState,
        content_width: f32,
        content_height: f32,
    ) {
        self.ensure_visible_view(
            pos,
            scroll,
            Frozen::default(),
            &HiddenIndex::empty(),
            content_width,
            content_height,
        );
    }

    /// 枠の固定と隠れた行を考慮して、指定セルが見えるようにスクロール位置を動かす。
    pub fn ensure_visible_view(
        &self,
        pos: Pos,
        scroll: &mut ScrollState,
        frozen: Frozen,
        hidden: &HiddenIndex,
        content_width: f32,
        content_height: f32,
    ) {
        let (_, fw) = self.frozen_cols_layout(frozen, content_width);
        let (_, fh) = self.frozen_rows_layout(frozen, hidden, content_height);
        let scroll_w = (content_width - fw).max(0.);
        let scroll_h = (content_height - fh).max(0.);

        if scroll_w > 0. && pos.column > frozen.columns {
            let base = self.col_offset(frozen.columns + 1);
            let left = (self.col_offset(pos.column) - base).max(0.);
            let right = left + f64::from(self.col_width(pos.column));
            if left < scroll.x {
                scroll.x = left;
            } else if right > scroll.x + f64::from(scroll_w) {
                scroll.x = (right - f64::from(scroll_w)).max(0.);
            }
        }
        if scroll_h > 0. && pos.row > frozen.rows {
            let base = self.row_offset_visible(frozen.rows + 1, hidden);
            let top = (self.row_offset_visible(pos.row, hidden) - base).max(0.);
            let bottom = top
                + if hidden.contains(pos.row) { 0. } else { f64::from(self.row_height(pos.row)) };
            if top < scroll.y {
                scroll.y = top;
            } else if bottom > scroll.y + f64::from(scroll_h) {
                scroll.y = (bottom - f64::from(scroll_h)).max(0.);
            }
        }
    }

    /// 表のローカル座標 `x`（`ROW_HEADER_WIDTH` 基準）に対応する列番号を返す（枠の固定対応）。
    pub fn col_at_local_x(
        &self,
        local_x: f32,
        scroll_x: f64,
        frozen: Frozen,
        content_w: f32,
    ) -> u32 {
        let (_, fw) = self.frozen_cols_layout(frozen, content_w);
        let lx = local_x.max(0.);
        if frozen.columns > 0 && lx < fw {
            self.col_at_offset(f64::from(lx)).min(frozen.columns)
        } else {
            let start = frozen.columns.saturating_add(1).min(MAX_COLUMNS);
            let base = self.col_offset(start);
            self.col_at_offset(base + scroll_x + f64::from((lx - fw).max(0.))).max(start)
        }
    }

    /// 表のローカル座標 `y`（`COL_HEADER_HEIGHT` 基準）に対応する可視行番号を返す（枠の固定・隠れ行対応）。
    pub fn row_at_local_y(
        &self,
        local_y: f32,
        scroll_y: f64,
        frozen: Frozen,
        hidden: &HiddenIndex,
        content_h: f32,
    ) -> u32 {
        let (_, fh) = self.frozen_rows_layout(frozen, hidden, content_h);
        let ly = local_y.max(0.);
        if frozen.rows > 0 && ly < fh {
            self.row_at_offset_visible(f64::from(ly), 1, hidden).min(frozen.rows)
        } else {
            let start = frozen.rows.saturating_add(1).min(MAX_ROWS);
            let base = self.row_offset_visible(start, hidden);
            self.row_at_offset_visible(
                base + scroll_y + f64::from((ly - fh).max(0.)),
                start,
                hidden,
            )
        }
    }
}

/// スクロールバーの可動範囲。使っている範囲と現在位置に余裕を足し、つまみが細すぎないようにする。
pub fn scroll_extent(
    sizes: &SheetSizes,
    used_rows: u32,
    used_cols: u32,
    active: Pos,
    scroll: ScrollState,
    content_width: f32,
    content_height: f32,
) -> (f64, f64) {
    scroll_extent_view(
        sizes,
        used_rows,
        used_cols,
        active,
        scroll,
        Frozen::default(),
        &HiddenIndex::empty(),
        content_width,
        content_height,
    )
}

/// 枠の固定と隠れた行を考慮したスクロールバーの可動範囲。
#[allow(clippy::too_many_arguments)]
pub fn scroll_extent_view(
    sizes: &SheetSizes,
    used_rows: u32,
    used_cols: u32,
    active: Pos,
    scroll: ScrollState,
    frozen: Frozen,
    hidden: &HiddenIndex,
    content_width: f32,
    content_height: f32,
) -> (f64, f64) {
    let (_, fw) = sizes.frozen_cols_layout(frozen, content_width);
    let (_, fh) = sizes.frozen_rows_layout(frozen, hidden, content_height);
    let scroll_w = (content_width - fw).max(0.);
    let scroll_h = (content_height - fh).max(0.);

    let visible_cols = sizes.scroll_cols_layout(frozen, scroll.x, scroll_w);
    let visible_rows = sizes.scroll_rows_layout(frozen, scroll.y, scroll_h, hidden);
    let visible_last_col = visible_cols.last().map_or(frozen.columns + 1, |c| c.col);
    let visible_last_row = visible_rows.last().map_or(frozen.rows + 1, |r| r.row);

    let max_col =
        used_cols.max(active.column).max(visible_last_col).saturating_add(16).min(MAX_COLUMNS);
    let max_row = used_rows.max(active.row).max(visible_last_row).saturating_add(64).min(MAX_ROWS);

    let base_x = sizes.col_offset(frozen.columns.saturating_add(1).min(MAX_COLUMNS));
    let base_y = sizes.row_offset_visible(frozen.rows.saturating_add(1).min(MAX_ROWS), hidden);

    let total_w = (sizes.total_width(max_col) - base_x).max(0.);
    let total_h = (sizes.total_height_visible(max_row, hidden) - base_y).max(0.);
    let max_x = (total_w - f64::from(scroll_w)).max(0.);
    let max_y = (total_h - f64::from(scroll_h)).max(0.);
    (max_x, max_y)
}

/// スクロールバーのつまみの位置と長さ（軌道上の相対座標）。
pub fn scrollbar_thumb(track_len: f32, viewport: f32, max_scroll: f64, scroll: f64) -> (f32, f32) {
    if track_len <= 0. || max_scroll <= 0. {
        return (0., track_len.max(0.));
    }
    let total = max_scroll + f64::from(viewport.max(1.));
    let ratio = (f64::from(viewport.max(1.)) / total).clamp(0., 1.);
    let thumb_len = ((f64::from(track_len) * ratio) as f32).clamp(28., track_len);
    let travel = (track_len - thumb_len).max(0.);
    let pos_ratio = (scroll / max_scroll).clamp(0., 1.) as f32;
    (travel * pos_ratio, thumb_len)
}

/// マウス位置の当たり先。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    SelectAll,
    ColResize(u32),
    RowResize(u32),
    ColHeader(u32),
    RowHeader(u32),
    FilterButton(u32),
    FillHandle,
    Cell(Pos),
    VScrollbar,
    HScrollbar,
    Outside,
}

/// 表全体の左上を原点とした座標 `(x, y)` の当たり先を判定する（枠の固定・隠れ行なし）。
pub fn hit_test(
    sizes: &SheetSizes,
    scroll: ScrollState,
    selection: Area,
    grid_width: f32,
    grid_height: f32,
    x: f32,
    y: f32,
) -> HitTarget {
    hit_test_view(
        sizes,
        scroll,
        selection,
        Frozen::default(),
        &HiddenIndex::empty(),
        None,
        grid_width,
        grid_height,
        x,
        y,
    )
}

/// 枠の固定・隠れた行・フィルターボタンを含めて当たり先を判定する。
#[allow(clippy::too_many_arguments)]
pub fn hit_test_view(
    sizes: &SheetSizes,
    scroll: ScrollState,
    selection: Area,
    frozen: Frozen,
    hidden: &HiddenIndex,
    filter_area: Option<Area>,
    grid_width: f32,
    grid_height: f32,
    x: f32,
    y: f32,
) -> HitTarget {
    if !x.is_finite() || !y.is_finite() || x < 0. || y < 0. || x > grid_width || y > grid_height {
        return HitTarget::Outside;
    }
    let content_w = (grid_width - ROW_HEADER_WIDTH - SCROLLBAR_SIZE).max(0.);
    let content_h = (grid_height - COL_HEADER_HEIGHT - SCROLLBAR_SIZE).max(0.);
    let vbar_x = ROW_HEADER_WIDTH + content_w;
    let hbar_y = COL_HEADER_HEIGHT + content_h;

    if x >= vbar_x && y >= COL_HEADER_HEIGHT && y < hbar_y {
        return HitTarget::VScrollbar;
    }
    if y >= hbar_y && x >= ROW_HEADER_WIDTH && x < vbar_x {
        return HitTarget::HScrollbar;
    }
    if x < ROW_HEADER_WIDTH && y < COL_HEADER_HEIGHT {
        return HitTarget::SelectAll;
    }

    let (fcols, fw) = sizes.frozen_cols_layout(frozen, content_w);
    let (frows, fh) = sizes.frozen_rows_layout(frozen, hidden, content_h);
    let scols = sizes.scroll_cols_layout(frozen, scroll.x, (content_w - fw).max(0.));
    let srows = sizes.scroll_rows_layout(frozen, scroll.y, (content_h - fh).max(0.), hidden);

    if y < COL_HEADER_HEIGHT && x < vbar_x {
        for item in &fcols {
            let right = ROW_HEADER_WIDTH + item.x + item.width;
            if right <= ROW_HEADER_WIDTH + fw + 0.5 && (x - right).abs() <= RESIZE_HIT_MARGIN {
                return HitTarget::ColResize(item.col);
            }
        }
        if x >= ROW_HEADER_WIDTH + fw - RESIZE_HIT_MARGIN {
            for item in &scols {
                let right = ROW_HEADER_WIDTH + fw + item.x + item.width;
                if (x - right).abs() <= RESIZE_HIT_MARGIN {
                    return HitTarget::ColResize(item.col);
                }
            }
        }
        let col = sizes.col_at_local_x(x - ROW_HEADER_WIDTH, scroll.x, frozen, content_w);
        return HitTarget::ColHeader(col);
    }

    if x < ROW_HEADER_WIDTH && y < hbar_y {
        for item in &frows {
            let bottom = COL_HEADER_HEIGHT + item.y + item.height;
            if bottom <= COL_HEADER_HEIGHT + fh + 0.5 && (y - bottom).abs() <= RESIZE_HIT_MARGIN {
                return HitTarget::RowResize(item.row);
            }
        }
        if y >= COL_HEADER_HEIGHT + fh - RESIZE_HIT_MARGIN {
            for item in &srows {
                let bottom = COL_HEADER_HEIGHT + fh + item.y + item.height;
                if (y - bottom).abs() <= RESIZE_HIT_MARGIN {
                    return HitTarget::RowResize(item.row);
                }
            }
        }
        let row = sizes.row_at_local_y(y - COL_HEADER_HEIGHT, scroll.y, frozen, hidden, content_h);
        return HitTarget::RowHeader(row);
    }

    if x >= ROW_HEADER_WIDTH && y >= COL_HEADER_HEIGHT && x < vbar_x && y < hbar_y {
        // 選択範囲の右下のフィルつまみ（右下セルが見えているとき）。
        if let Some(last_vis_row) = hidden.prev_visible_at_or_before(selection.last.row)
            && last_vis_row >= selection.first.row
            && let Some(br_rect) = sizes.cell_rect_view(
                Pos::new(last_vis_row, selection.last.column),
                scroll,
                frozen,
                hidden,
                content_w,
                content_h,
            )
        {
            let hx = br_rect.right();
            let hy = br_rect.bottom();
            let half = FILL_HANDLE_SIZE * 0.75;
            if hx >= ROW_HEADER_WIDTH
                && hx <= vbar_x
                && hy >= COL_HEADER_HEIGHT
                && hy <= hbar_y
                && (x - hx).abs() <= half
                && (y - hy).abs() <= half
            {
                return HitTarget::FillHandle;
            }
        }

        let col = sizes.col_at_local_x(x - ROW_HEADER_WIDTH, scroll.x, frozen, content_w);
        let row = sizes.row_at_local_y(y - COL_HEADER_HEIGHT, scroll.y, frozen, hidden, content_h);

        // フィルター見出し行のドロップダウンボタン。
        if let Some(farea) = filter_area
            && row == farea.first.row
            && (farea.first.column..=farea.last.column).contains(&col)
            && let Some(rect) = sizes.cell_rect_view(
                Pos::new(row, col),
                scroll,
                frozen,
                hidden,
                content_w,
                content_h,
            )
            && x >= rect.right() - FILTER_BUTTON_SIZE - 2.
            && x <= rect.right()
            && y >= rect.y
            && y <= rect.bottom()
        {
            return HitTarget::FilterButton(col);
        }

        return HitTarget::Cell(Pos::new(row, col));
    }
    HitTarget::Outside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_million_rows_and_custom_sizes() {
        let mut sizes = SheetSizes::default();
        sizes.set_row_height(2, 50.);
        sizes.set_row_height(100_000, 60.);
        sizes.set_col_width(3, 180.);

        assert_eq!(sizes.row_height(1), DEFAULT_ROW_HEIGHT);
        assert_eq!(sizes.row_height(2), 50.);
        assert_eq!(sizes.row_offset(3), f64::from(DEFAULT_ROW_HEIGHT + 50.));

        let y_100k = sizes.row_offset(100_000);
        assert_eq!(sizes.row_at_offset(y_100k + 1.), 100_000);
        assert_eq!(sizes.row_at_offset(y_100k + 59.), 100_000);
        assert_eq!(sizes.row_at_offset(y_100k + 61.), 100_001);

        let y_max = sizes.row_offset(MAX_ROWS);
        assert_eq!(sizes.row_at_offset(y_max + 10.), MAX_ROWS);
        assert_eq!(sizes.row_at_offset(y_max + 99999.), MAX_ROWS);

        let x_max = sizes.col_offset(MAX_COLUMNS);
        assert_eq!(sizes.col_at_offset(x_max + 10.), MAX_COLUMNS);
    }

    #[test]
    fn visible_span_and_ensure_visible() {
        let sizes = SheetSizes::default();
        let span = sizes.visible_rows(f64::from(DEFAULT_ROW_HEIGHT) * 100_000. + 5., 260.);
        assert_eq!(span.first, 100_001);
        assert_eq!(span.last, 100_011);
        assert!((span.start_offset - (-5.)).abs() < 0.01);

        let mut scroll = ScrollState::default();
        sizes.ensure_visible(Pos::new(50, 20), &mut scroll, 500., 260.);
        let rect = sizes.cell_rect(Pos::new(50, 20), scroll);
        assert!(rect.x >= ROW_HEADER_WIDTH);
        assert!(rect.right() <= ROW_HEADER_WIDTH + 500. + 0.5);
        assert!(rect.y >= COL_HEADER_HEIGHT);
        assert!(rect.bottom() <= COL_HEADER_HEIGHT + 260. + 0.5);
    }

    #[test]
    fn insert_and_delete_shift_custom_sizes() {
        let mut sizes = SheetSizes::default();
        sizes.set_row_height(5, 48.);
        sizes.set_col_width(4, 150.);

        sizes.insert(Axis::Rows, 3, 2);
        assert_eq!(sizes.row_height(5), DEFAULT_ROW_HEIGHT);
        assert_eq!(sizes.row_height(7), 48.);

        sizes.delete(Axis::Rows, 1, 2);
        assert_eq!(sizes.row_height(5), 48.);

        sizes.delete(Axis::Columns, 4, 1);
        assert_eq!(sizes.col_width(4), DEFAULT_COL_WIDTH);
    }

    #[test]
    fn hit_test_headers_resize_fill_handle_and_cells() {
        let sizes = SheetSizes::default();
        let scroll = ScrollState::default();
        let sel = Area::cell(Pos::new(1, 1));
        assert_eq!(hit_test(&sizes, scroll, sel, 800., 600., 10., 10.), HitTarget::SelectAll);
        assert_eq!(
            hit_test(&sizes, scroll, sel, 800., 600., ROW_HEADER_WIDTH + DEFAULT_COL_WIDTH, 10.),
            HitTarget::ColResize(1)
        );
        assert_eq!(
            hit_test(&sizes, scroll, sel, 800., 600., 10., COL_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT),
            HitTarget::RowResize(1)
        );
        assert_eq!(
            hit_test(
                &sizes,
                scroll,
                sel,
                800.,
                600.,
                ROW_HEADER_WIDTH + DEFAULT_COL_WIDTH,
                COL_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT,
            ),
            HitTarget::FillHandle
        );
        assert_eq!(
            hit_test(
                &sizes,
                scroll,
                sel,
                800.,
                600.,
                ROW_HEADER_WIDTH + 20.,
                COL_HEADER_HEIGHT + 10.,
            ),
            HitTarget::Cell(Pos::new(1, 1))
        );
    }

    #[test]
    fn frozen_panes_hidden_rows_and_filter_button_hit_test() {
        let sizes = SheetSizes::default();
        let frozen = Frozen::new(1, 1);
        let hidden = HiddenIndex::from_set(BTreeSet::from([2, 3]));
        // 10行・5列ほどスクロールした状態。
        let scroll = ScrollState {
            x: f64::from(DEFAULT_COL_WIDTH) * 3.0,
            y: f64::from(DEFAULT_ROW_HEIGHT) * 2.0,
        };
        let filter_area = Some(Area { first: Pos::new(1, 1), last: Pos::new(10, 3) });
        let sel = Area::cell(Pos::new(1, 1));

        // 固定セル (1, 1) はスクロールしても左上に固定されている。
        assert_eq!(
            hit_test_view(
                &sizes,
                scroll,
                sel,
                frozen,
                &hidden,
                filter_area,
                800.,
                600.,
                ROW_HEADER_WIDTH + 10.,
                COL_HEADER_HEIGHT + 10.,
            ),
            HitTarget::Cell(Pos::new(1, 1))
        );

        // 固定セル (1, 1) の右端にあるフィルターボタン。
        assert_eq!(
            hit_test_view(
                &sizes,
                scroll,
                sel,
                frozen,
                &hidden,
                filter_area,
                800.,
                600.,
                ROW_HEADER_WIDTH + DEFAULT_COL_WIDTH - 6.,
                COL_HEADER_HEIGHT + 10.,
            ),
            HitTarget::FilterButton(1)
        );

        // 固定行のすぐ下（スクロール領域先頭）は、2・3行目が隠れており、さらに2行分スクロールしているので6行目！
        // 固定列のすぐ右（スクロール領域先頭）は、3列分スクロールしているので5列目（2+3=5）！
        assert_eq!(
            hit_test_view(
                &sizes,
                scroll,
                sel,
                frozen,
                &hidden,
                filter_area,
                800.,
                600.,
                ROW_HEADER_WIDTH + DEFAULT_COL_WIDTH + 10.,
                COL_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT + 10.,
            ),
            HitTarget::Cell(Pos::new(6, 5))
        );
    }

    #[test]
    fn nan_and_negative_inputs_do_not_panic() {
        let mut sizes = SheetSizes::default();
        sizes.set_col_width(1, f32::NAN);
        sizes.set_row_height(1, f32::INFINITY);
        assert_eq!(sizes.col_at_offset(f64::NAN), 1);
        assert_eq!(sizes.row_at_offset(-100.), 1);
        assert_eq!(
            hit_test(
                &sizes,
                ScrollState::default(),
                Area::cell(Pos::new(1, 1)),
                800.,
                600.,
                f32::NAN,
                10.
            ),
            HitTarget::Outside
        );
    }
}
