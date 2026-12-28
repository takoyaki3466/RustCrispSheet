//! 読み書きの速さを測る。
//! `cargo run --profile speed -p table_editor_core -p table_editor_io --example file_speed -- <フォルダ>`

use std::path::Path;
use std::time::Instant;

use table_editor_core::Pos;
use table_editor_io::{Document, Watch, csv::CsvChoice};

fn main() {
    let folder = std::env::args().nth(1).expect("作業用のフォルダを指定してください");
    let folder = Path::new(&folder);
    let (csv, xlsx) = (folder.join("speed.csv"), folder.join("speed.xlsx"));
    let mut text = String::from("番号,名前,日付,数,単価,金額,割合,区分,備考,印\r\n");
    for row in 1..1_000_000u32 {
        let (count, price) = (row % 97, row % 1009);
        text += &format!(
            "{row},名前{},2026/7/{},{count},{price},{},0.{:03},{},,{}\r\n",
            row % 5000,
            row % 28 + 1,
            count * price,
            row % 1000,
            ["東", "西", "南", "北"][row as usize % 4],
            row.is_multiple_of(2),
        );
    }
    std::fs::write(&csv, &text).unwrap();
    println!("CSV 100万行×10列（{} MB）", text.len() >> 20);
    drop(text);

    let watch = Watch::default();
    let time = |name: &str, run: &mut dyn FnMut()| {
        let start = Instant::now();
        run();
        println!("{name}: {:.2} 秒", start.elapsed().as_secs_f32());
    };
    let mut document = Document::new();
    time("CSV を開く", &mut || {
        document = Document::open(&csv, CsvChoice::default(), &watch).unwrap();
    });
    time("1セル直す", &mut || {
        document.book.type_text(0, Pos::new(500_000, 4), "5").unwrap();
    });
    time("CSV を保存", &mut || document.save(0, false, &watch).unwrap());
    time("xlsx で保存", &mut || document.save_as(&xlsx, 0, &watch).unwrap());
    drop(document);
    let mut document = Document::new();
    time("xlsx を開く", &mut || {
        document = Document::open(&xlsx, CsvChoice::default(), &watch).unwrap();
    });
    document.book.type_text(0, Pos::new(2, 11), "=SUM(F2:F1000000)").unwrap();
    println!("合計 {:?}", document.book.value(0, Pos::new(2, 11)));
    time("xlsx を保存", &mut || document.save(0, false, &watch).unwrap());
}
