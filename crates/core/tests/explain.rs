//! エラーの説明（P7）。

use rust_crisp_sheet_core::explain::{Explanation, explain};
use rust_crisp_sheet_core::{Axis, Book, ErrorKind, Pos};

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

#[track_caller]
fn check(cells: &[(&str, &str)], kind: ErrorKind, part: &str) -> Explanation {
    let book = filled(cells);
    let (last, _) = cells.last().unwrap();
    let found = explain(&book, 0, at(last)).expect("エラーになるはず");
    assert_eq!(found.kind, kind);
    assert!(found.causes.iter().any(|cause| cause.contains(part)), "{part}: {found:?}");
    found
}

#[test]
fn causes_are_specific() {
    use ErrorKind::*;
    check(&[("A1", "=1/B1")], Div, "B1 が空です");
    check(&[("B1", "0"), ("A1", "=1/B1")], Div, "B1 が 0 です");
    check(&[("A1", "=5/0")], Div, "0 で割っています");
    check(&[("A1", "=SUMM(1)")], Name, "SUM の打ち間違い");
    check(&[("A1", "=売上+1")], Name, "「売上」という名前はありません");
    check(&[("B1", "りんご"), ("A1", "=B1*2")], Value, "B1 は文字「りんご」です");
    let book = filled(&[("A1", "=NA()")]);
    assert!(explain(&book, 0, at("A1")).unwrap().causes.is_empty());
}

#[test]
fn lookups_tell_numbers_from_text() {
    let table = [("D1", "007"), ("E1", "x"), ("D2", "8"), ("E2", "y")];
    let with = |more: &[(&'static str, &'static str)]| [&table, more].concat();
    let lookup = ("A1", "=VLOOKUP(B1,D1:E2,2,FALSE)");
    check(&with(&[("B1", "7"), lookup]), ErrorKind::Na, "D1 の「007」は文字です");
    check(&with(&[("B1", "'8"), lookup]), ErrorKind::Na, "D2 の 8 は数値です");
    check(&with(&[("B1", "z"), lookup]), ErrorKind::Na, "「z」が、探す範囲にありません");
    check(&with(&[lookup]), ErrorKind::Na, "空です");
}

#[test]
fn the_first_failing_cell_is_shown() {
    let found = check(
        &[("A1", "=1/0"), ("B1", "=A1+1"), ("C1", "=SUM(B1:B3)")],
        ErrorKind::Div,
        "0 で割って",
    );
    assert_eq!(found.source, Some((0, at("A1"))));
    let book = filled(&[("A1", "=1/0")]);
    assert_eq!(explain(&book, 0, at("A1")).unwrap().source, None);
    assert_eq!(explain(&book, 0, at("B9")), None);
}

#[test]
fn cycles_are_listed() {
    let found = check(&[("A1", "=B1"), ("B1", "=C1+1"), ("C1", "=A1")], ErrorKind::Circ, "→");
    assert!(found.causes[0].starts_with("C1 → A1 → B1 → C1"), "{found:?}");
    check(&[("A1", "=A1+1")], ErrorKind::Circ, "A1 → A1");
}

#[test]
fn removed_references_are_explained() {
    let mut book = filled(&[("A1", "1"), ("C1", "=A1")]);
    book.delete(0, Axis::Columns, 1, 1).unwrap();
    let found = explain(&book, 0, at("B1")).unwrap();
    assert_eq!(found.kind, ErrorKind::Ref);
    assert!(found.causes[0].contains("削除されました"), "{found:?}");
}

#[test]
fn only_errors_that_reach_the_cell_are_followed() {
    for text in ["=COUNT(A1)/0", "=IFERROR(A1,0)/0", "=ISERROR(A1)/0"] {
        let found = check(&[("A1", "=1/0"), ("B1", text)], ErrorKind::Div, "0 で割って");
        assert_eq!(found.source, None, "{text}");
    }
}

#[test]
fn successful_lookups_are_not_blamed() {
    let found = check(
        &[("C1", "a"), ("D1", "1"), ("A1", "=VLOOKUP(\"A\",C1:D1,2,0)+VLOOKUP(\"z\",C1:D1,2,0)")],
        ErrorKind::Na,
        "「z」",
    );
    assert_eq!(found.causes.len(), 1, "{found:?}");
}
