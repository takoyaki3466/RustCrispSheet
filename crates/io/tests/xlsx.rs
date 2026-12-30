//! xlsx の往復。変えていない内容が残り、変えた所が正しく書かれるか。

mod common;

use std::io::Cursor;

use common::{dump, names, part, sample, sample_with};
use rust_crisp_sheet_core::{Area, Axis, Book, Cell, Content, Pos, Value};
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};
use rust_crisp_sheet_io::{Error, Watch};

fn at(text: &str) -> Pos {
    Area::parse(text).unwrap().first
}

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(opened: &Opened) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(&opened.book, &opened.template, out, &Watch::default()).unwrap().into_inner()
}

/// 変えて保存し、開き直した内容が、保存する前と同じことを確かめる。
fn change(edit: impl FnOnce(&mut Book)) -> Vec<u8> {
    let mut opened = load(sample());
    edit(&mut opened.book);
    let bytes = write(&opened);
    assert_eq!(dump(&load(bytes.clone()).book), dump(&opened.book));
    bytes
}

#[test]
fn values_and_formulas_are_read() {
    let opened = load(sample());
    let book = &opened.book;
    let value = |sheet, place| book.value(sheet, at(place));
    assert_eq!(value(0, "A2"), Value::Text("りんご".into()));
    assert_eq!(value(0, "F1"), Value::Text("太い細い".into()));
    assert_eq!(value(0, "G4"), Value::Text(" 007 ".into()));
    assert_eq!(value(0, "F3"), Value::Bool(true));
    assert_eq!(book.formula(0, at("D4")).as_deref(), Some("=B4*C4"));
    assert_eq!(value(1, "A1"), Value::Number(3595.));
    assert_eq!(value(1, "A2"), Value::Number(10.));
    assert_eq!(value(1, "A4"), Value::Number(3595.));
    // 外部のブックは読まない。残っていた結果を見せる。
    assert_eq!(value(1, "B2"), Value::Number(84.));
    assert_eq!(opened.notes.len(), 1, "{:?}", opened.notes);
}

#[test]
fn an_unchanged_book_is_written_byte_for_byte() {
    let bytes = sample();
    assert_eq!(write(&load(bytes.clone())), bytes);
}

#[test]
fn only_the_changed_cell_is_rewritten() {
    let bytes = change(|book| book.type_text(0, at("B3"), "20").unwrap());
    let before = sample();
    for name in names(&before) {
        let same = ["xl/unknown/future.bin", "xl/styles.xml", "xl/tables/table1.xml"];
        if same.contains(&name.as_str()) || name.contains("drawing") || name.contains("chart") {
            assert_eq!(part(&bytes, &name), part(&before, &name), "{name}");
        }
    }
    assert!(!names(&bytes).contains(&"xl/calcChain.xml".to_owned()));
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<c r=\"B3\"><v>20</v></c>"), "{sheet}");
    assert!(sheet.contains("sparkline") && sheet.contains("tabColor"));
    assert!(sheet.contains("<c r=\"F1\" t=\"s\"><v>8</v></c>"), "飾りのある文字は触らない");
    assert!(part(&bytes, "xl/worksheets/sheet2.xml").contains("[1]外!$A$1*2"));
    assert!(part(&bytes, "xl/worksheets/sheet2.xml").contains("SUM(品目[金額])"));
    assert!(part(&bytes, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
}

#[test]
fn deleted_text_does_not_stay_in_the_file() {
    let bytes = change(|book| book.type_text(0, at("A4"), "公開").unwrap());
    let strings = part(&bytes, "xl/sharedStrings.xml");
    assert!(!strings.contains("秘密"), "{strings}");
    assert!(strings.contains("フト"));
}

#[test]
fn inserted_rows_move_everything_that_points_at_them() {
    let bytes = change(|book| book.insert(0, Axis::Rows, 3, 2).unwrap());
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    for text in [
        "sqref=\"D2:D8\"",
        "sqref=\"B2:B8\"",
        "ref=\"F8:G8\"",
        "<xm:f>売上!D2:D8</xm:f>",
        "<brk id=\"6\"",
        "ht=\"24\"",
    ] {
        assert!(sheet.contains(text), "{text} がない：{sheet}");
    }
    assert!(part(&bytes, "xl/tables/table1.xml").contains("ref=\"A1:D8\""));
    assert!(part(&bytes, "xl/charts/chart1.xml").contains("売上!$D$2:$D$8"));
    let drawing = part(&bytes, "xl/drawings/drawing1.xml");
    assert!(drawing.contains("<xdr:row>4</xdr:row>"), "{drawing}");
    let workbook = part(&bytes, "xl/workbook.xml");
    assert!(workbook.contains("売上!$A$1:$D$8"), "{workbook}");
}

#[test]
fn table_columns_follow_the_sheet() {
    let bytes = change(|book| {
        book.delete(0, Axis::Columns, 3, 1).unwrap();
        book.type_text(0, at("B1"), "個数").unwrap();
    });
    let table = part(&bytes, "xl/tables/table1.xml");
    assert!(table.contains("ref=\"A1:C6\"") && table.contains("count=\"3\""), "{table}");
    assert!(table.contains("name=\"個数\"") && !table.contains("単価"), "{table}");
    assert!(part(&bytes, "xl/worksheets/sheet2.xml").contains("品目[金額]"));
}

#[test]
fn renaming_a_header_changes_the_formulas_that_use_it() {
    let bytes = change(|book| book.type_text(0, at("D1"), "合計").unwrap());
    let calc = part(&bytes, "xl/worksheets/sheet2.xml");
    assert!(calc.contains("SUM(品目[合計])"), "{calc}");
}

#[test]
fn a_table_without_its_header_becomes_plain_cells() {
    let bytes = change(|book| book.delete(0, Axis::Rows, 1, 1).unwrap());
    assert!(!names(&bytes).iter().any(|name| name.contains("table")));
    assert!(!part(&bytes, "[Content_Types].xml").contains("table1"));
    assert!(!part(&bytes, "xl/worksheets/sheet1.xml").contains("tablePart"));
    assert!(!part(&bytes, "xl/worksheets/sheet2.xml").contains("品目"));
    // 固定した行を消すと、画面でも固定が外れる。
    assert!(!part(&bytes, "xl/worksheets/sheet1.xml").contains("<pane"));
}

/// Excel は、固定した枠の左上や、スパークラインの参照がおかしいファイルを開かない。
#[test]
fn deleting_what_a_view_or_sparkline_uses_keeps_the_file_valid() {
    let bytes = change(|book| {
        book.delete(0, Axis::Rows, 2, 1).unwrap();
        book.delete(0, Axis::Columns, 4, 1).unwrap();
    });
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<pane ySplit=\"1\"") && sheet.contains("topLeftCell=\"A2\""));
    assert!(!sheet.contains("<xm:f>"), "{sheet}");
}

#[test]
fn sheets_can_be_moved_renamed_added_and_deleted() {
    let bytes = change(|book| {
        book.rename_sheet(0, "A&B '26").unwrap();
        book.move_sheet(1, 0).unwrap();
        let new = book.add_sheet().unwrap();
        book.type_text(new, at("B2"), "=Calc!A1").unwrap();
    });
    let workbook = part(&bytes, "xl/workbook.xml");
    assert!(workbook.contains("activeTab=\"0\""), "{workbook}");
    assert!(workbook.contains("localSheetId=\"1\""), "{workbook}");
    assert!(workbook.contains("'A&amp;B ''26'!$G$2"), "{workbook}");
    assert!(part(&bytes, "xl/charts/chart1.xml").contains("'A&amp;B ''26'!$D$2:$D$6"));

    let bytes = change(|book| book.delete_sheet(0).unwrap());
    let left = names(&bytes);
    for gone in ["sheet1", "chart1", "drawing1", "table1"] {
        assert!(!left.iter().any(|name| name.contains(gone)), "{gone} が残っている：{left:?}");
        assert!(!part(&bytes, "[Content_Types].xml").contains(gone));
    }
}

#[test]
fn spilling_formulas_are_written_as_dynamic_arrays() {
    let bytes = change(|book| {
        book.type_text(1, at("D1"), "=SEQUENCE(3)").unwrap();
        book.type_text(1, at("E1"), "=SORT(売上!B2:B6)").unwrap();
    });
    let calc = part(&bytes, "xl/worksheets/sheet2.xml");
    assert!(calc.contains("<f t=\"array\" ref=\"D1:D3\">_xlfn.SEQUENCE(3)</f>"), "{calc}");
    assert!(calc.contains("_xlfn._xlws.SORT("), "{calc}");
    assert!(calc.contains("cm=\"1\""));
    assert!(part(&bytes, "xl/metadata1.xml").contains("fDynamic=\"1\""));
    assert!(part(&bytes, "[Content_Types].xml").contains("/xl/metadata1.xml"));
}

#[test]
fn undoing_everything_writes_the_same_cells() {
    let bytes = change(|book| {
        book.insert(0, Axis::Rows, 2, 3).unwrap();
        book.delete(0, Axis::Columns, 2, 2).unwrap();
        book.delete_sheet(0).unwrap();
        while book.undo().unwrap().is_some() {}
    });
    let cells = |bytes: &[u8]| {
        let sheet = part(bytes, "xl/worksheets/sheet1.xml");
        sheet[sheet.find("<mergeCells").unwrap()..].replace('\n', "")
    };
    assert_eq!(cells(&bytes), cells(&sample()));
    let table = |bytes: &[u8]| part(bytes, "xl/tables/table1.xml").replace('\n', "");
    assert_eq!(table(&bytes), table(&sample()));
}

#[test]
fn a_new_book_can_be_written() {
    let mut book = Book::new();
    book.type_text(0, at("A1"), "あ\u{1}_x0041_\n<&>").unwrap();
    book.type_text(0, at("B2"), "=1/3").unwrap();
    book.type_text(0, at("C3"), "TRUE").unwrap();
    let template = Template::blank(book.first_names()).unwrap();
    let opened = Opened { book, template, notes: Vec::new() };
    let again = load(write(&opened));
    assert_eq!(dump(&again.book), dump(&opened.book));
    assert!(again.notes.is_empty());
}

/// 計算できない数式は、結果が残っていないファイル（openpyxl などが書くもの）でも消えない。
#[test]
fn unsupported_formulas_without_results_are_not_lost() {
    let calc = "xl/worksheets/sheet2.xml";
    let bytes = sample_with(calc, "[1]外!$A$1*2</f><v>84</v>", "[1]外!$A$1*2</f>");
    let mut opened = load(bytes);
    opened.book.type_text(1, at("D9"), "1").unwrap();
    assert!(part(&write(&opened), calc).contains("[1]外!$A$1*2"));
    opened.book.delete(1, Axis::Rows, 2, 1).unwrap();
    assert!(!part(&write(&opened), calc).contains("[1]外"));
    opened.book.undo().unwrap();
    assert!(part(&write(&opened), calc).contains("[1]外!$A$1*2"));
}

#[test]
fn deleting_the_totals_row_leaves_a_plain_table() {
    let mut parts = common::PARTS.to_vec();
    let table = include_str!("common/parts/table1.xml")
        .replace("ref=\"A1:D6\" totalsRowShown=\"0\"", "ref=\"A1:D6\" totalsRowCount=\"1\"")
        .replace("<autoFilter ref=\"A1:D6\"/>", "<autoFilter ref=\"A1:D5\"/>")
        .replace("name=\"数\"/>", "name=\"数\" totalsRowFunction=\"sum\"/>");
    parts.iter_mut().find(|(name, _)| name.contains("table1")).unwrap().1 = &table;
    let mut opened = load(common::pack(&parts));
    opened.book.delete(0, Axis::Rows, 6, 1).unwrap();
    let written = part(&write(&opened), "xl/tables/table1.xml");
    assert!(written.contains("ref=\"A1:D5\"") && !written.contains("totalsRowCount"), "{written}");
    assert!(!written.contains("totalsRowFunction"), "{written}");
}

#[test]
fn a_file_without_styles_gets_them_when_needed() {
    let bytes =
        sample_with("xl/_rels/workbook.xml.rels", "relationships/styles", "relationships/x");
    let mut opened = load(bytes);
    let date = Cell { format: Some("yyyy/m/d".into()), ..Content::Number(45_000.).into() };
    opened.book.set_cells(0, "日付", vec![(at("A9"), date)]).unwrap();
    let bytes = write(&opened);
    assert_eq!(load(bytes.clone()).book.cell(0, at("A9")).format.as_deref(), Some("yyyy/m/d"));
    assert!(part(&bytes, "[Content_Types].xml").contains("/xl/styles1.xml"));
}

/// 旧来の配列数式は、結果が範囲より小さくても、範囲と値を保つ。
#[test]
fn array_formulas_keep_their_area() {
    let calc = "xl/worksheets/sheet2.xml";
    let bytes = sample_with(
        calc,
        "</sheetData>",
        "<row r=\"6\"><c r=\"A6\"><f t=\"array\" ref=\"A6:C6\">1*2</f><v>2</v></c>\
         <c r=\"B6\"><v>2</v></c><c r=\"C6\"><v>2</v></c></row></sheetData>",
    );
    let mut opened = load(bytes);
    opened.book.type_text(1, at("D9"), "1").unwrap();
    assert_eq!(opened.book.value(1, at("C6")), Value::Number(2.));
    let sheet = part(&write(&opened), calc);
    assert!(sheet.contains("ref=\"A6:C6\">1*2</f>"), "{sheet}");
    assert!(sheet.contains("<c r=\"C6\"><v>2</v></c>"), "{sheet}");
}

#[test]
fn repeated_columns_do_not_pile_up() {
    let column = "<col min=\"1\" max=\"16384\" style=\"4\"/>".repeat(20_000);
    let sheet = "xl/worksheets/sheet1.xml";
    let mut parts: Vec<(&str, String)> =
        common::PARTS.iter().map(|(name, text)| (*name, (*text).to_owned())).collect();
    for (name, text) in &mut parts {
        if *name == sheet {
            *text = text.replace("<cols>", &format!("<cols>{column}"));
        }
        if *name == "xl/styles.xml" {
            *text = text.replace("</cellXfs>", "<xf numFmtId=\"49\"/></cellXfs>");
        }
    }
    let parts: Vec<(&str, &str)> = parts.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let opened = load(common::pack(&parts));
    assert_eq!(opened.book.column_kinds(0).count(), 16_384);
}

/// 乱数で選んだ操作を重ねても、保存して開き直した内容が同じになる。
#[test]
fn random_edits_survive_a_round_trip() {
    let threads: Vec<_> = (0..4u64)
        .map(|thread| {
            std::thread::spawn(move || {
                for seed in 0..60 {
                    random_edits(thread * 100 + seed);
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|thread| thread.join().unwrap());
}

fn random_edits(seed: u64) {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |limit: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as u32 % limit
    };
    let mut opened = load(sample());
    let mut log = Vec::new();
    for _ in 0..8 {
        let book = &mut opened.book;
        let sheets = book.sheet_names().count() as u32;
        let sheet = next(sheets) as usize;
        let axis = if next(2) == 0 { Axis::Rows } else { Axis::Columns };
        let (line, count) = (1 + next(7), 1 + next(2));
        let place = Pos::new(1 + next(7), 1 + next(7));
        let kind = next(9);
        log.push(format!("{kind} {sheet} {axis:?} {line} {count} {place}"));
        let done = match kind {
            0 | 1 => book.insert(sheet, axis, line, count),
            2 | 3 => book.delete(sheet, axis, line, count),
            4 => {
                let text = ["", "12", "字", "=SUM(A1:C3)", "=SEQUENCE(2)", "0012"];
                book.type_text(sheet, place, text[next(6) as usize])
            }
            5 => book.move_sheet(sheet, next(sheets) as usize),
            6 => book.rename_sheet(sheet, &format!("名 {}", next(99))),
            7 => book.undo().map(drop),
            _ => book.add_sheet().map(drop),
        };
        // 断られる操作（結果の広がる範囲への入力など）は、あってよい。
        drop(done);
    }
    let bytes = write(&opened);
    let again = load(bytes.clone());
    // テーブルの見出しは、保存するときに文字になり、空なら名前が付く。画面の側にも同じ文字を入れてから比べる。
    if let (true, Some(sheet)) =
        (names(&bytes).iter().any(|name| name.contains("table1")), opened.book.layout().now(0))
    {
        let table = part(&bytes, "xl/tables/table1.xml");
        let area = table.split("ref=\"").nth(1).unwrap().split('"').next().unwrap();
        let area = Area::parse(area).unwrap();
        for column in area.first.column..=area.last.column {
            let place = Pos::new(area.first.row, column);
            let content = again.book.cell(sheet, place).content;
            let cell = Cell { content, ..opened.book.cell(sheet, place) };
            opened.book.set_cells(sheet, "見出し", vec![(place, cell)]).unwrap();
        }
    }
    let (left, right) = (dump(&again.book), dump(&opened.book));
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter().filter(|line| !b.contains(line)).cloned().collect()
    };
    assert!(
        left == right,
        "{seed}: {log:#?}\n{:#?}\n{:#?}",
        only(&left, &right),
        only(&right, &left)
    );
}

#[test]
fn damaged_files_are_refused_with_a_reason() {
    let watch = Watch::default();
    let refuse = |bytes: Vec<u8>| match open(bytes.into(), &watch) {
        Ok(_) => panic!("開けてしまった"),
        Err(error) => error,
    };
    refuse(Vec::new());
    refuse(b"PK\x03\x04 broken".to_vec());
    refuse(b"a,b\n1,2\n".to_vec());
    let whole = sample();
    for length in [10, whole.len() / 3, whole.len() - 30] {
        refuse(whole[..length].to_vec());
    }
    refuse(sample_with("xl/worksheets/sheet1.xml", "</sheetData>", "</sheet"));
    refuse(sample_with("xl/_rels/workbook.xml.rels", "worksheets/sheet1.xml", "none.xml"));
    refuse(sample_with("xl/workbook.xml", "sheets>", "nothing>"));
    // 1バイトずつ壊しても、止まらずに答えを返す。
    for index in (0..whole.len()).step_by(37) {
        let mut bytes = whole.clone();
        bytes[index] ^= 0x55;
        drop(open(bytes.into(), &watch));
    }
    let watch = Watch::default();
    watch.cancel();
    assert!(matches!(open(whole.into(), &watch), Err(Error::Cancelled)));
}

#[test]
fn text_too_long_for_a_cell_is_reported() {
    let mut opened = load(sample());
    opened.book.type_text(0, at("A9"), &"あ".repeat(32_768)).unwrap();
    let result = save(&opened.book, &opened.template, Cursor::new(Vec::new()), &Watch::default());
    let message = result.err().unwrap().to_string();
    assert!(message.contains("売上") && message.contains("A9"), "{message}");
}
