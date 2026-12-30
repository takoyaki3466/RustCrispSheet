//! ピボットテーブルの往復。

mod common;

use std::collections::BTreeMap;
use std::io::Cursor;

use common::{names, part};
use rust_crisp_sheet_core::pivot::{Field, Item, Measure, Part, Setup, Summary};
use rust_crisp_sheet_core::{Book, Cell, Content, Pos, Value};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(book: &Book, template: &Template) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(book, template, out, &Watch::default()).unwrap().into_inner()
}

fn blank() -> Template {
    Template::blank(&["Sheet1".to_owned()]).unwrap()
}

/// ピボットの部品と、その中身。
fn parts(bytes: &[u8]) -> BTreeMap<String, String> {
    let found = names(bytes).into_iter().filter(|name| name.contains("pivot"));
    found.map(|name| (name.clone(), part(bytes, &name))).collect()
}

fn at(text: &str) -> Pos {
    Pos::parse(text).unwrap()
}

/// A1:E13 に、日付・地域・品名・売上・済み。
fn book() -> Book {
    let mut book = Book::new();
    let mut cells: Vec<(Pos, Cell)> = ["日付", "地域", "品名", "売上", "済み"]
        .into_iter()
        .zip(1..)
        .map(|(text, column)| (Pos::new(1, column), Content::Text(text.into()).into()))
        .collect();
    for index in 0..12u32 {
        let row = index + 2;
        let date = Content::Number(45_292. + f64::from(index * 47));
        cells.push((Pos::new(row, 1), Cell { content: date, format: Some("yyyy/m/d".into()) }));
        let area = ["東京", "大阪", "名古屋\n<港>"][index as usize % 3];
        cells.push((Pos::new(row, 2), Content::Text(area.into()).into()));
        if index != 7 {
            let item = ["りんご", "みかん"][index as usize % 2];
            cells.push((Pos::new(row, 3), Content::Text(item.into()).into()));
        }
        let price = Content::Number(f64::from(index * 1250) + 0.5);
        cells.push((Pos::new(row, 4), Cell { content: price, format: Some("#,##0.0".into()) }));
        cells.push((Pos::new(row, 5), Content::Bool(index % 4 == 0).into()));
    }
    book.set_cells(0, "表", cells).unwrap();
    book
}

/// 形の違う5つの組み立て方。
fn setups(book: &Book) -> Vec<Setup> {
    let source = book.read_pivot_source("Sheet1!A1:E13", 0).unwrap();
    let field = |name: &str, part| Field::new(name, part);
    let sum = || Measure::new("売上", Summary::Sum);
    let mut simple = Setup::new(source.clone());
    simple.rows = vec![field("地域", Part::Whole)];
    simple.values = vec![sum()];
    let mut dates = simple.clone();
    dates.rows = vec![field("日付", Part::Year), field("日付", Part::Month)];
    dates.columns = vec![field("地域", Part::Whole)];
    dates.filters = vec![field("品名", Part::Whole), field("済み", Part::Whole)];
    dates.filters[0].only = Some(Item::Text("りんご".into()));
    let mut many = simple.clone();
    many.rows = vec![field("地域", Part::Whole), field("品名", Part::Whole)];
    many.rows[0].hidden = vec![Item::Text("大阪".into())];
    many.columns = vec![field("日付", Part::Year), field("済み", Part::Whole)];
    many.values = Summary::ALL.map(|summary| Measure::new("売上", summary)).to_vec();
    let mut plain = many.clone();
    plain.columns.clear();
    plain.filters = vec![field("日付", Part::Month)];
    plain.filters[0].hidden = vec![Item::Month(1), Item::Month(2)];
    plain.subtotals = false;
    plain.total_row = false;
    let mut whole = simple.clone();
    whole.rows = vec![field("日付", Part::Whole)];
    whole.columns = vec![field("売上", Part::Whole)];
    whole.values = vec![Measure::new("品名", Summary::Count)];
    whole.total_column = false;
    vec![simple, dates, many, plain, whole]
}

fn cells(book: &Book, sheet: usize) -> Vec<(Pos, Value)> {
    let mut found = Vec::new();
    book.visit_rows(sheet, |row, used| {
        found.extend(used.iter().map(|item| {
            let at = Pos::new(row, item.column);
            (at, book.value(sheet, at))
        }));
        true
    });
    found
}

/// Excel で開いて比べるために、ファイルと、アプリでの値を残す。
fn keep(name: &str, bytes: &[u8]) {
    if let Ok(folder) = std::env::var("TE_XLSX") {
        let book = load(bytes.to_vec()).book;
        let mut text = String::new();
        for (sheet, title) in book.sheet_names().enumerate().skip(1) {
            for (at, value) in cells(&book, sheet) {
                let value = value.to_string().replace('\n', "/");
                text.push_str(&format!("{name}|{title}|{at}|{value}\n"));
            }
        }
        std::fs::write(format!("{folder}/{name}.txt"), text).unwrap();
        std::fs::write(format!("{folder}/{name}.xlsx"), bytes).unwrap();
    }
}

#[test]
fn every_shape_survives() {
    let mut book = book();
    let wanted = setups(&book);
    for setup in &wanted {
        book.add_pivot(None, setup.clone()).unwrap();
    }
    let bytes = write(&book, &blank());
    keep("pivots", &bytes);
    let opened = load(bytes.clone());
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
    for (index, setup) in wanted.iter().enumerate() {
        let sheet = index + 1;
        let (old, new) = (&book.pivots(sheet)[0], &opened.book.pivots(sheet)[0]);
        // 元の列に合わせた表示形式は、ファイルから読むと、その値のものになる。
        let mut read = Setup::clone(new.setup.as_ref().unwrap());
        read.values.iter_mut().for_each(|value| value.format = None);
        assert_eq!(read, *setup, "{sheet}");
        assert_eq!(
            (&new.name, new.area, new.filters, new.head, &new.marks),
            (&old.name, old.area, old.filters, old.head, &old.marks)
        );
        assert_eq!(cells(&opened.book, sheet), cells(&book, sheet));
        assert!(!opened.book.is_pivot_stale(sheet, new.id).unwrap(), "{sheet}");
    }
    // 直していなければ、部品も変わらない。
    let mut opened = opened;
    opened.book.type_text(0, at("H1"), "メモ").unwrap();
    let same = write(&opened.book, &opened.template);
    for (name, text) in &parts(&bytes) {
        assert_eq!(parts(&same).get(name), Some(text), "{name}");
    }
}

#[test]
fn changed_and_removed_pivots_are_written() {
    let mut book = book();
    for setup in setups(&book) {
        book.add_pivot(None, setup).unwrap();
    }
    let mut opened = load(write(&book, &blank()));
    let book = &mut opened.book;
    let removed = book.pivots(2)[0].id;
    book.remove_pivot(2, removed).unwrap();
    book.type_text(0, at("D2"), "99999").unwrap();
    book.insert(0, rust_crisp_sheet_core::Axis::Rows, 1, 3).unwrap();
    book.rename_sheet(0, "売上 '24").unwrap();
    book.change_pivot(1, 1, |setup| {
        setup.columns = vec![Field::new("日付", Part::Month)];
        setup.values[0].summary = Summary::Max;
    })
    .unwrap();
    let bytes = write(book, &opened.template);
    keep("pivots2", &bytes);
    let again = load(bytes.clone());
    let setup = |book: &Book| {
        let mut setup = Setup::clone(book.pivots(1)[0].setup.as_ref().unwrap());
        setup.values[0].format = None;
        setup
    };
    assert_eq!(setup(&again.book), setup(&opened.book));
    assert!(again.book.pivots(2).is_empty());
    assert!(again.book.is_pivot_stale(3, 1).unwrap());
    let caches =
        parts(&bytes).into_keys().filter(|name| name.contains("pivotCacheDefinition")).count();
    assert_eq!(caches, 4);
    let workbook = part(&bytes, "xl/workbook.xml");
    assert_eq!(workbook.matches("<pivotCache ").count(), 4, "{workbook}");
}

/// 空の行、年の終わりの日、混ざった型、テーブルを元にしたもの。
#[test]
fn unusual_sources_survive() {
    let mut book = book();
    let date =
        |serial: f64| Cell { content: Content::Number(serial), format: Some("yyyy/m/d".into()) };
    let text = |text: &str| Cell::from(Content::Text(text.into()));
    let blank_cells = (1..=5).map(|column| (Pos::new(7, column), Cell::default())).collect();
    book.set_cells(0, "空の行", blank_cells).unwrap();
    // 2023年12月31日と、2024年12月31日の夕方。
    let changes = vec![
        (at("A2"), date(45_291.)),
        (at("A9"), date(45_657.75)),
        (at("C3"), Content::Number(12.).into()),
        (at("C4"), Content::Bool(true).into()),
        (at("C5"), text("12")),
        (at("D6"), text("なし")),
    ];
    book.set_cells(0, "混ぜる", changes).unwrap();
    let source = book.read_pivot_source("Sheet1!A1:E13", 0).unwrap();
    let mut mixed = Setup::new(source.clone());
    mixed.rows = vec![Field::new("品名", Part::Whole)];
    mixed.columns = vec![Field::new("済み", Part::Whole)];
    mixed.values = vec![Measure::new("売上", Summary::Sum), Measure::new("売上", Summary::Count)];
    let mut days = Setup::new(source);
    days.rows = vec![Field::new("日付", Part::Whole)];
    days.values = vec![Measure::new("売上", Summary::Max)];
    book.add_pivot(None, mixed).unwrap();
    book.add_pivot(None, days).unwrap();

    // 空の日付がないテーブル。
    let ledger = book.add_sheet().unwrap();
    let mut lines = vec![(at("A1"), text("日付")), (at("B1"), text("金額"))];
    for (row, serial) in (2..).zip([45_291., 45_292., 45_657.75, 45_658., 45_688.]) {
        lines.push((Pos::new(row, 1), date(serial)));
        lines.push((Pos::new(row, 2), Content::Number(f64::from(row)).into()));
    }
    book.set_cells(ledger, "表", lines).unwrap();
    book.add_table(ledger, rust_crisp_sheet_core::Area::parse("A1:B6").unwrap(), true).unwrap();
    let name = book.tables(ledger)[0].name.clone();
    let mut table = Setup::new(book.read_pivot_source(&name, 0).unwrap());
    table.rows = vec![Field::new("日付", Part::Year), Field::new("日付", Part::Month)];
    table.values = vec![Measure::new("金額", Summary::Sum)];
    book.add_pivot(None, table.clone()).unwrap();

    let bytes = write(&book, &blank());
    keep("pivots3", &bytes);
    let opened = load(bytes);
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
    for sheet in [1, 2, 4] {
        assert_eq!(cells(&opened.book, sheet), cells(&book, sheet));
        assert_eq!(opened.book.is_pivot_stale(sheet, 1), Ok(false));
    }
    let read = opened.book.pivots(4)[0].setup.as_ref().unwrap();
    assert_eq!((&read.source, &read.rows), (&table.source, &table.rows));
}

/// ファイルから読んだ後に元の表を動かしても、保存に残る。改行のある見出しも使える。
#[test]
fn moved_sources_and_broken_lines_in_headers_survive() {
    let mut book = book();
    book.set_cells(0, "見出し", vec![(at("B1"), Content::Text("地\n域".into()).into())]).unwrap();
    let mut wanted = Setup::new(book.read_pivot_source("Sheet1!A1:E13", 0).unwrap());
    wanted.rows = vec![Field::new("地\n域", Part::Whole)];
    wanted.values = vec![Measure::new("地\n域", Summary::Count)];
    book.add_pivot(None, wanted).unwrap();
    let mut opened = load(write(&book, &blank()));
    let source = rust_crisp_sheet_core::Area::parse("A1:E13").unwrap();
    opened.book.move_cells(0, source, 0, at("H20")).unwrap();
    let bytes = write(&opened.book, &opened.template);
    let mut again = load(bytes.clone()).book;
    let setup = again.pivots(1)[0].setup.clone().unwrap();
    assert_eq!(Book::pivot_source_text(&setup.source), "Sheet1!H20:L32");
    assert_eq!(setup.captions(), ["個数 / 地\n域"]);
    again.refresh_pivot(1, 1).unwrap();
    assert_eq!(cells(&again, 1), cells(&book, 1));
}
