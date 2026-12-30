//! いろいろな設定を入れた xlsx を書く。Excel で開けるかを確かめるために使う。
//! `cargo run -p rust_crisp_sheet_io --example show_settings -- <書き出すファイル>`

use std::path::Path;

use rust_crisp_sheet_core::chart::{ChartKind, StackMode, suggest};
use rust_crisp_sheet_core::condition::{
    self, Color as Tone, ColorScale, ColorStop, Compare, Condition, DataBar, Format, RuleKind,
    TextMatch, Threshold,
};
use rust_crisp_sheet_core::filter::{Condition as Wanted, Filter, NumberOp, Rule as FilterRule};
use rust_crisp_sheet_core::style::{Border, BorderKind, Color, Horizontal, StylePatch};
use rust_crisp_sheet_core::validation::{Kind, ListSource, Message, Rule, Severity};
use rust_crisp_sheet_core::{Area, Axis, Frozen, Pos};
use rust_crisp_sheet_io::{Document, Watch};

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

fn main() {
    let path = std::env::args().nth(1).expect("書き出すファイルを指定してください");
    let mut document = Document::new();
    let book = &mut document.book;
    let titles = ["品名", "東", "西", "南", "割合"];
    for (column, title) in (1..).zip(titles) {
        book.type_text(0, Pos::new(1, column), title).unwrap();
    }
    for row in 2..=9u32 {
        book.type_text(0, Pos::new(row, 1), &format!("品目{row}")).unwrap();
        for column in 2..=4 {
            let number = i64::from(row * 37 % 23 * column) - 20;
            book.type_text(0, Pos::new(row, column), &number.to_string()).unwrap();
        }
        book.type_text(0, Pos::new(row, 5), &format!("=B{row}/C{row}")).unwrap();
    }
    let head = StylePatch {
        bold: Some(true),
        fill: Some(Some(Color::new(221, 235, 247))),
        horizontal: Some(Horizontal::Center),
        border_bottom: Some(Border::new(BorderKind::Medium, None)),
        ..Default::default()
    };
    book.apply_style(0, area("A1:E1"), &head).unwrap();
    let mut sizes = book.sizes(0).clone();
    sizes.set_col_width(1, 140.);
    sizes.set_row_height(1, 40.);
    sizes.set_hidden(Axis::Columns, 7, 7, true);
    book.set_sizes(0, "大きさ", sizes).unwrap();
    book.merge_cells(0, area("A12:C13")).unwrap();
    book.set_frozen(0, Frozen::new(1, 1)).unwrap();
    let mut filter = Filter::new(area("A1:E9")).unwrap();
    let first = FilterRule::Number(NumberOp::Greater, -15.);
    filter.set_condition(2, Wanted::Custom { first, second: None });
    book.set_filter(0, Some(filter)).unwrap();

    let red = Tone { r: 192, g: 0, b: 0 };
    let green = Tone { r: 99, g: 190, b: 123 };
    let format = Format { text: Some(red), bold: Some(true), ..Default::default() };
    let stop = |threshold, color| ColorStop { threshold, color };
    let text = Condition::Text { op: TextMatch::EndsWith, query: "3".into() };
    let negative_color = Some(red);
    let (min, max) = (Threshold::Auto, Threshold::Auto);
    let less = Condition::Compare { op: Compare::LessThan, first: 0., second: None };
    let kinds = [
        ("B2:B9", RuleKind::Format { condition: less, format: format.clone() }),
        ("A2:A9", RuleKind::Format { condition: text, format }),
        ("C2:C9", RuleKind::DataBar(DataBar { min, max, color: green, negative_color })),
        (
            "D2:D9",
            RuleKind::ColorScale(ColorScale {
                min: stop(Threshold::Min, red),
                mid: Some(stop(Threshold::Percentile(50.), Tone { r: 255, g: 235, b: 132 })),
                max: stop(Threshold::Max, green),
            }),
        ),
    ];
    for (priority, (areas, kind)) in (1..).zip(kinds) {
        let areas = vec![area(areas)];
        let rule = condition::Rule { areas, priority, stop_if_true: false, kind };
        book.add_condition(0, rule).unwrap();
    }
    let items = ListSource::Inline(vec!["はい".into(), "いいえ".into()]);
    book.set_validation(0, area("F2:F9"), Rule::new(Kind::List(items))).unwrap();
    let whole = Rule {
        error: Some(Message { title: "範囲外".into(), body: "1〜10 で\n入力".into() }),
        severity: Severity::Warning,
        ..Rule::new(Kind::Integer { op: Compare::Between, first: 1, second: Some(10) })
    };
    book.set_validation(0, area("H2:H9"), whole).unwrap();
    let kinds = [
        ChartKind::Column(StackMode::Clustered),
        ChartKind::Bar(StackMode::Stacked),
        ChartKind::Line,
        ChartKind::Pie,
        ChartKind::Scatter,
    ];
    for (index, kind) in (0..).zip(kinds) {
        let mut chart = suggest(book, 0, area("A1:D9"), kind);
        chart.title = Some(format!("グラフ{index}"));
        chart.placement.anchor = Pos::new(16 + index * 14, 2);
        book.add_chart(chart).unwrap();
    }
    document.save_as(Path::new(&path), 0, &Watch::default()).unwrap();
}
