//! 2つの表を比べて、挿入または削除された行と列を見つける（N7）。

use std::collections::HashMap;

use rust_crisp_sheet_core::layout::Structure;
use rust_crisp_sheet_core::{Axis, Book, Content, Value};

use crate::diff::{RowHash, longest_increasing};

/// 行（または列）の番号と、中身の印。中身のないものは入れない。
type Marks = Vec<(u32, u128)>;

/// 行と列を合わせてこの数までの表は、目印がなくても、動いていないとみなす。
const SMALL: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Move {
    /// 前の番号で、ここに入れる（またはここから消す）。
    at: u32,
    count: u32,
    insert: bool,
}

/// 前から後への、行（または列）の動きと、同じものと分かった行の数。動きは後ろのものから並べる。
/// 入れ替えがあるときと、場所を決められないときは `None`。
fn moves(before: &Marks, after: &Marks) -> Option<(Vec<Move>, usize)> {
    if before == after {
        return Some((Vec::new(), before.len()));
    }
    let once = |marks: &Marks| {
        let mut seen: HashMap<u128, Option<u32>> = HashMap::with_capacity(marks.len());
        for (line, mark) in marks {
            seen.entry(*mark).and_modify(|found| *found = None).or_insert(Some(*line));
        }
        seen
    };
    let (old, new) = (once(before), once(after));
    let anchors: Vec<(usize, usize)> = before
        .iter()
        .filter_map(|(line, mark)| {
            old.get(mark).copied().flatten()?;
            Some((*line as usize, new.get(mark).copied().flatten()? as usize))
        })
        .collect();
    let ordered = longest_increasing(&anchors);
    if ordered.len() != anchors.len() {
        return None;
    }

    let known = ordered.len();
    let old: HashMap<u32, u128> = before.iter().copied().collect();
    let new: HashMap<u32, u128> = after.iter().copied().collect();
    let same = |b: u32, a: u32| old.get(&b) == new.get(&a);
    let mut found = Vec::new();
    let (mut b, mut a) = (0, 0);
    for (next_b, next_a) in ordered {
        let (next_b, next_a) = (next_b as u32, next_a as u32);
        if next_b - b != next_a - a {
            // 同じ中身が並ぶ所は、両側から詰める。
            while b + 1 < next_b && a + 1 < next_a && same(b + 1, a + 1) {
                (b, a) = (b + 1, a + 1);
            }
            let (mut end_b, mut end_a) = (next_b, next_a);
            while b + 1 < end_b && a + 1 < end_a && same(end_b - 1, end_a - 1) {
                (end_b, end_a) = (end_b - 1, end_a - 1);
            }
            match (end_b - b - 1, end_a - a - 1) {
                (0, count) => found.push(Move { at: b + 1, count, insert: true }),
                (count, 0) => found.push(Move { at: b + 1, count, insert: false }),
                // 増減と書き換えが重なっていて、どの行が動いたか分からない。
                _ => return None,
            }
        }
        (b, a) = (next_b, next_a);
    }
    found.reverse();
    Some((found, known))
}

/// 行や列が動いても変わらない印。数式は、参照がずれるので、あることだけを見る。
/// 行の印に列の番号を入れると、列が増えただけで、すべての行が別のものに見える。
fn write_content(hash: &mut RowHash, content: &Content) {
    match content {
        Content::Formula(_) | Content::Kept(_) => hash.write_u8(9),
        Content::Number(number) => hash.write_value(&Value::Number(*number)),
        Content::Text(text) => hash.write_value(&Value::Text(text.clone())),
        Content::Bool(on) => hash.write_value(&Value::Bool(*on)),
        Content::Error(kind) => hash.write_value(&Value::Error(*kind)),
        Content::Empty => {}
    }
}

fn marks(book: &Book, sheet: usize, axis: Axis) -> Marks {
    let mut rows = Vec::new();
    let mut columns: std::collections::BTreeMap<u32, RowHash> = Default::default();
    book.visit_rows(sheet, |row, used| {
        let mut hash = RowHash::new();
        let mut any = false;
        for item in used.iter().filter(|item| item.cell.content != Content::Empty) {
            any = true;
            match axis {
                Axis::Rows => write_content(&mut hash, &item.cell.content),
                Axis::Columns => write_content(
                    columns.entry(item.column).or_insert_with(RowHash::new),
                    &item.cell.content,
                ),
            }
        }
        if any && axis == Axis::Rows {
            rows.push((row, hash.finish()));
        }
        true
    });
    match axis {
        Axis::Rows => rows,
        Axis::Columns => columns.into_iter().map(|(line, hash)| (line, hash.finish())).collect(),
    }
}

/// `before` のシートを `after` のシートにした、行と列の増減。`before` には、見つけたものを当てる。
/// 並べ替えなどで、どの行が動いたか分からないときは `None`。
pub(crate) fn find_moves(
    before: &mut Book,
    before_sheet: usize,
    after: &Book,
    after_sheet: usize,
) -> Option<Vec<Structure>> {
    let mut all = Vec::new();
    // 列が増えると行の印が変わり、行が増えると列の印が変わる。当ててから、もう一度見る。
    for _ in 0..4 {
        let mut settled = true;
        let (mut lines, mut known) = (0, 0);
        for axis in [Axis::Rows, Axis::Columns] {
            let old = marks(before, before_sheet, axis);
            let new = marks(after, after_sheet, axis);
            let (found, same) = moves(&old, &new)?;
            lines += old.len().min(new.len());
            known += same;
            for Move { at, count, insert } in found {
                let sheet = before_sheet;
                let change = if insert {
                    Structure::Insert { sheet, axis, at, count }
                } else {
                    Structure::Delete { sheet, axis, at, count }
                };
                before.replay(&change).ok()?;
                all.push(change);
                settled = false;
            }
            if !settled {
                break;
            }
        }
        if settled {
            // 目印になる行も列もないなら、動いていないとは言えない。小さい表は、場所で比べる。
            if known == 0 && lines > SMALL {
                return None;
            }
            return Some(all);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use rust_crisp_sheet_core::Pos;

    use super::*;

    fn book() -> Book {
        let mut book = Book::new();
        for row in 1..=8 {
            for (column, text) in [
                (1, format!("品{row}")),
                (2, format!("{}", row * 10)),
                (3, format!("=B{row}*2")),
                (4, "済".to_owned()),
            ] {
                book.type_text(0, Pos::new(row, column), &text).unwrap();
            }
        }
        book
    }

    fn found(change: impl FnOnce(&mut Book)) -> Option<Vec<Structure>> {
        let mut after = book();
        change(&mut after);
        find_moves(&mut book(), 0, &after, 0)
    }

    #[test]
    fn finds_inserted_and_deleted_lines() {
        let insert = |axis, at, count| Structure::Insert { sheet: 0, axis, at, count };
        let delete = |axis, at, count| Structure::Delete { sheet: 0, axis, at, count };
        assert_eq!(found(|_| {}), Some(vec![]));
        assert_eq!(
            found(|book| book.insert(0, Axis::Rows, 3, 2).unwrap()),
            Some(vec![insert(Axis::Rows, 3, 2)])
        );
        assert_eq!(
            found(|book| {
                book.delete(0, Axis::Rows, 2, 1).unwrap();
                book.insert(0, Axis::Rows, 6, 1).unwrap();
                book.type_text(0, Pos::new(6, 1), "新しい品").unwrap();
            }),
            Some(vec![insert(Axis::Rows, 7, 1), delete(Axis::Rows, 2, 1)])
        );
        assert_eq!(
            found(|book| book.insert(0, Axis::Columns, 2, 1).unwrap()),
            Some(vec![insert(Axis::Columns, 2, 1)])
        );
        assert_eq!(
            found(|book| {
                book.insert(0, Axis::Columns, 1, 1).unwrap();
                book.insert(0, Axis::Rows, 1, 1).unwrap();
            })
            .map(|all| all.len()),
            Some(2)
        );
    }

    #[test]
    fn edits_in_place_are_not_moves_and_sorting_is_refused() {
        let edits = |book: &mut Book| {
            book.type_text(0, Pos::new(3, 1), "別の品").unwrap();
            book.type_text(0, Pos::new(9, 1), "品9").unwrap();
            book.type_text(0, Pos::new(5, 4), "").unwrap();
        };
        assert_eq!(found(edits), Some(vec![]));
        let swap = |book: &mut Book| {
            for (row, name) in [(2, 6), (6, 2)] {
                book.type_text(0, Pos::new(row, 1), &format!("品{name}")).unwrap();
                book.type_text(0, Pos::new(row, 2), &format!("{}", name * 10)).unwrap();
            }
        };
        assert_eq!(found(swap), None);
        // 書き換えた行のとなりに足すと、どちらが新しい行か分からない。
        let unclear = |book: &mut Book| {
            book.type_text(0, Pos::new(4, 1), "変えた").unwrap();
            book.insert(0, Axis::Rows, 5, 1).unwrap();
            book.type_text(0, Pos::new(5, 1), "足した").unwrap();
        };
        assert_eq!(found(unclear), None);
    }
}
