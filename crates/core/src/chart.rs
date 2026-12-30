//! グラフの内容と、目盛りなどの計算。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Used};
use crate::layout::Area;
use crate::value::{Content, Value};

/// 既定の描画点数の上限。これを超えるときは間引く。
const DEFAULT_MAX_POINTS: usize = 2_000;
/// 1範囲あたり、直接セルを読む上限。これより広い範囲は使用済み行だけを走査する。
const DIRECT_SCAN_LIMIT: u64 = 4_096;
/// 巨大な範囲の末尾の空きを詰めるしきい値。
const LARGE_RANGE_LIMIT: usize = 65_536;

/// 棒グラフの並べ方。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StackMode {
    #[default]
    Clustered,
    Stacked,
    Percent,
}

/// グラフの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    /// 縦棒。
    Column(StackMode),
    /// 横棒。
    Bar(StackMode),
    /// 折れ線。
    Line,
    /// 円。
    Pie,
    /// 散布図。
    Scatter,
}

/// 凡例の場所。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegendPosition {
    None,
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

/// 系列の名前。文字か、セルへの参照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeriesName {
    Text(String),
    Cell(usize, Pos),
}

/// 1つのデータ系列。範囲は `(シート番号, Area)`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Series {
    pub name: Option<SeriesName>,
    pub categories: Option<(usize, Area)>,
    pub values: Option<(usize, Area)>,
    /// 散布図の X 値。
    pub x_values: Option<(usize, Area)>,
    /// 指定色（0xRRGGBB）。`None` ならテーマ既定の色を使う。
    pub color: Option<u32>,
}

/// 軸の設定。最小・最大が `None` なら自動。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AxisSpec {
    pub title: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub gridlines: bool,
}

/// シート上の位置と大きさ。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// 左上のセル。
    pub anchor: Pos,
    /// セル内での横・縦のずれ（px）。
    pub offset_x: f32,
    pub offset_y: f32,
    /// 幅と高さ（px）。
    pub width: f32,
    pub height: f32,
}

impl Default for Placement {
    fn default() -> Self {
        Self { anchor: Pos::new(1, 1), offset_x: 0.0, offset_y: 0.0, width: 480.0, height: 300.0 }
    }
}

/// グラフの定義。
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    /// グラフを置くシートの番号。
    pub sheet: usize,
    pub kind: ChartKind,
    pub title: Option<String>,
    pub series: Vec<Series>,
    pub x_axis: AxisSpec,
    pub y_axis: AxisSpec,
    pub legend: LegendPosition,
    pub placement: Placement,
}

/// 軸の目盛り。間隔は 1・2・5 × 10^n にそろえる。
#[derive(Clone, Debug, PartialEq)]
pub struct AxisScale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub ticks: Vec<f64>,
}

/// 棒の1本分の区間（始点と終点）。積み上げ計算済み。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarSegment {
    pub start: f64,
    pub end: f64,
}

/// 棒グラフの1系列。
#[derive(Clone, Debug, PartialEq)]
pub struct BarSeriesData {
    pub name: String,
    pub color: Option<u32>,
    /// 項目ごとの区間。抜けは `None`。
    pub segments: Vec<Option<BarSegment>>,
}

/// 折れ線の1点。`x` は項目位置（0始まり）、`y` が `None` なら線が途切れる。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinePoint {
    pub x: f64,
    pub y: Option<f64>,
}

/// 折れ線の1系列。
#[derive(Clone, Debug, PartialEq)]
pub struct LineSeriesData {
    pub name: String,
    pub color: Option<u32>,
    pub points: Vec<LinePoint>,
}

/// 散布図の1系列。
#[derive(Clone, Debug, PartialEq)]
pub struct ScatterSeriesData {
    pub name: String,
    pub color: Option<u32>,
    pub points: Vec<(f64, f64)>,
}

/// 円グラフの1切れ。
#[derive(Clone, Debug, PartialEq)]
pub struct PieSlice {
    pub index: usize,
    pub label: String,
    pub value: f64,
    /// 合計に対する割合（0.0〜1.0）。
    pub ratio: f64,
    pub color: Option<u32>,
}

/// 円グラフの計算結果。負の値は割合として表せないため除外し、理由を返す。
#[derive(Clone, Debug, PartialEq)]
pub struct PieData {
    pub slices: Vec<PieSlice>,
    pub total: f64,
    pub excluded_negative: usize,
    /// 負の値の除外など、補足として示す理由。
    pub notice: Option<String>,
    /// 描けない理由（合計0・負の値のみ・数値なし）。
    pub empty_reason: Option<String>,
}

/// 項目軸の文字と、元の位置（0始まり）。
#[derive(Clone, Debug, PartialEq)]
pub struct CategoryTick {
    pub position: f64,
    pub label: String,
}

/// グラフの種類ごとの、解決済みデータ。
#[derive(Clone, Debug, PartialEq)]
pub enum ChartPayload {
    Column {
        mode: StackMode,
        categories: Vec<String>,
        series: Vec<BarSeriesData>,
        value_scale: AxisScale,
    },
    Bar {
        mode: StackMode,
        categories: Vec<String>,
        series: Vec<BarSeriesData>,
        value_scale: AxisScale,
    },
    Line {
        /// 間引き前の元の項目数。
        category_count: usize,
        categories: Vec<CategoryTick>,
        series: Vec<LineSeriesData>,
        value_scale: AxisScale,
    },
    Pie(PieData),
    Scatter {
        series: Vec<ScatterSeriesData>,
        x_scale: AxisScale,
        y_scale: AxisScale,
    },
}

/// 描画に渡す、解決済みのグラフデータ。
#[derive(Clone, Debug, PartialEq)]
pub struct ChartData {
    pub title: Option<String>,
    pub x_title: Option<String>,
    pub y_title: Option<String>,
    pub x_gridlines: bool,
    pub y_gridlines: bool,
    pub legend: LegendPosition,
    pub payload: ChartPayload,
    pub decimated: bool,
    /// 描けるデータがないときの短い理由。
    pub empty_reason: Option<String>,
}

/// 選択範囲から見出し行・見出し列を推定して初めのグラフを作る。
pub fn suggest(book: &Book, sheet: usize, area: Area, kind: ChartKind) -> Chart {
    let mut chart = Chart {
        sheet,
        kind,
        title: None,
        series: Vec::new(),
        x_axis: AxisSpec {
            gridlines: matches!(kind, ChartKind::Bar(_) | ChartKind::Scatter),
            ..AxisSpec::default()
        },
        y_axis: AxisSpec {
            gridlines: matches!(kind, ChartKind::Column(_) | ChartKind::Line | ChartKind::Scatter),
            ..AxisSpec::default()
        },
        legend: LegendPosition::None,
        placement: Placement::default(),
    };

    let Some(norm) = normalize_area(area) else {
        return chart;
    };
    let cells = read_non_empty_in_area(book, sheet, norm);
    let Some(used) = bounding_area(&cells) else {
        chart.placement.anchor =
            Pos::new(norm.first.row, norm.last.column.saturating_add(2).min(MAX_COLUMNS));
        return chart;
    };
    chart.placement.anchor =
        Pos::new(used.first.row, used.last.column.saturating_add(2).min(MAX_COLUMNS));

    let grid: BTreeMap<Pos, &Value> = cells.iter().map(|(r, c, v)| (Pos::new(*r, *c), v)).collect();
    let r0 = used.first.row;
    let r1 = used.last.row;
    let c0 = used.first.column;
    let c1 = used.last.column;
    let rows = r1 - r0 + 1;
    let cols = c1 - c0 + 1;

    let value_at = |r: u32, c: u32| grid.get(&Pos::new(r, c)).copied();
    let has_header_row = detect_header_row(&value_at, r0, r1, c0, c1);
    let has_header_col = detect_header_col(&value_at, r0, r1, c0, c1);

    match kind {
        ChartKind::Scatter => {
            build_scatter_suggestion(
                &mut chart,
                &value_at,
                sheet,
                used,
                has_header_row,
                has_header_col,
            );
        }
        ChartKind::Pie => {
            build_category_suggestion(
                &mut chart,
                sheet,
                used,
                rows,
                cols,
                has_header_row,
                has_header_col,
            );
            keep_numeric_series(&mut chart, &cells);
            chart.series.truncate(1);
            chart.legend = LegendPosition::Right;
        }
        ChartKind::Column(_) | ChartKind::Bar(_) | ChartKind::Line => {
            build_category_suggestion(
                &mut chart,
                sheet,
                used,
                rows,
                cols,
                has_header_row,
                has_header_col,
            );
            keep_numeric_series(&mut chart, &cells);
            chart.legend =
                if chart.series.len() > 1 { LegendPosition::Bottom } else { LegendPosition::None };
        }
    }
    chart
}

fn detect_header_row<'a>(
    value_at: &impl Fn(u32, u32) -> Option<&'a Value>,
    r0: u32,
    r1: u32,
    c0: u32,
    c1: u32,
) -> bool {
    if r1 <= r0 {
        return false;
    }
    // 左上角は表頭（空や項目名）のことが多いので、2列以上なら2列目以降を見る。
    let start_c = if c1 > c0 { c0 + 1 } else { c0 };
    let sample_c1 = c1.min(start_c.saturating_add(64));
    let mut top_text = 0usize;
    let mut top_num = 0usize;
    for c in start_c..=sample_c1 {
        match value_at(r0, c) {
            Some(v) if is_label_text(v) => top_text += 1,
            Some(v) if is_finite_number(v) => top_num += 1,
            _ => {}
        }
    }
    if top_text == 0 || top_num > 0 {
        return false;
    }
    // 下の行に数値が1つ以上あれば見出し行とみなす。
    let sample_r1 = r1.min(r0.saturating_add(64));
    for r in (r0 + 1)..=sample_r1 {
        for c in start_c..=sample_c1 {
            if value_at(r, c).is_some_and(is_finite_number) {
                return true;
            }
        }
    }
    false
}

fn detect_header_col<'a>(
    value_at: &impl Fn(u32, u32) -> Option<&'a Value>,
    r0: u32,
    r1: u32,
    c0: u32,
    c1: u32,
) -> bool {
    if c1 <= c0 {
        return false;
    }
    let start_r = if r1 > r0 { r0 + 1 } else { r0 };
    let sample_r1 = r1.min(start_r.saturating_add(64));
    let mut left_text = 0usize;
    let mut left_num = 0usize;
    for r in start_r..=sample_r1 {
        match value_at(r, c0) {
            Some(v) if is_label_text(v) => left_text += 1,
            Some(v) if is_finite_number(v) => left_num += 1,
            _ => {}
        }
    }
    if left_text == 0 || left_num > 0 {
        return false;
    }
    let sample_c1 = c1.min(c0.saturating_add(64));
    for r in start_r..=sample_r1 {
        for c in (c0 + 1)..=sample_c1 {
            if value_at(r, c).is_some_and(is_finite_number) {
                return true;
            }
        }
    }
    false
}

fn build_scatter_suggestion<'a>(
    chart: &mut Chart,
    value_at: &impl Fn(u32, u32) -> Option<&'a Value>,
    sheet: usize,
    used: Area,
    has_header_row: bool,
    has_header_col: bool,
) {
    let (r0, r1, c0, c1) = (used.first.row, used.last.row, used.first.column, used.last.column);
    let rows = r1 - r0 + 1;
    let cols = c1 - c0 + 1;

    // 横長の2行以上かつ左列が見出し列のときは横向き（1行目 X、2行目以降 Y）。
    if rows >= 2 && cols > rows && has_header_col && !has_header_row {
        let x_area = Area { first: Pos::new(r0, c0 + 1), last: Pos::new(r0, c1) };
        if let Some(Value::Text(t)) = value_at(r0, c0)
            && !t.trim().is_empty()
        {
            chart.x_axis.title = Some(t.clone());
        }
        for r in (r0 + 1)..=r1 {
            chart.series.push(Series {
                name: Some(SeriesName::Cell(sheet, Pos::new(r, c0))),
                categories: None,
                x_values: Some((sheet, x_area)),
                values: Some((sheet, Area { first: Pos::new(r, c0 + 1), last: Pos::new(r, c1) })),
                color: None,
            });
        }
    } else {
        let data_r0 = if has_header_row { r0 + 1 } else { r0 };
        if cols == 1 {
            chart.series.push(Series {
                name: has_header_row.then_some(SeriesName::Cell(sheet, Pos::new(r0, c0))),
                categories: None,
                x_values: None,
                values: Some((
                    sheet,
                    Area { first: Pos::new(data_r0, c0), last: Pos::new(r1, c0) },
                )),
                color: None,
            });
        } else {
            let x_area = Area { first: Pos::new(data_r0, c0), last: Pos::new(r1, c0) };
            if has_header_row
                && let Some(Value::Text(t)) = value_at(r0, c0)
                && !t.trim().is_empty()
            {
                chart.x_axis.title = Some(t.clone());
            }
            for c in (c0 + 1)..=c1 {
                chart.series.push(Series {
                    name: has_header_row.then_some(SeriesName::Cell(sheet, Pos::new(r0, c))),
                    categories: None,
                    x_values: Some((sheet, x_area)),
                    values: Some((
                        sheet,
                        Area { first: Pos::new(data_r0, c), last: Pos::new(r1, c) },
                    )),
                    color: None,
                });
            }
        }
    }
    chart.legend =
        if chart.series.len() > 1 { LegendPosition::Bottom } else { LegendPosition::None };
}

#[allow(clippy::too_many_arguments)]
fn build_category_suggestion(
    chart: &mut Chart,
    sheet: usize,
    used: Area,
    rows: u32,
    cols: u32,
    has_header_row: bool,
    has_header_col: bool,
) {
    let (r0, r1, c0, c1) = (used.first.row, used.last.row, used.first.column, used.last.column);

    if has_header_row && has_header_col {
        let cat_area = Area { first: Pos::new(r0 + 1, c0), last: Pos::new(r1, c0) };
        for c in (c0 + 1)..=c1 {
            chart.series.push(Series {
                name: Some(SeriesName::Cell(sheet, Pos::new(r0, c))),
                categories: Some((sheet, cat_area)),
                values: Some((sheet, Area { first: Pos::new(r0 + 1, c), last: Pos::new(r1, c) })),
                x_values: None,
                color: None,
            });
        }
    } else if has_header_row {
        for c in c0..=c1 {
            chart.series.push(Series {
                name: Some(SeriesName::Cell(sheet, Pos::new(r0, c))),
                categories: None,
                values: Some((sheet, Area { first: Pos::new(r0 + 1, c), last: Pos::new(r1, c) })),
                x_values: None,
                color: None,
            });
        }
    } else if has_header_col {
        // 2列または縦長の表は左列を項目、右列を値にする。横長の3列以上は行ごとの系列にする。
        if cols == 2 || rows >= cols {
            let cat_area = Area { first: Pos::new(r0, c0), last: Pos::new(r1, c0) };
            for c in (c0 + 1)..=c1 {
                chart.series.push(Series {
                    name: None,
                    categories: Some((sheet, cat_area)),
                    values: Some((sheet, Area { first: Pos::new(r0, c), last: Pos::new(r1, c) })),
                    x_values: None,
                    color: None,
                });
            }
        } else {
            for r in r0..=r1 {
                chart.series.push(Series {
                    name: Some(SeriesName::Cell(sheet, Pos::new(r, c0))),
                    categories: None,
                    values: Some((
                        sheet,
                        Area { first: Pos::new(r, c0 + 1), last: Pos::new(r, c1) },
                    )),
                    x_values: None,
                    color: None,
                });
            }
        }
    } else if rows >= cols {
        for c in c0..=c1 {
            chart.series.push(Series {
                name: None,
                categories: None,
                values: Some((sheet, Area { first: Pos::new(r0, c), last: Pos::new(r1, c) })),
                x_values: None,
                color: None,
            });
        }
    } else {
        for r in r0..=r1 {
            chart.series.push(Series {
                name: None,
                categories: None,
                values: Some((sheet, Area { first: Pos::new(r, c0), last: Pos::new(r, c1) })),
                x_values: None,
                color: None,
            });
        }
    }
}

/// 数が1つもない系列（名前や日付の列）を外す。どの系列にもなければ、そのまま残す。
fn keep_numeric_series(chart: &mut Chart, cells: &[(u32, u32, Value)]) {
    let has_number = |series: &Series| {
        series.values.is_some_and(|(_, area)| {
            cells.iter().any(|(r, c, v)| is_finite_number(v) && area.contains(Pos::new(*r, *c)))
        })
    };
    if chart.series.iter().any(has_number) {
        chart.series.retain(has_number);
    }
}

impl Chart {
    /// Book から描くためのデータを読む。点数が多いときは既定の上限で間引く。
    pub fn resolve(&self, book: &Book) -> ChartData {
        self.resolve_with_limit(book, DEFAULT_MAX_POINTS)
    }

    /// 点数の上限を指定して Book から描くためのデータを読む。
    pub fn resolve_with_limit(&self, book: &Book, max_points: usize) -> ChartData {
        let limit = max_points.max(4);
        match self.kind {
            ChartKind::Column(mode) => self.resolve_bars(book, mode, false, limit),
            ChartKind::Bar(mode) => self.resolve_bars(book, mode, true, limit),
            ChartKind::Line => self.resolve_line(book, limit),
            ChartKind::Pie => self.resolve_pie(book, limit),
            ChartKind::Scatter => self.resolve_scatter(book, limit),
        }
    }

    /// 指定シートの行・列の挿入に追従する。
    pub fn insert_lines(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) {
        if at == 0 || count == 0 {
            return;
        }
        if self.sheet == sheet {
            self.placement.anchor = clamp_pos_after_insert(self.placement.anchor, axis, at, count);
        }
        for series in &mut self.series {
            if let Some(SeriesName::Cell(s, pos)) = &mut series.name
                && *s == sheet
            {
                match shift_pos_insert(*pos, axis, at, count) {
                    Some(moved) => *pos = moved,
                    None => series.name = None,
                }
            }
            shift_range_insert(&mut series.categories, sheet, axis, at, count);
            shift_range_insert(&mut series.values, sheet, axis, at, count);
            shift_range_insert(&mut series.x_values, sheet, axis, at, count);
        }
    }

    /// 指定シートの行・列の削除に追従する。
    pub fn delete_lines(&mut self, sheet: usize, axis: Axis, at: u32, count: u32) {
        if at == 0 || count == 0 {
            return;
        }
        if self.sheet == sheet {
            self.placement.anchor = clamp_pos_after_delete(self.placement.anchor, axis, at, count);
        }
        for series in &mut self.series {
            if let Some(SeriesName::Cell(s, pos)) = &mut series.name
                && *s == sheet
            {
                match shift_pos_delete(*pos, axis, at, count) {
                    Some(moved) => *pos = moved,
                    None => series.name = None,
                }
            }
            shift_range_delete(&mut series.categories, sheet, axis, at, count);
            shift_range_delete(&mut series.values, sheet, axis, at, count);
            shift_range_delete(&mut series.x_values, sheet, axis, at, count);
        }
    }

    /// シートが `index` に追加されたときの番号ずれに追従する。
    pub fn add_sheet(&mut self, index: usize) {
        if self.sheet >= index {
            self.sheet += 1;
        }
        for series in &mut self.series {
            if let Some(SeriesName::Cell(s, _)) = &mut series.name
                && *s >= index
            {
                *s += 1;
            }
            for (s, _) in [&mut series.categories, &mut series.values, &mut series.x_values]
                .into_iter()
                .flatten()
            {
                if *s >= index {
                    *s += 1;
                }
            }
        }
    }

    /// シート削除に追従する。このグラフ自身のシートが消えたときは `false` を返す。
    pub fn delete_sheet(&mut self, index: usize) -> bool {
        for series in &mut self.series {
            if let Some(SeriesName::Cell(s, _)) = &mut series.name {
                if *s == index {
                    series.name = None;
                } else if *s > index {
                    *s -= 1;
                }
            }
            for target in [&mut series.categories, &mut series.values, &mut series.x_values] {
                if let Some((s, _)) = target {
                    if *s == index {
                        *target = None;
                    } else if *s > index {
                        *s -= 1;
                    }
                }
            }
        }
        if self.sheet == index {
            false
        } else {
            if self.sheet > index {
                self.sheet -= 1;
            }
            true
        }
    }

    /// シート移動に追従する。
    pub fn move_sheet(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        self.sheet = remap_moved_sheet(self.sheet, from, to);
        for series in &mut self.series {
            if let Some(SeriesName::Cell(s, _)) = &mut series.name {
                *s = remap_moved_sheet(*s, from, to);
            }
            for (s, _) in [&mut series.categories, &mut series.values, &mut series.x_values]
                .into_iter()
                .flatten()
            {
                *s = remap_moved_sheet(*s, from, to);
            }
        }
    }

    fn base_data(
        &self,
        payload: ChartPayload,
        decimated: bool,
        empty_reason: Option<String>,
    ) -> ChartData {
        ChartData {
            title: clean_opt_text(&self.title),
            x_title: clean_opt_text(&self.x_axis.title),
            y_title: clean_opt_text(&self.y_axis.title),
            x_gridlines: self.x_axis.gridlines,
            y_gridlines: self.y_axis.gridlines,
            legend: self.legend,
            payload,
            decimated,
            empty_reason,
        }
    }

    fn resolve_bars(
        &self,
        book: &Book,
        mode: StackMode,
        horizontal: bool,
        max_points: usize,
    ) -> ChartData {
        let hidden = HiddenLines::new(book);
        let value_spec = if horizontal { &self.x_axis } else { &self.y_axis };
        if self.series.is_empty() {
            let scale = compute_axis_scale(None, None, value_spec, true);
            let payload = if horizontal {
                ChartPayload::Bar {
                    mode,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                }
            } else {
                ChartPayload::Column {
                    mode,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                }
            };
            return self.base_data(payload, false, Some("系列が指定されていません".to_owned()));
        }

        let has_any_range = self.series.iter().any(|s| s.values.is_some());
        if !has_any_range {
            let scale = compute_axis_scale(None, None, value_spec, true);
            let payload = if horizontal {
                ChartPayload::Bar {
                    mode,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                }
            } else {
                ChartPayload::Column {
                    mode,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                }
            };
            return self.base_data(payload, false, Some("値の範囲が指定されていません".to_owned()));
        }

        let cat_ref = self.series.iter().find_map(|s| s.categories);
        let raw_cats = cat_ref.map(|(s, a)| read_series_labels(&hidden, s, a));
        let mut raw_series = Vec::with_capacity(self.series.len());
        let mut total_len = raw_cats.as_ref().map_or(0, |c| c.len);

        for (idx, series) in self.series.iter().enumerate() {
            let name = resolve_series_name(book, &series.name, idx);
            let values = match series.values {
                Some((s, a)) => read_series_numbers(&hidden, s, a),
                None => SparseNumbers::default(),
            };
            total_len = total_len.max(values.len);
            raw_series.push((name, series.color, values));
        }

        let decimated = total_len > max_points;
        let out_len = total_len.min(max_points);

        let categories = if out_len == 0 {
            Vec::new()
        } else if !decimated {
            materialize_labels(raw_cats.as_ref(), out_len)
        } else {
            (0..out_len)
                .map(|b| {
                    let orig = bucket_start_index(b, out_len, total_len);
                    lookup_label(raw_cats.as_ref(), orig)
                })
                .collect()
        };

        let mut dense_values: Vec<Vec<Option<f64>>> = Vec::with_capacity(raw_series.len());
        let mut any_numeric = false;
        for (_, _, sparse) in &raw_series {
            let dense = if !decimated {
                let mut v = vec![None; out_len];
                for &(idx, val) in &sparse.entries {
                    if idx < out_len {
                        v[idx] = Some(val);
                        any_numeric = true;
                    }
                }
                v
            } else {
                let v = decimate_bars(&sparse.entries, total_len, out_len);
                if v.iter().any(Option::is_some) {
                    any_numeric = true;
                }
                v
            };
            dense_values.push(dense);
        }

        let (segments_per_series, data_min, data_max) =
            compute_bar_segments(&dense_values, mode, out_len);

        let series: Vec<BarSeriesData> = raw_series
            .into_iter()
            .zip(segments_per_series)
            .map(|((name, color, _), segments)| BarSeriesData { name, color, segments })
            .collect();

        let value_scale = if mode == StackMode::Percent && any_numeric {
            compute_percent_scale(data_min, data_max, value_spec)
        } else {
            compute_axis_scale(data_min, data_max, value_spec, true)
        };

        let empty_reason = (!any_numeric).then(|| "数値データがありません".to_owned());
        let payload = if horizontal {
            ChartPayload::Bar { mode, categories, series, value_scale }
        } else {
            ChartPayload::Column { mode, categories, series, value_scale }
        };
        self.base_data(payload, decimated, empty_reason)
    }

    fn resolve_line(&self, book: &Book, max_points: usize) -> ChartData {
        let hidden = HiddenLines::new(book);
        if self.series.is_empty() {
            let scale = compute_axis_scale(None, None, &self.y_axis, false);
            return self.base_data(
                ChartPayload::Line {
                    category_count: 0,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                },
                false,
                Some("系列が指定されていません".to_owned()),
            );
        }
        if !self.series.iter().any(|s| s.values.is_some()) {
            let scale = compute_axis_scale(None, None, &self.y_axis, false);
            return self.base_data(
                ChartPayload::Line {
                    category_count: 0,
                    categories: Vec::new(),
                    series: Vec::new(),
                    value_scale: scale,
                },
                false,
                Some("値の範囲が指定されていません".to_owned()),
            );
        }

        let cat_ref = self.series.iter().find_map(|s| s.categories);
        let raw_cats = cat_ref.map(|(s, a)| read_series_labels(&hidden, s, a));
        let mut raw_series = Vec::with_capacity(self.series.len());
        let mut total_len = raw_cats.as_ref().map_or(0, |c| c.len);

        for (idx, series) in self.series.iter().enumerate() {
            let name = resolve_series_name(book, &series.name, idx);
            let values = match series.values {
                Some((s, a)) => read_series_numbers(&hidden, s, a),
                None => SparseNumbers::default(),
            };
            total_len = total_len.max(values.len);
            raw_series.push((name, series.color, values));
        }

        let decimated = total_len > max_points;
        let mut data_min: Option<f64> = None;
        let mut data_max: Option<f64> = None;
        let mut series_out = Vec::with_capacity(raw_series.len());

        for (name, color, sparse) in raw_series {
            for &(_, val) in &sparse.entries {
                data_min = Some(data_min.map_or(val, |m| m.min(val)));
                data_max = Some(data_max.map_or(val, |m| m.max(val)));
            }
            let points = decimate_line(&sparse.entries, total_len, max_points);
            series_out.push(LineSeriesData { name, color, points });
        }

        let categories = if total_len == 0 {
            Vec::new()
        } else if !decimated {
            materialize_labels(raw_cats.as_ref(), total_len)
                .into_iter()
                .enumerate()
                .map(|(i, label)| CategoryTick { position: i as f64, label })
                .collect()
        } else {
            sample_category_ticks(raw_cats.as_ref(), total_len, 64)
        };

        let value_scale = compute_axis_scale(data_min, data_max, &self.y_axis, false);
        let empty_reason = data_min.is_none().then(|| "数値データがありません".to_owned());
        self.base_data(
            ChartPayload::Line {
                category_count: total_len,
                categories,
                series: series_out,
                value_scale,
            },
            decimated,
            empty_reason,
        )
    }

    fn resolve_pie(&self, book: &Book, max_points: usize) -> ChartData {
        let hidden = HiddenLines::new(book);
        let Some(first) = self.series.first() else {
            let pie = PieData {
                slices: Vec::new(),
                total: 0.0,
                excluded_negative: 0,
                notice: None,
                empty_reason: Some("系列が指定されていません".to_owned()),
            };
            let reason = pie.empty_reason.clone();
            return self.base_data(ChartPayload::Pie(pie), false, reason);
        };
        let Some((val_sheet, val_area)) = first.values else {
            let pie = PieData {
                slices: Vec::new(),
                total: 0.0,
                excluded_negative: 0,
                notice: None,
                empty_reason: Some("値の範囲が指定されていません".to_owned()),
            };
            let reason = pie.empty_reason.clone();
            return self.base_data(ChartPayload::Pie(pie), false, reason);
        };

        let raw_cats = first.categories.map(|(s, a)| read_series_labels(&hidden, s, a));
        let raw_vals = read_series_numbers(&hidden, val_sheet, val_area);
        let (pie, decimated) = compute_pie_data(&raw_vals.entries, raw_cats.as_ref(), max_points);
        let reason = pie.empty_reason.clone();
        self.base_data(ChartPayload::Pie(pie), decimated, reason)
    }

    fn resolve_scatter(&self, book: &Book, max_points: usize) -> ChartData {
        let hidden = HiddenLines::new(book);
        if self.series.is_empty() {
            let x_scale = compute_axis_scale(None, None, &self.x_axis, false);
            let y_scale = compute_axis_scale(None, None, &self.y_axis, false);
            return self.base_data(
                ChartPayload::Scatter { series: Vec::new(), x_scale, y_scale },
                false,
                Some("系列が指定されていません".to_owned()),
            );
        }
        if !self.series.iter().any(|s| s.values.is_some()) {
            let x_scale = compute_axis_scale(None, None, &self.x_axis, false);
            let y_scale = compute_axis_scale(None, None, &self.y_axis, false);
            return self.base_data(
                ChartPayload::Scatter { series: Vec::new(), x_scale, y_scale },
                false,
                Some("Y 値の範囲が指定されていません".to_owned()),
            );
        }

        let mut x_min: Option<f64> = None;
        let mut x_max: Option<f64> = None;
        let mut y_min: Option<f64> = None;
        let mut y_max: Option<f64> = None;
        let mut decimated = false;
        let mut series_out = Vec::with_capacity(self.series.len());

        for (idx, series) in self.series.iter().enumerate() {
            let name = resolve_series_name(book, &series.name, idx);
            let y_vals = match series.values {
                Some((s, a)) => read_series_numbers(&hidden, s, a),
                None => SparseNumbers::default(),
            };
            let pairs = match series.x_values {
                Some((xs, xa)) => {
                    let x_vals = read_series_numbers(&hidden, xs, xa);
                    pair_xy(&x_vals.entries, &y_vals.entries)
                }
                None => y_vals.entries.into_iter().map(|(i, y)| ((i + 1) as f64, y)).collect(),
            };
            for &(x, y) in &pairs {
                x_min = Some(x_min.map_or(x, |m| m.min(x)));
                x_max = Some(x_max.map_or(x, |m| m.max(x)));
                y_min = Some(y_min.map_or(y, |m| m.min(y)));
                y_max = Some(y_max.map_or(y, |m| m.max(y)));
            }
            let points = if pairs.len() > max_points {
                decimated = true;
                decimate_scatter(&pairs, max_points)
            } else {
                pairs
            };
            series_out.push(ScatterSeriesData { name, color: series.color, points });
        }

        let x_scale = compute_axis_scale(x_min, x_max, &self.x_axis, false);
        let y_scale = compute_axis_scale(y_min, y_max, &self.y_axis, false);
        let empty_reason = x_min.is_none().then(|| "有効な X・Y の数値の組がありません".to_owned());
        self.base_data(
            ChartPayload::Scatter { series: series_out, x_scale, y_scale },
            decimated,
            empty_reason,
        )
    }
}

/// データの最小・最大と軸設定から、きりのよい目盛り（1・2・5 × 10^n）を計算する。
/// すべて同じ値・すべて負・0 のみ・点1つ・空でも壊れない。
pub fn compute_axis_scale(
    data_min: Option<f64>,
    data_max: Option<f64>,
    spec: &AxisSpec,
    include_zero: bool,
) -> AxisScale {
    let manual_min = spec.min.filter(|v| v.is_finite());
    let manual_max = spec.max.filter(|v| v.is_finite());

    let (mut lo, mut hi) =
        match (data_min.filter(|v| v.is_finite()), data_max.filter(|v| v.is_finite())) {
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (Some(a), None) | (None, Some(a)) => (a, a),
            (None, None) => (0.0, 1.0),
        };

    if include_zero && data_min.is_some() {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }

    if let Some(m) = manual_min {
        lo = m;
    }
    if let Some(m) = manual_max {
        hi = m;
    }

    // 手動指定が逆向きなら入れ替える。
    if lo > hi {
        std::mem::swap(&mut lo, &mut hi);
    }

    // すべて同じ値・0 のみ・点1つのときは幅を確保する。
    if (hi - lo).abs() <= f64::EPSILON * hi.abs().max(1.0) {
        if lo == 0.0 {
            lo = 0.0;
            hi = 1.0;
        } else if include_zero && manual_min.is_none() && manual_max.is_none() {
            if lo > 0.0 {
                lo = 0.0;
            } else {
                hi = 0.0;
            }
        } else {
            let pad = (lo.abs() * 0.1).max(1e-9);
            lo -= pad;
            hi += pad;
        }
    }

    let span = hi - lo;
    if !span.is_finite() || span <= 0.0 {
        return AxisScale {
            min: 0.0,
            max: 1.0,
            step: 0.2,
            ticks: vec![0.0, 0.2, 0.4, 0.6, 0.8, 1.0],
        };
    }

    let mut step = nice_step(span, 5);
    let mut axis_min = if manual_min.is_some() { lo } else { (lo / step).floor() * step };
    let mut axis_max = if manual_max.is_some() { hi } else { (hi / step).ceil() * step };

    // 端を丸めた結果、目盛りが多すぎたら1段階粗くする。
    for _ in 0..4 {
        let count = ((axis_max - axis_min) / step).ceil();
        if count <= 10.0 {
            break;
        }
        step = next_nice_step(step);
        if manual_min.is_none() {
            axis_min = (lo / step).floor() * step;
        }
        if manual_max.is_none() {
            axis_max = (hi / step).ceil() * step;
        }
    }

    axis_min = clean_zero(axis_min, step);
    axis_max = clean_zero(axis_max, step);
    if axis_max <= axis_min {
        axis_max = axis_min + step;
    }

    let ticks = generate_ticks(axis_min, axis_max, step);
    AxisScale { min: axis_min, max: axis_max, step, ticks }
}

/// 目盛り数値を表示用の短い文字に整える。`percent` が真なら割合（0.5 -> "50%"）として出す。
pub fn format_tick(value: f64, percent: bool) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let v = if value == 0.0 { 0.0 } else { value };
    if percent {
        let pct = v * 100.0;
        let rounded = (pct * 100.0).round() / 100.0;
        if (rounded - rounded.round()).abs() < 1e-6 {
            return format!("{}%", rounded.round() as i64);
        }
        return format!("{}%", trim_float(rounded));
    }
    let abs = v.abs();
    if abs != 0.0 && !(1e-4..1e9).contains(&abs) {
        return format!("{v:.2e}");
    }
    trim_float(v)
}

fn compute_percent_scale(
    data_min: Option<f64>,
    data_max: Option<f64>,
    spec: &AxisSpec,
) -> AxisScale {
    let has_neg = data_min.is_some_and(|v| v < 0.0);
    let has_pos = data_max.is_some_and(|v| v > 0.0);
    let default_min = if has_neg { -1.0 } else { 0.0 };
    let default_max = if !has_pos && has_neg { 0.0 } else { 1.0 };
    let auto_spec = AxisSpec {
        title: spec.title.clone(),
        min: Some(spec.min.filter(|v| v.is_finite()).unwrap_or(default_min)),
        max: Some(spec.max.filter(|v| v.is_finite()).unwrap_or(default_max)),
        gridlines: spec.gridlines,
    };
    compute_axis_scale(Some(default_min), Some(default_max), &auto_spec, true)
}

fn nice_step(span: f64, target_intervals: usize) -> f64 {
    let raw = span / target_intervals.max(1) as f64;
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let exp = raw.log10().floor();
    let mag = 10f64.powf(exp);
    if !mag.is_finite() || mag <= 0.0 {
        return 1.0;
    }
    let norm = raw / mag;
    let factor = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    factor * mag
}

fn next_nice_step(step: f64) -> f64 {
    if !step.is_finite() || step <= 0.0 {
        return 1.0;
    }
    let exp = step.log10().floor();
    let mag = 10f64.powf(exp);
    let norm = step / mag;
    if norm < 1.5 {
        2.0 * mag
    } else if norm < 3.5 {
        5.0 * mag
    } else {
        10.0 * mag
    }
}

fn clean_zero(value: f64, step: f64) -> f64 {
    if value.abs() <= step * 1e-9 { 0.0 } else { value }
}

fn generate_ticks(axis_min: f64, axis_max: f64, step: f64) -> Vec<f64> {
    let eps = step * 1e-6;
    let k_start = ((axis_min - eps) / step).ceil();
    let k_end = ((axis_max + eps) / step).floor();
    if !k_start.is_finite() || !k_end.is_finite() || k_end < k_start {
        return vec![axis_min, axis_max];
    }
    let count = (k_end - k_start + 1.0).min(24.0) as usize;
    let mut ticks = Vec::with_capacity(count + 2);
    for i in 0..count {
        let value = clean_zero((k_start + i as f64) * step, step);
        if value >= axis_min - eps && value <= axis_max + eps {
            ticks.push(value);
        }
    }
    if ticks.len() < 2 {
        ticks.clear();
        ticks.push(axis_min);
        ticks.push(axis_max);
    }
    ticks
}

fn trim_float(v: f64) -> String {
    // 浮動小数の丸め誤差（0.30000000000000004 など）を抑えて短く出す。
    let text = format!("{v:.10}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() }
}

fn compute_bar_segments(
    dense_values: &[Vec<Option<f64>>],
    mode: StackMode,
    cat_count: usize,
) -> (Vec<Vec<Option<BarSegment>>>, Option<f64>, Option<f64>) {
    let series_count = dense_values.len();
    let mut out = vec![vec![None; cat_count]; series_count];
    let mut min_val: Option<f64> = None;
    let mut max_val: Option<f64> = None;
    let mut record = |v: f64| {
        min_val = Some(min_val.map_or(v, |m| m.min(v)));
        max_val = Some(max_val.map_or(v, |m| m.max(v)));
    };

    match mode {
        StackMode::Clustered => {
            for (s, values) in dense_values.iter().enumerate() {
                for (c, value) in values.iter().enumerate().take(cat_count) {
                    if let Some(v) = *value {
                        out[s][c] = Some(BarSegment { start: 0.0, end: v });
                        record(v);
                    }
                }
            }
        }
        StackMode::Stacked | StackMode::Percent => {
            for c in 0..cat_count {
                let denom = if mode == StackMode::Percent {
                    dense_values
                        .iter()
                        .filter_map(|values| values.get(c).copied().flatten())
                        .map(f64::abs)
                        .sum::<f64>()
                } else {
                    1.0
                };
                let mut pos_acc = 0.0;
                let mut neg_acc = 0.0;
                for (values, dest) in dense_values.iter().zip(&mut out) {
                    let Some(raw) = values.get(c).copied().flatten() else {
                        continue;
                    };
                    let v = if mode == StackMode::Percent {
                        if denom == 0.0 { 0.0 } else { raw / denom }
                    } else {
                        raw
                    };
                    let seg = if v >= 0.0 {
                        let start = pos_acc;
                        pos_acc += v;
                        BarSegment { start, end: pos_acc }
                    } else {
                        let start = neg_acc;
                        neg_acc += v;
                        BarSegment { start: neg_acc, end: start }
                    };
                    record(seg.start);
                    record(seg.end);
                    dest[c] = Some(seg);
                }
            }
        }
    }
    (out, min_val, max_val)
}

fn compute_pie_data(
    entries: &[(usize, f64)],
    labels: Option<&SparseLabels>,
    max_points: usize,
) -> (PieData, bool) {
    let mut excluded_negative = 0usize;
    let mut positive: Vec<(usize, f64)> = Vec::new();
    let mut total = 0.0f64;

    for &(idx, value) in entries {
        if value < 0.0 {
            excluded_negative += 1;
        } else {
            positive.push((idx, value));
            total += value;
        }
    }

    if positive.is_empty() {
        let empty_reason = if excluded_negative > 0 {
            "負の値だけでは円グラフを描けません".to_owned()
        } else {
            "数値データがありません".to_owned()
        };
        let notice = (excluded_negative > 0)
            .then(|| format!("負の値（{excluded_negative}件）は割合として表せないため除きました"));
        return (
            PieData {
                slices: Vec::new(),
                total: 0.0,
                excluded_negative,
                notice,
                empty_reason: Some(empty_reason),
            },
            false,
        );
    }

    if total <= 0.0 || !total.is_finite() {
        let notice = (excluded_negative > 0)
            .then(|| format!("負の値（{excluded_negative}件）は割合として表せないため除きました"));
        return (
            PieData {
                slices: Vec::new(),
                total: 0.0,
                excluded_negative,
                notice,
                empty_reason: Some("合計が 0 のため割合を計算できません".to_owned()),
            },
            false,
        );
    }

    let decimated = positive.len() > max_points;
    let mut slices = Vec::with_capacity(positive.len().min(max_points));
    if !decimated {
        for (idx, value) in positive {
            slices.push(PieSlice {
                index: idx,
                label: lookup_label(labels, idx),
                value,
                ratio: value / total,
                color: None,
            });
        }
    } else {
        // 非常に多いときは先頭 (max_points - 1) 件を残し、残りを「その他」にまとめる。
        let keep = max_points.saturating_sub(1);
        for &(idx, value) in &positive[..keep] {
            slices.push(PieSlice {
                index: idx,
                label: lookup_label(labels, idx),
                value,
                ratio: value / total,
                color: None,
            });
        }
        let other_sum: f64 = positive[keep..].iter().map(|(_, v)| *v).sum();
        if other_sum > 0.0 {
            slices.push(PieSlice {
                index: positive[keep].0,
                label: "その他".to_owned(),
                value: other_sum,
                ratio: other_sum / total,
                color: None,
            });
        }
    }

    let notice = (excluded_negative > 0)
        .then(|| format!("負の値（{excluded_negative}件）は割合として表せないため除きました"));
    (PieData { slices, total, excluded_negative, notice, empty_reason: None }, decimated)
}

/// 折れ線の間引き。区間ごとの最小・最大を残し、空き区間は途切れとして保つ。
fn decimate_line(entries: &[(usize, f64)], total_len: usize, max_points: usize) -> Vec<LinePoint> {
    if total_len == 0 {
        return Vec::new();
    }
    if total_len <= max_points {
        let mut points: Vec<LinePoint> =
            (0..total_len).map(|i| LinePoint { x: i as f64, y: None }).collect();
        for &(idx, val) in entries {
            if idx < total_len {
                points[idx].y = Some(val);
            }
        }
        return points;
    }

    let buckets = (max_points / 2).max(1);
    let bucket_of = |idx: usize| -> usize {
        (((idx as u128) * (buckets as u128)) / (total_len as u128)).min((buckets - 1) as u128)
            as usize
    };

    let mut out = Vec::with_capacity(max_points);
    let mut cur_bucket: Option<usize> = None;
    let mut min_pt = (0usize, 0.0f64);
    let mut max_pt = (0usize, 0.0f64);
    let mut prev_emitted_bucket: Option<usize> = None;

    let flush = |bucket: usize,
                 min_pt: (usize, f64),
                 max_pt: (usize, f64),
                 prev_emitted: &mut Option<usize>,
                 out: &mut Vec<LinePoint>| {
        if let Some(prev) = *prev_emitted
            && bucket > prev + 1
        {
            let gap_x = bucket_start_index(prev + 1, buckets, total_len) as f64;
            out.push(LinePoint { x: gap_x, y: None });
        }
        if min_pt.0 == max_pt.0 {
            out.push(LinePoint { x: min_pt.0 as f64, y: Some(min_pt.1) });
        } else if min_pt.0 < max_pt.0 {
            out.push(LinePoint { x: min_pt.0 as f64, y: Some(min_pt.1) });
            out.push(LinePoint { x: max_pt.0 as f64, y: Some(max_pt.1) });
        } else {
            out.push(LinePoint { x: max_pt.0 as f64, y: Some(max_pt.1) });
            out.push(LinePoint { x: min_pt.0 as f64, y: Some(min_pt.1) });
        }
        *prev_emitted = Some(bucket);
    };

    for &(idx, val) in entries {
        if idx >= total_len {
            continue;
        }
        let b = bucket_of(idx);
        match cur_bucket {
            Some(cb) if cb == b => {
                if val < min_pt.1 {
                    min_pt = (idx, val);
                }
                if val > max_pt.1 {
                    max_pt = (idx, val);
                }
            }
            Some(cb) => {
                flush(cb, min_pt, max_pt, &mut prev_emitted_bucket, &mut out);
                cur_bucket = Some(b);
                min_pt = (idx, val);
                max_pt = (idx, val);
            }
            None => {
                cur_bucket = Some(b);
                min_pt = (idx, val);
                max_pt = (idx, val);
            }
        }
    }
    if let Some(cb) = cur_bucket {
        flush(cb, min_pt, max_pt, &mut prev_emitted_bucket, &mut out);
    }
    out
}

/// 棒グラフの間引き。区間ごとの平均で代表する。
fn decimate_bars(entries: &[(usize, f64)], total_len: usize, buckets: usize) -> Vec<Option<f64>> {
    if total_len == 0 || buckets == 0 {
        return Vec::new();
    }
    let mut sums = vec![0.0f64; buckets];
    let mut counts = vec![0usize; buckets];
    for &(idx, val) in entries {
        if idx >= total_len {
            continue;
        }
        let b = (((idx as u128) * (buckets as u128)) / (total_len as u128))
            .min((buckets - 1) as u128) as usize;
        sums[b] += val;
        counts[b] += 1;
    }
    sums.into_iter()
        .zip(counts)
        .map(|(sum, count)| (count > 0).then(|| sum / count as f64))
        .collect()
}

/// 散布図の間引き。X 方向の区間ごとに Y の最小・最大を残す。
fn decimate_scatter(pairs: &[(f64, f64)], max_points: usize) -> Vec<(f64, f64)> {
    if pairs.len() <= max_points {
        return pairs.to_vec();
    }
    let (mut x_min, mut x_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(x, _) in pairs {
        x_min = x_min.min(x);
        x_max = x_max.max(x);
    }
    let span = x_max - x_min;
    if !span.is_finite() || span <= 0.0 {
        let step = (pairs.len() / max_points).max(1);
        return pairs.iter().step_by(step).take(max_points).copied().collect();
    }

    let buckets = (max_points / 2).max(1);
    let mut mins: Vec<Option<(f64, f64)>> = vec![None; buckets];
    let mut maxs: Vec<Option<(f64, f64)>> = vec![None; buckets];

    for &(x, y) in pairs {
        let ratio = ((x - x_min) / span).clamp(0.0, 1.0);
        let b = ((ratio * buckets as f64) as usize).min(buckets - 1);
        if mins[b].is_none_or(|(_, my)| y < my) {
            mins[b] = Some((x, y));
        }
        if maxs[b].is_none_or(|(_, my)| y > my) {
            maxs[b] = Some((x, y));
        }
    }

    let mut out = Vec::with_capacity(max_points);
    for b in 0..buckets {
        match (mins[b], maxs[b]) {
            (Some(a), Some(c)) if a == c => out.push(a),
            (Some(a), Some(c)) => {
                out.push(a);
                out.push(c);
            }
            (Some(a), None) | (None, Some(a)) => out.push(a),
            (None, None) => {}
        }
    }
    out
}

fn pair_xy(x_entries: &[(usize, f64)], y_entries: &[(usize, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let (mut xi, mut yi) = (0, 0);
    while xi < x_entries.len() && yi < y_entries.len() {
        let (x_idx, x_val) = x_entries[xi];
        let (y_idx, y_val) = y_entries[yi];
        match x_idx.cmp(&y_idx) {
            std::cmp::Ordering::Equal => {
                out.push((x_val, y_val));
                xi += 1;
                yi += 1;
            }
            std::cmp::Ordering::Less => xi += 1,
            std::cmp::Ordering::Greater => yi += 1,
        }
    }
    out
}

fn bucket_start_index(bucket: usize, buckets: usize, total_len: usize) -> usize {
    if buckets == 0 || total_len == 0 {
        return 0;
    }
    (((bucket as u128) * (total_len as u128)) / (buckets as u128)).min((total_len - 1) as u128)
        as usize
}

// ---- Book からの読み取り（全行・全列でも使用済みだけを見る） ----

#[derive(Default)]
struct SparseNumbers {
    len: usize,
    entries: Vec<(usize, f64)>,
}

struct SparseLabels {
    len: usize,
    entries: Vec<(usize, String)>,
}

fn normalize_area(area: Area) -> Option<Area> {
    let r0 = area.first.row.min(area.last.row);
    let r1 = area.first.row.max(area.last.row);
    let c0 = area.first.column.min(area.last.column);
    let c1 = area.first.column.max(area.last.column);
    if r0 == 0 || c0 == 0 || r0 > MAX_ROWS || c0 > MAX_COLUMNS {
        return None;
    }
    Some(Area { first: Pos::new(r0, c0), last: Pos::new(r1.min(MAX_ROWS), c1.min(MAX_COLUMNS)) })
}

fn used_value(used: &Used) -> Value {
    if let Some(result) = &used.result {
        return result.clone();
    }
    match &used.cell.content {
        Content::Empty => Value::Empty,
        Content::Number(n) => Value::Number(*n),
        Content::Text(s) => Value::Text(s.clone()),
        Content::Bool(b) => Value::Bool(*b),
        Content::Error(e) => Value::Error(*e),
        Content::Formula(_) => Value::Empty,
        Content::Kept(kept) => kept.value.clone(),
    }
}

fn read_non_empty_in_area(book: &Book, sheet: usize, area: Area) -> Vec<(u32, u32, Value)> {
    let (used_rows, used_cols) = book.size(sheet);
    if used_rows == 0 || used_cols == 0 {
        return Vec::new();
    }
    let r0 = area.first.row;
    let r1 = area.last.row.min(used_rows);
    let c0 = area.first.column;
    let c1 = area.last.column.min(used_cols);
    if r0 > r1 || c0 > c1 {
        return Vec::new();
    }

    let cell_count = u64::from(r1 - r0 + 1).saturating_mul(u64::from(c1 - c0 + 1));
    let mut found = Vec::new();
    if cell_count <= DIRECT_SCAN_LIMIT {
        for r in r0..=r1 {
            for c in c0..=c1 {
                let value = book.value(sheet, Pos::new(r, c));
                if value != Value::Empty {
                    found.push((r, c, value));
                }
            }
        }
    } else {
        book.visit_rows(sheet, |row, cells| {
            if row > r1 {
                return false;
            }
            if row >= r0 {
                for used in cells {
                    if used.column >= c0 && used.column <= c1 {
                        let value = used_value(used);
                        if value != Value::Empty {
                            found.push((row, used.column, value));
                        }
                    }
                }
            }
            true
        });
    }
    found
}

fn bounding_area(cells: &[(u32, u32, Value)]) -> Option<Area> {
    let first = cells.first()?;
    let (mut r0, mut r1, mut c0, mut c1) = (first.0, first.0, first.1, first.1);
    for &(r, c, _) in &cells[1..] {
        r0 = r0.min(r);
        r1 = r1.max(r);
        c0 = c0.min(c);
        c1 = c1.max(c);
    }
    Some(Area { first: Pos::new(r0, c0), last: Pos::new(r1, c1) })
}

fn is_huge_or_full_axis(area: Area, declared_len: usize) -> bool {
    (area.first.row == 1 && area.last.row == MAX_ROWS)
        || (area.first.column == 1 && area.last.column == MAX_COLUMNS)
        || declared_len > LARGE_RANGE_LIMIT
}

/// 隠れた行と列。Excel と同じく、グラフには出さない。
struct HiddenLines<'a> {
    book: &'a Book,
    /// フィルターの計算を含むので、使うシートだけを1度ずつ調べる。
    found: RefCell<BTreeMap<usize, Rc<Lines>>>,
}

#[derive(Default)]
struct Lines {
    rows: Vec<u32>,
    columns: Vec<u32>,
}

impl<'a> HiddenLines<'a> {
    fn new(book: &'a Book) -> Self {
        Self { book, found: RefCell::default() }
    }

    fn of(&self, sheet: usize) -> Rc<Lines> {
        let mut found = self.found.borrow_mut();
        let lines = found.entry(sheet).or_insert_with(|| {
            Rc::new(Lines {
                rows: self.book.hidden_rows(sheet).into_iter().collect(),
                columns: self.book.sizes(sheet).hidden_columns().iter().copied().collect(),
            })
        });
        Rc::clone(lines)
    }
}

impl Lines {
    fn contains(&self, row: u32, column: u32) -> bool {
        self.rows.binary_search(&row).is_ok() || self.columns.binary_search(&column).is_ok()
    }

    /// `first` から `last` までの、見えている数。
    fn visible(&self, axis: Axis, first: u32, last: u32) -> usize {
        let hidden = if axis == Axis::Rows { &self.rows } else { &self.columns };
        let before = |line: u32| hidden.partition_point(|&at| at < line);
        (last - first + 1) as usize - (before(last + 1) - before(first))
    }
}

fn read_series_numbers(hidden: &HiddenLines, sheet: usize, area: Area) -> SparseNumbers {
    let Some(norm) = normalize_area(area) else {
        return SparseNumbers::default();
    };
    let lines = hidden.of(sheet);
    let width = lines.visible(Axis::Columns, norm.first.column, norm.last.column);
    let height = lines.visible(Axis::Rows, norm.first.row, norm.last.row);
    let declared_len = height.saturating_mul(width);
    let cells = read_non_empty_in_area(hidden.book, sheet, norm);
    let mut entries = Vec::with_capacity(cells.len());
    let mut last_idx = None;
    for (r, c, value) in cells {
        if lines.contains(r, c) {
            continue;
        }
        let idx = (lines.visible(Axis::Rows, norm.first.row, r) - 1) * width
            + (lines.visible(Axis::Columns, norm.first.column, c) - 1);
        last_idx = Some(last_idx.map_or(idx, |m: usize| m.max(idx)));
        if let Value::Number(x) = value
            && x.is_finite()
        {
            entries.push((idx, x));
        }
    }
    let len = if is_huge_or_full_axis(norm, declared_len) {
        last_idx.map_or(0, |last| last + 1)
    } else {
        declared_len
    };
    SparseNumbers { len, entries }
}

fn read_series_labels(hidden: &HiddenLines, sheet: usize, area: Area) -> SparseLabels {
    let Some(norm) = normalize_area(area) else {
        return SparseLabels { len: 0, entries: Vec::new() };
    };
    let lines = hidden.of(sheet);
    let width = lines.visible(Axis::Columns, norm.first.column, norm.last.column);
    let height = lines.visible(Axis::Rows, norm.first.row, norm.last.row);
    let declared_len = height.saturating_mul(width);
    let cells = read_non_empty_in_area(hidden.book, sheet, norm);
    let mut entries = Vec::with_capacity(cells.len());
    let mut last_idx = None;
    for (r, c, value) in cells {
        if lines.contains(r, c) {
            continue;
        }
        let idx = (lines.visible(Axis::Rows, norm.first.row, r) - 1) * width
            + (lines.visible(Axis::Columns, norm.first.column, c) - 1);
        last_idx = Some(last_idx.map_or(idx, |m: usize| m.max(idx)));
        let label = format_category_value(&value);
        if !label.is_empty() {
            entries.push((idx, label));
        }
    }
    let len = if is_huge_or_full_axis(norm, declared_len) {
        last_idx.map_or(0, |last| last + 1)
    } else {
        declared_len
    };
    SparseLabels { len, entries }
}

fn format_category_value(value: &Value) -> String {
    match value {
        Value::Empty => String::new(),
        Value::Number(x) if x.is_finite() => format_tick(*x, false),
        Value::Number(_) => String::new(),
        Value::Text(s) => s.clone(),
        Value::Bool(on) => if *on { "TRUE" } else { "FALSE" }.to_owned(),
        Value::Error(kind) => kind.to_string(),
    }
}

fn resolve_series_name(book: &Book, name: &Option<SeriesName>, index: usize) -> String {
    let fallback = || format!("系列 {}", index + 1);
    match name {
        Some(SeriesName::Text(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() { fallback() } else { trimmed.to_owned() }
        }
        Some(SeriesName::Cell(sheet, pos)) => {
            if !pos.is_valid() {
                return fallback();
            }
            let text = match book.value(*sheet, *pos) {
                Value::Empty | Value::Error(_) => String::new(),
                other => format_category_value(&other),
            };
            let trimmed = text.trim();
            if trimmed.is_empty() { fallback() } else { trimmed.to_owned() }
        }
        None => fallback(),
    }
}

fn materialize_labels(labels: Option<&SparseLabels>, count: usize) -> Vec<String> {
    let mut out = if labels.is_some() {
        vec![String::new(); count]
    } else {
        (1..=count).map(|n| n.to_string()).collect()
    };
    if let Some(sparse) = labels {
        for (idx, text) in &sparse.entries {
            if *idx < count {
                out[*idx] = text.clone();
            }
        }
    }
    out
}

fn lookup_label(labels: Option<&SparseLabels>, index: usize) -> String {
    match labels {
        Some(sparse) => sparse
            .entries
            .binary_search_by_key(&index, |(i, _)| *i)
            .map(|pos| sparse.entries[pos].1.clone())
            .unwrap_or_default(),
        None => (index + 1).to_string(),
    }
}

fn sample_category_ticks(
    labels: Option<&SparseLabels>,
    total_len: usize,
    max_ticks: usize,
) -> Vec<CategoryTick> {
    if total_len == 0 {
        return Vec::new();
    }
    let count = total_len.min(max_ticks.max(2));
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let idx = if count == 1 {
            0
        } else {
            (((i as u128) * ((total_len - 1) as u128)) / ((count - 1) as u128)) as usize
        };
        out.push(CategoryTick { position: idx as f64, label: lookup_label(labels, idx) });
    }
    out
}

fn clean_opt_text(text: &Option<String>) -> Option<String> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)
}

fn is_finite_number(value: &Value) -> bool {
    matches!(value, Value::Number(x) if x.is_finite())
}

fn is_label_text(value: &Value) -> bool {
    matches!(value, Value::Text(s) if !s.trim().is_empty())
}

// ---- 行・列・シート変更への追従 ----

fn shift_pos_insert(pos: Pos, axis: Axis, at: u32, count: u32) -> Option<Pos> {
    let line = match axis {
        Axis::Rows => pos.row,
        Axis::Columns => pos.column,
    };
    let next = if line < at { line } else { line.checked_add(count)? };
    if next > axis.limit() {
        return None;
    }
    Some(match axis {
        Axis::Rows => Pos::new(next, pos.column),
        Axis::Columns => Pos::new(pos.row, next),
    })
}

pub(crate) fn clamp_pos_after_insert(pos: Pos, axis: Axis, at: u32, count: u32) -> Pos {
    shift_pos_insert(pos, axis, at, count).unwrap_or_else(|| match axis {
        Axis::Rows => Pos::new(MAX_ROWS, pos.column),
        Axis::Columns => Pos::new(pos.row, MAX_COLUMNS),
    })
}

fn shift_pos_delete(pos: Pos, axis: Axis, at: u32, count: u32) -> Option<Pos> {
    let line = match axis {
        Axis::Rows => pos.row,
        Axis::Columns => pos.column,
    };
    let end = at.saturating_add(count);
    if line < at {
        Some(pos)
    } else if line < end {
        None
    } else {
        let next = line - count;
        Some(match axis {
            Axis::Rows => Pos::new(next, pos.column),
            Axis::Columns => Pos::new(pos.row, next),
        })
    }
}

pub(crate) fn clamp_pos_after_delete(pos: Pos, axis: Axis, at: u32, count: u32) -> Pos {
    shift_pos_delete(pos, axis, at, count).unwrap_or_else(|| {
        let clamped = at.clamp(1, axis.limit());
        match axis {
            Axis::Rows => Pos::new(clamped, pos.column),
            Axis::Columns => Pos::new(pos.row, clamped),
        }
    })
}

fn shift_range_insert(
    target: &mut Option<(usize, Area)>,
    sheet: usize,
    axis: Axis,
    at: u32,
    count: u32,
) {
    let Some((s, area)) = *target else {
        return;
    };
    if s != sheet {
        return;
    }
    let Some(norm) = normalize_area(area) else {
        *target = None;
        return;
    };
    let moved = match axis {
        Axis::Rows => {
            shift_span_insert([norm.first.row, norm.last.row], axis, at, count).map(|[r0, r1]| {
                Area {
                    first: Pos::new(r0, norm.first.column),
                    last: Pos::new(r1, norm.last.column),
                }
            })
        }
        Axis::Columns => shift_span_insert([norm.first.column, norm.last.column], axis, at, count)
            .map(|[c0, c1]| Area {
                first: Pos::new(norm.first.row, c0),
                last: Pos::new(norm.last.row, c1),
            }),
    };
    *target = moved.map(|a| (s, a));
}

fn shift_range_delete(
    target: &mut Option<(usize, Area)>,
    sheet: usize,
    axis: Axis,
    at: u32,
    count: u32,
) {
    let Some((s, area)) = *target else {
        return;
    };
    if s != sheet {
        return;
    }
    let Some(norm) = normalize_area(area) else {
        *target = None;
        return;
    };
    let moved = match axis {
        Axis::Rows => {
            shift_span_delete([norm.first.row, norm.last.row], axis, at, count).map(|[r0, r1]| {
                Area {
                    first: Pos::new(r0, norm.first.column),
                    last: Pos::new(r1, norm.last.column),
                }
            })
        }
        Axis::Columns => shift_span_delete([norm.first.column, norm.last.column], axis, at, count)
            .map(|[c0, c1]| Area {
                first: Pos::new(norm.first.row, c0),
                last: Pos::new(norm.last.row, c1),
            }),
    };
    *target = moved.map(|a| (s, a));
}

fn shift_span_insert(span: [u32; 2], axis: Axis, at: u32, count: u32) -> Option<[u32; 2]> {
    if span == [1, axis.limit()] {
        return Some(span);
    }
    let start = if span[0] >= at { span[0].saturating_add(count) } else { span[0] };
    let end = if span[1] >= at { span[1].saturating_add(count) } else { span[1] };
    (start <= axis.limit()).then(|| [start, end.min(axis.limit())])
}

fn shift_span_delete(span: [u32; 2], axis: Axis, at: u32, count: u32) -> Option<[u32; 2]> {
    if span == [1, axis.limit()] {
        return Some(span);
    }
    let last = at.saturating_add(count).saturating_sub(1);
    let mut start = span[0];
    let mut end = span[1];
    if start >= at {
        start = if start > last { start - count } else { at };
    }
    if end >= at {
        end = if end > last { end - count } else { at.saturating_sub(1) };
    }
    (start >= 1 && start <= end).then_some([start, end])
}

fn remap_moved_sheet(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < to && index > from && index <= to {
        index - 1
    } else if to < from && index >= to && index < from {
        index + 1
    } else {
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Cell;
    use crate::value::ErrorKind;

    fn make_book(cells: &[(u32, u32, Content)]) -> Book {
        let mut book = Book::new();
        let list = cells
            .iter()
            .map(|(r, c, content)| (Pos::new(*r, *c), Cell::from(content.clone())))
            .collect();
        book.set_cells(0, "test", list).unwrap();
        book
    }

    #[test]
    fn suggest_detects_headers_and_orientation() {
        let book = make_book(&[
            (1, 2, Content::Text("売上".into())),
            (1, 3, Content::Text("利益".into())),
            (2, 1, Content::Text("1月".into())),
            (2, 2, Content::Number(100.0)),
            (2, 3, Content::Number(30.0)),
            (3, 1, Content::Text("2月".into())),
            (3, 2, Content::Number(150.0)),
            (3, 3, Content::Number(50.0)),
        ]);
        let area = Area { first: Pos::new(1, 1), last: Pos::new(3, 3) };
        let chart = suggest(&book, 0, area, ChartKind::Column(StackMode::Clustered));
        assert_eq!(chart.series.len(), 2);
        assert_eq!(chart.series[0].name, Some(SeriesName::Cell(0, Pos::new(1, 2))));
        assert_eq!(
            chart.series[0].categories,
            Some((0, Area { first: Pos::new(2, 1), last: Pos::new(3, 1) }))
        );
        assert_eq!(
            chart.series[0].values,
            Some((0, Area { first: Pos::new(2, 2), last: Pos::new(3, 2) }))
        );
        assert_eq!(chart.legend, LegendPosition::Bottom);

        // 逆向きの範囲でも同じ結果になる。
        let reversed = Area { first: Pos::new(3, 3), last: Pos::new(1, 1) };
        assert_eq!(suggest(&book, 0, reversed, ChartKind::Column(StackMode::Clustered)), chart);
    }

    #[test]
    fn suggest_skips_columns_without_numbers() {
        let text = |t: &str| Content::Text(t.into());
        let book = make_book(&[
            (1, 1, text("日付")),
            (1, 2, text("品名")),
            (1, 3, text("数量")),
            (2, 1, text("2026/1/5")),
            (2, 2, text("りんご")),
            (2, 3, Content::Number(3.0)),
        ]);
        let area = Area { first: Pos::new(1, 1), last: Pos::new(2, 3) };
        for kind in [ChartKind::Column(StackMode::Clustered), ChartKind::Pie] {
            let chart = suggest(&book, 0, area, kind);
            assert_eq!(chart.series.len(), 1);
            assert_eq!(chart.series[0].name, Some(SeriesName::Cell(0, Pos::new(1, 3))));
        }
    }

    #[test]
    fn hidden_rows_and_columns_are_left_out() {
        let mut book = make_book(&[
            (1, 1, Content::Text("月".into())),
            (1, 2, Content::Text("売上".into())),
            (2, 1, Content::Text("1月".into())),
            (2, 2, Content::Number(1.0)),
            (3, 1, Content::Text("2月".into())),
            (3, 2, Content::Number(2.0)),
            (4, 1, Content::Text("3月".into())),
            (4, 2, Content::Number(3.0)),
        ]);
        let area = Area { first: Pos::new(1, 1), last: Pos::new(4, 2) };
        let chart = suggest(&book, 0, area, ChartKind::Column(StackMode::Clustered));
        let mut sizes = book.sizes(0).clone();
        sizes.set_hidden(Axis::Rows, 3, 3, true);
        book.set_sizes(0, "行を隠す", sizes).unwrap();
        let ChartPayload::Column { categories, series, .. } = chart.resolve(&book).payload else {
            panic!("縦棒でない");
        };
        assert_eq!(categories, ["1月", "3月"]);
        assert_eq!(series[0].segments.len(), 2);
    }

    #[test]
    fn suggest_handles_full_columns_without_scanning_all_rows() {
        let book = make_book(&[
            (1, 1, Content::Text("項目".into())),
            (1, 2, Content::Text("値".into())),
            (2, 1, Content::Text("A".into())),
            (2, 2, Content::Number(10.0)),
            (3, 1, Content::Text("B".into())),
            (3, 2, Content::Number(20.0)),
        ]);
        let full_cols = Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, 2) };
        let chart = suggest(&book, 0, full_cols, ChartKind::Line);
        assert_eq!(chart.series.len(), 1);
        assert_eq!(
            chart.series[0].values,
            Some((0, Area { first: Pos::new(2, 2), last: Pos::new(3, 2) }))
        );

        // 全列を直接参照しても速く解決し、3行分だけを読む。
        let full_chart = Chart {
            sheet: 0,
            kind: ChartKind::Line,
            title: None,
            series: vec![Series {
                name: None,
                categories: Some((0, Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, 1) })),
                values: Some((0, Area { first: Pos::new(1, 2), last: Pos::new(MAX_ROWS, 2) })),
                x_values: None,
                color: None,
            }],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::None,
            placement: Placement::default(),
        };
        let data = full_chart.resolve(&book);
        let ChartPayload::Line { category_count, series, .. } = data.payload else {
            panic!("expected line");
        };
        assert_eq!(category_count, 3);
        assert_eq!(series[0].points[0].y, None);
        assert_eq!(series[0].points[1].y, Some(10.0));
        assert_eq!(series[0].points[2].y, Some(20.0));
    }

    #[test]
    fn resolve_treats_empty_text_error_and_non_finite_as_gaps() {
        let book = make_book(&[
            (1, 1, Content::Number(10.0)),
            // (2, 1) は空
            (3, 1, Content::Text("文字".into())),
            (4, 1, Content::Error(ErrorKind::Div)),
            (5, 1, Content::Bool(true)),
            (6, 1, Content::Number(f64::NAN)),
            (7, 1, Content::Number(f64::INFINITY)),
            (8, 1, Content::Number(25.0)),
        ]);
        let chart = Chart {
            sheet: 0,
            kind: ChartKind::Line,
            title: None,
            series: vec![Series {
                name: Some(SeriesName::Text("テスト".into())),
                categories: None,
                values: Some((0, Area { first: Pos::new(1, 1), last: Pos::new(8, 1) })),
                x_values: None,
                color: None,
            }],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::None,
            placement: Placement::default(),
        };
        let data = chart.resolve(&book);
        assert!(data.empty_reason.is_none());
        let ChartPayload::Line { series, .. } = data.payload else { panic!("expected line") };
        let ys: Vec<Option<f64>> = series[0].points.iter().map(|p| p.y).collect();
        assert_eq!(ys, vec![Some(10.0), None, None, None, None, None, None, Some(25.0)]);
    }

    #[test]
    fn line_decimation_keeps_min_and_max_for_100k_points() {
        let count = 100_000usize;
        let book = Book::load_rows("Sheet1", 1, {
            let mut i = 0usize;
            move |row| {
                if i >= count {
                    return false;
                }
                let val = if i == 54_321 {
                    999.0
                } else if i == 77_777 {
                    -888.0
                } else {
                    (i % 100) as f64
                };
                row.push(Cell::from(Content::Number(val)));
                i += 1;
                true
            }
        })
        .unwrap();

        let chart = Chart {
            sheet: 0,
            kind: ChartKind::Line,
            title: None,
            series: vec![Series {
                name: None,
                categories: None,
                values: Some((0, Area { first: Pos::new(1, 1), last: Pos::new(count as u32, 1) })),
                x_values: None,
                color: None,
            }],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::None,
            placement: Placement::default(),
        };
        let data = chart.resolve_with_limit(&book, 1_000);
        assert!(data.decimated);
        let ChartPayload::Line { category_count, series, .. } = data.payload else {
            panic!("expected line");
        };
        assert_eq!(category_count, count);
        assert!(series[0].points.len() <= 1_000);
        let has_peak = series[0].points.iter().any(|p| p.y == Some(999.0));
        let has_trough = series[0].points.iter().any(|p| p.y == Some(-888.0));
        assert!(has_peak && has_trough);
    }

    #[test]
    fn axis_scale_handles_edge_cases() {
        let auto = AxisSpec::default();

        // 0 のみ
        let zeros = compute_axis_scale(Some(0.0), Some(0.0), &auto, true);
        assert!(zeros.min < zeros.max && zeros.step > 0.0 && zeros.ticks.len() >= 2);

        // すべて同じ正の値（点1つ含む）
        let same_pos = compute_axis_scale(Some(42.0), Some(42.0), &auto, false);
        assert!(same_pos.min < 42.0 && same_pos.max > 42.0 && same_pos.step > 0.0);

        // すべて負の値
        let all_neg = compute_axis_scale(Some(-80.0), Some(-20.0), &auto, true);
        assert!(all_neg.min <= -80.0 && all_neg.max >= 0.0 && all_neg.step > 0.0);
        assert!(all_neg.ticks.contains(&0.0));

        // すべて同じ負の値
        let same_neg = compute_axis_scale(Some(-5.0), Some(-5.0), &auto, true);
        assert!(same_neg.min <= -5.0 && same_neg.max >= 0.0);

        // 手動の逆向き指定・NaN 指定でも壊れない
        let bad_manual =
            AxisSpec { title: None, min: Some(100.0), max: Some(10.0), gridlines: true };
        let fixed = compute_axis_scale(Some(20.0), Some(30.0), &bad_manual, false);
        assert_eq!((fixed.min, fixed.max), (10.0, 100.0));

        let nan_manual = AxisSpec {
            title: None,
            min: Some(f64::NAN),
            max: Some(f64::INFINITY),
            gridlines: true,
        };
        let safe = compute_axis_scale(Some(1.0), Some(9.0), &nan_manual, false);
        assert!(safe.min.is_finite() && safe.max.is_finite() && safe.min < safe.max);

        // 1・2・5 × 10^n の確認
        for (a, b) in [(0.0, 73.0), (-3.7, 14.2), (1000.0, 2600.0), (0.001, 0.008)] {
            let scale = compute_axis_scale(Some(a), Some(b), &auto, false);
            let exp = scale.step.log10().floor();
            let norm = (scale.step / 10f64.powf(exp)).round();
            assert!(matches!(norm as i64, 1 | 2 | 5 | 10), "step={} norm={}", scale.step, norm);
        }
    }

    #[test]
    fn stacked_and_percent_bars_compute_segments() {
        let book = make_book(&[
            (1, 1, Content::Number(20.0)),
            (1, 2, Content::Number(60.0)),
            (2, 1, Content::Number(30.0)),
            (2, 2, Content::Number(-10.0)),
            (3, 1, Content::Number(0.0)),
            (3, 2, Content::Number(0.0)),
        ]);
        let make = |mode| Chart {
            sheet: 0,
            kind: ChartKind::Column(mode),
            title: None,
            series: vec![
                Series {
                    values: Some((0, Area { first: Pos::new(1, 1), last: Pos::new(3, 1) })),
                    ..Series::default()
                },
                Series {
                    values: Some((0, Area { first: Pos::new(1, 2), last: Pos::new(3, 2) })),
                    ..Series::default()
                },
            ],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::Bottom,
            placement: Placement::default(),
        };

        let stacked = make(StackMode::Stacked).resolve(&book);
        let ChartPayload::Column { series, .. } = stacked.payload else { panic!("expected col") };
        assert_eq!(series[0].segments[0], Some(BarSegment { start: 0.0, end: 20.0 }));
        assert_eq!(series[1].segments[0], Some(BarSegment { start: 20.0, end: 80.0 }));
        assert_eq!(series[1].segments[1], Some(BarSegment { start: -10.0, end: 0.0 }));

        let percent = make(StackMode::Percent).resolve(&book);
        let ChartPayload::Column { series, .. } = percent.payload else { panic!("expected col") };
        assert_eq!(series[0].segments[0], Some(BarSegment { start: 0.0, end: 0.25 }));
        assert_eq!(series[1].segments[0], Some(BarSegment { start: 0.25, end: 1.0 }));
        assert_eq!(series[0].segments[1], Some(BarSegment { start: 0.0, end: 0.75 }));
        assert_eq!(series[1].segments[1], Some(BarSegment { start: -0.25, end: 0.0 }));
        // 合計 0 の項目でも NaN にならない。
        assert_eq!(series[0].segments[2], Some(BarSegment { start: 0.0, end: 0.0 }));
    }

    #[test]
    fn pie_handles_negative_values_and_zero_sum_with_reasons() {
        let pie_chart = Chart {
            sheet: 0,
            kind: ChartKind::Pie,
            title: None,
            series: vec![Series {
                categories: Some((0, Area { first: Pos::new(1, 1), last: Pos::new(3, 1) })),
                values: Some((0, Area { first: Pos::new(1, 2), last: Pos::new(3, 2) })),
                ..Series::default()
            }],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::Right,
            placement: Placement::default(),
        };

        // 負の値が混ざる場合は負を除いて理由を返す。
        let mixed = make_book(&[
            (1, 1, Content::Text("A".into())),
            (1, 2, Content::Number(30.0)),
            (2, 1, Content::Text("B".into())),
            (2, 2, Content::Number(-10.0)),
            (3, 1, Content::Text("C".into())),
            (3, 2, Content::Number(70.0)),
        ]);
        let data = pie_chart.resolve(&mixed);
        assert!(data.empty_reason.is_none());
        let ChartPayload::Pie(pie) = data.payload else { panic!("expected pie") };
        assert_eq!(pie.excluded_negative, 1);
        assert!(pie.notice.is_some());
        assert_eq!(pie.slices.len(), 2);
        assert!((pie.slices[0].ratio - 0.3).abs() < 1e-9);
        assert!((pie.slices[1].ratio - 0.7).abs() < 1e-9);

        // 合計 0 の場合は理由付きで空。
        let zero_sum = make_book(&[(1, 2, Content::Number(0.0)), (2, 2, Content::Number(0.0))]);
        let data = pie_chart.resolve(&zero_sum);
        assert!(data.empty_reason.as_deref().is_some_and(|s| s.contains("合計が 0")));

        // 負の値のみの場合も理由付きで空。
        let only_neg = make_book(&[(1, 2, Content::Number(-5.0)), (2, 2, Content::Number(-3.0))]);
        let data = pie_chart.resolve(&only_neg);
        assert!(data.empty_reason.as_deref().is_some_and(|s| s.contains("負の値")));
    }

    #[test]
    fn tracks_line_and_sheet_edits() {
        let mut chart = Chart {
            sheet: 1,
            kind: ChartKind::Scatter,
            title: None,
            series: vec![Series {
                name: Some(SeriesName::Cell(0, Pos::new(1, 2))),
                categories: None,
                x_values: Some((0, Area { first: Pos::new(2, 1), last: Pos::new(5, 1) })),
                values: Some((0, Area { first: Pos::new(2, 2), last: Pos::new(5, 2) })),
                color: None,
            }],
            x_axis: AxisSpec::default(),
            y_axis: AxisSpec::default(),
            legend: LegendPosition::None,
            placement: Placement { anchor: Pos::new(3, 4), ..Placement::default() },
        };

        // 別シート（0）の2行目に3行挿入。
        chart.insert_lines(0, Axis::Rows, 2, 3);
        assert_eq!(chart.placement.anchor, Pos::new(3, 4));
        assert_eq!(chart.series[0].name, Some(SeriesName::Cell(0, Pos::new(1, 2))));
        assert_eq!(
            chart.series[0].values,
            Some((0, Area { first: Pos::new(5, 2), last: Pos::new(8, 2) }))
        );

        // シート0の行5〜6を削除すると縮む。
        chart.delete_lines(0, Axis::Rows, 5, 2);
        assert_eq!(
            chart.series[0].values,
            Some((0, Area { first: Pos::new(5, 2), last: Pos::new(6, 2) }))
        );

        // シート0をシート2の位置へ移動（元の並び [0, 1, 2] -> [1, 2, 0]）。
        chart.move_sheet(0, 2);
        assert_eq!(chart.sheet, 0);
        assert_eq!(chart.series[0].name, Some(SeriesName::Cell(2, Pos::new(1, 2))));
        assert_eq!(
            chart.series[0].values,
            Some((2, Area { first: Pos::new(5, 2), last: Pos::new(6, 2) }))
        );

        // 参照先シート（現在2）を削除すると、グラフ自体は残り参照だけ None になる。
        assert!(chart.delete_sheet(2));
        assert_eq!(chart.series[0].name, None);
        assert_eq!(chart.series[0].values, None);

        // グラフ自身のシート（現在0）を削除すると false。
        assert!(!chart.delete_sheet(0));
    }

    #[test]
    fn scatter_pairs_finite_values_and_reports_empty() {
        let book = make_book(&[
            (1, 1, Content::Text("X".into())),
            (1, 2, Content::Text("Y".into())),
            (2, 1, Content::Number(1.0)),
            (2, 2, Content::Number(10.0)),
            (3, 1, Content::Text("文字".into())),
            (3, 2, Content::Number(20.0)),
            (4, 1, Content::Number(3.0)),
            (4, 2, Content::Error(ErrorKind::Na)),
            (5, 1, Content::Number(4.0)),
            (5, 2, Content::Number(40.0)),
        ]);
        let area = Area { first: Pos::new(1, 1), last: Pos::new(5, 2) };
        let chart = suggest(&book, 0, area, ChartKind::Scatter);
        assert_eq!(chart.x_axis.title.as_deref(), Some("X"));
        let data = chart.resolve(&book);
        assert!(data.empty_reason.is_none());
        let ChartPayload::Scatter { series, .. } = data.payload else {
            panic!("expected scatter");
        };
        assert_eq!(series[0].points, vec![(1.0, 10.0), (4.0, 40.0)]);

        // 空のブックから提案すると理由付きで空になる。
        let empty_book = Book::new();
        let empty = suggest(&empty_book, 0, area, ChartKind::Scatter).resolve(&empty_book);
        assert!(empty.empty_reason.is_some());
    }
}
