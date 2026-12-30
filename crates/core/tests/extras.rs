//! 書式・結合・フィルター・枠の固定・条件付き書式・入力規則・グラフと履歴の統合テスト。

use std::collections::BTreeSet;

use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS};
use rust_crisp_sheet_core::chart::{
    Chart, ChartKind, LegendPosition, Placement, Series, SeriesName, StackMode, suggest,
};
use rust_crisp_sheet_core::condition::{
    self, Color as CondColor, Compare, Condition as Cond, Format as CondFormat, Rule as CondRule,
    RuleKind,
};
use rust_crisp_sheet_core::filter::{self, Filter};
use rust_crisp_sheet_core::find;
use rust_crisp_sheet_core::load::SheetInput;
use rust_crisp_sheet_core::sizes::{DEFAULT_HEIGHT, MAX_HEIGHT};
use rust_crisp_sheet_core::sort;
use rust_crisp_sheet_core::style::{Border, BorderKind, Color, MergeError, StylePatch};
use rust_crisp_sheet_core::validation::{self, BookSource, Kind as ValKind, ListSource, Outcome};
use rust_crisp_sheet_core::{
    Area, Axis, Book, Cell, ChartEntry, Content, EditError, Frozen, MergeCellsError, Pos,
    SheetExtras, Sizes, SortExecError, Value,
};

fn pos(text: &str) -> Pos {
    Pos::parse(text).unwrap()
}

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

#[derive(Clone, Debug, PartialEq)]
struct FullSnapshot {
    revision: u64,
    sheets: Vec<SheetSnapshot>,
    charts: Vec<ChartEntry>,
}

#[derive(Clone, Debug, PartialEq)]
struct SheetSnapshot {
    name: String,
    cells: Vec<(Pos, Cell, Value)>,
    extras: SheetExtras,
}

fn full_snapshot(book: &Book) -> FullSnapshot {
    let mut sheets = Vec::new();
    for (sheet, name) in book.sheet_names().enumerate() {
        let mut cells = Vec::new();
        book.visit_rows(sheet, |row, used| {
            for item in used {
                let at = Pos::new(row, item.column);
                let value = book.value(sheet, at);
                cells.push((at, item.cell.clone(), value));
            }
            true
        });
        sheets.push(SheetSnapshot {
            name: name.to_owned(),
            cells,
            extras: book.extras(sheet).clone(),
        });
    }
    FullSnapshot { revision: book.revision(), sheets, charts: book.charts().to_vec() }
}

#[test]
fn style_and_borders_round_trip() {
    let mut book = Book::new();
    let r0 = book.revision();
    let bold = StylePatch {
        bold: Some(true),
        fill: Some(Some(Color::new(240, 240, 0))),
        ..Default::default()
    };

    // 空パッチは何も変えず、履歴も積まない。
    book.apply_style(0, area("A1:B2"), &StylePatch::default()).unwrap();
    assert_eq!(book.revision(), r0);
    assert_eq!(book.undo_label(), None);

    // 範囲外・存在しないシートはエラー。
    assert_eq!(book.apply_style(1, area("A1"), &bold), Err(EditError::NoSuchSheet));
    assert_eq!(book.apply_style(0, Area::cell(Pos::new(0, 1)), &bold), Err(EditError::OutOfRange));
    assert_eq!(book.revision(), r0);

    // 全列への書式適用と、同じ書式の再適用（無変更）。
    book.apply_style(0, area("A:A"), &bold).unwrap();
    let r1 = book.revision();
    assert_ne!(r1, r0);
    assert_eq!(book.undo_label(), Some("書式の変更"));
    assert!(book.style(0).get(Pos::new(MAX_ROWS, 1)).bold);

    book.apply_style(0, area("A:A"), &bold).unwrap();
    assert_eq!(book.revision(), r1);

    // 外枠と格子の罫線。
    let thin = Border::new(BorderKind::Thin, Some(Color::BLACK));
    let thick = Border::new(BorderKind::Thick, Some(Color::new(200, 0, 0)));
    book.set_grid_borders(0, area("B2:C3"), thin).unwrap();
    let r2 = book.revision();
    assert_eq!(book.undo_label(), Some("格子の罫線"));
    book.set_outer_border(0, area("B2:C3"), thick).unwrap();
    let r3 = book.revision();
    assert_eq!(book.undo_label(), Some("外枠の罫線"));
    assert_eq!(book.style(0).get(pos("B2")).borders.top, thick);
    assert_eq!(book.style(0).get(pos("B2")).borders.right, thin);

    // 全部戻してやり直す。
    book.undo().unwrap();
    assert_eq!(book.revision(), r2);
    assert_eq!(book.style(0).get(pos("B2")).borders.top, thin);
    book.undo().unwrap();
    assert_eq!(book.revision(), r1);
    book.undo().unwrap();
    assert_eq!(book.revision(), r0);
    assert!(book.style(0).is_empty());

    book.redo().unwrap();
    book.redo().unwrap();
    book.redo().unwrap();
    assert_eq!(book.revision(), r3);
    assert_eq!(book.style(0).get(pos("B2")).borders.top, thick);
}

#[test]
fn merge_and_unmerge_round_trip() {
    let mut book = Book::new();
    book.type_text(0, pos("A1"), "見出し").unwrap();
    book.type_text(0, pos("B1"), "10").unwrap();
    book.type_text(0, pos("A2"), "20").unwrap();
    book.type_text(0, pos("C1"), "=B1+A2").unwrap();
    assert_eq!(book.value(0, pos("C1")), Value::Number(30.0));
    let before = full_snapshot(&book);

    // 左上以外に2つ中身があるので、確認なし版は個数を返して断る。
    assert_eq!(
        book.merge_cells(0, Area { first: pos("B2"), last: pos("A1") }),
        Err(MergeCellsError::HasValues { count: 2 })
    );
    assert_eq!(full_snapshot(&book), before);

    // 承知のうえで消して結合する版。逆向き範囲でも左上（A1）が残る。
    let merged = book.merge_cells_clearing(0, Area { first: pos("B2"), last: pos("A1") }).unwrap();
    assert_eq!(merged, area("A1:B2"));
    assert_eq!(book.undo_label(), Some("セルの結合"));
    assert_eq!(book.value(0, pos("A1")), Value::Text("見出し".into()));
    assert_eq!(book.value(0, pos("B1")), Value::Empty);
    assert_eq!(book.value(0, pos("A2")), Value::Empty);
    assert_eq!(book.value(0, pos("C1")), Value::Number(0.0));
    let after_merge = full_snapshot(&book);

    // 重なる結合・1セル・範囲外は断る。
    assert_eq!(
        book.merge_cells(0, area("B2:C3")),
        Err(MergeCellsError::Merge(MergeError::Overlap(area("A1:B2"))))
    );
    assert_eq!(
        book.merge_cells(0, area("D1")),
        Err(MergeCellsError::Merge(MergeError::SingleCell))
    );
    assert_eq!(book.merge_cells(9, area("D1:E2")), Err(MergeCellsError::NoSuchSheet));
    assert_eq!(full_snapshot(&book), after_merge);

    // 1回の元に戻すで、結合の解除と消えた中身の両方が戻る。
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), before);
    book.redo().unwrap();
    assert_eq!(full_snapshot(&book), after_merge);

    // 結合がない範囲の解除は何も変えない。
    assert!(book.unmerge_cells(0, area("D1:E2")).unwrap().is_empty());
    assert_eq!(book.revision(), after_merge.revision);

    // 結合の解除と元に戻す。
    let removed = book.unmerge_cells(0, area("B2")).unwrap();
    assert_eq!(removed, vec![area("A1:B2")]);
    assert_eq!(book.undo_label(), Some("セルの結合解除"));
    assert!(book.merges(0).is_empty());
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), after_merge);

    // 1,048,576行の広い範囲でも空セルを舐めずに中身を数える。
    book.type_text(0, Pos::new(MAX_ROWS, 5), "末尾").unwrap();
    assert_eq!(
        book.merge_cells(0, Area { first: Pos::new(1, 5), last: Pos::new(MAX_ROWS, 6) }),
        Err(MergeCellsError::HasValues { count: 1 })
    );
}

#[test]
fn filter_and_frozen_round_trip() {
    let mut book = Book::new();
    for (cell, text) in [
        ("A1", "品目"),
        ("B1", "数"),
        ("A2", "りんご"),
        ("B2", "10"),
        ("A3", "みかん"),
        ("B3", "5"),
        ("A4", "りんご"),
        ("B4", "20"),
    ] {
        book.type_text(0, pos(cell), text).unwrap();
    }
    let r0 = book.revision();

    // フィルターなしでの条件設定はエラー。
    assert_eq!(
        book.set_filter_condition(0, 1, Some(filter::Condition::NotBlank)),
        Err(EditError::OutOfRange)
    );
    assert!(book.hidden_rows(0).is_empty());

    let f = Filter::new(area("A1:B4")).unwrap();
    book.set_filter(0, Some(f.clone())).unwrap();
    let r1 = book.revision();
    assert_eq!(book.undo_label(), Some("フィルターの設定"));
    // 同じフィルターを再設定しても変わらない。
    book.set_filter(0, Some(f)).unwrap();
    assert_eq!(book.revision(), r1);

    book.set_filter_condition(
        0,
        1,
        Some(filter::Condition::Values(BTreeSet::from(["りんご".into()]))),
    )
    .unwrap();
    let r2 = book.revision();
    assert_eq!(book.hidden_rows(0), BTreeSet::from([3]));
    assert_eq!(book.undo_label(), Some("フィルター条件の変更"));

    book.set_filter_condition(0, 1, None).unwrap();
    let r3 = book.revision();
    assert!(book.hidden_rows(0).is_empty());
    assert_eq!(book.undo_label(), Some("フィルター条件の解除"));

    book.clear_filter(0).unwrap();
    let r4 = book.revision();
    assert!(book.filter(0).is_none());
    assert_eq!(book.undo_label(), Some("フィルターの解除"));
    // 解除済みをもう一度解除しても変わらない。
    book.clear_filter(0).unwrap();
    assert_eq!(book.revision(), r4);

    // 枠の固定。
    assert_eq!(book.set_frozen(0, Frozen::new(MAX_ROWS + 1, 0)), Err(EditError::OutOfRange));
    assert_eq!(book.set_frozen(0, Frozen::new(0, MAX_COLUMNS + 1)), Err(EditError::OutOfRange));
    book.set_frozen(0, Frozen::new(1, 2)).unwrap();
    let r5 = book.revision();
    assert_eq!(book.frozen(0), Frozen::new(1, 2));
    assert_eq!(book.undo_label(), Some("枠の固定"));
    book.set_frozen(0, Frozen::default()).unwrap();
    assert_eq!(book.undo_label(), Some("枠の固定を解除"));

    for expected in [r5, r4, r3, r2, r1, r0] {
        book.undo().unwrap();
        assert_eq!(book.revision(), expected);
    }
    assert!(book.filter(0).is_none());
    assert!(book.frozen(0).is_empty());
}

#[test]
fn conditions_and_validations_round_trip() {
    let mut book = Book::new();
    book.type_text(0, pos("A1"), "5").unwrap();
    book.type_text(0, pos("A2"), "15").unwrap();
    let r0 = book.revision();

    let rule1 = CondRule {
        areas: vec![area("A1:A5")],
        priority: 1,
        stop_if_true: false,
        kind: RuleKind::Format {
            condition: Cond::Compare { op: Compare::GreaterThan, first: 10.0, second: None },
            format: CondFormat {
                bold: Some(true),
                text: Some(CondColor::new(200, 0, 0)),
                ..Default::default()
            },
        },
    };
    let idx = book.add_condition(0, rule1.clone()).unwrap();
    assert_eq!(idx, 0);
    let r1 = book.revision();
    assert_eq!(book.undo_label(), Some("条件付き書式の追加"));

    let eval = condition::Evaluator::new(&book, 0, book.conditions(0));
    assert!(eval.evaluate(&book, 0, pos("A1")).is_none());
    assert_eq!(eval.evaluate(&book, 0, pos("A2")).unwrap().bold, Some(true));

    // 無変更の更新は履歴に積まない。
    book.update_condition(0, 0, rule1.clone()).unwrap();
    assert_eq!(book.revision(), r1);

    let mut rule2 = rule1.clone();
    rule2.priority = 2;
    book.update_condition(0, 0, rule2.clone()).unwrap();
    let r2 = book.revision();
    assert_eq!(book.undo_label(), Some("条件付き書式の変更"));

    let removed = book.remove_condition(0, 0).unwrap();
    assert_eq!(removed, rule2);
    let r3 = book.revision();
    assert_eq!(book.undo_label(), Some("条件付き書式の削除"));
    assert!(book.conditions(0).is_empty());

    // 入力規則。
    let vrule = validation::Rule::new(ValKind::Integer {
        op: Compare::Between,
        first: 1,
        second: Some(10),
    });
    book.set_validation(0, area("B1:B5"), vrule.clone()).unwrap();
    let r4 = book.revision();
    assert_eq!(book.undo_label(), Some("入力規則の設定"));
    let src = BookSource::new(&book, 0);
    assert_eq!(
        book.validations(0).check(
            pos("B2"),
            &Cell::from(Content::Number(5.0)),
            &Value::Number(5.0),
            &src
        ),
        Outcome::Accept
    );
    assert!(matches!(
        book.validations(0).check(
            pos("B2"),
            &Cell::from(Content::Number(20.0)),
            &Value::Number(20.0),
            &src
        ),
        Outcome::Reject(_)
    ));

    // 一部解除と残りの確認。
    book.clear_validation(0, area("B2:B3")).unwrap();
    assert!(book.validations(0).get(pos("B2")).is_none());
    assert_eq!(book.validations(0).get(pos("B1")), Some(&vrule));
    assert_eq!(book.validations(0).get(pos("B4")), Some(&vrule));
    // すでに規則がない範囲を解除しても無変更。
    let r5 = book.revision();
    book.clear_validation(0, area("B2:B3")).unwrap();
    assert_eq!(book.revision(), r5);

    for expected in [r4, r3, r2, r1, r0] {
        book.undo().unwrap();
        assert_eq!(book.revision(), expected);
    }
}

#[test]
fn charts_round_trip_and_stable_ids() {
    let mut book = Book::new();
    book.type_text(0, pos("A1"), "月").unwrap();
    book.type_text(0, pos("B1"), "売上").unwrap();
    book.type_text(0, pos("A2"), "1月").unwrap();
    book.type_text(0, pos("B2"), "100").unwrap();
    book.type_text(0, pos("A3"), "2月").unwrap();
    book.type_text(0, pos("B3"), "200").unwrap();
    let r0 = book.revision();

    let mut chart = suggest(&book, 0, area("A1:B3"), ChartKind::Column(StackMode::Clustered));
    let id1 = book.add_chart(chart.clone()).unwrap();
    let r1 = book.revision();
    assert_eq!(book.undo_label(), Some("グラフの追加"));
    assert_eq!(book.chart(id1), Some(&chart));
    assert_eq!(book.sheet_charts(0).count(), 1);

    // 同じ内容での更新は無変更。
    book.update_chart(id1, chart.clone()).unwrap();
    assert_eq!(book.revision(), r1);

    chart.title = Some("売上推移".into());
    chart.legend = LegendPosition::Top;
    book.update_chart(id1, chart.clone()).unwrap();
    let r2 = book.revision();
    assert_eq!(book.undo_label(), Some("グラフの変更"));
    assert_eq!(book.chart(id1).unwrap().title.as_deref(), Some("売上推移"));

    let removed = book.remove_chart(id1).unwrap();
    assert_eq!(removed, chart);
    let r3 = book.revision();
    assert!(book.charts().is_empty());

    // 戻すと元の id で復活する。
    book.undo().unwrap();
    assert_eq!(book.revision(), r2);
    assert_eq!(book.chart(id1), Some(&chart));
    book.undo().unwrap();
    assert_eq!(book.revision(), r1);
    book.undo().unwrap();
    assert_eq!(book.revision(), r0);
    assert!(book.charts().is_empty());

    // 枝分かれして新しく追加すると別の id が振られる。
    let id2 = book.add_chart(chart.clone()).unwrap();
    assert_ne!(id2, id1);
    assert_ne!(book.revision(), r1);
    assert_ne!(book.revision(), r2);
    assert_ne!(book.revision(), r3);

    // 存在しないシートを指すグラフは断る。
    let mut bad = chart;
    bad.sheet = 5;
    assert_eq!(book.add_chart(bad), Err(EditError::NoSuchSheet));
}

#[test]
fn sort_moves_values_and_styles_and_rejects_merges() {
    let mut book = Book::new();
    for (cell, text) in [
        ("A1", "値"),
        ("B1", "メモ"),
        ("A2", "30"),
        ("B2", "赤"),
        ("A3", "10"),
        ("B3", "緑"),
        ("A4", "20"),
        ("B4", "青"),
    ] {
        book.type_text(0, pos(cell), text).unwrap();
    }
    let red = Color::new(255, 0, 0);
    let green = Color::new(0, 200, 0);
    let blue = Color::new(0, 0, 255);
    book.apply_style(0, area("A2:B2"), &StylePatch { fill: Some(Some(red)), ..Default::default() })
        .unwrap();
    book.apply_style(
        0,
        area("A3:B3"),
        &StylePatch { fill: Some(Some(green)), ..Default::default() },
    )
    .unwrap();
    book.apply_style(
        0,
        area("A4:B4"),
        &StylePatch { fill: Some(Some(blue)), ..Default::default() },
    )
    .unwrap();

    // 結合があれば P8 の理由つきで断る。
    book.merge_cells_clearing(0, area("A3:B3")).unwrap();
    let rev_with_merge = book.revision();
    let err = book
        .sort(
            0,
            area("A1:B4"),
            &[sort::Key { column: 1, order: sort::Order::Ascending }],
            sort::Options { has_header: true, case_sensitive: false },
        )
        .unwrap_err();
    assert!(matches!(err, SortExecError::Sort(sort::SortError::HasMerges { .. })));
    assert_eq!(book.revision(), rev_with_merge);
    book.undo().unwrap();

    let before = full_snapshot(&book);
    book.sort(
        0,
        area("A1:B4"),
        &[sort::Key { column: 1, order: sort::Order::Ascending }],
        sort::Options { has_header: true, case_sensitive: false },
    )
    .unwrap();
    assert_eq!(book.undo_label(), Some("並べ替え"));
    assert_eq!(book.value(0, pos("A2")), Value::Number(10.0));
    assert_eq!(book.value(0, pos("B2")), Value::Text("緑".into()));
    assert_eq!(book.style(0).get(pos("A2")).fill, Some(green));
    assert_eq!(book.style(0).get(pos("B2")).fill, Some(green));
    assert_eq!(book.value(0, pos("A3")), Value::Number(20.0));
    assert_eq!(book.style(0).get(pos("A3")).fill, Some(blue));
    assert_eq!(book.value(0, pos("A4")), Value::Number(30.0));
    assert_eq!(book.style(0).get(pos("A4")).fill, Some(red));
    let after = full_snapshot(&book);

    // すでに並んでいる範囲を並べ替えても履歴に積まない。
    book.sort(
        0,
        area("A1:B4"),
        &[sort::Key { column: 1, order: sort::Order::Ascending }],
        sort::Options { has_header: true, case_sensitive: false },
    )
    .unwrap();
    assert_eq!(book.revision(), after.revision);

    // 1回の元に戻すで値と書式の両方が戻る。
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), before);
    book.redo().unwrap();
    assert_eq!(full_snapshot(&book), after);

    // 全列（1,048,576行）でも末尾の書式ごと速く並べ替えられる。
    book.type_text(0, Pos::new(MAX_ROWS, 1), "5").unwrap();
    book.apply_style(
        0,
        Area::cell(Pos::new(MAX_ROWS, 1)),
        &StylePatch { bold: Some(true), ..Default::default() },
    )
    .unwrap();
    book.sort(
        0,
        area("A:B"),
        &[sort::Key { column: 1, order: sort::Order::Ascending }],
        sort::Options { has_header: true, case_sensitive: false },
    )
    .unwrap();
    assert_eq!(book.value(0, pos("A2")), Value::Number(5.0));
    assert!(book.style(0).get(pos("A2")).bold);
    assert!(!book.style(0).get(Pos::new(MAX_ROWS, 1)).bold);
}

#[test]
fn replace_cell_and_book_wide_replace_atomic() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    book.type_text(0, pos("A1"), "apple").unwrap();
    book.type_text(0, pos("B1"), "=SUM(C1:C2)").unwrap();
    book.type_text(1, pos("A1"), "apple pie").unwrap();
    book.type_text(1, pos("B1"), "=SUM(A2:A3)").unwrap();
    let before = full_snapshot(&book);

    // ブック全体の置換で、1つでも壊れた数式ができるなら何も変えない。
    let err = book
        .replace_all(
            find::Scope::Book,
            "SUM",
            "(((",
            find::Options { look_in: find::LookIn::Formulas, ..Default::default() },
        )
        .unwrap_err();
    assert!(matches!(err, EditError::Formula { .. }));
    assert_eq!(full_snapshot(&book), before);

    // 複数シートにまたがる正常な置換は、1回の元に戻すで全部戻る。
    let count =
        book.replace_all(find::Scope::Book, "apple", "orange", find::Options::default()).unwrap();
    assert_eq!(count, 2);
    assert_eq!(book.undo_label(), Some("すべて置換"));
    assert_eq!(book.value(0, pos("A1")), Value::Text("orange".into()));
    assert_eq!(book.value(1, pos("A1")), Value::Text("orange pie".into()));
    let after = full_snapshot(&book);

    // 一致なしの置換は履歴に積まない。
    assert_eq!(
        book.replace_all(find::Scope::Book, "banana", "melon", find::Options::default()).unwrap(),
        0
    );
    assert_eq!(book.revision(), after.revision);

    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), before);
    book.redo().unwrap();
    assert_eq!(full_snapshot(&book), after);

    // 1セルだけの置換。
    assert!(book.replace_cell(0, pos("A1"), "orange", "grape", find::Options::default()).unwrap());
    assert_eq!(book.undo_label(), Some("置換"));
    assert_eq!(book.value(0, pos("A1")), Value::Text("grape".into()));
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), after);
}

#[test]
fn structural_edits_update_all_extras_and_cross_sheet_refs() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    book.type_text(0, pos("A1"), "項目").unwrap();
    book.type_text(0, pos("A2"), "東京").unwrap();
    book.type_text(0, pos("A3"), "大阪").unwrap();
    book.type_text(0, pos("B2"), "100").unwrap();
    book.type_text(0, pos("B3"), "200").unwrap();

    // Sheet1 に書式・結合・フィルター・枠の固定・条件付き書式・入力規則を設定。
    book.apply_style(0, area("A2:B2"), &StylePatch { bold: Some(true), ..Default::default() })
        .unwrap();
    book.merge_cells(0, area("C2:D3")).unwrap();
    book.set_filter(0, Some(Filter::new(area("A1:B3")).unwrap())).unwrap();
    book.set_frozen(0, Frozen::new(2, 1)).unwrap();
    book.add_condition(
        0,
        CondRule {
            areas: vec![area("B2:B3")],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::Format {
                condition: Cond::Formula("=B2>50".into()),
                format: CondFormat { italic: Some(true), ..Default::default() },
            },
        },
    )
    .unwrap();

    // Sheet2 から Sheet1 を参照する条件付き書式・入力規則（一覧と数式）・グラフを作る。
    book.add_condition(
        1,
        CondRule {
            areas: vec![area("A1:A5")],
            priority: 1,
            stop_if_true: false,
            kind: RuleKind::Format {
                condition: Cond::Formula("=Sheet1!B2>0".into()),
                format: CondFormat { bold: Some(true), ..Default::default() },
            },
        },
    )
    .unwrap();
    book.set_validation(
        1,
        area("A1:A5"),
        validation::Rule::new(ValKind::List(ListSource::Range {
            sheet: Some("Sheet1".into()),
            area: area("A2:A3"),
        })),
    )
    .unwrap();
    book.set_validation(
        1,
        area("B1:B5"),
        validation::Rule::new(ValKind::Formula("=B1<Sheet1!B3".into())),
    )
    .unwrap();

    let chart_on_s1 = book
        .add_chart(Chart {
            sheet: 0,
            kind: ChartKind::Line,
            title: Some("S1グラフ".into()),
            series: vec![Series {
                name: Some(SeriesName::Cell(0, pos("A1"))),
                categories: Some((0, area("A2:A3"))),
                values: Some((0, area("B2:B3"))),
                x_values: None,
                color: None,
            }],
            x_axis: Default::default(),
            y_axis: Default::default(),
            legend: LegendPosition::Bottom,
            placement: Placement { anchor: pos("E2"), ..Default::default() },
        })
        .unwrap();
    let chart_on_s2 = book
        .add_chart(Chart {
            sheet: 1,
            kind: ChartKind::Column(StackMode::Clustered),
            title: Some("参照グラフ".into()),
            series: vec![Series {
                name: Some(SeriesName::Cell(0, pos("A1"))),
                categories: Some((0, area("A2:A3"))),
                values: Some((0, area("B2:B3"))),
                x_values: None,
                color: None,
            }],
            x_axis: Default::default(),
            y_axis: Default::default(),
            legend: LegendPosition::Bottom,
            placement: Placement::default(),
        })
        .unwrap();

    let snap_base = full_snapshot(&book);

    // 1) Sheet1 の2行目に2行挿入 → 全要素と Sheet2 側の参照が追従。
    book.insert(0, Axis::Rows, 2, 2).unwrap();
    assert_eq!(book.frozen(0), Frozen::new(4, 1));
    assert_eq!(book.merges(0).all(), &[area("C4:D5")]);
    assert_eq!(book.filter(0).unwrap().area(), area("A1:B5"));
    assert_eq!(book.conditions(0)[0].areas, vec![area("B4:B5")]);
    assert_eq!(
        book.conditions(1)[0].kind,
        RuleKind::Format {
            condition: Cond::Formula("=Sheet1!B4>0".into()),
            format: CondFormat { bold: Some(true), ..Default::default() },
        }
    );
    assert_eq!(
        book.validations(1).get(pos("A1")).unwrap().kind,
        ValKind::List(ListSource::Range { sheet: Some("Sheet1".into()), area: area("A4:A5") })
    );
    assert_eq!(
        book.validations(1).get(pos("B1")).unwrap().kind,
        ValKind::Formula("=B1<Sheet1!B5".into())
    );
    assert_eq!(book.chart(chart_on_s2).unwrap().series[0].values, Some((0, area("B4:B5"))));

    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), snap_base);

    // 2) Sheet1 の名前を空白つきに変更 → Sheet2 の条件付き書式・入力規則が追従。
    book.rename_sheet(0, "売上 表").unwrap();
    assert_eq!(
        book.conditions(1)[0].kind,
        RuleKind::Format {
            condition: Cond::Formula("='売上 表'!B2>0".into()),
            format: CondFormat { bold: Some(true), ..Default::default() },
        }
    );
    assert_eq!(
        book.validations(1).get(pos("A1")).unwrap().kind,
        ValKind::List(ListSource::Range { sheet: Some("売上 表".into()), area: area("A2:A3") })
    );
    assert_eq!(
        book.validations(1).get(pos("B1")).unwrap().kind,
        ValKind::Formula("=B1<'売上 表'!B3".into())
    );
    let snap_renamed = full_snapshot(&book);

    // 3) シート移動 → SheetExtras とグラフのシート番号が追従（id は不変）。
    book.move_sheet(0, 1).unwrap();
    assert_eq!(book.frozen(1), Frozen::new(2, 1));
    assert_eq!(book.chart(chart_on_s1).unwrap().sheet, 1);
    assert_eq!(book.chart(chart_on_s2).unwrap().sheet, 0);
    assert_eq!(book.chart(chart_on_s2).unwrap().series[0].values, Some((1, area("B2:B3"))));
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), snap_renamed);

    // 4) 「売上 表」（index 0）を削除 → グラフ削除・参照失効。元に戻すと完全復活。
    book.delete_sheet(0).unwrap();
    assert!(book.chart(chart_on_s1).is_none());
    assert_eq!(book.chart(chart_on_s2).unwrap().sheet, 0);
    assert_eq!(book.chart(chart_on_s2).unwrap().series[0].values, None);
    assert_eq!(
        book.conditions(0)[0].kind,
        RuleKind::Format {
            condition: Cond::Formula("=#REF!>0".into()),
            format: CondFormat { bold: Some(true), ..Default::default() },
        }
    );
    assert_eq!(
        book.validations(0).get(pos("A1")).unwrap().kind,
        ValKind::List(ListSource::Invalid)
    );
    assert_eq!(
        book.validations(0).get(pos("B1")).unwrap().kind,
        ValKind::Formula("=B1<#REF!".into())
    );
    let snap_deleted = full_snapshot(&book);

    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), snap_renamed);
    book.redo().unwrap();
    assert_eq!(full_snapshot(&book), snap_deleted);
    book.undo().unwrap();
    book.undo().unwrap();
    assert_eq!(full_snapshot(&book), snap_base);
}

fn run_random_seed(seed: u64) -> Result<(), String> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A;
    let mut next = |limit: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % u64::from(limit)) as u32
    };

    let mut book = Book::new();
    book.add_sheet().unwrap();
    let initial = full_snapshot(&book);
    let mut history: Vec<(String, FullSnapshot, FullSnapshot)> = Vec::new();

    for step_idx in 0..35 {
        let before = full_snapshot(&book);
        let sheet_count = book.sheet_names().count();
        let sheet = next(sheet_count as u32) as usize;
        let r1 = next(6) + 1;
        let c1 = next(5) + 1;
        let r2 = r1 + next(3);
        let c2 = c1 + next(3);
        let rect = Area { first: Pos::new(r1, c1), last: Pos::new(r2, c2) };
        let axis = if next(2) == 0 { Axis::Rows } else { Axis::Columns };
        let line = next(5) + 1;
        let count = next(2) + 1;

        let op_name = match next(20) {
            0..=2 => {
                let text = match next(5) {
                    0 => next(50).to_string(),
                    1 => format!("item{}", next(4)),
                    2 => format!("=A1+{}", next(10)),
                    3 => String::new(),
                    _ => "apple".to_owned(),
                };
                let _ = book.type_text(sheet, Pos::new(r1, c1), &text);
                format!("入力 {sheet} ({r1},{c1}) {text}")
            }
            3 => {
                let _ = book.insert(sheet, axis, line, count);
                format!("挿入 {sheet} {axis:?} {line} {count}")
            }
            4 => {
                let _ = book.delete(sheet, axis, line, count);
                format!("削除 {sheet} {axis:?} {line} {count}")
            }
            5 => {
                if sheet_count < 4 {
                    let _ = book.add_sheet();
                    "シート追加".to_owned()
                } else {
                    let _ = book.delete_sheet(sheet);
                    format!("シート削除 {sheet}")
                }
            }
            6 => {
                let name = format!("表_{seed}_{step_idx}");
                let _ = book.rename_sheet(sheet, &name);
                format!("シート名変更 {sheet} -> {name}")
            }
            7 => {
                if sheet_count >= 2 {
                    let to = next(sheet_count as u32) as usize;
                    let _ = book.move_sheet(sheet, to);
                    format!("シート移動 {sheet} -> {to}")
                } else {
                    "シート移動なし".to_owned()
                }
            }
            8 => {
                let patch = StylePatch {
                    bold: Some(next(2) == 0),
                    fill: Some((next(2) == 0).then(|| Color::new(next(255) as u8, 120, 80))),
                    ..Default::default()
                };
                let _ = book.apply_style(sheet, rect, &patch);
                format!("書式 {sheet} {rect}")
            }
            9 => {
                let border = Border::new(BorderKind::Thin, Some(Color::BLACK));
                let _ = book.set_outer_border(sheet, rect, border);
                format!("罫線 {sheet} {rect}")
            }
            10 => {
                let _ = book.merge_cells_clearing(sheet, rect);
                format!("結合 {sheet} {rect}")
            }
            11 => {
                let _ = book.unmerge_cells(sheet, rect);
                format!("結合解除 {sheet} {rect}")
            }
            12 => match next(3) {
                0 => {
                    if let Some(f) = Filter::new(rect) {
                        let _ = book.set_filter(sheet, Some(f));
                    }
                    format!("フィルター設定 {sheet} {rect}")
                }
                1 => {
                    let _ = book.set_filter_condition(sheet, c1, Some(filter::Condition::NotBlank));
                    format!("フィルター条件 {sheet} {c1}")
                }
                _ => {
                    let _ = book.clear_filter(sheet);
                    format!("フィルター解除 {sheet}")
                }
            },
            13 => {
                let _ = book.set_frozen(sheet, Frozen::new(next(4), next(3)));
                format!("枠固定 {sheet}")
            }
            14 => {
                let other = next(sheet_count as u32) as usize;
                let other_name = book.sheet_names().nth(other).unwrap().to_owned();
                let rule = CondRule {
                    areas: vec![rect],
                    priority: next(5) + 1,
                    stop_if_true: next(2) == 0,
                    kind: RuleKind::Format {
                        condition: if next(2) == 0 {
                            Cond::Formula(format!("='{}'!A1>0", other_name.replace('\'', "''")))
                        } else {
                            Cond::Compare { op: Compare::GreaterThan, first: 5.0, second: None }
                        },
                        format: CondFormat { bold: Some(true), ..Default::default() },
                    },
                };
                let _ = book.add_condition(sheet, rule);
                format!("条件追加 {sheet} {rect}")
            }
            15 => {
                let len = book.conditions(sheet).len();
                if len > 0 {
                    let idx = next(len as u32) as usize;
                    if next(2) == 0 {
                        let mut rule = book.conditions(sheet)[idx].clone();
                        rule.priority = next(10) + 1;
                        let _ = book.update_condition(sheet, idx, rule);
                        format!("条件変更 {sheet} {idx}")
                    } else {
                        let _ = book.remove_condition(sheet, idx);
                        format!("条件削除 {sheet} {idx}")
                    }
                } else {
                    "条件操作なし".to_owned()
                }
            }
            16 => {
                if next(3) == 0 {
                    let _ = book.clear_validation(sheet, rect);
                    format!("入力規則解除 {sheet} {rect}")
                } else {
                    let other = next(sheet_count as u32) as usize;
                    let other_name = book.sheet_names().nth(other).unwrap().to_owned();
                    let kind = if next(2) == 0 {
                        ValKind::List(ListSource::Range { sheet: Some(other_name), area: rect })
                    } else {
                        ValKind::Formula(format!("='{}'!A1<>\"\"", other_name.replace('\'', "''")))
                    };
                    let _ = book.set_validation(sheet, rect, validation::Rule::new(kind));
                    format!("入力規則設定 {sheet} {rect}")
                }
            }
            17 => {
                let charts_len = book.charts().len();
                if charts_len == 0 || (charts_len < 3 && next(2) == 0) {
                    let other = next(sheet_count as u32) as usize;
                    let chart = Chart {
                        sheet,
                        kind: ChartKind::Column(StackMode::Clustered),
                        title: Some(format!("C{step_idx}")),
                        series: vec![Series {
                            name: Some(SeriesName::Cell(other, Pos::new(1, 1))),
                            categories: Some((other, rect)),
                            values: Some((other, rect)),
                            x_values: None,
                            color: None,
                        }],
                        x_axis: Default::default(),
                        y_axis: Default::default(),
                        legend: LegendPosition::Bottom,
                        placement: Placement { anchor: Pos::new(r1, c1), ..Default::default() },
                    };
                    let _ = book.add_chart(chart);
                    format!("グラフ追加 {sheet}")
                } else {
                    let id = book.charts()[next(charts_len as u32) as usize].id;
                    if next(2) == 0 {
                        let mut ch = book.chart(id).unwrap().clone();
                        ch.title = Some(format!("U{step_idx}"));
                        let _ = book.update_chart(id, ch);
                        format!("グラフ更新 {id}")
                    } else {
                        let _ = book.remove_chart(id);
                        format!("グラフ削除 {id}")
                    }
                }
            }
            18 => {
                let _ = book.sort(
                    sheet,
                    rect,
                    &[sort::Key { column: c1, order: sort::Order::Ascending }],
                    sort::Options::default(),
                );
                format!("並べ替え {sheet} {rect}")
            }
            _ => {
                let _ =
                    book.replace_all(find::Scope::Book, "apple", "pear", find::Options::default());
                "ブック置換".to_owned()
            }
        };

        let after = full_snapshot(&book);
        if after.revision != before.revision {
            history.push((op_name, before, after));
        } else if after != before {
            return Err(format!("種 {seed} {op_name}: 中身が変わったのに revision が同じ"));
        }
    }

    let final_snap = full_snapshot(&book);
    for (idx, (op, before, _)) in history.iter().enumerate().rev() {
        book.undo().map_err(|e| format!("種 {seed} undo #{idx} {op}: {e}"))?;
        let now = full_snapshot(&book);
        if now != *before {
            return Err(format!("種 {seed} undo #{idx} {op}: 状態または revision が不一致"));
        }
    }
    if full_snapshot(&book) != initial {
        return Err(format!("種 {seed}: 全部戻したのに最初と不一致"));
    }

    for (idx, (op, _, after)) in history.iter().enumerate() {
        book.redo().map_err(|e| format!("種 {seed} redo #{idx} {op}: {e}"))?;
        let now = full_snapshot(&book);
        if now != *after {
            return Err(format!("種 {seed} redo #{idx} {op}: 状態または revision が不一致"));
        }
    }
    if full_snapshot(&book) != final_snap {
        return Err(format!("種 {seed}: 全部やり直したのに最後と不一致"));
    }
    Ok(())
}

#[test]
fn random_mixed_operations_undo_and_redo_with_revisions() {
    for seed in 1..=25 {
        if let Err(msg) = run_random_seed(seed) {
            panic!("{msg}");
        }
    }
}

#[test]
fn fit_rows_respects_manual_rows_and_bounds() {
    let mut sizes = Sizes::default();
    sizes.set_row_height(2, 44.0);
    assert!(sizes.is_manual_row(2));
    assert_eq!(sizes.manual_rows(), &BTreeSet::from([2]));

    // 手で決めた行は fit_row で変わらない。
    sizes.fit_row(2, 80.0);
    assert_eq!(sizes.row_height(2), 44.0);
    assert!(sizes.is_manual_row(2));

    // load_row で manual=false を入れると manual から外れる。
    sizes.load_row(2, 44.0, false);
    assert!(!sizes.is_manual_row(2));
    sizes.fit_row(2, 80.4);
    assert_eq!(sizes.row_height(2), 80.0);
    assert!(!sizes.is_manual_row(2));

    // 範囲外・非有限値は無視、範囲内は default_height..=MAX_HEIGHT に四捨五入で丸める。
    sizes.fit_row(0, 50.0);
    sizes.fit_row(MAX_ROWS + 1, 50.0);
    sizes.fit_row(3, f32::NAN);
    sizes.fit_row(3, f32::INFINITY);
    assert_eq!(sizes.row_height(3), DEFAULT_HEIGHT);
    sizes.fit_row(3, 10.0);
    assert_eq!(sizes.row_height(3), DEFAULT_HEIGHT);
    assert!(!sizes.heights().contains_key(&3));
    sizes.fit_row(4, 39.6);
    assert_eq!(sizes.row_height(4), 40.0);
    sizes.fit_row(5, MAX_HEIGHT + 100.0);
    assert_eq!(sizes.row_height(5), MAX_HEIGHT);
    assert!(sizes.manual_rows().is_empty());

    // Book 側でも manual の行は候補から除かれ、fit_rows で上書きされない。
    let mut book = Book::new();
    let wrap = StylePatch { wrap: Some(true), ..Default::default() };
    book.apply_style(0, area("A1:A2"), &wrap).unwrap();
    let mut next = book.sizes(0).clone();
    next.set_row_height(1, 50.0);
    book.set_sizes(0, "行の高さの変更", next).unwrap();
    book.fit_rows(&[]);

    book.set_cells(
        0,
        "入力",
        vec![
            (pos("A1"), Cell::from(Content::Text("長い文1".into()))),
            (pos("A2"), Cell::from(Content::Text("長い文2".into()))),
        ],
    )
    .unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![2])]);
    book.fit_rows(&[(0, 1, 90.0), (0, 2, 60.0)]);
    assert_eq!(book.sizes(0).row_height(1), 50.0);
    assert_eq!(book.sizes(0).row_height(2), 60.0);
    assert!(book.sizes(0).is_manual_row(1));
    assert!(!book.sizes(0).is_manual_row(2));
}

#[test]
fn fit_rows_undo_and_redo_move_text_and_height_together() {
    let mut book = Book::new();
    assert!(!book.needs_fit());
    assert!(book.rows_to_fit().is_empty());

    let wrap = StylePatch { wrap: Some(true), ..Default::default() };
    book.apply_style(0, area("A1"), &wrap).unwrap();
    book.fit_rows(&[]);
    assert!(!book.needs_fit());

    book.type_text(0, pos("A1"), "折り返す長い文章").unwrap();
    let rev = book.revision();
    assert!(book.needs_fit());
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1])]);

    book.fit_rows(&[(0, 1, 54.0)]);
    assert!(!book.needs_fit());
    assert!(book.rows_to_fit().is_empty());
    assert_eq!(book.revision(), rev);
    assert_eq!(book.sizes(0).row_height(1), 54.0);

    // 1回の undo で文字と高さが一緒に戻る。
    book.undo().unwrap();
    assert!(!book.needs_fit());
    assert_eq!(book.value(0, pos("A1")), Value::Empty);
    assert_eq!(book.sizes(0).row_height(1), DEFAULT_HEIGHT);

    // fit_rows はやり直しの一覧を消さない。
    assert_eq!(book.redo_label(), Some("入力"));
    book.fit_rows(&[]);
    assert_eq!(book.redo_label(), Some("入力"));

    // 1回の redo で文字と高さが一緒に戻る。
    book.redo().unwrap();
    assert!(!book.needs_fit());
    assert_eq!(book.value(0, pos("A1")), Value::Text("折り返す長い文章".into()));
    assert_eq!(book.sizes(0).row_height(1), 54.0);
}

#[test]
fn insert_and_delete_rows_shift_manual_rows() {
    let mut book = Book::new();
    let mut sizes = book.sizes(0).clone();
    sizes.set_row_height(2, 45.0);
    sizes.set_row_height(4, 60.0);
    book.set_sizes(0, "行の高さの変更", sizes).unwrap();
    book.fit_rows(&[]);

    // 2行目に2行挿入すると、manual の行番号も下にずれる。構造変更なので候補は空。
    book.insert(0, Axis::Rows, 2, 2).unwrap();
    assert!(book.needs_fit());
    assert!(book.rows_to_fit().is_empty());
    assert_eq!(book.sizes(0).manual_rows(), &BTreeSet::from([4, 6]));
    assert_eq!(book.sizes(0).row_height(4), 45.0);
    assert_eq!(book.sizes(0).row_height(6), 60.0);

    // 4行目を削除すると、4行目の manual は消え、6行目が5行目になる。
    book.delete(0, Axis::Rows, 4, 1).unwrap();
    assert!(book.rows_to_fit().is_empty());
    assert_eq!(book.sizes(0).manual_rows(), &BTreeSet::from([5]));
    assert_eq!(book.sizes(0).row_height(5), 60.0);

    // undo で元に戻る。
    book.undo().unwrap();
    assert_eq!(book.sizes(0).manual_rows(), &BTreeSet::from([4, 6]));
    book.undo().unwrap();
    assert_eq!(book.sizes(0).manual_rows(), &BTreeSet::from([2, 4]));
}

#[test]
fn column_width_change_reports_wrapped_rows_to_fit() {
    let mut book = Book::new();
    let wrap = StylePatch { wrap: Some(true), ..Default::default() };
    book.type_text(0, pos("A2"), "セル折り返し").unwrap();
    book.type_text(0, pos("B3"), "行折り返し").unwrap();
    book.type_text(0, pos("C5"), "列折り返し").unwrap();
    book.apply_style(0, area("A2"), &wrap).unwrap();
    book.apply_style(0, area("3:3"), &wrap).unwrap();
    book.apply_style(0, area("C:C"), &wrap).unwrap();
    book.fit_rows(&[]);

    // 列 A の幅を変える → A2（セル）と行 3（行書式）が候補。
    let mut sizes = book.sizes(0).clone();
    sizes.set_col_width(1, 50.0);
    book.set_sizes(0, "列の幅の変更", sizes).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![2, 3])]);
    book.fit_rows(&[]);

    // 列 C の幅を変える → 行 3（行書式）と C5（列書式＋中身あり）が候補。
    let mut sizes = book.sizes(0).clone();
    sizes.set_col_width(3, 40.0);
    book.set_sizes(0, "列の幅の変更", sizes).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![3, 5])]);
    book.fit_rows(&[]);

    // 行の高さ・隠し行・結合・フィルターだけの変更では候補が空。
    let mut sizes = book.sizes(0).clone();
    sizes.set_row_height(1, 35.0);
    sizes.set_hidden(Axis::Rows, 4, 4, true);
    book.set_sizes(0, "行の高さの変更", sizes).unwrap();
    assert!(book.rows_to_fit().is_empty());
    book.fit_rows(&[]);

    book.merge_cells(0, area("D1:E2")).unwrap();
    assert!(book.rows_to_fit().is_empty());
    book.fit_rows(&[]);

    book.set_filter(0, Some(Filter::new(area("A1:C5")).unwrap())).unwrap();
    assert!(book.rows_to_fit().is_empty());
}

#[test]
fn edits_without_wrap_report_no_rows_to_fit() {
    let mut book = Book::new();
    book.type_text(0, pos("A1"), "ふつうの文字").unwrap();
    assert!(book.needs_fit());
    assert!(book.rows_to_fit().is_empty());
    book.fit_rows(&[]);
    assert!(!book.needs_fit());

    book.apply_style(0, area("A1:B5"), &StylePatch { bold: Some(true), ..Default::default() })
        .unwrap();
    assert!(book.rows_to_fit().is_empty());
    book.fit_rows(&[]);

    let mut sizes = book.sizes(0).clone();
    sizes.set_col_width(1, 60.0);
    book.set_sizes(0, "列の幅の変更", sizes).unwrap();
    assert!(book.rows_to_fit().is_empty());
    book.fit_rows(&[]);

    // wrap を true にし、そのあと false に戻したときも候補が出る（高さを戻すため）。
    book.apply_style(0, area("A1"), &StylePatch { wrap: Some(true), ..Default::default() })
        .unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1])]);
    book.fit_rows(&[(0, 1, 48.0)]);

    book.apply_style(0, area("A1"), &StylePatch { wrap: Some(false), ..Default::default() })
        .unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1])]);
}

#[test]
fn rows_to_fit_after_load() {
    let input = SheetInput {
        name: "Sheet1".to_owned(),
        cells: vec![
            (pos("A1"), Cell::from(Content::Text("高さなし・折り返し".into()))),
            (pos("A2"), Cell::from(Content::Text("高さあり・折り返し".into()))),
            (pos("A3"), Cell::from(Content::Text("manual・折り返し".into()))),
            (pos("A4"), Cell::from(Content::Text("折り返しなし".into()))),
            (pos("B6"), Cell::from(Content::Text("行書式・折り返し".into()))),
        ],
        formulas: Vec::new(),
        kinds: Vec::new(),
    };
    let mut book = Book::load(vec![input], Vec::new()).unwrap();

    let mut extras = SheetExtras::new();
    let wrap = StylePatch { wrap: Some(true), ..Default::default() };
    // A1〜A3 と空セル A5 にセル書式、6行目に行書式。
    extras.style.apply(area("A1:A3"), &wrap);
    extras.style.apply(area("A5"), &wrap);
    extras.style.apply(area("6:6"), &wrap);
    // 2行目は高さの記録あり、3行目は manual。
    extras.sizes.load_row(2, 42.0, false);
    extras.sizes.load_row(3, DEFAULT_HEIGHT, true);
    book.load_extras(vec![extras], Vec::new());

    assert!(book.needs_fit());
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1, 6])]);

    // 読み込み直後の fit_rows は履歴に積まない。
    book.fit_rows(&[(0, 1, 50.0), (0, 6, 44.0)]);
    assert!(!book.needs_fit());
    assert!(book.is_untouched());
    assert_eq!(book.undo_label(), None);
    assert_eq!(book.revision(), 0);
    assert_eq!(book.sizes(0).row_height(1), 50.0);
    assert_eq!(book.sizes(0).row_height(6), 44.0);

    // 列書式で wrap がある読み込みでも、中身のある行だけが候補になる。
    let input2 = SheetInput {
        name: "Sheet1".to_owned(),
        cells: vec![
            (pos("A2"), Cell::from(Content::Text("列折り返し".into()))),
            (pos("B4"), Cell::from(Content::Text("別列".into()))),
        ],
        formulas: Vec::new(),
        kinds: Vec::new(),
    };
    let mut book2 = Book::load(vec![input2], Vec::new()).unwrap();
    let mut extras2 = SheetExtras::new();
    extras2.style.apply(area("A:A"), &wrap);
    book2.load_extras(vec![extras2], Vec::new());
    assert_eq!(book2.rows_to_fit(), vec![(0, vec![2])]);
}

#[test]
fn newline_in_set_cells_enables_wrap_and_undoes_together() {
    let mut book = Book::new();
    book.type_text(0, pos("A1"), "1行目\n2行目").unwrap();
    assert!(book.style(0).get(pos("A1")).wrap);
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1])]);

    // 1回の undo で文字と wrap が一緒に消え、redo で一緒に戻る。
    book.undo().unwrap();
    assert_eq!(book.value(0, pos("A1")), Value::Empty);
    assert!(!book.style(0).get(pos("A1")).wrap);

    book.redo().unwrap();
    assert_eq!(book.value(0, pos("A1")), Value::Text("1行目\n2行目".into()));
    assert!(book.style(0).get(pos("A1")).wrap);

    // もとから改行のあるセルで折り返しを切ったあと編集しても、wrap は付け直さない。
    book.apply_style(0, area("A1"), &StylePatch { wrap: Some(false), ..Default::default() })
        .unwrap();
    assert!(!book.style(0).get(pos("A1")).wrap);
    book.type_text(0, pos("A1"), "1行目\n書き換え").unwrap();
    assert!(!book.style(0).get(pos("A1")).wrap);

    // 複数セルに一括で改行を入れても、1回の操作でまとめて wrap が付き1回で戻る。
    book.set_cells(
        0,
        "貼り付け",
        vec![
            (pos("B1"), Cell::from(Content::Text("あ\nい".into()))),
            (pos("B2"), Cell::from(Content::Text("改行なし".into()))),
            (pos("B3"), Cell::from(Content::Text("う\nえ".into()))),
        ],
    )
    .unwrap();
    assert!(book.style(0).get(pos("B1")).wrap);
    assert!(!book.style(0).get(pos("B2")).wrap);
    assert!(book.style(0).get(pos("B3")).wrap);
    assert_eq!(book.rows_to_fit(), vec![(0, vec![1, 3])]);

    book.undo().unwrap();
    assert!(!book.style(0).get(pos("B1")).wrap);
    assert!(!book.style(0).get(pos("B3")).wrap);
    assert_eq!(book.value(0, pos("B1")), Value::Empty);
    assert_eq!(book.value(0, pos("B3")), Value::Empty);
}

#[test]
fn rows_waiting_to_fit_follow_later_changes() {
    let mut book = Book::new();
    let wrap = StylePatch { wrap: Some(true), ..Default::default() };
    book.apply_style(0, area("A1:A9"), &wrap).unwrap();
    book.fit_rows(&[]);
    let text = |text: &str| Cell::from(Content::Text(text.into()));
    // 測る前に、次の変更が続いても残る。
    book.set_cells(0, "入力", vec![(pos("A3"), text("a"))]).unwrap();
    book.set_cells(0, "入力", vec![(pos("A5"), text("b"))]).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![3, 5])]);
    book.insert(0, Axis::Rows, 4, 2).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![3, 7])]);
    book.delete(0, Axis::Rows, 1, 3).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![4])]);
    book.fit_rows(&[(0, 4, 60.)]);
    assert!(book.rows_to_fit().is_empty());
    assert_eq!(book.sizes(0).row_height(4), 60.);
}

#[test]
fn undo_measures_rows_that_shared_a_fit_again() {
    let mut book = Book::new();
    let text = |text: &str| Cell::from(Content::Text(text.into()));
    // 測る前に2つの変更が続き、高さは後の変更にまとめて付く。
    book.set_cells(0, "入力", vec![(pos("A3"), text("a\nb"))]).unwrap();
    book.insert(0, Axis::Rows, 1, 2).unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![5])]);
    book.fit_rows(&[(0, 5, 60.)]);
    book.undo().unwrap();
    assert_eq!(book.rows_to_fit(), vec![(0, vec![3])]);
    let revision = book.revision();
    book.fit_rows(&[(0, 3, 60.)]);
    assert_eq!((book.sizes(0).row_height(3), book.revision()), (60., revision));
    book.redo().unwrap();
    assert_eq!(book.sizes(0).row_height(5), 60.);
    book.undo().unwrap();
    book.fit_rows(&[(0, 3, 60.)]);
    book.undo().unwrap();
    assert!(book.rows_to_fit().is_empty());
    assert_eq!(book.sizes(0).row_height(3), DEFAULT_HEIGHT);
}
