//! グラフの描画。5種類すべてを直線と角ばった印で描き、グラデーションや影は使わない。

use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    App, Bounds, ContentMask, Div, Font, FontWeight, Hsla, PathBuilder, Pixels, Rgba, SharedString,
    TextAlign, TextRun, Window, canvas, div, fill, font, point, prelude::*, px, rgb, size,
};
use table_editor_core::chart::{
    AxisScale, BarSeriesData, CategoryTick, ChartData, ChartPayload, LegendPosition, LinePoint,
    LineSeriesData, PieData, PieSlice, ScatterSeriesData, StackMode, format_tick,
};

use crate::theme::{Theme, alpha};

const CHART_FONT: &str = "Yu Gothic UI";
const PAD: f32 = 12.0;
const TITLE_HEIGHT: f32 = 24.0;
const AXIS_TITLE_HEIGHT: f32 = 16.0;
const LEGEND_ROW_HEIGHT: f32 = 22.0;
const LEGEND_SIDE_WIDTH: f32 = 112.0;
const Y_TICK_GUTTER: f32 = 52.0;
const X_TICK_GUTTER: f32 = 24.0;
const SWATCH_SIZE: f32 = 8.0;

/// ライトとダークの両方で読め、隣り合う色が見分けられる8色。
/// 先頭5色は AppleStyle.md の規定にそろえている。
pub fn series_palette(dark: bool) -> [Rgba; 8] {
    if dark {
        [
            rgb(0x4aa3ff), // 青
            rgb(0xc77dff), // 紫
            rgb(0x3ddc68), // 緑
            rgb(0xffa733), // 橙
            rgb(0xff5c7c), // 赤
            rgb(0x2dd4bf), // 青緑
            rgb(0xd4a359), // 黄土
            rgb(0x9aa3b2), // 灰藍
        ]
    } else {
        [
            rgb(0x0a7cf0), // 青
            rgb(0xa044d4), // 紫
            rgb(0x22a848), // 緑
            rgb(0xe08200), // 橙
            rgb(0xf02c55), // 赤
            rgb(0x008a8a), // 青緑
            rgb(0x8c5e1a), // 黄土
            rgb(0x5c6470), // 灰藍
        ]
    }
}

/// 系列の番号と任意指定色（0xRRGGBB）から描画色を決める。
pub fn series_color(theme: &Theme, index: usize, custom: Option<u32>) -> Rgba {
    match custom {
        Some(hex) => rgb(hex & 0x00ff_ffff),
        None => series_palette(theme.dark)[index % 8],
    }
}

// ---- GPUI に依存しない配置と座標変換 ----

/// 描画領域（左上原点、px）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub fn left(self) -> f32 {
        self.x
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn top(self) -> f32 {
        self.y
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center(self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn is_empty(self) -> bool {
        self.width <= 1.0 || self.height <= 1.0
    }
}

/// 題・凡例・軸の題・描画領域の割り当て。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartLayout {
    pub title: Option<Rect>,
    pub legend: Option<Rect>,
    pub x_title: Option<Rect>,
    pub y_title: Option<Rect>,
    pub plot: Rect,
}

/// 全体の大きさから、各部品が重ならない配置を計算する。
#[allow(clippy::too_many_arguments)]
pub fn compute_layout(
    width: f32,
    height: f32,
    has_title: bool,
    has_x_title: bool,
    has_y_title: bool,
    legend: LegendPosition,
    is_pie: bool,
) -> ChartLayout {
    let w = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let h = if height.is_finite() { height.max(0.0) } else { 0.0 };
    let mut left = PAD;
    let mut right = (w - PAD).max(left);
    let mut top = PAD;
    let mut bottom = (h - PAD).max(top);

    let title = if has_title && bottom - top >= TITLE_HEIGHT + 24.0 {
        let rect = Rect::new(left, top, right - left, TITLE_HEIGHT);
        top += TITLE_HEIGHT + 4.0;
        Some(rect)
    } else {
        None
    };

    // 狭いときは凡例を省いて本体を守る。
    let legend_rect = match legend {
        LegendPosition::None => None,
        LegendPosition::Top if bottom - top >= LEGEND_ROW_HEIGHT + 48.0 => {
            let rect = Rect::new(left, top, right - left, LEGEND_ROW_HEIGHT);
            top += LEGEND_ROW_HEIGHT + 4.0;
            Some(rect)
        }
        LegendPosition::Bottom if bottom - top >= LEGEND_ROW_HEIGHT + 48.0 => {
            let rect = Rect::new(left, bottom - LEGEND_ROW_HEIGHT, right - left, LEGEND_ROW_HEIGHT);
            bottom -= LEGEND_ROW_HEIGHT + 4.0;
            Some(rect)
        }
        LegendPosition::Left if right - left >= LEGEND_SIDE_WIDTH + 96.0 => {
            let side = LEGEND_SIDE_WIDTH.min((right - left) * 0.34);
            let rect = Rect::new(left, top, side, bottom - top);
            left += side + 8.0;
            Some(rect)
        }
        LegendPosition::Right if right - left >= LEGEND_SIDE_WIDTH + 96.0 => {
            let side = LEGEND_SIDE_WIDTH.min((right - left) * 0.34);
            let rect = Rect::new(right - side, top, side, bottom - top);
            right -= side + 8.0;
            Some(rect)
        }
        _ => None,
    };

    let y_title = if !is_pie && has_y_title && bottom - top >= AXIS_TITLE_HEIGHT + 48.0 {
        let rect = Rect::new(left, top, right - left, AXIS_TITLE_HEIGHT);
        top += AXIS_TITLE_HEIGHT + 2.0;
        Some(rect)
    } else {
        None
    };

    let x_title = if !is_pie && has_x_title && bottom - top >= AXIS_TITLE_HEIGHT + 48.0 {
        let rect = Rect::new(left, bottom - AXIS_TITLE_HEIGHT, right - left, AXIS_TITLE_HEIGHT);
        bottom -= AXIS_TITLE_HEIGHT + 2.0;
        Some(rect)
    } else {
        None
    };

    if !is_pie {
        let y_gutter = if right - left >= Y_TICK_GUTTER + 48.0 {
            Y_TICK_GUTTER
        } else {
            ((right - left) * 0.25).min(Y_TICK_GUTTER)
        };
        let x_gutter = if bottom - top >= X_TICK_GUTTER + 32.0 {
            X_TICK_GUTTER
        } else {
            ((bottom - top) * 0.22).min(X_TICK_GUTTER)
        };
        left += y_gutter;
        bottom -= x_gutter;
        right = (right - 6.0).max(left);
        top = (top + 4.0).min(bottom);
    }

    let plot = Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0));
    ChartLayout { title, legend: legend_rect, x_title, y_title, plot }
}

/// 値域 `[domain_min, domain_max]` の値を、座標域 `[range_start, range_end]` へ線形変換する。
pub fn map_linear(
    value: f64,
    domain_min: f64,
    domain_max: f64,
    range_start: f32,
    range_end: f32,
) -> f32 {
    if !value.is_finite() || !domain_min.is_finite() || !domain_max.is_finite() {
        return (range_start + range_end) * 0.5;
    }
    let span = domain_max - domain_min;
    if !span.is_finite() || span.abs() <= f64::EPSILON * domain_max.abs().max(1.0) {
        return (range_start + range_end) * 0.5;
    }
    let t = ((value - domain_min) / span) as f32;
    range_start + (range_end - range_start) * t
}

/// 項目番号 `index`（0始まり）の中心座標を求める。
pub fn map_category_center(index: usize, count: usize, start: f32, end: f32) -> f32 {
    if count == 0 {
        return (start + end) * 0.5;
    }
    let step = (end - start) / count as f32;
    start + step * (index as f32 + 0.5)
}

/// 折れ線の横位置 `x`（0〜`category_count - 1`）を画面座標へ変換する。
pub fn map_line_x(x: f64, category_count: usize, start: f32, end: f32) -> f32 {
    if category_count <= 1 {
        return (start + end) * 0.5;
    }
    map_linear(x, 0.0, (category_count - 1) as f64, start, end)
}

/// 集合棒の1本分の `(開始位置, 太さ)` を求める。
pub fn map_clustered_bar(
    category: usize,
    category_count: usize,
    series: usize,
    series_count: usize,
    start: f32,
    end: f32,
) -> (f32, f32) {
    if category_count == 0 || series_count == 0 {
        return (start, 0.0);
    }
    let slot = (end - start) / category_count as f32;
    let group_pad = (slot * 0.14).clamp(1.0, 12.0);
    let group_span = (slot - group_pad * 2.0).max(1.0);
    let inner_gap =
        if series_count > 1 && group_span > series_count as f32 * 4.0 { 2.0 } else { 0.0 };
    let total_gaps = inner_gap * (series_count.saturating_sub(1)) as f32;
    let bar_w = ((group_span - total_gaps) / series_count as f32).max(1.0);
    let group_start = start + slot * category as f32 + group_pad;
    let bar_start = group_start + (bar_w + inner_gap) * series as f32;
    (bar_start, bar_w)
}

/// 積み上げ棒の1本分の `(開始位置, 太さ)` を求める。
pub fn map_stacked_bar(category: usize, category_count: usize, start: f32, end: f32) -> (f32, f32) {
    if category_count == 0 {
        return (start, 0.0);
    }
    let slot = (end - start) / category_count as f32;
    let pad = (slot * 0.18).clamp(1.0, 16.0);
    let bar_w = (slot - pad * 2.0).max(1.0);
    (start + slot * category as f32 + pad, bar_w)
}

/// 円グラフの各切れの `(開始角, 終了角)`（ラジアン、12時方向 `-PI/2` から時計回り）。
pub fn pie_angles(slices: &[PieSlice]) -> Vec<(f32, f32)> {
    let mut angles = Vec::with_capacity(slices.len());
    let mut current = -FRAC_PI_2;
    for slice in slices {
        let ratio = if slice.ratio.is_finite() { slice.ratio.clamp(0.0, 1.0) } else { 0.0 };
        let sweep = ratio as f32 * TAU;
        let next = current + sweep;
        angles.push((current, next));
        current = next;
    }
    angles
}

/// 狭いときに目盛りや項目文字を重ねないよう、表示する番号だけを間引く。
pub fn thin_indices(count: usize, available_span: f32, min_item_span: f32) -> Vec<usize> {
    if count == 0 || available_span <= 0.0 || min_item_span <= 0.0 {
        return Vec::new();
    }
    let max_items = ((available_span / min_item_span).floor() as usize).max(1);
    if count <= max_items {
        return (0..count).collect();
    }
    let step = count.div_ceil(max_items);
    (0..count).step_by(step).collect()
}

/// 凡例領域に重ならずに入る項目数を返す。
pub fn fit_legend_items(
    item_widths: &[f32],
    max_width: f32,
    max_height: f32,
    horizontal: bool,
) -> usize {
    if item_widths.is_empty() || max_width <= 0.0 || max_height <= 0.0 {
        return 0;
    }
    if horizontal {
        const GAP: f32 = 12.0;
        let mut used = 0.0;
        let mut fitted = 0;
        for &w in item_widths {
            let need = if fitted == 0 { w } else { GAP + w };
            if used + need > max_width {
                break;
            }
            used += need;
            fitted += 1;
        }
        fitted
    } else {
        const ROW_HEIGHT: f32 = 18.0;
        let rows = (max_height / ROW_HEIGHT).floor() as usize;
        rows.min(item_widths.len())
    }
}

/// 折れ線の `index` 番目の点が、前後とつながっていない孤立点かを判定する。
pub fn is_isolated_point(points: &[LinePoint], index: usize) -> bool {
    let Some(pt) = points.get(index) else {
        return false;
    };
    if pt.y.is_none() {
        return false;
    }
    let prev_connected = index > 0 && points[index - 1].y.is_some();
    let next_connected = index + 1 < points.len() && points[index + 1].y.is_some();
    !prev_connected && !next_connected
}

// ---- GPUI 描画 ----

/// 解決済みデータ・テーマ・大きさからグラフの GPUI 要素を返す。
pub fn chart(data: ChartData, theme: &Theme, width: f32, height: f32) -> Div {
    let w = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let h = if height.is_finite() { height.max(0.0) } else { 0.0 };
    let theme = *theme;
    let body = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            paint_chart(&data, &theme, bounds, window, cx);
        },
    )
    .size_full();

    div()
        .w(px(w))
        .h(px(h))
        .rounded(px(14.0))
        .bg(theme.card)
        .border_1()
        .border_color(theme.line)
        .overflow_hidden()
        .child(body)
}

fn paint_chart(
    data: &ChartData,
    theme: &Theme,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    if width <= 2.0 || height <= 2.0 {
        return;
    }
    let ox = bounds.origin.x.as_f32();
    let oy = bounds.origin.y.as_f32();
    let is_pie = matches!(data.payload, ChartPayload::Pie(_));

    let legend_items = collect_legend_items(&data.payload, theme);
    let active_legend = if legend_items.is_empty() || data.empty_reason.is_some() {
        LegendPosition::None
    } else {
        data.legend
    };
    let layout = compute_layout(
        width,
        height,
        data.title.is_some(),
        data.x_title.is_some() && data.empty_reason.is_none(),
        data.y_title.is_some() && data.empty_reason.is_none(),
        active_legend,
        is_pie,
    );

    if let (Some(rect), Some(title)) = (layout.title, data.title.as_deref()) {
        paint_clipped_text(
            title,
            ox + rect.x,
            oy + rect.y + 2.0,
            rect.width,
            14.0,
            FontWeight::SEMIBOLD,
            theme.text.into(),
            TextAlign::Center,
            window,
            cx,
        );
    }

    if let Some(reason) = data.empty_reason.as_deref() {
        let center_y = oy + layout.plot.y + (layout.plot.height - 16.0).max(0.0) * 0.5;
        paint_clipped_text(
            reason,
            ox + PAD,
            center_y,
            (width - PAD * 2.0).max(0.0),
            12.0,
            FontWeight::NORMAL,
            theme.sub.into(),
            TextAlign::Center,
            window,
            cx,
        );
        return;
    }

    if let (Some(rect), Some(y_title)) = (layout.y_title, data.y_title.as_deref()) {
        paint_clipped_text(
            y_title,
            ox + rect.x,
            oy + rect.y,
            rect.width,
            11.0,
            FontWeight::NORMAL,
            theme.sub.into(),
            TextAlign::Left,
            window,
            cx,
        );
    }

    if let (Some(rect), Some(x_title)) = (layout.x_title, data.x_title.as_deref()) {
        paint_clipped_text(
            x_title,
            ox + rect.x,
            oy + rect.y,
            rect.width,
            11.0,
            FontWeight::NORMAL,
            theme.sub.into(),
            TextAlign::Center,
            window,
            cx,
        );
    }

    if let Some(rect) = layout.legend {
        let horizontal = matches!(data.legend, LegendPosition::Top | LegendPosition::Bottom);
        paint_legend(&legend_items, rect, ox, oy, horizontal, theme, window, cx);
    }

    if layout.plot.is_empty() {
        return;
    }

    match &data.payload {
        ChartPayload::Column { mode, categories, series, value_scale } => {
            paint_column_chart(
                *mode,
                categories,
                series,
                value_scale,
                data.y_gridlines,
                layout.plot,
                ox,
                oy,
                theme,
                window,
                cx,
            );
        }
        ChartPayload::Bar { mode, categories, series, value_scale } => {
            paint_bar_chart(
                *mode,
                categories,
                series,
                value_scale,
                data.x_gridlines,
                layout.plot,
                ox,
                oy,
                theme,
                window,
                cx,
            );
        }
        ChartPayload::Line { category_count, categories, series, value_scale } => {
            paint_line_chart(
                *category_count,
                categories,
                series,
                value_scale,
                data.y_gridlines,
                layout.plot,
                ox,
                oy,
                theme,
                window,
                cx,
            );
        }
        ChartPayload::Pie(pie) => {
            paint_pie_chart(pie, layout.plot, ox, oy, theme, window, cx);
        }
        ChartPayload::Scatter { series, x_scale, y_scale } => {
            paint_scatter_chart(
                series,
                x_scale,
                y_scale,
                data.x_gridlines,
                data.y_gridlines,
                layout.plot,
                ox,
                oy,
                theme,
                window,
                cx,
            );
        }
    }
}

struct LegendEntry {
    label: String,
    color: Rgba,
}

fn collect_legend_items(payload: &ChartPayload, theme: &Theme) -> Vec<LegendEntry> {
    match payload {
        ChartPayload::Column { series, .. } | ChartPayload::Bar { series, .. } => series
            .iter()
            .enumerate()
            .map(|(i, s)| LegendEntry {
                label: s.name.clone(),
                color: series_color(theme, i, s.color),
            })
            .collect(),
        ChartPayload::Line { series, .. } => series
            .iter()
            .enumerate()
            .map(|(i, s)| LegendEntry {
                label: s.name.clone(),
                color: series_color(theme, i, s.color),
            })
            .collect(),
        ChartPayload::Scatter { series, .. } => series
            .iter()
            .enumerate()
            .map(|(i, s)| LegendEntry {
                label: s.name.clone(),
                color: series_color(theme, i, s.color),
            })
            .collect(),
        ChartPayload::Pie(pie) => pie
            .slices
            .iter()
            .enumerate()
            .map(|(i, slice)| LegendEntry {
                label: slice.label.clone(),
                color: series_color(theme, i, slice.color),
            })
            .collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_legend(
    items: &[LegendEntry],
    rect: Rect,
    ox: f32,
    oy: f32,
    horizontal: bool,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    if items.is_empty() || rect.is_empty() {
        return;
    }
    let font_size = 11.5;
    let label_max_chars = if horizontal { 14 } else { 12 };
    let shaped: Vec<_> = items
        .iter()
        .map(|item| {
            let text = shorten_label(&item.label, label_max_chars);
            shape_single_line(&text, font_size, FontWeight::NORMAL, theme.text.into(), window)
        })
        .collect();

    let widths: Vec<f32> =
        shaped.iter().map(|line| SWATCH_SIZE + 5.0 + line.width().as_f32()).collect();
    let more_reserve = 30.0;
    let avail_w = if horizontal && items.len() > 1 {
        (rect.width - more_reserve).max(0.0)
    } else {
        rect.width
    };
    let fitted = if horizontal {
        let all_fit = fit_legend_items(&widths, rect.width, rect.height, true);
        if all_fit == items.len() {
            all_fit
        } else {
            fit_legend_items(&widths, avail_w, rect.height, true)
        }
    } else {
        let all_fit = fit_legend_items(&widths, rect.width, rect.height, false);
        if all_fit == items.len() { all_fit } else { all_fit.saturating_sub(1) }
    };

    if horizontal {
        let mut cursor_x = ox + rect.x;
        let top_y = oy + rect.y + (rect.height - 15.0).max(0.0) * 0.5;
        for ((item, line), &item_w) in items.iter().zip(&shaped).zip(&widths).take(fitted) {
            let swatch = Bounds::new(
                point(px(cursor_x), px(top_y + 3.5)),
                size(px(SWATCH_SIZE), px(SWATCH_SIZE)),
            );
            window.paint_quad(fill(swatch, item.color));
            let _ = line.paint(
                point(px(cursor_x + SWATCH_SIZE + 5.0), px(top_y)),
                px(15.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
            cursor_x += item_w + 12.0;
        }
        let hidden = items.len().saturating_sub(fitted);
        if hidden > 0 && cursor_x + 20.0 <= ox + rect.right() {
            let note = format!("+{hidden}");
            let line =
                shape_single_line(&note, font_size, FontWeight::NORMAL, theme.sub.into(), window);
            let _ = line.paint(
                point(px(cursor_x), px(top_y)),
                px(15.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    } else {
        let mut cursor_y = oy + rect.y;
        let max_text_w = (rect.width - SWATCH_SIZE - 6.0).max(0.0);
        for (item, line) in items.iter().zip(&shaped).take(fitted) {
            let swatch = Bounds::new(
                point(px(ox + rect.x), px(cursor_y + 4.5)),
                size(px(SWATCH_SIZE), px(SWATCH_SIZE)),
            );
            window.paint_quad(fill(swatch, item.color));
            let clip = Bounds::new(
                point(px(ox + rect.x + SWATCH_SIZE + 5.0), px(cursor_y)),
                size(px(max_text_w), px(18.0)),
            );
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                let _ = line.paint(
                    point(px(ox + rect.x + SWATCH_SIZE + 5.0), px(cursor_y + 1.0)),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
            cursor_y += 18.0;
        }
        let hidden = items.len().saturating_sub(fitted);
        if hidden > 0 && cursor_y + 16.0 <= oy + rect.bottom() {
            let note = format!("ほか {hidden} 件");
            let line = shape_single_line(&note, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
            let _ = line.paint(
                point(px(ox + rect.x), px(cursor_y + 1.0)),
                px(16.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_column_chart(
    mode: StackMode,
    categories: &[String],
    series: &[BarSeriesData],
    value_scale: &AxisScale,
    gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let percent = mode == StackMode::Percent;
    paint_y_value_axis(value_scale, percent, gridlines, plot, ox, oy, theme, window, cx);
    paint_x_category_axis(categories, plot, ox, oy, theme, window, cx);

    let plot_bounds = rect_to_bounds(plot, ox, oy);
    let cat_count = categories.len();
    let series_count = series.len();
    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        paint_horizontal_zero_line(value_scale, plot, ox, oy, theme, window);
        for (s_idx, s) in series.iter().enumerate() {
            let color = series_color(theme, s_idx, s.color);
            for (c_idx, seg) in s.segments.iter().enumerate().take(cat_count) {
                let Some(seg) = *seg else {
                    continue;
                };
                let (bx, bw) = match mode {
                    StackMode::Clustered => map_clustered_bar(
                        c_idx,
                        cat_count,
                        s_idx,
                        series_count,
                        plot.left(),
                        plot.right(),
                    ),
                    StackMode::Stacked | StackMode::Percent => {
                        map_stacked_bar(c_idx, cat_count, plot.left(), plot.right())
                    }
                };
                let y0 = map_linear(
                    seg.start,
                    value_scale.min,
                    value_scale.max,
                    plot.bottom(),
                    plot.top(),
                );
                let y1 = map_linear(
                    seg.end,
                    value_scale.min,
                    value_scale.max,
                    plot.bottom(),
                    plot.top(),
                );
                let top = y0.min(y1);
                let mut bh = (y1 - y0).abs();
                if (seg.end - seg.start).abs() > 0.0 && bh < 1.0 {
                    bh = 1.0;
                }
                if bh > 0.0 && bw > 0.0 {
                    let quad = Bounds::new(point(px(ox + bx), px(oy + top)), size(px(bw), px(bh)));
                    window.paint_quad(fill(quad, color));
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_bar_chart(
    mode: StackMode,
    categories: &[String],
    series: &[BarSeriesData],
    value_scale: &AxisScale,
    gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let percent = mode == StackMode::Percent;
    paint_x_value_axis(value_scale, percent, gridlines, plot, ox, oy, theme, window, cx);
    paint_y_category_axis(categories, plot, ox, oy, theme, window, cx);

    let plot_bounds = rect_to_bounds(plot, ox, oy);
    let cat_count = categories.len();
    let series_count = series.len();
    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        paint_vertical_zero_line(value_scale, plot, ox, oy, theme, window);
        for (s_idx, s) in series.iter().enumerate() {
            let color = series_color(theme, s_idx, s.color);
            for (c_idx, seg) in s.segments.iter().enumerate().take(cat_count) {
                let Some(seg) = *seg else {
                    continue;
                };
                let (by, bh) = match mode {
                    StackMode::Clustered => map_clustered_bar(
                        c_idx,
                        cat_count,
                        s_idx,
                        series_count,
                        plot.top(),
                        plot.bottom(),
                    ),
                    StackMode::Stacked | StackMode::Percent => {
                        map_stacked_bar(c_idx, cat_count, plot.top(), plot.bottom())
                    }
                };
                let x0 = map_linear(
                    seg.start,
                    value_scale.min,
                    value_scale.max,
                    plot.left(),
                    plot.right(),
                );
                let x1 = map_linear(
                    seg.end,
                    value_scale.min,
                    value_scale.max,
                    plot.left(),
                    plot.right(),
                );
                let left = x0.min(x1);
                let mut bw = (x1 - x0).abs();
                if (seg.end - seg.start).abs() > 0.0 && bw < 1.0 {
                    bw = 1.0;
                }
                if bw > 0.0 && bh > 0.0 {
                    let quad = Bounds::new(point(px(ox + left), px(oy + by)), size(px(bw), px(bh)));
                    window.paint_quad(fill(quad, color));
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_line_chart(
    category_count: usize,
    categories: &[CategoryTick],
    series: &[LineSeriesData],
    value_scale: &AxisScale,
    gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    paint_y_value_axis(value_scale, false, gridlines, plot, ox, oy, theme, window, cx);
    paint_x_category_ticks(categories, category_count, plot, ox, oy, theme, window, cx);

    let plot_bounds = rect_to_bounds(plot, ox, oy);
    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        paint_horizontal_zero_line(value_scale, plot, ox, oy, theme, window);
        for (s_idx, s) in series.iter().enumerate() {
            let color = series_color(theme, s_idx, s.color);
            let finite_count = s.points.iter().filter(|p| p.y.is_some()).count();
            let mark_all = finite_count <= 60;

            let mut stroke = PathBuilder::stroke(px(2.0));
            let mut in_run = false;
            let mut has_segment = false;
            for pt in &s.points {
                if let Some(y_val) = pt.y {
                    let sx = ox + map_line_x(pt.x, category_count, plot.left(), plot.right());
                    let sy = oy
                        + map_linear(
                            y_val,
                            value_scale.min,
                            value_scale.max,
                            plot.bottom(),
                            plot.top(),
                        );
                    let pos = point(px(sx), px(sy));
                    if !in_run {
                        stroke.move_to(pos);
                        in_run = true;
                    } else {
                        stroke.line_to(pos);
                        has_segment = true;
                    }
                } else {
                    in_run = false;
                }
            }
            if has_segment && let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }

            // 孤立した点は必ず角ばった印で描く。点数が少ないときは全点にも印を付ける。
            for (idx, pt) in s.points.iter().enumerate() {
                let Some(y_val) = pt.y else {
                    continue;
                };
                let isolated = is_isolated_point(&s.points, idx);
                if !mark_all && !isolated {
                    continue;
                }
                let sx = ox + map_line_x(pt.x, category_count, plot.left(), plot.right());
                let sy = oy
                    + map_linear(
                        y_val,
                        value_scale.min,
                        value_scale.max,
                        plot.bottom(),
                        plot.top(),
                    );
                let side = if isolated { 6.0 } else { 5.0 };
                let mark = Bounds::new(
                    point(px(sx - side * 0.5), px(sy - side * 0.5)),
                    size(px(side), px(side)),
                );
                window.paint_quad(fill(mark, color));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_scatter_chart(
    series: &[ScatterSeriesData],
    x_scale: &AxisScale,
    y_scale: &AxisScale,
    x_gridlines: bool,
    y_gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    paint_y_value_axis(y_scale, false, y_gridlines, plot, ox, oy, theme, window, cx);
    paint_x_value_axis(x_scale, false, x_gridlines, plot, ox, oy, theme, window, cx);

    let plot_bounds = rect_to_bounds(plot, ox, oy);
    let total_points: usize = series.iter().map(|s| s.points.len()).sum();
    let side = if total_points > 300 { 4.0 } else { 6.0 };

    window.with_content_mask(Some(ContentMask { bounds: plot_bounds }), |window| {
        paint_horizontal_zero_line(y_scale, plot, ox, oy, theme, window);
        paint_vertical_zero_line(x_scale, plot, ox, oy, theme, window);
        for (s_idx, s) in series.iter().enumerate() {
            let color = series_color(theme, s_idx, s.color);
            for &(xv, yv) in &s.points {
                let sx = ox + map_linear(xv, x_scale.min, x_scale.max, plot.left(), plot.right());
                let sy = oy + map_linear(yv, y_scale.min, y_scale.max, plot.bottom(), plot.top());
                let mark = Bounds::new(
                    point(px(sx - side * 0.5), px(sy - side * 0.5)),
                    size(px(side), px(side)),
                );
                window.paint_quad(fill(mark, color));
            }
        }
    });
}

fn paint_pie_chart(
    pie: &PieData,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let notice_h = if pie.notice.is_some() && plot.height > 72.0 { 16.0 } else { 0.0 };
    let pie_rect = Rect::new(plot.x, plot.y, plot.width, (plot.height - notice_h).max(0.0));
    let (cx_local, cy_local) = pie_rect.center();
    let radius = (pie_rect.width.min(pie_rect.height) * 0.5 - 4.0).max(0.0);
    if radius <= 2.0 {
        return;
    }

    let center_x = ox + cx_local;
    let center_y = oy + cy_local;
    let angles = pie_angles(&pie.slices);
    for (idx, (slice, (start, end))) in pie.slices.iter().zip(angles).enumerate() {
        let sweep = end - start;
        if sweep <= 1e-4 {
            continue;
        }
        let color = series_color(theme, idx, slice.color);
        if let Some(path) = build_pie_wedge(center_x, center_y, radius, start, end) {
            window.paint_path(path, color);
        }
    }

    if let Some(note) = pie.notice.as_deref()
        && notice_h > 0.0
    {
        paint_clipped_text(
            note,
            ox + plot.x,
            oy + plot.bottom() - notice_h,
            plot.width,
            11.0,
            FontWeight::NORMAL,
            theme.sub.into(),
            TextAlign::Center,
            window,
            cx,
        );
    }
}

/// 90度以下の円弧に分割して扇形を組む（100% 単一項目でも欠けない）。
fn build_pie_wedge(cx: f32, cy: f32, radius: f32, start: f32, end: f32) -> Option<gpui::Path> {
    let mut builder = PathBuilder::fill();
    let edge = |angle: f32| point(px(cx + radius * angle.cos()), px(cy + radius * angle.sin()));
    let sweep = (end - start).min(TAU);
    if sweep >= TAU - 1e-3 {
        // 完全な円は2つの半円弧で描く。
        let top = edge(-FRAC_PI_2);
        let bottom = edge(FRAC_PI_2);
        builder.move_to(top);
        builder.arc_to(point(px(radius), px(radius)), px(0.0), false, true, bottom);
        builder.arc_to(point(px(radius), px(radius)), px(0.0), false, true, top);
        builder.close();
        return builder.build().ok();
    }

    builder.move_to(point(px(cx), px(cy)));
    builder.line_to(edge(start));
    let steps = (sweep / FRAC_PI_2).ceil().max(1.0) as usize;
    let step_angle = sweep / steps as f32;
    for i in 1..=steps {
        let next = if i == steps { end } else { start + step_angle * i as f32 };
        builder.arc_to(point(px(radius), px(radius)), px(0.0), false, true, edge(next));
    }
    builder.close();
    builder.build().ok()
}

// ---- 軸・目盛り線・目盛り文字 ----

#[allow(clippy::too_many_arguments)]
fn paint_y_value_axis(
    scale: &AxisScale,
    percent: bool,
    gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let axis_color = alpha(theme.sub, 0.35);
    let y_axis = Bounds::new(
        point(px(ox + plot.left()), px(oy + plot.top())),
        size(px(1.0), px(plot.height)),
    );
    window.paint_quad(fill(y_axis, axis_color));

    let shown = thin_indices(scale.ticks.len(), plot.height, 20.0);
    let mut last_y: Option<f32> = None;
    for idx in shown {
        let value = scale.ticks[idx];
        let y = map_linear(value, scale.min, scale.max, plot.bottom(), plot.top());
        if y < plot.top() - 1.0 || y > plot.bottom() + 1.0 {
            continue;
        }
        if gridlines {
            let line =
                Bounds::new(point(px(ox + plot.left()), px(oy + y)), size(px(plot.width), px(1.0)));
            window.paint_quad(fill(line, theme.line));
        }
        let tick =
            Bounds::new(point(px(ox + plot.left() - 4.0), px(oy + y)), size(px(4.0), px(1.0)));
        window.paint_quad(fill(tick, axis_color));

        if last_y.is_some_and(|prev| (y - prev).abs() < 16.0) {
            continue;
        }
        last_y = Some(y);
        let text = format_tick(value, percent);
        let line = shape_single_line(&text, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
        let label_w = line.width().as_f32();
        let avail = (plot.left() - PAD - 6.0).max(0.0);
        let draw_x = ox + (plot.left() - 6.0 - label_w.min(avail)).max(PAD);
        let clip = Bounds::new(point(px(ox + PAD), px(oy + y - 8.0)), size(px(avail), px(16.0)));
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let _ = line.paint(
                point(px(draw_x), px(oy + y - 7.0)),
                px(14.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_x_value_axis(
    scale: &AxisScale,
    percent: bool,
    gridlines: bool,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let axis_color = alpha(theme.sub, 0.35);
    let x_axis = Bounds::new(
        point(px(ox + plot.left()), px(oy + plot.bottom())),
        size(px(plot.width), px(1.0)),
    );
    window.paint_quad(fill(x_axis, axis_color));

    let shown = thin_indices(scale.ticks.len(), plot.width, 48.0);
    let mut last_right = f32::NEG_INFINITY;
    for idx in shown {
        let value = scale.ticks[idx];
        let x = map_linear(value, scale.min, scale.max, plot.left(), plot.right());
        if x < plot.left() - 1.0 || x > plot.right() + 1.0 {
            continue;
        }
        if gridlines {
            let line =
                Bounds::new(point(px(ox + x), px(oy + plot.top())), size(px(1.0), px(plot.height)));
            window.paint_quad(fill(line, theme.line));
        }
        let tick = Bounds::new(point(px(ox + x), px(oy + plot.bottom())), size(px(1.0), px(4.0)));
        window.paint_quad(fill(tick, axis_color));

        let text = format_tick(value, percent);
        let line = shape_single_line(&text, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
        let w = line.width().as_f32();
        let draw_x = (x - w * 0.5).clamp(plot.left(), (plot.right() - w).max(plot.left()));
        if draw_x < last_right + 6.0 {
            continue;
        }
        last_right = draw_x + w;
        let _ = line.paint(
            point(px(ox + draw_x), px(oy + plot.bottom() + 6.0)),
            px(14.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_x_category_axis(
    categories: &[String],
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let axis_color = alpha(theme.sub, 0.35);
    let x_axis = Bounds::new(
        point(px(ox + plot.left()), px(oy + plot.bottom())),
        size(px(plot.width), px(1.0)),
    );
    window.paint_quad(fill(x_axis, axis_color));

    let shown = thin_indices(categories.len(), plot.width, 44.0);
    let mut last_right = f32::NEG_INFINITY;
    for idx in shown {
        let x = map_category_center(idx, categories.len(), plot.left(), plot.right());
        let tick = Bounds::new(point(px(ox + x), px(oy + plot.bottom())), size(px(1.0), px(4.0)));
        window.paint_quad(fill(tick, axis_color));

        let text = shorten_label(&categories[idx], 10);
        if text.is_empty() {
            continue;
        }
        let line = shape_single_line(&text, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
        let w = line.width().as_f32();
        let draw_x = (x - w * 0.5).clamp(plot.left(), (plot.right() - w).max(plot.left()));
        if draw_x < last_right + 6.0 {
            continue;
        }
        last_right = draw_x + w;
        let _ = line.paint(
            point(px(ox + draw_x), px(oy + plot.bottom() + 6.0)),
            px(14.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_x_category_ticks(
    categories: &[CategoryTick],
    category_count: usize,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let axis_color = alpha(theme.sub, 0.35);
    let x_axis = Bounds::new(
        point(px(ox + plot.left()), px(oy + plot.bottom())),
        size(px(plot.width), px(1.0)),
    );
    window.paint_quad(fill(x_axis, axis_color));

    let shown = thin_indices(categories.len(), plot.width, 48.0);
    let mut last_right = f32::NEG_INFINITY;
    for idx in shown {
        let item = &categories[idx];
        let x = map_line_x(item.position, category_count, plot.left(), plot.right());
        let tick = Bounds::new(point(px(ox + x), px(oy + plot.bottom())), size(px(1.0), px(4.0)));
        window.paint_quad(fill(tick, axis_color));

        let text = shorten_label(&item.label, 10);
        if text.is_empty() {
            continue;
        }
        let line = shape_single_line(&text, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
        let w = line.width().as_f32();
        let draw_x = (x - w * 0.5).clamp(plot.left(), (plot.right() - w).max(plot.left()));
        if draw_x < last_right + 6.0 {
            continue;
        }
        last_right = draw_x + w;
        let _ = line.paint(
            point(px(ox + draw_x), px(oy + plot.bottom() + 6.0)),
            px(14.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_y_category_axis(
    categories: &[String],
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let axis_color = alpha(theme.sub, 0.35);
    let y_axis = Bounds::new(
        point(px(ox + plot.left()), px(oy + plot.top())),
        size(px(1.0), px(plot.height)),
    );
    window.paint_quad(fill(y_axis, axis_color));

    let shown = thin_indices(categories.len(), plot.height, 18.0);
    let mut last_y: Option<f32> = None;
    let avail = (plot.left() - PAD - 6.0).max(0.0);
    for idx in shown {
        let y = map_category_center(idx, categories.len(), plot.top(), plot.bottom());
        let tick =
            Bounds::new(point(px(ox + plot.left() - 4.0), px(oy + y)), size(px(4.0), px(1.0)));
        window.paint_quad(fill(tick, axis_color));

        if last_y.is_some_and(|prev| (y - prev).abs() < 16.0) {
            continue;
        }
        last_y = Some(y);
        let text = shorten_label(&categories[idx], 8);
        if text.is_empty() {
            continue;
        }
        let line = shape_single_line(&text, 11.0, FontWeight::NORMAL, theme.sub.into(), window);
        let w = line.width().as_f32();
        let draw_x = ox + (plot.left() - 6.0 - w.min(avail)).max(PAD);
        let clip = Bounds::new(point(px(ox + PAD), px(oy + y - 8.0)), size(px(avail), px(16.0)));
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let _ = line.paint(
                point(px(draw_x), px(oy + y - 7.0)),
                px(14.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

fn paint_horizontal_zero_line(
    scale: &AxisScale,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
) {
    if scale.min < 0.0 && scale.max > 0.0 {
        let y = map_linear(0.0, scale.min, scale.max, plot.bottom(), plot.top());
        let line =
            Bounds::new(point(px(ox + plot.left()), px(oy + y)), size(px(plot.width), px(1.0)));
        window.paint_quad(fill(line, alpha(theme.sub, 0.35)));
    }
}

fn paint_vertical_zero_line(
    scale: &AxisScale,
    plot: Rect,
    ox: f32,
    oy: f32,
    theme: &Theme,
    window: &mut Window,
) {
    if scale.min < 0.0 && scale.max > 0.0 {
        let x = map_linear(0.0, scale.min, scale.max, plot.left(), plot.right());
        let line =
            Bounds::new(point(px(ox + x), px(oy + plot.top())), size(px(1.0), px(plot.height)));
        window.paint_quad(fill(line, alpha(theme.sub, 0.35)));
    }
}

fn rect_to_bounds(rect: Rect, ox: f32, oy: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(ox + rect.x), px(oy + rect.y)), size(px(rect.width), px(rect.height)))
}

fn shape_single_line(
    text: &str,
    font_size: f32,
    weight: FontWeight,
    color: Hsla,
    window: &Window,
) -> gpui::ShapedLine {
    // GPUI の shape_line は改行があると panic するため、必ず1行に整える。
    let single = sanitize_single_line(text);
    let run = TextRun {
        len: single.len(),
        font: Font { weight, ..font(CHART_FONT) },
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(SharedString::from(single), px(font_size), &[run], None)
}

#[allow(clippy::too_many_arguments)]
fn paint_clipped_text(
    text: &str,
    x: f32,
    y: f32,
    max_width: f32,
    font_size: f32,
    weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    window: &mut Window,
    cx: &mut App,
) {
    if max_width <= 2.0 {
        return;
    }
    let line = shape_single_line(text, font_size, weight, color, window);
    let line_w = line.width().as_f32();
    let draw_x = match align {
        TextAlign::Left => x,
        TextAlign::Center => x + ((max_width - line_w) * 0.5).max(0.0),
        TextAlign::Right => x + (max_width - line_w).max(0.0),
    };
    let height = font_size + 6.0;
    let clip = Bounds::new(point(px(x), px(y)), size(px(max_width), px(height)));
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        let _ = line.paint(point(px(draw_x), px(y)), px(height), TextAlign::Left, None, window, cx);
    });
}

fn sanitize_single_line(text: &str) -> String {
    text.chars().map(|c| if matches!(c, '\r' | '\n') { ' ' } else { c }).collect()
}

fn shorten_label(text: &str, max_chars: usize) -> String {
    let single = sanitize_single_line(text);
    let trimmed = single.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ThemeMode;
    use gpui::WindowAppearance;

    fn luminance(color: Rgba) -> f32 {
        let linear = |c: f32| {
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn color_distance(a: Rgba, b: Rgba) -> f32 {
        // 知覚に近い重み付き RGB 距離。
        let dr = a.r - b.r;
        let dg = a.g - b.g;
        let db = a.b - b.b;
        (2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db).sqrt()
    }

    #[test]
    fn palette_is_readable_and_adjacent_colors_are_distinct() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = Theme::new(mode, WindowAppearance::Light);
            let colors = series_palette(theme.dark);
            for (i, &c) in colors.iter().enumerate() {
                // AppleStyle 規定の橙（0xe08200）は白地で 2.85 程度のため、2.8 以上を保証。
                let ratio = contrast(c, theme.card);
                assert!(ratio >= 2.8, "{mode:?} color[{i}] contrast={ratio:.2}");
                let next = colors[(i + 1) % colors.len()];
                let dist = color_distance(c, next);
                assert!(dist >= 0.35, "{mode:?} color[{i}] vs next dist={dist:.3}");
            }
        }
    }

    #[test]
    fn map_linear_handles_normal_inverted_and_degenerate_domains() {
        // 通常（左→右）
        assert!((map_linear(50.0, 0.0, 100.0, 10.0, 210.0) - 110.0).abs() < 1e-4);
        // 画面 Y 軸（下→上）
        assert!((map_linear(0.0, 0.0, 100.0, 200.0, 20.0) - 200.0).abs() < 1e-4);
        assert!((map_linear(100.0, 0.0, 100.0, 200.0, 20.0) - 20.0).abs() < 1e-4);
        // 幅 0・NaN でも有限値（中央）を返す。
        assert!((map_linear(5.0, 5.0, 5.0, 10.0, 50.0) - 30.0).abs() < 1e-4);
        assert!((map_linear(f64::NAN, 0.0, 10.0, 10.0, 50.0) - 30.0).abs() < 1e-4);
    }

    #[test]
    fn category_and_bar_mappings_stay_within_bounds() {
        assert!((map_category_center(0, 4, 0.0, 400.0) - 50.0).abs() < 1e-4);
        assert!((map_category_center(3, 4, 0.0, 400.0) - 350.0).abs() < 1e-4);

        // 点1つの折れ線は中央に置く。
        assert!((map_line_x(0.0, 1, 20.0, 220.0) - 120.0).abs() < 1e-4);
        assert!((map_line_x(0.0, 5, 20.0, 220.0) - 20.0).abs() < 1e-4);
        assert!((map_line_x(4.0, 5, 20.0, 220.0) - 220.0).abs() < 1e-4);

        let (x0, w0) = map_clustered_bar(0, 3, 0, 2, 0.0, 300.0);
        let (x1, w1) = map_clustered_bar(0, 3, 1, 2, 0.0, 300.0);
        assert!(w0 > 0.0 && w1 > 0.0);
        assert!(x0 >= 0.0 && x0 + w0 <= x1 && x1 + w1 <= 100.0);

        let (sx, sw) = map_stacked_bar(1, 3, 0.0, 300.0);
        assert!(sx >= 100.0 && sx + sw <= 200.0 && sw > 0.0);
    }

    #[test]
    fn pie_angles_start_at_top_and_sum_to_full_circle() {
        let slices = vec![
            PieSlice { index: 0, label: "A".into(), value: 25.0, ratio: 0.25, color: None },
            PieSlice { index: 1, label: "B".into(), value: 75.0, ratio: 0.75, color: None },
        ];
        let angles = pie_angles(&slices);
        assert_eq!(angles.len(), 2);
        assert!((angles[0].0 - (-FRAC_PI_2)).abs() < 1e-5);
        assert!((angles[0].1 - 0.0).abs() < 1e-5);
        assert!((angles[1].1 - (3.0 * FRAC_PI_2)).abs() < 1e-5);
        assert!(((angles[1].1 - angles[0].0) - TAU).abs() < 1e-4);
    }

    #[test]
    fn thinning_and_layout_prevent_overlap_when_narrow() {
        let shown = thin_indices(12, 180.0, 50.0);
        assert!(shown.len() <= 3 && shown[0] == 0);
        assert_eq!(thin_indices(4, 300.0, 50.0), vec![0, 1, 2, 3]);

        // 横凡例：幅 100 には [40, 40, 40] のうち2個まで（40 + 12 + 40 = 92 <= 100）。
        assert_eq!(fit_legend_items(&[40.0, 40.0, 40.0], 100.0, 22.0, true), 2);
        // 縦凡例：高さ 40 には 2行まで。
        assert_eq!(fit_legend_items(&[40.0, 40.0, 40.0], 100.0, 40.0, false), 2);

        // 極端に狭いサイズでも負の幅・高さにならない。
        let tiny = compute_layout(60.0, 40.0, true, true, true, LegendPosition::Right, false);
        assert!(tiny.plot.width >= 0.0 && tiny.plot.height >= 0.0);
        assert!(tiny.legend.is_none());

        // 通常サイズでは題・凡例・プロットが重ならない。
        let normal = compute_layout(480.0, 300.0, true, true, true, LegendPosition::Bottom, false);
        let title = normal.title.unwrap();
        let legend = normal.legend.unwrap();
        assert!(title.bottom() <= normal.plot.top());
        assert!(normal.plot.bottom() <= legend.top());
    }

    #[test]
    fn isolated_point_detection_catches_single_and_surrounded_gaps() {
        let points = vec![
            LinePoint { x: 0.0, y: Some(1.0) },
            LinePoint { x: 1.0, y: None },
            LinePoint { x: 2.0, y: Some(2.0) },
            LinePoint { x: 3.0, y: Some(3.0) },
            LinePoint { x: 4.0, y: None },
            LinePoint { x: 5.0, y: Some(4.0) },
        ];
        assert!(is_isolated_point(&points, 0));
        assert!(!is_isolated_point(&points, 1));
        assert!(!is_isolated_point(&points, 2));
        assert!(!is_isolated_point(&points, 3));
        assert!(!is_isolated_point(&points, 4));
        assert!(is_isolated_point(&points, 5));
    }

    #[test]
    fn pie_wedge_path_builds_for_full_circle_and_small_slice() {
        assert!(build_pie_wedge(100.0, 100.0, 50.0, -FRAC_PI_2, -FRAC_PI_2 + TAU).is_some());
        assert!(build_pie_wedge(100.0, 100.0, 50.0, -FRAC_PI_2, -FRAC_PI_2 + FRAC_PI_2).is_some());
    }
}
