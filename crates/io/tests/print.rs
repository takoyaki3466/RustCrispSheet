//! 印刷の設定の往復。

mod common;

use std::io::Cursor;

use common::{part, sample};
use rust_crisp_sheet_core::print::{Margins, PAGE_NUMBERS, PrintSetup, Scale};
use rust_crisp_sheet_core::{Area, Axis, Book};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(book: &Book, template: &Template) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(book, template, out, &Watch::default()).unwrap().into_inner()
}

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

fn full() -> PrintSetup {
    PrintSetup {
        paper: 8,
        landscape: true,
        margins: Margins::NARROW,
        scale: Scale::Fit { wide: 1, tall: 0 },
        gridlines: true,
        headings: true,
        center_across: true,
        across_first: true,
        header: "&L表 & 図".into(),
        footer: PAGE_NUMBERS.into(),
        areas: vec![area("A1:C9"), area("E2:F3")],
        title_rows: Some((1, 2)),
        title_columns: Some((1, 1)),
        row_breaks: vec![5],
        column_breaks: vec![2],
        ..PrintSetup::default()
    }
}

#[test]
fn a_setup_survives_in_a_new_book() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    book.rename_sheet(1, "売上,2025").unwrap();
    book.set_print(1, full()).unwrap();
    let template = Template::blank(book.first_names()).unwrap();
    let bytes = write(&book, &template);
    let mut again = load(bytes);
    assert_eq!(again.book.print(1), &full());
    assert_eq!(again.book.print(0), &PrintSetup::default());
    // 元に戻す。
    again.book.set_print(1, PrintSetup::default()).unwrap();
    let bytes = write(&again.book, &again.template);
    assert_eq!(load(bytes.clone()).book.print(1), &PrintSetup::default());
    assert!(!part(&bytes, "xl/workbook.xml").contains("_xlnm"));
    again.book.undo().unwrap();
    assert_eq!(again.book.print(1), &full());
}

#[test]
fn the_sample_is_read_and_only_changes_are_written() {
    let mut opened = load(sample());
    let setup = opened.book.print(0).clone();
    assert_eq!(setup.areas, [area("A1:D6")]);
    assert_eq!(setup.row_breaks, [4]);
    opened.book.set_print(0, PrintSetup { landscape: true, ..setup }).unwrap();
    opened.book.insert(0, Axis::Rows, 2, 1).unwrap();
    let bytes = write(&opened.book, &opened.template);
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("orientation=\"landscape\"") && sheet.contains("tabColor"), "{sheet}");
    assert!(sheet.contains("<brk id=\"5\" max=\"16383\" man=\"1\"/>"), "{sheet}");
    let again = load(bytes);
    assert_eq!(again.book.print(0), opened.book.print(0));
    assert_eq!(again.book.print(0).areas, [area("A1:D7")]);
}
