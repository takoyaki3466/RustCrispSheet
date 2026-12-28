//! 表の寸法・見える範囲の計算・当たり判定。GPUI に依存せず、100万行でも全行を舐めない。

use std::collections::BTreeMap;

use table_editor_core::Area;
use table_editor_core::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};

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
const RESIZE_HIT_MARGIN: f32 = 4.;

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

    pub fn total_width(&self, max_col: u32) -> f64 {
        self.col_offset(max_col.clamp(1, MAX_COLUMNS) + 1)
    }

    pub fn total_height(&self, max_row: u32) -> f64 {
        self.row_offset(max_row.clamp(1, MAX_ROWS) + 1)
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

    /// 見える行の範囲を計算する。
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

    /// セルの矩形（表全体の左上を原点とする。見出しのぶんを含む）。
    pub fn cell_rect(&self, pos: Pos, scroll: ScrollState) -> GridRect {
        let x = ROW_HEADER_WIDTH + (self.col_offset(pos.column) - scroll.x) as f32;
        let y = COL_HEADER_HEIGHT + (self.row_offset(pos.row) - scroll.y) as f32;
        GridRect { x, y, width: self.col_width(pos.column), height: self.row_height(pos.row) }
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
        if content_width > 0. {
            let left = self.col_offset(pos.column);
            let right = left + f64::from(self.col_width(pos.column));
            if left < scroll.x {
                scroll.x = left;
            } else if right > scroll.x + f64::from(content_width) {
                scroll.x = (right - f64::from(content_width)).max(0.);
            }
        }
        if content_height > 0. {
            let top = self.row_offset(pos.row);
            let bottom = top + f64::from(self.row_height(pos.row));
            if top < scroll.y {
                scroll.y = top;
            } else if bottom > scroll.y + f64::from(content_height) {
                scroll.y = (bottom - f64::from(content_height)).max(0.);
            }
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
    let visible_last_col = sizes.visible_cols(scroll.x, content_width).last;
    let visible_last_row = sizes.visible_rows(scroll.y, content_height).last;
    let max_col =
        used_cols.max(active.column).max(visible_last_col).saturating_add(16).min(MAX_COLUMNS);
    let max_row = used_rows.max(active.row).max(visible_last_row).saturating_add(64).min(MAX_ROWS);
    let total_w = sizes.total_width(max_col);
    let total_h = sizes.total_height(max_row);
    let max_x = (total_w - f64::from(content_width.max(0.))).max(0.);
    let max_y = (total_h - f64::from(content_height.max(0.))).max(0.);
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
    FillHandle,
    Cell(Pos),
    VScrollbar,
    HScrollbar,
    Outside,
}

/// 表全体の左上を原点とした座標 `(x, y)` の当たり先を判定する。
pub fn hit_test(
    sizes: &SheetSizes,
    scroll: ScrollState,
    selection: Area,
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
    if y < COL_HEADER_HEIGHT && x < vbar_x {
        let span = sizes.visible_cols(scroll.x, content_w);
        let mut right = ROW_HEADER_WIDTH + span.start_offset;
        for col in span.first..=span.last {
            right += sizes.col_width(col);
            if (x - right).abs() <= RESIZE_HIT_MARGIN {
                return HitTarget::ColResize(col);
            }
        }
        let col = sizes.col_at_offset(scroll.x + f64::from(x - ROW_HEADER_WIDTH));
        return HitTarget::ColHeader(col);
    }
    if x < ROW_HEADER_WIDTH && y < hbar_y {
        let span = sizes.visible_rows(scroll.y, content_h);
        let mut bottom = COL_HEADER_HEIGHT + span.start_offset;
        for row in span.first..=span.last {
            bottom += sizes.row_height(row);
            if (y - bottom).abs() <= RESIZE_HIT_MARGIN {
                return HitTarget::RowResize(row);
            }
        }
        let row = sizes.row_at_offset(scroll.y + f64::from(y - COL_HEADER_HEIGHT));
        return HitTarget::RowHeader(row);
    }
    if x >= ROW_HEADER_WIDTH && y >= COL_HEADER_HEIGHT && x < vbar_x && y < hbar_y {
        // 選択範囲の右下のフィルつまみ。
        let sel_rect = sizes.area_rect(selection, scroll);
        let hx = sel_rect.right();
        let hy = sel_rect.bottom();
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
        let col = sizes.col_at_offset(scroll.x + f64::from(x - ROW_HEADER_WIDTH));
        let row = sizes.row_at_offset(scroll.y + f64::from(y - COL_HEADER_HEIGHT));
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
