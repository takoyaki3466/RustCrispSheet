//! ファイルから読んだ内容でブックを作り、構造の変更を追えるか。

use rust_crisp_sheet_core::load::{FormulaInput, Name, SheetInput, Target};
use rust_crisp_sheet_core::{Area, Axis, Book, Cell, Content, Pos, Value, book::canonical};

fn at(name: &str) -> Pos {
    Pos::parse(name).unwrap()
}

fn sheet(name: &str, numbers: &[(&str, f64)], formulas: &[(&str, &str)]) -> SheetInput {
    SheetInput {
        name: name.into(),
        cells: numbers.iter().map(|(p, n)| (at(p), Content::Number(*n).into())).collect(),
        formulas: formulas
            .iter()
            .map(|(p, text)| FormulaInput {
                at: at(p),
                text: (*text).into(),
                value: Value::Number(-1.),
                array: true,
                fixed: None,
                spread: Vec::new(),
            })
            .collect(),
        ..SheetInput::default()
    }
}

fn name(name: &str, sheet: usize, area: &str) -> Name {
    Name {
        name: name.into(),
        scope: None,
        target: Target::Area(sheet, Area::parse(area).unwrap()),
        ..Name::default()
    }
}

fn number(book: &Book, sheet: usize, place: &str) -> f64 {
    match book.value(sheet, at(place)) {
        Value::Number(number) => number,
        other => panic!("{place}: {other:?}"),
    }
}

#[test]
fn loads_values_formulas_and_names() {
    let mut book = Book::load(
        vec![
            sheet("計算", &[], &[("A1", "=SUM(Data!A1:A3)*Rate"), ("B1", "=A1+1")]),
            sheet("Data", &[("A1", 1.), ("A2", 2.), ("A3", 3.), ("C1", 10.)], &[]),
        ],
        vec![name("Rate", 1, "C1")],
    )
    .unwrap();
    assert_eq!(number(&book, 0, "B1"), 61.);
    assert!(book.undo_label().is_none());
    // 名前は、行の挿入・削除・元に戻すのどれにも付いてくる。
    book.insert(1, Axis::Rows, 1, 2).unwrap();
    book.type_text(1, at("C3"), "20").unwrap();
    assert_eq!(number(&book, 0, "B1"), 121.);
    book.delete(1, Axis::Columns, 3, 1).unwrap();
    assert!(matches!(book.value(0, at("A1")), Value::Error(_)));
    book.undo().unwrap();
    assert_eq!(number(&book, 0, "B1"), 121.);
    book.type_text(1, at("C3"), "30").unwrap();
    assert_eq!(number(&book, 0, "B1"), 181.);
    book.delete_sheet(1).unwrap();
    book.undo().unwrap();
    book.type_text(1, at("C3"), "1").unwrap();
    assert_eq!(number(&book, 0, "B1"), 7.);
}

#[test]
fn formulas_that_cannot_be_calculated_keep_their_results() {
    let texts = [
        ("B1", "=[1]Sheet1!A1+A2"),
        ("B2", "=NOSUCHFUNCTION(A2)"),
        ("B3", "=SUM(A1#)"),
        ("B4", "=GetData+A2"),
        ("B5", "=Lost!A1"),
    ];
    let hidden = Name {
        name: "GetData".into(),
        scope: None,
        target: Target::Unsupported,
        ..Name::default()
    };
    let mut book = Book::load(vec![sheet("S", &[("A2", 5.)], &texts)], vec![hidden]).unwrap();
    assert_eq!(book.kept(0).count(), 5);
    for (place, text) in texts {
        assert_eq!(number(&book, 0, place), -1.);
        assert_eq!(book.formula(0, at(place)).as_deref(), Some(text));
    }
    // 参照は、行の挿入と削除に付いてくる。
    book.insert(0, Axis::Rows, 2, 1).unwrap();
    assert_eq!(book.formula(0, at("B1")).unwrap(), "=[1]Sheet1!A1+A3");
    assert_eq!(book.formula(0, at("B3")).unwrap(), "=NOSUCHFUNCTION(A3)");
    book.delete(0, Axis::Rows, 3, 1).unwrap();
    assert_eq!(book.formula(0, at("B1")).unwrap(), "=[1]Sheet1!A1+#REF!");
    book.undo().unwrap();
    book.undo().unwrap();
    for (place, text) in texts {
        assert_eq!(book.formula(0, at(place)).as_deref(), Some(text));
    }
    // 上書きすれば、普通のセルになる。
    book.type_text(0, at("B1"), "=A2*2").unwrap();
    assert_eq!((number(&book, 0, "B1"), book.kept(0).count()), (10., 4));
    book.undo().unwrap();
    assert_eq!((number(&book, 0, "B1"), book.kept(0).count()), (-1., 5));
}

#[test]
fn spilled_results_and_self_references_load() {
    let book = Book::load(
        vec![sheet("S", &[], &[("A1", "=SEQUENCE(3)"), ("C1", "=C1+1"), ("D1", "=SUM(A1:A3)")])],
        Vec::new(),
    )
    .unwrap();
    assert_eq!((number(&book, 0, "A3"), number(&book, 0, "D1")), (3., 6.));
    assert_eq!(book.cell(0, at("A3")), Cell::default());
    assert!(matches!(book.value(0, at("C1")), Value::Error(_)));
}

#[test]
fn far_cells_are_fast_and_found() {
    let mut input = sheet("S", &[("A1", 1.), ("XFD1048576", 2.)], &[("B2", "=A1*3")]);
    let styled = Cell { content: Content::Empty, format: Some("0.00".into()) };
    input.cells.push((at("C500000"), styled));
    let start = std::time::Instant::now();
    let mut book = Book::load(vec![input], Vec::new()).unwrap();
    let seen = |book: &Book| {
        let mut seen = Vec::new();
        book.visit_rows(0, |row, cells| {
            seen.extend(cells.iter().map(|used| Pos::new(row, used.column).to_string()));
            true
        });
        seen
    };
    assert_eq!(seen(&book), ["A1", "B2", "C500000", "XFD1048576"]);
    book.add_sheet().unwrap();
    book.delete_sheet(0).unwrap();
    book.undo().unwrap();
    assert_eq!(seen(&book), ["A1", "B2", "C500000", "XFD1048576"]);
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

#[test]
fn rows_arrive_in_order() {
    let mut row = 0;
    let book = Book::load_rows("CSV", 3, |cells| {
        row += 1;
        cells.push(Content::Number(row.into()).into());
        cells.push(Cell { content: Content::Number(0.5), format: Some("0.00".into()) });
        row <= 100_000
    })
    .unwrap();
    assert_eq!(number(&book, 0, "A100000"), 100_000.);
    assert_eq!(book.cell(0, at("B7")).format.as_deref(), Some("0.00"));
    let too_wide = Book::load_rows("CSV", 1, |cells| {
        cells.extend([Cell::default(), Cell::default()]);
        true
    });
    assert!(too_wide.is_err());
}

/// 構造の記録から作り直した数式が、エンジンが書き換えた数式と同じになる。
#[test]
fn layout_agrees_with_the_engine() {
    let texts = [
        ("C20", "=A5+$B$6*SUM(A3:B9)"),
        ("D25", "=SUM(Two!A4:B12)+Two!C7"),
        ("E30", "=SUM(A:A)+SUM(6:8)"),
    ];
    let mut checked = 0;
    for seed in 1..=150u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut pick = |limit: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit) as u32
        };
        let numbers = [("A5", 1.), ("B6", 2.), ("C7", 3.)];
        let sheets = vec![sheet("One", &numbers, &texts), sheet("Two", &numbers, &texts)];
        let mut book = Book::load(sheets, Vec::new()).unwrap();
        for _ in 0..8 {
            let sheet = pick(2) as usize;
            let axis = if pick(3) == 0 { Axis::Columns } else { Axis::Rows };
            let line = 1 + pick(if axis == Axis::Rows { 15 } else { 4 });
            match pick(6) {
                0 | 1 => book.insert(sheet, axis, line, 1 + pick(3)).unwrap(),
                2 | 3 => book.delete(sheet, axis, line, 1 + pick(2)).unwrap(),
                4 => drop(book.undo().unwrap()),
                _ => book
                    .rename_sheet(sheet, &format!("名前 {}", pick(1000) * 2 + sheet as u32))
                    .unwrap(),
            }
        }
        let layout = book.layout();
        for first in 0..2 {
            let now = layout.now(first).unwrap();
            for (place, text) in texts {
                let Some(moved) = layout.pos(first, at(place)) else { continue };
                let wanted = canonical(&layout.formula(text, Some(first))).unwrap();
                assert_eq!(book.formula(now, moved), Some(wanted), "seed {seed} {text}");
                checked += 1;
            }
        }
    }
    assert!(checked > 400, "{checked}");
}

#[test]
fn old_formulas_never_hide_their_neighbours() {
    let mut input = sheet("S", &[("A1", 1.), ("A2", 2.), ("B2", 7.)], &[("B1", "=A1:A2")]);
    input.formulas.push(FormulaInput {
        at: at("D1"),
        text: "=A1:A2*2".into(),
        value: Value::Number(4.),
        array: false,
        fixed: None,
        spread: Vec::new(),
    });
    input.formulas[0].array = false;
    let book = Book::load(vec![input], Vec::new()).unwrap();
    assert_eq!((number(&book, 0, "B1"), number(&book, 0, "B2")), (-1., 7.));
    assert_eq!((number(&book, 0, "D1"), book.value(0, at("D2"))), (4., Value::Empty));
    assert_eq!(book.kept(0).count(), 2);
}

#[test]
fn spilled_areas_are_known() {
    let formulas = [("A1", "=SEQUENCE(3)"), ("B1", "=SEQUENCE(2,2)"), ("B3", "=SEQUENCE(1,3)")];
    let book = Book::load(vec![sheet("S", &[], &formulas)], Vec::new()).unwrap();
    let areas: Vec<String> = book.spill_areas(0).values().map(Area::to_string).collect();
    assert_eq!(areas, ["A1:A3", "B1:C2", "B3:D3"]);
}

#[test]
fn array_formulas_are_told_apart() {
    use rust_crisp_sheet_core::load::needs_array;
    for text in ["=SUM(A1:A3*2)", "=A1:A3", "=SUM(LEN(A1:A3))", "=-A1:A3", "=FILTER(A:A,B:B)"] {
        assert!(needs_array(text), "{text}");
    }
    for text in ["=SUM(A1:A3)*2", "=A1+B1", "=VLOOKUP(A1,B:C,2,FALSE)", "=LEN(A1)", "=@A1:A3"] {
        assert!(!needs_array(text), "{text}");
    }
}
