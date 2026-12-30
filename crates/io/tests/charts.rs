//! グラフの往復。

mod common;

use std::io::Cursor;

use common::{names, part, sample, sample_with};
use rust_crisp_sheet_core::chart::{
    AxisSpec, Chart, ChartKind, LegendPosition, Placement, Series, SeriesName, StackMode, suggest,
};
use rust_crisp_sheet_core::{Area, Axis, Book, Pos};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

const CHART: &str = "xl/charts/chart1.xml";

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(opened: &Opened) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(&opened.book, &opened.template, out, &Watch::default()).unwrap().into_inner()
}

fn fresh() -> Opened {
    let mut book = Book::new();
    for row in 1..=6u32 {
        for column in 1..=4u32 {
            let text = match (row, column) {
                (1, _) => format!("列{column}"),
                (_, 1) => format!("項目{row}"),
                _ => (row * column).to_string(),
            };
            book.type_text(0, Pos::new(row, column), &text).unwrap();
        }
    }
    let template = Template::blank(book.first_names()).unwrap();
    Opened { book, template, notes: Vec::new() }
}

const KINDS: [ChartKind; 9] = [
    ChartKind::Column(StackMode::Clustered),
    ChartKind::Column(StackMode::Stacked),
    ChartKind::Column(StackMode::Percent),
    ChartKind::Bar(StackMode::Clustered),
    ChartKind::Bar(StackMode::Stacked),
    ChartKind::Bar(StackMode::Percent),
    ChartKind::Line,
    ChartKind::Pie,
    ChartKind::Scatter,
];

/// 置き場所は、EMU との換算で出るわずかな違いを除いて比べる。
fn charts(book: &Book) -> Vec<String> {
    let sheets = book.sheet_names().count();
    let mut lines = Vec::new();
    for sheet in 0..sheets {
        for entry in book.sheet_charts(sheet) {
            let mut chart = entry.chart.clone();
            let place = &mut chart.placement;
            // セルの大きさを超えるずれは、ファイルに書けない。
            let sizes = book.sizes(sheet);
            place.offset_x = place.offset_x.min(sizes.col_width(place.anchor.column));
            let hidden = book.hidden_rows(sheet).contains(&place.anchor.row);
            let height = if hidden { 0. } else { sizes.row_height(place.anchor.row) };
            place.offset_y = place.offset_y.min(height);
            for size in
                [&mut place.offset_x, &mut place.offset_y, &mut place.width, &mut place.height]
            {
                *size = size.round();
            }
            lines.push(format!("{chart:?}"));
        }
    }
    lines.sort();
    lines
}

#[track_caller]
fn round_trip(opened: &Opened) -> Vec<u8> {
    let bytes = write(opened);
    let mut again = load(bytes.clone());
    assert_eq!(charts(&again.book), charts(&opened.book));
    again.book.type_text(0, Pos::new(40, 9), "x").unwrap();
    let twice = load(write(&again));
    assert_eq!(charts(&twice.book), charts(&opened.book));
    bytes
}

fn rich(kind: ChartKind, sheet: usize) -> Chart {
    let has_axes = kind != ChartKind::Pie;
    let value = |title: &str| AxisSpec {
        title: has_axes.then(|| title.to_owned()),
        min: has_axes.then_some(-1.5),
        max: has_axes.then_some(40.),
        gridlines: has_axes,
    };
    let plain = || AxisSpec { title: has_axes.then(|| "項目".into()), ..AxisSpec::default() };
    let (x_axis, y_axis) = match kind {
        ChartKind::Bar(_) => (value("横"), plain()),
        ChartKind::Scatter => (value("横"), value("縦")),
        _ => (plain(), value("縦")),
    };
    let scatter = kind == ChartKind::Scatter;
    let labels = Some((sheet, area("A2:A6")));
    let series = |name, values: &str, color| Series {
        name,
        categories: labels.filter(|_| !scatter),
        values: Some((sheet, area(values))),
        x_values: labels.filter(|_| scatter),
        color,
    };
    Chart {
        sheet,
        kind,
        title: Some("売上 <&> 推移\n2行目".into()),
        series: vec![
            series(Some(SeriesName::Cell(sheet, Pos::new(1, 2))), "B2:B6", Some(0x3366CC)),
            series(Some(SeriesName::Text("手入力".into())), "C2:C6", None),
            series(None, "D2:D6", Some(0x00AA01)),
        ],
        x_axis,
        y_axis,
        legend: LegendPosition::Top,
        placement: Placement {
            anchor: Pos::new(8, 3),
            offset_x: 11.,
            offset_y: 7.,
            width: 421.,
            height: 287.,
        },
    }
}

#[test]
fn the_sample_chart_is_read_and_left_alone() {
    let mut opened = load(sample());
    let entries = opened.book.charts();
    assert_eq!(entries.len(), 1);
    let chart = &entries[0].chart;
    assert_eq!(chart.kind, ChartKind::Column(StackMode::Clustered));
    assert_eq!(chart.series[0].values, Some((0, area("D2:D6"))));
    assert_eq!(chart.series[0].name, Some(SeriesName::Cell(0, Pos::new(1, 4))));
    assert_eq!(chart.placement.anchor, Pos::new(3, 9));
    opened.book.type_text(0, Pos::new(9, 9), "1").unwrap();
    let bytes = write(&opened);
    for name in [CHART, "xl/drawings/drawing1.xml"] {
        assert_eq!(part(&bytes, name), part(&sample(), name));
    }
}

#[test]
fn every_kind_of_new_chart_survives() {
    for mut opened in [fresh(), load(sample())] {
        for kind in KINDS {
            let chart = suggest(&opened.book, 0, area("A1:D6"), kind);
            opened.book.add_chart(chart).unwrap();
            opened.book.add_chart(rich(kind, 0)).unwrap();
        }
        let new = opened.book.add_sheet().unwrap();
        opened.book.add_chart(rich(ChartKind::Line, new)).unwrap();
        let bytes = round_trip(&opened);
        let types = part(&bytes, "[Content_Types].xml");
        let count = names(&bytes).iter().filter(|name| name.starts_with("xl/charts/")).count();
        assert_eq!(types.matches("drawingml.chart+xml").count(), count);
    }
}

#[test]
fn any_chart_can_become_any_other() {
    for from in KINDS {
        let mut opened = fresh();
        let id = opened.book.add_chart(rich(from, 0)).unwrap();
        let first = load(write(&opened));
        for to in KINDS {
            opened.book.update_chart(id, rich(to, 0)).unwrap();
            // 書いたファイルを開いてから変えても、同じになる。
            let mut again = load(write(&first));
            let id = again.book.charts()[0].id;
            again.book.update_chart(id, rich(to, 0)).unwrap();
            round_trip(&again);
            assert_eq!(charts(&again.book), charts(&opened.book));
        }
    }
}

#[test]
fn small_changes_keep_the_rest_of_the_chart() {
    let extra = "<c:dLbls><c:showVal val=\"1\"/></c:dLbls>";
    let bytes = sample_with(CHART, "<c:cat>", &format!("{extra}<c:cat>"));
    let mut opened = load(bytes);
    let entry = opened.book.charts()[0].clone();
    let mut chart = entry.chart;
    chart.title = Some("題".into());
    chart.series[0].color = Some(0x112233);
    chart.series[0].values = Some((0, area("B2:B6")));
    chart.y_axis = AxisSpec { max: Some(9.), gridlines: true, ..AxisSpec::default() };
    chart.legend = LegendPosition::Left;
    chart.placement.offset_x = 5.;
    chart.placement.width = 300.;
    opened.book.update_chart(entry.id, chart.clone()).unwrap();
    let written = part(&round_trip(&opened), CHART);
    assert!(written.contains(extra), "{written}");
    // 戻すと、足したものはすべて消える。
    chart.title = None;
    chart.series[0].color = None;
    chart.y_axis = AxisSpec::default();
    chart.legend = LegendPosition::None;
    opened.book.update_chart(entry.id, chart).unwrap();
    round_trip(&opened);
}

#[test]
fn deleted_charts_leave_the_file() {
    let mut opened = load(sample());
    let id = opened.book.charts()[0].id;
    opened.book.remove_chart(id).unwrap();
    let bytes = round_trip(&opened);
    assert!(!names(&bytes).iter().any(|name| name.contains("chart")), "{:?}", names(&bytes));
    assert!(!part(&bytes, "xl/drawings/drawing1.xml").contains("graphicFrame"));
    opened.book.undo().unwrap();
    assert!(names(&write(&opened)).iter().any(|name| name == CHART));
}

#[test]
fn unknown_charts_are_counted_and_kept() {
    let bytes = sample_with(CHART, "barChart", "bar3DChart");
    let mut opened = load(bytes);
    assert!(opened.book.charts().is_empty());
    assert!(opened.notes.iter().any(|note| note.contains("グラフが1個")), "{:?}", opened.notes);
    opened.book.add_chart(rich(ChartKind::Pie, 0)).unwrap();
    let bytes = round_trip(&opened);
    assert!(part(&bytes, CHART).contains("bar3DChart"));
    assert!(part(&bytes, "xl/charts/chart2.xml").contains("pieChart"));
}

/// 行・列・シートを動かしても、グラフは同じ範囲と場所を指す。
#[test]
fn random_moves_survive_a_round_trip() {
    for seed in 0..60u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % limit
        };
        let mut opened = if seed.is_multiple_of(2) { load(sample()) } else { fresh() };
        let mut log = Vec::new();
        for _ in 0..10 {
            let book = &mut opened.book;
            let sheets = book.sheet_names().count();
            let sheet = next(sheets);
            let axis = if next(2) == 0 { Axis::Rows } else { Axis::Columns };
            let (line, kind) = (1 + next(12) as u32, next(10));
            log.push(format!("{kind} {sheet} {axis:?} {line}"));
            let chart = next(book.charts().len().max(1));
            let id = book.charts().get(chart).map(|entry| entry.id);
            let _ = match (kind, id) {
                (0 | 1, _) => book.insert(sheet, axis, line, 1).is_ok(),
                (2 | 3, _) => book.delete(sheet, axis, line, 1).is_ok(),
                (4, _) => book.add_chart(rich(KINDS[next(9)], sheet)).is_ok(),
                (5, Some(id)) => {
                    let mut chart = book.chart(id).unwrap().clone();
                    chart.placement.anchor = Pos::new(line, 1 + next(9) as u32);
                    chart.placement.width = 100. + next(500) as f32;
                    chart.legend = LegendPosition::Right;
                    book.update_chart(id, chart).is_ok()
                }
                (6, Some(id)) if next(3) == 0 => book.remove_chart(id).is_ok(),
                (7, _) => {
                    let mut sizes = book.sizes(sheet).clone();
                    sizes.set_col_width(line, 20. + next(200) as f32);
                    sizes.set_hidden(axis, line, line, next(2) == 0);
                    book.set_sizes(sheet, "大きさ", sizes).is_ok()
                }
                (8, _) => book.undo().is_ok(),
                (9, _) => book.add_sheet().is_ok() && book.move_sheet(sheets, sheet).is_ok(),
                _ => false,
            };
        }
        let again = load(write(&opened));
        for (left, right) in charts(&again.book).iter().zip(charts(&opened.book)) {
            let same = left.bytes().zip(right.bytes()).take_while(|(a, b)| a == b).count();
            let from = |text: &str| text.get(same.saturating_sub(90)..).map(str::to_owned);
            assert!(*left == right, "{seed}: {:?}\n{:?}\n{log:#?}", from(left), from(&right));
        }
        assert_eq!(again.book.charts().len(), opened.book.charts().len());
    }
}
