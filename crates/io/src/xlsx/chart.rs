//! グラフの読み書き。
//!
//! アプリが描けるのは、棒・折れ線・円・散布図のうち、1種類だけのグラフ。ほかのグラフは読まずに残す。
//! 書くときは、変わったところだけを直し、アプリが知らない飾りは残す。

use std::collections::BTreeSet;

use rust_crisp_sheet_core::chart::{
    AxisSpec, Chart, ChartKind, LegendPosition, Placement, Series, SeriesName, StackMode,
};
use rust_crisp_sheet_core::format::plain;
use rust_crisp_sheet_core::{Area, Axis, Pos, Sizes};

use super::color::{Palette, from_number, hex, to_number};
use super::sheet::{read_reference, write_reference};
use super::xml::{Element, Node};

pub const CHART: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
pub const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub const SHEET_DRAWING: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
pub const RELATION: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// 1 px の長さ（EMU）。
const EMU: f32 = 9525.;

const CHART_ORDER: &[&str] = &[
    "title",
    "autoTitleDeleted",
    "pivotFmts",
    "view3D",
    "floor",
    "sideWall",
    "backWall",
    "plotArea",
    "legend",
    "plotVisOnly",
    "dispBlanksAs",
];
const SERIES_ORDER: &[&str] = &[
    "idx",
    "order",
    "tx",
    "spPr",
    "invertIfNegative",
    "pictureOptions",
    "marker",
    "explosion",
    "dPt",
    "dLbls",
    "trendline",
    "errBars",
    "cat",
    "xVal",
    "val",
    "yVal",
    "shape",
    "smooth",
    "extLst",
];
const AXIS_ORDER: &[&str] = &[
    "axId",
    "scaling",
    "delete",
    "axPos",
    "majorGridlines",
    "minorGridlines",
    "title",
    "numFmt",
    "majorTickMark",
    "minorTickMark",
    "tickLblPos",
    "spPr",
    "txPr",
    "crossAx",
];
const SCALING_ORDER: &[&str] = &["logBase", "orientation", "max", "min"];
const MARKER_ORDER: &[&str] = &["symbol", "size", "spPr"];
const FILLS: [&str; 6] = ["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"];

/// 決まった順の場所に入れる。同じ名前の要素があれば、置き換える。
fn put(parent: &mut Element, new: Element, order: &[&str]) {
    let rank = |name: &str| order.iter().position(|known| *known == name).unwrap_or(order.len());
    let wanted = rank(new.local());
    let mut at = 0;
    for (index, child) in parent.children.iter_mut().enumerate() {
        let Node::Element(child) = child else { continue };
        if child.local() == new.local() {
            *child = new;
            return;
        }
        if rank(child.local()) < wanted {
            at = index + 1;
        }
    }
    parent.children.insert(at, Node::Element(new));
}

fn push(parent: &mut Element, child: Element) {
    parent.children.push(Node::Element(child));
}

fn value(element: &Element, name: &str) -> Option<String> {
    element.child(name)?.attr("val")
}

// ---- 置き場所 ----

/// シートの行と列の大きさ。
pub struct Grid<'a> {
    pub sizes: &'a Sizes,
    pub hidden_rows: &'a BTreeSet<u32>,
}

impl Grid<'_> {
    fn size(&self, axis: Axis, line: u32) -> f32 {
        match axis {
            Axis::Columns => self.sizes.col_width(line),
            Axis::Rows if self.hidden_rows.contains(&line) => 0.,
            Axis::Rows => self.sizes.row_height(line),
        }
    }

    /// `first` の先頭から、`last` の先頭までの長さ。
    fn length(&self, axis: Axis, first: u32, last: u32) -> f32 {
        (first..last.min(axis.limit() + 1)).map(|line| self.size(axis, line)).sum()
    }

    /// `line` の先頭から `length` だけ進んだところの、行か列と、その中でのずれ。
    fn walk(&self, axis: Axis, line: u32, length: f32) -> (u32, f32) {
        let (mut line, mut rest) = (line, length);
        while line < axis.limit() {
            let size = self.size(axis, line);
            if rest < size {
                break;
            }
            rest -= size;
            line += 1;
        }
        (line, rest.max(0.))
    }
}

fn read_corner(corner: &Element, grid: &Grid) -> Option<[(u32, f32); 2]> {
    let line = |axis: Axis, line: &str, offset: &str| -> Option<(u32, f32)> {
        let number: u32 = corner.child(line)?.text().trim().parse().ok()?;
        let number = number.checked_add(1).filter(|number| *number <= axis.limit())?;
        let offset = corner.child(offset).and_then(|o| o.text().trim().parse::<f32>().ok());
        // セルの大きさを超えるずれは、セルの端までと見なす決まり。
        let offset = (offset.unwrap_or(0.) / EMU).clamp(0., grid.size(axis, number));
        Some((number, offset))
    };
    Some([line(Axis::Columns, "col", "colOff")?, line(Axis::Rows, "row", "rowOff")?])
}

fn write_corner(corner: &mut Element, place: [(u32, f32); 2]) {
    let names = [["col", "colOff"], ["row", "rowOff"]];
    corner.children.clear();
    for ([line, offset], (number, rest)) in names.into_iter().zip(place) {
        for (name, value) in [(line, i64::from(number) - 1), (offset, emu(rest))] {
            let mut element = Element::new(&corner.sibling_name(name));
            element.set_text(&value.to_string());
            push(corner, element);
        }
    }
}

fn emu(px: f32) -> i64 {
    (f64::from(px) * f64::from(EMU)).round() as i64
}

pub fn read_anchor(anchor: &Element, grid: &Grid) -> Option<Placement> {
    let extent = || {
        let extent = anchor.child("ext")?;
        let size = |name| extent.attr(name)?.parse::<f32>().ok().map(|size| size / EMU);
        Some((size("cx")?, size("cy")?))
    };
    let (start, size) = match anchor.local() {
        "twoCellAnchor" => {
            let start = read_corner(anchor.child("from")?, grid)?;
            let end = read_corner(anchor.child("to")?, grid)?;
            let length = |axis, index: usize| {
                let (from, to): ((u32, f32), (u32, f32)) = (start[index], end[index]);
                grid.length(axis, from.0, to.0) + to.1 - from.1
            };
            (start, (length(Axis::Columns, 0), length(Axis::Rows, 1)))
        }
        "oneCellAnchor" => (read_corner(anchor.child("from")?, grid)?, extent()?),
        "absoluteAnchor" => {
            let place = anchor.child("pos")?;
            let line = |axis, name| {
                let length = place.attr(name)?.parse::<f32>().ok()? / EMU;
                Some(grid.walk(axis, 1, length))
            };
            ([line(Axis::Columns, "x")?, line(Axis::Rows, "y")?], extent()?)
        }
        _ => return None,
    };
    let [(column, offset_x), (row, offset_y)] = start;
    Some(Placement {
        anchor: Pos::new(row, column),
        offset_x,
        offset_y,
        width: size.0.max(1.),
        height: size.1.max(1.),
    })
}

/// 置き場所が同じか。ファイルとの換算で出る、わずかな違いは見ない。
pub fn same_place(a: &Placement, b: &Placement) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 0.6;
    a.anchor == b.anchor
        && near(a.offset_x, b.offset_x)
        && near(a.offset_y, b.offset_y)
        && near(a.width, b.width)
        && near(a.height, b.height)
}

pub fn write_anchor(anchor: &mut Element, place: &Placement, grid: &Grid) {
    // セルの大きさを超えるずれは、ファイルに書けない。
    let mut place = *place;
    place.offset_x = place.offset_x.clamp(0., grid.size(Axis::Columns, place.anchor.column));
    place.offset_y = place.offset_y.clamp(0., grid.size(Axis::Rows, place.anchor.row));
    let start = [(place.anchor.column, place.offset_x), (place.anchor.row, place.offset_y)];
    if let Some(from) = anchor.child_mut("from") {
        write_corner(from, start);
    }
    if let Some(to) = anchor.child_mut("to") {
        let end = [
            grid.walk(Axis::Columns, place.anchor.column, place.offset_x + place.width),
            grid.walk(Axis::Rows, place.anchor.row, place.offset_y + place.height),
        ];
        write_corner(to, end);
    }
    if let Some(at) = anchor.child_mut("pos") {
        let x = grid.length(Axis::Columns, 1, place.anchor.column) + place.offset_x;
        let y = grid.length(Axis::Rows, 1, place.anchor.row) + place.offset_y;
        at.set_attr("x", Some(&emu(x).to_string()));
        at.set_attr("y", Some(&emu(y).to_string()));
    }
    if let Some(size) = anchor.child_mut("ext") {
        size.set_attr("cx", Some(&emu(place.width).to_string()));
        size.set_attr("cy", Some(&emu(place.height).to_string()));
    }
}

/// 図の部品の中で、まだ使っていない番号。
pub fn next_id(root: &Element) -> u32 {
    fn highest(element: &Element) -> u32 {
        let own = (element.local() == "cNvPr").then(|| element.attr("id")?.parse().ok());
        let inner = element.elements().map(highest).max();
        own.flatten().unwrap_or(0).max(inner.unwrap_or(0))
    }
    highest(root).saturating_add(1).max(2)
}

/// 新しいグラフの置き場所。`relation` は、図の部品からグラフへのつながりの番号。
pub fn new_anchor(root: &Element, place: &Placement, grid: &Grid, relation: &str) -> Element {
    let new = |name: &str| Element::new(&root.sibling_name(name));
    let id = next_id(root).to_string();
    let mut anchor = new("oneCellAnchor");
    push(&mut anchor, new("from"));
    push(&mut anchor, new("ext"));

    let mut names = new("nvGraphicFramePr");
    push(&mut names, new("cNvPr").with("id", &id).with("name", &format!("グラフ {id}")));
    push(&mut names, new("cNvGraphicFramePr"));
    let mut transform = new("xfrm");
    push(&mut transform, Element::new("a:off").with("x", "0").with("y", "0"));
    push(&mut transform, Element::new("a:ext").with("cx", "0").with("cy", "0"));
    let mut data = Element::new("a:graphicData").with("uri", CHART);
    let chart = Element::new("c:chart").with("xmlns:c", CHART).with("xmlns:r", RELATION);
    push(&mut data, chart.with("r:id", relation));
    let mut graphic = Element::new("a:graphic");
    push(&mut graphic, data);

    let mut frame = new("graphicFrame").with("xmlns:a", DRAWING).with("macro", "");
    for part in [names, transform, graphic] {
        push(&mut frame, part);
    }
    push(&mut anchor, frame);
    push(&mut anchor, new("clientData"));
    write_anchor(&mut anchor, place, grid);
    anchor
}

/// 置き場所の中のグラフへの、つながりの番号。
pub fn chart_relation(anchor: &Element) -> Option<String> {
    let data = anchor.child("graphicFrame")?.child("graphic")?.child("graphicData")?;
    data.child("chart")?.attr_local(true, "id")
}

/// 新しい形式や、図形とまとめたものも含めて、グラフがあるか。
pub fn has_chart(element: &Element) -> bool {
    (element.local() == "graphicData" && element.attr("uri").is_some_and(|u| u.contains("chart")))
        || element.elements().any(has_chart)
}

// ---- 読み取り ----

pub struct Context<'a> {
    pub names: &'a [String],
    /// グラフを置いたシート。
    pub sheet: usize,
    pub palette: &'a Palette,
}

type Range = Option<(usize, Area)>;

/// 軸の要素の名前。横棒では、値の軸が横になる。
fn is_value_axis(axis: &Element) -> bool {
    axis.local() == "valAx"
}

/// 横の軸と縦の軸の、`plotArea` の中での番号。
fn axes_of(plot: &Element, kind: ChartKind) -> [Option<usize>; 2] {
    let list: Vec<&Element> = plot.elements().collect();
    let is_axis = |e: &Element| matches!(e.local(), "valAx" | "catAx" | "dateAx" | "serAx");
    let find = |test: &dyn Fn(&Element) -> bool| list.iter().position(|e| is_axis(e) && test(e));
    match kind {
        ChartKind::Pie => [None, None],
        ChartKind::Scatter => {
            let flat = |e: &Element| {
                value(e, "axPos").is_some_and(|side| matches!(side.as_str(), "b" | "t"))
            };
            [find(&flat), find(&|e| !flat(e))]
        }
        ChartKind::Bar(_) => [find(&is_value_axis), find(&|e| !is_value_axis(e))],
        _ => [find(&|e| !is_value_axis(e)), find(&is_value_axis)],
    }
}

fn group_of(plot: &Element) -> Option<&Element> {
    let mut groups = plot.elements().filter(|e| e.local().ends_with("Chart"));
    let group = groups.next()?;
    groups.next().is_none().then_some(group)
}

fn kind_of(group: &Element) -> Option<ChartKind> {
    let grouping = value(group, "grouping");
    Some(match group.local() {
        "barChart" => {
            let mode = match grouping.as_deref() {
                None | Some("clustered" | "standard") => StackMode::Clustered,
                Some("stacked") => StackMode::Stacked,
                Some("percentStacked") => StackMode::Percent,
                _ => return None,
            };
            let flat = value(group, "barDir").as_deref() == Some("bar");
            if flat { ChartKind::Bar(mode) } else { ChartKind::Column(mode) }
        }
        "lineChart" if matches!(grouping.as_deref(), None | Some("standard")) => ChartKind::Line,
        "pieChart" => ChartKind::Pie,
        "scatterChart" => ChartKind::Scatter,
        _ => return None,
    })
}

/// `<c:title>` の文字。
fn read_title(parent: &Element) -> Option<String> {
    let text = parent.child("title")?.child("tx")?;
    let text = match text.child("rich") {
        Some(rich) => {
            let paragraphs = rich.elements().filter(|e| e.local() == "p").map(|paragraph| {
                let runs = paragraph.elements().filter_map(|run| run.child("t"));
                runs.map(Element::text).collect::<String>()
            });
            paragraphs.collect::<Vec<_>>().join("\n")
        }
        None => text.child("strRef")?.child("strCache")?.child("pt")?.child("v")?.text(),
    };
    Some(text).filter(|text| !text.is_empty())
}

fn read_axis(axis: Option<&Element>) -> AxisSpec {
    let Some(axis) = axis else { return AxisSpec::default() };
    let limit = |name| {
        let scaling = axis.child("scaling").filter(|_| is_value_axis(axis))?;
        value(scaling, name)?.parse::<f64>().ok().filter(|n| n.is_finite())
    };
    AxisSpec {
        title: read_title(axis),
        min: limit("min"),
        max: limit("max"),
        gridlines: axis.child("majorGridlines").is_some(),
    }
}

/// 系列の色を書く場所。
fn fill_of(series: &Element, kind: ChartKind) -> Option<&Element> {
    match kind {
        ChartKind::Line => series.child("spPr")?.child("ln")?.child("solidFill"),
        ChartKind::Scatter => {
            let marker = series.child("marker").and_then(|marker| marker.child("spPr"));
            let marker = marker.and_then(|shape| shape.child("solidFill"));
            marker.or_else(|| series.child("spPr")?.child("ln")?.child("solidFill"))
        }
        _ => series.child("spPr")?.child("solidFill"),
    }
}

/// 中身が読めたら `Some`。範囲がなければ、中は `None`。
fn read_range(parent: &Element, name: &str, context: &Context) -> Option<Range> {
    let Some(source) = parent.child(name) else { return Some(None) };
    let formula = source.elements().find_map(|kind| kind.child("f"));
    let Some(formula) = formula else {
        // 値を直接書いた項目名は、見せるだけなら要らない。値そのものなら描けない。
        return (name == "cat").then_some(None);
    };
    let text = formula.text();
    if text.contains("#REF!") {
        return Some(None);
    }
    let found = read_reference(&text, context.names)?;
    Some(Some((found.sheet.unwrap_or(context.sheet), found.area)))
}

fn read_series(series: &Element, kind: ChartKind, context: &Context) -> Option<Series> {
    let name = match series.child("tx") {
        None => None,
        Some(text) => match text.child("strRef") {
            None => text.child("v").map(|v| SeriesName::Text(v.text())),
            Some(source) => {
                let formula = source.child("f").map(Element::text).unwrap_or_default();
                let cached = || {
                    let value = source.child("strCache")?.child("pt")?.child("v")?;
                    Some(SeriesName::Text(value.text()))
                };
                match read_reference(&formula, context.names) {
                    _ if formula.contains("#REF!") => None,
                    Some(found) if found.area.first == found.area.last => {
                        let sheet = found.sheet.unwrap_or(context.sheet);
                        Some(SeriesName::Cell(sheet, found.area.first))
                    }
                    _ => cached(),
                }
            }
        },
    };
    let scatter = kind == ChartKind::Scatter;
    let color = fill_of(series, kind).and_then(|fill| context.palette.read_drawing(fill));
    Some(Series {
        name,
        categories: read_range(series, "cat", context)?,
        values: read_range(series, if scatter { "yVal" } else { "val" }, context)?,
        x_values: read_range(series, "xVal", context)?,
        color: color.map(to_number),
    })
}

/// グラフの部品を読む。描けないグラフなら `None`。置き場所は、ここでは決めない。
pub fn read_chart(root: &Element, context: &Context) -> Option<Chart> {
    let chart = root.child("chart")?;
    let plot = chart.child("plotArea")?;
    let group = group_of(plot)?;
    let kind = kind_of(group)?;
    let series = group.elements().filter(|e| e.local() == "ser");
    let series = series.map(|s| read_series(s, kind, context)).collect::<Option<Vec<_>>>()?;
    let [x, y] = axes_of(plot, kind)
        .map(|index| read_axis(index.and_then(|index| plot.elements().nth(index))));
    let legend = match chart.child("legend") {
        None => LegendPosition::None,
        Some(legend) => match value(legend, "legendPos").as_deref() {
            Some("b") => LegendPosition::Bottom,
            Some("t") => LegendPosition::Top,
            Some("l") => LegendPosition::Left,
            _ => LegendPosition::Right,
        },
    };
    Some(Chart {
        sheet: context.sheet,
        kind,
        title: read_title(chart),
        series,
        x_axis: x,
        y_axis: y,
        legend,
        placement: Placement::default(),
    })
}

// ---- 書き出し ----

/// ファイルに書けない指定を除いたもの。比べるときに使う。
pub fn normal(chart: &Chart) -> Chart {
    let mut chart = chart.clone();
    chart.placement = Placement::default();
    let tidy = |text: &mut Option<String>| *text = text.take().filter(|text| !text.is_empty());
    tidy(&mut chart.title);
    let is_value = match chart.kind {
        ChartKind::Bar(_) => [true, false],
        ChartKind::Scatter => [true, true],
        _ => [false, true],
    };
    for (axis, is_value) in [&mut chart.x_axis, &mut chart.y_axis].into_iter().zip(is_value) {
        tidy(&mut axis.title);
        if !is_value {
            (axis.min, axis.max) = (None, None);
        }
        if chart.kind == ChartKind::Pie {
            *axis = AxisSpec::default();
        }
    }
    for series in &mut chart.series {
        if chart.kind == ChartKind::Scatter {
            series.categories = None;
        } else {
            series.x_values = None;
        }
    }
    chart
}

struct Writer<'a> {
    names: &'a [String],
    /// 要素の名前に付ける接頭辞。
    prefix: String,
}

impl Writer<'_> {
    fn make(&self, name: &str) -> Element {
        Element::new(&format!("{}{name}", self.prefix))
    }

    fn val(&self, name: &str, value: &str) -> Element {
        self.make(name).with("val", value)
    }

    fn reference(&self, sheet: usize, area: Area) -> String {
        write_reference(self.names.get(sheet).map(String::as_str), area)
    }

    fn title(&self, text: &str, old: Option<&Element>) -> Element {
        // 元の題があれば、最初の文字の飾りを引き継ぐ。
        let paragraph = old.and_then(|old| old.child("tx")?.child("rich")?.child("p")).cloned();
        let mut rich =
            old.and_then(|old| old.child("tx")?.child("rich")).cloned().unwrap_or_else(|| {
                let mut rich = self.make("rich").with("xmlns:a", DRAWING);
                push(&mut rich, Element::new("a:bodyPr"));
                rich
            });
        rich.retain(|child| child.local() != "p");
        for line in text.split('\n') {
            let mut new = Element::new("a:p").with("xmlns:a", DRAWING);
            let mut run = Element::new("a:r");
            if let Some(old) = &paragraph {
                new.children.extend(old.child("pPr").cloned().map(Node::Element));
                let look = old.child("r").and_then(|run| run.child("rPr"));
                run.children.extend(look.cloned().map(Node::Element));
            }
            let mut words = Element::new("a:t");
            words.set_text(line);
            push(&mut run, words);
            push(&mut new, run);
            push(&mut rich, new);
        }
        let mut title = old.cloned().unwrap_or_else(|| {
            let mut title = self.make("title");
            push(&mut title, self.val("overlay", "0"));
            title
        });
        let mut words = self.make("tx");
        push(&mut words, rich);
        put(&mut title, words, &["tx", "layout", "overlay"]);
        title
    }

    fn set_title(&self, parent: &mut Element, text: Option<&str>, order: &[&str]) {
        match text {
            Some(text) => {
                let title = self.title(text, parent.child("title"));
                put(parent, title, order);
            }
            None => parent.retain(|child| child.local() != "title"),
        }
    }

    fn change_axis(&self, axis: &mut Element, spec: &AxisSpec) {
        self.set_title(axis, spec.title.as_deref(), AXIS_ORDER);
        if !spec.gridlines {
            axis.retain(|child| child.local() != "majorGridlines");
        } else if axis.child("majorGridlines").is_none() {
            let mut fill = Element::new("a:solidFill");
            push(&mut fill, Element::new("a:srgbClr").with("val", "D9D9D9"));
            let mut line = Element::new("a:ln").with("xmlns:a", DRAWING).with("w", "9525");
            push(&mut line, fill);
            let mut shape = self.make("spPr");
            push(&mut shape, line);
            let mut grid = self.make("majorGridlines");
            push(&mut grid, shape);
            put(axis, grid, AXIS_ORDER);
        }
        if !is_value_axis(axis) {
            return;
        }
        let mut scaling = axis.child("scaling").cloned().unwrap_or_else(|| self.make("scaling"));
        for (name, limit) in [("max", spec.max), ("min", spec.min)] {
            match limit {
                Some(limit) => put(&mut scaling, self.val(name, &plain(limit)), SCALING_ORDER),
                None => scaling.retain(|child| child.local() != name),
            }
        }
        put(axis, scaling, AXIS_ORDER);
    }

    fn range(&self, name: &str, kind: &str, sheet: usize, area: Area) -> Element {
        let mut formula = self.make("f");
        formula.set_text(&self.reference(sheet, area));
        let mut source = self.make(kind);
        push(&mut source, formula);
        let mut range = self.make(name);
        push(&mut range, source);
        range
    }

    fn change_series(&self, element: &mut Element, old: &Series, new: &Series, kind: ChartKind) {
        if old.name != new.name {
            element.retain(|child| child.local() != "tx");
            let name = match &new.name {
                None => None,
                Some(SeriesName::Cell(sheet, at)) => {
                    Some(self.range("tx", "strRef", *sheet, Area::cell(*at)))
                }
                Some(SeriesName::Text(text)) => {
                    let mut words = self.make("v");
                    words.set_text(text);
                    let mut name = self.make("tx");
                    push(&mut name, words);
                    Some(name)
                }
            };
            if let Some(name) = name {
                put(element, name, SERIES_ORDER);
            }
        }
        let scatter = kind == ChartKind::Scatter;
        let ranges = [
            ("cat", "strRef", old.categories, new.categories),
            ("xVal", "numRef", old.x_values, new.x_values),
            (if scatter { "yVal" } else { "val" }, "numRef", old.values, new.values),
        ];
        for (name, source, old, new) in ranges {
            if old == new {
                continue;
            }
            element.retain(|child| child.local() != name);
            if let Some((sheet, area)) = new {
                put(element, self.range(name, source, sheet, area), SERIES_ORDER);
            }
        }
        if old.color != new.color {
            self.change_color(element, new.color, kind);
        }
    }

    fn change_color(&self, series: &mut Element, color: Option<u32>, kind: ChartKind) {
        let fill = |shape: &mut Element| {
            shape.retain(|child| !FILLS.contains(&child.local()));
            let Some(color) = color else { return };
            let code = &hex(from_number(color))[2..];
            let mut fill = Element::new("a:solidFill").with("xmlns:a", DRAWING);
            push(&mut fill, Element::new("a:srgbClr").with("val", code));
            // 塗りは、形の指定の後、線の前に置く。
            let at = shape.children.iter().rposition(|child| {
                matches!(child, Node::Element(e) if matches!(e.local(), "xfrm" | "prstGeom" | "custGeom"))
            });
            shape.children.insert(at.map_or(0, |at| at + 1), Node::Element(fill));
        };
        if kind == ChartKind::Scatter {
            let mut marker = series.child("marker").cloned().unwrap_or_else(|| self.make("marker"));
            let mut shape = marker.child("spPr").cloned().unwrap_or_else(|| self.make("spPr"));
            fill(&mut shape);
            put(&mut marker, shape, MARKER_ORDER);
            if marker.child("symbol").is_none() {
                put(&mut marker, self.val("symbol", "circle"), MARKER_ORDER);
            }
            put(series, marker, SERIES_ORDER);
            return;
        }
        let mut shape = series.child("spPr").cloned().unwrap_or_else(|| self.make("spPr"));
        if kind == ChartKind::Line {
            if shape.child("ln").is_none() {
                push(&mut shape, Element::new("a:ln").with("xmlns:a", DRAWING).with("w", "28575"));
            }
            shape.child_mut("ln").into_iter().for_each(fill);
        } else {
            fill(&mut shape);
        }
        put(series, shape, SERIES_ORDER);
    }

    fn new_series(&self, index: usize, new: &Series, kind: ChartKind) -> Element {
        let number = index.to_string();
        let mut series = self.make("ser");
        push(&mut series, self.val("idx", &number));
        push(&mut series, self.val("order", &number));
        match kind {
            ChartKind::Column(_) | ChartKind::Bar(_) => {
                push(&mut series, self.val("invertIfNegative", "0"));
            }
            ChartKind::Line => {
                let mut marker = self.make("marker");
                push(&mut marker, self.val("symbol", "none"));
                push(&mut series, marker);
                push(&mut series, self.val("smooth", "0"));
            }
            ChartKind::Scatter => {
                // 点だけを見せる。
                let mut line = Element::new("a:ln").with("xmlns:a", DRAWING).with("w", "19050");
                push(&mut line, Element::new("a:noFill"));
                let mut shape = self.make("spPr");
                push(&mut shape, line);
                push(&mut series, shape);
                push(&mut series, self.val("smooth", "0"));
            }
            ChartKind::Pie => {}
        }
        self.change_series(&mut series, &Series::default(), new, kind);
        series
    }

    fn new_plot(&self, chart: &Chart) -> Element {
        let mut plot = self.make("plotArea");
        push(&mut plot, self.make("layout"));
        let (name, flat) = match chart.kind {
            ChartKind::Column(_) => ("barChart", false),
            ChartKind::Bar(_) => ("barChart", true),
            ChartKind::Line => ("lineChart", false),
            ChartKind::Pie => ("pieChart", false),
            ChartKind::Scatter => ("scatterChart", false),
        };
        let mut group = self.make(name);
        let mut overlap = false;
        match chart.kind {
            ChartKind::Column(mode) | ChartKind::Bar(mode) => {
                push(&mut group, self.val("barDir", if flat { "bar" } else { "col" }));
                let mode = match mode {
                    StackMode::Clustered => "clustered",
                    StackMode::Stacked => "stacked",
                    StackMode::Percent => "percentStacked",
                };
                overlap = mode != "clustered";
                push(&mut group, self.val("grouping", mode));
            }
            ChartKind::Line => push(&mut group, self.val("grouping", "standard")),
            ChartKind::Scatter => push(&mut group, self.val("scatterStyle", "lineMarker")),
            ChartKind::Pie => {}
        }
        let vary = if chart.kind == ChartKind::Pie { "1" } else { "0" };
        push(&mut group, self.val("varyColors", vary));
        for (index, series) in chart.series.iter().enumerate() {
            push(&mut group, self.new_series(index, series, chart.kind));
        }
        match chart.kind {
            ChartKind::Column(_) | ChartKind::Bar(_) => {
                push(&mut group, self.val("gapWidth", "80"));
                if overlap {
                    push(&mut group, self.val("overlap", "100"));
                }
            }
            ChartKind::Line => push(&mut group, self.val("marker", "1")),
            ChartKind::Pie => push(&mut group, self.val("firstSliceAng", "0")),
            ChartKind::Scatter => {}
        }
        if chart.kind == ChartKind::Pie {
            push(&mut plot, group);
            return plot;
        }
        // 初めに項目の軸、次に値の軸。
        let ids = ["111111111", "222222222"];
        for id in ids {
            push(&mut group, self.val("axId", id));
        }
        push(&mut plot, group);
        let first = if chart.kind == ChartKind::Scatter { "valAx" } else { "catAx" };
        let (sides, specs) = if flat {
            (["l", "b"], [&chart.y_axis, &chart.x_axis])
        } else {
            (["b", "l"], [&chart.x_axis, &chart.y_axis])
        };
        for (index, name) in [first, "valAx"].into_iter().enumerate() {
            let mut axis = self.make(name);
            push(&mut axis, self.val("axId", ids[index]));
            let mut scaling = self.make("scaling");
            push(&mut scaling, self.val("orientation", "minMax"));
            push(&mut axis, scaling);
            push(&mut axis, self.val("delete", "0"));
            push(&mut axis, self.val("axPos", sides[index]));
            let format = self.make("numFmt").with("formatCode", "General");
            push(&mut axis, format.with("sourceLinked", "1"));
            push(&mut axis, self.val("majorTickMark", "none"));
            push(&mut axis, self.val("minorTickMark", "none"));
            push(&mut axis, self.val("tickLblPos", "low"));
            push(&mut axis, self.val("crossAx", ids[1 - index]));
            push(&mut axis, self.val("crosses", "autoZero"));
            self.change_axis(&mut axis, specs[index]);
            push(&mut plot, axis);
        }
        plot
    }

    fn set_legend(&self, chart: &mut Element, position: LegendPosition) {
        let side = match position {
            LegendPosition::None => {
                chart.retain(|child| child.local() != "legend");
                return;
            }
            LegendPosition::Top => "t",
            LegendPosition::Bottom => "b",
            LegendPosition::Left => "l",
            LegendPosition::Right => "r",
        };
        let mut legend = chart.child("legend").cloned().unwrap_or_else(|| {
            let mut legend = self.make("legend");
            push(&mut legend, self.val("overlay", "0"));
            legend
        });
        // 手で動かした場所は、向きを変えると合わなくなる。
        legend.retain(|child| child.local() != "layout");
        put(&mut legend, self.val("legendPos", side), &["legendPos", "legendEntry", "overlay"]);
        put(chart, legend, CHART_ORDER);
    }
}

/// `old` と違うところだけを直す。
pub fn change_chart(root: &mut Element, old: &Chart, new: &Chart, names: &[String]) {
    let prefix = root.name().split_once(':').map_or(String::new(), |(p, _)| format!("{p}:"));
    let writer = Writer { names, prefix };
    let Some(chart) = root.child_mut("chart") else { return };
    if old.title != new.title {
        writer.set_title(chart, new.title.as_deref(), CHART_ORDER);
        let deleted = if new.title.is_none() { "1" } else { "0" };
        put(chart, writer.val("autoTitleDeleted", deleted), CHART_ORDER);
    }
    if old.legend != new.legend {
        writer.set_legend(chart, new.legend);
    }
    if old.kind != new.kind || old.series.len() != new.series.len() {
        let mut plot = writer.new_plot(new);
        let look = chart.child("plotArea").and_then(|plot| plot.child("spPr")).cloned();
        plot.children.extend(look.map(Node::Element));
        put(chart, plot, CHART_ORDER);
        return;
    }
    let Some(plot) = chart.child_mut("plotArea") else { return };
    let axes = axes_of(plot, new.kind);
    let specs = [(&old.x_axis, &new.x_axis), (&old.y_axis, &new.y_axis)];
    for (index, (old, new)) in axes.into_iter().zip(specs) {
        if let Some(axis) = index.filter(|_| old != new).and_then(|i| plot.elements_mut().nth(i)) {
            writer.change_axis(axis, new);
        }
    }
    let group = plot.elements_mut().find(|e| e.local().ends_with("Chart"));
    let series = group.into_iter().flat_map(Element::elements_mut).filter(|e| e.local() == "ser");
    for (element, (old, new_series)) in series.zip(old.series.iter().zip(&new.series)) {
        if old != new_series {
            writer.change_series(element, old, new_series, new.kind);
        }
    }
}

/// 新しいグラフの部品。
pub fn new_chart(chart: &Chart, names: &[String]) -> Element {
    let writer = Writer { names, prefix: "c:".to_owned() };
    let mut root = writer.make("chartSpace").with("xmlns:c", CHART).with("xmlns:a", DRAWING);
    root.set_attr("xmlns:r", Some(RELATION));
    push(&mut root, writer.val("roundedCorners", "0"));
    let mut inner = writer.make("chart");
    writer.set_title(&mut inner, chart.title.as_deref(), CHART_ORDER);
    let deleted = if chart.title.is_none() { "1" } else { "0" };
    put(&mut inner, writer.val("autoTitleDeleted", deleted), CHART_ORDER);
    put(&mut inner, writer.new_plot(chart), CHART_ORDER);
    writer.set_legend(&mut inner, chart.legend);
    put(&mut inner, writer.val("plotVisOnly", "1"), CHART_ORDER);
    put(&mut inner, writer.val("dispBlanksAs", "gap"), CHART_ORDER);
    push(&mut root, inner);
    root
}
