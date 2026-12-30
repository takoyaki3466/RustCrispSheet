//! ブックの編集・計算・履歴。

use rust_crisp_sheet_core::{
    Axis, Book, Cell, ColumnKind, Content, EditError, ErrorKind, Pos, Value,
};

fn at(name: &str) -> Pos {
    Pos::parse(name).unwrap()
}

fn filled(cells: &[(&str, &str)]) -> Book {
    let mut book = Book::new();
    for (name, text) in cells {
        book.type_text(0, at(name), text).unwrap();
    }
    book
}

fn number(book: &Book, name: &str) -> f64 {
    match book.value(0, at(name)) {
        Value::Number(number) => number,
        other => panic!("{name} は数値ではない: {other:?}"),
    }
}

fn formula(book: &Book, sheet: usize, name: &str) -> String {
    match book.cell(sheet, at(name)).content {
        Content::Formula(text) => text,
        other => panic!("{name} は数式ではない: {other:?}"),
    }
}

type Item = (String, String, Cell, Value);

/// ブック全体の中身。元に戻ったかを比べるために使う。
fn snapshot(book: &Book) -> Vec<Item> {
    let mut all = Vec::new();
    for (sheet, name) in book.sheet_names().enumerate() {
        all.push((name.to_owned(), String::new(), Cell::default(), Value::Empty));
        for row in 1..=20 {
            for column in 1..=16 {
                let pos = Pos::new(row, column);
                let (cell, value) = (book.cell(sheet, pos), book.value(sheet, pos));
                if cell != Cell::default() || value != Value::Empty {
                    all.push((name.to_owned(), pos.to_string(), cell, value));
                }
            }
        }
    }
    all
}

#[test]
fn typed_text_is_not_changed() {
    let book =
        filled(&[("A1", "007"), ("A2", "1-2"), ("A3", "MARCH1"), ("A4", "12345678901234567")]);
    for (name, text) in
        [("A1", "007"), ("A2", "1-2"), ("A3", "MARCH1"), ("A4", "12345678901234567")]
    {
        assert_eq!(book.value(0, at(name)), Value::Text(text.into()));
        assert_eq!(book.cell(0, at(name)).content, Content::Text(text.into()));
    }
}

#[test]
fn column_kind_applies_only_to_new_input() {
    let mut book = filled(&[("A1", "2026/12/28")]);
    book.set_column_kind(0, 1, ColumnKind::Date).unwrap();
    assert_eq!(book.value(0, at("A1")), Value::Text("2026/12/28".into()));
    book.type_text(0, at("A2"), "2026/12/28").unwrap();
    assert_eq!(number(&book, "A2"), 46384.);
    assert_eq!(book.cell(0, at("A2")).format.as_deref(), Some("yyyy/mm/dd"));
    book.undo().unwrap();
    book.undo().unwrap();
    assert_eq!(book.column_kind(0, 1), ColumnKind::Auto);
}

#[test]
fn formulas_follow_their_inputs() {
    let mut book = filled(&[("A1", "1"), ("A2", "2"), ("B1", "=SUM(A1:A2)*2"), ("B2", "=B1+1")]);
    assert_eq!((number(&book, "B1"), number(&book, "B2")), (6., 7.));
    book.type_text(0, at("A1"), "10").unwrap();
    assert_eq!(number(&book, "B2"), 25.);
    // 値で上書きすると、数式は消える。
    book.type_text(0, at("B1"), "5").unwrap();
    assert_eq!(book.cell(0, at("B1")).content, Content::Number(5.));
    assert_eq!(number(&book, "B2"), 6.);
    book.type_text(0, at("B1"), "").unwrap();
    assert_eq!(book.cell(0, at("B1")), Cell::default());
    assert_eq!(number(&book, "B2"), 1.);
    assert_eq!(formula(&book, 0, "B2"), "=B1+1");
}

#[test]
fn wrong_formulas_change_nothing() {
    let mut book = filled(&[("A1", "1")]);
    for (text, part) in
        [("=SUM(A1", "足りません"), ("=(A1))", "多くあります"), ("=\"a", "閉じていません")]
    {
        let error = book.type_text(0, at("A1"), text).unwrap_err();
        assert!(matches!(error, EditError::Formula { .. }), "{text}: {error:?}");
        assert!(error.to_string().contains(part), "{text}: {error}");
    }
    assert_eq!(number(&book, "A1"), 1.);
    assert_eq!(book.undo_label(), Some("入力"));
    // 一部だけが誤っていても、全体を入れない。
    let cells = vec![
        (at("C1"), Cell::from(Content::Number(1.))),
        (at("C2"), Cell::from(Content::Formula("=1+".into()))),
    ];
    assert!(book.set_cells(0, "貼り付け", cells).is_err());
    assert_eq!(book.value(0, at("C1")), Value::Empty);
}

#[test]
fn each_book_has_its_own_history() {
    let mut first = filled(&[("A1", "1")]);
    let mut second = filled(&[("A1", "2")]);
    first.type_text(0, at("A1"), "10").unwrap();
    second.type_text(0, at("A1"), "20").unwrap();
    first.undo().unwrap();
    assert_eq!(number(&first, "A1"), 1.);
    assert_eq!(number(&second, "A1"), 20.);
    first.undo().unwrap();
    assert_eq!(first.undo().unwrap(), None);
    assert_eq!(number(&second, "A1"), 20.);
    assert_eq!(second.redo_label(), None);
}

#[test]
fn redo_ends_with_a_new_edit() {
    let mut book = filled(&[("A1", "1"), ("A1", "2")]);
    book.undo().unwrap();
    assert_eq!(book.redo_label(), Some("入力"));
    book.type_text(0, at("A2"), "3").unwrap();
    assert_eq!(book.redo().unwrap(), None);
    assert_eq!(number(&book, "A1"), 1.);
}

#[test]
fn inserting_and_deleting_rows_moves_references() {
    let mut book = filled(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("B1", "=SUM(A1:A3)"),
        ("B2", "=A3"),
        ("A5", "1.50"),
    ]);
    let before = snapshot(&book);
    book.insert(0, Axis::Rows, 2, 2).unwrap();
    assert_eq!(formula(&book, 0, "B1"), "=SUM(A1:A5)");
    assert_eq!(formula(&book, 0, "B4"), "=A5");
    assert_eq!(book.cell(0, at("A7")).format.as_deref(), Some("0.00"));
    book.undo().unwrap();
    assert_eq!(snapshot(&book), before);

    // 範囲の端の行を消すと範囲が縮む。戻すと、範囲も元の形になる。
    book.delete(0, Axis::Rows, 3, 1).unwrap();
    assert_eq!(formula(&book, 0, "B1"), "=SUM(A1:A2)");
    assert_eq!(book.value(0, at("B2")), Value::Error(ErrorKind::Ref));
    let after = snapshot(&book);
    book.undo().unwrap();
    assert_eq!(snapshot(&book), before);
    book.redo().unwrap();
    assert_eq!(snapshot(&book), after);
}

/// エンジンの不具合への対策（`Book::delete_lines`）が効いているか。
#[test]
fn formulas_stay_alive_after_deleting_and_inserting() {
    for axis in [Axis::Rows, Axis::Columns] {
        let mut book = filled(&[("F6", "=A1+1"), ("F5", "=A1"), ("E6", "=A1"), ("E5", "=A1")]);
        book.delete(0, axis, 5, 1).unwrap();
        book.insert(0, axis, 5, 1).unwrap();
        book.type_text(0, at("A1"), "9").unwrap();
        assert_eq!(formula(&book, 0, "F6"), "=A1+1");
        assert_eq!(number(&book, "F6"), 10.);
    }
}

#[test]
fn columns_carry_their_kinds() {
    let mut book = filled(&[("A1", "1"), ("B1", "=A1"), ("C1", "x")]);
    book.set_column_kind(0, 2, ColumnKind::Text).unwrap();
    let before = snapshot(&book);
    book.insert(0, Axis::Columns, 1, 1).unwrap();
    assert_eq!(book.column_kind(0, 3), ColumnKind::Text);
    assert_eq!(formula(&book, 0, "C1"), "=B1");
    book.undo().unwrap();
    book.delete(0, Axis::Columns, 2, 1).unwrap();
    assert_eq!(book.column_kind(0, 2), ColumnKind::Auto);
    book.undo().unwrap();
    assert_eq!(book.column_kind(0, 2), ColumnKind::Text);
    assert_eq!(snapshot(&book), before);
}

#[test]
fn cells_are_never_pushed_off_the_sheet() {
    let mut book = filled(&[("A1048576", "1"), ("XFD1", "1")]);
    let before = snapshot(&book);
    assert_eq!(book.insert(0, Axis::Rows, 5, 1), Err(EditError::OutOfRange));
    assert_eq!(book.insert(0, Axis::Columns, 5, 1), Err(EditError::OutOfRange));
    assert_eq!(book.insert(0, Axis::Rows, 0, 1), Err(EditError::OutOfRange));
    assert_eq!(book.delete(0, Axis::Rows, 1_048_576, 2), Err(EditError::OutOfRange));
    assert_eq!(number(&book, "A1048576"), 1.);
    assert_eq!(snapshot(&book), before);
}

#[test]
fn sheets_can_be_changed_and_restored() {
    let mut book = filled(&[("A1", "5")]);
    let second = book.add_sheet().unwrap();
    book.type_text(second, at("A1"), "=Sheet1!A1*2").unwrap();
    assert_eq!(book.value(second, at("A1")), Value::Number(10.));

    book.rename_sheet(0, "売上 表").unwrap();
    assert_eq!(formula(&book, second, "A1"), "='売上 表'!A1*2");
    assert_eq!(book.value(second, at("A1")), Value::Number(10.));
    let before = snapshot(&book);

    book.delete_sheet(0).unwrap();
    assert_eq!(book.value(0, at("A1")), Value::Error(ErrorKind::Ref));
    assert_eq!(book.delete_sheet(0), Err(EditError::LastSheet));
    book.undo().unwrap();
    assert_eq!(snapshot(&book), before);

    book.move_sheet(0, 1).unwrap();
    assert_eq!(book.sheet_names().collect::<Vec<_>>(), ["Sheet2", "売上 表"]);
    book.undo().unwrap();
    book.undo().unwrap();
    assert_eq!(formula(&book, second, "A1"), "=Sheet1!A1*2");
}

#[test]
fn a_lost_sheet_leaves_usable_formulas() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    book.type_text(0, at("A1"), "=Sheet2!A1*2").unwrap();
    let before = snapshot(&book);
    book.delete_sheet(1).unwrap();
    assert_eq!(formula(&book, 0, "A1"), "=#REF!*2");
    book.type_text(0, at("A1"), "1").unwrap();
    book.undo().unwrap();
    assert_eq!(formula(&book, 0, "A1"), "=#REF!*2");
    assert_eq!(book.value(0, at("A1")), Value::Error(ErrorKind::Ref));
    book.undo().unwrap();
    assert_eq!(snapshot(&book), before);
}

#[test]
fn unreachable_references_are_refused_without_a_trace() {
    let mut book = filled(&[("A1", "5")]);
    for (text, part) in [("=[1]Sheet1!A1", "ほかのブック"), ("=なし!A1", "「なし」というシート")]
    {
        let cells = vec![
            (at("B1"), Cell::from(Content::Number(2.))),
            (at("A1"), Cell::from(Content::Formula(text.into()))),
        ];
        let error = book.set_cells(0, "貼り付け", cells).unwrap_err();
        assert!(error.to_string().contains(part), "{error}");
        assert_eq!(book.cell(0, at("A1")).content, Content::Number(5.));
        assert_eq!(book.value(0, at("B1")), Value::Empty);
        assert_eq!(book.undo_label(), Some("入力"));
    }
}

#[test]
fn replacing_a_spill_forgets_its_values() {
    for (first, second, wanted) in
        [("=SEQUENCE(2,2)", "=SUM(B1:C5)", 0.), ("=SEQUENCE(2)", "=A2+1", 1.)]
    {
        let mut book = filled(&[("A1", first), ("A1", second)]);
        assert_eq!(number(&book, "A1"), wanted);
        book.undo().unwrap();
        assert_eq!(number(&book, "A1"), 1.);
        book.redo().unwrap();
        assert_eq!(number(&book, "A1"), wanted);
    }
}

#[test]
fn the_kind_of_the_last_column_comes_back() {
    let mut book = Book::new();
    book.set_column_kind(0, 16_384, ColumnKind::Text).unwrap();
    book.insert(0, Axis::Columns, 2, 1).unwrap();
    book.undo().unwrap();
    assert_eq!(book.column_kind(0, 16_384), ColumnKind::Text);
}

#[test]
fn sheet_names_are_checked() {
    let mut book = Book::new();
    book.add_sheet().unwrap();
    for name in ["", "a/b", "sheet2", "'a", &"あ".repeat(32)] {
        assert!(matches!(book.rename_sheet(0, name), Err(EditError::SheetName(_))), "{name}");
    }
    book.rename_sheet(0, "SHEET1").unwrap();
    assert_eq!(book.sheet_index("sheet1"), Some(0));
}

#[test]
fn spilled_results_are_not_contents() {
    let mut book = filled(&[("A1", "=SEQUENCE(3)")]);
    assert_eq!(number(&book, "A3"), 3.);
    assert_eq!(book.cell(0, at("A3")), Cell::default());
    let before = snapshot(&book);
    book.delete(0, Axis::Rows, 1, 1).unwrap();
    assert_eq!(book.value(0, at("A1")), Value::Empty);
    book.undo().unwrap();
    assert_eq!(snapshot(&book), before);
}

/// 決まった種の乱数で操作を重ね、すべて戻し、すべてやり直して、同じ形になるかを見る。
fn check_seeds(seeds: std::ops::Range<u64>) {
    let failures: Vec<_> = seeds.filter_map(|seed| undo_and_redo(seed).err()).collect();
    assert!(failures.is_empty(), "{}件: {}", failures.len(), failures[0]);
}

// 並行に走るように分ける。
#[test]
fn any_series_of_edits_can_be_undone_and_redone_1() {
    check_seeds(1..50);
}

#[test]
fn any_series_of_edits_can_be_undone_and_redone_2() {
    check_seeds(50..100);
}

#[test]
fn any_series_of_edits_can_be_undone_and_redone_3() {
    check_seeds(100..150);
}

#[test]
fn any_series_of_edits_can_be_undone_and_redone_4() {
    check_seeds(150..200);
}

/// 同じ中身を初めから入れ直したブック。差分だけの再計算が正しいかを比べるために使う。
fn rebuilt(book: &Book) -> Book {
    let mut fresh = Book::new();
    for _ in 1..book.sheet_names().count() {
        fresh.add_sheet().unwrap();
    }
    for sheet in 0..book.sheet_names().count() {
        let cells = (1..=20)
            .flat_map(|row| (1..=16).map(move |column| Pos::new(row, column)))
            .map(|pos| (pos, book.cell(sheet, pos)))
            .collect();
        fresh.set_cells(sheet, "作り直し", cells).unwrap();
    }
    fresh
}

fn undo_and_redo(seed: u64) -> Result<(), String> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut random = |limit: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % u64::from(limit)) as u32
    };
    let mut book = Book::new();
    book.add_sheet().unwrap();
    // 操作の名前と、その前後の形。形が変わらない入力は履歴に残らないので除く。
    let mut steps = Vec::new();
    for _ in 0..25 {
        let before = snapshot(&book);
        let sheet = random(2) as usize;
        let pos = Pos::new(random(6) + 1, random(4) + 1);
        let other = Pos::new(random(6) + 1, random(4) + 1);
        let axis = if random(2) == 0 { Axis::Rows } else { Axis::Columns };
        let (line, count) = (random(5) + 1, random(2) + 1);
        let text = match random(14) {
            0..=2 => random(100).to_string(),
            3 => format!("={other}+1"),
            4 => format!("=SUM(A1:{other})"),
            5 => format!("=SUM(Sheet1!{other}:{other})*2"),
            6 => "1,234.50".to_owned(),
            12 => format!("=SEQUENCE({},{})", random(3) + 1, random(2) + 1),
            13 => format!("=Sheet2!{other}"),
            7 => String::new(),
            8 => {
                book.insert(sheet, axis, line, count).unwrap();
                let name = format!("挿入 {sheet} {axis:?} {line} {count}");
                steps.push((name, before, snapshot(&book)));
                continue;
            }
            9 | 10 => {
                book.delete(sheet, axis, line, count).unwrap();
                let name = format!("削除 {sheet} {axis:?} {line} {count}");
                steps.push((name, before, snapshot(&book)));
                continue;
            }
            _ => {
                book.add_sheet().unwrap();
                steps.push(("シートの追加".to_owned(), before, snapshot(&book)));
                continue;
            }
        };
        let same = book.cell(sheet, pos) == book.read_input(sheet, pos, &text);
        book.type_text(sheet, pos, &text).unwrap();
        if !same {
            steps.push((format!("入力 {sheet} {pos} {text}"), before, snapshot(&book)));
        }
    }
    let check = |book: &Book, wanted: &[Item], what: String| {
        let now = snapshot(book);
        if now == wanted {
            return Ok(());
        }
        let only = |a: &[Item], b: &[Item]| {
            a.iter().filter(|x| !b.contains(x)).cloned().collect::<Vec<_>>()
        };
        Err(format!(
            "種 {seed} {what}\n 正: {:?}\n 誤: {:?}\n 操作: {:#?}",
            only(wanted, &now),
            only(&now, wanted),
            steps.iter().map(|(name, ..)| name).collect::<Vec<_>>()
        ))
    };
    check(&rebuilt(&book), &snapshot(&book), "初めから計算し直したとき".to_owned())?;
    for (number, (name, before, _)) in steps.iter().enumerate().rev() {
        book.undo().map_err(|error| format!("種 {seed} {name}: {error}"))?;
        check(&book, before, format!("{number} 番目「{name}」を戻したとき"))?;
    }
    for (number, (name, _, after)) in steps.iter().enumerate() {
        book.redo().map_err(|error| format!("種 {seed} {name}: {error}"))?;
        check(&book, after, format!("{number} 番目「{name}」をやり直したとき"))?;
    }
    check(&rebuilt(&book), &snapshot(&book), "やり直しの後に計算し直したとき".to_owned())
}

#[test]
fn dates_are_read_only_where_they_were_asked_for() {
    let mut book = Book::new();
    let (a, b) = (Pos::new(1, 1), Pos::new(1, 2));
    book.type_text(0, a, "2026/1/5").unwrap();
    assert_eq!(book.value(0, a), Value::Text("2026/1/5".into()));
    book.set_column_kinds(0, 1..=2, ColumnKind::Date).unwrap();
    book.type_text(0, b, "2026/1/5").unwrap();
    assert_eq!(book.value(0, b), Value::Number(46027.));
    // 型を戻しても、日付の表示形式が付いたセルでは日付のまま直せる。
    book.set_column_kinds(0, 1..=2, ColumnKind::Auto).unwrap();
    book.type_text(0, b, "2026/1/6").unwrap();
    assert_eq!(book.value(0, b), Value::Number(46028.));
    for _ in 0..3 {
        book.undo().unwrap();
    }
    assert_eq!(book.column_kind(0, 1), ColumnKind::Date);
    book.undo().unwrap();
    assert_eq!((book.column_kind(0, 1), book.column_kind(0, 2)), Default::default());
}
