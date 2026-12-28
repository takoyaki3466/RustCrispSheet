//! 中核の速さを測る。`cargo run --profile speed -p table_editor_core --example speed`

use std::time::Instant;

use table_editor_core::{Axis, Book, Cell, Content, Pos, Value};

const ROWS: u32 = 100_000;

fn main() {
    let mut book = Book::new();
    let measure = |name: &str, work: &mut dyn FnMut()| {
        let start = Instant::now();
        work();
        println!("{name}: {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    };
    let cells: Vec<(Pos, Cell)> = (1..=ROWS)
        .flat_map(|row| {
            [
                (Pos::new(row, 1), Content::Number(row.into()).into()),
                (Pos::new(row, 2), Content::Formula(format!("=A{row}*2")).into()),
            ]
        })
        .collect();
    measure("10万の値と10万の数式を入れて計算", &mut || {
        book.set_cells(0, "貼り付け", cells.clone()).unwrap();
    });
    let total = Pos::new(1, 4);
    book.type_text(0, total, &format!("=SUM(B1:B{ROWS})")).unwrap();
    measure("1セルの変更", &mut || book.type_text(0, Pos::new(10, 1), "0").unwrap());
    measure("行の挿入", &mut || book.insert(0, Axis::Rows, 500, 1).unwrap());
    measure("挿入を戻す", &mut || assert!(book.undo().unwrap().is_some()));
    measure("行の削除", &mut || book.delete(0, Axis::Rows, 500, 1).unwrap());
    measure("削除を戻す", &mut || assert!(book.undo().unwrap().is_some()));
    let wanted = f64::from(ROWS) * f64::from(ROWS + 1) - 20.;
    assert_eq!(book.value(0, total), Value::Number(wanted));
}
