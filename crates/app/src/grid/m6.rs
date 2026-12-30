//! M6 の状態機械（グラフの挿入・選択・移動・大きさの変更・編集・削除）。GPUI に依存しない。

use rust_crisp_sheet_core::chart::{
    self, AxisSpec, Chart, ChartData, ChartKind, LegendPosition, Placement, SeriesName, StackMode,
};
use rust_crisp_sheet_core::{Area, ChartId, EditError, Frozen, Pos, format};

use crate::grid::document::Document;
use crate::grid::geometry::{
    COL_HEADER_HEIGHT, HiddenIndex, ROW_HEADER_WIDTH, ScrollState, SheetSizes,
};
use crate::grid::m4::{SidePanel, detect_table_area};
use crate::grid::m5::FIELDS;
use crate::grid::state::WorkspaceState;

pub const TITLE: usize = 0;
pub const DATA: usize = 1;
pub const X_TITLE: usize = 2;
pub const Y_TITLE: usize = 3;
pub const MIN: usize = 4;
pub const MAX: usize = 5;

/// グラフの、いちばん小さい大きさ。
pub const SMALLEST: (f64, f64) = (140., 100.);
/// 大きさを変えるときに、つかめる縁の幅。
pub const EDGE: f32 = 7.;

pub const KINDS: [(&str, ChartKind); 5] = [
    ("縦棒", ChartKind::Column(StackMode::Clustered)),
    ("横棒", ChartKind::Bar(StackMode::Clustered)),
    ("折れ線", ChartKind::Line),
    ("円", ChartKind::Pie),
    ("散布図", ChartKind::Scatter),
];

pub const STACKS: [(&str, StackMode); 3] = [
    ("並べる", StackMode::Clustered),
    ("積み上げ", StackMode::Stacked),
    ("割合", StackMode::Percent),
];

pub const LEGENDS: [(&str, LegendPosition); 5] = [
    ("なし", LegendPosition::None),
    ("上", LegendPosition::Top),
    ("下", LegendPosition::Bottom),
    ("左", LegendPosition::Left),
    ("右", LegendPosition::Right),
];

/// 並べ方の違いを除いて、同じ種類か。
pub fn same_kind(a: ChartKind, b: ChartKind) -> bool {
    std::mem::discriminant(&a) == std::mem::discriminant(&b)
}

/// シートの左上からの、グラフの場所と大きさ（px）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// つかんだ所。すべて `false` なら、全体を動かす。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grip {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Grip {
    /// グラフの中の場所から決める。
    pub fn at(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { left: x < EDGE, right: x >= width - EDGE, top: y < EDGE, bottom: y >= height - EDGE }
    }

    pub fn is_move(self) -> bool {
        self == Self::default()
    }
}

impl ChartBox {
    pub fn of(place: &Placement, sizes: &SheetSizes, hidden: &HiddenIndex) -> Self {
        // 隠れた行と列の中のずれは、画面に出ない。
        let inside_x = place.offset_x.min(sizes.col_width(place.anchor.column));
        let inside_y = if hidden.contains(place.anchor.row) {
            0.
        } else {
            place.offset_y.min(sizes.row_height(place.anchor.row))
        };
        Self {
            x: sizes.col_offset(place.anchor.column) + f64::from(inside_x),
            y: sizes.row_offset_visible(place.anchor.row, hidden) + f64::from(inside_y),
            width: f64::from(place.width),
            height: f64::from(place.height),
        }
    }

    pub fn placement(self, sizes: &SheetSizes, hidden: &HiddenIndex) -> Placement {
        let column = sizes.col_at_offset(self.x);
        let row = sizes.row_at_offset_visible(self.y, 1, hidden);
        Placement {
            anchor: Pos::new(row, column),
            offset_x: (self.x - sizes.col_offset(column)).max(0.) as f32,
            offset_y: (self.y - sizes.row_offset_visible(row, hidden)).max(0.) as f32,
            width: self.width as f32,
            height: self.height as f32,
        }
    }

    /// つかんだ所を動かした後の場所。シートの左上からは、はみ出さない。
    pub fn dragged(self, grip: Grip, dx: f64, dy: f64, least: (f64, f64)) -> Self {
        let mut to = self;
        if grip.is_move() {
            to.x = (self.x + dx).max(0.);
            to.y = (self.y + dy).max(0.);
            return to;
        }
        if grip.left {
            to.x = (self.x + dx).clamp(0., (self.x + self.width - least.0).max(0.));
            to.width = self.x + self.width - to.x;
        } else if grip.right {
            to.width = (self.width + dx).max(least.0);
        }
        if grip.top {
            to.y = (self.y + dy).clamp(0., (self.y + self.height - least.1).max(0.));
            to.height = self.y + self.height - to.y;
        } else if grip.bottom {
            to.height = (self.height + dy).max(least.1);
        }
        to
    }

    /// 表の部品の左上からの場所と、固定した枠の中にあるか（列、行）。
    pub fn on_screen(
        self,
        sizes: &SheetSizes,
        scroll: ScrollState,
        frozen: Frozen,
        hidden: &HiddenIndex,
    ) -> (f32, f32, (bool, bool)) {
        let fixed = (
            frozen.columns > 0 && self.x < sizes.col_offset(frozen.columns + 1),
            frozen.rows > 0 && self.y < sizes.row_offset_visible(frozen.rows + 1, hidden),
        );
        let x = if fixed.0 { self.x } else { self.x - scroll.x };
        let y = if fixed.1 { self.y } else { self.y - scroll.y };
        (ROW_HEADER_WIDTH + x as f32, COL_HEADER_HEIGHT + y as f32, fixed)
    }
}

/// 描くために読んだグラフ。版が同じ間は使い回し、保存中は直前のものを使う。
#[derive(Debug, Default)]
pub struct ChartCache {
    key: Option<(u64, usize, u64)>,
    pub items: Vec<(ChartId, Chart, ChartData)>,
}

impl ChartCache {
    pub fn update(&mut self, doc: &Document) {
        let place = (doc.id, doc.active_sheet);
        let read = doc.read_book(|book| {
            let key = (place.0, place.1, book.revision());
            if self.key != Some(key) {
                self.key = Some(key);
                self.items = book
                    .sheet_charts(place.1)
                    .map(|entry| (entry.id, entry.chart.clone(), entry.chart.resolve(book)))
                    .collect();
            }
        });
        if read.is_none() && self.key.is_none_or(|(doc, sheet, _)| (doc, sheet) != place) {
            self.key = None;
            self.items.clear();
        }
    }
}

/// 値の軸。横棒では、横の軸。
pub fn value_axis(chart: &Chart) -> &AxisSpec {
    if matches!(chart.kind, ChartKind::Bar(_)) { &chart.x_axis } else { &chart.y_axis }
}

fn value_axis_mut(chart: &mut Chart) -> &mut AxisSpec {
    if matches!(chart.kind, ChartKind::Bar(_)) { &mut chart.x_axis } else { &mut chart.y_axis }
}

/// 系列が使っている範囲を、すべて含む1つの範囲。シートが分かれていれば `None`。
fn data_area(chart: &Chart) -> Option<(usize, Area)> {
    let mut found: Option<(usize, Area)> = None;
    for series in &chart.series {
        let name = match &series.name {
            Some(SeriesName::Cell(sheet, at)) => Some((*sheet, Area::cell(*at))),
            _ => None,
        };
        for (sheet, area) in
            [name, series.categories, series.values, series.x_values].into_iter().flatten()
        {
            found = Some(match found {
                None => (sheet, area),
                Some((other, _)) if other != sheet => return None,
                Some((_, all)) => (
                    sheet,
                    Area {
                        first: Pos::new(
                            all.first.row.min(area.first.row),
                            all.first.column.min(area.first.column),
                        ),
                        last: Pos::new(
                            all.last.row.max(area.last.row),
                            all.last.column.max(area.last.column),
                        ),
                    },
                ),
            });
        }
    }
    found
}

fn text(field: &str) -> Option<String> {
    let field = field.trim();
    (!field.is_empty()).then(|| field.to_owned())
}

fn limit(field: &str) -> Result<Option<f64>, String> {
    let Some(text) = text(field) else { return Ok(None) };
    match rust_crisp_sheet_core::input::interpret(&text, rust_crisp_sheet_core::ColumnKind::Auto) {
        rust_crisp_sheet_core::input::Input::Number { value, .. } => Ok(Some(value)),
        _ => Err("軸の最小値と最大値は、数で入れてください".to_owned()),
    }
}

impl WorkspaceState {
    pub fn selected_chart(&self) -> Option<Chart> {
        let id = self.selected_chart?;
        self.doc().read_book(|b| b.chart(id).cloned()).flatten()
    }

    /// グラフを選ぶ。`None` なら、選ぶのをやめる。
    pub fn select_chart(&mut self, id: Option<ChartId>) {
        self.selected_figure = None;
        if self.selected_chart == id {
            return;
        }
        self.selected_chart = id;
        if self.side_panel == Some(SidePanel::Chart) {
            if id.is_some() {
                self.load_chart();
            } else {
                self.side_panel = None;
            }
        }
    }

    pub fn open_chart_panel(&mut self) {
        if self.selected_chart().is_some() {
            self.side_panel = Some(SidePanel::Chart);
            self.load_chart();
        }
    }

    /// 選んだグラフの内容を、入力欄に入れる。
    pub fn load_chart(&mut self) {
        let Some(chart) = self.selected_chart() else { return };
        let mut fields = <[String; FIELDS]>::default();
        let number = |n: Option<f64>| n.map(format::plain).unwrap_or_default();
        fields[TITLE] = chart.title.clone().unwrap_or_default();
        fields[DATA] = data_area(&chart).map(|(_, area)| area.to_string()).unwrap_or_default();
        fields[X_TITLE] = chart.x_axis.title.clone().unwrap_or_default();
        fields[Y_TITLE] = chart.y_axis.title.clone().unwrap_or_default();
        fields[MIN] = number(value_axis(&chart).min);
        fields[MAX] = number(value_axis(&chart).max);
        self.chart_error = None;
        self.fields = fields;
        self.fields_loaded = true;
    }

    /// 選んでいる範囲からグラフを作り、範囲の右に置く。
    pub fn insert_chart(&mut self, kind: ChartKind) -> Result<(), EditError> {
        self.commit_before_action()?;
        let (sheet, selection) = (self.doc().active_sheet, self.selection_area());
        let busy = || EditError::Engine("保存中のため変更できません".to_owned());
        let made = self.doc().read_book(|b| {
            let area = detect_table_area(b, sheet, selection);
            chart::suggest(b, sheet, area, kind)
        });
        let made = made.ok_or_else(busy)?;
        if made.series.is_empty() {
            return Err(EditError::Engine("グラフにする数のある範囲を選んでください".to_owned()));
        }
        let id = self.doc_mut().write_book(|b| b.add_chart(made)).ok_or_else(busy)??;
        self.selected_chart = Some(id);
        self.open_chart_panel();
        Ok(())
    }

    /// 選んだグラフを変える。
    pub fn change_chart(&mut self, change: impl FnOnce(&mut Chart)) -> Result<(), EditError> {
        self.commit_before_action()?;
        let (Some(id), Some(mut chart)) = (self.selected_chart, self.selected_chart()) else {
            return Ok(());
        };
        change(&mut chart);
        self.doc_mut()
            .write_book(|b| {
                if b.chart(id) == Some(&chart) { Ok(()) } else { b.update_chart(id, chart) }
            })
            .unwrap_or_else(|| Err(EditError::Engine("保存中のため変更できません".to_owned())))
    }

    pub fn set_chart_kind(&mut self, kind: ChartKind) -> Result<(), EditError> {
        let Some(old) = self.selected_chart() else { return Ok(()) };
        // 散布図は横の値の持ち方が違うので、同じ範囲から作り直す。
        let scatter = |kind| matches!(kind, ChartKind::Scatter);
        let series = (scatter(old.kind) != scatter(kind))
            .then(|| data_area(&old))
            .flatten()
            .and_then(|(sheet, area)| {
                self.doc().read_book(|b| chart::suggest(b, sheet, area, kind).series)
            })
            .filter(|series| !series.is_empty());
        let result = self.change_chart(|chart| {
            let bar = |kind| matches!(kind, ChartKind::Bar(_));
            if bar(chart.kind) != bar(kind) {
                std::mem::swap(&mut chart.x_axis, &mut chart.y_axis);
            }
            chart.kind = kind;
            if let Some(series) = series {
                chart.series = series;
            }
        });
        self.load_chart();
        result
    }

    /// 入力欄の題・範囲・軸を、グラフに入れる。
    pub fn apply_chart(&mut self) -> Result<(), String> {
        let done = self.try_apply_chart();
        match &done {
            Ok(()) => self.load_chart(),
            Err(error) => self.chart_error = Some(error.clone()),
        }
        done
    }

    fn try_apply_chart(&mut self) -> Result<(), String> {
        let Some(old) = self.selected_chart() else { return Ok(()) };
        let fields = self.fields.clone();
        let (min, max) = (limit(&fields[MIN])?, limit(&fields[MAX])?);
        if let (Some(min), Some(max)) = (min, max)
            && min >= max
        {
            return Err("軸の最大値は、最小値より大きくしてください".to_owned());
        }
        let now = data_area(&old);
        let mut series = None;
        if let Some(wanted) = text(&fields[DATA])
            && now.is_none_or(|(_, area)| area.to_string() != wanted)
        {
            let area = Area::parse(&wanted)
                .ok_or_else(|| "データの範囲は A1:C5 のように入れてください".to_owned())?;
            let sheet = now.map_or(old.sheet, |(sheet, _)| sheet);
            let found = self
                .doc()
                .read_book(|b| chart::suggest(b, sheet, area, old.kind).series)
                .ok_or_else(|| "保存中のため変更できません".to_owned())?;
            if found.is_empty() {
                return Err("その範囲には、グラフにする数がありません".to_owned());
            }
            series = Some(found);
        }
        self.change_chart(|chart| {
            chart.title = text(&fields[TITLE]);
            chart.x_axis.title = text(&fields[X_TITLE]);
            chart.y_axis.title = text(&fields[Y_TITLE]);
            let axis = value_axis_mut(chart);
            (axis.min, axis.max) = (min, max);
            if let Some(mut series) = series {
                // 選んだ色は、同じ順番の系列に引き継ぐ。
                for (new, old) in series.iter_mut().zip(&chart.series) {
                    new.color = old.color;
                }
                chart.series = series;
            }
        })
        .map_err(|error| error.to_string())
    }

    pub fn toggle_chart_gridlines(&mut self) -> Result<(), EditError> {
        self.change_chart(|chart| {
            let axis = value_axis_mut(chart);
            axis.gridlines = !axis.gridlines;
        })
    }

    /// 選んだグラフを消す。選んでいなければ `false`。
    pub fn remove_chart(&mut self) -> Result<bool, EditError> {
        let Some(id) = self.selected_chart else { return Ok(false) };
        self.commit_before_action()?;
        let done = self
            .doc_mut()
            .write_book(|b| b.remove_chart(id).map(|_| ()))
            .unwrap_or_else(|| Err(EditError::Engine("保存中のため変更できません".to_owned())));
        done?;
        self.select_chart(None);
        Ok(true)
    }

    /// 動かし終えたグラフの場所を、1回の操作として入れる。
    pub fn drop_chart(&mut self) -> Result<(), EditError> {
        let Some((id, place)) = self.chart_preview.take() else { return Ok(()) };
        let placement = place.placement(&self.doc().sheet_view().sizes, self.hidden_index());
        self.select_chart(Some(id));
        self.change_chart(|chart| chart.placement = placement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sales() -> WorkspaceState {
        let mut ws = WorkspaceState::new();
        ws.doc_mut().write_book(|b| {
            for (row, line) in
                [["月", "売上", "費用"], ["1月", "10", "4"], ["2月", "20", "9"]].iter().enumerate()
            {
                for (column, text) in line.iter().enumerate() {
                    b.type_text(0, Pos::new(row as u32 + 1, column as u32 + 1), text).unwrap();
                }
            }
        });
        ws
    }

    #[test]
    fn chart_is_inserted_edited_moved_and_removed() {
        let mut ws = sales();
        assert!(WorkspaceState::new().insert_chart(ChartKind::Line).is_err());
        ws.insert_chart(KINDS[0].1).unwrap();
        assert_eq!(ws.side_panel, Some(SidePanel::Chart));
        assert_eq!(ws.fields[DATA], "A1:C3");
        assert_eq!(ws.selected_chart().unwrap().series.len(), 2);

        ws.fields[TITLE] = "月ごとの売上".to_owned();
        ws.fields[DATA] = "A1:B3".to_owned();
        ws.fields[MAX] = "50".to_owned();
        ws.apply_chart().unwrap();
        let chart = ws.selected_chart().unwrap();
        assert_eq!((chart.title.as_deref(), chart.series.len()), (Some("月ごとの売上"), 1));
        assert_eq!(chart.y_axis.max, Some(50.));

        ws.fields[MIN] = "60".to_owned();
        assert!(ws.apply_chart().is_err() && ws.chart_error.is_some());
        ws.load_chart();

        // 横棒にすると、値の軸の設定も横に移る。
        ws.set_chart_kind(ChartKind::Bar(StackMode::Stacked)).unwrap();
        assert_eq!(ws.selected_chart().unwrap().x_axis.max, Some(50.));
        ws.set_chart_kind(ChartKind::Scatter).unwrap();
        assert!(ws.selected_chart().unwrap().series[0].x_values.is_some());

        let id = ws.selected_chart.unwrap();
        let place = ChartBox { x: 200., y: 100., width: 300., height: 200. };
        ws.chart_preview = Some((id, place));
        ws.drop_chart().unwrap();
        let now = ws.selected_chart().unwrap().placement;
        let sizes = ws.doc().sheet_view().sizes.clone();
        assert_eq!(ChartBox::of(&now, &sizes, ws.hidden_index()), place);
        ws.undo().unwrap();
        assert_ne!(ws.selected_chart().unwrap().placement, now);

        assert!(ws.remove_chart().unwrap());
        assert_eq!((ws.selected_chart, ws.side_panel), (None, None));
        ws.undo().unwrap();
        assert_eq!(ws.doc().read_book(|b| b.charts().len()), Some(1));
    }

    #[test]
    fn dragging_keeps_the_chart_on_the_sheet_and_above_the_minimum() {
        let start = ChartBox { x: 50., y: 40., width: 300., height: 200. };
        let moved = start.dragged(Grip::default(), -500., 10., SMALLEST);
        assert_eq!((moved.x, moved.y, moved.width), (0., 50., 300.));
        let grip = Grip { left: true, top: true, ..Grip::default() };
        let shrunk = start.dragged(grip, 900., 900., SMALLEST);
        assert_eq!((shrunk.width, shrunk.height), SMALLEST);
        assert_eq!(shrunk.x + shrunk.width, start.x + start.width);
        assert!(Grip::at(2., 100., 300., 200.).left && Grip::at(150., 100., 300., 200.).is_move());
    }
}
