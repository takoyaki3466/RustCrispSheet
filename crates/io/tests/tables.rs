//! テーブルの往復。

mod common;

use std::io::Cursor;

use common::{names, part, sample, sample_with};
use rust_crisp_sheet_core::filter::{Condition, Filter};
use rust_crisp_sheet_core::table::Total;
use rust_crisp_sheet_core::{Area, Book, Pos, Value};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(book: &Book, template: &Template) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(book, template, out, &Watch::default()).unwrap().into_inner()
}

fn at(text: &str) -> Pos {
    Pos::parse(text).unwrap()
}

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

#[test]
fn new_tables_are_written_and_read_back() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    for (place, text) in [("B2", "品名"), ("C2", "7"), ("B3", "りんご"), ("C3", "10"), ("C4", "20")]
    {
        book.type_text(1, at(place), text).unwrap();
    }
    let id = book.add_table(1, area("B2:C4"), true).unwrap();
    book.rename_table(1, id, "売上").unwrap();
    book.set_table_totals(1, id, true).unwrap();
    book.style_table(1, id, |table| {
        table.style = Some("TableStyleLight9".into());
        table.first_column = true;
    })
    .unwrap();
    book.type_text(1, at("E1"), "=SUM(売上[7])").unwrap();
    let mut filter = Filter::new(area("B2:C4")).unwrap();
    filter.set_condition(3, Condition::NotBlank);
    book.set_filter(1, Some(filter)).unwrap();
    let other = book.add_table(0, area("A1:B1"), true).unwrap();
    book.style_table(0, other, |table| table.style = None).unwrap();

    let bytes = write(&book, &Template::blank(book.first_names()).unwrap());
    let text = part(&bytes, "xl/tables/table2.xml");
    assert!(text.contains("displayName=\"売上\"") && text.contains("totalsRowFunction=\"sum\""));
    assert!(
        text.contains("totalsRowLabel=\"集計\"") && text.contains("<filterColumn colId=\"1\">")
    );
    assert!(!part(&bytes, "xl/worksheets/sheet2.xml").contains("<autoFilter"));

    let mut again = load(bytes.clone());
    let table = again.book.tables(1)[0].clone();
    assert_eq!((table.name.as_str(), table.area), ("売上", area("B2:C5")));
    assert!(table.totals && table.first_column && table.row_stripes);
    assert_eq!(again.book.value(1, at("C2")), Value::Text("7".into()));
    assert_eq!(again.book.table_total(1, &table, 3), Some(Total::Sum));
    assert_eq!(again.book.filter(1), book.filter(1));
    assert_eq!(again.book.value(1, at("E1")), Value::Number(30.));
    assert_eq!(again.book.tables(0)[0].style, None);

    // 開いて直す。
    again.book.set_filter(1, None).unwrap();
    again.book.remove_table(0, again.book.tables(0)[0].id).unwrap();
    let bytes = write(&again.book, &again.template);
    assert_eq!(names(&bytes).iter().filter(|name| name.starts_with("xl/tables/")).count(), 1);
    let text = part(&bytes, "xl/tables/table2.xml");
    assert!(text.contains("<autoFilter ref=\"B2:C4\"/>"), "{text}");
    assert!(!part(&bytes, "xl/worksheets/sheet1.xml").contains("tablePart"));
}

#[test]
fn growing_keeps_what_the_file_says() {
    let mut opened = load(sample());
    let sheet = 0;
    let table = opened.book.tables(sheet)[0].clone();
    assert_eq!(table.name, "品目");
    opened.book.rename_table(sheet, table.id, "商品").unwrap();
    opened.book.type_text(sheet, at("A7"), "新しい").unwrap();
    assert_eq!(opened.book.tables(sheet)[0].area, area("A1:D7"));
    opened.book.type_text(sheet, at("H1"), "=SUM(商品[数])").unwrap();
    let bytes = write(&opened.book, &opened.template);
    let text = part(&bytes, "xl/tables/table1.xml");
    assert!(text.contains("displayName=\"商品\"") && text.contains("ref=\"A1:D7\""), "{text}");
    let again = load(bytes);
    let formulas = |opened: &Opened| -> Vec<(Pos, String, Value)> {
        let all = opened.book.formulas(sheet);
        all.map(|(at, text)| (at, text.replace('$', ""), opened.book.value(sheet, at))).collect()
    };
    assert_eq!(formulas(&again), formulas(&opened));
}

#[test]
fn plain_cells_after_removing_a_table_keep_their_formulas() {
    let mut opened = load(sample());
    let values = |opened: &Opened| -> Vec<Value> {
        let book = &opened.book;
        let sheets = 0..book.sheet_names().count();
        sheets
            .flat_map(|s| {
                book.formulas(s).map(move |(at, _)| book.value(s, at)).collect::<Vec<_>>()
            })
            .collect()
    };
    let before = values(&opened);
    let id = opened.book.tables(0)[0].id;
    opened.book.remove_table(0, id).unwrap();
    let bytes = write(&opened.book, &opened.template);
    assert!(!names(&bytes).iter().any(|name| name.starts_with("xl/tables/")));
    assert_eq!(values(&load(bytes)), before);
}

/// シートに属さない名前の数式では、番地に直すときもシートの名前が要る。
#[test]
fn names_that_used_a_removed_table_point_at_its_sheet() {
    let extra = "売上!$G$2</definedName><definedName name=\"数の計\">SUM(品目[数])</definedName>";
    let mut opened = load(sample_with("xl/workbook.xml", "売上!$G$2</definedName>", extra));
    let id = opened.book.tables(0)[0].id;
    opened.book.remove_table(0, id).unwrap();
    let text = part(&write(&opened.book, &opened.template), "xl/workbook.xml");
    assert!(text.contains(">SUM(売上!$B$2:$B$6)<"), "{text}");
}
