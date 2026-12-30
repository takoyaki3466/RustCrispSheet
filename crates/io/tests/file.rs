//! ファイルの開閉、安全な保存、控えと復元。

mod common;

use common::{Folder, dump, part, sample};
use rust_crisp_sheet_core::style::StylePatch;
use rust_crisp_sheet_core::{Area, ColumnKind, Pos, Value};
use rust_crisp_sheet_io::backup::Backups;
use rust_crisp_sheet_io::csv::CsvChoice;
use rust_crisp_sheet_io::{Document, Error, Watch};

fn open(path: &std::path::Path) -> Document {
    Document::open(path, CsvChoice::default(), &Watch::default()).unwrap()
}

#[test]
fn csv_keeps_everything_that_was_not_changed() {
    let folder = Folder::new("csv");
    let (text, _, _) = encoding_rs::SHIFT_JIS.encode("番号,名\r\n0012,\"山,田\"\r\n1-2,=A1\r\n");
    let path = folder.put("名簿.csv", &text);
    let mut document = open(&path);
    assert_eq!(document.book.sheet_names().next(), Some("名簿"));
    document.save(0, false, &Watch::default()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), text.as_ref());
    document.book.type_text(0, Pos::new(3, 2), "鈴木").unwrap();
    assert!(document.is_changed());
    document.save(0, false, &Watch::default()).unwrap();
    assert!(!document.is_changed());
    let saved = std::fs::read(&path).unwrap();
    let (saved, _, _) = encoding_rs::SHIFT_JIS.decode(&saved);
    assert_eq!(saved, "番号,名\r\n0012,\"山,田\"\r\n1-2,鈴木\r\n");
}

/// 改行を入れると付く折り返しと、合わせた行の高さは、CSV の保存と変更の追跡を妨げない。
#[test]
fn line_breaks_in_csv_are_saved_and_tracked() {
    let folder = Folder::new("breaks");
    let path = folder.put("a.csv", b"id,memo\r\n01,\"x\"\r\n02,y\r\n");
    let mut document = open(&path);
    let at = Pos::new(3, 2);
    document.book.type_text(0, at, "1行目\n2行目").unwrap();
    assert_eq!(document.book.rows_to_fit(), vec![(0, vec![3])]);
    document.book.fit_rows(&[(0, 3, 44.)]);
    assert!(document.losses(&path).unwrap().is_empty());
    assert_eq!(document.changed_rows(0), Some(1));
    let changes = document.book.changes();
    assert_eq!(changes.iter().map(|change| change.at).collect::<Vec<_>>(), [at]);

    // 文字・折り返し・高さは一緒に戻り、変更もなくなる。
    document.book.undo().unwrap();
    assert!(document.book.changes().is_empty());
    assert!(!document.book.style(0).get(at).wrap);
    assert_ne!(document.book.sizes(0).row_height(3), 44.);
    document.book.redo().unwrap();
    assert_eq!(document.book.changes().len(), 1);
    assert_eq!(document.book.sizes(0).row_height(3), 44.);

    document.save(0, false, &Watch::default()).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(saved, "id,memo\r\n01,\"x\"\r\n02,\"1行目\n2行目\"\r\n");
    assert_eq!(open(&path).book.value(0, at), Value::Text("1行目\n2行目".into()));

    // 1行に戻しても、残った折り返しは書式と数えない。
    document.book.type_text(0, at, "1行").unwrap();
    assert!(document.losses(&path).unwrap().is_empty());

    // 利用者が付けた書式は、今までどおり知らせる。
    let bold = StylePatch { bold: Some(true), ..Default::default() };
    document.book.apply_style(0, Area::cell(at), &bold).unwrap();
    assert_eq!(document.losses(&path).unwrap().len(), 1);
}

#[test]
fn formats_can_be_changed_when_saving() {
    let folder = Folder::new("convert");
    let watch = Watch::default();
    let mut document = open(&folder.put("a.xlsx", &sample()));
    let csv = folder.0.join("a.csv");
    assert_eq!(document.losses(&csv).unwrap().len(), 3);
    assert!(document.losses(&folder.0.join("b.xlsx")).unwrap().is_empty());
    document.save_as(&csv, 1, &watch).unwrap();
    assert!(std::fs::read_to_string(&csv).unwrap().contains("3595"));

    let mut document = open(&csv);
    document.book.type_text(0, Pos::new(5, 1), "=SUM(A1:A2)").unwrap();
    let xlsx = folder.0.join("b.xlsx");
    document.save_as(&xlsx, 0, &watch).unwrap();
    assert_eq!(dump(&open(&xlsx).book), dump(&document.book));
    let refused = document.save_as(&folder.0.join("b.xlsm"), 0, &watch);
    assert!(matches!(refused, Err(Error::Unwritable(_))));
    assert!(!folder.0.join("b.xlsm").exists());
}

#[test]
fn changes_made_elsewhere_are_noticed() {
    let folder = Folder::new("outside");
    let watch = Watch::default();
    let path = folder.put("a.csv", b"1,2\n");
    let mut document = open(&path);
    // 日時だけが変わったときは、変更とは見なさない。
    std::thread::sleep(std::time::Duration::from_millis(30));
    std::fs::write(&path, b"1,2\n").unwrap();
    assert!(!document.changed_outside().unwrap());
    std::thread::sleep(std::time::Duration::from_millis(30));
    std::fs::write(&path, b"1,3\n").unwrap();
    document.book.type_text(0, Pos::new(1, 1), "9").unwrap();
    assert!(matches!(document.save(0, false, &watch), Err(Error::ChangedOutside)));
    assert_eq!(std::fs::read(&path).unwrap(), b"1,3\n");
    document.save(0, true, &watch).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"9,2\n");
    std::fs::remove_file(&path).unwrap();
    assert!(document.changed_outside().unwrap());
}

#[test]
fn a_failed_save_leaves_the_file_alone() {
    let folder = Folder::new("failed");
    let watch = Watch::default();
    let path = folder.put("a.xlsx", &sample());
    let mut document = open(&path);
    document.book.type_text(0, Pos::new(9, 1), &"x".repeat(40_000)).unwrap();
    assert!(document.save(0, false, &watch).is_err());
    assert!(document.is_changed());
    let cancelled = Watch::default();
    cancelled.cancel();
    document.book.type_text(0, Pos::new(9, 1), "x").unwrap();
    assert!(matches!(document.save(0, false, &cancelled), Err(Error::Cancelled)));
    assert_eq!(std::fs::read(&path).unwrap(), sample());

    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions.clone()).unwrap();
    assert!(matches!(document.save(0, false, &watch), Err(Error::ReadOnly)));
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).unwrap();
    let left = std::fs::read_dir(&folder.0).unwrap().count();
    assert_eq!(left, 1, "一時ファイルが残っている");
}

#[test]
fn work_can_be_restored_after_a_crash() {
    let folder = Folder::new("backup");
    let watch = Watch::default();
    let path = folder.put("a.csv", "\u{feff}名\t001\n".as_bytes());
    let backups = Backups::new(folder.0.join("控え"));
    assert!(backups.find().unwrap().is_empty());

    let mut document = open(&path);
    let mut slot = backups.start().unwrap();
    assert!(!slot.write(&document, &watch).unwrap(), "変えていなければ、控えはいらない");
    document.book.set_column_kind(0, 2, ColumnKind::Text).unwrap();
    document.book.type_text(0, Pos::new(2, 2), "002").unwrap();
    assert!(slot.write(&document, &watch).unwrap());
    assert!(!slot.write(&document, &watch).unwrap(), "同じ内容を2度書かない");
    assert!(backups.find().unwrap().is_empty(), "使っている間は、復元の対象にしない");
    let expected = dump(&document.book);
    let style = document.csv_style().cloned();
    // 片付けずに終わる。
    drop((slot, document));

    let mut found = backups.find().unwrap();
    assert_eq!(found.len(), 1);
    let found = found.pop().unwrap();
    assert_eq!(found.path.as_deref(), Some(path.as_path()));
    let (mut document, slot) = found.open(&watch).unwrap();
    assert_eq!(dump(&document.book), expected);
    assert_eq!(document.csv_style().cloned(), style);
    assert_eq!(document.book.column_kind(0, 2), ColumnKind::Text);
    assert!(document.is_changed());
    assert_eq!(std::fs::read(&path).unwrap(), "\u{feff}名\t001\n".as_bytes());
    document.save(0, false, &watch).unwrap();
    slot.discard().unwrap();
    assert!(backups.find().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(folder.0.join("控え")).unwrap().count(), 0);
    assert!(std::fs::read_to_string(&path).unwrap().contains("002"));
}

#[test]
fn a_restored_workbook_keeps_the_rest_of_the_file() {
    let folder = Folder::new("restore");
    let watch = Watch::default();
    let path = folder.put("a.xlsx", &sample());
    let backups = Backups::new(folder.0.join("控え"));
    let mut document = open(&path);
    document.book.type_text(0, Pos::new(2, 2), "4").unwrap();
    let mut slot = backups.start().unwrap();
    slot.write(&document, &watch).unwrap();
    drop((slot, document));
    let (mut document, slot) = backups.find().unwrap().pop().unwrap().open(&watch).unwrap();
    assert_eq!(document.book.value(0, Pos::new(2, 4)), Value::Number(480.));
    document.save(0, false, &watch).unwrap();
    slot.discard().unwrap();
    let saved = std::fs::read(&path).unwrap();
    assert_eq!(part(&saved, "xl/unknown/future.bin"), part(&sample(), "xl/unknown/future.bin"));
    assert_eq!(part(&saved, "xl/charts/chart1.xml"), part(&sample(), "xl/charts/chart1.xml"));
}

/// 控えは、xlsx には書けない長さの文字があっても取れる。元のファイルの情報が欠けていても戻せる。
#[test]
fn backups_do_not_give_up() {
    let folder = Folder::new("stubborn");
    let watch = Watch::default();
    let path = folder.put("a.csv", format!("1,{}\n", "あ".repeat(40_000)).as_bytes());
    let backups = Backups::new(folder.0.join("控え"));
    let mut document = open(&path);
    document.book.type_text(0, Pos::new(1, 1), "2").unwrap();
    let mut slot = backups.start().unwrap();
    assert!(slot.write(&document, &watch).unwrap());
    let expected = dump(&document.book);
    drop((slot, document));
    for entry in std::fs::read_dir(folder.0.join("控え")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "txt") {
            std::fs::remove_file(path).unwrap();
        }
    }
    let found = backups.find().unwrap().pop().expect("控えを消してはいけない");
    assert_eq!(found.path, None);
    let (document, _slot) = found.open(&watch).unwrap();
    assert_eq!(dump(&document.book), expected);
}

#[test]
fn a_sparse_csv_does_not_use_up_memory() {
    let folder = Folder::new("sparse");
    let mut text = format!("{}x\n", ",".repeat(16_383));
    for row in 0..40_000 {
        text += &format!("{row}\n");
    }
    let path = folder.put("a.csv", text.as_bytes());
    let mut document = open(&path);
    assert_eq!(document.book.value(0, Pos::new(1, 16_384)), Value::Text("x".into()));
    assert_eq!(document.book.value(0, Pos::new(40_001, 1)), Value::Number(39_999.));
    document.save(0, false, &Watch::default()).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().contains("\n39999"));
}
